//! Kepik control-plane CLI (`kepik-cli`).
//!
//! Every command here is READ-ONLY with respect to staged native state. The
//! CLI never creates a state root, never appends to a journal, never repairs a
//! torn tail and never activates native storage as live authority. The
//! summaries below are DIAGNOSTIC projections of durable facts, not a
//! runtime-health or release-readiness verdict.
//!
//! Stable JSON schemas (consumers may depend on these key sets; the golden
//! test `crates/kepik-cli/tests/diagnostics_cli.rs` pins them):
//!
//! - `kepik.cli.staged-root-inspection/1`: `schema`, `session_count`,
//!   `valid_session_count`, `failed_session_count`, `sessions`, `tail_limit`,
//!   `native_live_authority`, `state_mutated`.
//! - `kepik.cli.staged-session-inspection/1`: `schema`, `session_id`, `ok`,
//!   `error`, `journal_tail`, `receipt_verification`, `native_live_authority`,
//!   `state_mutated`.
//! - `kepik.cli.journal-tail-summary/1`: `schema`, `event_count`,
//!   `tail_limit`, `tail_event_count`, `kind_counts`, `tail_kind_counts`,
//!   `events` (each `seq`, `event_id`, `ts`, `kind`).
//! - `kepik.cli.receipt-verification-summary/1`: `schema`, `action_count`,
//!   `result_count`, `verified_count`, `missing_result_count`,
//!   `orphan_result_count`, `duplicate_action_count`, `duplicate_result_count`,
//!   `identity_mismatch_count`, `denied_or_rejected_count`, `uncertain_count`,
//!   `valid`.

use kepik_core::{
    dry_run_legacy_import, dry_run_legacy_stage, import_legacy, inspect_legacy,
    inspect_legacy_root, migrate_root, stage_legacy_root, stage_legacy_session, verify_native_root,
    verify_native_session, version_manifest, MANIFEST_VERSION,
};
use kepik_types::{NATIVE_JOURNAL_ROLE, PROTOCOL, SCHEMA_VERSION, STORAGE_CONTRACT};
use serde_json::{json, to_string_pretty, Value};
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::io::{self, ErrorKind, Read};
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};

use kepik_core::storage::redaction::{contains_secret_pattern, redact_for_diagnostics};

mod install;
mod output;
mod quality;

const DEFAULT_TAIL_LIMIT: usize = 20;
const MAX_TAIL_LIMIT: usize = 100;
// Mirrors the daemon's private startup configuration; the CLI does not
// construct a daemon or run its mutating workspace qualification.
const DEFAULT_MODEL: &str = "gemini-4-neon";
const DEFAULT_APPROVAL_TIMEOUT_S: u64 = 300;
const APPROVAL_TIMEOUT_RANGE: std::ops::RangeInclusive<u64> = 5..=86_400;
const STARTUP_HELP: &str = "Startup diagnostics (read-only):\n  status [--json]\n  doctor --json --startup\n  print-launch [--project | --staged <existing-empty-absolute-workspace>]\n  launch [--project | --staged <dir> | --read-only] [--dry-run] [--daemon-bin <path>] [--tui-bin <path>] [--bind <loopback-addr>]\n";
const LAUNCH_HELP: &str = "Launch Kepik with one command (daemon + TUI client):\n  launch [--project | --staged <existing-empty-absolute-workspace> | --read-only]\n         [--dry-run] [--daemon-bin <path>] [--tui-bin <path>]\n         [--bind <127.0.0.1:port|[::1]:port>]\n\n  The default posture is --project: read, edit, and write in the directory\n  Kepik is launched from, without per-write approval; exec and network stay\n  refused. --staged keeps per-write approval inside a disposable workspace.\n  --read-only starts with effects off.\n\n  --bind sets the local daemon address used by the TUI, not the provider URL.\n  The daemon's provider endpoint is configured separately via KEPIK_BASE_URL.\n  Offline preview (no provider endpoint needed): kepik-cli launch --read-only --dry-run\n";
const DEFAULT_LAUNCH_BIND: &str = "127.0.0.1:8791";
const DAEMON_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const STDERR_CAPTURE_LIMIT: usize = 64 * 1024;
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

fn usage() {
    print!("{HELP}");
}

fn main() {
    if let Err(error) = run() {
        eprintln!("kepik: {}", redact_for_diagnostics(&error.to_string()));
        std::process::exit(if error.kind() == ErrorKind::InvalidInput {
            2
        } else {
            1
        });
    }
}

