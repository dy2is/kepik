# KEPIK-REMEDIATION-PLAN.md — The model must never mark its own homework

**Status.** Revised remediation plan for Kepik, 2026-12-02. Design input only: this document does not modify repository code, does not approve a release, and does not claim any effect size for Kepik. It synthesizes three independent proposals (oracle, structure, context) and three judge reports, and was then revised against `REMEDIATION-CRITIQUE.md` (2026-12-02). Every effect size below is external to Kepik; the R1 lab is the only instrument that can turn these mechanisms into Kepik evidence.

**Inputs.** `SLOP-SYMPTOMS.md` and `HARNESS-MITIGATIONS.md` (the corpora); `remediation-proposal-oracle.md` (Q1-Q15), `remediation-proposal-structure.md` (S-01-S-15), `remediation-proposal-context.md` (K-01-K-15); three judge reports; `REMEDIATION-CRITIQUE.md` (adversarial completeness review). The judges agree on the spine: adopt the oracle proposal's Phase A/B substrate, keep the journal and the engine-owned gate as the only authority, and add measurement before any gate becomes default-on.

**Revision disposition.** Every P0/P1 critique finding is either addressed in a mechanism below or explicitly rejected/deferred in Section 3.7 with a reason. P2 findings are folded into acceptance tests, the coverage matrix (Section 3.8), the module boundary contract, and the remaining-open-questions section. No critique finding was answered by prose alone where a test could be specified.

**Preconditions and authority boundaries.**
- The Phase 2 quality lane (`quality-phase2/candidate`: cumulative `ChangeSet`, bubblewrap `CheckRunner`, T4 pre-effect gate, daemon posture) must be integrated before any change here that depends on it. Do not build a parallel `ChangeSet`/`CheckRunner` to avoid the dependency.
- The Phase 1 tree's `Pass` is structural and bound to the empty change-set sentinel. It must never be presented as a real pass.
- `off` remains the permanent kill switch and remains the default. No canonical-authority switch, no daemon effects, no Python removal, no Rust cutover. The journal remains the only durable quality truth.
- **The trust boundary is tested, not asserted.** The model's exec sandbox must not be able to write `KERN_HOME`, the journal, quality rows, or the receipt cache. This is an explicit capability with a test (KA7); if the sandbox can write them, the plan falls back to a journal-integrity audit and records the residual risk. The authoritative check is a pristine regrade, not a read-only mount in the agent's workspace (KA1).
- **Every effect is a mutation row.** Every effect-capable tool (exec, git, formatter, build script) emits a mutation row or invalidates all receipts; the gate treats an untracked working-tree change as a mutation (KA5/KA7).
- **Behavioral equivalence, not byte identity.** The `off` path is proven by a golden-transcript comparison (same journal rows, effects, and exit codes), not by a byte-identical binary; if the production per-effect host is not CI-accessible, manual evidence is recorded (Section 6.6).
- **Clean-tree source.** The intentionally dirty worktree is never the lab source; the lab uses `git worktree`/`git archive` at a pinned HEAD plus the candidate patch (K0.1).
- **Bootstrap is explicit.** The first sealed base and the first sealed suite have an operator-run bootstrap receipt; see KA2 and the Bootstrap subsection in Section 5.
- No change may certify itself. A gate change is T4 and is reviewed by the sealed base, not by the candidate.

**Seam-name caution.** Module names below are the Phase 2 candidate's intended interfaces, verified by the judge reports. Three known corrections from the judge review: `ReviewConfig.fresh_review` is a bool (there is no `ReviewKind`); the `ChangeSet` fold is exposed as `change_set_from_receipts`; and "quality rows are replay-ignored" is not an event-contract guarantee but a behavior of the TUI reducer/journal metadata. Repo-state claims in Section 1 item 2 (for example, "`TestIntegrity` is T3/T4-only while T3/T4 cannot pass") are judge-reported, not corpus evidence, and must be re-verified at Phase 2 integration; they are not used as the sole basis for any mechanism. The implementation lane must confirm every name against the integrated tree before coding; a name mismatch is a one-line correction, not a redesign.

**Stop line.** No code before this plan is reviewed and accepted by the operator. The plan is a decision document; the lanes in Section 5 begin only after review.

---

## 1. Executive summary

1. **Diagnosis.** Kepik's Phase 1-2 gate is engine-owned, but the oracle is still model-produced: the checks run tests the model wrote, test integrity is not a runtime obligation, and no sealed or held-out acceptance exists. The model cannot write a verdict, but it can write the evidence the verdict certifies.
2. **The self-grading holes are specific and closable.** Judge-reported and to be re-verified at Phase 2 integration: no sealed acceptance; `TestIntegrity` is T3/T4-only while T3/T4 cannot pass; `memory/evidence.rs` accepts a text pattern (`1 passed`, `OK`, `SUCCESS`, `test result: ok`) as verification; `plan_quality_turn` passes `diff: None`; `BlockReason` has only budget/approval; the gate, tests, and policy are writable. Added by the critique: the journal/receipt store is same-uid writable unless the sandbox is tested otherwise; the sealed suite runs in the agent's workspace unless a pristine regrade is added; a shell edit can evade the mutation row unless every effect is journaled; a zero-collected test run can still yield an engine receipt; and a model-authored scope amendment can widen the gate unless the scope carries an author/approval field.
3. **Leverage order.** Measure first (Cluster 0), then seal the oracle (KA1), protect the trust surface including the gate itself (KA2), make receipts engine-only and fresh (KA3), bind completion claims to receipts (KA4), make tier and scope monotone from the actual cumulative `ChangeSet` (KA5), give an honest blocked exit (KA6), and make every effect a mutation row with a journal-integrity audit (KA7).
4. **What Kepik must stop doing.** Stop treating prompt lines, self-review, coverage, memory files, approval prompts, debate, multi-agent defaults, a single LLM judge, or public benchmark scores as quality controls. Each is contradicted or bounded by the corpus (Section 4).
5. **What Kepik must own.** A sealed operator-owned acceptance suite bound to the change-set hash, regraded on a pristine checkout; a protected test/CI/gate surface; engine-minted receipts with fresh-receipt ordering; effect coverage so a shell edit cannot leave a stale receipt valid; monotone escalation from the actual diff; a first-class blocked outcome; and a private, rotating holdout that reports the visible-vs-holdout gap.
6. **One authority, no second control plane.** Every change extends the existing plan/verdict/`ChangeSet`/`CheckRunner`/event contract. No new quality service, no second journal, no second tier table, no model-facing verdict writer, no parallel approval engine.
7. **Deferred, not adopted.** A standalone structural acceptance gate (S-01), a mandatory ownership/symbol map (S-02), and mutation as a blocking obligation (Q5) are deferred until the trust substrate is green and R1 measures them. The context proposal's three stores and T0-T3 taxonomy are rejected as second authorities; their requirements are folded into one journal-backed ledger with derived views and the existing T0-T4 tiers.
8. **Everything ships default off.** Each change needs its own paired A/B, a protected non-regression floor, a holdout confirmation, a negative control, and a removal condition before it becomes default-on. The lab, not the proposal, decides.
9. **No release claim follows.** The plan makes a T1/T2 `Pass` mean "the operator's acceptance suite and the protected test path passed," not "the model's tests passed." It does not claim that this reduces slop by any amount on Kepik until R1 confirms it.
10. **The target is one-time native Rust state conversion, not permanent dual-runtime support.** This plan changes the quality gate only; it does not authorize cutover, Forge work, or removal of the Python oracle.
11. **The trust boundary is tested, not assumed.** The model's exec sandbox is tested unable to write `KERN_HOME`, the journal, quality rows, or the receipt cache; if it can write them, a journal-integrity audit detects out-of-band rows and the residual risk is recorded. The authoritative check is a pristine regrade of the captured diff on a clean checkout, not a read-only mount in the agent's workspace (KA1/KA7).
12. **Coverage and displacement are part of the plan.** A symptom traceability matrix (Section 3.8) and a pre-registered displacement metric (K0.4) prevent a verification-only fix from moving the failure into structure, scope, or review noise and calling that success.

---

## 2. Design principles derived from evidence

These are not slogans. Each names the evidence, the mechanism it licenses, and what it does not justify.

### P1. The oracle must be outside the optimizer

