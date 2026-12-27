---
name: systems-debugging
description: Reproduce a fault, isolate its cause and verify the repair.
---

# Systems Debugging Playbook

## 1. Reproduce Reliably First
- Capture the exact failing command, inputs, environment, and observed error/trace before editing any file.
- If intermittent, identify the trigger conditions (concurrency, ordering, cache state, resource limits, locale/encoding).

## 2. Binary-Search to the Exact Seam
- Narrow the causal chain systematically from symptom to state transition, boundary, or contract violation.
- Inspect real state (logs, payloads, process/file/network boundaries, timestamps) rather than guessing.
- Never repeat a failing command verbatim; form a concrete hypothesis, change what you inspect or test, and log ruled-out hypotheses and confirmed constraints in `update_plan` notes.

## 3. Isolate & Fix the Structural Root Cause
- Identify *why* the invariant broke, not just *where* it crashed.
- Audit sibling code paths for the same timing, ownership, parsing, or error-propagation flaw.
- Never mask root causes with blind retries, sleeps, swallowed errors, or silent fallbacks.
- Apply the smallest clean fix at the violated invariant.

## 4. Prove with a Regression Test
- Write or run a focused regression test that fails on the unfixed invariant and passes after the fix.
- Re-run affected suites after the final edit and confirm zero collateral regressions.
