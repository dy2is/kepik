//! W28 CLI ergonomics: read-only startup status and disposable launch preview.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

fn cli(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kepik"));
    command.args(args).env_remove("KEPIK_API_KEY");
    for key in [
        "KEPIK_APPROVAL_TIMEOUT_S",
        "KEPIK_EFFECTS",
        "KEPIK_EFFECTS_POSTURE",
        "KEPIK_EXEC_ROOT",
        "KEPIK_EXEC_NET",
        "KEPIK_EFFECTS_WORKSPACE",
        "KEPIK_DEEPTHINK",
        "KEPIK_MODEL",
        "KEPIK_HOME",
    ] {
        command.env_remove(key);
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run kepik-cli")
}

fn json(output: &Output) -> Value {
    assert!(
        output.status.success() || output.status.code() == Some(2),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON report")
}

#[test]
fn command_scope_requires_both_grants_and_separate_network_consent() {
    let report = json(&cli(&["status", "--json"], &[("KEPIK_EFFECTS", "machine")]));
    assert_eq!(report["ok"], true);
    assert_eq!(report["configured_exec_root"], "project");
    assert_eq!(report["configured_exec_net"], "isolated");
    for effects in ["off", "project"] {
        let report = json(&cli(
            &["status", "--json"],
            &[("KEPIK_EFFECTS", effects), ("KEPIK_EXEC_ROOT", "machine")],
        ));
        assert_eq!(report["ok"], false);
        assert!(report["configuration_errors"]
            .to_string()
            .contains("requires KEPIK_EFFECTS=machine"));
    }
    for (key, value) in [("KEPIK_EXEC_ROOT", "unknown"), ("KEPIK_EXEC_NET", "allow")] {
        assert_eq!(
            json(&cli(&["status", "--json"], &[(key, value)]))["ok"],
            false
        );
        let invalid = cli(&["launch", "--machine", "--dry-run"], &[(key, value)]);
        assert!(!invalid.status.success());
        assert!(invalid.stdout.is_empty());
    }
    let network = cli(
        &["launch", "--machine", "--dry-run"],
        &[("KEPIK_EXEC_NET", "full")],
    );
    let plan = String::from_utf8_lossy(&network.stdout);
    for expected in [
        "KEPIK_EFFECTS=machine",
        "KEPIK_EXEC_ROOT=project",
        "KEPIK_EXEC_NET=full",
        "project workspace:",
    ] {
        assert!(plan.contains(expected), "{plan}");
    }
    // Both Windows executors accept a machine root. The network grant
    // selects one of them and never enables machine commands elsewhere.
    for network in [None, Some("isolated"), Some("full")] {
        let mut envs = vec![("KEPIK_EXEC_ROOT", "machine")];
        if let Some(value) = network {
            envs.push(("KEPIK_EXEC_NET", value));
        }
        let wide = cli(&["launch", "--machine", "--dry-run"], &envs);
        envs.push(("KEPIK_EFFECTS", "machine"));
        let status = cli(&["status", "--json"], &envs);
        let report = json(&status);
        let expected = network.unwrap_or("isolated");
        assert_eq!(report["configured_exec_net"], expected);
        assert_eq!(report["ok"], cfg!(windows));
        if cfg!(windows) {
            assert!(wide.status.success() && status.status.success());
            assert_eq!(report["configured_exec_root"], "machine");
            let plan = String::from_utf8_lossy(&wide.stdout);
            assert!(plan.contains("KEPIK_EXEC_ROOT=machine"));
            assert!(plan.contains(&format!("KEPIK_EXEC_NET={expected}")));
        } else {
            let reason =
                "KEPIK_EXEC_ROOT=machine requires Windows. Use project commands on this platform.";
            assert_eq!(wide.status.code(), Some(2));
            assert!(wide.stdout.is_empty());
            assert!(String::from_utf8_lossy(&wide.stderr).contains(reason));
            assert_eq!(status.status.code(), Some(2));
            assert_eq!(report["configured_exec_root"], "invalid");
            assert_eq!(report["configuration_errors"], serde_json::json!([reason]));
        }
    }
}

#[test]
fn status_reports_safe_defaults_and_configured_flags_without_state() {
    let output = cli(&["status", "--json"], &[]);
    let report = json(&output);
    assert_eq!(report["ok"], true);
    assert_eq!(report["approval_timeout_s"], 300);
    assert_eq!(report["effects_posture"], "off");
    assert_eq!(report["deepthink"], "off");
    assert_eq!(report["model"], "gemini-4-neon");
    assert_eq!(report["state_mutated"], false);

    let configured = json(&cli(
        &["status", "--json"],
        &[
            ("KEPIK_APPROVAL_TIMEOUT_S", "42"),
            ("KEPIK_DEEPTHINK", "on"),
            ("KEPIK_MODEL", "custom-model"),
        ],
    ));
    assert_eq!(configured["approval_timeout_s"], 42);
    assert_eq!(configured["deepthink"], "on");
    assert_eq!(configured["model"], "custom-model");
}

#[test]
fn status_fails_closed_for_invalid_timeout_and_refused_effects() {
    let timeout = cli(&["status", "--json"], &[("KEPIK_APPROVAL_TIMEOUT_S", "2")]);
    assert_eq!(timeout.status.code(), Some(2));
    assert_eq!(json(&timeout)["ok"], false);
    assert!(String::from_utf8_lossy(&timeout.stderr).contains("KEPIK_APPROVAL_TIMEOUT_S"));

    let effects = cli(&["status", "--json"], &[("KEPIK_EFFECTS", "on")]);
    assert_eq!(effects.status.code(), Some(2));
    assert_eq!(json(&effects)["effects_posture"], "refused");

    let machine = cli(&["status", "--json"], &[("KEPIK_EFFECTS", "machine")]);
    assert_eq!(json(&machine)["effects_posture"], "machine");
    assert_eq!(json(&machine)["ok"], true);
}

#[test]
fn staged_request_is_distinguished_from_a_qualified_workspace() {
    let root = tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let workspace = workspace.to_str().unwrap();

    let without_workspace = json(&cli(&["status", "--json"], &[("KEPIK_EFFECTS", "staged")]));
    assert_eq!(without_workspace["effects_posture"], "staged");
    assert_eq!(without_workspace["effects_workspace_qualified"], false);
    assert_eq!(without_workspace["ok"], false);

    let with_workspace = json(&cli(
        &["status", "--json"],
        &[
            ("KEPIK_EFFECTS", "staged"),
            ("KEPIK_EFFECTS_WORKSPACE", workspace),
        ],
    ));
    assert_eq!(with_workspace["effects_posture"], "staged");
    assert_eq!(with_workspace["ok"], true);

    // The demo launcher's historical spelling is not a daemon flag: reporting
    // it as healthy would hide that the daemon ignores it.
    let historical = json(&cli(
        &["status", "--json"],
        &[("KEPIK_EFFECTS_POSTURE", "staged")],
    ));
    assert_eq!(historical["ok"], false);
    assert_eq!(historical["effects_posture"], "invalid");
}

#[test]
fn doctor_startup_extension_is_opt_in_and_fails_closed() {
    let plain = json(&cli(&["doctor", "--json"], &[]));
    assert!(plain.get("startup").is_none(), "{plain}");

    let output = cli(
        &["doctor", "--json", "--startup"],
        &[("KEPIK_APPROVAL_TIMEOUT_S", "7")],
    );
    let report = json(&output);
    assert_eq!(report["startup"]["approval_timeout_s"], 7);
    assert_eq!(report["startup"]["model"], "gemini-4-neon");
    assert_eq!(report["state_mutated"], false);

    let refused = cli(
        &["doctor", "--json", "--startup"],
        &[("KEPIK_DEEPTHINK", "maybe")],
    );
    assert_eq!(refused.status.code(), Some(2));
    let refused_report = json(&refused);
    assert_eq!(refused_report["startup"]["deepthink"], "invalid");
    assert_eq!(refused_report["ok"], false);
}

#[test]
fn print_launch_accepts_empty_var_tmp_workspace_and_never_emits_secret() {
    let root = tempdir().unwrap();
    let workspace = root.path().join("disposable workspace");
    std::fs::create_dir(&workspace).unwrap();
    let secret = "sk-TEST-CLI-SECRET-123456789";
    let output = cli(
        &["print-launch", "--staged", workspace.to_str().unwrap()],
        &[("KEPIK_API_KEY", secret), ("KEPIK_MODEL", secret)],
    );
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("KEPIK_EFFECTS=staged"));
    assert!(text.contains("KEPIK_EFFECTS_WORKSPACE"));
    assert!(text.contains("KEPIK_API_KEY privately"));
    assert!(!text.contains(secret));
    assert!(!text.contains("KEPIK_API_KEY="));
    assert!(!workspace.join("anything").exists());
}

#[test]
fn print_launch_project_recipe_needs_no_disposable_workspace() {
    let output = cli(&["print-launch", "--project"], &[]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("KEPIK_EFFECTS=project"), "{text}");
    assert!(
        !text.contains("KEPIK_EFFECTS_WORKSPACE"),
        "the project posture takes its root from the session directory: {text}"
    );
    assert!(text.contains("without per-write approval"), "{text}");
}

#[test]
fn print_launch_refuses_relative_home_legacy_repo_and_nonempty_paths() {
    let relative = cli(&["print-launch", "--staged", "relative"], &[]);
    assert_eq!(relative.status.code(), Some(2));

    let home = std::env::var("HOME").unwrap();
    let home_output = cli(&["print-launch", "--staged", &home], &[]);
    assert_eq!(home_output.status.code(), Some(2));

    let legacy = Path::new(&home).join(".kern");
    let legacy_output = cli(&["print-launch", "--staged", legacy.to_str().unwrap()], &[]);
    assert_eq!(legacy_output.status.code(), Some(2));

    let root = tempdir().unwrap();
    let nonempty = root.path().join("nonempty");
    std::fs::create_dir(&nonempty).unwrap();
    std::fs::write(nonempty.join("marker"), b"keep").unwrap();
    let nonempty_output = cli(
        &["print-launch", "--staged", nonempty.to_str().unwrap()],
        &[],
    );
    assert_eq!(nonempty_output.status.code(), Some(2));
}
