---
name: software-engineering
description: Root causes, maintainable changes and regression tests.
---

# Software Engineering Playbook

## 1. Understand Before Editing
- Inspect callers, types, invariants, and existing project helpers before writing code.
- Match the repository's architecture, naming, error model, and idioms rather than inventing parallel abstractions.
- Never guess APIs, file paths, or config keys; read them directly.

## 2. Structural Class Fixes & Sibling Audits
- Fix the underlying invariant or class of bug; never hardcode single-case workarounds or special-case patches for one test input.
- Whenever you find a bug, trace sibling paths (other models, routes, handlers, platforms, UI screens, serializers) and fix every instance of the same flaw.
- Keep functions cohesive and single-purpose with shallow nesting and uniform variant handling.
- On multi-step tasks, log key invariants, decisions, and ruled-out approaches in `update_plan` notes so nothing is re-tried.

## 3. Surgical Edits & Craft
- Make minimal, targeted edits; preserve unrelated behavior, public contracts, comments, and docstrings.
- Zero AI slop: no dead wrappers, speculative abstractions, unused helpers, silent error swallowing, placeholder stubs (`todo!()`, `unimplemented!()`), or redundant checks.
- Comment only the non-obvious *why*, never the *what*.

## 4. Verification Discipline
- Run the real build, linter, and targeted/regression tests after your final edit.
- Verify failure paths, boundary conditions, and inverse/mutation behavior, not only the happy path.
- Report only observed results from checks actually run after the last edit.
