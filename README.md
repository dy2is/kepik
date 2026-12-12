<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/banner-light.svg" />
    <img alt="Kepik" src="docs/assets/banner-dark.svg" width="520" />
  </picture>
</p>

# Kepik 🦔

A personal agent harness written in Rust — daemon-first, journaled, anti-slop, with a Material 3 Expressive terminal client.

## Workspace Layout

```text
crates/
  kepik-types/     Portable wire frames, RPC/event/subagent contracts
  kepik-core/      Engine, providers, tools/sandbox/receipts, journal, memory spine, quality core
  kepik-daemon/    Local WebSocket server (127.0.0.1:8791) and session actors
  kepik-tui/       Daemon-only Material 3 Expressive terminal client
  kepik-cli/       `kepik` CLI launcher, status, doctor, and quality reporting
  kepik-devtools/  Non-product hygiene, PTY benchmark, and verification tooling
docs/              Roadmap, verified status, architecture, ADRs, and anti-slop research corpus
fixtures/          Deterministic context/memory unit-test fixtures
bench/             Offline chat & provider compatibility fixtures
release/           Build-time protocol and schema contract (`versions.conf`)
```

## Quick Start (Linux / WSL)

> **Platform note:** Filesystem containment (`read`/`write`/`edit`) currently requires Linux (uses `openat2`/dir-fd isolation; Windows containment is tracked in Block 1 of [`docs/ROADMAP.md`](docs/ROADMAP.md)).

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
cargo build --workspace --release --locked
```

Launch Kepik in the current project directory (`--project` is the default: approval-free, journaled `read`/`write`/`edit` confined to the opened project; use `--staged <dir>` for per-write approval or `--read-only` for read-only mode):

```bash
cargo run -p kepik-cli -- launch
```

Check configuration and health without mutating state:

```bash
cargo run -p kepik-cli -- status
cargo run -p kepik-cli -- doctor --json
```

## Documentation

- [`CLAUDE.md`](CLAUDE.md) — project constitution (single source of truth)
- [`docs/ROADMAP.md`](docs/ROADMAP.md) — active 3-block execution plan
- [`docs/STATUS.md`](docs/STATUS.md) — verified current capabilities & test evidence
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — codebase & runtime map
- [`docs/README.md`](docs/README.md) — full documentation index
