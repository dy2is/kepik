# Native storage: remaining mutation contract

This is a development handoff, not a new release gate or activation approval.
Master milestone order and `docs/RUST-PORT-STATUS.md` remain authoritative.
All current native mutation APIs are experimental/copied-root only. There is no
CLI apply command and no daemon mutation ownership.

## Implemented boundary

- Versioned native events, stable IDs, strict create/open, locked append,
  streamed prefix verification/incremental parsing, read-only torn-tail retry,
  writer-only archived repair, last-good state on corruption/disappearance.
- Native turn leases, process-local canonical mutex registry and OS lock tests.
- Verified scratch/checkpoint storage, stable checkpoint boundaries, converted
  checkpoint inspection and conservative fork (unsafe positional schemas refuse).
- `plan_restore` / `validate_restore_plan` and read-only `migrate restore-inspect`.
- Staged multi-checkpoint restore with immutable before/source backup evidence,
  progress intent, explicit workspace identity, sorted global path locks,
  checkpoint/journal locks, retirement, atomic prefix+terminal publication.
- Conservative recovery never repeats external changes. Partial progress or
  unexpected files stay pending; already-published journal/archive is idempotent.
- Checkpoint-covered chained undo and effect-free text undo share that transaction.
- `plan_receipt_undo` / validator / `migrate undo-inspect` are **read-only**.
- Staged `undo_exact_edits_staged` implements one narrow uncovered-receipt slice:
  unique UTF-8 old_str/new_str edits only, no active turn checkpoints, commands,
  spawns, line-range inverses or creation deletion. It recomputes inverse bytes
  under locks, stores verified inverse blobs in the existing backup transaction,
  and validates them against source receipt arguments during recovery. Five real
  process-death boundaries, corrupt inverse evidence and unsupported mixtures
  have regressions. No CLI apply or daemon wiring exists.
- Staged `undo_mixed_edits_staged` combines checkpoint targets with **disjoint**
  exact-edit receipt targets in that same transaction. Checkpoints execute
  newest-first before inverses; structural recovery independently verifies the
  selected manifest target set and schedule. Overlapping histories and uncovered
  writes/commands refuse before any workspace change. Six real process-death
  boundaries and a second undo pass; Python/Rust mixed file/mode/report/terminal/
  retirement comparisons match. CLI still exposes inspection only.
- Staged `undo_proven_receipts_staged` additionally accepts receipt-only created
  writes (and exact edits after creation). Deletion requires `executed:true`,
  explicit non-contradictory `created`/`before_missing` proof, matching virtual
  content and no prior path mention/checkpoint history. The original current
  bytes/mode are backed up before deletion; recovery never deletes a recreated
  file. Creation/checkpoint mixtures remain disabled.
- Staged `undo_line_edits_staged` supports qualified LF whole-line range inverses
  with nonempty `expected`/replacement, valid start/end and a unique whole-line
  current match. Ambiguous, empty replacement, CRLF and uncertain range proof
  refuse. A Python receipt fallback bug (new_str -> empty old_str) was corrected
   to restore expected, with two regressions and a completed maintained Python
   rerun (2518 passed, 11 skipped, 1 xfailed).
- `undo_verified_files_staged` combines the qualified slices on disjoint targets:
  checkpoints, exact/range receipts and proven creations in one transaction.
  Five combined process-death points and independent file/mode/message/terminal
  comparisons pass. Overlapping checkpoint/receipt targets still refuse.
- `inspect_native_retention` and CLI `migrate retention-inspect` report only
  orphan/scratch candidates. Strict timestamp IDs, complete global journals,
  archived/backup/import history, exact nested cross-session references, age,
  keep IDs, open turns, leases, restore intents and symlink refusals gate the
  inventory. Incomplete reference evidence clears every candidate. There is
  no delete/apply function and no automatic checkpoint/archive reclamation.
- Mixed and verified-file staged undo now route entirely pre-effect-checkpoint-covered turns to
  the existing checkpoint transaction. Six process-death boundaries and a real
  Python/native fixture pass. Later overlap still refuses; Python accepts and
  restores its post-edit snapshot, so the expanded corpus is truthfully RED at
  336/337. Receipt-only APIs remain strict. Do not relax that refusal solely to
  make the comparison green.
- The independent engine fixture is now 5/5 green for its declared narrow
  semantic projection. Raw provider/internal IDs and lifecycle events remain in
  the report; full engine loop/resume parity remains outside this storage slice.
- The WorkState evidence slice now rebuilds all six narrow journal-derived tables
  and can populate a disposable SQLite cache only with explicit source/branch
  identity. Cache state is never authoritative and is invalidated by identity
  mismatch; full context/knowledge/fileslate integration remains outside this
  native storage contract.
- Read-only WorkState receipt projection also preserves structural verdicts,
  exit/error/evidence facts, absorbed request costs and state-tool exemptions.
  Full reducer and post-undo runtime/cache integration remain incomplete.
- A narrow common exec fingerprint/coalescing slice is qualified; complete Python
  salient-target/path extraction and cache fast/tail replay are not yet ported.
- The current hot/cold undo probe compares Python tuple fields to Rust JSON arrays
  at the wire boundary without dropping fields. Cache-fast/cache-tail planning
  and rehydration ARE implemented as library primitives with prefix-digest
  reverify and every-prefix-boundary tests (the ledger's WorkState cache
  follow-up is accurate; an earlier version of this line was stale); they
  remain intentionally unwired from engine/daemon, and the Rust v3 cache
  envelope is not the Python work.sqlite3 contract.
