use super::*;
use crate::catalog::{ProviderEndpoint, MODEL_CATALOG_CACHE_TTL};
use crate::provider_routes::{resolve_native_provider, NativeProviderConfig};
use kepik_core::provider::{ProviderError, ProviderProtocol};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_tungstenite::{connect_async, MaybeTlsStream};

pub(super) struct NativeResponsesFixture {
    route: NativeProviderConfig,
    address: SocketAddrV4,
    pub(super) preview: Option<AccountPreview>,
}

// Deliberately run-local. A journal pin alone cannot prove that a new
// instance still holds the same account credential.
pub(super) struct AccountPreview {
    binding: &'static str,
    now: Box<dyn Fn() -> Instant + Send + Sync>,
    models: tokio::sync::Mutex<Option<AdmittedCatalog>>,
    created: Mutex<BTreeMap<String, String>>,
}

struct AdmittedCatalog {
    fetched_at: Instant,
    ids: Vec<String>,
}

/// The conversation rows of an OpenAI Responses request, without the composed
/// system prompt. The prompt itself is asserted in `quality::prompt`; these
/// fixtures pin continuity, not the prompt text.
fn conversation_input(body: &Value) -> Value {
    Value::Array(
        body["input"]
            .as_array()
            .expect("Responses input is an array")
            .iter()
            .filter(|item| item["role"].as_str() != Some("system"))
            .cloned()
            .collect(),
    )
}

pub(super) const SESSION_REFUSED: &str = "session is not admitted for this preview account";
const MODEL_REFUSED: &str = "select an exact model from this preview account's catalog";
const CATALOG_UNAVAILABLE: &str = "this preview account's catalog is unavailable; refresh models";

impl AccountPreview {
    fn new(binding: &'static str, now: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        Self {
            binding,
            now: Box::new(now),
            models: Default::default(),
            created: Default::default(),
        }
    }

    pub(super) fn require_model(&self, model: &str) -> io::Result<()> {
        let snapshot = self
            .models
            .try_lock()
            .map_err(|_| invalid(CATALOG_UNAVAILABLE))?;
        let catalog = snapshot
            .as_ref()
            .filter(|catalog| {
                !catalog.ids.is_empty()
                    && (self.now)()
                        .checked_duration_since(catalog.fetched_at)
                        .is_some_and(|age| age < MODEL_CATALOG_CACHE_TTL)
            })
            .ok_or_else(|| invalid(CATALOG_UNAVAILABLE))?;
        if catalog.ids.iter().any(|id| id == model) {
            Ok(())
        } else {
            Err(invalid(MODEL_REFUSED))
        }
    }

    pub(super) fn created_here(&self, id: &str) -> bool {
        self.created.lock().unwrap().contains_key(id)
    }

    pub(super) fn require_pin(&self, id: &str, journal: &Journal) -> io::Result<()> {
        let created = self.created.lock().unwrap();
        let model = created.get(id).ok_or_else(|| invalid(SESSION_REFUSED))?;
        let meta = journal.meta();
        if meta.get("preview_account").and_then(Value::as_str) != Some(self.binding)
            || meta.get("model").and_then(Value::as_str) != Some(model.as_str())
        {
            return Err(invalid(SESSION_REFUSED));
        }
        Ok(())
    }

    pub(super) fn create(&self, state: &Path, cwd: &Path, params: &Value) -> io::Result<Journal> {
        if ["session_id", "session", "sid", "preview_account"]
            .iter()
            .any(|key| params.get(key).is_some())
        {
            return Err(invalid(
                "preview session identity is assigned by the daemon",
            ));
        }
        let model = params
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid(MODEL_REFUSED))?;
        self.require_model(model)?;
        let id = format!("s_{}", uuid::Uuid::new_v4().simple());
        let sessions = state.join("sessions");
        // Never add a pin to an existing directory/journal (including a
        // symlink); publish the run-local admission only after the meta row.
        if !std::fs::symlink_metadata(&sessions)?.is_dir() {
            return Err(invalid("preview sessions root is not a directory"));
        }
        std::fs::create_dir(sessions.join(&id))?;
        let mut journal = Journal::new(state, &id)?;
        journal.emit(
            "meta",
            json!({"cwd": cwd, "parent": null, "model": model, "preview_account": self.binding}),
        )?;
        self.created.lock().unwrap().insert(id, model.to_owned());
        Ok(journal)
    }
}

