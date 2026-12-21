//! Public, session-local checklist and notes. A supplied list is a full replacement.

use crate::journal::JournalEvent;
use crate::storage::redaction::redact_text_full;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MAX_WORKING_NOTES: usize = 24;
pub const MAX_STEP_TEXT_CHARS: usize = 240;
pub const MAX_NOTE_TEXT_CHARS: usize = 320;
pub(super) const MAX_STEP_ID_CHARS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepStatus {
    Pending,
    #[serde(alias = "in_progress")]
    Active,
    Done,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: String,
    pub text: String,
    pub status: PlanStepStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_when: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingNote {
    pub id: i64,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanUpdate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<PlanStep>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<WorkingNote>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSnapshot {
    pub items: Vec<PlanStep>,
    pub notes: Vec<WorkingNote>,
}

impl PlanSnapshot {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.notes.is_empty()
    }

    pub fn apply(&mut self, update: PlanUpdate) {
        if let Some(steps) = update.steps {
            self.items = steps;
        }
        if let Some(notes) = update.notes {
            self.notes = notes;
        }
    }
}

fn public_text(value: &Value, field: &str, limit: usize) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{field} must be a string"))?;
    if text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(format!(
            "{field} must be one line without control characters"
        ));
    }
    let text = text.trim();
    if text.is_empty() || text.chars().count() > limit {
        return Err(format!("{field} must contain 1 to {limit} characters"));
    }
    let lower = text.to_ascii_lowercase();
    if ["<think>", "<analysis>", "<reasoning>"]
        .iter()
        .any(|tag| lower.contains(tag))
    {
        return Err(format!("{field} must not contain private reasoning"));
    }
    // Apply the journal's scrub before a live snapshot can reach the UI.
    let safe = redact_text_full(text);
    if safe.chars().count() > limit {
        return Err(format!(
            "{field} exceeds {limit} characters after redaction"
        ));
    }
    Ok(safe)
}

fn steps_from(value: &Value) -> Result<Vec<PlanStep>, String> {
    let items = value.as_array().ok_or("steps must be an array")?;
    let mut ids = std::collections::HashSet::with_capacity(items.len());
    let mut steps = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let id = match item.get("id") {
            Some(id) => public_text(id, "step id", MAX_STEP_ID_CHARS)?,
            None => format!("s{}", index + 1),
        };
        if !ids.insert(id.clone()) {
            return Err("step IDs must be unique".into());
        }
        // Legacy journal rows can omit status. New calls require it in the schema.
        let status = match item.get("status") {
            Some(status) => {
                PlanStepStatus::deserialize(status).map_err(|_| "invalid step status")?
            }
            None => PlanStepStatus::Pending,
        };
        steps.push(PlanStep {
            id,
            text: public_text(&item["text"], "step text", MAX_STEP_TEXT_CHARS)?,
            status,
            done_when: item
                .get("done_when")
                .map(|s| public_text(s, "done_when", MAX_STEP_TEXT_CHARS))
                .transpose()?,
        });
    }
    Ok(steps)
}

fn notes_from(value: &Value) -> Result<Vec<WorkingNote>, String> {
    let items = value.as_array().ok_or("notes must be an array")?;
    if items.len() > MAX_WORKING_NOTES {
        return Err(format!("notes exceeds {MAX_WORKING_NOTES} items"));
    }
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let kind = item
                .get("kind")
                .and_then(Value::as_str)
                .map(|kind| kind.trim().to_ascii_lowercase())
                .filter(|kind| {
                    matches!(
                        kind.as_str(),
                        "decision" | "finding" | "hypothesis" | "constraint" | "pitfall"
                    )
                });
            Ok(WorkingNote {
                // Only replay carries IDs. The input schema keeps them engine-owned.
                id: item
                    .get("id")
                    .and_then(Value::as_i64)
                    .unwrap_or(index as i64 + 1),
                text: public_text(&item["text"], "note text", MAX_NOTE_TEXT_CHARS)?,
                kind,
            })
        })
        .collect()
}

pub fn parse_plan_update(arguments: &Value) -> Result<PlanUpdate, String> {
    // Reject undeclared fields before extracting any user-visible content.
    super::registry::plan_descriptor().validate_arguments(arguments)?;
    let steps = arguments.get("steps").map(steps_from).transpose()?;
    let notes = arguments.get("notes").map(notes_from).transpose()?;
    if steps.is_none() && notes.is_none() {
        return Err("update_plan requires steps, notes, or both".into());
    }
    Ok(PlanUpdate { steps, notes })
}

