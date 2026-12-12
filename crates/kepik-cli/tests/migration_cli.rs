//! Exercise the shipped control-plane command dispatcher on disposable state.
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

fn cli(root: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args(arguments)
        .env("KEPIK_HOME", root)
        .env_remove("KEPIK_API_KEY")
        .output()
        .unwrap()
}

fn json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn real_inspect_stage_verify_commands_preserve_source_and_detect_tampering() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.jsonl");
    let destination = root.path().join("converted");
    let content =
        b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"retain\",\"unknown\":{\"keep\":true}}\n";
    std::fs::write(&source, content).unwrap();
    let inspect = json(&cli(
        root.path(),
        &["migrate", "inspect", source.to_str().unwrap()],
    ));
    assert_eq!(inspect["event_count"], 1);
    assert!(!destination.exists());
    let stage_arguments = [
        "migrate",
        "stage",
        "--apply",
        source.to_str().unwrap(),
        destination.to_str().unwrap(),
    ];
    let staged = json(&cli(root.path(), &stage_arguments));
    assert_eq!(staged["disposition"], "created");
    assert_eq!(staged["verification"]["imported_events_match_source"], true);
    let repeated = json(&cli(root.path(), &stage_arguments));
    assert_eq!(repeated["disposition"], "reused");
    let verified = json(&cli(
        root.path(),
        &["migrate", "verify", destination.to_str().unwrap()],
    ));
    assert_eq!(verified["valid"], true);
    assert_eq!(std::fs::read(&source).unwrap(), content);
    assert_eq!(
        std::fs::read(destination.join("migration-source.jsonl")).unwrap(),
        content
    );

    let native = destination.join("events.jsonl");
    let mut event: Value = serde_json::from_slice(&std::fs::read(&native).unwrap()).unwrap();
    event["payload"]["text"] = Value::String("corrupted".into());
    std::fs::write(&native, format!("{event}\n")).unwrap();
    let output = cli(
        root.path(),
        &["migrate", "verify", destination.to_str().unwrap()],
    );
    assert!(!output.status.success());
    let verification: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(verification["valid"], false);
    assert_eq!(verification["imported_events_match_source"], false);
    assert_eq!(std::fs::read(&source).unwrap(), content);
}

