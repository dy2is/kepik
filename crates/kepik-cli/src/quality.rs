//! `kepik-cli quality classify|report` — a deterministic classifier proposal
//! and a read-only journal fold.
//!
//! Neither command is a gate authority and neither writes a verdict:
//!
//! - `classify` is a pure function over a unified diff, marked
//!   `authority:"proposal"`. The operator-sealed workflow gate, not this
//!   binary, classifies lanes.
//! - `report` folds the durable `quality_plan`/`quality_verdict` rows into
//!   `kepik.quality.session-report/1` (`authority:"journal_fold"`). It is not
//!   the workflow gate's `kepik.quality.report/1`, and a session with no
//!   quality rows is `legacy_no_policy` or `off_no_policy`, never `Pass`.

use kepik_core::quality::schema::{QUALITY_CLASSIFY_SCHEMA, QUALITY_SESSION_REPORT_SCHEMA};
use kepik_core::quality::{
    classify_diff, fold_session_evidence, is_quality_kind, CheckReceipt, VerdictRow,
    CLASSIFIER_VERSION, QUALITY_POLICY_VERSION,
};
use kepik_core::Journal;
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use crate::output::{out, outln};

const QUALITY_HELP: &str = "Quality policy (read-only):\n  quality classify --diff <path|-> [--json]\n    Deterministic proposal tier for a unified diff; never the gate's authority.\n  quality report --session <id> [--kepik-home <root>] [--workspace <root>]\n                 [--mode off|auto|quick|thorough] [--out <absolute path>] [--json]\n    Read-only fold of quality journal rows (session-report/1). --out must be\n    outside the workspace root (explicit, else the cwd's git root).\n";

/// Dispatch `kepik-cli quality ...`.
pub fn run(args: &mut impl Iterator<Item = String>) -> io::Result<()> {
    match args.next().as_deref() {
        Some("classify") => classify(args),
        Some("report") => report(args),
        Some("--help" | "-h") => {
            out!("{QUALITY_HELP}");
            Ok(())
        }
        Some(other) => Err(usage_error(format!("unknown quality subcommand: {other}"))),
        None => Err(usage_error("missing quality subcommand")),
    }
}

fn classify(args: &mut impl Iterator<Item = String>) -> io::Result<()> {
    let mut diff_path: Option<String> = None;
    let mut json_output = false;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--diff" => {
                diff_path = Some(
                    args.next()
                        .ok_or_else(|| usage_error("missing --diff value"))?,
                );
            }
            "--json" => json_output = true,
            "--help" | "-h" => {
                out!("{QUALITY_HELP}");
                return Ok(());
            }
            other => {
                return Err(usage_error(format!("unexpected argument: {other}")));
            }
        }
    }
    let diff_path = diff_path.ok_or_else(|| usage_error("missing --diff <path|->"))?;
    let diff = read_diff(&diff_path)?;
    if !looks_like_diff(&diff) {
        return Err(usage_error(
            "invalid diff: expected unified diff file headers",
        ));
    }
    let decision = classify_diff(&diff);
    let report = json!({
        "schema": QUALITY_CLASSIFY_SCHEMA,
        "authority": "proposal",
        "tier": decision.tier,
        "reasons": decision.reasons,
        "provisional": decision.provisional,
        "forced": decision.forced,
        "process_level": decision.process_level,
        "classifier_version": CLASSIFIER_VERSION,
        "policy_version": QUALITY_POLICY_VERSION,
        "inputs_hash": decision.inputs_hash,
    });
    if json_output {
        outln!("{}", to_json_line(&report)?);
    } else {
        outln!("tier: {}", decision.tier.as_str());
        outln!("provisional: {}", decision.provisional);
        outln!("reasons: {}", decision.reasons.join(", "));
        outln!("authority: proposal (not the workflow gate)");
    }
    Ok(())
}

fn read_diff(path: &str) -> io::Result<String> {
    if path == "-" {
        let mut text = String::new();
        io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| usage_error(format!("cannot read diff from stdin: {error}")))?;
        Ok(text)
    } else {
        fs::read_to_string(path).map_err(|error| usage_error(format!("cannot read diff: {error}")))
    }
}

