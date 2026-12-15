//! MSXML 3 SP7 AMD64 ordinals 8 and 12, RVAs 6e110, 6e0d0 and 6ff30.
//! Account the shared engine's node arenas and parser character indexes.
//! Caller-owned BSTRs, per-node strings and COM wrappers are outside this budget.
use crate::thread::defer_lock;
use crate::types::{E_FAIL, E_OUTOFMEMORY, HRESULT, S_OK};
use std::ops::{Deref, DerefMut};
use std::sync::Mutex;

struct Budget {
    used: i32,
    limit: i32,
}

static BUDGET: Mutex<Budget> = Mutex::new(Budget { used: 0, limit: 0 });

pub(super) unsafe extern "win64" fn used() -> i32 {
    defer_lock(&BUDGET).used
}

pub(super) unsafe extern "win64" fn set_limit(limit: i32) -> HRESULT {
    let mut budget = defer_lock(&BUDGET);
    if limit > 0 && budget.used > limit {
        return E_FAIL;
    }
    budget.limit = limit.max(0);
    S_OK
}

#[derive(Clone, Copy, Debug)]
struct CapacitySpan {
    slots: usize,
    charged: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ArenaCheckpoint {
    len: usize,
    capacity: usize,
}

/// Only growth while the limit is enabled is charged. Track charged vs
/// uncharged capacity spans per allocation so disabling, re-enabling, and
/// shrinking on rollback refund only actual released charged capacity.
#[derive(Debug)]
pub(super) struct Arena<T> {
    entries: Vec<T>,
    spans: Vec<CapacitySpan>,
    charged: i32,
}

impl<T> Arena<T> {
    pub(super) fn new(capacity: usize) -> Result<Self, HRESULT> {
        let mut arena = Self {
            entries: Vec::new(),
            spans: Vec::new(),
            charged: 0,
        };
        arena.grow(capacity)?;
        Ok(arena)
    }

    fn push_span(&mut self, slots: usize, charged: bool) {
        if slots == 0 {
            return;
        }
        if let Some(last) = self.spans.last_mut() {
            if last.charged == charged {
                last.slots += slots;
                return;
            }
        }
        self.spans.push(CapacitySpan { slots, charged });
    }

    fn grow(&mut self, capacity: usize) -> Result<(), HRESULT> {
        let old_cap = self.entries.capacity();
        if capacity <= old_cap {
            return Ok(());
        }
        let added_slots = capacity - old_cap;
        let bytes = added_slots
            .checked_mul(size_of::<T>())
            .and_then(|n| i32::try_from(n).ok())
            .ok_or(E_OUTOFMEMORY)?;
        let mut budget = defer_lock(&BUDGET);
        let charge = if budget.limit == 0 { 0 } else { bytes };
        if charge != 0 && charge > budget.limit - budget.used {
            return Err(E_OUTOFMEMORY);
        }
        self.spans.try_reserve(2).map_err(|_| E_OUTOFMEMORY)?;
        self.entries
            .try_reserve_exact(capacity - self.entries.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        let actual_added = self.entries.capacity().saturating_sub(old_cap);
        if charge != 0 {
            let charged_slots = added_slots.min(actual_added);
            self.push_span(charged_slots, true);
            self.push_span(actual_added - charged_slots, false);
            budget.used += charge;
            self.charged += charge;
        } else {
            self.push_span(actual_added, false);
        }
        Ok(())
    }

    fn shrink_and_refund(&mut self, min_capacity: usize) {
        let old_cap = self.entries.capacity();
        if min_capacity >= old_cap {
            return;
        }
        self.entries.shrink_to(min_capacity);
        let mut released = old_cap.saturating_sub(self.entries.capacity());
        if released == 0 {
            return;
        }
        let mut refunded_slots = 0usize;
        while released > 0 {
            let Some(last) = self.spans.last_mut() else {
                break;
            };
            let take = released.min(last.slots);
            if last.charged {
                refunded_slots += take;
            }
            last.slots -= take;
            released -= take;
            if last.slots == 0 {
                self.spans.pop();
            }
        }
        if refunded_slots != 0 {
            let refund = refunded_slots
                .checked_mul(size_of::<T>())
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(self.charged)
                .min(self.charged);
            debug_assert_eq!(refund as usize, refunded_slots * size_of::<T>());
            self.charged -= refund;
            defer_lock(&BUDGET).used -= refund;
        }
    }

    pub(super) fn push(&mut self, entry: T) -> Result<(), HRESULT> {
        if self.entries.len() == self.entries.capacity() {
            let next = self
                .entries
                .len()
                .max(1)
                .checked_mul(2)
                .ok_or(E_OUTOFMEMORY)?;
            self.grow(next)?;
        }
        self.entries.push(entry);
        Ok(())
    }

    pub(super) fn checkpoint(&self) -> ArenaCheckpoint {
        ArenaCheckpoint {
            len: self.entries.len(),
            capacity: self.entries.capacity(),
        }
    }

    pub(super) fn rollback(&mut self, checkpoint: ArenaCheckpoint) {
        self.entries.truncate(checkpoint.len);
        self.shrink_and_refund(checkpoint.capacity);
    }

    pub(super) fn truncate(&mut self, len: usize) {
        self.entries.truncate(len);
        self.shrink_and_refund(len);
    }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.entries.capacity()
    }
}

impl<T> Deref for Arena<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.entries
    }
}

