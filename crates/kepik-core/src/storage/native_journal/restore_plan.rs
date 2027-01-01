//! Read-only multi-checkpoint planning for native sessions. Mutation is isolated
//! in native_restore.rs and never performed by inspection. A serialized plan is
//! evidence, never permission to restore; validation must run under apply locks.
use super::*;
#[cfg(not(windows))]
use std::fs::canonicalize as canonical_restore_path;

mod restore;
pub use restore::{inspect_native_restore_intent, NativeRestoreRecovery, NativeRestoreReport};

mod receipt_undo;
pub use receipt_undo::{NativeReceiptUndoPlan, NativeReceiptUndoStep};

#[cfg(windows)]
fn canonical_restore_path(path: &Path) -> io::Result<PathBuf> {
    let path = if path.is_absolute() {
        normalize_native_target(path)?
    } else {
        normalize_native_target(&std::path::absolute(path)?)?
    };
    if normalize_native_target(&fs::canonicalize(&path)?)? != path {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "native restore refuses an aliased Windows path",
        ));
    }
    Ok(path)
}

// Relative proof keys must match the ckpt/cN/... schedule on every host.
fn restore_evidence_key(session: &Path, path: &Path) -> io::Result<String> {
    let relative = path
        .strip_prefix(session)
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "restore evidence outside session"))?;
    let key = relative.to_string_lossy().into_owned();
    #[cfg(windows)]
    let key = key.replace('\\', "/");
    Ok(key)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeRestoreState {
    pub missing: bool,
    pub sha256: Option<String>,
    pub mode: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeRestoreStep {
    /// None identifies a receipt-derived inverse, never a synthetic checkpoint.
    pub checkpoint_id: Option<u64>,
    pub blob_path: Option<String>,
    pub desired: NativeRestoreState,
}

// A checkpoint is processed once per target. Its raw manifest keys can be
// distinct even when they resolve to the same target in the schedule.
fn add_checkpoint_step(
    steps: &mut Vec<NativeRestoreStep>,
    step: NativeRestoreStep,
) -> io::Result<()> {
    if steps
        .last()
        .is_some_and(|last| last.checkpoint_id == step.checkpoint_id)
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "duplicate target in a native restore checkpoint",
        ));
    }
    steps.push(step);
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeRestoreTarget {
    pub path: String,
    pub before: NativeRestoreState,
    pub steps: Vec<NativeRestoreStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeRestorePlan {
    pub schema: String,
    pub workspace_root: String,
    pub workspace_identity: NativeWorkspaceIdentity,
    pub checkpoint_ids: Vec<u64>,
    pub manifest_sha256: BTreeMap<String, String>,
    pub source_journal_sha256: String,
    pub cut_event_seq: u64,
    pub boundary_event_id: Option<String>,
    pub targets: Vec<NativeRestoreTarget>,
    pub mutation_performed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeWorkspaceIdentity {
    pub canonical_root: String,
    pub device: Option<u64>,
    pub inode: Option<u64>,
}

impl NativeWorkspaceIdentity {
    fn capture(root: &Path) -> io::Result<Self> {
        let canonical = canonical_restore_path(root)?;
        let metadata = fs::symlink_metadata(root)?;
        if !metadata.is_dir() || canonical != root {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "native restore workspace root was substituted or is not canonical",
            ));
        }
        #[cfg(unix)]
        let (device, inode) = {
            use std::os::unix::fs::MetadataExt;
            (Some(metadata.dev()), Some(metadata.ino()))
        };
        #[cfg(not(unix))]
        let (device, inode) = (None, None);
        Ok(Self {
            canonical_root: root.to_string_lossy().into_owned(),
            device,
            inode,
        })
    }

    fn validate(&self) -> io::Result<()> {
        if Self::capture(Path::new(&self.canonical_root))? != *self {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native restore workspace identity changed",
            ));
        }
        Ok(())
    }
}

