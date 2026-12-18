//! Integration tests for Block 3.4: safe local install, status, and rollback.

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

const BINARIES: [&str; 4] = ["kepik", "kepik-daemon", "kepik-tui", "kepik-desktop"];

fn run_kepik(state_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args(args)
        .env("KEPIK_HOME", state_dir)
        .env_remove("KEPIK_RUNTIME")
        .env_remove("KEPIK_API_KEY")
        .output()
        .expect("spawn kepik")
}

fn write_fake_binary(dir: &Path, name: &str, content: &[u8], executable: bool) {
    #[cfg(not(unix))]
    let _ = executable;
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, content).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if executable { 0o755 } else { 0o644 };
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }
}

fn create_release_dir(dir: &Path, tag: &str) {
    for name in BINARIES {
        let payload = format!("#!/bin/sh\necho {name}-{tag}\n");
        write_fake_binary(dir, name, payload.as_bytes(), true);
    }
}

fn parse_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "expected success, got status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("valid JSON stdout")
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[test]
fn fresh_install_status_update_and_rollback_end_to_end() {
    let root = tempdir().unwrap();
    let state_dir = root.path().join("state");
    let bin_dir = root.path().join("bin");
    let v1_dir = root.path().join("release-v1");
    let v2_dir = root.path().join("release-v2");
    create_release_dir(&v1_dir, "v1");
    create_release_dir(&v2_dir, "v2");

    // 1. Read-only status before any install does not mutate state.
    let pre_status = parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "status",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(pre_status["schema"], "kepik.cli.install-status/1");
    assert_eq!(pre_status["installed"], false);
    assert_eq!(pre_status["rollback_available"], false);
    assert_eq!(pre_status["state_mutated"], false);
    assert!(!state_dir.exists(), "status must not create state dir");
    assert!(!bin_dir.exists(), "status must not create bin dir");

    // 2. Fresh local install of v1.
    let v1_report = parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "local",
            "--from",
            v1_dir.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(v1_report["schema"], "kepik.cli.install-local/1");
    assert_eq!(v1_report["ok"], true);
    assert_eq!(v1_report["generation"], 1);
    assert!(v1_report["previous_generation"].is_null());
    assert_eq!(v1_report["rollback_available"], false);

    for name in BINARIES {
        let installed = bin_dir.join(name);
        assert!(is_executable(&installed), "{name} must be executable");
        assert_eq!(
            fs::read(&installed).unwrap(),
            fs::read(v1_dir.join(name)).unwrap()
        );
    }

    // Verify manifest on disk matches reported SHA-256s.
    let manifest_bytes = fs::read(state_dir.join("install/manifest.json")).unwrap();
    let manifest: Value = serde_json::from_slice(&manifest_bytes).unwrap();
    assert_eq!(manifest["generation"], 1);
    for name in BINARIES {
        assert_eq!(
            manifest["binaries"][name]["sha256"],
            v1_report["binaries"][name]["sha256"]
        );
    }

    // Status after v1 install.
    let v1_status = parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "status",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(v1_status["installed"], true);
    assert_eq!(v1_status["active_generation"], 1);
    assert_eq!(v1_status["manifest_matches_live"], true);
    assert_eq!(v1_status["rollback_available"], false);

    // 3. Update v1 -> v2 creates previous snapshot and replaces binaries atomically.
    let v2_report = parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "local",
            "--from",
            v2_dir.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(v2_report["ok"], true);
    assert_eq!(v2_report["generation"], 2);
    assert_eq!(v2_report["previous_generation"], 1);
    assert_eq!(v2_report["rollback_available"], true);

    for name in BINARIES {
        let installed = bin_dir.join(name);
        assert!(is_executable(&installed));
        assert_eq!(
            fs::read(&installed).unwrap(),
            fs::read(v2_dir.join(name)).unwrap()
        );
    }
    assert!(
        state_dir
            .join("install/previous/gen-1/manifest.json")
            .is_file(),
        "previous generation snapshot manifest must exist"
    );

    let v2_status = parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "status",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(v2_status["installed"], true);
    assert_eq!(v2_status["active_generation"], 2);
    assert_eq!(v2_status["manifest_matches_live"], true);
    assert_eq!(v2_status["rollback_available"], true);
    assert_eq!(v2_status["rollback_generation"], 1);
    assert!(v2_status["rollback_error"].is_null());

    // 4. Rollback restores v1 byte-for-byte with verified SHA-256.
    let rb_report = parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "rollback",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(rb_report["schema"], "kepik.cli.install-rollback/1");
    assert_eq!(rb_report["ok"], true);
    assert_eq!(rb_report["rolled_back_from_generation"], 2);
    assert_eq!(rb_report["restored_generation"], 1);
    assert_eq!(rb_report["verified"], true);

    for name in BINARIES {
        let installed = bin_dir.join(name);
        assert!(is_executable(&installed));
        assert_eq!(
            fs::read(&installed).unwrap(),
            fs::read(v1_dir.join(name)).unwrap(),
            "{name} must match v1 byte-for-byte after rollback"
        );
        assert_eq!(
            rb_report["binaries"][name]["sha256"],
            v1_report["binaries"][name]["sha256"]
        );
    }

    // Status after rollback shows generation 1 and no further rollback available.
    let post_rb_status = parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "status",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(post_rb_status["installed"], true);
    assert_eq!(post_rb_status["active_generation"], 1);
    assert_eq!(post_rb_status["manifest_matches_live"], true);
    assert_eq!(post_rb_status["rollback_available"], false);

    // Second rollback fails closed cleanly.
    let second_rb = run_kepik(
        &state_dir,
        &["rollback", "--bin-dir", bin_dir.to_str().unwrap(), "--json"],
    );
    assert_eq!(second_rb.status.code(), Some(1));
}

