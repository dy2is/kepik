use kepik_core::memory::evidence::{evidence_block, EvidenceInput};
use kepik_core::memory::mission_packet::{mission_source, MissionSnapshot};
use kepik_core::memory::mission_packet::{
    render_mission_packet, MissionEnvOptions, MissionExtractionKind, MissionSource, MissionSources,
};
use kepik_core::memory::pager::ScratchWriter;
use kepik_core::memory::workstate_projection::TaskProjection;
use kepik_core::memory::workstate_render::RenderInputs;
use kepik_core::memory::workstate_rollback::rollback_from_event;
use kepik_core::native_journal::NativeEvent;
use serde_json::{json, Value};
use std::cell::Cell;

struct UnresolvedScratch {
    calls: Cell<usize>,
}

impl UnresolvedScratch {
    fn new() -> Self {
        Self {
            calls: Cell::new(0),
        }
    }
}

impl ScratchWriter for UnresolvedScratch {
    fn offload(&self, _tag: &str, _content: &str) -> Option<String> {
        self.calls.set(self.calls.get() + 1);
        Some("scratch/missing-evidence.txt".to_owned())
    }

    fn stored_bytes(&self, _path: &str) -> Option<u64> {
        None
    }
}

fn uncertain_events(count: usize) -> Vec<Value> {
    (0..count)
        .flat_map(|index| {
            let id = format!("call-{index}");
            vec![
                json!({
                    "n": (index * 2 + 1) as u64,
                    "kind": "assistant",
                    "text": "try",
                    "tool_calls": [{
                        "id": id,
                        "name": "edit",
                        "arguments": {"path": format!("src/file-{index}.rs")}
                    }]
                }),
                json!({
                    "n": (index * 2 + 2) as u64,
                    "kind": "action",
                    "call_id": format!("call-{index}")
                }),
            ]
        })
        .collect()
}

#[test]
fn evidence_does_not_mark_a_nonzero_exit_as_verified_when_text_claims_success() {
    let events = vec![
        json!({
            "n": 1,
            "kind": "assistant",
            "text": "The tests passed.",
            "tool_calls": [{
                "id": "run-1",
                "name": "exec",
                "arguments": {"cmd": "pytest -q"}
            }]
        }),
        json!({
            "n": 2,
            "kind": "tool_result",
            "call_id": "run-1",
            "status": "succeeded",
            "text": "5 passed",
            "exit_code": 1
        }),
    ];
    let scratch = UnresolvedScratch::new();
    let render = evidence_block(
        &events,
        &EvidenceInput {
            journal: Some("events.jsonl"),
            visible_since: None,
            scratch: &scratch,
        },
    );

    assert_eq!(
        render.verify_count, 0,
        "the receipt's nonzero exit is authoritative"
    );
    assert!(!render.text.contains("✓verify"));
    assert!(
        render
            .text
            .contains("run-1 exec pytest -q -> failed (event 2)"),
        "a nonzero exit must not render as a successful operation: {}",
        render.text
    );
}

#[test]
fn evidence_never_publishes_an_unresolved_offload_pointer() {
    let scratch = UnresolvedScratch::new();
    let render = evidence_block(
        &uncertain_events(13),
        &EvidenceInput {
            journal: Some("events.jsonl"),
            visible_since: Some(0),
            scratch: &scratch,
        },
    );

    assert_eq!(scratch.calls.get(), 1);
    assert!(render.offload_failed);
    assert_eq!(render.offload_path, None);
    assert!(!render.text.contains("full index:"));
    assert!(render.text.contains("13 uncertain operations"));
}

#[test]
fn rollback_rejects_a_snapshot_without_wseq_before_transforming_records() {
    let snapshot = json!({
        "schema": "kepik.workstate/2",
        "watermark": 4,
        "tasks": {"t1": {"status": "active", "updated_ev": 4}},
        "attempts": {},
        "hypotheses": {},
        "decisions": {},
        "notes": {},
        "held": {}
    });

    let error =
        rollback_from_event(&snapshot, 4).expect_err("wseq is required for monotone rollback");
    assert!(error.to_string().contains("wseq"));
    assert_eq!(snapshot["tasks"]["t1"]["status"], "active");
}

