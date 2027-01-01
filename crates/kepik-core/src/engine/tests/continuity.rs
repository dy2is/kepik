//! Loopback providers, temporary workspaces and no user credentials.
use super::*;

/// The parent path — no `with_step_cap(0)`, no spine assumption — must stop a
/// turn that keeps reading the SAME bytes. This is the production path the
/// 13-hour session used: 95 turns, 50.6M input tokens, and nothing noticed the
/// work had stopped producing new evidence.
#[tokio::test]
async fn a_parent_turn_stops_when_it_stops_learning() {
    let count = 200;
    // Every request re-reads the same file with a different call id: the bytes
    // never change, so no observation is new.
    let replies: Vec<_> = (0..count).map(|i| read_file(i, 0)).collect();
    let provider = ScriptedProvider::start(replies).await;
    let mut h = Harness::new(&provider);
    std::fs::write(h.workspace.path().join("item-0.txt"), "Constant").unwrap();
    h.run().await.0.unwrap();

    let rows = h.events();
    let stop = rows.last().unwrap();
    assert_eq!(stop.get("reason"), Some(&json!("budget")));
    assert_eq!(
        stop.get("axis"),
        Some(&json!("progress")),
        "the parent turn must stop on the idle-stall axis, got {stop:?}"
    );
    let served = provider.finish().await.len();
    assert!(
        served < count,
        "the turn must stop before exhausting the script, served {served} of {count}"
    );
    // The journal must name the window that actually fired. It used to write
    // `DEFAULT_TURN_STEPS` (120) here while the gate stops at
    // `IDLE_STALL_STEPS` (32), so a later reader could not tell a real cap
    // from the model's own narration of one.
    let budget = rows
        .iter()
        .find(|row| row.kind() == Some("budget"))
        .expect("the stop journals a budget row");
    assert_eq!(
        budget.get("steps_without_progress"),
        Some(&json!(crate::engine::IDLE_STALL_STEPS)),
        "the budget row must report the real idle window, got {budget:?}"
    );
}

pub(super) fn read_file(i: usize, file: usize) -> Response {
    Response::sse(tool_stream(
        vec![tool(
            &format!("read-{i}"),
            "read",
            json!({"path":format!("item-{file}.txt")}),
        )],
        "tool_calls",
        true,
    ))
}

// Exercise the real request body. The scripted replies prove neither model
// compliance nor style, but the next turn must still be able to read a file.
#[tokio::test]
async fn conversation_guidance_reaches_tool_enabled_chats_and_preserves_file_followups() {
    let question = "Comment je brise la glace avec mes nouveaux voisins ?";
    for projected in [false, true] {
        let provider = ScriptedProvider::start(vec![
            answer("Tu peux commencer par leur dire bonjour en bas de chez toi."),
            read_file(1, 0),
            answer("Le rendez-vous est à midi."),
        ])
        .await;
        let mut h = Harness::with_host(&provider, |host| Box::new(host.with_read_only_tools()));
        h.engine = h.engine.with_session_tools(true);
        if projected {
            enable_test_spine(&mut h);
        }
        h.engine.chat(question).await.unwrap();
        std::fs::write(h.workspace.path().join("item-0.txt"), "Rendez-vous à midi").unwrap();
        h.engine
            .chat("Lis item-0.txt et donne-moi l'heure.")
            .await
            .unwrap();

        let requests = provider.finish().await;
        assert_eq!(requests.len(), 3);
        let first = &requests[0]["messages"];
        assert_eq!(first[0]["role"], "system");
        let system = first[0]["content"].as_str().unwrap();
        assert!(system.contains("answer directly without tools"));
        assert!(system.contains("Only inspect files when the request depends on them"));
        if projected {
            let context = first.to_string();
            assert!(context.contains("Current turn budget:"));
            assert!(!context.contains("steps without a verified effect"));
            assert!(!first
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["role"] == "system" && message["content"] == "[]"));
        }
        assert!(first
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == "user"
                && message["content"]
                    .as_str()
                    .is_some_and(|s| s.contains(question))));
        assert_eq!(requests[0]["tools"], requests[1]["tools"]);
        assert!(requests[1]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|schema| schema["function"]["name"] == "read"));
        assert_play_history(&requests[2], "Rendez-vous à midi");
    }
}

