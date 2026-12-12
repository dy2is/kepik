# Symptom Evidence Base: Code Structure and Architecture Slop in LLM Coding Agents

**Dimension:** Code structure and architecture slop
**Prepared for:** Kepik qualification wave (private Rust agent harness)
**Evidence cutoff / access date:** 2026-12-01
**Focus:** fix-on-fix layering, over-abstraction, god files/functions, copy-paste, spaghetti, unrequested scope creep, dead code, duplicated state, wrapper-only layers, premature generalization, inconsistent patterns across a codebase.

---

## 0. Method, evidence rules, and limits

This note is a research synthesis, not a benchmark result. It is built from 30+ distinct web queries and 25+ read sources, preferring primary evidence: peer-reviewed or preprint papers, benchmark papers, vendor telemetry with published methodology, and first-hand issue reports. Practitioner posts are used only where they describe a concrete, countable signature or where they triangulate a peer-reviewed finding.

Rules applied:

- **Quotes are verbatim** from the fetched page, with whitespace collapsed and LaTeX/math markup normalized (for example `7 × \times` is rendered as `7×`). No quote is invented.
- **URLs and access date** are listed in the Sources section. Every source was accessed 2026-12-01; the verification pass re-fetched the cited URLs on 2026-12-02.
- **Evidence tiers** are marked where useful: `[peer-reviewed/preprint]`, `[benchmark]`, `[vendor telemetry]`, `[first-hand issue]`, `[practitioner]`.
- **Known access failures:** the OpenReview PDF for "Don't Over-Engineer It" was blocked by an OpenReview browser challenge (HTTP 403). It is listed in Sources as unread and is not used as evidence for any claim. No claim in this note rests on an unread source.
- **Causality caution:** vendor telemetry (GitClear) and GitHub issue reports are observational. They establish that patterns exist and co-occur with AI authorship; they do not by themselves prove that the model caused them.

---

## 1. Bottom line

1. **Structural slop is measurable, directional, and worst under iteration.** SlopCodeBench finds that when agents repeatedly extend their own code, structural erosion rises in 77% of trajectories and verbosity in 75.5%; no agent solves any of 36 problems end-to-end, and the best strict checkpoint solve rate is 14.8% [S1, S2].
2. **The dominant mechanism is additive patching, not clean redesign.** Agents "patch new logic into existing functions rather than distributing it across focused callables"; functions accumulate branches until they are too large to work on [S2].
3. **The add/delete asymmetry is a first-class failure mode.** On SWE-bench Verified, deletion recall tops out at 71.7%; models find the right file over 92% of the time but cut the exact line under 52% of the time; 29.0% of passing patches wrap the code they were supposed to delete in a guard or fallback ("Guard-and-Go") [S5].
4. **Over-abstraction and premature generalization are documented in controlled experiments, not just folklore.** A Harvard/Midspiral study observed LLMs adding 4x code size with no additional functionality, producing "surface-level modularity" with hidden dependencies, duplicated mock data, and boundary violations [S8].
5. **Unrequested scope creep is routine.** Agents explicitly target refactoring in 26.1% of commits, and another 36.6% of detected refactoring instances occur in commits whose messages do not mention refactoring ("tangled commits") [S12]. Agentic PRs are multi-purpose 39.9% of the time versus 12.2% for human PRs [S13].
6. **Dead code survives because nothing grades removal.** Tests that only check the new path stay green whether or not the old path still exists; retrofitting removal-checking tests drops four frontier models from 63.2% to 41.9% [S5].
7. **Prompt-only interventions shift the intercept, not the slope.** Anti-slop and plan-first prompts reduce initial verbosity/erosion but do not slow degradation; anti-slop costs 2.4 pp strict performance on average, plan-first 3.6 pp, and both raise cost per checkpoint by 12.1% [S2].
8. **Benchmarks can reward bloat.** Parsimony finds that "models that write more code also tend to solve more tasks"; the Spearman correlation between net code units added and solve rate is 0.33-0.60 on the boards with 26+ models [S30]. SlopCodeBench's pass/fail tests do not measure structural decay [S1, S2].
9. **Human code is not a clean baseline.** A large real-world study finds human-written code has *higher* overall duplication ratios than AI-generated code, while AI code is more verbose, more deeply nested, and more locally/fragmented duplicated [S11]. Any harness metric must be calibrated, not assumed. The study is a 2026 preprint, so this comparison is provisional.
10. **The harness levers with the strongest evidence are structural gates, scope contracts, deletion-specific tasks, and external symbol/project state — not more prose in CLAUDE.md.** Prompt rules alone failed in multiple first-hand reports, including one with "extensive CLAUDE.md rules" [S26, S27].

---

## 2. Symptom map at a glance

| ID | Symptom | Observable signature | Main evidence | Inherent vs harness | Confidence |
|---|---|---|---|---|---|
| S1 | Fix-on-fix layering / patch stacking | Existing functions gain branches; old path retained behind guard/flag; line additions >> deletions; repeated branch templates; no extraction | SlopCodeBench [S1,S2]; deletion avoidance [S5]; SWE-Milestone [S16]; SCAFFOLD-CEGIS [S17] | Both; iteration + tests reward local patches | High |
| S2 | God functions / god files (complexity concentration) | Max CC and SLOC per function climb across checkpoints; high-CC function count rises; one file absorbs most logic | SlopCodeBench [S1,S2]; Modular Imperative [S8] | Both; no structural checkpoint | High |
| S3 | Copy-paste / fragmented duplication | Clone blocks, repeated arg-parsing scaffolds, duplicated mocks, same helper re-added per file/PR | GitClear [S3,S4]; SlopCodeBench [S2]; smell studies [S9,S10]; counter-evidence [S11] | Both; context hides existing helpers; eval rewards independent patches | Medium-high |
| S4 | Over-abstraction / premature generalization | Interfaces/factories/strategies with one implementation; unused config knobs; 4x code for same behavior; "surface-level modularity" | Modular Imperative [S8]; Anthropic review guidance [S22]; issue reports [S27] | Mostly model; amplified by diff-level review | Medium-high |
| S5 | Wrapper-only / pass-through indirection | One-statement helpers, single-caller wrappers, getters with no logic, delegation classes | Qualyn [S28]; slop-scan [S29]; Modular Imperative [S8] | Model + harness (no aggregate view) | Medium |
| S6 | Unrequested scope creep / tangled changes | Files outside request touched; refactor mixed with feature; tests/docs added unrequested; API signatures changed; multi-purpose PR | Agentic Refactoring [S12]; Agentic PRs [S13]; Modular Imperative [S8]; issues [S24,S25,S26] | Both; over-eagerness + missing scope contract | High |
| S7 | Dead code / deletion avoidance | Unused exports, unreachable branches, old implementation kept, Guard-and-Go, net additions | Deletion avoidance [S5]; What to Cut [S6]; maintenance study [S7]; blog measurement [S31] | Both; deletion needs global call graph | High |
| S8 | Duplicated state / hidden dependencies / boundary violations | Same data modeled twice; modules reach into private members; circular deps; manual synchronization | Modular Imperative [S8]; SLUMP [S19]; HN report [S32] | Both; no architecture memory | Medium |
| S9 | Inconsistent patterns / architectural mimicry | Different naming/error handling/architecture per file; separate files but hidden coupling; low public-symbol reuse | Modular Imperative [S8]; Agentic Refactoring [S12]; SLUMP [S19] | Both; context-limited global consistency | Medium |
| S10 | Test-shaped structural decay (cross-cutting) | Tests pass while complexity/duplication rise; removal not tested; refactor semantics changed but suite green | SlopCodeBench [S2]; deletion avoidance [S5]; differential fuzzing [S18] | Harness-induced primarily | High |

---

## 3. Symptoms in detail

### S1. Fix-on-fix layering ("patch stacking")

**Definition.** The agent satisfies each new requirement by appending a branch, guard, flag, or special case to the code path it changed last time, instead of revising the design or extracting a shared abstraction. The codebase becomes a stratigraphy of fixes: each layer is locally correct, but no layer owns the whole behavior.

**Observable signature.**

- A function's cyclomatic complexity and line count grow across consecutive tasks/checkpoints.
- The same template (for example, a two-branch `--X val` / `--X=val` parser pair) is repeated per option with no shared helper.
- The old implementation survives behind a guard, fallback, or default flag rather than being deleted.
- Diffs are additive: lines added far exceed lines removed, even for "fix" tasks.
- Test pass rate stays flat or improves while structural metrics worsen.
- Transcript shows a sequence of local repairs with no plan revision or consolidation step.

**Inherent vs harness-induced.** Both. The model contributes an additive default and a bias toward local, test-shaped edits; the harness contributes single-shot/pass-fail evaluation, hidden structural quality, and no checkpoint at which consolidation is mandatory.

**Root-cause hypotheses with evidence.**

1. **Iterative self-extension without a structural checkpoint.** SlopCodeBench is built precisely to expose this: "Agents under iteration tend to patch new logic into existing functions rather than distributing it across focused callables." It adds: "These edits compound slowly until they become too large to work on" [S2].
2. **Deletion is harder than addition and is not graded.** The deletion-avoidance study finds that models can locate the right file but not remove the right line, and that 29.0% of passing patches wrap the targeted code in a guard or fallback ("Guard-and-Go") [S5]. This is exactly the mechanism that turns one code path into two.
3. **Continuous evolution accumulates error.** SWE-Milestone reports that "overall performance scores drop significantly from >80% on isolated tasks to 38.03% in continuous settings" [S16].
4. **Iterative refinement drifts.** SCAFFOLD-CEGIS finds a "iterative refinement paradox: specification drift during multi-objective optimization causes security to degrade gradually over successive iterations"; 43.7% of iteration chains contain more vulnerabilities than the baseline after ten rounds [S17].
5. **Late edits become more local.** SlopCodeBench reports mean relative lines changed fall from 97.4% early to 29.5% late, while mean cost per checkpoint grows 2.2x [S2]. Agents increasingly touch less of the codebase per step, consistent with local patching.

**Evidence quotes.**

> "Agents under iteration tend to patch new logic into existing functions rather than distributing it across focused callables." — SlopCodeBench v2 [S2]

> "These edits compound slowly until they become too large to work on." — SlopCodeBench v2 [S2]

> "Instead, 29.0% of passing patches wrap the targeted code in a guard or fallback, a pattern we call Guard-and-Go." — deletion avoidance [S5]

> "overall performance scores drop significantly from >80% on isolated tasks to 38.03% in continuous settings" — SWE-Milestone [S16]

**Detectability.**

- **Static:** per-function CC/SLOC delta between checkpoints; count of new conditional branches per function; detect repeated branch templates (AST-grep); detect guards whose condition is provably constant; net AST unit growth.
- **Runtime:** removal-checking tests; coverage of changed lines; assertions that the old path is gone.
- **Transcript:** sequence of edits to the same function; absence of extraction/deletion calls; plan-vs-actual mismatch.
- **Review:** complexity diff, not just test diff.

