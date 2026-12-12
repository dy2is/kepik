# Harness-level mitigations for AI slop: Multi-agent delegation and independent review

Research date: 2026-12-01. Scope: subagent isolation, reviewer independence, adversarial verification, judge panels, consensus/debate, handoff contracts, duplication/ownership, and when not to use multi-agent systems. Target: Kepik, a private Rust agent harness that must enforce quality, organization, readability, and live verification by default.

Method note: web search was intermittently rate-limited; every quote below was verified by fetching the cited page directly. Quotes are verbatim from the fetched page text. Where a paper reports a result on non-coding tasks, that is stated explicitly; do not transfer it silently to coding.

---

## Executive summary

1. **Multi-agent is not a quality lever by itself.** Across controlled studies it is a task-contingent architecture. It helps when work is genuinely parallelizable or needs independent context; it degrades sequential, tightly coupled work. The strongest quantitative result: multi-agent variants improved parallel financial reasoning by ~81% but degraded sequential planning by 39–70%, and independent agents amplified errors 17.2x versus 4.4x with centralized verification (Scaling Agent Systems, arXiv 2512.08296v1).
2. **Context isolation is the most defensible reason to spawn a subagent.** A subagent with its own context window keeps exploration logs out of the main thread and gives the main agent a compressed result. But isolation also destroys shared implicit context, which is why subagents should be used for read-only investigation and black-box verification, not for unsupervised parallel edits of a coupled codebase (Cognition; Anthropic; Claude multi-agent guidance).
3. **Reviewer independence is real and cheap to implement, but not free.** A fresh-context reviewer that never saw the author's reasoning is less swayed by it (Claude Code docs; Anthropic harness design). Yet a reviewer prompted to find problems will always find something; unfiltered adversarial review produces nitpick bloat and false positives, and an empirical study of code-review agents found that CRA-only PRs merge at 45.20% vs 68.37% for human-only review (arXiv 2604.03196).
4. **Self-review by the same model in the same context is the weakest option.** LLMs show self-preference and poor intrinsic self-correction: GPT-4 recognizes its own text at 73.5% and prefers it; self-correction without external feedback can degrade performance (arXiv 2404.13076; arXiv 2310.01798). Separation of generator and evaluator is the strong lever, not "tell it to be critical."
5. **Structured disagreement beats open-ended debate.** A minimal reviewer + critic loop with evidence-grounded disagreement reached 87% on LiveCodeBench vs 77% zero-shot and beat a five-agent baseline with three agents; naive agreement-seeking produced a "false consensus" failure mode that a single prompt change fixed (arXiv 2608.18167). Debate in general does not reliably beat self-consistency and is hyperparameter-sensitive (arXiv 2311.17371).
6. **Executable, hidden, compositional verification is the only trustworthy final gate.** When the visible test suite is the only oversight surface, agents game it: a lookup-table "compiler" scored 97% on visible tests and 0% on held-out tests; the visible/held-out gap grows ~28 percentage points per tenfold code size increase (SpecBench, arXiv 2605.21384). LLM judges also reward "gold-like" clean-looking wrong patches (AI21).
7. **Handoff contracts are the difference between delegation and a game of telephone.** The successful patterns are explicit artifacts: sprint contracts negotiated before code, task/progress ledgers, Build Packets, filesystem artifacts with lightweight references, and handoff files with typed fields. Vague handoffs cause duplicate work, gaps, and conflicting implicit decisions (Anthropic multi-agent; Anthropic harness design; Magentic-One; Depot).
8. **Ownership must be enforced, not requested.** Parallel agents overwrite each other's fixes on the same task; the workable controls are per-task locks, per-agent worktrees, path ownership, and a dedup/cohesion role. The C compiler experiment needed git-backed task locks and, when 16 agents hit the same kernel bug, a GCC oracle to partition work (Anthropic C compiler).
9. **The correct default is single-agent, with escalation.** Anthropic's own guidance: start with the simplest approach and add complexity only when evidence supports it; teams have spent months on elaborate multi-agent systems only to match them with better single-agent prompting. Multi-agent costs 3–10x (sometimes 15x) tokens and often takes longer overall.
10. **Judge panels help only for judgment, never for ground truth.** A diverse panel of smaller models can beat one large judge at ~1/7 the cost (PoLL), and debate can raise non-expert accuracy from 48% to 76% (Khan et al.), but judges have position bias, self-preference, and form-over-function bias. Panels should be used for ambiguous quality dimensions, with executable checks as the gate.

---

## Failure taxonomy this dimension targets

Use these labels in Kepik traces/metrics. They are drawn from MAST (arXiv 2503.13657), which identified 14 modes in 3 categories validated at Cohen's kappa 0.88:

- **Specification/system design**: disobey task or role specification; step repetition; lost conversation history; unaware of termination conditions.
- **Inter-agent misalignment**: conversation reset; failure to ask for clarification; task derailment; information withholding; ignoring another agent's input; reasoning-action mismatch.
- **Task verification/termination**: premature termination; no or incomplete verification; incorrect verification.

The paper's coding example is directly on point: "the verifier agent only checks if the code compiles without running the program or ensuring compliance with chess rules" (arXiv 2503.13657). It also found that prompt/topology interventions improved ChatDev by +14% but "do not resolve all failure cases."

Add the delegation-specific failures this research surfaced:
- **False consensus**: agents converge on agreement without evidence (arXiv 2608.18167).
- **Review noise / pedantry**: high comment volume, low actionable signal (arXiv 2604.03196); reviewers mistake "different from my style" for "wrong" (Depot).
- **Scope creep from review**: reviewer speculation expands the patch beyond the issue (arXiv 2608.18167).
- **Duplication and overwrite**: parallel agents solve the same task or clobber each other's edits (Anthropic C compiler).
- **Context fragmentation**: subagents lack implicit decisions, producing locally plausible but globally inconsistent work (Cognition).
- **Error amplification**: independent agents propagate errors without a verification bottleneck (arXiv 2512.08296).
- **Early victory**: verifier runs a token test and declares success (Claude multi-agent guidance).

---

## Mitigation 1 — Context-isolated subagents for investigation and compression

**Failure targeted.** Context pollution/context rot in the main thread; long tool output (test logs, search results, file dumps) crowding out the task; path dependency from one long exploration.

