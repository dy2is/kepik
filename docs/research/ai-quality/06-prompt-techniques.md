# Prompt and System-Prompt Techniques: What Survives Measurement

Companion note to the Kepik corpus. The corpus settles the architecture; this note adds newer primary sources, effect sizes, and Rust-specific composition guidance. Tags: **[measured]**, **[contested]**, **[folklore]**; *corpus* marks claims the research corpus already established.

## Summary

The corpus thesis holds and is not overturned: **instruction architecture is a probabilistic prior; the harness is the enforcement layer** (Kepik corpus: HARNESS-MITIGATIONS.md §0 item 11; KEPIK-REMEDIATION-PLAN.md §2 P3, P11). New evidence sharpens three points.

1. **Specification beats assertion.** A stated output format was worth 8.6–12.1 accuracy points (p<0.001, 19,800 runs per condition); persona labels were worth nothing across 2,410 questions.
2. **Density, not length, is the failure mode.** IFScale's 68% at 500 instructions is joined by premise ordering (>30% swing) and format sensitivity (up to 76 accuracy points).
3. **Hierarchy is trained, not written.** Training gives large robustness gains and still leaves ~6% failures; precedence belongs once in the prompt and in the daemon.

## Corpus baseline (already established — summarised, not re-researched)

- **Short, layered, audited core.** Under 200 lines, an admission test ("could the agent derive this from the code?"), path-scoped addenda, stale/contradictory-line audit, and a deterministic enforcement table mapping every "must never" to a hook, deny rule, or permission (Kepik corpus: HARNESS-MITIGATIONS.md §1 P1, "Short, layered, audited instruction architecture").
- **Scope, examples, evidence, anti-sycophancy.** Smallest change, reuse before write, no unrequested files/dependencies/abstractions, stop at ~20 lines or a new file; compliant/non-compliant pairs beat abstract quality words; claims carry `VERIFIED`/`INSPECTED`/`ASSUMED`; premise checked before agreement (Kepik corpus: HARNESS-MITIGATIONS.md §1 P2 "Explicit scope and quality contract with stop-and-propose", P3 "Contrastive examples, canonical vocabulary, and an evidence-bearing output contract").
- **Density and format are already documented.** IFScale's 68% with earlier-instruction bias, Chroma's length degradation, and the U-shaped position curve are the corpus's base (Kepik corpus: HARNESS-MITIGATIONS.md §4 items 5 and 17; SLOP-SYMPTOMS.md H-01, H-03); format penalties are contested (SLOP-SYMPTOMS.md H-06).

## Evidence table

Rows citing a paper are new to the corpus; rows citing the corpus are pointers.

| Technique | Effect | Source | Caveat |
|---|---|---|---|
| Explicit output contract | **[measured]** Removing the format suffix cost 8.6 points (GPT-4o), 12.1 (4o-mini) on GPQA-Diamond, p<0.001 | Meincke et al. 2025, Wharton | One benchmark, two models, not peer-reviewed |
| Verifiable constraints | **[measured]** IFEval: 25 constraint types, ~500 prompts, programmatic scoring, no judge bias | Zhou et al. 2023 | Short synthetic constraints, not agent tasks |
| Format sensitivity | **[measured]** Up to 76 accuracy points across meaning-preserving formats; persists with scale and instruction tuning | Sclar et al. 2024 | Few-shot tasks; rankings correlate weakly across models |
| Many-shot exemplars | **[measured]** Many-shot beats few-shot broadly and can override pretraining bias; cost linear | Agarwal et al. 2024 | 2–5 exemplars is a different regime: format anchoring only |
| Provenance marking | **[measured]** Delimiting/datamarking cut indirect-injection success from >50% to <2% | Hines et al. 2024 | Synthetic attacks; adaptive attacks erode it |
| Persona labels | **[measured, null]** 162 personas × 4 model families × 2,410 questions: no gain; best-persona selection ≈ random | Zheng et al. 2024; corpus §4 item 13 | Factual QA; a one-line behavioural role is still fine |
| Instruction ordering | **[measured]** Permuting premises costs >30%; best when order matches required reasoning order | Chen et al. 2024 | Premises, not instructions; same position mechanism |
| Reason-then-answer | **[measured]** Zero-shot CoT: MultiArith 17.7→78.7, GSM8K 10.4→40.7, but MMLU near-identical without it | Kojima et al. 2022; Sprague et al. 2024 | 2022 models; gains concentrate in math/symbolic |
| Self-consistency | **[measured]** +17.9 GSM8K, +11.0 SVAMP, +12.2 AQuA, +6.4 StrategyQA | Wang et al. 2022 | N× cost; needs discrete answers |
| "Verify your answer" without an oracle | **[measured, negative]** Intrinsic self-correction fails or degrades; corpus already bans it as verifier | Huang et al. 2023; corpus §4 item 2 | Execution-based checks are the exception |
| Rubrics | **[measured]** Rubric rewards beat Likert judges by up to 31% (HealthBench), 7% (GPQA-D) | Viswanath et al. 2025 | Training-time RL; prompt-time gains unestablished |
| Emotional stimuli | **[contested]** Claimed 8.00% relative (Instruction Induction), 115% (BIG-Bench), 10.9% human-rated, 45 tasks | Li et al. 2023 | Stimuli bundle instruction with affect; no clean replication located |
| Urgency in code tasks | **[measured, negative]** Urgency framing associated with lower correctness and security on LiveCodeBench, SWE-bench Verified | Deaconu et al. 2026 | Five open-weight models; association, not clean causality |
| Anti-sycophancy phrasing | **[measured]** Reframing statements as questions beat a plain "don't be sycophantic" instruction | Luettgau et al. 2026 | Advisory QA; coding transfer untested |