fn run() -> io::Result<()> {
    let arguments = env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| usage_error("arguments must be valid UTF-8"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let mut args = arguments.into_iter();
    let first = args.next();
    // §3.4: the runtime is explicit and singular. A request for an
    // unsupported runtime is refused with an actionable message and no
    // effect; it never falls back to another runtime. `doctor` still runs so
    // the refusal is diagnosable, and `--help` never touches state.
    if !matches!(
        first.as_deref(),
        Some("doctor" | "status" | "print-launch" | "quality" | "help" | "--help" | "-h")
    ) && runtime_status() == "refused"
    {
        return Err(usage_error(
            "KEPIK_RUNTIME only supports rust; refusing to run with an unsupported runtime",
        ));
    }
    if matches!(first.as_deref(), Some("--help" | "-h")) {
        reject_extra(&mut args)?;
        usage();
        return Ok(());
    }
    if matches!(first.as_deref(), Some("--version" | "-V" | "version")) {
        reject_extra(&mut args)?;
        let manifest = version_manifest();
        println!(
            "kepik {} (protocol {}, schema {})",
            manifest["version"].as_str().unwrap_or("unknown"),
            manifest["protocol"].as_str().unwrap_or("unknown"),
            manifest["schema_version"].as_u64().unwrap_or_default()
        );
        return Ok(());
    }
    if first.as_deref() == Some("help") {
        reject_extra(&mut args)?;
        print!("{HELP}\n{STARTUP_HELP}");
        return Ok(());
    }
    match first.as_deref() {
        Some("doctor") => {
            let (json, startup) = match args.next().as_deref() {
                None => (false, false),
                Some("--json") => match args.next().as_deref() {
                    None => (true, false),
                    Some("--startup") => (true, true),
                    Some(argument) => {
                        return Err(usage_error(format!(
                            "unexpected argument: {}",
                            diagnostic_argument(argument)
                        )));
                    }
                },
                Some("--help") if args.next().is_none() => {
                    print!("{STARTUP_HELP}");
                    return Ok(());
                }
                Some(argument) => {
                    return Err(usage_error(format!(
                        "unexpected argument: {}",
                        diagnostic_argument(argument)
                    )));
                }
            };
            reject_extra(&mut args)?;
            return doctor(json, startup);
        }
        Some("status") => {
            let json = match args.next().as_deref() {
                None => false,
                Some("--json") => true,
                Some("--help") if args.next().is_none() => {
                    print!("{STARTUP_HELP}");
                    return Ok(());
                }
                Some(_) => return Err(usage_error("expected status [--json]")),
            };
            if args.next().is_some() {
                return Err(usage_error("expected status [--json]"));
            }
            return status(json);
        }
        Some("print-launch") => {
            return match (args.next().as_deref(), args.next(), args.next()) {
                (Some("--help"), None, None) => {
                    print!("{STARTUP_HELP}");
                    Ok(())
                }
                (Some("--staged"), Some(path), None) => print_launch(Path::new(&path)),
                (Some("--project"), None, None) => print_project_launch(),
                _ => Err(usage_error(
                    "expected print-launch --project or print-launch --staged <workspace>",
                )),
            };
        }
        Some("launch") => {
            let mut help_args = args.clone();
            if help_args.next().as_deref() == Some("--help") {
                reject_extra(&mut help_args)?;
                print!("{LAUNCH_HELP}");
                return Ok(());
            }
            return launch(parse_launch_args(&mut args)?);
        }
        Some("quality") => {
            return quality::run(&mut args);
        }
        Some("install") => {
            return install::run(&mut args);
        }
        Some("rollback") => {
            return install::run_rollback(&mut args);
        }
        _ => {}
    }
    let subcommand = args.next();
    match (first.as_deref(), subcommand.as_deref()) {
        (Some("migrate"), Some("journal-inspect")) => {
            let (tail_limit, session) = parse_journal_inspect_args(&mut args)?;
            let report = inspect_staged_session(Path::new(&session), tail_limit);
            println!("{}", to_string_pretty(&report).map_err(json_error)?);
            Ok(())
        }
        (Some("migrate"), Some("retention-inspect")) => {
            let home = required_path(&mut args, "native Kern root")?;
            reject_extra(&mut args)?;
            let report = kepik_core::inspect_native_retention(
                Path::new(&home),
                std::time::SystemTime::now(),
                std::time::Duration::from_secs(3600),
                std::time::Duration::from_secs(86400),
                &[],
            )?;
            println!("{}", to_string_pretty(&report).map_err(json_error)?);
            Ok(())
        }
        (Some("migrate"), Some("undo-inspect")) => {
            let session = required_path(&mut args, "native session directory")?;
            let workspace = required_path(&mut args, "workspace root")?;
            reject_extra(&mut args)?;
            let mut journal =
                kepik_core::NativeJournal::open(Path::new(&session).join("events.jsonl"))?;
            let plan = journal.plan_receipt_undo(Path::new(&workspace))?;
            println!("{}", to_string_pretty(&plan).map_err(json_error)?);
            Ok(())
        }
        (Some("migrate"), Some("restore-intent-inspect")) => {
            let session = required_path(&mut args, "native session directory")?;
            reject_extra(&mut args)?;
            let report = kepik_core::inspect_native_restore_intent(Path::new(&session))?;
            println!("{}", to_string_pretty(&report).map_err(json_error)?);
            Ok(())
        }
        (Some("migrate"), Some("restore-inspect")) => {
            let session = required_path(&mut args, "native session directory")?;
            let id = args
                .next()
                .ok_or_else(|| missing("checkpoint ID"))?
                .parse::<u64>()
                .map_err(|_| {
                    io::Error::new(
                        ErrorKind::InvalidInput,
                        "checkpoint ID must be a nonnegative integer",
                    )
                })?;
            let workspace = required_path(&mut args, "workspace root")?;
            reject_extra(&mut args)?;
            let mut journal =
                kepik_core::NativeJournal::open(Path::new(&session).join("events.jsonl"))?;
            let plan = journal.plan_restore(id, Path::new(&workspace))?;
            println!("{}", to_string_pretty(&plan).map_err(json_error)?);
            Ok(())
        }
        (Some("migrate"), Some("root-inspect")) => {
            let source = required_path(&mut args, "source Kern root")?;
            reject_extra(&mut args)?;
            let report = inspect_legacy_root(source)?;
            println!("{}", to_string_pretty(&report).map_err(json_error)?);
            Ok(())
        }
        (Some("migrate"), Some("inspect")) => {
            let source = required_path(&mut args, "legacy source")?;
            reject_extra(&mut args)?;
            let report = inspect_legacy(source).map_err(|error| {
                io::Error::new(error.kind(), "could not inspect the legacy journal")
            })?;
            println!(
                "{}",
                to_string_pretty(&serde_json::json!({
                    "event_count": report.event_count,
                    "unknown_kinds": report.unknown_kinds,
                    "warnings": report.warnings,
                    "missing_artifacts": report.missing_artifacts,
                }))
                .map_err(json_error)?
            );
            Ok(())
        }
        (Some("migrate"), Some("import")) => {
            let (apply, positional) = parse_apply_args(&mut args)?;
            let source = positional.first().ok_or_else(|| missing("legacy source"))?;
            let destination = positional
                .get(1)
                .ok_or_else(|| missing("native destination"))?;
            if apply {
                let manifest = import_legacy(source, destination)?;
                println!("{}", to_string_pretty(&manifest).map_err(json_error)?);
            } else {
                let plan = dry_run_legacy_import(source, destination)?;
                println!("{}", to_string_pretty(&plan).map_err(json_error)?);
            }
            Ok(())
        }
        (Some("migrate"), Some("stage")) => {
            let (apply, positional) = parse_apply_args(&mut args)?;
            let source = positional.first().ok_or_else(|| missing("legacy source"))?;
            let destination = positional
                .get(1)
                .ok_or_else(|| missing("native destination"))?;
            if apply {
                let staged = stage_legacy_session(source, destination)?;
                println!("{}", to_string_pretty(&staged).map_err(json_error)?);
            } else {
                let plan = dry_run_legacy_stage(source, destination)?;
                println!("{}", to_string_pretty(&plan).map_err(json_error)?);
            }
            Ok(())
        }
        (Some("migrate"), Some("root-import")) => {
            let source = required_path(&mut args, "legacy Kern root")?;
            let destination = required_path(&mut args, "native Kern root")?;
            reject_extra(&mut args)?;
            let manifest = migrate_root(source, destination)?;
            println!("{}", to_string_pretty(&manifest).map_err(json_error)?);
            Ok(())
        }
        (Some("migrate"), Some("root-stage")) => {
            let source = required_path(&mut args, "legacy Kern root")?;
            let destination = required_path(&mut args, "native Kern root")?;
            reject_extra(&mut args)?;
            let staged = stage_legacy_root(source, destination)?;
            println!("{}", to_string_pretty(&staged).map_err(json_error)?);
            Ok(())
        }
        (Some("migrate"), Some("verify")) => {
            let destination = required_path(&mut args, "native session directory")?;
            reject_extra(&mut args)?;
            let verification = verify_native_session(Path::new(&destination))?;
            let valid = verification.valid;
            let mut report = serde_json::to_value(&verification).map_err(json_error)?;
            insert_value(
                &mut report,
                "staged_inspection",
                inspect_staged_session(Path::new(&destination), DEFAULT_TAIL_LIMIT),
            );
            println!("{}", to_string_pretty(&report).map_err(json_error)?);
            if !valid {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "native session verification failed",
                ));
            }
            Ok(())
        }
        (Some("migrate"), Some("root-verify")) => {
            let destination = required_path(&mut args, "native Kern root")?;
            reject_extra(&mut args)?;
            let verification = verify_native_root(Path::new(&destination))?;
            let valid = verification.valid;
            let mut report = serde_json::to_value(&verification).map_err(json_error)?;
            insert_value(
                &mut report,
                "staged_inspection",
                inspect_native_root(Path::new(&destination), DEFAULT_TAIL_LIMIT),
            );
            println!("{}", to_string_pretty(&report).map_err(json_error)?);
            if !valid {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "native root verification failed",
                ));
            }
            Ok(())
        }
        (Some("migrate"), Some(command)) => Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!(
                "unknown migrate subcommand: {}",
                diagnostic_argument(command)
            ),
        )),
        (Some("migrate"), None) => Err(missing("migrate subcommand")),
        (Some(command), _) => Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("unknown command: {}", diagnostic_argument(command)),
        )),
        (None, _) => Err(missing("command (try --help)")),
    }
}

fn doctor(json_output: bool, show_startup: bool) -> io::Result<()> {
    let mut report = doctor_report();
    let startup = show_startup.then(startup_report);
    if let Some(startup) = &startup {
        report["ok"] = json!(report["ok"] == true && startup["ok"] == true);
        insert_value(&mut report, "startup", startup.clone());
    }
    if json_output {
        println!("{}", to_string_pretty(&report).map_err(json_error)?);
    } else {
        println!("kepik doctor — read-only");
        println!("  runtime: rust");
        println!("  version: {MANIFEST_VERSION}");
        println!("  protocol: {PROTOCOL}");
        println!(
            "  state root: {}",
            report["kepik_home"].as_str().unwrap_or_default()
        );
        println!(
            "  sessions: {}",
            if report["sessions_exists"].as_bool().unwrap_or(false) {
                "present"
            } else {
                "missing"
            }
        );
        println!(
            "  native staging: {}",
            if report["native_staged"].as_bool().unwrap_or(false) {
                "present (not live authority)"
            } else {
                "absent"
            }
        );
        println!(
            "  staged sessions: {} ({} verified, {} need attention)",
            report["staged_inspection"]["session_count"],
            report["staged_inspection"]["valid_session_count"],
            report["staged_inspection"]["failed_session_count"]
        );
        println!("  python required: no");
        println!("  state mutated: no");
    }
    let refused = refused_flags(&report["feature_flags"]).collect::<Vec<_>>();
    if refused.is_empty() && startup.as_ref().is_none_or(|value| value["ok"] == true) {
        return Ok(());
    }
    if refused.is_empty() {
        return Err(startup_configuration_error(&report["startup"]));
    }
    Err(usage_error(format!(
        "invalid or unsupported configuration: {} (see doctor --json)",
        refused.join(", ")
    )))
}

fn status(json_output: bool) -> io::Result<()> {
    let report = startup_report();
    if json_output {
        println!("{}", to_string_pretty(&report).map_err(json_error)?);
    } else {
        println!("kepik status — read-only");
        println!("  approval timeout: {} s", report["approval_timeout_s"]);
        println!(
            "  effects posture: {}",
            report["effects_posture"].as_str().unwrap_or("unknown")
        );
        println!(
            "  DeepThink: {}",
            report["deepthink"].as_str().unwrap_or("unknown")
        );
        println!(
            "  model: {} ({})",
            report["model"].as_str().unwrap_or("unknown"),
            report["model_source"].as_str().unwrap_or("unknown")
        );
    }
    if report["ok"] == true {
        Ok(())
    } else {
        Err(startup_configuration_error(&report))
    }
}

