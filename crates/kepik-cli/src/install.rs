//! Safe, deterministic, atomic local install, status, and rollback for Kepik.
//!
//! Manages the four user-facing Kepik binaries (`kepik`, `kepik-daemon`,
//! `kepik-tui`, `kepik-desktop`) strictly on the local filesystem:
//!
//! - `kepik install local [--from <dir>] [--bin-dir <dir>] [--state-dir <dir>] [--json]`
//! - `kepik install status [--bin-dir <dir>] [--state-dir <dir>] [--json]`
//! - `kepik install rollback [--bin-dir <dir>] [--state-dir <dir>] [--json]`
//! - `kepik rollback [--bin-dir <dir>] [--state-dir <dir>] [--json]` (alias)
//!
//! Safety guarantees:
//! - Never touches `~/.kern` (refuses any legacy `.kern` path).
//! - Never makes any network call.
//! - Fails closed if any required binary is missing, non-regular, empty, or
//!   non-executable in `--from`.
//! - Computes streaming SHA-256 digests for every binary and writes an atomic
//!   backup snapshot of the previous generation (`<state_dir>/install/previous/gen-<N>/`
//!   + `manifest.json`) BEFORE replacing any live binary.
//! - Stages all replacement binaries as temporary files in `--bin-dir`, fsyncs
//!   and verifies their SHA-256 digests, and atomically renames them into place.
//! - `rollback` verifies every backup binary against its recorded SHA-256 before
//!   touching any live binary, restores atomically, and re-verifies on disk.

use kepik_core::storage::redaction::redact_for_diagnostics;
use serde::{Deserialize, Serialize};
use serde_json::{json, to_string_pretty};
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::output::{out, outln};

