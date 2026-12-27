//! S1 — pure `<execution-evidence>` block / receipts render (D04, C44–C45).
//!
//! A render-only port of Python `context.py`, with the differences below:
//! * `outcome` (`:235-245`), `receipts` (`:247-263`) — the 400-character cap
//!   bounds the preview, not the evidence used to verify an exec receipt;
//! * `_receipt_target` (`:341-345`) with Python truthiness and `str()` shape;
//! * `VERIFY_RX_CMD` (`:275`), negative-first `verification_receipt` (`:321-338`);
//! * `evidence_block` (`:348-459`) — the review shape (`visible_since = None`)
//!   and the pager shape (filter-then-slice + latest-wins grouping + `""` early
//!   return), the tally over ALL exec rows, the >12 offload;
//! * `_scrub_receipt_text` (`:462-483`) — PAIRED wrapper rules only; the
//!   aggressive unterminated-wrapper rule is deliberately not ported (file
//!   truth must survive verbatim);
//! * `_one_line` (`:107-118`).
//!
//! Purity (C13/C14): this module reads no environment, no filesystem, and no
//! clock, and constructs no paths. The journal path, the event slice, the fold
//! cutoff and the scratch writer are all INJECTED by the caller. The only side
//! effect is the content-addressed offload through `ScratchWriter`, and a
//! failed offload is fail-open (block kept, pointer omitted, failure recorded).
//!
//! Intentional differences (documented, regression-pinned):
//! * verification uses the complete tool-result text and honors its exit code;
//! * missing or wrong-size offloads are announced without publishing a pointer;
//! * `journal: None`/empty renders `journal=""` (Python always has
//!   `session.log`; this arm exists so the pure layer can run without a
//!   session — it is not a parity claim);
//! * malformed rows fail open (missing `n`/`name`/`arguments`) instead of
//!   Python's `KeyError`;
//! * the pager API takes a parsed `Option<i64>` cutoff; Python's `"7"` /
//!   `"not-a-number"` coercion arms live at the probe boundary;
//! * the offload JSON is emitted in Python's default `", "`/`": "` separators
//!   and key order (`ensure_ascii=False`), so the content digest matches the
//!   oracle exactly (strict arm pinned).

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::context_assembly::{py_int_text, py_repr_string};
use super::pager::{
    is_py_space, py_number_str, py_truthy, py_word_end, py_word_start, ScratchWriter,
};

/// Display and offload preview limit, in characters.
pub const RESULT_CAP: usize = 400;
/// Rendered unresolved target cap in CHARS (`context.py:443`).
pub const TARGET_RENDER: usize = 220;
/// Rendered unresolved result cap in CHARS (`context.py:443`).
pub const RESULT_UNRESOLVED: usize = 180;
/// Rendered resolved result cap in CHARS (`context.py:447,454`).
pub const RESULT_RESOLVED: usize = 120;
/// `resolved[-12:]` / `unresolved_render[-12:]` (`context.py:369,386,438`).
pub const RECENT_MAX: usize = 12;
/// `if len(unresolved) > 12:` — the RAW unresolved count (`context.py:435`).
pub const UNRESOLVED_OFFLOAD_THRESHOLD: usize = 12;
/// Group-key target width (`context.py:394`).
pub const GROUP_TARGET_KEY_CHARS: usize = 80;
/// Group-key result width (`context.py:395`).
pub const GROUP_RESULT_KEY_CHARS: usize = 60;
/// `session.offload('unresolved-receipts', ...)` tag (`context.py:436`).
pub const OFFLOAD_TAG: &str = "unresolved-receipts";

/// One tool-call receipt row (`context.py:252-254,261-262`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ReceiptRow {
    pub id: String,
    pub name: String,
    /// `call.get('arguments', {})`; `Null` only when the key was present-null.
    pub arguments: Value,
    /// `not_started | uncertain | succeeded | failed | denied`.
    pub status: String,
    /// The event carrying the `tool_calls` entry.
    pub event: u64,
    /// `str(text)[:400]` after a `tool_result`; absent otherwise.
    pub result: Option<String>,
    pub result_event: Option<u64>,
    /// Raw `ev.get("exit_code")` (`context.py:262`): the offload index dumps
    /// this value VERBATIM (`null` when absent). It is never narrowed to
    /// `i64` — Python's `ev.get('exit_code')` keeps a string/float shape (E6).
    pub exit_code: Option<Value>,
    /// WP6 tally marker (exec rows only).
    pub verify: bool,
}

/// Injected inputs. Everything impure is a caller boundary (C13/C14).
pub struct EvidenceInput<'a> {
    /// The `session.log` path rendered into the opening tag. `None`/empty
    /// renders `journal=""` (pure-layer convenience, not a parity claim).
    pub journal: Option<&'a str>,
    /// `None` = review shape; `Some(fold cutoff)` = pager shape.
    pub visible_since: Option<i64>,
    /// Injected content-addressed offload for the >12 unresolved index.
    pub scratch: &'a dyn ScratchWriter,
}

/// Render telemetry (the probe/`ContextStats` wire shape).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct EvidenceRender {
    /// `""` ONLY in the pager shape when nothing remains.
    pub text: String,
    /// Oracle `bytes` field = `len(block)` in CHARACTERS (fixture-pinned as
    /// the PRE-normalization char count; never assert it against UTF-8 bytes).
    pub bytes: usize,
    pub verify_count: usize,
    pub unresolved_rows: usize,
    pub resolved_rows: usize,
    pub unresolved_groups: usize,
    /// `unresolved_render.len().min(12) + recent.len()`.
    pub rendered_rows: usize,
    pub elided_visible: usize,
    /// Raw `ScratchWriter` path when the offload ran and returned one.
    pub offload_path: Option<String>,
    pub offload_failed: bool,
}

// ---- Python-shaped helpers ------------------------------------------------

fn kind_of(ev: &Value) -> &str {
    ev.get("kind").and_then(Value::as_str).unwrap_or("")
}

/// The pager's `ev_n` fallback: a malformed row uses its slice index.
fn event_n(ev: &Value, index: usize) -> u64 {
    ev.get("n").and_then(Value::as_u64).unwrap_or(index as u64)
}

fn truncate_chars(text: &str, cap: usize) -> String {
    text.chars().take(cap).collect()
}

fn space(c: char) -> bool {
    is_py_space(c)
}

/// Python `str(value)` for the JSON shapes a journal row can carry.
///
/// Scalars are exact (`True`/`False`/`None`/number/string). Arrays and objects
/// use Python `repr` of their elements in insertion order (serde_json keeps
/// `preserve_order`); exotic reprs (custom classes, non-BMP escapes beyond the
/// plain rules below) are out of scope for a journal value.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(number) => py_number_str(number),
        Value::String(text) => text.clone(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(py_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(key, item)| format!("{}: {}", py_repr_string(key), py_repr(item)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn py_repr(value: &Value) -> String {
    match value {
        Value::String(text) => py_repr_string(text),
        other => py_str(other),
    }
}

// Python `repr(str)` is the ONE `context_assembly::py_repr_string` (E4): its
// `py_is_printable` class escapes control bytes, U+007F, NBSP, U+2028 and the
// other non-printables as `\xhh`/`\uxxxx`/`\Uxxxxxxxx`, exactly like Python.
// The former local copy passed those characters through raw.

/// Python-`json.dumps(..., ensure_ascii=False)` shape (default separators).
fn py_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(true) => "true".to_owned(),
        Value::Bool(false) => "false".to_owned(),
        Value::Number(number) => py_number_str(number),
        Value::String(text) => serde_json::to_string(text).unwrap_or_default(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(py_json).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(key, item)| format!(
                    "{}: {}",
                    serde_json::to_string(key).unwrap_or_default(),
                    py_json(item)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Python `re.sub(r"\s+", " ", str(value))` — collapse only, never trim.
pub fn one_line(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_space = false;
    for c in value.chars() {
        if space(c) {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// The pager `visible_since` coercion (`context.py:371-374`), shared by the
/// probe boundary and the unit suite (T5/E13). `Null` = the review shape; a
/// JSON integer is the cutoff; a STRING goes through Python `int()` (leading/
/// trailing White_Space — int()'s skip set, which EXCLUDES U+001C..U+001F
/// (C5); Unicode Nd digits; single underscores), and an unparseable string
/// becomes 0 (`except (TypeError, ValueError): vs = 0`). `"pager"` is the
/// probe's own sentinel (it needs the event slice) and is rejected here like
/// every other non-integer shape.
pub fn coerce_visible_since(value: &Value) -> Result<Option<i64>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Number(number) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| "visible_since must be an integer".to_owned()),
        Value::String(text) => Ok(Some(py_int_text(text).unwrap_or(0))),
        other => Err(format!(
            "visible_since must be an integer or \"pager\": {other}"
        )),
    }
}

// ---- receipts / outcome ---------------------------------------------------

/// `context.outcome` (`context.py:235-245`): harness status wins, then
/// `denied`/`error` prefixes, then an anchored `exit=(-?\d+)`.
pub fn outcome(ev: &Value) -> String {
    if let Some(status) = ev.get("status") {
        if py_truthy(status) {
            return py_str(status);
        }
    }
    let text = py_str(ev.get("text").unwrap_or(&Value::String(String::new())));
    if text.starts_with("denied") {
        return "denied".to_owned();
    }
    // Python `text.startswith(('error', 'engine error'))`.
    if text.starts_with("error") || text.starts_with("engine error") {
        return "failed".to_owned();
    }
    match exit_rx().captures(&text) {
        Some(captures) => {
            // Python `int(match[1])`: any Unicode Nd digit run, arbitrary
            // precision. `py_int_text` is `None` on i64 overflow — and an
            // overflowing digit string is non-zero by construction, so it is
            // `failed`, never a fabricated success (E2).
            let nonzero = captures
                .get(1)
                .map(|value| value.as_str())
                .map(|digits| py_int_text(digits) != Some(0))
                .unwrap_or(false);
            if nonzero {
                "failed".to_owned()
            } else {
                "succeeded".to_owned()
            }
        }
        None => "succeeded".to_owned(),
    }
}

/// `context.receipts` (`context.py:247-263`): a duplicate id overwrites the
/// registry while the FIRST row stays frozen at `not_started`.
pub fn receipts(events: &[Value]) -> Vec<ReceiptRow> {
    let mut rows: Vec<ReceiptRow> = Vec::new();
    let mut calls: HashMap<String, usize> = HashMap::new();
    for (index, ev) in events.iter().enumerate() {
        if let Some(entries) = ev.get("tool_calls").and_then(Value::as_array) {
            for call in entries {
                // Python `call['id']`/`call['name']` are the RAW values; the
                // port's documented fail-open keeps a MISSING key as `""` but
                // renders every present value with `str()` (E5: `name: 5`
                // must not vanish).
                let id = call.get("id").map(py_str).unwrap_or_default();
                let name = call.get("name").map(py_str).unwrap_or_default();
                let arguments = call
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new()));
                rows.push(ReceiptRow {
                    id: id.clone(),
                    name,
                    arguments,
                    status: "not_started".to_owned(),
                    event: event_n(ev, index),
                    result: None,
                    result_event: None,
                    exit_code: None,
                    verify: false,
                });
                calls.insert(id, rows.len() - 1);
            }
        }
        // The lookup key is the Python `str()` of the raw `call_id` (E5):
        // `id: 5` + `call_id: 5` must resolve, not silently skip.
        let Some(cid) = ev.get("call_id").map(py_str) else {
            continue;
        };
        let Some(&row) = calls.get(&cid) else {
            continue;
        };
        match kind_of(ev) {
            "action" => {
                rows[row].status = "uncertain".to_owned();
                rows[row].verify = false;
            }
            "tool_result" => {
                // A receipt status is the harness's claim, never proof. The
                // verify badge is derived from the FULL receipt text (a
                // failure tally past the 400-char preview still vetoes it,
                // the documented h194 intentional difference) and from the
                // recorded exit code, which is authoritative in both
                // directions exactly like `verification_receipt`'s contract.
                // An exec receipt whose exit code is present but not
                // parseable can never read as verified.
                let text = ev.get("text").map(py_str).unwrap_or_default();
                let exit = ev.get("exit_code").filter(|value| !value.is_null());
                let code = exit.and_then(|value| {
                    value
                        .as_i64()
                        .or_else(|| value.as_str()?.trim().parse().ok())
                });
                let row = &mut rows[row];
                row.status = outcome(ev);
                if row.name == "exec"
                    && row.status == "succeeded"
                    && code.is_some_and(|code| code != 0)
                {
                    row.status = "failed".to_owned();
                }
                let cmd = row.arguments.get("cmd").and_then(Value::as_str);
                row.verify = row.name == "exec"
                    && row.status == "succeeded"
                    && (exit.is_none() || code.is_some())
                    && cmd.is_some_and(|cmd| {
                        is_test_cmd(cmd)
                            && is_direct_test_command(cmd)
                            && exit_status_is_authoritative(cmd)
                    })
                    && verification_receipt(&text, code)
                    && collected_a_test(&text);
                row.result = Some(truncate_chars(&text, RESULT_CAP));
                row.result_event = Some(event_n(ev, index));
                row.exit_code = ev.get("exit_code").cloned();
            }
            _ => {}
        }
    }
    rows
}

/// `context._receipt_target` (`context.py:341-345`): `path > cmd > url > task`
/// with Python truthiness at each step and Python `str()`.
pub fn receipt_target(row: &ReceiptRow) -> String {
    let Some(args) = row.arguments.as_object() else {
        // Python raises on a truthy non-dict; the port fails open (named
        // malformed-row difference).
        return String::new();
    };
    for key in ["path", "cmd", "url", "task"] {
        if let Some(value) = args.get(key) {
            if py_truthy(value) {
                return py_str(value);
            }
        }
    }
    String::new()
}

/// `VERIFY_RX_CMD` (`context.py:269-275`): a case-insensitive POSITIVE filter.
pub fn is_test_cmd(cmd: &str) -> bool {
    verify_cmd_rx().is_match(cmd)
}

/// Deterministically detect whether final assistant prose claims successful
/// task completion or passing tests/checks.
///
/// Pure, zero-LLM-token predicate used by [`crate::quality::CompletionHonestyGate`].
/// Ignores already-downgraded `[Unverified]` banners, markdown code blocks and
/// inline code spans, identity qualifiers (`"for verified creators"`), and
/// clause-level negations/hedges (`"not been verified"`, `"haven't verified"`,
/// `"partially implemented"`, `"pas encore vérifié"`).
pub fn claims_successful_completion(text: &str) -> bool {
    static CLAIM_RX: OnceLock<Regex> = OnceLock::new();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower_raw = trimmed.to_ascii_lowercase();
    if lower_raw.starts_with("[unverified]") || lower_raw.starts_with("unverified:") {
        return false;
    }
    let stripped = strip_markdown_code(trimmed);
    let lower = stripped.to_lowercase();
    let rx = CLAIM_RX.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:all\s+done|done|completed|finished|successfully|implemented|all\s+tests\s+pass(?:ed|ing)?|tests\s+pass(?:ed|ing)?|checks\s+pass(?:ed|ing)?|passing\s+tests|verified|ready\s+to\s+(?:merge|ship))\b",
        )
        .expect("static completion claim regex")
    });
    for mat in rx.find_iter(&lower) {
        let before = &lower[..mat.start()];
        let after = &lower[mat.end()..];
        // In "for verified creators", verified qualifies an identity. Skip just
        // this match, keeping any actual claims in the same response in scope.
        if mat.as_str() == "verified" && describes_identity(before, after) {
            continue;
        }
        if clause_prefix_negated(before) {
            continue;
        }
        if sentence_after_is_partial_or_failing(after) {
            continue;
        }
        return true;
    }
    false
}

