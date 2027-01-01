//! Read-only receipt reversal evidence for paths without checkpoint coverage.
//! There is deliberately no apply operation. Unique exact edit inverses and
//! explicitly proven creations can be planned; ambiguous history never deletes.
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeReceiptUndoStep {
    pub action_event_id: String,
    pub result_event_id: String,
    pub args_hash: String,
    pub path: String,
    pub operation: String,
    pub before_sha256: String,
    pub desired_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeReceiptUndoPlan {
    pub schema: String,
    pub workspace_root: String,
    pub workspace_identity: NativeWorkspaceIdentity,
    pub cut_event_seq: Option<u64>,
    pub source_journal_sha256: String,
    pub checkpoint_manifest_sha256: BTreeMap<String, String>,
    pub initial_states: BTreeMap<String, NativeRestoreState>,
    pub steps: Vec<NativeReceiptUndoStep>,
    pub commands: Vec<String>,
    pub spawns: Vec<String>,
    pub refusals: Vec<String>,
    pub mutation_performed: bool,
    pub reversible_subset_ready: bool,
}

impl NativeJournal {
    /// Read-only precondition validation; no serialized step is ever used as
    /// an executable instruction. Rebuild from journal and current world.
    pub fn validate_receipt_undo_plan(
        &mut self,
        plan: &NativeReceiptUndoPlan,
        workspace: &Path,
    ) -> io::Result<()> {
        if plan.schema != "kepik.native.receipt-undo-plan/1" || plan.mutation_performed {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "invalid receipt undo plan schema/state",
            ));
        }
        let workspace = canonical_restore_path(workspace)?;
        if Path::new(&plan.workspace_root) != workspace {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "receipt undo plan belongs to a different workspace",
            ));
        }
        plan.workspace_identity.validate()?;
        if self.plan_receipt_undo(&workspace)? != *plan {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "receipt undo plan no longer matches current evidence",
            ));
        }
        Ok(())
    }

    /// Inspect receipt inverses without modifying files, journal or checkpoints.
    /// Does not authorize a journal cut: all planned bytes must eventually be
    /// backed up and bound into the native restore transaction before apply.
    pub fn plan_receipt_undo(&mut self, workspace: &Path) -> io::Result<NativeReceiptUndoPlan> {
        self.require_no_restore_intent()?;
        self.refresh()?;
        if self.valid_bytes != self.disk_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "cannot inspect receipt undo from torn native journal",
            ));
        }
        let workspace = canonical_restore_path(workspace)?;
        let workspace_identity = NativeWorkspaceIdentity::capture(&workspace)?;
        let cut = self.events.iter().rposition(|event| event.kind == "user");
        let source_journal_sha256 = native_file_hash(&self.path)?;
        if source_journal_sha256 != format!("{:x}", self.prefix_hash.clone().finalize()) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "journal changed after receipt undo refresh",
            ));
        }
        let mut plan = NativeReceiptUndoPlan {
            schema: "kepik.native.receipt-undo-plan/1".into(),
            workspace_root: workspace.to_string_lossy().into_owned(),
            workspace_identity,
            cut_event_seq: cut.map(|position| position as u64),
            source_journal_sha256,
            checkpoint_manifest_sha256: BTreeMap::new(),
            initial_states: BTreeMap::new(),
            steps: Vec::new(),
            commands: Vec::new(),
            spawns: Vec::new(),
            refusals: Vec::new(),
            mutation_performed: false,
            reversible_subset_ready: false,
        };
        let Some(cut) = cut else {
            return Ok(plan);
        };
        let mut covered = BTreeMap::<PathBuf, Vec<u64>>::new();
        let mut history = HashSet::new();
        let checkpoints = self.path.parent().unwrap().join("ckpt");
        if checkpoints.exists() {
            for id in checkpoint_ids(&checkpoints, 0)? {
                let manifest_path = checkpoints.join(format!("c{id}/manifest.json"));
                let hash = native_file_hash(&manifest_path)?;
                let inspection = self.inspect_checkpoint(id)?;
                if native_file_hash(&manifest_path)? != hash {
                    return Err(io::Error::new(
                        ErrorKind::WouldBlock,
                        "checkpoint changed during receipt undo inspection",
                    ));
                }
                plan.checkpoint_manifest_sha256
                    .insert(format!("ckpt/c{id}/manifest.json"), hash);
                let boundary = inspection.manifest["event_n"].as_u64().ok_or_else(|| {
                    io::Error::new(
                        ErrorKind::InvalidData,
                        "receipt undo checkpoint boundary is absent",
                    )
                })?;
                for key in ["files", "missing"] {
                    if let Some(paths) = inspection.manifest.get(key).and_then(Value::as_array) {
                        for path in paths.iter().filter_map(Value::as_str) {
                            if boundary <= cut as u64 && key == "files" {
                                history.insert(normalize_native_target(Path::new(path))?);
                            }
                            if boundary > cut as u64 && inspection.restorable {
                                covered
                                    .entry(normalize_native_target(Path::new(path))?)
                                    .or_default()
                                    .push(boundary);
                            }
                        }
                    }
                }
                if boundary > cut as u64
                    && !inspection.restorable
                    && inspection.manifest.get("inactive").and_then(Value::as_bool) != Some(true)
                {
                    plan.refusals
                        .push(format!("checkpoint c{id} has incomplete coverage"));
                }
            }
        }
        for event in &self.events[..cut] {
            if let Some(path) = event
                .payload
                .get("arguments")
                .and_then(|args| args.get("path"))
                .and_then(Value::as_str)
            {
                history.insert(normalize_native_target(&workspace.join(path))?);
            }
        }
        let mut virtual_files = BTreeMap::<PathBuf, Option<Vec<u8>>>::new();
        let mut initial_states = BTreeMap::new();
        for (position, event) in self.events.iter().enumerate().skip(cut).rev() {
            if event.kind != "action" {
                continue;
            }
            let tool = event
                .payload
                .get("tool")
                .or_else(|| event.payload.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let args = event
                .payload
                .get("arguments")
                .cloned()
                .unwrap_or(Value::Null);
            if matches!(tool, "exec" | "py") {
                plan.commands.push(
                    args.get(if tool == "exec" { "cmd" } else { "code" })
                        .and_then(Value::as_str)
                        .unwrap_or(tool)
                        .chars()
                        .take(200)
                        .collect(),
                );
                continue;
            }
            if matches!(tool, "spawn" | "subagent") {
                plan.spawns.push(tool.into());
                continue;
            }
            if !matches!(tool, "edit" | "write") {
                if !matches!(tool, "read" | "map" | "search" | "todo" | "note")
                    && !crate::storage::session_tool_row(&event.payload)
                {
                    plan.refusals
                        .push(format!("unsupported effect receipt: {tool}"));
                }
                continue;
            }
            let Some(path) = args.get("path").and_then(Value::as_str) else {
                plan.refusals
                    .push(format!("{tool}: no explicit target path"));
                continue;
            };
            let target =
                contained_target(&workspace, &normalize_native_target(&workspace.join(path))?)?;
            if covered
                .get(&target)
                .is_some_and(|boundaries| boundaries.iter().any(|boundary| *boundary <= event.seq))
            {
                continue;
            }
            let Some(call_id) = event.payload.get("call_id").and_then(Value::as_str) else {
                plan.refusals
                    .push(format!("{tool} {path}: no durable call identity"));
                continue;
            };
            if self
                .events
                .iter()
                .filter(|candidate| {
                    candidate.kind == "action"
                        && candidate.payload.get("call_id").and_then(Value::as_str) == Some(call_id)
                })
                .count()
                != 1
            {
                plan.refusals
                    .push(format!("{tool} {path}: reused action call identity"));
                continue;
            }
            let results = self.events[position + 1..]
                .iter()
                .filter(|result| {
                    result.kind == "tool_result"
                        && result.payload.get("call_id").and_then(Value::as_str) == Some(call_id)
                })
                .collect::<Vec<_>>();
            if results.len() != 1 {
                plan.refusals.push(format!(
                    "{tool} {path}: missing or conflicting result receipts"
                ));
                continue;
            }
            let result = results[0];
            let fingerprint = receipt_args_hash(tool, &args);
            if event
                .payload
                .get("args_hash")
                .and_then(Value::as_str)
                .is_some_and(|hash| hash != fingerprint)
            {
                plan.refusals.push(format!(
                    "{tool} {path}: durable arguments do not match action fingerprint"
                ));
                continue;
            }
            let receipt_tool = result
                .payload
                .get("tool")
                .or_else(|| result.payload.get("name"))
                .and_then(Value::as_str);
            let linked = result.payload.get("action_id").and_then(Value::as_str);
            let expected_link = format!("ev:{}", event.seq);
            if receipt_tool.is_some_and(|name| name != tool)
                || linked.is_some_and(|link| link != expected_link)
            {
                plan.refusals.push(format!(
                    "{tool} {path}: result identity does not match action"
                ));
                continue;
            }
            let status = result
                .payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("");
            if result.payload.get("executed").and_then(Value::as_bool) == Some(false)
                || matches!(status, "denied" | "rejected" | "not_executed" | "aborted")
            {
                continue;
            }
            if !matches!(status, "succeeded" | "success" | "ok") {
                plan.refusals
                    .push(format!("{tool} {path}: uncertain receipt status"));
                continue;
            }
            if !virtual_files.contains_key(&target) {
                let state = restore_state(&target)?;
                initial_states.insert(target.clone(), state);
                virtual_files.insert(
                    target.clone(),
                    match fs::read(&target) {
                        Ok(bytes) => Some(bytes),
                        Err(error) if error.kind() == ErrorKind::NotFound => None,
                        Err(error) => return Err(error),
                    },
                );
            }
            let Some(bytes) = virtual_files.get(&target).unwrap().as_ref() else {
                plan.refusals
                    .push(format!("{tool} {path}: target is missing"));
                continue;
            };
            let before_sha256 = sha256_hex(bytes);
            if tool == "edit" {
                // CAP-02 fail-closed: a whitespace-tolerant edit replaced a source
                // region that is NOT byte-equal to old_str (indentation/whitespace
                // drift, possibly re-indented new_str). The post-edit site still
                // equals new_str, so the uniqueness proof below would pass while
                // splicing old_str restores the MODEL's whitespace, not the file's
                // original bytes. The oracle marks such receipts
                // "(whitespace-tolerant match)" (syscalls.py mode_note, present iff
                // the literal old_str match failed); refuse an inverse we cannot
                // prove byte-exact instead of silently corrupting the restore.
                if receipt_edit_is_whitespace_tolerant(result) {
                    plan.refusals.push(format!(
                        "edit {path}: whitespace-tolerant match is not provably byte-exact"
                    ));
                    continue;
                }
                let (operation, desired) = match receipt_edit_inverse(&args, bytes) {
                    Ok(inverse) => inverse,
                    Err(error) => {
                        plan.refusals.push(format!("edit {path}: {error}"));
                        continue;
                    }
                };
                let hash = sha256_hex(&desired);
                virtual_files.insert(target.clone(), Some(desired));
                plan.steps.push(NativeReceiptUndoStep {
                    action_event_id: event.event_id.clone(),
                    result_event_id: result.event_id.clone(),
                    args_hash: fingerprint,
                    path: target.to_string_lossy().into_owned(),
                    operation: operation.into(),
                    before_sha256,
                    desired_sha256: Some(hash),
                });
            } else {
                let content = args.get("content").and_then(Value::as_str);
                let explicit_creation = receipt_creation_proven(result);
                let earlier_mention = self.events[..position].iter().any(|event| {
                    event
                        .payload
                        .get("arguments")
                        .and_then(|args| args.get("path"))
                        .and_then(Value::as_str)
                        .and_then(|path| normalize_native_target(&workspace.join(path)).ok())
                        .is_some_and(|path| path == target)
                });
                if !explicit_creation
                    || history.contains(&target)
                    || earlier_mention
                    || content.is_none_or(|content| content.as_bytes() != bytes)
                    || content.is_some_and(|content| {
                        crate::storage::redaction::contains_redaction_marker(content)
                    })
                {
                    plan.refusals.push(format!(
                        "write {path}: creation is not proven or current content differs"
                    ));
                    continue;
                }
                virtual_files.insert(target.clone(), None);
                plan.steps.push(NativeReceiptUndoStep {
                    action_event_id: event.event_id.clone(),
                    result_event_id: result.event_id.clone(),
                    args_hash: fingerprint,
                    path: target.to_string_lossy().into_owned(),
                    operation: "delete_proven_creation".into(),
                    before_sha256,
                    desired_sha256: None,
                });
            }
        }
        if native_file_hash(&self.path)? != plan.source_journal_sha256 {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "journal changed during receipt undo inspection",
            ));
        }
        for (path, expected) in initial_states {
            contained_target(&workspace, &path)?;
            if restore_state(&path)? != expected {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "target changed during receipt undo inspection",
                ));
            }
            plan.initial_states
                .insert(path.to_string_lossy().into_owned(), expected);
        }
        let mut checkpoint_paths = BTreeMap::new();
        if checkpoints.exists() {
            for id in checkpoint_ids(&checkpoints, 0)? {
                checkpoint_paths.insert(
                    format!("ckpt/c{id}/manifest.json"),
                    native_file_hash(&checkpoints.join(format!("c{id}/manifest.json")))?,
                );
            }
        }
        if checkpoint_paths != plan.checkpoint_manifest_sha256 {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "checkpoint set changed during receipt undo inspection",
            ));
        }
        plan.reversible_subset_ready = plan.refusals.is_empty()
            && plan.commands.is_empty()
            && plan.spawns.is_empty()
            && !plan.steps.is_empty();
        plan.workspace_identity.validate()?;
        Ok(plan)
    }
}

