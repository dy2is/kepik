//! M7 regressions at the public projection, budget, and engine boundaries.

use kepik_core::context_pipeline::map_projection;
use kepik_core::engine_error::EngineError;
use kepik_core::memory::context_assembly::{
    AssemblyBudgets, BreakpointReport, ContextStats, H130Report, PressureStats,
};
use kepik_core::memory::context_engine::{cache_breakpoints, Projection, StaticPrefix, TailSlot};
use kepik_core::memory::project_reader::ContextMessage;
use kepik_core::provider::ProjectedRequest;
use kepik_core::{Engine, Journal, NativeJournal, TurnBudget};
use serde_json::{json, Map};
use std::io::ErrorKind;
use std::time::Instant;

fn message(role: &str, text: &str) -> ContextMessage {
    ContextMessage {
        role: role.into(),
        text: text.into(),
        ..Default::default()
    }
}

fn stats(breakpoints: BreakpointReport) -> ContextStats {
    ContextStats {
        budgets: AssemblyBudgets {
            available: 32_768,
            recall_tokens: 0,
            recall_slot_chars: 0,
            anchor_chars: 0,
            state_chars: 0,
            keystone_cap: 0,
            known_cap: 0,
            tail_total_cap: 0,
            tool_chars: 0,
        },
        role_mapping: vec![],
        gaps: vec![],
        recall: Default::default(),
        h130: H130Report {
            messages: 0,
            total_messages: 0,
            prefix_chars: 0,
            prefix_ratio: 0.0,
        },
        breakpoints,
        pin_count: 0,
        pins_seated_at: None,
        slate_empty_fallback: false,
        anchor_version: String::new(),
        strict_notes: vec![],
        pressure: PressureStats {
            available: 32_768,
            effective_available: 32_768,
            before_tokens: 0,
            final_tokens: 0,
            fits: true,
            micro_compact: Default::default(),
            micro_note: None,
            rungs: vec![],
            omitted_input_media_n: None,
            input_image_omission: None,
            banner: None,
            anchor_dropped: false,
            pins_survive: true,
            work_state_survives: true,
            static_floor_error: None,
            degraded_event: None,
            metrics_event: None,
            fold_proposal: None,
            economic_selection: Vec::new(),
            economic_target: None,
            economic_decision: String::new(),
            economic_tools_hash: String::new(),
            economic_prefix_hash: String::new(),
        },
        evidence: Default::default(),
        subagents: Default::default(),
        mission: Default::default(),
    }
}

fn prefix_bytes(request: &ProjectedRequest, through: usize) -> Vec<u8> {
    serde_json::to_vec(&(&request.system, &request.messages[..=through])).unwrap()
}

