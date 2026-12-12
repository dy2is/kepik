//! M4 CLI diagnostics: truthful and redaction-safe `doctor --json`,
//! fail-closed configuration statuses, exact exit codes, and strictly read-only
//! `doctor` / `migrate inspect` behaviour.
//!
//! Every test runs the shipped `kepik-cli` binary in a disposable temp
//! directory with an explicitly scrubbed environment. `KEPIK_HOME` is never the
//! real legacy `~/.kern`, and nothing here mutates the user's native state.

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::tempdir;

const SESSION_ID: &str = "20261122-120000-aaaaaaaaaaaaaaaa";

/// Environment keys that could change a diagnostic's meaning. Scrubbed for
/// every invocation so an ambient developer shell cannot fake a green result.
const SCRUBBED: &[&str] = &[
    "KEPIK_API_KEY",
    "KEPIK_BASE_URL",
    "KEPIK_CONTEXT_SPINE",
    "KEPIK_DEEPTHINK",
    "KEPIK_DEEPTHINK_EFFORT",
    "KEPIK_EFFECTS",
    "KEPIK_EFFECTS_WORKSPACE",
    "KEPIK_EFFECTS_POSTURE",
    "KEPIK_READ_ONLY_SLICE",
    "KEPIK_TOOLS",
    "KEPIK_REVIEW",
    "KEPIK_MAX_OUTPUT_TOKENS",
    "KEPIK_BWRAP",
    "KEPIK_DAEMON_ENDPOINT",
    "KEPIK_RUNTIME",
];

fn cli(root: &Path, args: &[&str], envs: &[(&str, &str)], remove: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kepik"));
    command
        .args(args)
        .env("KEPIK_HOME", root)
        .current_dir(root.parent().unwrap());
    for key in SCRUBBED {
        command.env_remove(key);
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    for key in remove {
        command.env_remove(key);
    }
    command.output().expect("run kepik-cli")
}

fn parse(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("kepik-cli emits JSON")
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// Recursive presence + content snapshot. Read-only commands must leave both
/// the set of paths and every file's bytes unchanged.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut entries = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in read.filter_map(Result::ok) {
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                entries.insert(path.clone(), None);
                stack.push(path);
            } else if metadata.is_file() {
                entries.insert(path.clone(), Some(std::fs::read(&path).unwrap_or_default()));
            } else {
                entries.insert(path.clone(), Some(Vec::new()));
            }
        }
    }
    entries
}

fn flag_keys(report: &Value) -> BTreeSet<&str> {
    report["feature_flags"]
        .as_object()
        .expect("feature_flags is an object")
        .keys()
        .map(String::as_str)
        .collect()
}

#[test]
fn doctor_json_feature_flag_contract_is_stable() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    std::fs::create_dir_all(home.join("sessions")).unwrap();
    let report = parse(&cli(&home, &["doctor", "--json"], &[], &[]));

    assert_eq!(
        flag_keys(&report),
        BTreeSet::from([
            "KEPIK_BWRAP",
            "KEPIK_CONTEXT_SPINE",
            "KEPIK_DEEPTHINK",
            "KEPIK_DEEPTHINK_EFFORT",
            "KEPIK_EFFECTS",
            "KEPIK_EFFECTS_POSTURE",
            "KEPIK_HOME",
            "KEPIK_READ_ONLY_SLICE",
            "KEPIK_TOOLS",
            "KEPIK_REVIEW",
            "KEPIK_RUNTIME",
            "max_output_tokens",
        ])
    );
    assert_eq!(report["feature_flags"]["KEPIK_CONTEXT_SPINE"], "on");
    assert_eq!(report["feature_flags"]["KEPIK_TOOLS"], "read");
    assert_eq!(report["feature_flags"]["KEPIK_REVIEW"], "off");
    assert_eq!(report["feature_flags"]["KEPIK_DEEPTHINK"], "off");
    assert_eq!(report["feature_flags"]["KEPIK_DEEPTHINK_EFFORT"], "D0");
    assert_eq!(report["feature_flags"]["KEPIK_EFFECTS"], "off");
    assert_eq!(report["feature_flags"]["KEPIK_EFFECTS_POSTURE"], "unset");
    assert_eq!(report["feature_flags"]["KEPIK_READ_ONLY_SLICE"], "off");
    assert_eq!(report["feature_flags"]["KEPIK_RUNTIME"], "unset");
    assert_eq!(
        report["feature_flags"]["KEPIK_HOME"],
        "explicit-native-staged-only"
    );
    assert!(matches!(
        report["feature_flags"]["KEPIK_BWRAP"].as_str(),
        Some("not-configured" | "binary-present-unqualified")
    ));
    // No settings.json: absence is reported, never invented.
    assert_eq!(
        report["feature_flags"]["max_output_tokens"]["status"],
        "absent"
    );
    // Truthful staged-only storage posture.
    assert_eq!(report["state_mutated"], false);
    assert_eq!(report["native_live_authority"], false);
    assert_eq!(report["native_journal_role"], "staged_import_only");
    assert_eq!(
        report["canonical_journal_contract"],
        "kepik_flat_events_jsonl"
    );
    assert_eq!(report["python_required"], false);
}

