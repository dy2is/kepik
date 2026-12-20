//! Calibrated, advisory-first deterministic code and UX craft checks.
//!
//! All detectors in this module are pure, deterministic, zero-LLM-token, and
//! strictly non-blocking (`advisory_only: true`). Thresholds are calibrated
//! against real Kepik production modules so genuine AI slop is surfaced without
//! false positives on idiomatic production code.

mod rules;

use crate::quality::change_set::canonicalize_relative_path;
use rules::{detect_lint_suppression, detect_placeholder_copy};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Rule identifier for unimplemented placeholder stubs in production code.
pub const RULE_PLACEHOLDER_STUB: &str = "craft.placeholder_stub";
/// Rule identifier for oversized source files exceeding `max_file_lines`.
pub const RULE_BLOATED_FILE: &str = "craft.bloated_file";
/// Rule identifier for trivial pass-through wrappers or empty module boilerplate.
pub const RULE_VACUOUS_WRAPPER: &str = "craft.vacuous_wrapper";
/// Rule identifier for apologetic or meta AI narration comments.
pub const RULE_AI_SLOP_NARRATION: &str = "craft.ai_slop_narration";
/// Rule identifier for raw debug traces or placeholder copy in user-facing text.
pub const RULE_UX_JARGON_WALL: &str = "craft.ux_jargon_wall";
/// Rule identifier for blanket unmotivated lint suppressions in production code.
pub const RULE_LINT_SUPPRESSION: &str = "craft.lint_suppression";
/// Rule identifier for unreplaced template or AI filler copy in production or doc files.
pub const RULE_PLACEHOLDER_COPY: &str = "craft.placeholder_copy";

/// Calibrated thresholds for deterministic craft checks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CraftConfig {
    pub max_file_lines: usize,
    pub max_function_lines: usize,
    pub max_todo_stubs: usize,
    pub min_duplicate_block_lines: usize,
}

impl Default for CraftConfig {
    fn default() -> Self {
        Self {
            max_file_lines: 1200,
            max_function_lines: 150,
            max_todo_stubs: 0,
            min_duplicate_block_lines: 12,
        }
    }
}

/// Strictly advisory-first severity levels; craft checks never block completion.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CraftSeverity {
    Info,
    Advisory,
}

impl CraftSeverity {
    /// Stable lowercase spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Advisory => "advisory",
        }
    }
}

impl std::fmt::Display for CraftSeverity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One deterministic craft finding emitted for a scanned workspace file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CraftFinding {
    pub rule_id: String,
    pub severity: CraftSeverity,
    pub path: String,
    pub line: Option<usize>,
    pub summary: String,
    pub suggestion: String,
}

/// Deterministic, strictly advisory-only craft evaluation report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CraftReport {
    pub findings: Vec<CraftFinding>,
    pub files_scanned: usize,
    pub advisory_only: bool,
}

impl CraftReport {
    /// Whether no advisory findings were emitted.
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
    }

    /// Compact, deterministic one-line summary for logs and UI banners.
    pub fn compact_summary(&self) -> String {
        if self.findings.is_empty() {
            return format!(
                "craft: 0 findings across {} file(s) (advisory-only)",
                self.files_scanned
            );
        }
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for finding in &self.findings {
            *counts.entry(finding.rule_id.as_str()).or_insert(0) += 1;
        }
        let breakdown: Vec<String> = counts
            .into_iter()
            .map(|(rule, count)| format!("{rule}={count}"))
            .collect();
        format!(
            "craft: {} finding(s) across {} file(s) (advisory-only) [{}]",
            self.findings.len(),
            self.files_scanned,
            breakdown.join(", ")
        )
    }

    /// Summarize only advisory findings. Detectors provide static messages or
    /// counts, never excerpts. Scrub before applying any output limit.
    pub fn model_feedback(&self) -> Option<String> {
        let advisories = self
            .findings
            .iter()
            .filter(|f| f.severity == CraftSeverity::Advisory);
        let mut remaining = advisories.clone().count();
        if remaining == 0 {
            return None;
        }
        let mut out =
            String::from("Craft advisories: resolve relevant findings cleanly before finishing.");
        for finding in advisories.take(6) {
            let path = advisory_path(&finding.path).unwrap_or_else(|| "[file]".into());
            let line = finding.line.map(|n| format!(":{n}")).unwrap_or_default();
            let entry = crate::storage::redaction::redact_text_serving(&format!(
                "\n- {path}{line} [{}]: {} — {}",
                finding.rule_id, finding.summary, finding.suggestion
            ));
            // Reserve room for the omission count. Never split a finding.
            if out.chars().count() + entry.chars().count() > 1140 {
                break;
            }
            out.push_str(&entry);
            remaining -= 1;
        }
        if remaining > 0 {
            out.push_str(&format!("\n... and {remaining} more advisory finding(s)."));
        }
        Some(out)
    }
}

