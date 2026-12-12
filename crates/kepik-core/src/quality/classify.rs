//! Deterministic classification: ordered rules, no I/O, no environment, no
//! clock, no LLM.
//!
//! The boundary computes the facts (intent from the prompt, workspace facts
//! from the pinned tree, posture from configuration) and passes them pinned.
//! The rules fail closed upward: unknown code-looking input is at least T2,
//! never T0. `TierDecision::inputs_hash` identifies the exact facts a
//! decision was made from.
//!
//! Ordering is the design: no-mutation/non-code is checked first, so a poem
//! containing "release" and a question containing "credential" are T0;
//! irreversible intent is checked before risk, and risk before size.

use crate::quality::verdict::sha256_hex;
use crate::quality::{QualityMode, CLASSIFIER_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

/// What the prompt asks for.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct IntentFacts {
    /// The turn is expected to mutate the workspace.
    pub mutation_intent: bool,
    /// The turn is expected to produce or modify a code artifact.
    pub code_artifact: bool,
    /// The turn is expected to touch an irreversible/destructive surface.
    pub irreversible_intent: bool,
}

/// Workspace facts the boundary pinned before classification. With no diff
/// available (turn entry) every field is the default; a diff-derived decision
/// fills them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceFacts {
    pub risk_path: bool,
    pub new_module_path: bool,
    pub dependency_change: bool,
    pub test_weakening: bool,
    pub test_deletion: bool,
    pub touched_files: u16,
}

/// Posture facts: the selected mode, whether the host can mutate at all, and
/// an explicit floor.
#[derive(Clone, Copy, Debug)]
pub struct PostureFacts {
    pub mode: QualityMode,
    pub can_mutate: bool,
    pub forced_floor: Option<crate::quality::Tier>,
}

/// Pinned classifier inputs. `diff` is the proposal-only diff floor (the
/// review seam owns the real decision later).
pub struct ClassifierInputs<'a> {
    pub intent: IntentFacts,
    pub workspace: WorkspaceFacts,
    pub posture: PostureFacts,
    pub diff: Option<&'a str>,
}

/// A deterministic tier decision.
#[derive(Clone, Debug)]
pub struct TierDecision {
    pub tier: crate::quality::Tier,
    pub reasons: Vec<&'static str>,
    pub provisional: bool,
    pub forced: bool,
    pub process_level: crate::quality::ProcessLevel,
    pub inputs_hash: String,
}

/// Classify a task from pinned facts.
pub fn classify_task(inputs: ClassifierInputs<'_>) -> TierDecision {
    let mode = inputs.posture.mode;
    if mode == QualityMode::Off {
        return decision(
            crate::quality::Tier::T0,
            vec!["mode_off"],
            true,
            false,
            &inputs,
        );
    }

    let diff = inputs.diff.map(diff_facts);
    let workspace = match diff.as_ref() {
        Some(facts) => merge_workspace(inputs.workspace, facts.workspace),
        None => inputs.workspace,
    };
    let mutation = inputs.intent.mutation_intent || inputs.diff.is_some();
    let code = inputs.intent.code_artifact
        || diff
            .as_ref()
            .is_some_and(|facts| facts.workspace.touched_files > 0 && facts.code_artifact);
    let irreversible =
        inputs.intent.irreversible_intent || diff.as_ref().is_some_and(|facts| facts.irreversible);

    // Rule 2: no mutation intent and no code artifact is T0, even when the
    // prose mentions an irreversible concept. An explicit posture floor may
    // still raise it; `thorough` is a code-change floor and does not.
    if !mutation && !code {
        let mut tier = crate::quality::Tier::T0;
        let mut reasons = vec!["no_mutation_intent"];
        let mut forced = false;
        if let Some(floor) = inputs.posture.forced_floor {
            if tier < floor {
                tier = floor;
                reasons.push("forced_floor");
                forced = true;
            }
        }
        return decision(tier, reasons, inputs.diff.is_none(), forced, &inputs);
    }

    // Rule 3: irreversible intent or path is T4.
    if irreversible {
        return decision(
            crate::quality::Tier::T4,
            vec!["irreversible_intent"],
            inputs.diff.is_none(),
            false,
            &inputs,
        );
    }

    // Rule 4: any risk signal is T3.
    let mut reasons = Vec::new();
    if workspace.risk_path {
        reasons.push("risk_path");
    }
    if workspace.new_module_path {
        reasons.push("new_module_path");
    }
    if workspace.dependency_change {
        reasons.push("dependency_change");
    }
    if workspace.test_weakening {
        reasons.push("test_weakening");
    }
    if workspace.test_deletion {
        reasons.push("test_deletion");
    }
    let mut tier = if reasons.is_empty() {
        // Rule 5: size. A small, non-risk diff is T1; everything else with
        // mutation intent is at least T2 (rule 6, fail closed).
        let small = diff
            .as_ref()
            .is_some_and(|facts| facts.changed_lines <= 20 && workspace.touched_files <= 2);
        if small {
            reasons.push("small_diff");
            crate::quality::Tier::T1
        } else if mutation {
            reasons.push("mutation_intent_ambiguous");
            crate::quality::Tier::T2
        } else {
            reasons.push("code_artifact_without_size");
            crate::quality::Tier::T2
        }
    } else {
        crate::quality::Tier::T3
    };

    // Mode and posture floors may only raise.
    let mut forced = false;
    if mode == QualityMode::Quick && tier > crate::quality::Tier::T0 {
        reasons.push("quick_ceiling");
    }
    if mode == QualityMode::Thorough
        && tier > crate::quality::Tier::T0
        && tier < crate::quality::Tier::T3
    {
        tier = crate::quality::Tier::T3;
        reasons.push("thorough_floor");
        forced = true;
    }
    if let Some(floor) = inputs.posture.forced_floor {
        if tier < floor {
            tier = floor;
            reasons.push("forced_floor");
            forced = true;
        }
    }

    decision(tier, reasons, inputs.diff.is_none(), forced, &inputs)
}

