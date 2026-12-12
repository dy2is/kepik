# W162 — Offline artifact switch rehearsal

W162 exercises the POSIX pointer switch with real copies of two distinct
release builds. It extends the
[synthetic transaction fixture](../../crates/kern-devtools/src/install.rs) (`kern-devtools install-transaction`)
and the [W145 artifact
preflight](KEPIK-W145-ARTIFACT-PREFLIGHT.md) without changing either. This is one
part of [K10](KEPIK-QUALIFICATION-PLAN.md#keep-partial-proofs-distinct), not a
live installer or a data restoration procedure.

## Reproduce

Use Linux x86-64, Python 3.11+, and at least 128 MiB free under `/var/tmp`.
Provide the read-only W154 copied artifact directory, the W138 preview
directory, and each build's separate `artifacts.json` from its verification
capture. Do not generate evidence from the copy under test. Both builds are
required for this two-version run; failure to verify W138 does not substitute
W154 for the previous version.

```sh
W154='/absolute/path/to/wave/w154-artifacts'
W154_EVIDENCE='/absolute/path/to/w154-verification/artifacts.json'
W138='/absolute/path/to/w138-preview'
W138_EVIDENCE='/absolute/path/to/w138-verification/artifacts.json'
env -i LC_ALL=C cargo run -p kern-devtools -- install-rehearsal \
  --w154 "$W154" --w154-evidence "$W154_EVIDENCE" \
  --w138 "$W138" --w138-evidence "$W138_EVIDENCE"
```

The script compares each capture and independent manifest to fixed tree,
byte-count and SHA-256 pins in the fixture. W154 `tree.txt` and `artifacts.json`
and W138 `TREE` and binary rows in `SHA256SUMS` must agree. It checks that all
six binaries are single-link regular files with mode `0500` and the expected
ELF64 x86-64 header and GNU/Linux interpreter field. It does not open the
preview helper scripts or execute any artifact.

Only after both captures pass does it create an effective-user-owned `0700`
scratch directory with a fresh prefix and fabricated sibling state. There is
no writable destination argument. The script stages each version with its own
pin-derived manifest, syncs the files and directories, and replaces one
regular pointer file with `rename` semantics on the same filesystem. It
rechecks the expected selected version and the destination version against
their pins before publishing; stale or damaged control data is never repaired
by the switch. Use only trusted, quiescent input directories. The ordinary
exit path cleans up only the new scratch directory; interrupting the harness
itself can leave that private directory behind.

## Interpret the result

- The first switch selects W138; staging W154 leaves the former pointer
  unchanged. A normal update selects W154; a normal rollback restores the
  original pointer **bytes** and verifies all three files of both retained
  versions. It does not restore the pointer's original inode.
- In each direction, a Python child is killed after syncing the pending
  pointer but before replacement, then in a separate run after replacement
  but before syncing the parent directory. The parent reopens and verifies
  both versions. Before replacement, only the unchanged former pointer is
  active; an additional switch refuses the stale pending file. After
  replacement, only the new complete version is active. The harness removes
  its own verified pending test residue; this is not a recovery command.
- The 21 expected refusals cover missing, malformed, oversize, linked, stale
  or wrong-mode pointer data; malformed, wrong-tree, linked or self-certified
  manifests; and missing, truncated, same-size tampered, wrong-mode, linked or
  nonregular ELF files. Refusals preserve the pointer, pending file and prefix
  inventory, including when either selected or former payload is damaged at
  rollback. Fabricated sibling state retains its bytes, inventory, ownership,
  modes, inodes and modification/change times. Read access times are excluded.

Expect exit `0` and `PASS W162 disposable artifact rehearsal`. A missing,
invalid or non-independent input, failed verification, or an unexpectedly
successful negative case instead fails the run.

This demonstrates process-interruption visibility on one running Linux
filesystem, not power-loss durability, concurrent-writer safety or protection
against hostile path races. It does not qualify archives, executable/runtime
compatibility, supervisor health or restart, source-to-binary reproducibility,
or state backups and restoration. It does not touch a live prefix, `PATH`,
user state, credentials, providers or daemon effects.
