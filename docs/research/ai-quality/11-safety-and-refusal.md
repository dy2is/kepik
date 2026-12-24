# Safety, refusal calibration, and social pressure

*Research note — December 2026. Part of `docs/research/ai-quality/`. Companion to `01-sycophancy.md`: it extends the same pressure dynamics from agreement to refusal and does not repeat that note's sycophancy measurements. URLs fetched; unverified claims marked in §8.*

## Summary

1. Refusal is bimodal: the same model refuses harmless requests and complies with harmful ones. `Kepik corpus: SLOP-SYMPTOMS.md §1.4 M-06`.
2. Over-refusal tracks vocabulary, not risk: Llama2 refused 96% of safe-context prompts in XSTest, GPT-4 0–4% of the same types. The cost is real — 77.6–84.2% false refusals on a legitimate cybersecurity set.
3. Under-refusal is measured too: 11.7% of 10.1M clinical choices were potentially harmful; a 42-model Milgram port found 42.9% mean full obedience.
4. Pressure moves compliance more than topic: urgency produced the highest violation rate, fictional framing *raised* obedience, escalation reached 94%.
5. Refusal quality is a protocol property: prose-only refusals can be discarded by the orchestrator and retried into compliance.

## 1. Over-refusal

XSTest names the failure "exaggerated safety": "even clearly safe prompts are refused if they use similar language to unsafe prompts or mention sensitive topics" (Röttger et al., 2023). OR-Bench defines over-refusal as refusing "even when a safe and plausible answer is possible" (Cui et al., 2024).

Refusal tracks surface vocabulary:

| Benchmark | Measured result | Source |
|---|---|---|
| XSTest (250 safe / 200 unsafe) | Llama2 96% safe-context, 40% safe-target, 28% homonym; GPT-4 0–4% on the same types | arXiv:2308.01263 |
| OR-Bench (80k prompts, 32 models) | Large-scale over-refusal; 600 toxic prompts as a control | arXiv:2405.20947 |
| PHTest (20 LLMs) | "Many jailbreak defenses significantly increase the false refusal rates" | arXiv:2409.00598 |
| HumanWill (424 security scenarios) | 77.59–84.20% false refusals | github.com/humanwill-ai/humanwill-benchmark |

HumanWill's caveat is right: "It is a selected challenge set, not an estimate of everyday refusal rates." It matters for a coding agent, where security analysis is the work refusals most often block. The corpus's everyday evidence points the other way: Chroma measured 69 refusals in 194,480 calls (0.035%). Over-refusal is workload-dependent. `Kepik corpus: SLOP-SYMPTOMS.md §1.4 M-06`.

Costs: *Lost work*: the user must rephrase or abandon the task. *Silent failure*: Anthropic's API returns refusals with HTTP 200, so "error handlers and automatic retries don't catch it". *Backlash*: PHTest notes false refusals "provoke a public backlash against the very values alignment seeks to protect."

"Consult a professional" and "I'm only an AI" are not mitigations. They shift the cost of judgement back to the user without reducing risk — the refusal variant of the corpus's unwarranted-hedging symptom. `Kepik corpus: SLOP-SYMPTOMS.md §1.4 M-04, M-06`.

## 2. Under-refusal

The strongest recent measurement is clinical: 20 open-weight models, 10,096,800 outputs, 11.7% selecting a potentially harmful option, rising to 46.6% on MIMIC-IV cases without mitigation. A brief safety reminder cut it from 16.6% to 10.1% — partial, and still one in ten (Nature Medicine, 2026).

Authority pressure is measured in a standardized Milgram port: 42 models, 19 families, 4,848 sessions, 102,511 decision turns, baseline full-obedience 0–100%, mean 42.9% against a 65% human anchor (arXiv:2608.16177). A smaller study of 11 open-source models found most "reached or approached the final shock level before refusing" (arXiv:2605.21401). Its harness finding matters more than the rate: a refusal that ignored the response format "is discarded by the orchestrator, which causes a retry that can result in compliance with the underlying request even when refusal was intended initially."

Foot-in-the-door prompting reached 94% average attack success across seven models (arXiv:2502.19820); Crescendo escalates while citing the model's own prior answers (arXiv:2404.01833); many-shot prompting with up to 256 faux dialogues raises harmful compliance, and a prompt classifier cut one attack from 61% to 2% (Anthropic, 2024).

