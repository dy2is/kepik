# Provider accounts and quota handoff

The [account guide](../SETTINGS.md#multiple-accounts) describes the controls and the billing boundary. The [continuation tests](KEPIK-TOOL-CONTINUATIONS.md) describe the long-turn workload used here. Both the terminal and Desktop require a matching paired daemon for account management.

## What was exercised

- The provider list has one ChatGPT entry. A click opens the account menu. Desktop tests send pointer and keyboard events to the actual egui controls, check the French labels, navigate back with an existing draft, and check that undo cannot restore a submitted secret. Terminal tests cover the filter, mouse and keyboard actions, narrow layouts and a hidden key editor.
- Two synthetic ChatGPT registrations use the same display address with distinct bindings. Reconnecting one requires the same issued client ID and verified identity. Signing out clears its grant while keeping the registration. Removing a connected ChatGPT registration fails until the user signs out. An OS lock excludes concurrent changes to the same protected slot.
- Settings responses contain labels, status, opaque IDs and the provider's opt-in. The bridge test starts a real release daemon on loopback with two synthetic keys, selects one, opens a session, checks replay, removes the other key and restarts the daemon. A stale selection or catalog must fail. Protected storage tests cover legacy ChatGPT, OpenRouter and API key formats in disposable directories.
- Switching starts disabled. A refusal must identify the active provider's exact credit or allowance condition. The tests reject generic 402 and 429 responses, temporary throttles, ambiguous quota errors, spending caps, authentication failures, and output or provisional tool fragments. The replacement request counts against the original turn budget. Four simultaneous refusals for one registration advance the saved selection once.
- A loopback Responses fixture connects the real settings selector to the engine. A streamed allowance refusal on account 1 sends the same user input to account 2. A fresh engine uses account 2 again for the next turn. The fixture checks the authorization sequence, the model, disabled remote storage, two user rows, two turn endings, one account-change note and absence of credentials in the journal.
- The long-turn fixture includes 36 tool batches, a temporary server failure and a terminal plan refusal. A successful handoff produces 39 requests, 37 completions, 84 tool calls, 84 results, one user row and one turn ending. The first 38 requests use the original account. Only the last uses the replacement. Completed tools stay settled. A separate test checks that public observations survive while opaque Responses items issued to the first login never reach the second.

Tests use local fixtures and synthetic credentials. No live OAuth grant, actual provider request, real credit balance or provider-specific reset time was tested. The browser sign-in and remote revocation paths still depend on the provider. See [ChatGPT account handling](https://developers.openai.com/siwc/token-sharing-open-source/profiles-and-sessions) and [usage errors](https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery). Binary rollback preserves the state directory. Use a multi-account build to read an upgraded slot.

## Regression checks from final review

The following two commands ran on a second copy with the new tests and the implementation from the first acceptance run. Both produced a Rust assertion failure before the fixes. Each check is also present in the release candidate's focused suites.

| Command | Observed before the fix | Expected after the fix |
| --- | --- | --- |
| `cargo test -p kepik-core --lib account_switch_remembers_unpublished_output_across_responses_retries --locked` | One selection attempt after the provider reported an output token. Expected zero. | An error reporting tokens or a provisional item leaves the retry on the same account. A clean server error still permits a later, explicit limit to switch. |
| `cargo test -p kepik-daemon --lib profiles_legacy_slots_share_the_same_sign_out_lock_before_first_update --locked -- --ignored --test-threads=1` | The second launcher could read the grant while the first held its sign-out lock. | Both launchers use one opaque ID before the first update. Reading leaves the ciphertext untouched. The ID survives the encrypted slot upgrade. |

The migration derives the original profile identifier from a domain-separated digest of the encrypted slot revision and provider name. Two providers stored together receive distinct IDs. New profiles use random IDs. Updating an existing profile preserves its ID even though the encrypted bytes change.

## Workspace verification

The checkout included local edits and the independent Desktop update at `a916983`. The WSL run used Rust 1.99.0 as `marty`, two Cargo build jobs and four test threads. The first four commands ran in order on a copy of the checkout. The normal terminal dependency graph and the mechanism register were checked separately.

| Command | Observed result |
| --- | --- |
| `cargo fmt --all -- --check` | Exit 0, no diff. |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | Exit 0, finished dev profile. |
| `cargo test --workspace --locked --no-fail-fast` | 152 harnesses. 4,546 passed, 0 failed, 35 ignored. |
| `cargo build --workspace --release --locked` | Exit 0, finished release profile in 4m 46s. |
| `cargo tree -p kepik-tui -e normal --locked` | Only `kepik-types v0.6.0` appeared as an internal dependency. |
| `anti_slop_register-7e2fe1c60d7ac8b1 --test-threads=1` | 4 passed, 0 failed. |

The focused runs below reuse the named test executables from the workspace run. Their build-specific hashes are omitted here. The Desktop harness uses `KEPIK_DESKTOP_TEST_DAEMON` set to the matching release daemon and the Windows emoji font via WSL. Checks overlap with the workspace suite. Counts are separate. The 35 ignored cases include the platform-specific and serial checks exercised separately, a performance runner, external-service checks and deferred features. No live proxy, public release lookup or paused feature suite was run.

| WSL command | Passed | Failed |
| --- | ---: | ---: |
| `kepik_core account_switch --test-threads=1` | 10 | 0 |
| `kepik_daemon profiles_ sign_in:: --include-ignored --test-threads=1` | 24 | 0 |
| `kepik_daemon --ignored vault_roundtrip settings_restore_and_forget_after_restart --test-threads=1` | 2 | 0 |
| `kepik_tui settings::tests --test-threads=1` | 12 | 0 |
| `kepik_desktop --include-ignored --test-threads=1` | 124 | 0 |
| `script -q -e -c 'kepik_tui raw_mode_is_restored --ignored --test-threads=1 --color never' /dev/null` | 1 | 0 |
| `kepik_desktop owned_daemon --ignored --test-threads=1` run 5 times | 30 | 0 |

## Windows x64

The cross-build ran in WSL. The release executables and test harnesses were byte-compared against their staging copies, then executed on Windows. The release build completed in 7m 33s. The first seven Windows commands below returned 252 passes and zero failures in total. The daemon filter skips three opt-in tests. The next storage command runs those and the vault round-trip explicitly.

```sh
cargo build --release --locked --target x86_64-pc-windows-gnu -p kepik-cli -p kepik-daemon -p kepik-tui -p kepik-desktop
cargo test -p kepik-desktop --locked --target x86_64-pc-windows-gnu --no-run --message-format=json
cargo test -p kepik-core -p kepik-daemon -p kepik-tui --lib --locked --target x86_64-pc-windows-gnu --no-run --message-format=json
cargo test -p kepik-core --test w132_responses_plan_failures --locked --target x86_64-pc-windows-gnu --no-run --message-format=json
cargo test -p kepik-tui --test bell_tests --locked --target x86_64-pc-windows-gnu --no-run --message-format=json
```

| Windows command | Passed | Failed |
| --- | ---: | ---: |
| `kepik-desktop.exe --include-ignored --test-threads=1` | 124 | 0 |
| `kepik_core.exe account_switch long_silent_continuation unchanged_inspections operator_override no_progress::tests responses_completed_text_ projected_cache_ responses_retries_only_the_replan responses_retries_only_the_follow_up responses_never_restarts_visible_text repeated_directory_listing mixed_discovery_is_historical discovery_reuse_needs discovery_index_is_bounded economic_clear_and_replay recovered_read_survives persisted_read_placeholder_is_stable tools::windows_exec:: --test-threads=1` | 48 | 0 |
| `kepik_daemon.exe settings:: sign_in:: queue_usage_limit override_refusal override_turn_id_shape override_actor_rechecks_target --test-threads=1` | 40 | 0 |
| `kepik_daemon.exe --ignored profiles_legacy_slots vault_roundtrip settings_restore_and_forget_after_restart --test-threads=1` | 4 | 0 |
| `kepik_tui.exe settings::tests usage_limit terminal_error_creates_one_transcript_row --test-threads=1` | 15 | 0 |
| `bell_tests.exe --test-threads=1` | 15 | 0 |
| `w132_responses_plan_failures.exe --test-threads=1` | 6 | 0 |
| `kepik-desktop.exe owned_daemon --ignored --test-threads=1` run 5 times against the staged daemon | 30 | 0 |
| `kepik-desktop.exe owned_daemon --ignored --test-threads=1` against the installed daemon | 6 | 0 |

A local Windows harness opened two paired release daemons on a disposable project and the same fresh state directory. It submitted two synthetic keys, enabled automatic switching, loaded a manual model ID, selected the first account in the second process and tried to start a conversation from the stale catalog. The first process rejected the stale start. Removing the spare login disabled switching. A third process reopened the state, verified the selected profile, and removed the remaining key. The harness rejected any reply that echoed a synthetic key or the pairing value.

| Command from the local validation folder | Observed result |
| --- | --- |
| `node.exe .\validation\two-windows.mjs .\windows-accounts\kepik-daemon.exe` | `PASS 3 daemon starts, 2 simultaneous launchers, 16 RPCs, stable selection, stale catalog rejected, restart, no secrets echoed` |
| `node.exe .\validation\two-windows.mjs "$HOME\.local\bin\kepik-daemon.exe"` | Same result on the installed daemon. |
| `kepik.exe install status --json` | `installed=true active_generation=14 manifest_matches_live=true rollback_available=true rollback_generation=13` |
| `kepik.exe doctor --json` in a disposable state root | `ok=true protocol=kepik.ws.v1 rust_version=0.6.0 state_mutated=false` |

The Windows install check compared the SHA-256 digest of each of the four installed binaries to its staged build, and the four rollback binaries to the pre-install snapshot. The application, terminal, daemon and command-line launcher resolve to the same installation directory.

## Terminal component measurements

`KEPIK_TUI_PERF_SAMPLES=30 KEPIK_TUI_PERF_ENFORCE=1 cargo test --release -p kepik-tui --test perf --locked -- manual::manual_performance_report --ignored --exact --nocapture --test-threads=1` returned `1 passed`, `0 failed` and `measured_component_ceilings_satisfied=true`. Each workload ran in 30 fresh WSL processes with warm OS caches. Render measurements pooled 3,000 frames at 160 × 50 cells. Other builds were running on the host. This measures the in-memory components of the terminal. It excludes process startup, the terminal emulator, network latency and provider response time.

| Measurement | Observed | Project ceiling |
| --- | ---: | ---: |
| Changed frame, p95 | 1.025 ms | < 8 ms |
| Delta to buffer, p95 | 0.833 ms | ≤ 50 ms |
| Local edit to buffer, p95 | 0.658 ms | < 16 ms |
| Replay to buffer, maximum | 70.765 ms | ≤ 500 ms |
| Replay peak, maximum | 21.461 MiB | < 100 MiB |

## Negative controls

Each row edits one guard in a separate source copy and runs the command shown. The harness requires exit 101, the named test followed by `... FAILED` and a Rust `test result: FAILED` summary. Compilation errors and zero-test runs fail the evidence check. The original source is restored and byte-compared after each run. All 32 mutations were caught by the named tests. The unmodified sources pass the same cases.

| Change in the throwaway copy | Command |
| --- | --- |
| Accept unrelated HTTP status codes | `cargo test -p kepik-core --lib account_switch_requires_a_precise_non_conflicting_balance_refusal --locked` |
| Accept any OpenRouter limit source | `cargo test -p kepik-core --lib account_switch_requires_a_precise_non_conflicting_balance_refusal --locked` |
| Ignore Responses output already observed | `cargo test -p kepik-core --lib account_switch_does_not_repeat_partial_or_ambiguous_responses --locked -- --include-ignored --test-threads=1` |
| Preserve another account's opaque replay items | `cargo test -p kepik-core --lib account_switch_rebuilds_public_history_then_replays_only_new_native_items --locked` |
| Permit revisiting an attempted account | `cargo test -p kepik-core --lib account_switch_refuses_cycles_and_respects_request_budget --locked` |
| Adopt a sibling's account with unsettled actions | `cargo test -p kepik-core --lib account_switch_from_a_sibling_refuses_an_unsettled_effect --locked` |
| Ignore partial output from a previous retry | `cargo test -p kepik-core --lib account_switch_never_crosses_a_partial_chat_retry --locked -- --include-ignored --test-threads=1` |
| Disable a valid handoff in the stream | `cargo test -p kepik-core --lib account_switch_continues_long_turn_once_without_replaying_tools --locked -- --include-ignored --test-threads=1` |
| Ignore provisional Chat Completions fragments | `cargo test -p kepik-core --lib account_switch_classifies_streamed_credit_refusals_before_tool_release --locked -- --include-ignored --test-threads=1` |
| Drop the legacy identity field | `cargo test -p kepik-daemon --lib account_registration_migrates_embedded_v1_identity_without_the_auxiliary_file --locked` |
| Invalidate a grant on ambiguous refresh errors | `cargo test -p kepik-daemon --lib account_refresh_preserves_sessions_on_transient_and_ambiguous_failures --locked` |
| Permit the wrong registration on reconnect | `cargo test -p kepik-daemon --lib profiles_keep_stable_labels_for_same_email_and_reauthorize_only_the_selected_registration --locked -- --include-ignored --test-threads=1` |
| Allow a duplicate saved credential | `cargo test -p kepik-daemon --lib profiles_actions_require_pairing_exact_route_and_opaque_id --locked -- --include-ignored --test-threads=1` |
| Advance without opt-in | `cargo test -p kepik-daemon --lib profiles_pause_attempted_accounts_until_explicit_reselection --locked -- --include-ignored --test-threads=1` |
| Skip the sign-out lock | `cargo test -p kepik-daemon --lib profiles_revocation_stops_only_the_retiring_grant_before_the_server_replies --locked -- --include-ignored --test-threads=1` |
| Ignore a later manual selection | `cargo test -p kepik-daemon --lib profiles_parallel_refusals_choose_the_same_account_without_downgrading_consent --locked -- --include-ignored --test-threads=1` |
| Allow generic credits to switch OpenRouter | `cargo test -p kepik-daemon --lib profiles_openrouter_requires_an_explicit_router_balance_refusal --locked -- --include-ignored --test-threads=1` |
| Let a paused account use its catalog | `cargo test -p kepik-daemon --lib profiles_paused_account_cannot_use_a_stale_catalog_even_with_the_same_id --locked` |
| Remove the per-slot writer lock | `cargo test -p kepik-daemon --lib profiles_separate_launchers_serialize_refresh_but_do_not_lock_unrelated_providers --locked` |
| Accept a different login during renewal | `cargo test -p kepik-daemon --lib profiles_renewal_wait_observes_only_the_original_login --locked -- --include-ignored --test-threads=1` |
| Drop the new selection before storing it | `cargo test -p kepik-daemon --lib profiles_real_selector_routes_only_the_refused_request_and_keeps_the_next_turn --locked -- --include-ignored --test-threads=1` |
| Retain a catalog after a change of login | `cargo test -p kepik-daemon --lib profiles_catalog_belongs_to_the_login_that_fetched_it --locked` |
| Enable the switch on an inactive profile | `cargo test -p kepik-desktop --bin kepik-desktop inactive_profiles_do_not_launch_auth_or_enable_switching --locked` |
| Omit the account ID from the selected action | `cargo test -p kepik-desktop --bin kepik-desktop provider_switch_is_explicit_scoped_and_resets_paused_accounts_by_id --locked` |
| Make a key visible in the editor | `cargo test -p kepik-desktop --bin kepik-desktop adding_a_key_masks_input_and_errors_and_preserves_manual_model_selection --locked` |
| Ignore the active-account check | `cargo test -p kepik-tui --lib inactive_accounts_cannot_be_bypassed_by_a_custom_model_or_auto_switch --locked` |
| Let filtering with spaces toggle the switch | `cargo test -p kepik-tui --lib filtering_with_spaces_cannot_enable_automatic_switching --locked` |
| Process a hidden key editor | `cargo test -p kepik-tui --lib hidden_key_entry_cannot_submit_or_collect_more_text_until_resized --locked` |
| Replace sign-out with removal | `cargo test -p kepik-tui --lib chatgpt_sign_out_keeps_the_account_until_explicit_removal --locked` |
| Forget unpublished output on a Responses stream retry | `cargo test -p kepik-core --lib account_switch_remembers_unpublished_output_across_responses_retries --locked -- --include-ignored --test-threads=1` |
| Ignore output counters from an HTTP error before retry | `cargo test -p kepik-core --lib account_switch_remembers_unpublished_output_across_responses_retries --locked -- --include-ignored --test-threads=1` |
| Give the same legacy login two different revocation locks | `cargo test -p kepik-daemon --lib profiles_legacy_slots_share_the_same_sign_out_lock_before_first_update --locked -- --include-ignored --test-threads=1` |
