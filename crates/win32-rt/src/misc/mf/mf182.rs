//! Retail-verified `MFGetMultipleServiceProviders` export and
//! `IMFGetMultipleServiceProviders` live consumer support for `mf.dll`.
//!
//! # Static binary & PDB evidence
//! Inspected statically via `llvm-objdump -d` and CodeView `S_PUB32` public
//! symbols from official Microsoft Symbol Server builds:
//! - Retail `mf.dll` `10.0.22621.755` (MSDL `3BAD137C7e000`):
//!   - Ord `#82` `MFGetMultipleServiceProviders` forwards directly to
//!     `MFCORE.MFGetMultipleServiceProviders` (matching ord `#83` `MFGetService`
//!     -> `MFCORE.MFGetService`).
//! - Retail x64 `mfcore.dll` `10.0.22621.382` (`ImageBase 0x180000000`, MSDL
//!   `42C6DF8D3e2000`, SHA-256
//!   `01b563a099f096a2e761a402cc1815ffe175730fecb9808aadf4bc72be1ab2f6`) and
//!   exact CodeView PDB `mfcore.pdb` (`DDDAAD11A14B5CC16A92AEE0EF65E3271`):
//!   - `IID_IMFGetMultipleServiceProviders` (`0x18033ef50`):
//!     `{6ca60d7e-e98d-4c2d-b25e-d4b7cf394185}`.
//!   - `IMFGetMultipleServiceProviders` inherits `IMFGetService`
//!     (`{fa993888-4383-415a-a930-dd472a8cf6f7}`, `0x18033f160`): 5-slot vtable
//!     (`[0] QueryInterface`, `[1] AddRef`, `[2] Release`, `[3] GetService`,
//!     `[4] GetMultipleServiceProviders(REFGUID, REFIID, IMFCollection**)`),
//!     verified across all four vtables (`CMediaSession` `0x18031c0b0`,
//!     `CPMPSession` `0x18031c7a0`, `CSeqSource` `0x18031ca58`,
//!     `CMFMediaProcessor` `0x18031a858`) and mangled method signatures
//!     (`?GetMultipleServiceProviders@...@@UEAAJAEBU_GUID@@0PEAPEAUIMFCollection@@@Z`).
//!   - `MFGetMultipleServiceProviders` (ord `#47`, RVA `0x1bbda0`):
//!     `HRESULT WINAPI MFGetMultipleServiceProviders(IUnknown *punkObject, REFGUID guidService, REFIID riid, IMFCollection **ppvObjects)`.
//!     Returns `E_POINTER` (`0x80004003`) if `punkObject == NULL` or
//!     `ppvObjects == NULL`; calls `punkObject->QueryInterface(&IID_IMFGetMultipleServiceProviders, &pMulti)`
//!     without clobbering `*ppvObjects`; on `SUCCEEDED(hr)` calls vtable slot 4
//!     (`+0x20`) `pMulti->GetMultipleServiceProviders(guidService, riid, ppvObjects)`;
//!     releases `pMulti` if non-null even on `QI` failure; returns the exact
//!     `HRESULT` (returning `E_NOINTERFACE` directly for objects that implement
//!     only `IMFGetService` or plain `IUnknown`).
//!   - `CMediaSessionGetServiceImp::GetMultipleServiceProviders` (`0x1801e7dd4`..`0x1801e8284`)
//!     and `CSeqSource::GetMultipleServiceProviders` (`0x180227f50` ->
//!     `CSeqSource::InternalGetService` `0x180048ff0`): return `MF_E_SHUTDOWN`
//!     (`0xC00D3E85`) after shutdown, `E_POINTER` on null `ppvObjects`, create
//!     an `IMFCollection`, query each underlying component for
//!     `IID_IMFGetMultipleServiceProviders` first (appending returned elements)
//!     falling back to `IID_IMFGetService` (`AddElement`), return `S_OK` when
//!     `count > 0`, or release the collection, null `*ppvObjects`, and return
//!     `MF_E_UNSUPPORTED_SERVICE` (`0xC00D36BA`, or specific failure) when empty.
//! - Corroborated identically on retail x64 `mfcore.dll` `10.0.26100.9818`
//!   (MSDL `91E7583D41a000`, SHA-256
//!   `d292a3ea7aafb9ca0c2364c3441d05dfd2c70f972df43f94532c1e2fb937a1d6`):
//!   `MFGetMultipleServiceProviders` RVA `0x1893f0`,
//!   `IID_IMFGetMultipleServiceProviders` RVA `0x37c720`.
//!
//! # Parent wiring
//! 1. `crates/win32-rt/src/misc/mf.rs`:
//!    - `mod mf182;`
//!    - `pub use mf182::MFGetMultipleServiceProviders;`
//!    - `// @exports MFGetMultipleServiceProviders`
//! 2. `crates/win32-rt/src/misc/mf/session.rs`:
//!    - In `session_qi_inner`: match
//!      `iid == IID_IMFGetService || iid == super::mf182::IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS`
//!      for `SESSION_SERVICE_OFFSET`.
//!    - Expand `session_service_vtable` from `[usize; 4]` to `[usize; 5]` with
//!      `session_get_multiple_service_providers as *const () as usize` at slot 4.
//!    - Add `session_get_multiple_service_providers(this, guid_service, riid, ppv_objects)`
//!      checking `session_from_offset(this, SESSION_SERVICE_OFFSET)`, validating
//!      args via `super::mf182::validate_service_args(guid_service, riid, ppv_objects)`,
//!      under `obj.state.lock()` checking `st.shutdown` (clearing out via
//!      `super::mf182::clear_out_checked` and returning `MF_E_SHUTDOWN`), cloning
//!      `st.pmp_server`, retaining deduplicated `topo.sources` and `topo.sinks`,
//!      dropping the lock, and calling
//!      `super::mf182::collect_session_service_providers(pmp_server, providers, guid_service, riid, ppv_objects)`.
//! 3. `crates/win32-rt/src/misc/mf/sequencer.rs`:
//!    - In `query`: match
//!      `iid == IID_IMFGetService || iid == super::mf182::IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS`
//!      for `SERVICE`.
//!    - In `create`: expand `SERVICE_TABLE` to `OnceLock<[usize; 5]>` registering
//!      `[query::<SERVICE>, add::<SERVICE>, release::<SERVICE>, service, service_multiple]`.
//!    - Add `service_multiple(this, service, iid, out)` validating args via
//!      `super::mf182::validate_service_args(service, iid, out)`, taking
//!      `owner.lock().current()` (mapping `MF_E_NOT_INITIALIZED` to
//!      `MF_E_UNSUPPORTED_SERVICE` after clearing `out`), collecting
//!      `segment.backend.members.values().map(|m| m.as_ptr())`, and calling
//!      `super::mf182::collect_service_providers(&members, service, iid, out)`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use crate::com::{guid, register_vtable_once, ComPtr, Guid, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mfplat::{
    E_UNEXPECTED, IID_IMFCollection, IID_IMFGetService, MF_E_UNSUPPORTED_SERVICE,
};
use crate::types::{
    E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};

use super::pmp::MF_PMP_SERVER_CONTEXT;

/// `IID_IMFGetMultipleServiceProviders` (`mfcore.dll` `0x18033ef50` / `0x18037c720`).
pub(super) const IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS: Guid =
    guid("6ca60d7e-e98d-4c2d-b25e-d4b7cf394185");

/// Bounded maximum number of subcomponents queried in a single aggregation call.
const MAX_PROVIDERS: usize = 256;

/// Bounded maximum number of elements held in a private `IMFCollection` or
/// flattened from a nested `IMFCollection`.
const MAX_COLLECTION_ELEMENTS: usize = 4096;

/// Bounded maximum live private `IMFCollection` instances in this module.
const MAX_LIVE_COLLECTIONS: usize = 4096;

// A nested provider can call back into the same session or sequencer.
thread_local! {
    static SERVICE_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

struct ServiceCall;

impl ServiceCall {
    fn enter() -> Option<Self> {
        SERVICE_DEPTH.with(|depth| {
            if depth.get() >= 32 {
                return None;
            }
            depth.set(depth.get() + 1);
            Some(Self)
        })
    }
}

impl Drop for ServiceCall {
    fn drop(&mut self) {
        SERVICE_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

// ============================================================================
// Private Pinned COM Identity Registry for ServiceProviderCollection
// ============================================================================

/// Minimal 8-byte guest-visible COM header. All refcounts and collection state
/// remain strictly in private Rust memory behind `LIVE_COLLECTIONS`.
#[repr(C)]
struct GuestComHeader {
    vtbl: *const usize,
}

/// Owned, validated COM reference that releases its target via a re-validated
/// `IUnknown::Release` slot when dropped. Never drop while holding any lock.
struct SafeComRef(*mut c_void);

unsafe impl Send for SafeComRef {}
unsafe impl Sync for SafeComRef {}

impl SafeComRef {
    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    #[inline]
    fn into_raw(self) -> *mut c_void {
        let ptr = self.0;
        std::mem::forget(self);
        ptr
    }

    unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        let add_ref_fn = validated_com_method(ptr, 1)?;
        let _ = validated_com_method(ptr, 2)?;
        if crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_INVALIDARG);
        }
        let guard = Self(ptr);
        let _ = validated_com_method(ptr, 2)?;
        Ok(guard)
    }

    unsafe fn adopt(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        let _ = validated_com_method(ptr, 2)?;
        Ok(Self(ptr))
    }
}