#[test]
fn doctor_json_reports_valid_environment_flags_truthfully() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    std::fs::create_dir_all(home.join("sessions")).unwrap();
    let bwrap = root.path().join("bwrap");
    std::fs::write(&bwrap, b"").unwrap();
    let bwrap = bwrap.to_str().unwrap();
    let workspace = root.path().join("workspace");
    let workspace = workspace.to_str().unwrap();

    let report = parse(&cli(
        &home,
        &["doctor", "--json"],
        &[
            ("KEPIK_CONTEXT_SPINE", "1"),
            ("KEPIK_DEEPTHINK", "on"),
            ("KEPIK_DEEPTHINK_EFFORT", "d2"),
            ("KEPIK_EFFECTS", "staged"),
            ("KEPIK_EFFECTS_WORKSPACE", workspace),
            ("KEPIK_READ_ONLY_SLICE", "0"),
            ("KEPIK_RUNTIME", "rust"),
            ("KEPIK_BWRAP", bwrap),
        ],
        &[],
    ));

    assert_eq!(report["feature_flags"]["KEPIK_CONTEXT_SPINE"], "on");
    assert_eq!(report["feature_flags"]["KEPIK_DEEPTHINK"], "on");
    assert_eq!(report["feature_flags"]["KEPIK_DEEPTHINK_EFFORT"], "D2");
    assert_eq!(
        report["feature_flags"]["KEPIK_EFFECTS"],
        "staged-requested-unverified"
    );
    assert_eq!(report["feature_flags"]["KEPIK_READ_ONLY_SLICE"], "off");
    assert_eq!(report["feature_flags"]["KEPIK_RUNTIME"], "rust");
    assert_eq!(
        report["feature_flags"]["KEPIK_BWRAP"],
        "binary-present-unqualified"
    );
    assert_eq!(report["ok"], true);

    // The read-only slice alone is supported when KEPIK_HOME is explicit.
    let slice = parse(&cli(
        &home,
        &["doctor", "--json"],
        &[("KEPIK_READ_ONLY_SLICE", "1")],
        &[],
    ));
    assert_eq!(slice["feature_flags"]["KEPIK_READ_ONLY_SLICE"], "on");
    assert_eq!(slice["feature_flags"]["KEPIK_EFFECTS"], "off");
    assert_eq!(slice["ok"], true);
}

