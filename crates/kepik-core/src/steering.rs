//! Steering claim port and the local (non-durable) steering queue.
//!
//! The engine decides *when* a safe seam exists; it never owns queue truth.
//! At a seam it asks a [`SteeringClaimPort`] for one [`ClaimGrant`] at a
//! time, journals the model-visible steering `user` row carrying the grant's
//! `claim_id`/`revision`, then acknowledges delivery. In the daemon the port
//! is the SessionActor, which journals `queue_claimed` (a CAS from
//! `Pending@revision`) *before* returning the grant, so an edit or cancel
//! either wins before the claim or is refused as `too_late` after it.
//!
//! [`SteeringQueue`] is the in-process port used by isolated engine callers
//! and tests. It has no durable claim row: a failed `user` append returns
//! the item to the front of the queue because nothing durable proves it was
//! claimed.

use crate::steering_validation::validate_text;
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

pub const MAX_STEERING_ITEMS: usize = 8;

/// Boxed `Send` future returned by [`SteeringClaimPort`] methods.
pub type PortFuture<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;

/// Shared claim port handle held by the engine.
pub type SharedSteeringPort = Arc<dyn SteeringClaimPort>;

/// One engine seam asking for the next steering item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeamClaimRequest {
    pub turn_id: String,
    /// `"A"` (before a provider request) or `"C"` (after a complete message).
    pub seam: String,
}

/// A claimed steering item the engine may now make model-visible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimGrant {
    pub qid: String,
    pub cqid: String,
    pub text: String,
    pub has_media: bool,
    pub queued_by: String,
    pub origin_client: Option<String>,
    pub origin_session: Option<String>,
    /// The item revision that was claimed (1 + accepted edits).
    pub revision: u64,
    /// Claim identity; repeated in the `user`, `steer` and `queue_injected`
    /// rows so replay can match delivery to exactly one claim.
    pub claim_id: String,
}

/// Engine acknowledgement that a grant's steering `user` row is durable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteeringDelivery {
    pub qid: String,
    pub claim_id: String,
    pub revision: u64,
    pub turn_id: String,
    pub seam: String,
    /// Journal `n` of the model-visible steering `user` row.
    pub user_n: Option<u64>,
}

/// Claim authority consumed by the engine at its steering seams.
///
/// Implementations must linearize `claim_next` with queue edits and
/// cancellations: a grant always carries the latest accepted text, and an
/// item that was granted can no longer be edited or cancelled.
pub trait SteeringClaimPort: Send + Sync {
    /// Whether an item is currently claimable. A hint only: a later
    /// `claim_next` may still return `None` (for example after a cancel).
    fn has_pending(&self) -> PortFuture<'_, bool>;

    /// Claim the next item in FIFO order, or `None` when nothing is
    /// claimable. A durable port commits the claim before returning it.
    fn claim_next(&self, request: SeamClaimRequest) -> PortFuture<'_, Option<ClaimGrant>>;

    /// The steering `user` row for `grant` could not be appended. A durable
    /// port keeps its claim recorded (explicit recoverable uncertainty); a
    /// non-durable port may return the item to the queue.
    fn claim_failed(&self, grant: ClaimGrant) -> PortFuture<'_, ()>;

    /// The steering `user` row and its audit row are durable.
    fn delivered(&self, delivery: SteeringDelivery) -> PortFuture<'_, ()>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteeringItem {
    pub qid: String,
    pub cqid: String,
    pub text: String,
    pub has_media: bool,
    pub queued_ts: u64,
    pub queued_by: String,
    pub origin_client: Option<String>,
    pub origin_session: Option<String>,
}

#[derive(Debug, Default)]
struct SteeringState {
    items: VecDeque<SteeringItem>,
    ids: HashSet<String>,
    submission_ids: HashSet<String>,
    /// Local grants whose `user` row is not yet acknowledged, by claim id.
    outstanding: HashMap<String, LocalClaim>,
    /// Bulk-drained items are reserved until restored or explicitly settled.
    /// Retaining the original item makes restore immune to caller mutation.
    restorable: HashMap<String, SteeringItem>,
}

impl SteeringState {
    fn head_reserved(&self) -> bool {
        !self.outstanding.is_empty() || !self.restorable.is_empty()
    }
}

#[derive(Debug)]
struct LocalClaim {
    item: SteeringItem,
    grant: ClaimGrant,
    request: SeamClaimRequest,
}

