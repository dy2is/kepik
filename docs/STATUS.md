## 2026-12-16 - Tool continuations and usage limits

- Long investigations now receive occasional feedback about identical observations and missing visible updates. A genuine recheck still executes. Context rendering retains protected pages and stable references across compaction.
- Desktop shows tool and model activity on live and reopened turns. An uncertain acknowledgement preserves the draft and offers a reload. A provider usage limit leaves pending messages queued.
- The [continuation qualification](qualification/KEPIK-TOOL-CONTINUATIONS.md) records synthetic provider runs, mutation checks and the scope of the evidence. It does not measure live model behavior or billing.

## 2026-12-14 - Manual operator override (M-06, partial)

- Hover/focus-revealed `⋯` overflow on the last assistant reply of a closed turn offers "Force a response (override a refusal)", backed by the `override_refusal` RPC (session-mutating gate + strict closed-turn validation). The mechanism is one durable directive user row over the ordinary chat path: no model-output classifier, no marker sniffing, no harness assistant stance, no automatic retry. Evidence is by test name in `docs/decisions/005-operator-override.md`; M-06 stays `partial` (manual recovery only — occurrence/measurement unaddressed).

## 2026-12-12 - Block 1‑3 & Anti-Slop (`QA.2`, `QB`, `QC`, `QD`, `Block 1.3`, `Block 1.4`, `Block 3.1`, `Block 3.4`)

- **`QA.2` (`quality.check_runner`)**: Engine-owned `CheckRunner` bound to the current `ChangeSet` digest, reusing the isolated Bubblewrap `ProcessSupervisor` with fail-closed handling for uncertain changes and exceptional exits.
- **`QB` (`quality.completion_honesty_gate`)**: Deterministic, zero-LLM-token `CompletionHonestyGate` wired into `Engine`'s default turn-completion path; binds completion claims on mutated turns to fresh authoritative `CheckReceipt`s, downgrades unsupported claims to `Unverified`, blocks `uncertain_paths`, and leaves read-only turns untouched (`NotApplicable`).
- **`QC` (`daemon.objective_reconciliation`)**: Durable mid-turn objective preservation and explicit reconciliation (`preserve_and_queue`, `merge_followup`, `supersede_now`) surviving actor reloads and daemon restarts, with refused-chat negative controls.
- **`QD` (`quality.craft_advisory_checks`)**: Calibrated, deterministic, strictly advisory-only (`advisory_only: true`) code and UX craft detectors with 0 false positives on calibrated Kepik production modules.
- **`Block 1.3`**: Direct first-party OpenAI, Gemini, and Anthropic provider routes enabled in the daemon.
- **`Block 1.4`**: Native Windows filesystem containment and lexical path guards (`windows_fs_containment`).
- **`Block 3.1`**: TUI stream-to-paint wake cadence optimization and cached frame rendering.
- **`Block 3.4`**: Atomic local install, status, and SHA-256 verified rollback in `kepik-cli`.

## 2026-12-12 - Block 1 / Slice 1.2

- Approved and implemented bounded, Bubblewrap-confined, journaled `exec` for `KEPIK_EFFECTS=project` only. `staged` and read-only postures remain process-refusing; `mode=rw` project children inherit the bounded executor.
- Evidence: `cargo test -p kepik-core --test project_exec --locked` (six real Bubblewrap and fail-closed controls).

# Kepik Verified Status

> The dated snapshot below predates the 2026-12-16 qualification.
> Its counts are historical.

**Snapshot date:** 2026-12-12
**Baseline commit:** `6047a61` + `QB` (`feat(quality): enforce deterministic receipt-bound completion honesty and update register (QB)`)
**Backup archive tag:** `archive/pre-kepik-cleanup` (at `66a17d9`, preserving legacy Python & historical docs in Git history)

## Latest Observed Gate (WSL Ubuntu-24.04, user `marty`)

| Check | Command | Observed result |
|---|---|---|
| Format | `cargo fmt --all -- --check` | **exit 0** (0 diffs) |
| Lint | `cargo clippy --workspace --all-targets --all-features --locked -j 4 -- -D warnings` | **exit 0** (0 warnings) |
| Register | `cargo test -p kepik-core --test anti_slop_register --locked` | **4 passed, 0 failed** (20 mechanism register entries, 64 symptoms) |
| Tests | `cargo test --workspace --locked --no-fail-fast -j 4` | **4,091 passed, 0 failed, 20 ignored** across 147 suites |
| Release build | `cargo build --workspace --release --locked -j 4` | **exit 0** (`kepik`, `kepik-daemon`, `kepik-tui`, `kepik-devtools`, `no-false-success`) |
| CLI check | `./target/release/kepik --version` | `kepik 0.6.0 (protocol kepik.ws.v1, schema 1)` |
| Mutation proof | delete the `..` traversal guard in `tools/discovery.rs::validate_pattern` | both owning suites **fail naming traversal** (`glob_zero_components_and_traversal_are_refused`, `discovery_dispatch_executes_refuses_escapes_and_rides_the_read_posture`); restored from the byte-identical mirror, suites back to **27 + 24 passed** |

*(Test count dropped from 4,588 to 3,964 solely because 624 tests belonging to deleted Python-parity devtools modules and SYN-05 Python fixture packages were intentionally retired in commit `646f739`.)*

---

## Capability Matrix

