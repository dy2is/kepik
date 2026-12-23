# Kepik Architecture & Codebase Map

Verified against the workspace on 2026-12-23. Always verify line-level details against the source before editing.

## Workspace Crates & Binaries

| Crate | Binaries | Role |
|---|---|---|
| `crates/kepik-types` | *(lib)* | Portable wire frames, RPC/event/subagent schemas, build-time contract constants from `release/versions.conf` (`kepik.ws.v1`). Checked on Linux, Windows, and macOS in CI. |
| `crates/kepik-core` | *(lib + 2 probe examples)* | Turn engine (`engine.rs`, `engine/`), provider transports (`provider.rs`, `provider_routes.rs`), tools & sandbox (`tools/`), flat & native journals (`storage/`), memory/context spine (`memory/`), steering ledger, pure quality policy (`quality/`), subagent executor (`engine/subagent_exec.rs`), paused DeepThink (`engine/deepthink/`). |
| `crates/kepik-daemon` | `kepik-daemon` | Local WebSocket server (`127.0.0.1:8791`), per-session actor (`actor.rs`), startup config & effects posture enforcement (`config.rs`), wire event mapping (`wire.rs`), provider catalog (`catalog.rs`). |
| `crates/kepik-tui` | `kepik-tui` | **Daemon-only** Material 3 Expressive terminal client (`app.rs`, `reducer.rs`, `render.rs`, `state.rs`, `theme.rs`, `inspector.rs`, `gate_modal.rs`, `daemon_client.rs`, `recovery_input.rs`). Enforced by `tests/architecture.rs`: zero `kepik-core` dependency, zero direct journal/provider access. |
| `crates/kepik-desktop` | `kepik-desktop` | [Graphical project client](DESKTOP.md). One child daemon per window on an ephemeral loopback port. The client owns presentation and unsent drafts. The daemon owns project access, transcripts and provider selection. |
| `crates/kepik-setup` | `kepik-setup` (shipped as `KepikSetup.exe`) | Windows per-user installer. Checks the bundled executables against the lengths and SHA-256 hashes recorded at build time. |
| `crates/kepik-updates` | *(lib)* | Update channel lookup (Stable / Preview / Nightly) and package verification, from public release metadata only. |
| `crates/kepik-cli` | `kepik` | Product CLI: `launch` (spawns daemon + TUI, defaults to `--project`), `status`, `doctor`, `print-launch`, `report`, `version`, `quality classify`, `quality report`, `install local`, `install status`, `install rollback`, and staged storage inspection commands. |
| `crates/kepik-devtools` | `kepik-devtools`, `no-false-success` | Non-product development/evidence tooling: `fixture-scan`, `model-evidence`, `pty-bench`, `chat-check`, and `no-false-success`. Never shipped as a product surface or gate authority. |

## Runtime Data Flow

```text
kepik launch
  ├─ spawns kepik-daemon (ws://127.0.0.1:8791, KEPIK_HOME=~/.kepik)
  │    └─ SessionActor -> Engine (kepik-core)
  │         ├─ Provider transport (Responses / Gemini / Anthropic / Chat)
  │         ├─ ScopedEffectsToolHost (read / write / edit, dir-fd confined)
  │         ├─ Subagent executor (nested Engine + own child journal)
  │         ├─ Context/memory spine (default ON)
  │         └─ Flat JSONL journal (action -> effect_started -> tool_result)
  └─ spawns kepik-tui (WS client only -> ProjectionReducer -> M3E Render)
```

## Project instructions

The default engine embeds [project_instructions.md](../crates/kepik-core/src/engine/project_instructions.md) at compile time. Edit that file to adjust the wording, rebuild and replace the daemon, then restart it. For a native build run `cargo build --release --locked -p kepik-daemon`. Desktop starts its own daemon when it opens a project.

