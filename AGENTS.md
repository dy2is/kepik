# Agent Instructions — Kepik 🦔

`CLAUDE.md` is the single source of truth. Read it first; if anything conflicts, `CLAUDE.md` wins.

## Working Rules

- **Language:** technical English for code, commits, docs, TUI, and logs; reply to the user in their language (French or English).
- **Evidence only:** never claim a pass or fix without citing the exact command and observed output. Prove critical guards with mutation checks (removing the guard fails the test).
- **Safety:** never run `git reset --hard` or `git clean -fd`; never touch `~/.kern`; never commit secrets, tokens, or session journals; never push without explicit approval.
- **Architecture:** `kepik-tui` is strictly daemon-only (no `kepik-core`, no local engine/journal/provider). Default daemon endpoint is `ws://127.0.0.1:8791`; default state root is `~/.kepik` (`KEPIK_HOME`).
- **Effects posture:** `kepik launch` defaults to `KEPIK_EFFECTS=project` (approval-free `read`/`write`/`edit` inside the launch directory, journaled, plus sandboxed `exec` when the platform sandbox qualifies; sandboxed commands are network-isolated unless `KEPIK_EXEC_NET=full`). `machine` adds explicit local absolute paths, `staged` keeps per-effect approval in a disposable workspace, and raw `kepik-daemon` defaults to `off`.

## Interface work

For a new design task or a context handoff, use the [Material 3 Expressive field guide](docs/design/material-3/README.md). Read the short entry point and the chapters relevant to the task.

## Workspace Crates

`kepik-types` · `kepik-core` · `kepik-daemon` · `kepik-tui` · `kepik-desktop` · `kepik-setup` · `kepik-updates` · `kepik-cli` (`kepik`) · `kepik-devtools` (non-product tooling). See `docs/ARCHITECTURE.md` and `docs/ROADMAP.md`.

## Verification Commands (WSL)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
cargo build --workspace --release --locked
```

Focused runs:
- `cargo test -p kepik-core <filter> --locked`
- `cargo test -p kepik-daemon <filter> --locked`
- `cargo test -p kepik-tui --test tui_tests --locked`
- `cargo run -p kepik-cli -- doctor --json`
