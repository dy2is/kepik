# Kepik 🦔 — Project Constitution

`CLAUDE.md` is the single source of truth for this repository. When any supporting document conflicts with this file, `CLAUDE.md` wins.

## Goal

Build **the best personal agent harness in Rust**, with first-class provider APIs, zero AI slop, and engine-backed truth. Kepik is a clean Rust-only product — not a Python port and not a clone of its retired predecessor (`kern`).

> *Kepik is a little hedgehog that keeps watch at night, quill by quill — never a false move. He takes three times as long as everyone else, but by morning everything is in its place. He never says why he was right. He was right.*

## Identity & Naming (100% Kepik)

- **Product & CLI binary:** `kepik` (`kepik-daemon`, `kepik-tui`, `kepik-devtools`, `no-false-success`).
- **Workspace crates:** `kepik-types`, `kepik-core`, `kepik-daemon`, `kepik-tui`, `kepik-cli`, `kepik-devtools`.
- **Environment variables:** `KEPIK_*` (`KEPIK_HOME`, `KEPIK_EFFECTS`, `KEPIK_MODEL`, `KEPIK_BASE_URL`, `KEPIK_API_KEY`, `KEPIK_DAEMON_BIND`, `KEPIK_DAEMON_ENDPOINT`, `KEPIK_SUBAGENTS`, `KEPIK_CONTEXT_SPINE`, etc.).
- **Default state & config paths:** `~/.kepik` (state), `~/.config/kepik/tui.json` (TUI prefs), protocol `kepik.ws.v1`.
- **Legacy refusal guard:** Kepik must never read, write, or cut over into legacy `~/.kern`. Always keep the refusal guard on `~/.kern`.
- **Never introduce `kern`, `wright`, `wright-core`, or Python runtime code.**
- **CLI default & no migration CLI:** Bare `kepik` launches the daemon + TUI directly (`launch` is the default command); there is NO legacy `kern` migration CLI — never reintroduce `migrate` subcommands.

## Language Convention

- **Code, identifiers, comments, commits, docs, TUI strings, CLI messages, and logs:** clear technical English.
- **Replies to the user:** reply directly in the language the user writes (French or English). There is no separate translator layer.

## Workspace Boundaries

- `crates/kepik-types` — portable wire frames, RPC/event/subagent schemas, build-time contract constants (`release/versions.conf`).
- `crates/kepik-core` — engine, providers, tools/sandbox/receipts, journal & native storage, memory/context spine, quality policy, subagent execution.
- `crates/kepik-daemon` — WebSocket server (`127.0.0.1:8791`), per-session actors, config & posture enforcement, provider catalog.
- `crates/kepik-tui` — **daemon-only terminal client** (no `kepik-core` dependency, no local engine, journal, provider, or effect queue).
- `crates/kepik-cli` — product CLI (`kepik [launch]`, `status`, `doctor`, `install`, `version`, `quality`).
- `crates/kepik-devtools` — non-product development/evidence tooling (`fixture-scan`, `model-evidence`, `pty-bench`, `chat-check`, `no-false-success`). Never a shipped product surface or gate authority.

## Material 3 Expressive reference

For interface work or after a context handoff, start with the [local Material 3 Expressive field guide](docs/design/material-3/README.md). Its decision tables, component recipes, worked examples and verification steps are portable across tools. Check the linked primary source when the platform, version or implementation detail matters.

## TUI Design Requirement (Non-Negotiable)

`kepik-tui` must remain **Material 3 Expressive (M3E)**: semantic M3 roles, Matugen/theme-role palettes, tonal surfaces, and expressive motion that reinforces state without distracting from reading. The canonical spec is [`docs/tui/TUI-DESIGN-SPEC.md`](docs/tui/TUI-DESIGN-SPEC.md); never remove or weaken the existing M3 Expressive rank checks in `kepik-tui` tests.

## Effects & Authorization Rules (Standing User Decision, 2026-12-10)