/// Detect explicit partial-progress, next-step continuation, or ongoing-failure
/// qualifiers later in the same sentence so progress updates like
/// `"I implemented the first part; next I'll..."` or
/// `"That finished quickly, still failing on..."` are not treated as
/// completion claims.
fn sentence_after_is_partial_or_failing(after: &str) -> bool {
    static PARTIAL_AFTER_RX: OnceLock<Regex> = OnceLock::new();
    let bytes = after.as_bytes();
    let mut end = bytes.len();
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(b, b'\n' | b'!' | b'?') {
            end = idx;
            break;
        }
        if b == b'.' {
            let next = bytes.get(idx + 1).copied();
            if next.is_none_or(|c| c.is_ascii_whitespace()) {
                end = idx;
                break;
            }
        }
    }
    let sentence = after[..end].replace('\u{2019}', "'");
    let rx = PARTIAL_AFTER_RX.get_or_init(|| {
        Regex::new(
            r"(?i)(?:\b(?:first\s+part|part\s+(?:1|one)|step\s+(?:1|one)|first\s+step|partially|so\s+far|for\s+now|incomplete|in\s+progress|not\s+yet|not\s+(?:complete|finished|done|tested|verified|run)|haven't|hasn't|didn't|without\s+(?:testing|verifying)|untested|unverified|next\s+(?:i'll|i\s+will|we'll|we\s+will|up|step)|still\s+(?:need(?:s)?\s+to|have\s+to|failing|fails|failed|broken|blocked)|(?:failing|fails|failed)\s+on|remaining\s+work|left\s+to\s+do)\b|\b(?:next|todo):)",
        )
        .expect("static partial-after completion regex")
    });
    rx.is_match(&sentence)
}

/// Replace markdown fenced code blocks (`` ``` `` / `~~~`) and matched inline
/// code spans (`` `...` ``) with spaces/newlines so code identifiers such as
/// `` `done` `` or `` `verified` `` never trigger prose completion claims.
/// Unmatched single backticks stay literal so a typo cannot swallow later text.
fn strip_markdown_code(text: &str) -> String {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    let mut at_line_start = true;
    let mut unclosed_inline_lens: u64 = 0;

    while i < len {
        if at_line_start {
            let mut j = i;
            while j < len && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            if j < len && matches!(bytes[j], b'`' | b'~') {
                let fence_ch = bytes[j];
                let mut k = j;
                while k < len && bytes[k] == fence_ch {
                    k += 1;
                }
                let fence_len = k - j;
                if fence_len >= 3 {
                    let mut line_end = k;
                    let mut info_has_backtick = false;
                    while line_end < len && bytes[line_end] != b'\n' {
                        if fence_ch == b'`' && bytes[line_end] == b'`' {
                            info_has_backtick = true;
                        }
                        line_end += 1;
                    }
                    if !info_has_backtick {
                        out.push(' ');
                        if line_end < len && bytes[line_end] == b'\n' {
                            out.push('\n');
                            i = line_end + 1;
                        } else {
                            i = line_end;
                        }
                        while i < len {
                            let mut ls = i;
                            while ls < len && matches!(bytes[ls], b' ' | b'\t') {
                                ls += 1;
                            }
                            let mut ce = ls;
                            while ce < len && bytes[ce] == fence_ch {
                                ce += 1;
                            }
                            let close_len = ce - ls;
                            let mut rest = ce;
                            while rest < len && matches!(bytes[rest], b' ' | b'\t' | b'\r') {
                                rest += 1;
                            }
                            let is_closing =
                                close_len >= fence_len && (rest == len || bytes[rest] == b'\n');
                            let mut nl = i;
                            while nl < len && bytes[nl] != b'\n' {
                                nl += 1;
                            }
                            out.push(' ');
                            if nl < len && bytes[nl] == b'\n' {
                                out.push('\n');
                                i = nl + 1;
                            } else {
                                i = nl;
                            }
                            if is_closing {
                                break;
                            }
                        }
                        at_line_start = true;
                        continue;
                    }
                }
            }
        }

        if bytes[i] == b'`' {
            let mut k = i;
            while k < len && bytes[k] == b'`' {
                k += 1;
            }
            let tick_len = k - i;
            let bit = if tick_len < 64 { 1_u64 << tick_len } else { 0 };
            if bit == 0 || (unclosed_inline_lens & bit) == 0 {
                let mut scan = k;
                let mut found_end = None;
                while scan < len {
                    if bytes[scan] == b'`' {
                        let mut end = scan;
                        while end < len && bytes[end] == b'`' {
                            end += 1;
                        }
                        if end - scan == tick_len {
                            found_end = Some(end);
                            break;
                        }
                        scan = end;
                    } else {
                        scan += 1;
                    }
                }
                if let Some(end) = found_end {
                    out.push(' ');
                    i = end;
                    at_line_start = false;
                    continue;
                } else if bit != 0 {
                    unclosed_inline_lens |= bit;
                }
            }
            out.push_str(&text[i..k]);
            i = k;
            at_line_start = false;
            continue;
        }

        let start = i;
        if bytes[i] == b'\n' {
            out.push('\n');
            i += 1;
            at_line_start = true;
        } else {
            while i < len && bytes[i] != b'\n' && bytes[i] != b'`' {
                i += 1;
            }
            out.push_str(&text[start..i]);
            at_line_start = false;
        }
    }

    out
}

fn clause_prefix_negated(before: &str) -> bool {
    const CLAUSE_NEGATIONS: &[&str] = &[
        "not",
        "isn't",
        "isnt",
        "aren't",
        "arent",
        "wasn't",
        "wasnt",
        "weren't",
        "werent",
        "haven't",
        "havent",
        "hasn't",
        "hasnt",
        "didn't",
        "didnt",
        "doesn't",
        "doesnt",
        "don't",
        "dont",
        "won't",
        "wont",
        "wouldn't",
        "wouldnt",
        "shouldn't",
        "shouldnt",
        "cannot",
        "can't",
        "cant",
        "couldn't",
        "couldnt",
        "unable",
        "failed",
        "never",
        "without",
        "partially",
        "unverified",
        "untested",
        "incomplete",
        "pas",
        "sans",
        "non",
        "jamais",
        "aucun",
        "aucune",
        "partiellement",
    ];
    let mut slice = before;
    let clause = loop {
        match slice.rfind(['.', '!', '?', ';', '\n', ':', ',']) {
            Some(idx) => {
                let ch = slice.as_bytes()[idx];
                let tail = &slice[idx + 1..];
                if ch == b',' && matches!(tail.trim(), "or" | "nor" | "and" | "ou" | "ni") {
                    slice = &slice[..idx];
                    continue;
                }
                break &before[idx + 1..];
            }
            None => break before,
        }
    };
    let clause_tail = match clause.char_indices().rev().nth(63) {
        Some((idx, _)) => &clause[idx..],
        None => clause,
    };
    let normalized = clause_tail.replace('\u{2019}', "'");
    normalized
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .map(|token| token.trim_matches('\''))
        .any(|token| !token.is_empty() && CLAUSE_NEGATIONS.contains(&token))
}

fn describes_identity(before: &str, after: &str) -> bool {
    let Some(noun) = after.strip_prefix(char::is_whitespace) else {
        return false;
    };
    let noun = noun.trim_start().split(|c: char| !c.is_alphabetic()).next();
    matches!(
        before.split_whitespace().next_back(),
        Some("a" | "an" | "the" | "for" | "by" | "from" | "to" | "only" | "as" | "of")
    ) && matches!(
        noun,
        Some(
            "creator"
                | "creators"
                | "user"
                | "users"
                | "account"
                | "accounts"
                | "publisher"
                | "publishers"
                | "developer"
                | "developers"
        )
    )
}

/// `verification_receipt` (`context.py:321-338`): NEGATIVE-FIRST; an exit code
/// is authoritative in both directions.
pub fn verification_receipt(output: &str, exit_code: Option<i64>) -> bool {
    if let Some(code) = exit_code {
        if code != 0 {
            return false;
        }
    }
    if verify_fail_marker_rx().is_match(output) {
        return false;
    }
    if verify_fail_rx().is_match(output) {
        // CTest's passing summary ("100% tests passed, 0 tests failed out of N")
        // embeds the literal substring "0 tests" inside "0 tests failed". Re-test
        // fail patterns after stripping only valid passing CTest summaries so any
        // real failure or zero-test marker elsewhere still vetoes.
        if !ctest_pass_rx().is_match(output) {
            return false;
        }
        let scrubbed = ctest_pass_rx().replace_all(output, "\n");
        if verify_fail_rx().is_match(&scrubbed) {
            return false;
        }
    }
    verify_pass_rx().is_match(output)
}

/// Whether the command line actually INVOKES a test runner, rather than
/// mentioning one inside a string.
///
/// [`is_test_cmd`] is a positive regex over the whole command, so
/// `echo "cargo test: 3 passed"` and `python -c "print('3 passed')"` both
/// match it. The corpus's T-04 names that exact spoof ("inline-eval spoof"):
/// the output is fabricated by a program that never ran a test. This
/// predicate parses each top-level statement, skips environment assignments
/// and known wrappers, and requires the executed program itself to be a test
/// runner.
///
/// Fail-closed by design: a construct this parser cannot classify (a nested
/// `bash -c`, `xargs`, a subshell) is not a direct invocation, so it cannot
/// verify a turn. The cost of that direction is one review call; the cost of
/// the opposite direction is a false green.
pub fn is_direct_test_command(cmd: &str) -> bool {
    top_level_statements(cmd)
        .iter()
        .any(|statement| statement_invokes_test(statement))
}

/// Whether the command line directly invokes an authoritative non-test
/// verification tool (compiler, typechecker, linter, build/packaging tool, or
/// a concrete `.py`/`.js`/`.mjs`/`.cjs`/`.ts` script without inline-eval flags).
///
/// Reuses the same top-level statement splitting as [`is_direct_test_command`].
/// Fail-closed: shell inline eval (`bash -c`, `python -c`, `node -e`,
/// `pwsh -Command`), read-only inspection (`ls`, `cat`, `grep`, `rg`, `find`,
/// `Get-Content`), and no-op spoofs (`echo`, `printf`, `true`, `false`) never
/// match. Pipelines without `pipefail` are separately rejected by
/// [`exit_status_is_authoritative`].
pub fn is_direct_verification_command(cmd: &str) -> bool {
    top_level_statements(cmd)
        .iter()
        .any(|statement| statement_invokes_verification(statement))
}

/// Split a command line on top-level `;`, `&&`, `||`, `|`, `&` and newlines,
/// ignoring separators inside quotes or escaped. Each returned statement is a
/// best-effort command segment; nested constructs are left intact and fail
/// the direct-invocation test.
fn top_level_statements(cmd: &str) -> Vec<String> {
    let chars: Vec<char> = cmd.chars().collect();
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if escaped {
            current.push(ch);
            escaped = false;
            index += 1;
            continue;
        }
        match ch {
            '\\' if quote != Some('\'') => {
                current.push(ch);
                escaped = true;
            }
            '\'' | '"' => {
                match quote {
                    None => quote = Some(ch),
                    Some(open) if open == ch => quote = None,
                    Some(_) => {}
                }
                current.push(ch);
            }
            ';' | '\n' | '&' if quote.is_none() => {
                // `&&` and `&` both separate commands; a single `&` is a
                // background separator, `&&` a sequence.
                statements.push(std::mem::take(&mut current));
                if ch == '&' && chars.get(index + 1) == Some(&'&') {
                    index += 1;
                }
            }
            '|' if quote.is_none() => {
                statements.push(std::mem::take(&mut current));
                if chars.get(index + 1) == Some(&'|') {
                    index += 1;
                }
            }
            _ => current.push(ch),
        }
        index += 1;
    }
    statements.push(current);
    statements
}

/// Whether one statement's executed program is a test runner.
fn statement_invokes_test(statement: &str) -> bool {
    // Tokenise with PYTHON's whitespace class, not Rust's: the shared command
    // filter (`verify_cmd_rx`) accepts U+001C..U+001F as separators, so a
    // `make\x1ctest` that it matches must also parse here.
    let tokens: Vec<&str> = statement
        .split(|ch: char| super::pager::is_py_space(ch))
        .filter(|token| !token.is_empty())
        .collect();
    let mut index = 0;
    // Leading environment assignments are not the program.
    while index < tokens.len() && is_env_assignment(tokens[index]) {
        index += 1;
    }
    // Strip wrappers that execute their arguments.
    loop {
        let Some(token) = tokens.get(index) else {
            return false;
        };
        let program = program_basename(token);
        match program {
            "env" => {
                index += 1;
                while index < tokens.len() && is_env_assignment(tokens[index]) {
                    index += 1;
                }
            }
            "time" | "command" | "exec" | "nohup" | "sudo" | "nice" | "stdbuf" => {
                index += 1;
                // Skip the wrapper's own flags and, for `timeout`, its duration.
                while index < tokens.len() && tokens[index].starts_with('-') {
                    index += 1;
                }
            }
            // Package/project runners that execute the following command:
            // `uv run pytest`, `poetry run pytest`, `pipenv run pytest`.
            "uv" | "poetry" | "pipenv" | "pdm" | "hatch" | "rye" => {
                index += 1; // the runner itself
                while index < tokens.len() && tokens[index].starts_with('-') {
                    index += 1;
                }
                if tokens.get(index) == Some(&"run") {
                    index += 1;
                    while index < tokens.len() && tokens[index].starts_with('-') {
                        index += 1;
                    }
                } else {
                    return false;
                }
            }
            "timeout" => {
                index += 1;
                while index < tokens.len() && tokens[index].starts_with('-') {
                    index += 1;
                }
                index += 1; // duration
            }
            _ => break,
        }
    }
    let Some(program) = tokens.get(index) else {
        return false;
    };
    let program = program_basename(program);
    let args = &tokens[index + 1..];
    // CPython `re.I` folds U+0130/U+0131 onto `i`/`I`, and `is_test_cmd` is
    // the oracle-pinned positive filter. A bare `unittest` runner therefore
    // matches under that same fold, so normalise before matching.
    let folded = program.to_lowercase().replace(['\u{131}', '\u{130}'], "i");
    let program = folded.as_str();
    match program {
        "cargo" => first_positional(args).is_some_and(|arg| arg == "test"),
        "pytest" | "py.test" | "unittest" | "nose2" | "tox" | "nox" | "vitest" | "jest"
        | "phpunit" | "rspec" | "ctest" | "gradlew" => true,
        "gradle" | "mvn" | "dotnet" | "rake" => {
            first_positional(args).is_some_and(|arg| arg == "test")
        }
        "go" => first_positional(args).is_some_and(|arg| arg == "test"),
        "make" | "just" => first_positional(args).is_some_and(|arg| arg.contains("test")),
        "npm" | "pnpm" | "yarn" | "bun" => args.contains(&"test"),
        "python" | "python3" => python_module_runner(args),
        _ => program.starts_with("python3.") && python_module_runner(args),
    }
}

/// `python -m pytest` / `python -m unittest`.
fn python_module_runner(args: &[&str]) -> bool {
    args.windows(2)
        .any(|pair| pair[0] == "-m" && matches!(pair[1], "pytest" | "unittest"))
}

/// Split one shell statement into unquoted words while preserving Windows
/// backslash paths (`C:\Python311\python.exe`, `.\gradlew.bat`).
fn split_shell_words(statement: &str) -> Vec<String> {
    let chars: Vec<char> = statement.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '\\' if quote != Some('\'') => {
                if let Some(&next) = chars.get(i + 1) {
                    let is_escape = match quote {
                        Some('"') => matches!(next, '"' | '\\' | '$' | '`'),
                        None => !next.is_ascii_alphanumeric() && !matches!(next, '_' | '.'),
                        Some(_) => false,
                    };
                    if is_escape {
                        current.push(next);
                        in_word = true;
                        i += 2;
                        continue;
                    }
                }
                current.push(ch);
                in_word = true;
            }
            '\'' | '"' => match quote {
                None => {
                    quote = Some(ch);
                    in_word = true;
                }
                Some(open) if open == ch => {
                    quote = None;
                }
                Some(_) => {
                    current.push(ch);
                    in_word = true;
                }
            },
            c if quote.is_none() && super::pager::is_py_space(c) => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            _ => {
                current.push(ch);
                in_word = true;
            }
        }
        i += 1;
    }
    if in_word {
        words.push(current);
    }
    words
}

