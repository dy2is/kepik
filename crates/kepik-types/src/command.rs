//! Presentation of foreground command receipts, shared by live and replay views.
//! A process exit never attests to the contents of a file or completion of a task.
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    Failed(i32),
    Timeout,
    Exited,
}

/// A diagnostic from a failed Windows command, never an authorization or
/// evidence of the account's actual privileges. The exit status is authoritative.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowsAccessHint {
    AccessDenied,
    ElevationRequired,
    BootStoreDenied,
}

impl WindowsAccessHint {
    pub fn summary(self) -> &'static str {
        match self {
            Self::BootStoreDenied => " BCDEdit reported access denied. Reading the Windows boot store requires administrator rights. Kepik Full access does not elevate Windows privileges. Keep earlier results and report the blocked check separately.",
            Self::ElevationRequired => " The command reported that administrator rights are required. Kepik Full access does not elevate Windows privileges. Do not retry unchanged or elevate automatically.",
            Self::AccessDenied => " The command reported access denied. Check the target permissions and retain any partial results. Kepik approval does not change Windows privileges.",
        }
    }
}

/// Conditional advice only. A shell exit cannot establish which program
/// returned the code, or whether the requested files are present.
pub fn robocopy_summary(code: i32) -> Option<&'static str> {
    match code {
        3 => Some(" If Robocopy returned 3, it reports copies and extra destination entries. Check the destination before retrying."),
        1 | 2 | 4..=7 => Some(" If this code came from Robocopy, it is below its failure threshold of 8. Check the destination before retrying."),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileChecks {
    NoneRequested,
    Confirmed,
    Incomplete,
    Unavailable,
}

impl FileChecks {
    pub fn from_meta(meta: &Value) -> Self {
        match (
            meta["postcondition"].as_str(),
            meta["path_evidence"].as_array(),
        ) {
            (Some("unknown"), Some(paths)) if paths.is_empty() => Self::NoneRequested,
            (Some("landed"), Some(paths))
                if !paths.is_empty()
                    && paths
                        .iter()
                        .all(|p| p["changed"] == true && p["error"].is_null()) =>
            {
                Self::Confirmed
            }
            (Some("unknown" | "not_landed" | "landed"), Some(paths)) if !paths.is_empty() => {
                Self::Incomplete
            }
            _ => Self::Unavailable,
        }
    }
}

/// A completed process without citations has no file observation to display.
/// Preserve the reason in metadata and recognize the original verbose header
/// during replay. Never drop a nonstandard reason or an interruption warning.
pub const COMPLETED_WITHOUT_PROBES: &str =
    "no cited path probe was provided. File changes were not checked.";

pub fn exit_summary(code: i32, verdict: &str, reason: &str, unchecked: bool) -> String {
    let mut prefix = format!("[process exit code {code}, {verdict}]");
    if !reason.is_empty() && !(unchecked && reason == COMPLETED_WITHOUT_PROBES) {
        prefix.push(' ');
        prefix.push_str(reason);
    }
    prefix
}

/// A stopped command without file probes has one standard explanation.
/// Sharing its exact form lets the desktop separate machine guidance from
/// console bytes without parsing the program's untrusted output.
pub const STOP_WITHOUT_PROBES: &str =
    "no cited path probe was provided; cancellation is not proof that no effect landed";

pub fn interruption_summary(timeout_ms: Option<u128>, reason: &str) -> String {
    match timeout_ms {
        Some(ms) => format!("[process timed out after {ms} ms] Partial effects are possible. Check the target before retrying. {reason}"),
        None => format!("[process cancelled] Partial effects are possible. {reason}"),
    }
}

/// Describe one cited file without disclosing paths or file contents.
/// Missing or inconsistent evidence never establishes a change.
pub fn file_observation(
    before_present: bool,
    after_size: Option<u64>,
    changed: Option<bool>,
    error: bool,
) -> &'static str {
    match (before_present, after_size, changed) {
        _ if error => "unverified",
        (false, None, Some(false)) => "absent",
        (true, None, Some(true)) => "removed",
        (false, Some(0), Some(true)) => "created empty",
        (false, Some(_), Some(true)) => "created",
        (true, Some(0), Some(true)) => "changed to empty",
        (true, Some(_), Some(true)) => "changed",
        (true, Some(_), Some(false)) => "unchanged",
        _ => "unverified",
    }
}