/// Keep uncontrolled markup, escape sequences and secret-bearing paths out of hints.
pub(crate) fn advisory_path(path: &str) -> Option<String> {
    if path.len() > 160
        || !path
            .chars()
            .all(|c| c.is_alphanumeric() || "./\\_- ".contains(c))
        || crate::storage::redaction::contains_secret_pattern(path)
    {
        return None;
    }
    canonicalize_relative_path(path)
}

/// Analyze only bounded, published text. Never reopen the workspace file.
pub(crate) fn publication_feedback(path: &str, content: &str) -> Option<String> {
    if content.len() > 128 * 1024
        || content.contains('\0')
        || content.lines().take(4097).count() > 4096
    {
        return None;
    }
    let path = advisory_path(path)?;
    if is_test_only_path(&path) || classify_file_kind(&path) == FileKind::OtherText {
        return None;
    }
    let mut report = CraftReport {
        findings: Vec::new(),
        files_scanned: 1,
        advisory_only: true,
    };
    evaluate_file_content(
        &path,
        content,
        &CraftConfig::default(),
        &mut report.findings,
    );
    report.model_feedback()
}

/// Evaluate deterministic advisory craft checks for a set of workspace-relative
/// paths.
///
/// Missing, escaping, binary, non-UTF8, and test-only files are skipped
/// cleanly. Findings are sorted deterministically and `advisory_only` is always
/// `true`.
pub fn evaluate_craft_for_paths<I, S>(
    workspace_root: impl AsRef<Path>,
    rel_paths: I,
    config: &CraftConfig,
) -> CraftReport
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let root = workspace_root.as_ref();
    let canonical_paths: BTreeSet<String> = rel_paths
        .into_iter()
        .filter_map(|raw| canonicalize_relative_path(raw.as_ref()))
        .collect();

    let mut findings = Vec::new();
    let mut files_scanned = 0usize;

    for rel_path in canonical_paths {
        if is_test_only_path(&rel_path) {
            continue;
        }
        let full_path = root.join(&rel_path);
        let Ok(metadata) = fs::metadata(&full_path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&full_path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(content) = std::str::from_utf8(&bytes) else {
            continue;
        };

        files_scanned += 1;
        evaluate_file_content(&rel_path, content, config, &mut findings);
    }

    findings.sort_by(|a, b| {
        (
            a.path.as_str(),
            a.line.unwrap_or(0),
            a.rule_id.as_str(),
            a.severity,
            a.summary.as_str(),
        )
            .cmp(&(
                b.path.as_str(),
                b.line.unwrap_or(0),
                b.rule_id.as_str(),
                b.severity,
                b.summary.as_str(),
            ))
    });
    findings.dedup();

    CraftReport {
        findings,
        files_scanned,
        advisory_only: true,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FileKind {
    Rust,
    Python,
    JsTs,
    OtherCode,
    MarkdownOrUi,
    OtherText,
}

fn classify_file_kind(path: &str) -> FileKind {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("rs") => FileKind::Rust,
        Some("py") => FileKind::Python,
        Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs") => FileKind::JsTs,
        Some("go" | "java" | "c" | "cc" | "cpp" | "h" | "hpp" | "cs" | "rb" | "swift" | "kt") => {
            FileKind::OtherCode
        }
        Some("md" | "mdx" | "html" | "htm" | "vue" | "svelte" | "txt") => FileKind::MarkdownOrUi,
        _ => FileKind::OtherText,
    }
}

fn is_code_file(kind: FileKind) -> bool {
    matches!(
        kind,
        FileKind::Rust | FileKind::Python | FileKind::JsTs | FileKind::OtherCode
    )
}

fn is_test_only_path(canon: &str) -> bool {
    for segment in canon.split('/') {
        if matches!(
            segment,
            "tests" | "test" | "__tests__" | "fixtures" | "testdata"
        ) {
            return true;
        }
    }
    let file_name = canon.rsplit('/').next().unwrap_or(canon);
    let lower = file_name.to_ascii_lowercase();
    lower == "tests.rs"
        || lower.ends_with("_test.rs")
        || lower.ends_with("_test.py")
        || lower.ends_with("_test.go")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".test.tsx")
        || lower.ends_with(".test.js")
        || lower.ends_with(".test.jsx")
        || lower.ends_with(".spec.ts")
        || lower.ends_with(".spec.tsx")
        || lower.ends_with(".spec.js")
        || lower.ends_with(".spec.jsx")
        || (lower.starts_with("test_") && lower.ends_with(".py"))
        || (lower.starts_with("tests_") && lower.ends_with(".rs"))
}

