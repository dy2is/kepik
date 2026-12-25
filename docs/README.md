# Kepik Documentation Index

**Authority:** [`CLAUDE.md`](../CLAUDE.md) at the repository root is the single constitution. Everything under `docs/` is supporting reference; when documents conflict, `CLAUDE.md` wins.

## Start Here

| Document | Purpose |
|---|---|
| [`ROADMAP.md`](ROADMAP.md) | Dated 3-block plan (baseline 2026-12-11, last slice entry 2026-12-12). A snapshot of intent, not current state: verify progress against the source. |
| [`STATUS.md`](STATUS.md) | Dated snapshot (last entry 2026-12-16): working capabilities, test counts and open gaps as of that date. |
| [`DESKTOP.md`](DESKTOP.md) | Desktop setup, product decisions and design review. |
| [`SETTINGS.md`](SETTINGS.md) | Settings, permissions, providers and account handling in Desktop and the terminal. |
| [`MCP.md`](MCP.md) | Streamable HTTP and stdio MCP servers: `mcp.json`, the `KEPIK_MCP_STDIO` opt-in, lazy `mcp_search`/`mcp_call`, `mcp_install` and approval rules. |
| [`PLANS.md`](PLANS.md) | Subscription connections: connecting plan accounts in Desktop and the terminal. (Expected to be renamed later; linked here under its current name.) |
| [`REPO-SETUP.md`](REPO-SETUP.md) | Repository setup checklist: the labels and GitHub configuration the issue flow expects, and what is still manual. |
| [Material 3 Expressive field guide](design/material-3/README.md) | Start here for interface decisions, all ten color schemes, component recipes, worked examples and verification. |
| [`ARCHITECTURE.md`](ARCHITECTURE.md) | Map of `kepik-*` crates, binaries, env vars, and protocol. |

## Architectural Decisions (`decisions/`)

| Document | Decision |
|---|---|
| [`decisions/001-project-effects.md`](decisions/001-project-effects.md) | Standing 2026-12-10 authorization: approval-free `read`/`write`/`edit` inside the launch directory with sub-agent parity and full journaling. |
| [`decisions/002-in-doubt-settlement.md`](decisions/002-in-doubt-settlement.md) | Fail-closed settlement for in-doubt writes via `/recover call=decision`. |
| [`decisions/003-subagent-wiring.md`](decisions/003-subagent-wiring.md) | Engine-owned subagent turn runner, caps, wire projection, and child isolation. |
| [Bounded execution](decisions/004-bounded-exec-proposal.md) | Process supervision and sandbox boundaries. |
| [Operator override](decisions/005-operator-override.md) | How explicit operator decisions affect a turn. |
| [Workspace access](decisions/006-workspace-access.md) | Project identity, file scope and network policy. |
| [Command and retry reliability](decisions/007-command-and-retry-reliability.md) | Shell lifetime, truthful receipts and provider backpressure. |

## Topical Directories

| Directory | Contents |
|---|---|
| [`research/slop/`](research/slop/README.md) | Anti-slop research corpus, CI-checked `mechanism-register.json` & `symptom-matrix.json`, and [`IMPLEMENTATION-STATUS.md`](research/slop/IMPLEMENTATION-STATUS.md). |
| [`tui/`](tui/TUI-DESIGN-SPEC.md) | Material 3 Expressive TUI design specification (`TUI-DESIGN-SPEC.md`). |
| [`contracts/`](contracts/) | Core engine cancellation and native-storage contracts. |
| [`providers/`](providers/) | Native provider engineering contracts (OpenAI Responses, Gemini, Anthropic, entitlements, route admission); dated market snapshots live in `providers/research/`. |
| [`qualification/`](qualification/) | Launch guide (`KEPIK-LAUNCH.md`), PTY latency observations, French chat checks, and offline rehearsal records. |
| [`tui-review/`](tui-review/) | Frozen terminal visual review HTML. |
| [`assets/`](assets/) | Banners and icons for `README.md`. |

*(Historical Python-era audits, handovers, and merged lane logs were archived under Git tag `archive/pre-kepik-cleanup`.)*
