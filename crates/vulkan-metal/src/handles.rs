//! Thread-safe opaque handle tables for dispatchable (`usize`) and
//! non-dispatchable (`u64`) Vulkan objects. Always clone the `Arc` and drop the
//! table lock before invoking Metal or blocking.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// Fast non-cryptographic hasher for internal sequential `u64`/`usize` handle tables.
#[derive(Default)]
pub(crate) struct FxHasher64(u64);

const FX_K: u64 = 0x517c_c1b7_2722_0a95;

impl FxHasher64 {
    #[inline(always)]
    fn mix(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(FX_K);
    }
}

impl Hasher for FxHasher64 {
    #[inline(always)]
    fn write(&mut self, mut bytes: &[u8]) {
        while bytes.len() >= 8 {
            let (head, rest) = bytes.split_at(8);
            self.mix(u64::from_ne_bytes(head.try_into().unwrap()));
            bytes = rest;
        }
        if bytes.len() >= 4 {
            let (head, rest) = bytes.split_at(4);
            self.mix(u32::from_ne_bytes(head.try_into().unwrap()) as u64);
            bytes = rest;
        }
        for &b in bytes {
            self.mix(b as u64);
        }
    }

    #[inline(always)]
    fn write_u32(&mut self, i: u32) {
        self.mix(i as u64);
    }

    #[inline(always)]
    fn write_u64(&mut self, i: u64) {
        self.mix(i);
    }

    #[inline(always)]
    fn write_usize(&mut self, i: usize) {
        self.mix(i as u64);
    }

    #[inline(always)]
    fn finish(&self) -> u64 {
        self.0
    }
}

pub(crate) type FxBuildHasher = BuildHasherDefault<FxHasher64>;

pub(crate) struct HandleTable<T> {
    next: AtomicU64,
    map: RwLock<HashMap<u64, Arc<T>, FxBuildHasher>>,
}

impl<T> HandleTable<T> {
    pub(crate) fn new(start: u64) -> Self {
        Self {
            next: AtomicU64::new(start.max(1)),
            map: RwLock::new(HashMap::with_hasher(FxBuildHasher::default())),
        }
    }

    pub(crate) fn insert(&self, value: Arc<T>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.map.write().unwrap().insert(id, value);
        id
    }

    pub(crate) fn insert_usize(&self, value: Arc<T>) -> usize {
        self.insert(value) as usize
    }

    #[inline]
    pub(crate) fn get(&self, id: u64) -> Option<Arc<T>> {
        if id == 0 {
            return None;
        }
        self.map.read().unwrap().get(&id).cloned()
    }

    #[inline]
    pub(crate) fn get_usize(&self, id: usize) -> Option<Arc<T>> {
        self.get(id as u64)
    }

    pub(crate) fn remove(&self, id: u64) -> Option<Arc<T>> {
        if id == 0 {
            return None;
        }
        self.map.write().unwrap().remove(&id)
    }

    pub(crate) fn remove_usize(&self, id: usize) -> Option<Arc<T>> {
        self.remove(id as u64)
    }

    pub(crate) fn retain(&self, mut pred: impl FnMut(u64, &Arc<T>) -> bool) {
        self.map.write().unwrap().retain(|&k, v| pred(k, v));
    }

    pub(crate) fn snapshot(&self) -> Vec<Arc<T>> {
        self.map.read().unwrap().values().cloned().collect()
    }

    /// Collect clones of entries matching `pred` without cloning unrelated `Arc`s.
    pub(crate) fn filter_collect(&self, mut pred: impl FnMut(&T) -> bool) -> Vec<Arc<T>> {
        let guard = self.map.read().unwrap();
        let mut out = Vec::new();
        for v in guard.values() {
            if pred(v) {
                out.push(Arc::clone(v));
            }
        }
        out
    }
}
