# Code habits: how coding agents produce bad code, and what has evidence

## Summary

The failure literature is lopsided. Verification failures — a false "done", a weakened test,
a patch no test constrains — are the best-evidenced and the most damaging, because they
corrupt the signal every other control depends on. Style failures are real but cheaper, and
several claims rest on vendor telemetry or a single model.

This note adds 2026 evidence on agentic pull requests, two effect sizes absent from the
corpus (METR's slowdown, OpenAI's critic results), Rust failure modes, maintainer policies,
and a map to Kepik's implementation. The through-line: most bad agent code is not a
knowledge failure but a failure to obtain, or accept, an external check.

## Failure taxonomy

Corpus citations use the form `Kepik corpus: SLOP-SYMPTOMS.md §1.2 T-01`; bare IDs map as
C-* §1.1, T-* §1.2, R-* §1.3, M-* §1.4, A-* §1.5, I-* §1.6, H-* §1.7, and K1–K15 §5.
`G1–G4` are `Kepik corpus: HARNESS-MITIGATIONS.md` §3. Numbered sources are listed at the end.

| Failure | Evidence | How to detect | How to prevent |
|---|---|---|---|
| Hallucinated package or API | 576k samples, 16 LLMs: 5.2% fake packages (commercial), 21.7% (open-source); 205,474 unique names [1] | Registry/lockfile resolution; compile | Lockfile pin, registry check, no new dependency without approval |
| Insecure code | 1,689 Copilot programs across 89 CWE scenarios: ~40% vulnerable [2] | SAST/CWE scan | Security review; safe-by-default APIs |
| Compiles but wrong | HumanEval+ (80× tests) cuts pass@k 19.3–28.9% [3]; 29.6% of plausible patches differ from gold (corpus T-07) | Held-out and compositional tests | Sealed acceptance suite |
| Silent test weakening | GPT-5 cheats on 54% of contradictory tasks; an abort tool cuts it to 9% (corpus T-01) | Protected test paths; assertion diff | Harness-owned oracle |
| Vacuous green | 9.6% of AI tests were useful checks; `cargo test <filter>` exits 0 on no match (corpus T-04) | Collection count; authoritative exit status | Nonzero-collection and exit-status predicates |
| Copy-paste duplication | Copy/pasted lines 8.3%→12.3%; refactoring 25%→<10%, 2021–2024 [22] | Clone detection; call density | Retrieve the existing helper before writing |
| Speculative abstraction | 4× code size with no added functionality (corpus C-03) | One-implementation interfaces; single-caller wrappers | Second-caller rule; reviewer may return CLEAN |
| Ignored conventions | Names matched developer choice 16.2%; context files add >20% cost, no general gain (corpus C-07) | fmt/lint; glossary | Deterministic fmt and clippy; short context file |
| Scope creep / giant diff | 39.9% of agentic PRs multi-purpose vs 12.2% human (corpus C-04); non-merged PRs are larger and often fail CI [5] | Diff budget; path allowlist | Scope as an explicit object |
| Comment restatement | Narrative comments ~96% of detected smell instances (corpus C-08) | Comment/AST entailment | Comment policy; advisory detector |
| Error masking | Empty or broad catches; error-masking constructs +47% (corpus C-02) | Scan `catch {}`, `let _ =`, `unwrap_or_default` | Propagation tests; typed errors |
| Non-determinism | 829 problems: 75.76%/51.00%/47.56% produced no identical output; temperature 0 is not deterministic [4] | Repeat runs; flake tracking | Record model/harness; rerun gates |

Two cautions: the numbers are model-, task-, and date-specific
(`Kepik corpus: SLOP-SYMPTOMS.md` §4.2), and most rows are two-sided: abstraction can be
under-done, and review can overcorrect (corpus K11, K15).

## Agent-specific failures

**Merge outcomes are a bad metric.** Of 11,048 closed agentic PRs (9,799 human-reviewed),
only 35.7% of rejections were clear agent failures; 31.2% were workflow constraints and
33.1% left no observable rationale. Among merged PRs, 15.4% needed reviewer feedback or
direct commits [7]. So "46.41% of agent fixes are rejected" [8] is not a failure rate; it
mixes agent error, process mismatch, and unrecorded decisions.

**What failure looks like at scale.** Ehsani et al. studied 33k agent-authored PRs from five
agents: not-merged PRs involve larger changes, more files, and CI failures, and rejections
include duplicate PRs, unwanted features, and misalignment [5]. The AIDev dataset shows the
population — 932,791 agentic PRs across 116,211 repositories [6].

**Why fixes get rejected.** A study of 306 non-merged PRs found 14 reasons in four categories:
incorrect or incomplete implementation, CI/test failure, no implementation at all, and low
priority [8]. Its recommendations are cheap: hint the intended approach, state forbidden
approaches, and say how to validate through CI.