impl NativeResponsesFixture {
    fn new(route: NativeProviderConfig, address: SocketAddr) -> io::Result<Self> {
        match address {
            SocketAddr::V4(address)
                if *address.ip() == Ipv4Addr::LOCALHOST
                    && address.port() != 0
                    && route.provider.protocol() == ProviderProtocol::OpenAiResponses =>
            {
                Ok(Self {
                    route,
                    address,
                    preview: None,
                })
            }
            _ => Err(invalid(
                "native Responses fixture requires an OpenAI Responses route and a loopback port",
            )),
        }
    }

    pub(super) fn endpoint(&self) -> ProviderEndpoint {
        ProviderEndpoint {
            base_url: format!("http://{}", self.address),
            api_key: self.route.api_key.clone(),
        }
    }

    pub(super) fn protocol(&self) -> ProviderProtocol {
        self.route.provider.protocol()
    }

    pub(super) async fn models_result(&self) -> Result<Value, ProviderError> {
        let snapshot = match &self.preview {
            Some(preview) => {
                let mut snapshot = preview.models.lock().await;
                // Revocation precedes I/O: neither a failed refresh nor a
                // refresh still in progress can authorize an old ID.
                *snapshot = None;
                Some((preview, snapshot))
            }
            None => None,
        };
        let endpoint = self.endpoint();
        let client = ProviderClient::with_direct_protocol(
            &endpoint.base_url,
            &endpoint.api_key,
            self.protocol(),
        )?;
        // List membership supplies an exact ID, not an inference capability
        // or a context limit. Do not read ambient defaults or add fallback IDs.
        let entries = client.list_native_models().await?;
        if let Some((preview, mut snapshot)) = snapshot {
            *snapshot = Some(AdmittedCatalog {
                fetched_at: (preview.now)(),
                ids: entries.iter().map(|entry| entry.id.clone()).collect(),
            });
        }
        let models: Vec<_> = entries
            .into_iter()
            .map(|entry| json!({"id": entry.id}))
            .collect();
        Ok(json!({"models": models, "source": "provider", "network_probed": true}))
    }
}

const SESSION: &str = "native-responses-fixture";
const MODEL: &str = "claude-opaque/vendor:fixture@2026";
const KEY: &str = "dummy-native-responses-key";
const FIRST_PROMPT: &str = "Remember the marker.";
const FIRST_REPLY: &str = "The marker is copper.";
const SECOND_PROMPT: &str = "What was the marker?";
const SECOND_REPLY: &str = "Copper.";

pub(super) async fn read_request(
    listener: &TcpListener,
    expected_method_and_path: &str,
    key: &str,
) -> (BufReader<TcpStream>, Option<usize>) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut request = BufReader::new(socket);
    let mut line = String::new();
    request.read_line(&mut line).await.unwrap();
    assert_eq!(line, format!("{expected_method_and_path} HTTP/1.1\r\n"));

    let mut length = None;
    let mut auth = None;
    let mut host = None;
    loop {
        line.clear();
        assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse::<usize>().unwrap());
        } else if name.eq_ignore_ascii_case("authorization") {
            assert!(auth.replace(value.trim().to_owned()).is_none());
        } else if name.eq_ignore_ascii_case("host") {
            assert!(host.replace(value.trim().to_owned()).is_none());
        }
    }
    assert_eq!(auth, Some(format!("Bearer {key}")));
    assert_eq!(host, Some(listener.local_addr().unwrap().to_string()));
    (request, length)
}

pub(super) async fn write_response(
    request: &mut BufReader<TcpStream>,
    content_type: &str,
    body: &str,
) {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    request
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .unwrap();
}

