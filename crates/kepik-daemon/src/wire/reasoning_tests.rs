use super::*;
use kepik_core::provider::Usage;

fn row(fields: Value) -> JournalEvent {
    JournalEvent {
        fields: fields.as_object().unwrap().clone(),
    }
}

fn delta(id: &str, text: &str, summary: bool, elapsed_ms: u64) -> EngineEvent {
    EngineEvent::ReasoningDelta {
        request_id: id.into(),
        text: text.into(),
        summary,
        elapsed_ms,
    }
}

#[test]
fn live_reasoning_requires_both_text_and_request_identity() {
    let sequence = Mutex::new(BTreeMap::new());
    for event in [delta("", "x", false, 1), delta("r", "", true, 1)] {
        assert!(event_to_wire("s", event, &sequence, None).is_none());
    }
    let wire = event_to_wire("s", delta("r", " ", false, 0), &sequence, None).unwrap();
    assert_eq!(wire.event_n, Some(1));
    assert_eq!(
        wire.payload,
        json!({"summary":false,"reasoning":"raw","response_id":"r","text":" ","elapsed_ms":0})
    );
}

#[tokio::test]
async fn reasoning_spool_reopens_with_last_time_and_separate_requests_and_kinds() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let mut journal =
        Journal::create_session(root.path(), "s", workspace.path(), None, "m").unwrap();
    journal.emit("turn_start", json!({"turn_id":"t"})).unwrap();
    let mut spool = StreamSpooler::new(root.path(), "s");
    let sequence = Mutex::new(BTreeMap::new());
    for (id, text, summary, ms) in [
        ("one", "a", false, 0),
        ("one", "b", false, 1250),
        ("one", "c", true, 1370),
        ("two", "d", true, 0),
    ] {
        let mut frame =
            event_to_wire("s", delta(id, text, summary, ms), &sequence, Some("t")).unwrap();
        frame.payload["encrypted_content"] = json!("PRIVATE");
        spool.record(&frame);
        if text == "a" {
            for bad in [
                json!({"summary":false,"response_id":"one","text":"PRIVATE"}),
                json!({"summary":false,"reasoning":"raw","response_id":"one","text":{"signature":"PRIVATE"}}),
            ] {
                let mut unmarked = WireEvent::live("s", 99, "thinking", bad);
                unmarked.turn_id = Some("t".into());
                spool.record(&unmarked);
            }
        }
    }
    spool.finish().await;
    let reopened = Journal::open_existing(root.path(), "s").unwrap();
    let events = reopened.events();
    let spooled = events
        .iter()
        .filter(|e| e.kind() == Some("stream_thinking"))
        .collect::<Vec<_>>();
    let expected = [
        json!({"text":"ab","response_id":"one","summary":false,"reasoning":"raw","elapsed_ms":1250}),
        json!({"text":"c","response_id":"one","summary":true,"elapsed_ms":1370}),
        json!({"text":"d","response_id":"two","summary":true,"elapsed_ms":0}),
    ];
    let tail = durable_live_tail("s", events, &BTreeSet::new());
    let replay = journal_replay("s", events.iter().cloned(), None, &BTreeSet::new(), false);
    assert_eq!(spooled.len(), 3);
    assert_eq!(tail.len(), 3);
    for (i, expected) in expected.iter().enumerate() {
        assert_eq!(spooled[i].get("payload"), Some(expected));
        assert_eq!(&tail[i].payload, expected);
        assert_eq!(tail[i].turn_id.as_deref(), Some("t"));
        assert_eq!(tail[i].event_n, Some(i as u64 + 2));
        assert_eq!(tail[i].journal_n, spooled[i].n());
        assert!(replay.contains(&tail[i]));
    }
    let suffix = journal_replay(
        "s",
        events.iter().cloned(),
        spooled[1].n(),
        &BTreeSet::new(),
        true,
    );
    assert_eq!(suffix.len(), 1);
    let mut last = tail[2].clone();
    last.payload["replayed"] = true.into();
    assert_eq!(suffix[0], last);
}

#[test]
fn replay_requires_exact_markers_and_typed_display_fields() {
    let stream = |payload: Value| {
        row(json!({
            "kind":"stream_thinking","event":"thinking","n":2,"event_n":7,
            "payload":payload,"signature":"PRIVATE"
        }))
    };
    let mut payload = json!({
        "text":"delta","response_id":"r","summary":false,"reasoning":"raw",
        "elapsed_ms":{"signature":"PRIVATE"},"signature":"PRIVATE",
        "reasoning_details":[{"data":"PRIVATE"}],"encrypted_content":"PRIVATE",
        "event":"PRIVATE","turn_id":"PRIVATE","extra":"PRIVATE"
    });
    for (key, bad) in [
        ("summary", Value::Null),
        ("summary", json!("false")),
        ("summary", json!(0)),
        ("reasoning", json!("RAW")),
        ("reasoning", json!(true)),
        ("reasoning", Value::Null),
        ("response_id", json!("")),
        ("response_id", json!({"id":"r"})),
        ("text", json!("")),
        ("text", json!(["x"])),
    ] {
        let mut invalid = payload.clone();
        invalid[key] = bad;
        assert!(public_reasoning("s", &stream(invalid)).is_none(), "{key}");
    }
    let mut invalid = stream(payload.clone());
    invalid.fields.insert("event".into(), json!("text"));
    assert!(public_reasoning("s", &invalid).is_none());
    let frame = public_reasoning("s", &stream(payload.clone())).unwrap();
    assert_eq!(
        frame.payload,
        json!({"text":"delta","response_id":"r","summary":false,"reasoning":"raw"})
    );
    payload["summary"] = true.into();
    payload["elapsed_ms"] = json!(-1);
    let frame = public_reasoning("s", &stream(payload)).unwrap();
    assert_eq!(
        frame.payload,
        json!({"text":"delta","response_id":"r","summary":true})
    );
}

