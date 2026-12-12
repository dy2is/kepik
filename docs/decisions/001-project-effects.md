# Phase B4 — Project effects (2026-12-10 user decision)

## Decision

On 2026-12-10 the user replaced the 2026-11-23 bounded authorization. Kepik and
its sub-agents may `write` and `edit` files in the directory Kepik is launched
in, with **no per-write manual approval**. Sub-agents have exactly the same
authorization mode as the parent agent. Every write stays journaled. Still
refused: `exec` / shell / process spawning, network access, and writes outside
the opened project.

The daemon's default posture stays `off`; the product launcher
(`kepik-cli launch`) defaults to `KEPIK_EFFECTS=project`. `staged` keeps the old
disposable-workspace, approval-per-effect posture. `on` remains refused.

## Layers

### `kepik-core` — policy and host

- `PolicyContext` gains `mutation_approval: MutationApproval`
  (`PerEffect` default, `Granted` opt-in). `Granted` alone never widens the
  capability: `workspace_write: false` still returns `RequireApproval`.
  With `workspace_write: true` and `Granted`, `write`/`edit` return `Allow`.
- `RuntimeToolHost` gains an optional exact-name dispatch scope
  (`with_effects_scope(EffectsScope)`). A tool outside `{read, edit, write}` is
  refused with a durable not-executed receipt **before policy, approval, or
  dispatch**, so an approval-free host can never be talked into a process or
  network effect. The host advertises exactly that scope.
- `Engine` never grants a child more than the parent host enforces. The
  subagent runner derives the child's grant from the host's own approval-free
  project handle (`ToolHost::project_workspace`, the directory opened once at
  startup) intersected with the effective engine scope; a read-only parent
  keeps the read-only refusal and a staged parent keeps the "approval channel
  not routed to child sessions" refusal. A writing child shares the same open
  directory handle, its own journal, and its own receipts, and may spawn a
  writing grandchild (depth 2 still cannot spawn).

### `kepik-daemon` — posture

- New `EffectsPosture::Project` (`KEPIK_EFFECTS=project`). It takes no
  `KEPIK_EFFECTS_WORKSPACE` (that flag is refused), cannot combine with
  `KEPIK_READ_ONLY_SLICE=1` or `KEPIK_TOOLS=off`, and resolves the tool scope to
  `{read, edit, write}`.
- The capability root is the launch directory, opened once at daemon startup
  (`DaemonConfig::enable_project_effects`). Each session's `cwd` must name that
  same directory: `new` and a resumed turn both refuse any other workspace, so
  session metadata selects a session, never a filesystem capability. A launch
  directory that overlaps `KEPIK_HOME` is refused at startup before state is
  created, so daemon state can never be written through a project grant.
- `EffectsCapabilities` reports `approval_required_tools: []`,
  `effect_families: ["workspace:rw"]`, `effects_ready: true`, and a reason that
  states the approval-free grant and the remaining refusals.
- The scoped host is built with `MutationApproval::Granted` and the inner
  exact-name scope. No approval broker is registered for a project turn.

### `kepik-cli` / `kepik-tui`

- `kepik-cli launch` defaults to `--project` (the current directory);
  `--staged <dir>` and `--read-only` remain explicit alternatives.
  `print-launch --project` prints the recipe. `status`/`doctor` accept and
  report `KEPIK_EFFECTS=project`.
- The composer metadata carries `effects_posture: "project"`; the TUI renders
  it as `Auto` (approval-free), next to `Manual` (staged) and `Effects off`.

## Refusals pinned by tests

- `kepik-core`: `granted_workspace_mutations_still_refuse_escapes_and_readonly`,
  `project_host_refuses_other_families_and_path_escapes_without_waiting`,
  `read_only_parent_refuses_a_writing_child_with_the_read_only_line`,
  `staged_parent_refuses_a_writing_child_with_the_approval_line`,
  `project_parent_spawns_a_writing_child_that_writes_inside_the_workspace`.
- `kepik-daemon`:
  `project_host_writes_without_approval_and_still_refuses_escapes_and_families`,
  `project_root_refuses_every_overlap_with_the_daemon_state_directory`,
  `project_capability_report_states_the_approval_free_posture`,
  `effects_project_posture_uses_the_launch_directory_without_an_override`,
  `effects_project_refuses_to_create_state_inside_the_launch_directory`,
  `effects_project_refuses_an_effects_workspace`,
  `project_write_needs_no_approval_and_records_receipts`,
  `project_exec_is_refused_before_policy_with_no_effect_and_no_gate`,
  `project_refuses_new_session_in_an_unrelated_directory`,
  `project_refuses_to_run_a_session_from_another_workspace`.
- `kepik-cli`:
  `default_launch_plan_is_the_project_posture_in_the_launched_directory`,
  `print_launch_project_recipe_needs_no_disposable_workspace`.

## Acceptance evidence (2026-12-11, WSL `/home/marty/kepik`, user `marty`)

Commands and observed results:

    cargo fmt --all -- --check
    # exit 0
    cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
    # exit 0
    cargo test --workspace --locked --no-fail-fast
    # exit 0; 141 suites, 4588 passed, 0 failed, 20 ignored (sum of every
    # `test result:` line)
    cargo build --workspace --release --locked -j 4
    # exit 0; Finished `release` profile [optimized] target(s) in 50.81s

Targeted suites on the same tree:

    cargo test -p kepik-daemon --test project_write_e2e --test effects_config_startup --test staged_write_edit_e2e --locked --offline
    # effects_config_startup: 15 passed; 0 failed
    # project_write_e2e:      4 passed; 0 failed
    # staged_write_edit_e2e:  5 passed; 0 failed

The new project e2e test that first failed against the pre-fix code
(`project_refuses_new_session_in_an_unrelated_directory`, panic at
"unrelated workspace must be refused") passes after the launch-directory
binding, together with `project_refuses_to_run_a_session_from_another_workspace`.

## Open boundaries

- The raw daemon default remains `off`. Flipping it is a separate decision; the
  product launcher is the boundary that selects `project`.
- Native Windows filesystem containment is not implemented; the project host is
  Linux-only today (`read` returns `Unsupported` on Windows).
- Approval-free means no human is in the loop by design. The audit trail is the
  durable action/effect/terminal receipt rows, not an approval prompt.
- `mode=rw` children under the staged posture still need an approval channel
  routed to child sessions; that remains its own slice.
