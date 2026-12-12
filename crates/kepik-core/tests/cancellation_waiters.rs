use kepik_core::cancellation::TurnCancellation;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Default)]
struct WakeCount(AtomicUsize);

impl Wake for WakeCount {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

fn poll_once(future: Pin<&mut impl Future<Output = ()>>, waker: &Waker) -> Poll<()> {
    future.poll(&mut Context::from_waker(waker))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_waiters_all_observe_now_cancellation() {
    const WAITERS: usize = 64;
    let cancellation = TurnCancellation::default();
    let mut tasks = Vec::with_capacity(WAITERS);
    let (registered_tx, mut registered_rx) = tokio::sync::mpsc::channel(WAITERS);

    for index in 0..WAITERS {
        let waiter = cancellation.clone();
        let registered_tx = registered_tx.clone();
        tasks.push(tokio::spawn(async move {
            let waiting = async {
                if index % 2 == 0 {
                    waiter.now_cancelled().await;
                } else {
                    waiter.cancelled().await;
                }
            };
            tokio::pin!(waiting);
            std::future::poll_fn(|cx| {
                assert!(waiting.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            registered_tx.send(()).await.unwrap();
            waiting.await;
        }));
    }
    drop(registered_tx);

    tokio::time::timeout(DEADLINE, async {
        for _ in 0..WAITERS {
            registered_rx.recv().await.expect("waiter did not register");
        }
        assert!(cancellation.request_now());
        for task in tasks {
            task.await.expect("waiter task panicked");
        }
    })
    .await
    .expect("all registered waiters should wake");
}

#[test]
fn cancellation_before_waiter_is_first_polled_is_sticky() {
    let cancellation = TurnCancellation::default();
    let mut waiting = Box::pin(cancellation.now_cancelled());
    let mut legacy_waiting = Box::pin(cancellation.cancelled());
    assert!(cancellation.cancel());
    let waker = Waker::from(Arc::new(WakeCount::default()));
    assert!(poll_once(waiting.as_mut(), &waker).is_ready());
    assert!(poll_once(legacy_waiting.as_mut(), &waker).is_ready());
    let mut late_waiting = Box::pin(cancellation.now_cancelled());
    assert!(poll_once(late_waiting.as_mut(), &waker).is_ready());
}

#[test]
fn dropping_a_waiter_does_not_consume_cancellation_for_other_waiters() {
    let cancellation = TurnCancellation::default();
    let wakes = Arc::new(WakeCount::default());
    let waker = Waker::from(wakes.clone());
    let mut dropped_waiter = Box::pin(cancellation.now_cancelled());
    let mut surviving_waiter = Box::pin(cancellation.cancelled());
    assert!(poll_once(dropped_waiter.as_mut(), &waker).is_pending());
    assert!(poll_once(surviving_waiter.as_mut(), &waker).is_pending());
    drop(dropped_waiter);

    assert!(cancellation.request_now());
    assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
    assert!(poll_once(surviving_waiter.as_mut(), &waker).is_ready());
    let mut later_waiter = Box::pin(cancellation.now_cancelled());
    assert!(poll_once(later_waiter.as_mut(), &waker).is_ready());
}

#[test]
fn message_stop_leaves_cancellation_waiters_parked() {
    let cancellation = TurnCancellation::default();
    let waker = Waker::from(Arc::new(WakeCount::default()));
    let mut hard_waiting = Box::pin(cancellation.now_cancelled());
    let mut legacy_waiting = Box::pin(cancellation.cancelled());
    assert!(poll_once(hard_waiting.as_mut(), &waker).is_pending());
    assert!(poll_once(legacy_waiting.as_mut(), &waker).is_pending());

    assert!(cancellation.request_message());
    assert!(!cancellation.is_cancelled());
    assert!(poll_once(hard_waiting.as_mut(), &waker).is_pending());
    assert!(poll_once(legacy_waiting.as_mut(), &waker).is_pending());
    let mut late_waiter = Box::pin(cancellation.cancelled());
    assert!(poll_once(late_waiter.as_mut(), &waker).is_pending());

    assert!(cancellation.request_now());
    assert!(poll_once(hard_waiting.as_mut(), &waker).is_ready());
    assert!(poll_once(legacy_waiting.as_mut(), &waker).is_ready());
    assert!(poll_once(late_waiter.as_mut(), &waker).is_ready());
}

#[test]
fn repeated_message_stop_does_not_notify_waiters() {
    let cancellation = TurnCancellation::default();
    let wakes = Arc::new(WakeCount::default());
    let waker = Waker::from(wakes.clone());
    let mut waiting = Box::pin(cancellation.cancelled());
    assert!(poll_once(waiting.as_mut(), &waker).is_pending());
    assert!(cancellation.request_message());
    assert_eq!(wakes.0.load(Ordering::Relaxed), 0);
    assert!(poll_once(waiting.as_mut(), &waker).is_pending());
    assert!(!cancellation.request_message());
    assert_eq!(wakes.0.load(Ordering::Relaxed), 0);
    assert!(cancellation.request_now());
    assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
    assert!(poll_once(waiting.as_mut(), &waker).is_ready());
}

#[test]
fn concurrent_now_requests_are_idempotent_and_sticky() {
    const REQUESTERS: usize = 16;
    let cancellation = TurnCancellation::default();
    let barrier = Arc::new(Barrier::new(REQUESTERS));
    let newly_cancelled = std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..REQUESTERS)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    cancellation.request_now()
                })
            })
            .collect();
        tasks
            .into_iter()
            .map(|task| usize::from(task.join().expect("request task panicked")))
            .sum::<usize>()
    });
    assert_eq!(newly_cancelled, 1);
    assert!(cancellation.is_now());
    assert!(cancellation.message_stop_requested());
    assert!(!cancellation.request_now());
    assert!(!cancellation.cancel());
    assert!(!cancellation.request_message());
}