## Instruction hierarchy

The corpus already cites the diagnosis: models treat system text and untrusted third-party text as roughly equal priority (Kepik corpus: SLOP-SYMPTOMS.md I-06 "Instruction-conflict mishandling", I-08 "Negative-constraint loss").

**The primary source is a training result, not a prompt recipe.** Wallace et al. (OpenAI, 2024) teach a hierarchy through targeted data generation and report that it "drastically increases robustness" — including on unseen attack types — "while imposing minimal degradations on standard capabilities". No prompt clause substitutes for that training.

**The 2026 successor quantifies the ceiling.** IH-Challenge: +10.0% average robustness across 16 in-distribution, out-of-distribution, and human red-teaming benchmarks (84.1% → 94.1%) for GPT-5-Mini, unsafe behaviour 6.6% → 0.7%. About 6% still fails; a layered prompt assumes residual failure, not zero.

**Tier count binds.** A benchmark with up to 12 privilege tiers found frontier models at roughly 40% accuracy (Kepik corpus: HARNESS-MITIGATIONS.md §1 P1, ManyIH). Kepik's chain is short: system/developer > user > repository data > tool output > derived views (Kepik corpus: KEPIK-REMEDIATION-PLAN.md §3.3 KB3).

State precedence **once**, in the static core. Enforce consequences outside the prompt: `KEPIK_EFFECTS=project`, no `exec`, no network, no writes outside the launch root are capability facts the prompt only describes. AgentDojo (97 tasks, 629 cases) found attacks break some security properties but not all, and models fail many tasks even without attacks.

## Length and dilution

The corpus has the load-bearing numbers: 68% at 500 instructions with earlier-instruction bias (Kepik corpus: HARNESS-MITIGATIONS.md §4 item 5), length degradation across 18 models, a U-shaped position curve.

- **Redundancy, not tokens.** IFScale degrades with simultaneous constraints, not raw length. Twenty rules saying "be careful" are twenty competing instructions with one bit of information. P1's admission test is the right filter.
- **Ordering alone moves accuracy >30%.** Chen et al. changed only premise order and lost over 30% on deductive tasks. Order rules by application sequence, not by how important they feel.
- **A generic system prompt is close to inert.** Removing it did not noticeably change GPQA accuracy (Meincke et al., fn. 1). Only specific content — paths, commands, contracts, prohibitions with mechanisms — earns its tokens.

Budgets consistent with the corpus: static core ≤200 lines (P1), derived `quality_contract` <1,000 tokens (KB3), a canary rule that survives to turn 50. A rule that no canary, conflict-matrix pair, or hook-violation test can check is prose for the author's comfort.

## Cargo cult

- **Persona stacking.** Measured null at scale; the corpus rejects it as a capability upgrade while allowing a one-line behavioural role (Kepik corpus: HARNESS-MITIGATIONS.md §4 item 13 "Persona engineering as a capability upgrade").
- **Tipping and threats.** No controlled study located for tipping; the closest test of hostile framing — eight influence tactics, five open-weight models, LiveCodeBench and SWE-bench Verified — associated urgency framing with lower correctness and security.
- **Emotional appeals / "take a deep breath".** EmotionPrompt's gains come from stimuli that bundle an instruction with affect, and the headline magnitudes were not cleanly replicated. Sentiment studies (Prompt Sentiment, 2025) find the reliable effect is stylistic: positive framing tends to increase verbosity, negative framing tends to reduce factual accuracy.
- **Politeness and "IMPORTANT".** Politeness was null in the only controlled test found; emphasis is not enforcement — a rule without exceptions belongs in a hook (Kepik corpus: HARNESS-MITIGATIONS.md §4 item 3).
- **Prohibition walls.** Adherence declines as constraints accumulate, and prohibitions are the weakest form even before density (Kepik corpus: SLOP-SYMPTOMS.md I-08).

