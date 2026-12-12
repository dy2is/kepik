## 2026-12-12 - Block 2 / QA.2

- Added engine-owned `CheckRunner`, bound to the current `ChangeSet` digest and reusing the existing isolated Bubblewrap `ProcessSupervisor`; uncertain changes and every exceptional execution state fail closed.
- No blocking engine gate exists yet; QA.2 is the receipt-producing runner only.

## 2026-12-12 - Block 1 / Slice 1.2

- Approved and implemented bounded, Bubblewrap-confined, journaled `exec` for `KEPIK_EFFECTS=project` only. `staged` and read-only postures remain process-refusing; `mode=rw` project children inherit the bounded executor.
- Evidence: `cargo test -p kepik-core --test project_exec --locked` (six real Bubblewrap and fail-closed controls).

# Kepik Verified Status

**Snapshot date:** 2026-12-12
**Baseline commit:** `9673a19` (`feat(tools): bounded bubblewrap-confined journaled exec under project posture (Slice 1.2)`)
**Backup archive tag:** `archive/pre-kepik-cleanup` (at `66a17d9`, preserving legacy Python & historical docs in Git history)

## Latest Observed Gate (WSL Ubuntu-24.04, user `marty`)

| Check | Command | Observed result |
|---|---|---|
| Format | `cargo fmt --all -- --check` | **exit 0** (0 diffs) |
| Lint | `cargo clippy --workspace --all-targets --all-features --locked -j 4 -- -D warnings` | **exit 0** (0 warnings) |
| Tests | `cargo test --workspace --locked --no-fail-fast -j 4` | **4,030 passed, 0 failed, 20 ignored** across 142 suites (QA.2 gate; commit recorded after this snapshot update) |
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
| **Workspace file tools** | **Done (Linux)** | `read`, `write`, `edit`, `glob`, `grep`, `list_dir` with dir-fd confinement (`tools/discovery.rs`: pinned-root fd duplication, `O_NOFOLLOW` component walk, never follows dir symlinks), symlink/escape refusal, absolute/`..` pattern refusal with 1024-char / 64-component bounds, bounded honest outputs (list_dir 500 entries; glob limit≤200 depth 12; grep matches≤200, >8 MiB + binary skips counted), `KEPIK_HOME` overlap refusal, session-cwd binding, full action/effect/terminal receipts, fail-closed `/recover` settlement ([`decisions/001-project-effects.md`](decisions/001-project-effects.md), [`decisions/002-in-doubt-settlement.md`](decisions/002-in-doubt-settlement.md)). Bounded Bubblewrap-confined `exec` is implemented for the `project` posture only ([`decisions/004-bounded-exec-proposal.md`](decisions/004-bounded-exec-proposal.md)); `staged` and read-only still refuse it. **Missing:** native Windows containment. |
| **Context & memory spine** | **Done (default ON)** | `KEPIK_CONTEXT_SPINE` defaults ON, bounded prompt growth, fresh-session recall, quality rows excluded from episode digest. See [`qualification/KEPIK-PERSISTED-CONTEXT-GAP.md`](qualification/KEPIK-PERSISTED-CONTEXT-GAP.md). |
| **Subagent runner** | **Done (opt-in)** | Gated behind `KEPIK_SUBAGENTS` (default OFF). Nested child engine with own journal, depth ≤ 2, step/token/wall-clock caps, cancel propagation, live TUI Swarm rendering, and `mode=rw` inheritance under `project` posture ([`decisions/003-subagent-wiring.md`](decisions/003-subagent-wiring.md)). |
| **Providers** | **Partial (fixtures only)** | Loopback coverage for OpenAI Responses, Gemini, Anthropic Messages, compatible Chat, and Poe-shaped turns ([`providers/KEPIK-NATIVE-PROVIDERS.md`](providers/KEPIK-NATIVE-PROVIDERS.md), [`providers/KEPIK-PROVIDER-ROUTE-ADMISSION.md`](providers/KEPIK-PROVIDER-ROUTE-ADMISSION.md), [`providers/KEPIK-RESPONSES-FAILURES.md`](providers/KEPIK-RESPONSES-FAILURES.md)). Direct live provider auth/routing is not yet enabled; `gemini-4-neon` remains the pilot fallback. |
| **Native storage** | **Partial (staged only)** | `storage/native_journal.rs` + restore/undo/retention inspection tested in `kepik-core` & `kepik-cli`, but daemon still writes flat JSONL sessions. See [`contracts/NATIVE-STORAGE-NEXT.md`](contracts/NATIVE-STORAGE-NEXT.md). |
| **Anti-slop (`Q0/QA–QD`)** | **Early** | CI-checked mechanism register (17 entries) and 64-symptom matrix (**1 addressed, 6 partial, 35 deferred, 1 out-of-scope**). Clean-tree offline R1 measurement lab (`kepik-devtools r1-lab`, schema `kepik.r1-lab/1`, pure measurement / no blocking gate), no-progress loop detector (`8 → 3` turns), zero-test & exit-status spoof guards, mid-turn queue, bwrap journal boundary, Phase 1 pure quality types, and deterministic `ChangeSet` + `CheckReceipt` freshness/protected-path substrate (`quality.change_set_and_receipt_freshness`, wired into read-only `kepik quality report`) landed. `Q0.1` holdout/power plan, engine-owned `CheckRunner` (`quality.check_runner`) landed; the engine blocking gate remains open. See [`research/slop/IMPLEMENTATION-STATUS.md`](research/slop/IMPLEMENTATION-STATUS.md). |
| **DeepThink vNext** | **Paused** | Opt-in behind `KEPIK_DEEPTHINK=1` (default OFF); 13 ignored tests. Intentionally paused per user priority. |

## Ignored Tests (20 total)

The 20 ignored tests comprise: 13 paused DeepThink tests, 3 subagent dependency/design tests, 1 live-credential `read` test, 1 isolated-PTY terminal restoration test, and 2 manual performance harness entries. Ignored tests are never counted as passes.
