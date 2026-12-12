# W145 — Offline preflight for the pinned installer inputs

W137 tested a synthetic POSIX install pointer. W145 answers a separate K4/K10
question: do the three actual composer-key preview binaries match the inputs
qualified by the independent W138 build? This fixture stops before a pointer
or install transaction. It does not call or modify the W140 transaction fixture.

## Reproduce

On Linux x86-64, use Python 3.11+ and a local `/var/tmp` with at least 64 MiB
free. Start at the repository root. Set `PREVIEW` to the existing verified
composer-key preview directory and `EVIDENCE` to the independent W138
`artifacts.json` file, not to a manifest generated from the preview:

```sh
PREVIEW='/absolute/path/to/verified-preview'
EVIDENCE='/absolute/path/to/independent-w138/artifacts.json'
cargo run -p kern-devtools -- install-preflight "$PREVIEW" "$EVIDENCE"
```

The script opens the inputs read-only. It copies the three binaries and three
metadata files to a fresh, effective-user-owned `0700` directory under
`/var/tmp`. It works on those copies, creates separate private negative cases,
and cleans up its own scratch directory on normal completion or an ordinary
failure. It does not copy, read, or run preview helper scripts. Run only against
the two known captures in trusted parent directories; this is not a
hostile-directory or concurrent-writer test.

The pins are in the fixture, not learned from the inputs. The accepted tree is
`076f0f6692852634dad1bc3a05a4624cc0885aca` (base commit
`6a5d13e9b6922c22a0a94820819a82c7ca47ab9a`). The preview `TREE`, preview
`SHA256SUMS` entries for `kern-cli`, `kern-daemon`, and `kern-tui`, and W138
`artifacts.json` must match those pins. The two helper rows in `SHA256SUMS` are
recognized but their digests are not certified. Each binary must be a single-link
regular file with exact `0500` mode and the pinned byte count and SHA-256. The
target label `x86_64-unknown-linux-gnu` comes from W138's recorded build host;
the fixture checks for a Linux x86-64 host and reads each copy's ELF64
little-endian x86-64 PIE header and GNU/Linux interpreter field. It does not
invoke that interpreter.

## Interpret the result

Expect exit `0` only after three artifact passes, ten expected refusals and the
final `PASS W145 offline artifact preflight` line. Each negative checks its
specific refusal reason: wrong tree, mismatched independent evidence, mismatched
preview checksum list, wrong ELF target, wrong mode, one-byte same-size tamper,
truncation, missing binary, symlink to otherwise valid bytes, and a FIFO. A bad
input or a negative case that unexpectedly passes makes the whole run fail.
For a separate exit-status check, point `EVIDENCE` at a nonexistent file in the
same directory; expect `REFUSED W145` and exit `1`.

On the supplied captures, the command above exited `0` with all ten expected
refusals and these accepted byte counts:

| Binary | Bytes | Mode |
| --- | ---: | --- |
| `kern-cli` | 7,921,432 | `0500` |
| `kern-daemon` | 19,454,112 | `0500` |
| `kern-tui` | 4,941,896 | `0500` |

The separate missing-evidence run exited `1`. Before/after `sha256sum` and
`stat` comparisons for the six supplied files found the same digests, modes,
sizes and link counts. No build or binary execution was part of this run.

This is identity and input-refusal evidence for one preview, not signature
verification, source-to-binary proof, runtime compatibility, or release
approval. It does not install, update, replace paths, operate a supervisor,
touch a user prefix or user state, read credentials, contact a network, change
global config, or enable daemon effects. It proves neither install/crash
durability nor state rollback, and leaves both K4 and K10 open.
