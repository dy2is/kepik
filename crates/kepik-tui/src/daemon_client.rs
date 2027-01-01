use futures_util::{Sink, SinkExt, Stream, StreamExt};
use kepik_types::{
    OpaqueId, ReplyParts, RpcRequest, RpcResponse, ServerFrame, SubagentSpawnEvent,
    SubagentSteerEvent, WireEvent,
};
use serde_json::Value;
use std::collections::VecDeque;
use std::env;
use std::io;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_tungstenite::{connect_async_with_config, tungstenite::Message};

/// Daemon transport with exactly one reader and one ordered writer.
///
/// The reader never calls UI code. Unsolicited events are queued while an RPC
/// is being correlated, so a streaming turn cannot be lost behind an attach,
/// chat, or approval response.
pub struct DaemonClient {
    endpoint: String,
    outgoing: mpsc::Sender<Message>,
    incoming: mpsc::Receiver<ClientFrame>,
    inbox_notify: Arc<Notify>,
    reply_progress: Arc<Mutex<Option<(u64, Instant)>>>,
    deferred: VecDeque<ClientFrame>,
    next_id: u64,
    connected: bool,
    transport: JoinHandle<()>,
}

/// One owned reconnect/attach operation. Dropping it cancels the operation and
/// closes its transport, including an uncollected successful result.
pub struct ReconnectAttempt {
    result: Option<oneshot::Receiver<io::Result<(DaemonClient, RpcResponse)>>>,
    task: JoinHandle<()>,
}

impl ReconnectAttempt {
    /// Take the result once without waiting. Pending and already-consumed
    /// attempts return `None`; an unexpectedly closed channel is an error once.
    pub fn try_result(&mut self) -> Option<io::Result<(DaemonClient, RpcResponse)>> {
        let result = match self.result.as_mut()?.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return None,
            Err(oneshot::error::TryRecvError::Closed) => Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "daemon reconnect attempt ended before returning a result",
            )),
        };
        self.result = None;
        Some(result)
    }
}

impl Drop for ReconnectAttempt {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub const DEFAULT_DAEMON_ENDPOINT: &str = "ws://127.0.0.1:8791";
const OUTBOX_CAPACITY: usize = 64;
const INBOX_CAPACITY: usize = 256;
// Bound one synchronous UI poll by the existing inbox capacity. Remaining
// frames stay queued for the next existing poll; no extra tick is needed.
pub(crate) const POLL_FRAME_BUDGET: usize = INBOX_CAPACITY;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RPC_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
static NEXT_RECEIPT_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Resolve the daemon endpoint without ever guessing a provider URL.
///
/// An explicit endpoint (for example, a CLI argument) wins over the
/// compatibility `KEPIK_DAEMON_ENDPOINT` knob.  Kern's service configuration
/// then follows with `KEPIK_SERVE_URI`, `KEPIK_SERVE_PORT`, and finally the Rust
/// daemon's loopback default.  Keeping this policy in the transport means
/// reconnects use exactly the same normalized endpoint as the first connect.
pub fn discover_endpoint(explicit: Option<&str>) -> io::Result<String> {
    let daemon_endpoint = env::var("KEPIK_DAEMON_ENDPOINT").ok();
    let serve_uri = env::var("KEPIK_SERVE_URI").ok();
    let serve_port = env::var("KEPIK_SERVE_PORT").ok();
    endpoint_from_config(
        explicit,
        daemon_endpoint.as_deref(),
        serve_uri.as_deref(),
        serve_port.as_deref(),
    )
}

/// Resolve an endpoint from supplied configuration values.  This pure helper
/// keeps precedence and validation deterministic in tests and avoids tests
/// mutating process-global environment variables.
pub fn endpoint_from_config(
    explicit: Option<&str>,
    daemon_endpoint: Option<&str>,
    serve_uri: Option<&str>,
    serve_port: Option<&str>,
) -> io::Result<String> {
    let candidate = [explicit, daemon_endpoint, serve_uri]
        .into_iter()
        .flatten()
        .find(|value| !value.trim().is_empty());
    if let Some(endpoint) = candidate {
        return normalize_endpoint(endpoint);
    }
    if let Some(port) = serve_port.filter(|value| !value.trim().is_empty()) {
        let port = port.trim().parse::<u16>().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "KEPIK_SERVE_PORT must be an integer between 1 and 65535",
            )
        })?;
        if port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "KEPIK_SERVE_PORT must be an integer between 1 and 65535",
            ));
        }
        return Ok(format!("ws://127.0.0.1:{port}"));
    }
    Ok(DEFAULT_DAEMON_ENDPOINT.to_owned())
}

/// Normalize and validate a Kern WebSocket endpoint.  Bare host:port values
/// are accepted for operator convenience; HTTP/provider endpoints are not.
pub fn normalize_endpoint(endpoint: &str) -> io::Result<String> {
    let endpoint = endpoint.trim();
    if endpoint.is_empty() || endpoint.chars().any(char::is_whitespace) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "daemon endpoint must be a non-empty WebSocket URI",
        ));
    }
    let normalized = if endpoint.starts_with("ws://") || endpoint.starts_with("wss://") {
        endpoint.to_owned()
    } else if endpoint.contains("://") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "daemon endpoint must use ws:// or wss://",
        ));
    } else {
        format!("ws://{endpoint}")
    };
    let authority = normalized
        .strip_prefix("ws://")
        .or_else(|| normalized.strip_prefix("wss://"))
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default();
    if authority.is_empty() || authority.starts_with(':') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "daemon endpoint must include a host",
        ));
    }
    Ok(normalized)
}

#[derive(Debug, Clone)]
pub enum ClientFrame {
    Server(Box<ServerFrame>),
    TransportNotice(String),
}

impl ClientFrame {
    /// Return the matching reply by value. Keep other frames, including
    /// unrelated responses, intact for the caller's deferred queue.
    fn into_reply(self, id: &OpaqueId) -> Result<RpcResponse, Self> {
        if let Self::Server(frame) = self {
            match *frame {
                ServerFrame::Response { response }
                    if response.req_id.as_ref() == Some(id) || response.id.as_ref() == Some(id) =>
                {
                    Ok(response)
                }
                _ => Err(Self::Server(frame)),
            }
        } else {
            Err(self)
        }
    }

    /// Answer or visible reasoning text: many of these can share one paint.
    pub(crate) fn is_text_delta(&self, session: &str) -> bool {
        let Self::Server(frame) = self else {
            return false;
        };
        let ServerFrame::Event { event } = frame.as_ref() else {
            return false;
        };
        event.session_id == session
            && match event.event.as_str() {
                "text" | "assistant_delta" => true,
                "thinking" | "thinking_delta" => {
                    crate::reducer::visible_reasoning(&event.payload).is_some()
                }
                _ => false,
            }
    }
}

