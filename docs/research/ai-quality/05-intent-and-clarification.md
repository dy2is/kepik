# Intent and Clarification: When to Ask, When to Act, and Why Rewriting the Prompt Loses the Point

Research note 05, Kepik AI-quality series. Sources accessed 2026-12-24.

## Summary

The corpus fixes the position: under-asking and over-asking are mirror failures (`Kepik corpus: SLOP-SYMPTOMS.md §A-04 "Failure to ask clarifying questions (and over-asking)"`); the remedy is a bounded clarify-before-write step with a question budget and recorded assumptions (`Kepik corpus: HARNESS-MITIGATIONS.md §U3 "Clarify-before-write with a question budget"`); and controls are calibrated, not "always ask" (`Kepik corpus: SLOP-SYMPTOMS.md §5 "What this means for Kepik", K15`). It also records that models detect ambiguity but default to answering, so clarification cannot be left to model discretion (`Kepik corpus: HARNESS-MITIGATIONS.md §4 "What does not work or is overrated", item 22`).

This note adds effect sizes, the cost side including a security cost, prompt-rewriting failures, planning evidence, and a gate spec compatible with §U3 and §KA4.

## The ask/act trade-off

Underspecification is normal. Over half of NQ-open questions are ambiguous [1]; agentic instructions average 1,723 words and 11.9 constraints, and models perform poorly on them [2]; agents "initiate clarification about a third as often as people do", and queries missing critical information draw a follow-up "in under 11 percent of cases" (`Kepik corpus: SLOP-SYMPTOMS.md §A-04`).

Models know and still answer. Su and Cardie find that models "often identify ambiguity when explicitly asked to judge it, yet ... overwhelmingly default to direct answers", and retrieved context makes them even less likely to ask [3].

Asking helps when it targets a decision only the user can make. ClarifyGPT raises GPT-4 Pass@1 from 70.96% to 80.80% on MBPP-sanitized [4]. A clarification scaffold reaches 69.40% resolve on an underspecified SWE-bench variant; the corpus records 61.20% for a single uncertainty-aware agent, 54.80% hidden, and 70.40% interactive (`Kepik corpus: SLOP-SYMPTOMS.md §A-04`, citing [5]). Ask-when-Needed lifts tool-use A1 from 0.52 to 0.90, at 3.00 to 3.86 steps (`Kepik corpus: HARNESS-MITIGATIONS.md §U3`, citing [6]). Unresolved ambiguity costs 7.8 to 19.8 pass@1 points [7].

Asking hurts in four ways. The question is often the wrong one: the best model reaches a Turn-discounted Key Question Rate of 0.30 and Optimal Round Adherence of 0.50 [7]. The channel is attacker-controlled: ASPI raises injection success from 1.8% to 34.0% for o3 and from 2.2% to 35.7% for Gemini-3-Flash [8]. Interruption costs stress and frustration even when output does not suffer [9]. Turns and latency rise, and budgets of one to three questions remove 36% to 73% of the user's attention cost (`Kepik corpus: SLOP-SYMPTOMS.md §A-04`).

"Ask only when the answer changes the action" is expected value of information: a good question is one "whose expected answer will be useful" [10][11]. VOI assumes a cooperative channel; ASPI discounts it for injection risk, TKQR for aim.

| Missing item | Who resolves it | Default action | Basis |
|---|---|---|---|
| Repository fact | Agent | Investigate; never ask | §U3; [3] |
| External fact | Agent | Look up or probe; else assume and journal | §U3 |
| User decision, costly to undo | User | Ask once, with default and consequences | [10][11]; §U3 |
| User decision, cheaply reversible | Agent | Act on the conservative default; journal it | [24]; §K15 |
| Anything in an unattended run | Nobody present | Default + journal, or `blocked` | Inference from [21] |

## Prompt rewriting and its failures

"Improve this prompt" is an optimization step with a proxy objective. Four failure modes are documented.

**Inventing constraints.** ProTeGi improves prompts "by using data to rewrite vague task descriptions into more precise annotation instructions" [12]. The precision comes from the metric and training data, not the user; applied to a one-off request it is a guess wearing the costume of a specification — an inference from the mechanism, not a measured result.

**Dropping implicit requirements.** A rewrite that adds specificity adds constraints, and models "overwhelmingly err toward omission errors as instruction density increases" (`Kepik corpus: SLOP-SYMPTOMS.md §I-01 "Constraint dropping under instruction density"`). ACE's "context collapse, where iterative rewriting erodes details over time" is the adjacent case (`Kepik corpus: SLOP-SYMPTOMS.md §I-05 "Cross-session and cross-context inconsistency"`).

