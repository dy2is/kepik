//! Generates the `kepik.version/1` release manifest at build time.
//!
//! Single sources, no hand-maintained duplicate of the release version:
//! - package version: the root `[workspace.package] version`, inherited through
//!   `CARGO_PKG_VERSION`; this script fails if this crate does not inherit it;
//! - MSRV: root `[workspace.package] rust-version`;
//! - protocol/schema/storage/feature identifiers: `release/versions.conf`
//!   (the same source that generates the kepik-types constants);
//! - git commit: `KEPIK_BUILD_COMMIT` if set, else a best-effort local
//!   `git rev-parse HEAD`, else `unknown`. No network is ever used;
//! - build target: Cargo's `TARGET`.
//!
//! Reproducibility: every field except `git_commit`/`git_commit_source` is
//! derived from checked-in files and Cargo's environment. Set
//! `KEPIK_BUILD_COMMIT=<sha>` to pin the provenance fields for a reproducible
//! artifact; otherwise the commit tracks the local checkout.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const MANIFEST_SCHEMA: &str = "kepik.version/1";
const MSRV_STATUS: &str = "provisional-pending-ci";

fn main() {
    mingw_etw_imports();
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set"));
    let root = manifest_dir.join("../..");
    let versions_path = root.join("release/versions.conf");
    let cargo_path = root.join("Cargo.toml");
    println!("cargo:rerun-if-changed={}", versions_path.display());
    println!("cargo:rerun-if-changed={}", cargo_path.display());
    println!("cargo:rerun-if-env-changed=KEPIK_BUILD_COMMIT");

    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION is set");
    let workspace_version = workspace_value(&cargo_path, "version");
    assert!(
        workspace_version == version,
        "kepik-core version {version} differs from [workspace.package] version \
         {workspace_version}; version.workspace = true must not be overridden"
    );
    let msrv = workspace_value(&cargo_path, "rust-version");
    let target = env::var("TARGET").unwrap_or_else(|_| "unknown".to_string());
    let (git_commit, git_commit_source) = build_commit(&root);

    let contract = fs::read_to_string(&versions_path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", versions_path.display()));
    let entries = parse_entries(&contract);
    let protocol = value(&entries, "protocol");
    let schema_version = parse_u16(&entries, "schema_version");
    let provider_schema = parse_u16(&entries, "provider_artifact_schema_version");
    let storage_contract = value(&entries, "storage_contract");
    let native_journal_role = value(&entries, "native_journal_role");
    let queue_feature = value(&entries, "queue_feature");

    let mut manifest = String::new();
    writeln!(&mut manifest, "{{").expect("writing to a String cannot fail");
    writeln!(
        &mut manifest,
        "  \"schema\": {},",
        json_string(MANIFEST_SCHEMA)
    )
    .expect("writing to a String cannot fail");
    writeln!(&mut manifest, "  \"version\": {},", json_string(&version))
        .expect("writing to a String cannot fail");
    writeln!(&mut manifest, "  \"protocol\": {},", json_string(protocol))
        .expect("writing to a String cannot fail");
    writeln!(&mut manifest, "  \"schema_version\": {schema_version},")
        .expect("writing to a String cannot fail");
    writeln!(
        &mut manifest,
        "  \"provider_artifact_schema_version\": {provider_schema},"
    )
    .expect("writing to a String cannot fail");
    writeln!(
        &mut manifest,
        "  \"storage_contract\": {},",
        json_string(storage_contract)
    )
    .expect("writing to a String cannot fail");
    writeln!(
        &mut manifest,
        "  \"native_journal_role\": {},",
        json_string(native_journal_role)
    )
    .expect("writing to a String cannot fail");
    writeln!(
        &mut manifest,
        "  \"features\": [{}],",
        json_string(queue_feature)
    )
    .expect("writing to a String cannot fail");
    writeln!(&mut manifest, "  \"msrv\": {},", json_string(&msrv))
        .expect("writing to a String cannot fail");
    writeln!(
        &mut manifest,
        "  \"msrv_status\": {},",
        json_string(MSRV_STATUS)
    )
    .expect("writing to a String cannot fail");
    writeln!(
        &mut manifest,
        "  \"build_target\": {},",
        json_string(&target)
    )
    .expect("writing to a String cannot fail");
    writeln!(
        &mut manifest,
        "  \"git_commit\": {},",
        json_string(&git_commit)
    )
    .expect("writing to a String cannot fail");
    writeln!(
        &mut manifest,
        "  \"git_commit_source\": {}",
        json_string(git_commit_source)
    )
    .expect("writing to a String cannot fail");
    writeln!(&mut manifest, "}}").expect("writing to a String cannot fail");

    let mut constants = String::from(
        "// @generated by crates/kepik-core/build.rs from the documented single\n\
         // sources; do not edit. See src/version.rs.\n",
    );
    writeln!(
        &mut constants,
        "pub const MANIFEST_VERSION: &str = {version:?};"
    )
    .expect("writing to a String cannot fail");
    writeln!(
        &mut constants,
        "pub const MANIFEST_BUILD_TARGET: &str = {target:?};"
    )
    .expect("writing to a String cannot fail");
    writeln!(
        &mut constants,
        "pub const MANIFEST_GIT_COMMIT: &str = {git_commit:?};"
    )
    .expect("writing to a String cannot fail");
    writeln!(
        &mut constants,
        "pub const MANIFEST_GIT_COMMIT_SOURCE: &str = {git_commit_source:?};"
    )
    .expect("writing to a String cannot fail");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set"));
    fs::write(out_dir.join("kepik.version.json"), manifest)
        .expect("write kepik.version/1 manifest");
    fs::write(out_dir.join("manifest_consts.rs"), constants)
        .expect("write generated manifest constants");
}

fn workspace_value(cargo_path: &Path, key: &str) -> String {
    let text = fs::read_to_string(cargo_path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", cargo_path.display()));
    let mut in_workspace_package = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_workspace_package = trimmed == "[workspace.package]";
            continue;
        }
        if !in_workspace_package {
            continue;
        }
        let Some((name, value)) = trimmed.split_once('=') else {
            continue;
        };
        if name.trim() == key {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|rest| rest.strip_suffix('"'))
                .unwrap_or(value);
            return value.to_string();
        }
    }
    panic!(
        "[workspace.package] is missing `{key}` in {}",
        cargo_path.display()
    );
}