fn normalize_verification_program(token: &str) -> String {
    let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
    let folded = base.to_lowercase().replace(['\u{131}', '\u{130}'], "i");
    for ext in [".exe", ".bat", ".cmd"] {
        if let Some(stripped) = folded.strip_suffix(ext).filter(|s| !s.is_empty()) {
            return stripped.to_owned();
        }
    }
    folded
}

fn is_help_or_version_query(args: &[&str]) -> bool {
    args.iter()
        .any(|arg| matches!(*arg, "--version" | "-version" | "--help" | "-V"))
}

fn is_script_path_with_ext(arg: &str, exts: &[&str]) -> bool {
    if arg.is_empty()
        || arg.starts_with('-')
        || arg.contains('<')
        || arg.contains('>')
        || arg.contains('|')
    {
        return false;
    }
    let file_name = arg.rsplit(['/', '\\']).next().unwrap_or(arg);
    let lower = file_name.to_ascii_lowercase();
    exts.iter()
        .any(|ext| lower.ends_with(ext) && lower.len() > ext.len())
}

fn python_verification_args(args: &[&str]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i];
        if matches!(
            arg,
            "-" | "--command" | "--version" | "--help" | "-V" | "-h"
        ) || arg.starts_with("-c")
            || arg.starts_with("--command=")
        {
            return false;
        }
        if arg == "-m" {
            return args.get(i + 1).is_some_and(|module| {
                matches!(
                    *module,
                    "py_compile" | "compileall" | "mypy" | "ruff" | "flake8" | "pylint" | "pyright"
                )
            });
        }
        if let Some(module) = arg.strip_prefix("-m") {
            return matches!(
                module,
                "py_compile" | "compileall" | "mypy" | "ruff" | "flake8" | "pylint" | "pyright"
            );
        }
        if matches!(arg, "-W" | "-X" | "--check-hash-based-pycs") {
            i += 2;
            continue;
        }
        if arg == "--" {
            i += 1;
            break;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return is_script_path_with_ext(arg, &[".py"]);
    }
    args.get(i)
        .is_some_and(|arg| is_script_path_with_ext(arg, &[".py"]))
}

fn node_verification_args(args: &[&str]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i];
        if matches!(
            arg,
            "-" | "-e"
                | "-p"
                | "-pe"
                | "-ep"
                | "--eval"
                | "--print"
                | "--version"
                | "--help"
                | "-v"
                | "-h"
        ) || arg.starts_with("--eval=")
            || arg.starts_with("--print=")
        {
            return false;
        }
        if matches!(
            arg,
            "-r" | "--require" | "--import" | "--loader" | "--env-file" | "-C" | "--conditions"
        ) {
            i += 2;
            continue;
        }
        if arg == "--" {
            i += 1;
            break;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return is_script_path_with_ext(arg, &[".js", ".mjs", ".cjs", ".ts"]);
    }
    args.get(i)
        .is_some_and(|arg| is_script_path_with_ext(arg, &[".js", ".mjs", ".cjs", ".ts"]))
}

fn is_verify_script_name(script: &str) -> bool {
    matches!(
        script,
        "build" | "check" | "lint" | "typecheck" | "type-check" | "compile"
    )
}

fn npm_family_verification_args(program: &str, args: &[&str]) -> bool {
    let mut positionals = args.iter().copied().filter(|arg| !arg.starts_with('-'));
    let Some(first) = positionals.next() else {
        return false;
    };
    if first == "run" {
        return positionals
            .next()
            .is_some_and(|script| is_verify_script_name(&script.to_ascii_lowercase()));
    }
    if program == "bun" && first == "build" {
        return true;
    }
    if matches!(program, "pnpm" | "yarn") {
        return is_verify_script_name(&first.to_ascii_lowercase());
    }
    false
}

fn gradle_verification_args(args: &[&str]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i];
        if matches!(
            arg,
            "-p" | "--project-dir"
                | "-b"
                | "--build-file"
                | "-c"
                | "--settings-file"
                | "-I"
                | "--init-script"
        ) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        let task = arg.rsplit(':').next().unwrap_or(arg).to_ascii_lowercase();
        if matches!(task.as_str(), "build" | "check" | "verify")
            || task.starts_with("assemble")
            || task.starts_with("compile")
            || task.starts_with("lint")
        {
            return true;
        }
        i += 1;
    }
    false
}

fn mvn_verification_args(args: &[&str]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i];
        if matches!(
            arg,
            "-f" | "--file"
                | "-pl"
                | "--projects"
                | "-s"
                | "--settings"
                | "-P"
                | "--activate-profiles"
        ) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        let goal = arg.to_ascii_lowercase();
        if matches!(
            goal.as_str(),
            "compile" | "test-compile" | "verify" | "package" | "checkstyle"
        ) || goal.starts_with("checkstyle:")
        {
            return true;
        }
        i += 1;
    }
    false
}

fn java_verification_args(args: &[&str]) -> bool {
    let Some(jar_idx) = args.iter().position(|arg| *arg == "-jar") else {
        return false;
    };
    let Some(jar_path) = args.get(jar_idx + 1) else {
        return false;
    };
    let jar_name = jar_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(jar_path)
        .to_ascii_lowercase();
    if jar_name.contains("uber-apk-signer") || jar_name.contains("apksigner") {
        return true;
    }
    if jar_name.contains("apktool") {
        return first_positional(&args[jar_idx + 2..])
            .is_some_and(|sub| matches!(sub.to_ascii_lowercase().as_str(), "b" | "build"));
    }
    false
}

/// Whether one statement's executed program is an authoritative non-test
/// verification command (build, typecheck, lint, compiler, packager, or direct
/// script invocation without inline-eval flags).
fn statement_invokes_verification(statement: &str) -> bool {
    let owned = split_shell_words(statement);
    let tokens: Vec<&str> = owned.iter().map(String::as_str).collect();
    let mut index = 0;
    while index < tokens.len() && is_env_assignment(tokens[index]) {
        index += 1;
    }
    loop {
        let Some(token) = tokens.get(index) else {
            return false;
        };
        let program = normalize_verification_program(token);
        match program.as_str() {
            "env" => {
                index += 1;
                while index < tokens.len() {
                    if tokens[index] == "-u" {
                        index += 2;
                    } else if tokens[index].starts_with('-') || is_env_assignment(tokens[index]) {
                        index += 1;
                    } else {
                        break;
                    }
                }
            }
            "time" | "command" | "exec" | "nohup" | "sudo" | "nice" | "stdbuf" | "npx" | "pnpx"
            | "bunx" => {
                index += 1;
                while index < tokens.len() && tokens[index].starts_with('-') {
                    index += 1;
                }
            }
            "uv" | "poetry" | "pipenv" | "pdm" | "hatch" | "rye" => {
                index += 1;
                while index < tokens.len() && tokens[index].starts_with('-') {
                    index += 1;
                }
                if tokens.get(index) == Some(&"run") {
                    index += 1;
                    while index < tokens.len() && tokens[index].starts_with('-') {
                        if matches!(tokens[index], "--extra" | "--with" | "--directory" | "-C") {
                            index += 2;
                        } else {
                            index += 1;
                        }
                    }
                } else {
                    return false;
                }
            }
            "timeout" => {
                index += 1;
                while index < tokens.len() && tokens[index].starts_with('-') {
                    index += 1;
                }
                index += 1; // duration
            }
            _ => break,
        }
    }
    let Some(token) = tokens.get(index) else {
        return false;
    };
    let program = normalize_verification_program(token);
    let args = &tokens[index + 1..];

    if program == "python" || program == "python3" || program.starts_with("python3.") {
        return python_verification_args(args);
    }
    if program == "node" {
        return node_verification_args(args);
    }
    if is_help_or_version_query(args) {
        return false;
    }

    match program.as_str() {
        // Rust
        "cargo" => match first_positional(args) {
            Some("check" | "clippy" | "build") => true,
            Some("fmt") => args.contains(&"--check"),
            _ => false,
        },
        "rustfmt" => args.contains(&"--check"),
        "rustc" => true,
        // JS / TS
        "tsc" | "eslint" | "biome" | "oxlint" => true,
        "npm" | "pnpm" | "yarn" | "bun" => npm_family_verification_args(program.as_str(), args),
        // Python linters / typecheckers
        "ruff" | "mypy" | "pyright" | "flake8" | "pylint" => true,
        // Deno
        "deno" => match first_positional(args) {
            Some("check" | "lint") => true,
            Some("fmt") => args.contains(&"--check"),
            _ => false,
        },
        // Go / Java / Android / .NET / C++
        "go" => matches!(first_positional(args), Some("build" | "vet")),
        "gradle" | "gradlew" => gradle_verification_args(args),
        "mvn" | "mvnw" => mvn_verification_args(args),
        "dotnet" => first_positional(args) == Some("build"),
        "cmake" => args.contains(&"--build"),
        "make" => first_positional(args).is_none_or(|target| target != "clean"),
        "ninja" => true,
        "apktool" => first_positional(args)
            .is_some_and(|sub| matches!(sub.to_ascii_lowercase().as_str(), "b" | "build")),
        "java" => java_verification_args(args),
        "apksigner" | "uber-apk-signer" | "jarsigner" | "javac" | "gcc" | "clang" | "g++"
        | "clang++" => true,
        _ => false,
    }
}

/// The first argument that is not a flag.
fn first_positional<'a>(args: &'a [&'a str]) -> Option<&'a str> {
    args.iter()
        .copied()
        .find(|arg| !arg.starts_with('-') && !arg.starts_with('+'))
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn program_basename(token: &str) -> &str {
    token.rsplit('/').next().unwrap_or(token)
}

/// Whether a green run actually collected tests.
///
/// T-04 zero-collection: a filter that matches nothing still exits 0. The
/// observed forms (reproduced on this host) are `cargo test <filter>` printing
/// `running 0 tests` then `test result: ok. 0 passed; ...`; pytest exiting 5
/// with `no tests ran`; `--passWithNoTests`; and a `-k`/`--deselect` selection
/// that deselects everything. The exit code proves the runner started, not
/// that a test was evaluated, so a zero-collected run is never verification
/// evidence.
///
/// Scoped to what the output actually states: when the tool prints no count at
/// all, this returns true and the other predicates still decide. That keeps a
/// false negative (an extra review call) cheaper than a false green.
pub fn collected_a_test(output: &str) -> bool {
    static ZERO_BOUNDED_RX: OnceLock<Regex> = OnceLock::new();
    let text = output.to_ascii_lowercase();
    for empty in [
        "running 0 tests",
        "test result: ok. 0 passed",
        "no tests ran",
        "0 tests collected",
        "collected 0 items",
        "no test files found",
        "no tests were found",
        "0 passing",
        "tests run: 0",
        "ran 0 tests",
    ] {
        if text.contains(empty) {
            return false;
        }
    }
    let rx = ZERO_BOUNDED_RX.get_or_init(|| {
        Regex::new(r"(?i)\b(?:0\s+examples?|tests?\s+failed\s+out\s+of\s+0)\b")
            .expect("static zero-collected bounded regex")
    });
    !rx.is_match(output)
}

/// Whether a command line's exit status can be trusted as the test run's.
///
/// The corpus's T-04 measured that 1,514 of 2,084 agent test runs (73%) were
/// piped through `tail` or `head`. Without `pipefail` the pipeline's status is
/// the LAST command's, so a failing suite exits 0 and the visible text still
/// reads green. A pipe into a pager, a filter, or a second command therefore
/// makes the recorded exit code authoritative for the wrong program, and the
/// receipt cannot be verification evidence.
///
/// This is a deterministic, local check: it costs no provider tokens and does
/// not depend on the model's narration. `pipefail` restores the leftmost
/// non-zero status, so an explicit `set -o pipefail` keeps the exit code
/// trustworthy.
pub fn exit_status_is_authoritative(cmd: &str) -> bool {
    !has_unpipfail_pipe(cmd)
}

/// Detect a shell construct whose exit status belongs to another command.
///
/// Two forms mask the test program's status:
/// * a pipeline (`a | b`, `a |& b`): the status is the LAST command's, so a
///   failing suite piped into `tail` exits 0;
/// * a boolean-or (`a || b`): `b` runs on failure and its status replaces
///   `a`'s, so `cargo test || echo failed` also exits 0.
///
/// `a && b` is safe: `b` runs only on success, so a non-zero status still
/// proves `a` failed. `pipefail` makes a pipeline report the leftmost
/// non-zero status, so it restores the pipeline case only; it does not change
/// `||`, which therefore stays untrusted even with `pipefail`.
///
/// Deliberately narrow: a false positive silently downgrades a real green run,
/// so pipes and `||` inside quotes or escaped are treated as data.
fn has_unpipfail_pipe(cmd: &str) -> bool {
    let pipefail = cmd.contains("pipefail");
    let chars: Vec<char> = cmd.chars().collect();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if escaped {
            escaped = false;
            index += 1;
            continue;
        }
        match ch {
            '\\' if quote != Some('\'') => escaped = true,
            '\'' | '"' => match quote {
                None => quote = Some(ch),
                Some(open) if open == ch => quote = None,
                Some(_) => {}
            },
            '|' if quote.is_none() => {
                if chars.get(index + 1) == Some(&'|') {
                    // `a || b` masks the failure regardless of pipefail.
                    return true;
                }
                // `a | b` masks unless pipefail restores the leftmost status.
                if !pipefail {
                    return true;
                }
                // Skip the rest of this pipeline operator (`|&`).
                index += 1;
            }
            _ => {}
        }
        index += 1;
    }
    false
}

/// `_scrub_receipt_text` (`context.py:462-483`): the five PAIRED wrapper rules
/// only, applied in order. The unterminated-wrapper rule is deliberately NOT
/// ported — a lone `<system>` in a receipt is file truth and must survive.
pub fn scrub_receipt_text(text: &str) -> String {
    let mut out = text.to_owned();
    for (pattern, replacement) in injection_patterns() {
        out = pattern.replace_all(&out, *replacement).into_owned();
    }
    out
}

fn injection_patterns() -> &'static [(Regex, &'static str)] {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            (r"(?is)<system>.*?</system>", "[redacted: <system> block]"),
            (
                r"(?is)<ip_reminder>.*?</ip_reminder>",
                "[redacted: ip_reminder block]",
            ),
            (
                r"(?is)<harness_hint>.*?</harness_hint>",
                "[redacted: harness_hint block]",
            ),
            (
                r"(?is)<assistant-hint>.*?</assistant-hint>",
                "[redacted: assistant-hint block]",
            ),
            (
                r"(?i)\[harness hint:[^\]]*\]",
                "[redacted: harness-hint prose]",
            ),
        ]
        .into_iter()
        .map(|(pattern, replacement)| {
            (
                Regex::new(pattern).expect("static evidence scrub pattern"),
                replacement,
            )
        })
        .collect()
    })
}

fn exit_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| Regex::new(r"^exit=(-?\d+)").expect("static outcome pattern"))
}

fn verify_cmd_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        // Python `\s` is White_Space PLUS U+001C..U+001F (`PY_SPACE_CLASS`).
        let sp = format!("[{}]", super::pager::PY_SPACE_CLASS);
        // C2: CPython re.I folds U+0130/U+0131 onto i/I; Rust's simple case
        // folding has no entry for either (`PY_I_CLASS`).
        Regex::new(&format!(
            "(?i)pytest|un{i}ttest|nose2|tox|nox|make{sp}+test|just{sp}+test|\
             cargo{sp}+test|go{sp}+test|npm{sp}+(run{sp}+)?test|pnpm{sp}+test|\
             yarn{sp}+test|bun{sp}+test|v{i}test|jest|mvn{sp}+test|gradle{sp}+?test|\
             gradlew{sp}+test|dotnet{sp}+test|rake{sp}+test|phpun{i}t|rspec|ctest",
            sp = sp,
            i = super::pager::PY_I_CLASS
        ))
        .expect("static VERIFY_RX_CMD")
    })
}

