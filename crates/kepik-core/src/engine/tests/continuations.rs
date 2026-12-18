//! A long tool-only continuation with a transient failure and a hard limit.
//! Only the shape of the workload matters. All inputs are synthetic and all
//! tools are inert, including the mock command and remote call labels.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const BATCHES: [&str; 36] = [
    "r0 r1 l0 e0",
    "r2 r3 e1",
    "e2",
    "m0 m1 e3",
    "e4 m2",
    "m3 m4 e5",
    "e6",
    "e7 r4",
    "s0 s1 e8",
    "m5 e9",
    "l1 l0 r5 r6",
    "e10",
    "e11",
    "r7 r8 r9",
    "e12",
    "r10 r11 r2 l0",
    "l0 l1 e13",
    "l0 r6 r12 e14",
    "e15 l2 l3",
    "e16",
    "e17",
    "e18",
    "r2 e19",
    "r13 r14 r15 g0 g1",
    "l0 e20 g2",
    "l0 e21",
    "l1 r16 r12 e22",
    "e23",
    "l0 e24",
    "e25",
    "e26",
    "e27",
    "r6 r17 g3 g4 g5",
    "r0 r1 l1 l0",
    "e28",
    "e29",
];
const LIMIT: &str = "subscription_sharing_usage_limit_exceeded";

fn batch(group: &str, step: usize) -> Response {
    let mut body = String::new();
    let mut output = Vec::new();
    for (index, label) in group.split_whitespace().enumerate() {
        let name = match label.as_bytes()[0] {
            b'r' => "read",
            b'l' => "list_dir",
            b'e' => "exec",
            b'm' => "mcp_call",
            b's' => "mcp_search",
            b'g' => "glob",
            _ => unreachable!(),
        };
        let args = json!({"label":label}).to_string();
        let id = format!("fc_{step}_{index}");
        let item = json!({"type":"function_call","id":id,"call_id":format!("wire_{step}_{index}"),
            "name":name,"namespace":"kepik","arguments":args});
        body +=
            &frame(json!({"type":"response.output_item.added","output_index":index,"item":item}));
        body += &frame(
            json!({"type":"response.function_call_arguments.done","output_index":index,
            "item_id":id,"arguments":args}),
        );
        output.push(item);
    }
    body += &frame(
        json!({"type":"response.completed","response":{"status":"completed","output":output}}),
    );
    Response::sse(body)
}

#[derive(Default)]
struct FixtureHost {
    root_listings: AtomicUsize,
}

impl ToolHost for FixtureHost {
    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>>
    {
        use crate::tools::{ToolCallEnvelope, ToolResult};
        Box::pin(async move {
            let label = call.arguments["label"].as_str().unwrap();
            let text = if label == "l0" {
                if self.root_listings.fetch_add(1, Ordering::Relaxed) < 2 {
                    "a".repeat(111)
                } else {
                    "b".repeat(122)
                }
            } else {
                format!("observation {label}")
            };
            let status = if label == "e17" {
                ToolStatus::Failed
            } else {
                ToolStatus::Succeeded
            };
            ToolResult::new(
                &ToolCallEnvelope::from_provider(call, "fixture"),
                status,
                true,
                text,
            )
        })
    }
}