#[test]
fn rollback_preserves_wseq_and_all_record_identity_across_repeated_cuts() {
    let snapshot = json!({
        "schema": "kepik.workstate/2",
        "watermark": 20,
        "wseq": 99,
        "tasks": {
            "t1": {"id": "t1", "status": "active", "updated_ev": 10, "updated_wseq": 80}
        },
        "attempts": {
            "a1": {"id": "a1", "verdict": "failed", "last_ev": 10, "wseq": 90}
        },
        "hypotheses": {
            "h1": {"id": "h1", "status": "testing", "ev": 10, "wseq": 91}
        },
        "decisions": {
            "d1": {"id": "d1", "status": "active", "ev": 10, "wseq": 92}
        },
        "notes": {
            "1": {"id": 1, "status": "active", "ev": 10, "wseq": 93}
        },
        "held": {
            "/workspace/a": {"path": "/workspace/a", "stale": false, "last_ev": 10}
        },
        "unknown": {"keep": ["this"]}
    });

    let rolled = rollback_from_event(&snapshot, 10).expect("valid rollback");
    assert_eq!(rolled.snapshot["wseq"], 99);
    assert_eq!(rolled.snapshot["unknown"], snapshot["unknown"]);
    assert_eq!(rolled.snapshot["tasks"]["t1"]["id"], "t1");
    assert_eq!(rolled.snapshot["attempts"]["a1"]["verdict"], "rolled_back");
    assert_eq!(rolled.snapshot["hypotheses"]["h1"]["status"], "superseded");
    assert_eq!(rolled.snapshot["decisions"]["d1"]["status"], "rolled_back");
    assert_eq!(rolled.snapshot["notes"]["1"]["status"], "dropped");
    assert_eq!(rolled.snapshot["held"]["/workspace/a"]["stale"], true);

    let repeated = rollback_from_event(&rolled.snapshot, 10).expect("rollback is idempotent");
    assert_eq!(repeated.changed_records, 0);
    assert_eq!(repeated.snapshot["wseq"], 99);
}

#[test]
fn evidence_verifies_the_full_receipt_not_the_preview_or_assistant_claim() {
    let request = json!({"n": 1, "kind": "assistant", "text": "5 passed",
        "tool_calls": [{"id": "run", "name": "exec", "arguments": {"cmd": "cargo test"}}]});
    let scratch = UnresolvedScratch::new();
    let input = EvidenceInput {
        journal: None,
        visible_since: None,
        scratch: &scratch,
    };
    assert_eq!(
        evidence_block(std::slice::from_ref(&request), &input).verify_count,
        0
    );
    for (text, expected) in [
        (format!("5 passed {}\n1 failed", "é".repeat(400)), 0),
        (format!("{}\n5 passed, 0 failed", "é".repeat(400)), 1),
    ] {
        let events = [
            request.clone(),
            json!({"n": 2, "kind": "tool_result", "call_id": "run",
            "status": "succeeded", "exit_code": 0, "text": text}),
        ];
        assert_eq!(evidence_block(&events, &input).verify_count, expected);
    }
}

fn project(rows: &[(&str, Value)]) -> TaskProjection {
    let events: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(seq, (kind, payload))| NativeEvent {
            schema: "kepik.rust.session/1".into(),
            seq: seq as u64,
            event_id: format!("test-{seq}"),
            ts: 0.0,
            kind: (*kind).into(),
            payload: payload.as_object().unwrap().clone(),
            legacy: None,
            extra: Default::default(),
        })
        .collect();
    TaskProjection::reduce(&events).unwrap()
}

#[test]
fn native_rollback_at_zero_retires_the_first_task() {
    let state = project(&[("task", json!({"items": [{"id": "t1", "status": "active"}]}))]);
    let snapshot = state.to_workstate_snapshot();
    let rolled = rollback_from_event(&snapshot, 0).unwrap();
    assert_eq!(rolled.snapshot["tasks"]["t1"]["status"], "rolled_back");
    assert_eq!(rolled.snapshot["wseq"], snapshot["wseq"]);
}

#[test]
fn render_does_not_treat_task_claims_or_rolled_back_attempts_as_verified() {
    let mut state = project(&[
        (
            "task",
            json!({"items": [
                {"id": "t2", "text": "claimed", "status": "done", "verified": "a:a404"},
                {"id": "t1", "text": "tested", "status": "done"}
            ]}),
        ),
        (
            "action",
            json!({"call_id": "test", "name": "exec", "arguments": {"cmd": "cargo test"}}),
        ),
        (
            "tool_result",
            json!({"call_id": "test", "name": "exec", "status": "succeeded", "exit_code": 0, "text": "5 passed"}),
        ),
        ("attempt", json!({"call_id": "test", "goal_id": "t1"})),
    ]);
    let inputs = RenderInputs::default();
    let anchor = state.render_anchor_body(1200, "", &[]);
    assert!(
        anchor.lines().any(|line| line == "verified done: t1"),
        "{anchor}"
    );
    let before = state.render_state(4800, "", &inputs);
    assert!(before.contains("t2. claimed (unverified)"), "{before}");
    let rolled = rollback_from_event(&state.to_workstate_snapshot(), 2).unwrap();
    state.watermark = rolled.cut_event_seq;
    state.attempts = serde_json::from_value(rolled.snapshot["attempts"].clone()).unwrap();
    let after = state.render_state(4800, "", &inputs);
    assert!(after.contains("t1. tested (unverified)"), "{after}");
    assert!(!state
        .render_anchor_body(1200, "", &[])
        .contains("verified done"));
}

