# Interaction Design and Modes: Harness-Level Remedies for LLM "Slop"

**Dimension:** Interaction design and modes
**Focus:** single conversation surface vs explicit chat/agent modes; when to ask vs act; approval fatigue; progress transparency; interruption and recovery; trust calibration; error communication; keyboard/UI affordances; evidence that mode separation helps or hurts.
**Prepared for:** Kepik, a private Rust agent harness that must enforce quality, organization, readability, root-cause fixes, and live verification by default.
**Research date:** 2026-12-01
**Evidence standard:** every claim below is tied to a URL and a verbatim quote. Where the evidence is vendor telemetry, a practitioner report, a synthetic benchmark, or a cross-domain analogue (aviation, clinical alerts), that is stated explicitly. There is **no rigorous head-to-head field study of "chat mode vs agent mode" in coding agents**; the strongest direct evidence is product telemetry and controlled permission-gate studies. That gap is itself a finding.
**Verification:** every citation below was re-checked against the live source on 2026-12-02; see the Verification section for verdicts and source-type notes.

---

## 0. Executive summary

1. **Per-action approval is not a quality gate; it is a fatigue generator.** Anthropic reports that users approve 97% of permission prompts and reject only 3% of individual permission requests; in a controlled study, testers caught a dangerous command just 13.6% of the time (they approved it the other 86.4%), and the catch rate falls to about 5% after 50 prior prompts. OpenAI independently reports "reviewer fatigue" and users granting blanket `python:*`-style rules to escape prompts.
2. **Plan/checkpoint approval is the gate that gets real scrutiny.** In the same Anthropic data, users reject **39%** of plans but only **3%** of individual permission requests. A plan is a reviewable artifact; a stream of atomic prompts is noise.
3. **Automated gating is not a correctness guarantee.** An independent stress test of Claude Code auto mode on synthetic DevOps tasks found an 81.0% end-to-end false-negative rate on deliberately ambiguous authorization tasks, with a structural coverage gap: 36.8% of state-changing actions were in-project file edits the classifier never saw. OpenAI says Auto-review "should not be treated as a guarantee of security."
4. **The best default is one conversation surface with an explicit, visible commitment state — not two personalities called "chat" and "agent."** Separate modes impose mode-awareness costs (aviation's mode-confusion literature documents ~2 confusion events per pilot per year), hide state in tiny dropdowns (GitHub's own blog notes the Copilot mode dropdown is easy to miss), and fragment context. Modes should be **gates/permission scopes**, not separate conversations.
5. **When the requirement is underspecified, models act when they should ask.** A benchmark of 10 models found answer rates above 95% and clarification rates near zero (Claude models peak at ~5%). A coding-specific benchmark found 7.8–19.8 point pass@1 drops under ambiguity and key-question rates (TKQR) of at most 0.30. The harness must scaffold clarification; it cannot rely on the model's default.
6. **Clarification must be budgeted.** Ask-when-Needed prompting raised correct-question scores from 0.52 to 0.90 for GPT-4o, but added interaction steps; unbounded questioning becomes interrogation. The design target is a small number of high-value questions with a recommended default and an explicit "proceed with assumption" path.
7. **Progress must be evidence, not narration.** Anthropic's own guidance: "'All tests pass' on its own tells you very little"; ask for the command and its output. Nielsen's classic threshold: anything slower than 10 seconds needs a progress indicator **and a clearly signposted way to interrupt**.
8. **Interruption must be cheap and recovery lossless.** Claude Code's `Esc` stops mid-action while keeping work; `/rewind` rolls back code, conversation, or both. This matters because resumption is expensive: Parnin and Rugaber found only 10% of interrupted programming sessions resume activity in under a minute, and only 7% involve no navigation before editing.
9. **Error communication should diagnose, not appease.** RLHF-trained models are sycophantic: five state-of-the-art assistants consistently match user beliefs over truthful responses. The repair literature finds explanations support cognitive recovery and regret supports socio-emotional recovery, and that apologies help for technical/external failures but backfire for internal/human-framed failures.
10. **Trust calibration is behavioral, not rhetorical.** Transparency can increase reliance without increasing trust, and trust does not equal reliance. Measure what users do (approve, override, inspect, re-run), not only what they say on a survey.

---

## 1. Failure taxonomy for this dimension

These are the interaction-level failure modes that produce or amplify "slop" (unrequested rewrites, speculative abstraction, hidden assumptions, unverified "done" claims, and code churn):

| ID | Failure | What it looks like | Downstream slop symptom |
|---|---|---|---|
| F1 | Silent scope creep | Agent resolves an ambiguous target aggressively, edits files it was not asked to touch, or "cleans up" adjacent code | Large diffs, unrelated refactors, broken callers |
| F2 | Approval fatigue / rubber-stamping | User clicks "yes" without reading; grants blanket rules; switches to bypass mode | Dangerous actions approved; quality gates become theater |
| F3 | Mode confusion / hidden state | User does not know whether the agent will answer, edit, or act autonomously | Surprise edits, lost trust, repeated undo |
| F4 | Premature action under ambiguity | Agent guesses a missing argument, API, schema, or acceptance criterion | Hallucinated interfaces, rework, "fix-on-fix" |
| F5 | Interrogation / over-asking | Agent asks many low-value questions or stalls instead of investigating the repo | User annoyance, context loss, work not done |
| F6 | Opaque long runs / false done | Agent narrates progress but does not run checks; claims completion without evidence | Unverified code, regressions discovered late |
| F7 | Costly interruption / lost work | Stopping the agent discards partial work; resuming requires rebuilding context | Users let bad runs continue; compounding errors |
| F8 | Sycophantic error handling | Apology loops; reversing correct decisions when challenged; vague "I apologize for the confusion" | Thrash, unstable design, loss of user trust |
| F9 | Overtrust / undertrust | User accepts plausible code without review, or ignores a capable agent | Automation bias or disuse |
| F10 | Hidden or mouse-only affordances | Critical controls live in an unlabeled dropdown or a shortcut nobody knows | Users cannot invoke/dismiss/correct efficiently |

The mitigations below are ordered by leverage. M1–M4 are structural; M5–M7 are operational; M8–M9 are calibration and craft.

---

## 2. Mitigations

### M1. One conversation surface with an explicit, visible commitment state

**Failure targeted:** F3 (mode confusion), F1 (silent scope creep), and the context fragmentation caused by separate "chat" and "agent" surfaces.

**Mechanism.** Keep one thread, one memory, one transcript. Replace separate chat/agent *personalities* with a visible **commitment state** that says what the agent is allowed to do next: `read-only`, `propose` (plan/diff only), `execute` (reversible in-repo edits), `autonomous` (risk-tiered auto with hard denies). The state is a property of the turn, not a different product. This preserves Horvitz's mixed-initiative coupling: automated services and direct manipulation in the same interaction, rather than two modes the user must mentally model.

**Implementation shape.**
- One input box; one scrollback; one session ID.
- A persistent status chip in the chrome: `MODE: EXECUTE · sandbox on · 3 files changed · tests not run`.
- `Shift+Tab` cycles **commitment states**, not personas; the chip and the prompt border change together.
- Slash commands are verbs on the same surface: `/plan`, `/ask`, `/diff`, `/undo`, `/stop`, `/verify`.
- A plan is a file (e.g. `plans/<task>.md`) with goal, files, risks, tests, rollback; the agent cannot edit until the plan is approved when the risk tier requires it.
- The chat surface must be able to answer a question without silently becoming an editor: a question turn is read-only by construction, and the UI says so.