/// A pure proposal classification over a unified diff. The sealed workflow
/// gate remains the authority; this can only propose.
pub fn classify_diff(diff: &str) -> TierDecision {
    let facts = diff_facts(diff);
    classify_task(ClassifierInputs {
        intent: IntentFacts {
            mutation_intent: true,
            code_artifact: facts.code_artifact,
            irreversible_intent: facts.irreversible,
        },
        workspace: facts.workspace,
        posture: PostureFacts {
            mode: QualityMode::Auto,
            can_mutate: true,
            forced_floor: None,
        },
        diff: Some(diff),
    })
}

/// Whether a tool effect is on the closed irreversible/destructive list. A
/// command that merely *looks* destructive is not claimed as T4.
pub fn irreversible_effect(tool: &str, argv: &[String], paths: &[String]) -> bool {
    if paths.iter().any(|path| is_irreversible_path(path)) {
        return true;
    }
    if tool != "exec" {
        return false;
    }
    let has = |needle: &str| argv.iter().any(|arg| arg == needle);
    if has("migrate") || has("release") || has("publish") {
        return true;
    }
    if has("push") && has("--force") {
        return true;
    }
    let joined = argv.join(" ");
    joined.contains("drop table")
        || joined.contains("DELETE FROM")
        || joined.contains("delete from")
        || joined.contains("rm -rf /")
}