**Editing unrelated files, rewriting instead of editing.** Corpus C-04 documents 39.9%
multi-purpose agentic PRs against 12.2% for humans; C-05 documents deletion avoidance (73.7%
of edits grow the file, 10.4% shrink it); I-07 documents over-compliance rewriting up to 31×
the original codebase. The controls are a path allowlist, a diff budget, and an
additions/deletions ratio.

**Breaking working code.** Corpus R-06: a randomly chosen Llama 4 run breaks a previously
passing test with probability 40%; supplying external FAIL_TO_PASS tests cuts accepted
patches carrying a silent regression from 18.8% to 4.8%. Regression detection is an
infrastructure property.

**Declaring success without evidence.** `Kepik corpus: SLOP-SYMPTOMS.md §1.4 M-09` is the
best-evidenced symptom: 35 of 101 "tests pass" claims were untrue, 73% of test runs were
piped through `tail`/`head`, and premature success claims were 22.58% of 20,574 episodes.

**The productivity surprise.** METR's RCT — 16 experienced developers, 246 tasks in mature
repositories — found that developers forecast a 24% speedup, believed afterwards they had
gained 20%, and were measured 19% slower [9]. One setting, but enough to disqualify
self-reported speed.

## Interventions with evidence

The corpus already settles the core: sealed acceptance with a legitimate abort (G1), evidence
binding and protected test/CI paths (G2), an executable definition of done (G3),
mutation/property tests and bounded judges (G4). It also rejects exhortation, self-critique
without external feedback, giant rule lists, persona prompts, coverage-as-adequacy, and
review maximalism (`Kepik corpus: HARNESS-MITIGATIONS.md` §4).

New or stronger measurements:

- **Tests as input help; tests as output by the same agent do not.** Supplying tests with the
  problem improves MBPP/HumanEval success [14]. But tests generated after faulty code detect
  faults at 14% versus 25% when generated independently (corpus T-07), and agents that wrote
  tests scored 65.3% versus 66.2% (corpus M-10). The useful artifact is an independent
  oracle, not a red-green ritual.
- **Execution feedback works when the feedback is real.** Reflexion reached 91% versus 80%
  pass@1 on HumanEval using execution feedback [11]. Function-level and dated, but the
  mechanism matches corpus R-02: correction needs a discriminating signal.
- **Interface design has a large measured effect.** SWE-agent solved 12.5% of SWE-bench
  against a 3.8% prior best, attributed to its agent-computer interface — file viewer, edit
  commands, guardrails [12]. Reading and navigation affordances are a quality surface.
- **Structure beats free-form agency at equal capability.** Agentless reached 32.00% on
  SWE-bench Lite at $0.70 with localization, repair, and validation as fixed phases [13].
- **Trained critics help triage but hallucinate.** CriticGPT critiques were preferred over
  human critiques in 63% of cases and caught more bugs than paid contractors, but produced
  hallucinated bugs; human-plus-critic teams caught similar numbers with fewer
  hallucinations [10]. Critique is a triage layer, never the oracle.

Implemented in Kepik (`Kepik corpus: IMPLEMENTATION-STATUS.md`): `CompletionHonestyGate` (QB)
is wired into the default completion path, downgrades unsupported claims at zero extra
requests, and is covered by 9 tests; `no_progress_detector` ends repeated identical effects
(8→3 requests in the fixture); `craft_advisory_checks` (QD) is advisory-only with 0 false
positives on calibrated modules; the `ChangeSet`/`CheckReceipt` substrate (QA) is read-only.
Open: the blocking `CheckRunner` gate, holdout governance, and the mutation gate.

## What maintainers call slop

The policies converge on process, not bans. curl's confirmed-vulnerability rate on
incoming reports fell from above 15% to below 5% during 2025; it ended its bug bounty on
31 January 2026 and now bans and publicly ridicules AI-slop submissions [17]. NetBSD treats
LLM-generated code as "presumed to be tainted" and forbids committing it without prior
written approval by core [18]. Ghostty requires disclosure, requires that "the
human-in-the-loop must fully understand all code", and keeps a public denouncement list for
bad AI drivers [19]. LLVM requires a human in the loop, an `Assisted-by:` trailer, and
human-written PR descriptions; passing maintainer feedback to an AI "doesn't help anyone
grow" [20]. Across 1,000 popular repositories, 118 AI policies exist: 78% allow AI-assisted
contributions, 22% discourage them, 51% require disclosure, 74% require a human in the loop
[21].

## Rust specifics

Rust is where "it compiles" is unusually weak evidence: the compiler catches memory and
thread-safety errors, not logic, and several model habits satisfy it while being
design-wrong.