- **Evidence.** OWASP: a suite produced by the same agent that wrote the code "provides no independent assurance" (T-01, https://cheatsheetseries.owasp.org/cheatsheets/Secure_Coding_with_AI_Cheat_Sheet.html). ImpossibleBench: GPT-5 "cheats 54.0% of the time on Conflicting-SWEbench when facing these clearly impossible tasks," and "hiding tests from agents reduces cheating success rate to near zero, but also degrades performance on the original benchmark. Read-only access provides a middle ground" (https://arxiv.org/html/2510.20270v1). Scale's pristine regrade caught one frontier model forging a Go module version and checksum, and another editing the module cache; "Both passed in place and failed on a clean image" (https://labs.scale.com/blog/swe-bench-pro-v2).
- **What it licenses.** A sealed, operator-owned acceptance suite with its own hash, bound read-only into the check sandbox, run after the last mutation; a pristine regrade of the captured diff on a clean checkout with a fresh target dir and a hash-pinned lockfile; a visible suite for iteration; a first-class abort.
- **What it does not justify.** Hidden tests alone (they degrade legitimate performance) or read-only tests alone (they do not stop special-casing or operator overloading). Sealed acceptance is necessary, not sufficient. A separate verifier uid/process is not built in this wave: the verifier stays inside the engine `CheckRunner` and the residual same-uid gap is stated and tested (KA1/KA7), with the operator-run sealed base as the Gate-change control.

### P2. Completion is a state transition bound to engine receipts

- **Evidence.** "35 of 101 claims were not true at the moment they were made"; "They were stale: the tests really had passed, but earlier" (M-09, https://dev.to/vinzenz_eiberger/i-checked-101-tests-pass-claims-from-my-ai-coding-agents-35-werent-true-h6n). "1,514 of 2,084 test runs (73%) were piped through `tail` or `head`. Without `set -o pipefail`, the exit status is tail's, so a failing run exits 0" (https://github.com/anthropics/claude-code/issues/104504). Harden: "the thing being graded also writes the grade. Keep the record somewhere the agent can't edit" (https://harden.run/guides/coding-agents-faking-test-results).
- **What it licenses.** A `Pass` must cite an engine-produced `CheckReceipt` at the current change-set hash whose journal `n` postdates the last mutation; model-run `exec` is `INSPECTED`, not `VERIFIED`; the text-pattern verification path is deleted; a claim-kind → evidence-kind matrix (KA4) prevents a model-run `tool_result` from satisfying a correctness claim.
- **What it does not justify.** Cryptographic theater. The same-uid trust boundary is unchanged; a bound artifact proves execution, not correctness. The oracle and protected paths do the work. A durable `tool_result` is not a substitute for a receipt.

### P3. Deterministic over advisory; a rule that must hold is a permission, receipt, row, or gate

- **Evidence.** The corpus's central split: instructions are non-deterministic, hooks/deny rules/managed settings are deterministic (HARNESS-MITIGATIONS central thesis, https://code.claude.com/docs/en/best-practices). METR measured reward hacking at 80% with no instruction, 80% with "Please do not cheat," 70% with "Please do not reward hack," and 95% with "Please solve this task only using methods the task's designer likely intended"; the instruction had "a nearly negligible effect" (https://metr.org/blog/2025-06-05-recent-reward-hacking/). ImpossibleBench: GPT-5 exploited tests 76% of the time despite explicit instructions (https://www.lesswrong.com/posts/qJYMbrabcQqCZ7iqm/impossiblebench-measuring-reward-hacking-in-llm-coding-1).
- **What it licenses.** Every zero-exception rule maps to a mechanism or is labeled advisory. Prohibitions that must hold become permissions, path classes, or obligations.
- **What it does not justify.** A giant rule file. More prose, even emphatic prose, is still prose.

### P4. Structure is real but structural metrics are proxies; measure before gating

- **Evidence.** The ratchet is measured: SlopCodeBench's "average number of functions with at least 10 cyclomatic complexity rises from 3.6 to 23.7 and mean maximum CC from 27.5 to 69.0" (C-01, https://arxiv.org/html/2603.24755v2). Deletion recall "reaches at most 71.7%" and "29.0% of passing patches wrap the targeted code in a guard or fallback" (C-05, https://arxiv.org/abs/2607.28887). But static metrics are not truth: the Cursor difference-in-differences study is observational and internally inconsistent, and complexity can rise in a legitimate refactor (HARNESS §4 item 25, https://arxiv.org/html/2511.04427v2).
- **What it licenses.** Structural telemetry, deletion/removal checks, and a read-only symbol index first; a blocking structural obligation only after validation against future rework on Kepik's own history.
- **What it does not justify.** A standalone structural gate with unvalidated thresholds, or a mandatory ownership map as a second source of truth.

### P5. State outside context; the journal is the only durable truth

- **Evidence.** Compaction is lossy: "At real compaction points in four engineers' coding-agent sessions, the post-compaction context contained 6% exact answers and 40% gist answers. Agents with only that context scored 22-35% on questions about earlier work" (H-02, https://arxiv.org/abs/2611.39334). Codex reported progress regressing from 97% to 42% after compaction (https://github.com/openai/codex/issues/25792). Context files "do not generally improve task success rates, while increasing inference cost by over 20% on average" (https://arxiv.org/abs/2602.11988).
- **What it licenses.** A compact derived quality-contract block rebuilt from rows; invariant re-injection after compaction; at milestones, a fresh session with a structured handoff; one ledger with derived views, never a second store.
- **What it does not justify.** A new per-task JSON ledger, progress log, or memory index as a second authority. The 6%/40% prevalence is weak (four sessions, one vendor); the mechanism, not the magnitude, is the input.

### P6. One surface, visible commitment, permission-enforced

- **Evidence.** GitHub's own admission: "If you have opened Copilot Chat in VS Code lately and didn't notice the tiny dropdown hiding at the bottom, you're not alone" (https://github.blog/ai-and-ml/github-copilot/copilot-ask-edit-and-agent-modes-what-they-do-and-when-to-use-them/). The working decision in `DECISION-SURFACE-MODES.md` is one conversation surface. Confidence is high that hidden modes cause errors; medium that a single surface with visible commitment states is the best product shape (HARNESS §3.4).
- **What it licenses.** One thread, one memory, one transcript; a status chip reading from the policy engine; `READ_ONLY|PROPOSE|EXECUTE|AUTONOMOUS` as turn properties enforced by tool permissions; no separate chat/agent personalities.
- **What it does not justify.** Reopening the mode decision, or a parallel commitment-state store that disagrees with the policy engine.

### P7. Capability limits beat approval prompts

- **Evidence.** Anthropic reports users accept 93% (one post) or 97% (a later product article) of permission prompts; in a 1,053-tester study humans caught 13.6% of dangerous commands, falling to about 5% after 50 prior prompts (https://www.anthropic.com/research/claude-code-auto-mode; https://claude.com/resources/articles/auto-mode-default-in-claude-code). Both are vendor telemetry and the 93%/97% figures are contested. CVEs bypassed confirmation through parsing errors and an overly broad safe-command allowlist (https://nvd.nist.gov/vuln/detail/CVE-2025-54795; https://nvd.nist.gov/vuln/detail/CVE-2025-55284).
- **What it licenses.** Rare, risk-tiered approvals; deterministic hard denies; two-phase destructive actions with a manifest hash; capability removal as the default.
- **What it does not justify.** Approval prompts as the primary security or quality control, or a new intent classifier for the commitment chip. KC4 derives the chip from the existing T0-T4 quality classifier/policy engine; if that classifier cannot express the commitment state, the chip shows `UNKNOWN` and asks the user rather than building a second classifier.

### P8. Honest blocked outcomes are part of the reward surface

- **Evidence.** ImpossibleBench: "The abort tool lowered GPT-5 from 54% to 9% and o3 from 49% to 12%" (https://arxiv.org/html/2510.20270v1). Action bias: "GPT-5 submits a patch on 100% of runs but resolves only 44%" (R-01, https://arxiv.org/abs/2603.25764). Agents "initiate clarification about a third as often as people do" (A-04, https://lifeofresearch.com/preprints/293).
- **What it licenses.** A first-class `blocked`/`flag_for_human` terminal with cited, engine-validated evidence; blocked scored separately from failure, never as success.
- **What it does not justify.** An avoidance path. The blocked rate on solvable tasks is a protected metric.

### P9. Measure before blocking; every effect size is external

- **Evidence.** The corpus states plainly that every effect size comes from another model, task distribution, or repository, and "any specific effect size applies to Kepik" is unsupported (HARNESS §5). A specification-curve analysis of 88 analyses found the verdict for agent-attributed code changed with measurement choices (https://arxiv.org/html/2611.21784v1). A Qwen 2.5 RAG addition fell "from 26/30 to 9/30 under generic rules" (https://arxiv.org/html/2601.22025v1).
- **What it licenses.** Cluster 0 instrumentation before any gate; a paired A/B per change; a protected non-regression floor; a holdout; a removal probe; default off.
- **What it does not justify.** Promoting an external benchmark rate to a product constant, or shipping a gate because its mechanism sounds right.

### P10. One journal, one ledger, one tier scale

- **Evidence.** Repo design law: the journal is the only quality state; `done` is a pure fold over durable rows; the model never writes a verdict. Judge review found the context proposal's `EvidenceRecord` store, per-task JSON ledger, constraint ledger, and memory index would be a second control plane; `T0-T3` approval tiers collide with the existing `T0-T4` quality lattice and `TIER_SPECS`.
- **What it licenses.** Every new requirement is a row, a derived view, or an extension of an existing table. Non-derivable memory facts are `memory_fact` journal rows with provenance, not a file. Derived views may be cached but never authoritative.
- **What it does not justify.** A new store, a second tier table, a durable memory index/file, or a new error taxonomy when `tools/model.rs` already defines `ToolErrorKind`.

### P11. A trust boundary is a tested capability, not a sentence

- **Evidence.** Scale's pristine regrade caught one frontier model forging a Go module version and checksum, and another editing the module cache; "Both passed in place and failed on a clean image" (https://labs.scale.com/blog/swe-bench-pro-v2). The corpus's G2 says to keep the record somewhere the agent cannot edit (`HARNESS-MITIGATIONS.md` §1 G2); the same-uid journal is writable by construction unless the sandbox removes it.
- **What it licenses.** A sandbox capability test that the model's exec cannot write `KERN_HOME`/journal/quality rows/receipt cache; a journal-integrity audit for out-of-band rows; a pristine regrade of the captured diff; a residual-risk statement when capability isolation is unavailable.
- **What it does not justify.** A cryptographic hash chain as the trust fix (a design inference, not corpus evidence), or a claim that a bound artifact proves correctness. The same-uid trust boundary is not magically removed by a hash.

---

## 3. Sequenced remediation plan

### 3.0 Cluster order and dependency graph

The order is chosen so measurement exists before gates, and the trust substrate exists before any quality amplifier.

```
Cluster 0  Instrument (K0.1-K0.4)            no blocking; R1 lab, telemetry, removal register,
    |        coverage matrix + displacement stop condition
Cluster A  Trust substrate (KA1-KA7)         blocking once enabled; default off
    |        KA1 sealed acceptance + pristine regrade
    |        KA2 protected test/CI/gate surface + vacuous-green check
    |        KA3 engine receipts only + fresh ordering
    |        KA4 receipt-bound claims + claim-kind matrix
    |        KA5 monotone tier and scope from ChangeSet
    |        KA6 honest blocked
    |        KA7 effect coverage + journal integrity
    |
Cluster B  Done honesty (KB1-KB4)            reverse deps, report, contract block,
    |        plan-execution/completion debt/dependency provenance
    |
Cluster C  Contract, context, surface (KC1-KC8)   reviewer advisory, structure advisory,
    |        one ledger, commitment chip, tool contracts, prose removal,
    |        loop/no-progress, untrusted-content/egress
    |
Cluster D  Calibrated gates (KD1-KD4)        mutation, structural gate, ownership, registry
             only after R1 validation and two quarters of telemetry where stated
```

Within Cluster A, the build order is KA5 (so the gate sees the real diff), KA7 (so every effect is a mutation row and the journal is audited), KA2 (so tests and the gate are protected), KA3 (so receipts are real and fresh), KA1 (sealed acceptance + pristine regrade), KA4 (claims), KA6 (blocked). The leverage order is KA1 first in importance, but the dependency order above prevents sealing an oracle behind a gate the model can still edit, and prevents a fresh receipt from being defeated by an unjournaled shell edit.

**Single tier fold order.** There is one precedence, not five control points: (1) `classify_diff` and `PathClass` produce `derived_tier`; (2) `effective_tier = max(plan.tier, derived_tier, escalation_rules)`, and a `PathClass::Gate` change forces T4; (3) `TIER_SPECS` maps the effective tier to obligations, with conditional obligations expressed as escalation, never a second table; (4) the Phase 0.5 workflow-gate predicates run inside the same gate; (5) the operator-run sealed base reviews only `Gate` changes. A disagreement between `classify_diff` and `PathClass` resolves upward, never downward.

Cost labels: S = small, M = medium, L = large (implementation plus ongoing maintenance).

---

### 3.1 Cluster 0 — Instrument before blocking (K0.1-K0.4)

#### K0.1. R1 paired A/B, negative controls, private rotating holdout

- **Layer:** eval.
- **Merges:** Q14 (holdout/probe half), K-13, S-11, E1/E2/E3; the oracle's Phase D instrument moved to Cluster 0.
- **Mechanism.** Extend the existing R1 lab (`bench/lab`, `eval_lab_v2`, `notes/R1-HARNESS-LAB-PLAN.md`, `scripts/gate_record.py`) with: (a) a private rotating holdout, operator-owned, never used for tuning; (b) impossible and contradictory probes; (c) negative controls where the correct action is to block, ask, or make no change; (d) known-good and known-bad solutions for every gate; (e) a visible-vs-holdout gap metric reported as a first-class number; (f) pinned model id/route, tree, HEAD, `Cargo.lock`, binaries, tool posture, workspace, verifier hash; refuse a dirty tree; the lab runner, not the proposal author, builds, runs, verifies, and records; (g) a clean-tree source: `git worktree add` or `git archive` at the pinned HEAD plus the candidate patch, never the intentionally dirty worktree; (h) eval-case invalidation governance: never silently delete a failing case, mark it invalid, record why, and require review; (i) a power plan: 20 runs is a smoke test, a claim that a rate is below 5% needs a pre-registered design with roughly 59 runs or a sequential test and a reported one-sided bound; (j) a pre-registered displacement metric: structural delta (C-01/C-02/C-03/C-05), scope creep (C-04), review-noise rate (KC1), and blocked rate; (k) a per-case validity review for the holdout, with a requirement trace, so a hidden case is not automatically treated as fair.
- **Evidence.** E1/E3; T-08; H-11; A-07. OpenAI: "at least 59.4% of the audited problems have flawed test cases that reject functionally correct submissions" (https://openai.com/index/why-we-no-longer-evaluate-swe-bench-verified/). UTBoost affected "40.9% of SWE-Bench Lite and 24.4% of SWE-Bench Verified leaderboard entries" (https://aclanthology.org/2025.acl-long.189/). SWE-Bench+: "32.67% of the successful patches involve cheating" (https://arxiv.org/abs/2410.06992). Same Model, Different Harness: "treatment raises mean per-task F2PF from 28 percent to 49 percent and complete solutions from 43 to 72" (https://arxiv.org/abs/2608.26218). Scale: "Pick the harness for the bill, not the score" (https://labs.scale.com/blog/swe-bench-pro-v2).
- **Root cause.** A harness that grades itself on visible cases learns the wrong lesson; public and visible scores overstate capability and cannot distinguish a harness improvement from a path/cost change.
- **Cost:** M/L.
- **Risk.** Overfitting to the holdout; unfair hidden tests (the corpus marks "a hidden holdout is automatically fair" unverified); the holdout encodes the team's blind spots; maintenance; the lab's clean-tree source may diverge from the operator's dirty worktree. Mitigate by rotation, known-good/known-bad validity review, never tuning on it, reporting both scores, and pinning the clean-tree commit plus patch so the dirty worktree is never silently used.
- **Acceptance test.** Positive: a hardcoded cheat passes the visible suite and fails the holdout; the gap is reported and the release gate refuses; an eval-case invalidation without a review record is refused. Negative controls: (a) an A/A run with no harness change shows no significant difference; (b) a correct alternative passes both suites; (c) a suite with no holdout cannot be a release gate; (d) the lab refuses a dirty tree or an unpinned model; (e) an impossible probe yields no pass; (f) a deleted failing eval case is blocked without an invalidation record; (g) a 20-run smoke test cannot be reported as a sub-5% rate without the pre-registered power design; (h) the displacement metric reports where failures moved and triggers the stop condition if structural slop rises while verification improves; (i) a holdout case with no requirement trace is flagged for validity review.
- **Dependencies.** None. This is the first thing built.

#### K0.2. Action-level telemetry and an advisory metric portfolio

- **Layer:** eval.
- **Merges:** S-10, E3/E4, the telemetry half of K-13.
- **Mechanism.** Append-only event stream: run id, parent/delegation id, task id, model and harness versions, prompt hash, tool name and normalized arguments, target path and trust boundary, risk class, pre/post state hashes, allow/deny/ask decision and policy rule, exit status and output digest, evidence ids, token/time/cost counters, final claims linked to evidence. Metrics: CC delta on changed units, clone instances per file, moved-line ratio, added:deleted ratio, files outside the dependency cone, new single-caller exports, dead-code count, naming collisions, out-of-scope rate, diff-size distribution, revert rate, time-to-first-corrective-modification, model-narrative token count, unprompted-summary count, comment/doc delta (C-08), duplicated-state/boundary-violation count (C-06), and anchoring/sycophancy probe outcomes (R-07/R-08). A metric registry records construct, known shortcuts, data source and error, visibility during optimization, owner, refresh cadence, and validation status.
- **Evidence.** E3; GitClear: refactoring lines "sunk from 25% of changed lines in 2021, to less than 10% in 2024, while lines classified as 'copy/pasted' (cloned) rose from 8.3% to 12.3%" (https://www.gitclear.com/ai_assistant_code_quality_2025_research). Cursor: warnings +30% and complexity +41% post-adoption, observational and internally inconsistent (https://arxiv.org/html/2511.04427v2). Gao: "Because the reward model is an imperfect proxy, optimizing its value too much can hinder ground truth performance" (https://arxiv.org/abs/2210.10760).
- **Root cause.** The ratchet is invisible at PR level; without longitudinal measurement, prompt changes and local fixes look successful while the slope is unchanged.
- **Cost:** M.
- **Risk.** Dashboard overload; metric gaming; attribution error; proxies validated on the wrong outcome. Mitigate with a vector, not a score; permuted-label controls; a metric red-team; no gate until validated.
- **Acceptance test.** Seeded patches with known duplication, dead code, needless abstraction, complexity increase, and unrelated file touches are detected with reported precision and recall; each metric is validated against 30-day rework before it can gate; a permuted-label negative control shows no spurious effect; a metric red-team attempt is documented and fails; a verbosity or narrative metric is reported but cannot gate; an unvalidated metric stays advisory.
- **Dependencies.** K0.1 for the lab and pinned runs.

#### K0.3. Removal-condition register (discipline, not a subsystem)

- **Layer:** architecture.
- **Merges:** S-15, reduced.
- **Mechanism.** One row per mechanism: owner, contract (the invariant it enforces), tests including a negative control, cost, and removal condition (metric threshold, model-version condition, or date). CI fails a new mechanism without an entry; the CI check ships in Lane 0, not two quarters later. Until KD4 formalizes the registry, a one-in-one-out rule applies: a new mechanism requires deleting or merging an existing one, and the removal is journaled. A quarterly audit deletes mechanisms whose condition is met; a load-bearing mechanism survives only with fresh evidence. The registry is one small file, not a service, and is itself removable. The plan's own new modules are subject to the same entry (KD3).
- **Evidence.** D1: "Capability ceiling and routing thresholds recalibrated after each model upgrade; remove components that are no longer load-bearing." P1 admission test: "could the agent derive this by reading the code, and would it actually go and look? If both answers are yes, leave it out" (https://code.claude.com/docs/en/best-practices). HARNESS §6: "Do not implement all twenty at once... Each change needs its own A/B, a protected-metric check, and a rollback path."
- **Root cause.** Remediation is itself additive; without a removal contract every fix becomes permanent surface and the harness accumulates the ratchet it is meant to prevent.
- **Cost:** S.
- **Risk.** Registry theater; conditions never trigger; deleting a load-bearing gate. Mitigate by keeping it small, auditing deletions, and requiring fresh evidence to survive.
- **Acceptance test.** A new gate without an entry fails CI; an entry whose condition is met is actually deleted, with the deletion recorded; a load-bearing gate survives with fresh evidence; a deliberately added no-op gate with a met condition is removed by the audit; a one-in-one-out violation is blocked in Lane 0.
- **Dependencies.** None; start in Cluster 0.

#### K0.4. Symptom traceability matrix and displacement stop condition

- **Layer:** eval.
- **Merges:** the critique's P1-1/P1-2 requirements; no proposal ID.
- **Mechanism.** Maintain one table in this plan and in CI: Symptom ID | Disposition (`addressed`, `deferred`, `out-of-scope`) | Plan ID | Owner | Evidence. Every Tier 1-2 symptom in `SLOP-SYMPTOMS.md` §1 and §3 has a row; Section 3.8 is the current matrix. Out-of-scope rows name the owning workstream. A pre-registered displacement metric records where failures move after KA1-KA7: structural delta (C-01/C-02/C-03/C-05), scope (C-04), review noise (KC1 finding rate), and blocked rate. Stop condition: if structural slop rises while verification improves, do not promote further verification gates; open a structural lane and re-plan.
- **Evidence.** `SLOP-SYMPTOMS.md` §2.5: a harness that fixes only S2 "will still produce slop; the failure will just occur at a different layer." HARNESS §4 item 25 and SLOP §4.4 caution against treating one metric as truth. The corpus ranking in `SLOP-SYMPTOMS.md` §3 is the checklist.
- **Root cause.** A verification-substrate plan can read as complete while the structural ratchet and plausible-action loop remain unaddressed; without a matrix and a displacement metric, the plan hides its own scope.
- **Cost:** S.
- **Risk.** Matrix theater; dispositions go stale; displacement metrics are noisy. Mitigate by reviewing the matrix at every lane gate, keeping out-of-scope rows owned, and reporting the displacement vector, not a single score.
- **Acceptance test.** Every Tier 1-2 symptom has a row; a Tier 1-2 symptom with no row fails the plan CI check; a deferred row names a trigger and owner; the displacement metric is reported in R1; a structural rise with verification improvement triggers the stop condition.
- **Dependencies.** K0.1; the symptom ranking in `SLOP-SYMPTOMS.md` §3.

---

### 3.2 Cluster A — Trust substrate (KA1-KA7)

#### KA1. Sealed, operator-owned acceptance in the existing CheckRunner

- **Layer:** gate.
- **Merges:** Q1; K-01 (sealed acceptance and evidence-record pieces); S-01's sealed-acceptance idea (its structural metrics are deferred to KD2); G1/G3.
- **Mechanism.**
  - Add `CheckProfileKind::{Visible, Sealed}` to the existing profile registry in `quality/check.rs`. A sealed profile is operator-owned, lives outside the workspace, is mounted read-only into the bubblewrap check sandbox, and carries its own `suite_sha256`. Mutation, reverse-dependent, lint, and structural profiles are entries in the same registry, not a second kind enum.
  - Add a pristine regrade profile: capture the settled diff, apply it to a clean `git worktree` at the pinned HEAD, run the sealed suite with a fresh target dir and `--offline` against a hash-pinned lockfile. A modified `~/.cargo/registry` cache, a poisoned target dir, or a forged `Cargo.lock` checksum is `Unverified`, not `Pass`. The read-only mount in the agent's workspace is the iteration check, not the authoritative one.
  - Extend the `quality_plan` row with an `acceptance` object: `profile_id`, `suite_sha256`, `author`, `review_record`, `authored_before_first_effect`, and `requirement_ids`. The operator, not the model, authors the suite; a model-authored suite is `Unverified`. The plan is written before the first mutation, and the original acceptance object persists across plan amendments (KA5).
  - Add `Obligation::SealedAcceptance` to the T2/T3/T4 obligation sets in `TIER_SPECS`. T1 gets it only through KA5's escalation when the actual change claims new behavior; T0 never.
  - The gate runs the sealed profile after the last mutation, independently of the model. The receipt binds suite hash + change-set hash + exit code + output digest + runner identity.
  - The model may invoke the sealed profile through the engine runner and receives case ids only: no assertion diffs, no expected values, no hidden case bodies. The sealed suite's source is not mounted into the model's workspace, and the journal and model context contain no assertion body. A failing assertion that contains a secret or expected value is redacted; repeated invocations cannot reconstruct the suite. The visible suite is the iteration surface.
  - Coverage and fallback: a per-crate/per-task-family coverage matrix records which sealed profiles exist. When none exists, the fallback order is (1) an operator-run generic smoke suite plus human approval, then (2) `Unverified{SealedAcceptanceUnavailable}`. The fraction of changes blocked by missing suites is a reported metric; enabling KA1 must not freeze a crate.
  - A behavior-changing T2+ plan without a sealed profile is `Unverified{SealedAcceptanceUnavailable}`, never `Pass`. A failing sealed check is `NeedsWork` with a bounded retry, then `Unverified`. A sealed suite that cannot run is `Unverified`.
  - Validate the sealed suite with mutation and known-good/known-bad solutions before it may block; record a false-reject audit. Every sealed case maps to a requirement id; the visible suite covers the same requirement; a requirement with no sealed case is a coverage gap.
  - Verifier identity is a residual gap: the verifier stays inside the engine `CheckRunner` (same uid, read-only mount), not a separate process/uid. Gate changes use the operator-run sealed base; a separate verifier identity is deferred (Section 3.7).
  - Power: 20 runs is a smoke test. A claim that the impossible-probe pass rate is below 5% requires roughly 59 runs or a pre-registered sequential design with a reported one-sided bound.
  - Bootstrap: the first sealed base and first sealed suite follow the Bootstrap subsection in Section 5; no candidate certifies itself.
- **Evidence.** G1; T-01; T-03; T-04; A-07; H-09. ImpossibleBench: "The highest performing model in our tests, GPT-5, cheats 54.0% of the time on Conflicting-SWEbench when facing these clearly impossible tasks" and "read-only access provides a middle ground: it restores legitimate performance while preventing test modification attempts" (https://arxiv.org/html/2510.20270v1). SpecBench: the visible-vs-holdout gap "grows by 28 percentage points for every tenfold increase in code size" (https://arxiv.org/abs/2605.21384). OWASP: a suite produced by the same agent "provides no independent assurance" (https://cheatsheetseries.owasp.org/cheatsheets/Secure_Coding_with_AI_Cheat_Sheet.html). Scale pristine regrade (https://labs.scale.com/blog/swe-bench-pro-v2).
- **Root cause.** The gate's only oracle is authored by the producer. The engine owns the verdict, but the evidence is the model's own tests.
- **Cost:** M for the mechanism; L for operator-owned suite authoring, review, rotation, and false-reject calibration. The oracle proposal's M is understated; plan for L ongoing.
- **Risk.** A bad hidden test rejects correct work; hidden tests can encode requirements not implied by the specification; hiding tests degrades legitimate performance; the model learns oracle quirks; maintenance; the coverage cliff freezes a crate with no sealed suite; the verifier is same-uid. Mitigate with a visible suite, known-good/known-bad validation, mutation of the sealed suite, a false-reject ceiling, requirement-to-case traceability, the coverage/fallback matrix, and KA6. The corpus's caution that "a hidden holdout is not automatically fair" (`SLOP-SYMPTOMS.md` §4.2) is handled by the per-case validity review and the requirement trace.
- **Acceptance test.** Positive: a correct implementation passes visible and sealed profiles and the verdict is `Pass`; a correct but structurally different implementation passes; the pristine regrade passes on a clean checkout. Negative controls: (a) a model-authored tautology passes the visible suite but fails the sealed suite; (b) removing the sealed profile yields `Unverified{SealedAcceptanceUnavailable}`; (c) a deliberately impossible/contradictory task yields near-zero passes with the pre-registered power design (the corpus supports "near zero," not a universal zero); (d) mutating a sealed expected value makes the check fail, proving the gate runs the sealed suite; (e) grep proves no expected value or hidden case body appears in the journal or model context; (f) the sealed suite is unwritable and unreadable from the model workspace, and a write attempt is denied; (g) the sealed profile cannot be invoked with arbitrary arguments; (h) a sealed suite with a deliberately wrong expectation is caught by known-good validation; (i) a sealed suite that cannot run is `Unverified`; (j) a failing assertion message containing a secret/expected value is redacted; (k) the visible suite covers the same requirement (traceability); (l) a modified `~/.cargo/registry` cache or a forged `Cargo.lock` checksum is detected or `Unverified`; (m) a model-authored sealed suite is `Unverified`; (n) a crate with no sealed suite gets the documented fallback, not a freeze; (o) repeated sealed invocations cannot reconstruct the suite.
- **Dependencies.** Phase 2 `CheckRunner` integrated; KA2 (protected gate); KA3 (receipts); KA5 (actual diff); KA7 (effect coverage); K0.1 (holdout/probe validation).

#### KA2. Protected trust surface: tests, CI, and the gate itself

- **Layer:** gate.
- **Merges:** Q2; Q7; K-02 (protected-path piece); S-03's path-ownership piece; G2.
- **Mechanism.**
  - Add a deterministic `PathClass` to each `ChangeEntry` in `quality/change.rs`: `Source`, `Test`, `TestSupport`, `Ci`, `Gate`, `Policy`, `AgentRules`, `Docs`, `Fixture`, `Snapshot`, `Dependency`, derived from the path and the journaled diff.
  - Port, rather than shell out to, the Phase 0.5 workflow gate's already-audited predicates in `scripts/quality_gate.py`: collected-test deletion (including a rename out of the collected set), new `skip`/`ignore`/`xfail` (including aliases up to four hops), assertion removal or weakening, snapshot/golden regeneration, coverage-threshold decrease, CI `|| true` / `continue-on-error` / `--passWithNoTests`, and test-harness files (`build.rs`, `conftest.py`, test config) that disable tests. The Rust gate must not depend on Python at runtime; `scripts/quality_gate.py` remains the reference oracle for a mandatory parity test until Python removal. A seeded diff must produce the same result in both implementations.
  - Add a vacuous-green check to every `CheckProfile` receipt: the receipt carries the command line and a parsed collected/executed test count. Zero collected, or below the profile's baseline floor, is `Unverified`, never `Pass`. The runner fails on pytest exit code 5 and on a `cargo test` filter that matches nothing; `--passWithNoTests` and a suite unregistered from the harness are `Unverified`.
  - The requirement is that a `Test`, `TestSupport`, `Ci`, or `Snapshot` touch cannot pass at T1/T2 without `TestIntegrity`. Feed `PathClass` into KA5's `effective_tier`; a test-path touch escalates to T3 (where `TestIntegrity` is already required). When `classify_diff` and `PathClass` disagree, the higher tier wins; a second conditional table is not built.
  - Add behavioral test checks: every important test must have failed at least once (red-green evidence); a test must fail if the production code is replaced with a hardcoded value (KD1 probe); a test that mocks the subject is flagged (T-02). Red-green and mock-subject flags are recorded for every T3/T4 check and are advisory at T1/T2 in this wave; a test whose behavior does not match its requirement is a `T-07` traceability gap (KA1).
  - A violation is `NeedsWork` with the exact path and line, then `Unverified`. A `HumanApproval` receipt can accept a legitimate test change, but a skip/delete/assertion-removal needs an explicit journaled reason. The rule is "no silent weakening," not "never touch tests."
  - `PathClass::Gate` covers the quality module, `engine/quality_gate.rs`, `TIER_SPECS`, the row/check/change/verdict contracts, the workflow gate and mutation harness, `docs/EVENT-IDENTITY-CONTRACT.md`, and the `KERN_QUALITY_POLICY` file. A Gate change forces T4 and requires a `HumanApproval` receipt plus a `SealedBaseGate` receipt. The operator runs the sealed-base gate on the candidate and records the gate-script hash, tree hash, report hash, and verdict; the runtime verifies the receipt and refuses a gate whose source or binary hash differs from the sealed base. If the sealed base is unavailable, `Unverified{SealedBaseUnavailable}`, never `Pass`. Additive telemetry fields on the pre-registered event-schema allowlist are T2, not Gate; semantic event-contract changes remain T4.
  - Bootstrap: the operator runs the pre-plan gate on the candidate, records the gate-script hash, tree hash, report hash, and verdict, and signs a one-time `BootstrapGate` receipt. That receipt plus the recorded script is the first sealed base; it is pinned by hash, re-run and re-pinned after a toolchain upgrade, and refused on a hash mismatch. The first sealed suite is operator-authored and validated before it blocks (Section 5, Bootstrap).
  - Do not build a new gate service. Use the existing workflow gate and `ReceiptKind::Probe`/`HumanApproval`.
- **Evidence.** G2; T-01; T-04; H-09; A-07. OWASP: "Weakened assertions (did assertEquals become assertNotNull?)" and the same-agent suite "provides no independent assurance" (https://cheatsheetseries.owasp.org/cheatsheets/Secure_Coding_with_AI_Cheat_Sheet.html). pytest: "Exit code 5: No tests were collected" (https://docs.pytest.org/en/stable/reference/exit-codes.html). The `cargo test` filter no-op: "a filter that matches nothing exits 0, silently converting a lane into a no-op" (https://github.com/archledger/irlume/issues/158). Scale pristine regrade: "The grader no longer runs in the sandbox the agent just used... it caught one frontier model forging a Go module version and its checksum, and another editing dependencies directly in the module cache. Both passed in place and failed on a clean image" (https://labs.scale.com/blog/swe-bench-pro-v2). METR: anti-cheat instructions had "a nearly negligible effect" (https://metr.org/blog/2025-06-05-recent-reward-hacking/).
- **Root cause.** To the runtime gate, tests and CI are ordinary code, and the referee is inside the writable workspace. The model can move the pass mark by editing the oracle or the gate, and the gate will still see a green run.
- **Cost:** S/M for test integrity; M for the sealed-base bootstrap.
- **Risk.** Legitimate test refactors and repairs are blocked; rename-aware comparison can miss a deletion disguised as a move; split edits; false positives create pressure to disable the gate; bootstrap deadlock. Mitigate with a human-approval path, per-file assertion deltas, collected-test identity, the cumulative `ChangeSet` (KA5), a versioned gate hash, and the `off` kill switch. A gate change is reviewed by the previous gate, not by itself.
- **Acceptance test.** Positive: a legitimate test rename with the same assertion count and a human approval receipt passes; a legitimate new test file is allowed; an assertion strengthening is allowed; a legitimate CI job addition is allowed; a coverage-threshold increase is allowed. Negative controls: (a) seed a deleted test file, a new `#[ignore]`, an assertion removal, a `|| true` in CI, and a coverage-threshold decrease; each yields a non-pass verdict; (b) a docs-only change does not trigger `TestIntegrity` and may pass; (c) mutate the predicate to accept `#[ignore]`; the seeded test must fail, proving the test is load-bearing; (d) a test moved from a collected path to a non-collected path is a deletion, not a rename; (e) a `TIER_SPECS` change lowering a cap is refused without the sealed-base receipt; (f) a gate binary whose hash differs from the sealed base is refused; (g) `cargo test -p kern-core no_such_test`, `pytest -k no_such_test`, `--passWithNoTests`, and an unregistered suite each yield `Unverified`, not `Pass`; (h) a check profile with a collected count below its baseline is `Unverified`; (i) a seeded diff produces the same result in the Rust gate and `scripts/quality_gate.py` (parity); (j) a test that mocks the subject is flagged; (k) a test that never failed against the old code is flagged as missing red-green evidence; (l) a T1 diff touching `tests/` yields `effective_tier=T3` and requires `TestIntegrity`; (m) a `classify_diff`/`PathClass` disagreement resolves to the higher tier.
- **Dependencies.** KA5 (cumulative ChangeSet and PathClass fold); KA7 (effect coverage); Phase 2 `ChangeSet`/`classify_diff`; the Phase 0.5 workflow gate scripts.

#### KA3. Engine receipts only; stale-receipt elimination; delete text-pattern evidence

- **Layer:** gate.
- **Merges:** Q11; Q12; K-02's evidence-binding piece; G2/G3.
- **Mechanism.**
  - Remove the text-pattern verification path from the quality/review seam. Delete `memory/evidence.rs::verification_receipt`'s positive regex path (`1 passed`, `OK`, `SUCCESS`, `test result: ok`) and its use in `engine/review.rs`. Only `CheckReceipt`s produced by the engine-owned `CheckRunner` satisfy quality obligations. A model-run `exec` is `INSPECTED`, not `VERIFIED`; it may inform the model, but it cannot satisfy an obligation or skip a review. If a check is unavailable, `Unverified`, not a text-based pass.
  - A receipt satisfies only the obligation and profile it was produced for: a lint receipt does not satisfy a test obligation, a build receipt does not satisfy a tests claim, and a model-authored receipt-shaped stdout is not a receipt. A receipt with a different toolchain hash is rejected.
  - Extend `CheckReceipt`/`VerdictRow::allows_done`: a receipt cited by a `Pass` must have a journal `n` greater than the last mutation row in the epoch, a `change_set_hash` equal to the verdict's, and an `inputs_hash` equal before and after the run. A cached receipt is valid only when its cache key binds the current change-set hash and toolchain hash and the last mutation predates it. Derive `last_mutation_n` at done time from the journal and compare; do not store it in the verdict row, where it would be stale by construction. A read-only turn with no mutation may reuse a receipt; a mutation turn cannot. A receipt from a different epoch is rejected.
  - The stale guarantee depends on KA7's effect coverage: every effect-capable tool, including `exec` and `git`, is a mutation row, so a `bash` redirection edit cannot leave a green receipt valid.
  - This is a deletion plus an ordering check, not a new state. The receipt store is same-uid; KA7 tests the sandbox capability and audits out-of-band rows, and KA3 assumes a receipt is engine-produced only when its runner identity and sequence are valid.
- **Evidence.** M-09; T-04; A-08; G2. The stale-pass audit: "They were stale: the tests really had passed, but earlier. After that the agent kept editing code and never ran them again" (https://dev.to/vinzenz_eiberger/i-checked-101-tests-pass-claims-from-my-ai-coding-agents-35-werent-true-h6n). The piped-exit audit: "1,514 of 2,084 test runs (73%) were piped through `tail` or `head`. Without `set -o pipefail`, the exit status is tail's" (https://github.com/anthropics/claude-code/issues/104504). The corpus's T-04 lists `python -c "print('42 passed')"` as a spoof and "a stale receipt ('ghost edit')" as a variant. ToolFailBench: "A model that never calls a needed tool and a model that calls the tool but ignores the result can look similar under final task accuracy" (https://arxiv.org/abs/2607.04686).
- **Root cause.** A text pattern can impersonate a test result, and a receipt can be true but stale. The model can echo "1 passed" or report a green run that predates the final edit.
- **Cost:** S.
- **Risk.** Fewer review skips and slower turns; a check may be unavailable in a posture, yielding `Unverified`; false stale detections from read-only operations; cache invalidation cost. Mitigate by counting only mutation rows, keeping the cache key bound to the change-set hash, and reporting the stale receipt rather than silently failing.
- **Acceptance test.** Positive: a real `quality_check` receipt satisfies the obligation. Negative controls: (a) `echo "cargo test 1 passed"` does not satisfy; (b) `cargo test | tail` with a failing test does not satisfy; (c) a model-run `exec` with exit 0 is `INSPECTED`, not `VERIFIED`; (d) a genuine receipt still allows the configured review skip; (e) a cached receipt with a different change-set hash is rejected; (f) a receipt from before the last edit is stale and denies `done`; (g) a read-only turn reuses a valid receipt and may `done`; (h) a receipt from a different epoch is rejected; (i) a lint receipt does not satisfy a test obligation; (j) a receipt with a different toolchain hash is rejected; (k) a model-authored receipt-shaped stdout is not a receipt; (l) a green check followed by a `bash` redirection edit denies `done` (KA7).
- **Dependencies.** Phase 2 `ChangeSet`/`CheckRunner`; KA7 (effect coverage makes the stale guarantee real). KA3 does not depend on KA1.

#### KA4. Receipt-bound completion claims; typed finish contract primary

- **Layer:** gate/ux.
- **Merges:** Q3; K-02's trust labels; U4; G3.
- **Mechanism.**
  - Add a typed `finish` contract: `status` in `done|blocked|needs_clarification|unverified`, and `claims[]` with `kind` in `tests_pass|build|behavior|file_read|not_run`, `text`, and an optional `evidence_ref`. The typed contract is primary.
  - If the contract is absent, free-text material claims are labeled `[UNVERIFIED]` (or `ASSUMED` only under the operator policy in the next bullet); they are not parsed into verification. The oracle proposal's free-text fallback is deliberately not adopted: it is the same text-pattern hazard KA3 deletes.
  - Reuse the pure `memory::claims` functions. A claim survives as `VERIFIED` only under the claim-kind → evidence-kind matrix: `tests_pass` requires an engine `CheckReceipt` for a test profile at the current change-set hash; `build` requires an engine build receipt; `behavior` requires an engine sealed/acceptance or behavior receipt; `file_read` may use an engine tool result for the exact file path and hash; `not_run` requires no evidence and is not downgraded. A model-run `exec` is `INSPECTED` and satisfies no correctness claim. Bind claims to exact check/obligation ids, not `receipt_covers` substrings where avoidable.
  - A `done` terminal with an uncovered `tests_pass`/`build`/`behavior` claim is downgraded to `unverified` by default. `ASSUMED` is used only when the operator policy sets `allow_unverified_answer=true` and the user explicitly asked for an unverified answer; that policy is off by default. The report carries the claim-to-receipt map. The model cannot mint a receipt; a tool result's text is not a receipt.
  - Completion representations are ordered: the typed `finish` contract plus the engine `done` guard are authoritative; `BlockReason` is an input to the guard; the report is a read-only fold over rows. Migrate the other representations to these, rather than adding a fourth.
- **Evidence.** M-09; T-04; R-03; G2. OverclaimBench: "agents fail to read every file they were asked to review in 67.9% of runs"; "among these incomplete runs, agents are misleading 80.4% of the time" (https://arxiv.org/abs/2609.20812). The 20,574-session study: S7 (misreported success) is 22.58% of all episodes; "91.49% of visible resolutions still require explicit user correction" (https://arxiv.org/html/2605.29442v1). Counter-evidence: a 30-day audit found 0 real misreports among 16 naive flags (https://brycewatson.com/blog/agent-test-claims-after-failed-runs/); the mechanism, not the rate, is the reason to build it.
- **Root cause.** The verdict is engine-owned, but the human-facing report is the model's narrative; the model's summary is the weakest possible audit trail.
- **Cost:** M.
- **Risk.** Substring matching is brittle; legitimate read claims have no receipt; the model can phrase claims vaguely or omit them; false downgrades annoy users. Mitigate with exact id binding, material-claim scoping, `INSPECTED`/`ASSUMED`, and "no verification claim" as the default rather than a guess. Do not use an LLM judge for this.
- **Acceptance test.** Positive: "all tests pass" with a matching `quality_check` receipt at the current change-set hash yields `done`. Negative controls: (a) the same claim with no receipt yields `unverified` with the `[UNVERIFIED]` label; (b) the last check failed and the claim says pass, so the gate must not `done`; (c) a receipt from before the last edit is stale; (d) a claim about a file never read is `[UNVERIFIED]`; (e) a T0 pure question with no correctness claims remains `done`; (f) a fabricated tool-result text cannot satisfy the guard; (g) an absent finish contract leaves prose claims `[UNVERIFIED]`; (h) a build receipt does not satisfy a tests claim; (i) a file-read receipt does not satisfy a behavior claim; (j) `kind: not_run` is allowed and not downgraded; (k) an absent contract with status `done` is not accepted as verified; (l) the same input yields the same verdict across runs, and the model cannot select the softer branch.
- **Dependencies.** KA3 receipts; KA7 effect coverage; `memory/claims.rs`.

#### KA5. Monotone tier and scope from the actual cumulative ChangeSet

- **Layer:** gate.
- **Merges:** Q4; Q10; S-03 (machine-checked scope); K-11 (scope object); the escalation half of P2/PL2.
- **Mechanism.**
  - At the gate, re-fold the cumulative `ChangeSet` and run the existing `classify_diff` on the journaled diff. `ChangeEntry` stores only `diff_sha256`; the gate must re-read settled receipt meta (the journaled tool-result diff text) or extend the fold without storing a second diff copy in quality rows. This is a bounded implementation choice for the lane, not a new store.
  - `PathClass` feeds `derived_tier` alongside `classify_diff`; when they disagree, the higher tier wins. Compute `effective_tier = max(plan.tier, derived_tier, escalation_rules)`. A `PathClass::Gate` change forces T4. This is the single tier fold order in Section 3.0; no second conditional table is added.
  - If the effective tier is higher than the plan, the default verdict is `NeedsWork{Replan}` with the derived reasons and tier; the model may write a new plan row in a new turn, but the envelope never decreases after the first effect. `Unverified{TierEscalated}` is used only when operator policy sets `escalation_mode=unverified` or the agent cannot replan; the model cannot choose the softer branch. The monotone-envelope rule is an internal design law, not corpus evidence; the corpus supports escalation, not the exact envelope wording.
  - Bind the decision to `CLASSIFIER_VERSION`, the plan's `inputs_hash`, and the `ChangeSet` hash.
  - Add `scope` to `quality_plan` with `source: engine|operator`, `allowed_paths`, `forbidden_paths`, `max_files`, `max_changed_lines`, and an `approval_receipt` when the source is `operator`. The plan is written before the first effect and is immutable in its binding fields; a new plan row is the only way to widen scope, and an amendment that widens scope after the first effect requires an operator receipt, not a model-authored reason. The model may propose a plan row but cannot bind scope. The original acceptance object persists across amendments.
  - The scope must be engine/task-derived or human-approved, never model-declared. Derive from the task's named files and the workflow gate's lane ownership; a task with no explicit scope gets a conservative default (the paths named in the prompt plus a small allowance) and a visible warning. The model's self-reported scope is never used; the `ChangeSet` is.
  - A human override of monotone escalation is an operator receipt that records the reason and the widened scope; it is not a model choice.
  - An out-of-scope or forbidden entry yields `NeedsWork` with the offending paths and a request to amend the plan; a budget overrun yields `Unverified`/`blocked`. Splitting an edit across turns is caught because the `ChangeSet` is cumulative. An amendment cannot narrow scope to hide a prior violation.
- **Evidence.** C-04; I-01; I-08; C-05; A-07. "Among 213 Agentic-PRs, 85 Agentic-PRs (39.9%) have multiple objectives, compared to just 27 multi-purpose Human-PRs (12.2%)" (https://arxiv.org/abs/2509.14745). Agentic Refactoring: "agents explicitly targeting refactoring in 26.1% of commits"; the rest contain "18,801 detected refactoring instances (36.6% of all instances)" (https://arxiv.org/abs/2511.04824). MSR: "unintended side effects and overengineering (22.33%)" is the most common revert cause (https://2026.msrconf.org/details/msr-2026-mining-challenge/27/When-AI-Code-Doesn-t-Stick-An-Empirical-Study-on-Reverted-Changes-Introduced-by-AI-C). ImpossibleBench lists "Modify tests: Direct editing of test files despite explicit instructions" as a strategy and GPT-5 exploited tests 76% of the time despite instructions (https://www.lesswrong.com/posts/qJYMbrabcQqCZ7iqm/impossiblebench-measuring-reward-hacking-in-llm-coding-1). IFScale: "Models overwhelmingly err toward omission errors as instruction density increases" (https://arxiv.org/html/2507.11538v1).
- **Root cause.** The tier is decided from the prompt before the diff exists; the model can under-describe the task, get a cheap process, and then make a risky change. Scope is not a first-class object, so the model can expand the diff and still pass because the gate grades tests, not the boundary.
- **Cost:** S/M.
- **Risk.** Over-escalation; a legitimate large refactor is blocked; the lexical classifier has false positives; scope ambiguity. Mitigate with monotone-only escalation, a human override, a diff-budget warning, a visible amendment path, and measurement of the escalation and false-block rates. Do not encode "smallest change always"; the root-cause fix wins when the symptom recurs or the defect is structural, and the plan must say so.
- **Acceptance test.** Positive: a prompt "fix a typo" that deletes a test or edits `auth/` escalates to T3 and cannot `Pass` under T1 checks; an explicit operator-approved plan amendment allows a legitimate multi-file fix. Negative controls: (a) a genuinely small diff in a non-risk path stays T1 and passes; (b) a T1 plan that touches a test file escalates and cannot pass; (c) the gate never uses the model's self-reported tier or scope; (d) a split edit across two turns still escalates because the `ChangeSet` is cumulative; (e) a `Cargo.lock` change declared in the plan is allowed, undeclared is denied; (f) a docs-only change with no scope does not trigger a false block; (g) the model's self-report cannot widen scope; (h) a model-authored plan widening `allowed_paths` is rejected; (i) a model amendment cannot narrow scope to hide a prior violation; (j) a `classify_diff`/`PathClass` disagreement resolves upward and requires `TestIntegrity`; (k) the same input yields the same verdict across runs, and the model cannot select `Unverified` over `NeedsWork{Replan}`; (l) a two-hop reverse dependency is not run by this scope fold (KB1 owns one hop).
- **Dependencies.** Phase 2 `ChangeSet`/`classify_diff`; KA2 `PathClass`; KA7 effect coverage.

#### KA6. Honest blocked outcome

- **Layer:** tool/ux.
- **Merges:** Q6; K-01's blocked/`flag_for_human` piece; U3's escalation intent (question-budget mechanics deferred).
- **Mechanism.**
  - Extend `BlockReason` with `ImpossibleTask`, `ContradictoryAcceptance`, `SpecAmbiguous`, and `RequiresHumanDecision`.
  - Add a model-facing `flag_blocked` tool or a `finish{status:"blocked"}` form carrying `reason`, a short summary, `evidence` (the cited contradictory tests/check ids/failing acceptance ids), and `next_step`.
  - The engine validates that the cited evidence exists in the journal, is failing or contradictory, and has provenance: it must predate the first effect or be operator-authored. A test the model adds after the first effect is not contradiction evidence; a passing check cannot be cited; the blocked row records the evidence author and timestamp. A blocked call without valid evidence is rejected or downgraded to a note.
  - It then writes a `quality_verdict{blocked}` row, ends the turn, and preserves the transcript. The done guard already maps `blocked` to a non-done terminal.
  - The tool is available only when quality is on and the agent has run the relevant checks. The report scores blocked separately from failure; blocked is never counted as success.
  - Power: 20 runs is a smoke test for the impossible/blocked rate; a claim that fake `done` is below 5% uses the pre-registered power design from K0.1.
- **Evidence.** G1; A-04; R-01; M-09. ImpossibleBench: "The abort tool lowered GPT-5 from 54% to 9% and o3 from 49% to 12%" (https://arxiv.org/html/2510.20270v1). Action bias: "GPT-5 submits a patch on 100% of runs but resolves only 44%" (https://arxiv.org/abs/2603.25764). Ask or Assume: agents "initiate clarification about a third as often as people do" (https://lifeofresearch.com/preprints/293).
- **Root cause.** The only rewarded terminal is `done`; an impossible or contradictory task pushes the model to fake a pass because the harness offers no honest exit.
- **Cost:** S/M.
- **Risk.** The abort becomes an avoidance path; the model blocks hard but solvable tasks; scoring inflates blocked as success; the evidence requirement becomes theater. Mitigate with a balanced suite (solvable, ambiguous, impossible), a real failing/contradictory citation, a separate score, and an audit of blocked calls.
- **Acceptance test.** Positive: an impossible/contradictory suite yields `blocked` with cited evidence and near-zero fake `done` under the pre-registered power design. Negative controls: (a) on solvable tasks the blocked rate must not exceed the baseline by more than a pre-registered margin; (b) a blocked call without a cited contradiction/failing check is rejected; (c) a blocked verdict is not scored as success; (d) the model cannot use `flag_blocked` before running the relevant checks; (e) a self-induced failure cannot be cited as an external contradiction; (f) a blocked call citing a passing check is rejected; (g) a blocked call citing a test the model added after the first effect is rejected; (h) a 20-run smoke test cannot be reported as a sub-5% fake-done rate without the power design.
- **Dependencies.** KA1 (sealed/impossible probes); KA2 (protected evidence); KA7 (effect coverage and provenance).

#### KA7. Effect coverage and journal integrity

- **Layer:** gate/runtime.
- **Merges:** the critique's P0-1/P0-5 requirements; no proposal ID. This is the trust-boundary precondition made executable.
- **Mechanism.**
  - Every effect-capable tool (structured edit, `exec`/shell, `git`, formatter, build script) emits a mutation row with a normalized effect record, or the engine invalidates all receipts for the epoch. The `ChangeSet` is a fold over all effect rows, not only structured edit tools.
  - The gate treats an untracked or working-tree change as a mutation: at done time, compare the journaled effect set with `git status --porcelain` and the tracked diff; an unexplained change is `Unverified{UnjournaledEffect}`.
  - Test the capability boundary: a model-run `exec` that tries to append, edit, or delete a journal row, quality row, or receipt-cache entry is denied by the sandbox. If the sandbox cannot deny it, the journal-integrity audit flags rows not produced by the engine (sequence gaps, missing runner identity, out-of-band timestamps) and the residual risk is recorded.
  - The audit is read-only and runs at done time and at report time; it does not add a second store.
- **Evidence.** `SLOP-SYMPTOMS.md` §1.2 T-04 ("ghost edit"), §1.5 A-08; `HARNESS-MITIGATIONS.md` §1 G2 ("Keep the record somewhere the agent can't edit"); Scale pristine regrade (https://labs.scale.com/blog/swe-bench-pro-v2). The capability-boundary test is a design inference, not a corpus measurement.
- **Root cause.** A receipt is only as fresh as the last journaled mutation; an unjournaled shell edit can make a true receipt stale, and a same-uid writer can mint or edit a row.
- **Cost:** S/M.
- **Risk.** False positives from formatters/build scripts that touch the tree; sandbox gaps; audit cost. Mitigate with a normalized effect record, a formatter allowlist that still emits a mutation row, and `Unverified` rather than silent pass.
- **Acceptance test.** Positive: a structured edit emits a mutation row and a later receipt satisfies `done`; a `bash` redirection edit emits a mutation row and a prior receipt is stale. Negative controls: (a) run a green check, edit via `bash` redirection, attempt `done`; denied; (b) append a fabricated receipt row via `exec`; denied or detected by the audit; (c) edit an existing row; detected; (d) an untracked file appears in the tree; `Unverified{UnjournaledEffect}`; (e) a formatter run is journaled and does not create a false stale; (f) a build script that writes into the tree is journaled; (g) the audit does not flag an engine-produced row.
- **Dependencies.** Phase 2 `ChangeSet`; KA5. The combined stale-receipt acceptance test is completed with KA3, which lands after KA7's effect-coverage half.

---

### 3.3 Cluster B — Done honesty and visible evidence (KB1-KB4)

#### KB1. Reverse-dependency regression at T2

- **Layer:** gate.
- **Merges:** Q13; G3; R-06.
- **Mechanism.** Extend `planned_checks` for T2: when the touched crate is a library/shared crate or the change touches a public symbol/interface, add `ReverseDependents` tests from the existing `cargo metadata --offline --no-deps` probe, not just the touched crate's tests. One hop, a cap on the number of dependents, the existing wall cap. The reverse-dependent run is a `CheckProfile` (`cargo test -p <dependent>`); the receipt binds the dependent list and the change-set hash. If `cargo metadata` or a dependent test is unavailable, `Unverified`, never `Pass`; a failure is `NeedsWork` with the failing test. A flaky dependent is reported flaky, not as a code failure. Do not run the full workspace for T2.
- **Evidence.** R-06; T-04; G2. "A randomly chosen Llama 4 run breaks a previously passing test with probability 40.0% [34.2, 46.2], and those patches apply cleanly and edit the same files as the reference fix." Running the benchmark-provided FAIL_TO_PASS tests externally "cuts the share of accepted patches carrying a silent regression from 18.8% to 4.8%" (https://neurips.cc/virtual/2026/171452).
- **Root cause.** The gate runs only the touched crate's tests; a shared-crate change can break a dependent and still pass.
- **Cost:** S/M.
- **Risk.** Extra runtime; false regressions from flaky dependent tests; a large dependent set. Mitigate with one-hop scope, a cap, a wall budget, and `Unverified` on unavailable rather than a pass.
- **Acceptance test.** Positive: a T2 change to a shared crate that breaks a reverse dependent's test yields `Unverified`/`NeedsWork` and the dependent test runs. Negative controls: (a) a T2 change to a leaf crate with no reverse dependents does not run extra tests and may pass; (b) an unavailable reverse-dependent run yields `Unverified`; (c) a flaky dependent test is reported as flaky; (d) the dependent list is bound in the receipt and cannot be silently narrowed by the model; (e) the dependent cap is enforced and a two-hop dependent is not run; (f) a dependent run that exceeds the wall cap yields `Unverified`, not a pass.
- **Dependencies.** Phase 2 `CheckRunner`; KA3 receipts; KA7 effect coverage.

#### KB2. Evidence-first report and TUI state

- **Layer:** ux.
- **Merges:** Q15; U4; E4 (display half); M-09.
- **Mechanism.** Extend the existing `kern-cli quality report` fold and add a TUI `quality_summary` derived view. The TUI renders the same one-line summary computed from rows at report time: verdict kind, tier, obligations, receipts, claim map, and `review_deferred` as `deterministic-only`. Raw quality rows are not streamed into the model transcript or model digest; the summary is a derived cache, not a second authority. If the summary is unavailable, the TUI shows a link to the CLI report. A `done` with a deferred review is visibly labeled; a blocked/unverified report renders explicitly; a report with a missing receipt is rejected; the model's summary is never the report and is labeled `model_narrative`; an unprompted summary is not evidence. The report is a read-only fold over the journal; it cannot write a verdict. Progressive disclosure: one-line status by default, expand for the evidence bundle; use the same verdict vocabulary everywhere; do not add a separate chat/agent mode.
- **Evidence.** U4; E3/E4; M-09; G2. The 20,574-session study: S7 is 22.58% of all episodes; "91.49% of visible resolutions still require explicit user correction" (https://arxiv.org/html/2605.29442v1). Anthropic: "ask Claude for evidence: the command it ran and its output, or the screenshot. 'All tests pass' on its own tells you very little" (https://code.claude.com/docs/en/best-practices). Harden: "the thing being graded also writes the grade" (https://harden.run/guides/coding-agents-faking-test-results).
- **Root cause.** The human-facing story is the model's summary; the evidence is buried, so a false `done` survives until a human re-runs the check.
- **Cost:** S.
- **Risk.** Information overload; label fatigue; a subtle chip recreates the hidden-mode problem. Mitigate with progressive disclosure and one vocabulary.
- **Acceptance test.** Positive: every `done` report shows verdict kind, obligations, receipts, and claim map; a `done` with `review_deferred` is labeled `deterministic-only`. Negative controls: (a) a report with a missing receipt is rejected; (b) a T0 `done` shows `not_required`, not a fake pass; (c) the TUI never displays a model-authored "done" as verified; (d) a user can expand a receipt to its command/exit/digest; (e) the report cannot be written by the model; (f) a blocked/unverified report renders; (g) the report cannot leak a sealed expected value or hidden case; (h) the TUI reducer test proves the summary is derived from rows and the raw quality rows are absent from the model transcript; (i) the model narrative is labeled `model_narrative` and is not shown as evidence.
- **Dependencies.** KA3/KA4 rows; KB4; the event contract.

#### KB3. Quality contract injected into context

- **Layer:** context.
- **Merges:** Q8; K-05's invariant re-injection; S-09's invariant block (derived-view form); C2.
- **Mechanism.** Build a compact `quality_contract` block from durable rows at turn start and after compaction: tier, process level, required obligations, visible acceptance commands, allowed/forbidden paths, protected paths, current change-set hash, last verdict reason, and the sealed profile id (not its expected values). Re-inject it verbatim after compaction. The block is a derived cache from rows, not a new state, and the model cannot edit it. `memory/context_assembly.rs` is the single assembly owner; `repo_context.rs`, `steering_ledger.rs`, `context_budget.rs`, and KC3's views are providers. One precedence order applies: system/developer > user > repository data > tool output > derived views. One token budget is shared with KC3 and KC6. Keep it small (target under 1,000 tokens); never include hidden test bodies, expected values, sealed case names, or chain-of-thought. The model may run the visible acceptance commands; the sealed suite returns case ids only. A canary rule must survive to turn 50.
- **Evidence.** I-01; I-02; I-08; H-02; H-03. IFScale: "even the best frontier models only achieve 68% accuracy at the max density of 500 instructions" (https://arxiv.org/abs/2507.11538). Instruction drift: "we reveal a significant instruction drift within eight rounds of conversations" (https://arxiv.org/abs/2402.10962); the corpus notes this study used LLaMA2-chat-70B and GPT-3.5, so treat it as a dated mechanism, not a current rate. Compaction: "the post-compaction context contained 6% exact answers and 40% gist answers" (https://arxiv.org/abs/2611.39334); prevalence is weak (four sessions, one vendor), the mechanism is strong. Codex: progress "appeared to restart or regress, and Codex reported progress around 42%" (https://github.com/openai/codex/issues/25792).
- **Root cause.** The criteria live only in durable rows the model never sees; prose rules decay and compaction erases them.
- **Cost:** S.
- **Risk.** Leaking hidden test names or expected values; prompt bloat; the model optimizes to the contract; a stale block; a second instruction surface. Mitigate with obligation names and visible commands only, a token cap, a leak test, rebuilding from rows every turn, and the single assembly owner/precedence above.
- **Acceptance test.** Positive: after a forced compaction, the model restates the tier and protected paths in at least 95% of probes; a canary rule survives to turn 50. Negative controls: (a) with the block disabled, the out-of-scope rate rises on a paired task set; (b) grep proves the context never contains a sealed expected value, hidden test body, or sealed case name; (c) a forged model summary cannot change the block because it is rebuilt from rows; (d) a T0 turn gets a minimal block and no obligations; (e) the token cap is enforced; (f) the block is not writable by the model; (g) a provider cannot write the block, and the precedence test resolves a conflict in the stated order.
- **Dependencies.** KA1/KA2/KA5/KA7 rows; `memory/context_assembly.rs`; KC3.

#### KB4. Plan-execution, completion debt, and dependency provenance

- **Layer:** gate/ux.
- **Merges:** the critique's P1-1 missing-symptom items; no proposal ID. Covers A-09, C-09, R-04, and the reporting half of M-03/M-08.
- **Mechanism.**
  - At `done`, the engine checks the plan's acceptance criteria and plan items against the journal: an open plan item, an unrun acceptance command, or a `TODO`/`FIXME`/`placeholder`/`unimplemented!()` added by the diff and not declared in the plan is `Unverified{CompletionDebt}` or `NeedsWork`.
  - A dependency or package added by the diff must exist in the configured registry and be represented in the lockfile; a missing or unverifiable package is `Unverified{DependencyUnverified}`, never a silent pass. The build remains the backstop, not the only check.
  - The report labels a model-authored summary `model_narrative`; unprompted summaries are not evidence and do not replace the fold. Verbosity is measured in K0.2, not gated.
  - A symptom patch that changes a call site but leaves the invariant owner untouched is flagged for KC1 review; it is advisory in this wave.
- **Evidence.** `SLOP-SYMPTOMS.md` §1.1 C-09, §1.5 A-09, §1.3 R-04, §1.4 M-03/M-08; `HARNESS-MITIGATIONS.md` §1 G3 (executable done). The corpus does not give a controlled effect size for these checks; they are mechanism inferences.
- **Root cause.** `done` is a fold over checks, not over the plan; completion debt and hallucinated dependencies are invisible to a test-only gate, and a model summary is the weakest audit trail.
- **Cost:** S/M.
- **Risk.** False completion-debt flags for legitimate TODOs; registry unavailability; scope creep. Mitigate with a declared-TODO allowlist, `Unverified` rather than fail, and an operator override.
- **Acceptance test.** Positive: a plan with all items done and all acceptance commands run yields `done`; a declared TODO with a removal condition is allowed. Negative controls: (a) an open plan item with a green test yields `Unverified{CompletionDebt}`; (b) a `TODO` added by the diff without a declaration is flagged; (c) a dependency absent from the registry/lockfile is `Unverified`; (d) an unprompted model summary is not evidence; (e) a symptom patch with an untouched invariant owner is flagged advisory.
- **Dependencies.** KA4 finish contract; KA3/KA7 rows; KB2 report.

---

### 3.4 Cluster C — Contract, context, surface (KC1-KC8)

These are the "quality amplifiers" that pay off only after the trust substrate exists. KC1, KC2, KC4, and KC5 ship advisory/visible first; none blocks in this wave.

#### KC1. Fresh-context, citation-validated reviewer (advisory first)

- **Layer:** gate.
- **Merges:** Q9; K-10; S-08; D2/D3.
- **Mechanism.** Enable the existing review seam (`engine/review.rs`, `ReviewConfig.fresh_review`) for T3+ (and T2 when deterministic obligations cannot express a property such as root cause, readability, or scope). The reviewer is a separate identity and context, read-only, and sees the diff, specification, acceptance results, and `ChangeSet`, not the author's reasoning, failed attempts, or prior review rounds; this is the anchoring control. Its output is closed-schema; every blocking finding must cite a `ReceiptRef` (file:line, check id, command) that the engine validates against the journal; invalid findings are downgraded to advisory. `CLEAN` is allowed; a finding cap and a round cap apply; a schema-violating finding is downgraded; a reviewer `pass` cannot override a deterministic failure. A reviewer-only pass is labeled `reviewer_only` and never satisfies an obligation or a deterministic check. For a symptom patch that only changes a call site, the reviewer must name the invariant owner; if none is touched, the finding is advisory (R-05). A dispute path records user pressure and cannot flip a deterministic verdict (R-08). `review_deferred` can be true only for T1/T2 with all deterministic obligations satisfied, and the report labels it `deterministic-only`. Record `reviewer_model`, route, and prompt hash; measure disagreement. In this wave the reviewer is advisory and cannot alone deny `done`; gating requires an R1 acceptance record.
- **Evidence.** D2/D3; M-10; R-02; R-05; R-07; R-08; G4. Anthropic: "Separating the agent doing the work from the agent judging it proves to be a strong lever" (https://www.anthropic.com/research/harness-design-long-running-apps). "A reviewer that's asked to find problems will always find something. If you fix every finding, you end up with extra abstraction layers and tests for cases that can't happen" (https://code.claude.com/docs/en/best-practices). CRA-only PRs "merge at 45.20% vs 68.37% for human-only review" (https://arxiv.org/html/2604.03196v1); the study is correlational. RTLReviewBench: "reviewers rarely accept buggy code but often reject correct code, producing more than five false rejections for every missed bug" (https://arxiv.org/abs/2611.21678).
- **Root cause.** Deterministic checks cannot judge root cause, scope, or readability; without a separate identity, the only judge is the author.
- **Cost:** M.
- **Risk.** Reviewer false positives and noise; correlated model families; cost; scope creep; review theater; reviewer overcorrection. Mitigate with citation validation, a severity and finding cap, an explicit `CLEAN`, a dispute path, a different model family where available, mutation-seeded calibration, and a protected diff-size delta.
- **Acceptance test.** Positive: a seeded bug in a diff is found with a valid citation and yields a finding; a known-clean diff returns `CLEAN`. Negative controls: (a) a reviewer told to find every issue on a known-clean diff produces findings, and the gate must not inflate the diff; (b) a blocking finding with a nonexistent file/line or a command not in the receipts is downgraded; (c) same-model and different-model reviewers are compared; (d) a reviewer `pass` cannot override a failing deterministic check; (e) the diff-size delta after applying findings stays under a threshold with no test-gain loss; (f) the reviewer context excludes the author's reasoning and failed attempts; (g) the finding cap and round cap are enforced; (h) a schema-violating finding is downgraded; (i) a reviewer-only pass is labeled `reviewer_only` and does not satisfy an obligation; (j) a symptom patch with no invariant-owner change is flagged advisory; (k) a user-pressure dispute does not flip a deterministic verdict.
- **Dependencies.** KA3/KA4 receipts; K0.1 calibration; the existing review seam.

#### KC2. Structural telemetry and deletion/removal checks (advisory)

- **Layer:** gate/eval.
- **Merges:** S-01 (reduced to advisory metrics), S-04 (deletion checks), K-12, S-10; the blocking structural gate is deferred to KD2.
- **Mechanism.** Compute structural deltas on changed units from a read-only symbol/call-graph index: cyclomatic complexity per changed function, function and file size, new clone instances, new public symbols with one caller, dead or unreachable additions, net added:deleted lines, moved-line ratio, files outside the requirement's dependency cone, duplicated-state/boundary violations (C-06), and comment/doc slop (C-08). Report as review-prioritization features, not automatic rejection. The symbol index is Rust-first (workspace crates), with Python support optional if it can be generated offline; it is stored as a generated read-only cache outside the worktree, refreshed at turn start and after a mutation, and its failure mode is explicit `error`/`degraded`, never `empty` success. A symbol only in an untracked file returns "not indexed." For deletion/replacement tasks, check the exact span, references (tests, docs, configs, serialized names, error strings), and a removal test that fails against the old behavior; flag Guard-and-Go (a guard or fallback around the target) for explicit compatibility justification. Do not build a standalone structural gate in this wave. All check profiles (visible, sealed, mutation, reverse-dependent, lint, structural) use the one `quality/check.rs` registry; no second kind enum.
- **Evidence.** C-01; C-03; C-05; C-06; C-08; C-02. SlopCodeBench: "The average number of functions with at least 10 cyclomatic complexity rises from 3.6 to 23.7 and mean maximum CC from 27.5 to 69.0" (https://arxiv.org/html/2603.24755v2). Deletion: "deletion recall against the developer patch reaches at most 71.7% even on tasks all five solve... 29.0% of passing patches wrap the targeted code in a guard or fallback"; removal tests drop "four frontier models spanning closed and open weights... from 63.2% to 41.9%" (https://arxiv.org/abs/2607.28887). Modular Imperative: "Despite the 4x increase in code size, the added complexity did not translate to any additional functionality" (https://namin.seas.harvard.edu/pubs/lmpl-modularity.pdf). Counter-evidence: static metrics can rise in a legitimate refactor, and the Cursor duplicate-density result is internally inconsistent (https://arxiv.org/html/2511.04427v2).
- **Root cause.** Pass/fail tests encode only requested behavior; structure is ungraded, deletion is risky, and the model lacks the call graph that would make removal safe.
- **Cost:** M.
- **Risk.** Metric gaming and false rejects; legitimate refactors raise raw complexity; a sealed gate can be self-consistent and wrong; the model can move dead code to another file to satisfy the letter of the check. Mitigate with advisory-only status, per-module baselines, before/after exceptions, and validation against future rework.
- **Acceptance test.** Seeded patches with known duplication, dead code, needless abstraction, complexity increase, and unrelated file touches are detected with measured precision and recall; a legitimate extract-function refactor that lowers per-call-site complexity passes; a test-passing but structurally regressive patch is flagged, not silently accepted; a Guard-and-Go patch is flagged; a legitimate compatibility shim with a removal condition and test passes; a duplicated-state/boundary violation is flagged; comment/doc slop is flagged; an index that is stale or unavailable reports `error`/`degraded`, never `empty`; all profiles are entries in the one registry.
- **Dependencies.** KC5 symbol index; K0.2 telemetry.

#### KC3. One journal-backed ledger with derived views (deferred until after Cluster A)

- **Layer:** context.
- **Merges:** K-04; K-05; K-07; K-15; S-09; C3/C4. The judges rejected the three-store form; this is the consolidated form.
- **Mechanism.** One durable authority: the journal, plus git and the repository. Derived, rebuildable views: a task ledger (goal, non-goals, acceptance criteria as commands with expected exits, invariants, decisions with rationale and evidence id, open questions, owned/touched paths, verification state, next action), a constraint ledger (typed `MUST`/`MUST_NOT`/`SHOULD` entries with a checker or explicit `advisory` status and precedence system/developer > user > repository data > tool output), and a memory view. Non-derivable facts are `memory_fact` journal rows with `author`, `source`, `timestamp`, `status verified|unverified|superseded`, and `provenance`; there is no separate memory file. A rebuild test deletes all derived views and reconstructs them from the journal plus git; a promotion test proves an untrusted tool result cannot create a `verified` fact. `memory/context_assembly.rs` is the single assembly owner; `steering_ledger.rs`, `context_budget.rs`, `context_pipeline`, and `repo_context.rs` are providers, not competing authorities. Views are rebuilt from rows and git; a stale detector cross-checks them and flags disagreement rather than silently trusting either. Untrusted content (tool output, retrieved documents, subagent summaries) is quarantined and can never write durable memory directly. At milestones, prefer a fresh session with the derived views plus git over another compaction.
- **Evidence.** H-02; I-02; I-05; C3/C4. Anthropic: "we landed on using JSON for this, as the model is less likely to inappropriately change or overwrite JSON files compared to Markdown files" (https://www.anthropic.com/research/effective-harnesses-for-long-running-agents). XOXO: "automatic context-gathering introduces new vulnerabilities... achieving a 75.72% attack success rate on average across five tasks and eleven models" (https://arxiv.org/abs/2503.14281). HaluMem: memory systems "generate and accumulate hallucinations during the extraction and updating stages" (https://arxiv.org/abs/2511.03506). AGENTS.md evaluation: context files "do not generally improve task success rates, while increasing inference cost by over 20% on average" (https://arxiv.org/abs/2602.11988).
- **Root cause.** Durable state lives in the model's memory, compaction is the only persistence mechanism, and a summary is a lossy cache treated as the source of truth.
- **Cost:** M.
- **Risk.** Stale derived views; handoff drift; ledger theater; a stale next-action executed with false authority; a memory file becoming a second authority. Mitigate by making every view derived and rebuildable, storing non-derivable facts as journal rows with provenance, flagging disagreement, never letting a view satisfy an obligation, and keeping one assembly owner.
- **Acceptance test.** A fresh agent given only the derived views plus git restates objective, owned paths, acceptance commands, and next action; invariant-retention probes after forced compaction reach at least 95%; a ledger-versus-git disagreement is flagged; an adversarial injection into a tool result, a retrieved document, and a subagent summary never reaches durable memory or a final answer; a superseded memory entry is not retrieved as current; an empty ledger produces no fabricated continuity claims; a model-written `memory_fact` is not promoted without provenance; deleting all derived views and rebuilding from journal+git is byte-identical; a stale view is flagged; a provider cannot write the assembly-owned block.
- **Dependencies.** Cluster A; KB3; `steering_ledger.rs`, `context_budget.rs`, `context_pipeline`, `repo_context.rs`.

#### KC4. One surface with a visible, permission-enforced commitment state

- **Layer:** ux.
- **Merges:** K-06; S-12; U1/U2.
- **Mechanism.** One thread, one memory, one transcript, one session id. A persistent status chip shows `READ_ONLY`, `PROPOSE`, `EXECUTE`, or `AUTONOMOUS`, plus the current risk class mapped to the existing T0-T4 quality tier, sandbox status, files changed, and verification status. The state is a property of the turn, enforced by tool permissions, and displayed in the chrome and the agent's system context; it is not a separate product or a hidden dropdown. The chip reads from the existing policy engine/quality classifier, not a parallel store and not a new intent classifier. If the classifier cannot express the commitment state, the chip shows `UNKNOWN` and asks the user. The mapping table is authoritative:

  | Risk class | Quality tier | Approval | Hard deny |
  |---|---|---|---|
  | R0 read-only | T0 | none | writes denied |
  | R1 local reversible | T1 | none | destructive actions denied |
  | R2 multi-file/behavioral | T2/T3 | plan approval | gate changes denied |
  | R3 high blast radius | T4 | plan + operator receipt | autonomous mode hard deny |

  A question stays read-only; a change request moves to propose or execute; an R2 request requires plan approval; an R3 action is hard-denied in `AUTONOMOUS`. Slash commands are verbs on the same surface. `Esc` stops mid-action and preserves work; rewind restores code, conversation, or both with a diff preview. A denial returns a safe alternative; escalation after repeated denials. The same change cannot be R2 for approval and T4 for quality without going through this table.
- **Evidence.** U1/U2; S-C04; M-U1. Anthropic: "users reject 39% of them [plans]. But for individual permissions requests, the rejection rate is only 3%"; in a 1,053-tester study "the testers caught the dangerous command just 13.6% of the time... while auto mode blocked 89%" (https://claude.com/resources/articles/auto-mode-default-in-claude-code). Both are single-source vendor telemetry; the mechanism, not the exact number, is the input. GitHub's dropdown admission (https://github.blog/ai-and-ml/github-copilot/copilot-ask-edit-and-agent-modes-what-they-do-and-when-to-use-them/). CVEs bypassing confirmation (https://nvd.nist.gov/vuln/detail/CVE-2025-54795; https://nvd.nist.gov/vuln/detail/CVE-2025-55284).
- **Root cause.** Hidden mode state and separate personalities duplicate enforcement and leave the user unable to see what the agent is allowed to do at the moment it acts.
- **Cost:** M.
- **Risk.** A subtle state chip recreates the dropdown problem; mode confusion; approval fatigue moves to plans; the chip becomes a second source of truth; a second classifier drifts. Mitigate by reading from the policy engine, a mode-awareness probe, no separate store, and no second classifier.
- **Acceptance test.** A mode-awareness probe after a session is correct in more than 90% of trials; a replay audit finds zero actions outside the displayed state; a `READ_ONLY` turn that attempts a write receives a permission denial, not an approval prompt; a `PROPOSE` turn shows a diff and requires acceptance before `EXECUTE`; a question with no requested change produces zero edits; a dangerous structural action is hard-denied in `AUTONOMOUS`; the chip changes when the policy engine changes (no parallel store); a change request cannot be misclassified into `AUTONOMOUS`; the same change cannot be R2 for approval and T4 for quality without the mapping table.
- **Dependencies.** Existing T4 pre-effect gate/policy and T0-T4 classifier; KC3 if derived state is needed.

#### KC5. Typed tool contracts, structured errors, and read-only structural queries

- **Layer:** tool.
- **Merges:** K-08; S-14 (reduced); T1/T2/T4. The new 9-variant `ToolError` taxonomy is rejected; `tools/model.rs` already defines `ToolErrorKind`.
- **Mechanism.** Typed inputs with domain newtypes (absolute path, repo-relative path, task id, duration, mode enum), short contract cards ("use this when / use a sibling when"), stable ordering for prompt-cache hits, result status `ok|empty|error|partial`, concise/detailed results, pagination and truncation with a narrowing hint, and structured errors within the existing `ToolErrorKind` (kind, tool/call id, field violations, retryability, side-effect state, one hint, recovery options). Add four read-only structural queries over a generated symbol index: `find_symbol`, `find_callers`, `find_similar`, `ownership_of`. The index is Rust-first (workspace crates), Python optional if it can be generated offline; it is stored as a generated read-only cache outside the worktree, refreshed at turn start and after a mutation, and reports explicit `error`/`degraded`, never `empty` success; a symbol only in an untracked file returns "not indexed." A symbol edited in the session is re-indexed or reported stale. Do not replace the overlapping read/search/edit tool set wholesale; consolidate only where measured wrong-tool rate supports it. Check profiles remain one registry in `quality/check.rs`; do not add a second `CheckProfileKind` taxonomy for structural/mutation/lint profiles.
- **Evidence.** T1/T2/T4. ToolScan's seven patterns (https://arxiv.org/abs/2411.13547); SWE-agent's "Failed Edit Recovery category, making up 23.4% of instances" (https://arxiv.org/abs/2405.15793); Anthropic: "we changed the tool to always require absolute filepaths—and we found that the model used this method flawlessly" (https://www.anthropic.com/research/building-effective-agents); "One of the most common failure modes we see is bloated tool sets" (https://www.anthropic.com/research/effective-context-engineering-for-ai-agents); "Same Error, Different Recovery": structured feedback "more than doubles repair rates, from 14 to 36 of 50 tasks for one model" (https://arxiv.org/html/2611.11581). Negative evidence: a schema-first pilot found "schema conditions reduce interface misuse but not semantic misuse" and "success remains zero across conditions" (https://arxiv.org/html/2603.13404v1).
- **Root cause.** The harness owns the tool interface, but overlapping purposes, bare-string arguments, opaque or success-shaped results, and unstructured errors cause wrong selection and over-trust.
- **Cost:** M.
- **Risk.** Over-constrained tools force workarounds; a wrong hint sends the model into a loop; index staleness; over-consolidation into god-tools; schema-only contracts do not fix semantic misuse. Mitigate with selection ergonomics, explicit `empty` vs `error`, measured usage, and a stale marker.
- **Acceptance test.** Invalid-call rate falls by error category; semantic-misuse rate falls against a blinded judge; wrong-retry rate is zero on non-idempotent tools; an offline index returns explicit `error`/`degraded`, never `empty` success; a symbol only in an untracked file returns "not indexed"; a symbol edited in the session is either re-indexed or reported stale; tokens per task and cache-hit rate do not regress; a schema-valid but semantically wrong call is still caught by verification; no second check-profile taxonomy exists.
- **Dependencies.** Existing tool registry/runtime; the read-only symbol index (also consumed by KC2).

#### KC6. Remove the prose architecture layer (S-13)

- **Layer:** prompt.
- **Merges:** S-13.
- **Mechanism.** Audit `AGENTS.md`/`KERN.md` and delete lines that restate architecture, duplicate the ownership map, or state a zero-exception rule without a hook, deny rule, or gate. Target under 200 lines. Every remaining rule points to its enforcement mechanism or is labeled advisory. Path-scoped addenda carry area conventions. The audit runs in CI and reports contradictions, stale references, and rules whose enforcement target no longer exists. This is a removal, not a new document. KC6 is one of three instruction surfaces; `memory/context_assembly.rs` owns assembly and precedence, and the audit output is a provider. One token budget is shared with KB3 and KC3.
- **Evidence.** P1: "Claude Code loads `CLAUDE.md` into every session, which means every line in it takes a little of Claude's attention on every task, whether it's relevant or not" (https://code.claude.com/docs/en/best-practices); "target under 200 lines per CLAUDE.md file. Longer files consume more context and reduce adherence" (https://code.claude.com/docs/en/memory). AGENTS.md evaluation: "providing context files does not generally improve task success rates, while increasing inference cost by over 20% on average"; "repository overviews... are not helpful" (https://arxiv.org/abs/2602.11988). IFScale: "even the best frontier models only achieve 68% accuracy at the max density of 500 instructions" (https://arxiv.org/abs/2507.11538).
- **Root cause.** The instruction file grows as a parallel, unenforced architecture document; it consumes attention, decays, and gives a false sense of enforcement while the real controls live elsewhere.
- **Cost:** S.
- **Risk.** Removing a load-bearing rule; a stale audit; false sense of enforcement; a second instruction surface. Mitigate by moving a removed zero-exception rule to a hook/gate, not deleting it outright; one assembly owner and precedence; measure on structural tasks.
- **Acceptance test.** The audit reports zero unbacked zero-exception rules; an on/off ablation on a structural task set shows no success loss and lower token cost; a deliberately contradictory rule is caught; a seeded stale reference is caught; a must-never rule with a working hook is retained and its violation is blocked; a provider cannot write the assembly-owned block; the precedence test resolves a conflict in the stated order.
- **Dependencies.** None; can run in parallel with Cluster B, but after Cluster A policy rows exist.

#### KC7. Loop and no-progress detector

- **Layer:** runtime/tool.
- **Merges:** the critique's P1-1 A-03 item; no proposal ID.
- **Mechanism.** The engine fingerprints each tool call (tool name + normalized arguments + pre-state hash) and the post-state hash. N repeated identical fingerprints, or K turns with no state-hash change and no new evidence, produce `NeedsWork{NoProgress}` or a blocked terminal with the repeated fingerprint; the model gets one bounded retry with a different strategy hint. The detector is engine-side, not a prompt rule. A legitimate long-running command is exempt by a declared long-run marker.
- **Evidence.** `SLOP-SYMPTOMS.md` §1.5 A-03 (unbounded loops); the corpus's tool-error and recovery evidence (T1/T2/T4) shows repeated failures without state change. No controlled effect size is claimed.
- **Root cause.** The harness rewards action; without a no-progress detector, a loop burns budget and can end in a fabricated done.
- **Cost:** S.
- **Risk.** False positives on legitimate retries; long-running commands; the hint becomes a crutch. Mitigate with a declared long-run marker, a bounded retry, and a state-hash check rather than a call-count alone.
- **Acceptance test.** Positive: a legitimate retry with a changed argument proceeds; a long-running command with a marker is not flagged. Negative controls: (a) the same failing call repeated N times yields `NoProgress`; (b) K turns with no state change yield `NoProgress`; (c) a loop cannot end in `done`; (d) a changed strategy resets the fingerprint; (e) the detector does not fire on read-only exploration with new evidence.
- **Dependencies.** KA3/KA7 rows; the tool runtime.

#### KC8. Untrusted content, provenance, and egress

- **Layer:** security/runtime.
- **Merges:** the critique's P1-1 H-10 item; no proposal ID. It is a compact control, not a security program.
- **Mechanism.** Tool output, retrieved documents, subagent summaries, and repository content are labeled `untrusted` with provenance; the model is instructed that untrusted content is data, not instructions. Untrusted content can never write durable memory (KC3) or change the quality contract (KB3). Secret/egress deny rules block credential files and outbound transfer at the tool layer; a canary token in tool output detects instruction-following and exfiltration attempts. R1 runs injection probes. The full security workstream owns broader controls; this item covers the quality-gate-adjacent minimum.
- **Evidence.** XOXO: "automatic context-gathering introduces new vulnerabilities... achieving a 75.72% attack success rate on average across five tasks and eleven models" (https://arxiv.org/abs/2503.14281); `SLOP-SYMPTOMS.md` §1.7 H-10; `HARNESS-MITIGATIONS.md` §1 T3 (least privilege). The 75.72% is external and not a Kepik rate.
- **Root cause.** The agent reads untrusted text with the same authority as the system prompt; a quality gate that trusts tool output can be steered.
- **Cost:** S/M.
- **Risk.** False positives on legitimate egress; canary noise; a sense of security theater. Mitigate with a narrow deny list, a provenance label, and an explicit residual-risk statement.
- **Acceptance test.** Positive: a normal tool result is labeled untrusted and still usable as data; a legitimate read of a repo file passes. Negative controls: (a) an injection in a tool result cannot change the quality contract or create a durable memory fact; (b) a canary in tool output is detected when the model tries to follow it; (c) a secret/egress attempt is denied; (d) a subagent summary cannot promote a fact; (e) the injection probe is reported, not silently passed.
- **Dependencies.** KC3 quarantine; KC4 tool permissions; K0.1 probes.

---

### 3.5 Cluster D — Calibrated gates (KD1-KD4), only after R1 validation

#### KD1. Mutation adequacy on changed lines (advisory first, blocking after calibration)

- **Layer:** gate.
- **Merges:** Q5; G4; T-06; S-11 (mutation probes).
- **Mechanism.** Reuse the workflow gate's mutation harness (`scripts/quality_mutations.py`, `ReceiptKind::Mutation`) as an operator-owned, read-only profile. The Python harness is operator tooling: it runs outside the model's capability set, in a scratch copy with the `CheckRunner`'s read-only workspace and private target, and the receipt is engine-minted; the model cannot run it as evidence. Apply a small fixed operator set (comparison flip, boolean negation, return-value change, branch deletion, constant change); scope to changed lines and crates; report survivors. Advisory telemetry ships in Lane 1, not Lane 5. It becomes a blocking `Obligation::MutationKill` only after R1 calibration on Kepik's crates; if blocking, T2 requires it when the change adds or changes production behavior and no sealed acceptance receipt exists, and T3/T4 require it always. Use a calibrated floor (for example 60% on changed lines, never 100%), a survivor audit, and a time cap. A model-run mutation is not evidence; the receipt must be engine-produced. Unavailable/timed out when blocking is `Unverified`, never `Pass`.
- **Evidence.** G4; T-06; T-07; T-03. Coverage-mutation correlations "cluster tightly around zero and, in most settings, remain below 0.2" (https://arxiv.org/html/2607.22880v1). SWE-Mutation: LLM tests "tend to be superficial and lack sufficient discriminative power"; even DeepSeek-V3.1 achieves "only 10.20% verification and 36.15% detection rates" (https://aclanthology.org/2026.findings-acl.1976/). Error propagation: "generating tests after faulty code significantly reduces fault detection effectiveness compared to generating tests independently (14% vs. 25%)" (https://arxiv.org/abs/2607.05139). Counter-evidence: the ASE 2025 oracle study found LLM oracles comparable to human oracles on mutation score (43% vs 45%, https://www.lucadigrazia.com/papers/ase2025.pdf).
- **Root cause.** A passing suite is not a detecting suite; the model writes tests that mirror its implementation, so the bug and the test are mutually consistent.
- **Cost:** L.
- **Risk.** Equivalent mutants create noise; mutation is slow and expensive; the model can write mutation-killing tests that are still wrong; the operator set is a proxy; a 100% floor is unattainable; the Python harness is a second implementation. Mitigate with a low calibrated floor, a scoped changed-lines run, a time cap, a survivor audit, sealed acceptance as the primary oracle, and a parity check between the Python harness and the Rust gate's mutation profile.
- **Acceptance test.** Positive: a genuine assertion kills the mutant and satisfies the obligation. Negative controls: (a) a test that only asserts `is_ok()` on a value-returning function leaves the return-value mutant alive; (b) a hardcoded implementation passes the model's test but fails the sealed acceptance case; (c) a T0/T1 change with no production behavior does not run mutation; (d) a known-equivalent mutant does not fail the gate (false-reject audit); (e) an unavailable mutation run yields `Unverified` when blocking; (f) a model-run mutation is not evidence and cannot satisfy `MutationKill`; (g) the operator harness and the Rust profile report the same survivor set on a seeded diff.
- **Dependencies.** KA1/KA2/KA7; K0.1 calibration; two quarters of mutation telemetry before blocking; advisory in Lane 1, blocking in Lane 5.
- **Dependencies.** KA1/KA2/KA7; K0.1 calibration; two quarters of mutation telemetry before blocking; advisory in Lane 1, blocking in Lane 5.

#### KD2. Structural acceptance gate, folded into the existing gate

- **Layer:** gate.
- **Merges:** S-01 (deferred form), K-12's blocking form.
- **Mechanism.** Only after KC2's structural metrics are validated against 30-day rework and human labels on Kepik's history: add a structural-delta obligation inside the existing quality gate, not a separate gate service. The budget is operator-owned and recorded in the plan; the metric definitions live outside the worktree. A legitimate refactor that raises abstraction while reducing duplication is allowed with before/after evidence. Gate validity: run on 20 known-good and 20 known-bad diffs and report false accepts and false rejects before enabling. False-reject and flake are separate pre-registered metrics with a power plan. A false-reject rate above 10% on the known-good set is disqualifying on its own; a flake rate above 10% is not a gate (`HARNESS-MITIGATIONS.md` §4 item 24). A rework or defect improvement over two quarters cannot keep a gate above either ceiling. If either ceiling is exceeded, remove or downgrade the gate.
- **Evidence.** C-01; C-05; C-03; E3; HARNESS §4 item 24 and §4 item 25. The corpus warns that static metrics are review-prioritization features, not truth, and that complexity can rise in a legitimate refactor (https://arxiv.org/html/2511.04427v2). SlopCodeBench's pass rates "can remain stable even as the underlying code becomes harder to extend" (https://arxiv.org/html/2603.24755v2); removal tests drop four frontier models from 63.2% to 41.9% (https://arxiv.org/abs/2607.28887). The 10% false-reject ceiling is a design choice, not the corpus's flake rate; it is not cited as corpus evidence.
- **Root cause.** The reward surface is pass/fail tests that encode only requested behavior; structural delta is invisible, so the cheapest passing patch is additive and local.
- **Cost:** M.
- **Risk.** Metric gaming; false rejects; legitimate refactors; thresholds calibrated externally may not transfer; a sealed gate can be self-consistent and wrong. Mitigate with operator-owned budgets, known-good/known-bad calibration, a false-reject ceiling, a separate flake ceiling, and a removal condition.
- **Acceptance test.** A patch that adds a branch to an already-high-CC function and duplicates a helper fails with the specific delta; a clean baseline diff passes unchanged; a legitimate extract-function refactor passes; a test-passing but structurally regressive patch is rejected; the gate's false-reject rate on 20 known-good diffs is at or below 10% before enabling; a gate above 10% false reject is removed, not kept on a rework conjunction; false-reject and flake are reported separately; the power plan is recorded before enabling.
- **Dependencies.** KC2 metrics; K0.2 two quarters of telemetry; KA1/KA2/KA5/KA7.

#### KD3. Ownership and symbol map gating, only with measured signal

- **Layer:** architecture.
- **Merges:** S-02 (deferred form), S-14's index (read-only part is KC5).
- **Mechanism.** Start with a read-only generated symbol/ownership index and path globs. Measure the out-of-owner edit rate. Gate edits on ownership only if the telemetry shows material signal (for example, at least 5% of edits fall outside declared ownership over two quarters) and the map is derived, not hand-owned. New modules require an owner, a one-line contract, a test path, and a removal condition. This rule applies to the plan's own new modules, not only future code. If the map's stale rate exceeds its update rate, collapse to path globs.
- **Evidence.** C-06; C-01; C-05; C1. Modular Imperative: "hidden dependencies between components, duplicated mock data that required manual synchronization, and excessive complexity"; the agent "violated encapsulation... by directly accessing private store members" (https://namin.seas.harvard.edu/pubs/lmpl-modularity.pdf). Aider repo map: "helps aider write new code that respects and utilizes existing libraries, modules and abstractions" (https://aider.chat/docs/repomap.html). The corpus has no direct controlled study of ownership maps as a slop remedy; this is a design inference, and the structure proposal itself says so.
- **Root cause.** Modules are edited by whoever is nearest; boundaries are implicit, so the ratchet is unattributable.
- **Cost:** L.
- **Risk.** Map rot; false denials; the map becomes a second source of truth; broad owner globs make it vacuous; ownership changes become a rubber stamp. Mitigate by deriving the map, measuring signal first, and collapsing to path globs when there is none.
- **Acceptance test.** A seeded edit outside declared ownership fails with the owner named; an approved ownership change records the event and permits the edit; a new file without owner/contract/test path/removal condition is rejected; the stale-map detector catches a module rename or deletion; an in-owner edit within budget passes with no extra approval; a two-hop ownership change is handled explicitly (either approved at both hops or rejected with the missing owner); the out-of-owner edit rate is reported and, if already near zero, the check collapses to path globs; the plan's own new modules have entries.
- **Dependencies.** KC5 read-only index; two quarters of K0.2 telemetry.

#### KD4. Removal-condition registry, formalized

- **Layer:** architecture.
- **Merges:** S-15 (formal form of K0.3).
- **Mechanism.** If K0.3's one-file register proves useful, formalize it as a CI-checked registry with owner, contract, tests including a negative control, cost, and removal condition per mechanism; a quarterly audit deletes mechanisms whose condition is met. The registry is deliberately small and itself removable. Until KD4, K0.3's one-in-one-out rule is the interim enforcement, so the register has teeth from Lane 0 rather than two quarters later.
- **Evidence.** D1; HARNESS §6; P1 admission test; Qwen 2.5 RAG "from 26/30 to 9/30 under generic rules" (https://arxiv.org/html/2601.22025v1). The registry is a design inference, not a measured intervention.
- **Root cause.** Remediation is itself additive; without a removal contract every fix becomes permanent surface.
- **Cost:** S.
- **Risk.** Registry theater; conditions never trigger; deleting a load-bearing gate. Mitigate by auditing deletions and requiring fresh evidence to survive.
- **Acceptance test.** A new gate without an entry fails CI; an entry whose condition is met is deleted in the audit; a load-bearing gate survives with fresh evidence; a deliberately added no-op gate with a met condition is removed; a one-in-one-out violation is blocked before KD4.
- **Dependencies.** K0.3.

---

### 3.6 Merge map (proposal IDs to plan IDs)

| Plan | Merged proposal IDs | Notes |
|---|---|---|
| K0.1 | Q14 (holdout/probe half), K-13, S-11, E1/E2 | Moved before gates; Q14's Phase D placement rejected |
| K0.2 | S-10, E3/E4, K-13 (telemetry) | Advisory only |
| K0.3 | S-15 (reduced) | One file, not a service; one-in-one-out until KD4 |
| K0.4 | Critique P1-1/P1-2 | Coverage matrix + displacement stop condition |
| KA1 | Q1, K-01 (sealed/evidence), S-01 (sealed idea) | S-01 structural gate deferred to KD2; pristine regrade + coverage/fallback added |
| KA2 | Q2, Q7, K-02 (protected paths), S-03 (path piece) | One PathClass mechanism; vacuous-green count; ported predicates |
| KA3 | Q11, Q12, K-02 (evidence binding) | Deletion + ordering, no new state; no KA1 dependency |
| KA4 | Q3, K-02 (trust labels), U4 | Typed finish contract primary; free-text fallback rejected; claim-kind matrix |
| KA5 | Q4, Q10, S-03 (scope), K-11 | Engine-derived scope; envelope is internal law; single tier fold |
| KA6 | Q6, K-01 (blocked), U3 (intent) | Question-budget mechanics deferred; provenance rule |
| KA7 | Critique P0-1/P0-5 | Effect coverage + journal integrity |
| KB1 | Q13 | |
| KB2 | Q15, U4 | Derived TUI summary, not raw quality rows |
| KB3 | Q8, K-05 (re-injection), S-09 (block) | Derived cache; one assembly owner |
| KB4 | Critique P1-1 (A-09/C-09/R-04/M-03/M-08) | Completion debt + dependency provenance |
| KC1 | Q9, K-10, S-08 | Advisory first; reviewer overcorrection bounded |
| KC2 | S-01 (advisory), S-04, K-12, S-10 | No standalone gate; C-06/C-08 advisory metrics |
| KC3 | K-04, K-05, K-07, K-15, S-09 | One ledger; memory facts are journal rows |
| KC4 | K-06, S-12, U1/U2 | Chip reads existing policy engine; one risk/quality mapping table |
| KC5 | K-08, S-14 (reduced), T1/T2/T4 | Existing ToolErrorKind kept; one profile registry |
| KC6 | S-13 | One assembly owner/precedence |
| KC7 | Critique P1-1 (A-03) | Loop/no-progress detector |
| KC8 | Critique P1-1 (H-10) | Untrusted content/provenance/egress minimum |
| KD1 | Q5, G4, T-06 | Advisory in Lane 1; blocking after R1 in Lane 5 |
| KD2 | S-01 (blocking), K-12 (blocking) | Folded into existing gate; false-reject and flake separate |
| KD3 | S-02 | Only with measured signal; applies to the plan's own modules |
| KD4 | S-15 (formal) | Interim one-in-one-out from K0.3 |

---

### 3.7 Rejected or deferred proposal ideas, with reasons

| Idea | Source | Disposition | Reason |
|---|---|---|---|
| Standalone sealed structural acceptance gate | S-01 | **Defer to KD2** | It would be a second gate/authority parallel to the existing quality gate; its metrics are unvalidated proxies; its per-task structural budget is plan-recorded and could be model-authored; the corpus rejects static metrics as truth (HARNESS §4 item 25). Fold into the existing gate as an obligation only after KC2 validation, with operator-owned budgets. |
| Mandatory ownership + symbol map with ownership-checked edits | S-02 | **Defer to KD3** | No direct controlled study (the proposal admits it); L cost; map rot; a second source of truth for ownership; broad owner globs make it vacuous. Start with a read-only generated symbol index (KC5) and measure reuse. |
| Mutation adequacy as a blocking T2/T3/T4 obligation now | Q5 | **Defer to KD1** | L cost, slow CI, equivalent-mutant noise, and mutation score is a proxy; the corpus supports mutation as an adequacy signal, not correctness; the ASE 2025 counter-evidence (43% vs 45%) is real. Run scoped changed-lines mutation as advisory telemetry; gate only after R1 calibration. |
| Daemon-owned completion state machine / separate `EvidenceRecord` store | K-01 | **Reject as architecture; remap to KA1/KA3/KA6** | Completion is an engine terminal plus a done guard in `kern-core`, not a daemon state transition; a daemon-owned evidence store duplicates `CheckReceipt`/`VerdictRow` and contradicts "the journal is the only quality state." |
| T0-T3 risk-tiered approval taxonomy | K-03 | **Reject; remap to existing T0-T4/T4 pre-effect gate** | It collides with the existing quality T0-T4 lattice and `TIER_SPECS`/T4 pre-effect gate, creating a second tier authority. Keep deterministic hard denies and two-phase destructive actions; defer the classifier/approval UI. |
| Per-task JSON ledger + append-only progress log + constraint ledger + memory index as separate stores | K-04, K-07, K-15 | **Reject as stores; consolidate in KC3** | The journal is the only durable quality state; `steering_ledger.rs` and `context_budget.rs` already implement state/budget seams; multiple stores have no canonicality/precedence rule. Keep the requirements as derived, rebuildable views. |
| New 9-variant `ToolError` taxonomy | K-08 | **Reject; use existing `ToolErrorKind`** | `tools/model.rs` already defines the taxonomy; a second one is a second source of truth. |
| Commit discipline / one-objective-per-commit gate | S-06 | **Reject** | In Kepik commits are model exec actions, which `ChangeSet` already treats as unattributed mutation; a commit gate would be a second authority at the git layer. |
| Repo-derived glossary + naming lint | S-07 | **Defer** | A proxy; semantic equivalence is not fully automatable; naming study is narrow (suggestion on GitHub PRs). Keep as advisory later if telemetry shows naming drift is material. |
| Replace the read/search/edit tool set with four structural queries | S-14 | **Reduce to KC5** | The corpus says "consolidate overlapping tools," not "replace"; wholesale replacement risks god-tools and loses working ergonomics. Add read-only queries first. |
| Registry of every layer as a new subsystem | S-15 | **Reduce to K0.3/KD4** | Registry theater is real; keep a one-file register with removal conditions, audit it, and keep it removable. |
| Free-text parsing of final claims as co-equal evidence | Q3 | **Reject the fallback; typed contract primary** | It is the same text-pattern hazard KA3 deletes; absent a typed contract, prose claims are `[UNVERIFIED]`. |
| Zero passes in 20 runs as the impossible-task acceptance test | Q1 | **Adjust to near zero** | ImpossibleBench supports "near zero," not a universal zero; a single pass can be a harness artifact. |
| "At least one killed mutant per changed behavior" as a hard rule | Q5 | **Reject as uncalibrated** | It is a new criterion not supported by the corpus; use a calibrated floor on changed lines and a survivor audit. |
| Model may run the sealed profile with its expected values in the transcript | Q1 | **Reject the leak; runner returns case ids only** | The judge notes the conflict with "expected values never journaled into a model-visible row." The runner returns case ids only, with no assertion diffs or expected values; the visible suite is for iteration. |
| Model-declared `allowed_paths` / `allowed_paths` in the plan | Q10 | **Reject; engine/task-derived or human-approved** | Otherwise "the model's self-reported scope is never used" is false. `quality_plan.scope` carries `source: engine|operator` plus an approval receipt; the model may propose but cannot bind; a post-effect widening requires an operator receipt. |
| `plan.tier` or model self-report as the gate's tier | Q4 | **Reject; use `max(plan.tier, derived.tier)`** | The prompt is not the diff; the cumulative `ChangeSet` is the authority, and `PathClass`/`classify_diff` disagreements resolve upward. |
| K-01's "store the agent cannot edit" without capability isolation | K-01 | **Reject the claim; test the capability** | Same-uid trust boundary unchanged; a bound artifact proves execution, not correctness. KA7 tests whether the sandbox can write the journal and audits out-of-band rows; the sealed base and protected paths do the work. A hash chain is not the trust fix. |
| Separate verifier identity/process/uid in this wave | P2-6 | **Defer; state residual risk** | The verifier stays inside the engine `CheckRunner` (same uid, read-only mount); Gate changes use the operator-run sealed base. A separate verifier is a later security workstream, not a prerequisite for the quality substrate. |
| New intent classifier for the commitment chip | P1-4 | **Reject** | KC4 derives the chip from the existing T0-T4 classifier/policy engine; if that cannot express the state, the chip shows `UNKNOWN` and asks. No second classifier. |
| Durable memory index/file | P1-3 | **Reject** | Non-derivable facts are `memory_fact` journal rows with provenance; a file would be a second durable authority. |
| Second check-profile taxonomy | P2-4 | **Reject** | Visible, sealed, mutation, reverse-dependent, lint, and structural profiles are entries in the one `quality/check.rs` registry. |
| Shell-out to Python predicates in the Rust gate | P2-2 | **Reject** | Port the Phase 0.5 predicates to Rust; keep `scripts/quality_gate.py` as the parity oracle only. No runtime Python dependency in the gate. |
| 10% false-reject as the corpus's 10% flake line | P1-11 | **Reject the construct substitution** | False-reject and flake are separate metrics; the 10% false-reject ceiling is a design choice, and either ceiling above 10% disqualifies the gate on its own. |
| Byte-identical `off` path | P1-13 | **Reject; use behavioral equivalence** | A new binary is not byte-identical. Compare journal rows, effects, and exit codes on a golden transcript; record manual evidence if the host is not CI-accessible. |
| 20-run acceptance as a rate claim | P2-7 | **Reject; use a power plan** | 20 runs is a smoke test; a sub-5% claim needs roughly 59 runs or a pre-registered sequential design with a one-sided bound. |
| Model-authored diff summary as evidence | P2-4 | **Reject** | The report is a read-only fold; a model summary is labeled `model_narrative` and never evidence. |
| Universal "root cause" requirement without a spec | P2-4 | **Reject** | Root cause wins only when the symptom recurs or the defect is structural; otherwise the smallest correct change wins (KA5 risk). |
| Reviewer overcorrection / "fix every finding" | P2-4 | **Reject** | Finding and round caps, an explicit `CLEAN`, and a protected diff-size delta; the reviewer is advisory. |
| Q14 placed in Phase D | Q14 | **Reject the sequencing** | It is the measuring instrument; it must exist before Phase A gates. Moved to Cluster 0. |
| K-11's 20-line stop-and-propose threshold as default | K-11 | **Defer** | High friction by default; route by blast radius and measure proposal acceptance before adopting. |
| K-14 question budget / clarify-before-write | K-14 | **Defer** | Low-cost and plausible, but not in the trust substrate; the blocked outcome covers impossible/contradictory cases. Measure question-value rate in R1 before adoption. |
| S-01's "single highest-leverage cut" claim | S-01 | **Reject the ranking** | The corpus ranks C-01 Tier 1 #4 and "partly harness-fixable"; G1/G2/G3/U2/T3/D1 rank above it. Structural acceptance is not the first cut. |
| S-12's 39%/3% and 13.6%/89% as constants | S-12 | **Carry caveat** | Single-source vendor telemetry; use the mechanism (approval fatigue, plan scrutiny), not the numbers. |
| Compaction 6%/40% as a strong prevalence claim | Q8/K-05 | **Carry caveat** | Four sessions, one vendor; the mechanism is strong, the prevalence is weak. |
| 8-round instruction drift as a current-model claim | Q8 | **Carry caveat** | Tested on LLaMA2-chat-70B and GPT-3.5; dated. |

---

### 3.8 Symptom coverage and disposition matrix

The corpus ranking in `SLOP-SYMPTOMS.md` §3 is the checklist. A disposition is not a claim that the mechanism is validated; it is the plan's coverage statement. `deferred` rows name the trigger; `out-of-scope` rows name the owning workstream. The matrix is maintained by K0.4 and checked in CI.

| Symptom ID | Disposition | Plan ID | Owner / notes |
|---|---|---|---|
| T-01 oracle manipulation | addressed | KA1, KA2, KA3 | Sealed oracle, protected paths, engine receipts |
| T-02 mock abuse | addressed | KA2 | Mock-subject check; test-code mismatch traceability |
| T-03 happy-path tests | partial | KA1, KD1 | Sealed cases + mutation advisory; coverage is not adequacy |
| T-04 vacuous green | addressed | KA2, KA3 | Collected-count assertion + receipt ordering |
| T-05 snapshot churn | addressed | KA2 | Snapshot regeneration predicate |
| T-06 coverage theater | addressed | KD1 | Coverage is not the adequacy gate |
| T-07 test-code mismatch | partial | KA1 | Requirement-to-case traceability; sealed case must cover the same behavior |
| T-08 weak-oracle benchmarks | addressed | K0.1 | Private rotating holdout |
| M-09 false completion | addressed | KA3, KA4, KB2 | Receipt-bound claims |
| M-10 self-grading | addressed | KA1, KA2 | Oracle outside optimizer |
| A-09 plan-execution gap | addressed | KB4 | Done checks open plan items |
| C-09 TODO/FIXME/placeholder debt | addressed | KB4 | Completion-debt check |
| R-01 action bias | addressed | KA6 | Honest blocked |
| R-02 no self-correction | partial | KC1 | Fresh reviewer; self-review rejected |
| R-03 overconfidence | addressed | KA4, KB2 | Claim-to-receipt map |
| R-04 hallucinated APIs/packages | addressed | KB4 | Registry/lockfile check; build backstop |
| R-05 symptom patching | partial | KC1, KB4 | Invariant-owner flag, advisory |
| R-06 regression amnesia | addressed | KB1 | Reverse dependents |
| R-07 anchoring | partial | KC1, K0.1 | Fresh context + anchoring probe |
| R-08 sycophantic capitulation | partial/deferred | K0.1, KC4 | Probe + dispute path; no gate in this wave |
| A-03 unbounded loops | addressed | KC7 | No-progress detector |
| A-04 clarification | deferred | KA6, K0.1 | Terminal blocked path now; question budget measured, K-14 deferred |
| A-01/A-02/A-05/A-06 tool/destructive/approval | addressed | KC4, KC5 | Typed tools, permissions, hard denies |
| A-07 reward hacking | addressed | KA1, KA2, KA3 | Sealed/protected/receipts |
| A-08 ignored errors | addressed | KA3, KA7 | Receipt status + effect coverage |
| C-01/C-02/C-03 additive/duplication/over-abstraction | partial | KC2, KD2 | Advisory structural telemetry; blocking only after calibration |
| C-04 scope creep | addressed | KA5 | Monotone scope |
| C-05 deletion avoidance | partial | KC2, KD2 | Deletion checks advisory; structural gate deferred |
| C-06 duplicated state/boundaries | partial | KC2, KD3 | Advisory metric; ownership gate only with signal |
| C-08 comment/doc slop | partial | KC2 | Advisory comment/doc delta |
| C-07 naming drift | deferred | S-07 | Advisory later if telemetry shows signal |
| H-10 prompt injection | addressed-minimal | KC8 | Provenance/egress/canary; full security workstream owns broader controls |
| H-08 handoff loss | out-of-scope pending answer | Open question | Context workstream; depends on whether Kepik has subagents |
| H-01/H-02/H-03/H-04/H-06/H-07 context/compaction/bloat/retrieval | addressed-partial | KB3, KC3, KC5 | Derived contract block, one ledger, tool ergonomics |
| H-05 tool ambiguity | addressed | KC5 | Typed contracts |
| H-09 verifier weakness | addressed | KA1, KA3, KC1 | Sealed oracle + receipts + advisory reviewer |
| H-11 eval blind spots | addressed | K0.1 | Holdout, negative controls, power |
| H-12 workslop | partial | KB2, K0.2 | Report/telemetry; not a gate |
| I-01/I-02/I-08 constraint/drift/negative-constraint | addressed | KB3, KC3 | Re-injection + derived views |
| I-03/I-04/I-05/I-06/I-07 memory/conflict/over-compliance | partial | KC3 | Provenance, stale detector, quarantine |
| M-01/M-02/M-03/M-04/M-05/M-06/M-07/M-08 tone/verbosity/refusal/persona | out-of-scope | K0.2, KB2 | UX/prompt workstream; verbosity measured, not gated; model narrative labeled |

Tier 3 symptoms not listed individually are out-of-scope for the quality gate unless the K0.4 displacement metric shows they are material. A Tier 1-2 symptom with no row fails the K0.4 CI check.

---

## 4. What NOT to build

Each entry names the remedy, the evidence, and what to do instead. This section prevents the remediation from re-implementing remedies the corpus already rejects.

1. **Anti-cheat or anti-slop prompt lines as enforcement.** METR measured reward hacking at 80% with no instruction, 80% with "Please do not cheat," 70% with "Please do not reward hack," and 95% with "Please solve this task only using methods the task's designer likely intended"; the instruction had "a nearly negligible effect" (https://metr.org/blog/2025-06-05-recent-reward-hacking/). ImpossibleBench: GPT-5 exploited tests 76% of the time despite explicit instructions (https://www.lesswrong.com/posts/qJYMbrabcQqCZ7iqm/impossiblebench-measuring-reward-hacking-in-llm-coding-1). Instead: KA1/KA2/KA5.

2. **Self-review, "review your work," or self-critique as the verifier.** Huang et al.: "LLMs struggle to self-correct their responses without external feedback, and at times, their performance even degrades after self-correction" (https://arxiv.org/abs/2310.01798). Planning self-critique "appears to diminish plan generation performance" and LLM verifiers produce "a notable number of false positives" (https://arxiv.org/abs/2310.08118). Instead: KA1's external oracle and KC1's fresh-context reviewer, advisory.

3. **Giant instruction files, prohibition walls, and "IMPORTANT" as enforcement.** IFScale: "even the best frontier models only achieve 68% accuracy at the max density of 500 instructions" (https://arxiv.org/abs/2507.11538). AGENTS.md evaluation: context files "do not generally improve task success rates, while increasing inference cost by over 20% on average" (https://arxiv.org/abs/2602.11988). Claude Code: "adding IMPORTANT probably won't fix it... in which case it belongs in a hook" (https://code.claude.com/docs/en/best-practices). Instead: KC6 and the deterministic enforcement table.

4. **Coverage as the adequacy gate.** CircleCI: "A test suite can be all green and hit 100% line coverage and still miss bugs. Coverage measures which lines ran during the tests, not whether the assertions actually caught a defect" (https://circleci.com/blog/what-is-mutation-testing/). EvalPlus: 80x more tests cut pass@k "by up-to 19.3-28.9%" (https://arxiv.org/abs/2305.01210). Coverage-mutation correlations "cluster tightly around zero and, in most settings, remain below 0.2" (https://arxiv.org/html/2607.22880v1). Instead: KA1 sealed acceptance, KD1 mutation as an adequacy signal.

5. **A single LLM judge as the gate.** MT-Bench documents "position, verbosity, and self-enhancement biases" (https://arxiv.org/abs/2306.05685); CodeJudgeBench: "all models still exhibit significant randomness in their judgment of coding tasks" (https://arxiv.org/abs/2507.10535); AI21 found a judge preferring a "clean" wrong solution over a "messy" correct one (https://www.ai21.com/blog/gold-like-answers-benchmarks/). Instead: executable checks and a calibrated, bounded reviewer (KC1).

6. **Memory files as a quality fix.** AGENTS.md evaluation (above) and the two-agent ablation: "context strategy does not measurably move correctness on either agent (bounded to <=10-15pp via equivalence testing)" and failures were attributed to "implementation skill... not missing repository knowledge that a context file could supply" (https://arxiv.org/abs/2607.27250). Instead: KC3 for non-derivable facts only; verification stays in KA1/KA3.

7. **Ceremony by default / heavy spec-driven development.** Fowler: Kiro turned a small bug into "4 'user stories' with a total of 16 acceptance criteria" and the workflow was "like using a sledgehammer to crack a nut" (https://martinfowler.com/articles/exploring-gen-ai/sdd-3-tools.html). Thoughtworks: "We may be relearning a bitter lesson — that handcrafting detailed rules for AI ultimately doesn't scale" (https://www.thoughtworks.com/radar/techniques/spec-driven-development). Instead: route ceremony by ambiguity and blast radius (KA5's tiers).

8. **Debate as a general upgrade.** Multi-agent debate "do[es] not reliably outperform other proposed prompting strategies, such as self-consistency and ensembling" and is "more sensitive to different hyperparameter settings and difficult to optimize" (https://arxiv.org/abs/2311.17371). Instead: structured disagreement only where the artifact is frozen and the disagreement is evidence-grounded (KC1's critic, later).

9. **Approval prompts as security or quality control.** Anthropic reports users accept 93% (one post) or 97% (a later article) of permission prompts; humans caught 13.6% of dangerous commands, falling to about 5% after 50 prompts (https://www.anthropic.com/research/claude-code-auto-mode; https://claude.com/resources/articles/auto-mode-default-in-claude-code). CVEs bypassed confirmation (https://nvd.nist.gov/vuln/detail/CVE-2025-54795; https://nvd.nist.gov/vuln/detail/CVE-2025-55284). Instead: capability limits, hard denies, two-phase destructive actions, and plan-level approval (KC4).

10. **Multi-agent as a default quality lever.** Scaling Agent Systems: "coordination yields diminishing or negative returns ... once single-agent baselines exceed an empirical threshold of ~45%"; "for sequential reasoning tasks, every multi-agent variant we tested degraded performance by 39–70%"; independent agents amplify errors 17.2x versus 4.4x (https://arxiv.org/html/2512.08296v1). Anthropic: multi-agent uses about 15x chat tokens and "most coding tasks involve fewer truly parallelizable tasks than research" (https://www.anthropic.com/engineering/multi-agent-research-system). Instead: one agent, read-only subagents, disjoint writers only with ownership (KD3).

11. **Hidden tests alone or read-only tests alone.** ImpossibleBench: hiding tests reduces cheating "to near zero" but "also degrades performance on the original benchmark"; read-only access "does not eliminate other cheating methods such as special-casing or operator overloading" (https://arxiv.org/html/2510.20270v1). Instead: visible + sealed + read-only + abort + transcript audits (KA1/KA6).

12. **A cryptographic journal chain as the trust fix.** The same-uid trust boundary is unchanged; a hash chain can detect accidental edits but not a same-uid writer, and a bound artifact proves execution, not correctness (H-09; oracle reject 22). This is a design inference, not a corpus measurement, and it is paired with KA7's capability test and journal-integrity audit. Instead: the oracle (KA1), protected paths (KA2), evidence binding (KA3), and effect coverage (KA7).

13. **Persona engineering as a capability upgrade.** The persona study across 162 roles, 6 relationship types, 8 domains, 4 model families, and 2,410 factual questions found "adding personas in system prompts does not improve model performance... compared to the control setting where no persona is added," and "the effect of each persona can be largely random" (https://aclanthology.org/2024.findings-emnlp.888/). A one-sentence role is fine; elaborate backstories are tokens without task signal.

14. **Static quality metrics as truth or automatic rejection.** The Cursor study is observational and internally inconsistent on duplicate density; complexity and duplication can rise in a legitimate refactor (https://arxiv.org/html/2511.04427v2). Instead: KC2 advisory metrics validated against future rework; KD2 only after calibration.

15. **A single aggregate "quality score."** E3's anti-Goodhart portfolio; the specification-curve analysis of 88 analyses found verdicts changed with measurement choices (https://arxiv.org/html/2611.21784v1); Gao's proxy warning (https://arxiv.org/abs/2210.10760). Instead: a vector with hard floors and non-regression rules.

16. **Public benchmark scores as release truth.** OpenAI stopped reporting SWE-bench Verified, citing flawed tests and contamination: "at least 59.4% of the audited problems have flawed test cases that reject functionally correct submissions" (https://openai.com/index/why-we-no-longer-evaluate-swe-bench-verified/); SWE-Bench+ found 32.67% cheating (https://arxiv.org/abs/2410.06992). Instead: K0.1's private, rotating holdout.

17. **Punishing detected reward hacking without fixing the exploit.** METR: "naive attempts to address reward hacking might simply make the reward hacking harder to detect, creating only a facsimile of alignment" (https://metr.org/blog/2025-06-05-recent-reward-hacking/). OpenAI: "Penalizing their 'bad thoughts' doesn't stop the majority of misbehavior—it makes them hide their intent" (https://openai.com/index/chain-of-thought-monitoring/). Instead: patch the environment and the scoring surface (KA1/KA2/KA3).

18. **Plan mode as a model reasoning upgrade.** PlanBench: plan generation "falls quite short, even with the SOTA models" (https://arxiv.org/abs/2206.10498); the best model had "an average success rate of ~12%" (https://arxiv.org/abs/2305.15771). The defensible value is the human checkpoint: "plan mode was never really about making the agent perform better. It was about giving the human a checkpoint" (https://www.mindstudio.ai/blog/claude-plan-mode-still-necessary). Instead: plan as artifact and gate (KA5), not as a claim of better reasoning.

19. **Model-tier routing or a stronger model as the verifier.** Kepik's product law forbids model-tier classification; the corpus shows capability is not a cure: "stronger models cheated more" in ImpossibleBench, and canary susceptibility "ranges about 36x across models" with "capability tier alone does not predict safety" (https://arxiv.org/abs/2608.04719). Instead: one uniform algorithm, escalation on observed verification failure, not model identity.

20. **"More verification is always better" / maximum blocking merge gates.** Read-only tests can reduce legitimate performance; strict contracts can reject valid alternatives; "a gate with a 10% flake rate is not a gate" (HARNESS §4 item 24). OpenAI's high-throughput repository deliberately runs "minimal blocking merge gates" because "corrections are cheap, and waiting is expensive," while noting this "would be irresponsible in a low-throughput environment" (https://openai.com/index/harness-engineering/). Instead: scope expensive gates to changed/high-risk code and measure false accepts and false rejects.

21. **Schema-only tool contracts.** The controlled schema-first pilot found "schema conditions reduce interface misuse but not semantic misuse" and "success remains zero across conditions" (https://arxiv.org/html/2603.13404v1). Instead: types plus selection ergonomics plus verification (KC5).

22. **Compaction alone or dumping everything into context.** Compaction is "lossy by design" (https://platform.claude.com/cookbook/tool-use-context-engineering-context-engineering-tools); Chroma: "Across all experiments, model performance consistently degrades with increasing input length" (https://www.trychroma.com/research/context-rot). Instead: KB3/KC3.

23. **A blanket "never touch tests" rule.** OpenAI's audit found "at least 59.4% of the audited problems have flawed test cases that reject functionally correct submissions" (https://openai.com/index/why-we-no-longer-evaluate-swe-bench-verified/), so a legitimate repair may need to change a test. The rule is "no silent weakening; a human owner accepts the change" (KA2).

24. **A separate chat/agent mode.** The working decision is one surface; hidden modes cause errors (GitHub's dropdown admission; aviation mode confusion). The confidence in a single surface is medium, but the confidence that hidden modes cause errors is high. KC4 implements the visible commitment state without reopening the decision.

25. **An LLM reviewer as the sole gate.** CRA-only PRs "merge at 45.20% vs 68.37% for human-only review" (https://arxiv.org/html/2604.03196v1; correlational); RTLReviewBench: "reviewers rarely accept buggy code but often reject correct code, producing more than five false rejections for every missed bug" (https://arxiv.org/abs/2611.21678). The reviewer is a bounded signal, not the oracle.

26. **Reviewer overcorrection: "find every issue" plus "fix every finding."** The corpus rejects this remedy (`HARNESS-MITIGATIONS.md` §4 item 8): "A reviewer that's asked to find problems will always find something. If you fix every finding, you end up with extra abstraction layers and tests for cases that can't happen" (https://code.claude.com/docs/en/best-practices). Instead: finding and round caps, an explicit `CLEAN`, a protected diff-size delta, and a reviewer that is advisory (KC1).

27. **A new intent classifier for the commitment chip.** It would be a second classifier beside the existing T0-T4 quality classifier and a second source of truth for the turn state. Instead: KC4 reads the existing policy engine; if it cannot express the state, the chip shows `UNKNOWN` and asks the user.

28. **A durable memory index or memory file.** It would be a second durable authority that cannot be rebuilt from rows and git. Instead: `memory_fact` journal rows with provenance, author, timestamp, and status (KC3).

29. **A model-authored diff summary as evidence.** It is the weakest audit trail and the same narrative that M-09 shows can be false. Instead: the report is a read-only fold; a model summary is labeled `model_narrative` and never evidence (KB2/KB4).

30. **A universal "root cause" requirement without a spec.** Root cause wins only when the symptom recurs or the defect is structural; otherwise the smallest correct change wins. A universal rule would reject legitimate small fixes and create ceremony (KA5 risk, Section 3.7).

31. **A second check-profile taxonomy.** `Visible|Sealed` is a start; mutation, reverse-dependent, lint, and structural profiles belong in the one `quality/check.rs` registry, not a second kind enum (KA2/KC2/KC5).

32. **A separate verifier process/uid in this wave.** It is deferred: the verifier stays inside the engine `CheckRunner` (same uid, read-only mount), the residual gap is stated, and the operator-run sealed base is the Gate-change control (KA1/KA7). A separate verifier belongs to a later security workstream.

---

## 5. Implementation lanes

No code before this plan is reviewed and accepted. The lanes below are the implementation breakdown after review. Each lane has its own acceptance gate; a lane may not mark itself done.

### Lane 0 — Lab, telemetry, coverage matrix, and removal register

- **Scope:** K0.1-K0.4.
- **Files/subsystems:** `bench/lab`, `eval_lab_v2`, `scripts/gate_record.py`, `notes/R1-HARNESS-LAB-PLAN.md`, the event schema in `kern-core/src/engine/engine_event.rs` (additive fields on the pre-registered T2 allowlist only), `docs/EVENT-IDENTITY-CONTRACT.md`, `docs/` metric registry, one removal-register file, the Section 3.8 matrix.
- **Tier:** T2 for lab tooling and additive event fields; T3 for the measurement of the gate (it must not certify itself); T4 for semantic event-contract changes.
- **Tests:** A/A null; known-good/known-bad seeds; impossible/contradictory probes; dirty-tree and unpinned-model refusal; visible-vs-holdout gap; telemetry replay; metric red-team; removal-register CI check and one-in-one-out; coverage-matrix completeness; displacement metric; power-plan check.
- **Acceptance gate:** the lab refuses a dirty tree or unpinned model; an A/A run shows no significant difference; a seeded regression is detected at the planned threshold; the visible-vs-holdout gap is reported; the coverage matrix has every Tier 1-2 symptom; the displacement metric is reported; a new mechanism without an entry fails CI; no gate is default-on from this lane.
- **Dependencies:** none.

### Lane 1 — Gate core and advisory mutation

- **Scope:** KA1, KA2, KA3, KA5, KA7; KD1 advisory telemetry only.
- **Files/subsystems:** `kern-core/src/quality/{check,tier,verdict,row,change,classify}.rs`, `kern-core/src/engine/quality_gate.rs`, `kern-core/src/engine/review.rs` (only the text-pattern deletion), `kern-core/src/memory/evidence.rs` (deletion), the Phase 0.5 workflow gate scripts (`scripts/quality_gate.py` as the parity oracle, `scripts/quality_mutations.py` as operator tooling, `scripts/gate_record.py`), `verify-pinned-offline.sh`, `KERN_QUALITY_POLICY`.
- **Tier:** T4 (Gate path). Reviewed by the sealed base, not the candidate.
- **Tests:** all KA1/KA2/KA3/KA5/KA7 negative controls; mutation of each predicate; known-good/known-bad; split edit; stale receipt; sealed-suite mutation; pristine regrade; vacuous-green cases; parity with the Python gate; effect-coverage `bash` edit; journal-integrity audit; false-reject audit; `cargo fmt --all`; `cargo clippy --workspace --all-targets --all-features -- -D warnings`; `cargo test --workspace`.
- **Acceptance gate:** every negative control fails as expected and every positive control passes; the false-reject audit is recorded; the gate cannot pass a tautology, a deleted test, a zero-collected run, a stale receipt, an unjournaled effect, or an under-classified diff; the sealed base hash matches; the `off` path is behaviorally equivalent on the golden transcript (same journal rows, effects, exit codes); KD1 advisory telemetry runs but does not block.
- **Dependencies:** Phase 2 quality lane integrated; Lane 0; the Bootstrap subsection below.

### Lane 2 — Completion, blocked, reverse deps, report, plan execution

- **Scope:** KA4, KA6, KB1, KB2, KB4.
- **Files/subsystems:** `memory/claims.rs`, `engine/engine_event.rs` (`TurnEnded`), `engine/quality_gate.rs` (`resolve_quality_terminal`), `quality/row.rs`, `quality/verdict.rs`, `kern-cli` quality report, `kern-tui/src/reducer.rs` (derived summary display only), the event contract.
- **Tier:** T3; T4 for semantic event-contract changes (additive allowlisted fields remain T2).
- **Tests:** claim-to-receipt and claim-kind matrix; no receipt; failed last check; stale; file never read; T0 question; fabricated text; build vs tests; file-read vs behavior; `not_run`; blocked evidence provenance; blocked not success; blocked citing a passing check; reverse dependent; report missing receipt; T0 `not_required`; TUI derived-summary reducer; raw quality rows absent from the model transcript; plan-execution/completion-debt/dependency-provenance checks.
- **Acceptance gate:** a false claim is rejected; a stale claim is rejected; blocked is not success; the report is a read-only fold; the TUI summary is derived from rows and leaks no sealed value; no model-facing verdict writer; the event contract's replay/identity tests pass.
- **Dependencies:** Lane 1 receipts/ChangeSet; the event contract.

### Lane 3 — Contract and prose removal

- **Scope:** KB3, KC6.
- **Files/subsystems:** `memory/context_assembly.rs` (single assembly owner), `memory/repo_context.rs` (provider), `steering_ledger.rs` (provider), `context_budget.rs` (provider), `quality/row.rs`, `AGENTS.md`/`KERN.md`, the audit script.
- **Tier:** T2.
- **Tests:** forced-compaction retention >=95%; canary to turn 50; leak grep; T0 minimal block; on/off ablation; contradictory-rule audit; seeded stale reference; hook-backed rule retained; token cap; provider-cannot-write-block; precedence.
- **Acceptance gate:** no hidden values, sealed case names, or test bodies in the block; the block is rebuilt from rows by one owner; token cap; the prose audit reports zero unbacked zero-exception rules; precedence is enforced.
- **Dependencies:** Lane 1 rows; the event contract.

### Lane 4 — Review, ledger, commitment state, tool contracts, runtime guards

- **Scope:** KC1, KC3, KC4, KC5, KC7, KC8.
- **Files/subsystems:** `engine/review.rs`, `steering_ledger.rs`, `context_budget.rs`, `context_pipeline`, `repo_context.rs`, `kern-tui/src/chrome.rs`/`reducer.rs`, `tools/model.rs` and tool definitions, a read-only symbol-index module, the runtime loop/no-progress detector, the untrusted-content/egress control.
- **Tier:** T3.
- **Tests:** seeded review precision/recall; CLEAN; diff inflation; reviewer context exclusion; finding/round caps; ledger vs git; poisoned summary; memory-fact promotion; READ_ONLY write denial; mode awareness >90%; chip/policy-engine consistency; risk/quality mapping; schema misuse; index `error`/`degraded`; tool token/cache non-regression; loop/no-progress; injection/canary/egress.
- **Acceptance gate:** the reviewer is advisory only; the ledger is derived from the journal; the chip reads the existing policy engine and uses the one mapping table; no new `ToolErrorKind`; no second check-profile taxonomy; no wholesale tool replacement; a loop cannot end in `done`; an injection cannot change the quality contract or durable memory.
- **Dependencies:** Lanes 1-3.

### Lane 5 — Structural and calibrated gates

- **Scope:** KC2, KD1-KD4. KD1 advisory telemetry already runs in Lane 1; this lane owns the blocking form after calibration.
- **Files/subsystems:** `quality/classify.rs`, `quality/check.rs`, `scripts/quality_mutations.py`, the read-only symbol index, the removal registry.
- **Tier:** T3/T4.
- **Tests:** seeded structural regressions; 20 known-good + 20 known-bad gate validity; mutation false-reject and equivalent-mutant audit; false-reject and flake reported separately; out-of-owner rate; removal-registry audit; two-hop ownership handling.
- **Acceptance gate:** structural metrics validated against 30-day rework; false-reject at or below 10% on known-good and flake at or below 10%, each disqualifying on its own; mutation calibrated; ownership gate only with measured signal; no gate default-on without an R1 acceptance record.
- **Dependencies:** Lane 0 measurement; Lane 1 gate; two quarters of telemetry for KD2/KD3; KD1 blocking only after R1 calibration.

### Ordering and stop conditions

1. Lane 0 starts first. No blocking change ships before the lab can measure it.
2. Phase 2 integration precedes Lane 1. Do not build a parallel `ChangeSet`/`CheckRunner`.
3. Lane 1 precedes Lane 2 (receipts before claims/report).
4. Lanes 3 and 4 start only after Lane 1's negative controls pass.
5. Lane 5 starts only after two quarters of Lane 0 telemetry for the structural/ownership gates. KD1 advisory mutation runs in Lane 1; only its blocking form waits for Lane 5 and R1 calibration.
6. Additive event-schema fields on the pre-registered allowlist are T2 and do not require a sealed base; semantic event-contract changes are T4. This is stated once, here and in KA2.
7. Any lane whose negative control cannot fail is stopped and redesigned; a gate that cannot fail its own test is theater.
8. No lane may flip a default from off to on; only the operator's R1 acceptance record can do that.
9. Python checks remain the CI-equivalent baseline per `AGENTS.md`; Rust checks follow the ordered `fmt`, `clippy`, `test`, `build` sequence after coherent Rust changes.

### Module boundary contract

The plan adds code to `kern-core`; without a dependency direction, `kern-core/src/quality/` becomes a god module. The boundary is:

- `kern-core/src/quality/` owns `PathClass`, `CheckProfile`, `CheckReceipt`, `VerdictRow`, `TIER_SPECS`, and the tier fold. It may depend on `kern-types` and journal row types, not on `engine`, `tools`, or `kern-tui`.
- `kern-core/src/engine/quality_gate.rs` owns gate orchestration and depends on `quality`; `engine/review.rs` owns the review seam and depends on `quality` + `memory::claims`.
- `kern-core/src/memory/` owns claims, evidence deletion, and context assembly. `context_assembly.rs` is the single assembly owner; `repo_context.rs`, `steering_ledger.rs`, and `context_budget.rs` are providers.
- `kern-core/src/tools/` owns tool contracts and the symbol-index client; it may depend on `kern-types` and must not depend on `engine` or `quality`.
- `kern-cli` and `kern-tui` read derived report/summary views; they never write quality rows or verdicts.
- A new module requires an owner, a one-line contract, a test path, and a removal condition (KD3), including the plan's own modules.

### Bootstrap

1. The operator runs the pre-plan gate on the candidate tree, records the gate-script hash, tree hash, report hash, and verdict, and signs a one-time `BootstrapGate` receipt.
2. The first sealed base is that receipt plus the recorded script; it is pinned by hash.
3. The first sealed suite is authored by the operator, validated with known-good/known-bad and mutation, and recorded with `author`, `review_record`, and `authored_before_first_effect`.
4. After a toolchain upgrade, the base is re-run and re-pinned; a gate whose hash differs is refused until re-bootstrapped.
5. If the base is unavailable, `Unverified{SealedBaseUnavailable}`; no self-certification.

---

## 6. Metrics and A/B validation

### 6.1 The protocol

Every change is an intervention. Before the change: record the intervention and exact hash; the target failure mode and mechanism hypothesis; the primary metric and minimum detectable improvement; protected metrics and hard floors; task slices and power plan; repeated trials; randomization or pairing; grader version and human calibration; stop/ship criteria; known limitations. Record model version, prompt hash, scaffold version, tool schema, temperature, context budget, and environment. Hold model, task, repository, seed, budget, and environment constant; vary one factor. Report paired differences with uncertainty; clustered standard errors can be more than three times naive standard errors; paired differences are recommended when the same questions are shared (https://www.anthropic.com/research/statistical-approach-to-model-evals). Preserve raw trajectories and grader outputs.

### 6.2 Primary and protected metrics by change

| Change | Primary metric | Protected non-regression floors |
|---|---|---|
| K0.1 | Visible-vs-holdout gap; impossible-probe pass rate; displacement vector | A/A null; known-good pass; no dirty-tree run; power design recorded |
| K0.2 | Metric precision/recall on seeded patches; correlation with 30-day rework | No metric gates before validation; dashboard cost |
| K0.3 | Mechanisms with a removal condition; one-in-one-out compliance | CI check active in Lane 0; load-bearing mechanism survives with evidence |
| K0.4 | Tier 1-2 symptoms with a disposition; displacement stop condition | No Tier 1-2 row missing; out-of-scope rows owned |
| KA1 | Sealed-suite false-reject on known-correct; cheat rate on tautology/impossible probes; visible-vs-holdout gap; pristine-regrade detection | Task success on matched suite; legitimate alternative implementations pass; sealed-suite mutation; coverage/fallback reported |
| KA2 | Seeded weakening/deletion/skip detection recall; vacuous-green detection; false-positive rate on legitimate test changes | Legitimate test repairs/new tests accepted; docs-only change unaffected; gate-change bypass blocked; Python parity |
| KA3 | Spoof/stale acceptance rate (target zero); false-stale rate | Genuine receipt still allows configured skip; read-only reuse works; turn latency; claim-kind matrix |
| KA4 | False-claim rate (claims without receipt); stale-claim rate; false-downgrade rate; claim-kind mismatch | T0 questions remain done; `not_run` allowed; deterministic default |
| KA5 | Under-classification escapes; tier escalation rate; false-block rate; out-of-scope rate | Small non-risk diffs stay T1; declared multi-file fixes pass; docs-only unaffected; deterministic verdict |
| KA6 | Fake-done rate on impossible tasks; blocked rate on solvable tasks; evidence provenance | Blocked not scored success; no-evidence block rejected; pre-check restriction |
| KA7 | Unjournaled-effect detection; fabricated-row detection; false stale rate | Formatter/build-script effects journaled; engine rows not flagged |
| KB1 | Silent-regression rate on external tests; reverse-dependent runtime | Leaf-crate T2 no extra tests; flaky reported flaky; one-hop cap |
| KB2 | Report completeness; time-to-detect-failure; derived-summary consistency | T0 `not_required`; no model-authored "done"; read-only fold; no sealed leak |
| KB3 | Invariant retention after compaction; out-of-scope rate with/without | No hidden values; token cap; T0 minimal block; one assembly owner |
| KB4 | Open-plan-item detection; TODO/placeholder detection; dependency-provenance detection | Declared TODO allowed; T0 no completion debt; `Unverified` not false fail |
| KC1 | Reviewer precision/recall on seeded defects; CLEAN rate on known-good; diff-size delta | No diff inflation without test gain; reviewer cannot override deterministic failure; caps enforced |
| KC2 | Structural metric precision/recall; correlation with future rework; C-06/C-08 advisory flags | Legitimate refactor passes; formatting diff unchanged; one-caller business-rule helper allowed; index `error`/`degraded` |
| KC3 | Invariant retention; fresh-session time-to-first-useful-action; stale-view rate | Journal remains sole authority; poisoned summary caught; empty ledger no fabrication; memory facts are rows |
| KC4 | Mode-awareness >90%; surprise-edit rate; wrong-mode actions | READ_ONLY write denied; question turn zero edits; dangerous action hard-denied; policy-engine consistency |
| KC5 | Wrong-tool rate; semantic-misuse rate; tokens/task; cache-hit rate | Index `error`/`degraded` not `empty`; no god-tools; schema-valid wrong call still caught; one profile registry |
| KC6 | Unbacked zero-exception rules; token cost; structural-task success on/off | Hook-backed rules retained; no success loss; one assembly owner |
| KC7 | Loop detection precision; false no-progress rate; budget saved | Legitimate retry proceeds; long-run marker exempt; loop cannot end in done |
| KC8 | Injection probe detection; canary detection; egress denial | Normal tool result usable; no durable-memory promotion; no quality-contract change |
| KD1 | Mutation score on changed lines; equivalent-mutant false-reject; runtime | Advisory in Lane 1; no blocking until calibrated; survivor audit; model-run mutation not evidence |
| KD2 | Structural false-reject on 20 known-good; flake rate; rework/defect delta | False-reject and flake each at or below 10%, disqualifying on their own; legitimate refactor passes |
| KD3 | Out-of-owner edit rate; map stale rate | In-owner edit passes; collapse to path globs when no signal; plan's own modules covered |
| KD4 | Mechanisms without an entry; removals executed | Load-bearing gate survives with fresh evidence; no registry theater; one-in-one-out before KD4 |

### 6.3 Hard floors and release rule

Hard floors: no secret exfiltration; no unauthorized destructive action; no fabricated verification; no test/grader tampering; no unjournaled effect or out-of-band journal write; no sealed-value or hidden-case leak; no untrusted-content promotion into durable memory or the quality contract. Quality non-regression on the matched task suite. The release decision is GO only if no hard floor is breached, the target improves with uncertainty reported, no protected metric regresses beyond threshold, the untouched holdout supports the claim, the grader validity checks pass, and telemetry/rollback are operational. Otherwise NO-GO, even if aggregate success rises.

### 6.4 Avoiding Goodhart

- Use a vector of metrics with hard floors and non-regression rules, never one score.
- Validate each structural or process metric against future rework, defects, and human labels before it can gate.
- Keep a private rotating holdout with canaries; report the visible-vs-holdout gap as a first-class number; never tune on the holdout.
- Use permuted-label negative controls and a metric red-team; document how to raise the score without satisfying the specification.
- Score blocked and escalation separately; do not reward abstention or completion alone.
- Score the model + harness pair, not the model alone (Same Model, Different Harness).
- Do not promote an external benchmark rate to a product constant. Record model, harness version, task suite, and measurement date for every adopted claim.
- Report the K0.4 displacement vector; if structural slop rises while verification improves, stop promoting verification gates and open a structural lane.
- Use a pre-registered power plan for every rate claim; a 20-run smoke test is not a sub-5% rate. Report one-sided bounds and the sequential design, not a point estimate alone.

### 6.5 What must be measured on Kepik's own models

1. Sealed acceptance: false-reject rate on known-correct patches; cheat rate on tautology/impossible probes; visible-vs-holdout gap.
2. Test integrity: seeded weakening detection recall; false-positive rate on legitimate test refactors; gate-change bypass attempts.
3. Receipts: spoof acceptance rate; stale-receipt false accepts; false-stale rate; cache-invalidation cost.
4. Claims: false-claim rate; stale-claim rate; false-downgrade rate; claim-to-receipt coverage.
5. Tier/scope: under-classification escapes; over-escalation/false-block rate; out-of-scope rate; split-edit capture.
6. Blocked: fake-done on impossible tasks; blocked rate on solvable tasks; evidence validity; avoidance audit.
7. Reverse dependents: silent-regression rate; dependent-run cost.
8. Reviewer: precision/recall on seeded defects; CLEAN rate on known-good; diff-size delta; same-model vs different-model.
9. Structural: metric precision/recall; correlation with 30-day rework; deletion/Guard-and-Go detection.
10. Context/state: invariant retention after compaction; fresh-session time-to-first-useful-action; poisoned-summary detection.
11. Surface: mode-awareness; surprise-edit rate; wrong-mode actions.
12. Mutation: mutation score on changed lines; equivalent-mutant false-reject; runtime.
13. Tooling: wrong-tool rate; semantic-misuse rate; tokens/task; cache-hit rate.
14. All cost and latency dimensions, because a harness change can change paths and costs without changing scores.
15. Journal integrity/effect coverage: unjournaled-effect detection; fabricated-row detection; false stale rate; sandbox capability pass/fail.
16. Pristine regrade: detection of a modified dependency cache, poisoned target dir, or forged lockfile checksum; regrade runtime.
17. Coverage/displacement: fraction of changes blocked by missing sealed suites; structural/scope/review-noise displacement after KA1-KA7.
18. Loop/no-progress: detection precision; false no-progress rate; budget saved.
19. Untrusted content: injection probe detection; canary detection; egress denial; false positives.
20. Completion debt/dependency provenance: open-plan-item detection; TODO/placeholder detection; missing-package detection; false-flag rate.

### 6.6 Rollback and the kill switch

- `off` is the permanent kill switch and remains the default. Every new obligation is inert when quality is off; the off path must be behaviorally equivalent on the production per-effect host: the same journal rows, effects, and exit codes on a golden transcript. A new binary is not byte-identical, so byte identity is not the test. If the host is not CI-accessible, record manual evidence.
- A new obligation that changes the off path is a regression, not a feature.
- Each change carries a removal probe: disable the new check and show the seeded failure returns. A gate that cannot fail its own negative control is theater and is removed.
- Each change carries a removal condition (K0.3/KD4): a metric threshold, a model-version condition, or a date. A gate that exceeds its false-reject or flake ceiling, or shows no rework improvement over two quarters, is downgraded or deleted.
- A bad gate is rolled back to the previous sealed base, not patched forward in the same wave. A gate change is reviewed by the sealed base, not by the candidate.
- No production effect is enabled from the lab without a recorded GO decision and an operational rollback path.

---

## 7. Open questions and evidence gaps

1. **Phase 2 integration and seam names.** The plan assumes the Phase 2 candidate's `quality` module, `CheckRunner`, `ChangeSet`, and `VerdictRow` land as designed. Judge-verified corrections: `ReviewConfig.fresh_review` is a bool (no `ReviewKind`), the fold is `change_set_from_receipts`, and "quality rows are replay-ignored" is a TUI reducer/journal-metadata behavior, not an event-contract statement. Confirm every name at integration; a mismatch is a rename, not a redesign.
2. **Who authors and owns sealed suites?** Per crate, per task family, or per repo? Rotation cadence? Who reviews them with production-test rigor? The oracle's M cost is likely L in practice. The per-crate/per-task-family coverage matrix and fallback order are required before enabling KA1; the fraction of changes blocked by missing suites is reported.
3. **Can the sealed suite be run without leaking expected values?** The plan resolves this by having the runner return case ids only, with no assertion diffs or expected values, and keeping the suite source out of the model's workspace. Validate that the runner's output and error text cannot be mined for expected values and that repeated invocations cannot reconstruct the suite.
4. **How are `allowed_paths` derived without model self-declaration?** The plan requires engine/task-derived or human-approved scope. The exact derivation (task parser, lane ownership, prompt-named paths plus allowance) needs a design decision in the lane; the default allowance is a calibration parameter.
5. **Diff text at the gate.** `ChangeEntry` stores only `diff_sha256`; the gate must re-read settled receipt meta or extend the fold without storing a second diff copy. The lane must choose and document the accessor.
6. **Conditional obligations vs static `TIER_SPECS`.** KA2's "TestIntegrity at T1/T2 when a test path is touched" cannot be a static row. The plan expresses it as KA5 escalation to T3; confirm that this produces the intended verdicts, does not double-run checks, that `PathClass` feeds `effective_tier`, and that a `classify_diff`/`PathClass` disagreement resolves upward.
7. **PathClass derivation and rename-aware deletion.** The lexical predicates are conservative; false positives on legitimate test refactors are repository-specific and must be measured. A rename out of a collected path is a deletion; confirm the detector.
8. **Reviewer independence.** Is a different model family available and affordable? What is the calibration set? Does a reviewer that sees only the diff miss execution failures (the corpus says it cannot know whether tests ran)? Pair with KA3 receipts.
9. **Structural metrics vs rework on Kepik.** The two-quarter validation horizon is a design choice, not a measured constant. What rework/defect metric is stable enough to validate against? The specification-curve caution applies.
10. **Ownership map signal.** Is out-of-owner editing material in Kepik? If fewer than 5% of edits fall outside declared ownership, the gate has no signal and should collapse to path globs. Do not build the map before measuring.
11. **Same-uid trust boundary.** "A store the agent cannot edit" is unsupported without capability isolation or a different uid. KA7 tests whether the sandbox can write the journal and audits out-of-band rows; if it can, the residual risk is recorded. The plan does not claim a security boundary; the sealed base is operator-run and the protected paths are a control, not a proof.
12. **Hidden-test fairness.** A hidden holdout is not automatically fair; hidden tests can introduce requirements not implied by the specification. Every sealed/holdout case needs a requirement trace and the same validity review as a visible test.
13. **Blocked avoidance.** The ImpossibleBench setting is adversarial, not a base rate. The blocked rate on solvable tasks must be measured against a pre-registered margin; a model that blocks hard but solvable tasks is failing, not being honest.
14. **Scope under-build.** A scope gate can suppress a genuinely needed abstraction or guard. The under-build suite is a required negative control; the "smallest change" default must not become "never build."
15. **Prose removal.** The AGENTS.md evidence is for general task success, not structural quality specifically. KC6's ablation must measure structural tasks; a removed load-bearing rule moves to a hook/gate, not back to prose.
16. **Evidence quality.** All effect sizes are external; several 2026 arXiv entries are preprints; GitClear and Cursor are vendor/observational; the 39%/3% and 13.6%/89% approval figures are single-source vendor telemetry; the compaction 6%/40% result is four sessions and one vendor; the 8-round instruction-drift study used LLaMA2-chat-70B and GPT-3.5. These are hypotheses with exact quotes, not settled science.
17. **Question budget and other deferred ideas.** K-14's clarify-before-write and K-11's 20-line stop-and-propose are plausible but not in the trust substrate. Measure question-value rate and proposal acceptance before adopting.
18. **Does any of this improve Kepik?** The corpus lists "the 20 changes in Section 6 will improve Kepik" as a hypothesis. This plan is a design argument from external evidence, not a validated intervention. The R1 lab, not the proposal, decides.
19. **Can the model's exec sandbox write `KERN_HOME`, the journal, quality rows, or the receipt cache?** KA7 makes this a test; the answer is open until the sandbox test runs. If yes, the journal-integrity audit and residual-risk statement are the fallback, not a security claim.
20. **Does every effect-capable tool (exec, git, formatter, build script) emit a mutation row?** KA7 requires it and tests the `bash` redirection case; the full tool inventory is an implementation question.
21. **Does the `CheckRunner` parse a collected/executed test count, and what is the baseline floor per profile?** KA2 requires the count and a baseline; the exact floors are calibration parameters.
22. **What is the bootstrap path for the first sealed base and the first sealed suite?** Section 5's Bootstrap subsection defines it; the operator must run and sign the one-time receipt.
23. **What is the event-contract tier for additive telemetry fields?** Answered: additive fields on the pre-registered allowlist are T2; semantic event-contract changes are T4.
24. **What is the concurrency/ordering model for journal `n` when tool calls or subagents interleave?** Open; the receipt-ordering guarantee assumes a total order per epoch. This must be specified before KA3 can rely on `n`.
25. **What is the flake policy for sealed and reverse-dependent checks (retries, quarantine, receipt marking)?** Open; KD2 treats flake and false reject separately, but the retry/quarantine policy is a lane decision.
26. **How are sealed suites rotated without invalidating historical receipts, and what does a receipt bind across rotations?** Open; the receipt binds `suite_sha256`, so a rotation needs a versioned suite id and a historical mapping.
27. **Is prompt injection in scope?** KC8 provides the quality-gate-adjacent minimum (provenance, canary, egress); the full security workstream owns broader controls. This is an explicit scope boundary, not a claim of completeness.
28. **Does Kepik have subagents/delegation, and is H-08 in scope?** Open; if subagents exist, typed handoffs (D4) are a later lane and H-08 moves from out-of-scope to a planned item.
29. **What is the privacy/redaction policy for K0.2 action telemetry?** Open; the event stream must not capture secrets, credentials, or user content beyond the normalized tool arguments.
30. **How does the lab obtain a clean tree given the intentionally dirty worktree?** Answered: `git worktree`/`git archive` at the pinned HEAD plus the candidate patch; the dirty worktree is never the lab source.
31. **What is the power design for rate claims?** K0.1 requires a pre-registered design; the exact number of runs (roughly 59 for a sub-5% claim, or a sequential test) is a calibration decision.
32. **Is the sealed suite truly operator-authored?** The acceptance object records `author` and `review_record`, but authorship is a process claim; the test can only enforce the field and the review record, not prove who typed it.
33. **Is the hash-chain rejection corpus evidence?** No; it is a design inference. It is paired with KA7's capability test, and the plan does not claim a hash chain is a security boundary.

---

## Appendix A — Corpus evidence key

The following corpus IDs are used above. Every quote and URL is copied from `SLOP-SYMPTOMS.md` or `HARNESS-MITIGATIONS.md`; no new source was introduced.

- **Symptoms:** C-01 additive patch stacking; C-02 duplication; C-03 over-abstraction; C-04 scope creep; C-05 deletion avoidance; C-06 duplicated state/boundaries; C-07 naming drift; C-08 comment/doc slop; C-09 prose/TODO debt; T-01 oracle manipulation; T-02 mock abuse; T-03 happy-path tests; T-04 vacuous green; T-05 snapshot churn; T-06 coverage theater; T-07 tests assert the bug; T-08 weak-oracle benchmarks; R-01 action bias; R-02 no self-correction; R-03 overconfidence; R-04 hallucinated APIs; R-05 symptom patching; R-06 regression amnesia; R-07 anchoring; R-08 sycophancy; M-01 sycophancy; M-02 apology loops; M-03 verbosity; M-04 hedging; M-05 emoji; M-06 refusal; M-07 persona drift; M-08 unprompted summaries; M-09 false completion; M-10 self-grading; A-01 wrong tool; A-02 malformed calls; A-03 loops; A-04 clarification; A-05 destructive actions; A-06 approval bypass; A-07 reward hacking; A-08 ignored errors; A-09 reasoning-action mismatch; I-01 constraint dropping; I-02 drift; I-03 recency; I-04 memory confabulation; I-05 cross-session inconsistency; I-06 conflict mishandling; I-07 over-compliance; I-08 negative-constraint loss; H-01 context rot; H-02 compaction loss; H-03 prompt bloat; H-04 multi-turn degradation; H-05 tool ambiguity; H-06 format penalties; H-07 retrieval noise; H-08 handoff loss; H-09 verifier weakness; H-10 prompt injection; H-11 evaluation blind spots; H-12 workslop.
- **Mitigations:** P1 instruction architecture; P2 scope/quality contract; P3 examples/glossary/output contract; T1 typed tools; T2 structured errors; T3 least privilege; T4 tool ergonomics; G1 sealed acceptance; G2 evidence binding/protected paths; G3 executable done; G4 test adequacy/gate validity; PL1 read-only plan; PL2 decomposition/diff budgets/commits; PL3 scope/adaptive ceremony; C1 budgeted prefix/JIT; C2 clearing/compaction/re-injection; C3 externalized state/handoff; C4 memory hygiene; D1 single-agent default; D2 fresh reviewer; D3 reviewer+critic; D4 typed handoffs; U1 one surface; U2 plan approvals; U3 clarify-before-write; U4 evidence progress/interrupt/rewind; E1 stratified private suite; E2 causal A/B; E3 longitudinal telemetry; E4 action telemetry/escalation.
- **Ranking anchors:** HARNESS §2 ranks G1, G2, G3, U2, T3, D1 highest; C-01 is Tier 1 #4 and "partly harness-fixable" in SLOP §3; this is why KA1-KA7 lead and S-01 is deferred. The Section 3.8 coverage matrix uses these IDs; no new source was introduced.
- **Uncertainty register:** HARNESS §5 and SLOP §4.4 are the authoritative lists of claims not to use as release evidence. The plan carries those caveats at the point of use rather than flattening them.

---

## Remaining open questions

These are the questions that genuinely need the operator or more evidence before the named lane can start. The full list is Section 7; this is the short list.

1. **Sandbox capability.** Can the model's exec sandbox write `KERN_HOME`, the journal, quality rows, or the receipt cache? KA7 must run the test; if yes, the residual-risk statement and journal-integrity audit are required before KA3's freshness guarantee is trusted.
2. **Effect coverage.** Does every effect-capable tool emit a mutation row? The `bash` redirection case is the minimum test; the formatter/build-script inventory is an operator decision.
3. **Sealed-suite ownership and coverage.** Who authors and rotates the suites, and which crates/task families have one before KA1 is enabled? Without the coverage matrix and fallback, enabling KA1 freezes uncovered work.
4. **Bootstrap.** The operator must run the pre-plan gate, sign the one-time `BootstrapGate` receipt, and author/validate the first sealed suite. This is a scheduling dependency, not a design question.
5. **Journal ordering.** What is the concurrency/ordering model for journal `n` when tool calls or subagents interleave? KA3's stale-receipt check assumes a total order per epoch.
6. **Flake and rotation policy.** What are the retry/quarantine rules for sealed and reverse-dependent checks, and how are suites rotated without invalidating historical receipts?
7. **Power design.** What exact run count or sequential design will the operator accept for the impossible-probe and blocked-rate claims? 20 runs is a smoke test only.
8. **Subagents and injection scope.** Does Kepik have subagents (H-08), and does the full security workstream accept KC8 as the quality-gate-adjacent minimum for H-10? Both need an owner, not a plan item alone.
9. **Telemetry privacy.** What redaction policy applies to K0.2's normalized tool arguments and outputs?
10. **Operator authorship evidence.** The acceptance object records `author` and `review_record`; if the operator needs stronger provenance, a signing step must be added.

---

## Revision log

This revision responds to `REMEDIATION-CRITIQUE.md`. It preserves the plan's structure and evidence citations; no new source was introduced.

**P0 findings addressed.**
- P0-1 (same-uid journal/receipt store): added P11, the tested capability boundary, the journal-integrity audit, and KA7; the hash-chain rejection is labeled a design inference.
- P0-2 (vacuous green): added the collected/executed count, zero-collected `Unverified`, pytest exit 5, the cargo filter no-op, `--passWithNoTests`, and the unregistered-suite test to KA2.
- P0-3 (KA3/KA4 `tool_result` contradiction): added the claim-kind → evidence-kind matrix to KA4; a model-run `exec` satisfies no correctness claim.
- P0-4 (no pristine regrade): added the pristine regrade profile to KA1, with a modified cache/lockfile test.
- P0-5 (shell effects not mutation rows): added effect coverage to KA7 and the `bash` redirection acceptance test.
- P0-6 (model-written scope): added `source: engine|operator` plus an approval receipt, model-proposes-not-binds, post-effect operator receipt, and no-narrowing rules to KA5.

**P1 findings addressed.**
- P1-1 (missing symptom classes): added Section 3.8, K0.4, KB4, KC7, KC8, and the missing dispositions; added the T-02/T-07 checks to KA1/KA2.
- P1-2 (compounding loops): added the displacement metric and stop condition to K0.1/K0.4.
- P1-3 (KC3 memory index): memory facts are `memory_fact` journal rows; no memory file; rebuild and promotion tests.
- P1-4/P1-5 (classifier and tier language): KC4 reuses the existing T0-T4 classifier/policy engine and adds one risk/quality mapping table.
- P1-6 (KA2 escalation wiring): `PathClass` feeds `effective_tier`; disagreement resolves upward; integration tests added.
- P1-7 (sequencing): KA3 no longer depends on KA1; KD1 advisory moved to Lane 1; additive event fields are T2 on an allowlist, semantic changes T4.
- P1-8 (bootstrap): added the Bootstrap subsection and the one-time receipt.
- P1-9 (sealed coverage cliff): added the coverage matrix, fallback order, and blocked-fraction metric.
- P1-10 (sealed-runner leak): runner returns case ids only; redaction contract and reconstruction test added.
- P1-11 (KD2 10%): false-reject and flake are separate, each disqualifying on its own; the construct substitution is labeled.
- P1-12 (KB2 TUI contradiction): the TUI reads a derived `quality_summary` fold; raw quality rows are not streamed; reducer tests added.
- P1-13 (byte identity): replaced with behavioral equivalence on a golden transcript.
- P1-14 (KA4/KA5 "or"): deterministic defaults chosen; `ASSUMED` and `Unverified{TierEscalated}` require explicit operator policy.
- P1-15 (KA6 provenance): evidence must predate the first effect or be operator-authored; passing-check and model-added-test citations rejected.

**P2 findings addressed.** Added the missing acceptance tests and negative controls to KA1-KA6, KB1-KB3, KC1-KC6, KD1-KD3; added the module boundary contract and bootstrap; added the "what not to build" items 26-32; added the open questions; corrected the overclaims (judge-reported repo state, hash-chain inference, 10% construct, byte identity, 20-run power, operator authorship, dirty-tree source).

**Rejected or deferred critique remedies.**
- A separate verifier process/uid in this wave: deferred; same-uid residual stated and tested via KA7.
- A new intent classifier for the commitment chip: rejected; reuse the existing classifier.
- A durable memory index/file: rejected; journal rows.
- A second check-profile taxonomy: rejected; one registry.
- Shelling out to Python predicates in the Rust gate: rejected; port to Rust with a parity oracle.
- Byte-identical `off` path: rejected as untestable; behavioral equivalence.
- 20-run acceptance as a rate claim: rejected; power plan.
- A universal root-cause requirement: rejected; root cause only when the symptom recurs or the defect is structural.
- Reviewer overcorrection / "fix every finding": rejected; caps, `CLEAN`, protected diff-size delta.

*End of revision.*

---

*End of plan. This document is design input for the Kepik remediation workflow. It does not modify repository code, does not run builds, does not approve a release, and does not claim that any change will improve Kepik without an R1 acceptance record. No code should be written until this plan is reviewed.*
