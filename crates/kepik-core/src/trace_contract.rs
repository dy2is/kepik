//! Test-only contracts for actual engine/recovery runs.
//!
//! Pin event-kind order, dense sequence numbers, and the terminal outcome.
//! Require a numeric timestamp without pinning its value or using it for order.
//! Additional fields on known events are allowed; extra events are not, with
//! one carve-out: additive DeepThink (`dt_*`) and subagent
//! (`subagent_spawn`/`subagent_finish`/`subagent_retry`) telemetry is accepted
//! as an interleaving because it is orthogonal to the lifecycle trace, and it
//! still must carry a numeric `ts` and a dense `n`. Unknown kinds are rejected.
use crate::journal::JournalEvent;
use serde_json::Value;

/// Contract-specific event kinds are compared exactly; additive telemetry from
/// DeepThink/subagents is accepted as an interleaving because it is orthogonal
/// to the lifecycle trace. The caller has already asserted every event carries
/// a kind, so `None` here is unreachable and kept as a loud sentinel.
fn lifecycle_kinds(events: &[JournalEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event.kind() {
            Some(kind) if is_additive_kind(kind) => None,
            Some(kind) => Some(kind),
            None => Some("<missing>"),
        })
        .collect()
}

fn is_additive_kind(kind: &str) -> bool {
    kind.starts_with("dt_")
        || matches!(
            kind,
            "subagent_spawn" | "subagent_finish" | "subagent_retry"
        )
}

