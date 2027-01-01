//! What an ended turn leaves behind: finished reports its parent never read,
//! and children that stopped with their daemon.
use super::*;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// A child of a child cannot delegate, so no chain of sessions is longer.
const MAX_DEPTH: u8 = 2;
const LOST: &str =
    "Kepik stopped while this subagent was running. Its partial work is in its own session.";

fn text<'a>(row: &'a JournalEvent, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

fn turn_start(rows: &[JournalEvent], turn: &str) -> Option<usize> {
    rows.iter()
        .rposition(|r| r.kind() == Some("turn_start") && text(r, "turn_id") == Some(turn))
}

/// First row of the work this turn belongs to, following Play links.
fn chain_start(rows: &[JournalEvent], turn: &str) -> Option<usize> {
    let mut start = turn_start(rows, turn)?;
    while let Some(earlier) =
        text(&rows[start], "continued_from_turn").and_then(|id| turn_start(&rows[..start], id))
    {
        start = earlier;
    }
    Some(start)
}

/// Finished background reports in these rows that no collection returned.
fn uncollected(rows: &[JournalEvent]) -> Vec<ToolResult> {
    let mut launched = BTreeSet::new();
    let mut reports = BTreeMap::new();
    for row in rows {
        match row.kind() {
            Some("subagent_spawn") => {
                reports.remove(text(row, "handle").unwrap_or_default());
            }
            Some("subagent_finish") => {
                if let Some((handle, report)) = finished(row) {
                    reports.insert(handle, report);
                }
            }
            Some("tool_result") if row.get("meta").is_some_and(|meta| meta["launched"] == true) => {
                launched.extend(row.get("meta").and_then(|m| m["subagent_handle"].as_str()));
            }
            Some("tool_result") if text(row, "name") == Some("wait_agent") => {
                forget(&mut reports, row);
            }
            Some("subagent_message") if text(row, "from_name") == Some("wait_agent") => {
                forget(&mut reports, row);
            }
            _ => {}
        }
    }
    reports.retain(|handle, _| launched.contains(handle));
    reports.into_values().collect()
}

fn forget(reports: &mut BTreeMap<&str, ToolResult>, row: &JournalEvent) {
    let collected: Value =
        serde_json::from_str(text(row, "text").unwrap_or_default()).unwrap_or_default();
    for report in collected["reports"].as_array().into_iter().flatten() {
        reports.remove(report["id"].as_str().unwrap_or_default());
    }
}

fn finished(row: &JournalEvent) -> Option<(&str, ToolResult)> {
    let handle = text(row, "handle")?;
    let status = match text(row, "status")? {
        "completed" => ToolStatus::Succeeded,
        "failed" => ToolStatus::Failed,
        _ => ToolStatus::Aborted,
    };
    let call = ToolCall {
        id: text(row, "call_id")?.to_owned(),
        name: "spawn".into(),
        arguments: json!({}),
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: None,
    };
    let body = [text(row, "error"), text(row, "result")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut report = ToolResult::new(
        &ToolCallEnvelope::from_provider(&call, ""),
        status,
        true,
        body,
    );
    report.meta = json!({
        "subagent_handle": handle, "name": row.get("name"),
        "child_session_id": row.get("child_session_id"),
    });
    Some((handle, report))
}

impl super::super::Engine {
    /// Reports from the work this turn continues still reach the parent.
    /// Those of the exchange before it stay readable by id, because the model
    /// still sees their launch receipts.
    pub(in crate::engine) fn restore_reports(&self, turn: &str, children: &mut Children) {
        if !self.subagents {
            return;
        }
        let rows = self.journal.evidence_events();
        let Some(start) = chain_start(&rows, turn) else {
            return;
        };
        let earlier = rows[..start]
            .iter()
            .rev()
            .find(|row| row.kind() == Some("turn_start"))
            .and_then(|row| chain_start(&rows[..start], text(row, "turn_id")?));
        if let Some(earlier) = earlier {
            children.restore(uncollected(&rows[earlier..start]), false);
        }
        children.restore(uncollected(&rows[start..]), true);
    }
}

/// Record how the children of a dead daemon ended. Without these rows every
/// client and the model would keep treating them as running. Call it only
/// while holding the turn lease of `journal`.
pub fn settle_lost_subagents(home: &Path, journal: &mut Journal) -> io::Result<()> {
    settle(home, journal, 0)
}

fn settle(home: &Path, journal: &mut Journal, depth: u8) -> io::Result<()> {
    let rows = journal.read_all()?;
    let mut lost = BTreeMap::new();
    let mut counted = BTreeMap::new();
    for row in &rows {
        let Some(handle) = text(row, "handle") else {
            continue;
        };
        match row.kind() {
            Some("subagent_spawn") => {
                lost.insert(handle, row);
            }
            Some("subagent_finish") => {
                lost.remove(handle);
                if let Some(end) = row.get("child_usage").and_then(|u| u["end"].as_u64()) {
                    counted.insert(handle, end as usize);
                }
            }
            _ => {}
        }
    }
    for (handle, spawn) in lost {
        let sid = text(spawn, "child_session_id").unwrap_or_default();
        let mut usage = None;
        if let Some(mut child) = (depth < MAX_DEPTH)
            .then(|| Journal::open_existing(home, sid).ok())
            .flatten()
        {
            settle(home, &mut child, depth + 1)?;
            if child.turn_is_open() {
                let turn = child
                    .events()
                    .iter()
                    .rev()
                    .find(|row| row.kind() == Some("turn_start"))
                    .and_then(|row| row.get("turn_id").cloned());
                child.emit(
                    "turn_end",
                    json!({"reason":"interrupted","status":"cancelled","turn_id":turn,"detail":LOST}),
                )?;
            }
            let events = child.events();
            let begin = counted.get(handle).copied().unwrap_or(0);
            let mut totals =
                super::super::observed_journal_usage(events.get(begin..).unwrap_or_default());
            totals.partial = true;
            usage = Some(json!(super::super::ChildUsage {
                begin,
                end: events.len(),
                totals
            }));
        }
        let mut finish = finish_row_with_status(
            SubagentFinishRow {
                handle: handle.to_owned(),
                result: None,
                report_path: None,
                error: Some(LOST.into()),
                requests: None,
                report_ok: Some(false),
            },
            "aborted",
        );
        for key in ["call_id", "name", "group_id", "child_session_id"] {
            if let Some(value) = spawn.get(key) {
                finish[key] = value.clone();
            }
        }
        if let Some(usage) = usage {
            finish["child_usage"] = usage;
        }
        journal.emit("subagent_finish", finish)?;
    }
    // Waiting has no effect to review, so it must not block Play.
    for id in super::super::resume::dangling_actions(&rows) {
        let action = rows
            .iter()
            .rev()
            .find(|r| r.kind() == Some("action") && text(r, "call_id") == Some(&id));
        if let Some(action) = action.filter(|r| text(r, "name") == Some("wait_agent")) {
            journal.emit(
                "tool_result",
                json!({
                    "call_id": id, "name": "wait_agent", "status": ToolStatus::Aborted,
                    "executed": true, "error_kind": ToolErrorKind::Cancelled, "meta": {},
                    "text": json!({"state":"cancelled","reports":[],"pending":[]}).to_string(),
                    "turn_id": action.get("turn_id"),
                }),
            )?;
        }
    }
    Ok(())
}
