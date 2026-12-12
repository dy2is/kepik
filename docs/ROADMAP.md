- **Block 1, Slice 1.2  complete (2026-12-12):** bounded Bubblewrap-confined journaled project `exec`; receipt truth, timeout/process-group handling, no-fallback controls, and child parity covered by integration tests.
# Kepik Roadmap — Unified Execution Plan

This is the single active plan for bringing Kepik from its clean Rust-only baseline to a daily-usable, anti-slop personal agent harness. Every slice must ship with live wiring, a positive test, a negative control, and observed gate output.

> **Numbering note:** Older documents mixed two `K0` schemes (`K0–K10` milestones vs `K0/KA–KD` anti-slop tracks). Going forward, the roadmap is organized into **3 clear execution blocks**, and anti-slop tracks use **`Q0 / QA / QB / QC / QD`** (matching `docs/research/slop/IMPLEMENTATION-STATUS.md`).

---

## Completed Baseline (2026-12-11)

- **Clean Rust-only identity (`kepik`):** 6 crates (`kepik-types`, `kepik-core`, `kepik-daemon`, `kepik-tui`, `kepik-cli`, `kepik-devtools`), `kepik` / `kepik-daemon` / `kepik-tui` binaries, `KEPIK_*` env vars, `~/.kepik` state root, `kepik.ws.v1` protocol. Legacy Python runtime and retired parity tools archived under Git tag `archive/pre-kepik-cleanup`.
- **Daemon + M3E TUI + CLI launcher:** WebSocket daemon (`127.0.0.1:8791`), daemon-only Material 3 Expressive TUI client, one-command `kepik launch`.
- **Workspace file effects & subagent parity:** `kepik launch` defaults to `KEPIK_EFFECTS=project` (approval-free, journaled `read`/`write`/`edit` confined to the launch directory; `mode=rw` children inherit exact parent permissions; `staged` keeps per-write approval; in-doubt writes settle fail-closed via `/recover call=decision`).
- **Context spine & early anti-slop:** Context/memory spine ON by default; CI-checked mechanism register & 64-symptom matrix; exact-repeat no-progress loop detector (`8 → 3` turns); non-zero test collection & authoritative exit-status guards; mid-turn request queuing; bubblewrap journal-write boundary test.

---

## Block 1 — Daily-Usable Core Harness (Priority 1)

Make Kepik genuinely usable on real coding projects day-to-day.

1. **Workspace discovery tools (`glob`, `grep`, `list_dir`)**
   - Today the model only has `read`, `write`, and `edit`. Add native, root-confined, bounded search/listing tools inside `kepik-core/src/tools/` with zero shell dependency and clean output budgets.
2. **Bounded, journaled `exec` / command runner**
   - A coding agent needs to run builds, tests, and linters (`cargo test`, `npm test`, `pytest`, etc.) to verify its own work.
   - Design and explicitly approve a safe `exec` posture: Linux bubblewrap containment (protecting `~/.kepik`, `~/.kern`, and outside-project trees), explicit timeout & output caps, authoritative exit-status receipts (no piped-mask spoofs), and clear policy separation from network access.
3. **First-party live provider routes**
   - Enable and qualify direct OpenAI Responses, Google Gemini, and Anthropic Messages routes (with explicit model/account configuration, no silent substitution, and no mandatory local proxy).
4. **Native Windows filesystem containment**
   - Replace the current Unix-only `ErrorKind::Unsupported` boundary in `kepik-core/src/tools/fs.rs` so `read`/`write`/`edit` (and discovery tools) run natively on Windows with equivalent root containment, not just Linux/WSL.

**Block 1 exit evidence:** complete a real multi-file edit + test verification task on a real project end-to-end through `kepik launch` with observed receipts and zero silent failures.

---

## Block 2 — Concrete Anti-Slop & Craft Engine (Priority 2: `Q0 / QA / QB / QC / QD`)

Make Kepik visibly better than raw models and generic harnesses: honest completion, zero slop, better code & UX craft, without wasting tokens.

1. **`Q0.1` — Clean-tree offline measurement lab**
   - Add a `r1-lab` subcommand in `kepik-devtools`: refuses dirty trees, pins `HEAD`, runs A/A + negative control arms locally (zero provider calls), writes one hash-pinned JSON evidence file outside the repo. Measurement precedes blocking gates.
2. **`QA` — Engine-owned evidence substrate**
   - Implement `ChangeSet` (cumulative diff truth), `CheckRunner` (engine-owned fresh check receipts), protected test/CI/gate path guards (model cannot silently weaken tests it is graded against), and first-class honest `blocked` / `unverified` terminal states.
3. **`QB` — Receipt-bound completion honesty**
   - Bind final completion claims to engine receipts; refuse unsupported "all tests pass / done" narratives deterministically at zero extra model cost.
4. **`QC` — Mid-turn objective preservation & anti-drift**
   - Upgrade mid-turn request handling from queue-only refusal to explicit objective reconciliation (keep active plan, record queued change, make supersede/merge user-visible) + compact derived contracts.
5. **`QD` — Calibrated code & UX craft (anti-slop quality)**
   - Advisory-first checks for bloated files, dead boilerplate, over-fragmented/vacuous abstractions, and style drift — calibrated against real tasks so they raise engineering & writing craft without false rejects or token bloat.

**Block 2 exit evidence:** `docs/research/slop/symptom-matrix.json` moves materially from `1 addressed / 6 partial` with mutation-tested engine mechanisms and measured token/request savings (not regressions).

---

## Block 3 — TUI M3E Performance, Reliability & Local Install (Priority 3)

Polish the terminal experience, storage durability, and daily installation workflow.

1. **TUI M3E performance & acceptance**
   - Bring stream-to-paint latency from `89.165 ms` p95 (previous loopback PTY benchmark) down to **≤ 50 ms p95**, changed frames **< 8 ms p95** at 160×50, startup **≤ 150 ms**, while preserving all Material 3 Expressive surfaces and motion checks.
2. **Storage & daemon resilience**
   - Explicit decision on promoting `storage/native_journal.rs` as the daemon's primary store vs keeping flat JSONL; harden crash/kill-9 recovery, deterministic cancellation/steering races, and controlled restart/update flows.
3. **Incremental codebase modularization**
   - Split the largest monolithic files (`context_assembly.rs`, `reducer.rs`, `provider.rs`, `render.rs`, `daemon.rs`, `app.rs`) opportunistically as adjacent slices touch them — keep modules cohesive and readable.
4. **Local install, update & daily-use qualification**
   - Safe single-command local install/update/rollback (`kepik`), plus real daily-use qualification runs in French and English measuring cache hit rate, latency, cost per task, and unverified-claim rate.

---

## Explicitly Paused (Do Not Start Without User Go-Ahead)

- **DeepThink vNext:** paused until Blocks 1 and 2 are solid (existing gated code stays untouched; 13 ignored tests remain quarantined).
- **Forge / self-improvement:** strictly last, only after the runtime, safety boundaries, daemon, and TUI are proven trustworthy in daily use.

## Definition of "100%"

A single user can install `kepik` locally, run real coding tasks daily in French and English, trust every completion claim because it is backed by engine receipts, lose no work across crashes, and observe measured evidence that Kepik produces cleaner, slop-free work than the raw model.
