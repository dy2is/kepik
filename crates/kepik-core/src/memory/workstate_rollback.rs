//! Pure rollback transformation for a declared WorkState snapshot. This does
//! not rehydrate a journal, write a cache, or replace the full M5 reducer.
//! Records and unknown fields survive; only documented statuses and watermark
//! are changed. Stable IDs, wseq and counters never rewind.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io::{self, ErrorKind};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkStateRollback {
    pub schema: String,
    pub cut_event_seq: u64,
    pub changed_records: usize,
    pub snapshot: Value,
}

pub fn rollback_from_event(snapshot: &Value, cut: u64) -> io::Result<WorkStateRollback> {
    let mut output = snapshot.clone();
    let fields = output.as_object_mut().ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidData,
            "WorkState rollback snapshot must be an object",
        )
    })?;
    if fields.get("schema").and_then(Value::as_str) != Some("kepik.workstate/2") {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "unsupported WorkState rollback snapshot schema",
        ));
    }
    let watermark = fields
        .get("watermark")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidData,
                "WorkState watermark must be nonnegative",
            )
        })?;
    if fields.get("wseq").and_then(Value::as_u64).is_none() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "WorkState wseq must be a nonnegative integer",
        ));
    }
    let mut changed = 0;
    for table in [
        "tasks",
        "attempts",
        "hypotheses",
        "decisions",
        "notes",
        "held",
    ] {
        let records = fields
            .get_mut(table)
            .and_then(Value::as_object_mut)
            .ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    format!("WorkState {table} must be an object"),
                )
            })?;
        for record in records.values_mut() {
            let record = record.as_object_mut().ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "WorkState record must be an object")
            })?;
            let position = position(
                record,
                match table {
                    "tasks" => "updated_ev",
                    "attempts" | "held" => "last_ev",
                    _ => "ev",
                },
            )?;
            if position < cut {
                continue;
            }
            if table == "held" {
                match record.get("stale") {
                    None | Some(Value::Bool(false)) => {
                        record.insert("stale".into(), Value::Bool(true));
                        changed += 1;
                    }
                    Some(Value::Bool(true)) => {}
                    _ => {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "WorkState held stale flag must be boolean",
                        ))
                    }
                }
                continue;
            }
            let status_field = if table == "attempts" {
                "verdict"
            } else {
                "status"
            };
            let status = record
                .get(status_field)
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidData, "WorkState record status is absent")
                })?;
            let known = match table {
                "tasks" => matches!(
                    status,
                    "pending" | "active" | "done" | "blocked" | "dropped" | "rolled_back"
                ),
                "attempts" => matches!(
                    status,
                    "open"
                        | "worked"
                        | "failed"
                        | "inconclusive"
                        | "not_run"
                        | "superseded"
                        | "rolled_back"
                ),
                "hypotheses" => matches!(
                    status,
                    "open" | "testing" | "confirmed" | "refuted" | "parked" | "superseded"
                ),
                "decisions" => {
                    matches!(status, "active" | "superseded" | "revoked" | "rolled_back")
                }
                "notes" => matches!(status, "active" | "stale" | "dropped" | "rolled_back"),
                _ => false,
            };
            if !known {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "unknown WorkState status requires explicit schema review",
                ));
            }
            let preserved = match table {
                // Native journal sequences start at zero: only a missing or
                // null position is undated, never an explicit event zero.
                "tasks" => {
                    record.get("updated_ev").and_then(Value::as_u64).is_none()
                        || matches!(status, "done" | "rolled_back")
                }
                "attempts" => status == "rolled_back",
                "hypotheses" => matches!(status, "superseded" | "refuted" | "confirmed"),
                "decisions" => status == "rolled_back",
                "notes" => status == "dropped",
                _ => false,
            };
            if !preserved {
                let replacement = match table {
                    "hypotheses" => "superseded",
                    "notes" => "dropped",
                    _ => "rolled_back",
                };
                record.insert(status_field.into(), Value::String(replacement.into()));
                changed += 1;
            }
        }
    }
    fields.insert("watermark".into(), Value::from(watermark.min(cut)));
    Ok(WorkStateRollback {
        schema: "kepik.workstate.rollback/1".into(),
        cut_event_seq: cut,
        changed_records: changed,
        snapshot: output,
    })
}

fn position(record: &Map<String, Value>, key: &str) -> io::Result<u64> {
    match record.get(key) {
        None | Some(Value::Null) => Ok(0),
        Some(value) => value.as_u64().ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidData,
                "WorkState event position must be nonnegative",
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rollback_preserves_record_identity_unknown_fields_wseq_and_completed_facts() {
        let input = json!({"schema":"kepik.workstate/2","watermark":20,"wseq":99,"next":{"task":8},
            "tasks":{"t1":{"id":"t1","status":"active","updated_ev":10,"updated_wseq":75,"future":{"x":true}},"t2":{"id":"t2","status":"done","updated_ev":11}},
            "attempts":{"a1":{"id":"a1","verdict":"worked","last_ev":10,"wseq":90}},
            "hypotheses":{"h1":{"status":"testing","ev":9},"h2":{"status":"confirmed","ev":12}},
            "decisions":{"d1":{"status":"active","ev":10}},"notes":{"1":{"id":1,"status":"active","ev":10}},
            "held":{"/workspace/a":{"stale":false,"last_ev":10,"content_ref":"keep"}}});
        let result = rollback_from_event(&input, 10).unwrap();
        assert_eq!(result.changed_records, 5);
        assert_eq!(result.snapshot["watermark"], 10);
        assert_eq!(result.snapshot["wseq"], 99);
        assert_eq!(result.snapshot["tasks"]["t1"]["status"], "rolled_back");
        assert_eq!(
            result.snapshot["tasks"]["t1"]["future"],
            input["tasks"]["t1"]["future"]
        );
        assert_eq!(result.snapshot["tasks"]["t2"]["status"], "done");
        assert_eq!(result.snapshot["hypotheses"]["h2"]["status"], "confirmed");
        assert_eq!(result.snapshot["notes"]["1"]["status"], "dropped");
        assert_eq!(result.snapshot["held"]["/workspace/a"]["stale"], true);
        assert_eq!(
            rollback_from_event(&result.snapshot, 10)
                .unwrap()
                .changed_records,
            0
        );
        assert_eq!(
            input["watermark"], 20,
            "pure transformation never mutates input"
        );
    }

    #[test]
    fn rollback_refuses_invalid_schema_positions_and_record_shapes() {
        assert!(rollback_from_event(&json!({"schema":"unknown"}), 1).is_err());
        let mut input = json!({"schema":"kepik.workstate/2","watermark":4,"wseq":0,"tasks":{},"attempts":{},"hypotheses":{},"decisions":{},"notes":{},"held":{}});
        input["tasks"] = json!({"t":{"status":"active","updated_ev":-1}});
        assert!(rollback_from_event(&input, 1).is_err());
        input["tasks"] = json!(["not a record table"]);
        assert!(rollback_from_event(&input, 1).is_err());
        input["tasks"] = json!({"t":{"status":"future_unreviewed","updated_ev":2}});
        assert!(
            rollback_from_event(&input, 1).is_err(),
            "future status cannot be silently rewritten as rolled_back"
        );
    }
}
