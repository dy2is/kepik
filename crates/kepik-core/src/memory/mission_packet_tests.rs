//! S10 RED/GREEN tests for the pure mission-packet renderer, source key,
//! seat helper and memo slot — mission-packet.md §5 tests 1-21, 30, 31 (the
//! assembler-level tests 22-29 live in `context_assembly.rs`). Every
//! assertion is fixture-pinned against `fixtures/context-memory/
//! mission_packet_v1/cases.json` (sha256 3b7286fa…; the pre-scrub pin
//! a9b27c4b… embedded the checkout root in `generator.kern_file` and was
//! replaced by a `<REPO>`-normalized regeneration — case bytes unchanged);
//! each test names the mutation it kills.
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::*;

const CASES: &str =
    include_str!("../../../../fixtures/context-memory/mission_packet_v1/cases.json");

pub(crate) fn cases_fixture() -> Value {
    serde_json::from_str(CASES).expect("mission_packet_v1 cases.json must parse")
}

pub(crate) fn mission_case(name: &str) -> Value {
    let fixture = cases_fixture();
    fixture["cases"]
        .as_object()
        .and_then(|cases| cases.get(name))
        .cloned()
        .unwrap_or_else(|| panic!("mission_packet_v1 case {name} missing"))
}

/// Owned copies of a case's injected inputs (built from `inputs` + the
/// recorded `index` snapshot), so a test can construct `MissionSources`.
pub(crate) struct CaseData {
    pub events: Vec<Value>,
    pub available: u64,
    pub repo_ctx_present: bool,
    pub kern_md: Option<String>,
    pub env_facts: Vec<MissionEnvFact>,
    pub snapshot: MissionSnapshot,
    /// The recorded index snapshot is ABSENT for R12a (index down).
    pub index_present: bool,
    pub env: MissionEnvOptions,
}

pub(crate) fn load_case_data(case: &Value) -> CaseData {
    let inputs = &case["inputs"];
    let env_facts = inputs
        .get("env_facts")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| MissionEnvFact {
                    text: row["text"].as_str().unwrap_or("").to_string(),
                    created: row["created"].as_f64().unwrap_or(0.0),
                })
                .collect()
        })
        .unwrap_or_default();
    let snapshot = case
        .get("index")
        .map(|index| MissionSnapshot {
            module_paths: index
                .get("module_paths")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            existing_paths: index
                .get("existing_paths")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<BTreeSet<_>>()
                })
                .unwrap_or_default(),
            find: index
                .get("find")
                .and_then(Value::as_object)
                .map(|map| {
                    map.iter()
                        .map(|(key, value)| (key.clone(), value.as_str().unwrap_or("").to_string()))
                        .collect::<BTreeMap<_, _>>()
                })
                .unwrap_or_default(),
            outline: index
                .get("outline")
                .and_then(Value::as_object)
                .map(|map| {
                    map.iter()
                        .map(|(key, value)| (key.clone(), value.as_str().unwrap_or("").to_string()))
                        .collect::<BTreeMap<_, _>>()
                })
                .unwrap_or_default(),
        })
        .unwrap_or_default();
    let index_present = case.get("index").is_some_and(|value| !value.is_null());
    CaseData {
        events: case
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        available: inputs
            .get("available")
            .and_then(Value::as_u64)
            .unwrap_or(16384),
        repo_ctx_present: inputs
            .get("repo_ctx_present")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        kern_md: inputs
            .get("kern_md")
            .and_then(Value::as_str)
            .map(str::to_string),
        env_facts,
        snapshot,
        index_present,
        env: MissionEnvOptions {
            now: inputs.get("env_now").and_then(Value::as_f64).unwrap_or(0.0),
            power_law: false,
            decay_beta: 0.5,
        },
    }
}

/// Render one fixture case end-to-end (`mission_source` + the pure renderer).
pub(crate) fn render_case(name: &str) -> (MissionRender, CaseData) {
    let case = mission_case(name);
    let data = load_case_data(&case);
    let render = render_loaded(&data);
    (render, data)
}

fn render_loaded(data: &CaseData) -> MissionRender {
    let source = mission_source(&data.events);
    let (index_present, snapshot) = (data.index_present, &data.snapshot);
    let sources = MissionSources {
        repo_ctx_present: data.repo_ctx_present,
        kern_md: data.kern_md.as_deref(),
        env_facts: &data.env_facts,
        index: if index_present {
            Some(snapshot as &dyn MissionIndex)
        } else {
            None
        },
        env: data.env,
    };
    render_mission_packet(&source, &sources, data.available)
}

