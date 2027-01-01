//! Read-only native retention inventory. It proposes no deletion when reference
//! evidence is incomplete. There is intentionally no apply function; candidates
//! are not authorization to erase sessions, scratch, archives or checkpoints.
use super::*;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeRetentionCandidate {
    pub path: String,
    pub session_id: String,
    pub kind: String,
    pub bytes: u64,
    pub journal_sha256: String,
    pub content_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeRetentionInspection {
    pub schema: String,
    pub scanned_sessions: usize,
    pub orphan_candidates: Vec<NativeRetentionCandidate>,
    pub scratch_candidates: Vec<NativeRetentionCandidate>,
    pub kept_referenced: usize,
    pub skipped_open: usize,
    pub skipped_young: usize,
    pub blocked_sessions: BTreeMap<String, String>,
    pub warnings: Vec<String>,
    pub references_complete: bool,
    pub mutation_performed: bool,
    pub apply_available: bool,
}

/// Inspect only an explicit native root. All native sessions (including names
/// not eligible for pruning) contribute references; only strict timestamp IDs
/// are candidates. Archives and original import evidence are never pruned.
pub fn inspect_native_retention(
    home: &Path,
    now: SystemTime,
    orphan_age: Duration,
    scratch_age: Duration,
    keep: &[String],
) -> io::Result<NativeRetentionInspection> {
    let mut report = NativeRetentionInspection {
        schema: "kepik.native.retention-inspection/1".into(),
        scanned_sessions: 0,
        orphan_candidates: Vec::new(),
        scratch_candidates: Vec::new(),
        kept_referenced: 0,
        skipped_open: 0,
        skipped_young: 0,
        blocked_sessions: BTreeMap::new(),
        warnings: Vec::new(),
        references_complete: true,
        mutation_performed: false,
        apply_available: false,
    };
    let sessions = home.join("sessions");
    match fs::symlink_metadata(&sessions) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(report),
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native retention sessions root must be a regular directory",
            ))
        }
        Err(error) => return Err(error),
    }
    let sessions = fs::canonicalize(&sessions)?;
    let before_inventory = history_inventory(&sessions)?;
    let mut references = HashSet::new();
    let mut snapshots = Vec::new();
    let mut identities = BTreeMap::new();
    let mut directories = fs::read_dir(&sessions)?.collect::<Result<Vec<_>, _>>()?;
    directories.sort_by_key(|entry| entry.file_name());
    for entry in directories {
        let id = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type()?.is_dir() {
            if entry.file_type()?.is_symlink() {
                report.references_complete = false;
                report.blocked_sessions.insert(
                    id,
                    "symlink session entry hides possible reference history".into(),
                );
            }
            continue;
        }
        let directory = entry.path();
        let path = directory.join("events.jsonl");
        let inspected = (|| -> io::Result<(NativeJournal, String, bool)> {
            let journal = NativeJournal::open(&path)?;
            if !journal.warnings.is_empty() {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "native journal has a torn suffix",
                ));
            }
            let raw = fs::read(&path)?;
            let hash = sha256_hex(&raw);
            if hash != format!("{:x}", journal.prefix_hash.clone().finalize()) {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "native journal changed during retention read",
                ));
            }
            for event in &journal.events {
                collect_refs(
                    &serde_json::to_value(event).map_err(json_error)?,
                    &mut references,
                );
            }
            let mut historical_user = false;
            let mut histories = Vec::new();
            for artifact in fs::read_dir(&directory)? {
                let artifact = artifact?;
                let name = artifact.file_name().to_string_lossy().into_owned();
                if name == "events.jsonl"
                    || name == "migration-source.jsonl"
                    || !name.ends_with(".jsonl")
                {
                    continue;
                }
                if !artifact.file_type()?.is_file() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "native history is not a regular file",
                    ));
                }
                histories.push(artifact.path());
            }
            let backups = directory.join("restore-backups");
            match fs::symlink_metadata(&backups) {
                Ok(metadata) if metadata.is_dir() => {
                    let mut files = Vec::new();
                    collect_regular_tree(&backups, &mut files)?;
                    histories.extend(files.into_iter().filter(|path| {
                        path.extension().and_then(|extension| extension.to_str()) == Some("jsonl")
                    }));
                }
                Ok(_) => {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "native backups are not a regular history tree",
                    ))
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            for artifact in histories {
                let raw = fs::read(&artifact)?;
                let mut ids = HashSet::new();
                // Tail archives keep their original native sequence positions.
                // Accept their declared starting position, then require dense
                // positions/unique IDs throughout the entire retained stream.
                let start = raw
                    .split(|byte| *byte == b'\n')
                    .find(|line| !line.is_empty())
                    .map(|line| {
                        serde_json::from_slice::<NativeEvent>(line)
                            .map(|event| event.seq)
                            .map_err(json_error)
                    })
                    .transpose()?
                    .unwrap_or(0);
                let (events, warnings, valid) = parse_native_records(&raw, start, &mut ids)?;
                if !warnings.is_empty() || valid != raw.len() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "native history is incomplete",
                    ));
                }
                for event in events {
                    historical_user |= event.kind == "user";
                    collect_refs(
                        &serde_json::to_value(event).map_err(json_error)?,
                        &mut references,
                    );
                }
                identities.insert(artifact, sha256_hex(&raw));
            }
            let imported = directory.join("migration-source.jsonl");
            let imported_metadata = match fs::symlink_metadata(&imported) {
                Ok(metadata) => Some(metadata),
                Err(error) if error.kind() == ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            if let Some(metadata) = imported_metadata {
                if !metadata.is_file() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "import source evidence is not regular",
                    ));
                }
                let raw = fs::read(&imported)?;
                let (events, warnings) = converted_events(&raw)?;
                if !warnings.is_empty() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "import evidence has warnings; retention unqualified",
                    ));
                }
                historical_user |= events.iter().any(|event| event.kind == "user");
                // Source pointers may be old locations; include exact strings
                // as additional roots, never guess or rewrite them here.
                for event in events {
                    collect_refs(
                        &serde_json::to_value(event).map_err(json_error)?,
                        &mut references,
                    );
                }
                identities.insert(imported, sha256_hex(&raw));
            }
            Ok((journal, hash, historical_user))
        })();
        match inspected {
            Ok((journal, hash, historical_user)) => {
                identities.insert(path.clone(), hash.clone());
                snapshots.push((id, directory, path, journal, hash, historical_user));
            }
            Err(error) => {
                report.references_complete = false;
                report.blocked_sessions.insert(id, error.to_string());
            }
        }
    }
    for (id, directory, path, journal, hash, historical_user) in snapshots {
        if !strict_prune_id(&id) {
            continue;
        }
        report.scanned_sessions += 1;
        if keep.iter().any(|keep| keep == &id) {
            report
                .blocked_sessions
                .insert(id, "explicit keep ID".into());
            continue;
        }
        if directory
            .join(".restore-intent.json")
            .symlink_metadata()
            .is_ok()
        {
            report
                .blocked_sessions
                .insert(id, "pending native restore intent".into());
            continue;
        }
        if lease_busy(&directory)? {
            report
                .blocked_sessions
                .insert(id, "active turn lease".into());
            continue;
        }
        let old = old_enough(&fs::metadata(&path)?, now, orphan_age)?;
        let orphan = !historical_user && !journal.events.iter().any(|event| event.kind == "user");
        if orphan && old && report.references_complete {
            let local = retention_path(&directory);
            let externally_referenced = references.iter().any(|reference| {
                let path = Path::new(reference);
                path.starts_with(&directory) || (cfg!(windows) && path.starts_with(&local))
            });
            if !externally_referenced {
                match tree_bytes(&directory) {
                    Ok(bytes) => report.orphan_candidates.push(NativeRetentionCandidate {
                        path: local.to_string_lossy().into_owned(),
                        session_id: id.clone(),
                        kind: "orphan_session".into(),
                        bytes,
                        journal_sha256: hash.clone(),
                        content_sha256: None,
                    }),
                    Err(error) => {
                        report
                            .blocked_sessions
                            .insert(id.clone(), error.to_string());
                        continue;
                    }
                }
            }
        } else if orphan && !old {
            report.skipped_young += 1;
        }
        if journal.turn_is_open() {
            report.skipped_open += 1;
            continue;
        }
        let scratch = directory.join("scratch");
        match fs::symlink_metadata(&scratch) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                report
                    .blocked_sessions
                    .insert(id, "scratch root is not a regular directory".into());
                continue;
            }
            Err(error) => return Err(error),
        }
        let mut files = Vec::new();
        if let Err(error) = collect_regular_tree(&scratch, &mut files) {
            report.blocked_sessions.insert(id, error.to_string());
            continue;
        }
        for file in files {
            let local = retention_path(&file);
            let text = local.to_string_lossy();
            if references.contains(text.as_ref())
                || (cfg!(windows) && references.contains(file.to_string_lossy().as_ref()))
            {
                report.kept_referenced += 1;
                continue;
            }
            let metadata = fs::metadata(&file)?;
            if !old_enough(&metadata, now, scratch_age)? {
                report.skipped_young += 1;
                continue;
            }
            if report.references_complete {
                report.scratch_candidates.push(NativeRetentionCandidate {
                    path: text.into_owned(),
                    session_id: id.clone(),
                    kind: "unreferenced_scratch".into(),
                    bytes: metadata.len(),
                    journal_sha256: hash.clone(),
                    content_sha256: Some(sha256_hex(&fs::read(&file)?)),
                });
            }
        }
    }
    for (path, expected) in identities {
        if fs::read(&path).map(|raw| sha256_hex(&raw)).ok().as_ref() != Some(&expected) {
            report.references_complete = false;
            report
                .warnings
                .push("native journals/history changed during retention inspection".into());
            break;
        }
    }
    if history_inventory(&sessions)? != before_inventory {
        report.references_complete = false;
        report
            .warnings
            .push("native session/history file set changed during retention inspection".into());
    }
    if !report.references_complete {
        report.orphan_candidates.clear();
        report.scratch_candidates.clear();
        report
            .warnings
            .push("incomplete global reference evidence; no retention candidates qualified".into());
    }
    report.orphan_candidates.sort_by(|a, b| a.path.cmp(&b.path));
    report
        .scratch_candidates
        .sort_by(|a, b| a.path.cmp(&b.path));
    Ok(report)
}