impl<T> DerefMut for Arena<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.entries
    }
}

impl<T> Drop for Arena<T> {
    fn drop(&mut self) {
        if self.charged != 0 {
            defer_lock(&BUDGET).used -= self.charged;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_limit_is_shared_and_failed_growth_preserves_bytes_and_limit() {
        unsafe {
            let uncharged = Arena::<u64>::new(8).unwrap();
            assert_eq!(set_limit(16), S_OK);
            let mut a = Arena::new(1).unwrap();
            a.push(12u64).unwrap();
            assert_eq!(used(), 8);
            let b = std::thread::spawn(|| Arena::<u32>::new(2).unwrap()).join().unwrap();
            assert_eq!(used(), 16);
            assert_eq!(set_limit(15), E_FAIL);
            assert_eq!(a.push(34), Err(E_OUTOFMEMORY));
            assert_eq!(&*a, &[12]);
            assert_eq!(used(), 16);
            drop(uncharged);
            drop(b);
            a.push(34).unwrap();
            assert_eq!(used(), 16);
            assert_eq!(set_limit(-1), S_OK);
            a.push(56).unwrap();
            assert_eq!(used(), 16);
            drop(a);
            assert_eq!(used(), 0);
        }
    }

    struct LimitGuard;

    impl Drop for LimitGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = set_limit(0);
            }
        }
    }

    #[test]
    fn rollback_and_truncate_refund_only_charged_released_capacity() {
        let _guard = LimitGuard;
        unsafe {
            assert_eq!(set_limit(0), S_OK);
            assert_eq!(used(), 0);

            // Uncharged base -> enable -> grow -> fail next grow -> rollback refunds growth only.
            let mut a = Arena::<u64>::new(2).unwrap();
            a.push(1).unwrap();
            a.push(2).unwrap();
            assert_eq!(a.capacity(), 2);
            assert_eq!(used(), 0);

            assert_eq!(set_limit(16), S_OK);
            let mark_a = a.checkpoint();
            a.push(3).unwrap();
            a.push(4).unwrap();
            assert_eq!(a.capacity(), 4);
            assert_eq!(used(), 16);
            assert_eq!(a.push(5), Err(E_OUTOFMEMORY));
            assert_eq!(used(), 16);

            a.rollback(mark_a);
            assert_eq!(&*a, &[1, 2]);
            assert_eq!(a.capacity(), 2);
            assert_eq!(used(), 0);

            // Enabled -> disabled growth -> re-enabled growth -> failed growth -> rollback -> truncate.
            assert_eq!(set_limit(16), S_OK);
            let mut b = Arena::<u64>::new(2).unwrap();
            b.push(10).unwrap();
            b.push(20).unwrap();
            assert_eq!(used(), 16);

            assert_eq!(set_limit(-1), S_OK);
            b.push(30).unwrap(); // grows 2 -> 4 uncharged
            assert_eq!(b.capacity(), 4);
            assert_eq!(used(), 16);

            assert_eq!(set_limit(48), S_OK);
            let mark_b = b.checkpoint();
            b.push(40).unwrap();
            b.push(50).unwrap(); // grows 4 -> 8 charged (+32)
            b.push(60).unwrap();
            b.push(70).unwrap();
            b.push(80).unwrap();
            assert_eq!(b.capacity(), 8);
            assert_eq!(used(), 48);
            assert_eq!(b.push(90), Err(E_OUTOFMEMORY));

            b.rollback(mark_b);
            assert_eq!(&*b, &[10, 20, 30]);
            assert_eq!(b.capacity(), 4);
            assert_eq!(used(), 16);

            // Releasing the uncharged middle span [2..4) refunds 0 (no underflow).
            b.truncate(2);
            assert_eq!(&*b, &[10, 20]);
            assert_eq!(b.capacity(), 2);
            assert_eq!(used(), 16);

            // Releasing a charged slot while accounting is disabled still refunds its charge.
            assert_eq!(set_limit(0), S_OK);
            b.truncate(1);
            assert_eq!(&*b, &[10]);
            assert_eq!(b.capacity(), 1);
            assert_eq!(used(), 8);
            assert_eq!(set_limit(8), S_OK);

            drop(b);
            drop(a);
            assert_eq!(used(), 0);
        }
    }
}
