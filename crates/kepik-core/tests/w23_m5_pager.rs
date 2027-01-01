use std::{cell::RefCell, collections::HashMap, path::PathBuf};

use kepik_core::memory::{
    context_assembly::{degrade, PressureContext, PressureMessage},
    context_engine::{ContextEngine, MAX_INJECTED_CHARS},
    pager::{materialize, MaterializeInputs, PagerMessage, ScratchWriter},
    tool_retention::select_inline_tool_results,
};
use serde_json::{json, Value};
use tempfile::tempdir;

#[derive(Default)]
struct Scratch {
    files: RefCell<HashMap<String, String>>,
    lie_about_storage: bool,
}

impl Scratch {
    fn lying() -> Self {
        Self {
            lie_about_storage: true,
            ..Self::default()
        }
    }
}

impl ScratchWriter for Scratch {
    fn offload(&self, tag: &str, content: &str) -> Option<String> {
        let path = format!("scratch/{tag}-pointer.txt");
        if !self.lie_about_storage {
            self.files
                .borrow_mut()
                .insert(path.clone(), content.to_owned());
        }
        Some(path)
    }

    fn stored_bytes(&self, path: &str) -> Option<u64> {
        self.files
            .borrow()
            .get(path)
            .map(|content| content.len() as u64)
    }
}

fn tool_events(body: &str) -> Vec<Value> {
    vec![
        json!({
            "n": 1,
            "kind": "assistant",
            "text": "run the tool",
            "tool_calls": [{"id": "call-1", "name": "read", "arguments": {"path": "x"}}]
        }),
        json!({
            "n": 2,
            "kind": "action",
            "call_id": "call-1",
            "name": "read",
            "arguments": {"path": "x"}
        }),
        json!({
            "n": 3,
            "kind": "tool_result",
            "call_id": "call-1",
            "name": "read",
            "status": "succeeded",
            "text": body
        }),
    ]
}

fn tool_message(call_id: &str, text: impl Into<String>) -> PagerMessage {
    PagerMessage {
        role: "tool".into(),
        text: text.into(),
        tool_call_id: Some(call_id.to_owned()),
        ..Default::default()
    }
}

fn user_message(text: impl Into<String>) -> PagerMessage {
    PagerMessage {
        role: "user".into(),
        text: text.into(),
        ..Default::default()
    }
}

fn tool_texts(view: &[PagerMessage]) -> Vec<&str> {
    view.iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.text.as_str())
        .collect()
}

#[test]
fn zero_and_tiny_budgets_keep_a_visible_newest_exchange_without_panicking() {
    let events = tool_events(&"x".repeat(8_000));
    for budget in [0, 1, 2, 899, 900] {
        let scratch = Scratch::default();
        let view = materialize(
            &events,
            &scratch,
            Some(budget),
            &MaterializeInputs::default(),
        );
        let texts = tool_texts(&view);
        assert_eq!(
            texts.len(),
            1,
            "budget {budget} must keep the newest result"
        );
        assert!(
            !texts[0].is_empty(),
            "budget {budget} must not render an empty result"
        );
    }
}

#[test]
fn repeated_materialization_is_byte_deterministic() {
    let events = tool_events(&"deterministic body ".repeat(500));
    let scratch = Scratch::default();
    let first = materialize(
        &events,
        &scratch,
        Some(1_000),
        &MaterializeInputs {
            anchor: Some("<work-anchor version=\"stable\">\nobjective\n</work-anchor>"),
            slate: Some("<work-state>\nready\n</work-state>"),
            protected_call_ids: std::collections::HashSet::new(),
        },
    );
    let second = materialize(
        &events,
        &scratch,
        Some(1_000),
        &MaterializeInputs {
            anchor: Some("<work-anchor version=\"stable\">\nobjective\n</work-anchor>"),
            slate: Some("<work-state>\nready\n</work-state>"),
            protected_call_ids: std::collections::HashSet::new(),
        },
    );
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap()
    );
}

#[test]
fn every_rendered_scratch_pointer_has_verified_storage() {
    let events = tool_events(&"z".repeat(5_000));
    let scratch = Scratch::lying();
    let view = materialize(
        &events,
        &scratch,
        Some(u64::MAX),
        &MaterializeInputs::default(),
    );
    assert!(
        tool_texts(&view)
            .iter()
            .all(|text| !text.contains("full output:")),
        "an unverified full-output pointer must never be rendered"
    );

    let mut compacted = vec![tool_message("call-1", "q".repeat(2_000))];
    let result = kepik_core::memory::pager::micro_compact(
        &mut compacted,
        &tool_events("result body"),
        &scratch,
        99,
        120,
    );
    assert_eq!(result.cleared, 0);
    assert!(compacted[0].text.starts_with('q'));
}