/// Platform filename for a required binary (`<name>` on Unix, `<name>.exe` on Windows).
fn binary_filename(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

/// The four user-facing Kepik binaries managed by local install/rollback.
/// Generations installed before `kepik-desktop` joined this set carry only
/// three manifest entries; snapshot and rollback are manifest-driven so
/// those generations stay restorable.
pub const REQUIRED_BINARIES: [&str; 4] = ["kepik", "kepik-daemon", "kepik-tui", "kepik-desktop"];

const MANIFEST_SCHEMA: &str = "kepik.cli.install-manifest/1";
const INSTALL_LOCAL_SCHEMA: &str = "kepik.cli.install-local/1";
const INSTALL_STATUS_SCHEMA: &str = "kepik.cli.install-status/1";
const INSTALL_ROLLBACK_SCHEMA: &str = "kepik.cli.install-rollback/1";

const INSTALL_HELP: &str = "\
Local install, update, and rollback (offline, Kepik state only):
  install local [--from <dir>] [--bin-dir <dir>] [--state-dir <dir>] [--json]
    Atomically install or update kepik, kepik-daemon, kepik-tui, and kepik-desktop from <dir>
    (default: directory of current executable) into <bin-dir> (default: ~/.local/bin).
    Snapshots any existing generation under <state-dir>/install/previous/ before replacing.
  install status [--bin-dir <dir>] [--state-dir <dir>] [--json]
    Read-only report of installed binaries, SHA-256 digests, active generation,
    and rollback snapshot availability.
  install rollback [--bin-dir <dir>] [--state-dir <dir>] [--json]
    Atomically restore the previous generation after verifying backup SHA-256 digests.
  rollback [--bin-dir <dir>] [--state-dir <dir>] [--json]
    Shorthand alias for `install rollback`.
";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct BinaryRecord {
    sha256: String,
    size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstallManifest {
    schema: String,
    generation: u64,
    previous_generation: Option<u64>,
    bin_dir: String,
    source_dir: String,
    installed_at_unix_s: u64,
    binaries: BTreeMap<String, BinaryRecord>,
}

/// Dispatch `kepik install ...`.
pub fn run(args: &mut impl Iterator<Item = String>) -> io::Result<()> {
    match args.next().as_deref() {
        Some("local") => run_local(args),
        Some("status") => run_status(args),
        Some("rollback") => run_rollback(args),
        Some("--help" | "-h") => {
            reject_extra(args)?;
            out!("{INSTALL_HELP}");
            Ok(())
        }
        Some(other) => Err(usage_error(format!(
            "unknown install subcommand: {}",
            diagnostic_argument(other)
        ))),
        None => Err(usage_error("missing install subcommand")),
    }
}

/// Dispatch `kepik rollback ...` or `kepik install rollback ...`.
pub fn run_rollback(args: &mut impl Iterator<Item = String>) -> io::Result<()> {
    let mut bin_dir: Option<PathBuf> = None;
    let mut state_dir: Option<PathBuf> = None;
    let mut json_output = false;
    let mut seen = HashSet::new();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                reject_extra(args)?;
                out!("{INSTALL_HELP}");
                return Ok(());
            }
            "--bin-dir" => {
                check_duplicate(&mut seen, "--bin-dir")?;
                bin_dir = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --bin-dir value"))?,
                ));
            }
            "--state-dir" => {
                check_duplicate(&mut seen, "--state-dir")?;
                state_dir = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --state-dir value"))?,
                ));
            }
            "--json" => {
                check_duplicate(&mut seen, "--json")?;
                json_output = true;
            }
            other => {
                return Err(usage_error(format!(
                    "unexpected argument: {}",
                    diagnostic_argument(other)
                )));
            }
        }
    }

    let bin_dir = resolve_bin_dir(bin_dir)?;
    let state_dir = resolve_state_dir(state_dir)?;
    validate_safe_target_dir(&bin_dir, "--bin-dir")?;
    validate_safe_target_dir(&state_dir, "--state-dir")?;

    let install_root = state_dir.join("install");
    let active_manifest_path = install_root.join("manifest.json");
    let active_manifest = read_manifest(&active_manifest_path).map_err(|error| {
        io::Error::new(
            ErrorKind::NotFound,
            format!("no active install manifest found for rollback: {error}"),
        )
    })?;

    let prev_gen = active_manifest.previous_generation.ok_or_else(|| {
        io::Error::new(
            ErrorKind::NotFound,
            "no previous generation is available for rollback",
        )
    })?;

    let prev_dir = previous_gen_dir(&install_root, prev_gen);
    let prev_manifest_path = prev_dir.join("manifest.json");
    let prev_manifest = read_manifest(&prev_manifest_path).map_err(|error| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("rollback snapshot manifest for generation {prev_gen} is invalid: {error}"),
        )
    })?;
    if prev_manifest.generation != prev_gen {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "rollback snapshot generation mismatch: expected {prev_gen}, found {}",
                prev_manifest.generation
            ),
        ));
    }

    // Fail-closed: verify every backup binary exists, is regular/executable,
    // and matches its recorded SHA-256 BEFORE touching any live binary.
    let verified_sources = verify_backup_snapshot(&prev_dir, &prev_manifest)?;

    fs::create_dir_all(&bin_dir)?;
    let staged = stage_binaries(&bin_dir, &verified_sources)?;
    // Generation consistency: live binaries the restored generation never
    // had (e.g. `kepik-desktop` after rolling back past its introduction)
    // are removed, so no newer-generation binary survives a rollback.
    for name in REQUIRED_BINARIES {
        if !prev_manifest.binaries.contains_key(name) {
            let extra = bin_dir.join(binary_filename(name));
            if extra.is_file() {
                fs::remove_file(&extra)?;
            }
        }
    }
    commit_staged_binaries(&staged)?;

    // Post-restore verification: re-hash restored live binaries on disk.
    for (name, expected) in &prev_manifest.binaries {
        let live_path = bin_dir.join(binary_filename(name));
        let actual = hash_file(&live_path)?;
        if actual.sha256 != expected.sha256 || actual.size_bytes != expected.size_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "post-rollback verification failed for {name}: expected {}, got {}",
                    expected.sha256, actual.sha256
                ),
            ));
        }
    }

    // Update active manifest atomically to reflect the restored generation.
    // Once restored, the consumed previous generation is cleared so a repeated
    // rollback fails closed cleanly instead of silently re-applying.
    let restored_manifest = InstallManifest {
        schema: MANIFEST_SCHEMA.to_owned(),
        generation: prev_manifest.generation,
        previous_generation: None,
        bin_dir: bin_dir.to_string_lossy().into_owned(),
        source_dir: prev_manifest.source_dir.clone(),
        installed_at_unix_s: unix_timestamp_s(),
        binaries: prev_manifest.binaries.clone(),
    };
    write_manifest_atomic(&active_manifest_path, &restored_manifest)?;

    // Remove the consumed backup snapshot directory after durable commit.
    let _ = fs::remove_dir_all(&prev_dir);

    let report = json!({
        "schema": INSTALL_ROLLBACK_SCHEMA,
        "ok": true,
        "rolled_back_from_generation": active_manifest.generation,
        "restored_generation": restored_manifest.generation,
        "bin_dir": diagnostic_path(&bin_dir),
        "state_dir": diagnostic_path(&state_dir),
        "binaries": restored_manifest.binaries,
        "verified": true,
    });

    if json_output {
        outln!("{}", to_string_pretty(&report).map_err(json_error)?);
    } else {
        outln!(
            "kepik rollback — restored generation {} (from generation {})",
            restored_manifest.generation,
            active_manifest.generation
        );
        outln!("  bin dir: {}", diagnostic_path(&bin_dir));
        for (name, rec) in &restored_manifest.binaries {
            outln!("  {name}: sha256:{} ({} bytes)", rec.sha256, rec.size_bytes);
        }
    }
    Ok(())
}

