# Kepik account-generation proof

**W143 design only.** This proposes two tests, not a runtime selector or an
account lifecycle implementation. It adds no credential lookup, network
access, production cache policy, effects, or state authority.

## What owns the decision

The existing daemon dispatch and session actor remain the entry points for
`models`, `new`, and `chat`. The native Responses test seam owns the injected
active-route state, fake transport, and clock. Catalog machinery owns in-flight
slots and completion notification; it does not decide whether a session belongs
to the active account. The journal-owning path makes the final admission check
at durable acceptance. No test helper should implement a second admission path.

The active state is either `Active(route, account_binding, generation)` or
`Revoked`. `route` includes protocol and canonical origin/API base.
`account_binding` is an assigned opaque nonsecret identifier; neither a key,
a hash of a key, nor a display label supplies identity. `generation` is an
injected, non-reused runtime token; any replacement, including replacing
credentials for the same binding, retires the old token. The fixture must not
read ambient credentials or try to establish an actual account identity.

This token proves only that an operation still belongs to the active runtime
generation. It does not prove same-account continuity across a cold daemon
restart. A stored binding and matching label, route, model, or even the same
presented key are not continuity evidence in this preview. Without a separately
established continuity mechanism, a cold instance refuses old sessions. Neither
test below restarts the daemon or qualifies continuity.

## Tickets and linearization points

Use the tuple `(route, account_binding, generation)` as the native work key.
Each in-flight slot also gets a unique attempt ID. These are internal values,
not RPC parameters, and carry no credential material.

- **Join:** Read the active key and claim or join its exact in-flight slot as
  one ordered operation with respect to invalidation. The owner gets a ticket
  containing the key and attempt ID and captures the corresponding fake
  transport. A waiter gets the same key and attempt ID and subscribes to that
  slot before the owner can release it. Do not hold admission state across a
  fetch or wait. A wake is a signal to recheck, not permission to serve the
  owner's payload or to resolve a new active account.
- **Invalidate:** Retire the active key and invalidate its snapshot before
  making a replacement key visible, or leave no active key on revocation.
  Wake retired waiters; their tickets stay retired even if a replacement
  publishes before they resume. The old owner may still complete. Its cleanup
  can release only the slot named by its ticket, never a newer slot.
- **Publish:** After a complete successful fetch, compare the owner ticket
  with both the active key and the exact live attempt. In the same ordered
  step, install the snapshot stamped with the injected clock, or discard the
  result with a sanitized unavailable error. Publish before waking waiters.
  An empty, failed, or incomplete result does not create an admissible
  snapshot. On resume, the waiter must still have the current key and read a
  fresh snapshot from its joined publication; a retired waiter must not
  return IDs or start another fetch under either key. Validate the key and
  freshness when selecting a successful RPC result, not just on wake. A
  result already selected before invalidation is not retroactively recalled
  from the wire.
- **Admit:** The admission ticket binds the active key, snapshot publication
  ID, and exact model ID; chat also binds the session's run-local pin. Recheck
  all of them with the injected clock at durable acceptance: require a
  nonnegative age strictly below the TTL and the same current snapshot and
  model membership. Order this check and the first durable mutation against
  invalidation; a check followed by an asynchronous handoff is not enough.
  For `new`, the boundary is before allocating a session directory and
  committing its initial metadata. For `chat`, it is before the engine
  appends `turn_start`, which precedes the `user` row, not at dispatch,
  task spawn, or the later `UserAccepted` notification. A short guarded
  commit or an equivalent serialized commit must order the check and both
  acceptance rows against invalidation; that does not make those rows a
  crash-atomic transaction. Hold no lock across provider work. Use the route
  captured by the admitted ticket; do not resolve it again. This does not
  specify cancellation of a turn already accepted before invalidation.

## Narrow preparation, not started

