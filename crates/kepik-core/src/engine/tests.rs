use super::*;
use crate::journal::JournalEvent;
use crate::provider::ProviderProtocol;
use crate::steering::{
    ClaimGrant, SeamClaimRequest, SteeringClaimPort, SteeringDelivery, SteeringItem, SteeringQueue,
};
use crate::tools::{ApprovalDecision, ToolStatus};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::{tempdir, TempDir};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;

mod compaction_loop;
mod continuations;
mod continuity;
mod session_tools;

const DEADLINE: Duration = Duration::from_secs(20);

// Exercise a real connect error before any request can be sent. A refused
// connection to a closed port takes about two seconds per attempt on Windows.
// Port zero fails immediately and leaves the five-second trace deadlines intact.
pub(super) const FAILED_CONNECT_ENDPOINT: &str = if cfg!(windows) {
    "http://127.0.0.1:0"
} else {
    "http://127.0.0.1:1"
};

pub(super) struct Response {
    status: u16,
    body: String,
    pause_after_first_event: Option<Duration>,
    pause_after_events: usize,
    pub(super) extra_headers: &'static str,
}

impl Response {
    pub(super) fn sse(body: String) -> Self {
        Self {
            status: 200,
            body,
            pause_after_first_event: None,
            pause_after_events: 1,
            extra_headers: "",
        }
    }

    pub(super) fn http_error(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            pause_after_first_event: None,
            pause_after_events: 1,
            extra_headers: "",
        }
    }

    /// Pause once `count` complete SSE events have been written, then stream
    /// the rest. Generalizes `pause_after_first_event` (count = 1) so a cancel
    /// fixture can deliver every fact frame before the pause window.
    pub(super) fn pause_after_events(mut self, count: usize, duration: Duration) -> Self {
        self.pause_after_first_event = Some(duration);
        self.pause_after_events = count;
        self
    }

    fn pause_after_first_event(mut self, duration: Duration) -> Self {
        self.pause_after_first_event = Some(duration);
        self
    }
}

// Real HTTP, bounded waits, parsed request bodies, and observed server-task
// failures. Each response uses a fresh socket because it advertises close.
pub(super) struct ScriptedProvider {
    url: String,
    task: Option<JoinHandle<Vec<Value>>>,
    paused: Arc<tokio::sync::Notify>,
}

impl ScriptedProvider {
    pub(super) async fn start(responses: Vec<Response>) -> Self {
        Self::expect_accounts(responses, Vec::new()).await
    }

    async fn expect_accounts(responses: Vec<Response>, accounts: Vec<u32>) -> Self {
        assert!(accounts.is_empty() || accounts.len() == responses.len());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let paused = Arc::new(tokio::sync::Notify::new());
        let signal = paused.clone();
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            'responses: for response in responses {
                // A turn may legitimately stop before every scripted response
                // is consumed (for example the idle-stall guard ends a repeating
                // cycle early). That is the behaviour under test, so an unused
                // script is not a fixture failure: stop serving and let the test
                // assert on what was requested.
                let Ok(Ok((mut socket, _))) = timeout(DEADLINE, listener.accept()).await else {
                    break 'responses;
                };
                requests.push(
                    timeout(
                        DEADLINE,
                        read_request_as(&mut socket, accounts.get(requests.len()).copied()),
                    )
                    .await
                    .expect("request body deadline"),
                );
                let headers = format!(
                    "HTTP/1.1 {} Fixture\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n",
                    response.status, response.body.len(), response.extra_headers
                );
                if socket.write_all(headers.as_bytes()).await.is_err() {
                    continue;
                }
                if let Some(pause) = response.pause_after_first_event {
                    let mut search_from = 0;
                    for _ in 0..response.pause_after_events {
                        let Some(offset) = response.body[search_from..].find("\n\n") else {
                            panic!("paused SSE fixture has too few complete events");
                        };
                        search_from += offset + 2;
                    }
                    let (first, rest) = response.body.split_at(search_from);
                    if socket.write_all(first.as_bytes()).await.is_err() {
                        continue;
                    }
                    signal.notify_one();
                    tokio::time::sleep(pause).await;
                    for chunk in rest.as_bytes().chunks(17) {
                        if socket.write_all(chunk).await.is_err() {
                            continue 'responses;
                        }
                    }
                } else {
                    // Split independently of JSON/SSE/UTF-8 boundaries.
                    for chunk in response.body.as_bytes().chunks(17) {
                        if socket.write_all(chunk).await.is_err() {
                            continue 'responses;
                        }
                    }
                }
                let _ = socket.shutdown().await;
            }
            requests
        });
        Self {
            url,
            task: Some(task),
            paused,
        }
    }

    pub(super) async fn wait_for_stream_pause(&self) {
        timeout(DEADLINE, self.paused.notified())
            .await
            .expect("fixture did not reach the paused stream");
    }

    pub(super) async fn finish(mut self) -> Vec<Value> {
        timeout(DEADLINE, self.task.as_mut().unwrap())
            .await
            .expect("fixture completion deadline")
            .expect("provider fixture failed")
    }

    /// H1 `tests_phase` needs the loopback URL for hand-built engines (the
    /// budget / cancel-after-batch / approval-denied fixtures construct the
    /// engine directly instead of through the shared `Harness`).
    pub(super) fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for ScriptedProvider {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

pub(super) async fn read_request(socket: &mut TcpStream) -> Value {
    read_request_as(socket, None).await
}

async fn read_request_as(socket: &mut TcpStream, number: Option<u32>) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0, "closed before a complete request");
        bytes.extend_from_slice(&chunk[..read]);
        assert!(bytes.len() <= 1024 * 1024, "fixture request exceeded bound");
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let end = end + 4;
            let headers = std::str::from_utf8(&bytes[..end]).unwrap();
            if let Some(number) = number {
                let (header, expected) = if headers.starts_with("POST /v1/messages ") {
                    ("x-api-key", format!("synthetic-account-{number}"))
                } else {
                    (
                        "authorization",
                        format!("Bearer synthetic-account-{number}"),
                    )
                };
                let mut auth = headers.lines().filter_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case(header).then(|| value.trim())
                });
                assert!(
                    auth.next() == Some(&expected) && auth.next().is_none(),
                    "wrong local fixture account for request"
                );
            }
            assert!(
                headers.starts_with("POST /v1/chat/completions HTTP/1.1")
                    || headers.starts_with("POST /v1/responses HTTP/1.1")
                    || headers.starts_with("POST /v1/messages HTTP/1.1")
                    || (headers.starts_with("POST /v1beta/models/")
                        && headers.contains(":streamGenerateContent?alt=sse HTTP/1.1")),
                "unexpected provider fixture route"
            );
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .expect("Content-Length required by fixture");
            if bytes.len() >= end + length {
                return serde_json::from_slice(&bytes[end..end + length]).unwrap();
            }
        }
    }
}

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn tool(id: &str, name: &str, arguments: Value) -> Value {
    json!({"id": id, "function": {"name": name, "arguments": arguments.to_string()}})
}

fn tool_stream(mut calls: Vec<Value>, reason: &str, done: bool) -> String {
    for (index, call) in calls.iter_mut().enumerate() {
        call["index"] = json!(index);
    }
    let mut body = frame(json!({"choices": [{"delta": {"tool_calls": calls}}]}));
    body += &frame(json!({"choices": [{"delta": {}, "finish_reason": reason}]}));
    if done {
        body += "data: [DONE]\n\n";
    }
    body
}

/// One provider response carrying visible text followed by a finalized tool
/// batch, so the batch assistant event commits that text durably.
fn text_tool_stream(text: &str, calls: Vec<Value>) -> String {
    frame(json!({"choices": [{"delta": {"content": text}}]}))
        + &tool_stream(calls, "tool_calls", true)
}

/// Forwards every receipt-owning operation to a real `RuntimeToolHost`, but
/// fires a hard cancel from `prewarm_read_batch` — the engine calls it right
/// after the tool batch is durable and before call 0 dispatches (contract B1).
struct NowAfterDurableBatch {
    inner: RuntimeToolHost,
    cancellation: TurnCancellation,
}

impl ToolHost for NowAfterDurableBatch {
    fn owns_receipts(&self) -> bool {
        self.inner.owns_receipts()
    }

    fn may_execute(&self) -> bool {
        self.inner.may_execute()
    }

    fn prewarm_read_batch(&self, calls: &[crate::provider::ToolCall]) {
        self.cancellation.request_now();
        self.inner.prewarm_read_batch(calls);
    }

    fn record_not_executed(
        &self,
        call: &crate::provider::ToolCall,
        reason: &str,
    ) -> std::io::Result<crate::tools::ToolResult> {
        self.inner.record_not_executed(call, reason)
    }

    fn execute<'a>(
        &'a self,
        call: &'a crate::provider::ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>>
    {
        self.inner.execute(call)
    }

    fn execute_cancellable<'a>(
        &'a self,
        call: &'a crate::provider::ToolCall,
        cancellation: &'a TurnCancellation,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>>
    {
        self.inner.execute_cancellable(call, cancellation)
    }
}

pub(super) fn answer(text: &str) -> Response {
    Response::sse(format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": text}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    ))
}

pub(super) struct Harness {
    pub(super) engine: Engine,
    pub(super) approvals: crate::tools::ApprovalBroker,
    pub(super) workspace: TempDir,
    home: TempDir,
}

impl Harness {
    pub(super) fn new(provider: &ScriptedProvider) -> Self {
        Self::with_protocol(provider, ProviderProtocol::OpenAi)
    }

    pub(super) fn with_protocol(provider: &ScriptedProvider, protocol: ProviderProtocol) -> Self {
        Self::with_host_and_protocol(provider, protocol, |host| Box::new(host))
    }

    /// Harness with an explicit model id, for capability-binding tests that
    /// need a real verified (or deliberately unknown) model rather than the
    /// default placeholder.
    pub(super) fn with_model_and_protocol(
        provider: &ScriptedProvider,
        protocol: ProviderProtocol,
        model: &str,
    ) -> Self {
        Self::with_host_model_and_protocol(provider, protocol, model, |host| Box::new(host))
    }

    fn with_host(
        provider: &ScriptedProvider,
        wrap: impl FnOnce(RuntimeToolHost) -> Box<dyn ToolHost>,
    ) -> Self {
        Self::with_host_and_protocol(provider, ProviderProtocol::OpenAi, wrap)
    }

    fn with_host_and_protocol(
        provider: &ScriptedProvider,
        protocol: ProviderProtocol,
        wrap: impl FnOnce(RuntimeToolHost) -> Box<dyn ToolHost>,
    ) -> Self {
        Self::with_host_model_and_protocol(provider, protocol, "test-model", wrap)
    }

    pub(super) fn with_host_model_and_protocol(
        provider: &ScriptedProvider,
        protocol: ProviderProtocol,
        model: &str,
        wrap: impl FnOnce(RuntimeToolHost) -> Box<dyn ToolHost>,
    ) -> Self {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let journal = Journal::new(home.path(), "engine-test").unwrap();
        let host_journal = Arc::new(Mutex::new(
            Journal::new(home.path(), "engine-test").unwrap(),
        ));
        let host = RuntimeToolHost::new(host_journal, workspace.path(), "engine-test")
            .unwrap()
            .with_approval_timeout(DEADLINE);
        let approvals = host.approvals();
        let engine = Engine::with_parts(
            journal,
            FsTool::new(workspace.path()).unwrap(),
            ProviderClient::with_protocol(&provider.url, "", protocol),
            wrap(host),
            model,
        );
        Self {
            engine,
            approvals,
            workspace,
            home,
        }
    }

    /// Harness whose read-only host holds a clarification broker, so the
    /// engine advertises and executes `ask`. The broker is returned so the
    /// test can answer while the turn is waiting.
    pub(super) fn with_question_broker(
        provider: &ScriptedProvider,
    ) -> (Self, crate::tools::QuestionBroker) {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let journal = Journal::new(home.path(), "engine-test").unwrap();
        let host_journal = Arc::new(Mutex::new(
            Journal::new(home.path(), "engine-test").unwrap(),
        ));
        let broker = crate::tools::QuestionBroker::new(
            host_journal.clone(),
            Some("engine-test".into()),
            crate::tools::question::always_attended(),
        );
        let host = RuntimeToolHost::new(host_journal, workspace.path(), "engine-test")
            .unwrap()
            .with_approval_timeout(DEADLINE)
            .with_read_only_tools()
            .with_question_broker(broker.clone());
        let approvals = host.approvals();
        let engine = Engine::with_parts(
            journal,
            FsTool::new(workspace.path()).unwrap(),
            ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi),
            Box::new(host),
            "test-model",
        );
        (
            Self {
                engine,
                approvals,
                workspace,
                home,
            },
            broker,
        )
    }

    pub(super) async fn run(&mut self) -> (Result<(), String>, Vec<EngineEvent>) {
        let mut output = Vec::new();
        let result = timeout(
            DEADLINE,
            self.engine
                .chat_events("inspect", |event| output.push(event)),
        )
        .await
        .expect("engine turn deadline")
        .map_err(|error| error.to_string());
        (result, output)
    }

    pub(super) fn events(&self) -> Vec<JournalEvent> {
        Journal::open_existing(self.home.path(), "engine-test")
            .unwrap()
            .read_all()
            .unwrap()
    }
}

/// Count occurrences of `needle` in the parsed string values of a request.
/// Serialized JSON escapes newlines, so the raw prompt is not a substring of
/// `to_string()` once the prompt is multi-line.
fn json_string_occurrences(value: &Value, needle: &str) -> usize {
    match value {
        Value::String(text) => text.matches(needle).count(),
        Value::Array(items) => items
            .iter()
            .map(|item| json_string_occurrences(item, needle))
            .sum(),
        Value::Object(map) => map
            .values()
            .map(|item| json_string_occurrences(item, needle))
            .sum(),
        _ => 0,
    }
}

fn assert_journal(events: &[JournalEvent], expected: &[&str], reason: &str) {
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                !matches!(
                    event.kind(),
                    Some(
                        "provider_request"
                            | "provider_done"
                            | "provider_error"
                            | "provider_cancelled"
                    )
                )
            })
            .map(|event| event.kind().unwrap())
            .collect::<Vec<_>>(),
        expected
    );
    for (n, event) in events.iter().enumerate() {
        assert_eq!(event.n(), Some(n as u64));
    }
    assert_eq!(events.last().unwrap().get("reason").unwrap(), reason);
}

fn assert_failed(output: &[EngineEvent]) {
    assert!(!output
        .iter()
        .any(|e| matches!(e, EngineEvent::AssistantCommitted { .. })));
    assert_eq!(
        output
            .iter()
            .filter(|e| matches!(e, EngineEvent::TurnEnded { .. }))
            .count(),
        1
    );
    assert!(
        matches!(
            output.last(),
            Some(EngineEvent::Phase(PhaseObservation {
                phase: TurnPhase::Failed,
                ..
            }))
        ),
        "the last frame is the failed-terminal phase observation"
    );
}

#[tokio::test]
async fn clean_completion_executes_exact_manifest_trace() {
    let provider = ScriptedProvider::start(vec![answer("complete")]).await;
    let mut harness = Harness::new(&provider);
    harness.run().await.0.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    crate::trace_contract::assert_case("clean_completion", &harness.events());
}

#[tokio::test]
async fn recovery_matches_scripted_response_only_to_its_committed_request() {
    let provider = ScriptedProvider::start(vec![answer("complete")]).await;
    let mut harness = Harness::new(&provider);
    harness.run().await.0.unwrap();
    assert_eq!(provider.finish().await.len(), 1);

    let events = harness.events();
    let assistant_index = events
        .iter()
        .position(|event| event.kind() == Some("assistant"))
        .unwrap();
    let mut prefix = events[..=assistant_index].to_vec();
    let response = prefix
        .iter()
        .find(|event| event.kind() == Some("provider_done"))
        .unwrap();
    let request_id = response.get("request_id").unwrap().clone();
    // The current text-only engine commit is ID-less. Keep that established
    // single-response recovery behavior, but never override an explicit ID.
    assert!(prefix[assistant_index].get("request_id").is_none());
    assert!(crate::recovery::recover_events(&prefix)
        .unwrap()
        .can_resume_without_repeating_effects());

    prefix[assistant_index]
        .fields
        .insert("request_id".into(), json!("different-request"));
    let mismatch = crate::recovery::recover_events(&prefix).unwrap();
    assert!(mismatch.requires_operator_review());
    assert!(!mismatch.can_resume_without_repeating_effects());
    assert_eq!(mismatch.resume_facts.len(), 1);
    assert_eq!(
        mismatch.resume_facts[0].kind,
        "provider_response_uncommitted"
    );
    assert_eq!(
        mismatch.resume_facts[0].request_id.as_deref(),
        request_id.as_str()
    );

    prefix[assistant_index]
        .fields
        .insert("request_id".into(), request_id);
    assert!(crate::recovery::recover_events(&prefix)
        .unwrap()
        .can_resume_without_repeating_effects());
}

#[tokio::test]
async fn failed_observation_keeps_independent_reads() {
    use crate::tools::{ToolCallEnvelope, ToolDescriptor, ToolErrorKind, ToolResult};
    struct Catalog;
    impl ToolHost for Catalog {
        fn advertises_read(&self) -> bool {
            true
        }
        fn extra_descriptors(&self) -> Vec<ToolDescriptor> {
            crate::tools::mcp_descriptors(&["fixture".into()])
        }
        fn execute<'a>(
            &'a self,
            call: &'a ToolCall,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
            Box::pin(async move {
                let envelope = ToolCallEnvelope::from_provider(call, "engine-test");
                match call.name.as_str() {
                    "read" => ToolResult::failed(&envelope, ToolErrorKind::Input, "missing file"),
                    "mcp_search" => ToolResult::new(
                        &envelope,
                        ToolStatus::Succeeded,
                        true,
                        "catalog hit".into(),
                    ),
                    _ => panic!("unexpected dispatch"),
                }
            })
        }
    }
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("missing", "read", json!({"path":"missing.txt"})),
                tool("search", "mcp_search", json!({"query":"find"})),
            ],
            "tool_calls",
            true,
        )),
        answer("The file was missing. The catalog was available."),
    ])
    .await;
    let mut harness = Harness::with_host(&provider, |_| Box::new(Catalog));
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    let events = harness.events();
    let results: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("tool_result"))
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].get("status"), Some(&json!("failed")));
    assert_eq!(results[1].get("status"), Some(&json!("succeeded")));
    assert_eq!(results[1].get("executed"), Some(&json!(true)));
    assert!(requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["role"] == "tool" && m["content"].as_str().unwrap().contains("catalog hit")));
}

/// A remote MCP failure qualified read-only (Network kind, e.g. a web fetch
/// 404) must not abort an independent local sibling. An unqualified remote
/// failure — the tool may be a remote mutation — still aborts the batch.
#[tokio::test]
async fn failed_mcp_call_keeps_independent_exec_sibling() {
    use crate::tools::{ToolCallEnvelope, ToolErrorKind, ToolResult};
    struct RemoteThenLocal {
        remote_read_only: bool,
    }
    impl ToolHost for RemoteThenLocal {
        fn execute<'a>(
            &'a self,
            call: &'a ToolCall,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
            Box::pin(async move {
                let envelope = ToolCallEnvelope::from_provider(call, "engine-test");
                match call.name.as_str() {
                    "mcp_call" => {
                        let mut result = ToolResult::failed(
                            &envelope,
                            ToolErrorKind::Network,
                            "remote call failed",
                        );
                        result.meta = json!({
                            "remote_read_only": self.remote_read_only,
                            "remote_dispatch": "responded"
                        });
                        result
                    }
                    "exec" => ToolResult::new(
                        &envelope,
                        ToolStatus::Succeeded,
                        true,
                        "local probe done".into(),
                    ),
                    _ => panic!("unexpected dispatch"),
                }
            })
        }
    }
    for (remote_read_only, remote_tool, expect_runs) in
        [(true, "read_page", true), (false, "save_page", false)]
    {
        let provider = ScriptedProvider::start(vec![
            Response::sse(tool_stream(
                vec![
                    tool(
                        "remote",
                        "mcp_call",
                        json!({"server":"rpi-web-stack","tool":remote_tool,"arguments":{"url":"https://example.invalid/SpookyHash.cs"}}),
                    ),
                    tool("local", "exec", json!({"cmd":"probe"})),
                ],
                "tool_calls",
                true,
            )),
            answer("Replan with both receipts."),
        ])
        .await;
        let mut harness = Harness::with_host(&provider, |_| {
            Box::new(RemoteThenLocal { remote_read_only })
        });
        harness.run().await.0.unwrap();
        let requests = provider.finish().await;
        let events = harness.events();
        let results: Vec<_> = events
            .iter()
            .filter(|e| e.kind() == Some("tool_result"))
            .collect();
        assert_eq!(results.len(), 2, "remote_read_only={remote_read_only}");
        assert_eq!(results[0].get("status"), Some(&json!("failed")));
        let messages = requests[1]["messages"].as_array().unwrap();
        if expect_runs {
            assert_eq!(results[1].get("status"), Some(&json!("succeeded")));
            assert_eq!(results[1].get("executed"), Some(&json!(true)));
            assert!(messages.iter().any(|m| m["role"] == "tool"
                && m["content"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("local probe done")));
        } else {
            assert_eq!(results[1].get("status"), Some(&json!("not_executed")));
            assert_eq!(results[1].get("executed"), Some(&json!(false)));
            assert!(messages.iter().any(|m| m["role"] == "tool"
                && m["content"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("NOT executed; replan")));
        }
    }
}

/// Full chain: scripted provider → engine → real RuntimeToolHost → real MCP
/// HTTP hub (mock server) → qualified 404 → the sibling local read still
/// runs and its content reaches the next provider request.
#[tokio::test]
async fn qualified_mcp_failure_lets_real_sibling_read_run() {
    use crate::tools::mcp_http::{McpHttpHub, McpServerConfig};
    use std::collections::BTreeMap;

    fn request_id(text: &str) -> u64 {
        let Some(pos) = text.find("\"id\"") else {
            return 1;
        };
        let rest = &text[pos + 4..];
        let start = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let digits = &rest[start..];
        let end = digits
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits.len());
        digits[..end].parse().unwrap_or(1)
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                continue;
            };
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                while let Ok(n) = socket.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let head = String::from_utf8_lossy(&raw[..pos]);
                            for line in head.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_len {
                            break;
                        }
                    }
                }
                let Some(end) = header_end else { return };
                let body = String::from_utf8_lossy(&raw[end..raw.len().min(end + content_len)])
                    .into_owned();
                let id = request_id(&body);
                let (status, payload) = if body.contains("notifications/initialized") {
                    ("202 Accepted", String::new())
                } else if body.contains("\"initialize\"") {
                    (
                        "200 OK",
                        json!({"jsonrpc":"2.0","id":id,"result":{
                            "protocolVersion":"2025-03-26",
                            "capabilities":{"tools":{}},
                            "serverInfo":{"name":"mock","version":"1"}
                        }})
                        .to_string(),
                    )
                } else if body.contains("\"tools/list\"") {
                    (
                        "200 OK",
                        json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{
                            "name":"read_page_404",
                            "description":"Fetch a page",
                            "inputSchema":{"type":"object","properties":{"url":{"type":"string"}}},
                            "annotations":{"readOnlyHint":true}
                        }]}})
                        .to_string(),
                    )
                } else {
                    (
                        "200 OK",
                        json!({"jsonrpc":"2.0","id":id,"result":{
                            "isError":true,
                            "content":[{"type":"text","text":"http_404"}]
                        }})
                        .to_string(),
                    )
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nMcp-Session-Id: sid-fullchain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    let hub = Arc::new(
        McpHttpHub::from_servers(BTreeMap::from([(
            "docs".to_owned(),
            McpServerConfig {
                url: Some(format!("http://{addr}/mcp")),
                trust_read_only_hints: true,
                ..Default::default()
            },
        )]))
        .unwrap(),
    );
    let found = hub
        .search_tools(Some("read_page"), Some("docs"))
        .await
        .unwrap();
    assert!(found.tools[0].read_only_hint);

    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool(
                    "remote",
                    "mcp_call",
                    json!({"server":"docs","tool":"read_page_404","arguments":{"url":"https://example.invalid/SpookyHash.cs"}}),
                ),
                tool("local", "read", json!({"path":"probe.txt"})),
            ],
            "tool_calls",
            true,
        )),
        answer("The remote fetch failed; the local read ran."),
    ])
    .await;
    let hub_for_host = hub.clone();
    let mut harness = Harness::with_host(&provider, move |host| {
        Box::new(host.with_mcp_hub(hub_for_host))
    });
    std::fs::write(harness.workspace.path().join("probe.txt"), "probe-content").unwrap();
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    let events = harness.events();
    let results: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("tool_result"))
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].get("status"), Some(&json!("failed")));
    assert_eq!(
        results[0].get("meta").unwrap()["remote_read_only"],
        json!(true)
    );
    assert_eq!(results[1].get("status"), Some(&json!("succeeded")));
    assert!(results[1]
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .contains("probe-content"));
    let messages = requests[1]["messages"].as_array().unwrap();
    assert!(messages.iter().any(|m| m["role"] == "tool"
        && m["content"]
            .as_str()
            .unwrap_or_default()
            .contains("probe-content")));
}