pub fn todo_journal_payload(steps: &[PlanStep], turn_id: Option<&str>) -> Value {
    json!({"items": steps, "turn_id": turn_id})
}

pub fn note_journal_payload(notes: &[WorkingNote], turn_id: Option<&str>) -> Value {
    json!({"items": notes, "turn_id": turn_id})
}

pub fn wire_todo_payload(snapshot: &PlanSnapshot) -> Value {
    json!(snapshot)
}

/// Replay both legacy list replacements and combined snapshots. Ignore malformed
/// rows as a unit so failure to read one list cannot partially apply the other.
pub fn project_plan_snapshot(events: &[JournalEvent]) -> PlanSnapshot {
    project_records(events)
}

pub(crate) fn project_records<E: crate::engine::recovery::RecoveryRecord>(
    events: &[E],
) -> PlanSnapshot {
    // Modern rows are self-contained. Stop at the latest valid snapshot
    // instead of parsing every prior checklist on every turn or reconnect.
    let mut latest_steps = None;
    let mut latest_notes = None;
    for event in events.iter().rev() {
        let Some(items) = event.get("items") else {
            continue;
        };
        match event.kind() {
            Some("todo") => {
                if let (Ok(steps), Ok(notes)) = (
                    steps_from(items),
                    event.get("notes").map(notes_from).transpose(),
                ) {
                    latest_steps.get_or_insert(steps);
                    if latest_notes.is_none() {
                        latest_notes = notes;
                    }
                }
            }
            Some("note") if latest_notes.is_none() => {
                latest_notes = notes_from(items).ok();
            }
            _ => {}
        }
        if latest_steps.is_some() && latest_notes.is_some() {
            break;
        }
    }
    PlanSnapshot {
        items: latest_steps.unwrap_or_default(),
        notes: latest_notes.unwrap_or_default(),
    }
}

