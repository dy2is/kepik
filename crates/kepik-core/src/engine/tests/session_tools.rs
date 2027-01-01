use super::*;

// Exercise the serialized tools alongside each actual prompt. The model
// replies are scripted, so this checks delivery and session state only.
#[tokio::test]
async fn conversation_guidance_for_personal_work_keeps_session_tools_independent_of_files() {
    let task = "Aide-moi à préparer un pique-nique. Suis les étapes, on sera six.";
    let note = "Prévoir six portions.";
    for folderless in [false, true] {
        let provider = ScriptedProvider::start(vec![
            Response::sse(tool_stream(
                vec![tool(
                    "list",
                    "update_plan",
                    json!({
                        "steps":[{"status":"active","text":"Choisir le menu","done_when":"Menu validé"}],
                        "notes":[{"kind":"constraint","text":note}]
                    }),
                )],
                "tool_calls",
                true,
            )),
            answer("On peut commencer par le menu pour six."),
        ]).await;
        let (mut h, _broker) = Harness::with_question_broker(&provider);
        let session = if folderless {
            Journal::new(h.home.path(), "chat")
                .unwrap()
                .emit(
                    "meta",
                    json!({"model":"fixture","folderless":true,"cwd":null}),
                )
                .unwrap();
            let client = ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi);
            h.engine = Engine::folderless_chat(h.home.path(), "chat", client, "fixture").unwrap();
            "chat"
        } else {
            enable_test_spine(&mut h);
            "engine-test"
        };
        h.engine = h.engine.with_session_tools(true);
        h.engine.chat(task).await.unwrap();
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 2);
        let system = requests[0]["messages"][0]["content"].as_str().unwrap();
        assert!(system.contains("give only the requested text in the intended voice"));
        assert!(system.contains("missing personal detail only with a clear lead"));
        assert!(system.contains("Match the requested format, length and count exactly"));
        assert!(system.contains("answer directly without tools"));
        let tools = requests[0]["tools"].as_array().unwrap();
        let schema = |name| {
            tools
                .iter()
                .find(|t| t["function"]["name"] == name)
                .map(|t| &t["function"])
        };
        let plan = schema("update_plan").unwrap();
        let description = plan["description"].as_str().unwrap();
        assert!(description.contains("user's language"));
        assert!(description.contains("Skip for casual chat"));
        assert!(description.contains("requests to write a plan or list in the reply"));
        assert!(!plan.to_string().contains("project"));
        for field in ["notes", "add_notes"] {
            assert!(
                plan["parameters"]["properties"][field]["items"]["properties"]["text"]
                    ["description"]
                    .as_str()
                    .unwrap()
                    .contains("visible to the user")
            );
        }
        assert_eq!(schema("read").is_none(), folderless);
        assert_eq!(schema("ask").is_none(), folderless);
        if let Some(ask) = schema("ask") {
            assert!(ask["description"]
                .as_str()
                .unwrap()
                .contains("Check the conversation and relevant sources first"));
            assert!(!ask.to_string().contains("searched src/"));
        }
        let events = Journal::open_existing(h.home.path(), session)
            .unwrap()
            .read_all()
            .unwrap();
        assert_eq!(
            crate::tools::plan::project_plan_snapshot(&events).notes[0].text,
            note
        );
        let actions: Vec<_> = events
            .iter()
            .filter(|row| row.kind() == Some("action"))
            .collect();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].get("name"), Some(&json!("update_plan")));
    }
}

#[tokio::test]
async fn session_tools_are_lazy_journaled_and_survive_the_next_request() {
    for projected in [false, true] {
        let batch = |calls| Response::sse(tool_stream(calls, "tool_calls", true));
        let provider = ScriptedProvider::start(vec![
            batch(vec![
                tool("guide", "load_skill", json!({"name":"systems-debugging"})),
                tool(
                    "plan",
                    "update_plan",
                    json!({
                        "steps":[{"status":"active","text":"Measure the idle cost"}],
                        "notes":[{"kind":"finding","text":"Verified fixture boundary"}]
                    }),
                ),
            ]),
            batch(vec![tool(
                "change",
                "update_plan",
                json!({
                    "steps":[{"status":"done","text":"Measure the idle cost"}]
                }),
            )]),
            answer("Recorded."),
            answer("Next turn."),
        ])
        .await;
        let mut h = Harness::with_host(&provider, |host| Box::new(host.with_read_only_tools()));
        if projected {
            enable_test_spine(&mut h);
        }
        assert!(!h
            .engine
            .reasoning_request_options()
            .tools
            .iter()
            .any(|t| t.name == "update_plan"));
        h.engine = h.engine.with_session_tools(true);
        let (result, output) = h.run().await;
        result.unwrap();
        h.run().await.0.unwrap();
        let requests = provider.finish().await;
        let schemas = requests[0]["tools"].as_array().unwrap();
        for name in ["load_skill", "update_plan"] {
            assert_eq!(
                schemas
                    .iter()
                    .filter(|v| v["function"]["name"] == name)
                    .count(),
                1
            );
        }
        let guide = crate::SkillCatalog::builtins()
            .load("systems-debugging")
            .unwrap();
        let marker = guide.instructions.lines().next().unwrap();
        assert!(!requests[0].to_string().contains(marker));
        assert!(requests[1].to_string().contains(marker));
        assert!(
            requests[3]["messages"]
                .to_string()
                .contains("Verified fixture boundary"),
            "spine={projected}"
        );
        let snapshots: Vec<_> = output
            .iter()
            .filter_map(|e| match e {
                EngineEvent::PlanUpdated(v) => Some(v),
                _ => None,
            })
            .collect();
        assert_eq!(snapshots.len(), 2);
        assert_eq!(snapshots[1]["items"][0]["status"], "done");
        assert_eq!(
            snapshots[1]["notes"][0]["text"],
            "Verified fixture boundary"
        );
        let events = h.events();
        for (kind, count) in [("todo", 2), ("action", 3), ("tool_result", 3)] {
            assert_eq!(
                events.iter().filter(|e| e.kind() == Some(kind)).count(),
                count
            );
        }
        let restored = crate::tools::plan::project_plan_snapshot(&events);
        assert_eq!(restored.notes[0].text, "Verified fixture boundary");
    }
}

#[tokio::test]
async fn session_tools_without_a_folder_expose_no_local_skills_or_workspace_authority() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("bad", "update_plan", json!({})),
                tool(
                    "large",
                    "load_skill",
                    json!({"name":format!("{}systems-debugging", " ".repeat(130))}),
                ),
            ],
            "tool_calls",
            true,
        )),
        answer("Invalid plan."),
    ])
    .await;
    let mut h = Harness::new(&provider);
    h.engine.workspace_files = None;
    h.engine.tool_host = Box::new(RejectingToolHost);
    h.engine = h.engine.with_session_tools(true);
    let schemas = h.engine.reasoning_request_options();
    assert_eq!(
        schemas
            .tools
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["load_skill", "update_plan"]
    );
    let (result, output) = h.run().await;
    result.unwrap();
    assert_eq!(output.iter().filter(
        |e| matches!(e, EngineEvent::ToolResult(r) if r.status==ToolStatus::Rejected && !r.executed)
    ).count(), 2);
    assert!(!h.events().iter().any(|e| e.kind() == Some("todo")));
    assert_eq!(provider.finish().await.len(), 2);
}