#[test]
fn staged_effects_conflicts_are_refused_not_silently_ignored() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    std::fs::create_dir_all(home.join("sessions")).unwrap();
    let workspace = root.path().join("workspace");
    let workspace = workspace.to_str().unwrap();

    // staged without a workspace is a daemon startup error.
    let output = cli(
        &home,
        &["doctor", "--json"],
        &[("KEPIK_EFFECTS", "staged")],
        &[],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["feature_flags"]["KEPIK_EFFECTS"], "refused");
    assert_eq!(report["ok"], false);

    // staged cannot be combined with the read-only slice.
    let output = cli(
        &home,
        &["doctor", "--json"],
        &[
            ("KEPIK_EFFECTS", "staged"),
            ("KEPIK_EFFECTS_WORKSPACE", workspace),
            ("KEPIK_READ_ONLY_SLICE", "1"),
        ],
        &[],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["feature_flags"]["KEPIK_EFFECTS"], "refused");
    assert_eq!(report["ok"], false);
}

#[test]
fn doctor_refuses_unsupported_environment_values_without_silent_fallback() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    std::fs::create_dir_all(home.join("sessions")).unwrap();

    for (key, value, expected) in [
        ("KEPIK_CONTEXT_SPINE", "sometimes", "invalid"),
        ("KEPIK_DEEPTHINK", "yes", "invalid"),
        ("KEPIK_DEEPTHINK_EFFORT", "D9", "invalid"),
        ("KEPIK_EFFECTS", "on", "refused"),
        ("KEPIK_EFFECTS", "turbo", "invalid"),
        ("KEPIK_READ_ONLY_SLICE", "2", "invalid"),
        ("KEPIK_RUNTIME", "python", "refused"),
        ("KEPIK_RUNTIME", "auto", "refused"),
        ("KEPIK_EFFECTS_POSTURE", "staged", "unsupported"),
    ] {
        let output = cli(&home, &["doctor", "--json"], &[(key, value)], &[]);
        assert_eq!(output.status.code(), Some(2), "{key}={value}: {output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report["feature_flags"][key], expected,
            "{key}={value}: report"
        );
        assert_eq!(report["ok"], false, "{key}={value}: ok");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.starts_with("kepik: "), "{key}={value}: {stderr}");
        assert!(stderr.contains(key), "{key}={value}: {stderr}");
        assert!(!stderr.contains("panicked"), "{key}={value}: {stderr}");
    }
}

#[test]
fn read_only_slice_without_an_explicit_kepik_home_is_reported_invalid() {
    let root = tempdir().unwrap();
    let fake_home = root.path().join("home");
    std::fs::create_dir_all(&fake_home).unwrap();
    let output = cli(
        root.path(),
        &["doctor", "--json"],
        &[
            ("KEPIK_READ_ONLY_SLICE", "1"),
            ("HOME", fake_home.to_str().unwrap()),
        ],
        &["KEPIK_HOME"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["feature_flags"]["KEPIK_READ_ONLY_SLICE"], "invalid");
    assert_eq!(
        report["feature_flags"]["KEPIK_HOME"],
        "default-native-staged-only"
    );
    assert_eq!(report["ok"], false);
}

#[test]
fn unsupported_runtime_refuses_state_commands_before_any_effect() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let source = root.path().join("source.jsonl");
    let destination = root.path().join("destination");
    std::fs::write(
        &source,
        b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"hello\"}\n",
    )
    .unwrap();

    let output = cli(
        &home,
        &[
            "migrate",
            "stage",
            "--apply",
            source.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
        &[("KEPIK_RUNTIME", "python")],
        &[],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("KEPIK_RUNTIME"), "{stderr}");
    assert!(!destination.exists());
    assert!(!home.exists());
    assert_eq!(
        std::fs::read(&source).unwrap(),
        b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"hello\"}\n"
    );
}

#[test]
fn legacy_kepik_home_is_flagged_and_never_treated_as_native_authority() {
    let root = tempdir().unwrap();
    let legacy = root.path().join(".kern");
    std::fs::create_dir_all(legacy.join("sessions")).unwrap();
    std::fs::write(
        legacy.join("sessions").join("python-session.jsonl"),
        b"{\"kind\":\"user\",\"text\":\"legacy\"}\n",
    )
    .unwrap();

    let output = cli(&legacy, &["doctor", "--json"], &[], &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["feature_flags"]["KEPIK_HOME"], "legacy-refused");
    assert_eq!(report["ok"], false);
    assert_eq!(report["native_live_authority"], false);
    assert_eq!(report["state_mutated"], false);
    // Legacy sessions are not native staged sessions: the report must not
    // pretend to have inspected them.
    assert_eq!(report["staged_inspection"]["sessions"], json!([]));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("KEPIK_HOME"), "{stderr}");
    // The legacy tree is left exactly as it was.
    assert!(legacy
        .join("sessions")
        .join("python-session.jsonl")
        .is_file());
}