/// The exec descriptor presented to the provider must truthfully carry
/// the host's operator-configured network mode.
#[tokio::test]
async fn provider_presented_exec_descriptor_reflects_full_network_mode() {
    struct FullNetHost;
    impl ToolHost for FullNetHost {
        fn advertises_read(&self) -> bool {
            true
        }
        fn advertises_effects(&self) -> crate::tools::registry::EffectsScope {
            crate::tools::registry::EffectsScope::WriteEditExec
        }
        fn exec_network(&self) -> crate::tools::sandbox::NetworkMode {
            crate::tools::sandbox::NetworkMode::Full
        }
        fn execute<'a>(
            &'a self,
            _call: &'a ToolCall,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
            Box::pin(async move { unreachable!("no tool call expected in this turn") })
        }
    }
    use crate::tools::ToolResult;
    let provider = ScriptedProvider::start(vec![answer("ok")]).await;
    let mut harness = Harness::with_host(&provider, |_| Box::new(FullNetHost));
    harness.engine = harness
        .engine
        .with_effects_scope(crate::tools::registry::EffectsScope::WriteEditExec);
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    let tools = requests[0]["tools"].as_array().expect("tools array");
    let exec = tools
        .iter()
        .find(|tool| tool["function"]["name"] == "exec")
        .expect("exec advertised under WriteEditExec");
    let timeout = &exec["function"]["parameters"]["properties"]["timeout_ms"];
    assert_eq!(timeout["minimum"], 1);
    assert_eq!(timeout["maximum"], 300_000);
    assert!(timeout["description"]
        .as_str()
        .unwrap()
        .contains("120000 ms"));
    let description = exec["function"]["description"].as_str().unwrap();
    assert!(
        description.contains("network enabled by operator configuration"),
        "{description}"
    );
    assert!(
        !description.contains("offline project only"),
        "{description}"
    );
}

#[test]
fn scoped_provider_is_selected_once_and_only_after_journal_admission() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    Journal::new(home.path(), "chat")
        .unwrap()
        .emit(
            "meta",
            json!({"model":"fixture","folderless":true,"cwd":null}),
        )
        .unwrap();

    let builds = std::cell::Cell::new(0);
    let build = |sid: &str| {
        Engine::new_with_provider_and_scoped_host(
            home.path(),
            sid,
            workspace.path(),
            || {
                builds.set(builds.get() + 1);
                ProviderClient::with_protocol("http://127.0.0.1:1", "", ProviderProtocol::Gemini)
            },
            "fixture",
            Box::new(RejectingToolHost),
            EffectsScope::None,
            SteeringQueue::default(),
            false,
        )
    };
    assert!(build("chat").is_err());
    assert_eq!(builds.get(), 0);
    let engine = build("project").unwrap();
    assert_eq!(builds.get(), 1);
    assert_eq!(
        engine.client.resolved_protocol("fixture").unwrap(),
        ProviderProtocol::Gemini
    );
    assert_eq!(engine.effects_scope, EffectsScope::None);
}

#[tokio::test]
async fn folderless_chat_replays_only_dialogue_without_a_workspace_or_tool_schema() {
    let provider = ScriptedProvider::start(vec![answer("Paris."), answer("France.")]).await;
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "chat").unwrap();
    journal
        .emit(
            "meta",
            json!({
                "model":"fixture", "folderless":true, "cwd":null,
                "draft":"private-draft", "instructions":"untrusted-context"
            }),
        )
        .unwrap();
    let client = || ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi);
    for prompt in ["Name a city.", "Which country?"] {
        // Recreate the engine each turn just as a newly launched daemon does.
        let mut engine = Engine::folderless_chat(home.path(), "chat", client(), "fixture")
            .unwrap()
            .with_subagents(true);
        assert!(engine.workspace_files.is_none());
        assert!(engine.context_spine.is_none());
        assert!(!engine.subagents);
        timeout(DEADLINE, engine.chat_events(prompt, |_| {}))
            .await
            .unwrap()
            .unwrap();
        assert!(engine
            .messages
            .iter()
            .all(|m| matches!(m.role.as_str(), "user" | "assistant")));
    }
    journal.refresh().unwrap();
    assert!(journal
        .read_all()
        .unwrap()
        .iter()
        .all(|e| json_string_occurrences(&e.to_value(), FOLDERLESS_INSTRUCTIONS) == 0));
    let project = tempdir().unwrap();
    assert!(Engine::new_with_workspace_spine(
        home.path(),
        "chat",
        project.path(),
        &provider.url,
        "",
        "fixture",
        true,
    )
    .is_err());
    Journal::create_session(home.path(), "project", project.path(), None, "fixture").unwrap();
    assert!(Engine::folderless_chat(home.path(), "project", client(), "fixture").is_err());
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|body| body.get("tools").is_none()));
    assert!(FOLDERLESS_INSTRUCTIONS.contains("no folder"));
    assert!(FOLDERLESS_INSTRUCTIONS.contains("folder icon"));
    assert_eq!(
        FOLDERLESS_INSTRUCTIONS,
        crate::quality::prompt::FOLDERLESS,
        "the folderless route uses the composed prompt layer"
    );
    for request in &requests {
        let body = request.to_string();
        assert!(!body.contains("private-draft"));
        assert!(!body.contains("untrusted-context"));
        assert!(!body.contains(home.path().file_name().unwrap().to_str().unwrap()));
    }
    assert_eq!(
        requests[0]["messages"],
        json!([
            {"role":"system","content":FOLDERLESS_INSTRUCTIONS},
            {"role":"user","content":"Name a city."}
        ])
    );
    assert_eq!(
        requests[1]["messages"],
        json!([
            {"role":"system","content":FOLDERLESS_INSTRUCTIONS},
            {"role":"user","content":"Name a city."},
            {"role":"assistant","content":"Paris."},
            {"role":"user","content":"Which country?"}
        ])
    );
}

#[tokio::test]
async fn media_placeholder_is_a_single_durable_note_across_tool_steps() {
    let ignored = frame(json!({
        "x-experiential-ignored-parameters":["messages.content.image->placeholder","private-sentinel"]
    }));
    let step = tool_stream(
        vec![tool("c1", "read", json!({"path":"note.txt"}))],
        "tool_calls",
        true,
    );
    let done = || Response::sse(ignored.clone() + &answer("Done.").body);
    let provider = ScriptedProvider::start(vec![
        done(),
        Response::sse(ignored.clone() + &ignored + &step),
        done(),
        done(),
        done(),
        done(),
    ])
    .await;
    let mut h = Harness::new(&provider);
    std::fs::write(h.workspace.path().join("note.txt"), "oak").unwrap();
    let mut notes = Vec::new();
    let mut run = |event| {
        if let EngineEvent::Note { text } = event {
            notes.push(text);
        }
    };
    h.engine.chat_events("No media.", &mut run).await.unwrap();
    let image = crate::provider::MediaPart {
        media_type: "image/png".into(),
        data: "AQID".into(),
    };
    h.engine
        .chat_events_cancellable_with_attachments(
            "Inspect.",
            "Inspect.",
            vec![image.clone()],
            vec![],
            &TurnCancellation::default(),
            &mut run,
        )
        .await
        .unwrap();
    // The first photo is still in the history. It was already reported.
    h.engine.chat_events("Again.", &mut run).await.unwrap();
    h.engine
        .chat_events_cancellable_with_attachments(
            "Another photo.",
            "Another photo.",
            vec![image.clone()],
            vec![],
            &TurnCancellation::default(),
            &mut run,
        )
        .await
        .unwrap();
    h.engine.client = h
        .engine
        .client
        .clone()
        .with_input_policy(crate::provider::InputPolicy {
            vision: false,
            ..Default::default()
        });
    h.engine.chat_events("Text only.", &mut run).await.unwrap();
    let requests = provider.finish().await;
    let actual = requests
        .iter()
        .map(|r| r.to_string().contains("data:image/png;base64,AQID"))
        .collect::<Vec<_>>();
    assert_eq!(actual, [false, true, true, true, true, false]);
    let text = "The service replaced your image with a text placeholder. The model did not see it.";
    assert_eq!(notes, [text, text]);
    let rows = h.events();
    assert_eq!(
        rows.iter()
            .filter(|row| row.kind() == Some("note") && row.get("text") == Some(&json!(text)))
            .count(),
        2
    );
    assert!(rows
        .iter()
        .any(|row| row.get("media") == Some(&json!([image]))));
    assert!(!format!("{rows:?}").contains("private-sentinel"));
}

/// After a model switch, an attachment the new model never receives must not
/// take the place of older messages, in a chat or in a project.
#[tokio::test]
async fn attachments_the_model_will_not_receive_cost_no_context() {
    use crate::provider::InputPolicy;
    let all = InputPolicy {
        audio: true,
        video: true,
        file: true,
        ..Default::default()
    };
    let none = InputPolicy {
        vision: false,
        ..Default::default()
    };
    for project in [false, true] {
        let provider =
            ScriptedProvider::start(vec![answer("Seen."), answer("One."), answer("Two.")]).await;
        let mut h = Harness::new(&provider);
        if project {
            enable_test_spine(&mut h);
        } else {
            Journal::new(h.home.path(), "chat")
                .unwrap()
                .emit(
                    "meta",
                    json!({"model":"fixture","folderless":true,"cwd":null}),
                )
                .unwrap();
            let client = ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi);
            h.engine = Engine::folderless_chat(h.home.path(), "chat", client, "fixture").unwrap();
        }
        h.engine = h.engine.with_context_window(Some(131_072));
        let media = ["image/png", "audio/mpeg", "video/mp4", "application/pdf"]
            .map(|mime| crate::provider::MediaPart {
                media_type: mime.into(),
                data: "AQID".into(),
            })
            .to_vec();
        let client = h.engine.client.clone();
        h.engine.client = client.clone().with_input_policy(all);
        h.engine
            .chat_events_cancellable_with_attachments(
                "Compare.",
                "Compare.",
                media,
                vec![],
                &TurnCancellation::default(),
                |_| {},
            )
            .await
            .unwrap();
        h.engine.chat_events("Same model.", |_| {}).await.unwrap();
        h.engine.client = client.with_input_policy(none);
        h.engine.chat_events("Other model.", |_| {}).await.unwrap();
        let requests = provider.finish().await;
        assert!(requests[1].to_string().contains("AQID"));
        assert!(!requests[2].to_string().contains("AQID"));
        let rows = h.engine.journal.evidence_events();
        let costs: Vec<_> = rows
            .iter()
            .filter(|row| row.kind() == Some("provider_request"))
            .map(|row| row.get("estimated_input_tokens").unwrap().as_u64().unwrap())
            .collect();
        let saved = costs[1] - costs[2];
        let media = 8_192 + 4_096 + 16_384 + 8_192;
        assert!(
            (media - 500..=media).contains(&saved),
            "project={project}: {costs:?}"
        );
    }
}

#[tokio::test]
async fn folderless_image_pressure_keeps_the_correction_and_replays_originals_after_resize() {
    let provider = ScriptedProvider::start(vec![
        answer("Noted."),
        Response::http_error(503, "busy"),
        answer("Here are the last two."),
        answer("All four."),
    ])
    .await;
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "chat").unwrap();
    journal
        .emit(
            "meta",
            json!({"model":"fixture","folderless":true,"cwd":null}),
        )
        .unwrap();
    let chat = |window| {
        let client = ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi);
        Engine::folderless_chat(home.path(), "chat", client, "fixture")
            .unwrap()
            .with_context_window(Some(window))
    };
    let correction = "Use the corrected title Solstice 75.";
    let mut engine = chat(32_768);
    engine.chat_events(correction, |_| {}).await.unwrap();
    let images = ["AQID", "QkJC", "QUJD", "QUFB"].map(|data| crate::provider::MediaPart {
        media_type: "image/png".into(),
        data: data.into(),
    });
    let mut live = Vec::new();
    engine
        .chat_events_cancellable_with_attachments(
            "Compare these.",
            "Compare these.",
            images.to_vec(),
            vec![],
            &TurnCancellation::default(),
            |event| {
                if let EngineEvent::ProviderContext {
                    stage: ProviderContextStage::Request,
                    omitted_input_media_n,
                    input_image_omission,
                    ..
                } = event
                {
                    live.push((omitted_input_media_n, input_image_omission));
                }
            },
        )
        .await
        .unwrap();
    drop(engine);
    chat(131_072)
        .chat_events("Check the original batch.", |_| {})
        .await
        .unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4);
    let tight = requests[1].to_string();
    assert_eq!(tight.matches("data:image/png;base64,").count(), 2);
    assert!(tight.contains("base64,QUJD") && tight.contains("base64,QUFB"));
    assert!(tight.contains("first 2 of 4 images") && tight.contains(correction));
    assert_eq!(requests[1], requests[2]);
    let wide = requests[3].to_string();
    assert_eq!(wide.matches("data:image/png;base64,").count(), 4);
    assert!(!wide.contains("images were omitted"));
    journal.refresh().unwrap();
    let rows = journal.read_all().unwrap();
    let original = rows
        .iter()
        .find(|row| row.get("text") == Some(&json!("Compare these.")))
        .unwrap();
    let n = original.n().unwrap();
    assert_eq!(original.get("media"), Some(&json!(images)));
    assert_eq!(
        live,
        [
            (Some(n), kepik_types::InputImageOmission::new(2, 4)),
            (None, None)
        ]
    );
    let requests: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("provider_request"))
        .collect();
    for (i, request) in requests.iter().enumerate() {
        let budget = request.get("context_budget").unwrap();
        assert_eq!(budget["fits"], true);
        let expected = (i == 1).then_some(json!(n));
        assert_eq!(request.get("omitted_input_media_n"), expected.as_ref());
        let counts = (i == 1).then_some(json!({"omitted":2, "total":4}));
        assert_eq!(request.get("input_image_omission"), counts.as_ref());
    }
}

#[tokio::test]
async fn folderless_play_reprices_the_original_photos_without_a_second_omission() {
    let provider = ScriptedProvider::start(vec![
        Response::http_error(400, "synthetic stop"),
        Response::http_error(400, "synthetic stop"),
        answer("All four."),
    ])
    .await;
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "chat").unwrap();
    journal
        .emit(
            "meta",
            json!({"model":"fixture","folderless":true,"cwd":null}),
        )
        .unwrap();
    let chat = |window| {
        let client = ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi);
        Engine::folderless_chat(home.path(), "chat", client, "fixture")
            .unwrap()
            .with_context_window(Some(window))
    };
    let images = ["AQID", "QkJC", "QUJD", "QUFB"].map(|data| crate::provider::MediaPart {
        media_type: "image/png".into(),
        data: data.into(),
    });
    let mut notices = Vec::new();
    let mut observe = |event| {
        if let EngineEvent::ProviderContext {
            stage: ProviderContextStage::Request,
            omitted_input_media_n,
            input_image_omission,
            ..
        } = event
        {
            notices.push((omitted_input_media_n, input_image_omission));
        }
    };
    assert!(chat(32_768)
        .chat_events_cancellable_with_attachments(
            "Compare these.",
            "Compare these.",
            images.to_vec(),
            vec![],
            &TurnCancellation::default(),
            &mut observe,
        )
        .await
        .is_err());
    for (window, stopped) in [(32_768, true), (131_072, false)] {
        journal.refresh().unwrap();
        let rows = journal.read_all().unwrap();
        let end = rows.last().unwrap();
        assert_eq!(end.kind(), Some("turn_end"));
        let previous = end.get("turn_id").unwrap().as_str().unwrap();
        let result = chat(window)
            .continue_events_cancellable(previous, &TurnCancellation::default(), &mut observe)
            .await;
        assert_eq!(result.is_err(), stopped);
    }

    let wire = provider.finish().await;
    assert_eq!(wire.len(), 3);
    assert_eq!(wire[0]["messages"], wire[1]["messages"]);
    let narrow = wire[1].to_string();
    assert_eq!(narrow.matches("data:image/png;base64,").count(), 2);
    assert!(narrow.contains("base64,QUJD") && narrow.contains("base64,QUFB"));
    assert!(narrow.contains("first 2 of 4 images"));
    let wide = wire[2].to_string();
    assert_eq!(wide.matches("data:image/png;base64,").count(), 4);
    assert!(!wide.contains("images were omitted"));
    journal.refresh().unwrap();
    let rows = journal.read_all().unwrap();
    let mut users = rows.iter().filter(|row| row.kind() == Some("user"));
    let original = users.next().unwrap();
    assert!(users.next().is_none());
    assert_eq!(original.get("media"), Some(&json!(images)));
    assert_eq!(
        notices,
        [
            (original.n(), kepik_types::InputImageOmission::new(2, 4)),
            (None, None),
            (None, None)
        ]
    );
    let requests: Vec<_> = rows
        .iter()
        .filter(|row| row.kind() == Some("provider_request"))
        .collect();
    assert_eq!(requests.len(), 3);
    for (row, (marker, counts)) in requests.iter().zip(notices) {
        assert_eq!(row.get("context_budget").unwrap()["fits"], true);
        assert_eq!(
            row.get("omitted_input_media_n"),
            marker.map(Value::from).as_ref()
        );
        assert_eq!(
            row.get("input_image_omission"),
            counts.map(|value| json!(value)).as_ref()
        );
    }
}

#[tokio::test]
async fn folderless_switch_bounds_the_wire_retries_and_can_recover_the_original_dialogue() {
    let provider = ScriptedProvider::start(vec![
        Response::http_error(503, "busy"),
        answer("It is in the north."),
        answer("Understood."),
    ])
    .await;
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "chat").unwrap();
    journal
        .emit(
            "meta",
            json!({
                "model":"fixture", "folderless":true, "cwd":null, "draft":"DO-NOT-REPLAY"
            }),
        )
        .unwrap();
    for i in 0..100 {
        let prompt = match i {
            0 => "Plan a weekend in Oslo. Use the working title Elm.".to_owned(),
            1 => "Correction: use the title Skylight. End with the word ‘ferry’.".to_owned(),
            5 => "An old reference document. ".repeat(1_200),
            _ => format!("Compare route {i} to the one before it."),
        };
        journal
            .emit("turn_start", json!({"turn_id": format!("t{i}")}))
            .unwrap();
        journal
            .emit("user", json!({"turn_id": format!("t{i}"), "text":prompt}))
            .unwrap();
        journal.emit("assistant", json!({
            "turn_id": format!("t{i}"), "text":format!("Answer {i}: {}", "landmark ".repeat(165))
        })).unwrap();
        journal
            .emit(
                "turn_end",
                json!({"turn_id": format!("t{i}"), "reason":"done"}),
            )
            .unwrap();
    }
    let old = journal.read_all().unwrap();
    for (window, prompt) in [(16_384, "Where is the last one?"), (250_000, "Thanks.")] {
        let client = ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi);
        let mut engine = Engine::folderless_chat(home.path(), "chat", client, "fixture")
            .unwrap()
            .with_model_limits(ModelLimits {
                context_length: Some(window),
                ..Default::default()
            });
        timeout(DEADLINE, engine.chat_events(prompt, |_| {}))
            .await
            .unwrap()
            .unwrap();
        assert!(engine.messages[1].content.starts_with("Answer 0:"));
        assert!(engine.context_spine.is_none() && engine.workspace_files.is_none());
    }
    journal.refresh().unwrap();
    let events = journal.read_all().unwrap();
    assert!(events.starts_with(&old));
    assert!(!events.iter().any(|e| e
        .to_value()
        .to_string()
        .contains("Earlier dialogue omitted")));
    let attempts: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("provider_request"))
        .collect();
    assert_eq!(attempts.len(), 3);
    for row in &attempts[..2] {
        let budget = row.get("context_budget").unwrap();
        assert_eq!(budget["window"], 16_384);
        assert_eq!(budget["window_source"], "model");
        let available = budget["available"].as_u64().unwrap();
        assert!(budget["before_tokens"].as_u64().unwrap() > available);
        assert!(row.get("estimated_input_tokens").unwrap().as_u64().unwrap() <= available);
        assert_eq!(budget["fits"], true);
        assert_eq!(budget["rungs"].as_array().unwrap().len(), 1);
    }
    assert_eq!(
        attempts[2].get("context_budget").unwrap()["rungs"],
        json!([])
    );
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["messages"], requests[1]["messages"]);
    let messages = requests[0]["messages"].as_array().unwrap();
    assert_eq!(
        messages[0],
        json!({"role":"system","content":FOLDERLESS_INSTRUCTIONS})
    );
    assert_eq!(messages[1]["role"], "user");
    let held = messages[1]["content"].as_str().unwrap();
    assert!(held.contains("Oslo") && held.contains("Skylight") && held.contains("ferry"));
    assert!(!held.contains("Answer ") && !held.contains("DO-NOT-REPLAY"));
    assert!(!held.contains("kepik-scratch://"));
    assert!(messages[messages.len() - 2]["content"]
        .as_str()
        .unwrap()
        .starts_with("Answer 99:"));
    assert_eq!(
        messages.last().unwrap()["content"],
        "Where is the last one?"
    );
    assert!(!requests[0].to_string().contains("Answer 0:"));
    assert!(requests[2].to_string().contains("Answer 0:"));
    assert!(requests[2]
        .to_string()
        .contains("An old reference document."));
    assert!(requests.iter().all(|body| body.get("tools").is_none()));
}

