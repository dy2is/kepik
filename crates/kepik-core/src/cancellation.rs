//! Sticky, per-turn cooperative cancellation shared by providers and tools.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use tokio::sync::Notify;

const RUNNING: u8 = 0;
const STOP_MESSAGE: u8 = 1;
const STOP_NOW: u8 = 2;

#[derive(Clone, Debug, Default)]
pub struct TurnCancellation {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    stop_mode: AtomicU8,
    now: Notify,
    message: Notify,
}

impl TurnCancellation {
    pub fn cancel(&self) -> bool {
        self.request_now()
    }

    pub fn request_now(&self) -> bool {
        if self.inner.stop_mode.swap(STOP_NOW, Ordering::AcqRel) == STOP_NOW {
            return false;
        }
        self.inner.now.notify_waiters();
        self.inner.message.notify_waiters();
        true
    }

    pub fn request_message(&self) -> bool {
        // A message stop is observed at a message boundary, not by now waiters.
        let changed = self
            .inner
            .stop_mode
            .compare_exchange(RUNNING, STOP_MESSAGE, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        if changed {
            self.inner.message.notify_waiters();
        }
        changed
    }

    pub fn is_cancelled(&self) -> bool {
        self.is_now()
    }

    pub fn is_now(&self) -> bool {
        self.inner.stop_mode.load(Ordering::Acquire) == STOP_NOW
    }

    pub fn message_stop_requested(&self) -> bool {
        self.inner.stop_mode.load(Ordering::Acquire) >= STOP_MESSAGE
    }

    /// Resolves only on an immediate stop, just like [`Self::now_cancelled`].
    pub async fn cancelled(&self) {
        self.now_cancelled().await;
    }

    /// Resolves only on an immediate stop, including one requested before polling.
    pub async fn now_cancelled(&self) {
        // Subscribe before checking sticky state to avoid missing a stop.
        let notified = self.inner.now.notified();
        if !self.is_now() {
            notified.await;
        }
    }

    /// An indefinite setup retry has no message in flight to finish.
    pub(crate) async fn message_cancelled(&self) {
        let notified = self.inner.message.notified();
        if !self.message_stop_requested() {
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn cancellation_is_sticky_idempotent_and_wakes_all_waiters() {
        let cancellation = TurnCancellation::default();
        let a = cancellation.clone();
        let b = cancellation.clone();
        let first = tokio::spawn(async move { a.cancelled().await });
        let second = tokio::spawn(async move { b.cancelled().await });
        assert!(cancellation.cancel());
        assert!(!cancellation.cancel());
        tokio::time::timeout(Duration::from_secs(1), async {
            first.await.unwrap();
            second.await.unwrap();
            cancellation.cancelled().await;
        })
        .await
        .unwrap();
        assert!(!TurnCancellation::default().is_cancelled());
    }

    #[test]
    fn stop_modes_are_monotonic() {
        let cancellation = TurnCancellation::default();
        assert!(cancellation.request_message());
        assert!(cancellation.message_stop_requested());
        assert!(!cancellation.is_now());
        assert!(!cancellation.request_message());
        assert!(cancellation.request_now());
        assert!(cancellation.is_now());
        assert!(!cancellation.request_message());
    }

    #[tokio::test]
    async fn message_stop_does_not_complete_now_waiter() {
        let cancellation = TurnCancellation::default();
        let waiting = cancellation.clone();
        let task = tokio::spawn(async move { waiting.now_cancelled().await });
        tokio::task::yield_now().await;
        assert!(cancellation.request_message());
        let mut task = Box::pin(task);
        assert!(tokio::time::timeout(Duration::from_millis(10), &mut task)
            .await
            .is_err());
        assert!(cancellation.request_now());
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn message_stop_does_not_complete_cancellation_waiters() {
        let cancellation = TurnCancellation::default();
        let waiting = cancellation.clone();
        let task = tokio::spawn(async move { waiting.cancelled().await });
        tokio::task::yield_now().await;
        assert!(cancellation.request_message());
        let mut task = Box::pin(task);
        assert!(tokio::time::timeout(Duration::from_millis(10), &mut task)
            .await
            .is_err());
        assert!(cancellation.request_now());
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }
}
