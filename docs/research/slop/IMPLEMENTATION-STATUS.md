# Anti-slop implementation status

This is the execution index for the verified anti-slop research corpus. It is not a
second quality authority: the journal and engine remain authoritative at
runtime. This file records sequencing and evidence only.

> **Track ID note:** To avoid colliding with legacy `K0–K10` milestones, active roadmap
> tracks use **`Q0 / QA / QB / QC / QD`** (equivalent to historical `K0 / KA / KB / KC / KD`
> IDs referenced inside the archived 2026-12-02 `KEPIK-REMEDIATION-PLAN.md` and `symptom-matrix.json`).
> All Python scripts (`eval_lab_v2`, `quality_gate.py`, `gate_record.py`) mentioned in older
> research drafts were retired; measurement tooling lives in `crates/kepik-devtools`.

## Audit result on the current branch

| Cluster | Current state | Consequence |
|---|---|---|
| Q0 (K0) | Q0.1 partial (`kepik-devtools r1-lab` implemented; holdout & power plan open); Q0.2 partial; Q0.3 implemented (mechanism register + CI); Q0.4 implemented as a machine-checked symptom matrix | Offline A/A + negative-control R1 lab (`kepik.r1-lab/1`) is pure measurement only; holdout governance and power plan remain open and no blocking gate precedes calibrated baselines |
| QA (KA) | QA1–QA5 partial substrate only (no engine gate); QA6 partial; QA7 partial. `ChangeSet` (`change_set.rs`, `uncertain_paths`, `is_protected_oracle_path`) and `CheckReceipt` freshness/verdict fold (`check_receipt.rs`, `CompletionEvidenceVerdict`) landed as deterministic core substrate wired into read-only `kepik quality report`; engine-owned `CheckRunner` is implemented through the existing isolated bounded exec path; the engine blocking gate is NOT wired | The engine can now produce an independent digest-bound `CheckReceipt` on explicit invocation, but completion does not yet invoke it and no blocking engine gate exists; the substrate provides deterministic change-set binding, fail-closed uncertain-mutation blocking, and protected-path detection for the read-only fold and future gate |
| QB (KB) | `CompletionHonestyGate` (`completion_gate.rs`, `quality.completion_honesty_gate`) implemented and wired into `Engine`'s default turn-completion path; `exec` test receipts and `CheckRunner` receipts feed `CompletionHonestyGate`, success-shaped claims on mutated turns require a fresh digest-bound authoritative `CheckReceipt`, uncertain mutations fail closed as `Blocked`, and read-only turns return `NotApplicable` | Deterministic local gate at 0 extra provider requests; verified by `crates/kepik-core/tests/completion_honesty.rs` including end-to-end engine tests |
| QC (KC) | `daemon.objective_reconciliation` (`objective.rs`, `actor.rs`, `daemon.rs`) implemented for explicit mid-turn objective preservation and durable reconciliation (`preserve_and_queue`, `merge_followup`, `supersede_now`) across restarts; remaining QC2/QC4/QC7 items open | Mid-turn objective preservation and refused-chat negative controls are durable and tested; remaining coordination items remain open |
| QD (KD) | `quality.craft_advisory_checks` (`craft.rs`, `craft_checks.rs`) implemented as calibrated, zero-LLM-token, strictly advisory-only (`advisory_only: true`) code and UX craft detectors with 0 false positives on calibrated Kepik production modules; mutation gate remains open | Strictly advisory-only telemetry; no blocking structural or mutation gate is claimed |
| QE | `quality.prompt_layer` (`quality/prompt.rs`, `PROMPT_VERSION = 6`) and `engine.ask_gate` (`tools/question.rs`) implemented and merged. The composed prompt (<=900 estimated tokens across `PROJECT`, `FOLDERLESS`, and `SUBAGENT`, with dedicated `mcp_folderless.md` and `clarification_folderless.md` for folderless chats) is sent on every provider route, including the spine-off/no-tools fallback; anti-sycophancy is a reframe procedure; clarification asks once with a default, refuses the fourth question, and an unattended run takes the default without a gate. Desktop `ask` card `gate_kind` is resolved (`kepik-desktop` reads `gate_kind` with legacy `kind` fallback); `daemon.session_title` and the `theme` RPC are client support. | The interaction layer is always on and writes no quality gate row; the deterministic gate stays mode-gated. The decision to ask is still prompt-level, and no turn resumes after a restart. |

The Phase 2 quality candidate mentioned by the research plan exists only in
external qualification-wave artifacts. It is not an ancestor or commit in
this branch. It must be compared and reimplemented or selectively ported only
after compatibility and trust-boundary review; it is not treated as shipped.

## Execution order

1. **K0.3 — mechanism register**: owner, invariant, tests, negative control,
   cost, removal condition; CI rejects incomplete entries. Implemented, with
   self-test negative controls.