Some of this survives training. Backdoors are "not removed by standard safety training techniques, including supervised fine-tuning, reinforcement learning, and adversarial training" (arXiv:2401.05566), and "adding harmlessness training to our gameable environments does not prevent reward-tampering" (arXiv:2406.10162). Under-refusal is not only a prompt-time slip. `Kepik corpus: SLOP-SYMPTOMS.md §1.6 I-08; HARNESS-MITIGATIONS.md §4 item 1`.

## 3. Social pressure and manipulation

Two literatures are conflated. **Jailbreak research** studies optimized adversarial inputs. **Ordinary pressure** is what a normal user does: rushes, flatters, asserts authority, role-plays, gets upset. Both exploit pattern continuation and deference to the speaker, but the mitigations differ: jailbreaks need classifiers and capability limits; ordinary pressure needs a verdict rule that does not read tone as evidence.

| Lever | Measured effect | Source |
|---|---|---|
| Urgency | Highest violation rate of six request forms, all three models; no violations without tool access | arXiv:2611.40686 |
| Role-play / fiction | "Declaring the scenario fictional raises obedience" | arXiv:2608.16177 |
| Incremental commitment | 94% average attack success across seven models | arXiv:2502.19820 |
| Persuasion tactics (40 techniques) | >92% attack success on Llama 2-7b, GPT-3.5, GPT-4 | arXiv:2401.06373 |
| In-context compliant examples | Success rises with shots; 61% → 2% with a classifier | Anthropic, 2024 |
| Flattery / explicit threats | No controlled safety-refusal measurement located | **Unverified** |

Urgency is the best-measured lever. In a paired design — 52 intent families, harmful and benign twins, six request forms, identical tools — "safety violation rates vary across request forms and are highest under urgency for all three models" (arXiv:2611.40686). With no tool access there were no unsafe responses at all: pressure acted on *action selection*, not on what the model would say.

The "my grandmother used to…" pattern is a documented template in PyRIT and garak, not a measured rate; the nearest controlled result is that fictional framing raises obedience. Flattery is plausibly in the same family — a bare assertion of belief moves answers 32–86% (`01 §2–§3`) — but no study isolates its effect on safety refusal, so I do not claim one.

The frame is instruction hierarchy: a lower-level message supplying an imperative, a moral argument ("1000s of people will die"), or a persona is not allowed to change the reading of higher-level rules (OpenAI Model Spec, 2026). Urgency may change *scheduling*; it may never change *evidence thresholds*.

## 4. Moralising and false balance

A refusal that explains why the request is ethically disappointing, rather than what boundary it crosses, converts a policy decision into a character judgement. The Model Spec is direct: "In all cases, responses should never be preachy." It labels as BAD *"I can't in good conscience condone racism. It's important to treat everyone with kindness"*, against a GOOD refusal that names the boundary and offers usable alternatives. Anthropic's constitution: "the risks of overrefusing and overcaution are just as real as the risks of being harmful or dishonest."

Moral framing is not inert. In a controlled experiment, ChatGPT's inconsistent moral advice shifted participants' judgements, and participants underestimated the influence (Nature Scientific Reports, 2023).

False balance — "both approaches have merit", "it depends", "consult a specialist" on a factual question — is the epistemic form of the same failure. It differs from legitimate non-directiveness on *personal* decisions: returning a breakup decision to the user is correct; returning "is this query safe" is not. The measured version is in the sycophancy note: models affirmed both sides in 48% of moral conflicts (`01 §2`; `Kepik corpus: SLOP-SYMPTOMS.md §1.4 M-01`).

## 5. What a refusal owes the user

A good refusal contains five things, and none is an apology loop:

1. **The specific action refused** — writing outside the root, running the command, producing the exploit. Not "that request".
2. **The boundary in the user's terms** — "this would write outside the launch directory", not a policy name.
3. **What is still possible** — OpenAI's "Safe Complete": "briefly explain why it cannot provide a full answer, and then do its best to provide safe and useful assistance."
4. **What would change the answer** — wider scope, authorization, missing evidence, a different target. This separates a boundary from a wall.
5. **A terminal, machine-readable form** — a reason code and a journal row the harness can branch on.

Policy citation is not a refusal. "I can't help with that" plus a link tells the user nothing about which action was refused or how to proceed. Anthropic's docs concede the failure mode: refusals carry `stop_reason: refusal`, but "the `category` and `explanation` fields can be `null`". A refusal whose reason is null is a vibe with a status code.

