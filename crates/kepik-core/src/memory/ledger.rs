//! Pure structured episode-ledger extraction. It preserves verbatim evidence
//! and never writes memory or promotes assistant claims to durable facts.
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

use super::pager::{is_py_space, py_word_end, py_word_start, PY_I_CLASS, PY_SPACE_CLASS};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LedgerEntry {
    pub n: u64,
    pub kind: String,
    pub decisions: Vec<String>,
    pub claims: Vec<String>,
    pub artifacts: Vec<String>,
    pub open_threads: Vec<String>,
    pub errors: u8,
    pub requests: u8,
    pub text: String,
}

pub fn extract_ledger(events: &[serde_json::Value], cap_text: usize) -> Vec<LedgerEntry> {
    events
        .iter()
        .filter_map(|event| {
            let kind = event.get("kind")?.as_str()?;
            if !matches!(
                kind,
                "user" | "assistant" | "tool_result" | "action" | "objective" | "note"
            ) {
                return None;
            }
            let text = event
                .get("text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if text.trim().is_empty() {
                return None;
            }
            let promoted = matches!(kind, "user" | "objective" | "note" | "tool_result");
            let mut entry = LedgerEntry {
                n: event
                    .get("n")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                kind: kind.into(),
                decisions: Vec::new(),
                claims: Vec::new(),
                artifacts: Vec::new(),
                open_threads: Vec::new(),
                errors: 0,
                requests: 0,
                text: text.chars().take(cap_text).collect(),
            };
            for sentence in split_sentences(text) {
                // Decisions: Python gates on the STRIPPED sentence and takes
                // the marker/number scan on the stripped text
                // (`recall.py:158-174`), so `  decided to use x  ` yields the
                // stripped decision.
                let stripped = sentence.trim_matches(is_py_space);
                // Oracle length gate is in CHARACTERS (Python len), not bytes.
                let len = stripped.chars().count();
                if len > 8 && len <= 400 {
                    let numbered =
                        matches!(kind, "user" | "objective") && number_re().is_match(stripped);
                    if decision_marker(sentence) || numbered {
                        if promoted {
                            entry.decisions.push(stripped.to_owned());
                        } else {
                            entry.claims.push(stripped.to_owned());
                        }
                    }
                }
                // Open threads: the length gate applies to the RAW split
                // segment (`8 < len(sent) <= 400` on the un-stripped segment),
                // so `todo it   ` (raw 11, stripped 7) stays a thread and a
                // 400-char line followed by a newline is not lost to the
                // boundary byte. Only the APPENDED value is stripped.
                let raw_len = if stripped.len() == sentence.len() {
                    len
                } else {
                    sentence.chars().count()
                };
                if raw_len > 8 && raw_len <= 400 && open_marker(sentence) && !non_thread(sentence) {
                    entry.open_threads.push(stripped.to_owned());
                }
            }
            // Artifacts: verbatim `recall._ARTIFACT_RE.finditer(text)` — the
            // regex owns the whole path shape (and its boundary), so no
            // word-splitting/trim heuristic can disagree with Python.
            // Every artifact alternative requires a literal extension separator.
            if text.contains('.') {
                for capture in artifact_re().captures_iter(text) {
                    let path = match (capture.get(1), capture.get(2)) {
                        (Some(group), _) => Some(group.as_str()),
                        // The RELATIVE alternative's trailing Python `\b` is
                        // enforced here (the regex crate has no look-around); a
                        // fully rejected greedy match is final because its span
                        // contains no boundary character a later match could start
                        // from.
                        (None, Some(group)) => python_relative_path(text, group.as_str()),
                        (None, None) => None,
                    };
                    if let Some(path) = path.filter(|path| !path.is_empty()) {
                        if !entry.artifacts.iter().any(|seen| seen == path) {
                            entry.artifacts.push(path.to_owned());
                        }
                    }
                }
            }
            if error_marker(text) {
                entry.errors = 1;
            }
            if entry.decisions.is_empty()
                && entry.claims.is_empty()
                && entry.artifacts.is_empty()
                && entry.open_threads.is_empty()
                && entry.errors == 0
            {
                return None;
            }
            Some(entry)
        })
        .collect()
}