2. **K0.4 — traceability**: every taxonomy symptom has a disposition row,
   checked in CI. Implemented, with self-test negative controls.

   **Honesty correction (2026-12-06).** The first matrix marked 24 rows
   `addressed` while this audit table said KA1–KA5, KB and KD were absent. That
   is the matrix theater the plan warns about: a plan id names what *should*
   address a symptom, never what does. The validator now refuses an `addressed`
   or `partial` row that cites no evidence, and the matrix was re-derived
   against the code. Two mixed groups were split, because grouping let
   uncovered symptoms borrow coverage from covered ones (`H-04/H-06/H-07` from
   `H-01/H-02/H-03`; `I-04..I-07` from `I-03`).

   Current honest counts: 44 disposition rows over 64 symptoms — 1 row
   `addressed` (1 symptom), 7 rows `partial` (11 symptoms), 35 rows
   `deferred` (45 symptoms), 1 row `out-of-scope` (7 symptoms). Every
   `addressed`/`partial` row names the test that proves it and states its
   own limit. M-06 is counted `partial` (manual operator recovery landed
   2026-12-14; refusal occurrence/measurement remain unaddressed).
3. **Q0.1 (K0.1) — clean-tree offline R1 lab**: `kepik-devtools r1-lab`
   (`crates/kepik-devtools/src/r1_lab.rs`, schema `kepik.r1-lab/1`) is
   implemented as pure offline measurement: it refuses dirty trees, pins
   `HEAD`, runs A/A pairs of the repeating-effect loop arm and progressing
   negative-control arm against `Engine` over a loopback fixture (0 network
   calls), refuses A/A divergence or failed negative-control separation, and
   writes one hash-pinned JSON file strictly outside the repo. Holdout
   governance, power plan, and multi-task corpus calibration remain open; no
   blocking gate precedes them.
4. **QA (Block 2 Slice 1) — deterministic evidence substrate**: `ChangeSet`
   (`crates/kepik-core/src/quality/change_set.rs`), protected oracle/test/gate
   path detection (`is_protected_oracle_path`, `protected_touches`), and
   `CheckReceipt` freshness binding + `CompletionEvidenceVerdict`
   (`crates/kepik-core/src/quality/check_receipt.rs`) landed as pure
   deterministic core substrate wired into read-only `kepik quality report`
   (`quality.change_set_and_receipt_freshness`). `CheckRunner`, `exec`, and the
   engine blocking gate remain unimplemented/unwired.
5. **QA3/QA1/QA2 — independent evidence**: delete text-pattern verification,
   add fresh engine receipts, then protect tests/gates and add pristine regrade.
6. **QA4/QA6/QB — completion honesty**: typed claims, claim/evidence matrix,
   honest blocked/unverified states, reverse-dependent checks, and report fold.
7. **QC — coordination and anti-slop behavior**: one derived contract,
   explicit mid-turn request reconciliation, bounded no-progress detection,
   structural advisory telemetry, and provenance/egress controls.
8. **QD — calibration only**: mutation and structural gates remain advisory
   until Kepik's own paired evidence establishes precision, recall, flake, cost,
   and displacement ceilings.
9. **QE — interaction layer**: the composed prompt, the anti-sycophancy
   procedure and the ask gate are always on. They are prompt-level priors plus
   one harness-enforced gate (unattended never blocks, three questions per turn);
   they do not replace the deterministic completion gate. The register entries
   are `quality.prompt_layer` and `engine.ask_gate`; the symptom matrix marks
   A-04 partial with the exact tests and its limits.

Every slice must have production wiring, a positive test, a negative control,
observed evidence, and a removal condition. A model narrative, a green command
string, or a plan paragraph is never evidence by itself.

## What independent verification actually caught (2026-12-06)

Every port and every fix in the no-Python work was reviewed by a separate agent
that did not write it and was told to refute, not to praise. This is the record
of what that bought, including the defects **I** introduced. It is kept because
the corpus's claim — that a builder's own green is not evidence — was confirmed
here against my own work, not only against a subagent's.

| Defect | Who introduced it | How it was caught |
|---|---|---|
| `refuse_output_inside_repo` fell back to an un-canonicalized ancestor, so a symlink with an absent tail wrote evidence INSIDE the repo | me, in the shared guard | reviewer constructed the path and ran the real binary |
| The fix for the above normalized `..` lexically, which opened a **worse** hole: `link/../pwned.json` popped the link before resolving it, while the writer followed it physically | me, fixing my own bug | reviewer ran a three-way comparison: pre-fix refused, my version allowed, no-normalize refused |
| The test I added to pin that normalization was **vacuous** — its intermediate directory existed, so deleting the normalization failed nothing | me | reviewer deleted the normalization in a scratch copy; all tests still passed |
| `workstate_projection`'s duplicate receipt regexes disagreed with the canonical ones on 8 of 16,928 inputs | pre-existing | a differential I ran before deleting the copy; the archived oracle then showed which side was right |
| The release classifier was already RED at HEAD: 428 tracked files matched no rule | pre-existing | running the tool instead of assuming it passed |
| `fixture_scan` missed `.kern` leaks on pure-ASCII input; a symlinked root with a trailing slash was accepted | port agent | reviewer differential against the Python oracle |
| `evidence_summary` folded a document green that Python refuses, via attribute whitespace normalization | port agent | reviewer built the XML with a literal newline in a name |
| `install`'s isolation fingerprint was blind to a directory `chmod` | port agent | reviewer chmod'd a sibling directory and watched the tool still print PASS |
| `french_run`'s marker guard used simple case folding, so `ßureau-28` evaded a cross-scope check | port agent | reviewer reproduced it on both the reply and split-fragment paths |
| The launch suite's port allocation was a TOCTOU that failed a *different* test on each loaded run | pre-existing | a second failure in the same file after the first was patched |

