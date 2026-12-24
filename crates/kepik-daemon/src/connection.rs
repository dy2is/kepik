//! Connection membership, bounded outboxes, and orphan-gate policy for
//! attached daemon clients.

use std::collections::{btree_map::Entry, BTreeMap};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

pub(crate) const CONNECTION_OUTBOX_CAPACITY: usize = 64;
pub(crate) const CONNECTION_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) async fn enqueue_socket_message(
    outgoing: &mpsc::Sender<Message>,
    message: Message,
) -> io::Result<()> {
    enqueue_socket_message_with_timeout(outgoing, message, CONNECTION_WRITE_TIMEOUT).await
}

/// Enqueue one frame on a connection's bounded outbox.
///
/// The uncontended path never awaits and never arms a timer: a queue with spare
/// capacity takes the frame immediately, so one connection's backlog can never
/// delay an unrelated connection's socket loop. When the outbox is full the
/// producer waits up to `timeout` for the writer to drain — that wait is what
/// lets a legitimate burst (an `attach` replay, a queue snapshot) survive a
/// healthy but momentarily slower socket — and then fails with `TimedOut`,
/// which the socket loop treats as "evict this client". A dropped writer fails
/// immediately with `BrokenPipe`.
pub(crate) async fn enqueue_socket_message_with_timeout(
    outgoing: &mpsc::Sender<Message>,
    message: Message,
    timeout: Duration,
) -> io::Result<()> {
    match outgoing.try_send(message) {
        Ok(()) => Ok(()),
        Err(mpsc::error::TrySendError::Closed(_)) => Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "client disconnected",
        )),
        Err(mpsc::error::TrySendError::Full(message)) => {
            tokio::time::timeout(timeout, outgoing.send(message))
                .await
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "client outbound queue is full and did not drain before the deadline",
                    )
                })?
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "client disconnected"))
        }
    }
}
#[derive(Default)]
pub(crate) struct ConnectionMembership {
    next_id: AtomicU64,
    sessions: Mutex<BTreeMap<u64, Option<String>>>,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OrphanGateStatus {
    pub(crate) attached_clients: usize,
    pub(crate) orphaned_for: Duration,
    pub(crate) should_resolve: bool,
}

pub(crate) struct ConnectionRegistration {
    pub(crate) membership: Arc<ConnectionMembership>,
    pub(crate) id: u64,
}

impl ConnectionMembership {
    pub(crate) fn register(self: &Arc<Self>) -> ConnectionRegistration {
        let mut sessions = self
            .sessions
            .lock()
            .expect("connection membership lock poisoned");
        // On wrap, a still-live registration must keep its identity until
        // its own guard removes it. Never replace an occupied slot.
        let id = loop {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            if id == 0 {
                continue;
            }
            if let Entry::Vacant(slot) = sessions.entry(id) {
                slot.insert(None);
                break id;
            }
        };
        ConnectionRegistration {
            membership: self.clone(),
            id,
        }
    }

    pub(crate) fn count(&self, session_id: &str) -> usize {
        self.sessions
            .lock()
            .expect("connection membership lock poisoned")
            .values()
            .filter(|attached| attached.as_deref() == Some(session_id))
            .count()
    }

    #[cfg(test)]
    pub(crate) fn total(&self) -> usize {
        self.total_registered()
    }

    pub(crate) fn total_registered(&self) -> usize {
        self.sessions
            .lock()
            .expect("connection membership lock poisoned")
            .len()
    }

    #[cfg(test)]
    pub(crate) fn has_any_for(&self, session_id: &str) -> bool {
        self.count(session_id) != 0
    }

    pub(crate) fn attached_session(&self, connection_id: u64) -> Option<String> {
        self.sessions
            .lock()
            .expect("connection membership lock poisoned")
            .get(&connection_id)
            .cloned()
            .flatten()
    }

    pub(crate) fn attached_to(&self, connection_id: u64, session_id: &str) -> bool {
        self.attached_session(connection_id).as_deref() == Some(session_id)
    }
}

#[cfg(test)]
pub(crate) fn orphan_gate_should_resolve(
    orphaned_for: Duration,
    timeout: Duration,
    attached: bool,
) -> bool {
    !attached && orphaned_for >= timeout
}

#[cfg(test)]
pub(crate) fn orphan_gate_status(
    membership: &ConnectionMembership,
    session_id: &str,
    no_client_since: Option<u64>,
    now: u64,
    timeout: Duration,
) -> OrphanGateStatus {
    let attached_clients = membership.count(session_id);
    let orphaned_for = if attached_clients == 0 {
        no_client_since
            .map(|since| Duration::from_secs(now.saturating_sub(since)))
            .unwrap_or_default()
    } else {
        Duration::ZERO
    };
    OrphanGateStatus {
        attached_clients,
        orphaned_for,
        should_resolve: orphan_gate_should_resolve(orphaned_for, timeout, attached_clients != 0),
    }
}

impl ConnectionRegistration {
    pub(crate) fn attach(&self, session_id: Option<String>) {
        if let Some(attached) = self
            .membership
            .sessions
            .lock()
            .expect("connection membership lock poisoned")
            .get_mut(&self.id)
        {
            *attached = session_id;
        }
    }