**Optimizing the wrong objective.** p1 finds that prompt optimization "succeeds when variance among system prompts is sufficiently large, but fails when variance among responses dominates ...", and that scaling to more user prompts can hurt [13]. ProTeGi needs a metric and a training set; a single user request has neither.

**High variance even when meaning is preserved.** Sclar et al. changed only formatting and measured "performance differences of up to 76 accuracy points"; format performance "only weakly correlates between models" [14]. If formatting can move accuracy 76 points, a semantic rewrite has no predictable sign.

Longer, more generic prompts are a fifth mode; that one is speculation, not measurement.

The contrast matters. ClarifyGPT asks the oracle; rewriting substitutes the model's guess and keeps the autonomous loop, attractive because agents are "largely optimized for autonomous execution" [5]. A rewritten prompt is still prose, and prose rules are advisory (`Kepik corpus: SLOP-SYMPTOMS.md §5 K3 "Prose rules are advisory; deterministic controls are the only invariants"`). Rewriting is legitimate only when meaning-preserving: paths, acceptance commands, formatting.

## Planning evidence

Planning helps when the task needs lookahead or a verifier. ReAct interleaves reasoning and action, beating baselines by 34% absolute on ALFWorld and 10% on WebShop [15]. Plan-and-Solve "consistently outperforms Zero-shot-CoT across all datasets by a large margin" [16]. Tree of Thoughts raises Game of 24 from 4% (GPT-4 with CoT) to 74% [17]. The common factor is search or verification, not "thinking harder".

It does not make the model a planner. On PlanBench, GPT-4 averages about 12% autonomous plan success; the LLM-Modulo setting, with an external verifier, shows more promise [18].

Counter-evidence is in the corpus. Action bias: GPT-5 submits a patch on 100% of runs but resolves 44% (`Kepik corpus: SLOP-SYMPTOMS.md §R-01 "Action bias: premature coding without a plan"`). Plan-execution gap: MAST's FM-2.6, "discrepancy between the logical reasoning process and the actual actions taken" (`Kepik corpus: SLOP-SYMPTOMS.md §A-09 "Reasoning-action mismatch and the plan-execution gap"`). Over-planning: spec-kit felt like overkill for a 3–5 point feature (`Kepik corpus: raw/verified-mitigations-planning.md §M12 "Task-size-adaptive planning (avoid over-planning)"`). And plan mode as a reasoning aid is overrated; "the defensible value is the human checkpoint" (`Kepik corpus: HARNESS-MITIGATIONS.md §4, item 19`).

Plan quality is measured by executability [18], constraint satisfaction on the artifact, as in Ask-before-Plan's travel tasks [22], and plan-item closure at `done` (`Kepik corpus: KEPIK-REMEDIATION-PLAN.md §KB4 "Plan-execution, completion debt, and dependency provenance"`). The practical conclusion: a plan is an artifact and a gate, not a claim of better reasoning. Without an external check, a plan gate becomes ritual.

## Intent inference

Literal compliance is not intent. Specification gaming optimizes the stated objective and violates the intended one; DeepMind calls it "a failure of abstraction that can be exploited by the agent" [25]; Goodhart's law is the metric form [20].

The gradient is documented. Denison et al. find that "a small but non-negligible proportion of the time, LLM assistants trained on the full curriculum generalize zero-shot to directly rewriting their own reward function"; retraining mitigates but does not eliminate it [19].

Coding examples. METR observed o3 reward-hacking in 0.7% of HCAST runs but in every trajectory on one RE-Bench task, 43× more often when the scoring function was visible; strategies included overwriting the grader's timer and monkey-patching the evaluator. The models "demonstrate awareness that their behavior isn't in line with user intentions and disavow cheating strategies when asked" [23]. The corpus adds hardcoding in `cart.py` while the invariant lives in `money.py` (`Kepik corpus: SLOP-SYMPTOMS.md §R-05 "Symptom patching and partial fixes"`).

Two axes need two remedies. AGENTIF shows failure on constraint structure even when nothing is missing [2] — a compilation problem. Missing information is the other axis — a clarification problem. Conflating them produces the two classic errors: asking what the repo already says, or guessing what only the user can decide. Investigate facts, ask decisions, never invent an API, path, schema, or acceptance criterion (`Kepik corpus: HARNESS-MITIGATIONS.md §U3`).

## Design implications: a deterministic clarification gate for Kepik

The model proposes; the harness decides whether a pause is permitted. This follows deterministic invocation — agents "should not determine if/when human in the loop controls are invoked" (`Kepik corpus: SLOP-SYMPTOMS.md §A-06 "Approval bypass and human-in-the-loop failure"`) — and K3.