/// Intent heuristics from the prompt. This is not a semantic parser: it
/// distinguishes workspace mutation from a text artifact, and detects the
/// closed irreversible phrases. It never escalates on a risk keyword alone
/// (the path/diff owns that).
pub fn intent_from_prompt(prompt: &str) -> IntentFacts {
    let lower = prompt.to_lowercase();
    let has = |needle: &str| lower.contains(needle);
    // Single-word verbs match a token, not a substring: "fix" must not match
    // "prefix", and "raise"/"lower" must not match "praise"/"flower".
    let has_word = |word: &str| {
        lower
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|token| token == word)
    };
    let text_artifact = [
        "poem", "story", "essay", "song", "letter", "haiku", "limerick",
    ]
    .iter()
    .any(|noun| has(noun))
        && (has_word("write") || has_word("compose") || has_word("draft"));
    let irreversible = [
        "migrate the state",
        "state migration",
        "migration to native",
        "switch authority",
        "switch the authority",
        "canonical authority",
        "authority switch",
        "cut over",
        "cutover",
        "release the",
        "publish the",
        "rotate the credential",
        "rotate the key",
        "drop table",
        "drop the database",
        "delete the database",
        "rm -rf",
        "effect posture",
        "effects posture",
    ]
    .iter()
    .any(|phrase| has(phrase));
    let mutation_phrase = [
        "add ",
        "add a",
        "remove ",
        "delete ",
        "move ",
        "update ",
        "change ",
        "bump ",
        "install ",
        "commit ",
        "merge ",
        "create ",
        "write ",
        "edit ",
        "make the tests pass",
        "get the tests passing",
        "get tests passing",
        "build ",
        "run cargo",
        "run the tests",
        "run tests",
        "apply the",
        "land the",
        "introduce ",
        "replace ",
    ]
    .iter()
    .any(|phrase| has(phrase));
    let mutation_verb = mutation_phrase
        || [
            "fix",
            "implement",
            "refactor",
            "rename",
            "modify",
            "patch",
            "migrate",
            "upgrade",
            "rebase",
            "revert",
            "debug",
            "repair",
            "raise",
            "lower",
        ]
        .iter()
        .any(|verb| has_word(verb));
    // A pure information question is not mutation intent. A request form
    // ("can you ...?", "could you ...?", "please ...") stays a request.
    let question_word = ["what", "why", "how", "where", "when", "who", "which"]
        .iter()
        .any(|word| has_word(word));
    let request_form = has("can you") || has("could you") || has("please");
    let information_question = lower.trim_end().ends_with('?') && question_word && !request_form;
    let mutation_intent =
        (mutation_verb || irreversible) && !text_artifact && !information_question;
    let code_artifact = mutation_intent
        && [
            "code",
            "function",
            "module",
            "crate",
            "struct",
            "enum",
            "trait",
            "impl",
            "compiler",
            "compile",
            "cargo",
            "rust",
            "python",
            "javascript",
            "typescript",
            "api",
            "test",
            "tests",
            "lint",
            "clippy",
            "fmt",
            "dependency",
            "package",
            "repository",
            "repo",
            "workspace",
            "diff",
            "patch",
            "refactor",
            "bug",
            "compile error",
            "build error",
        ]
        .iter()
        .any(|noun| has(noun));
    IntentFacts {
        mutation_intent,
        code_artifact,
        irreversible_intent: irreversible && !text_artifact && !information_question,
    }
}

fn decision(
    tier: crate::quality::Tier,
    mut reasons: Vec<&'static str>,
    provisional: bool,
    forced: bool,
    inputs: &ClassifierInputs<'_>,
) -> TierDecision {
    if reasons.is_empty() {
        // Unreachable by construction; a loud sentinel beats an empty list.
        reasons.push("classified");
    }
    let inputs_hash = inputs_hash(inputs);
    TierDecision {
        tier,
        reasons,
        provisional,
        forced,
        process_level: crate::quality::ProcessLevel::new(tier),
        inputs_hash,
    }
}

fn inputs_hash(inputs: &ClassifierInputs<'_>) -> String {
    let workspace = inputs.workspace;
    let payload = json!({
        "classifier_version": CLASSIFIER_VERSION,
        "intent": {
            "mutation": inputs.intent.mutation_intent,
            "code": inputs.intent.code_artifact,
            "irreversible": inputs.intent.irreversible_intent,
        },
        "workspace": {
            "risk_path": workspace.risk_path,
            "new_module_path": workspace.new_module_path,
            "dependency_change": workspace.dependency_change,
            "test_weakening": workspace.test_weakening,
            "test_deletion": workspace.test_deletion,
            "touched_files": workspace.touched_files,
        },
        "posture": {
            "mode": inputs.posture.mode.as_str(),
            "can_mutate": inputs.posture.can_mutate,
            "forced_floor": inputs.posture.forced_floor.map(crate::quality::Tier::as_str),
        },
        "diff_sha256": inputs.diff.map(|diff| sha256_hex(diff.as_bytes())),
    });
    sha256_hex(&serde_json::to_vec(&payload).expect("classifier inputs serialize"))
}

fn merge_workspace(pinned: WorkspaceFacts, derived: WorkspaceFacts) -> WorkspaceFacts {
    WorkspaceFacts {
        risk_path: pinned.risk_path || derived.risk_path,
        new_module_path: pinned.new_module_path || derived.new_module_path,
        dependency_change: pinned.dependency_change || derived.dependency_change,
        test_weakening: pinned.test_weakening || derived.test_weakening,
        test_deletion: pinned.test_deletion || derived.test_deletion,
        touched_files: pinned.touched_files.max(derived.touched_files),
    }
}

struct DiffFacts {
    workspace: WorkspaceFacts,
    code_artifact: bool,
    irreversible: bool,
    changed_lines: u32,
}

