//! The model-led handoff through the real turn loop. Loopback provider only.
use super::*;

const FACT: &str = "Berth K-417 is booked under the name Halyard.";

/// Thirty answered turns. Only an old answer holds `FACT`.
fn turns() -> impl Iterator<Item = (&'static str, Value)> {
    (0..30).flat_map(|i| {
        let id = format!("t{i}");
        let opening = if i == 3 { FACT } else { "Compared both." };
        [
            ("turn_start", json!({"turn_id":id})),
            (
                "user",
                json!({"turn_id":id, "text":format!("Compare crossing {i}.")}),
            ),
            (
                "assistant",
                json!({"turn_id":id, "text":format!("{opening} {}", "timetable ".repeat(300))}),
            ),
            ("turn_end", json!({"turn_id":id, "reason":"done"})),
        ]
    })
}

fn long_chat() -> (TempDir, Journal) {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "chat").unwrap();
    journal
        .emit(
            "meta",
            json!({"model":"fixture", "folderless":true, "cwd":null}),
        )
        .unwrap();
    for (kind, row) in turns() {
        journal.emit(kind, row).unwrap();
    }
    (home, journal)
}

fn fact_row(journal: &Journal) -> u64 {
    let rows = journal.read_all().unwrap();
    let row = rows.iter().find(|row| {
        row.get("text")
            .and_then(Value::as_str)
            .is_some_and(|text| text.starts_with(FACT))
    });
    row.and_then(JournalEvent::n).unwrap()
}

async fn ask(
    home: &TempDir,
    provider: &ScriptedProvider,
    enabled: bool,
    limit: Option<u32>,
    expected_reviews: usize,
) {
    let client = ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi);
    let mut engine = Engine::folderless_chat(home.path(), "chat", client, "fixture")
        .unwrap()
        .with_model_limits(ModelLimits {
            context_length: Some(16_384),
            ..Default::default()
        })
        .with_model_compaction(enabled);
    engine.test_budget = Some(TurnBudget {
        max_steps: None,
        max_requests: limit,
        max_seconds: None,
    });
    let result = timeout(DEADLINE, engine.chat_events("What should I pack?", |_| {})).await;
    // Detect an extra review at the receipt, even if it consumed the last
    // scripted reply and the ensuing task request failed to connect.
    let events = engine.journal.evidence_events();
    let reviews = events
        .iter()
        .filter(|row| row.kind() == Some("context_review"))
        .count();
    assert_eq!(
        reviews, expected_reviews,
        "unexpected cumulative review count"
    );
    result.unwrap().unwrap();
}

fn is_review(request: &Value) -> bool {
    request["messages"][0]["content"]
        .as_str()
        .unwrap()
        .starts_with("Prepare a handoff")
}

fn rows(journal: &mut Journal, kind: &str) -> Vec<JournalEvent> {
    journal.refresh().unwrap();
    let mut rows = journal.read_all().unwrap();
    rows.retain(|row| row.kind() == Some(kind));
    rows
}

#[tokio::test]
async fn model_handoff_reaches_the_answer_and_a_restart_reuses_it_without_another_review() {
    let (home, mut journal) = long_chat();
    let keep = fact_row(&journal);
    let provider = ScriptedProvider::start(vec![
        answer(&json!({"action":"select","keep":[keep]}).to_string()),
        answer("A raincoat."),
        answer("A raincoat."),
    ])
    .await;
    ask(&home, &provider, true, None, 1).await;
    // A new engine on the same journal stands for a restarted daemon.
    ask(&home, &provider, true, None, 1).await;
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests.iter().map(is_review).collect::<Vec<_>>(),
        [true, false, false]
    );
    assert!(requests[0].get("tools").is_none());
    for request in &requests[1..] {
        assert!(request.to_string().contains(FACT));
        let messages = request["messages"].as_array().unwrap();
        assert_eq!(messages.last().unwrap()["content"], "What should I pack?");
    }
    let reviews = rows(&mut journal, "context_review");
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].get("action"), Some(&json!("select")));
    let handoffs = rows(&mut journal, "context_handoff");
    assert_eq!(handoffs.len(), 1);
    assert_eq!(handoffs[0].get("card").unwrap()["keep"], json!([keep]));
}