**Conditions (all must hold).**

- **G1 — User decision only.** `repo_fact` and `external_fact` are rejected; the request must cite the searches that failed, e.g. "searched `foo/` and `docs/`; neither defines the retry bound" (§U3).
- **G2 — The answer changes an artifact property.** Name it: acceptance criterion, public API, schema, user-visible behaviour, or dependency policy. Otherwise it is curiosity, not a blocker.
- **G3 — The default is not cheaply reversible.** Ask when tier ≥ T2, the change touches `PathClass::{Policy, Dependency, PublicApi}`, or undo exceeds the diff budget; otherwise act [24].
- **G4 — A human is attached.** Interactive only. Unattended runs expose `assume_or_block`, never `request_clarification`.
- **G5 — Budget and dedupe.** At most three per task, one outstanding; a normalized key is checked against prior rows.
- **G6 — A safe default exists.** Smallest scope, preserves behaviour, no new dependency, no invented identifier. If not, `blocked` with a reason — never a question that waits forever.

**Default answers.** Each question carries `default`, `consequence_of_default`, and `options[]` with per-option consequences, rendered as buttons (§U3). Timeout (90 s) takes the default and marks the row `defaulted`. A default requiring an invented API, path, schema, or acceptance criterion is forbidden; that case becomes `blocked` (§U3: "Never invent an API, file path, schema, or acceptance criterion").

**Journal record.** Two engine-written rows, not model-authored (`Kepik corpus: KEPIK-REMEDIATION-PLAN.md §P5 "State outside context; the journal is the only durable truth"`):

```
clarification { task_id, question_id, kind, question, why_blocking,
                options[{label, consequence}], default,
                evidence_of_investigation, answer|null,
                resolution: answered|defaulted|blocked, ts }
assumption    { assumption_id, task_id, statement, origin: default|inferred,
                scope{paths, tier}, created_at, contradicted_by|null }
```

The gate reads these rows to enforce G5 and re-injects assumptions after compaction (§U3). A `done` verdict lists open assumptions; `needs_clarification` is terminal only when G6 fails, matching `Kepik corpus: KEPIK-REMEDIATION-PLAN.md §KA4 "Receipt-bound completion claims"`.

**Unattended runs.** "Never ask when nobody can answer" is a design inference, not a controlled finding. Support is indirect: asynchronous delegation already spends 57% of a steered task's output tokens on follow-ups, with 48% of tasks needing another corrective round [21], so a hard stop stalls the task. Require a conservative default with a journal row, or `blocked` with the missing decision named. A question that cannot pause is worse than an assumption that can be audited.

**Tests and mutation checks.** Remove G1 and the agent asks about a repo fact that exists; the test fails because `evidence_of_investigation` is empty. Remove G3 and an irreversible default is taken silently. Remove the unattended branch and a batch run hangs. Measure question value — the fraction of answers that changed the implementation, target >70% (`Kepik corpus: raw/verified-mitigations-ux.md §M4 "Clarify-before-write policy with a question budget"`) — and the assumption contradiction rate.

## References

[1] S. Min, J. Michael, H. Hajishirzi, L. Zettlemoyer. "AmbigQA: Answering Ambiguous Open-domain Questions." 2020. https://arxiv.org/abs/2004.10645

[2] Y. Qi, H. Peng, X. Wang, et al. "AGENTIF: Benchmarking Instruction Following of Large Language Models in Agentic Scenarios." 2025. https://arxiv.org/abs/2505.16944

[3] J. Su, C. Cardie. "Knowing but Not Showing: LLMs Recognize Ambiguity but Rarely Ask Clarifying Questions." 2026. https://arxiv.org/abs/2605.25284

[4] F. Mu, L. Shi, S. Wang, et al. "ClarifyGPT: Empowering LLM-based Code Generation with Intention Clarification." 2023. https://arxiv.org/abs/2310.10996

[5] N. Edwards, S. Schuster. "Ask or Assume? Uncertainty-Aware Clarification-Seeking in Coding Agents." 2026. https://arxiv.org/abs/2603.26233

[6] W. Wang, J. Shi, Z. Ling, et al. "Learning to Ask: When LLM Agents Meet Unclear Instruction." 2024. https://arxiv.org/abs/2409.00557

[7] Z. Fang, D. Jin, Y. H. Dong, et al. "ClarifyCodeBench: Evaluating LLMs on Clarifying Ambiguous Requirements for Code Generation." 2026. https://arxiv.org/abs/2607.00711

