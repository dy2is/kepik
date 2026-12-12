//! M6 lane 11 — advanced builtin tool families.
//!
//! These tests pin the quarantine contract from `docs/M6-GATE-GAPS.md`
//! (blocker H item 39): every advanced family is described but unavailable,
//! the dispatch seam is fail-closed, and read-only projections delegate to the
//! existing pure modules rather than re-implementing them.

use kepik_core::engine::recovery::recover_native_events;
use kepik_core::memory::consolidation::promotion_candidates;
use kepik_core::memory::slate_legacy::{scan_subagents, SubagentRuntimeEntry};
use kepik_core::memory::workstate_projection::TaskProjection;
use kepik_core::native_journal::NativeEvent;
use kepik_core::tools::families::{
    all_unavailable, descriptor_for, descriptors, dispatch, read_only_view, FamilyDispatchRequest,
    FamilyId, FamilyReadOnlyInput, ReadOnlyViewKind, ReceiptShape,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

fn input(journal_events: Vec<Value>) -> FamilyReadOnlyInput {
    FamilyReadOnlyInput {
        journal_events,
        native_events: Vec::new(),
    }
}

fn native_input(events: Vec<NativeEvent>) -> FamilyReadOnlyInput {
    FamilyReadOnlyInput {
        journal_events: Vec::new(),
        native_events: events,
    }
}

fn native(seq: u64, kind: &str) -> NativeEvent {
    NativeEvent {
        schema: "kepik.native-journal.v1".into(),
        seq,
        event_id: format!("ev-{seq}"),
        ts: 1.0,
        kind: kind.into(),
        payload: Map::new(),
        legacy: None,
        extra: Map::new(),
    }
}

// ---------------------------------------------------------------------------
// Descriptors
// ---------------------------------------------------------------------------

#[test]
fn descriptors_are_complete_deterministic_and_unavailable() {
    let first = descriptors();
    let second = descriptors();
    assert_eq!(first, second);
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap(),
        "descriptor serialization must be deterministic"
    );

    assert_eq!(first.len(), FamilyId::ALL.len());
    for descriptor in &first {
        assert!(
            descriptor.is_complete(),
            "{:?} is incomplete",
            descriptor.family
        );
        assert!(
            !descriptor.available,
            "{:?} must stay unavailable",
            descriptor.family
        );
        assert!(!descriptor.unavailable_reason.trim().is_empty());
        assert!(descriptor.policy.read_capability);
        assert!(!descriptor.policy.write_capability);
        assert!(!descriptor.policy.network_capability);
        assert!(
            matches!(descriptor.receipt, ReceiptShape::ProjectionOnly)
                || matches!(descriptor.receipt, ReceiptShape::ParentAndChildResults)
        );
    }
    assert!(all_unavailable());
}

#[test]
fn descriptor_families_match_the_reserved_enum() {
    let described = descriptors()
        .into_iter()
        .map(|descriptor| descriptor.family)
        .collect::<Vec<_>>();
    assert_eq!(described, FamilyId::ALL.to_vec());

    for family in FamilyId::ALL {
        let descriptor = descriptor_for(family);
        assert_eq!(descriptor.family, family);
        assert_eq!(
            descriptor.policy.policy_family,
            format!("family:{}", family.as_str())
        );
    }
}

#[test]
fn every_family_declares_a_distinct_read_only_view() {
    let views = descriptors()
        .into_iter()
        .map(|descriptor| descriptor.read_only_view)
        .collect::<Vec<_>>();
    assert_eq!(
        views,
        vec![
            ReadOnlyViewKind::MemoryCandidates,
            ReadOnlyViewKind::WorkStateProjection,
            ReadOnlyViewKind::RecoveryFacts,
            ReadOnlyViewKind::SubAgentRegistry,
            ReadOnlyViewKind::DeepthinkRuns,
        ]
    );
}

// ---------------------------------------------------------------------------
// Fail-closed dispatch
// ---------------------------------------------------------------------------

#[test]
fn dispatch_is_unavailable_for_every_family_and_hostile_argument() {
    let hostile = [
        json!({"path": "/etc/passwd"}),
        json!({"path": "../../secrets"}),
        json!({"cmd": "rm -rf /"}),
        json!({"cmd": "curl http://127.0.0.1:8790"}),
        json!({"url": "https://169.254.169.254/latest/meta-data/"}),
        json!({"handle": "sa-1", "op": "kill"}),
        json!({}),
    ];

    for family in FamilyId::ALL {
        for arguments in &hostile {
            let outcome = dispatch(FamilyDispatchRequest {
                family,
                call_id: format!("call-{}", family.as_str()),
                arguments: arguments.clone(),
            });
            let error = outcome.expect_err("every family dispatch must be refused");
            assert_eq!(error.family, family);
            assert!(!error.reason.trim().is_empty());
        }
    }
}