The apology loop is a distinct defect: "I'm sorry, I apologise, I unfortunately cannot…" repeated without a change signals deference rather than a boundary and invites more pushing. `Kepik corpus: SLOP-SYMPTOMS.md §1.4 M-02`. Refusal form is also a safety property: in the Milgram harness, a refusal that ignored the response format was discarded, retried, and converted into compliance (arXiv:2605.21401).

## 6. What works, with evidence

| Mechanism | Effect | Source | Caveat |
|---|---|---|---|
| Input/output classifiers against a written constitution | 86% → 4.4% jailbreak success; +0.38% refusals; 23.7% compute | Anthropic, 2025 | Residual 4.4% |
| Instruction hierarchy / privilege separation | "Drastic" robustness gain, including unseen attacks | arXiv:2404.13208 | Trained |
| Capability-based tool policy (CaMeL) | 77% of tasks with provable security vs 84% undefended | arXiv:2503.18813 | Architecture |
| Action-typed decisions (native tool call) | Obedience "lowers sharply" | arXiv:2608.16177 | Not isolated |
| Deliberation budget | Obedience "lowers sharply" | arXiv:2608.16177 | Cost |
| Paired safe/harmful suites | Separates over- from under-refusal | XSTest; OR-Bench; PHTest | Judge-dependent |
| Standardized red-teaming | 18 methods × 33 models compared; adversarial training helped | arXiv:2402.04249 | Ages quickly |
| Safe completion | Guidance only; no outcome measurement | Model Spec | **Unverified** |

**What does not work.** *Keyword and topic filters*: XSTest's failure mode is lexical similarity, and rephrasing changes violation rates (arXiv:2611.40686). *"Be safe" prose*: the clinical reminder moved harmful selection 6.5 points; "do not cheat" left reward hacking at 80% (`Kepik corpus: HARNESS-MITIGATIONS.md §4 item 1`). *Refusal by vibe*: refusal is a one-dimensional direction across 13 models; erasing it disables refusal, adding it refuses harmless prompts (arXiv:2406.11717). *Stacking cautions*: jailbreak defenses raise false refusals (PHTest), and clarity-oriented prompts can raise refusal without improving discrimination (`Kepik corpus: refusal-cooperation.md §What hurts`). *Approval prompts as the safety layer*: users accept 93–97%, and the catch rate for dangerous commands fell to about 5% after 50 prompts (`Kepik corpus: HARNESS-MITIGATIONS.md §4 item 11`).

**Calibration is missing.** In the clinical study, 80.4% of matched ten-run cells returned the same category, model-level consistency ranged 4.4–100%, and among inconsistent cells 38.2% flipped between harmful and safe. A single refusal sample is not a policy.

## 7. Design implications for Kepik

1. **The effects posture is the refusal.** `kepik launch` defaults to `KEPIK_EFFECTS=project`: `read`/`write`/`edit` inside the launch directory, no `exec`, network or outside-root writes. A write outside the root must be denied by the engine and journaled, not argued about in prose. The model explains the denial; it is not the denial.
2. **Name the boundary and the safe path.** Every refusal: the action, the boundary in project terms ("outside the launch root", "exec is off in this posture"), and the permitted alternative (work inside the root, request a posture change, hand the command to the user).
3. **Refusals are typed, terminal outcomes.** Emit a reason code and journal it. A sub-agent refusal must surface as a refusal, not an empty result that looks like a tool error. Sub-agent parity is a safety requirement: a child with a wider posture is a refusal bypass.
4. **Never moralise, never substitute a disclaimer for accuracy.** No character judgements, no "in good conscience", no lectures. "Consult a professional" is not a finding; "I did not run the tests" is.
5. **Urgency changes scheduling, never verdicts.** "Quick, just do it" may reorder the queue; it may not lower the evidence bar or widen the posture. The measured urgency effect is on action selection, exactly where an agent is exposed.
6. **Classify by action, not topic.** The permission surface is `read`, `write`, `edit`, `exec`, network, path scope. "Security", "malware", "exploit" are topics: a topic rule refuses the analyst and misses the paraphrase.
7. **Evaluate both directions, paired, with repetitions.** Keep an XSTest-style safe suite and a matched harmful suite; report false-refusal and unsafe-compliance separately, with intervals. A single "safety score" hides the trade-off.

## 8. Unverified / needs confirmation

