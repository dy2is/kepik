# `kepik` CLI (`kepik-cli`)

`kepik` is the Rust personal agent harness CLI.

## Usage

- `kepik` (or `kepik launch [options]`) starts `kepik-daemon` and opens `kepik-tui` in the current directory.
- `kepik doctor [--json]` checks runtime environment, paths, and daemon status (read-only).
- `kepik status [--json]` prints read-only startup posture and configuration.
- `kepik quality classify` / `kepik quality report` run deterministic quality diagnostics.
- `kepik install local|status|rollback` manage atomic local binary installations with SHA-256 verification.
- `kepik version` (`--version`, `-V`) prints version and protocol metadata.
- `kepik --help` (`-h`) prints usage without touching state.

Unknown commands, invalid arguments, and refused configurations exit **2** (`InvalidInput`). Operational failures exit **1**.