fn pager_messages(view: &Value) -> Vec<PagerMessage> {
    view.as_array()
        .map(|values| {
            values
                .iter()
                .map(|message| PagerMessage {
                    role: message["role"].as_str().unwrap_or("").to_string(),
                    text: message["text"].as_str().unwrap_or("").to_string(),
                    ..PagerMessage::default()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A snapshot whose every method call is counted (T16's raw `Cell` counter)
/// and whose find/outline/uploads can be forced to fail (T21).
struct RecordingIndex {
    inner: MissionSnapshot,
    calls: Cell<usize>,
    fail_module_paths: bool,
    fail_queries: bool,
}

impl RecordingIndex {
    fn new(inner: MissionSnapshot) -> Self {
        Self {
            inner,
            calls: Cell::new(0),
            fail_module_paths: false,
            fail_queries: false,
        }
    }
}

impl MissionIndex for RecordingIndex {
    fn module_paths(&self) -> std::io::Result<Vec<String>> {
        self.calls.set(self.calls.get() + 1);
        if self.fail_module_paths {
            Err(std::io::Error::other("injected module_paths failure"))
        } else {
            self.inner.module_paths()
        }
    }
    fn path_exists(&self, path: &str) -> bool {
        self.inner.path_exists(path)
    }
    fn find(&self, name: &str) -> std::io::Result<String> {
        self.calls.set(self.calls.get() + 1);
        if self.fail_queries {
            Err(std::io::Error::other("injected find failure"))
        } else {
            self.inner.find(name)
        }
    }
    fn outline(&self, path: &str) -> std::io::Result<String> {
        self.calls.set(self.calls.get() + 1);
        if self.fail_queries {
            Err(std::io::Error::other("injected outline failure"))
        } else {
            self.inner.outline(path)
        }
    }
}

// ---- RED list (mission-packet.md §5) --------------------------------------

// T1. Kills Mu1 (part order), Mu23 (wrapper bytes).
#[test]
fn render_path_stem_env_matches_oracle() {
    let (render, _) = render_case("R1_path_stem_env");
    let case = mission_case("R1_path_stem_env");
    let expected = &case["expected"];
    assert_eq!(render.text, expected["block"].as_str().unwrap());
    assert_eq!(render.chars, 506);
    assert_eq!(render.utf8_bytes, 506);
    assert_eq!(render.inner_chars, 469);
    assert!(!render.truncated);
    assert_eq!(
        render.sections,
        expected["sections"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        render.env_lines,
        expected["env_selected"].as_array().unwrap().len(),
        "all three env lines survive"
    );
    assert_eq!(render.find_blocks, 2);
    assert_eq!(render.outline_blocks, 1);
    assert_eq!(render.source_n, Some(1));
    // Non-vacuity: all three section headers AND all three sub-blocks.
    for header in ["### KERN.md", "### env facts", "### codegraph"] {
        assert!(render.text.contains(header), "missing {header}");
    }
    for part in ["### find alpha", "### find gamma", "### pkg/alpha.py"] {
        assert!(render.text.contains(part), "missing {part}");
    }
}

// T2. Kills a hardcoded KERN.md skip (the same sources with the marker absent
// MUST carry it).
#[test]
fn render_turn1_repo_ctx_skips_kepik_md() {
    let (render, _) = render_case("R2_turn1_repo_ctx_skips_kern_md");
    let case = mission_case("R2_turn1_repo_ctx_skips_kern_md");
    assert_eq!(render.text, case["expected"]["block"].as_str().unwrap());
    assert!(!render.text.contains("### KERN.md"));
    assert!(render.text.contains("### env facts"));
    assert!(render.text.contains("### codegraph"));
    // The same inputs with repo_ctx_present=false (R1) DO carry KERN.md.
    let (plain, _) = render_case("R1_path_stem_env");
    assert!(plain.text.contains("### KERN.md"));
    assert_ne!(render.text, plain.text);
}

// T3. Kills Mu5 (find cap 3 / wanted cap 4 / first 100 tokens).
#[test]
fn find_cap_two_and_negative_block() {
    let (render, _) = render_case("R3_find_caps_negative_outline");
    let case = mission_case("R3_find_caps_negative_outline");
    assert_eq!(render.text, case["expected"]["block"].as_str().unwrap());
    assert_eq!(
        render.text.matches("### find ").count(),
        2,
        "exactly two find blocks"
    );
    assert!(render
        .text
        .contains("no symbol named \"omega\" in the graph"));
    assert!(
        !render.text.contains("### find delta"),
        "wanted delta is BEYOND the find cap and must not render"
    );
    assert_eq!(render.find_blocks, 2);
    // The wanted list held 3 (zeta/omega/delta from the raw word scan).
    assert!(render.text.contains("zeta") && render.text.contains("omega"));
}

// T4. Kills Mu6 (slice 4000 / byte slicing / line-boundary truncation).
#[test]
fn find_output_truncated_at_400_code_points() {
    let (r3, _) = render_case("R3_find_caps_negative_outline");
    let find_zeta = r3
        .text
        .split("### find zeta\n")
        .nth(1)
        .unwrap()
        .split("\n\n### find")
        .next()
        .unwrap();
    assert!(
        find_zeta.ends_with("  functi"),
        "the raw 400-char slice cuts mid-token: {:?}",
        find_zeta.get(find_zeta.len().saturating_sub(20)..)
    );
    // R14: 399 chars / 417 bytes once inner.strip() eats the trailing space.
    let (r14, _) = render_case("R14_unicode_find_truncation");
    let find_uni = r14
        .text
        .split("### find uni\n")
        .nth(1)
        .unwrap()
        .split("\n</mission-context>")
        .next()
        .unwrap();
    assert_eq!(find_uni.chars().count(), 399);
    assert_eq!(find_uni.len(), 417);
}

// T5. Kills Mu7 (outline 39/60 lines, wrong N, no marker).
#[test]
fn outline_truncated_at_40_lines_with_marker() {
    let (render, _) = render_case("R3_find_caps_negative_outline");
    let outline_zeta = render
        .text
        .split("### pkg/zeta.py\n")
        .nth(1)
        .unwrap()
        .split("\n\n### pkg/omega.py")
        .next()
        .unwrap();
    assert_eq!(
        outline_zeta.split('\n').count(),
        41,
        "40 lines + the marker line"
    );
    assert!(outline_zeta.ends_with("... (21 more)"));
    assert!(render
        .text
        .contains("no symbols found in docs/design.md (is it a code file in this repo?)"));
    assert_eq!(render.outline_blocks, 3);
}

// T6. Kills Mu8 (path cap 4 / missing path_exists gate).
#[test]
fn path_cap_three_existing_unique() {
    let (render, _) = render_case("R3_find_caps_negative_outline");
    for path in ["### pkg/zeta.py", "### pkg/omega.py", "### docs/design.md"] {
        assert!(render.text.contains(path), "missing outline {path}");
    }
    assert!(
        !render.text.contains("### data/x.json"),
        "the 4th path never rendered (cap 3) and never queried"
    );
    assert_eq!(render.outline_blocks, 3);
}

// T7. Kills Mu2 (KERN.md cap 4000 / cap before strip / no strip).
#[test]
fn kern_md_strip_then_cap_2000() {
    let (render, _) = render_case("R6_big_cap_truncation");
    let case = mission_case("R6_big_cap_truncation");
    assert_eq!(render.text, case["expected"]["block"].as_str().unwrap());
    assert_eq!(render.chars, 6052);
    let kern_body = render
        .text
        .split("### KERN.md\n")
        .nth(1)
        .unwrap()
        .split("\n\n### ")
        .next()
        .unwrap();
    assert_eq!(
        kern_body.chars().count(),
        2000,
        "exactly 2000 code points, strip BEFORE the cap"
    );
    // "# Big" is the stripped head (the stored KERN.md starts with "# Big\n").
    assert!(kern_body.starts_with("# Big"));
    assert!(render.kern_md);
}

// T8. Kills Mu3/Mu4 (cap formula drift, missing floor/ceiling, marker
// omission or pre-slice appending).
#[test]
fn cap_formula_matches_oracle_matrix() {
    let fixture = cases_fixture();
    let matrix = fixture["cases"]["R7_cap_matrix"]["caps"]
        .as_object()
        .unwrap()
        .clone();
    let expected_caps = [204usize, 204, 204, 800, 3276, 6000, 6000];
    for (index, cap) in expected_caps.iter().enumerate() {
        assert_eq!(
            mission_packet_cap([0, 512, 1024, 4000, 16384, 30000, 40000][index] as u64),
            *cap
        );
    }
    // FOUR distinct caps asserted (non-vacuity): 204/800/3276/6000.
    let distinct: BTreeSet<usize> = expected_caps.iter().copied().collect();
    assert_eq!(distinct.len(), 4);
    for available in ["0", "512", "1024", "4000", "16384", "30000", "40000"] {
        let record = matrix.get(available).unwrap();
        let (render, _) = render_case(&format!("R7_cap_{available}"));
        let case = mission_case(&format!("R7_cap_{available}"));
        assert_eq!(render.text, case["expected"]["block"].as_str().unwrap());
        assert_eq!(render.chars, record["chars"].as_u64().unwrap() as usize);
        assert_eq!(
            render.truncated,
            record["truncated"].as_bool().unwrap(),
            "truncation for A={available}"
        );
        if render.truncated {
            assert!(render
                .text
                .ends_with("\n...[truncated]\n</mission-context>"));
        }
    }
}

// T9. Kills Mu9 (env top-50 / base<=0 retention) and Mu10 (half-life drift /
// hardcoded ranking clock).
#[test]
fn env_top3_ranked_and_zero_overlap_dropped() {
    let (r4, _) = render_case("R4_env_rank_top3");
    let case = mission_case("R4_env_rank_top3");
    assert_eq!(r4.text, case["expected"]["block"].as_str().unwrap());
    assert_eq!(r4.env_lines, 3);
    let expected_lines = case["expected"]["env_selected"].as_array().unwrap();
    for (index, line) in expected_lines.iter().enumerate() {
        assert!(
            r4.text.contains(line.as_str().unwrap()),
            "env line {index} in recorded order"
        );
    }
    assert!(
        !r4.text.contains("adb daemon"),
        "zero-overlap fact must be dropped"
    );
    assert!(!r4.text.contains("uv sync rebuilds"));
    // R5: zero overlap everywhere -> no env section, no parts at all.
    let (r5, _) = render_case("R5_env_zero_overlap_no_parts");
    assert!(r5.text.is_empty());
    assert_eq!(r5.env_lines, 0);
}

// T10. Kills Mu26 (negative memo: a no-parts render must not poison).
#[test]
fn render_no_parts_returns_empty_and_no_memo() {
    let (r5, _) = render_case("R5_env_zero_overlap_no_parts");
    assert!(r5.text.is_empty(), "R5: no parts -> empty render");
    let (r13, _) = render_case("R13_no_parts_unchanged");
    assert!(r13.text.is_empty(), "R13: empty project -> empty render");
    assert_eq!(r13.source_n, Some(1));
    let mut slot = MissionSlot::default();
    let case = mission_case("R13_no_parts_unchanged");
    let mut data = load_case_data(&case);
    let sources = MissionSources {
        repo_ctx_present: data.repo_ctx_present,
        kern_md: data.kern_md.as_deref(),
        env_facts: &data.env_facts,
        index: Some(&data.snapshot as &dyn MissionIndex),
        env: data.env,
    };
    let (first, hit) = slot.render(&data.events, "s1", Some(&sources), data.available);
    assert!(first.text.is_empty());
    assert!(!hit);
    assert!(slot.is_empty(), "no negative memo entry");
    // A second call with newly-present index answers MUST render (T10's
    // non-vacuity: a negative cache would keep the empty block).
    data.snapshot.find.insert(
        "hello".to_string(),
        "symbol \"hello\":\n  function x.py:1 hello".to_string(),
    );
    data.kern_md = Some("# Fixture project\n\nUse `pytest -q`.\n".to_string());
    data.index_present = true;
    let sources = MissionSources {
        repo_ctx_present: data.repo_ctx_present,
        kern_md: data.kern_md.as_deref(),
        env_facts: &data.env_facts,
        index: Some(&data.snapshot as &dyn MissionIndex),
        env: data.env,
    };
    let (second, hit) = slot.render(&data.events, "s1", Some(&sources), data.available);
    assert!(!hit, "still a miss: nothing was cached");
    assert!(!second.text.is_empty());
    assert!(second.text.contains("### KERN.md"));
    assert_eq!(slot.len(), 1);
}

// T11. Kills Mu17 (substring/contains instead of exact equality) and Mu24
// (role != user). All 10 I1 shapes, packet position + resulting sequence.
#[test]
fn insertion_matrix_matches_oracle() {
    let fixture = cases_fixture();
    let i1 = fixture["cases"]["I1_insertion_matrix"].clone();
    let latest_user_text = "please check pkg/alpha.py and gamma then pytest";
    let packet = i1["packet"].as_str().unwrap().to_string();
    let shapes = i1["cases"].as_object().unwrap();
    for (name, shape) in shapes {
        let view_in = pager_messages(&shape["view_in"]);
        let expected_index = shape["packet_index"].as_u64().map(|value| value as usize);
        let position = mission_insert_pos(&view_in, latest_user_text);
        assert_eq!(position, expected_index, "shape {name}: packet position");
        let mut out = view_in.clone();
        if let Some(pos) = position {
            out.insert(
                pos,
                PagerMessage {
                    role: "user".to_string(),
                    text: packet.clone(),
                    ..PagerMessage::default()
                },
            );
        }
        let expected = pager_messages(&shape["view_out"]);
        assert_eq!(out, expected, "shape {name}: resulting message sequence");
    }
    // Non-vacuity anchors: last-duplicate wins, substring is not a match,
    // pin-first NEVER skips pins, work-state/anchor ARE skipped.
    assert_eq!(shapes.len(), 10);
}

// T12. Kills Mu16 (pre-final-message insertion, the old F08 bug): an
// assistant tool-call/result exchange must never be split.
#[test]
fn insertion_never_splits_exchange() {
    let view = vec![
        PagerMessage {
            role: "user".to_string(),
            text: "<work-anchor version=\"v\">\nx\n</work-anchor>".to_string(),
            ..PagerMessage::default()
        },
        PagerMessage {
            role: "assistant".to_string(),
            text: "run".to_string(),
            tool_calls: Some(vec![json_call("c1")]),
            ..PagerMessage::default()
        },
        PagerMessage {
            role: "tool".to_string(),
            text: "2 passed".to_string(),
            tool_call_id: Some("c1".to_string()),
            ..PagerMessage::default()
        },
    ];
    // No exact match for the latest user text.
    let pos = mission_insert_pos(&view, "the ask that was folded out");
    assert_eq!(
        pos,
        Some(1),
        "after the anchor, before the assistant exchange"
    );
    let mut out = view.clone();
    out.insert(
        1,
        PagerMessage {
            role: "user".to_string(),
            text: "<mission-context>\nx\n</mission-context>".to_string(),
            ..PagerMessage::default()
        },
    );
    assert_eq!(out.last().unwrap().role, "tool", "tool result stays last");
    assert_eq!(
        out[2].role, "assistant",
        "mission is not adjacent to the tool result"
    );
    assert_eq!(out[2].text, "run");
}

fn json_call(id: &str) -> Value {
    serde_json::json!({"id": id, "name": "exec", "arguments": {}})
}

// T13. Kills Mu11 (continuation words treated as a source) and Mu12
// (latest-user fallback instead of the objective).
#[test]
fn source_key_skips_continuation_words() {
    let s1 = mission_case("S1_continuation_cold_start");
    let source = mission_source(s1["events"].as_array().unwrap());
    assert_eq!(source.n, Some(1));
    assert_eq!(source.extraction_kind, MissionExtractionKind::SourceUser);
    assert_eq!(source.extraction_text, "check alpha.py");
    assert_eq!(source.latest_user_text, "continue");

    let s2 = mission_case("S2_objective_fallback");
    let source = mission_source(s2["events"].as_array().unwrap());
    assert_eq!(source.n, Some(1), "objective n");
    assert_eq!(source.extraction_kind, MissionExtractionKind::Objective);
    assert_eq!(
        source.extraction_text, "continue",
        "objective fallback keeps latest"
    );
}

// T14. S3: no source at all -> no packet, no memo entry.
#[test]
fn source_none_returns_no_packet() {
    let case = mission_case("S3_continuation_without_objective");
    let data = load_case_data(&case);
    let render = render_loaded(&data);
    assert_eq!(render.source_n, None);
    assert!(render.text.is_empty());
    assert!(render.sections.is_empty());
    let mut slot = MissionSlot::default();
    let sources = MissionSources {
        repo_ctx_present: data.repo_ctx_present,
        kern_md: data.kern_md.as_deref(),
        env_facts: &data.env_facts,
        index: Some(&data.snapshot as &dyn MissionIndex),
        env: data.env,
    };
    let (render, hit) = slot.render(&data.events, "s1", Some(&sources), data.available);
    assert!(render.text.is_empty());
    assert!(!hit);
    assert!(slot.is_empty());
}

// T15. Kills Mu27 (DI-MP-1 reverted to latest-user extraction).
#[test]
fn continuation_cold_start_uses_source_user_text() {
    let case = mission_case("S1_continuation_cold_start");
    let mut data = load_case_data(&case);
    let r1 = load_case_data(&mission_case("R1_path_stem_env"));
    // The recorded S1 index only answers PYTHON's calls (extraction
    // "continue" -> module_paths only). The DI-MP-1 Rust block needs the
    // source-user run's find:alpha answer, which the generator took from the
    // SAME graph R1 records.
    data.snapshot.find = r1.snapshot.find.clone();
    data.snapshot.outline = r1.snapshot.outline.clone();
    let render = render_loaded(&data);
    let difference = &case["expected"]["intentional_difference"];
    assert_eq!(
        render.text,
        difference["rust_expected_block"].as_str().unwrap()
    );
    assert!(difference["rust_block_has_codegraph"].as_bool().unwrap());
    assert!(
        !difference["python_block_has_codegraph"].as_bool().unwrap(),
        "non-vacuity: Python's block really is KERN.md-only"
    );
    assert_ne!(
        render.text,
        difference["python_block"].as_str().unwrap(),
        "the recorded Python and Rust blocks must differ"
    );
    assert!(render.text.contains("### find alpha"));
    assert_eq!(render.source_n, Some(1));
    assert_eq!(render.latest_user_text, "continue");
}

// T16. Kills a memo that re-walks the index: a hit performs ZERO index calls.
#[test]
fn memo_byte_stable_and_no_second_index_call() {
    let case = mission_case("R9_memo_byte_stable");
    // The memo case records events + expected only; the generator rendered it
    // over project_a (R1's inputs).
    let data = load_case_data(&mission_case("R1_path_stem_env"));
    let recorded = RecordingIndex::new(data.snapshot.clone());
    let mut slot = MissionSlot::default();
    let sources = MissionSources {
        repo_ctx_present: data.repo_ctx_present,
        kern_md: data.kern_md.as_deref(),
        env_facts: &data.env_facts,
        index: Some(&recorded as &dyn MissionIndex),
        env: data.env,
    };
    let (first, hit) = slot.render(&data.events, "s1", Some(&sources), data.available);
    assert!(!hit);
    assert_eq!(
        recorded.calls.get(),
        4,
        "module_paths + 2 finds + 1 outline"
    );
    assert_eq!(first.text, case["expected"]["block"].as_str().unwrap());
    let (second, hit) = slot.render(&data.events, "s1", Some(&sources), data.available);
    assert!(hit, "second render is a memo hit");
    assert_eq!(second.text, first.text, "byte-identical on a hit");
    assert_eq!(recorded.calls.get(), 4, "zero index calls on the hit");
}

// T17. Kills Mu14 (available in the memo key).
#[test]
fn memo_ignores_available() {
    let case = mission_case("R8_memo_ignores_available");
    // The memo case records events + expected only; the generator rendered it
    // over project_big (R6's inputs), first at A=30000 then A=1024.
    let data = load_case_data(&mission_case("R6_big_cap_truncation"));
    let recorded = RecordingIndex::new(data.snapshot.clone());
    let mut slot = MissionSlot::default();
    let sources = MissionSources {
        repo_ctx_present: data.repo_ctx_present,
        kern_md: data.kern_md.as_deref(),
        env_facts: &data.env_facts,
        index: Some(&recorded as &dyn MissionIndex),
        env: data.env,
    };
    let (first, hit) = slot.render(&data.events, "s1", Some(&sources), 30000);
    assert!(!hit);
    assert_eq!(first.text, case["expected"]["block"].as_str().unwrap());
    assert_eq!(first.chars, 6052, "the A=30000 block was capped at 6000");
    let (second, hit) = slot.render(&data.events, "s1", Some(&sources), 1024);
    assert!(hit, "available is not part of the key");
    assert_eq!(second.text, first.text, "A=1024 reuses the A=30000 block");
    assert_eq!(second.chars, 6052);
    assert_eq!(recorded.calls.get(), 6, "no second index walk");
}

// T18. Kills Mu13 (memo key drops sid): two sids are two entries.
#[test]
fn memo_key_includes_sid() {
    let case = mission_case("R1_path_stem_env");
    let data = load_case_data(&case);
    let sources = MissionSources {
        repo_ctx_present: data.repo_ctx_present,
        kern_md: data.kern_md.as_deref(),
        env_facts: &data.env_facts,
        index: Some(&data.snapshot as &dyn MissionIndex),
        env: data.env,
    };
    let mut slot = MissionSlot::default();
    let (a1, hit) = slot.render(&data.events, "sid-a", Some(&sources), data.available);
    assert!(!hit);
    let (b1, hit) = slot.render(&data.events, "sid-b", Some(&sources), data.available);
    assert!(!hit, "a different sid must NOT share the block");
    assert_eq!(
        a1.text, b1.text,
        "same bytes are fine; the KEYS must differ"
    );
    assert_eq!(slot.keys().len(), 2);
    let (_, hit) = slot.render(&data.events, "sid-a", Some(&sources), data.available);
    assert!(hit, "the third call on the first sid is a hit");
    let mut one_sid = MissionSlot::default();
    let (_, hit) = one_sid.render(&data.events, "only", Some(&sources), data.available);
    assert!(!hit);
    let _ = one_sid.render(&data.events, "only", Some(&sources), data.available);
    assert_eq!(one_sid.keys().len(), 1);
    assert_eq!(slot.keys()[0].sid, "sid-a");
    assert_eq!(slot.keys()[1].src_n, slot.keys()[0].src_n);
}

// T19. Kills Mu14 (repo_ctx_present dropped from the key).
#[test]
fn repo_ctx_variants_are_distinct_memo_entries() {
    let case = mission_case("R10_repo_ctx_variants");
    // The memo case records events + expected only; the generator rendered it
    // over project_a (R1's inputs).
    let data = load_case_data(&mission_case("R1_path_stem_env"));
    let mut slot = MissionSlot::default();
    let make = |repo_ctx_present: bool| MissionSources {
        repo_ctx_present,
        kern_md: data.kern_md.as_deref(),
        env_facts: &data.env_facts,
        index: Some(&data.snapshot as &dyn MissionIndex),
        env: data.env,
    };
    let (plain, hit) = slot.render(&data.events, "s1", Some(&make(false)), data.available);
    assert!(!hit);
    assert_eq!(
        plain.text,
        case["expected"]["plain_block"].as_str().unwrap()
    );
    assert!(case["expected"]["plain_has_kern_md"].as_bool().unwrap());
    assert!(plain.text.contains("### KERN.md"));
    let (repo, hit) = slot.render(&data.events, "s1", Some(&make(true)), data.available);
    assert!(!hit, "the repo_ctx variant is a NEW entry, not a hit");
    assert_eq!(repo.text, case["expected"]["repo_block"].as_str().unwrap());
    assert!(!repo.text.contains("### KERN.md"));
    assert_eq!(slot.keys().len(), 2);
    assert!(!slot.keys()[0].repo_ctx_present);
    assert!(slot.keys()[1].repo_ctx_present);
}

// T20. Kills Mu15 (unbounded / drop-1 / drop-5 LRU policies).
#[test]
fn lru_eviction_parity() {
    let case = mission_case("R11_lru_eviction");
    let full_events = case["events"].as_array().unwrap().clone();
    let data = {
        let mut data = load_case_data(&mission_case("R1_path_stem_env"));
        data.events = full_events;
        data
    };
    let mut slot = MissionSlot::default();
    let mut window: Vec<Value> = Vec::new();
    for n in 1..=10_u64 {
        window.push(json_event(n, &format!("check alpha number {n}")));
        let sources = MissionSources {
            repo_ctx_present: data.repo_ctx_present,
            kern_md: data.kern_md.as_deref(),
            env_facts: &data.env_facts,
            index: Some(&data.snapshot as &dyn MissionIndex),
            env: data.env,
        };
        let _ = slot.render(&window, "s1", Some(&sources), data.available);
    }
    assert_eq!(slot.len(), 6);
    let keys = slot.keys();
    let src_ns: Vec<u64> = keys.iter().map(|key| key.src_n).collect();
    assert_eq!(src_ns, vec![5, 6, 7, 8, 9, 10], "keys 5..10 survive");
    let mut window10: Vec<Value> = Vec::new();
    for n in 1..=10_u64 {
        window10.push(json_event(n, &format!("check alpha number {n}")));
    }
    let sources = MissionSources {
        repo_ctx_present: data.repo_ctx_present,
        kern_md: data.kern_md.as_deref(),
        env_facts: &data.env_facts,
        index: Some(&data.snapshot as &dyn MissionIndex),
        env: data.env,
    };
    // A lookup of the EVICTED key 1 recomputes (miss).
    let (_, hit) = slot.render(&window10, "s1", Some(&sources), data.available);
    assert!(hit, "key 10 SURVIVES the eviction (keys 1..4 were drained)");
    let one = vec![json_event(1, "check alpha number 1")];
    let (_, hit) = slot.render(&one, "s1", Some(&sources), data.available);
    assert!(!hit, "evicted key 1 is a miss and recomputes");
}

fn json_event(n: u64, text: &str) -> Value {
    serde_json::json!({"kind": "user", "n": n, "text": text})
}

// T21. Kills Mu22 (fail-open removed) — plus the per-arm index_errors
// recording via injected query failures (DI-MP-11).
#[test]
fn fail_open_index_and_store_are_independent() {
    let (r12a, _) = render_case("R12a_fail_open_index");
    let case_a = mission_case("R12a_fail_open_index");
    assert_eq!(r12a.text, case_a["expected"]["block"].as_str().unwrap());
    assert!(!r12a.index_available);
    assert!(r12a.text.contains("### KERN.md") && r12a.text.contains("### env facts"));
    assert!(!r12a.text.contains("### codegraph"));

    let (r12b, _) = render_case("R12b_fail_open_store");
    let case_b = mission_case("R12b_fail_open_store");
    assert_eq!(r12b.text, case_b["expected"]["block"].as_str().unwrap());
    assert!(r12b.text.contains("### KERN.md") && r12b.text.contains("### codegraph"));
    assert!(!r12b.text.contains("### env facts"));
    assert_eq!(r12b.env_lines, 0);
    // env_error stays None in the injected-facts design: the pure layer owns
    // no env read to fail (DI-MP-2/DI-MP-9); the R12b shape IS the injected
    // empty-facts survival arm asserted above.
    assert_eq!(r12b.env_error, None);
    assert_eq!(r12b.strict_note, None);

    // Per-query swallowed errors are COUNTED (DI-MP-11): an index whose
    // module_paths works but find/outline fail still renders KERN.md.
    let case = mission_case("R1_path_stem_env");
    let data = load_case_data(&case);
    let mut recorded = RecordingIndex::new(data.snapshot.clone());
    recorded.fail_queries = true;
    let sources = MissionSources {
        repo_ctx_present: data.repo_ctx_present,
        kern_md: data.kern_md.as_deref(),
        env_facts: &data.env_facts,
        index: Some(&recorded as &dyn MissionIndex),
        env: data.env,
    };
    let source = mission_source(&data.events);
    let render = render_mission_packet(&source, &sources, data.available);
    assert!(
        render.text.contains("### KERN.md"),
        "fail-open keeps the other parts"
    );
    assert!(
        !render.text.contains("### codegraph"),
        "all query blocks were skipped"
    );
    assert!(
        render.index_errors >= 2,
        "find gamma + outline pkg/alpha.py both failed"
    );
}

// T30. Kills Mu6/Mu25 (byte slicing / str::len() for the find cap).
#[test]
fn unicode_find_body_is_chars_not_bytes() {
    let (render, _) = render_case("R14_unicode_find_truncation");
    let case = mission_case("R14_unicode_find_truncation");
    assert_eq!(render.text, case["expected"]["block"].as_str().unwrap());
    assert_eq!(render.chars, 463);
    assert_eq!(render.utf8_bytes, 481);
    assert_eq!(
        case["expected"]["find_body_chars"].as_u64().unwrap() as usize,
        399
    );
    assert_eq!(
        case["expected"]["find_body_bytes"].as_u64().unwrap() as usize,
        417
    );
    assert!(
        render.text.contains("uni_café_ünïcode_long_symbol_name_05"),
        "the multi-byte symbol survives the char-slice"
    );
}

// T31. Kills Mu29 (memo hit reuses the STALE latest_user_text): the cached
// block must seat before the FRESH latest user ("continue"), not the ask.
#[test]
fn memo_hit_tracks_latest_user_text() {
    let case = mission_case("R1_path_stem_env");
    let data = load_case_data(&case);
    let mut slot = MissionSlot::default();
    fn sources(data: &CaseData) -> MissionSources<'_> {
        MissionSources {
            repo_ctx_present: data.repo_ctx_present,
            kern_md: data.kern_md.as_deref(),
            env_facts: &data.env_facts,
            index: Some(&data.snapshot as &dyn MissionIndex),
            env: data.env,
        }
    }
    let turn_one = vec![json_event(
        1,
        "please check pkg/alpha.py and gamma then pytest",
    )];
    let (first, hit) = slot.render(&turn_one, "s1", Some(&sources(&data)), data.available);
    assert!(!hit);
    assert_eq!(
        first.latest_user_text,
        "please check pkg/alpha.py and gamma then pytest"
    );
    // Append a continuation: same src_n (the ask), new latest user text.
    let continued = vec![
        json_event(1, "please check pkg/alpha.py and gamma then pytest"),
        json_event(2, "continue"),
    ];
    let (second, hit) = slot.render(&continued, "s1", Some(&sources(&data)), data.available);
    assert!(hit, "same (sid, src_n, repo_ctx_present) key");
    assert_eq!(
        second.text, first.text,
        "the cached BLOCK is byte-identical"
    );
    assert_eq!(
        second.latest_user_text, "continue",
        "the seat input is refreshed from the LAST user event"
    );
    let view = vec![
        PagerMessage {
            role: "user".to_string(),
            text: "please check pkg/alpha.py and gamma then pytest".to_string(),
            ..PagerMessage::default()
        },
        PagerMessage {
            role: "assistant".to_string(),
            text: "ok".to_string(),
            ..PagerMessage::default()
        },
        PagerMessage {
            role: "user".to_string(),
            text: "continue".to_string(),
            ..PagerMessage::default()
        },
    ];
    assert_eq!(
        mission_insert_pos(&view, &second.latest_user_text),
        Some(2),
        "the seat moves before the FRESH latest user text; a stale seat would
         land at 0 (Mu29)"
    );
}

// ---- purity gate (warning-level; behavioral tests are authoritative) ------

/// C3/C5/C14 hygiene: the pure renderer module must not name impure seams.
/// A source scan is brittle, so this is a warning-level regression aid; the
/// behavioral fail-open/byte tests above are the authoritative proof.
#[test]
fn mission_packet_module_has_no_impure_seams() {
    let source = include_str!("mission_packet.rs");
    for token in ["std::fs", "std::env", "rusqlite", "Command", "SystemTime"] {
        assert!(
            !source.contains(token),
            "mission_packet.rs must not name impure seam {token}"
        );
    }
}
