//! Staged native restore transaction. No daemon/CLI apply wiring. An intent
//! pins backups, desired state and journal identity before the first file edit.
//! Recovery never repeats external effects: it commits only already-proven
//! complete work, otherwise leaves the intent for explicit operator review.
use super::*;

type ReceiptBytes = BTreeMap<String, Option<Vec<u8>>>;

// Older Windows checkpoints can carry a canonical verbatim drive path.
// The original spelling remains the key for hashes, modes and blob lookups.
fn checkpoint_names_target(path: &str, target: &Path) -> bool {
    #[cfg(windows)]
    {
        normalize_native_target(Path::new(path)).is_ok_and(|name| name == target)
    }
    #[cfg(not(windows))]
    {
        Path::new(path) == target
    }
}

fn text_only_history(events: &[NativeEvent]) -> bool {
    events.iter().all(|event| match event.kind.as_str() {
        "action" | "tool_result" => crate::storage::session_tool_row(&event.payload),
        "effect_started" => false,
        _ => true,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeRestoreReport {
    pub operation_id: String,
    pub checkpoint_ids: Vec<u64>,
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
    pub archived_events: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum NativeRestoreRecovery {
    None,
    Pending {
        operation_id: String,
        completed_steps: usize,
        total_steps: usize,
    },
    Finalized {
        operation_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CheckpointEdit {
    path: String,
    original: Value,
    before_sha256: String,
    after_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct NativeRestoreIntent {
    schema: String,
    operation_id: String,
    plan: NativeRestorePlan,
    completed: Vec<usize>,
    before_blobs: Vec<Option<String>>,
    terminal: NativeEvent,
    result_sha256: String,
    checkpoints: Vec<CheckpointEdit>,
    checkpoint_manifest_sha256: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt_evidence: Option<NativeReceiptUndoPlan>,
}

struct RestoreLocks {
    files: Vec<File>,
}

impl Drop for RestoreLocks {
    fn drop(&mut self) {
        for file in self.files.iter().rev() {
            let _ = file.unlock();
        }
    }
}

fn operation_directory(session: &Path, operation: &str) -> io::Result<PathBuf> {
    validate_native_session_id(operation)?;
    let backups = session.join("restore-backups");
    if !fs::symlink_metadata(&backups)?.is_dir() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native restore backup root is not a regular directory",
        ));
    }
    let directory = backups.join(operation);
    if !fs::symlink_metadata(&directory)?.is_dir() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native restore backup is not a regular directory",
        ));
    }
    Ok(directory)
}

fn encode_native(events: &[NativeEvent]) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for event in events {
        serde_json::to_writer(&mut bytes, event).map_err(json_error)?;
        bytes.push(b'\n');
    }
    Ok(bytes)
}

impl NativeJournal {
    /// First uncovered-receipt mutation slice: exact unique edits only, no
    /// active checkpoint interaction, no commands/spawns/deletions. Recomputes
    /// source arguments under locks and uses the existing restore transaction.
    pub fn undo_exact_edits_staged(
        &mut self,
        workspace: &Path,
    ) -> io::Result<crate::journal::UndoReport> {
        self.undo_receipt_edits_staged(workspace, false, false, false)
    }

    /// Staged mixed undo for checkpoint targets and disjoint unique exact-edit
    /// inverses. Fully checkpoint-covered turns use the checkpoint-only
    /// transaction. Receipt inverses overlapping later checkpoints, creation
    /// receipts, commands and spawns still refuse before intent publication.
    pub fn undo_mixed_edits_staged(
        &mut self,
        workspace: &Path,
    ) -> io::Result<crate::journal::UndoReport> {
        self.undo_receipt_edits_staged(workspace, true, false, false)
    }

    /// Receipt-only file undo: unique exact edits and explicitly proven created
    /// writes. Existing-file overwrites, ambiguous history, commands and active
    /// turn checkpoints refuse. Deletions retain verified before-state backups.
    pub fn undo_proven_receipts_staged(
        &mut self,
        workspace: &Path,
    ) -> io::Result<crate::journal::UndoReport> {
        self.undo_receipt_edits_staged(workspace, false, true, false)
    }

    /// Receipt-only whole-line range and exact-edit undo. Missing range proof,
    /// CRLF, ambiguous text, commands and active checkpoint interaction refuse.
    pub fn undo_line_edits_staged(
        &mut self,
        workspace: &Path,
    ) -> io::Result<crate::journal::UndoReport> {
        self.undo_receipt_edits_staged(workspace, false, false, true)
    }

    /// Combine already-qualified file inverse slices under the same staged
    /// transaction. Checkpoint and receipt target sets must remain disjoint;
    /// uncertain actions, general commands and ambiguous inverses still refuse.
    pub fn undo_verified_files_staged(
        &mut self,
        workspace: &Path,
    ) -> io::Result<crate::journal::UndoReport> {
        self.undo_receipt_edits_staged(workspace, true, true, true)
    }