    pub(crate) fn detach(&self) {
        self.attach(None);
    }
}

impl Drop for ConnectionRegistration {
    fn drop(&mut self) {
        self.membership
            .sessions
            .lock()
            .expect("connection membership lock poisoned")
            .remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_ids_remain_distinct_when_the_counter_wraps() {
        let membership = Arc::new(ConnectionMembership::default());
        let first = membership.register();
        first.attach(Some("first".into()));
        first.attach(Some("first".into()));
        assert_eq!(membership.count("first"), 1);

        membership.next_id.store(u64::MAX - 1, Ordering::Relaxed);
        let last = membership.register();
        last.attach(Some("last".into()));
        let wrapped = membership.register();
        wrapped.attach(Some("wrapped".into()));
        let next = membership.register();
        next.attach(Some("next".into()));

        assert_eq!(membership.total_registered(), 4);
        assert!(membership.attached_to(first.id, "first"));
        assert!(membership.attached_to(last.id, "last"));
        drop(wrapped);
        drop(next);
        assert_eq!(membership.total_registered(), 2);
        assert_eq!(membership.count("first"), 1);
        assert_eq!(membership.count("last"), 1);
    }

    #[tokio::test]
    async fn uncontended_enqueue_takes_the_frame_without_waiting() {
        // A spare outbox slot must accept the frame even under a zero deadline:
        // the fast path never arms a timer, so a quiet connection adds no
        // scheduling latency to the socket loop.
        let (tx, mut rx) = mpsc::channel(CONNECTION_OUTBOX_CAPACITY);
        enqueue_socket_message_with_timeout(&tx, Message::Text("fast".into()), Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(rx.try_recv().unwrap(), Message::Text("fast".into()));
    }

    #[tokio::test]
    async fn full_outbox_bounds_the_wait_then_reports_a_disconnected_receiver() {
        let (tx, mut rx) = mpsc::channel(CONNECTION_OUTBOX_CAPACITY);
        for index in 0..CONNECTION_OUTBOX_CAPACITY {
            tx.try_send(Message::Text(index.to_string().into()))
                .unwrap();
        }
        let started = tokio::time::Instant::now();
        let error = enqueue_socket_message_with_timeout(
            &tx,
            Message::Text("not queued".into()),
            Duration::from_millis(200),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the overflow wait must respect the deadline instead of blocking"
        );
        // The rejected frame was never delivered, and the freed slot is
        // immediately usable by the next producer.
        assert_eq!(rx.len(), CONNECTION_OUTBOX_CAPACITY);
        assert_eq!(rx.try_recv().unwrap(), Message::Text("0".into()));
        enqueue_socket_message(&tx, Message::Text("last accepted frame".into()))
            .await
            .unwrap();
        drop(rx);
        assert_eq!(
            enqueue_socket_message(&tx, Message::Text("closed".into()))
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[tokio::test]
    async fn a_full_outbox_on_one_connection_does_not_delay_another() {
        // Slow-consumer isolation at the primitive level: filling one bounded
        // channel can never make a second, independent channel reject a frame.
        let (slow_tx, _slow_rx) = mpsc::channel::<Message>(CONNECTION_OUTBOX_CAPACITY);
        for index in 0..CONNECTION_OUTBOX_CAPACITY {
            slow_tx
                .try_send(Message::Text(index.to_string().into()))
                .unwrap();
        }
        let (healthy_tx, mut healthy_rx) = mpsc::channel::<Message>(CONNECTION_OUTBOX_CAPACITY);
        enqueue_socket_message_with_timeout(
            &healthy_tx,
            Message::Text("other".into()),
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert_eq!(
            healthy_rx.try_recv().unwrap(),
            Message::Text("other".into())
        );
    }

    #[tokio::test]
    async fn stalled_writer_cannot_extend_the_socket_write_deadline() {
        let (tx, rx) = mpsc::channel(CONNECTION_OUTBOX_CAPACITY);
        for index in 0..CONNECTION_OUTBOX_CAPACITY {
            tx.try_send(Message::Text(index.to_string().into()))
                .unwrap();
        }
        let started = tokio::time::Instant::now();
        let error = enqueue_socket_message_with_timeout(
            &tx,
            Message::Text("deadline".into()),
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(rx.len(), CONNECTION_OUTBOX_CAPACITY);
    }

    #[tokio::test]
    async fn a_dropped_writer_detaches_the_registration() {
        let membership = Arc::new(ConnectionMembership::default());
        let registration = membership.register();
        registration.attach(Some("session-a".into()));
        let (tx, rx) = mpsc::channel(CONNECTION_OUTBOX_CAPACITY);
        drop(rx);
        let error = enqueue_socket_message(&tx, Message::Text("closed".into()))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        drop(registration);
        assert_eq!(membership.total_registered(), 0);
        assert_eq!(membership.count("session-a"), 0);
    }
}