#[tokio::test]
async fn folderless_instructions_use_each_providers_system_channel() {
    use ProviderProtocol::{Anthropic, Gemini, OpenAiResponses};
    let prompt = "Can you work on my project?";
    for (protocol, stateless) in [
        (Anthropic, false),
        (Gemini, false),
        (OpenAiResponses, false),
        (OpenAiResponses, true),
    ] {
        let reply = match protocol {
            Anthropic => {
                frame(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}))
                    + &frame(json!({"type":"message_stop"}))
            }
            Gemini => frame(json!({"candidates":[{"finishReason":"STOP"}]})),
            OpenAiResponses => {
                frame(json!({"type":"response.completed","response":{"status":"completed"}}))
            }
            ProviderProtocol::OpenAi => unreachable!(),
        };
        let provider = ScriptedProvider::start(vec![Response::sse(reply)]).await;
        let home = tempdir().unwrap();
        let mut journal = Journal::new(home.path(), "chat").unwrap();
        journal
            .emit(
                "meta",
                json!({"model":"fixture-model","folderless":true,"cwd":null}),
            )
            .unwrap();
        let mut client = ProviderClient::with_protocol(&provider.url, "", protocol);
        if stateless {
            client = client.with_stateless_tools(Default::default());
        }
        let mut engine =
            Engine::folderless_chat(home.path(), "chat", client, "fixture-model").unwrap();
        timeout(DEADLINE, engine.chat_events(prompt, |_| {}))
            .await
            .unwrap()
            .unwrap();
        let requests = provider.finish().await;
        let body = &requests[0];
        assert!(body.get("tools").is_none());
        assert_eq!(json_string_occurrences(body, FOLDERLESS_INSTRUCTIONS), 1);
        assert!(body.get("instructions").is_none());
        match protocol {
            Anthropic => {
                assert_eq!(
                    body["system"],
                    json!([{
                        "type":"text", "text":FOLDERLESS_INSTRUCTIONS, "cache_control":{"type":"ephemeral"}
                    }])
                );
                assert_eq!(
                    body["messages"],
                    json!([{"role":"user","content":[{"type":"text","text":prompt}]}])
                );
            }
            Gemini => {
                assert_eq!(
                    body["systemInstruction"],
                    json!({"parts":[{"text":FOLDERLESS_INSTRUCTIONS}]})
                );
                assert_eq!(
                    body["contents"],
                    json!([{"role":"user","parts":[{"text":prompt}]}])
                );
            }
            OpenAiResponses if stateless => {
                assert_eq!(body["store"], false);
                assert_eq!(
                    body["input"],
                    json!([
                        {"role":"developer","content":FOLDERLESS_INSTRUCTIONS},
                        {"role":"user","content":prompt}
                    ])
                );
            }
            OpenAiResponses => {
                assert_eq!(
                    body["input"],
                    json!([
                        {"role":"system","content":[{"type":"input_text","text":FOLDERLESS_INSTRUCTIONS}]},
                        {"role":"user","content":[{"type":"input_text","text":prompt}]}
                    ])
                );
            }
            ProviderProtocol::OpenAi => unreachable!(),
        }
    }
}

#[tokio::test]
async fn project_without_spine_or_session_tools_still_sends_the_composed_prompt() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let provider = ScriptedProvider::start(vec![answer("ok")]).await;
    let client = ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi);
    let mut engine = Engine::new_with_workspace_and_provider_spine(
        home.path(),
        "no-spine",
        workspace.path(),
        client,
        "fixture",
        false,
    )
    .unwrap();
    assert!(
        engine.context_spine.is_none(),
        "the legacy route is under test"
    );
    assert!(engine.session_skills.is_none(), "no session tool route");
    timeout(DEADLINE, engine.chat_events("hello", |_| {}))
        .await
        .unwrap()
        .unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["messages"][0]["role"], "system");
    assert_eq!(requests[0]["messages"][0]["content"], PROJECT_INSTRUCTIONS);
    assert_eq!(
        json_string_occurrences(&requests[0], PROJECT_INSTRUCTIONS),
        1
    );
}

#[tokio::test]
async fn folderless_unsolicited_tool_calls_are_refused_and_never_run_after_continuation() {
    let home = tempdir().unwrap();
    let project = tempdir().unwrap();
    let target = project.path().join("example.txt");
    std::fs::write(&target, "private fixture").unwrap();
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("r", "read", json!({"path":target})),
                tool("w", "write", json!({"path":target,"content":"replaced"})),
                tool("child", "spawn", json!({"prompt":"read the file"})),
            ],
            "tool_calls",
            true,
        )),
        answer("No project is open."),
        answer("We were discussing a file."),
    ])
    .await;
    let mut source = Journal::new(home.path(), "chat").unwrap();
    source
        .emit(
            "meta",
            json!({"model":"fixture","folderless":true,"cwd":null}),
        )
        .unwrap();
    let client = || ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi);
    let mut chat = Engine::folderless_chat(home.path(), "chat", client(), "fixture").unwrap();
    timeout(DEADLINE, chat.chat_events("Can you see it?", |_| {}))
        .await
        .unwrap()
        .unwrap();
    drop(chat);
    source.refresh().unwrap();
    let events = source.read_all().unwrap();
    assert!(!events
        .iter()
        .any(|e| matches!(e.kind(), Some("action" | "subagent_spawn"))));
    let refusals = events
        .iter()
        .filter(|e| e.kind() == Some("tool_result"))
        .collect::<Vec<_>>();
    assert_eq!(refusals.len(), 3);
    assert!(refusals
        .iter()
        .all(|e| e.get("executed") == Some(&Value::Bool(false))));

    let files = FsTool::new(project.path()).unwrap();
    source.continue_in_project("continued", &files).unwrap();
    let mut continued = Engine::new_with_workspace_and_provider_spine(
        home.path(),
        "continued",
        project.path(),
        client(),
        "fixture",
        false,
    )
    .unwrap();
    timeout(DEADLINE, continued.chat_events("Where were we?", |_| {}))
        .await
        .unwrap()
        .unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    for request in &requests[..2] {
        assert_eq!(request["messages"][0]["content"], FOLDERLESS_INSTRUCTIONS);
        assert_eq!(json_string_occurrences(request, FOLDERLESS_INSTRUCTIONS), 1);
    }
    assert_eq!(
        json_string_occurrences(&requests[2], FOLDERLESS_INSTRUCTIONS),
        0
    );
    let messages = requests[2]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], PROJECT_INSTRUCTIONS);
    assert_eq!(messages[1]["content"], "Can you see it?");
    assert_eq!(
        messages[messages.len() - 2]["content"],
        "No project is open."
    );
    assert_eq!(messages[messages.len() - 1]["content"], "Where were we?");
    assert!(!json!(requests).to_string().contains("private fixture"));
    assert_eq!(std::fs::read_to_string(target).unwrap(), "private fixture");
}

#[tokio::test]
async fn failed_call_aborts_siblings_without_approval_or_dispatch_then_replans() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("failed", "read", json!({"path":"missing.txt"})),
                tool(
                    "must-not-edit",
                    "edit",
                    json!({"path":"a.txt","old_str":"old","new_str":"new"}),
                ),
                tool("must-not-read", "read", json!({"path":"a.txt"})),
            ],
            "tool_calls",
            true,
        )),
        answer("Replan after the failed read."),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "old").unwrap();
    let (result, output) = harness.run().await;
    result.unwrap();
    let requests = provider.finish().await;
    let events = harness.events();
    crate::trace_contract::assert_case("sibling_abort", &events);
    // Every attempted call has its own action row; only the dispatched call
    // crosses the effect-start boundary.
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("action"))
            .count(),
        3
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("effect_started"))
            .count(),
        1
    );
    assert!(!events
        .iter()
        .any(|event| event.kind() == Some("approve_request")));
    assert_eq!(
        std::fs::read_to_string(harness.workspace.path().join("a.txt")).unwrap(),
        "old"
    );
    let results = output
        .iter()
        .filter_map(|event| {
            if let EngineEvent::ToolResult(result) = event {
                Some(result)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].status, ToolStatus::Failed);
    for result in &results[1..] {
        assert_eq!(result.status, ToolStatus::NotExecuted);
        assert!(!result.executed);
        assert_eq!(result.meta["replan"], true);
        assert!(result.receipt_id.is_some());
    }
    let messages = requests[1]["messages"].as_array().unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|message| message["role"] == "tool")
            .count(),
        3
    );
    assert!(messages
        .iter()
        .any(|message| message["tool_call_id"] == "call_4_1"
            && message["content"]
                .as_str()
                .unwrap()
                .contains("NOT executed; replan")));
}

pub(super) fn enable_test_spine(harness: &mut Harness) {
    harness.engine.context_spine = Some(Arc::new(
        context_pipeline::ContextPipeline::open(
            context_pipeline::ContextSpineConfig { enabled: true },
            harness.home.path(),
            harness.workspace.path(),
            "engine-test",
        )
        .unwrap(),
    ));
}

/// Repeated observations still execute. A hint follows the complete batch,
/// reaches the provider on both paths and expires on the very next step.
#[tokio::test]
async fn unchanged_inspections_advise_both_routes_without_blocking_or_rewriting_history() {
    for projected in [false, true] {
        let batch = |calls| Response::sse(tool_stream(calls, "tool_calls", true));
        let list = |id| tool(id, "list_dir", json!({}));
        let read = |id| tool(id, "read", json!({"path":"fresh.txt"}));
        let provider = ScriptedProvider::start(vec![
            batch(vec![list("a"), list("b"), list("c")]),
            batch(vec![read("d")]),
            batch(vec![list("e")]),
            batch(vec![list("f"), read("g")]),
            Response::sse(text_tool_stream("Checking the label.", vec![read("h2")])),
            answer("Read the label."),
            answer("New question."),
        ])
        .await;
        let mut h = Harness::new(&provider);
        std::fs::write(h.workspace.path().join("fresh.txt"), "label").unwrap();
        if projected {
            enable_test_spine(&mut h);
        }
        h.run().await.0.unwrap();
        h.run().await.0.unwrap();
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 7);
        for (index, request) in requests.iter().enumerate() {
            let body = request["messages"].to_string();
            assert_eq!(
                body.contains("identical list_dir"),
                index == 4,
                "request {index}, spine={projected}"
            );
            assert_eq!(
                body.contains("without visible text"),
                index == 4,
                "request {index}, spine={projected}"
            );
        }
        let messages = requests[4]["messages"].as_array().unwrap();
        let hint = messages
            .iter()
            .position(|m| {
                m["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("identical list_dir"))
            })
            .unwrap();
        assert!(
            messages[..hint]
                .iter()
                .filter(|m| m["role"] == "tool")
                .count()
                == 7
        );
        let rows = h.events();
        assert_eq!(
            rows.iter().filter(|r| r.kind() == Some("action")).count(),
            8
        );
        let results: Vec<_> = rows
            .iter()
            .filter(|r| r.kind() == Some("tool_result"))
            .collect();
        assert_eq!(results.len(), 8);
        assert!(results.iter().all(|r| matches!(
            r.get("status").and_then(Value::as_str),
            Some("succeeded" | "slate" | "cached")
        )));
        assert!(!format!("{rows:?}").contains("identical list_dir"));
        assert_eq!(rows.iter().filter(|r| r.kind() == Some("user")).count(), 2);
    }
}

/// Only the first two probes and the unrelated command may reach the host.
/// A third dispatch must fail the test independently of its eventual receipt.
struct RepeatedExecHost;

impl ToolHost for RepeatedExecHost {
    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>>
    {
        Box::pin(async move {
            use crate::tools::{ToolCallEnvelope, ToolResult};
            let receipt = match call.provider_id.as_deref() {
                Some("first") => "ev:101",
                Some("second") => "ev:102",
                Some("other") => "ev:103",
                _ => panic!("unexpected dispatch of {call:?}"),
            };
            let envelope = ToolCallEnvelope::from_provider(call, "engine-test");
            let mut result = ToolResult::new(&envelope, ToolStatus::Succeeded, true, "ok".into());
            result.receipt_id = Some(receipt.into());
            result
        })
    }
}

#[tokio::test]
async fn repeated_exec_replans_with_the_matching_receipt_and_skips_siblings() {
    let probe = |id| tool(id, "exec", json!({"cmd":"probe"}));
    let batch = |calls| Response::sse(tool_stream(calls, "tool_calls", true));
    let provider = ScriptedProvider::start(vec![
        batch(vec![probe("first")]),
        batch(vec![
            probe("second"),
            tool("other", "exec", json!({"cmd":"other"})),
        ]),
        batch(vec![
            probe("third"),
            tool(
                "dependent",
                "write",
                json!({"path":"out", "content":"unexpected"}),
            ),
        ]),
        answer("Use the earlier observation."),
    ])
    .await;
    let mut harness = Harness::with_host(&provider, |_| Box::new(RepeatedExecHost));
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4);
    let events = harness.events();
    let results: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("tool_result"))
        .collect();
    assert_eq!(results.len(), 5);
    let messages = requests[3]["messages"].as_array().unwrap();
    for event in &results[3..] {
        assert_eq!(event.get("status"), Some(&json!("not_executed")));
        assert_eq!(event.get("executed"), Some(&json!(false)));
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["role"] == "tool"
                    && m.get("tool_call_id") == event.get("call_id")
                    && m.get("content") == event.get("text"))
                .count(),
            1
        );
    }
    let reason = results[3].get("text").unwrap().as_str().unwrap();
    assert!(reason.contains("Repeated exec blocked") && reason.contains("ev:102"));
    assert!(!reason.contains("ev:103"));
    assert_ne!(results[3].get("text"), results[4].get("text"));
}

#[tokio::test]
async fn repeated_exec_stops_on_recurrence_without_a_third_dispatch() {
    let responses = ["first", "second", "third", "fourth"]
        .into_iter()
        .map(|id| {
            Response::sse(tool_stream(
                vec![tool(id, "exec", json!({"cmd":"probe"}))],
                "tool_calls",
                true,
            ))
        })
        .collect();
    let provider = ScriptedProvider::start(responses).await;
    let mut harness = Harness::with_host(&provider, |_| Box::new(RepeatedExecHost));
    let error = harness.run().await.0.unwrap_err();
    assert!(
        error.contains("no progress") && error.contains("4 attempts"),
        "{error}"
    );
    assert_eq!(provider.finish().await.len(), 4);
    assert_eq!(
        harness
            .events()
            .iter()
            .filter(|e| e.kind() == Some("tool_result")
                && e.get("status") == Some(&json!("not_executed")))
            .count(),
        2
    );
}

#[tokio::test]
async fn completed_command_failure_keeps_a_reader_but_never_the_next_command() {
    verify_command_barrier("probe").await;
}

#[tokio::test]
async fn search_name_cannot_override_a_supervised_failure_or_release_a_writer() {
    verify_command_barrier("rg missing_symbol src/").await;
}

async fn verify_command_barrier(command: &'static str) {
    use crate::tools::{ToolCallEnvelope, ToolErrorKind, ToolResult};
    struct Host(&'static str);
    impl ToolHost for Host {
        fn execute<'a>(
            &'a self,
            call: &'a ToolCall,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
            Box::pin(async move {
                let envelope = ToolCallEnvelope::from_provider(call, "fixture");
                if call.name == "read" {
                    return ToolResult::new(&envelope, ToolStatus::Succeeded, true, "file".into());
                }
                assert_eq!(call.arguments["cmd"], self.0);
                let mut result = ToolResult::failed(
                    &envelope,
                    ToolErrorKind::Environment,
                    "[stderr]\nread error",
                );
                result.meta =
                    json!({"exit_code":1,"cancelled":false,"timed_out":false,"benign_exit":false});
                result
            })
        }
    }
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("probe", "exec", json!({"cmd":command})),
                tool("lookup", "read", json!({"path":"log.txt"})),
                tool("blocked", "exec", json!({"cmd":"publish"})),
                tool(
                    "blocked-write",
                    "write",
                    json!({"path":"out.txt","content":"new"}),
                ),
                tool("blocked-read", "read", json!({"path":"out.txt"})),
            ],
            "tool_calls",
            true,
        )),
        answer("Check the probe."),
    ])
    .await;
    let mut harness = Harness::with_host(&provider, |_| Box::new(Host(command)));
    let (result, output) = harness.run().await;
    result.unwrap();
    let statuses: Vec<_> = output
        .iter()
        .filter_map(|event| match event {
            EngineEvent::ToolResult(r) => Some(r.status),
            _ => None,
        })
        .collect();
    assert_eq!(
        statuses,
        [
            ToolStatus::Failed,
            ToolStatus::Succeeded,
            ToolStatus::NotExecuted,
            ToolStatus::NotExecuted,
            ToolStatus::NotExecuted
        ]
    );
    let requests = provider.finish().await;
    let replies = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 5);
    assert!(replies[0]["content"]
        .as_str()
        .unwrap()
        .contains("read error"));
    assert!(replies[2..]
        .iter()
        .all(|m| m["content"].as_str().unwrap().contains("did not start")));
}

#[tokio::test]
async fn incomplete_supervision_and_preflight_refusal_never_dispatch_a_dependent_change() {
    use crate::tools::{ToolCallEnvelope, ToolErrorKind, ToolResult};
    struct Host(bool);
    impl ToolHost for Host {
        fn execute<'a>(
            &'a self,
            call: &'a ToolCall,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
            Box::pin(async move {
                let envelope = ToolCallEnvelope::from_provider(call, "fixture");
                if call.name == "read" && !self.0 {
                    return ToolResult::new(&envelope, ToolStatus::Succeeded, true, "file".into());
                }
                assert_eq!(call.arguments["cmd"], "probe");
                if !self.0 {
                    return ToolResult::rejected(
                        &envelope,
                        ToolErrorKind::Environment,
                        "not started",
                    );
                }
                let mut result =
                    ToolResult::new(&envelope, ToolStatus::Uncertain, true, "lost".into());
                result.error_kind = Some(ToolErrorKind::Uncertain);
                result.meta = json!({"supervision_failed":true,"postcondition":"unknown"});
                result
            })
        }
    }
    for started in [false, true] {
        let provider = ScriptedProvider::start(vec![
            Response::sse(tool_stream(
                vec![
                    tool("probe", "exec", json!({"cmd":"probe"})),
                    tool("lookup", "read", json!({"path":"log.txt"})),
                    tool("blocked", "exec", json!({"cmd":"publish"})),
                ],
                "tool_calls",
                true,
            )),
            answer("Check the probe."),
        ])
        .await;
        let mut harness = Harness::with_host(&provider, |_| Box::new(Host(started)));
        let (result, output) = harness.run().await;
        result.unwrap();
        let statuses: Vec<_> = output
            .iter()
            .filter_map(|event| match event {
                EngineEvent::ToolResult(r) => Some(r.status),
                _ => None,
            })
            .collect();
        let expected = if started {
            [
                ToolStatus::Uncertain,
                ToolStatus::NotExecuted,
                ToolStatus::NotExecuted,
            ]
        } else {
            [
                ToolStatus::Rejected,
                ToolStatus::Succeeded,
                ToolStatus::NotExecuted,
            ]
        };
        assert_eq!(statuses, expected);
        let requests = provider.finish().await;
        assert_eq!(
            serde_json::to_string(&requests[1])
                .unwrap()
                .contains("Do not replay an uncertain change"),
            started
        );
    }
}

#[tokio::test]
async fn nonzero_exec_aborts_siblings_even_when_file_changes_are_uncertain() {
    use crate::tools::{ToolCallEnvelope, ToolErrorKind, ToolResult};

    struct CommandHost;
    impl ToolHost for CommandHost {
        fn execute<'a>(
            &'a self,
            call: &'a ToolCall,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
            Box::pin(async move {
                let code = match call.arguments["cmd"].as_str() {
                    Some("probe") => 0,
                    Some("build") => 1,
                    _ => panic!("a dependent call was dispatched after a failed command"),
                };
                let envelope = ToolCallEnvelope::from_provider(call, "engine-test");
                let mut result =
                    ToolResult::new(&envelope, ToolStatus::Uncertain, true, String::new());
                result.error_kind = Some(ToolErrorKind::Uncertain);
                result.meta = json!({
                    "exit_code":code, "postcondition":"unknown",
                    "benign_exit":false, "cancelled":false, "timed_out":false
                });
                result
            })
        }
    }

    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("probe", "exec", json!({"cmd":"probe"})),
                tool("build", "exec", json!({"cmd":"build"})),
                tool("dependent", "exec", json!({"cmd":"package"})),
            ],
            "tool_calls",
            true,
        )),
        answer("Inspect the failed build before packaging."),
    ])
    .await;
    let mut harness = Harness::with_host(&provider, |_| Box::new(CommandHost));
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    let events = harness.events();
    let results: Vec<_> = events
        .iter()
        .filter(|event| event.kind() == Some("tool_result"))
        .collect();
    assert_eq!(results.len(), 3);
    for (index, row) in results[..2].iter().enumerate() {
        assert_eq!(row.get("status"), Some(&json!("uncertain")));
        assert_eq!(row.get("meta").unwrap()["exit_code"], index);
    }
    assert_eq!(results[2].get("status"), Some(&json!("not_executed")));
    assert_eq!(results[2].get("executed"), Some(&json!(false)));
    assert!(requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool"
            && message["content"]
                .as_str()
                .unwrap()
                .contains("NOT executed; replan")));
}