impl DaemonClient {
    pub async fn connect(endpoint: &str) -> io::Result<Self> {
        let url = normalize_endpoint(endpoint)?;
        let (socket, _) = tokio::time::timeout(
            CONNECT_TIMEOUT,
            connect_async_with_config(url.clone(), None, true),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "daemon connect timed out"))?
        .map_err(|error| io::Error::other(error.to_string()))?;
        let (mut writer, mut reader) = socket.split();
        let (outgoing, mut outgoing_rx) = mpsc::channel::<Message>(OUTBOX_CAPACITY);
        let (incoming, incoming_rx) = mpsc::channel::<ClientFrame>(INBOX_CAPACITY);
        let inbox_notify = Arc::new(Notify::new());
        let reader_notify = Arc::clone(&inbox_notify);
        let reply_progress = Arc::new(Mutex::new(None));
        let reader_progress = Arc::clone(&reply_progress);
        let transport = tokio::spawn(async move {
            // Either half ending tears down the other. A failed writer must
            // wake an RPC waiting on the reader; reconnect must not leave an
            // idle reader task holding the previous socket alive.
            let peer_closed = tokio::select! {
                () = write_loop(&mut writer, &mut outgoing_rx) => false,
                peer_closed = read_loop(&mut reader, &incoming, &reader_notify, &reader_progress) => peer_closed,
            };
            // Wake any UI waiter once on transport close so disconnect state
            // is observed without waiting for an idle tick.
            reader_notify.notify_one();
            if peer_closed {
                // Tungstenite queues the close reply when it reads Close.
                // Reunite to discard any unsent item in the split sink, then
                // flush the reply without waiting for the peer to end TCP.
                let mut socket = writer.reunite(reader).expect("matching WebSocket halves");
                let _ = tokio::time::timeout(WRITE_TIMEOUT, socket.flush()).await;
            }
            // The first close notification may have been consumed while the
            // close reply was flushing. Make the disconnected inbox visible
            // before the final wake, including when the UI is parked.
            drop(incoming);
            reader_notify.notify_one();
        });
        Ok(Self {
            endpoint: url,
            outgoing,
            incoming: incoming_rx,
            inbox_notify,
            reply_progress,
            deferred: VecDeque::new(),
            next_id: 1,
            connected: true,
            transport,
        })
    }

    pub async fn reconnect(&mut self) -> io::Result<()> {
        // JoinHandle::drop detaches rather than aborting.  Abort the old
        // transport before replacing it or a reconnect can leave a second
        // reader/writer pair alive on the same client.
        self.transport.abort();
        self.connected = false;
        let mut replacement = Self::connect(&self.endpoint).await?;
        replacement.next_id = self.next_id;
        *self = replacement;
        Ok(())
    }

    /// Disconnect the old transport and start one owned reconnect/attach.
    /// The replacement preserves request IDs and uses the normal connect/RPC
    /// deadlines. No mutation or queued frame from the old client is replayed.
    pub fn begin_reconnect(&mut self, session_id: &str, since: u64) -> ReconnectAttempt {
        self.disconnect();
        let endpoint = self.endpoint.clone();
        let next_id = self.next_id;
        let session_id = session_id.to_owned();
        let (result_tx, result) = oneshot::channel();
        let task = tokio::spawn(async move {
            let result = async {
                let mut client = Self::connect(&endpoint).await?;
                client.next_id = next_id;
                let response = client
                    .request(
                        "attach",
                        serde_json::json!({
                            "session_id": session_id,
                            "session": session_id,
                            "since_event_n": since,
                        }),
                    )
                    .await?;
                Ok((client, response))
            }
            .await;
            let _ = result_tx.send(result);
        });
        ReconnectAttempt {
            result: Some(result),
            task,
        }
    }

    /// Reconnect the view and request authoritative state. Never replay an
    /// unacknowledged chat, approval or other mutation from the old connection.
    pub async fn reconnect_and_attach(
        &mut self,
        session_id: &str,
        since_event_n: u64,
    ) -> io::Result<RpcResponse> {
        self.reconnect().await?;
        self.request(
            "attach",
            serde_json::json!({
                "session_id": session_id,
                "session": session_id,
                "since_event_n": since_event_n,
            }),
        )
        .await
    }

    pub fn disconnect(&mut self) {
        self.connected = false;
        self.transport.abort();
    }

    pub async fn request(&mut self, method: &str, params: Value) -> io::Result<RpcResponse> {
        self.request_with_timeout(method, params, RPC_TIMEOUT).await
    }

    /// Request a daemon-owned sub-agent spawn. Daemon refusals stay in
    /// `RpcResponse::error`; transport failures use the outer I/O result.
    pub async fn spawn_subagent(
        &mut self,
        payload: &SubagentSpawnEvent,
    ) -> io::Result<RpcResponse> {
        const KEYS: &[&str] = &[
            "schema_version",
            "session_id",
            "handle",
            "parent_handle",
            "task",
            "objective",
            "deliverable",
            "model",
            "depth",
            "lease",
            "budget",
            "started_at",
        ];
        self.request(
            "subagent_spawn",
            swarm_params(payload, &payload.extra, KEYS)?,
        )
        .await
    }

    /// Request steering using the shared handle, action, seam and instruction
    /// fields. Acceptance and streamed state both come from the daemon.
    pub async fn steer_subagent(
        &mut self,
        payload: &SubagentSteerEvent,
    ) -> io::Result<RpcResponse> {
        const KEYS: &[&str] = &[
            "schema_version",
            "session_id",
            "handle",
            "steering_id",
            "action",
            "seam",
            "instruction",
            "journal_seq",
        ];
        self.request(
            "subagent_steer",
            swarm_params(payload, &payload.extra, KEYS)?,
        )
        .await
    }

    /// Enqueue a spawn without waiting for the daemon; match the returned ID
    /// against response frames from `poll_frames`.
    pub fn send_spawn_subagent(&mut self, payload: &SubagentSpawnEvent) -> io::Result<OpaqueId> {
        const KEYS: &[&str] = &[
            "schema_version",
            "session_id",
            "handle",
            "parent_handle",
            "task",
            "objective",
            "deliverable",
            "model",
            "depth",
            "lease",
            "budget",
            "started_at",
        ];
        self.send_request(
            "subagent_spawn",
            swarm_params(payload, &payload.extra, KEYS)?,
        )
    }

    /// Enqueue steering without waiting for the daemon; match the returned ID
    /// against response frames from `poll_frames`.
    pub fn send_steer_subagent(&mut self, payload: &SubagentSteerEvent) -> io::Result<OpaqueId> {
        const KEYS: &[&str] = &[
            "schema_version",
            "session_id",
            "handle",
            "steering_id",
            "action",
            "seam",
            "instruction",
            "journal_seq",
        ];
        self.send_request(
            "subagent_steer",
            swarm_params(payload, &payload.extra, KEYS)?,
        )
    }

    /// Only a validated part of the requested reply resets the inactivity
    /// timeout. A busy event stream cannot keep the request alive.
    /// Timeout never retries the operation; delivery may already have occurred.
    pub async fn request_with_timeout(
        &mut self,
        method: &str,
        params: Value,
        deadline: Duration,
    ) -> io::Result<RpcResponse> {
        let id = self.next_id;
        let progress = Arc::clone(&self.reply_progress);
        let started = Instant::now();
        // A maximum-size reply takes 64 full parts. Bound a slow trickle too.
        let limit = deadline.saturating_mul(64);
        {
            let response = self.request_inner(method, params);
            tokio::pin!(response);
            let mut remaining = deadline;
            loop {
                if let Ok(result) = tokio::time::timeout(remaining, &mut response).await {
                    return result;
                }
                let Some((part_id, received)) = *progress.lock().unwrap() else {
                    break;
                };
                remaining = deadline
                    .saturating_sub(received.elapsed())
                    .min(limit.saturating_sub(started.elapsed()));
                if part_id != id || remaining.is_zero() {
                    break;
                }
            }
        }
        self.disconnect();
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "daemon RPC timed out; delivery uncertain, reconnect without resending",
        ))
    }

    async fn request_inner(&mut self, method: &str, params: Value) -> io::Result<RpcResponse> {
        let id = self.send_request(method, params)?;

        for earlier in 0..self.deferred.len() {
            let frame = self
                .deferred
                .pop_front()
                .expect("deferred length was positive");
            match frame.into_reply(&id) {
                Ok(response) => {
                    // Put unrelated frames already scanned back ahead of later ones.
                    self.deferred.rotate_right(earlier);
                    return Ok(response);
                }
                Err(frame) => self.deferred.push_back(frame),
            }
        }
        while let Some(frame) = self.incoming.recv().await {
            let frame = match frame.into_reply(&id) {
                Ok(response) => return Ok(response),
                Err(frame) => frame,
            };
            if self.deferred.len() >= INBOX_CAPACITY {
                self.disconnect();
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted,
                    "daemon deferred frames exceeded limit; reconnect to replay authoritative state"));
            }
            self.deferred.push_back(frame);
        }
        self.connected = false;
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "daemon connection ended before RPC response",
        ))
    }

    pub fn send_request(&mut self, method: &str, params: Value) -> io::Result<OpaqueId> {
        if !self.is_connected() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "daemon is disconnected",
            ));
        }
        let id = Value::from(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        let mut request = RpcRequest::new(id.clone(), method, params);
        if matches!(method, "attach" | "state" | "history")
            && (request.params.is_object() || request.params.is_null())
        {
            request.params["reply_parts"] = Value::Bool(true);
        }
        let encoded = serde_json::to_string(&request)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        self.outgoing
            .try_send(Message::Text(encoded.into()))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    io::Error::new(io::ErrorKind::WouldBlock, "daemon outbox is full")
                }
                mpsc::error::TrySendError::Closed(_) => {
                    io::Error::new(io::ErrorKind::BrokenPipe, "daemon writer stopped")
                }
            })?;
        Ok(id)
    }

    /// Whether a bounded poll left frames waiting to be reduced.
    ///
    /// The inbox length is observable without receiving, so reconnect can wait
    /// for the next existing poll instead of replacing a disconnected client
    /// while a second buffered batch still contains terminal events.
    pub fn has_pending_frames(&self) -> bool {
        !self.deferred.is_empty() || !self.incoming.is_empty()
    }

    /// Wait until a daemon frame is ready to drain or the transport signals an
    /// arrival/close edge. Registers the coalescing waiter before checking
    /// `has_pending_frames()` so concurrent enqueues cannot be lost and an
    /// empty closed inbox never busy-spins.
    pub async fn wait_for_frame(&self) {
        let notified = self.inbox_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.has_pending_frames() {
            return;
        }
        notified.await;
    }

    /// Only consecutive text deltas may share the previous paint's remaining
    /// time. No timer is armed before the first arrival. Store each frame
    /// before awaiting another so input can cancel this wait without loss.
    pub(crate) async fn wait_for_batch(
        &mut self,
        session: &str,
        until: Option<std::time::Instant>,
    ) {
        let Some(deadline) = until.filter(|d| {
            self.deferred.is_empty() && self.is_connected() && *d > std::time::Instant::now()
        }) else {
            return self.wait_for_frame().await;
        };
        let Some(mut frame) = self.incoming.recv().await else {
            return;
        };
        loop {
            let text = frame.is_text_delta(session);
            self.deferred.push_back(frame);
            if !text
                || self.deferred.len() >= POLL_FRAME_BUDGET
                || std::time::Instant::now() >= deadline
            {
                return;
            }
            let Ok(Some(next)) =
                tokio::time::timeout_at(deadline.into(), self.incoming.recv()).await
            else {
                return;
            };
            frame = next;
        }
    }

    pub fn poll_frames(&mut self) -> Vec<ClientFrame> {
        let mut frames = if self.has_pending_frames() {
            Vec::with_capacity(POLL_FRAME_BUDGET)
        } else {
            Vec::new()
        };
        while frames.len() < POLL_FRAME_BUDGET {
            let Some(frame) = self.deferred.pop_front() else {
                break;
            };
            frames.push(frame);
        }
        while frames.len() < POLL_FRAME_BUDGET {
            match self.incoming.try_recv() {
                Ok(frame) => frames.push(frame),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.connected = false;
                    break;
                }
            }
        }
        frames
    }

    pub fn is_connected(&self) -> bool {
        self.connected && !self.transport.is_finished()
    }

    #[cfg(test)]
    pub(crate) async fn disconnected_with_buffered(
        deferred: Vec<ClientFrame>,
        inbox: Vec<ClientFrame>,
    ) -> Self {
        let (outgoing, _outgoing_rx) = mpsc::channel(OUTBOX_CAPACITY);
        let (incoming, incoming_rx) = mpsc::channel(INBOX_CAPACITY);
        let mut transport = tokio::spawn(async move {
            for frame in inbox {
                incoming.try_send(frame).unwrap();
            }
        });
        (&mut transport).await.unwrap();
        Self {
            endpoint: DEFAULT_DAEMON_ENDPOINT.to_owned(),
            outgoing,
            incoming: incoming_rx,
            inbox_notify: Arc::new(Notify::new()),
            reply_progress: Arc::default(),
            deferred: deferred.into(),
            next_id: 1,
            // Model a graceful stop: the transport has ended but polling
            // has not yet observed the drained inbox's disconnected edge.
            connected: true,
            transport,
        }
    }

    pub fn poll_events(&mut self) -> Vec<WireEvent> {
        let mut events = Vec::new();
        for frame in self.poll_frames() {
            collect_event(frame, &mut events);
        }
        events
    }
}

