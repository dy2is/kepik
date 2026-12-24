//! Composed, versioned system prompt.
//!
//! The prompt is one compile-time constant: [`concat!`] over [`include_str!`]
//! modules in a fixed order. Prompt caching depends on a stable prefix, so the
//! order is a contract, and every rule lives in exactly one module.
//!
//! Any rule change bumps [`PROMPT_VERSION`] and the canary digests in this
//! module's tests.

/// The composed prompt's version. Version 1 names the two monolithic prompts
/// this layer replaces; any rule change bumps this number and the digests in
/// the tests, so a transcript can be tied to the rules that produced it.
pub const PROMPT_VERSION: u32 = 2;

/// Which composition a call site needs. All variants share the same modules
/// except for the one that names their access limits or question policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PromptMode {
    /// An engine with a workspace and its advertised tools.
    Project,
    /// A conversation with no folder, workspace tools or local file access.
    Folderless,
    /// A child turn: same authority as the parent, but no user to ask.
    Subagent,
}

macro_rules! compose_prompt {
    ($($module:literal),* $(,)?) => {
        concat!($(include_str!($module)),*)
    };
}

/// The project prompt: the default for an engine with workspace access.
pub const PROJECT: &str = compose_prompt!(
    "prompt/identity.md",
    "prompt/effects.md",
    "prompt/trust.md",
    "prompt/task.md",
    "prompt/style.md",
    "prompt/anti_sycophancy.md",
    "prompt/clarification.md",
    "prompt/planning.md",
);

/// The folderless prompt: the shared modules with no-folder limits.
pub const FOLDERLESS: &str = compose_prompt!(
    "prompt/identity.md",
    "prompt/effects_folderless.md",
    "prompt/trust.md",
    "prompt/task.md",
    "prompt/style.md",
    "prompt/anti_sycophancy.md",
    "prompt/clarification.md",
    "prompt/planning.md",
);

/// The subagent prompt: the shared modules with a never-ask policy.
pub const SUBAGENT: &str = compose_prompt!(
    "prompt/identity.md",
    "prompt/effects.md",
    "prompt/trust.md",
    "prompt/task.md",
    "prompt/style.md",
    "prompt/anti_sycophancy.md",
    "prompt/clarification_subagent.md",
    "prompt/planning.md",
);

