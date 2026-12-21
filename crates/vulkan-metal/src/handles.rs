//! Thread-safe opaque handle tables for dispatchable (`usize`) and
//! non-dispatchable (`u64`) Vulkan objects. Always clone the `Arc` and drop the
//! table lock before invoking Metal or blocking.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

pub(crate) struct HandleTable<T> {
    next: AtomicU64,
    map: RwLock<HashMap<u64, Arc<T>>>,
}

impl<T> HandleTable<T> {
    pub(crate) fn new(start: u64) -> Self {
        Self {
            next: AtomicU64::new(start.max(1)),
            map: RwLock::new(HashMap::new()),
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

    pub(crate) fn get(&self, id: u64) -> Option<Arc<T>> {
        if id == 0 {
            return None;
        }
        self.map.read().unwrap().get(&id).cloned()
    }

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
}