pub(crate) fn assert_case(id: &str, events: &[JournalEvent]) {
    let manifest: Value = serde_json::from_str(include_str!(
        "../tests/fixtures/engine/differential_cases.json"
    ))
    .unwrap();
    let case = manifest["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["id"] == id)
        .unwrap_or_else(|| panic!("unknown trace contract: {id}"));
    for (index, event) in events.iter().enumerate() {
        assert!(
            event.get("ts").and_then(Value::as_f64).is_some(),
            "missing or non-numeric required ts for {id} at {index}"
        );
        assert!(
            event.kind().is_some(),
            "missing required kind for {id} at {index}"
        );
    }
    let expected = case["journal_kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kind| kind.as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        lifecycle_kinds(events),
        expected,
        "exact trace differs for {id}"
    );
    for (index, event) in events.iter().enumerate() {
        assert_eq!(
            event.n(),
            Some(index as u64),
            "dense event identity for {id}"
        );
    }
    if id == "resume_facts" {
        let summary = crate::recover_events(events).unwrap();
        assert!(summary.requires_operator_review());
        assert_eq!(
            serde_json::to_value(summary.disposition).unwrap(),
            case["terminal"]
        );
    } else {
        let terminals = events
            .iter()
            .filter(|event| event.kind() == Some("turn_end"))
            .collect::<Vec<_>>();
        assert_eq!(terminals.len(), 1, "exactly one terminal for {id}");
        assert_eq!(terminals[0].get("reason"), Some(&case["terminal"]));
        assert_eq!(
            events
                .iter()
                .rev()
                .find(|event| !event.kind().is_some_and(is_additive_kind))
                .and_then(JournalEvent::kind),
            Some("turn_end")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::assert_case;
    use crate::journal::JournalEvent;
    use serde_json::{json, Value};

    fn clean_completion_events() -> Vec<JournalEvent> {
        [
            ("turn_start", json!({})),
            ("user", json!({})),
            ("provider_request", json!({})),
            ("provider_done", json!({})),
            ("assistant", json!({})),
            ("turn_end", json!({"reason": "done"})),
        ]
        .into_iter()
        .enumerate()
        .map(|(n, (kind, fields))| {
            let mut fields = fields.as_object().cloned().unwrap_or_default();
            fields.insert("kind".into(), Value::String(kind.into()));
            fields.insert("n".into(), json!(n));
            fields.insert("ts".into(), json!(n));
            JournalEvent { fields }
        })
        .collect()
    }

    #[test]
    fn additive_unknown_fields_are_tolerated_by_the_contract() {
        let mut events = clean_completion_events();
        events[3]
            .fields
            .insert("future_provider_metric".into(), json!({"p95_ms": 12}));

        assert_case("clean_completion", &events);
        assert_eq!(
            events[3].get("future_provider_metric"),
            Some(&json!({"p95_ms": 12}))
        );
    }

    #[test]
    fn event_order_is_stable_and_reordering_is_rejected() {
        let mut events = clean_completion_events();
        events.swap(3, 4);

        let message = rejection_message(|| assert_case("clean_completion", &events));
        assert!(
            message.contains("exact trace differs for clean_completion"),
            "unexpected rejection: {message}"
        );
    }

    #[test]
    fn missing_required_timestamp_is_rejected() {
        let mut events = clean_completion_events();
        events[2].fields.remove("ts");

        let message = rejection_message(|| assert_case("clean_completion", &events));
        assert!(
            message.contains("missing or non-numeric required ts for clean_completion at 2"),
            "unexpected rejection: {message}"
        );
    }

    #[test]
    fn non_numeric_timestamp_is_rejected() {
        let mut events = clean_completion_events();
        events[4]
            .fields
            .insert("ts".into(), Value::String("now".into()));

        let message = rejection_message(|| assert_case("clean_completion", &events));
        assert!(
            message.contains("missing or non-numeric required ts for clean_completion at 4"),
            "unexpected rejection: {message}"
        );
    }

    /// Build a clean-completion-style trace with additive DeepThink/subagent
    /// rows interleaved at fixed slots, renumbering `n` densely.
    fn completion_with_additive_rows() -> Vec<JournalEvent> {
        let base = [
            ("turn_start", json!({})),
            ("user", json!({})),
            ("provider_request", json!({})),
            ("provider_done", json!({})),
            ("assistant", json!({})),
            ("turn_end", json!({"reason": "done"})),
        ];
        let mut rows: Vec<(&str, Value)> = Vec::new();
        for (kind, fields) in base {
            rows.push((kind, fields));
            if kind == "provider_done" {
                rows.push(("dt_phase", json!({"run": "r1", "phase": "research"})));
                rows.push((
                    "dt_probe",
                    json!({"run": "r1", "cid": "h1", "verdict": "PASS"}),
                ));
            }
            if kind == "assistant" {
                rows.push(("subagent_spawn", json!({"handle": "h1", "task": "t"})));
                rows.push(("subagent_finish", json!({"handle": "h1", "result": "ok"})));
            }
        }
        rows.into_iter()
            .enumerate()
            .map(|(n, (kind, fields))| {
                let mut fields = fields.as_object().cloned().unwrap_or_default();
                fields.insert("kind".into(), Value::String(kind.into()));
                fields.insert("n".into(), json!(n));
                fields.insert("ts".into(), json!(n));
                JournalEvent { fields }
            })
            .collect()
    }

    #[test]
    fn additive_deepthink_and_subagent_rows_do_not_false_mismatch() {
        let events = completion_with_additive_rows();
        assert_case("clean_completion", &events);
    }

    #[test]
    fn additive_rows_still_require_dense_n_and_numeric_ts() {
        let mut events = completion_with_additive_rows();
        // The terminal must remain the last non-additive event.
        let last = events.last_mut().unwrap();
        last.fields
            .insert("kind".into(), Value::String("dt_phase".into()));
        let message = rejection_message(|| assert_case("clean_completion", &events));
        assert!(
            message.contains("exactly one terminal") || message.contains("exact trace differs"),
            "a replaced terminal must be rejected: {message}"
        );

        // Strip one additive row's `n`: the dense identity check must reject.
        let mut events = completion_with_additive_rows();
        let dt = events
            .iter_mut()
            .find(|event| event.kind() == Some("dt_probe"))
            .unwrap();
        dt.fields.remove("n");
        let message = rejection_message(|| assert_case("clean_completion", &events));
        assert!(
            message.contains("dense event identity"),
            "a gapped additive row must be rejected: {message}"
        );
    }

    #[test]
    fn an_empty_stream_is_a_clean_rejection_not_an_unwrap_panic() {
        let message = rejection_message(|| assert_case("clean_completion", &[]));
        assert!(
            message.contains("exact trace differs"),
            "an empty trace must be a clean contract rejection: {message}"
        );
    }

    #[test]
    fn an_unknown_extra_kind_is_still_a_mismatch() {
        let mut events = clean_completion_events();
        // Insert a genuinely unknown kind (not additive vocabulary) at a slot.
        let mut fields = serde_json::Map::new();
        fields.insert("kind".into(), Value::String("mystery_row".into()));
        fields.insert("ts".into(), json!(6.5));
        events.push(JournalEvent { fields });
        // Renumber `n` densely? The contract requires dense identity, so add n.
        events
            .last_mut()
            .unwrap()
            .fields
            .insert("n".into(), json!(6));

        let message = rejection_message(|| assert_case("clean_completion", &events));
        assert!(
            message.contains("exact trace differs"),
            "an unknown extra kind must still be rejected: {message}"
        );
    }

    /// Run a contract check that must reject the trace and return the panic
    /// message, so the tests assert the diagnostic and not merely a panic.
    fn rejection_message(check: impl FnOnce() + std::panic::UnwindSafe) -> String {
        let payload = std::panic::catch_unwind(check).expect_err("contract must reject");
        *payload
            .downcast::<String>()
            .expect("contract rejections carry a message")
    }
}