#[test]
fn top_level_rollback_alias_works() {
    let root = tempdir().unwrap();
    let state_dir = root.path().join("state");
    let bin_dir = root.path().join("bin");
    let v1_dir = root.path().join("v1");
    let v2_dir = root.path().join("v2");
    create_release_dir(&v1_dir, "v1");
    create_release_dir(&v2_dir, "v2");

    parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "local",
            "--from",
            v1_dir.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--state-dir",
            state_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "local",
            "--from",
            v2_dir.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--state-dir",
            state_dir.to_str().unwrap(),
            "--json",
        ],
    ));

    let rb = parse_json(&run_kepik(
        &state_dir,
        &[
            "rollback",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--state-dir",
            state_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(rb["restored_generation"], 1);
    for name in BINARIES {
        assert_eq!(
            fs::read(bin_dir.join(name)).unwrap(),
            fs::read(v1_dir.join(name)).unwrap()
        );
    }
}

#[test]
fn missing_or_non_executable_source_binary_fails_closed_without_touching_v1() {
    let root = tempdir().unwrap();
    let state_dir = root.path().join("state");
    let bin_dir = root.path().join("bin");
    let v1_dir = root.path().join("v1");
    create_release_dir(&v1_dir, "v1");

    // Install v1 first.
    parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "local",
            "--from",
            v1_dir.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));

    // Case A: incomplete source dir (missing kepik-desktop).
    let incomplete_dir = root.path().join("incomplete");
    write_fake_binary(&incomplete_dir, "kepik", b"#!/bin/sh\necho bad\n", true);
    write_fake_binary(
        &incomplete_dir,
        "kepik-daemon",
        b"#!/bin/sh\necho bad\n",
        true,
    );
    write_fake_binary(&incomplete_dir, "kepik-tui", b"#!/bin/sh\necho bad\n", true);

    let out = run_kepik(
        &state_dir,
        &[
            "install",
            "local",
            "--from",
            incomplete_dir.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("kepik-desktop"),
        "stderr should name the missing binary: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Verify v1 is completely untouched and no stray temp files exist.
    for name in BINARIES {
        assert_eq!(
            fs::read(bin_dir.join(name)).unwrap(),
            fs::read(v1_dir.join(name)).unwrap()
        );
    }
    let bin_entries: Vec<_> = fs::read_dir(&bin_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(
        bin_entries.len(),
        BINARIES.len(),
        "no stray temp files in bin_dir"
    );

    // Case B: non-executable binary in source dir (Unix).
    #[cfg(unix)]
    {
        let nonexec_dir = root.path().join("nonexec");
        create_release_dir(&nonexec_dir, "v2-bad");
        write_fake_binary(
            &nonexec_dir,
            "kepik-daemon",
            b"#!/bin/sh\necho nonexec\n",
            false,
        );

        let out = run_kepik(
            &state_dir,
            &[
                "install",
                "local",
                "--from",
                nonexec_dir.to_str().unwrap(),
                "--bin-dir",
                bin_dir.to_str().unwrap(),
            ],
        );
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("not executable"),
            "stderr should report non-executable binary: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        for name in BINARIES {
            assert_eq!(
                fs::read(bin_dir.join(name)).unwrap(),
                fs::read(v1_dir.join(name)).unwrap()
            );
        }
    }
}

#[test]
fn rollback_without_prior_generation_fails_closed() {
    let root = tempdir().unwrap();
    let state_dir = root.path().join("state");
    let bin_dir = root.path().join("bin");

    // Completely empty state_dir.
    let out = run_kepik(
        &state_dir,
        &[
            "install",
            "rollback",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(!bin_dir.exists());

    // After fresh v1 install (still no previous generation).
    let v1_dir = root.path().join("v1");
    create_release_dir(&v1_dir, "v1");
    parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "local",
            "--from",
            v1_dir.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));

    let out = run_kepik(
        &state_dir,
        &[
            "install",
            "rollback",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no previous generation"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    for name in BINARIES {
        assert_eq!(
            fs::read(bin_dir.join(name)).unwrap(),
            fs::read(v1_dir.join(name)).unwrap()
        );
    }
}

#[test]
fn corrupted_backup_checksum_fails_closed_without_overwriting_live_binaries() {
    let root = tempdir().unwrap();
    let state_dir = root.path().join("state");
    let bin_dir = root.path().join("bin");
    let v1_dir = root.path().join("v1");
    let v2_dir = root.path().join("v2");
    create_release_dir(&v1_dir, "v1");
    create_release_dir(&v2_dir, "v2");

    // Install v1 then update to v2.
    parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "local",
            "--from",
            v1_dir.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "local",
            "--from",
            v2_dir.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));

    // Tamper with one backup binary in gen-1.
    let backup_daemon = state_dir.join("install/previous/gen-1/kepik-daemon");
    fs::write(&backup_daemon, b"#!/bin/sh\necho CORRUPTED\n").unwrap();

    // `install status` must report rollback unavailable with error detail.
    let status = parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "status",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(status["rollback_available"], false);
    assert!(status["rollback_error"]
        .as_str()
        .is_some_and(|msg| msg.contains("checksum mismatch")));

    // `install rollback` must fail closed and leave live v2 binaries untouched.
    let out = run_kepik(
        &state_dir,
        &[
            "install",
            "rollback",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("checksum mismatch"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    for name in BINARIES {
        assert_eq!(
            fs::read(bin_dir.join(name)).unwrap(),
            fs::read(v2_dir.join(name)).unwrap(),
            "live v2 {name} must remain untouched after failed rollback"
        );
    }
}

#[test]
fn refuses_legacy_kern_paths_and_usage_errors() {
    let root = tempdir().unwrap();
    let kern_dir = root.path().join(".kern");
    let bin_dir = root.path().join("bin");
    let v1_dir = root.path().join("v1");
    create_release_dir(&v1_dir, "v1");

    // Refuses --state-dir inside .kern.
    let out = run_kepik(
        &kern_dir,
        &[
            "install",
            "local",
            "--from",
            v1_dir.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(".kern"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!kern_dir.exists());
    assert!(!bin_dir.exists());

    // Refuses duplicate flags and unknown subcommands.
    let state_dir = root.path().join("state");
    let dup = run_kepik(&state_dir, &["install", "status", "--json", "--json"]);
    assert_eq!(dup.status.code(), Some(2));
    let unknown = run_kepik(&state_dir, &["install", "frobnicate"]);
    assert_eq!(unknown.status.code(), Some(2));
}

#[test]
fn legacy_three_binary_generation_installs_and_rolls_back_cleanly() {
    let root = tempdir().unwrap();
    let state_dir = root.path().join("state");
    let bin_dir = root.path().join("bin");
    let v1_dir = root.path().join("release-v1");
    let v2_dir = root.path().join("release-v2");
    create_release_dir(&v1_dir, "v1");
    create_release_dir(&v2_dir, "v2");
    let install = |from: &Path| {
        parse_json(&run_kepik(
            &state_dir,
            &[
                "install",
                "local",
                "--from",
                from.to_str().unwrap(),
                "--bin-dir",
                bin_dir.to_str().unwrap(),
                "--json",
            ],
        ))
    };

    // Generation 1 installs with all four binaries, then is rewritten into
    // the legacy three-binary shape (no desktop live, no desktop recorded).
    let v1 = install(&v1_dir);
    assert_eq!(v1["generation"], 1);
    fs::remove_file(bin_dir.join("kepik-desktop")).unwrap();
    let manifest_path = state_dir.join("install").join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["binaries"]
        .as_object_mut()
        .unwrap()
        .remove("kepik-desktop");
    fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();

    // Installing generation 2 snapshots the legacy subset and installs all
    // four binaries with a rollback path back to generation 1.
    let v2 = install(&v2_dir);
    assert_eq!(v2["generation"], 2);
    assert_eq!(v2["previous_generation"], 1);
    assert_eq!(v2["rollback_available"], true);
    for name in BINARIES {
        assert_eq!(
            fs::read(bin_dir.join(name)).unwrap(),
            fs::read(v2_dir.join(name)).unwrap(),
            "{name} must be the v2 binary"
        );
    }

    // Rollback restores exactly the legacy generation: three binaries back,
    // and the newer desktop removed rather than left mismatched.
    let rolled = parse_json(&run_kepik(
        &state_dir,
        &[
            "install",
            "rollback",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--state-dir",
            state_dir.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(rolled["restored_generation"], 1);
    assert!(
        !bin_dir.join("kepik-desktop").exists(),
        "rollback must not leave the newer desktop beside the legacy generation"
    );
    for name in ["kepik", "kepik-daemon", "kepik-tui"] {
        assert_eq!(
            fs::read(bin_dir.join(name)).unwrap(),
            fs::read(v1_dir.join(name)).unwrap(),
            "{name} must be restored to v1"
        );
    }
}
