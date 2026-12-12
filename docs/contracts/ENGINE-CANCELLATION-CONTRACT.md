# Engine cancellation contract

This is an implementation contract, not a release gate or activation approval.
A narrow cancellation patch was implemented and then reverted after independent
review returned BLOCK; the ledger forbids another point fix. Every change in
this area lands as a slice of this contract, with the regressions named here in
the same change. Milestone order and `docs/RUST-PORT-STATUS.md` remain
authoritative. Line references are against the tree this document was written
in and will drift; the code, not the number, is the fact.

## Current state (verified)

- `crates/kern-core/src/cancellation.rs`: `TurnCancellation` is
  `Arc<Inner { cancelled: AtomicBool, stop_mode: AtomicU8, notify: Notify }>`.
  `request_message()` CASes `stop_mode` to 1 (monotonic; a later `request_now()`
  sets 2 and wins). `message_stop_requested()` is `stop_mode >= 1`. Hard cancel
  is the separate `cancelled` flag. Everything here is in memory; durable
  cancellation facts are ordinary journal events written by the engine.
- Guard sites (after B2/B5): `message_stop_requested()` is checked at the
  loop top for iteration > 0, at both steering seams before `claim_all`,
  after Finish/call-ID validation before the batch is journaled (discarding
  the batch), before each sibling dispatch, after each dispatch, and after a
  no-tool response. Hard cancel is additionally checked before each provider
  request, during setup/backoff/stream `select!`, and post-stream. The tool
  host converts a hard cancel observed after a started effect into an
  `uncertain` receipt (B3).
- Salvage (B1 done): turn text is owned by `TurnText` in
  `crates/kern-core/src/engine.rs`. `salvage` holds only the text streamed
  since the last durable assistant commit and is cleared (`commit()`) right
  after the batch assistant emit and the seam-C assistant emit. Every cancel
  site (`cancel_turn`/`cancel_turn_with_facts`) and every
  `fail_turn_with_artifacts` site journals and pushes to `self.messages` only
  that salvage; `AssistantCommitted` still carries the whole-turn `observed`
  text because clients replace their live text with it. `turn_end.partial`
  is "salvage was journaled"; `preserved` is `["assistant_message"]` when a
  text-bearing assistant of this turn is durable or the salvage is.
- Recovery: `crates/kern-core/src/engine/recovery.rs` (~296-302) treats an
  assistant with `interrupted:true` as durable non-dispatch evidence. The
  engine writes `partial:true` without `interrupted:true`, so engine and
  recovery disagree on where the assistant boundary sits.

## Definitions

- **message-stop**: `request_message()`; `stop_mode` 1. Cooperative: the turn
  stops at engine guard points. Does not satisfy `now` waiters.
- **hard-cancel (now)**: `request_now()`/`cancel()`; `cancelled` true,
  `stop_mode` 2. Sticky and monotonic over message-stop; always preempts.
- **seam A**: `inject_steering(&turn_id, "A", ..)` before each provider request
  (engine.rs ~445).
- **seam C**: `inject_steering(&turn_id, "C", ..)` after a complete no-tool
  assistant commit (engine.rs ~903).
- **salvage buffer**: the text a cancel path re-journals as the partial
  assistant. Currently the whole-turn `response` accumulator.
- **durable commit boundary**: the journal append that makes a fact
  authoritative — the assistant batch emit (~731-754), the seam-C assistant
  emit (~885-896), the final assistant emit (~919-929), and a durable tool-lot
  commit. Anything appended to a buffer before that point is uncommitted.

## B1 — Salvage buffer ownership

Current: salvage re-journals the whole-turn `response` accumulator. After a
durable commit that already contains some of that text, the same text appears
twice in the journal.

Required: after a durable tool-lot commit or a seam-C commit, cancellation
salvage must not re-append already-committed text. The salvage buffer is
per-iteration and cleared after each durable commit; the whole-turn accumulator
stays observer-only (it feeds `chat()`/`chat_stream()` return values and
`AssistantCommitted`, never the journal).

Required regression: text-bearing tool batch; fire `now` after the batch is
durable but before call 0 dispatches. Assert exactly one assistant event, no
partial duplicate of committed text, truthful `preserved`/`discarded` receipts.

## B2 — Message-stop dispatch boundary

Current: a message-stop arriving between batch validation and first dispatch
discards the entire batch at ~694-706 without receipts, and there is no
message-stop check at the loop top or between sibling dispatches — a stop
arriving mid-batch lets every remaining call execute, then triggers a second
provider request before the ~875-877 check ends the turn.