/// Resume the open turn of an imported journal whose event numbers have gaps.
async fn resume_sparse(
    home: &TempDir,
    journal: Journal,
    script: impl FnOnce(u64) -> Vec<Response>,
    window: u64,
) -> Vec<Value> {
    leave_gaps(journal);
    let fact = fact_row(&Journal::open_existing(home.path(), "chat").unwrap());
    assert!(fact >= 500);
    let provider = ScriptedProvider::start(script(fact)).await;
    let client = ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi);
    let mut engine = Engine::folderless_chat(home.path(), "chat", client, "fixture")
        .unwrap()
        .with_model_limits(ModelLimits {
            context_length: Some(window),
            ..Default::default()
        })
        .with_model_compaction(true);
    let outcome = engine
        .resume_open_turn_with_config(ResumeConfig::disabled(), 1000.0, &mut |_| {})
        .await
        .unwrap();
    assert_eq!(outcome, ResumeOutcome::Resuming);
    provider.finish().await
}

/// Renumber a journal the way an import with gaps would.
fn leave_gaps(journal: Journal) {
    let path = journal.session_dir().join("events.jsonl");
    drop(journal);
    let sparse: String = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|line| {
            let mut row: Value = serde_json::from_str(line).unwrap();
            row["n"] = json!(row["n"].as_u64().unwrap() * 3 + 500);
            format!("{row}\n")
        })
        .collect();
    std::fs::write(&path, sparse).unwrap();
}

/// In a project, the rows of a new turn must follow the folded history.
/// Otherwise the model never sees what its own tool returned.
#[tokio::test]
async fn sparse_event_numbers_keep_the_tool_results_of_a_new_project_turn() {
    for play in [false, true] {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        std::fs::write(workspace.path().join("item-0.txt"), "Dry season").unwrap();
        let mut journal = Journal::new(home.path(), "engine-test").unwrap();
        for (kind, row) in turns() {
            journal.emit(kind, row).unwrap();
        }
        for (kind, row) in [
            ("turn_start", json!({"turn_id":"stopped"})),
            (
                "user",
                json!({"turn_id":"stopped", "text":"What should I pack?"}),
            ),
            (
                "turn_end",
                json!({"turn_id":"stopped", "reason":"cancelled"}),
            ),
        ] {
            journal.emit(kind, row).unwrap();
        }
        leave_gaps(journal);
        let open = || Journal::open_existing(home.path(), "engine-test").unwrap();
        let script = vec![super::continuity::read_file(0, 0), answer("A raincoat.")];
        let provider = ScriptedProvider::start(script).await;
        let shared = Arc::new(Mutex::new(open()));
        let host = RuntimeToolHost::new(shared, workspace.path(), "engine-test").unwrap();
        let approvals = host.approvals();
        let engine = Engine::with_parts(
            open(),
            FsTool::new(workspace.path()).unwrap(),
            ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi),
            Box::new(host),
            "test-model",
        );
        let mut h = Harness {
            engine,
            approvals,
            workspace,
            home,
        };
        enable_test_spine(&mut h);
        h.engine.model_limits = ModelLimits {
            context_length: Some(24_576),
            ..Default::default()
        };
        let mut boundary = None;
        let emit = |event| {
            if let EngineEvent::TurnStarted {
                context_boundary_n, ..
            } = event
            {
                boundary = Some(context_boundary_n);
            }
        };
        if play {
            let cancel = TurnCancellation::default();
            let turn = h
                .engine
                .continue_events_cancellable("stopped", &cancel, emit);
            turn.await.unwrap();
        } else {
            let turn = h.engine.chat_events("What should I pack?", emit);
            turn.await.unwrap();
        }
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 2);
        let last = requests[1].to_string();
        assert!(last.contains("What should I pack?"), "play={play}");
        assert!(last.contains("Dry season"), "play={play} {last}");
        let events = h.events();
        let start = events
            .iter()
            .rfind(|row| row.kind() == Some("turn_start"))
            .unwrap();
        assert_eq!(boundary, start.n(), "play={play}");
    }
}