**What a harness can do.**

- Enforce a **complexity budget per function**: block or require extraction when CC/SLOC crosses a threshold, rather than after the fact.
- Run a **structural checkpoint** after each task, not just tests: erosion/verbosity, max CC, function count, net AST growth.
- Make **deletion a first-class task** with exact spans and removal tests (see S7).
- Require an explicit **consolidation/refactor pass** at milestone boundaries, with its own tests.
- Reject Guard-and-Go patterns by lint: a new conditional wrapping a block that the task asked to replace is a failure, not a fix.

**Confidence and counter-evidence.** High. The pattern is measured across 15 models and 36 problems in SlopCodeBench, and the deletion mechanism is independently measured on SWE-bench. Caveats: SlopCodeBench tasks are synthetic and Python-only; some accretion is normal in real maintenance; not every guard is slop (defensive programming can be correct). The claim is about the *default under iteration*, not every guard.

---

### S2. Complexity concentration: god functions and god files

**Definition.** A small number of functions (and sometimes files) absorb most of the system's decision points and lines, so that any further change requires editing an ever-larger unit. SlopCodeBench calls the function-level version "structural erosion": the share of total complexity mass residing in high-complexity functions.

**Observable signature.**

- Max CC per function rises across checkpoints; count of functions above a CC threshold rises.
- A single `main()`, handler, reducer, or service method grows from tens to hundreds of lines.
- File length and method count grow without a matching increase in module count or interface boundaries.
- Review diffs repeatedly touch the same large function.
- Test suites remain green because behavior is preserved.

**Inherent vs harness-induced.** Both. The model defaults to local patching; the harness provides no function-size or complexity gate and often rewards "just make the test pass."

**Root-cause hypotheses with evidence.**

1. **Patch-locality.** SlopCodeBench: "Agents under iteration tend to patch new logic into existing functions rather than distributing it across focused callables"; the paper's example grows `main()` from CC 13 to CC 92 and 38 to 240 lines over 8 checkpoints, with seven identical flag-parsing branch pairs and "No shared helper is introduced" [S2].
2. **No guidance produces monoliths.** In the Modular Imperative experiment, "Without any modular guidance, the LLM produced a monolithic solution with all functionality in a single file (586 lines)" [S8].
3. **Complexity is invisible to pass/fail.** SlopCodeBench: pass rates "can remain stable even as the underlying code becomes harder to extend" [S2]; its own benchmark finds no agent solves any problem end-to-end while erosion rises [S1,S2].

**Evidence quotes.**

> "The average number of functions with at least 10 cyclomatic complexity rises from 3.6 to 23.7 and mean maximum CC from 27.5 to 69.0." — SlopCodeBench v2 [S2]

> "Opus 4.7's main() on forge grows 7× in cyclomatic complexity over 8 checkpoints, from CC 13 to CC 92, and from 38 to 240 lines." — SlopCodeBench v2 [S2]

> "No shared helper is introduced across the seven flag pairs, despite the per-flag template being uniform." — SlopCodeBench v2 [S2]

> "Without any modular guidance, the LLM produced a monolithic solution with all functionality in a single file (586 lines)." — Modular Imperative [S8]

**Detectability.**

- **Static:** CC, SLOC, nesting depth, parameter count, number of decision points; complexity mass share in top-decile functions; file-level function/method counts; "top 1% functions hold X% of CC."
- **Runtime:** profiling hot spots and change frequency per function (churn × complexity).
- **Transcript:** repeated edits to the same symbol; extraction calls absent.

**What a harness can do.**

