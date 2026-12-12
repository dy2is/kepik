# ws_seeded_v2 — F3 step-1 WorkState renderer goldens

Exact-byte oracle goldens for the pure WorkState renderers (`render_anchor_body`,
`render_state`) and the shared budget calculator. Captured read-only from the
frozen Python oracle (`kern/workstate.py`, `kern/context.py`) under a fresh
disposable `KERN_HOME`; the Rust port is golden-tested against these bytes.

## Provenance

- Oracle commit: `505219c69cc9e177760b457c00cc2ed22936875f` (recovery-ack-fix worktree).
- Generator: `seed_goldens.py` (evidence root `cognitive-f3-prep/`), run with the
  worktree venv `python -I`, `KERN_LOCAL=1 KERN_SANDBOX=0`, compass/workstate env
  unset (oracle defaults: compass OFF, workstate ON). Each run creates its own
  fresh `mkdtemp` home under `/var/tmp`.
- Reproducibility: two fresh-home runs produced byte-identical `.txt` goldens
  (verified with `verify_goldens.py`); the seed journal carries wall-clock `ts`,
  which is STRIPPED in `events*.json`. No golden byte contains a home path, the
  session id, or a clock value (asserted by the generator).
- Calibration: fresh home has no calibration, so chars-per-token `C = 3.0`
  (the oracle fallback). `manifest.json` carries the sha256/byte map and checks.

## Files

| File | Producer |
|---|---|
| `events.json` | canonical seed, 20 events (n=0..19), `ts` stripped |
| `events_appended.json` | seed + user/assistant dialogue (22 events, n20/n21) |
| `anchor_600.txt` | `render_anchor(budget_chars=600)` — cap clamps UP to 1200 |
| `anchor_appended_dialogue.txt` | byte-identical to `anchor_600.txt` (stable anchor) |
| `anchor_prior_session.txt` | `render_anchor(600, prior_session=<700-char fixed string>)`, hint cut at 600 |
| `state_1200.txt` | `render_state(1200)` — next/decisions collapse to census stubs |
| `state_full_4800.txt` | `render_state(4800)` — every section, `ev:` provenance |
| `state_overflow_240.txt` | `render_state(1)` → floor 240; census appended AFTER the cut (soft cap) |
| `state_appended_dialogue.txt` | == `state_1200.txt` (watermark renders only in the overflow census) |
| `budgets.txt` | anchor/state/recall budget table over A (C=3.0), JSON + trailing newline |
| `manifest.json` | sha256 map, checks, gap boundary (machine paths generalized) |
| `mw07_tidy/` | SUPPLEMENTARY — NOT F3 fold parity (see below) |

Goldens are exact bytes with NO trailing newline, except `budgets.txt` (JSON
document, one trailing newline).

## Oracle behavior pinned (NOT defects — do not "fix")

- `render_anchor` cap clamps UP: `max(1200, budget)` (workstate.py:2189).
- `render_state` floor: `max(240, budget)` (workstate.py:2296).
- `_section` all-or-nothing: an over-cap section becomes ONE census line naming
  the exact retrieval call; per-line floor `cap = max(pct, line_cap + head + 4)`
  (workstate.py:2162-2178). At 1200 with this seed, `next` + `decisions` are stubs.
- Overflow cut: `text[:budget].rsplit("\n",1)[0] + "\n" + render_census()` — the
  total MAY exceed the budget because the census rides after the cut
  (workstate.py:2516-2518). `state_overflow_240.txt` is 348 bytes > 240.
- The hypotheses line is hard-cut at 140 chars mid-word (`a1(faile`) — `line_cap`,
  not a bug.
- verified-done renders `✓ a:a2` (task.verified = `a:{attempt_id}`, workstate.py:747).
- Dead-end lines use real U+2192 (→) and U+00D7 (×) bytes.

## Deferred / out of F3 fold scope (announced, never fabricated)

- **MW-07 constraints**: a `tidy()` PROMOTE product (workstate.py:1888-1893);
  deferred (workstate_projection.rs header). The canonical anchor has NO
  constraints section. `mw07_tidy/anchor_tidy_constraints.txt` shows the future
  shape via `tidy()` and is flagged SUPPLEMENTARY, never mixed into parity.
- **repeat_failures** (workstate.py:2397-2405 → pager.py:203-236): no Rust port;
  the seed carries exactly ONE failed receipt so `min_count=2` never fires. The
  Rust renderer accepts an injected precomputed slice (empty → omit + announce).
- **MW-04** held field completeness deferred; the census renders counts only.
- **MW-08** salient targets/touched deferred; the seed exec cmds have no path-ish
  tokens so Python `touched=()` too → `targets_unchanged=(False,[])` both sides,
  no "targets unchanged" tail in any golden. `py` receipts classify as "other".
- **episode events** excluded (MW-07 wseq divergence).
- **compass** default OFF (workstate.py:3424-3432); opt-in, not captured here.

## Regenerate

```
<worktree>/.venv/bin/python -I <prep>/seed_goldens.py --out <out>
<worktree>/.venv/bin/python -I <prep>/verify_goldens.py --goldens <out>
```

`<prep>` is the evidence root `cognitive-f3-prep/`; `<worktree>` is the
recovery-ack-fix checkout. The checked-in `manifest.json` generalizes these paths
so `cargo run -p kern-devtools -- fixture-scan --root fixtures` passes; the sha256 map is unchanged.