fn run_local(args: &mut impl Iterator<Item = String>) -> io::Result<()> {
    let mut from_dir: Option<PathBuf> = None;
    let mut bin_dir: Option<PathBuf> = None;
    let mut state_dir: Option<PathBuf> = None;
    let mut json_output = false;
    let mut seen = HashSet::new();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                reject_extra(args)?;
                out!("{INSTALL_HELP}");
                return Ok(());
            }
            "--from" => {
                check_duplicate(&mut seen, "--from")?;
                from_dir = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --from value"))?,
                ));
            }
            "--bin-dir" => {
                check_duplicate(&mut seen, "--bin-dir")?;
                bin_dir = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --bin-dir value"))?,
                ));
            }
            "--state-dir" => {
                check_duplicate(&mut seen, "--state-dir")?;
                state_dir = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --state-dir value"))?,
                ));
            }
            "--json" => {
                check_duplicate(&mut seen, "--json")?;
                json_output = true;
            }
            other => {
                return Err(usage_error(format!(
                    "unexpected argument: {}",
                    diagnostic_argument(other)
                )));
            }
        }
    }

    let from_dir = resolve_from_dir(from_dir)?;
    let bin_dir = resolve_bin_dir(bin_dir)?;
    let state_dir = resolve_state_dir(state_dir)?;

    validate_safe_target_dir(&from_dir, "--from")?;
    validate_safe_target_dir(&bin_dir, "--bin-dir")?;
    validate_safe_target_dir(&state_dir, "--state-dir")?;

    if !from_dir.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            format!(
                "source directory does not exist or is not a directory: {}",
                diagnostic_path(&from_dir)
            ),
        ));
    }

    if let (Ok(canon_from), Ok(canon_bin)) =
        (fs::canonicalize(&from_dir), fs::canonicalize(&bin_dir))
    {
        if canon_from == canon_bin {
            return Err(usage_error(
                "--from and --bin-dir must be different directories",
            ));
        }
    }

    // Step 1: Fail-closed verification of all required binaries in --from.
    let mut source_entries: Vec<(String, PathBuf, BinaryRecord)> =
        Vec::with_capacity(REQUIRED_BINARIES.len());
    let mut source_records = BTreeMap::new();
    for name in REQUIRED_BINARIES {
        let src_path = from_dir.join(binary_filename(name));
        validate_executable_binary(&src_path, name)?;
        let record = hash_file(&src_path)?;
        source_records.insert(name.to_owned(), record.clone());
        source_entries.push((name.to_owned(), src_path, record));
    }

    let install_root = state_dir.join("install");
    let active_manifest_path = install_root.join("manifest.json");
    let existing_manifest = read_manifest(&active_manifest_path).ok();

    // Step 2: Snapshot the live generation atomically BEFORE touching any
    // live binary, whenever a manifest exists or every required binary is
    // already present. A manifest from before `kepik-desktop` joined the
    // set snapshots only the binaries that generation actually has.
    let all_live_present = REQUIRED_BINARIES
        .iter()
        .all(|name| bin_dir.join(binary_filename(name)).is_file());
    let snapshot_existing = existing_manifest.is_some() || all_live_present;

    let (new_gen, previous_generation) = if snapshot_existing {
        let prev_gen = existing_manifest
            .as_ref()
            .map(|m| m.generation)
            .unwrap_or(0);
        let next_gen = prev_gen.saturating_add(1);
        snapshot_live_generation(
            &bin_dir,
            &install_root,
            prev_gen,
            existing_manifest
                .as_ref()
                .map(|m| m.source_dir.as_str())
                .unwrap_or("<pre-existing>"),
        )?;
        (next_gen, Some(prev_gen))
    } else {
        let next_gen = existing_manifest
            .as_ref()
            .map(|m| m.generation.saturating_add(1))
            .unwrap_or(1);
        (next_gen, None)
    };

    // Step 3: Stage all new binaries as temp files in --bin-dir, fsync,
    // verify their SHA-256 checksums, then atomically rename into place.
    fs::create_dir_all(&bin_dir)?;
    let staged = stage_binaries(&bin_dir, &source_entries)?;
    commit_staged_binaries(&staged)?;

    // Step 4: Write active manifest atomically.
    fs::create_dir_all(&install_root)?;
    let new_manifest = InstallManifest {
        schema: MANIFEST_SCHEMA.to_owned(),
        generation: new_gen,
        previous_generation,
        bin_dir: bin_dir.to_string_lossy().into_owned(),
        source_dir: from_dir.to_string_lossy().into_owned(),
        installed_at_unix_s: unix_timestamp_s(),
        binaries: source_records.clone(),
    };
    write_manifest_atomic(&active_manifest_path, &new_manifest)?;

    // Clean up any stale older backup generations other than `previous_generation`.
    prune_old_backups(&install_root, previous_generation);

    let report = json!({
        "schema": INSTALL_LOCAL_SCHEMA,
        "ok": true,
        "generation": new_manifest.generation,
        "previous_generation": new_manifest.previous_generation,
        "rollback_available": new_manifest.previous_generation.is_some(),
        "source_dir": diagnostic_path(&from_dir),
        "bin_dir": diagnostic_path(&bin_dir),
        "state_dir": diagnostic_path(&state_dir),
        "binaries": source_records,
    });

    if json_output {
        outln!("{}", to_string_pretty(&report).map_err(json_error)?);
    } else {
        outln!(
            "kepik install local — installed generation {}{}",
            new_manifest.generation,
            match new_manifest.previous_generation {
                Some(prev) => format!(" (rollback snapshot: generation {prev})"),
                None => String::new(),
            }
        );
        outln!("  source dir: {}", diagnostic_path(&from_dir));
        outln!("  bin dir: {}", diagnostic_path(&bin_dir));
        for (name, rec) in &new_manifest.binaries {
            outln!("  {name}: sha256:{} ({} bytes)", rec.sha256, rec.size_bytes);
        }
    }
    Ok(())
}