fn looks_like_diff(text: &str) -> bool {
    text.lines()
        .any(|line| line.starts_with("+++ ") || line.starts_with("diff --git "))
}

fn report(args: &mut impl Iterator<Item = String>) -> io::Result<()> {
    let mut session: Option<String> = None;
    let mut kepik_home: Option<PathBuf> = None;
    let mut mode: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut workspace: Option<PathBuf> = None;
    let mut json_output = false;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--session" => {
                session = Some(
                    args.next()
                        .ok_or_else(|| usage_error("missing --session value"))?,
                );
            }
            "--kepik-home" => {
                kepik_home = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --kepik-home value"))?,
                ));
            }
            "--workspace" => {
                workspace = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --workspace value"))?,
                ));
            }
            "--mode" => {
                let value = args
                    .next()
                    .ok_or_else(|| usage_error("missing --mode value"))?;
                if !matches!(value.as_str(), "off" | "auto" | "quick" | "thorough") {
                    return Err(usage_error(
                        "--mode must be one of: off, auto, quick, thorough",
                    ));
                }
                mode = Some(value);
            }
            "--out" => {
                out = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| usage_error("missing --out value"))?,
                ));
            }
            "--json" => json_output = true,
            "--help" | "-h" => {
                out!("{QUALITY_HELP}");
                return Ok(());
            }
            other => {
                return Err(usage_error(format!("unexpected argument: {other}")));
            }
        }
    }
    let session = session.ok_or_else(|| usage_error("missing --session <id>"))?;
    let home = match kepik_home {
        Some(home) => home,
        None => default_kepik_home()?,
    };
    if !home.is_absolute() {
        return Err(usage_error("--kepik-home must be an absolute path"));
    }
    let journal = open_session(&home, &session)?;
    let events = journal
        .read_all()
        .map_err(|error| usage_error(format!("cannot read journal: {error}")))?;
    let report = fold_report(&session, &events, mode.as_deref());
    let text = to_json_line(&report)?;
    if let Some(out) = out {
        validate_out_path(&out, workspace.as_deref())?;
        write_atomic(&out, format!("{text}\n").as_bytes())?;
    }
    if json_output {
        outln!("{text}");
    } else {
        outln!("session: {session}");
        outln!(
            "effective: {}",
            report["effective"].as_str().unwrap_or("unknown")
        );
        outln!(
            "planned_tier: {}",
            report["planned_tier"].as_str().unwrap_or("none")
        );
        outln!("verdict: {}", report["verdict"].as_str().unwrap_or("none"));
        outln!("authority: journal_fold (not the workflow gate)");
    }
    Ok(())
}

/// Open a session journal without following a symlinked session directory.
/// The session directory must be a real child of `<kepik_home>/sessions`; the
/// final `events.jsonl` component keeps its own `O_NOFOLLOW` open.
fn open_session(home: &Path, session: &str) -> io::Result<Journal> {
    let sessions = home.join("sessions");
    let canonical_sessions = fs::canonicalize(&sessions)
        .map_err(|error| usage_error(format!("cannot read sessions root: {error}")))?;
    let session_dir = sessions.join(session);
    let metadata = fs::symlink_metadata(&session_dir)
        .map_err(|error| usage_error(format!("cannot read session: {error}")))?;
    if metadata.file_type().is_symlink() {
        return Err(usage_error(
            "refusing a symlinked session directory; the report reads only a real session under the sessions root",
        ));
    }
    let canonical_session = fs::canonicalize(&session_dir)
        .map_err(|error| usage_error(format!("cannot resolve session: {error}")))?;
    if !canonical_session.starts_with(&canonical_sessions) {
        return Err(usage_error(
            "session directory resolves outside the sessions root",
        ));
    }
    Journal::open_existing(home, session)
        .map_err(|error| usage_error(format!("cannot read journal: {error}")))
}