#[tokio::test]
async fn long_silent_continuation_retries_once_preserves_all_calls_and_stops_on_quota() {
    let mut replies: Vec<_> = BATCHES
        .iter()
        .enumerate()
        .map(|(i, group)| batch(group, i))
        .collect();
    replies.insert(
        15,
        Response::http_error(500, json!({"error":{"code":"server_error"}}).to_string()),
    );
    replies.push(Response::sse(frame(json!({"type":"error","code":LIMIT}))));
    let provider = ScriptedProvider::start(replies).await;
    let mut h =
        Harness::with_host_and_protocol(&provider, ProviderProtocol::OpenAiResponses, |_| {
            Box::<FixtureHost>::default()
        });
    h.engine.client = h.engine.client.with_stateless_tools(Default::default());
    enable_test_spine(&mut h);
    let note = operator_override::directive(
        None,
        Some("Check the fixture."),
        Some("Compare the latest observations."),
    );
    let mut events = Vec::new();
    let error = timeout(
        Duration::from_secs(120),
        h.engine.chat_events(&note, |ev| events.push(ev)),
    )
    .await
    .expect("continuation deadline")
    .unwrap_err();
    assert!(
        matches!(error, EngineError::ProviderStream{provider_code:Some(ref code), ..} if code == LIMIT),
        "{error}"
    );
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 38);
    assert_eq!(
        requests[15], requests[16],
        "retry changed the prepared request"
    );
    let mut silence = Vec::new();
    let mut repeated = Vec::new();
    for (i, request) in requests.iter().enumerate() {
        let input = request["input"].to_string();
        assert!(input.contains("Compare the latest observations."));
        if input.contains("without visible text") {
            silence.push(i + 1);
        }
        if input.contains("identical list_dir") {
            repeated.push(i + 1);
        }
    }
    // One retry shifts every subsequent request by one. The first change
    // of the root listing resets the match count.
    assert_eq!(silence, [5, 9, 18, 34]);
    assert_eq!(repeated, [20, 29, 31]);
    assert!(!events.iter().any(|e| matches!(
        e,
        EngineEvent::AssistantCommitted { .. } | EngineEvent::AssistantDelta { .. }
    )));
    let rows = h.events();
    let count = |kind| rows.iter().filter(|row| row.kind() == Some(kind)).count();
    for (kind, expected) in [
        ("user", 1),
        ("provider_request", 38),
        ("provider_done", 36),
        ("retry", 1),
        ("action", 84),
        ("tool_result", 84),
        ("turn_end", 1),
    ] {
        assert_eq!(count(kind), expected, "{kind}");
    }
    assert_eq!(rows.last().unwrap().get("reason"), Some(&json!("error")));
    assert!(!format!("{rows:?}").contains("without visible text"));
}

use crate::provider::{AccountChoice, AccountLimit, AccountSelector};

struct TwoAccounts {
    refusals: AtomicUsize,
    cycle: bool,
}
impl AccountSelector for TwoAccounts {
    fn resolve(&self, current: u32, model: &str, limit: Option<AccountLimit>) -> AccountChoice {
        assert_eq!(model, "test-model");
        if limit.is_none() {
            return AccountChoice::Keep;
        }
        self.refusals.fetch_add(1, Ordering::SeqCst);
        if current == 2 && !self.cycle {
            return AccountChoice::Stop;
        }
        let number = if current == 1 { 2 } else { 1 };
        AccountChoice::Use {
            number,
            api_key: format!("synthetic-account-{number}"),
        }
    }
}

fn linked(
    provider: &ScriptedProvider,
    responses: bool,
    cycle: bool,
) -> (Harness, Arc<TwoAccounts>) {
    let protocol = if responses {
        ProviderProtocol::OpenAiResponses
    } else {
        ProviderProtocol::OpenAi
    };
    let mut h =
        Harness::with_host_and_protocol(provider, protocol, |_| Box::<FixtureHost>::default());
    let selector = Arc::new(TwoAccounts {
        refusals: AtomicUsize::new(0),
        cycle,
    });
    let mut client =
        ProviderClient::with_direct_protocol(&provider.url, "synthetic-account-1", protocol)
            .unwrap()
            .with_account_selector(1, selector.clone());
    if responses {
        client = client.with_stateless_tools(Default::default());
    }
    h.engine.client = client;
    (h, selector)
}

fn final_answer() -> Response {
    Response::sse(
        frame(json!({"type":"response.output_text.delta","delta":"Done."}))
            + &frame(
                json!({"type":"response.completed","response":{"status":"completed","output":[]}}),
            ),
    )
}