fn run_status(args: &mut impl Iterator<Item = String>) -> io::Result<()> {
    let mut bin_dir: Option<PathBuf> = None;
    let mut state_dir: Option<PathBuf> = None;
    let mut json_output = false;
    let mut seen = HashSet::new();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                reject_extra(args)?;
                out!("{INSTALL_HELP}");
                return Ok(());
            }
            "--bin-dir" => {
                check_duplicate(&mut seen, "--bin-dir")?;
                bin_dir = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --bin-dir value"))?,
                ));
            }
            "--state-dir" => {
                check_duplicate(&mut seen, "--state-dir")?;
                state_dir = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --state-dir value"))?,
                ));
            }
            "--json" => {
                check_duplicate(&mut seen, "--json")?;
                json_output = true;
            }
            other => {
                return Err(usage_error(format!(
                    "unexpected argument: {}",
                    diagnostic_argument(other)
                )));
            }
        }
    }

    let bin_dir = resolve_bin_dir(bin_dir)?;
    let state_dir = resolve_state_dir(state_dir)?;
    validate_safe_target_dir(&bin_dir, "--bin-dir")?;
    validate_safe_target_dir(&state_dir, "--state-dir")?;

    let install_root = state_dir.join("install");
    let active_manifest_path = install_root.join("manifest.json");
    let active_manifest = read_manifest(&active_manifest_path).ok();

    let mut binaries_report = BTreeMap::new();
    let mut all_installed = true;
    let mut all_match_manifest = active_manifest.is_some();

    for name in REQUIRED_BINARIES {
        let path = bin_dir.join(binary_filename(name));
        let meta = fs::metadata(&path).ok();
        let present = meta.as_ref().is_some_and(|m| m.is_file());
        let executable = meta.as_ref().is_some_and(is_executable);
        let record = if present { hash_file(&path).ok() } else { None };
        let manifest_rec = active_manifest.as_ref().and_then(|m| m.binaries.get(name));
        let matches_manifest = match (&record, manifest_rec) {
            (Some(actual), Some(expected)) => actual == expected,
            _ => false,
        };
        if !present || !executable {
            all_installed = false;
        }
        if !matches_manifest {
            all_match_manifest = false;
        }
        binaries_report.insert(
            name.to_owned(),
            json!({
                "path": diagnostic_path(&path),
                "present": present,
                "executable": executable,
                "size_bytes": record.as_ref().map(|r| r.size_bytes),
                "sha256": record.as_ref().map(|r| r.sha256.as_str()),
                "manifest_sha256": manifest_rec.map(|r| r.sha256.as_str()),
                "matches_manifest": matches_manifest,
            }),
        );
    }

    let (rollback_available, rollback_generation, rollback_error) =
        match active_manifest.as_ref().and_then(|m| m.previous_generation) {
            Some(prev_gen) => {
                let prev_dir = previous_gen_dir(&install_root, prev_gen);
                match read_manifest(&prev_dir.join("manifest.json"))
                    .and_then(|m| verify_backup_snapshot(&prev_dir, &m).map(|_| m))
                {
                    Ok(_) => (true, Some(prev_gen), None),
                    Err(error) => (false, Some(prev_gen), Some(error.to_string())),
                }
            }
            None => (false, None, None),
        };

    let report = json!({
        "schema": INSTALL_STATUS_SCHEMA,
        "bin_dir": diagnostic_path(&bin_dir),
        "state_dir": diagnostic_path(&state_dir),
        "installed": all_installed,
        "active_generation": active_manifest.as_ref().map(|m| m.generation),
        "manifest_matches_live": all_match_manifest,
        "binaries": binaries_report,
        "rollback_available": rollback_available,
        "rollback_generation": rollback_generation,
        "rollback_error": rollback_error,
        "state_mutated": false,
    });

    if json_output {
        outln!("{}", to_string_pretty(&report).map_err(json_error)?);
    } else {
        outln!("kepik install status — read-only");
        outln!("  bin dir: {}", diagnostic_path(&bin_dir));
        outln!("  state dir: {}", diagnostic_path(&state_dir));
        outln!("  installed: {}", if all_installed { "yes" } else { "no" });
        outln!(
            "  active generation: {}",
            active_manifest
                .as_ref()
                .map(|m| m.generation.to_string())
                .unwrap_or_else(|| "none".to_owned())
        );
        outln!(
            "  rollback available: {}",
            if rollback_available {
                format!(
                    "yes (generation {})",
                    rollback_generation.unwrap_or_default()
                )
            } else if let Some(err) = &rollback_error {
                format!("no ({err})")
            } else {
                "no".to_owned()
            }
        );
        for name in REQUIRED_BINARIES {
            let entry = &report["binaries"][name];
            let state = if entry["present"] == true && entry["executable"] == true {
                format!("sha256:{}", entry["sha256"].as_str().unwrap_or("unknown"))
            } else if entry["present"] == true {
                "present (not executable)".to_owned()
            } else {
                "missing".to_owned()
            };
            outln!("  {name}: {state}");
        }
    }
    Ok(())
}

