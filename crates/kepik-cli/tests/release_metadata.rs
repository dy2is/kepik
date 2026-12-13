//! M0-A propagation: the Rust workspace version is the single release authority.
//!
//! These tests run the shipped `kepik-cli` binary and compare every consumer
//! with the generated `kepik.version/1` manifest: `--version`, `doctor --json`,
//! the daemon `version` RPC (in its own crate) and the generated wire-contract
//! constants in `kepik-types`. They also pin the workspace inheritance that makes
//! `CARGO_PKG_VERSION` the single source, so breaking one crate's inheritance
//! fails here instead of shipping a split version.
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::tempdir;

const CRATES: [&str; 5] = [
    "kepik-types",
    "kepik-core",
    "kepik-daemon",
    "kepik-tui",
    "kepik-cli",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn cli(root: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args(arguments)
        .env("KEPIK_HOME", root)
        .env_remove("KEPIK_API_KEY")
        .output()
        .unwrap()
}

fn doctor(root: &Path) -> Value {
    let output = cli(root, &["doctor", "--json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn section_lines(text: &str, header: &str) -> Vec<String> {
    let mut inside = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed == header;
            continue;
        }
        if inside && !trimmed.is_empty() && !trimmed.starts_with('#') {
            lines.push(trimmed.to_string());
        }
    }
    lines
}

fn workspace_line<'a>(lines: &'a [String], key: &str) -> &'a str {
    let prefix = format!("{key} =");
    lines
        .iter()
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| panic!("[workspace.package] is missing {key}"))
}

#[test]
fn version_output_reports_the_generated_manifest_and_the_package_version() {
    let manifest = kepik_core::version_manifest();
    assert_eq!(manifest["schema"], "kepik.version/1");
    assert_eq!(
        manifest["version"].as_str().unwrap(),
        env!("CARGO_PKG_VERSION")
    );
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");
    let output = cli(&home, &["--version"]);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let expected = format!(
        "kepik {} (protocol {}, schema {})\n",
        manifest["version"].as_str().unwrap(),
        manifest["protocol"].as_str().unwrap(),
        manifest["schema_version"].as_u64().unwrap()
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    assert!(!home.exists());
}

#[test]
fn doctor_json_stays_backward_compatible_and_carries_the_manifest() {
    let manifest = kepik_core::version_manifest();
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");
    let report = doctor(&home);
    // Existing keys keep their meaning; consumers may rely on every one.
    assert_eq!(report["runtime"], "rust");
    assert_eq!(report["ok"], false);
    assert_eq!(report["state_mutated"], false);
    assert_eq!(report["python_required"], false);
    assert_eq!(report["native_live_authority"], false);
    assert_eq!(report["sessions_exists"], false);
    assert_eq!(
        report["kepik_home"].as_str().unwrap(),
        home.to_string_lossy()
    );
    assert_eq!(
        report["canonical_journal_contract"],
        manifest["storage_contract"]
    );
    assert_eq!(
        report["native_journal_role"],
        manifest["native_journal_role"]
    );
    // Version consumers now read the generated manifest.
    assert_eq!(report["rust_version"], manifest["version"]);
    assert_eq!(report["protocol"], manifest["protocol"]);
    assert_eq!(
        report["schema_version"].as_u64().unwrap(),
        manifest["schema_version"].as_u64().unwrap()
    );
    assert_eq!(report["version_manifest"], manifest);
    assert!(!home.exists());
}

#[test]
fn generated_contract_constants_match_the_manifest() {
    let manifest = kepik_core::version_manifest();
    assert_eq!(
        kepik_types::PROTOCOL,
        manifest["protocol"].as_str().unwrap()
    );
    assert_eq!(
        u64::from(kepik_types::SCHEMA_VERSION),
        manifest["schema_version"].as_u64().unwrap()
    );
    assert_eq!(
        u64::from(kepik_types::PROVIDER_ARTIFACT_SCHEMA_VERSION),
        manifest["provider_artifact_schema_version"]
            .as_u64()
            .unwrap()
    );
    assert_eq!(
        kepik_types::STORAGE_CONTRACT,
        manifest["storage_contract"].as_str().unwrap()
    );
    assert_eq!(
        kepik_types::NATIVE_JOURNAL_ROLE,
        manifest["native_journal_role"].as_str().unwrap()
    );
    assert_eq!(
        serde_json::json!([kepik_types::QUEUE_FEATURE]),
        manifest["features"]
    );
}

#[test]
fn manifest_embeds_build_provenance_and_a_provisional_msrv() {
    let manifest = kepik_core::version_manifest();
    assert!(!manifest["build_target"].as_str().unwrap().is_empty());
    assert_eq!(manifest["msrv_status"], "provisional-pending-ci");
    let msrv = manifest["msrv"].as_str().unwrap();
    assert!(
        msrv.split('.').count() >= 2 && msrv.chars().all(|c| c.is_ascii_digit() || c == '.'),
        "unexpected MSRV {msrv:?}"
    );
    let commit = manifest["git_commit"].as_str().unwrap();
    match manifest["git_commit_source"].as_str().unwrap() {
        "git" => assert!(
            commit.len() == 40 && commit.chars().all(|c| c.is_ascii_hexdigit()),
            "git commit must be a full object id, got {commit:?}"
        ),
        "env" => assert!(!commit.is_empty()),
        "unknown" => assert_eq!(commit, "unknown"),
        other => panic!("unexpected git_commit_source {other:?}"),
    }
}

#[test]
fn every_workspace_crate_inherits_the_single_version_edition_and_msrv() {
    let manifest = kepik_core::version_manifest();
    let root_text = fs::read_to_string(repo_root().join("Cargo.toml")).unwrap();
    let workspace = section_lines(&root_text, "[workspace.package]");
    let version_line = workspace_line(&workspace, "version");
    assert_eq!(
        version_line,
        format!("version = \"{}\"", manifest["version"].as_str().unwrap())
    );
    assert!(
        workspace_line(&workspace, "rust-version").starts_with("rust-version = \""),
        "[workspace.package] must declare the MSRV"
    );
    assert!(workspace_line(&workspace, "repository").contains("github.com"));
    assert!(workspace_line(&workspace, "license").contains("AGPL-3.0-or-later"));

    for krate in CRATES {
        let path = repo_root().join("crates").join(krate).join("Cargo.toml");
        let text = fs::read_to_string(&path).unwrap();
        for inherited in [
            "version.workspace = true",
            "edition.workspace = true",
            "rust-version.workspace = true",
        ] {
            assert!(
                text.lines().any(|line| line.trim() == inherited),
                "{krate} must declare {inherited}"
            );
        }
        assert!(
            !text
                .lines()
                .any(|line| line.trim().starts_with("version = \"")),
            "{krate} must not pin a literal package version"
        );
    }
    assert_eq!(
        manifest["version"].as_str().unwrap(),
        env!("CARGO_PKG_VERSION")
    );
}
