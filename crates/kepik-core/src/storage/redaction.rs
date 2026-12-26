//! Journal-boundary event redaction, ported from the Python oracle
//! (`kern/storage.py::redact_event` + `kern/syscalls.py::redact`).
//!
//! Applied to EVERY emitted event in both the flat and native writers, exactly
//! where Python redacts at `kern/journal.py:222`. This is DISTINCT from the
//! tool-layer redaction (`tools/redact.rs`): the boundary is the final scrub of
//! the durable journal, matching the oracle's markers and policy.
//!
//! Policy (oracle):
//! * user-marked `[secret]...[/secret]` spans are ALWAYS removed, in every field;
//! * tool-result text is always pattern-redacted before model serving and
//!   durable write; the retained legacy environment variable cannot disable it;
//! * dict values and list items recurse; dict KEYS are never redacted.

use regex::Regex;
use serde_json::{Map, Value};
use std::sync::OnceLock;

/// Current serving markers. Historical markers remain protected on replay.
pub const SECRET_SPAN_MARKER: &str = "[redacted:secret-marked-by-user]";
pub const PATTERN_MARKER: &str = "[redacted-by-kepik]";

/// F.3 honesty-note prefix (`kern/syscalls.py:3034`), byte-exact. Appended by
/// the tool-SERVING policy (`tools/redact.rs::redact_tool_text`) whenever served
/// content was modified; the slate/ledger look for it so they stop promising
/// "byte-identical" for a view that is not the file's bytes.
pub const TOOL_TEXT_NOTE_PREFIX: &str = "[kepik: served content was modified before delivery";

/// Pre-fix Rust tool-layer marker. Retained ONLY so undo/restore guards keep
/// failing closed on legacy staged journals written before the oracle marker
/// switch; the serving policy no longer emits it.
pub const LEGACY_TOOL_MARKER: &str = "[REDACTED]";

/// Fail-closed marker test for undo/restore guards: the three oracle markers
/// (`syscalls.has_redaction_markers`) PLUS the legacy tool-layer marker. A
/// redacted old_str/new_str/content can never prove a reversible edit, so any
/// of these markers must refuse the inverse. Strictly more fail-closed than
/// the legacy "[REDACTED]"-only check; no fail-open path is added.
pub fn contains_redaction_marker(text: &str) -> bool {
    text.contains(SECRET_SPAN_MARKER)
        || text.contains(PATTERN_MARKER)
        || text.contains(TOOL_TEXT_NOTE_PREFIX)
        || text.contains(LEGACY_TOOL_MARKER)
        // Existing receipts remain ineligible for undo and exact-file claims.
        || text.contains("[redacted-by-kern]")
        || text.contains("[kern: served content was modified before delivery")
}

fn secret_span_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Python: r"\[secret\].*?\[/secret\]" with DOTALL | IGNORECASE.
    RE.get_or_init(|| Regex::new(r"(?is)\[secret\].*?\[/secret\]").unwrap())
}

/// The oracle `_REDACT_RULES`. The last rule has two capture groups and keeps
/// group 1 (the key/separator prefix), replacing only the secret value.
fn pattern_rules() -> &'static [(Regex, bool)] {
    static RULES: OnceLock<Vec<(Regex, bool)>> = OnceLock::new();
    RULES.get_or_init(|| {
        vec![
            (Regex::new(r"sk-[A-Za-z0-9_-]{16,}").unwrap(), false),
            (Regex::new(r"AKIA[0-9A-Z]{16}").unwrap(), false),
            (Regex::new(r"gh[pousr]_[A-Za-z0-9]{16,}").unwrap(), false),
            (Regex::new(r"xox[baprs]-[A-Za-z0-9-]{10,}").unwrap(), false),
            (
                Regex::new(
                    r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
                )
                .unwrap(),
                false,
            ),
            (
                Regex::new(r"(?i)bearer[\s\x{1C}-\x{1F}]+[A-Za-z0-9._~+/=-]{20,}").unwrap(),
                false,
            ),
            (
                Regex::new(
                    r#"(?i)((?:api[_-]?key|api[_-]?secret|access[_-]?token|auth[_-]?token|token|secret|password|passwd|authorization)["']?[\s\x{1C}-\x{1F}]*[:=][\s\x{1C}-\x{1F}]*["']?)([A-Za-z0-9._~+/=-]{16,})"#,
                )
                .unwrap(),
                true,
            ),
        ]
    })
}

