# Harness-Level Mitigations for AI Slop

## Dimension: Planning, Decomposition, and Execution Discipline

Prepared for the Kepik qualification wave. Research date: 2026-12-01 (all sources accessed 2026-12-01). Citation verification: 2026-12-02; see the Verification section for the checked claims and corrections.

---

## 0. Executive summary

1. Planning failures are the upstream cause of much of what gets called AI slop. The agent commits to an interpretation and a code shape before it has enough information, then compounds that commitment across a large, hard-to-review diff.
2. The strongest harness lever is not a better prompt. It is a state machine: research -> plan -> approve -> decompose -> execute one small task -> verify externally -> commit -> checkpoint -> replan.
3. Make the plan an artifact, not a chat message. It must be self-contained, living, and carry progress, decisions, acceptance criteria, and rollback instructions.
4. Gate irreversible actions, not thought. Read-only plan mode is valuable mainly as an error-containment device and a human checkpoint, not as a model reasoning aid.
5. Decompose to the smallest unit that can be independently verified. Fixed, interpretable pipelines (Agentless) can beat open-ended agency on well-structured tasks.
6. Separate planner from executor and scope contexts per subgoal. Entangled history propagates local errors, inflates token use, and makes recovery expensive.
7. Define "done" as an executable check plus evidence. "Looks done" is the default failure mode when the agent has nothing to run.
8. Verify plans and code with independent verifiers. Self-critique is unreliable and can make plans worse; external, sound checks are the safer primitive.
9. Keep work reversible: small commits, checkpoints, worktrees, explicit rollback. Agent commits are empirically larger than human commits and are a review hazard.
10. Match ceremony to task size. Over-planning is its own slop; the evidence against heavy spec-driven ceremony on small tasks is strong.

---

## 1. Problem model: how planning failures become slop

### 1.1 Working definition