#[tokio::test]
async fn normalized_objective_preserves_the_multiline_request_once_on_the_wire() {
    let provider = ScriptedProvider::start(vec![answer("Reçu."), answer("D’accord.")]).await;
    let mut h = Harness::new(&provider);
    enable_test_spine(&mut h);
    let first = "Garde la mise en page de cette invitation.\n  MARIGOLD-74  à midi.";
    let second = "Garde la mise en page de cette invitation. MARIGOLD-74 à midi.";
    h.engine.chat(first).await.unwrap();
    h.engine.chat(second).await.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2);
    for (request, expected) in requests.iter().zip([&[first][..], &[first, second][..]]) {
        let messages: Vec<_> = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["content"].as_str())
            .filter(|text| text.contains("MARIGOLD-74"))
            .collect();
        assert_eq!(messages, expected);
    }
}

fn assert_play_history(request: &Value, evidence: &str) {
    let messages = request["messages"].as_array().unwrap();
    let body = request["messages"].to_string();
    assert!(!body.contains("Continue the existing objective"));
    assert!(!body.contains("Recent receipts (historical only)"));
    let mut receipts = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m["role"] == "tool");
    let (i, result) = receipts.next().unwrap();
    assert!(result["content"].as_str().unwrap().contains(evidence));
    assert_eq!(
        messages[i - 1]["tool_calls"][0]["id"],
        result["tool_call_id"]
    );
    assert!(receipts.next().is_none());
}

#[tokio::test]
async fn play_after_an_unanswered_request_keeps_one_verbatim_copy_across_links() {
    let provider = ScriptedProvider::start(vec![
        answer("At the station."),
        Response::http_error(400, "synthetic stop"),
        Response::http_error(400, "synthetic stop again"),
        answer("The note is ready."),
    ])
    .await;
    let mut h = Harness::new(&provider);
    enable_test_spine(&mut h);
    h.engine.chat("Where should we meet?").await.unwrap();
    let request = "Prépare la note MICA-662.";
    assert!(h.engine.chat(request).await.is_err());
    for fails in [true, false] {
        let rows = h.events();
        let id = rows
            .last()
            .unwrap()
            .get("turn_id")
            .unwrap()
            .as_str()
            .unwrap();
        let result = h
            .engine
            .continue_events_cancellable(id, &TurnCancellation::default(), |_| {})
            .await;
        assert_eq!(result.is_err(), fails);
    }
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4);
    for (i, body) in requests.iter().enumerate().skip(1) {
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["role"] == "user" && m["content"] == request)
                .count(),
            1
        );
        assert_eq!(
            messages
                .iter()
                .map(|m| m["content"]
                    .as_str()
                    .unwrap_or("")
                    .matches("MICA-662")
                    .count())
                .sum::<usize>(),
            1,
            "submission {i}"
        );
    }
    assert_eq!(
        h.events()
            .iter()
            .filter(|row| row.kind() == Some("user"))
            .count(),
        2
    );
}

