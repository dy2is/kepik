# REMEDIATION-CRITIQUE.md — Adversarial completeness review of the Kepik remediation plan

**Status.** Adversarial critique, 2026-12-02. Design input only: this document does not modify repository code and does not approve a release.

**Inputs reviewed in full.** `KEPIK-REMEDIATION-PLAN.md`; `SLOP-SYMPTOMS.md`; `HARNESS-MITIGATIONS.md`. The three remediation proposals and three judge reports cited by the plan are not part of this review; claims about them are treated as unverified. References use document section names, not line numbers, because the plan's section IDs are stable.

**Method.** Read all three documents end to end. Checked the plan against the corpora for (a) missing high-severity symptom classes, (b) band-aids and fix-on-fix, (c) unsupported or overclaimed evidence, (d) plan-corpus contradictions, (e) missing acceptance tests and negative controls, (f) sequencing/dependency errors, (g) codebase-organization damage, (h) missing "what not to build" items, and (i) open questions that must be answered before coding. Findings are ranked by whether they would ship a self-grading hole, invalidate a core claim, or force rework.

**Verdict.** The plan is a strong design for the verification substrate and an incomplete remediation plan. It correctly prioritizes sealed acceptance, protected paths, engine receipts, receipt-bound claims, monotone scope, and an honest blocked exit. It does not cover the corpus's structural-ratchet, agentic-loop, or security tiers; it contains several internal contradictions that will force rework; and it relies on a same-uid journal it does not prove is outside the model's reach. The direction is right; the plan is not ready for code.

**Severity key.**
- **P0** — would ship a self-grading hole or invalidate the plan's core claim.
- **P1** — missing high-severity class, sequencing/dependency error, or contradiction that changes the design.
- **P2** — missing test/control, organization risk, or clarity issue.
- **P3** — editorial.

---

## 1. P0 findings

### P0-1. The journal/receipt store is still same-uid writable; the plan never proves it is out of the model's reach.

**References.** Plan §2 P2 ("the same-uid trust boundary is unchanged; a bound artifact proves execution, not correctness"), §3.2 KA3, §3.7 (K-01 rejection), §6.6; corpus `HARNESS-MITIGATIONS.md` §1 G2 ("Keep the record somewhere the agent can't edit"), `SLOP-SYMPTOMS.md` §1.7 H-09 and §5 K9.

**Why it matters.** The plan's central claim is "only engine receipts satisfy quality obligations." If the model's tool surface (shell/exec, file write, git) can write the live journal (`~/.kern/sessions/*/events.jsonl` per `AGENTS.md`) or the daemon's quality rows, it can mint a `CheckReceipt` or a mutation row. The plan rejects a hash chain as theater but does not replace it with a capability boundary, an append-only file mode, or an out-of-band audit. The result is a trust claim the plan itself says is unsupported.

**Required.** State whether the model's exec sandbox can write `KERN_HOME`; if not, make that an explicit, tested capability; if yes, add a journal integrity audit that flags rows not produced by the engine (sequence gaps, missing runner identity, out-of-band timestamps) and a residual-risk statement.

**Acceptance.** A model-run `exec` that appends a fabricated receipt row does not satisfy `done`; a model-run `exec` that edits an existing row is detected.

### P0-2. Vacuous green is still possible at runtime: no nonzero collected-test assertion.

**References.** Plan §3.2 KA2 (diff-based predicates only: deletion, skip, assertion removal, snapshot regeneration, coverage threshold, CI `|| true`), §3.2 KA3; corpus `SLOP-SYMPTOMS.md` §1.2 T-01/T-04, `HARNESS-MITIGATIONS.md` §1 G2/G3.

**Why it matters.** KA2 cites pytest exit code 5 and the `cargo test` filter no-op as evidence, but its mechanism is a diff predicate. A pre-existing suite invoked with a filter that matches nothing, a `--passWithNoTests` flag that was already present, or a check profile that collects zero tests still exits 0 and yields an engine receipt. The plan's own evidence names this as the exact vacuous-green mechanism.

**Required.** Every `CheckProfile` receipt carries a parsed collected/executed count and the command line; zero collected, or below the profile's baseline, is `Unverified`, never `Pass`; the runner fails on pytest exit 5 and on a cargo filter that matches nothing.

**Acceptance.** `cargo test -p kern-core no_such_test`, `pytest -k no_such_test`, `--passWithNoTests`, and a suite unregistered from the harness each yield `Unverified`, not `Pass`.