impl Drop for SafeComRef {
    fn drop(&mut self) {
        unsafe { safe_release_guest_com(self.0) };
    }
}

#[derive(Default)]
struct CollectionState {
    count: u32,
    entries: Vec<(u32, Arc<SafeComRef>)>,
}

impl CollectionState {
    fn from_items(items: Vec<SafeComRef>) -> Self {
        let count = items.len() as u32;
        let entries = items
            .into_iter()
            .enumerate()
            .map(|(i, item)| (i as u32, Arc::new(item)))
            .collect();
        Self { count, entries }
    }

    fn insert(&mut self, index: u32, item: Option<Arc<SafeComRef>>) -> Result<(), HRESULT> {
        if index as usize >= MAX_COLLECTION_ELEMENTS {
            return Err(E_OUTOFMEMORY);
        }
        let Some(next_count) = self.count.max(index).checked_add(1) else {
            return Err(E_OUTOFMEMORY);
        };
        if next_count as usize > MAX_COLLECTION_ELEMENTS {
            return Err(E_OUTOFMEMORY);
        }
        if item.is_some() && self.entries.len() >= MAX_COLLECTION_ELEMENTS {
            return Err(E_OUTOFMEMORY);
        }
        let at = self.entries.partition_point(|(i, _)| *i < index);
        for (i, _) in &mut self.entries[at..] {
            *i += 1;
        }
        if let Some(elem) = item {
            self.entries.insert(at, (index, elem));
        }
        self.count = next_count;
        Ok(())
    }

    fn remove(&mut self, index: u32) -> Result<Option<Arc<SafeComRef>>, HRESULT> {
        if index >= self.count {
            return Err(E_INVALIDARG);
        }
        let at = self.entries.partition_point(|(i, _)| *i < index);
        let removed = if self.entries.get(at).is_some_and(|(i, _)| *i == index) {
            Some(self.entries.remove(at).1)
        } else {
            None
        };
        for (i, _) in &mut self.entries[at..] {
            *i -= 1;
        }
        self.count -= 1;
        Ok(removed)
    }

    fn get(&self, index: u32) -> Result<Option<Arc<SafeComRef>>, HRESULT> {
        if index >= self.count {
            return Err(E_INVALIDARG);
        }
        Ok(self
            .entries
            .binary_search_by_key(&index, |(i, _)| *i)
            .ok()
            .map(|pos| Arc::clone(&self.entries[pos].1)))
    }
}

struct CollectionEntry {
    header: Box<GuestComHeader>,
    expected_vtbl: *const usize,
    refs: u32,
    state: Arc<Mutex<CollectionState>>,
}

unsafe impl Send for CollectionEntry {}

static LIVE_COLLECTIONS: LazyLock<Mutex<HashMap<usize, CollectionEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    let map = LIVE_COLLECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let hdr_len = std::mem::size_of::<GuestComHeader>();
    map.keys()
        .any(|&base| spans_overlap(addr, len, base, hdr_len))
}

unsafe fn header_intact(entry: &CollectionEntry) -> bool {
    let ptr = (&*entry.header as *const GuestComHeader).cast::<*const usize>();
    ptr.read_unaligned() == entry.expected_vtbl
}

fn alloc_private_collection(items: Vec<SafeComRef>) -> Result<*mut c_void, HRESULT> {
    if items.len() > MAX_COLLECTION_ELEMENTS {
        return Err(E_OUTOFMEMORY);
    }
    let vtbl = collection_vtable();
    let header = Box::new(GuestComHeader { vtbl });
    let addr = (&*header as *const GuestComHeader) as usize;
    let state = Arc::new(Mutex::new(CollectionState::from_items(items)));
    let mut map = LIVE_COLLECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_LIVE_COLLECTIONS {
        drop(map);
        // Drain elements outside any global lock before dropping.
        let drained = std::mem::take(&mut *state.lock().unwrap_or_else(|e| e.into_inner()));
        drop(drained);
        return Err(E_OUTOFMEMORY);
    }
    map.insert(
        addr,
        CollectionEntry {
            header,
            expected_vtbl: vtbl,
            refs: 1,
            state,
        },
    );
    Ok(addr as *mut c_void)
}

unsafe fn lookup_collection_state(this: *mut c_void) -> Result<Arc<Mutex<CollectionState>>, HRESULT> {
    if this.is_null() {
        return Err(E_INVALIDARG);
    }
    let map = LIVE_COLLECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get(&(this as usize)) else {
        return Err(E_INVALIDARG);
    };
    if entry.refs == 0 || !header_intact(entry) {
        return Err(E_INVALIDARG);
    }
    Ok(Arc::clone(&entry.state))
}

// ============================================================================
// Checked Guest Memory & Safe COM Dispatch Helpers
// ============================================================================

#[inline]
fn readable<T>(ptr: *const T) -> bool {
    let addr = ptr as usize;
    let len = std::mem::size_of::<T>();
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn writable_guest<T>(ptr: *mut T) -> bool {
    let addr = ptr as usize;
    let len = std::mem::size_of::<T>();
    !ptr.is_null()
        && addr.checked_add(len).is_some()
        && inaccessible(addr, len, true).is_none()
        && !overlaps_own_com_header(addr, len)
}

#[inline]
unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if !readable(ptr) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

#[inline]
unsafe fn write_checked<T>(ptr: *mut T, value: T) -> Result<(), HRESULT> {
    if !writable_guest(ptr) {
        return Err(E_POINTER);
    }
    ptr.write_unaligned(value);
    Ok(())
}

unsafe fn safe_release_guest_com(ptr: *mut c_void) {
    if !ptr.is_null() {
        if let Ok(release_fn) = validated_com_method(ptr, 2) {
            let _ = crate::call_guest8(release_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

/// Validate `(guid_service, riid, ppv_objects)` guest pointers without writing
/// to `*ppv_objects` yet (preserving aliasing safety when `guid_service` or
/// `riid` overlaps `ppv_objects`).
pub(super) unsafe fn validate_service_args(
    guid_service: *const Guid,
    riid: *const Guid,
    ppv_objects: *mut *mut c_void,
) -> Result<(Guid, Guid), HRESULT> {
    if !writable_guest(ppv_objects) {
        return Err(E_POINTER);
    }
    let svc = read_guest_guid(guid_service)?;
    let iid = read_guest_guid(riid)?;
    Ok((svc, iid))
}

/// Safely zero an output interface pointer after validating guest writability.
pub(super) unsafe fn clear_out_checked(ppv: *mut *mut c_void) -> Result<(), HRESULT> {
    write_checked(ppv, null_mut())
}

// ============================================================================
// Private Pinned IMFCollection Implementation (slots 0..9)
// ============================================================================

unsafe extern "win64" fn coll_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(ppv) {
        return E_POINTER;
    }
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => {
            ppv.write_unaligned(null_mut());
            return hr;
        }
    };
    ppv.write_unaligned(null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut map = LIVE_COLLECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if entry.refs == 0 || !header_intact(entry) {
        return E_INVALIDARG;
    }
    if iid == IID_IUnknown || iid == IID_IMFCollection {
        let Some(next) = entry.refs.checked_add(1) else {
            return E_OUTOFMEMORY;
        };
        entry.refs = next;
        drop(map);
        ppv.write_unaligned(this);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn coll_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut map = LIVE_COLLECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return 0;
    };
    if entry.refs == 0 || !header_intact(entry) {
        return 0;
    }
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

unsafe extern "win64" fn coll_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let removed = {
        let mut map = LIVE_COLLECTIONS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return 0;
        };
        if entry.refs == 0 || !header_intact(entry) {
            return 0;
        }
        if entry.refs > 1 {
            entry.refs -= 1;
            return entry.refs;
        }
        entry.refs = 0;
        map.remove(&(this as usize))
    };
    if let Some(entry) = removed {
        let drained = {
            let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *st)
        };
        // Drop retained COM elements strictly outside all locks.
        drop(drained);
        drop(entry);
    }
    0
}

unsafe extern "win64" fn coll_get_element_count(this: *mut c_void, pc_elements: *mut u32) -> HRESULT {
    if !writable_guest(pc_elements) {
        return E_POINTER;
    }
    let state = match lookup_collection_state(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let count = state.lock().unwrap_or_else(|e| e.into_inner()).count;
    pc_elements.write_unaligned(count);
    S_OK
}

unsafe extern "win64" fn coll_get_element(
    this: *mut c_void,
    index: u32,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_unk) {
        return E_POINTER;
    }
    pp_unk.write_unaligned(null_mut());
    let state = match lookup_collection_state(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let item = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        match st.get(index) {
            Ok(v) => v,
            Err(hr) => return hr,
        }
    };
    let Some(item) = item else {
        return E_UNEXPECTED;
    };
    // Retain for caller strictly outside any lock.
    let retained = match SafeComRef::retain(item.as_ptr()) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if write_checked(pp_unk, retained.as_ptr()).is_err() {
        drop(retained);
        return E_POINTER;
    }
    let _ = retained.into_raw();
    S_OK
}

unsafe extern "win64" fn coll_add_element(this: *mut c_void, p_unk: *mut c_void) -> HRESULT {
    let state = match lookup_collection_state(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    // Retain element outside locks.
    let item = if p_unk.is_null() {
        None
    } else {
        match SafeComRef::retain(p_unk) {
            Ok(r) => Some(Arc::new(r)),
            Err(hr) => return hr,
        }
    };
    let res = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = st.count;
        st.insert(idx, item.clone())
    };
    // Drop local `item` ref (and any retained ref on failure) outside lock.
    drop(item);
    res.err().unwrap_or(S_OK)
}

unsafe extern "win64" fn coll_remove_element(
    this: *mut c_void,
    index: u32,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_unk) {
        return E_POINTER;
    }
    pp_unk.write_unaligned(null_mut());
    let state = match lookup_collection_state(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let removed = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        match st.remove(index) {
            Ok(v) => v,
            Err(hr) => return hr,
        }
    };
    let Some(item) = removed else {
        return S_OK;
    };
    // Transfer reference outside locks. If a concurrent reader still pins `Arc`,
    // AddRef a separate caller reference before dropping our `Arc`.
    match Arc::try_unwrap(item) {
        Ok(owned) => {
            if write_checked(pp_unk, owned.as_ptr()).is_err() {
                drop(owned);
                return E_POINTER;
            }
            let _ = owned.into_raw();
            S_OK
        }
        Err(shared) => {
            let retained = match SafeComRef::retain(shared.as_ptr()) {
                Ok(r) => r,
                Err(hr) => {
                    drop(shared);
                    return hr;
                }
            };
            drop(shared);
            if write_checked(pp_unk, retained.as_ptr()).is_err() {
                drop(retained);
                return E_POINTER;
            }
            let _ = retained.into_raw();
            S_OK
        }
    }
}

unsafe extern "win64" fn coll_insert_element_at(
    this: *mut c_void,
    index: u32,
    p_unk: *mut c_void,
) -> HRESULT {
    if index as usize >= MAX_COLLECTION_ELEMENTS {
        return E_OUTOFMEMORY;
    }
    let state = match lookup_collection_state(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let item = if p_unk.is_null() {
        None
    } else {
        match SafeComRef::retain(p_unk) {
            Ok(r) => Some(Arc::new(r)),
            Err(hr) => return hr,
        }
    };
    let res = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.insert(index, item.clone())
    };
    drop(item);
    res.err().unwrap_or(S_OK)
}

unsafe extern "win64" fn coll_remove_all(this: *mut c_void) -> HRESULT {
    let state = match lookup_collection_state(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let drained = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *st)
    };
    drop(drained);
    S_OK
}

