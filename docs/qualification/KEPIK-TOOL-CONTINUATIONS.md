# Tool continuations, quota recovery and replay

## Scope

All conversations in this qualification are synthetic. Providers use loopback sockets. Test workspaces, state and tool outputs are disposable. No credentials or live provider account are required. The Windows application and its daemon must be updated together.

- **Inspections** run normally. SHA-256 compares the served text of the same request across batches. Equal results trigger a short advisory at 3, 6, 12 and 24 occurrences. Parallel siblings count once. Edits, new instructions, failed requests and masked results are covered by controls. Four consecutive batches without visible text start a separate reminder at doubling intervals. These notices do not add requests or durable conversation rows.
- **History** retains the call and result for every tool. A shortened discovery result requires a complete, matching copy in the surviving projection. Previously cleared bodies keep their recoverable references. A later real tool call still runs against the workspace.
- **Responses** uses the [explicit cache controls](https://developers.openai.com/api/docs/guides/prompt-caching) only for the supported first-party stateless models in `provider/stateless.rs`. The [plan route](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations) keeps storage off and passes history explicitly. The wire test checks an unchanged prefix through 36 appends, a steering message and volatile budget changes. A real content change can shorten the reusable prefix. Only reported provider usage can establish a cache hit or its cost.
- **Visible output** can come in deltas or the public assistant message in a successful [completed response](https://developers.openai.com/api/reference/resources/responses/methods/create/). The terminal snapshot may only extend a matching prefix. A usage limit closes the turn, reports a [usage check](https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery) and preserves waiting queue entries. A successful process exit by itself cannot verify a file change.

## Regression controls

Before the corresponding changes, the following commands returned Rust test failures in the isolated verification copy.

| Command | Observed failure |
| --- | --- |
| `cargo test -p kepik-core --lib unchanged_inspections --locked` | Missing feedback in the fifth request |
| `cargo test -p kepik-core --lib --locked -- recovered_read_survives persisted_read_placeholder_is_stable` | 0 passed, 2 failed. A repeat stub replaced a protected read and a verified reference. |
| `cargo test -p kepik-core --lib --locked -- responses_retries_only_the_replan responses_completed_text_ responses_retries_only_the_follow_up responses_never_restarts_visible_text` | 6 passed, 1 failed. A transient server error stopped the replan after zero retries despite matching non-effect receipts. |

## Synthetic workload

`cargo test -p kepik-core --lib long_silent_continuation --locked` returned `1 passed` and `0 failed`. One ordinary user directive leads to 36 tool batches. There are 25 reads, 15 directory listings, 6 globs, 30 mock commands, 6 mock remote calls and 2 mock searches. A single HTTP 500 on request 16 repeats the exact prepared request. The final request returns a hard usage limit. The assertions cover 38 requests, 36 completed provider responses, 84 actions, 84 receipts, one retry, one failed turn end and no assistant text. Silence reminders reach requests 5, 9, 18 and 34. Directory feedback reaches requests 20, 29 and 31 after accounting for a real change in the served text.

The scripted peer deliberately ignores advice. This exercises the full duration without converting prompts into hard stops. It cannot establish how often a live model will change course. The separate Desktop bridge fixture changes a real file in a temporary project and compares counters before and after reload.

## Guard mutations

Each row changes one guard in an isolated source copy. Each command returned exit 101 with the named test failure. Compiler errors do not count as witnesses. The harness restored and byte-compared every mutated file before the next check.

| Guard removed or changed | Command | Observed test suffix |
| --- | --- | --- |
| Suppress the silent-batch notice | `cargo test -p kepik-core --lib unchanged_inspections_advise_both_routes_without_blocking_or_rewriting_history --locked` | `unchanged_inspections_advise_both_routes_without_blocking_or_rewriting_history ... FAILED` |
| Count parallel siblings as new batches | `cargo test -p kepik-core --lib repeated_inspection_advice_is_sparse_and_counts_parallel_siblings_once --locked` | `repeated_inspection_advice_is_sparse_and_counts_parallel_siblings_once ... FAILED` |
| Treat a masked command page as unmasked | `cargo test -p kepik-core --lib masked_failed_changed_and_resteered_reads_do_not_count_as_repeats --locked` | `masked_failed_changed_and_resteered_reads_do_not_count_as_repeats ... FAILED` |
| Drop earlier markers after steering | `cargo test -p kepik-core --lib projected_cache_boundary_survives_tool_continuations_and_excludes_volatile_state --locked` | `projected_cache_boundary_survives_tool_continuations_and_excludes_volatile_state ... FAILED` |
| Accept a non-first-party host | `cargo test -p kepik-core --lib projected_cache_breakpoints_require_the_exact_route_model_and_text_tail --locked` | `projected_cache_breakpoints_require_the_exact_route_model_and_text_tail ... FAILED` |
| Accept a developer message as public assistant text | `cargo test -p kepik-core --lib responses_completed_text_collects_only_public_assistant_parts --locked` | `responses_completed_text_collects_only_public_assistant_parts ... FAILED` |
| Accept a divergent text prefix | `cargo test -p kepik-core --lib responses_completed_text_extends_only_an_exact_streamed_prefix --locked` | `responses_completed_text_extends_only_an_exact_streamed_prefix ... FAILED` |
| Paginate an expressly recovered page | `cargo test -p kepik-core --lib recovered_read_survives_a_duplicate_and_an_oversized_newest_page --locked` | `recovered_read_survives_a_duplicate_and_an_oversized_newest_page ... FAILED` |
| Forget prior clearance IDs during initial rendering | `cargo test -p kepik-core --lib persisted_read_placeholder_is_stable_across_repeats_and_retention_eviction --locked` | `persisted_read_placeholder_is_stable_across_repeats_and_retention_eviction ... FAILED` |
| Drop every observation when one result clears | `cargo test -p kepik-core --lib economic_clear_and_replay_keep_only_surviving_observation_hints --locked` | `economic_clear_and_replay_keep_only_surviving_observation_hints ... FAILED` |
| Skip the discovery equality check | `cargo test -p kepik-core --lib discovery_reuse_needs_matching_query_and_complete_visible_output --locked` | `discovery_reuse_needs_matching_query_and_complete_visible_output ... FAILED` |
| Treat a usage-limit code as unknown | `cargo test -p kepik-core --test w132_responses_plan_failures engine_responses_usage_limit_ends_once_without_retry_or_commit --locked` | `engine_responses_usage_limit_ends_once_without_retry_or_commit ... FAILED` |
| Promote a queued item after a usage limit | `cargo test -p kepik-daemon --lib queue_usage_limit_preserves_fifo_across_restart_and_retry --locked` | `queue_usage_limit_preserves_fifo_across_restart_and_retry ... FAILED` |
| Admit older messages into a manual quota retry | `cargo test -p kepik-daemon --lib queue_usage_limit_preserves_fifo_across_restart_and_retry --locked` | `queue_usage_limit_preserves_fifo_across_restart_and_retry ... FAILED` |
| Accept an empty acknowledgement | `cargo test -p kepik-desktop ambiguous_submission_preserves_the_draft_until_a_matching_reattach --locked` | `ambiguous_submission_preserves_the_draft_until_a_matching_reattach ... FAILED` |
| Accept a malformed replay array | `cargo test -p kepik-desktop incomplete_reload_cannot_discard_history_or_unlock_a_draft --locked` | `incomplete_reload_cannot_discard_history_or_unlock_a_draft ... FAILED` |
| Honor a stale running flag after turn end | `cargo test -p kepik-desktop closed_replay_wins_over_stale_running_without_hiding_the_next_turn --locked` | `closed_replay_wins_over_stale_running_without_hiding_the_next_turn ... FAILED` |
| Carry request IDs into the next turn | `cargo test -p kepik-desktop tool_only_quota_exit_matches_replay_without_counting_duplicate_frames --locked` | `tool_only_quota_exit_matches_replay_without_counting_duplicate_frames ... FAILED` |
| Expose the menu on an older reply | `cargo test -p kepik-desktop overflow_only_on_the_latest_closed_turn --locked` | `overflow_only_on_the_latest_closed_turn ... FAILED` |
| Suppress the first end notice after a terminal error | `cargo test -p kepik-tui --test bell_tests terminal_error_then_turn_end_announces_failure_once --locked` | `terminal_error_then_turn_end_announces_failure_once ... FAILED` |
| Publish the terminal before worker and actor cleanup | `cargo test -p kepik-daemon --lib terminal_waits_for_actor_cleanup_before_branching_or_retry --locked` | `terminal_waits_for_actor_cleanup_before_branching_or_retry ... FAILED`, completion escaped the actor |
| Assign the terminal a stale sequence number | `cargo test -p kepik-daemon --lib terminal_waits_for_actor_cleanup_before_branching_or_retry --locked` | `terminal_waits_for_actor_cleanup_before_branching_or_retry ... FAILED` |
| Clear the pending restoration before drain finalization | `cargo test -p kepik-daemon --lib terminal_waits_for_actor_cleanup_before_branching_or_retry --locked` | `terminal_waits_for_actor_cleanup_before_branching_or_retry ... FAILED` |
| Skip the actor's idle recheck | `cargo test -p kepik-daemon --lib history_shutdown_rechecks_idle_after_mailbox_admission --locked` | `history_shutdown_rechecks_idle_after_mailbox_admission ... FAILED` |
| Allow an interrupt after a cooperative worker latched its terminal | `cargo test -p kepik-daemon --lib terminal_handoff_cannot_claim_a_queue_stop --locked` | `terminal_handoff_cannot_claim_a_queue_stop ... FAILED` |

## Immediate actions after streaming

The first Linux release integration run of `KEPIK_DESKTOP_TEST_DAEMON=/home/marty/kepik-verify-1216/linux-gate2/kepik-daemon cargo test -p kepik-desktop --locked owned_daemon -- --ignored --test-threads=1` returned 4 passed, 1 failed. An immediate branch saw `turn_in_progress` after the client received the terminal. The test did not add a sleep or retry. The daemon now streams content immediately, releases the journal lease, clears the actor slot and publishes terminal frames before automatic promotion.

The actor test holds the real completion in the mailbox. Before the fix its assertion failed with `completion escaped the actor`. `cargo test -p kepik-daemon --lib --locked -- terminal_waits_for_actor_cleanup_before_branching_or_retry queue_usage_limit interrupt_ drain_ override_` then returned 28 passed, 0 failed. A deliberate early publication in an isolated copy failed the new assertion with exit 101. The same test exercises success, a terminal provider error and a shutdown drain.

A separate review covered shutdown and queue interleavings. `cargo test -p kepik-daemon --lib --locked -- terminal_waits_for_actor_cleanup history_shutdown_rechecks terminal_handoff_cannot_claim` returned 0 passed and 3 failed before the additional changes, then 3 passed and 0 failed. The test holds the actual completion message, rechecks whether history can be changed, verifies a real branch after release, and requires ascending event numbers after a temporary model is restored. The error-order fixture uses a non-retryable HTTP 400. The dedicated Responses workload covers a hard usage limit.

## Offline acceptance

The checkout contained local changes. These results cover the combined tree, including the independent Desktop motion update at `a916983`. No provider keys or live generation were used. WSL ran as `marty` with Rust 1.99.0. Test binaries for Windows were cross-compiled under WSL, copied to an isolated directory and run on Windows x64. Desktop used the matching release daemon and disposable preferences.

| Command | Observed result |
| --- | --- |
| `cargo fmt --all -- --check` | Exit 0. No formatting diff. |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | Exit 0. Finished dev profile. |
| `cargo test --workspace --locked --no-fail-fast` | 152 test harnesses. 4,501 passed, 0 failed, 31 ignored. |
| `cargo build --workspace --release --locked` | Exit 0. Finished release profile in 50.14s. |
| `cargo tree -p kepik-tui -e normal --locked` | The only Kepik dependency was `kepik-types v0.6.0`. |
| `cargo run -p kepik-cli -- doctor --json` | Empty temporary sessions root. `ok=1 protocol=kepik.ws.v1 rust_version=0.6.0 state_mutated=0`. |
| `cargo build --release --locked --target x86_64-pc-windows-gnu -p kepik-cli -p kepik-daemon -p kepik-tui -p kepik-desktop` | Exit 0. First build in 4m 52s. Terminal-publication rebuild in 1m 37s, final rebuild in 1m 27s. Only the daemon digest changed. |

### Native Windows checks

The test builds used these commands. The JSON artifact paths identify the test binaries. The short names below are copies of those executables.

```sh
cargo test -p kepik-desktop --locked --target x86_64-pc-windows-gnu --no-run --message-format=json
cargo test -p kepik-core -p kepik-daemon -p kepik-tui --lib --locked --target x86_64-pc-windows-gnu --no-run --message-format=json
cargo test -p kepik-core --test w132_responses_plan_failures --locked --target x86_64-pc-windows-gnu --no-run --message-format=json
cargo test -p kepik-tui --test bell_tests --locked --target x86_64-pc-windows-gnu --no-run --message-format=json
```

| Command | Passed | Failed |
| --- | ---: | ---: |
| `kepik-desktop.exe --include-ignored --test-threads=1` | 115 | 0 |
| `kepik_core.exe long_silent_continuation unchanged_inspections operator_override no_progress::tests responses_completed_text_ projected_cache_ responses_retries_only_the_replan responses_retries_only_the_follow_up responses_never_restarts_visible_text repeated_directory_listing mixed_discovery_is_historical discovery_reuse_needs discovery_index_is_bounded economic_clear_and_replay recovered_read_survives persisted_read_placeholder_is_stable tools::windows_exec:: --test-threads=1` | 38 | 0 |
| `kepik_daemon.exe queue_usage_limit override_refusal override_turn_id_shape override_actor_rechecks_target --test-threads=1` | 7 | 0 |
| `kepik_daemon.exe --ignored vault_roundtrip settings_restore_and_forget_after_restart --test-threads=1` | 2 | 0 |
| `kepik_tui.exe usage_limit terminal_error_creates_one_transcript_row --test-threads=1` | 3 | 0 |
| `bell_tests.exe --test-threads=1` | 15 | 0 |
| `w132_responses_plan_failures.exe --test-threads=1` | 6 | 0 |
| `kepik_tui.exe reducer:: --test-threads=1` | 115 | 0 |
| `kepik_daemon.exe daemon::tests::queue daemon::tests::override --test-threads=1` | 18 | 0 |
| `kepik_core.exe memory::tool_observations memory::pager memory::context_assembly provider::stateless engine::no_progress engine::resilience engine::tests::operator_override engine::tests::plan --test-threads=2` | 262 | 0 |
| `kepik_daemon.exe history_shutdown_rechecks terminal_handoff_cannot_claim terminal_waits_for_actor_cleanup_before_branching_or_retry queue_usage_limit interrupt_ drain_ override_ --test-threads=1` | 30 | 0 |

The TUI test-only dependency on `tempfile` was Unix-only. The first Windows lib build reported ten unresolved references. The bell test build reported two. Moving the dependency to the shared dev-dependencies table covers both. Production dependencies are unchanged.

The broader Windows filters overlap the targeted ones. Counts should be read per command.

### Additional offline checks

| Command | Observed result |
| --- | --- |
| `script -q -e -c '~/.cache/kepik-target/debug/deps/kepik_tui-4f7ece71d54a7776 --ignored --exact terminal_tests::raw_mode_is_restored_after_partial_entry_and_before_previous_panic_hook --test-threads=1' /dev/null </dev/null` | 1 passed, 0 failed in a pseudo-terminal. |
| `kepik.exe version` | `kepik 0.6.0 (protocol kepik.ws.v1, schema 1)` |
| `kepik.exe doctor --json` | `ok=true`, `protocol=kepik.ws.v1`, `state_mutated=false` with isolated state. |
| `kepik.exe install local --bin-dir "$demoBin" --state-dir "$demoState" --json --from "$stage"` then `kepik.exe install rollback --bin-dir "$demoBin" --state-dir "$demoState" --json` | Rehearsal with copies of the previous install. `Prior=11 New=12 Returned=11 ChecksumsMatch=true`. The four restored hashes matched the original binaries. |
| `kepik.exe install status --json` | First installation validated with `installed=true`, `active_generation=12`, `manifest_matches_live=true`, `rollback_available=true`, `rollback_generation=11`. |
| `kepik-desktop.exe owned_daemon --ignored --test-threads=1` | 5 passed, 0 failed using `KEPIK_DESKTOP_TEST_DAEMON` set to the installed Windows daemon. |
| `cargo test -p kepik-daemon --lib --locked -- --ignored --test-threads=1 vault_roundtrip settings_restore_and_forget_after_restart` | 2 passed, 0 failed on WSL with Windows interop. |
| `KEPIK_TUI_PERF_SAMPLES=30 KEPIK_TUI_PERF_ENFORCE=1 cargo test --release -p kepik-tui --test perf --locked -- manual::manual_performance_report --ignored --exact --nocapture --test-threads=1` | 1 passed, 0 failed on 30 fresh processes per workload. All measured component ceilings satisfied. Changed frame p95 0.649 ms, delta to buffer p95 0.515 ms, replay peak 21.60 MiB. This measures components in memory. |
| `kepik-desktop.exe owned_daemon --ignored --test-threads=1` repeated 10 times with the corrected Windows release daemon | 50 passed, 0 failed. |
| `kepik.exe install local --bin-dir "$demoBin" --state-dir "$demoState" --json --from "$stage"` then `kepik.exe install rollback --bin-dir "$demoBin" --state-dir "$demoState" --json` | Rehearsal after the terminal fix. `Prior=12 New=13 Returned=12 ChecksumsMatch=true`. |
| `kepik.exe install status --json` then `kepik-desktop.exe owned_daemon --ignored --test-threads=1` | Post-rebuild installation. `installed=true`, `active_generation=13`, `manifest_matches_live=true`, `rollback_available=true`, `rollback_generation=12`. 5 passed, 0 failed against that installation. |
| `~/.cache/kepik-target/debug/deps/kepik_daemon-bb710b479fa89ad3 --ignored --test-threads=1 vault_roundtrip settings_restore_and_forget_after_restart` | 2 passed, 0 failed on the updated WSL daemon test binary. |
| `KEPIK_DESKTOP_TEST_DAEMON=/home/marty/kepik-verify-1216/linux-gate4/kepik-daemon cargo test -p kepik-desktop --locked owned_daemon -- --ignored --test-threads=1` | 5 passed, 0 failed. Both branch boundaries worked immediately after the final stream event. |
| `KEPIK_DESKTOP_TEST_DAEMON=/home/marty/kepik-verify-1216/linux-gate4/kepik-daemon ~/.cache/kepik-target/debug/deps/kepik_desktop-67eeba3a6afd8b50 owned_daemon --ignored --test-threads=1` repeated 10 times | 50 passed, 0 failed on Linux. |

The 31 ignored entries in the workspace command include platform-specific fixtures, manual measurements, deferred features and external-network checks. The relevant opt-in tests above were run separately. No live proxy, public release lookup or paused feature suite was run. The offline checks do not establish the behavior, cost or cache hit rate of a live model.