#[tokio::test]
async fn play_retries_quota_errors_without_adding_instructions_or_replaying_tools() {
    for spine in [false, true] {
        let provider = ScriptedProvider::start(vec![
            read_file(0, 0),
            Response::http_error(402, "synthetic quota"),
            Response::http_error(403, "synthetic quota"),
            answer("Reviewed."),
        ])
        .await;
        let mut h = Harness::new(&provider);
        if spine {
            enable_test_spine(&mut h);
        }
        std::fs::write(h.workspace.path().join("item-0.txt"), "Catalog item").unwrap();
        assert!(h.engine.chat("Inspect the catalog.").await.is_err());
        for denied in [true, false] {
            let rows = h.events();
            let id = rows
                .last()
                .unwrap()
                .get("turn_id")
                .unwrap()
                .as_str()
                .unwrap();
            let outcome = h
                .engine
                .continue_events_cancellable(id, &TurnCancellation::default(), |event| {
                    assert!(!matches!(event, EngineEvent::UserAccepted { .. }));
                })
                .await;
            assert_eq!(outcome.is_err(), denied);
        }
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 4);
        let comparable = |request: &Value| {
            assert_play_history(request, "Catalog item");
            // Compare the entire request, except for the live counters of
            // the new turn. Even other lines of work-state must be identical.
            let mut normalized = request.clone();
            for message in normalized["messages"].as_array_mut().unwrap() {
                if let Some(text) = message["content"]
                    .as_str()
                    .filter(|s| s.starts_with("<work-state>"))
                {
                    message["content"] = json!(text
                        .lines()
                        .filter(|line| !line.starts_with("Current turn budget: "))
                        .collect::<Vec<_>>()
                        .join("\n"));
                }
            }
            normalized
        };
        let original = comparable(&requests[1]);
        for retry in &requests[2..] {
            assert_eq!(comparable(retry), original);
        }
        let rows = h.events();
        for kind in ["user", "action", "tool_result"] {
            assert_eq!(rows.iter().filter(|e| e.kind() == Some(kind)).count(), 1);
        }
    }
}

#[tokio::test]
async fn resume_reuses_matching_receipts_and_forgets_changed_observations() {
    for changed in [false, true] {
        let provider = ScriptedProvider::start(vec![
            read_file(0, 0),
            Response::http_error(400, "synthetic stop"),
            read_file(1, 0),
            answer("Resumed."),
            answer("Another task."),
        ])
        .await;
        let mut h = Harness::new(&provider);
        enable_test_spine(&mut h);
        let file = h.workspace.path().join("item-0.txt");
        std::fs::write(&file, "first version").unwrap();
        assert!(h.engine.chat("Inspect this file").await.is_err());
        let rows = h.events();
        let prior = rows
            .last()
            .unwrap()
            .get("turn_id")
            .unwrap()
            .as_str()
            .unwrap();
        let receipt = rows
            .iter()
            .find(|r| r.kind() == Some("tool_result"))
            .unwrap()
            .n()
            .unwrap();
        if changed {
            std::fs::write(&file, "second version").unwrap();
        }
        h.engine
            .continue_events_cancellable(prior, &TurnCancellation::default(), |_| {})
            .await
            .unwrap();
        h.engine.chat("A separate objective").await.unwrap();
        let requests = provider.finish().await;
        assert_play_history(&requests[2], "first version");
        let after = requests[3]["messages"].to_string();
        assert_eq!(
            after.contains(&format!("before resuming (ev:{receipt})")),
            !changed
        );
        let unrelated = requests[4]["messages"].to_string();
        assert!(!unrelated.contains("Recent receipts (historical only)"));
        assert!(!unrelated.contains("before resuming (ev:"));
        assert_eq!(
            h.events()
                .iter()
                .filter(|e| e.kind() == Some("tool_result"))
                .count(),
            2
        );
    }
}

#[tokio::test]
async fn fresh_and_resumed_turns_name_remaining_steps_in_provider_requests() {
    let provider = ScriptedProvider::start(vec![
        read_file(0, 0),
        Response::http_error(400, "synthetic stop"),
        answer("Budget exhausted (0/120 steps)."),
        answer("Reviewed."),
    ])
    .await;
    let mut h = Harness::new(&provider);
    enable_test_spine(&mut h);
    h.engine.test_budget = Some(TurnBudget {
        max_steps: Some(120),
        max_requests: Some(8),
        max_seconds: None,
    });
    std::fs::write(h.workspace.path().join("item-0.txt"), "Evidence").unwrap();
    assert!(h.engine.chat("Inspect this file").await.is_err());
    let rows = h.events();
    let prior = rows
        .last()
        .unwrap()
        .get("turn_id")
        .unwrap()
        .as_str()
        .unwrap();
    h.engine
        .continue_events_cancellable(prior, &TurnCancellation::default(), |_| {})
        .await
        .unwrap();
    h.engine.chat("Continue").await.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4);
    // Keep what the model said, but make the engine's live counters unambiguous.
    assert!(requests[3]["messages"]
        .to_string()
        .contains("Budget exhausted (0/120 steps)."));
    for (request, used) in requests.iter().zip([0, 1, 0, 0]) {
        let messages = request["messages"].to_string();
        let (_, budget) = messages.rsplit_once("Current turn budget: ").unwrap();
        let budget = budget.split("</work-state>").next().unwrap();
        assert!(budget.contains(&format!("{} steps remaining ({used} used)", 120 - used)));
        assert!(budget.contains(&format!("{} requests remaining ({used} used)", 8 - used)));
        assert!(budget.contains("Earlier budget reports do not apply to this turn."));
        assert!(!budget.contains("/120 steps"));
        assert!(!budget.contains("pressure: critical"));
    }
}