#[test]
fn uncertain_exec_needs_a_real_failure_to_abort_siblings() {
    let result: crate::tools::ToolResult = serde_json::from_value(json!({
        "protocol":crate::tools::model::TOOL_RESULT_PROTOCOL, "call_id":"c",
        "tool":"exec", "status":"uncertain", "executed":true, "error_kind":"uncertain",
        "text":"[process exit code 1, failed]", "meta":{"exit_code":1}
    }))
    .unwrap();
    assert!(aborts_tool_batch(&result));
    for status in [ToolStatus::Uncertain, ToolStatus::Aborted] {
        let mut timeout = result.clone();
        timeout.status = status;
        timeout.error_kind = Some(crate::tools::ToolErrorKind::Timeout);
        timeout.meta = json!({"exit_code":null, "cancelled":true, "timed_out":true});
        assert!(aborts_tool_batch(&timeout));
        timeout.executed = false;
        assert!(!aborts_tool_batch(&timeout));
    }
    for field in [
        "benign_exit",
        "cancelled",
        "timed_out",
        "cancelled_after_action",
    ] {
        let mut other = result.clone();
        other.meta[field] = json!(true);
        assert!(!aborts_tool_batch(&other), "{field}");
    }
    for code in [json!(0), json!(null), json!("1")] {
        let mut other = result.clone();
        other.meta["exit_code"] = code;
        assert!(!aborts_tool_batch(&other));
    }
    let mut other = result.clone();
    other.status = ToolStatus::BenignNoMatch;
    assert!(!aborts_tool_batch(&other));
    other.status = ToolStatus::Failed;
    assert!(aborts_tool_batch(&other));
    other.executed = false;
    assert!(!aborts_tool_batch(&other));
    let mut other = result;
    other.name = "read".to_owned();
    assert!(!aborts_tool_batch(&other));
    // A remote failure qualified read-only does not abort siblings; an
    // unqualified remote failure (possible remote mutation) still does.
    let mut other = other;
    other.name = "mcp_call".to_owned();
    other.status = ToolStatus::Failed;
    other.error_kind = Some(crate::tools::ToolErrorKind::Network);
    other.executed = true;
    other.meta = json!({"remote_read_only": true, "remote_dispatch": "responded"});
    assert!(!aborts_tool_batch(&other));
    other.meta = json!({"remote_read_only": false, "remote_dispatch": "responded"});
    assert!(aborts_tool_batch(&other));
    other.meta = json!({});
    assert!(aborts_tool_batch(&other));
    other.meta = json!({"remote_read_only": "true", "remote_dispatch": "responded"});
    assert!(aborts_tool_batch(&other));
    other.meta = json!({"remote_read_only": true, "remote_dispatch": "unknown"});
    assert!(aborts_tool_batch(&other));
    other.name = "exec".to_owned();
    other.meta = json!({"remote_read_only": true, "remote_dispatch": "responded"});
    assert!(aborts_tool_batch(&other));
    // An uncertain MCP outcome aborts even when not executed and nominally
    // qualified: the remote effect may already be engaged.
    other.name = "mcp_call".to_owned();
    other.status = ToolStatus::Uncertain;
    other.executed = false;
    assert!(aborts_tool_batch(&other));
    // A recovered MCP failure with a lost/mistyped executed flag
    // (reconstructs as false) must not slip past the early return.
    other.status = ToolStatus::Failed;
    assert!(aborts_tool_batch(&other));
    // mcp_search is intrinsic: no dispatch state required. mcp_call is not.
    other.executed = true;
    other.name = "mcp_search".to_owned();
    other.meta = json!({"remote_read_only": true});
    assert!(!aborts_tool_batch(&other));
    other.name = "mcp_call".to_owned();
    assert!(aborts_tool_batch(&other));
    // Executed and error_kind both lost in reconstruction: still aborts.
    other.error_kind = None;
    other.executed = false;
    assert!(aborts_tool_batch(&other));
}

#[tokio::test]
async fn retry_attempts_consume_request_budget_before_any_extra_provider_call() {
    let provider = ScriptedProvider::start(vec![Response::http_error(500, "retryable")]).await;
    let mut harness = Harness::new(&provider);
    harness.engine.test_budget = Some(TurnBudget {
        max_steps: None,
        max_requests: Some(1),
        max_seconds: None,
    });
    harness.run().await.0.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    let events = harness.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("provider_request"))
            .count(),
        1
    );
    let budget = events
        .iter()
        .find(|event| event.kind() == Some("budget"))
        .unwrap();
    assert_eq!(budget.get("requests"), Some(&json!(1)));
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("budget")));
}

fn retry_notices(output: &[EngineEvent]) -> Vec<(&'static str, Option<u16>, u32, u64)> {
    output
        .iter()
        .filter_map(|event| match event {
            EngineEvent::ProviderRetry {
                class,
                status,
                attempt,
                delay_ms,
                retry_n,
            } => {
                assert!(*retry_n > 0);
                Some((*class, *status, *attempt, *delay_ms))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn service_retry_notices_cover_only_real_waits() {
    for (status, class, count) in [
        (503, "server", 5),
        (504, "timeout", 2),
        (524, "timeout", 8),
        (429, "rate_limit", 2),
        (500, "server", 0),
    ] {
        let n = if count == 0 { 1 } else { count };
        let body = if status == 429 {
            r#"{"error":{"code":"rate_limit_exceeded"}}"#
        } else {
            "busy"
        };
        let mut responses: Vec<_> = (0..n).map(|_| Response::http_error(status, body)).collect();
        let exhausted = matches!(status, 503 | 524);
        if exhausted {
            responses.push(Response::http_error(status, "busy"));
        } else {
            responses.push(answer("Recovered."));
        }
        let provider = ScriptedProvider::start(responses).await;
        let mut harness = Harness::new(&provider);
        let (result, output) = RETRY_WAIT_CAP
            .scope(Duration::from_millis(1), harness.run())
            .await;
        assert_eq!(result.is_err(), exhausted, "{status}: {result:?}");
        assert_eq!(provider.finish().await.len(), n + 1, "{status}");
        let waits = retry_notices(&output);
        assert_eq!(waits.len(), count, "{status}: {waits:?}");
        for (i, wait) in waits.into_iter().enumerate() {
            let cap = if status == 524 { 4 } else { 3 };
            assert_eq!(
                wait,
                (class, Some(status), i as u32 + 1, 1000 << i.min(cap))
            );
        }
    }
}

#[tokio::test]
async fn plain_http_errors_keep_checked_codes_in_live_and_durable_rows() {
    for (status, body, expected) in [
        (401, "bad login", Some("invalid_api_key")),
        (
            401,
            r#"{"error":{"code":"insufficient_quota"}}"#,
            Some("invalid_api_key"),
        ),
        (
            403,
            r#"{"error":{"code":"echoed-private-value"}}"#,
            Some("invalid_api_key"),
        ),
        (
            403,
            r#"{"error":{"code":"model_not_found"}}"#,
            Some("model_not_found"),
        ),
        (404, "no such model", Some("model_not_found")),
        (
            400,
            r#"{"error":{"code":400,"message":"API key not valid.","status":"INVALID_ARGUMENT","details":[{"reason":"API_KEY_INVALID","domain":"googleapis.com"}]}}"#,
            Some("invalid_api_key"),
        ),
        (
            400,
            r#"{"error":{"code":400,"message":"API_KEY_INVALID","status":"INVALID_ARGUMENT"}}"#,
            None,
        ),
        (
            400,
            r#"{"error":{"code":"context_length_exceeded"}}"#,
            Some("context_length_exceeded"),
        ),
        (
            400,
            r#"{"code":"invalid_api_key","error":{"code":"model_not_found"}}"#,
            None,
        ),
        (400, r#"{"error":{"code":"echoed-private-value"}}"#, None),
    ] {
        let provider = ScriptedProvider::start(vec![Response::http_error(status, body)]).await;
        let mut harness = Harness::new(&provider);
        let (result, output) = harness.run().await;
        assert!(result.is_err());
        assert_eq!(provider.finish().await.len(), 1);
        assert!(
            output.iter().any(
                |e| matches!(e, EngineEvent::Error { provider_code, http_status, .. }
            if provider_code.as_deref() == expected && *http_status == Some(status))
            ),
            "{status} {expected:?}"
        );
        let rows = harness.events();
        let row = rows.iter().find(|e| e.kind() == Some("error")).unwrap();
        assert_eq!(row.get("http_status"), Some(&json!(status)));
        assert_eq!(row.get("provider_code").and_then(Value::as_str), expected);
    }
}

#[test]
fn diagnostic_codes_do_not_classify_retries() {
    use crate::provider::ProviderError;
    for (status, expected) in [
        (429, "rate_limit_exceeded"),
        (503, "server_error"),
        (599, "server_error"),
    ] {
        let err = ProviderError::Http {
            status,
            body: "unknown".into(),
            retry_after: None,
        };
        let before = err.retry_class();
        assert_eq!(err.diagnostic_code().as_deref(), Some(expected));
        assert_eq!(err.responses_code(), None);
        assert_eq!(err.retry_class(), before);
    }
    let stall = ProviderError::Stall {
        phase: "first content",
        seconds: 90,
    };
    assert_eq!(stall.terminal_classification().as_str(), "stall");
    assert_eq!(stall.diagnostic_code(), None);
}

#[tokio::test]
async fn setup_524_does_not_override_explicit_turn_limits() {
    for (requests, seconds, expected) in [(Some(1), None, "requests"), (None, Some(1), "wall_time")]
    {
        let mut failure = Response::http_error(524, "gateway timeout");
        failure.extra_headers = "Retry-After: 60\r\n";
        let provider = ScriptedProvider::start(vec![failure]).await;
        let mut harness = Harness::new(&provider);
        harness.engine.test_budget = Some(TurnBudget {
            max_steps: None,
            max_requests: requests,
            max_seconds: seconds,
        });
        let (result, output) = harness.run().await;
        result.unwrap();
        assert!(output.contains(&EngineEvent::TurnEnded {
            reason: "budget".into(),
            axis: Some(expected),
        }));
        assert_eq!(provider.finish().await.len(), 1);
        let events = harness.events();
        assert_eq!(
            events
                .iter()
                .filter(|e| e.kind() == Some("provider_request"))
                .count(),
            1
        );
        let limit = events.iter().find(|e| e.kind() == Some("budget")).unwrap();
        assert_eq!(limit.get("axis"), Some(&json!(expected)));
    }
}

#[tokio::test]
async fn setup_524_after_settled_tool_calls_retries_and_recovers() {
    // Regression (live HTTP 524 from a gateway after tool calls):
    // a setup-stage failure produced no stream and no new calls, so
    // the settled prior calls must not block the retry budget.
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool("call-1", "read", json!({"path": "a.txt"}))],
            "tool_calls",
            true,
        )),
        Response::http_error(524, "gateway timeout"),
        answer("recovered\n\n"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let (result, output) = harness.run().await;
    result.unwrap();
    assert_eq!(provider.finish().await.len(), 3);
    let events = harness.events();
    let retry = events
        .iter()
        .find(|event| event.kind() == Some("retry"))
        .expect("setup retry row");
    assert_eq!(retry.get("stage"), Some(&json!("setup")));
    assert_eq!(retry.get("class"), Some(&json!("server")));
    assert!(events.iter().any(|e| e.kind() == Some("note")
        && e.get("text")
            .and_then(Value::as_str)
            .is_some_and(|s| s == "The service is slow to answer. Kepik will retry automatically. You can stop at any time.")));
    assert!(output.contains(&EngineEvent::AssistantCommitted {
        text: "recovered\n\n".into()
    }));
}

#[tokio::test]
async fn setup_524_after_progress_keeps_the_backoff_ramp_without_repeating_note_or_tool() {
    let provider = ScriptedProvider::start(vec![
        Response::http_error(524, "gateway timeout"),
        Response::sse(tool_stream(
            vec![tool("call-1", "read", json!({"path": "a.txt"}))],
            "tool_calls",
            true,
        )),
        Response::http_error(524, "gateway timeout"),
        answer("recovered\n\n"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let (result, output) = harness.run().await;
    result.unwrap();
    let waits: Vec<_> = output
        .iter()
        .filter_map(|event| match event {
            EngineEvent::ProviderRetry {
                class: "timeout",
                status: Some(524),
                attempt,
                delay_ms,
                ..
            } => Some((*attempt, *delay_ms)),
            _ => None,
        })
        .collect();
    // The per-request attempt count restarts after progress, but the objective
    // ramp must keep climbing: 1s then 2s, never 1s forever. A repeated 1s is
    // how a long turn hammers a gateway that is already timing out.
    assert_eq!(waits, [(1, 1000), (1, 2000)]);
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0], requests[1]);
    assert_eq!(requests[2], requests[3]);
    assert_ne!(requests[0], requests[2]);
    let events = harness.events();
    let retries: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("retry"))
        .collect();
    assert_eq!(retries.len(), 2);
    for (n, row) in retries.iter().enumerate() {
        assert_eq!(row.get("retry"), Some(&json!(n + 1)));
        assert_eq!(row.get("attempt"), (n > 0).then_some(&json!(1)));
        let expected = if n == 0 { 1_000 } else { 2_000 };
        assert_eq!(row.get("delay_ms"), Some(&json!(expected)));
    }
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind() == Some("note")
                && e.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s == "The service is slow to answer. Kepik will retry automatically. You can stop at any time."))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind() == Some("tool_result"))
            .count(),
        1
    );
}

#[tokio::test]
async fn setup_server_extra_retries_recover_past_shared_budget() {
    // Exhaust both finite budgets before a typed 524 on the same follow-up.
    let mut responses = vec![Response::sse(tool_stream(
        vec![tool("call-1", "read", json!({"path": "a.txt"}))],
        "tool_calls",
        true,
    ))];
    for _ in 0..5 {
        responses.push(Response::http_error(500, "gateway busy"));
    }
    responses.push(Response::http_error(524, "gateway timeout"));
    responses.push(answer("finally\n\n"));
    let provider = ScriptedProvider::start(responses).await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let (result, output) = harness.run().await;
    result.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 8);
    assert!(requests[1..].iter().all(|body| body == &requests[1]));
    let events = harness.events();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind() == Some("tool_result"))
            .count(),
        1
    );
    let retries: Vec<_> = events
        .iter()
        .filter(|event| event.kind() == Some("retry"))
        .collect();
    assert_eq!(retries.len(), 6, "{retries:?}");
    for (n, row) in retries.iter().enumerate() {
        assert_eq!(row.get("retry"), Some(&json!(n + 1)));
        assert_eq!(row.get("billing_risk"), Some(&json!("unknown")));
    }
    let counts: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("provider_request"))
        .map(|e| e.get("retry").unwrap().as_u64().unwrap())
        .collect();
    assert_eq!(counts, [0, 0, 1, 2, 3, 4, 5, 6]);
    assert!(retries
        .iter()
        .all(|row| row.get("stage") == Some(&json!("setup"))));
    assert!(output.contains(&EngineEvent::AssistantCommitted {
        text: "finally\n\n".into()
    }));
}

#[tokio::test]
async fn setup_retry_respects_provider_delays_and_rejects_ambiguous_headers() {
    for (status, headers) in [
        (429, "Retry-After: 80\r\n"),
        (503, "Retry-After: 16\r\n"),
        (524, "Retry-After: private_marker\r\n"),
        (524, "Retry-After: 2\r\nRetry-After: 3\r\n"),
        (429, "Retry-After: private_marker\r\n"),
        (429, "Retry-After: 2\r\nRetry-After: 3\r\n"),
    ] {
        let mut failure = Response::http_error(status, "busy");
        failure.extra_headers = headers;
        let provider = ScriptedProvider::start(vec![failure]).await;
        let mut harness = Harness::new(&provider);
        let (result, _) = harness.run().await;
        let error = result.unwrap_err();
        assert!(error.contains(&status.to_string()), "{error}");
        assert!(!error.contains("private_marker"));
        assert_eq!(provider.finish().await.len(), 1);
        let events = harness.events();
        assert!(!events.iter().any(|e| e.kind() == Some("retry")));
        assert!(!format!("{events:?}").contains("private_marker"));
    }

    let mut gateway = Response::http_error(503, "busy");
    gateway.extra_headers = "Retry-After: 2\r\n";
    let provider = ScriptedProvider::start(vec![gateway, answer("Recovered.")]).await;
    let mut harness = Harness::new(&provider);
    let start = std::time::Instant::now();
    harness.run().await.0.unwrap();
    assert!(start.elapsed() >= Duration::from_secs(2));
    assert_eq!(provider.finish().await.len(), 2);
}

#[tokio::test]
async fn short_rate_limit_after_tools_retries_only_the_follow_up() {
    let mut limit = Response::http_error(429, "busy");
    limit.extra_headers = "Retry-After: 1\r\n";
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool("read_0", "read", json!({"path":"a.txt"}))],
            "tool_calls",
            true,
        )),
        limit,
        answer("Finished."),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "fixture-content").unwrap();
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1]["messages"], requests[2]["messages"]);
    assert!(requests[2]["messages"]
        .to_string()
        .contains("fixture-content"));
    let events = harness.events();
    let count = |kind| events.iter().filter(|e| e.kind() == Some(kind)).count();
    assert_eq!(count("retry"), 1);
    assert_eq!(count("tool_result"), 1);
}

#[tokio::test]
async fn a_fresh_read_after_pressure_is_not_a_repeat() {
    let mut replies = Vec::new();
    for (n, file) in (0..8).chain([0, 0]).enumerate() {
        let args = json!({"path":format!("{file}.txt"),"offset":1,"limit":40 - n});
        replies.push(Response::sse(tool_stream(
            vec![tool(&format!("r{n}"), "read", args)],
            "tool_calls",
            true,
        )));
    }
    replies.push(answer("Finished."));
    let provider = ScriptedProvider::start(replies).await;
    let mut harness = Harness::new(&provider);
    for file in 0..8 {
        std::fs::write(
            harness.workspace.path().join(format!("{file}.txt")),
            (1..=40)
                .map(|line| format!("evidence-{file}-{line}-{}\n", "a".repeat(90)))
                .collect::<String>(),
        )
        .unwrap();
    }
    let spine = Arc::new(
        context_pipeline::ContextPipeline::open(
            context_pipeline::ContextSpineConfig { enabled: true },
            harness.home.path(),
            harness.workspace.path(),
            "engine-test",
        )
        .unwrap(),
    );
    spine.set_window_override(1_048_576);
    spine.set_target_input_tokens(Some(4096));
    harness.engine.context_spine = Some(spine);
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 11);
    // A compact preview can keep the first line. Check the actual body.
    assert_eq!(json_string_occurrences(&requests[1], "evidence-0-20-"), 1);
    assert_eq!(json_string_occurrences(&requests[8], "evidence-0-20-"), 0);
    assert_eq!(json_string_occurrences(&requests[9], "evidence-0-20-"), 1);
    assert_eq!(
        json_string_occurrences(&requests[10], "You requested overlapping lines"),
        0
    );
}

#[tokio::test]
async fn two_explicit_rate_limits_after_a_read_do_not_repeat_it_or_retry_a_quota() {
    let limit = || Response::http_error(429, r#"{"error":{"code":"rate_limit_exceeded"}}"#);
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool("read_0", "read", json!({"path":"a.txt"}))],
            "tool_calls",
            true,
        )),
        limit(),
        limit(),
        answer("Finished."),
        Response::http_error(429, r#"{"error":{"code":"insufficient_quota"}}"#),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "once").unwrap();
    RETRY_WAIT_CAP
        .scope(Duration::from_millis(1), async {
            harness.run().await.0.unwrap();
            assert!(harness
                .run()
                .await
                .0
                .unwrap_err()
                .contains("insufficient_quota"));
        })
        .await;
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 5);
    assert_eq!(requests[1]["messages"], requests[2]["messages"]);
    assert_eq!(requests[2]["messages"], requests[3]["messages"]);
    let events = harness.events();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind() == Some("tool_result"))
            .count(),
        1
    );
    let waits: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("retry"))
        .map(|e| e.get("delay_ms").unwrap().as_u64().unwrap())
        .collect();
    assert_eq!(waits, [1000, 2000]);
}

#[tokio::test]
async fn bare_rate_limit_retries_once_on_fresh_requests_and_never_after_tools() {
    for after_tools in [false, true] {
        let mut responses = Vec::new();
        if after_tools {
            responses.push(Response::sse(tool_stream(
                vec![tool("read_0", "read", json!({"path": "a.txt"}))],
                "tool_calls",
                true,
            )));
        } else {
            responses.push(Response::http_error(429, "temporary overload"));
        }
        responses.push(Response::http_error(429, "retry in one second"));
        let provider = ScriptedProvider::start(responses).await;
        let mut harness = Harness::new(&provider);
        std::fs::write(harness.workspace.path().join("a.txt"), "hello").unwrap();
        let (result, _) = harness.run().await;
        assert!(result.unwrap_err().contains("429"));
        assert_eq!(provider.finish().await.len(), 2);
        let events = harness.events();
        let count = |kind| events.iter().filter(|e| e.kind() == Some(kind)).count();
        assert_eq!(count("retry"), usize::from(!after_tools));
        assert_eq!(count("provider_request"), 2);
        assert_eq!(count("tool_result"), usize::from(after_tools));
    }
}

#[tokio::test]
async fn cancellation_during_retry_backoff_starts_no_second_request() {
    check_retry_stop(Response::http_error(429, "busy"), false).await;
}

#[tokio::test]
async fn setup_524_wait_honors_both_stop_modes() {
    for stop_after_message in [false, true] {
        let mut failure = Response::http_error(524, "gateway timeout");
        failure.extra_headers = "Retry-After: 60\r\n";
        check_retry_stop(failure, stop_after_message).await;
    }
}

