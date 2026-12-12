//! M8d-d1-scout — salvage: bounded scratch recovery and the error-result
//! check (pure folds; file contents arrive as inputs, file I/O stays at the
//! caller edge). Folded from `kern/engine/subagents.py` `_salvage_text`,
//! `_looks_like_error` and the P6/F2 error-salvage branch.

/// Chars inlined per artifact (`_SALVAGE_PER_FILE`, audit R1 sub_12 F2).
pub(crate) const SALVAGE_PER_FILE_CHARS: usize = 20_000;
/// Chars inlined across all artifacts (`_SALVAGE_TOTAL`).
pub(crate) const SALVAGE_TOTAL_CHARS: usize = 40_000;
/// The block header, verbatim.
pub(crate) const SALVAGE_HEADER: &str = "## Salvaged artifacts (recovered after the run did \
     not produce a clean final report)\n\n";

/// The verbatim head of the salvaged-reply wrapper. Extracted so the renderer
/// (below) and every verification consumer share ONE marker: a reply carrying
/// it is recovered scratch, never a verified deliverable.
pub(crate) const SALVAGE_UNVERIFIED_PREFIX: &str = "⚠ subagent ended without a clean final report";

/// True when `reply` is the salvage wrapper rather than honest work.
///
/// This is the single gate a receipt consumer must consult before treating a
/// child's reply as a verified result: salvaged partial work is RECOVERY
/// evidence, and it never earns a verified receipt (the tournament
/// adjudicator refuses such a submission outright).
pub(crate) fn reply_is_salvaged_unverified(reply: &str) -> bool {
    reply.trim_start().starts_with(SALVAGE_UNVERIFIED_PREFIX)
}

/// Result verification (P6): a "result" that is really an error string (a
/// 502/transport failure surfaced as the final reply) must never become the
/// deliverable. An empty reply counts as an error.
pub(crate) fn looks_like_error(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return true;
    }
    let head: String = text
        .chars()
        .take(160)
        .collect::<String>()
        .to_ascii_lowercase();
    head.starts_with("[error")
        || head.starts_with("error:")
        || head.contains("stage=transport")
        || head.contains("http status=5")
}

/// Bounded salvage rendering over pooled entries `(path, body_or_unreadable)`
/// (`_salvage_text`). Every non-empty readable file is LISTED (its path is
/// the durable pointer); bodies are capped per-file and by the total budget
/// — once spent, remaining files degrade to path-only entries. Unreadable
/// files and empty files are listed/skipped exactly like the oracle.
/// Returns `(text, artifact_paths_with_content)`; the header appears only
/// when at least one artifact produced visible text.
pub(crate) fn salvage_text(
    entries: &[(String, Option<String>)],
    per_file: usize,
    total: usize,
) -> (String, Vec<String>) {
    let mut parts: Vec<String> = Vec::new();
    let mut artifacts: Vec<String> = Vec::new();
    let mut used: usize = 0;
    let mut exhausted = false;
    for (path, body) in entries {
        let Some(body) = body else {
            parts.push(format!("### `{path}` (unreadable)\n"));
            continue;
        };
        if body.trim().is_empty() {
            continue;
        }
        artifacts.push(path.clone());
        let cap = if exhausted {
            0
        } else {
            per_file.min(total.saturating_sub(used))
        };
        if cap == 0 {
            exhausted = true;
            parts.push(format!(
                "### `{path}` (full text on disk — salvage budget spent)\n"
            ));
            continue;
        }
        let char_count = body.chars().count();
        if char_count > cap {
            // Chars are the Python `len(body)` analogue here; on the boundary
            // where chars > bytes the oracle would truncate earlier — d1 pins
            // the char-count contract for ASCII scratch, byte semantics are
            // d2's (they need real file reads).
            let head: String = body.chars().take(cap).collect();
            parts.push(format!(
                "### `{path}` (truncated to {cap} chars — full text on disk)\n\n{head}\n…[truncated]\n"
            ));
            used += cap;
        } else {
            parts.push(format!("### `{path}`\n\n{body}\n"));
            used += char_count;
        }
        if used >= total {
            exhausted = true;
        }
    }
    let text = parts.join("\n");
    if !artifacts.is_empty() && !text.trim().is_empty() {
        return (format!("{SALVAGE_HEADER}{text}"), artifacts);
    }
    (text, artifacts)
}

/// What the error-salvage fold produced.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ErrorSalvageOutcome {
    /// F3: the ORIGINAL diagnosis kept for the entry/event (`reply[:200]` —
    /// the salvage wrapper must never replace it).
    pub error: String,
    /// The reply that becomes the child's `result`: the salvage wrapper when
    /// scratch text exists, else the original reply untouched.
    pub reply: String,
    pub salvaged: bool,
}