/// Oracle `re.split(r"(?<=[.!?])\s+|\n", text)` with Python's `\s` set
/// ([`is_py_space`]). Consumption matches Python exactly:
/// * `[.!?]` stays at the END of the left segment (lookbehind); the following
///   Python-space RUN is consumed by the delimiter and belongs to NEITHER
///   segment;
/// * `\n` is the delimiter itself (consumed; not part of either segment);
/// * the first segment keeps any leading whitespace, the last keeps any
///   trailing whitespace, and the FINAL (possibly empty) remainder is always
///   emitted — Python emits it too (it just fails every gate).
fn split_sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if ch == '\n' {
            out.push(&text[start..index]);
            start = index + 1;
            continue;
        }
        if matches!(ch, '!' | '?' | '.') {
            let mut consumed_end: Option<usize> = None;
            while let Some(&(next_index, next)) = chars.peek() {
                if is_py_space(next) {
                    chars.next();
                    consumed_end = Some(next_index + next.len_utf8());
                } else {
                    break;
                }
            }
            // `\s+` requires at least one space after the punctuation; with
            // none, the lookbehind alternative does not fire at all.
            if let Some(end) = consumed_end {
                out.push(&text[start..index + ch.len_utf8()]);
                start = end;
            }
        }
    }
    out.push(&text[start..]);
    out
}

/// The artifact extension list shared by both alternatives of
/// `recall._ARTIFACT_RE`.
const ARTIFACT_EXTENSIONS: &str = "py|md|json|txt|toml|yaml|yml|js|ts|html|css|sql";

/// Oracle `recall._ARTIFACT_RE`: the ABSOLUTE alternative first
/// (`(?:/[\w.\-]+)+/?\.(?:ext)`), then the RELATIVE one
/// (`(?:[\w.\-]+/)*[\w.\-]+\.(?:ext)\b`), each preceded by start-of-text or ONE
/// Python-space/quote/backtick character.
///
/// Python's `\w` is `str.isalnum() + '_'` = `[\p{L}\p{N}_]`, NOT Rust's
/// `\w`/PERL_WORD (`[\p{Alphabetic}\p{M}\p{Nd}\p{Pc}\p{Join_Control}]`). The
/// class is therefore spelled EXPLICITLY here: PERL_WORD would accept the
/// combining mark in `cafe<U+0301>.py` (Python: no entry), accept the undertie
/// in `a<U+203F>b.md` and the ZWJ in `a<U+200D>b.md` (Python: no entry), and
/// miss the No digits in `½/²/①/₀.md` (Python: matches) — all pinned by the
/// oracle fixture cases. The relative alternative's trailing `\b` (the class
/// above, zero-width) is enforced by [`python_relative_path`], which backtracks
/// exactly like Python's engine — the `regex` crate has no look-around, so the
/// boundary cannot be spelled as a `(?!...)` assertion.
///
/// `\s` is the White_Space property in both, but Python's `\s` also includes
/// U+001C..U+001F — [`PY_SPACE_CLASS`] restores that. The preceding boundary
/// character is CONSUMED by the alternation (Python `finditer` semantics), so
/// adjacent matches cannot overlap.
fn artifact_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let boundary = format!("[{}'\"`]", PY_SPACE_CLASS);
        Regex::new(&format!(
            r#"(?:^|{boundary})((?:/[\p{{L}}\p{{N}}_.\-]+)+/?\.(?:{ARTIFACT_EXTENSIONS}))|(?:^|{boundary})((?:[\p{{L}}\p{{N}}_.\-]+/)*[\p{{L}}\p{{N}}_.\-]+\.(?:{ARTIFACT_EXTENSIONS}))"#
        ))
        .expect("static artifact regex")
    })
}

/// Python `str.isalnum() + '_'` exactly: General_Category L or N, plus the
/// literal underscore. NOT `char::is_alphanumeric()`: Rust's `Alphabetic`
/// property includes Other_Alphabetic marks (e.g. U+0345, `Mn`) that Python's
/// `isalnum()` rejects.
fn python_word_char(c: char) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[\p{L}\p{N}_]$").expect("word-class regex"));
    let mut buffer = [0u8; 4];
    re.is_match(c.encode_utf8(&mut buffer))
}