The context assembler includes these instructions in each ordinary model request. The text consumes input tokens. It adds no separate request, tool call or refusal retry. User messages and tool results stay separate. The legacy path with `KEPIK_CONTEXT_SPINE=0` keeps its original payload. Tool permissions and completion checks are enforced separately.

Run `cargo test --locked -p kepik-core --test completion_honesty` to check the instruction text on the wire and the evidence rules with a local provider fixture.

## Key Environment Variables

| Variable | Default | Purpose |
|---|---|---|
| `KEPIK_HOME` | `~/.kepik` | Daemon state root (legacy `~/.kern` is explicitly refused). |
| `KEPIK_EFFECTS` | `off` (daemon) / `project` (`kepik launch`) | Choose `off`, `staged`, `project` or `machine`. The last adds explicit absolute paths for local file tools. Relative paths stay in the launch project. `on` is refused. |
| `KEPIK_EFFECTS_WORKSPACE` | *(none)* | Disposable workspace required for `staged`; refused under `project`/`machine`. |
| `KEPIK_EXEC_NET` | `isolated` | Sandbox exec network ceiling: `isolated` or `full` (`allow` is refused — no enforcement backend). Settable in Desktop Settings → Project and tools. |
| `KEPIK_EXEC_ROOT` | `project` | `machine` requires `KEPIK_EFFECTS=machine` and Windows MXC. Commands start in the project in either mode. This grant never changes networking. |
| `KEPIK_TOOLS` | `read` | Tool availability (`read`, `off`). |
| `KEPIK_SUBAGENTS` | `off` | Enables model-facing `spawn` tool and child turn execution. |
| `KEPIK_CONTEXT_SPINE` | `on` | Context & memory spine (enabled by default). |
| `KEPIK_REVIEW` | `off` | Optional post-turn completion review. |
| `KEPIK_DAEMON_BIND` / `KEPIK_DAEMON_ENDPOINT` | `127.0.0.1:8791` / `ws://127.0.0.1:8791` | Local daemon loopback bind and client WebSocket endpoint. |
| `KEPIK_BASE_URL` / `KEPIK_API_KEY` / `KEPIK_MODEL` / `KEPIK_PROTOCOL` | pilot default `gemini-4-neon` | Provider endpoint, auth token, model ID, and wire protocol. |
| `KEPIK_TUI_PREFS` | `~/.config/kepik/tui.json` | TUI preferences file path. |

See [Workspace and command access](decisions/006-workspace-access.md) for the launch checks, exclusions, evidence boundaries and platform limits.

## Build & Contract Files

- `release/versions.conf` — single source of protocol (`kepik.ws.v1`), schema version (`1`), and storage contract (`kepik_flat_events_jsonl`), embedded at build time by `kepik-types/build.rs` and `kepik-core/build.rs` (`kepik.version.json`).
- `docs/research/slop/mechanism-register.json` & `symptom-matrix.json` — verified on every `cargo test` run by `crates/kepik-core/tests/anti_slop_register.rs`.

## Modularization Backlog (Known Monoliths)

The following files exceed 4,000 LOC (production code + large inline test modules) and should be split incrementally when touched during Blocks 1–3:
- `crates/kepik-core/src/memory/context_assembly.rs` (~17.5k LOC)
- `crates/kepik-tui/src/reducer.rs` (~9.6k LOC)
- `crates/kepik-core/src/provider.rs` (~7.2k LOC)
- `crates/kepik-core/src/memory/workstate_projection.rs` (~6.2k LOC)
- `crates/kepik-tui/src/render.rs` (~5.9k LOC)
- `crates/kepik-core/src/storage/native_journal.rs` (~5.9k LOC)
- `crates/kepik-daemon/src/daemon.rs` (~5.0k LOC) & `daemon/tests.rs` (~7.9k LOC)
- `crates/kepik-tui/src/app.rs` (~4.9k LOC) & `tests/pty.rs` (~6.0k LOC)
- `crates/kepik-core/src/engine.rs` (~4.2k LOC)