/// `kern/syscalls.py::redact_secret_spans` — the explicit user contract.
pub fn redact_secret_spans(text: &str) -> String {
    secret_span_re()
        .replace_all(text, SECRET_SPAN_MARKER)
        .into_owned()
}

fn redact_patterns_with_marker(text: &str, marker: &str) -> String {
    let mut out = text.to_owned();
    for (re, keep_prefix) in pattern_rules() {
        if *keep_prefix {
            out = re.replace_all(&out, format!("${{1}}{marker}")).into_owned();
        } else {
            out = re.replace_all(&out, marker).into_owned();
        }
    }
    out
}

fn redact_patterns(text: &str) -> String {
    redact_patterns_with_marker(text, PATTERN_MARKER)
}

/// Serving-only high-entropy supplement. Kept out of the durable journal
/// boundary because opaque IDs, commit hashes, and workspace paths are
/// long-lived identifiers, not credentials. Serving one to the model is still
/// an unnecessary disclosure, so model-visible text gets the extra pass.
fn redact_high_entropy_tokens(text: &str) -> String {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    let token = TOKEN.get_or_init(|| Regex::new(r"[A-Za-z0-9._~+=-]{32,}").unwrap());
    let mut out = token
        .replace_all(text, |captures: &regex::Captures<'_>| {
            let value = captures.get(0).expect("token capture").as_str();
            if !is_dotted_package_or_class(value) && is_high_entropy_token(value) {
                PATTERN_MARKER.to_owned()
            } else {
                value.to_owned()
            }
        })
        .into_owned();
    // Base64 secrets contain `/`, which is also the path separator. Widening the
    // general charset to include it rewrote functional file paths (`output_path`
    // became `[redacted-by-kepik]` in the durable journal). Match the narrow
    // shape instead: a long run of pure base64, which cannot contain `.` or `-`
    // and therefore cannot be a path with an extension or a kebab-case segment,
    // while still exempting slash-separated filesystem paths without embedded
    // high-entropy secret segments.
    static BASE64: OnceLock<Regex> = OnceLock::new();
    let base64 = BASE64.get_or_init(|| Regex::new(r"[A-Za-z0-9+/=]{40,}").unwrap());
    out = base64
        .replace_all(&out, |captures: &regex::Captures<'_>| {
            let value = captures.get(0).expect("base64 capture").as_str();
            if !is_slash_separated_path(value) && is_high_entropy_token(value) {
                PATTERN_MARKER.to_owned()
            } else {
                value.to_owned()
            }
        })
        .into_owned();
    out
}

fn is_lowercase_ident_segment(segment: &str) -> bool {
    (2..=24).contains(&segment.len())
        && segment
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase())
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn is_random_token_segment(segment: &str) -> bool {
    // Android `/data/app/~~.../com.example.app-<16-byte-base64-nonce>==/`
    // appends a <=24-char install nonce after `-` on the final package segment.
    // Strip a lowercase package prefix before `-` so the package name does not
    // push a 24-char install nonce past the 28-char cutoff, while still
    // flagging a >=28-char random token after `-` or any token whose pre-dash
    // part is itself mixed-case/random.
    let candidate = match segment.split_once('-') {
        Some((prefix, suffix)) if is_lowercase_ident_segment(prefix) => suffix,
        _ => segment,
    };
    if candidate.len() < 28 {
        return false;
    }
    has_mixed_case_and_digit(candidate) && shannon_entropy(candidate) >= 3.5
}