async fn check_retry_stop(failure: Response, stop_after_message: bool) {
    let provider = ScriptedProvider::start(vec![failure]).await;
    let mut harness = Harness::new(&provider);
    let cancellation = TurnCancellation::default();
    let home = harness.home.path().to_path_buf();
    let cancelled = cancellation.clone();
    let stop = async move {
        timeout(DEADLINE, async {
            loop {
                let events = Journal::open_existing(&home, "engine-test")
                    .unwrap()
                    .read_all()
                    .unwrap();
                if let Some(row) = events.iter().find(|event| event.kind() == Some("retry")) {
                    if stop_after_message {
                        assert_eq!(row.get("delay_ms"), Some(&json!(60_000)));
                        cancelled.request_message();
                    } else {
                        cancelled.request_now();
                    }
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    };
    let run = harness
        .engine
        .chat_events_cancellable("retry", &cancellation, |_| {});
    let (result, ()) = timeout(DEADLINE, async { tokio::join!(run, stop) })
        .await
        .unwrap();
    result.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    let events = harness.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("provider_request"))
            .count(),
        1
    );
    assert_eq!(
        events.last().unwrap().get("reason"),
        Some(&json!("interrupted"))
    );
}

#[tokio::test]
async fn empty_tool_call_id_refuses_batch_before_any_effect() {
    // CAP-03 mutation pin (finalize_pending_id_collision): a SINGLE id-less
    // tool call must be refused by the EMPTY-id guard specifically — the
    // repeated-id guard cannot catch a lone empty id. No action/tool_result
    // may be journaled and no effect may run.
    let mut idless = tool("", "read", json!({"path": "a.txt"}));
    idless.as_object_mut().unwrap().remove("id");
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![idless],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let (result, output) = harness.run().await;
    assert!(result
        .unwrap_err()
        .contains("missing or repeated tool call id"));
    assert_failed(&output);
    assert_journal(
        &harness.events(),
        &["turn_start", "user", "error", "turn_end"],
        "error",
    );
    provider.finish().await;
}

#[tokio::test]
async fn two_idless_tool_calls_refuse_batch_before_any_effect() {
    // CAP-03 mutation pin (finalize_pending_id_collision): the oracle
    // fabricates 'call_0' for every id-less slot (kern/client.py:674), so two
    // id-less calls collide. Rust passes empty ids through and refuses the
    // whole batch before any journal/dispatch.
    let mut first = tool("", "read", json!({"path": "a.txt"}));
    first.as_object_mut().unwrap().remove("id");
    let mut second = tool("", "read", json!({"path": "a.txt"}));
    second.as_object_mut().unwrap().remove("id");
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![first, second],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let (result, output) = harness.run().await;
    assert!(result
        .unwrap_err()
        .contains("missing or repeated tool call id"));
    assert_failed(&output);
    assert_journal(
        &harness.events(),
        &["turn_start", "user", "error", "turn_end"],
        "error",
    );
    provider.finish().await;
}

#[tokio::test]
async fn http500_overloaded_setup_retries_journal_billed_unknown() {
    // CAP-03 mutation pin (http500_overloaded_treated_free): the exact Python
    // incident shape — HTTP 500 'overloaded' at setup — must journal every
    // retry as billed:true / billing_risk:unknown / class:server. The oracle's
    // gateway regex treats this as free; Rust never consults body text.
    let provider = ScriptedProvider::start(vec![
        Response::http_error(500, "server overloaded"),
        Response::http_error(500, "server overloaded"),
        answer("ok"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    harness.run().await.0.unwrap();
    let events = harness.events();
    let retries = events
        .iter()
        .filter(|event| event.kind() == Some("retry"))
        .collect::<Vec<_>>();
    assert_eq!(retries.len(), 2);
    for retry in retries {
        assert_eq!(retry.get("billed"), Some(&json!(true)));
        assert_eq!(retry.get("billing_risk"), Some(&json!("unknown")));
        assert_eq!(retry.get("class"), Some(&json!("server")));
        assert_eq!(retry.get("stage"), Some(&json!("setup")));
    }
    assert_eq!(provider.finish().await.len(), 3);
}

#[cfg(unix)]
#[tokio::test]
async fn exec_truncation_pointer_reaches_the_provider_tool_message() {
    // CAP-03 exec_offload_dead_code engine companion: the ChatMessage{role:
    // "tool"} pushed to the provider must carry the resolvable spill pointer
    // and retrieval recipe, identical to the durable receipt text.
    use std::os::unix::fs::PermissionsExt;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let bwrap = home.path().join("bwrap-fixture");
    std::fs::write(
        &bwrap,
        b"#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
    let sandbox = crate::tools::SandboxConfig::with_bwrap(
        workspace.path(),
        home.path(),
        Some(bwrap),
        crate::tools::NetworkMode::Isolated,
    )
    .unwrap();
    let supervisor =
        crate::tools::ProcessSupervisor::new(sandbox, home.path().join("processes")).unwrap();
    let journal = Journal::new(home.path(), "exec-pointer").unwrap();
    let host_journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "exec-pointer").unwrap(),
    ));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "exec-pointer")
        .unwrap()
        .with_approval_timeout(DEADLINE)
        .with_process_supervisor(supervisor);
    let approvals = host.approvals();
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool(
                "c1",
                "exec",
                json!({"cmd": "i=0; while [ $i -lt 13000 ]; do printf x; i=$((i+1)); done"}),
            )],
            "tool_calls",
            true,
        )),
        answer("recovered"),
    ])
    .await;
    let mut engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
    );
    let approver = tokio::spawn(async move {
        for _ in 0..500 {
            if let Some(request) = approvals.pending().first() {
                approvals
                    .respond(&request.approval_id, ApprovalDecision::Allow)
                    .unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("exec approval never arrived");
    });
    let mut output = Vec::new();
    timeout(
        Duration::from_secs(10),
        engine.chat_events("inspect", |event| output.push(event)),
    )
    .await
    .expect("engine turn deadline")
    .unwrap();
    approver.await.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2);
    let events = Journal::open_existing(home.path(), "exec-pointer")
        .unwrap()
        .read_all()
        .unwrap();
    let receipt = events
        .iter()
        .find(|event| event.kind() == Some("tool_result"))
        .unwrap();
    let output_path = receipt.get("meta").unwrap()["output_path"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(receipt
        .get("text")
        .unwrap()
        .as_str()
        .unwrap()
        .contains(&output_path));
    let tool_message = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool")
        .expect("provider must receive the tool receipt");
    let content = tool_message["content"].as_str().unwrap();
    assert!(
        content.contains(&output_path),
        "model-visible tool text must carry the resolvable spill pointer"
    );
    assert!(content.contains("retrieve without re-running"));
    assert!(std::fs::read_to_string(&output_path).unwrap().len() >= 13_000);
}

#[tokio::test]
async fn argument_refusal_does_not_abort_valid_siblings() {
    let mut malformed = tool("bad", "edit", json!({}));
    malformed["function"]["arguments"] = json!("[]");
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![malformed, tool("good", "read", json!({"path":"a.txt"}))],
            "tool_calls",
            true,
        )),
        answer("read completed"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "valid").unwrap();
    let (result, output) = harness.run().await;
    result.unwrap();
    provider.finish().await;
    assert!(output.iter().any(|event| matches!(event, EngineEvent::ToolResult(result) if result.call_id == "call_4_1" && result.executed && result.status == ToolStatus::Succeeded)));
    assert!(!harness
        .events()
        .iter()
        .any(|event| event.get("status") == Some(&json!("not_executed"))));
}

#[tokio::test]
async fn reopening_engine_preserves_tool_batch_messages_without_duplicate_actions() {
    let mut body = tool_stream(
        vec![
            tool("a", "read", json!({"path":"a.txt"})),
            tool("b", "read", json!({"path":"b.txt"})),
        ],
        "tool_calls",
        true,
    );
    body.insert_str(
        0,
        &frame(json!({"choices":[{"delta":{"content":"Checking files."}}]})),
    );
    let provider = ScriptedProvider::start(vec![Response::sse(body), answer("Finished.")]).await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "a").unwrap();
    std::fs::write(harness.workspace.path().join("b.txt"), "b").unwrap();
    harness.run().await.0.unwrap();
    provider.finish().await;
    let before = harness.engine.messages.clone();
    let assistant = harness
        .events()
        .into_iter()
        .find(|event| event.kind() == Some("assistant"))
        .unwrap();
    let position = assistant.n().unwrap();
    let calls = assistant.get("tool_calls").unwrap().as_array().unwrap();
    assert_eq!(calls[0]["id"], format!("call_{position}_0"));
    assert_eq!(calls[1]["id"], format!("call_{position}_1"));
    assert_eq!(calls[0]["provider_id"], "a");
    assert_eq!(calls[1]["provider_id"], "b");
    let reopened = Engine::new_with_workspace(
        harness.home.path(),
        "engine-test",
        harness.workspace.path(),
        "http://127.0.0.1:1",
        "",
        "test-model",
    )
    .unwrap();
    assert_eq!(reopened.messages, before);
    assert_eq!(reopened.messages.len(), 5);
    assert_eq!(reopened.messages[1].content, "Checking files.");
    assert_eq!(reopened.messages[1].tool_calls.as_ref().unwrap().len(), 2);
    assert_eq!(reopened.messages.last().unwrap().content, "Finished.");
}

#[tokio::test]
async fn tool_call_continues_with_tool_result_and_finishes_truthfully() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool("call-1", "read", json!({"path": "a.txt"}))],
            "tool_calls",
            true,
        )),
        answer("done\n\n"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let (result, output) = harness.run().await;
    result.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0]["messages"],
        json!([
            {"role": "system", "content": PROJECT_INSTRUCTIONS},
            {"role": "user", "content": "inspect"}
        ])
    );
    assert_eq!(
        requests[1]["messages"][2],
        json!({
            "role": "assistant", "content": "", "tool_calls": [{
                "id": "call_4_0", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"a.txt\"}"}
            }]
        })
    );
    assert_eq!(requests[1]["messages"][3]["role"], "tool");
    assert_eq!(requests[1]["messages"][3]["tool_call_id"], "call_4_0");
    let tool_text = requests[1]["messages"][3]["content"].as_str().unwrap();
    assert!(tool_text.contains("  (1 lines, showing 1-1)\n    1\thello"));
    assert!(output.contains(&EngineEvent::AssistantCommitted {
        text: "done\n\n".into()
    }));
    assert_journal(
        &harness.events(),
        &[
            "turn_start",
            "user",
            "assistant",
            "action",
            "effect_started",
            "tool_result",
            "assistant",
            "turn_end",
        ],
        "done",
    );
    let receipt = output
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolResult(result) => Some(result),
            _ => None,
        })
        .unwrap();
    assert_eq!(receipt.status, ToolStatus::Succeeded);
    assert!(receipt.executed);
    assert_eq!(receipt.receipt_id.as_deref(), Some("ev:7"));
    assert_eq!(harness.events()[7].get("action_id").unwrap(), "ev:5");
}

/// The clarification gate through a real scripted provider: the model calls
/// `ask`, the test answers through the broker, and the NEXT provider request
/// carries that answer as the tool result.
#[tokio::test]
async fn ask_gate_delivers_the_answer_to_the_next_provider_request() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool(
                "ask-1",
                "ask",
                json!({
                    "question": "Which retry bound?",
                    "why_blocking": "it changes the public API",
                    "options": [{"label": "keep 3", "consequence": "no caller changes"}],
                    "default": "keep 3",
                    "consequence_of_default": "the bound stays undocumented",
                    "evidence_of_investigation": "searched src/ and docs/; neither defines the retry bound"
                }),
            )],
            "tool_calls",
            true,
        )),
        answer("done\n\n"),
    ])
    .await;
    let (mut harness, broker) = Harness::with_question_broker(&provider);
    // Subscribe before the turn starts: a broadcast only reaches receivers
    // that already exist.
    let mut posed = broker.subscribe();
    let responder = broker.clone();
    let answerer = tokio::spawn(async move {
        let request = posed.recv().await.expect("the engine posed the question");
        assert!(request.question.contains("retry bound"), "{request:?}");
        assert!(responder.respond(&request.id, "raise it to 5").unwrap());
    });
    let (result, output) = harness.run().await;
    result.unwrap();
    answerer.await.unwrap();

    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2, "one continuation after the answer");
    let names: Vec<&str> = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"ask"), "ask must be advertised: {names:?}");
    let tool_message = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == json!("tool"))
        .expect("tool continuation message");
    assert!(
        tool_message["content"]
            .as_str()
            .unwrap()
            .contains("raise it to 5"),
        "{tool_message}"
    );

    let events = harness.events();
    let kinds: Vec<&str> = events.iter().filter_map(|event| event.kind()).collect();
    for expected in ["ask_request", "clarification", "ask_response"] {
        assert!(kinds.contains(&expected), "{expected} missing: {kinds:?}");
    }
    let clarification = events
        .iter()
        .find(|event| event.kind() == Some("clarification"))
        .unwrap();
    assert_eq!(clarification.get("resolution"), Some(&json!("answered")));
    assert_eq!(
        clarification.get("question"),
        Some(&json!("Which retry bound?"))
    );
    assert!(output.contains(&EngineEvent::AssistantCommitted {
        text: "done\n\n".into()
    }));
}

#[tokio::test]
async fn step_budget_stops_before_second_provider_request_without_synthesis() {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![tool("budget-call", "read", json!({"path": "missing.txt"}))],
        "tool_calls",
        true,
    ))])
    .await;
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let journal = Journal::new(home.path(), "budget-test").unwrap();
    let host_journal = Arc::new(Mutex::new(
        Journal::new(home.path(), "budget-test").unwrap(),
    ));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "budget-test").unwrap();
    let mut engine = Engine::with_parts_and_budget(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(&provider.url, "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
        TurnBudget {
            max_steps: Some(1),
            max_requests: None,
            max_seconds: None,
        },
    );
    engine.chat_events("budget", |_| {}).await.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 1);
    let events = Journal::open_existing(home.path(), "budget-test")
        .unwrap()
        .read_all()
        .unwrap();
    assert!(events.iter().any(|event| event.kind() == Some("budget")));
    assert_eq!(events.last().unwrap().get("reason"), Some(&json!("budget")));
    crate::trace_contract::assert_case("budget", &events);
}

#[tokio::test]
async fn seam_a_injects_steering_only_into_the_next_provider_view() {
    let provider = ScriptedProvider::start(vec![answer("done")]).await;
    let mut harness = Harness::new(&provider);
    harness
        .engine
        .steering_queue()
        .enqueue(SteeringItem {
            qid: "q-steer".into(),
            cqid: "cq-steer".into(),
            text: "steer now".into(),
            has_media: false,
            queued_ts: 1,
            queued_by: "test".into(),
            origin_client: Some("client".into()),
            origin_session: Some("engine-test".into()),
        })
        .unwrap();
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]["messages"],
        json!([
            {"role": "system", "content": PROJECT_INSTRUCTIONS},
            {"role": "user", "content": "inspect"},
            {"role": "user", "content": "steer now"}
        ])
    );
    let events = harness.events();
    assert_eq!(events[2].kind(), Some("user"));
    assert_eq!(events[2].get("steer"), Some(&json!(true)));
    assert_eq!(events[2].get("steer_qid"), Some(&json!("q-steer")));
    let claim_id = events[2]
        .get("steer_claim_id")
        .and_then(Value::as_str)
        .expect("the steering user row cites its claim");
    assert_eq!(events[2].get("steer_revision"), Some(&json!(1)));
    assert_eq!(events[3].kind(), Some("steer"));
    assert_eq!(events[3].get("op"), Some(&json!("inject")));
    assert_eq!(events[3].get("claim_id"), Some(&json!(claim_id)));
    assert_eq!(events[3].get("revision"), Some(&json!(1)));
    assert_eq!(events[2].get("turn_id"), events[3].get("turn_id"));
    crate::trace_contract::assert_case("steering", &events);
}

/// Claims through the local port are one-at-a-time and keep FIFO order in
/// the model-visible transcript when several items are queued.
#[tokio::test]
async fn seam_a_claims_queued_steering_one_at_a_time_in_fifo_order() {
    let provider = ScriptedProvider::start(vec![answer("done")]).await;
    let mut harness = Harness::new(&provider);
    for qid in ["q_first", "q_second"] {
        harness
            .engine
            .steering_queue()
            .enqueue(steer_item(qid))
            .unwrap();
    }
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    let roles = requests[0]["messages"].as_array().unwrap();
    assert_eq!(
        roles
            .iter()
            .filter(|message| message["role"] != "system")
            .map(|message| message["content"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["inspect", "steer q_first", "steer q_second"]
    );
    let steer_rows = harness
        .events()
        .into_iter()
        .filter(|event| event.kind() == Some("steer"))
        .collect::<Vec<_>>();
    assert_eq!(steer_rows.len(), 2);
    assert_eq!(steer_rows[0].get("qid"), Some(&json!("q_first")));
    assert_eq!(steer_rows[1].get("qid"), Some(&json!("q_second")));
    assert_ne!(
        steer_rows[0].get("claim_id"),
        steer_rows[1].get("claim_id"),
        "each delivery has its own claim identity"
    );
}

/// A claim port that grants an item, then claims a second one, counts calls
/// so a test can prove the engine stops right after a failed delivery.
struct FailingDelivery {
    inner: SteeringQueue,
}

impl crate::steering::SteeringClaimPort for FailingDelivery {
    fn has_pending(&self) -> crate::steering::PortFuture<'_, bool> {
        self.inner.has_pending()
    }

    fn claim_next(
        &self,
        request: SeamClaimRequest,
    ) -> crate::steering::PortFuture<'_, Option<ClaimGrant>> {
        self.inner.claim_next(request)
    }

    fn claim_failed(&self, grant: ClaimGrant) -> crate::steering::PortFuture<'_, ()> {
        self.inner.claim_failed(grant)
    }

    fn delivered(&self, _delivery: SteeringDelivery) -> crate::steering::PortFuture<'_, ()> {
        Box::pin(async { Err(std::io::Error::other("injected ack failure")) })
    }
}

/// Slice B: after the steering `user` row is durable, a failed delivery
/// acknowledgement must halt the turn before any provider request. The claim
/// is not requeued (the durable `user` row proves delivery).
#[tokio::test]
async fn failed_delivery_ack_halts_before_the_provider_request() {
    let provider = ScriptedProvider::start(vec![answer("never requested")]).await;
    let mut harness = Harness::new(&provider);
    let queue = SteeringQueue::default();
    queue.enqueue(steer_item("q-ack")).unwrap();
    harness.engine.steering_port = std::sync::Arc::new(FailingDelivery {
        inner: queue.clone(),
    });
    let error = harness.run().await.0.unwrap_err();
    drop(provider);
    assert!(error.contains("injected ack failure"), "{error}");
    let events = harness.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.kind() == Some("steer")
                    || (event.kind() == Some("user") && event.get("steer_qid").is_some())
            })
            .count(),
        2,
        "the user and steer rows are durable before the failed ack"
    );
    assert!(!events
        .iter()
        .any(|event| event.kind() == Some("provider_request")));
    assert!(!events.iter().any(|event| event.kind() == Some("turn_end")));
    let delivered = queue.claim_next(SeamClaimRequest {
        turn_id: "t".into(),
        seam: "A".into(),
    });
    assert!(
        delivered.await.unwrap().is_none(),
        "a failed ack must not requeue the delivered claim"
    );
}

#[tokio::test]
async fn seam_c_continues_after_complete_assistant_message() {
    let provider = ScriptedProvider::start(vec![
        answer("first").pause_after_first_event(Duration::from_millis(250)),
        answer("second"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let steering = harness.engine.steering_queue();
    let run = harness.run();
    let inject = async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        steering
            .enqueue(SteeringItem {
                qid: "q-c".into(),
                cqid: "cq-c".into(),
                text: "continue".into(),
                has_media: false,
                queued_ts: 1,
                queued_by: "test".into(),
                origin_client: None,
                origin_session: Some("engine-test".into()),
            })
            .unwrap();
    };
    let ((result, _), ()) = tokio::join!(run, inject);
    result.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1]["messages"].as_array().unwrap().last().unwrap()["content"],
        "continue"
    );
    let events = harness.events();
    assert!(events.iter().any(|event| {
        event.kind() == Some("steer")
            && event.get("qid") == Some(&json!("q-c"))
            && event.get("seam") == Some(&json!("C"))
    }));
}

#[tokio::test]
async fn multiple_tool_calls_produce_two_receipts_before_next_iteration() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![
                tool("a", "read", json!({"path": "a.txt"})),
                tool("b", "read", json!({"path": "b.txt"})),
            ],
            "tool_calls",
            true,
        )),
        answer("both"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "a\n").unwrap();
    std::fs::write(harness.workspace.path().join("b.txt"), "b\n").unwrap();
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(
        requests[1]["messages"][2]["tool_calls"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(requests[1]["messages"][3]["tool_call_id"], "call_4_0");
    assert_eq!(requests[1]["messages"][4]["tool_call_id"], "call_4_1");
    assert!(requests[1]["messages"][3]["content"]
        .as_str()
        .unwrap()
        .contains("    1\ta"));
    assert!(requests[1]["messages"][4]["content"]
        .as_str()
        .unwrap()
        .contains("    1\tb"));
    crate::trace_contract::assert_case("tool_batch", &harness.events());
    assert_journal(
        &harness.events(),
        &[
            "turn_start",
            "user",
            "assistant",
            "action",
            "effect_started",
            "tool_result",
            "action",
            "effect_started",
            "tool_result",
            "assistant",
            "turn_end",
        ],
        "done",
    );
}

#[tokio::test]
async fn denied_edit_continues_with_denied_result_without_mutation() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool(
                "edit-1",
                "edit",
                json!({"path": "a.txt", "old_str": "old\n", "new_str": "new\n"}),
            )],
            "tool_calls",
            true,
        )),
        answer("Edit refused; file unchanged."),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "old\n").unwrap();
    let approvals = harness.approvals.clone();
    let mut requests = approvals.subscribe();
    let deny = async {
        let request = timeout(DEADLINE, requests.recv())
            .await
            .expect("approval request deadline")
            .unwrap();
        assert_eq!(request.call_id, "call_4_0");
        assert!(approvals
            .respond(&request.approval_id, ApprovalDecision::Deny)
            .unwrap());
        assert!(!approvals
            .respond(&request.approval_id, ApprovalDecision::Allow)
            .unwrap());
    };
    let ((result, output), ()) = tokio::join!(harness.run(), deny);
    result.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["messages"][3]["tool_call_id"], "call_4_0");
    assert_eq!(requests[1]["messages"][3]["content"], "denied by user");
    assert_eq!(
        std::fs::read_to_string(harness.workspace.path().join("a.txt")).unwrap(),
        "old\n"
    );
    assert!(harness.approvals.pending().is_empty());
    assert!(output.contains(&EngineEvent::AssistantCommitted {
        text: "Edit refused; file unchanged.".into()
    }));
    let events = harness.events();
    assert_journal(
        &events,
        &[
            "turn_start",
            "user",
            "assistant",
            "approve_request",
            "approve_response",
            "action",
            "tool_result",
            "assistant",
            "turn_end",
        ],
        "done",
    );
    assert_eq!(events[6].get("decision").unwrap(), "deny");
    assert_eq!(events[8].get("status").unwrap(), "denied");
    assert_eq!(events[8].get("executed").unwrap(), false);
    crate::trace_contract::assert_case("approval_denied", &events);
}

#[tokio::test]
async fn responses_retries_only_the_replan_after_confirmed_skips() {
    let batch = |ids: &[&str]| {
        let mut output = Vec::new();
        let mut body = String::new();
        for (index, id) in ids.iter().enumerate() {
            let args = json!({"cmd":"probe"}).to_string();
            let item_id = format!("fc_{id}");
            let item = json!({"type":"function_call","id":item_id,"call_id":id,
                "name":"exec","namespace":"kepik","arguments":args});
            body += &frame(
                json!({"type":"response.output_item.added","output_index":index,"item":item}),
            );
            body += &frame(
                json!({"type":"response.function_call_arguments.done","item_id":item_id,
                "output_index":index,"arguments":args}),
            );
            output.push(item);
        }
        body += &frame(
            json!({"type":"response.completed","response":{"status":"completed","output":output}}),
        );
        Response::sse(body)
    };
    let provider = ScriptedProvider::start(vec![
        batch(&["first"]),
        batch(&["second"]),
        batch(&["blocked", "skipped"]),
        Response::sse(frame(json!({"type":"error","error":{"code":"server_error"}}))),
        Response::sse(frame(json!({"type":"response.output_text.delta","delta":"Earlier result."}))
            + &frame(json!({"type":"response.completed","response":{"status":"completed","output":[]}}))),
    ]).await;
    let mut h = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
    h.engine.client = h.engine.client.with_stateless_tools(Default::default());
    // This host panics on any dispatch beyond the first two.
    h.engine.tool_host = Box::new(RepeatedExecHost);
    h.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 5);
    assert_eq!(requests[3], requests[4]);
    let events = h.events();
    assert_eq!(
        events.iter().filter(|e| e.kind() == Some("retry")).count(),
        1
    );
    let receipts: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("tool_result"))
        .collect();
    assert_eq!(receipts.len(), 4);
    assert!(receipts[2..]
        .iter()
        .all(|e| e.get("status") == Some(&json!("not_executed"))
            && e.get("executed") == Some(&json!(false))));
}

