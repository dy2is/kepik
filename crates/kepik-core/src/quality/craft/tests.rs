use super::*;

#[test]
fn default_config_values_are_calibrated() {
    let cfg = CraftConfig::default();
    assert_eq!(cfg.max_file_lines, 1200);
    assert_eq!(cfg.max_function_lines, 150);
    assert_eq!(cfg.max_todo_stubs, 0);
    assert_eq!(cfg.min_duplicate_block_lines, 12);
}

#[test]
fn craft_severity_serializes_as_snake_case() {
    assert_eq!(CraftSeverity::Info.as_str(), "info");
    assert_eq!(CraftSeverity::Advisory.as_str(), "advisory");
    assert_eq!(
        serde_json::to_string(&CraftSeverity::Advisory).unwrap(),
        "\"advisory\""
    );
}

#[test]
fn compact_summary_formats_clean_and_dirty_reports() {
    let clean = CraftReport {
        findings: Vec::new(),
        files_scanned: 3,
        advisory_only: true,
    };
    assert!(clean.is_clean());
    assert_eq!(
        clean.compact_summary(),
        "craft: 0 findings across 3 file(s) (advisory-only)"
    );

    let dirty = CraftReport {
        findings: vec![CraftFinding {
            rule_id: RULE_PLACEHOLDER_STUB.to_owned(),
            severity: CraftSeverity::Advisory,
            path: "src/lib.rs".to_owned(),
            line: Some(10),
            summary: "stub".to_owned(),
            suggestion: "fix".to_owned(),
        }],
        files_scanned: 1,
        advisory_only: true,
    };
    assert!(!dirty.is_clean());
    assert_eq!(
        dirty.compact_summary(),
        "craft: 1 finding(s) across 1 file(s) (advisory-only) [craft.placeholder_stub=1]"
    );
}

#[test]
fn lint_suppression_flags_blanket_allows_and_skips_narrow_or_test_code() {
    let mut findings = Vec::new();
    let rust_src = "\
#![allow(dead_code)]
#[allow(clippy::too_many_arguments)]
#![allow(warnings)]
#[allow(warnings)]
#[allow(clippy::all)]
pub fn ok() {
    let literal = \"#[allow(warnings)]\";
}
#[cfg(test)]
mod tests {
    #[allow(warnings)]
    fn test_helper() {}
}
";
    evaluate_file_content(
        "src/lib.rs",
        rust_src,
        &CraftConfig::default(),
        &mut findings,
    );
    let rust_suppressions: Vec<_> = findings
        .iter()
        .filter(|f| f.rule_id == RULE_LINT_SUPPRESSION)
        .collect();
    assert_eq!(rust_suppressions.len(), 3, "got: {rust_suppressions:?}");
    assert_eq!(rust_suppressions[0].line, Some(3));
    assert_eq!(rust_suppressions[1].line, Some(4));
    assert_eq!(rust_suppressions[2].line, Some(5));

    let mut js_findings = Vec::new();
    let ts_src = "\
/* eslint-disable */
/* eslint-disable no-console */
// @ts-ignore
// @ts-ignore: external vendor type lacks field
export const msg = '/* eslint-disable */';
";
    evaluate_file_content(
        "src/app.ts",
        ts_src,
        &CraftConfig::default(),
        &mut js_findings,
    );
    let js_suppressions: Vec<_> = js_findings
        .iter()
        .filter(|f| f.rule_id == RULE_LINT_SUPPRESSION)
        .collect();
    assert_eq!(js_suppressions.len(), 2, "got: {js_suppressions:?}");
    assert_eq!(js_suppressions[0].line, Some(1));
    assert_eq!(js_suppressions[1].line, Some(3));
}