For this dimension, "AI slop" means code that is locally plausible and often compiles, but is globally incoherent with the repository: duplicated abstractions, unnecessary layers, missed constraints, unreviewable diffs, tests that mirror the implementation, and confident completion claims that collapse under independent checks. An empirical study of 1,154 Reddit and Hacker News posts frames the burden in three clusters: "Review Friction (how AI slop burdens reviewers, erodes trust, and prompts countermeasures), Quality Degradation (damage to codebases, knowledge resources, and developer competence), and Forces and Consequences (systemic incentives, mandated adoption, craft erosion, and workforce disruption)" (https://arxiv.org/abs/2603.27249). The same study calls it "a tragedy of the commons, where individual productivity gains externalize costs onto reviewers, maintainers, and the broader community."

### 1.2 The four planning-to-slop loops

| Loop | What happens | Observable symptom | Where the evidence bites |
|---|---|---|---|
| Intent ambiguity | The agent fills unstated requirements with plausible guesses | Wrong scope, missing edge cases, over- or under-building | GitHub: agents are "literal-minded pair programmers" (https://github.blog/ai-and-ml/generative-ai/spec-driven-development-with-ai-get-started-with-a-new-open-source-toolkit/) |
| Monolithic context | One long history mixes requirements, exploration, failed attempts, and implementation | Duplication, contradictions, context rot, token blowup | Anthropic context engineering: context rot (https://www.anthropic.com/research/effective-context-engineering-for-ai-agents) |
| No external oracle | The agent stops when the output "looks done" | Premature termination, false completion claims, weak verification | Anthropic: "looks done" (https://code.claude.com/docs/en/best-practices); MAST (https://arxiv.org/abs/2503.13657) |
| Irreversible large diff | The agent makes many changes before any checkpoint | Review fatigue, reverts, compounded errors | MSR revert study (https://2026.msrconf.org/details/msr-2026-mining-challenge/27/When-AI-Code-Doesn-t-Stick-An-Empirical-Study-on-Reverted-Changes-Introduced-by-AI-C) |

### 1.3 Why prompt-only fixes fail

A prompt is a non-deterministic instruction: the model usually follows it, but there is no guarantee. Anthropic states the distinction directly: instructions are either "Non-deterministic: you write the instruction, and Claude (the model) reads it... there's no *guarantee* that it'll follow your instructions" or "Deterministic: you configure the instruction, and Claude Code (the harness) *has* to execute this" (https://code.claude.com/docs/en/best-practices). Planning discipline therefore has to be split: judgment-bearing steps can be prompted, but phase transitions, edit permissions, completion gates, and rollback must be harness-enforced.

A second reason is that planning itself is hard for current models. PlanBench found that "on many critical capabilities—including plan generation—LLM performance falls quite short, even with the SOTA models" (https://arxiv.org/abs/2206.10498). A harness that assumes the model's plan is sound will reliably launder planning errors into code.

---

## 2. Mitigation catalogue

Each mitigation below follows the same template: the failure it targets and its mechanism; implementation shape; evidence with a verbatim quote; limitations and counterevidence; cost, introduced failure modes, and how to test it; and whether it is model-agnostic.

---

### M1. Read-only research/plan gate ("plan mode")

**Targets.** Premature coding: the agent edits files before it has read the relevant code, understood constraints, or resolved ambiguity. It also targets the wrong-boundary error, where the expensive mistake is choosing the wrong abstraction or file boundary before any line is written.

**Mechanism.** A tool-level policy restricts the agent to read/search operations and allows writes only to a plan file. This forces an information-gathering phase and creates a cheap correction point before irreversible edits. The value is containment plus a human checkpoint, not a claim that the model reasons better when a mode bit is set.

**Implementation shape.**
- Permission mode with an allowlist. Gemini CLI documents a concrete policy: read tools such as `read_file`, `list_directory`, `glob`, `grep_search`, and `ask_user` are allowed, and "`write_file` and `replace` only allowed for `.md` files in the `~/.gemini/tmp/<project>/<session-id>/plans/` directory" (https://geminicli.com/docs/cli/plan-mode/).
- Explicit transition tools: `enter_plan_mode`, `exit_plan_mode(plan)`, and `ask_user(question, options)`. Approval of the plan is the only way to leave the read-only state.
- Plan artifact stored outside the project or in a dedicated ignored directory, so planning cannot accidentally mutate source.
- UI affordance: a visible mode indicator, a plan diff/review screen, and a hard block on edits until approval. Gemini CLI says it "will stop and wait for your confirmation before drafting the formal plan" (https://geminicli.com/docs/cli/plan-mode/).
- Prompt pattern: "Research first. Do not edit. Produce a plan with goal, non-goals, files to touch, files not to touch, dependencies, risks, test plan, rollback, and open questions. Stop and ask if any requirement is ambiguous."
- Auto-suggest the gate when the task looks complex, but let the user override for trivial changes.

**Evidence.**
- Anthropic's Claude Code course: "If you take one thing away from this course, let it be this workflow: Explore, Plan, Code, and Commit. Without it, most people jump straight to asking Claude to write code — which means more course-correcting later on." And: "This is the best place to course-correct because it's before any code is written." (https://academy.claude.com/courses/claude-code-101/the-explore-plan-code-commit-workflow)
- Google's Gemini CLI: "Plan mode is a read-only mode that restricts Gemini CLI to a subset of its tools. When active, the agent can navigate your codebase, search for patterns, and read documentation, but it cannot modify any files except for its own internal plans." (https://developers.googleblog.com/plan-mode-now-available-in-gemini-cli/)
- Anthropic's current best-practices page recommends the same shape when intent is not yet clear: interview the model, write a plan (or `SPEC.md`) to a file, then start a fresh session to execute it (https://code.claude.com/docs/en/best-practices).

**Limitations and counterevidence.**
- The creators of Claude Code's plan mode are reported to be questioning the dedicated mode. MindStudio summarizes: "TK posted in late September that the team is considering killing the dedicated mode entirely and replacing it with effort-level controls (using shift+tab), stating plainly that he doesn't think the models need it anymore." The strongest defense is not model performance but human review: "plan mode was never really about making the agent perform better. It was about giving the human a checkpoint. Changing a written plan costs you a few minutes. Reviewing and undoing changes spread across dozens of files costs you a lot more." (https://www.mindstudio.ai/blog/claude-plan-mode-still-necessary)
- A plan gate can become ceremony. For a one-line change, it adds latency and can train the user to rubber-stamp. Anthropic itself notes manual approval fatigue: "after the tenth prompt you start approving without reading" (https://code.claude.com/docs/en/best-practices).
- The agent can produce a confident but wrong plan; execution then follows the wrong plan with more confidence. The gate must be paired with plan verification (M9), not treated as a substitute.
- The product documentation is vendor evidence, not an independent controlled study; the effect size of the gate on code quality is unmeasured.

**Cost, introduced failure modes, and tests.**
- Cost: one extra model turn, plan tokens, and UI latency. Low compared with a wrong large diff.
- Introduced failure modes: plan theater (long plan, no behavioral effect), stale plans, and user approval fatigue.
- Tests: (a) assert the edit/write tool returns an error while the gate is active; (b) A/B gate on/off on a suite with hidden constraints and measure wrong-boundary edits, rework, and time-to-merge; (c) measure plan acceptance rate and the fraction of plans a reviewer can falsify against the repo; (d) verify that trivial tasks are routed around the gate and do not regress.
- Model-agnostic: the tool restriction is fully harness-enforced and model-agnostic. Plan quality is model-specific.

---

### M2. Externalized plan artifact (SPEC.md / ExecPlan) with living state

**Targets.** Intent and decisions living only in a chat history; context loss across turns or sessions; an agent that cannot resume; plans that are never checked against reality.

**Mechanism.** A persistent, self-contained artifact outside the context window acts as stable memory and as a contract. Writing it forces specificity; reading it at session start restores intent; updating it at every stopping point turns execution into an auditable state machine.

**Implementation shape.**
- Required plan sections, enforced by a lint command: goal and user-visible outcome; non-goals; context and orientation; files to touch and not touch; ordered milestones; per-milestone acceptance checks; risks; rollback; open questions; progress; decision log; surprises; outcomes.
- OpenAI's ExecPlan template is the most complete public example. It requires `Progress`, `Surprises & Discoveries`, `Decision Log`, and `Outcomes & Retrospective` sections, and says "Every ExecPlan must be fully self-contained" and "Every ExecPlan is a living document" (https://developers.openai.com/cookbook/articles/codex_exec_plans).
- A plan linter can reject vague acceptance language ("make it work") and require commands, expected outputs, and file paths. It can also require that every touched file exists or is explicitly marked "new".
- Store the plan at a stable path (for example `.kepik/plans/<task-id>.md`), link commits and tests to task IDs, and read the plan automatically at the start of an execution session.
- The cross-vendor `AGENTS.md` convention is the lightweight version of this: it "complements" the README by containing "build steps, tests, and conventions"; the sample file on the site instructs the agent to "Fix any test or type errors until the whole suite is green." (https://agents.md/)

**Evidence.**
- OpenAI reports that the `PLANS.md` included in its cookbook is "very similar to one that has enabled Codex to work for more than seven hours from a single prompt" (https://developers.openai.com/cookbook/articles/codex_exec_plans).
- The same template says: "Every ExecPlan must produce a demonstrably working behavior, not merely code changes to 'meet a definition'." And: "Acceptance should be phrased as behavior a human can verify ... rather than internal attributes ('added a HealthCheck struct')." (https://developers.openai.com/cookbook/articles/codex_exec_plans)
- Anthropic's current guidance: once a `SPEC.md` exists, "start a fresh session to build from it, so the build begins with a clean context and a written definition of done" (https://code.claude.com/docs/en/best-practices).

**Limitations and counterevidence.**
- Plans can be ignored. Martin Fowler observed spec-kit research notes being misread: "the agent ignored the notes that these were descriptions of existing classes, it just took them as a new specification and generated them all over again, creating duplicates" (https://martinfowler.com/articles/exploring-gen-ai/sdd-3-tools.html).
- Plans can be stale. A living document only helps if the harness enforces updates at stopping points; otherwise it becomes a false source of truth.
- Reviewing markdown can be more tiring than reviewing code: "I'd rather review code than all these markdown files" (https://martinfowler.com/articles/exploring-gen-ai/sdd-3-tools.html).

**Cost, introduced failure modes, and tests.**
- Cost: plan tokens, maintenance, and review time.
- Introduced failure modes: documentation sprawl, plan rot, duplicated spec/plan/task documents, and plan-as-theater.
- Tests: (a) resume-from-plan-only: a fresh session given only the plan file must complete the task; (b) plan-lint unit tests; (c) compare the plan's declared files/acceptance against the actual diff; (d) staleness detector: flag a plan whose progress section disagrees with git/test state.
- Model-agnostic: mostly yes; the ability to follow a long plan is model-specific.

---

### M3. Spec-first decomposition into small, independently verifiable tasks

**Targets.** The monolithic "build authentication" or "fix the bug" request that forces the model to guess scope; huge diffs; tasks that cannot be verified until the end.

**Mechanism.** Separate the stable "what/why" (spec) from the flexible "how" (plan), then break the work into small tasks that each produce an observable, testable result. Small units reduce per-step complexity and create verification points. A spec that is reviewed before coding catches missing intent early.

**Implementation shape.**
- Four gated phases: specify -> plan -> tasks -> implement. "Each phase has a specific job, and you don't move to the next one until the current task is fully validated" (GitHub).
- Task template: ID, goal, files, dependencies, acceptance command, expected output, rollback, and estimated size. GitHub's example is deliberately concrete: "Instead of 'build authentication,' you get concrete tasks like 'create a user registration endpoint that validates email format.'" (https://github.blog/ai-and-ml/generative-ai/spec-driven-development-with-ai-get-started-with-a-new-open-source-toolkit/)
- Task size budget enforced by the harness: for example, no task may touch more than N files or exceed M changed lines without an explicit exception. The plan's task graph must be acyclic.
- Phase gates can be checklists, but the harness should also require machine-checkable evidence (tests, build, lint) before advancing.
- Google's "Spec-Driven Test Generation" adds a useful contract shape: "instruct an agent to first reason about – and explicitly document – code pre-conditions, post-conditions, and undefined behaviors" (https://research.google/pubs/grounding-ai-agents-in-contracts-an-empirical-evaluation-of-spec-driven-test-generation/).

**Evidence.**
- GitHub: "It generates small, reviewable chunks that each solve a specific piece of the puzzle. Each task should be something you can implement and test in isolation; this is crucial because it gives the coding agent a way to validate its work and stay on track" (https://github.blog/ai-and-ml/generative-ai/spec-driven-development-with-ai-get-started-with-a-new-open-source-toolkit/).
- Self-planning code generation: "self-planning code generation achieves a relative improvement of up to 25.4% in Pass@1 compared to direct code generation, and up to 11.9% compared to Chain-of-Thought code generation" (https://arxiv.org/abs/2303.06689).
- Plan-and-Solve: zero-shot CoT "still suffers from three pitfalls: calculation errors, missing-step errors, and semantic misunderstanding errors"; PS prompting addresses missing-step errors by "devising a plan to divide the entire task into smaller subtasks, and then carrying out the subtasks according to the plan" (https://arxiv.org/abs/2305.04091).
- Google's spec-driven test agent delivered "a 9.8 percentage points (p = 0.0352) improvement in bug detection rate and a 2.5 percentage point (p = 0.0034) improvement in branch coverage" on production bugs (https://research.google/pubs/grounding-ai-agents-in-contracts-an-empirical-evaluation-of-spec-driven-test-generation/).
- CodePlan, on repository-level tasks: "CodePlan is able to get 5/6 repositories to pass the validity checks ... whereas the baselines (without planning but with the same type of contextual information as CodePlan) cannot get any of the repositories to pass them" (https://arxiv.org/abs/2309.12499).

**Limitations and counterevidence.**
- Overkill for small tasks. Fowler: "When I asked Kiro to fix a small bug... it quickly became clear that the workflow was like using a sledgehammer to crack a nut. The requirements document turned this small bug into 4 'user stories' with a total of 16 acceptance criteria" (https://martinfowler.com/articles/exploring-gen-ai/sdd-3-tools.html).
- Spec sprawl. Thoughtworks: "some generate lengthy spec files that are hard to review, and when they produce PRDs or user stories, it's sometimes unclear who their intended user is. We may be relearning a bitter lesson — that handcrafting detailed rules for AI ultimately doesn't scale." (https://www.thoughtworks.com/radar/techniques/spec-driven-development)
- Specs can be ignored or misapplied by the agent, as Fowler's duplicate-class example shows.
- Very fine decomposition creates coordination overhead and integration defects; the optimum is task- and model-dependent.
- The self-planning and Plan-and-Solve results come from 2023-era models. Newer models may need less explicit planning, and the effect sizes may not transfer; the mechanism (decomposition plus a written plan) is more durable than the specific numbers.

**Cost, introduced failure modes, and tests.**
- Cost: upfront specification and review time; more artifacts to maintain.
- Introduced failure modes: spec theater, over-decomposition, task-graph fragmentation, and spec/implementation drift.
- Tests: (a) stratify tasks by size and ambiguity; compare direct coding vs spec-first on success, review time, and rework; (b) inject hidden requirements and measure whether the spec phase surfaces them; (c) vary granularity (1, 3, 10, 30 tasks) and find the cost/success knee; (d) audit task acceptance checks for whether they can actually fail.
- Model-agnostic: yes, but the optimal granularity is model-specific.

---

### M4. Separate planner and executor with scoped contexts

**Targets.** Entangled context: one monolithic history spanning many subtasks; local errors that propagate across independent decisions; step-wise planning that is reactive and short-sighted; one-shot planning that is brittle when execution deviates.

**Mechanism.** A planner produces a structured high-level plan (often a DAG of subgoals). An executor works on one subgoal with only the context relevant to it. A supervisor validates dependencies and triggers local replanning. Context isolation lowers cognitive load, reduces token use, and prevents a local mistake from poisoning unrelated work.

**Implementation shape.**
- Plan schema: subgoals with IDs, dependencies, inputs, outputs, acceptance checks, and owner. Reject cycles and missing dependencies.
- Executor contract: receive the subgoal, the relevant file slices, the constraints, and the acceptance check; do not receive the entire history. Return a structured handoff: what changed, what was verified, what remains, and any new risks.
- Supervisor: on failure or new information, replan only the active subgoal and its dependents rather than regenerating the whole plan.
- Subagent isolation: broad codebase search and independent review get fresh contexts; their outputs are distilled summaries, not raw transcripts.
- Context budget per subgoal, enforced by the harness, with progressive disclosure (file paths and symbols first, full files only when needed).

**Evidence.**
- Task-Decoupled Planning: "Existing methods typically fall into two paradigms: step-wise planning, which is reactive but often short-sighted; and one-shot planning, which generates a complete plan upfront yet is brittle to execution errors." The paper's fix: "TDP decomposes tasks into a directed acyclic graph (DAG) of sub-goals via a Supervisor. Using a Planner and Executor with scoped contexts, TDP confines reasoning and replanning to the active sub-task." It reports "reducing token consumption by up to 82%" (https://arxiv.org/abs/2601.07577).
- Plan-and-Act: "Plan-and-Act consists of a Planner model which generates structured, high-level plans to achieve user goals, and an Executor model that translates these plans into environment-specific actions." It reaches "a state-of-the-art 57.58% success rate on the WebArena-Lite benchmark" (https://arxiv.org/abs/2503.09572).
- Anthropic's context engineering recommends sub-agent architectures: "The main agent coordinates with a high-level plan while subagents perform deep technical work or use tools to find relevant information" (https://www.anthropic.com/research/effective-context-engineering-for-ai-agents).

**Limitations and counterevidence.**
- Plan-and-Act trains its Planner with synthetic data; the result does not imply that a prompt-only planner in a different harness will get the same gain.
- TDP is evaluated on TravelPlanner, ScienceWorld, and HotpotQA, not software repositories. Code-specific integration costs may differ.
- Coordination has its own failure modes: planner hallucinates dependencies, executor lacks global context, integration mismatch, and duplicated work.
- Agentless is a useful counterpoint: a fixed three-phase pipeline with no LLM-chosen future actions beat more complex agents on SWE-bench Lite. "surprisingly the simplistic Agentless is able to achieve both the highest performance (32.00%, 96 correct fixes) and low cost ($0.70) compared with all existing open-source software agents!" (https://arxiv.org/abs/2407.01489). More decomposition is not always better; structure matters more than agentic autonomy.

**Cost, introduced failure modes, and tests.**
- Cost: orchestration code, extra model calls, latency, and integration review.
- Introduced failure modes: planner/executor drift, context starvation (executor lacks a critical constraint), integration defects, and duplicated subgoals.
- Tests: (a) compare monolithic vs planner/executor on multi-file tasks; measure success, integration defects, token use, and wall-clock; (b) inject a mid-task requirement change and test local replanning; (c) assert that executor prompts contain only the scoped context; (d) test DAG validation and cycle rejection.
- Model-agnostic: the architecture is; planner quality and the best planner/executor split are model-specific.

---

### M5. Executable definition of done plus independent verification gate

**Targets.** "Looks done": the agent stops at the first plausible output; premature termination; incomplete or superficial verification; confident completion claims with no evidence.

**Mechanism.** Convert acceptance criteria into executable checks (tests, typecheck, lint, build, runtime probe, schema validation). The harness blocks the end of the turn until the checks pass, or requires explicit evidence that they were run and what they returned. An independent reviewer checks the work against the spec. This replaces the model's self-assessment with an external oracle.

**Implementation shape.**
- A machine-readable DoD object per task: command, working directory, expected exit code, expected output pattern, timeout, artifact path, and whether failure blocks completion.
- A `Stop`-style gate: when the agent tries to end, run the checks; exit code 2 sends it back to work. Anthropic documents this exact contract: "A `Stop` hook runs your script whenever Claude tries to end its turn, and sends Claude back to work if the script exits with code 2. This one is enforced by Claude Code (the harness), so the turn doesn't end until the typecheck passes or the block limit is reached." (https://code.claude.com/docs/en/best-practices)
- Goal condition: a separate model checks the conversation against the stated goal after every turn; useful for long background runs where the agent otherwise ends with a progress summary.
- Evidence bundle: the command run, its output, the diff hash, and the test result. Anthropic: "ask Claude for evidence: the command it ran and its output, or the screenshot. 'All tests pass' on its own tells you very little." (https://code.claude.com/docs/en/best-practices)
- Independent reviewer with read-only tools; review against the plan/spec, not just general bug hunting.
- Multi-level checks: unit tests, integration tests, and a high-level objective check. MAST reports that adding a high-level task objective verification step to ChatDev yields "a +15.6% improvement in task success on ProgramDev" (https://arxiv.org/abs/2503.13657).

**Evidence.**
- Anthropic: "Claude stops when the work looks done. If it has nothing to run that tells it whether the work actually is done, 'looks done' is all it has to go on." (https://code.claude.com/docs/en/best-practices)
- Anthropic's course: "Define success criteria. For Claude to be confident in its results, it needs to be clear on what 'correct' looks like. Make this explicit when writing your plan." And: "Include a test suite... make sure the tests are a reliable source of truth to avoid false positives." (https://academy.claude.com/courses/claude-code-101/the-explore-plan-code-commit-workflow)
- MAST: "FC3 failures are related to the quality control of the final output, including premature termination (FM-3.1, 6.20%), no or incomplete verification (FM-3.2, 8.20%), or incorrect verification (FM-3.3, 9.10%)." (https://arxiv.org/abs/2503.13657)
- OpenAI ExecPlan: "Validation is not optional." And: "Every ExecPlan must produce a demonstrably working behavior, not merely code changes to 'meet a definition'." (https://developers.openai.com/cookbook/articles/codex_exec_plans)

**Limitations and counterevidence.**
- Tests can be wrong, weak, or mirror the implementation. MAST: "many existing verifiers perform only superficial checks, despite being prompted to perform thorough verification, such as checking if the code compiles or if there are leftover TODO comments." (https://arxiv.org/abs/2503.13657)
- A reviewer asked to find problems will always find something; fixing every finding creates abstraction layers and tests for impossible cases. Anthropic warns: "a reviewer that's asked to find problems will always find something. If you fix every finding, you end up with extra abstraction layers and tests for cases that can't happen." (https://code.claude.com/docs/en/best-practices)
- `Stop` hooks can loop; Anthropic caps consecutive blocks and allows an override after eight blocks with no tool call.
- For some tasks, no cheap executable oracle exists; the harness must fall back to human review or a rubric, and should say so rather than pretending a test proves correctness.

**Cost, introduced failure modes, and tests.**
- Cost: test infrastructure, runtime, reviewer tokens, and occasional slow gates.
- Introduced failure modes: test theater, brittle tests, Goodharting on coverage or pass rate, false negatives, and reviewer-induced overengineering.
- Tests: (a) mutation testing to check that the suite catches seeded faults; (b) seeded-bug exercises to measure false-done rate; (c) gate-bypass tests (can the agent end the turn without running the check?); (d) reviewer precision/recall against known defects; (e) escaped-defect rate at 7 and 30 days; (f) A/B with and without the external verifier.
- Model-agnostic: yes for the gate; verifier and reviewer quality are model-specific.

---

### M6. Incremental commits, checkpoints, and rollback

**Targets.** Large irreversible diffs; review fatigue; compounding errors; the inability to abandon a bad approach cheaply; the agent painting itself into a corner.

**Mechanism.** Small commits create save points, bisectable history, and reviewable units. Checkpoints restore files and conversation state. Worktrees isolate parallel attempts. Rollback lowers the cost of trying a bold approach and discarding it, which is exactly the behavior needed to avoid defensive, accretive slop.

**Implementation shape.**
- Commit after every verified task; commit message schema includes task ID, intent, verification command, and result. OpenAI's ExecPlan says: "Resolve ambiguities autonomously, and commit frequently." (https://developers.openai.com/cookbook/articles/codex_exec_plans)
- Checkpoint before each turn or edit. Claude Code documents the contract: "A checkpoint is a restore point for the files Claude edits." "Every prompt you send that starts a turn creates a new checkpoint" (https://code.claude.com/docs/en/checkpointing).
- Rewind menu with separate choices: restore code and conversation, restore conversation only, restore code only, summarize from here. (https://code.claude.com/docs/en/checkpointing)
- Worktree per task or per parallel agent; never let two agents edit the same checkout.
- Diff budget: a maximum changed-line or changed-file count per commit; exceeding it requires splitting the task.
- Rollback recipe in the plan: how to revert this task if verification fails halfway. OpenAI: "If a step can fail halfway, include how to retry or adapt. If a migration or destructive operation is necessary, spell out backups or safe fallbacks." (https://developers.openai.com/cookbook/articles/codex_exec_plans)

**Evidence.**
- Agent commits are larger than human commits. The large-scale GitHub study finds "commits assisted by coding agents are larger than commits only authored by human developers" (https://arxiv.org/abs/2601.18341).
- Reverts are real. The MSR study finds "2.66% of agentic pull requests contain at least one reverting commit, with substantial variation across agents, ranging from 0.7% for OpenAI Codex to 7.6% for GitHub Copilot", and the most common causes include "unintended side effects and overengineering (22.33%), functional incorrectness (22.13%), code quality issues (17.71%), and dependency management problems (12.47%)" (https://2026.msrconf.org/details/msr-2026-mining-challenge/27/When-AI-Code-Doesn-t-Stick-An-Empirical-Study-on-Reverted-Changes-Introduced-by-AI-C).
- Anthropic recommends `/rewind` for low-risk experimentation: "it makes it low-risk to try the bolder approach first and rewind if it doesn't work out" (https://code.claude.com/docs/en/best-practices).

**Limitations and counterevidence.**
- Checkpoints are not a full version-control substitute. Claude Code docs: "Checkpoints are designed for quick, session-level recovery. For permanent version history and collaboration, continue using version control, such as Git." (https://code.claude.com/docs/en/checkpointing)
- Coverage gaps: subagent edits may not be captured; symlinked or hard-linked files are skipped; restoring code can discard changes made after the checkpoint by the user or another session.
- Commit-per-task can produce noisy history and meaningless micro-commits if the task granularity is too fine.
- Checkpoints create a false sense of safety if the agent can still make out-of-band changes through shell commands.

**Cost, introduced failure modes, and tests.**
- Cost: git operations, snapshot storage, UI complexity, and occasional cleanup.
- Introduced failure modes: checkpoint false security, commit spam, partial rollback, and merge conflicts.
- Tests: (a) restore-hash test: checkpoint, mutate, restore, compare exact file hashes; (b) simulate a failed task and measure recovery time; (c) diff-size distribution and revert rate; (d) bisectability check: each commit builds and passes its own tests; (e) verify subagent/shell edits are either captured or explicitly reported as uncaptured.
- Model-agnostic: yes.

---

### M7. Context resets, compaction, and fresh-session execution

**Targets.** Context rot; long sessions accumulating failed attempts; the agent re-reading its own bad reasoning; planning and execution contaminating each other; token cost.

**Mechanism.** Start execution in a fresh context seeded only with the distilled plan and necessary files. Compact at thresholds with a preservation schema. Persist state in notes. Use subagents to isolate exploration. The goal is to keep the active context small and high-signal.

**Implementation shape.**
- Two-session pattern: session A interviews, researches, and writes the plan; session B starts from the plan and executes. Anthropic's current guidance recommends this when intent is not yet clear, and MindStudio recommends it for large or ambiguous work.
- `/clear` between unrelated tasks; never carry three unrelated task histories into a fourth. Anthropic: "`/clear` between unrelated tasks. It costs nothing, and it means the next task doesn't keep paying for the previous one's history." (https://code.claude.com/docs/en/best-practices)
- Compaction with a preservation schema: architectural decisions, unresolved bugs, file paths, acceptance criteria, and open questions; discard raw tool output.
- Structured notes: `NOTES.md` or the plan's Progress section. Anthropic: "Like Claude Code creating a to-do list, or your custom agent maintaining a `NOTES.md` file, this simple pattern allows the agent to track progress across complex tasks" (https://www.anthropic.com/research/effective-context-engineering-for-ai-agents).
- Handoff artifact: what was done, what was verified, what failed, what remains, and the exact next command.

**Evidence.**
- Anthropic: "context rot: as the number of tokens in the context window increases, the model's ability to accurately recall information from that context decreases." (https://www.anthropic.com/research/effective-context-engineering-for-ai-agents)
- Anthropic on correction loops: "If you've corrected the same thing twice and it's still wrong, a third correction mostly adds to a conversation that already contains two failed attempts for Claude to keep re-reading. `/clear` plus one new prompt that folds in what you learned works better almost every time." (https://code.claude.com/docs/en/best-practices)
- Chroma's controlled experiments: "Across all experiments, model performance consistently degrades with increasing input length." (https://www.trychroma.com/research/context-rot)
- Anthropic on resets and notes: "After context resets, the agent reads its own notes and continues multi-hour training sequences or dungeon explorations." (https://www.anthropic.com/research/effective-context-engineering-for-ai-agents)

**Limitations and counterevidence.**
- Resets lose tacit context that was never written down. The handoff artifact becomes a single point of failure.
- Compaction can drop subtle but critical details; over-aggressive compaction is a known risk.
- Chroma's evidence is about retrieval and long-context tasks, not repository editing; the coding-specific threshold may differ.
- A fresh session may repeat expensive exploration. The plan must include enough orientation to avoid re-discovery.

**Cost, introduced failure modes, and tests.**
- Cost: handoff writing, re-exploration tokens, and occasional loss of continuity.
- Introduced failure modes: handoff gaps, duplicated exploration, plan drift, and over-compaction.
- Tests: (a) A/B continuous vs fresh session on multi-hour tasks; measure success, tokens, and repeated exploration; (b) handoff completeness rubric; (c) inject a critical detail and measure whether it survives compaction/reset; (d) compare compaction strategies on recall and precision against a reference summary.
- Model-agnostic: yes; the threshold and summary style are model-specific.

---

### M8. Explicit execution budgets and stopping conditions

**Targets.** Runaway loops; inefficient or unnecessary actions; unpredictable cost; the agent polishing forever or retrying the same failing approach.

**Mechanism.** Give every task a budget (turns, tokens, dollars, wall-clock) and a stopping condition. The harness counts and enforces; the agent can request a bounded extension with a justification. Budgets force prioritization and make "enough" explicit.

**Implementation shape.**
- Budget fields in the plan: max turns, max cost, max wall-clock, max test runs, and the required behavior at exhaustion (stop, summarize, hand off, or ask).
- Soft warning at 70%, hard stop at 100%. Extension request includes progress evidence and a plan for the remaining work.
- Dynamic allocation: start with a baseline; grant extensions only to tasks that show verified progress. The "More with Less" study found this outperforms fixed limits.
- Cost telemetry per task, per subagent, and per tool.
- A stopping condition distinct from the budget: "done when acceptance check X passes", not "done when the budget runs out".

**Evidence.**
- "More with Less" on SWE-bench: "a fixed-turn limit, specifically at the 75th percentile of the baseline, serves as a 'sweet spot', substantially reducing costs (by 24%-68%) with minimal impact on solve rates." And: "the dynamic-turn strategy consistently outperforms fixed-limit approaches, achieving comparable or better solve rates while further reducing costs by an additional 12%-24%" (https://arxiv.org/abs/2510.16786).
- The paper also names the underlying behavior: "the tendency of agents to take inefficient or unnecessary actions" (https://arxiv.org/abs/2510.16786).
- Anthropic recommends `--max-turns` and `--max-budget-usd` for unattended runs, and lists "What stops it?" as one of the five questions before leaving a task alone (https://code.claude.com/docs/en/best-practices).
- Anthropic's agent guidance: "it's also common to include stopping conditions (such as a maximum number of iterations) to maintain control" (https://www.anthropic.com/research/building-effective-agents).
- Long-horizon reliability is still limited: METR measured that "current frontier AI models such as Claude 3.7 Sonnet have a 50% time horizon of around 50 minutes", with gains "primarily driven by greater reliability and ability to adapt to mistakes" (https://arxiv.org/abs/2503.14499). Budgets and checkpoints are how a harness compensates for that horizon.

**Limitations and counterevidence.**
- Hard limits can truncate genuinely hard tasks. A fixed limit is a blunt instrument; dynamic extension is better but needs a trustworthy progress signal.
- Budgets can incentivize premature termination or shallow work if the agent is rewarded for finishing under budget.
- Cost metrics can be gamed by skipping verification or by writing smaller, less useful tests.

**Cost, introduced failure modes, and tests.**
- Cost: low implementation cost; some telemetry plumbing.
- Introduced failure modes: premature stop, budget gaming, uneven allocation, and extension-request theater.
- Tests: (a) solve-rate vs budget curve; (b) cost per solved task; (c) truncation rate and whether truncated tasks had a viable path; (d) compare fixed vs dynamic allocation; (e) correlate extension grants with eventual success.
- Model-agnostic: the policy is; the optimal budget is model- and task-specific.

---

### M9. Independent plan review and plan verification

**Targets.** Self-critique blind spots; plans with missing dependencies, impossible ordering, or unstated assumptions; the agent grading its own homework.

**Mechanism.** A separate reviewer with fresh context and read-only tools checks the plan against the spec, the repository, and a rubric. An external verifier checks execution against ground truth. Separation of generator and verifier reduces correlated errors.

**Implementation shape.**
- Reviewer rubric: goal clarity; user-visible outcome; file coverage (does every referenced path exist or is it marked new?); dependency order; risk and rollback; test plan that can fail; non-goals; scope boundaries; unresolved questions.
- Reviewer tools: read-only file access, search, and test-result reading. No edit tools. The reviewer must cite file paths and lines for findings.
- Findings are classified: blocker, should-fix, note. Only blockers prevent execution; this avoids infinite review loops.
- Reviewer must compare against `SPEC.md`, not just hunt for general bugs. Anthropic: "have the reviewer compare the rate limiter against SPEC.md and the gaps come back into your session" (https://code.claude.com/docs/en/best-practices).
- For high-risk plans, require human approval as a separate gate. For low-risk plans, an automated reviewer may suffice.
- Use a different model family or a fresh context where possible, to reduce correlated blind spots.

**Evidence.**
- The self-critique paper is the strongest caution: "self-critiquing appears to diminish plan generation performance, especially when compared to systems with external, sound verifiers and the LLM verifiers in that system produce a notable number of false positives, compromising the system's reliability." The authors conclude: "our results cast doubt on the effectiveness of LLMs in a self-critiquing, iterative framework for planning tasks." (https://arxiv.org/abs/2310.08118)
- Anthropic's course recommends a fresh reviewer before commit: "A subagent gets a fresh pair of eyes on the codebase — it doesn't carry the bias the main agent might have from the session." (https://academy.claude.com/courses/claude-code-101/the-explore-plan-code-commit-workflow)
- Anthropic's best-practices page recommends `/code-review` in "a fresh subagent that never saw your conversation. It isn't swayed by the reasoning that produced the code." (https://code.claude.com/docs/en/best-practices)
- PlanBench shows plan generation is a weak spot even for strong models, which is why a verifier cannot be assumed to be optional (https://arxiv.org/abs/2206.10498).

**Limitations and counterevidence.**
- Reviewers can be wrong too, and a same-family reviewer may share the generator's blind spots.
- Reviewers asked to find problems will find them; fixing everything causes overengineering (Anthropic).
- Review adds latency and cost, and human review adds approval fatigue.
- A plan can pass review and still fail in execution; plan review is necessary but not sufficient.

**Cost, introduced failure modes, and tests.**
- Cost: extra model calls, latency, and human review time.
- Introduced failure modes: review theater, false positives, overengineering, and rubber-stamping.
- Tests: (a) seed known plan defects (missing file, wrong dependency order, untestable acceptance) and measure detection rate; (b) reviewer false-positive rate; (c) compare self-review vs independent review vs external verifier; (d) escaped-defect rate; (e) time-to-merge with and without review.
- Model-agnostic: the architecture is; reviewer quality is model-specific.

---

### M10. Interview-first requirement elicitation

**Targets.** Ambiguous intent; unstated constraints; the agent guessing at user needs; "mind reading" failures.

**Mechanism.** Before planning, the agent asks a small number of targeted questions and records the answers in the spec. This converts tacit knowledge into explicit requirements and surfaces assumptions while they are still cheap to change.

**Implementation shape.**
- `ask_user` tool with structured options and free-text. Gemini CLI uses this to pause research and ask "targeted questions to clarify your goals or gather missing information" (https://developers.googleblog.com/plan-mode-now-available-in-gemini-cli/).
- Question taxonomy: goal, users, non-goals, constraints, data/interfaces, acceptance, risk tolerance, and prior art. Cap the number of questions; batch them.
- Record answers in the spec, with a timestamp and the question that produced them. Unanswered questions become explicit assumptions, not silent guesses.
- Block implementation until the high-impact questions are answered or explicitly deferred.
- For small tasks, allow a single "anything I should know?" question or skip the interview entirely.

**Evidence.**
- Anthropic: "When you don't know exactly what you want yet, you don't have to work it all out before you prompt. Ask Claude to interview you instead" (https://code.claude.com/docs/en/best-practices).
- Gemini CLI: "Instead of making assumptions or guessing your intent, Gemini CLI can now present you with options, request clarification on a specific architectural choice, or ask for the location of a hidden configuration file." (https://developers.googleblog.com/plan-mode-now-available-in-gemini-cli/)
- GitHub: "They excel at pattern recognition but still need unambiguous instructions." And a vague prompt "forces the model to guess at potentially thousands of unstated requirements." (https://github.blog/ai-and-ml/generative-ai/spec-driven-development-with-ai-get-started-with-a-new-open-source-toolkit/)

**Limitations and counterevidence.**
- Question fatigue. Too many questions turn planning into an interrogation and train users to click through.
- Users may not know the answer; the agent must distinguish "unknown" from "unimportant".
- The agent may ask irrelevant or leading questions, or use questions to avoid making reasonable decisions.
- Interviews add latency to small tasks where the intent is already clear.

**Cost, introduced failure modes, and tests.**
- Cost: human time and latency.
- Introduced failure modes: interrogation, analysis paralysis, unanswered-question backlog, and assumption drift.
- Tests: (a) measure requirement gaps found per interview; (b) rework rate on underspecified tasks; (c) time-to-plan and user satisfaction; (d) A/B interview vs no interview on clear vs ambiguous tasks; (e) audit whether answers actually appear in the spec.
- Model-agnostic: yes; question quality is model-specific.

---

### M11. Progress ledger and re-planning

**Targets.** Step repetition; failure to recognize completion; loss of state across resets; plans that become stale when reality diverges.

**Mechanism.** A living Progress section with checkboxes and timestamps, plus Surprises, Decisions, and Outcomes, forces the agent to state what is actually done and what remains. A re-plan trigger turns deviations into explicit plan updates instead of silent drift.

**Implementation shape.**
- Required sections: `Progress` (checkbox list with timestamps, split partial tasks into done/remaining), `Surprises & Discoveries` (observation + evidence), `Decision Log` (decision, rationale, date/author), `Outcomes & Retrospective`.
- Update at every stopping point. OpenAI: "Every stopping point must be documented here, even if it requires splitting a partially completed task into two ('done' vs. 'remaining')." (https://developers.openai.com/cookbook/articles/codex_exec_plans)
- Harness check: compare the plan's Progress against git status, test results, and task IDs. Flag disagreement.
- Re-plan triggers: failed acceptance check twice, new dependency discovered, scope change, or a surprise that invalidates an assumption. Re-plan only the affected subgraph (M4).
- Link each commit and test artifact to a task ID, so the ledger is auditable rather than self-reported.

**Evidence.**
- MAST's most frequent failure mode is step repetition: "step repetitions (FM-1.3, 15.7%)"; "not recognizing task completion (FM-1.5, 12.4%)" is also common (https://arxiv.org/abs/2503.13657).
- OpenAI's ExecPlan requires the Progress section and says it "must always reflect the actual current state of the work" (https://developers.openai.com/cookbook/articles/codex_exec_plans).
- TDP's local replanning is the structural counterpart: confine replanning to the active sub-task rather than regenerating everything (https://arxiv.org/abs/2601.07577).

**Limitations and counterevidence.**
- Checkbox theater: the agent can mark things done without evidence. The ledger must be cross-checked against external artifacts.
- Bookkeeping costs tokens and can crowd out actual work.
- Re-planning too often causes thrash; too rarely causes drift.
- The ledger is only as good as the agent's honesty, which is why M5's evidence bundle matters.

**Cost, introduced failure modes, and tests.**
- Cost: tokens and discipline.
- Introduced failure modes: progress theater, stale checkboxes, over-documentation, and re-plan thrash.
- Tests: (a) compare plan state to actual git/test state and measure discrepancy; (b) resume success from the ledger alone; (c) repeated-step rate; (d) decision-log completeness audit; (e) A/B ledger vs no ledger on long tasks.
- Model-agnostic: yes.

---

### M12. Task-size-adaptive planning (avoid over-planning)

**Targets.** Over-planning small tasks; sledgehammer workflows; documentation sprawl; review fatigue; the process becoming the slop.

**Mechanism.** Route work by ambiguity, blast radius, reversibility, novelty, and test coverage. Small, clear, reversible tasks get a lightweight plan and a DoD. Large, ambiguous, irreversible tasks get the full spec/plan/tasks/review stack. The ceremony is proportional to risk.

**Implementation shape.**
- A routing rubric (not a model-tier detector): files likely touched, unknowns, reversibility, user-visible impact, test coverage, dependency changes, and prior art.
- Tiers: T0 direct (no plan artifact, just a DoD), T1 mini-plan (goal, files, test), T2 full plan (ExecPlan), T3 spec + plan + tasks + independent review + human approval.
- User override with a logged reason. The harness records the tier and later outcome, so thresholds can be calibrated.
- Skip criteria: a change describable in one paragraph, a task done many times before, a low-risk local edit.
- Escalation trigger: if the diff exceeds the tier's budget or a new unknown appears, upgrade the tier rather than silently continuing.

**Evidence.**
- Fowler: spec-kit felt like overkill for a 3-5 point feature, and "in the same time it took me to run and review the spec-kit results I could have implemented the feature with 'plain' AI-assisted coding" (https://martinfowler.com/articles/exploring-gen-ai/sdd-3-tools.html).
- Thoughtworks: "These tools behave very differently depending on task size and type... We may be relearning a bitter lesson — that handcrafting detailed rules for AI ultimately doesn't scale." (https://www.thoughtworks.com/radar/techniques/spec-driven-development)
- MindStudio: "Skip the formal planning process when you can describe the change you want in a short paragraph, or when the job isn't a multi-day build." (https://www.mindstudio.ai/blog/claude-plan-mode-still-necessary)
- MindStudio reads Anthropic's guidance as drawing the same line: "small or clearly-scoped work doesn't need the ceremony, large or ambiguous work does" (https://www.mindstudio.ai/blog/claude-plan-mode-still-necessary).

**Limitations and counterevidence.**
- Classification is hard before you have explored the code; the blast radius may be unknown.
- Routing errors are costly in both directions: a large task treated as small produces slop; a small task treated as large produces overhead.
- Users may game the tier down to avoid review, or up to avoid responsibility.
- Thresholds are model- and repo-specific.

**Cost, introduced failure modes, and tests.**
- Cost: routing logic and calibration.
- Introduced failure modes: misclassification, tier inflation, inconsistent UX, and hidden large changes disguised as small.
- Tests: (a) stratified suite by size and ambiguity; (b) compare outcomes per tier; (c) overhead ratio (plan time / implementation time) by tier; (d) calibrate thresholds against revert and escaped-defect rates; (e) A/B fixed vs adaptive routing.
- Model-agnostic: the rubric is; thresholds are model-specific.

---

### M13. Scope control and anti-overengineering gate

**Targets.** Overengineering; unnecessary abstractions; scope creep; unrelated changes; dependency bloat. The MSR study found "unintended side effects and overengineering (22.33%)" to be the most common revert cause.

**Mechanism.** Make scope explicit in the plan and enforce it on the diff. The agent must state non-goals, allowed paths, forbidden paths, and a dependency policy. A diff gate blocks or asks about changes outside the declared scope. The default bias is the smallest change that satisfies the spec, with deletion preferred over addition where possible.

**Implementation shape.**
- Plan fields: `non_goals`, `allowed_paths`, `forbidden_paths`, `dependency_policy`, `max_changed_files`, `max_changed_lines`.
- Diff gate: compare changed paths to `allowed_paths`; block or require justification for out-of-scope changes, new dependencies, new public APIs, or schema changes.
- Reviewer rubric includes scope: "Does this change do only what the task asked?" and "Could this be smaller?"
- Dependency approval: a new dependency requires a written rationale and a license/security check.
- Root-cause check: a minimal patch that leaves the underlying defect is also a failure; the plan must state the root cause and the regression test that proves it.

**Evidence.**
- MSR: "The most common causes include unintended side effects and overengineering (22.33%), functional incorrectness (22.13%), code quality issues (17.71%), and dependency management problems (12.47%)." And: "AI coding agents struggle primarily with scope management and contextual understanding, rather than purely functional defects." (https://2026.msrconf.org/details/msr-2026-mining-challenge/27/When-AI-Code-Doesn-t-Stick-An-Empirical-Study-on-Reverted-Changes-Introduced-by-AI-C)
- GitHub's agents.md study recommends three-tier boundaries: "Always do", "Ask first", "Never do" (https://github.blog/ai-and-ml/github-copilot/how-to-write-a-great-agents-md-lessons-from-over-2500-repositories/).
- Anthropic warns that a reviewer who always finds something can create "extra abstraction layers and tests for cases that can't happen" (https://code.claude.com/docs/en/best-practices).

**Limitations and counterevidence.**
- Scope is often unknowable before exploration; a legitimate refactor may look out of scope.
- A hard scope gate can prevent the root-cause fix and encourage minimal patches that defer the real problem.
- Overly strict path allowlists break monorepos and cross-cutting changes.
- "Smallest change" can conflict with "well-organized code"; the gate needs a refactor exception with review.

**Cost, introduced failure modes, and tests.**
- Cost: review time, false blocks, and policy maintenance.
- Introduced failure modes: under-fixing, scope paralysis, hidden scope creep through many small "in-scope" changes, and bypass via generated files.
- Tests: (a) out-of-scope diff rate; (b) revert rate; (c) reviewer scope findings; (d) root-cause regression tests; (e) A/B scope gate on/off; (f) audit blocked changes for false positives.
- Model-agnostic: yes.

---

### M14. Model routing: stronger planner, cheaper executor (optional)

**Targets.** A weak model plans poorly; a strong model is wasted on mechanical edits; cost and latency.

**Mechanism.** Route planning and plan review to a high-reasoning model, and execution to a faster/cheaper model once the plan is approved. This is a model-specific optimization, not a core harness invariant.

**Implementation shape.**
- Phase-aware routing: planning mode -> high-reasoning model; implementation mode -> fast model; fallback to the fast model if the strong one is unavailable.
- Keep the planner/executor contract explicit: the executor receives the plan and scoped context, not the planner's entire reasoning trace.
- Measure plan quality and execution success separately; do not assume a better planner yields a better executor.

**Evidence.**
- Gemini CLI documents automatic phase routing: "Planning Phase: While in Plan Mode, the CLI routes requests to a high-reasoning Pro model to ensure robust architectural decisions and high-quality plans. Implementation Phase: Once a plan is approved and you exit Plan Mode, the CLI detects the existence of the approved plan and automatically switches to a high-speed Flash model." (https://geminicli.com/docs/cli/plan-mode/)
- Plan-and-Act's Planner/Executor split is the research analogue, though it trains the planner rather than only routing prompts (https://arxiv.org/abs/2503.09572).

**Limitations and counterevidence.**
- Model-specific by definition; the routing table must be maintained as models change.
- A strong planner can produce a plan the cheaper executor cannot follow.
- Routing adds orchestration complexity and can increase latency.
- The evidence for routing is vendor documentation and one trained-system paper, not a broad independent A/B.

**Cost, introduced failure modes, and tests.**
- Cost: two model integrations, routing logic, and monitoring.
- Introduced failure modes: planner/executor capability mismatch, stale routing tables, and cost inversion.
- Tests: (a) same-model vs routed on plan quality, execution success, and total cost; (b) executor-follows-plan rate; (c) fallback behavior when the strong model is unavailable.
- Model-agnostic: no; this mitigation is inherently model-specific. It should be treated as an optimization layer, not a quality guarantee.

---

## 3. Cross-cutting design rules for Kepik

### 3.1 Deterministic versus probabilistic controls

Split every control into two layers:
- Deterministic (harness): edit permissions, tool allowlists, plan-file paths, phase transitions, Stop hooks, diff budgets, commit/checkpoint policy, budget counters, path allowlists.
- Probabilistic (model): plan content, task decomposition, question quality, review findings, root-cause reasoning.

Put the invariant in the deterministic layer. A prompt that says "never edit before planning" is a preference; a permission mode that returns an error on edit is a guarantee. Anthropic's framing is the clearest: non-deterministic instructions are read by the model; deterministic instructions are executed by the harness (https://code.claude.com/docs/en/best-practices).

### 3.2 Gate placement and risk tiers

Not every action deserves a gate. Gate the transitions where the cost of a wrong decision is high and the cost of review is low:
- Before first edit (plan approval).
- Before a dependency or schema change.
- Before a commit that exceeds the diff budget.
- Before merge/deploy.
- Before declaring done (acceptance checks).

Do not gate every file read or every small edit; that produces approval fatigue and trains the user to click through. Anthropic's manual-mode warning is the empirical version: "after the tenth prompt you start approving without reading" (https://code.claude.com/docs/en/best-practices). Use auto mode plus deny rules for the truly forbidden actions, and reserve human gates for judgment calls.

### 3.3 Artifact contracts

Each phase should produce a typed artifact, not just prose:
- `Intent`: goal, users, non-goals, constraints, open questions.
- `Plan`: subgoals, dependencies, files, acceptance checks, risks, rollback.
- `Task`: one subgoal, one owner, one acceptance check, one diff budget.
- `Evidence`: command, exit code, output, diff hash, timestamp.
- `Ledger`: progress, decisions, surprises, outcomes.

A plan linter and a task-graph validator turn these from suggestions into contracts. The artifacts also make fresh-session execution and independent review possible.

### 3.4 Metrics and anti-Goodhart

Measure outcomes, not ceremony:
- False-done rate: agent claims done but acceptance fails.
- Revert rate: PRs or commits reverted within 30 days.
- Escaped-defect rate: bugs found after merge that the acceptance suite should have caught.
- Review time per 100 changed lines.
- Diff size distribution (files, lines).
- Cost per solved task and turns per solved task.
- Plan defect rate: reviewer-found blockers per plan.
- Repeated-step rate and duplicate-code rate.

Avoid vanity metrics: plan length, number of tasks, number of tests, coverage percentage, and "all tests pass" are all gameable. A test that mirrors the implementation is worse than no test because it creates false confidence. Use mutation testing and seeded defects to check the oracle itself.

### 3.5 Model-agnostic versus model-specific

Model-agnostic: plan gate, artifact schemas, phase state machine, external verification, checkpoint/rollback, diff budgets, path allowlists, progress ledger.

Model-specific: plan quality, optimal task granularity, budget thresholds, reviewer capability, planner/executor routing, context compaction thresholds.

The design rule: keep the invariants model-agnostic and calibrate the thresholds with outcome data. Do not hard-code assumptions about a model tier; route by task properties and measure results.

---

## 4. Recommended Kepik state machine

A concrete shape that composes the mitigations:

```
INTAKE
  -> classify task tier (T0-T3) and risk
  -> if ambiguous: ask_user, record answers
RESEARCH (read-only)
  -> explore repo, dependencies, prior art
  -> produce Intent + open questions
PLAN
  -> produce Plan artifact (goal, non-goals, subgoals, acceptance, rollback)
PLAN REVIEW
  -> lint plan; independent reviewer; human gate for T2/T3
DECOMPOSE
  -> task graph with dependencies, each task has a DoD and diff budget
EXECUTE (one task at a time, scoped context)
  -> edit within allowed paths
  -> run acceptance checks
  -> on failure: local replan (M4/M11), not whole-plan regeneration
VERIFY
  -> external checks + independent reviewer
  -> evidence bundle
COMMIT + CHECKPOINT
  -> small commit, link task ID, checkpoint state
  -> if more tasks: loop to EXECUTE
FINISH
  -> outcome summary, residual risks, handoff
```

Transition guards:
- RESEARCH -> PLAN only when open questions are answered or explicitly deferred as assumptions.
- PLAN -> DECOMPOSE only when the plan passes lint and review.
- EXECUTE -> VERIFY only when the task's acceptance command has been run.
- VERIFY -> COMMIT only when checks pass or a human accepts the residual risk.
- Any state -> REPLAN on a failed check twice, a new dependency, or a scope change.

### 4.1 Minimal plan schema

```yaml
id: task-2026-12-01-001
tier: T2
goal: "Add per-provider request timeouts without changing retry semantics"
non_goals:
  - "Do not change the retry policy"
  - "Do not add a new HTTP client"
allowed_paths:
  - "crates/kern-core/src/providers/"
  - "crates/kern-core/tests/providers/"
forbidden_paths:
  - "crates/kern-daemon/"
dependency_policy: "no new dependencies"
max_changed_files: 6
max_changed_lines: 400
subgoals:
  - id: g1
    goal: "Introduce a timeout config type"
    depends_on: []
    acceptance: "cargo test -p kern-core timeout_config"
  - id: g2
    goal: "Thread the timeout through the provider call path"
    depends_on: [g1]
    acceptance: "cargo test -p kern-core provider_timeout"
  - id: g3
    goal: "Add a regression test for retry semantics"
    depends_on: [g2]
    acceptance: "cargo test -p kern-core retry_semantics"
acceptance:
  - command: "cargo test -p kern-core"
    expect_exit: 0
  - command: "cargo clippy -p kern-core -- -D warnings"
    expect_exit: 0
rollback: "Revert commits for g1-g3; no migrations or persistent state."
open_questions: []
```

### 4.2 Minimal task schema

```yaml
id: g2
parent: task-2026-12-01-001
goal: "Thread the timeout through the provider call path"
files:
  - "crates/kern-core/src/providers/mod.rs"
  - "crates/kern-core/src/providers/http.rs"
acceptance:
  - command: "cargo test -p kern-core provider_timeout"
    expect_exit: 0
evidence_required: ["command", "exit_code", "output_tail", "diff_hash"]
diff_budget:
  files: 3
  lines: 150
rollback: "git revert <commit>"
```

### 4.3 Minimal DoD schema

```yaml
task_id: g2
checks:
  - id: unit
    command: "cargo test -p kern-core provider_timeout"
    expect_exit: 0
    blocking: true
  - id: lint
    command: "cargo clippy -p kern-core --all-targets -- -D warnings"
    expect_exit: 0
    blocking: true
  - id: behavior
    command: "cargo test -p kern-core retry_semantics"
    expect_exit: 0
    blocking: true
evidence:
  require_command: true
  require_output: true
  require_diff_hash: true
```

### 4.4 Prompt fragments that implement the gates

- Intake: "Do not write code yet. First, ask up to five questions that would change the design. If you can proceed without an answer, state the assumption explicitly and record it in `open_questions`."
- Research: "You are in read-only mode. Read the relevant files, trace dependencies, and list every file you expect to touch and every file you must not touch. Do not edit."
- Plan: "Produce a plan with goal, user-visible outcome, non-goals, subgoals, dependencies, acceptance commands, risks, rollback, and open questions. Every acceptance check must be able to fail."
- Execution: "Implement exactly one subgoal. Do not touch files outside `allowed_paths`. Run the acceptance command. If it fails twice, stop and replan this subgoal only."
- Verification: "Report the command you ran and its output. 'All tests pass' without output is not evidence. If a check cannot be run, say why and mark the task unverified."
- Finish: "Summarize what changed, what was verified, what remains, and the residual risks. Do not claim completion for unverified items."

---

## 5. Evaluation plan

### 5.1 Task suite

Evaluate planning separately from execution. The Agent Planning Benchmark argues that "existing agent evaluations often report only end-to-end success, making it difficult to determine whether failures stem from planning or execution" (https://arxiv.org/abs/2606.04874). The suite below is designed to separate the two.

Stratify by size and ambiguity:
- Small, clear, reversible (typo, one-line bug fix, rename).
- Medium feature with a known pattern.
- Large multi-file change with hidden constraints.
- Ambiguous request requiring elicitation.
- Migration/refactor with rollback risk.

Hold the repository snapshot, model, tools, and (where possible) decoding settings constant. Run multiple seeds. Use a private holdout to avoid benchmark contamination.

### 5.2 Per-mitigation ablations

| Mitigation | Off | On | Primary metrics |
|---|---|---|---|
| M1 plan gate | direct edit | read-only + approval | wrong-boundary edits, rework, time-to-merge |
| M2 plan artifact | chat plan | linted artifact + fresh session | resume success, plan adherence, plan rot |
| M3 spec/tasks | monolithic prompt | spec + tasks + DoD | success, review time, diff size |
| M4 planner/executor | one agent | scoped planner + executor | integration defects, tokens, success |
| M5 DoD gate | agent self-assesses | external checks + evidence | false-done rate, escaped defects |
| M6 commits/checkpoints | one big diff | small commits + checkpoints | revert rate, recovery time, review time |
| M7 context reset | continuous session | fresh session + handoff | success, tokens, repeated exploration |
| M8 budgets | unrestricted | fixed/dynamic budgets | cost per solve, truncation rate |
| M9 independent review | self-review | fresh reviewer + rubric | plan defect detection, false positives |
| M10 interview | no questions | structured questions | requirement gaps, rework |
| M11 ledger | no progress state | ledger + re-plan triggers | repeated steps, resume success |
| M12 adaptive tiers | one process | tiered ceremony | overhead ratio, outcome by tier |
| M13 scope gate | no scope policy | path/diff gate | out-of-scope rate, revert rate |
| M14 routing | one model | planner/executor routing | plan quality, cost, success |

### 5.3 Gate correctness tests

These are unit/integration tests of the harness itself, not model evaluations:
- Edit tool returns an error in plan mode.
- `exit_plan_mode` requires an approved plan object.
- Stop hook blocks turn end on non-zero exit and returns output to the agent.
- Checkpoint restores exact file hashes.
- Diff budget blocks a commit that exceeds the limit.
- Path allowlist blocks writes outside `allowed_paths`.
- Budget counter stops the run at the limit and emits a partial-progress summary.
- Plan linter rejects missing acceptance checks and vague language.
- Task graph validator rejects cycles and missing dependencies.

### 5.4 Anti-Goodhart checks

- Mutation testing on the acceptance suite.
- Seeded-defect exercises: plant a bug the suite should catch; measure escape.
- Independent human rubric on a sample, not just automated pass/fail.
- Track review time and reviewer false positives, not just defect counts.
- Audit tests for implementation mirroring (assertions that restate the code).
- Compare plan content to the actual diff; plans that never constrain anything are theater.

---

## 6. Failure modes introduced by the mitigations

| Mitigation | New failure mode | Early warning signal | Countermeasure |
|---|---|---|---|
| M1 plan gate | Plan theater; approval fatigue | Long plans with no effect; rubber-stamping | Tiering (M12), plan lint, sample audits |
| M2 plan artifact | Documentation sprawl; plan rot | Spec files outnumber code files; stale progress | Minimal template, staleness lint, delete obsolete plans |
| M3 spec/tasks | Over-decomposition; sledgehammer | 16 acceptance criteria for a bug; coordination defects | Task-size routing, merge small tasks |
| M4 planner/executor | Integration mismatch; context starvation | Executor asks for missing context; duplicate work | Handoff schema, integration tests |
| M5 DoD gate | Test theater; reviewer overengineering | Tests mirror code; endless abstraction layers | Mutation testing, blocker-only review |
| M6 commits/checkpoints | False security; commit spam | Uncaptured shell edits; meaningless commits | Full VCS, squash policy, checkpoint coverage report |
| M7 context reset | Handoff gaps; repeated exploration | Fresh session re-reads the same files | Handoff completeness rubric, plan orientation |
| M8 budgets | Premature stop; budget gaming | Truncated tasks with viable paths; skipped checks | Dynamic extension, progress evidence |
| M9 independent review | False positives; rubber-stamping | Reviewer finds only nits; no blockers ever | Calibrated rubric, different model family |
| M10 interview | Interrogation; analysis paralysis | Users click through; too many questions | Question cap, batch, skip for clear tasks |
| M11 ledger | Progress theater; re-plan thrash | Checkboxes disagree with git | Cross-check with artifacts, replan threshold |
| M12 adaptive tiers | Misclassification; tier inflation | Large diffs in T0; heavy plans for typos | Log outcomes, calibrate thresholds |
| M13 scope gate | Under-fixing; scope paralysis | Minimal patch leaves root cause | Root-cause field, refactor exception |
| M14 routing | Planner/executor mismatch | Executor cannot follow plan | Same-model fallback, follow-rate metric |

---

## 7. What the evidence does and does not support

### Strongly supported
- External verification beats self-assessment. The "looks done" failure and the Stop-hook pattern are both well documented, and MAST quantifies verification failures.
- Plans and specs help when they are concrete, reviewable, and tied to observable outcomes. Self-planning, Plan-and-Solve, CodePlan, and Google's spec-driven test generation all point the same way.
- Decomposition and scoped contexts reduce error propagation and token cost. TDP and Plan-and-Act provide the clearest mechanisms.
- Small commits and checkpoints reduce the cost of being wrong. The empirical commit/revert studies and the product docs agree.
- Task-size adaptivity is necessary. The critique literature is unanimous that heavy SDD is overkill for small tasks.

### Weaker or context-dependent
- Plan mode as a *model* aid. The evidence is mostly vendor documentation and practitioner reports; the strongest defense is human review, not model performance. The people who built Claude Code's plan mode are reportedly questioning it.
- Spec-driven development as a default. It has real benefits for large, ambiguous, multi-file work, but the independent evaluations are thin, and the critiques (Fowler, Thoughtworks) are concrete.
- Planner/executor routing. The Gemini CLI documentation is clear, but independent A/B evidence is limited, and Plan-and-Act's gains come from training the planner.
- Turn budgets. The "More with Less" result is strong on SWE-bench, but the optimal policy is task- and model-dependent.

### Evidence gaps worth filling in the Kepik qualification wave
1. A controlled comparison of plan-gate vs no-gate on a private Rust task suite, with hidden constraints and a blind reviewer.
2. A plan-quality rubric with inter-rater reliability, tested on Kepik's own plans.
3. A false-done benchmark: how often does the agent claim completion when acceptance fails?
4. A task-granularity curve: success, review time, and cost as a function of tasks per feature.
5. A handoff-quality benchmark for fresh-session execution after context reset.
6. A scope-creep detector evaluated against real reverts.
7. A comparison of self-review, independent same-model review, independent cross-model review, and external checks.
8. A long-horizon (multi-hour) run with checkpoints and budgets, measuring recovery time after injected failures.

---

## 8. Bottom line for Kepik

The harness should not try to make the model a better planner through exhortation. It should make planning cheap, make plans inspectable, make execution small, make completion externally checkable, and make mistakes reversible. The model contributes judgment; the harness contributes phase structure, permissions, evidence, and rollback.

The highest-leverage combination, in order:
1. Read-only research gate (M1) plus an interview (M10) for ambiguous work.
2. A linted, living plan artifact (M2) with explicit non-goals and acceptance checks.
3. Task decomposition with per-task DoD and diff budgets (M3, M13).
4. External verification and an independent reviewer (M5, M9).
5. Small commits, checkpoints, and a fresh-session handoff (M6, M7).
6. Task-size-adaptive ceremony (M12) so the process does not become the slop.

The main risk is not under-planning or over-planning in the abstract; it is applying a fixed amount of ceremony to every task. The harness should route by ambiguity and blast radius, enforce the invariants deterministically, and measure outcomes rather than plan length.

---

## Sources

All sources accessed 2026-12-01.

1. Anthropic, "Claude Code best practices" (redirects to code.claude.com), https://code.claude.com/docs/en/best-practices (original: https://www.anthropic.com/engineering/claude-code-best-practices).
2. Anthropic Academy, "The explore -> plan -> code -> commit workflow", https://academy.claude.com/courses/claude-code-101/the-explore-plan-code-commit-workflow.
3. Anthropic, "Effective context engineering for AI agents", https://www.anthropic.com/research/effective-context-engineering-for-ai-agents (original: https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents).
4. Anthropic, "Building effective agents", https://www.anthropic.com/research/building-effective-agents (original: https://www.anthropic.com/engineering/building-effective-agents).
5. Anthropic, "Checkpointing" (Claude Code docs), https://code.claude.com/docs/en/checkpointing.
6. GitHub, "Spec-driven development with AI: Get started with a new open source toolkit", https://github.blog/ai-and-ml/generative-ai/spec-driven-development-with-ai-get-started-with-a-new-open-source-toolkit/.
7. GitHub, "How to write a great agents.md: Lessons from over 2,500 repositories", https://github.blog/ai-and-ml/github-copilot/how-to-write-a-great-agents-md-lessons-from-over-2500-repositories/.
8. Martin Fowler, "Understanding Spec-Driven-Development: Kiro, spec-kit, and Tessl", https://martinfowler.com/articles/exploring-gen-ai/sdd-3-tools.html.
9. Thoughtworks, "Spec-driven development" (Technology Radar), https://www.thoughtworks.com/radar/techniques/spec-driven-development.
10. OpenAI, "Using PLANS.md for multi-hour problem solving", https://developers.openai.com/cookbook/articles/codex_exec_plans.
11. Google Developers Blog, "Plan mode is now available in Gemini CLI", https://developers.googleblog.com/plan-mode-now-available-in-gemini-cli/.
12. Gemini CLI, "Plan Mode" (docs), https://geminicli.com/docs/cli/plan-mode/.
13. MindStudio, "Is Claude Code's Plan Mode Still Necessary?", https://www.mindstudio.ai/blog/claude-plan-mode-still-necessary.
14. Addy Osmani, "How to write a good spec for AI agents", https://addyo.substack.com/p/how-to-write-a-good-spec-for-ai-agents.
15. AGENTS.md, official site, https://agents.md/.
16. Xue Jiang et al., "Self-planning Code Generation with Large Language Models", arXiv:2303.06689, https://arxiv.org/abs/2303.06689.
17. Chunqiu Steven Xia et al., "Agentless: Demystifying LLM-based Software Engineering Agents", arXiv:2407.01489, https://arxiv.org/abs/2407.01489.
18. "Beyond Entangled Planning: Task-Decoupled Planning for Long-Horizon Agents", arXiv:2601.07577, https://arxiv.org/abs/2601.07577.
19. "Plan-and-Act: Improving Planning of Agents for Long-Horizon Tasks", arXiv:2503.09572, https://arxiv.org/abs/2503.09572.
20. "CodePlan: Repository-level Coding using LLMs and Planning", arXiv:2309.12499, https://arxiv.org/abs/2309.12499.
21. Lei Wang et al., "Plan-and-Solve Prompting", arXiv:2305.04091, https://arxiv.org/abs/2305.04091.
22. "Can Large Language Models Really Improve by Self-critiquing Their Own Plans?", arXiv:2310.08118, https://arxiv.org/abs/2310.08118.
23. Karthik Valmeekam et al., "PlanBench", arXiv:2206.10498, https://arxiv.org/abs/2206.10498.
24. "Why Do Multi-Agent LLM Systems Fail?" (MAST), arXiv:2503.13657, https://arxiv.org/abs/2503.13657.
25. "Measuring AI Ability to Complete Long Software Tasks" (METR), arXiv:2503.14499, https://arxiv.org/abs/2503.14499.
26. Chroma, "Context Rot", https://www.trychroma.com/research/context-rot (original: https://research.trychroma.com/context-rot).
27. MSR 2026 Mining Challenge, "When AI Code Doesn't Stick: An Empirical Study on Reverted Changes Introduced by AI Coding Agents", https://2026.msrconf.org/details/msr-2026-mining-challenge/27/When-AI-Code-Doesn-t-Stick-An-Empirical-Study-on-Reverted-Changes-Introduced-by-AI-C.
28. "Agentic Much? Adoption of Coding Agents on GitHub", arXiv:2601.18341, https://arxiv.org/abs/2601.18341.
29. "More with Less: An Empirical Study of Turn-Control Strategies for Efficient Coding Agents", arXiv:2510.16786, https://arxiv.org/abs/2510.16786.
30. "An Endless Stream of AI Slop": How Developers Discuss the Burden of AI-Assisted Software Development, arXiv:2603.27249, https://arxiv.org/abs/2603.27249.
31. Google Research, "Grounding AI Agents in Contracts: An Empirical Evaluation of Spec-Driven Test Generation", https://research.google/pubs/grounding-ai-agents-in-contracts-an-empirical-evaluation-of-spec-driven-test-generation/.
32. "Agent Planning Benchmark: A Diagnostic Framework for Planning Capabilities in LLM Agents", arXiv:2606.04874, https://arxiv.org/abs/2606.04874.

### Queries run

1. Anthropic Claude Code best practices plan mode explore plan code commit.
2. Spec-driven development GitHub Spec Kit LLM coding agent.
3. Task decomposition LLM agents planning arXiv benchmark long-horizon.
4. "Plan and execute" vs ReAct agent planning failure premature action.
5. Claude Code plan mode limitations criticism approval fatigue rigid plan.
6. Self-planning code generation with large language models arXiv plan then code improvement.
7. Plan-and-Act improving planning agents long-horizon tasks.
8. OpenAI Codex AGENTS.md best practices plan small tasks tests.
9. Why do multi-agent LLM systems fail taxonomy verification termination.
10. Gemini CLI plan mode documentation read-only research plan approval.
11. Cursor plan mode documentation research plan execute agent.
12. Coding agent "definition of done" prompt acceptance criteria verification loop.
13. Incremental commits AI coding agent small changes checkpoint rollback.
14. Reverted changes introduced by AI coding agents empirical study.
15. Thoughtworks Technology Radar spec-driven development AI coding agents.
16. Spec-driven development empirical evaluation study AI coding agents arXiv.
17. AI coding agent jumps straight to code without planning problem.
18. Plan adherence / plan following coding agent benchmark.
19. LLM agent premature action premature termination planning failure taxonomy.
20. "AI slop" code definition software engineering low quality generated code.
21. More with Less turn-control strategies efficient coding agents SWE-bench.
22. GitHub analysis 2,500 agent configuration files AGENTS.md six areas.

---

## Verification

Verified 2026-12-02. Every cited URL was fetched and its text compared with the claim and quote. No URL was unreachable and no citation was fabricated. Verdicts below describe the document as originally written; the corrections have already been applied to this file.

| Claim checked | Verdict | Note |
|---|---|---|
| MSR 2026: 2.66% of agentic PRs contain at least one reverting commit, ranging from 0.7% (Codex) to 7.6% (Copilot); revert causes are overengineering 22.33%, functional incorrectness 22.13%, code quality 17.71%, dependency management 12.47% | supported | Matches the conference abstract verbatim. The study covers 33,580 agentic PRs and 86,315 commits across five agents. |
| AI slop study: 1,154 Reddit/HN posts, three clusters (Review Friction, Quality Degradation, Forces and Consequences), "tragedy of the commons" | supported | Abstract verbatim. arXiv v4 dated 2026-08-28. |
| TDP: DAG of sub-goals via a Supervisor; Planner and Executor with scoped contexts; "reducing token consumption by up to 82%" | supported | Abstract verbatim. Evaluated on TravelPlanner, ScienceWorld, and HotpotQA, not software repositories, as the document notes. |
| More with Less: fixed-turn limit at the 75th percentile cuts cost 24%-68%; dynamic-turn strategy adds 12%-24% savings with comparable or better solve rates | supported | Abstract verbatim; SWE-bench with three models. |
| Agentless: 32.00% (96 correct fixes) and $0.70 on SWE-bench Lite, highest performance among open-source software agents | supported | Abstract verbatim. |
| Anthropic best-practices quotes: non-deterministic vs deterministic instructions; "looks done"; Stop hook exit code 2; evidence bundle; reviewer-will-always-find-something; "after the tenth prompt you start approving without reading"; `/clear`; `/rewind`; `--max-turns`/`--max-budget-usd` | supported | All found verbatim on the live page. |
| Gemini CLI plan mode: read-only tool subset; `write_file` and `replace` only for `.md` files in the plans directory; stop-and-wait before the formal plan; Pro-to-Flash phase routing | supported | Gemini CLI docs and Google Developers Blog verbatim. |
| OpenAI ExecPlan: the template "has enabled Codex to work for more than seven hours from a single prompt" | partly (corrected) | The page says the included `PLANS.md` is "very similar to one that has enabled" seven-hour runs, not that the template itself did. Wording corrected. |
| MAST FC3 percentages: premature termination 7.82%, no/incomplete verification 6.82%, incorrect verification 6.66% | partly (corrected) | These figures are not in the cited source (neither the v1 nor the current HTML). The current arXiv version reports 6.20%, 8.20%, and 9.10%; quote replaced with the exact current sentence. |
| MAST FM-1.3 and FM-1.5 percentages: step repetition 17.14%, failure to recognize completion 9.82% | partly (corrected) | The cited source reports 15.7% and 12.4%; quote replaced with the exact current sentence. |
| MAST ProgramDev intervention: "a notable +15.6% absolute improvement in task success" | partly (corrected) | Source says "a +15.6% improvement in task success on ProgramDev"; "notable" and "absolute" were not in the source. Corrected. |
| MAST verifier quote: "current verifiers often only perform superficial checks (e.g., missing comments or code compilation) and struggle to ensure deeper correctness" | partly (corrected) | Paraphrase presented as a quote. Replaced with the exact sentence: "many existing verifiers perform only superficial checks ... such as checking if the code compiles or if there are leftover TODO comments." |
| M12: "Anthropic's guidance draws the same line: small or clearly-scoped work does not need the ceremony; large or ambiguous work does" | partly (corrected) | The sentence is MindStudio's summary of Anthropic's guidance, not text on the Anthropic page. Re-cited to MindStudio. |
| Self-critique paper: self-critiquing diminishes plan generation vs external sound verifiers; LLM verifiers produce false positives; results "cast doubt" on self-critiquing for planning | supported | Abstract verbatim. |
| PlanBench: plan generation performance "falls quite short, even with the SOTA models" | supported | Abstract verbatim. |
| Self-planning code generation: up to 25.4% relative Pass@1 gain vs direct generation, up to 11.9% vs Chain-of-Thought | supported | Abstract verbatim. |
| Plan-and-Solve: zero-shot CoT suffers calculation, missing-step, and semantic misunderstanding errors; PS divides the task into subtasks | supported | Abstract verbatim. |
| Google Spec-Driven Test Generation: 9.8 pp bug-detection gain (p = 0.0352) and 2.5 pp branch-coverage gain (p = 0.0034) on production bugs | supported | Abstract verbatim. |
| CodePlan: 5/6 repositories pass validity checks; planning-free baselines pass none | supported | Abstract verbatim. |
| Plan-and-Act: Planner/Executor split; 57.58% on WebArena-Lite | supported | Abstract verbatim. |
| Fowler: Kiro "sledgehammer to crack a nut" and 16 acceptance criteria for a small bug; agent ignored research notes and duplicated classes; "I'd rather review code than all these markdown files"; spec-kit time tradeoff | supported | Article verbatim. |
| Thoughtworks: lengthy spec files are hard to review; "We may be relearning a bitter lesson — that handcrafting detailed rules for AI ultimately doesn't scale." | supported | Radar page verbatim. |
| GitHub spec-driven: four phases with checkpoints; small reviewable chunks; "literal-minded pair programmers"; vague prompts force guessing at thousands of unstated requirements | supported | Blog verbatim. |
| AGENTS.md: "complements" the README with "build steps, tests, and conventions"; "Fix any test or type errors until the whole suite is green." | supported | Page verbatim; the second quote is from the sample file, and the document now says so. |
| METR: 50% time horizon of about 50 minutes for Claude 3.7 Sonnet; gains driven by reliability and adaptation to mistakes | supported | Abstract verbatim. |
| Chroma: "Across all experiments, model performance consistently degrades with increasing input length." | supported | Report verbatim; the experiments are retrieval and long-context tasks, not repository editing, as the document notes. |
| Agentic Much?: agent-assisted commits are larger than human-only commits | supported | Abstract verbatim. |
| Agent Planning Benchmark: evaluations report only end-to-end success, obscuring whether failures are planning or execution | supported | Abstract verbatim. |
| Anthropic context engineering: context rot definition; subagent architecture; `NOTES.md` note-taking; post-reset notes | supported | Page verbatim. |
| Anthropic building effective agents: stopping conditions such as a maximum number of iterations | supported | Page verbatim. |
| Claude Code course: explore-plan-code-commit; course-correct before code; success criteria; reliable test suite; fresh-eyes subagent reviewer | supported | Course page verbatim. |
| Claude Code checkpointing: "A checkpoint is a restore point for the files Claude edits"; every prompt creates one; not a VCS substitute; rewind menu options; subagent and symlink/hard-link gaps | supported | Docs verbatim. |

### Corrections applied in this verified copy

1. M2: the seven-hour Codex claim now says the included `PLANS.md` is "very similar to one that has enabled" the run, matching OpenAI's wording.
2. M5: the MAST FC3 sentence and percentages were replaced with the exact current-version text (6.20%, 8.20%, 9.10%).
3. M5: the ProgramDev result now quotes "+15.6% improvement" without the unsupported "notable" and "absolute".
4. M5: the MAST verifier criticism is now a verbatim quote rather than a paraphrase inside quotation marks.
5. M11: MAST step-repetition and completion-recognition figures were corrected to 15.7% and 12.4%.
6. M12: the "small vs large ceremony" line is now attributed to MindStudio's reading of Anthropic's guidance rather than to the Anthropic page.
7. M2: the AGENTS.md instruction quote is now attributed to the sample file on the site.
8. M1: removed the unsupported "for large or ambiguous work" gloss from the Anthropic best-practices bullet.

### Credibility and date notes

- Vendor documentation (Anthropic, Google, GitHub, OpenAI) is primary evidence for product behavior, but it is not independent evidence of effect size; the document already flags this in the relevant limitations sections.
- arXiv items are preprints unless stated otherwise; several are recent (2026) and not peer-reviewed. They are cited for mechanism and reported measurements, not as settled consensus.
- MindStudio is a secondary practitioner blog reporting on Anthropic staff comments; the document attributes the claim as reported, which is the appropriate strength.
- Chroma is a vendor research report; its context-rot experiments are controlled but cover retrieval tasks, not repository editing.
- All sources were reachable on 2026-12-02; no citation in this document was fabricated. The corrections above are the only substantive mismatches found.