fn credits() -> Response {
    Response::http_error(
        429,
        json!({"error":{"type":"insufficient_quota","code":"credit_balance_exhausted"}})
            .to_string(),
    )
}

#[tokio::test]
async fn account_switch_continues_long_turn_once_without_replaying_tools() {
    let mut replies: Vec<_> = BATCHES
        .iter()
        .enumerate()
        .map(|(i, g)| batch(g, i))
        .collect();
    replies.insert(
        15,
        Response::http_error(500, json!({"error":{"code":"server_error"}}).to_string()),
    );
    replies.push(Response::sse(frame(json!({"type":"error","code":LIMIT}))));
    replies.push(final_answer());
    let mut credentials = vec![1; 38];
    credentials.push(2);
    let provider = ScriptedProvider::expect_accounts(replies, credentials).await;
    let (mut h, selector) = linked(&provider, true, false);
    enable_test_spine(&mut h);
    let note = operator_override::directive(
        None,
        Some("Check the fixture."),
        Some("Compare the latest observations."),
    );
    let mut events = Vec::new();
    timeout(
        Duration::from_secs(120),
        h.engine.chat_events(&note, |ev| events.push(ev)),
    )
    .await
    .unwrap()
    .unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 39);
    assert_eq!(requests[15], requests[16]);
    assert_eq!(selector.refusals.load(Ordering::SeqCst), 1);
    assert_eq!(requests[37]["model"], requests[38]["model"]);
    let input = requests[38]["input"].to_string();
    assert!(input.contains("Compare the latest observations."));
    assert!(input.contains("observation e29"));
    assert!(!input.contains("wire_") && !input.contains("function_call_output"));
    assert!(events
        .iter()
        .any(|e| matches!(e, EngineEvent::Note{text} if text.contains("account #2"))));
    assert!(events
        .iter()
        .any(|e| matches!(e, EngineEvent::AssistantDelta{text} if text == "Done.")));
    let rows = h.events();
    for (kind, expected) in [
        ("user", 1),
        ("provider_request", 39),
        ("provider_done", 37),
        ("retry", 1),
        ("action", 84),
        ("tool_result", 84),
        ("turn_end", 1),
    ] {
        assert_eq!(
            rows.iter().filter(|row| row.kind() == Some(kind)).count(),
            expected,
            "{kind}"
        );
    }
    assert!(!format!("{rows:?}").contains("synthetic-account-"));
}

#[tokio::test]
async fn account_switch_rebuilds_public_history_then_replays_only_new_native_items() {
    for projected in [false, true] {
        let mut first = batch("e1", 1);
        // The streamed function_call owns output index zero. Append the
        // private reasoning item without changing that wire correlation.
        let end = first.body.rfind(']').unwrap();
        first.body.insert_str(
            end,
            r#",{"type":"reasoning","id":"opaque-item","encrypted_content":"opaque-A"}"#,
        );
        let provider = ScriptedProvider::expect_accounts(
            vec![first, credits(), batch("e2", 2), final_answer()],
            vec![1, 1, 2, 2],
        )
        .await;
        let (mut h, _) = linked(&provider, true, false);
        if projected {
            enable_test_spine(&mut h);
        }
        h.run().await.0.unwrap();
        let requests = provider.finish().await;
        let input = |i: usize| requests[i]["input"].to_string();
        assert!(input(1).contains("opaque-A") && input(1).contains("wire_1_0"));
        for i in [2, 3] {
            assert!(input(i).contains("observation e1"));
            assert!(!input(i).contains("opaque-A") && !input(i).contains("wire_1_0"));
        }
        assert!(input(3).contains("wire_2_0") && input(3).contains("function_call_output"));
        assert!(!format!("{:?}", h.events()).contains("opaque-A"));
    }
}