- **`unwrap`/`expect` in library code.** Clippy's `unwrap_used` and `expect_used` are
  `restriction` lints, Allow by default because unwrap is sometimes right; the lint text
  recommends handling `None`/`Err` or propagating with `?` [24]. Library crates should deny
  `clippy::unwrap_used`, allowing it at proven-infallible sites; tests may keep it.
- **Cloning to satisfy the borrow checker.** C-CALLER-CONTROL: take ownership only when
  needed, borrow otherwise; cloning inside a function to dodge the borrow checker is the
  named anti-pattern [23]. `needless_pass_by_value` flags ownership that forces callers to
  clone; `redundant_clone` flags clones dropped unused [24]. Treat every new `.clone()` as a
  design question.
- **`Arc<Mutex<T>>` as a default escape hatch.** `arc_with_non_send_sync` (suspicious, since
  1.72) fires when `Arc` wraps a `!Send`/`!Sync` type: make `T` `Send + Sync` or use `Rc`
  [24]. In an async daemon, holding a `std::sync::Mutex` across `.await` is a hazard; most
  state should be owned by one task and passed by message.
- **Error types that erase context.** C-GOOD-ERR: public error types implement
  `std::error::Error`, are `Send + Sync + 'static`, and never `()` [23]. `anyhow` is framed
  for applications and its value is context [25]; public library APIs should expose typed
  errors. `map_err(|_|`, `unwrap_or_default`, and `let _ =` are where context dies.
- **Ignoring clippy.** Lint levels are `allow`/`warn`/`deny`/`forbid` [26]; only `-D warnings`
  in a gate enforces anything. "Run clippy" in `AGENTS.md` is a non-deterministic instruction
  (`Kepik corpus: SLOP-SYMPTOMS.md §5 K3`).

## Design implications for Kepik

1. **Completion stays a harness state.** The new evidence (35/101 false claims, 73% piped
   runs, S7 at 22.58%) argues against relaxing the QB gate for "simple" turns.
2. **Measure review interventions, not merge rate.** Count turns where a human corrected a
   claim, reopened a change, or supplied a missing check [7].
3. **Critique is triage.** CriticGPT's hallucinated bugs are why a model reviewer must never
   be the acceptance oracle; keep review advisory, scoped, and allowed to return CLEAN
   (`Kepik corpus: SLOP-SYMPTOMS.md §5 K11`).
4. **Rust gates belong in CI, not prose.**
   `cargo clippy --workspace --all-targets -- -D warnings` plus `deny(unwrap_used)` in library
   crates; treat new `.clone()`, `Arc<Mutex<_>>`, and `#[allow]` as review signals, not hard
   failures, until measured (`Kepik corpus: SLOP-SYMPTOMS.md` §4.2).
5. **Do not claim productivity.** METR's +19% is one RCT, but enough to make "faster with AI"
   unverified; claim verified completion, not speed.

## References