#[test]
fn mission_metadata_ignores_payload_headings_and_partial_structural_headings() {
    let source = mission_source(&[json!({"n": 1, "kind": "user", "text": "inspect"})]);
    // Leave enough room to cut inside the structural env heading, not before it.
    let kern_md = format!("### env facts\n{}", "é".repeat(170));
    let facts = [kepik_core::memory::mission_packet::MissionEnvFact {
        text: "inspect this".into(),
        created: 0.0,
    }];
    let snapshot = MissionSnapshot::default();
    let sources = MissionSources {
        repo_ctx_present: false,
        kern_md: Some(&kern_md),
        env_facts: &facts,
        index: Some(&snapshot),
        env: MissionEnvOptions::default(),
    };
    let render = render_mission_packet(&source, &sources, 0);
    assert!(render.truncated);
    assert!(render.text.contains("\n### env facts\n"));
    assert!(render.text.contains("\n### en\n...[truncated]"));
    assert_eq!(render.sections, ["KERN.md"]);
    assert_eq!(render.dropped_sections, ["env facts"]);
    assert_eq!(render.env_lines, 0);
}

#[test]
fn render_state_is_byte_stable_across_call_order_and_record_insertion_order() {
    let rows: [(&str, Value); 6] = [
        (
            "task",
            json!({"items": [
                {"id": "t1", "text": "ship it", "status": "active"},
                {"id": "t2", "text": "done one", "status": "done"}
            ]}),
        ),
        (
            "task",
            json!({"items": [{"id": "t3", "text": "later", "status": "pending"}]}),
        ),
        (
            "decision",
            json!({"id": "d1", "text": "use the lease", "origin": "user"}),
        ),
        (
            "hypothesis",
            json!({"id": "h1", "statement": "lease fixes it", "status": "testing"}),
        ),
        (
            "attempt",
            json!({"call_id": "x", "verdict": "failed", "target": "pytest -k a",
                           "wseq": 40}),
        ),
        (
            "note",
            json!({"items": [{"id": 1, "text": "fact", "kind": "finding"}]}),
        ),
    ];
    let inputs = RenderInputs::default();
    let first = project(&rows);
    let second = project(&rows);
    let mut third = project(&rows);
    let t1 = third.tasks.remove("t1").unwrap();
    third.tasks.insert("t1".into(), t1);
    let decisions = third.decisions.remove("d1").unwrap();
    third.decisions.insert("d1".into(), decisions);

    let a = first.render_state(2400, "audit the lease", &inputs);
    assert_eq!(a, second.render_state(2400, "audit the lease", &inputs));
    assert_eq!(
        a,
        third.render_state(2400, "audit the lease", &inputs),
        "rendered bytes must not depend on map insertion order"
    );
    assert!(!a.is_empty());
    let anchor = first.render_anchor_body(1200, "", &[]);
    assert_eq!(anchor, second.render_anchor_body(1200, "", &[]));
    assert_eq!(anchor, third.render_anchor_body(1200, "", &[]));
}

#[test]
fn mission_packet_caps_unicode_by_code_point_without_invalid_utf8_or_field_panic() {
    let source = MissionSource {
        n: Some(1),
        latest_user_text: "continue with the plan".to_owned(),
        extraction_text: "continue with the plan".to_owned(),
        extraction_kind: MissionExtractionKind::LatestUser,
    };
    let kern_md = format!("  {}  ", "é".repeat(3000));
    let sources = MissionSources {
        repo_ctx_present: false,
        kern_md: Some(&kern_md),
        env_facts: &[],
        index: None,
        env: MissionEnvOptions::default(),
    };

    let render = render_mission_packet(&source, &sources, 0);
    assert!(render.truncated);
    assert!(render.source_truncated);
    assert_eq!(render.text.matches('é').count(), 192);
    assert_eq!(render.utf8_bytes, render.text.len());
    assert_eq!(render.chars, render.text.chars().count());
    assert!(render
        .text
        .ends_with("\n...[truncated]\n</mission-context>"));
    assert!(!render.text.contains('\u{fffd}'));
}