// The daemon consumes the same shared envelopes as flat RPC params. Each
// envelope carries an open-world `extra` map that serde flattens into that same
// object, so an extension key could shadow a transport-owned key (`method`,
// `req_id`, `id`, `params`) or one of the envelope's own canonical fields
// (`handle`, `action`, `instruction`, ...). A shadowed key would silently
// replace the value the daemon reads, so it is refused rather than flattened.
//
// `canonical` is supplied by the caller because it is exactly the envelope's
// serialized field names; deriving it generically would mean re-deserializing
// the payload that was just serialized.
fn swarm_params(
    payload: &impl serde::Serialize,
    extra: &std::collections::BTreeMap<String, Value>,
    canonical: &[&str],
) -> io::Result<Value> {
    if ["method", "req_id", "id", "params"]
        .iter()
        .chain(canonical)
        .any(|key| extra.contains_key(*key))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "swarm payload extension shadows a reserved or canonical RPC field",
        ));
    }
    serde_json::to_value(payload).map_err(io::Error::other)
}

impl Drop for DaemonClient {
    fn drop(&mut self) {
        self.transport.abort();
    }
}

fn collect_event(frame: ClientFrame, events: &mut Vec<WireEvent>) {
    match frame {
        ClientFrame::Server(frame) => match *frame {
            ServerFrame::Event { event } | ServerFrame::Error { event } => events.push(event),
            ServerFrame::Response { .. } => {}
        },
        ClientFrame::TransportNotice(_) => {}
    }
}

async fn write_loop<W>(mut writer: W, outgoing: &mut mpsc::Receiver<Message>)
where
    W: Sink<Message> + Unpin,
{
    while let Some(message) = outgoing.recv().await {
        if !matches!(
            tokio::time::timeout(WRITE_TIMEOUT, writer.send(message)).await,
            Ok(Ok(()))
        ) {
            break;
        }
    }
}