#[test]
fn read_only_view_rejects_missing_native_events_for_projection_families() {
    for family in [FamilyId::State, FamilyId::Orchestration] {
        let error = read_only_view(family, &FamilyReadOnlyInput::default())
            .expect_err("projection families require native events");
        assert!(error.contains("native journal events"), "{error}");
    }
}

// ---------------------------------------------------------------------------
// Read-only-view equivalence with the existing pure modules
// ---------------------------------------------------------------------------

#[test]
fn read_only_view_memory_equals_the_pure_module() {
    let events = vec![json!({
        "n": 1,
        "kind": "tool_result",
        "text": "We decided to pin the retry budget to three."
    })];
    let direct = promotion_candidates(&events, usize::MAX);
    assert!(
        !direct.is_empty(),
        "fixture must produce at least one promotion candidate"
    );
    let expected: Vec<Value> = direct
        .iter()
        .map(|candidate| {
            json!({
                "text": candidate.text,
                "topic": candidate.topic,
                "key": candidate.key,
                "source": candidate.source,
                "kind": candidate.kind,
            })
        })
        .collect();

    let view = read_only_view(FamilyId::Memory, &input(events)).unwrap();
    assert_eq!(view.family, FamilyId::Memory);
    assert_eq!(view.kind, ReadOnlyViewKind::MemoryCandidates);
    assert_eq!(view.payload, Value::Array(expected));
}

#[test]
fn read_only_view_state_equals_the_pure_module() {
    let events = vec![native(0, "noop")];
    let direct = TaskProjection::reduce(&events).unwrap();
    let expected = serde_json::to_value(&direct).unwrap();

    let view = read_only_view(FamilyId::State, &native_input(events)).unwrap();
    assert_eq!(view.kind, ReadOnlyViewKind::WorkStateProjection);
    assert_eq!(view.payload, expected);
}

#[test]
fn read_only_view_orchestration_equals_the_pure_module() {
    let events = vec![native(0, "noop")];
    let direct = recover_native_events(&events).unwrap();
    let expected = serde_json::to_value(&direct).unwrap();

    let view = read_only_view(FamilyId::Orchestration, &native_input(events)).unwrap();
    assert_eq!(view.kind, ReadOnlyViewKind::RecoveryFacts);
    assert_eq!(view.payload, expected);
}

#[test]
fn read_only_view_sub_agent_equals_the_pure_module() {
    let events = vec![
        json!({"kind": "subagent_spawn", "handle": "sa-1", "task": "inspect parser", "n": 1}),
        json!({
            "kind": "subagent_finish",
            "handle": "sa-1",
            "status": "finished",
            "report_path": "reports/parser.md",
            "n": 2
        }),
    ];
    let direct = scan_subagents(&events, None::<&BTreeMap<String, SubagentRuntimeEntry>>);
    assert_eq!(direct.len(), 1);
    let expected = serde_json::to_value(&direct).unwrap();

    let view = read_only_view(FamilyId::SubAgent, &input(events)).unwrap();
    assert_eq!(view.kind, ReadOnlyViewKind::SubAgentRegistry);
    assert_eq!(view.payload, expected);
}

#[test]
fn read_only_view_deepthink_shape_is_frozen() {
    let events = vec![
        json!({"kind": "dt_phase", "run": "r1", "task": "find the bug", "phase": "opened", "n": 1, "ts": 10.0}),
        json!({"kind": "dt_candidate", "run": "r1", "cid": "c1", "claim": "x", "n": 2}),
    ];
    let view = read_only_view(FamilyId::Deepthink, &input(events)).unwrap();
    assert_eq!(view.kind, ReadOnlyViewKind::DeepthinkRuns);
    assert_eq!(
        view.payload,
        json!([{"run": "r1", "task": "find the bug", "phase": "opened", "closed": false, "last_ev": 2}])
    );
}

// ---------------------------------------------------------------------------
// No effect path
// ---------------------------------------------------------------------------

#[test]
fn families_source_has_no_filesystem_process_or_network_path() {
    // The family module is a pure descriptor/view seam. Any future executor
    // must not be added here: this guard fails on effect-capable code tokens.
    const SOURCE: &str = include_str!("../src/tools/families.rs");
    for forbidden in [
        "std::fs",
        "std::process",
        "std::net",
        "std::os::unix::process",
        "Command::new",
        "OpenOptions",
        "File::open",
        "File::create",
        "TcpStream",
        "UdpSocket",
        "UnixStream",
        "tokio::net",
        "tokio::process",
        "reqwest",
        "hyper::",
    ] {
        assert!(
            !SOURCE.contains(forbidden),
            "families.rs must not contain effect-capable token `{forbidden}`"
        );
    }
}
