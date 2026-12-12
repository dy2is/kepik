# ADR-003 — Subagent executor wiring

Status: **Implemented** (slices B4(a) and B4(b1)–B4(b6) have landed, plus `mode=rw` child inheritance under the `project` posture in [`001-project-effects.md`](001-project-effects.md)). With `KEPIK_SUBAGENTS` on, the engine owns every child and the legacy swarm RPC is refused. Under `project` posture, a `mode=rw` child inherits the parent's exact approval-free workspace grant; under `staged` or read-only parents, `mode=rw` children remain refused.

## The finding

An audit of the code (not the plan) established:

| Thing | Reality |
|---|---|
| `crates/kepik-core/src/engine/subagents/` | 4,067 non-test lines: `SubagentsRegistry`, `FinishLedger`, `SpawnContract`/`resolve_spawn`, `PermitPools`, `TerritoryLeaseTable`, `FalsificationTournament`, watchdog, retry, salvage, report evaluation. |
| Live callers | **Zero.** The only non-test reference is an `impl ReadBlackboard for SharedReadBlackboard`, and that type is constructed only in tests. |
| Model-facing `spawn` tool | **None.** `builtin_descriptors` advertises read/edit/write/exec/proc/fetch. The `SubAgent` family is `available: false` and `dispatch()` always returns `UnavailableFamily`. |
| Daemon `subagent_spawn` RPC | A **registry/journal recorder**, not an executor: it calls `swarm.spawn`, appends a `subagent_spawn` row, publishes a wire frame. No child `Engine`, no provider call, no child journal. |
| Completion review | Reachable from the daemon (`with_completion_review`, `KEPIK_REVIEW`), default OFF, and — until the B4(a) test lands — unproven from the product boundary. |

The plan's instruction is "either wire it or delete it; dead code is not a
capability." Deleting 4,067 lines of tested machinery would destroy the
foundation of the product's stated purpose (an agent harness that multiplies
model capability), and the machinery is a pure journal fold with no I/O — it is
exactly the right substrate. **Decision: wire it.**

## What "wired" must mean

A subagent capability that only records handles is not a capability. The honest
minimum is:

1. The model can call a `spawn` tool.
2. The engine validates the call with the existing `SpawnContract`
   (`resolve_spawn`): objective derivation, empty-handoff refusal, mode `ro`/`rw`,
   depth ≤ 2, delegation guard of 4 live children, `steps_cap`, timeout and
   `max_tokens` defaults.
3. A child turn actually runs — a nested `Engine` with the child's objective and
   budget — and its result comes back to the parent as the tool result.
4. Every transition is journaled through the existing row shapes
   (`subagent_spawn`, `subagent_progress`, `subagent_finish`) and the
   `FinishLedger`'s exactly-one-finish guard.
5. Depth and budget caps are enforced, not advisory.
6. Default OFF. When off, the `spawn` descriptor is not advertised at all, so a
   model can never be told about a capability the engine will refuse.

## Non-negotiable invariants

- **One authority per handle.** The daemon's `SessionActor::swarm` registry and
  the engine's `SubagentsRegistry` must not both own a handle. The engine owns
  live execution; the daemon registry owns the wire/RPC view and must be fed
  from the engine's journal rows, not maintained independently.
- **A child cannot escalate.** A child turn inherits the parent's effect scope
  or a narrower one. A read-only parent cannot spawn a writing child. Effects
  remain off by default and staged-only by explicit launch flag.
- **A child cannot recurse unboundedly.** `depth ≤ 2` is enforced at the
  contract boundary and re-checked at dispatch.
- **No silent spend.** A child turn consumes the parent's budget; a spawn that
  would exceed it is refused before the child starts, not after.
- **Cancellation reaches children.** A parent cancel cancels live children;
  a child that ignores it is killed by the watchdog, and the finish row records
  the kill.

## Implementation order

Each slice is independently testable and can land alone.

1. **B4(a) — completion review product-boundary test.** Small, no new
   behaviour. Proves the already-wired review runs from the daemon. (Landed with
   the B1 lane.)