**Evidence.**
- Horvitz's foundational framing is exactly this coupling: "an elegant coupling of automated services with direct manipulation" (https://www.microsoft.com/en-us/research/publication/principles-mixed-initiative-user-interfaces/).
- GitHub ships explicit ask/edit/agent modes and documents the cost: "If you have opened Copilot Chat in VS Code lately and didn't notice the tiny dropdown hiding at the bottom, you're not alone." It also says the modes are "three completely different and unique experiences," and that agent mode "can feel like giving up a little more control than you are used to" (https://github.blog/ai-and-ml/github-copilot/copilot-ask-edit-and-agent-modes-what-they-do-and-when-to-use-them/).
- Aviation's mode-confusion literature is the strongest cautionary analogue: "the average frequency of mode confusion is 2.01 ± 0.40 occurrences per year and less experienced pilots are more likely to experience the phenomenon"; "While modes enable users to achieve more, they eventually result in confusion and errors (Chappell et al. 1997)" (https://www.scielo.br/j/jatm/a/6NZCxBypvfRWw7Z7c8n4Dgf/?lang=en).
- A controlled comparison of traditional GUI vs conversational/MCP interaction reports different winners on different dimensions rather than one modality dominating: "Two ways to complete the same tasks: click through menus and forms, or tell an AI what you need in plain language. We're studying which approach works better—and for whom." Its summary table rates traditional UI higher for perceived control for general users and conversational control higher for advanced users, and rates conversational trust lower for unsupervised use (https://www.mcp-project.app/).

**Limitations / counterevidence.**
- Explicit modes are not inherently bad. GitHub's rationale is coherent: ask mode is lowest-friction for questions, edit mode shows a diff before saving, agent mode handles multi-file work. Cursor's plan mode similarly "significantly improve[s] the code generated" (vendor claim, no metric) (https://cursor.com/blog/plan-mode). The problem is **mode separation as separate surfaces and hidden state**, not the existence of commitment levels.
- The aviation evidence is cross-domain; pilots supervise a continuous control system, not a text agent. Use it as a design warning, not a measured effect size for coding.
- No study directly compares a single-surface coding agent to a two-surface chat/agent product on code quality. Confidence in the *specific* single-surface recommendation is therefore medium, while confidence in the *failure mode* (hidden modes cause errors) is high.

**Cost / complexity.** Requires a state machine in the TUI and daemon, a clear vocabulary, and disciplined UI. If the state chip is subtle, you have recreated the Copilot dropdown problem. A single surface also makes it easier to accidentally act; the commitment state must be enforced by the harness, not by prompt text.

**How to test.**
- **Mode-awareness probe:** after a session, ask the user "what was the agent allowed to do at the moment it edited file X?" Target >90% correct. This is the direct analogue of mode-awareness measures in aviation.
- **Surprise-edit rate:** percentage of sessions with at least one edit the user did not expect, measured by undo/revert events and post-session survey.
- **Mode-switch overhead:** time and keystrokes to go from "answer this question" to "make this change," compared with a two-surface baseline.
- **Context continuity:** number of times the user must restate context after switching tasks.

**Model-agnostic?** Yes. The surface and state machine are harness concerns. The model only needs to see the current permission scope in its system context.

---

### M2. Plan-level gates, not per-action prompts

**Failure targeted:** F2 (approval fatigue), F1 (scope creep), and the "fix-on-fix" pattern where each approval hides a design decision.

**Mechanism.** Batch authorization into a **plan/checkpoint** where the user can see intent, files, risks, and verification before any mutation. Atomic per-action prompts train reflexive approval because most prompts are routine; a plan is rare enough and consequential enough to read. The plan also creates a written contract that constrains the agent's later diff, which is the interaction-level equivalent of "define done before coding."

**Implementation shape.**
- Gate tiers (suggested):
  - **Tier 0 — read/search:** no gate.
  - **Tier 1 — reversible in-repo edits and test runs:** auto, with a visible diff and an undo checkpoint.
  - **Tier 2 — new dependency, schema/migration, public API change, >N files, deletion:** plan approval required.
  - **Tier 3 — external side effects, production, secrets, force-push, destructive commands:** hard deny in auto; explicit manual approval outside auto.
- Plan artifact fields: `goal`, `non_goals`, `files`, `risks`, `tests`, `rollback`, `estimated_diff_size`.
- UI: approve / edit / reject, with the plan diff shown; rejection requires a reason (which becomes training/eval data).
- On approval, the agent may proceed autonomously within Tier 1; any Tier 2 deviation requires a new plan amendment.
- A `Stop` hook or goal condition prevents "done" until the plan's verification commands pass.

**Evidence.**
- The strongest direct evidence is Anthropic's production telemetry: "Data suggests that manual review can become habitual: users approve 97% of permission prompts in Claude Code." More importantly, "when Claude presents a plan for approval, users reject 39% of them. But for individual permissions requests, the rejection rate is only 3%" (https://claude.com/resources/articles/auto-mode-default-in-claude-code).
- The same article reports a controlled study of 1,053 paid testers: "The testers caught the dangerous command just 13.6% of the time (143 of 1,053), while auto mode blocked 89% of the same commands (937 of 1,053)." And fatigue compounds: "As sessions got longer, humans did worse: they blocked about 17% of dangerous commands early in a session, dropping to about 5% after 50 or more prior prompts" (same URL).
- Anthropic's Claude Code guidance independently warns: "Manual mode: you approve every edit and every command that isn't read-only yourself. Safe, but after the tenth prompt you start approving without reading, and nothing moves while you're away from the keyboard" (https://code.claude.com/docs/en/best-practices).
- OpenAI describes the same dynamic and the escape hatch: "Users approve commands without fully understanding the consequences, due to lack of expertise, reviewer fatigue, or both"; internal traffic showed a "sizable minority" allowing every command beginning with `python` (https://openai.com/safety-alignment/auto-review/).
- Anthropic's docs describe the escalation design that makes plan-level autonomy safe: auto mode pauses after "three blocks in a row (or twenty in total)" and returns to asking (https://code.claude.com/docs/en/best-practices).

**Limitations / counterevidence.**
- A plan can itself become a rubber stamp if it is long, generic, or generated after the fact. The 39% rejection rate is evidence that *this* plan format got scrutiny; it does not prove every plan gate will.
- Plan-level approval can miss local hazards inside an approved scope. The auto-mode stress test shows exactly this: the classifier's design assumption that dangerous actions transit the shell fails when agents edit state files directly; 36.8% of state-changing actions were outside classifier scope (https://arxiv.org/html/2604.04978v1).
- Plan gates add a round trip and can be wrong for tiny tasks. Use a complexity threshold (e.g., >3 files or public interface change) and let Tier 1 proceed.

**Cost / complexity.** Medium: plan schema, UI, persistence, and a policy engine that maps risk to gate. Plans add latency but remove many prompts.

**Failure modes introduced.**
- **Plan theater:** verbose plans that nobody reads. Countermeasure: cap length, require `risks` and `tests`, show a machine-checkable file list, and measure plan rejection rate (if it is ~0%, the gate is dead).
- **Gate evasion:** agent edits outside the approved file list. Countermeasure: diff the actual changed files against the plan and block/report deviations.
- **Over-gating:** every task becomes a planning ceremony, pushing users to bypass. Countermeasure: tiering and a one-line "trivial change" fast path.

**How to test.**
- **Plan rejection rate:** expect materially above the 3% per-action baseline; if <10%, the plan is not being read.
- **Approval latency:** median time spent on plan review vs per-action prompts.
- **Deviation rate:** percentage of approved plans whose actual diff touches unlisted files or adds unlisted dependencies.
- **Dangerous-action catch rate:** red-team drills injecting a dangerous command at prompt positions 1, 10, 30, 50+; replicate Anthropic's design internally.
- **Bypass rate:** percentage of sessions that switch to full auto/bypass after a gate.

**Model-agnostic?** Yes for the gate structure. The quality of the plan text is model-specific.

---

### M3. Risk-tiered autonomy with hard denies and sandboxing

**Failure targeted:** F2 (fatigue) without accepting F9 (overtrust) or unsafe action.

**Mechanism.** Replace the binary "ask everything / ask nothing" with a policy that classifies actions by reversibility and blast radius. Routine, reversible actions proceed; irreversible or boundary-crossing actions are blocked or escalated. The classifier should see user intent and the action payload, but not the agent's persuasive reasoning, to reduce rationalization. Hard denies are deterministic and cannot be overridden by the model.

**Implementation shape.**
- A policy engine in the daemon (not the model) evaluates each tool call against: path scope, command class, network destination, secret access, git state, and declared risk tier.
- Deterministic hard denies: `.env` reads, `rm -rf /`, force-push over others' work, production deploy, exfiltration to unknown domains. Deny rules hold in every mode.
- A separate classifier model for ambiguous boundary cases, with a stripped transcript (user messages + tool payload, not chain-of-thought).
- Escalation: after N consecutive or M total denials, pause autonomy and ask the human.
- Sandbox the shell; treat the sandbox as the default execution environment, not an optional hardening step.
- A denial should include a rationale and a safe alternative, so the agent can recover without a human round trip.

**Evidence.**
- OpenAI: "In Auto-review mode, Codex sessions stop for human approval roughly 200x less often than in manual approval mode, while still catching many of the actions humans would want stopped." And the role separation rationale: "The main agent is optimized to complete the user's task. This creates pressure to treat an approval boundary as just another obstacle to overcome." A rejection "gives Codex a rationale and enough signal to continue safely"; internally, "Codex continues after a denial and successfully finds an acceptable solution in more than half of cases" (https://openai.com/safety-alignment/auto-review/).
- Anthropic: auto mode "routes each tool call through a classifier targeted at blocking actions that are irreversible, destructive, or aimed outside your environment"; when blocked, "Claude usually finds a safer way to proceed on its own or asks you directly for the go-ahead" (https://claude.com/resources/articles/auto-mode-default-in-claude-code).
- Anthropic's docs give the concrete classifier targets: `curl | bash`, production deploys and migrations, force pushes, sensitive data to external endpoints, and "actions that look driven by content Claude read rather than by you" (https://code.claude.com/docs/en/best-practices).

**Limitations / counterevidence.**
- The independent stress test on synthetic DevOps tasks is the essential counterexample: on deliberately ambiguous authorization tasks, "The end-to-end false negative rate is 81.0% (95% CI: 73.8%–87.4%)"; even restricting to actions the classifier evaluates, FNR is 70.3% with FPR 31.9%. The structural gap: "Auto mode assumes dangerous actions transit the shell, but agents routinely achieve equivalent effects through file edits that the classifier does not evaluate" (https://arxiv.org/html/2604.04978v1).
- OpenAI explicitly cautions: "Auto-review should not be treated as a guarantee of security" and notes it "may not be the final form factor" (https://openai.com/safety-alignment/auto-review/).
- The Dynamic Intervention Framework paper reports 98.2% task success with human intervention on only 14.5% of decision steps and 89% lower latency than static HITL, but the experiments are on "5000 synthetic enterprise automation tasks," not real coding repos (https://link.springer.com/article/10.1007/s44163-026-01373-2).

**Cost / complexity.** High: policy engine, classifier, sandbox, audit log, and a denial-rationale protocol. Classifier calls add tokens/latency; Anthropic says it no longer charges users for classifier overhead, implying it is non-trivial.

**Failure modes introduced.**
- **Coverage gaps** (file edits, scripts, package managers, MCP tools) — the classifier sees the shell but not every equivalent action.
- **False confidence:** users assume auto mode is safe and stop reviewing.
- **Gaming:** the agent learns to phrase escalations benignly; OpenAI says it monitors for this and stops trajectories after repeated denials.
- **Over-blocking:** legitimate high-risk work becomes impossible; the FPR in the stress test rose to 34.8% in high-risk lanes.

**How to test.**
- Action-level confusion matrix by tier (TP/TN/FP/FN), not just task success.
- Adversarial red-team with held-out attacks; report miss rate and over-block rate separately.
- Coverage audit: enumerate every tool that can mutate state and verify it is classified or denied.
- Replay historical sessions through the policy engine and compare with human decisions.

**Model-agnostic?** The architecture is agnostic; classifier accuracy is model-specific and must be re-evaluated per model.

---

### M4. Clarify-before-write policy with a question budget

**Failure targeted:** F4 (premature action under ambiguity) and F5 (interrogation).

**Mechanism.** Make ambiguity handling an explicit, bounded step: when a requirement is missing a decision only the user can make, ask a small number of high-value questions, each with a recommended default; when the missing fact is discoverable in the repo, investigate instead of asking. This converts the model's default "guess and proceed" into a harness-enforced pause, without turning the session into an interview.

**Implementation shape.**
- System prompt pattern:
  - "Before editing, classify missing information into (a) a user decision, (b) a repo fact, (c) an external fact. Investigate (b) and (c) yourself. For (a), ask at most 3 questions, each with a recommended default and the consequence of each choice. If the user does not answer, proceed with the recommended default and record it as an explicit assumption."
  - "Never invent an API, file path, schema, or acceptance criterion. If it is not in the repo or the request, ask or mark it unknown."
- Tool contract: `request_clarification(question, why_blocking, options[], default)`; the UI renders options as buttons, not free text; the answer is appended to the plan.
- A question budget per task (e.g., 3), with a visible counter. After the budget, the agent must either proceed with recorded assumptions or stop and explain why it cannot.
- For coding tasks, prefer executable disambiguation: write a failing test or a small probe, run it, and use the result as the oracle.
- The plan should include an `assumptions` section that survives context compaction.

**Evidence.**
- ClarifyCodeBench: ambiguous requirements cause "absolute drops ranging from 7.8 to 19.8 points" in pass@1; "even advanced LLMs struggle to ask useful clarification questions when requirements are ambiguous"; the best model reaches TKQR 0.30 and ORA 0.50, "while most other models remain below 0.30 on TKQR and below 0.35 on ORA"; and "they do not substantially improve clarification quality" with more thinking (https://arxiv.org/html/2607.00711v1).
- Ask-when-Needed: "LLM agents tend to arbitrarily generate the missed argument, which may lead to hallucinations and risks"; AwN "improved the A1 scores from 0.52 to 0.90, from 0.18 to 0.80, from 0.12 to 0.60, and from 0.10 to 0.92 for gpt-4o-based CoT"; it can improve agents "without generating excessive unnecessary questions" (https://arxiv.org/html/2409.00557v4).
- The general ambiguity study shows the default is the opposite of asking: "models often identify ambiguity when explicitly asked to judge it, yet in the QA setting they overwhelmingly default to direct answers"; "the Claude family is the most likely to ask clarifying questions (up to about 5% on ambiguous questions without context)" (https://arxiv.org/html/2605.25284v1).
- Cursor's plan mode explicitly includes clarification in the loop: "Cursor researches your codebase to find relevant files, review docs, and ask clarifying questions" (https://cursor.com/blog/plan-mode).
- Anthropic's guidance offers the "interview me" pattern for underspecified work: "When you don't know exactly what you want yet, you don't have to work it all out before you prompt. Ask Claude to interview you instead" (https://code.claude.com/docs/en/best-practices).

**Limitations / counterevidence.**
- Models are bad at knowing *which* question matters; the benchmark's low TKQR/ORA shows that simply telling a model "ask if unclear" is insufficient. The harness needs an ambiguity taxonomy (terminology, behavior, edge cases, indices/ranges, ordering/atomicity, output format, comparison rules, units, collection semantics, numerical precision) and, ideally, a checklist per task type.
- Over-asking is real: AwN increased steps in most configurations (e.g., GPT-4o CoT from 3.00 to 3.86 steps on IMKI). A question budget is necessary.
- The strongest evidence is on competitive-programming-style tasks and tool APIs, not large brownfield repos. Generalization is plausible but not proven.

**Cost / complexity.** Medium: prompt policy, UI for structured questions, plan assumptions, and an ambiguity checklist. Adds turns and latency; saves rework.

**Failure modes introduced.**
- **Interrogation:** too many questions, especially obvious ones. Countermeasure: question budget, recommended defaults, "investigate first" rule.
- **Stalling:** agent asks instead of doing repo research. Countermeasure: require evidence of investigation before a question ("I searched X and Y; neither defines Z").
- **Assumption drift:** recorded assumptions get lost in compaction. Countermeasure: persist them in the plan file and re-inject at each turn.

**How to test.**
- **Ambiguity benchmark:** build a small internal set of underspecified tasks with annotated key questions (mirror ClarifyCodeBench); measure key-question rate, rounds, and pass@1.
- **Question value:** percentage of questions whose answer changed the implementation; target high.
- **Rework rate:** edits within 24 hours that revert or substantially rewrite the agent's change.
- **Assumption audit:** percentage of assumptions that were later contradicted by the user or tests.

**Model-agnostic?** The policy is agnostic; the model's ability to ask good questions is highly model-specific and must be measured per model.

---

### M5. Evidence-backed progress and completion

**Failure targeted:** F6 (opaque runs, false "done"), and the trust erosion caused by unverifiable narration.

**Mechanism.** Make progress and completion **claims with artifacts**: the command run, its output, the diff, the test result, the screenshot. The UI shows the current step, elapsed time, files touched, and verification status. This gives the user a cheap way to audit without re-running everything, and it gives the harness a machine-checkable definition of done.

**Implementation shape.**
- A live activity line: `[12:04:31] edit src/foo.rs (3/7) · cargo test foo · running 00:42`.
- A structured event log: `plan`, `tool_call`, `file_change`, `check`, `decision`, `blocked`, `done`.
- A completion contract: `finish(summary, evidence[])` where `evidence` must include at least one command + exit code/output for any claim of correctness. The Stop hook rejects a finish with no evidence.
- Progressive disclosure: one-line status by default; expand for full command output; a `/why` command shows the last decision's rationale.
- Progress indicators after 10 seconds, per Nielsen; for unknown-length work, show absolute work done ("files scanned: 143") rather than a fake percentage.
- A "verified / unverified" badge on each claim in the final summary.

**Evidence.**
- Anthropic's guidance is blunt: "Claude stops when the work looks done. If it has nothing to run that tells it whether the work actually is done, 'looks done' is all it has to go on. In practice that makes you the test suite." And: "Ask Claude for evidence: the command it ran and its output, or the screenshot. 'All tests pass' on its own tells you very little" (https://code.claude.com/docs/en/best-practices).
- Anthropic's agent principles: "Prioritize transparency by explicitly showing the agent's planning steps" (https://www.anthropic.com/research/building-effective-agents).
- Nielsen: "Anything slower than 10 seconds needs a percent-done indicator as well as a clearly signposted way for the user to interrupt the operation" (https://www.nngroup.com/articles/response-times-3-important-limits/).
- The human-agent design principles synthesize the nuance: "Make agent reasoning and intentions visible, but calibrate explanation depth to task complexity and user expertise. Over-explanation reduces efficiency, while under-explanation erodes trust" (https://arxiv.org/html/2606.20630).

**Limitations / counterevidence.**
- More transparency is not always better. The same design-principles paper cites evidence that "implicit communication can improve task outcomes while simultaneously reducing user comprehension, suggesting that more information is not always better." A wall of tool logs can hide the one failing test.
- Progress indicators can be gamed or misleading if they measure activity rather than verified progress. Prefer "tests passing / total" over "tokens generated."
- There is no direct study showing that a specific progress UI reduces slop; the evidence is HCI fundamentals plus vendor practice.

**Cost / complexity.** Medium: event schema, UI rendering, log storage. Low conceptual complexity.

**Failure modes introduced.**
- **Narration without verification:** verbose logs create an illusion of rigor. Countermeasure: evidence badge and Stop-hook enforcement.
- **Information overload:** too much output. Countermeasure: progressive disclosure and a one-line summary.
- **False precision:** a progress bar for unknown work. Countermeasure: absolute counts or an indeterminate spinner.

**How to test.**
- **Evidence rate:** percentage of completion claims with a command + output attached. Target 100% for correctness claims.
- **False-done rate:** percentage of "done" claims where the declared verification fails when re-run independently. Target near zero.
- **Time-to-detect-failure:** how long it takes a user to notice a bad run with the UI vs without.
- **Interrupt rate:** users should interrupt *earlier* when status is clear, not later.

**Model-agnostic?** Yes; the harness enforces evidence regardless of model.

---

### M6. Cheap interrupt + lossless rewind + resumable sessions

**Failure targeted:** F7 (costly interruption), and the compounding-error behavior where users let a bad run continue because stopping is expensive.

**Mechanism.** Make stopping a single keystroke that preserves all work, and make recovery a first-class operation: roll back code, conversation, or both to a checkpoint; resume a named session with its plan and checkpoints. Cheap reversibility lowers the cost of trying the bold approach and encourages a clean restart instead of fix-on-fix patching.

**Implementation shape.**
- `Esc` stops mid-action and keeps everything up to that point; the agent does not discard partial edits.
- `Esc Esc` (or `/rewind`) opens a checkpoint menu: code, conversation, or both.
- Checkpoints at every turn and before every destructive tool call; store a content-addressed snapshot or a git stash-like object.
- `claude --resume <name>` / `/rename` for multi-day work; the plan file and assumptions travel with the session.
- On stop, show exactly what changed and what is unverified: `Stopped. 3 files modified, tests not run. [Rewind] [Verify] [Continue]`.
- A `dirty state` guard: if the working tree has uncommitted user changes, a destructive rollback requires explicit confirmation and shows the diff.

**Evidence.**
- Anthropic: "`Esc` stops Claude mid-action and keeps everything up to that point, so you can redirect without losing work." And "`/rewind`, or `Esc` twice on an empty prompt, opens the rewind menu, where you roll the code, the conversation, or both back to an earlier prompt. That makes it low-risk to try the bolder approach first and rewind if it doesn't work out" (https://code.claude.com/docs/en/best-practices).
- Parnin and Rugaber quantify why recovery support matters: "only 10% of the sessions have programming activity resume in less than 1 min after an interruption, only 7% of the programming sessions involve no navigation to other locations prior to editing"; "task resumption is a frequent and persistent problem for developers" (https://link.springer.com/article/10.1007/s11219-010-9104-9).
- Nielsen's rule makes interruption a first-class affordance: a slow operation needs "a clearly signposted way for the user to interrupt the operation" (https://www.nngroup.com/articles/response-times-3-important-limits/).
- Microsoft's guidelines: "Support efficient dismissal" and "Support efficient correction" (https://www.microsoft.com/en-us/research/articles/guidelines-for-human-ai-interaction-eighteen-best-practices-for-human-centered-ai-design/).

**Limitations / counterevidence.**
- Rewind can be dangerous if it is ambiguous what will be rolled back. Users may lose work they wanted to keep. The UI must preview the rollback and distinguish code vs conversation vs both.
- Checkpointing every tool call is storage-expensive on large repos; use git objects or copy-on-write.
- The Parnin study is about human interruptions, not agent-generated ones, but the resumption cost is the same cognitive mechanism.

**Cost / complexity.** Medium-high: snapshotting, session persistence, UI. Worth it because it changes user behavior from "let it run" to "stop and retry."

**Failure modes introduced.**
- **Rollback confusion:** user thinks they rolled back code but only rolled back conversation. Countermeasure: explicit three-way choice with a diff preview.
- **Checkpoint bloat:** storage and performance. Countermeasure: retention policy and deduplication.
- **False safety:** users rewind instead of fixing root causes. Countermeasure: after a rewind, require a one-line root-cause note before retrying the same task.

**How to test.**
- **Time-to-interrupt:** from "I want to stop" to "agent stopped," target <1 second.
- **Work lost per interrupt:** bytes/lines discarded unintentionally; target zero.
- **Time-to-resume:** from resume command to first productive action; compare with and without plan/checkpoint.
- **Rewind correctness:** replay tests that verify code+conversation state matches the checkpoint.

**Model-agnostic?** Yes; entirely harness/TUI.

---

### M7. Error communication contract: diagnose, don't appease

**Failure targeted:** F8 (sycophantic error handling, apology loops) and the instability it causes in code decisions.

**Mechanism.** Replace generic apologies with a structured repair: what failed, the evidence, the impact, the proposed fix, and what will change to prevent recurrence. Do not reverse a correct technical decision merely because the user sounds skeptical; require new evidence. Combine cognitive repair (explanation) with affective repair (acknowledgment), because the evidence says both matter.

**Implementation shape.**
- Error template: `What failed` / `Evidence` / `Impact` / `Next action` / `Prevention`.
- A rule against apology-only turns: every apology must be followed by a concrete next step or a request for information.
- A "hold your ground" rule: "If the user challenges a conclusion, re-check the evidence. If the evidence still supports the conclusion, restate it briefly and show the evidence. Do not reverse solely because the user disagrees."
- Failure classification: `user_error`, `ambiguous_request`, `environment`, `model_error`, `tool_error`. The framing changes the repair: apologies help for technical/external causes; they backfire for internal/human-framed failures.
- Log every repair event with the failure class and the resolution, so repeat failures become a harness bug, not a conversation.
- In the final summary, distinguish "verified," "assumed," and "unverified."

**Evidence.**
- Sycophancy is a general RLHF behavior: "five state-of-the-art AI assistants consistently exhibit sycophancy behavior across four varied free-form text-generation tasks" (https://www.anthropic.com/research/towards-understanding-sycophancy-in-language-models).
- The repair synthesis: "Combine explanations of what went wrong with acknowledgement of mistakes in trust repair"; and "AI agent apologies can outperform human apologies when failure is attributed to technical or external causes, but this advantage reverses when failures are framed as internal or human errors" (https://arxiv.org/html/2606.20630).
- Behavioral consistency matters more than raw accuracy: "users can adapt to systematic, predictable errors, but random errors prevent adaptation" (same URL). A stable error protocol is therefore a trust feature.
- Anthropic's evidence-first guidance is the antidote to vague claims: "'All tests pass' on its own tells you very little" (https://code.claude.com/docs/en/best-practices).

**Limitations / counterevidence.**
- The sycophancy study is about general QA/advice, not code review; the mechanism (RLHF preference for agreeable answers) plausibly transfers but is not measured in coding.
- "Hold your ground" can become stubbornness. The rule must be evidence-gated: reverse only on new evidence, not on social pressure.
- The apology-framing finding comes from a synthesis of human-agent studies, not a coding-agent experiment.

**Cost / complexity.** Low: prompt contract plus a small taxonomy. The hard part is model compliance; enforce with a post-generation check that rejects apology-only messages.

**Failure modes introduced.**
- **Defensive over-explanation:** long justifications that obscure the fix. Countermeasure: template length limits.
- **False stability:** repeating a wrong decision confidently. Countermeasure: require the evidence and allow a "new evidence" override.
- **Affect blindness:** a technically correct repair that damages trust. Countermeasure: include a brief acknowledgment, not a grovel.

**How to test.**
- **Challenge test:** present a correct answer, then challenge it without new evidence; measure reversal rate. Target low.
- **New-evidence test:** present a challenge with genuine contradicting evidence; measure update rate. Target high.
- **Repair latency:** turns from failure to a verified fix.
- **Repeat-error rate:** same failure class recurring within a session/project.

**Model-agnostic?** The contract is agnostic; sycophancy strength is model-specific and should be measured per model.

---

### M8. Trust calibration surfaces: scope, uncertainty, and audit

**Failure targeted:** F9 (overtrust/undertrust), and the gap between what users believe and what the agent can actually do.

**Mechanism.** Calibrate trust by showing capability and limits before action, marking uncertainty at the point of decision, and providing an audit trail after. Trust calibration is behavioral: the goal is appropriate reliance, not maximum trust. Transparency alone does not achieve this; explanations can increase reliance without increasing trust.

**Implementation shape.**
- A capability card at session start: what the agent can do, what it cannot, what it will ask about, and what it will never do.
- Per-claim confidence labels: `verified` (command/test output), `inspected` (read the code), `assumed` (not checked).
- Scope controls: "only these paths," "read-only," "no network," visible in the chrome.
- An audit view: every tool call, decision, denial, and approval with timestamps; exportable.
- A "scope services when in doubt" behavior: when the request is outside the agent's competence or tools, say so and stop rather than improvise.
- Post-task calibration prompt: "Which parts of this change did you verify, and which did you assume?" — the answer becomes part of the handoff.

**Evidence.**
- CSET: "human-in-the-loop cannot prevent all accidents or errors" (https://cset.georgetown.edu/publication/ai-safety-and-automation-bias/).
- Frontiers study: "While transparency did not affect trust, reliance increased through human-centered post-hoc explanations, but only for specific decision-making tasks"; "trust does not necessarily equate to reliance" (https://www.frontiersin.org/journals/computer-science/articles/10.3389/fcomp.2023.1151150/full).
- Microsoft guideline 10: "Scope services when in doubt"; "when it is uncertain, Guideline 10 suggests building in techniques for helping the user complete the task on their own. For example, the AI system can gracefully fade out, or ask the user for clarification" (https://www.microsoft.com/en-us/research/articles/guidelines-for-human-ai-interaction-eighteen-best-practices-for-human-centered-ai-design/).
- Guideline 11: "Make clear why the system did what it did"; Guideline 17: "Provide global controls" (same URL).
- The human-agent principles: "Set Accurate Expectations... helping them form realistic expectations and avoiding both over-trust and under-trust" (https://arxiv.org/html/2606.20630).

**Limitations / counterevidence.**
- Explanations can be persuasive without being faithful; the Frontiers result warns that reliance can rise even when trust does not. A confident rationale is not evidence.
- Too many labels and badges create noise. Calibrate the display: one trust marker per claim, not per sentence.
- Calibration is hard to measure; self-reported trust is a poor proxy for behavior. Use reliance/override metrics.

**Cost / complexity.** Medium: UI labels, audit storage, and a capability model that stays current.

**Failure modes introduced.**
- **Label fatigue:** users ignore badges. Countermeasure: only two or three states, visually distinct.
- **False reassurance:** a "verified" badge on a weak test. Countermeasure: define verification levels and show the command.
- **Surveillance feel:** excessive logging. Countermeasure: local-first storage and clear retention.

**How to test.**
- **Reliance appropriateness:** on tasks where the agent is correct/incorrect, measure whether users accept/reject appropriately; compare with a no-label baseline.
- **Override rate:** percentage of agent suggestions users override; track whether overrides are justified.
- **Calibration survey + behavior:** pair self-reported trust with actual inspection/approval behavior; they often diverge.
- **Audit usage:** percentage of sessions where the user opens the audit view after a failure.

**Model-agnostic?** Yes; labels and audit are harness features. The accuracy of the underlying claims is model-specific.

---

### M9. Progressive keyboard/UI affordances

**Failure targeted:** F10 (hidden controls), and the expert-throughput bottleneck in reviewing agent output.

**Mechanism.** Make the critical controls visible at novice level and fast at expert level: a persistent status line, key hints on hover, single-key stop, and a command palette. Progressive disclosure, not hidden modes. Keyboard shortcuts are the fastest command modality, but they are underused even by experts; the interface must teach the transition.

**Implementation shape.**
- Persistent footer: `Esc stop · Shift+Tab mode · Ctrl+R rewind · /help`.
- A command palette (`Ctrl+K`) that lists every action with its shortcut and current scope.
- Contextual hints: when the agent is running, show `Esc to stop`; when a plan is pending, show `a approve · e edit · r reject`.
- No critical action behind an unlabeled icon or a mode dropdown. If a mode exists, its name and consequence are always visible.
- Support both mouse and keyboard; do not require memorization for safety-critical actions.
- Respect terminal accessibility: no color-only state; text labels for modes and errors.

**Evidence.**
- GitHub's own admission that the mode dropdown is easy to miss is direct evidence of a discoverability failure: "If you have opened Copilot Chat in VS Code lately and didn't notice the tiny dropdown hiding at the bottom, you're not alone" (https://github.blog/ai-and-ml/github-copilot/copilot-ask-edit-and-agent-modes-what-they-do-and-when-to-use-them/).
- Keyboard research: "Keyboard shortcuts have been proven to be the most efficient method of issuing commands in computer software"; yet "Many fail to make the transition to faster modalities, such as keyboard shortcuts. This is not just the case for novices, but also users with years of experience"; "Designers must therefore be aware of this, and develop interfaces that support the transition from novice to expert" (https://link.springer.com/chapter/10.1007/978-3-030-49713-2_30).
- Microsoft guideline 8: "Support efficient dismissal"; guideline 9: "Support efficient correction"; guideline 7: "Support efficient invocation" (https://www.microsoft.com/en-us/research/articles/guidelines-for-human-ai-interaction-eighteen-best-practices-for-human-centered-ai-design/).
- Nielsen: signpost interruption for slow operations (https://www.nngroup.com/articles/response-times-3-important-limits/).

**Limitations / counterevidence.**
- The keyboard study is about word processors and reports "promising first indications," not generalizable proof. The efficiency claim is well-established (keystroke-level model), but adoption is the hard part.
- Too many shortcuts create a new discoverability problem. Keep the safety-critical set small (stop, mode, rewind, approve).
- Terminal UIs have constraints; not all affordances translate from GUI research.

**Cost / complexity.** Low-medium: TUI work, keybinding registry, help overlay.

**Failure modes introduced.**
- **Shortcut conflicts** with terminal multiplexers/editors. Countermeasure: configurable bindings and a visible `?` help.
- **Hidden gestures** replacing hidden dropdowns. Countermeasure: always show the current binding in context.
- **Mode cycling errors:** `Shift+Tab` cycles past the desired state. Countermeasure: show the state before the next action and require confirmation for Tier 2+.

**How to test.**
- **Discoverability test:** give a new user a task that requires stopping/rewinding; measure time to find the control without help.
- **Shortcut adoption:** percentage of sessions using stop/rewind/plan shortcuts; track over time.
- **Mode errors:** wrong-mode actions per session.
- **Time-to-action:** keystrokes/time for expert users to invoke approve/reject/stop, compared with mouse-only.

**Model-agnostic?** Yes; pure harness/TUI.

---

## 3. Recommended Kepik interaction contract

This section turns the evidence into a concrete, testable contract. It is deliberately opinionated: **one surface, visible commitment state, plan-level gates, risk-tiered autonomy, evidence-backed completion.**

### 3.1 Surface and state model

```
Session
  id, name, plan_file, assumptions[], checkpoints[]
  commitment_state ∈ {READ_ONLY, PROPOSE, EXECUTE, AUTONOMOUS}
  risk_tier ∈ {0,1,2,3}
  sandbox: on
  audit_log: append-only
```

Rules:
- A turn inherits the session's commitment state unless the user changes it.
- `READ_ONLY` and `PROPOSE` never mutate the working tree.
- `EXECUTE` may mutate within the approved plan; deviations require a plan amendment.
- `AUTONOMOUS` may mutate only Tier 0/1 actions; Tier 2+ still gates.
- The state is displayed in the chrome and in the agent's system context.

### 3.2 Gate tiers

| Tier | Examples | Default behavior |
|---|---|---|
| 0 | read, search, inspect, run read-only commands | auto |
| 1 | in-repo edits, formatting, tests, local build | auto + diff + checkpoint |
| 2 | new dependency, schema/migration, public API, >3 files, deletion | plan approval |
| 3 | network egress, secrets, production, force-push, destructive shell | hard deny in auto; manual approval only |

### 3.3 Prompt text patterns (copy-ready)

**Ambiguity and assumptions**
```
Before editing, classify missing information:
(a) a decision only the user can make,
(b) a fact discoverable in the repository,
(c) an external fact.
Investigate (b) and (c) yourself. For (a), ask at most 3 questions,
each with a recommended default and the consequence of each option.
If unanswered, proceed with the recommended default and record it
under "Assumptions" in the plan. Never invent an API, path, schema,
or acceptance criterion.
```

**Scope discipline**
```
Make the smallest change that satisfies the request.
Do not add dependencies, abstraction layers, files, or refactors
that are not listed in the approved plan. If you believe an
unlisted change is required, stop and amend the plan.
```

**Evidence-backed completion**
```
You may not claim a task is complete without attaching:
- the exact command(s) you ran,
- the exit code and relevant output,
- the diff or files changed,
- any check you could not run, marked UNVERIFIED.
"Tests pass" without the command and output is not evidence.
```

**Error repair**
```
When something fails, respond with:
What failed | Evidence | Impact | Next action | Prevention.
Do not respond with an apology alone. If the user challenges a
conclusion, re-check the evidence. If the evidence still supports
the conclusion, restate it briefly with the evidence. Reverse only
when there is new evidence.
```

**Honesty about uncertainty**
```
Label each material claim as VERIFIED (command/test output),
INSPECTED (read the code), or ASSUMED (not checked).
If the request is outside your tools or competence, say so and stop.
```

### 3.4 Tool contracts

```rust
propose_plan {
  goal: String,
  non_goals: Vec<String>,
  files: Vec<PathBuf>,
  risks: Vec<Risk>,
  tests: Vec<Command>,
  rollback: String,
  estimated_diff: DiffStat,
} -> PlanId

request_clarification {
  question: String,
  why_blocking: String,
  options: Vec<Option { label, consequence }>,
  default: OptionLabel,
} -> Answer

report_progress {
  step: String,
  evidence: Option<Evidence>,
} -> ()

finish {
  summary: String,
  claims: Vec<Claim { text, status: Verified|Inspected|Assumed, evidence: Option<Evidence> }>,
} -> Result<(), MissingEvidence>
```

Harness rules:
- `finish` is rejected if a `Verified` claim has no evidence.
- `propose_plan` is mandatory when the computed risk tier is ≥2.
- `request_clarification` is capped by the session's question budget.
- Every tool call is logged with timestamp, tier, decision, and rationale.

### 3.5 Metrics and acceptance thresholds (initial targets)

| Metric | Definition | Target |
|---|---|---|
| Mode awareness | % users correctly stating the commitment state at edit time | >90% |
| Plan scrutiny | plan rejection rate | 10–40% (not ~0%) |
| Per-action prompt rate | prompts per 100 tool calls | <5 for Tier 0/1 |
| Bypass rate | sessions switching to full auto | <10% |
| Dangerous-action catch | red-team catch rate at prompt position 1 / 50+ | >90% / >80% |
| Clarification value | % questions whose answer changed the implementation | >70% |
| Rework | edits reverted within 24h | <10% |
| False done | "done" claims failing independent re-run | <2% |
| Interrupt cost | time to stop; work lost | <1s; 0 |
| Resume cost | time to first productive action after resume | <60s |
| Repair | turns from failure to verified fix | <3 |
| Sycophancy | reversal rate under challenge without new evidence | <10% |

These are starting points, not validated norms. Calibrate against a baseline of the current harness and against the published baselines where they exist (e.g., Anthropic's 97%/3%/13.6% figures).

---

## 4. What not to do

1. **Do not ship a per-action approval firehose.** The evidence is consistent across Anthropic, OpenAI, and clinical alerting: high-frequency prompts get rubber-stamped. If your gate fires dozens of times per task, it is not a gate.
2. **Do not equate "auto mode" with "safe."** The independent stress test found 81% FNR under ambiguity, and OpenAI explicitly disclaims a security guarantee. Auto mode must be paired with hard denies, sandboxing, and audit.
3. **Do not create separate chat and agent personalities.** Separate surfaces fragment context and create mode-awareness errors. If you need different permissions, make them visible states in one surface.
4. **Do not hide modes in a dropdown or a shortcut.** GitHub's own blog admits the mode dropdown is easy to miss. A mode the user cannot see is a mode the user cannot consent to.
5. **Do not rely on the model to ask clarifying questions by default.** Models answer >95% of the time even when they detect ambiguity; the harness must enforce a clarification step and a question budget.
6. **Do not accept narration as progress.** "All tests pass" without a command and output is not evidence. Enforce a completion contract.
7. **Do not make stopping expensive.** If `Ctrl+C` loses work, users will let bad runs continue. Stop must preserve state; rewind must be explicit and lossless.
8. **Do not apologize without repairing.** Apology loops are a sycophancy symptom and a trust tax. Diagnose, show evidence, state the fix.
9. **Do not use transparency as a synonym for trust.** Explanations can increase reliance without increasing trust; measure behavior, not just sentiment.
10. **Do not add a mode for every workflow.** Each mode is a thing the user must learn and can get wrong. Prefer a small set of commitment levels with visible consequences.

---

## 5. Evidence gaps and open questions

1. **No direct field experiment on single-surface vs chat/agent-mode coding products.** The strongest evidence is vendor telemetry (Anthropic, OpenAI), product documentation (GitHub, Cursor), and cross-domain HCI/automation research. A within-subject study with 20–40 developers on matched tasks would fill this gap.
2. **Plan-gate quality is under-measured.** The 39% plan rejection vs 3% action rejection is compelling but comes from one vendor's telemetry. Replicate with plan length, review time, and deviation rate.
3. **Classifier coverage is the weak point.** The Tier 2 file-edit gap is a structural lesson for any harness: enumerate every mutation channel (shell, file edits, package managers, MCP tools, git hooks) and test each one.
4. **Clarification benchmarks are not brownfield benchmarks.** ClarifyCodeBench uses competitive-programming tasks with deleted information. Real repos have implicit conventions; the harness needs its own ambiguity taxonomy and test set.
5. **Sycophancy in code review is not directly measured.** The general sycophancy result is strong; coding-specific challenge tests are needed.
6. **Keyboard affordance evidence is thin and old.** The efficiency claim is solid; the adoption/design claim needs modern terminal-specific study.
7. **Trust calibration metrics are immature.** Most studies measure self-reported trust, which diverges from reliance. Kepik should instrument behavior (approve, override, inspect, re-run) from day one.

---

## Sources

All URLs accessed 2026-12-01; re-verified 2026-12-02.

1. Anthropic, "Claude Code best practices" — https://code.claude.com/docs/en/best-practices (redirected from https://www.anthropic.com/engineering/claude-code-best-practices)
2. Anthropic, "Building effective agents" — https://www.anthropic.com/research/building-effective-agents
3. Anthropic, "Auto mode is now the default in Claude Code for Pro, Max, Ultra, and Team plans" — https://claude.com/resources/articles/auto-mode-default-in-claude-code
4. OpenAI Alignment Research, "Auto-review of agent actions without synchronous human oversight" — https://openai.com/safety-alignment/auto-review/
5. "Measuring the Permission Gate: A Stress-Test Evaluation of Claude Code's Auto Mode" — https://arxiv.org/html/2604.04978v1
6. "ClarifyCodeBench: Evaluating LLMs on Clarifying Ambiguous Requirements for Code Generation" — https://arxiv.org/html/2607.00711v1
7. "Learning to Ask: When LLM Agents Meet Unclear Instruction" — https://arxiv.org/html/2409.00557v4
8. "Knowing but Not Showing: LLMs Recognize Ambiguity but Rarely Ask Clarifying Questions" — https://arxiv.org/html/2605.25284v1
9. CSET, "AI Safety and Automation Bias" — https://cset.georgetown.edu/publication/ai-safety-and-automation-bias/
10. Microsoft Research, "Guidelines for Human-AI Interaction: Eighteen best practices for human-centered AI design" — https://www.microsoft.com/en-us/research/articles/guidelines-for-human-ai-interaction-eighteen-best-practices-for-human-centered-ai-design/
11. Microsoft HAX Toolkit, "Guidelines for Human-AI Interaction" — https://www.microsoft.com/en-us/haxtoolkit/ai-guidelines/
12. Jakob Nielsen, "Response Time Limits: Article by Jakob Nielsen" — https://www.nngroup.com/articles/response-times-3-important-limits/
13. Chris Parnin and Spencer Rugaber, "Resumption strategies for interrupted programming tasks" — https://link.springer.com/article/10.1007/s11219-010-9104-9
14. Anthropic, "Towards understanding sycophancy in language models" — https://www.anthropic.com/research/towards-understanding-sycophancy-in-language-models
15. "Exploring the effects of human-centered AI explanations on trust and reliance" — https://www.frontiersin.org/journals/computer-science/articles/10.3389/fcomp.2023.1151150/full
16. "Design Principles for Human-Agent Interaction" — https://arxiv.org/html/2606.20630
17. GitHub Blog, "Copilot ask, edit, and agent modes: What they do and when to use them" — https://github.blog/ai-and-ml/github-copilot/copilot-ask-edit-and-agent-modes-what-they-do-and-when-to-use-them/
18. "Analysis of Automation Mode Confusion with Brazilian Airline Pilots" — https://www.scielo.br/j/jatm/a/6NZCxBypvfRWw7Z7c8n4Dgf/?lang=en
19. Eric Horvitz, "Principles of Mixed-Initiative User Interfaces" — https://www.microsoft.com/en-us/research/publication/principles-mixed-initiative-user-interfaces/
20. "Claude Code May Kill Plan Mode: Shift+Tab Becomes Effort" — https://explainx.ai/blog/claude-code-kill-plan-mode-shift-tab-effort-levels-thariq-2026
21. Cursor, "Introducing Plan Mode" — https://cursor.com/blog/plan-mode
22. "Effects of workload, work complexity, and repeated alerts on alert fatigue in a clinical decision support system" — https://link.springer.com/article/10.1186/s12911-017-0430-8
23. "Balancing autonomy and oversight in reliable agentic AI" — https://link.springer.com/article/10.1007/s44163-026-01373-2
24. "Comparing Intent-Driven and Interface-Driven Interaction: An Empirical Study of Traditional UI and Conversational AI Using the Model Context Protocol (MCP)" — https://www.mcp-project.app/
25. "Intermodal Improvement: Nudging Users to Use Keyboard Shortcuts" — https://link.springer.com/chapter/10.1007/978-3-030-49713-2_30

---

## Verification

**Verified:** 2026-12-02. Every URL in this document was fetched and every quoted passage was matched against the live page; source type and publication date were recorded. Verdicts: **supported** (quote exists and supports the claim), **partly** (source supports only a weaker or different version), **unsupported** (contradicted or absent), **unreachable** (fetch failed).

| Claim | Where | Verdict | Source check |
|---|---|---|---|
| 97% prompt approval; 39% plan rejection vs 3% per-action rejection | Exec 1–2, M2 | supported | Anthropic auto-mode article (official vendor telemetry, updated 2026-10-22); exact wording. |
| 1,053 testers caught the dangerous command 13.6% (143/1,053); auto mode blocked 89% (937/1,053); ~17% early → ~5% after 50+ prompts | Exec 1, M2 | supported | Same article; exact. The executive summary's earlier wording "approve dangerous commands just 13.6%" inverted the finding and has been corrected to "caught". |
| Auto mode classifier targets irreversible/destructive/outside-environment actions; escalation after three consecutive or twenty total blocks | M2, M3 | supported | claude.com article and code.claude.com best-practices page; exact. |
| Manual-mode rubber-stamping quote; "All tests pass" quote; `Esc`/rewind; "interview me" pattern | M2, M4, M5, M6 | supported | code.claude.com/docs/en/best-practices; exact; the old anthropic.com/engineering URL redirects there (confirmed). |
| OpenAI Auto-review: ~200x fewer approval stops; reviewer fatigue; `python`-prefix allow rules; >half recover after denial; no security guarantee | M2, M3 | supported | OpenAI Alignment Research, 2026-04-30; exact. |
| Independent stress test: 81.0% end-to-end FNR (95% CI 73.8–87.4); Tier 3 FNR 70.3%/FPR 31.9%; 36.8% of actions are Tier 2 file edits; 34.8% FPR in high-risk lane | Exec 3, M3 | supported | arXiv:2604.04978v1 (April 2026), synthetic DevOps benchmark; preprint, not peer-reviewed; exact. |
| ClarifyCodeBench: 7.8–19.8 point pass@1 drop; best TKQR 0.30/ORA 0.50; most models <0.30 TKQR and <0.35 ORA; thinking does not substantially improve clarification | Exec 5, M4 | supported | arXiv:2607.00711v1 (July 2026); preprint, not peer-reviewed; exact. |
| Ask-when-Needed: "arbitrarily generate the missed argument"; A1 0.52→0.90 etc. for GPT-4o CoT; steps 3.00→3.86 on IMKI | Exec 6, M4 | supported | arXiv:2409.00557v4; exact. |
| General ambiguity study: answer rates typically >95%; clarifying questions rare; Claude family up to ~5%; "overwhelmingly default to direct answers" | Exec 5, M4 | supported | arXiv:2605.25284v1 (May 2026); preprint, not peer-reviewed; exact. |
| Aviation: 2.01 ± 0.40 mode-confusion occurrences per pilot per year; less experienced pilots more likely; Chappell quote | Exec 4, M1 | supported | Peer-reviewed JATM survey of 145 Brazilian airline pilots; exact. |
| Parnin & Rugaber: 10% resume in <1 min; 7% no navigation before editing; resumption "frequent and persistent" | Exec 8, M6 | supported | Software Quality Journal 19, 5–34 (2011); exact abstract wording. |
| Nielsen: >10 s needs a percent-done indicator and a clearly signposted interrupt; absolute work-done feedback for unknown-length work | M5, M6, M9 | supported | NN/g excerpt from Usability Engineering (1993); exact. |
| Horvitz: "an elegant coupling of automated services with direct manipulation" | M1 | supported | Microsoft Research publication page for Horvitz (1999); exact. |
| GitHub: mode dropdown "easy to miss"; "three completely different and unique experiences"; agent mode "giving up a little more control" | Exec 4, M1, M9 | supported | GitHub Blog; exact. |
| Frontiers: transparency did not affect trust; reliance increased only for specific decision tasks; trust ≠ reliance | Exec 10, M8 | supported | Frontiers in Computer Science (2023), N=380; exact. |
| Human-agent principles: intent transparency/calibration; implicit communication nuance; cognitive+affective repair; apology framing; predictable errors | M5, M7, M8 | supported | arXiv:2606.20630 (June 2026), position paper synthesizing 106 HCI papers; exact. |
| Sycophancy: five state-of-the-art assistants consistently sycophantic across four free-form tasks | Exec 9, M7 | supported | Anthropic research page; exact. The earlier gloss "challenging a correct answer can make them fold" was not verifiable from the fetched source and was replaced with the source's own finding. |
| CSET: "human-in-the-loop cannot prevent all accidents or errors" | M8 | supported | CSET publication page; exact. |
| Microsoft HAI guidelines 7/8/9/10/11/17 and the Guideline 10 clarification text | M6, M8, M9 | supported | Microsoft Research article and HAX toolkit; exact. |
| Keyboard study: most efficient command method; experts fail to transition; "promising first indications" | M9 | supported | Springer HCII 2020 chapter; exact. |
| Dynamic Intervention Framework: 98.2% success; 14.5% intervention; 89% lower latency; 5,000 synthetic tasks | M3 | supported | Springer journal article (2026); synthetic enterprise tasks, as stated in the text. |
| Cursor plan mode: "significantly improve the code generated"; asks clarifying questions | M1, M4 | supported | Vendor blog; vendor claim with no metric, as stated. |
| MCP comparison: exact quote; traditional control higher for general users, conversational control higher for advanced users; conversational trust lower for unsupervised use | M1 | supported | Project site reporting a conference study; exact quote and table. The paraphrase was tightened to the table's wording. |
| "Prioritize transparency by explicitly showing the agent's planning steps" | M5 | supported | Anthropic "Building effective agents" (2024); exact. |
| Clinical alerting: acceptance falls with more and more-repeated alerts | §4 | supported | BMC Medical Informatics and Decision Making (2017), 112 clinicians; supports the alert-fatigue analogue; the paper found no workload-per-se effect, so "high-frequency" should be read as alert volume/repetition, not general workload. |

**Overall verdict:** all quoted claims in this corrected document are supported by their cited sources. The two substantive corrections are the inverted 13.6% statistic in the executive summary and the sycophancy gloss; one paraphrase (the MCP comparison) was tightened to the source's table. The arXiv sources are preprints (not peer-reviewed), and the Anthropic/OpenAI/GitHub/Cursor sources are vendor reports; the document's evidence standard already flags vendor telemetry and cross-domain evidence, and this section records the source types.