fn evaluate_file_content(
    path: &str,
    content: &str,
    config: &CraftConfig,
    findings: &mut Vec<CraftFinding>,
) {
    let kind = classify_file_kind(path);
    let lines: Vec<&str> = content.lines().collect();

    if is_code_file(kind) {
        detect_bloated_file(path, lines.len(), config, findings);
    }

    let in_rust_test = if kind == FileKind::Rust {
        compute_rust_cfg_test_mask(&lines)
    } else {
        vec![false; lines.len()]
    };

    detect_placeholder_stubs(path, kind, &lines, &in_rust_test, config, findings);
    detect_ai_slop_narration(path, kind, &lines, &in_rust_test, findings);
    detect_ux_jargon_wall(path, kind, &lines, &in_rust_test, findings);
    detect_lint_suppression(path, kind, &lines, &in_rust_test, findings);
    detect_placeholder_copy(path, kind, &lines, &in_rust_test, findings);

    if is_code_file(kind) {
        detect_vacuous_wrappers(path, kind, &lines, &in_rust_test, findings);
    }
}

fn detect_bloated_file(
    path: &str,
    line_count: usize,
    config: &CraftConfig,
    findings: &mut Vec<CraftFinding>,
) {
    if line_count > config.max_file_lines {
        findings.push(CraftFinding {
            rule_id: RULE_BLOATED_FILE.to_owned(),
            severity: CraftSeverity::Advisory,
            path: path.to_owned(),
            line: None,
            summary: format!(
                "Source file has {line_count} lines, exceeding the advisory limit of {} lines.",
                config.max_file_lines
            ),
            suggestion: "Split cohesive responsibilities into smaller, focused modules.".to_owned(),
        });
    }
}