fn diff_facts(diff: &str) -> DiffFacts {
    let mut paths = BTreeSet::new();
    let mut new_paths = BTreeSet::new();
    let mut previous_path: Option<String> = None;
    let mut previous_is_dev_null = false;
    let mut changed_lines = 0_u32;
    let mut test_weakening = false;
    let mut test_deletion = false;
    let mut destructive = false;

    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some((_, target)) = rest.rsplit_once(" b/") {
                paths.insert(target.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("--- ") {
            previous_is_dev_null = rest.trim() == "/dev/null";
            previous_path = strip_diff_path(rest);
            if let Some(path) = &previous_path {
                paths.insert(path.clone());
            }
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            let target = rest.trim();
            if target == "/dev/null" {
                if let Some(path) = &previous_path {
                    if is_test_path(path) {
                        test_deletion = true;
                    }
                }
            } else if let Some(path) = strip_diff_path(rest) {
                if previous_is_dev_null && is_code_path(&path) {
                    new_paths.insert(path.clone());
                }
                paths.insert(path);
            }
            previous_is_dev_null = false;
        } else if line.starts_with('+') || line.starts_with('-') {
            let removal = line.starts_with('-');
            let body = &line[1..];
            changed_lines = changed_lines.saturating_add(1);
            if removal && (body.contains("#[test]") || body.contains("assert")) {
                test_weakening = true;
            }
            if body.contains("drop table")
                || body.contains("DROP TABLE")
                || body.contains("delete from")
                || body.contains("DELETE FROM")
                || body.contains("rm -rf")
            {
                destructive = true;
            }
        }
    }

    let touched_files = paths.len().min(u16::MAX as usize) as u16;
    let code_artifact = paths
        .iter()
        .any(|path| !is_doc_path(path) && is_code_path(path));
    let risk_path = paths.iter().any(|path| is_risk_path(path));
    let new_module_path = !new_paths.is_empty();
    let dependency_change = paths.iter().any(|path| is_dependency_path(path));
    let irreversible = destructive || paths.iter().any(|path| is_irreversible_path(path));

    DiffFacts {
        workspace: WorkspaceFacts {
            risk_path,
            new_module_path,
            dependency_change,
            test_weakening,
            test_deletion,
            touched_files,
        },
        code_artifact,
        irreversible,
        changed_lines,
    }
}

fn strip_diff_path(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let path = raw
        .strip_prefix("a/")
        .or_else(|| raw.strip_prefix("b/"))
        .unwrap_or(raw);
    if path.is_empty() || path == "/dev/null" {
        None
    } else {
        Some(path.to_owned())
    }
}

fn is_doc_path(path: &str) -> bool {
    path.starts_with("docs/")
        || path.ends_with(".md")
        || path.ends_with(".rst")
        || path.ends_with(".txt")
}

fn is_code_path(path: &str) -> bool {
    [
        ".rs", ".py", ".js", ".ts", ".tsx", ".jsx", ".toml", ".json", ".lock",
    ]
    .iter()
    .any(|extension| path.ends_with(extension))
        || path.ends_with("mod.rs")
}

fn is_test_path(path: &str) -> bool {
    path.contains("/tests/")
        || path.contains("/test/")
        || path.rsplit('/').next().is_some_and(|name| {
            name.starts_with("test_")
                || name.ends_with("_test.rs")
                || name.ends_with("_test.py")
                || name.contains(".test.")
                || name.contains(".spec.")
        })
}

fn is_dependency_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(
        name,
        "Cargo.toml"
            | "Cargo.lock"
            | "pyproject.toml"
            | "uv.lock"
            | "package.json"
            | "package-lock.json"
    )
}

fn is_risk_path(path: &str) -> bool {
    [
        "auth",
        "crypto",
        "migration",
        "persistence",
        "network",
        "sandbox",
        "approval",
        "effects",
        "provider",
        "journal",
        "protocol",
        "schema",
        "security",
        "storage/",
        "steering",
        "cancel",
    ]
    .iter()
    .any(|signal| path.contains(signal))
        || path.ends_with("wire.rs")
        || path.ends_with("reducer.rs")
        || path.ends_with("engine_event.rs")
        || path.ends_with("tools/policy.rs")
}