| Area | Status | Observed truth & remaining gaps |
|---|---|---|
| **Workspace & identity** | **Done** | 6 Rust crates (`kepik-*`), `kepik` CLI binary, `KEPIK_*` env vars, `~/.kepik` state root, `kepik.ws.v1` wire protocol, legacy `~/.kern` refusal guard kept intact. |
| **Daemon & WebSocket actor** | **Done** | Local WS server (`127.0.0.1:8791`), attach/replay/reconnect tail, controlled `shutdown` RPC, per-session actors. Restart/update RPCs remain gated off. |
| **TUI client (M3E)** | **Working / tuning open** | Daemon-only client with Material 3 Expressive themes, Thinking disclosure, Swarm inspector, approval modal, `/recover call=decision`. Loopback PTY p95 was **89.165 ms** (target ≤ 50 ms; see [`qualification/KEPIK-K9-PTY-OBSERVATIONS.md`](qualification/KEPIK-K9-PTY-OBSERVATIONS.md)). |
| **CLI launcher** | **Done** | `kepik launch` spawns daemon + TUI, defaults to `--project`, supports `--staged <dir>` and `--read-only`, loopback preflight and clean child teardown. See [`qualification/KEPIK-LAUNCH.md`](qualification/KEPIK-LAUNCH.md). |
| **Workspace file tools** | **Done** | `read`, `write`, `edit`, `glob`, `grep`, `list_dir` with dir-fd confinement on Linux (`tools/discovery.rs`: pinned-root fd duplication, `O_NOFOLLOW` component walk, never follows dir symlinks), native Windows filesystem containment & lexical path guards (`Block 1.4`), symlink/escape refusal, absolute/`..` pattern refusal with 1024-char / 64-component bounds, bounded honest outputs, `KEPIK_HOME` overlap refusal, session-cwd binding, full action/effect/terminal receipts, fail-closed `/recover` settlement ([`decisions/001-project-effects.md`](decisions/001-project-effects.md), [`decisions/002-in-doubt-settlement.md`](decisions/002-in-doubt-settlement.md)). Bounded Bubblewrap-confined `exec` is implemented for the `project` posture only ([`decisions/004-bounded-exec-proposal.md`](decisions/004-bounded-exec-proposal.md)); `staged` and read-only still refuse it. |
| **Context & memory spine** | **Done (default ON)** | `KEPIK_CONTEXT_SPINE` defaults ON, bounded prompt growth, fresh-session recall, quality rows excluded from episode digest. See [`qualification/KEPIK-PERSISTED-CONTEXT-GAP.md`](qualification/KEPIK-PERSISTED-CONTEXT-GAP.md). |
| **Subagent runner** | **Done (opt-in)** | Gated behind `KEPIK_SUBAGENTS` (default OFF). Nested child engine with own journal, depth ≤ 2, step/token/wall-clock caps, cancel propagation, live TUI Swarm rendering, and `mode=rw` inheritance under `project` posture ([`decisions/003-subagent-wiring.md`](decisions/003-subagent-wiring.md)). |
| **Providers** | **Direct routes enabled** | Direct first-party OpenAI, Gemini, and Anthropic provider routes enabled in the daemon (`Block 1.3`), alongside loopback coverage for OpenAI Responses, Gemini, Anthropic Messages, compatible Chat, and Poe-shaped turns ([`providers/KEPIK-NATIVE-PROVIDERS.md`](providers/KEPIK-NATIVE-PROVIDERS.md), [`providers/KEPIK-PROVIDER-ROUTE-ADMISSION.md`](providers/KEPIK-PROVIDER-ROUTE-ADMISSION.md), [`providers/KEPIK-RESPONSES-FAILURES.md`](providers/KEPIK-RESPONSES-FAILURES.md)). |
| **Native storage** | **Partial (staged only)** | `storage/native_journal.rs` + restore/undo/retention inspection tested in `kepik-core` & `kepik-cli`, but daemon still writes flat JSONL sessions. See [`contracts/NATIVE-STORAGE-NEXT.md`](contracts/NATIVE-STORAGE-NEXT.md). |
| **Anti-slop (`Q0/QA–QD`)** | **Active (`QA.2`, `QB`, `QC`, `QD` landed)** | CI-checked mechanism register (20 entries) and 64-symptom matrix (**1 addressed, 6 partial, 35 deferred, 1 out-of-scope**). Landed: clean-tree offline R1 lab (`kepik-devtools r1-lab`), no-progress loop detector (`8 → 3` turns), zero-test & exit-status spoof guards, bwrap journal boundary, `ChangeSet` + `CheckReceipt` freshness/protected-path substrate, engine-owned `CheckRunner` (`QA.2`), deterministic zero-token `CompletionHonestyGate` (`QB`), durable mid-turn objective reconciliation (`QC`), and calibrated advisory-only code/UX craft checks (`QD`). See [`research/slop/IMPLEMENTATION-STATUS.md`](research/slop/IMPLEMENTATION-STATUS.md). |
| **DeepThink vNext** | **Paused** | Opt-in behind `KEPIK_DEEPTHINK=1` (default OFF); 13 ignored tests. Intentionally paused per user priority. |

## Ignored Tests (20 total)

The 20 ignored tests comprise: 13 paused DeepThink tests, 3 subagent dependency/design tests, 1 live-credential `read` test, 1 isolated-PTY terminal restoration test, and 2 manual performance harness entries. Ignored tests are never counted as passes.
