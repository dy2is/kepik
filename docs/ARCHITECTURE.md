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

### Conversation replies

Clients can set `reply_parts: true` on `attach`, `state`, `history` and
`subagent_thread`. Small replies and older clients keep one response.
Above 4 MiB the daemon sends successive responses with the original IDs.
Each result contains `_kepik_part` (UTF-8 byte offset from zero),
`total_bytes` and `data` (up to 4 MiB of the serialized result).
Join one result per socket, in order, and parse it once at the exact
length. Discard incomplete replies on disconnect. The limit is 256 MiB.
The daemon takes one snapshot and queues it before live events.

During a turn, `provider_retry` announces waits of at least one second.
It carries the turn ID, `class`, optional `status`, `attempt` and `delay_ms`.
`attempt` counts the retries of the current request, not of the whole turn.
The next request ends the wait. Terminal errors use `http_status` and
a known `provider_code` when available. Neither field controls retries.

## Direct Gemini route

A Google API key uses `streamGenerateContent` with the same tools as the other routes ([gemini.rs](../crates/kepik-core/src/provider/gemini.rs)).

- Every part of a reply with calls, signatures included, goes back unchanged for the rest of the turn, to the same account and model only. It lives in memory and is never journaled. The signature of a final reply is not kept.
- In the running turn, a call without a signature, for example after a restart, carries Google's documented skip value. This applies only to the model IDs in the level table.
- Reasoning levels come from Google's table by exact model ID. The person can set others for one model. An ID outside the table gets no `thinkingConfig` unless the person picks a level.
- No output limit is sent unless the person sets one, because thinking counts against it. The input budget still leaves room for the output limit in Google's catalog.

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
| `KEPIK_SUBAGENTS` | `off` | Enables background `spawn` and `wait_agent` for model-driven child turns. |
| `KEPIK_CONTEXT_SPINE` | `on` | Context & memory spine (enabled by default). |
| `KEPIK_REVIEW` | `off` | Optional post-turn completion review. |
| `KEPIK_DAEMON_BIND` / `KEPIK_DAEMON_ENDPOINT` | `127.0.0.1:8791` / `ws://127.0.0.1:8791` | Local daemon loopback bind and client WebSocket endpoint. |
| `KEPIK_BASE_URL` / `KEPIK_API_KEY` / `KEPIK_MODEL` / `KEPIK_PROTOCOL` | pilot default `gemini-4-neon` | Provider endpoint, auth token, model ID, and wire protocol. |
| `KEPIK_TUI_PREFS` | `~/.config/kepik/tui.json` | TUI preferences file path. |

See [Workspace and command access](decisions/006-workspace-access.md) for the launch checks, exclusions, evidence boundaries and platform limits.

### Background child turns

With subagents enabled, `spawn({"objective":"Inspect the client"})` returns a turn-local ID such as `sub_1`. Its successful receipt confirms launch only. Use separate calls for independent work. Adjacent readers can also exchange peer messages. The parent keeps every tool while they work: it can plan, edit, run commands, call MCP or request another model response. The main conversation can run any number of children at once. A child that delegates further may have four running. A leading `/solo` removes both tools for that turn.

| Call | What the next model request receives |
| --- | --- |
| `wait_agent({"id":"sub_1"})` | One report, including any failure or cancellation |
| `wait_agent({"ids":["sub_2","sub_1"]})` | Both reports in the requested order |
| `wait_agent({})` | Every report the parent has not collected yet |
| `wait_agent({"timeout_ms":5000})` | Ready reports and pending IDs after at most five seconds of waiting |

The model can briefly describe its reason for waiting in the same response. A timeout or a new message from the user returns early and keeps the pending children alive. Completed reports remain selectable by ID. One call returns about 80,000 characters at most and lists the remaining finished IDs in `more`. If the parent tries to finish early, the engine collects unclaimed reports for synthesis subject to the turn budget. Provider attempts share the root request allowance across children, retries and later batches. The root keeps a final response slot.

Omitted mode resolves to `ro` even with full file access. Explicit `rw` requires the existing approval-free project or machine file grant. Writers run beside their siblings and their parent. Every edit checks the text it replaces, so a conflicting change is refused instead of overwritten. A command that ran while a writing child was active is not recorded as a quality check, and the parent is told to run it again. A child's shell remains disabled. The engine owns child futures and journals progress and terminal usage separately from launch receipts. Stop settles the running children. Play can continue validated interrupted readers in their existing sessions and still delivers reports that finished before the stop. It never automatically repeats a writer. After a crash, recovery records the lost children as aborted.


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