// Windows canonicalization adds a verbatim prefix that offload paths may lack.
// Compare both spellings of inventoried paths, never resolving journal input.
// Keep all filesystem operations on the original canonical tree.
fn retention_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    #[cfg(windows)]
    if let Ok(local) = normalize_native_target(path) {
        return std::borrow::Cow::Owned(local);
    }
    std::borrow::Cow::Borrowed(path)
}

fn strict_prune_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() >= 32
        && bytes.get(8) == Some(&b'-')
        && bytes.get(15) == Some(&b'-')
        && bytes[..8].iter().all(u8::is_ascii_digit)
        && bytes[9..15].iter().all(u8::is_ascii_digit)
        && bytes[16..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn collect_refs(value: &Value, refs: &mut HashSet<String>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if matches!(key.as_str(), "report_path" | "content_ref") {
                    if let Some(path) = value.as_str().filter(|path| !path.is_empty()) {
                        refs.insert(path.into());
                    }
                }
                collect_refs(value, refs);
            }
        }
        Value::Array(values) => {
            for value in values {
                collect_refs(value, refs);
            }
        }
        _ => {}
    }
}

fn old_enough(metadata: &fs::Metadata, now: SystemTime, minimum: Duration) -> io::Result<bool> {
    Ok(now
        .duration_since(metadata.modified()?)
        .is_ok_and(|age| age >= minimum))
}