async fn list_once(listener: &TcpListener, key: &str, extra_model: Option<&str>) {
    let (mut request, length) = read_request(listener, "GET /v1/models", key).await;
    assert_eq!(length.unwrap_or_default(), 0);
    let mut body = json!({
        "object": "list",
        "data": [{
            "object": "model",
            "id": MODEL,
            "context_length": 12345,
            "max_output_tokens": 42,
            "capabilities": {"responses": true, "tools": true},
        }],
    });
    if let Some(id) = extra_model {
        body["data"]
            .as_array_mut()
            .unwrap()
            .push(json!({"object": "model", "id": id}));
    }
    write_response(&mut request, "application/json", &body.to_string()).await;
}

async fn respond_once(listener: &TcpListener, key: &str, text: &str) -> Value {
    let (mut request, length) = read_request(listener, "POST /v1/responses", key).await;
    let mut body = vec![0; length.unwrap()];
    request.read_exact(&mut body).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["model"], MODEL);
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    for field in ["tools", "tool_choice", "messages", "previous_response_id"] {
        assert!(body.get(field).is_none(), "unexpected {field}: {body}");
    }

    let sse = format!(
        "data: {}\n\ndata: {}\n\n",
        json!({"type": "response.output_text.delta", "delta": text}),
        json!({"type": "response.completed", "response": {"status": "completed"}}),
    );
    write_response(&mut request, "text/event-stream", &sse).await;
    body
}

type FixtureSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn send(socket: &mut FixtureSocket, id: &str, method: &str, params: Value) {
    let request = RpcRequest::new(id, method, params);
    socket
        .send(Message::Text(
            serde_json::to_string(&request).unwrap().into(),
        ))
        .await
        .unwrap();
}

async fn receive(socket: &mut FixtureSocket) -> Value {
    loop {
        let frame = socket.next().await.unwrap().unwrap();
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).unwrap();
        }
        assert!(!frame.is_close(), "socket closed before fixture finished");
    }
}

async fn chat(socket: &mut FixtureSocket, id: &str, session: &str, prompt: &str, reply: &str) {
    send(
        socket,
        id,
        "chat",
        json!({"session_id": session, "text": prompt}),
    )
    .await;
    let mut ack = false;
    let mut streamed = String::new();
    loop {
        let frame = receive(socket).await;
        if frame["req_id"] == id {
            assert_eq!(frame["result"]["accepted"], true, "{frame}");
            ack = true;
        }
        if frame.get("event").is_some() {
            assert_eq!(frame["session"], session, "unexpected live frame: {frame}");
        }
        match frame["event"].as_str() {
            Some("text") => streamed.push_str(frame["text"].as_str().unwrap()),
            Some("turn_end") => {
                assert!(ack, "terminal event preceded the chat ACK");
                assert_eq!(frame["reason"], "done", "{frame}");
                assert_eq!(streamed, reply);
                return;
            }
            Some("error" | "tool" | "result") => panic!("unexpected plain-chat frame: {frame}"),
            _ => {}
        }
    }
}

fn loopback_fixture(listener: &TcpListener, key: &str) -> NativeResponsesFixture {
    let route = resolve_native_provider(&|name| match name {
        "KEPIK_PROVIDER" => Some("openai".into()),
        "OPENAI_API_KEY" => Some(key.into()),
        _ => panic!("unexpected provider lookup: {name}"),
    })
    .unwrap()
    .unwrap();
    assert_eq!(route.provider.id(), "openai");
    assert_eq!(route.provider.base_url(), "https://api.openai.com");
    NativeResponsesFixture::new(route, listener.local_addr().unwrap()).unwrap()
}

fn account_daemon(
    state: &Path,
    listener: &TcpListener,
    key: &str,
    preview: AccountPreview,
) -> Daemon {
    let config = DaemonConfig::loopback_with(state, false, &|_| {
        panic!("legacy provider environment must not be consulted")
    });
    let mut fixture = loopback_fixture(listener, key);
    fixture.preview = Some(preview);
    let mut daemon = Daemon::new(config).unwrap();
    // A regression into legacy routing must not dial an ambient endpoint.
    daemon.model_catalog = Arc::new(ModelCatalog::without_environment());
    daemon.native_responses_fixture = Some(Arc::new(fixture));
    daemon
}

