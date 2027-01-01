//! Development-only JSON bridge for the offline Python/Rust storage corpus.
//! Explicit roots are mandatory; this executable never selects a real home.
use kepik_core::memory::mission_packet::{
    MissionEnvFact, MissionEnvOptions, MissionSnapshot, MissionSources,
};
use kepik_core::Journal;
use serde_json::{json, Value};
use std::io::{self, Read};
use std::path::PathBuf;

/// F4b probe scratch writer: a standalone content-addressed offload mirroring
/// `session.offload` (journal.py:807-848 / journal.rs `offload`): sha256[:24],
/// reuse the first existing file holding the same bytes, else write
/// `{tag}-{digest}.txt`. All I/O stays under the declared corpus root; the pure
/// pager module itself never touches the filesystem (C13/I7). No journal is
/// created or mutated by this writer — render-only.
///
/// F4c P4-1 (final-review finding 1): `probe_scratch_dir` validates the path
/// COMPONENTS, but an attacker-planted symlink ENTRY inside the validated
/// directory is this writer's job. A dangling link defeated the old
/// `Path::exists()` + `fs::write` pair (exists() is false for a dangling link,
/// then write FOLLOWS it and creates the file outside the root). Containment
/// here is std-only, in three layers: (a) the reuse-candidate scan classifies
/// entries with `DirEntry::file_type()` (never follows a link) and skips
/// anything that is not a regular file; (b) the target path is
/// `symlink_metadata`d before ANY read or write and refused when it exists and
/// is a symlink or non-regular file; (c) new files are created with
/// `OpenOptions::create_new(true)` (O_EXCL — atomically rejects an existing
/// entry, symlink or not), and an `AlreadyExists` loser is only accepted after
/// re-verifying a REAL regular file holding exactly these bytes. A refused
/// offload returns None and the pager keeps the body inline (fail-open, C13).
struct FsScratch {
    dir: PathBuf,
}
impl kepik_core::memory::pager::ScratchWriter for FsScratch {
    fn offload(&self, tag: &str, content: &str) -> Option<String> {
        use sha2::{Digest, Sha256};
        if tag.is_empty()
            || tag.len() > 100
            || !tag
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
        {
            return None;
        }
        let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
        std::fs::create_dir_all(&self.dir).ok()?;
        let suffix = format!("-{}.txt", &digest[..24]);
        let mut candidates: Vec<PathBuf> = Vec::new();
        for entry in std::fs::read_dir(&self.dir).ok()? {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(&suffix) {
                continue;
            }
            // (a) DirEntry::file_type() does NOT follow symlinks: a symlink or
            // other non-regular entry is never read and never reused, even when
            // its target holds the same bytes outside the root.
            if !entry.file_type().ok()?.is_file() {
                continue;
            }
            if std::fs::read(entry.path()).ok()? == content.as_bytes() {
                candidates.push(entry.path());
            }
        }
        candidates.sort();
        if let Some(path) = candidates.into_iter().next() {
            return Some(path.to_string_lossy().into_owned());
        }
        let path = self.dir.join(format!("{tag}-{}.txt", &digest[..24]));
        // (b) Refuse an existing symlink/non-regular target BEFORE any read or
        // write: symlink_metadata never follows the final component, so a
        // dangling link (exists() == false, write follows) is caught here.
        match std::fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return None;
                }
                if std::fs::read(&path).ok()? != content.as_bytes() {
                    return None;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // (c) O_EXCL create: if the name appeared between the scan and
                // here (any entry type, symlink included), create_new fails
                // atomically instead of following it.
                use std::io::Write;
                let mut file = match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                {
                    Ok(file) => file,
                    Err(race) if race.kind() == io::ErrorKind::AlreadyExists => {
                        let meta = std::fs::symlink_metadata(&path).ok()?;
                        if meta.file_type().is_symlink() || !meta.is_file() {
                            return None;
                        }
                        if std::fs::read(&path).ok()? != content.as_bytes() {
                            return None;
                        }
                        return Some(path.to_string_lossy().into_owned());
                    }
                    Err(_) => return None,
                };
                file.write_all(content.as_bytes()).ok()?;
            }
            Err(_) => return None,
        }
        Some(path.to_string_lossy().into_owned())
    }
    fn stored_bytes(&self, path: &str) -> Option<u64> {
        std::fs::metadata(path).ok().map(|meta| meta.len())
    }
}

/// F4c M5: resolve (and CREATE) the probe scratch root for one request, with
/// COMPONENT-level symlink containment.
///
/// A lexical join is not enough: `root/sessions` could be a symlink (with a
/// fresh, otherwise valid sid) or the `scratch` leaf could be a symlink, and
/// FsScratch's `create_dir_all` + write would land OUTSIDE the declared root.
/// The declared root is canonicalized first (its own `..`/symlinks resolved),
/// then every path component from there to the scratch leaf is inspected with
/// `symlink_metadata`: an existing component must be a REAL directory (never a
/// symlink), a missing one is created and re-checked, and the final
/// canonicalized leaf must still be under the canonical root. The directory is
/// created HERE, before any FsScratch write, so the writer only ever sees the
/// validated real path.
///
/// Scope note (F4c P4-1): this validates the PATH COMPONENTS only. Symlink
/// ENTRIES planted inside the validated scratch directory are contained by
/// `FsScratch::offload` itself (see its doc: file_type() scan, symlink_metadata
/// target refusal, O_EXCL create_new); neither layer alone is sufficient.
fn probe_scratch_dir(root: &std::path::Path, session: &str) -> io::Result<PathBuf> {
    kepik_core::memory::pager::validate_probe_session(session)?;
    let canon_root = std::fs::canonicalize(root)?;
    let mut current = canon_root.clone();
    for component in ["sessions", session, "scratch"] {
        let candidate = current.join(component);
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) => {
                // A symlink component (even one pointing INSIDE the root) is
                // rejected: the containment check must not depend on the
                // link's target, and the writer must never follow one.
                if meta.file_type().is_symlink() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "scratch path components must not be symlinks",
                    ));
                }
                if !meta.is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "scratch path component is not a directory",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // Every EXISTING ancestor above is a real directory under the
                // canonical root, so creating the remaining chain cannot follow
                // a symlink. Re-check the created component (defense in depth).
                std::fs::create_dir_all(&candidate)?;
                let meta = std::fs::symlink_metadata(&candidate)?;
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "scratch path component is not a real directory",
                    ));
                }
            }
            Err(error) => return Err(error),
        }
        current = candidate;
    }
    let canon_scratch = std::fs::canonicalize(&current)?;
    if !canon_scratch.starts_with(&canon_root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "scratch parent must stay inside the declared root",
        ));
    }
    Ok(canon_scratch)
}

/// F4c probe only: rewrite every string in a JSON value with the disposable
/// root/sid placeholders so the output is comparable to checked-in fixtures.
fn normalize_value(value: &mut Value, root: &str, session: &str) {
    match value {
        Value::String(text) => {
            *text = text.replace(root, "<HOME>").replace(session, "<SID>");
        }
        Value::Array(items) => {
            for item in items {
                normalize_value(item, root, session);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                normalize_value(item, root, session);
            }
        }
        _ => {}
    }
}

/// Probe-only JSON events -> native events (dense `seq` by position). The
/// journal payload keeps every field except `n`/`kind`/`ts`; `ts` is not read
/// by the pure projections.
fn native_events(events: &[Value]) -> Vec<kepik_core::NativeEvent> {
    events
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let obj = row.as_object().cloned().unwrap_or_default();
            let seq = index as u64;
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let mut payload = serde_json::Map::new();
            for (key, value) in &obj {
                if key != "n" && key != "kind" && key != "ts" {
                    payload.insert(key.clone(), value.clone());
                }
            }
            kepik_core::NativeEvent {
                schema: "kepik.rust.session/1".into(),
                seq,
                event_id: format!("probe-{seq}"),
                ts: 0.0,
                kind,
                payload,
                legacy: None,
                extra: serde_json::Map::new(),
            }
        })
        .collect()
}

/// S3 probe-only phase 2: resolve the injected `slate_preview` runtime view
/// from the request JSON. T9: the probe boundary DELEGATES to the ONE shared
/// `slate_legacy::runtime_view_from_object` parser (present-null turn-budget
/// counters fail closed instead of silently becoming 0; the degradation
/// banner uses the E9 Python `str()`-per-rung coercion) instead of keeping a
/// third divergent copy. The boundary (not the pure layer) owns env/clock
/// resolution, so the probe takes the values directly:
/// `runtime: {turn_budget?, context_degraded?, deepthink:{enabled,
/// max_seconds, slate_chars}}` and `now`. Defaults match the oracle.
fn slate_runtime_from_request(
    request: &Value,
) -> Result<kepik_core::memory::slate_legacy::SlateRuntimeView, String> {
    match request.get("runtime").and_then(Value::as_object) {
        Some(runtime) => kepik_core::memory::slate_legacy::runtime_view_from_object(runtime),
        None => Ok(kepik_core::memory::slate_legacy::SlateRuntimeView::default()),
    }
}

/// Parse the shared `mission` input object (the `context_assemble` extension
/// takes the same shape minus `view`; the `mission_packet` op takes it per
/// step). `index: null` = no structural index (R12a shape); `kern_md: null` =
/// no KERN.md (read failed); `env_facts: null` = the env store read failed
/// (injected empty facts + the request-level error telemetry).
fn mission_sources_from_request<'a>(
    step: &Value,
    kern_md: &'a mut Option<String>,
    env_facts: &'a mut Vec<MissionEnvFact>,
    snapshot: &'a mut Option<MissionSnapshot>,
    env: &'a mut MissionEnvOptions,
) -> io::Result<MissionSources<'a>> {
    *kern_md = step
        .get("kern_md")
        .and_then(Value::as_str)
        .map(str::to_string);
    *env_facts = match step.get("env_facts").and_then(Value::as_array) {
        Some(rows) => rows
            .iter()
            .map(|row| MissionEnvFact {
                text: row
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                created: row.get("created").and_then(Value::as_f64).unwrap_or(0.0),
            })
            .collect(),
        None => Vec::new(),
    };
    *snapshot = step
        .get("index")
        .and_then(Value::as_object)
        .map(rust_snapshot_from_json)
        .transpose()?;
    *env = MissionEnvOptions {
        now: step.get("env_now").and_then(Value::as_f64).unwrap_or(0.0),
        power_law: step
            .get("env_power_law")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        decay_beta: step
            .get("env_decay_beta")
            .and_then(Value::as_f64)
            .unwrap_or(0.5),
    };
    Ok(MissionSources {
        repo_ctx_present: step
            .get("repo_ctx_present")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        kern_md: kern_md.as_deref(),
        env_facts: env_facts.as_slice(),
        index: snapshot
            .as_ref()
            .map(|snapshot| snapshot as &dyn kepik_core::memory::mission_packet::MissionIndex),
        env: *env,
    })
}

/// The request-level env store failure telemetry: `env_facts: null` names the
/// Python `MemoryTree` read failure the injected seam cannot observe (the
/// boundary owns the read — DI-MP-2/DI-MP-9); the injected empty facts still
/// reproduce the fail-open bytes.
fn env_error_from_request(step: &Value) -> Option<String> {
    match step.get("env_facts") {
        Some(value) if value.is_null() => {
            Some("env notes store read failed (fail-open; injected empty facts)".to_string())
        }
        _ => None,
    }
}

fn rust_snapshot_from_json(index: &serde_json::Map<String, Value>) -> io::Result<MissionSnapshot> {
    let strings = |key: &str| -> Vec<String> {
        index
            .get(key)
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let answers = |key: &str| -> io::Result<std::collections::BTreeMap<String, String>> {
        match index.get(key) {
            None | Some(Value::Null) => Ok(std::collections::BTreeMap::new()),
            Some(Value::Object(map)) => map
                .iter()
                .map(|(name, value)| {
                    Ok((
                        name.clone(),
                        value
                            .as_str()
                            .ok_or_else(|| {
                                io::Error::new(
                                    io::ErrorKind::InvalidInput,
                                    format!("mission index {key}.{name} must be text"),
                                )
                            })?
                            .to_string(),
                    ))
                })
                .collect(),
            Some(_) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("mission index {key} must be an object"),
            )),
        }
    };
    Ok(MissionSnapshot {
        module_paths: strings("module_paths"),
        existing_paths: strings("existing_paths").into_iter().collect(),
        find: answers("find")?,
        outline: answers("outline")?,
    })
}

/// The pure half of the `mission_packet` op (extracted so the T29 unit test
/// drives the SAME code as the JSON handler).
fn mission_packet_op(events: &[Value], sid: &str, steps: Option<&Value>) -> io::Result<Value> {
    use kepik_core::memory::mission_packet::{mission_insert_pos, MissionSlot};
    let steps = steps
        .and_then(Value::as_array)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "mission steps required"))?;
    let mut slot = MissionSlot::default();
    let mut out_steps = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let available = step
            .get("available")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("mission step {index}: available required"),
                )
            })?;
        let mut kern_md: Option<String> = None;
        let mut env_facts: Vec<MissionEnvFact> = Vec::new();
        let mut snapshot: Option<MissionSnapshot> = None;
        let mut env = MissionEnvOptions::default();
        let sources = mission_sources_from_request(
            step,
            &mut kern_md,
            &mut env_facts,
            &mut snapshot,
            &mut env,
        )?;
        let request_env_error = env_error_from_request(step);
        let (render, memo_hit) = slot.render(events, sid, Some(&sources), available);
        // Optional insertion probe (the `view` shape of the fixture's I1
        // matrix and every render case's `view_in`).
        let mut inserted_at: Option<usize> = None;
        let mut view_out: Option<Value> = None;
        if let Some(view) = step.get("view").and_then(Value::as_array) {
            let mut messages: Vec<kepik_core::memory::pager::PagerMessage> = view
                .iter()
                .map(|message| kepik_core::memory::pager::PagerMessage {
                    role: message
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    text: message
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    ..kepik_core::memory::pager::PagerMessage::default()
                })
                .collect();
            if !render.text.is_empty() {
                if let Some(pos) = mission_insert_pos(&messages, &render.latest_user_text) {
                    messages.insert(
                        pos,
                        kepik_core::memory::pager::PagerMessage {
                            role: "user".to_string(),
                            text: render.text.clone(),
                            ..kepik_core::memory::pager::PagerMessage::default()
                        },
                    );
                    inserted_at = Some(pos);
                }
            }
            view_out = Some(Value::Array(
                messages
                    .iter()
                    .map(|message| json!({"role": message.role, "text": message.text}))
                    .collect(),
            ));
        }
        let env_error = render.env_error.clone().or(request_env_error);
        out_steps.push(json!({
            "block": if render.text.is_empty() { Value::Null } else { Value::String(render.text.clone()) },
            "chars": render.chars,
            "utf8_bytes": render.utf8_bytes,
            "inner_chars": render.inner_chars,
            "truncated": render.truncated,
            "sections": render.sections,
            "source_n": render.source_n.map(|n| json!(n)).unwrap_or(Value::Null),
            "extraction_kind": render.extraction_kind,
            "extraction_text_chars": render.extraction_text_chars,
            "memo_hit": memo_hit,
            "index_errors": render.index_errors,
            "env_error": env_error.map(Value::String).unwrap_or(Value::Null),
            "strict_note": render.strict_note.map(Value::String).unwrap_or(Value::Null),
            "inserted_at": inserted_at.map(|pos| json!(pos)).unwrap_or(Value::Null),
            "view_out": view_out.unwrap_or(Value::Null),
        }));
    }
    let memo_keys: Vec<Value> = slot
        .keys()
        .iter()
        .map(|key| json!(["mission_packet", key.src_n, key.repo_ctx_present]))
        .collect();
    let lru_len = memo_keys.len();
    Ok(json!({
        "steps": out_steps,
        "memo_keys": memo_keys,
        "lru_len": lru_len,
    }))
}

