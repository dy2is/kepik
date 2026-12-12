use kepik_core::quality::craft::{
    evaluate_craft_for_paths, CraftConfig, CraftReport, CraftSeverity, RULE_AI_SLOP_NARRATION,
    RULE_BLOATED_FILE, RULE_PLACEHOLDER_STUB, RULE_UX_JARGON_WALL, RULE_VACUOUS_WRAPPER,
};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write_fixture(root: &Path, rel: &str, content: &[u8]) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create fixture parent dirs");
    }
    fs::write(&full, content).expect("write fixture file");
}

#[test]
fn detects_placeholder_stubs_outside_tests_only() {
    let dir = TempDir::new().unwrap();
    write_fixture(
        dir.path(),
        "src/prod.rs",
        br#"pub fn compute(x: i32) -> i32 {
    todo!()
}

pub fn fallback() -> i32 {
    unimplemented!("later")
}

// TODO: implement retry backoff
pub fn retry() {}

#[cfg(test)]
mod tests {
    #[test]
    fn allowed_inside_test_block() {
        let _f = || todo!();
    }
}
"#,
    );
    write_fixture(
        dir.path(),
        "scripts/helper.py",
        b"def run():\n    pass # placeholder\n",
    );
    write_fixture(
        dir.path(),
        "web/client.ts",
        b"export function fetchItem() {\n  throw new Error(\"not implemented\");\n}\n",
    );

    let report = evaluate_craft_for_paths(
        dir.path(),
        ["src/prod.rs", "scripts/helper.py", "web/client.ts"],
        &CraftConfig::default(),
    );

    assert!(report.advisory_only);
    assert_eq!(report.files_scanned, 3);
    let stub_findings: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.rule_id == RULE_PLACEHOLDER_STUB)
        .collect();
    assert_eq!(stub_findings.len(), 5, "findings: {stub_findings:?}");
    assert!(stub_findings
        .iter()
        .all(|f| f.severity == CraftSeverity::Advisory));
    // Ensure the `todo!()` inside #[cfg(test)] (line 16) was NOT flagged.
    assert!(!stub_findings
        .iter()
        .any(|f| f.path == "src/prod.rs" && f.line == Some(16)));
}

#[test]
fn detects_bloated_source_file_above_threshold() {
    let dir = TempDir::new().unwrap();
    let cfg = CraftConfig {
        max_file_lines: 25,
        ..CraftConfig::default()
    };

    let big = (0..30)
        .map(|i| format!("pub const V{i}: usize = {i};"))
        .collect::<Vec<_>>()
        .join("\n");
    let small = "pub const OK: usize = 1;\n";

    write_fixture(dir.path(), "src/big.rs", big.as_bytes());
    write_fixture(dir.path(), "src/small.rs", small.as_bytes());

    let report = evaluate_craft_for_paths(dir.path(), ["src/big.rs", "src/small.rs"], &cfg);
    assert!(report.advisory_only);
    assert_eq!(report.files_scanned, 2);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].rule_id, RULE_BLOATED_FILE);
    assert_eq!(report.findings[0].path, "src/big.rs");
    assert_eq!(report.findings[0].line, None);
}

#[test]
fn detects_vacuous_wrappers_and_empty_module_boilerplate() {
    let dir = TempDir::new().unwrap();
    write_fixture(
        dir.path(),
        "src/wrappers.rs",
        br#"pub mod empty_placeholder {}

pub fn add_numbers(a: i32, b: i32) -> i32 {
    a + b
}

pub fn wrap_add(a: i32, b: i32) -> i32 {
    add_numbers(a, b)
}

pub fn add_with_default(a: i32) -> i32 {
    add_numbers(a, 1)
}
"#,
    );
    write_fixture(
        dir.path(),
        "scripts/wrap.py",
        b"def wrap_calc(a, b):\n    return calc(a, b)\n",
    );
    write_fixture(
        dir.path(),
        "web/wrap.js",
        b"export function wrapCalc(a, b) { return calc(a, b); }\n",
    );

    let report = evaluate_craft_for_paths(
        dir.path(),
        ["src/wrappers.rs", "scripts/wrap.py", "web/wrap.js"],
        &CraftConfig::default(),
    );

    assert!(report.advisory_only);
    let vacuous: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.rule_id == RULE_VACUOUS_WRAPPER)
        .collect();
    assert_eq!(vacuous.len(), 4, "vacuous findings: {vacuous:?}");
    assert!(vacuous.iter().all(|f| f.severity == CraftSeverity::Info));
    // `add_with_default` adds a default argument and must not be flagged.
    assert!(!vacuous
        .iter()
        .any(|f| f.summary.contains("add_with_default")));
}