pub fn summarize_update(snapshot: &PlanSnapshot) -> String {
    let done = snapshot
        .items
        .iter()
        .filter(|s| s.status == PlanStepStatus::Done)
        .count();
    let active = snapshot
        .items
        .iter()
        .find(|s| s.status == PlanStepStatus::Active)
        .map(|s| format!(" (active: {})", s.text))
        .unwrap_or_default();
    format!(
        "Plan updated: {done}/{} done{active}. Durable notes: {}.",
        snapshot.items.len(),
        snapshot.notes.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str, mut payload: Value) -> JournalEvent {
        payload["kind"] = json!(kind);
        JournalEvent {
            fields: payload.as_object().unwrap().clone(),
        }
    }

    #[test]
    fn normalizes_public_fields_and_serializes_legacy_status() {
        let update = parse_plan_update(&json!({
            "steps": [
                {"id": " init ", "text": " Inspect ", "status": "done"},
                {"text": " Wire tests ", "status": "in_progress", "done_when": " Tests pass "}
            ],
            "notes": [
                {"text": " Offline only ", "kind": " Constraint "},
                {"text": "No network", "kind": "unknown"},
                {"text": "Tool gate", "kind": ""}
            ]
        }))
        .unwrap();
        let mut snapshot = PlanSnapshot::default();
        snapshot.apply(update);
        assert_eq!(snapshot.items[1].status, PlanStepStatus::Active);
        assert_eq!(
            wire_todo_payload(&snapshot),
            json!({
                "items": [
                    {"id":"init", "text":"Inspect", "status":"done"},
                    {"id":"s2", "text":"Wire tests", "status":"active", "done_when":"Tests pass"}
                ],
                "notes": [
                    {"id":1, "text":"Offline only", "kind":"constraint"},
                    {"id":2, "text":"No network"},
                    {"id":3, "text":"Tool gate"}
                ]
            })
        );
        assert_eq!(
            summarize_update(&snapshot),
            "Plan updated: 1/2 done (active: Wire tests). Durable notes: 3."
        );
    }

    #[test]
    fn omitted_lists_survive_replacements_and_explicit_empty_lists_clear() {
        let mut snapshot = PlanSnapshot::default();
        snapshot.apply(
            parse_plan_update(&json!({"steps":[{"text":"Test","status":"pending"}]})).unwrap(),
        );
        snapshot.apply(parse_plan_update(&json!({"notes":[{"text":"Offline only"}]})).unwrap());
        assert_eq!((snapshot.items.len(), snapshot.notes.len()), (1, 1));
        snapshot.apply(parse_plan_update(&json!({"steps":[]})).unwrap());
        assert!(snapshot.items.is_empty() && !snapshot.is_empty());
        snapshot.apply(parse_plan_update(&json!({"notes":[]})).unwrap());
        assert!(snapshot.is_empty());
    }

    #[test]
    fn replay_combines_legacy_and_atomic_rows_and_ignores_diagnostics() {
        let mut snapshot = PlanSnapshot::default();
        snapshot.apply(
            parse_plan_update(&json!({
                "steps": [{"text":"Test", "status":"active"}],
                "notes": [{"text":"Offline only", "kind":"decision"}]
            }))
            .unwrap(),
        );
        let todo = todo_journal_payload(&snapshot.items, Some("t1"));
        let notes = note_journal_payload(&snapshot.notes, Some("t1"));
        assert_eq!(todo["turn_id"], "t1");
        assert_eq!(notes["turn_id"], "t1");
        assert_eq!(notes["items"][0]["id"], 1);
        let mut rows = vec![
            event("todo", todo),
            event("note", notes),
            event("note", json!({"text":"unrelated diagnostic"})),
            event("other", json!({"items":[]})),
        ];
        assert_eq!(project_plan_snapshot(&rows), snapshot);
        snapshot.apply(
            parse_plan_update(&json!({
                "steps":[{"text":"Wait","status":"blocked"}],
                "notes":[{"text":"Dependency missing"}]
            }))
            .unwrap(),
        );
        rows.push(event("todo", wire_todo_payload(&snapshot)));
        rows.push(event("todo", json!({"items":[], "notes":[{"text":123}]})));
        assert_eq!(project_plan_snapshot(&rows), snapshot);
        rows.push(event("todo", todo_journal_payload(&[], None)));
        snapshot.items.clear();
        assert_eq!(project_plan_snapshot(&rows), snapshot);
        rows.push(event("note", note_journal_payload(&[], None)));
        assert!(project_plan_snapshot(&rows).is_empty());
    }

    #[test]
    fn rejects_invalid_or_private_content_and_redacts_before_delivery() {
        for invalid in [
            json!({}),
            json!({"steps":null}),
            json!({"steps":[{"text":" ","status":"active"}]}),
            json!({"steps":[{"text":"Check","status":"active","done_when":"line\nbreak"}]}),
            json!({"steps":[{"id":"s2","text":"One","status":"done"},{"text":"Two","status":"done"}]}),
            json!({"notes":[{"text":" "}]}),
            json!({"notes":[{"text":"\u{1b}[0m"}]}),
            json!({"notes":[{"text":"<Think>private</Think>"}]}),
            json!({"notes":[{"text":"public","reasoning":"private"}]}),
        ] {
            assert!(parse_plan_update(&invalid).is_err(), "{invalid}");
        }
        let mut snapshot = PlanSnapshot::default();
        snapshot.apply(
            parse_plan_update(&json!({
                "notes":[{"text":"[secret]sensitive[/secret]"}]
            }))
            .unwrap(),
        );
        assert!(!wire_todo_payload(&snapshot)
            .to_string()
            .contains("sensitive"));
    }

    #[test]
    fn long_plan_survives_validation_and_preserves_unique_ids() {
        let mut steps = vec![json!({"text":"Check", "status":"pending"}); 512];
        let update = parse_plan_update(&json!({"steps": steps})).unwrap();
        let parsed = update.steps.unwrap();
        assert_eq!(parsed.len(), 512);
        assert_eq!(parsed[511].id, "s512");
        steps[511]["id"] = json!("s1");
        assert!(parse_plan_update(&json!({"steps": steps})).is_err());
    }

    #[test]
    fn bounds_notes_and_counts_unicode_characters() {
        let step = json!({"text":"é".repeat(MAX_STEP_TEXT_CHARS), "status":"done"});
        let note = json!({"text":"日".repeat(MAX_NOTE_TEXT_CHARS)});
        assert!(parse_plan_update(&json!({
            "steps":[step],
            "notes":vec![note.clone(); MAX_WORKING_NOTES]
        }))
        .is_ok());
        for invalid in [
            json!({"notes":vec![note; MAX_WORKING_NOTES + 1]}),
            json!({"steps":[{"text":"é".repeat(MAX_STEP_TEXT_CHARS+1), "status":"done"}]}),
            json!({"notes":[{"text":"日".repeat(MAX_NOTE_TEXT_CHARS+1)}]}),
        ] {
            assert!(parse_plan_update(&invalid).is_err());
        }
    }
}