fn main() {
    let result = run();
    let output = match result {
        Ok(value) => json!({"schema":"kepik.compat.journal/1","ok":true,"value":value}),
        Err(error) => {
            json!({"schema":"kepik.compat.journal/1","ok":false,"error":format!("{:?}",error.kind()),"message":error.to_string()})
        }
    };
    println!("{output}");
}

fn run() -> io::Result<Value> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let request: Value = serde_json::from_str(&input).map_err(io::Error::other)?;
    let root = PathBuf::from(required(&request, "root")?);
    if !root.is_absolute() || !root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "explicit existing absolute root required",
        ));
    }
    let session = required(&request, "session")?;
    // F4c M5: the session is a PATH SEGMENT for the scratch root. Reject a
    // traversal/relative/odd session with the journal's OWN rules before any
    // op touches the filesystem (storage/journal.rs::validate_session_id
    // semantics mirrored in pager::validate_probe_session).
    kepik_core::memory::pager::validate_probe_session(session)?;
    let operation = required(&request, "op")?;
    if operation == "serve" {
        // F.3 tool-SERVING redaction parity probe: apply the oracle serving
        // policy (tools::redact::redact_tool_text, env knob read at call time)
        // and return the served text + meta addition. Pure computation; no
        // journal, no effects. The corpus compares this to syscalls.redact_tool_text.
        let text = required(&request, "text")?;
        let (served, meta) = kepik_core::tools::redact::redact_tool_text(text);
        return Ok(json!({"text": served, "meta": Value::Object(meta)}));
    }
    if operation == "project_memory_stage" {
        let source = std::fs::canonicalize(required(&request, "database")?)?;
        let destination = PathBuf::from(required(&request, "destination")?);
        let parent = std::fs::canonicalize(destination.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "staging parent required")
        })?)?;
        let root = std::fs::canonicalize(&root)?;
        if !source.starts_with(&root) || !parent.starts_with(&root) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "memory stage must stay inside declared corpus root",
            ));
        }
        let staged =
            kepik_core::memory::project_writer::StagedProjectMemory::stage(&source, &destination)?;
        return Ok(json!({"database":staged.database_path(),"activation_performed":false}));
    }
    if operation == "project_memory_remember" {
        let stage = std::fs::canonicalize(required(&request, "stage")?)?;
        if !stage.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "memory stage must stay inside declared corpus root",
            ));
        }
        let note: kepik_core::memory::project_writer::RememberNote = serde_json::from_value(
            request
                .get("note")
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "note required"))?,
        )
        .map_err(io::Error::other)?;
        let now = request.get("now").and_then(Value::as_f64).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "explicit clock required")
        })?;
        return serde_json::to_value(
            kepik_core::memory::project_writer::StagedProjectMemory::open(&stage)?
                .remember(&note, now)?,
        )
        .map_err(io::Error::other);
    }
    if operation == "project_memory_pin" {
        let stage = std::fs::canonicalize(required(&request, "stage")?)?;
        if !stage.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "memory stage must stay inside declared corpus root",
            ));
        }
        let pinned = request
            .get("pinned")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "pinned boolean required")
            })?;
        let cap = request.get("cap").and_then(Value::as_u64).unwrap_or(8) as usize;
        return serde_json::to_value(
            kepik_core::memory::project_writer::StagedProjectMemory::open(&stage)?.set_pinned(
                required(&request, "note_id")?,
                pinned,
                cap,
            )?,
        )
        .map_err(io::Error::other);
    }
    if operation == "project_memory_forget" {
        let stage = std::fs::canonicalize(required(&request, "stage")?)?;
        if !stage.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "memory stage must stay inside declared corpus root",
            ));
        }
        let dry_run = request
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return serde_json::to_value(
            kepik_core::memory::project_writer::StagedProjectMemory::open(&stage)?
                .forget_notes(required(&request, "pattern")?, dry_run)?,
        )
        .map_err(io::Error::other);
    }
    if operation == "native_retention_inspect" {
        let home = std::fs::canonicalize(required(&request, "home")?)?;
        if !home.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "retention root must stay inside corpus root",
            ));
        }
        let seconds = request
            .get("min_age_s")
            .and_then(Value::as_u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "min_age_s required"))?;
        let keep = request
            .get("keep")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .map(|value| {
                        value.as_str().map(str::to_owned).ok_or_else(|| {
                            io::Error::new(io::ErrorKind::InvalidInput, "keep IDs must be text")
                        })
                    })
                    .collect::<io::Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        return serde_json::to_value(kepik_core::inspect_native_retention(
            &home,
            std::time::SystemTime::now(),
            std::time::Duration::from_secs(seconds),
            std::time::Duration::from_secs(seconds),
            &keep,
        )?)
        .map_err(io::Error::other);
    }
    if operation == "workstate_rollback" {
        let snapshot = request
            .get("snapshot")
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "snapshot required"))?;
        let cut = request
            .get("cut")
            .and_then(Value::as_u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "cut required"))?;
        return serde_json::to_value(kepik_core::memory::workstate_rollback::rollback_from_event(
            snapshot, cut,
        )?)
        .map_err(io::Error::other);
    }
    if operation == "recall_rank" {
        let docs = request
            .get("docs")
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "docs required"))?;
        let docs: Vec<kepik_core::memory::recall::RecallDoc> =
            serde_json::from_value(docs).map_err(io::Error::other)?;
        let mut index = kepik_core::memory::recall::Bm25Index::default();
        index.build(docs);
        let mut options = kepik_core::memory::recall::RecallOptions {
            now: request.get("now").and_then(Value::as_f64).unwrap_or(0.0),
            ..Default::default()
        };
        options.half_life_s = request.get("half_life_s").and_then(Value::as_f64);
        options.recency_weight = request
            .get("recency_weight")
            .and_then(Value::as_f64)
            .unwrap_or(options.recency_weight);
        options.pin_boost = request
            .get("pin_boost")
            .and_then(Value::as_f64)
            .unwrap_or(options.pin_boost);
        options.importance_weight = request
            .get("importance_weight")
            .and_then(Value::as_f64)
            .unwrap_or(options.importance_weight);
        options.access_weight = request
            .get("access_weight")
            .and_then(Value::as_f64)
            .unwrap_or(options.access_weight);
        options.access_cap = request
            .get("access_cap")
            .and_then(Value::as_i64)
            .map(|value| value as i32)
            .unwrap_or(options.access_cap);
        options.power_law = request
            .get("power_law")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        options.decay_beta = request
            .get("decay_beta")
            .and_then(Value::as_f64)
            .unwrap_or(0.5);
        if let Some(map) = request.get("decay_map").and_then(Value::as_object) {
            options.decay_map = map
                .iter()
                .map(|(key, value)| (key.clone(), value.as_f64()))
                .collect();
        }
        let query = required(&request, "query")?;
        let token_query = request
            .get("token_query")
            .and_then(Value::as_str)
            .unwrap_or(query);
        return Ok(
            json!({"tokens":kepik_core::memory::recall::tokenize(token_query),"hits":index.search(query,options)}),
        );
    }
    if operation == "recall_filter" {
        let candidates: Vec<(kepik_core::memory::recall::RecallDoc, f64)> =
            serde_json::from_value(request.get("candidates").cloned().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "candidates required")
            })?)
            .map_err(io::Error::other)?;
        let context = required(&request, "context")?;
        let max_items = request
            .get("max_items")
            .and_then(Value::as_u64)
            .unwrap_or(6) as usize;
        let max_source = request
            .get("max_per_source")
            .and_then(Value::as_u64)
            .unwrap_or(2) as usize;
        let budget = request
            .get("token_budget")
            .and_then(Value::as_u64)
            .unwrap_or(800) as usize;
        return serde_json::to_value(
            kepik_core::memory::recall::filter_against_context_with_threshold(
                &candidates,
                context,
                max_items,
                max_source,
                budget,
                request
                    .get("threshold")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.6),
            ),
        )
        .map_err(io::Error::other);
    }
    if operation == "recall_render" {
        let items: Vec<kepik_core::memory::recall::RecallResult> = serde_json::from_value(
            request
                .get("items")
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "items required"))?,
        )
        .map_err(io::Error::other)?;
        let header = request
            .get("header")
            .and_then(Value::as_str)
            .unwrap_or(kepik_core::memory::recall::DEFAULT_RECALL_HEADER);
        let now = request
            .get("now")
            .and_then(Value::as_f64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "render clock required"))?;
        return Ok(Value::String(kepik_core::memory::recall::render_block(
            &items, header, now,
        )?));
    }
    if operation == "project_memory_pins_project" {
        let rows: Vec<serde_json::Map<String, Value>> = serde_json::from_value(
            request
                .get("rows")
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "rows required"))?,
        )
        .map_err(io::Error::other)?;
        let view: Vec<kepik_core::memory::project_reader::ContextMessage> = serde_json::from_value(
            request
                .get("view")
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "view required"))?,
        )
        .map_err(io::Error::other)?;
        return serde_json::to_value(kepik_core::memory::project_reader::project_pinned_facts(
            &view,
            &rows,
            request.get("cap").and_then(Value::as_i64).unwrap_or(2000),
        ))
        .map_err(io::Error::other);
    }
    if operation == "context_estimate" {
        let ratio = request.get("bytes_per_token").and_then(Value::as_f64);
        return serde_json::to_value(kepik_core::context_budget::estimate_context(
            request.get("messages").unwrap_or(&Value::Array(Vec::new())),
            request.get("system").and_then(Value::as_str).unwrap_or(""),
            request.get("tools").unwrap_or(&Value::Array(Vec::new())),
            request
                .get("image_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(8192),
            ratio,
        )?)
        .map_err(io::Error::other);
    }
    if operation == "context_budgets" {
        let window = request
            .get("window")
            .and_then(Value::as_u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "window required"))?;
        let max_output = request
            .get("max_output")
            .and_then(Value::as_u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "max_output required"))?;
        let (_, available) = kepik_core::context_budget::input_allowance(window, max_output)?;
        let ratio = request
            .get("chars_per_token")
            .and_then(Value::as_f64)
            .unwrap_or(3.0);
        return Ok(
            json!({"window":window,"available":available,"recall":kepik_core::context_budget::recall_budget(available as i64),"anchor":kepik_core::context_budget::anchor_budget(available as i64,ratio)?,"state":kepik_core::context_budget::state_budget(available as i64,ratio)?}),
        );
    }
    if operation == "context_effective" {
        let available = request
            .get("available")
            .and_then(Value::as_u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "available required"))?;
        let factor = kepik_core::context_budget::effective_context_factor(
            request.get("model").and_then(Value::as_str).unwrap_or(""),
            request.get("override_factor").and_then(Value::as_f64),
        );
        let thresholds = kepik_core::context_budget::fold_thresholds(
            available,
            factor,
            request
                .get("micro_fraction")
                .and_then(Value::as_f64)
                .unwrap_or(0.8),
        )?;
        return Ok(json!({"factor":factor,"thresholds":thresholds}));
    }
    if operation == "context_governor" {
        // F4a CAP-12 Phase A: window-scaled tool-retention governor (D4). Pure
        // arithmetic; staged probe-only, no engine/journal/effects. Follows the
        // context_budgets dispatch shape.
        let window = request
            .get("window")
            .and_then(Value::as_u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "window required"))?;
        let max_output = request
            .get("max_output")
            .and_then(Value::as_u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "max_output required"))?;
        let budget = kepik_core::context_budget::ToolRetentionBudget::derive(
            window,
            max_output,
            request.get("model").and_then(Value::as_str).unwrap_or(""),
            request.get("chars_per_token").and_then(Value::as_f64),
            request
                .get("static_floor_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            request
                .get("explicit_override_chars")
                .and_then(Value::as_u64),
        )?;
        return serde_json::to_value(budget).map_err(io::Error::other);
    }
    if operation == "tool_retention" {
        // F4a CAP-12 Phase A parity floor: the pure retention walk + verified-spill
        // eviction predicate. Staged probe-only; selects byte ranges, writes nothing.
        let parse_sizes = |values: &[Value]| -> io::Result<Vec<u64>> {
            values
                .iter()
                .map(|v| {
                    v.as_u64().ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "sizes must be nonnegative integers",
                        )
                    })
                })
                .collect()
        };
        let sizes: Vec<u64> = if let Some(values) =
            request.get("sizes_newest_first").and_then(Value::as_array)
        {
            parse_sizes(values)?
        } else if let Some(values) = request.get("sizes_oldest_first").and_then(Value::as_array) {
            let mut sizes = parse_sizes(values)?;
            sizes.reverse();
            sizes
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sizes_newest_first or sizes_oldest_first required",
            ));
        };
        let budget_chars = request
            .get("budget_chars")
            .and_then(Value::as_u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "budget_chars required"))?;
        let plan =
            kepik_core::memory::tool_retention::select_inline_tool_results(&sizes, budget_chars);
        let mut report = serde_json::to_value(&plan).map_err(io::Error::other)?;
        if let Some(cases) = request.get("eviction_cases").and_then(Value::as_array) {
            let mut decisions = Vec::new();
            for case in cases {
                let stored = case.get("spill_stored_bytes").and_then(Value::as_u64);
                let utf8 = case
                    .get("text_utf8_bytes")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let verified = kepik_core::memory::tool_retention::spill_holds(stored, utf8);
                let may_evict = kepik_core::memory::tool_retention::may_evict_to_spill(
                    case.get("kept_inline")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    case.get("body_chars").and_then(Value::as_u64).unwrap_or(0),
                    verified,
                );
                decisions.push(json!({"spill_verified":verified,"may_evict":may_evict}));
            }
            report["eviction_decisions"] = Value::Array(decisions);
        }
        return Ok(report);
    }
    if operation == "fold_promote" {
        // S5 dry-run probe: pure fold candidate derivation + the caller-supplied
        // writer driver with a counting stub. Prints candidates and a plan;
        // NEVER writes (no SQLite, no journal mutation, no scratch).
        let decisions: Vec<String> =
            if let Some(values) = request.get("decisions").and_then(Value::as_array) {
                values
                    .iter()
                    .map(|value| {
                        value.as_str().map(str::to_owned).ok_or_else(|| {
                            io::Error::new(io::ErrorKind::InvalidInput, "decisions must be text")
                        })
                    })
                    .collect::<io::Result<Vec<_>>>()?
            } else {
                Vec::new()
            };
        let sid = request.get("sid").and_then(Value::as_str).unwrap_or("");
        let start = request.get("start").and_then(Value::as_u64).unwrap_or(0);
        let end = request.get("end").and_then(Value::as_u64).unwrap_or(0);
        let limit = request
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(kepik_core::memory::fold_promotion::MAX_FOLD_PROMOTIONS as u64)
            as usize;
        let candidates =
            kepik_core::memory::fold_promotion::fold_candidates(&decisions, sid, start, end);
        let report =
            kepik_core::memory::promotion::apply_fold_promotions(&candidates, limit, |_| {
                kepik_core::memory::promotion::PromotionOutcome::Written
            });
        let candidate_values: Vec<Value> = candidates
            .iter()
            .map(|candidate| {
                json!({"text": candidate.text, "topic": candidate.topic, "key": candidate.key,
                       "source": candidate.source, "kind": candidate.kind})
            })
            .collect();
        return Ok(json!({
            "candidates": candidate_values,
            "report": {
                "counted": report.counted, "written": report.written,
                "duplicates": report.duplicates, "refused": report.refused,
                "errors": report.errors, "attempted": report.attempted,
            },
            "writes_performed": 0,
            "activation_performed": false,
            "dry_run": true,
            "note": "dry-run only: the staged write seam is F6-owned"
        }));
    }
    if operation == "r2_consolidate" {
        // S6 dry-run probe: the PURE R2 candidate derivation over the
        // canonical events (verified commands, receipt facts, procedural
        // recipes) + the shared driver's R2 count policy (a remember-once
        // skip is NOT counted). The staged write is F6-owned: nothing is
        // written, no SQLite is opened, no journal byte changes.
        //
        // The caller may still hand in its own candidates (the S5 seam); they
        // are then reported instead of the derived ones.
        #[derive(Debug, Clone)]
        struct Candidate {
            text: String,
            topic: String,
            key: String,
            source: String,
            kind: String,
        }
        let supplied: Vec<Candidate> =
            if let Some(values) = request.get("candidates").and_then(Value::as_array) {
                values
                    .iter()
                    .map(|value| {
                        Ok(Candidate {
                            text: required(value, "text")?.to_owned(),
                            topic: value
                                .get("topic")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            key: value
                                .get("key")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            source: required(value, "source")?.to_owned(),
                            kind: value
                                .get("kind")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                        })
                    })
                    .collect::<io::Result<Vec<_>>>()?
            } else {
                Vec::new()
            };
        let events: Vec<Value> =
            if let Some(values) = request.get("events").and_then(Value::as_array) {
                values.clone()
            } else if supplied.is_empty() {
                let journal = Journal::open_existing(&root, session)?;
                journal
                    .read_all()?
                    .iter()
                    .map(|event| event.to_value())
                    .collect()
            } else {
                Vec::new()
            };
        let max_promotions = request
            .get("max_promotions")
            .and_then(Value::as_u64)
            .unwrap_or(kepik_core::memory::consolidation::MAX_PROMOTIONS as u64)
            as usize;
        let max_recipes = request
            .get("max_recipes")
            .and_then(Value::as_u64)
            .unwrap_or(kepik_core::memory::consolidation::MAX_RECIPES as u64)
            as usize;
        let limit = request
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(max_promotions as u64) as usize;
        let derived =
            kepik_core::memory::consolidation::promotion_candidates(&events, max_promotions);
        let recipes = kepik_core::memory::consolidation::recipe_candidates(&events, max_recipes);
        let (candidate_values, report) = if supplied.is_empty() {
            let report = kepik_core::memory::consolidation::apply_r2_promotions(
                &derived,
                limit,
                &std::collections::HashSet::new(),
                |_| kepik_core::memory::promotion::PromotionOutcome::Written,
            );
            let values = derived
                .iter()
                .map(|candidate| {
                    json!({"text": candidate.text, "topic": candidate.topic, "key": candidate.key,
                           "source": candidate.source, "kind": candidate.kind})
                })
                .collect::<Vec<Value>>();
            (values, report)
        } else {
            let report = kepik_core::memory::promotion::apply_consolidation_promotions(
                &supplied,
                limit,
                |_| kepik_core::memory::promotion::PromotionOutcome::Written,
            );
            let values = supplied
                .iter()
                .map(|candidate| {
                    json!({"text": candidate.text, "topic": candidate.topic, "key": candidate.key,
                           "source": candidate.source, "kind": candidate.kind})
                })
                .collect::<Vec<Value>>();
            (values, report)
        };
        let recipe_values: Vec<Value> = recipes
            .iter()
            .map(|candidate| {
                json!({"text": candidate.text, "topic": candidate.topic, "key": candidate.key,
                       "source": candidate.source, "kind": candidate.kind})
            })
            .collect();
        // The boundary ladder is INJECTED here (env/settings, the throttle
        // state file and the memory root are the caller's business): the
        // probe only echoes the skip reason it would produce.
        let last_n = events
            .iter()
            .filter_map(|event| event.get("n").and_then(Value::as_u64))
            .max()
            .unwrap_or(0);
        let enabled = request
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let force = request
            .get("force")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let state_event_n = request
            .get("state_event_n")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let min_new = request
            .get("min_new")
            .and_then(Value::as_u64)
            .unwrap_or(kepik_core::memory::consolidation::DEFAULT_MIN_NEW as u64)
            as usize;
        let boundary = kepik_core::memory::consolidation::ConsolidationInputs {
            enabled,
            force,
            has_events: !events.is_empty(),
            has_root: request
                .get("has_root")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            last_n,
            state_event_n,
            min_new: min_new.max(1),
        };
        let skipped = kepik_core::memory::consolidation::boundary_skip(&boundary);
        return Ok(json!({
            "candidates": candidate_values,
            "recipes": recipe_values,
            "report": {
                "counted": report.counted, "written": report.written,
                "duplicates": report.duplicates, "refused": report.refused,
                "errors": report.errors, "attempted": report.attempted,
            },
            "boundary": {
                "skipped": skipped.unwrap_or(""),
                "enabled": enabled, "force": force, "min_new": min_new,
                "state_event_n": state_event_n, "last_n": last_n,
            },
            "writes_performed": 0,
            "activation_performed": false,
            "dry_run": true,
            "note": "dry-run only: the R2 candidates are derived in memory; the staged write is F6-owned"
        }));
    }
    if operation == "pager_materialize" {
        // F4b pure pager materialize port (history projection). Staged probe-only:
        // render-only over canonical events + the journal's content-addressed
        // scratch offload (I7/C13 — the journal bytes are never mutated). No
        // engine wiring, no effects, no provider call. Anchor/slate are rendered
        // from the events via the F3 TaskProjection (budgets 600/1200 floors).
        let scratch_dir = probe_scratch_dir(&root, session)?;
        let events: Vec<Value> =
            if let Some(values) = request.get("events").and_then(Value::as_array) {
                values.clone()
            } else {
                let journal = Journal::open_existing(&root, session)?;
                journal
                    .read_all()?
                    .iter()
                    .map(|event| event.to_value())
                    .collect()
            };
        let tool_budget = kepik_core::memory::pager::python_tool_budget(request.get("tool_budget"));
        // Render the F3 anchor + slate from the events (Python _state_budgets
        // fallback outside a turn: anchor 600 / state 1200).
        let native: Vec<kepik_core::NativeEvent> = events
            .iter()
            .map(|row| {
                let obj = row.as_object().cloned().unwrap_or_default();
                let seq = obj.get("n").and_then(Value::as_u64).unwrap_or(0);
                let kind = obj
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let mut payload = serde_json::Map::new();
                for (key, value) in &obj {
                    if key != "n" && key != "kind" && key != "ts" {
                        payload.insert(key.clone(), value.clone());
                    }
                }
                kepik_core::NativeEvent {
                    schema: "kepik.rust.session/1".into(),
                    seq,
                    event_id: format!("probe-{seq}"),
                    ts: 0.0,
                    kind,
                    payload,
                    legacy: None,
                    extra: serde_json::Map::new(),
                }
            })
            .collect();
        let projection = kepik_core::memory::workstate_projection::TaskProjection::reduce(&native)?;
        let anchor_body = projection.render_anchor_body(600, "", &[]);
        let (anchor, _version) =
            kepik_core::memory::context_engine::render_anchor(&anchor_body, 600);
        // The ranking/slate query is the SAME stable anchor objective the F3
        // fold keys (last non-empty objective event, else the FIRST meaningful
        // user text — workstate.py:426-440), so the rendered anchor and the
        // episode ranking query always agree.
        let objective = kepik_core::memory::pager::anchor_objective(&events);
        let state_body = projection.render_state(
            1200,
            &objective,
            &kepik_core::memory::workstate_render::RenderInputs::default(),
        );
        let slate = format!("<work-state>\n{state_body}\n</work-state>");
        let scratch = FsScratch {
            dir: scratch_dir.clone(),
        };
        let inputs = kepik_core::memory::pager::MaterializeInputs {
            anchor: Some(&anchor),
            slate: Some(&slate),
            protected_call_ids: std::collections::HashSet::new(),
        };
        let view = kepik_core::memory::pager::materialize(&events, &scratch, tool_budget, &inputs);
        // Normalize disposable-home paths/sids out of the rendered bytes so the
        // probe output is comparable to the checked-in fixtures (exact-string
        // replacement; the sid never appears inside a hex digest).
        let root_str = root.to_string_lossy().into_owned();
        let normalize = |text: &str| text.replace(&root_str, "<HOME>").replace(session, "<SID>");
        let view_json: Vec<Value> = view
            .iter()
            .map(|m| {
                let mut value = serde_json::to_value(m).map_err(io::Error::other)?;
                if let Some(text) = value.get("text").and_then(Value::as_str) {
                    let normalized = normalize(text);
                    value["text"] = Value::String(normalized);
                }
                Ok::<_, io::Error>(value)
            })
            .collect::<io::Result<Vec<_>>>()?;
        // Pointer resolution: every cleared / full-output scratch pointer must
        // resolve on disk (C13). Count them and verify existence.
        let pointer_rx =
            regex::Regex::new(r"scratch/t\d+-[0-9a-f]{24}\.txt").map_err(io::Error::other)?;
        let mut pointer_count = 0_usize;
        let mut all_resolve = true;
        for m in &view {
            if m.role != "tool" {
                continue;
            }
            for cap in pointer_rx.captures_iter(&m.text) {
                pointer_count += 1;
                let rel = cap.get(0).unwrap().as_str();
                let path = root.join("sessions").join(session).join(rel);
                if !path.is_file() {
                    all_resolve = false;
                }
            }
        }
        let tool_message_count = view.iter().filter(|m| m.role == "tool").count();
        return Ok(json!({
            "view": view_json,
            "tool_message_count": tool_message_count,
            "pointer_count": pointer_count,
            "pointers_resolve": all_resolve,
            "anchor_is_first": view.first().map(|m| m.text.starts_with("<work-anchor")).unwrap_or(false),
            "last_message_is_work_state": view.last().map(|m| m.text.starts_with("<work-state")).unwrap_or(false),
        }));
    }
    if operation == "slate_preview" {
        // S2/S3 probe-only oracle diff for the legacy `_slate` composition:
        // pure render over the event slice (no journal write, no engine
        // wiring, no env/clock). `state_chars` defaults to the oracle fallback
        // state budget (1200) the fixtures were captured with. Phase 2 (S3)
        // accepts the injected `runtime` view and the explicit `now` clock
        // (the boundary resolves env/clock; the pure layer never reads them).
        let events: Vec<Value> =
            if let Some(values) = request.get("events").and_then(Value::as_array) {
                values.clone()
            } else {
                let journal = Journal::open_existing(&root, session)?;
                journal
                    .read_all()?
                    .iter()
                    .map(|event| event.to_value())
                    .collect()
            };
        let state_chars = request
            .get("state_chars")
            .and_then(Value::as_u64)
            .unwrap_or(1200) as usize;
        let projection = kepik_core::memory::workstate_projection::TaskProjection::reduce(
            &native_events(&events),
        )?;
        let query = match request.get("query").and_then(Value::as_str) {
            Some(query) => query.to_owned(),
            None => kepik_core::memory::context_assembly::state_query(&events),
        };
        let slate = slate_runtime_from_request(&request).map_err(io::Error::other)?;
        let now = request.get("now").and_then(Value::as_f64).unwrap_or(0.0);
        // S4: the injected recent-events window (KEPIK_WS_RECENT_EVENTS resolved
        // at the boundary; default 1500). `since` is derived from the SAME
        // projection below, never from a clock.
        let mut render_inputs = kepik_core::memory::workstate_render::RenderInputs::default();
        if let Some(cap) = request.get("recent_events_cap").and_then(Value::as_u64) {
            render_inputs.recent_events_cap = cap;
        }
        let mut value = if let Some(typed) = request.get("typed").and_then(Value::as_str) {
            // S2/S3/S4 fixture cases whose typed body was a `FakeWork`
            // injection: the recorded body is an INPUT to the composition seam
            // (the real fold is asserted separately for the real-fold cases).
            use kepik_core::memory::slate_legacy;
            let scan = slate_legacy::scan_slate_inputs(&events);
            let plan_lines = slate_legacy::slate_plan_lines(&scan);
            let runtime_lines = slate_legacy::slate_runtime_lines(&slate);
            let deepthink_lines = slate_legacy::slate_deepthink_lines(&events, &slate, now);
            let caps = slate_legacy::SubagentCaps::default();
            let subagents = slate_legacy::scan_subagents(&events, Some(&slate.subagent_runtime));
            let since = slate_legacy::relevance_since(&projection, render_inputs.recent_events_cap);
            let subagent_lines = slate_legacy::slate_subagents(&subagents, since, caps)
                .0
                .unwrap_or_default();
            let mut fixed = runtime_lines.clone();
            fixed.extend(deepthink_lines.iter().cloned());
            fixed.extend(subagent_lines.iter().cloned());
            let segments = slate_legacy::compose_keystone_lines(typed, &plan_lines, &fixed);
            let block = slate_legacy::keystone_block(&segments);
            let fallback = typed.is_empty()
                && segments
                    .iter()
                    .any(|line| line == slate_legacy::SLATE_EMPTY_PLAN_LINE);
            json!({
                "slate": block,
                "slate_lines": block.split('\n').collect::<Vec<_>>(),
                "typed": typed,
                "slate_empty_fallback": fallback,
                "runtime_lines": runtime_lines,
                "deepthink_lines": deepthink_lines,
                "deepthink_omitted": false,
                "subagent_lines": subagent_lines,
                "subagents": subagents,
                "subagents_since": since,
                "subagents_section_truncated": false,
                "subagents_section_omitted": false,
                "gaps": Vec::<String>::new(),
                "scan": scan,
            })
        } else {
            let preview = kepik_core::memory::context_assembly::slate_preview(
                &projection,
                &events,
                state_chars,
                &query,
                &render_inputs,
                &slate,
                now,
            );
            serde_json::to_value(&preview).map_err(io::Error::other)?
        };
        let root_str = root.to_string_lossy().into_owned();
        let normalize = |text: &str| text.replace(&root_str, "<HOME>").replace(session, "<SID>");
        if let Some(text) = value.get("slate").and_then(Value::as_str) {
            value["slate"] = Value::String(normalize(text));
        }
        if let Some(lines) = value.get_mut("slate_lines").and_then(Value::as_array_mut) {
            for line in lines {
                if let Some(text) = line.as_str() {
                    *line = Value::String(normalize(text));
                }
            }
        }
        if let Some(lines) = value
            .get_mut("subagent_lines")
            .and_then(Value::as_array_mut)
        {
            for line in lines {
                if let Some(text) = line.as_str() {
                    *line = Value::String(normalize(text));
                }
            }
        }
        return Ok(value);
    }
    if operation == "evidence_block" {
        // S1 pure evidence render over canonical events. Render-only: the
        // journal is never mutated; the ONLY write is the content-addressed
        // scratch offload, under the validated session scratch root (C13/I7).
        // `visible_since`: absent -> review shape; integer -> pager shape;
        // "pager" -> the shared fold cutoff; any other string -> the E13
        // shared `evidence::coerce_visible_since` Python `int()` coercion
        // (whitespace/sign/underscore handling; unparseable -> 0), never a
        // bare `parse::<i64>().unwrap_or(0)` that disagrees with the oracle.
        // The block is normalized root -> <HOME>, sid -> <SID> for corpus
        // comparison.
        let scratch_dir = probe_scratch_dir(&root, session)?;
        let events: Vec<Value> =
            if let Some(values) = request.get("events").and_then(Value::as_array) {
                values.clone()
            } else {
                let journal = Journal::open_existing(&root, session)?;
                journal
                    .read_all()?
                    .iter()
                    .map(|event| event.to_value())
                    .collect()
            };
        let journal_path = request
            .get("journal")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                root.join("sessions")
                    .join(session)
                    .join("events.jsonl")
                    .to_string_lossy()
                    .into_owned()
            });
        let visible_since: Option<i64> = match request.get("visible_since") {
            None => None,
            Some(Value::String(value)) if value == "pager" => {
                Some(kepik_core::memory::pager::cutoff_n(&events) as i64)
            }
            Some(value) => kepik_core::memory::evidence::coerce_visible_since(value)
                .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?,
        };
        let scratch = FsScratch { dir: scratch_dir };
        let render = kepik_core::memory::evidence::evidence_block(
            &events,
            &kepik_core::memory::evidence::EvidenceInput {
                journal: Some(journal_path.as_str()),
                visible_since,
                scratch: &scratch,
            },
        );
        let root_str = root.to_string_lossy().into_owned();
        let normalize = |text: &str| text.replace(&root_str, "<HOME>").replace(session, "<SID>");
        let offload_path = render.offload_path.as_deref().map(normalize);
        let pointer_resolves = render
            .offload_path
            .as_deref()
            .map(std::path::Path::new)
            .map(std::path::Path::is_file)
            .unwrap_or(false);
        let offload_content = match (pointer_resolves, render.offload_path.as_deref()) {
            (true, Some(path)) => std::fs::read_to_string(path)
                .ok()
                .map(|content| normalize(&content)),
            _ => None,
        };
        return Ok(json!({
            "block": normalize(&render.text),
            "bytes": render.bytes,
            "text_is_empty": render.text.is_empty(),
            "verify_count": render.verify_count,
            "unresolved_rows": render.unresolved_rows,
            "resolved_rows": render.resolved_rows,
            "unresolved_groups": render.unresolved_groups,
            "rendered_rows": render.rendered_rows,
            "elided_visible": render.elided_visible,
            "offloaded": render.offload_path.is_some(),
            "offload_failed": render.offload_failed,
            "offload_path": offload_path,
            "offload_content": offload_content,
            "pointer_resolves": pointer_resolves,
            "journal": normalize(&journal_path),
        }));
    }
    if operation == "mission_packet" {
        // S10 pure mission-packet probe (mission-packet.md §2.6). Render-only:
        // ONE MissionSlot per request, so multi-step `steps` exercises the
        // memo/LRU exactly like Python's session-scoped `_mission_packet_lru`
        // (R8/R9/R10/R11). No journal/store writes, no engine, no effects.
        // Root/sid bytes do not enter the block; memo keys keep the PYTHON
        // wire shape `["mission_packet", src_n, repo_ctx_present]` (the Rust
        // sid in the key is internal — DI-MP-5).
        let events: Vec<Value> = request
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "mission events required")
            })?;
        let sid = request
            .get("sid")
            .and_then(Value::as_str)
            .unwrap_or(session);
        return mission_packet_op(&events, sid, request.get("steps"));
    }
    if operation == "context_assemble" {
        // F4c pure ContextAssembler composition probe. Staged probe-only:
        // injected read-only MemoryStore (home/cwd must stay under the
        // declared root) + optional private staged copy; journal history or
        // request-injected events; no engine wiring, no effects, no provider
        // call, never a live home. Root/sid bytes are normalized out.
        let canon_root = std::fs::canonicalize(&root)?;
        let home = std::fs::canonicalize(required(&request, "home")?)?;
        let cwd = std::fs::canonicalize(required(&request, "cwd")?)?;
        if !home.starts_with(&canon_root) || !cwd.starts_with(&canon_root) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "memory home and cwd must stay inside the declared root",
            ));
        }
        let events: Vec<Value> =
            if let Some(values) = request.get("events").and_then(Value::as_array) {
                values.clone()
            } else {
                let journal = Journal::open_existing(&root, session)?;
                journal
                    .read_all()?
                    .iter()
                    .map(|event| event.to_value())
                    .collect()
            };
        // One converter for the request's primary and optional second event
        // array (T9: two assemblies in ONE process for a real h130 comparison).
        let to_native = |values: &[Value]| -> Vec<kepik_core::NativeEvent> {
            values
                .iter()
                .enumerate()
                .map(|(index, row)| {
                    let obj = row.as_object().cloned().unwrap_or_default();
                    let seq = index as u64;
                    let kind = obj
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let mut payload = serde_json::Map::new();
                    for (key, value) in &obj {
                        if key != "n" && key != "kind" && key != "ts" {
                            payload.insert(key.clone(), value.clone());
                        }
                    }
                    kepik_core::NativeEvent {
                        schema: "kepik.rust.session/1".into(),
                        seq,
                        event_id: format!("probe-{seq}"),
                        ts: 0.0,
                        kind,
                        payload,
                        legacy: None,
                        extra: serde_json::Map::new(),
                    }
                })
                .collect()
        };
        let native = to_native(&events);
        let task = kepik_core::memory::workstate_projection::TaskProjection::reduce(&native)?;
        let memory = kepik_core::memory::MemoryStore::open(&home, &cwd)?;
        let staged = match request.get("staged").and_then(Value::as_str) {
            Some(destination) => {
                let destination = PathBuf::from(destination);
                if !destination.starts_with(&canon_root) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "staged destination must stay inside the declared root",
                    ));
                }
                Some(memory.stage(&destination)?)
            }
            None => None,
        };
        let model_name = request.get("model").and_then(Value::as_str).unwrap_or("");
        // One-shot probe process: the provider-facing profile wants &'static.
        let model: &'static str = Box::leak(model_name.to_owned().into_boxed_str());
        let profile = kepik_core::memory::context_assembly::ModelProfile {
            window: request
                .get("window")
                .and_then(Value::as_u64)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "window required"))?,
            default_max_output: request
                .get("max_output")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "max_output required")
                })?,
            chars_per_token: request.get("chars_per_token").and_then(Value::as_f64),
            model,
        };
        let turn_id = required(&request, "turn_id")?;
        let now = request
            .get("now")
            .and_then(Value::as_f64)
            .unwrap_or(1_700_000_100.0);
        let sid = request
            .get("sid")
            .and_then(Value::as_str)
            .unwrap_or(session);
        let tools = request
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let system = request.get("system").and_then(Value::as_str).unwrap_or("");
        let constraints: Vec<String> = request
            .get("constraints")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let mut slate = match request.get("slate_cwd").and_then(Value::as_str) {
            Some(value) => {
                let slate_cwd = std::fs::canonicalize(value)?;
                if !slate_cwd.starts_with(&canon_root) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "slate cwd must stay inside the declared root",
                    ));
                }
                Some(kepik_core::memory::file_slate::FileSlate::new(&slate_cwd)?)
            }
            None => None,
        };
        if let (Some(slate), Some(files)) = (
            slate.as_mut(),
            request.get("slate_files").and_then(Value::as_array),
        ) {
            for file in files {
                let path = file.get("path").and_then(Value::as_str).unwrap_or("");
                let text = file.get("content").and_then(Value::as_str).unwrap_or("");
                slate.record_content(std::path::Path::new(path), text);
            }
        }
        let scratch = FsScratch {
            dir: probe_scratch_dir(&root, session)?,
        };
        // S1: resolve the evidence header path once; both assemblies share the
        // SAME binding (request override, else the session journal path).
        let journal_path = request
            .get("journal")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                root.join("sessions")
                    .join(session)
                    .join("events.jsonl")
                    .to_string_lossy()
                    .into_owned()
            });
        // S9/D17: optional `recall` object mirrors the `recall_rank` parsing
        // (absent = RecallSettings::default() — byte-identical to the pre-seam
        // hardwired values). `half_life_s`: a present null means "never decay
        // unknown kinds", absent keeps the default; `decay_map`: a present
        // object is used verbatim (an empty object is Python's `{}`), absent
        // or null means Python's default kind table.
        let mut recall_tuning = kepik_core::memory::context_assembly::RecallSettings::default();
        if let Some(recall) = request.get("recall") {
            recall_tuning.o1_threshold = recall
                .get("o1_threshold")
                .and_then(Value::as_f64)
                .unwrap_or(recall_tuning.o1_threshold);
            if let Some(half_life) = recall.get("half_life_s") {
                recall_tuning.half_life_s = if half_life.is_null() {
                    None
                } else {
                    Some(half_life.as_f64().ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "recall half_life_s must be a number or null",
                        )
                    })?)
                };
            }
            if let Some(map) = recall.get("decay_map").and_then(Value::as_object) {
                recall_tuning.decay_map = Some(
                    map.iter()
                        .map(|(key, value)| (key.clone(), value.as_f64()))
                        .collect(),
                );
            }
            recall_tuning.power_law = recall
                .get("power_law")
                .and_then(Value::as_bool)
                .unwrap_or(recall_tuning.power_law);
            recall_tuning.decay_beta = recall
                .get("decay_beta")
                .and_then(Value::as_f64)
                .unwrap_or(recall_tuning.decay_beta);
        }
        let settings = kepik_core::memory::context_assembly::AssemblySettings {
            tools: &tools,
            system,
            turn_id,
            now,
            sid,
            prior_session: request
                .get("prior_session")
                .and_then(Value::as_str)
                .unwrap_or(""),
            constraints: &constraints,
            render: kepik_core::memory::workstate_render::RenderInputs::default(),
            strict_memory: request
                .get("strict_memory")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            tool_budget: request.get("tool_budget").and_then(Value::as_u64),
            pressure: kepik_core::memory::context_assembly::PressureSettings {
                reserve_history: request
                    .get("reserve_history")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                micro_compact_fraction: request
                    .get("micro_compact_fraction")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.8),
                effective_factor: request.get("effective_factor").and_then(Value::as_f64),
                media_tokens: request
                    .get("image_token_estimate")
                    .and_then(Value::as_u64)
                    .unwrap_or(8192)
                    .into(),
                fold_failures: request
                    .get("fold_failures")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize,
                deterministic_digest_cap: request
                    .get("deterministic_digest_cap")
                    .and_then(Value::as_u64)
                    .unwrap_or(24) as usize,
                target_input_tokens: request.get("target_input_tokens").and_then(Value::as_u64),
                cache_read_price: request.get("cache_read_price").and_then(Value::as_f64),
                cache_observed_ratio: request.get("cache_observed_ratio").and_then(Value::as_f64),
            },
            recall: recall_tuning.clone(),
            journal_path: Some(journal_path.as_str()),
            // S3: the assemble op keeps the oracle defaults (no runtime view,
            // deepthink ON) so the corpus bytes stay identical; the
            // `slate_preview` op is the injected-view probe seam.
            slate: kepik_core::memory::slate_legacy::SlateRuntimeView::default(),
        };
        let mut assembler = kepik_core::memory::context_assembly::ContextAssembler::new();
        // S9/D19: optional `last_user` override (the Python `_last_user` test
        // harness). Absent = unset (journal-derived query, the production
        // shape); a present string (even empty — falsy at use, so it falls
        // through exactly like Python) is installed on the assembler ONCE and
        // both assemblies below reuse it.
        if let Some(last_user) = request.get("last_user").and_then(Value::as_str) {
            assembler.set_last_user_override(Some(last_user));
        }
        // S10: an optional `mission` object (same shape as the `mission_packet`
        // step minus `view`). ABSENT -> `assemble` (never
        // `assemble_with_mission(…, None)`): the existing corpora stay
        // byte-identical (T27). PRESENT -> `assemble_with_mission`.
        let mut mission_kepik_md: Option<String> = None;
        let mut mission_env_facts: Vec<MissionEnvFact> = Vec::new();
        let mut mission_snapshot: Option<MissionSnapshot> = None;
        let mut mission_env = MissionEnvOptions::default();
        let mission_bundle = match request.get("mission") {
            None => None,
            Some(mission) => {
                let sources = mission_sources_from_request(
                    mission,
                    &mut mission_kepik_md,
                    &mut mission_env_facts,
                    &mut mission_snapshot,
                    &mut mission_env,
                )?;
                Some(sources)
            }
        };
        let (view, stats) = match mission_bundle.as_ref() {
            None => assembler.assemble(kepik_core::memory::context_assembly::AssembleInputs {
                events: &events,
                task: &task,
                memory: &memory,
                known: kepik_core::memory::context_assembly::KnownState {
                    slate: slate.as_ref(),
                    knowledge: None,
                    active_context: None,
                },
                scratch: &scratch,
                staged: staged.as_ref(),
                profile: &profile,
                settings: &settings,
            })?,
            Some(sources) => assembler.assemble_with_mission(
                kepik_core::memory::context_assembly::AssembleInputs {
                    events: &events,
                    task: &task,
                    memory: &memory,
                    known: kepik_core::memory::context_assembly::KnownState {
                        slate: slate.as_ref(),
                        knowledge: None,
                        active_context: None,
                    },
                    scratch: &scratch,
                    staged: staged.as_ref(),
                    profile: &profile,
                    settings: &settings,
                },
                Some(sources),
            )?,
        };
        let root_str = root.to_string_lossy().into_owned();
        let messages = view.messages();
        let view_json: Vec<Value> = messages
            .iter()
            .map(|message| {
                let text = message
                    .text
                    .replace(&root_str, "<HOME>")
                    .replace(session, "<SID>");
                json!({"role": message.role, "text": text})
            })
            .collect();
        let mut stats_json = serde_json::to_value(&stats).map_err(io::Error::other)?;
        normalize_value(&mut stats_json, &root_str, session);
        // T9: an OPTIONAL second assembly reuses THIS assembler, so the h130
        // tracker holds a previous projection and the report can fail. A fresh
        // assembler per request always reports messages=0/prefix_ratio=0.
        let h130_second = match request.get("second_events").and_then(Value::as_array) {
            Some(second_events) => {
                let second_native = to_native(second_events);
                let second_task = kepik_core::memory::workstate_projection::TaskProjection::reduce(
                    &second_native,
                )?;
                let second_turn = request
                    .get("second_turn_id")
                    .and_then(Value::as_str)
                    .unwrap_or("t2");
                let second_settings = kepik_core::memory::context_assembly::AssemblySettings {
                    tools: &tools,
                    system,
                    turn_id: second_turn,
                    now,
                    sid,
                    prior_session: request
                        .get("prior_session")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    constraints: &constraints,
                    render: kepik_core::memory::workstate_render::RenderInputs::default(),
                    strict_memory: request
                        .get("strict_memory")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    tool_budget: request.get("tool_budget").and_then(Value::as_u64),
                    pressure: settings.pressure,
                    recall: settings.recall.clone(),
                    journal_path: Some(journal_path.as_str()),
                    slate: kepik_core::memory::slate_legacy::SlateRuntimeView::default(),
                };
                let (second_view, second_stats) =
                    assembler.assemble(kepik_core::memory::context_assembly::AssembleInputs {
                        events: second_events,
                        task: &second_task,
                        memory: &memory,
                        known: kepik_core::memory::context_assembly::KnownState {
                            slate: slate.as_ref(),
                            knowledge: None,
                            active_context: None,
                        },
                        scratch: &scratch,
                        staged: staged.as_ref(),
                        profile: &profile,
                        settings: &second_settings,
                    })?;
                let mut second_stats_json =
                    serde_json::to_value(&second_stats).map_err(io::Error::other)?;
                normalize_value(&mut second_stats_json, &root_str, session);
                let second_view_json: Vec<Value> = second_view
                    .messages()
                    .iter()
                    .map(|message| {
                        let text = message
                            .text
                            .replace(&root_str, "<HOME>")
                            .replace(session, "<SID>");
                        json!({"role": message.role, "text": text})
                    })
                    .collect();
                Some(json!({
                    "h130": second_stats.h130,
                    "stats": second_stats_json,
                    "view": second_view_json,
                    "view_len": second_view.messages().len(),
                }))
            }
            None => None,
        };
        // Structural identity facts the fixtures assert (non-vacuous): the
        // anchor sits at seat 2 of the 3-message static prefix, pins seat
        // directly after that prefix, and the keystone is the FINAL message.
        let pins_after_prefix = match stats.pins_seated_at {
            None => true,
            Some(seat) => seat == stats.breakpoints.static_prefix_end,
        };
        return Ok(json!({
            "view": view_json,
            "stats": stats_json,
            "anchor_seat": messages
                .iter()
                .position(|m| m.text.starts_with("<work-anchor"))
                .unwrap_or(usize::MAX),
            "h130_second": h130_second,
            "anchor_is_static_prefix": messages.get(2).map(|m| m.text.starts_with("<work-anchor")).unwrap_or(false),
            "pins_after_static_prefix": pins_after_prefix,
            "last_message_is_work_state": messages.last().map(|m| m.text.starts_with("<work-state")).unwrap_or(false),
            "keystone_is_last": messages.last().map(|m| m.text.starts_with("<work-state")).unwrap_or(false) && messages.iter().filter(|m| m.text.starts_with("<work-state")).count() <= 1,
            "known_slot_present": messages.iter().any(|m| m.text.starts_with("known:\n")),
            "recall_slot_present": messages.iter().any(|m| m.text.starts_with("<recalled memory")),
            "staged": staged.is_some(),
            "activation_performed": false,
        }));
    }
    // ---- F4d staged probe ops (pure/read-only; injected scratch) ----------
    if operation == "verdict_digest" {
        // `pager.verdict_digest` + `_digest_suffix` (0 LLM, no I/O).
        let texts = request
            .get("texts")
            .and_then(Value::as_array)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "texts required"))?;
        let mut digests: Vec<Value> = Vec::new();
        let mut suffixes: Vec<String> = Vec::new();
        for text in texts {
            let digest = kepik_core::memory::pager::verdict_digest(text.as_str().unwrap_or(""));
            suffixes.push(kepik_core::memory::pager::digest_suffix(&digest));
            digests.push(json!(digest));
        }
        return Ok(json!({
            "digests": digests,
            "suffixes": suffixes,
            "verdict_cap": kepik_core::memory::pager::VERDICT_CAP,
            "verdict_chars": kepik_core::memory::pager::VERDICT_CHARS,
        }));
    }
    if operation == "micro_compact" {
        use kepik_core::memory::pager::ScratchWriter as _;
        // `pager.micro_compact` over a real materialized view (or an injected
        // view). Render-only: the request's events are byte-identical after.
        let events: Vec<Value> = request
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let before = serde_json::to_string(&events).map_err(io::Error::other)?;
        let scratch = FsScratch {
            dir: probe_scratch_dir(&root, session)?,
        };
        let mut view: Vec<kepik_core::memory::pager::PagerMessage> =
            match request.get("view").and_then(Value::as_array) {
                Some(rows) => {
                    serde_json::from_value(Value::Array(rows.clone())).map_err(io::Error::other)?
                }
                None => {
                    let tool_budget =
                        kepik_core::memory::pager::python_tool_budget(request.get("tool_budget"));
                    kepik_core::memory::pager::materialize(
                        &events,
                        &scratch,
                        tool_budget,
                        &kepik_core::memory::pager::MaterializeInputs::default(),
                    )
                }
            };
        let protect_n = request
            .get("protect_n")
            .and_then(Value::as_i64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "protect_n required"))?;
        let min_chars = request
            .get("min_chars")
            .and_then(Value::as_u64)
            .unwrap_or(240) as usize;
        let outcome = kepik_core::memory::pager::micro_compact(
            &mut view, &events, &scratch, protect_n, min_chars,
        );
        let after = serde_json::to_string(&events).map_err(io::Error::other)?;
        let pointer = regex::Regex::new(r"read\(path='([^']+)'").map_err(io::Error::other)?;
        let mut resolved = 0_usize;
        let mut total = 0_usize;
        for message in view
            .iter()
            .filter(|m| m.text.contains(kepik_core::memory::pager::MARK_CLEARED))
        {
            for capture in pointer.captures_iter(&message.text) {
                total += 1;
                if scratch
                    .stored_bytes(capture.get(1).unwrap().as_str())
                    .is_some()
                {
                    resolved += 1;
                }
            }
        }
        return Ok(json!({
            "cleared": outcome.cleared,
            "cleared_chars": outcome.cleared_chars,
            "first_cleared": outcome.first_cleared,
            "view": view,
            "journal_bytes_unchanged": before == after,
            "pointers": format!("{resolved}/{total}"),
        }));
    }
    if operation == "degradation_ladder" {
        // The bounded deterministic pressure ladder over an INJECTED rich view
        // (the F4c assembler composes the same view in-process). Journal
        // events are read-only; episode/telemetry are proposals in the reply.
        use kepik_core::memory::context_assembly::{
            degrade, PressureContext, PressureMessage, PressureOrigin,
        };
        let events: Vec<Value> = request
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let before = serde_json::to_string(&events).map_err(io::Error::other)?;
        let origin = |name: &str| match name {
            "anchor" => PressureOrigin::Anchor,
            "pins" => PressureOrigin::Pins,
            "evidence" => PressureOrigin::Evidence,
            "known" => PressureOrigin::Known,
            "recall" => PressureOrigin::Recall,
            "keystone" => PressureOrigin::Keystone,
            "banner" => PressureOrigin::Banner,
            _ => PressureOrigin::History,
        };
        let mut view: Vec<PressureMessage> = Vec::new();
        for row in request
            .get("view")
            .and_then(Value::as_array)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "view required"))?
        {
            let message: kepik_core::memory::pager::PagerMessage = serde_json::from_value(json!({
                "role": row.get("role").cloned().unwrap_or(json!("user")),
                "text": row.get("text").cloned().unwrap_or(json!("")),
                "tool_calls": row.get("tool_calls").cloned().unwrap_or(Value::Null),
                "tool_call_id": row.get("tool_call_id").cloned().unwrap_or(Value::Null),
                "media": row.get("media").cloned().unwrap_or(Value::Null),
            }))
            .map_err(io::Error::other)?;
            view.push(PressureMessage::wrap(
                message,
                origin(row.get("origin").and_then(Value::as_str).unwrap_or("")),
            ));
        }
        let scratch = FsScratch {
            dir: probe_scratch_dir(&root, session)?,
        };
        let system = request.get("system").and_then(Value::as_str).unwrap_or("");
        let tools: Vec<Value> = request
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let available = request
            .get("available")
            .and_then(Value::as_u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "available required"))?;
        let chars_per_token = request
            .get("chars_per_token")
            .and_then(Value::as_f64)
            .unwrap_or(3.0);
        let image_token_estimate = request
            .get("image_token_estimate")
            .and_then(Value::as_u64)
            .unwrap_or(8192);
        let objective = request
            .get("objective")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let pin_texts: Vec<String> = request
            .get("pin_texts")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let constraints: Vec<String> = request
            .get("constraints")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let reproject_scratch = FsScratch {
            dir: probe_scratch_dir(&root, session)?,
        };
        let reproject = move |augmented: &[Value]| {
            kepik_core::memory::pager::materialize(
                augmented,
                &reproject_scratch,
                None,
                &kepik_core::memory::pager::MaterializeInputs::default(),
            )
        };
        let context = PressureContext {
            events: &events,
            system,
            tools: &tools,
            scratch: &scratch,
            available,
            chars_per_token,
            media_tokens: image_token_estimate.into(),
            objective: &objective,
            pin_texts: &pin_texts,
            constraints: &constraints,
            fold_failures: request
                .get("fold_failures")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            deterministic_digest_cap: request
                .get("deterministic_digest_cap")
                .and_then(Value::as_u64)
                .unwrap_or(24) as usize,
            reproject: Some(&reproject),
        };
        let outcome = degrade(view, &context);
        let after = serde_json::to_string(&events).map_err(io::Error::other)?;
        let root_text = root.to_string_lossy().into_owned();
        let normalize = |text: String| -> String {
            text.replace(&root_text, "<HOME>").replace(session, "<SID>")
        };
        let normalized_view: Vec<Value> = outcome
            .view
            .iter()
            .map(|message| {
                let mut row = serde_json::to_value(&message.message).map_err(io::Error::other)?;
                if let Some(Value::String(text)) = row.get_mut("text") {
                    let taken = std::mem::take(text);
                    *text = normalize(taken);
                }
                Ok(json!({"origin": format!("{:?}", message.origin), "message": row}))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let degraded_event = outcome.degraded_event.as_ref().map(|event| {
            json!({
                "kind": event.kind,
                "text": normalize(event.text.clone()),
                "before": event.before,
                "after": event.after,
                "available": event.available,
                "rungs": event.rungs,
            })
        });
        let episode = outcome.episode.as_ref().map(|proposal| {
            json!({
                "kind": proposal.kind,
                "start": proposal.start,
                "end": proposal.end,
                "source": normalize(proposal.source.clone()),
                "text": proposal.text,
                "deterministic": proposal.deterministic,
            })
        });
        return Ok(json!({
            "view": normalized_view,
            "before": outcome.before,
            "size": outcome.size,
            "available": outcome.available,
            "rungs": outcome.rungs,
            "banner": outcome.banner.map(normalize),
            "anchor_dropped": outcome.anchor_dropped,
            "pins_survive": outcome.pins_survive,
            "work_state_survives": outcome.work_state_survives,
            "episode": episode,
            "degraded_event": degraded_event,
            "static_floor_error": outcome.static_floor_error.map(normalize),
            "journal_bytes_unchanged": before == after,
        }));
    }
    if operation == "context_engine_scenario" {
        let cwd = std::fs::canonicalize(required(&request, "cwd")?)?;
        if !cwd.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "context cwd must stay inside corpus root",
            ));
        }
        let mut engine = kepik_core::memory::context_engine::ContextEngine::new(&cwd)?;
        engine.set_working_set(
            request
                .get("working_set")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        );
        let files = engine.discover_relevant_files(
            request.get("prompt").and_then(Value::as_str).unwrap_or(""),
            request
                .get("max_files")
                .and_then(Value::as_u64)
                .unwrap_or(5) as usize,
        );
        let mut slate = kepik_core::memory::file_slate::FileSlate::new(&cwd)?;
        let hydrated = engine.hydrate_into_slate(&files, Some(&mut slate));
        return Ok(
            json!({"candidates":files.iter().map(|path|path.strip_prefix(&cwd).unwrap_or(path).to_string_lossy().replace('\\',"/")).collect::<Vec<_>>(),"hydrated":hydrated,"rendered":kepik_core::memory::context_engine::ContextEngine::render_context_block(&hydrated),"slate_state":slate.state_block()}),
        );
    }
    if operation == "file_slate_scenario" {
        let cwd = std::fs::canonicalize(required(&request, "cwd")?)?;
        if !cwd.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "slate cwd must stay inside declared root",
            ));
        }
        let mut slate = kepik_core::memory::file_slate::FileSlate::new(&cwd)?;
        let mut outputs = Vec::new();
        for action in request
            .get("actions")
            .and_then(Value::as_array)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "actions required"))?
        {
            let op = action
                .get("op")
                .and_then(Value::as_str)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "slate op required"))?;
            let path =
                std::path::Path::new(action.get("path").and_then(Value::as_str).unwrap_or(""));
            match op {
                "record_read" => {
                    slate.record_read(
                        path,
                        action.get("text").and_then(Value::as_str).unwrap_or(""),
                        action.get("fhash").and_then(Value::as_str),
                    );
                    outputs.push(Value::Null);
                }
                "record_content" => {
                    slate.record_content(
                        path,
                        action.get("text").and_then(Value::as_str).unwrap_or(""),
                    );
                    outputs.push(Value::Null);
                }
                "invalidate" => {
                    slate.invalidate(path);
                    outputs.push(Value::Null);
                }
                "set_outline" => {
                    slate.set_outline(
                        path,
                        action.get("text").and_then(Value::as_str).unwrap_or(""),
                    );
                    outputs.push(Value::Null);
                }
                "covered_slice" => outputs.push(
                    slate
                        .covered_slice(
                            path,
                            action.get("offset").and_then(Value::as_i64).unwrap_or(1),
                            action.get("limit").and_then(Value::as_i64).unwrap_or(2000),
                        )
                        .map(Value::String)
                        .unwrap_or(Value::Null),
                ),
                "coverage" => outputs.push(Value::String(slate.coverage(path))),
                "state_block" => outputs.push(Value::String(slate.state_block())),
                "held_paths" => outputs
                    .push(serde_json::to_value(slate.held_paths()).map_err(io::Error::other)?),
                "fixture_write" => {
                    let resolved = if path.is_absolute() {
                        path.to_path_buf()
                    } else {
                        cwd.join(path)
                    };
                    if !resolved.starts_with(&cwd) {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "fixture write escaped slate cwd",
                        ));
                    }
                    std::fs::write(
                        resolved,
                        action.get("text").and_then(Value::as_str).unwrap_or(""),
                    )?;
                    outputs.push(Value::Null);
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "unknown slate operation",
                    ))
                }
            }
        }
        return Ok(json!({"outputs":outputs,"heals":slate.heals}));
    }
    if operation == "knowledge_scenario" {
        let cwd = std::fs::canonicalize(required(&request, "cwd")?)?;
        if !cwd.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "knowledge cwd must stay inside declared root",
            ));
        }
        let mut sibling: Option<kepik_core::memory::knowledge::KnowledgeLedger> = None;
        let mut ledger = kepik_core::memory::knowledge::KnowledgeLedger::new(&cwd)?;
        let mut outputs = Vec::new();
        for action in request
            .get("actions")
            .and_then(Value::as_array)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "actions required"))?
        {
            let op = action.get("op").and_then(Value::as_str).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "knowledge op required")
            })?;
            match op {
                "record_file_read" => outputs.push(
                    serde_json::to_value(
                        ledger.record_file_read(
                            action.get("path").and_then(Value::as_str).unwrap_or(""),
                            action.get("text").and_then(Value::as_str).unwrap_or(""),
                            kepik_core::memory::knowledge::ReadRecordOptions {
                                offset: action.get("offset").and_then(Value::as_i64).unwrap_or(1),
                                limit: action.get("limit").and_then(Value::as_i64).unwrap_or(2000),
                                full: action.get("full").and_then(Value::as_bool).unwrap_or(false),
                                file_sig: action
                                    .get("file_sig")
                                    .and_then(|v| v.as_array())
                                    .and_then(|v| {
                                        Some((v.first()?.as_u64()?, v.get(1)?.as_u64()? as u128))
                                    }),
                                event_n: action
                                    .get("event_n")
                                    .cloned()
                                    .unwrap_or_else(|| Value::from(0)),
                                turn: action.get("turn").and_then(Value::as_i64),
                            },
                        ),
                    )
                    .map_err(io::Error::other)?,
                ),
                "find" => outputs.push(
                    serde_json::to_value(
                        ledger.find_overlapping_read(
                            action.get("path").and_then(Value::as_str).unwrap_or(""),
                            action.get("offset").and_then(Value::as_i64).unwrap_or(1),
                            action.get("limit").and_then(Value::as_i64).unwrap_or(2000),
                            action
                                .get("file_sig")
                                .and_then(|v| v.as_array())
                                .and_then(|v| {
                                    Some((v.first()?.as_u64()?, v.get(1)?.as_u64()? as u128))
                                }),
                        ),
                    )
                    .map_err(io::Error::other)?,
                ),
                "invalidate" => {
                    ledger
                        .invalidate_path(action.get("path").and_then(Value::as_str).unwrap_or(""));
                    outputs.push(Value::Null);
                }
                "fixture_touch" => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        let raw = std::path::Path::new(
                            action.get("path").and_then(Value::as_str).unwrap_or(""),
                        );
                        let resolved = if raw.is_absolute() {
                            raw.to_path_buf()
                        } else {
                            cwd.join(raw)
                        };
                        if !resolved.starts_with(&cwd) {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "knowledge touch escaped root",
                            ));
                        }
                        let metadata = std::fs::metadata(&resolved)?;
                        let file = std::fs::OpenOptions::new().write(true).open(&resolved)?;
                        let ns = (metadata.mtime() as i128 * 1_000_000_000
                            + metadata.mtime_nsec() as i128
                            + 1_000_000_000)
                            .max(0) as u64;
                        file.set_times(std::fs::FileTimes::new().set_modified(
                            std::time::UNIX_EPOCH + std::time::Duration::from_nanos(ns),
                        ))?;
                        outputs.push(Value::Null);
                    }
                    #[cfg(not(unix))]
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "knowledge touch unsupported",
                        ));
                    }
                }
                "record_outline" => outputs.push(
                    serde_json::to_value(
                        ledger.record_outline(
                            action.get("path").and_then(Value::as_str).unwrap_or(""),
                            action.get("text").and_then(Value::as_str).unwrap_or(""),
                            None,
                            action
                                .get("event_n")
                                .cloned()
                                .unwrap_or_else(|| Value::from(0))
                                .as_i64()
                                .unwrap_or_else(|| {
                                    action.get("event_n").and_then(Value::as_f64).unwrap_or(0.0)
                                        as i64
                                }),
                            action.get("turn").and_then(Value::as_i64),
                        ),
                    )
                    .map_err(io::Error::other)?,
                ),
                "record_map" => outputs.push(
                    serde_json::to_value(
                        ledger.record_map_result(
                            action
                                .get("action")
                                .and_then(Value::as_str)
                                .unwrap_or("map"),
                            action.get("path").and_then(Value::as_str).unwrap_or(""),
                            action.get("text").and_then(Value::as_str).unwrap_or(""),
                            action.get("event_n").and_then(Value::as_i64).unwrap_or(0),
                            action.get("turn").and_then(Value::as_i64),
                        ),
                    )
                    .map_err(io::Error::other)?,
                ),
                "record_memory" => outputs.push(
                    serde_json::to_value(ledger.record_memory_result(
                        action.get("pattern").and_then(Value::as_str).unwrap_or(""),
                        action.get("text").and_then(Value::as_str).unwrap_or(""),
                        action.get("event_n").and_then(Value::as_i64).unwrap_or(0),
                        action.get("turn").and_then(Value::as_i64),
                    ))
                    .map_err(io::Error::other)?,
                ),
                "record_exec" => {
                    let targets = action
                        .get("targets")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    outputs.push(
                        serde_json::to_value(ledger.record_readonly_exec(
                            action.get("command").and_then(Value::as_str).unwrap_or(""),
                            action.get("text").and_then(Value::as_str).unwrap_or(""),
                            &targets,
                            action.get("event_n").and_then(Value::as_i64).unwrap_or(0),
                            action.get("turn").and_then(Value::as_i64),
                        ))
                        .map_err(io::Error::other)?,
                    );
                }
                "record_scratch" => outputs.push(
                    serde_json::to_value(ledger.record_scratch(
                        action.get("path").and_then(Value::as_str).unwrap_or(""),
                        action.get("text").and_then(Value::as_str).unwrap_or(""),
                        action.get("original").and_then(Value::as_str),
                        action.get("coverage").and_then(Value::as_str),
                        action.get("event_n").and_then(Value::as_i64).unwrap_or(0),
                        action.get("turn").and_then(Value::as_i64),
                    ))
                    .map_err(io::Error::other)?,
                ),
                "scratch_find" => outputs.push(
                    serde_json::to_value(ledger.find_scratch_duplicate(
                        action.get("path").and_then(Value::as_str).unwrap_or(""),
                        action.get("text").and_then(Value::as_str),
                    ))
                    .map_err(io::Error::other)?,
                ),
                "outline_find" => outputs.push(
                    serde_json::to_value(ledger.find_outline(
                        action.get("path").and_then(Value::as_str).unwrap_or(""),
                        None,
                    ))
                    .map_err(io::Error::other)?,
                ),
                "compact" => {
                    ledger.compact(
                        action
                            .get("max_entries")
                            .and_then(Value::as_u64)
                            .unwrap_or(256) as usize,
                        action
                            .get("max_bytes")
                            .and_then(Value::as_u64)
                            .unwrap_or(5_000_000) as usize,
                    );
                    outputs.push(Value::Null);
                }
                "spawn_digest" => outputs.push(Value::String(
                    ledger.spawn_digest(
                        action
                            .get("max_chars")
                            .and_then(Value::as_u64)
                            .unwrap_or(800) as usize,
                    ),
                )),
                "make_child_outline" => {
                    let mut child = kepik_core::memory::knowledge::KnowledgeLedger::new(&cwd)?;
                    child.record_outline(
                        action.get("path").and_then(Value::as_str).unwrap_or(""),
                        action.get("text").and_then(Value::as_str).unwrap_or(""),
                        None,
                        action.get("event_n").and_then(Value::as_i64).unwrap_or(0),
                        None,
                    );
                    sibling = Some(child);
                    outputs.push(Value::Null);
                }
                "merge_child" => {
                    let added = if let Some(child) = sibling.as_ref() {
                        ledger.merge_outlines(Some(child))
                    } else {
                        0
                    };
                    outputs.push(json!(added));
                }
                "state" => outputs.push(Value::String(
                    ledger.state_block(
                        action
                            .get("max_entries")
                            .and_then(Value::as_u64)
                            .unwrap_or(12) as usize,
                        action
                            .get("max_chars")
                            .and_then(Value::as_u64)
                            .unwrap_or(1200) as usize,
                    ),
                )),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "unknown knowledge operation",
                    ))
                }
            }
        }
        return Ok(Value::Array(outputs));
    }
    if operation == "recall" || operation == "recall_expand" {
        let docs: Vec<kepik_core::memory::recall::RecallDoc> = serde_json::from_value(
            request
                .get("atoms")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        )
        .map_err(io::Error::other)?;
        let events: Vec<serde_json::Value> = serde_json::from_value(
            request
                .get("ledger")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        )
        .map_err(io::Error::other)?;
        let ledger = kepik_core::memory::ledger::extract_ledger(&events, 600);
        let options = kepik_core::memory::recall::RecallOptions {
            now: request.get("now").and_then(Value::as_f64).unwrap_or(0.0),
            ..Default::default()
        };
        let query = required(&request, "query")?;
        let context = request.get("context").and_then(Value::as_str).unwrap_or("");
        if operation == "recall_expand" {
            let links: std::collections::HashMap<
                String,
                Vec<kepik_core::memory::recall::RecallDoc>,
            > = serde_json::from_value(request.get("links").cloned().unwrap_or_else(|| json!({})))
                .map_err(io::Error::other)?;
            let fail_id = request.get("fail_id").and_then(Value::as_str);
            let mut calls = Vec::<String>::new();
            let results = kepik_core::memory::recall::recall_with_expansion(
                query,
                &docs,
                &ledger,
                context,
                kepik_core::memory::recall::RecallLimits {
                    max_items: request
                        .get("max_items")
                        .and_then(Value::as_u64)
                        .unwrap_or(6) as usize,
                    token_budget: request
                        .get("token_budget")
                        .and_then(Value::as_u64)
                        .unwrap_or(800) as usize,
                },
                options,
                |id| {
                    calls.push(id.into());
                    if fail_id == Some(id) {
                        return Err(io::Error::other("fixture lookup failure"));
                    }
                    Ok(links.get(id).cloned().unwrap_or_default())
                },
            );
            return Ok(json!({"items":results,"expand_calls":calls}));
        }
        return serde_json::to_value(kepik_core::memory::recall::recall(
            query,
            &docs,
            &ledger,
            context,
            request
                .get("max_items")
                .and_then(Value::as_u64)
                .unwrap_or(6) as usize,
            request
                .get("token_budget")
                .and_then(Value::as_u64)
                .unwrap_or(800) as usize,
            options,
        ))
        .map_err(io::Error::other);
    }
    if operation == "ledger_extract" {
        let events = request
            .get("events")
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "events required"))?;
        let events = events.as_array().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "events must be an array")
        })?;
        let cap = request
            .get("cap_text")
            .and_then(Value::as_u64)
            .unwrap_or(600) as usize;
        return serde_json::to_value(kepik_core::memory::ledger::extract_ledger(events, cap))
            .map_err(io::Error::other);
    }
    if operation == "workstate_tasks" {
        let path = PathBuf::from(required(&request, "path")?);
        let resolved = if path.try_exists()? {
            std::fs::canonicalize(&path)?
        } else {
            std::fs::canonicalize(path.parent().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "path has no parent")
            })?)?
            .join(path.file_name().unwrap())
        };
        if !resolved.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "task projection source must stay in its declared root",
            ));
        }
        let journal = kepik_core::NativeJournal::open(resolved)?;
        if request.get("plan_cache").and_then(Value::as_bool) == Some(true) {
            let cache = PathBuf::from(required(&request, "cache")?);
            if !cache.is_absolute() || !cache.starts_with(std::fs::canonicalize(&root)?) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "workstate cache must stay inside corpus root",
                ));
            }
            let cached_event_count = request
                .get("cached_event_count")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "cached_event_count required")
                })?;
            let identity = kepik_core::memory::workstate_projection::WorkStateCacheIdentity {
                source_journal_sha256: request
                    .get("cached_prefix_sha256")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "cached_prefix_sha256 required")
                    })?
                    .into(),
                event_count: cached_event_count,
                branch_token: request
                    .get("branch_token")
                    .and_then(Value::as_str)
                    .unwrap_or("fixture-branch")
                    .into(),
            };
            let plan = kepik_core::memory::workstate_projection::plan_workstate_cache(
                &cache,
                &identity,
                journal.events(),
            )
            .map_err(io::Error::other)?;
            return serde_json::to_value(plan).map_err(io::Error::other);
        }
        let projection =
            kepik_core::memory::workstate_projection::TaskProjection::reduce(journal.events())?;
        if request.get("cache").and_then(Value::as_str).is_some() {
            let cache = PathBuf::from(request.get("cache").and_then(Value::as_str).unwrap());
            if !cache.is_absolute() || !cache.starts_with(std::fs::canonicalize(&root)?) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "workstate cache must stay inside corpus root",
                ));
            }
            let identity = kepik_core::memory::workstate_projection::WorkStateCacheIdentity {
                source_journal_sha256: request
                    .get("source_sha256")
                    .and_then(Value::as_str)
                    .unwrap_or("fixture-source")
                    .into(),
                event_count: journal.events().len() as u64,
                branch_token: request
                    .get("branch_token")
                    .and_then(Value::as_str)
                    .unwrap_or("fixture-branch")
                    .into(),
            };
            if request.get("inspect_cache").and_then(Value::as_bool) == Some(true) {
                let current = kepik_core::memory::workstate_projection::workstate_cache_is_current(
                    &cache, &identity,
                )
                .map_err(io::Error::other)?;
                let cached =
                    kepik_core::memory::workstate_projection::load_current_workstate_cache(
                        &cache, &identity,
                    )
                    .map_err(io::Error::other)?;
                return Ok(json!({
                    "cache_current":current,
                    "cache_loaded":cached.is_some(),
                    "cached_projection":cached,
                    "projection":projection,
                }));
            }
            kepik_core::memory::workstate_projection::rebuild_workstate_cache(
                &cache,
                &projection,
                &identity,
            )
            .map_err(io::Error::other)?;
            let current = kepik_core::memory::workstate_projection::workstate_cache_is_current(
                &cache, &identity,
            )
            .map_err(io::Error::other)?;
            return Ok(json!({"cache_current":current,"projection":projection}));
        }
        if let Some(cut) = request.get("rollback_cut").and_then(Value::as_u64) {
            let snapshot = projection.to_workstate_snapshot();
            let rolled =
                kepik_core::memory::workstate_rollback::rollback_from_event(&snapshot, cut)?;
            return serde_json::to_value(rolled.snapshot).map_err(io::Error::other);
        }
        return serde_json::to_value(projection).map_err(io::Error::other);
    }
    if operation == "native_append" {
        let path = PathBuf::from(required(&request, "path")?);
        let resolved = std::fs::canonicalize(&path)?;
        if !resolved.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "native append path must stay inside declared root",
            ));
        }
        let mut journal = kepik_core::NativeJournal::open(resolved)?;
        let kind = required(&request, "kind")?;
        let payload = request
            .get("payload")
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "payload object required")
            })?;
        let event = journal.append(kind, payload)?;
        return serde_json::to_value(event).map_err(io::Error::other);
    }
    if matches!(
        operation,
        "convert_root"
            | "verify_root"
            | "native_snapshot"
            | "native_checkpoint_inspect"
            | "native_restore_plan"
            | "native_restore_staged"
            | "native_undo_staged"
            | "native_receipt_undo_plan"
            | "native_exact_edit_undo"
            | "native_mixed_edit_undo"
            | "native_proven_receipt_undo"
            | "native_line_edit_undo"
            | "native_verified_file_undo"
            | "native_restore_intent_inspect"
            | "native_recover_restore"
            | "native_dry_run_import"
            | "native_dry_run_stage"
            | "native_import_session"
    ) {
        let path = PathBuf::from(required(&request, "path")?);
        let resolved = if path.try_exists()? {
            std::fs::canonicalize(&path)?
        } else {
            std::fs::canonicalize(path.parent().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "path has no parent")
            })?)?
            .join(path.file_name().unwrap())
        };
        if !resolved.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "conversion probe must stay in its declared root",
            ));
        }
        return match operation {
            "convert_root" => {
                let source = std::fs::canonicalize(required(&request, "source")?)?;
                if !source.starts_with(std::fs::canonicalize(&root)?) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "conversion source must stay in its declared root",
                    ));
                }
                Ok(
                    serde_json::to_value(kepik_core::stage_legacy_root(source, &resolved)?)
                        .map_err(io::Error::other)?,
                )
            }
            "verify_root" => Ok(
                serde_json::to_value(kepik_core::verify_native_root(resolved)?)
                    .map_err(io::Error::other)?,
            ),
            "native_restore_intent_inspect" => {
                let session = resolved.parent().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "journal path has no session directory",
                    )
                })?;
                kepik_core::inspect_native_restore_intent(session)
            }
            "native_dry_run_import" | "native_dry_run_stage" | "native_import_session" => {
                let destination = PathBuf::from(required(&request, "destination")?);
                let resolved_destination = if destination.try_exists()? {
                    std::fs::canonicalize(&destination)?
                } else {
                    std::fs::canonicalize(destination.parent().ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent")
                    })?)?
                    .join(destination.file_name().unwrap())
                };
                if !resolved_destination.starts_with(std::fs::canonicalize(&root)?) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "conversion destination must stay in its declared root",
                    ));
                }
                let value = match operation {
                    "native_dry_run_import" => serde_json::to_value(
                        kepik_core::dry_run_legacy_import(&resolved, &resolved_destination)?,
                    ),
                    "native_dry_run_stage" => serde_json::to_value(
                        kepik_core::dry_run_legacy_stage(&resolved, &resolved_destination)?,
                    ),
                    _ => serde_json::to_value(kepik_core::import_legacy(
                        &resolved,
                        &resolved_destination,
                    )?),
                };
                Ok(value.map_err(io::Error::other)?)
            }
            "native_recover_restore" => {
                let mut journal = kepik_core::NativeJournal::open(resolved)?;
                let recovery = journal.recover_native_restore()?;
                Ok(
                    json!({"recovery":recovery,"events":journal.events(),"open_turn":journal.turn_is_open()}),
                )
            }
            "native_checkpoint_inspect" => {
                let journal = kepik_core::NativeJournal::open(resolved)?;
                let id = request
                    .get("checkpoint_id")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "checkpoint_id required")
                    })?;
                Ok(serde_json::to_value(journal.inspect_checkpoint(id)?)
                    .map_err(io::Error::other)?)
            }
            "native_restore_plan"
            | "native_restore_staged"
            | "native_undo_staged"
            | "native_receipt_undo_plan"
            | "native_exact_edit_undo"
            | "native_mixed_edit_undo"
            | "native_proven_receipt_undo"
            | "native_line_edit_undo"
            | "native_verified_file_undo" => {
                let workspace = std::fs::canonicalize(required(&request, "workspace")?)?;
                if !workspace.starts_with(std::fs::canonicalize(&root)?) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "restore plan workspace must stay in corpus root",
                    ));
                }
                let mut journal = kepik_core::NativeJournal::open(resolved)?;
                if operation == "native_verified_file_undo" {
                    let report = journal.undo_verified_files_staged(&workspace)?;
                    return Ok(
                        json!({"report":report,"events":journal.events(),"open_turn":journal.turn_is_open()}),
                    );
                }
                if operation == "native_line_edit_undo" {
                    let report = journal.undo_line_edits_staged(&workspace)?;
                    return Ok(
                        json!({"report":report,"events":journal.events(),"open_turn":journal.turn_is_open()}),
                    );
                }
                if operation == "native_proven_receipt_undo" {
                    let report = journal.undo_proven_receipts_staged(&workspace)?;
                    return Ok(
                        json!({"report":report,"events":journal.events(),"open_turn":journal.turn_is_open()}),
                    );
                }
                if operation == "native_mixed_edit_undo" {
                    let report = journal.undo_mixed_edits_staged(&workspace)?;
                    return Ok(
                        json!({"report":report,"events":journal.events(),"open_turn":journal.turn_is_open()}),
                    );
                }
                if operation == "native_exact_edit_undo" {
                    let report = journal.undo_exact_edits_staged(&workspace)?;
                    return Ok(
                        json!({"report":report,"events":journal.events(),"open_turn":journal.turn_is_open()}),
                    );
                }
                if operation == "native_receipt_undo_plan" {
                    return serde_json::to_value(journal.plan_receipt_undo(&workspace)?)
                        .map_err(io::Error::other);
                }
                if operation == "native_undo_staged" {
                    let report = journal.undo_checkpointed_turn_staged(&workspace)?;
                    return Ok(
                        json!({"report":report,"events":journal.events(),"open_turn":journal.turn_is_open()}),
                    );
                }
                let id = request
                    .get("checkpoint_id")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "checkpoint_id required")
                    })?;
                if operation == "native_restore_staged" {
                    let report = journal.restore_checkpoint_staged(id, &workspace)?;
                    Ok(
                        json!({"report":report,"events":journal.events(),"open_turn":journal.turn_is_open()}),
                    )
                } else {
                    Ok(serde_json::to_value(journal.plan_restore(id, &workspace)?)
                        .map_err(io::Error::other)?)
                }
            }
            _ => {
                let journal = kepik_core::NativeJournal::open(resolved)?;
                Ok(
                    json!({"snapshot":journal.snapshot(),"recovery":kepik_core::recover_native_events(journal.events())?,"events":journal.events()}),
                )
            }
        };
    }
    if operation == "converted_project_memory" {
        let converted = PathBuf::from(required(&request, "converted_root")?);
        let project = PathBuf::from(required(&request, "project")?);
        if !std::fs::canonicalize(&converted)?.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "converted memory probe must stay in root",
            ));
        }
        let reader = kepik_core::memory::ProjectMemoryReader::open_converted(&converted, &project)?;
        return Ok(
            json!({"columns":reader.note_columns(),"notes":reader.all_notes()?,"links":reader.all_links()?}),
        );
    }
    if operation == "project_memory"
        || operation == "project_memory_search"
        || operation == "project_memory_full_search"
        || operation == "project_memory_find"
        || operation == "project_memory_as_of"
        || operation == "project_memory_top_links"
        || operation == "project_memory_recall"
        || operation == "project_memory_pinned_notes"
    {
        let database = PathBuf::from(required(&request, "database")?);
        let database = std::fs::canonicalize(database)?;
        if !database.starts_with(std::fs::canonicalize(&root)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "memory probe must stay in its declared root",
            ));
        }
        let reader = kepik_core::memory::ProjectMemoryReader::open(&database)?;
        if operation == "project_memory_pinned_notes" {
            return serde_json::to_value(reader.pinned_notes()?).map_err(io::Error::other);
        }
        if operation == "project_memory_recall" {
            let options = kepik_core::memory::recall::RecallOptions {
                now: request.get("now").and_then(Value::as_f64).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "explicit clock required")
                })?,
                decay_map: std::collections::HashMap::from([
                    ("episodic".into(), Some(72.0 * 3600.0)),
                    ("semantic".into(), Some(45.0 * 86400.0)),
                    ("procedural".into(), None),
                    ("identity".into(), None),
                ]),
                ..Default::default()
            };
            let atoms = reader
                .find_notes(None, None, i64::MAX, &[], None)?
                .iter()
                .map(memory_atom)
                .collect::<Vec<_>>();
            let context = request.get("context").and_then(Value::as_str).unwrap_or("");
            let mut calls = Vec::<String>::new();
            let clock = options.now;
            let items = kepik_core::memory::recall::recall_with_expansion(
                required(&request, "query")?,
                &atoms,
                &[],
                context,
                kepik_core::memory::recall::RecallLimits {
                    max_items: request
                        .get("max_items")
                        .and_then(Value::as_u64)
                        .unwrap_or(6) as usize,
                    token_budget: request
                        .get("token_budget")
                        .and_then(Value::as_u64)
                        .unwrap_or(800) as usize,
                },
                options,
                |id| {
                    calls.push(id.to_owned());
                    Ok(reader.top_links(id, 1)?.iter().map(memory_atom).collect())
                },
            );
            let rendered = kepik_core::memory::recall::render_block(
                &items,
                kepik_core::memory::recall::DEFAULT_RECALL_HEADER,
                clock,
            )?;
            return Ok(json!({"items":items,"rendered":rendered,"expand_calls":calls}));
        }
        if operation == "project_memory_top_links" {
            return serde_json::to_value(reader.top_links(
                required(&request, "note_id")?,
                request.get("per").and_then(Value::as_i64).unwrap_or(1),
            )?)
            .map_err(io::Error::other);
        }
        if operation == "project_memory_find" || operation == "project_memory_as_of" {
            let statuses = match request.get("statuses") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(values)) => values
                    .iter()
                    .map(|value| {
                        value.as_str().ok_or_else(|| {
                            io::Error::new(io::ErrorKind::InvalidInput, "status must be a string")
                        })
                    })
                    .collect::<io::Result<Vec<_>>>()?,
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "statuses must be an array",
                    ))
                }
            };
            let as_of = request.get("as_of").and_then(Value::as_f64);
            if operation == "project_memory_as_of" && as_of.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "as_of required",
                ));
            }
            return serde_json::to_value(reader.find_notes(
                request.get("topic").and_then(Value::as_str),
                request.get("key").and_then(Value::as_str),
                request.get("limit").and_then(Value::as_i64).unwrap_or(50),
                &statuses,
                as_of,
            )?)
            .map_err(io::Error::other);
        }
        if operation == "project_memory_search" {
            let options = kepik_core::memory::recall::RecallOptions {
                now: request.get("now").and_then(Value::as_f64).unwrap_or(0.0),
                half_life_s: Some(7.0 * 86400.0),
                recency_weight: 0.1,
                decay_map: std::collections::HashMap::from([
                    ("episodic".into(), Some(72.0 * 3600.0)),
                    ("semantic".into(), Some(45.0 * 86400.0)),
                    ("procedural".into(), None),
                    ("identity".into(), None),
                ]),
                ..Default::default()
            };
            return serde_json::to_value(
                reader.search_active_notes(
                    required(&request, "query")?,
                    request
                        .get("max_results")
                        .and_then(Value::as_u64)
                        .unwrap_or(20) as usize,
                    options,
                )?,
            )
            .map_err(io::Error::other);
        }
        if operation == "project_memory_full_search" {
            let options = kepik_core::memory::recall::RecallOptions {
                now: request.get("now").and_then(Value::as_f64).unwrap_or(0.0),
                half_life_s: Some(7.0 * 86400.0),
                recency_weight: 0.1,
                decay_map: std::collections::HashMap::from([
                    ("episodic".into(), Some(72.0 * 3600.0)),
                    ("semantic".into(), Some(45.0 * 86400.0)),
                    ("procedural".into(), None),
                    ("identity".into(), None),
                ]),
                ..Default::default()
            };
            return serde_json::to_value(
                reader.search_project_memory(
                    required(&request, "query")?,
                    request
                        .get("max_results")
                        .and_then(Value::as_u64)
                        .unwrap_or(20) as usize,
                    options,
                )?,
            )
            .map_err(io::Error::other);
        }
        return Ok(
            json!({"columns":reader.note_columns(),"notes":reader.all_notes()?,"links":reader.all_links()?}),
        );
    }
    if operation == "project_memory_namespace" {
        let home = PathBuf::from(required(&request, "home")?);
        let cwd = PathBuf::from(required(&request, "cwd")?);
        if !home.is_absolute() || !cwd.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "absolute home/cwd required",
            ));
        }
        return serde_json::to_value(
            kepik_core::memory::project_reader::inspect_project_memory_namespace(&home, &cwd)?,
        )
        .map_err(io::Error::other);
    }
    if operation == "project_memory_render" {
        let hits: Vec<kepik_core::memory::project_reader::ProjectMemoryHit> =
            serde_json::from_value(
                request
                    .get("hits")
                    .cloned()
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "hits required"))?,
            )
            .map_err(io::Error::other)?;
        return Ok(Value::String(
            kepik_core::memory::project_reader::render_project_memory_search(
                &hits,
                request
                    .get("max_results")
                    .and_then(Value::as_u64)
                    .unwrap_or(20) as usize,
            ),
        ));
    }
    let mut journal = Journal::open_existing(&root, session)?;
    match operation {
        "read" => snapshot(&journal),
        "emit" => {
            let kind = required(&request, "kind")?;
            journal.emit(
                kind,
                request.get("fields").cloned().unwrap_or_else(|| json!({})),
            )?;
            snapshot(&journal)
        }
        "writer" => {
            let count = request.get("count").and_then(Value::as_u64).unwrap_or(0);
            let writer = required(&request, "writer")?;
            for index in 0..count {
                journal.emit("writer_fact", json!({"writer":writer,"index":index}))?;
            }
            snapshot(&journal)
        }
        "scratch" => {
            let content = required(&request, "content")?;
            let first = journal.offload("t100", content)?;
            let second = journal.offload("t2", content)?;
            Ok(
                json!({"first":first.file_name().unwrap().to_string_lossy(),"second":second.file_name().unwrap().to_string_lossy(),"bytes":std::fs::read(first)?}),
            )
        }
        "checkpoint" => {
            let files = request
                .get("files")
                .and_then(Value::as_array)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "files required"))?;
            let paths = files
                .iter()
                .map(|value| {
                    value.as_str().map(PathBuf::from).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "file path must be text")
                    })
                })
                .collect::<io::Result<Vec<_>>>()?;
            let cwd = PathBuf::from(required(&request, "cwd")?);
            let id = journal.checkpoint(&paths, Some(&cwd))?;
            let inspection = journal.inspect_checkpoint(id)?;
            Ok(json!({"id":id,"manifest":inspection.manifest,"restorable":inspection.restorable}))
        }
        "restore" => {
            let id = request
                .get("checkpoint")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "checkpoint required")
                })?;
            let cwd = PathBuf::from(required(&request, "cwd")?);
            let report = journal.restore_checkpoint(id, &cwd)?;
            Ok(json!({
                "operation_id": report.operation_id,
                "checkpoint_id": report.checkpoint_id,
                "cut_event_n": report.cut_event_n,
                "restored": report.restored,
                "deleted": report.deleted,
                "archived_events": report.archived_events,
            }))
        }
        "recover_restore" => {
            Ok(json!({"recovery": format!("{:?}", journal.recover_restore_intent()?)}))
        }
        "fork" => {
            let child = required(&request, "child")?;
            let at = request
                .get("at_n")
                .and_then(Value::as_u64)
                .map(|n| n as usize);
            snapshot(&journal.fork(child, at)?)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unknown probe operation",
        )),
    }
}

