//! P4 — note ownership (the note-only half of the wider P4 slice).
//!
//! `EngineEvent::Note` is ENGINE-emitted announcements (the anti-ceremony law:
//! never a model tool call, ORCHESTRATOR-DECISIONS.md). Each announcement
//! journals a kind `"note"` row `{"text": ...}` first, then emits the event
//! (witness-durable-then-emit, mirroring `observe_phase`).
//!
//! The capability handle is additive: every production constructor keeps
//! `caps: None` (the pre-P4, always-fenced shape, byte-identical journals).
//! A present store turns on exactly two effects: announcement notes and the
//! additive `"capability"` stamp on `provider_request` rows. No request shape
//! is derived here — the measured request shape stays deferred on the open
//! converter decision (ORCHESTRATOR-DECISIONS.md open decision #4).
//!
//! Capability-probe symbols must stay absent from engine modules; the probe
//! layer lands in a later lane, never inside the engine turn path.

use super::*;
use crate::caps::{CapabilityProfile, CapabilityStore, CapsOptions, View};
use crate::engine::tests::{Harness, Response, ScriptedProvider};
use crate::engine_event::EngineEvent;
use crate::provider::ProviderProtocol;
use serde_json::json;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::tempdir;

/// Fenced-start oracle text (Python `loop.py:620`):
/// `probing {model} capabilities…` — UI-only there, journaled AND emitted here
/// per the P4 brief emission order.
fn fenced_start_text(model: &str) -> String {
    format!("probing {model} capabilities…")
}

fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after the epoch")
        .as_secs_f64()
}

fn profile(model: &str, native_tools: Option<bool>, vision: Option<bool>) -> CapabilityProfile {
    CapabilityProfile {
        model: model.to_string(),
        ok: true,
        error: String::new(),
        ttft: None,
        total_s: None,
        ts: Some(now_ts()),
        protocol: Some("openai".into()),
        native_tools,
        py_repl: None,
        vision,
        context_length: None,
        max_output_tokens: Some(4096),
        limits_source: None,
        calibration: None,
        suspected_ts: None,
    }
}

/// One SSE answer ending the turn (the `tests.rs::answer` shape; mirrored here
/// because that helper is private to `mod tests`).
fn note_answer(text: &str) -> String {
    format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": text}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    )
}

fn frame(value: serde_json::Value) -> String {
    format!("data: {value}\n\n")
}

fn open_store(home: &tempfile::TempDir) -> CapabilityStore {
    CapabilityStore::open(home.path(), "http://127.0.0.1:0", CapsOptions::default()).unwrap()
}

// ---- A-A ownership pin (RED 1) ---------------------------------------------

/// `fenced_note_emits_and_maps_to_wire` — the recorded Note-ownership
/// ratification: a turn that starts with a fenced capability view
///
/// 1. journals a kind `"note"` row with the oracle fenced-start text
///    BEFORE the first provider_request row (witness-durable-then-emit),
/// 2. emits `EngineEvent::Note { text }` with the same text,
/// 3. stamps every provider_request row with the additive
///    `"capability": "fenced"` field,
/// 4. keeps the kind sequence exactly the no-caps sequence plus the single
///    note row (dense event identity untouched).
///
/// The wire half of the pin ("note" kind mapping with `{"text": text}`) is
/// pinned daemon-side by `wire_note_kind_maps_text_payload` in kepik-daemon
/// wire.rs — the crate boundary splits the single A-A concept in two.
#[tokio::test]
async fn fenced_note_emits_and_maps_to_wire() {
    let provider = ScriptedProvider::start(vec![Response::sse(note_answer("complete"))]).await;
    let mut harness =
        Harness::with_model_and_protocol(&provider, ProviderProtocol::OpenAi, "p4-note-model");
    let home = tempdir().unwrap();
    let store = open_store(&home);
    assert_eq!(store.view("p4-note-model"), View::Fenced);
    harness.engine.set_capabilities(Arc::new(store));
    let (result, output) = harness.run().await;
    result.unwrap();
    drop(provider);

    let events = harness.events();
    let kinds = events
        .iter()
        .filter_map(|event| event.kind())
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            "turn_start",
            "user",
            "note",
            "provider_request",
            "provider_done",
            "assistant",
            "turn_end",
        ],
        "fenced start adds exactly one note row to the pre-P4 sequence"
    );
    let note_index = kinds.iter().position(|kind| *kind == "note").unwrap();
    assert_eq!(
        events[note_index].get("text"),
        Some(&json!(fenced_start_text("p4-note-model"))),
        "the note row carries the oracle fenced-start text"
    );
    let first_request = kinds
        .iter()
        .position(|kind| *kind == "provider_request")
        .unwrap();
    assert!(
        note_index < first_request,
        "the note row is durable before the request it announces"
    );
    for event in events
        .iter()
        .filter(|event| event.kind() == Some("provider_request"))
    {
        assert_eq!(
            event.get("capability"),
            Some(&json!("fenced")),
            "additive capability stamp on every provider_request row"
        );
    }
    let notes = output
        .iter()
        .filter_map(|event| match event {
            EngineEvent::Note { text } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        notes,
        vec![fenced_start_text("p4-note-model")],
        "the fenced start emits exactly one EngineEvent::Note with the oracle text"
    );
}

// ---- additive-only guards ---------------------------------------------------