/// The P6/F2 fold: an error-looking final reply is NOT the deliverable —
/// the diagnosis is kept and the scratch is salvaged into the reply when any
/// rendered text exists. `None` when the reply is honest work.
pub(crate) fn salvage_error_result(
    reply: &str,
    salvaged_text: &str,
) -> Option<ErrorSalvageOutcome> {
    if !looks_like_error(reply) {
        return None;
    }
    // The diagnosis is the head-200-chars of the original reply (F3).
    let error: String = reply.chars().take(200).collect();
    if salvaged_text.trim().is_empty() {
        return Some(ErrorSalvageOutcome {
            error,
            reply: reply.to_owned(),
            salvaged: false,
        });
    }
    let reply = format!(
        "{SALVAGE_UNVERIFIED_PREFIX} (last output looked like an error). \
         Salvaged work:\n\n{salvaged_text}"
    );
    Some(ErrorSalvageOutcome {
        error,
        reply,
        salvaged: true,
    })
}

// ===========================================================================
// w29 — honest partial-salvage accounting
// ===========================================================================

/// What a salvage render actually recovered.
///
/// The accounting is derived from the RENDERED text (the salvage markers
/// themselves) rather than a second copy of the cap arithmetic, so the
/// summary can never drift from what [`salvage_text`] printed. It exists so a
/// caller can report partial recovery truthfully ("2 artifacts inlined, 1
/// truncated") instead of implying a complete artifact set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SalvageSummary {
    /// Paths whose non-empty body was pooled — exactly [`salvage_text`]'s
    /// returned artifact list (a payload that was truncated or left on disk
    /// because the budget was spent is still listed here).
    pub artifacts: Vec<String>,
    /// Paths whose payload hit the per-file or total cap.
    pub truncated: Vec<String>,
    /// Paths listed path-only because the total budget was already spent.
    pub budget_spent: Vec<String>,
    /// Paths listed as unreadable (the entry was `None`).
    pub unreadable: Vec<String>,
    /// Payload characters actually inlined across all artifacts.
    pub payload_chars: usize,
    pub per_file_cap: usize,
    pub total_cap: usize,
}

impl SalvageSummary {
    /// True when the salvage lost something: a truncated payload, an artifact
    /// listed without text, or an unreadable file.
    pub(crate) fn is_partial(&self) -> bool {
        !self.truncated.is_empty() || !self.budget_spent.is_empty() || !self.unreadable.is_empty()
    }

    /// One factual line a receipt/report consumer can quote. It states what
    /// was recovered and what was NOT; it never claims the salvage is
    /// complete or verified.
    pub(crate) fn evidence_line(&self) -> String {
        format!(
            "salvage: {} artifact(s) inlined, {} truncated, {} listed without text, \
             {} unreadable; {} payload char(s) inlined (caps per_file={} total={})",
            self.artifacts.len(),
            self.truncated.len(),
            self.budget_spent.len(),
            self.unreadable.len(),
            self.payload_chars,
            self.per_file_cap,
            self.total_cap
        )
    }
}

/// One `### \`path\` (marker)` header emitted by [`salvage_text`].
static SALVAGE_ENTRY_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?m)^### `([^`]+)`([^\n]*)$")
        .expect("salvage entry regex is a compile-time constant")
});

/// Account for a salvage render by re-reading its own markers.
///
/// `artifacts` matches [`salvage_text`]'s returned artifact list exactly (the
/// paths whose non-empty text was inlined), and `payload_chars` counts only
/// the characters that were actually printed — a truncated payload counts its
/// printed prefix, a budget-spent entry counts zero.
pub(crate) fn summarize_salvage(
    entries: &[(String, Option<String>)],
    per_file: usize,
    total: usize,
) -> SalvageSummary {
    let (text, _) = salvage_text(entries, per_file, total);
    let mut summary = SalvageSummary {
        artifacts: Vec::new(),
        truncated: Vec::new(),
        budget_spent: Vec::new(),
        unreadable: Vec::new(),
        payload_chars: 0,
        per_file_cap: per_file,
        total_cap: total,
    };
    let headers: Vec<(String, String, usize, usize)> = SALVAGE_ENTRY_RE
        .captures_iter(&text)
        .map(|caps| {
            let matched = caps.get(0).expect("capture group 0 always matches");
            (
                caps[1].to_owned(),
                caps[2].trim().to_owned(),
                matched.start(),
                matched.end(),
            )
        })
        .collect();
    for (index, (path, marker, _header_start, header_end)) in headers.iter().enumerate() {
        let body_end = headers.get(index + 1).map_or(text.len(), |next| next.2);
        // Only the structural newlines and the truncation marker are stripped:
        // the payload count is what was actually printed, so a caller cannot
        // overstate how much scratch was recovered.
        let body = text[*header_end..body_end]
            .trim_matches('\n')
            .trim_end_matches("\u{2026}[truncated]")
            .trim_matches('\n');
        if marker.contains("(unreadable)") {
            summary.unreadable.push(path.clone());
        } else if marker.contains("salvage budget spent") {
            // `salvage_text` lists the path as an artifact before it discovers
            // the spent budget, so the accounting mirrors that exactly.
            summary.budget_spent.push(path.clone());
            summary.artifacts.push(path.clone());
        } else if marker.contains("(truncated to") {
            summary.truncated.push(path.clone());
            summary.artifacts.push(path.clone());
            summary.payload_chars += body.chars().count();
        } else {
            summary.artifacts.push(path.clone());
            summary.payload_chars += body.chars().count();
        }
    }
    summary
}