#[test]
fn retention_walk_handles_synthetic_u64_overflow_and_tiny_budgets() {
    let plan = select_inline_tool_results(&[u64::MAX, 1], u64::MAX);
    assert_eq!(plan.keep_inline, vec![0]);
    assert_eq!(plan.budget_used_chars, u64::MAX);
    assert!(!plan.newest_guard_applied);

    let zero = select_inline_tool_results(&[1, 1], 0);
    assert_eq!(zero.keep_inline, vec![0]);
    assert_eq!(zero.budget_used_chars, 0);
}

#[test]
fn pinned_facts_and_keystone_survive_the_tightest_degradation_budget() {
    let pin = "<pinned-facts>\n- retry budget: three attempts\n</pinned-facts>";
    let keystone = "<work-state>\nnext: verify\n</work-state>";
    let view = vec![
        PressureMessage::anchor("<work-anchor version=\"anchor\">\nobjective\n</work-anchor>"),
        PressureMessage::pins(pin),
        PressureMessage::history(user_message("h".repeat(10_000))),
        PressureMessage::keystone(keystone),
    ];
    let events = Vec::new();
    let tools = Vec::new();
    let scratch = Scratch::default();
    let empty = Vec::new();
    let context = PressureContext {
        events: &events,
        system: "system",
        tools: &tools,
        scratch: &scratch,
        available: 0,
        chars_per_token: 3.0,
        media_tokens: Default::default(),
        objective: "objective",
        pin_texts: &empty,
        constraints: &empty,
        fold_failures: 0,
        deterministic_digest_cap: 24,
        reproject: None,
    };
    let outcome = degrade(view, &context);
    assert!(outcome.anchor_dropped || outcome.static_floor_error.is_some());
    assert!(outcome.pins_survive);
    assert!(outcome.work_state_survives);
    assert!(outcome
        .view
        .iter()
        .any(|message| message.message.text == pin));
    assert!(outcome
        .view
        .iter()
        .any(|message| message.message.text == keystone));
}

#[test]
fn context_discovery_and_hydration_are_bounded_and_stable() {
    let root = tempdir().unwrap();
    for directory in ["zeta", "alpha"] {
        std::fs::create_dir(root.path().join(directory)).unwrap();
        std::fs::write(root.path().join(directory).join("target.py"), "x\n").unwrap();
    }
    let engine = ContextEngine::new(root.path()).unwrap();
    let discovered = engine.discover_relevant_files("target.py", 2);
    let relative: Vec<PathBuf> = discovered
        .iter()
        .map(|path| path.strip_prefix(root.path()).unwrap().to_path_buf())
        .collect();
    assert_eq!(
        relative,
        vec![
            PathBuf::from("alpha/target.py"),
            PathBuf::from("zeta/target.py")
        ]
    );

    let mut files = Vec::new();
    for index in 0..5 {
        let path = root.path().join(format!("large-{index}.txt"));
        let content = (0..250)
            .map(|line| format!("{line:03} {}", "x".repeat(300)))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, content).unwrap();
        files.push(path);
    }
    let hydrated = engine.hydrate_into_slate(&files, None);
    // Python hydrator contract (`context_engine.py:147-194`): the loop stops
    // BEFORE reading a file once the accumulated total is already at the cap,
    // so the mass carried into the final block stays under `MAX_INJECTED_CHARS`
    // and no file follows the first crossing. A per-block cap is NOT claimed:
    // a large file injects its 200-line head even when that head is wider than
    // `MAX_PER_FILE_CHARS` (the existing lib test pins `lines 1-200 of 300`).
    let blocks: Vec<usize> = hydrated
        .iter()
        .map(|file| file.block.chars().count())
        .collect();
    assert!(!blocks.is_empty());
    let before_last: usize = blocks[..blocks.len() - 1].iter().sum();
    assert!(
        before_last < MAX_INJECTED_CHARS,
        "stopped adding only after the total already crossed the cap: {blocks:?}"
    );
    assert!(blocks.len() <= 5);
    for file in &hydrated {
        assert!(
            file.block.starts_with("--- [proactive context] large-"),
            "unexpected block shape: {}",
            &file.block[..file.block.len().min(80)]
        );
        assert!(
            file.block.contains("(lines 1-200 of 250)"),
            "a large file injects its 200-line head: {}",
            &file.block[..file.block.len().min(80)]
        );
    }
    // Deterministic: the same files and workspace order render identical bytes.
    let again = engine.hydrate_into_slate(&files, None);
    assert_eq!(hydrated, again, "hydration must be byte-deterministic");
}

#[test]
fn all_materialize_outputs_are_serializable() {
    let scratch = Scratch::default();
    let output = materialize(&[], &scratch, Some(0), &MaterializeInputs::default());
    assert_eq!(serde_json::to_value(output).unwrap(), json!([]));
}
