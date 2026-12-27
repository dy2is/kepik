---
name: security-audit
description: Threat models, trust boundaries, concrete PoCs and minimal fixes.
---

# Security Audit Playbook

## 1. Model Threats & Trust Boundaries First
- Map assets, privilege levels, attacker-controlled inputs, and the exact invariants required at every trust boundary (authN/authZ, parsers, IPC, filesystem, crypto, network).
- Focus on real attacker capabilities in the target deployment rather than out-of-scope assumptions.

## 2. Trace Reachable Data & Control Flow
- Follow untrusted input end-to-end from entry point to sink through actual callers, validators, and state transitions.
- When you find a flaw, audit sibling endpoints, handlers, serializers, and platforms for the same broken invariant.
- Track checked boundaries and ruled-out paths in `update_plan` notes to avoid re-auditing settled code.

## 3. Prove Concrete Impact, Zero Padding
- Report only findings backed by a reachable code path, exact broken invariant, and concrete proof-of-concept or exploit scenario.
- Never pad reports with speculative, unreachable, or low-signal theoretical warnings.

## 4. Minimal Invariant-Restoring Remediation
- Fix the broken invariant at the authoritative trust boundary (canonicalization, strict typing, server-side auth checks), not with brittle regex blocklists or client-side checks.
- Add or run a focused regression test proving the exploit path is blocked after the fix.