/// Keep the daemon prefix and the desktop's envelope check byte-identical.
pub fn file_summary<'a>(labels: impl Iterator<Item = &'a str>) -> String {
    let labels = labels.collect::<Vec<_>>();
    if labels.is_empty() {
        return String::new();
    }
    format!(" Cited files (distinct, in order): {}.", labels.join(", "))
}

/// Check the redundant fields shared by live events and durable receipts.
/// A live event can omit the top-level copies, but they must agree if present.
pub fn process_meta(row: &Value) -> Option<&Value> {
    let meta = &row["meta"];
    (row["tool"] == "exec"
        && row["executed"] == true
        && meta["timed_out"].is_boolean()
        && meta["cancelled"].is_boolean()
        && ["exit_code", "cancelled", "timed_out"]
            .iter()
            .all(|k| row.get(*k).is_none_or(|v| v == &meta[*k])))
    .then_some(meta)
}

impl CommandOutcome {
    /// Outcome eligible for the failure ledger. A clean process exit can
    /// retire an older failure only when every requested file check passed.
    pub fn from_receipt(row: &Value) -> Option<Self> {
        let outcome = Self::from_process(row)?;
        if outcome == Self::Exited
            && !matches!(
                FileChecks::from_meta(&row["meta"]),
                FileChecks::Confirmed | FileChecks::NoneRequested
            )
        {
            return None;
        }
        Some(outcome)
    }