pub(super) fn receipt_args_hash(tool: &str, args: &Value) -> String {
    crate::tools::ToolCallEnvelope {
        protocol: "kepik.tool.v1".into(),
        call_id: String::new(),
        session_id: String::new(),
        tool: tool.into(),
        arguments: args.clone(),
        turn_start_event: None,
        deadline_ms: None,
        parent_call_id: None,
        extra: Map::new(),
    }
    .fingerprint()
}

pub(super) fn receipt_creation_proven(result: &NativeEvent) -> bool {
    if result.payload.get("executed").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    let mut proof = false;
    for key in ["created", "before_missing"] {
        for value in [
            result.payload.get(key),
            result.payload.get("meta").and_then(|meta| meta.get(key)),
        ]
        .into_iter()
        .flatten()
        {
            match value.as_bool() {
                Some(true) => proof = true,
                _ => return false,
            }
        }
    }
    proof
}

/// True when a successful edit receipt records a whitespace-tolerant match.
/// The oracle's exact-string edit mode falls back to a whitespace-normalized
/// region match only when the literal `old_str` is absent from the source, and
/// stamps "(whitespace-tolerant match)" into the result text in exactly that
/// case (kern/syscalls.py `mode_note = "" if old_str in src2 else ...`). Such an
/// edit is NOT byte-exact invertible from `args`+current bytes alone: the
/// original region differed from `old_str`, so the planner must refuse rather
/// than splice the model's whitespace back. The marker lives in the primary
/// result message (`text`), which the journal preserves verbatim.
pub(super) fn receipt_edit_is_whitespace_tolerant(result: &NativeEvent) -> bool {
    const MARKER: &str = "whitespace-tolerant match";
    for value in [
        result.payload.get("text"),
        result.payload.get("output"),
        result.payload.get("meta").and_then(|meta| meta.get("text")),
    ]
    .into_iter()
    .flatten()
    {
        if value.as_str().is_some_and(|text| text.contains(MARKER)) {
            return true;
        }
    }
    false
}

