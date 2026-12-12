//! M6 lane 7 — engine tool-batch integration.
//!
//! These tests pin the ENGINE side of the M6 contract only:
//!
//! - the advertised schemas come from the canonical builtin registry, never
//!   from an engine-local copy (no advertisement/validation/dispatch drift);
//! - an unavailable or effectful descriptor is never advertised while the M6
//!   gate is open;
//! - the batch path is ordered gate (action) -> execute -> receipt
//!   (tool_result), with exactly one terminal result per call;
//! - a cancellation aborts the remaining siblings, each with exactly one
//!   truthful not-executed receipt and no dispatch;
//! - a provider continuation never retries an uncertain effect.
//!
//! The daemon, the tool runtime and the receipt ledger are NOT touched here:
//! this lane observes them through the public engine seam only.

use super::*;
use crate::engine::tests::{Response, ScriptedProvider};
use crate::journal::{Journal, JournalEvent};
use crate::provider::{ProviderClient, ProviderProtocol, ToolCall};
use crate::tools::{
    ToolCallEnvelope, ToolDescriptor, ToolEffect, ToolErrorKind, ToolHost, ToolResult, ToolStatus,
};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::{tempdir, TempDir};
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(5);
const SESSION: &str = "engine-m6";

// ---- provider fixtures -------------------------------------------------------

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn tool(id: &str, name: &str, arguments: Value) -> Value {
    json!({"id": id, "function": {"name": name, "arguments": arguments.to_string()}})
}

fn tool_stream(calls: Vec<Value>) -> String {
    let mut body = String::new();
    for (index, call) in calls.iter().enumerate() {
        let mut call = call.clone();
        call["index"] = json!(index);
        body += &frame(json!({"choices": [{"delta": {"tool_calls": [call]}}]}));
    }
    body + &frame(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}))
        + "data: [DONE]\n\n"
}

fn answer(text: &str) -> Response {
    Response::sse(
        frame(json!({"choices": [{"delta": {"content": text}}]}))
            + &frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}))
            + "data: [DONE]\n\n",
    )
}

/// A provider-side failure frame. The engine classifies it as a retryable
/// server-class fault, which is exactly the case the effect guard must refuse
/// once a tool has run.
fn provider_failure(message: &str) -> Response {
    Response::sse(format!(
        "data: {}\n\n",
        json!({"error": {"message": message}})
    ))
}

// ---- recording tool host -----------------------------------------------------

/// A deterministic, receipt-free host: the engine owns the journal rows, so
/// the batch ordering is observable in the journal itself.
struct RecordingHost {
    /// Ids of the calls the host actually dispatched, in dispatch order.
    dispatched: Arc<Mutex<Vec<String>>>,
    /// The cancellation this host may fire from inside a dispatch.
    cancellation: TurnCancellation,
    /// Fire the hard cancel right after this dispatch index (0-based).
    cancel_after_dispatch: Option<usize>,
    /// Return an UNCERTAIN receipt for effectful tools.
    uncertain_effects: bool,
    /// Advertise the exact-name `read` boundary.
    advertises_read: bool,
}

impl RecordingHost {
    fn new(cancellation: TurnCancellation) -> Self {
        Self {
            dispatched: Arc::new(Mutex::new(Vec::new())),
            cancellation,
            cancel_after_dispatch: None,
            uncertain_effects: false,
            advertises_read: false,
        }
    }
}

impl ToolHost for RecordingHost {
    fn advertises_read(&self) -> bool {
        self.advertises_read
    }

    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> Pin<Box<dyn Future<Output = ToolResult> + Send + 'a>> {
        Box::pin(async move {
            let index = {
                let mut dispatched = self.dispatched.lock().expect("dispatch log poisoned");
                dispatched.push(call.id.clone());
                dispatched.len() - 1
            };
            if self.cancel_after_dispatch == Some(index) {
                self.cancellation.request_now();
            }
            let envelope = ToolCallEnvelope::from_provider(call, SESSION);
            if self.uncertain_effects && call.name != "read" {
                let mut result = ToolResult::new(
                    &envelope,
                    ToolStatus::Uncertain,
                    true,
                    "effect outcome is unknown".into(),
                );
                result.error_kind = Some(ToolErrorKind::Uncertain);
                result
            } else {
                ToolResult::new(
                    &envelope,
                    ToolStatus::Succeeded,
                    true,
                    format!("observed {}", call.name),
                )
            }
        })
    }
}

// ---- harness -----------------------------------------------------------------

struct Harness {
    engine: Engine,
    home: TempDir,
    /// Kept alive so the journal home is not the only directory holder.
    _workspace: TempDir,
}