struct StagedBinary {
    temp_path: PathBuf,
    target_path: PathBuf,
}

impl Drop for StagedBinary {
    fn drop(&mut self) {
        if self.temp_path.exists() {
            let _ = fs::remove_file(&self.temp_path);
        }
    }
}

fn stage_binaries(
    bin_dir: &Path,
    sources: &[(String, PathBuf, BinaryRecord)],
) -> io::Result<Vec<StagedBinary>> {
    let mut staged = Vec::with_capacity(sources.len());
    for (name, src_path, expected) in sources {
        let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let file_name = binary_filename(name);
        let temp_name = format!(".{file_name}.kepik-tmp.{}.{nonce}", std::process::id());
        let temp_path = bin_dir.join(temp_name);
        let target_path = bin_dir.join(&file_name);

        copy_executable_atomic_temp(src_path, &temp_path)?;
        let actual = hash_file(&temp_path)?;
        if actual != *expected {
            let _ = fs::remove_file(&temp_path);
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "staged binary checksum mismatch for {name}: expected {}, got {}",
                    expected.sha256, actual.sha256
                ),
            ));
        }

        staged.push(StagedBinary {
            temp_path,
            target_path,
        });
    }
    Ok(staged)
}

fn commit_staged_binaries(staged: &[StagedBinary]) -> io::Result<()> {
    for item in staged {
        fs::rename(&item.temp_path, &item.target_path)?;
    }
    if let Some(parent) = staged.first().and_then(|item| item.target_path.parent()) {
        sync_dir_best_effort(parent);
    }
    Ok(())
}

