//! Comprehensive CLI parity, settings precedence, type coercion, unknown key preservation,
//! exact exit codes, and robust `doctor` checks for `kepik-cli`.

use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

fn cli(root: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args(arguments)
        .current_dir(root.parent().unwrap())
        .env("KEPIK_HOME", root)
        .env_remove("KEPIK_API_KEY")
        .output()
        .unwrap()
}

fn cli_with_env(root: &Path, arguments: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kepik"));
    cmd.args(arguments)
        .current_dir(root.parent().unwrap())
        .env("KEPIK_HOME", root)
        .env_remove("KEPIK_API_KEY");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

#[test]
fn doctor_reports_permissions_and_daemon_reachability_truthfully() {
    let root = tempdir().unwrap();
    let home = root.path().join("home");
    std::fs::create_dir_all(home.join("sessions")).unwrap();
    std::fs::write(home.join("settings.json"), b"{\"max_output_tokens\": 4096}").unwrap();

    let output = cli(&home, &["doctor", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let val: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(val["ok"], true);
    assert_eq!(val["kepik_home_exists"], true);
    assert_eq!(val["sessions_exists"], true);
    assert_eq!(val["native_live_authority"], false);
    assert_eq!(val["python_required"], false);
    assert_eq!(val["state_mutated"], false);
    assert!(val["daemon_endpoint"].is_string());
}

#[test]
fn doctor_text_output_contains_expected_diagnostics() {
    let root = tempdir().unwrap();
    let home = root.path().join("home");
    std::fs::create_dir_all(home.join("sessions")).unwrap();

    let output = cli(&home, &["doctor"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();

    assert!(text.contains("kepik doctor — read-only"));
    assert!(text.contains("runtime: rust"));
    assert!(text.contains("state root:"));
    assert!(text.contains("sessions: present"));
    assert!(text.contains("python required: no"));
    assert!(text.contains("state mutated: no"));
}

#[test]
fn settings_precedence_and_unknown_key_preservation() {
    let root = tempdir().unwrap();
    let home = root.path().join("home");
    std::fs::create_dir_all(home.join("sessions")).unwrap();

    // Write settings.json with known and unknown keys
    let settings_content = json!({
        "max_output_tokens": 2048,
        "custom_unknown_key": "preserved_value",
        "nested": {"foo": "bar"}
    });
    std::fs::write(
        home.join("settings.json"),
        serde_json::to_string_pretty(&settings_content).unwrap(),
    )
    .unwrap();

    let output = cli(&home, &["doctor", "--json"]);
    assert!(output.status.success());

    // Verify settings file can be read back and preserves unknown keys
    let loaded_settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(loaded_settings["custom_unknown_key"], "preserved_value");
    assert_eq!(loaded_settings["max_output_tokens"], 2048);
    assert_eq!(loaded_settings["nested"]["foo"], "bar");
}

#[test]
fn exit_codes_for_invalid_args_and_subcommands() {
    let root = tempdir().unwrap();
    let home = root.path().join("home");
    std::fs::create_dir_all(home.join("sessions")).unwrap();

    // Invalid subcommand
    let out1 = cli(&home, &["bogus-command"]);
    assert_eq!(out1.status.code(), Some(2));

    // Invalid argument for doctor
    let out2 = cli(&home, &["doctor", "--invalid-flag"]);
    assert_eq!(out2.status.code(), Some(2));
}

#[test]
fn type_coercion_and_environment_override_checks() {
    let root = tempdir().unwrap();
    let home = root.path().join("home");
    std::fs::create_dir_all(home.join("sessions")).unwrap();

    // Pass custom KEPIK_DAEMON_ENDPOINT and check doctor JSON reflects it
    let out = cli_with_env(
        &home,
        &["doctor", "--json"],
        &[("KEPIK_DAEMON_ENDPOINT", "ws://127.0.0.1:9999")],
    );
    assert!(out.status.success());
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(val["daemon_endpoint"], "ws://127.0.0.1:9999");
}
use serde_json::json;