#[test]
fn default_kepik_home_is_distinguished_and_never_created() {
    let root = tempdir().unwrap();
    let fake_home = root.path().join("home");
    std::fs::create_dir_all(&fake_home).unwrap();
    let expected = fake_home.join(".kepik");

    let output = cli(
        root.path(),
        &["doctor", "--json"],
        &[("HOME", fake_home.to_str().unwrap())],
        &["KEPIK_HOME"],
    );
    let report = parse(&output);
    assert_eq!(
        report["feature_flags"]["KEPIK_HOME"],
        "default-native-staged-only"
    );
    assert_eq!(
        report["kepik_home"],
        Value::String(expected.to_string_lossy().into_owned())
    );
    assert_eq!(report["sessions_exists"], false);
    assert_eq!(report["ok"], false);
    assert!(!expected.exists());
}

#[test]
fn doctor_reports_settings_precedence_and_preserves_unknown_keys_without_echo() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    std::fs::create_dir_all(home.join("sessions")).unwrap();
    let settings = json!({
        "KEPIK_MAX_OUTPUT_TOKENS": 4096,
        "custom_unknown_key": {"nested": true},
        "KEPIK_API_KEY": "sk-should-never-be-printed"
    });
    let raw = serde_json::to_vec_pretty(&settings).unwrap();
    std::fs::write(home.join("settings.json"), &raw).unwrap();

    let output = cli(
        &home,
        &["doctor", "--json"],
        &[("KEPIK_MAX_OUTPUT_TOKENS", "8192")],
        &[],
    );
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["feature_flags"]["max_output_tokens"]["status"],
        "present"
    );
    // settings.json beats the environment; the CLI never re-derives a cap.
    assert_eq!(
        report["feature_flags"]["max_output_tokens"]["source"],
        "settings.json"
    );
    // Read-only: the settings bytes and every unknown key survive verbatim.
    assert_eq!(std::fs::read(home.join("settings.json")).unwrap(), raw);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("sk-should-never-be-printed"), "{stdout}");
    assert!(!stdout.contains("custom_unknown_key"), "{stdout}");
}

#[test]
fn malformed_settings_are_reported_without_echoing_content() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    std::fs::create_dir_all(home.join("sessions")).unwrap();
    let raw = b"{ not json sk-secret-value-1234567890";
    std::fs::write(home.join("settings.json"), raw).unwrap();

    let output = cli(&home, &["doctor", "--json"], &[], &[]);
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["feature_flags"]["max_output_tokens"]["status"],
        "malformed"
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("sk-secret-value"), "{stdout}");
    // Fail-open policy: malformed settings are never deleted or rewritten.
    assert_eq!(std::fs::read(home.join("settings.json")).unwrap(), raw);
}

#[test]
fn doctor_never_echoes_secrets_from_the_environment() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    std::fs::create_dir_all(home.join("sessions")).unwrap();
    let secret = "sk-live-SECRET-0123456789abcdef";
    let endpoint = format!("ws://127.0.0.1:9999?token={secret}");

    let output = cli(
        &home,
        &["doctor", "--json"],
        &[("KEPIK_DAEMON_ENDPOINT", &endpoint)],
        &[],
    );
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains(secret), "{stdout}");
    let report: Value = serde_json::from_slice(stdout.as_bytes()).unwrap();
    assert_eq!(report["daemon_endpoint"], "ws://127.0.0.1:9999");

    let human = cli(
        &home,
        &["doctor"],
        &[("KEPIK_DAEMON_ENDPOINT", &endpoint)],
        &[],
    );
    assert!(human.status.success(), "{human:?}");
    assert!(!String::from_utf8(human.stdout).unwrap().contains(secret));
}