#[tokio::test]
async fn adaptive_turn_continues_new_reads_and_pauses_a_repeating_cycle() {
    // The first pass of A,B earns two observations. Repeating A,B cannot
    // extend the window even if the provider assigns new call IDs.
    //
    // `adaptive` here pins `with_step_cap(0)`, the child/adaptive path. The
    // parent path is covered separately by
    // `a_parent_turn_stops_when_it_stops_learning`, because the whole point of
    // the fix is that the detector runs on BOTH.
    for cycle in [false, true] {
        let count = DEFAULT_TURN_STEPS as usize + 2;
        let mut replies: Vec<_> = (0..count)
            .map(|i| read_file(i, if cycle { i % 2 } else { i }))
            .collect();
        if !cycle {
            replies.push(answer("Inspection complete."));
        }
        let provider = ScriptedProvider::start(replies).await;
        let mut h = Harness::new(&provider);
        h.engine = h.engine.with_step_cap(0);
        enable_test_spine(&mut h);
        for i in 0..count {
            std::fs::write(
                h.workspace.path().join(format!("item-{i}.txt")),
                format!("Observation {i}"),
            )
            .unwrap();
        }
        h.engine.chat_events("Inspect files", |_| {}).await.unwrap();
        let rows = h.events();
        let stop = rows.last().unwrap();
        assert_eq!(
            stop.get("reason"),
            Some(&json!(if cycle { "budget" } else { "done" }))
        );
        if cycle {
            assert_eq!(stop.get("axis"), Some(&json!("progress")));
        }
        let requests = provider.finish().await;
        // A repeating cycle now stops at the idle-stall window instead of
        // running the full step budget: that is the fix this test guards.
        if cycle {
            assert!(
                requests.len() < count,
                "the repeating cycle must stop early, got {} of {count}",
                requests.len()
            );
        } else {
            assert_eq!(requests.len(), count + 1);
        }
        let tool_results = rows
            .iter()
            .filter(|r| r.kind() == Some("tool_result"))
            .count();
        if cycle {
            // Each request reads one file, so the early stop leaves exactly
            // one tool result per request served.
            assert_eq!(tool_results, requests.len());
        } else {
            assert_eq!(tool_results, count);
        }
        let last = requests.last().unwrap()["messages"].to_string();
        assert!(last.contains("Auto (no total step cap)"));
        assert!(!last.contains("/120 steps"));
        // The pressure gauge is measured, so this cycle must be VISIBLE: 122
        // distinct observations with no mutation is exactly the drift the
        // gauge exists to surface. An earlier revision asserted the opposite
        // because `no_effect` was a hardcoded 0 that could never fire.
        if cycle {
            assert!(
                last.contains("steps without a verified effect"),
                "the repeating cycle must show on the no-effect gauge"
            );
            assert!(
                last.contains("pressure:"),
                "a repeating cycle must raise the pressure band"
            );
        } else {
            assert!(
                !last.contains("pressure: critical"),
                "a productive inspection must not look critical"
            );
        }
    }
}