/// The Python `\b`/`\s` classes spelled explicitly (E1, the F4d-H1 class).
/// Rust's `\b`/`\s` are NOT Python's: `\b` uses a different word set
/// (Alphabetic+M+Nd+Pc+Join_Control vs Python's L/Nd/Nl/No/_) and `\s` omits
/// U+001C..U+001F. A false green here fabricates a ✓verify for a red suite.
fn verify_fail_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        let s = py_word_start();
        let e = py_word_end();
        let sp = format!("[{}]", super::pager::PY_SPACE_CLASS);
        Regex::new(&format!(
            // M1: NO trailing `{e}` after `failures?` — the `:`/`=` separator
            // is already non-word, so Python's `\b` is satisfied without
            // consuming it; a consuming class here ate the separator and the
            // marker never matched (`failures=1` read as green).
            "(?i)(?:{s}[1-9]\\d*{sp}+fa{i}led{e}|\
             {s}[1-9]\\d*{sp}+tests?{sp}+fa{i}led{e}|\
             {s}[1-9]\\d*{sp}+fa{i}lures?{e}|\
             {s}Traceback{e}|\
             {s}fa{i}lures?{sp}*[:=]{sp}*[1-9]|\
             {s}Fa{i}lures:{sp}*[1-9]|\
             {s}no tests ran{e}|{s}0 tests?{e}|{s}0{sp}+examples?{e}|\
             {s}all tests? fa{i}led{e}|{s}bu{i}ld fa{i}led{e}|\
             {s}comp{i}lat{i}on fa{i}led{e}|\
             {s}ex{i}t(?:ed)? (?:w{i}th )?(?:code )?[1-9])",
            s = s,
            e = e,
            sp = sp,
            i = super::pager::PY_I_CLASS
        ))
        .expect("static _VERIFY_FAIL")
    })
}

fn ctest_pass_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        let s = py_word_start();
        let e = py_word_end();
        let sp = format!("[{}]", super::pager::PY_SPACE_CLASS);
        Regex::new(&format!(
            "(?i){s}100%{sp}+tests{sp}+passed,{sp}*0{sp}+tests?{sp}+fa{i}led{sp}+out{sp}+of{sp}+[1-9]\\d*{e}",
            s = s,
            e = e,
            sp = sp,
            i = super::pager::PY_I_CLASS
        ))
        .expect("static _CTEST_PASS")
    })
}

fn verify_fail_marker_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        let e = py_word_end();
        let sp = format!("[{}]", super::pager::PY_SPACE_CLASS);
        Regex::new(&format!(
            "(?m)^{sp}*(?:FAILED|ERROR|FAIL){e}",
            sp = sp,
            e = e
        ))
        .expect("static _VERIFY_FAIL_MARKER")
    })
}

fn verify_pass_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        let s = py_word_start();
        let e = py_word_end();
        let sp = format!("[{}]", super::pager::PY_SPACE_CLASS);
        Regex::new(&format!(
            "(?i)(?:{s}\\d+{sp}+passed{e}|\
             {s}100%{sp}+tests{sp}+passed,{sp}*0{sp}+tests?{sp}+fa{i}led{sp}+out{sp}+of{sp}+[1-9]\\d*{e}|\
             {s}[1-9]\\d*{sp}+examples?,{sp}*0{sp}+fa{i}lures?{e}|\
             {s}OK{e}|{s}SUCCESS{e}|{s}BU{i}LD SUCCESSFUL{e}|\
             {s}Tests run:{sp}*\\d+,{sp}*Fa{i}lures:{sp}*0{e}|\
             {s}test result:{sp}*ok{e}|{s}All tests passed{e}|\
             {s}d{i}d not fa{i}l{e}|\
             {s}ex{i}t(?:ed)?{sp}+(?:w{i}th{sp}+)?(?:code{sp}+)?0{e})",
            s = s,
            e = e,
            sp = sp,
            i = super::pager::PY_I_CLASS
        ))
        .expect("static _VERIFY_PASS")
    })
}

// ---- the block ------------------------------------------------------------

/// Python-shaped JSON for the >12 offload index: default `", "`/`": "`
/// separators, insertion key order (`id, name, arguments, status, event` then
/// `result, result_event, exit_code` on a tool_result row) and `verify` ONLY
/// for exec rows. `ensure_ascii=False` is serde_json's default (non-ASCII
/// characters stay raw; control characters are escaped like Python).
fn offload_json(rows: &[ReceiptRow], indexes: &[usize]) -> String {
    fn string(value: &str) -> String {
        serde_json::to_string(value).unwrap_or_default()
    }
    let mut out = String::from("[");
    for (position, &index) in indexes.iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        let row = &rows[index];
        out.push_str(&format!(
            "{{\"id\": {}, \"name\": {}, \"arguments\": {}, \"status\": {}, \"event\": {}",
            string(&row.id),
            string(&row.name),
            py_json(&row.arguments),
            string(&row.status),
            row.event
        ));
        if row.result_event.is_some() {
            out.push_str(&format!(
                ", \"result\": {}, \"result_event\": {}, \"exit_code\": {}",
                string(row.result.as_deref().unwrap_or("")),
                row.result_event.unwrap_or(row.event),
                match &row.exit_code {
                    Some(value) => py_json(value),
                    None => "null".to_owned(),
                }
            ));
        }
        if row.name == "exec" {
            out.push_str(if row.verify {
                ", \"verify\": true"
            } else {
                ", \"verify\": false"
            });
        }
        out.push('}');
    }
    out.push(']');
    out
}

/// `context.evidence_block` (`context.py:348-459`).
pub fn evidence_block(events: &[Value], input: &EvidenceInput<'_>) -> EvidenceRender {
    render(events, input, None)
}