    /// The observed process result, independently of any requested file
    /// checks. Callers establish the receipt identity. Ignore console text.
    pub fn from_process(row: &Value) -> Option<Self> {
        let meta = process_meta(row)?;
        if meta["cancelled_after_action"] == true
            || meta["supervision_failed"] == true
            || meta["idempotent_replay"] == true
            || meta["benign_exit"] == true
        {
            return None;
        }
        let status = row["status"].as_str()?;
        // A deadline cancels the supervised process tree too. Its final OS
        // code describes termination, not a result produced by the command.
        if meta["timed_out"] == true {
            return (row["error_kind"] == "timeout"
                && matches!(status, "failed" | "uncertain" | "aborted"))
            .then_some(Self::Timeout);
        }
        if meta["cancelled"] == true {
            return None;
        }
        let code = i32::try_from(meta["exit_code"].as_i64()?).ok()?;
        // Older runtimes marked an unverified file postcondition as
        // uncertain even when the process itself returned an exit code.
        let legacy = status == "uncertain"
            && row["error_kind"] == "uncertain"
            && meta["postcondition"] == "unknown";
        if code != 0 {
            return (legacy || status == "failed").then_some(Self::Failed(code));
        }
        (legacy || (status == "succeeded" && row["error_kind"].is_null())).then_some(Self::Exited)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Failure {
    /// Index supplied by the caller, e.g. a transcript row or journal position.
    pub at: usize,
    pub count: usize,
    pub outcome: CommandOutcome,
}

/// Fold one turn in receipt order. Display truncation, whitespace inside
/// strings, timeout budgets and file probes must never define identity.
pub fn failures<'a>(
    commands: impl IntoIterator<Item = (usize, &'a str, CommandOutcome)>,
) -> Vec<Failure> {
    let mut pending = HashMap::<&str, Failure>::new();
    for (at, command, outcome) in commands {
        if command.is_empty() {
            continue;
        }
        if outcome == CommandOutcome::Exited {
            pending.remove(command);
        } else {
            let count = pending.get(command).map_or(1, |old| old.count + 1);
            pending.insert(command, Failure { at, count, outcome });
        }
    }
    let mut rows: Vec<_> = pending.into_values().collect();
    rows.sort_unstable_by_key(|row| std::cmp::Reverse(row.at));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn file_summary_keeps_citation_order_and_unknowns() {
        assert!(file_summary(std::iter::empty()).is_empty());
        let observations = [
            (false, Some(1), Some(true), false),
            (false, None, Some(false), false),
            (false, Some(0), Some(true), false),
            (true, Some(0), Some(true), false),
            (true, None, Some(true), false),
            (true, Some(1), Some(false), false),
            (true, Some(1), Some(true), false),
            (true, Some(1), Some(true), true),
            (true, Some(1), None, false),
            (false, None, Some(true), false),
        ];
        let summary = file_summary(observations.into_iter().map(
            |(before, after, changed, error)| file_observation(before, after, changed, error),
        ));
        assert_eq!(summary, " Cited files (distinct, in order): created, absent, created empty, changed to empty, removed, unchanged, changed, unverified, unverified, unverified.");
    }

    #[test]
    fn only_a_matching_exit_retires_a_failure() {
        use CommandOutcome::*;
        let cmd = "probe 'a  b'";
        let mut steps = vec![
            (1, cmd, Failed(4)),
            (2, "probe 'a b'", Exited),
            (3, cmd, Failed(17)),
            (4, "other", Timeout),
        ];
        let active = failures(steps.iter().copied());
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].at, 4);
        assert_eq!(active[1].count, 2);
        assert_eq!(active[1].outcome, Failed(17));
        steps.push((5, cmd, Exited));
        let active = failures(steps);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].outcome, Timeout);
    }

    #[test]
    fn deadline_cancellation_is_not_an_exit_or_a_user_stop() {
        let mut row = json!({"tool":"exec","executed":true,"status":"uncertain","error_kind":"timeout",
             "meta":{"exit_code":-1,"timed_out":true,"cancelled":true,"postcondition":"unknown","path_evidence":[]}});
        for status in ["uncertain", "aborted", "failed"] {
            row["status"] = json!(status);
            assert_eq!(
                CommandOutcome::from_receipt(&row),
                Some(CommandOutcome::Timeout)
            );
        }
        row["meta"]["timed_out"] = json!(false);
        row["error_kind"] = json!("cancelled");
        assert_eq!(CommandOutcome::from_receipt(&row), None);
    }

    #[test]
    fn current_and_legacy_exits_require_all_requested_checks_to_retire_a_failure() {
        for (status, error) in [
            ("succeeded", Value::Null),
            ("uncertain", json!("uncertain")),
        ] {
            let mut row = json!({"tool":"exec","executed":true,"status":status,"error_kind":error,
                "meta":{"exit_code":0,"timed_out":false,"cancelled":false,
                        "postcondition":"unknown","path_evidence":[]}});
            assert_eq!(
                CommandOutcome::from_receipt(&row),
                Some(CommandOutcome::Exited)
            );
            for evidence in [
                json!([{"changed":false}]),
                json!([{"changed":true},{"error":"unavailable"}]),
                Value::Null,
            ] {
                row["meta"]["path_evidence"] = evidence;
                assert_eq!(
                    CommandOutcome::from_process(&row),
                    Some(CommandOutcome::Exited)
                );
                assert_eq!(CommandOutcome::from_receipt(&row), None);
            }
            row["meta"]["path_evidence"] = json!([]);
            row["error_kind"] = json!("protocol");
            assert_eq!(CommandOutcome::from_process(&row), None);
        }
    }

    #[test]
    fn incomplete_evidence_cannot_clear_a_failure() {
        let e = json!({"tool":"exec","executed":true,"text":"error: exit 13","status":"uncertain",
            "error_kind":"uncertain","meta":{"exit_code":0,"timed_out":false,"cancelled":false,
            "postcondition":"unknown","path_evidence":[]}});
        assert_eq!(
            CommandOutcome::from_receipt(&e),
            Some(CommandOutcome::Exited)
        );
        for (key, value) in [
            ("cancelled", json!(true)),
            ("cancelled_after_action", json!(true)),
            ("supervision_failed", json!(true)),
            ("idempotent_replay", json!(true)),
            ("benign_exit", json!(true)),
            ("path_evidence", json!([{"changed":false}])),
            ("timed_out", Value::Null),
            ("exit_code", Value::Null),
        ] {
            let mut bad = e.clone();
            bad["meta"][key] = value;
            assert_eq!(CommandOutcome::from_receipt(&bad), None, "{key}");
        }
        for (key, value) in [
            ("executed", json!(false)),
            ("exit_code", json!(1)),
            ("status", json!("slate")),
            ("error_kind", json!("protocol")),
        ] {
            let mut bad = e.clone();
            bad[key] = value;
            assert_eq!(CommandOutcome::from_receipt(&bad), None, "{key}");
        }
    }
}