impl NativeJournal {
    /// Validate an earlier plan against fresh evidence. A future mutation
    /// coordinator must repeat validation under its complete lock set.
    pub fn validate_restore_plan(
        &mut self,
        plan: &NativeRestorePlan,
        workspace: &Path,
    ) -> io::Result<()> {
        if plan.schema != "kepik.native.restore-plan/1" || plan.mutation_performed {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "unsupported native restore plan",
            ));
        }
        let workspace = canonical_restore_path(workspace)?;
        if Path::new(&plan.workspace_root) != workspace {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "restore plan does not belong to the declared workspace",
            ));
        }
        plan.workspace_identity.validate()?;
        let selected = plan.checkpoint_ids.last().copied().ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidData,
                "restore plan has no selected checkpoint",
            )
        })?;
        let fresh = self.plan_restore(selected, &workspace)?;
        if &fresh != plan {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native restore plan no longer matches current state; inspect again",
            ));
        }
        Ok(())
    }

    /// Plan the same descending-checkpoint restore order as the Python oracle.
    /// Every active checkpoint at/after `id` is included; none of its targets
    /// may be silently omitted. The result is not an executable transaction.
    pub fn plan_restore(&mut self, id: u64, workspace: &Path) -> io::Result<NativeRestorePlan> {
        self.require_no_restore_intent()?;
        self.refresh()?;
        if self.valid_bytes != self.disk_bytes || !self.warnings.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "cannot plan restore from a torn native journal",
            ));
        }
        let workspace = canonical_restore_path(workspace)?;
        if !workspace.is_dir() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "native restore workspace is not a directory",
            ));
        }
        let workspace_identity = NativeWorkspaceIdentity::capture(&workspace)?;
        let source_journal_sha256 = native_file_hash(&self.path)?;
        if source_journal_sha256 != format!("{:x}", self.prefix_hash.clone().finalize()) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native journal changed after the planning refresh",
            ));
        }
        let session = self.path.parent().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidInput, "native session has no directory")
        })?;
        let selected_manifest = session.join(format!("ckpt/c{id}/manifest.json"));
        let selected_hash = native_file_hash(&selected_manifest)?;
        let selected = self.inspect_checkpoint(id)?;
        if native_file_hash(&selected_manifest)? != selected_hash {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "selected native checkpoint changed during inspection",
            ));
        }
        if !selected.restorable {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "selected native checkpoint is inactive or incomplete",
            ));
        }
        let cut = selected.manifest["event_n"].as_u64().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidData, "invalid native restore boundary")
        })?;
        let checkpoint_root = session.join("ckpt");
        let mut ids = checkpoint_ids(&checkpoint_root, id)?;
        ids.sort_unstable_by(|a, b| b.cmp(a));
        let initial_ids = ids.clone();
        let mut targets = BTreeMap::<String, NativeRestoreTarget>::new();
        let mut manifest_sha256 = BTreeMap::new();
        let mut selected_ids = Vec::new();
        for checkpoint_id in ids {
            let directory = checkpoint_root.join(format!("c{checkpoint_id}"));
            let manifest_path = directory.join("manifest.json");
            let before_hash = native_file_hash(&manifest_path)?;
            let checkpoint = self.inspect_checkpoint(checkpoint_id)?;
            if native_file_hash(&manifest_path)? != before_hash
                || (checkpoint_id == id && before_hash != selected_hash)
            {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "checkpoint changed while planning native restore",
                ));
            }
            // Pin inactive manifests as well. Otherwise an inactive->active
            // flip during planning could silently omit an affected checkpoint.
            manifest_sha256.insert(restore_evidence_key(session, &manifest_path)?, before_hash);
            if checkpoint.manifest.get("inactive").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if !checkpoint.restorable
                || checkpoint.manifest["event_n"]
                    .as_u64()
                    .is_none_or(|position| position < cut)
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "active native checkpoint has incomplete snapshots or an invalid restore order",
                ));
            }
            selected_ids.push(checkpoint_id);
            let files = checkpoint.manifest["files"].as_array().ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "checkpoint files are invalid")
            })?;
            let missing = checkpoint
                .manifest
                .get("missing")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for (entry, is_missing) in files
                .iter()
                .map(|value| (value, false))
                .chain(missing.iter().map(|value| (value, true)))
            {
                let path = entry.as_str().ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidData, "checkpoint target is not text")
                })?;
                let target = contained_target(&workspace, Path::new(path))?;
                let key = target.to_string_lossy().into_owned();
                if !targets.contains_key(&key) {
                    targets.insert(
                        key.clone(),
                        NativeRestoreTarget {
                            path: key.clone(),
                            before: restore_state(&target)?,
                            steps: Vec::new(),
                        },
                    );
                }
                let (blob_path, desired) = if is_missing {
                    (
                        None,
                        NativeRestoreState {
                            missing: true,
                            sha256: None,
                            mode: None,
                        },
                    )
                } else {
                    let fallback = path.trim_start_matches('/').replace('/', "__");
                    let blob = checkpoint
                        .manifest
                        .get("blobs")
                        .and_then(|blobs| blobs.get(path))
                        .and_then(Value::as_str)
                        .unwrap_or(&fallback);
                    let blob_file = directory.join(blob);
                    let mode = checkpoint
                        .manifest
                        .get("modes")
                        .and_then(|modes| modes.get(path))
                        .and_then(Value::as_u64)
                        .map(|mode| mode as u32);
                    (
                        Some(restore_evidence_key(session, &blob_file)?),
                        NativeRestoreState {
                            missing: false,
                            sha256: Some(native_file_hash(&blob_file)?),
                            mode,
                        },
                    )
                };
                add_checkpoint_step(
                    &mut targets.get_mut(&key).unwrap().steps,
                    NativeRestoreStep {
                        checkpoint_id: Some(checkpoint_id),
                        blob_path,
                        desired,
                    },
                )?;
            }
        }
        let mut current_ids = checkpoint_ids(&checkpoint_root, id)?;
        current_ids.sort_unstable_by(|a, b| b.cmp(a));
        if current_ids != initial_ids || native_file_hash(&self.path)? != source_journal_sha256 {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native journal/checkpoint set changed during restore planning",
            ));
        }
        for (relative, expected) in &manifest_sha256 {
            if native_file_hash(&session.join(relative))? != *expected {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "checkpoint manifest changed during restore planning",
                ));
            }
        }
        for target in targets.values() {
            let current_path = contained_target(&workspace, Path::new(&target.path))?;
            if restore_state(&current_path)? != target.before {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "workspace changed during native restore planning",
                ));
            }
            for step in &target.steps {
                if let Some(blob) = &step.blob_path {
                    if Some(native_file_hash(&session.join(blob))?) != step.desired.sha256 {
                        return Err(io::Error::new(
                            ErrorKind::WouldBlock,
                            "checkpoint blob changed during native restore planning",
                        ));
                    }
                }
            }
        }
        workspace_identity.validate()?;
        Ok(NativeRestorePlan {
            schema: "kepik.native.restore-plan/1".into(),
            workspace_root: workspace.to_string_lossy().into_owned(),
            workspace_identity,
            checkpoint_ids: selected_ids,
            manifest_sha256,
            source_journal_sha256,
            cut_event_seq: cut,
            boundary_event_id: cut
                .checked_sub(1)
                .and_then(|position| self.events.get(position as usize))
                .map(|event| event.event_id.clone()),
            targets: targets.into_values().collect(),
            mutation_performed: false,
        })
    }
}

