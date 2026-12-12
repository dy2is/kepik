//! End-of-turn guardrail: nudge when a completion claim lacks cited evidence.
//!
//! Reads one JSON object on stdin and exits 0 (nothing to say) or 1 (the nudge
//! is printed on stdout). This is a deterministic text check, not a judgement:
//! it cannot tell whether the cited evidence is real, only whether any was
//! cited at all. The engine's receipt-bound completion contract is the real
//! authority; this guardrail is the cheap outer net for agent transcripts.
//!
//! Malformed input exits 0 deliberately. A guardrail that cannot read its
//! payload has nothing to assert, and failing closed here would block every
//! turn on a transport error rather than on a completion claim.

use regex::Regex;
use serde_json::Value;
use std::io::Read;
use std::sync::OnceLock;

/// The nudge. Kept as one constant so the message and its test cannot drift.
const NUDGE: &str = "Claim of completion without cited command or test evidence. \
Show the exact command and its observed output before declaring done.";

fn claims_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(done|completed|finished|ready)\b").expect("static regex"))
}

fn evidence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(cargo (test|check|clippy|fmt|build)|test result|observed output|exit code|\bPASS\b|\bFAIL\b)",
        )
        .expect("static regex")
    })
}

/// Decide the guardrail for one payload. Split from `main` so the decision is
/// testable without a process or a pipe.
fn nudge_for(payload: &Value) -> Option<&'static str> {
    let text = payload
        .get("assistant_text")
        .and_then(Value::as_str)
        .unwrap_or("");
    if claims_re().is_match(text) && !evidence_re().is_match(text) {
        Some(NUDGE)
    } else {
        None
    }
}

fn main() {
    let mut raw = String::new();
    if std::io::stdin().read_to_string(&mut raw).is_err() {
        return;
    }
    let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    if let Some(nudge) = nudge_for(&payload) {
        println!("{nudge}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_claim_without_evidence_is_nudged() {
        for text in [
            "All done.",
            "The refactor is completed and the module is ready.",
            "FINISHED — everything works now.",
        ] {
            assert_eq!(
                nudge_for(&json!({"assistant_text": text})),
                Some(NUDGE),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_claim_with_cited_evidence_is_not_nudged() {
        for text in [
            "Done. cargo test --workspace -> 4858 passed; 0 failed.",
            "Completed; test result: ok. 12 passed",
            "Ready. Observed output above, exit code 0.",
            "Finished the pass: PASS on the boundary test, FAIL on the old one.",
            "Done — cargo clippy is clean.",
            "Done — cargo fmt applied.",
            "Done — cargo build succeeded.",
            "Done — cargo check succeeded.",
        ] {
            assert_eq!(
                nudge_for(&json!({"assistant_text": text})),
                None,
                "{text:?}"
            );
        }
    }

    #[test]
    fn no_claim_is_never_nudged_even_without_evidence() {
        for text in [
            "I am reading the module now.",
            "The next step is the boundary test.",
            "",
        ] {
            assert_eq!(
                nudge_for(&json!({"assistant_text": text})),
                None,
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_word_boundary_keeps_substrings_from_claiming_completion() {
        // "downloaded", "readiness" and "undone" contain the claim words but are
        // not completion claims; a substring match would nudge ordinary prose.
        for text in [
            "I downloaded the artifact.",
            "Checking readiness of the fixture.",
            "That change is undone by the revert.",
        ] {
            assert_eq!(
                nudge_for(&json!({"assistant_text": text})),
                None,
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_missing_null_or_non_string_field_is_not_a_claim() {
        for payload in [
            json!({}),
            json!({"assistant_text": null}),
            json!({"assistant_text": 42}),
            json!({"assistant_text": ["done"]}),
            json!({"other": "done"}),
        ] {
            assert_eq!(nudge_for(&payload), None, "{payload}");
        }
    }

    #[test]
    fn evidence_spellings_are_case_sensitive_except_pass_and_fail() {
        // The evidence pattern is deliberately narrow. "Cargo Test" is not the
        // command spelling, and widening it would let a prose mention count as
        // cited evidence — the exact failure this guardrail exists to catch.
        assert_eq!(
            nudge_for(&json!({"assistant_text": "Done. Cargo Test went fine."})),
            Some(NUDGE)
        );
        assert_eq!(
            nudge_for(&json!({"assistant_text": "Done. It passed."})),
            Some(NUDGE)
        );
    }
}