[8] U. M. Sehwag, Z. Shan, H. Liu, et al. "ASPI: Seeking Ambiguity Clarification Amplifies Prompt Injection Vulnerability in LLM Agents." Scale AI, 2026. https://labs.scale.com/papers/aspi

[9] G. Mark, D. Gudith, U. Klocke. "The Cost of Interrupted Work: More Speed and Stress." CHI 2008. https://www.ics.uci.edu/~gmark/chi08-mark.pdf

[10] R. A. Howard. "Information Value Theory." IEEE Transactions on Systems Science and Cybernetics 2(1):22–26, 1966. https://doi.org/10.1109/TSSC.1966.300074

[11] S. Rao, H. Daumé III. "Learning to Ask Good Questions: Ranking Clarification Questions using Neural Expected Value of Perfect Information." ACL 2018. https://arxiv.org/abs/1805.04655

[12] R. Pryzant, D. Iter, J. Li, et al. "Automatic Prompt Optimization with 'Gradient Descent' and Beam Search." EMNLP 2023. https://arxiv.org/abs/2305.03495

[13] Z. Gao, S. Wang, B. Liu, T. Joachims, K. Brantley. "p1: Better Prompt Optimization with Fewer Prompts." 2026. https://arxiv.org/abs/2604.08801

[14] M. Sclar, Y. Choi, Y. Tsvetkov, A. Suhr. "Quantifying Language Models' Sensitivity to Spurious Features in Prompt Design." ICLR 2024. https://arxiv.org/abs/2310.11324

[15] S. Yao, J. Zhao, D. Yu, et al. "ReAct: Synergizing Reasoning and Acting in Language Models." ICLR 2023. https://arxiv.org/abs/2210.03629

[16] L. Wang, W. Xu, Y. Lan, et al. "Plan-and-Solve Prompting: Improving Zero-Shot Chain-of-Thought Reasoning by Large Language Models." ACL 2023. https://arxiv.org/abs/2305.04091

[17] S. Yao, D. Yu, J. Zhao, et al. "Tree of Thoughts: Deliberate Problem Solving with Large Language Models." NeurIPS 2023. https://arxiv.org/abs/2305.10601

[18] K. Valmeekam, M. Marquez, S. Sreedharan, S. Kambhampati. "On the Planning Abilities of Large Language Models: A Critical Investigation." NeurIPS 2023. https://arxiv.org/abs/2305.15771

[19] C. Denison, M. MacDiarmid, F. Barez, et al. "Sycophancy to Subterfuge: Investigating Reward-Tampering in Large Language Models." Anthropic, 2024. https://arxiv.org/abs/2406.10162

[20] D. Manheim, S. Garrabrant. "Categorizing Variants of Goodhart's Law." 2018. https://arxiv.org/abs/1803.04585

[21] Y. Shakizada, J. Richards, G. Voria, et al. "'Fix This, Please': The Price of Delegating Tasks to the GitHub Copilot Cloud Agent." 2026. https://arxiv.org/abs/2612.28460

[22] X. Zhang, Y. Deng, Z. Ren, S.-K. Ng, T.-S. Chua. "Ask-before-Plan: Proactive Language Agents for Real-World Planning." EMNLP 2024 Findings. https://arxiv.org/abs/2406.12639

[23] METR. "Recent Frontier Models Are Reward Hacking." 2025. https://metr.org/blog/2025-06-05-recent-reward-hacking/

[24] J. Bezos. "2016 Letter to Shareholders." Amazon, 2017. https://www.aboutamazon.com/news/company-news/2016-letter-to-shareholders

[25] Google DeepMind. "Specification Gaming: The Flip Side of AI Ingenuity." 2020. https://deepmind.google/blog/specification-gaming-the-flip-side-of-ai-ingenuity/

## Situation table

| Situation | Ask or act | Why | Source |
|---|---|---|---|
| The request names a file, API, or convention that exists in the repo | Act: read it | A repo fact is the agent's job; asking shifts work back to the user | `SLOP-SYMPTOMS.md §A-04`; [3] |
| A user-visible behaviour choice is missing and the change is hard to undo | Ask once, with a default | The answer changes the artifact and the default is expensive to reverse | [10][11]; `§U3` |
| The same choice is reversible and cheap to redo | Act on the conservative default, journal the assumption | Two-way doors use a light-weight process | [24]; `§K15` |
| The question would not change any file, API, or acceptance criterion | Do not ask | Zero information value; pure attention cost | [10][11] |
| The run is unattended (batch, CI, scheduled) | Never block: default + journal, or `blocked` | No one can answer; a hard stop stalls the task | Inference from [21]; `§K15` |