impl Harness {
    fn new(provider: &ScriptedProvider, host: Box<dyn ToolHost>) -> Self {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let journal = Journal::new(home.path(), SESSION).unwrap();
        let engine = Engine::with_parts(
            journal,
            FsTool::new(workspace.path()).unwrap(),
            ProviderClient::with_protocol(provider.url(), "", ProviderProtocol::OpenAi),
            host,
            "test-model",
        );
        Self {
            engine,
            home,
            _workspace: workspace,
        }
    }

    async fn run(&mut self) -> Result<(), EngineError> {
        timeout(DEADLINE, self.engine.chat_events("inspect", |_| {}))
            .await
            .expect("engine turn deadline")
    }

    async fn run_cancellable(
        &mut self,
        cancellation: &TurnCancellation,
    ) -> Result<(), EngineError> {
        timeout(
            DEADLINE,
            self.engine
                .chat_events_cancellable("inspect", cancellation, |_| {}),
        )
        .await
        .expect("engine turn deadline")
    }

    fn events(&self) -> Vec<JournalEvent> {
        Journal::open_existing(self.home.path(), SESSION)
            .unwrap()
            .read_all()
            .unwrap()
    }
}

fn kinds(events: &[JournalEvent]) -> Vec<String> {
    events
        .iter()
        .map(|event| event.kind().unwrap().to_owned())
        .collect::<Vec<_>>()
}

fn tool_call_ids(events: &[JournalEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|event| event.kind() == Some("action"))
        .map(|event| event.get("call_id").unwrap().as_str().unwrap().to_owned())
        .collect()
}

fn receipt_ids(events: &[JournalEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|event| event.kind() == Some("tool_result"))
        .map(|event| event.get("call_id").unwrap().as_str().unwrap().to_owned())
        .collect()
}

// ---- 1. schema parity --------------------------------------------------------

#[tokio::test]
async fn advertised_read_schema_is_the_canonical_registry_schema() {
    // The wire schema the provider receives must be the registry's schema,
    // byte for byte: an engine-local copy is exactly what drifted before.
    let provider = ScriptedProvider::start(vec![answer("done")]).await;
    let cancellation = TurnCancellation::default();
    let mut host = RecordingHost::new(cancellation);
    host.advertises_read = true;
    let mut harness = Harness::new(&provider, Box::new(host));
    harness.run().await.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 1);

    let canonical = crate::tools::registry::read_tool_schema();
    let advertised = requests[0]["tools"].as_array().expect("tools array");
    // Slice 1.1: the read-only discovery family rides with `read`, so the
    // provider sees four tools; `read` keeps the canonical registry schema.
    assert_eq!(advertised.len(), 4);
    let read_entry = advertised
        .iter()
        .find(|tool| tool["function"]["name"] == canonical.name)
        .expect("read is advertised");
    assert_eq!(read_entry["function"]["name"], canonical.name);
    assert_eq!(read_entry["function"]["description"], canonical.description);
    assert_eq!(read_entry["function"]["parameters"], canonical.input_schema);
    assert_eq!(
        read_entry["function"]["parameters"]["properties"]["limit"]["maximum"],
        20_000
    );
    assert_eq!(
        read_entry["function"]["parameters"]["additionalProperties"],
        false
    );

    // The engine advertises exactly the registry selection: the canonical
    // read schema plus the read-only discovery family (slice 1.1).
    {
        let mut advertised = advertised_tool_schemas(true);
        advertised.retain(|schema| schema.name == "read");
        assert_eq!(advertised, vec![canonical]);
    }
    // And the registry validation agrees with what was advertised: the bounds
    // and the closed object are enforced by the same schema.
    assert!(crate::tools::registry::validate_builtin_arguments(
        "read",
        &json!({"path": "a.txt", "limit": 20_000})
    )
    .is_ok());
    assert!(crate::tools::registry::validate_builtin_arguments(
        "read",
        &json!({"path": "a.txt", "limit": 20_001})
    )
    .is_err());
    assert!(crate::tools::registry::validate_builtin_arguments(
        "read",
        &json!({"path": "a.txt", "surprise": true})
    )
    .is_err());
}

#[tokio::test]
async fn a_host_without_the_read_boundary_advertises_no_tool() {
    let provider = ScriptedProvider::start(vec![answer("done")]).await;
    let cancellation = TurnCancellation::default();
    let host = RecordingHost::new(cancellation);
    let mut harness = Harness::new(&provider, Box::new(host));
    harness.run().await.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 1);
    assert!(requests[0].get("tools").is_none());
    assert!(advertised_tool_schemas(false).is_empty());
}