#[tokio::test]
async fn account_switch_refuses_cycles_and_respects_request_budget() {
    for responses in [false, true] {
        let provider =
            ScriptedProvider::expect_accounts(vec![credits(), credits()], vec![1, 2]).await;
        let (mut h, selector) = linked(&provider, responses, true);
        assert!(h.run().await.0.is_err());
        assert_eq!(provider.finish().await.len(), 2);
        assert_eq!(selector.refusals.load(Ordering::SeqCst), 2);
        assert_eq!(
            h.events()
                .iter()
                .filter(|row| row.kind() == Some("provider_request"))
                .count(),
            2
        );
        assert!(!h.events().iter().any(|row| row.kind() == Some("retry")));

        let provider = ScriptedProvider::expect_accounts(vec![credits()], vec![1]).await;
        let (mut h, _) = linked(&provider, responses, false);
        h.engine.test_budget = Some(TurnBudget {
            max_steps: None,
            max_requests: Some(1),
            max_seconds: None,
        });
        h.run().await.0.unwrap();
        assert_eq!(provider.finish().await.len(), 1);
        assert_eq!(
            h.events()
                .iter()
                .filter(|row| row.kind() == Some("provider_request"))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn account_switch_classifies_streamed_credit_refusals_before_tool_release() {
    let refusal =
        frame(json!({"error":{"code":402,"metadata":{"limit_source":"openrouter_credits"}}}));
    for prefix in [
        String::new(),
        frame(
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"pending","function":{"name":"read","arguments":"{"}}]}}]}),
        ),
        frame(json!({"choices":[{"delta":{"content":"partial"}}]})),
    ] {
        let clean = prefix.is_empty();
        let mut replies = vec![Response::sse(prefix + &refusal + "data: [DONE]\n\n")];
        let mut accounts = vec![1];
        if clean {
            replies.push(answer("continued"));
            accounts.push(2);
        }
        let provider = ScriptedProvider::expect_accounts(replies, accounts).await;
        let (mut h, selector) = linked(&provider, false, false);
        assert_eq!(h.run().await.0.is_ok(), clean);
        assert_eq!(selector.refusals.load(Ordering::SeqCst), usize::from(clean));
        assert_eq!(provider.finish().await.len(), if clean { 2 } else { 1 });
        assert!(!h
            .events()
            .iter()
            .any(|r| matches!(r.kind(), Some("action" | "retry"))));
    }
}

#[tokio::test]
async fn account_switch_does_not_repeat_partial_or_ambiguous_responses() {
    for partial in [
        json!({"type":"response.output_text.delta","delta":"visible"}),
        json!({"type":"response.reasoning_summary_text.delta","delta":"partial"}),
        json!({"type":"response.output_item.added","output_index":0,"item":{"id":"a","type":"reasoning","encrypted_content":"private"}}),
        json!({"type":"response.output_item.added","output_index":0,"item":{"id":"b","type":"function_call","call_id":"c","name":"read","arguments":""}}),
        json!({"type":"response.failed","response":{"error":{"code":LIMIT},"usage":{"output_tokens":1}}}),
        json!({"type":"response.failed","response":{"error":{"code":LIMIT},"output":[{"type":"reasoning"}]}}),
    ] {
        let provider = ScriptedProvider::expect_accounts(
            vec![Response::sse(
                frame(partial) + &frame(json!({"type":"error","code":LIMIT})),
            )],
            vec![1],
        )
        .await;
        let (mut h, selector) = linked(&provider, true, false);
        assert!(h.run().await.0.is_err());
        assert_eq!(selector.refusals.load(Ordering::SeqCst), 0);
        assert_eq!(provider.finish().await.len(), 1);
        assert!(!h.events().iter().any(|row| row.kind() == Some("action")));
    }
}