async fn connect(daemon: Arc<Daemon>) -> (FixtureSocket, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        daemon.connection(stream).await.unwrap();
    });
    let (socket, _) = connect_async(format!("ws://{address}")).await.unwrap();
    (socket, server)
}

#[tokio::test]
async fn native_responses_fixture_lists_models_and_streams_two_plain_turns_over_websocket() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    // Precreate fake state so the fixture never uses the `new` RPC's default
    // model/settings lookup, even though the model would be supplied explicitly.
    Journal::create_session(&state, SESSION, &workspace, None, MODEL).unwrap();

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let fixture = Arc::new(loopback_fixture(&listener, KEY));

    let config = DaemonConfig::loopback_with(&state, false, &|_| {
        panic!("legacy provider environment must not be consulted")
    });
    for posture in ["tools", "staged", "deepthink"] {
        let mut blocked = config.clone();
        match posture {
            "tools" => blocked.read_only_slice = true,
            "staged" => blocked.effects = EffectsPosture::Staged,
            "deepthink" => blocked.deepthink_enabled = true,
            _ => unreachable!(),
        }
        let mut daemon = Daemon::new(blocked).unwrap();
        daemon.native_responses_fixture = Some(fixture.clone());
        let response = daemon
            .handle_request(RpcRequest::new(
                posture,
                "chat",
                json!({"session_id": SESSION, "text": "This must not be sent."}),
            ))
            .await;
        assert_eq!(
            response.error.unwrap().message,
            "native Responses fixture requires plain chat with tools, effects, and DeepThink off",
        );
        daemon.shutdown_actor_for_test(SESSION).await.unwrap();
    }

    let provider = tokio::spawn(async move {
        list_once(&listener, KEY, None).await;
        let first = respond_once(&listener, KEY, FIRST_REPLY).await;
        let second = respond_once(&listener, KEY, SECOND_REPLY).await;
        (listener, first, second)
    });
    let mut daemon = Daemon::new(config).unwrap();
    daemon.native_responses_fixture = Some(fixture);
    let daemon = Arc::new(daemon);
    let (mut socket, server) = connect(daemon.clone()).await;
    send(&mut socket, "models", "models", json!({})).await;
    let catalog = receive(&mut socket).await;
    assert_eq!(catalog["req_id"], "models");
    assert_eq!(
        catalog["result"],
        json!({"models": [{"id": MODEL}], "source": "provider", "network_probed": true}),
        "{catalog}",
    );

    send(
        &mut socket,
        "attach",
        "attach",
        json!({"session_id": SESSION}),
    )
    .await;
    let attached = receive(&mut socket).await;
    assert_eq!(attached["req_id"], "attach");
    assert_eq!(attached["result"]["model"], MODEL, "{attached}");

    chat(&mut socket, "first", SESSION, FIRST_PROMPT, FIRST_REPLY).await;
    // A fresh actor for the same session must pick up the durable transcript.
    daemon.shutdown_actor_for_test(SESSION).await.unwrap();
    chat(&mut socket, "second", SESSION, SECOND_PROMPT, SECOND_REPLY).await;

    let (listener, first, second) = provider.await.unwrap();
    let message =
        |role, text| json!({"role": role, "content": [{"type": "input_text", "text": text}]});
    assert_eq!(
        conversation_input(&first),
        json!([message("user", FIRST_PROMPT)])
    );
    assert_eq!(
        conversation_input(&second),
        json!([
            message("user", FIRST_PROMPT),
            message("assistant", FIRST_REPLY),
            message("user", SECOND_PROMPT)
        ]),
    );
    daemon.shutdown_actor_for_test(SESSION).await.unwrap();
    socket.close(None).await.unwrap();
    server.await.unwrap();
    assert_eq!(
        listener.into_std().unwrap().accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock,
        "the fixture must receive exactly one catalog GET followed by two Responses POSTs",
    );
}