// ---- 2. the advertisement guard ---------------------------------------------

fn descriptor(name: &str, effect: ToolEffect, available: bool) -> ToolDescriptor {
    ToolDescriptor {
        name: name.into(),
        description: format!("{name} descriptor"),
        // A distinct marker per descriptor lets the test prove WHICH
        // descriptor survived the selection.
        input_schema: json!({
            "type": "object",
            "marker": format!("{name}:{effect:?}:{available}"),
        }),
        output_schema: json!({"type": "object"}),
        effect,
        available,
        approval_required: effect.is_effectful(),
        reason: (!available).then(|| "M6 tool security gate is not complete".into()),
    }
}

#[test]
fn unavailable_and_effectful_descriptors_are_never_advertised() {
    // Synthetic descriptors: an unavailable read, an available read, an
    // available EFFECTFUL read, and an unavailable effectful write.
    let expected = descriptor("read", ToolEffect::ReadOnly, true);
    let descriptors = vec![
        descriptor("read", ToolEffect::ReadOnly, false),
        expected.clone(),
        descriptor("read", ToolEffect::WorkspaceMutation, true),
        descriptor("write", ToolEffect::WorkspaceMutation, false),
        descriptor("exec", ToolEffect::Process, true),
    ];
    assert_eq!(
        select_advertised_tool_schemas(true, descriptors),
        vec![expected.provider_schema()]
    );
}

#[test]
fn the_registry_selection_advertises_only_the_available_read_only_descriptor() {
    // The live registry, in both gate states: only the read-only, available
    // descriptors may ever reach a provider — `read` plus the discovery
    // family (slice 1.1); every effectful or unavailable descriptor stays
    // off the wire.
    for requested in [false, true] {
        let advertised = select_advertised_tool_schemas(
            true,
            crate::tools::registry::builtin_descriptors(requested),
        );
        let mut names: Vec<&str> = advertised
            .iter()
            .map(|schema| schema.name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["glob", "grep", "list_dir", "read"]);
        for descriptor in crate::tools::registry::builtin_descriptors(requested) {
            if !descriptor.available || descriptor.effect.is_effectful() {
                assert!(
                    !advertised
                        .iter()
                        .any(|schema| schema.name == descriptor.name),
                    "{} must not be advertised",
                    descriptor.name
                );
            }
        }
    }
}

// ---- 3. batch ordering: gate -> execute -> receipt ----------------------------

#[tokio::test]
async fn batch_orders_gate_execute_receipt_with_one_terminal_result_per_call() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(vec![
            tool("call-a", "read", json!({"path": "a.txt"})),
            tool("call-b", "read", json!({"path": "b.txt"})),
        ])),
        answer("both read"),
    ])
    .await;
    let cancellation = TurnCancellation::default();
    let host = RecordingHost::new(cancellation);
    let dispatched = host.dispatched.clone();
    let mut harness = Harness::new(&provider, Box::new(host));
    harness.run().await.unwrap();
    let events = harness.events();

    // gate (action) -> execute -> receipt (tool_result), once per call. The
    // provider rows are filtered out: this test pins the tool batch order,
    // not the whole journal vocabulary.
    let batch_kinds = events
        .iter()
        .filter(|event| matches!(event.kind(), Some("action") | Some("tool_result")))
        .map(|event| event.kind().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        batch_kinds,
        vec!["action", "tool_result", "action", "tool_result"]
    );
    let actions = tool_call_ids(&events);
    let receipts = receipt_ids(&events);
    assert_eq!(actions.len(), 2);
    assert_eq!(receipts, actions, "one receipt per gated call, same order");
    assert_eq!(
        *dispatched.lock().expect("dispatch log poisoned"),
        actions,
        "each gated call is executed exactly once, in batch order"
    );

    // The batch assistant (the durable batch boundary) precedes every gate,
    // and the final answer follows the last receipt.
    let batch_assistant = events
        .iter()
        .position(|event| event.kind() == Some("assistant") && event.get("tool_calls").is_some())
        .expect("batch assistant row");
    let first_action = events
        .iter()
        .position(|event| event.kind() == Some("action"))
        .expect("action row");
    let last_receipt = events
        .iter()
        .rposition(|event| event.kind() == Some("tool_result"))
        .expect("receipt row");
    let final_assistant = events
        .iter()
        .rposition(|event| event.kind() == Some("assistant"))
        .expect("final assistant row");
    assert!(batch_assistant < first_action);
    assert!(last_receipt < final_assistant);

    for call_id in &actions {
        let action_index = events
            .iter()
            .position(|event| {
                event.kind() == Some("action") && event.get("call_id") == Some(&json!(call_id))
            })
            .expect("action row");
        let receipt_index = events
            .iter()
            .position(|event| {
                event.kind() == Some("tool_result") && event.get("call_id") == Some(&json!(call_id))
            })
            .expect("receipt row");
        assert!(
            action_index < receipt_index,
            "the gate must be durable before the receipt"
        );
    }

    // Exactly one terminal result per call, and no duplicated receipt.
    for event in events
        .iter()
        .filter(|event| event.kind() == Some("tool_result"))
    {
        assert_eq!(event.get("status"), Some(&json!("succeeded")));
        assert_eq!(event.get("executed"), Some(&json!(true)));
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("tool_result"))
            .count(),
        2
    );

    // The dispatch order matches the batch order.
    let assistant = events
        .iter()
        .find(|event| event.kind() == Some("assistant"))
        .unwrap();
    let batch_ids = assistant
        .get("tool_calls")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|call| call.get("id").unwrap().as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(batch_ids, actions);
}