fn lease_busy(directory: &Path) -> io::Result<bool> {
    let path = directory.join(".turn.lock");
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Ok(true),
        Err(error) => return Err(error),
    }
    let file = File::open(path)?;
    match FileExt::try_lock_shared(&file) {
        Ok(()) => {
            FileExt::unlock(&file)?;
            Ok(false)
        }
        Err(error)
            if error.kind() == ErrorKind::WouldBlock
                || error.raw_os_error().is_some_and(|code| {
                    Some(code) == fs2::lock_contended_error().raw_os_error()
                }) =>
        {
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

fn collect_regular_tree(root: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect_regular_tree(&entry.path(), files)?;
        } else if kind.is_file() {
            files.push(entry.path());
        } else {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "retention tree contains symlink or special file; keep it",
            ));
        }
    }
    Ok(())
}

fn tree_bytes(root: &Path) -> io::Result<u64> {
    let mut files = Vec::new();
    collect_regular_tree(root, &mut files)?;
    files.into_iter().try_fold(0_u64, |bytes, path| {
        bytes
            .checked_add(fs::metadata(path)?.len())
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "retention size overflow"))
    })
}

fn history_inventory(sessions: &Path) -> io::Result<BTreeMap<PathBuf, (u64, Option<SystemTime>)>> {
    fn visit(
        directory: &Path,
        output: &mut BTreeMap<PathBuf, (u64, Option<SystemTime>)>,
    ) -> io::Result<()> {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                // Scratch/checkpoints are not journal streams; never traverse
                // their potentially large file trees just to pin references.
                if matches!(
                    entry.file_name().to_str(),
                    Some("scratch" | "ckpt" | "locks")
                ) {
                    continue;
                }
                visit(&path, output)?;
            } else if path.extension().and_then(|extension| extension.to_str()) == Some("jsonl") {
                let metadata = entry.metadata()?;
                output.insert(path, (metadata.len(), metadata.modified().ok()));
            }
        }
        Ok(())
    }
    let mut inventory = BTreeMap::new();
    visit(sessions, &mut inventory)?;
    Ok(inventory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    const A: &str = "20261001-120000-aaaaaaaaaaaaaaaa";
    const B: &str = "20261002-120000-bbbbbbbbbbbbbbbb";
    const C: &str = "20261003-120000-cccccccccccccccc";

    fn inspect(home: &Path, keep: &[String]) -> NativeRetentionInspection {
        inspect_native_retention(
            home,
            SystemTime::now() + Duration::from_secs(172800),
            Duration::from_secs(3600),
            Duration::from_secs(3600),
            keep,
        )
        .unwrap()
    }

    fn closed(home: &Path, id: &str) -> NativeJournal {
        let mut journal = NativeJournal::create_session(home, id, Map::new()).unwrap();
        journal.append("user", Map::new()).unwrap();
        journal.append("turn_end", Map::new()).unwrap();
        journal
    }

    #[test]
    fn native_retention_is_read_only_and_keeps_exact_nested_cross_session_references() {
        let root = tempdir().unwrap();
        let mut first = closed(root.path(), A);
        let mut second = closed(root.path(), B);
        let retained = first.offload("retained", b"keep").unwrap();
        let unreferenced = first.offload("orphan", b"candidate").unwrap();
        second
            .append(
                "note",
                serde_json::json!({"items":[{"content_ref":retained}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        first.append("meta", Map::new()).unwrap();
        let before = source_tree_sha256(root.path()).unwrap();
        let report = inspect(root.path(), &[]);
        assert!(report.references_complete);
        assert_eq!(report.kept_referenced, 1);
        assert_eq!(report.scratch_candidates.len(), 1);
        assert_eq!(
            report.scratch_candidates[0].path,
            unreferenced.to_string_lossy()
        );
        assert!(!report.mutation_performed);
        assert!(!report.apply_available);
        assert_eq!(source_tree_sha256(root.path()).unwrap(), before);
        assert_eq!(fs::read(retained).unwrap(), b"keep");
    }

    #[test]
    fn retention_protects_local_and_canonical_references_without_matching_by_filename() {
        let root = tempdir().unwrap();
        let orphan = NativeJournal::create_session(root.path(), A, Map::new()).unwrap();
        let local = orphan.offload("held", b"proof").unwrap();
        let mut other = closed(root.path(), B);
        let canonical = fs::canonicalize(other.offload("report", b"report").unwrap()).unwrap();
        let candidate = other.offload("held", b"proof").unwrap();
        assert_eq!(local.file_name(), candidate.file_name());
        other
            .append(
                "note",
                serde_json::json!({"content_ref":local, "report_path":canonical})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let report = inspect(&fs::canonicalize(root.path()).unwrap(), &[]);
        assert!(report.references_complete);
        assert!(report.orphan_candidates.is_empty());
        assert_eq!(report.kept_referenced, 2);
        assert_eq!(report.scratch_candidates.len(), 1);
        assert_eq!(
            report.scratch_candidates[0].path,
            candidate.to_string_lossy()
        );
    }

    #[test]
    fn retention_keeps_unknown_envelope_and_legacy_references_in_native_history() {
        for location in ["live", "archive", "backup", "import"] {
            let root = tempdir().unwrap();
            let journal = closed(root.path(), A);
            let unknown_ref = journal
                .offload("unknown", b"unknown envelope evidence")
                .unwrap();
            let legacy_ref = journal
                .offload("legacy", b"legacy envelope evidence")
                .unwrap();
            let unrelated = journal
                .offload("unrelated", b"unreferenced candidate")
                .unwrap();
            let session = root.path().join("sessions").join(A);
            let mut event = journal.events.last().unwrap().clone();
            event.seq = journal.events.len() as u64;
            event.event_id = "retention-evidence".into();
            event.kind = "future-evidence".into();
            event.payload.clear();
            event.extra.insert(
                "future".into(),
                serde_json::json!({"items": [{"content_ref": unknown_ref}]}),
            );
            event.legacy = Some(serde_json::json!({"report_path": legacy_ref}));
            let encoded = format!("{}\n", serde_json::to_string(&event).unwrap());
            match location {
                "live" => {
                    let path = session.join("events.jsonl");
                    let mut raw = fs::read(&path).unwrap();
                    raw.extend_from_slice(encoded.as_bytes());
                    fs::write(path, raw).unwrap();
                }
                "archive" => fs::write(session.join("undo-fixture.jsonl"), encoded).unwrap(),
                "backup" => {
                    let backup = session.join("restore-backups/operation");
                    fs::create_dir_all(&backup).unwrap();
                    fs::write(backup.join("source.jsonl"), encoded).unwrap();
                }
                "import" => fs::write(
                    session.join("migration-source.jsonl"),
                    format!(
                        "{}\n",
                        serde_json::json!({
                            "kind": "future-evidence",
                            "future": {"items": [{"content_ref": unknown_ref}]},
                            "report_path": legacy_ref,
                        })
                    ),
                )
                .unwrap(),
                _ => unreachable!(),
            }
            let before = source_tree_sha256(root.path()).unwrap();
            let report = inspect(root.path(), &[]);
            assert!(report.references_complete, "{location}");
            assert_eq!(report.kept_referenced, 2, "{location}");
            assert_eq!(report.scratch_candidates.len(), 1, "{location}");
            assert_eq!(
                report.scratch_candidates[0].path,
                unrelated.to_string_lossy(),
                "{location}"
            );
            assert!(report.orphan_candidates.is_empty(), "{location}");
            assert!(!report.mutation_performed);
            assert!(!report.apply_available);
            assert_eq!(
                source_tree_sha256(root.path()).unwrap(),
                before,
                "{location}"
            );
        }
    }

    #[test]
    fn retention_preserves_tail_archive_and_restore_backup_references() {
        let root = tempdir().unwrap();
        let journal = closed(root.path(), A);
        let retained = journal.offload("retained", b"keep").unwrap();
        let session = root.path().join("sessions").join(A);
        let mut event = journal.events[1].clone();
        event.seq = 20;
        event.kind = "tool_result".into();
        event.payload = serde_json::json!({"report_path":retained})
            .as_object()
            .unwrap()
            .clone();
        fs::write(
            session.join("undo-fixture.jsonl"),
            format!("{}\n", serde_json::to_string(&event).unwrap()),
        )
        .unwrap();
        let backup = session.join("restore-backups/operation");
        fs::create_dir_all(&backup).unwrap();
        fs::write(
            backup.join("source.jsonl"),
            format!("{}\n", serde_json::to_string(&event).unwrap()),
        )
        .unwrap();
        let report = inspect(root.path(), &[]);
        assert!(report.references_complete);
        assert_eq!(report.kept_referenced, 1);
        assert!(report.scratch_candidates.is_empty());
        assert!(session.join("undo-fixture.jsonl").is_file());
        assert!(backup.join("source.jsonl").is_file());
    }

    #[test]
    fn retention_requires_complete_global_reference_evidence_and_never_repairs_torn_journal() {
        let root = tempdir().unwrap();
        let journal = closed(root.path(), A);
        journal.offload("old", b"candidate").unwrap();
        let broken = root.path().join("sessions").join(B);
        fs::create_dir(&broken).unwrap();
        fs::write(broken.join("events.jsonl"), b"broken\n").unwrap();
        let before = fs::read(broken.join("events.jsonl")).unwrap();
        let report = inspect(root.path(), &[]);
        assert!(!report.references_complete);
        assert!(report.scratch_candidates.is_empty());
        assert!(report.orphan_candidates.is_empty());
        assert!(report.blocked_sessions.contains_key(B));
        assert_eq!(fs::read(broken.join("events.jsonl")).unwrap(), before);
        fs::write(broken.join("events.jsonl"), b"{\"schema\":").unwrap();
        assert!(!inspect(root.path(), &[]).references_complete);
        assert_eq!(
            fs::read(broken.join("events.jsonl")).unwrap(),
            b"{\"schema\":"
        );
    }

    #[test]
    fn native_orphan_candidates_respect_strict_ids_empty_user_keep_age_and_history() {
        let root = tempdir().unwrap();
        NativeJournal::create_session(root.path(), A, Map::new()).unwrap();
        let user = closed(root.path(), B);
        user.offload("body", b"body").unwrap();
        let mut history = NativeJournal::create_session(root.path(), C, Map::new()).unwrap();
        let mut event = history.events[0].clone();
        event.kind = "user".into();
        fs::write(
            root.path().join("sessions").join(C).join("undo-old.jsonl"),
            format!("{}\n", serde_json::to_string(&event).unwrap()),
        )
        .unwrap();
        history.refresh().unwrap();
        NativeJournal::create_session(root.path(), "foreign-name", Map::new()).unwrap();
        let report = inspect(root.path(), &[]);
        assert_eq!(report.orphan_candidates.len(), 1);
        assert_eq!(report.orphan_candidates[0].session_id, A);
        assert!(inspect(root.path(), &[A.into()])
            .orphan_candidates
            .is_empty());
        let young = inspect_native_retention(
            root.path(),
            SystemTime::now(),
            Duration::from_secs(3600),
            Duration::from_secs(3600),
            &[],
        )
        .unwrap();
        assert!(young.orphan_candidates.is_empty());
        assert!(young.skipped_young > 0);
    }

    #[test]
    fn retention_refuses_active_lease_pending_restore_and_open_turns_without_lock_creation() {
        let root = tempdir().unwrap();
        let first = closed(root.path(), A);
        first.offload("a", b"candidate").unwrap();
        let lease = first.try_acquire_turn_lease().unwrap();
        let mut second = closed(root.path(), B);
        second.offload("b", b"candidate").unwrap();
        second.append("user", Map::new()).unwrap();
        let third = closed(root.path(), C);
        third.offload("c", b"candidate").unwrap();
        fs::write(
            root.path()
                .join("sessions")
                .join(C)
                .join(".restore-intent.json"),
            b"pending",
        )
        .unwrap();
        let report = inspect(root.path(), &[]);
        assert!(report.scratch_candidates.is_empty());
        assert_eq!(report.skipped_open, 1);
        assert_eq!(
            report.blocked_sessions.get(A).map(String::as_str),
            Some("active turn lease")
        );
        assert!(report.blocked_sessions.contains_key(C));
        assert!(!root
            .path()
            .join("sessions")
            .join(B)
            .join(".turn.lock")
            .exists());
        drop(lease);
        let released = inspect(root.path(), &[]);
        assert!(released.references_complete);
        assert_eq!(released.scratch_candidates.len(), 1);
        assert_eq!(released.scratch_candidates[0].session_id, A);
    }

    #[cfg(unix)]
    #[test]
    fn retention_never_follows_symlink_scratch_or_session_entries() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let journal = closed(root.path(), A);
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), b"keep").unwrap();
        symlink(
            &outside,
            root.path().join("sessions").join(A).join("scratch"),
        )
        .unwrap();
        assert!(inspect(root.path(), &[]).scratch_candidates.is_empty());
        symlink(&outside, root.path().join("sessions/hidden-reference")).unwrap();
        assert!(!inspect(root.path(), &[]).references_complete);
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"keep");
        assert!(!journal.turn_is_open());
    }

    #[test]
    fn missing_retention_root_is_a_read_only_empty_report() {
        let root = tempdir().unwrap();
        let missing = root.path().join("missing");
        let report = inspect(&missing, &[]);
        assert_eq!(report.scanned_sessions, 0);
        assert!(!missing.exists());
    }
}