/// In-process steering queue. Implements [`SteeringClaimPort`] without any
/// durable claim row; the daemon uses its actor-backed durable port instead.
#[derive(Debug, Clone, Default)]
pub struct SteeringQueue {
    state: Arc<Mutex<SteeringState>>,
}

impl SteeringQueue {
    pub fn enqueue(&self, item: SteeringItem) -> Result<(), String> {
        if item.qid.is_empty() || item.cqid.is_empty() {
            return Err("steering item requires qid, cqid, and non-empty text".into());
        }
        validate_text(&item.text).map_err(|refusal| refusal.to_string())?;
        let mut state = self.state.lock().expect("steering queue lock poisoned");
        if state.ids.contains(&item.qid) || state.submission_ids.contains(&item.cqid) {
            return Ok(());
        }
        if state.items.len() + state.outstanding.len() + state.restorable.len()
            >= MAX_STEERING_ITEMS
        {
            return Err("steering queue is full".into());
        }
        state.ids.insert(item.qid.clone());
        state.submission_ids.insert(item.cqid.clone());
        state.items.push_back(item);
        Ok(())
    }

    /// Claim every item in FIFO order as one bulk reserve. An unresolved
    /// reserve still owns its slot, so the queue never exceeds
    /// [`MAX_STEERING_ITEMS`] while the drained items are in flight.
    pub fn claim_all(&self) -> Vec<SteeringItem> {
        let mut state = self.state.lock().expect("steering queue lock poisoned");
        if state.head_reserved() {
            return Vec::new();
        }
        let items: Vec<_> = state.items.drain(..).collect();
        state
            .restorable
            .extend(items.iter().map(|item| (item.qid.clone(), item.clone())));
        items
    }

    /// Settle a drained reserve without putting the items back into the
    /// queue: the caller keeps them (typically to inject them at once).
    /// Returning `false` means the reserve was unknown, already settled, or
    /// a live claim still held the queue head.
    pub fn settle_drained(&self, items: &[SteeringItem]) -> bool {
        let mut state = self.state.lock().expect("steering queue lock poisoned");
        if !state.outstanding.is_empty() {
            return false;
        }
        let known = items
            .iter()
            .all(|item| state.restorable.contains_key(&item.qid));
        if !known {
            return false;
        }
        for item in items {
            state.restorable.remove(&item.qid);
        }
        true
    }

    /// Put drained items back at the front of the queue in their original
    /// order. Items that the caller did not drain are ignored, so an unknown
    /// or already settled item cannot bypass [`MAX_STEERING_ITEMS`].
    pub fn restore_front(&self, items: impl IntoIterator<Item = SteeringItem>) {
        let items: Vec<_> = items.into_iter().collect();
        let mut state = self.state.lock().expect("steering queue lock poisoned");
        if !state.outstanding.is_empty() {
            return;
        }
        for item in items.into_iter().rev() {
            // Only a bulk-drained item may reuse an accepted qid. In
            // particular, restoration cannot duplicate an outstanding grant,
            // resurrect a delivered item, or admit an unreserved qid.
            if let Some(original) = state.restorable.remove(&item.qid) {
                state.items.push_front(original);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.state
            .lock()
            .expect("steering queue lock poisoned")
            .items
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl SteeringClaimPort for SteeringQueue {
    fn has_pending(&self) -> PortFuture<'_, bool> {
        let state = self.state.lock().expect("steering queue lock poisoned");
        let pending = !state.items.is_empty() && !state.head_reserved();
        Box::pin(async move { Ok(pending) })
    }

    fn claim_next(&self, request: SeamClaimRequest) -> PortFuture<'_, Option<ClaimGrant>> {
        if request.turn_id.trim().is_empty() || !matches!(request.seam.as_str(), "A" | "C") {
            return Box::pin(async {
                Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid steering seam request",
                ))
            });
        }
        let grant = {
            let mut state = self.state.lock().expect("steering queue lock poisoned");
            // Match the durable actor port: an unresolved head cannot be
            // overtaken by another consumer of this shared queue.
            if state.head_reserved() {
                return Box::pin(async { Ok(None) });
            }
            state.items.pop_front().map(|item| {
                let claim_id = format!("clm_local_{}", uuid::Uuid::new_v4().simple());
                let grant = ClaimGrant {
                    qid: item.qid.clone(),
                    cqid: item.cqid.clone(),
                    text: item.text.clone(),
                    has_media: item.has_media,
                    queued_by: item.queued_by.clone(),
                    origin_client: item.origin_client.clone(),
                    origin_session: item.origin_session.clone(),
                    revision: 1,
                    claim_id: claim_id.clone(),
                };
                state.outstanding.insert(
                    claim_id,
                    LocalClaim {
                        item,
                        grant: grant.clone(),
                        request,
                    },
                );
                grant
            })
        };
        Box::pin(async move { Ok(grant) })
    }