fn startup_configuration_error(report: &Value) -> io::Error {
    let problems = report["configuration_errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("; ");
    usage_error(problems)
}

fn startup_report() -> Value {
    let approval = match env::var("KEPIK_APPROVAL_TIMEOUT_S") {
        Err(env::VarError::NotPresent) => Some(DEFAULT_APPROVAL_TIMEOUT_S),
        Ok(raw) => raw
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|value| APPROVAL_TIMEOUT_RANGE.contains(value)),
        Err(env::VarError::NotUnicode(_)) => None,
    };
    let mut errors = Vec::new();
    if approval.is_none() {
        errors.push("KEPIK_APPROVAL_TIMEOUT_S must be a whole number from 5 to 86400");
    }
    // The daemon flag is KEPIK_EFFECTS; the historical KEPIK_EFFECTS_POSTURE
    // spelling is not read there. `on` is always refused, `staged` without a
    // workspace is an incomplete request (reported, never implied live), and
    // any other value is a daemon startup error. `project` needs no workspace:
    // its capability root is the session directory Kepik is opened in.
    let effects = match env::var("KEPIK_EFFECTS") {
        Err(env::VarError::NotPresent) => "off",
        Ok(value) if value == "off" => "off",
        Ok(value) if value == "staged" => "staged",
        Ok(value) if value == "project" => "project",
        Ok(value) if value == "on" => {
            errors.push("KEPIK_EFFECTS=on is refused; use staged (disposable workspace, approval per write/edit) or project (launch directory, no per-write approval)");
            "refused"
        }
        Ok(_) | Err(env::VarError::NotUnicode(_)) => {
            errors.push("KEPIK_EFFECTS must be off, staged, project, or on");
            "invalid"
        }
    };
    let workspace = env::var_os("KEPIK_EFFECTS_WORKSPACE");
    match effects {
        "staged" if workspace.is_none() => {
            errors.push("KEPIK_EFFECTS=staged requires KEPIK_EFFECTS_WORKSPACE");
        }
        "off" if workspace.is_some() => {
            errors.push("KEPIK_EFFECTS_WORKSPACE requires KEPIK_EFFECTS=staged");
        }
        "project" if workspace.is_some() => {
            errors.push("KEPIK_EFFECTS_WORKSPACE is not used by KEPIK_EFFECTS=project");
        }
        _ => {}
    }
    if matches!(env::var_os("KEPIK_READ_ONLY_SLICE").as_deref(), Some(value) if value == "1")
        && matches!(effects, "staged" | "project")
    {
        errors.push(
            "KEPIK_READ_ONLY_SLICE=1 cannot be combined with a mutating KEPIK_EFFECTS posture",
        );
    }
    let effects = match env::var_os("KEPIK_EFFECTS_POSTURE") {
        // This spelling is not a daemon flag. Never present it as enabling effects.
        Some(value) if value == "on" => {
            errors.push("KEPIK_EFFECTS_POSTURE=on is refused; the daemon uses KEPIK_EFFECTS");
            "refused"
        }
        Some(_) => {
            errors.push("KEPIK_EFFECTS_POSTURE is unsupported; use KEPIK_EFFECTS");
            "invalid"
        }
        None => effects,
    };
    let deepthink = bool_flag_status("KEPIK_DEEPTHINK");
    if deepthink == "invalid" {
        errors.push("KEPIK_DEEPTHINK must be one of 0, 1, false, true, off, on");
    }
    if runtime_status() == "refused" {
        errors.push("KEPIK_RUNTIME only supports rust");
    }
    // This is the environment/built-in selection, not a live daemon query.
    // A daemon-owned settings.json may override it.
    let configured_model = env::var("KEPIK_MODEL").ok().filter(|model| {
        !model.trim().is_empty()
            && model.trim() != "default"
            && !model.chars().any(char::is_control)
    });
    let model = configured_model.as_deref().unwrap_or(DEFAULT_MODEL);
    json!({
        "schema": "kepik.cli.startup-status/1",
        "ok": errors.is_empty(),
        "configuration_errors": errors,
        "approval_timeout_s": approval,
        "effects_posture": effects,
        "effects_workspace_qualified": false,
        "deepthink": deepthink,
        "model": if secret_bearing(model) { "[REDACTED]" } else { model },
        "model_source": if configured_model.is_some() { "environment" } else { "built-in" },
        "state_mutated": false,
    })
}

fn secret_bearing(text: &str) -> bool {
    contains_secret_pattern(text) || redact_for_diagnostics(text) != text
}

fn print_launch(workspace: &Path) -> io::Result<()> {
    let workspace = validate_disposable_workspace(workspace)?;
    let workspace = workspace
        .to_str()
        .filter(|path| !path.chars().any(char::is_control) && !secret_bearing(path))
        .ok_or_else(|| usage_error("staged workspace path cannot be printed safely"))?;
    // A literal POSIX shell word, including paths with spaces or apostrophes.
    let workspace = format!("'{}'", workspace.replace('\'', "'\\''"));
    print!(
        r#"# Use a POSIX shell with kepik-daemon and kepik-tui on PATH.
# For model requests, replace the placeholder with your compatible provider URL:
# export KEPIK_BASE_URL=https://provider.example
# If required, export KEPIK_API_KEY privately. Daemon settings.json takes precedence.
# The loopback address below is only for the daemon and TUI to communicate.
# Terminal 1: start the daemon.
(
  cd -P {workspace} &&
  KEPIK_HOME="$(mktemp -d /var/tmp/kepik-state.XXXXXXXX)" &&
  export KEPIK_HOME &&
  KEPIK_EFFECTS=staged KEPIK_EFFECTS_WORKSPACE="$PWD" KEPIK_READ_ONLY_SLICE=0 \
    KEPIK_DAEMON_BIND=127.0.0.1:8791 kepik-daemon
)

# Terminal 2: once the daemon is ready, open the client in the same workspace.
(cd -P {workspace} && KEPIK_DAEMON_ENDPOINT=ws://127.0.0.1:8791 kepik-tui)
"#
    );
    Ok(())
}

fn print_project_launch() -> io::Result<()> {
    print!(
        r#"# Use a POSIX shell with kepik-daemon and kepik-tui on PATH.
# The project posture grants read/edit/write in the directory the daemon is
# started in, without per-write approval. Exec, network, and paths outside that
# directory stay refused; every effect keeps its durable receipt.
# For model requests, replace the placeholder with your compatible provider URL:
# export KEPIK_BASE_URL=https://provider.example
# If required, export KEPIK_API_KEY privately. Daemon settings.json takes precedence.
# The loopback address below is only for the daemon and TUI to communicate.
# Terminal 1: start the daemon inside the project you want Kepik to work on.
(
  cd -P "$PWD" &&
  KEPIK_HOME="$(mktemp -d /var/tmp/kepik-state.XXXXXXXX)" &&
  export KEPIK_HOME &&
  KEPIK_EFFECTS=project KEPIK_READ_ONLY_SLICE=0 \
    KEPIK_DAEMON_BIND=127.0.0.1:8791 kepik-daemon
)

# Terminal 2: once the daemon is ready, open the client in the same directory.
(cd -P "$PWD" && KEPIK_DAEMON_ENDPOINT=ws://127.0.0.1:8791 kepik-tui)
"#
    );
    Ok(())
}

#[derive(Debug)]
struct LaunchOptions {
    workspace: Option<PathBuf>,
    project: bool,
    read_only: bool,
    dry_run: bool,
    daemon_bin: PathBuf,
    tui_bin: PathBuf,
    bind: SocketAddr,
}

fn parse_launch_args(args: &mut impl Iterator<Item = String>) -> io::Result<LaunchOptions> {
    let mut workspace = None;
    let mut project = false;
    let mut read_only = false;
    let mut dry_run = false;
    let mut daemon_bin = PathBuf::from(format!("kepik-daemon{}", env::consts::EXE_SUFFIX));
    let mut tui_bin = PathBuf::from(format!("kepik-tui{}", env::consts::EXE_SUFFIX));
    let mut bind = DEFAULT_LAUNCH_BIND.to_owned();
    let mut seen = std::collections::HashSet::new();
    while let Some(arg) = args.next() {
        if !seen.insert(arg.clone()) {
            return Err(usage_error(format!(
                "duplicate launch option: {}",
                diagnostic_argument(&arg)
            )));
        }
        match arg.as_str() {
            "--project" => {
                if read_only || workspace.is_some() {
                    return Err(usage_error(
                        "choose only one of --project, --staged, and --read-only",
                    ));
                }
                project = true;
            }
            "--staged" => {
                if read_only || project || workspace.is_some() {
                    return Err(usage_error(
                        "choose only one of --project, --staged, and --read-only",
                    ));
                }
                workspace = Some(PathBuf::from(
                    args.next().ok_or_else(|| missing("staged workspace"))?,
                ));
            }
            "--read-only" => {
                if workspace.is_some() || project {
                    return Err(usage_error(
                        "choose only one of --project, --staged, and --read-only",
                    ));
                }
                read_only = true;
            }
            "--dry-run" | "--print" => dry_run = true,
            "--daemon-bin" => {
                daemon_bin =
                    PathBuf::from(args.next().ok_or_else(|| missing("daemon binary path"))?)
            }
            "--tui-bin" => {
                tui_bin = PathBuf::from(args.next().ok_or_else(|| missing("TUI binary path"))?)
            }
            "--bind" => {
                bind = args
                    .next()
                    .ok_or_else(|| missing("loopback bind address"))?
            }
            _ => {
                return Err(usage_error(format!(
                    "unexpected launch argument: {}",
                    diagnostic_argument(&arg)
                )))
            }
        }
    }
    let bind = bind
        .parse::<SocketAddr>()
        .map_err(|_| usage_error("--bind must be a loopback socket address"))?;
    if !matches!(bind.ip(), std::net::IpAddr::V4(address) if address == std::net::Ipv4Addr::LOCALHOST)
        && !matches!(bind.ip(), std::net::IpAddr::V6(address) if address == std::net::Ipv6Addr::LOCALHOST)
    {
        return Err(usage_error(
            "--bind must be exactly 127.0.0.1:<port> or [::1]:<port>",
        ));
    }
    if bind.port() == 0 {
        return Err(usage_error("--bind must use a nonzero port"));
    }
    let workspace = workspace
        .map(|path| validate_disposable_workspace(&path))
        .transpose()?;
    // No posture flag means the product default: the project Kepik is opened in.
    if workspace.is_none() && !read_only {
        project = true;
    }
    Ok(LaunchOptions {
        workspace,
        project,
        read_only,
        dry_run,
        daemon_bin,
        tui_bin,
        bind,
    })
}

fn launch(options: LaunchOptions) -> io::Result<()> {
    use std::io::Write as _;

    let endpoint = format!("ws://{}", options.bind);
    // The product default is the project posture (2026-12-10 decision): the
    // directory Kepik is launched from is granted for read/edit/write without
    // per-write approval. `--read-only` is the explicit no-effects opt-out and
    // `--staged` keeps the disposable-workspace, approval-per-effect posture.
    let effects = if options.workspace.is_some() {
        "staged"
    } else if options.read_only {
        "off"
    } else if options.project {
        "project"
    } else {
        return Err(usage_error("launch requires one effects posture"));
    };
    if options.dry_run {
        println!("Kepik launch plan (no processes started; no files changed)");
        println!("daemon binary: {}", diagnostic_path(&options.daemon_bin));
        println!("tui binary: {}", diagnostic_path(&options.tui_bin));
        println!("KEPIK_DAEMON_BIND={}", options.bind);
        println!("KEPIK_DAEMON_ENDPOINT={endpoint}");
        println!("KEPIK_EFFECTS={effects}");
        if let Some(workspace) = &options.workspace {
            println!("KEPIK_EFFECTS_WORKSPACE={}", diagnostic_path(workspace));
        }
        if options.project {
            println!(
                "project workspace: {}",
                std::env::current_dir()
                    .map(|cwd| diagnostic_path(&cwd))
                    .unwrap_or_else(|_| "<unresolved>".into())
            );
        }
        // The read-only tool slice is deliberately left disabled: enabling it
        // requires an explicit state root and is not part of this launcher.
        println!("KEPIK_READ_ONLY_SLICE=0");
        println!("KEPIK_BASE_URL: inherited from the environment (value redacted)");
        println!("KEPIK_API_KEY: inherited from the environment (value redacted)");
        return Ok(());
    }
    // Reliability preflight: report an occupied loopback address before either
    // child is spawned. Dry-run returned above and therefore never probes.
    preflight_launch_bind(options.bind)?;
    let mut daemon = std::process::Command::new(&options.daemon_bin);
    daemon
        .env("KEPIK_DAEMON_BIND", options.bind.to_string())
        .env("KEPIK_EFFECTS", effects)
        // The historical posture spelling is not a daemon flag; never inherit it.
        .env_remove("KEPIK_EFFECTS_POSTURE")
        .env_remove("KEPIK_EFFECTS_WORKSPACE")
        // The posture above owns the tool scope (read/write/edit); the legacy
        // read-only slice flag must not contradict it.
        .env("KEPIK_READ_ONLY_SLICE", "0");
    if let Some(workspace) = &options.workspace {
        daemon.env("KEPIK_EFFECTS_WORKSPACE", workspace);
        // Both children run inside the qualified disposable workspace, exactly
        // like the `print-launch` recipe: a capability root is the directory
        // the session is opened in, not only an environment value.
        daemon.current_dir(workspace);
    }
    let mut child = daemon.stderr(std::process::Stdio::piped()).spawn()?;
    let stderr = match DaemonStderr::start(&mut child) {
        Ok(stderr) => stderr,
        Err(error) => return finish_daemon_launch(&mut child, Err(error), None, false),
    };
    if let Err(error) = wait_for_daemon(&mut child, options.bind) {
        return finish_daemon_launch(&mut child, Err(error), Some(stderr), false);
    }
    let _ = writeln!(
        io::stderr().lock(),
        "kepik: daemon ready on {endpoint}; starting kepik-tui"
    );
    let mut tui = std::process::Command::new(&options.tui_bin);
    tui.env("KEPIK_DAEMON_ENDPOINT", &endpoint)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
    if let Some(workspace) = &options.workspace {
        tui.current_dir(workspace);
    }
    let tui_result = tui
        .status()
        .map_err(|error| {
            io::Error::new(error.kind(), format!("could not start kepik-tui: {error}"))
        })
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!("kepik-tui exited with {status}")))
            }
        });
    finish_daemon_launch(&mut child, tui_result, None, options.read_only)
}