fn is_dotted_package_or_class(value: &str) -> bool {
    let trimmed = value.trim_matches('.');
    // Allow leading `<ident>=` from unquoted key/attribute assignments
    // (e.g. `package=com.example.app.Widget44Provider`) while keeping trailing
    // `==` install-nonce padding intact and rejecting `=` inside the value.
    let core = trimmed
        .split_once('=')
        .filter(|&(lhs, rhs)| {
            !rhs.is_empty() && !rhs.starts_with('=') && is_lowercase_ident_segment(lhs)
        })
        .map_or(trimmed, |(_, rhs)| rhs);
    if core.starts_with("eyJ")
        || core.contains('+')
        || core.contains("..")
        || core.trim_end_matches('=').contains('=')
        || core.matches('.').count() < 2
    {
        return false;
    }
    let segments: Vec<&str> = core.split('.').collect();
    if !segments
        .first()
        .copied()
        .is_some_and(is_lowercase_ident_segment)
    {
        return false;
    }
    let ident_segments = segments
        .iter()
        .copied()
        .filter(|segment| is_lowercase_ident_segment(segment))
        .count();
    ident_segments >= 2 && !segments.iter().copied().any(is_random_token_segment)
}

fn is_lowercase_path_segment(segment: &str) -> bool {
    (1..=32).contains(&segment.len())
        && segment
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase())
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

fn is_camel_or_pascal_path_segment(segment: &str) -> bool {
    let len = segment.len();
    if !(2..=40).contains(&len)
        || !segment
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic())
    {
        return false;
    }
    let lower = segment.bytes().filter(u8::is_ascii_lowercase).count();
    let upper = segment.bytes().filter(u8::is_ascii_uppercase).count();
    let digits = segment.bytes().filter(u8::is_ascii_digit).count();
    if lower == 0 || lower * 5 < len * 3 || upper * 3 > len || digits * 4 > len {
        return false;
    }
    let char_class = |byte: u8| -> u8 {
        if byte.is_ascii_lowercase() {
            0
        } else if byte.is_ascii_uppercase() {
            1
        } else {
            2
        }
    };
    let transitions = segment
        .as_bytes()
        .windows(2)
        .filter(|pair| char_class(pair[0]) != char_class(pair[1]))
        .count();
    transitions <= 6 && (len <= 5 || transitions * 5 <= len * 2)
}