Information beats pressure: write a specification, not a pep talk.

## Evaluation methodology

The corpus already mandates paired A/B, a protected non-regression floor, a private rotating holdout, and default-off (Kepik corpus: KEPIK-REMEDIATION-PLAN.md §2 P9, §3.1 K0.1; HARNESS-MITIGATIONS.md §1 E2). Three traps explain most false prompt wins.

1. **Format confounding.** Up to 76 points of spread across meaning-preserving formats (Sclar). An A/B changing wording *and* formatting is uninterpretable. Change one variable.
2. **Pass-standard shopping.** "Passing" can mean 100%-of-100 runs, 90%, or 51%; the choice changes which models look competent.
3. **Tuning on the test.** A prompt optimised on 20 visible tasks is a classifier fitted to 20 points. Hold out a third, re-run on fresh tasks, keep a regression suite of previously failing prompts.

Two Rust-specific rules: use the harness as oracle (`cargo test --workspace --locked --no-fail-fast`, `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`), not an LLM judge; and record the prompt hash with every result. Prompt edits are code changes — same review, tests, rollback.

## Recommended layered architecture for Kepik

KB3's assembly model with prompt budgets, not a second architecture (Kepik corpus: KEPIK-REMEDIATION-PLAN.md §3.3 KB3; HARNESS-MITIGATIONS.md §1 P1). One assembly owner (`memory/context_assembly.rs`), one precedence order, one budget, no layer writable by the model. Practitioner guidance agrees on shape rather than volume: Anthropic warns against stuffing "a laundry list of edge cases" into a prompt, and OpenAI's GPT-4.1 guide recommends three reminders — persistence, tool use, planning — not a rule wall.

| Layer | Contents | Budget | Why here |
|---|---|---|---|
| A. Static core | Identity, precedence, effects boundary, quality-contract pointer | ≤600 tokens | Stable prefix, cacheable, non-negotiables first |
| B. Derived contract | Tier, obligations, visible acceptance commands, allowed/forbidden/protected paths, change-set hash, last verdict | <1,000 tokens | Rebuilt from journal rows; survives compaction |
| C. Path-scoped addenda | Conventions for `kepik-daemon`, `kepik-tui`, `kepik-core`, tests | small, on demand | Keeps the core short |
| D. Task block | Objective, acceptance criteria, relevant files, explicit non-goals | variable | Last, adjacent to the user turn |
| E. JIT retrieval | Repo map, symbol index, file reads | variable | Retrieval over preloading (Kepik corpus: HARNESS-MITIGATIONS.md §4 item 17) |

Composition rules:

- **State precedence once, in A.** B–E never restate it differently.
- **Convert prohibitions into mechanisms, then describe the mechanism.** "Do not use `unsafe`" becomes `#![forbid(unsafe_code)]` plus a clippy deny; "do not add dependencies" becomes a lockfile check plus "propose the dependency and wait". The prompt then says what the agent *can* do — the form the negation evidence favours (Kepik corpus: SLOP-SYMPTOMS.md I-08).
- **Keep the Rust commands exact and few:** `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`; `cargo test --workspace --locked --no-fail-fast`; `cargo build --workspace --release --locked`. A command the agent can run beats ten adjectives it cannot.
- **Encode product law as a constraint.** `kepik-tui` is daemon-only (no `kepik-core`, no local engine/journal/provider), default `ws://127.0.0.1:8791`, state root `~/.kepik` — checkable facts in A, with a TUI-crate test that fails on a `kepik-core` dependency.

## MUST / SHOULD / AVOID for a coding agent's system prompt