fn checkpoint_ids(root: &Path, minimum: u64) -> io::Result<Vec<u64>> {
    let mut ids = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if let Some(id) = entry
            .file_name()
            .to_string_lossy()
            .strip_prefix('c')
            .and_then(|id| id.parse::<u64>().ok())
            .filter(|id| *id >= minimum)
        {
            if !entry.file_type()?.is_dir() {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "native checkpoint is not a regular directory",
                ));
            }
            ids.push(id);
        }
    }
    Ok(ids)
}

fn contained_target(root: &Path, target: &Path) -> io::Result<PathBuf> {
    NativeWorkspaceIdentity::capture(root)?;
    if !target.is_absolute()
        || target
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "restore target must be absolute without traversal",
        ));
    }
    #[cfg(windows)]
    let target = normalize_native_target(target)?;
    let relative = target.strip_prefix(root).map_err(|_| {
        io::Error::new(
            ErrorKind::PermissionDenied,
            "native restore target is outside the declared workspace",
        )
    })?;
    if relative.as_os_str().is_empty() {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "workspace root itself is not a restore target",
        ));
    }
    let mut path = root.to_path_buf();
    let components = relative.components().collect::<Vec<_>>();
    for (index, component) in components.iter().enumerate() {
        path.push(component.as_os_str());
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "native restore target has a symlink component",
                ))
            }
            Ok(metadata) if index + 1 < components.len() && !metadata.is_dir() => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "restore target ancestor is not a directory",
                ))
            }
            #[cfg(windows)]
            Ok(metadata) => verify_windows_restore_component(&path, &metadata)?,
            #[cfg(not(windows))]
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(path)
}