fn finish_daemon_launch(
    child: &mut std::process::Child,
    result: io::Result<()>,
    stderr: Option<DaemonStderr>,
    allow_interrupt: bool,
) -> io::Result<()> {
    let cleanup = if allow_interrupt && result.is_ok() && try_interrupt_and_reap(child) {
        Ok(())
    } else {
        terminate_and_reap(child)
    };
    let result = match (result, cleanup) {
        (result, Ok(())) => result,
        (Ok(()), Err(cleanup)) => Err(io::Error::new(
            cleanup.kind(),
            format!("could not stop and reap kepik-daemon: {cleanup}"),
        )),
        (Err(error), Err(cleanup)) => Err(io::Error::new(
            error.kind(),
            format!("{error}; could not stop and reap kepik-daemon: {cleanup}"),
        )),
    };
    match stderr {
        Some(stderr) => result.map_err(|error| stderr.with_diagnostics(error)),
        None => result,
    }
}

/// Fail closed, before either child starts, when the selected loopback address
/// is already occupied. The probe is a plain exclusive `TcpListener::bind`
/// with no extra socket options (in particular no `SO_REUSEPORT`), so a normal
/// listening process on that address makes it fail with `AddrInUse` — the same
/// ordinary operation the daemon performs at startup.
///
/// This preflight is NOT child identity verification and does NOT eliminate
/// the bind race: it proves only that the bind succeeded at this instant, and
/// the probe is released before the daemon spawns. It cannot tell the existing
/// readiness check who owns the address after that. Dry-run never probes.
///
/// The returned message is classified, never the raw OS string, and names the
/// numeric loopback address only, so it stays redaction-safe and actionable.
fn preflight_launch_bind(bind: SocketAddr) -> io::Result<()> {
    let probe = std::net::TcpListener::bind(bind).map_err(|error| {
        let reason = match error.kind() {
            ErrorKind::AddrInUse => "is already in use",
            ErrorKind::PermissionDenied => "is not permitted",
            _ => "is not available",
        };
        io::Error::new(
            error.kind(),
            format!(
                "cannot launch: loopback address {bind} {reason}; choose a free loopback address with --bind"
            ),
        )
    })?;
    // Release the probe before spawning so the daemon can bind the same
    // address. This release is exactly where the remaining bind race lives.
    drop(probe);
    Ok(())
}

fn wait_for_daemon(child: &mut std::process::Child, bind: SocketAddr) -> io::Result<()> {
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("could not check kepik-daemon during startup: {error}"),
            )
        })? {
            return Err(io::Error::other(format!(
                "daemon exited before becoming ready ({status})"
            )));
        }
        if std::net::TcpStream::connect_timeout(&bind, std::time::Duration::from_millis(100))
            .is_ok()
        {
            return Ok(());
        }
        if start.elapsed() >= DAEMON_READY_TIMEOUT {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                format!(
                    "daemon did not bind its loopback endpoint before the startup timeout ({bind})"
                ),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// Give the daemon a short chance to drain without waiting for its full drain
/// timeout. Success here means only that the owned child was reaped, not that
/// the daemon exited cleanly.
#[cfg(unix)]
fn try_interrupt_and_reap(child: &mut std::process::Child) -> bool {
    use rustix::process::{kill_process, Pid, Signal};
    use std::time::{Duration, Instant};

    const GRACE: Duration = Duration::from_secs(1);
    const POLL: Duration = Duration::from_millis(25);

    match child.try_wait() {
        Ok(Some(_)) => return true,
        Err(_) => return false,
        Ok(None) => {}
    }
    // This launcher is the only waiter for its child. If the child exits
    // between try_wait and SIGINT, its unreaped PID cannot be reused.
    if kill_process(Pid::from_child(child), Signal::INT).is_err() {
        return false;
    }
    let deadline = Instant::now() + GRACE;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Err(_) => return false,
            Ok(None) => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(remaining.min(POLL));
    }
}

#[cfg(not(unix))]
fn try_interrupt_and_reap(_child: &mut std::process::Child) -> bool {
    // No portable equivalent to sending SIGINT to just this child.
    false
}