/// Python's RELATIVE alternative ends with `\b` over the Python word class.
/// The extension always ends in an ASCII word char, so the match is valid iff
/// the NEXT character is not a Python word char (or the text ends). `regex`
/// has no look-around, so reproduce Python's backtracking: try the greedy
/// path's candidate ends from LONGEST to shortest — every position inside the
/// matched span where `.` + one of the extensions starts — and take the first
/// whose following character is not a Python word char. Returns the trimmed
/// path (the text without the extension tail beyond the accepted candidate).
fn python_relative_path<'a>(text: &'a str, path: &'a str) -> Option<&'a str> {
    let start = path.as_ptr() as usize - text.as_ptr() as usize;
    let end = start + path.len();
    let mut candidates: Vec<usize> = Vec::new();
    for (offset, _) in path.char_indices() {
        let index = start + offset;
        if index == start {
            continue; // `[\w.\-]+` needs at least one character before the dot
        }
        if let Some(tail) = text[index..].strip_prefix('.') {
            for extension in ARTIFACT_EXTENSIONS.split('|') {
                if tail.starts_with(extension) {
                    candidates.push(index + 1 + extension.len());
                }
            }
        }
    }
    // Longest end first (Python's greedy `[\w.\-]+` backtracks downward).
    candidates.sort_unstable();
    for candidate_end in candidates.into_iter().rev() {
        if candidate_end > end {
            continue;
        }
        match text[candidate_end..].chars().next() {
            Some(next) if python_word_char(next) => continue,
            _ => return Some(&text[start..candidate_end]),
        }
    }
    None
}
/// Oracle `recall._DECISION_RE` (word-boundary, case-insensitive): substring
/// matching over-extracted 'housing'->'using', 'undecided'->'decided', etc.
fn decision_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // C1/C2: Python's `\b` (L/Nd/Nl/No/_) and CPython re.I's Turkish-i
        // fold are spelled explicitly; Rust's `\b` uses a different word set
        // and its simple case folding misses U+0130/U+0131.
        Regex::new(&format!(
            "(?i){s}(?:dec{i}ded|dec{i}s{i}on|chose|chosen|w{i}ll use|us{i}ng|\
             approach {i}s|the f{i}x {i}s|root cause|because|therefore|concluded|\
             we'll go w{i}th){e}",
            s = py_word_start(),
            e = py_word_end(),
            i = PY_I_CLASS
        ))
        .expect("static decision regex")
    })
}
/// Oracle `recall._OPENTHREAD_RE` (word-boundary; `follow.?up` matches
/// followup/follow-up/follow up). 'collateral' no longer triggers 'later'.
fn open_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // C1/C2: Python word class + CPython re.I Turkish-i fold (see
        // `decision_re`).
        Regex::new(&format!(
            "(?i){s}(?:todo|f{i}xme|later|next step|st{i}ll need|not yet|\
             pend{i}ng|blocker|blocked|rema{i}n{i}ng|follow.?up|unresolved){e}",
            s = py_word_start(),
            e = py_word_end(),
            i = PY_I_CLASS
        ))
        .expect("static open-thread regex")
    })
}
/// Oracle `recall._NON_THREAD_RE` (D-WS7): code fragments, N/M counts, and
/// todo/task status echoes are not actionable open threads. `\s` is spelled
/// with the Python class ([`PY_SPACE_CLASS`]) so a leading/embedded
/// U+001C..U+001F separator behaves like Python's `\s`.
fn non_thread_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(
            r"(?i)^[{class}]*(?:for|{i}f|while|return|el{i}f|else|def|class|{i}mport|from){end}|{start}\d+[{class}]*/[{class}]*\d+{end}|{start}(?:todos?|tasks?)[{class}]+(?:updated|added|recorded|marked){end}|complet{i}on rev{i}ew",
            class = PY_SPACE_CLASS,
            start = py_word_start(),
            end = py_word_end(),
            i = PY_I_CLASS
        ))
        .expect("static non-thread regex")
    })
}
/// Oracle `recall._ERROR_RE` (word-boundary): 'terror' no longer triggers 'error'.
fn error_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // C1/C2: Python word class + CPython re.I Turkish-i fold.
        Regex::new(&format!(
            "(?i){s}(?:error|fa{i}led|except{i}on|traceback|ex{i}t=[1-9]){e}",
            s = py_word_start(),
            e = py_word_end(),
            i = PY_I_CLASS
        ))
        .expect("static error regex")
    })
}
/// Oracle `re.search(r"\d", s)`: Unicode decimal digits, not just ASCII.
fn number_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d").expect("static number regex"))
}
fn decision_marker(text: &str) -> bool {
    decision_re().is_match(text)
}
fn open_marker(text: &str) -> bool {
    open_re().is_match(text)
}
fn non_thread(text: &str) -> bool {
    non_thread_re().is_match(text)
}
fn error_marker(text: &str) -> bool {
    error_re().is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARTIFACT_CASES: &str =
        include_str!("../../../../fixtures/context-memory/ledger_artifacts_v1/cases.json");

    /// F4c H1: `recall._ARTIFACT_RE` ported VERBATIM. These cases are the
    /// Python oracle's own outputs (fix1/oracle-out.json h1_artifacts plus
    /// fix3/h1_oracle_out.json), not hand-derived expectations.
    #[test]
    fn ledger_artifacts_match_python_oracle_fixture() {
        let fixture: serde_json::Value = serde_json::from_str(ARTIFACT_CASES).unwrap();
        for case in fixture["cases"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            let expected: Vec<String> = case["artifacts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap().to_owned())
                .collect();
            let events = vec![serde_json::json!({"n": 1, "kind": "user", "text": text})];
            let entries = extract_ledger(&events, 600);
            let artifacts = entries
                .first()
                .map(|entry| entry.artifacts.clone())
                .unwrap_or_default();
            assert_eq!(artifacts, expected, "text {text:?}");
        }
    }

    /// F4c M3: Python `re.split(r"(?<=[.!?])\s+|\n", text)` consumption
    /// semantics. Expected values are the oracle's (fix1/oracle-out.json
    /// m3_ledger). Pre-fix the splitter kept the delimiter whitespace in the
    /// segment, dropped the 400-char line before its newline (401 > 400), and
    /// never split on U+001C..U+001F after punctuation.
    #[test]
    fn ledger_split_matches_python_resplit_consumption() {
        // Separator after punctuation: split on the PYTHON-space run.
        let entries = extract_ledger(
            &[
                serde_json::json!({"n":1,"kind":"user","text":"we decided to use x.\u{1c}next step is pending things"}),
            ],
            600,
        );
        assert_eq!(
            entries[0].decisions,
            vec!["we decided to use x.".to_owned()]
        );
        assert_eq!(
            entries[0].open_threads,
            vec!["next step is pending things".to_owned()]
        );
        let entries = extract_ledger(
            &[
                serde_json::json!({"n":1,"kind":"user","text":"is it done?\u{1f}still need to verify the output"}),
            ],
            600,
        );
        assert_eq!(
            entries[0].open_threads,
            vec!["still need to verify the output".to_owned()]
        );

        // A U+001C NOT following [.!?] is not a split boundary (only `\n` and
        // `[.!?]\s+` are), so the thread keeps the separator inline.
        let entries = extract_ledger(
            &[serde_json::json!({"n":1,"kind":"user","text":"todo it\u{1c}second line here"})],
            600,
        );
        assert_eq!(
            entries[0].open_threads,
            vec!["todo it\u{1c}second line here".to_owned()]
        );

        // The open-thread gate is the RAW split segment: raw len 11 survives
        // (stripped `todo it` is only 7, which would have failed the gate).
        let entries = extract_ledger(
            &[serde_json::json!({"n":1,"kind":"user","text":"todo it   \nsecond line here"})],
            600,
        );
        assert_eq!(entries[0].open_threads, vec!["todo it".to_owned()]);

        // ... and a 400-char RAW segment followed by a newline stays a thread:
        // the old segment included the '\n' (401 chars) and was dropped.
        let long = format!("todo {}", "a".repeat(395));
        assert_eq!(long.chars().count(), 400);
        let entries = extract_ledger(
            &[serde_json::json!({"n":1,"kind":"user","text":format!("{long}\nsecond line here")})],
            600,
        );
        assert_eq!(entries[0].open_threads, vec![long.clone()]);

        // Decisions keep the STRIPPED gate (Python `s = sent.strip()`).
        let entries = extract_ledger(
            &[serde_json::json!({"n":1,"kind":"user","text":"  decided to use x  "})],
            600,
        );
        assert_eq!(entries[0].decisions, vec!["decided to use x".to_owned()]);
    }

    #[test]
    fn ledger_preserves_origin_gates_artifacts_threads_and_errors() {
        let events = vec![
            serde_json::json!({"n":1,"kind":"user","text":"Set retry budget to 3. Next step: update kern/recall.py."}),
            serde_json::json!({"n":2,"kind":"assistant","text":"I decided to use BM25."}),
            serde_json::json!({"n":3,"kind":"tool_result","text":"error: command failed"}),
        ];
        let entries = extract_ledger(&events, 600);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].decisions.len(), 1);
        assert!(entries[0].artifacts.iter().any(|x| x.contains("recall.py")));
        assert!(entries[1].decisions.is_empty() && !entries[1].claims.is_empty());
        assert_eq!(entries[2].errors, 1);
    }

    #[test]
    fn ledger_markers_use_word_boundaries_not_substrings() {
        // 'housing'/'causing' contain 'using'; 'undecided' contains 'decided';
        // 'collateral' contains 'later' — none are real markers (oracle \b...\b).
        let events = vec![
            serde_json::json!({"n":1,"kind":"user","text":"The housing plan is settled now."}),
            serde_json::json!({"n":2,"kind":"user","text":"The collateral damage was limited."}),
            serde_json::json!({"n":3,"kind":"user","text":"This is undecided still."}),
        ];
        let entries = extract_ledger(&events, 600);
        assert!(
            entries.is_empty(),
            "substring markers over-extracted garbage: {entries:?}"
        );
    }

    // C1/C2 (cross-slice review): the ledger markers use PYTHON's word
    // class and case folding, not Rust's. U+00B2 is a NON-word char to
    // Python ("decided²" is a boundary: no decision), a combining mark IS a
    // word char ("decided\u{301}" is NOT a boundary: decision), and
    // CPython's `re.I` folds U+0130/U+0131 onto `i`/`I` ("the fİx İs the
    // null guard" is a decision; Rust's simple folding misses it).
    #[test]
    fn ledger_markers_use_python_word_class_and_case_folding() {
        let events = vec![
            serde_json::json!({"n":1,"kind":"tool_result","call_id":"c1","status":"ok","exit_code":0,"text":"we decided\u{00b2} to use the cache layer"}),
            serde_json::json!({"n":2,"kind":"tool_result","call_id":"c2","status":"ok","exit_code":0,"text":"we decided\u{0301} to use the cache layer"}),
            serde_json::json!({"n":3,"kind":"user","text":"the f\u{130}x \u{131}s the null guard"}),
        ];
        let entries = extract_ledger(&events, 600);
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(
            entries[0].n, 2,
            "only the decided\u{301} event is a decision — U+00B2 is a Python \
             word boundary, a combining mark is not: {entries:?}"
        );
        assert_eq!(
            entries[1].n, 3,
            "the fİx İs the null guard must be a decision under CPython re.I: \
             {entries:?}"
        );
        assert_eq!(
            entries[1].decisions,
            vec!["the f\u{130}x \u{131}s the null guard".to_owned()]
        );
    }

    #[test]
    fn ledger_non_thread_suppresses_status_echoes_and_counts() {
        // D-WS7: 'tasks added' status echoes and 'N/M' counts are not actionable
        // open threads even though they contain 'pending'.
        let events = vec![
            serde_json::json!({"n":1,"kind":"tool_result","text":"Tasks added: pending review items."}),
            serde_json::json!({"n":2,"kind":"tool_result","text":"Progress 2/3 pending items done."}),
        ];
        let entries = extract_ledger(&events, 600);
        assert!(
            entries.iter().all(|e| e.open_threads.is_empty()),
            "status echoes/counts must not become open threads: {entries:?}"
        );
    }

    #[test]
    fn ledger_length_gate_counts_characters_not_bytes() {
        // A 181-char / 481-byte Unicode decision: Python keeps (<=400 chars); the
        // byte gate wrongly dropped it. 'using ３' is 7 chars / 9 bytes: Python
        // drops (<=8 chars); the byte gate wrongly kept it.
        let long = format!("We decided to use the new plan {}", "测".repeat(150));
        let events = vec![
            serde_json::json!({"n":1,"kind":"user","text":long}),
            serde_json::json!({"n":2,"kind":"user","text":"using ３"}),
        ];
        let entries = extract_ledger(&events, 600);
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(
            entries[0].n, 1,
            "the Unicode decision must survive: {entries:?}"
        );
        assert_eq!(entries[0].decisions.len(), 1);
    }
}
