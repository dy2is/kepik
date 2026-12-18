# Custom provider and account qualification

Local review on 2026-12-17. See the [provider guide](../SETTINGS.md#custom-providers) and [account behavior](../SETTINGS.md#multiple-accounts). The final source was the working tree at `fbdd74bc10dc8fce8edf13d4804f8bf64b0db74f`, including local edits. The build identifier alone does not reproduce the tree.

## Scope

- Desktop and the terminal offer preview, per-model details, visibility, editing, multiple keys and removal. A preview is a ten-minute, single-use receipt. No model is selected by previewing the list. A changed destination requires explicit confirmation, gets a new identity and receives no previously saved credential.
- Standard Chat Completions discovery supports a custom path, bounded pagination and an optional set of 24 individual detail lookups per check. Ollama and LM Studio have their own discovery formats. Discovery uses metadata, never a generation probe. Details describe the provider. The custom chat path sends text. Missing facts remain unknown.
- The picker rereads the list on open. Its one-minute refresh reuses the existing paired daemon. Desktop requires focus. No background service was installed. Refresh, including a failed refresh with manual IDs, leaves model selection to the operator.
- The named-provider test iterates 40 presets plus ChatGPT, OpenRouter, OpenAI, Gemini and Anthropic. It exercises two synthetic accounts and a separate consent setting per provider. The legacy environment-configured route can be used as an address template. Environment credentials stay outside the pool.
- A loopback server rejects the first custom request with `credit_balance_exhausted`. The real engine retries the same model, message list and API path on the second key. The next turn keeps that key. The test checks the two recorded user turns and the absence of the synthetic secrets. Vendor-specific checks use synthetic error responses and exact origins. A generic rate limit, spending cap or partially produced answer cannot authorize a switch.

## Windows

Cross-compilation used Ubuntu WSL as `marty`. The Windows executables were byte-compared with the cross-build outputs and run on Windows. Local fixtures used separate user, project and state directories.

| Command | Observed output |
| --- | --- |
| `cargo build --release --locked --target x86_64-pc-windows-gnu -p kepik-cli -p kepik-daemon -p kepik-tui -p kepik-desktop` | Finished release profile in 8m 52s |
| `cargo test -p kepik-core -p kepik-daemon -p kepik-tui --lib --locked --target x86_64-pc-windows-gnu --no-run --message-format=json` | Finished test profile in 3m 45s |
| `cargo test -p kepik-desktop --locked --target x86_64-pc-windows-gnu --no-run --message-format=json` | Finished test profile in 3m 43s |
| `cargo clippy -p kepik-daemon --target x86_64-pc-windows-gnu --all-targets --locked --no-deps -- -D warnings` | Finished dev profile in 40.33s |

`node ./validation/checks.mjs full` reported `9 suites, 320 passed, 0 failed, 0 ignored`. The harness invoked the following test executables.

| Windows command | Passed | Failed | Ignored |
| --- | ---: | ---: | ---: |
| `checks/kepik_core.exe provider::discovery --test-threads=1 --include-ignored` | 7 | 0 | 0 |
| `checks/kepik_core.exe account_switch --test-threads=1 --include-ignored` | 11 | 0 | 0 |
| `checks/kepik_core.exe provider::validation --test-threads=1 --include-ignored` | 3 | 0 | 0 |
| `checks/kepik_daemon.exe profiles_ --test-threads=1 --include-ignored` | 19 | 0 | 0 |
| `checks/kepik_daemon.exe custom_provider --test-threads=1 --include-ignored` | 9 | 0 | 0 |
| `checks/kepik_daemon.exe vault_roundtrip --test-threads=1 --include-ignored` | 1 | 0 | 0 |
| `checks/kepik_daemon.exe settings_restore_and_forget_after_restart --test-threads=1 --include-ignored` | 1 | 0 | 0 |
| `checks/kepik_tui.exe settings:: --test-threads=1 --include-ignored` | 15 | 0 | 0 |
| `checks/kepik-desktop.exe --test-threads=1 --include-ignored` | 254 | 0 | 0 |

### Paired release checks

The commands below run from the local build bundle. They start disposable daemons, use only loopback fixtures, and close their own processes.

| Command | Observed output |
| --- | --- |
| `node ./validation/custom-windows.mjs ./stage/kepik-daemon.exe` | PASS, 3 daemon starts, 2 simultaneous launchers, 43 RPCs, 18 catalog requests, 2 providers, 3 keys |
| `node ./validation/custom-windows.mjs ./stage/kepik-daemon.exe ./checks/prior-daemon.exe` | PASS, same counts, old and new DPAPI implementations read each other's synthetic vault writes |
| `node ./validation/catalog-load.mjs ./stage/kepik-daemon.exe` | PASS, 4,096 models across 14 pages in 95 ms, 0 unsolicited detail requests, 24/48/56/56 cumulative detail rows, 106 expected requests, 0 unexpected requests |
| `node ./validation/handoff.mjs ./stage/kepik-daemon.exe` | PASS, no switch before consent, on generic quota or after visible output. On confirmed depletion, #3 → #1 → #2. The next turn and restart retained #2. All-empty stopped without a loop. Manual resume succeeded. |
| `./validation/install-check.ps1` | PASS, temporary generations 1 → 2 → 1, all four binaries matched at every step |

The prior daemon is the earlier build of this change using the PowerShell bridge. Windows now uses in-process DPAPI. The slot and directory binding is unchanged. The compatibility check covers a preserved session, a new model, an intentional outage and recovery, account isolation, stale revisions, a retired connection and rejected access. The timing is a local RPC measurement. It excludes drawing the list and internet latency.

### Local installation

The Windows status initially reported generation 14 with a mismatched manifest. The local installer preserved a verified copy of the exact prior binaries. Separate local backups preserve the previous rollback set as well.

| Command from the build directory | Observed |
| --- | --- |
| `./stage/kepik.exe install local --from "$stage" --json` | `ok=true`, generation 15 |
| `kepik install status --json` | `installed=true`, `active_generation=15`, `manifest_matches_live=true`, `rollback_generation=14`, `rollback_available=true` |
| `node ./validation/custom-windows.mjs "$live"` | PASS, 43 paired RPCs against the installed Windows daemon |
| `node ./validation/handoff.mjs "$live"` | PASS, #3 → #1 → #2, 0 unexpected requests |
| `node ./validation/catalog-load.mjs "$live"` | PASS, 4,096 models across 14 pages in 86 ms on loopback, 0 unexpected requests |

Here `$stage` is the absolute staged directory and `$live` is the daemon in the local bin directory. The four installed SHA-256 digests matched the staged binaries. All four rollback files matched the pre-update backups.

### French desktop review

`cargo test -p kepik-desktop view_provider_in_french_local --locked -- --test-threads=1 --nocapture` in a disposable instrumentation copy reported `1 passed; 0 failed`. It used the real modal and synthetic data. The local `validation/frames` directory contains seven software renders of egui meshes at 740 × 940, 760 × 1,120 and 460 × 530. The frames cover the provider list, add form, review, expanded model, compact review, key management and the single ChatGPT submenu. The renderer is separate from the product.

## WSL acceptance

Run in Ubuntu 24.04 under `marty`. The workspace used the checked-in lockfile, two Cargo jobs, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_INCREMENTAL=0` and `RUST_TEST_THREADS=2`. Cargo target artifacts were outside the working tree.

| Command | Observed output at `9b0f866` |
| --- | --- |
| `cargo fmt --all -- --check` | Exit 0, no output |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | Finished dev profile in 2m 16s |
| `cargo test --workspace --locked --no-fail-fast` | 152 suites, 4,738 passed, 0 failed, 39 ignored |
| `cargo build --workspace --release --locked` | Finished release profile in 4m 02s |
| `cargo tree -p kepik-tui -e normal --locked` | The only Kepik dependency was `kepik-types` |
| `"$base/replay-daemon" custom_provider profiles_ vault_ settings_restore_and_forget_after_restart --test-threads=1 --include-ignored` | 31 passed, 0 failed, 0 ignored |

Earlier runs under concurrent load included a WSL credential-protection failure and five engine deadline failures across two runs. The isolated WSL command `"$base/daemon-repeat" custom_provider --include-ignored --test-threads=4` reported 8 passes and zero failures on each of four runs. The OS reported no cause for the original interruption. The WSL bridge now distinguishes one interrupted transport retry from a cryptographic rejection. On Windows the daemon no longer launches a helper for DPAPI.

`"$base/replay-core" engine::tests::repeated_exec_ every_error_site_maps_to_exactly_one_variant thirteen_trace_contracts_stay_byte_identical deterministic_pressure_episode_survives_journal_reopen --test-threads=1` reported 6 passes on each of three runs. Deadlines, acceptance criteria and default ignore lists stayed unchanged. The full workspace run above then passed.

## Negative controls

The isolated test tree at `9b0f866` was restored after each edit. The negative-control script changed one guard per run. It required exit 101 and a failed assertion in the named test. A compilation failure or an empty filter would not count. The later Responses validation changes touched a different part of `provider.rs`.

`bash "$base/controls3.sh"` printed `RESTORED`. The follow-up `grep -c ' witnessed$' "$evidence/controls3/results.log"` returned `24`. Comparing the 29 touched Rust files with `cmp` produced no differences. The bundle includes the specific edits and results.

| Guard removed in a test copy | Exact command | Observed |
| --- | --- | --- |
| `path` | `cargo test -p kepik-core --lib discovery_keeps_one_exact_origin_and_prefix_across_pages_and_chat --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `no-redirect`, `no-echo` | `cargo test -p kepik-core --lib discovery_never_follows_upstream_links_or_echoes_keys_and_reports_partial_lists --locked -- --include-ignored --test-threads=1` | 2 expected failures |
| `balance-host` | `cargo test -p kepik-core --lib account_switch_vendor_codes_require_the_exact_origin_and_exclude_caps_and_partial_results --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `page-origin`, `page-path` | `cargo test -p kepik-core --lib discovery_next_link_only_copies_pagination_fields_at_the_exact_catalog_path --locked -- --include-ignored --test-threads=1` | 2 expected failures |
| `detail-id` | `cargo test -p kepik-core --lib discovery_individual_details_require_exact_ids_and_do_not_repeat_on_refresh --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `modalities` | `cargo test -p kepik-core --lib discovery_preserves_unknowns_and_does_not_infer_features_from_names --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `chat-only`, `key-substitution`, `preview-reuse` | `cargo test -p kepik-daemon --lib custom_provider_preview_is_paired_single_use_and_bound_to_the_exact_key --locked -- --include-ignored --test-threads=1` | 3 expected failures |
| `dpapi-root`, `dpapi-slot` | `cargo test -p kepik-daemon --lib vault_roundtrip --locked -- --include-ignored --test-threads=1` | 2 expected failures |
| `dpapi-rejection` | `cargo test -p kepik-daemon --lib vault_interop_retries_one_interruption_but_never_a_dpapi_rejection --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `destination` | `cargo test -p kepik-daemon --lib custom_provider_requires_a_clean_explicit_destination --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `replace-confirm`, `forward-old-key` | `cargo test -p kepik-daemon --lib custom_provider_edits_preserve_same_address_and_never_forward_old_keys_to_a_replacement --locked -- --include-ignored --test-threads=1` | 2 expected failures |
| `stale-save` | `cargo test -p kepik-daemon --lib custom_provider_vault_survives_restart_and_serializes_stale_edits --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `visibility` | `cargo test -p kepik-daemon --lib custom_provider_visibility_is_bound_to_review_and_new_models_default_to_visible --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `manual-outage` | `cargo test -p kepik-daemon --lib custom_provider_refresh_retains_remote_models_during_a_manual_fallback_outage --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `refresh-time` | `cargo test -p kepik-desktop catalog_refresh_is_lazy_and_errors_never_erase_known_models --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `route-identity` | `cargo test -p kepik-desktop custom_provider_same_name_is_not_the_same_connection --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `preview-start` | `cargo test -p kepik-desktop custom_provider_real_form_previews_without_saving_or_picking_and_requires_confirmation --locked -- --include-ignored --test-threads=1` | 1 expected failure |
| `refresh-tui` | `cargo test -p kepik-tui --lib custom_provider_terminal_refresh_is_scoped_and_details_preserve_the_search --locked -- --include-ignored --test-threads=1` | 1 expected failure |

## Limits of this evidence

The tests use synthetic credentials, local catalogs, headless egui interactions, terminal tests and real local release processes. No personal account, paid request, remote billing event, or real provider catalog was used. Providers may omit capabilities or return ambiguous errors. A provider without a supported depletion signal still allows manual selection. The checks do not qualify an external release.
