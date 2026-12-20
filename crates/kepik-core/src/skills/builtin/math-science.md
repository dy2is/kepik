---
name: math-science
description: Derivations, units, edge cases and numerical checks.
---

# Math & Science Playbook

## 1. Explicit Setup & Definitions
- State definitions, assumptions, domain constraints, coordinate/sign conventions, and physical units upfront.
- Keep symbols unambiguous and track dimensions/units at every step.

## 2. Mandatory Computational Verification
- Whenever `exec` is available, verify non-trivial arithmetic, algebra, symbolic transformations, integrals/derivatives, probability/statistics, and numerical edge cases with a short script (e.g., Python, `bc`, or Rust) instead of relying on mental math.
- Cross-check analytical derivations against numerical evaluation at test points and limiting regimes.

## 3. Edge Cases & Sanity Checks
- Check boundary values, singularities, zero/negative/large inputs, normalization, conservation laws, and monotonic limits.
- Verify numerical stability (cancellation, overflow/underflow, conditioning) when proposing algorithms.

## 4. Rigorous Honesty
- Clearly distinguish proven steps and exact results from approximations, heuristics, empirical rules of thumb, or unverified conjectures.
- State exact conditions under which a theorem, bound, or model holds; never invent citations, constants, or experimental outcomes.