    fn undo_receipt_edits_staged(
        &mut self,
        workspace: &Path,
        include_checkpoints: bool,
        include_creations: bool,
        include_line_ranges: bool,
    ) -> io::Result<crate::journal::UndoReport> {
        // This read-only routing hint grants no mutation authority. Either
        // transaction obtains its own turn lease and rebuilds fresh evidence.
        // Receipt-only APIs must not silently acquire checkpoint support.
        if include_checkpoints {
            let coverage = self.plan_receipt_undo(workspace)?;
            if coverage.steps.is_empty()
                && coverage.refusals.is_empty()
                && coverage.commands.is_empty()
                && coverage.spawns.is_empty()
            {
                return self.undo_checkpointed_turn_staged(workspace);
            }
        }
        let _lease = self.try_acquire_turn_lease()?;
        let evidence = self.plan_receipt_undo(workspace)?;
        let (plan, bytes) = self.receipt_restore_plan(
            &evidence,
            workspace,
            include_checkpoints,
            include_creations,
            include_line_ranges,
        )?;
        let cut = evidence
            .cut_event_seq
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "receipt undo has no user cut"))?
            as usize;
        let removed = self.events[cut].clone();
        let dropped = self.events.len() - cut;
        let result =
            self.apply_native_transaction(plan, workspace, Some(cut), Some((evidence, bytes)))?;
        Ok(crate::journal::UndoReport {
            dropped,
            removed_text: removed
                .payload
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            removed_media: removed.payload.get("media").cloned(),
            removed_was_steered: removed
                .payload
                .get("steer")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            restored: result.restored,
            deleted_created: result.deleted,
            unrestorable: Vec::new(),
            commands: Vec::new(),
            spawns: Vec::new(),
            notes: vec![
                "checkpoint snapshots and exact edit receipts reversed in the native backup/intent transaction"
                    .into(),
            ],
        })
    }

    fn exact_receipt_restore_plan(
        &mut self,
        evidence: &NativeReceiptUndoPlan,
        workspace: &Path,
    ) -> io::Result<(NativeRestorePlan, ReceiptBytes)> {
        self.receipt_restore_plan(evidence, workspace, false, false, false)
    }

    fn receipt_restore_plan(
        &mut self,
        evidence: &NativeReceiptUndoPlan,
        workspace: &Path,
        include_checkpoints: bool,
        include_creations: bool,
        include_line_ranges: bool,
    ) -> io::Result<(NativeRestorePlan, ReceiptBytes)> {
        if !evidence.reversible_subset_ready
            || evidence.steps.iter().any(|step| {
                step.operation != "reverse_exact_edit"
                    && !(include_creations && step.operation == "delete_proven_creation")
                    && !(include_line_ranges && step.operation == "reverse_line_range_edit")
            })
        {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "native receipt apply supports only unambiguous exact edits without other effects",
            ));
        }
        let workspace = canonical_restore_path(workspace)?;
        evidence.workspace_identity.validate()?;
        if Path::new(&evidence.workspace_root) != workspace {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "receipt workspace differs",
            ));
        }
        let cut = evidence.cut_event_seq.ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidData, "receipt undo has no user cut")
        })?;
        let checkpoints = self.path.parent().unwrap().join("ckpt");
        let mut covered_checkpoints = Vec::new();
        if checkpoints.exists() {
            for id in checkpoint_ids(&checkpoints, 0)? {
                let checkpoint = self.inspect_checkpoint(id)?;
                if checkpoint.manifest.get("inactive").and_then(Value::as_bool) != Some(true)
                    && checkpoint.manifest["event_n"]
                        .as_u64()
                        .is_some_and(|position| position > cut)
                {
                    if !include_checkpoints {
                        return Err(io::Error::new(ErrorKind::Unsupported,"exact receipt apply does not mix active turn checkpoints with receipt inverses"));
                    }
                    if !checkpoint.restorable {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "mixed native undo checkpoint is incomplete",
                        ));
                    }
                    covered_checkpoints.push((id, checkpoint.manifest));
                }
            }
        }
        covered_checkpoints.sort_by_key(|(id, _)| *id);
        let checkpoint_plan = covered_checkpoints
            .first()
            .map(|(id, _)| *id)
            .map(|id| self.plan_restore(id, &workspace))
            .transpose()?;
        if let Some(plan) = &checkpoint_plan {
            if plan.source_journal_sha256 != evidence.source_journal_sha256
                || plan.workspace_identity != evidence.workspace_identity
                || plan
                    .manifest_sha256
                    .iter()
                    .any(|(path, hash)| evidence.checkpoint_manifest_sha256.get(path) != Some(hash))
            {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "checkpoint or source evidence changed during mixed undo planning",
                ));
            }
        }
        // Every write/edit action must be represented by a proven edit step;
        // ignored/denied or checkpoint-covered mutations are not silently cut.
        let step_ids = evidence
            .steps
            .iter()
            .map(|step| step.action_event_id.as_str())
            .collect::<HashSet<_>>();
        for event in self
            .events
            .iter()
            .skip(cut as usize)
            .filter(|event| event.kind == "action")
        {
            let tool = event
                .payload
                .get("tool")
                .or_else(|| event.payload.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if matches!(tool, "read" | "map" | "search" | "todo" | "note")
                || crate::storage::session_tool_row(&event.payload)
            {
                continue;
            }
            if (tool == "edit" || (include_creations && tool == "write"))
                && step_ids.contains(event.event_id.as_str())
            {
                continue;
            }
            let checkpoint_covered = matches!(tool, "edit" | "write")
                && event
                    .payload
                    .get("arguments")
                    .and_then(|args| args.get("path"))
                    .and_then(Value::as_str)
                    .map(|path| normalize_native_target(&workspace.join(path)))
                    .transpose()?
                    .is_some_and(|target| {
                        covered_checkpoints.iter().any(|(_, manifest)| {
                            manifest["event_n"]
                                .as_u64()
                                .is_some_and(|position| position <= event.seq)
                                && ["files", "missing"].iter().any(|key| {
                                    manifest.get(key).and_then(Value::as_array).is_some_and(
                                        |paths| {
                                            paths.iter().any(|path| {
                                                path.as_str().is_some_and(|path| {
                                                    checkpoint_names_target(path, &target)
                                                })
                                            })
                                        },
                                    )
                                })
                        })
                    });
            if !checkpoint_covered {
                return Err(io::Error::new(
                    ErrorKind::Unsupported,
                    "native receipt apply has uncovered action evidence",
                ));
            }
        }
        let checkpoint_paths = checkpoint_plan
            .as_ref()
            .map(|plan| {
                plan.targets
                    .iter()
                    .map(|target| target.path.clone())
                    .collect::<HashSet<_>>()
            })
            .unwrap_or_default();
        let mut desired = ReceiptBytes::new();
        for step in &evidence.steps {
            if checkpoint_paths.contains(&step.path) {
                return Err(io::Error::new(
                    ErrorKind::Unsupported,
                    "mixed native undo requires disjoint checkpoint and receipt targets",
                ));
            }
            let path = contained_target(&workspace, Path::new(&step.path))?;
            if !desired.contains_key(&step.path) {
                desired.insert(step.path.clone(), Some(read_regular_bytes(&path)?));
            }
            let bytes = desired.get(&step.path).unwrap().as_ref().ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt inverse attempts to modify an already deleted target",
                )
            })?;
            if sha256_hex(bytes) != step.before_sha256 {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "receipt inverse precondition hash differs",
                ));
            }
            let action = self
                .events
                .iter()
                .find(|event| event.event_id == step.action_event_id)
                .ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidData, "receipt action identity is absent")
                })?;
            let args = action.payload.get("arguments").ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "receipt arguments are absent")
            })?;
            let tool = if step.operation == "delete_proven_creation" {
                "write"
            } else {
                "edit"
            };
            if receipt_undo::receipt_args_hash(tool, args) != step.args_hash {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt inverse action fingerprint differs",
                ));
            }
            if step.operation == "delete_proven_creation" {
                let result = self
                    .events
                    .iter()
                    .find(|event| event.event_id == step.result_event_id)
                    .ok_or_else(|| {
                        io::Error::new(
                            ErrorKind::InvalidData,
                            "creation receipt identity is absent",
                        )
                    })?;
                if !receipt_undo::receipt_creation_proven(result)
                    || args
                        .get("content")
                        .and_then(Value::as_str)
                        .is_none_or(|content| content.as_bytes() != bytes)
                    || step.desired_sha256.is_some()
                {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "creation receipt does not prove planned deletion",
                    ));
                }
                desired.insert(step.path.clone(), None);
                continue;
            }
            let (operation, inverse) = receipt_undo::receipt_edit_inverse(args, bytes)?;
            if operation != step.operation {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt inverse operation differs",
                ));
            }
            if Some(sha256_hex(&inverse)) != step.desired_sha256 {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt inverse bytes differ from independently rebuilt plan",
                ));
            }
            desired.insert(step.path.clone(), Some(inverse));
        }
        let mut targets = desired
            .iter()
            .map(|(path, bytes)| {
                let before = evidence.initial_states.get(path).cloned().ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidData, "receipt current state is absent")
                })?;
                Ok(NativeRestoreTarget {
                    path: path.clone(),
                    steps: vec![NativeRestoreStep {
                        checkpoint_id: None,
                        blob_path: None,
                        desired: NativeRestoreState {
                            missing: bytes.is_none(),
                            sha256: bytes.as_ref().map(|bytes| sha256_hex(bytes)),
                            mode: if bytes.is_none() { None } else { before.mode },
                        },
                    }],
                    before,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        if let Some(mut plan) = checkpoint_plan {
            plan.targets.append(&mut targets);
            plan.targets.sort_by(|a, b| a.path.cmp(&b.path));
            plan.manifest_sha256 = evidence.checkpoint_manifest_sha256.clone();
            return Ok((plan, desired));
        }
        Ok((
            NativeRestorePlan {
                schema: "kepik.native.restore-plan/1".into(),
                workspace_root: evidence.workspace_root.clone(),
                workspace_identity: evidence.workspace_identity.clone(),
                checkpoint_ids: Vec::new(),
                manifest_sha256: evidence.checkpoint_manifest_sha256.clone(),
                source_journal_sha256: evidence.source_journal_sha256.clone(),
                cut_event_seq: cut,
                boundary_event_id: cut
                    .checked_sub(1)
                    .and_then(|position| self.events.get(position as usize))
                    .map(|event| event.event_id.clone()),
                targets,
                mutation_performed: false,
            },
            desired,
        ))
    }

    fn plan_text_only_undo(&mut self, workspace: &Path) -> io::Result<NativeRestorePlan> {
        self.require_no_restore_intent()?;
        self.refresh()?;
        let cut = self
            .events
            .iter()
            .rposition(|event| event.kind == "user")
            .ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidInput, "text undo has no user message")
            })?;
        if self.valid_bytes != self.disk_bytes || !text_only_history(&self.events[cut..]) {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "text-only native undo requires complete effect-free history",
            ));
        }
        let workspace = canonical_restore_path(workspace)?;
        let workspace_identity = NativeWorkspaceIdentity::capture(&workspace)?;
        let source_journal_sha256 = native_file_hash(&self.path)?;
        if source_journal_sha256 != format!("{:x}", self.prefix_hash.clone().finalize()) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "text-only undo source changed",
            ));
        }
        Ok(NativeRestorePlan {
            schema: "kepik.native.restore-plan/1".into(),
            workspace_root: workspace.to_string_lossy().into_owned(),
            workspace_identity,
            checkpoint_ids: Vec::new(),
            manifest_sha256: BTreeMap::new(),
            source_journal_sha256,
            cut_event_seq: cut as u64,
            boundary_event_id: cut
                .checked_sub(1)
                .and_then(|position| self.events.get(position))
                .map(|event| event.event_id.clone()),
            targets: Vec::new(),
            mutation_performed: false,
        })
    }

    /// Conservative checkpoint-covered undo. Uncovered edits/commands are
    /// reported without mutation until receipt reversal/WorkState parity is
    /// implemented. The removed user message is returned only after commit.
    pub fn undo_checkpointed_turn_staged(
        &mut self,
        workspace: &Path,
    ) -> io::Result<crate::journal::UndoReport> {
        let _lease = self.try_acquire_turn_lease()?;
        self.refresh()?;
        let mut report = crate::journal::UndoReport {
            dropped: 0,
            removed_text: String::new(),
            removed_media: None,
            removed_was_steered: false,
            restored: Vec::new(),
            deleted_created: Vec::new(),
            unrestorable: Vec::new(),
            commands: Vec::new(),
            spawns: Vec::new(),
            notes: Vec::new(),
        };
        let Some(cut) = self.events.iter().rposition(|event| event.kind == "user") else {
            report.notes.push("no user message to undo".into());
            return Ok(report);
        };
        if self.valid_bytes != self.disk_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "cannot undo torn native journal",
            ));
        }
        let workspace = canonical_restore_path(workspace)?;
        let coverage_source = format!("{:x}", self.prefix_hash.clone().finalize());
        let checkpoints = self.path.parent().unwrap().join("ckpt");
        let mut selected = Vec::new();
        let mut coverage_manifests = BTreeMap::new();
        if checkpoints.exists() {
            for id in checkpoint_ids(&checkpoints, 0)? {
                let path = checkpoints.join(format!("c{id}/manifest.json"));
                let hash = native_file_hash(&path)?;
                let checkpoint = self.inspect_checkpoint(id)?;
                if native_file_hash(&path)? != hash {
                    return Err(io::Error::new(
                        ErrorKind::WouldBlock,
                        "checkpoint changed during native undo coverage inspection",
                    ));
                }
                if checkpoint.manifest.get("inactive").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let position = checkpoint.manifest["event_n"].as_u64().ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidData, "invalid undo checkpoint boundary")
                })?;
                if position > cut as u64 && position <= self.events.len() as u64 {
                    if !checkpoint.restorable {
                        report
                            .unrestorable
                            .push(format!("checkpoint c{id} is incomplete"));
                    }
                    selected.push((id, checkpoint.manifest));
                    coverage_manifests.insert(format!("ckpt/c{id}/manifest.json"), hash);
                }
            }
        }
        selected.sort_by_key(|(id, _)| *id);
        for event in &self.events[cut..] {
            if event.kind != "action" {
                continue;
            }
            let tool = event
                .payload
                .get("tool")
                .or_else(|| event.payload.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let args = event.payload.get("arguments");
            if crate::storage::session_tool_row(&event.payload) {
                continue;
            }
            match tool {
                "read" | "map" | "search" | "todo" | "note" => continue,
                "exec" | "py" => {
                    report.commands.push(
                        args.and_then(|args| args.get(if tool == "exec" { "cmd" } else { "code" }))
                            .and_then(Value::as_str)
                            .unwrap_or(tool)
                            .chars()
                            .take(200)
                            .collect(),
                    );
                    continue;
                }
                "spawn" | "subagent" => {
                    report.spawns.push(tool.into());
                    continue;
                }
                "write" | "edit" => {}
                _ => {
                    report
                        .unrestorable
                        .push(format!("unsupported effect: {tool}"));
                    continue;
                }
            }
            let path = args
                .and_then(|args| args.get("path"))
                .and_then(Value::as_str);
            let Some(path) = path else {
                report
                    .unrestorable
                    .push(format!("{tool} has no target path"));
                continue;
            };
            let absolute = normalize_native_target(&workspace.join(path))?;
            let covered = selected.iter().any(|(_, manifest)| {
                manifest["event_n"]
                    .as_u64()
                    .is_some_and(|position| position > cut as u64 && position <= event.seq)
                    && ["files", "missing"].iter().any(|key| {
                        manifest
                            .get(key)
                            .and_then(Value::as_array)
                            .is_some_and(|paths| {
                                paths.iter().any(|path| {
                                    path.as_str().is_some_and(|path| {
                                        checkpoint_names_target(path, &absolute)
                                    })
                                })
                            })
                    })
            });
            if !covered {
                report.unrestorable.push(format!(
                    "{tool} is not covered by a preceding checkpoint: {path}"
                ));
            }
        }
        if !report.commands.is_empty()
            || !report.spawns.is_empty()
            || !report.unrestorable.is_empty()
        {
            report.notes.push(
                "undo refused because receipt reversal or effect coverage is incomplete".into(),
            );
            return Ok(report);
        }
        let removed = self.events[cut].clone();
        let dropped = self.events.len() - cut;
        let plan = if let Some((id, _)) = selected.first() {
            self.plan_restore(*id, &workspace)?
        } else if text_only_history(&self.events[cut..]) {
            self.plan_text_only_undo(&workspace)?
        } else {
            report
                .unrestorable
                .push("no checkpoint covers the latest user turn".into());
            return Ok(report);
        };
        if plan.source_journal_sha256 != coverage_source {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native undo journal changed after effect coverage validation",
            ));
        }
        if coverage_manifests
            .iter()
            .any(|(path, hash)| plan.manifest_sha256.get(path) != Some(hash))
        {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native undo checkpoints changed after coverage validation",
            ));
        }
        let result = self.apply_native_restore(plan, &workspace, Some(cut))?;
        report.dropped = dropped;
        report.removed_text = removed
            .payload
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into();
        report.removed_media = removed.payload.get("media").cloned();
        report.removed_was_steered = removed
            .payload
            .get("steer")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        report.restored = result.restored;
        report.deleted_created = result.deleted;
        report.notes.push(
            if selected.is_empty() {
                "text-only native undo; no file effects were present"
            } else {
                "checkpoint-backed native undo; receipt reversal was not required"
            }
            .into(),
        );
        Ok(report)
    }

    /// Experimental copied-root mutation only. This is never selected by
    /// daemon effects or CLI. A fresh plan is recomputed after obtaining turn,
    /// sorted path, checkpoint, and journal locks, in that order.
    pub fn restore_checkpoint_staged(
        &mut self,
        id: u64,
        workspace: &Path,
    ) -> io::Result<NativeRestoreReport> {
        let _lease = self.try_acquire_turn_lease()?;
        let plan = self.plan_restore(id, workspace)?;
        self.apply_native_restore(plan, workspace, None)
    }

    fn apply_native_restore(
        &mut self,
        plan: NativeRestorePlan,
        workspace: &Path,
        undo_cut: Option<usize>,
    ) -> io::Result<NativeRestoreReport> {
        self.apply_native_transaction(plan, workspace, undo_cut, None)
    }

    fn apply_native_transaction(
        &mut self,
        mut plan: NativeRestorePlan,
        workspace: &Path,
        undo_cut: Option<usize>,
        receipt: Option<(NativeReceiptUndoPlan, ReceiptBytes)>,
    ) -> io::Result<NativeRestoreReport> {
        let session = self.path.parent().unwrap().to_path_buf();
        refuse_storage_targets(&session, &plan)?;
        let _path_locks = self.restore_path_locks(&plan)?;
        // Keep the same canonical process mutex order as checkpoint creation.
        let checkpoint_mutex = native_process_lock(&session.join(".checkpoint.lock"))?;
        let _checkpoint_guard = checkpoint_mutex
            .lock()
            .map_err(|_| io::Error::other("native checkpoint mutex is poisoned"))?;
        let journal_mutex = native_process_lock(&self.lock_path)?;
        let _journal_guard = journal_mutex
            .lock()
            .map_err(|_| io::Error::other("native journal mutex is poisoned"))?;
        let locks = self.restore_session_locks()?;
        if let Some((evidence, bytes)) = &receipt {
            self.validate_receipt_undo_plan(evidence, workspace)?;
            let includes_creations = evidence
                .steps
                .iter()
                .any(|step| step.operation == "delete_proven_creation");
            let includes_line_ranges = evidence
                .steps
                .iter()
                .any(|step| step.operation == "reverse_line_range_edit");
            let fresh =
                if plan.checkpoint_ids.is_empty() && !includes_creations && !includes_line_ranges {
                    self.exact_receipt_restore_plan(evidence, workspace)?
                } else {
                    self.receipt_restore_plan(
                        evidence,
                        workspace,
                        !plan.checkpoint_ids.is_empty(),
                        includes_creations,
                        includes_line_ranges,
                    )?
                };
            if fresh.0 != plan || &fresh.1 != bytes {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "receipt inverse bytes changed under native restore locks",
                ));
            }
        } else if plan.checkpoint_ids.is_empty() {
            if undo_cut.is_none() || self.plan_text_only_undo(workspace)? != plan {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "text-only native undo evidence changed",
                ));
            }
        } else {
            self.validate_restore_plan(&plan, workspace)?;
        }
        let reason = if let Some(cut) = undo_cut {
            if cut > plan.cut_event_seq as usize
                || self
                    .events
                    .get(cut)
                    .is_none_or(|event| event.kind != "user")
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "native undo cut is not the selected user boundary",
                ));
            }
            plan.cut_event_seq = cut as u64;
            plan.boundary_event_id = cut
                .checked_sub(1)
                .and_then(|position| self.events.get(position))
                .map(|event| event.event_id.clone());
            "undo"
        } else {
            "rewind"
        };
        let mut intent = self.prepare_native_restore_reason(plan, reason, receipt)?;
        let intent_path = session.join(".restore-intent.json");
        atomic_json(&intent_path, &intent)?;
        #[cfg(test)]
        restore_fault("after_intent");
        // Follow global newest-checkpoint-first order; target steps are pinned
        // in that same order. Only explicitly checkpointed absences delete.
        let mut schedule = intent
            .plan
            .checkpoint_ids
            .iter()
            .copied()
            .map(Some)
            .collect::<Vec<_>>();
        if intent.receipt_evidence.is_some() {
            schedule.push(None);
        }
        for checkpoint in schedule {
            for index in 0..intent.plan.targets.len() {
                intent.plan.workspace_identity.validate()?;
                let target = &intent.plan.targets[index];
                let progress = intent.completed[index];
                let Some(step) = target
                    .steps
                    .get(progress)
                    .filter(|step| step.checkpoint_id == checkpoint)
                else {
                    continue;
                };
                let current = if progress == 0 {
                    &target.before
                } else {
                    &target.steps[progress - 1].desired
                };
                let path = contained_target(
                    Path::new(&intent.plan.workspace_root),
                    Path::new(&target.path),
                )?;
                if !matches_state(&restore_state(&path)?, current) {
                    return Err(io::Error::new(
                        ErrorKind::WouldBlock,
                        "restore target changed before its planned step; intent retained",
                    ));
                }
                if step.desired.missing {
                    match fs::remove_file(&path) {
                        Ok(()) => sync_parent(&path)?,
                        Err(error) if error.kind() == ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                } else {
                    let blob = step.blob_path.as_ref().ok_or_else(|| {
                        io::Error::new(ErrorKind::InvalidData, "restore step has no snapshot")
                    })?;
                    let source = checked_relative_path(&session, blob)?;
                    let bytes = fs::read(&source)?;
                    if Some(sha256_hex(&bytes)) != step.desired.sha256 {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "native restore snapshot changed",
                        ));
                    }
                    let parent = path.parent().ok_or_else(|| {
                        io::Error::new(ErrorKind::InvalidInput, "restore target has no parent")
                    })?;
                    if !parent.is_dir() {
                        return Err(io::Error::new(
                            ErrorKind::NotFound,
                            "native restore refuses to create unplanned target ancestors",
                        ));
                    }
                    let mode = step.desired.mode.or(restore_state(&path)?.mode);
                    atomic_bytes(&path, &bytes)?;
                    if let Some(mode) = mode {
                        set_restore_mode(&path, mode)?;
                    }
                }
                if !matches_state(&restore_state(&path)?, &step.desired) {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "native restored target did not match desired state",
                    ));
                }
                #[cfg(test)]
                restore_fault("after_target");
                intent.completed[index] += 1;
                atomic_json(&intent_path, &intent)?;
                #[cfg(test)]
                restore_fault("after_progress");
                #[cfg(test)]
                restore_fault(if checkpoint.is_some() {
                    "after_checkpoint_progress"
                } else {
                    "after_receipt_progress"
                });
            }
        }
        let archived = self.finish_native_restore(&intent)?;
        fs::remove_file(&intent_path)?;
        sync_parent(&intent_path)?;
        drop(locks);
        let mut restored = Vec::new();
        let mut deleted = Vec::new();
        for target in &intent.plan.targets {
            if target.steps.last().is_some_and(|step| step.desired.missing) {
                deleted.push(target.path.clone());
            } else {
                restored.push(target.path.clone());
            }
        }
        Ok(NativeRestoreReport {
            operation_id: intent.operation_id,
            checkpoint_ids: intent.plan.checkpoint_ids,
            restored,
            deleted,
            archived_events: archived,
        })
    }

    /// Explicit recovery never replays uncertain file changes or treats a
    /// missing cursor as completion. Journal commit is idempotent and exact.
    pub fn recover_native_restore(&mut self) -> io::Result<NativeRestoreRecovery> {
        let session = self.path.parent().unwrap().to_path_buf();
        let path = session.join(".restore-intent.json");
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok(NativeRestoreRecovery::None)
            }
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "restore intent is not a regular file",
                ))
            }
            Err(error) => return Err(error),
        }
        let _lease = self.acquire_native_turn_lease(NativeTurnLeasePurpose::RestoreRecovery)?;
        let intent: NativeRestoreIntent =
            serde_json::from_slice(&fs::read(&path)?).map_err(json_error)?;
        validate_intent(&session, &intent)?;
        refuse_storage_targets(&session, &intent.plan)?;
        let _path_locks = self.restore_path_locks(&intent.plan)?;
        let checkpoint_mutex = native_process_lock(&session.join(".checkpoint.lock"))?;
        let _checkpoint_guard = checkpoint_mutex
            .lock()
            .map_err(|_| io::Error::other("native checkpoint mutex is poisoned"))?;
        let journal_mutex = native_process_lock(&self.lock_path)?;
        let _journal_guard = journal_mutex
            .lock()
            .map_err(|_| io::Error::other("native journal mutex is poisoned"))?;
        let _locks = self.restore_session_locks()?;
        let total_steps = intent
            .plan
            .targets
            .iter()
            .map(|target| target.steps.len())
            .sum();
        let completed_steps = intent.completed.iter().sum();
        if completed_steps != total_steps || !desired_world(&intent.plan)? {
            return Ok(NativeRestoreRecovery::Pending {
                operation_id: intent.operation_id,
                completed_steps,
                total_steps,
            });
        }
        self.finish_native_restore(&intent)?;
        fs::remove_file(&path)?;
        sync_parent(&path)?;
        Ok(NativeRestoreRecovery::Finalized {
            operation_id: intent.operation_id,
        })
    }

    fn restore_path_locks(&self, plan: &NativeRestorePlan) -> io::Result<RestoreLocks> {
        let session = self.path.parent().unwrap();
        let sessions = session.parent().ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidInput,
                "native restore has no sessions root",
            )
        })?;
        if sessions.file_name().and_then(|name| name.to_str()) != Some("sessions") {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "native restore requires an explicit native sessions root",
            ));
        }
        let home = sessions.parent().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidInput, "native restore has no home root")
        })?;
        let root = home.join("locks");
        ensure_native_directory(&root)?;
        let mut paths = plan
            .targets
            .iter()
            .map(|target| target.path.as_str())
            .collect::<Vec<_>>();
        paths.sort_unstable();
        paths.dedup();
        let mut locks = RestoreLocks { files: Vec::new() };
        for target in paths {
            contained_target(Path::new(&plan.workspace_root), Path::new(target))?;
            let path = root.join(format!("{}.lock", sha256_hex(target.as_bytes())));
            let file = open_native_lock(&path)?;
            file.lock_exclusive()?;
            locks.files.push(file);
        }
        Ok(locks)
    }

    fn restore_session_locks(&self) -> io::Result<RestoreLocks> {
        let session = self.path.parent().unwrap();
        let mut locks = RestoreLocks { files: Vec::new() };
        for path in [session.join(".checkpoint.lock"), self.lock_path.clone()] {
            let file = open_native_lock(&path)?;
            file.lock_exclusive()?;
            locks.files.push(file);
        }
        Ok(locks)
    }

    #[cfg(test)]
    fn prepare_native_restore(&self, plan: NativeRestorePlan) -> io::Result<NativeRestoreIntent> {
        self.prepare_native_restore_reason(plan, "rewind", None)
    }

    fn prepare_native_restore_reason(
        &self,
        mut plan: NativeRestorePlan,
        reason: &str,
        receipt: Option<(NativeReceiptUndoPlan, ReceiptBytes)>,
    ) -> io::Result<NativeRestoreIntent> {
        let session = self.path.parent().unwrap();
        let backups = session.join("restore-backups");
        ensure_native_directory(&backups)?;
        let operation_id = format!("restore_{}", Uuid::new_v4().simple());
        let directory = backups.join(&operation_id);
        create_private_directory(&directory)?;
        let source = read_regular_bytes(&self.path)?;
        if sha256_hex(&source) != plan.source_journal_sha256 {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "journal changed before native restore backup",
            ));
        }
        atomic_bytes(&directory.join("source.jsonl"), &source)?;
        let mut before_blobs = Vec::new();
        for target in &plan.targets {
            let target_path =
                contained_target(Path::new(&plan.workspace_root), Path::new(&target.path))?;
            if restore_state(&target_path)? != target.before {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "target bytes, mode or existence changed before native restore backup",
                ));
            }
            if target.before.missing {
                before_blobs.push(None);
                continue;
            }
            let bytes = read_regular_bytes(&target_path)?;
            if Some(sha256_hex(&bytes)) != target.before.sha256 {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "target changed before native restore backup",
                ));
            }
            let blob = format!("before-{}.bin", sha256_hex(target.path.as_bytes()));
            atomic_bytes(&directory.join(&blob), &bytes)?;
            before_blobs.push(Some(blob));
        }
        for target in &plan.targets {
            let path = contained_target(Path::new(&plan.workspace_root), Path::new(&target.path))?;
            if restore_state(&path)? != target.before {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "target changed during native restore backup; no intent was published",
                ));
            }
        }
        let mut checkpoints = Vec::new();
        let mut checkpoint_manifest_sha256 = BTreeMap::new();
        let checkpoint_entries = match fs::read_dir(session.join("ckpt")) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        for entry in checkpoint_entries.into_iter().flatten() {
            let entry = entry?;
            if !entry.file_type()?.is_dir()
                || entry
                    .file_name()
                    .to_string_lossy()
                    .strip_prefix('c')
                    .and_then(|id| id.parse::<u64>().ok())
                    .is_none()
            {
                continue;
            }
            let path = entry.path().join("manifest.json");
            let original = read_checkpoint_manifest(&path)?;
            let relative = restore_evidence_key(session, &path)?;
            checkpoint_manifest_sha256.insert(relative.clone(), native_file_hash(&path)?);
            if original
                .get("event_n")
                .and_then(Value::as_u64)
                .is_some_and(|n| n >= plan.cut_event_seq + u64::from(reason == "undo"))
            {
                let mut after = original.clone();
                after["inactive"] = Value::Bool(true);
                let after_sha256 = sha256_hex(&serde_json::to_vec(&after).map_err(json_error)?);
                checkpoints.push(CheckpointEdit {
                    path: relative,
                    original,
                    before_sha256: native_file_hash(&path)?,
                    after_sha256,
                });
            }
        }
        checkpoints.sort_by(|a, b| a.path.cmp(&b.path));
        let terminal = NativeEvent {
            schema: SCHEMA.into(),
            seq: plan.cut_event_seq,
            event_id: format!("ev_{}", Uuid::new_v4().simple()),
            ts: unix_seconds(),
            kind: "turn_end".into(),
            payload: Map::from_iter([
                ("reason".into(), Value::String(reason.into())),
                ("operation_id".into(), Value::String(operation_id.clone())),
            ]),
            legacy: None,
            extra: Map::new(),
        };
        let mut result = self.events[..plan.cut_event_seq as usize].to_vec();
        result.push(terminal.clone());
        let result_sha256 = sha256_hex(&encode_native(&result)?);
        let receipt_evidence = if let Some((evidence, desired)) = receipt {
            for target in &mut plan.targets {
                let Some(bytes) = desired.get(&target.path) else {
                    if target.steps.iter().any(|step| step.checkpoint_id.is_none()) {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "receipt inverse bytes are absent",
                        ));
                    }
                    continue;
                };
                if target.steps.len() != 1
                    || target.steps[0].checkpoint_id.is_some()
                    || target.steps[0].desired.missing != bytes.is_none()
                    || bytes.as_ref().map(|bytes| sha256_hex(bytes))
                        != target.steps[0].desired.sha256
                {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "receipt inverse does not match planned exact edit",
                    ));
                }
                let Some(bytes) = bytes else {
                    continue;
                };
                let blob = format!("inverse-{}.bin", sha256_hex(target.path.as_bytes()));
                atomic_bytes(&directory.join(&blob), bytes)?;
                target.steps[0].blob_path =
                    Some(restore_evidence_key(session, &directory.join(blob))?);
            }
            Some(evidence)
        } else {
            None
        };
        let intent = NativeRestoreIntent {
            schema: "kepik.native.restore-intent/1".into(),
            operation_id,
            completed: vec![0; plan.targets.len()],
            before_blobs,
            plan,
            terminal,
            result_sha256,
            checkpoints,
            checkpoint_manifest_sha256,
            receipt_evidence,
        };
        atomic_json(&directory.join("backup.json"), &intent)?;
        Ok(intent)
    }

    fn finish_native_restore(&mut self, intent: &NativeRestoreIntent) -> io::Result<usize> {
        let session = self.path.parent().unwrap().to_path_buf();
        validate_intent(&session, intent)?;
        if intent
            .completed
            .iter()
            .zip(&intent.plan.targets)
            .any(|(completed, target)| *completed != target.steps.len())
        {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native restore progress is incomplete; journal commit refused",
            ));
        }
        if !desired_world(&intent.plan)? {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native restore targets no longer match desired state",
            ));
        }
        let directory = operation_directory(&session, &intent.operation_id)?;
        let source = fs::read(directory.join("source.jsonl"))?;
        let mut ids = HashSet::new();
        let (events, warnings, valid) = parse_native_records(&source, 0, &mut ids)?;
        if !warnings.is_empty() || valid != source.len() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native restore source backup is incomplete",
            ));
        }
        let cut = intent.plan.cut_event_seq as usize;
        let tail = encode_native(&events[cut..])?;
        let current = native_file_hash(&self.path)?;
        if current != intent.plan.source_journal_sha256 && current != intent.result_sha256 {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native journal changed during restore; intent retained",
            ));
        }
        let mut actual_manifests = BTreeMap::new();
        let checkpoint_entries = match fs::read_dir(session.join("ckpt")) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        for entry in checkpoint_entries.into_iter().flatten() {
            let entry = entry?;
            if entry
                .file_name()
                .to_string_lossy()
                .strip_prefix('c')
                .and_then(|id| id.parse::<u64>().ok())
                .is_none()
            {
                continue;
            }
            if !entry.file_type()?.is_dir() {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "checkpoint was substituted during native restore",
                ));
            }
            let path = entry.path().join("manifest.json");
            actual_manifests.insert(
                restore_evidence_key(&session, &path)?,
                native_file_hash(&path)?,
            );
        }
        if actual_manifests.len() != intent.checkpoint_manifest_sha256.len() {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "checkpoint set changed during native restore",
            ));
        }
        for (relative, expected) in &intent.checkpoint_manifest_sha256 {
            let actual = actual_manifests.get(relative);
            let retired = intent
                .checkpoints
                .iter()
                .find(|edit| edit.path == *relative)
                .map(|edit| &edit.after_sha256);
            if actual != Some(expected) && retired.is_none_or(|retired| actual != Some(retired)) {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "checkpoint manifest changed during native restore",
                ));
            }
        }
        let reason = intent.terminal.payload["reason"].as_str().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidData, "native restore reason is absent")
        })?;
        let archive = session.join(format!("{reason}-{}.jsonl", intent.operation_id));
        match fs::symlink_metadata(&archive) {
            Ok(metadata) if metadata.is_file() && fs::read(&archive)? == tail => {}
            Ok(_) => {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "native restore archive cannot be replaced",
                ))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => atomic_bytes(&archive, &tail)?,
            Err(error) => return Err(error),
        }
        #[cfg(test)]
        restore_fault("after_archive");
        // Validate the entire manifest set before the first retirement write.
        for edit in &intent.checkpoints {
            let path = checked_relative_path(&session, &edit.path)?;
            let hash = native_file_hash(&path)?;
            if hash != edit.before_sha256 && hash != edit.after_sha256 {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "native checkpoint changed during restore",
                ));
            }
        }
        for edit in &intent.checkpoints {
            let path = checked_relative_path(&session, &edit.path)?;
            let hash = native_file_hash(&path)?;
            if hash != edit.after_sha256 {
                let mut after = edit.original.clone();
                after["inactive"] = Value::Bool(true);
                atomic_bytes(&path, &serde_json::to_vec(&after).map_err(json_error)?)?;
                #[cfg(test)]
                restore_fault("after_one_retirement");
            }
        }
        #[cfg(test)]
        restore_fault("after_retirement");
        if current != intent.result_sha256 {
            let mut kept = events[..cut].to_vec();
            kept.push(intent.terminal.clone());
            atomic_bytes(&self.path, &encode_native(&kept)?)?;
        }
        #[cfg(test)]
        restore_fault("after_journal");
        self.reload_full()?;
        Ok(events.len() - cut)
    }
}