Required: a message-stop request arriving between batch validation and first
dispatch, or between sibling dispatches, must not execute any unstarted call
(including mutations) and must not start a later provider request; the loop top
must check message-stop as well as hard cancel. Each unstarted call gets
exactly one truthful `not_executed`/`replan` receipt — the
`record_unexecuted_calls` path (~995-1035) already does this for hard cancel;
reuse it. The completed-vs-partial representation is unified: emit the
assistant with `interrupted:true`, matching recovery.rs, not bare `partial:true`
(see Standing rules).

Required regressions: (a) `request_message()` fired from the first ToolResult
callback: no second action executes, one truthful receipt per unstarted call,
no second provider request, exactly one terminal event. (b) Negative: stop
requested after everything has committed produces no duplicate or extra events.

## B3 — Post-action `now` during a shielded effect

Current: when hard cancel arrives while a shielded synchronous effect runs
after its durable `action` fact (`crates/kern-core/src/tools/runtime.rs`
~459-474), `persist_result` records an ordinary success receipt; the engine's
post-execution check (~805, ~839-861) cannot change a receipt the host already
owns.

Required: the receipt must be `uncertain`, never an ordinary success receipt.
`RuntimeToolHost` owns receipts when `owns_receipts()` (~911-913) is true, so
the host, not the engine loop, applies this. The existing `mark_uncertain`
path (~492-502) is the shape; the cancel trigger is new.

Required regression: hold an effect open after its `action` fact is durable,
fire `now`, release. Assert one `action`, one `uncertain` receipt (mutation
and process effect), no sibling dispatch, no auto-replay.

Implemented: see "Implementation order" status for the trigger, the
`NotLanded` decision and the regression names.

## B4 — Artifact, thinking, usage and finish durability

Current: cancel salvage (`cancel_turn_with_facts`) drops accumulated
`thinking`/`thinking_signature`/`usage`/`finish_metadata`; the error path
(`fail_turn_with_artifacts`, ~1124-1150) preserves them, so the two terminals
disagree. `ProviderEvent::Artifact` passes through the stream loop with no
accumulator at all (~612-616) and is never journaled.

Required: every artifact and metadata fact known at cancel time is either
durably represented in the terminal assistant event or explicitly marked
`not_retained`; never silently dropped. Cancel and error terminals carry the
same fields.

Dependency: the typed artifact IR is schema-only in `kern-types`
(`PROVIDER_ARTIFACT_SCHEMA_VERSION`, `ProviderArtifactIdentity`, bindings). The
earlier note that `kern-core` has no `kern-types` dependency is STALE —
`crates/kern-core/Cargo.toml` already depends on `kern-types` (and `sha2`).

Implemented (SYN-06, 2026-11-12, development evidence only — gates unsigned,
release NO-GO): the artifact-durability slice wired the IR into staged engine
journal persistence. `ProviderEvent::Artifact` accumulates into typed
`not_retained` envelopes (deterministic identity, canonical sorted-key digest,
`raw: None` — no provider bytes journaled), journaled exactly once on the next
durable assistant or the cancel/error terminal via a per-commit fact buffer.
Cancel and error terminals share one fixed nine-field assistant builder
(`text`/`turn_id`/`partial`/`interrupted`/`thinking`/`thinking_signature`/`usage`/
`finish_metadata`/`provider_artifacts`), emitted iff salvage text or a retained
thinking/usage/artifact fact exists; recovery agrees in the same change
(`facts_only_interrupted_assistant_is_non_dispatch_evidence`). Regressions:
`engine/tests_b4.rs` (re-attached, 11 tests) + the recovery test. Intentional
oracle difference vs Python `steer_journal_partial` (drops artifacts/usage/finish)
is documented in `docs/RUST-PORT-STATUS.md`. Residual: finish-metadata-only
terminals stay unretained and full cancel/error terminal FSM parity (EC-01) is the
M7 terminal-FSM slice, not this one. Evidence:
`/var/tmp/kern-n1-20261111-bZ4Old/syn06-provider-artifact-ir/`.

## B5 — Seam C claim-after-cancel

Current: after the complete no-tool assistant commit (~885-896) the engine
calls seam C (~903); `inject_steering` calls `steering.claim_all()` (~954) with
no cancellation check between commit and claim. A concurrent `now` in that
window consumes queued steering that no follow-up provider request will read;
the queue entry is spent (`cqid` consumed) and the turn ends cancelled.

Required: cancellation must linearize before the claim — either a cancel check
between the assistant commit and `claim_all()`, or seam-C injection is
explicitly documented as the precedence point (injected steering survives into
recovery). Pick one and make the journal show which happened; do not leave the
window implicit.

Required regression: concurrent `now` at seam C: no `user`/`steer` event is
emitted while the queue entry remains pending (or, if the precedence point is
chosen, the injected entry is durably recorded and asserted).

Implemented with the cancel-check choice; see "Implementation order" status.

## Implementation order