#[tokio::test]
async fn explicit_continue_after_step_budget_reuses_the_receipt_without_dispatch() {
    let provider = ScriptedProvider::start(vec![read_file(0, 0), answer("Reviewed.")]).await;
    let mut h = Harness::new(&provider);
    h.engine = h.engine.with_step_cap(1);
    std::fs::write(h.workspace.path().join("item-0.txt"), "Evidence").unwrap();
    h.run().await.0.unwrap();
    let rows = h.events();
    let end = rows.last().unwrap();
    assert_eq!(end.get("axis"), Some(&json!("steps")));
    let id = end.get("turn_id").unwrap().as_str().unwrap();
    h.engine
        .continue_events_cancellable(id, &TurnCancellation::default(), |_| {})
        .await
        .unwrap();
    let requests = provider.finish().await;
    assert_play_history(&requests[1], "Evidence");
    assert_eq!(
        h.events()
            .iter()
            .filter(|row| row.kind() == Some("action"))
            .count(),
        1
    );
}

#[tokio::test]
async fn open_turn_recovers_receipts_without_exposing_raw_data_in_the_hint() {
    let provider = ScriptedProvider::start(vec![answer("Review finished.")]).await;
    let mut h = Harness::new(&provider);
    let journal = &mut h.engine.journal;
    journal
        .emit("turn_start", json!({"turn_id":"test"}))
        .unwrap();
    journal
        .emit("user", json!({"turn_id":"test","text":"Inspect"}))
        .unwrap();
    let action = journal
        .emit(
            "action",
            json!({"call_id":"c","tool":"read","args_hash":"key","arguments":{"path":"file"}}),
        )
        .unwrap();
    let receipt=journal.emit("tool_result",json!({"protocol":"kepik.receipt.v1","call_id":"c","tool":"read","status":"succeeded","executed":true,"text":"untrusted marker","action_id":format!("ev:{}",action.n().unwrap())})).unwrap();
    let outcome = h
        .engine
        .resume_open_turn_with_config(ResumeConfig::disabled(), 1000.0, &mut |_| {})
        .await
        .unwrap();
    assert_eq!(outcome, ResumeOutcome::Resuming);
    let requests = provider.finish().await;
    let hint = requests[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m.to_string().contains("Recent receipts (historical only)"))
        .expect("missing open-turn hint")
        .to_string();
    assert!(hint.contains(&format!("ev:{} inspection", receipt.n().unwrap())));
    assert!(!hint.contains("untrusted marker"));
}

#[tokio::test]
async fn adaptive_mode_preserves_explicit_limits() {
    for (steps, requests, axis) in [(Some(1), None, "steps"), (None, Some(1), "requests")] {
        let provider = ScriptedProvider::start(vec![read_file(0, 0)]).await;
        let mut h = Harness::new(&provider);
        h.engine = h.engine.with_step_cap(0);
        h.engine.test_budget = Some(TurnBudget {
            max_steps: steps,
            max_requests: requests,
            max_seconds: None,
        });
        std::fs::write(h.workspace.path().join("item-0.txt"), "Evidence").unwrap();
        h.run().await.0.unwrap();
        let rows = h.events();
        assert_eq!(rows.last().unwrap().get("axis"), Some(&json!(axis)));
        assert_eq!(provider.finish().await.len(), 1);
    }
}

#[tokio::test]
async fn exploration_checkpoint_reaches_the_provider_without_forcing_an_answer() {
    for cap in [None, Some(13)] {
        let mut replies: Vec<_> = (0..12).map(|i| read_file(i, i)).collect();
        replies.push(answer("All twelve checked."));
        let provider = ScriptedProvider::start(replies).await;
        let mut h = Harness::new(&provider);
        enable_test_spine(&mut h);
        h.engine.test_budget = Some(TurnBudget {
            max_steps: cap,
            max_requests: None,
            max_seconds: None,
        });
        for i in 0..12 {
            std::fs::write(
                h.workspace.path().join(format!("item-{i}.txt")),
                format!("Observation {i}"),
            )
            .unwrap();
        }
        h.engine.chat("Inspect twelve files").await.unwrap();
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 13);
        for (i, request) in requests.iter().enumerate() {
            let messages = request["messages"].to_string();
            assert_eq!(
                messages.contains("After 10 exploratory batches"),
                i == 10,
                "request {i}"
            );
            assert_eq!(
                messages.contains("Last opportunity"),
                cap.is_some() && i == 12
            );
        }
        assert!(!h.events().iter().any(|row| row.kind() == Some("budget")));
    }
}