#[test]
fn doctor_and_migrate_inspect_never_create_or_mutate_files() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let session = home.join("sessions").join(SESSION_ID);
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("MIGRATION.json"), b"{}").unwrap();
    let source = root.path().join("source.jsonl");
    std::fs::write(
        &source,
        b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"hello\"}\n",
    )
    .unwrap();
    let legacy_root = root.path().join("legacy-root");
    std::fs::create_dir_all(&legacy_root).unwrap();
    // A real staged journal so journal-inspect has durable rows to read.
    {
        let mut journal =
            kepik_core::NativeJournal::create_session(&home, SESSION_ID, Map::new()).unwrap();
        journal.append("user", map(json!({"text": "hi"}))).unwrap();
    }

    let before = snapshot(root.path());
    let commands: &[(Vec<&str>, bool)] = &[
        (vec!["doctor", "--json"], true),
        (vec!["doctor"], true),
        (vec!["migrate", "inspect", source.to_str().unwrap()], true),
        (
            vec!["migrate", "journal-inspect", session.to_str().unwrap()],
            true,
        ),
        (
            vec![
                "migrate",
                "restore-intent-inspect",
                session.to_str().unwrap(),
            ],
            false,
        ),
        (
            vec!["migrate", "retention-inspect", home.to_str().unwrap()],
            false,
        ),
        (
            vec!["migrate", "root-inspect", legacy_root.to_str().unwrap()],
            false,
        ),
    ];
    for (args, must_succeed) in commands {
        let output = cli(&home, args, &[], &[]);
        if *must_succeed {
            assert!(output.status.success(), "{args:?}: {output:?}");
        }
        assert_ne!(
            output.status.code(),
            Some(101),
            "{args:?} panicked: {output:?}"
        );
    }
    let after = snapshot(root.path());
    assert_eq!(
        before, after,
        "read-only commands must not create, delete, or rewrite files"
    );
    assert!(!home.join("sessions").join(".restore-intent.json").exists());
}

#[test]
fn journal_inspect_does_not_create_a_missing_lock_file() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let mut journal =
        kepik_core::NativeJournal::create_session(&home, SESSION_ID, Map::new()).unwrap();
    journal.append("user", map(json!({"text": "hi"}))).unwrap();
    let session = home.join("sessions").join(SESSION_ID);
    std::fs::remove_file(session.join(".native-journal.lock")).unwrap();
    let before = snapshot(&session);

    let output = cli(
        &home,
        &["migrate", "journal-inspect", session.to_str().unwrap()],
        &[],
        &[],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(snapshot(&session), before);
    assert!(!session.join(".native-journal.lock").exists());
}