#[test]
fn placeholder_copy_flags_template_and_ai_filler_and_skips_fences_and_tests() {
    let mut findings = Vec::new();
    let md_src = "\
# Guide

Lorem ipsum dolor sit amet.
Token: [INSERT API KEY]

```md
Lorem ipsum inside code fence
[INSERT EXAMPLE]
```
";
    evaluate_file_content(
        "docs/guide.md",
        md_src,
        &CraftConfig::default(),
        &mut findings,
    );
    let copy_findings: Vec<_> = findings
        .iter()
        .filter(|f| f.rule_id == RULE_PLACEHOLDER_COPY)
        .collect();
    assert_eq!(copy_findings.len(), 2, "got: {copy_findings:?}");
    assert_eq!(copy_findings[0].line, Some(3));
    assert_eq!(copy_findings[1].line, Some(4));

    let mut rs_findings = Vec::new();
    let rs_src = "\
// As an AI language model, I cannot verify this.
pub fn banner() -> &'static str {
    \"[INSERT COMPANY NAME]\"
}
#[cfg(test)]
mod tests {
    const FILLER: &str = \"Lorem ipsum\";
}
";
    evaluate_file_content(
        "src/ui.rs",
        rs_src,
        &CraftConfig::default(),
        &mut rs_findings,
    );
    let rs_copy: Vec<_> = rs_findings
        .iter()
        .filter(|f| f.rule_id == RULE_PLACEHOLDER_COPY)
        .collect();
    assert_eq!(rs_copy.len(), 2, "got: {rs_copy:?}");
    assert_eq!(rs_copy[0].line, Some(1));
    assert_eq!(rs_copy[1].line, Some(3));
}

#[test]
fn publication_excludes_tests_large_files_and_unsafe_paths() {
    let source = "#[allow(warnings)]\n// As an AI language model, private example";
    for path in [
        "tests.rs",
        "tests/bad.rs",
        "../escape.rs",
        "/src.rs",
        "a\nb.rs",
        "sk-1234567890123456.rs",
        "AaBbCcDdEeFfGgHhIiJjKkLlMmNn123456.rs",
    ] {
        assert!(publication_feedback(path, source).is_none());
    }
    let under_test = format!("#[cfg(test)]\n#[allow(warnings)]\nmod tests {{\n{source}\n}}");
    assert!(publication_feedback("src/lib.rs", &under_test).is_none());
    assert!(
        publication_feedback("src/lib.rs", &format!("{source}{}", "\n".repeat(4097))).is_none()
    );
    assert!(
        publication_feedback("src/lib.rs", &format!("{source}{}", "x".repeat(131072))).is_none()
    );
    let text = publication_feedback("src/lib.rs", source).unwrap();
    assert!(text.contains("src/lib.rs:1 [craft.lint_suppression]"));
    assert!(!text.contains("private example"));
}

#[test]
fn model_feedback_filters_info_caps_at_six_and_1200_chars() {
    let info_only = CraftReport {
        findings: vec![CraftFinding {
            rule_id: RULE_VACUOUS_WRAPPER.to_owned(),
            severity: CraftSeverity::Info,
            path: "src/lib.rs".to_owned(),
            line: Some(1),
            summary: "info only".to_owned(),
            suggestion: "ignore".to_owned(),
        }],
        files_scanned: 1,
        advisory_only: true,
    };
    assert_eq!(info_only.model_feedback(), None);

    let mut many = Vec::new();
    many.push(CraftFinding {
        rule_id: RULE_VACUOUS_WRAPPER.to_owned(),
        severity: CraftSeverity::Info,
        path: "src/info.rs".to_owned(),
        line: Some(2),
        summary: "SECRET_RAW_TOKEN".to_owned(),
        suggestion: "skip".to_owned(),
    });
    for i in 1..=8 {
        many.push(CraftFinding {
            rule_id: RULE_LINT_SUPPRESSION.to_owned(),
            severity: CraftSeverity::Advisory,
            path: format!("src/mod_{i}.rs"),
            line: Some(i * 10),
            summary: format!("summary {i}: {}", "a".repeat(80)),
            suggestion: format!("suggestion {i}: {}", "b".repeat(80)),
        });
    }
    let report = CraftReport {
        findings: many,
        files_scanned: 9,
        advisory_only: true,
    };
    let feedback = report.model_feedback().expect("advisory feedback present");
    assert!(feedback.chars().count() <= 1200, "len={}", feedback.len());
    assert!(!feedback.contains("SECRET_RAW_TOKEN"));
    assert!(feedback.contains("src/mod_1.rs:10 [craft.lint_suppression]:"));
    assert!(feedback.contains("more advisory finding(s)"));
    let mut short = report;
    for finding in &mut short.findings {
        finding.summary = "[secret]private[/secret]".into();
        finding.suggestion = "fix".into();
    }
    let feedback = short.model_feedback().unwrap();
    assert_eq!(feedback.matches("[craft.lint_suppression]").count(), 6);
    assert!(!feedback.contains("private"));
}
