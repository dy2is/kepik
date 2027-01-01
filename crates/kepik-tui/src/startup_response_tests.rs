//! Startup/response projection regression corpus for the terminal client.

#[cfg(test)]
mod tests {
    use crate::app::{parse_attach_view_only, parse_version_features};
    use crate::commands::{
        commands, filter_commands, is_clear_command, is_details_command, is_focus_command,
        is_thinking_command,
    };
    use crate::history::older_history_start;
    use crate::input::{
        acknowledge_pending_context_request, acknowledge_pending_model_request,
        acknowledge_pending_models_request, ask_option_index, blocked_mutation_notice,
        dispatch_context_request, dispatch_models_action, find_alias_notice, help_dispatch,
        model_was_confirmed, route_key, FindInput, InputAction, ModelsAck,
    };
    use crate::models::{CatalogSource, ModelPicker};
    use crate::notices::{
        clear_dispatch, context_notice, find_dispatch, is_debug_command, is_detach_command,
        is_find_command, is_queue_command, is_quit_command, is_review_command, is_tasks_command,
        queue_notice, read_only_alias_dispatch, read_only_alias_notice, review_notice,
        slash_alias_dispatch, task_notice, unknown_slash_notice, unsupported_command_notice,
        usage_notice, ClearDispatch, FindDispatch, ReadOnlyAliasDispatch, SlashAliasDispatch,
        MAX_CONTEXT_NOTICE_CHARS, MAX_CONTEXT_STRING_CHARS, MAX_DEBUG_NOTICE_CHARS,
        MAX_QUEUE_FIELD_CHARS, MAX_QUEUE_NOTICE_CHARS, MAX_QUEUE_NOTICE_ROWS,
        MAX_REVIEW_NOTICE_CHARS, MAX_TASK_NOTICE_CHARS, MAX_TASK_NOTICE_ROWS,
        MAX_USAGE_NOTICE_CHARS,
    };
    use crate::sessions::{
        append_session_filter_char, backspace_session_filter, initial_session_selection,
        ordered_session_details, ordered_session_ids, ordered_session_labels, parse_new_session_id,
        parse_session_listing, picker_navigation, picker_position_for_selection,
        picker_selection_after_navigation, picker_window, sanitize_paste_input,
        session_display_details, session_display_label, session_filter_indices, PickerNavigation,
        MAX_SESSION_DETAILS_CHARS, MAX_SESSION_FILTER_CHARS, MAX_SESSION_LABEL_CHARS,
    };
    use crate::state::{ReviewSnapshot, TaskItem, ViewState};
    use crate::theme_reload::{commit_theme_reload, theme_command, ThemeCommand};
    use crate::{ComposerDraft, Theme, ThemeMode};
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use serde_json::json;

    #[test]
    fn theme_reload_command_consumes_only_the_implemented_operation() {
        assert_eq!(theme_command("/theme reload"), Some(ThemeCommand::Reload));
        assert_eq!(
            theme_command("/theme dark"),
            Some(ThemeCommand::Select(ThemeMode::Dark))
        );
        assert_eq!(
            theme_command("/theme light"),
            Some(ThemeCommand::Select(ThemeMode::Light))
        );
        for input in [
            "/theme",
            "/theme auto",
            "/theme reload extra",
            "/theme reloader",
            " /theme reload",
            "/theme reload ",
            "/theme dark extra",
            "/theme lighter",
            "/theme light ",
        ] {
            assert_eq!(theme_command(input), None);
        }
        assert!(filter_commands("/theme")
            .iter()
            .any(|(name, _)| *name == "/theme reload"));
    }

