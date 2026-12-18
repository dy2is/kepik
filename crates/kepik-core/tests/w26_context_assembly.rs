use std::collections::HashMap;

use kepik_core::memory::{
    context_assembly::{
        degrade, estimate_pressure_view, AssembleInputs, AssemblySettings, ContextAssembler,
        KnownState, ModelProfile, PressureContext, PressureMessage, RecallSettings,
    },
    pager::{PagerMessage, ScratchWriter},
    workstate_projection::TaskProjection,
    MemoryStore,
};
use kepik_core::tools::redact::{serve_untrusted_text, UNTRUSTED_FOOTER};
use serde_json::{json, Value};
use tempfile::tempdir;

struct PartialScratch;

impl ScratchWriter for PartialScratch {
    fn offload(&self, tag: &str, _: &str) -> Option<String> {
        Some(format!("scratch/{tag}.txt"))
    }

    fn stored_bytes(&self, _: &str) -> Option<u64> {
        Some(1)
    }
}

fn context(available: u64) -> PressureContext<'static> {
    PressureContext {
        events: &[],
        system: "Keep the working state visible.",
        tools: &[],
        scratch: &PartialScratch,
        available,
        chars_per_token: 3.0,
        image_token_estimate: 8192,
        objective: "Verify the working state",
        pin_texts: &[],
        constraints: &[],
        fold_failures: 0,
        deterministic_digest_cap: 24,
        reproject: None,
    }
}

fn estimate(view: &[PressureMessage], ctx: &PressureContext<'_>) -> u64 {
    estimate_pressure_view(
        view,
        ctx.system,
        ctx.tools,
        ctx.image_token_estimate,
        Some(ctx.chars_per_token),
    )
    .unwrap()
}

fn user(text: impl Into<String>) -> PressureMessage {
    PressureMessage::history(PagerMessage {
        role: "user".into(),
        text: text.into(),
        ..Default::default()
    })
}

fn read_exchange(body: String) -> [PressureMessage; 2] {
    [
        PressureMessage::history(PagerMessage {
            role: "assistant".into(),
            text: "Read the fixture.".into(),
            tool_calls: Some(vec![
                json!({"id":"c1", "name":"read", "arguments":{"path":"fixture.txt"}}),
            ]),
            ..Default::default()
        }),
        PressureMessage::history(PagerMessage {
            role: "tool".into(),
            text: body,
            tool_call_id: Some("c1".into()),
            ..Default::default()
        }),
    ]
}

#[test]
fn fitting_view_reports_no_protected_block_lost() {
    let view = vec![
        PressureMessage::anchor("<work-anchor>objective</work-anchor>"),
        PressureMessage::pins("<pinned-facts>retry twice</pinned-facts>"),
        PressureMessage::keystone("<work-state>verify</work-state>"),
    ];
    let ctx = context(estimate(&view, &context(0)));
    let outcome = degrade(view.clone(), &ctx);
    assert_eq!(outcome.view, view);
    assert!(outcome.rungs.is_empty());
    assert!(outcome.pins_survive);
    assert!(outcome.work_state_survives);
}

#[test]
fn shrink_preserves_utf8_and_untrusted_footer() {
    let served = serve_untrusted_text(&format!(
        "[secret]synthetic-private-value[/secret]\n{}",
        "é🦔界".repeat(20_000)
    ));
    assert!(served.text.ends_with(UNTRUSTED_FOOTER));
    assert!(!served.text.contains("synthetic-private-value"));
    let mut view = read_exchange(served.text.clone()).to_vec();
    view.push(PressureMessage::keystone("<work-state>verify</work-state>"));
    let result = degrade(view, &context(300));
    assert!(result.rungs.iter().any(|r| r == "shrink-bodies:120"));
    assert!(result.static_floor_error.is_none());
    let tool = result
        .view
        .iter()
        .find(|m| m.message.role == "tool")
        .unwrap();
    let text = &tool.message.text;
    let prefix: String = served.text.chars().take(120).collect();
    assert!(text.starts_with(&prefix));
    assert!(!text.contains('�'));
    assert!(!text.contains("synthetic-private-value"));
    assert!(text.ends_with(UNTRUSTED_FOOTER));
    assert_eq!(text.matches(UNTRUSTED_FOOTER).count(), 1);
}

#[test]
fn shrink_does_not_advertise_partial_spills() {
    let mut view = read_exchange("é🦔".repeat(3000)).to_vec();
    view.push(PressureMessage::keystone("<work-state>verify</work-state>"));
    let result = degrade(view, &context(300));
    let tool = result
        .view
        .iter()
        .find(|m| m.message.role == "tool")
        .unwrap();
    assert!(tool.message.text.contains("body truncated"));
    assert!(!tool.message.text.contains("Full text:"));
}

#[test]
fn head_only_floor_does_not_replace_a_body_with_a_larger_preview() {
    let view = vec![user("é".repeat(121))];
    let before = estimate(&view, &context(0));
    let outcome = degrade(view.clone(), &context(before - 1));
    assert_eq!(outcome.view, view);
    assert_eq!(outcome.size, before);
    assert!(outcome.static_floor_error.is_some());
}

#[test]
fn invalid_ratio_cannot_report_that_nonempty_context_fits_zero_tokens() {
    for ratio in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let mut ctx = context(0);
        ctx.chars_per_token = ratio;
        let outcome = degrade(vec![user("Verify the working state")], &ctx);
        assert!(outcome.size > 0, "ratio {ratio}");
        assert!(outcome.static_floor_error.is_some());
    }
}