async fn read_loop<R>(
    mut reader: R,
    incoming: &mpsc::Sender<ClientFrame>,
    inbox_notify: &Notify,
    reply_progress: &Mutex<Option<(u64, Instant)>>,
) -> bool
where
    R: Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let receipt_epoch = NEXT_RECEIPT_EPOCH.fetch_add(1, Ordering::Relaxed);
    let mut receipt_ordinal = 0_u64;
    let mut parts = ReplyParts::default();
    while let Some(message) = reader.next().await {
        let message = match message {
            Ok(message) => message,
            Err(error) => {
                let _ = incoming.try_send(ClientFrame::TransportNotice(format!(
                    "daemon read error: {error}"
                )));
                inbox_notify.notify_one();
                break;
            }
        };
        let text = match message {
            Message::Close(_) => return true,
            Message::Text(text) => text,
            _ => continue,
        };
        let frame = match serde_json::from_str::<ServerFrame>(&text) {
            Ok(mut frame) => {
                if let ServerFrame::Response { response } = &mut frame {
                    match parts.push(response) {
                        Ok(true) => {}
                        Ok(false) => {
                            if let Some(id) = response
                                .req_id
                                .as_ref()
                                .or(response.id.as_ref())
                                .and_then(Value::as_u64)
                            {
                                *reply_progress.lock().unwrap() = Some((id, Instant::now()));
                            }
                            continue;
                        }
                        Err(_) => break,
                    }
                }
                if let ServerFrame::Event { event } | ServerFrame::Error { event } = &mut frame {
                    if event.server_event_id.is_none()
                        && event.journal_n.is_none()
                        && event.event_n.is_none()
                    {
                        receipt_ordinal += 1;
                        // Private projection metadata distinguishes unsequenced
                        // receipts without inventing a daemon identity or cursor.
                        event.extra.insert(
                            "_kepik_client_receipt".into(),
                            Value::String(format!(
                                "client-receipt:{receipt_epoch}:{receipt_ordinal}"
                            )),
                        );
                    }
                }
                ClientFrame::Server(Box::new(frame))
            }
            Err(_) if parts.is_pending() => break,
            Err(error) => ClientFrame::TransportNotice(format!("malformed daemon frame: {error}")),
        };
        if incoming.try_send(frame).is_err() {
            let _ = incoming.try_send(ClientFrame::TransportNotice(
                "daemon inbox is full; reconnect to replay authoritative state".into(),
            ));
            inbox_notify.notify_one();
            break;
        }
        inbox_notify.notify_one();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ComposerDraft, GenerationState, ProjectionReducer, Theme, ViewState};
    use serde_json::json;
    use std::time::Duration;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;
    use tokio_tungstenite::{accept_async, WebSocketStream};

    const DEADLINE: Duration = Duration::from_secs(3);

    struct FixtureTask(JoinHandle<()>);

    impl Drop for FixtureTask {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    async fn receive_request(socket: &mut WebSocketStream<TcpStream>) -> RpcRequest {
        let message = timeout(DEADLINE, socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        serde_json::from_str(message.to_text().unwrap()).unwrap()
    }

    async fn assert_socket_closed(socket: &mut WebSocketStream<TcpStream>) {
        assert!(matches!(
            timeout(DEADLINE, socket.next()).await.unwrap(),
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));
    }

    fn reply_part(request: &RpcRequest, offset: usize, total: usize, data: &str) -> Value {
        json!({"req_id":request.req_id,"id":request.req_id,"result":{
            "_kepik_part":offset,"total_bytes":total,"data":data
        }})
    }

    #[tokio::test]
    async fn only_valid_parts_of_the_expected_reply_extend_the_rpc_timeout() {
        for scenario in ["progress", "stalled", "other"] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let mut server = FixtureTask(tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = accept_async(stream).await.unwrap();
                let other = receive_request(&mut socket).await;
                let request = receive_request(&mut socket).await;
                let target = if scenario == "other" {
                    &other
                } else {
                    &request
                };
                let data = r#"{"n":1}"#;
                for (offset, byte) in data.char_indices() {
                    if offset != 0 {
                        tokio::time::sleep(Duration::from_millis(75)).await;
                    }
                    let frame = if scenario == "stalled" && offset != 0 {
                        json!({"session":"s","event":"text","text":"unrelated"})
                    } else {
                        reply_part(target, offset, data.len(), &byte.to_string())
                    };
                    if socket.send(Message::text(frame.to_string())).await.is_err() {
                        break;
                    }
                }
            }));
            let mut client = DaemonClient::connect(&address.to_string()).await.unwrap();
            // Both requests share the connection. Only one is awaited.
            let first = client.send_request("history", json!({})).unwrap();
            assert_eq!(first, json!(1));
            let result = client
                .request_with_timeout("attach", json!({}), Duration::from_millis(250))
                .await;
            if scenario == "progress" {
                assert_eq!(result.unwrap().result, Some(json!({"n":1})));
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
                assert!(!client.is_connected());
            }
            timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn reply_parts_only_resolve_a_complete_snapshot_and_keep_interleaved_frames() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let version = receive_request(&mut socket).await;
            assert_eq!(version.params, json!({}));
            let attach = receive_request(&mut socket).await;
            assert_eq!(attach.params["reply_parts"], true);
            let first = r#"{"row":"été🌿"#;
            let last = r#"\nfin"}"#;
            let total = first.len() + last.len();
            for frame in [
                reply_part(&attach, 0, total, first),
                json!({"session":"s","event":"text","text":"live"}),
                json!({"id":version.req_id,"result":{"version":1}}),
                reply_part(&attach, first.len(), total, last),
            ] {
                socket.send(Message::text(frame.to_string())).await.unwrap();
            }
            socket.close(None).await.unwrap();
        }));
        let mut client = DaemonClient::connect(&address.to_string()).await.unwrap();
        let version = client.send_request("version", json!({})).unwrap();
        let snapshot = timeout(DEADLINE, client.request("attach", json!({})))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snapshot.result, Some(json!({"row":"été🌿\nfin"})));
        let mut other = client.poll_frames();
        assert_eq!(other.len(), 2);
        assert_eq!(
            other.pop().unwrap().into_reply(&version).unwrap().result,
            Some(json!({"version":1}))
        );
        assert!(other[0].is_text_delta("s"));
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn reply_parts_are_discarded_on_corruption_or_disconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut server = FixtureTask(tokio::spawn(async move {
            for attempt in 0..3 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = accept_async(stream).await.unwrap();
                let request = receive_request(&mut socket).await;
                let first = reply_part(&request, 0, 2, "{");
                socket.send(Message::text(first.to_string())).await.unwrap();
                if attempt == 0 {
                    socket.close(None).await.unwrap();
                    continue;
                }
                let last = reply_part(&request, usize::from(attempt == 2), 2, "}");
                socket.send(Message::text(last.to_string())).await.unwrap();
                if attempt == 1 {
                    assert_socket_closed(&mut socket).await;
                }
            }
        }));
        let mut client = DaemonClient::connect(&address.to_string()).await.unwrap();
        for _ in 0..2 {
            let result = timeout(DEADLINE, client.request("history", json!({})))
                .await
                .unwrap();
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
            assert!(client.poll_frames().is_empty());
            client.reconnect().await.unwrap();
        }
        let result = timeout(DEADLINE, client.request("history", json!({})))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.result, Some(json!({})));
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn reply_parts_stop_the_reader_on_malformed_json_only_during_assembly() {
        let request = RpcRequest::new(1, "attach", json!({}));
        for bad in [r#"{"req_id":1,"result":{"_kepik_part":"#, "[]"] {
            let (tx, mut rx) = mpsc::channel(4);
            let reader = futures_util::stream::iter([
                Ok(Message::text("[]")),
                Ok(Message::text(reply_part(&request, 0, 2, "{").to_string())),
                Ok(Message::text(bad)),
                Ok(Message::text(reply_part(&request, 1, 2, "}").to_string())),
            ]);
            assert!(!read_loop(reader, &tx, &Notify::new(), &Mutex::new(None)).await);
            assert!(matches!(rx.try_recv(), Ok(ClientFrame::TransportNotice(_))));
            assert!(rx.is_empty());
        }
    }

    #[tokio::test]
    async fn owned_reconnect_keeps_ui_responsive_until_attach_barrier_releases() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (chat_seen_tx, chat_seen) = oneshot::channel();
        let (attach_seen_tx, attach_seen) = oneshot::channel();
        let (release_attach, release_attach_rx) = oneshot::channel();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut first = accept_async(stream).await.unwrap();
            let chat = receive_request(&mut first).await;
            assert_eq!(chat.method, "chat");
            assert_eq!(chat.params["text"], "do not resend");
            assert_eq!(chat.req_id, Some(json!(1)));
            chat_seen_tx.send(()).unwrap();
            assert_socket_closed(&mut first).await;

            let (stream, _) = listener.accept().await.unwrap();
            let mut second = accept_async(stream).await.unwrap();
            let attach = receive_request(&mut second).await;
            assert_eq!(attach.method, "attach");
            assert_eq!(attach.req_id, Some(json!(2)));
            assert_eq!(
                attach.params,
                json!({"session_id":"session", "session":"session", "since_event_n":42,"reply_parts":true})
            );
            attach_seen_tx.send(()).unwrap();
            release_attach_rx.await.unwrap();
            second
                .send(Message::Text(
                    json!({"req_id":attach.req_id,"result":{"running":true,"queue":[]}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            // The next request is a barrier proving no old mutation was resent.
            let ping = receive_request(&mut second).await;
            assert_eq!(ping.method, "ping");
            assert_eq!(ping.req_id, Some(json!(3)));
            second
                .send(Message::Text(
                    json!({"req_id":ping.req_id,"result":{"ok":true}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            assert_socket_closed(&mut second).await;
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        client
            .send_request("chat", json!({"text":"do not resend"}))
            .unwrap();
        timeout(DEADLINE, chat_seen).await.unwrap().unwrap();

        let mut attempt = client.begin_reconnect("session", 42);
        assert!(!client.is_connected());
        assert!(attempt.try_result().is_none());
        timeout(DEADLINE, attach_seen).await.unwrap().unwrap();
        assert!(attempt.try_result().is_none());

        let theme = Theme::load();
        let mut draft = ComposerDraft::from("local");
        draft.insert_str(" draft");
        let mut view = ViewState::new(80, 24);
        view.resize(100, 30, &theme);
        view.advance_spinner();
        assert_eq!(draft.as_str(), "local draft");
        assert_eq!((view.terminal_width, view.terminal_height), (100, 30));
        assert_eq!(view.spinner_phase, 1);
        assert!(attempt.try_result().is_none());

        release_attach.send(()).unwrap();
        timeout(DEADLINE, &mut attempt.task).await.unwrap().unwrap();
        let (mut replacement, response) = attempt.try_result().unwrap().unwrap();
        assert!(attempt.try_result().is_none());
        drop(attempt);
        assert!(replacement.is_connected());
        assert_eq!(replacement.endpoint, client.endpoint);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(response.result.as_ref().unwrap(), &mut view, &theme)
            .unwrap();
        assert_eq!(view.generation, GenerationState::Waiting);
        assert_eq!(draft.as_str(), "local draft");
        assert_eq!(
            timeout(DEADLINE, replacement.request("ping", json!({})))
                .await
                .unwrap()
                .unwrap()
                .result,
            Some(json!({"ok":true}))
        );
        replacement.disconnect();
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn dropping_pending_reconnect_aborts_task_and_closes_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (attach_seen_tx, attach_seen) = oneshot::channel();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut first = accept_async(stream).await.unwrap();
            assert_socket_closed(&mut first).await;
            let (stream, _) = listener.accept().await.unwrap();
            let mut second = accept_async(stream).await.unwrap();
            assert_eq!(receive_request(&mut second).await.method, "attach");
            attach_seen_tx.send(()).unwrap();
            assert_socket_closed(&mut second).await;
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        let mut attempt = client.begin_reconnect("session", 0);
        timeout(DEADLINE, attach_seen).await.unwrap().unwrap();
        assert!(attempt.try_result().is_none());
        let task = attempt.task.abort_handle();
        drop(attempt);
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
        assert!(task.is_finished());
        assert!(!client.is_connected());
    }

    #[tokio::test]
    async fn dropping_uncollected_reconnect_result_closes_replacement_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut first = accept_async(stream).await.unwrap();
            assert_socket_closed(&mut first).await;
            let (stream, _) = listener.accept().await.unwrap();
            let mut second = accept_async(stream).await.unwrap();
            let attach = receive_request(&mut second).await;
            assert_eq!(attach.method, "attach");
            second
                .send(Message::Text(
                    json!({"req_id":attach.req_id,"result":{"attached":true}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            assert_socket_closed(&mut second).await;
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        let mut attempt = client.begin_reconnect("session", 0);
        timeout(DEADLINE, &mut attempt.task).await.unwrap().unwrap();
        drop(attempt);
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn reconnect_channel_closure_is_reported_once() {
        let (sender, receiver) = oneshot::channel();
        let mut attempt = ReconnectAttempt {
            result: Some(receiver),
            task: tokio::spawn(async {}),
        };
        assert!(attempt.try_result().is_none());
        drop(sender);
        let error = attempt.try_result().unwrap().err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        assert!(attempt.try_result().is_none());
    }

    #[tokio::test]
    async fn unsolicited_events_survive_real_rpc_correlation_and_legacy_id_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let request = receive_request(&mut socket).await;
            assert_eq!(request.method, "attach");
            assert_eq!(request.req_id, Some(json!(1)));
            // Numeric vs string correlation remains distinct.
            for value in [
                json!({"req_id":"1","result":{"wrong":true}}),
                serde_json::to_value(WireEvent::live(
                    "session",
                    7,
                    "text",
                    json!({"text":"live"}),
                ))
                .unwrap(),
                json!({"id":1,"result":{"attached":true}}),
            ] {
                socket
                    .send(Message::Text(value.to_string().into()))
                    .await
                    .unwrap();
            }
        }));
        // This actually connects through the no-scheme endpoint path.
        let mut client = DaemonClient::connect(&address.to_string()).await.unwrap();
        let response = timeout(
            DEADLINE,
            client.request("attach", json!({"session_id":"session"})),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response.result, Some(json!({"attached":true})));
        let frames = client.poll_frames();
        assert!(matches!(&frames[0], ClientFrame::Server(frame)
            if matches!(frame.as_ref(), ServerFrame::Response { response } if response.req_id == Some(json!("1")))));
        assert!(matches!(&frames[1], ClientFrame::Server(frame)
            if matches!(frame.as_ref(), ServerFrame::Event { event } if event.payload["text"] == "live")));
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn python_attach_aliases_and_followup_error_are_correlated() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let attach = receive_request(&mut socket).await;
            assert_eq!(attach.method, "attach");
            assert_eq!(attach.params["session_id"], "session");
            assert_eq!(attach.params["session"], "session");

            let attach_result = json!({
                "attached": "session",
                "running": true,
                "model": "test-model",
                "view_only": false,
                "owner": null,
                "queue": []
            });
            socket
                .send(Message::Text(
                    json!({
                        "req_id": attach.req_id,
                        "id": attach.req_id,
                        "result": attach_result
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();

            let follow_up = receive_request(&mut socket).await;
            assert_eq!(follow_up.method, "state");
            assert_eq!(follow_up.params["reply_parts"], true);
            socket
                .send(Message::Text(
                    json!({
                        "event": "error",
                        "error": "session state is unavailable",
                        "req_id": follow_up.req_id,
                        "id": follow_up.req_id
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        let attached = timeout(
            DEADLINE,
            client.request(
                "attach",
                json!({"session_id": "session", "session": "session"}),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            attached.result,
            Some(json!({
                "attached": "session",
                "running": true,
                "model": "test-model",
                "view_only": false,
                "owner": null,
                "queue": []
            }))
        );

        let follow_up = timeout(DEADLINE, client.request("state", json!({})))
            .await
            .unwrap()
            .unwrap();
        let error = follow_up
            .error
            .expect("Python refusal must be an RPC error");
        assert_eq!(error.code, "python_daemon_error");
        assert_eq!(error.message, "session state is unavailable");
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn python_text_frame_before_attach_response_is_deferred() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let attach = receive_request(&mut socket).await;
            assert_eq!(attach.method, "attach");

            socket
                .send(Message::Text(
                    json!({
                        "event": "text",
                        "session": "session",
                        "text": "Python stream arrived first"
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
            socket
                .send(Message::Text(
                    json!({
                        "req_id": attach.req_id,
                        "id": attach.req_id,
                        "result": {"attached": "session", "running": false}
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
            // Keep the fixture open while the client inspects deferred frames.
            let _ = socket.next().await;
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        let response = timeout(
            DEADLINE,
            client.request("attach", json!({"session_id": "session"})),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            response.result,
            Some(json!({"attached": "session", "running": false}))
        );

        let frames = client.poll_frames();
        assert_eq!(frames.len(), 1);
        assert!(matches!(
            &frames[0],
            ClientFrame::Server(frame)
                if matches!(frame.as_ref(), ServerFrame::Event { event }
                    if event.event == "text"
                        && event.session_id == "session"
                        && event.payload["text"] == "Python stream arrived first")
        ));
        client.disconnect();
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn python_stream_receipts_distinguish_identical_frames_deferred_during_attach() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut source = Vec::new();
        for _ in 0..2 {
            source.push(json!({
                "event":"turn_start", "session":"session", "wire_revision":9,
                "future_start":{"preserve":true}
            }));
            for _ in 0..100 {
                source.push(json!({"event":"text", "session":"session", "text":"x"}));
            }
            source.push(json!({"event":"thinking", "session":"session", "text":"hmm"}));
            source.push(json!({"event":"turn_end", "session":"session", "status":"done"}));
        }
        source.push(json!({
            "event":"error", "session":"session", "error":"uncorrelated Python error"
        }));
        source.push(json!({
            "type":"error", "event":{
                "event":"error", "session":"session", "wire_revision":3,
                "origin_session":"origin", "handle":"handle",
                "payload":{"error":"stream failed", "future_payload":[1,2]},
                "future_envelope":{"preserve":true}
            }
        }));
        let server_source = source.clone();
        let result = json!({
            "attached":"session", "running":false,
            "replay":[{"event":"text", "session":"session", "text":"history"}]
        });
        let server_result = result.clone();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let attach = receive_request(&mut socket).await;
            assert_eq!(attach.method, "attach");
            for value in server_source {
                socket
                    .send(Message::Text(value.to_string().into()))
                    .await
                    .unwrap();
            }
            socket
                .send(Message::Text(
                    json!({"req_id":attach.req_id,"result":server_result})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            assert_socket_closed(&mut socket).await;
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        let response = timeout(
            DEADLINE,
            client.request("attach", json!({"session_id":"session"})),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response.result, Some(result));
        assert!(response.extra.is_empty());

        let frames = client.poll_frames();
        assert_eq!(frames.len(), source.len());
        let mut epoch = None;
        let mut text_count = 0;
        let mut start_receipts = Vec::new();
        for (index, (frame, value)) in frames.into_iter().zip(source).enumerate() {
            let ClientFrame::Server(frame) = frame else {
                panic!("expected a parsed server event");
            };
            let mut frame = *frame;
            let (ServerFrame::Event { event } | ServerFrame::Error { event }) = &mut frame else {
                panic!("expected a streamed event, not an RPC response");
            };
            let receipt = event.extra.remove("_kepik_client_receipt").unwrap();
            let parts = receipt.as_str().unwrap().split(':').collect::<Vec<_>>();
            assert_eq!(parts.len(), 3);
            assert_eq!(parts[0], "client-receipt");
            let receipt_epoch = parts[1].parse::<u64>().unwrap();
            assert_eq!(*epoch.get_or_insert(receipt_epoch), receipt_epoch);
            assert_eq!(parts[2].parse::<usize>().unwrap(), index + 1);
            assert!(event.server_event_id.is_none());
            assert!(event.journal_n.is_none());
            assert!(event.event_n.is_none());
            if event.event == "text" {
                text_count += 1;
            }
            if event.event == "turn_start" {
                start_receipts.push(receipt);
            }
            // Removing only the private receipt restores the complete parsed
            // source, including revisions, payload and unknown envelope fields.
            assert_eq!(frame, serde_json::from_value::<ServerFrame>(value).unwrap());
        }
        assert_eq!(text_count, 200);
        assert_eq!(start_receipts.len(), 2);
        assert_ne!(start_receipts[0], start_receipts[1]);
        client.disconnect();
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn native_stream_identity_cursor_revision_and_unknown_fields_are_unchanged() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let source = vec![
            json!({
                "event":"text", "session":"session", "event_id":"native-id",
                "wire_revision":7, "text":"id only", "future_payload":{"a":1}
            }),
            json!({
                "event":"text", "session":"session", "journal_n":0,
                "wire_revision":8, "payload":{"text":"journal cursor only"},
                "future_envelope":{"b":2}
            }),
            json!({
                "type":"error", "event":{
                    "event":"error", "session":"session", "event_n":0,
                    "wire_revision":9, "error":"live cursor only"
                }
            }),
            json!({
                "event":"turn_start", "session":"session", "server_event_id":"all",
                "journal_n":41, "event_n":42, "turn_id":"turn", "wire_revision":10,
                "origin_session":"origin", "handle":"handle",
                "payload":{"future_payload":[1,2,3]}, "future_envelope":true
            }),
        ];
        let server_source = source.clone();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let attach = receive_request(&mut socket).await;
            for value in server_source {
                for _ in 0..2 {
                    socket
                        .send(Message::Text(value.to_string().into()))
                        .await
                        .unwrap();
                }
            }
            socket
                .send(Message::Text(
                    json!({"req_id":attach.req_id,"result":{"attached":"session"}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            assert_socket_closed(&mut socket).await;
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        timeout(DEADLINE, client.request("attach", json!({})))
            .await
            .unwrap()
            .unwrap();
        let frames = client.poll_frames();
        assert_eq!(frames.len(), source.len() * 2);
        for (pair, value) in frames.as_chunks::<2>().0.iter().zip(source) {
            let expected = serde_json::from_value::<ServerFrame>(value).unwrap();
            for frame in pair {
                let ClientFrame::Server(frame) = frame else {
                    panic!("expected a native server event");
                };
                assert_eq!(frame.as_ref(), &expected);
                let (ServerFrame::Event { event } | ServerFrame::Error { event }) = frame.as_ref()
                else {
                    panic!("expected a streamed event");
                };
                assert!(!event.extra.contains_key("_kepik_client_receipt"));
            }
        }
        client.disconnect();
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn reconnect_changes_python_receipt_epoch_without_replaying_mutations() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (chat_seen_tx, chat_seen) = oneshot::channel();
        let mut server = FixtureTask(tokio::spawn(async move {
            let mut chat_seen_tx = Some(chat_seen_tx);
            for connection in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = accept_async(stream).await.unwrap();
                let attach = receive_request(&mut socket).await;
                assert_eq!(attach.method, "attach");
                if connection == 1 {
                    assert_eq!(attach.req_id, Some(json!(3)));
                    assert_eq!(attach.params["since_event_n"], 42);
                }
                socket
                    .send(Message::Text(
                        json!({"event":"text", "session":"session", "text":"x"})
                            .to_string()
                            .into(),
                    ))
                    .await
                    .unwrap();
                socket
                    .send(Message::Text(
                        json!({"req_id":attach.req_id,"result":{"attached":"session"}})
                            .to_string()
                            .into(),
                    ))
                    .await
                    .unwrap();
                let request = receive_request(&mut socket).await;
                if connection == 0 {
                    assert_eq!(request.method, "chat");
                    assert_eq!(request.req_id, Some(json!(2)));
                    assert_eq!(request.params["text"], "do not resend");
                    // Acknowledgement intentionally lost; receipt identity must
                    // not cause this mutation to be sent on the new connection.
                    chat_seen_tx.take().unwrap().send(()).unwrap();
                } else {
                    // This barrier proves attach did not replay the old chat.
                    assert_eq!(request.method, "ping");
                    assert_eq!(request.req_id, Some(json!(4)));
                    socket
                        .send(Message::Text(
                            json!({"req_id":request.req_id,"result":{"ok":true}})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                }
                assert_socket_closed(&mut socket).await;
            }
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        timeout(DEADLINE, client.request("attach", json!({})))
            .await
            .unwrap()
            .unwrap();
        let first = client.poll_events();
        assert_eq!(first.len(), 1);
        client
            .send_request("chat", json!({"text":"do not resend"}))
            .unwrap();
        timeout(DEADLINE, chat_seen).await.unwrap().unwrap();
        timeout(DEADLINE, client.reconnect_and_attach("session", 42))
            .await
            .unwrap()
            .unwrap();
        let second = client.poll_events();
        assert_eq!(second.len(), 1);
        let first_receipt = first[0].extra["_kepik_client_receipt"].as_str().unwrap();
        let second_receipt = second[0].extra["_kepik_client_receipt"].as_str().unwrap();
        let first_parts = first_receipt.split(':').collect::<Vec<_>>();
        let second_parts = second_receipt.split(':').collect::<Vec<_>>();
        assert_eq!(first_parts[0], "client-receipt");
        assert_eq!(second_parts[0], "client-receipt");
        assert_ne!(first_parts[1], second_parts[1]);
        assert_eq!(first_parts[2], "1");
        assert_eq!(second_parts[2], "1");
        assert_eq!(first[0].payload, second[0].payload);
        assert!(second[0].server_event_id.is_none());
        assert!(second[0].journal_n.is_none());
        assert!(second[0].event_n.is_none());
        timeout(DEADLINE, client.request("ping", json!({})))
            .await
            .unwrap()
            .unwrap();
        client.disconnect();
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn correlated_python_flat_error_is_returned_as_rpc_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let request = receive_request(&mut socket).await;
            socket
                .send(Message::Text(
                    json!({
                        "event": "error",
                        "error": "cannot open session: unknown id 'missing'",
                        "req_id": request.req_id,
                        "id": request.req_id,
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        let response = timeout(DEADLINE, client.request("attach", json!({})))
            .await
            .unwrap()
            .unwrap();
        assert!(!response.extra.contains_key("_kepik_client_receipt"));
        let error = response
            .error
            .expect("flat Python error must be an RPC response");
        assert_eq!(error.code, "python_daemon_error");
        assert_eq!(error.message, "cannot open session: unknown id 'missing'");
        assert!(client.poll_events().is_empty());
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn lost_chat_ack_reconnects_with_attach_only_and_restores_current_snapshot() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut first = accept_async(stream).await.unwrap();
            let chat = receive_request(&mut first).await;
            assert_eq!(chat.method, "chat");
            assert_eq!(chat.params["text"], "do not resend");
            drop(first); // Accepted bytes, no acknowledgement: delivery uncertain.

            let (stream, _) = listener.accept().await.unwrap();
            let mut second = accept_async(stream).await.unwrap();
            let attach = receive_request(&mut second).await;
            assert_eq!(attach.method, "attach");
            assert_eq!(
                attach.params,
                json!({
                    "session_id":"session",
                    "session":"session",
                    "since_event_n":2,
                    "reply_parts":true
                })
            );
            assert_ne!(attach.req_id, chat.req_id);
            second.send(Message::Text(json!({"req_id":attach.req_id,"result":{
                "replay":[],"live_tail":[],"running":true,"recovery_required":false,
                "pending_gates":[{"gate_id":"current","session_id":"session","gate_kind":"ask",
                    "description":"choose","options":["one"],"multiple":false}],
                "queue":[{"qid":"q-current"}]
            }}).to_string().into())).await.unwrap();
            // A barrier RPC proves no chat/decision was silently replayed
            // before or after attach, without an absence-by-sleep assertion.
            let ping = receive_request(&mut second).await;
            assert_eq!(ping.method, "ping");
            second
                .send(Message::Text(
                    json!({"req_id":ping.req_id,"result":{"ok":true}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        let error = timeout(
            DEADLINE,
            client.request("chat", json!({"text":"do not resend"})),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(!client.is_connected());

        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(
                &json!({"pending_gates":[{
            "gate_id":"stale","session_id":"session","gate_kind":"approval","description":"old"
        }],"queue":[{"qid":"q-stale"}]}),
                &mut view,
                &theme,
            )
            .unwrap();
        let response = timeout(DEADLINE, client.reconnect_and_attach("session", 2))
            .await
            .unwrap()
            .unwrap();
        reducer
            .apply_attach_result(response.result.as_ref().unwrap(), &mut view, &theme)
            .unwrap();
        assert_eq!(reducer.pending_gate.as_ref().unwrap().gate_id, "current");
        assert_eq!(reducer.queue, vec![json!({"qid":"q-current"})]);
        assert_eq!(view.generation, GenerationState::Waiting);
        assert_eq!(
            timeout(DEADLINE, client.request("ping", json!({})))
                .await
                .unwrap()
                .unwrap()
                .result,
            Some(json!({"ok":true}))
        );
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }

    fn buffered_event(index: u64) -> ClientFrame {
        ClientFrame::Server(Box::new(ServerFrame::Event {
            event: WireEvent::live("session", index, "text", json!({"index": index})),
        }))
    }

    fn buffered_event_index(frame: &ClientFrame) -> u64 {
        let ClientFrame::Server(frame) = frame else {
            panic!("expected a server event");
        };
        let ServerFrame::Event { event } = frame.as_ref() else {
            panic!("expected a server event");
        };
        event.payload["index"].as_u64().unwrap()
    }

    #[test]
    fn visible_reasoning_shares_a_paint_like_answer_text_and_hidden_reasoning_does_not() {
        let frame = |kind: &str, payload| {
            let event = WireEvent::live("session", 1, kind, payload);
            ClientFrame::Server(Box::new(ServerFrame::Event { event }))
        };
        for payload in [
            json!({"text":"a","response_id":"r","summary":true}),
            json!({"text":"a","response_id":"r","summary":false,"reasoning":"raw"}),
        ] {
            let delta = frame("thinking", payload);
            assert!(delta.is_text_delta("session"));
            assert!(!delta.is_text_delta("other"));
        }
        for payload in [
            json!({"text":"a","response_id":"r"}),
            json!({"text":"a","response_id":"r","summary":false}),
            json!({"text":"a","response_id":"r","reasoning":"raw"}),
        ] {
            assert!(!frame("thinking", payload).is_text_delta("session"));
        }
    }

    #[tokio::test]
    async fn text_batches_keep_input_cancellation_lossless_and_release_on_non_text() {
        use futures_util::FutureExt;
        let (incoming, incoming_rx) = mpsc::channel(INBOX_CAPACITY);
        let (outgoing, _outgoing_rx) = mpsc::channel(OUTBOX_CAPACITY);
        let mut client = DaemonClient {
            endpoint: DEFAULT_DAEMON_ENDPOINT.to_owned(),
            outgoing,
            incoming: incoming_rx,
            inbox_notify: Arc::new(Notify::new()),
            reply_progress: Arc::default(),
            deferred: VecDeque::new(),
            next_id: 1,
            connected: true,
            transport: tokio::spawn(std::future::pending::<()>()),
        };
        let later = Some(std::time::Instant::now() + Duration::from_secs(30));
        incoming.try_send(buffered_event(1)).unwrap();
        assert!(client
            .wait_for_batch("session", None)
            .now_or_never()
            .is_some());
        assert_eq!(buffered_event_index(&client.poll_frames()[0]), 1);

        // A terminal key or resize cancels the future in select!.
        incoming.try_send(buffered_event(2)).unwrap();
        incoming.try_send(buffered_event(3)).unwrap();
        assert!(client
            .wait_for_batch("session", later)
            .now_or_never()
            .is_none());
        assert_eq!(client.deferred.len(), 2);
        incoming.try_send(buffered_event(4)).unwrap();
        let indices =
            |frames: Vec<ClientFrame>| frames.iter().map(buffered_event_index).collect::<Vec<_>>();
        assert_eq!(indices(client.poll_frames()), [2, 3, 4]);

        for (session, kind) in [
            ("session", "approve_request"),
            ("session", "turn_end"),
            ("other", "text"),
        ] {
            incoming.try_send(buffered_event(5)).unwrap();
            let event = WireEvent::live(session, 6, kind, json!({"index":6}));
            incoming
                .try_send(ClientFrame::Server(Box::new(ServerFrame::Event { event })))
                .unwrap();
            assert!(client
                .wait_for_batch("session", later)
                .now_or_never()
                .is_some());
            assert_eq!(indices(client.poll_frames()), [5, 6]);
        }
        incoming.try_send(buffered_event(7)).unwrap();
        let expired = Some(std::time::Instant::now() - Duration::from_secs(1));
        assert!(client
            .wait_for_batch("session", expired)
            .now_or_never()
            .is_some());
        assert_eq!(indices(client.poll_frames()), [7]);
        for i in 0..POLL_FRAME_BUDGET {
            incoming.try_send(buffered_event(i as u64)).unwrap();
        }
        timeout(
            Duration::from_secs(2),
            client.wait_for_batch("session", later),
        )
        .await
        .unwrap();
        assert_eq!(client.deferred.len(), POLL_FRAME_BUDGET);
        assert_eq!(
            indices(client.poll_frames()),
            (0..POLL_FRAME_BUDGET as u64).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn matched_replies_move_history_and_keep_unrelated_frames_in_order() {
        for deferred in [false, true] {
            let (incoming, incoming_rx) = mpsc::channel(INBOX_CAPACITY);
            let (outgoing, _outgoing_rx) = mpsc::channel(OUTBOX_CAPACITY);
            let mut client = DaemonClient {
                endpoint: DEFAULT_DAEMON_ENDPOINT.to_owned(),
                outgoing,
                incoming: incoming_rx,
                inbox_notify: Arc::new(Notify::new()),
                reply_progress: Arc::default(),
                deferred: VecDeque::new(),
                next_id: 1,
                connected: true,
                transport: tokio::spawn(std::future::pending::<()>()),
            };
            let mut reply = RpcResponse::ok(
                &RpcRequest::new(1, "attach", Value::Null),
                json!({"replay":[{"text":"x".repeat(8192)}]}),
            );
            if deferred {
                reply.req_id = None;
            }
            let data = reply.result.as_ref().unwrap()["replay"][0]["text"]
                .as_str()
                .unwrap()
                .as_ptr();
            let frame = ClientFrame::Server(Box::new(ServerFrame::Response { response: reply }));
            for item in [buffered_event(1), frame, buffered_event(2)] {
                if deferred {
                    client.deferred.push_back(item)
                } else {
                    incoming.try_send(item).unwrap()
                }
            }
            let received = client.request_inner("attach", Value::Null).await.unwrap();
            assert_eq!(
                received.result.unwrap()["replay"][0]["text"]
                    .as_str()
                    .unwrap()
                    .as_ptr(),
                data
            );
            assert_eq!(
                client
                    .poll_frames()
                    .iter()
                    .map(buffered_event_index)
                    .collect::<Vec<_>>(),
                [1, 2]
            );
        }
    }

    #[tokio::test]
    async fn poll_frames_empty_poll_does_not_allocate() {
        let mut client = DaemonClient::disconnected_with_buffered(Vec::new(), Vec::new()).await;
        assert!(!client.has_pending_frames());
        let frames = client.poll_frames();
        assert!(frames.is_empty());
        assert_eq!(frames.capacity(), 0);
        assert!(!client.is_connected());
    }

    #[tokio::test]
    async fn poll_frames_bounds_each_batch_and_carries_remaining_frames() {
        let (incoming, incoming_rx) = mpsc::channel(INBOX_CAPACITY);
        drop(incoming);
        let (outgoing, outgoing_rx) = mpsc::channel(OUTBOX_CAPACITY);
        let deferred = (0..(POLL_FRAME_BUDGET as u64 * 2 + 1))
            .map(buffered_event)
            .collect();
        let mut client = DaemonClient {
            endpoint: DEFAULT_DAEMON_ENDPOINT.to_owned(),
            outgoing,
            incoming: incoming_rx,
            inbox_notify: Arc::new(Notify::new()),
            reply_progress: Arc::default(),
            deferred,
            next_id: 1,
            connected: true,
            transport: tokio::spawn(std::future::pending::<()>()),
        };

        assert!(client.has_pending_frames());
        let first = client.poll_frames();
        assert_eq!(first.len(), POLL_FRAME_BUDGET);
        assert!(
            client.has_pending_frames(),
            "reconnect could start before the second batch"
        );
        assert_eq!(buffered_event_index(&first[0]), 0);
        assert_eq!(
            buffered_event_index(&first[POLL_FRAME_BUDGET - 1]),
            POLL_FRAME_BUDGET as u64 - 1
        );
        assert!(client.is_connected());

        let second = client.poll_frames();
        assert_eq!(second.len(), POLL_FRAME_BUDGET);
        assert_eq!(buffered_event_index(&second[0]), POLL_FRAME_BUDGET as u64);
        assert_eq!(
            buffered_event_index(&second[POLL_FRAME_BUDGET - 1]),
            POLL_FRAME_BUDGET as u64 * 2 - 1
        );
        assert!(client.is_connected());

        let third = client.poll_frames();
        assert_eq!(third.len(), 1);
        assert_eq!(
            buffered_event_index(&third[0]),
            POLL_FRAME_BUDGET as u64 * 2
        );
        // The closed inbox is observed after the final deferred frame is
        // returned, while the bounded batch remains lossless.
        assert!(!client.is_connected());
        assert!(client.poll_frames().is_empty());
        drop(outgoing_rx);
    }

    #[tokio::test]
    async fn poll_frames_keeps_deferred_frames_before_incoming_frames() {
        let (incoming, incoming_rx) = mpsc::channel(INBOX_CAPACITY);
        incoming.try_send(buffered_event(2)).unwrap();
        drop(incoming);
        let (outgoing, _outgoing_rx) = mpsc::channel(OUTBOX_CAPACITY);
        let mut client = DaemonClient {
            endpoint: DEFAULT_DAEMON_ENDPOINT.to_owned(),
            outgoing,
            incoming: incoming_rx,
            inbox_notify: Arc::new(Notify::new()),
            reply_progress: Arc::default(),
            deferred: VecDeque::from([buffered_event(0), buffered_event(1)]),
            next_id: 1,
            connected: true,
            transport: tokio::spawn(async {}),
        };

        let frames = client.poll_frames();
        assert_eq!(frames.len(), 3);
        assert_eq!(
            frames.iter().map(buffered_event_index).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert!(!client.is_connected());
    }

    #[tokio::test]
    async fn poll_frames_preserves_transport_notice_before_following_event() {
        let (incoming, incoming_rx) = mpsc::channel(INBOX_CAPACITY);
        incoming
            .try_send(ClientFrame::TransportNotice("daemon read error".into()))
            .unwrap();
        incoming.try_send(buffered_event(7)).unwrap();
        drop(incoming);
        let (outgoing, _outgoing_rx) = mpsc::channel(OUTBOX_CAPACITY);
        let mut client = DaemonClient {
            endpoint: DEFAULT_DAEMON_ENDPOINT.to_owned(),
            outgoing,
            incoming: incoming_rx,
            inbox_notify: Arc::new(Notify::new()),
            reply_progress: Arc::default(),
            deferred: VecDeque::new(),
            next_id: 1,
            connected: true,
            transport: tokio::spawn(async {}),
        };

        let frames = client.poll_frames();
        assert!(matches!(&frames[0], ClientFrame::TransportNotice(notice)
            if notice == "daemon read error"));
        assert_eq!(buffered_event_index(&frames[1]), 7);
        assert!(!client.is_connected());
    }

    #[tokio::test]
    async fn silent_daemon_rpc_times_out_and_disconnects_without_retry() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut server = FixtureTask(tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let request = receive_request(&mut socket).await;
            assert_eq!(request.method, "chat");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }));
        let mut client = DaemonClient::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        let error = client
            .request_with_timeout(
                "chat",
                json!({"text":"uncertain"}),
                Duration::from_millis(10),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(!client.is_connected());
        timeout(DEADLINE, &mut server.0).await.unwrap().unwrap();
    }
}
