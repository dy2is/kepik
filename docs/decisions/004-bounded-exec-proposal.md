# ADR-004 — Bounded, Bubblewrap-Confined, Journaled `exec` (Proposal)

Status: **Approved & Implemented (2026-12-12)**

## Context

Under [`001-project-effects.md`](001-project-effects.md), `KEPIK_EFFECTS=project` authorizes `read`, `write`, `edit`, and workspace discovery (`glob`, `grep`, `list_dir`) confined to the launch directory. Shell/process execution (`exec`) remains **refused** until explicitly approved and wired with containment.

Day-to-day coding work requires running project-local builds, tests, and linters (`cargo test`, `npm test`, `pytest`, etc.) so the engine can verify changes with authoritative receipts rather than narrative claims.

`kepik-core` already contains foundational building blocks that are not yet exposed on the project posture:
- `tools/sandbox.rs`: `SandboxConfig`, `SandboxPlan`, `NetworkMode` (`Isolated`, `Allow` refused, `Full`).
- `tools/process.rs`: `ProcessSupervisor`, bounded artifact/excerpt capture (`MAX_ARTIFACT_BYTES = 16 MiB`, `MAX_MODEL_OUTPUT_CHARS = 12_000`), bounded timeouts (`DEFAULT_TIMEOUT = 120s`, `MAX_TIMEOUT = 300s`), process-group termination, and explicit `ProcessOutcome` variants (`timed_out`, `cancelled`, `exit_code`).
- `quality/exit_status.rs`: authoritative exit-status discipline rejecting piped-mask spoofs (e.g. `cmd | tail` masking non-zero exits).

## Proposal

Expose a bounded, Linux bubblewrap-confined, journaled `exec` tool **only** after explicit user approval, under the following non-negotiable invariants:

1. **Explicit Posture Opt-In (Fail-Closed Default):**
   - Raw `kepik-daemon` remains `KEPIK_EFFECTS=off` (read-only) by default.
   - `exec` is never enabled in read-only or unapproved postures, and never falls back to uncontained host execution if `bwrap` or namespace creation fails.
2. **Bubblewrap Filesystem & Privilege Containment:**
   - Reuse `SandboxConfig::plan_shell`: `--unshare-all --unshare-user --disable-userns --die-with-parent --cap-drop ALL --clearenv`.
   - Mount only the canonical launch workspace writable (`--bind`), runtime toolchains read-only (`--ro-bind` for `/usr`, `/bin`, `/sbin`, `/lib`, `/lib64`, `/etc/ld.so.cache`), private `/proc` (remounted ro), `/dev`, and ephemeral `/tmp` (`/tmp/home`).
   - Protect `~/.kepik` (`KEPIK_HOME`), legacy `~/.kern`, and all outside-project trees: `validate_roots` continues to refuse any workspace overlapping daemon state, reserved system directories, or `$HOME` containment; `.git` is bound read-only only when it is not a symlink.
3. **Network Disabled by Default:**
   - Default `NetworkMode::Isolated` (`--unshare-all` without `--share-net`).
   - `NetworkMode::Allow` remains refused until an actual host-allowlist enforcement backend exists.
   - Per-call overrides may never escalate beyond the operator-configured `NetworkMode`.
4. **Explicit Timeout & Output Caps:**
   - Enforce bounded wall-clock timeout (default `120s`, hard cap `300s`) and terminate the entire process group on timeout or turn cancellation so no orphaned child processes survive.
   - Cap stored output artifacts (`16 MiB`) and model-visible stdout/stderr excerpts (`12,000` chars head+tail) with explicit `output_truncated` / `excerpt_truncated` flags.
5. **Authoritative Exit-Status Receipts & Journaling:**
   - Record durable `action`, `effect_started`, and one terminal receipt (`exit_code`, `timed_out`, `cancelled`, `output_path`, `output_truncated`) in the session journal; never conflate a timed-out or killed process with a clean failure or success.
   - Reject or flag exit-status masking patterns (pipes/subshells hiding non-zero exits) per `quality.authoritative_exit_status`.
   - In-doubt `exec` effects fail closed on recovery until settled.

## Acceptance Criteria Before Implementation

- Explicit user approval of this ADR and the exact `kepik launch` / `KEPIK_EFFECTS` opt-in surface.
- Positive test: bounded workspace command runs inside `bwrap`, writes/tests inside the workspace, and records truthful exit-status & output-cap receipts.
- Negative controls: real `bwrap` execution proves `~/.kepik`, `~/.kern`, outside-project paths, network egress (under `Isolated`), and `bwrap`-missing fallback are all refused fail-closed; timeout kills child process group and records `timed_out = true`.

## Implementation record

Slice 1.2 is implemented. `KEPIK_EFFECTS=project` alone selects `WriteEditExec`: the project host constructs `SandboxConfig::detect(..., network)` — where `network` is the operator-configured ceiling resolved from `KEPIK_EXEC_NET` at daemon startup (isolated by default; `full` only on explicit operator choice, never escalated by a per-call request) — and `ProcessSupervisor`, then uses its existing `plan_shell` and supervised process path. `staged`, `off`, read-only sessions, and **all children — `mode=ro` and `mode=rw` alike — retain scopes that reject `exec`**: a writing child inherits workspace `write`/`edit` authority only, never the bounded supervisor or any shell authority (pinned by `platform_project_host_delegates_workspace_writes_without_shell_authority` in `tests_subagent_exec.rs`). This corrects the earlier record, which claimed an `rw` child shared the parent's supervisor.

Terminal `tool_result` receipts retain `exit_code`, `timed_out`, `cancelled`, and `output_truncated` as top-level durable fields in addition to result metadata. The integration target `project_exec` exercises actual Bubblewrap success, non-zero exit, path/state/network isolation, missing-backend refusal without host fallback, process-group timeout, and posture refusal.