#[test]
fn zero_and_tiny_allowances_keep_pins_and_keystone_under_saturated_image_cost() {
    let anchor = PressureMessage::anchor("<work-anchor>objective</work-anchor>");
    let pin = PressureMessage::pins("<pinned-facts>budget: two attempts 🦔</pinned-facts>");
    let keystone = PressureMessage::keystone("<work-state>verify</work-state>");
    let mut image = user("old attachment");
    image.message.media = Some(json!([{"type":"image"}, {"type":"image_url"}]));
    let view = vec![anchor.clone(), pin.clone(), image, keystone.clone()];
    for available in [0, 1, 5] {
        let mut ctx = context(available);
        ctx.image_token_estimate = u64::MAX;
        let outcome = degrade(view.clone(), &ctx);
        assert_eq!(outcome.before, u64::MAX);
        assert!(outcome.size < outcome.before);
        assert_eq!(outcome.size, estimate(&outcome.view, &ctx));
        assert!(outcome.static_floor_error.is_some());
        assert_eq!(
            outcome.rungs.last().map(String::as_str),
            Some("drop-anchor")
        );
        assert!(!outcome.view.contains(&anchor));
        assert!(outcome.view.contains(&pin));
        assert_eq!(outcome.view.last(), Some(&keystone));
        assert!(outcome.pins_survive && outcome.work_state_survives);
    }
    let outcome = degrade(Vec::new(), &context(0));
    assert!(outcome.view.is_empty());
    assert!(outcome.static_floor_error.is_some());
}

#[test]
fn pressure_eviction_produces_identical_bytes_across_fresh_runs() {
    let mut view = vec![PressureMessage::anchor(
        "<work-anchor>verify working state</work-anchor>",
    )];
    let mut events = Vec::<Value>::new();
    for i in 0..8 {
        let id = format!("call-{i}");
        let [mut assistant, mut tool] = read_exchange(format!("entry {i}: {}", "é🦔".repeat(600)));
        assistant.message.tool_calls.as_mut().unwrap()[0]["id"] = json!(id);
        tool.message.tool_call_id = Some(id.clone());
        events.push(json!({"kind":"tool_result", "call_id":id, "status":"succeeded"}));
        view.extend([user(format!("Check item {i}.")), assistant, tool]);
    }
    view.push(PressureMessage::keystone("<work-state>verify</work-state>"));
    let mut ctx = context(600);
    ctx.events = &events;
    let first = degrade(view.clone(), &ctx);
    assert!(first.rungs.iter().any(|r| r == "salience-evict"));
    assert!(first.view.len() < view.len());
    let bytes = serde_json::to_vec(&first.view).unwrap();
    for _ in 0..16 {
        let next = degrade(view.clone(), &ctx);
        assert_eq!(next, first);
        assert_eq!(serde_json::to_vec(&next.view).unwrap(), bytes);
    }
}

#[test]
fn extreme_model_window_keeps_maximum_derived_slots_and_stable_prompt_bytes() {
    let dir = tempdir().unwrap();
    let memory = MemoryStore::open(dir.path(), dir.path()).unwrap();
    let task = TaskProjection::default();
    let events = [json!({"n":1,"kind":"user","text":"Check café 🦔."})];
    let profile = ModelProfile {
        window: u64::MAX,
        default_max_output: 1024,
        chars_per_token: Some(3.0),
        model: "test",
    };
    let run = |decay_map: HashMap<String, Option<f64>>| {
        let settings = AssemblySettings {
            tools: &[],
            system: "System instructions stay fixed.",
            turn_id: "turn",
            now: 1_700_000_000.0,
            sid: "session",
            prior_session: "",
            constraints: &[],
            render: Default::default(),
            strict_memory: false,
            tool_budget: Some(0),
            pressure: Default::default(),
            recall: RecallSettings {
                decay_map: Some(decay_map),
                ..Default::default()
            },
            journal_path: None,
            slate: Default::default(),
        };
        ContextAssembler::new()
            .assemble(AssembleInputs {
                events: &events,
                task: &task,
                memory: &memory,
                known: KnownState::default(),
                scratch: &PartialScratch,
                staged: None,
                profile: &profile,
                settings: &settings,
            })
            .unwrap()
    };
    let pairs = [
        ("semantic".to_owned(), None),
        ("episodic".to_owned(), Some(42.0)),
    ];
    let (first, stats) = run(pairs.clone().into_iter().collect());
    let (second, _) = run(pairs.into_iter().rev().collect());
    assert!(stats.budgets.available > i64::MAX as u64);
    assert_eq!(stats.budgets.anchor_chars, 2_000);
    assert_eq!(stats.budgets.state_chars, 4_800);
    assert_eq!(stats.budgets.recall_tokens, 450);
    assert_eq!(stats.budgets.recall_slot_chars, 1_350);
    let first = first.messages();
    assert_eq!(first[1].text, "System instructions stay fixed.");
    // The work-state is the last TAIL slot; an active-instruction block
    // may be seated after it as the final message.
    assert!(first
        .iter()
        .find(|message| message.text.starts_with("<work-state>"))
        .expect("work-state message")
        .text
        .ends_with("</work-state>"));
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second.messages()).unwrap()
    );
}
