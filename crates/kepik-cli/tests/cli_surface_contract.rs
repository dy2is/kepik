//! Stable command-surface contracts for the shipped `kepik-cli` binary.
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

const HELP: &str = r#"kepik — Rust agent harness

Commands:
  version
  doctor [--json]
  quality classify --diff <path|-> [--json]
    Deterministic proposal tier for a unified diff; never the gate's authority.
  quality report --session <id> [--kepik-home <root>] [--mode <mode>]
    Read-only quality journal fold (session-report/1); never a verdict writer.
  migrate inspect <source-events.jsonl>
  migrate root-inspect <source-kern-root>
  migrate journal-inspect [--tail N] <native-session-dir>
  migrate import [--apply] <source-events.jsonl> <native-session-dir>
  migrate stage [--apply] <source-events.jsonl> <native-session-dir>
  migrate root-import <source-kern-root> <native-kern-root>
  migrate root-stage <source-kern-root> <native-kern-root>
  migrate verify <native-session-dir>
  migrate root-verify <native-kern-root>
  migrate restore-inspect <native-session-dir> <checkpoint-id> <workspace-root>
  migrate undo-inspect <native-session-dir> <workspace-root>
    Read-only receipt inverse plan; does not apply or authorize undo.
  migrate restore-intent-inspect <native-session-dir>
    Read-only pending restore-intent summary; never repairs, recovers, or mutates.
  migrate retention-inspect <native-kern-root>
    Read-only orphan/scratch inventory; no deletion operation is available.

One-way native conversion is staged and never activates the Rust runtime globally.
Inspect commands are read-only; originals remain untouched.
Import/stage preview the conversion by default and write nothing; --apply writes the staged destination.
Root-import/root-stage still write immediately (root dry-run pending).
Restore inspection plans only: there is no apply command.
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
        assert_eq!(String::from_utf8(output.stdout).unwrap(), HELP, "{flag}");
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
        cli(&home, &["migrate", "frobnicate"]),
        "kepik: unknown migrate subcommand: frobnicate\n",
    );
    assert_usage_error(cli(&home, &[]), "kepik: missing command (try --help)\n");
    assert_usage_error(
        cli(&home, &["migrate"]),
        "kepik: missing migrate subcommand\n",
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
        cli(&home, &["migrate", "inspect"]),
        "kepik: missing legacy source\n",
    );
    for command in ["import", "stage"] {
        assert_usage_error(
            cli(
                &home,
                &["migrate", command, "--apply", "--apply", "source", "dest"],
            ),
            "kepik: duplicate argument: --apply\n",
        );
    }
    assert!(!home.exists());
    assert!(!root.path().join("dest").exists());
}

#[test]
fn unsupported_options_are_not_treated_as_paths() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");
    assert_usage_error(
        cli(&home, &["migrate", "inspect", "--typo"]),
        "kepik: unexpected argument: --typo\n",
    );
    for command in ["root-import", "root-stage"] {
        assert_usage_error(
            cli(&home, &["migrate", command, "source", "--typo"]),
            "kepik: unexpected argument: --typo\n",
        );
    }
    assert!(!root.path().join("--typo").exists());
    assert!(!home.exists());
}

#[test]
fn missing_input_file_is_an_operational_error() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");
    let output = cli(&home, &["migrate", "inspect", "missing.jsonl"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(output.stderr.starts_with(b"kepik: "), "{output:?}");
    assert!(!home.exists());
}