#[tokio::test]
async fn account_switch_on_openrouter_credits_keeps_the_chat_route() {
    let refusal = Response::http_error(
        402,
        json!({"error":{"code":402,"metadata":{"limit_source":"openrouter_credits"}}}).to_string(),
    );
    let provider =
        ScriptedProvider::expect_accounts(vec![refusal, answer("Funded.")], vec![1, 2]).await;
    let (mut h, selector) = linked(&provider, false, false);
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests[0], requests[1]);
    assert_eq!(selector.refusals.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn account_switch_remembers_unpublished_output_across_responses_retries() {
    let failed = |tokens| {
        frame(json!({"type":"response.failed","response":{
            "status":"failed","error":{"code":"server_error"},"usage":{"output_tokens":tokens}
        }}))
    };
    let item = frame(json!({"type":"response.output_item.added","output_index":0,
        "item":{"type":"function_call","id":"pending","call_id":"c","name":"read","arguments":""}
    }));
    for (first, clean) in [
        (Response::sse(failed(1)), false),
        (Response::sse(item + &failed(0)), false),
        (
            Response::http_error(
                500,
                json!({"error":{"code":"server_error"},"usage":{"output_tokens":1}}).to_string(),
            ),
            false,
        ),
        (Response::sse(failed(0)), true),
    ] {
        let mut replies = vec![
            first,
            Response::sse(frame(json!({"type":"error","code":LIMIT}))),
        ];
        let mut accounts = vec![1, 1];
        if clean {
            replies.push(final_answer());
            accounts.push(2);
        }
        let provider = ScriptedProvider::expect_accounts(replies, accounts).await;
        let (mut h, selector) = linked(&provider, true, false);
        let (result, _) = h.run().await;
        assert_eq!(selector.refusals.load(Ordering::SeqCst), usize::from(clean));
        assert_eq!(result.is_ok(), clean);
        assert_eq!(provider.finish().await.len(), if clean { 3 } else { 2 });
        let rows = h.events();
        assert_eq!(rows.iter().filter(|e| e.kind() == Some("retry")).count(), 1);
        assert!(!rows.iter().any(|e| e.kind() == Some("action")));
    }
}

#[tokio::test]
async fn account_switch_never_crosses_a_partial_chat_retry() {
    let body = frame(json!({"choices":[{"delta":{"content":"partial"}}]}))
        + &frame(json!({"error":{"message":"stream fault"}}));
    let provider =
        ScriptedProvider::expect_accounts(vec![Response::sse(body), credits()], vec![1, 1]).await;
    let (mut h, selector) = linked(&provider, false, false);
    let (result, events) = h.run().await;
    assert!(result.is_err());
    assert_eq!(provider.finish().await.len(), 2);
    assert!(events
        .iter()
        .any(|e| matches!(e,EngineEvent::AssistantDelta{text} if text=="partial")));
    assert_eq!(selector.refusals.load(Ordering::SeqCst), 0);
    assert_eq!(
        h.events()
            .iter()
            .filter(|row| row.kind() == Some("provider_request"))
            .count(),
        2
    );
}

#[tokio::test]
async fn account_switch_from_a_sibling_refuses_an_unsettled_effect() {
    #[derive(Default)]
    struct Sibling(AtomicUsize);
    impl AccountSelector for Sibling {
        fn resolve(&self, _: u32, _: &str, reason: Option<AccountLimit>) -> AccountChoice {
            assert!(reason.is_none());
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                AccountChoice::Keep
            } else {
                AccountChoice::Use {
                    number: 2,
                    api_key: "synthetic-account-2".into(),
                }
            }
        }
    }
    struct Unsettled;
    impl ToolHost for Unsettled {
        fn execute<'a>(
            &'a self,
            call: &'a ToolCall,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>,
        > {
            Box::pin(async move {
                crate::tools::ToolResult::new(
                    &crate::tools::ToolCallEnvelope::from_provider(call, "fixture"),
                    ToolStatus::Uncertain,
                    true,
                    "Unknown effect".into(),
                )
            })
        }
    }
    for settled in [false, true] {
        let mut replies = vec![batch("e1", 1)];
        let mut accounts = vec![1];
        if settled {
            replies.push(final_answer());
            accounts.push(2);
        }
        let provider = ScriptedProvider::expect_accounts(replies, accounts).await;
        let (mut h, _) = linked(&provider, true, false);
        if !settled {
            h.engine.tool_host = Box::new(Unsettled);
        }
        let selector = Arc::new(Sibling::default());
        h.engine.client = h.engine.client.with_account_selector(1, selector.clone());
        let (result, events) = h.run().await;
        if settled {
            result.unwrap();
        } else {
            assert!(result
                .unwrap_err()
                .contains("Account unavailable or changed"));
        }
        assert_eq!(selector.0.load(Ordering::SeqCst), 2);
        assert_eq!(provider.finish().await.len(), if settled { 2 } else { 1 });
        assert_eq!(
            events
                .iter()
                .any(|e| matches!(e,EngineEvent::Note{text} if text.contains("account #2"))),
            settled
        );
    }
}