See [`docs/decisions/001-project-effects.md`](docs/decisions/001-project-effects.md) for the full contract.

**Authorized:**
- `read`, `write`, and `edit` inside the directory Kepik is launched in (the opened project), **without per-write manual approval**, via `KEPIK_EFFECTS=project` (the default of `kepik launch`).
- **Sub-agent parity:** a `mode=rw` child inherits the exact same approval-free workspace grant as its parent, rooted in the same launch directory, with its own durable receipts in its own journal.
- **Full journaling:** every mutation writes an action row before the effect, an `effect_started` boundary, and one truthful terminal receipt. In-doubt writes fail closed and settle explicitly via `/recover call=applied|not_applied|unknown`.
- Raw `kepik-daemon` defaults to `KEPIK_EFFECTS=off`; `KEPIK_EFFECTS=staged` keeps per-effect manual approval in a disposable `KEPIK_EFFECTS_WORKSPACE`; `KEPIK_EFFECTS=on` remains refused at startup.

**NOT authorized (until explicitly approved and implemented with containment):**
- Internet/network/web tools, MCP mounts, or writing outside the launch directory (absolute paths, `..`, symlinks escaping root, session `cwd` mismatch, or launch directory overlapping `KEPIK_HOME`).
- Silent authority switch / cutover of native storage, touching `~/.kern`, or pushing to a remote without explicit authorization.

## Anti-Slop & Craft Principles (Binding Design Input)

The verified research corpus and CI-checked registers live in [`docs/research/slop/`](docs/research/slop/). Anti-slop tracks use **`Q0 / QA / QB / QC / QD`** IDs (mapped in [`docs/research/slop/IMPLEMENTATION-STATUS.md`](docs/research/slop/IMPLEMENTATION-STATUS.md)).

1. **Never trust self-declared completion:** engine-owned evidence and durable receipts decide whether work is done.
2. **Protect the oracle:** tests, receipts, scope, and quality policy cannot be weakened by the task being graded.
3. **Preserve objectives across interruptions:** a new user message must not silently overwrite an active objective.
4. **Measure before blocking:** default-off, paired A/B, negative controls, and cost telemetry precede any blocking gate.
5. **Token-efficient structure:** compact derived contracts and durable rows replace repeated prose and redundant calls.
6. **No false evidence:** every claimed result cites the exact command and observed output. A fix is proven when deleting the guard makes its test fail.
7. **Every mechanism needs an owner, negative control, cost, and removal condition** in `docs/research/slop/mechanism-register.json`.

## Provider & Model Rules

- **Direction:** first-party OpenAI Responses, Google Gemini, and Anthropic Messages (Chat Completions only as an explicit compatibility option).
- **Model selection:** never guess capabilities from a prefix or substitute models/providers/credentials silently. Keep the built-in fallback (`gemini-4-neon`) and `KEPIK_MODEL` behavior unless explicitly changed.
- **Secrets:** never search for, print, or commit API keys, tokens, or live user state. If a live test needs a token, ask the user at test time.

## Safety & Development Workflow

- Never run `git reset --hard`, `git clean -fd`, or commands that discard unreviewed work.
- Build one working vertical slice at a time; avoid dead isolated modules.
- **Primary-source verification:** verify external APIs, crate behavior, and protocol specs
  against primary or official sources (via web/MCP research when available) rather than guessing from memory.
- **Required acceptance gate** (run in WSL as `marty`, in order):
  1. `cargo fmt --all -- --check`
  2. `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`
  3. `cargo test --workspace --locked --no-fail-fast`
  4. `cargo build --workspace --release --locked`
- **Explicitly paused:** DeepThink vNext and Forge/self-improvement stay on hold until the core harness and anti-slop substrate are solid.

## Where to Look Next

- Active roadmap (3 blocks): [`docs/ROADMAP.md`](docs/ROADMAP.md)
- Verified current state: [`docs/STATUS.md`](docs/STATUS.md)
- Codebase map: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)
- Documentation index: [`docs/README.md`](docs/README.md)