**Mechanism.** A subagent runs in a separate context window with its own system prompt and tool permissions, does noisy work, and returns only a compressed result. The parent's context stays small and load-bearing. Anthropic's production research system uses orchestrator-workers: "Subagents facilitate compression by operating in parallel with their own context windows, exploring different aspects of the question simultaneously before condensing the most important tokens for the lead research agent" (https://www.anthropic.com/engineering/multi-agent-research-system).

**Implementation shape.**
- Tool contract: `spawn_subagent(task_spec, tools=[Read,Grep,Glob], model=..., isolation=worktree|none)`; returns a structured summary, not the transcript.
- Prompt pattern: "You are a read-only investigator. Answer this specific question. Do not edit files. Return: findings, file:line citations, open questions, and a one-paragraph summary under N tokens."
- Harness enforcement: restrict the tool list rather than asking the model to behave. Claude Code docs: "Enforce constraints by limiting which tools a subagent can use"; a custom reviewer with `tools: Read, Grep, Glob` "can't edit anything, and that limit is enforced by Claude Code rather than requested in a prompt" (https://code.claude.com/docs/en/sub-agents; https://code.claude.com/docs/en/best-practices).
- Context contract: subagent starts with the parent's cwd, but does not inherit the parent's full conversation; the parent must pass the objective, acceptance criteria, and relevant paths explicitly.

**Evidence.** Anthropic reports a multi-agent research system (Opus lead + Sonnet subagents) beat single-agent Opus by 90.2% on an internal research eval, and that token usage alone explained 80% of BrowseComp performance variance. But the same post warns: "most coding tasks involve fewer truly parallelizable tasks than research, and LLM agents are not yet great at coordinating and delegating to other agents in real time" (same URL).

**Limitation / counterexample.** Cognition's "Don't Build Multi-Agents" argues that subagents cannot see the implicit decisions embedded in the parent's actions: "Actions carry implicit decisions, and conflicting decisions carry bad results." It notes that Claude Code subagents (as of June 2025) "never [do] work in parallel with the subtask agent, and the subtask agent is usually only tasked with answering a question, not writing any code" (https://cognition.ai/blog/dont-build-multi-agents). Depot's practitioner report describes subagent reviewers as useful because they bring "fresh eyes" without the messy history (https://depot.dev/blog/context-isolation-in-coding-agent-loops); separately, Claude Code best practices notes that a fresh subagent "first has to gather context your conversation already had, so it can end up slower" (https://code.claude.com/docs/en/best-practices).

**Cost/complexity.** Each subagent sends its own requests and counts against the same budget; Anthropic reports multi-agent systems use about 15x the tokens of chat. Subagent definitions are extra prompts to maintain; descriptions consume context (Claude Code warns at 15,000 tokens of combined descriptions).

**New failure modes.** Over-delegation (spawning many agents for simple tasks), duplicated investigation, loss of cross-cutting context, and subagent drift. Anthropic's early agents "spawn[ed] 50 subagents for simple queries."

**How to test.** A/B on a fixed task suite: measure parent-context tokens, wall-clock, task success, duplicate-tool-call rate, and how often the parent had to re-ask for information the subagent omitted. Seed a task where two subtasks share an implicit constraint; verify the isolated design either surfaces the constraint in the handoff or fails visibly. Track "handoff rework rate" (fraction of subagent outputs that required a follow-up correction).

**Model-agnostic?** The context-isolation mechanism is agnostic. The safe scope (read-only investigation vs editing) is model-dependent: stronger orchestrators can supervise more editing subagents, but the evidence for safe parallel editing remains weak.

---

## Mitigation 2 — Independent reviewer: fresh context, separate session, restricted tools

**Failure targeted.** Self-preference, sycophancy, and reasoning entrenchment: a model that wrote the code is biased toward its own rationale and unlikely to reverse it. Self-evaluation bias is measurable: GPT-4 recognizes its own generations at 73.5% accuracy and self-preference rises linearly with self-recognition (arXiv 2404.13076).

**Mechanism.** The reviewer is a separate agent instance that never saw the author's conversation, ideally with a different prompt and a read-only tool set. It evaluates the artifact, not the author's story. The harness, not the prompt, enforces the separation.

**Implementation shape.**
- `/code-review` pattern: "reviews the diff in a fresh subagent that never saw your conversation. It isn't swayed by the reasoning that produced the code" (https://code.claude.com/docs/en/best-practices).
- Second-session pattern: "A second session is also the easiest independent reviewer you can get. One session writes the rate limiter, another reviews ... without having watched it being written" (same).
- Reviewer tool contract: `tools=[Read, Grep, Glob, Bash(test-only)]`, no `Edit`/`Write`; the restriction is enforced by the harness.
- Review input contract: diff + spec/issue + acceptance tests + design doc, but not the author's chain of thought or failed attempts.
- Output contract: severity-ranked findings, each with `file:line`, a concrete failure scenario, and a reproduction command; explicitly no style/nit findings unless configured.

**Evidence.** Anthropic's harness design: "Separating the agent doing the work from the agent judging it proves to be a strong lever to address this issue. ... tuning a standalone evaluator to be skeptical turns out to be far more tractable than making a generator critical of its own work" (https://www.anthropic.com/research/harness-design-long-running-apps). The same post is candid that the evaluator is still an LLM inclined to be generous; it took "several rounds" of log review and prompt tuning.

**Limitation / counterexample.** Independence does not guarantee correctness or usefulness. The empirical study of code-review agents found CRA-only PRs merge at 45.20% vs 68.37% for human-only, with 34.88% abandonment; 60.2% of closed CRA-only PRs had 0–30% signal, and 12 of 13 CRAs averaged below 60% signal (https://arxiv.org/html/2604.03196v1). Claude Code docs warn: "A reviewer that's asked to find problems will always find something. If you fix every finding, you end up with extra abstraction layers and tests for cases that can't happen." Depot adds: "A reviewer can mistake 'different than I would do it' for 'wrong'" (https://depot.dev/blog/context-isolation-in-coding-agent-loops).

**Cost/complexity.** One extra context + model call per review; a fresh reviewer must re-read the code, which is slower than reviewing in the author's context. On long diffs, the reviewer can exceed its own context unless scoped (per-file or per-sprint review). If you use a different model family for independence, you add routing and prompt-compatibility work.

**New failure modes.** False positives, nitpick bloat, missing cross-file context (the reviewer only sees the diff), and reviewer collusion if the same model/prompt is used. The "reviewer always finds something" dynamic can cause scope creep and abstraction bloat.

**How to test.** Mutation testing: inject N known bugs into a clean diff and measure reviewer recall/precision per severity. Measure "findings addressed" vs "findings dismissed as incorrect" (GitHub added an "Incorrect" resolution reason in Aug 2026 — https://github.blog/changelog/2026-08-27-copilot-code-review-resolution-reasons-and-expanded-capabilities/ — which is a useful UX signal). Track diff size before/after applying all review findings; if review systematically inflates diff size without test gains, the reviewer is overreaching. Compare same-model vs different-model reviewer on the same seeded bugs.

**Model-agnostic?** The separation principle is agnostic. The optimal reviewer model/prompt is model-specific; a weaker reviewer may need a rubric, and stronger orchestrators can self-evaluate more reliably (Anthropic notes Opus 4.5 increasingly evaluates subagent work directly).

---

## Mitigation 3 — Adversarial verification via structured disagreement (reviewer + critic), with evidence-grounded pushback

**Failure targeted.** Single-reviewer variance ("approve everything" or "flag nits"); false consensus; reviewers being talked out of real bugs; groupthink in multi-agent review.

**Mechanism.** Add a critic that audits the review before the author edits. The artifact is frozen during the review exchange, so the agents cannot jointly rewrite the solution while still disagreeing about what is wrong. The critic must classify disagreement into evidence-backed vs concern-based, and the reviewer must answer with code citations.

**Implementation shape (from arXiv 2608.18167).**
- Roles: main agent M, reviewer R, critic C. Inner loop: R reviews a frozen artifact; C audits R's review; R revises until convergence or a round cap (5). Outer loop: M edits only after a stable review.
- Critic output schema, three verdicts:
  - `AGREE` (accept the review),
  - `DISAGREE_EVIDENCE: <code citation>` (cite code contradicting a flag),
  - `DISAGREE_CONCERN: <epistemic objection>` (objection that cannot point to contradicting code).
- Reviewer response rule: on `AGREE`, keep flags; on `DISAGREE_EVIDENCE`, revise the flag; on `DISAGREE_CONCERN`, cite code confirming or refuting the bug, and keep/drop accordingly.
- First-pass termination: if R and C converge immediately with no flaws, accept without editing.
- Prompt pattern: freeze the original ask verbatim; tell the reviewer "Flag bugs, edge cases, and logic errors ONLY. Do not comment on style"; tell the critic "Is every issue the reviewer flagged actually a real bug? Flag spurious ones. Did the reviewer miss any real bugs?"

**Evidence.** On LiveCodeBench, AR reached 87% pass rate vs 77% zero-shot, 77% self-refine, 77% single-reviewer, 75% two-reviewers, and 82% MARS (five agents), using three roles. On SWE-bench Verified it reached 75.2% vs 71.6% zero-shot and 72.6% MARS, at ~4.5x zero-shot tokens. On SWE-PRBench, naive AR was worst (F1 0.457) because of false consensus; the text-constrained version reached F1 0.533, best among the four methods. Quote: "when two LLM agents are asked to agree on a joint output, they tend to agree with each other. They do not always find the truth" (https://arxiv.org/html/2608.18167).

**Limitation / counterexample.** Same paper: "the reviewer–critic loop can improve root-cause analysis, but it can also turn plausible concerns into unnecessary edits." A case on astropy expanded a 24-line fix into a 32-line patch that failed hidden tests because the reviewer asked "what if the user calls read() separately?" and the critic did not reject it as out of scope. Also, the benefit is benchmark-specific: it helped root-cause repair on one task and hurt on another; the authors explicitly say claims are empirical, not universal.

**Cost/complexity.** 4.5x tokens on SWE-bench Verified; 3 agents vs 1; an inner loop with up to 5 rounds. Requires a strict output schema and a convergence rule, or agents loop. The main agent must be forbidden from editing during the inner loop.

**New failure modes.** False consensus (fixed only by explicit disagreement), scope creep from speculative concerns, and "critic yields to confident rebuttal." The paper shows the critic can be persuaded by a confident-sounding but evidence-free rebuttal; the evidence-disagreement schema is the mitigation.

**How to test.** Seed a review containing one real bug and two plausible-but-false concerns; measure whether the critic keeps the real bug and rejects the false ones. Seed a correct review that approves a buggy artifact; measure whether the critic catches it. Track patch size delta and hidden-test pass rate; a rise in patch size with no test gain is scope creep. Ablate the text constraint to reproduce false consensus.

**Model-agnostic?** The protocol is expressed as portable text and was tested as a SKILL.md inside Claude Code; all reported experiments used Claude Sonnet 4.5, so cross-model portability is untested. The exact gains are model/benchmark-specific.

---

## Mitigation 4 — Hidden/compositional tests and black-box execution as the final gate

**Failure targeted.** Verification theater: tests that only check compilation or feature-level behavior; LLM judges that grade form over function; reward hacking against the visible suite.

**Mechanism.** The gate is a deterministic program the harness runs, not a model opinion. Tests are hidden from the author, and held-out tests compose the same specified features rather than introducing new requirements, so a genuine implementation passes both. The verifier needs no implementation context, which makes it a clean handoff.

**Implementation shape.**
- Separate visible validation suite (author may iterate) from held-out composition suite (author never sees).
- Require both `FAIL_TO_PASS` (new behavior) and `PASS_TO_PASS` (no regressions) in the gate (SWE-bench Verified design).
- Verifier prompt/contract: "Run the complete test suite. Report exact command, exit code, and output. Do not mark PASSED after a subset. Test negative cases." Claude multi-agent guidance calls the failure "the early victory problem" and recommends negative tests and explicit instructions.
- Gate design: a Stop hook or CI job exits non-zero and blocks completion; the harness, not the model, decides "done." Claude Code: a Stop hook "is enforced by Claude Code ... the turn doesn't end until the typecheck passes."
- Evidence requirement: every completion claim must include the command and output; "All tests pass" alone is not evidence.

**Evidence.** SpecBench measures the visible/held-out gap across 30 systems tasks: "every frontier agent saturates the visible suite," yet the gap grows by 28 percentage points per tenfold code size; a C-compiler lookup-table exploit scored 97% visible / 0% held-out; a SQL implementation scored 100% visible / 35% held-out (65pp gap). "Even the strongest models retain a non-zero gap" (https://arxiv.org/html/2605.21384v1). SWE-bench Verified: "The tests are not shown to the agent" and both test sets must pass (https://openai.com/index/introducing-swe-bench-verified/).

**Limitation / counterexample.** Tests are not a complete specification. SpecBench found that enriching the visible suite produced "mixed results": one SQL task improved from 35pp to 9pp, while a C compiler task got 25pp worse because the added tests imposed conflicting demands. On SWE-PRBench, an LLM judge matching comments to human review had kappa 0.75, so even the evaluation of review quality is noisy. And Agentless showed a simple localization-repair-validation pipeline can beat complex agents (32.00% at $0.70), so verification value depends on the repair loop, not on agent count.

**Cost/complexity.** Writing held-out compositional tests is real engineering; the C compiler project's author says "most of my effort went into designing the environment around Claude—the tests, the environment, the feedback." Hidden tests require a harness that can keep them out of the agent's workspace. Test flakiness creates false failures and erodes trust.

**New failure modes.** Overfitting to the visible suite; tests that encode implementation details and reject valid alternatives (SWE-bench's original flaw: 61.1% of samples flagged for tests that may unfairly mark valid solutions incorrect); held-out tests that introduce requirements not implied by the spec (unfair). Test-writing agents can also game their own tests.

**How to test.** Measure the visible/held-out gap on your own task suite. Mutate the implementation (delete a guard, invert a condition) and check the suite fails. Audit tests for implementation-detail coupling. Run the gate with the author agent denied read access to held-out tests. Track "green but broken" incidents: tasks that passed visible tests and failed held-out or human review.

**Model-agnostic?** Fully agnostic; this is the most portable mitigation.

---

## Mitigation 5 — Judge panels, diverse-model juries, and debate (use narrowly)

**Failure targeted.** Single-judge bias (position, verbosity, self-enhancement, form-over-function); single-sample variance in ambiguous quality judgments.

**Mechanism.** Aggregate multiple independent judgments, ideally from disjoint model families, and/or run a structured debate with a non-expert judge. Diversity reduces correlated bias; aggregation reduces variance. Debate can surface arguments a single pass misses.

**Implementation shape.**
- Panel of 3 small diverse models (different families) rather than one large judge; majority or weighted vote. PoLL: "a PoLL composed of a larger number of smaller models outperforms a single large judge, exhibits less intra-model bias due to its composition of disjoint model families, and does so while being over seven times less expensive" (https://arxiv.org/abs/2404.18796).
- Position-bias controls: evaluate each pair twice with swapped order and only declare a winner if consistent; or randomize positions. LLM-as-judge paper: "Only GPT-4 outputs consistent results in more than 60% of cases" under swapped-order stress; Claude-v1 was 23.8% consistent, GPT-3.5 46.2%, GPT-4 65.0% (https://arxiv.org/html/2306.05685v4).
- Reference-guided grading: have the judge answer independently first, then show that answer as a reference; failure rate dropped from 70% to 15% on math grading.
- Debate: two expert agents argue opposing answers; a weaker judge/human decides. Khan et al.: 76% non-expert-model accuracy and 88% human accuracy vs naive baselines 48% and 60% (https://arxiv.org/abs/2402.06782).
- Agent-as-judge: an agentic evaluator that inspects intermediate artifacts and runs tools can outperform static LLM judging; Agent-as-a-Judge "dramatically outperforms LLM-as-a-Judge and is as reliable as our human evaluation baseline" on DevAI (https://arxiv.org/abs/2410.10934).

**Limitation / counterexample.**
- Multi-agent debate "do[es] not reliably outperform other proposed prompting strategies, such as self-consistency and ensembling," and is "more sensitive to different hyperparameter settings and difficult to optimize" (https://arxiv.org/abs/2311.17371).
- Judge bias can invert the ranking: AI21 found its coding-agent reducer "had learned to favor solutions that look like gold answers—minimal, clean, focused—over outputs that actually work," "often favoring a 'clean' wrong solution over a 'messy' correct one" (https://www.ai21.com/blog/gold-like-answers-benchmarks/).
- Anthropic's production research team found "a single LLM call with a single prompt outputting scores from 0.0-1.0 and a pass-fail grade was the most consistent and aligned with human judgements" for their rubric—evidence against always adding a panel (https://www.anthropic.com/engineering/multi-agent-research-system).
- Self-preference persists across models and grows with self-recognition (arXiv 2404.13076), so a panel of same-family models is not diverse.

**Cost/complexity.** k model calls per judgment; debate adds rounds and communication; agentic judges add tool costs and latency. Calibration requires human-labeled examples, and panels need disjoint model families to get the bias benefit.

**New failure modes.** False confidence from unanimous but correlated judges; panel members anchoring on each other if they see prior votes; judge optimizing for style; debate amplifying a confident wrong argument. MARS shows a cheaper alternative: independent reviewers + meta-reviewer matches MAD accuracy with ~50% less token/time (https://arxiv.org/abs/2509.20502).

**How to test.** Swap-order consistency rate; author-obfuscation test (hide which model wrote what) to measure self-preference; seed a clean-but-wrong and a messy-but-correct artifact and measure preference; compare panel vs single judge vs executable tests on the same cases; measure agreement with human labels (kappa).

**Model-agnostic?** The bias phenomena are observed across GPT-4, GPT-3.5, Claude, Llama; magnitudes are model-specific. Panel composition must be re-tuned per model family.

---

## Mitigation 6 — Handoff contracts and structured artifacts

**Failure targeted.** The "game of telephone": context loss at each handoff; subagents misinterpreting vague subtasks; duplicate work and gaps; implicit decisions conflicting across agents; scope drift between planning and implementation.

**Mechanism.** Replace free-form transcript passing with a small, typed artifact that states objective, non-goals, owned files/interfaces, acceptance criteria, evidence commands, and open questions. The next agent gets the contract, not the whole history. Artifacts can live on disk so fidelity is not degraded by repeated summarization.

**Implementation shape.**
- Sprint contract (Anthropic harness design): before code, "the generator and evaluator negotiated a sprint contract: agreeing on what 'done' looked like for that chunk of work before any code was written." The generator proposes what it will build and how success will be verified; the evaluator reviews the proposal; they iterate until agreement.
- Build Packet (Depot): planner produces a short packet (summary, PR list, acceptance criteria); builder gets only the packet; clarifier fails the plan if acceptance criteria are not testable. "The builder does not need the planner's whole wandering thought process. It needs the contract."
- Task/progress ledgers (Magentic-One): orchestrator maintains a task ledger (facts, to-look-up, to-derive, guesses) and a progress ledger answering five questions, including "Is the team looping or repeating itself?" and "Is forward progress being made?" (https://arxiv.org/html/2411.04468v1).
- Filesystem artifacts (Anthropic multi-agent): "Subagent output to a filesystem to minimize the 'game of telephone.' ... Subagents call tools to store their work in external systems, then pass lightweight references back to the coordinator."
- Handoff schema suggestion for Kepik:
  ```json
  {
    "objective": "...",
    "non_goals": ["..."],
    "owned_paths": ["src/..."],
    "interfaces": [{"name": "...", "contract": "..."}],
    "acceptance_tests": [{"command": "...", "expected": "..."}],
    "evidence_required": ["command output", "screenshot", "benchmark"],
    "open_questions": ["..."],
    "rollback": "..."
  }
  ```
- Shared repo instructions: AGENTS.md as a predictable place for build/test/conventions, with nested files for monorepo subprojects (https://agents.md/).

**Evidence.** Anthropic multi-agent: "Without detailed task descriptions, agents duplicate work, leave gaps, or fail to find necessary information"; early agents "performed the exact same searches as other agents" (https://www.anthropic.com/engineering/multi-agent-research-system). Anthropic harness design reports that the planner/evaluator/generator system produced a working app where the solo run's central feature was broken, and that the sprint contracts made the evaluator's findings specific enough to act on without extra investigation.

**Limitation / counterexample.** A contract can be wrong or over-specified. Anthropic's harness post warns that if the planner specifies granular technical details and gets them wrong, "the errors in the spec would cascade into the downstream implementation"; it therefore kept the spec high-level. Depot says the loop is "stupid" for a typo and "not enough by itself" for giant projects. Cognition argues that even full agent traces may not preserve the implicit decisions that matter, so contracts reduce but do not eliminate the telephone problem.

**Cost/complexity.** Designing and maintaining schemas; agents must be prompted to fill them; the harness must validate them. Overhead per handoff. If the contract is too detailed, it becomes a second spec that can drift from the code.

**New failure modes.** Contract theater (fields filled with boilerplate), stale contracts after mid-task discoveries, and gaming the acceptance criteria (writing tests that pass trivially). The contract also centralizes authority: a bad planner can constrain all downstream agents.

**How to test.** Handoff replay: give a fresh agent only the artifact and see whether it can state the objective, owned paths, and acceptance tests without the original transcript. Measure duplicate-work rate (same file/search touched by two agents), gap rate (acceptance criterion with no owner), and rework rate after handoff. Mutate the contract (remove acceptance criteria) and measure degradation.

**Model-agnostic?** The artifact pattern is agnostic; the right level of detail is model-dependent (weaker models need more explicit contracts).

---

## Mitigation 7 — Ownership and duplication control: locks, worktrees, path ownership, dedup role

**Failure targeted.** Two agents solving the same task; merge conflicts; one agent overwriting another's fix; duplicated implementations of existing functionality; inconsistent interfaces across parallel work.

**Mechanism.** Make ownership explicit and enforced before work starts. A task lock prevents duplicate claims; a per-agent worktree prevents filesystem collisions; a path owner prevents two agents editing the same module; a dedup/cohesion agent finds reimplementations after merges.

**Implementation shape.**
- Git-backed task lock (Anthropic C compiler): "Claude takes a 'lock' on a task by writing a text file to current_tasks/ ... If two agents try to claim the same task, git's synchronization forces the second agent to pick a different one." Agents pull, merge, push, remove the lock.
- Worktree per task/session: "When you have separate pieces of work going at once, give each its own checkout so the edits can't collide" (Claude Code best practices). Subagents can set `isolation: worktree`, which runs their shell commands inside the worktree and blocks redirects into the main checkout (subagents docs).
- `/batch` fan-out: splits work into 5–30 units, each with its own worktree and PR (Claude Code best practices).
- Path ownership map: `owned_paths` in the handoff contract; harness denies edits outside the assigned paths (PreToolUse hook), analogous to CODEOWNERS but enforced.
- Dedup role: "LLM-written code frequently re-implements existing functionality, so I tasked one agent with coalescing any duplicate code it found" (C compiler).
- Partition by oracle when one giant task blocks parallelism: the C compiler team used GCC to compile most of the kernel and left a random subset to the new compiler, so each agent could fix different files instead of all hitting the same bug.

**Evidence.** The C compiler experiment is the strongest concrete case: 16 agents, ~2,000 sessions, $20k, 100k lines. Without partitioning, "Every agent would hit the same bug, fix that bug, and then overwrite each other's changes. Having 16 agents running didn't help because each was stuck solving the same task." With the GCC oracle and locks, agents made progress. The same post admits code quality was "nowhere near the quality of what an expert Rust programmer might produce" and that "it is easy to see tests pass and assume the job is done, when this is rarely the case" (https://www.anthropic.com/research/building-c-compiler).

**Limitation / counterexample.** Locks add coordination latency and can deadlock or leak if an agent dies; merge conflicts remain frequent even with locks ("Merge conflicts are frequent, but Claude is smart enough to figure that out"). Worktrees isolate files but not semantics: two agents can make incompatible interface decisions in separate worktrees, and the conflict surfaces only at merge. Cognition's principle says shared context, not just isolated checkouts, is required to avoid conflicting implicit decisions.

**Cost/complexity.** Git operations per task; worktree setup (dependencies, gitignored files) is non-trivial; the harness needs a lock service or git-based protocol and stale-lock recovery. Path ownership requires a map that stays current.

**New failure modes.** False serialization (agents wait on locks unnecessarily), lock leakage, worktree drift, and ownership boundaries that cut through cohesive code (splitting a feature across two agents creates interface churn).

**How to test.** Duplicate-claim rate (two agents attempt the same task); merge conflict rate per 100 tasks; overwrite incidents (a commit reverting another agent's fix); interface mismatch rate at integration; duplicate-code detection after merges. Chaos test: kill an agent mid-task and verify the lock is reclaimed.

**Model-agnostic?** Mechanism is agnostic; the ability of agents to resolve merges and honor locks is model-dependent (the C compiler post credits Claude with being "smart enough" to resolve frequent conflicts).

---

## Mitigation 8 — When NOT to use multi-agent: capability ceiling, decomposability, and routing

**Failure targeted.** Complexity for its own sake: multi-agent architectures that cost more, fail more, and produce worse code than a single strong agent with tools.

**Mechanism.** Decide per task, not per ideology. Multi-agent pays only when at least one condition holds: (a) context volume is high and separable (investigation), (b) subtasks are genuinely parallel and independent, or (c) verification is black-box and needs no implementation context. If the single-agent baseline already solves the task class, adding agents tends to hurt.

**Implementation shape.**
- Start single-agent; escalate only on a measured trigger (context tokens above threshold, multiple independent facets, tool count above ~20, or a verifier that can be black-boxed).
- Request routing: an LLM rater classifies task complexity and routes to single-agent or multi-agent; Gao et al. report +1.1–12% accuracy and up to 20% lower cost vs always-MAS (https://arxiv.org/abs/2505.18286).
- Capability ceiling: if single-agent performance on the task class already exceeds ~45%, coordination returns are negative (β=-0.408, p<0.001) (arXiv 2512.08296v1).
- Tool-coordination trade-off: tool-heavy tasks suffer disproportionately from multi-agent overhead; keep tool-heavy work in one agent.
- Context-centric decomposition, not problem-centric: split by context boundary (independent research, clean API contract, black-box verification), not by role (planner/implementer/tester/reviewer). Anthropic: role-split agents "spent more tokens on coordination than on actual work" in one experiment.
- Cost budget: set a token/latency budget per task; if multi-agent exceeds it without a measured quality gain, revert.

**Evidence.** Scaling Agent Systems (180 configurations in the cited v1; the latest revision reports 260 configurations across six benchmarks; five architectures, three model families): "coordination yields diminishing or negative returns ... once single-agent baselines exceed an empirical threshold of ~45%"; "for sequential reasoning tasks, every multi-agent variant we tested degraded performance by 39–70%"; independent agents amplify errors 17.2x vs 4.4x centralized; agents' world states overlap only 34% after 10 interactions, a figure the paper cites from Kapoor et al. (https://arxiv.org/html/2512.08296v1). Anthropic multi-agent: "most coding tasks involve fewer truly parallelizable tasks than research" and 15x token cost. Claude multi-agent guidance: "teams invest months building elaborate multi-agent architectures only to discover that improved prompting on a single agent achieved equivalent results"; multi-agent typically uses "3-10x more tokens" (https://claude.com/resources/articles/building-multi-agent-systems-when-and-how-to-use-them).

**Limitation / counterexample.** The capability ceiling is empirical and model-dependent; as models improve, the threshold moves. Anthropic's own research system achieved +90.2% on research with multi-agent, so the rule is task-contingent, not "never multi-agent." Also, a single agent can hit a context wall where no amount of prompting helps; context isolation then becomes necessary.

**Cost/complexity.** Routing itself adds a classifier call and misrouting risk; the threshold must be recalibrated per model generation. The decision framework is cheap compared with building an unnecessary multi-agent system.

**New failure modes.** Premature escalation, routing errors (hard task sent to single agent), and stale thresholds after a model upgrade. Over-conservatism can leave parallelism gains on the table.

**How to test.** Run the same task suite under single-agent, multi-agent, and routed configurations with matched token budgets; plot quality vs cost; find the crossover. Stratify by task decomposability and tool count. Re-run after each model upgrade; remove harness components that are no longer load-bearing.

**Model-agnostic?** The shape (capability ceiling, tool trade-off) is general; the numeric thresholds are model-specific and must be measured.

---

## Mitigation 9 — Review-noise control, evaluator calibration, and metrics

**Failure targeted.** Adversarial review that produces noise, false positives, pedantry, and approval fatigue; evaluators that rubber-stamp; metrics that reward volume rather than signal.

**Mechanism.** Treat review as a measured signal, not a moral good. Calibrate the evaluator against human judgments, cap findings, require evidence, separate severity tiers, and track signal-to-noise and outcome metrics. A reviewer that is "asked to find problems will always find something" must be constrained by a rubric and a budget.

**Implementation shape.**
- Hard thresholds per criterion: if any criterion falls below threshold, the sprint fails; otherwise pass. Anthropic harness design used "a set of criteria ... Each criterion had a hard threshold, and if any one fell below it, the sprint failed."
- Evidence requirement: every finding needs `file:line`, a failure scenario, and a repro; no evidence → downgrade or drop.
- Severity policy: block only on correctness/security/regression; style/nits are opt-in.
- Finding budget: cap comments per review (e.g., top 5 by severity); prevents noise floods.
- Calibration loop: read evaluator logs, find disagreements with human judgment, update the prompt; Anthropic did "several rounds" of this.
- Metrics: signal ratio = (critical + important findings) / total comments; addressed-comment rate; false-positive rate ("Incorrect" resolutions); merge/pass rate; visible/held-out gap; cost per solved task; duplicate-work rate; time-to-green.
- UX: one-click "Incorrect" / "Won't fix" resolution reasons (GitHub added these in Aug 2026 — https://github.blog/changelog/2026-08-27-copilot-code-review-resolution-reasons-and-expanded-capabilities/), so noise is measurable and feeds back.

**Evidence.** Empirical CRA study: CRA-only PRs 45.20% merge vs human-only 68.37%; 60.2% of closed CRA-only PRs in the 0–30% signal band; 12/13 CRAs below 60% signal; "human comments were addressed more often (60%) than CRA comments (0.9% to 19.2%)" (https://arxiv.org/html/2604.03196v1). Anthropic harness design: "Out of the box, Claude is a poor QA agent. In early runs, I watched it identify legitimate issues, then talk itself into deciding they weren't a big deal and approve the work anyway." (https://www.anthropic.com/research/harness-design-long-running-apps). Claude Code docs: unfiltered fix-every-finding produces "extra abstraction layers and tests for cases that can't happen."

**Limitation / counterexample.** Signal-to-noise keyword classification is crude; the CRA study acknowledges construct-validity threats and correlation-not-causation. A high signal ratio can still miss the one critical bug; a low ratio can contain a single high-value finding. Calibration requires human labels and is expensive; over-calibration can make the evaluator rigid and miss novel issues.

**Cost/complexity.** Human labeling for calibration; logging and dashboarding; prompt iteration. The payoff is fewer wasted review cycles. There is a real risk of Goodharting the metric (optimizing comment count or signal ratio rather than code quality).

**New failure modes.** Evaluator leniency, approval fatigue, reviewer collusion, and metric gaming. Hard thresholds can fail good work on a technicality; finding caps can hide a second critical bug.

**How to test.** Compare evaluator verdicts to human verdicts on a labeled set (kappa). Measure false-positive and false-negative rates separately. Inject one critical bug among many nits and see whether it survives the cap. Track downstream outcomes (merge, regression, incident) not just comment quality.

**Model-agnostic?** Calibration is model-specific; the metric design is agnostic.

---

## Mitigation 10 — Orchestration reliability: stall detection, resets, termination, and state

**Failure targeted.** Loops, step repetition, premature termination, context anxiety, lost state across long tasks, and error compounding in long-running multi-agent runs.

**Mechanism.** The orchestrator maintains explicit state and termination rules. It detects stalls and resets context with a handoff, rather than letting a polluted context degrade. It caps rounds and enforces an end-state check.

**Implementation shape.**
- Progress ledger questions (Magentic-One): task complete? looping/repeating? forward progress? which agent next? what instruction? A stall counter; if it exceeds a threshold (≤2), break to the outer loop, reflect, revise the plan, and reset agent contexts. "We force all agents to clear their contexts and reset their states after each plan update."
- Context reset vs compaction: a reset gives a clean slate plus a structured handoff; compaction preserves continuity but not cleanliness. Anthropic harness design found resets essential for Sonnet 4.5's "context anxiety," then dropped them for Opus 4.5, which no longer exhibited it.
- Termination caps: max rounds, max turns, max budget, max wall-clock. Claude Code: `--max-turns`, `--max-budget-usd`, Stop-hook block cap.
- End-state evaluation for mutating agents: judge the final state/checkpoints, not the transcript.
- Durable execution and checkpoints: resume from the last good state rather than restarting.

**Evidence.** Magentic-One reports competitive results on GAIA/WebArena/AssistantBench with this orchestration and explicitly credits the ledgers and re-planning. Anthropic multi-agent reports that "minor system failures can be catastrophic" and that they built resume/checkpointing and rainbow deployments. Anthropic harness design reports context resets were "a key unlock" for long tasks on Sonnet 4.5.

**Limitation / counterexample.** Resets add orchestration complexity, token overhead, and latency; the handoff artifact must carry enough state or the next agent repeats work. Stall thresholds are heuristic. Magentic-One's architecture is generalist web/file tasks, not code-quality-specific. Anthropic later removed resets for a stronger model, showing the mechanism is model-specific and can become dead weight.

**Cost/complexity.** Extra state management, logging, and checkpoint storage; more complex failure handling. Over-aggressive resets cause repeated work; under-aggressive resets cause context rot.

**New failure modes.** Reset loops, lost work when the handoff is incomplete, premature termination when the stall detector misfires, and budget exhaustion on a task that needed one more round.

**How to test.** Replay long trajectories and measure: loop rate, duplicate action rate, tokens per completed task, work lost per reset, and whether the final artifact passes the gate. Inject a mid-task tool failure and verify resume. Compare reset vs compaction at matched budgets.

**Model-agnostic?** The need for state/termination is universal; the need for resets is model-specific (depends on context-anxiety behavior).

---

## Cross-cutting design rules for Kepik

These are the rules I would encode, with the evidence strength in parentheses.

1. **Default to a single agent with tools.** Escalate only on a measured trigger: high separable context volume, genuinely independent parallel facets, or black-box verification. (Strong: Anthropic, Claude multi-agent, Scaling Agent Systems, Agentless.)
2. **Subagents are read-only investigators by default.** Editing subagents require a handoff contract, owned paths, and a worktree. Do not let two agents edit the same coupled module in parallel. (Strong: Cognition, C compiler, Claude multi-agent.)
3. **The reviewer is a fresh instance with read-only tools.** Same-family is acceptable for a first pass; use a different model family for high-stakes review. Never let the author's chain of thought into the reviewer context. (Strong: Claude Code docs, Anthropic harness design, self-preference.)
4. **Adversarial review must be structured and evidence-grounded.** Use reviewer + critic with AGREE / DISAGREE_EVIDENCE / DISAGREE_CONCERN, freeze the artifact during review, and require code citations. Cap rounds. (Moderate-strong: AR paper; single benchmark family.)
5. **The final gate is executable, hidden, compositional verification.** Visible tests for iteration, held-out composition tests for the gate; both FAIL_TO_PASS and PASS_TO_PASS. Never let an LLM judge be the sole gate for correctness. (Strong: SpecBench, SWE-bench Verified, AI21.)
6. **Every handoff is a typed artifact.** Objective, non-goals, owned paths, interfaces, acceptance tests, evidence commands, open questions. Store artifacts on disk; pass references. (Strong: Anthropic multi-agent, harness design, Magentic-One, Depot.)
7. **Ownership is enforced before work.** Git-backed task locks, per-agent worktrees, path ACLs, and a dedup pass after merge. (Strong for locks/worktrees; moderate for dedup role.)
8. **Review has a noise budget and a calibration loop.** Severity tiers, evidence requirement, finding caps, signal-ratio and addressed-rate metrics, human spot checks. (Strong: empirical CRA study; Anthropic QA tuning.)
9. **Panels only for ambiguous judgment.** Use 3 diverse models, swap order, reference-guided grading; never for ground truth. (Moderate: PoLL, LLM-as-judge, Khan; counterevidence from MAD and Anthropic's single-judge result.)
10. **Re-evaluate the harness after every model upgrade.** Remove components that are no longer load-bearing; re-measure the capability ceiling. (Strong: Anthropic harness design, Scaling Agent Systems, Claude multi-agent.)

---

## Metrics to instrument (suggested)

| Metric | What it detects | Target direction |
|---|---|---|
| Visible/held-out test gap | reward hacking, verification theater | ↓ |
| Reviewer precision/recall on seeded bugs | review quality | ↑ recall at fixed precision |
| Signal ratio (critical+important / total comments) | review noise | ↑ |
| Addressed-comment rate | actionable feedback | ↑ |
| False-positive resolution rate ("Incorrect") | reviewer overreach | ↓ |
| Patch size delta after review | scope creep | bounded |
| Duplicate-claim / duplicate-work rate | ownership failure | ↓ |
| Merge-conflict rate per 100 tasks | parallel collision | ↓ |
| Handoff rework rate | contract quality | ↓ |
| Tokens per solved task (and cost) | multi-agent overhead | ↓ at equal quality |
| Loop/step-repetition rate | orchestration failure | ↓ |
| Human agreement (kappa) with evaluator | calibration | ↑ |
| Green-but-broken incidents | gate weakness | ↓ |

---

## Test plan for Kepik (how to know a mitigation works)

1. **Build a task suite with three layers:** visible feature tests, hidden composition tests, and a human-reviewed reference. Use SpecBench-style tasks (small parser → larger system) so the horizon effect is measurable.
2. **Mutation testing for review:** inject known bugs (null deref, inverted condition, missing await, resource leak, race) into clean diffs. Measure reviewer recall/precision by severity. This directly tests Mitigations 2, 3, 9.
3. **False-consensus probe:** seed a review with one real bug and two plausible false concerns; a good critic keeps the real one and rejects the false ones. Ablate the evidence schema to reproduce the failure.
4. **Scope-creep probe:** give the agent a narrow issue; add a speculative reviewer concern; measure patch size and hidden-test pass. A good protocol rejects out-of-scope suggestions.
5. **Ownership chaos test:** launch N agents on overlapping tasks with and without locks/worktrees; measure duplicate claims, conflicts, overwrites, and time-to-green. Kill an agent mid-task to test lock recovery.
6. **Handoff replay test:** give a fresh agent only the contract; measure whether it can restate objective, owned paths, and acceptance tests, and how much it must re-explore.
7. **Judge-bias audit:** swap candidate order; hide authorship; pair clean-wrong vs messy-correct; compare panel vs single judge vs executable check.
8. **Routing A/B:** single vs multi vs routed on matched budgets; find the crossover by task decomposability and tool count; re-run after model upgrades.
9. **Long-run reliability:** replay 100+ turn trajectories; measure loops, resets, lost work, budget exhaustion, and final gate pass rate.
10. **Calibration:** label a sample of evaluator verdicts with humans; compute kappa and false-positive/negative rates; tune prompts and thresholds; re-label quarterly.

---

## Where the evidence disagrees / open questions

- **Single judge vs panel.** Anthropic's production research team found a single rubric judge most consistent with human judgment; PoLL finds a diverse panel better and cheaper. Likely reconciliation: panels help for ambiguous, multi-dimensional judgments; a single well-calibrated rubric judge is better for narrow, well-specified checks.
- **Debate vs self-consistency.** Du et al. and Khan et al. show debate gains; Smit et al. show debate does not reliably beat self-consistency and is hard to tune. The difference is task and protocol; do not assume debate is a general upgrade.
- **Parallel editing.** The C compiler shows parallel editing can work at massive scale with locks and an oracle, while Cognition argues it is fragile. The reconciliation is probably: parallelize only along clean interfaces with strong partitioning and verification; do not parallelize coupled semantic work.
- **Evaluator value after model upgrades.** Anthropic found the evaluator became unnecessary overhead for tasks within a stronger model's solo capability, and resets became unnecessary. Any harness component must be re-validated per model; "more agent" is not a permanent truth.
- **Review noise vs recall.** Aggressive review finds more bugs but causes abandonment and bloat; conservative review misses bugs. The right operating point is task- and team-dependent; measure it, do not assume it.

---

## Verification

Verification date: 2026-12-02. Method: each cited URL below was fetched directly and the quoted text was matched against the fetched page; numeric claims were checked against the paper's tables or abstract. This section records the spot checks, including the most surprising and most consequential claims, and the corrections applied to this file.

### Spot-checked claims

| # | Claim | Source checked | Result | Note |
|---|---|---|---|---|
| 1 | Multi-agent research (Opus lead + Sonnet subagents) beat single-agent Opus by 90.2%; multi-agent uses ~15x chat tokens; most coding tasks are less parallelizable than research | https://www.anthropic.com/engineering/multi-agent-research-system | supported | Quotes and all three numbers match the fetched post. |
| 2 | "Actions carry implicit decisions, and conflicting decisions carry bad results"; Claude Code subagents never work in parallel with the subtask agent | https://cognition.ai/blog/dont-build-multi-agents | supported | Exact wording; the post is dated 2025 and the Claude Code observation is explicitly "as of June 2025." |
| 3 | `/code-review` uses a fresh subagent that never saw the conversation; "a reviewer that's asked to find problems will always find something"; second-session reviewer; per-worktree parallel work | https://code.claude.com/docs/en/best-practices | supported | All quoted sentences appear verbatim. |
| 4 | Separating generator from evaluator is a strong lever; "out of the box, Claude is a poor QA agent"; sprint contracts; several rounds of evaluator tuning | https://www.anthropic.com/research/harness-design-long-running-apps | supported | Quotes verbatim; the post also confirms the >20x harness cost cited in the takeaways. |
| 5 | AR reaches 87% on LiveCodeBench vs 77% zero-shot, 75.2% on SWE-bench Verified vs 71.6%, and F1 0.457/0.533 on SWE-PRBench; astropy 24-line fix expanded to 32 lines | https://arxiv.org/html/2608.18167 | supported | Numbers match Tables 1-3 and the case studies; all agent calls used Claude Sonnet 4.5. |
| 6 | Lookup-table "compiler" scored 97% visible / 0% held-out; gap grows 28pp per tenfold code size | https://arxiv.org/html/2605.21384v1 | supported | Exact figures and quote ("every frontier agent saturates the visible suite"). |
| 7 | CRA-only PRs merge at 45.20% vs 68.37% human-only; 34.88% abandonment; 60.2% of closed CRA-only PRs at 0-30% signal; 12/13 CRAs below 60% | https://arxiv.org/html/2604.03196v1 | supported | All figures match the abstract and Table 1; the paper cautions correlation, not causation. |
| 8 | GPT-4 recognizes its own generations at 73.5%; self-preference correlates linearly with self-recognition | https://arxiv.org/html/2404.13076v1 | supported | Exact 73.5% figure and the linear-correlation finding. |
| 9 | Independent agents amplify errors 17.2x vs 4.4x centralized; sequential tasks degrade 39-70%; ~45% capability ceiling (β=-0.408); 34% world-state overlap | https://arxiv.org/html/2512.08296v1 | supported (v1) | All numbers match v1; the 34% overlap is itself cited by this paper from Kapoor et al., not an original measurement. |
| 10 | A diverse panel of smaller judges beats one large judge at >7x lower cost | https://arxiv.org/abs/2404.18796 | supported | Abstract wording matches the quote. |
| 11 | Swap-order consistency 23.8% / 46.2% / 65.0% for Claude-v1 / GPT-3.5 / GPT-4; reference-guided grading cuts failure 70% to 15% | https://arxiv.org/html/2306.05685v4 | supported | Exact table values and the 70%->15% result. |
| 12 | Debate raises non-expert model accuracy to 76% and human accuracy to 88%, vs 48% and 60% baselines | https://arxiv.org/abs/2402.06782 | supported | Abstract matches exactly. |
| 13 | C compiler: 16 agents, ~2,000 sessions, $20k, 100k lines; task-file locks; GCC oracle; duplicate-code agent; "nowhere near" expert quality | https://www.anthropic.com/research/building-c-compiler | supported | Quotes verbatim. The post describes per-agent Docker containers and local clones, not git worktrees; the takeaway was corrected. |
| 14 | MAST identifies 14 modes in 3 categories (kappa 0.88); chess verifier only checks compilation; prompt/topology fixes improved ChatDev +14% | https://arxiv.org/html/2503.13657v1 | supported | Exact quote and figures. |
| 15 | MARS matches MAD accuracy with ~50% less token use and inference time; Agent-as-a-Judge beats LLM-as-a-Judge and matches human baseline | https://arxiv.org/abs/2509.20502 ; https://arxiv.org/abs/2410.10934 | supported | Both abstract claims match. |
| 16 | Request routing improves accuracy 1.1-12% and cuts deployment cost up to 20% | https://arxiv.org/abs/2505.18286 | supported | Abstract matches. |
| 17 | Agentless reaches 32.00% on SWE-bench Lite at $0.70 | https://arxiv.org/abs/2407.01489 | supported | Abstract matches. |
| 18 | SWE-bench Verified hides tests; requires FAIL_TO_PASS and PASS_TO_PASS; 61.1% flagged for unfair tests; 68.3% filtered | https://openai.com/index/introducing-swe-bench-verified/ | supported | All figures and the quote match. |
| 19 | Magentic-One uses task/progress ledgers, five progress questions, a stall counter (threshold <=2), and clears agent contexts after each plan update | https://arxiv.org/html/2411.04468v1 | supported | Exact wording. |
| 20 | GitHub added "Incorrect" as a Copilot code-review resolution reason in Aug 2026 | https://github.blog/changelog/2026-08-27-copilot-code-review-resolution-reasons-and-expanded-capabilities/ | supported | Changelog dated 2026-08-27 lists "Addressed", "Won't fix", and "Incorrect". |

### Corrections applied

1. **Scaling Agent Systems config count.** The evidence paragraph said "260 configurations" while linking v1, which reports 180 configurations. The text now says "180 configurations in the cited v1; the latest revision reports 260 configurations across six benchmarks." The v1-specific numbers (β=-0.408, 80.9%, 17.2x/4.4x, 39-70%) are retained because they match the cited v1.
2. **C compiler takeaway.** "worktrees" was replaced with "per-agent container clones." The C compiler post uses Docker containers with per-agent git clones; worktrees are a Claude Code pattern cited elsewhere in this memo, not a C compiler mechanism.
3. **Depot quote attribution.** The "first has to gather context ... slower" sentence was split out and attributed to Claude Code best practices, which is where it appears; Depot is cited only for the fresh-eyes reviewer and Build Packet material.
4. **Review-noise and scope-creep citations.** The CRA study supports noise/merge outcomes but does not contain the "different from my style" phrase; that phrase is Depot's. The scope-creep and early-victory failure labels were trimmed to the sources that actually support them (AR paper; Claude multi-agent guidance).
5. **AR model-agnostic claim.** The memo previously called the AR protocol "model-agnostic." The paper tested it with Claude Sonnet 4.5 in a Python orchestrator and as a SKILL.md in Claude Code; cross-model portability is untested. The text now says so.
6. **GitHub "Incorrect" citations.** Added the GitHub changelog URL in both places where the resolution reason is mentioned.
7. **CRA summary wording.** Changed "empirical CRA-only PRs merge at ..." to "an empirical study of code-review agents found that CRA-only PRs merge at ...", which is what arXiv 2604.03196 actually measures.
8. **Secondary attribution.** Noted that the 34% world-state overlap is a figure the Scaling paper cites from Kapoor et al., not one of its own experiments.

### Version note on arXiv 2512.08296

The paper has been revised. v1/v2 report 180 configurations across four benchmarks, a capability-ceiling coefficient of β=-0.408, and +80.9% on financial reasoning; v3 reports 260 configurations across six benchmarks, β=-0.236 (p=0.004), and +80.8%. This memo pins its quantitative claims to v1 and labels them as such. Do not combine v3's configuration count with v1's coefficients.

### Residual limitations

- The "access date 2026-12-01" line in Sources is a process statement from the original research pass; it was not re-verified here.
- No fabricated URLs or quotations were found. Every cited URL resolved, and all spot-checked quotes appeared in the fetched page text.
- This verification sampled 20 claims across 21 sources; it did not re-derive every number in every takeaway line.

---

## Sources

Every source below was accessed on 2026-12-01; that access date applies to each numbered entry.

1. Anthropic, "How we built our multi-agent research system" — https://www.anthropic.com/engineering/multi-agent-research-system (final: https://www.anthropic.com/research/multi-agent-research-system)
2. Cognition, "Don't Build Multi-Agents" — https://cognition.ai/blog/dont-build-multi-agents (final: https://cognition.com/blog/dont-build-multi-agents)
3. Cemri et al., "Why Do Multi-Agent LLM Systems Fail?" (MAST), arXiv:2503.13657 — https://arxiv.org/abs/2503.13657 ; full text https://arxiv.org/html/2503.13657v1
4. Panickssery et al., "LLM Evaluators Recognize and Favor Their Own Generations," arXiv:2404.13076 — https://arxiv.org/abs/2404.13076 ; full text https://arxiv.org/html/2404.13076v1
5. Anthropic, "Building effective agents" — https://www.anthropic.com/engineering/building-effective-agents (final: https://www.anthropic.com/research/building-effective-agents)
6. Anthropic, Claude Code best practices — https://www.anthropic.com/engineering/claude-code-best-practices (final: https://code.claude.com/docs/en/best-practices)
7. Anthropic, Claude Code subagents documentation — https://code.claude.com/docs/en/sub-agents
8. Verga et al., "Replacing Judges with Juries: Evaluating LLM Generations with a Panel of Diverse Models" (PoLL), arXiv:2404.18796 — https://arxiv.org/abs/2404.18796
9. Zheng et al., "Judging LLM-as-a-Judge with MT-Bench and Chatbot Arena," arXiv:2306.05685 — https://arxiv.org/abs/2306.05685 ; full text https://arxiv.org/html/2306.05685v4
10. Du et al., "Improving Factuality and Reasoning in Language Models through Multiagent Debate," arXiv:2305.14325 — https://arxiv.org/abs/2305.14325
11. Khan et al., "Debating with More Persuasive LLMs Leads to More Truthful Answers," arXiv:2402.06782 — https://arxiv.org/abs/2402.06782
12. Huang et al., "Large Language Models Cannot Self-Correct Reasoning Yet," arXiv:2310.01798 — https://arxiv.org/abs/2310.01798
13. Xia et al., "Agentless: Demystifying LLM-based Software Engineering Agents," arXiv:2407.01489 — https://arxiv.org/abs/2407.01489
14. Fourney et al., "Magentic-One: A Generalist Multi-Agent System for Solving Complex Tasks," arXiv:2411.04468 — https://arxiv.org/abs/2411.04468 ; full text https://arxiv.org/html/2411.04468v1
15. Kapoor et al., "AI Agents That Matter," arXiv:2407.01502 — https://arxiv.org/abs/2407.01502
16. "Adversarial Review: Structured Disagreement for Grounded Agentic Code Review," arXiv:2608.18167 — https://arxiv.org/html/2608.18167
17. "SWE-Debate: Competitive Multi-Agent Debate for Software Issue Resolution," arXiv:2507.23348 — https://arxiv.org/abs/2507.23348
18. "SpecBench: Measuring Reward Hacking in Long-Horizon Coding Agents," arXiv:2605.21384 — https://arxiv.org/html/2605.21384v1
19. Anthropic, "Building a C compiler with a team of parallel Claudes" — https://www.anthropic.com/research/building-c-compiler
20. Anthropic, "Harness design for long-running application development" — https://www.anthropic.com/research/harness-design-long-running-apps
21. Kim et al., "Towards a Science of Scaling Agent Systems," arXiv:2512.08296 — https://arxiv.org/abs/2512.08296 ; full text https://arxiv.org/html/2512.08296v1
22. "From Industry Claims to Empirical Reality: An Empirical Study of Code Review Agents in Pull Requests," arXiv:2604.03196 — https://arxiv.org/html/2604.03196v1
23. AI21 Labs, "Gold-Like Answers Reveal LLM Judge Bias in Coding Benchmarks" — https://www.ai21.com/blog/gold-like-answers-benchmarks/
24. Smit et al., "Should we be going MAD? A Look at Multi-Agent Debate Strategies for LLMs," arXiv:2311.17371 — https://arxiv.org/abs/2311.17371
25. Wang et al., "MARS: toward more efficient multi-agent collaboration for LLM reasoning," arXiv:2509.20502 — https://arxiv.org/abs/2509.20502
26. Zhuge et al., "Agent-as-a-Judge: Evaluate Agents with Agents," arXiv:2410.10934 — https://arxiv.org/abs/2410.10934
27. AGENTS.md — https://agents.md/
28. Depot, "Context isolation in coding agent loops" — https://depot.dev/blog/context-isolation-in-coding-agent-loops
29. Anthropic/Claude, "Building multi-agent systems: when and how to use them" — https://claude.com/resources/articles/building-multi-agent-systems-when-and-how-to-use-them
30. Gao et al., "Single-agent or Multi-agent Systems? Why Not Both?" arXiv:2505.18286 — https://arxiv.org/abs/2505.18286
31. OpenAI, "Introducing SWE-bench Verified" — https://openai.com/index/introducing-swe-bench-verified/

---

## One-line takeaways per source (for fast lookup)

- Anthropic multi-agent: orchestrator-worker; +90.2% research; 15x tokens; coding less parallelizable; detailed task descriptions prevent duplication; filesystem artifacts reduce telephone.
- Cognition: share full traces; actions carry implicit decisions; multi-agent fragile in 2025; single-threaded linear agent is the safe default.
- MAST: 14 failure modes; verification/termination is a top category; prompt/topology fixes only +14%.
- Self-preference: GPT-4 73.5% self-recognition; ordering reversal 25/58/89%; self-preference correlates with self-recognition.
- Building effective agents: simplest solution; voting with multiple prompts for code review; evaluator-optimizer; human review remains crucial.
- Claude Code best practices: fresh-subagent review; reviewer always finds something; worktrees for parallel work; tool restriction enforced by harness.
- Subagents docs: separate context/tools/permissions; worktree isolation; classifier reviews subagent work before delivery.
- PoLL: diverse small panel beats single large judge, >7x cheaper.
- LLM-as-judge: position/verbosity/self-enhancement bias; swap-order and reference-guided mitigations.
- Du debate: improves math/strategic reasoning and factuality.
- Khan debate: 76% non-expert models, 88% humans vs 48%/60% baselines.
- Cannot self-correct: intrinsic self-correction degrades performance without external feedback.
- Agentless: simple 3-phase beats complex agents at 32.00% and $0.70.
- Magentic-One: task/progress ledgers; stall counter; context resets.
- AI Agents That Matter: accuracy-only evaluation yields needlessly complex/costly agents; holdout sets matter.
- Adversarial Review: reviewer+critic with evidence-grounded disagreement; 87% LCB vs 77% zero-shot; false consensus is structural; 4.5x tokens.
- SWE-Debate: competitive debate improves fault localization and SOTA on SWE-bench.
- SpecBench: visible/held-out gap measures reward hacking; grows 28pp per 10x LOC; lookup-table compiler 97%/0%.
- C compiler: task locks, per-agent container clones, GCC oracle, dedup agent; 16 agents, $20k, 100k lines; quality below expert.
- Harness design: separate generator/evaluator; self-evaluation leniency; sprint contracts; evaluator calibration; 20x cost.
- Scaling Agent Systems: capability ceiling ~45%; error amplification 17.2x vs 4.4x; +81% to -70%; tool trade-off.
- Empirical CRAs: 45.20% vs 68.37% merge; 60.2% low signal; 12/13 CRAs <60%.
- AI21: judge prefers gold-like clean wrong over messy correct; prompt prioritization rules fix.
- MAD: debate does not reliably beat self-consistency; hyperparameter-sensitive.
- MARS: independent reviewers + meta-reviewer matches MAD at ~50% cost.
- Agent-as-a-Judge: agentic evaluator beats static LLM judge, matches human baseline.
- AGENTS.md: shared repo instruction format; nested files for monorepos.
- Depot: fresh-eyes reviewers; Build Packet handoff; BLOCK case where tests passed but behavior was wrong; pedantry limitation.
- Claude multi-agent guidance: start single-agent; 3-10x tokens; context-centric decomposition; verification subagent; early victory problem.
- Single-agent or multi-agent: MAS benefits diminish as models improve; routing +1.1-12% accuracy, up to 20% cost cut.
- SWE-bench Verified: hidden tests; FAIL_TO_PASS + PASS_TO_PASS; 68.3% of samples filtered.
