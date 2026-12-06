//! A recording can borrow additional timestamp slices while it is encoded.
//! Keep their logical order even when the pool wraps or a heap is full.

use super::{HEAP_ENTRIES, PER_HEAP, SLICE};
use std::sync::OnceLock;

const MAX_SLICES: usize = HEAP_ENTRIES / SLICE;
const _: () = assert!(MAX_SLICES * SLICE <= u16::MAX as usize && SLICE % 2 == 0);

fn limit(value: Option<&str>) -> usize {
    match value {
        None => 1,
        Some(s) => match s.parse::<usize>() {
            Ok(n @ 1..=MAX_SLICES) => n,
            _ => {
                log::warn!(target: "d3d", "PORT_PASS_TIMING_MAX_SLICES expects 1..={MAX_SLICES}, keeping one slice per list");
                1
            }
        },
    }
}

pub(super) fn configured_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| limit(std::env::var("PORT_PASS_TIMING_MAX_SLICES").ok().as_deref()))
}

pub(super) struct Slices {
    first: u32,
    // An ordinary recording does not allocate extra storage.
    extra: Vec<u32>,
    limit: usize,
    current: u32,
}

impl Slices {
    pub(super) fn new(first: u32, limit: usize) -> Self {
        Self {
            first,
            extra: Vec::new(),
            limit,
            current: first,
        }
    }

    pub(super) fn heap(&self) -> usize {
        self.current as usize / PER_HEAP
    }

    /// Allocate only at a pair boundary. Stop after the first failed
    /// acquisition so a later timestamp never spans unrecorded work.
    pub(super) fn reserve(&mut self, slot: usize, get: impl FnOnce() -> Option<u32>) -> bool {
        debug_assert_eq!(slot % 2, 0);
        let owned = self.extra.len() + 1;
        if slot < owned * SLICE {
            return true;
        }
        debug_assert_eq!(slot, owned * SLICE);
        if owned < self.limit {
            if let Some(slice) = get() {
                self.extra.push(slice);
                return true;
            }
            self.limit = owned;
        }
        false
    }

    /// Select the heap for the next stamp, returning its heap-local index.
    pub(super) fn select(&mut self, slot: usize) -> usize {
        self.current = match slot / SLICE {
            0 => self.first,
            i => self.extra[i - 1],
        };
        self.current as usize % PER_HEAP * SLICE + slot % SLICE
    }

    /// Every owned slice must be released, including an unused first slice.
    pub(super) fn spans(&self, used: usize) -> impl Iterator<Item = (u32, usize)> + '_ {
        debug_assert!(used <= (self.extra.len() + 1) * SLICE);
        std::iter::once(self.first)
            .chain(self.extra.iter().copied())
            .enumerate()
            .map(move |(i, slice)| (slice, used.saturating_sub(i * SLICE).min(SLICE)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::passtiming::PoolState;

    #[test]
    fn keep_the_original_limit_unless_explicitly_configured() {
        assert_eq!(limit(None), 1);
        for s in ["", "-1", "0", "9", "auto"] {
            assert_eq!(limit(Some(s)), 1);
        }
        for n in 1..=MAX_SLICES {
            assert_eq!(limit(Some(&n.to_string())), n);
        }
        let mut pages = Slices::new(6, 1);
        assert_eq!(pages.spans(0).collect::<Vec<_>>(), [(6, 0)]);
        assert!(pages.reserve(SLICE - 2, || unreachable!()));
        assert!(!pages.reserve(SLICE, || unreachable!()));
    }

    #[test]
    fn wrap_across_heaps_and_preserve_both_endpoints_of_each_pair() {
        let mut pages = Slices::new(15, 3);
        assert!(pages.reserve(SLICE, || Some(1)));
        assert!(pages.reserve(2 * SLICE, || Some(9)));
        for (first, heap, base) in [(0, 1, 7 * SLICE), (SLICE, 0, SLICE), (2 * SLICE, 1, SLICE)] {
            for k in [0, 1, SLICE - 2, SLICE - 1] {
                assert_eq!(pages.select(first + k), base + k);
                assert_eq!(pages.heap(), heap);
            }
        }
        assert_eq!(
            pages.spans(2 * SLICE + 2).collect::<Vec<_>>(),
            [(15, SLICE), (1, SLICE), (9, 2)]
        );
        assert!(!pages.reserve(3 * SLICE, || unreachable!()));
    }

    #[test]
    fn exhaustion_keeps_a_complete_prefix_and_releases_every_slice_once() {
        let mut pool = PoolState::new(1);
        let mut pages = Slices::new(pool.acquire_slice().unwrap(), MAX_SLICES);
        let sibling = pool.acquire_slice().unwrap();
        for i in 1..PER_HEAP - 1 {
            assert!(pages.reserve(i * SLICE, || pool.acquire_slice()));
        }
        let next = (PER_HEAP - 1) * SLICE;
        assert!(!pages.reserve(next, || pool.acquire_slice()));
        assert_eq!(pool.release_slice(sibling, 0), None);
        assert!(!pages.reserve(next, || unreachable!()));
        let retired: Vec<_> = pages
            .spans(next)
            .filter_map(|(s, n)| pool.release_slice(s, n))
            .collect();
        assert_eq!(retired, [0]);
        for i in 0..PER_HEAP {
            assert_eq!(pool.acquire_slice(), Some(i as u32));
        }
        assert_eq!(pool.acquire_slice(), None);
    }
}