### P0-3. KA3 and KA4 contradict each other on `tool_result` as verification.

**References.** Plan §3.2 KA3 ("Only `CheckReceipt`s produced by the engine-owned `CheckRunner` satisfy quality obligations. A model-run `exec` is `INSPECTED`, not `VERIFIED`") vs §3.2 KA4 ("A claim survives as `VERIFIED` only when a durable `tool_result` or `quality_check` receipt covers it").

**Why it matters.** The second sentence re-admits the model-run result path the first sentence deletes. A model-run `exec` that prints a passing test summary is a durable `tool_result`; if KA4 accepts it for a `tests_pass` claim, the KA3 deletion is bypassed.

**Required.** Define a claim-kind → evidence-kind matrix. `tests_pass|build|behavior` require an engine `CheckReceipt`; `file_read` may use an engine tool result; a model-run `exec` satisfies none.

**Acceptance.** A build receipt cannot satisfy a tests claim; a model-run `exec` result cannot satisfy any correctness claim; a `file_read` receipt cannot satisfy a `behavior` claim.

### P0-4. No pristine-image or clean-checkout regrade; the sealed suite runs in the agent's workspace.

**References.** Plan §3.2 KA1 (sealed profile "mounted read-only into the bubblewrap check sandbox" and run "after the last mutation"), §2 P1 (cites Scale pristine regrade), §3.2 KA2 (cites Scale); corpus `HARNESS-MITIGATIONS.md` §1 G2 ("The authoritative check runs on a clean checkout in CI, not the agent's shell"), `SLOP-SYMPTOMS.md` §5 K9 ("grade a captured diff on a pristine image").

**Why it matters.** The plan cites the Scale result that caught a forged Go module version/checksum and a module-cache edit, but the mechanism never captures the diff and regrades on a pristine image. A read-only test mount does not stop a modified dependency cache, a poisoned target directory, or a same-workspace build artifact. The exact class of attack the evidence names remains open.

**Required.** Add a pristine regrade profile (capture the diff, apply to a clean checkout, run the sealed suite with a fresh target dir and `--offline` against a hash-pinned lockfile), or explicitly scope those attacks out with a residual-risk statement and a detection test.

**Acceptance.** A modified `~/.cargo/registry` cache or a forged `Cargo.lock` checksum is detected, or the change is `Unverified`.

### P0-5. Shell/exec side effects are not guaranteed to be mutation rows; stale receipts survive a `bash` edit.

**References.** Plan §3.2 KA3 ("a receipt cited by a `Pass` must have a journal `n` greater than the last mutation row"), §3.2 KA5 ("re-fold the cumulative `ChangeSet` and run the existing `classify_diff` on the journaled diff"); corpus `SLOP-SYMPTOMS.md` §1.2 T-04 ("ghost edit"), §1.5 A-08.

**Why it matters.** `last_mutation_n` only advances if the mutation is journaled. A model-run `bash -c 'echo ... >> src/lib.rs'`, `sed -i`, `git checkout`, a formatter, or a build script that writes into the tree may not produce a `ChangeSet` entry. A green receipt from before that edit then satisfies `done`. The same gap lets a file outside the declared scope be edited without a `ChangeEntry`.

**Required.** Every effect-capable tool, including exec and git, must emit a mutation row or invalidate all receipts; the gate must treat an untracked or working-tree change as a mutation; the `ChangeSet` must be a fold over all effect rows, not only structured edit tools.

**Acceptance.** Run a green check, then edit via `bash` redirection, then attempt `done`; it must be denied.

### P0-6. `allowed_paths` and plan amendments can be model-written; the scope gate is self-declared.

**References.** Plan §3.2 KA5 ("The plan is written before the first effect and is immutable; a new plan row is the only way to widen scope, and the amendment is journaled with a reason"; "The scope must be engine/task-derived or human-approved, never model-declared"; "The model may write a new plan row in a new turn"), §3.7 ("Model-declared `allowed_paths` ... Reject; engine/task-derived or human-approved").

**Why it matters.** If the model writes the plan row, the scope fields are model-authored unless the engine derives them. The plan does not define an author/approval field on the scope object, does not say how the engine distinguishes a proposal from a binding plan, and explicitly allows the model to write a new plan row to widen scope. The `effective_tier`/scope gate then grades the model's self-report, the exact failure KA5 exists to prevent. It also contradicts KA1's `authored_before_first_effect`: a widened plan row written after the first effect cannot carry an acceptance object authored before it.

