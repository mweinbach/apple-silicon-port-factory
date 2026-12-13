//! The guest sees opaque thread-pool addresses. Validate their type and
//! pin their owner while still holding the table lock. A close or group
//! drain can then detach the public reference without invalidating callers
//! that have already entered the operation.

use super::*;

pub(super) struct Objects<T>(Mutex<BTreeMap<usize, Arc<T>>>);

impl<T> Objects<T> {
    pub(super) const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    pub(super) fn publish(&self, object: &Arc<T>) -> *mut T {
        let address = Arc::as_ptr(object) as *mut T;
        self.0
            .lock()
            .unwrap()
            .insert(address as usize, object.clone());
        address
    }

    pub(super) fn pin(&self, address: *mut T) -> Option<Arc<T>> {
        self.0.lock().unwrap().get(&(address as usize)).cloned()
    }

    pub(super) fn retire(&self, address: usize) -> Option<Arc<T>> {
        self.0.lock().unwrap().remove(&address)
    }

    pub(super) fn close(
        &self,
        ptr: *mut T,
        membership: impl FnOnce(&T) -> &Membership,
    ) -> Option<Arc<T>> {
        // Pin before taking the membership lock. The group and table locks
        // must never be held together. Holding this Arc also prevents reuse
        // of the address until the winning close detaches it.
        let object = self.pin(ptr)?;
        if !membership(&object).take(ptr as usize) {
            return None;
        }
        self.retire(ptr as usize)
    }
}

pub(super) static GROUPS: Objects<cleanup::Group> = Objects::new();
pub(super) static WORKS: Objects<TpWork> = Objects::new();
pub(super) static SIMPLE: Objects<TpWork> = Objects::new();
pub(super) static TIMERS: Objects<TpTimer> = Objects::new();
pub(super) static WAITS: Objects<TpWait> = Objects::new();
pub(super) static IOS: Objects<TpIo> = Objects::new();

pub(crate) fn pin_work(ptr: *mut TpWork) -> Option<Arc<TpWork>> {
    WORKS.pin(ptr)
}

pub(crate) fn pin_timer(ptr: *mut TpTimer) -> Option<Arc<TpTimer>> {
    TIMERS.pin(ptr)
}

pub(crate) fn pin_wait(ptr: *mut TpWait) -> Option<Arc<TpWait>> {
    WAITS.pin(ptr)
}

pub(crate) fn pin_cleanup_group(ptr: *mut c_void) -> Option<impl Sized> {
    GROUPS.pin(ptr.cast())
}