| | Rule | Why |
|---|---|---|
| **MUST** | State effects boundary and precedence once, in the static core | Hierarchy is trained, not written (Wallace et al. 2024); ~6% residual failure |
| **MUST** | Specify the output contract and required evidence | Largest measured single-prompt effect (Meincke et al. 2025) |
| **MUST** | Mark repository and tool content as data, never instructions | >50% → <2% injection success (Hines et al. 2024) |
| **MUST** | Put the task block last; keep the core under budget | Position curve; density decay (IFScale 68% at 500) |
| **MUST** | Bind verification to execution, not re-reading | Intrinsic self-correction fails (Huang et al. 2023) |
| **SHOULD** | Give 2–4 exemplars of answer *shape*, not content | Few-shot format anchoring; overfitting risk |
| **SHOULD** | Phrase constraints positively, naming the alternative behaviour | Negation weakness (Truong et al. 2023); corpus I-08 |
| **SHOULD** | Reason before acting on symbolic Rust work; answer directly on mechanical edits | CoT helps math/symbolic, ~nothing on MMLU (Sprague et al. 2024) |
| **SHOULD** | Use a reframe procedure against sycophancy | Beat "don't be sycophantic" (Luettgau et al. 2026) |
| **AVOID** | Persona stacking and status claims | Null across 2,410 questions (Zheng et al. 2024) |
| **AVOID** | Tipping, threats, urgency, emotional appeals | No support; urgency measurably hurt code correctness/security |
| **AVOID** | Prompt text as security or quality control | Attacks succeed against prompt-only defences (AgentDojo; corpus §4 item 1) |

## References

1. Wallace, E., Xiao, K., Leike, R., Weng, L., Heidecke, J., Beutel, A. *The Instruction Hierarchy: Training LLMs to Prioritize Privileged Instructions*. OpenAI, 2024. https://arxiv.org/abs/2404.13208
2. *IH-Challenge: A Training Dataset to Improve Instruction Hierarchy on Frontier LLMs*. OpenAI, 2026. https://arxiv.org/abs/2603.10521
3. Zhou, J. et al. *Instruction-Following Evaluation for Large Language Models* (IFEval). Google, 2023. https://arxiv.org/abs/2311.07911
4. Sclar, M. et al. *Quantifying Language Models' Sensitivity to Spurious Features in Prompt Design*. ICLR 2024. https://arxiv.org/abs/2310.11324
5. Meincke, L., Mollick, E., Mollick, L., Shapiro, D. *Prompting Science Report 1: Prompt Engineering is Complicated and Contingent*. Wharton, 2025. https://arxiv.org/abs/2503.04818
6. Zheng, M., Pei, J., Logeswaran, L., Lee, M. et al. *When "A Helpful Assistant" Is Not Really Helpful*. EMNLP Findings 2024. https://aclanthology.org/2024.findings-emnlp.888/
7. Agarwal, R. et al. *Many-Shot In-Context Learning*. NeurIPS 2024. https://arxiv.org/abs/2404.11018
8. Hines, K. et al. *Defending Against Indirect Prompt Injection Attacks With Spotlighting*. Microsoft, 2024. https://arxiv.org/abs/2403.14720
9. Debenedetti, E. et al. *AgentDojo*. NeurIPS 2024. https://arxiv.org/abs/2406.13352
10. Chen, X. et al. *Premise Order Matters in Reasoning with Large Language Models*. 2024. https://arxiv.org/abs/2402.08939
11. Jaroslawicz, D., Whiting, B., Shah, P., Maamari, K. *How Many Instructions Can LLMs Follow at Once?* 2025. https://arxiv.org/abs/2507.11538
12. Kojima, T. et al. *Large Language Models are Zero-Shot Reasoners*. NeurIPS 2022. https://arxiv.org/abs/2205.11916
13. Sprague, Z. et al. *To CoT or not to CoT?* 2024. https://arxiv.org/abs/2409.12183
14. Wang, X. et al. *Self-Consistency Improves Chain of Thought Reasoning*. ICLR 2023. https://arxiv.org/abs/2203.11171
15. Huang, J. et al. *Large Language Models Cannot Self-Correct Reasoning Yet*. ICLR 2024. https://arxiv.org/abs/2310.01798
16. Viswanath, A. et al. *Rubrics as Rewards*. 2025. https://arxiv.org/abs/2507.17746
17. Li, C. et al. *Large Language Models Understand and Can be Enhanced by Emotional Stimuli*. 2023. https://arxiv.org/abs/2307.11760
18. Truong, T. H., Baldwin, T., Verspoor, K., Cohn, T. *Language models are not naysayers*. \*SEM 2023. https://aclanthology.org/2023.starsem-1.10/
19. Deaconu, A., Gupta, A., Basha, M., Haydu, N. *Do influence tactics matter?* Empirical Software Engineering, 2026. https://doi.org/10.1007/s10664-026-10934-z
20. Luettgau, L. et al. *Ask don't tell: Reducing sycophancy in large language models*. UK AISI, 2026. https://arxiv.org/abs/2602.23971
21. *Prompt Sentiment: The Catalyst for LLM Change*. 2025. https://arxiv.org/abs/2503.13510
22. Anthropic. *Effective context engineering for AI agents*. 2025. https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents
23. OpenAI. *GPT-4.1 Prompting Guide*. 2025. https://cookbook.openai.com/examples/gpt4-1_prompting_guide