fn matches_state(actual: &NativeRestoreState, expected: &NativeRestoreState) -> bool {
    actual.missing == expected.missing
        && actual.sha256 == expected.sha256
        && expected.mode.is_none_or(|mode| actual.mode == Some(mode))
}

fn desired_world(plan: &NativeRestorePlan) -> io::Result<bool> {
    plan.workspace_identity.validate()?;
    for target in &plan.targets {
        let path = contained_target(Path::new(&plan.workspace_root), Path::new(&target.path))?;
        let desired = &target
            .steps
            .last()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "restore target has no step"))?
            .desired;
        if !matches_state(&restore_state(&path)?, desired) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Read-only inspection of a pending native restore intent. Reports shape
/// facts and validation status; never repairs, mutates, or takes locks. An
/// absent intent is a normal fact. A symlinked/non-regular intent file,
/// malformed JSON, or unsupported schema is refused (fail-closed), never
/// guessed into a report. A structurally valid intent whose evidence fails
/// validation is reported `valid:false` with the error class and left in
/// place for explicit operator review.
pub fn inspect_native_restore_intent(session: &Path) -> io::Result<Value> {
    let path = session.join(".restore-intent.json");
    let mut report = Map::new();
    report.insert(
        "schema".into(),
        Value::String("kepik.native.restore-intent-inspection/1".into()),
    );
    report.insert("mutation_performed".into(), Value::Bool(false));
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            report.insert("present".into(), Value::Bool(false));
            return Ok(Value::Object(report));
        }
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "restore intent is not a regular file",
            ))
        }
        Err(error) => return Err(error),
    }
    // Race-safe regular-file read (O_NOFOLLOW/O_NONBLOCK + signature recheck);
    // parse errors are a static class so file content never reaches stderr.
    let intent: NativeRestoreIntent = serde_json::from_slice(&read_regular_bytes(&path)?)
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "restore intent is not valid JSON"))?;
    if intent.schema != "kepik.native.restore-intent/1" {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "unsupported restore intent schema",
        ));
    }
    let total_steps: usize = intent.plan.targets.iter().map(|t| t.steps.len()).sum();
    let completed_steps: usize = intent.completed.iter().sum();
    report.insert("present".into(), Value::Bool(true));
    report.insert(
        "operation_id".into(),
        Value::String(intent.operation_id.clone()),
    );
    report.insert("completed_steps".into(), Value::from(completed_steps));
    report.insert("total_steps".into(), Value::from(total_steps));
    report.insert(
        "cut_event_seq".into(),
        Value::from(intent.plan.cut_event_seq),
    );
    report.insert(
        "checkpoint_ids".into(),
        serde_json::to_value(&intent.plan.checkpoint_ids)
            .unwrap_or_else(|_| Value::Array(Vec::new())),
    );
    report.insert(
        "targets".into(),
        Value::Array(
            intent
                .plan
                .targets
                .iter()
                .zip(&intent.completed)
                .map(|(target, completed)| {
                    serde_json::json!({
                        "path": target.path,
                        "completed": completed,
                        "total": target.steps.len(),
                    })
                })
                .collect(),
        ),
    );
    // Backup existence facts never follow symlinks and never join an
    // unvalidated operation id into a path.
    let id_ok = validate_native_session_id(&intent.operation_id).is_ok();
    let (backup_present, source_backup_present) = if id_ok {
        let directory = session.join("restore-backups").join(&intent.operation_id);
        (
            fs::symlink_metadata(&directory)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false),
            fs::symlink_metadata(directory.join("source.jsonl"))
                .map(|metadata| metadata.is_file())
                .unwrap_or(false),
        )
    } else {
        (false, false)
    };
    report.insert("backup_present".into(), Value::Bool(backup_present));
    report.insert(
        "source_backup_present".into(),
        Value::Bool(source_backup_present),
    );
    match validate_intent(session, &intent) {
        Ok(()) => {
            report.insert("valid".into(), Value::Bool(true));
        }
        Err(error) => {
            report.insert("valid".into(), Value::Bool(false));
            report.insert("validation_error".into(), Value::String(error.to_string()));
        }
    }
    Ok(Value::Object(report))
}