/// Fold the durable quality rows into the stable `session-report/1` document.
/// This is a read-only projection: no row is written and no classifier runs.
/// Verdict rows are parsed with the same durable-row parser the engine's done
/// guard uses; the report never makes an allow decision.
pub(crate) fn fold_report(
    session_id: &str,
    events: &[kepik_core::journal::JournalEvent],
    mode: Option<&str>,
) -> Value {
    let plans = events
        .iter()
        .filter(|event| event.kind() == Some("quality_plan"))
        .collect::<Vec<_>>();
    let verdicts = events
        .iter()
        .filter(|event| event.kind() == Some("quality_verdict"))
        .collect::<Vec<_>>();
    let checks = events
        .iter()
        .filter(|event| event.kind() == Some("quality_check"))
        .collect::<Vec<_>>();
    let latest_plan = plans.last().copied();
    // Parse every verdict row with the engine's durable-row parser. The
    // headline fields come from the parsed row, so a malformed
    // `verdict:"pass"` row can never headline `effective: pass`.
    let parsed_verdicts = verdicts
        .iter()
        .map(|event| (*event, VerdictRow::from_journal_event(event)))
        .collect::<Vec<_>>();
    let latest_verdict = parsed_verdicts.last();
    let latest_row = latest_verdict.and_then(|(_, parsed)| parsed.as_ref().ok());
    let latest_malformed = matches!(latest_verdict, Some((_, Err(_))));

    let planned_tier = latest_plan
        .and_then(|event| event.get("tier"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let effective_tier = latest_row
        .map(|row| row.tier.as_str().to_owned())
        .or_else(|| planned_tier.clone());
    let verdict = latest_row.map(|row| row.kind.as_str().to_owned());
    let effective = if plans.is_empty() && verdicts.is_empty() {
        if mode == Some("off") {
            "off_no_policy".to_owned()
        } else {
            "legacy_no_policy".to_owned()
        }
    } else if latest_malformed {
        "unstable_evidence".to_owned()
    } else {
        verdict.clone().unwrap_or_else(|| "no_verdict".to_owned())
    };
    let mode = latest_plan
        .and_then(|event| event.get("mode"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| mode.map(str::to_owned));
    let policy_version = latest_plan
        .and_then(|event| event.get("policy_version"))
        .and_then(Value::as_u64)
        .or_else(|| {
            latest_verdict
                .and_then(|(event, _)| event.get("policy_version"))
                .and_then(Value::as_u64)
        })
        .map(Value::from)
        .unwrap_or(Value::Null);

    let verdicts = parsed_verdicts
        .iter()
        .map(|(event, parsed)| match parsed {
            Ok(row) => {
                let mut item = json!({
                    "turn_id": row.turn_id,
                    "verdict": row.kind.as_str(),
                    "tier": row.tier,
                    "verdict_hash": row.verdict_hash,
                    "policy_version": row.policy_version,
                });
                if let Some(reason) = event.get("reason") {
                    item["reason"] = reason.clone();
                }
                item
            }
            // A report still reports a malformed row, but never dresses it as
            // a well-formed verdict.
            Err(_) => json!({
                "turn_id": event.get("turn_id").cloned().unwrap_or(Value::Null),
                "verdict": event.get("verdict").cloned().unwrap_or(Value::Null),
                "tier": event.get("tier").cloned().unwrap_or(Value::Null),
                "verdict_hash": event.get("verdict_hash").cloned().unwrap_or(Value::Null),
                "malformed": true,
            }),
        })
        .collect::<Vec<_>>();
    let evidence = fold_session_evidence(events);
    let checks = checks
        .iter()
        .map(|event| {
            let mut item = json!({
                "turn_id": event.get("turn_id").cloned().unwrap_or(Value::Null),
                "check": event.get("check").cloned().unwrap_or(Value::Null),
                "status": event.get("status").cloned().unwrap_or(Value::Null),
            });
            if let Ok(receipt) = CheckReceipt::from_journal_event(event) {
                item["check_id"] = json!(receipt.check_id);
                item["command"] = json!(receipt.command);
                item["exit_code"] = json!(receipt.exit_code);
                item["collected_count"] = json!(receipt.collected_count);
                item["change_set_sha256"] = json!(receipt.change_set_sha256);
                item["authoritative_exit_status"] = json!(receipt.authoritative_exit_status);
                item["fresh"] = json!(receipt.is_fresh_for(&evidence.change_set));
            }
            item
        })
        .collect::<Vec<_>>();
    let usage = fold_usage(events);
    let verdict_hash = latest_row
        .map(|row| Value::from(row.verdict_hash.clone()))
        .unwrap_or(Value::Null);

    json!({
        "schema": QUALITY_SESSION_REPORT_SCHEMA,
        "producer": "engine_cli",
        "authority": "journal_fold",
        "session_id": session_id,
        "policy_version": policy_version,
        "mode": mode,
        "planned_tier": planned_tier,
        "effective_tier": effective_tier,
        "effective": effective,
        "verdict": verdict,
        "verdicts": verdicts,
        "checks": checks,
        "change_set": {
            "change_set_sha256": evidence.change_set.change_set_sha256,
            "touched_paths": evidence.change_set.touched_paths(),
            "uncertain_paths": evidence.change_set.uncertain_paths,
            "protected_touches": evidence.change_set.protected_touches,
        },
        "completion_evidence": evidence.completion_verdict,
        "usage": usage,
        "verdict_hash": verdict_hash,
        "event_count": events.len(),
        "quality_event_count": events
            .iter()
            .filter(|event| event.kind().is_some_and(is_quality_kind))
            .count(),
    })
}

fn fold_usage(events: &[kepik_core::journal::JournalEvent]) -> Value {
    let reviews = events
        .iter()
        .filter(|event| event.kind() == Some("review"))
        .collect::<Vec<_>>();
    let calls = reviews.len() as u64;
    let mut input_tokens = 0_u64;
    let mut output_tokens = 0_u64;
    let mut missing = 0_u64;
    for event in &reviews {
        match event.get("usage") {
            Some(usage) => {
                input_tokens = input_tokens.saturating_add(
                    usage
                        .get("input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                );
                output_tokens = output_tokens.saturating_add(
                    usage
                        .get("output_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                );
                // The engine always writes the object; it encodes missing
                // provider usage as `source:"estimated"` and (forward
                // compatible) a nonzero `missing_calls`. Missing usage is a
                // source fact, not a row-shape fact.
                if usage.get("source").and_then(Value::as_str) == Some("estimated")
                    || usage
                        .get("missing_calls")
                        .and_then(Value::as_u64)
                        .is_some_and(|count| count > 0)
                {
                    missing += 1;
                }
            }
            None => missing += 1,
        }
    }
    json!({
        "calls": calls,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "source": "journal",
        "usage_missing_rate": (calls > 0).then(|| missing as f64 / calls as f64),
    })
}

fn default_kepik_home() -> io::Result<PathBuf> {
    if let Some(raw) = env::var_os("KEPIK_HOME") {
        let root = PathBuf::from(raw);
        if root.as_os_str().is_empty() || !root.is_absolute() {
            return Err(usage_error("KEPIK_HOME must be a non-empty absolute path"));
        }
        return Ok(root);
    }
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or_else(|| usage_error("an absolute HOME is required to resolve KEPIK_HOME"))?;
    Ok(home.join(".kepik"))
}

/// The report may be written only outside the workspace/candidate, so it can
/// never be committed or confused with the workflow gate's in-tree evidence.
/// The check uses an explicit `--workspace` root when given, otherwise the git
/// root of the current directory (falling back to the current directory), and
/// canonicalizes the out-path parent AND the resolved target. A final-component
/// symlink is refused outright: following it would allow the check, while the
/// atomic rename would replace the link with a file inside the workspace.
pub(crate) fn validate_out_path(path: &Path, workspace: Option<&Path>) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(usage_error("--out must be an absolute path"));
    }
    let root = workspace_root(workspace)?;
    let resolved = resolve_target(path)?;
    if resolved.starts_with(&root) {
        return Err(usage_error(
            "--out must be outside the workspace/candidate root",
        ));
    }
    Ok(())
}

fn workspace_root(explicit: Option<&Path>) -> io::Result<PathBuf> {
    if let Some(root) = explicit {
        return fs::canonicalize(root)
            .map_err(|error| usage_error(format!("--workspace is not readable: {error}")));
    }
    let cwd = fs::canonicalize(env::current_dir()?)?;
    Ok(git_root(&cwd).unwrap_or(cwd))
}

fn git_root(start: &Path) -> Option<PathBuf> {
    let mut current = Some(start);
    while let Some(directory) = current {
        if directory.join(".git").exists() {
            return Some(directory.to_path_buf());
        }
        current = directory.parent();
    }
    None
}

fn resolve_target(path: &Path) -> io::Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| usage_error("--out must name a file"))?;
    let name = path
        .file_name()
        .ok_or_else(|| usage_error("--out must name a file"))?;
    let canonical_parent = fs::canonicalize(parent)
        .map_err(|error| usage_error(format!("--out parent is not readable: {error}")))?;
    let target = canonical_parent.join(name);
    // Refuse a final-component symlink. Canonicalizing it would follow the
    // link, and the atomic rename would then replace the link with the report
    // at a path that may sit inside the workspace the caller tried to avoid.
    match fs::symlink_metadata(&target) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(usage_error(
            "--out must not be a symlink; name the real file outside the workspace",
        )),
        Ok(_) => fs::canonicalize(&target)
            .map_err(|error| usage_error(format!("--out target cannot be resolved: {error}"))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(target),
        Err(error) => Err(usage_error(format!(
            "--out target cannot be inspected: {error}"
        ))),
    }
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| usage_error("--out must name a file"))?;
    let name = path
        .file_name()
        .ok_or_else(|| usage_error("--out must name a file"))?;
    let temporary = parent.join(format!(
        ".{}.tmp.{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn to_json_line(value: &Value) -> io::Result<String> {
    serde_json::to_string(value).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

fn usage_error(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kepik_core::journal::JournalEvent;

    fn event(kind: &str, fields: Value) -> JournalEvent {
        let mut fields = fields.as_object().cloned().unwrap_or_default();
        fields.insert("kind".into(), Value::String(kind.into()));
        fields.insert("n".into(), json!(0));
        fields.insert("ts".into(), json!(0));
        JournalEvent { fields }
    }

    fn plan(tier: &str, mode: &str) -> JournalEvent {
        event(
            "quality_plan",
            json!({
                "schema": "kepik.quality.plan/1",
                "turn_id": "t1",
                "tier": tier,
                "process_level": tier,
                "mode": mode,
                "policy_version": QUALITY_POLICY_VERSION,
            }),
        )
    }

    fn verdict(kind: &str, tier: &str, reason: &str) -> JournalEvent {
        event(
            "quality_verdict",
            json!({
                "schema": "kepik.quality.verdict/1",
                "task_id": "s1",
                "turn_id": "t1",
                "epoch_id": Value::Null,
                "attempt": 0,
                "verdict": kind,
                "tier": tier,
                "planned_tier": tier,
                "process_level": tier,
                "change_set_hash": kepik_core::quality::EMPTY_CHANGE_SET_HASH,
                "obligations": [],
                "receipts": [],
                "reasons": [reason],
                "review_depth": "none",
                "review_deferred": true,
                "reason": reason,
                "verdict_hash": "abc",
                "policy_version": QUALITY_POLICY_VERSION,
                "classifier_version": 1,
            }),
        )
    }

    #[test]
    fn legacy_session_reports_null_policy_version() {
        let events = vec![
            event("meta", json!({})),
            event("user", json!({"text": "hello"})),
            event("assistant", json!({"text": "hi"})),
            event("turn_end", json!({"reason": "done"})),
        ];
        let report = fold_report("s1", &events, None);
        assert_eq!(report["effective"], "legacy_no_policy");
        assert_eq!(
            report["policy_version"],
            Value::Null,
            "a legacy session has no policy version to report"
        );
    }

    #[test]
    fn legacy_session_is_no_policy() {
        let events = vec![
            event("meta", json!({})),
            event("user", json!({"text": "hello"})),
            event("assistant", json!({"text": "hi"})),
            event("turn_end", json!({"reason": "done"})),
        ];
        let report = fold_report("s1", &events, None);
        assert_eq!(report["schema"], QUALITY_SESSION_REPORT_SCHEMA);
        assert_eq!(report["authority"], "journal_fold");
        assert_eq!(report["producer"], "engine_cli");
        assert_eq!(report["effective"], "legacy_no_policy");
        assert_eq!(report["verdict"], Value::Null);
        assert_eq!(report["planned_tier"], Value::Null);
        assert_eq!(report["verdict_hash"], Value::Null);
        assert_eq!(report["quality_event_count"], 0);
        assert_ne!(report["effective"], "pass");
    }

    #[test]
    fn off_mode_with_no_rows_is_off_no_policy() {
        let report = fold_report("s1", &[], Some("off"));
        assert_eq!(report["effective"], "off_no_policy");
        assert_eq!(report["mode"], "off");
        assert_eq!(report["verdict"], Value::Null);
    }

    #[test]
    fn report_folds_plan_and_verdict_rows() {
        let events = vec![
            plan("t2", "auto"),
            verdict("unverified", "t2", "checks_unavailable"),
        ];
        let report = fold_report("s1", &events, None);
        assert_eq!(report["mode"], "auto");
        assert_eq!(report["planned_tier"], "t2");
        assert_eq!(report["effective_tier"], "t2");
        assert_eq!(report["effective"], "unverified");
        assert_eq!(report["verdict"], "unverified");
        assert_eq!(report["verdict_hash"], "abc");
        assert_eq!(report["verdicts"].as_array().unwrap().len(), 1);
        assert_eq!(report["quality_event_count"], 2);
    }

    #[test]
    fn plan_without_verdict_is_not_pass() {
        let report = fold_report("s1", &[plan("t2", "auto")], None);
        assert_eq!(report["effective"], "no_verdict");
        assert_eq!(report["verdict"], Value::Null);
    }

    #[test]
    fn session_report_is_not_gate_report() {
        let report = fold_report("s1", &[], None);
        assert_eq!(report["schema"], "kepik.quality.session-report/1");
        assert_ne!(report["schema"], "kepik.quality.report/1");
        assert_eq!(report["authority"], "journal_fold");
    }

    #[test]
    fn usage_fold_counts_review_rows() {
        // The rows are the shape the engine actually writes: a usage object
        // whose source is either `provider` or `estimated`.
        let events = vec![
            event(
                "review",
                json!({
                    "usage": {
                        "calls": 1,
                        "input_tokens": 10,
                        "output_tokens": 4,
                        "source": "provider",
                    }
                }),
            ),
            event(
                "review",
                json!({
                    "usage": {
                        "calls": 1,
                        "input_tokens": 0,
                        "output_tokens": 0,
                        "source": "estimated",
                    }
                }),
            ),
        ];
        let usage = fold_usage(&events);
        assert_eq!(usage["calls"], 2);
        assert_eq!(usage["input_tokens"], 10);
        assert_eq!(usage["output_tokens"], 4);
        assert_eq!(usage["usage_missing_rate"], 0.5);
    }

    #[test]
    fn usage_missing_rate_counts_estimated() {
        // The engine writes `source:"estimated"` when the provider omitted
        // usage; the report must count that row as missing (a billed review
        // with no token report is not "present").
        let provider = vec![event(
            "review",
            json!({
                "usage": {
                    "calls": 1,
                    "input_tokens": 10,
                    "output_tokens": 4,
                    "source": "provider",
                }
            }),
        )];
        assert_eq!(fold_usage(&provider)["usage_missing_rate"], 0.0);

        let estimated = vec![event(
            "review",
            json!({
                "usage": {
                    "calls": 1,
                    "input_tokens": 0,
                    "output_tokens": 0,
                    "source": "estimated",
                    "missing_calls": 1,
                }
            }),
        )];
        assert_eq!(fold_usage(&estimated)["usage_missing_rate"], 1.0);

        let absent = vec![event("review", json!({}))];
        assert_eq!(fold_usage(&absent)["usage_missing_rate"], 1.0);
        let none = fold_usage(&[]);
        assert_eq!(none["calls"], 0);
        assert_eq!(none["usage_missing_rate"], Value::Null);
    }

    #[test]
    fn diff_validation_rejects_prose() {
        assert!(!looks_like_diff("this is not a diff"));
        assert!(looks_like_diff(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n"
        ));
        assert!(looks_like_diff("--- a/a.rs\n+++ b/a.rs\n"));
    }

    #[test]
    fn report_folds_change_set_protected_touches_and_check_freshness() {
        let mut events = vec![
            plan("t2", "auto"),
            event(
                "action",
                json!({
                    "call_id": "c1",
                    "tool": "edit",
                    "arguments": {"path": "crates/kepik-core/tests/anti_slop_register.rs", "old_str": "a", "new_str": "b"},
                    "executed": false,
                }),
            ),
            event(
                "tool_result",
                json!({
                    "call_id": "c1",
                    "tool": "edit",
                    "status": "succeeded",
                    "executed": true,
                    "action_id": "ev:0",
                }),
            ),
        ];
        let initial_report = fold_report("s1", &events, None);
        let digest = initial_report["change_set"]["change_set_sha256"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            initial_report["change_set"]["protected_touches"],
            json!(["crates/kepik-core/tests/anti_slop_register.rs"])
        );
        assert_eq!(initial_report["completion_evidence"]["state"], "unverified");

        events.push(event(
            "quality_check",
            json!({
                "turn_id": "t1",
                "check_id": "check:cargo-test",
                "command": "cargo test -p kepik-core --locked",
                "exit_code": 0,
                "collected_count": 5,
                "change_set_sha256": digest,
                "authoritative_exit_status": true,
                "started_at": 100,
                "finished_at": 200,
            }),
        ));
        let verified_report = fold_report("s1", &events, None);
        assert_eq!(verified_report["completion_evidence"]["state"], "verified");
        assert_eq!(verified_report["checks"][0]["fresh"], true);

        // Subsequent edit makes the earlier check receipt stale -> unverified.
        events.push(event(
            "action",
            json!({
                "call_id": "c2",
                "tool": "write",
                "arguments": {"path": "src/lib.rs", "content": "pub fn changed() {}"},
                "executed": false,
            }),
        ));
        events.push(event(
            "tool_result",
            json!({
                "call_id": "c2",
                "tool": "write",
                "status": "succeeded",
                "executed": true,
                "action_id": "ev:0",
            }),
        ));
        let stale_report = fold_report("s1", &events, None);
        assert_eq!(stale_report["completion_evidence"]["state"], "unverified");
        assert_eq!(stale_report["checks"][0]["fresh"], false);
    }

    #[test]
    fn report_blocks_completion_evidence_on_uncertain_mutation() {
        let events = vec![
            plan("t2", "auto"),
            event(
                "action",
                json!({
                    "call_id": "c1",
                    "tool": "write",
                    "arguments": {"path": "src/lib.rs", "content": "pub fn x() {}"},
                    "executed": false,
                }),
            ),
            event(
                "effect_started",
                json!({
                    "call_id": "c1",
                    "tool": "write",
                    "action_id": "ev:0",
                    "executed": true,
                }),
            ),
        ];
        let report = fold_report("s1", &events, None);
        assert_eq!(report["completion_evidence"]["state"], "blocked");
        assert_eq!(
            report["change_set"]["uncertain_paths"],
            json!(["src/lib.rs"])
        );
    }
}