fn terminate_and_reap(child: &mut std::process::Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    if let Err(error) = child.kill() {
        // Exit can race with kill. Recheck, but don't wait on a still-live child.
        return match child.try_wait() {
            Ok(Some(_)) => Ok(()),
            _ => Err(error),
        };
    }
    child.wait().map(|_| ())
}

struct DaemonStderr {
    tail: std::sync::Arc<std::sync::Mutex<DaemonStderrTail>>,
    eof: std::sync::mpsc::Receiver<()>,
}

impl DaemonStderr {
    fn start(child: &mut std::process::Child) -> io::Result<Self> {
        use std::sync::{mpsc, Arc, Mutex};

        let mut pipe = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("kepik-daemon stderr pipe is unavailable"))?;
        let tail = Arc::new(Mutex::new(DaemonStderrTail::default()));
        let reader_tail = Arc::clone(&tail);
        let (done, eof) = mpsc::channel();
        // Drain continuously, but don't retain a join handle: another process
        // can hold the pipe open even after the launcher reaps its own child.
        let _reader = std::thread::Builder::new()
            .spawn(move || {
                let mut chunk = [0_u8; 4096];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) => {
                            let _ = done.send(());
                            break;
                        }
                        Ok(count) => {
                            let Ok(mut tail) = reader_tail.lock() else {
                                break;
                            };
                            tail.push(&chunk[..count]);
                        }
                        Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            })
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("could not start kepik-daemon stderr capture: {error}"),
                )
            })?;
        Ok(Self { tail, eof })
    }

    fn with_diagnostics(self, error: io::Error) -> io::Error {
        // Normally the child has closed the pipe. Allow a short drain window
        // so a fast exit doesn't lose its last writes, then take what is available.
        let drained = self
            .eof
            .recv_timeout(std::time::Duration::from_millis(200))
            .is_ok();
        let detail = match self.tail.try_lock() {
            Ok(tail) => String::from_utf8_lossy(tail.diagnostic_bytes(drained)).into_owned(),
            Err(_) => return error,
        };
        let detail = redact_for_diagnostics(detail.trim());
        let detail = detail
            .lines()
            .map(|line| {
                // Omit path-bearing lines wholesale: paths can contain spaces.
                if line.contains(['/', '\\']) || line.chars().any(char::is_control) {
                    "[redacted daemon stderr line]"
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        if detail.is_empty() {
            error
        } else {
            io::Error::new(error.kind(), format!("{error}: {detail}"))
        }
    }
}

#[derive(Default)]
struct DaemonStderrTail {
    bytes: Vec<u8>,
    starts_mid_line: bool,
}

impl DaemonStderrTail {
    fn push(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
        if self.bytes.len() > STDERR_CAPTURE_LIMIT {
            let excess = self.bytes.len() - STDERR_CAPTURE_LIMIT;
            self.starts_mid_line = self.bytes[excess - 1] != b'\n';
            self.bytes.drain(..excess);
        }
    }

    fn diagnostic_bytes(&self, drained: bool) -> &[u8] {
        // Do not present fragments whose redaction context may be missing.
        let mut bytes = self.bytes.as_slice();
        if self.starts_mid_line {
            let start = bytes
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or(bytes.len(), |index| index + 1);
            bytes = &bytes[start..];
        }
        if !drained {
            let end = bytes
                .iter()
                .rposition(|&byte| byte == b'\n')
                .map_or(0, |index| index + 1);
            bytes = &bytes[..end];
        }
        bytes
    }
}

fn validate_disposable_workspace(workspace: &Path) -> io::Result<PathBuf> {
    if !workspace.is_absolute() {
        return Err(usage_error("staged workspace must be an absolute path"));
    }
    if has_legacy_component(workspace) {
        return Err(usage_error(
            "staged workspace must not be ~/.kern or its descendants",
        ));
    }
    let resolved = std::fs::canonicalize(workspace)
        .map_err(|_| usage_error("staged workspace must be an existing, accessible directory"))?;
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .and_then(|path| std::fs::canonicalize(path).ok())
        .ok_or_else(|| {
            usage_error("an accessible absolute HOME is required to validate a staged workspace")
        })?;
    if has_legacy_component(&resolved)
        || std::fs::canonicalize(home.join(".kern"))
            .is_ok_and(|legacy| paths_overlap(&resolved, &legacy))
    {
        return Err(usage_error("staged workspace must not overlap ~/.kern"));
    }
    if paths_overlap(&resolved, &home) {
        return Err(usage_error(
            "staged workspace must not overlap the user's home directory",
        ));
    }
    if let Some(state) = env::var_os("KEPIK_HOME").map(PathBuf::from) {
        // The state root may not exist yet: resolve its existing ancestors so
        // a symlink alias cannot hide an overlap with the workspace.
        let state = resolve_existing_prefix(&state)
            .ok_or_else(|| usage_error("KEPIK_HOME cannot be resolved safely"))?;
        if paths_overlap(&resolved, &state) {
            return Err(usage_error("staged workspace must not overlap KEPIK_HOME"));
        }
    }
    for ancestor in resolved.ancestors() {
        match std::fs::symlink_metadata(ancestor.join(".git")) {
            Ok(_) => {
                return Err(usage_error(
                    "staged workspace must not be inside a Git repository",
                ))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => {
                return Err(usage_error(
                    "could not check staged workspace for a Git repository",
                ))
            }
        }
    }
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if std::fs::canonicalize(repository).is_ok_and(|root| paths_overlap(&resolved, &root)) {
        return Err(usage_error(
            "staged workspace must not overlap the Kepik repository",
        ));
    }
    let mut entries = std::fs::read_dir(&resolved)
        .map_err(|_| usage_error("staged workspace must be an accessible directory"))?;
    if entries.next().is_some() {
        return Err(usage_error("staged workspace must be empty"));
    }
    Ok(resolved)
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

/// Canonicalize the deepest existing ancestor and re-append the missing tail.
/// Read-only: never creates the target directory.
fn resolve_existing_prefix(path: &Path) -> Option<PathBuf> {
    let mut ancestor = path;
    loop {
        if let Ok(canonical) = std::fs::canonicalize(ancestor) {
            return Some(canonical.join(path.strip_prefix(ancestor).ok()?));
        }
        ancestor = ancestor.parent()?;
    }
}

fn has_legacy_component(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::Normal(name) if name == ".kern"))
}

fn native_state_root() -> PathBuf {
    if let Some(home) = env::var_os("KEPIK_HOME") {
        return PathBuf::from(home);
    }
    if let Some(home) = env::var_os("HOME") {
        return PathBuf::from(home).join(".kepik");
    }
    #[cfg(windows)]
    if let Some(profile) = env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join(".kepik");
    }
    PathBuf::new()
}

fn doctor_report() -> serde_json::Value {
    let root = native_state_root();
    let home_status = kern_home_flag_status(&root, kern_home_is_legacy(&root));
    let inspect_root = !matches!(home_status, "invalid" | "legacy-refused");
    let sessions = root.join("sessions");
    // Do not treat a symlinked sessions directory as staged native state.
    let sessions_exists = inspect_root
        && std::fs::symlink_metadata(&sessions).is_ok_and(|metadata| metadata.is_dir());
    let staging_manifest = root.join("MIGRATION.json");
    let native_staged = inspect_root
        && std::fs::symlink_metadata(&staging_manifest).is_ok_and(|metadata| metadata.is_file());
    let staged_inspection = staged_root_summary(
        sessions_exists.then_some(sessions.as_path()),
        DEFAULT_TAIL_LIMIT,
    );
    let pending_restore_intents = if sessions_exists {
        std::fs::read_dir(&sessions)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_type()
                    .map(|file_type| file_type.is_dir())
                    .unwrap_or(false)
                    && entry.path().join(".restore-intent.json").is_file()
            })
            .count()
    } else {
        0
    };
    let feature_flags = json!({
        "KEPIK_CONTEXT_SPINE": context_spine_flag_status(),
        "KEPIK_DEEPTHINK": bool_flag_status("KEPIK_DEEPTHINK"),
        "KEPIK_DEEPTHINK_EFFORT": deepthink_effort_status(),
        "KEPIK_EFFECTS": effects_posture_status(),
        "KEPIK_EFFECTS_POSTURE": if env::var_os("KEPIK_EFFECTS_POSTURE").is_some() { "unsupported" } else { "unset" },
        "KEPIK_READ_ONLY_SLICE": read_only_slice_status(),
        "KEPIK_TOOLS": tools_status(),
        "KEPIK_REVIEW": review_status(),
        "KEPIK_RUNTIME": runtime_status(),
        "KEPIK_BWRAP": bwrap_status(),
        "KEPIK_HOME": home_status,
        "max_output_tokens": if inspect_root { output_token_setting(&root) } else { Value::Null },
    });
    serde_json::json!({
        "ok": sessions_exists && !has_refused_flags(&feature_flags),
        "runtime": "rust",
        "rust_version": MANIFEST_VERSION,
        "protocol": PROTOCOL,
        "schema_version": SCHEMA_VERSION,
        "version_manifest": version_manifest(),
        "kepik_home": diagnostic_path(&root),
        "kepik_home_exists": root.is_absolute() && root.is_dir(),
        "sessions_exists": sessions_exists,
        "native_staged": native_staged,
        "native_staging_manifest": diagnostic_path(&staging_manifest),
        "native_live_authority": false,
        "canonical_journal_contract": STORAGE_CONTRACT,
        "native_journal_role": NATIVE_JOURNAL_ROLE,
        "pending_restore_intents": pending_restore_intents,
        "restore_recovery_required": pending_restore_intents > 0,
        "staged_inspection": staged_inspection,
        "daemon_endpoint": daemon_endpoint_diagnostic(),
        "python_required": false,
        // F6a3: truthful read-only feature-flags report. Never mutates state;
        // the flag itself is parsed exactly like the engine's construction
        // boundary (`ContextSpineConfig`), so `on`/`off`/`invalid` here always
        // matches what a freshly constructed engine would see.
        "feature_flags": feature_flags,
        "state_mutated": false,
    })
}