async fn rpc(socket: &mut FixtureSocket, method: &str, params: Value) -> Value {
    send(socket, method, method, params).await;
    // Refused replay must emit no events even before the correlated reply.
    let frame = receive(socket).await;
    assert_eq!(frame["req_id"], method, "{frame}");
    frame
}

fn assert_refused(frame: &Value, code: &str, message: &str) {
    assert_eq!(frame["error"], json!({"code": code, "message": message}));
    assert!(frame.get("result").is_none(), "{frame}");
}

#[tokio::test]
async fn native_responses_preview_keeps_same_route_and_model_bound_to_separate_accounts() {
    tokio::time::timeout(Duration::from_secs(20), async {
        const B_KEY: &str = "dummy-second-responses-account";
        const A_BINDING: &str = "preview-account-a";
        const B_BINDING: &str = "preview-account-b";
        const A_ONLY_MODEL: &str = "private-to-account-a/fixture";
        const B_PROMPT: &str = "Account B standalone prompt.";
        const B_REPLY: &str = "Account B standalone reply.";

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        Journal::create_session(&state, SESSION, &workspace, None, MODEL).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let fixed_now = Instant::now();
        let make_daemon = |binding, key| {
            account_daemon(
                &state,
                &listener,
                key,
                AccountPreview::new(binding, move || fixed_now),
            )
        };
        let a = Arc::new(make_daemon(A_BINDING, KEY));
        let fresh_a = make_daemon(A_BINDING, KEY);
        let mut b = make_daemon(B_BINDING, B_KEY);
        // Both sockets see A's actual actor events on the same broadcast
        // channel. Only admitted socket membership may forward them.
        b.event_tx = a.event_tx.clone();
        let b = Arc::new(b);
        let provider = tokio::spawn(async move {
            list_once(&listener, KEY, Some(A_ONLY_MODEL)).await;
            let a_first = respond_once(&listener, KEY, FIRST_REPLY).await;
            list_once(&listener, B_KEY, None).await;
            let a_second = respond_once(&listener, KEY, SECOND_REPLY).await;
            let b_first = respond_once(&listener, B_KEY, B_REPLY).await;
            (listener, a_first, a_second, b_first)
        });
        let (mut a_socket, a_server) = connect(a.clone()).await;
        let (mut b_socket, b_server) = connect(b.clone()).await;
        let new = json!({"cwd": workspace, "model": MODEL});
        let a_catalog = rpc(&mut a_socket, "models", json!({})).await;
        assert!(a_catalog["result"]["models"]
            .as_array()
            .unwrap()
            .contains(&json!({"id": A_ONLY_MODEL})));
        let a_new = rpc(&mut a_socket, "new", new.clone()).await;
        let a_id = a_new["result"]["session"]["session_id"].as_str().unwrap();
        assert_eq!(a_new["result"]["model"], MODEL);
        chat(&mut a_socket, "a-first", a_id, FIRST_PROMPT, FIRST_REPLY).await;
        a.shutdown_actor_for_test(a_id).await.unwrap();
        let a_target = json!({"session_id": a_id, "text": "must not be accepted by B"});
        send(&mut a_socket, "own-replay", "replay", a_target.clone()).await;
        let mut saw_prompt = false;
        loop {
            let frame = receive(&mut a_socket).await;
            if frame["req_id"] == "own-replay" {
                assert_eq!(frame["result"]["replayed"], true, "{frame}");
                assert!(saw_prompt);
                break;
            }
            assert_eq!(frame["session"], a_id, "{frame}");
            assert_eq!(frame["replayed"], true, "{frame}");
            saw_prompt |= frame.to_string().contains(FIRST_PROMPT);
        }

        assert_refused(
            &rpc(&mut b_socket, "new", new.clone()).await,
            "new_session",
            CATALOG_UNAVAILABLE,
        );
        let catalog = rpc(&mut b_socket, "models", json!({})).await;
        assert_eq!(
            catalog["result"],
            json!({"models": [{"id": MODEL}], "source": "provider", "network_probed": true}),
        );
        let b_new = rpc(&mut b_socket, "new", new.clone()).await;
        let b_id = b_new["result"]["session"]["session_id"].as_str().unwrap();
        assert_eq!(b_new["result"]["model"], MODEL);
        assert_ne!(a_id, b_id);

        let journal_path = |id: &str| state.join("sessions").join(id).join("events.jsonl");
        let journals = || [a_id, b_id, SESSION].map(|id| std::fs::read(journal_path(id)).unwrap());
        for (id, binding) in [(a_id, A_BINDING), (b_id, B_BINDING)] {
            let journal = Journal::open_existing(&state, id).unwrap();
            assert_eq!(journal.meta()["preview_account"], binding);
            assert_eq!(journal.meta()["model"], MODEL);
        }
        let before = journals();
        let fresh_attach = fresh_a
            .handle_request(RpcRequest::new("fresh", "attach", a_target.clone()))
            .await;
        assert_refused(
            &serde_json::to_value(fresh_attach).unwrap(),
            "attach",
            SESSION_REFUSED,
        );
        let listed = rpc(&mut b_socket, "sessions", json!({})).await;
        let summaries = listed["result"]["sessions"].as_array().unwrap();
        assert_eq!(summaries.len(), 1, "{listed}");
        assert_eq!(summaries[0]["session_id"], b_id);
        assert_eq!(b.attached_clients(b_id), 1);

        let legacy = json!({"session_id": SESSION, "text": "unpinned"});
        for target in [&a_target, &legacy] {
            for method in ["attach", "state", "history", "context", "replay", "chat"] {
                assert_refused(
                    &rpc(&mut b_socket, method, target.clone()).await,
                    method,
                    SESSION_REFUSED,
                );
                let direct = b
                    .handle_request(RpcRequest::new(method, method, target.clone()))
                    .await;
                assert_refused(
                    &serde_json::to_value(direct).unwrap(),
                    method,
                    SESSION_REFUSED,
                );
            }
        }
        // B's first successful list has no A-only ID and cannot be used
        // to create a session under a supplied ID or pin.
        for (params, message) in [
            (
                json!({"cwd": workspace, "model": A_ONLY_MODEL}),
                MODEL_REFUSED,
            ),
            (json!({"cwd": workspace}), MODEL_REFUSED),
            (
                json!({"cwd": workspace, "model": MODEL, "session_id": a_id}),
                "preview session identity is assigned by the daemon",
            ),
            (
                json!({"cwd": workspace, "model": MODEL, "sid": "../outside"}),
                "preview session identity is assigned by the daemon",
            ),
            (
                json!({"cwd": workspace, "model": MODEL, "preview_account": A_BINDING}),
                "preview session identity is assigned by the daemon",
            ),
        ] {
            assert_refused(
                &rpc(&mut b_socket, "new", params).await,
                "new_session",
                message,
            );
        }
        for method in [
            "queue",
            "queue_edit",
            "queue_cancel",
            "model",
            "approve",
            "answer",
            "interrupt",
            "recover",
            "subagent_spawn",
            "capabilities",
            "version",
        ] {
            assert_refused(
                &rpc(&mut b_socket, method, a_target.clone()).await,
                "preview_unavailable",
                "RPC is unavailable in the plain-chat account preview",
            );
        }
        assert_eq!(b.attached_clients(a_id), 0);
        assert_eq!(b.attached_clients(b_id), 1);
        assert!(b.session_actors.lock().unwrap().is_empty());
        // Bypass both dispatchers. Loading A's journal must fail before B
        // publishes an actor for a session it did not admit.
        assert_eq!(
            b.send_actor_chat(a_id, "internal mismatch".into(), None, None, None)
                .await
                .unwrap_err()
                .to_string(),
            SESSION_REFUSED,
        );
        assert!(b.session_actors.lock().unwrap().is_empty());
        assert_eq!(journals(), before);

        // A cached actor skips the initial journal load. Revoke its run-local
        // admission and require the actor itself to refuse before writing.
        let generation = b.ensure_session_actor(b_id).unwrap().generation;
        let admitted = &b.account_preview().unwrap().created;
        let model = admitted.lock().unwrap().remove(b_id).unwrap();
        assert_eq!(
            b.send_actor_chat(b_id, "revoked admission".into(), None, None, None)
                .await
                .unwrap_err()
                .to_string(),
            SESSION_REFUSED,
        );
        assert_eq!(b.actor_generation_for_test(b_id), Some(generation));
        admitted.lock().unwrap().insert(b_id.to_owned(), model);
        b.shutdown_actor_for_test(b_id).await.unwrap();
        assert_eq!(journals(), before);
        assert_eq!(
            std::fs::read_dir(state.join("sessions")).unwrap().count(),
            3
        );

        chat(&mut a_socket, "a-second", a_id, SECOND_PROMPT, SECOND_REPLY).await;
        // The B turn follows the A broadcast. The B frame reader rejects
        // any A event that escaped before B's own terminal frame.
        chat(&mut b_socket, "b-first", b_id, B_PROMPT, B_REPLY).await;
        let (listener, a_first, a_second, b_first) = provider.await.unwrap();
        let message =
            |role, text| json!({"role": role, "content": [{"type": "input_text", "text": text}]});
        assert_eq!(
            conversation_input(&a_first),
            json!([message("user", FIRST_PROMPT)])
        );
        assert_eq!(
            conversation_input(&a_second),
            json!([
                message("user", FIRST_PROMPT),
                message("assistant", FIRST_REPLY),
                message("user", SECOND_PROMPT)
            ]),
        );
        assert_eq!(
            conversation_input(&b_first),
            json!([message("user", B_PROMPT)])
        );
        a.shutdown_actor_for_test(a_id).await.unwrap();
        b.shutdown_actor_for_test(b_id).await.unwrap();
        a_socket.close(None).await.unwrap();
        b_socket.close(None).await.unwrap();
        a_server.await.unwrap();
        b_server.await.unwrap();
        assert_eq!(
            listener.into_std().unwrap().accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "no refusal may issue a provider request",
        );
    })
    .await
    .expect("account-binding rehearsal timed out");
}