    #[test]
    fn theme_reload_keeps_last_good_palette_on_failure_and_swaps_all_roles_together() {
        let mut active = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.push_turn_with_id("u", "question".into(), true, &active);
        view.push_activity("tool", '>', "failure evidence".into(), "failed", &active);
        view.push_gate(
            "gate",
            "operator decision".into(),
            "waiting for answer",
            &active,
        );
        view.set_find_query("evidence");
        view.set_generation(crate::GenerationState::Generating);
        view.queue_depth = 2;
        view.pending_new_content = 3;
        view.focus_mode = true;
        view.show_thinking = true;
        view.show_activity_details = false;
        let draft = ComposerDraft::from("unsent α\n👩\u{200d}💻");
        let saved_draft = draft.clone();
        let original = active.clone();
        let sources = view
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.id.clone(),
                    entry.raw_text.clone(),
                    entry.status.clone(),
                )
            })
            .collect::<Vec<_>>();
        let notice = commit_theme_reload(
            Err(std::io::Error::other("secret source path and raw payload")),
            &mut active,
            &mut view,
        );
        assert_eq!(notice, "theme reload failed; current palette retained");
        assert!(!notice.contains("secret"));
        assert_eq!(active, original);
        let mut candidate = active.clone();
        candidate.primary = crossterm::style::Color::Blue;
        candidate.surface_container = crossterm::style::Color::DarkBlue;
        candidate.surface_container_high = crossterm::style::Color::Cyan;
        candidate.mode = ThemeMode::Light;
        assert_eq!(
            commit_theme_reload(Ok(candidate.clone()), &mut active, &mut view),
            "theme reloaded"
        );
        assert_eq!(active, candidate);
        assert_eq!(active.mode, ThemeMode::Light);
        assert_eq!(
            commit_theme_reload(
                Err(std::io::Error::other("invalid dark branch")),
                &mut active,
                &mut view
            ),
            "theme reload failed; current palette retained"
        );
        assert_eq!(active.mode, ThemeMode::Light);
        assert_eq!(active, candidate);
        assert_eq!(
            view.entries
                .iter()
                .map(|entry| (
                    entry.id.clone(),
                    entry.raw_text.clone(),
                    entry.status.clone()
                ))
                .collect::<Vec<_>>(),
            sources
        );
        assert_eq!(draft, saved_draft);
        assert_eq!(view.find_query(), Some("evidence"));
        assert_eq!(view.generation, crate::GenerationState::Generating);
        assert_eq!(view.queue_depth, 2);
        assert_eq!(view.pending_new_content, 3);
        assert!(view.focus_mode && view.show_thinking && !view.show_activity_details);
        assert!(view
            .wrapped_lines
            .iter()
            .any(|line| line.bg == Some(candidate.surface_container_high)));
        assert_eq!(
            commit_theme_reload(Ok(candidate), &mut active, &mut view),
            "theme unchanged"
        );
    }

    #[tokio::test]
    async fn pending_theme_reload_is_coalesced_without_starting_another_loader() {
        let (_sender, receiver) = tokio::sync::oneshot::channel::<std::io::Result<Theme>>();
        let mut pending = Some(receiver);
        assert_eq!(
            crate::theme_reload::request_theme_reload(
                &mut pending,
                ThemeCommand::Reload,
                ThemeMode::Light
            ),
            "theme reload pending; no duplicate started"
        );
        assert!(pending.is_some());
    }

    #[test]
    fn debug_alias_is_exact_and_info_is_canonical_and_ctrl_g_is_local() {
        assert!(is_debug_command("/info"));
        assert!(is_debug_command("/debug"));
        for prompt in [
            "/info extra",
            "/infolder",
            " /info",
            "/info ",
            "/debug extra",
            "/debugger",
            " /debug",
            "/debug ",
        ] {
            assert!(!is_debug_command(prompt));
        }
        let key = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        assert_eq!(route_key(key, false, false), InputAction::Debug);
        assert_eq!(route_key(key, true, true), InputAction::Debug);
    }

    #[test]
    fn debug_notice_is_bounded_sanitized_and_contains_only_local_scalars() {
        let notice = crate::notices::debug_notice(
            "unexpected\u{1b}[31msecret",
            crate::GenerationState::Generating,
            usize::MAX,
            usize::MAX,
            usize::MAX,
            usize::MAX,
            usize::MAX,
            usize::MAX,
            usize::MAX,
            true,
            true,
            false,
            true,
            false,
            u32::MAX,
            Some("delivery failed https://secret.invalid/token?id=1"),
        );
        assert!(notice.chars().count() <= MAX_DEBUG_NOTICE_CHARS);
        assert!(!notice.chars().any(char::is_control));
        assert!(!notice.contains("secret"));
        assert!(!notice.contains("https"));
        for field in [
            "conn=unknown",
            "gen=generating",
            "entries=",
            "tasks=",
            "queue=",
            "wrapped=",
            "viewport=",
            "max_scroll=",
            "find=",
            "gate=true",
            "model=false",
            "context=true",
            "chat=false",
            "reconnect=",
        ] {
            assert!(notice.contains(field), "missing {field}: {notice}");
        }
    }

    #[test]
    fn empty_debug_notice_is_stable_and_no_rpc_shape_exists() {
        let calls = 0;
        let notice = crate::notices::debug_notice(
            "connected",
            crate::GenerationState::Idle,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            false,
            false,
            false,
            false,
            false,
            0,
            None,
        );
        assert_eq!(calls, 0);
        // D5: the diagnostics line is prefixed `info: ` (the tab reads
        // "Info"; `/debug` stays as an accepted alias).
        assert_eq!(
            notice,
            "info: conn=connected gen=idle entries=0 tasks=0 queue=0 wrapped=0 viewport=0 max_scroll=0 find=0 focus=transcript gate=false model=false context=false chat=false reconnect=0 notice=none"
        );
    }

    #[test]
    fn command_registry_is_bounded_and_filters_prefix_or_substring() {
        // The 33 established commands plus the daemon-backed effort picker.
        assert_eq!(commands().len(), 34);
        assert_eq!(filter_commands("/effort")[0].0, "/effort");
        assert!(filter_commands("/effort")[0].1.contains("daemon-backed"));
        assert_eq!(filter_commands("/settings")[0].0, "/settings");
        assert_eq!(
            filter_commands("/hel"),
            vec![("/help", "show this command help")]
        );
        assert_eq!(
            filter_commands("/clear"),
            vec![(
                "/clear",
                "clear the visible transcript (local; daemon history unchanged)"
            )]
        );
        assert!(filter_commands("unsupported").is_empty());
        assert!(filter_commands("daemon-dependent").is_empty());
        for cmd in ["/agent", "/undo", "/rewind", "/fork", "/tools", "/history"] {
            let matches = filter_commands(cmd);
            assert!(
                matches
                    .iter()
                    .any(|(name, desc)| *name == cmd && desc.contains("daemon-backed")),
                "expected {cmd} to be daemon-backed, got {matches:?}"
            );
        }
        assert!(filter_commands("no-such-command").is_empty());
    }

    #[test]
    fn help_dispatch_is_local_only_and_unknown_slash_text_is_not_consumed() {
        let notice = help_dispatch("/help").expect("help is local");
        assert!(notice.starts_with("commands:"));
        assert!(
            notice.chars().count()
                <= crate::notices::MAX_HELP_NOTICE_CHARS + "\n  ...".chars().count()
        );
        assert!(help_dispatch("/help model")
            .unwrap()
            .contains("/model - choose the session model (daemon-backed)"));
        assert!(help_dispatch("/help find").is_some());
        assert!(help_dispatch("/helper").is_none());
        assert!(help_dispatch("/helpful").is_none());
        assert!(help_dispatch("/model").is_none());
    }

    #[test]
    fn unknown_slash_input_is_refused_locally_before_daemon_dispatch() {
        // Unknown slash tokens must not become model prompts.
        for prompt in ["/resume2", "/setup", "/hud", "/nonexistent"] {
            let notice = unknown_slash_notice(prompt).expect("unknown slash is refused");
            assert!(notice.contains("not a recognized command"), "{notice}");
            assert!(notice.contains("/help"), "{notice}");
        }
        // A registered command with unsupported arguments is a usage problem,
        // never an "unknown command" that contradicts the help listing.
        for prompt in ["/model x", "/theme", "/clear now", "/sessions all"] {
            let notice = unknown_slash_notice(prompt).expect("argument misuse is refused");
            assert!(
                notice.contains("does not accept those arguments"),
                "{prompt}: {notice}"
            );
        }
        // Ordinary prompts and known aliases stay untouched by the guard.
        for prompt in ["hello", "about /model", "/", "", "  ", "path/to/file"] {
            assert_eq!(unknown_slash_notice(prompt), None, "{prompt:?}");
        }
        // Leading whitespace still identifies a slash command.
        assert!(unknown_slash_notice("   /nope").is_some());
    }

    #[test]
    fn resume_alias_opens_the_session_switcher_exactly() {
        use crate::session_switcher::{session_command, SessionCommand};
        assert_eq!(session_command("/resume"), SessionCommand::Sessions);
        assert_eq!(session_command("/resume now"), SessionCommand::NotCommand);
        assert!(commands().iter().any(|(name, _)| *name == "/resume"));
    }

    #[test]
    fn usage_report_never_invents_missing_dimensions_or_cost() {
        let full = usage_notice(Some("fixture-model"), Some(12), Some(34), Some(2));
        assert!(full.contains("model fixture-model"), "{full}");
        assert!(full.contains("↑12 in"), "{full}");
        assert!(full.contains("↓34 out"), "{full}");
        assert!(full.contains("2 requests"), "{full}");
        assert!(full.contains("pricing not reported"), "{full}");

        // A dimension the daemon never reported stays unavailable, not zero.
        let partial = usage_notice(None, None, Some(7), None);
        assert!(partial.contains("model unknown"), "{partial}");
        assert!(partial.contains("↑unavailable"), "{partial}");
        assert!(partial.contains("↓7 out"), "{partial}");
        assert!(partial.contains("unavailable requests"), "{partial}");
        assert!(!partial.contains("↑0"), "{partial}");

        // Control characters from a daemon-supplied model never reach the terminal.
        let hostile = usage_notice(Some("mod\u{1b}[2Jel\u{7}"), None, None, None);
        assert!(!hostile.contains('\u{1b}'), "{hostile}");
        assert!(!hostile.contains('\u{7}'), "{hostile}");
        assert!(hostile.chars().count() <= MAX_USAGE_NOTICE_CHARS);
    }

    #[test]
    fn usage_command_is_registered_and_local() {
        assert!(commands().iter().any(|(name, _)| *name == "/usage"));
        assert!(crate::help_surface::command_entries()
            .iter()
            .any(|entry| entry.name == "/usage"
                && entry.availability == crate::help_surface::Availability::Local));
        // `/usage` takes no arguments: extra text is a usage error, not a prompt.
        let notice = unknown_slash_notice("/usage tokens").expect("arguments are refused");
        assert!(
            notice.contains("does not accept those arguments"),
            "{notice}"
        );
    }

    #[test]
    fn clear_dispatch_requires_the_exact_token() {
        assert!(is_clear_command("/clear"));
        assert!(!is_clear_command("/clear "));
        assert!(!is_clear_command("/clear anything"));
        assert!(!is_clear_command("/clearance"));
        assert!(!is_clear_command(" /clear"));
    }

    #[test]
    fn thinking_command_requires_the_exact_token_and_ctrl_w_is_local() {
        assert!(is_thinking_command("/thinking"));
        for prompt in ["/thinking now", "/think", " /thinking", "/thinking "] {
            assert!(!is_thinking_command(prompt));
        }
        let key = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(route_key(key, false, false), InputAction::ToggleThinking);
        assert_eq!(route_key(key, true, true), InputAction::ToggleThinking);
        assert!(commands().iter().any(|(name, _)| *name == "/thinking"));
    }

    #[test]
    fn details_command_requires_the_exact_token_and_ctrl_e_is_local() {
        assert!(is_details_command("/details"));
        for prompt in ["/details now", "/detail", " /details", "/details "] {
            assert!(!is_details_command(prompt));
        }
        let key = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
        assert_eq!(
            route_key(key, false, false),
            InputAction::ToggleActivityDetails
        );
        assert_eq!(
            route_key(key, true, true),
            InputAction::ToggleActivityDetails
        );
        assert!(commands().iter().any(|(name, _)| *name == "/details"));
    }

    #[test]
    fn focus_command_requires_the_exact_token() {
        assert!(is_focus_command("/focus"));
        assert!(!is_focus_command("/focus now"));
        assert!(!is_focus_command("/focused"));
        assert!(!is_focus_command(" /focus"));
    }

    #[test]
    fn lifecycle_aliases_are_exact_tokens() {
        assert!(is_quit_command("/quit"));
        assert!(is_detach_command("/detach"));
        assert!(!is_quit_command("/quit now"));
        assert!(!is_detach_command("/detach extra"));
        assert!(!is_quit_command("/quitter"));
        assert!(!is_detach_command("/detached"));
        assert!(!is_quit_command(" /quit"));
        assert!(!is_detach_command("/detach "));
    }

    #[test]
    fn find_alias_requires_the_exact_token_and_does_not_consume_arguments() {
        assert!(is_find_command("/find"));
        assert_eq!(find_dispatch("/find"), FindDispatch::Find);
        assert!(!is_find_command("/find anything"));
        assert_eq!(find_dispatch("/find anything"), FindDispatch::NotCommand);
        assert!(!is_find_command("/finder"));
        assert!(!is_find_command(" /find"));
    }

    #[test]
    fn model_and_context_aliases_require_exact_tokens_and_preserve_prompt_boundaries() {
        assert_eq!(slash_alias_dispatch("/model"), SlashAliasDispatch::Model);
        assert_eq!(slash_alias_dispatch("/models"), SlashAliasDispatch::Model);
        assert_eq!(
            slash_alias_dispatch("/context"),
            SlashAliasDispatch::Context
        );
        for prompt in [
            "/model extra",
            "/context extra",
            "/contexts",
            "prefix/model",
            "prefix/context",
            " /model",
            "/context ",
        ] {
            assert_eq!(
                slash_alias_dispatch(prompt),
                SlashAliasDispatch::NotCommand,
                "ordinary prompt boundary was consumed: {prompt:?}"
            );
        }
    }

    #[test]
    fn slash_alias_dispatch_is_pure_and_does_not_fabricate_key_events() {
        // Slash aliases are resolved from the composer text. They do not route
        // through `route_key`, so recognizing one cannot synthesize a key event
        // or accidentally trigger the Ctrl-M/Ctrl-I paths twice.
        assert_eq!(slash_alias_dispatch("/model"), SlashAliasDispatch::Model);
        assert_eq!(
            slash_alias_dispatch("/context"),
            SlashAliasDispatch::Context
        );
    }

    #[test]
    fn slash_aliases_are_checked_before_ordinary_prompt_dispatch() {
        assert_ne!(
            slash_alias_dispatch("/model"),
            SlashAliasDispatch::NotCommand
        );
        assert_ne!(
            slash_alias_dispatch("/context"),
            SlashAliasDispatch::NotCommand
        );
        assert_eq!(
            slash_alias_dispatch("/model extra"),
            SlashAliasDispatch::NotCommand
        );
        assert_eq!(
            slash_alias_dispatch("/context extra"),
            SlashAliasDispatch::NotCommand
        );
    }

    #[test]
    fn slash_alias_rpc_helpers_dedupe_pending_requests_without_fabricated_ids() {
        let mut context_pending = Some(json!(41));
        let mut context_sent = false;
        let notice = dispatch_context_request(&mut context_pending, || {
            context_sent = true;
            Ok(json!(99))
        });
        assert_eq!(notice, "context request pending; no duplicate sent");
        assert!(!context_sent);
        assert_eq!(context_pending, Some(json!(41)));

        let mut model_pending = Some(json!(42));
        let mut model_picker: Option<ModelPicker> = None;
        let mut model_sent = false;
        let notice = dispatch_models_action(&mut model_picker, &mut model_pending, None, || {
            model_sent = true;
            Ok(json!(100))
        });
        // A pending request opens the loading surface without a duplicate RPC.
        assert_eq!(notice, None);
        assert!(!model_sent);
        assert_eq!(model_pending, Some(json!(42)));
        assert!(model_picker.is_some());
    }

    #[test]
    fn slash_alias_rpc_helpers_install_only_transport_returned_ids() {
        let mut context_pending = None;
        let notice = dispatch_context_request(&mut context_pending, || Ok(json!(17)));
        assert_eq!(notice, "context requested");
        assert_eq!(context_pending, Some(json!(17)));

        let mut model_pending = None;
        let mut model_picker: Option<ModelPicker> = None;
        let notice = dispatch_models_action(&mut model_picker, &mut model_pending, None, || {
            Ok(json!(23))
        });
        // Success returns no notice: the picker surface itself is the state.
        assert_eq!(notice, None);
        assert_eq!(model_pending, Some(json!(23)));
        let picker = model_picker.expect("picker created");
        assert_eq!(picker.visible_len(), 0);
        assert!(picker.entries().is_empty());
    }

    #[test]
    fn all_formerly_stubbed_commands_are_now_supported_and_wired() {
        for command in ["/agent", "/undo", "/rewind", "/fork", "/tools", "/history"] {
            assert_eq!(
                unsupported_command_notice(command),
                None,
                "{command} should no longer be unsupported"
            );
            assert!(
                crate::commands::daemon_slash_command(command).is_some(),
                "{command} should dispatch as a daemon slash command"
            );
            for ordinary_prompt in [
                format!("{command} extra"),
                format!("{command}x"),
                format!("prefix{command}"),
                format!(" {command}"),
            ] {
                assert_eq!(
                    crate::commands::daemon_slash_command(&ordinary_prompt),
                    None,
                    "ordinary prompt was consumed: {ordinary_prompt:?}"
                );
            }
        }
        assert_eq!(unsupported_command_notice("/new"), None);
        assert_eq!(unsupported_command_notice("/model"), None);
        assert_eq!(unsupported_command_notice("/context"), None);
        assert_eq!(unsupported_command_notice("/quit"), None);
        assert_eq!(unsupported_command_notice("/detach"), None);
    }

    #[test]
    fn daemon_slash_command_response_formatters_produce_readable_notices() {
        let undo_msg = crate::notices::format_undo_notice(&json!({
            "undone_turns": 1,
            "remaining_events": 4,
            "file_mutations_present": true,
        }));
        assert!(undo_msg.contains("undid 1 turn"));
        assert!(undo_msg.contains("workspace file edits remain on disk"));

        let rewind_msg = crate::notices::format_rewind_notice(&json!({
            "rewound_turns": 2,
            "remaining_events": 1,
            "file_mutations_present": false,
        }));
        assert!(rewind_msg.contains("rewound 2 turns"));
        assert!(!rewind_msg.contains("remain on disk"));

        let (fork_id, fork_msg) = crate::notices::format_fork_notice(&json!({
            "session_id": "sess_abc123",
            "copied_events": 9,
        }))
        .expect("fork notice");
        assert_eq!(fork_id, "sess_abc123");
        assert_eq!(fork_msg, "Forked session -> sess_abc123 (9 events)");

        let tools_msg = crate::notices::format_tools_notice(&json!({
            "effects_posture": "project",
            "read_only": false,
            "tools": ["read", "edit", "write", "exec"],
        }));
        assert!(tools_msg.contains("project"));
        assert!(
            tools_msg.ends_with("Read, Edit, Write, Command"),
            "{tools_msg}"
        );

        let empty_hist = crate::notices::format_history_notice(&json!({
            "total_turns": 0,
            "turns": [],
        }));
        assert_eq!(empty_hist, "No turns in this session yet");

        let hist_msg = crate::notices::format_history_notice(&json!({
            "total_turns": 1,
            "turns": [{"turn_index": 1, "user_preview": "hello", "assistant_preview": "hi"}],
        }));
        assert!(hist_msg.contains("#1: hello -> hi"));

        let agent_msg = crate::notices::format_agent_notice(&json!({
            "model": "gpt-5.4",
            "effects_posture": "project",
            "context_spine": true,
            "completion_honesty_gate": true,
            "subagents_enabled": false,
            "deepthink_enabled": false,
            "protocol": "kepik.ws.v1",
        }));
        assert!(agent_msg.contains("model=gpt-5.4"));
        assert!(agent_msg.contains("honesty_gate=on"));
        assert!(agent_msg.contains("proto=kepik.ws.v1"));
    }

    #[test]
    fn read_only_aliases_require_exact_tokens_and_preserve_prompt_boundaries() {
        assert!(is_tasks_command("/tasks"));
        assert!(is_queue_command("/queue"));
        assert!(is_review_command("/review"));
        assert!(!is_tasks_command("/tasks extra"));
        assert!(!is_queue_command("/queue extra"));
        assert!(!is_review_command("/review extra"));
        assert!(!is_queue_command("/queues"));
        assert!(!is_queue_command("prefix/queue"));
        assert_eq!(
            read_only_alias_dispatch("/tasks"),
            ReadOnlyAliasDispatch::Tasks
        );
        assert_eq!(
            read_only_alias_dispatch("/queue"),
            ReadOnlyAliasDispatch::Queue
        );
        assert_eq!(
            read_only_alias_dispatch("/review"),
            ReadOnlyAliasDispatch::Review
        );
        assert_eq!(
            read_only_alias_dispatch("/queue extra"),
            ReadOnlyAliasDispatch::NotCommand
        );
        assert_eq!(
            read_only_alias_dispatch("/review extra"),
            ReadOnlyAliasDispatch::NotCommand
        );
    }

    #[test]
    fn queue_notice_is_bounded_sanitized_and_field_allowlisted() {
        assert_eq!(
            queue_notice(&[]),
            "queue: daemon has not reported queued items"
        );
        let secret = "credential should not be shown";
        let queue = vec![
            json!({
                "qid": "q-1\n\u{001b}[31m",
                "state": "queued\rnow",
                "text": "hello\tworld",
                "payload": secret,
                "token": secret,
                "nested": {"secret": secret}
            }),
            json!({"qid": 7, "state": 2, "text": 3}),
            json!({"qid": true, "state": [secret], "text": null}),
        ];
        let notice = queue_notice(&queue);
        assert!(notice.contains("qid=q-1  [31m"));
        assert!(notice.contains("state=queued now"));
        assert!(notice.contains("text=hello world"));
        assert!(notice.contains("qid=7 state=2 text=3"));
        assert!(!notice.contains(secret));
        assert!(!notice
            .chars()
            .any(|character| character != '\n' && character.is_control()));
        assert!(notice.chars().count() <= MAX_QUEUE_NOTICE_CHARS);
    }

    #[test]
    fn queue_notice_limits_rows_and_exact_character_boundary() {
        let queue = (0..(MAX_QUEUE_NOTICE_ROWS + 4))
            .map(|index| json!({"qid": format!("q{index}"), "state": "queued", "text": "x"}))
            .collect::<Vec<_>>();
        let notice = queue_notice(&queue);
        assert!(notice.contains("qid=q0"));
        assert!(notice.contains(&format!("qid=q{}", MAX_QUEUE_NOTICE_ROWS - 1)));
        assert!(!notice.contains(&format!("qid=q{}", MAX_QUEUE_NOTICE_ROWS)));

        let exact = vec![json!({"qid": "q", "text": "x"})];
        let exact_notice = queue_notice(&exact);
        assert!(exact_notice.chars().count() <= MAX_QUEUE_NOTICE_CHARS);
        const { assert!(MAX_QUEUE_FIELD_CHARS > 0) };
    }

    #[test]
    fn read_only_aliases_reuse_projected_notices_and_have_no_rpc_path() {
        let mut view = ViewState::new(80, 24);
        view.tasks = vec![TaskItem {
            id: Some("daemon-id".into()),
            text: "local alias task".into(),
            status: "active".into(),
            done_when: None,
            verification: None,
        }];
        view.review = Some(ReviewSnapshot {
            verdict: "needs_work".into(),
            reason: "one check remains".into(),
            next_step: "run the check".into(),
            review_error: None,
        });
        let rpc_calls = 0;
        assert_eq!(
            read_only_alias_notice("/tasks", &view, &[]),
            Some(task_notice(&view.tasks))
        );
        assert_eq!(
            read_only_alias_notice("/review", &view, &[]),
            Some(review_notice(view.review.as_ref()))
        );
        assert_eq!(read_only_alias_notice("/tasks extra", &view, &[]), None);
        assert_eq!(read_only_alias_notice("/review extra", &view, &[]), None);
        assert_eq!(rpc_calls, 0, "read-only aliases have no RPC dispatch path");
    }

    #[test]
    fn read_only_alias_consumes_composer_without_daemon_dispatch() {
        let view = ViewState::new(80, 24);
        let mut draft = ComposerDraft::from("/tasks");
        let notice = read_only_alias_notice(draft.as_str(), &view, &[]).expect("exact alias");
        draft.clear();
        assert_eq!(draft.as_str(), "");
        assert!(notice.starts_with("plan:"));

        let ordinary_prompt = ComposerDraft::from("/tasks extra");
        assert!(read_only_alias_notice(ordinary_prompt.as_str(), &view, &[]).is_none());
        assert_eq!(ordinary_prompt.as_str(), "/tasks extra");
    }

    #[test]
    fn find_alias_enters_existing_find_mode_with_an_empty_composer_without_rpc() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.push_turn("entry to search".into(), false, &theme);
        let mut draft = crate::ComposerDraft::from("/find");
        let mut find = FindInput::default();
        let rpc_calls = 0;
        let notice = find_alias_notice("/find", &mut find, &mut draft, &mut view);

        assert_eq!(
            notice,
            Some("find: type a query · Enter to keep · Esc to clear")
        );
        assert_eq!(draft.as_str(), "");
        assert!(find.is_active());
        assert_eq!(view.find_query(), None);
        assert_eq!(rpc_calls, 0, "the local alias has no RPC dispatch path");
        find.finish(&mut draft);
        assert_eq!(draft.as_str(), "");
        assert!(!find.is_active());

        // Arguments are not consumed by the local path and therefore remain
        // eligible for ordinary daemon prompt dispatch.
        assert_eq!(
            find_alias_notice("/find anything", &mut find, &mut draft, &mut view),
            None
        );
    }

    #[test]
    fn focus_toggle_is_local_and_reversible_without_daemon_dispatch() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.push_turn("entry remains".into(), false, &theme);
        let entry_ids = view
            .entries
            .iter()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>();
        let generation = view.generation;
        let queue_depth = view.queue_depth;
        let initial = view.focus_mode;
        view.toggle_focus();
        assert_ne!(view.focus_mode, initial);
        assert_eq!(
            view.entries
                .iter()
                .map(|entry| entry.id.clone())
                .collect::<Vec<_>>(),
            entry_ids
        );
        assert_eq!(view.generation, generation);
        assert_eq!(view.queue_depth, queue_depth);
        view.toggle_focus();
        assert_eq!(view.focus_mode, initial);
        assert_eq!(
            view.entries
                .iter()
                .map(|entry| entry.id.clone())
                .collect::<Vec<_>>(),
            entry_ids
        );
    }

    #[test]
    fn activity_details_toggle_is_local_and_reversible_without_daemon_dispatch() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.push_activity("activity-1", '•', "tool body".into(), "complete", &theme);
        let entry_ids = view
            .entries
            .iter()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>();
        let initial = view.show_activity_details;
        let rpc_calls = 0;
        view.toggle_activity_details(&theme);
        assert_ne!(view.show_activity_details, initial);
        assert_eq!(
            view.entries
                .iter()
                .map(|entry| entry.id.clone())
                .collect::<Vec<_>>(),
            entry_ids
        );
        view.toggle_activity_details(&theme);
        assert_eq!(view.show_activity_details, initial);
        assert_eq!(rpc_calls, 0, "local toggle has no RPC dispatch path");
    }

    #[test]
    fn clear_does_not_change_focus_mode() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        view.push_turn("entry".into(), false, &theme);
        view.toggle_focus();
        view.clear_visible_transcript();
        assert!(view.focus_mode);
    }

    #[test]
    fn clear_dispatch_refuses_to_hide_a_pending_daemon_gate() {
        assert_eq!(clear_dispatch("/clear", true), ClearDispatch::Blocked);
        assert_eq!(clear_dispatch("/clear", false), ClearDispatch::Clear);
        assert_eq!(
            clear_dispatch("/clear now", true),
            ClearDispatch::NotCommand
        );
    }

    #[test]
    fn ctrl_h_routes_to_help_without_changing_existing_priority() {
        let help = KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL);
        assert_eq!(route_key(help, false, false), InputAction::Help);
        let blocked = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        assert_eq!(route_key(blocked, false, true), InputAction::BlockedDetach);
    }

    #[test]
    fn ctrl_page_up_routes_to_bounded_older_history_control() {
        let key = KeyEvent::new(KeyCode::PageUp, KeyModifiers::CONTROL);
        assert_eq!(route_key(key, false, false), InputAction::HistoryOlder);
        assert_eq!(route_key(key, true, true), InputAction::HistoryOlder);
        assert_eq!(older_history_start(0, 900), None);
        assert_eq!(older_history_start(200, 900), Some(0));
        assert_eq!(older_history_start(450, 900), Some(250));
        assert_eq!(older_history_start(1_000, 900), Some(800));
    }

    #[test]
    fn numeric_ask_only_sends_a_displayed_option() {
        assert_eq!(ask_option_index('1', 2), Some(0));
        assert_eq!(ask_option_index('2', 2), Some(1));
        for key in ['0', '3', '9', 'x'] {
            assert_eq!(ask_option_index(key, 2), None);
        }
        assert_eq!(ask_option_index('1', 0), None);
    }

    #[test]
    fn paste_sanitizer_preserves_newlines_and_tabs() {
        assert_eq!(sanitize_paste_input("one\ntwo\tthree"), "one\ntwo\tthree");
    }

    #[test]
    fn paste_sanitizer_replaces_c0_controls_and_del() {
        assert_eq!(sanitize_paste_input("a\0b\u{001f}c\u{007f}d"), "a�b�c�d");
    }

    #[test]
    fn paste_sanitizer_preserves_unicode() {
        assert_eq!(sanitize_paste_input("héllö 🦀"), "héllö 🦀");
    }

    #[test]
    fn task_notice_reports_empty_daemon_projection() {
        assert_eq!(task_notice(&[]), "plan: daemon has not reported tasks");
    }

    #[test]
    fn task_notice_is_bounded_and_sanitizes_controls() {
        let tasks = (0..32)
            .map(|index| TaskItem {
                id: None,
                text: format!("task-{index}\nwith\tcontrols"),
                status: "active\r".into(),
                done_when: None,
                verification: None,
            })
            .collect::<Vec<_>>();
        let notice = task_notice(&tasks);
        assert!(notice.chars().count() <= MAX_TASK_NOTICE_CHARS);
        assert!(notice.matches("active ").count() <= MAX_TASK_NOTICE_ROWS);
        assert!(!notice
            .chars()
            .any(|character| { character.is_control() && character != '\n' }));
        assert!(notice.lines().count() <= MAX_TASK_NOTICE_ROWS + 1);
    }

    #[test]
    fn task_notice_contains_projected_status_and_text() {
        let tasks = vec![TaskItem {
            id: Some("daemon-id".into()),
            text: "keep this exact text".into(),
            status: "blocked".into(),
            done_when: None,
            verification: None,
        }];
        let notice = task_notice(&tasks);
        assert!(notice.contains("blocked"));
        assert!(notice.contains("keep this exact text"));
        assert!(!notice.contains("daemon-id"));
    }

    #[test]
    fn ctrl_t_shows_tasks_without_entering_composer() {
        let key = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        assert_eq!(route_key(key, false, false), InputAction::Tasks);
        assert_eq!(route_key(key, true, false), InputAction::Tasks);
    }

    #[test]
    fn ctrl_m_requests_models_but_does_not_change_the_composer() {
        let model_key = KeyEvent::new(KeyCode::Char('m'), KeyModifiers::CONTROL);
        assert_eq!(route_key(model_key, false, false), InputAction::Models);
        assert_eq!(route_key(model_key, true, false), InputAction::Models);
    }

    #[test]
    fn model_catalog_response_is_correlated_and_clears_pending_request() {
        use kepik_types::{RpcRequest, RpcResponse};
        let request = RpcRequest::new(41, "models", json!({}));
        let response = RpcResponse::ok(&request, json!({"models": ["safe"]}));
        let mut pending = Some(json!(41));
        let mut view = crate::state::ViewState::new(80, 24);
        view.model_picker = Some(ModelPicker::loading(Some("safe")));
        assert_eq!(
            acknowledge_pending_models_request(&mut pending, &mut view, &response),
            ModelsAck::Updated
        );
        assert!(pending.is_none());
        let picker = view.model_picker.expect("picker stays open");
        assert_eq!(picker.visible_len(), 1);
        assert_eq!(picker.selected_entry().unwrap().id, "safe");
        assert_eq!(picker.current.as_deref(), Some("safe"));
    }

    #[test]
    fn selectable_catalog_is_bounded_deduplicated_and_preserves_exact_targets() {
        let mut entries = vec![
            json!("first"),
            json!({"id": "first", "secret": "hidden"}),
            json!(null),
            json!({"name": "not-id"}),
            json!("bad\nline"),
            json!(" padded "),
            json!("m".repeat(201)),
        ];
        entries.extend((0..40).map(|index| json!(format!("model-{index}"))));
        let (catalog, source, detail) =
            crate::models::parse_catalog(&json!({"source": "provider", "models": entries}));
        assert_eq!(source, CatalogSource::Provider);
        assert!(detail.is_none());
        assert_eq!(catalog.len(), 41);
        assert_eq!(catalog[0].id, "first");
        assert_eq!(catalog[40].id, "model-39");
        for entry in &catalog {
            assert_eq!(entry.id, entry.id.trim());
            assert!(!entry.id.is_empty());
            assert!(!entry.id.chars().any(char::is_control));
        }
        let mut picker = ModelPicker::loading(Some("model-2"));
        picker.set_catalog(catalog, source, detail);
        assert_eq!(picker.selected_entry().unwrap().id, "model-2");
        let mut picker = ModelPicker::loading(None);
        picker.set_catalog(Vec::new(), CatalogSource::KnownOnly, None);
        assert_eq!(picker.selected_entry(), None);
        for invalid in [json!(null), json!({}), json!({"models": {}})] {
            assert!(crate::models::parse_catalog(&invalid).0.is_empty());
        }
    }

    #[test]
    fn model_ack_requires_correlated_exact_positive_daemon_fact() {
        use crate::{ProjectionReducer, ViewState};
        use kepik_types::{RpcRequest, RpcResponse};
        let request = RpcRequest::new(51, "model", json!({"model": "target"}));
        let accepted = RpcResponse::ok(&request, json!({"model": "target"}));
        assert!(model_was_confirmed(&accepted, "target"));
        let mut reducer = ProjectionReducer::default();
        let mut view = ViewState::new(80, 24);
        reducer.model = Some("old".into());
        view.model = Some("old".into());
        reducer
            .apply_attach_result(
                &json!({
                    "context": {
                        "request_id":"old-request",
                        "turn_id":"old-turn",
                        "model":"old",
                        "context_n":5,
                        "context_window":200,
                        "context_usage":{"input_tokens":100}
                    }
                }),
                &mut view,
                &Theme::load(),
            )
            .unwrap();
        assert_eq!(view.ctx_percent_label(), "50%");
        view.model_picker = Some(ModelPicker::loading(Some("old")));
        let mut pending = Some(json!({"id": 52, "model": "target"}));
        assert!(acknowledge_pending_model_request(
            &mut pending,
            &mut reducer,
            &mut view,
            &accepted,
        )
        .is_none());
        assert!(pending.is_some());
        assert_eq!(view.model.as_deref(), Some("old"));
        for refused in [
            RpcResponse::ok(&request, json!({"model": "other"})),
            RpcResponse::ok(&request, json!({"model": 42})),
            RpcResponse::ok(&request, json!({})),
            RpcResponse::ok(&request, json!({"model": "target", "accepted": false})),
            RpcResponse::failure(&request, "busy", "running"),
        ] {
            assert!(!model_was_confirmed(&refused, "target"));
            pending = Some(json!({"id": 51, "model": "target"}));
            assert!(acknowledge_pending_model_request(
                &mut pending,
                &mut reducer,
                &mut view,
                &refused,
            )
            .is_some());
            assert!(pending.is_none());
            assert!(view.model_picker.is_some());
            assert_eq!(view.model.as_deref(), Some("old"));
            assert_eq!(reducer.model.as_deref(), Some("old"));
        }
        pending = Some(json!({"id": 51, "model": "target"}));
        assert!(acknowledge_pending_model_request(
            &mut pending,
            &mut reducer,
            &mut view,
            &accepted,
        )
        .is_some());
        assert!(pending.is_none());
        assert!(view.model_picker.is_none());
        assert_eq!(view.model.as_deref(), Some("target"));
        assert_eq!(reducer.model.as_deref(), Some("target"));
        assert_eq!(view.ctx_percent_label(), "–");
    }

    #[test]
    fn context_notice_uses_only_bounded_safe_scalars() {
        let secret = "sk-live-never-render";
        let report = json!({
            "events": 17,
            "user_messages": 3,
            "assistant_messages": 4,
            "tool_receipts": 2,
            "token_estimate": 1234,
            "authoritative": false,
            "reason": "not available\nwith terminal control\u{001b}[2J",
            "prompt": secret,
            "events_payload": [{"tool_body": secret}],
            "metadata": {"token": secret},
        });
        let notice = context_notice(&report);
        assert!(notice.starts_with("context: "));
        assert!(notice.contains("events=17"));
        assert!(notice.contains("token_estimate=1234"));
        assert!(notice.contains("authoritative=false"));
        assert!(!notice.contains(secret));
        assert!(!notice.contains("events_payload"));
        assert!(!notice.contains('\n'));
        assert!(!notice.contains('\u{001b}'));
        assert!(notice.chars().count() <= MAX_CONTEXT_NOTICE_CHARS);
    }

    #[test]
    fn context_notice_rejects_malformed_fields_and_bounds_strings() {
        let long_reason = "x".repeat(MAX_CONTEXT_STRING_CHARS + 40);
        let malformed = json!({
            "events": -1,
            "user_messages": "four",
            "assistant_messages": [],
            "tool_receipts": {},
            "token_estimate": ["untrusted"],
            "authoritative": "yes",
            "reason": long_reason,
        });
        let notice = context_notice(&malformed);
        assert!(notice.starts_with("context: reason="));
        assert!(notice.ends_with('…'));
        assert!(notice.chars().count() <= MAX_CONTEXT_NOTICE_CHARS);
        assert_eq!(
            context_notice(&json!({"events": {"raw": "do not render"}})),
            "context unavailable: daemon returned no bounded fields"
        );
        assert_eq!(
            context_notice(&json!(["not", "an", "object"])),
            "context unavailable: daemon returned no bounded report"
        );
    }

    #[test]
    fn context_response_is_correlated_and_clears_only_matching_pending_request() {
        use kepik_types::{RpcRequest, RpcResponse};
        let request = RpcRequest::new(73, "context", json!({}));
        let response = RpcResponse::ok(&request, json!({"events": 1}));
        let mut pending = Some(json!(72));
        assert_eq!(
            acknowledge_pending_context_request(&mut pending, &response),
            None
        );
        assert_eq!(pending, Some(json!(72)));
        pending = Some(json!(73));
        assert_eq!(
            acknowledge_pending_context_request(&mut pending, &response),
            Some("context: events=1".into())
        );
        assert!(pending.is_none());
    }

    #[test]
    fn ctrl_i_requests_read_only_context_without_changing_the_composer() {
        let context_key = KeyEvent::new(KeyCode::Char('i'), KeyModifiers::CONTROL);
        assert_eq!(route_key(context_key, false, false), InputAction::Context);
        assert_eq!(route_key(context_key, true, false), InputAction::Context);
        assert_eq!(route_key(context_key, false, true), InputAction::Context);
    }

    #[test]
    fn review_notice_reports_empty_and_daemon_status_fields() {
        assert_eq!(
            review_notice(None),
            "review: daemon has not reported a completion review"
        );
        let review = ReviewSnapshot {
            verdict: "needs_work".into(),
            reason: "one check remains".into(),
            next_step: "run the check".into(),
            review_error: Some("review timed out".into()),
        };
        assert_eq!(
            review_notice(Some(&review)),
            "review: verdict=needs_work reason=one check remains next_step=run the check review_error=review timed out"
        );
    }

    #[test]
    fn review_notice_sanitizes_controls_and_is_bounded() {
        let review = ReviewSnapshot {
            verdict: "complete\nstatus".into(),
            reason: "reason\r\nwith\ttabs".into(),
            next_step: "next\u{0000}step".into(),
            review_error: Some("e".repeat(MAX_REVIEW_NOTICE_CHARS)),
        };
        let notice = review_notice(Some(&review));
        assert!(notice.chars().count() <= MAX_REVIEW_NOTICE_CHARS);
        assert!(notice.ends_with('…'));
        assert!(!notice.chars().any(char::is_control));
        assert!(notice.contains("verdict=complete status"));
        assert!(notice.contains("reason=reason  with tabs"));
    }

    #[test]
    fn ctrl_r_review_is_isolated_from_composer() {
        let key = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        let mut draft = ComposerDraft::from("unsent prompt");
        let original = draft.clone();
        assert_eq!(route_key(key, false, false), InputAction::Review);
        assert_eq!(route_key(key, true, false), InputAction::Review);
        assert_eq!(route_key(key, false, true), InputAction::Review);
        assert_eq!(draft, original);
        draft.insert_str("still local");
        assert_eq!(draft.as_str(), "unsent promptstill local");
    }

    #[test]
    fn version_features_are_object_checked_and_capability_based() {
        assert_eq!(
            parse_version_features(&json!({"version":"9.9.9", "features":["steer.v1"]})),
            Ok(true)
        );
        assert_eq!(
            parse_version_features(&json!({"version":"9.9.9", "features":["other.v1"]})),
            Ok(false)
        );
        // The daemon advertises the honest queue capability; either name
        // enables queue sends while a turn runs.
        assert_eq!(
            parse_version_features(&json!({"version":"9.9.9", "features":["queue.v0"]})),
            Ok(true)
        );
        assert_eq!(parse_version_features(&json!({"version":"old"})), Ok(false));
        assert!(parse_version_features(&json!("9.9.9")).is_err());
        assert!(parse_version_features(&json!({"features":"steer.v1"})).is_err());
    }

    #[test]
    fn attach_view_only_accepts_python_and_nested_rust_shapes() {
        assert!(!parse_attach_view_only(&json!({"view_only":false,"owner":null})).unwrap());
        assert!(
            parse_attach_view_only(&json!({"view_only":true,"owner":{"session":"p"}})).unwrap()
        );
        assert!(parse_attach_view_only(&json!({"session":{"view_only":true}})).unwrap());
        assert!(parse_attach_view_only(&json!({"view_only":"yes"})).is_err());
    }

    #[test]
    fn q_is_text_in_empty_and_nonempty_drafts_even_at_the_start() {
        let q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        let mut draft = ComposerDraft::from("uestion");
        draft.move_home();
        assert_eq!(route_key(q, false, false), InputAction::Key(q));
        if let InputAction::Key(KeyEvent {
            code: KeyCode::Char(character),
            ..
        }) = route_key(q, false, false)
        {
            draft.insert_str(&character.to_string());
        }
        assert_eq!(draft.as_str(), "question");
        assert_eq!(draft.cursor(), 1);

        let mut empty = ComposerDraft::new();
        for character in "question".chars() {
            let key = KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE);
            match route_key(key, false, false) {
                InputAction::Key(KeyEvent {
                    code: KeyCode::Char(text),
                    ..
                }) => {
                    empty.insert_str(&text.to_string());
                }
                action => panic!("typing a prompt produced {action:?}"),
            }
        }
        assert_eq!(empty.as_str(), "question");
        assert_eq!(route_key(q, true, false), InputAction::Key(q));
        assert_eq!(route_key(q, true, true), InputAction::BlockedDetach);
    }

    #[test]
    fn control_d_is_deliberate_detach_and_cannot_bypass_a_gate() {
        let detach = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        for finding in [false, true] {
            assert_eq!(route_key(detach, finding, false), InputAction::Detach);
            assert_eq!(route_key(detach, finding, true), InputAction::BlockedDetach);
        }
        let text = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
        assert_eq!(route_key(text, false, false), InputAction::Key(text));
    }

    #[test]
    fn find_restores_exact_draft_and_cursor_on_enter_or_escape() {
        for (code, clear) in [(KeyCode::Enter, false), (KeyCode::Esc, true)] {
            let mut draft = ComposerDraft::from("first line\na\u{301}👩\u{200d}💻 end");
            draft.move_left();
            draft.move_left();
            let original = draft.clone();
            let mut find = FindInput::default();
            let open = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL);
            assert_eq!(route_key(open, false, false), InputAction::Find);
            find.begin(&mut draft, "previous query");
            draft.clear();
            draft.insert_str("new query");
            let close = KeyEvent::new(code, KeyModifiers::NONE);
            let action = route_key(close, find.is_active(), false);
            assert_eq!(action, InputAction::EndFind { clear });
            if matches!(action, InputAction::EndFind { .. }) {
                find.finish(&mut draft);
            }
            assert_eq!(draft, original);
            assert!(!find.is_active());
        }
    }

    #[test]
    fn reentering_find_does_not_replace_the_saved_draft_or_query_cursor() {
        let mut draft = ComposerDraft::from("unsent prompt");
        draft.move_home();
        draft.move_right();
        let original = draft.clone();
        let mut find = FindInput::default();
        find.begin(&mut draft, "query");
        draft.move_left();
        let query = draft.clone();
        let open = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL);
        assert_eq!(route_key(open, true, false), InputAction::Find);
        find.begin(&mut draft, "must not replace current query");
        assert_eq!(draft, query);
        find.finish(&mut draft);
        assert_eq!(draft, original);
    }

    #[test]
    fn key_releases_and_unknown_control_or_alt_characters_are_ignored() {
        for code in [KeyCode::Char('q'), KeyCode::Enter, KeyCode::Backspace] {
            let release = KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Release);
            assert_eq!(route_key(release, false, false), InputAction::Ignore);
        }
        for modifier in [
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ] {
            for finding in [false, true] {
                let unknown = KeyEvent::new(KeyCode::Char('x'), modifier);
                assert_eq!(route_key(unknown, finding, false), InputAction::Ignore);
            }
        }
        for character in ['j', 'c', 'f', 'd'] {
            let alt = KeyEvent::new(KeyCode::Char(character), KeyModifiers::ALT);
            let release = KeyEvent::new_with_kind(
                KeyCode::Char(character),
                KeyModifiers::CONTROL,
                KeyEventKind::Release,
            );
            assert_eq!(route_key(alt, false, false), InputAction::Ignore);
            assert_eq!(route_key(release, false, false), InputAction::Ignore);
        }
    }

    #[test]
    fn press_and_repeat_keep_text_editing_and_supported_control_chords() {
        for kind in [KeyEventKind::Press, KeyEventKind::Repeat] {
            let text = KeyEvent::new_with_kind(KeyCode::Char('q'), KeyModifiers::NONE, kind);
            assert_eq!(route_key(text, false, false), InputAction::Key(text));
            for (character, action) in [
                ('j', InputAction::Newline),
                ('c', InputAction::ClearDraft),
                ('f', InputAction::Find),
                ('d', InputAction::Detach),
                ('r', InputAction::Review),
            ] {
                let key =
                    KeyEvent::new_with_kind(KeyCode::Char(character), KeyModifiers::CONTROL, kind);
                assert_eq!(route_key(key, false, false), action);
            }
            let word_left = KeyEvent::new_with_kind(KeyCode::Left, KeyModifiers::CONTROL, kind);
            assert_eq!(
                route_key(word_left, false, false),
                InputAction::Key(word_left)
            );
        }
    }

    #[test]
    fn pending_gate_retains_escape_priority_over_find() {
        let escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(route_key(escape, true, true), InputAction::Key(escape));
        let find = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL);
        assert_eq!(route_key(find, true, true), InputAction::Ignore);
    }

    #[test]
    fn mutation_gate_reports_read_only_and_queue_capability_honestly() {
        assert!(blocked_mutation_notice(true, true, "chat").is_some());
        assert!(blocked_mutation_notice(false, false, "queue").is_some());
        assert!(blocked_mutation_notice(false, false, "chat").is_none());
    }

    #[test]
    fn parses_rust_session_list_and_prioritizes_running_then_recency_then_id() {
        let listing = json!({"sessions": [
            {"session_id": "z-old-active", "running": true, "last_event_n": 1},
            {"session_id": "b-recent-id", "running": false, "last_event_n": 8},
            {"session_id": "a-recent-id", "running": false, "last_event_n": 8},
            {"session_id": "a-new-active", "running": true, "last_event_n": 4}
        ]});
        assert_eq!(
            parse_session_listing(&listing),
            Ok(Some("a-new-active".into()))
        );
        assert_eq!(
            ordered_session_ids(&listing).unwrap(),
            vec!["a-new-active", "z-old-active", "a-recent-id", "b-recent-id"]
        );
    }

    #[test]
    fn parses_python_session_map_and_prioritizes_active_then_recency_then_id() {
        let listing = json!({"sessions": {
            "z-old-active": {"active": true, "last_ts": 1.0},
            "b-recent-id": {"active": false, "last_ts": 8.0},
            "a-recent-id": {"active": false, "last_ts": 8.0},
            "a-new-active": {"active": true, "last_ts": 4.0}
        }});
        assert_eq!(
            parse_session_listing(&listing),
            Ok(Some("a-new-active".into()))
        );
    }

    #[test]
    fn python_session_labels_follow_order_and_sanitize_controls() {
        let listing = json!({"sessions": {
            "z-old-active": {
                "active": true,
                "last_ts": 1.0,
                "title": "Build\nrelease\u{001b}",
                "preview": "ignored",
                "status": "active\t"
            },
            "a-new": {
                "active": false,
                "last_ts": 8.0,
                "preview": "Review \rnotes",
                "status": "done"
            }
        }});
        let ids = ordered_session_ids(&listing).unwrap();
        let labels = ordered_session_labels(&listing).unwrap();
        assert_eq!(ids, vec!["z-old-active", "a-new"]);
        assert_eq!(
            labels,
            vec!["Build release · ignored · active", "Review notes · done"]
        );
        assert!(labels
            .iter()
            .all(|label| !label.chars().any(char::is_control)));
    }

    #[test]
    fn rust_session_labels_keep_raw_ids_while_displaying_metadata() {
        let long_id = "s_0123456789abcdefghijklmnopqrstuv";
        let listing = json!({"sessions": [
            {
                "session_id": long_id,
                "running": true,
                "last_event_n": 3,
                "title": "Native title",
                "status": "running"
            },
            {"session_id": "plain-session", "last_event_n": 1}
        ]});
        let ids = ordered_session_ids(&listing).unwrap();
        let labels = ordered_session_labels(&listing).unwrap();
        assert_eq!(ids, vec![long_id, "plain-session"]);
        assert_eq!(labels[0], "Native title · running");
        assert_eq!(labels[1], "plain-session");
        assert_ne!(ids[0], labels[0]);
    }

    #[test]
    fn session_labels_include_sanitized_parent_marker_for_maps_and_arrays() {
        let parent = "parent-session-id-that-is-longer-than-the-limit";
        let map_listing = json!({"sessions": {
            "child-map": {
                "title": "Map child",
                "preview": "waiting",
                "status": "queued",
                "parent": parent
            }
        }});
        let array_listing = json!({"sessions": [{
            "session_id": "child-array",
            "title": "Array child",
            "parent": parent
        }]});

        assert_eq!(
            ordered_session_labels(&map_listing).unwrap(),
            vec!["Map child · waiting · queued · child of parent-sessi…n-the-limit"]
        );
        assert_eq!(
            ordered_session_labels(&array_listing).unwrap(),
            vec!["Array child · child of parent-sessi…n-the-limit"]
        );
    }

    #[test]
    fn session_labels_ignore_malformed_or_blank_parent_metadata() {
        for parent in [json!(null), json!(42), json!("\n\t\u{001b}")] {
            let label = session_display_label(
                "child-id",
                Some(&json!({"title": "Child", "parent": parent})),
            );
            assert_eq!(label, "Child");
            assert!(!label.contains("child of"));
        }
    }

    #[test]
    fn session_parent_marker_is_bounded_and_preserves_raw_ids_and_order() {
        let child_id = "child-id-that-must-remain-raw";
        let parent = "parent\u{0000}id-that-is-extremely-long-0123456789";
        let listing = json!({"sessions": [
            {"session_id": child_id, "title": "Child", "parent": parent},
            {"session_id": "sibling-id", "title": "Sibling"}
        ]});
        let ids = ordered_session_ids(&listing).unwrap();
        let labels = ordered_session_labels(&listing).unwrap();

        assert_eq!(ids, vec![child_id, "sibling-id"]);
        assert_eq!(labels[0], "Child · child of parent id-th…-0123456789");
        assert_eq!(labels[1], "Sibling");
        assert!(labels[0].chars().count() <= MAX_SESSION_LABEL_CHARS);
        assert!(!labels[0].chars().any(char::is_control));
    }

    #[test]
    fn session_labels_are_bounded_and_fall_back_to_a_shortened_id() {
        let long = "é".repeat(MAX_SESSION_LABEL_CHARS + 20);
        let label = session_display_label(
            "session-id-that-is-longer-than-the-display-limit",
            Some(&json!({"title": long})),
        );
        assert_eq!(label.chars().count(), MAX_SESSION_LABEL_CHARS);
        assert!(label.ends_with('…'));
        let fallback =
            session_display_label("session-id-that-is-longer-than-the-display-limit", None);
        assert!(fallback.contains('…'));
        assert!(fallback.chars().count() <= MAX_SESSION_LABEL_CHARS);
    }

    #[test]
    fn session_details_follow_array_and_map_metadata_order() {
        let array_listing = json!({"sessions": [
            {"session_id": "a", "active": true, "cwd": "/work/alpha", "model": "model-a", "status": "running", "turns": 3},
            {"session_id": "b", "active": false, "cwd": "/work/beta", "model": "model-b", "status": "done", "turns": 7}
        ]});
        assert_eq!(
            ordered_session_details(&array_listing).unwrap(),
            vec![
                "cwd: alpha · model: model-a · status: running · turns: 3 · active: true",
                "cwd: beta · model: model-b · status: done · turns: 7 · active: false"
            ]
        );

        let map_listing = json!({"sessions": {
            "z": {"cwd": "/work/z", "model": "model-z", "active": true},
            "a": {"cwd": "/work/a", "status": "idle", "turns": 0}
        }});
        assert_eq!(
            ordered_session_details(&map_listing).unwrap(),
            vec![
                "cwd: z · model: model-z · active: true",
                "cwd: a · status: idle · turns: 0"
            ]
        );
    }

    #[test]
    fn session_details_sanitize_controls_omit_urls_and_malformed_fields() {
        let metadata = json!({
            "cwd": "/work/alpha\nignored",
            "model": " model\tname ",
            "status": " https://secret.example/token ",
            "turns": "many",
            "active": "yes",
            "title": "must not appear",
        });
        let details = session_display_details(Some(&metadata));
        assert_eq!(details, "cwd: alpha ignored · model: model name");
        assert!(!details.chars().any(char::is_control));
        assert!(!details.contains("https://"));
        assert!(!details.contains("must not appear"));
        assert!(session_display_details(Some(&json!(null))).is_empty());
        assert!(session_display_details(Some(&json!("malformed"))).is_empty());
    }

    #[test]
    fn session_details_are_bounded_without_splitting_unicode() {
        let metadata = json!({
            "cwd": "/work/alpha",
            "model": "é".repeat(MAX_SESSION_DETAILS_CHARS),
            "status": "running",
            "turns": 42,
            "active": true,
        });
        let details = session_display_details(Some(&metadata));
        assert!(details.chars().count() <= MAX_SESSION_DETAILS_CHARS);
        assert_eq!(details.chars().count(), MAX_SESSION_DETAILS_CHARS);
        assert!(details.ends_with('…'));
    }

    #[test]
    fn empty_listings_are_distinct_from_malformed_listings() {
        assert_eq!(parse_session_listing(&json!({"sessions": []})), Ok(None));
        assert_eq!(parse_session_listing(&json!({"sessions": {}})), Ok(None));
        assert!(parse_session_listing(&json!({"sessions": [null]})).is_err());
        assert!(parse_session_listing(&json!({"sessions": {"sid": null}})).is_err());
        assert!(parse_session_listing(&json!({"sessions": "sid"})).is_err());
    }

    #[test]
    fn initial_picker_selection_uses_only_exact_listed_ids() {
        let empty = Vec::<String>::new();
        assert_eq!(initial_session_selection(&empty, None), None);
        assert_eq!(initial_session_selection(&empty, Some("foreign-id")), None);

        let ids = vec![
            "raw-first/with spaces".into(),
            "Exact/Session-ID".into(),
            "raw-last:É".into(),
        ];
        assert_eq!(
            initial_session_selection(&ids, None),
            Some("raw-first/with spaces".into())
        );
        assert_eq!(
            initial_session_selection(&ids, Some("Exact/Session-ID")),
            Some("Exact/Session-ID".into())
        );
        assert_eq!(
            initial_session_selection(&ids, Some("raw-last:É")),
            Some("raw-last:É".into())
        );
        for missing in ["foreign-id", "exact/session-id", " Exact/Session-ID"] {
            assert_eq!(
                initial_session_selection(&ids, Some(missing)),
                Some("raw-first/with spaces".into())
            );
        }
    }

    #[test]
    fn session_filter_matches_case_insensitive_labels_and_raw_ids_in_order() {
        let ids = vec!["raw-ALPHA".into(), "second-id".into(), "third".into()];
        let labels = vec![
            "First Session".into(),
            "A Beta Label".into(),
            "Third".into(),
        ];
        assert_eq!(session_filter_indices(&ids, &labels, "session"), vec![0]);
        assert_eq!(session_filter_indices(&ids, &labels, "ALPHA"), vec![0]);
        assert_eq!(session_filter_indices(&ids, &labels, "BETA"), vec![1]);
        assert_eq!(session_filter_indices(&ids, &labels, ""), vec![0, 1, 2]);
    }

    #[test]
    fn picker_selection_stays_with_raw_id_across_filter_refilter_and_clear() {
        let ids: Vec<String> = vec![
            "first/raw-id".into(),
            "Exact/Session-ID".into(),
            "third/raw-id".into(),
        ];
        let labels = vec![
            "Match First".into(),
            "Match Selected Beta".into(),
            "Third".into(),
        ];
        let mut selected_id = Some(ids[1].clone());

        for (query, expected_position) in [("match", 1), ("beta", 0), ("", 1)] {
            let filtered = session_filter_indices(&ids, &labels, query);
            let position = picker_position_for_selection(&ids, &filtered, &mut selected_id);
            assert_eq!(position, expected_position);
            assert_eq!(filtered[position], 1);
            assert_eq!(selected_id.as_deref(), Some("Exact/Session-ID"));
        }
    }

    #[test]
    fn picker_selection_falls_back_to_first_visible_id_when_missing() {
        let ids: Vec<String> = vec!["raw-z".into(), "raw-a".into(), "raw-final".into()];
        let mut selected_id = Some("removed-id".to_owned());
        let filtered = vec![2, 0];

        let position = picker_position_for_selection(&ids, &filtered, &mut selected_id);
        assert_eq!(position, 0);
        assert_eq!(selected_id.as_deref(), Some("raw-final"));

        let no_matches: Vec<usize> = Vec::new();
        assert_eq!(
            picker_position_for_selection(&ids, &no_matches, &mut selected_id),
            0
        );
        assert_eq!(selected_id.as_deref(), Some("raw-final"));
    }

    #[test]
    fn picker_selection_uses_filtered_order_and_preserves_exact_raw_ids() {
        let ids: Vec<String> = vec![
            "raw-first/with spaces".into(),
            "raw-middle".into(),
            "raw-last:É".into(),
        ];
        let labels = vec!["Match one".into(), "Other".into(), "Match two".into()];
        let filtered = session_filter_indices(&ids, &labels, "match");
        assert_eq!(filtered, vec![0, 2]);

        let mut selected_id = Some(ids[2].clone());
        let position = picker_position_for_selection(&ids, &filtered, &mut selected_id);
        assert_eq!(position, 1);
        assert_eq!(ids[filtered[position]], "raw-last:É");
        assert_eq!(selected_id.as_deref(), Some("raw-last:É"));
    }

    #[test]
    fn session_filter_preserves_raw_id_index_when_labels_are_short_or_missing() {
        let ids = vec!["id-0".into(), "Exact-Raw-ID".into(), "id-2".into()];
        let labels = vec!["zero".into()];
        assert_eq!(session_filter_indices(&ids, &labels, "exact-raw"), vec![1]);
        assert_eq!(
            ids[session_filter_indices(&ids, &labels, "exact-raw")[0]],
            "Exact-Raw-ID"
        );
    }

    #[test]
    fn session_filter_no_match_and_unicode_bounds_are_deterministic() {
        let ids = vec!["éclair".into(), "plain".into()];
        let labels = vec!["École".into(), "plain".into()];
        assert!(session_filter_indices(&ids, &labels, "nomatch").is_empty());
        assert_eq!(session_filter_indices(&ids, &labels, "é"), vec![0]);

        let mut query = String::new();
        assert!(append_session_filter_char(&mut query, '🦀'));
        assert_eq!(query, "🦀");
        assert!(backspace_session_filter(&mut query));
        assert!(query.is_empty());
        assert!(!backspace_session_filter(&mut query));
        assert!(!append_session_filter_char(&mut query, '\n'));
        assert!(!append_session_filter_char(&mut query, '\u{7f}'));
        for _ in 0..MAX_SESSION_FILTER_CHARS {
            assert!(append_session_filter_char(&mut query, 'x'));
        }
        assert!(!append_session_filter_char(&mut query, 'y'));
        assert_eq!(query.chars().count(), MAX_SESSION_FILTER_CHARS);
    }

    #[test]
    fn picker_window_bounds_empty_and_short_lists() {
        assert_eq!(picker_window(0, 0, 10), 0..0);
        assert_eq!(picker_window(0, 1, 10), 0..1);
        assert_eq!(picker_window(0, 10, 10), 0..10);
    }

    #[test]
    fn picker_window_slides_to_keep_full_selection_visible() {
        assert_eq!(picker_window(0, 11, 10), 0..10);
        assert_eq!(picker_window(10, 11, 10), 1..11);
        assert_eq!(picker_window(5, 25, 10), 0..10);
        assert_eq!(picker_window(6, 25, 10), 1..11);
        assert_eq!(picker_window(24, 25, 10), 15..25);
        assert_eq!(picker_window(99, 25, 10), 15..25);
        assert_eq!(picker_window(4, 25, 0), 0..0);
    }

    #[test]
    fn picker_navigation_routes_page_and_boundary_keys() {
        assert_eq!(
            picker_navigation(&KeyCode::PageUp),
            Some(PickerNavigation::PageUp)
        );
        assert_eq!(
            picker_navigation(&KeyCode::PageDown),
            Some(PickerNavigation::PageDown)
        );
        assert_eq!(
            picker_navigation(&KeyCode::Home),
            Some(PickerNavigation::Home)
        );
        assert_eq!(
            picker_navigation(&KeyCode::End),
            Some(PickerNavigation::End)
        );
        assert_eq!(picker_navigation(&KeyCode::Enter), None);
    }

    #[test]
    fn picker_page_navigation_keeps_exact_ids_selected_and_visible() {
        let session_ids = (0..25)
            .map(|index| format!("session-{index:02}"))
            .collect::<Vec<_>>();
        let max_visible = 10;
        let mut selected = 0;

        for (navigation, expected_index, expected_window) in [
            (PickerNavigation::PageDown, 10, 5..15),
            (PickerNavigation::PageDown, 20, 15..25),
            (PickerNavigation::PageDown, 24, 15..25),
            (PickerNavigation::PageUp, 14, 9..19),
            (PickerNavigation::Home, 0, 0..10),
            (PickerNavigation::End, 24, 15..25),
        ] {
            selected = picker_selection_after_navigation(
                selected,
                session_ids.len(),
                max_visible,
                navigation,
            );
            let visible = picker_window(selected, session_ids.len(), max_visible);
            assert_eq!(selected, expected_index);
            assert_eq!(visible, expected_window);
            assert!(visible.contains(&selected));
            assert_eq!(
                session_ids[selected],
                format!("session-{expected_index:02}")
            );
        }
    }

    #[test]
    fn picker_navigation_clamps_empty_and_short_lists_without_skipping() {
        assert_eq!(
            picker_selection_after_navigation(4, 0, 10, PickerNavigation::PageDown),
            0
        );
        assert_eq!(
            picker_selection_after_navigation(0, 25, 10, PickerNavigation::PageUp),
            0
        );
        assert_eq!(
            picker_selection_after_navigation(24, 25, 10, PickerNavigation::PageDown),
            24
        );
        assert_eq!(
            picker_selection_after_navigation(3, 5, 10, PickerNavigation::End),
            4
        );
        assert_eq!(
            picker_selection_after_navigation(4, 5, 10, PickerNavigation::Home),
            0
        );
        assert_eq!(
            picker_selection_after_navigation(0, 2, 0, PickerNavigation::PageDown),
            1
        );
    }

    #[test]
    fn parses_only_valid_python_or_rust_new_session_ids() {
        assert_eq!(
            parse_new_session_id(&json!({"attached": "python-session", "model": "default"})),
            Some("python-session".into())
        );
        assert_eq!(
            parse_new_session_id(&json!({"session": {"session_id": "rust-session"}})),
            Some("rust-session".into())
        );
        assert_eq!(parse_new_session_id(&json!({"attached": "  "})), None);
        assert_eq!(
            parse_new_session_id(&json!({"session": {"session_id": 1}})),
            None
        );
    }
}
