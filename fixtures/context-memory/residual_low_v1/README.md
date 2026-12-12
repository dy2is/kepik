# residual_low_v1 — oracle fixture pack

Source: `/var/tmp/kern-n1-20261111-bZ4Old/cognitive-wave2/oracle/gen_residual_low_fixtures.py`
(sha256 `6d7dbbb7…7a6c7976`), run against the frozen Python oracle
(`kern/recall.py` `cf98afa6…`, `kern/context.py` `5e6542a2…`).

`cases.json` (sha256 `9542223b…11f603460`) is the consumable pack; a Rust test can
`include_str!` it, or copy it under `fixtures/context-memory/residual_low_v1/`.
NaN/Inf are encoded as the strings `"nan"`, `"inf"`, `"-inf"` (strict JSON).

Case → proposed Rust test mapping:

| pack key | Rust test |
|---|---|
| `D20_memo_semantics` | `recall_memo_hit_reports_the_memoized_item_count_and_zero_bumps` |
| `D21_input_gates` | `assembly_gates_reject_sub_2048_window_at_the_boundary`, `assembly_gates_reject_non_finite_clock`, `assembly_gates_reject_empty_and_whitespace_turn_ids`, `fold_thresholds_rejects_non_finite_pressure_factors` |
| `D23_o1_token_lengths` | `o1_distinctive_token_length_is_characters_not_bytes`, `o1_key_contains_branch_matches_python_sha1_digest` |
| `D24_non_finite_ts` | `recall_render_matches_python_for_nan_and_positive_infinity`, `recall_render_keeps_negative_infinity_fail_open`, `recall_render_clock_gate_remains_finite_only` |

Important consumption notes:

* D20 has **no Python counter equivalent**. The fixture pins the *semantics*
  (same block re-injected on a memo hit, exactly one bump per turn), not a
  Python `item_count` value.
* D21's `render_clock_non_finite` block is Python evidence that Python has no
  non-finite-clock gate. Rust intentionally keeps that gate (D21); do not
  "fix" D24 by deleting it.
* D23 is only reachable through the public pre-tokenized-Doc API. The wired
  tokenizers are ASCII-only on both sides (`kern/recall.py:33,55-74`;
  `crates/kern-core/src/memory/recall.rs:389-440`), and every wired Rust caller
  passes `tokens: Vec::new()`.
* D24's `sqlite_storage` case explains why `+Inf` (not NaN) is the reachable
  malformed SQLite value; the Rust reader already refuses non-finite REALs at
  row decode, so the render path is API-level, not wired-path.