fn snapshot_live_generation(
    bin_dir: &Path,
    install_root: &Path,
    prev_gen: u64,
    source_dir: &str,
) -> io::Result<()> {
    let previous_root = install_root.join("previous");
    fs::create_dir_all(&previous_root)?;

    let final_dir = previous_gen_dir(install_root, prev_gen);
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let staging_dir = previous_root.join(format!(
        ".gen-{prev_gen}.tmp.{}.{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&staging_dir)?;

    let result = (|| -> io::Result<()> {
        let mut records = BTreeMap::new();
        for name in REQUIRED_BINARIES {
            let file_name = binary_filename(name);
            let live_path = bin_dir.join(&file_name);
            // A generation predating a required binary (e.g. three-binary
            // installs before `kepik-desktop` joined) snapshots only the
            // binaries it actually has; the manifest records that subset.
            if !live_path.is_file() {
                continue;
            }
            let live_record = hash_file(&live_path)?;
            let backup_path = staging_dir.join(&file_name);
            copy_executable_atomic_temp(&live_path, &backup_path)?;
            let copied_record = hash_file(&backup_path)?;
            if copied_record != live_record {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("backup snapshot checksum mismatch for {name}"),
                ));
            }
            records.insert(name.to_owned(), live_record);
        }

        let manifest = InstallManifest {
            schema: MANIFEST_SCHEMA.to_owned(),
            generation: prev_gen,
            previous_generation: None,
            bin_dir: bin_dir.to_string_lossy().into_owned(),
            source_dir: source_dir.to_owned(),
            installed_at_unix_s: unix_timestamp_s(),
            binaries: records,
        };
        write_manifest_atomic(&staging_dir.join("manifest.json"), &manifest)?;
        sync_dir_best_effort(&staging_dir);

        if final_dir.exists() {
            fs::remove_dir_all(&final_dir)?;
        }
        fs::rename(&staging_dir, &final_dir)?;
        sync_dir_best_effort(&previous_root);
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    result
}

fn verify_backup_snapshot(
    prev_dir: &Path,
    prev_manifest: &InstallManifest,
) -> io::Result<Vec<(String, PathBuf, BinaryRecord)>> {
    // Manifest-driven: a generation is restored exactly as recorded, even
    // when it predates binaries added to REQUIRED_BINARIES later.
    let mut verified = Vec::with_capacity(prev_manifest.binaries.len());
    for (name, expected) in &prev_manifest.binaries {
        let backup_path = prev_dir.join(binary_filename(name.as_str()));
        validate_executable_binary(&backup_path, name)?;
        let actual = hash_file(&backup_path)?;
        if actual.sha256 != expected.sha256 || actual.size_bytes != expected.size_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "rollback backup checksum mismatch for {name}: expected {}, got {}",
                    expected.sha256, actual.sha256
                ),
            ));
        }
        verified.push((name.to_owned(), backup_path, actual));
    }
    Ok(verified)
}