fn detect_placeholder_stubs(
    path: &str,
    kind: FileKind,
    lines: &[&str],
    in_rust_test: &[bool],
    config: &CraftConfig,
    findings: &mut Vec<CraftFinding>,
) {
    if !is_code_file(kind) {
        return;
    }

    let mut stub_findings = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if in_rust_test[idx] {
            continue;
        }
        let line_no = idx + 1;
        let (code_part, comment_part) = split_code_and_line_comment(line, kind);
        let code_no_strings = strip_quoted_strings(code_part);

        let mut matched_reason: Option<&'static str> = None;

        if kind == FileKind::Rust {
            if contains_macro_invocation(&code_no_strings, "todo") {
                matched_reason = Some("Contains unimplemented `todo!()` macro in production code.");
            } else if contains_macro_invocation(&code_no_strings, "unimplemented") {
                matched_reason = Some("Contains `unimplemented!()` macro in production code.");
            }
        } else if kind == FileKind::Python {
            let trimmed_code = code_no_strings.trim();
            if trimmed_code == "pass" {
                if let Some(comment) = comment_part {
                    let lower = comment.to_ascii_lowercase();
                    if lower.contains("placeholder")
                        || lower.contains("todo")
                        || lower.contains("implement")
                        || lower.contains("stub")
                    {
                        matched_reason =
                            Some("Contains `pass` placeholder stub in production code.");
                    }
                }
            }
        } else if kind == FileKind::JsTs {
            let lower_raw = code_part.to_ascii_lowercase();
            if lower_raw.contains("throw new error") && lower_raw.contains("not implemented") {
                matched_reason =
                    Some("Throws a `not implemented` placeholder Error in production code.");
            }
        }

        if matched_reason.is_none() {
            if let Some(comment) = comment_part {
                if is_placeholder_comment(comment) {
                    matched_reason = Some("Contains a placeholder implementation TODO comment.");
                }
            }
        }

        if let Some(summary) = matched_reason {
            stub_findings.push(CraftFinding {
                rule_id: RULE_PLACEHOLDER_STUB.to_owned(),
                severity: CraftSeverity::Advisory,
                path: path.to_owned(),
                line: Some(line_no),
                summary: summary.to_owned(),
                suggestion:
                    "Implement the missing behavior or remove dead placeholder scaffolding."
                        .to_owned(),
            });
        }
    }

    if stub_findings.len() > config.max_todo_stubs {
        findings.extend(stub_findings);
    }
}

fn is_placeholder_comment(comment: &str) -> bool {
    let trimmed = comment.trim().to_ascii_lowercase();
    let Some(rest) = trimmed
        .strip_prefix("todo:")
        .or_else(|| trimmed.strip_prefix("todo "))
        .or_else(|| trimmed.strip_prefix("fixme:"))
    else {
        return false;
    };
    let rest = rest.trim();
    rest.starts_with("implement")
        || rest.starts_with("placeholder")
        || rest.starts_with("stub")
        || rest.starts_with("fill in")
        || rest.starts_with("replace me")
}

fn detect_ai_slop_narration(
    path: &str,
    kind: FileKind,
    lines: &[&str],
    in_rust_test: &[bool],
    findings: &mut Vec<CraftFinding>,
) {
    const SLOP_PHRASES: &[&str] = &[
        concat!("here is the ", "updated"),
        concat!("here's the ", "updated"),
        concat!("as an ", "ai"),
        concat!("rest of the code ", "remains unchanged"),
        concat!("rest of the file ", "remains unchanged"),
        concat!("... ", "existing code"),
        concat!("... rest of ", "implementation"),
        concat!("certainly! ", "here"),
        concat!("i have updated ", "the "),
        concat!("i've updated ", "the "),
    ];

    let mut in_fence = false;
    for (idx, line) in lines.iter().enumerate() {
        if in_rust_test[idx] {
            continue;
        }
        let trimmed = line.trim();
        if kind == FileKind::MarkdownOrUi && trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }

        let target_text = if is_code_file(kind) {
            let (_, comment) = split_code_and_line_comment(line, kind);
            let block_comment = extract_block_comment_fragment(trimmed);
            match (comment, block_comment) {
                (Some(c), _) => c,
                (None, Some(b)) => b,
                (None, None) => continue,
            }
        } else {
            trimmed
        };

        let lower = target_text.to_ascii_lowercase();
        if SLOP_PHRASES.iter().any(|phrase| lower.contains(phrase)) {
            findings.push(CraftFinding {
                rule_id: RULE_AI_SLOP_NARRATION.to_owned(),
                severity: CraftSeverity::Advisory,
                path: path.to_owned(),
                line: Some(idx + 1),
                summary: "Contains meta AI narration or elision comment slop.".to_owned(),
                suggestion:
                    "Remove conversational AI narration and keep only concise technical comments."
                        .to_owned(),
            });
        }
    }
}