/// Receipt-only inverse with no fuzzy/occurrence/line relocation guesses.
/// Explicit line-range mode must never fall through to empty old_str handling.
/// CAP-02: the inverse is computed on RAW BYTES, never a lossy UTF-8
/// round-trip, so non-UTF-8 targets restore byte-exact when the inverse is
/// provably unique. Occurrence counting includes overlapping matches: a
/// self-overlapping replacement (e.g. "aa" inside "aaa") has more than one
/// candidate site and must refuse fail-closed instead of undoing the first.
pub(super) fn receipt_edit_inverse(
    args: &Value,
    bytes: &[u8],
) -> io::Result<(&'static str, Vec<u8>)> {
    let invalid = |message| io::Error::new(ErrorKind::InvalidData, message);
    let new = args
        .get("new_str")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("inverse replacement text is absent"))?;
    let range = args
        .get("start_line")
        .is_some_and(|value| value.as_u64() != Some(0))
        || args
            .get("end_line")
            .is_some_and(|value| value.as_u64() != Some(0));
    let (operation, old) = if range {
        let start = args
            .get("start_line")
            .and_then(Value::as_u64)
            .filter(|line| *line > 0)
            .ok_or_else(|| invalid("line-range start is invalid"))?;
        let end = args
            .get("end_line")
            .and_then(Value::as_u64)
            .filter(|line| *line >= start)
            .ok_or_else(|| invalid("line-range end is invalid"))?;
        let expected = args
            .get("expected")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| invalid("line-range expected text is absent"))?;
        if bytes.contains(&b'\r')
            || expected.contains('\r')
            || new.contains('\r')
            || expected.ends_with('\n')
            || new.ends_with('\n')
            || expected.split('\n').count() as u64 != end - start + 1
        {
            return Err(invalid(
                "line-range inverse has unqualified newline or range evidence",
            ));
        }
        ("reverse_line_range_edit", expected)
    } else {
        (
            "reverse_exact_edit",
            args.get("old_str")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("inverse old text is absent"))?,
        )
    };
    if new.is_empty()
        || crate::storage::redaction::contains_redaction_marker(old)
        || crate::storage::redaction::contains_redaction_marker(new)
    {
        return Err(invalid("inverse text is absent or redacted"));
    }
    // Count EVERY candidate site, including overlapping ones. Non-overlapping
    // str::matches semantics would accept "aa" in "aaa" as unique and silently
    // undo the wrong occurrence; the inverse must be provably exact.
    let replacement = new.as_bytes();
    let mut occurrences = 0usize;
    let mut offset = 0usize;
    if replacement.len() <= bytes.len() {
        for (index, window) in bytes.windows(replacement.len()).enumerate() {
            if window == replacement {
                if occurrences == 0 {
                    offset = index;
                }
                occurrences += 1;
                if occurrences > 1 {
                    break;
                }
            }
        }
    }
    if occurrences != 1 {
        return Err(invalid("inverse replacement is absent or ambiguous"));
    }
    if range
        && ((offset > 0 && bytes[offset - 1] != b'\n')
            || (offset + replacement.len() < bytes.len()
                && bytes[offset + replacement.len()] != b'\n'))
    {
        return Err(invalid("line-range replacement does not cover whole lines"));
    }
    let mut desired = Vec::with_capacity(bytes.len() - replacement.len() + old.len());
    desired.extend_from_slice(&bytes[..offset]);
    desired.extend_from_slice(old.as_bytes());
    desired.extend_from_slice(&bytes[offset + replacement.len()..]);
    Ok((operation, desired))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn qualified_line_range_inverse_restores_expected_lines_and_preserves_eof() {
        let args = serde_json::json!({"start_line":2,"end_line":3,"expected":"old α\nold β","new_str":"new γ"});
        let (operation, bytes) =
            receipt_edit_inverse(&args, b"head\nnew \xce\xb3\ntail\n").unwrap();
        assert_eq!(operation, "reverse_line_range_edit");
        assert_eq!(bytes, "head\nold α\nold β\ntail\n".as_bytes());
        let args =
            serde_json::json!({"start_line":2,"end_line":2,"expected":"old","new_str":"new"});
        assert_eq!(
            receipt_edit_inverse(&args, b"head\nnew").unwrap().1,
            b"head\nold"
        );
    }

    #[test]
    fn line_range_inverse_refuses_missing_ambiguous_partial_line_and_newline_guesses() {
        let valid =
            serde_json::json!({"start_line":2,"end_line":2,"expected":"old","new_str":"new"});
        for bytes in [
            b"head\nnew\nnew\n".as_slice(),
            b"head\nprefix new suffix\n".as_slice(),
            b"head\r\nnew\r\n".as_slice(),
        ] {
            assert!(receipt_edit_inverse(&valid, bytes).is_err());
        }
        for (key, value) in [
            ("start_line", Value::from(-1)),
            ("end_line", Value::from(0)),
            ("expected", Value::String(String::new())),
            ("expected", Value::String("old\nextra".into())),
            ("new_str", Value::String("new\n".into())),
            ("new_str", Value::String("[REDACTED]".into())),
        ] {
            let mut args = valid.clone();
            args[key] = value;
            assert!(
                receipt_edit_inverse(&args, b"head\nnew\n").is_err(),
                "unqualified range {key}"
            );
        }
    }

    fn emit(journal: &mut NativeJournal, kind: &str, fields: Value) {
        journal
            .append(kind, fields.as_object().unwrap().clone())
            .unwrap();
    }

    #[test]
    fn edit_inverse_refuses_both_marker_families_in_old_and_new() {
        // R3 closure: a redacted old_str/new_str can never prove a reversible
        // edit. The guard must fail closed on the legacy tool-layer marker AND
        // every oracle marker (span, pattern, honesty note), in either side.
        let markers = [
            "[REDACTED]",
            crate::storage::redaction::SECRET_SPAN_MARKER,
            crate::storage::redaction::PATTERN_MARKER,
            crate::storage::redaction::TOOL_TEXT_NOTE_PREFIX,
        ];
        for marker in markers {
            for side in ["old_str", "new_str"] {
                let mut args = serde_json::json!({
                    "path": "a",
                    "old_str": "old",
                    "new_str": "new",
                });
                args[side] = Value::String(format!("x{marker}y"));
                assert!(
                    receipt_edit_inverse(&args, b"head\nnew\n").is_err(),
                    "marker {marker:?} in {side} must refuse the inverse"
                );
            }
        }
        // A clean inverse still succeeds (the guard only gains refusals).
        let args = serde_json::json!({"path":"a","old_str":"old","new_str":"new"});
        assert!(receipt_edit_inverse(&args, b"head\nnew\n").is_ok());
    }

    #[test]
    fn creation_plan_refuses_both_marker_families_even_when_bytes_match() {
        // Site 341: isolate the marker guard by making the file bytes EQUAL the
        // journaled content, so only the redaction marker can trigger refusal.
        for marker in [
            "[REDACTED]",
            crate::storage::redaction::SECRET_SPAN_MARKER,
            crate::storage::redaction::PATTERN_MARKER,
            crate::storage::redaction::TOOL_TEXT_NOTE_PREFIX,
        ] {
            let content = format!("body {marker}");
            let root = tempdir().unwrap();
            let workspace = root.path().join("workspace");
            fs::create_dir(&workspace).unwrap();
            fs::write(workspace.join("a"), content.as_bytes()).unwrap();
            let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
            emit(&mut journal, "user", serde_json::json!({"text":"write"}));
            emit(
                &mut journal,
                "action",
                serde_json::json!({"call_id":"create","tool":"write","arguments":{"path":"a","content":content}}),
            );
            emit(
                &mut journal,
                "tool_result",
                serde_json::json!({"call_id":"create","tool":"write","status":"succeeded","executed":true,"meta":{"before_missing":true}}),
            );
            let plan = journal.plan_receipt_undo(&workspace).unwrap();
            assert!(
                plan.steps.is_empty(),
                "marker {marker:?} must refuse creation"
            );
            assert_eq!(plan.refusals.len(), 1);
            assert_eq!(fs::read(workspace.join("a")).unwrap(), content.as_bytes());
        }
    }

    #[test]
    fn receipt_planning_unwinds_stacked_exact_edits_without_writing_files() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"third").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        emit(&mut journal, "user", serde_json::json!({"text":"edit"}));
        for (id, old, new) in [("a", "first", "second"), ("b", "second", "third")] {
            emit(
                &mut journal,
                "action",
                serde_json::json!({"call_id":id,"tool":"edit","arguments":{"path":"a","old_str":old,"new_str":new}}),
            );
            emit(
                &mut journal,
                "tool_result",
                serde_json::json!({"call_id":id,"status":"succeeded","executed":true}),
            );
        }
        let before = source_tree_sha256(root.path()).unwrap();
        let plan = journal.plan_receipt_undo(&workspace).unwrap();
        assert_eq!(plan.steps.len(), 2);
        assert!(plan.refusals.is_empty());
        assert_eq!(plan.steps[1].desired_sha256, Some(sha256_hex(b"first")));
        assert_eq!(source_tree_sha256(root.path()).unwrap(), before);
        assert!(!plan.mutation_performed);
    }

    #[test]
    fn receipt_planning_refuses_whitespace_tolerant_edit_fail_closed() {
        // CAP-02: an imported Python edit that matched whitespace-tolerantly
        // replaced a source region NOT byte-equal to old_str. The post-edit site
        // still equals new_str (so the uniqueness proof passes), but splicing
        // old_str back would restore the MODEL's whitespace, not the original
        // bytes. The oracle stamps "(whitespace-tolerant match)" on the receipt
        // (syscalls.py mode_note); the planner must refuse, not emit a wrong step.
        for (disk, old, new) in [
            // C1: trailing-whitespace drift (original had two spaces before 1).
            ("def f():\n    return 2\n", "    return 1", "    return 2"),
            // C2: indent-prepend (original 2-space indent; new_str lost it).
            ("def f():\n  return 2\n", "    return 1", "return 2"),
        ] {
            let root = tempdir().unwrap();
            let workspace = root.path().join("workspace");
            fs::create_dir(&workspace).unwrap();
            fs::write(workspace.join("a"), disk.as_bytes()).unwrap();
            let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
            emit(&mut journal, "user", serde_json::json!({"text":"edit"}));
            emit(
                &mut journal,
                "action",
                serde_json::json!({"call_id":"a","tool":"edit","arguments":{"path":"a","old_str":old,"new_str":new}}),
            );
            emit(
                &mut journal,
                "tool_result",
                serde_json::json!({"call_id":"a","tool":"edit","status":"succeeded","executed":true,"text":"edited a (whitespace-tolerant match) (+12 -12 bytes)"}),
            );
            let plan = journal.plan_receipt_undo(&workspace).unwrap();
            assert!(
                plan.steps.is_empty(),
                "tolerant edit must not plan a non-byte-exact inverse: {plan:?}"
            );
            assert!(
                plan.refusals
                    .iter()
                    .any(|r| r.contains("whitespace-tolerant")),
                "expected a fail-closed tolerant refusal: {plan:?}"
            );
            assert_eq!(fs::read(workspace.join("a")).unwrap(), disk.as_bytes());
            assert!(!plan.mutation_performed);
        }
    }

    #[test]
    fn receipt_planning_still_unwinds_exact_edit_with_receipt_text() {
        // Control: an EXACT edit receipt carries text WITHOUT the tolerant
        // marker; the inverse stays provably byte-exact and must still plan.
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"second").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        emit(&mut journal, "user", serde_json::json!({"text":"edit"}));
        emit(
            &mut journal,
            "action",
            serde_json::json!({"call_id":"a","tool":"edit","arguments":{"path":"a","old_str":"first","new_str":"second"}}),
        );
        emit(
            &mut journal,
            "tool_result",
            serde_json::json!({"call_id":"a","tool":"edit","status":"succeeded","executed":true,"text":"edited a (+6 -5 bytes)"}),
        );
        let plan = journal.plan_receipt_undo(&workspace).unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert!(plan.refusals.is_empty());
        assert_eq!(plan.steps[0].desired_sha256, Some(sha256_hex(b"first")));
    }

    #[test]
    fn receipt_planning_requires_explicit_creation_and_refuses_ambiguous_edit() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"same same").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        emit(&mut journal, "user", serde_json::json!({}));
        emit(
            &mut journal,
            "action",
            serde_json::json!({"call_id":"a","tool":"edit","arguments":{"path":"a","old_str":"old","new_str":"same"}}),
        );
        emit(
            &mut journal,
            "tool_result",
            serde_json::json!({"call_id":"a","status":"succeeded","executed":true}),
        );
        emit(
            &mut journal,
            "action",
            serde_json::json!({"call_id":"b","tool":"write","arguments":{"path":"a","content":"same same"}}),
        );
        emit(
            &mut journal,
            "tool_result",
            serde_json::json!({"call_id":"b","status":"succeeded","executed":true}),
        );
        let plan = journal.plan_receipt_undo(&workspace).unwrap();
        assert!(plan.steps.is_empty());
        assert_eq!(plan.refusals.len(), 2);
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"same same");
    }

    #[test]
    fn receipt_planning_deletes_only_explicit_creation_and_never_a_prior_seen_path() {
        for seen in [false, true] {
            let root = tempdir().unwrap();
            let workspace = root.path().join("workspace");
            fs::create_dir(&workspace).unwrap();
            fs::write(workspace.join("a"), b"new").unwrap();
            let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
            if seen {
                emit(
                    &mut journal,
                    "action",
                    serde_json::json!({"tool":"read","arguments":{"path":"a"}}),
                );
            }
            emit(&mut journal, "user", serde_json::json!({"text":"write"}));
            emit(
                &mut journal,
                "action",
                serde_json::json!({"call_id":"create","tool":"write","arguments":{"path":"a","content":"new"}}),
            );
            emit(
                &mut journal,
                "tool_result",
                serde_json::json!({"call_id":"create","tool":"write","status":"succeeded","executed":true,"meta":{"before_missing":true}}),
            );
            let plan = journal.plan_receipt_undo(&workspace).unwrap();
            assert_eq!(plan.steps.len(), usize::from(!seen));
            assert_eq!(plan.refusals.len(), usize::from(seen));
            if !seen {
                assert_eq!(plan.steps[0].operation, "delete_proven_creation");
                assert!(plan.steps[0].desired_sha256.is_none());
            }
            assert_eq!(fs::read(workspace.join("a")).unwrap(), b"new");
        }
    }

    #[test]
    fn receipt_planning_does_not_reverse_denied_uncertain_or_mismatched_results() {
        for (status, name, expected) in [
            ("denied", "edit", 0),
            ("uncertain", "edit", 1),
            ("succeeded", "write", 1),
        ] {
            let root = tempdir().unwrap();
            let workspace = root.path().join("workspace");
            fs::create_dir(&workspace).unwrap();
            fs::write(workspace.join("a"), b"new").unwrap();
            let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
            emit(&mut journal, "user", serde_json::json!({}));
            emit(
                &mut journal,
                "action",
                serde_json::json!({"call_id":"edit","tool":"edit","arguments":{"path":"a","old_str":"old","new_str":"new"}}),
            );
            emit(
                &mut journal,
                "tool_result",
                serde_json::json!({"call_id":"edit","tool":name,"status":status}),
            );
            let plan = journal.plan_receipt_undo(&workspace).unwrap();
            assert!(plan.steps.is_empty());
            assert_eq!(plan.refusals.len(), expected);
            assert_eq!(fs::read(workspace.join("a")).unwrap(), b"new");
        }
    }

    #[test]
    fn receipt_plan_validation_detects_forged_steps_and_current_file_drift() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"new").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        emit(&mut journal, "user", serde_json::json!({}));
        emit(
            &mut journal,
            "action",
            serde_json::json!({"call_id":"a","tool":"edit","arguments":{"path":"a","old_str":"old","new_str":"new"}}),
        );
        emit(
            &mut journal,
            "tool_result",
            serde_json::json!({"call_id":"a","status":"succeeded","executed":true}),
        );
        let plan = journal.plan_receipt_undo(&workspace).unwrap();
        assert!(plan.reversible_subset_ready);
        journal
            .validate_receipt_undo_plan(&plan, &workspace)
            .unwrap();
        let mut changed = plan.clone();
        changed.steps[0].desired_sha256 = Some("forged".into());
        assert_eq!(
            journal
                .validate_receipt_undo_plan(&changed, &workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        fs::write(workspace.join("a"), b"external edit").unwrap();
        assert_eq!(
            journal
                .validate_receipt_undo_plan(&plan, &workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"external edit");
    }

    #[test]
    fn later_checkpoint_cannot_hide_an_earlier_uncovered_edit() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"new").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        emit(&mut journal, "user", serde_json::json!({}));
        emit(
            &mut journal,
            "action",
            serde_json::json!({"call_id":"e","tool":"edit","arguments":{"path":"a","old_str":"old","new_str":"new"}}),
        );
        emit(
            &mut journal,
            "tool_result",
            serde_json::json!({"call_id":"e","status":"succeeded","executed":true}),
        );
        journal
            .checkpoint(&[workspace.join("a")], Some(&workspace))
            .unwrap();
        let plan = journal.plan_receipt_undo(&workspace).unwrap();
        assert_eq!(
            plan.steps.len(),
            1,
            "a later snapshot is not pre-action coverage"
        );
        assert_eq!(plan.steps[0].operation, "reverse_exact_edit");
    }

    #[test]
    fn receipt_inverse_refuses_action_fingerprint_drift_without_rewriting_evidence() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"new").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        emit(&mut journal, "user", serde_json::json!({}));
        emit(
            &mut journal,
            "action",
            serde_json::json!({"call_id":"e","tool":"edit","args_hash":"sha256:wrong","arguments":{"path":"a","old_str":"old","new_str":"new"}}),
        );
        emit(
            &mut journal,
            "tool_result",
            serde_json::json!({"call_id":"e","tool":"edit","status":"succeeded","executed":true}),
        );
        let before = fs::read(&journal.path).unwrap();
        let plan = journal.plan_receipt_undo(&workspace).unwrap();
        assert!(!plan.reversible_subset_ready);
        assert!(plan.steps.is_empty());
        assert!(plan
            .refusals
            .iter()
            .any(|reason| reason.contains("fingerprint")));
        assert_eq!(fs::read(&journal.path).unwrap(), before);
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"new");
    }

    // CAP-02 undo-trust regressions. Python oracle defects (kern/journal.py):
    // read_text(errors="replace") corrupts non-UTF-8 bytes on undo, and exact
    // mode replaces the FIRST new_str occurrence without a uniqueness check.
    // Rust must restore byte-exact when the inverse is provably unique and
    // refuse fail-closed otherwise.

    #[test]
    fn cap02_exact_inverse_restores_non_utf8_bytes_exactly() {
        // The edit replaced "old" with "new" inside a file carrying raw
        // 0xFF/0xFE bytes. The inverse must restore the EXACT original bytes,
        // never a lossy UTF-8 round-trip (0xFF -> U+FFFD on disk).
        let args = serde_json::json!({"path":"a","old_str":"old","new_str":"new"});
        let (operation, bytes) =
            receipt_edit_inverse(&args, b"keep \xff byte new tail \xfe end").unwrap();
        assert_eq!(operation, "reverse_exact_edit");
        assert_eq!(bytes, b"keep \xff byte old tail \xfe end");
    }

    #[test]
    fn cap02_exact_inverse_refuses_self_overlapping_new_str() {
        // "aab" --(old="ab" -> new="aa")--> "aaa": the replacement "aa" occurs
        // at offsets 0 AND 1 (overlapping) and the true edit site was offset 1.
        // A non-overlapping count sees one match and would blindly undo offset
        // 0, restoring "aba" instead of "aab". The inverse is not provably
        // unique and must refuse fail-closed.
        let args = serde_json::json!({"path":"a","old_str":"ab","new_str":"aa"});
        assert!(receipt_edit_inverse(&args, b"aaa").is_err());
    }

    #[test]
    fn cap02_exact_inverse_refuses_duplicated_new_str() {
        // Python replaces the FIRST occurrence; Rust must refuse the ambiguity
        // instead of guessing which zone the edit touched.
        let args = serde_json::json!({"path":"a","old_str":"OLD","new_str":"NEW"});
        assert!(receipt_edit_inverse(&args, b"zone one NEW tail NEW zone two").is_err());
    }

    #[test]
    fn cap02_line_range_inverse_restores_non_utf8_context() {
        // Line-range proof stays byte-level too: invalid bytes outside the
        // edited zone must survive the inverse untouched.
        let args =
            serde_json::json!({"start_line":2,"end_line":2,"expected":"old","new_str":"new"});
        let (operation, bytes) = receipt_edit_inverse(&args, b"\xffhead\nnew\ntail\xfe\n").unwrap();
        assert_eq!(operation, "reverse_line_range_edit");
        assert_eq!(bytes, b"\xffhead\nold\ntail\xfe\n");
    }

    #[test]
    fn cap02_staged_undo_restores_non_utf8_file_byte_exact() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let original: &[u8] = b"keep \xff byte old tail \xfe end";
        fs::write(workspace.join("a"), b"keep \xff byte new tail \xfe end").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        emit(
            &mut journal,
            "user",
            serde_json::json!({"text":"edit binary file"}),
        );
        emit(
            &mut journal,
            "action",
            serde_json::json!({"call_id":"e","tool":"edit","arguments":{"path":"a","old_str":"old","new_str":"new"}}),
        );
        emit(
            &mut journal,
            "tool_result",
            serde_json::json!({"call_id":"e","tool":"edit","status":"succeeded","executed":true}),
        );
        let report = journal.undo_exact_edits_staged(&workspace).unwrap();
        assert_eq!(report.dropped, 3);
        assert_eq!(fs::read(workspace.join("a")).unwrap(), original);
        assert_eq!(journal.events.last().unwrap().payload["reason"], "undo");
    }

    #[test]
    fn cap02_staged_undo_refuses_overlapping_inverse_without_mutation() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        // Pre-edit "aab"; unique old "ab" at offset 1 replaced by "aa" -> "aaa".
        fs::write(workspace.join("a"), b"aaa").unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        emit(&mut journal, "user", serde_json::json!({"text":"edit"}));
        emit(
            &mut journal,
            "action",
            serde_json::json!({"call_id":"e","tool":"edit","arguments":{"path":"a","old_str":"ab","new_str":"aa"}}),
        );
        emit(
            &mut journal,
            "tool_result",
            serde_json::json!({"call_id":"e","tool":"edit","status":"succeeded","executed":true}),
        );
        let source = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal
                .undo_exact_edits_staged(&workspace)
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(fs::read(workspace.join("a")).unwrap(), b"aaa");
        assert_eq!(fs::read(&journal.path).unwrap(), source);
        assert!(!journal
            .path
            .parent()
            .unwrap()
            .join(".restore-intent.json")
            .exists());
    }

    #[test]
    fn cap02_checkpoint_undo_restores_non_utf8_bytes_exactly() {
        // Checkpoint-blob restore was already raw-byte safe; pin it so a future
        // text round-trip can never regress it.
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let file = workspace.join("a");
        let original: &[u8] = b"keep \xff byte old tail \xfe end";
        fs::write(&file, original).unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        emit(
            &mut journal,
            "user",
            serde_json::json!({"text":"edit binary file"}),
        );
        journal
            .checkpoint(std::slice::from_ref(&file), Some(&workspace))
            .unwrap();
        emit(
            &mut journal,
            "action",
            serde_json::json!({"call_id":"e","tool":"edit","arguments":{"path":"a","old_str":"old","new_str":"new"}}),
        );
        fs::write(&file, b"keep \xff byte new tail \xfe end").unwrap();
        emit(
            &mut journal,
            "tool_result",
            serde_json::json!({"call_id":"e","tool":"edit","status":"succeeded","executed":true}),
        );
        let report = journal.undo_checkpointed_turn_staged(&workspace).unwrap();
        assert!(report.unrestorable.is_empty());
        assert_eq!(fs::read(&file).unwrap(), original);
    }
}