/// Validate a pending intent against its immutable evidence. Every error is a
/// static operator-safe class: wrapped serde/parse failures are re-classed at
/// the boundary so evidence file content never appears in error text (which
/// inspection reports and recovery output echo verbatim).
fn validate_intent(session: &Path, intent: &NativeRestoreIntent) -> io::Result<()> {
    if intent.plan.workspace_identity.canonical_root != intent.plan.workspace_root {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native restore workspace identity path differs",
        ));
    }
    intent.plan.workspace_identity.validate()?;
    if intent.schema != "kepik.native.restore-intent/1"
        || intent.completed.len() != intent.plan.targets.len()
        || intent.before_blobs.len() != intent.plan.targets.len()
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "invalid native restore intent shape",
        ));
    }
    let directory = operation_directory(session, &intent.operation_id)?;
    refuse_storage_targets(session, &intent.plan)?;
    let backup_path = directory.join("backup.json");
    let backup_bytes = read_regular_bytes(&backup_path)?;
    let backup: NativeRestoreIntent = serde_json::from_slice(&backup_bytes).map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidData,
            "native restore backup evidence is not a valid intent document",
        )
    })?;
    let mut static_intent = serde_json::to_value(intent).map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidData,
            "native restore intent evidence cannot be normalized",
        )
    })?;
    let mut static_backup = serde_json::to_value(&backup).map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidData,
            "native restore intent evidence cannot be normalized",
        )
    })?;
    static_intent.as_object_mut().unwrap().remove("completed");
    static_backup.as_object_mut().unwrap().remove("completed");
    if static_intent != static_backup {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native restore intent differs from immutable backup evidence",
        ));
    }
    let source = read_regular_bytes(&directory.join("source.jsonl"))?;
    if sha256_hex(&source) != intent.plan.source_journal_sha256 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native restore source backup hash differs",
        ));
    }
    let mut ids = HashSet::new();
    let (events, warnings, valid) = parse_native_records(&source, 0, &mut ids).map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidData,
            "native restore source evidence is not a valid native journal",
        )
    })?;
    let cut = intent.plan.cut_event_seq as usize;
    if cut > events.len() || valid != source.len() || !warnings.is_empty() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "invalid native restore source boundary",
        ));
    }
    if cut
        .checked_sub(1)
        .and_then(|position| events.get(position))
        .map(|event| event.event_id.clone())
        != intent.plan.boundary_event_id
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native restore boundary identity differs",
        ));
    }
    if intent.terminal.kind != "turn_end"
        || intent.terminal.seq != cut as u64
        || intent
            .terminal
            .payload
            .get("operation_id")
            .and_then(Value::as_str)
            != Some(&intent.operation_id)
        || intent
            .terminal
            .payload
            .get("reason")
            .and_then(Value::as_str)
            .is_none_or(|reason| !matches!(reason, "rewind" | "undo"))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native restore terminal evidence differs",
        ));
    }
    let mut kept = events[..cut].to_vec();
    kept.push(intent.terminal.clone());
    let mut result_ids = HashSet::new();
    for (position, event) in kept.iter().enumerate() {
        validate_native_event(event, position as u64, &mut result_ids).map_err(|_| {
            io::Error::new(
                ErrorKind::InvalidData,
                "native restore result event is invalid",
            )
        })?;
    }
    let encoded_result = encode_native(&kept).map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidData,
            "native restore result cannot be encoded",
        )
    })?;
    if sha256_hex(&encoded_result) != intent.result_sha256 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native restore result hash differs",
        ));
    }
    validate_transaction_steps(session, intent)?;
    if let Some(evidence) = &intent.receipt_evidence {
        if evidence.source_journal_sha256 != intent.plan.source_journal_sha256
            || evidence.workspace_identity != intent.plan.workspace_identity
            || evidence.cut_event_seq != Some(intent.plan.cut_event_seq)
            || !evidence.reversible_subset_ready
            || evidence.steps.iter().any(|step| {
                !matches!(
                    step.operation.as_str(),
                    "reverse_exact_edit" | "delete_proven_creation" | "reverse_line_range_edit"
                )
            })
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native receipt inverse evidence differs from transaction",
            ));
        }
        let mut inverse = ReceiptBytes::new();
        let receipt_paths = evidence
            .steps
            .iter()
            .map(|step| step.path.as_str())
            .collect::<HashSet<_>>();
        for (index, target) in intent.plan.targets.iter().enumerate() {
            if !receipt_paths.contains(target.path.as_str()) {
                if target.steps.iter().any(|step| step.checkpoint_id.is_none()) {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "transaction has an unproved receipt inverse",
                    ));
                }
                continue;
            }
            let blob = intent.before_blobs[index].as_ref().ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt inverse has no before snapshot",
                )
            })?;
            if Path::new(blob).components().count() != 1 || matches!(blob.as_str(), "." | "..") {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "invalid receipt before blob",
                ));
            }
            inverse.insert(
                target.path.clone(),
                Some(read_regular_bytes(&directory.join(blob))?),
            );
        }
        for step in &evidence.steps {
            let bytes = inverse
                .get(&step.path)
                .and_then(Option::as_ref)
                .ok_or_else(|| {
                    io::Error::new(
                        ErrorKind::InvalidData,
                        "receipt target is not in transaction",
                    )
                })?;
            if sha256_hex(bytes) != step.before_sha256 {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt inverse stack before hash differs",
                ));
            }
            let action = events
                .iter()
                .find(|event| event.event_id == step.action_event_id)
                .ok_or_else(|| {
                    io::Error::new(
                        ErrorKind::InvalidData,
                        "receipt action absent from source backup",
                    )
                })?;
            let args = action.payload.get("arguments").ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "receipt action arguments absent")
            })?;
            let tool = if step.operation == "delete_proven_creation" {
                "write"
            } else {
                "edit"
            };
            if receipt_undo::receipt_args_hash(tool, args) != step.args_hash {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt source backup argument fingerprint differs",
                ));
            }
            let result = events
                .iter()
                .find(|event| event.event_id == step.result_event_id)
                .ok_or_else(|| {
                    io::Error::new(
                        ErrorKind::InvalidData,
                        "receipt result identity absent from source backup",
                    )
                })?;
            if result.kind != "tool_result"
                || result.seq <= action.seq
                || result.payload.get("call_id") != action.payload.get("call_id")
                || result
                    .payload
                    .get("status")
                    .and_then(Value::as_str)
                    .is_none_or(|status| !matches!(status, "succeeded" | "success" | "ok"))
                || result.payload.get("executed").and_then(Value::as_bool) == Some(false)
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt source action/result evidence does not prove an executed edit",
                ));
            }
            if action.kind != "action"
                || action.seq < cut as u64
                || action
                    .payload
                    .get("tool")
                    .or_else(|| action.payload.get("name"))
                    .and_then(Value::as_str)
                    != Some(tool)
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt inverse source action is invalid",
                ));
            }
            if step.operation == "delete_proven_creation" {
                let target = normalize_native_target(&Path::new(&evidence.workspace_root).join(
                    args.get("path").and_then(Value::as_str).ok_or_else(|| {
                        io::Error::new(ErrorKind::InvalidData, "creation path is absent")
                    })?,
                ))?;
                let earlier = events[..action.seq as usize].iter().any(|event| {
                    event
                        .payload
                        .get("arguments")
                        .and_then(|args| args.get("path"))
                        .and_then(Value::as_str)
                        .and_then(|path| {
                            normalize_native_target(&Path::new(&evidence.workspace_root).join(path))
                                .ok()
                        })
                        .is_some_and(|path| path == target)
                });
                let historical_checkpoint =
                    intent.checkpoint_manifest_sha256.keys().any(|relative| {
                        let manifest = intent
                            .checkpoints
                            .iter()
                            .find(|edit| &edit.path == relative)
                            .map(|edit| edit.original.clone())
                            .or_else(|| read_checkpoint_manifest(&session.join(relative)).ok());
                        manifest.is_some_and(|manifest| {
                            manifest
                                .get("event_n")
                                .and_then(Value::as_u64)
                                .is_some_and(|position| position <= cut as u64)
                                && manifest.get("files").and_then(Value::as_array).is_some_and(
                                    |paths| {
                                        paths.iter().any(|path| {
                                            path.as_str().is_some_and(|path| {
                                                checkpoint_names_target(path, &target)
                                            })
                                        })
                                    },
                                )
                        })
                    });
                if earlier
                    || historical_checkpoint
                    || target != Path::new(&step.path)
                    || !receipt_undo::receipt_creation_proven(result)
                    || args
                        .get("content")
                        .and_then(Value::as_str)
                        .is_none_or(|content| {
                            content.as_bytes() != bytes
                                || crate::storage::redaction::contains_redaction_marker(content)
                        })
                    || step.desired_sha256.is_some()
                {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "source receipts do not prove a reversible creation",
                    ));
                }
                inverse.insert(step.path.clone(), None);
                continue;
            }
            let (operation, desired) = receipt_undo::receipt_edit_inverse(args, bytes)?;
            if operation != step.operation {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt inverse stack operation differs",
                ));
            }
            if Some(sha256_hex(&desired)) != step.desired_sha256 {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt inverse stack desired hash differs",
                ));
            }
            inverse.insert(step.path.clone(), Some(desired));
        }
        for target in &intent.plan.targets {
            if !receipt_paths.contains(target.path.as_str()) {
                continue;
            }
            if target.steps.len() != 1
                || target.steps[0].checkpoint_id.is_some()
                || target.steps[0].desired.missing
                    != inverse.get(&target.path).is_some_and(Option::is_none)
                || inverse
                    .get(&target.path)
                    .and_then(Option::as_ref)
                    .map(|bytes| sha256_hex(bytes))
                    != target.steps[0].desired.sha256
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "receipt inverse bytes do not match transaction desired state",
                ));
            }
        }
        if inverse.len() != receipt_paths.len() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "receipt inverse target set differs from transaction",
            ));
        }
    }
    for (index, target) in intent.plan.targets.iter().enumerate() {
        contained_target(
            Path::new(&intent.plan.workspace_root),
            Path::new(&target.path),
        )?;
        if target.steps.is_empty() || intent.completed[index] > target.steps.len() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "invalid native restore progress",
            ));
        }
        if let Some(blob) = &intent.before_blobs[index] {
            if Path::new(blob).components().count() != 1
                || blob.contains('/')
                || blob.contains('\\')
                || matches!(blob.as_str(), "." | "..")
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "invalid native backup path",
                ));
            }
            if Some(native_file_hash(&directory.join(blob))?) != target.before.sha256 {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "native before-state backup changed",
                ));
            }
        } else if !target.before.missing {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native before-state backup is absent",
            ));
        }
        for step in &target.steps {
            if let Some(blob) = &step.blob_path {
                let path = checked_relative_path(session, blob)?;
                if Some(native_file_hash(&path)?) != step.desired.sha256 {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "native restore desired snapshot changed",
                    ));
                }
            } else if !step.desired.missing {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "native restore step has no snapshot",
                ));
            }
        }
    }
    for edit in &intent.checkpoints {
        checked_relative_path(session, &edit.path)?;
        let mut after = edit.original.clone();
        after["inactive"] = Value::Bool(true);
        if sha256_hex(&serde_json::to_vec(&after).map_err(json_error)?) != edit.after_sha256 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native checkpoint retirement hash differs",
            ));
        }
    }
    Ok(())
}

fn set_restore_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        // Windows FlushFileBuffers needs a writable handle. Keep the same
        // regular file open while restoring its read-only attribute.
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = open_native_regular(path, &mut options)?;
        let mut permissions = file.metadata()?.permissions();
        permissions.set_readonly(mode & 0o222 == 0);
        file.set_permissions(permissions)?;
        file.sync_all()
    }
}

// Validate the complete checkpoint/receipt schedule independently of mutable
// progress cursors and the saved plan serialization. Retired manifests retain
// their original values in the backup evidence, so recovery can check them too.
fn validate_transaction_steps(session: &Path, intent: &NativeRestoreIntent) -> io::Result<()> {
    if intent.plan.schema != "kepik.native.restore-plan/1"
        || intent.plan.mutation_performed
        || intent
            .plan
            .checkpoint_ids
            .windows(2)
            .any(|ids| ids[0] <= ids[1])
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "invalid native restore checkpoint schedule",
        ));
    }
    let mut checkpoint_targets = BTreeMap::<String, Vec<NativeRestoreStep>>::new();
    for id in &intent.plan.checkpoint_ids {
        let relative = format!("ckpt/c{id}/manifest.json");
        let original = if let Some(edit) =
            intent.checkpoints.iter().find(|edit| edit.path == relative)
        {
            edit.original.clone()
        } else {
            read_checkpoint_manifest(&checked_relative_path(session, &relative)?).map_err(|_| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    "native restore checkpoint manifest evidence is invalid",
                )
            })?
        };
        if original.get("inactive").and_then(Value::as_bool) == Some(true)
            || !intent.plan.manifest_sha256.contains_key(&relative)
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "restore schedule selects an inactive or unpinned checkpoint",
            ));
        }
        let files = original
            .get("files")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    "scheduled checkpoint files are invalid",
                )
            })?;
        let missing = original
            .get("missing")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for (entry, is_missing) in files
            .iter()
            .map(|entry| (entry, false))
            .chain(missing.iter().map(|entry| (entry, true)))
        {
            let target = entry.as_str().ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    "scheduled checkpoint target is not text",
                )
            })?;
            let desired = if is_missing {
                NativeRestoreStep {
                    checkpoint_id: Some(*id),
                    blob_path: None,
                    desired: NativeRestoreState {
                        missing: true,
                        sha256: None,
                        mode: None,
                    },
                }
            } else {
                let fallback = target.trim_start_matches('/').replace('/', "__");
                let blob = original
                    .get("blobs")
                    .and_then(|blobs| blobs.get(target))
                    .and_then(Value::as_str)
                    .unwrap_or(&fallback);
                if blob.is_empty()
                    || blob.contains('/')
                    || blob.contains('\\')
                    || matches!(blob, "." | "..")
                {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "scheduled checkpoint blob is invalid",
                    ));
                }
                let relative_blob = format!("ckpt/c{id}/{blob}");
                NativeRestoreStep {
                    checkpoint_id: Some(*id),
                    blob_path: Some(relative_blob.clone()),
                    desired: NativeRestoreState {
                        missing: false,
                        sha256: Some(native_file_hash(&checked_relative_path(
                            session,
                            &relative_blob,
                        )?)?),
                        mode: original
                            .get("modes")
                            .and_then(|modes| modes.get(target))
                            .and_then(Value::as_u64)
                            .and_then(|mode| u32::try_from(mode).ok()),
                    },
                }
            };
            #[cfg(windows)]
            let target = normalize_native_target(Path::new(target))?
                .to_string_lossy()
                .into_owned();
            #[cfg(not(windows))]
            let target = target.to_owned();
            add_checkpoint_step(checkpoint_targets.entry(target).or_default(), desired)?;
        }
    }
    let receipt_targets = intent
        .receipt_evidence
        .as_ref()
        .map(|evidence| {
            evidence
                .steps
                .iter()
                .map(|step| step.path.as_str())
                .collect::<HashSet<_>>()
        })
        .unwrap_or_default();
    let mut actual_targets = HashSet::new();
    for target in &intent.plan.targets {
        if !actual_targets.insert(target.path.as_str()) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "duplicate native restore target",
            ));
        }
        if let Some(expected) = checkpoint_targets.remove(&target.path) {
            if receipt_targets.contains(target.path.as_str()) || target.steps != expected {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "native restore checkpoint steps differ from selected snapshots",
                ));
            }
        } else if !receipt_targets.contains(target.path.as_str())
            || target.steps.len() != 1
            || target.steps[0].checkpoint_id.is_some()
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native restore has an unproved target/step",
            ));
        }
    }
    if !checkpoint_targets.is_empty() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native restore omits a selected checkpoint target",
        ));
    }
    Ok(())
}

fn read_regular_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = open_native_regular(path, OpenOptions::new().read(true))?;
    let signature = NativeFileSignature::from_file(&file)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    ensure_native_snapshot(&file, signature, bytes.len() as u64)?;
    Ok(bytes)
}

