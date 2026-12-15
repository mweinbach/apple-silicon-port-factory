//! Bounded, private ownership for COM interfaces published to guest code.
use super::{Guid, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

/// Only adjacent vtable slots are guest-visible. The allocation is keyed
/// by the controlling IUnknown, with one refcount shared by all interfaces.
struct PrivateComEntry<T, const N: usize> {
    header: Box<[usize; N]>,
    expected_vtbl: [usize; N],
    refs: u32,
    state: Arc<T>,
}

pub(crate) struct PrivateComTable<T: Send + Sync, const N: usize = 1> {
    max_entries: usize,
    entries: Mutex<HashMap<usize, PrivateComEntry<T, N>>>,
}

impl<T: Send + Sync> PrivateComTable<T> {
    pub(crate) fn alloc(&self, vtbl: *const usize, state: Arc<T>) -> Result<*mut c_void, HRESULT> {
        self.alloc_interfaces([vtbl], state)
    }
}

impl<T: Send + Sync, const N: usize> PrivateComTable<T, N> {
    pub(crate) fn new(max_entries: usize) -> Self {
        assert!(N > 0);
        Self {
            max_entries,
            entries: Mutex::new(HashMap::new()),
        }
    }

    #[inline]
    unsafe fn header_intact(entry: &PrivateComEntry<T, N>) -> bool {
        let ptr = &*entry.header as *const [usize; N];
        inaccessible(ptr as usize, size_of::<[usize; N]>(), false).is_none()
            && ptr.read_unaligned() == entry.expected_vtbl
    }

    pub(crate) fn alloc_interfaces(
        &self,
        vtables: [*const usize; N],
        state: Arc<T>,
    ) -> Result<*mut c_void, HRESULT> {
        let expected_vtbl = vtables.map(|p| p as usize);
        let header = Box::new(expected_vtbl);
        let addr = header.as_ptr() as usize;
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= self.max_entries || map.try_reserve(1).is_err() {
            return Err(E_OUTOFMEMORY);
        }
        map.insert(
            addr,
            PrivateComEntry {
                header,
                expected_vtbl,
                refs: 1,
                state,
            },
        );
        Ok(addr as *mut c_void)
    }

    pub(crate) fn contains(&self, addr: usize) -> bool {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&addr)
    }

    pub(crate) fn overlaps_any(&self, addr: usize, len: usize) -> bool {
        if len == 0 {
            return false;
        }
        let hdr_len = size_of::<[usize; N]>();
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|&base| addr < base.saturating_add(hdr_len) && base < addr.saturating_add(len))
    }

    /// Pin an `Arc<T>` for a live, untampered private COM allocation and drop
    /// the registry mutex before any I/O or guest reentry.
    pub(crate) unsafe fn pin(&self, this: *mut c_void) -> Option<Arc<T>> {
        if this.is_null() {
            return None;
        }
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get(&(this as usize))?;
        if entry.refs == 0 || !Self::header_intact(entry) {
            return None;
        }
        Some(Arc::clone(&entry.state))
    }

    pub(crate) unsafe fn add_ref(&self, this: *mut c_void) -> u32 {
        self.retain(this, None)
    }

    /// A previous pin keeps the state alive, but a callback may have released
    /// the last guest reference and recycled the header for another object.
    pub(crate) unsafe fn add_ref_pinned(&self, this: *mut c_void, state: &Arc<T>) -> u32 {
        self.retain(this, Some(state))
    }

    unsafe fn retain(&self, this: *mut c_void, expected: Option<&Arc<T>>) -> u32 {
        if this.is_null() {
            return 0;
        }
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return 0;
        };
        if entry.refs == 0
            || expected.is_some_and(|s| !Arc::ptr_eq(s, &entry.state))
            || !Self::header_intact(entry)
        {
            return 0;
        }
        let Some(next) = entry.refs.checked_add(1) else {
            return 0;
        };
        entry.refs = next;
        entry.refs
    }

    pub(crate) unsafe fn release(&self, this: *mut c_void) -> (u32, Option<Arc<T>>) {
        self.release_inner(this, None)
    }

    /// Drop a runtime-owned reference after calling guest code. The private
    /// state, not a potentially recycled or overwritten header, proves identity.
    pub(crate) unsafe fn release_pinned(&self, this: *mut c_void, state: &Arc<T>) {
        self.release_pinned_count(this, state);
    }

    pub(crate) unsafe fn release_pinned_count(&self, this: *mut c_void, state: &Arc<T>) -> u32 {
        self.release_inner(this, Some(state)).0
    }

    unsafe fn release_inner(
        &self,
        this: *mut c_void,
        expected: Option<&Arc<T>>,
    ) -> (u32, Option<Arc<T>>) {
        if this.is_null() {
            return (0, None);
        }
        let removed = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let addr = this as usize;
            let Some(entry) = map.get_mut(&addr) else {
                return (0, None);
            };
            let matches = match expected {
                Some(state) => Arc::ptr_eq(state, &entry.state),
                None => Self::header_intact(entry),
            };
            if entry.refs == 0 || !matches {
                return (0, None);
            }
            if entry.refs > 1 {
                entry.refs -= 1;
                return (entry.refs, None);
            }
            map.remove(&addr)
        };
        match removed {
            Some(PrivateComEntry { header, state, .. }) => {
                drop(header);
                (0, Some(state))
            }
            None => (0, None),
        }
    }

    pub(crate) fn revoke(&self, this: *mut c_void) -> Option<Arc<T>> {
        if this.is_null() {
            return None;
        }
        let removed = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(this as usize));
        removed.map(|PrivateComEntry { header, state, .. }| {
            drop(header);
            state
        })
    }

    pub(crate) unsafe fn query_interface(
        &self,
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
        supported: &[Guid],
        writable_guest: impl Fn(*mut *mut c_void) -> bool,
    ) -> HRESULT {
        if ppv.is_null() || !writable_guest(ppv) {
            return E_POINTER;
        }
        // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
        if riid.is_null() || inaccessible(riid as usize, size_of::<Guid>(), false).is_some() {
            ppv.write_unaligned(null_mut());
            return E_POINTER;
        }
        let iid = riid.read_unaligned();
        ppv.write_unaligned(null_mut());
        if this.is_null() {
            return E_INVALIDARG;
        }
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return E_INVALIDARG;
        };
        if entry.refs == 0 || !Self::header_intact(entry) {
            return E_INVALIDARG;
        }
        if iid == IID_IUnknown || supported.contains(&iid) {
            let Some(next) = entry.refs.checked_add(1) else {
                return E_OUTOFMEMORY;
            };
            if inaccessible(ppv as usize, std::mem::size_of::<*mut c_void>(), true).is_some() {
                return E_POINTER;
            }
            entry.refs = next;
            drop(map);
            ppv.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
}