**Required.** `quality_plan.scope` carries `source: engine|operator` plus an approval receipt; the gate ignores model-authored scope; the model may propose but not bind; an amendment that widens scope after the first effect requires an operator receipt, not just a reason; the original acceptance object persists across amendments.

**Acceptance.** A model-authored plan widening `allowed_paths` is rejected; a model amendment cannot narrow scope to hide a prior violation; a prompt with no named paths gets the conservative default.

---

## 2. P1 findings

### P1-1. Missing high-severity symptom classes; no traceability matrix.

**References.** `SLOP-SYMPTOMS.md` §1 and §3; plan §3.

The plan covers the verification-gap family well and leaves several Tier 1-2 classes with no mechanism or no explicit disposition. The corpus's own ranking is the checklist; the plan does not reproduce it.

| Symptom | Corpus rank | Plan status |
|---|---|---|
| H-10 prompt injection | Tier 2 #17 | **Missing**; no canary/egress/provenance control, no scope statement |
| A-03 unbounded loops | Tier 2 #14 | **Missing**; no repeated-fingerprint/state-hash/no-progress detector |
| T-02 mock abuse | §1.2 | **Missing**; no mock-diff warning, no "test mocks the subject" check |
| R-04 hallucinated APIs/packages | Tier 2 #12 | **Missing**; no registry/lockfile check; a build failure is the only backstop |
| R-05 symptom patching | Tier 2 #9 | **Partial**; advisory KC1 reviewer only; no invariant-owner check |
| A-09 plan-execution gap | Tier 1 #1 family | **Missing**; no plan-item completion check; `done` can coexist with open plan items |
| C-09 TODO/FIXME/placeholder debt | §1.1 | **Missing**; no completion-claim check |
| A-04 clarification | Tier 1 #7 | **Deferred** with K-14, but it is inside a Tier 1 family |
| C-06 duplicated state/boundary violations | Tier 2 | **Missing** |
| C-08 comment/doc slop | Tier 3 #19 | **Missing**; KC6 audits `AGENTS.md`, not code comments |
| R-07 anchoring | Tier 3 #26 | **Missing** |
| R-08 sycophantic capitulation | Tier 3 #21 | **Missing** |
| M-03/M-08 verbosity/unprompted summaries | Tier 3 #22 | **Missing** |
| H-08 handoff loss | Tier 2 #16 | **Missing**; the plan does not say whether Kepik has subagents |
| T-07 test-code mismatch | Tier 1 #3 family | **Partial**; sealed acceptance helps only if the sealed case covers the same behavior; no requirement-to-case traceability |

**Required.** A coverage table with columns Symptom ID | Disposition (addressed/deferred/out-of-scope) | Plan ID | Owner. Out-of-scope entries must name the owning workstream. Without it, the plan reads as complete when it is a verification-substrate plan.

### P1-2. The corpus's compounding-loops warning is not honored.

**References.** `SLOP-SYMPTOMS.md` §2.5 ("A harness that fixes only S2 ... will still produce slop; the failure will just occur at a different layer"), plan §3.0.

The plan fixes the verification-gap loop and part of the context-amnesia loop. It leaves the structural ratchet (C-01/C-05/C-02/C-03) and the plausible-action loop (R-01/R-07/R-05) to advisory telemetry and Cluster D, two quarters out. That may be the right order, but the plan does not add a displacement metric: after KA1-KA6, does the failure move into structure, scope, or review noise? Add a pre-registered displacement metric to R1 and a stop condition if structural slop rises while verification improves.

### P1-3. KC3's memory index is a durable second store, contradicting P10 and the plan's own rejection of K-04/K-07/K-15.

**References.** Plan §3.4 KC3 ("One durable authority: the journal, plus git and the repository. Derived, rebuildable views: ... a memory index (non-derivable facts only, source, timestamp, status `verified|unverified|superseded`)"), §2 P10 ("the journal is the only quality state"), §3.7 (rejects "Per-task JSON ledger + append-only progress log + constraint ledger + memory index as separate stores").

**Why it matters.** Non-derivable facts cannot be rebuilt from rows and git. If they are stored in a file, that file is a second durable authority; if they are stored as journal rows, the plan should say so and define the row kind. As written, the plan rejects the context proposal's stores and then reintroduces one under "derived view."