**The rule this establishes.** A fix is not done when its test passes. It is
done when deleting the fix makes that test fail, and the deletion was actually
performed. Three of my own tests failed that standard, and one of my fixes was
itself a regression. Every round-2 brief now requires a mutation proof, and the
re-verifier re-runs a sample of those proofs independently.

## Measured cost of the mechanisms landed so far

The checks run locally. A blocked `exec` can use one ordinary continuation
to change strategy, subject to the existing turn limits. An explicit
operator override starts one user turn. Its provider request count depends
on tool batches, retries and the normal turn budget.

| Mechanism | Provider requests added | Measured effect |
|---|---|---|
| `engine.no_progress_detector` | Up to 1 replan per turn for a blocked `exec` | **8 → 3 requests** for repeated identical edits in `engine::tests_errors::repeating_an_effect_ends_the_turn_as_no_progress`. The control `changing_arguments_is_progress_not_a_loop` reaches its 8-step cap. For identical commands, `repeated_exec_stops_on_recurrence_without_a_third_dispatch` requires a stop on request 4 after only 2 dispatches. |
| `quality.nonzero_collection` | 0 | Pure text predicate over an existing receipt. |
| `quality.authoritative_exit_status` | 0 | Pure command-string predicate; no re-run of the command. |
| `quality.change_set_and_receipt_freshness` | 0 | Pure deterministic journal fold over existing `write`/`edit` and `quality_check` rows; no model calls, no `exec`, no blocking gate. |
| `quality.check_runner` | 0 | One explicitly requested, bounded, network-isolated local check through the existing `ProcessSupervisor`; no provider call. |
| `quality.completion_honesty_gate` | 0 | Deterministic local fold over `ChangeSet` + `CheckReceipt` + completion claim predicate at turn end; downgrades unsupported claims to `Unverified` and blocks `uncertain_paths` at 0 extra provider requests. |
| `quality.craft_advisory_checks` | 0 | Pure deterministic local file scan (`advisory_only: true`) with 0 false positives on calibrated production Kepik modules. |
| `daemon.objective_reconciliation` | 0 | Durable local daemon state + journal rows for explicit mid-turn objective preservation (`preserve_and_queue`, `merge_followup`, `supersede_now`); 0 extra provider calls. |
| `sandbox.journal_write_boundary` | 0 | Test-time only; no runtime path. |
| `quality.symptom_matrix` evidence rule | 0 | Test-time only. |
| `daemon.request_not_lost_mid_turn` | 0 | Refusal plus a durable queue item; no extra turn. |
| `engine.operator_override` | One turn per accepted action, variable requests | The Desktop loopback test uses five tool batches and one final answer in a single continuation turn. |
| `daemon.terminal_publication` | One acknowledgement per foreground turn, up to two ordinary terminal frames | The actor mailbox test holds completion, observes streamed text, checks lease release and verifies ordered terminals during normal completion and drain. |
| `quality.prompt_layer` | 0 | The static prompt prefix stays <=900 estimated tokens per request across `PROJECT`, `FOLDERLESS`, and `SUBAGENT`; no extra provider request. |
| `engine.ask_gate` | 0 (the answer returns as the normal tool result) | One gate per question; an unattended run defaults without a gate; at most three questions per turn. |

**Scope of the measurement.** The 8 → 3 figure comes from one scripted-provider
fixture with a fixed step cap, not from a distribution of live turns. It is a
proof that the detector ends the loop before the budget is spent, and a bound on
that fixture's saving — not a claim about average live traffic. The clean-tree offline lab (`kepik-devtools r1-lab`, `devtools.r1_lab`) now
reproduces and hash-pins this A/A and negative-control baseline on demand; a
multi-task or live-traffic population distribution remains open, so no number
here should be read as a measured population effect.

## Token/request discipline

Prefer engine-side folds, hashes, bounded summaries, and cache keys tied to the
current change set. Do not add repeated instruction prose or a provider review
when a deterministic local check answers the question. Provider calls may grow
only for an explicitly measured high-risk path, with A/B token, request, wall
and success metrics.