/// The number of the open turn is not its position in a sparse journal.
/// Resuming still finds its question and the review it already spent.
#[tokio::test]
async fn sparse_event_numbers_keep_the_resumed_turn_and_its_spent_review() {
    for spent in [false, true] {
        let (home, mut journal) = long_chat();
        journal
            .emit("turn_start", json!({"turn_id":"open"}))
            .unwrap();
        let question = json!({"turn_id":"open", "text":"What should I pack?"});
        journal.emit("user", question).unwrap();
        if spent {
            let review = json!({"turn_id":"open", "action":"provider_error"});
            journal.emit("context_review", review).unwrap();
        }
        let script = |fact| {
            let choice = json!({"action":"select","keep":[fact]}).to_string();
            let review = (!spent).then(|| answer(&choice));
            review.into_iter().chain([answer("A raincoat.")]).collect()
        };
        let requests = resume_sparse(&home, journal, script, 16_384).await;
        let reviews: Vec<_> = requests.iter().map(is_review).collect();
        assert_eq!(reviews, &[true, false][usize::from(spent)..]);
        assert!(requests
            .iter()
            .all(|r| r.to_string().contains("What should I pack?")));
        let last = requests.last().unwrap().to_string();
        assert_eq!(last.contains(FACT), !spent);
    }
}

/// A formatting note inherits the document named earlier in its own turn.
#[tokio::test]
async fn sparse_event_numbers_keep_a_document_named_before_a_steering_note() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "chat").unwrap();
    // Longer than every quote allowance, so only the restored original
    // document can bring back its last line.
    let document = format!("Dossier.txt\n{}\nFare is 43.", "x".repeat(18_000));
    let first = [
        (
            "meta",
            json!({"model":"fixture", "folderless":true, "cwd":null}),
        ),
        ("turn_start", json!({"turn_id":"d"})),
        ("user", json!({"turn_id":"d", "text":document})),
        ("assistant", json!({"turn_id":"d", "text":"Noted."})),
        ("turn_end", json!({"turn_id":"d", "reason":"done"})),
    ];
    let review = json!({"turn_id":"open", "action":"provider_error"});
    let open = [
        ("turn_start", json!({"turn_id":"open"})),
        (
            "user",
            json!({"turn_id":"open", "text":"Résume Dossier.txt."}),
        ),
        (
            "user",
            json!({"turn_id":"open", "text":"En trois lignes.", "steer":true}),
        ),
        ("context_review", review),
    ];
    for (kind, row) in first.into_iter().chain(turns()).chain(open) {
        journal.emit(kind, row).unwrap();
    }
    let script = |_| vec![answer("Le prix est de 43.")];
    let requests = resume_sparse(&home, journal, script, 24_576).await;
    assert!(requests[0].to_string().contains("Fare is 43."));
}

/// The project route folds through the context spine and keeps rebuilding
/// its request while tools run. One review serves the whole turn.
#[tokio::test]
async fn project_handoff_survives_a_tool_loop_with_one_review() {
    let keep = 15; // Rows start at 0, four per turn. The fact is in turn 3.
    let provider = ScriptedProvider::start(vec![
        answer(&json!({"action":"select","keep":[keep - 1]}).to_string()),
        super::continuity::read_file(0, 0),
        answer("A raincoat."),
    ])
    .await;
    let mut h = Harness::new(&provider);
    enable_test_spine(&mut h);
    h.engine.model_compaction = true;
    h.engine.model_limits = ModelLimits {
        context_length: Some(24_576),
        ..Default::default()
    };
    for (kind, row) in turns() {
        h.engine.journal.emit(kind, row).unwrap();
    }
    std::fs::write(h.workspace.path().join("item-0.txt"), "Dry season").unwrap();
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(
        requests.iter().map(is_review).collect::<Vec<_>>(),
        [true, false, false]
    );
    for request in &requests[1..] {
        assert!(request.to_string().contains(FACT));
    }
    assert!(requests[2].to_string().contains("Dry season"));
    let rows = h.events();
    let count = |kind| rows.iter().filter(|r| r.kind() == Some(kind)).count();
    assert_eq!(count("context_review"), 1);
    assert_eq!(count("context_handoff"), 1);
    let tagged = rows
        .iter()
        .filter(|r| r.kind() == Some("provider_request"))
        .filter(|r| {
            r.get("context_budget").is_some_and(|b| {
                b["rungs"]
                    .as_array()
                    .is_some_and(|rungs| rungs.contains(&json!("reviewed-history")))
            })
        });
    assert_eq!(tagged.count(), 2);
}

