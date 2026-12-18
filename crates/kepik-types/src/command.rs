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
    /// Callers establish the receipt identity. Console output is never evidence.
    pub fn from_receipt(row: &Value) -> Option<Self> {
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
        let unknown = status == "uncertain"
            && row["error_kind"] == "uncertain"
            && meta["postcondition"] == "unknown";
        if code != 0 {
            return (unknown || status == "failed").then_some(Self::Failed(code));
        }
        // Do not clear an older failure on a partial retry, a skipped call,
        // or a command whose requested file checks did not pass.
        match FileChecks::from_meta(meta) {
            FileChecks::Confirmed if status == "succeeded" && row["error_kind"].is_null() => {
                Some(Self::Exited)
            }
            FileChecks::NoneRequested if unknown => Some(Self::Exited),
            _ => None,
        }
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