#[test]
fn invalid_flags_and_subcommands_exit_two_with_clean_english_diagnostics() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let session = home.join("sessions").join("s1");
    let session = session.to_str().unwrap().to_owned();

    let cases: Vec<(Vec<String>, &str)> = vec![
        (vec!["bogus".into()], "unknown command: bogus"),
        (
            vec!["migrate".into(), "bogus".into()],
            "unknown migrate subcommand: bogus",
        ),
        (Vec::new(), "missing command"),
        (vec!["migrate".into()], "missing migrate subcommand"),
        (
            vec!["doctor".into(), "extra".into()],
            "unexpected argument: extra",
        ),
        (
            vec!["doctor".into(), "--json".into(), "extra".into()],
            "unexpected argument: extra",
        ),
        (
            vec!["doctor".into(), "--json".into(), "--json".into()],
            "unexpected argument: --json",
        ),
        (
            vec!["--help".into(), "extra".into()],
            "unexpected argument: extra",
        ),
        (
            vec!["version".into(), "extra".into()],
            "unexpected argument: extra",
        ),
        (
            vec![
                "migrate".into(),
                "journal-inspect".into(),
                "--tail".into(),
                "3".into(),
                "--tail".into(),
                "4".into(),
                session.clone(),
            ],
            "duplicate argument: --tail",
        ),
        (
            vec![
                "migrate".into(),
                "journal-inspect".into(),
                "--tail".into(),
                "nope".into(),
                session.clone(),
            ],
            "tail limit must be an integer",
        ),
        (
            vec![
                "migrate".into(),
                "journal-inspect".into(),
                "--tail".into(),
                "0".into(),
                session.clone(),
            ],
            "tail limit must be between 1 and 100",
        ),
        (
            vec![
                "migrate".into(),
                "restore-inspect".into(),
                "session".into(),
                "not-a-number".into(),
                "workspace".into(),
            ],
            "checkpoint ID must be a nonnegative integer",
        ),
        (
            vec![
                "migrate".into(),
                "import".into(),
                "--apply=false".into(),
                "src".into(),
                "dst".into(),
            ],
            "unexpected argument: --apply=false",
        ),
    ];
    for (args, needle) in cases {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = cli(&home, &refs, &[], &[]);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.starts_with("kepik: "), "{args:?}: {stderr}");
        assert!(stderr.contains(needle), "{args:?}: {stderr}");
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
    }
    assert!(!root.path().join("--apply=false").exists());
    assert!(!root.path().join("src").exists());
    assert!(!home.exists());
}

#[test]
fn malformed_journal_contents_never_reach_the_diagnostic_output() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let session = home.join("sessions").join(SESSION_ID);
    std::fs::create_dir_all(&session).unwrap();
    // A torn final line: the journal is unparsable and its bytes carry a
    // secret. Neither the secret nor the raw parse error may be printed.
    let raw = b"{\"schema\":\"kepik.native.events/1\",\"seq\":0,\"event_id\":\"ev_1\",\"ts\":1.0,\"kind\":\"user\",\"payload\":{\"text\":\"sk-live-SECRET-0123456789\"}}\n{\"torn\":";
    std::fs::write(session.join("events.jsonl"), raw).unwrap();

    let output = cli(
        &home,
        &["migrate", "journal-inspect", session.to_str().unwrap()],
        &[],
        &[],
    );
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("sk-live-SECRET"), "{stdout}");
    let report: Value = serde_json::from_slice(stdout.as_bytes()).unwrap();
    assert_eq!(report["ok"], false);
    // The error is a class, not the raw decoder message. Depending on whether
    // the first record validates, the stable schema carries either one
    // warning string or one bounded open-error string.
    match &report["error"] {
        Value::Array(errors) => {
            assert_eq!(errors.len(), 1);
            assert!(errors[0].as_str().unwrap().contains("torn"), "{stdout}");
        }
        Value::String(error) => {
            assert!(error.contains("could not read native journal"), "{stdout}");
        }
        other => panic!("unexpected error shape: {other:?}; {stdout}"),
    }

    let doctor = cli(&home, &["doctor", "--json"], &[], &[]);
    let doctor_stdout = String::from_utf8(doctor.stdout).unwrap();
    assert!(!doctor_stdout.contains("sk-live-SECRET"), "{doctor_stdout}");
    assert!(!doctor_stdout.contains("torn"), "{doctor_stdout}");
    // The malformed journal is left exactly as it was found.
    assert_eq!(std::fs::read(session.join("events.jsonl")).unwrap(), raw);
}

#[test]
fn help_and_version_never_touch_the_state_root() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");
    for args in [vec!["--help"], vec!["-h"], vec!["version"], vec!["-V"]] {
        let output = cli(&home, &args, &[], &[]);
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
    }
    assert!(!home.exists());
}