- Pure recall ranking is available only as a read-only memory primitive for staged
  evidence; it does not make SQLite or the native cache authoritative and does
  not inject results into the daemon/TUI.
- Pure structured ledger extraction is likewise staged/read-only and preserves
  provenance; it does not promote assistant claims or write project memory.
- Pure anti-circularity filtering is staged/read-only and does not inject memory
  into the daemon/TUI or make recall state authoritative.
- The combined pure `recall()` entrypoint is also staged/read-only; it merges
  atoms and ledger projections only and has no daemon/TUI injection path.
- Experimental staged project-memory writes are qualified only on private
  canonical-schema copies; source backups remain immutable and no live memory,
  daemon or CLI writer is connected.
- Pure WorkState snapshot rollback matches Python status transitions but is not
  the journal reducer, a SQLite cache, or transaction integration.

## Next: expand uncovered receipt application carefully

Do not create an artificial checkpoint after an effect and pretend it was a
pre-effect snapshot. Do not execute serialized inverse steps supplied by a caller.

1. Acquire the native turn lease and rebuild the receipt plan from fresh journal
   truth. Reject any refusals, unsupported effects, duplicate/mismatched receipts,
   redacted arguments, unknown statuses or unqualified pointer formats.
2. Preserve the implemented exact-edit slice and scope each addition explicitly.
   Overlapping checkpoint histories and unqualified newline/range inverses still
   refuse. Disjoint checkpoint/exact/range/creation mixtures are implemented by
   an explicit staged API; narrower entrypoints retain their previous scope.
   Do not turn the broad inspection readiness flag into apply authorization.
3. Hold target locks in sorted normalized path order, then checkpoint/journal
   process and OS locks. Revalidate source/checkpoint/workspace/file identities
   under that lock set. Do not invert lock order to checkpoint -> path.
4. Recompute inverse bytes from original source arguments and verified current
   content. Bind each original action/result stable ID and args hash. A proposed
   deletion needs explicit creation evidence plus no prior-file evidence; old
   Python absence-of-history heuristics alone are insufficient proof.
5. Extend the **existing** native restore transaction, not a second effect loop.
   Persist verified desired inverse blobs alongside before-state/source backups;
   bind their hashes and operation metadata into immutable backup evidence and
   progress intent before changing any external file.
6. Persist completion only after verified target bytes/modes. A crash after an
   effect but before its cursor is durable stays pending; recovery never guesses
   completion or repeats the inverse. Commit requires all cursors and desired
   world evidence, not only a matching final file hash.
7. Preserve the source tail, IDs, historical provenance and wseq; cut journal last
   with the correct `undo` marker, retaining earlier boundary checkpoints.
8. Add actual process-death tests at every publication boundary, including
   mixed file/checkpoint failures, archive collisions, source drift, workspace
   root replacement, partial retirement and corrupt before/desired backups.
9. Compare actual Python and actual native outputs from identical pre-state in
   the hermetic runner. Compare removed text/media/steering, report effects,
   bytes/modes, retained IDs, archives, terminal and second undo.

## Full WorkState dependency

`memory/workstate_rollback.rs` transforms a declared snapshot only. Finish the
ordered journal reducer and canonical snapshot schema before calling it runtime
parity. Journal remains truth. Unknown fields and record IDs/wseq survive;
rolled-back records are status-marked, never erased. Cache signatures must
invalidate on branch changes, and cache corruption must never replace events.
Test cold, hot, crash and post-undo projections against Python independently.

Progress (11 November 2026): the reducer now folds `objective`/`user`/`wstate`
(stable anchor, first-meaningful-user fallback, sticky conflicts, integer/bool
census, held_watermark merge) with Python-exact text coercion, and the
snapshot/cache carry objective/objective_ev/conflicts/last_census; hermetic
corpus cases compare the anchor and full census against the oracle.

Progress (12 November 2026, SYN-07 S1): the decision/hypothesis/note folds now
match the oracle for authority rank (`fold=1`), restate truthy guards, stable
creation `ev` anchors, unique id-less hypothesis ids (`next_hypothesis` counter),
create/restate attempt semantics, Python-exact `one_line`/`norm_text`/`str(v or "")`
coercion, and per-record `wseq` honoring. The global `wseq` counter is Python-exact
for `{task,todo,note,hypothesis,decision}` journals only (scoped parity). Cache
envelope `/4` carries the new `wseq` columns + `next_hypothesis` meta key; old
caches are refused into full journal replay. Still unfinished before runtime
parity: `episode`/absorb_span dispatch, `tidy()`, canonical fingerprint
salient-target extraction, per-record wseq honoring for attempt/held (their bump
sites), held record completeness/merge, receipt-derived attempts + the attempt
ledger, the canonical next-dict/constraints/census snapshot meta (the Rust snapshot
keeps the scalar `next` + `projected_tables` marker), Python work.sqlite3
cache-schema policy, and crash (torn-tail → fold) projection comparisons.

## Known evidence gaps

- Independent five-case engine collector is intentionally red: clean and Unicode
  text match; read batch/missing read/denied edit expose call-ID, FileSlate,
  diagnostic and refusal-taxonomy differences. Do not normalize them away.
- Clean exact-commit Python suite passes locally, but signed approvals, all public
  CLI contracts, version policy, installed-suite matrix and platform qualification
  remain. Archive-only test failures are retained separately.
- Linux lock/crash tests do not qualify Windows/macOS filesystem behavior.
- One-time conversion integrity does not imply native-live readiness. Original
  personal data remains untouched; do not activate storage or remove Python.