    fn claim_failed(&self, grant: ClaimGrant) -> PortFuture<'_, ()> {
        {
            let mut state = self.state.lock().expect("steering queue lock poisoned");
            if let Some(claim) = state.outstanding.get(&grant.claim_id) {
                if claim.grant != grant {
                    return Box::pin(async {
                        Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "steering failure does not match the outstanding grant",
                        ))
                    });
                }
            }
            if let Some(claim) = state.outstanding.remove(&grant.claim_id) {
                state.items.push_front(claim.item);
            }
        }
        Box::pin(async { Ok(()) })
    }

    fn delivered(&self, delivery: SteeringDelivery) -> PortFuture<'_, ()> {
        let mut state = self.state.lock().expect("steering queue lock poisoned");
        if let Some(claim) = state.outstanding.get(&delivery.claim_id) {
            if claim.grant.qid != delivery.qid
                || claim.grant.revision != delivery.revision
                || claim.request.turn_id != delivery.turn_id
                || claim.request.seam != delivery.seam
            {
                return Box::pin(async {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "steering delivery does not match the outstanding grant",
                    ))
                });
            }
        }
        state.outstanding.remove(&delivery.claim_id);
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(qid: &str) -> SteeringItem {
        SteeringItem {
            qid: qid.into(),
            cqid: qid.into(),
            text: qid.into(),
            has_media: false,
            queued_ts: 1,
            queued_by: "test".into(),
            origin_client: None,
            origin_session: Some("session".into()),
        }
    }

    fn seam() -> SeamClaimRequest {
        SeamClaimRequest {
            turn_id: "t".into(),
            seam: "A".into(),
        }
    }

    #[test]
    fn queue_is_fifo_idempotent_bounded_and_restorable() {
        let queue = SteeringQueue::default();
        queue.enqueue(item("a")).unwrap();
        queue.enqueue(item("a")).unwrap();
        assert_eq!(queue.len(), 1);
        let claimed = queue.claim_all();
        assert_eq!(claimed[0].qid, "a");
        queue.restore_front(claimed);
        let drained = queue.claim_all();
        assert_eq!(drained[0].qid, "a");
        // A drained-but-unsettled reserve still owns its slot, so it must be
        // settled before the seven new items can fill the eighth seat.
        assert!(queue.settle_drained(&drained));
        for index in 0..MAX_STEERING_ITEMS {
            queue.enqueue(item(&format!("q{index}"))).unwrap();
        }
        assert!(queue.enqueue(item("overflow")).is_err());
    }

    #[tokio::test]
    async fn local_port_claims_one_at_a_time_and_restores_a_failed_claim() {
        let queue = SteeringQueue::default();
        for qid in ["q1", "q2"] {
            queue.enqueue(item(qid)).unwrap();
        }
        assert!(queue.has_pending().await.unwrap());
        let first = queue.claim_next(seam()).await.unwrap().unwrap();
        assert_eq!(first.qid, "q1");
        assert_eq!(queue.len(), 1, "one claim takes exactly one item");
        queue.claim_failed(first.clone()).await.unwrap();
        let again = queue.claim_next(seam()).await.unwrap().unwrap();
        assert_eq!(again.qid, "q1", "a failed claim returns to the front");
        assert_ne!(again.claim_id, first.claim_id, "claims are never reused");
        queue
            .delivered(SteeringDelivery {
                qid: again.qid.clone(),
                claim_id: again.claim_id.clone(),
                revision: again.revision,
                turn_id: "t".into(),
                seam: "A".into(),
                user_n: Some(3),
            })
            .await
            .unwrap();
        // A late failure report for a delivered claim cannot resurrect it.
        queue.claim_failed(again).await.unwrap();
        assert_eq!(queue.claim_next(seam()).await.unwrap().unwrap().qid, "q2");
        assert!(queue.claim_next(seam()).await.unwrap().is_none());
    }
}
