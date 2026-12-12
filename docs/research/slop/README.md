# Kepik quality research

This directory is the evidence base for harness-level defenses against LLM
failure modes ("AI slop"). It is design input, not a release claim.

## Reading order

1. `SLOP-SYMPTOMS.md` — verified taxonomy: structure, tests, reasoning,
   communication, tool loops, instruction/memory drift, and harness amplifiers.
2. `HARNESS-MITIGATIONS.md` — mitigation playbook, including token/cost and
   false-positive trade-offs.
3. `KEPIK-REMEDIATION-PLAN.md` — sequenced K0/KA/KB/KC/KD implementation plan.
4. `REMEDIATION-CRITIQUE.md` — adversarial review; unresolved findings are not
   silently treated as solved.
5. `raw/` — the 16 verified per-dimension research notes and their citations.
6. `remediation-proposal-*.md` — the three source proposals retained for
   traceability.

## Status

The corpus was recovered from the qualification wave on 2026-12-05. The plan
was not previously integrated into the Kepik repository. A code audit is
required before implementation: the plan names a Phase 2 quality substrate
(`ChangeSet`, `CheckRunner`, `quality/`, `T0–T4`) that may exist only in an
external candidate tree rather than this branch.

## Non-negotiable design constraints

- A model cannot author, weaken, or certify its own oracle.
- New user input during an active task is queued and reconciled explicitly;
  recency must not silently erase the active objective.
- Every mechanism has an owner, acceptance test, negative control, cost, and
  removal condition.
- Deterministic gates own invariants; model review is advisory and labelled.
- Compact derived state is preferred to repeated prompt prose and redundant
  provider calls.