- In `crates/kern-daemon/src/catalog.rs`, extract the existing slot claim,
  subscribe, and cancellation-safe release mechanics so callers can supply
  their exact work key and keep their own cache and result policy. Preserve
  legacy endpoint/key equality, the cache checks on both sides of registration,
  publication before release, waiter recheck and retry after failure or owner
  cancellation, the bounded registry and overflow behavior, and the single
  wait-and-probe deadline. Leave legacy endpoint resolution, caching, and
  fallback/response formatting unchanged. In particular, do not route native
  discovery through the legacy bearer `models` RPC or use its merged model
  list as admission evidence.
- In `crates/kern-daemon/src/daemon/native_route_fixture_tests.rs`, replace the
  fetch-held mutex with the shared slot primitive and inject the generation,
  clock, fake transport, and barriers. Keep the existing daemon dispatch. The
  current fixture serializes callers and then fetches again; a second pending
  future alone is not evidence of coalescing.
- If the pre-acceptance test needs a commit seam, put it at the existing
  journal-owning boundaries: the preview `create` path and the initial
  `turn_start`/`user` writes in `crates/kern-core/src/engine.rs`, carried
  through the existing daemon/actor call path. Report a denied commit as a
  refusal, not a missing acceptance acknowledgement. Keep the non-preview
  path unchanged. Do not simulate the append or enforce admission in the
  transport mock; either would bypass the boundary the test is meant to
  qualify.

## Two next tests

Use real daemon dispatch with an isolated temporary state root and an in-memory
catalog fetch. Disable legacy resolution. Make unexpected fetches or inference
fail the test immediately and count every invocation; do not create a provider
listener or use real network I/O. Use one-shot barriers (and a timeout only as
a hang guard), not sleeps or time-based guesses about scheduling. Compare the
exact set of session-directory entries and the bytes of every existing
`events.jsonl` across refusal windows; an unchanged count alone is insufficient.

1. **Replacement with a parked waiter and a late successful owner.** Seed A's
   catalog and create one A session. Advance the clock to the TTL boundary,
   then hold it fixed so a wrongly published late response would be fresh.
   Start an A refresh; signal when the fake fetch begins, but block its
   response. Dispatch another `models` and signal only when it subscribes to
   the same attempt ID. Keep that waiter parked before its final recheck.
   Replace A with distinct account B on the same route and release a complete
   A response containing a shared ID and an A-only marker. Finish the owner
   and resume the waiter. Both must refuse without returning IDs or starting
   another fetch. Before any B refresh, `new` with either ID and `chat` on A's
   session must refuse with unchanged journals and session entries. Explicitly
   refresh B; it lists only the shared ID. `new` for A's marker and `chat`
   on A still refuse without writes, while `new` for B's shared ID creates
   exactly one B session with its initial metadata. A's journal stays
   byte-identical throughout. Exact fetch ledger: A seed, A blocked refresh,
   B explicit refresh, each once and in order; zero inference and zero real
   provider requests. This does not prove atomicity at the journal boundary
   when revocation races a previously validated `new` or `chat`.
2. **Revocation between preliminary admission and durable acceptance.**
   For each of `new` and `chat`, use a fresh fixture; fetch once for A and
   create one A session. Keep the clock fixed well inside the TTL. Let the
   target operation obtain its admission ticket, then pause before the final
   commit check: before session-directory creation for `new`, before the
   `turn_start` append for `chat`. Revoke A with no replacement, acknowledge
   invalidation, then release the barrier. Require a sanitized refusal, no
   successful create or chat acceptance response, no new session directory,
   and byte-identical journals. Exact ledger per case: one A seed fetch, no
   other fetches, zero inference and zero real provider requests. This does
   not prove revocation of an already committed turn, nor a general guarantee
   about provider cancellation or restart.

These tests would qualify only the injected daemon/actor path and its ordering.
They would not qualify a live provider, credential handling, cross-process
coalescing, persisted identity, or runtime exposure.