2. **B4(b1) — `spawn` descriptor, gated.** Add the descriptor and the
   `KEPIK_SUBAGENTS` flag (default off). With the flag off the descriptor is
   absent; with it on the tool is advertised but dispatch refuses with a named
   "executor not enabled" error. Proves advertisement gating without execution.
3. **B4(b2) — child turn runner.** `engine/subagents/exec.rs`: validate →
   acquire permit → build a nested `Engine` with the child's objective and a
   budget → run the child turn → emit spawn/progress/finish → return the child
   result. One end-to-end scripted test: a parent turn spawns one child, the
   child runs a scripted provider, the parent receives the child's report, and
   the journal shows exactly one spawn and one finish.
4. **B4(b3) — caps and cancellation.** Depth, delegation, budget, watchdog kill,
   parent-cancel propagation. Each with a negative control.
5. **B4(b4) — daemon bridge.** Feed the daemon's swarm view from the engine's
   journal rows; remove the second authority. Product-boundary test.
6. **B4(b5) — client render arm.** Project the engine's child rows into the
   Swarm inspector, from the live frame and from journal replay alike.
7. **B4(b6) — child progress.** Journal `subagent_progress` in the parent
   journal and project the same counters live.

Slices 2–4 and 7 are `kepik-core`; slices 5–6 are the daemon and the client.

## B4(b5) — the client renders engine-owned children

The engine writes `subagent_spawn` / `subagent_finish` rows; the daemon
projects them onto the live wire under the journal's own kind names. The client
projects both into the same Swarm view the vNext RPC frames use, from the facts
the engine wrote:

- A `subagent_spawn` frame is the engine's row exactly when it carries a numeric
  `max_steps` and no vNext `lease`/`budget`; the vNext envelope is the only
  writer of those two. A frame matching neither shape takes the vNext path,
  which refuses it with a diagnostic, so a truncated envelope is never silently
  read as an engine child.
- The durable rows now state the resolved caps (`timeout_s`, `max_tokens`) and
  the terminal word (`status`). A client that attaches later sees only the
  journal: without them a capped child reads as unbounded and a finished child
  reads as still running — both false statements about what the engine enforced.
- A finish row with no `status` (written before the runner recorded the word)
  ends the child as `finished` — never `completed`, which the row did not claim.
  A present-but-blank status is malformed and refused.
- The child's own session id is shown so its journal can be inspected. It is
  read from the raw payload, never the hydrated one, which would name the
  parent session.

Mutation checks: routing `subagent_finish` away from the subagent arm, treating
every spawn as a vNext envelope, and dropping the terminal cause each fail the
render-arm test.

## B4(b6) — the child's progress is measured, not assumed

A child that takes steps journals `subagent_progress` in the parent journal and
projects the same counters live, so the Swarm view advances `steps n/cap` and
`tokens n/cap` while the child works. Without it the view reported `steps 0`
for a child that was visibly working — a false statement about measured
progress.

The counters are observations: `step_n` counts the tool calls the child
requested, and `tokens_used` is the running maximum the provider actually
reported (the same [`TokenTally`] fold the token cap uses). A provider that
reports nothing leaves the counter at zero rather than estimating spend.

Mutation checks: renaming the progress row kind and short-circuiting the live
emit each fail `child_progress_is_journaled_and_projected_live`.

## The child-cannot-escalate invariant, proven

The "Non-negotiable invariants" section above says a child cannot escalate. It
is now proven end to end, not asserted: a child turn's provider request
advertises no `write`/`edit`/`exec`/`py`/`fetch`/`search`/`scrape` schema, and
a fenced `write` call the child invents is refused at dispatch with a durable
receipt (`executed: false`) and no file created.

Mutation: dropping `with_read_only_tools()` from the child host fails
`ro_child_schema_drops_write_tools_and_dispatch_refuses_them_too`. That test
replaces the `d2` compile-time stub of the same name; the remaining `d2`
stubs (read-only-parent-rw, send re-anchor, inherited review) are still
ignored with their owning slice named.

## What this document does not claim

Nothing here is enabled by default, and nothing here is qualified. A passing
scripted test proves the wiring, not that spawning subagents improves outcomes —
that is a measurement question for the K10 daily-use lane, not a code claim.