#[tokio::test]
async fn model_handoff_off_sends_only_the_task_request() {
    let (home, mut journal) = long_chat();
    let provider = ScriptedProvider::start(vec![answer("A raincoat.")]).await;
    ask(&home, &provider, false, None, 0).await;
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 1);
    assert!(!is_review(&requests[0]));
    assert!(!requests[0].to_string().contains(FACT));
    assert!(rows(&mut journal, "context_review").is_empty());
}

/// Grow the fold by twelve complete exchanges. This deliberately clears the
/// archive's backoff without depending on tool clipping or token estimates.
async fn fail_then_expand_fold(engine: &mut Engine, through: u64, expanded: u64) {
    let cancellation = TurnCancellation::default();
    let started = Instant::now();
    let (mut requests, mut tokens, mut attempted) = (0, 0, false);
    for (iteration, cut) in [(0, through + 1), (1, expanded + 1)] {
        let turn = compaction::Turn {
            id: "open",
            iteration,
            budget: engine.turn_budget(),
            started,
            cancellation: &cancellation,
            requests: &mut requests,
            tokens: &mut tokens,
            attempted: &mut attempted,
        };
        let mut projection = crate::provider::ProjectedRequest::default();
        let mut used = 0;
        let seat = compaction::Seat {
            projection: &mut projection,
            cut,
            insert: 0,
            tokens: &mut used,
            available: 16_384,
        };
        let view = engine.apply_model_compaction(turn, seat).await.unwrap();
        assert_eq!(
            requests, 1,
            "a growing fold must not repeat a failed review in one turn"
        );
        assert_eq!(view, Some("prior-exchanges"));
        assert!(projection.messages[0].content.contains("Earlier exchanges"));
    }
}

