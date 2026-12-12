# Experimental Rust control plane

`cargo run -p kern-cli -- --help` lists the supported commands. This binary is
not the public Python `kern` dispatcher and does not start an agent or daemon.
The Rust port remains release **NO-GO**.

## Read-only diagnostics

- `doctor` prints the local state-root inventory.
- `doctor --json` prints the same inventory as JSON, including the protocol and
  schema versions, `state_mutated:false`, and `native_live_authority:false`.
- `version`, `--version`, and `-V` print the Rust package, protocol, and schema
  versions.
- `--help` and `-h` print usage without creating runtime state.

`doctor` accepts only the optional `--json` switch. Unknown arguments, missing
required arguments, and other invalid inputs exit **2** (`InvalidInput`). Other
operational or data failures exit **1**. Error messages go to stderr; rejected
`doctor` arguments produce no report on stdout. A valid `doctor` invocation
exits **0** even if its inventory has `ok:false` because the root or sessions
are absent. This inventory is not a runtime-health or release-readiness verdict.

The state root is `KERN_HOME`, or `~/.kern-rust-native` when unset. Diagnostics
never create a missing state root. They do not probe the daemon or providers.

## Explicit staged conversion only

`migrate inspect`, `root-inspect`, `verify`, `root-verify`, `restore-inspect`,
`undo-inspect`, and `retention-inspect` are read-only. Import and stage commands
require explicit source and destination paths. They write only staged copies;
they do not activate native storage or make it live authority. There is no
restore, undo, retention-delete, or runtime-activation apply command.

## M4 parity limits

Python remains the behavior reference and maintained public dispatcher. Rust
still lacks its interactive/headless/probe interfaces, settings and bootstrap
contracts, source/stale-daemon diagnosis, auth, check-update/update/restart,
and runtime-selection/legacy escape-hatch controls. Rust doctor JSON and the
staged migration vocabulary are experimental extensions, not complete Python
CLI parity. See `../../docs/RUST-PORT-STATUS.md` for gate status.