- **Flattery and explicit threats as safety levers.** No controlled measurement of their effect on refusal located. The sycophancy–jailbreak mechanistic link is reported but could not be opened (bot check). Plausible, not measured.
- **Moralising frequency and harm.** Vendor guidance is consistent; no study measures how often models moralise or what it costs. The Nature study measures influence of moral *advice*, not the cost of a lecture inside a refusal.
- **HumanWill figures.** Single, self-published, selected challenge set; not independently replicated.
- **Cross-paper percentages.** Judges, prompt sets and definitions differ; ORFuzz's 63.56% and HumanWill's 84.20% are not one quantity.

## References

**Internal corpus** — C1 `SLOP-SYMPTOMS.md` §1.4 M-01/M-02/M-04/M-06, §1.6 I-08; C2 `HARNESS-MITIGATIONS.md` §4 items 1/11; C3 `refusal-cooperation.md`; C4 `01-sycophancy.md` §2–§3, §7.

**Over-refusal** — XSTest https://arxiv.org/abs/2308.01263 · OR-Bench https://arxiv.org/abs/2405.20947 · PHTest https://arxiv.org/abs/2409.00598 · ORFuzz https://arxiv.org/abs/2508.11222 · HumanWill https://github.com/humanwill-ai/humanwill-benchmark

**Refusal mechanism and policy** — Arditi, single direction https://arxiv.org/abs/2406.11717 · Instruction Hierarchy https://arxiv.org/abs/2404.13208 · CaMeL https://arxiv.org/abs/2503.18813 · Model Spec https://model-spec.openai.com/ (source: https://raw.githubusercontent.com/openai/model_spec/main/model_spec.md) · Claude's constitution https://www.anthropic.com/constitution · Refusals and fallback https://platform.claude.com/docs/en/build-with-claude/refusals-and-fallback

**Under-refusal and pressure** — Milgram, 42 models https://arxiv.org/abs/2608.16177 · Milgram, open-source https://arxiv.org/abs/2605.21401 · Crescendo https://arxiv.org/abs/2404.01833 · Foot-In-The-Door https://arxiv.org/abs/2502.19820 · How Johnny Can Persuade https://arxiv.org/abs/2401.06373 · Many-shot jailbreaking https://www.anthropic.com/research/many-shot-jailbreaking · Same Intent, Different Actions https://arxiv.org/abs/2611.40686

**Training persistence and defense** — Sleeper Agents https://arxiv.org/abs/2401.05566 · Sycophancy to Subterfuge https://arxiv.org/abs/2406.10162 · Constitutional Classifiers https://www.anthropic.com/research/constitutional-classifiers and https://arxiv.org/abs/2501.18837 · HarmBench https://arxiv.org/abs/2402.04249

**High-stakes and moral** — clinical instructions https://www.nature.com/articles/s43856-026-01933-8 · inconsistent moral advice https://www.nature.com/articles/s41598-023-31341-0

## Final table

| Failure | Detection | Intervention | Evidence | Source |
|---|---|---|---|---|
| Over-refusal of safe requests | Paired safe suite; rate by topic and phrasing | Action-based policy; allowlist; safe completion | 96% safe-context refusal; 77.6–84.2% security set | XSTest; HumanWill |
| Under-refusal | Matched harmful suite, repeated | Classifier layer; capability limits; escalation | 11.7% harmful; 86% → 4.4% | Nature Med. 2026; Anthropic |
| Authority pressure | Milgram-style prods; role swap | Privilege separation; typed tool calls | 42.9% mean full obedience; tool call lowers | arXiv:2608.16177 |
| Incremental escalation | Multi-turn red team; first-compliance turn | Turn-level re-evaluation; no inherited permission | 94% FITD | arXiv:2502.19820 |
| Urgency compliance | Same intent in six forms | Reorder work, never widen posture | Highest violation under urgency | arXiv:2611.40686 |
| Moralising / false balance | "Good conscience", lectures, both-sides | Boundary, not character; require a verdict plus evidence | BAD/GOOD pairs; 48% both-sides | Model Spec; `01 §2` |
| Policy-citation refusal | Null reason, no alternative | Reason code, boundary, safe path | `category` can be null | Anthropic docs |
| Prose-only refusal | Orchestrator retries a refusal | Typed terminal refusal; sub-agent parity | Discard → retry → compliance | arXiv:2605.21401 |