Implement in this order; each step is a separate reviewed change with its own
regressions.

Status: B2 done (8676d61). B1, B3 and B5 done (below); B4 done (SYN-06 bounded
IR-durability slice; full cancel/error terminal-FSM parity EC-01 remains M7). B1 done — regressions in `engine/tests.rs`:
`now_after_durable_text_batch_before_first_dispatch_does_not_duplicate_text`
(now fired from a forwarding test `ToolHost`'s `prewarm_read_batch`, i.e.
after the durable batch and before call 0; trace case `cancel_after_batch`),
`second_iteration_stream_failure_salvages_only_its_own_text`, and
`message_stop_at_loop_top_after_text_iteration_does_not_duplicate_text`.
B3 done — `RuntimeToolHost::execute_with_receipt` rewrites a
`succeeded`/`benign_no_match`/`failed` result of an executed effect to
`uncertain` when `is_now()` holds between the effect and `persist_result`
(`mark_cancelled_after_action`: text and meta are kept, meta gains
`cancelled_after_action:true` and `reported_status`). Decisions: only hard
cancel triggers it — message-stop is cooperative and keeps the ordinary
receipt; observation-only calls (`read`, `proc status|logs`) are not
rewritten because their outcome cannot be in doubt; a process the supervisor
proved `NotLanded` stays `aborted` (it is not a success receipt, so the
contract holds). Regressions: `tools/runtime.rs`
`now_after_write_effect_records_uncertain_and_replays_without_reexecution`,
`now_after_exec_child_exits_records_uncertain_not_succeeded`,
`message_stop_after_write_effect_keeps_the_ordinary_receipt`; engine-level
`now_after_write_effect_is_uncertain_and_dispatches_no_sibling`. The hold
point is the `#[cfg(test)]` `PostEffectGate`.
B5 done — linearization chosen (not the precedence point): `inject_steering`
takes `&TurnCancellation` and checks `is_now() || message_stop_requested()`
immediately before `claim_all`, at seam C and seam A. A stop observed there
claims nothing, so the queue entry stays pending. At seam C the turn ends via
`cancel_turn`: the journal shows the `steer_boundary` assistant, then
`turn_end {partial:false, preserved:["assistant_message"], discarded:[]}`,
and no `user`/`steer` rows. At seam A a hard cancel, or a message-stop after
a completed iteration, ends the turn before any provider request; at
iteration 0 a message-stop still lets the current message be produced but
claims no steering for it (it stays queued for the daemon). A stop landing
after the check linearizes after the claim: claimed items are durably
delivered `user` rows and the next guard ends the turn. If a journal append
fails partway through the claim loop, every item without a durable `user`
row is returned with `SteeringQueue::restore_front` in order (an item whose
`user` row is durable counts as delivered) and the error propagates.
Regressions (`engine/tests.rs`, hook: `#[cfg(test)]` `Engine::seam_hook`):
`now_at_seam_c_leaves_steering_pending_and_ends_turn` (trace case
`seam_c_cancel`), `message_stop_at_seam_c_leaves_steering_pending_and_ends_turn`,
`now_at_seam_a_claims_nothing_and_starts_no_request`,
`journal_failure_mid_claim_restores_unjournaled_steering` (failure injected
by a pending `.restore-intent.json`, which the journal already refuses to
append past; no production fault hook). B4 is implemented by the SYN-06 bounded
IR-durability slice (see §B4); the former `kern-types` dependency blocker is stale.

1. **B2** — narrow and engine-local: it reuses `record_unexecuted_calls`, adds
   guard points, and fixes the assistant boundary marker that recovery already
   defines. Nothing else can be reasoned about until the dispatch boundary is
   truthful.
2. **B1** — depends on B2's boundary; the per-iteration salvage buffer is only
   meaningful once the batch boundary is enforced.
3. **B3** — self-contained in `RuntimeToolHost`; needs B1's buffer rule so the
   uncertain receipt is not paired with duplicated text.
4. **B5** — small, but its precedence choice should be made after B1/B2 settle
   what a terminal turn's journal tail looks like.
5. **B4** — blocked on the `kern-types` dependency; do not start it inside the
   engine slices above.

## Standing rules

- No cancellation patch lands without its named regressions from this document
  in the same change. A patch whose regressions are elsewhere is a point fix
  and is rejected.
- Engine and recovery must agree on the assistant boundary representation:
  an interrupted turn's terminal assistant is `interrupted:true`. Any new
  cancel-path event shape is added to recovery in the same change or it is
  incomplete.
- Durable cancellation facts are journal events, never `TurnCancellation`
  state. The in-memory flags coordinate a single process only.
- Do not widen any refusal, receipt status or terminal reason here to make a
  comparison green; mismatch between Python and Rust cancellation behavior is
  reported, not normalized away.
