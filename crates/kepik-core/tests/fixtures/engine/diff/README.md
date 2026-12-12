# H5 differential case families (schema `kern.compat.engine/2`)

Case families for `scripts/engine_diff.py` — the event-by-event differential
engine harness that replaces the narrow 7-case `scripts/engine_compat.py`
observation (PERFECT-GATES §4.3/§4.4, H1-H5 brief §5).

## Layout (one directory per family)

```text
engine/diff/{family}/
  manifest.json              id, source Python test, schema_versions,
                             runtime_flags, kernel_knobs, oracle_digest,
                             platform, provenance_class, expected_side_effects,
                             secret_scan, sha256sums_sha256
  input.json                 meta/cwd/model/env knobs/tool-host policy/
                             approval script/steer seed ops
  provider-transcript.json   per-request [{index, events, error?}]
  tool-script.json           tool -> per-call {status, executed, error_kind, text}
                             by call ordinal
  python-oracle.json         CHECKED-IN golden (hash-pinned; runs NEVER
                             overwrite it — new runs land under the evidence
                             runs root /var/tmp/kern-n1-20261111-bZ4Old/
                             m8-build/h5/runs/<case>/)
  expected-effects.json      tree/receipt expectations
  sha256sums                 pins every case file except manifest.json and
                             itself; manifest.sha256sums_sha256 pins sha256sums;
                             manifest.oracle_digest pins python-oracle.json
  rust-oracle.json           optional pinned Rust golden (provider-error family
                             carries the real rust_self_pinned cargo-phase
                             capture)
```

Hash chain (no cycles): `manifest.sha256sums_sha256 -> sha256sums -> every
other case file`; `manifest.oracle_digest -> python-oracle.json` when the
golden is applicable (null for explicit stubs). `scripts/engine_diff.py
--check` verifies the whole tree fail-closed; goldens are never overwritten by
any run (capture outputs can only land under the evidence runs root).

## Provenance and the fixture-package registry (recorded at corpus-pinning time)

The corpus-phase registry owner has now registered these families in the
fixture-package registry (`crates/kern-core/tests/fixtures/manifest.json`):
every case file under `engine/diff/` is pinned by exactly one
`engine-diff-<family>-<file>` package (99 packages), and this README is a
declared `auxiliary_files` document. The `engine/`-prefix provenance guard in
`kern-devtools fixture-package-build` / `fixture-package-verify`
(`crates/kern-core/tests/fixture_packages.rs`) gained a carve-out for
`engine/diff/` so the genuinely `python_captured` provider-error,
clean_completion and retry oracles (and the `rust_self_pinned` provider-error
rust-oracle capture) can be registered honestly under the closed
provenance enum, while every other `engine/` asset — and the
`engine-trace-contracts` id itself — must stay `rust_self_pinned` with
`differential_evidence:false`. Both asset-keyed honesty tests (Python and
Rust) still pass unchanged. This paragraph records the deferral as closed;
the registry ledger entry for the corpus phase is in
`docs/RUST-PORT-STATUS.md`.

## The named synthetic row

Python `kern/engine/loop.py:817` fabricates
`tool_result call_id="" text="engine error: <err>"` on the error-with-no-output
path; the Rust engine emits an honest `error` terminal with no synthetic
receipt. The provider-error family pins the Python golden verbatim and the
Rust honest error terminal verbatim (no synthetic receipt), and the harness
reports this as the
first-class named row `intentional_python_synthetic_tool_result` — registered
in `docs/known-differences.json`, unreviewed until M7, and never
normalizer-aligned. In no build may the normalizer or a projection silently
align the two sides.

## Family status (Python/scripts phase + cargo phase, H5-A tranche)

- `provider-error` — FULL dual capture: real frozen-kern python-oracle.json
  (captured via `.venv/bin/python -I scripts/engine_diff.py --capture-python`,
  deterministic modulo ts) + real rust-oracle.json (`rust_self_pinned`,
  captured via `python -I scripts/engine_diff.py capture-rust` against the
  built engine_probe loopback adapter); the named synthetic row is compared
  across the two sides.
- `clean_completion` — FULL python capture: real frozen-kern
  python-oracle.json (single text event, tool-free clean completion, terminal
  done); provenance `python_captured`.
- `retry` — FULL python capture: real frozen-kern python-oracle.json (four
  leaked-only server errors, three billed in-engine retries, then the honest
  error terminal); provenance `python_captured`.
- `tool_batch`, `provider_failure`, `budget`, `interruption`, `message_stop`,
  `cancel_after_batch`, `seam_c_cancel`, `approval_denied`, `steering`,
  `sibling_abort`, `resume_facts` — SCHEMA SKELETONS: manifests + hash-pinned
  explicit `{applicable: false}` stubs mirroring the 13
  `engine-trace-contracts` cases. Oracle capture, transcripts and tool scripts
  land in the cargo phase (H1/H2 first), with provenance flipped to
  `python_captured` at capture time.
- Deferred families (no directory yet): `resume_mid_stream`,
  `resume_after_action`, `resume_after_tool_result` (need H3),
  `steer_claim_vs_cancel`, `steer_claim_vs_edit`, `steer_restart_fifo`,
  `steer_promote_crash` (need H4a), `provider_incomplete_stream`,
  `tool_call_identity`, `truncated_generation`, `provider_fallback`
  (H6 placeholder) — see the ledger H5 entry for the full deferral rationale.