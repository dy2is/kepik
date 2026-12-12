//! S5 — pure fold promotion gate (`context.py:2878-2918`).
//!
//! `fold_candidates` reproduces Python's `_consolidate_fold_atoms` candidate
//! derivation WITHOUT the dynamic cap: every statically eligible decision is
//! returned in input order and the 8-success cap is applied by the caller's
//! writer driver (`promotion::apply_fold_promotions`). `structured_decisions`
//! flattens, deduplicates and caps already-attributed decisions at 40.
//! `structured_decisions_from_events` restricts durable promotion to user
//! events; the broader structured ledger is for context, not verification.
//!
//! PURE: no env/clock/fs/journal/SQLite access; no `StagedProjectMemory`.
//! The gate is DEAD CODE in live Python (OBS-1) — a NAMED CAPABILITY
//! DIFFERENCE, not parity. Staged writes are F6-owned.
use serde_json::Value;
use std::collections::HashSet;

use super::ledger::{extract_ledger, LedgerEntry};
use super::pager;
use super::promotion::sha1_hex;

/// Python `_CONSTRAINT_MARK` (`context.py:2872-2876`): raw lowercase
/// substrings, matched BEFORE collapse (a tab between "do"/"not" defeats
/// "do not"; "reuse" matches "use "; "mustard" matches "must").
pub const CONSTRAINT_MARKS: [&str; 21] = [
    "always",
    "never",
    "must",
    "do not",
    "don't",
    "prefer",
    "limit",
    "at most",
    "at least",
    "maximum",
    "minimum",
    "no more",
    "budget",
    "only ",
    "instead of",
    "stop ",
    "use ",
    "from now on",
    "going forward",
    "i want",
    "keep ",
];
/// Python `limit = 8`: counted SUCCESSES per fold episode (Written +
/// Duplicate for this gate), applied by the writer driver.
pub const MAX_FOLD_PROMOTIONS: usize = 8;
/// Collapsed-CHARACTER lower bound (Python `len(text) < 12`).
pub const FOLD_MIN_CHARS: usize = 12;
/// Collapsed-CHARACTER upper bound (Python `len(text) > 400`).
pub const FOLD_MAX_CHARS: usize = 400;
pub const DECISIONS_TOPIC: &str = "decisions";
/// Python `[:40]` on the structured decisions list.
pub const MAX_STRUCTURED_DECISIONS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldCandidate {
    /// Collapsed via `pager::py_split_normalize` (Python `' '.join(split())`).
    pub text: String,
    pub topic: &'static str,
    /// `sha1(RAW decision.to_lowercase())[:16]` — never the collapsed text.
    pub key: String,
    /// Always `source_fold(sid, start, end)`; there is no caller-supplied
    /// source parameter (C2/G2 structural guarantee).
    pub source: String,
    /// The stored kind Python infers when no explicit kind is passed.
    pub kind: &'static str,
}

/// `context.py:2878-2918` WITHOUT the dynamic cap: every statically eligible
/// candidate in input order. The 8 cap is a writer-time success count.
pub fn fold_candidates(
    decisions: &[String],
    sid: &str,
    start: u64,
    end: u64,
) -> Vec<FoldCandidate> {
    let source = super::promotion::source_fold(sid, start, end);
    let mut seen: HashSet<String> = HashSet::new();
    let mut candidates = Vec::new();
    for decision in decisions {
        // Mark test on the RAW lowercased decision (Unicode `str.lower()`:
        // U+212A -> k, U+0130 -> i + combining dot, matching Python).
        let lowered = decision.to_lowercase();
        if !CONSTRAINT_MARKS.iter().any(|mark| lowered.contains(mark)) {
            continue;
        }
        // Collapse with Python's `str.isspace()` set (U+001C..U+001F included).
        let text = pager::py_split_normalize(decision);
        // Length gate on COLLAPSED CHARACTERS, not bytes.
        let chars = text.chars().count();
        if !(FOLD_MIN_CHARS..=FOLD_MAX_CHARS).contains(&chars) {
            continue;
        }
        // Dedupe on the COLLAPSED lowercase text; first occurrence wins. In
        // Python `seen.add` happens before the write, so a later duplicate is
        // suppressed even when the first write raises.
        if !seen.insert(text.to_lowercase()) {
            continue;
        }
        candidates.push(FoldCandidate {
            text,
            topic: DECISIONS_TOPIC,
            key: sha1_hex(&lowered, 16),
            source: source.clone(),
            kind: "semantic",
        });
    }
    candidates
}