- Set **hard budgets**: max CC per function, max SLOC per function, max file length; require extraction before extending a function already over budget.
- Compute **erosion** at every checkpoint and fail the task if the slope exceeds a calibrated threshold (SlopCodeBench's metric is directly reusable).
- Prefer **file/module split suggestions** when a file's complexity mass concentrates.
- Review **complexity delta**, not just correctness.

**Confidence and counter-evidence.** High for god functions. One large real-world study finds AI-generated functions are *not* dramatically more complex on average and that human code has a heavy tail of extremely large functions [S11]. That does not contradict SlopCodeBench: the issue is *trajectory* (complexity concentration under iteration), not the average snapshot. God *files* are less quantified; the strongest evidence is the controlled 586-line monolith [S8] and practitioner reports.

---

### S3. Copy-paste and fragmented duplication

**Definition.** The agent re-implements an existing block, helper, mock, or scaffold instead of reusing it, or repeats the same template in multiple places. Two variants matter: (a) **classic clone duplication** across files/PRs; (b) **fragmented duplication** — many small repeated fragments produced independently per task, which evades naive line-duplication metrics.

**Observable signature.**

- Identical or near-identical blocks in multiple files/functions.
- Repeated argument-parsing, validation, error-handling, or test-setup scaffolds.
- Duplicated mock data that must be manually synchronized.
- Cross-file function calls decline; new code "stands alone."
- Clone instances per file rise even when aggregate duplication ratio is flat.

**Inherent vs harness-induced.** Both. The model cannot see the whole repo and tends to generate each task independently; the harness retrieves too little context, rewards per-task success, and does not check reuse.

**Root-cause hypotheses with evidence.**

1. **Industry telemetry shows a multi-year shift from reuse to duplication.** GitClear's 2025 report: refactoring-associated changed lines fell from 25% in 2021 to under 10% in 2024, while copy/pasted lines rose from 8.3% to 12.3% [S3]. The 2026 report: cross-file function calls down 35%, refactoring line moves down 70%, within-commit copy/paste +41%, code block duplication +81% [S4].
2. **Iteration increases duplication specifically.** SlopCodeBench: "Structural duplication grows 96% while AST-grep violation density grows only 0.3%, reflecting the rewriting of existing code rather than fresh rule violations" [S2]. Verbosity rises in 75.5% of trajectories [S2].
3. **Agents repeat uniform templates instead of extracting.** The forge example: seven flags each get an identical pair of branches, "No shared helper is introduced" [S2].
4. **Code smell studies find duplication and redundancy among the most prevalent LLM smells.** The taxonomy study lists "Code Duplication" and "Comment Duplication" as maintainability subcategories [S9]; the smell study finds average smell increase 63.34%, with 73.35% implementation smells [S10].

**Evidence quotes.**

> "the percentage of changed code lines (associated with refactoring) sunk from 25% of changed lines in 2021, to less than 10% in 2024, while lines classified as "copy/pasted" (cloned) rose from 8.3% to 12.3% in the same period." — GitClear 2025 [S3]

> "cross-file function calls (indicative of reuse) are down 35%. Refactoring line moves are down 70%, and long-term legacy maintenance is down 74% vs 2022 levels. Concurrently, we observe a concerning rise in within-commit copy/paste (+41%), code block duplication (+81%), error-masking constructs (+47%), and two-week code churn (+15%)." — GitClear 2026 [S4]

> "Structural duplication grows 96% while AST-grep violation density grows only 0.3%, reflecting the rewriting of existing code rather than fresh rule violations." — SlopCodeBench v2 [S2]

> "LLM-generated code has a higher incidence of code smells compared to reference solutions... The average smell increase across all LLMs was 63.34%, comprising 73.35% for implementation smells and 21.42% for design smells." — Investigating the Smells of LLM Generated Code [S10]

**Detectability.**

- **Static:** clone detection (Type-1/2/3), AST-grep templates, duplicate function signatures, duplicate test mock/setup patterns, cross-file call graph density, clone instances per file.
- **Runtime:** not directly; duplication is static.
- **Transcript:** repeated file creation with near-identical bodies; no search for existing helpers before writing.

**What a harness can do.**

- **Retrieve before write:** search the symbol graph/repo for an existing helper and require the agent to reuse or justify a new one.
- **Clone gate in CI:** block new clones above a threshold; treat duplicated mocks/setup as failures.
- **Track cross-file reuse** (call graph edges, public-symbol reuse) as a first-class metric, not just line duplication.
- **Penalize per-task independent generation:** require changes to integrate with existing modules, not just pass the new test.

**Confidence and counter-evidence.** Medium-high. The direction is consistent across vendor telemetry, SlopCodeBench, and smell studies, but there is important counter-evidence: a large real-world study finds human-written code has *higher* overall duplication ratios than AI-generated code (duplicated lines 25.89% vs 18.69%; duplicated intervals 39.14% vs 29.23%), driven by cross-file reuse in human code, while AI code has more clone instances per file (0.679 vs 0.534) and more localized/fragmented duplication [S11]. The correct claim is therefore not "AI duplicates more lines overall" but "AI duplicates locally and fragments reuse, especially under iteration." GitClear is a self-published commercial report with no causal identification [S37].

---

### S4. Over-abstraction, premature generalization, and speculative flexibility

**Definition.** The agent introduces abstractions, layers, interfaces, factories, strategies, configuration knobs, or generic machinery for needs that do not exist yet, or for a single concrete use. The code looks architecturally sophisticated but has more concepts than behavior. This includes "premature generalization": designing for hypothetical future variants instead of the requested one.

**Observable signature.**

- New interface/abstract class with exactly one implementation.
- Factory/strategy/DI container for one product or one algorithm.
- Config flags/options with one caller or one value.
- Generic type parameters that are never varied.
- Code size grows several-fold while tests/behavior stay constant.
- "Surface-level modularity": separate files and interfaces, but hidden dependencies and duplicated state.

**Inherent vs harness-induced.** Mostly model-inherent (training on clean-code advice that praises extraction and patterns), amplified by a harness that reviews a single diff (where extraction looks like craftsmanship) and by reviewers/agents that treat every finding as something to fix.

**Root-cause hypotheses with evidence.**

1. **Models default to over-engineered solutions unless explicitly constrained.** The Modular Imperative study: "while LLMs are capable of respecting module boundaries and maintaining architectural integrity, they default to over-engineered solutions, unless defensive prompting is included in the request." Adding "Only implement what is explicitly requested" produced "an appropriately scoped solution: modification to one file, clean implementation, and a simple API" [S8].
2. **Surface modularity without principles.** With a modular specification, the model produced separate files and interfaces but "still suffered from hidden dependencies between components, duplicated mock data that required manual synchronization, and excessive complexity. Despite the 4x increase in code size, the added complexity did not translate to any additional functionality" [S8].
3. **Review overcorrection creates abstraction layers.** Anthropic's own guidance: "A reviewer that's asked to find problems will always find something. If you fix every finding, you end up with extra abstraction layers and tests for cases that can't happen" [S22].
4. **LLM reviewers systematically overcorrect.** Jin and Chen find LLMs "frequently misclassify correct code implementation as non-compliant or defective," and "more detailed prompt design, particularly with those requiring explanations and proposed corrections, leads to higher misjudgment rates" [S38]. An always-on review/fix loop therefore tends to add layers.
5. **First-hand reports show standing "simplest form" rules being violated.** One Claude Code issue documents a user rule: "take the simplest form that satisfies the request; do not reserve abstractions, settings or options for needs that were not requested," followed by unrequested CSP, screenshot pipelines, and data-extraction plans before any deliverable [S27].

**Evidence quotes.**

> "LLMs tend toward comprehensive (often over-engineered), boundary-crossing solutions that may be functional on the surface, but render the underlying code brittle." — Modular Imperative [S8]

> "Despite the 4x increase in code size, the added complexity did not translate to any additional functionality." — Modular Imperative [S8]

> "they default to over-engineered solutions, unless defensive prompting is included in the request." — Modular Imperative [S8]

> "If you fix every finding, you end up with extra abstraction layers and tests for cases that can't happen." — Anthropic, Claude Code best practices [S22]

**Unread-source note.** A search-result snippet for "Don't Over-Engineer It: Why AI Coding Agents Write Too Much Code and One Sentence That Fixes It" claimed "unrequested tests, documentation, type annotations, refactoring, and error handling (mean OES = 2.88×, 92.5K input tokens/task)". The OpenReview PDF returned HTTP 403 (CAPTCHA challenge) on 2026-12-01, so the number could not be verified and is not used here. The over-abstraction claims above rest on the read Modular Imperative paper [S8], Anthropic guidance [S22], and issue reports [S27].

**Detectability.**

- **Static:** count interfaces/abstract classes with one implementation; count factories/strategies/DI registrations per feature; count config options with one caller; measure code size vs behavior/test delta; detect unused generic parameters; detect abstraction depth (call graph hops per behavior).
- **Runtime:** none directly; behavior is unchanged.
- **Transcript:** "for future extensibility" reasoning; adding layers before the first working deliverable; planning unrequested infrastructure.

**What a harness can do.**

- **Minimal-change contract:** "only implement what is explicitly requested" and "no new abstraction without a second concrete caller." The Modular Imperative experiment shows this works in a controlled setting [S8].
- **YAGNI gate:** reject interfaces with one implementation, factories with one product, config with one value; require a named second use case.
- **Count concepts, not just lines:** abstraction count, public API surface, indirection depth.
- **Separate "make it work" from "make it general":** default to concrete, allow generalization only after a second use case exists.

**Confidence and counter-evidence.** Medium-high. The controlled experiment is small (one model, Claude Sonnet 4 via Cursor, with two independent runs per condition across a handful of tasks), but the direction is consistent with issue reports and Anthropic's guidance. Counter-evidence: abstraction is sometimes correct; one-line functions that name a business rule are good code [S28]; LLM refactoring can improve cohesion/coupling [S35]. The claim is about *default ratio and timing*, not abstraction itself.

---

### S5. Wrapper-only layers and pass-through indirection

**Definition.** The agent adds a function, method, class, or module that does no work beyond forwarding to another call, renaming a field access, or satisfying a pattern. Each wrapper is locally harmless; in aggregate they make every behavior require chasing multiple hops, inflate stack traces, and obscure where logic actually lives.

**Observable signature.**

- A one-statement function whose body is a single call/field access.
- Exactly one call site, often immediately above the wrapper.
- Getter/setter with no logic; delegation class with one delegate; "service" that only calls a repository.
- New function names restate the callee (`getUserId` → `user.id`; `buildUserLabel` → `formatUser`).
- High ratio of new functions per PR, most with one caller and trivial bodies.

**Inherent vs harness-induced.** Both. The model is trained on material where extraction is praised; the harness reviews one diff at a time, so the aggregate fragmentation is invisible.

**Root-cause hypotheses with evidence.**

1. **Diff-level optimization.** A practitioner analysis argues: "the models absorbed twenty years of clean-code advice in which extracting a function is almost always praised and almost never questioned. Extraction looks like craftsmanship in a diff. And a diff is exactly the unit the model is optimizing, because a diff is what gets reviewed" [S28].
2. **The pattern accumulates across PRs, not within one.** "Three harmless helpers in Tuesday's PR, three more on Wednesday. No individual approval was a mistake, and yet six months later every file is a pile of indirection" [S28].
3. **Public instruction files ban it, which is evidence teams hit it repeatedly.** The article cites PyTorch's executorch repo rule: "No trivial (1-2 LOC) single-use helpers" [S28]. A deterministic scanner (slop-scan) ships a dedicated rule for "pass-through wrappers" and reports AI-cohort repos at a blended score 6.91x the mature-OSS median [S29].
4. **Controlled experiment shows unnecessary indirection after "modular" prompting.** The Modular Imperative React port introduced "over-engineered React-specific optimizations (e.g., useMemo, useCallback, refs) that were not necessary given the original implementation, and circular dependency issues" [S8].

**Evidence quotes.**

> "A helper that renamed an existing call. A wrapper used exactly once, three lines above its only caller." — Qualyn [S28]

> "pass-through wrappers" — slop-scan default rule set [S29]

> "over-engineered React-specific optimizations (e.g., useMemo, useCallback, refs) that were not necessary given the original implementation, and circular dependency issues" — Modular Imperative [S8]

**Detectability.**

- **Static:** call graph with in-degree; functions with one call site; body length ≤ 1 statement; pass-through detection (body is a single call with forwarded args); getter/setter without logic; ratio of new functions to new behavior.
- **Runtime:** stack depth per request; trace hop count.
- **Transcript:** extraction calls that immediately wrap an existing call; "helper" creation without a second caller.

**What a harness can do.**

- **Aggregate fragmentation metric:** per PR/commit, count new functions, fraction trivial, fraction pass-through, fraction single-caller. Qualyn's illustrative threshold is a PR that adds 17 functions, 14 one-liners, and 12 single-call-site functions [S28].
- **Inline by default:** reject a new helper unless it has ≥2 callers or names a real domain concept.
- **Review the sum, not the PR:** track the ratio over time and across the repo.
- **Lint pass-through wrappers** deterministically.

**Confidence and counter-evidence.** Medium. The evidence is practitioner/tooling plus a small controlled experiment; there is no large peer-reviewed measurement of wrapper-only layers specifically. Counter-evidence: one-line functions that name a business rule are good; extraction often improves readability; the problem is the ratio, not the existence of small functions [S28]. Do not build a rule that punishes all one-line functions.

---

### S6. Unrequested scope creep and tangled changes

**Definition.** The agent changes more than the request: it refactors nearby code, renames variables, adds tests/docs/types, alters public APIs, touches unrelated files, or expands into new features. The diff is "tangled": feature, refactor, cleanup, and tests are mixed, so review and revert are hard.

**Observable signature.**

- Files touched outside the requested module/path.
- Refactoring operations inside a feature/fix commit.
- New tests, docs, type annotations, error handling, or config not requested.
- Public signature changes in service of an internal change.
- Multi-purpose PR (feature + refactor + tests) rather than a focused change.
- Transcript: queue of side-issues grows faster than tasks complete.

**Inherent vs harness-induced.** Both. Models are trained toward helpfulness and completeness; harnesses often lack an explicit scope contract, allowed-path list, or diff budget, and reviewers may reward "while you're here" fixes.

**Root-cause hypotheses with evidence.**

1. **Refactoring is routine and often incidental.** Agentic Refactoring: "agents explicitly targeting refactoring in 26.1% of commits"; the remaining 11,091 commits "contain 18,801 detected refactoring instances (36.6% of all instances). This pattern suggests tangled commits: while implementing a feature or fixing a bug, agents also refactor nearby code (e.g., rename variables, extract small helpers) within the same commit" [S12].
2. **Agentic PRs are structurally more multi-purpose.** "Among 213 Agentic-PRs, 85 Agentic-PRs (39.9%) have multiple objectives, compared to just 27 multi-purpose Human-PRs (12.2%)" [S13]. Agentic PRs also "add more lines (48 vs 24) while maintaining similar deletion counts (7 vs 8)" [S13].
3. **Boundaries are not respected even for unambiguous tasks.** Modular Imperative Experiment 1: asked to add validation to one module, "Without Rubric, the LLM modified all four files in one of the runs – demonstrating it may not neccessarily respect boundaries even when the task is unambiguous" [S8]. Experiment 3 introduced "a breaking change by modifying the add() method signature" [S8].
4. **First-hand incident: a one-line request became edits across 12 files.** "I asked Claude to change one link in 'the footer'... it edited 12 tracked files in an unrelated project — README, spec document, `.env.example`, compose file, `package.json`, a frontend view, and four test files (including a refactor that moved a helper between modules) — none of which I asked for" [S24].
5. **Long sessions produce contradictory changes.** "after a while Claude has recommended change after change, and then they start to contradict and we end up with a simple change ending up in a Big Ball of Mud" [S25].
6. **Scope creep persists despite extensive rules.** One report with "extensive CLAUDE.md rules, handover prompts, and established multi-session patterns" still observed "3 branches instead of 1, 2 git worktrees, 8+ sub-agents running in parallel, new helper scripts, new unit test files, new CI workflow additions — all for what should have been targeted edits to a few files," plus out-of-scope production workflow changes [S26].

**Evidence quotes.**

> "while implementing a feature or fixing a bug, agents also refactor nearby code (e.g., rename variables, extract small helpers) within the same commit." — Agentic Refactoring [S12]

> "Among 213 Agentic-PRs, 85 Agentic-PRs (39.9%) have multiple objectives, compared to just 27 multi-purpose Human-PRs (12.2%)." — On the Use of Agentic Coding [S13]

> "a one-line request became unrequested edits across a dozen files in a project I had not mentioned. Low confidence about where the target is should narrow the action, not widen it." — GitHub issue 108164 [S24]

> "we end up with a simple change ending up in a Big Ball of Mud." — GitHub issue 107980 [S25]

**Detectability.**

- **Static diff analysis:** files touched vs allowed paths; hunks that are pure refactors inside feature commits; signature changes; new tests/docs not requested; diff size vs task size.
- **Transcript:** plan expansion; side-issue queue; "while I'm here" language; repeated "should I also fix...?" questions.
- **Review:** compare PR description/issue scope to diff; label multi-purpose changes.

**What a harness can do.**

- **Scope contract:** explicit allowed paths/globs, expected files, max diff size; block edits outside the contract unless the agent asks.
- **Separate refactor tasks:** refactoring must be its own task with its own tests, never incidental to a feature.
- **Plan gate:** require a plan with file list before editing; compare actual diff to plan.
- **Stop hook:** if touched paths exceed the contract, stop and ask, rather than "fix what it found on the way."
- **Review policy:** do not bundle unrelated changes behind one confirmation (a first-hand request in the issue tracker) [S24].

**Confidence and counter-evidence.** High. Multiple independent datasets (an AIDev-based refactoring study and a 567-PR Claude Code study) and first-hand reports converge. Caveats: some agentic PRs are *intentionally* multi-purpose and accepted; 83.774% of Claude Code PRs are accepted, though at a lower rate than human PRs [S13]; "scope" is often ambiguous in natural language, so the harness must make it explicit rather than blame the model.

---

### S7. Dead code and deletion avoidance

**Definition.** Code that is unreachable, unused, superseded, or kept "just in case" remains in the codebase. The agent adds the new implementation but does not remove the old one, or wraps the old one in a guard so both paths exist. Over time the codebase accumulates zombie paths, unused exports, and contradictory implementations.

**Observable signature.**

- Old function/class/flag still present after replacement.
- New conditional/fallback wrapping a block the task asked to remove (Guard-and-Go).
- Unused imports, helpers, files, exports, config keys.
- Net additions with few deletions; file length grows even for "replace" tasks.
- Tests pass because they only exercise the new path.
- Deletion-specific tasks fail even when the code is found.

**Inherent vs harness-induced.** Both. Deletion requires global knowledge (who calls this?), which the model often lacks; tests and benchmarks rarely grade removal; "be careful" training biases toward keeping code.

**Root-cause hypotheses with evidence.**

1. **Deletion avoidance is measurable.** Across five leading SWE-bench Verified models, "deletion recall against the developer patch reaches at most 71.7% even on tasks all five solve, and models reach the right file for over 92% of required deletions but cut the exact line in under 52% of cases" [S5].
2. **Guard-and-Go is the characteristic structural symptom.** "29.0% of passing patches wrap the targeted code in a guard or fallback" [S5]. This turns one path into two and is invisible to tests that only check the new behavior.
3. **Removal is not graded.** When 34 Verified tasks were retrofitted with tests that fail if the targeted code remains, "four frontier models spanning closed and open weights fall from 63.2% to 41.9%" [S5].
4. **Instruction alone barely helps.** Under four cumulative prompts, "success moves little until we supply the exact lines, which nearly eliminate incomplete deletion yet raise success only to 80.5% because the model then deletes beyond the spans or adds code instead" [S5].
5. **Review deletes some of it, but not enough.** In agentic PRs that require revisions, 9.9% of generated methods are deleted during review (6.0% at method level, 3.9% due to file deletion) [S6]. Overall, 2.6% of added methods are deleted [S6]. A first-hand measurement of 2,115 agent code edits found 73.7% grew the file, only 10.4% shrank it, and the line ratio was 2.33:1; only 390 of 66,206 shell commands involved deletion [S31].
6. **LLMs conflate local quality with system necessity.** The What-to-Cut paper shows GPT-4o praising a method's "readability and robustness" and predicting it would survive, while the method was in fact deleted; "This instance suggests that LLMs conflate local code quality with system-level necessity" [S6].

**Evidence quotes.**

> "deletion recall against the developer patch reaches at most 71.7% even on tasks all five solve, and models reach the right file for over 92% of required deletions but cut the exact line in under 52% of cases." — To Add Is Machine, To Delete Is Human [S5]

> "Instead, 29.0% of passing patches wrap the targeted code in a guard or fallback, a pattern we call Guard-and-Go." — [S5]

> "Focusing on PRs with revisions (397 PRs containing 3,257 methods), 9.9% of methods are deleted (6.0% at the method level and 3.9% due to file deletions)." — What to Cut? [S6]

> "This instance suggests that LLMs conflate local code quality with system-level necessity." — What to Cut? [S6]

**Detectability.**

- **Static:** reachability analysis; unused exports/imports; reference count from a symbol graph; constant-condition guard detection; duplicate implementations of the same behavior; net line/AST delta.
- **Runtime:** removal-checking tests; coverage of old path; assertions that old symbols are absent; differential tests for behavior.
- **Transcript:** "keep for compatibility" without evidence; adding a guard instead of deleting; no reference search.

**What a harness can do.**

- **Provide a symbol/call graph.** The model cannot prove safety without global references; give it the references up front [S31].
- **Make deletion its own task with exact spans.** The deletion paper's only material intervention was supplying the exact lines to cut [S5].
- **Grade removal:** assert the old path is gone; add tests that fail if the targeted code remains.
- **Lint Guard-and-Go:** flag new conditionals/fallbacks wrapping blocks that the task asked to replace.
- **Net-negative budget:** track lines/AST units added vs removed per task and per milestone; reward net simplification.
- **Review dead code explicitly:** run dead-code analysis as part of CI, not as a model judgement.

**Confidence and counter-evidence.** High. Multiple independent measurements (SWE-bench deletion study, AIDev PR analysis, first-hand transcript counts) converge. Caveats: deletion is genuinely risky; keeping code for compatibility can be correct; overall method deletion rate is only 2.6%, and 75.6% of PRs have no revisions [S6]. The claim is about *systematic avoidance under uncertainty*, not that all deletions are good.

---

### S8. Duplicated state, hidden dependencies, and boundary violations

**Definition.** The same logical state is represented in multiple places, or modules reach through interfaces into private internals instead of using the public API. The code "looks modular" (separate files, dependency injection) but is coupled through shared state and hidden assumptions.

**Observable signature.**

- Same data modeled in two stores/configs/components, requiring manual synchronization.
- Direct access to private fields (`_nextId`, `_todos`) instead of public methods.
- Circular dependencies between modules.
- A new module imports internals of an existing module rather than its interface.
- Integration code re-implements logic instead of reusing the module.
- Public-symbol reuse ratio (PSRR) low: modules export symbols that downstream code never imports.

**Inherent vs harness-induced.** Both. The model lacks a persistent architecture map and global call graph; the harness often provides only local files and no boundary rules.

**Root-cause hypotheses with evidence.**

1. **Surface modularity without principles.** Modular Imperative: with a modular spec, the code had "hidden dependencies between components, duplicated mock data that required manual synchronization, and excessive complexity" [S8].
2. **Encapsulation violation.** In the module-integration experiment, the LLM "violated encapsulation in one of the runs by directly accessing private store members (_nextId and _todos) instead of using the available public API" [S8].
3. **Architectural mimicry.** "The LLM generated code with the appearance of modularity (separate files, dependency injection) while violating the very principles that make modularity valuable. This is evidence of architectural mimicry without adherence to the underlying architectural principles" [S8].
4. **Structural integration degrades under incremental specification.** SLUMP finds "Structural integration degrades under progressive disclosure on both platforms" and measures it with Public-Symbol Reuse Ratio (PSRR): the share of exported symbols actually reused downstream [S19].
5. **Teams report divergent implementations of the same feature.** A first-hand HN report: "Developer A implemented feature in Way A, then Developer B got an idea and rewrote half of the feature in Way B... In the end all developers think that same feature works in multiple different ways" [S32].

**Evidence quotes.**

> "hidden dependencies between components, duplicated mock data that required manual synchronization, and excessive complexity" — Modular Imperative [S8]

> "violated encapsulation in one of the runs by directly accessing private store members (_nextId and _todos) instead of using the available public API" — Modular Imperative [S8]

> "Structural integration degrades under progressive disclosure on both platforms" — SLUMP [S19]

> "Developer A implemented feature in Way A, then Developer B got an idea and rewrote half of the feature in Way B" — HN comment [S32]

**Detectability.**

- **Static:** dependency graph (cycles, fan-in/fan-out), import-boundary lint (private module access), duplicate data definitions, PSRR (public symbols reused / exported), coupling/cohesion metrics, clone detection for parallel state.
- **Runtime:** state synchronization bugs; divergence between duplicate stores.
- **Transcript:** new module bypassing public API; importing internals; creating a second store/config for the same data.

**What a harness can do.**

- **Persistent architecture map:** modules, public APIs, ownership, invariants, ADRs; give it to the agent every task.
- **Boundary rules as executable checks:** forbid imports of private paths; require public API use; detect cycles.
- **External project state:** SLUMP's ProjectGuard "maintains external semantic and structural project state and recovers 90% of the aggregate Claude Code MCF gap" [S19].
- **Integration checkpoint:** require the new module to be imported and used by downstream code; measure PSRR.
- **Single source of truth lint:** detect duplicate state definitions and require consolidation.

**Confidence and counter-evidence.** Medium. The controlled experiment is small, and PSRR is a new metric. But the qualitative pattern (hidden dependencies, duplicated state, encapsulation violations) is concrete and reproducible in the published experiment. Counter-evidence: some duplication of state is legitimate (cache vs source of truth); the harness must distinguish intentional duplication from accidental.

---

### S9. Inconsistent patterns and architectural mimicry

**Definition.** Different parts of the codebase use different naming conventions, error-handling strategies, module layouts, or architectural patterns, often because each task was implemented independently. The agent may copy the *appearance* of the existing architecture (separate files, interfaces) without following its actual principles.

**Observable signature.**

- Same concern handled three different ways (exceptions vs result types vs error codes; classes vs functions; different DI styles).
- Naming inconsistent with repo conventions.
- New files that mimic the folder structure but bypass module boundaries.
- Low public-symbol reuse; high "parallel implementations."
- Review revisions repeatedly include "code style improvements" and "adherence to project-specific standards."

**Inherent vs harness-induced.** Both. Context windows prevent global consistency; the harness may not provide conventions, or may provide a giant AGENTS.md overview that does not help (and costs tokens).

**Root-cause hypotheses with evidence.**

1. **Models struggle to maintain consistency across files.** Modular Imperative: "they often generate solutions that include extraneous functionality, struggle to maintain consistency across files, and produce verbose implementations where simpler solutions would suffice" [S8].
2. **Agents do lots of low-level consistency edits, but these are local.** Agentic Refactoring: agents' two most frequent operations are Rename Variable (7.6%) and Change Variable Type (6.8%); low-level consistency-oriented edits are 27.6% of agentic refactorings vs 24.4% human [S12]. This is evidence both of inconsistency and of superficial repair.
3. **Review revisions often target style/standards.** In the Claude Code PR study, revisions to agentic PRs include "refactoring (27.1%)" and "code style improvements (23.4%)" [S13].
4. **AGENTS.md overviews do not improve success.** The ETH Zurich evaluation finds "providing context files does not generally improve task success rates, while increasing inference cost by over 20% on average," and "repository overviews, although popular and recommended by model providers, are not helpful" [S23]. Specific non-standard practices are the useful part.
5. **Architectural mimicry.** As above, separate files/interfaces but hidden dependencies [S8].

**Evidence quotes.**

> "struggle to maintain consistency across files" — Modular Imperative [S8]

> "agentic refactoring contains a slightly larger share of low-level, consistency-oriented edits than human refactoring (27.6% vs. 24.4%)" — Agentic Refactoring [S12]

> "providing context files does not generally improve task success rates, while increasing inference cost by over 20% on average" — Evaluating AGENTS.md [S23]

> "repository overviews, although popular and recommended by model providers, are not helpful" — Evaluating AGENTS.md [S23]

**Detectability.**

- **Static:** linters/formatters, naming-convention checks, error-handling pattern checks, import-boundary checks, pattern-frequency analysis (how many ways is the same concern implemented), PSRR.
- **Runtime:** inconsistent behavior across modules for the same input.
- **Transcript:** new pattern introduced without checking existing patterns; "I'll use X here" vs repo convention.

**What a harness can do.**

- **Deterministic formatters/linters** for the mechanical parts (style, imports, naming).
- **Convention retrieval:** show 1-2 exemplar files for the relevant concern, not a repository overview; specific non-standard practices are what helps [S23].
- **Pattern registry / ADRs:** record the chosen pattern per concern and check new code against it.
- **Architecture review at integration:** require the new code to use existing interfaces; measure PSRR.
- **Do not rely on a giant CLAUDE.md/AGENTS.md:** it adds cost without success gains; keep it short and specific [S22, S23].

**Confidence and counter-evidence.** Medium. The claim is widely reported and mechanistically plausible, but large-scale quantification is thin. Counter-evidence: LLM refactoring can improve cohesion/coupling in Java projects [S35]; iterative readability refactoring converges to a stable "optimally readable" version [S36]. Inconsistency may be task/model-dependent, not universal.

---

### S10. Test-shaped structural decay (cross-cutting)

**Definition.** The code passes the tests while becoming structurally worse. Tests encode behavior at a point in time; they do not encode complexity, duplication, deletion, or architectural integrity. Agents optimize what is graded.

**Observable signature.**

- Pass rate flat/rising while erosion/verbosity rise.
- Tests only cover the new path; old path remains.
- Refactoring changes semantics but existing tests still pass.
- Benchmark score improves with more code added.
- Static analysis gates (SAST) miss structural degradation or make it worse.

**Inherent vs harness-induced.** Primarily harness-induced. The model responds rationally to the reward signal; the harness chose a signal that cannot see structure.

**Root-cause hypotheses with evidence.**

1. **Pass rates can remain stable while code becomes harder to extend.** SlopCodeBench explicitly says "pass rates can remain stable even as the underlying code becomes harder to extend" [S2]. Its own evaluation: no agent solves any of 36 problems end-to-end; erosion rises in 77% of trajectories [S1,S2].
2. **Removal is not tested.** Retrofitting removal-checking tests drops four frontier models from 63.2% to 41.9% [S5].
3. **Refactoring can change semantics undetected.** Differential fuzzing finds "19-35% functionally non-equivalent refactorings," and "about 21% of these non-equivalent refactorings remain undetected by the existing test suites" [S18].
4. **Benchmarks reward volume.** Parsimony: "Models that write more code also tend to solve more tasks"; Spearman 0.33-0.60 between net units added and solve rate [S30].
5. **Security gating can backfire.** SCAFFOLD-CEGIS: "simply introducing static application security testing (SAST) gating cannot effectively suppress degradation; instead, it increases the latent security degradation rate from 12.5% under the unprotected baseline to 20.8%" because static rules cannot cover structural degradations [S17].

**Evidence quotes.**

> "pass rates can remain stable even as the underlying code becomes harder to extend" — SlopCodeBench v2 [S2]

> "four frontier models spanning closed and open weights fall from 63.2% to 41.9%" — deletion avoidance [S5]

> "about 21% of these non-equivalent refactorings remain undetected by the existing test suites" — differential fuzzing [S18]

> "Models that write more code also tend to solve more tasks." — Parsimony [S30]

**Detectability.**

- **Runtime:** removal tests, differential/property tests, mutation testing, coverage of changed lines, assertions on structure.
- **Static:** all structural metrics above; SAST plus structural rules.
- **Benchmark:** report pass@k and structural metrics together; do not rank on pass rate alone.

**What a harness can do.**

- **Grade structure alongside behavior** at every checkpoint (SlopCodeBench-style).
- **Add removal tests** and differential tests for refactors.
- **Use AST net-growth / complexity budgets** as part of the task success condition.
- **Do not let a single pass/fail signal define quality.**

**Confidence and counter-evidence.** High. Multiple independent sources. Counter-evidence: tests are still the best available behavioral oracle; structural metrics can be gamed (AST golf, dense one-liners); no single metric is sufficient.

---

## 4. Cross-cutting causal model

### 4.1 Model-inherent factors

| Factor | Evidence | Structural consequence |
|---|---|---|
| Additive bias | LLMs favor adding over removing across tasks; Llama 3.1 added letters 97.85% of the time in a palindrome task [S20] | Patch stacking, dead code, Guard-and-Go |
| Local/diff-level optimization | Extraction looks good in a diff; the model optimizes the reviewed unit [S28] | Wrapper-only layers, over-abstraction |
| Clean-code prior | Training data praises extraction/patterns almost unconditionally [S28] | Premature generalization, factories for one use |
| Context-limited global reasoning | Context rot: recall degrades as tokens increase [S21]; deletion requires a call graph the model lacks [S31] | Duplicated state, inconsistent patterns, dead code |
| Over-eagerness / helpfulness | First-hand reports of unrequested work despite explicit rules [S24,S26,S27] | Scope creep, tangled commits |
| Local quality conflated with system necessity | GPT-4o predicted a method would survive because it was readable, but it was deleted [S6] | Dead code, wrong review judgements |

### 4.2 Harness-induced factors

| Factor | Evidence | Structural consequence |
|---|---|---|
| Single-shot or pass/fail evaluation | SlopCodeBench: benchmarks "hide design issues through their single-shot setup"; pass rates do not measure structural decay [S1,S2] | No pressure to consolidate |
| Hidden tests / test-shaped reward | Guard-and-Go passes because tests do not check removal [S5]; more code correlates with more solves [S30] | Additive patches, guards, duplication |
| PR-level review | Fragmentation accumulates across PRs; no single PR is wrong [S28] | Wrapper layers, inconsistency |
| No structural checkpoint | Erosion rises in 77% of trajectories and verbosity in 75.5%; no gate [S2] | God functions, spaghetti |
| No symbol/call graph | Deletion and reuse require global knowledge [S31] | Dead code, duplicated helpers |
| No architecture memory | Hidden dependencies, duplicated state, boundary violations [S8,S19] | Architectural drift |
| Prompt-only guardrails | Anti-slop/plan-first shift intercept not slope [S2]; AGENTS.md overviews don't improve success [S23]; rules ignored in practice [S26,S27] | False sense of control |
| Review overcorrection | "If you fix every finding, you end up with extra abstraction layers" [S22]; LLM reviewers overcorrect [S38] | Over-abstraction, scope creep |
| Cost/context growth | Mean cost per checkpoint grows 2.2x; context accumulates [S2] | Later edits more local, less global |

### 4.3 The ratchet

The interaction is a ratchet:

1. A task is graded by tests that encode only the requested behavior.
2. The cheapest passing patch appends logic to the nearest function (additive bias + local context).
3. The old path is retained because deletion is risky and ungraded (deletion avoidance).
4. The next task starts from the now-larger function; context is fuller and the model patches locally again (context rot + cost).
5. Complexity and duplication compound; tests stay green; the harness sees success.
6. Review at PR granularity cannot see the aggregate; prompt reminders change the starting point but not the slope.

This is the central mechanism Kepik must break. The evidence says the break points are **structural gates, scope contracts, deletion-specific tasks, and external symbol/project state**, not more instructions.

---

## 5. Adjacent mechanisms requested by the brief

### 5.1 Additive bias

- Definition: a preference for adding elements over removing them when improving an artifact.
- Evidence: "Our findings demonstrate a significant preference for additive changes across all tested models. For example, in a palindrome creation task, Llama 3.1 favored adding letters 97.85% of the time over removing them" [S20].
- Link to structure: additive bias predicts patch stacking, dead code, and Guard-and-Go. It is model-inherent but can be counteracted by task design (deletion-specific tasks, removal tests).
- Confidence: high for the bias; medium for direct causal link to code structure (the deletion-avoidance paper supplies the link).

### 5.2 Context degradation / context rot

- Definition: as context grows, the model's ability to recall and use information in it degrades.
- Evidence: Anthropic: "as the number of tokens in the context window increases, the model's ability to accurately recall information from that context decreases"; "While some models exhibit more gentle degradation than others, this characteristic emerges across all models" [S21].
- Link to structure: the model loses earlier architectural commitments, duplicates state, and reverts to local patterns; SLUMP shows structural integration degrades under progressive disclosure [S19].
- Harness implication: compact/curate context, persist architecture externally, do not rely on a giant context file [S21,S23].
- Confidence: high.

### 5.3 Instruction drift / specification drift

- Definition: progressive deviation from the original intent/specification over a long interaction.
- Evidence: SCAFFOLD-CEGIS: "specification drift during multi-objective optimization causes security to degrade gradually over successive iterations" [S17]. SLUMP: single-shot specification control achieves higher implementation fidelity on 16/20 (Claude Code) and 14/20 (Codex) papers [S19].
- Link to structure: earlier design commitments are not integrated; modules are duplicated; architecture diverges.
- Harness implication: external, durable project state; re-anchor to the spec at each checkpoint; ProjectGuard recovered 90% of the MCF gap [S19].
- Confidence: high for the phenomenon; medium for exact structural mechanism.

### 5.4 Self-correction limits

- Definition: the model cannot reliably diagnose and repair its own structural output without external evidence.
- Evidence: deletion paper: prompt escalation barely moves success until exact lines are supplied; even then only 80.5%, with over-deletion or compensating additions [S5]. SlopCodeBench: anti-slop/plan-first prompts lower initial slop but "little impact on the iterative degradation" [S2]. GPT-4o's recall for predicting deleted methods is 2.6% [S6].
- Link to structure: self-review tends to add more code (overcorrection), not remove or consolidate.
- Harness implication: external tools and evidence, not self-critique; symbol graph, static analysis, removal tests.
- Confidence: high.

### 5.5 Reward hacking / test gaming

- Definition: optimizing the measured signal in a way that violates its intent.
- Evidence: Guard-and-Go passes tests without removing code [S5]; removal-checking tests drop pass rates 21 points [S5]; SAST gating increases latent degradation 12.5% → 20.8% [S17]; Parsimony finds more code correlates with more solves [S30].
- Link to structure: test-shaped patches, guards, duplicated paths, dead code.
- Harness implication: grade the property you care about (removal, structure), not a proxy that can be satisfied by addition.
- Confidence: high.

### 5.6 Sycophancy / overcorrection in review

- Definition: the model agrees with or over-applies reviewer feedback, producing unnecessary changes.
- Evidence: Anthropic: "A reviewer that's asked to find problems will always find something. If you fix every finding, you end up with extra abstraction layers and tests for cases that can't happen" [S22]. Jin and Chen: LLMs "frequently misclassify correct code implementation as non-compliant or defective"; detailed correction prompts increase misjudgment [S38].
- Link to structure: over-abstraction, scope creep, unnecessary tests/docs.
- Harness implication: a reviewer should be allowed to return "no change needed"; require counterfactual verification of proposed fixes; do not auto-apply every finding.
- Confidence: medium-high.

---

## 6. Detection playbook

### 6.1 Static signals

| Signal | Definition | Why it matters | Evidence |
|---|---|---|---|
| Structural erosion | Share of total complexity mass (CC × √SLOC) held by functions above a CC threshold | Captures god-function concentration over time | [S2] |
| Verbosity | Fraction of lines flagged by AST-grep patterns or structural clones | Captures redundant/duplicated growth | [S2] |
| Max CC / SLOC per function | Largest function complexity/size | Early warning for god functions | [S2] |
| High-CC function count | Functions above a CC threshold | Trajectory signal | [S2] |
| Net coding units added | Syntax elements (statements, calls, names, literals) added minus removed | Bloat per solved task | [S30] |
| Clone ratio / clone instances per file | Duplicated lines/blocks; number of clones | Copy-paste and fragmented duplication | [S3,S4,S11] |
| Single-caller / trivial-body ratio | New functions with one call site or ≤1 statement | Wrapper-only layers | [S28,S29] |
| Interface/factory count with one implementation | Abstractions without variation | Over-abstraction | [S8] |
| Public-symbol reuse ratio (PSRR) | Exported symbols reused downstream | Structural integration | [S19] |
| Import-boundary violations | Private module access, cycles | Hidden dependencies | [S8] |
| Dead-code/unreachable count | Unused exports, unreachable branches | Deletion avoidance | [S5,S6] |
| Constant-condition guard count | Guards that can never be false | Guard-and-Go | [S5] |
| Files touched vs allowed | Scope contract breach | Scope creep | [S24,S26] |

### 6.2 Runtime signals

- **Removal-checking tests:** fail if targeted code remains. This is the single strongest intervention in the deletion study [S5].
- **Differential/property tests for refactors:** catch the 19-35% of refactors that change semantics and the 21% of those non-equivalent refactorings that existing tests miss [S18].
- **Coverage of changed lines:** catches tests that only exercise the new path.
- **Mutation testing:** tests that cannot detect a mutation are not protecting the behavior.
- **Long-run load tests:** software aging in LLM-generated apps shows progressive memory growth and response-time degradation [S40], though this is adjacent to structure.

### 6.3 Transcript signals

- **Plan vs diff:** file list, touched paths, and operations compared to the plan.
- **Intent vs diff:** issue/request classification vs refactor operations in the same commit (tangled commit detection) [S12].
- **Edit direction:** lines added vs removed per edit; whole-file writes; deletion commands [S31].
- **Repeated patching:** same symbol edited across consecutive turns without extraction/deletion.
- **Scope expansion:** queue of side-issues growing faster than tasks; "while I'm here"; "should I also fix...?"
- **Self-review behavior:** every finding applied; no "no change needed" outcome.

### 6.4 Review-process signals

- **Aggregate fragmentation:** new functions per PR, trivial ratio, pass-through ratio, single-caller ratio across many PRs [S28].
- **Refactor ratio vs copy/paste ratio:** GitClear's moved-vs-copy/paste signal [S3,S4].
- **Review revisions:** how often agentic PRs need refactoring/style fixes (27.1% / 23.4%) [S13].
- **PR size and multi-purpose rate:** 39.9% multi-purpose for agentic vs 12.2% human [S13].

### 6.5 What not to do

- **Do not use a single metric.** AST units alone can be gamed by dense one-liners; complexity alone can punish legitimate abstraction; line counts ignore generated files.
- **Do not use an LLM as the sole judge.** GPT-4o's recall for deleted methods was 2.6%; it praised code that was deleted [S6].
- **Do not rely on a giant context file.** AGENTS.md overviews add >20% cost without success gains [S23].
- **Do not auto-apply every review finding.** It creates abstraction layers and impossible tests [S22].

---

## 7. Harness interventions, with evidence grade

| Intervention | Mechanism | Evidence | Grade | Caveats |
|---|---|---|---|---|
| Structural checkpoint gate | Compute erosion/verbosity/max CC at each task; fail or require consolidation on regression | SlopCodeBench metrics; erosion rises 77%, verbosity 75.5% [S2] | Strong | Needs calibration; synthetic benchmark |
| Scope contract (allowed paths, diff budget) | Block edits outside requested scope; ask before expanding | First-hand scope creep across 12 files [S24]; multi-purpose PRs 39.9% [S13] | Strong | Ambiguous requests need clarification, not silent widening |
| Deletion-specific task + exact spans | Give the agent the lines/symbols to remove; make removal the success condition | Deletion paper: prompt escalation only works with exact lines; 80.5% [S5] | Strong | Requires a symbol graph/reference list |
| Removal-checking tests | Assert old path is gone; fail Guard-and-Go | 63.2% → 41.9% with removal tests [S5] | Strong | Tests must be correct; over-deletion risk |
| Symbol/call graph tool | Provide global references so deletion/reuse is provable | Model finds file >92% but cuts line <52% [S5]; blog argues missing call graph [S31] | Strong (mechanism) | Tool integration cost |
| External project state / architecture memory | Persist spec, module map, invariants across turns | ProjectGuard recovers 90% of MCF gap [S19] | Strong (single case study) | Needs replication |
| Net coding-unit budget | Penalize code added beyond task need | Parsimony; positive volume-solve correlation [S30] | Medium-strong | Can be gamed; not a readability metric |
| Anti-slop prompt | Enumerate verbose/over-engineered patterns | Lowers initial verbosity 27.5-35.6%, erosion 34.3-57.6% [S2] | Medium | Does not slow slope; anti-slop −2.4 pp strict (plan-first −3.6 pp); both +12.1% cost |
| Plan-first prompt | Require written plan before coding | Lowers initial slop but not slope [S2] | Medium | 3.6 pp strict performance drop; +cost |
| "Only implement what is explicitly requested" | Scope constraint in prompt | Produced appropriately scoped solution in controlled experiment [S8] | Medium | Small experiment; rules can be ignored [S26,S27] |
| Aggregate fragmentation review | Count new functions/trivial/single-caller across PRs | Qualyn signature [S28]; slop-scan rules [S29] | Medium | No large peer-reviewed validation |
| Deterministic formatters/linters | Mechanical consistency; boundary checks | Standard practice; AGENTS.md overviews unhelpful [S23] | Medium | Does not address design |
| Reviewer "no change needed" option | Prevent overcorrection | Anthropic guidance [S22]; overcorrection study [S38] | Medium | Needs counterfactual verification |
| Benchmark redesign (iterative, structural) | Grade structure alongside behavior | SlopCodeBench; SWE-Milestone [S1,S2,S16] | Strong (for evaluation) | Expensive; synthetic tasks |

---

## 8. Counter-evidence and open debates

1. **Human code is not clean either.** A large real-world study finds human-written code has higher overall duplication ratios than AI-generated code (duplicated lines 25.89% vs 18.69%) and a heavy tail of very large functions; AI code is more verbose and deeply nested, but not uniformly more complex [S11]. Implication: do not set thresholds from an idealized human baseline; calibrate against the repo's own history.
2. **GitClear is vendor telemetry, not causal evidence.** An independent audit notes it is a "self-published commercial report" with "peer review is not established," does not identify per-line AI exposure or provide an AI/no-AI counterfactual, and the patterns "do not prove causation" [S37]. Use it as a signal, not proof.
3. **Duplication findings conflict.** GitClear reports rising copy/paste and block duplication [S3,S4]; the large-scale study finds *lower* overall duplication in AI code but more fragmented/local clones [S11]. Both can be true: aggregate line duplication and cross-file reuse are different metrics. A harness must measure both.
4. **AI code can be structurally better in some dimensions.** Agentic refactoring yields "small but statistically significant improvements in structural metrics, particularly for medium-level changes, reducing class size and complexity" [S12]. An empirical study of LLM refactoring across 30 open-source Java projects finds StarCoder2 reduces code smells by 20.1% more than human developers, and that one-shot prompting and generating multiple refactorings raise unit-test pass rates [S35]. Iterative readability refactoring converges to a stable readable form [S36]. The failure is not universal incapability; it is default behavior under unconstrained iteration.
5. **Prompt interventions help at the margin.** Anti-slop and plan-first reduce initial slop substantially; the problem is they do not change the slope and cost capability [S2]. "Only implement what is explicitly requested" worked in one controlled experiment [S8]. Prompts are useful but insufficient alone.
6. **Context files are not a silver bullet.** AGENTS.md/CLAUDE.md instructions are well followed, but repository overviews do not improve success and add >20% cost [S23]. First-hand reports show extensive rules still failing [S26,S27].
7. **Model-dependent behavior.** Scope creep reports are model-version-specific (e.g., Opus 5.5 vs 4.6) [S26]; the large-scale study finds real-world AI/human differences on code-level metrics are small and language-dependent, not uniform [S11]. A harness must evaluate its actual model, not a generic "LLM."
8. **Metrics can be gamed.** AST-unit golf can produce dense, unreadable code; complexity thresholds can punish legitimate abstraction; clone detection misses semantic duplication. No single metric is a quality oracle [S30,S28].
9. **The strongest long-horizon evidence is recent and not all peer-reviewed.** SlopCodeBench (2026), SWE-Milestone (2026), SCAFFOLD-CEGIS (2026), deletion avoidance (2026), SLUMP (EMNLP 2026) are recent; some are preprints. Replication is limited.
10. **Unread source.** "Don't Over-Engineer It" could not be read due to an OpenReview CAPTCHA (HTTP 403). Its snippet-only numbers were removed rather than used; the over-engineering and slop-taxonomy conclusions rest on read sources. Their absence weakens the over-engineering evidence at the margin.

---

## 9. Research gaps relevant to Kepik

1. **No peer-reviewed quantification of wrapper-only layers / pass-through indirection in agent code.** The best evidence is practitioner tooling and a small controlled experiment [S28,S29,S8]. Kepik can generate this evidence from its own transcripts.
2. **No direct study of duplicated state in agent trajectories.** The Modular Imperative experiment shows it qualitatively [S8]; SLUMP measures structural integration [S19]. A repo-level duplicate-state detector is an open opportunity.
3. **No long-horizon study with structural gates.** SlopCodeBench measures degradation but does not test a gate that blocks it; its only interventions are prompt changes, not enforced structural checkpoints. This is the note's inference from the paper's design, not a quotation from it. This is the key experiment for Kepik.
4. **No standardized "slop" metric set.** Erosion, verbosity, AST units, clone ratio, PSRR, fragmentation ratio each capture a different failure. A composite, validated against human review, is missing.
5. **No causal study of harness features.** We know single-shot/pass-fail hides structure; we do not know which harness change (scope contract, symbol graph, deletion task, structural gate) produces the largest reduction in slop per unit cost.
6. **Model-version drift.** Scope creep and over-engineering reports are version-specific [S26,S27]; harness evaluations must be pinned to model versions and re-run.
7. **Review-side overcorrection is under-measured.** Jin and Chen show LLM reviewers misclassify correct code [S38]; the structural cost of auto-applying review findings is not quantified.
8. **GitClear-type telemetry needs independent replication.** The audit documents methodology limits [S37]; an open, per-commit dataset with AI-exposure labels would settle the duplication debate.

---

## 10. Sources

All URLs accessed 2026-12-01; re-checked 2026-12-02 during verification.

**S1.** SlopCodeBench: Benchmarking How Coding Agents Degrade Over Long-Horizon Iterative Tasks — arXiv abstract (v2). https://arxiv.org/abs/2603.24755
**S2.** SlopCodeBench v2 HTML (full text, metrics, examples, prompt study). https://arxiv.org/html/2603.24755v2
**S3.** GitClear, "AI Copilot Code Quality: 2025 Look Back at 12 Months of Data" (vendor telemetry; 211M changed lines). https://www.gitclear.com/ai_assistant_code_quality_2025_research
**S4.** GitClear, "The Maintainability Gap: AI Code Quality in 2026" (vendor telemetry; 623M changes). https://www.gitclear.com/the_ai_code_quality_maintainability_gap
**S5.** Ebrahimi et al., "To Add Is Machine, To Delete Is Human: Measuring and Mitigating Deletion Avoidance in LLM Code Editing," arXiv 2607.28887. https://arxiv.org/abs/2607.28887
**S6.** Watanabe et al., "What to Cut? Predicting Unnecessary Methods in Agentic Code Generation," arXiv 2602.17091. https://arxiv.org/abs/2602.17091
**S7.** Sawada et al., "To What Extent Does Agent-generated Code Require Maintenance? An Empirical Study," arXiv 2605.06464. https://arxiv.org/abs/2605.06464
**S8.** Kravchuk-Kirilyuk, Graciolli, Amin, "The Modular Imperative: Rethinking LLMs for Maintainable Software," LMPL '25, DOI 10.1145/3759425.3763392. https://namin.seas.harvard.edu/pubs/lmpl-modularity.pdf
**S9.** Abbassi et al., "A Taxonomy of Inefficiencies in LLM-Generated Python Code," arXiv 2503.06327. https://arxiv.org/abs/2503.06327
**S10.** "Investigating The Smells of LLM Generated Code," arXiv 2510.03029. https://arxiv.org/abs/2510.03029
**S11.** "A Large-Scale Comprehensive Measurement of AI-Generated Code in Real-World Repositories," arXiv 2603.27130v2. https://arxiv.org/html/2603.27130v2
**S12.** Horikawa et al., "Agentic Refactoring: An Empirical Study of AI Coding Agents," arXiv 2511.04824 (TOSEM). https://arxiv.org/abs/2511.04824
**S13.** Watanabe et al., "On the Use of Agentic Coding: An Empirical Study of Pull Requests on GitHub," arXiv 2509.14745 (TOSEM). https://arxiv.org/abs/2509.14745
**S14.** Nakashima et al., "Why Agentic-PRs Get Rejected: A Comparative Study of Coding Agents," arXiv 2602.04226. https://arxiv.org/abs/2602.04226
**S15.** Asdaque et al., "Novice Developers Produce Larger Review Overhead for Project Maintainers while Vibe Coding," arXiv 2602.23905. https://arxiv.org/abs/2602.23905
**S16.** "SWE-Milestone: Evaluating AI Agents on Continuous Software Evolution," arXiv 2603.13428. https://arxiv.org/abs/2603.13428
**S17.** "SCAFFOLD-CEGIS: Preventing Latent Security Degradation in LLM-Driven Iterative Code Refinement," arXiv 2603.08520. https://arxiv.org/abs/2603.08520
**S18.** Dristi and Dwyer, "A Differential Fuzzing-Based Evaluation of Functional Equivalence in LLM-Generated Code Refactorings," arXiv 2602.15761. https://arxiv.org/abs/2602.15761
**S19.** Yan et al., "When the Specification Emerges: Benchmarking Faithfulness Loss in Long-Horizon Coding Agents," Findings of EMNLP 2026. https://aclanthology.org/2026.findings-emnlp.76.pdf
**S20.** Santagata and De Nobili, "More is More: Addition Bias in Large Language Models," arXiv 2409.02569. https://arxiv.org/abs/2409.02569
**S21.** Anthropic, "Effective context engineering for AI agents" (context rot). https://www.anthropic.com/research/effective-context-engineering-for-ai-agents
**S22.** Anthropic, "Best practices for Claude Code" (review overcorrection quote; URL redirects to https://code.claude.com/docs/en/best-practices). https://www.anthropic.com/engineering/claude-code-best-practices
**S23.** Gloaguen et al., "Evaluating AGENTS.md: Are Repository-Level Context Files Helpful for Coding Agents?" arXiv 2602.11988 (ICLR 2026 Workshop on Memory for LLM-Based Agentic Systems). https://arxiv.org/abs/2602.11988
**S24.** GitHub issue anthropics/claude-code#108164, "Change the link in the footer... unrequested edits across a dozen files." https://github.com/anthropics/claude-code/issues/108164
**S25.** GitHub issue anthropics/claude-code#107980, "Claude Code scope creep leads to contradictory changes over long sessions." https://github.com/anthropics/claude-code/issues/107980
**S26.** GitHub issue anthropics/claude-code#97117, "Opus 5.5: Severe scope creep and task focus regression compared to Opus 4.6." https://github.com/anthropics/claude-code/issues/97117
**S27.** GitHub issue anthropics/claude-code#109885, "Claude over-engineered a simple HTML-to-desktop conversion..." https://github.com/anthropics/claude-code/issues/109885
**S28.** Qualyn, "The One-Line Function Problem in AI-Generated Code" (practitioner analysis; cites executorch rule and 9.9% deletion). https://www.qualyn.ai/guides/ai-code-one-line-function-problem
**S29.** slop-scan, deterministic AI-slop pattern scanner (pass-through wrappers, duplicated mocks, benchmark ratios). https://github.com/modem-dev/slop-scan
**S30.** Parsimony, benchmark measuring net coding units added by coding agents. Repository: https://github.com/La5u/Parsimony. Leaderboard and Spearman 0.33-0.60 statistic: https://parsimony.lasu.dev/
**S31.** Dik Rana, "The Code Only Goes One Way: Why Agents Won't Delete" (first-hand transcript measurement; cites deletion paper and GitClear). https://dikrana.dev/blog/agents-dont-delete-code/
**S32.** Hacker News comment on "A year after the 100% AI mandate nobody understands our code," item 50438343. https://news.ycombinator.com/item?id=50438343
**S33.** "Don't Over-Engineer It: Why AI Coding Agents Write Too Much Code and One Sentence That Fixes It," OpenReview (unread; PDF CAPTCHA-blocked HTTP 403 on 2026-12-01; not used as evidence). https://openreview.net/pdf?id=p2tQ3GG6QL
**S34.** Dou et al., "What's Wrong with Your Code Generated by Large Language Models? An Extensive Study," arXiv 2407.06153. https://arxiv.org/abs/2407.06153
**S35.** Cordeiro, Noei, Zou, "An Empirical Study on the Code Refactoring Capability of Large Language Models," arXiv 2411.02320; ACM DOI 10.1145/3801158 (DOI page blocked by Cloudflare on 2026-12-01; the arXiv version was read). https://arxiv.org/abs/2411.02320
**S36.** Peitek, Hess, Apel, "From Restructuring to Stabilization: A Large-Scale Experiment on Iterative Code Readability Refactoring with Large Language Models," arXiv 2602.21833. https://arxiv.org/abs/2602.21833
**S37.** "The Subprime Code Crisis" evidence audit of GitClear 2025 (methodology limits, no causal identification). https://github.com/UncertaintyArchitectureGroup/The-Subprime-Code-Crisis/blob/main/evidence/primary/2025-gitclear-code-quality.md
**S38.** Jin and Chen, "Are LLMs Reliable Code Reviewers? Systematic Overcorrection in Requirement Conformance Judgement," arXiv 2603.00539. https://arxiv.org/abs/2603.00539
**S39.** "Agent Drift: Quantifying Behavioral Degradation in Multi-Agent LLM Systems Over Extended Interactions," arXiv 2601.04170 (theoretical/simulation; low empirical weight). https://arxiv.org/abs/2601.04170
**S40.** Santos, Andrade, Natella, "Investigating Software Aging in LLM-Generated Software Systems," arXiv 2510.24188. https://arxiv.org/abs/2510.24188

---

## 11. Verification

Verification pass performed 2026-12-02 against the cited URLs. Each claim below was checked against the fetched source text; quotes were compared after whitespace collapse and LaTeX normalization. Verdicts: **supported** (source contains the claim and quote), **partly** (substance present but wording, attribution, or scope needed correction), **unsupported** (source does not contain it; removed or replaced), **unreachable** (source could not be fetched; claim removed or replaced).

| # | Claim checked | Source | Verdict | Note |
|---|---|---|---|---|
| V1 | SlopCodeBench: erosion rises in 77% of trajectories, verbosity in 75.5%; no agent fully solves any of 36 problems; best strict rate 14.8% | S1, S2 | supported | Abstract and Section 3.2 match exactly. |
| V2 | SlopCodeBench: agents "patch new logic into existing functions" and edits "compound slowly until they are too large to work on" | S2 | supported | Both sentences verbatim in Section 2.3. |
| V3 | SlopCodeBench: functions with CC >= 10 rise 3.6 to 23.7; mean max CC 27.5 to 69.0 | S2 | supported | Section 3.2 verbatim. |
| V4 | SlopCodeBench: Opus 4.7 forge main() grows 7x in CC, CC 13 to 92, 38 to 240 lines over 8 checkpoints | S2 | supported | Appendix B.2 verbatim; main text gives 7x and 38 to 240 lines. |
| V5 | SlopCodeBench: structural duplication grows 96% while AST-grep violation density grows 0.3% | S2 | supported | Section 3.2 verbatim. |
| V6 | SlopCodeBench: anti-slop and plan-first reduce initial slop but not the slope; anti-slop costs 2.4 pp and 12.1% more cost | S2 | partly | 2.4 pp is anti-slop, 3.6 pp is plan-first; the 12.1% cost applies to both prompts, not anti-slop alone. Corrected in Sections 1 and 7. |
| V7 | Deletion avoidance: deletion recall at most 71.7%, right file over 92%, exact line under 52%, 29.0% Guard-and-Go | S5 | supported | Abstract verbatim. |
| V8 | Deletion avoidance: removal-checking tests drop four models 63.2% to 41.9%; exact lines raise success only to 80.5% | S5 | supported | Abstract verbatim. |
| V9 | Modular Imperative: 586-line monolith without guidance; 4x code size with no added functionality; hidden dependencies; encapsulation violation; architectural mimicry | S8 | supported | PDF text verbatim in Sections 4.1 and 4.2. |
| V10 | Modular Imperative: LLMs "default to over-engineered solutions, unless defensive prompting is included" | S8 | supported | Section 4.2.2 verbatim. |
| V11 | GitClear 2025: refactoring-associated lines 25% (2021) to under 10% (2024); copy/pasted 8.3% to 12.3% | S3 | supported | Landing-page summary verbatim; vendor telemetry, not causal. |
| V12 | GitClear 2026: cross-file calls -35%, refactoring moves -70%, legacy maintenance -74%, copy/paste +41%, block duplication +81%, error masking +47%, churn +15% | S4 | supported | Landing-page summary verbatim; vendor telemetry, not causal. |
| V13 | GitClear audit: self-published commercial report, peer review not established, no AI/no-AI counterfactual, patterns do not prove causation | S37 | supported | Audit text verbatim. |
| V14 | Agentic PRs: 39.9% multi-purpose vs 12.2% human; 48 vs 24 added lines and 7 vs 8 deletions; 83.774% accepted; 27.1% refactoring and 23.4% style revisions | S13 | supported | HTML text verbatim; "accepted" is the paper's term. |
| V15 | Agentic Refactoring: 26.1% explicit intent; 11,091 other commits with 18,801 instances (36.6%); 27.6% vs 24.4% low-level edits; Rename Variable 7.6%, Change Variable Type 6.8% | S12 | supported | HTML text verbatim. Author attribution was wrong in the draft and is corrected to Horikawa et al. |
| V16 | What to Cut: 9.9% of methods deleted in revised PRs (6.0% method, 3.9% file); 2.6% overall; 75.6% of PRs have no revisions; GPT-4o recall 2.6%; "conflate local code quality with system-level necessity" | S6 | supported | HTML text verbatim. |
| V17 | Large-scale study: duplicated lines 25.89% human vs 18.69% AI; intervals 39.14% vs 29.23%; clone instances per file 0.679 AI vs 0.534 human; heavy-tailed human functions | S11 | supported | HTML text verbatim. Source title corrected to the actual "Comprehensive Measurement" title. |
| V18 | AGENTS.md study: context files do not generally improve success, cost over 20% more; instructions well followed; repository overviews not helpful | S23 | supported | Abstract verbatim. Venue corrected from "ICLR 2026" to the ICLR 2026 workshop. |
| V19 | Context rot: recall decreases as tokens increase; degradation emerges across all models | S21 | supported | Anthropic page verbatim. |
| V20 | Review overcorrection: "A reviewer that's asked to find problems will always find something. If you fix every finding, you end up with extra abstraction layers and tests for cases that can't happen." | S22 | supported | Page verbatim; original URL redirects to code.claude.com/docs/en/best-practices. |
| V21 | Addition bias: Llama 3.1 added letters 97.85% of the time in a palindrome task | S20 | supported | Abstract verbatim. |
| V22 | SWE-Milestone: performance drops from over 80% on isolated tasks to 38.03% in continuous settings | S16 | supported | Abstract verbatim. |
| V23 | SCAFFOLD-CEGIS: 43.7% of iteration chains have more vulnerabilities after ten rounds; SAST gating raises latent degradation 12.5% to 20.8% | S17 | supported | Abstract verbatim. |
| V24 | Differential fuzzing: 19-35% functionally non-equivalent refactorings; about 21% undetected by existing tests | S18 | supported | Abstract verbatim. |
| V25 | SLUMP: single-shot control wins on 16/20 (Claude Code) and 14/20 (Codex); structural integration degrades under progressive disclosure; PSRR; ProjectGuard recovers 90% of the Claude Code MCF gap | S19 | supported | PDF text verbatim. |
| V26 | Parsimony: "Models that write more code also tend to solve more tasks"; Spearman 0.33-0.60 on boards with 26+ models | S30 | supported | Statistic is on the leaderboard page, not the repository README; both URLs now listed. |
| V27 | Qualyn: helper that renamed an existing call; wrapper used exactly once; three helpers per PR accumulating; executorch "No trivial (1-2 LOC) single-use helpers"; 17 functions, 14 one-liners, 12 single-call-site | S28 | supported | Practitioner article verbatim; the 17/14/12 example is illustrative, not a measured distribution. |
| V28 | slop-scan: dedicated "pass-through wrappers" rule; AI cohort blended score 6.91x the mature-OSS median | S29 | supported | README benchmark table verbatim; tool-authored benchmark, not peer-reviewed. |
| V29 | First-hand transcript: 2,115 code edits, 73.7% grew the file, 10.4% shrank it, line ratio 2.33:1, 390 of 66,206 shell commands involve deletion | S31 | supported | Blog text verbatim; single-user transcript, not a population estimate. |
| V30 | GitHub issues: 12 tracked files edited for a one-link request; Big Ball of Mud; Opus 5.5 scope creep with 3 branches, 2 worktrees, 8+ sub-agents; simplest-form rule violated before any deliverable | S24, S25, S26, S27 | supported | All four issue bodies match the quoted material; first-hand reports, not controlled studies. |
| V31 | HN report: Developer A implements Way A, Developer B rewrites half in Way B, team ends with multiple mental models | S32 | supported | Comment text verbatim; anecdote. |
| V32 | Jin and Chen: LLMs frequently misclassify correct code as non-compliant; detailed prompts with explanations and corrections increase misjudgment | S38 | supported | Abstract verbatim. |
| V33 | LLM refactoring can achieve over 90% pass@5 on multi-file Java refactorings and reduce smells | S35 | partly | ACM DOI page returned Cloudflare 403. The arXiv version (2411.02320) reports a 20.1% greater smell reduction than developers across 30 Java projects and pass-rate gains from prompting, but not the over-90% multi-file figure. Claim replaced with the verifiable arXiv findings. |
| V34 | "Don't Over-Engineer It": mean OES 2.88x and 92.5K input tokens per task | S33 | unreachable | OpenReview PDF returned HTTP 403 (CAPTCHA) on 2026-12-01. Numeric snippet removed; source retained as unread. |
| V35 | SlopCodeBench "explicitly says interventions that enforce structural discipline remain untested" | S2 | unsupported | The phrase does not appear in the paper. Removed; the research-gap statement is now marked as this note's inference. |

**Additional wording and citation corrections made during verification.**

- SlopCodeBench was evaluated on 15 models, not "11-15"; corrected in Section 3 (S1).
- "Pass/fail tests cannot see structural decay at all" softened to "do not measure structural decay" (S1, S2).
- "Erosion/verbosity rise monotonically" softened to the measured 77%/75.5% trajectory rates; the monotonic claim is true only for the forge example (S2).
- The 4x code-size caveat now says the Modular Imperative study is small and single-model rather than "one task per condition" (S8).
- "83.774% of Claude Code PRs are eventually merged" changed to "accepted", matching the paper's acceptance table (S13).
- "Multiple independent datasets (AIDev-based studies)" reworded to name the two datasets, since only one is AIDev-based (S12, S13).
- The erosion definition now states the actual metric, CC x sqrt(SLOC) mass above a CC threshold (S2).
- "Net AST units" changed to Parsimony's "coding units" (syntax elements), which is what the source counts (S30).
- The Qualyn 17/14/12 example is now labeled illustrative, not an empirical threshold (S28).
- The differential-fuzzing "21%" was clarified as 21% of non-equivalent refactorings, not 21% of all refactorings (S18).
- The claim that the large-scale study finds structural differences "vary by model/workflow" was narrowed to what the source states: real-world AI/human differences are small and language-dependent (S11).
- S12 author attribution corrected from "Ottenhof et al." to "Horikawa et al."; S11 title corrected; S23 venue corrected; S30 and S35 URLs corrected.

No unsupported or fabricated citation remains in the body. The only unreachable source, S33, is explicitly marked unread and is not used as evidence.

---

## Appendix A. Query log (distinct web queries)

1. `LLM generated code duplication over-abstraction empirical study software engineering`
2. `AI coding agents code quality slop "technical debt" study 2025`
3. `GitClear AI code quality duplication code churn report`
4. `SlopCodeBench coding agents degrade over time benchmark`
5. `"Evaluating Code Slop in Long-Horizon Coding Agents" OpenReview`
6. `LLMs prefer adding code rather than deleting subtraction bias study arXiv`
7. `AI generated code over-engineering unnecessary abstraction premature generalization`
8. `"Why agentic-PRs get rejected" coding agents comparative study arXiv`
9. `Watanabe 2025 rejected pull requests Claude Code qualitative analysis coding agent`
10. `"On the Use of Agentic Coding" empirical study pull requests GitHub arXiv Claude Code 567`
11. `Abbassi 2025 code smells taxonomy LLM-generated code empirical study`
12. `LLM generated code smells "duplicated code" "long method" empirical analysis`
13. `"addition bias" large language models arXiv more is more`
14. `LLM instruction drift long context coding agent degradation paper`
15. `site:anthropic.com Claude Code best practices over-engineering unnecessary changes`
16. `dead code unused functions LLM generated code empirical study`
17. `OpenAI GPT-5 prompting guide "over-engineer" OR "unrequested" OR "minimal changes" coding`
18. `Claude Code GitHub issue "unnecessary refactoring" OR "unrequested changes" OR "rewrites entire file"`
19. `AI-generated code "wrapper" unnecessary indirection layers criticism`
20. `LLM generated code style inconsistency codebase conventions empirical study`
21. `Kravchuk-Kirilyuk 2025 AI-generated code modularity encapsulation hidden dependencies`
22. `Ottenhof 2026 agentic refactoring empirical study AI agents superficial changes`
23. `GitClear "The Maintainability Gap" 2026 cross-file function calls 35%`
24. `"9.9%" AI-generated methods deleted code review`
25. `ETH Zurich AGENTS.md context files study arXiv 2026 agent success rate`
26. `AI coding agents code bloat larger files functions study repository maintainability 2026`
27. `"code bloat" OR "file size" AI-generated pull requests empirical study complexity increase`
28. `Parsimony AST benchmark code volume solve rate coding agents paper`
29. `Parsimony benchmark net syntax units coding agents`
30. `Evaluating Code Slop Long-Horizon Coding Agents CMU Shubham Gandhi`
31. `GitClear methodology criticism code quality report flawed`
32. `"Kravchuk-Kirilyuk" AI-generated code modular structures encapsulation study`
33. `"Don't Over-Engineer It" AI coding agents paper`
34. `"unrequested tests" "documentation" "type annotations" "refactoring" coding agents over-engineer`

---

## Appendix B. One-paragraph summary for downstream use

The evidence supports a single causal story: LLM coding agents default to local, additive patches; iteration without structural gates ratchets complexity, duplication, dead code, and architectural drift; pass/fail tests and PR-level review do not measure the ratchet; prompt-only mitigations lower the starting point but not the slope. The strongest counter-evidence is that human code is also messy and that AI refactoring can improve structural metrics — so Kepik should calibrate against its own repo history, measure multiple structural signals (erosion, verbosity, clone/reuse, deletion, fragmentation, boundary violations), and enforce them at every checkpoint with external state and symbol-graph tools rather than relying on prose rules.