// ---- 4. sibling abort on cancellation ----------------------------------------

#[tokio::test]
async fn cancellation_aborts_siblings_with_one_not_executed_receipt_each() {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(vec![
        tool("call-a", "read", json!({"path": "a.txt"})),
        tool("call-b", "read", json!({"path": "b.txt"})),
        tool("call-c", "read", json!({"path": "c.txt"})),
    ]))])
    .await;
    let cancellation = TurnCancellation::default();
    let mut host = RecordingHost::new(cancellation.clone());
    // The first dispatch fires the hard cancel: the running call keeps its
    // truthful receipt, the siblings must never start.
    host.cancel_after_dispatch = Some(0);
    let dispatched = host.dispatched.clone();
    let mut harness = Harness::new(&provider, Box::new(host));
    harness.run_cancellable(&cancellation).await.unwrap();
    let events = harness.events();

    assert_eq!(
        dispatched.lock().expect("dispatch log poisoned").len(),
        1,
        "no sibling may be dispatched after the cancellation"
    );

    let actions = tool_call_ids(&events);
    let receipts = receipt_ids(&events);
    assert_eq!(actions.len(), 1, "only the executed call is gated");
    assert_eq!(
        receipts.len(),
        3,
        "every call in the batch gets one receipt"
    );
    assert_eq!(receipts[0], actions[0]);
    for receipt in receipts.iter().skip(1) {
        assert!(
            !actions.contains(receipt),
            "an aborted sibling must not carry an action row"
        );
    }

    let statuses = events
        .iter()
        .filter(|event| event.kind() == Some("tool_result"))
        .map(|event| {
            (
                event.get("status").unwrap().clone(),
                event.get("executed").unwrap().clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(statuses[0], (json!("succeeded"), json!(true)));
    for status in statuses.iter().skip(1) {
        assert_eq!(status, &(json!("not_executed"), json!(false)));
    }
    assert_eq!(
        events.last().unwrap().get("reason"),
        Some(&json!("interrupted"))
    );
}

// ---- 5. an uncertain effect is never retried ---------------------------------

#[tokio::test]
async fn provider_continuation_never_retries_an_uncertain_effect() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(vec![tool(
            "call-uncertain",
            "edit",
            json!({"path": "a.txt", "old_str": "old", "new_str": "new"}),
        )])),
        provider_failure("continuation failed"),
    ])
    .await;
    let cancellation = TurnCancellation::default();
    let mut host = RecordingHost::new(cancellation);
    host.uncertain_effects = true;
    let dispatched = host.dispatched.clone();
    let mut harness = Harness::new(&provider, Box::new(host));
    assert!(harness.run().await.is_err(), "the turn must fail");

    // Exactly one dispatch: the uncertain effect is never re-issued.
    assert_eq!(dispatched.lock().expect("dispatch log poisoned").len(), 1);
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2, "one tool request, one continuation");

    let events = harness.events();
    assert!(
        !kinds(&events).iter().any(|kind| kind == "retry"),
        "an uncertain effect must not be retried: {:?}",
        kinds(&events)
    );
    let receipts = events
        .iter()
        .filter(|event| event.kind() == Some("tool_result"))
        .collect::<Vec<_>>();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].get("status"), Some(&json!("uncertain")));
    assert_eq!(receipts[0].get("executed"), Some(&json!(true)));
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("provider_request"))
            .count(),
        2,
        "the continuation is issued once and never repeated"
    );
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("error")));
}