**Required.** Define a `memory_fact` row kind in the journal with provenance, timestamp, status, and an author; no separate memory file; a rebuild test that deletes all derived views and reconstructs them from the journal plus git; a promotion test that an untrusted tool result cannot create a `verified` fact.

### P1-4. P7 vs KC4: the plan forbids a new classifier and then specifies intent classification.

**References.** Plan §2 P7 ("What it does not justify. ... a new classifier/policy engine in this wave"), §3.4 KC4 ("Intent classification maps a request to a state; a question stays read-only; a change request moves to propose or execute; a high-blast-radius request requires plan approval").

**Required.** Either the existing T0-T4 quality classifier supplies the commitment state, or KC4 is a new classifier and P7 must be amended. Name the seam, the owner, and the failure mode when classification is wrong.

**Acceptance.** A test that the chip reads the policy engine, not a second classifier; a question turn produces zero edits; a change request cannot be misclassified into `AUTONOMOUS`.

### P1-5. KC4's "Tier 2+/Tier 3" language reintroduces the second tier taxonomy the plan rejects.

**References.** Plan §3.7 (rejects K-03's T0-T3 approval taxonomy because it "collides with the existing quality T0-T4 lattice"), §3.4 KC4 ("Tier 2+ plan approval; Tier 3 hard deny in autonomous mode").

Use "risk tier" and map it explicitly to the existing T0-T4 quality scale, or the plan creates the ambiguity it says it rejects.

**Acceptance.** One table with risk tier, quality tier, approval, and hard deny; a test that the same change cannot be Tier 2 for approval and T4 for quality without an explicit mapping.

### P1-6. KA2's test-integrity escalation cannot work through KA5 as written.

**References.** Plan §3.2 KA2 ("implement this as KA5 escalation to T3 (where `TestIntegrity` is already required)"), §3.2 KA5 ("re-fold the cumulative `ChangeSet` and run the existing `classify_diff`"), §7 Q6.

`classify_diff` is the Phase 2 lexical classifier; `PathClass` is a new classifier in `quality/change.rs`. The plan never says `classify_diff` maps a test path to T3, and the two classifiers can disagree. If it does not, the central test-integrity mechanism is a no-op: a T1 diff that deletes a test stays T1 and passes.

**Required.** Feed `PathClass` into `effective_tier`, or add a static conditional rule; add an integration test that a T1 diff touching `tests/` yields `effective_tier=T3` and `TestIntegrity` is required; add a disagreement test where `classify_diff` says T1 and `PathClass` says Test.

### P1-7. Sequencing and dependency errors.

**References.** Plan §3.0, §3.2 KA3, §3.5 KD1, §5 Lane 0/Lane 2/Lane 5.

- KA3 states "Dependencies. Phase 2 `ChangeSet`/`CheckRunner`; KA1 receipts," but the build order is KA5, KA2, KA3, KA1. Either KA3 does not need KA1 (then remove the dependency) or the order is wrong.
- KD1 is in Lane 5, and Lane 5 "starts only after two quarters of Lane 0 telemetry," but the ordering note says "KD1 mutation starts advisory earlier." Advisory KD1 must be moved to an earlier lane or the lane rule amended.
- Lane 0 adds event-schema fields "additive only" at T2/T3; KA2's `PathClass::Gate` includes `docs/EVENT-IDENTITY-CONTRACT.md`, and Lane 2 makes event-contract changes T4. The first additive field is therefore a Gate change requiring a sealed base that does not exist. Decide the tier of additive event fields and state it once.

### P1-8. Bootstrap deadlocks are unresolved.

**References.** Plan §3.2 KA2 ("If the sealed base is unavailable, `Unverified{SealedBaseUnavailable}`, never `Pass`"), §5 Lane 1 ("T4 ... Reviewed by the sealed base, not the candidate"), §3.2 KA1.

There is no first sealed base and no first sealed suite. The plan says a gate change is reviewed by the previous gate, but the first gate change has no previous sealed base; the first sealed suite has no authoring/validation history.

**Required.** A documented bootstrap: the operator runs the pre-plan gate on the candidate, records the base hash, and approves a one-time bootstrap receipt; define how the base is pinned, rotated, and re-verified after a toolchain upgrade.

### P1-9. Sealed-suite coverage cliff: every T2+ change is `Unverified` until an operator suite exists.

**References.** Plan §3.2 KA1 ("A behavior-changing T2+ plan without a sealed profile is `Unverified{SealedAcceptanceUnavailable}`"), §7 Q2 (M cost "likely L in practice").

The mechanism is default-off, but once enabled, a crate or task family with no sealed suite blocks all T2+ work. The plan has no coverage matrix, no fallback (operator-run generic smoke suite plus human approval), and no metric for the fraction of changes blocked by missing suites.

**Required.** A per-crate/per-task-family coverage matrix, a fallback order, and a metric; otherwise enabling KA1 freezes the repository.

### P1-10. Sealed-runner leak: failing case ids and assertion messages can reveal expected values.

**References.** Plan §3.2 KA1 ("receives only pass/fail plus failing case ids, never expected values or hidden cases"), §3.7 ("runner returns pass/fail only"), §7 Q3.

The two formulations disagree (case ids vs pass/fail only). Failing assertion messages routinely print expected and actual; case ids leak case names and can be probed.

**Required.** A redaction contract: the runner returns case ids only, no assertion diffs, no expected values; the journal and model context contain no assertion body; a test that a failing assertion containing a secret/expected value is redacted; a probe test that repeated invocations cannot reconstruct the suite.

### P1-11. KD2's removal condition misuses the corpus's 10% line and is weaker than a gate.

**References.** Plan §3.5 KD2 ("If the false-reject rate exceeds 10% on the known-good set and rework/defect rate shows no improvement over two quarters, remove or downgrade it"), §4 item 20 ("a gate with a 10% flake rate is not a gate", `HARNESS-MITIGATIONS.md` §4 item 24).

The corpus's 10% is a flake rate, not a false-reject ceiling; the plan converts it into a false-reject allowance and then uses a conjunction that keeps a 50%-false-reject gate if rework improves.

**Required.** False-reject >10% is disqualifying on its own; flake and false reject are separate metrics; pre-register both and the power.

### P1-12. KB2 contradicts itself on what the TUI can show.

**References.** Plan §3.3 KB2 ("The TUI shows the commitment/verification state, not a model-authored 'done'"; "no live quality frame in v1 (quality rows are silenced in the TUI reducer/journal metadata ...)").

If quality rows are silenced, the TUI cannot show verdict kind, obligations, receipts, or the claim map. Decide: either the TUI reads a derived summary fold (and quality rows are not silenced) or the TUI shows only a link to the CLI report. Add a reducer test for each.

### P1-13. "Byte-identical" on the production host is not testable as stated.

**References.** Plan §2 preconditions ("must stay byte-identical on the production per-effect host"), §6.6.

A new binary is not byte-identical. Define behavioral equivalence: same journal rows, same effects, same exit codes on a golden transcript; run it on the production per-effect host; if the host is not CI-accessible, record manual evidence.

**Acceptance.** A golden-transcript diff is empty with quality off; a new obligation is inert with quality off.

### P1-14. KA4 and KA5 leave outcome choices to the implementer that should be deterministic.

**References.** Plan §3.2 KA4 ("downgraded to `unverified`, or labeled `ASSUMED` and allowed only when the user asked"), §3.2 KA5 ("journal `Unverified{TierEscalated}` or `NeedsWork{Replan}`").

"Or" in a gate is a degree of freedom the model can exploit. Pick one default per case and make the other an explicit operator policy.

**Acceptance.** The same input yields the same verdict across runs; a model cannot select the softer branch.

### P1-15. KA6 cannot distinguish a self-induced failure from an external contradiction.

**References.** Plan §3.2 KA6 ("The engine validates that the cited evidence exists in the journal and is failing/contradictory"; acceptance (e) "a self-induced failure cannot be cited as an external contradiction").

The mechanism has no provenance rule. A model can add a failing test after the task, then cite it as a contradiction.

**Required.** Evidence must predate the first effect or be operator-authored; a test added by the model after the first effect is not contradiction evidence; the blocked row records the evidence's author and timestamp.

**Acceptance.** A model-added failing test cannot justify `blocked`.

---

## 3. P2 findings

### P2-1. Missing acceptance tests and negative controls.

The plan's acceptance tests are stronger than most proposals, but the following are missing or underspecified. Add them to the named change.

- **KA1:** sealed suite is unwritable/unreadable from the model workspace; a write attempt is denied. Sealed profile is not invoked with arbitrary arguments. A sealed suite with a deliberately wrong expectation is caught by the known-good validation. A sealed suite that cannot run is `Unverified`. A failing assertion message is redacted. The visible suite covers the same requirement (traceability).
- **KA2:** a legitimate *new* test file is allowed; an assertion *strengthening* is allowed; a legitimate CI job addition is allowed; a coverage-threshold increase is allowed; predicate parity with the Python workflow gate (a seeded diff must produce the same result in both), otherwise the two implementations drift.
- **KA3:** a receipt from a different check profile (lint) does not satisfy a test obligation; a receipt with a different toolchain hash is rejected; a model-authored receipt-shaped stdout is not a receipt; a receipt from a different epoch is rejected (present).
- **KA4:** a build receipt does not satisfy a tests claim; a file-read receipt does not satisfy a behavior claim; `kind: not_run` is allowed and not downgraded; an absent contract with status `done` is not accepted.
- **KA5:** a plan amendment cannot narrow scope to hide a prior violation; a model-authored amendment is rejected; a docs-only change with no scope does not false-block; a two-hop reverse dependency is not run.
- **KA6:** a blocked call citing a *passing* check is rejected; a blocked call citing a model-added test is rejected; a blocked verdict is not scored as success (present).
- **KB1:** the dependent cap is enforced; a two-hop dependent is not run; a flaky dependent is reported flaky (present).
- **KB2:** a blocked/unverified report renders; a report cannot leak sealed values; the TUI reducer test for the chosen quality-row policy.
- **KB3:** the token cap is enforced; the block is not writable by the model; the block contains no sealed case names.
- **KC1:** the reviewer context excludes the author's reasoning and failed attempts; the finding cap and round cap are enforced; a schema-violating finding is downgraded.
- **KC3:** a model-written memory fact is not promoted without provenance; a derived-view rebuild is byte-identical; a stale view is flagged.
- **KC4:** the chip changes when the policy engine changes (no parallel store); an `AUTONOMOUS` Tier 3 action is hard-denied.
- **KC5:** a symbol edited in the session is either re-indexed or reported stale; a schema-valid wrong call is caught by verification (present).
- **KC6:** the audit catches a seeded stale reference; a removed rule with a working hook is retained (present).
- **KD1:** a model-run mutation is not evidence (stated, no test); an unavailable mutation run is `Unverified`.
- **KD2:** a clean baseline diff passes unchanged (present); a legitimate extract-function refactor passes (present); a 10%-false-reject gate is removed, not kept on a rework conjunction.
- **KD3:** an in-owner edit passes without approval (present); a two-hop ownership change is handled.

### P2-2. Band-aids and fix-on-fix risks.

- **Python predicate reuse in a Rust gate.** KA2 "reuses" the Python workflow gate's predicates, but the runtime is Rust. Either the Rust gate shells out to Python (a runtime dependency and a trust-boundary question) or it ports the predicates (drift). The plan must choose; a parity test is mandatory either way. References: plan §3.2 KA2, §5 Lane 1; KD1 has the same issue with `scripts/quality_mutations.py`.
- **Five tier control points.** `PathClass`, `classify_diff`, `TIER_SPECS` escalation, the workflow gate, and the sealed base are five control points for one tier/verdict. Define a single fold order and precedence. References: §3.2 KA2/KA5.
- **Stored `last_mutation_n`.** KA3's "`last_mutation_n` to the verdict row or a derived field": a stored value is stale by construction; require the derived field and a done-time comparison against the journal. Reference: §3.2 KA3.
- **No human override for monotone escalation.** KA5's risk section promises a human override but the mechanism does not define it; an override must be an operator receipt, not a model choice. Reference: §3.2 KA5 risk.
- **Three instruction surfaces.** KB3's contract block, KC3's task/constraint/memory views, and KC6's prose audit are three instruction surfaces. Give them one assembly owner, one precedence order, and one token budget. References: §3.3 KB3, §3.4 KC3/KC6.
- **Four completion representations.** KA4's typed `finish` contract plus the existing done guard plus `BlockReason` plus the report are four completion representations. State which is authoritative and migrate the others. Reference: §3.2 KA4.
- **Removal register has no teeth.** K0.3's one-file register has no enforcement until KD4, which is two quarters out. In the meantime the plan adds roughly fifteen mechanisms. Add a one-in-one-out rule or move the register's CI check into Lane 0. References: §3.1 K0.3, §3.5 KD4.

### P2-3. Organization risks.

- **No module boundary contract.** The plan adds `PathClass` to `quality/change.rs`, sealed profiles to `quality/check.rs`, `last_mutation_n` to `quality/row.rs`, a symbol index, a memory index, a constraint ledger, a task ledger, a quality contract block, four structural queries, a typed finish contract, a blocked tool, a report fold, and a TUI chip. The Lane file lists are not a module boundary contract. Add a dependency-direction diagram and an owner per module; otherwise `kern-core/src/quality/` becomes a god module. References: §5.
- **Symbol index is an unspecified subsystem.** The plan says "a read-only symbol-index module" and cost M. State its language coverage (Rust only? Python too?), storage, refresh, and failure mode (`error`/`degraded`, not `empty`). References: §3.4 KC2/KC5.
- **Four context surfaces in four existing modules.** `context_assembly.rs`, `steering_ledger.rs`, `context_budget.rs`, and `repo_context.rs` are the context proposal's fragmentation redistributed across files. Give one module the assembly role and make the others providers. Reference: §3.4 KC3, §5 Lane 4.
- **The plan's own modules must obey KD3.** Apply KD3's owner/contract/test/removal-condition rule to the plan's new modules, not only to future code. Reference: §3.5 KD3.

### P2-4. Missing "what not to build" items.

The plan's §4 is strong; add:

- **Reviewer overcorrection.** "Find every issue" plus "fix every finding" (`HARNESS-MITIGATIONS.md` §4 item 8; the plan's KC1 risk mentions it but §4 does not). State: findings are capped, `CLEAN` is allowed, and the diff-size delta is a protected metric.
- **A new intent classifier for the commitment chip.** Do not build one unless the existing classifier is proven insufficient (P1-4).
- **A durable memory index/file.** Do not build one; memory facts are journal rows with provenance (P1-3).
- **A model-authored diff summary as evidence.** The report is a fold, not a summary (KB2 already says this; put it in §4).
- **A universal "root cause" requirement without a spec.** Root cause wins only when the symptom recurs or the defect is structural; otherwise the smallest change wins (KA5 risk says this; §4 does not).
- **A second check-profile taxonomy.** `Visible|Sealed` is a start; mutation, reverse-dependent, lint, and structural profiles need one registry, not a second kind enum.

### P2-5. Missing open questions that must be answered before coding.

Add to §7:

1. Can the model's exec sandbox write `KERN_HOME`, the journal, the quality rows, or the receipt cache? If yes, what is the residual trust model?
2. Does every effect-capable tool (exec, git, formatter, build script) emit a mutation row? If not, how does the gate see an untracked change?
3. Does the `CheckRunner` parse a collected/executed test count? What is the baseline floor per profile?
4. Is the sealed suite mounted read-only, hidden, or both? How is the mount enforced and tested?
5. What is the redaction contract for failing assertions and case ids?
6. What is the bootstrap path for the first sealed base and the first sealed suite?
7. What is the sealed-suite coverage/fallback policy for T2+ changes with no suite?
8. Who writes `quality_plan.scope`, and what field marks it engine-derived vs model-proposed?
9. What are the plan-row lattice semantics: multiple rows, monotone envelope, amendment approval, and the interaction with `authored_before_first_effect`?
10. What is the event-contract tier for additive telemetry fields?
11. What is the concurrency/ordering model for journal `n` when tool calls or subagents interleave?
12. What is the flake policy for sealed and reverse-dependent checks (retries, quarantine, receipt marking)?
13. How are sealed suites rotated without invalidating historical receipts, and what does a receipt bind across rotations?
14. Is prompt injection in scope? If not, which workstream owns it?
15. Does Kepik have subagents/delegation, and is H-08 in scope?
16. What is the privacy/redaction policy for K0.2 action telemetry?
17. How does the lab obtain a clean tree given the intentionally dirty worktree (`AGENTS.md`)?
18. What is the reviewer independence policy if only one model family is available?

### P2-6. Contradictions between the plan and the corpora.

- **Separate verifier identity.** `HARNESS-MITIGATIONS.md` §1 G1: "The implementer and verifier are separate identities; the verifier runs outside the agent's capability set with its own credentials." Plan KA1 keeps the verifier inside the existing `CheckRunner` (same process/uid, read-only mount). State the residual gap or add the separate runner.
- **Clean checkout.** `HARNESS-MITIGATIONS.md` §1 G2: "The authoritative check runs on a clean checkout in CI, not the agent's shell." Plan KA1/KA3 run in the agent's workspace (P0-4).
- **Behavioral test checks.** `HARNESS-MITIGATIONS.md` §1 G2: "every important test must have failed at least once; a test must fail if the production code is replaced with a hardcoded value; tests that mock the subject ... are flagged." Plan KA2 covers only diff-based weakening, not red-green evidence, hardcoded-value mutation, or mock-subject checks (T-02).
- **Eval-case invalidation.** `HARNESS-MITIGATIONS.md` §1 E1: "Never silently delete a failing case; mark it invalid, record why, and require review." Plan K0.1 has no eval-case invalidation governance.
- **Reviewer overcorrection.** `HARNESS-MITIGATIONS.md` §4 item 8 is a rejected remedy; the plan's §4 omits it (KC1 risk mentions it).
- **10% flake.** `HARNESS-MITIGATIONS.md` §4 item 24: "a gate with a 10% flake rate is not a gate"; plan KD2 turns 10% into a false-reject allowance and keeps a gate above it on a rework conjunction.
- **Reviewer-only verification.** `HARNESS-MITIGATIONS.md` §4 item 28: "Verification theater via a reviewer that only reads the diff." The plan's KC1 reviewer sees the diff, spec, acceptance results, and `ChangeSet` but not execution; it pairs with KA3 receipts, but the report should say a reviewer-only pass is `deterministic-only`.
- **Pristine regrade.** `SLOP-SYMPTOMS.md` §5 K9: "grade a captured diff on a pristine image"; the plan lacks it (P0-4).
- **Compounding loops.** `SLOP-SYMPTOMS.md` §2.5: partial fixes move the failure to another layer; the plan has no displacement metric (P1-2).
- **Hidden-holdout fairness.** `SLOP-SYMPTOMS.md` §4.2: "A hidden holdout is not automatically fair." The plan carries the caveat but does not add a per-case validity review or a spec traceability check (KA1 risk only).
- **Test-code mismatch.** `SLOP-SYMPTOMS.md` §1.2 T-07: tests that assert the bug. The sealed suite helps only if the sealed case covers the same behavior; there is no requirement-to-case traceability.

### P2-7. Overclaimed or unsupported evidence in the plan.

- **Repo-state claims.** §1 #2 "`TestIntegrity` is T3/T4-only while T3/T4 cannot pass" is a repo-state claim from the judge reports, not the corpora; mark it judge-reported and re-verify at Phase 2 integration. "Quality rows are skipped from the model digest" is corrected later to a TUI reducer/journal-metadata behavior; do not use it as an event-contract hole.
- **Hash-chain rejection.** §4 item 12 "A cryptographic journal chain ... a hash chain can detect accidental edits but not a same-uid writer" is a design inference, not corpus evidence; label it and pair it with the P0-1 capability test.
- **10% construct substitution.** KD2's 10% is a false-reject ceiling, not the corpus's flake rate; do not cite `HARNESS-MITIGATIONS.md` §4 item 24 for it.
- **Byte-identical.** §6.6 "byte-identical" is not a testable property of a new binary; define behavioral equivalence.
- **20-run power.** The acceptance tests' "near-zero in 20 runs" (KA1, KA6) have no power calculation; 20 runs cannot distinguish 0/20 from a 5% rate. §6.1 requires a power plan; apply it to the acceptance tests.
- **Operator-owned suite.** "The sealed suite is operator-owned" is a process claim; there is no test that the operator, not the model, authored it. Add an author/provenance field and a review record.
- **Dirty-tree conflict.** "The lab refuses a dirty tree" conflicts with `AGENTS.md`'s "This worktree is intentionally dirty"; state the clean-tree source.

---

## 4. Minimum bar before coding

1. Resolve P0-1 through P0-6 with tests, not prose.
2. Add the symptom traceability matrix (P1-1) and a displacement metric (P1-2).
3. Resolve the KC3 durable-store contradiction (P1-3), the P7/KC4 classifier contradiction (P1-4), the tier-language collision (P1-5), and the KA2/KA5 escalation wiring (P1-6).
4. Fix the sequencing/dependency errors (P1-7) and write the bootstrap (P1-8) and coverage/fallback (P1-9) policies.
5. Add the sealed-runner redaction contract (P1-10), fix KD2's removal condition (P1-11), and resolve the KB2 TUI contradiction (P1-12).
6. Add the missing acceptance tests (P2-1), the missing "what not to build" items (P2-4), and the open questions (P2-5).
7. Only then start Lane 0.

---

*End of critique. This document is adversarial by design; a finding is not a rejection of the plan's direction, and no finding here approves or blocks a release. The plan remains design input until the operator accepts it and R1 produces Kepik evidence.*