/// A stop can preserve provider facts without producing an answer. Play has no
/// new user row, so the last history message must still be the settled receipt.
#[tokio::test]
async fn play_after_reasoning_only_stop_keeps_the_receipt_across_a_model_change() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool("read_once", "read", json!({"path":"entry.txt"}))],
            "tool_calls",
            true,
        )),
        Response::sse(
            frame(json!({"choices":[{"delta":{"reasoning_content":"private fixture"}}]}))
                + &frame(json!({"choices":[{"delta":{},"finish_reason":"stop"}]}))
                + "data: [DONE]\n\n",
        ),
        answer("Recovered."),
    ])
    .await;
    let mut h = Harness::new(&provider);
    std::fs::write(h.workspace.path().join("entry.txt"), "settled observation").unwrap();
    enable_test_spine(&mut h);
    let cancel = TurnCancellation::default();
    h.engine
        .chat_events_cancellable("Check the entry.", &cancel, |event| {
            if matches!(event, EngineEvent::Provider(ProviderEvent::Thinking { .. })) {
                cancel.cancel();
            }
        })
        .await
        .unwrap();
    let before = h.events();
    let last = before
        .iter()
        .rev()
        .find(|r| r.kind() == Some("assistant"))
        .unwrap();
    assert_eq!(last.get("thinking"), Some(&json!("private fixture")));
    assert_eq!(last.get("text"), Some(&json!("")));
    assert_eq!(last.get("interrupted"), Some(&json!(true)));
    let stopped = before
        .last()
        .unwrap()
        .get("turn_id")
        .unwrap()
        .as_str()
        .unwrap();
    h.engine.model = "replacement-model".to_owned();
    h.engine
        .continue_events_cancellable(stopped, &TurnCancellation::default(), |_| {})
        .await
        .unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2]["model"], "replacement-model");
    let history = requests[2]["messages"].as_array().unwrap();
    assert!(!requests[2].to_string().contains("private fixture"));
    assert!(history.iter().any(|m| m["content"] == "Check the entry."));
    let receipts: Vec<_> = history
        .iter()
        .enumerate()
        .filter(|(_, m)| m["role"] == "tool")
        .collect();
    assert_eq!(receipts.len(), 1);
    let (index, receipt) = receipts[0];
    assert!(receipt["content"]
        .as_str()
        .unwrap()
        .contains("settled observation"));
    assert_eq!(
        history[index - 1]["tool_calls"][0]["id"],
        receipt["tool_call_id"]
    );
    assert!(history
        .iter()
        .all(|m| m["role"] != "assistant" || m["tool_calls"].is_array()));
    let after = h.events();
    assert_eq!(&after[..before.len()], &before);
    for kind in ["action", "tool_result", "user"] {
        assert_eq!(after.iter().filter(|r| r.kind() == Some(kind)).count(), 1);
    }
    assert!(after
        .iter()
        .any(|r| r.get("text") == Some(&json!("Recovered."))));
}