#[tokio::test]
async fn native_responses_preview_requires_fresh_complete_catalog_for_admission() {
    tokio::time::timeout(Duration::from_secs(20), async {
        const BINDING: &str = "preview-catalog-account";
        const RETIRED: &str = "opaque/retired-fixture";

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let start = Instant::now();
        let now = Arc::new(Mutex::new(start));
        let clock = now.clone();
        let preview = AccountPreview::new(BINDING, move || *clock.lock().unwrap());
        let daemon = Arc::new(account_daemon(&state, &listener, KEY, preview));
        let provider = tokio::spawn(async move {
            list_once(&listener, KEY, Some(RETIRED)).await;
            let first = respond_once(&listener, KEY, FIRST_REPLY).await;
            list_once(&listener, KEY, Some(RETIRED)).await;
            let (mut request, length) = read_request(&listener, "GET /v1/models", KEY).await;
            assert_eq!(length.unwrap_or_default(), 0);
            // A valid leading ID must not survive an invalid remainder.
            let invalid = json!({"data": [{"id": MODEL}, {"id": ""}]});
            write_response(&mut request, "application/json", &invalid.to_string()).await;
            let (mut request, length) = read_request(&listener, "GET /v1/models", KEY).await;
            assert_eq!(length.unwrap_or_default(), 0);
            write_response(&mut request, "application/json", r#"{"data":[]}"#).await;
            list_once(&listener, KEY, None).await;
            let second = respond_once(&listener, KEY, SECOND_REPLY).await;
            (listener, first, second)
        });
        let (mut socket, server) = connect(daemon.clone()).await;
        let new = json!({"cwd": workspace, "model": MODEL});
        let retired = json!({"cwd": workspace, "model": RETIRED});
        let full_catalog = json!({
            "models": [{"id": MODEL}, {"id": RETIRED}], "source": "provider", "network_probed": true,
        });
        assert_eq!(
            rpc(&mut socket, "models", json!({})).await["result"],
            full_catalog,
        );

        *now.lock().unwrap() = start + MODEL_CATALOG_CACHE_TTL - Duration::from_nanos(1);
        let created = rpc(&mut socket, "new", new.clone()).await;
        let id = created["result"]["session"]["session_id"].as_str().unwrap();
        chat(&mut socket, "first", id, FIRST_PROMPT, FIRST_REPLY).await;
        daemon.shutdown_actor_for_test(id).await.unwrap();

        // A successful `new` changes the socket attachment. Keep the original
        // socket attached to the same session for all of its chat attempts.
        let (mut new_socket, new_server) = connect(daemon.clone()).await;
        let sessions = state.join("sessions");
        let journal = sessions.join(id).join("events.jsonl");
        let before = std::fs::read(&journal).unwrap();
        let denied_chat = json!({"session_id": id, "text": "must not be accepted"});
        for phase in ["expired", "failed refresh", "empty listing"] {
            match phase {
                "expired" => {
                    // Both admissions succeeded one tick earlier, without a refresh.
                    *now.lock().unwrap() = start + MODEL_CATALOG_CACHE_TTL;
                }
                "failed refresh" => {
                    assert_eq!(
                        rpc(&mut socket, "models", json!({})).await["result"],
                        full_catalog,
                    );
                    // Prove the next refusal is caused by refresh failure, not
                    // expiry: this new admission succeeds and the clock stays put.
                    assert_eq!(
                        rpc(&mut new_socket, "new", retired.clone()).await["result"]["model"],
                        RETIRED,
                    );
                    assert_refused(
                        &rpc(&mut socket, "models", json!({})).await,
                        "native_fixture_catalog",
                        "provider catalog response was invalid",
                    );
                }
                "empty listing" => assert_eq!(
                    rpc(&mut socket, "models", json!({})).await["result"],
                    json!({"models": [], "source": "provider", "network_probed": true}),
                ),
                _ => unreachable!(),
            }
            let session_count = std::fs::read_dir(&sessions).unwrap().count();
            for params in [&new, &retired] {
                assert_refused(
                    &rpc(&mut socket, "new", params.clone()).await,
                    "new_session",
                    CATALOG_UNAVAILABLE,
                );
            }
            assert_refused(
                &rpc(&mut socket, "chat", denied_chat.clone()).await,
                "chat",
                CATALOG_UNAVAILABLE,
            );
            assert_eq!(std::fs::read(&journal).unwrap(), before, "{phase}");
            assert_eq!(
                std::fs::read_dir(&sessions).unwrap().count(),
                session_count,
                "{phase}",
            );
        }

        assert_eq!(
            rpc(&mut socket, "models", json!({})).await["result"],
            json!({"models": [{"id": MODEL}], "source": "provider", "network_probed": true}),
        );
        assert_refused(
            &rpc(&mut socket, "new", retired).await,
            "new_session",
            MODEL_REFUSED,
        );
        assert_eq!(
            rpc(&mut new_socket, "new", new).await["result"]["model"],
            MODEL,
        );
        chat(&mut socket, "second", id, SECOND_PROMPT, SECOND_REPLY).await;

        let (listener, first, second) = provider.await.unwrap();
        let message =
            |role, text| json!({"role": role, "content": [{"type": "input_text", "text": text}]});
        assert_eq!(
            conversation_input(&first),
            json!([message("user", FIRST_PROMPT)])
        );
        assert_eq!(
            conversation_input(&second),
            json!([
                message("user", FIRST_PROMPT),
                message("assistant", FIRST_REPLY),
                message("user", SECOND_PROMPT)
            ]),
        );
        daemon.shutdown_actor_for_test(id).await.unwrap();
        socket.close(None).await.unwrap();
        new_socket.close(None).await.unwrap();
        server.await.unwrap();
        new_server.await.unwrap();
        assert_eq!(
            listener.into_std().unwrap().accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "only the five scripted listings and two admitted turns may reach the provider",
        );
    })
    .await
    .expect("catalog freshness rehearsal timed out");
}