#[test]
fn detects_ai_slop_narration_comments() {
    let dir = TempDir::new().unwrap();
    write_fixture(
        dir.path(),
        "src/slop.rs",
        br#"// Here is the updated implementation for the parser.
pub fn parse() -> bool {
    // ... existing code ...
    // Rest of the code remains unchanged
    true
}
// As an AI, I recommend verifying this manually.
"#,
    );

    let report = evaluate_craft_for_paths(dir.path(), ["src/slop.rs"], &CraftConfig::default());
    assert!(report.advisory_only);
    let narration: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.rule_id == RULE_AI_SLOP_NARRATION)
        .collect();
    assert_eq!(narration.len(), 4, "narration findings: {narration:?}");
}

#[test]
fn detects_ux_jargon_wall_in_ui_and_strings() {
    let dir = TempDir::new().unwrap();
    write_fixture(
        dir.path(),
        "docs/onboarding.md",
        b"# Welcome\n\nLorem ipsum dolor sit amet.\n\nPricing: TBD\n\nRUST_BACKTRACE=1\n",
    );
    write_fixture(
        dir.path(),
        "src/ui.rs",
        br#"pub fn banner() -> &'static str {
    "TODO_UI: replace this placeholder banner"
}
"#,
    );

    let report = evaluate_craft_for_paths(
        dir.path(),
        ["docs/onboarding.md", "src/ui.rs"],
        &CraftConfig::default(),
    );

    assert!(report.advisory_only);
    let ux: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.rule_id == RULE_UX_JARGON_WALL)
        .collect();
    assert_eq!(ux.len(), 4, "ux findings: {ux:?}");
}

#[test]
fn real_repo_calibration_has_zero_false_positives() {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/")
        .parent()
        .expect("workspace root");

    let real_modules = [
        "crates/kepik-core/src/quality/change_set.rs",
        "crates/kepik-core/src/quality/check_runner.rs",
        "crates/kepik-core/src/quality/craft.rs",
        "crates/kepik-core/src/quality/mod.rs",
        "crates/kepik-core/src/quality/verdict.rs",
    ];

    let report = evaluate_craft_for_paths(workspace_root, real_modules, &CraftConfig::default());

    assert!(report.advisory_only);
    assert_eq!(report.files_scanned, real_modules.len());
    assert!(
        report.findings.is_empty(),
        "expected 0 false positives on real Kepik production modules, got: {:#?}",
        report.findings
    );
}

#[test]
fn ordering_is_deterministic_and_invalid_inputs_are_skipped_cleanly() {
    let dir = TempDir::new().unwrap();
    write_fixture(dir.path(), "src/b.rs", b"pub fn b() { todo!() }\n");
    write_fixture(
        dir.path(),
        "src/a.rs",
        b"// Here is the updated code\npub fn a() {}\n",
    );
    write_fixture(dir.path(), "src/binary.bin", &[0u8, 159, 146, 150]);
    write_fixture(dir.path(), "src/invalid_utf8.rs", &[0xff, 0xfe, 0xfd]);
    write_fixture(dir.path(), "tests/ignored_test.rs", b"fn t() { todo!() }\n");
    write_fixture(dir.path(), "src/unit_test.rs", b"fn t() { todo!() }\n");

    let forward = evaluate_craft_for_paths(
        dir.path(),
        [
            "src/a.rs",
            "src/b.rs",
            "src/missing.rs",
            "../outside.rs",
            "src/binary.bin",
            "src/invalid_utf8.rs",
            "tests/ignored_test.rs",
            "src/unit_test.rs",
        ],
        &CraftConfig::default(),
    );
    let reversed = evaluate_craft_for_paths(
        dir.path(),
        [
            "src/unit_test.rs",
            "tests/ignored_test.rs",
            "src/invalid_utf8.rs",
            "src/binary.bin",
            "../outside.rs",
            "src/missing.rs",
            "src/b.rs",
            "src/a.rs",
        ],
        &CraftConfig::default(),
    );

    assert_eq!(forward, reversed);
    assert!(forward.advisory_only);
    assert_eq!(forward.files_scanned, 2);
    assert_eq!(forward.findings.len(), 2);
    assert_eq!(forward.findings[0].path, "src/a.rs");
    assert_eq!(forward.findings[1].path, "src/b.rs");

    let json = serde_json::to_string(&forward).expect("serialize CraftReport");
    let round_trip: CraftReport = serde_json::from_str(&json).expect("deserialize CraftReport");
    assert_eq!(forward, round_trip);
}