fn detect_ux_jargon_wall(
    path: &str,
    kind: FileKind,
    lines: &[&str],
    in_rust_test: &[bool],
    findings: &mut Vec<CraftFinding>,
) {
    const CASE_INSENSITIVE_NEEDLES: &[&str] = &[
        concat!("lorem ", "ipsum"),
        concat!("todo", "_ui"),
        concat!("thread 'main' ", "panicked at"),
        concat!("traceback (most recent ", "call last):"),
        concat!("at object.", "<anonymous> ("),
    ];
    const CASE_SENSITIVE_NEEDLES: &[&str] = &[
        concat!("RUST_", "BACKTRACE="),
        concat!("NullPointer", "Exception"),
    ];

    let mut in_fence = false;
    for (idx, line) in lines.iter().enumerate() {
        if in_rust_test[idx] {
            continue;
        }
        let trimmed = line.trim();
        if kind == FileKind::MarkdownOrUi && trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }

        let segments: Vec<String> = if is_code_file(kind) {
            let (code_part, _) = split_code_and_line_comment(line, kind);
            extract_string_literals(code_part)
        } else {
            vec![line.to_string()]
        };

        let mut hit: Option<&'static str> = None;
        for seg in &segments {
            let lower = seg.to_ascii_lowercase();
            if CASE_INSENSITIVE_NEEDLES.iter().any(|n| lower.contains(n))
                || CASE_SENSITIVE_NEEDLES.iter().any(|n| seg.contains(n))
            {
                hit =
                    Some("User-facing text contains placeholder copy or raw internal debug trace.");
                break;
            }
            if contains_standalone_uppercase_word(seg, concat!("T", "BD")) {
                hit = Some("User-facing text contains unfinished placeholder marker.");
                break;
            }
        }

        if let Some(summary) = hit {
            findings.push(CraftFinding {
                rule_id: RULE_UX_JARGON_WALL.to_owned(),
                severity: CraftSeverity::Advisory,
                path: path.to_owned(),
                line: Some(idx + 1),
                summary: summary.to_owned(),
                suggestion:
                    "Replace placeholder copy or internal debug traces with clear user-facing copy."
                        .to_owned(),
            });
        }
    }
}

fn detect_vacuous_wrappers(
    path: &str,
    kind: FileKind,
    lines: &[&str],
    in_rust_test: &[bool],
    findings: &mut Vec<CraftFinding>,
) {
    match kind {
        FileKind::Rust => detect_rust_vacuous_wrappers(path, lines, in_rust_test, findings),
        FileKind::Python => detect_python_vacuous_wrappers(path, lines, findings),
        FileKind::JsTs => detect_js_vacuous_wrappers(path, lines, findings),
        _ => {}
    }
}

fn detect_rust_vacuous_wrappers(
    path: &str,
    lines: &[&str],
    in_rust_test: &[bool],
    findings: &mut Vec<CraftFinding>,
) {
    let mut i = 0;
    while i < lines.len() {
        if in_rust_test[i] {
            i += 1;
            continue;
        }
        let (code, _) = split_code_and_line_comment(lines[i], FileKind::Rust);
        let trimmed = code.trim();

        // 1. Empty inline module boilerplate: `mod foo {}` or `pub mod foo { }`
        if is_empty_rust_mod(trimmed) {
            findings.push(CraftFinding {
                rule_id: RULE_VACUOUS_WRAPPER.to_owned(),
                severity: CraftSeverity::Info,
                path: path.to_owned(),
                line: Some(i + 1),
                summary: "Contains empty inline module boilerplate with no items.".to_owned(),
                suggestion: "Remove dead empty modules or populate them with real logic."
                    .to_owned(),
            });
            i += 1;
            continue;
        }

        // 2. Single-line or short multi-line free function that only forwards
        //    its exact parameter list verbatim to another free function.
        if let Some((fn_name, params, body_expr)) =
            parse_rust_simple_free_fn(lines, i, in_rust_test)
        {
            if is_verbatim_passthrough_call(&fn_name, &params, &body_expr) {
                findings.push(CraftFinding {
                    rule_id: RULE_VACUOUS_WRAPPER.to_owned(),
                    severity: CraftSeverity::Info,
                    path: path.to_owned(),
                    line: Some(i + 1),
                    summary: format!(
                        "Function `{fn_name}` is a trivial pass-through wrapper with no added logic."
                    ),
                    suggestion:
                        "Call the underlying function directly or add meaningful domain logic."
                            .to_owned(),
                });
            }
        }

        i += 1;
    }
}