fn prune_old_backups(install_root: &Path, keep_generation: Option<u64>) {
    let previous_root = install_root.join("previous");
    let keep_name = keep_generation.map(|g| format!("gen-{g}"));
    let Ok(entries) = fs::read_dir(&previous_root) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        if keep_name.as_deref().is_some_and(|keep| name == keep) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let _ = fs::remove_dir_all(path);
        } else {
            let _ = fs::remove_file(path);
        }
    }
}

fn previous_gen_dir(install_root: &Path, generation: u64) -> PathBuf {
    install_root
        .join("previous")
        .join(format!("gen-{generation}"))
}

fn copy_executable_atomic_temp(src: &Path, dst: &Path) -> io::Result<()> {
    let mut input = File::open(src)?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(dst)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    drop(output);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let src_mode = fs::metadata(src)?.permissions().mode();
        let mode = (src_mode & 0o777) | 0o755;
        fs::set_permissions(dst, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

fn write_manifest_atomic(path: &Path, manifest: &InstallManifest) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "manifest path has no parent"))?;
    fs::create_dir_all(parent)?;

    let bytes = serde_json::to_vec_pretty(manifest).map_err(json_error)?;
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(".manifest.json.tmp.{}.{nonce}", std::process::id()));

    let write_res = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(&bytes)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(error) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }

    fs::rename(&temp_path, path)?;
    sync_dir_best_effort(parent);
    Ok(())
}

fn read_manifest(path: &Path) -> io::Result<InstallManifest> {
    let bytes = fs::read(path)?;
    let manifest: InstallManifest = serde_json::from_slice(&bytes).map_err(json_error)?;
    if manifest.schema != MANIFEST_SCHEMA {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("unexpected manifest schema: {}", manifest.schema),
        ));
    }
    Ok(manifest)
}

fn validate_executable_binary(path: &Path, name: &str) -> io::Result<()> {
    let meta = fs::metadata(path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "required binary `{name}` is missing or unreadable at {}",
                diagnostic_path(path)
            ),
        )
    })?;
    if !meta.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!(
                "required binary `{name}` is not a regular file: {}",
                diagnostic_path(path)
            ),
        ));
    }
    if meta.len() == 0 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "required binary `{name}` is empty: {}",
                diagnostic_path(path)
            ),
        ));
    }
    if !is_executable(&meta) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "required binary `{name}` is not executable: {}",
                diagnostic_path(path)
            ),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.is_file() && (meta.permissions().mode() & 0o111) != 0
}

#[cfg(not(unix))]
fn is_executable(meta: &fs::Metadata) -> bool {
    meta.is_file()
}

fn resolve_from_dir(explicit: Option<PathBuf>) -> io::Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    let exe = env::current_exe().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not resolve current executable path (pass --from <dir>): {error}"),
        )
    })?;
    exe.parent().map(Path::to_path_buf).ok_or_else(|| {
        io::Error::new(
            ErrorKind::NotFound,
            "current executable has no parent directory (pass --from <dir>)",
        )
    })
}

fn home_dir() -> Option<PathBuf> {
    if let Some(home) = env::var_os("HOME") {
        return Some(PathBuf::from(home));
    }
    #[cfg(windows)]
    if let Some(profile) = env::var_os("USERPROFILE") {
        return Some(PathBuf::from(profile));
    }
    None
}