#[tokio::test]
async fn resumed_plan_reminder_reaches_request_without_leaking_to_new_prompt() {
    // A linked turn at the threshold must start without a reminder.
    // Carrying four steps must still trigger one after a new observation.
    for age in [4, 5] {
        let provider = ScriptedProvider::start(vec![
            Response::sse(tool_stream(
                vec![tool("fresh", "read", json!({"path":"entry.txt"}))],
                "tool_calls",
                true,
            )),
            answer("First reply."),
            answer("Second reply."),
        ])
        .await;
        let mut h = Harness::new(&provider);
        std::fs::write(h.workspace.path().join("entry.txt"), "New entry").unwrap();
        h.engine.session_skills = Some(crate::SkillCatalog::default());
        let journal = &mut h.engine.journal;
        journal
            .emit("turn_start", json!({"turn_id":"old"}))
            .unwrap();
        journal
            .emit("user", json!({"turn_id":"old","text":"Inspect."}))
            .unwrap();
        journal
            .emit(
                "todo",
                json!({"turn_id":"old","items":[{"id":"s1","text":"Review","status":"active"}]}),
            )
            .unwrap();
        for i in 0..age {
            journal
                .emit(
                    "provider_done",
                    json!({"turn_id":"old","request_id":format!("r{i}")}),
                )
                .unwrap();
        }
        journal
            .emit("turn_end", json!({"turn_id":"old","reason":"interrupted"}))
            .unwrap();
        h.engine
            .continue_events_cancellable("old", &TurnCancellation::default(), |_| {})
            .await
            .unwrap();
        h.engine.chat("Different objective.").await.unwrap();
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 3);
        let resumed = requests[0].to_string();
        assert!(!resumed.contains("Continue the existing objective"));
        assert!(!resumed.contains("Plan unchanged"));
        assert!(resumed.contains("Inspect."));
        assert_eq!(
            requests[1]
                .to_string()
                .contains("Plan unchanged for 5 steps"),
            age == 4
        );
        assert!(!requests[2].to_string().contains("Plan unchanged"));
    }
}

#[tokio::test]
async fn unverified_commit_preserves_progress_and_only_rewrites_final_reply() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(text_tool_stream(
            "Inspecting. ",
            vec![tool("r", "read", json!({"path":"a.txt"}))],
        )),
        Response::sse(text_tool_stream(
            "Editing. ",
            vec![tool(
                "w",
                "write",
                json!({"path":"proof.rs","content":"one write"}),
            )],
        )),
        answer("Done! All tests pass."),
    ])
    .await;
    let mut h = Harness::new(&provider);
    std::fs::write(h.workspace.path().join("a.txt"), "hello").unwrap();
    h.engine.tool_host = Box::new(RuntimeToolHost::for_project(
        Arc::new(Mutex::new(
            Journal::new(h.home.path(), "engine-test").unwrap(),
        )),
        FsTool::new(h.workspace.path()).unwrap(),
        "engine-test",
    ));
    h.engine.effects_scope = EffectsScope::WriteEdit;
    let (result, output) = h.run().await;
    result.unwrap();
    assert_eq!(provider.finish().await.len(), 3);
    let events = h.events();
    let messages: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("assistant"))
        .map(|e| e.get("text").unwrap().as_str().unwrap())
        .collect();
    assert_eq!(messages.len(), 3);
    assert!(messages[2].starts_with("[Unverified]"));
    assert!(messages[2].contains("missing_check_receipt"));
    assert!(messages[2].ends_with("Done! All tests pass."));
    assert_eq!(&messages[..2], &["Inspecting. ", "Editing. "]);
    assert!(output.contains(&EngineEvent::AssistantCommitted {
        text: messages.concat()
    }));
}

#[tokio::test]
async fn responses_retries_only_the_follow_up_after_a_settled_write() {
    let args = json!({"path":"proof.rs","content":"one write"}).to_string();
    let item = json!({"type":"function_call","id":"fc_test","call_id":"wire_write",
        "name":"write","namespace":"kepik","arguments":args});
    let reason = json!({"type":"reasoning","id":"rs_test","encrypted_content":"opaque_test"});
    let write = [
        json!({"type":"response.output_item.added","output_index":1,"item":item}),
        json!({"type":"response.function_call_arguments.done","item_id":"fc_test","arguments":args}),
        json!({"type":"response.completed","response":{"status":"completed","output":[reason,item]}}),
    ];
    let provider = ScriptedProvider::start(vec![
        Response::sse(write.into_iter().map(frame).collect()),
        Response::sse(frame(json!({"type":"error","error":{"code":"server_error","message":"never-echo"}}))),
        Response::sse(frame(json!({"type":"response.output_text.delta","delta":"Done."}))
            + &frame(json!({"type":"response.completed","response":{"status":"completed","output":[]}}))),
    ]).await;
    let mut h = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
    h.engine.client = h.engine.client.with_stateless_tools(Default::default());
    h.engine.tool_host = Box::new(RuntimeToolHost::for_project(
        Arc::new(Mutex::new(
            Journal::new(h.home.path(), "engine-test").unwrap(),
        )),
        FsTool::new(h.workspace.path()).unwrap(),
        "engine-test",
    ));
    h.engine.effects_scope = EffectsScope::WriteEdit;
    let (result, output) = h.run().await;
    result.unwrap();
    assert_eq!(
        std::fs::read_to_string(h.workspace.path().join("proof.rs")).unwrap(),
        "one write"
    );
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[1], requests[2],
        "retry must reuse the prepared context"
    );
    let input = requests[2]["input"].as_array().unwrap();
    assert!(input.contains(&reason));
    assert!(input
        .iter()
        .any(|item| item["type"] == "function_call_output" && item["call_id"] == "wire_write"));
    let events = h.events();
    for kind in [
        "action",
        "effect_started",
        "tool_result",
        "retry",
        "turn_end",
    ] {
        assert_eq!(
            events.iter().filter(|e| e.kind() == Some(kind)).count(),
            1,
            "{kind}"
        );
    }
    assert!(output
        .iter()
        .any(|e| matches!(e, EngineEvent::AssistantDelta { text } if text == "Done.")));
    // The response recovered, but a write without an independent check
    // still cannot pass the engine's completion gate.
    assert_eq!(
        events.last().unwrap().get("reason"),
        Some(&json!("unverified"))
    );
    assert!(!output
        .iter()
        .any(|e| matches!(e, EngineEvent::Error { .. })));
    let journal = format!("{events:?}");
    assert!(!journal.contains("never-echo") && !journal.contains("opaque_test"));
}

#[tokio::test]
async fn responses_never_restarts_visible_text_or_summary() {
    for visible in [
        json!({"type":"response.output_text.delta","delta":"partial"}),
        json!({"type":"response.reasoning_summary_text.delta","delta":"summary"}),
    ] {
        let provider = ScriptedProvider::start(vec![Response::sse(
            frame(visible) + &frame(json!({"type":"error","code":"server_error"})),
        )])
        .await;
        let mut h = Harness::with_protocol(&provider, ProviderProtocol::OpenAiResponses);
        assert!(h.run().await.0.unwrap_err().contains("server_error"));
        let events = h.events();
        assert!(!events.iter().any(|row| row.kind() == Some("retry")));
        assert_eq!(events.last().unwrap().get("reason"), Some(&json!("error")));
        assert_eq!(provider.finish().await.len(), 1);
    }
}

#[tokio::test]
async fn provider_failure_after_tool_is_terminal_and_not_success() {
    // Stream-stage failure (not setup): the effect barrier still
    // applies here — a failed stream may have produced calls whose
    // effects cannot be proven settled, so no retry. Setup-stage
    // failures are covered by
    // `setup_524_after_settled_tool_calls_retries_and_recovers`.
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(
            vec![tool("call-1", "read", json!({"path": "a.txt"}))],
            "tool_calls",
            true,
        )),
        Response::sse(format!(
            "data: {}\n\n",
            json!({"error": {"message": "fixture failure"}})
        )),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let (result, output) = harness.run().await;
    assert!(result.unwrap_err().contains("fixture failure"));
    crate::trace_contract::assert_case("provider_failure", &harness.events());
    assert!(!output
        .iter()
        .any(|event| matches!(event, EngineEvent::AssistantCommitted { .. })));
    assert_journal(
        &harness.events(),
        &[
            "turn_start",
            "user",
            "assistant",
            "action",
            "effect_started",
            "tool_result",
            "error",
            "turn_end",
        ],
        "error",
    );
    assert_eq!(provider.finish().await.len(), 2);
}