#[test]
fn message_and_now_requests_race_without_downgrading_stop_mode() {
    for _ in 0..128 {
        let cancellation = TurnCancellation::default();
        let barrier = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                cancellation.request_message();
            });
            barrier.wait();
            assert!(cancellation.request_now());
        });
        assert!(cancellation.is_now());
        assert!(cancellation.message_stop_requested());
        assert!(!cancellation.request_message());
    }
}

#[test]
fn registration_racing_cancellation_does_not_lose_wake() {
    for _ in 0..128 {
        let cancellation = TurnCancellation::default();
        let wakes = Arc::new(WakeCount::default());
        let waker = Waker::from(wakes.clone());
        let barrier = Barrier::new(2);
        let mut waiting = Box::pin(cancellation.now_cancelled());
        let first_poll = std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                cancellation.cancel();
            });
            barrier.wait();
            poll_once(waiting.as_mut(), &waker)
        });
        if first_poll.is_pending() {
            assert!(wakes.0.load(Ordering::Relaxed) > 0);
            assert!(poll_once(waiting.as_mut(), &waker).is_ready());
        }
    }
}

struct ReentrantWake {
    cancellation: TurnCancellation,
    wakes: AtomicUsize,
}

impl Wake for ReentrantWake {
    fn wake(self: Arc<Self>) {
        if self.wakes.fetch_add(1, Ordering::Relaxed) == 0 {
            assert!(self.cancellation.is_now());
            assert!(!self.cancellation.request_now());
            assert!(!self.cancellation.request_message());
        }
    }
}

#[test]
fn notification_can_reenter_and_observe_cancellation() {
    let cancellation = TurnCancellation::default();
    let wakes = Arc::new(ReentrantWake {
        cancellation: cancellation.clone(),
        wakes: AtomicUsize::new(0),
    });
    let waker = Waker::from(wakes.clone());
    let mut waiting = Box::pin(cancellation.cancelled());
    assert!(poll_once(waiting.as_mut(), &waker).is_pending());
    assert!(cancellation.cancel());
    assert_eq!(wakes.wakes.load(Ordering::Relaxed), 1);
    assert!(poll_once(waiting.as_mut(), &waker).is_ready());
}