/// Zero-regression guard: engines built without a capability store keep the
/// pre-P4 journal shape — no note rows and no `capability` key, because the
/// engine-trace-corpus contract pins exact kind sequences (and the brief
/// guarantees no byte claim beyond kind-sequence additivity).
#[tokio::test]
async fn capability_stamp_stays_absent_without_a_caps_store() {
    let provider = ScriptedProvider::start(vec![Response::sse(note_answer("complete"))]).await;
    let mut harness =
        Harness::with_model_and_protocol(&provider, ProviderProtocol::OpenAi, "p4-plain-model");
    let (result, _output) = harness.run().await;
    result.unwrap();
    drop(provider);

    let events = harness.events();
    assert!(
        !events.iter().any(|event| event.kind() == Some("note")),
        "no announcement notes without a capability store"
    );
    for event in events
        .iter()
        .filter(|event| event.kind() == Some("provider_request"))
    {
        assert!(
            event.get("capability").is_none(),
            "pre-P4 provider_request rows stay byte-identical without a store"
        );
    }
}

/// A turn that STARTS measured is silent (no transition to announce — the
/// Python oracle probes and announces only unknown models), and its
/// provider_request rows carry the additive `"capability": "measured"` stamp.
#[tokio::test]
async fn measured_capability_stamp_records_measured_and_start_stays_silent() {
    let provider = ScriptedProvider::start(vec![Response::sse(note_answer("complete"))]).await;
    let mut harness =
        Harness::with_model_and_protocol(&provider, ProviderProtocol::OpenAi, "p4-measured-model");
    let home = tempdir().unwrap();
    let store = open_store(&home);
    store
        .store_profile(&profile("p4-measured-model", Some(true), Some(true)))
        .unwrap();
    assert!(matches!(store.view("p4-measured-model"), View::Measured(_)));
    harness.engine.set_capabilities(Arc::new(store));
    let (result, _output) = harness.run().await;
    result.unwrap();
    drop(provider);

    let events = harness.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("note"))
            .count(),
        0,
        "a measured start stays silent: noted only by the absent announcement"
    );
    for event in events
        .iter()
        .filter(|event| event.kind() == Some("provider_request"))
    {
        assert_eq!(event.get("capability"), Some(&json!("measured")));
    }
}

// ---- announcement transitions (seats 2-4) -----------------------------------

/// Pure transition policy for the four announcement points: fenced start is
/// covered end-to-end by `fenced_note_emits_and_maps_to_wire`; this test pins
/// the mid-turn upgrade, native-toolless-stays-fenced and vision-held shapes
/// plus the silent arms (measured start, no transition), without claiming any
/// request-shape behavior (deferred on open decisions #3/#4).
#[test]
fn capability_notes_transitions_cover_all_four_announcement_points() {
    let measured = View::Measured(Box::new(profile("m", Some(true), Some(true))));
    let toolless = View::Measured(Box::new(profile("m", Some(false), None)));
    let visionless = View::Measured(Box::new(profile("m", Some(true), None)));

    // mid-turn upgrade: measured with native tools announces the exit
    assert_eq!(
        capability_notes(Some(&View::Fenced), &measured, "m"),
        vec!["m capabilities measured — leaving fenced probing"],
    );
    // measured native-toolless stays fenced: exactly one note, no upgrade
    assert_eq!(
        capability_notes(Some(&View::Fenced), &toolless, "m"),
        vec!["m probed native-toolless — staying fenced"],
    );
    // vision held: the upgrade note plus the withheld-media note
    assert_eq!(
        capability_notes(Some(&View::Fenced), &visionless, "m"),
        vec![
            "m capabilities measured — leaving fenced probing",
            "m vision not measured — media commands withheld",
        ],
    );
    // silent arms: already measured at start, or no transition at all
    assert!(
        capability_notes(None, &measured, "m").is_empty(),
        "a measured start emits nothing"
    );
    assert!(
        capability_notes(Some(&measured), &measured, "m").is_empty(),
        "an unchanged view emits nothing"
    );
    assert!(
        capability_notes(Some(&View::Fenced), &View::Fenced, "m").is_empty(),
        "staying fenced emits nothing (the start note is once per turn)"
    );
}

// ---- source audit (RED 2) ---------------------------------------------------

/// N1-pattern source audit: capability-probe symbols stay absent from the
/// engine turn path (`engine.rs` + every `engine/*.rs`), because the probe
/// layer lands in a later lane — never inside an engine module. The needles
/// are spelled via `concat!` so the audit's own source does not trip itself.
#[test]
fn no_probe_symbols_in_engine_turn_path() {
    let needles = [
        concat!("Capability", "Probe"),
        concat!("capability_", "probe"),
        concat!("probe_", "once"),
        concat!("probe_", "model"),
    ];
    let mut sources: Vec<(String, String)> =
        vec![("engine.rs".into(), include_str!("../engine.rs").into())];
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/engine");
    for entry in std::fs::read_dir(&dir).expect("engine module dir readable") {
        let path = entry.expect("dir entry readable").path();
        if path.extension().is_some_and(|ext| ext == "rs") {
            let name = path
                .strip_prefix(env!("CARGO_MANIFEST_DIR"))
                .unwrap_or(&path)
                .display()
                .to_string();
            sources.push((
                name.clone(),
                std::fs::read_to_string(&path)
                    .unwrap_or_else(|error| panic!("engine source {name} readable: {error}")),
            ));
        }
    }
    let mut hits = 0_usize;
    for (name, source) in &sources {
        for (line_no, line) in source.lines().enumerate() {
            for needle in &needles {
                if line.contains(needle) {
                    hits += 1;
                    println!("{name}:{} contains {needle}", line_no + 1);
                }
            }
        }
    }
    assert_eq!(
        hits, 0,
        "capability-probe symbols must stay absent from engine.rs and engine/*"
    );
}