#[cfg(windows)]
pub(super) fn verify_windows_restore_component(
    path: &Path,
    metadata: &fs::Metadata,
) -> io::Result<()> {
    use crate::tools::fs::windows_containment::{
        is_device_attribute, is_reparse_point, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    let attributes = metadata.file_attributes();
    if is_reparse_point(attributes) || is_device_attribute(attributes) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "native restore refuses Windows reparse points and devices",
        ));
    }
    canonical_restore_path(path)?;
    if metadata.is_file() {
        let file = OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        crate::tools::check_single_link(&file)?;
    }
    Ok(())
}

fn restore_state(path: &Path) -> io::Result<NativeRestoreState> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(NativeRestoreState {
            missing: false,
            sha256: Some(native_file_hash(path)?),
            mode: Some(native_file_mode(&metadata)),
        }),
        Ok(_) => Err(io::Error::new(
            ErrorKind::InvalidData,
            "native restore target is no longer a regular file",
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(NativeRestoreState {
            missing: true,
            sha256: None,
            mode: None,
        }),
        Err(error) => Err(error),
    }
}

fn native_file_hash(path: &Path) -> io::Result<String> {
    let mut file = open_native_regular(path, OpenOptions::new().read(true))?;
    let signature = NativeFileSignature::from_file(&file)?;
    let mut digest = Sha256::new();
    let mut count = 0;
    let mut buffer = [0_u8; 8192];
    loop {
        let bytes = file.read(&mut buffer)?;
        if bytes == 0 {
            break;
        }
        digest.update(&buffer[..bytes]);
        count += bytes as u64;
    }
    ensure_native_snapshot(&file, signature, count)?;
    Ok(format!("{:x}", digest.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[cfg(windows)]
    #[test]
    fn windows_restore_unifies_drive_forms_and_pins_portable_evidence() {
        let home = tempdir().unwrap();
        let workspace = home.path().join("dossier été");
        fs::create_dir(&workspace).unwrap();
        let canonical = fs::canonicalize(&workspace).unwrap();
        let file = workspace.join("note.txt");
        let missing = workspace.join("new.txt");
        fs::write(&file, b"saved").unwrap();
        let mut journal = NativeJournal::create_session(home.path(), "s", Map::new()).unwrap();
        journal.append("user", Map::new()).unwrap();
        let id = journal
            .checkpoint(
                &[file.clone(), canonical.join("note.txt"), missing.clone()],
                Some(&canonical),
            )
            .unwrap();
        let manifest = journal.inspect_checkpoint(id).unwrap().manifest;
        assert_eq!(manifest["files"], serde_json::json!([file]));
        assert_eq!(manifest["missing"], serde_json::json!([missing]));
        fs::write(&file, b"changed").unwrap();
        fs::write(&missing, b"created").unwrap();
        let plan = journal.plan_restore(id, &canonical).unwrap();
        assert_eq!(plan, journal.plan_restore(id, &workspace).unwrap());
        assert_eq!(plan.targets.len(), 2);
        assert!(plan.manifest_sha256.contains_key("ckpt/c0/manifest.json"));
        let digest = manifest["blobs"][file.to_str().unwrap()].as_str().unwrap();
        assert!(plan
            .targets
            .iter()
            .any(|target| { target.steps[0].blob_path == Some(format!("ckpt/c0/{digest}")) }));
        journal.restore_checkpoint_staged(id, &workspace).unwrap();
        assert_eq!(fs::read(file).unwrap(), b"saved");
        assert!(!missing.exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_restore_accepts_an_old_drive_key_but_rejects_a_conflicting_alias() {
        let home = tempdir().unwrap();
        let workspace = home.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let file = workspace.join("note");
        fs::write(&file, b"saved").unwrap();
        let mut journal = NativeJournal::create_session(home.path(), "s", Map::new()).unwrap();
        let id = journal
            .checkpoint(std::slice::from_ref(&file), Some(&workspace))
            .unwrap();
        let manifest_path = journal.path.parent().unwrap().join("ckpt/c0/manifest.json");
        let mut manifest = journal.inspect_checkpoint(id).unwrap().manifest;
        let verbatim = fs::canonicalize(&file)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert_ne!(Path::new(&verbatim), file);
        manifest["files"] = serde_json::json!([verbatim]);
        for field in ["blobs", "modes"] {
            let keys = manifest[field].as_object_mut().unwrap();
            let value = keys.remove(file.to_str().unwrap()).unwrap();
            keys.insert(verbatim.clone(), value);
        }
        fs::write(&file, b"edited").unwrap();
        manifest["missing"] = serde_json::json!([file]);
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let before = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal
                .restore_checkpoint_staged(id, &workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&file).unwrap(), b"edited");
        assert_eq!(fs::read(&journal.path).unwrap(), before);
        manifest["missing"] = serde_json::json!([]);
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        journal.restore_checkpoint_staged(id, &workspace).unwrap();
        assert_eq!(fs::read(file).unwrap(), b"saved");
    }

    #[cfg(windows)]
    #[test]
    fn windows_restore_refuses_ambiguous_drive_and_device_names() {
        for path in [
            r"C:relative",
            r"\\server\share\file",
            r"\\.\C:\work\file",
            r"\\?\UNC\server\share\file",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\file",
            r"\\?\C:\work\..\file",
            r"\\?\C:\work\file.",
            r"C:\work\file ",
            r"C:\work\file:stream",
            r"C:\work\AUX.txt",
        ] {
            assert_eq!(
                normalize_native_target(Path::new(path)).unwrap_err().kind(),
                ErrorKind::PermissionDenied,
                "{path}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_restore_refuses_hard_links_and_junctions_after_checkpoint() {
        let home = tempdir().unwrap();
        let workspace = home.path().join("workspace");
        let nested = workspace.join("nested");
        let outside = home.path().join("outside");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&outside).unwrap();
        let file = nested.join("note");
        fs::write(&file, b"saved").unwrap();
        fs::write(outside.join("note"), b"unrelated").unwrap();
        let mut journal = NativeJournal::create_session(home.path(), "s", Map::new()).unwrap();
        let id = journal
            .checkpoint(std::slice::from_ref(&file), Some(&workspace))
            .unwrap();
        let before = fs::read(&journal.path).unwrap();
        fs::hard_link(&file, outside.join("link")).unwrap();
        assert_eq!(
            journal.plan_restore(id, &workspace).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        fs::rename(&nested, workspace.join("previous")).unwrap();
        let link = std::process::Command::new("cmd.exe")
            .current_dir(&workspace)
            .args(["/d", "/c", "mklink", "/J", "nested", r"..\outside"])
            .output()
            .unwrap();
        assert!(link.status.success(), "{link:?}");
        assert_eq!(
            journal.plan_restore(id, &workspace).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read(outside.join("note")).unwrap(), b"unrelated");
        assert_eq!(fs::read(&journal.path).unwrap(), before);
    }

    #[test]
    fn validation_refuses_tampered_and_stale_plans_without_workspace_or_journal_writes() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let target = workspace.join("a");
        fs::write(&target, b"original").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        let id = journal
            .checkpoint(std::slice::from_ref(&target), Some(&workspace))
            .unwrap();
        fs::write(&target, b"external edit").unwrap();
        let plan = journal.plan_restore(id, &workspace).unwrap();
        journal.validate_restore_plan(&plan, &workspace).unwrap();
        let before = source_tree_sha256(root.path()).unwrap();
        let mut changed = plan.clone();
        changed.targets[0].steps[0].desired.sha256 = Some("forged".into());
        assert_eq!(
            journal
                .validate_restore_plan(&changed, &workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        let mut changed = plan.clone();
        changed.cut_event_seq += 1;
        assert_eq!(
            journal
                .validate_restore_plan(&changed, &workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(source_tree_sha256(root.path()).unwrap(), before);
        fs::write(&target, b"new external edit").unwrap();
        let before = source_tree_sha256(root.path()).unwrap();
        assert_eq!(
            journal
                .validate_restore_plan(&plan, &workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(source_tree_sha256(root.path()).unwrap(), before);
        let fresh = journal.plan_restore(id, &workspace).unwrap();
        journal.append("user", Map::new()).unwrap();
        assert_eq!(
            journal
                .validate_restore_plan(&fresh, &workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
    }

    #[test]
    fn read_only_plan_includes_all_later_checkpoints_and_preserves_current_world() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let a = workspace.join("a");
        let b = workspace.join("b");
        fs::write(&a, b"a0").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal.append("user", Map::new()).unwrap();
        let first = journal
            .checkpoint(&[a.clone(), b.clone()], Some(&workspace))
            .unwrap();
        fs::write(&a, b"a1").unwrap();
        fs::write(&b, b"b1").unwrap();
        journal.append("assistant", Map::new()).unwrap();
        let second = journal
            .checkpoint(&[a.clone(), b.clone()], Some(&workspace))
            .unwrap();
        fs::write(&a, b"external edit").unwrap();
        fs::write(&b, b"b2").unwrap();
        let before = source_tree_sha256(root.path()).unwrap();
        let plan = journal.plan_restore(first, &workspace).unwrap();
        assert_eq!(plan.checkpoint_ids, vec![second, first]);
        assert_eq!(plan.targets.len(), 2);
        assert_eq!(plan.targets[0].steps.len(), 2);
        assert_eq!(
            plan.targets[0].steps[0].desired.sha256,
            Some(sha256_hex(b"a1"))
        );
        assert_eq!(
            plan.targets[0].steps[1].desired.sha256,
            Some(sha256_hex(b"a0"))
        );
        assert!(plan.targets[1].steps[1].desired.missing);
        assert!(!plan.mutation_performed);
        assert_eq!(source_tree_sha256(root.path()).unwrap(), before);
        assert_eq!(fs::read(a).unwrap(), b"external edit");
        assert_eq!(fs::read(b).unwrap(), b"b2");
        assert!(!journal
            .path
            .parent()
            .unwrap()
            .join(".restore-intent.json")
            .exists());
    }

    #[test]
    fn restore_planning_refuses_outside_target_and_missing_later_blob_without_writes() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let outside = root.path().join("outside");
        fs::write(&outside, b"outside").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        let first = journal
            .checkpoint(std::slice::from_ref(&outside), Some(root.path()))
            .unwrap();
        let before = source_tree_sha256(root.path()).unwrap();
        assert_eq!(
            journal.plan_restore(first, &workspace).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(source_tree_sha256(root.path()).unwrap(), before);
        let inside = workspace.join("a");
        fs::write(&inside, b"inside").unwrap();
        let next = journal
            .checkpoint(std::slice::from_ref(&inside), Some(&workspace))
            .unwrap();
        let blob = journal.inspect_checkpoint(next).unwrap().manifest["blobs"]
            [inside.to_str().unwrap()]
        .as_str()
        .unwrap()
        .to_owned();
        fs::remove_file(
            journal
                .path
                .parent()
                .unwrap()
                .join(format!("ckpt/c{next}/{blob}")),
        )
        .unwrap();
        let before = source_tree_sha256(root.path()).unwrap();
        assert_eq!(
            journal.plan_restore(next, &workspace).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(source_tree_sha256(root.path()).unwrap(), before);
    }

    #[test]
    fn restore_plan_pins_inactive_later_manifest_without_applying_its_targets() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let target = workspace.join("a");
        fs::write(&target, b"original").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        let first = journal
            .checkpoint(std::slice::from_ref(&target), Some(&workspace))
            .unwrap();
        fs::write(&target, b"newer").unwrap();
        let later = journal
            .checkpoint(std::slice::from_ref(&target), Some(&workspace))
            .unwrap();
        let relative = format!("ckpt/c{later}/manifest.json");
        let path = journal.path.parent().unwrap().join(&relative);
        let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["inactive"] = Value::Bool(true);
        atomic_json(&path, &manifest).unwrap();
        let plan = journal.plan_restore(first, &workspace).unwrap();
        assert_eq!(plan.checkpoint_ids, vec![first]);
        assert!(plan.manifest_sha256.contains_key(&relative));
        assert_eq!(plan.targets[0].steps.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn native_restore_plan_refuses_symlink_ancestors_and_inactive_selected_checkpoint() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let directory = workspace.join("sub");
        fs::create_dir(&directory).unwrap();
        let target = directory.join("a");
        fs::write(&target, b"initial").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        let id = journal
            .checkpoint(std::slice::from_ref(&target), Some(&workspace))
            .unwrap();
        let outside = root.path().join("outside");
        fs::rename(&directory, &outside).unwrap();
        symlink(&outside, &directory).unwrap();
        let before = source_tree_sha256(root.path()).unwrap();
        assert_eq!(
            journal.plan_restore(id, &workspace).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(source_tree_sha256(root.path()).unwrap(), before);
        fs::remove_file(&directory).unwrap();
        fs::rename(&outside, &directory).unwrap();
        let manifest_path = journal
            .path
            .parent()
            .unwrap()
            .join(format!("ckpt/c{id}/manifest.json"));
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest["inactive"] = Value::Bool(true);
        atomic_json(&manifest_path, &manifest).unwrap();
        assert_eq!(
            journal.plan_restore(id, &workspace).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}
