//! Bounded in-flight registration and wakeup for caller-supplied catalog keys.
//! Callers own cache policy, deadlines, and publication. Closing a slot only
//! wakes its waiters; it does not convey success or authorize using a result.
//! This primitive does not implement revocation or replacement of live slots.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

type SlotTable<K> = Mutex<HashMap<K, watch::Sender<()>>>;

pub(crate) struct ProbeSlots<K> {
    slots: Arc<SlotTable<K>>,
    limit: usize,
}

pub(crate) enum SlotClaim<K: Eq + Hash> {
    Owner(ProbeLease<K>),
    Wait(watch::Receiver<()>),
    Full,
}

impl<K: Clone + Eq + Hash> ProbeSlots<K> {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            slots: Arc::new(Mutex::new(HashMap::new())),
            limit,
        }
    }

    pub(crate) fn claim(&self, key: &K) -> SlotClaim<K> {
        let mut slots = self
            .slots
            .lock()
            .expect("model catalog probe lock poisoned");
        // Subscribe under the same lock as release, even at capacity.
        if let Some(finished) = slots.get(key) {
            return SlotClaim::Wait(finished.subscribe());
        }
        if slots.len() >= self.limit {
            return SlotClaim::Full;
        }
        let (finished, _) = watch::channel(());
        slots.insert(key.clone(), finished);
        SlotClaim::Owner(ProbeLease {
            key: key.clone(),
            slots: self.slots.clone(),
        })
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.slots.lock().unwrap().len()
    }

    #[cfg(test)]
    pub(super) fn has_waiters(&self, key: &K) -> bool {
        self.slots
            .lock()
            .unwrap()
            .get(key)
            .is_some_and(|finished| finished.receiver_count() > 0)
    }
}

/// The sole owner of a registration. Completion, failure, and cancellation
/// all release it by dropping this guard.
pub(crate) struct ProbeLease<K: Eq + Hash> {
    key: K,
    slots: Arc<SlotTable<K>>,
}

impl<K: Eq + Hash> Drop for ProbeLease<K> {
    fn drop(&mut self) {
        // Only the owning lease can remove its slot. Removing the only sender
        // closes the channel, waking every waiter without publishing a result.
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_slots_join_existing_keys_and_reuse_only_released_capacity() {
        let slots = ProbeSlots::new(2);
        let SlotClaim::Owner(first) = slots.claim(&1) else {
            panic!("the first key must own a slot");
        };
        let SlotClaim::Owner(second) = slots.claim(&2) else {
            panic!("the second key must own a slot");
        };
        let SlotClaim::Wait(first_waiter) = slots.claim(&1) else {
            panic!("the first key must still join at capacity");
        };
        let SlotClaim::Wait(second_waiter) = slots.claim(&2) else {
            panic!("the second key must still join at capacity");
        };
        assert!(matches!(slots.claim(&3), SlotClaim::Full));

        drop(first);
        assert!(first_waiter.has_changed().is_err());
        assert!(!second_waiter.has_changed().unwrap());
        let SlotClaim::Owner(replacement) = slots.claim(&1) else {
            panic!("the released key must be able to claim again");
        };
        let SlotClaim::Wait(replacement_waiter) = slots.claim(&1) else {
            panic!("a new waiter must join the replacement slot");
        };
        assert!(!replacement_waiter.has_changed().unwrap());
        assert!(matches!(slots.claim(&3), SlotClaim::Full));

        drop(second);
        assert!(second_waiter.has_changed().is_err());
        assert!(!replacement_waiter.has_changed().unwrap());
        drop(replacement);
        assert!(replacement_waiter.has_changed().is_err());
        assert_eq!(slots.len(), 0);
    }
}