/// Additive CLI fields preserve the existing core verification report.
fn insert_value(object: &mut Value, key: &str, value: Value) {
    if let Value::Object(map) = object {
        map.insert(key.into(), value);
    }
}

fn parse_journal_inspect_args(
    args: &mut impl Iterator<Item = String>,
) -> io::Result<(usize, String)> {
    let mut tail_limit = DEFAULT_TAIL_LIMIT;
    let mut tail_seen = false;
    let mut positional = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--tail" {
            // A repeated `--tail` is ambiguous (last-wins would silently ignore
            // the first); it is a usage error like a duplicate `--apply`.
            if tail_seen {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "duplicate argument: --tail",
                ));
            }
            tail_seen = true;
            let value = args.next().ok_or_else(|| missing("tail limit"))?;
            tail_limit = value.parse().map_err(|_| {
                io::Error::new(ErrorKind::InvalidInput, "tail limit must be an integer")
            })?;
            if !(1..=MAX_TAIL_LIMIT).contains(&tail_limit) {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("tail limit must be between 1 and {MAX_TAIL_LIMIT}"),
                ));
            }
        } else if arg.starts_with('-') {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("unexpected argument: {}", diagnostic_argument(&arg)),
            ));
        } else {
            positional.push(arg);
        }
    }
    if positional.len() != 1 {
        return Err(if positional.is_empty() {
            missing("native session directory")
        } else {
            io::Error::new(
                ErrorKind::InvalidInput,
                format!(
                    "unexpected argument: {}",
                    diagnostic_argument(&positional[1])
                ),
            )
        });
    }
    Ok((tail_limit, positional.remove(0)))
}

/// Read-only inventory of every staged session under `<root>/sessions`.
/// A missing root yields an empty inventory; diagnostics never create it.
fn inspect_native_root(root: &Path, tail_limit: usize) -> Value {
    staged_root_summary(Some(&root.join("sessions")), tail_limit)
}

fn staged_root_summary(sessions_path: Option<&Path>, tail_limit: usize) -> Value {
    let mut sessions = Vec::new();
    let mut valid_session_count = 0usize;
    let mut failed_session_count = 0usize;
    if let Some(entries) = sessions_path.and_then(|path| std::fs::read_dir(path).ok()) {
        for entry in entries.filter_map(Result::ok) {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let report = inspect_staged_session(&entry.path(), tail_limit);
            if report["ok"].as_bool() == Some(true) {
                valid_session_count += 1;
            } else {
                failed_session_count += 1;
            }
            sessions.push(report);
        }
    }
    sessions.sort_by(|left, right| {
        left["session_id"]
            .as_str()
            .cmp(&right["session_id"].as_str())
    });
    json!({
        "schema": "kepik.cli.staged-root-inspection/1",
        "session_count": sessions.len(),
        "valid_session_count": valid_session_count,
        "failed_session_count": failed_session_count,
        "sessions": sessions,
        "tail_limit": tail_limit,
        "native_live_authority": false,
        "state_mutated": false,
    })
}

/// Open one staged journal and project its bounded event tail and receipt
/// linkage. NativeJournal::open is itself read-only and validates the file.
fn inspect_staged_session(session: &Path, tail_limit: usize) -> Value {
    let session_id = session
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let base = json!({
        "schema": "kepik.cli.staged-session-inspection/1",
        "session_id": session_id,
        "native_live_authority": false,
        "state_mutated": false,
    });
    let journal_path = session.join("events.jsonl");
    let journal = match kepik_core::NativeJournal::open(&journal_path) {
        Ok(journal) => journal,
        Err(error) => {
            return merge(
                base,
                json!({"ok": false, "error": error_text(&error), "journal_tail": null, "receipt_verification": null}),
            );
        }
    };
    let events = journal.events();
    // A torn or unreadable tail can hide receipts, so a parse that only saw a
    // valid prefix must never claim receipt verification. Likewise a completed
    // parse whose receipts are unpaired or malformed is not a verified session.
    let journal_valid = journal.warnings().is_empty();
    let mut receipts = receipt_summary(events);
    if !journal_valid {
        receipts["valid"] = json!(false);
    }
    let receipts_valid = receipts["valid"] == true;
    merge(
        base,
        json!({
            "ok": journal_valid && receipts_valid,
            "error": if journal_valid {
                Value::Null
            } else {
                json!(journal
                    .warnings()
                    .iter()
                    .map(|warning| redact_for_diagnostics(warning))
                    .collect::<Vec<_>>())
            },
            "journal_tail": journal_tail(events, tail_limit),
            "receipt_verification": receipts,
        }),
    )
}

fn error_text(error: &io::Error) -> Value {
    // A decode error can include arbitrary journal values. Report only its class.
    json!(format!("could not read native journal: {}", error.kind()))
}

fn merge(mut base: Value, extra: Value) -> Value {
    if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
        base.extend(extra);
    }
    base
}

/// Keep the tail bounded and expose deterministic count maps for scripts.
fn journal_tail(events: &[kepik_core::NativeEvent], tail_limit: usize) -> Value {
    let mut kind_counts = BTreeMap::<String, usize>::new();
    for event in events {
        *kind_counts.entry(event.kind.clone()).or_default() += 1;
    }
    let start = events.len().saturating_sub(tail_limit);
    let tail = &events[start..];
    let mut tail_kind_counts = BTreeMap::<String, usize>::new();
    let event_values = tail.iter().map(|event| {
        *tail_kind_counts.entry(event.kind.clone()).or_default() += 1;
        json!({"seq": event.seq, "event_id": event.event_id, "ts": event.ts, "kind": event.kind})
    }).collect::<Vec<_>>();
    json!({
        "schema": "kepik.cli.journal-tail-summary/1",
        "event_count": events.len(),
        "tail_limit": tail_limit,
        "tail_event_count": tail.len(),
        "kind_counts": kind_counts,
        "tail_kind_counts": tail_kind_counts,
        "events": event_values,
    })
}

/// Verify durable linkage, not tool success, file contents, or undo safety.
/// Every receipt row is counted, including malformed and unpaired rows.
fn receipt_summary(events: &[kepik_core::NativeEvent]) -> Value {
    let mut actions = HashMap::<&str, Vec<&kepik_core::NativeEvent>>::new();
    let mut results = HashMap::<&str, Vec<&kepik_core::NativeEvent>>::new();
    let mut action_count = 0;
    let mut result_count = 0;
    let mut identity_mismatch_count = 0;
    let mut denied_or_rejected_count = 0;
    let mut uncertain_count = 0;
    for event in events {
        let rows = match event.kind.as_str() {
            "action" => {
                action_count += 1;
                &mut actions
            }
            "tool_result" => {
                result_count += 1;
                let status = event
                    .payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if matches!(status, "denied" | "rejected" | "not_executed" | "aborted") {
                    denied_or_rejected_count += 1;
                }
                if !settled_receipt_status(status) {
                    uncertain_count += 1;
                }
                &mut results
            }
            _ => continue,
        };
        match nonempty_string(&event.payload, "call_id") {
            Some(call_id) => rows.entry(call_id).or_default().push(event),
            None => identity_mismatch_count += 1,
        }
    }
    let duplicate_action_count = actions
        .values()
        .map(|rows| rows.len().saturating_sub(1))
        .sum::<usize>();
    let duplicate_result_count = results
        .values()
        .map(|rows| rows.len().saturating_sub(1))
        .sum::<usize>();
    let mut verified_count = 0;
    let mut missing_result_count = 0;
    let mut orphan_result_count = 0;
    for (call_id, action_rows) in &actions {
        let Some(result_rows) = results.get(call_id) else {
            missing_result_count += action_rows.len();
            continue;
        };
        if action_rows.len() != 1 || result_rows.len() != 1 {
            continue;
        }
        let action = action_rows[0];
        let result = result_rows[0];
        let expected_link = format!("ev:{}", action.seq);
        let action_tool = nonempty_string(&action.payload, "tool")
            .or_else(|| nonempty_string(&action.payload, "name"));
        let result_tool = nonempty_string(&result.payload, "tool")
            .or_else(|| nonempty_string(&result.payload, "name"));
        let identity_matches = result.seq > action.seq
            && action_tool.is_some()
            && action_tool == result_tool
            && nonempty_string(&result.payload, "action_id") == Some(expected_link.as_str());
        if !identity_matches {
            identity_mismatch_count += 1;
        } else if settled_receipt_status(
            result
                .payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ) {
            verified_count += 1;
        }
    }
    for (call_id, receipts) in &results {
        if actions.contains_key(call_id) {
            continue;
        }
        for result in receipts {
            // Pre-dispatch denials legitimately have no action. Never accept
            // an executed orphan, or an unbound result that claims success.
            let payload = &result.payload;
            let status = payload.get("status").and_then(Value::as_str).unwrap_or("");
            let hash = payload
                .get("args_hash")
                .or_else(|| payload.get("meta").and_then(|meta| meta.get("args_hash")))
                .and_then(Value::as_str);
            let refusal = matches!(status, "denied" | "rejected" | "not_executed" | "aborted")
                && payload.get("executed").and_then(Value::as_bool) == Some(false)
                && payload.get("action_id").is_none_or(Value::is_null)
                && nonempty_string(payload, "tool").is_some()
                && hash.is_some_and(|value| value.starts_with("sha256:") && value.len() > 7)
                && receipts.len() == 1;
            if refusal {
                verified_count += 1;
            } else {
                orphan_result_count += 1;
            }
        }
    }
    let valid = duplicate_action_count == 0
        && duplicate_result_count == 0
        && missing_result_count == 0
        && orphan_result_count == 0
        && identity_mismatch_count == 0
        && uncertain_count == 0;
    json!({
        "schema": "kepik.cli.receipt-verification-summary/1",
        "action_count": action_count,
        "result_count": result_count,
        "verified_count": verified_count,
        "missing_result_count": missing_result_count,
        "orphan_result_count": orphan_result_count,
        "duplicate_action_count": duplicate_action_count,
        "duplicate_result_count": duplicate_result_count,
        "identity_mismatch_count": identity_mismatch_count,
        "denied_or_rejected_count": denied_or_rejected_count,
        "uncertain_count": uncertain_count,
        "valid": valid,
    })
}

