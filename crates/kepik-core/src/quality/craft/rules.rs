//! File-level checks for blanket lint suppression and placeholder copy.
use super::{CraftFinding, CraftSeverity, FileKind, RULE_LINT_SUPPRESSION, RULE_PLACEHOLDER_COPY};

pub(super) fn detect_lint_suppression(
    path: &str,
    kind: FileKind,
    lines: &[&str],
    in_rust_test: &[bool],
    findings: &mut Vec<CraftFinding>,
) {
    for (idx, line) in lines.iter().enumerate() {
        if in_rust_test[idx] {
            continue;
        }
        let trimmed = line.trim();
        let suppressed = match kind {
            FileKind::Rust => {
                let Some(args) = trimmed
                    .strip_prefix("#[allow(")
                    .or_else(|| trimmed.strip_prefix("#![allow("))
                    .and_then(|s| s.strip_suffix(")]"))
                else {
                    continue;
                };
                args.split(',')
                    .any(|arg| matches!(arg.trim(), "warnings" | "clippy::all"))
                    && !args.contains("reason")
            }
            FileKind::JsTs => {
                trimmed
                    .strip_prefix("//")
                    .is_some_and(|s| s.trim() == "@ts-ignore")
                    || trimmed
                        .strip_prefix("/*")
                        .and_then(|s| s.strip_suffix("*/"))
                        .is_some_and(|s| s.trim() == "eslint-disable")
            }
            _ => return,
        };
        if suppressed {
            findings.push(CraftFinding {
                rule_id: RULE_LINT_SUPPRESSION.to_owned(),
                severity: CraftSeverity::Advisory,
                path: path.to_owned(),
                line: Some(idx + 1),
                summary: "Blanket lint suppression without justification.".into(),
                suggestion: "Fix the warning or justify a narrowly scoped exception.".into(),
            });
        }
    }
}

pub(super) fn detect_placeholder_copy(
    path: &str,
    kind: FileKind,
    lines: &[&str],
    in_rust_test: &[bool],
    findings: &mut Vec<CraftFinding>,
) {
    let mut in_fence = false;
    for (idx, line) in lines.iter().enumerate() {
        if in_rust_test[idx] {
            continue;
        }
        if kind == FileKind::MarkdownOrUi && line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains(concat!("lorem ", "ipsum"))
            || lower.contains(concat!("as an ai ", "language model"))
            || line.contains(concat!("[INSERT", " "))
        {
            findings.push(CraftFinding {
                rule_id: RULE_PLACEHOLDER_COPY.to_owned(),
                severity: CraftSeverity::Advisory,
                path: path.to_owned(),
                line: Some(idx + 1),
                summary: "Unreplaced template or AI placeholder copy.".into(),
                suggestion: "Replace filler with accurate, specific content.".into(),
            });
        }
    }
}