fn is_clean_path_segment(segment: &str) -> bool {
    is_lowercase_path_segment(segment)
        || is_camel_or_pascal_path_segment(segment)
        || ((1..=8).contains(&segment.len()) && segment.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_slash_separated_path(value: &str) -> bool {
    if !value.contains('/') || value.contains('+') || value.contains('=') {
        return false;
    }
    let segments: Vec<&str> = value
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.len() < 2 {
        return false;
    }
    if !segments.iter().copied().all(is_clean_path_segment) {
        return false;
    }
    let lowercase_words = segments
        .iter()
        .copied()
        .filter(|segment| segment.len() >= 2 && is_lowercase_path_segment(segment))
        .count();
    if lowercase_words >= 2 {
        return true;
    }
    // Also permit deeper TitleCase/PascalCase directory hierarchies (e.g.
    // `Users/Alice/Documents/Projects/Android2/MainActivity`) when overall
    // uppercase density stays at natural identifier levels (<= 25%).
    let total_upper: usize = segments
        .iter()
        .map(|segment| segment.bytes().filter(u8::is_ascii_uppercase).count())
        .sum();
    let total_alpha: usize = segments
        .iter()
        .map(|segment| segment.bytes().filter(u8::is_ascii_alphabetic).count())
        .sum();
    segments.len() >= 4 && total_alpha > 0 && total_upper * 4 <= total_alpha
}

fn has_mixed_case_and_digit(value: &str) -> bool {
    let has_lower = value.bytes().any(|byte| byte.is_ascii_lowercase());
    let has_upper = value.bytes().any(|byte| byte.is_ascii_uppercase());
    let has_digit = value.bytes().any(|byte| byte.is_ascii_digit());
    has_lower && has_upper && has_digit
}

fn shannon_entropy(value: &str) -> f64 {
    if value.is_empty() {
        return 0.0;
    }
    let mut counts = [0usize; 256];
    for byte in value.bytes() {
        counts[byte as usize] += 1;
    }
    let len = value.len() as f64;
    counts
        .iter()
        .filter(|count| **count != 0)
        .map(|count| {
            let probability = *count as f64 / len;
            -probability * probability.log2()
        })
        .sum()
}

fn is_high_entropy_token(value: &str) -> bool {
    if value.len() < 32 {
        return false;
    }
    // UUIDs and hex digests are identifiers. They are single-case; a credential
    // needs mixed case plus digits to survive this gate.
    if !has_mixed_case_and_digit(value) {
        return false;
    }
    shannon_entropy(value) >= 3.5
}

/// Fail-closed vendor-prefix detector. The structural rules above are precise;
/// this supplement catches short values the rules deliberately leave alone
/// (the oracle keeps `sk-short`), so environment scrubbing still refuses them.
fn has_vendor_prefix(text: &str) -> bool {
    ["sk-", "AKIA", "ghp_", "xoxb-", "Bearer "]
        .iter()
        .any(|marker| {
            let mut cursor = 0;
            while let Some(relative) = text[cursor..].find(marker) {
                let start = cursor + relative;
                // Same word boundary as the scrubber: `task-force` is prose, not
                // a credential. Without this, the fail-closed guard refused
                // legitimate reports that merely contained an `sk-` substring.
                let starts_a_word = start == 0
                    || text[..start]
                        .chars()
                        .next_back()
                        .is_some_and(|previous| !previous.is_alphanumeric());
                if starts_a_word {
                    return true;
                }
                cursor = start + marker.len();
            }
            false
        })
}

/// True when any shared rule would redact part of `text`. This is the single
/// detector used by process environment scrubbing and tool serving.
pub fn contains_secret_pattern(text: &str) -> bool {
    redact_patterns(text) != text
        || redact_high_entropy_tokens(text) != text
        || has_vendor_prefix(text)
}

/// Serving view for arbitrary bytes. Invalid UTF-8 is lossily decoded so a
/// malformed byte sequence cannot bypass the detector; callers must not treat
/// the result as byte-identical to the source.
pub fn redact_bytes(bytes: &[u8]) -> Vec<u8> {
    redact_text_serving(&String::from_utf8_lossy(bytes)).into_bytes()
}

/// Model-visible text policy: the durable pattern set plus the high-entropy
/// supplement.
pub fn redact_text_serving(text: &str) -> String {
    redact_high_entropy_tokens(&redact_text_full(text))
}

/// Recursive model-visible value scrub. Keys stay structural; values use the
/// serving policy. A value under a credential-named key is always replaced,
/// even when the value itself is too short or too plain to match a pattern.
pub fn redact_value_serving(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(redact_text_serving(text)),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, val)| {
                    let scrubbed = if sensitive_key(key) {
                        redact_sensitive_value(val)
                    } else {
                        redact_value_serving(val)
                    };
                    (key.clone(), scrubbed)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact_value_serving).collect()),
        other => other.clone(),
    }
}

fn sensitive_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "api-key",
        "authorization",
        "credential",
        "private_key",
        "private-key",
        // Cookie jars, connection strings, webhook URLs and signatures carry
        // credentials without naming one of the words above. A session cookie
        // was emitted verbatim because `cookie` was not on this list.
        "cookie",
        "dsn",
        "signature",
        "webhook",
        "access_key",
        "access-key",
    ]
    .iter()
    .any(|needle| key.contains(needle))
}

fn redact_sensitive_value(value: &Value) -> Value {
    match value {
        Value::String(_) => Value::String(PATTERN_MARKER.into()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, val)| (key.clone(), redact_sensitive_value(val)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact_sensitive_value).collect()),
        other => other.clone(),
    }
}

/// Provider/error diagnostics scrub. Shares the structural rules and adds the
/// legacy fail-closed vendor-token scan under the legacy `[REDACTED]` marker.
/// This is not a serving path: diagnostics are not file-content observations.
pub fn redact_for_diagnostics(text: &str) -> String {
    let mut out = redact_patterns_with_marker(&redact_secret_spans(text), LEGACY_TOOL_MARKER);
    for marker in ["sk-", "ghp_", "xoxb-", "Bearer "] {
        let mut cursor = 0;
        while let Some(relative) = out[cursor..].find(marker) {
            let start = cursor + relative;
            // A vendor token starts a word. Without this boundary check, prose
            // is rewritten: `task-force risk-based disk-usage` became
            // `ta[REDACTED] ri[REDACTED] di[REDACTED]`.
            if start > 0
                && out[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|previous| previous.is_alphanumeric())
            {
                cursor = start + marker.len();
                continue;
            }
            let token_start = start + marker.len();
            let end = out[token_start..]
                .find(|character: char| {
                    character.is_whitespace() || matches!(character, '"' | '\'' | ',')
                })
                .map(|offset| token_start + offset)
                .unwrap_or(out.len());
            out.replace_range(start..end, LEGACY_TOOL_MARKER);
            cursor = start + LEGACY_TOOL_MARKER.len();
            if cursor >= out.len() {
                break;
            }
        }
    }
    out
}