fn snapshot(journal: &Journal) -> io::Result<Value> {
    Ok(json!({
        "events":journal.read_all()?.iter().map(|event|event.to_value()).collect::<Vec<_>>(),
        "meta":journal.meta(),
        "open_turn":journal.turn_is_open(),
        "has_torn_tail":!journal.warnings().is_empty(),
    }))
}

fn required<'a>(value: &'a Value, field: &str) -> io::Result<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("{field} required")))
}

// Development bridge only: compose existing read-only primitives against the
// real SQLite corpus. No engine, context injection or access-counter write.
fn memory_atom(row: &serde_json::Map<String, Value>) -> kepik_core::memory::recall::RecallDoc {
    let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or("");
    let number = |key: &str| row.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let integer = |key: &str, default: i32| {
        row.get(key)
            .and_then(Value::as_i64)
            .map(|value| value.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
            .unwrap_or(default)
    };
    kepik_core::memory::recall::RecallDoc {
        id: text("id").into(),
        text: text("text").into(),
        tokens: Vec::new(),
        pinned: integer("pinned", 0) != 0,
        ts: if number("last_access") != 0.0 {
            number("last_access")
        } else {
            number("created")
        },
        source: if text("source").is_empty() {
            format!("note:{}", text("id"))
        } else {
            text("source").into()
        },
        importance: integer("importance", 1),
        access_count: integer("access_count", 0),
        kind: if text("kind").is_empty() {
            "semantic".into()
        } else {
            text("kind").into()
        },
        half_life_s: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kepik_core::memory::mission_packet::{
        mission_insert_pos, MissionEnvFact, MissionSlot, MissionSources,
    };
    use kepik_core::memory::pager::PagerMessage;

    const CASES: &str =
        include_str!("../../../fixtures/context-memory/mission_packet_v1/cases.json");

    fn fixture() -> Value {
        serde_json::from_str(CASES).unwrap()
    }

    fn case(name: &str) -> Value {
        fixture()["cases"][name].clone()
    }

    /// Build a step object from a case's `inputs` (+ the recorded index
    /// snapshot), with the optional `view` array (the I1/view_in shape).
    fn step_from_case(record: &Value, available: Option<u64>, view: Option<&Value>) -> Value {
        let inputs = &record["inputs"];
        let mut step = serde_json::Map::new();
        step.insert(
            "available".to_string(),
            json!(available.unwrap_or_else(|| inputs["available"].as_u64().unwrap_or(16384))),
        );
        step.insert(
            "repo_ctx_present".to_string(),
            json!(inputs
                .get("repo_ctx_present")
                .and_then(Value::as_bool)
                .unwrap_or(false)),
        );
        if let Some(kern_md) = inputs.get("kern_md").and_then(Value::as_str) {
            step.insert("kern_md".to_string(), json!(kern_md));
        }
        let env_facts = inputs
            .get("env_facts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        step.insert("env_facts".to_string(), Value::Array(env_facts));
        step.insert(
            "env_now".to_string(),
            json!(inputs["env_now"].as_f64().unwrap_or(0.0)),
        );
        let index = record.get("index").filter(|value| !value.is_null());
        step.insert("index".to_string(), index.cloned().unwrap_or(Value::Null));
        if let Some(view) = view {
            step.insert("view".to_string(), view.clone());
        }
        Value::Object(step)
    }

    /// The R1 case's `find` answers (the DI-MP-1 source-user run needs the
    /// alpha answer the S1 recording never requested).
    fn r1_find() -> Value {
        mission_case_raw("R1_path_stem_env")["index"]["find"].clone()
    }

    fn mission_case_raw(name: &str) -> Value {
        fixture()["cases"][name].clone()
    }

    /// Drive one render case through the OP handler (the exact JSON seam the
    /// probe serves) and assert the fixture bytes.
    fn drive_render_case(name: &str) {
        let record = case(name);
        let events = record["events"].as_array().unwrap().clone();
        let mut step = step_from_case(&record, None, record.get("view_in"));
        // S1: compose the graph answers the DI-MP-1 source-user run used (the
        // recorded index only answers PYTHON's "continue"-derived calls).
        if name == "S1_continuation_cold_start" {
            step["index"]["find"] = r1_find();
        }
        let response = mission_packet_op(&events, "s1", Some(&json!([step]))).unwrap();
        let step_json = &response["steps"][0];
        let expected = &record["expected"];
        let expected_block = expected["block"].clone();
        // S1's recorded block is PYTHON's; the Rust probe block is the
        // DI-MP-1 expected block.
        let want = if name == "S1_continuation_cold_start" {
            json!(expected["intentional_difference"]["rust_expected_block"]
                .as_str()
                .unwrap())
        } else {
            expected_block
        };
        assert_eq!(
            step_json["block"],
            want.as_null().map_or(want.clone(), |_: ()| Value::Null),
            "{name}: block"
        );
        // S1: the recorded telemetry belongs to PYTHON's block; the Rust
        // DI-MP-1 block's telemetry is derived from the rust block itself
        // (the renderer path is byte-pinned by the unit tests T1/T15).
        let (want_chars, want_utf8, want_inner, want_sections, want_truncated) =
            if name == "S1_continuation_cold_start" {
                let block = want.as_str().unwrap();
                let inner = block
                    .strip_prefix("<mission-context>\n")
                    .and_then(|rest| rest.strip_suffix("\n</mission-context>"));
                (
                    json!(block.chars().count()),
                    json!(block.len()),
                    json!(inner
                        .map(|inner| inner.chars().count())
                        .unwrap_or(block.len())),
                    Value::Array(
                        block
                            .split('\n')
                            .filter(|line| line.starts_with("### "))
                            .map(|line| json!(line[4..].to_string()))
                            .collect(),
                    ),
                    json!(false),
                )
            } else {
                (
                    expected.get("chars").cloned().unwrap_or(json!(0)),
                    expected.get("utf8_bytes").cloned().unwrap_or(json!(0)),
                    expected.get("inner_chars").cloned().unwrap_or(json!(0)),
                    expected["sections"].clone(),
                    json!(expected["truncated"].as_bool().unwrap_or(false)),
                )
            };
        assert_eq!(step_json["chars"], want_chars, "{name}: chars");
        assert_eq!(step_json["utf8_bytes"], want_utf8, "{name}: utf8_bytes");
        assert_eq!(step_json["inner_chars"], want_inner, "{name}: inner_chars");
        assert_eq!(step_json["truncated"], want_truncated, "{name}: truncated");
        assert_eq!(step_json["sections"], want_sections, "{name}: sections");
        assert_eq!(
            step_json["source_n"], expected["source_n"],
            "{name}: source_n"
        );
        assert_eq!(
            response["memo_keys"], expected["memo_keys"],
            "{name}: memo_keys"
        );
        assert_eq!(
            step_json["index_errors"],
            json!(0),
            "{name}: zero index_errors"
        );
        assert_eq!(
            step_json["env_error"],
            Value::Null,
            "{name}: injected facts, no store read"
        );
        // view_out: with the rust block for S1, else the recorded bytes.
        let mut expected_view = expected["view_out"].clone();
        if name == "S1_continuation_cold_start" {
            let python_block = expected["intentional_difference"]["python_block"]
                .as_str()
                .unwrap();
            let rust_block = expected["intentional_difference"]["rust_expected_block"]
                .as_str()
                .unwrap();
            for message in expected_view.as_array_mut().unwrap() {
                if message["text"] == json!(python_block) {
                    message["text"] = json!(rust_block);
                }
            }
        }
        assert_eq!(step_json["view_out"], expected_view, "{name}: view_out");
        // The inserted seat is the FIRST occurrence of the block in the view.
        if want.as_str().is_some() {
            let position = expected_view
                .as_array()
                .unwrap()
                .iter()
                .position(|message| message["text"] == want);
            assert_eq!(
                step_json["inserted_at"],
                position.map(|p| json!(p)).unwrap_or(Value::Null),
                "{name}: inserted_at"
            );
        } else {
            assert_eq!(
                step_json["inserted_at"],
                Value::Null,
                "{name}: unchanged view"
            );
        }
    }

    // T29 (mission-packet.md §5): the probe op over every render record
    // (normalized) reproduces the fixture; zero index_errors everywhere.
    #[test]
    fn probe_mission_packet_matches_fixture() {
        let stable = [
            "R1_path_stem_env",
            "R2_turn1_repo_ctx_skips_kepik_md",
            "R3_find_caps_negative_outline",
            "R4_env_rank_top3",
            "R5_env_zero_overlap_no_parts",
            "R6_big_cap_truncation",
            "R7_cap_0",
            "R7_cap_512",
            "R7_cap_1024",
            "R7_cap_4000",
            "R7_cap_16384",
            "R7_cap_30000",
            "R7_cap_40000",
            "R12a_fail_open_index",
            "R12b_fail_open_store",
            "R13_no_parts_unchanged",
            "R14_unicode_find_truncation",
            "S1_continuation_cold_start",
            "S2_objective_fallback",
            "S3_continuation_without_objective",
        ];
        for name in stable {
            drive_render_case(name);
        }
        // Memo cases (the op's multi-step `steps` array): R9 (byte stability,
        // second step a hit with zero new work), R8 (available NOT in the
        // key), R10 (repo_ctx variants are distinct entries).
        let r9 = case("R9_memo_byte_stable");
        let r9_events = r9["events"].as_array().unwrap().clone();
        let r1 = case("R1_path_stem_env");
        let r9_step = step_from_case(
            &r1,
            Some(16384),
            Some(&r9.get("view_in").map(|v| v.clone()).unwrap_or(Value::Null)),
        );
        let response =
            mission_packet_op(&r9_events, "s1", Some(&json!([r9_step.clone(), r9_step]))).unwrap();
        assert_eq!(
            response["steps"][0]["block"],
            expected_block_string(&r9),
            "R9 step 1 block"
        );
        assert_eq!(
            response["steps"][1]["block"], response["steps"][0]["block"],
            "R9 byte-stable"
        );
        assert_eq!(
            response["steps"][1]["memo_hit"],
            json!(true),
            "R9 second step is a hit"
        );
        assert_eq!(response["memo_keys"], json!([["mission_packet", 1, false]]));

        let r8 = case("R8_memo_ignores_available");
        let r8_events = r8["events"].as_array().unwrap().clone();
        let r6 = case("R6_big_cap_truncation");
        let first = r8["first_available"].as_u64().unwrap();
        let second = r8["second_available"].as_u64().unwrap();
        let step0 = step_from_case(&r6, Some(first), None);
        let step1 = step_from_case(&r6, Some(second), None);
        let response = mission_packet_op(&r8_events, "s1", Some(&json!([step0, step1]))).unwrap();
        assert_eq!(
            response["steps"][0]["block"],
            json!(r8["expected"]["block"].as_str().unwrap()),
            "R8 A=30000 block"
        );
        assert_eq!(
            response["steps"][1]["block"], response["steps"][0]["block"],
            "R8 memo ignores available"
        );
        assert_eq!(response["steps"][1]["memo_hit"], json!(true));
        assert_eq!(
            response["steps"][0]["chars"],
            json!(6052),
            "cap 6000 + marker"
        );

        let r10 = case("R10_repo_ctx_variants");
        let r10_events = r10["events"].as_array().unwrap().clone();
        let mut plain_step = step_from_case(&r1, Some(16384), None);
        plain_step["repo_ctx_present"] = json!(false);
        let mut repo_step = plain_step.clone();
        repo_step["repo_ctx_present"] = json!(true);
        let response =
            mission_packet_op(&r10_events, "s1", Some(&json!([plain_step, repo_step]))).unwrap();
        assert_eq!(
            response["steps"][0]["block"],
            json!(r10["expected"]["plain_block"].as_str().unwrap())
        );
        assert_eq!(
            response["steps"][1]["block"],
            json!(r10["expected"]["repo_block"].as_str().unwrap())
        );
        assert_eq!(
            response["steps"][1]["memo_hit"],
            json!(false),
            "repo_ctx flip is a NEW entry"
        );
        assert_eq!(
            response["memo_keys"],
            json!([["mission_packet", 1, false], ["mission_packet", 1, true]])
        );

        // R11 (LRU): the op's one-slot-per-request shape can't append events
        // per step, so the parity drive runs over the SAME MissionSlot logic
        // with growing event windows (the op path is identical; the unit LRU
        // test in mission_packet.rs owns the policy proof).
        let r11 = case("R11_lru_eviction");
        let mut slot = MissionSlot::default();
        let mut window: Vec<Value> = Vec::new();
        let r1_data_kern = r1["inputs"]["kern_md"].as_str().unwrap().to_string();
        let r1_facts: Vec<MissionEnvFact> = r1["inputs"]["env_facts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| MissionEnvFact {
                text: row["text"].as_str().unwrap().to_string(),
                created: row["created"].as_f64().unwrap_or(0.0),
            })
            .collect();
        let snapshot = rust_snapshot_from_json(r1["index"].as_object().unwrap()).unwrap();
        let env = MissionEnvOptions {
            now: 1_700_000_000.0,
            power_law: false,
            decay_beta: 0.5,
        };
        for n in 1..=10_u64 {
            window.push(json!({"kind": "user", "n": n, "text": format!("check alpha number {n}")}));
            let sources = MissionSources {
                repo_ctx_present: false,
                kern_md: Some(&r1_data_kern),
                env_facts: &r1_facts,
                index: Some(&snapshot),
                env,
            };
            let _ = slot.render(&window, "s1", Some(&sources), 16384);
        }
        let keys = Value::Array(
            slot.keys()
                .iter()
                .map(|key| json!(["mission_packet", key.src_n, key.repo_ctx_present]))
                .collect(),
        );
        assert_eq!(keys, r11["expected"]["memo_keys"], "R11 keys 5..10 survive");

        // I1: the ten insertion shapes drive the op's view path with a warm
        // block (R1's packet) — every packet position must match.
        let i1 = case("I1_insertion_matrix");
        let packet = i1["packet"].as_str().unwrap().to_string();
        let events = i1["events"].as_array().unwrap().clone();
        let shapes = i1["cases"].as_object().unwrap();
        for (name, shape) in shapes {
            // Full R1 inputs: the packet must be RENDERED with exactly R1's
            // bytes (the I1 matrix injects that same block).
            let step = step_from_case(&r1, Some(16384), Some(&shape["view_in"]));
            let response = mission_packet_op(&events, "s1", Some(&json!([step]))).unwrap();
            let step_json = &response["steps"][0];
            assert_eq!(step_json["block"], json!(packet), "I1 {name}: block");
            assert_eq!(
                step_json["view_out"], shape["view_out"],
                "I1 {name}: view_out"
            );
        }
    }

    fn expected_block_string(record: &Value) -> Value {
        record["expected"]["block"].clone()
    }

    // The insertion helper's contract is exercized end-to-end by drive_render
    // (view_out equality); pin the empty-history guard once here.
    #[test]
    fn probe_mission_insert_pos_empty_view_unchanged() {
        assert_eq!(
            mission_insert_pos(&[], "any text"),
            None,
            "the empty-view guard (Python `if not view: return view`)"
        );
        assert!(PagerMessage::default().text.is_empty());
    }
}
