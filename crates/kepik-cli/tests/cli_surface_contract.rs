//! Stable command-surface contracts for the shipped `kepik` CLI binary.
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

const HELP: &str = r#"kepik — Rust personal agent harness

Usage:
  kepik [launch] [options]    Start the daemon and open the TUI in the current directory
  kepik <command> [options]

Commands:
  launch [options]            Start the daemon and open the TUI (default when run with no args)
  doctor [--json]             Check runtime environment, paths, and daemon status
  quality classify --diff <path|-> [--json]
                              Deterministic proposal tier for a unified diff
  quality report --session <id> [--kepik-home <root>] [--mode <mode>]
                              Read-only quality journal fold (session-report/1)
  report --session <id> [--out <path>] [--json]
                              Local issue-ready session report (no network)
  install local [--from <dir>] [--bin-dir <dir>] [--state-dir <dir>] [--json]
                              Atomically install/update kepik binaries with SHA-256 verification
  install status [--bin-dir <dir>] [--state-dir <dir>] [--json]
                              Show installed binaries and rollback availability
  install rollback [--bin-dir <dir>] [--state-dir <dir>] [--json]
                              Atomically restore the previous binary generation
  version                     Print version and protocol metadata
"#;

fn cli(root: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args(arguments)
        .current_dir(root.parent().unwrap())
        .env("KEPIK_HOME", root)
        .env_remove("KEPIK_API_KEY")
        .output()
        .unwrap()
}

fn assert_usage_error(output: Output, expected: &str) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert_eq!(String::from_utf8(output.stderr).unwrap(), expected);
}

#[test]
fn help_output_is_stable_on_both_supported_flags() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");

    for flag in ["--help", "-h"] {
        let output = cli(&home, &[flag]);
        assert!(output.status.success(), "{flag}: {output:?}");
        assert!(output.stderr.is_empty(), "{flag}: {output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout, HELP, "{flag}");
        assert!(stdout.contains("launch"), "{flag}");
        assert!(stdout.contains("install"), "{flag}");
        assert!(!stdout.contains("migrate"), "{flag}");
        assert!(!stdout.contains("kern-root"), "{flag}");
    }
    assert!(!home.exists());
}

#[test]
fn unknown_commands_are_usage_errors_without_help_on_stdout() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");

    assert_usage_error(
        cli(&home, &["frobnicate"]),
        "kepik: unknown command: frobnicate\n",
    );
    assert_usage_error(
        cli(&home, &["migrate"]),
        "kepik: unknown command: migrate\n",
    );
    assert_usage_error(
        cli(&home, &["migrate", "inspect"]),
        "kepik: unknown command: migrate\n",
    );
    assert!(!home.exists());
}

#[test]
fn invalid_arguments_have_specific_messages_and_do_not_mutate_state() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");

    assert_usage_error(
        cli(&home, &["version", "extra"]),
        "kepik: unexpected argument: extra\n",
    );
    assert_usage_error(
        cli(&home, &["doctor", "--typo"]),
        "kepik: unexpected argument: --typo\n",
    );
    assert_usage_error(
        cli(&home, &["--typo"]),
        "kepik: unexpected launch argument: --typo\n",
    );
    assert_usage_error(
        cli(&home, &["launch", "--dry-run", "--dry-run"]),
        "kepik: duplicate launch option: --dry-run\n",
    );
    assert!(!home.exists());
}

#[test]
fn operational_failure_exits_one_without_mutating_state() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");
    let bin_dir = root.path().join("missing-bin");
    let output = cli(
        &home,
        &[
            "install",
            "rollback",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(output.stderr.starts_with(b"kepik: "), "{output:?}");
    assert!(!home.exists());
    assert!(!bin_dir.exists());
}