/// `kern/syscalls.py::redact` — spans first, then the pattern rules.
pub fn redact_text_full(text: &str) -> String {
    redact_patterns(&redact_secret_spans(text))
}

/// `kern/storage.py::redact_value` — recurse values, never keys.
pub fn redact_value(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(redact_text_full(text)),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, val)| (key.clone(), redact_value(val)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        other => other.clone(),
    }
}

/// Legacy environment parsing helpers retained for migration fixtures only.
#[cfg(test)]
fn python_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
}

#[cfg(test)]
fn env_truthy(raw: &str) -> bool {
    matches!(
        python_strip(raw).to_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Safe serving is always on. The legacy environment variable remains
/// intentionally ignored so a caller cannot accidentally disable redaction.
pub fn tool_text_redaction_enabled() -> bool {
    true
}

/// `kern/storage.py::redact_event` applied to an event's content fields.
/// `n`/`ts`/`kind` are structural writer metadata (never secret-bearing), so
/// only the content fields are scrubbed — equivalent to the oracle, which also
/// passes those through unchanged.
pub fn redact_event_fields(kind: &str, fields: &mut Map<String, Value>) {
    let tool_text_exempt = kind == "tool_result" && !tool_text_redaction_enabled();
    for (key, value) in fields.iter_mut() {
        if tool_text_exempt && key == "text" {
            if let Value::String(text) = value {
                *value = Value::String(redact_secret_spans(text));
            } else {
                // Oracle: the spans-only exemption is str-only; any other shape
                // falls through to full redaction (storage.py:211).
                *value = redact_value(value);
            }
        } else {
            *value = redact_value(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pattern_secrets_use_the_exact_oracle_marker() {
        let out = redact_text_full("key sk-abcdefghijklmnop1234 end");
        assert_eq!(out, format!("key {PATTERN_MARKER} end"));
        assert_eq!(redact_text_full("AKIAABCDEFGHIJKLMNOP"), PATTERN_MARKER);
        assert_eq!(redact_text_full("ghp_abcdefghijklmnop1234"), PATTERN_MARKER);
        assert_eq!(redact_text_full("xoxb-1234567890abcdef"), PATTERN_MARKER);
    }

    #[test]
    fn bearer_and_key_value_patterns_match_oracle() {
        assert_eq!(
            redact_text_full("Bearer abcdefghijklmnopqrstuvwx"),
            PATTERN_MARKER
        );
        // Two-group rule keeps the key prefix, scrubs only the value.
        assert_eq!(
            redact_text_full("api_key=abcdefghijklmnopqrst"),
            format!("api_key={PATTERN_MARKER}")
        );
        assert_eq!(
            redact_text_full("password: \"abcdefghijklmnopqrst\""),
            format!("password: \"{PATTERN_MARKER}\"")
        );
    }

    #[test]
    fn private_key_block_is_redacted_across_lines() {
        let text = "-----BEGIN RSA PRIVATE KEY-----\nMIIE\nsecret\n-----END RSA PRIVATE KEY-----";
        assert_eq!(redact_text_full(text), PATTERN_MARKER);
    }

    #[test]
    fn secret_spans_are_always_removed_case_insensitive() {
        assert_eq!(
            redact_text_full("a [SECRET]hidden[/SECRET] b"),
            format!("a {SECRET_SPAN_MARKER} b")
        );
        assert_eq!(
            redact_secret_spans("x [secret]y[/secret] z"),
            format!("x {SECRET_SPAN_MARKER} z")
        );
    }

    #[test]
    fn short_tokens_below_oracle_minimums_are_kept() {
        // sk- needs >=16 trailing chars; AKIA needs exactly 16 uppercase/digits.
        assert_eq!(redact_text_full("sk-short"), "sk-short");
        assert_eq!(redact_text_full("AKIA123"), "AKIA123");
    }

    #[test]
    fn redact_value_recurses_values_not_keys() {
        let value = json!({
            "sk-abcdefghijklmnop1234": {"nested": ["token sk-abcdefghijklmnop1234"]},
            "plain": "no secret"
        });
        let out = redact_value(&value);
        // Keys are untouched even when they look like a secret.
        assert!(out.get("sk-abcdefghijklmnop1234").is_some());
        assert_eq!(
            out["sk-abcdefghijklmnop1234"]["nested"][0],
            format!("token {PATTERN_MARKER}")
        );
        assert_eq!(out["plain"], "no secret");
    }

    #[test]
    fn tool_result_text_is_fully_redacted_at_the_boundary() {
        let mut fields = Map::new();
        fields.insert(
            "text".into(),
            json!("file sk-abcdefghijklmnop1234 and [secret]x[/secret]"),
        );
        redact_event_fields("tool_result", &mut fields);
        let text = fields["text"].as_str().unwrap();
        assert!(!text.contains("sk-abcdefghijklmnop1234"));
        assert!(text.contains(PATTERN_MARKER));
        assert!(text.contains(SECRET_SPAN_MARKER));
        assert!(!text.contains("[secret]"));
    }

    #[test]
    fn assistant_text_is_fully_redacted_at_the_boundary() {
        let mut fields = Map::new();
        fields.insert("text".into(), json!("leak sk-abcdefghijklmnop1234"));
        redact_event_fields("assistant", &mut fields);
        assert_eq!(fields["text"], format!("leak {PATTERN_MARKER}"));
    }

    #[test]
    fn non_string_tool_result_text_is_fully_redacted_like_oracle() {
        // The spans-only exemption is str-only; non-string text is fully
        // redacted, which is now the only implemented path.
        let mut fields = Map::new();
        fields.insert(
            "text".into(),
            json!(["leak sk-abcdefghijklmnop1234", {"k": "[secret]x[/secret]"}]),
        );
        redact_event_fields("tool_result", &mut fields);
        assert_eq!(fields["text"][0], format!("leak {PATTERN_MARKER}"));
        assert_eq!(fields["text"][1]["k"], SECRET_SPAN_MARKER);
    }

    #[test]
    fn pattern_whitespace_includes_control_separators_like_oracle() {
        // Python \s matches U+001C..U+001F; the boundary must too (rules 6/7).
        assert_eq!(
            redact_text_full("bearer\u{1c}abcdefghijklmnopqrstuvwx"),
            PATTERN_MARKER
        );
        assert_eq!(
            redact_text_full("password\u{1c}=\u{1c}abcdefghijklmnopqrst"),
            format!("password\u{1c}=\u{1c}{PATTERN_MARKER}")
        );
    }

    #[test]
    fn env_toggle_uses_python_strip_semantics() {
        // Oracle .strip() removes U+001C, so '\x1c1\x1c' enables; Rust .trim()
        // alone would not. Test the helper directly to avoid env races.
        assert!(env_truthy("\u{1c}1\u{1c}"));
        assert!(env_truthy(" TRUE "));
        assert!(!env_truthy("0"));
        assert!(!env_truthy(""));
    }

    #[test]
    fn contains_redaction_marker_covers_both_marker_families() {
        // Oracle markers (syscalls.has_redaction_markers) ...
        assert!(contains_redaction_marker(SECRET_SPAN_MARKER));
        assert!(contains_redaction_marker(PATTERN_MARKER));
        assert!(contains_redaction_marker("[redacted-by-kern]"));
        assert!(contains_redaction_marker(
            "[kern: served content was modified before delivery"
        ));
        assert!(contains_redaction_marker(TOOL_TEXT_NOTE_PREFIX));
        assert!(contains_redaction_marker(&format!(
            "{TOOL_TEXT_NOTE_PREFIX} (secret-marked) — it is NOT byte-identical]"
        )));
        // ... plus the legacy tool-layer marker (pre-fix staged journals).
        assert!(contains_redaction_marker(LEGACY_TOOL_MARKER));
        assert!(contains_redaction_marker("old [REDACTED] new"));
        // Clean text never trips the guard.
        assert!(!contains_redaction_marker("plain file bytes"));
        assert!(!contains_redaction_marker("sk-abcdefghijklmnop1234"));
        assert!(!contains_redaction_marker(""));
    }

    #[test]
    fn serving_redaction_is_on_by_default() {
        // No environment variable can turn safe serving off.
        assert!(tool_text_redaction_enabled());
        assert_eq!(
            redact_text_serving("token sk-abcdefghijklmnop1234"),
            format!("token {PATTERN_MARKER}")
        );
    }

    #[test]
    fn serving_keeps_identifiers_but_scrubs_mixed_case_tokens() {
        // Durable journal values keep opaque identifiers.
        let id = "clm_local_36c7f176c1a846d1bdc9b2e98d2afd9b";
        assert_eq!(redact_text_full(id), id);
        assert_eq!(redact_text_serving(id), id);
        // A high-entropy mixed-case credential is scrubbed from model view.
        let token = "aB3dE5gH7jK9mN1pQ3sT5vX7zA9cD1fG";
        assert_eq!(redact_text_full(token), token);
        assert_eq!(redact_text_serving(token), PATTERN_MARKER);
        assert!(contains_secret_pattern(token));
        // The detector also refuses short vendor-prefixed values.
        assert!(contains_secret_pattern("sk-short"));
        assert!(!contains_secret_pattern("ordinary prose"));
    }

    #[test]
    fn serving_redaction_covers_known_formats() {
        let cases = [
            ("sk-abcdefghijklmnop1234", true),
            ("AKIAABCDEFGHIJKLMNOP", true),
            ("ghp_abcdefghijklmnop1234", true),
            ("xoxb-1234567890abcdef", true),
            ("Bearer abcdefghijklmnopqrstuvwx", true),
            ("api_key=abcdefghijklmnopqrst", true),
            ("password: \"abcdefghijklmnopqrst\"", true),
            ("plain text", false),
        ];
        for (text, redacted) in cases {
            let served = redact_text_serving(text);
            assert_eq!(served != text, redacted, "case {text}");
            if redacted {
                assert!(served.contains(PATTERN_MARKER), "case {text}");
            }
        }
        let key = "-----BEGIN RSA PRIVATE KEY-----\nMIIE\nsecret\n-----END RSA PRIVATE KEY-----";
        assert_eq!(redact_text_serving(key), PATTERN_MARKER);
    }

    #[test]
    fn serving_value_and_bytes_scrub_nested_shapes() {
        let value = json!({
            "headers": {"Authorization": "Bearer abcdefghijklmnopqrstuvwx"},
            "argv": ["--token=abcdefghijklmnopqrst"],
            "nested": [{"password": "abcdefghijklmnopqrst"}],
            "id": "clm_local_36c7f176c1a846d1bdc9b2e98d2afd9b"
        });
        let served = redact_value_serving(&value);
        let text = serde_json::to_string(&served).unwrap();
        assert!(!text.contains("abcdefghijklmnopqrstuvwx"));
        assert!(!text.contains("abcdefghijklmnopqrst"));
        assert!(text.contains("clm_local_36c7f176c1a846d1bdc9b2e98d2afd9b"));
        let bytes = b"prefix sk-abcdefghijklmnop1234 \xff suffix";
        let out = redact_bytes(bytes);
        let out = String::from_utf8_lossy(&out);
        assert!(!out.contains("sk-abcdefghijklmnop1234"));
        assert!(out.contains(PATTERN_MARKER));
        assert!(out.contains("suffix"));
    }

    #[test]
    fn diagnostics_marker_is_the_legacy_one() {
        assert_eq!(redact_for_diagnostics("Bearer abc123"), LEGACY_TOOL_MARKER);
        assert_eq!(
            redact_for_diagnostics("credential sk-abcdefghijklmnop1234"),
            format!("credential {LEGACY_TOOL_MARKER}")
        );
    }

    #[test]
    fn serving_preserves_android_packages_class_names_and_smali_paths() {
        let benign_cases = [
            r#"android:name="com.bubblesoft.android.bubbleupnp.Widget44Provider""#,
            "package:/data/app/~~m9XPpL90ABF2J0WjKQMXPQ==/com.bubblesoft.android.bubbleupnp-AbCdEf123456==/base.apk",
            "package:/data/app/~~m9XPpL90ABF2J0WjKQMXPQ==/com.bubblesoft.android.bubbleupnp-m9XPpL90ABF2J0WjKQMXPQ==/base.apk",
            "reverted apk_dbg2/smali_classes2/AndroidUpnpService.smali",
            "reverted apk_dbg2/smali/com/bubblesoft/android/bubbleupnp/AndroidUpnpService.smali",
            "src/main/java/com/example/Widget44Provider",
            "work/src/sources/com/bubblesoft/android/bubbleupnp/BubbleUPnPService",
            "Users/Alice/Documents/Projects/Android2/MyAppActivity",
            "com.bubblesoft.android.bubbleupnp_4.6.7.1-3000933",
            "com.bubblesoft.android.BubbleUPnP_4.6.7.1-3000933",
        ];
        for text in benign_cases {
            assert_eq!(
                redact_text_serving(text),
                text,
                "normal identifier/path must not be redacted: {text}"
            );
            assert!(
                !contains_secret_pattern(text),
                "normal identifier/path must not trip secret probe: {text}"
            );
        }
    }

    #[test]
    fn serving_still_redacts_jwts_base64_secrets_and_embedded_secret_segments() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        assert!(!is_dotted_package_or_class(jwt));
        assert_eq!(redact_text_serving(jwt), PATTERN_MARKER);
        assert!(contains_secret_pattern(jwt));

        let base64_with_slash_plus_pad =
            ["AbCdEfGhIjKlMnOpQr", "/StUvWxYz0123456789", "+AbCdE="].concat();
        assert!(!is_slash_separated_path(&base64_with_slash_plus_pad));
        assert_eq!(
            redact_text_serving(&base64_with_slash_plus_pad),
            PATTERN_MARKER
        );

        let base64_with_plus_pad =
            ["AbCdEfGhIjKlMnOpQr", "StUvWxYz0123456789", "+AbCdEf="].concat();
        assert_eq!(redact_text_serving(&base64_with_plus_pad), PATTERN_MARKER);

        let base64_with_slashes_only =
            ["aB3dE5gH7jK9mN1p", "/Q3sT5vX7zA9cD1fG", "/hI2jK4lM6nO8pQ"].concat();
        assert!(!is_slash_separated_path(&base64_with_slashes_only));
        assert_eq!(
            redact_text_serving(&base64_with_slashes_only),
            PATTERN_MARKER
        );

        let aws_secret_shape = ["wJalrXUtn", "FEMI/K7M", "DENG/bPxR", "fiCYEXAMPLEKEY"].concat();
        assert!(!is_slash_separated_path(&aws_secret_shape));
        assert_eq!(redact_text_serving(&aws_secret_shape), PATTERN_MARKER);
        assert!(contains_secret_pattern(&aws_secret_shape));

        let embedded_aws_secret = format!("secrets/prod/{aws_secret_shape}");
        assert!(!is_slash_separated_path(&embedded_aws_secret));
        assert_eq!(redact_text_serving(&embedded_aws_secret), PATTERN_MARKER);
        assert!(contains_secret_pattern(&embedded_aws_secret));

        let synthetic_token = ["aB3dE5gH7jK9mN1p", "Q3sT5vX7zA9cD1fG"].concat();
        let embedded_path = format!("foo/{synthetic_token}/bar");
        assert!(!is_slash_separated_path(&embedded_path));
        assert_eq!(
            redact_text_serving(&embedded_path),
            format!("foo/{PATTERN_MARKER}/bar")
        );

        let dotted_secret = format!("prefix.{synthetic_token}.suffix");
        assert!(!is_dotted_package_or_class(&dotted_secret));
        assert_eq!(redact_text_serving(&dotted_secret), PATTERN_MARKER);

        let package_with_secret_suffix =
            format!("com.bubblesoft.android.bubbleupnp-{synthetic_token}");
        assert!(!is_dotted_package_or_class(&package_with_secret_suffix));
        assert_eq!(
            redact_text_serving(&package_with_secret_suffix),
            PATTERN_MARKER
        );
    }
}