fn refuse_storage_targets(session: &Path, plan: &NativeRestorePlan) -> io::Result<()> {
    let session = canonical_restore_path(session)?;
    let sessions = session
        .parent()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "native session root is missing"))?;
    let home = sessions
        .parent()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "native home root is missing"))?;
    #[cfg(windows)]
    let mut identities = HashSet::new();
    for target in &plan.targets {
        let target = normalize_native_target(Path::new(&target.path))?;
        #[cfg(windows)]
        let protected = {
            use crate::tools::fs::windows_containment::is_contained_in_windows_root;
            let name = target.to_string_lossy();
            if !identities.insert(name.to_lowercase()) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "aliased Windows restore targets",
                ));
            }
            [
                sessions.to_owned(),
                home.join("locks"),
                home.join("MIGRATION.json"),
            ]
            .iter()
            .any(|root| is_contained_in_windows_root(&root.to_string_lossy(), &name))
        };
        #[cfg(not(windows))]
        let protected = target.starts_with(sessions)
            || target.starts_with(home.join("locks"))
            || target == home.join("MIGRATION.json");
        if protected {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "native restore cannot modify session storage, locks, or migration evidence",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
fn restore_fault(boundary: &str) {
    if std::env::var("KEPIK_TEST_NATIVE_RESTORE_FAULT").as_deref() == Ok(boundary) {
        // Test binary only: terminate without destructors to exercise durable
        // protocol facts and actual OS lock release, not an unwind simulation.
        std::process::exit(86);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[cfg(windows)]
    #[test]
    fn restored_file_syncs_after_setting_the_readonly_attribute() {
        let root = tempdir().unwrap();
        let file = root.path().join("restored.txt");
        for (mode, readonly) in [(0o100644, false), (0o100444, true)] {
            atomic_bytes(&file, b"saved content").unwrap();
            let writable = fs::metadata(&file).unwrap().permissions();
            set_restore_mode(&file, mode).unwrap();
            assert_eq!(fs::read(&file).unwrap(), b"saved content");
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().readonly(),
                readonly
            );
            fs::set_permissions(&file, writable).unwrap();
        }
    }

    fn verified_files_fixture() -> (tempfile::TempDir, NativeJournal, PathBuf) {
        let (root, mut journal, workspace) = mixed_edit_fixture();
        for (kind, fields) in [
            (
                "action",
                serde_json::json!({"call_id":"receipt-create","tool":"write","arguments":{"path":"receipt-created","content":"new body"}}),
            ),
            (
                "tool_result",
                serde_json::json!({"call_id":"receipt-create","tool":"write","status":"succeeded","executed":true,"before_missing":true}),
            ),
            (
                "action",
                serde_json::json!({"call_id":"range","tool":"edit","arguments":{"path":"range","start_line":2,"end_line":2,"expected":"old line","new_str":"new line"}}),
            ),
            (
                "tool_result",
                serde_json::json!({"call_id":"range","tool":"edit","status":"succeeded","executed":true}),
            ),
            ("turn_end", serde_json::json!({"reason":"done"})),
        ] {
            journal
                .append(kind, fields.as_object().unwrap().clone())
                .unwrap();
        }
        fs::write(workspace.join("receipt-created"), b"new body").unwrap();
        fs::write(workspace.join("range"), b"head\nnew line\ntail\n").unwrap();
        (root, journal, workspace)
    }

    #[test]
    fn verified_file_undo_combines_disjoint_checkpoints_ranges_and_created_receipts() {
        let (_root, mut journal, workspace) = verified_files_fixture();
        let report = journal.undo_verified_files_staged(&workspace).unwrap();
        assert_eq!(report.removed_text, "mixed request");
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a1");
        assert_eq!(fs::read(workspace.join("b")).unwrap(), b"b0");
        assert_eq!(
            fs::read(workspace.join("range")).unwrap(),
            b"head\nold line\ntail\n"
        );
        assert!(!workspace.join("created").exists());
        assert!(!workspace.join("receipt-created").exists());
        assert_eq!(report.deleted_created.len(), 2);
        assert!(journal.inspect_checkpoint(0).unwrap().restorable);
        assert_eq!(
            fs::read(workspace.join("unrelated")).unwrap(),
            b"keep user data"
        );
        journal.undo_checkpointed_turn_staged(&workspace).unwrap();
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a0");
    }

    #[test]
    fn verified_file_undo_process_death_preserves_checkpoint_edit_and_delete_phases() {
        for boundary in [
            "after_checkpoint_progress",
            "after_receipt_progress",
            "after_archive",
            "after_one_retirement",
            "after_journal",
        ] {
            let (root, mut journal, workspace) = verified_files_fixture();
            let source = fs::read(&journal.path).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::native_journal::restore_plan::restore::tests::native_restore_crash_child",
                ])
                .env("KEPIK_TEST_NATIVE_RESTORE_HOME", root.path())
                .env("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE", &workspace)
                .env("KEPIK_TEST_NATIVE_RESTORE_VERIFIED_FILES", "1")
                .env("KEPIK_TEST_NATIVE_RESTORE_FAULT", boundary)
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(86),
                "{boundary}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let before = ["a", "b", "created", "receipt-created", "range"]
                .map(|name| fs::read(workspace.join(name)).ok());
            let recovery = journal.recover_native_restore().unwrap();
            assert_eq!(
                ["a", "b", "created", "receipt-created", "range"]
                    .map(|name| fs::read(workspace.join(name)).ok()),
                before
            );
            if matches!(
                boundary,
                "after_checkpoint_progress" | "after_receipt_progress"
            ) {
                assert!(matches!(recovery, NativeRestoreRecovery::Pending { .. }));
                assert_eq!(fs::read(&journal.path).unwrap(), source);
            } else {
                assert!(matches!(recovery, NativeRestoreRecovery::Finalized { .. }));
                assert!(!workspace.join("receipt-created").exists());
                assert_eq!(
                    fs::read(workspace.join("range")).unwrap(),
                    b"head\nold line\ntail\n"
                );
            }
        }
    }

    fn line_receipt_fixture() -> (tempfile::TempDir, NativeJournal, PathBuf) {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"head\nnew\ntail\n").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        for (kind, fields) in [
            ("user", serde_json::json!({"text":"edit lines"})),
            (
                "action",
                serde_json::json!({"call_id":"line","tool":"edit","arguments":{"path":"a","start_line":2,"end_line":3,"expected":"old one\nold two","new_str":"new"}}),
            ),
            (
                "tool_result",
                serde_json::json!({"call_id":"line","tool":"edit","status":"succeeded","executed":true}),
            ),
            ("turn_end", serde_json::json!({"reason":"done"})),
        ] {
            journal
                .append(kind, fields.as_object().unwrap().clone())
                .unwrap();
        }
        (root, journal, workspace)
    }

    #[test]
    fn line_edit_undo_requires_explicit_api_and_preserves_expected_zone() {
        let (_root, mut journal, workspace) = line_receipt_fixture();
        let source = fs::read(&journal.path).unwrap();
        let plan = journal.plan_receipt_undo(&workspace).unwrap();
        assert_eq!(plan.steps[0].operation, "reverse_line_range_edit");
        assert_eq!(
            journal
                .undo_exact_edits_staged(&workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(fs::read(&journal.path).unwrap(), source);
        let report = journal.undo_line_edits_staged(&workspace).unwrap();
        assert_eq!(report.removed_text, "edit lines");
        assert_eq!(
            fs::read(workspace.join("a")).unwrap(),
            b"head\nold one\nold two\ntail\n"
        );
        assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
        let backup = fs::read_dir(journal.path.parent().unwrap().join("restore-backups"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let intent: NativeRestoreIntent =
            serde_json::from_slice(&fs::read(backup.join("backup.json")).unwrap()).unwrap();
        assert_eq!(
            intent.receipt_evidence.unwrap().steps[0].operation,
            "reverse_line_range_edit"
        );
        assert_eq!(
            fs::read(backup.join(intent.before_blobs[0].as_ref().unwrap())).unwrap(),
            b"head\nnew\ntail\n"
        );
    }

    #[test]
    fn line_edit_undo_crash_recovery_does_not_repeat_inverse() {
        for boundary in [
            "after_intent",
            "after_target",
            "after_receipt_progress",
            "after_archive",
            "after_journal",
        ] {
            let (root, mut journal, workspace) = line_receipt_fixture();
            let source = fs::read(&journal.path).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::native_journal::restore_plan::restore::tests::native_restore_crash_child",
                ])
                .env("KEPIK_TEST_NATIVE_RESTORE_HOME", root.path())
                .env("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE", &workspace)
                .env("KEPIK_TEST_NATIVE_RESTORE_LINE", "1")
                .env("KEPIK_TEST_NATIVE_RESTORE_FAULT", boundary)
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(86),
                "{boundary}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let before = fs::read(workspace.join("a")).unwrap();
            let recovery = journal.recover_native_restore().unwrap();
            assert_eq!(fs::read(workspace.join("a")).unwrap(), before);
            if matches!(boundary, "after_intent" | "after_target") {
                assert!(matches!(recovery, NativeRestoreRecovery::Pending { .. }));
                assert_eq!(fs::read(&journal.path).unwrap(), source);
            } else {
                assert!(matches!(recovery, NativeRestoreRecovery::Finalized { .. }));
                assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
            }
        }
    }

    fn creation_receipt_fixture() -> (tempfile::TempDir, NativeJournal, PathBuf) {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("created"), b"edited body").unwrap();
        fs::write(workspace.join("unrelated"), b"user work").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        for (kind, fields) in [
            (
                "user",
                serde_json::json!({"text":"create and edit","steer":true}),
            ),
            (
                "action",
                serde_json::json!({"call_id":"w","tool":"write","arguments":{"path":"created","content":"created body"}}),
            ),
            (
                "tool_result",
                serde_json::json!({"call_id":"w","tool":"write","status":"succeeded","executed":true,"meta":{"before_missing":true}}),
            ),
            (
                "action",
                serde_json::json!({"call_id":"e","tool":"edit","arguments":{"path":"created","old_str":"created body","new_str":"edited body"}}),
            ),
            (
                "tool_result",
                serde_json::json!({"call_id":"e","tool":"edit","status":"succeeded","executed":true}),
            ),
            ("turn_end", serde_json::json!({"reason":"done"})),
        ] {
            journal
                .append(kind, fields.as_object().unwrap().clone())
                .unwrap();
        }
        (root, journal, workspace)
    }

    #[test]
    fn proven_creation_undo_backs_up_then_deletes_only_receipt_created_target() {
        let (_root, mut journal, workspace) = creation_receipt_fixture();
        let source = fs::read(&journal.path).unwrap();
        let report = journal.undo_proven_receipts_staged(&workspace).unwrap();
        assert_eq!(report.removed_text, "create and edit");
        assert!(report.removed_was_steered);
        assert_eq!(
            report.deleted_created,
            vec![workspace.join("created").to_string_lossy().into_owned()]
        );
        assert!(report.restored.is_empty());
        assert!(!workspace.join("created").exists());
        assert_eq!(fs::read(workspace.join("unrelated")).unwrap(), b"user work");
        let session = journal.path.parent().unwrap();
        let backup = fs::read_dir(session.join("restore-backups"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let intent: NativeRestoreIntent =
            serde_json::from_slice(&fs::read(backup.join("backup.json")).unwrap()).unwrap();
        assert_eq!(
            fs::read(backup.join(intent.before_blobs[0].as_ref().unwrap())).unwrap(),
            b"edited body"
        );
        assert_eq!(fs::read(backup.join("source.jsonl")).unwrap(), source);
        assert!(intent.plan.targets[0].steps[0].desired.missing);
        assert!(intent.plan.targets[0].steps[0].blob_path.is_none());
        assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
        assert!(matches!(
            journal.recover_native_restore().unwrap(),
            NativeRestoreRecovery::None
        ));
    }

    #[test]
    fn proven_creation_undo_refuses_same_turn_prior_read_or_contradictory_creation_flags() {
        for prior_read in [true, false] {
            let (_root, mut journal, workspace) = creation_receipt_fixture();
            let mut events = journal.events.clone();
            if prior_read {
                let mut read = events[1].clone();
                read.event_id = format!("ev_{}", Uuid::new_v4().simple());
                read.kind = "action".into();
                read.payload=serde_json::json!({"call_id":"read-before","tool":"read","arguments":{"path":"created"}}).as_object().unwrap().clone();
                events.insert(2, read);
                for (position, event) in events.iter_mut().enumerate() {
                    event.seq = position as u64;
                }
            } else {
                events[3].payload["meta"]["created"] = Value::Bool(false);
            }
            atomic_bytes(&journal.path, &encode_native(&events).unwrap()).unwrap();
            let source = fs::read(&journal.path).unwrap();
            assert_eq!(
                journal
                    .undo_proven_receipts_staged(&workspace)
                    .unwrap_err()
                    .kind(),
                ErrorKind::Unsupported
            );
            assert_eq!(fs::read(&journal.path).unwrap(), source);
            assert_eq!(fs::read(workspace.join("created")).unwrap(), b"edited body");
            assert!(!journal
                .path
                .parent()
                .unwrap()
                .join(".restore-intent.json")
                .exists());
        }
    }

    #[test]
    fn proven_creation_undo_process_death_never_repeats_deletion_or_loses_backup() {
        for boundary in [
            "after_intent",
            "after_target",
            "after_receipt_progress",
            "after_archive",
            "after_journal",
        ] {
            let (root, mut journal, workspace) = creation_receipt_fixture();
            let source = fs::read(&journal.path).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::native_journal::restore_plan::restore::tests::native_restore_crash_child",
                ])
                .env("KEPIK_TEST_NATIVE_RESTORE_HOME", root.path())
                .env("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE", &workspace)
                .env("KEPIK_TEST_NATIVE_RESTORE_CREATION", "1")
                .env("KEPIK_TEST_NATIVE_RESTORE_FAULT", boundary)
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(86),
                "{boundary}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let before = fs::read(workspace.join("created")).ok();
            let recovery = journal.recover_native_restore().unwrap();
            assert_eq!(
                fs::read(workspace.join("created")).ok(),
                before,
                "recovery replayed creation inverse at {boundary}"
            );
            if matches!(boundary, "after_intent" | "after_target") {
                assert!(matches!(recovery, NativeRestoreRecovery::Pending { .. }));
                assert_eq!(fs::read(&journal.path).unwrap(), source);
            } else {
                assert!(matches!(recovery, NativeRestoreRecovery::Finalized { .. }));
                assert!(!workspace.join("created").exists());
            }
            let backup = fs::read_dir(journal.path.parent().unwrap().join("restore-backups"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let intent: NativeRestoreIntent =
                serde_json::from_slice(&fs::read(backup.join("backup.json")).unwrap()).unwrap();
            assert_eq!(
                fs::read(backup.join(intent.before_blobs[0].as_ref().unwrap())).unwrap(),
                b"edited body"
            );
        }
    }

    #[test]
    fn proven_creation_recovery_keeps_a_recreated_file_pending_without_deleting_it() {
        let (root, mut journal, workspace) = creation_receipt_fixture();
        let source = fs::read(&journal.path).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::native_journal::restore_plan::restore::tests::native_restore_crash_child",
            ])
            .env("KEPIK_TEST_NATIVE_RESTORE_HOME", root.path())
            .env("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE", &workspace)
            .env("KEPIK_TEST_NATIVE_RESTORE_CREATION", "1")
            .env("KEPIK_TEST_NATIVE_RESTORE_FAULT", "after_receipt_progress")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(86));
        assert!(!workspace.join("created").exists());
        fs::write(workspace.join("created"), b"new user work").unwrap();
        assert!(matches!(
            journal.recover_native_restore().unwrap(),
            NativeRestoreRecovery::Pending { .. }
        ));
        assert_eq!(
            fs::read(workspace.join("created")).unwrap(),
            b"new user work"
        );
        assert_eq!(fs::read(&journal.path).unwrap(), source);
    }

    #[test]
    fn creation_proof_requires_executed_true_and_no_contradictory_flags() {
        for flags in [
            serde_json::json!({"created":true}),
            serde_json::json!({"created":true,"executed":false}),
            serde_json::json!({"created":true,"executed":true,"meta":{"before_missing":false}}),
            serde_json::json!({"before_missing":"true","executed":true}),
        ] {
            let (_root, mut journal, workspace) = creation_receipt_fixture();
            let mut events = journal.events.clone();
            events[3].payload =
                serde_json::json!({"call_id":"w","tool":"write","status":"succeeded"})
                    .as_object()
                    .unwrap()
                    .clone();
            events[3].payload.extend(flags.as_object().unwrap().clone());
            atomic_bytes(&journal.path, &encode_native(&events).unwrap()).unwrap();
            let source = fs::read(&journal.path).unwrap();
            assert_eq!(
                journal
                    .undo_proven_receipts_staged(&workspace)
                    .unwrap_err()
                    .kind(),
                ErrorKind::Unsupported
            );
            assert_eq!(fs::read(workspace.join("created")).unwrap(), b"edited body");
            assert_eq!(fs::read(&journal.path).unwrap(), source);
        }
    }

    fn mixed_edit_fixture() -> (tempfile::TempDir, NativeJournal, PathBuf) {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let a = workspace.join("a");
        let b = workspace.join("b");
        let created = workspace.join("created");
        fs::write(&a, b"a0").unwrap();
        fs::write(&b, b"b0").unwrap();
        fs::write(workspace.join("unrelated"), b"keep user data").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "user",
                serde_json::json!({"text":"prior request"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .checkpoint(std::slice::from_ref(&a), Some(&workspace))
            .unwrap();
        journal.append("action", serde_json::json!({"call_id":"prior","tool":"write","arguments":{"path":"a","content":"a1"}}).as_object().unwrap().clone()).unwrap();
        fs::write(&a, b"a1").unwrap();
        journal.append("turn_end", Map::new()).unwrap();
        journal
            .append(
                "user",
                serde_json::json!({"text":"mixed request","steer":true,"media":{"kind":"image"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .checkpoint(&[a.clone(), created.clone()], Some(&workspace))
            .unwrap();
        for (id, path, content) in [
            ("a-write", "a", "a2"),
            ("create", "created", "created body"),
        ] {
            journal.append("action", serde_json::json!({"call_id":id,"tool":"write","arguments":{"path":path,"content":content}}).as_object().unwrap().clone()).unwrap();
            fs::write(workspace.join(path), content.as_bytes()).unwrap();
        }
        journal
            .checkpoint(std::slice::from_ref(&a), Some(&workspace))
            .unwrap();
        journal.append("action", serde_json::json!({"call_id":"a-next","tool":"write","arguments":{"path":"a","content":"a3"}}).as_object().unwrap().clone()).unwrap();
        fs::write(&a, b"a3").unwrap();
        journal.append("action", serde_json::json!({"call_id":"b-edit","tool":"edit","arguments":{"path":"b","old_str":"b0","new_str":"b1"}}).as_object().unwrap().clone()).unwrap();
        fs::write(&b, b"b1").unwrap();
        journal.append("tool_result", serde_json::json!({"call_id":"b-edit","tool":"edit","status":"succeeded","executed":true}).as_object().unwrap().clone()).unwrap();
        journal.append("turn_end", Map::new()).unwrap();
        (root, journal, workspace)
    }

    #[test]
    fn mixed_undo_restores_checkpoints_and_disjoint_receipt_targets_then_chains() {
        let (_root, mut journal, workspace) = mixed_edit_fixture();
        let source = fs::read(&journal.path).unwrap();
        let before_ids = journal
            .events
            .iter()
            .map(|event| event.event_id.clone())
            .collect::<Vec<_>>();
        let report = journal.undo_mixed_edits_staged(&workspace).unwrap();
        assert_eq!(report.removed_text, "mixed request");
        assert!(report.removed_was_steered);
        assert_eq!(
            report.removed_media,
            Some(serde_json::json!({"kind":"image"}))
        );
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a1");
        assert_eq!(fs::read(workspace.join("b")).unwrap(), b"b0");
        assert!(!workspace.join("created").exists());
        assert_eq!(
            report.deleted_created,
            vec![workspace.join("created").to_string_lossy().into_owned()]
        );
        assert_eq!(
            fs::read(workspace.join("unrelated")).unwrap(),
            b"keep user data"
        );
        assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
        assert_eq!(journal.events[1].event_id, before_ids[1]);
        assert!(journal.inspect_checkpoint(0).unwrap().restorable);
        assert!(!journal.inspect_checkpoint(1).unwrap().restorable);
        assert!(!journal.inspect_checkpoint(2).unwrap().restorable);
        let session = journal.path.parent().unwrap();
        let backup = fs::read_dir(session.join("restore-backups"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let intent: NativeRestoreIntent =
            serde_json::from_slice(&fs::read(backup.join("backup.json")).unwrap()).unwrap();
        assert_eq!(intent.plan.checkpoint_ids, vec![2, 1]);
        assert_eq!(intent.receipt_evidence.as_ref().unwrap().steps.len(), 1);
        assert_eq!(fs::read(backup.join("source.jsonl")).unwrap(), source);
        assert_eq!(intent.plan.targets.len(), 3);
        journal.undo_checkpointed_turn_staged(&workspace).unwrap();
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a0");
        assert_eq!(fs::read(workspace.join("b")).unwrap(), b"b0");
        assert!(!journal.events.iter().any(|event| event.kind == "user"));
    }

    #[test]
    fn checkpoint_created_after_effect_is_not_accepted_as_pre_effect_undo_evidence() {
        let (_root, mut journal, workspace) = exact_edit_fixture();
        journal
            .checkpoint(&[workspace.join("a")], Some(&workspace))
            .unwrap();
        let before_journal = fs::read(&journal.path).unwrap();
        for apply in [
            NativeJournal::undo_mixed_edits_staged,
            NativeJournal::undo_verified_files_staged,
        ] {
            assert_eq!(
                apply(&mut journal, &workspace).unwrap_err().kind(),
                ErrorKind::Unsupported
            );
        }
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"third");
        assert_eq!(fs::read(&journal.path).unwrap(), before_journal);
        assert!(!journal
            .path
            .parent()
            .unwrap()
            .join(".restore-intent.json")
            .exists());
        assert!(!journal
            .path
            .parent()
            .unwrap()
            .join("restore-backups")
            .exists());
    }

    fn checkpoint_covered_edit_fixture() -> (tempfile::TempDir, NativeJournal, PathBuf) {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let target = workspace.join("a");
        fs::write(&target, b"before").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "user",
                serde_json::json!({"text":"edit then undo"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .checkpoint(std::slice::from_ref(&target), Some(&workspace))
            .unwrap();
        for (id, old, new) in [("first", "before", "middle"), ("second", "middle", "after")] {
            journal.append("action",serde_json::json!({"call_id":id,"tool":"edit","arguments":{"path":"a","old_str":old,"new_str":new}}).as_object().unwrap().clone()).unwrap();
            fs::write(&target, new.as_bytes()).unwrap();
            journal.append("tool_result",serde_json::json!({"call_id":id,"tool":"edit","status":"succeeded","executed":true}).as_object().unwrap().clone()).unwrap();
        }
        journal.append("turn_end", Map::new()).unwrap();
        (root, journal, workspace)
    }

    #[test]
    fn pre_effect_checkpoint_dominates_receipts_and_restores_original_bytes() {
        let (_root, mut journal, workspace) = checkpoint_covered_edit_fixture();
        let target = workspace.join("a");
        let report = journal.undo_mixed_edits_staged(&workspace).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"before");
        assert_eq!(report.restored, vec![target.to_string_lossy().into_owned()]);
        assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
    }

    #[test]
    fn verified_files_routes_checkpoint_only_turn_without_widening_receipt_only_apis() {
        let (_root, mut journal, workspace) = checkpoint_covered_edit_fixture();
        let source = fs::read(&journal.path).unwrap();
        for apply in [
            NativeJournal::undo_exact_edits_staged,
            NativeJournal::undo_line_edits_staged,
            NativeJournal::undo_proven_receipts_staged,
        ] {
            assert_eq!(
                apply(&mut journal, &workspace).unwrap_err().kind(),
                ErrorKind::Unsupported
            );
            assert_eq!(fs::read(&journal.path).unwrap(), source);
            assert_eq!(fs::read(workspace.join("a")).unwrap(), b"after");
            assert!(!journal
                .path
                .parent()
                .unwrap()
                .join(".restore-intent.json")
                .exists());
            assert!(!journal
                .path
                .parent()
                .unwrap()
                .join("restore-backups")
                .exists());
        }
        let report = journal.undo_verified_files_staged(&workspace).unwrap();
        assert_eq!(report.removed_text, "edit then undo");
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"before");
        assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
    }

    #[test]
    fn checkpoint_only_mixed_routing_survives_process_death_without_replaying_files() {
        for boundary in [
            "after_intent",
            "after_target",
            "after_checkpoint_progress",
            "after_archive",
            "after_one_retirement",
            "after_journal",
        ] {
            let (root, mut journal, workspace) = checkpoint_covered_edit_fixture();
            let source = fs::read(&journal.path).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::native_journal::restore_plan::restore::tests::native_restore_crash_child",
                ])
                .env("KEPIK_TEST_NATIVE_RESTORE_HOME", root.path())
                .env("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE", &workspace)
                .env("KEPIK_TEST_NATIVE_RESTORE_MIXED", "1")
                .env("KEPIK_TEST_NATIVE_RESTORE_FAULT", boundary)
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(86),
                "{boundary}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let current = fs::read(workspace.join("a")).unwrap();
            let recovery = journal.recover_native_restore().unwrap();
            assert_eq!(
                fs::read(workspace.join("a")).unwrap(),
                current,
                "recovery repeated an effect at {boundary}"
            );
            if matches!(boundary, "after_intent" | "after_target") {
                assert!(matches!(recovery, NativeRestoreRecovery::Pending { .. }));
                assert_eq!(fs::read(&journal.path).unwrap(), source);
            } else {
                assert!(matches!(recovery, NativeRestoreRecovery::Finalized { .. }));
                assert_eq!(current, b"before");
                assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
            }
        }
    }

    #[test]
    fn mixed_undo_process_death_preserves_both_phases_without_replaying_effects() {
        for boundary in [
            "after_intent",
            "after_checkpoint_progress",
            "after_receipt_progress",
            "after_archive",
            "after_one_retirement",
            "after_journal",
        ] {
            let (root, mut journal, workspace) = mixed_edit_fixture();
            let source = fs::read(&journal.path).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::native_journal::restore_plan::restore::tests::native_restore_crash_child",
                ])
                .env("KEPIK_TEST_NATIVE_RESTORE_HOME", root.path())
                .env("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE", &workspace)
                .env("KEPIK_TEST_NATIVE_RESTORE_MIXED", "1")
                .env("KEPIK_TEST_NATIVE_RESTORE_FAULT", boundary)
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(86),
                "{boundary}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let before =
                ["a", "b", "created", "unrelated"].map(|name| fs::read(workspace.join(name)).ok());
            let recovery = journal.recover_native_restore().unwrap();
            assert_eq!(
                ["a", "b", "created", "unrelated"].map(|name| fs::read(workspace.join(name)).ok()),
                before,
                "recovery replayed mixed target steps at {boundary}"
            );
            if matches!(boundary, "after_intent" | "after_checkpoint_progress") {
                assert!(matches!(recovery, NativeRestoreRecovery::Pending { .. }));
                assert_eq!(fs::read(&journal.path).unwrap(), source);
            } else {
                assert!(matches!(recovery, NativeRestoreRecovery::Finalized { .. }));
                assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a1");
                assert_eq!(fs::read(workspace.join("b")).unwrap(), b"b0");
                assert!(!workspace.join("created").exists());
                assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
                assert!(journal.inspect_checkpoint(0).unwrap().restorable);
            }
        }
    }

    #[test]
    fn recovery_rejects_omitted_or_reordered_checkpoint_targets_even_if_backup_plan_agrees() {
        for omit in [true, false] {
            let (_root, mut journal, workspace, id) = fixture();
            let mut intent = pending(&mut journal, &workspace, id, true);
            if omit {
                intent.plan.targets.remove(0);
                intent.before_blobs.remove(0);
                intent.completed.remove(0);
            } else {
                intent.plan.checkpoint_ids.reverse();
            }
            let session = journal.path.parent().unwrap().to_path_buf();
            let backup = operation_directory(&session, &intent.operation_id).unwrap();
            atomic_json(&backup.join("backup.json"), &intent).unwrap();
            atomic_json(&session.join(".restore-intent.json"), &intent).unwrap();
            let source = fs::read(&journal.path).unwrap();
            assert_eq!(
                journal.recover_native_restore().unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            assert_eq!(fs::read(&journal.path).unwrap(), source);
            assert!(!session
                .join(format!("rewind-{}.jsonl", intent.operation_id))
                .exists());
        }
    }

    #[test]
    fn mixed_undo_refuses_uncovered_write_without_changing_checkpoint_targets() {
        let (_root, mut journal, workspace) = mixed_edit_fixture();
        journal.append("action",serde_json::json!({"call_id":"unknown-create","tool":"write","arguments":{"path":"extra","content":"keep"}}).as_object().unwrap().clone()).unwrap();
        fs::write(workspace.join("extra"), b"keep").unwrap();
        journal.append("tool_result",serde_json::json!({"call_id":"unknown-create","tool":"write","status":"succeeded","executed":true,"before_missing":true}).as_object().unwrap().clone()).unwrap();
        let source = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal
                .undo_mixed_edits_staged(&workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a3");
        assert_eq!(fs::read(workspace.join("b")).unwrap(), b"b1");
        assert_eq!(
            fs::read(workspace.join("created")).unwrap(),
            b"created body"
        );
        assert_eq!(fs::read(workspace.join("extra")).unwrap(), b"keep");
        assert_eq!(fs::read(&journal.path).unwrap(), source);
        assert!(!journal
            .path
            .parent()
            .unwrap()
            .join(".restore-intent.json")
            .exists());
    }

    #[test]
    fn intent_inspection_reports_absent_pending_and_tampered_without_mutation() {
        let (_root, mut journal, workspace, id) = fixture();
        let session = journal.path.parent().unwrap().to_path_buf();
        let report = inspect_native_restore_intent(&session).unwrap();
        assert_eq!(report["present"], false);
        assert_eq!(report["mutation_performed"], false);

        let intent = pending(&mut journal, &workspace, id, false);
        let journal_before = fs::read(&journal.path).unwrap();
        let report = inspect_native_restore_intent(&session).unwrap();
        assert_eq!(report["present"], true);
        assert_eq!(report["valid"], true);
        assert_eq!(report["operation_id"], intent.operation_id);
        assert_eq!(report["completed_steps"], 0);
        assert!(report["total_steps"].as_u64().unwrap() > 0);
        assert_eq!(report["backup_present"], true);
        assert_eq!(report["source_backup_present"], true);
        assert_eq!(report["mutation_performed"], false);
        assert_eq!(fs::read(&journal.path).unwrap(), journal_before);

        // Tampered source backup: reported invalid, never repaired or removed.
        let backup = operation_directory(&session, &intent.operation_id).unwrap();
        let mut tampered = fs::read(backup.join("source.jsonl")).unwrap();
        tampered.push(b'x');
        fs::write(backup.join("source.jsonl"), tampered).unwrap();
        let report = inspect_native_restore_intent(&session).unwrap();
        assert_eq!(report["present"], true);
        assert_eq!(report["valid"], false);
        assert!(report["validation_error"]
            .as_str()
            .unwrap()
            .contains("hash"));
        assert!(session.join(".restore-intent.json").exists());
        assert_eq!(fs::read(&journal.path).unwrap(), journal_before);
    }

    #[cfg(unix)]
    #[test]
    fn intent_inspection_refuses_symlinked_or_malformed_intent() {
        let (_root, mut journal, workspace, id) = fixture();
        let session = journal.path.parent().unwrap().to_path_buf();
        let intent_path = session.join(".restore-intent.json");
        // The symlink target is a FULLY VALID pending intent: an implementation
        // that follows links would inspect it successfully, so refusal proves
        // the link itself is rejected (a `{}` target cannot discriminate).
        pending(&mut journal, &workspace, id, false);
        let target = session.join("real-intent.json");
        fs::rename(&intent_path, &target).unwrap();
        let target_bytes = fs::read(&target).unwrap();
        std::os::unix::fs::symlink(&target, &intent_path).unwrap();
        let error = inspect_native_restore_intent(&session).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "restore intent is not a regular file");
        // The link and its target survive exactly as they were.
        assert!(fs::symlink_metadata(&intent_path)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&target).unwrap(), target_bytes);

        fs::remove_file(&intent_path).unwrap();
        fs::write(&intent_path, b"{not json").unwrap();
        let error = inspect_native_restore_intent(&session).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "restore intent is not valid JSON");
        // The refused files are left exactly as they were.
        assert_eq!(fs::read(&intent_path).unwrap(), b"{not json");
    }

    #[test]
    fn intent_inspection_validation_error_is_static_for_poisoned_backup() {
        let (_root, mut journal, workspace, id) = fixture();
        let session = journal.path.parent().unwrap().to_path_buf();
        let intent = pending(&mut journal, &workspace, id, false);
        let backup = operation_directory(&session, &intent.operation_id).unwrap();
        // A typed field carries a sentinel string; the wrapped serde error
        // would embed it verbatim. The report must carry a static class only.
        let mut poisoned: Value =
            serde_json::from_slice(&fs::read(backup.join("backup.json")).unwrap()).unwrap();
        poisoned["plan"]["cut_event_seq"] = Value::String("TOPSECRET-BACKUP-SENTINEL".into());
        fs::write(
            backup.join("backup.json"),
            serde_json::to_vec(&poisoned).unwrap(),
        )
        .unwrap();
        let report = inspect_native_restore_intent(&session).unwrap();
        assert_eq!(report["valid"], false);
        let rendered = serde_json::to_string(&report).unwrap();
        assert!(
            !rendered.contains("TOPSECRET-BACKUP-SENTINEL"),
            "inspection report leaked backup file content: {rendered}"
        );
        assert_eq!(
            report["validation_error"],
            "native restore backup evidence is not a valid intent document"
        );
        assert!(session.join(".restore-intent.json").exists());
    }

    #[test]
    fn intent_inspection_validation_error_is_static_for_poisoned_source() {
        let (_root, mut journal, workspace, id) = fixture();
        let session = journal.path.parent().unwrap().to_path_buf();
        let intent = pending(&mut journal, &workspace, id, false);
        let backup = operation_directory(&session, &intent.operation_id).unwrap();
        // Poison one source event's seq with a sentinel string and re-pin the
        // hash in BOTH intent and backup so validation reaches the per-line
        // native-record parser (whose serde errors embed the offending value).
        let source_path = backup.join("source.jsonl");
        let mut lines: Vec<String> = fs::read_to_string(&source_path)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        let mut first: Value = serde_json::from_str(&lines[0]).unwrap();
        first["seq"] = Value::String("TOPSECRET-SOURCE-SENTINEL".into());
        lines[0] = serde_json::to_string(&first).unwrap();
        let poisoned_source = lines.join("\n") + "\n";
        fs::write(&source_path, &poisoned_source).unwrap();
        let new_sha = sha256_hex(poisoned_source.as_bytes());
        for path in [
            session.join(".restore-intent.json"),
            backup.join("backup.json"),
        ] {
            let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            doc["plan"]["source_journal_sha256"] = Value::String(new_sha.clone());
            fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
        }
        let report = inspect_native_restore_intent(&session).unwrap();
        assert_eq!(report["valid"], false);
        let rendered = serde_json::to_string(&report).unwrap();
        assert!(
            !rendered.contains("TOPSECRET-SOURCE-SENTINEL"),
            "inspection report leaked source file content: {rendered}"
        );
        assert_eq!(
            report["validation_error"],
            "native restore source evidence is not a valid native journal"
        );
    }

    #[test]
    fn intent_inspection_malformed_intent_error_is_static() {
        let (_root, journal, _workspace, _id) = fixture();
        let session = journal.path.parent().unwrap().to_path_buf();
        // Well-formed JSON whose typed field carries a sentinel: the serde
        // error message embeds the value, and the CLI prints that message.
        fs::write(
            session.join(".restore-intent.json"),
            br#"{"schema":"kepik.native.restore-intent/1","plan":{"cut_event_seq":"TOPSECRET-INTENT-SENTINEL"}}"#,
        )
        .unwrap();
        let error = inspect_native_restore_intent(&session).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "restore intent is not valid JSON");
    }

    #[test]
    fn intent_inspection_checkpoint_manifest_error_is_static_class() {
        let (_root, mut journal, workspace, id) = fixture();
        let session = journal.path.parent().unwrap().to_path_buf();
        let intent = pending(&mut journal, &workspace, id, false);
        let first = intent.plan.checkpoint_ids[0];
        let relative = format!("ckpt/c{first}/manifest.json");
        // Force the disk-read branch: drop the in-intent original for this
        // manifest from BOTH intent and backup (they must stay identical),
        // then corrupt the on-disk manifest. Value parsing cannot echo file
        // content, but the error must still be the documented static class,
        // not raw serde/OS error text.
        let backup = operation_directory(&session, &intent.operation_id).unwrap();
        for path in [
            session.join(".restore-intent.json"),
            backup.join("backup.json"),
        ] {
            let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let kept: Vec<Value> = doc["checkpoints"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|edit| edit["path"] != Value::String(relative.clone()))
                .cloned()
                .collect();
            doc["checkpoints"] = Value::Array(kept);
            fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
        }
        let manifest_path = session
            .join("ckpt")
            .join(format!("c{first}"))
            .join("manifest.json");
        fs::write(&manifest_path, b"{broken").unwrap();
        let report = inspect_native_restore_intent(&session).unwrap();
        assert_eq!(report["valid"], false);
        assert_eq!(
            report["validation_error"],
            "native restore checkpoint manifest evidence is invalid"
        );
        assert!(session.join(".restore-intent.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn intent_inspection_refuses_fifo_intent_promptly() {
        use std::os::unix::fs::FileTypeExt;
        let (_root, journal, _workspace, _id) = fixture();
        let session = journal.path.parent().unwrap().to_path_buf();
        let intent_path = session.join(".restore-intent.json");
        let c_path = std::ffi::CString::new(intent_path.to_str().unwrap()).unwrap();
        // SAFETY: `c_path` is a NUL-terminated `CString` that outlives the
        // call; `mkfifo` only creates the named FIFO.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        // Must refuse without blocking on the FIFO and without consuming it.
        let error = inspect_native_restore_intent(&session).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(fs::symlink_metadata(&intent_path)
            .unwrap()
            .file_type()
            .is_fifo());
        fs::remove_file(&intent_path).unwrap();
    }

    fn exact_edit_fixture() -> (tempfile::TempDir, NativeJournal, PathBuf) {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"third").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "user",
                serde_json::json!({"text":"edit twice"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        for (id, old, new) in [("a", "first", "second"), ("b", "second", "third")] {
            journal.append("action",serde_json::json!({"call_id":id,"tool":"edit","arguments":{"path":"a","old_str":old,"new_str":new}}).as_object().unwrap().clone()).unwrap();
            journal.append("tool_result",serde_json::json!({"call_id":id,"tool":"edit","status":"succeeded","executed":true}).as_object().unwrap().clone()).unwrap();
        }
        journal.append("turn_end", Map::new()).unwrap();
        (root, journal, workspace)
    }

    #[test]
    fn exact_edit_undo_uses_verified_inverse_backup_and_one_native_transaction() {
        let (_root, mut journal, workspace) = exact_edit_fixture();
        let before = fs::read(&journal.path).unwrap();
        let report = journal.undo_exact_edits_staged(&workspace).unwrap();
        assert_eq!(report.removed_text, "edit twice");
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"first");
        assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
        let session = journal.path.parent().unwrap();
        let directory = fs::read_dir(session.join("restore-backups"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let intent: NativeRestoreIntent =
            serde_json::from_slice(&fs::read(directory.join("backup.json")).unwrap()).unwrap();
        assert!(intent.receipt_evidence.is_some());
        assert!(intent.plan.checkpoint_ids.is_empty());
        assert_eq!(fs::read(directory.join("source.jsonl")).unwrap(), before);
        let target = &intent.plan.targets[0];
        assert!(target.steps[0].checkpoint_id.is_none());
        assert_eq!(
            fs::read(session.join(target.steps[0].blob_path.as_ref().unwrap())).unwrap(),
            b"first"
        );
        assert_eq!(
            fs::read(directory.join(intent.before_blobs[0].as_ref().unwrap())).unwrap(),
            b"third"
        );
        assert!(
            !session.join("ckpt").exists(),
            "receipt inverse must not fabricate a checkpoint"
        );
    }

    #[test]
    fn exact_edit_undo_refuses_active_checkpoint_mixture_before_any_workspace_change() {
        let (_root, mut journal, workspace) = exact_edit_fixture();
        journal
            .checkpoint(&[workspace.join("a")], Some(&workspace))
            .unwrap();
        let before = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal
                .undo_exact_edits_staged(&workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"third");
        assert_eq!(fs::read(&journal.path).unwrap(), before);
        assert!(!journal
            .path
            .parent()
            .unwrap()
            .join(".restore-intent.json")
            .exists());
    }

    #[test]
    fn exact_receipt_transaction_process_death_never_replays_unrecorded_inverse() {
        for boundary in [
            "after_intent",
            "after_target",
            "after_progress",
            "after_archive",
            "after_journal",
        ] {
            let (root, mut journal, workspace) = exact_edit_fixture();
            let before = fs::read(&journal.path).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::native_journal::restore_plan::restore::tests::native_restore_crash_child",
                ])
                .env("KEPIK_TEST_NATIVE_RESTORE_HOME", root.path())
                .env("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE", &workspace)
                .env("KEPIK_TEST_NATIVE_RESTORE_EXACT_EDIT", "1")
                .env("KEPIK_TEST_NATIVE_RESTORE_FAULT", boundary)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(86), "{boundary} {output:?}");
            let bytes = fs::read(workspace.join("a")).unwrap();
            let recovery = journal.recover_native_restore().unwrap();
            assert_eq!(
                fs::read(workspace.join("a")).unwrap(),
                bytes,
                "recovery repeated inverse at {boundary}"
            );
            if matches!(boundary, "after_intent" | "after_target") {
                assert!(matches!(recovery, NativeRestoreRecovery::Pending { .. }));
                assert_eq!(fs::read(&journal.path).unwrap(), before);
            } else {
                assert!(matches!(recovery, NativeRestoreRecovery::Finalized { .. }));
                assert_eq!(bytes, b"first");
                assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
            }
        }
    }

    #[test]
    fn exact_receipt_recovery_refuses_corrupt_inverse_blob_and_preserves_journal() {
        let (root, mut journal, workspace) = exact_edit_fixture();
        let source = fs::read(&journal.path).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::native_journal::restore_plan::restore::tests::native_restore_crash_child",
            ])
            .env("KEPIK_TEST_NATIVE_RESTORE_HOME", root.path())
            .env("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE", &workspace)
            .env("KEPIK_TEST_NATIVE_RESTORE_EXACT_EDIT", "1")
            .env("KEPIK_TEST_NATIVE_RESTORE_FAULT", "after_progress")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(86), "{output:?}");
        let session = journal.path.parent().unwrap().to_path_buf();
        let intent: NativeRestoreIntent =
            serde_json::from_slice(&fs::read(session.join(".restore-intent.json")).unwrap())
                .unwrap();
        let blob = session.join(intent.plan.targets[0].steps[0].blob_path.as_ref().unwrap());
        fs::write(&blob, b"corrupted inverse").unwrap();
        assert_eq!(
            journal.recover_native_restore().unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&journal.path).unwrap(), source);
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"first");
    }

    #[test]
    fn exact_receipt_apply_refuses_proven_creation_instead_of_deleting_it() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"new").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        for (kind, fields) in [
            ("user", serde_json::json!({"text":"create"})),
            (
                "action",
                serde_json::json!({"call_id":"w","tool":"write","arguments":{"path":"a","content":"new"}}),
            ),
            (
                "tool_result",
                serde_json::json!({"call_id":"w","status":"succeeded","executed":true,"before_missing":true}),
            ),
        ] {
            journal
                .append(kind, fields.as_object().unwrap().clone())
                .unwrap();
        }
        let source = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal
                .undo_exact_edits_staged(&workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"new");
        assert_eq!(fs::read(&journal.path).unwrap(), source);
        assert!(!journal
            .path
            .parent()
            .unwrap()
            .join(".restore-intent.json")
            .exists());
    }

    #[test]
    fn exact_receipt_apply_refuses_changed_ambiguous_and_redacted_text_before_intent() {
        for content in [b"external edit".as_slice(), b"third third".as_slice()] {
            let (_root, mut journal, workspace) = exact_edit_fixture();
            fs::write(workspace.join("a"), content).unwrap();
            let source = fs::read(&journal.path).unwrap();
            assert_eq!(
                journal
                    .undo_exact_edits_staged(&workspace)
                    .unwrap_err()
                    .kind(),
                ErrorKind::Unsupported
            );
            assert_eq!(fs::read(&journal.path).unwrap(), source);
            assert_eq!(fs::read(workspace.join("a")).unwrap(), content);
            assert!(!journal
                .path
                .parent()
                .unwrap()
                .join(".restore-intent.json")
                .exists());
        }
        // R3 closure: the edit-inverse guard refuses BOTH marker families —
        // the legacy tool-layer marker and every oracle marker.
        for marker in [
            "[REDACTED]",
            crate::storage::redaction::SECRET_SPAN_MARKER,
            crate::storage::redaction::PATTERN_MARKER,
            crate::storage::redaction::TOOL_TEXT_NOTE_PREFIX,
        ] {
            let (_root, mut journal, workspace) = exact_edit_fixture();
            let mut events = journal.events.clone();
            events[4].payload["arguments"]["old_str"] = Value::String(format!("x{marker}y"));
            atomic_bytes(&journal.path, &encode_native(&events).unwrap()).unwrap();
            let source = fs::read(&journal.path).unwrap();
            assert_eq!(
                journal
                    .undo_exact_edits_staged(&workspace)
                    .unwrap_err()
                    .kind(),
                ErrorKind::Unsupported,
                "marker {marker:?} must refuse the exact-edit inverse"
            );
            assert_eq!(fs::read(&journal.path).unwrap(), source);
            assert_eq!(fs::read(workspace.join("a")).unwrap(), b"third");
        }
    }

    #[cfg(unix)]
    #[test]
    fn exact_receipt_apply_preserves_target_mode_and_refuses_symlink_redirection() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let (_root, mut journal, workspace) = exact_edit_fixture();
        fs::set_permissions(workspace.join("a"), fs::Permissions::from_mode(0o640)).unwrap();
        journal.undo_exact_edits_staged(&workspace).unwrap();
        assert_eq!(
            fs::metadata(workspace.join("a"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
        let (root, mut journal, workspace) = exact_edit_fixture();
        let outside = root.path().join("outside");
        fs::rename(workspace.join("a"), &outside).unwrap();
        symlink(&outside, workspace.join("a")).unwrap();
        let source = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal
                .undo_exact_edits_staged(&workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read(&outside).unwrap(), b"third");
        assert_eq!(fs::read(&journal.path).unwrap(), source);
    }

    #[test]
    fn native_checkpoint_undo_returns_removed_message_and_chains_without_losing_prior_snapshot() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let file = workspace.join("a");
        fs::write(&file, b"original").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "user",
                Map::from_iter([("text".into(), Value::String("first request".into()))]),
            )
            .unwrap();
        let first = journal
            .checkpoint(std::slice::from_ref(&file), Some(&workspace))
            .unwrap();
        journal
            .append(
                "action",
                serde_json::json!({"tool":"write","arguments":{"path":"a"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        fs::write(&file, b"first result").unwrap();
        journal.append("turn_end", Map::new()).unwrap();
        journal
            .append(
                "user",
                serde_json::json!({"text":"second request","steer":true,"media":{"kind":"image"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .checkpoint(std::slice::from_ref(&file), Some(&workspace))
            .unwrap();
        journal
            .append(
                "action",
                serde_json::json!({"tool":"edit","arguments":{"path":"a"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        fs::write(&file, b"second result").unwrap();
        journal.append("turn_end", Map::new()).unwrap();
        let report = journal.undo_checkpointed_turn_staged(&workspace).unwrap();
        assert_eq!(report.removed_text, "second request");
        assert!(report.removed_was_steered);
        assert_eq!(
            report.removed_media,
            Some(serde_json::json!({"kind":"image"}))
        );
        assert_eq!(fs::read(&file).unwrap(), b"first result");
        assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
        assert!(journal.inspect_checkpoint(first).unwrap().restorable);
        let report = journal.undo_checkpointed_turn_staged(&workspace).unwrap();
        assert_eq!(report.removed_text, "first request");
        assert_eq!(fs::read(&file).unwrap(), b"original");
        assert!(!journal.events.iter().any(|event| event.kind == "user"));
        let before = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal
                .undo_checkpointed_turn_staged(&workspace)
                .unwrap()
                .dropped,
            0
        );
        assert_eq!(
            fs::read(&journal.path).unwrap(),
            before,
            "no user means no phantom terminal"
        );
    }

    #[test]
    fn session_tools_preserve_text_checkpoint_and_receipt_undo() {
        for mode in ["text", "checkpoint", "receipt"] {
            let root = tempdir().unwrap();
            let workspace = root.path().join("workspace");
            fs::create_dir(&workspace).unwrap();
            let target = workspace.join("a");
            fs::write(&target, b"before").unwrap();
            let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
            let append = |journal: &mut NativeJournal, kind: &str, data: Value| {
                journal
                    .append(kind, data.as_object().unwrap().clone())
                    .unwrap();
            };
            append(&mut journal, "user", serde_json::json!({"text":mode}));
            for name in ["load_skill", "update_plan"] {
                append(
                    &mut journal,
                    "action",
                    serde_json::json!({"name":name,"call_id":name}),
                );
                if name == "update_plan" {
                    append(&mut journal, "todo", serde_json::json!({"items":[]}));
                }
                append(
                    &mut journal,
                    "tool_result",
                    serde_json::json!({"name":name,"call_id":name,"status":"succeeded","executed":true}),
                );
            }
            if mode == "checkpoint" {
                journal
                    .checkpoint(std::slice::from_ref(&target), Some(&workspace))
                    .unwrap();
            }
            if mode != "text" {
                append(
                    &mut journal,
                    "action",
                    serde_json::json!({"tool":"edit","call_id":"e","arguments":{
                        "path":"a","old_str":"before","new_str":"after"
                    }}),
                );
                fs::write(&target, b"after").unwrap();
                append(
                    &mut journal,
                    "tool_result",
                    serde_json::json!({"tool":"edit","call_id":"e","status":"succeeded","executed":true}),
                );
            }
            journal.append("turn_end", Map::new()).unwrap();
            let report = journal.undo_verified_files_staged(&workspace).unwrap();
            assert_eq!(report.removed_text, mode);
            assert_eq!(fs::read(&target).unwrap(), b"before");
            assert!(!journal.events.iter().any(|event| event.kind == "todo"));
        }
    }

    #[test]
    fn session_tools_never_qualify_other_effects_for_text_undo() {
        for (kind, data) in [
            ("action", serde_json::json!({"name":"update_plan_extra"})),
            (
                "action",
                serde_json::json!({"tool":"load_skill","name":"write"}),
            ),
            (
                "tool_result",
                serde_json::json!({"tool":"write","meta":{"read_only":true}}),
            ),
            ("effect_started", serde_json::json!({"name":"update_plan"})),
        ] {
            let root = tempdir().unwrap();
            let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
            journal.append("user", Map::new()).unwrap();
            journal
                .append(kind, data.as_object().unwrap().clone())
                .unwrap();
            assert!(!text_only_history(&journal.events));
        }
    }

    #[test]
    fn native_text_only_turn_undo_needs_no_checkpoint_and_preserves_earlier_turn() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        for text in ["first", "second"] {
            journal
                .append(
                    "user",
                    Map::from_iter([("text".into(), Value::String(text.into()))]),
                )
                .unwrap();
            journal
                .append(
                    "assistant",
                    Map::from_iter([("text".into(), Value::String("answer".into()))]),
                )
                .unwrap();
            journal.append("turn_end", Map::new()).unwrap();
        }
        let first_id = journal.events[1].event_id.clone();
        let report = journal.undo_checkpointed_turn_staged(&workspace).unwrap();
        assert_eq!(report.removed_text, "second");
        assert_eq!(report.dropped, 3);
        assert_eq!(journal.events[1].event_id, first_id);
        assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
        assert!(!journal.path.parent().unwrap().join("ckpt").exists());
        let report = journal.undo_checkpointed_turn_staged(&workspace).unwrap();
        assert_eq!(report.removed_text, "first");
        assert!(!journal.events.iter().any(|event| event.kind == "user"));
    }

    #[test]
    fn native_undo_refuses_uncovered_paths_and_commands_without_file_or_journal_mutation() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "user",
                Map::from_iter([("text".into(), Value::String("do work".into()))]),
            )
            .unwrap();
        journal.checkpoint(&[], Some(&workspace)).unwrap();
        journal
            .append(
                "action",
                serde_json::json!({"tool":"write","arguments":{"path":"uncovered"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        fs::write(workspace.join("uncovered"), b"keep").unwrap();
        let before = fs::read(&journal.path).unwrap();
        let report = journal.undo_checkpointed_turn_staged(&workspace).unwrap();
        assert_eq!(report.dropped, 0);
        assert!(!report.unrestorable.is_empty());
        assert_eq!(fs::read(&journal.path).unwrap(), before);
        assert_eq!(fs::read(workspace.join("uncovered")).unwrap(), b"keep");
        journal
            .append(
                "action",
                serde_json::json!({"tool":"exec","arguments":{"cmd":"touch unknown"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let before = fs::read(&journal.path).unwrap();
        let report = journal.undo_checkpointed_turn_staged(&workspace).unwrap();
        assert_eq!(report.commands, vec!["touch unknown"]);
        assert_eq!(report.dropped, 0);
        assert_eq!(fs::read(&journal.path).unwrap(), before);
    }

    #[test]
    fn native_restore_crash_child() {
        let Ok(home) = std::env::var("KEPIK_TEST_NATIVE_RESTORE_HOME") else {
            return;
        };
        let workspace = std::env::var("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE").unwrap();
        let mut journal = NativeJournal::open_session(Path::new(&home), "s").unwrap();
        if std::env::var("KEPIK_TEST_NATIVE_RESTORE_VERIFIED_FILES").as_deref() == Ok("1") {
            journal
                .undo_verified_files_staged(Path::new(&workspace))
                .unwrap();
        } else if std::env::var("KEPIK_TEST_NATIVE_RESTORE_LINE").as_deref() == Ok("1") {
            journal
                .undo_line_edits_staged(Path::new(&workspace))
                .unwrap();
        } else if std::env::var("KEPIK_TEST_NATIVE_RESTORE_CREATION").as_deref() == Ok("1") {
            journal
                .undo_proven_receipts_staged(Path::new(&workspace))
                .unwrap();
        } else if std::env::var("KEPIK_TEST_NATIVE_RESTORE_MIXED").as_deref() == Ok("1") {
            journal
                .undo_mixed_edits_staged(Path::new(&workspace))
                .unwrap();
        } else if std::env::var("KEPIK_TEST_NATIVE_RESTORE_EXACT_EDIT").as_deref() == Ok("1") {
            journal
                .undo_exact_edits_staged(Path::new(&workspace))
                .unwrap();
        } else if std::env::var("KEPIK_TEST_NATIVE_RESTORE_UNDO").as_deref() == Ok("1") {
            journal
                .undo_checkpointed_turn_staged(Path::new(&workspace))
                .unwrap();
        } else {
            journal
                .restore_checkpoint_staged(0, Path::new(&workspace))
                .unwrap();
        }
        panic!("requested crash boundary did not fire");
    }

    #[test]
    fn native_restore_process_death_preserves_protocol_at_every_publication_boundary() {
        for boundary in [
            "after_intent",
            "after_target",
            "after_progress",
            "after_archive",
            "after_retirement",
            "after_one_retirement",
            "after_journal",
        ] {
            let (root, mut journal, workspace, _) = fixture();
            let source = fs::read(&journal.path).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::native_journal::restore_plan::restore::tests::native_restore_crash_child",
                ])
                .env("KEPIK_TEST_NATIVE_RESTORE_HOME", root.path())
                .env("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE", &workspace)
                .env("KEPIK_TEST_NATIVE_RESTORE_FAULT", boundary)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .output()
                .unwrap();
            assert_eq!(
                status.status.code(),
                Some(86),
                "{boundary}: {}",
                String::from_utf8_lossy(&status.stderr)
            );
            let intent_path = journal.path.parent().unwrap().join(".restore-intent.json");
            let intent: NativeRestoreIntent =
                serde_json::from_slice(&fs::read(&intent_path).unwrap()).unwrap();
            let a_before = fs::read(workspace.join("a")).unwrap();
            let b_before = fs::read(workspace.join("b")).ok();
            let raw_before = fs::read(&journal.path).unwrap();
            let recovery = journal.recover_native_restore().unwrap();
            if matches!(boundary, "after_intent" | "after_target" | "after_progress") {
                assert!(
                    matches!(recovery, NativeRestoreRecovery::Pending { .. }),
                    "{boundary}"
                );
                assert_eq!(fs::read(&journal.path).unwrap(), source);
                assert!(intent_path.exists());
            } else {
                assert!(
                    matches!(recovery, NativeRestoreRecovery::Finalized { .. }),
                    "{boundary}"
                );
                assert!(!intent_path.exists());
                assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a0");
                assert!(!workspace.join("b").exists());
                if boundary == "after_journal" {
                    assert_eq!(fs::read(&journal.path).unwrap(), raw_before);
                }
            }
            assert_eq!(
                fs::read(workspace.join("a")).unwrap(),
                a_before,
                "recovery repeated a target effect at {boundary}"
            );
            assert_eq!(fs::read(workspace.join("b")).ok(), b_before);
            let backup =
                operation_directory(journal.path.parent().unwrap(), &intent.operation_id).unwrap();
            assert_eq!(fs::read(backup.join("source.jsonl")).unwrap(), source);
        }
    }

    #[test]
    fn native_undo_recovers_after_archive_with_undo_marker_and_preserves_prior_boundary_checkpoint()
    {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let file = workspace.join("a");
        fs::write(&file, b"original").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .checkpoint(std::slice::from_ref(&file), Some(&workspace))
            .unwrap();
        journal
            .append(
                "user",
                Map::from_iter([("text".into(), Value::String("undo me".into()))]),
            )
            .unwrap();
        journal
            .checkpoint(std::slice::from_ref(&file), Some(&workspace))
            .unwrap();
        journal
            .append(
                "action",
                serde_json::json!({"tool":"write","arguments":{"path":"a"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        fs::write(&file, b"changed").unwrap();
        journal.append("turn_end", Map::new()).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::native_journal::restore_plan::restore::tests::native_restore_crash_child",
            ])
            .env("KEPIK_TEST_NATIVE_RESTORE_HOME", root.path())
            .env("KEPIK_TEST_NATIVE_RESTORE_WORKSPACE", &workspace)
            .env("KEPIK_TEST_NATIVE_RESTORE_FAULT", "after_archive")
            .env("KEPIK_TEST_NATIVE_RESTORE_UNDO", "1")
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(86),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(fs::read(&file).unwrap(), b"original");
        assert!(matches!(
            journal.recover_native_restore().unwrap(),
            NativeRestoreRecovery::Finalized { .. }
        ));
        assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
        assert!(!journal.events.iter().any(|event| event.kind == "user"));
        assert!(
            journal.inspect_checkpoint(0).unwrap().restorable,
            "snapshot exactly at user cut must stay available"
        );
        assert!(!journal.inspect_checkpoint(1).unwrap().restorable);
    }

    fn fixture() -> (tempfile::TempDir, NativeJournal, PathBuf, u64) {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"a0").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal.append("user", Map::new()).unwrap();
        let first = journal
            .checkpoint(
                &[workspace.join("a"), workspace.join("b")],
                Some(&workspace),
            )
            .unwrap();
        fs::write(workspace.join("a"), b"a1").unwrap();
        fs::write(workspace.join("b"), b"b1").unwrap();
        journal
            .append(
                "assistant",
                Map::from_iter([("text".into(), Value::String("middle".into()))]),
            )
            .unwrap();
        journal
            .checkpoint(
                &[workspace.join("a"), workspace.join("b")],
                Some(&workspace),
            )
            .unwrap();
        fs::write(workspace.join("a"), b"external edit").unwrap();
        fs::write(workspace.join("b"), b"b2").unwrap();
        journal
            .append(
                "turn_end",
                Map::from_iter([("reason".into(), Value::String("done".into()))]),
            )
            .unwrap();
        (root, journal, workspace, first)
    }

    #[cfg(windows)]
    #[test]
    fn windows_restore_refuses_aliased_storage_and_duplicate_targets() {
        let (home, mut journal, workspace, id) = fixture();
        let mut plan = journal.plan_restore(id, &workspace).unwrap();
        let session = journal.path.parent().unwrap();
        refuse_storage_targets(session, &plan).unwrap();
        for path in [r"SESSIONS\s\events.jsonl", r"LOCKS\held", "migration.JSON"] {
            plan.targets[1].path = home.path().join(path).to_string_lossy().into_owned();
            assert_eq!(
                refuse_storage_targets(session, &plan).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
        }
        plan.targets[1].path = workspace.join("A").to_string_lossy().into_owned();
        assert_eq!(
            refuse_storage_targets(session, &plan).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    fn pending(
        journal: &mut NativeJournal,
        workspace: &Path,
        id: u64,
        complete: bool,
    ) -> NativeRestoreIntent {
        let plan = journal.plan_restore(id, workspace).unwrap();
        let mut intent = journal.prepare_native_restore(plan).unwrap();
        if complete {
            for (index, target) in intent.plan.targets.iter().enumerate() {
                let desired = &target.steps.last().unwrap();
                let path = Path::new(&target.path);
                if desired.desired.missing {
                    if path.exists() {
                        fs::remove_file(path).unwrap();
                    }
                } else {
                    let source = journal
                        .path
                        .parent()
                        .unwrap()
                        .join(desired.blob_path.as_ref().unwrap());
                    atomic_bytes(path, &fs::read(source).unwrap()).unwrap();
                    if let Some(mode) = desired.desired.mode {
                        set_restore_mode(path, mode).unwrap();
                    }
                }
                intent.completed[index] = target.steps.len();
            }
        }
        atomic_json(
            &journal.path.parent().unwrap().join(".restore-intent.json"),
            &intent,
        )
        .unwrap();
        intent
    }

    #[test]
    fn staged_multi_checkpoint_restore_keeps_backups_and_commits_one_terminal_with_stable_prefix() {
        let (_root, mut journal, workspace, id) = fixture();
        let before = journal.events.clone();
        let source = fs::read(&journal.path).unwrap();
        let report = journal.restore_checkpoint_staged(id, &workspace).unwrap();
        assert_eq!(report.checkpoint_ids, vec![1, 0]);
        assert_eq!(report.archived_events, 2);
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a0");
        assert!(!workspace.join("b").exists());
        assert_eq!(journal.events.len(), 3);
        assert_eq!(journal.events[0].event_id, before[0].event_id);
        assert_eq!(journal.events[1].event_id, before[1].event_id);
        assert_eq!(journal.events[2].payload["reason"], "rewind");
        let session = journal.path.parent().unwrap();
        let backup = operation_directory(session, &report.operation_id).unwrap();
        assert_eq!(fs::read(backup.join("source.jsonl")).unwrap(), source);
        let intent: NativeRestoreIntent =
            serde_json::from_slice(&fs::read(backup.join("backup.json")).unwrap()).unwrap();
        let a = intent
            .plan
            .targets
            .iter()
            .position(|target| Path::new(&target.path) == workspace.join("a"))
            .expect("backup for the exact workspace file");
        assert_eq!(
            fs::read(backup.join(intent.before_blobs[a].as_ref().unwrap())).unwrap(),
            b"external edit"
        );
        assert!(!journal.inspect_checkpoint(0).unwrap().restorable);
        assert!(!journal.inspect_checkpoint(1).unwrap().restorable);
        assert!(!session.join(".restore-intent.json").exists());
        assert!(matches!(
            journal.recover_native_restore().unwrap(),
            NativeRestoreRecovery::None
        ));
    }

    #[test]
    fn interrupted_native_restore_stays_pending_without_replaying_any_file_step() {
        let (root, mut journal, workspace, id) = fixture();
        let intent = pending(&mut journal, &workspace, id, false);
        let before = source_tree_sha256(root.path()).unwrap();
        assert!(matches!(
            journal.recover_native_restore().unwrap(),
            NativeRestoreRecovery::Pending {
                completed_steps: 0,
                ..
            }
        ));
        // Lock files can be created by explicit recovery, but user files, source
        // journal, backups and mutable intent are never changed on Pending.
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"external edit");
        assert_eq!(fs::read(workspace.join("b")).unwrap(), b"b2");
        assert_eq!(
            native_file_hash(&journal.path).unwrap(),
            intent.plan.source_journal_sha256
        );
        assert!(root.path().exists());
        assert!(!before.is_empty());
        assert_eq!(
            journal.append("user", Map::new()).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
    }

    #[test]
    fn native_recovery_finalizes_already_proven_world_and_is_byte_idempotent_after_commit() {
        let (_root, mut journal, workspace, id) = fixture();
        let intent = pending(&mut journal, &workspace, id, true);
        journal.finish_native_restore(&intent).unwrap();
        let session = journal.path.parent().unwrap().to_path_buf();
        let archive = session.join(format!("rewind-{}.jsonl", intent.operation_id));
        let journal_bytes = fs::read(&journal.path).unwrap();
        let archive_bytes = fs::read(&archive).unwrap();
        assert!(matches!(
            journal.recover_native_restore().unwrap(),
            NativeRestoreRecovery::Finalized { .. }
        ));
        assert_eq!(fs::read(&journal.path).unwrap(), journal_bytes);
        assert_eq!(fs::read(&archive).unwrap(), archive_bytes);
        assert!(matches!(
            journal.recover_native_restore().unwrap(),
            NativeRestoreRecovery::None
        ));
    }

    #[test]
    fn native_recovery_refuses_drift_or_tampered_intent_without_cut_or_archive() {
        let (_root, mut journal, workspace, id) = fixture();
        let intent = pending(&mut journal, &workspace, id, true);
        let session = journal.path.parent().unwrap().to_path_buf();
        let mut raw = fs::read(&journal.path).unwrap();
        raw.extend_from_slice(b"\n");
        fs::write(&journal.path, &raw).unwrap();
        assert_eq!(
            journal.recover_native_restore().unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(&journal.path).unwrap(), raw);
        assert!(!session
            .join(format!("rewind-{}.jsonl", intent.operation_id))
            .exists());
        let mut changed = intent.clone();
        changed.plan.targets[0].path = workspace.join("other").to_string_lossy().into_owned();
        atomic_json(&session.join(".restore-intent.json"), &changed).unwrap();
        assert_eq!(
            journal.recover_native_restore().unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&journal.path).unwrap(), raw);
    }

    #[test]
    fn native_recovery_preserves_external_edits_after_all_steps_were_marked_complete() {
        let (_root, mut journal, workspace, id) = fixture();
        let intent = pending(&mut journal, &workspace, id, true);
        fs::write(workspace.join("a"), b"new external edit").unwrap();
        assert!(matches!(
            journal.recover_native_restore().unwrap(),
            NativeRestoreRecovery::Pending { .. }
        ));
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"new external edit");
        assert_eq!(
            native_file_hash(&journal.path).unwrap(),
            intent.plan.source_journal_sha256
        );
    }

    #[test]
    fn native_restore_refuses_self_storage_and_active_turn_before_file_changes() {
        let (root, mut journal, workspace, id) = fixture();
        let lease = journal.try_acquire_turn_lease().unwrap();
        assert_eq!(
            journal
                .restore_checkpoint_staged(id, &workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"external edit");
        drop(lease);
        let path = journal.path.clone();
        let self_checkpoint = journal
            .checkpoint(std::slice::from_ref(&path), Some(root.path()))
            .unwrap();
        assert_eq!(
            journal
                .restore_checkpoint_staged(self_checkpoint, root.path())
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        assert!(!journal
            .path
            .parent()
            .unwrap()
            .join(".restore-intent.json")
            .exists());
    }

    #[test]
    fn crash_between_target_mutation_and_progress_write_never_replays_or_commits() {
        let (_root, mut journal, workspace, id) = fixture();
        let intent = pending(&mut journal, &workspace, id, false);
        // The world changed but durable progress did not: treat completion as
        // ambiguous even if final bytes happen to match a desired snapshot.
        fs::write(workspace.join("a"), b"a0").unwrap();
        fs::remove_file(workspace.join("b")).unwrap();
        assert!(matches!(
            journal.recover_native_restore().unwrap(),
            NativeRestoreRecovery::Pending {
                completed_steps: 0,
                ..
            }
        ));
        assert_eq!(
            native_file_hash(&journal.path).unwrap(),
            intent.plan.source_journal_sha256
        );
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a0");
        let before = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal.finish_native_restore(&intent).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(&journal.path).unwrap(), before);
    }

    #[test]
    fn native_restore_archive_collision_is_preserved_byte_for_byte() {
        let (_root, mut journal, workspace, id) = fixture();
        let intent = pending(&mut journal, &workspace, id, true);
        let archive = journal
            .path
            .parent()
            .unwrap()
            .join(format!("rewind-{}.jsonl", intent.operation_id));
        fs::write(&archive, b"preserve conflicting archive").unwrap();
        assert_eq!(
            journal.recover_native_restore().unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&archive).unwrap(), b"preserve conflicting archive");
        assert_eq!(
            native_file_hash(&journal.path).unwrap(),
            intent.plan.source_journal_sha256
        );
    }

    #[test]
    fn native_recovery_refuses_changed_checkpoint_set_before_archiving_or_retirement() {
        let (_root, mut journal, workspace, id) = fixture();
        let intent = pending(&mut journal, &workspace, id, true);
        let session = journal.path.parent().unwrap().to_path_buf();
        let added = session.join("ckpt/c99");
        fs::create_dir(&added).unwrap();
        atomic_json(
            &added.join("manifest.json"),
            &serde_json::json!({"files":[],"missing":[],"event_n":0}),
        )
        .unwrap();
        let before = fs::read(session.join("ckpt/c0/manifest.json")).unwrap();
        assert_eq!(
            journal.recover_native_restore().unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(
            fs::read(session.join("ckpt/c0/manifest.json")).unwrap(),
            before
        );
        assert!(!session
            .join(format!("rewind-{}.jsonl", intent.operation_id))
            .exists());
    }

    #[test]
    fn native_recovery_refuses_same_count_replacement_of_nonretired_checkpoint() {
        let (root, mut journal, workspace, id) = fixture();
        // An earlier checkpoint remains outside this rewind's retirement set.
        let old = journal.path.parent().unwrap().join("ckpt/c99");
        fs::create_dir(&old).unwrap();
        atomic_json(
            &old.join("manifest.json"),
            &serde_json::json!({"files":[],"missing":[],"event_n":0,"inactive":true}),
        )
        .unwrap();
        let intent = pending(&mut journal, &workspace, id, true);
        let session = journal.path.parent().unwrap().to_path_buf();
        fs::rename(&old, session.join("ckpt/c100")).unwrap();
        assert_eq!(
            journal.recover_native_restore().unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(
            native_file_hash(&journal.path).unwrap(),
            intent.plan.source_journal_sha256
        );
        assert!(!session
            .join(format!("rewind-{}.jsonl", intent.operation_id))
            .exists());
        assert!(root.path().exists());
    }

    #[test]
    fn native_recovery_refuses_corrupted_before_backup_without_mutating_completed_world() {
        let (_root, mut journal, workspace, id) = fixture();
        let intent = pending(&mut journal, &workspace, id, true);
        let session = journal.path.parent().unwrap().to_path_buf();
        let backup = operation_directory(&session, &intent.operation_id).unwrap();
        let blob = intent.before_blobs.iter().flatten().next().unwrap();
        fs::write(backup.join(blob), b"corrupted before snapshot").unwrap();
        let before = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal.recover_native_restore().unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&journal.path).unwrap(), before);
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a0");
        assert!(!session
            .join(format!("rewind-{}.jsonl", intent.operation_id))
            .exists());
    }

    #[cfg(unix)]
    #[test]
    fn native_recovery_refuses_replaced_workspace_root_even_with_identical_target_bytes() {
        let (root, mut journal, workspace, id) = fixture();
        let intent = pending(&mut journal, &workspace, id, true);
        fs::rename(&workspace, root.path().join("workspace-original")).unwrap();
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"a0").unwrap();
        let before = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal.recover_native_restore().unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(&journal.path).unwrap(), before);
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"a0");
        assert!(journal
            .path
            .parent()
            .unwrap()
            .join(".restore-intent.json")
            .exists());
        assert!(!journal
            .path
            .parent()
            .unwrap()
            .join(format!("rewind-{}.jsonl", intent.operation_id))
            .exists());
    }
}