#[test]
fn plain_assistant_extensions_survive_without_opening_provider_rows() {
    let mut fields = json!({
        "kind":"assistant","n":1,"text":"Answer","turn_id":"t","annotation":"saved",
        "session":"bad","nested":{"signature":"bad"}
    });
    let project = |value| {
        journal_replay("s", [row(value)], None, &BTreeSet::new(), true)
            .pop()
            .unwrap()
            .payload
    };
    assert_eq!(
        project(fields.clone()),
        json!({
            "text":"Answer","turn_id":"t","annotation":"saved","replayed":true
        })
    );
    for key in [
        "thinking",
        "thoughtSignature",
        "signature",
        "reasoning_content",
        "encrypted_content",
        "raw",
        "opaque",
        "data",
        "analysis",
        "provider_artifacts",
        "redacted",
        "reasoning_details",
    ] {
        fields[key] = "PRIVATE".into();
        assert_eq!(
            project(fields.clone()),
            json!({"text":"Answer","turn_id":"t","replayed":true}),
            "{key}"
        );
        fields.as_object_mut().unwrap().remove(key);
    }
}

#[test]
fn terminal_metadata_and_assistant_rows_exclude_private_provider_fields() {
    let sequence = Mutex::new(BTreeMap::new());
    let finish = json!({"finish_reason":"stop","delta":{"reasoning_details":"PRIVATE"},"signature":"PRIVATE","status":{"raw":"PRIVATE"}});
    let usage = Usage {
        prompt_tokens: Some(1),
        completion_tokens: Some(2),
        total_tokens: Some(3),
        raw: json!({"encrypted_content":"PRIVATE"}),
    };
    let project = |e| {
        event_to_wire("s", EngineEvent::Provider(e), &sequence, None)
            .unwrap()
            .payload
    };
    let counts = json!({"prompt_tokens":1,"completion_tokens":2,"total_tokens":3});
    assert_eq!(project(ProviderEvent::Usage(usage.clone())), counts);
    assert_eq!(
        project(ProviderEvent::FinishMetadata(finish.clone())),
        json!({"value":{"finish_reason":"stop"}})
    );
    let assistant = row(json!({
        "kind":"assistant","n":1,"text":"Answer","request_id":"r","turn_id":"t",
        "provider_artifacts":[{"encrypted_content":"PRIVATE"}],"thinking":"PRIVATE",
        "thinking_signature":"PRIVATE","reasoning_details":"PRIVATE","future":"PRIVATE",
        "usage":usage,"finish_metadata":finish,"interrupted":{"signature":"PRIVATE"},
        "tool_calls":[{"id":"c","name":"read","signature":"PRIVATE"},"PRIVATE"]
    }));
    let artifact = row(json!({"kind":"artifact","n":2,"encrypted_content":"PRIVATE"}));
    let frames = journal_replay("s", [assistant, artifact], None, &BTreeSet::new(), false);
    assert_eq!(frames.len(), 1);
    assert_eq!(
        frames[0].payload,
        json!({
            "text":"Answer","request_id":"r","turn_id":"t","usage":counts,
            "finish_metadata":{"finish_reason":"stop"},"tool_calls":[{"id":"c","name":"read"}]
        })
    );
}

#[test]
fn flattened_payloads_cannot_relabel_another_event_as_reasoning() {
    let rows = [
        row(json!({"n":1,"kind":"turn_start","event":"thinking"})),
        row(
            json!({"n":2,"kind":"stream_text","event":"text","payload":{"event":"thinking","text":"x"}}),
        ),
    ];
    let replay = journal_replay("s", rows.clone(), None, &BTreeSet::new(), false);
    assert_eq!(replay[0].clone().into_value()["event"], "turn_start");
    let tail = durable_live_tail("s", &rows, &BTreeSet::new());
    assert_eq!(tail[0].clone().into_value()["event"], "text");
    let project = |kind| {
        event_to_wire(
            "s",
            EngineEvent::DeepThink(kepik_core::engine_event::DeepThinkEvent::from_payload(
                json!({"kind":kind,"event":"thinking"}),
            )),
            &Mutex::new(BTreeMap::new()),
            None,
        )
    };
    assert!(project("thinking").is_none());
    assert_eq!(
        project("dt_phase").unwrap().into_value()["event"],
        "dt_phase"
    );
}
