//! M8d-d1-scout — infra-retry policy: a child killed by a PROVIDER-side
//! failure (rate limit / overload / 5xx / transport) earns ONE bounded
//! automatic respawn with a fresh session; `context_length` never does.
//! Folded from `kern/engine/subagents.py` `_is_infra_error`,
//! `_max_infra_retries` and `_maybe_autoretry_infra`.

/// The head-400-char infra markers, verbatim order (`_INFRA_ERROR_MARKERS`).
pub(crate) const INFRA_ERROR_MARKERS: [&str; 11] = [
    "rate_limit",
    "http status=429",
    "http status=5",
    "overloaded",
    "[transport",
    "stage=transport",
    "transport error",
    "timed out",
    "connection error",
    "connection refused",
    "connection reset",
];

/// Default in-loop retry budget (`KEPIK_SUBAGENT_AUTORETRY`).
pub(crate) const DEFAULT_MAX_INFRA_RETRIES: i64 = 1;
/// The hard cap (`_max_infra_retries` clamps to `[0, 2]`).
pub(crate) const HARD_MAX_INFRA_RETRIES: i64 = 2;

/// `_max_infra_retries`: the operator budget, clamped to `[0, 2]`. An
/// unparseable setting falls back to 1 (Python's `except ValueError`).
pub(crate) fn max_infra_retries(setting: Option<&str>) -> i64 {
    match setting.map(str::trim) {
        None => DEFAULT_MAX_INFRA_RETRIES,
        Some(raw) => match raw.parse::<i64>() {
            Ok(value) => value.clamp(0, HARD_MAX_INFRA_RETRIES),
            Err(_) => DEFAULT_MAX_INFRA_RETRIES,
        },
    }
}

/// `_is_infra_error`: True when the failure text points at the PROVIDER/
/// network, not the task. The head is `text.strip()[:400].lower()`;
/// watchdog/stall/breaker/cancel/interrupt diagnoses and `context_length` /
/// `[content` failures are NEVER infra (re-running the identical task would
/// overflow identically).
pub(crate) fn is_infra_error(text: &str) -> bool {
    // The oracle reads the head-400-char window of the STRIPPED text only.
    let head: String = text
        .trim()
        .chars()
        .take(400)
        .collect::<String>()
        .to_ascii_lowercase();
    if head.is_empty() {
        return false;
    }
    // The watchdog/cancel/interrupt diagnoses and the context-length family
    // are NEVER infra — re-running the identical task would overflow or die
    // identically.
    const REFUSED_HEADS: [&str; 5] = ["watchdog", "stalled", "breaker", "cancelled", "interrupted"];
    if REFUSED_HEADS
        .iter()
        .any(|head_word| head.starts_with(head_word))
    {
        return false;
    }
    if head.contains("context_length") || head.contains("[content") {
        return false;
    }
    INFRA_ERROR_MARKERS
        .iter()
        .any(|marker| head.contains(&marker.to_ascii_lowercase()))
}

/// The retry-context note prepended on respawn (`<retry-context>` verbatim,
/// `err[:120]`).
pub(crate) fn retry_context_note(attempt: i64, err: &str) -> String {
    let head: String = err.chars().take(120).collect();
    format!(
        "\n\n<retry-context>Attempt {attempt} of this task died on an infra \
         error ({head}). Salvaged work, if any, is referenced in that \
         attempt's report. Resume the SAME task; do not redo work already \
         saved on disk.</retry-context>"
    )
}

/// Backoff seconds: `min(2.0 * attempt, 8.0)`.
pub(crate) fn retry_backoff_s(attempt: i64) -> f64 {
    (2.0 * attempt as f64).min(8.0)
}

/// The lineage a retry leaves on the failed entry and the new one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RetryOutcome {
    /// `attempt` recorded on the `subagent_retry` row.
    pub attempt: i64,
    pub backoff_s: f64,
    /// The failed entry gets `retried_as` = the new handle.
    pub new_handle: String,
    /// The respawn inherits the FULL contract; this is its retry note.
    pub note: String,
    /// `reason=err[:160]` journaled on the retry row.
    pub reason: String,
}

/// `_maybe_autoretry_infra` decision fold. `None` when the child is not
/// retried (already retried, budget spent, or not an infra failure). The
/// respawn is a NEW handle with a fresh session and inherits the FULL
/// contract; the failed entry records `retried_as`.
pub(crate) fn maybe_autoretry_infra(
    error: &str,
    already_retried: bool,
    infra_retry: i64,
    max_retries: i64,
    new_handle: &str,
) -> Option<RetryOutcome> {
    // The oracle strips the diagnosis ONCE and classifies + quotes the SAME
    // stripped text — leading/trailing whitespace must never leak into the
    // journaled reason or the retry note (`err = (entry.get("error") or
    // "").strip()`).
    let error = error.trim();
    if already_retried || infra_retry >= max_retries || !is_infra_error(error) {
        return None;
    }
    let attempt = infra_retry + 1;
    let reason: String = error.chars().take(160).collect();
    Some(RetryOutcome {
        attempt,
        backoff_s: retry_backoff_s(attempt),
        new_handle: new_handle.to_owned(),
        note: retry_context_note(attempt, error),
        reason,
    })
}