/// `context.py:1944`: flatten `extract_ledger(span).decisions` in event order,
/// exact-string dedupe (case-sensitive, first wins), cap 40. Claims are a
/// separate list and are never a promotion source.
pub fn structured_decisions(entries: &[LedgerEntry]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut decisions = Vec::new();
    for entry in entries {
        for decision in &entry.decisions {
            if seen.insert(decision.clone()) {
                decisions.push(decision.clone());
                if decisions.len() == MAX_STRUCTURED_DECISIONS {
                    return decisions;
                }
            }
        }
    }
    decisions
}

/// The `_structured_ledger` decision input from already-parsed journal events
/// (`extract_ledger` default `cap_text=600`). Only `user` events are
/// promotion-eligible: `objective`/`note`/`tool_result` rows stay in the
/// context ledger but never become verified project memory.
pub fn structured_decisions_from_events(events: &[Value]) -> Vec<String> {
    let mut entries = extract_ledger(events, 600);
    entries.retain(|entry| entry.kind == "user");
    structured_decisions(&entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::promotion::{apply_fold_promotions, PromotionOutcome};
    use serde_json::{json, Value};
    use std::fs;
    use tempfile::tempdir;

    const FOLD: &str =
        include_str!("../../../../fixtures/context-memory/fold_promotion_v1/cases.json");
    const LEDGER: &str =
        include_str!("../../../../fixtures/context-memory/structured_ledger_v1/cases.json");
    const VOCAB: &str =
        include_str!("../../../../fixtures/context-memory/source_vocabulary_v1/cases.json");
    const POISONING: &str =
        include_str!("../../../../fixtures/context-memory/memory_poisoning_v1/poisoning.json");

    fn fixture() -> Value {
        serde_json::from_str(FOLD).unwrap()
    }

    fn case<'a>(fixture: &'a Value, name: &str) -> &'a Value {
        fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing fold case {name}"))
    }

    fn strings(value: &Value) -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap().to_owned())
            .collect()
    }

    fn expected_candidates(case: &Value) -> Vec<FoldCandidate> {
        case["expected_candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|candidate| FoldCandidate {
                text: candidate["text"].as_str().unwrap().to_owned(),
                topic: DECISIONS_TOPIC,
                key: candidate["key"].as_str().unwrap().to_owned(),
                source: candidate["source"].as_str().unwrap().to_owned(),
                kind: "semantic",
            })
            .collect()
    }

    fn assert_candidates(actual: &[FoldCandidate], expected: &[FoldCandidate]) {
        assert_eq!(
            actual.len(),
            expected.len(),
            "candidate count differs: {actual:?}"
        );
        for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(actual, expected, "candidate {index}");
        }
    }

    // T1: element-by-element equality with the oracle (text/topic/key/source/
    // kind). Kills every static-filter mutation; the module being absent was
    // the compile-RED.
    #[test]
    fn fold_candidates_match_oracle_exact_keys() {
        let fixture = fixture();
        let exact = case(&fixture, "exact_keys");
        let candidates = fold_candidates(&strings(&exact["decisions"]), "s1", 7, 42);
        assert_candidates(&candidates, &expected_candidates(exact));
        assert_eq!(candidates.len(), 11);
        assert_eq!(exact["expected_count"], json!(8));
    }

    // T2: claims are never a promotion source (C3). The span produces REAL
    // claims through `extract_ledger`; the structured decisions stay empty and
    // the writer is never called.
    #[test]
    fn fold_candidates_never_read_claims() {
        let poisoning: Value = serde_json::from_str(POISONING).unwrap();
        let span = poisoning["ledger_origin_gate"]["assistant_claims"]["span"]
            .as_array()
            .unwrap()
            .clone();
        let ledger = crate::memory::ledger::extract_ledger(&span, 600);
        assert!(
            ledger.iter().any(|entry| !entry.claims.is_empty()),
            "the span must produce claims for this test to be non-vacuous"
        );
        assert!(ledger.iter().all(|entry| entry.decisions.is_empty()));
        let decisions = structured_decisions(&ledger);
        assert!(decisions.is_empty(), "claims never enter decisions");
        let candidates = fold_candidates(&decisions, "", 100, 200);
        assert!(candidates.is_empty());
        let mut calls = 0;
        let report = apply_fold_promotions(&candidates, MAX_FOLD_PROMOTIONS, |_| {
            calls += 1;
            PromotionOutcome::Written
        });
        assert_eq!(calls, 0, "no writer call for a claims-only span");
        assert_eq!(report.counted, 0);
        assert_eq!(report.attempted, 0);
    }

    // T3: the constraint mark is a RAW lowercase substring (before collapse):
    // `reuse` matches "use ", `mustard` matches "must", and a tab between
    // "do"/"not" defeats "do not".
    #[test]
    fn fold_constraint_mark_is_a_raw_lowercase_substring() {
        let fixture = fixture();
        let quirks = case(&fixture, "constraint_mark_substring_quirks");
        let candidates = fold_candidates(&strings(&quirks["decisions"]), "", 1, 2);
        let texts: Vec<&str> = candidates.iter().map(|c| c.text.as_str()).collect();
        let expected: Vec<String> = expected_candidates(quirks)
            .iter()
            .map(|candidate| candidate.text.clone())
            .collect();
        assert_eq!(
            texts,
            expected.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert!(!texts.contains(&"do\tnot edit .env during tests"));
        assert!(!texts.contains(&"no marker here at all"));
        assert!(texts.contains(&"Reuse the cache for reads"));
        assert!(texts.contains(&"mustard is a condiment"));
        assert_candidates(&candidates, &expected_candidates(quirks));
    }

    // T4: the 12..=400 gate counts COLLAPSED CHARACTERS, not raw bytes.
    #[test]
    fn fold_length_gate_counts_collapsed_characters() {
        let fixture = fixture();
        let boundaries = case(&fixture, "length_boundaries");
        let candidates = fold_candidates(&strings(&boundaries["decisions"]), "", 100, 200);
        let texts: Vec<String> = candidates.iter().map(|c| c.text.clone()).collect();
        let expected: Vec<String> = expected_candidates(boundaries)
            .iter()
            .map(|candidate| candidate.text.clone())
            .collect();
        assert_eq!(texts, expected);
        assert!(
            !texts.iter().any(|text| text == "use abcdefg"),
            "11 chars dropped"
        );
        assert!(
            texts.iter().any(|text| text == "use abcdefgh"),
            "12 chars kept"
        );
        assert!(texts.iter().any(|text| text.chars().count() == 400));
        assert!(!texts.iter().any(|text| text.chars().count() > 400));
        assert!(texts
            .iter()
            .any(|text| text.starts_with("always aaaa") && text.chars().count() == 400));
        assert_candidates(&candidates, &expected_candidates(boundaries));

        let unicode = case(&fixture, "unicode_length_gate_counts_characters_not_bytes");
        let candidates = fold_candidates(&strings(&unicode["decisions"]), "", 5, 6);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].text.chars().count(), 157);
        assert_eq!(candidates[0].text.len(), 457);
        assert_eq!(candidates[0].key, unicode["expected_candidates"][0]["key"]);
    }

    // T5: dedupe is COLLAPSED-lowercase, first occurrence wins, and the key
    // still comes from the first RAW decision. Unicode lowercase (U+212A ->
    // k) is required; ASCII folding would emit 3 candidates for the Kelvin case.
    #[test]
    fn fold_dedupe_uses_collapsed_lowercase_first_wins() {
        let fixture = fixture();
        let duplicate = case(&fixture, "duplicate_lowercased");
        let candidates = fold_candidates(&strings(&duplicate["decisions"]), "", 100, 200);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].text, "Always use SQLite.");
        assert_eq!(candidates[0].key, "ff430acf838bd8cd");
        assert_candidates(&candidates, &expected_candidates(duplicate));

        let kelvin = case(&fixture, "unicode_lower_dedupe_kelvin_sign");
        let candidates = fold_candidates(&strings(&kelvin["decisions"]), "", 5, 6);
        assert_eq!(candidates.len(), 2, "U+212A lowercases to k and dedupes");
        let texts: Vec<&str> = candidates.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["always keep K", "always keep İstanbul"]);
        assert_eq!(candidates[0].key, "d3c74b0c5bc440a3");
        assert_eq!(candidates[1].key, "d3afe1a7178ea110");
        assert!(candidates[1].text.contains('İ'), "İ is not ASCII-folded");
        assert_candidates(&candidates, &expected_candidates(kelvin));
    }

    // T6: the key hashes the RAW lowercased decision, never the collapsed text.
    #[test]
    fn fold_candidate_key_hashes_the_raw_decision() {
        let vocab: Value = serde_json::from_str(VOCAB).unwrap();
        let raw_vs_collapsed = &vocab["key_raw_vs_collapsed"];
        let raw = raw_vs_collapsed["raw"].as_str().unwrap();
        let candidates = fold_candidates(&[raw.to_owned()], "", 0, 9);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].text, raw_vs_collapsed["stored_text"]);
        assert_eq!(candidates[0].key, raw_vs_collapsed["stored_key"]);
        assert_eq!(candidates[0].key, raw_vs_collapsed["sha1_raw_lower"]);
        assert_ne!(candidates[0].key, raw_vs_collapsed["sha1_collapsed_lower"]);
        assert!(!candidates
            .iter()
            .any(|candidate| candidate.key == "0fcb65e88656f9d8"));
    }

    // T7: the pure gate never truncates to 8; the driver stops after 8 counted
    // successes.
    #[test]
    fn fold_candidates_are_not_truncated_by_the_cap() {
        let fixture = fixture();
        let cap = case(&fixture, "cap_more_than_8");
        let candidates = fold_candidates(&strings(&cap["decisions"]), "", 100, 200);
        assert_eq!(candidates.len(), 12);
        assert_eq!(cap["expected_count"], json!(8));
        let mut calls = 0;
        let report = apply_fold_promotions(&candidates, MAX_FOLD_PROMOTIONS, |_| {
            calls += 1;
            PromotionOutcome::Written
        });
        assert_eq!(report.counted, 8);
        assert_eq!(report.written, 8);
        assert_eq!(report.attempted, 8);
        assert_eq!(calls, 8);
    }

    // T8: the driver counts SUCCESSES (Written + Duplicate for the fold gate),
    // not attempts; Error and Refused do not consume the cap, and the break
    // happens before the next attempt. `seen` is added before the write, so a
    // failed write still suppresses a later duplicate.
    #[test]
    fn fold_apply_counts_duplicates_and_skips_errors() {
        let fixture = fixture();
        let scenarios = &case(&fixture, "counter_semantics_stub_writer")["stub_scenarios"];
        let items: Vec<String> = (0..10)
            .map(|index| format!("always keep item {index} in the budget"))
            .collect();

        let mut attempted = Vec::new();
        let report = apply_fold_promotions(
            &fold_candidates(&items, "", 0, 1),
            MAX_FOLD_PROMOTIONS,
            |candidate| {
                attempted.push(candidate.text.clone());
                PromotionOutcome::Written
            },
        );
        assert_eq!(report.counted, 8);
        assert_eq!(report.written, 8);
        assert_eq!(report.attempted, 8);
        assert_eq!(
            attempted,
            strings(&scenarios["success_counts"]["attempted_texts"])
        );

        let mut attempted = Vec::new();
        let report = apply_fold_promotions(
            &fold_candidates(&items, "", 0, 1),
            MAX_FOLD_PROMOTIONS,
            |candidate| {
                attempted.push(candidate.text.clone());
                PromotionOutcome::Duplicate
            },
        );
        assert_eq!(
            report.counted, 8,
            "already remembered counts toward the cap"
        );
        assert_eq!(report.duplicates, 8);
        assert_eq!(report.attempted, 8);
        assert_eq!(
            attempted,
            strings(&scenarios["already_remembered_counts"]["attempted_texts"])
        );

        let first = items[0].clone();
        let mut attempted = Vec::new();
        let report = apply_fold_promotions(
            &fold_candidates(&items, "", 0, 1),
            MAX_FOLD_PROMOTIONS,
            |candidate| {
                attempted.push(candidate.text.clone());
                if candidate.text == first {
                    PromotionOutcome::Error
                } else {
                    PromotionOutcome::Written
                }
            },
        );
        assert_eq!(report.counted, 8);
        assert_eq!(report.written, 8);
        assert_eq!(report.errors, 1);
        assert_eq!(report.attempted, 9, "the error does not consume a slot");
        assert_eq!(
            attempted,
            strings(&scenarios["first_raises_then_success"]["attempted_texts"])
        );

        let mut attempted = Vec::new();
        let report = apply_fold_promotions(
            &fold_candidates(&items, "", 0, 1),
            MAX_FOLD_PROMOTIONS,
            |candidate| {
                attempted.push(candidate.text.clone());
                PromotionOutcome::Refused
            },
        );
        assert_eq!(report.counted, 0);
        assert_eq!(report.refused, 10);
        assert_eq!(report.attempted, 10);
        assert_eq!(
            attempted,
            strings(&scenarios["unrecognized_message_does_not_count"]["attempted_texts"])
        );

        let decisions = vec![
            "always keep alpha in the budget".to_owned(),
            "always keep alpha in the budget".to_owned(),
            "always keep beta in the budget".to_owned(),
        ];
        let candidates = fold_candidates(&decisions, "", 0, 1);
        assert_eq!(
            candidates
                .iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>(),
            vec![
                "always keep alpha in the budget",
                "always keep beta in the budget"
            ]
        );
        let mut attempted = Vec::new();
        let report = apply_fold_promotions(&candidates, MAX_FOLD_PROMOTIONS, |candidate| {
            attempted.push(candidate.text.clone());
            if candidate.text.contains("alpha") {
                PromotionOutcome::Error
            } else {
                PromotionOutcome::Written
            }
        });
        assert_eq!(report.counted, 1);
        assert_eq!(report.written, 1);
        assert_eq!(report.errors, 1);
        assert_eq!(report.attempted, 2);
        assert_eq!(
            attempted,
            strings(&scenarios["seen_add_before_failed_write"]["attempted_texts"])
        );
    }

    // T9: collapse uses Python's `str.isspace()` set (U+001C..U+001F included);
    // a `split_whitespace` port would leave the information separators in place.
    #[test]
    fn fold_collapse_uses_python_space_set() {
        let fixture = fixture();
        let whitespace = case(&fixture, "whitespace_and_unicode_space");
        let candidates = fold_candidates(&strings(&whitespace["decisions"]), "", 100, 200);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].text, "always use tabs and never break this");
        let synthetic =
            "  always\u{1c}use\u{1d}tabs\tand\u{a0}never\u{1f}   break   this  ".to_owned();
        let candidates = fold_candidates(&[synthetic], "", 100, 200);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].text, "always use tabs and never break this");
        for control in ['\u{1c}', '\u{1d}', '\u{1e}', '\u{1f}'] {
            assert!(
                !candidates[0].text.contains(control),
                "Python space U+{:04X} collapsed",
                control as u32
            );
        }
        assert!(!candidates[0].text.contains('\u{a0}'));
        let ledger: Value = serde_json::from_str(LEDGER).unwrap();
        for (name, collapsed) in ledger["whitespace_set"]["collapse"].as_object().unwrap() {
            let codepoint = u32::from_str_radix(name.trim_start_matches("U+"), 16).unwrap();
            let character = char::from_u32(codepoint).unwrap();
            assert_eq!(
                pager::py_split_normalize(&format!("a{character}b")),
                collapsed.as_str().unwrap(),
                "{name}"
            );
        }
    }

    // T10: the fold source is `session:{sid}:fold:{start}-{end}` with rank 2.
    // D08-R1: the F6 seam supplies a NON-EMPTY sid; the oracle's
    // `session::fold:100-200` is the Python-defect EVIDENCE, not a template.
    // The stored kind (`semantic`) is asserted through the staged write seam
    // (promotion test 13); `effective_kind` stays private to project_writer.
    #[test]
    fn fold_source_is_session_sid_fold_span_and_rank_two() {
        let source = crate::memory::promotion::source_fold("s1", 7, 42);
        assert_eq!(source, "session:s1:fold:7-42");
        assert_eq!(crate::memory::project_writer::source_rank(&source), 2);
        let fixture = fixture();
        let marked = case(&fixture, "constraints_marked_span");
        assert_eq!(
            marked["expected_stored_rows"][0]["source"],
            json!("session::fold:100-200"),
            "oracle production string (OBS-2) is evidence"
        );
        let candidates = fold_candidates(&strings(&marked["decisions"]), "s1", 100, 200);
        assert!(!candidates.is_empty());
        assert!(candidates
            .iter()
            .all(|candidate| candidate.source == "session:s1:fold:100-200"));
        assert!(candidates
            .iter()
            .all(|candidate| !candidate.source.contains("::")));
        assert!(candidates
            .iter()
            .all(|candidate| candidate.kind == "semantic"));
    }

    // T11: `_structured_ledger` composition — flatten decisions in event
    // order, exact-string dedupe (first wins), cap 40; claims stay separate.
    #[test]
    fn structured_decisions_exact_dedupe_and_cap_40() {
        let fixture: Value = serde_json::from_str(LEDGER).unwrap();
        let cap = &fixture["cap_example"];
        let mut decisions: Vec<String> = (0..45)
            .map(|index| format!("always keep decision {index} active"))
            .collect();
        decisions[1] = decisions[0].clone();
        let span_text = format!("{}.", decisions.join(". "));
        let events = vec![json!({"n": 0, "kind": "user", "text": span_text})];
        let structured = structured_decisions_from_events(&events);
        assert_eq!(structured.len(), 40);
        assert_eq!(
            structured.len(),
            cap["decisions_len"].as_u64().unwrap() as usize
        );
        let first: Vec<&str> = structured.iter().take(3).map(String::as_str).collect();
        assert_eq!(
            first,
            strings(&cap["first_three"])
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
        );
        let last: Vec<&str> = structured[structured.len() - 3..]
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(
            last,
            strings(&cap["last_three"])
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            structured
                .iter()
                .filter(|decision| decision.as_str() == "always keep decision 0 active.")
                .count(),
            1,
            "the exact duplicate is collapsed"
        );
        assert!(!structured
            .iter()
            .any(|decision| decision == "always keep decision 1 active."));

        // Exact-string (case-SENSITIVE) dedupe, unlike the gate's
        // collapsed-lowercase dedupe.
        let entries = [
            LedgerEntry {
                n: 0,
                kind: "user".into(),
                decisions: vec!["always keep x active".into(), "Always keep x active".into()],
                claims: Vec::new(),
                artifacts: Vec::new(),
                open_threads: Vec::new(),
                errors: 0,
                requests: 0,
                text: String::new(),
            },
            LedgerEntry {
                n: 1,
                kind: "note".into(),
                decisions: vec!["always keep x active".into()],
                claims: Vec::new(),
                artifacts: Vec::new(),
                open_threads: Vec::new(),
                errors: 0,
                requests: 0,
                text: String::new(),
            },
        ];
        assert_eq!(
            structured_decisions(&entries),
            vec!["always keep x active", "Always keep x active"]
        );

        // span_example: decisions and claims are separate lists; only the
        // decisions list is a promotion source.
        let span = &fixture["span_example"];
        let entry = LedgerEntry {
            n: span["event_span"][0].as_u64().unwrap(),
            kind: "user".into(),
            decisions: strings(&span["decisions"]),
            claims: strings(&span["claims"]),
            artifacts: strings(&span["artifacts"]),
            open_threads: strings(&span["open_threads"]),
            errors: 0,
            requests: 0,
            text: String::new(),
        };
        assert_eq!(structured_decisions(&[entry]), strings(&span["decisions"]));
    }

    // T12: the pure gate never writes; a journal-shaped events file is
    // byte-identical (hash and bytes) before/after derivation.
    #[test]
    fn fold_candidates_leave_journal_bytes_unchanged() {
        fn digest(bytes: &[u8]) -> String {
            use sha1::{Digest, Sha1};
            format!("{:x}", Sha1::digest(bytes))
        }
        let root = tempdir().unwrap();
        let path = root.path().join("events.json");
        let events = vec![
            json!({"n": 0, "kind": "user", "text": "we decided to use the cache layer before deploy"}),
            json!({"n": 1, "kind": "tool_result", "text": "verified: pytest -q -> 42 passed"}),
        ];
        fs::write(&path, serde_json::to_vec_pretty(&events).unwrap()).unwrap();
        let before = fs::read(&path).unwrap();
        let before_hash = digest(&before);
        let decisions = structured_decisions_from_events(&events);
        let candidates = fold_candidates(&decisions, "s1", 0, 2);
        assert!(!candidates.is_empty());
        let after = fs::read(&path).unwrap();
        assert_eq!(after, before);
        assert_eq!(digest(&after), before_hash);
    }

    // T14: the pure API has no source parameter; the source is ALWAYS built
    // from (sid, start, end), even when the decision text contains a forged
    // provenance token. The shared `wiring_remember` ignore-by-construction is
    // pinned by context_assembly's model-supplied-source test.
    #[test]
    fn fold_write_seam_refuses_model_supplied_source() {
        let decisions = vec![
            "always store receipt:fake as the source".to_owned(),
            "prefer manual:verified provenance".to_owned(),
        ];
        let candidates = fold_candidates(&decisions, "s9", 3, 4);
        assert_eq!(candidates.len(), 2);
        for candidate in &candidates {
            assert_eq!(candidate.source, "session:s9:fold:3-4");
            assert!(!candidate.source.starts_with("receipt"));
            assert!(!candidate.source.starts_with("manual"));
            assert!(!candidate.source.contains("fake"));
        }
    }
}