fn collection_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            coll_qi as *const () as usize,
            coll_add_ref as *const () as usize,
            coll_release as *const () as usize,
            coll_get_element_count as *const () as usize,
            coll_get_element as *const () as usize,
            coll_add_element as *const () as usize,
            coll_remove_element as *const () as usize,
            coll_insert_element_at as *const () as usize,
            coll_remove_all as *const () as usize,
        ]
    })
}

// ============================================================================
// Exported mf.dll!MFGetMultipleServiceProviders
// ============================================================================

/// Retail x64 `mfcore.dll` `0x1801bbda0` (`10.0.22621.382`) / `0x1801893f0`
/// (`10.0.26100.9818`), forwarded from `mf.dll` ord `#82`:
/// `HRESULT WINAPI MFGetMultipleServiceProviders(IUnknown *punkObject, REFGUID guidService, REFIID riid, IMFCollection **ppvObjects)`.
pub unsafe extern "win64" fn MFGetMultipleServiceProviders(
    punk_object: *mut c_void,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv_objects: *mut *mut c_void,
) -> HRESULT {
    if punk_object.is_null() {
        return E_POINTER;
    }
    let Some(_call) = ServiceCall::enter() else {
        return E_UNEXPECTED;
    };
    let (svc, iid) = match validate_service_args(guid_service, riid, ppv_objects) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let qi_fn = match validated_com_method(punk_object, 0) {
        Ok(f) => f,
        Err(hr) => return hr,
    };

    // Invoke `punkObject->QueryInterface(&IID_IMFGetMultipleServiceProviders, &pMulti)` unlocked.
    let mut p_multi: *mut c_void = null_mut();
    let qi_hr = crate::call_guest8(
        qi_fn,
        punk_object as u64,
        (&IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS as *const Guid) as u64,
        (&mut p_multi as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;

    if qi_hr < 0 {
        // Retail `0x1801bbe2e` releases `pMulti` if a non-conforming QI left it non-null.
        if !p_multi.is_null() {
            safe_release_guest_com(p_multi);
        }
        return qi_hr;
    }
    if p_multi.is_null() {
        return E_POINTER;
    }

    // Slot 4 (+0x20): `IMFGetMultipleServiceProviders::GetMultipleServiceProviders`.
    let slot4 = match validated_com_method(p_multi, 4) {
        Ok(f) => f,
        Err(hr) => {
            safe_release_guest_com(p_multi);
            return hr;
        }
    };
    // Re-check output writability in case `QueryInterface` unmapped/protected `ppv_objects`.
    if !writable_guest(ppv_objects) {
        safe_release_guest_com(p_multi);
        return E_POINTER;
    }

    // Both the service callback and the final Release can revoke the caller's
    // output page. Keep the result private until both have returned.
    let mut result: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        slot4,
        p_multi as u64,
        (&svc as *const Guid) as u64,
        (&iid as *const Guid) as u64,
        std::ptr::addr_of_mut!(result) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;

    safe_release_guest_com(p_multi);
    if hr < 0 && !result.is_null() {
        safe_release_guest_com(result);
        result = null_mut();
    }
    if write_checked(ppv_objects, result).is_err() {
        if !result.is_null() {
            safe_release_guest_com(result);
        }
        return E_POINTER;
    }
    hr
}

// ============================================================================
// Live Consumer Multi-Provider Aggregators (CMediaSession / CSeqSource)
// ============================================================================

/// Bounded, validated copy of elements from a child `IMFCollection` into
/// `dest`, executing all guest COM callbacks strictly unlocked.
unsafe fn append_collection_elements(
    sub_coll: *mut c_void,
    dest: &mut Vec<SafeComRef>,
) -> Result<(), HRESULT> {
    let _coll_guard = SafeComRef::adopt(sub_coll)?;
    let get_count_fn = validated_com_method(sub_coll, 3)?;
    let mut count = 0u32;
    let hr = crate::call_guest8(
        get_count_fn,
        sub_coll as u64,
        (&mut count as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let count_usize = count as usize;
    if count_usize > MAX_COLLECTION_ELEMENTS
        || dest.len().saturating_add(count_usize) > MAX_COLLECTION_ELEMENTS
    {
        return Err(E_OUTOFMEMORY);
    }
    let mut batch = Vec::with_capacity(count_usize);
    for idx in 0..count {
        let get_elem_fn = validated_com_method(sub_coll, 4)?;
        let mut elem: *mut c_void = null_mut();
        let ehr = crate::call_guest8(
            get_elem_fn,
            sub_coll as u64,
            idx as u64,
            (&mut elem as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if ehr < 0 {
            if !elem.is_null() {
                safe_release_guest_com(elem);
            }
            return Err(ehr);
        }
        if !elem.is_null() {
            batch.push(SafeComRef::adopt(elem)?);
        }
    }
    dest.extend(batch);
    Ok(())
}

/// Aggregate service providers across a slice of subcomponent COM pointers
/// (e.g. `CSeqSource` segment sources or `CMediaSession` topology components).
/// Matches retail `CMediaSessionGetServiceImp::GetMultipleServiceProviders`
/// (`0x1801e80ea..0x1801e8284`) and `CSeqSource::InternalGetService`
/// (`0x1800497e2..0x180049920`):
/// - Tries `IID_IMFGetMultipleServiceProviders` (slot 4) on each component first.
/// - Falls back to `IID_IMFGetService` (slot 3) if the component does not expose
///   `IMFGetMultipleServiceProviders`.
/// - Returns a private pinned `IMFCollection` (`S_OK`) if at least one provider
///   was collected, or `MF_E_UNSUPPORTED_SERVICE` (or specific failure) with
///   `*ppv_objects = NULL` if empty.
/// - All guest COM calls and releases run strictly unlocked and bounded.
pub(super) unsafe fn collect_service_providers(
    providers: &[*mut c_void],
    guid_service: *const Guid,
    riid: *const Guid,
    ppv_objects: *mut *mut c_void,
) -> HRESULT {
    let (svc, iid) = match validate_service_args(guid_service, riid, ppv_objects) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    ppv_objects.write_unaligned(null_mut());

    // Deduplicate provider pointers and bound iteration count.
    let Some(_call) = ServiceCall::enter() else {
        return E_UNEXPECTED;
    };
    let mut unique: Vec<*mut c_void> = Vec::with_capacity(providers.len().min(MAX_PROVIDERS));
    for &p in providers {
        if p.is_null() {
            continue;
        }
        if !unique.contains(&p) {
            if unique.len() >= MAX_PROVIDERS {
                return E_OUTOFMEMORY;
            }
            unique.push(p);
        }
    }

    let mut collected: Vec<SafeComRef> = Vec::new();
    let mut first_specific_err: Option<HRESULT> = None;

    for provider in unique {
        let Ok(qi_fn) = validated_com_method(provider, 0) else {
            continue;
        };

        // 1. Prefer `IMFGetMultipleServiceProviders` (slot 4).
        let mut p_multi: *mut c_void = null_mut();
        let m_qi_hr = crate::call_guest8(
            qi_fn,
            provider as u64,
            (&IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS as *const Guid) as u64,
            (&mut p_multi as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;

        if m_qi_hr >= 0 && !p_multi.is_null() {
            let slot4 = validated_com_method(p_multi, 4);
            let mut sub_coll: *mut c_void = null_mut();
            let ghr = match slot4 {
                Ok(f) => crate::call_guest8(
                    f,
                    p_multi as u64,
                    (&svc as *const Guid) as u64,
                    (&iid as *const Guid) as u64,
                    (&mut sub_coll as *mut *mut c_void) as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                Err(e) => e,
            };
            safe_release_guest_com(p_multi);

            if ghr >= 0 && !sub_coll.is_null() {
                if let Err(ahr) = append_collection_elements(sub_coll, &mut collected) {
                    if ahr == E_OUTOFMEMORY {
                        drop(collected);
                        return E_OUTOFMEMORY;
                    }
                    if ahr != MF_E_UNSUPPORTED_SERVICE {
                        first_specific_err.get_or_insert(ahr);
                    }
                }
            } else {
                if !sub_coll.is_null() {
                    safe_release_guest_com(sub_coll);
                }
                if ghr < 0 && ghr != MF_E_UNSUPPORTED_SERVICE {
                    first_specific_err.get_or_insert(ghr);
                }
            }
            continue;
        }
        if !p_multi.is_null() {
            safe_release_guest_com(p_multi);
        }

        // 2. Fall back to `IMFGetService` (slot 3).
        let Ok(qi_fn) = validated_com_method(provider, 0) else {
            continue;
        };
        let mut p_single: *mut c_void = null_mut();
        let s_qi_hr = crate::call_guest8(
            qi_fn,
            provider as u64,
            (&IID_IMFGetService as *const Guid) as u64,
            (&mut p_single as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;

        if s_qi_hr >= 0 && !p_single.is_null() {
            let slot3 = validated_com_method(p_single, 3);
            let mut svc_obj: *mut c_void = null_mut();
            let ghr = match slot3 {
                Ok(f) => crate::call_guest8(
                    f,
                    p_single as u64,
                    (&svc as *const Guid) as u64,
                    (&iid as *const Guid) as u64,
                    (&mut svc_obj as *mut *mut c_void) as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                Err(e) => e,
            };
            safe_release_guest_com(p_single);

            if ghr >= 0 && !svc_obj.is_null() {
                if collected.len() >= MAX_COLLECTION_ELEMENTS {
                    safe_release_guest_com(svc_obj);
                    drop(collected);
                    return E_OUTOFMEMORY;
                }
                match SafeComRef::adopt(svc_obj) {
                    Ok(adopted) => collected.push(adopted),
                    Err(ahr) => {
                        first_specific_err.get_or_insert(ahr);
                    }
                }
            } else {
                if !svc_obj.is_null() {
                    safe_release_guest_com(svc_obj);
                }
                if ghr < 0 && ghr != MF_E_UNSUPPORTED_SERVICE {
                    first_specific_err.get_or_insert(ghr);
                }
            }
        } else if !p_single.is_null() {
            safe_release_guest_com(p_single);
        }
    }

    if collected.is_empty() {
        return first_specific_err.unwrap_or(MF_E_UNSUPPORTED_SERVICE);
    }

    if !writable_guest(ppv_objects) {
        drop(collected);
        return E_POINTER;
    }

    let coll_ptr = match alloc_private_collection(collected) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if write_checked(ppv_objects, coll_ptr).is_err() {
        let _ = coll_release(coll_ptr);
        return E_POINTER;
    }
    S_OK
}

/// The caller keeps the topology's provider snapshot alive throughout dispatch.
pub(super) unsafe fn collect_session_service_providers(
    pmp_server: Option<Arc<ComPtr>>,
    providers: &[*mut c_void],
    guid_service: *const Guid,
    riid: *const Guid,
    ppv_objects: *mut *mut c_void,
) -> HRESULT {
    let (svc, iid) = match validate_service_args(guid_service, riid, ppv_objects) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    ppv_objects.write_unaligned(null_mut());

    if svc == MF_PMP_SERVER_CONTEXT {
        let Some(srv) = pmp_server else {
            return MF_E_UNSUPPORTED_SERVICE;
        };
        let qi_fn = match validated_com_method(srv.as_ptr(), 0) {
            Ok(f) => f,
            Err(hr) => return hr,
        };
        let mut obj: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            qi_fn,
            srv.as_ptr() as u64,
            (&iid as *const Guid) as u64,
            (&mut obj as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            if !obj.is_null() {
                safe_release_guest_com(obj);
            }
            return hr;
        }
        let adopted = match SafeComRef::adopt(obj) {
            Ok(a) => a,
            Err(ehr) => return ehr,
        };
        let coll_ptr = match alloc_private_collection(vec![adopted]) {
            Ok(p) => p,
            Err(ehr) => return ehr,
        };
        if write_checked(ppv_objects, coll_ptr).is_err() {
            let _ = coll_release(coll_ptr);
            return E_POINTER;
        }
        return S_OK;
    }

    collect_service_providers(providers, &svc, &iid, ppv_objects)
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw,
        register_vtable,
    };
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS,
        PAGE_READONLY,
    };
    use crate::misc::evr::{IID_IMFVideoDisplayControl, MR_VIDEO_RENDER_SERVICE};
    use crate::misc::mf::pmp::{
        IID_IMFPMPServer, MFPMPSESSION_IN_PROCESS, MF_SESSION_SERVER_CONTEXT,
    };
    use crate::misc::mf::tests::TestPlatform;
    use crate::misc::mf::{
        receive_com, MFCreateMediaSession, MFCreatePMPMediaSession, MFCreatePMPServer,
        MFCreateSAMIByteStreamPlugin, MFCreateSequencerSource, MFCreateTopology,
        MFCreateTopologyNode, MFCreateVideoRenderer, IID_IMFMediaSink, IID_IMFMediaSource,
        MFSESSION_SETTOPOLOGY_IMMEDIATE, MF_TOPOLOGY_OUTPUT_NODE, MF_TOPOLOGY_SOURCESTREAM_NODE,
        MF_TOPONODE_PRESENTATION_DESCRIPTOR, MF_TOPONODE_SOURCE, MF_TOPONODE_STREAM_DESCRIPTOR,
    };
    use crate::misc::mfasfsrcsnk::IID_IMFByteStreamHandler;
    use crate::misc::mfplat::{
        IID_IMFAttributes, MFCreateAttributes, MFCreateCollection, MFCreateMFByteStreamOnStream,
        MF_E_SHUTDOWN,
    };
    use crate::misc::ole32::CreateStreamOnHGlobal;
    use crate::types::E_NOTIMPL;
    use std::ptr::null;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    const SVC_CUSTOM: Guid = guid("b4e2a101-1182-4a90-8c3e-1234567890ab");
    const SVC_OTHER: Guid = guid("b4e2a102-1182-4a90-8c3e-1234567890ab");
    const IID_CUSTOM_IFACE: Guid = guid("c5f3b201-1182-4a90-8c3e-abcdef012345");
    const MF_SAMI_SERVICE: Guid = guid("49a89ae7-b4d9-4ef2-aa5c-f65a3e05ae4e");
    const IID_IMF_SAMI_STYLE: Guid = guid("a7e025dd-5303-4a62-89d6-e747e1efac73");

    // --- Minimal test COM leaf object (IUnknown only) ---

    #[repr(C)]
    struct LeafObj {
        vtbl: *const usize,
        refs: AtomicU32,
        tag: u32,
        dropped_counter: *const AtomicU32,
    }

    unsafe extern "win64" fn leaf_qi(
        this: *mut LeafObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_CUSTOM_IFACE {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn leaf_add_ref(this: *mut LeafObj) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn leaf_release(this: *mut LeafObj) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let counter = (*this).dropped_counter;
            drop(Box::from_raw(this));
            if !counter.is_null() {
                (*counter).fetch_add(1, Ordering::AcqRel);
            }
            0
        } else {
            prev - 1
        }
    }

    fn leaf_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                leaf_qi as *const () as usize,
                leaf_add_ref as *const () as usize,
                leaf_release as *const () as usize,
            ]
        })
    }

    fn new_leaf(tag: u32, dropped_counter: *const AtomicU32) -> *mut c_void {
        Box::into_raw(Box::new(LeafObj {
            vtbl: leaf_vtable(),
            refs: AtomicU32::new(1),
            tag,
            dropped_counter,
        }))
        .cast()
    }

    // --- Test IMFGetService-only object (4 slots, NO IMFGetMultipleServiceProviders) ---

    #[repr(C)]
    struct SingleServiceObj {
        vtbl: *const usize,
        refs: AtomicU32,
        get_service_calls: AtomicU32,
        leaf: *mut c_void,
    }

    unsafe extern "win64" fn single_qi(
        this: *mut SingleServiceObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IMFGetService {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn single_add_ref(this: *mut SingleServiceObj) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn single_release(this: *mut SingleServiceObj) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let leaf = (*this).leaf;
            drop(Box::from_raw(this));
            if !leaf.is_null() {
                com_call_release(leaf);
            }
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn single_get_service(
        this: *mut SingleServiceObj,
        svc: *const Guid,
        iid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        (*this).get_service_calls.fetch_add(1, Ordering::AcqRel);
        if ppv.is_null() || svc.is_null() || iid.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if svc.read_unaligned() != SVC_CUSTOM {
            return MF_E_UNSUPPORTED_SERVICE;
        }
        com_call_qi((*this).leaf, iid, ppv)
    }

    fn single_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                single_qi as *const () as usize,
                single_add_ref as *const () as usize,
                single_release as *const () as usize,
                single_get_service as *const () as usize,
            ]
        })
    }

    // --- Test IMFGetMultipleServiceProviders object (5 slots) ---

    #[repr(C)]
    struct MultiServiceObj {
        vtbl: *const usize,
        refs: AtomicU32,
        multi_calls: AtomicU32,
        last_svc: Mutex<Option<Guid>>,
        last_iid: Mutex<Option<Guid>>,
        leaves: Vec<*mut c_void>,
        reenter_target: *mut c_void,
        force_hr: HRESULT,
    }

    unsafe extern "win64" fn multi_qi(
        this: *mut MultiServiceObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown
            || iid == IID_IMFGetService
            || iid == IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS
        {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn multi_add_ref(this: *mut MultiServiceObj) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn multi_release(this: *mut MultiServiceObj) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let boxed = Box::from_raw(this);
            for leaf in boxed.leaves {
                com_call_release(leaf);
            }
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn multi_get_service(
        this: *mut MultiServiceObj,
        svc: *const Guid,
        iid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || svc.is_null() || iid.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if svc.read_unaligned() != SVC_CUSTOM {
            return MF_E_UNSUPPORTED_SERVICE;
        }
        match (*this).leaves.first() {
            Some(&leaf) => com_call_qi(leaf, iid, ppv),
            None => MF_E_UNSUPPORTED_SERVICE,
        }
    }

    unsafe extern "win64" fn multi_get_multiple(
        this: *mut MultiServiceObj,
        svc: *const Guid,
        iid: *const Guid,
        ppv_objects: *mut *mut c_void,
    ) -> HRESULT {
        (*this).multi_calls.fetch_add(1, Ordering::AcqRel);
        if ppv_objects.is_null() || svc.is_null() || iid.is_null() {
            return E_POINTER;
        }
        let s = svc.read_unaligned();
        let i = iid.read_unaligned();
        *(*this).last_svc.lock().unwrap() = Some(s);
        *(*this).last_iid.lock().unwrap() = Some(i);
        ppv_objects.write_unaligned(null_mut());

        if (*this).force_hr < 0 {
            return (*this).force_hr;
        }
        if !(*this).reenter_target.is_null() {
            let mut nested: *mut c_void = null_mut();
            let nhr = MFGetMultipleServiceProviders((*this).reenter_target, &s, &i, &mut nested);
            if nhr < 0 {
                return nhr;
            }
            ppv_objects.write_unaligned(nested);
            return S_OK;
        }
        if s != SVC_CUSTOM {
            return MF_E_UNSUPPORTED_SERVICE;
        }
        let mut coll: *mut c_void = null_mut();
        let chr = MFCreateCollection(&mut coll);
        if chr < 0 {
            return chr;
        }
        let mut added = 0u32;
        for &leaf in &(*this).leaves {
            let mut out: *mut c_void = null_mut();
            if com_call_qi(leaf, &i, &mut out) == S_OK && !out.is_null() {
                let ahr = com_call_slot(coll, 5, out as u64, 0, 0);
                com_call_release(out);
                if ahr < 0 {
                    com_call_release(coll);
                    return ahr;
                }
                added += 1;
            }
        }
        if added == 0 {
            com_call_release(coll);
            return E_NOINTERFACE;
        }
        ppv_objects.write_unaligned(coll);
        S_OK
    }

    fn multi_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                multi_qi as *const () as usize,
                multi_add_ref as *const () as usize,
                multi_release as *const () as usize,
                multi_get_service as *const () as usize,
                multi_get_multiple as *const () as usize,
            ]
        })
    }

    // --- Malformed / hostile test COM objects ---

    #[repr(C)]
    struct BuggyQiObj {
        vtbl: *const usize,
        refs: AtomicU32,
        mode: u32, // 0 = fail QI but still write non-null; 1 = S_OK + NULL; 2 = S_OK + NULL slot 4
        null_slot4_vtbl: *const usize,
    }

    unsafe extern "win64" fn buggy_qi(
        this: *mut BuggyQiObj,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        match (*this).mode {
            0 => {
                // Non-conforming COM object returns E_NOINTERFACE while writing non-null `ppv`.
                (*this).refs.fetch_add(1, Ordering::AcqRel);
                ppv.write_unaligned(this.cast());
                E_NOINTERFACE
            }
            1 => {
                ppv.write_unaligned(null_mut());
                S_OK
            }
            _ => {
                let child = Box::into_raw(Box::new(BuggyQiObj {
                    vtbl: (*this).null_slot4_vtbl,
                    refs: AtomicU32::new(1),
                    mode: 2,
                    null_slot4_vtbl: (*this).null_slot4_vtbl,
                }));
                ppv.write_unaligned(child.cast());
                S_OK
            }
        }
    }

    unsafe extern "win64" fn buggy_add_ref(this: *mut BuggyQiObj) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn buggy_release(this: *mut BuggyQiObj) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    #[repr(C)]
    struct HostileHugeColl {
        vtbl: *const usize,
        refs: AtomicU32,
    }

    unsafe extern "win64" fn huge_qi(
        this: *mut HostileHugeColl,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown
            || iid == IID_IMFCollection
            || iid == IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS
        {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn huge_add_ref(this: *mut HostileHugeColl) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn huge_release(this: *mut HostileHugeColl) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn huge_get_count(_this: *mut HostileHugeColl, out: *mut u32) -> HRESULT {
        out.write_unaligned(0x0010_0000);
        S_OK
    }

    unsafe extern "win64" fn huge_get_multi(
        this: *mut HostileHugeColl,
        _svc: *const Guid,
        _iid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        ppv.write_unaligned(this.cast());
        S_OK
    }

    // --- Helper to create a real SAMI source in-memory via MFCreateSAMIByteStreamPlugin ---

    #[repr(C)]
    struct AsyncCapture {
        vtbl: *const usize,
        refs: AtomicU32,
        tx: Mutex<Option<mpsc::Sender<ComPtr>>>,
    }

    unsafe extern "win64" fn ac_qi(
        this: *mut AsyncCapture,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == crate::misc::mfplat::IID_IMFAsyncCallback {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn ac_add_ref(this: *mut AsyncCapture) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn ac_release(this: *mut AsyncCapture) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn ac_get_params(
        _this: *mut AsyncCapture,
        flags: *mut u32,
        queue: *mut u32,
    ) -> HRESULT {
        if !flags.is_null() {
            flags.write_unaligned(0);
        }
        if !queue.is_null() {
            queue.write_unaligned(0);
        }
        S_OK
    }

    unsafe extern "win64" fn ac_invoke(this: *mut AsyncCapture, res: *mut c_void) -> HRESULT {
        if let Some(tx) = (*this).tx.lock().unwrap().take() {
            if let Some(p) = ComPtr::retain(res) {
                let _ = tx.send(p);
            }
        }
        S_OK
    }

    unsafe fn create_live_sami_source(tag: &str) -> ComPtr {
        static AC_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let ac_vtbl = register_vtable_once(&AC_VTBL, || {
            [
                ac_qi as *const () as usize,
                ac_add_ref as *const () as usize,
                ac_release as *const () as usize,
                ac_get_params as *const () as usize,
                ac_invoke as *const () as usize,
            ]
        });
        let doc = format!(
            "<SAMI><HEAD><STYLE TYPE=\"text/css\">.ENUSCC {{ Name: {tag}; lang: en-US; }}</STYLE></HEAD>\
             <BODY><SYNC Start=1000><P Class=ENUSCC>{tag}</P></SYNC></BODY></SAMI>"
        );
        let mem = receive_com(|p| CreateStreamOnHGlobal(null_mut(), 1, p)).unwrap();
        let bs = receive_com(|p| MFCreateMFByteStreamOnStream(mem.as_ptr(), p)).unwrap();
        let mut written = 0u32;
        assert_eq!(
            com_call_slot(
                bs.as_ptr(),
                12, // IMFByteStream::Write
                doc.as_ptr() as u64,
                doc.len() as u64,
                (&mut written as *mut u32) as u64,
            ),
            S_OK
        );
        assert_eq!(
            com_call_slot(bs.as_ptr(), 7, 0, 0, 0), // SetCurrentPosition(0)
            S_OK
        );
        let plugin =
            receive_com(|p| MFCreateSAMIByteStreamPlugin(&IID_IMFByteStreamHandler, p)).unwrap();
        let (tx, rx) = mpsc::channel();
        let cb = ComPtr::from_raw(
            Box::into_raw(Box::new(AsyncCapture {
                vtbl: ac_vtbl,
                refs: AtomicU32::new(1),
                tx: Mutex::new(Some(tx)),
            }))
            .cast(),
        )
        .unwrap();
        let mut cookie: *mut c_void = null_mut();
        assert_eq!(
            com_call_slot_raw(
                plugin.as_ptr(),
                3, // BeginCreateObject
                &[
                    bs.as_usize() as u64,
                    0,
                    1, // MF_RESOLUTION_MEDIASOURCE
                    0,
                    (&mut cookie as *mut *mut c_void) as u64,
                    cb.as_usize() as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT,
            S_OK
        );
        let _cookie = ComPtr::from_raw(cookie).unwrap();
        let async_res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut obj_type = 99u32;
        let mut src_raw: *mut c_void = null_mut();
        assert_eq!(
            com_call_slot(
                plugin.as_ptr(),
                4, // EndCreateObject
                async_res.as_usize() as u64,
                (&mut obj_type as *mut u32) as u64,
                (&mut src_raw as *mut *mut c_void) as u64,
            ),
            S_OK
        );
        assert_eq!(obj_type, 0);
        ComPtr::from_raw(src_raw).unwrap()
    }

    #[test]
    fn export_dispatch_negative_and_positive_abi() {
        unsafe {
            assert!(crate::lookup("mf.dll", "MFGetMultipleServiceProviders").is_some());

            let noaccess = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
            let ro_page = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READONLY);
            assert!(!noaccess.is_null() && !ro_page.is_null());

            let dropped = AtomicU32::new(0);
            let leaf1 = new_leaf(1, &dropped);
            let leaf2 = new_leaf(2, &dropped);

            // Null and invalid guest memory checks (sentinel untouched on error).
            let sentinel = 0xDEAD_BEEFusize as *mut c_void;
            let mut out = sentinel;
            assert_eq!(
                MFGetMultipleServiceProviders(null_mut(), &SVC_CUSTOM, &IID_CUSTOM_IFACE, &mut out),
                E_POINTER
            );
            assert_eq!(out, sentinel);
            assert_eq!(
                MFGetMultipleServiceProviders(leaf1, &SVC_CUSTOM, &IID_CUSTOM_IFACE, null_mut()),
                E_POINTER
            );
            assert_eq!(
                MFGetMultipleServiceProviders(leaf1, null(), &IID_CUSTOM_IFACE, &mut out),
                E_POINTER
            );
            assert_eq!(
                MFGetMultipleServiceProviders(leaf1, &SVC_CUSTOM, null(), &mut out),
                E_POINTER
            );
            assert_eq!(
                MFGetMultipleServiceProviders(noaccess, &SVC_CUSTOM, &IID_CUSTOM_IFACE, &mut out),
                E_POINTER
            );
            assert_eq!(
                MFGetMultipleServiceProviders(
                    leaf1,
                    noaccess.cast(),
                    &IID_CUSTOM_IFACE,
                    &mut out
                ),
                E_POINTER
            );
            assert_eq!(
                MFGetMultipleServiceProviders(
                    leaf1,
                    &SVC_CUSTOM,
                    noaccess.cast(),
                    &mut out
                ),
                E_POINTER
            );
            assert_eq!(
                MFGetMultipleServiceProviders(leaf1, &SVC_CUSTOM, &IID_CUSTOM_IFACE, ro_page.cast()),
                E_POINTER
            );

            // Non-executable vtable rejected safely without jumping to data.
            let bad_vtbl = [ro_page as usize; 5];
            let mut bad_obj = bad_vtbl.as_ptr();
            assert_eq!(
                MFGetMultipleServiceProviders(
                    (&mut bad_obj as *mut *const usize).cast(),
                    &SVC_CUSTOM,
                    &IID_CUSTOM_IFACE,
                    &mut out,
                ),
                E_POINTER
            );

            // Plain IUnknown and IMFGetService-only objects return E_NOINTERFACE directly
            // without calling IMFGetService::GetService or clobbering `*ppvObjects`.
            assert_eq!(
                MFGetMultipleServiceProviders(leaf1, &SVC_CUSTOM, &IID_CUSTOM_IFACE, &mut out),
                E_NOINTERFACE
            );
            assert_eq!(out, sentinel);

            com_call_add_ref(leaf1);
            let single = Box::into_raw(Box::new(SingleServiceObj {
                vtbl: single_vtable(),
                refs: AtomicU32::new(1),
                get_service_calls: AtomicU32::new(0),
                leaf: leaf1,
            }));
            assert_eq!(
                MFGetMultipleServiceProviders(single.cast(), &SVC_CUSTOM, &IID_CUSTOM_IFACE, &mut out),
                E_NOINTERFACE
            );
            assert_eq!(out, sentinel);
            assert_eq!((*single).get_service_calls.load(Ordering::Acquire), 0);
            assert_eq!(com_call_release(single.cast()), 0);

            // Buggy QI cases:
            // (a) QI fails with E_NOINTERFACE yet writes non-null out pointer -> released cleanly.
            // (b) QI returns S_OK + NULL -> E_POINTER.
            // (c) QI returns interface with NULL slot 4 -> released cleanly, E_NOTIMPL.
            let buggy_vtbl = register_vtable([
                buggy_qi as *const () as usize,
                buggy_add_ref as *const () as usize,
                buggy_release as *const () as usize,
                0,
                0,
            ]);
            for (mode, expected_hr) in [(0u32, E_NOINTERFACE), (1u32, E_POINTER), (2u32, E_NOTIMPL)] {
                let obj = Box::into_raw(Box::new(BuggyQiObj {
                    vtbl: buggy_vtbl.as_ptr(),
                    refs: AtomicU32::new(1),
                    mode,
                    null_slot4_vtbl: buggy_vtbl.as_ptr(),
                }));
                assert_eq!(
                    MFGetMultipleServiceProviders(obj.cast(), &SVC_CUSTOM, &IID_CUSTOM_IFACE, &mut out),
                    expected_hr
                );
                assert_eq!((*obj).refs.load(Ordering::Acquire), 1);
                assert_eq!(com_call_release(obj.cast()), 0);
            }

            // Positive multi-provider dispatch + unaligned/aliased pointers + reentrancy.
            com_call_add_ref(leaf1);
            com_call_add_ref(leaf2);
            let multi = Box::into_raw(Box::new(MultiServiceObj {
                vtbl: multi_vtable(),
                refs: AtomicU32::new(1),
                multi_calls: AtomicU32::new(0),
                last_svc: Mutex::new(None),
                last_iid: Mutex::new(None),
                leaves: vec![leaf1, leaf2],
                reenter_target: null_mut(),
                force_hr: S_OK,
            }));

            // Unaligned guidService, riid, and ppvObjects with guard bytes.
            let mut svc_buf = [0xAAu8; 18];
            svc_buf[1..17].copy_from_slice(&SVC_CUSTOM.to_bytes());
            let mut iid_buf = [0xBBu8; 18];
            iid_buf[1..17].copy_from_slice(&IID_CUSTOM_IFACE.to_bytes());
            let mut out_buf = [0x55u8; 10];
            assert_eq!(
                MFGetMultipleServiceProviders(
                    multi.cast(),
                    svc_buf.as_ptr().add(1).cast(),
                    iid_buf.as_ptr().add(1).cast(),
                    out_buf.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!((out_buf[0], out_buf[9]), (0x55, 0x55));
            let coll = out_buf.as_ptr().add(1).cast::<*mut c_void>().read_unaligned();
            assert!(!coll.is_null());
            assert_eq!(*(*multi).last_svc.lock().unwrap(), Some(SVC_CUSTOM));
            assert_eq!(*(*multi).last_iid.lock().unwrap(), Some(IID_CUSTOM_IFACE));
            assert_eq!((*multi).refs.load(Ordering::Acquire), 1);

            let mut count = 0u32;
            assert_eq!(
                com_call_slot(coll, 3, (&mut count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 2);
            let mut e0: *mut c_void = null_mut();
            let mut e1: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(coll, 4, 0, (&mut e0 as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(coll, 4, 1, (&mut e1 as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert_eq!((*e0.cast::<LeafObj>()).tag, 1);
            assert_eq!((*e1.cast::<LeafObj>()).tag, 2);
            com_call_release(e0);
            com_call_release(e1);
            com_call_release(coll);

            // Aliasing: guidService == ppvObjects.
            let mut alias_buf = SVC_CUSTOM.to_bytes();
            assert_eq!(
                MFGetMultipleServiceProviders(
                    multi.cast(),
                    alias_buf.as_ptr().cast(),
                    &IID_CUSTOM_IFACE,
                    alias_buf.as_mut_ptr().cast(),
                ),
                S_OK
            );
            let aliased_coll = alias_buf.as_ptr().cast::<*mut c_void>().read_unaligned();
            assert!(!aliased_coll.is_null());
            com_call_release(aliased_coll);

            // Reentrant nested MFGetMultipleServiceProviders call proves callbacks run unlocked.
            let reenter_outer = Box::into_raw(Box::new(MultiServiceObj {
                vtbl: multi_vtable(),
                refs: AtomicU32::new(1),
                multi_calls: AtomicU32::new(0),
                last_svc: Mutex::new(None),
                last_iid: Mutex::new(None),
                leaves: Vec::new(),
                reenter_target: multi.cast(),
                force_hr: S_OK,
            }));
            let mut nested_coll: *mut c_void = null_mut();
            assert_eq!(
                MFGetMultipleServiceProviders(
                    reenter_outer.cast(),
                    &SVC_CUSTOM,
                    &IID_CUSTOM_IFACE,
                    &mut nested_coll,
                ),
                S_OK
            );
            assert!(!nested_coll.is_null());
            com_call_release(nested_coll);
            // A cycle must unwind the QI references and leave this thread
            // usable by the following, independent service lookup.
            (*reenter_outer).reenter_target = reenter_outer.cast();
            nested_coll = null_mut();
            assert_eq!(
                MFGetMultipleServiceProviders(
                    reenter_outer.cast(),
                    &SVC_CUSTOM,
                    &IID_CUSTOM_IFACE,
                    &mut nested_coll,
                ),
                E_UNEXPECTED
            );
            assert!(nested_coll.is_null());
            assert_eq!((*reenter_outer).refs.load(Ordering::Acquire), 1);
            assert_eq!(com_call_release(reenter_outer.cast()), 0);

            // Error propagation from slot 4 preserves refcount balance.
            assert_eq!(
                MFGetMultipleServiceProviders(multi.cast(), &SVC_OTHER, &IID_CUSTOM_IFACE, &mut out),
                MF_E_UNSUPPORTED_SERVICE
            );
            assert!(out.is_null());
            assert_eq!((*multi).refs.load(Ordering::Acquire), 1);

            assert_eq!(com_call_release(multi.cast()), 0);
            assert_eq!(com_call_release(leaf1), 0);
            assert_eq!(com_call_release(leaf2), 0);
            assert_eq!(dropped.load(Ordering::Acquire), 2);

            assert_ne!(VirtualFree(noaccess, 0, MEM_RELEASE), 0);
            assert_ne!(VirtualFree(ro_page, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn private_pinned_collection_identity_bounds_and_safety() {
        unsafe {
            let dropped = AtomicU32::new(0);
            let leaf1 = new_leaf(10, &dropped);
            let leaf2 = new_leaf(20, &dropped);

            let coll = alloc_private_collection(vec![SafeComRef::adopt(leaf1).unwrap()]).unwrap();

            // Canonical pinned COM identity across IUnknown and IMFCollection.
            let mut unk: *mut c_void = null_mut();
            let mut icoll: *mut c_void = null_mut();
            assert_eq!(com_call_qi(coll, &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(com_call_qi(coll, &IID_IMFCollection, &mut icoll), S_OK);
            assert_eq!(unk, coll);
            assert_eq!(icoll, coll);
            let mut bad: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(com_call_qi(coll, &IID_CUSTOM_IFACE, &mut bad), E_NOINTERFACE);
            assert!(bad.is_null());

            // Output pointer overlapping the collection's own 8-byte header is rejected.
            assert_eq!(
                com_call_slot(coll, 3, coll as u64, 0, 0),
                E_POINTER
            );
            assert_eq!(
                com_call_slot(coll, 4, 0, coll as u64, 0),
                E_POINTER
            );

            // Sparse InsertElementAt + GetElement + RemoveElement + RemoveAllElements.
            assert_eq!(com_call_slot(coll, 7, 2, leaf2 as u64, 0), S_OK);
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(coll, 3, (&mut count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 3);
            let mut gap: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                com_call_slot(coll, 4, 1, (&mut gap as *mut *mut c_void) as u64, 0),
                E_UNEXPECTED
            );
            assert!(gap.is_null());
            assert_eq!(
                com_call_slot(coll, 4, 99, (&mut gap as *mut *mut c_void) as u64, 0),
                E_INVALIDARG
            );
            // Bounded capacity check.
            assert_eq!(
                com_call_slot(coll, 7, MAX_COLLECTION_ELEMENTS as u64, leaf2 as u64, 0),
                E_OUTOFMEMORY
            );
            let mut removed: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(coll, 6, 2, (&mut removed as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert_eq!(removed, leaf2);
            com_call_release(removed);
            assert_eq!(com_call_slot(coll, 8, 0, 0, 0), S_OK);

            // Release all refs -> leaf1 dropped, leaf2 dropped after final release.
            assert_eq!(com_call_release(icoll), 2);
            assert_eq!(com_call_release(unk), 1);
            assert_eq!(com_call_release(coll), 0);
            assert_eq!(com_call_release(leaf2), 0);
            assert_eq!(dropped.load(Ordering::Acquire), 2);

            // Forged / use-after-release `this` pointer is rejected safely.
            let mut forged_hdr = GuestComHeader {
                vtbl: collection_vtable(),
            };
            let forged = (&mut forged_hdr as *mut GuestComHeader).cast::<c_void>();
            assert_eq!(coll_add_ref(forged), 0);
            assert_eq!(coll_release(forged), 0);
            assert_eq!(coll_get_element_count(forged, &mut count), E_INVALIDARG);
            assert_eq!(coll_get_element_count(coll, &mut count), E_INVALIDARG);
        }
    }

    #[test]
    fn aggregator_merges_multi_and_single_and_bounds_hostile_collections() {
        unsafe {
            let dropped = AtomicU32::new(0);
            let l1 = new_leaf(1, &dropped);
            let l2 = new_leaf(2, &dropped);
            let l3 = new_leaf(3, &dropped);

            com_call_add_ref(l1);
            com_call_add_ref(l2);
            let multi = Box::into_raw(Box::new(MultiServiceObj {
                vtbl: multi_vtable(),
                refs: AtomicU32::new(1),
                multi_calls: AtomicU32::new(0),
                last_svc: Mutex::new(None),
                last_iid: Mutex::new(None),
                leaves: vec![l1, l2],
                reenter_target: null_mut(),
                force_hr: S_OK,
            }));
            com_call_add_ref(l3);
            let single = Box::into_raw(Box::new(SingleServiceObj {
                vtbl: single_vtable(),
                refs: AtomicU32::new(1),
                get_service_calls: AtomicU32::new(0),
                leaf: l3,
            }));

            let mut coll: *mut c_void = null_mut();
            assert_eq!(
                collect_service_providers(
                    &[multi.cast(), single.cast(), multi.cast()],
                    &SVC_CUSTOM,
                    &IID_CUSTOM_IFACE,
                    &mut coll,
                ),
                S_OK
            );
            assert!(!coll.is_null());
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(coll, 3, (&mut count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 3);
            for (idx, expected_tag) in [(0u32, 1u32), (1, 2), (2, 3)] {
                let mut elem: *mut c_void = null_mut();
                assert_eq!(
                    com_call_slot(coll, 4, idx as u64, (&mut elem as *mut *mut c_void) as u64, 0),
                    S_OK
                );
                assert_eq!((*elem.cast::<LeafObj>()).tag, expected_tag);
                com_call_release(elem);
            }
            com_call_release(coll);

            // An oversized list must not return a silently truncated result.
            let providers: Vec<_> = (0..=MAX_PROVIDERS)
                .map(|tag| new_leaf(tag as u32, std::ptr::null()))
                .collect();
            assert_eq!(
                collect_service_providers(&providers, &SVC_CUSTOM, &IID_CUSTOM_IFACE, &mut coll),
                E_OUTOFMEMORY
            );
            assert!(coll.is_null());
            for provider in providers {
                assert_eq!(com_call_release(provider), 0);
            }

            // Hostile sub-collection claiming 0x100000 elements is bounded with E_OUTOFMEMORY.
            let huge_vtbl = register_vtable([
                huge_qi as *const () as usize,
                huge_add_ref as *const () as usize,
                huge_release as *const () as usize,
                huge_get_count as *const () as usize,
                huge_get_multi as *const () as usize,
            ]);
            let huge = Box::into_raw(Box::new(HostileHugeColl {
                vtbl: huge_vtbl.as_ptr(),
                refs: AtomicU32::new(1),
            }));
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                collect_service_providers(&[huge.cast()], &SVC_CUSTOM, &IID_CUSTOM_IFACE, &mut out),
                E_OUTOFMEMORY
            );
            assert!(out.is_null());
            assert_eq!(com_call_release(huge.cast()), 0);

            assert_eq!(com_call_release(multi.cast()), 0);
            assert_eq!(com_call_release(single.cast()), 0);
            assert_eq!(com_call_release(l1), 0);
            assert_eq!(com_call_release(l2), 0);
            assert_eq!(com_call_release(l3), 0);
            assert_eq!(dropped.load(Ordering::Acquire), 3);
        }
    }

    #[test]
    fn live_pmp_session_media_session_and_sequencer_consumers() {
        let _platform = TestPlatform::start();
        unsafe {
            // 1. Live PMP session (MFCreatePMPMediaSession).
            let srv = receive_com(|p| MFCreatePMPServer(MFPMPSESSION_IN_PROCESS, p)).unwrap();
            let cfg = receive_com(|p| MFCreateAttributes(p, 1)).unwrap();
            assert_eq!(
                com_call_slot(
                    cfg.as_ptr(),
                    27, // IMFAttributes::SetUnknown
                    (&MF_SESSION_SERVER_CONTEXT as *const Guid) as u64,
                    srv.as_usize() as u64,
                    0,
                ),
                S_OK
            );
            let mut pmp_sess_raw: *mut c_void = null_mut();
            let mut enabler: *mut c_void = null_mut();
            assert_eq!(
                MFCreatePMPMediaSession(
                    MFPMPSESSION_IN_PROCESS,
                    cfg.as_ptr(),
                    &mut pmp_sess_raw,
                    &mut enabler,
                ),
                S_OK
            );
            let pmp_sess = ComPtr::from_raw(pmp_sess_raw).unwrap();
            assert!(enabler.is_null());

            // Canonical COM identity across IUnknown, IMFGetService, IMFGetMultipleServiceProviders.
            let pmp_unk = pmp_sess.query_interface(&IID_IUnknown).unwrap();
            let pmp_gs = pmp_sess.query_interface(&IID_IMFGetService).unwrap();
            let pmp_gm = pmp_sess
                .query_interface(&IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS)
                .unwrap();
            assert_eq!(pmp_gs.query_interface(&IID_IUnknown).unwrap().as_ptr(), pmp_unk.as_ptr());
            assert_eq!(pmp_gm.query_interface(&IID_IUnknown).unwrap().as_ptr(), pmp_unk.as_ptr());

            let mut coll_raw: *mut c_void = null_mut();
            assert_eq!(
                MFGetMultipleServiceProviders(
                    pmp_sess.as_ptr(),
                    &MF_PMP_SERVER_CONTEXT,
                    &IID_IMFPMPServer,
                    &mut coll_raw,
                ),
                S_OK
            );
            let coll = ComPtr::from_raw(coll_raw).unwrap();
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(coll.as_ptr(), 3, (&mut count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 1);
            let mut got_srv: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    coll.as_ptr(),
                    4,
                    0,
                    (&mut got_srv as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(got_srv, srv.as_ptr());
            com_call_release(got_srv);

            // Wrong IID on MF_PMP_SERVER_CONTEXT -> E_NOINTERFACE; unknown service -> MF_E_UNSUPPORTED_SERVICE.
            let mut bad_coll: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                MFGetMultipleServiceProviders(
                    pmp_sess.as_ptr(),
                    &MF_PMP_SERVER_CONTEXT,
                    &IID_IMFAttributes,
                    &mut bad_coll,
                ),
                E_NOINTERFACE
            );
            assert!(bad_coll.is_null());
            assert_eq!(
                MFGetMultipleServiceProviders(
                    pmp_sess.as_ptr(),
                    &SVC_OTHER,
                    &IID_IMFPMPServer,
                    &mut bad_coll,
                ),
                MF_E_UNSUPPORTED_SERVICE
            );
            assert!(bad_coll.is_null());

            // Shutdown -> MF_E_SHUTDOWN.
            assert_eq!(com_call_slot(pmp_sess.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(
                MFGetMultipleServiceProviders(
                    pmp_sess.as_ptr(),
                    &MF_PMP_SERVER_CONTEXT,
                    &IID_IMFPMPServer,
                    &mut bad_coll,
                ),
                MF_E_SHUTDOWN
            );
            assert!(bad_coll.is_null());

            // 2. Live Sequencer Source (MFCreateSequencerSource) with 2 live SAMI sources.
            let seq = receive_com(|p| MFCreateSequencerSource(null_mut(), p)).unwrap();
            let seq_unk = seq.query_interface(&IID_IUnknown).unwrap();
            let seq_gm = seq
                .query_interface(&IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS)
                .unwrap();
            assert_eq!(seq_gm.query_interface(&IID_IUnknown).unwrap().as_ptr(), seq_unk.as_ptr());
            assert_eq!(
                MFGetMultipleServiceProviders(
                    seq.as_ptr(),
                    &MF_SAMI_SERVICE,
                    &IID_IMF_SAMI_STYLE,
                    &mut bad_coll,
                ),
                MF_E_UNSUPPORTED_SERVICE
            );

            let sami1 = create_live_sami_source("StyleA");
            let sami2 = create_live_sami_source("StyleB");
            let seq_topo = receive_com(|p| MFCreateTopology(p)).unwrap();
            for src in [&sami1, &sami2] {
                let snode =
                    receive_com(|p| MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, p)).unwrap();
                let pd = receive_com(|p| com_call_slot(src.as_ptr(), 8, p as u64, 0, 0)).unwrap();
                let mut selected = 0i32;
                let sd = receive_com(|p| {
                    com_call_slot(
                        pd.as_ptr(),
                        34,
                        0,
                        (&mut selected as *mut i32) as u64,
                        p as u64,
                    )
                })
                .unwrap();
                for (k, v) in [
                    (MF_TOPONODE_SOURCE, src.as_ptr()),
                    (MF_TOPONODE_PRESENTATION_DESCRIPTOR, pd.as_ptr()),
                    (MF_TOPONODE_STREAM_DESCRIPTOR, sd.as_ptr()),
                ] {
                    assert_eq!(
                        com_call_slot(snode.as_ptr(), 27, (&k as *const Guid) as u64, v as u64, 0),
                        S_OK
                    );
                }
                assert_eq!(com_call_slot(seq_topo.as_ptr(), 34, snode.as_usize() as u64, 0, 0), S_OK);
            }
            let mut seg_id = 0u32;
            assert_eq!(
                com_call_slot(
                    seq.as_ptr(),
                    3, // AppendTopology
                    seq_topo.as_usize() as u64,
                    1, // MFSequencerTopologyFlags_Last
                    (&mut seg_id as *mut u32) as u64,
                ),
                S_OK
            );

            let mut seq_coll_raw: *mut c_void = null_mut();
            assert_eq!(
                MFGetMultipleServiceProviders(
                    seq.as_ptr(),
                    &MF_SAMI_SERVICE,
                    &IID_IMF_SAMI_STYLE,
                    &mut seq_coll_raw,
                ),
                S_OK
            );
            let seq_coll = ComPtr::from_raw(seq_coll_raw).unwrap();
            count = 0;
            assert_eq!(
                com_call_slot(seq_coll.as_ptr(), 3, (&mut count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 2);

            // 3. Live MediaSession (MFCreateMediaSession) with nested Sequencer + 2 EVR sinks.
            let sess = receive_com(|p| MFCreateMediaSession(null_mut(), p)).unwrap();
            let vr1 = receive_com(|p| MFCreateVideoRenderer(&IID_IMFMediaSink, p)).unwrap();
            let vr2 = receive_com(|p| MFCreateVideoRenderer(&IID_IMFMediaSink, p)).unwrap();
            let seq_media = seq.query_interface(&IID_IMFMediaSource).unwrap();
            let seq_pd =
                receive_com(|p| com_call_slot(seq_media.as_ptr(), 8, p as u64, 0, 0)).unwrap();
            let sess_topo = receive_com(|p| MFCreateTopology(p)).unwrap();
            for (stream_idx, vr) in [(0u32, &vr1), (1u32, &vr2)] {
                let mut selected = 0i32;
                let sd = receive_com(|p| {
                    com_call_slot(
                        seq_pd.as_ptr(),
                        34,
                        stream_idx as u64,
                        (&mut selected as *mut i32) as u64,
                        p as u64,
                    )
                })
                .unwrap();
                let snode =
                    receive_com(|p| MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, p)).unwrap();
                for (k, v) in [
                    (MF_TOPONODE_SOURCE, seq_media.as_ptr()),
                    (MF_TOPONODE_PRESENTATION_DESCRIPTOR, seq_pd.as_ptr()),
                    (MF_TOPONODE_STREAM_DESCRIPTOR, sd.as_ptr()),
                ] {
                    assert_eq!(
                        com_call_slot(snode.as_ptr(), 27, (&k as *const Guid) as u64, v as u64, 0),
                        S_OK
                    );
                }
                let onode =
                    receive_com(|p| MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, p)).unwrap();
                assert_eq!(com_call_slot(onode.as_ptr(), 33, vr.as_usize() as u64, 0, 0), S_OK);
                assert_eq!(
                    com_call_slot(snode.as_ptr(), 40, 0, onode.as_usize() as u64, 0),
                    S_OK
                );
                assert_eq!(com_call_slot(sess_topo.as_ptr(), 34, snode.as_usize() as u64, 0, 0), S_OK);
                assert_eq!(com_call_slot(sess_topo.as_ptr(), 34, onode.as_usize() as u64, 0, 0), S_OK);
            }
            assert_eq!(
                com_call_slot(
                    sess.as_ptr(),
                    7, // SetTopology
                    MFSESSION_SETTOPOLOGY_IMMEDIATE as u64,
                    sess_topo.as_usize() as u64,
                    0,
                ),
                S_OK
            );

            // Recursive aggregation: Session -> Sequencer -> 2 SAMI sources!
            let mut sess_sami_raw: *mut c_void = null_mut();
            assert_eq!(
                MFGetMultipleServiceProviders(
                    sess.as_ptr(),
                    &MF_SAMI_SERVICE,
                    &IID_IMF_SAMI_STYLE,
                    &mut sess_sami_raw,
                ),
                S_OK
            );
            let sess_sami = ComPtr::from_raw(sess_sami_raw).unwrap();
            count = 0;
            assert_eq!(
                com_call_slot(sess_sami.as_ptr(), 3, (&mut count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 2);

            // Multi-sink aggregation: Session -> 2 EVR Video Renderers!
            let mut sess_vr_raw: *mut c_void = null_mut();
            assert_eq!(
                MFGetMultipleServiceProviders(
                    sess.as_ptr(),
                    &MR_VIDEO_RENDER_SERVICE,
                    &IID_IMFVideoDisplayControl,
                    &mut sess_vr_raw,
                ),
                S_OK
            );
            let sess_vr = ComPtr::from_raw(sess_vr_raw).unwrap();
            count = 0;
            assert_eq!(
                com_call_slot(sess_vr.as_ptr(), 3, (&mut count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 2);
            let mut vdc0: *mut c_void = null_mut();
            let mut vdc1: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(sess_vr.as_ptr(), 4, 0, (&mut vdc0 as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(sess_vr.as_ptr(), 4, 1, (&mut vdc1 as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert!(!vdc0.is_null() && !vdc1.is_null() && vdc0 != vdc1);
            com_call_release(vdc0);
            com_call_release(vdc1);

            // Shutdown MediaSession and Sequencer -> MF_E_SHUTDOWN.
            assert_eq!(com_call_slot(sess.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(
                MFGetMultipleServiceProviders(
                    sess.as_ptr(),
                    &MR_VIDEO_RENDER_SERVICE,
                    &IID_IMFVideoDisplayControl,
                    &mut bad_coll,
                ),
                MF_E_SHUTDOWN
            );
            assert_eq!(com_call_slot(seq_media.as_ptr(), 12, 0, 0, 0), S_OK);
            assert_eq!(
                MFGetMultipleServiceProviders(
                    seq.as_ptr(),
                    &MF_SAMI_SERVICE,
                    &IID_IMF_SAMI_STYLE,
                    &mut bad_coll,
                ),
                MF_E_SHUTDOWN
            );
            let _ = com_call_slot(sami1.as_ptr(), 12, 0, 0, 0);
            let _ = com_call_slot(sami2.as_ptr(), 12, 0, 0, 0);
        }
    }
}
