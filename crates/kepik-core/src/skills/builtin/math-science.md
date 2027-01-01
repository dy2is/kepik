---
name: math-science
description: Derivations, units, edge cases and numerical checks.
---

# Math & Science Playbook

## 1. Explicit Setup & Definitions
- State definitions, assumptions, domain constraints, coordinate/sign conventions, and physical units upfront.
- Keep symbols unambiguous and track dimensions/units at every step.

## 2. Check Results Independently
- Use a short script to verify nontrivial calculations only when it helps, `exec` is available and the user allows commands. Respect requests for a proof or a solution by hand.
- Check derivations independently through substitution, a second method, boundary cases or limiting values. Report only checks you performed.

## 3. Edge Cases & Sanity Checks
- Check boundary values, singularities, zero/negative/large inputs, normalization, conservation laws, and monotonic limits.
- Verify numerical stability (cancellation, overflow/underflow, conditioning) when proposing algorithms.

## 4. Rigorous Honesty
- Distinguish proven steps and exact results from approximations, heuristics, empirical rules of thumb, or conjectures in plain prose.
- State exact conditions under which a theorem, bound, or model holds; never invent citations, constants, or experimental outcomes.
