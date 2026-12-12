//! Read-only projection from Python `kern/daemon.py` history records into the
//! Rust TUI wire-event format.
//!
//! Python journal rows have `{n, ts, kind, ...fields}` and do not persist the
//! runtime `turn_start` / `turn_id` / `response_id` metadata used by the Rust
//! reducer. This adapter adds those projection-only values without changing
//! the journal records. Feed pages in chronological order to one projector per
//! session. A normal user event opens a synthetic turn only when no turn is
//! open; a `steer: true` user event inside a turn remains in that turn. A real
//! `turn_end` closes it. A steer item seen while no turn is open starts a
//! synthetic turn as well, since the reducer needs a boundary for its user row.
//!
//! This is history-only: it does not design or emulate live-tail delivery.
//! In particular, callers must not assume that these synthetic identifiers
//! correlate with identifiers from a daemon live stream. The adapter does not
//! sort, deduplicate, or repair journal rows, and it cannot infer a missing
//! `turn_end`; an interrupted journal tail therefore leaves its synthetic turn
//! open until more history is supplied or the projector is discarded.
//! The projector rejects repeated or reordered journal IDs, including across
//! page boundaries, before it mutates turn state. It receives parsed pages from
//! the daemon; file decoding and byte limits belong to that upstream boundary.

use kepik_types::WireEvent;
use serde_json::{Map, Value};
use std::fmt;

/// Stateful Python-journal-to-TUI event projection.
///
/// Keep one instance per session while paging forward through history.
#[derive(Debug, Clone)]
pub struct PythonHistoryProjector {
    session_id: String,
    open_turn_id: Option<String>,
    last_n: Option<u64>,
}

impl PythonHistoryProjector {
    /// Create a projector for the Python daemon session represented by `session_id`.
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            open_turn_id: None,
            last_n: None,
        }
    }

    /// Adapt one chronological page of raw Python journal events.
    ///
    /// Each raw event must be an object with an unsigned integer `n` and a
    /// string `kind`. The raw `n`, `ts`, and `kind` fields become event
    /// metadata; every other raw field is retained in `WireEvent::payload`.
    /// Journal IDs must strictly increase across and within pages. Gaps are
    /// allowed. Invalid pages return an indexed error without changing state.
    pub fn adapt_history_page(
        &mut self,
        events: &[Value],
    ) -> Result<Vec<WireEvent>, PythonHistoryError> {
        // Validate the complete page before changing state so a bad row cannot
        // leave the projector halfway through a page.
        let mut last_n = self.last_n;
        let mut parsed = Vec::with_capacity(events.len());
        for (index, raw) in events.iter().enumerate() {
            let raw = parse_raw_event(index, raw)?;
            if last_n.is_some_and(|previous| raw.n <= previous) {
                return Err(PythonHistoryError {
                    index,
                    reason: "n must increase without repeats".into(),
                });
            }
            last_n = Some(raw.n);
            parsed.push(raw);
        }

        let mut output = Vec::with_capacity(parsed.len());
        for raw in parsed {
            let is_user = raw.kind == "user" || raw.kind == "user_accepted";
            let mut starts_turn = false;
            if is_user && self.open_turn_id.is_none() {
                let turn_id = synthetic_turn_id(&self.session_id, raw.n);
                self.open_turn_id = Some(turn_id);
                starts_turn = true;
            }

            if starts_turn {
                let turn_id = self.open_turn_id.as_deref().unwrap_or_default();
                output.push(synthetic_turn_start(&self.session_id, raw.n, turn_id));
            }

            let turn_id = self.open_turn_id.clone();
            let closes_turn = raw.kind == "turn_end";
            let mut event = WireEvent::new(self.session_id.clone(), raw.n, raw.kind, raw.payload);
            // `WireEvent::new` derives a turn id from payload when present.
            // Keep the journal field in payload but use only projector state as
            // reducer metadata, avoiding accidental dependence on raw values.
            event.turn_id = turn_id.clone();

            if matches!(event.event.as_str(), "assistant" | "assistant_committed")
                && self.open_turn_id.is_some()
            {
                if let Value::Object(payload) = &mut event.payload {
                    if !payload.contains_key("response_id") {
                        payload.insert(
                            "response_id".into(),
                            Value::String(synthetic_response_id(&self.session_id, raw.n)),
                        );
                    }
                }
            }
            output.push(event);

            if closes_turn {
                self.open_turn_id = None;
            }
        }
        self.last_n = last_n;
        Ok(output)
    }

    /// Whether the most recently projected history ends inside a turn.
    pub fn is_turn_open(&self) -> bool {
        self.open_turn_id.is_some()
    }

    /// The current synthetic turn ID, if a turn is open.
    pub fn current_turn_id(&self) -> Option<&str> {
        self.open_turn_id.as_deref()
    }

    /// The session identifier used for stable journal and synthetic IDs.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
}