fn is_empty_rust_mod(trimmed: &str) -> bool {
    let rest = trimmed
        .strip_prefix("pub ")
        .or_else(|| trimmed.strip_prefix("pub(crate) "))
        .unwrap_or(trimmed);
    let Some(after_mod) = rest.strip_prefix("mod ") else {
        return false;
    };
    let Some((name_part, brace_part)) = after_mod.split_once('{') else {
        return false;
    };
    let name = name_part.trim();
    if !is_ident(name) {
        return false;
    }
    brace_part.trim() == "}"
}

fn parse_rust_simple_free_fn(
    lines: &[&str],
    start: usize,
    in_rust_test: &[bool],
) -> Option<(String, Vec<String>, String)> {
    let (first_code, _) = split_code_and_line_comment(lines[start], FileKind::Rust);
    let first_trimmed = first_code.trim();
    // Only consider top-level / unindented free functions (avoids impl methods).
    if lines[start].starts_with(' ') || lines[start].starts_with('\t') {
        return None;
    }
    let rest = first_trimmed
        .strip_prefix("pub(crate) ")
        .or_else(|| first_trimmed.strip_prefix("pub(super) "))
        .or_else(|| first_trimmed.strip_prefix("pub "))
        .unwrap_or(first_trimmed);
    let after_fn = rest.strip_prefix("fn ")?;
    let open_paren = after_fn.find('(')?;
    let fn_name = after_fn[..open_paren].trim();
    if !is_ident(fn_name) {
        return None;
    }

    // Collect up to 4 lines to capture short function signature + single-line body.
    let mut joined = String::new();
    let end = (start + 4).min(lines.len());
    let mut found_close = false;
    for idx in start..end {
        if in_rust_test[idx] {
            return None;
        }
        let (code, _) = split_code_and_line_comment(lines[idx], FileKind::Rust);
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(code.trim());
        if joined.contains('{') && joined.contains('}') {
            found_close = true;
            break;
        }
    }
    if !found_close {
        return None;
    }

    let p_start = joined.find('(')?;
    let p_end = joined[p_start + 1..].find(')')? + p_start + 1;
    let params_str = joined[p_start + 1..p_end].trim();
    if params_str.is_empty() || params_str.contains("self") {
        return None;
    }

    let mut params = Vec::new();
    for raw_param in params_str.split(',') {
        let param = raw_param.trim();
        if param.is_empty() {
            continue;
        }
        let (name_part, _) = param.split_once(':')?;
        let name = name_part.trim().trim_start_matches("mut ").trim();
        if !is_ident(name) {
            return None;
        }
        params.push(name.to_owned());
    }
    if params.is_empty() {
        return None;
    }

    let open_brace = joined[p_end..].find('{')? + p_end;
    let close_brace = joined[open_brace + 1..].find('}')? + open_brace + 1;
    let body = joined[open_brace + 1..close_brace].trim();
    if body.is_empty() || body.contains(';') && !body.starts_with("return ") {
        return None;
    }
    let expr = body
        .strip_prefix("return ")
        .unwrap_or(body)
        .trim()
        .trim_end_matches(';')
        .trim();
    if expr.contains(';') || expr.contains('{') || expr.contains('}') {
        return None;
    }
    Some((fn_name.to_owned(), params, expr.to_owned()))
}