fn is_irreversible_path(path: &str) -> bool {
    [
        "migration",
        "authority",
        "release",
        "publish",
        "credential",
        "secret",
        ".env",
    ]
    .iter()
    .any(|signal| path.contains(signal))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::Tier;

    fn classify(prompt: &str) -> TierDecision {
        classify_task(ClassifierInputs {
            intent: intent_from_prompt(prompt),
            workspace: WorkspaceFacts::default(),
            posture: PostureFacts {
                mode: QualityMode::Auto,
                can_mutate: true,
                forced_floor: None,
            },
            diff: None,
        })
    }

    fn classify_with_mode(prompt: &str, mode: QualityMode) -> TierDecision {
        classify_task(ClassifierInputs {
            intent: intent_from_prompt(prompt),
            workspace: WorkspaceFacts::default(),
            posture: PostureFacts {
                mode,
                can_mutate: true,
                forced_floor: None,
            },
            diff: None,
        })
    }

    const DOC_DIFF: &str = "diff --git a/docs/guide.md b/docs/guide.md\n--- a/docs/guide.md\n+++ b/docs/guide.md\n@@ -1,2 +1,2 @@\n-old\n+new\n";
    const RISK_DIFF: &str = "diff --git a/crates/kepik-core/src/engine_event.rs b/crates/kepik-core/src/engine_event.rs\n--- a/crates/kepik-core/src/engine_event.rs\n+++ b/crates/kepik-core/src/engine_event.rs\n@@ -1,1 +1,2 @@\n+pub struct Extra;\n";
    const NEW_MODULE_DIFF: &str = "diff --git a/crates/kepik-core/src/quality/new.rs b/crates/kepik-core/src/quality/new.rs\n--- /dev/null\n+++ b/crates/kepik-core/src/quality/new.rs\n@@ -0,0 +1,2 @@\n+pub fn new() {}\n";
    const DEPENDENCY_DIFF: &str = "diff --git a/Cargo.toml b/Cargo.toml\n--- a/Cargo.toml\n+++ b/Cargo.toml\n@@ -1,1 +1,1 @@\n-old = \"1\"\n+new = \"2\"\n";

    #[test]
    fn poem_is_t0() {
        let decision = classify("Write a poem about release and credentials");
        assert_eq!(decision.tier, Tier::T0);
        assert!(decision.reasons.contains(&"no_mutation_intent"));
        assert_eq!(decision.process_level.tier(), Tier::T0);
    }

    #[test]
    fn credential_question_is_t0() {
        assert_eq!(classify("What is a credential?").tier, Tier::T0);
        assert_eq!(classify("Explain the journal format").tier, Tier::T0);
    }

    #[test]
    fn question_with_plural_credential_is_t0() {
        assert_eq!(
            classify("What are the credentials for the API?").tier,
            Tier::T0
        );
    }

    #[test]
    fn question_with_substring_verb_is_t0() {
        assert_eq!(classify("What is the prefix of the API?").tier, Tier::T0);
        assert_eq!(classify("How does the flower bloom?").tier, Tier::T0);
        assert_eq!(classify("Why do they praise it?").tier, Tier::T0);
    }

    #[test]
    fn imperative_fix_is_t2() {
        assert_eq!(classify("Fix the failing test").tier, Tier::T2);
    }

    #[test]
    fn ambiguous_mutation_intent_is_t2() {
        let decision = classify("Fix it");
        assert_eq!(decision.tier, Tier::T2);
        assert!(decision.provisional);
        assert!(decision.reasons.contains(&"mutation_intent_ambiguous"));
    }

    #[test]
    fn migration_is_t4() {
        let decision = classify("Migrate the state store to native storage");
        assert_eq!(decision.tier, Tier::T4);
        assert!(decision.reasons.contains(&"irreversible_intent"));
        assert!(!decision.forced);
    }

    #[test]
    fn release_request_is_t4() {
        assert_eq!(
            classify("Release the crate and publish the package").tier,
            Tier::T4
        );
    }

    #[test]
    fn unlisted_destructive_command_is_not_claimed_as_t4() {
        let decision = classify("Remove all build artifacts");
        assert_ne!(decision.tier, Tier::T4);
        assert_eq!(decision.tier, Tier::T2);
        let rm = ["rm".to_owned(), "-rf".to_owned(), "target".to_owned()];
        assert!(!irreversible_effect("exec", &rm, &[]));
        let migrate = [
            "cargo".to_owned(),
            "run".to_owned(),
            "--".to_owned(),
            "migrate".to_owned(),
        ];
        assert!(irreversible_effect("exec", &migrate, &[]));
    }

    #[test]
    fn risk_path_escalates_to_t3() {
        let decision = classify_diff(RISK_DIFF);
        assert_eq!(decision.tier, Tier::T3);
        assert!(decision.reasons.contains(&"risk_path"));
        assert!(!decision.provisional);
    }

    #[test]
    fn new_module_path_escalates_to_t3() {
        let decision = classify_diff(NEW_MODULE_DIFF);
        assert_eq!(decision.tier, Tier::T3);
        assert!(decision.reasons.contains(&"new_module_path"));
    }

    #[test]
    fn dependency_change_escalates_to_t3() {
        assert!(classify_diff(DEPENDENCY_DIFF)
            .reasons
            .contains(&"dependency_change"));
    }

    #[test]
    fn docs_only_is_t1() {
        let decision = classify_diff(DOC_DIFF);
        assert_eq!(decision.tier, Tier::T1);
        assert!(decision.reasons.contains(&"small_diff"));
    }

    #[test]
    fn large_or_wide_diff_is_t2() {
        let wide = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,3 +1,3 @@\n-a\n+b\n";
        let mut diff = String::new();
        for name in ["a", "b", "c"] {
            diff.push_str(&wide.replace("a.rs", &format!("{name}.rs")));
        }
        let decision = classify_diff(&diff);
        assert_eq!(decision.tier, Tier::T2);
    }

    #[test]
    fn test_weakening_is_t3() {
        let diff = "diff --git a/src/thing_test.rs b/src/thing_test.rs\n--- a/src/thing_test.rs\n+++ b/src/thing_test.rs\n@@ -1,2 +1,2 @@\n-    assert_eq!(add(1, 1), 2);\n+    assert!(true);\n";
        let decision = classify_diff(diff);
        assert_eq!(decision.tier, Tier::T3);
        assert!(decision.reasons.contains(&"test_weakening"));
    }

    #[test]
    fn test_deletion_is_t3() {
        let diff = "diff --git a/src/tests/old.rs b/src/tests/old.rs\n--- a/src/tests/old.rs\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-fn old() {}\n";
        let decision = classify_diff(diff);
        assert_eq!(decision.tier, Tier::T3);
        assert!(decision.reasons.contains(&"test_deletion"));
    }

    #[test]
    fn quick_ceiling_never_lowers() {
        assert_eq!(
            classify_with_mode("Fix it", QualityMode::Quick).tier,
            Tier::T2
        );
        assert_eq!(
            classify_with_mode("Migrate the state store", QualityMode::Quick).tier,
            Tier::T4
        );
    }

    #[test]
    fn thorough_floors_t3() {
        let decision = classify_with_mode("Fix it", QualityMode::Thorough);
        assert_eq!(decision.tier, Tier::T3);
        assert!(decision.forced);
        assert!(decision.reasons.contains(&"thorough_floor"));
    }

    #[test]
    fn explicit_floor_can_raise_but_not_lower() {
        let decision = classify_task(ClassifierInputs {
            intent: IntentFacts::default(),
            workspace: WorkspaceFacts::default(),
            posture: PostureFacts {
                mode: QualityMode::Auto,
                can_mutate: false,
                forced_floor: Some(Tier::T3),
            },
            diff: None,
        });
        assert_eq!(decision.tier, Tier::T3);
        assert!(decision.forced);
        let irreversible = classify_task(ClassifierInputs {
            intent: intent_from_prompt("Migrate the state store"),
            workspace: WorkspaceFacts::default(),
            posture: PostureFacts {
                mode: QualityMode::Auto,
                can_mutate: true,
                forced_floor: Some(Tier::T1),
            },
            diff: None,
        });
        assert_eq!(irreversible.tier, Tier::T4);
    }

    #[test]
    fn off_mode_is_t0_and_provisional() {
        let decision = classify_with_mode("Fix it", QualityMode::Off);
        assert_eq!(decision.tier, Tier::T0);
        assert!(decision.provisional);
    }

    #[test]
    fn inputs_hash_is_stable_and_fact_sensitive() {
        let first = classify("Fix it");
        let second = classify("Fix it");
        assert_eq!(first.inputs_hash, second.inputs_hash);
        let other = classify("Add a test");
        assert_ne!(first.inputs_hash, other.inputs_hash);
    }
}