/// Adapt a raw Python history page using an existing stateful projector.
pub fn adapt_history_page(
    projector: &mut PythonHistoryProjector,
    events: &[Value],
) -> Result<Vec<WireEvent>, PythonHistoryError> {
    projector.adapt_history_page(events)
}

/// A malformed raw event, identified by its zero-based position in a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonHistoryError {
    pub index: usize,
    pub reason: String,
}

impl fmt::Display for PythonHistoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "invalid Python history event at index {}: {}",
            self.index, self.reason
        )
    }
}

impl std::error::Error for PythonHistoryError {}

struct RawEvent {
    n: u64,
    kind: String,
    payload: Value,
}

fn parse_raw_event(index: usize, value: &Value) -> Result<RawEvent, PythonHistoryError> {
    let invalid = |reason: &str| PythonHistoryError {
        index,
        reason: reason.to_owned(),
    };
    let Value::Object(fields) = value else {
        return Err(invalid("event must be an object"));
    };
    let n = fields
        .get("n")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("n must be an unsigned integer"))?;
    let kind = fields
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| !kind.is_empty())
        .ok_or_else(|| invalid("kind must be a non-empty string"))?
        .to_owned();
    let payload = Value::Object(
        fields
            .iter()
            .filter(|(key, _)| {
                key.as_str() != "n" && key.as_str() != "ts" && key.as_str() != "kind"
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<Map<String, Value>>(),
    );
    Ok(RawEvent { n, kind, payload })
}

fn synthetic_turn_id(session_id: &str, n: u64) -> String {
    format!("python_{session_id}_{n}")
}

fn synthetic_response_id(session_id: &str, n: u64) -> String {
    format!("python_response_{session_id}_{n}")
}

fn synthetic_turn_start(session_id: &str, n: u64, turn_id: &str) -> WireEvent {
    WireEvent {
        session_id: session_id.to_owned(),
        server_event_id: Some(format!("e_python_turn_start_{session_id}_{n}")),
        journal_n: None,
        event_n: None,
        turn_id: Some(turn_id.to_owned()),
        event: "turn_start".to_owned(),
        payload: Value::Object(Map::new()),
        wire_revision: Some(1),
        origin_session: None,
        handle: None,
        extra: Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw(n: u64, kind: &str, fields: Value) -> Value {
        let mut event = fields.as_object().cloned().unwrap_or_default();
        event.insert("n".into(), json!(n));
        event.insert("ts".into(), json!(1_700_000_000.0 + n as f64));
        event.insert("kind".into(), json!(kind));
        Value::Object(event)
    }

    #[test]
    fn projects_two_completed_turns_with_distinct_commit_ids() {
        let mut projector = PythonHistoryProjector::new("sess");
        let rows = vec![
            raw(1, "user", json!({"text":"first"})),
            raw(2, "assistant", json!({"text":"one"})),
            raw(3, "assistant", json!({"text":"two"})),
            raw(4, "turn_end", json!({"reason":"done"})),
            raw(5, "user", json!({"text":"second"})),
            raw(6, "assistant", json!({"text":"answer"})),
            raw(7, "turn_end", json!({})),
        ];
        let events = projector.adapt_history_page(&rows).unwrap();
        let starts = events
            .iter()
            .filter(|event| event.event == "turn_start")
            .collect::<Vec<_>>();
        assert_eq!(starts.len(), 2);
        assert_ne!(starts[0].turn_id, starts[1].turn_id);
        let commits = events
            .iter()
            .filter(|event| event.event == "assistant")
            .collect::<Vec<_>>();
        assert_eq!(commits[0].payload["response_id"], "python_response_sess_2");
        assert_eq!(commits[1].payload["response_id"], "python_response_sess_3");
        assert_eq!(commits[2].payload["response_id"], "python_response_sess_6");
        assert_eq!(commits[0].turn_id, commits[1].turn_id);
        assert_ne!(commits[1].turn_id, commits[2].turn_id);
        assert_eq!(events[1].event, "user");
    }

    #[test]
    fn internal_and_steer_user_items_stay_with_the_open_turn_across_pages() {
        let mut projector = PythonHistoryProjector::new("sess");
        let first = projector
            .adapt_history_page(&[
                raw(1, "user", json!({"text":"prompt"})),
                raw(2, "user", json!({"text":"[kern] internal note"})),
            ])
            .unwrap();
        let turn_id = first[0].turn_id.clone().unwrap();
        assert_eq!(
            first
                .iter()
                .filter(|event| event.event == "turn_start")
                .count(),
            1
        );

        let second = projector
            .adapt_history_page(&[
                raw(3, "user", json!({"text":"steer request", "steer":true})),
                raw(4, "assistant", json!({"text":"response"})),
                raw(5, "turn_end", json!({})),
                raw(6, "user", json!({"text":"next prompt"})),
            ])
            .unwrap();
        let users = second
            .iter()
            .filter(|event| event.event == "user")
            .collect::<Vec<_>>();
        assert_eq!(users[0].turn_id.as_deref(), Some(turn_id.as_str()));
        assert_eq!(second[0].event, "user"); // steer is still in the open turn
        assert_eq!(second[0].turn_id.as_deref(), Some(turn_id.as_str()));
        assert_eq!(second[2].event, "turn_end");
        assert_eq!(second[3].event, "turn_start");
        assert_ne!(second[3].turn_id.as_deref(), Some(turn_id.as_str()));
    }

    #[test]
    fn preserves_fields_unknown_kinds_and_stable_raw_identity() {
        let mut projector = PythonHistoryProjector::new("session-A");
        let event = raw(
            42,
            "future_kind",
            json!({
            "text":"future", "nested":{"keep":[1, true]}, "steer_qid":"q"}),
        );
        let adapted = projector.adapt_history_page(&[event]).unwrap();
        assert_eq!(adapted.len(), 1);
        let adapted = &adapted[0];
        assert_eq!(adapted.event, "future_kind");
        assert_eq!(
            adapted.server_event_id.as_deref(),
            Some("e_journal_session-A_42")
        );
        assert_eq!(adapted.journal_n, Some(42));
        assert_eq!(adapted.event_n, Some(42));
        assert_eq!(adapted.payload["nested"], json!({"keep":[1, true]}));
        assert_eq!(adapted.payload["steer_qid"], "q");
        assert!(adapted.payload.get("n").is_none());
        assert!(adapted.payload.get("ts").is_none());
        assert!(adapted.payload.get("kind").is_none());
    }

    #[test]
    fn rejects_malformed_page_without_partially_opening_turn() {
        let mut projector = PythonHistoryProjector::new("sess");
        let result = projector.adapt_history_page(&[
            raw(1, "user", json!({"text":"valid but page not committed"})),
            json!({"n":"bad", "ts":2, "kind":"assistant", "text":"broken"}),
        ]);
        let error = result.unwrap_err();
        assert_eq!(error.index, 1);
        assert_eq!(error.reason, "n must be an unsigned integer");
        let next = projector
            .adapt_history_page(&[raw(2, "user", json!({"text":"actual start"}))])
            .unwrap();
        assert_eq!(
            next.iter()
                .filter(|event| event.event == "turn_start")
                .count(),
            1
        );
    }

    #[test]
    fn raw_event_identity_is_unique_and_existing_response_ids_are_preserved() {
        let mut projector = PythonHistoryProjector::new("sess");
        let events = projector
            .adapt_history_page(&[
                raw(1, "user", json!({"text":"prompt"})),
                raw(
                    2,
                    "assistant",
                    json!({"text":"first", "response_id":"server-id"}),
                ),
                raw(3, "assistant_committed", json!({"text":"second"})),
                raw(4, "turn_end", json!({})),
                raw(5, "user", json!({"text":"next"})),
            ])
            .unwrap();
        let ids = events
            .iter()
            .filter(|event| event.journal_n.is_some())
            .map(|event| event.server_event_id.clone().unwrap())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(ids.len(), 5);
        assert_eq!(events[2].payload["response_id"], "server-id");
        assert_eq!(events[3].payload["response_id"], "python_response_sess_3");
        assert!(events.iter().any(|event| event.event == "turn_start"));
    }

    #[test]
    fn adapts_raw_compact_with_numeric_fields_without_reading_summary() {
        let mut projector = PythonHistoryProjector::new("sess");
        let events = projector
            .adapt_history_page(&[raw(
                9,
                "compact",
                json!({
                    "covers": 8,
                    "upto_n": 9,
                    "text": "summary must remain daemon-only",
                    "facts": "facts must remain daemon-only"
                }),
            )])
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, "compact");
        assert_eq!(events[0].journal_n, Some(9));
        assert_eq!(events[0].payload["covers"], 8);
        assert_eq!(events[0].payload["upto_n"], 9);
        assert_eq!(events[0].payload["text"], "summary must remain daemon-only");
    }
    /// Native-style row shape: the per-event fields stay under a nested
    /// `payload` object instead of being flattened onto the journal row.
    fn bounded(n: u64, kind: &str, fields: Value) -> Value {
        let mut event = Map::new();
        event.insert("n".into(), json!(n));
        event.insert("ts".into(), json!(1_700_000_000.0 + n as f64));
        event.insert("kind".into(), json!(kind));
        event.insert("payload".into(), fields);
        Value::Object(event)
    }

    fn push_row(
        rows: &mut Vec<Value>,
        owners: &mut Vec<u64>,
        owner: u64,
        kind: &str,
        fields: Value,
    ) {
        let n = rows.len() as u64 + 1;
        rows.push(raw(n, kind, fields));
        owners.push(owner);
    }

    /// A 451-row journal of 150 turns, where the second turn also carries a
    /// mid-turn steer user.
    ///
    /// Returns the rows, the `n` of every turn-opening user, and for each row
    /// the `n` of the user whose synthetic turn must own it. Row 451 is a
    /// `turn_end`, so the journal ends outside a turn.
    fn synthetic_journal() -> (Vec<Value>, Vec<u64>, Vec<u64>) {
        let mut rows: Vec<Value> = Vec::new();
        let mut owners: Vec<u64> = Vec::new();
        let mut opens: Vec<u64> = Vec::new();
        for turn in 0..150usize {
            let open_n = rows.len() as u64 + 1;
            opens.push(open_n);
            push_row(
                &mut rows,
                &mut owners,
                open_n,
                "user",
                json!({"text": format!("prompt-{open_n}")}),
            );
            push_row(
                &mut rows,
                &mut owners,
                open_n,
                "assistant",
                json!({"text": format!("reply-{open_n}")}),
            );
            if turn == 1 {
                push_row(
                    &mut rows,
                    &mut owners,
                    open_n,
                    "user",
                    json!({"text": format!("steer-{open_n}"), "steer": true}),
                );
            }
            push_row(
                &mut rows,
                &mut owners,
                open_n,
                "turn_end",
                json!({"reason": "done"}),
            );
        }
        (rows, opens, owners)
    }

    /// Comparable event shape: (event, journal_n, turn_id, server_event_id).
    type EventShape = (String, Option<u64>, Option<String>, Option<String>);

    fn projected_shape(events: &[WireEvent]) -> Vec<EventShape> {
        events
            .iter()
            .map(|event| {
                (
                    event.event.clone(),
                    event.journal_n,
                    event.turn_id.clone(),
                    event.server_event_id.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn projects_a_451_row_journal_across_three_pages_exactly_once() {
        const SESSION: &str = "sess";
        let (rows, opens, owners) = synthetic_journal();
        assert_eq!(rows.len(), 451);
        assert_eq!(opens.len(), 150);
        assert_eq!(owners.len(), 451);
        assert_eq!(rows[450]["kind"], json!("turn_end"));

        let mut projector = PythonHistoryProjector::new(SESSION);
        let mut projected: Vec<WireEvent> = Vec::new();
        let mut open_after_page: Vec<bool> = Vec::new();
        let mut turn_id_after_page: Vec<Option<String>> = Vec::new();

        // Chronological 200 / 200 / 51-row pages at offsets 0 / 200 / 400.
        for (offset, length) in [(0usize, 200usize), (200, 200), (400, 51)] {
            let page = &rows[offset..offset + length];
            let first_n = offset as u64 + 1;
            let last_n = first_n + length as u64 - 1;
            let starts_in_page = opens
                .iter()
                .filter(|open| **open >= first_n && **open <= last_n)
                .count();
            let events = projector
                .adapt_history_page(page)
                .unwrap_or_else(|error| panic!("page at offset {offset} rejected: {error}"));
            assert_eq!(
                events.len(),
                page.len() + starts_in_page,
                "page at offset {offset}"
            );
            projected.extend(events);
            open_after_page.push(projector.is_turn_open());
            turn_id_after_page.push(projector.current_turn_id().map(str::to_owned));
        }

        // Page 1 ends on the user that opens turn 200, page 2 finishes that
        // turn and ends on a turn_end, page 3 ends on the final turn_end.
        assert_eq!(open_after_page, vec![true, false, false]);
        assert_eq!(turn_id_after_page[0].as_deref(), Some("python_sess_200"));
        assert_eq!(turn_id_after_page[1], None);
        assert_eq!(turn_id_after_page[2], None);

        // Every journal row is projected exactly once, in order, and only the
        // synthetic boundaries carry no journal identity.
        let journal_ns: Vec<u64> = projected
            .iter()
            .filter_map(|event| event.journal_n)
            .collect();
        assert_eq!(journal_ns, (1..=451u64).collect::<Vec<_>>());
        assert_eq!(projected.len(), 451 + 150);
        let starts: Vec<&WireEvent> = projected
            .iter()
            .filter(|event| event.event == "turn_start")
            .collect();
        assert_eq!(starts.len(), 150);
        assert!(starts
            .iter()
            .all(|event| event.journal_n.is_none() && event.wire_revision == Some(1)));

        // Each turn-opening user is preceded by its own synthetic turn_start.
        for open_n in &opens {
            let expected = format!("python_{SESSION}_{open_n}");
            let index = projected
                .iter()
                .position(|event| event.journal_n == Some(*open_n))
                .unwrap_or_else(|| panic!("row {open_n} was not projected"));
            let user = &projected[index];
            assert_eq!(user.event, "user");
            assert_eq!(user.turn_id.as_deref(), Some(expected.as_str()));
            let start = &projected[index - 1];
            assert_eq!(start.event, "turn_start");
            assert_eq!(start.turn_id.as_deref(), Some(expected.as_str()));
            assert_eq!(
                start.server_event_id.as_deref(),
                Some(format!("e_python_turn_start_{SESSION}_{open_n}").as_str())
            );
        }

        // Every row stays under the turn that opened it, including assistants,
        // turn_ends, and the steer user that must not start a turn of its own.
        for event in projected.iter().filter(|event| event.journal_n.is_some()) {
            let n = event.journal_n.unwrap() as usize;
            let expected = format!("python_{SESSION}_{}", owners[n - 1]);
            assert_eq!(event.turn_id.as_deref(), Some(expected.as_str()), "row {n}");
            if event.event == "assistant" {
                assert_eq!(
                    event.payload["response_id"],
                    format!("python_response_{SESSION}_{n}")
                );
            }
        }

        // The steer user (row 6) stays inside the turn opened by row 4.
        let steer_index = projected
            .iter()
            .position(|event| event.journal_n == Some(6))
            .unwrap();
        assert_eq!(projected[steer_index].event, "user");
        assert_eq!(projected[steer_index].payload["steer"], json!(true));
        assert_eq!(
            projected[steer_index].turn_id.as_deref(),
            Some("python_sess_4")
        );
        assert_eq!(projected[steer_index - 1].journal_n, Some(5));
        assert_ne!(projected[steer_index - 1].event, "turn_start");
        assert_eq!(
            starts
                .iter()
                .filter(|event| event.turn_id.as_deref() == Some("python_sess_4"))
                .count(),
            1
        );

        // No two projected events share an identity, so the reducer cannot
        // deduplicate a legitimate row away.
        let ids: std::collections::HashSet<&str> = projected
            .iter()
            .map(|event| event.server_event_id.as_deref().unwrap())
            .collect();
        assert_eq!(ids.len(), projected.len());
        let keys: std::collections::HashSet<String> =
            projected.iter().map(WireEvent::identity_key).collect();
        assert_eq!(keys.len(), projected.len());

        // Raw envelope fields stay out of the payload; journal fields survive.
        let first = projected
            .iter()
            .find(|event| event.journal_n == Some(1))
            .unwrap();
        assert_eq!(first.payload["text"], "prompt-1");
        assert!(first.payload.get("n").is_none());
        assert!(first.payload.get("ts").is_none());
        assert!(first.payload.get("kind").is_none());

        // The journal ends on a turn_end, so nothing stays open.
        assert_eq!(projected.last().unwrap().event, "turn_end");
        assert!(!projector.is_turn_open());
        assert_eq!(projector.current_turn_id(), None);
    }

    #[test]
    fn rejects_a_malformed_page_inside_a_long_journal_without_losing_state() {
        const SESSION: &str = "sess";
        let (rows, opens, owners) = synthetic_journal();
        let mut projector = PythonHistoryProjector::new(SESSION);
        let mut projected = projector.adapt_history_page(&rows[..200]).unwrap();
        let turn_id = projector.current_turn_id().map(str::to_owned);
        assert_eq!(turn_id.as_deref(), Some("python_sess_200"));

        // A page of otherwise-valid rows with one malformed trailing row is
        // rejected as a whole and must not advance projector state.
        let mut broken_page: Vec<Value> = rows[200..400].to_vec();
        broken_page.push(json!({"n": 401.5, "ts": 1.0, "kind": "user"}));
        let error = projector.adapt_history_page(&broken_page).unwrap_err();
        assert_eq!(error.index, 400 - 200);
        assert_eq!(error.reason, "n must be an unsigned integer");
        assert!(projector.is_turn_open());
        assert_eq!(projector.current_turn_id(), turn_id.as_deref());

        // The same rows, unbroken, still bind to the turn opened before them.
        let second = projector.adapt_history_page(&rows[200..400]).unwrap();
        assert_eq!(second[0].event, "assistant");
        assert_eq!(second[0].turn_id.as_deref(), Some("python_sess_200"));
        projected.extend(second);
        for event in projected.iter().filter(|event| event.journal_n.is_some()) {
            let n = event.journal_n.unwrap() as usize;
            assert_eq!(
                event.turn_id.as_deref(),
                Some(format!("python_{SESSION}_{}", owners[n - 1]).as_str())
            );
        }
        assert_eq!(
            projected
                .iter()
                .filter(|event| event.event == "turn_start")
                .count(),
            opens.iter().filter(|open| **open <= 400).count()
        );
        assert!(!projector.is_turn_open());
    }

    #[test]
    fn accepts_nested_payload_rows_with_the_same_turn_projection() {
        const SESSION: &str = "sess-bounded";
        let spec: [(u64, &str, Value); 10] = [
            (1, "user", json!({"text": "prompt-1"})),
            (2, "assistant", json!({"text": "reply-2"})),
            (3, "turn_end", json!({"reason": "done"})),
            (4, "user", json!({"text": "prompt-4"})),
            (5, "assistant", json!({"text": "reply-5"})),
            (6, "user", json!({"text": "steer-6", "steer": true})),
            (7, "turn_end", json!({"reason": "done"})),
            (8, "user", json!({"text": "prompt-8"})),
            (9, "assistant", json!({"text": "reply-9"})),
            (10, "turn_end", json!({"reason": "done"})),
        ];
        let flat_rows: Vec<Value> = spec
            .iter()
            .map(|(n, kind, fields)| raw(*n, kind, fields.clone()))
            .collect();
        let bounded_rows: Vec<Value> = spec
            .iter()
            .map(|(n, kind, fields)| bounded(*n, kind, fields.clone()))
            .collect();

        let mut flat = PythonHistoryProjector::new(SESSION);
        let mut native = PythonHistoryProjector::new(SESSION);
        let mut flat_events: Vec<WireEvent> = Vec::new();
        let mut native_events: Vec<WireEvent> = Vec::new();
        // Split across pages so a synthetic turn spans the boundary.
        for (offset, length) in [(0usize, 6usize), (6, 4)] {
            flat_events.extend(
                flat.adapt_history_page(&flat_rows[offset..offset + length])
                    .unwrap(),
            );
            native_events.extend(
                native
                    .adapt_history_page(&bounded_rows[offset..offset + length])
                    .unwrap(),
            );
        }

        // Same turn structure: boundaries, ordering, identities, and bindings.
        assert_eq!(
            projected_shape(&flat_events),
            projected_shape(&native_events)
        );
        assert_eq!(native_events.len(), 10 + 3);
        assert_eq!(
            native_events
                .iter()
                .filter(|event| event.event == "turn_start")
                .count(),
            3
        );
        let assistant = native_events
            .iter()
            .find(|event| event.journal_n == Some(5))
            .unwrap();
        assert_eq!(assistant.turn_id.as_deref(), Some("python_sess-bounded_4"));
        assert_eq!(
            assistant.payload["response_id"],
            "python_response_sess-bounded_5"
        );
        let steer = native_events
            .iter()
            .find(|event| event.journal_n == Some(6))
            .unwrap();
        assert_eq!(steer.turn_id.as_deref(), Some("python_sess-bounded_4"));
        assert_eq!(
            native_events
                .iter()
                .filter(|event| event.event == "turn_start"
                    && event.turn_id.as_deref() == Some("python_sess-bounded_4"))
                .count(),
            1
        );
        assert!(!native.is_turn_open());

        // Envelope fields are stripped and the nested payload is kept whole.
        for (event, (n, kind, fields)) in native_events
            .iter()
            .filter(|event| event.journal_n.is_some())
            .zip(spec.iter())
        {
            assert_eq!(event.journal_n, Some(*n));
            assert_eq!(event.event, *kind);
            assert_eq!(event.payload["payload"], *fields);
            assert!(event.payload.get("n").is_none());
            assert!(event.payload.get("ts").is_none());
            assert!(event.payload.get("kind").is_none());
        }
        let ids: std::collections::HashSet<&str> = native_events
            .iter()
            .map(|event| event.server_event_id.as_deref().unwrap())
            .collect();
        assert_eq!(ids.len(), native_events.len());
    }
}