#[test]
fn inspect_rejects_terminated_corruption_and_never_creates_runtime_state() {
    let root = tempdir().unwrap();
    let home = root.path().join("unused-home");
    let source = root.path().join("source.jsonl");
    std::fs::write(&source, b"not-json\n").unwrap();
    let output = cli(&home, &["migrate", "inspect", source.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(!home.exists());
    assert_eq!(std::fs::read(&source).unwrap(), b"not-json\n");
}

#[test]
fn converted_session_verification_does_not_require_python_or_original_location() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.jsonl");
    let destination = root.path().join("converted");
    std::fs::write(
        &source,
        b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"retained\"}\n",
    )
    .unwrap();
    json(&cli(
        root.path(),
        &[
            "migrate",
            "stage",
            "--apply",
            source.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
    ));
    std::fs::rename(&source, root.path().join("archived-source.jsonl")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args(["migrate", "verify", destination.to_str().unwrap()])
        .env("PATH", "")
        .env("KEPIK_HOME", root.path().join("unused-home"))
        .output()
        .unwrap();
    let value = json(&output);
    assert_eq!(value["valid"], true);
    assert_eq!(value["source_exists"], false);
    assert_eq!(value["source_backup_sha256_matches"], true);
}

#[test]
fn root_stage_verifies_copied_data_and_survives_original_root_move() {
    let root = tempdir().unwrap();
    let source = root.path().join("source");
    let destination = root.path().join("converted");
    std::fs::create_dir_all(source.join("sessions/s1")).unwrap();
    std::fs::create_dir_all(source.join("workspace/project")).unwrap();
    std::fs::write(
        source.join("sessions/s1/events.jsonl"),
        b"{\"n\":0,\"kind\":\"user\",\"text\":\"keep\"}\n",
    )
    .unwrap();
    std::fs::write(
        source.join("workspace/project/Cargo.lock"),
        b"project lockfile",
    )
    .unwrap();
    let first = json(&cli(
        root.path(),
        &[
            "migrate",
            "root-stage",
            source.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
    ));
    assert_eq!(first["verification"]["valid"], true);
    let repeated = json(&cli(
        root.path(),
        &[
            "migrate",
            "root-stage",
            source.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
    ));
    assert_eq!(repeated["disposition"], "reused");
    assert_eq!(
        first["manifest"]["migration_id"],
        repeated["manifest"]["migration_id"]
    );
    std::fs::rename(&source, root.path().join("original-backup")).unwrap();
    let verification = json(&cli(
        root.path(),
        &["migrate", "root-verify", destination.to_str().unwrap()],
    ));
    assert_eq!(verification["valid"], true);
    assert_eq!(verification["source_exists"], false);
    std::fs::write(
        destination.join("workspace/project/Cargo.lock"),
        b"corrupted",
    )
    .unwrap();
    let output = cli(
        root.path(),
        &["migrate", "root-verify", destination.to_str().unwrap()],
    );
    assert!(!output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["valid"], false);
}

#[test]
fn root_inspection_is_read_only_and_reports_missing_session_artifacts() {
    let root = tempdir().unwrap();
    let source = root.path().join("source");
    let session = source.join("sessions/s1");
    std::fs::create_dir_all(&session).unwrap();
    let content = b"{\"n\":0,\"kind\":\"user\",\"text\":\"keep\"}\n{\"n\":1,\"kind\":\"tool_result\",\"content_ref\":\"scratch/missing.txt\"}\n";
    std::fs::write(session.join("events.jsonl"), content).unwrap();
    let report = json(&cli(
        root.path().join("unused-home").as_path(),
        &["migrate", "root-inspect", source.to_str().unwrap()],
    ));
    assert_eq!(report["schema"], "kepik.rust.root-inspection/1");
    assert_eq!(report["session_count"], 1);
    assert_eq!(
        report["sessions"][0]["missing_artifacts"][0],
        "scratch/missing.txt"
    );
    assert_eq!(report["state_mutated"], false);
    assert_eq!(report["runtime_ready"], false);
    assert_eq!(report["conversion_preflight_passed"], false);
    assert_eq!(report["sessions"][0]["journal_valid"], true);
    assert!(!session.join(".turn.lock").exists());
    assert!(!session.join(".journal.lock").exists());
    assert!(!root.path().join("unused-home").exists());
    assert_eq!(
        std::fs::read(session.join("events.jsonl")).unwrap(),
        content
    );
    assert!(
        json(&cli(
            root.path(),
            &["migrate", "root-inspect", source.to_str().unwrap()]
        ))["source_tree_sha256"]
            == report["source_tree_sha256"]
    );
}

#[test]
fn root_inspection_keeps_corrupt_session_failure_visible_without_changing_it() {
    let root = tempdir().unwrap();
    let source = root.path().join("source");
    let session = source.join("sessions/broken");
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(session.join("events.jsonl"), b"broken\n").unwrap();
    let report = json(&cli(
        root.path(),
        &["migrate", "root-inspect", source.to_str().unwrap()],
    ));
    assert_eq!(report["session_count"], 1);
    assert_eq!(report["conversion_preflight_passed"], false);
    assert_eq!(report["sessions"][0]["journal_valid"], false);
    assert!(report["sessions"][0]["journal_error"]
        .as_str()
        .unwrap()
        .contains("inspection failed"));
    assert_eq!(
        std::fs::read(session.join("events.jsonl")).unwrap(),
        b"broken\n"
    );
    assert!(!session.join(".journal.lock").exists());
}

#[test]
fn restore_inspection_plans_multiple_native_checkpoints_without_mutation_or_python() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let target = workspace.join("a");
    std::fs::write(&target, b"original").unwrap();
    let mut journal =
        kepik_core::NativeJournal::create_session(&home, "s", serde_json::Map::new()).unwrap();
    journal.append("user", serde_json::Map::new()).unwrap();
    journal
        .checkpoint(std::slice::from_ref(&target), Some(&workspace))
        .unwrap();
    std::fs::write(&target, b"intermediate").unwrap();
    journal
        .checkpoint(std::slice::from_ref(&target), Some(&workspace))
        .unwrap();
    std::fs::write(&target, b"external edit").unwrap();
    let session = home.join("sessions/s");
    let before = std::fs::read(session.join("events.jsonl")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args([
            "migrate",
            "restore-inspect",
            session.to_str().unwrap(),
            "0",
            workspace.to_str().unwrap(),
        ])
        .env("PATH", "")
        .output()
        .unwrap();
    let plan = json(&output);
    assert_eq!(plan["schema"], "kepik.native.restore-plan/1");
    assert_eq!(plan["checkpoint_ids"], serde_json::json!([1, 0]));
    assert_eq!(plan["mutation_performed"], false);
    assert_eq!(plan["targets"][0]["steps"].as_array().unwrap().len(), 2);
    assert_eq!(std::fs::read(&target).unwrap(), b"external edit");
    assert_eq!(std::fs::read(session.join("events.jsonl")).unwrap(), before);
    assert!(!session.join(".restore-intent.json").exists());
    assert!(!session.join("restore-backups").exists());
    let output = cli(
        root.path(),
        &[
            "migrate",
            "restore-inspect",
            session.to_str().unwrap(),
            "-1",
            workspace.to_str().unwrap(),
        ],
    );
    assert!(!output.status.success());
    assert_eq!(std::fs::read(&target).unwrap(), b"external edit");
}

#[test]
fn undo_inspection_reports_exact_inverse_without_applying_it() {
    let root = tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let target = workspace.join("a");
    std::fs::write(&target, b"new").unwrap();
    let mut journal =
        kepik_core::NativeJournal::create_session(root.path(), "s", serde_json::Map::new())
            .unwrap();
    for (kind, fields) in [
        ("user", serde_json::json!({"text":"edit"})),
        (
            "action",
            serde_json::json!({"call_id":"e","tool":"edit","arguments":{"path":"a","old_str":"old","new_str":"new"}}),
        ),
        (
            "tool_result",
            serde_json::json!({"call_id":"e","status":"succeeded","executed":true}),
        ),
    ] {
        journal
            .append(kind, fields.as_object().unwrap().clone())
            .unwrap();
    }
    let session = root.path().join("sessions/s");
    let before = std::fs::read(session.join("events.jsonl")).unwrap();
    let plan = json(&cli(
        root.path(),
        &[
            "migrate",
            "undo-inspect",
            session.to_str().unwrap(),
            workspace.to_str().unwrap(),
        ],
    ));
    assert_eq!(plan["schema"], "kepik.native.receipt-undo-plan/1");
    assert_eq!(plan["reversible_subset_ready"], true);
    assert_eq!(plan["mutation_performed"], false);
    assert_eq!(plan["steps"][0]["operation"], "reverse_exact_edit");
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
    assert_eq!(std::fs::read(session.join("events.jsonl")).unwrap(), before);
    assert!(!session.join(".restore-intent.json").exists());
}

#[test]
fn retention_inspection_is_read_only_and_does_not_create_missing_state() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing");
    let report = json(&cli(
        root.path(),
        &["migrate", "retention-inspect", home.to_str().unwrap()],
    ));
    assert_eq!(report["schema"], "kepik.native.retention-inspection/1");
    assert_eq!(report["scanned_sessions"], 0);
    assert_eq!(report["mutation_performed"], false);
    assert_eq!(report["apply_available"], false);
    assert!(!home.exists());
    let mut journal = kepik_core::NativeJournal::create_session(
        &home,
        "20261001-120000-aaaaaaaaaaaaaaaa",
        serde_json::Map::new(),
    )
    .unwrap();
    journal.append("user", serde_json::Map::new()).unwrap();
    let path = home.join("sessions/20261001-120000-aaaaaaaaaaaaaaaa/events.jsonl");
    let before = std::fs::read(&path).unwrap();
    let report = json(&cli(
        root.path(),
        &["migrate", "retention-inspect", home.to_str().unwrap()],
    ));
    assert_eq!(report["skipped_open"], 1);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(!path.parent().unwrap().join(".turn.lock").exists());
}

#[test]
fn doctor_accepts_only_its_documented_json_switch() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");
    for arguments in [vec!["doctor"], vec!["doctor", "--json"]] {
        let output = cli(&home, &arguments);
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        assert!(output.stderr.is_empty());
        if arguments.len() == 2 {
            let report = json(&output);
            assert_eq!(report["runtime"], "rust");
            assert_eq!(report["ok"], false);
            assert_eq!(report["state_mutated"], false);
            assert_eq!(report["native_live_authority"], false);
        } else {
            assert!(String::from_utf8(output.stdout)
                .unwrap()
                .starts_with("kepik doctor — read-only\n"));
        }
        assert!(!home.exists());
    }

    for arguments in [
        vec!["doctor", "--typo"],
        vec!["doctor", "--json=true"],
        vec!["doctor", "extra"],
        vec!["doctor", "--json", "--json"],
        vec!["doctor", "--json", "extra"],
        vec!["doctor", "--typo", "--json"],
    ] {
        let output = cli(&home, &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
        assert!(!output.stderr.is_empty());
        assert!(!home.exists());
    }
}

#[test]
fn real_help_and_version_do_not_create_runtime_state() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");
    let help = cli(&home, &["--help"]);
    assert!(help.status.success());
    assert!(help.stderr.is_empty());
    let help = String::from_utf8(help.stdout).unwrap();
    for command in [
        "doctor [--json]",
        "migrate import [--apply] <source-events.jsonl> <native-session-dir>",
        "migrate stage [--apply] <source-events.jsonl> <native-session-dir>",
        "migrate root-stage <source-kern-root> <native-kern-root>",
        "migrate root-verify <native-kern-root>",
    ] {
        assert!(help.contains(command), "missing command: {command}");
    }
    assert!(help.contains("Import/stage preview the conversion by default and write nothing"));
    assert!(help.contains("Root-import/root-stage still write immediately (root dry-run pending)"));
    assert!(help.contains("there is no apply command"));
    for arguments in [["version"], ["--version"], ["-V"]] {
        let output = cli(&home, &arguments);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!(
                "kepik {} (protocol {}, schema {})\n",
                env!("CARGO_PKG_VERSION"),
                kepik_types::PROTOCOL,
                kepik_types::SCHEMA_VERSION
            )
        );
    }
    assert!(!home.exists());
}

#[test]
fn invalid_command_inputs_use_usage_exit_status_without_creating_state() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-home");
    for arguments in [
        vec!["unknown"],
        vec!["--help", "extra"],
        vec!["version", "extra"],
        vec!["migrate", "stage"],
        vec!["migrate", "inspect"],
        vec!["migrate", "inspect", "source.jsonl", "extra"],
        vec!["migrate", "restore-inspect", "session", "-1", "workspace"],
    ] {
        let output = cli(&home, &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert!(!output.stderr.is_empty());
        assert!(!home.exists());
    }
}

#[test]
fn restore_intent_inspection_reports_absent_without_mutation() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let mut journal =
        kepik_core::NativeJournal::create_session(&home, "s", serde_json::Map::new()).unwrap();
    journal.append("user", serde_json::Map::new()).unwrap();
    let session = home.join("sessions/s");
    let before = std::fs::read(session.join("events.jsonl")).unwrap();
    let report = json(&cli(
        root.path(),
        &[
            "migrate",
            "restore-intent-inspect",
            session.to_str().unwrap(),
        ],
    ));
    assert_eq!(report["present"], false);
    assert_eq!(report["mutation_performed"], false);
    assert_eq!(report["schema"], "kepik.native.restore-intent-inspection/1");
    assert_eq!(std::fs::read(session.join("events.jsonl")).unwrap(), before);
}

#[test]
fn restore_intent_inspection_refuses_missing_or_extra_arguments() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    for arguments in [
        vec!["migrate", "restore-intent-inspect"],
        vec!["migrate", "restore-intent-inspect", "session", "extra"],
    ] {
        let output = cli(root.path(), &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert!(!output.stderr.is_empty());
    }
    assert!(!home.exists());
}

#[test]
fn stage_and_import_default_to_dry_run_and_apply_is_explicit() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.jsonl");
    let content = b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"preview\"}\n";
    std::fs::write(&source, content).unwrap();
    let destination = root.path().join("converted");

    // Default stage: a deterministic plan, no destination, no staging.
    let plan = json(&cli(
        root.path(),
        &[
            "migrate",
            "stage",
            source.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
    ));
    assert_eq!(plan["schema"], "kepik.rust.migration-plan/1");
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["mutation_performed"], false);
    assert_eq!(plan["mode"], "stage");
    assert_eq!(plan["predicted_disposition"], "created");
    assert!(plan["predicted_manifest"]["created_at"].is_null());
    let predicted_native_sha = plan["predicted_manifest"]["native_sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!destination.exists());
    assert!(!root.path().join("converted.staging").exists());
    assert_eq!(std::fs::read(&source).unwrap(), content);

    // Default import: same no-write guarantee.
    let import_plan = json(&cli(
        root.path(),
        &[
            "migrate",
            "import",
            source.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
    ));
    assert_eq!(import_plan["mode"], "import");
    assert_eq!(import_plan["mutation_performed"], false);
    assert_eq!(
        import_plan["predicted_manifest"]["native_sha256"],
        plan["predicted_manifest"]["native_sha256"]
    );
    assert!(!destination.exists());

    // Explicit apply writes the staged conversion; the predicted hash is exact.
    let staged = json(&cli(
        root.path(),
        &[
            "migrate",
            "stage",
            "--apply",
            source.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
    ));
    assert_eq!(staged["disposition"], "created");
    assert_eq!(staged["verification"]["valid"], true);
    assert_eq!(
        staged["manifest"]["native_sha256"].as_str().unwrap(),
        predicted_native_sha
    );
    assert!(staged["manifest"]["created_at"].is_number());
    assert_eq!(std::fs::read(&source).unwrap(), content);

    // Re-running the default stage now predicts reuse without mutation.
    let reuse = json(&cli(
        root.path(),
        &[
            "migrate",
            "stage",
            source.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
    ));
    assert_eq!(reuse["predicted_disposition"], "reused");
    assert_eq!(reuse["destination_exists"], true);
    assert_eq!(reuse["predicted_manifest"], staged["manifest"]);
}

#[test]
fn converter_rejects_unknown_options_and_extra_positionals() {
    let root = tempdir().unwrap();
    let home = root.path().join("unused-home");
    let source = root.path().join("source.jsonl");
    std::fs::write(&source, b"{\"n\":0,\"ts\":1,\"kind\":\"user\"}\n").unwrap();
    for arguments in [
        vec![
            "migrate",
            "stage",
            "--force",
            source.to_str().unwrap(),
            "dest",
        ],
        vec![
            "migrate",
            "import",
            source.to_str().unwrap(),
            "dest",
            "extra",
        ],
        vec!["migrate", "stage", "--apply"],
    ] {
        let output = cli(&home, &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert!(!output.stderr.is_empty());
    }
    assert!(!home.exists());
    assert!(!root.path().join("dest").exists());
}
