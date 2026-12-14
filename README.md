<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/banner-light.svg" />
    <img alt="Kepik" src="docs/assets/banner-dark.svg" width="680" />
  </picture>
</p>

# Kepik

A personal agent harness written in Rust — daemon-first, journaled, receipt-verified, anti-slop, with a Material 3 Expressive terminal client for **Windows** and **Linux / WSL**.

**[Windows x64 previews on GitHub](https://github.com/dy2is/kepik/releases)** · Download **Kepik-windows-x64.zip** and extract it before running **KepikSetup.exe**. Manual previews have GitHub provenance and no Windows publisher signature. [Verification and installation](release/README.md)

## Highlights

- **[Desktop preview](docs/DESKTOP.md)** for Windows and graphical Linux / WSL. Run `kepik-desktop .` to ask questions, edit files and inspect tool results in the same conversation.
- **Root-confined tools (Linux & Windows):** `read`, `write`, `edit`, `glob`, `grep`, `list_dir` with native OS containment (Linux `openat2`/dir-fd + Windows NTFS reparse-point/verbatim/ADS/DOS-device guards), plus Bubblewrap-sandboxed `exec` on Linux.
- **Anti-slop & honest completion:** Engine-owned `ChangeSet`, `CheckRunner`, deterministic receipt-bound `CompletionHonestyGate` (0 extra model tokens), mid-turn objective reconciliation, and calibrated advisory craft checks.
- **Anti-bloat MCP Streamable HTTP:** Configure servers in `~/.kepik/mcp.json`; Kepik exposes only 2 compact meta-tools (`mcp_search` + `mcp_call`) so dozens of remote MCP tools never bloat the prompt.
- **Direct providers or local proxy:** First-party OpenAI Responses (`OPENAI_API_KEY`), Google Gemini (`GEMINI_API_KEY`), and Anthropic Messages (`ANTHROPIC_API_KEY`), or any OpenAI-compatible proxy via `KEPIK_BASE_URL`.
- **Fast M3E TUI:** TrueColor Windows 11 native accent/theme support, Linux Matugen support, sub-millisecond frame rendering, per-card click expand/collapse, and 33/33 live slash commands.

## Workspace Layout

```text
crates/
  kepik-types/     Portable wire frames, RPC/event/subagent contracts
  kepik-core/      Engine, providers, tools/sandbox/MCP/receipts, journal, memory spine, quality core
  kepik-daemon/    Local WebSocket server (127.0.0.1:8791) and session actors
  kepik-tui/       Daemon-only Material 3 Expressive terminal client
  kepik-desktop/   Native graphical project client with its own local daemon
  kepik-cli/       `kepik` CLI launcher, doctor, quality reporting, and atomic local install/rollback
  kepik-devtools/  Non-product hygiene, offline R1 lab, PTY benchmark, and verification tooling
docs/              Roadmap, verified status, architecture, ADRs, and anti-slop research corpus
fixtures/          Deterministic context/memory unit-test fixtures
bench/             Offline chat & provider compatibility fixtures
release/           Build-time protocol and schema contract (`versions.conf`)
```

## Quick Start

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
cargo build --workspace --release --locked
```

Install locally with SHA-256 verification and atomic rollback:

```bash
./target/release/kepik install local --from ./target/release
```

Then inside any project directory, simply run:

```bash
kepik
```

## Settings and accounts

Press **F2** or enter `/settings` to change appearance and agent limits.
Use `/connect` to sign in, add a key, or choose a provider and model.
See [Settings and provider accounts](docs/SETTINGS.md) for billing, supported
providers, keyboard shortcuts and encrypted storage on Windows and WSL.

## Turn budgets

A parent turn defaults to 120 model steps, including the final answer. A step
can request several tools together. Set `KEPIK_MAX_STEPS` to a positive integer
before starting the daemon to change the limit. A child uses its own spawn
budget (50 steps by default, configurable from 5 to 120). Request and time
limits still apply. When a budget runs out, Kepik records the completed tool
results and stops before the next request. Repeating an identical effect can
stop the turn earlier.

Native Windows project sessions use the six workspace tools. Shell execution
requires Linux or WSL with Bubblewrap. Files outside the project, including
external session histories, are outside the workspace grant.

## Documentation

- [`CLAUDE.md`](CLAUDE.md) — project constitution (single source of truth)
- [`docs/ROADMAP.md`](docs/ROADMAP.md) — active 3-block execution plan
- [`docs/STATUS.md`](docs/STATUS.md) — verified current capabilities & test evidence
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — codebase & runtime map
- [`docs/README.md`](docs/README.md) — full documentation index

## License & Attribution

Licensed under the **GNU Affero General Public License v3.0 or later (`AGPL-3.0-or-later`)**.
See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE). Any redistribution, derivative work, or network deployment must retain attribution to **dy2is** (`https://github.com/dy2is/kepik`).