fn detect_python_vacuous_wrappers(path: &str, lines: &[&str], findings: &mut Vec<CraftFinding>) {
    for idx in 0..lines.len() {
        if lines[idx].starts_with(' ') || lines[idx].starts_with('\t') {
            continue;
        }
        let (code, _) = split_code_and_line_comment(lines[idx], FileKind::Python);
        let trimmed = code.trim();
        let Some(after_def) = trimmed.strip_prefix("def ") else {
            continue;
        };
        let Some(open_p) = after_def.find('(') else {
            continue;
        };
        let Some(close_p) = after_def[open_p + 1..].find(')').map(|p| p + open_p + 1) else {
            continue;
        };
        let fn_name = after_def[..open_p].trim();
        if !is_ident(fn_name) {
            continue;
        }
        let params_raw = after_def[open_p + 1..close_p].trim();
        if params_raw.is_empty() {
            continue;
        }
        let params: Option<Vec<String>> = params_raw
            .split(',')
            .map(|p| {
                let name = p.split(':').next()?.split('=').next()?.trim();
                (is_ident(name) && name != "self" && name != "cls").then(|| name.to_owned())
            })
            .collect();
        let Some(params) = params else {
            continue;
        };
        if idx + 1 >= lines.len() {
            continue;
        }
        // Ensure body has only one indented statement.
        if idx + 2 < lines.len() {
            let next_after = lines[idx + 2];
            if !next_after.trim().is_empty()
                && (next_after.starts_with(' ') || next_after.starts_with('\t'))
            {
                continue;
            }
        }
        let (body_code, _) = split_code_and_line_comment(lines[idx + 1], FileKind::Python);
        let body = body_code.trim();
        let Some(expr) = body.strip_prefix("return ").map(str::trim) else {
            continue;
        };
        if is_verbatim_passthrough_call(fn_name, &params, expr) {
            findings.push(CraftFinding {
                rule_id: RULE_VACUOUS_WRAPPER.to_owned(),
                severity: CraftSeverity::Info,
                path: path.to_owned(),
                line: Some(idx + 1),
                summary: format!(
                    "Function `{fn_name}` is a trivial pass-through wrapper with no added logic."
                ),
                suggestion: "Call the underlying function directly or add meaningful domain logic."
                    .to_owned(),
            });
        }
    }
}

fn detect_js_vacuous_wrappers(path: &str, lines: &[&str], findings: &mut Vec<CraftFinding>) {
    for (idx, line) in lines.iter().enumerate() {
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let (code, _) = split_code_and_line_comment(line, FileKind::JsTs);
        let trimmed = code.trim();
        let rest = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        let Some(after_fn) = rest.strip_prefix("function ") else {
            continue;
        };
        let Some(open_p) = after_fn.find('(') else {
            continue;
        };
        let Some(close_p) = after_fn[open_p + 1..].find(')').map(|p| p + open_p + 1) else {
            continue;
        };
        let fn_name = after_fn[..open_p].trim();
        if !is_ident(fn_name) {
            continue;
        }
        let params_raw = after_fn[open_p + 1..close_p].trim();
        if params_raw.is_empty() {
            continue;
        }
        let params: Option<Vec<String>> = params_raw
            .split(',')
            .map(|p| {
                let name = p.split(':').next()?.split('=').next()?.trim();
                is_ident(name).then(|| name.to_owned())
            })
            .collect();
        let Some(params) = params else {
            continue;
        };
        let after_params = &after_fn[close_p + 1..];
        let Some(open_b) = after_params.find('{') else {
            continue;
        };
        let Some(close_b) = after_params[open_b + 1..].find('}') else {
            continue;
        };
        let body = after_params[open_b + 1..open_b + 1 + close_b].trim();
        let Some(expr) = body
            .strip_prefix("return ")
            .map(|s| s.trim().trim_end_matches(';').trim())
        else {
            continue;
        };
        if is_verbatim_passthrough_call(fn_name, &params, expr) {
            findings.push(CraftFinding {
                rule_id: RULE_VACUOUS_WRAPPER.to_owned(),
                severity: CraftSeverity::Info,
                path: path.to_owned(),
                line: Some(idx + 1),
                summary: format!(
                    "Function `{fn_name}` is a trivial pass-through wrapper with no added logic."
                ),
                suggestion: "Call the underlying function directly or add meaningful domain logic."
                    .to_owned(),
            });
        }
    }
}