/// Return the composed prompt for `mode`.
pub const fn compose(mode: PromptMode) -> &'static str {
    match mode {
        PromptMode::Project => PROJECT,
        PromptMode::Folderless => FOLDERLESS,
        PromptMode::Subagent => SUBAGENT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    const PROJECT_MODULES: [&str; 8] = [
        include_str!("prompt/identity.md"),
        include_str!("prompt/effects.md"),
        include_str!("prompt/trust.md"),
        include_str!("prompt/task.md"),
        include_str!("prompt/style.md"),
        include_str!("prompt/anti_sycophancy.md"),
        include_str!("prompt/clarification.md"),
        include_str!("prompt/planning.md"),
    ];

    const FOLDERLESS_MODULES: [&str; 8] = [
        include_str!("prompt/identity.md"),
        include_str!("prompt/effects_folderless.md"),
        include_str!("prompt/trust.md"),
        include_str!("prompt/task.md"),
        include_str!("prompt/style.md"),
        include_str!("prompt/anti_sycophancy.md"),
        include_str!("prompt/clarification.md"),
        include_str!("prompt/planning.md"),
    ];

    const SUBAGENT_MODULES: [&str; 8] = [
        include_str!("prompt/identity.md"),
        include_str!("prompt/effects.md"),
        include_str!("prompt/trust.md"),
        include_str!("prompt/task.md"),
        include_str!("prompt/style.md"),
        include_str!("prompt/anti_sycophancy.md"),
        include_str!("prompt/clarification_subagent.md"),
        include_str!("prompt/planning.md"),
    ];

    fn sha256_hex(text: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        format!("{:x}", hasher.finalize())
    }

    fn assert_modules_in_order(prompt: &str, modules: &[&str]) {
        let mut cursor = 0;
        for module in modules {
            assert_eq!(
                prompt.matches(module).count(),
                1,
                "module must appear exactly once: {module}"
            );
            let at = prompt.find(module).expect("module is present");
            assert!(at >= cursor, "module is out of order: {module}");
            cursor = at + module.len();
        }
        assert_eq!(
            cursor,
            prompt.len(),
            "composition contains text outside the named modules"
        );
    }

    #[test]
    fn prompt_version_is_stable_and_rule_changes_bump_it() {
        // Changing a rule changes a digest. Bump PROMPT_VERSION and update
        // these three digests in the same commit; never edit a digest alone.
        assert_eq!(PROMPT_VERSION, 2);
        assert_eq!(
            sha256_hex(PROJECT),
            "6e594ed918f5109865e867e123ce8ffe98517e1ede03e6f22500ad0499a3632a"
        );
        assert_eq!(
            sha256_hex(FOLDERLESS),
            "f8c473f39f5881183b1346754b2d1a056dbd7d34af7b21606554d656b9d07fc0"
        );
        assert_eq!(
            sha256_hex(SUBAGENT),
            "00d2cabe79047dad9422ed860059c0d5331ef3bf6880acfc03a1a63c4e725ce1"
        );
    }

    #[test]
    fn every_module_appears_exactly_once_in_order() {
        assert_modules_in_order(PROJECT, &PROJECT_MODULES);
        assert_modules_in_order(FOLDERLESS, &FOLDERLESS_MODULES);
        assert_modules_in_order(SUBAGENT, &SUBAGENT_MODULES);
        assert_eq!(compose(PromptMode::Project), PROJECT);
        assert_eq!(compose(PromptMode::Folderless), FOLDERLESS);
        assert_eq!(compose(PromptMode::Subagent), SUBAGENT);
    }

    #[test]
    fn anti_sycophancy_is_a_procedure_not_a_prohibition() {
        assert!(PROJECT.contains("restate it as a question"));
        assert!(PROJECT.contains("then state the verdict"));
        assert!(PROJECT.contains("\"that is wrong because X\""));
        assert!(PROJECT.contains("Reverse only on new evidence"));
        assert!(PROJECT.contains("re-check once"));
        assert!(PROJECT.contains("no praise"));
        assert!(PROJECT.contains("no apology loop"));

        let lower = PROJECT.to_lowercase();
        assert!(!lower.contains("don't be sycophantic"));
        assert!(!lower.contains("do not be sycophantic"));
        assert!(!lower.contains("never be sycophantic"));
    }

    #[test]
    fn clarification_names_default_unattended_and_no_invention() {
        assert!(PROJECT.contains("Investigate the repository and external facts first"));
        assert!(PROJECT.contains("Ask once, with a recommended default"));
        assert!(PROJECT.contains("the consequence of each option"));
        assert!(PROJECT.contains("Unattended run: never ask"));
        assert!(PROJECT.contains("record the assumption"));
        assert!(PROJECT.contains("Never invent an API, path, schema or acceptance criterion"));
    }

    #[test]
    fn planning_names_update_plan_and_done_when() {
        assert!(PROJECT.contains("update_plan"));
        assert!(PROJECT.contains("done_when"));
        assert!(PROJECT.contains("before the first mutation"));
        assert!(PROJECT.contains("single-step read-only task needs no plan"));
    }

    #[test]
    fn style_rejects_negative_parallelism_and_empty_summaries() {
        assert!(PROJECT.contains("Say Y; no negative parallelism"));
        assert!(PROJECT.contains("\"it's not just X, it's Y\""));
        assert!(PROJECT.contains("No closing offer of help"));
        assert!(PROJECT.contains("No summary that repeats the answer"));
        assert!(PROJECT.contains("A hedge names what is missing"));
    }

    #[test]
    fn subagent_prompt_never_asks() {
        assert!(SUBAGENT.contains("Never ask the user"));
        assert!(SUBAGENT.contains("record the assumption"));
        assert!(!SUBAGENT.contains("Ask once"));
        assert!(!SUBAGENT.contains("Ask only when a user decision changes the outcome"));
        assert!(!SUBAGENT.contains("Unattended run: never ask"));
        assert!(
            SUBAGENT.contains(PROJECT_MODULES[3]),
            "task module is shared"
        );
    }

    #[test]
    fn folderless_prompt_never_claims_file_access() {
        assert!(FOLDERLESS.contains("no folder"));
        assert!(FOLDERLESS.contains("folder icon"));
        assert!(FOLDERLESS.contains("Never claim to have opened, read or changed a file"));
        assert!(!FOLDERLESS.contains("Work inside the workspace root"));
        assert!(!FOLDERLESS.contains("Kepik journals each effect"));
        assert!(!FOLDERLESS.contains("outside-root access"));
    }

    #[test]
    fn static_core_stays_under_the_token_budget() {
        let chars = PROJECT.chars().count();
        let estimate = chars / 4;
        assert!(
            estimate <= 900,
            "project prompt is {estimate} estimated tokens ({chars} chars)"
        );
    }
}