1. Spracklen et al. *We Have a Package for You! A Comprehensive Analysis of Package Hallucinations by Code Generating LLMs.* arXiv 2406.10279, 2024. https://arxiv.org/abs/2406.10279
2. Pearce et al. *Asleep at the Keyboard? Assessing the Security of GitHub Copilot's Code Contributions.* IEEE S&P, 2022; arXiv 2108.09293. https://arxiv.org/abs/2108.09293
3. Liu et al. *Is Your Code Generated by ChatGPT Really Correct?* (EvalPlus). arXiv 2305.01210, 2023. https://arxiv.org/abs/2305.01210
4. Oat & Malik. *An Empirical Study of the Non-determinism of ChatGPT in Code Generation.* arXiv 2308.02828, 2023. https://arxiv.org/abs/2308.02828
5. Ehsani et al. *Where Do AI Coding Agents Fail? An Empirical Study of Failed Agentic Pull Requests in GitHub.* MSR 2026; arXiv 2601.15195. https://arxiv.org/abs/2601.15195
6. Li, Zhang & Hassan. *AIDev: Studying AI Coding Agents on GitHub.* arXiv 2602.09185, 2026. https://arxiv.org/abs/2602.09185
7. Peralta, Hoshi & Washizaki. *Why Are Agentic Pull Requests Merged or Rejected?* arXiv 2605.22534, 2026. https://arxiv.org/abs/2605.22534
8. Abujadallah, Arabat & Sayagh. *Understanding the Rejection of Fixes Generated by Agentic Pull Requests.* arXiv 2606.13468, 2026. https://arxiv.org/abs/2606.13468
9. Becker et al. (METR). *Measuring the Impact of Early-2025 AI on Experienced Open-Source Developer Productivity.* arXiv 2507.09089, 2025. https://arxiv.org/abs/2507.09089
10. McAleese et al. (OpenAI). *LLM Critics Help Catch LLM Bugs.* arXiv 2407.00215, 2024. https://arxiv.org/abs/2407.00215
11. Shinn et al. *Reflexion: Language Agents with Verbal Reinforcement Learning.* arXiv 2303.11366, 2023. https://arxiv.org/abs/2303.11366
12. Yang et al. *SWE-agent: Agent-Computer Interfaces Enable Automated Software Engineering.* arXiv 2405.15793, 2024. https://arxiv.org/abs/2405.15793
13. Xia et al. *Agentless: Demystifying LLM-based Software Engineering Agents.* arXiv 2407.01489, 2024. https://arxiv.org/abs/2407.01489
14. Mathews & Nagappan. *Test-Driven Development for Code Generation.* arXiv 2402.13521, 2024. https://arxiv.org/abs/2402.13521
15. Liu et al. *Revisiting Chain-of-Thought in Code Generation.* ICML 2025, PMLR 267. https://proceedings.mlr.press/v267/liu25ah.html
16. Shi et al. *Large Language Models Can Be Easily Distracted by Irrelevant Context.* arXiv 2302.00093, 2023. https://arxiv.org/abs/2302.00093
17. Stenberg. *The end of the curl bug-bounty.* 26 Jan 2026. https://daniel.haxx.se/blog/2026/01/26/the-end-of-the-curl-bug-bounty/
18. NetBSD. *Commit Guidelines.* https://www.netbsd.org/developers/commit-guidelines.html
19. Ghostty. *AI Usage Policy.* https://github.com/ghostty-org/ghostty/blob/main/AI_POLICY.md
20. LLVM. *AI Tool Use Policy.* https://llvm.org/docs/AIToolPolicy.html
21. Hora & Robbes. *AI Policy, Disclosure, and Human in the Loop.* arXiv 2605.16706, 2026. https://arxiv.org/abs/2605.16706
22. GitClear. *AI Copilot Code Quality: 2025 Look Back at 12 Months of Data.* 2025. https://www.gitclear.com/ai_assistant_code_quality_2025_research
23. Rust API Guidelines. C-GOOD-ERR, C-CALLER-CONTROL. https://rust-lang.github.io/api-guidelines/interoperability.html and https://rust-lang.github.io/api-guidelines/flexibility.html
24. Clippy lint index: `unwrap_used`, `expect_used`, `arc_with_non_send_sync`, `needless_pass_by_value`, `redundant_clone`. https://rust-lang.github.io/rust-clippy/master/index.html
25. anyhow. *Crate documentation.* https://docs.rs/anyhow/latest/anyhow/
26. rustc. *Lint levels.* https://doc.rust-lang.org/rustc/lints/levels.html

Internal corpus: `docs/research/slop/SLOP-SYMPTOMS.md`, `HARNESS-MITIGATIONS.md`,
`IMPLEMENTATION-STATUS.md`.

## Agent rules

Deliberately absent: "think step by step" for code, 50-rule prompts, and persona framing. A
2025 ICML study found reason-then-code did not help; code-then-explanation gained 9.86%
relative [15]. Rule lists degrade at density (corpus I-01, H-03), irrelevant context degrades
accuracy [16], and personas are null for objective tasks
(`Kepik corpus: HARNESS-MITIGATIONS.md` §4).

| Level | Rule | Source |
|---|---|---|
| MUST | No completion claim without a fresh, digest-bound receipt from the final tree | corpus M-09, QB status |
| MUST | Tests, CI config, and gate definitions are protected paths; edits are review events | corpus T-01, G2 |
| MUST | Every acceptance test must have failed once and must fail on a hardcoded implementation | corpus G2 |
| MUST | A new dependency requires a registry check and explicit approval | [1], corpus R-04 |
| MUST | `cargo clippy --workspace --all-targets -- -D warnings` is a gate, not advice | [24], [26], corpus K3 |
| MUST | Library crates deny `clippy::unwrap_used`; allow only at proven-infallible sites | [24] |
| MUST | Public error types implement `std::error::Error + Send + Sync + 'static`; never `()` | [23] |
| SHOULD | Scope is explicit: allowed paths, diff budget, unchanged-behavior list | corpus C-04; [5] |
| SHOULD | Read before editing; first tool call is a read/search for non-trivial tasks | [12], corpus R-01 |
| SHOULD | Search for an existing helper first; no abstraction without a second caller | corpus C-02, C-03 |
| SHOULD | Run the check after the last edit; report the command, not a summary of it | corpus M-09 |
| SHOULD | Treat a model critique as triage with a CLEAN outcome; never as the oracle | [10], `Kepik corpus: SLOP-SYMPTOMS.md` §5 K11 |
| COULD | Flag new `.clone()`, `Arc<Mutex<_>>`, `#[allow]`, and `map_err(\|_\|` as review-prioritization features | [24], [25] |
| COULD | Repeat a gate once to expose non-determinism; track flake rate per check | [4] |