fn build_commit(root: &Path) -> (String, &'static str) {
    if let Ok(value) = env::var("KEPIK_BUILD_COMMIT") {
        let value = value.trim();
        if !value.is_empty() {
            return (value.to_string(), "env");
        }
    }
    if let Some(commit) = git_output(root, &["rev-parse", "--verify", "HEAD"]) {
        if !commit.is_empty() {
            rerun_if_git_head_changes(root);
            return (commit, "git");
        }
    }
    ("unknown".to_string(), "unknown")
}

fn rerun_if_git_head_changes(root: &Path) {
    let Some(git_path) = git_output(root, &["rev-parse", "--git-path", "HEAD"]) else {
        return;
    };
    let git_path = PathBuf::from(git_path);
    let git_path = if git_path.is_absolute() {
        git_path
    } else {
        root.join(git_path)
    };
    println!("cargo:rerun-if-changed={}", git_path.display());
}

fn git_output(root: &Path, arguments: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(arguments)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn parse_entries(text: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=').unwrap_or_else(|| {
            panic!("release/versions.conf: expected `key = value`, got {line:?}")
        });
        let key = key.trim().to_string();
        let value = value.trim().to_string();
        if key.is_empty() || value.is_empty() {
            panic!("release/versions.conf: empty key or value in {line:?}");
        }
        entries.push((key, value));
    }
    entries
}

fn value<'a>(entries: &'a [(String, String)], key: &str) -> &'a str {
    entries
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
        .unwrap_or_else(|| panic!("release/versions.conf is missing `{key}`"))
}

fn parse_u16(entries: &[(String, String)], key: &str) -> u16 {
    value(entries, key)
        .parse()
        .unwrap_or_else(|error| panic!("release/versions.conf: `{key}` is not a u16: {error}"))
}

fn json_string(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                write!(&mut quoted, "\\u{:04x}", control as u32)
                    .expect("writing to a String cannot fail");
            }
            character => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}
fn mingw_etw_imports() {
    // MXC uses tracelogging, which requests the Windows SDK OneCore_apiset
    // import library for EventRegister and related ETW APIs. MinGW ships
    // those same imports under Advapi32. MSVC uses the SDK unchanged.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
    {
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        std::fs::write(out.join("libOneCore_apiset.a"), "INPUT(-ladvapi32)\n").unwrap();
        println!("cargo:rustc-link-search=native={}", out.display());
    }
}
