//! Lazy LRU selection for font caches with shared-reader touches.
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// At smaller capacities a bounded scan costs less than heap maintenance.
pub(super) const MIN_EVICTION_HEAP: usize = 64;

pub(super) type EvictionHeap = BinaryHeap<Reverse<(u64, usize)>>;

/// The writer replaces the returned slot with the supplied stamp. Slots
/// retain their positions until the cache and heap are cleared together.
/// Readers only advance atomic stamps, so a heap key is a lower bound.
/// A stale minimum pays for at least one intervening touch or replacement.
pub(super) fn eviction_slot<T>(
    slots: &[T],
    heap: &mut EvictionHeap,
    stamp: u64,
    last_used: impl Fn(&T) -> u64,
) -> Option<usize> {
    if slots.len() < MIN_EVICTION_HEAP {
        return slots
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| last_used(e))
            .map(|(i, _)| i);
    }
    // Allocate one record per live slot on the first eviction only.
    if heap.is_empty() {
        *heap = slots
            .iter()
            .enumerate()
            .map(|(i, e)| Reverse((last_used(e), i)))
            .collect();
    }
    debug_assert_eq!(heap.len(), slots.len());
    loop {
        let mut oldest = heap.peek_mut()?;
        let Reverse((bound, slot)) = *oldest;
        let actual = last_used(&slots[slot]);
        if bound == actual {
            *oldest = Reverse((stamp, slot));
            return Some(slot);
        }
        *oldest = Reverse((actual, slot));
    }
}