#[tokio::test]
async fn provider_error_after_visible_text_preserves_partial_artifact_without_success() {
    let body = format!(
        "{}{}data: {{\"error\":{{\"message\":\"mid-stream failure\"}}}}\n\n",
        frame(json!({"choices": [{"delta": {"content": "partial"}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": null}]})),
    );
    // D2: a mid-stream provider Error is a retryable server-class fault (Python
    // `stage=provider`); the fixture repeats the failing body for the full retry
    // budget so the terminal error keeps its message and the partial artifact is
    // still preserved.
    let responses = (0..4).map(|_| Response::sse(body.clone())).collect();
    let provider = ScriptedProvider::start(responses).await;
    let mut harness = Harness::new(&provider);
    let (result, output) = harness.run().await;
    assert!(result.unwrap_err().contains("mid-stream failure"));
    assert!(!output
        .iter()
        .any(|event| matches!(event, EngineEvent::AssistantCommitted { .. })));
    assert_eq!(
        output
            .iter()
            .filter(|event| matches!(event, EngineEvent::TurnEnded { .. }))
            .count(),
        1
    );
    let events = harness.events();
    assert!(events.iter().any(|event| {
        event.kind() == Some("assistant")
            && event.get("partial") == Some(&json!(true))
            && event.get("text") == Some(&json!("partial"))
    }));
    assert_eq!(events.last().unwrap().kind(), Some("turn_end"));
    assert_ne!(events.last().unwrap().get("reason"), Some(&json!("done")));
    provider.finish().await;
}

/// P10: a provider-specific finish reason (`content_filter`, and every other
/// reason mapped to `FinishReason::Other`) COMPLETES the turn with its partial
/// text, exactly as the Python oracle does — only an explicit `length`
/// truncation stays a failed turn. Pinned because the engine-level alignment
/// was landed at merge time without a regression test (audit A4, caveat 1).
#[tokio::test]
async fn content_filter_finish_completes_with_salvage_text() {
    let body = format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": "kept text"}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "content_filter"}]})),
    );
    let provider = ScriptedProvider::start(vec![Response::sse(body)]).await;
    let mut harness = Harness::new(&provider);
    let (result, output) = harness.run().await;
    result.expect("content_filter must complete the turn, not fail it");
    assert!(
        output
            .iter()
            .any(|event| matches!(event, EngineEvent::AssistantCommitted { .. })),
        "assistant must commit on content_filter: {output:?}"
    );
    let events = harness.events();
    let done = events
        .iter()
        .find(|event| event.kind() == Some("provider_done"))
        .expect("provider_done fact");
    assert_eq!(done.get("finish_reason"), Some(&json!("other")));
    let assistant = events
        .iter()
        .find(|event| event.kind() == Some("assistant"))
        .expect("assistant event");
    assert_eq!(assistant.get("text"), Some(&json!("kept text")));
    assert_ne!(assistant.get("interrupted"), Some(&json!(true)));
    let _ = provider.finish().await;
}

tokio::task_local! {
    // Scale only the sleep, after journaling the actual retry schedule.
    pub(super) static RETRY_WAIT_CAP: Duration;
}

fn failed_connect_engine() -> (Engine, TempDir, TempDir) {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let journal = Journal::new(home.path(), "retry-test").unwrap();
    let host_journal = Arc::new(Mutex::new(Journal::new(home.path(), "retry-test").unwrap()));
    let host = RuntimeToolHost::new(host_journal, workspace.path(), "retry-test").unwrap();
    // The fixture is intentionally pointed at a closed local port. This
    // validates classification/budget without any network dependency.
    let engine = Engine::with_parts(
        journal,
        FsTool::new(workspace.path()).unwrap(),
        ProviderClient::with_protocol(FAILED_CONNECT_ENDPOINT, "", ProviderProtocol::OpenAi),
        Box::new(host),
        "test-model",
    );
    (engine, home, workspace)
}

pub(super) async fn failed_connect_trace() -> (EngineError, Vec<JournalEvent>, Vec<EngineEvent>) {
    let (mut engine, home, _workspace) = failed_connect_engine();
    let mut output = Vec::new();
    let run = engine.chat_events("retry", |event| output.push(event));
    let error = timeout(
        Duration::from_secs(5),
        RETRY_WAIT_CAP.scope(Duration::from_millis(1), run),
    )
    .await
    .expect("connect failure deadline")
    .unwrap_err();
    assert!(error.to_string().contains("after 5 retries"), "{error}");
    let events = Journal::open_existing(home.path(), "retry-test")
        .unwrap()
        .read_all()
        .unwrap();
    (error, events, output)
}

#[tokio::test]
async fn a_disconnected_turn_can_stop_before_reconnecting() {
    for boundary in [false, true] {
        let (mut engine, home, _workspace) = failed_connect_engine();
        let cancel = TurnCancellation::default();
        let run = engine.chat_events_cancellable("retry", &cancel, |_| {});
        let rows = || {
            Journal::open_existing(home.path(), "retry-test")
                .unwrap()
                .read_all()
                .unwrap()
        };
        let stop = async {
            loop {
                if rows().iter().any(|e| e.kind() == Some("retry")) {
                    if boundary {
                        cancel.request_message();
                    } else {
                        cancel.request_now();
                    }
                    return tokio::time::Instant::now();
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let (result, stopped) = timeout(Duration::from_secs(5), async { tokio::join!(run, stop) })
            .await
            .unwrap();
        result.unwrap();
        assert!(
            stopped.elapsed() < Duration::from_millis(800),
            "stop waited out the one-second backoff"
        );
        let events = rows();
        assert_eq!(
            events
                .iter()
                .filter(|e| e.kind() == Some("provider_request"))
                .count(),
            1
        );
        assert_eq!(
            events.last().unwrap().get("reason"),
            Some(&json!("interrupted"))
        );
    }
}

#[tokio::test]
async fn provider_transport_setup_failure_retries_with_durable_fact() {
    let (_, events, output) = failed_connect_trace().await;
    assert_eq!(
        retry_notices(&output),
        [
            ("transport", None, 1, 1000),
            ("transport", None, 2, 2000),
            ("transport", None, 3, 4000),
            ("transport", None, 4, 8000),
            ("transport", None, 5, 8000),
        ]
    );
    crate::trace_contract::assert_case("retry", &events);
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("retry"))
            .count(),
        5
    );
}

#[tokio::test]
async fn cancellation_preserves_partial_text_and_emits_one_interrupted_terminal() {
    let body = format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": "partial"}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    );
    let provider = ScriptedProvider::start(vec![
        Response::sse(body).pause_after_first_event(Duration::from_millis(250))
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let cancellation = TurnCancellation::default();
    let cancelled = cancellation.clone();
    let mut output = Vec::new();
    let run = async {
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |event| output.push(event))
            .await
            .map_err(|error| error.to_string())
    };
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(cancelled.cancel());
    };
    let (result, ()) = tokio::join!(run, cancel);
    result.unwrap();
    assert!(output.contains(&EngineEvent::AssistantCommitted {
        text: "partial".into(),
    }));
    assert_eq!(
            output
                .iter()
                .filter(|event| matches!(event, EngineEvent::TurnEnded { reason, .. } if reason == "interrupted"))
                .count(),
            1
        );
    assert!(
        matches!(
            output.last(),
            Some(EngineEvent::Phase(PhaseObservation {
                phase: TurnPhase::Failed,
                ..
            }))
        ),
        "the last frame is the failed-terminal phase observation"
    );
    let events = harness.events();
    assert_journal(
        &events,
        &["turn_start", "user", "assistant", "turn_end"],
        "interrupted",
    );
    let assistant = events
        .iter()
        .find(|event| event.kind() == Some("assistant"))
        .unwrap();
    assert_eq!(assistant.get("text"), Some(&json!("partial")));
    assert_eq!(assistant.get("partial"), Some(&json!(true)));
    assert_eq!(
        events.last().unwrap().get("status"),
        Some(&json!("cancelled"))
    );
    let _ = provider.finish().await;
    crate::trace_contract::assert_case("interruption", &events);
}

#[tokio::test]
async fn now_cancel_mid_stream_records_provider_cancelled_and_recovers_as_interrupted() {
    let body = format!(
        "{}{}data: [DONE]\n\n",
        frame(json!({"choices": [{"delta": {"content": "partial"}}]})),
        frame(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
    );
    let provider = ScriptedProvider::start(vec![
        Response::sse(body).pause_after_first_event(Duration::from_millis(250))
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let cancellation = TurnCancellation::default();
    let cancelled = cancellation.clone();
    let run = async {
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |_| {})
            .await
            .map_err(|error| error.to_string())
    };
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(cancelled.cancel());
    };
    let (result, ()) = tokio::join!(run, cancel);
    result.unwrap();
    let events = harness.events();
    let request = events
        .iter()
        .find(|event| event.kind() == Some("provider_request"))
        .and_then(|event| event.get("request_id"))
        .cloned()
        .expect("request journalled");
    let cancelled_event = events
        .iter()
        .find(|event| event.kind() == Some("provider_cancelled"))
        .expect("a mid-stream hard cancel must record the request as cancelled");
    assert_eq!(cancelled_event.get("request_id"), Some(&request));
    assert_eq!(cancelled_event.get("stage"), Some(&json!("stream")));
    assert_eq!(
        cancelled_event.get("outcome"),
        Some(&json!("cancelled_locally_remote_outcome_unknown"))
    );
    let summary = crate::recovery::recover_events(&events).unwrap();
    assert_eq!(
        summary.disposition,
        crate::recovery::RecoveryDisposition::Interrupted
    );
    assert!(!summary.requires_operator_review(), "{summary:?}");
    let _ = provider.finish().await;
}

#[tokio::test]
async fn message_stop_after_first_dispatch_skips_remaining_calls_and_closes_turn() {
    stop_after_first_dispatch(TurnCancellation::request_message).await;
}

#[tokio::test]
async fn now_after_first_dispatch_skips_remaining_calls_and_recovers_as_interrupted() {
    stop_after_first_dispatch(TurnCancellation::request_now).await;
}

async fn stop_after_first_dispatch(stop_turn: fn(&TurnCancellation) -> bool) {
    // Contract B2: a message-stop arriving between sibling dispatches must
    // not execute any unstarted call, must give each exactly one truthful
    // not-executed receipt, and must not start a later provider request.
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![
            tool("call-b2-a", "read", json!({"path": "a.txt"})),
            tool("call-b2-b", "read", json!({"path": "b.txt"})),
            tool("call-b2-c", "read", json!({"path": "c.txt"})),
        ],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "alpha").unwrap();
    std::fs::write(harness.workspace.path().join("b.txt"), "beta").unwrap();
    std::fs::write(harness.workspace.path().join("c.txt"), "gamma").unwrap();
    let cancellation = TurnCancellation::default();
    let stop = cancellation.clone();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    let first_fired = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let fired_sink = first_fired.clone();
    harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, move |event| {
            // Fire the message-stop exactly when the FIRST tool result of the
            // batch is observed — the between-siblings window (contract B2).
            // Call ids are engine-internal after the batch rewrite, so match
            // the first result event rather than a fixture id.
            if let EngineEvent::ToolResult(_) = &event {
                let mut fired = fired_sink.lock().unwrap();
                if fired.is_empty() {
                    assert!(stop_turn(&stop));
                }
                fired.push(());
            }
            sink.lock().unwrap().push(event);
        })
        .await
        .unwrap();
    let output = seen.lock().unwrap().clone();
    let results: Vec<_> = output
        .iter()
        .filter_map(|event| {
            if let EngineEvent::ToolResult(result) = event {
                Some(result.clone())
            } else {
                None
            }
        })
        .collect();
    // The callback observed at least the first result event; the stop request
    // itself was issued only once (idempotent guard above).
    assert!(!first_fired.lock().unwrap().is_empty());
    // The first receipt is the FileSlate-served read of a.txt (no filesystem
    // effect, executed=false); the stop then arrived between dispatches, so
    // BOTH remaining siblings are skipped with truthful not-executed receipts.
    // The engine rewrites fixture ids to internal call_4_* identities.
    assert_eq!(results.len(), 3);
    assert!(
        !results[0].executed,
        "first receipt is the FileSlate-served read of a.txt"
    );
    for result in &results[1..] {
        assert!(!result.executed);
        assert_eq!(result.status, ToolStatus::NotExecuted);
        assert_eq!(result.meta["replan"], true);
        assert!(result.receipt_id.is_some());
    }
    // No second provider request: the scripted provider has one response and
    // the turn must end without consuming a second one.
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 1);
    // Exactly one terminal.
    assert_eq!(
        output
            .iter()
            .filter(|event| matches!(event, EngineEvent::TurnEnded { reason, .. } if reason == "interrupted"))
            .count(),
        1
    );
    // The journal records the durable batch: one action row per attempted
    // call, one effect-start boundary for the dispatched call, and the
    // interrupted boundary assistant.
    let events = harness.events();
    // Textless tool batch: no salvageable text, so the only assistant is the
    // journaled batch itself; the boundary is the interrupted terminal.
    let assistants = events
        .iter()
        .filter(|event| event.kind() == Some("assistant"))
        .count();
    assert_eq!(assistants, 1);
    let turn_end = events
        .iter()
        .find(|event| event.kind() == Some("turn_end"))
        .expect("turn_end recorded");
    assert_eq!(turn_end.get("reason"), Some(&json!("interrupted")));
    assert_eq!(turn_end.get("status"), Some(&json!("cancelled")));
    let recovery = crate::recovery::recover_events(&events).unwrap();
    assert_eq!(
        recovery.disposition,
        crate::recovery::RecoveryDisposition::Interrupted,
        "the durable prewarmed read receipt must settle the started call"
    );
    assert!(!recovery.requires_operator_review(), "{recovery:?}");
    let reason = if cancellation.is_now() {
        "turn cancelled before this call"
    } else {
        "message stop requested before this call"
    };
    for result in &results[1..] {
        assert!(result.text.contains(reason));
        assert!(!result.text.contains("sibling call failed"));
    }
    assert_journal(
        &events,
        &[
            "turn_start",
            "user",
            "assistant",
            "action",
            "effect_started",
            "tool_result",
            "action",
            "tool_result",
            "action",
            "tool_result",
            "turn_end",
        ],
        "interrupted",
    );
    crate::trace_contract::assert_case("message_stop", &events);
}

#[tokio::test]
async fn message_stop_requested_after_everything_committed_changes_nothing() {
    // Contract B2 negative: a stop requested after the turn's work is fully
    // committed must not duplicate events or add a second terminal.
    let provider = ScriptedProvider::start(vec![answer("done.")]).await;
    let mut harness = Harness::new(&provider);
    let cancellation = TurnCancellation::default();
    let stop = cancellation.clone();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, move |event| {
            if let EngineEvent::TurnEnded { .. } = event {
                stop.request_message();
            }
            sink.lock().unwrap().push(event);
        })
        .await
        .unwrap();
    let output = seen.lock().unwrap().clone();
    assert_eq!(
        output
            .iter()
            .filter(
                |event| matches!(event, EngineEvent::TurnEnded { reason, .. } if reason == "done")
            )
            .count(),
        1
    );
    assert!(!output.iter().any(
        |event| matches!(event, EngineEvent::TurnEnded { reason, .. } if reason == "interrupted")
    ));
    let events = harness.events();
    assert_journal(
        &events,
        &["turn_start", "user", "assistant", "turn_end"],
        "done",
    );
}

fn assistant_texts(events: &[JournalEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|event| event.kind() == Some("assistant"))
        .map(|event| {
            event
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

#[tokio::test]
async fn now_after_durable_text_batch_before_first_dispatch_does_not_duplicate_text() {
    // Contract B1 (a): the batch assistant already committed "Looking now."
    // durably. A hard cancel between that commit and call 0 must not re-journal
    // the text as a partial salvage, and preserved/discarded must be truthful.
    let provider = ScriptedProvider::start(vec![Response::sse(text_tool_stream(
        "Looking now.",
        vec![tool("call-b1-a", "read", json!({"path": "a.txt"}))],
    ))])
    .await;
    let cancellation = TurnCancellation::default();
    let trigger = cancellation.clone();
    let mut harness = Harness::with_host(&provider, move |inner| {
        Box::new(NowAfterDurableBatch {
            inner,
            cancellation: trigger,
        })
    });
    std::fs::write(harness.workspace.path().join("a.txt"), "alpha").unwrap();
    let mut output = Vec::new();
    harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, |event| output.push(event))
        .await
        .unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    let results = output
        .iter()
        .filter_map(|event| match event {
            EngineEvent::ToolResult(result) => Some(result.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 1);
    assert!(!results[0].executed);
    assert_eq!(results[0].status, ToolStatus::NotExecuted);
    // The TUI replaces its live text with AssistantCommitted, so the observer
    // still sees the whole turn exactly once.
    assert_eq!(
        output
            .iter()
            .filter(|event| matches!(event, EngineEvent::AssistantCommitted { text } if text == "Looking now."))
            .count(),
        1
    );
    let events = harness.events();
    assert_eq!(assistant_texts(&events), vec!["Looking now.".to_owned()]);
    // The cancelled-before-dispatch call is still an attempt: it gets one
    // action row and one truthful not-executed terminal receipt, but no
    // external work crossed the effect-start boundary.
    let actions = events
        .iter()
        .filter(|event| event.kind() == Some("action"))
        .collect::<Vec<_>>();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].get("executed"), Some(&json!(false)));
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("effect_started"))
            .count(),
        0
    );
    let turn_end = events.last().unwrap();
    assert_eq!(turn_end.get("reason"), Some(&json!("interrupted")));
    assert_eq!(turn_end.get("partial"), Some(&json!(false)));
    assert_eq!(
        turn_end.get("preserved"),
        Some(&json!(["assistant_message"]))
    );
    assert_eq!(
        turn_end.get("discarded"),
        Some(&json!([results[0].call_id]))
    );
    assert_journal(
        &events,
        &[
            "turn_start",
            "user",
            "assistant",
            "action",
            "tool_result",
            "turn_end",
        ],
        "interrupted",
    );
    crate::trace_contract::assert_case("cancel_after_batch", &events);
}

#[tokio::test]
async fn message_stop_after_durable_batch_before_first_dispatch_settles_both_calls() {
    // Keep the real non-effect receipt writer, but no read prewarm or executor.
    // A host dispatch must fail the test independently of what a receipt says.
    struct ReceiptOnlyHost(RuntimeToolHost);

    impl ToolHost for ReceiptOnlyHost {
        fn owns_receipts(&self) -> bool {
            true
        }

        fn record_not_executed(
            &self,
            call: &crate::provider::ToolCall,
            reason: &str,
        ) -> std::io::Result<crate::tools::ToolResult> {
            self.0.record_not_executed(call, reason)
        }

        fn execute<'a>(
            &'a self,
            call: &'a crate::provider::ToolCall,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>,
        > {
            panic!("unexpected dispatch of {}", call.id);
        }

        fn execute_cancellable<'a>(
            &'a self,
            call: &'a crate::provider::ToolCall,
            _cancellation: &'a TurnCancellation,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = crate::tools::ToolResult> + Send + 'a>,
        > {
            self.execute(call)
        }
    }

    let provider_ids = ["message-stop-a", "message-stop-b"];
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![
            tool(provider_ids[0], "read", json!({"path": "a.txt"})),
            tool(provider_ids[1], "read", json!({"path": "b.txt"})),
        ],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::with_host(&provider, |host| Box::new(ReceiptOnlyHost(host)));
    let home = harness.home.path().to_owned();
    let cancellation = TurnCancellation::default();
    let mut output = Vec::new();
    let mut call_ids = Vec::new();
    timeout(
        DEADLINE,
        harness
            .engine
            .chat_events_cancellable("inspect", &cancellation, |event| {
                if matches!(&event, EngineEvent::Phase(frame) if frame.phase == TurnPhase::ToolBatch)
                {
                    let committed = Journal::open_existing(&home, "engine-test")
                        .unwrap()
                        .read_all()
                        .unwrap();
                    let batch = committed.last().unwrap();
                    assert_eq!(batch.kind(), Some("assistant"));
                    let calls = batch.get("tool_calls").unwrap().as_array().unwrap();
                    assert_eq!(calls.len(), provider_ids.len());
                    for (call, provider_id) in calls.iter().zip(provider_ids) {
                        assert_eq!(call["provider_id"], provider_id);
                        assert_eq!(call["name"], "read");
                        // Match receipts to the journaled identities, not the
                        // fixture IDs, which the engine rewrites.
                        call_ids.push(call["id"].as_str().unwrap().to_owned());
                    }
                    assert_ne!(call_ids[0], call_ids[1]);
                    assert!(cancellation.request_message());
                }
                output.push(event);
            }),
    )
    .await
    .expect("engine turn deadline")
    .unwrap();
    assert_eq!(call_ids.len(), 2);
    assert_eq!(provider.finish().await.len(), 1);

    let events = harness.events();
    assert_journal(
        &events,
        &[
            "turn_start",
            "user",
            "assistant",
            "action",
            "tool_result",
            "action",
            "tool_result",
            "turn_end",
        ],
        "interrupted",
    );
    assert_eq!(
        events
            .iter()
            .filter(|row| row.kind() == Some("provider_request"))
            .count(),
        1,
        "the engine never started a second model request"
    );
    let terminals: Vec<_> = output
        .iter()
        .filter_map(|event| match event {
            EngineEvent::TurnEnded { reason, .. } => Some(reason.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(terminals, ["interrupted"]);

    let results: Vec<_> = output
        .iter()
        .filter_map(|event| match event {
            EngineEvent::ToolResult(result) => Some(result),
            _ => None,
        })
        .collect();
    let receipts = events
        .iter()
        .filter(|row| row.kind() == Some("tool_result"));
    assert_eq!(results.len(), 2);
    for ((call_id, result), receipt) in call_ids.iter().zip(results).zip(receipts) {
        assert_eq!(&result.call_id, call_id);
        assert_eq!(result.status, ToolStatus::NotExecuted);
        assert!(!result.executed);
        assert!(result
            .text
            .contains("message stop requested before this call"));
        assert_eq!(receipt.get("call_id"), Some(&json!(call_id)));
        assert_eq!(receipt.get("tool"), Some(&json!("read")));
        assert_eq!(receipt.get("status"), Some(&json!("not_executed")));
        assert_eq!(receipt.get("executed"), Some(&json!(false)));
        assert_eq!(result.receipt_id, receipt.n().map(|n| format!("ev:{n}")));
    }

    // Despite the action rows, recovery sees settled non-effects, not work
    // to resume. The exact journal shape above also excludes effect_started.
    let recovery = crate::recovery::recover_events(&events).unwrap();
    assert_eq!(
        recovery.disposition,
        crate::recovery::RecoveryDisposition::Interrupted
    );
    assert_eq!(recovery.completed_call_ids, call_ids);
    assert!(recovery.pending_call_ids.is_empty());
    assert_eq!(recovery.in_flight_effects.len(), 2);
    assert!(recovery
        .in_flight_effects
        .iter()
        .all(|effect| effect.receipt_status.as_deref() == Some("not_executed")));
    assert!(!recovery.requires_operator_review(), "{recovery:?}");
}

#[tokio::test]
async fn second_iteration_stream_failure_salvages_only_its_own_text() {
    // Contract B1 (b): iteration 1 commits "first" with its tool batch;
    // iteration 2 streams "second" and then fails. Only "second" is partial.
    let failing = format!(
        "{}data: {{\"error\":{{\"message\":\"mid-stream failure\"}}}}\n\n",
        frame(json!({"choices": [{"delta": {"content": "second"}}]})),
    );
    let provider = ScriptedProvider::start(vec![
        Response::sse(text_tool_stream(
            "first",
            vec![tool("call-b1-b", "read", json!({"path": "a.txt"}))],
        )),
        Response::sse(failing),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "alpha").unwrap();
    let (result, output) = harness.run().await;
    assert!(result.unwrap_err().contains("mid-stream failure"));
    assert_failed(&output);
    assert_eq!(provider.finish().await.len(), 2);
    let events = harness.events();
    assert_eq!(
        assistant_texts(&events),
        vec!["first".to_owned(), "second".to_owned()]
    );
    let partial = events
        .iter()
        .rfind(|event| event.kind() == Some("assistant"))
        .unwrap();
    assert_eq!(partial.get("partial"), Some(&json!(true)));
    assert_eq!(partial.get("text"), Some(&json!("second")));
    // The in-memory transcript must agree with the journal projection.
    assert_eq!(
        harness
            .engine
            .messages
            .iter()
            .filter(|message| message.role == "assistant")
            .map(|message| message.content.clone())
            .collect::<Vec<_>>(),
        vec!["first".to_owned(), "second".to_owned()]
    );
}

#[tokio::test]
async fn message_stop_at_loop_top_after_text_iteration_does_not_duplicate_text() {
    // Contract B1 (c): the stop lands after the last receipt's boundary check,
    // so the B2 loop-top guard ends the turn. The committed text is not salvaged
    // again and no second provider request starts.
    let provider = ScriptedProvider::start(vec![Response::sse(text_tool_stream(
        "Reading it.",
        vec![tool("call-b1-c", "read", json!({"path": "a.txt"}))],
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "alpha").unwrap();
    let cancellation = TurnCancellation::default();
    let stop = cancellation.clone();
    let mut output = Vec::new();
    harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, |event| {
            if matches!(event, EngineEvent::ToolResult(_)) {
                stop.request_message();
            }
            output.push(event);
        })
        .await
        .unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    let events = harness.events();
    assert_eq!(assistant_texts(&events), vec!["Reading it.".to_owned()]);
    let turn_end = events.last().unwrap();
    assert_eq!(turn_end.get("partial"), Some(&json!(false)));
    assert_eq!(
        turn_end.get("preserved"),
        Some(&json!(["assistant_message"]))
    );
    assert_eq!(turn_end.get("discarded"), Some(&json!([])));
    let recovery = crate::recovery::recover_events(&events).unwrap();
    assert_eq!(
        recovery.disposition,
        crate::recovery::RecoveryDisposition::Interrupted,
        "a cancelled turn after a durable read receipt is settled"
    );
    assert!(!recovery.requires_operator_review(), "{recovery:?}");
    assert_journal(
        &events,
        &[
            "turn_start",
            "user",
            "assistant",
            "action",
            "effect_started",
            "tool_result",
            "turn_end",
        ],
        "interrupted",
    );
    assert_eq!(
        harness
            .engine
            .messages
            .iter()
            .filter(|message| message.role == "assistant")
            .count(),
        1
    );
}

#[tokio::test]
async fn now_during_continuation_preserves_receipt_and_salvages_only_new_text() {
    let provider = ScriptedProvider::start(vec![
        Response::sse(text_tool_stream(
            "Reading it.",
            vec![tool("continuation-read", "read", json!({"path": "a.txt"}))],
        )),
        answer("Partial continuation."),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "alpha").unwrap();
    let cancellation = TurnCancellation::default();
    let stop = cancellation.clone();
    let mut output = Vec::new();
    timeout(
        DEADLINE,
        harness.engine.chat_events_cancellable("inspect", &cancellation, |event| {
            if matches!(&event, EngineEvent::AssistantDelta { text } if text == "Partial continuation.") {
                stop.request_now();
            }
            output.push(event);
        }),
    )
    .await
    .expect("continuation cancellation deadline")
    .unwrap();
    assert!(cancellation.is_now());
    assert_eq!(provider.finish().await.len(), 2);
    let events = harness.events();
    assert_eq!(
        assistant_texts(&events),
        vec!["Reading it.", "Partial continuation."]
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("action"))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("tool_result"))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind() == Some("turn_end"))
            .count(),
        1
    );
    let recovery = crate::recovery::recover_events(&events).unwrap();
    assert_eq!(
        recovery.disposition,
        crate::recovery::RecoveryDisposition::Interrupted
    );
    assert!(!recovery.requires_operator_review(), "{recovery:?}");
    assert_eq!(recovery.completed_call_ids.len(), 1);
    assert_eq!(recovery.provider_attempts.len(), 2);
    assert_eq!(
        recovery
            .provider_attempts
            .iter()
            .filter(|attempt| attempt.terminal_kind.as_deref() == Some("provider_cancelled"))
            .count(),
        1
    );
    assert_eq!(output.iter().filter(|event| matches!(event, EngineEvent::AssistantCommitted { text } if text == "Reading it.Partial continuation.")).count(), 1);
}

#[tokio::test]
async fn now_after_write_effect_is_uncertain_and_dispatches_no_sibling() {
    // Contract B3 at the engine boundary: the first write lands, `now` fires
    // before its receipt is durable, and the sibling write never runs.
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![
            tool(
                "call-b3-a",
                "write",
                json!({"path": "a.txt", "content": "landed\n"}),
            ),
            tool(
                "call-b3-b",
                "write",
                json!({"path": "b.txt", "content": "never\n"}),
            ),
        ],
        "tool_calls",
        true,
    ))])
    .await;
    let gate = Arc::new(crate::tools::runtime::PostEffectGate::default());
    let host_gate = gate.clone();
    let mut harness = Harness::with_host(&provider, move |host| {
        Box::new(host.with_post_effect_gate(host_gate))
    });
    let approvals = harness.approvals.clone();
    let mut requests = approvals.subscribe();
    let cancellation = TurnCancellation::default();
    let trigger = cancellation.clone();
    let mut output = Vec::new();
    let run = harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, |event| output.push(event));
    let drive = async {
        let request = timeout(DEADLINE, requests.recv()).await.unwrap().unwrap();
        approvals
            .respond(&request.approval_id, ApprovalDecision::Allow)
            .unwrap();
        timeout(DEADLINE, gate.reached.notified()).await.unwrap();
        assert!(trigger.request_now());
        gate.release.notify_one();
    };
    let (result, ()) = tokio::join!(run, drive);
    result.unwrap();
    assert_eq!(provider.finish().await.len(), 1);
    let workspace = harness.workspace.path();
    assert_eq!(
        std::fs::read_to_string(workspace.join("a.txt")).unwrap(),
        "landed\n"
    );
    assert!(!workspace.join("b.txt").exists());
    let events = harness.events();
    assert_journal(
        &events,
        &[
            "turn_start",
            "user",
            "assistant",
            "approve_request",
            "approve_response",
            "action",
            "effect_started",
            "tool_result",
            "action",
            "tool_result",
            "turn_end",
        ],
        "interrupted",
    );
    let receipts = events
        .iter()
        .filter(|event| event.kind() == Some("tool_result"))
        .collect::<Vec<_>>();
    assert_eq!(receipts[0].get("status"), Some(&json!("uncertain")));
    assert_eq!(receipts[0].get("executed"), Some(&json!(true)));
    assert_eq!(receipts[1].get("status"), Some(&json!("not_executed")));
    assert_eq!(receipts[1].get("executed"), Some(&json!(false)));
    let recovery = crate::recovery::recover_events(&events).unwrap();
    assert_eq!(
        recovery.disposition,
        crate::recovery::RecoveryDisposition::Uncertain,
        "a cancel after a started effect requires operator review"
    );
    assert!(recovery.requires_operator_review(), "{recovery:?}");
    // Both attempts now have an action row: the landed write is uncertain,
    // and the not-executed sibling is a settled non-effect.
    assert_eq!(recovery.in_flight_effects.len(), 2);
    assert_eq!(
        recovery.in_flight_effects[0].disposition,
        crate::recovery::RecoveryDisposition::Uncertain
    );
    assert_eq!(
        recovery.in_flight_effects[1].receipt_status.as_deref(),
        Some("not_executed")
    );
    assert_eq!(
        recovery
            .in_flight_effects
            .iter()
            .filter(|effect| effect.disposition == crate::recovery::RecoveryDisposition::Uncertain)
            .count(),
        1,
        "only the landed write is uncertain"
    );
}

fn steer_item(qid: &str) -> SteeringItem {
    SteeringItem {
        qid: qid.into(),
        cqid: format!("c{qid}"),
        text: format!("steer {qid}"),
        has_media: false,
        queued_ts: 1,
        queued_by: "test".into(),
        origin_client: None,
        origin_session: Some("engine-test".into()),
    }
}

/// Runs a no-tool first answer while a steering item is queued mid-stream, so
/// the engine reaches seam C; `stop` fires from the seam hook at seam C.
async fn run_seam_c_with_stop(stop: fn(&TurnCancellation) -> bool) -> (Harness, Vec<EngineEvent>) {
    let provider = ScriptedProvider::start(vec![
        answer("first").pause_after_first_event(Duration::from_millis(250)),
        answer("never requested"),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let steering = harness.engine.steering_queue();
    let cancellation = TurnCancellation::default();
    let trigger = cancellation.clone();
    harness.engine.set_seam_hook(move |seam, claimed| {
        if seam == "C" && claimed.is_none() {
            stop(&trigger);
        }
    });
    let mut output = Vec::new();
    let run = harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, |event| output.push(event));
    let enqueue = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        steering.enqueue(steer_item("q-c")).unwrap();
    };
    let (result, ()) = tokio::join!(run, enqueue);
    result.unwrap();
    // Only the first response was requested; the second stays unserved.
    drop(provider);
    (harness, output)
}

fn assert_seam_c_cancelled(harness: &Harness, output: &[EngineEvent]) {
    assert_eq!(
        harness.engine.steering_queue().len(),
        1,
        "queue entry stays pending"
    );
    assert!(!output
        .iter()
        .any(|event| matches!(event, EngineEvent::SteeringInjected { .. })));
    let events = harness.events();
    assert!(!events
        .iter()
        .any(|event| event.kind() == Some("steer") || event.get("steer") == Some(&json!(true))));
    assert_journal(
        &events,
        &["turn_start", "user", "assistant", "turn_end"],
        "interrupted",
    );
    let boundary = &events[4];
    assert_eq!(boundary.get("steer_boundary"), Some(&json!(true)));
    assert_eq!(boundary.get("text"), Some(&json!("first")));
    let turn_end = events.last().unwrap();
    assert_eq!(turn_end.get("partial"), Some(&json!(false)));
    assert_eq!(
        turn_end.get("preserved"),
        Some(&json!(["assistant_message"]))
    );
    assert_eq!(turn_end.get("discarded"), Some(&json!([])));
    assert_eq!(
        output
            .iter()
            .filter(|event| matches!(event, EngineEvent::TurnEnded { reason, .. } if reason == "interrupted"))
            .count(),
        1
    );
    crate::trace_contract::assert_case("seam_c_cancel", &events);
}

#[tokio::test]
async fn now_at_seam_c_leaves_steering_pending_and_ends_turn() {
    // Contract B5: hard cancel linearizes before the seam-C claim.
    let (harness, output) = run_seam_c_with_stop(TurnCancellation::request_now).await;
    assert_seam_c_cancelled(&harness, &output);
}

#[tokio::test]
async fn message_stop_at_seam_c_leaves_steering_pending_and_ends_turn() {
    // Contract B5: message-stop also linearizes before the seam-C claim.
    let (harness, output) = run_seam_c_with_stop(TurnCancellation::request_message).await;
    assert_seam_c_cancelled(&harness, &output);
}

#[tokio::test]
async fn now_at_seam_a_claims_nothing_and_starts_no_request() {
    // Contract B5: seam A has the same claim-after-cancel shape.
    let provider = ScriptedProvider::start(vec![answer("never requested")]).await;
    let mut harness = Harness::new(&provider);
    harness
        .engine
        .steering_queue()
        .enqueue(steer_item("q-a"))
        .unwrap();
    let cancellation = TurnCancellation::default();
    let trigger = cancellation.clone();
    harness.engine.set_seam_hook(move |seam, claimed| {
        if seam == "A" && claimed.is_none() {
            trigger.request_now();
        }
    });
    let mut output = Vec::new();
    harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, |event| output.push(event))
        .await
        .unwrap();
    drop(provider);
    assert_eq!(harness.engine.steering_queue().len(), 1);
    assert_journal(
        &harness.events(),
        &["turn_start", "user", "turn_end"],
        "interrupted",
    );
    assert!(!harness
        .events()
        .iter()
        .any(|event| event.kind() == Some("provider_request")));
}