fn resolve_bin_dir(explicit: Option<PathBuf>) -> io::Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    home_dir()
        .map(|home| home.join(".local").join("bin"))
        .ok_or_else(|| usage_error("HOME is not set; pass --bin-dir <dir> explicitly"))
}

fn resolve_state_dir(explicit: Option<PathBuf>) -> io::Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    if let Some(home) = env::var_os("KEPIK_HOME") {
        return Ok(PathBuf::from(home));
    }
    home_dir().map(|home| home.join(".kepik")).ok_or_else(|| {
        usage_error("KEPIK_HOME and HOME are not set; pass --state-dir <dir> explicitly")
    })
}

fn validate_safe_target_dir(path: &Path, flag_name: &str) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Err(usage_error(format!("{flag_name} must not be empty")));
    }
    if is_legacy_kern_path(path) {
        return Err(usage_error(format!(
            "{flag_name} refuses legacy ~/.kern paths: {}",
            diagnostic_path(path)
        )));
    }
    Ok(())
}

fn is_legacy_kern_path(path: &Path) -> bool {
    if path
        .components()
        .any(|component| matches!(component, Component::Normal(name) if name == ".kern"))
    {
        return true;
    }
    let Some(home) = env::var_os("HOME") else {
        return false;
    };
    let legacy = Path::new(&home).join(".kern");
    match (fs::canonicalize(path), fs::canonicalize(legacy)) {
        (Ok(resolved), Ok(legacy_resolved)) => resolved.starts_with(legacy_resolved),
        _ => false,
    }
}

fn sync_dir_best_effort(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

fn unix_timestamp_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn check_duplicate(seen: &mut HashSet<&'static str>, flag: &'static str) -> io::Result<()> {
    if !seen.insert(flag) {
        return Err(usage_error(format!("duplicate argument: {flag}")));
    }
    Ok(())
}

fn reject_extra(args: &mut impl Iterator<Item = String>) -> io::Result<()> {
    if let Some(extra) = args.next() {
        return Err(usage_error(format!(
            "unexpected argument: {}",
            diagnostic_argument(&extra)
        )));
    }
    Ok(())
}

fn diagnostic_argument(value: &str) -> String {
    redact_for_diagnostics(value)
}

fn diagnostic_path(path: &Path) -> String {
    redact_for_diagnostics(&path.to_string_lossy())
}

fn usage_error(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

fn json_error(error: serde_json::Error) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error)
}

fn hash_file(path: &Path) -> io::Result<BinaryRecord> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total_bytes = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total_bytes = total_bytes.saturating_add(n as u64);
    }
    Ok(BinaryRecord {
        sha256: to_hex(&hasher.finalize()),
        size_bytes: total_bytes,
    })
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Self-contained FIPS 180-4 SHA-256 streaming hasher (zero external deps).
struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len_bits: u64,
}

impl Sha256 {
    const INIT: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: Self::INIT,
            block: [0u8; 64],
            block_len: 0,
            total_len_bits: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len_bits = self.total_len_bits.wrapping_add((data.len() as u64) * 8);

        if self.block_len > 0 {
            let take = (64 - self.block_len).min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                let block = self.block;
                self.compress(&block);
                self.block_len = 0;
            }
        }

        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }

        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len_bits;
        self.block[self.block_len] = 0x80;
        self.block_len += 1;

        if self.block_len > 56 {
            self.block[self.block_len..64].fill(0);
            let block = self.block;
            self.compress(&block);
            self.block_len = 0;
        }

        self.block[self.block_len..56].fill(0);
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.block;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (&k, &word) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha256_hex(input: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(input);
        to_hex(&h.finalize())
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // Chunked streaming update must match single-shot.
        let mut h = Sha256::new();
        for chunk in b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".chunks(7) {
            h.update(chunk);
        }
        assert_eq!(
            to_hex(&h.finalize()),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn refuses_legacy_kern_paths() {
        assert!(is_legacy_kern_path(Path::new("/tmp/.kern")));
        assert!(is_legacy_kern_path(Path::new("/tmp/.kern/install")));
        assert!(!is_legacy_kern_path(Path::new("/tmp/.kepik/install")));
    }
}