#[test]
fn projected_cache_prefix_bytes_are_stable_as_dynamic_seats_change() {
    let tools = [json!({"name": "read", "input_schema": {"type": "object"}})];
    let system = "Inspect the workspace.\nReport what you find.";
    let prefix = StaticPrefix::new(&tools, system, "Inspect the example.", 256);
    let mut projection = Projection::new(prefix.clone());
    projection.push_history(message("user", "Inspect the example."));
    projection.push_history(message("assistant", "I found an example."));
    projection
        .tail_mut()
        .set(TailSlot::Known, "known:\n- first fact");
    projection
        .tail_mut()
        .set(TailSlot::Recall, "Recall: initial note");
    projection
        .tail_mut()
        .set(TailSlot::Keystone, "<work-state>first pass</work-state>");
    let report = stats(cache_breakpoints(&projection).into());
    let first = map_projection(&projection.messages(), &report).unwrap();

    projection
        .tail_mut()
        .set(TailSlot::Known, "known:\n- revised fact");
    projection.tail_mut().set(TailSlot::Recall, "");
    projection
        .tail_mut()
        .set(TailSlot::Keystone, "<work-state>second pass</work-state>");
    let report = stats(cache_breakpoints(&projection).into());
    let second = map_projection(&projection.messages(), &report).unwrap();

    assert_eq!(first.cache_breakpoints, [1, 3]);
    assert_eq!(second.cache_breakpoints, first.cache_breakpoints);
    assert_eq!(second.system, system);
    assert_eq!(second.messages[0].role, "system");
    assert_eq!(second.messages[0].content, prefix.messages()[0].text);
    assert!(second.messages[0].content.contains("input_schema"));
    assert_eq!(second.messages[1].role, "user");
    assert_eq!(second.messages[1].content, prefix.messages()[2].text);
    for seat in first.cache_breakpoints.iter().copied() {
        assert_eq!(prefix_bytes(&first, seat), prefix_bytes(&second, seat));
    }
    let suffix = |request: &ProjectedRequest| {
        request.messages[4..]
            .iter()
            .map(|message| (message.role.clone(), message.content.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(suffix(&first).len(), 3);
    assert_eq!(
        suffix(&second),
        [
            ("system".into(), "known:\n- revised fact".into()),
            ("user".into(), "<work-state>second pass</work-state>".into()),
        ]
    );
}

#[test]
fn a_cache_seat_with_only_malformed_tool_calls_omits_volatile_tail_cleanly() {
    let prefix = StaticPrefix::new(&[], "", "Inspect the example.", 256);
    let mut projection = Projection::new(prefix);
    projection.push_history(ContextMessage {
        tool_calls: Some(vec![json!({"id": "missing-name"}), json!({"name": "read"})]),
        ..message("assistant", "")
    });
    projection
        .tail_mut()
        .set(TailSlot::Keystone, "<work-state>next step</work-state>");
    let report = stats(cache_breakpoints(&projection).into());
    let request = map_projection(&projection.messages(), &report).unwrap();
    assert!(
        request
            .cache_breakpoints
            .iter()
            .all(|&idx| idx < request.messages.len()),
        "breakpoints must stay within projected messages: {:?}",
        request.cache_breakpoints
    );
    assert_eq!(request.cache_breakpoints, vec![1]);
}

#[test]
fn no_history_shares_the_static_seat_even_with_a_volatile_tail() {
    let mut projection = Projection::new(StaticPrefix::new(&[], "", "Task", 256));
    projection
        .tail_mut()
        .set(TailSlot::Keystone, "<work-state>pending</work-state>");
    let report = stats(cache_breakpoints(&projection).into());
    let request = map_projection(&projection.messages(), &report).unwrap();
    assert!(request.system.is_empty());
    assert_eq!(request.cache_breakpoints, [1]);
    assert_eq!(request.messages.len(), 3);
    assert!(request.messages[1].content.starts_with("<work-anchor"));
    assert_eq!(
        request.messages[2].content,
        "<work-state>pending</work-state>"
    );
}

#[test]
fn turn_budget_compares_at_the_limit_without_wrapping() {
    let now = Instant::now();
    let budget = TurnBudget {
        max_steps: Some(u32::MAX),
        max_requests: Some(u32::MAX),
        max_seconds: Some(u64::MAX),
    };
    assert_eq!(budget.check(u32::MAX - 1, u32::MAX - 1, now), None);
    assert_eq!(budget.check(u32::MAX, u32::MAX, now), Some("steps"));
    assert_eq!(budget.check(u32::MAX - 1, u32::MAX, now), Some("requests"));
    let unlimited = TurnBudget {
        max_steps: None,
        max_requests: None,
        max_seconds: None,
    };
    assert_eq!(unlimited.check(u32::MAX, u32::MAX, now), None);

    let mut zero = TurnBudget {
        max_steps: Some(0),
        max_requests: Some(0),
        max_seconds: Some(0),
    };
    assert_eq!(zero.check(0, 0, now), Some("steps"));
    zero.max_steps = None;
    assert_eq!(zero.check(0, 0, now), Some("requests"));
    zero.max_requests = None;
    assert_eq!(zero.check(0, 0, now), Some("wall_time"));
}

#[tokio::test]
async fn engine_does_not_acknowledge_a_refused_journal_write() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let home = root.path().join("state");
    let flat = Journal::new(&home, "flat").unwrap();
    let native = NativeJournal::create_session(&home, "native", Map::new()).unwrap();
    let flat_path = flat.events_path().to_owned();
    let native_path = native.path().to_owned();
    let endpoint = "http://127.0.0.1:0";
    let mut flat =
        Engine::new_with_workspace(&home, "flat", &workspace, endpoint, "", "fixture").unwrap();
    let mut native =
        Engine::new_native_with_workspace(native, &workspace, endpoint, "", "fixture").unwrap();

    for (engine, path) in [(&mut flat, flat_path), (&mut native, native_path)] {
        let before = std::fs::read(&path);
        std::fs::write(path.with_file_name(".restore-intent.json"), "{}").unwrap();
        let mut emitted = vec![];
        let error = engine
            .chat_events("A turn that must not start", |event| emitted.push(event))
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                EngineError::Journal {
                    kind: Some(ErrorKind::WouldBlock),
                    ..
                }
            ),
            "{error:?}"
        );
        assert!(
            emitted.is_empty(),
            "no event may acknowledge a blocked append"
        );
        match before {
            Ok(bytes) => assert_eq!(std::fs::read(&path).unwrap(), bytes),
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::NotFound);
                assert!(!path.try_exists().unwrap());
            }
        }
    }
}