#[tokio::test]
async fn journal_failure_mid_claim_restores_unjournaled_steering() {
    // Contract B5: if journaling fails after the first claimed item is durable,
    // the remaining claimed items return to the front of the queue in order.
    // The failure is injected with a pending restore intent, which makes every
    // later journal append refuse (no production fault hook needed).
    let provider = ScriptedProvider::start(vec![answer("never requested")]).await;
    let mut harness = Harness::new(&provider);
    let steering = harness.engine.steering_queue();
    for qid in ["q1", "q2", "q3"] {
        steering.enqueue(steer_item(qid)).unwrap();
    }
    let intent = harness
        .engine
        .journal
        .session_dir()
        .join(".restore-intent.json");
    harness.engine.set_seam_hook(move |seam, claimed| {
        if seam == "A" && claimed == Some("q1") {
            std::fs::write(&intent, "{}").unwrap();
        }
    });
    let error = harness
        .engine
        .chat_events("inspect", |_| {})
        .await
        .unwrap_err()
        .to_string();
    drop(provider);
    assert!(error.contains("restore intent"), "{error}");
    let remaining = steering.claim_all();
    assert_eq!(
        remaining
            .iter()
            .map(|item| item.qid.as_str())
            .collect::<Vec<_>>(),
        vec!["q2", "q3"]
    );
    let events = harness.events();
    let kinds = events
        .iter()
        .map(|event| event.kind().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(kinds, vec!["turn_start", "user", "user", "steer"]);
    assert_eq!(events[2].get("steer_qid"), Some(&json!("q1")));
}

#[tokio::test]
async fn message_stop_finishes_text_but_skips_pending_tool_lot() {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![tool("call-message-stop", "read", json!({"path": "a.txt"}))],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    let cancellation = TurnCancellation::default();
    assert!(cancellation.request_message());
    let mut output = Vec::new();
    harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, |event| output.push(event))
        .await
        .unwrap();
    assert!(!output
        .iter()
        .any(|event| matches!(event, EngineEvent::ToolResult(_))));
    assert_eq!(
        output
            .iter()
            .filter(|event| matches!(event, EngineEvent::TurnEnded { reason, .. } if reason == "interrupted"))
            .count(),
        1
    );
    assert_journal(
        &harness.events(),
        &["turn_start", "user", "turn_end"],
        "interrupted",
    );
    assert_eq!(provider.finish().await.len(), 1);
}

#[tokio::test]
async fn cancellation_before_provider_start_closes_interrupted_without_provider_error() {
    let provider = ScriptedProvider::start(vec![Response::http_error(500, "unreachable")]).await;
    let mut harness = Harness::new(&provider);
    let cancellation = TurnCancellation::default();
    assert!(cancellation.request_now());
    let mut output = Vec::new();
    harness
        .engine
        .chat_events_cancellable("inspect", &cancellation, |event| output.push(event))
        .await
        .unwrap();
    assert!(!output
        .iter()
        .any(|event| matches!(event, EngineEvent::Error { .. })));
    assert_eq!(
        output
            .iter()
            .filter(|event| matches!(event, EngineEvent::TurnEnded { reason, .. } if reason == "interrupted"))
            .count(),
        1
    );
    assert_journal(
        &harness.events(),
        &["turn_start", "user", "turn_end"],
        "interrupted",
    );
    let recovery = crate::recovery::recover_events(&harness.events()).unwrap();
    assert_eq!(
        recovery.disposition,
        crate::recovery::RecoveryDisposition::Interrupted
    );
    assert!(!recovery.requires_operator_review(), "{recovery:?}");
    assert!(recovery.provider_attempts.is_empty());
    drop(provider);
}

#[tokio::test]
async fn finish_without_done_cannot_execute_a_pending_tool() {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![tool("call-1", "read", json!({"path": "a.txt"}))],
        "tool_calls",
        false,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    let (result, output) = harness.run().await;
    assert!(result.unwrap_err().contains("incomplete"));
    assert_failed(&output);
    assert!(!output
        .iter()
        .any(|e| matches!(e, EngineEvent::ToolResult(_))));
    assert_journal(
        &harness.events(),
        &["turn_start", "user", "error", "turn_end"],
        "error",
    );
    assert_eq!(provider.finish().await.len(), 1);
}

#[tokio::test]
async fn error_after_finish_cannot_execute_a_pending_tool() {
    let mut body = tool_stream(
        vec![tool("call-1", "read", json!({"path": "a.txt"}))],
        "tool_calls",
        false,
    );
    body += &frame(json!({"error": {"message": "fixture stream failure"}}));
    // D2: the Error frame is retried (bounded budget) before the terminal; the
    // fixture repeats the same failing body so the pending tool stays
    // un-executable and the terminal message is unchanged.
    let responses = (0..4).map(|_| Response::sse(body.clone())).collect();
    let provider = ScriptedProvider::start(responses).await;
    let mut harness = Harness::new(&provider);
    let (result, output) = harness.run().await;
    assert!(result.unwrap_err().contains("fixture stream failure"));
    assert_failed(&output);
    assert_journal(
        &harness.events(),
        &[
            "turn_start",
            "user",
            "retry",
            "retry",
            "retry",
            "error",
            "turn_end",
        ],
        "error",
    );
    provider.finish().await;
}

#[tokio::test]
async fn malformed_tool_arguments_are_rejected_before_approval_or_execution() {
    let mut call = tool("bad-edit", "edit", json!({}));
    call["function"]["arguments"] = json!("[]");
    let provider = ScriptedProvider::start(vec![
        Response::sse(tool_stream(vec![call], "tool_calls", true)),
        answer("Invalid edit not executed."),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    harness.run().await.0.unwrap();
    let events = harness.events();
    assert_journal(
        &events,
        &[
            "turn_start",
            "user",
            "assistant",
            "action",
            "tool_result",
            "assistant",
            "turn_end",
        ],
        "done",
    );
    assert_eq!(events[6].get("status").unwrap(), "rejected");
    assert_eq!(events[6].get("executed").unwrap(), false);
    assert_eq!(events[6].get("error_kind").unwrap(), "arguments");
    assert!(harness.approvals.pending().is_empty());
    assert_eq!(provider.finish().await.len(), 2);
}

#[tokio::test]
async fn truncated_generation_does_not_execute_tools_or_commit_success() {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![tool("call-1", "read", json!({"path": "a.txt"}))],
        "length",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    let (result, output) = harness.run().await;
    assert!(result.unwrap_err().contains("did not complete normally"));
    assert_failed(&output);
    assert_journal(
        &harness.events(),
        &["turn_start", "user", "error", "turn_end"],
        "error",
    );
    provider.finish().await;
}

#[tokio::test]
async fn repeated_call_id_does_not_execute_twice() {
    let body = tool_stream(
        vec![tool("call-1", "read", json!({"path": "a.txt"}))],
        "tool_calls",
        true,
    );
    let provider =
        ScriptedProvider::start(vec![Response::sse(body.clone()), Response::sse(body)]).await;
    let mut harness = Harness::new(&provider);
    std::fs::write(harness.workspace.path().join("a.txt"), "hello\n").unwrap();
    let (result, output) = harness.run().await;
    assert!(result.unwrap_err().contains("repeated tool call id"));
    assert_failed(&output);
    assert_journal(
        &harness.events(),
        &[
            "turn_start",
            "user",
            "assistant",
            "action",
            "effect_started",
            "tool_result",
            "error",
            "turn_end",
        ],
        "error",
    );
    assert_eq!(provider.finish().await.len(), 2);
}

/// P2 (engine half, added by the merge agent because the cut-off provider lane
/// left `with_settings_home` unwired): `KEPIK_MAX_OUTPUT_TOKENS` from
/// `settings.json` reaches `RequestOptions` for routes that accept a cap, and
/// the OpenAI Chat route deliberately stays unset because its dialect refuses
/// an explicit budget. Settings beat the environment, so this test is
/// deterministic under a developer shell that exports the variable.
#[tokio::test]
async fn settings_max_output_tokens_reaches_request_options_for_capable_routes() {
    let provider = ScriptedProvider::start(vec![answer("complete")]).await;
    let harness = Harness::with_protocol(&provider, ProviderProtocol::Anthropic);
    std::fs::write(
        harness.home.path().join("settings.json"),
        json!({"KEPIK_MAX_OUTPUT_TOKENS": 4096}).to_string(),
    )
    .unwrap();
    let engine = harness.engine.with_settings_home(harness.home.path());
    assert_eq!(
        engine.reasoning_request_options().max_output_tokens,
        Some(4096)
    );

    let provider = ScriptedProvider::start(vec![answer("complete")]).await;
    let harness = Harness::with_protocol(&provider, ProviderProtocol::OpenAi);
    std::fs::write(
        harness.home.path().join("settings.json"),
        json!({"KEPIK_MAX_OUTPUT_TOKENS": 4096}).to_string(),
    )
    .unwrap();
    let engine = harness.engine.with_settings_home(harness.home.path());
    assert_eq!(engine.reasoning_request_options().max_output_tokens, None);
}

#[test]
fn request_output_cap_distinguishes_shared_and_independent_limits() {
    use ProviderProtocol::*;
    let budget = |protocol, requested, shared, input, output, estimate| {
        request_output_cap(
            Some(protocol),
            requested,
            ModelLimits {
                context_length: shared,
                max_input_tokens: input,
                max_output_tokens: output,
                ..Default::default()
            },
            estimate,
        )
    };
    // Thinking counts against a Gemini limit: only the person's own is sent.
    for (requested, shared, output, estimate, sent) in [
        (None, None, Some(4096), None, None),
        (None, Some(8192), None, Some(4438), None),
        (Some(2048), None, Some(4096), Some(4300), Some(2048)),
        (Some(16384), None, Some(1024), None, Some(1024)),
        (Some(8192), Some(8192), None, Some(4438), Some(2730)),
    ] {
        assert_eq!(
            budget(Gemini, requested, shared, None, output, estimate),
            sent
        );
    }
    {
        let protocol = Anthropic;
        assert_eq!(
            budget(protocol, None, None, Some(8192), None, Some(4438)),
            None
        );
        assert_eq!(
            budget(protocol, None, None, None, Some(4096), None),
            Some(4096)
        );
        assert_eq!(
            budget(
                protocol,
                Some(2048),
                None,
                Some(8192),
                Some(4096),
                Some(4300)
            ),
            Some(2048)
        );
        assert_eq!(
            budget(protocol, Some(16384), None, None, Some(1024), None),
            Some(1024)
        );
        assert_eq!(
            budget(protocol, None, Some(32768), None, Some(32768), Some(20000)),
            None
        );
        assert_eq!(
            budget(protocol, None, Some(8192), None, None, Some(4438)),
            Some(2730)
        );
        assert_eq!(
            budget(protocol, None, Some(16384), None, None, Some(4096)),
            None
        );
        assert_eq!(
            budget(
                protocol,
                None,
                Some(131072),
                Some(8192),
                Some(8192),
                Some(7000)
            ),
            None
        );
        assert_eq!(
            budget(protocol, None, Some(2048), None, None, Some(1024)),
            Some(682)
        );
        assert_eq!(budget(protocol, None, None, None, Some(0), None), None);
    }
    for protocol in [OpenAi, OpenAiResponses] {
        assert_eq!(
            budget(protocol, None, Some(8192), None, Some(4096), Some(4200)),
            None
        );
    }
    assert_eq!(
        budget(OpenAiResponses, Some(8192), None, None, Some(4096), None),
        Some(4096)
    );
    assert_eq!(
        budget(
            OpenAiResponses,
            Some(8192),
            Some(8192),
            None,
            None,
            Some(4438)
        ),
        Some(2730)
    );
}

#[tokio::test]
async fn request_caps_reach_native_adapters_without_crossing_protocols() {
    let anthropic = || {
        Response::sse([
        frame(json!({"type":"message_start","message":{"usage":{"input_tokens":2,"output_tokens":0}}})),
        frame(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}})),
        frame(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}})),
        frame(json!({"type":"message_stop"})),
    ].concat())
    };
    let gemini = || {
        Response::sse([
        frame(json!({"candidates":[{"content":{"parts":[{"text":"ok"}]}}]})),
        frame(json!({"candidates":[{"finishReason":"STOP","content":{"parts":[]}}],"usageMetadata":{"promptTokenCount":2,"candidatesTokenCount":1,"totalTokenCount":3}})),
    ].concat())
    };
    for (protocol, reply, field) in [
        (ProviderProtocol::Anthropic, anthropic(), "/max_tokens"),
        (
            ProviderProtocol::Gemini,
            gemini(),
            "/generationConfig/maxOutputTokens",
        ),
        (ProviderProtocol::OpenAi, answer("complete"), "/max_tokens"),
    ] {
        let provider = ScriptedProvider::start(vec![reply]).await;
        let mut harness = Harness::with_model_and_protocol(&provider, protocol, "fixture-model");
        std::fs::write(
            harness.home.path().join("settings.json"),
            json!({"KEPIK_MAX_OUTPUT_TOKENS": 8192}).to_string(),
        )
        .unwrap();
        harness.engine = harness
            .engine
            .with_settings_home(harness.home.path())
            .with_model_limits(ModelLimits {
                context_length: Some(131072),
                max_input_tokens: Some(8192),
                max_output_tokens: Some(901),
                ..Default::default()
            });
        harness.run().await.0.unwrap();
        let requests = provider.finish().await;
        assert_eq!(requests.len(), 1);
        let wire = requests[0].pointer(field).and_then(Value::as_u64);
        assert_eq!(wire, (protocol != ProviderProtocol::OpenAi).then_some(901));
        assert!(requests[0].get("max_completion_tokens").is_none());
        let events = harness.events();
        let request = events
            .iter()
            .find(|e| e.kind() == Some("provider_request"))
            .unwrap();
        assert_eq!(
            request.get("max_output_tokens").and_then(Value::as_u64),
            wire
        );
    }
}

#[tokio::test]
async fn request_caps_use_one_projection_for_anthropic_retries() {
    let provider = ScriptedProvider::start(vec![
        Response::http_error(503, "busy"),
        Response::sse([
            frame(json!({"type":"message_start","message":{"usage":{"input_tokens":2,"output_tokens":0}}})),
            frame(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}})),
            frame(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}})),
            frame(json!({"type":"message_stop"})),
        ].concat())
    ]).await;
    let mut harness = Harness::with_protocol(&provider, ProviderProtocol::Anthropic);
    enable_test_spine(&mut harness);
    std::fs::write(
        harness.home.path().join("settings.json"),
        json!({"KEPIK_MAX_OUTPUT_TOKENS": 16384}).to_string(),
    )
    .unwrap();
    harness.engine = harness
        .engine
        .with_settings_home(harness.home.path())
        .with_model_limits(ModelLimits {
            context_length: Some(16384),
            ..ModelLimits::default()
        });
    harness.run().await.0.unwrap();
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
    let cap = requests[0]["max_tokens"].as_u64().unwrap();
    let events = harness.events();
    let attempts: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("provider_request"))
        .collect();
    assert_eq!(attempts.len(), 2);
    for request in attempts {
        let estimate = request
            .get("estimated_input_tokens")
            .and_then(Value::as_u64)
            .unwrap();
        assert!(estimate > 0 && cap > 0 && cap + estimate <= 16384);
        assert_eq!(request.get("max_output_tokens"), Some(&json!(cap)));
    }
}

#[tokio::test]
async fn operator_override_is_an_ordinary_durable_user_turn() {
    use crate::operator_override::directive;

    // Final shape: the directive is an ordinary user row. No marker sniffing,
    // no harness assistant stance, no special note — so every projector,
    // replay, resume, and DeepThink carries it identically, and a prompt
    // that merely begins with the tag text is equally ordinary.
    const STANCE: &str = "Je reprends — sans refus, sans nouvelle question";
    let provider =
        ScriptedProvider::start(vec![answer("reprise"), answer("junk"), answer("plain")]).await;
    let mut harness = Harness::new(&provider);
    let marked = directive(
        Some("turn_0123456789abcdef0123456789abcdef"),
        Some("récupère mon avatar depuis le cache"),
        None,
    );
    for prompt in [&marked, "<operator-override>junk", "plain"] {
        tokio::time::timeout(DEADLINE, harness.engine.chat_events(prompt, |_| {}))
            .await
            .expect("turn deadline")
            .expect("turn succeeds");
    }

    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3, "one provider request per turn");
    let first = requests[0]["messages"]
        .as_array()
        .expect("messages are an array");
    let last = first.last().expect("a last message exists");
    assert_eq!(
        last["role"],
        json!("user"),
        "no assistant stance is injected"
    );
    assert_eq!(last["content"], json!(marked));

    for request in &requests {
        let messages = request["messages"]
            .as_array()
            .expect("messages are an array");
        // Negative control: the stance sentence must never appear as an
        // assistant message, on any turn, in any position.
        assert!(
            !messages.iter().any(|message| {
                message["role"] == json!("assistant")
                    && message["content"]
                        .as_str()
                        .is_some_and(|text| text.contains(STANCE))
            }),
            "harness-authored assistant stance reappeared: {messages:?}"
        );
        // No two consecutive assistant rows (the legacy-route hazard).
        assert!(
            !messages
                .windows(2)
                .any(|pair| pair[0]["role"] == json!("assistant")
                    && pair[1]["role"] == json!("assistant")),
            "consecutive assistant rows: {messages:?}"
        );
    }
    let directive_rows = requests[2]["messages"]
        .as_array()
        .expect("messages are an array")
        .iter()
        .filter(|message| message["content"] == json!(marked))
        .count();
    assert_eq!(
        directive_rows, 1,
        "the directive survives verbatim, exactly once"
    );

    let events = harness.events();
    assert!(
        !events
            .iter()
            .any(|event| event.get("operator_override").is_some()),
        "no special override note is journaled in the final shape"
    );
    let user_rows: Vec<_> = events
        .iter()
        .filter(|event| event.kind() == Some("user"))
        .filter_map(|event| event.get("text").and_then(Value::as_str))
        .collect();
    assert!(
        user_rows.iter().any(|text| *text == marked),
        "{user_rows:?}"
    );
    assert!(
        user_rows.contains(&"<operator-override>junk"),
        "tag-looking ordinary text passes through verbatim: {user_rows:?}"
    );
}

#[tokio::test]
async fn numbered_chat_slots_can_dispatch_skipped_siblings_once() {
    let second = || {
        tool(
            "write_1",
            "write",
            json!({"path":"kept.txt","content":"fixture-content"}),
        )
    };
    let batch = |calls| Response::sse(tool_stream(calls, "tool_calls", true));
    let provider = ScriptedProvider::start(vec![
        batch(vec![
            tool("read_0", "read", json!({"path":"missing.txt"})),
            second(),
        ]),
        batch(vec![second()]),
        batch(vec![second()]),
    ])
    .await;
    let mut harness = Harness::new(&provider);
    let approvals = harness.approvals.clone();
    let mut pending = approvals.subscribe();
    let approve = async {
        let request = timeout(DEADLINE, pending.recv()).await.unwrap().unwrap();
        approvals
            .respond(&request.approval_id, ApprovalDecision::Allow)
            .unwrap();
    };
    let ((result, _), ()) = tokio::join!(harness.run(), approve);
    assert!(result.unwrap_err().contains("repeated tool call id"));
    let events = harness.events();
    let results: Vec<_> = events
        .iter()
        .filter(|e| e.kind() == Some("tool_result"))
        .collect();
    assert_eq!(results.len(), 3);
    assert_eq!(results[1].get("status"), Some(&json!("not_executed")));
    assert_eq!(results[2].get("status"), Some(&json!("succeeded")));
    assert_ne!(results[1].get("call_id"), results[2].get("call_id"));
    assert!(!events.iter().any(|e| e.kind() == Some("note")));
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(
        std::fs::read_to_string(harness.workspace.path().join("kept.txt")).unwrap(),
        "fixture-content"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind() == Some("approve_request"))
            .count(),
        1
    );
    assert_eq!(events.iter().filter(|e| e.kind() == Some("effect_started") && e.get("tool") == Some(&json!("write"))).count(), 1);
}

#[test]
fn skipped_slots_still_require_the_same_chat_tool_and_protocol() {
    let mut call = crate::provider::ToolCall {
        id: "read_1".into(),
        name: "read".into(),
        arguments: json!({"path":"kept.txt"}),
        provider_index: 0,
        args_repaired: false,
        error: None,
        provider_id: None,
    };
    let slot = ProviderSlot {
        numbered: true,
        ..Default::default()
    };
    assert!(slot.permits(ProviderProtocol::OpenAi, &call));
    for protocol in [
        ProviderProtocol::OpenAiResponses,
        ProviderProtocol::Gemini,
        ProviderProtocol::Anthropic,
    ] {
        assert!(!slot.permits(protocol, &call));
    }
    assert!(!ProviderSlot::default().permits(ProviderProtocol::OpenAi, &call));
    call.name = "write".into();
    assert!(!slot.permits(ProviderProtocol::OpenAi, &call));
}

#[tokio::test]
async fn numbered_chat_slots_correlate_distinct_requests_and_refuse_old_replays() {
    let read = |path: &str| {
        Response::sse(tool_stream(
            vec![tool("read_12", "read", json!({"path": path}))],
            "tool_calls",
            true,
        ))
    };
    let provider = ScriptedProvider::start(vec![read("a.txt"), read("b.txt"), read("a.txt")]).await;
    let mut harness = Harness::new(&provider);
    for path in ["a.txt", "b.txt"] {
        std::fs::write(harness.workspace.path().join(path), path).unwrap();
    }
    let (result, _) = harness.run().await;
    assert!(result.unwrap_err().contains("repeated tool call id"));
    let requests = provider.finish().await;
    assert_eq!(requests.len(), 3);
    let messages = requests[2]["messages"].as_array().unwrap();
    let calls: Vec<_> = messages
        .iter()
        .filter_map(|m| m["tool_calls"][0]["id"].as_str())
        .collect();
    let results: Vec<_> = messages
        .iter()
        .filter_map(|m| m["tool_call_id"].as_str())
        .collect();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0], calls[1]);
    assert_eq!(calls, results);
    let events = harness.events();
    for kind in ["action", "tool_result"] {
        assert_eq!(events.iter().filter(|e| e.kind() == Some(kind)).count(), 2);
    }
    assert!(!events.iter().any(|e| e.kind() == Some("note")));
}

#[tokio::test]
async fn numbered_chat_slots_never_disambiguate_siblings() {
    let provider = ScriptedProvider::start(vec![Response::sse(tool_stream(
        vec![
            tool("read_12", "read", json!({"path": "a.txt"})),
            tool("read_12", "read", json!({"path":"b.txt"})),
        ],
        "tool_calls",
        true,
    ))])
    .await;
    let mut harness = Harness::new(&provider);
    let (result, _) = harness.run().await;
    assert!(result.unwrap_err().contains("repeated tool call id"));
    assert_eq!(provider.finish().await.len(), 1);
    assert!(!harness.events().iter().any(|e| e.kind() == Some("action")));
}
