# W124 — Persisted context gap

At `e98115f`, the Rust turn path does not write a compacted episode that
a reopened session can replay. This is a wiring gap identified by source
inspection, not a test failure observed at runtime.

## Where the path stops

- [`ContextAssembler::with_fold_proposer`](../crates/kern-core/src/memory/context_assembly.rs#L3925)
  stores a proposer, but `assemble` never calls `propose`.
  `fold_proposal_never_invoked` explicitly checks that behavior. Installing a
  scripted proposer does not make the engine run a summarizer.
- The pressure rung's only episode producer is
  [`deterministic_episode`](../crates/kern-core/src/memory/context_assembly.rs#L1847).
  It requires a verified scratch spill. The engine pipeline supplies
  [`JournalScratch::offload`](../crates/kern-core/src/engine/context_pipeline.rs#L1187),
  which returns `None`. Even with a working scratch writer, the rung reprojects
  from a [temporary augmented event list](../crates/kern-core/src/memory/context_assembly.rs#L2739)
  and returns a proposal in the pressure stats, not an appended journal row.
- The flat-journal engine [reads the durable history and assembles context](../crates/kern-core/src/engine.rs#L1900),
  then [sends the projection](../crates/kern-core/src/engine.rs#L2018). It does
  not consume the fold proposal or append an `episode`. The staged native
  engine constructor [keeps the spine off](../crates/kern-core/src/engine.rs#L1062).
  The [fold-promotion helper](../crates/kern-core/src/engine/context_pipeline.rs#L1485)
  writes derived project-memory entries when called; it does not write a
  session episode and has no production turn caller at this tree.
- The [pager can replay an existing episode](../crates/kern-core/src/memory/pager.rs#L1128):
  its span contributes to the dialogue cutoff and its text and source appear
  under `<historical-episodes>`. Manually appending an `episode` would test
  this reader, not production of the durable row.

## Proof still required

The existing `same_session_episode_pressure_keeps_attributed_workstate` test
uses in-memory scratch and render-only pressure.
`native_user_decision_survives_reopen_and_matches_staged_workstate_cache`
reopens a staged journal containing the original decision, with no compaction.
Neither establishes that a reopened request used a persisted fold.

Once the write path exists, use one disposable synthetic session and the
actual compaction path with a scripted summarizer. Put a typed user choice
(`Use Birch`, because it is easy to read), an explicit user rejection (`Reject
Elm`, because it is too faint), and a conflicting assistant claim (`We decided
to use Cedar`) in the old span. Make the scripted summary omit the choice and
rejection, so summary prose cannot satisfy the attribution assertions.

1. Force pressure and require the runtime to append an episode covering the
   old span with a verified source. Do not seed an episode or substitute the
   deterministic digest.
2. Drop the runtime, reopen the same journal, and replay with enough headroom
   that the fixture does not fold again. Require the reopened episode's span
   and source in the projected history and require the original inline
   assistant message to be absent. This distinguishes persisted replay from
   a new render-only fold or an unchanged transcript.
3. Require derived WorkState to retain both typed decisions, their distinct
   reasons, and the original user attribution and event references. The Cedar
   claim must not become a decision; if shown, it must remain attributed to
   the assistant as historical evidence.

This proof is for same-session reopen only. No production changes, build,
test execution, live provider, or real session state were used in W124.

## Deterministic persistence rehearsal

`deterministic_pressure_episode_survives_journal_reopen` is a follow-up to
the source gap. A test-only writer lets the existing pressure rung spill
and read back exact source bytes in a disposable flat journal. The engine
appends the generated episode, and a fresh engine with writes disabled
must consume it on the second scripted request. The fixture checks the
original bytes, exact episode and both user-attributed reasons. It does
not seed an episode or implement the optional model summarizer. Native
state, crash durability, production writes and fresh-session recall are
separate proofs.

## W144 — Interrupted episode append

`deterministic_pressure_episode_survives_journal_reopen` now also reconstructs
an interrupted append in the disposable flat journal: it keeps the original
prefix and completed scratch spill, but cuts the actual generated episode
row before its closing brace. Before and after the next append archives the
partial row, a fresh context projection must keep both original user
decisions, reasons, and event references. The assistant's Cedar claim must
stay assistant dialogue, not a decision. Neither projection may use the
partial episode or run another fold. The recovery branch makes no provider
requests.

This is a synthetic partial-write fixture, not a process-crash or fsync
test. It was not compiled or run in W144. A complete episode with a wrong
or stale source is still untested; before enabling production writes, define
how replay binds a source to its session and span and what it does on a
mismatch. Then reopen with a complete episode pointing at another session's
spill and verify the agreed behavior without losing the original decisions.

## W152 — A complete episode is not bound to its source on replay

Confirmed by source inspection, not a runtime test. The
[rehearsal writer](../crates/kern-core/src/engine/context_pipeline.rs#L1234)
checks exact spill bytes at write time, but the
[appended row](../crates/kern-core/src/engine.rs#L1982) carries only `start`,
`end`, `source`, `text`, and `deterministic` besides the journal envelope.
Flat `Journal::open_existing` reloads that complete row through
[`parse_event`](../crates/kern-core/src/storage/journal.rs#L1766), which
checks the JSON object and nonempty `kind`, not its source.
[`pager::cutoff_n`](../crates/kern-core/src/memory/pager.rs#L1103) takes the
max episode `end`, and `pager::materialize` renders the row's text and
`source` string without consulting the spill. That cutoff also feeds
evidence visibility, and `context_assembly::event_groups` independently
takes the same max for later pressure. With a lone complete W144 episode
covering `[0,4)`, deleting
its spill, replacing its bytes, or pointing at a different session's spill
therefore still hides the original assistant row `ev:3` and renders the
episode. Changing only the reference changes the displayed source string,
not the cutoff. This does not imply decision promotion: the context pipeline
reduces WorkState from journal events, and `TaskProjection::reduce_tail`
does not treat an `episode` or `assistant` row as a decision.

**Proposed boundary.** The journal/storage side behind `SessionJournal`
should verify persisted references against the same read-only session
snapshot used for projection. Resolve only a session-local scratch key to a
regular file beneath that session's scratch root; refuse path escapes and
symlinks. Check the full content digest of the bytes actually read, not a
filename hash fragment or a length check. Bind those bytes to the accepted
pre-episode journal prefix: require `start < end <= episode.n`, check the
covered row positions, and compare the bytes with the deterministic
serialization of that snapshot's `[start,end)` span (the existing JSON
array of event values in order, excluding episode rows). Pin the encoding
if it becomes a persisted contract. A file digest alone can prove the
wrong file intact.

The context pipeline should admit only verified persisted episodes to
history, evidence cutoff, and pressure bookkeeping. Proposed behavior on
verification failure: ignore the episode for all three, keep original
dialogue available, and report a provenance gap without emitting raw source
paths or bytes. Leave the journal and scratch untouched. WorkState must
still reduce the original journal; neither verified spill bytes nor episode
prose can supply user decisions.

**One next fixture:** `reopened_episode_rejects_foreign_spill_with_matching_digest`.
Use the W144 disposable flat journal and its actual complete `[0,4)` episode.
As a control, reopen with the original spill and check that the episode
renders and `ev:3` is not inline. For the negative copy, derive foreign
span bytes from the exact original spill bytes by replacing the single
ASCII occurrence `Use Birch` with `Use Larch`; assert one replacement,
unchanged length, and a different full digest. Those bytes represent a
second synthetic session that differs only at that decision. Place a copy
under the first session's scratch root under its own content address.
In the negative journal change only the episode's source reference (and the
declared digest, if present, to the copied file's correct digest). Keep
the first session's journal prefix byte-identical, its episode span
unchanged, and all bytes in the negative fixture untouched during replay.
Reopen at the journal-to-context seam with ample headroom and writes off,
without a provider request. Require a provenance gap, no historical episode
block, inline assistant `ev:3`, and both original user decisions and reasons
(`ev:1` and `ev:2`); neither Larch nor the assistant's Cedar claim may become
a decision. This isolates prefix binding after path and file-integrity
checks would pass. Missing-spill and file-integrity failures are separate
fixtures. W152 does not include a verifier, test execution, or approval to
retain production spill bytes.

## W156 — Read-side binding prototype

The context spine now consumes one snapshot from `SessionJournal`. It reduces
WorkState from the original rows and passes only verified episodes to history,
evidence visibility, and pressure. Rejected rows remain on disk and produce a
provenance gap containing only their position and a reason. Since those
consumers use a single cutoff, a later range must start exactly where verified
coverage ends; overlaps and gaps do not advance it.

The rehearsal records a scratch basename and `source_sha256` (64 lowercase hex
digits). Replay reads a session-local regular file without following symlinks,
hashes the bytes read, and compares them to the exact covered span. The spill
encoding is a compact UTF-8 JSON array with no final newline: preserve journal
row and object-field order, omit episode rows. For older rows without that
provenance, the original dialogue stays inline. This reader uses Linux
descriptor-based containment and refuses episodes where that containment is
unavailable. A verified spill does not attest to the episode prose.

`reopened_episode_rejects_foreign_spill_with_matching_digest` generates its
control with the existing test-only pressure path and append, then changes only
the source and digest in a separate copy. Both projections run without a
provider. No production writer, new retention policy, or activation is part of
this prototype.