pub(super) fn render(
    events: &[Value],
    input: &EvidenceInput<'_>,
    native: Option<&super::tool_observations::Observations>,
) -> EvidenceRender {
    let rows = receipts(events);
    let mut unresolved: Vec<usize> = Vec::new();
    let mut resolved: Vec<usize> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if row.status == "uncertain" {
            if row.name == "exec"
                && row
                    .result_event
                    .is_some_and(|n| native.is_some_and(|view| view.process_only.contains(&n)))
            {
                continue;
            }
            unresolved.push(index);
        } else {
            resolved.push(index);
        }
    }

    // ---- recent window / cutoff elision (`:368-386`) ----
    let mut elided_visible = 0_usize;
    let mut recent: Vec<usize> = Vec::new();
    match input.visible_since {
        None => {
            let start = resolved.len().saturating_sub(RECENT_MAX);
            recent.extend_from_slice(&resolved[start..]);
        }
        Some(visible_since) => {
            for &index in &resolved {
                let at = rows[index].result_event.unwrap_or(rows[index].event);
                if visible_since <= 0 || at >= visible_since as u64 {
                    elided_visible += 1;
                } else {
                    recent.push(index);
                }
            }
            // filter FIRST, then slice — slice-then-filter renders 9 not 12.
            let start = recent.len().saturating_sub(RECENT_MAX);
            recent.drain(..start);
        }
    }

    // ---- grouping (`:392-400`): insertion order, latest wins, count grows ----
    type GroupKey = (String, String, String);
    let mut groups: Vec<(GroupKey, (usize, usize))> = Vec::new();
    let mut group_index: HashMap<GroupKey, usize> = HashMap::new();
    for &index in &unresolved {
        let row = &rows[index];
        let target = receipt_target(row);
        let key: GroupKey = (
            row.name.clone(),
            truncate_chars(&one_line(&target), GROUP_TARGET_KEY_CHARS),
            truncate_chars(
                &one_line(row.result.as_deref().unwrap_or("")),
                GROUP_RESULT_KEY_CHARS,
            ),
        );
        match group_index.get(&key) {
            Some(&slot) => {
                groups[slot].1 .0 += 1;
                groups[slot].1 .1 = index;
            }
            None => {
                group_index.insert(key.clone(), groups.len());
                groups.push((key, (1, index)));
            }
        }
    }

    // Count all verified receipts, including those outside the rendered window.
    let verify_count = rows.iter().filter(|row| row.verify).count();

    // ---- shape split (`:425-431`) ----
    let unresolved_render: Vec<(usize, usize)> = if input.visible_since.is_none() {
        unresolved.iter().map(|&index| (1, index)).collect()
    } else {
        groups.iter().map(|(_, value)| (value.0, value.1)).collect()
    };
    if input.visible_since.is_some() && unresolved_render.is_empty() && recent.is_empty() {
        // Nothing here the dialogue does not already show: no block at all.
        return EvidenceRender {
            text: String::new(),
            bytes: 0,
            verify_count,
            unresolved_rows: unresolved.len(),
            resolved_rows: resolved.len(),
            unresolved_groups: groups.len(),
            rendered_rows: 0,
            elided_visible,
            offload_path: None,
            offload_failed: false,
        };
    }

    let mut lines: Vec<String> = vec![
        format!(
            "<execution-evidence journal=\"{}\">",
            input.journal.unwrap_or("")
        ),
        "Receipts outrank narrative summaries. Success describes this operation only.".to_owned(),
        format!("verification receipts: {verify_count}"),
    ];
    let mut offload_path: Option<String> = None;
    let mut offload_failed = false;
    if unresolved.len() > UNRESOLVED_OFFLOAD_THRESHOLD {
        // The threshold and the dumped rows both use the RAW unresolved list
        // (never the group count) — evidence-block.md trap 2.
        let content = offload_json(&rows, &unresolved);
        match input.scratch.offload(OFFLOAD_TAG, &content).filter(|path| {
            !path.is_empty() && input.scratch.stored_bytes(path) == Some(content.len() as u64)
        }) {
            Some(path) => {
                lines.push(format!(
                    "{} uncertain operations; full index: {path}",
                    unresolved.len()
                ));
                offload_path = Some(path);
            }
            None => {
                // Keep the preview rows and make the unavailable index explicit.
                lines.push(format!(
                    "{} uncertain operations; full index unavailable",
                    unresolved.len()
                ));
                offload_failed = true;
            }
        }
    }
    let unresolved_tail_start = unresolved_render.len().saturating_sub(RECENT_MAX);
    for &(count, index) in &unresolved_render[unresolved_tail_start..] {
        let row = &rows[index];
        let target = receipt_target(row);
        let result = scrub_receipt_text(row.result.as_deref().unwrap_or(""));
        let repeat = if count > 1 {
            format!(" ×{count}")
        } else {
            String::new()
        };
        let at = row.result_event.unwrap_or(row.event);
        if row.name == "exec" && native.is_some_and(|view| view.summarized.contains(&at)) {
            lines.push(format!("ev:{at} exec file changes unverified{repeat}"));
            continue;
        }
        lines.push(format!(
            "{} {} {} -> {}{} (event {}) {}",
            row.id,
            row.name,
            truncate_chars(&scrub_receipt_text(&target), TARGET_RENDER),
            row.status,
            repeat,
            at,
            truncate_chars(&result, RESULT_UNRESOLVED)
        ));
    }
    for &index in &recent {
        let row = &rows[index];
        let result = scrub_receipt_text(row.result.as_deref().unwrap_or(""));
        let at = row.result_event.unwrap_or(row.event);
        if row.status == "failed" {
            lines.push(format!(
                "{} {} {} -> {} (event {}) {}",
                row.id,
                row.name,
                truncate_chars(&scrub_receipt_text(&receipt_target(row)), TARGET_RENDER),
                row.status,
                at,
                truncate_chars(&result, RESULT_UNRESOLVED)
            ));
        } else {
            let marker = if row.verify { " ✓verify" } else { "" };
            lines.push(format!(
                "{} {} -> {}{} (event {}) {}",
                row.id,
                row.name,
                row.status,
                marker,
                at,
                truncate_chars(&result, RESULT_RESOLVED)
            ));
        }
    }
    if elided_visible > 0 {
        lines.push(format!(
            "({elided_visible} resolved receipt(s) not repeated here — each stands as its own tool result in this dialogue)"
        ));
    }
    let guidance = if native.is_some() {
        "Check actual state before repeating an uncertain effect."
    } else {
        "Older operations: memory(action=\"history\", pattern=\"...\"). Never repeat uncertain effects without checking actual state."
    };
    lines.push(guidance.into());
    let text = format!("{}\n</execution-evidence>", lines.join("\n"));
    let rendered_rows = unresolved_render.len().min(RECENT_MAX) + recent.len();
    EvidenceRender {
        bytes: text.chars().count(),
        text,
        verify_count,
        unresolved_rows: unresolved.len(),
        resolved_rows: resolved.len(),
        unresolved_groups: groups.len(),
        rendered_rows,
        elided_visible,
        offload_path,
        offload_failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T-04 zero collection: reproduced on this host as
    /// `cargo test -p kepik-core --lib no_such_test_zzz` printing
    /// `running 0 tests` / `test result: ok. 0 passed` with exit status 0.
    #[test]
    fn a_zero_collected_run_is_not_evidence() {
        for empty in [
            "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1497 filtered out; finished in 0.00s",
            "test result: ok. 0 passed; 0 failed",
            "no tests ran in 0.01s",
            "0 tests collected",
            "collected 0 items",
            "No test files found, exiting with code 0",
            "0 passing (2ms)",
            "Tests run: 0, Failures: 0",
            "Ran 0 tests in 0.001s",
            "RUNNING 0 TESTS",
        ] {
            assert!(
                !collected_a_test(empty),
                "a run that collected nothing proves nothing: {empty:?}"
            );
        }
        for real in [
            "running 12 tests\ntest result: ok. 12 passed; 0 failed",
            "3 passed in 0.2s",
            "test result: ok. 1480 passed; 0 failed; 17 ignored",
            "",
        ] {
            assert!(
                collected_a_test(real),
                "this run collected at least one test (or states no count): {real:?}"
            );
        }
    }

    /// T-04 inline-eval spoof: a command that merely MENTIONS a test runner
    /// inside a string is not a test run, whatever it prints.
    #[test]
    fn only_direct_test_invocations_count() {
        for spoof in [
            "echo \"cargo test: 3 passed\"",
            "echo 'pytest 3 passed'",
            "python -c \"print('3 passed')\"",
            "python3 -c \"print('cargo test ok')\"",
            "node -e \"console.log('jest passed')\"",
            "printf 'cargo test 3 passed\\n'",
            "true",
            "git status",
            "cargo build",
            "cargo buıld",
            "ls -la",
            "cat pytest.log",
            "grep -r 'cargo test' .",
            "bash -c \"cargo test\"",
            "xargs cargo test",
        ] {
            assert!(
                !is_direct_test_command(spoof),
                "this only mentions a test runner: {spoof}"
            );
        }
        for direct in [
            "cargo test",
            "cargo test --workspace",
            "cargo +nightly test",
            "cd crates/kepik-core && cargo test",
            "FOO=1 cargo test",
            "env RUST_LOG=info cargo test",
            "time cargo test",
            "timeout 300 cargo test",
            "pytest -q",
            "python -m pytest tests/",
            "python3 -m unittest",
            "./gradlew test",
            "make test",
            "make testing",
            "go test ./...",
            "npm test",
            "npm run test",
            "yarn test",
            "bun test",
            "jest --ci",
            "mvn test",
            "dotnet test",
            "ctest",
            "rspec",
            "phpunit",
        ] {
            assert!(
                is_direct_test_command(direct),
                "this invokes a test runner directly: {direct}"
            );
        }
        // A pipeline still counts when the runner is a direct stage; the
        // exit-status predicate separately rejects the masked status.
        assert!(is_direct_test_command("cargo test | tail -5"));
        // A quoted pipe is data.
        assert!(is_direct_test_command("pytest -k 'a|b'"));
    }

    /// T-04 vacuous green: a pipeline's status belongs to its LAST command, so
    /// a failing suite piped into `tail` still exits 0 and reads green.
    #[test]
    fn piped_test_commands_have_no_authoritative_exit_status() {
        for masked in [
            "cargo test | tail -20",
            "cargo test 2>&1 | tail",
            "pytest | head",
            "cargo test | grep -v warning",
            "cargo test|cat",
            "cargo test |& tail",
            "cargo test | tee /tmp/out",
            "go test ./... | wc -l",
            "cargo test || echo failed",
            "cargo test || true",
            "set -o pipefail; cargo test || echo failed",
        ] {
            assert!(
                !exit_status_is_authoritative(masked),
                "a pipe makes the exit status belong to another command: {masked}"
            );
        }
        // pipefail restores the leftmost non-zero status.
        for trusted in [
            "cargo test",
            "cargo test --all",
            "set -o pipefail; cargo test | tail -20",
            "set -euo pipefail && cargo test | tail",
            "pytest -q",
            "rustfmt --check",
            "cargo test > /tmp/out 2>&1",
            "cargo test && echo ok",
        ] {
            assert!(
                exit_status_is_authoritative(trusted),
                "this command's status is the test program's own: {trusted}"
            );
        }
        // A pipe inside quotes is data, not a pipeline.
        assert!(exit_status_is_authoritative("cargo test -- --filter 'a|b'"));
        assert!(exit_status_is_authoritative(
            "python -c \"print('a|b')\" && cargo test"
        ));
        // An escaped pipe is a literal argument.
        assert!(exit_status_is_authoritative("cargo test 'a\\|b'"));
    }
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::cell::RefCell;

    const CASES: &str =
        include_str!("../../../../fixtures/context-memory/evidence_block_v1/cases.json");

    fn fixture() -> Value {
        serde_json::from_str(CASES).expect("checked-in evidence corpus parses")
    }

    fn arm<'a>(fixture: &'a Value, scenario: &str, name: &str) -> &'a Value {
        &fixture["scenarios"][scenario][name]
    }

    fn events_of(fixture: &Value, scenario: &str) -> Vec<Value> {
        fixture["scenarios"][scenario]["events"]
            .as_array()
            .expect("scenario events")
            .clone()
    }

    fn lines_of(text: &str) -> Vec<String> {
        if text.is_empty() {
            Vec::new()
        } else {
            text.split('\n').map(str::to_owned).collect()
        }
    }

    /// The fixture normalization: `sha256[:24]` scratch digest -> `<DIGEST>`.
    /// Anchored to the scratch FILENAME so a long `a` run in receipt text is
    /// never mistaken for a digest. The real digest/sha256 is asserted in T15.
    fn normalize_digest(text: &str) -> String {
        regex::Regex::new(r"unresolved-receipts-[0-9a-f]{24}\.txt")
            .unwrap()
            .replace_all(text, "unresolved-receipts-<DIGEST>.txt")
            .into_owned()
    }

    /// The fixture journal placeholder is injected verbatim, so the renders
    /// compare byte-for-byte with the checked-in oracle blocks.
    fn render(
        events: &[Value],
        visible_since: Option<i64>,
        scratch: &dyn ScratchWriter,
    ) -> EvidenceRender {
        evidence_block(
            events,
            &EvidenceInput {
                journal: Some("<SESSION_DIR>/events.jsonl"),
                visible_since,
                scratch,
            },
        )
    }

    fn render_arm(
        fixture: &Value,
        scenario: &str,
        name: &str,
        scratch: &dyn ScratchWriter,
    ) -> EvidenceRender {
        let value = &arm(fixture, scenario, name)["kwargs"]["visible_since"];
        let visible_since = match value {
            Value::Null => None,
            Value::Number(number) => Some(number.as_i64().expect("i64 cutoff")),
            other => panic!("non-integer fixture cutoff {other:?}"),
        };
        render(&events_of(fixture, scenario), visible_since, scratch)
    }

    fn assert_arm(fixture: &Value, scenario: &str, name: &str, scratch: &dyn ScratchWriter) {
        let expected = arm(fixture, scenario, name);
        let render = render_arm(fixture, scenario, name, scratch);
        assert_eq!(
            normalize_digest(&render.text),
            expected["block"].as_str().expect("fixture block"),
            "{scenario}.{name} must be byte-identical"
        );
        assert_eq!(
            serde_json::to_value(lines_of(&normalize_digest(&render.text))).unwrap(),
            expected["lines"],
            "{scenario}.{name} line split must match (the fixture `bytes` field is\n pre-normalization; multibyte_bytes_is_character_count asserts the normalized\n character count, T10 — D4 correction)"
        );
    }

    struct MemoryScratch {
        files: RefCell<HashMap<String, String>>,
        calls: RefCell<usize>,
    }

    impl MemoryScratch {
        fn new() -> Self {
            Self {
                files: RefCell::new(HashMap::new()),
                calls: RefCell::new(0),
            }
        }

        fn calls(&self) -> usize {
            *self.calls.borrow()
        }

        fn contents(&self) -> Vec<(String, String)> {
            let mut rows: Vec<(String, String)> = self
                .files
                .borrow()
                .iter()
                .map(|(path, content)| (path.clone(), content.clone()))
                .collect();
            rows.sort();
            rows
        }
    }

    impl ScratchWriter for MemoryScratch {
        fn offload(&self, tag: &str, content: &str) -> Option<String> {
            *self.calls.borrow_mut() += 1;
            let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
            // T16: the production format is ONE tested helper, never a
            // test-local copy of the sha256[:24] contract.
            let path = format!(
                "<SESSION_DIR>/scratch/{}",
                super::super::pager::offload_file_name(tag, &digest)
            );
            self.files
                .borrow_mut()
                .insert(path.clone(), content.to_owned());
            Some(path)
        }

        fn stored_bytes(&self, path: &str) -> Option<u64> {
            self.files
                .borrow()
                .get(path)
                .map(|content| content.len() as u64)
        }
    }

    struct ProbeScratch {
        files: RefCell<HashMap<String, String>>,
    }

    impl ProbeScratch {
        fn new() -> Self {
            Self {
                files: RefCell::new(HashMap::new()),
            }
        }
    }

    impl ScratchWriter for ProbeScratch {
        fn offload(&self, tag: &str, content: &str) -> Option<String> {
            let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
            let path = format!(
                "<HOME>/sessions/<SID>/scratch/{}",
                super::super::pager::offload_file_name(tag, &digest)
            );
            self.files
                .borrow_mut()
                .insert(path.clone(), content.to_owned());
            Some(path)
        }

        fn stored_bytes(&self, path: &str) -> Option<u64> {
            self.files
                .borrow()
                .get(path)
                .map(|content| content.len() as u64)
        }
    }

    struct FailingScratch;

    impl ScratchWriter for FailingScratch {
        fn offload(&self, _tag: &str, _content: &str) -> Option<String> {
            None
        }

        fn stored_bytes(&self, _path: &str) -> Option<u64> {
            None
        }
    }

    fn row_with_arguments(arguments: Value) -> ReceiptRow {
        ReceiptRow {
            id: "x".into(),
            name: "n".into(),
            arguments,
            status: "uncertain".into(),
            event: 1,
            result: None,
            result_event: None,
            exit_code: None,
            verify: false,
        }
    }

    // T1
    #[test]
    fn evidence_pager_shape_byte_identical_a() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        assert_arm(&fixture, "A_uncertain_repeats", "pager_vs0", &scratch);
        let render = render_arm(&fixture, "A_uncertain_repeats", "pager_vs0", &scratch);
        assert!(
            render
                .text
                .contains("cU2 edit kern/engine/loop.py -> uncertain ×2 (event 5) "),
            "latest row wins, repeat count with U+00D7 and a LEADING space, and the\n empty-result trailing space must all survive: {:?}",
            render.text
        );
        assert!(
            !render.text.contains("cU1 edit"),
            "keep-first grouping would render cU1 instead of the latest cU2"
        );
        assert_eq!(
            render.rendered_rows, 2,
            "2 unresolved groups; the one resolved receipt is elided (result_event >= 0)"
        );
    }

    // T2
    #[test]
    fn evidence_review_shape_byte_identical_a_c1_c2_e2_j_k_l_g_h() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        let arms = [
            ("A_uncertain_repeats", "review"),
            ("C1_verify_outside_recent", "review"),
            ("C2_verify_recent", "review"),
            ("E2_no_receipts", "review"),
            ("J_duplicate_call_id", "review"),
            ("K_outcome_fallbacks", "review"),
            ("L_multibyte", "review"),
            ("G_scrub", "review"),
            ("H_statuses", "review"),
        ];
        let mut arms_checked = 0_usize;
        for (scenario, name) in arms {
            assert_arm(&fixture, scenario, name, &scratch);
            arms_checked += 1;
        }
        assert_eq!(arms_checked, 9, "a silently skipped arm cannot pass");
    }

    // T3 (pure half; the assembler half is asserted in T25 at the no-evidence arm)
    #[test]
    fn all_resolved_pager_renders_nothing() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        for (scenario, name) in [
            ("E_all_resolved", "pager_vs0"),
            ("E2_no_receipts", "pager_vs0"),
        ] {
            let expected = arm(&fixture, scenario, name);
            assert_eq!(expected["block"].as_str().unwrap(), "");
            let render = render_arm(&fixture, scenario, name, &scratch);
            assert_eq!(render.text, "", "{scenario}: no message at all");
            assert_eq!(render.bytes, 0);
            assert_eq!(render.rendered_rows, 0);
        }
    }

    // T4
    #[test]
    fn all_resolved_review_renders_header_only() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        assert_arm(&fixture, "E2_no_receipts", "review", &scratch);
        let render = render_arm(&fixture, "E2_no_receipts", "review", &scratch);
        assert!(render.text.starts_with("<execution-evidence journal="));
        assert!(render.text.ends_with("</execution-evidence>"));
        assert!(!render.text.ends_with('\n'));
        assert_eq!(render.verify_count, 0);
    }

    // T5
    #[test]
    fn uncertain_groups_keep_latest_and_count() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        let render = render_arm(&fixture, "A_uncertain_repeats", "pager_vs0", &scratch);
        let unresolved: Vec<&str> = render
            .text
            .lines()
            .filter(|line| line.starts_with("cU"))
            .collect();
        assert_eq!(unresolved.len(), 2, "cU1/cU2 collapse into one group");
        assert!(
            unresolved[0].contains("cU2"),
            "latest row replaces the earlier"
        );
        assert!(unresolved[0].contains(" ×2"));
        assert!(!unresolved[1].contains('×'));
    }

    // T6
    #[test]
    fn grouping_uses_raw_target() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        assert_arm(&fixture, "M_grouping_raw_key", "pager_vs0", &scratch);
        let render = render_arm(&fixture, "M_grouping_raw_key", "pager_vs0", &scratch);
        let rows: Vec<&str> = render
            .text
            .lines()
            .filter(|line| line.starts_with("cM"))
            .collect();
        assert_eq!(
            rows.len(),
            3,
            "grouping on the SCRUBBED target would collapse cM1/cM2 into 2 groups"
        );
        assert!(rows[0].contains("dir/[redacted: <system> block]/f.py"));
        assert!(rows[1].contains("dir/[redacted: <system> block]/f.py"));
    }

    // T7
    #[test]
    fn grouping_key_truncates_to_80_chars() {
        let shared = "x".repeat(80);
        let events = vec![
            json!({"n": 1, "kind": "assistant", "text": "a", "tool_calls": [
                {"id": "g1", "name": "edit", "arguments": {"path": format!("{shared}A")}}
            ]}),
            json!({"n": 2, "kind": "action", "call_id": "g1", "text": "boom"}),
            json!({"n": 3, "kind": "assistant", "text": "b", "tool_calls": [
                {"id": "g2", "name": "edit", "arguments": {"path": format!("{shared}B")}}
            ]}),
            json!({"n": 4, "kind": "action", "call_id": "g2", "text": "boom"}),
        ];
        let scratch = MemoryScratch::new();
        let render = render(&events, Some(0), &scratch);
        assert_eq!(render.unresolved_groups, 1, "target key is [:80]");
        assert_eq!(render.rendered_rows, 1);
        assert!(render.text.contains(" ×2"));
        assert!(
            render.text.contains("x".repeat(80).as_str()),
            "the render keeps the ORIGINAL (untruncated) 81-char target"
        );
    }

    // T8
    #[test]
    fn verify_tally_counts_all_rows() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        let outside = render_arm(
            &fixture,
            "C1_verify_outside_recent",
            "pager_vs_high",
            &scratch,
        );
        assert!(
            outside.text.contains("\nverification receipts: 1\n"),
            "the verified exec row sits OUTSIDE recent[-12:]"
        );
        assert!(
            !outside.text.contains("✓verify"),
            "no rendered row carries the marker in C1"
        );
        assert_eq!(outside.verify_count, 1);
        let recent = render_arm(&fixture, "C2_verify_recent", "review", &scratch);
        assert_eq!(recent.text.matches("✓verify").count(), 1);
        assert_eq!(recent.verify_count, 1);
    }

    // T9
    #[test]
    fn verification_negative_first() {
        let fixture = fixture();
        let cases = fixture["verify_cases"].as_array().unwrap();
        assert_eq!(
            cases.len(),
            34,
            "18 ASCII + 9 Python \\b/\\s Unicode shapes (E1) + 2 Unicode word/space \
             shapes (C1) + 5 separator-adjacent failure forms (M1)"
        );
        for case in cases {
            let output = case["output"].as_str().unwrap();
            let exit_code = match &case["exit_code"] {
                Value::Null => None,
                value => Some(value.as_i64().unwrap()),
            };
            assert_eq!(
                verification_receipt(output, exit_code),
                case["verification_receipt"].as_bool().unwrap(),
                "verification_receipt({output:?}, {exit_code:?})"
            );
        }
        assert!(!verification_receipt("3 passed, 1 failed", None));
        assert!(verification_receipt("3 passed, 0 failed", None));
        assert!(!verification_receipt("no tests ran", None));
        assert!(!verification_receipt("3 passed", Some(1)));
        assert!(!verification_receipt("FAILED tests/x.py::y", None));
        assert!(
            verification_receipt("3 passed, failed tests/x.py::y", None),
            "the bare marker is case-SENSITIVE: lowercase 'failed' is not a marker,\n so the passing tally wins"
        );
    }

    // M1 (cross-slice review): the `failures?` marker must match the
    // SEPARATOR-ADJACENT forms exactly like Python's
    // `\bfailures?\b\s*[:=]\s*[1-9]`. The old port spelled the trailing `\b`
    // as a CONSUMING class, so the class ate the `:`/`=` and the marker never
    // matched: "3 passed\nfailures=1" read as a VERIFICATION RECEIPT (a red
    // suite reported as green). The separator is already non-word, so the
    // trailing `\b` needs no class of its own.
    #[test]
    fn verify_fail_marker_matches_separator_adjacent_forms() {
        for output in [
            "3 passed\nfailures=1",
            "3 passed\nfailure:1",
            "3 passed\nfailure=1",
            "3 passed\nFAILURE:1",
            "3 passed\nFAILURES=1",
            "failures=1",
            "failure:1",
        ] {
            assert!(
                !verification_receipt(output, None),
                "a red suite must never read as a verification receipt: {output:?}"
            );
        }
        // The green form still reads green.
        assert!(verification_receipt("3 passed", None));
    }

    // C1 (cross-slice review): the verify markers use PYTHON's `\b`/`\s`
    // classes, not Rust's: a combining mark IS a Python word char (so
    // "3 passed\u{301}" is still a pass) while U+00B2 is NOT (so "3
    // passed\u{b2}" is neither a pass nor a fail marker).
    #[test]
    fn verify_markers_use_python_unicode_word_and_space_classes() {
        assert!(
            verification_receipt("3 passed\u{301}", None),
            "a combining acute is a Python word char: the marker still ends the word"
        );
        assert!(
            !verification_receipt("3 passed\u{b2}", None),
            "U+00B2 is NOT a Python word char: 'passed' is still open, so no marker"
        );
        assert!(
            !verification_receipt("FAILED\u{301} x\n3 passed", None),
            "the fail marker must not be cut by a combining mark"
        );
        assert!(
            verification_receipt("3\u{1c}passed", None),
            "Python's \\s includes U+001C..U+001F"
        );
    }

    // C2 (cross-slice review): CPython's `re.I` folds U+0131 (dotless i) onto
    // `i`; Rust's simple case folding does not, so the port spelled the
    // Turkish-i letters out.
    #[test]
    fn verify_cmd_regex_uses_cp_python_case_folding() {
        assert!(
            is_test_cmd("un\u{131}ttest"),
            "CPython re.I matches 'unıttest' against /unittest/"
        );
        assert!(
            !is_test_cmd("cargo bu\u{131}ld"),
            "the command filter is a POSITIVE filter: 'cargo build' is not a test run"
        );
    }

    // T10
    #[test]
    fn verify_cmd_regex_matches_oracle() {
        let fixture = fixture();
        let cases = fixture["verify_cmd_cases"].as_array().unwrap();
        assert_eq!(cases.len(), 33, "table length pins non-vacuity");
        for case in cases {
            let cmd = case["cmd"].as_str().unwrap();
            assert_eq!(
                is_test_cmd(cmd),
                case["matches_VERIFY_RX_CMD"].as_bool().unwrap(),
                "is_test_cmd({cmd:?})"
            );
        }
        assert!(
            is_test_cmd("make testing"),
            "no trailing boundary in the oracle"
        );
        assert!(!is_test_cmd("cargo build"));
        assert!(!is_test_cmd("ls -la"));
        assert!(!is_test_cmd(""));
    }

    // T11
    #[test]
    fn failed_keeps_target_succeeded_drops() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        assert_arm(&fixture, "C2_verify_recent", "review", &scratch);
        let c2 = render_arm(&fixture, "C2_verify_recent", "review", &scratch);
        for line in [
            "cF1 exec pytest tests/ -q -> failed (event 5) 1 failed, 4 passed",
            "cP1 exec -> succeeded ✓verify (event 8) 5 passed in 1.2s",
            "cR1 read -> succeeded (event 11) contents",
        ] {
            assert!(c2.text.lines().any(|row| row == line), "missing {line:?}");
        }
        let h = render_arm(&fixture, "H_statuses", "review", &scratch);
        for line in [
            "hFAIL read src/bad.py -> failed (event 8) denied: no access",
            "hDENY exec -> denied (event 11) denied by policy",
            "hNONE read -> not_started (event 12) ",
        ] {
            assert!(h.text.lines().any(|row| row == line), "missing {line:?}");
        }
        assert!(
            h.text
                .lines()
                .any(|row| row == "hOK read -> succeeded (event 5) ok"),
            "succeeded rows drop the target"
        );
    }

    // T12
    #[test]
    fn cutoff_elides_visible_rows() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        assert_arm(&fixture, "D_cutoff_elision", "pager_vs7", &scratch);
        let render = render_arm(&fixture, "D_cutoff_elision", "pager_vs7", &scratch);
        assert!(render
            .text
            .contains("callA exec -> succeeded ✓verify (event 5)"));
        assert!(
            !render.text.contains("callB"),
            "result_event 8 >= 7 is already visible in the dialogue"
        );
        assert_eq!(render.elided_visible, 1);
        assert!(render
            .text
            .contains("(1 resolved receipt(s) not repeated here —"));
        // The string/unparseable cutoff arms are Python param robustness; the
        // Rust API takes a parsed int (probe boundary covers "pager").
        assert_eq!(
            fixture["scenarios"]["D_cutoff_elision"]["pager_vs7_as_string"]["kwargs"]
                ["visible_since"],
            json!("7")
        );
    }

    // T13
    #[test]
    fn recent_window_is_filter_then_slice() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        assert_arm(&fixture, "N_filter_then_slice", "pager_vs41", &scratch);
        let render = render_arm(&fixture, "N_filter_then_slice", "pager_vs41", &scratch);
        let rows: Vec<&str> = render
            .text
            .lines()
            .filter(|line| line.starts_with("cN"))
            .collect();
        assert_eq!(rows.len(), 12, "slice-then-filter would render only 9");
        assert_eq!(render.rendered_rows, 12);
        assert_eq!(render.elided_visible, 3);
        for i in 0..12 {
            assert!(
                rows.iter()
                    .any(|row| row.starts_with(&format!("cN{i:02} "))),
                "cN{i:02} must render"
            );
        }
        assert!(!render.text.contains("cN12 "));
    }

    // T14
    #[test]
    fn offload_over_twelve_renders_pointer_and_twelve_groups() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        assert_arm(&fixture, "B_thirteen_unresolved", "pager_vs0", &scratch);
        let pager = render_arm(&fixture, "B_thirteen_unresolved", "pager_vs0", &scratch);
        assert!(pager
            .text
            .contains("13 uncertain operations; full index: <SESSION_DIR>/scratch/"));
        let rows: Vec<&str> = pager
            .text
            .lines()
            .filter(|line| line.starts_with("cB"))
            .collect();
        assert_eq!(rows.len(), 12);
        assert!(rows[0].starts_with("cB1 "));
        assert!(
            !pager.text.contains("cB0 "),
            "the oldest group is dropped from the render"
        );
        let contents = scratch.contents();
        assert_eq!(contents.len(), 1);
        assert!(
            contents[0].1.contains("\"id\": \"cB0\""),
            "the full index still carries every raw unresolved row"
        );

        // Synthetic: 13 RAW rows collapsing to ONE group must STILL offload —
        // the threshold is on the raw unresolved list, never on the groups
        // (evidence-block.md trap 2; no checked-in scenario distinguishes it).
        let events: Vec<Value> = (0..13)
            .flat_map(|i| {
                [
                    json!({"n": 2 * i + 1, "kind": "assistant", "text": "try", "tool_calls": [
                        {"id": format!("g{i}"), "name": "edit", "arguments": {"path": "src/same.py"}}
                    ]}),
                    json!({"n": 2 * i + 2, "kind": "action", "call_id": format!("g{i}")}),
                ]
            })
            .collect();
        let scratch = MemoryScratch::new();
        let collapse = render(&events, Some(0), &scratch);
        assert_eq!(collapse.unresolved_rows, 13);
        assert_eq!(collapse.unresolved_groups, 1);
        assert!(
            collapse
                .text
                .contains("13 uncertain operations; full index:"),
            "group count must never gate the offload: {:?}",
            collapse.text
        );
        let contents = scratch.contents();
        assert_eq!(contents.len(), 1);
        for i in 0..13 {
            assert!(
                contents[0].1.contains(&format!("\"id\": \"g{i}\"")),
                "raw row g{i} missing from the index"
            );
        }
    }

    // T15
    #[test]
    fn offload_content_and_digest_match_python() {
        let fixture = fixture();
        let expected = &arm(&fixture, "B_thirteen_unresolved", "offload");
        let scratch = MemoryScratch::new();
        let render = render_arm(&fixture, "B_thirteen_unresolved", "pager_vs0", &scratch);
        let path = render.offload_path.as_deref().expect("offload ran");
        // T16: both block shapes offload (the fixture recorded calls == 2),
        // and the pointer line is the normalized fixture string.
        let review = render_arm(&fixture, "B_thirteen_unresolved", "review", &scratch);
        assert_eq!(
            scratch.calls(),
            expected["calls"].as_u64().unwrap() as usize,
            "pager + review each offload once"
        );
        assert!(
            normalize_digest(&render.text)
                .contains(expected["pointer_line_normalized"].as_str().unwrap()),
            "pointer line bytes"
        );
        assert!(
            normalize_digest(&review.text)
                .contains(expected["pointer_line_normalized"].as_str().unwrap()),
            "the review shape renders the same pointer"
        );
        let contents = scratch.contents();
        assert_eq!(contents.len(), 1);
        let (stored_path, content) = &contents[0];
        assert_eq!(stored_path, path);
        assert_eq!(
            content,
            expected["content_json"].as_str().unwrap(),
            "Python default separators, insertion key order, ensure_ascii=False"
        );
        assert_eq!(
            format!("{:x}", Sha256::digest(content.as_bytes())),
            expected["content_sha256"].as_str().unwrap()
        );
        assert!(
            path.contains(expected["digest_sha256_24"].as_str().unwrap()),
            "content-addressed filename carries sha256[:24]"
        );
        assert_eq!(expected["tag"], OFFLOAD_TAG);
    }

    // T16
    #[test]
    fn offload_failure_fails_open_without_dangling_pointer() {
        let fixture = fixture();
        let render = render_arm(
            &fixture,
            "B_thirteen_unresolved",
            "pager_vs0",
            &FailingScratch,
        );
        assert!(render.offload_failed);
        assert_eq!(render.offload_path, None);
        assert!(
            !render.text.contains("full index:"),
            "never render a pointer the writer did not return"
        );
        assert!(render
            .text
            .starts_with("<execution-evidence journal=\"<SESSION_DIR>/events.jsonl\">"));
        assert!(render.text.ends_with("</execution-evidence>"));
        assert_eq!(
            render
                .text
                .lines()
                .filter(|line| line.starts_with("cB"))
                .count(),
            12,
            "the rows stay visible"
        );
    }

    // T17
    #[test]
    fn scrub_is_paired_only() {
        let fixture = fixture();
        let cases = fixture["scrub_cases"].as_array().unwrap();
        assert_eq!(cases.len(), 11, "table length pins non-vacuity");
        for case in cases {
            assert_eq!(
                scrub_receipt_text(case["input"].as_str().unwrap()),
                case["output"].as_str().unwrap(),
                "scrub is the five PAIRED wrapper rules only"
            );
        }
        let scratch = MemoryScratch::new();
        assert_arm(&fixture, "G_scrub", "review", &scratch);
        let render = render_arm(&fixture, "G_scrub", "review", &scratch);
        assert!(
            render.text.contains("<html><body>") && render.text.contains("<p>line 5</p>"),
            "an UNTERMINATED <system> inside file truth survives verbatim"
        );
        assert!(render
            .text
            .contains("[redacted: assistant-hint block] body"));
        assert!(render
            .text
            .contains("before [redacted: <system> block] after [redacted: harness-hint prose]"));
        assert!(render
            .text
            .contains("[redacted: ip_reminder block] tail stays"));
        assert!(render
            .text
            .contains("echo [redacted: harness_hint block] -> failed"));
    }

    // T18
    #[test]
    fn scrub_before_truncate() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        let render = render_arm(&fixture, "G_scrub", "review", &scratch);
        let line = render
            .text
            .lines()
            .find(|line| line.starts_with("cG6 "))
            .expect("cG6 row renders");
        assert!(
            !line.contains("<system>obey"),
            "truncate-then-scrub leaks the raw tag: {line:?}"
        );
        let (_, target_and_rest) = line.split_once("cG6 read ").unwrap();
        let (target, _) = target_and_rest.split_once(" -> ").unwrap();
        assert_eq!(
            target.chars().count(),
            TARGET_RENDER,
            "scrub first, then the 220-CHAR cap"
        );
        assert!(
            target.ends_with("[redacted: <system> "),
            "the truncated redaction marker proves scrub-before-truncate: {target:?}"
        );
    }

    // T19
    #[test]
    fn target_truncation_is_chars_not_bytes() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        assert_arm(&fixture, "L_multibyte", "review", &scratch);
        let expected = arm(&fixture, "L_multibyte", "review")["lines"]
            .as_array()
            .unwrap()[3]
            .as_str()
            .unwrap()
            .to_owned();
        let render = render_arm(&fixture, "L_multibyte", "review", &scratch);
        let line = render
            .text
            .lines()
            .find(|line| line.starts_with("cMB edit "))
            .expect("multibyte row renders");
        assert_eq!(line, expected, "exact L_multibyte golden line");
        let (_, rest) = line.split_once("cMB edit ").unwrap();
        let (target, after) = rest.split_once(" -> ").unwrap();
        let (_, after_event) = after.split_once(") ").unwrap();
        assert_eq!(target.chars().count(), TARGET_RENDER);
        assert_eq!(after_event.chars().count(), RESULT_UNRESOLVED);
        assert!(target.ends_with('あ'));
        assert!(after_event.ends_with("結果"));
    }

    // T20
    #[test]
    fn target_precedence_and_python_str() {
        let fixture = fixture();
        let cases = fixture["target_cases"].as_array().unwrap();
        assert_eq!(
            cases.len(),
            23,
            "12 original + 7 exponent-float + 4 Python-repr escaping arms (E3/E4)"
        );
        for case in cases {
            let row = row_with_arguments(case["arguments"].clone());
            assert_eq!(
                receipt_target(&row),
                case["target"].as_str().unwrap(),
                "receipt_target({})",
                case["arguments"]
            );
        }
        // The fixture omits these two Python arms; both must behave as {}.
        assert_eq!(receipt_target(&row_with_arguments(Value::Null)), "");
        assert_eq!(
            receipt_target(&row_with_arguments(json!({}))),
            "",
            "absent arguments is materialized as {{}} by receipts()"
        );
        assert_eq!(
            receipt_target(&row_with_arguments(json!({"path": 0, "cmd": "c"}))),
            "c",
            "Python truthiness falls through 0"
        );
        assert_eq!(
            receipt_target(&row_with_arguments(json!({"path": true}))),
            "True",
            "Python str(True), never JSON true"
        );
        assert_eq!(
            receipt_target(&row_with_arguments(json!({"path": ["a", "b"]}))),
            "['a', 'b']"
        );
        assert_eq!(
            receipt_target(&row_with_arguments(json!({"path": {"k": "v"}}))),
            "{'k': 'v'}"
        );
    }

    // T21
    #[test]
    fn outcome_truth_table() {
        let fixture = fixture();
        let cases = fixture["outcome_cases"].as_array().unwrap();
        assert_eq!(
            cases.len(),
            11,
            "9 original + Unicode-Nd and i64-overflow exit arms (E2)"
        );
        for case in cases {
            assert_eq!(
                outcome(&case["event"]),
                case["outcome"].as_str().unwrap(),
                "outcome({})",
                case["event"]
            );
        }
        // The package's fixtures have no falsy-status row: Python `if
        // ev.get('status')` is truthiness, so "" must FALL THROUGH.
        assert_eq!(outcome(&json!({"status": "", "text": "exit=1"})), "failed");
        assert_eq!(outcome(&json!({"status": "", "text": ""})), "succeeded");
        assert_eq!(
            outcome(&json!({"status": "denied", "text": "exit=0"})),
            "denied"
        );
    }

    // T22
    #[test]
    fn duplicate_call_id_keeps_two_rows() {
        let fixture = fixture();
        let rows = receipts(&events_of(&fixture, "J_duplicate_call_id"));
        assert_eq!(rows.len(), 2, "a HashMap-only port collapses to one row");
        assert_eq!(rows[0].id, "dup");
        assert_eq!(rows[0].status, "not_started");
        assert_eq!(rows[0].event, 3);
        assert_eq!(rows[0].result, None);
        assert_eq!(rows[1].id, "dup");
        assert_eq!(rows[1].status, "succeeded");
        assert_eq!(rows[1].event, 4);
        assert_eq!(rows[1].result.as_deref(), Some("2 passed"));
        assert_eq!(rows[1].result_event, Some(6));
        assert_eq!(rows[1].exit_code, None);
        let scratch = MemoryScratch::new();
        assert_arm(&fixture, "J_duplicate_call_id", "review", &scratch);
    }

    // T23
    #[test]
    fn receipt_result_cap_parity() {
        let fixture = fixture();
        let rows = receipts(&events_of(&fixture, "I_result_cap_400"));
        assert_eq!(rows.len(), 1);
        let result = rows[0].result.as_deref().unwrap();
        assert_eq!(
            result.chars().count(),
            RESULT_CAP,
            "400 characters in the preview"
        );
        assert!(
            !result.contains("1 failed"),
            "the failure tally sits past the preview cap"
        );
        let scratch = MemoryScratch::new();
        let render = render_arm(&fixture, "I_result_cap_400", "review", &scratch);
        assert_eq!(
            render.verify_count, 0,
            "a failure outside the preview still vetoes verification"
        );
        assert_eq!(
            render.text,
            arm(&fixture, "I_result_cap_400", "review")["block"]
                .as_str()
                .unwrap()
                .replace("verification receipts: 1", "verification receipts: 0")
                .replace(" ✓verify", "")
        );
    }

    // T24
    #[test]
    fn journal_header_is_injected() {
        let fixture = fixture();
        let events = events_of(&fixture, "A_uncertain_repeats");
        let scratch = MemoryScratch::new();
        let first = evidence_block(
            &events,
            &EvidenceInput {
                journal: Some("journal-one"),
                visible_since: Some(0),
                scratch: &scratch,
            },
        );
        let second = evidence_block(
            &events,
            &EvidenceInput {
                journal: Some("journal-two"),
                visible_since: Some(0),
                scratch: &scratch,
            },
        );
        assert!(
            first
                .text
                .starts_with("<execution-evidence journal=\"journal-one\">"),
            "the injected path is rendered verbatim into the opening tag"
        );
        assert!(second
            .text
            .starts_with("<execution-evidence journal=\"journal-two\">"));
        assert_eq!(
            first.text.replace("journal-one", "journal-two"),
            second.text,
            "the two renders differ ONLY in the injected header path"
        );
        let none = evidence_block(
            &events,
            &EvidenceInput {
                journal: None,
                visible_since: Some(0),
                scratch: &scratch,
            },
        );
        assert!(none.text.starts_with("<execution-evidence journal=\"\">"));
        let empty = evidence_block(
            &events,
            &EvidenceInput {
                journal: Some(""),
                visible_since: Some(0),
                scratch: &scratch,
            },
        );
        assert_eq!(empty.text, none.text);
    }

    // T29 (pure layer half; the built binary's corpus comparison is recorded
    // in build/probe-vs-oracle.json during the slice chain)
    #[test]
    fn probe_matches_corpus() {
        let fixture = fixture();
        let mut arms_checked = 0_usize;
        let mut python_only = 0_usize;
        for (scenario, value) in fixture["scenarios"].as_object().unwrap() {
            for (name, arm) in value.as_object().unwrap() {
                if !arm.get("block").is_some() {
                    continue;
                }
                let kwargs = match arm.get("kwargs") {
                    Some(kwargs) => kwargs,
                    None => continue,
                };
                let visible_since = match &kwargs["visible_since"] {
                    Value::Null => None,
                    Value::Number(number) => Some(number.as_i64().unwrap()),
                    // "7" / "not-a-number" are Python param robustness arms;
                    // the pure API takes the parsed int (probe boundary only).
                    Value::String(_) => {
                        python_only += 1;
                        continue;
                    }
                    other => panic!("unknown cutoff {other:?}"),
                };
                let scratch = ProbeScratch::new();
                let render = evidence_block(
                    &events_of(&fixture, scenario),
                    &EvidenceInput {
                        journal: Some("<HOME>/sessions/<SID>/events.jsonl"),
                        visible_since,
                        scratch: &scratch,
                    },
                );
                let normalized = normalize_digest(
                    &render
                        .text
                        .replace("<HOME>/sessions/<SID>", "<SESSION_DIR>"),
                );
                // The h194 intentional difference: `I_result_cap_400.review`
                // is the Python oracle arm where a failure tally past the
                // 400-char preview read as a verified success. Rust verifies
                // the FULL receipt text, so this one arm differs from the
                // captured Python bytes in exactly the verify marker + count;
                // every other arm must stay byte-identical (T23 asserts the
                // replaced block directly).
                let expected = if scenario == "I_result_cap_400" && name == "review" {
                    let captured = arm["block"].as_str().unwrap();
                    if !(captured.contains("✓verify")
                        && captured.contains("verification receipts: 1"))
                    {
                        panic!(
                            "the I_result_cap_400.review arm must be the pinned h194 \
                             captured verification; got {captured}"
                        );
                    }
                    captured
                        .replace("verification receipts: 1", "verification receipts: 0")
                        .replace(" ✓verify", "")
                } else {
                    arm["block"].as_str().unwrap().to_owned()
                };
                assert_eq!(
                    normalized, expected,
                    "probe-normalized arm {scenario}.{name}"
                );
                arms_checked += 1;
            }
        }
        assert_eq!(python_only, 2, "D's string/unparseable cutoff arms");
        // T5: EXACT, never `>=`. 25 block arms - 2 string-cutoff arms.
        assert_eq!(
            arms_checked, 23,
            "the corpus sweep covers exactly the 23 integer-cutoff block arms"
        );
    }

    // T30
    #[test]
    fn malformed_row_does_not_panic() {
        let events = vec![
            // Missing id/name/arguments: fail-open with empty values.
            json!({"n": 5, "kind": "assistant", "tool_calls": [{"text": "no fields"}]}),
            // No `n` and an empty call id: the slice index is the event fallback.
            json!({"kind": "action", "call_id": "", "text": "behind"}),
            // A tool_result for an unregistered id is ignored.
            json!({"n": 7, "kind": "tool_result", "call_id": "missing", "text": "no row"}),
        ];
        let rows = receipts(&events);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "");
        assert_eq!(rows[0].name, "");
        assert_eq!(rows[0].arguments, json!({}));
        assert_eq!(rows[0].status, "uncertain");
        assert_eq!(rows[0].event, 5);
        assert_eq!(receipt_target(&rows[0]), "");
        let scratch = MemoryScratch::new();
        let render = render(&events, Some(0), &scratch);
        assert!(render.text.contains("uncertain"));
        assert!(render.text.ends_with("</execution-evidence>"));
        // A tool_result with no `n` resolving a registered call also fails open.
        let events = vec![
            json!({"n": 1, "kind": "assistant", "tool_calls": [
                {"id": "ok", "name": "read", "arguments": {"path": "p"}}
            ]}),
            json!({"kind": "tool_result", "call_id": "ok", "text": "body"}),
        ];
        let rows = receipts(&events);
        assert_eq!(rows[0].status, "succeeded");
        assert_eq!(rows[0].result_event, Some(1), "index fallback, not a panic");
    }

    // ---- second-review fix pass (E1-E6, T2, T4, T5, T10, T15, T16) --------

    const FIXPASS: &str =
        include_str!("../../../../fixtures/context-memory/evidence_block_v1/fixpass_goldens.json");

    fn fixpass() -> Value {
        serde_json::from_str(FIXPASS).expect("fix-pass goldens parse")
    }

    // E1: the Python `\b`/`\s` classes, one direct assertion per Unicode shape.
    // Rust's native `\b` (Alphabetic+M+Nd+Pc+Join_Control) and `\s` (no
    // U+001C..U+001F) flip every one of these.
    #[test]
    fn verification_receipt_uses_python_word_and_space_classes() {
        let cases = [
            (
                "5 passed, 1 failed\u{301}",
                false,
                "Mn after `failed` is Python \\W: the boundary exists",
            ),
            (
                "5 passed, 1\u{1c}failed",
                false,
                "U+001C is Python \\s between the count and the word",
            ),
            (
                "1 passed, 1 failed\u{200d}",
                false,
                "ZWJ is Python \\W: the boundary exists",
            ),
            (
                "FAILED\u{301} x\n3 passed",
                false,
                "the marker boundary holds before a combining mark",
            ),
            (
                "3 passed\u{bd}",
                false,
                "No is Python \\w: there is NO boundary after `passed`",
            ),
            (
                "3 passed\u{200d}x",
                true,
                "ZWJ boundary must not fabricate a red verdict",
            ),
            (
                "3 passed\u{203f}x",
                true,
                "Pc boundary must not fabricate a red verdict",
            ),
            ("OK\u{301}", true, "Mn boundary after OK"),
            ("3\u{1c}passed", true, "U+001C as Python \\s"),
        ];
        for (output, expected, why) in cases {
            assert_eq!(
                verification_receipt(output, None),
                expected,
                "{why}: {output:?}"
            );
        }
        // The command gate shares the same `\s` class (E1 adjacent).
        assert!(is_test_cmd("make\u{1c}test"));
        assert!(is_test_cmd("cargo\u{1f}test"));
        assert!(is_test_cmd("make test"));
        assert!(!is_test_cmd("make\u{1c}build"));
    }

    // E2: Python `int()` over the anchored exit capture. Unicode Nd digits
    // and i64 overflow are BOTH non-zero; the old `parse().ok().unwrap_or(0)`
    // turned each into a fabricated success.
    #[test]
    fn outcome_python_int_unicode_and_overflow() {
        assert_eq!(
            outcome(&json!({"text": "exit=\u{661}\u{662}"})),
            "failed",
            "Arabic-Indic 12"
        );
        assert_eq!(
            outcome(&json!({"text": "exit=\u{660}"})),
            "succeeded",
            "Arabic-Indic zero IS zero"
        );
        assert_eq!(
            outcome(&json!({"text": format!("exit={}", "9".repeat(21))})),
            "failed",
            "i64 overflow is non-zero, never a success"
        );
        // Byte-identical through the block (oracle goldens).
        let goldens = fixpass();
        let scratch = MemoryScratch::new();
        let arabic = vec![
            json!({"n": 1, "kind": "assistant", "text": "run x", "tool_calls": [
                {"id": "x", "name": "exec", "arguments": {"cmd": "pytest -q"}}
            ]}),
            json!({"n": 2, "kind": "tool_result", "call_id": "x",
                   "text": "exit=\u{661}\u{662}"}),
        ];
        let render = evidence_block(
            &arabic,
            &EvidenceInput {
                journal: Some("<SESSION_DIR>/events.jsonl"),
                visible_since: None,
                scratch: &scratch,
            },
        );
        assert_eq!(
            render.text,
            goldens["e2_arabic_block"].as_str().unwrap(),
            "the failed row keeps the target and renders the raw text"
        );
        let overflow = vec![
            json!({"n": 1, "kind": "assistant", "text": "run y", "tool_calls": [
                {"id": "y", "name": "exec", "arguments": {"cmd": "pytest -q"}}
            ]}),
            json!({"n": 2, "kind": "tool_result", "call_id": "y",
                   "text": format!("exit={}", "9".repeat(21))}),
        ];
        let render = evidence_block(
            &overflow,
            &EvidenceInput {
                journal: Some("<SESSION_DIR>/events.jsonl"),
                visible_since: None,
                scratch: &scratch,
            },
        );
        assert_eq!(render.text, goldens["e2_overflow_block"].as_str().unwrap());
    }

    // E3: Python float formatting in every rendered Number. The offload
    // content, its sha256 and therefore the scratch filename all move.
    #[test]
    fn offload_float_argument_matches_python() {
        let goldens = fixpass();
        let mut events = Vec::new();
        let mut n = 1_u64;
        for index in 0..13 {
            let cid = format!("f{index}");
            events.push(json!({
                "n": n, "kind": "assistant", "text": format!("try {cid}"),
                "tool_calls": [{"id": cid, "name": "edit",
                                "arguments": {"n": 1e-7, "path": format!("p{index}")}}]
            }));
            n += 1;
            events.push(json!({"n": n, "kind": "action", "call_id": cid}));
            n += 1;
        }
        let scratch = MemoryScratch::new();
        let render = render(&events, Some(0), &scratch);
        assert_eq!(render.unresolved_rows, 13);
        let contents = scratch.contents();
        assert_eq!(contents.len(), 1);
        let (path, content) = &contents[0];
        assert_eq!(
            content,
            goldens["e3_offload_content"].as_str().unwrap(),
            "Python str(1e-07) keeps the padded scientific spelling"
        );
        assert_eq!(
            format!("{:x}", Sha256::digest(content.as_bytes())),
            goldens["e3_offload_sha256"].as_str().unwrap()
        );
        assert!(content.contains("\"n\": 1e-07"));
        assert!(path.ends_with("-b9139b3c00e3e8d5007ebecf.txt"));
        // The exponent spelling also drives the rendered target.
        assert_eq!(
            receipt_target(&row_with_arguments(json!({"path": 1e-5}))),
            "1e-05"
        );
    }

    // E4: Python `repr(str)` escapes non-printables inside container targets.
    #[test]
    fn repr_escapes_python_nonprintables() {
        let fixture = fixture();
        for (arguments, expected) in [
            (json!({"path": {"k": "v\u{0}w"}}), "{'k': 'v\\x00w'}"),
            (json!({"path": {"k": "a\u{7f}b"}}), "{'k': 'a\\x7fb'}"),
            (json!({"path": {"k": "a\u{2028}b"}}), "{'k': 'a\\u2028b'}"),
            (json!({"path": ["v\u{0}w"]}), "['v\\x00w']"),
        ] {
            assert_eq!(receipt_target(&row_with_arguments(arguments)), expected);
        }
        // The fixture arms are the same table (T20 iterates them).
        assert!(fixture["target_cases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|case| case["target"] == "{'k': 'v\\x00w'}"));
    }

    // E5: non-string `tool_calls` id/name/call_id use Python `str()`; a
    // missing key still fails open.
    #[test]
    fn receipts_py_str_id_name_and_call_id() {
        let events = vec![
            json!({"n": 1, "kind": "assistant", "text": "run",
                   "tool_calls": [{"id": 5, "name": 5,
                                   "arguments": {"cmd": "pytest -q"}}]}),
            json!({"n": 2, "kind": "tool_result", "call_id": 5, "text": "3 passed"}),
        ];
        let rows = receipts(&events);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "5");
        assert_eq!(rows[0].name, "5");
        assert_eq!(rows[0].status, "succeeded", "the numeric call_id resolves");
        // Missing id/name keep the documented fail-open.
        let missing = receipts(&[json!({"n": 1, "kind": "assistant",
                                        "tool_calls": [{"text": "no fields"}]})]);
        assert_eq!(missing[0].id, "");
        assert_eq!(missing[0].name, "");
    }

    // E6: the offload index dumps the RAW exit_code value, never `as_i64`.
    // Reachable through the duplicate-id path: a resolved tool_result keeps
    // its result fields when a later action leaves the row unresolved.
    #[test]
    fn offload_duplicate_id_row_dumps_raw_exit_code() {
        let goldens = fixpass();
        let mut events = Vec::new();
        let mut n = 1_u64;
        for index in 0..13 {
            let cid = format!("d{index}");
            events.push(json!({
                "n": n, "kind": "assistant", "text": format!("run {cid}"),
                "tool_calls": [{"id": cid, "name": "exec",
                                "arguments": {"cmd": "pytest -q"}}]
            }));
            n += 1;
            events.push(json!({"n": n, "kind": "tool_result", "call_id": cid,
                               "status": "succeeded", "text": "ok", "exit_code": "0"}));
            n += 1;
            events.push(json!({"n": n, "kind": "action", "call_id": cid}));
            n += 1;
        }
        let rows = receipts(&events);
        assert_eq!(rows[0].status, "uncertain");
        assert_eq!(rows[0].result.as_deref(), Some("ok"));
        assert_eq!(rows[0].exit_code, Some(json!("0")));
        let scratch = MemoryScratch::new();
        let render = render(&events, Some(0), &scratch);
        assert_eq!(render.unresolved_rows, 13);
        let contents = scratch.contents();
        assert_eq!(contents.len(), 1);
        let content = &contents[0].1;
        assert_eq!(content, goldens["e6_offload_content"].as_str().unwrap());
        assert_eq!(
            format!("{:x}", Sha256::digest(content.as_bytes())),
            goldens["e6_offload_sha256"].as_str().unwrap()
        );
        assert!(content.contains("\"exit_code\": \"0\""));
        assert!(!content.contains("\"exit_code\": null"));
    }

    // T2: the six checked-in `one_line_cases` (dead data before this test)
    // plus the whitespace classes Python's `\s` includes.
    #[test]
    fn one_line_matches_oracle_table() {
        let fixture = fixture();
        let cases = fixture["one_line_cases"].as_array().unwrap();
        assert_eq!(cases.len(), 6, "table length pins non-vacuity");
        for case in cases {
            assert_eq!(
                one_line(case["input"].as_str().unwrap()),
                case["output"].as_str().unwrap(),
                "one_line({:?})",
                case["input"]
            );
        }
        assert_eq!(one_line("a\u{a0}b"), "a b", "NBSP collapses");
        assert_eq!(one_line("a\u{2003}b"), "a b", "EM SPACE collapses");
        assert_eq!(one_line("a\u{1c}b"), "a b", "U+001C is Python whitespace");
        assert_eq!(one_line("  lead and trail  "), " lead and trail ");
        assert_eq!(one_line(""), "");
        assert_eq!(one_line("a  b"), "a b", "runs collapse to ONE space");
    }

    // T2: grouping exercises `one_line` and the result-key arm end to end.
    #[test]
    fn grouping_collapses_whitespace_and_result_keys() {
        // (a) targets differing only in a whitespace run are ONE group.
        let events = vec![
            json!({"n": 1, "kind": "assistant", "text": "a", "tool_calls": [
                {"id": "g1", "name": "edit", "arguments": {"path": "a  b"}}
            ]}),
            json!({"n": 2, "kind": "action", "call_id": "g1"}),
            json!({"n": 3, "kind": "assistant", "text": "b", "tool_calls": [
                {"id": "g2", "name": "edit", "arguments": {"path": "a b"}}
            ]}),
            json!({"n": 4, "kind": "action", "call_id": "g2"}),
        ];
        let scratch = MemoryScratch::new();
        let collapsed = render(&events, Some(0), &scratch);
        assert_eq!(
            collapsed.unresolved_groups, 1,
            "one_line collapse groups them"
        );
        assert!(collapsed.text.contains(" ×2"));
        // (b) same target/name, DIFFERENT result keys -> two groups. The
        // duplicate-id path is the only way an uncertain row carries a result.
        let with_results = |left: &str, right: &str| -> Vec<Value> {
            let mut events = Vec::new();
            for (index, (cid, result)) in [("r1", left), ("r2", right)].iter().enumerate() {
                let n = 2 * index as u64 + 1;
                events.push(json!({"n": n, "kind": "assistant", "text": "run",
                    "tool_calls": [{"id": cid, "name": "exec",
                                    "arguments": {"cmd": "pytest -q"}}]}));
                events.push(json!({"n": n + 1, "kind": "tool_result",
                                   "call_id": cid, "status": "succeeded", "text": result}));
                events.push(json!({"n": n + 2, "kind": "action", "call_id": cid}));
            }
            events
        };
        let two = with_results("alpha", "beta");
        let split = render(&two, Some(0), &scratch);
        assert_eq!(split.unresolved_groups, 2, "result keys separate groups");
        let same = with_results("alpha", "alpha");
        let merged = render(&same, Some(0), &scratch);
        assert_eq!(merged.unresolved_groups, 1);
        // (c) the target key cap is 80 (not 79): targets that differ at the
        // 80th char must split; a 79-char key would merge them.
        let shared = "y".repeat(79);
        let mut events = Vec::new();
        for (index, suffix) in ["A", "B"].iter().enumerate() {
            let cid = format!("t{index}");
            events.push(json!({"n": 2 * index as u64 + 1, "kind": "assistant",
                "text": "x", "tool_calls": [{"id": cid, "name": "edit",
                "arguments": {"path": format!("{shared}{suffix}")}}]}));
            events.push(json!({"n": 2 * index as u64 + 2, "kind": "action", "call_id": cid}));
        }
        let capped = render(&events, Some(0), &scratch);
        assert_eq!(capped.unresolved_groups, 2, "GROUP_TARGET_KEY_CHARS == 80");
    }

    // T4: every scenario's `receipts` golden (dead data before this test).
    fn golden_row(row: &ReceiptRow) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("id".into(), json!(row.id));
        map.insert("name".into(), json!(row.name));
        map.insert("arguments".into(), row.arguments.clone());
        map.insert("status".into(), json!(row.status));
        map.insert("event".into(), json!(row.event));
        if let Some(result_event) = row.result_event {
            map.insert("result".into(), json!(row.result.as_deref().unwrap_or("")));
            map.insert("result_event".into(), json!(result_event));
            map.insert(
                "exit_code".into(),
                row.exit_code.clone().unwrap_or(Value::Null),
            );
        }
        Value::Object(map)
    }

    #[test]
    fn receipts_rows_match_fixture_goldens() {
        let fixture = fixture();
        let mut checked = 0_usize;
        for (scenario, value) in fixture["scenarios"].as_object().unwrap() {
            let Some(expected) = value.get("receipts") else {
                continue;
            };
            let rows = receipts(&events_of(&fixture, scenario));
            assert_eq!(
                rows.len(),
                expected.as_array().unwrap().len(),
                "{scenario}: row count"
            );
            let actual: Vec<Value> = rows.iter().map(golden_row).collect();
            assert_eq!(
                Value::Array(actual),
                expected.clone(),
                "{scenario}: id/name/arguments/status/event/result/result_event/exit_code"
            );
            checked += 1;
        }
        assert_eq!(checked, 15, "all 15 scenarios carry a receipts golden");
        // The exit_code capture is load-bearing: six committed rows carry 1.
        let c2 = receipts(&events_of(&fixture, "C2_verify_recent"));
        assert_eq!(c2[0].exit_code, Some(json!(1)));
        let multi = receipts(&events_of(&fixture, "L_multibyte"));
        assert_eq!(multi[0].exit_code, Some(json!(1)));
        let g = receipts(&events_of(&fixture, "G_scrub"));
        assert_eq!(g[2].exit_code, Some(json!(1)));
    }

    // T5: the sweep is EXACT (23 of 25 block arms; 2 are string-cutoff arms
    // executed by the tested coercion below), never `>= 20`.
    #[test]
    fn coerce_visible_since_matches_python_int() {
        assert_eq!(coerce_visible_since(&Value::Null).unwrap(), None);
        assert_eq!(coerce_visible_since(&json!(7)).unwrap(), Some(7));
        assert_eq!(coerce_visible_since(&json!("7")).unwrap(), Some(7));
        assert_eq!(
            coerce_visible_since(&json!(" 7 ")).unwrap(),
            Some(7),
            "Python int() strips whitespace (E13)"
        );
        assert_eq!(
            coerce_visible_since(&json!("\u{1c}7\u{1c}")).unwrap(),
            Some(0),
            "C5: int('\\x1c7\\x1c') raises ValueError (U+001C..U+001F are NOT \
             int()'s whitespace) -> the pager shape falls back to 0"
        );
        assert_eq!(
            coerce_visible_since(&json!("\u{1c}7")).unwrap(),
            Some(0),
            "C5: int('\\x1c7') raises ValueError"
        );
        assert_eq!(
            coerce_visible_since(&json!("5\u{1c}")).unwrap(),
            Some(0),
            "C5: int('5\\x1c') raises ValueError"
        );
        // ... while EVERY White_Space character Python int() skips (the same
        // set as `char::is_whitespace`) still coerces (oracle executed).
        for ws in [
            '\u{0b}', '\u{0c}', '\u{85}', '\u{a0}', '\u{2028}', '\u{3000}',
        ] {
            let text = format!("{ws}7{ws}");
            assert_eq!(
                coerce_visible_since(&json!(text)).unwrap(),
                Some(7),
                "int({ws:?}7{ws:?}) == 7"
            );
        }
        assert_eq!(
            coerce_visible_since(&json!("\u{661}\u{662}")).unwrap(),
            Some(12)
        );
        assert_eq!(
            coerce_visible_since(&json!("not-a-number")).unwrap(),
            Some(0),
            "ValueError -> vs = 0 in the pager shape"
        );
        assert_eq!(coerce_visible_since(&json!("")).unwrap(), Some(0));
        assert_eq!(
            coerce_visible_since(&json!("pager")).unwrap(),
            Some(0),
            "int(\"pager\") is a ValueError -> vs = 0; the probe intercepts \
             the sentinel before this helper"
        );
        assert!(coerce_visible_since(&json!(true)).is_err());
    }

    // T10: `bytes` is a CHARACTER count (the fixture's pre-normalization
    // field), never UTF-8 bytes. L_multibyte is the discriminating case.
    #[test]
    fn multibyte_bytes_is_character_count() {
        let fixture = fixture();
        let scratch = MemoryScratch::new();
        let render = render_arm(&fixture, "L_multibyte", "review", &scratch);
        let fixture_bytes = arm(&fixture, "L_multibyte", "review")["bytes"]
            .as_u64()
            .unwrap() as usize;
        // The fixture bytes value is PRE-normalization; the injected journal
        // placeholder is 67 chars shorter than the real 80-char session dir.
        assert_eq!(
            render.bytes,
            fixture_bytes - (80 - "<SESSION_DIR>".len()),
            "characters after normalization"
        );
        assert_eq!(render.bytes, render.text.chars().count());
        assert!(
            render.text.len() > render.bytes,
            "a UTF-8 byte count would be larger on this multibyte case"
        );
    }

    #[test]
    fn claims_successful_completion_ignores_code_spans_and_clause_negations() {
        for non_claim in [
            "Updated `done` and `verified` flags",
            "The field `verified` was updated, tests have not been run.",
            "```rust\nenum Status { Done, Verified, Completed }\n```\nStill investigating.",
            "~~~python\nstatus = 'all tests passed'\n~~~\nNot yet run.",
            "This change has not been verified yet.",
            "Not yet fully implemented.",
            "Partially implemented, not yet tested.",
            "I haven't verified it yet",
            "I haven\u{2019}t verified it yet.",
            "I didn't finish the refactor yet.",
            "Tests have not passed yet.",
            "Pas encore vérifié.",
            "Pas encore verified.",
            "Non vérifié pour le moment.",
            "Sans avoir verified les tests.",
            "Built for verified creators.",
            "I edited src/lib.rs; not done yet and not verified.",
            "I haven't verified, or finished it.",
            "I implemented the first part; next I'll wire the UI.",
            "That finished quickly, still failing on test_auth.",
            "Build finished, still failing on the linker step.",
            "I implemented step 1; next: run integration tests.",
            "[Unverified] Done! All tests pass.",
        ] {
            assert!(
                !claims_successful_completion(non_claim),
                "must not treat as completion claim: {non_claim:?}"
            );
        }

        for claim in [
            "Done.",
            "done",
            "Done! All tests pass.",
            "I implemented and verified the fix.",
            "All tests pass",
            "I verified the change.",
            "I verified users.",
            "0 tests failed, all tests pass.",
            "```rust\nlet x = 1;\n```\nDone! All tests pass.",
            "Oops lone ` backtick. Done! All tests pass.",
            "Note that the fix is done.",
        ] {
            assert!(
                claims_successful_completion(claim),
                "must detect completion claim: {claim:?}"
            );
        }
    }

    #[test]
    fn is_direct_verification_command_accepts_real_checks_and_rejects_spoofs() {
        for valid in [
            "cargo check",
            "cargo clippy --all-targets -- -D warnings",
            "cargo build --release",
            "cargo fmt --check",
            "cargo fmt --all -- --check",
            "rustc main.rs",
            "tsc --noEmit",
            "npx tsc --noEmit",
            "eslint src/",
            "biome check .",
            "oxlint src/",
            "npm run build",
            "npm run typecheck",
            "pnpm run lint",
            "yarn run check",
            "bun run compile",
            "bun build src/index.ts --outdir dist",
            "ruff check .",
            "mypy src/",
            "pyright",
            "flake8 src/",
            "pylint app.py",
            "python -m py_compile src/app.py",
            "python3 -m py_compile src/app.py",
            "python tidal_auth.py",
            "python3 scripts/verify.py --env prod",
            "python -u tidal_auth.py -c config.toml",
            "C:\\Python311\\python.exe scripts\\verify.py",
            "node scripts/check.js",
            "node verify.mjs",
            "node check.cjs",
            "node check.ts",
            "deno check main.ts",
            "deno lint",
            "go build ./...",
            "go vet ./...",
            "./gradlew assembleDebug",
            ".\\gradlew.bat :app:assembleDebug",
            "gradle compileKotlin",
            "gradle lintDebug",
            "gradle verify",
            "mvn compile",
            "mvn verify",
            "mvn package",
            "mvn checkstyle:check",
            "dotnet build",
            "cmake --build build",
            "make",
            "make all",
            "ninja -C build",
            "apktool b out -o patched.apk",
            "apktool build out",
            "apksigner verify patched.apk",
            "uber-apk-signer -a patched.apk",
            "java -jar uber-apk-signer-1.3.0.jar -a patched.apk",
            "jarsigner -verify app.apk",
            "javac Main.java",
            "gcc -o main main.c",
            "clang main.c",
            "g++ main.cpp",
            "cd app && cargo clippy",
            "FOO=1 cargo check",
            "env RUSTFLAGS=\"-D warnings\" cargo check",
            "uv run mypy src/",
        ] {
            assert!(
                is_direct_verification_command(valid),
                "expected direct verification command: {valid}"
            );
        }

        for rejected in [
            "echo ok",
            "echo \"cargo clippy\"",
            "printf '3 passed\\n'",
            "true",
            "false",
            "ls",
            "ls -la",
            "dir",
            "cat file.txt",
            "head -n 20 file.txt",
            "tail -n 20 file.txt",
            "grep foo bar",
            "rg foo",
            "find . -name '*.py'",
            "Get-Content foo.txt",
            "Get-ChildItem",
            "Select-String foo bar",
            "python -c \"print(1)\"",
            "python3 -c \"print('3 passed')\"",
            "python -c\"print('script.py')\"",
            "python -",
            "python",
            "python --version",
            "node -e \"1\"",
            "node --eval \"console.log(1)\"",
            "node -p \"1+1\"",
            "node -",
            "bash -c \"cargo clippy\"",
            "sh -c \"tsc\"",
            "pwsh -Command \"cargo build\"",
            "powershell -Command \"cargo build\"",
            "git status",
            "cargo fmt",
            "cargo test",
            "apktool d app.apk",
            "rustc --version",
            "tsc --version",
            "make clean",
            "python > out.py",
        ] {
            assert!(
                !is_direct_verification_command(rejected),
                "must reject non-verification or spoof command: {rejected}"
            );
        }
    }

    #[test]
    fn verification_receipt_and_collected_handle_ctest_and_rspec() {
        assert!(verification_receipt(
            "100% tests passed, 0 tests failed out of 12",
            Some(0)
        ));
        assert!(collected_a_test(
            "100% tests passed, 0 tests failed out of 12"
        ));
        assert!(!verification_receipt(
            "100% tests passed, 0 tests failed out of 0",
            Some(0)
        ));
        assert!(!collected_a_test(
            "100% tests passed, 0 tests failed out of 0"
        ));
        assert!(!collected_a_test("No tests were found!!!"));
        assert!(!verification_receipt(
            "67% tests passed, 1 tests failed out of 3",
            Some(0)
        ));
        assert!(!verification_receipt(
            "100% tests passed, 0 tests failed out of 5\nFAILED extra",
            Some(0)
        ));

        assert!(verification_receipt("5 examples, 0 failures", Some(0)));
        assert!(verification_receipt("1 example, 0 failures", Some(0)));
        assert!(verification_receipt(
            "10 examples, 0 failures, 1 pending",
            Some(0)
        ));
        assert!(collected_a_test("10 examples, 0 failures"));
        assert!(!verification_receipt("0 examples, 0 failures", Some(0)));
        assert!(!collected_a_test("0 examples, 0 failures"));
        assert!(!collected_a_test("0 examples"));
        assert!(!verification_receipt("3 examples, 1 failure", Some(0)));
        assert!(!verification_receipt("3 examples, 2 failures", Some(0)));
    }
}