/// A reopened turn still owns its original attempt. Tool results stay in
/// the answer, and a fresh task can review the additional history.
#[tokio::test]
async fn resumed_open_turn_keeps_its_failed_review_but_a_new_turn_can_review() {
    let provider = ScriptedProvider::start(vec![
        Response::http_error(400, "refused"),
        super::continuity::read_file(0, 0),
        answer("A raincoat."),
        answer(r#"{"action":"select","keep":[14]}"#),
        answer("Halyard."),
    ])
    .await;
    let mut h = Harness::new(&provider);
    enable_test_spine(&mut h);
    h.engine.model_compaction = true;
    h.engine.model_limits = ModelLimits {
        context_length: Some(24_576),
        ..Default::default()
    };
    for (kind, row) in turns() {
        h.engine.journal.emit(kind, row).unwrap();
    }
    let events = h.events();
    let through = events[15].n().unwrap();
    let expanded = events[63].n().unwrap();
    std::fs::write(h.workspace.path().join("item-0.txt"), "Dry season").unwrap();
    let journal = &mut h.engine.journal;
    journal
        .emit("turn_start", json!({"turn_id":"open"}))
        .unwrap();
    journal
        .emit("user", json!({"turn_id":"open","text":"Inspect item 0."}))
        .unwrap();
    fail_then_expand_fold(&mut h.engine, through, expanded).await;
    let events = h.events();
    let review = events.last().unwrap();
    assert_eq!(review.kind(), Some("context_review"));
    assert_eq!(review.get("turn_id"), Some(&json!("open")));
    assert_eq!(review.get("through"), Some(&json!(through)));
    assert_eq!(review.get("action"), Some(&json!("provider_error")));
    let outcome = h
        .engine
        .resume_open_turn_with_config(ResumeConfig::disabled(), 1000.0, &mut |_| {})
        .await
        .unwrap();
    assert_eq!(outcome, ResumeOutcome::Resuming);
    let events = h.events();
    assert_eq!(
        events
            .iter()
            .filter(|row| row.kind() == Some("context_review"))
            .count(),
        1,
        "resuming an open turn must not repeat its failed review"
    );
    assert_eq!(events.last().unwrap().get("turn_id"), Some(&json!("open")));
    assert!(events
        .iter()
        .all(|row| row.kind() != Some("context_handoff")));

    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(
        requests.iter().map(is_review).collect::<Vec<_>>(),
        [true, false, false, true, false]
    );
    assert!(requests[2]["messages"].to_string().contains("Dry season"));
    assert!(requests[4]["messages"].to_string().contains(FACT));
    let events = h.events();
    let reviews: Vec<_> = events
        .iter()
        .filter(|r| r.kind() == Some("context_review"))
        .collect();
    assert_eq!(reviews.len(), 2);
    assert_ne!(reviews[1].get("turn_id"), reviews[0].get("turn_id"));
    assert_eq!(reviews[1].get("action"), Some(&json!("select")));
    assert!(reviews[1].get("through").unwrap().as_u64().unwrap() > through);
}

#[tokio::test]
async fn failed_handoff_keeps_the_local_view_and_still_answers() {
    let invalid = || answer("Here is a summary of the chat.");
    for (failures, action) in [
        (vec![invalid(), invalid()], "invalid_json"),
        (vec![Response::http_error(400, "refused")], "provider_error"),
        (vec![answer(r#"{"action":"defer"}"#)], "defer"),
    ] {
        let (home, mut journal) = long_chat();
        let count = failures.len();
        let mut script = failures;
        script.push(answer("A raincoat."));
        let provider = ScriptedProvider::start(script).await;
        ask(&home, &provider, true, None, count).await;
        let requests = provider.finish().await;
        assert_eq!(requests.len(), count + 1, "{action}");
        assert!(requests[..count].iter().all(is_review));
        assert!(!is_review(&requests[count]));
        assert!(requests[count].to_string().contains("Earlier exchanges"));
        assert!(!requests[count].to_string().contains("Here is a summary"));
        let reviews = rows(&mut journal, "context_review");
        assert_eq!(reviews.len(), count);
        assert!(reviews
            .iter()
            .all(|row| row.get("action") == Some(&json!(action))));
        assert!(rows(&mut journal, "context_handoff").is_empty());
        let end = rows(&mut journal, "turn_end").pop().unwrap();
        assert_eq!(end.get("reason"), Some(&json!("done")), "{action}");
    }
}

#[tokio::test]
async fn model_handoff_never_spends_the_request_reserved_for_the_answer() {
    // Two requests cannot fund a review that may need checking. Three can.
    for (limit, reviews) in [(1, 0), (2, 0), (3, 2)] {
        let (home, journal) = long_chat();
        let keep = fact_row(&journal);
        let draft = json!({"action":"draft","keep":[keep]}).to_string();
        let mut script: Vec<_> = (0..reviews).map(|_| answer(&draft)).collect();
        script.push(answer("A raincoat."));
        let provider = ScriptedProvider::start(script).await;
        ask(&home, &provider, true, Some(limit), reviews).await;
        let requests = provider.finish().await;
        assert_eq!(requests.len(), reviews + 1, "limit {limit}");
        assert_eq!(requests.iter().filter(|r| is_review(r)).count(), reviews);
        assert!(!is_review(requests.last().unwrap()));
        // An unchecked draft is never treated as the model's final choice.
        drop(journal);
        let mut journal = Journal::open_existing(home.path(), "chat").unwrap();
        assert!(rows(&mut journal, "context_handoff").is_empty());
    }
}
