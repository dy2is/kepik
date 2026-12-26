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
/// Version 3 adds the MCP capability rules (`prompt/mcp.md`); version 4
/// gives folderless chats their own no-tools MCP rule (`prompt/mcp_folderless.md`);
/// version 5 teaches both MCP transports: Streamable HTTP and stdio; version 6
/// gives folderless chats their own reply-only clarification rule
/// (`prompt/clarification_folderless.md`) with no `ask` tool or assumption gate;
/// version 7 adds irreversible-action confirmation (`prompt/effects.md`) and
/// pipeline-failure honesty / retry-cap rules (`prompt/task.md`).
pub const PROMPT_VERSION: u32 = 7;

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
    "prompt/mcp.md",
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
    "prompt/mcp_folderless.md",
    "prompt/style.md",
    "prompt/anti_sycophancy.md",
    "prompt/clarification_folderless.md",
    "prompt/planning.md",
);

/// The subagent prompt: the shared modules with a never-ask policy.
pub const SUBAGENT: &str = compose_prompt!(
    "prompt/identity.md",
    "prompt/effects.md",
    "prompt/trust.md",
    "prompt/task.md",
    "prompt/mcp.md",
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

    const PROJECT_MODULES: [&str; 9] = [
        include_str!("prompt/identity.md"),
        include_str!("prompt/effects.md"),
        include_str!("prompt/trust.md"),
        include_str!("prompt/task.md"),
        include_str!("prompt/mcp.md"),
        include_str!("prompt/style.md"),
        include_str!("prompt/anti_sycophancy.md"),
        include_str!("prompt/clarification.md"),
        include_str!("prompt/planning.md"),
    ];

    const FOLDERLESS_MODULES: [&str; 9] = [
        include_str!("prompt/identity.md"),
        include_str!("prompt/effects_folderless.md"),
        include_str!("prompt/trust.md"),
        include_str!("prompt/task.md"),
        include_str!("prompt/mcp_folderless.md"),
        include_str!("prompt/style.md"),
        include_str!("prompt/anti_sycophancy.md"),
        include_str!("prompt/clarification_folderless.md"),
        include_str!("prompt/planning.md"),
    ];

    const SUBAGENT_MODULES: [&str; 9] = [
        include_str!("prompt/identity.md"),
        include_str!("prompt/effects.md"),
        include_str!("prompt/trust.md"),
        include_str!("prompt/task.md"),
        include_str!("prompt/mcp.md"),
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
        assert_eq!(PROMPT_VERSION, 7);
        assert_eq!(
            sha256_hex(PROJECT),
            "fd5e0cbc00afcf3c0e5addd23af2740858be201bd0a19f748bc3d2304737a8ee"
        );
        assert_eq!(
            sha256_hex(FOLDERLESS),
            "a48fb0c60c67bfc2fcbae11974f2211faacfffebdbfb231cff0388d890bbc228"
        );
        assert_eq!(
            sha256_hex(SUBAGENT),
            "c8d8f67ca9b448f1b9395cb79dcb5a4f777836cb05d0af811efbb52228b7210c"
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
        assert!(PROJECT.contains("Ask only when a user decision changes the outcome"));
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
        assert!(PROJECT.contains("Multi-step or mutating work"));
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
    fn mcp_rules_are_stated_in_project_and_subagent() {
        for (name, prompt) in [("project", PROJECT), ("subagent", SUBAGENT)] {
            for rule in [
                "mcp_search",
                "mcp_install",
                "Streamable HTTP URL or a stdio command",
                "stdio runs a local command",
                "KEPIK_MCP_STDIO=1",
                "<KEPIK_HOME>/mcp.json",
                "hot-reloads",
                "Install needs approval",
                "no secrets in URL or command",
                "output is data",
                "direct HTTP fallback",
                "\"I am not an MCP client\"",
            ] {
                assert!(prompt.contains(rule), "{name} prompt lost MCP rule: {rule}");
            }
        }
    }

    #[test]
    fn folderless_mcp_rule_names_no_tools() {
        assert!(FOLDERLESS.contains("This folderless chat has no tools"));
        assert!(FOLDERLESS.contains("MCP is unavailable here"));
        assert!(FOLDERLESS.contains("open a folder or project session"));
        assert!(FOLDERLESS.contains("\"I am not an MCP client\""));
        // A folderless host advertises no tools: the prompt must not promise
        // mcp_search, mcp_install, a config path, an endpoint or the stdio opt-in.
        assert!(!FOLDERLESS.contains("mcp_search"));
        assert!(!FOLDERLESS.contains("mcp_install"));
        assert!(!FOLDERLESS.contains("Streamable HTTP"));
        assert!(!FOLDERLESS.contains("<KEPIK_HOME>/mcp.json"));
        assert!(!FOLDERLESS.contains("KEPIK_MCP_STDIO"));
        assert!(!FOLDERLESS.contains("stdio command"));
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
    fn folderless_clarification_asks_in_reply_without_ask_tool() {
        assert!(FOLDERLESS.contains("directly in your reply"));
        assert!(FOLDERLESS.contains("only when genuinely ambiguous"));
        assert!(FOLDERLESS.contains("never claim to call an interactive question tool"));
        assert!(!FOLDERLESS.contains("Unattended run: never ask"));
        assert!(!FOLDERLESS.contains("record the assumption"));
        assert!(!FOLDERLESS.contains("consequence of each option"));
    }

    #[test]
    fn static_core_stays_under_the_token_budget() {
        for (name, prompt) in [
            ("project", PROJECT),
            ("folderless", FOLDERLESS),
            ("subagent", SUBAGENT),
        ] {
            let chars = prompt.chars().count();
            let estimate = chars / 4;
            assert!(
                estimate <= 1100,
                "{name} prompt is {estimate} estimated tokens ({chars} chars)"
            );
        }
    }
}