fn nonempty_string<'a>(payload: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn settled_receipt_status(status: &str) -> bool {
    use kepik_core::ToolStatus;
    matches!(
        serde_json::from_value::<ToolStatus>(json!(status)),
        Ok(ToolStatus::Succeeded
            | ToolStatus::BenignNoMatch
            | ToolStatus::Failed
            | ToolStatus::Denied
            | ToolStatus::Rejected
            | ToolStatus::Cached
            | ToolStatus::DryRun
            | ToolStatus::NotStarted
            | ToolStatus::Aborted
            | ToolStatus::NotExecuted)
    )
}

/// "on" | "off" | "invalid" for `KEPIK_CONTEXT_SPINE` (F6a3). The same
/// flag parser as the engine construction boundary.
fn context_spine_flag_status() -> &'static str {
    match kepik_core::engine::context_pipeline::ContextSpineConfig::from_env() {
        Ok(config) if config.enabled => "on",
        Ok(_) => "off",
        Err(_) => "invalid",
    }
}

/// "on" | "off" | "invalid" for `KEPIK_DEEPTHINK`, using the daemon's startup
/// vocabulary (`0|false|off`, `1|true|on`). Unset is off; any other value is
/// a startup error there, so it is reported invalid, never coerced.
/// Diagnostic values are classifications, never untrusted environment payloads.
/// A configured bubblewrap binary is only a presence check, not a qualified
/// sandbox and never enables an effect in the CLI.
fn bwrap_status() -> &'static str {
    if let Some(configured) = env::var_os("KEPIK_BWRAP") {
        return if Path::new(&configured).is_file() {
            "binary-present-unqualified"
        } else {
            "configured-unavailable"
        };
    }
    let on_path = env::var_os("PATH").is_some_and(|path| {
        env::split_paths(&path)
            .map(|directory| directory.join("bwrap"))
            .any(|candidate| candidate.is_file())
    });
    if on_path {
        "binary-present-unqualified"
    } else {
        "not-configured"
    }
}

/// The daemon's effects startup flag is KEPIK_EFFECTS, not the historical
/// KEPIK_EFFECTS_POSTURE spelling. `on` is recognized but always refused there.
fn effects_posture_status() -> &'static str {
    let read_only =
        matches!(env::var_os("KEPIK_READ_ONLY_SLICE").as_deref(), Some(value) if value == "1");
    match env::var_os("KEPIK_EFFECTS") {
        None => "off",
        Some(value) if value == "off" => "off",
        // The daemon refuses staged without a workspace and refuses it when
        // the read-only slice is also on. Report the conflict, never imply
        // that staged effects are live.
        Some(value) if value == "staged" && read_only => "refused",
        Some(value) if value == "staged" && env::var_os("KEPIK_EFFECTS_WORKSPACE").is_none() => {
            "refused"
        }
        Some(value) if value == "staged" => "staged-requested-unverified",
        // The project posture takes its root from each session workspace, so
        // it has no startup workspace to verify here.
        Some(value) if value == "project" && read_only => "refused",
        Some(value) if value == "project" && env::var_os("KEPIK_EFFECTS_WORKSPACE").is_some() => {
            "refused"
        }
        Some(value) if value == "project" => "project-requested",
        Some(value) if value == "on" => "refused",
        Some(_) => "invalid",
    }
}

fn bool_flag_status(name: &str) -> &'static str {
    match env::var(name) {
        Err(env::VarError::NotPresent) => "off",
        Err(env::VarError::NotUnicode(_)) => "invalid",
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "0" | "false" | "off" => "off",
            "1" | "true" | "on" => "on",
            _ => "invalid",
        },
    }
}

/// Effective tool posture: `read` is the default, `off` restores the
/// rejecting host, and any other value refuses daemon startup.
/// Completion review: off by default; any non-bool value refuses startup.
fn review_status() -> &'static str {
    match env::var("KEPIK_REVIEW") {
        Err(env::VarError::NotPresent) => "off",
        Err(env::VarError::NotUnicode(_)) => "invalid",
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "0" | "false" | "off" => "off",
            "1" | "true" | "on" => "on",
            _ => "invalid",
        },
    }
}

fn tools_status() -> &'static str {
    match env::var_os("KEPIK_TOOLS") {
        None => "read",
        Some(value) => match value.to_str().map(str::to_ascii_lowercase).as_deref() {
            Some("read" | "read-only" | "readonly") => "read",
            Some("off" | "none") => "off",
            _ => "invalid",
        },
    }
}

fn read_only_slice_status() -> &'static str {
    match env::var_os("KEPIK_READ_ONLY_SLICE") {
        None => "off",
        Some(value) if value == "0" => "off",
        Some(value) if value == "1" && env::var_os("KEPIK_HOME").is_some() => "on",
        _ => "invalid",
    }
}

fn deepthink_effort_status() -> &'static str {
    match env::var("KEPIK_DEEPTHINK_EFFORT") {
        Err(env::VarError::NotPresent) => "D0",
        Err(env::VarError::NotUnicode(_)) => "invalid",
        Ok(value) => match value.trim().to_ascii_uppercase().as_str() {
            "D0" | "0" => "D0",
            "D1" | "1" => "D1",
            "D2" | "2" => "D2",
            "D3" | "3" => "D3",
            _ => "invalid",
        },
    }
}

/// The native daemon refuses legacy `~/.kern`, including descendants and
/// symlink aliases. This is an inspection only: never canonicalize an absent
/// state directory into a new one or write a marker.
fn kern_home_is_legacy(root: &Path) -> bool {
    if has_legacy_component(root) {
        return true;
    }
    let Some(home) = env::var_os("HOME") else {
        return false;
    };
    let legacy = Path::new(&home).join(".kern");
    match (std::fs::canonicalize(root), std::fs::canonicalize(legacy)) {
        (Ok(root), Ok(legacy)) => root.starts_with(legacy),
        _ => false,
    }
}

fn kern_home_flag_status(root: &Path, legacy: bool) -> &'static str {
    if legacy {
        "legacy-refused"
    } else if !root.is_absolute() || root.as_os_str().is_empty() {
        "invalid"
    } else if env::var_os("KEPIK_HOME").is_some() {
        "explicit-native-staged-only"
    } else {
        "default-native-staged-only"
    }
}

/// Report the source of the configured cap before provider-specific limits.
/// The file is read only if it is a regular file, and its contents stay private.
fn output_token_setting(root: &Path) -> Value {
    let (status, settings) = read_cap_settings(&root.join("settings.json"));
    let environment_cap = env::var("KEPIK_MAX_OUTPUT_TOKENS")
        .ok()
        .and_then(|value| parse_max_output_tokens(&value));
    let source = match (status, settings, environment_cap) {
        (_, Some(_), _) => "settings.json",
        ("oversized" | "unreadable", _, _) => "undetermined",
        (_, _, Some(_)) => "environment",
        _ => "provider-default",
    };
    json!({"status": status, "source": source})
}