fn is_verbatim_passthrough_call(fn_name: &str, params: &[String], expr: &str) -> bool {
    let Some(open_p) = expr.find('(') else {
        return false;
    };
    if !expr.ends_with(')') {
        return false;
    }
    let callee = expr[..open_p].trim();
    // Only match plain free-function calls (not `Self::...`, `obj.method(...)`, or recursive self-calls).
    if !is_ident(callee) || callee == fn_name {
        return false;
    }
    let args_str = expr[open_p + 1..expr.len() - 1].trim();
    let args: Vec<&str> = args_str.split(',').map(str::trim).collect();
    args.len() == params.len()
        && args
            .iter()
            .zip(params.iter())
            .all(|(arg, param)| *arg == param.as_str())
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn compute_rust_cfg_test_mask(lines: &[&str]) -> Vec<bool> {
    let mut mask = vec![false; lines.len()];
    let mut brace_depth: usize = 0;
    let mut pending_cfg_test = false;
    let mut test_block_base_depth: Option<usize> = None;

    for (idx, line) in lines.iter().enumerate() {
        let (code_part, _) = split_code_and_line_comment(line, FileKind::Rust);
        let stripped = strip_quoted_strings(code_part);
        let trimmed = stripped.trim();

        if test_block_base_depth.is_none()
            && (trimmed.starts_with("#[cfg(test)]")
                || trimmed.starts_with("#[cfg(all(test,")
                || trimmed.starts_with("#[cfg(any(test,"))
        {
            pending_cfg_test = true;
            mask[idx] = true;
        }

        if pending_cfg_test || test_block_base_depth.is_some() {
            mask[idx] = true;
        }

        for ch in stripped.chars() {
            match ch {
                '{' => {
                    if pending_cfg_test && test_block_base_depth.is_none() {
                        test_block_base_depth = Some(brace_depth);
                        pending_cfg_test = false;
                        mask[idx] = true;
                    }
                    brace_depth = brace_depth.saturating_add(1);
                }
                '}' => {
                    brace_depth = brace_depth.saturating_sub(1);
                    if let Some(base) = test_block_base_depth {
                        if brace_depth <= base {
                            test_block_base_depth = None;
                        }
                    }
                }
                ';' if pending_cfg_test && test_block_base_depth.is_none() => {
                    pending_cfg_test = false;
                }
                _ => {}
            }
        }
    }

    mask
}

fn split_code_and_line_comment(line: &str, kind: FileKind) -> (&str, Option<&str>) {
    let bytes = line.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escape = false;

    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if escape {
            escape = false;
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\\' {
                escape = true;
            } else if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_double = true;
            i += 1;
            continue;
        }
        if b == b'\'' && kind != FileKind::Rust {
            in_single = true;
            i += 1;
            continue;
        }
        if kind == FileKind::Python && b == b'#' {
            return (&line[..i], Some(&line[i + 1..]));
        }
        if kind != FileKind::Python && b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return (&line[..i], Some(&line[i + 2..]));
        }
        i += 1;
    }
    (line, None)
}

fn extract_block_comment_fragment(trimmed: &str) -> Option<&str> {
    if let Some(rest) = trimmed.strip_prefix("/*") {
        return Some(rest.trim_end_matches("*/").trim());
    }
    if let Some(rest) = trimmed.strip_prefix('*') {
        if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('/') {
            return Some(rest.trim_end_matches("*/").trim());
        }
    }
    None
}

fn strip_quoted_strings(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut in_double = false;
    let mut escape = false;

    for ch in code.chars() {
        if in_double {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if ch == '"' {
            in_double = true;
            out.push(' ');
            continue;
        }
        out.push(ch);
    }
    out
}

fn extract_string_literals(code: &str) -> Vec<String> {
    let mut literals = Vec::new();
    let mut current = String::new();
    let mut in_double = false;
    let mut escape = false;

    for ch in code.chars() {
        if in_double {
            if escape {
                current.push(ch);
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_double = false;
                literals.push(std::mem::take(&mut current));
            } else {
                current.push(ch);
            }
        } else if ch == '"' {
            in_double = true;
        }
    }
    literals
}

fn contains_macro_invocation(code: &str, macro_name: &str) -> bool {
    let needle = format!("{macro_name}!(");
    let mut start = 0;
    while let Some(pos) = code[start..].find(&needle) {
        let abs = start + pos;
        let boundary_ok = abs == 0
            || !code[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if boundary_ok {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

fn contains_standalone_uppercase_word(haystack: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(word) {
        let abs = start + pos;
        let before_ok = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let after_idx = abs + word.len();
        let after_ok = after_idx == haystack.len()
            || !haystack[after_idx..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if before_ok && after_ok {
            return true;
        }
        start = after_idx;
    }
    false
}

#[cfg(test)]
mod tests;
