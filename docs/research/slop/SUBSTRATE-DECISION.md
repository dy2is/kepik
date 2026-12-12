# Quality substrate decision (2026-12-05)

## Question

The remediation plan assumes a Phase 2 quality substrate (`quality/change.rs`,
`quality/check.rs`, `quality/tier.rs`, `quality/verdict.rs`,
`engine/quality_gate.rs`, `ChangeSet`, `CheckRunner`, `TIER_SPECS`,
`classify_diff`, `PathClass`). This branch has none of it. A candidate tree on
the external qualification drive does have it and passed a sealed gate. Should
this branch merge that tree, port the substrate selectively, or rebuild it?

## Evidence

- Candidate: `integration-lane1-sealed-trust.20261204/candidate`.
- Its sealed gate passed on the integrated wave 3 tree
  (`814c0d01…`): fmt, strict clippy, serialized workspace tests
  (**4 858 passed, 0 failed**), release, and tree/input verification.
- The candidate is not an ancestor of this branch: the commit and tree objects
  are absent from this repository. It was built on a different lineage with
  roughly 1 350 more tests and unrelated lanes (Lane 0, other features).
- Quality module size: 5 855 lines across 10 files, plus
  `engine/quality_gate.rs` (1 814 lines) and `quality/check/tests.rs`
  (1 311 lines).
- Dependency check against this branch:
  - present: `journal_port`, `settled_mutation`, `builtin_descriptor`,
    `ToolEffect`, `redact_tool_text`, sandbox and process supervisor;
  - absent: `QUALITY_KIND_PREFIX` in `kern-types`, `spawn_check_plan`
    (the current process supervisor offers `spawn_shell`/`run_shell` instead).

## Decision

**Port selectively; do not merge the tree; do not rebuild the same semantics
from scratch.**

Merging the candidate tree would import unrelated lanes and discard this
branch's Phase A/B work and tests. Rebuilding from scratch would duplicate a
gate-passed implementation and contradict the plan's rule against a parallel
`ChangeSet`/`CheckRunner`. A selective port keeps the candidate as the
behavioral oracle while adapting only the seams this branch actually has.

## Port order and acceptance

1. **Pure types** — `schema.rs`, `tier.rs`, `verdict.rs`, `row.rs`,
   `change.rs`, `classify.rs`, `config.rs`, `mod.rs`.
   Acceptance: module compiles; the candidate's unit tests for these files
   pass unchanged where they only use serde/collections; `QUALITY_KIND_PREFIX`
   is added to `kern-types` only if the schema requires it.
2. **Check runner** — `check.rs` and `check/tests.rs`.
   Acceptance: the runner uses the current `ProcessSupervisor` seam
   (`spawn_shell`/`run_shell`) instead of the candidate-only
   `spawn_check_plan`; collected/executed counts and vacuous-green refusal are
   covered by tests; unavailable checks are `Unverified`, never `Pass`.
3. **Engine gate** — `engine/quality_gate.rs` adapted to this engine's
   `journal_port` and completion path.
   Acceptance: default OFF; a golden-transcript test shows the off path is
   behaviorally equivalent; the gate never writes a verdict the model can
   author.
4. **Integration** — port the quality-specific tests, then add current-branch
   end-to-end tests for: no-effects turn, read-only turn, mutating turn with a
   receipt, stale receipt after a later mutation, and an honest blocked exit.
   Acceptance: full workspace suite, strict clippy, fmt, release build; every
   new mechanism registered with an owner, negative control, cost, and removal
   condition.

## Explicit non-goals

- Do not import unrelated candidate lanes, docs, or binaries.
- Do not change the default effects or authority posture.
- Do not claim the candidate's 4 858-test result as evidence for this branch.
- Do not build a second `ChangeSet`, `CheckRunner`, tier table, or receipt
  store.
- Do not treat the same-uid journal as a trust boundary; KA7's capability test
  and out-of-band audit still apply.

## Open risk

The candidate's engine seam may have drifted from this branch's engine. The
port must confirm every name and call site against this tree first; a mismatch
is a small adapter, not a redesign. The sealed gate result remains external
evidence until this branch reproduces the quality tests and the full suite.