fn read_cap_settings(path: &Path) -> (&'static str, Option<u64>) {
    const LIMIT: u64 = 1024 * 1024;
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= LIMIT => {}
        Ok(metadata) if metadata.is_file() => return ("oversized", None),
        Err(error) if error.kind() == ErrorKind::NotFound => return ("absent", None),
        _ => return ("unreadable", None),
    }
    let mut raw = Vec::new();
    if std::fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut raw))
        .is_err()
    {
        return ("unreadable", None);
    }
    if raw.len() as u64 > LIMIT {
        return ("oversized", None);
    }
    let Ok(Value::Object(settings)) = serde_json::from_slice(&raw) else {
        return ("malformed", None);
    };
    (
        "present",
        settings
            .get("KEPIK_MAX_OUTPUT_TOKENS")
            .and_then(parse_max_output_tokens_value),
    )
}

/// The engine's own cap parser, so `source` is authoritative, never guessed.
fn parse_max_output_tokens(raw: &str) -> Option<u64> {
    let value = raw.trim().parse::<i64>().ok()?;
    if value <= 0 {
        return None;
    }
    Some((value as u64).max(256))
}

/// JSON number or numeric string; booleans, floats, arrays and objects are not
/// a cap (mirrors the engine's `parse_max_output_tokens_value`).
fn parse_max_output_tokens_value(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number
            .as_u64()
            .filter(|value| *value > 0)
            .map(|value| value.max(256)),
        Value::String(text) => parse_max_output_tokens(text),
        _ => None,
    }
}

/// `KEPIK_RUNTIME` supports only `rust`; anything else is a refused value.
/// `python` and `auto` are the documented refusal cases (§3.4).
fn runtime_status() -> &'static str {
    match env::var("KEPIK_RUNTIME") {
        Err(env::VarError::NotPresent) => "unset",
        Ok(value) if value.trim() == "rust" => "rust",
        Ok(_) => "refused",
        Err(env::VarError::NotUnicode(_)) => "refused",
    }
}

/// Diagnostic argument echo: never re-emit a possible credential from an
/// unexpected positional. Sanitized to a shape, not the literal.
fn diagnostic_argument(value: &str) -> String {
    redact_for_diagnostics(value)
}

/// Local path echo: a path is not a secret, but a path that the redactor
/// classifies as secret-bearing must not reach stdout verbatim.
fn diagnostic_path(path: &Path) -> String {
    redact_for_diagnostics(&path.to_string_lossy())
}

/// Only display a numeric WebSocket origin. Userinfo, hostnames, paths,
/// query strings and fragments may contain credentials of any shape.
fn daemon_endpoint_diagnostic() -> String {
    match env::var("KEPIK_DAEMON_ENDPOINT") {
        Err(env::VarError::NotPresent) => "ws://127.0.0.1:8791".into(),
        Ok(endpoint) => {
            let origin = endpoint.split_once("://").and_then(|(scheme, rest)| {
                if !matches!(scheme, "ws" | "wss") {
                    return None;
                }
                let authority = rest.split(['/', '?', '#']).next()?;
                let address = authority.parse::<SocketAddr>().ok()?;
                Some(format!("{scheme}://{address}"))
            });
            origin.unwrap_or_else(|| "[REDACTED]".into())
        }
        Err(env::VarError::NotUnicode(_)) => "[REDACTED]".into(),
    }
}

/// Fail-closed configuration names whose `doctor --json` status means a fresh
/// daemon would refuse to start (or the CLI refuses the runtime). A doctor run
/// with any of these present reports them and exits 2 — it never treats a
/// refused configuration as healthy.
fn refused_flags(flags: &Value) -> impl Iterator<Item = &str> {
    flags
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, status)| {
            matches!(
                status.as_str(),
                Some("invalid" | "refused" | "unsupported" | "legacy-refused")
            )
        })
        .map(|(name, _)| name.as_str())
}

fn has_refused_flags(flags: &Value) -> bool {
    refused_flags(flags).next().is_some()
}

fn required_path(args: &mut impl Iterator<Item = String>, name: &str) -> io::Result<String> {
    let arg = args.next().ok_or_else(|| missing(name))?;
    if arg.starts_with('-') {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("unexpected argument: {}", diagnostic_argument(&arg)),
        ));
    }
    Ok(arg)
}

fn reject_extra(args: &mut impl Iterator<Item = String>) -> io::Result<()> {
    if let Some(extra) = args.next() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("unexpected argument: {}", diagnostic_argument(&extra)),
        ));
    }
    Ok(())
}

/// Collect converter positionals, extracting the explicit `--apply` opt-in.
/// Conversion is dry-run by default; unknown options and extra positionals
/// are usage errors (exit 2).
fn parse_apply_args(args: &mut impl Iterator<Item = String>) -> io::Result<(bool, Vec<String>)> {
    let mut apply = false;
    let mut positional = Vec::new();
    for arg in args {
        if arg == "--apply" {
            if apply {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "duplicate argument: --apply",
                ));
            }
            apply = true;
        } else if arg.starts_with('-') {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("unexpected argument: {}", diagnostic_argument(&arg)),
            ));
        } else {
            positional.push(arg);
        }
    }
    if positional.len() > 2 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!(
                "unexpected argument: {}",
                diagnostic_argument(&positional[2])
            ),
        ));
    }
    Ok((apply, positional))
}

fn usage_error(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

fn missing(name: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, format!("missing {name}"))
}

fn json_error(error: serde_json::Error) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};
    use tempfile::tempdir;

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(())).lock().unwrap()
    }

    #[test]
    fn doctor_report_is_read_only_and_protocol_versioned() {
        let _lock = env_lock();
        let root = tempdir().unwrap();
        let previous = env::var_os("KEPIK_HOME");
        env::set_var("KEPIK_HOME", root.path());
        let report = doctor_report();
        assert_eq!(report["runtime"], "rust");
        assert_eq!(report["protocol"], PROTOCOL);
        assert_eq!(report["state_mutated"], false);
        assert_eq!(report["pending_restore_intents"], 0);
        assert_eq!(report["restore_recovery_required"], false);
        assert!(!root.path().join("sessions").exists());
        match previous {
            Some(value) => env::set_var("KEPIK_HOME", value),
            None => env::remove_var("KEPIK_HOME"),
        }
    }

    #[test]
    fn doctor_reports_context_spine_flag_truthfully() {
        let _lock = env_lock();
        let root = tempdir().unwrap();
        let previous_home = env::var_os("KEPIK_HOME");
        let previous_flag = env::var_os("KEPIK_CONTEXT_SPINE");
        env::set_var("KEPIK_HOME", root.path());

        env::remove_var("KEPIK_CONTEXT_SPINE");
        assert_eq!(
            doctor_report()["feature_flags"]["KEPIK_CONTEXT_SPINE"],
            "on"
        );
        env::set_var("KEPIK_CONTEXT_SPINE", "1");
        assert_eq!(
            doctor_report()["feature_flags"]["KEPIK_CONTEXT_SPINE"],
            "on"
        );
        env::set_var("KEPIK_CONTEXT_SPINE", "true");
        assert_eq!(
            doctor_report()["feature_flags"]["KEPIK_CONTEXT_SPINE"],
            "on"
        );
        env::set_var("KEPIK_CONTEXT_SPINE", "sometimes");
        assert_eq!(
            doctor_report()["feature_flags"]["KEPIK_CONTEXT_SPINE"],
            "invalid"
        );

        match previous_home {
            Some(value) => env::set_var("KEPIK_HOME", value),
            None => env::remove_var("KEPIK_HOME"),
        }
        match previous_flag {
            Some(value) => env::set_var("KEPIK_CONTEXT_SPINE", value),
            None => env::remove_var("KEPIK_CONTEXT_SPINE"),
        }
    }

    #[test]
    fn doctor_detects_staged_native_root_without_treating_it_as_live_authority() {
        let _lock = env_lock();
        let root = tempdir().unwrap();
        std::fs::write(root.path().join("MIGRATION.json"), b"{}").unwrap();
        let previous = env::var_os("KEPIK_HOME");
        env::set_var("KEPIK_HOME", root.path());
        let report = doctor_report();
        assert_eq!(report["native_staged"], true);
        assert_eq!(report["native_live_authority"], false);
        assert_eq!(
            report["canonical_journal_contract"],
            "kepik_flat_events_jsonl"
        );
        assert_eq!(report["native_journal_role"], "staged_import_only");
        match previous {
            Some(value) => env::set_var("KEPIK_HOME", value),
            None => env::remove_var("KEPIK_HOME"),
        }
    }

    #[test]
    fn doctor_counts_pending_restore_intents_without_mutating_state() {
        let _lock = env_lock();
        let root = tempdir().unwrap();
        let session = root.path().join("sessions/s1");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::write(session.join(".restore-intent.json"), b"{}").unwrap();
        let previous = env::var_os("KEPIK_HOME");
        env::set_var("KEPIK_HOME", root.path());
        let report = doctor_report();
        assert_eq!(report["pending_restore_intents"], 1);
        assert_eq!(report["restore_recovery_required"], true);
        assert!(session.join(".restore-intent.json").is_file());
        match previous {
            Some(value) => env::set_var("KEPIK_HOME", value),
            None => env::remove_var("KEPIK_HOME"),
        }
    }
}
