//! Local OLE advisory connections, their STATDATA snapshots and data helpers.
//!
//! Adapted from Wine 12.0-rc2 dlls/ole32/{oleobj.c,ole2.c,clipboard.c},
//! include/{oleidl.idl,objidl.idl} and ole32.spec, LGPL-2.1-or-later.
//! Copyright 1995 Martin von Loewis, 1998 Eric Kohl, 1999 Francis Beaudet,
//! 1999 Noel Borthwick, 1999-2000 Marcus Meissner and Abey George,
//! 2005 Juan Lang, 2011 Adam Martinson for CodeWeavers.

use super::clipboard::{copy_target, EnumCursor, Format, FormatEtc, Medium};
use super::{CoTaskMemAlloc, CoTaskMemFree, ReleaseStgMedium};
use crate::com::{
    com_add_ref, com_call_qi, com_call_slot_raw, com_release, guid, qi_helper,
    register_vtable_once, ComObj, ComPtr, Guid,
};
use crate::kernel32::memory::{
    inaccessible, GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock,
};
use crate::misc::gdi32;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, S_FALSE, S_OK,
};
use std::ffi::c_void;
use std::ptr::{addr_of_mut, copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

const IID_OLE_ADVISE: Guid = guid("00000111-0000-0000-c000-000000000046");
const IID_DATA_ADVISE: Guid = guid("00000110-0000-0000-c000-000000000046");
const IID_ENUM_STATDATA: Guid = guid("00000105-0000-0000-c000-000000000046");
const IID_VIEW_OBJECT: Guid = guid("0000010d-0000-0000-c000-000000000046");
const OLE_E_NOCONNECTION: HRESULT = 0x8004_0004u32 as i32;
const DV_E_NOIVIEWOBJECT: HRESULT = 0x8004_006du32 as i32;
const OLE_S_STATIC: HRESULT = 0x0004_0001;
const ADVF_NODATA: u32 = 1;
const ADVF_PRIMEFIRST: u32 = 2;
const ADVF_ONLYONCE: u32 = 4;
const WINE_ADVF_REMOTE: u32 = 0x8000_0000;

pub(super) fn writable<T>(out: *mut T) -> bool {
    !out.is_null() && inaccessible(out as usize, std::mem::size_of::<T>(), true).is_none()
}

pub(super) unsafe fn method(object: *mut c_void, slot: usize) -> Option<usize> {
    crate::misc::combase::interface::method(object, slot).ok()
}

// Each holder is a local COM object. Keep immutable descriptions in Arcs, but
// give each COM enumeration its own sink AddRefs. A cookie can be recycled as
// soon as Unadvise returns, including inside a notification callback.
#[derive(Clone)]
struct Record {
    format: Arc<Format>,
    sink: Option<ComPtr>,
    flags: u32,
    cookie: u32,
}

impl Record {
    fn sink_ptr(&self) -> *mut c_void {
        self.sink.as_ref().map_or(null_mut(), ComPtr::as_ptr)
    }
}

struct Subscription {
    record: Record,
    notifying_once: AtomicBool,
    remote: Mutex<Option<Delegation>>,
}

struct Holder {
    iid: Guid,
    entries: Arc<Entries>,
    delegate: Mutex<Option<Arc<ComPtr>>>,
    connecting: AtomicBool,
}

type HolderObj = ComObj<Holder>;

impl Holder {
    fn snapshot(&self) -> Vec<Arc<Subscription>> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .flatten()
            .cloned()
            .collect()
    }

    unsafe fn insert(
        &self,
        sink: *mut c_void,
        format: Format,
        flags: u32,
    ) -> Result<Arc<Subscription>, HRESULT> {
        if method(sink, 1).is_none() || method(sink, 2).is_none() {
            return Err(E_POINTER);
        }
        let sink = ComPtr::retain(sink).ok_or(E_POINTER)?;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let index = entries
            .iter()
            .position(Option::is_none)
            .unwrap_or(entries.len());
        if index >= u32::MAX as usize {
            return Err(E_OUTOFMEMORY);
        }
        if index == entries.len() {
            entries.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            entries.push(None);
        }
        let entry = Arc::new(Subscription {
            record: Record {
                sink: Some(sink),
                format: Arc::new(format),
                flags,
                cookie: index as u32 + 1,
            },
            notifying_once: AtomicBool::new(false),
            remote: Mutex::new(None),
        });
        entries[index] = Some(entry.clone());
        Ok(entry)
    }

    fn remove(&self, cookie: u32, expected: Option<&Arc<Subscription>>) -> HRESULT {
        remove_entry(&self.entries, cookie, expected)
    }
}

fn remove_entry(slots: &Entries, cookie: u32, expected: Option<&Arc<Subscription>>) -> HRESULT {
    let removed = {
        let mut entries = slots.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = entries.get_mut(cookie.wrapping_sub(1) as usize) else {
            return OLE_E_NOCONNECTION;
        };
        let Some(entry) = slot else {
            return OLE_E_NOCONNECTION;
        };
        if expected.is_some_and(|old| !Arc::ptr_eq(old, entry)) {
            return OLE_E_NOCONNECTION;
        }
        slot.take()
    };
    // A sink's Release may call back into the same holder.
    drop(removed);
    S_OK
}

// A bound source can deliver changes directly to the container's sink.
// The source owns an independent cookie. Its forwarding sink holds weak
// references so an old registration cannot keep a link alive or notify a
// different subscriber that happens to reuse the same local cookie.
type Entries = Mutex<Vec<Option<Arc<Subscription>>>>;
type Proxy = *mut ComObj<Relay>;

struct Relay {
    entries: Weak<Entries>,
    entry: Weak<Subscription>,
    active: Arc<AtomicBool>,
}

struct Delegation {
    source: Arc<ComPtr>,
    cookie: u32,
    active: Arc<AtomicBool>,
    _listener: ComPtr,
}

impl Drop for Delegation {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        unsafe {
            if method(self.source.as_ptr(), 10).is_some() {
                com_call_slot_raw(self.source.as_ptr(), 10, &[self.cookie as u64]);
            }
        }
    }
}

fn is_current(entries: &Entries, target: &Arc<Subscription>) -> bool {
    entries
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(target.record.cookie as usize - 1)
        .and_then(Option::as_ref)
        .is_some_and(|found| Arc::ptr_eq(found, target))
}

unsafe fn deliver(this: Proxy, slot: usize, args: &[u64]) {
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return;
    };
    let relay = &(*this).inner;
    let (Some(entries), Some(entry)) = (relay.entries.upgrade(), relay.entry.upgrade()) else {
        return;
    };
    if !relay.active.load(Ordering::Acquire) || !is_current(&entries, &entry) {
        return;
    }
    let sink = entry.record.sink_ptr();
    let once = slot == 3 && entry.record.flags & ADVF_ONLYONCE != 0;
    if method(sink, slot).is_none() || (once && entry.notifying_once.swap(true, Ordering::AcqRel)) {
        return;
    }
    let delivered = com_call_slot_raw(sink, slot, args).is_some();
    if once {
        if delivered {
            remove_entry(&entries, entry.record.cookie, Some(&entry));
        } else {
            entry.notifying_once.store(false, Ordering::Release);
        }
    }
}

unsafe extern "win64" fn relay_qi(this: Proxy, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[guid("0000010f-0000-0000-c000-000000000046")],
    )
}

unsafe extern "win64" fn relay_data(this: Proxy, fmt: *const FormatEtc, med: *const Medium) {
    deliver(this, 3, &[fmt as u64, med as u64])
}
unsafe extern "win64" fn relay_view(this: Proxy, aspect: u32, index: i32) {
    deliver(this, 4, &[aspect as u64, index as u32 as u64])
}
unsafe extern "win64" fn relay_rename(this: Proxy, name: *mut c_void) {
    deliver(this, 5, &[name as u64])
}
unsafe extern "win64" fn relay_save(this: Proxy) {
    deliver(this, 6, &[])
}
unsafe extern "win64" fn relay_close(this: Proxy) {
    deliver(this, 7, &[])
}

impl Holder {
    unsafe fn subscribe(&self, entry: &Arc<Subscription>) {
        let Some(source) = self
            .delegate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return;
        };
        if !is_current(&self.entries, entry)
            || entry
                .remote
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
            || self.connecting.swap(true, Ordering::AcqRel)
        {
            return;
        }
        static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                relay_qi as *const () as usize,
                com_add_ref::<Relay> as *const () as usize,
                com_release::<Relay> as *const () as usize,
                relay_data as *const () as usize,
                relay_view as *const () as usize,
                relay_rename as *const () as usize,
                relay_save as *const () as usize,
                relay_close as *const () as usize,
            ]
        });
        let active = Arc::new(AtomicBool::new(true));
        let relay = Relay {
            entries: Arc::downgrade(&self.entries),
            entry: Arc::downgrade(entry),
            active: active.clone(),
        };
        let listener = ComPtr::from_raw(ComObj::new(table, relay).cast()).unwrap();
        let mut target = entry.record.format.target.clone();
        let mut format = entry.record.format.raw(if target.is_empty() {
            null_mut()
        } else {
            target.as_mut_ptr()
        });
        let mut cookie = 0u32;
        // Deliver PRIMEFIRST locally so even a source that declines live
        // advises can supply the initial presentation from its cache.
        let hr = com_call_slot_raw(
            source.as_ptr(),
            9,
            &[
                addr_of_mut!(format) as u64,
                (entry.record.flags & !ADVF_PRIMEFIRST) as u64,
                listener.as_usize() as u64,
                addr_of_mut!(cookie) as u64,
            ],
        );
        self.connecting.store(false, Ordering::Release);
        if !hr.is_some_and(|hr| hr as HRESULT >= 0) || cookie == 0 {
            active.store(false, Ordering::Release);
            return;
        }
        let pending = Delegation {
            source,
            cookie,
            active,
            _listener: listener,
        };
        let current = self.delegate.lock().unwrap_or_else(|e| e.into_inner());
        if current
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, &pending.source))
            && is_current(&self.entries, entry)
        {
            let mut remote = entry.remote.lock().unwrap_or_else(|e| e.into_inner());
            if remote.is_none() {
                *remote = Some(pending);
            }
        }
        // Otherwise the source or entry changed reentrantly. Drop the
        // orphan after releasing all locks so DUnadvise may call back.
    }
}

/// The argument must be our own CreateDataAdviseHolder result.
pub(super) unsafe fn set_data_source(holder: &ComPtr, source: Option<&ComPtr>) {
    let owner = &(*holder.as_ptr().cast::<HolderObj>()).inner;
    let source = source
        .filter(|s| {
            [1, 2, 9, 10]
                .iter()
                .all(|&slot| method(s.as_ptr(), slot).is_some())
        })
        .map(|s| Arc::new(s.clone()));
    let previous = std::mem::replace(
        &mut *owner.delegate.lock().unwrap_or_else(|e| e.into_inner()),
        source,
    );
    for entry in owner.snapshot() {
        let old = {
            let mut remote = entry.remote.lock().unwrap_or_else(|e| e.into_inner());
            if remote
                .as_ref()
                .is_some_and(|r| previous.as_ref().is_some_and(|p| Arc::ptr_eq(&r.source, p)))
            {
                remote.take()
            } else {
                None
            }
        };
        drop(old);
        owner.subscribe(&entry);
    }
    drop(previous);
}

unsafe extern "win64" fn holder_qi(
    this: *mut HolderObj,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() && (*this).inner.iid == IID_DATA_ADVISE {
        return E_INVALIDARG;
    }
    qi_helper(this, iid, out, &[(*this).inner.iid])
}

unsafe extern "win64" fn ole_advise(
    this: *mut HolderObj,
    sink: *mut c_void,
    cookie: *mut u32,
) -> HRESULT {
    if !writable(cookie) {
        return E_POINTER;
    }
    cookie.write_unaligned(0);
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return E_POINTER;
    };
    let empty = Format {
        cf: 0,
        target: Vec::new(),
        aspect: 0,
        index: -1,
        tymed: 0,
    };
    match (*this).inner.insert(sink, empty, 0) {
        Ok(entry) => {
            cookie.write_unaligned(entry.record.cookie);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn data_advise(
    this: *mut HolderObj,
    data: *mut c_void,
    format: *const FormatEtc,
    flags: u32,
    sink: *mut c_void,
    cookie: *mut u32,
) -> HRESULT {
    if !writable(cookie) {
        return E_POINTER;
    }
    cookie.write_unaligned(0);
    if format.is_null()
        || inaccessible(format as usize, std::mem::size_of::<FormatEtc>(), false).is_some()
    {
        return E_POINTER;
    }
    let format = format.read_unaligned();
    let target = match copy_target(format.ptd) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let owned = Format {
        cf: format.cf,
        target,
        aspect: format.aspect,
        index: format.index,
        tymed: format.tymed,
    };
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return E_POINTER;
    };
    let holder = &(*this).inner;
    let entry = match holder.insert(sink, owned, flags & !WINE_ADVF_REMOTE) {
        Ok(entry) => entry,
        Err(hr) => return hr,
    };
    if flags & ADVF_PRIMEFIRST != 0 {
        // The standalone holder has no delegate. As in oleobj.c, priming
        // goes through the holder's normal SendOnDataChange path.
        let hr = data_changed(this, data, 0, flags);
        if hr < 0 {
            holder.remove(entry.record.cookie, Some(&entry));
            return hr;
        }
    }
    holder.subscribe(&entry);
    cookie.write_unaligned(entry.record.cookie);
    S_OK
}

unsafe extern "win64" fn unadvise(this: *mut HolderObj, cookie: u32) -> HRESULT {
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return E_POINTER;
    };
    (*this).inner.remove(cookie, None)
}

unsafe extern "win64" fn enum_advise(this: *mut HolderObj, out: *mut *mut c_void) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(holder) = ComPtr::retain(this.cast()) else {
        return E_POINTER;
    };
    let snapshot = (*this).inner.snapshot();
    // ComPtr::clone invokes AddRef, so do this after releasing the lock.
    let records = snapshot.iter().map(|entry| entry.record.clone()).collect();
    out.write_unaligned(new_enum(Some(holder), records, 0));
    S_OK
}

unsafe fn notify(this: *mut HolderObj, slot: usize, args: &[u64]) -> HRESULT {
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return E_POINTER;
    };
    let snapshot = (*this).inner.snapshot();
    for entry in snapshot {
        if let Err(hr) = crate::misc::combase::interface::method(entry.record.sink_ptr(), slot) {
            return hr;
        }
        if com_call_slot_raw(entry.record.sink_ptr(), slot, args).is_none() {
            return E_NOTIMPL;
        }
    }
    S_OK
}

unsafe extern "win64" fn renamed(this: *mut HolderObj, moniker: *mut c_void) -> HRESULT {
    notify(this, 5, &[moniker as u64])
}

unsafe extern "win64" fn saved(this: *mut HolderObj) -> HRESULT {
    notify(this, 6, &[])
}

unsafe extern "win64" fn closed(this: *mut HolderObj) -> HRESULT {
    notify(this, 7, &[])
}

// GetData transfers exactly one STGMEDIUM. Preserve the original mask
// across the callback, validate Release slots and never delete a file the
// recipient did not request, even if a source changes its input FORMATETC.
pub(super) unsafe fn request_medium(
    source: *mut c_void,
    format: &FormatEtc,
) -> Result<Medium, HRESULT> {
    const DV_E_STGMEDIUM: HRESULT = 0x8004_0066u32 as i32;
    const DV_E_TYMED: HRESULT = 0x8004_0069u32 as i32;
    method(source, 3).ok_or(E_INVALIDARG)?;
    let mut requested = *format;
    let mut target = copy_target(format.ptd)?;
    requested.ptd = if target.is_empty() {
        null_mut()
    } else {
        target.as_mut_ptr()
    };
    let mut medium = Medium::default();
    let hr = com_call_slot_raw(
        source,
        3,
        &[addr_of_mut!(requested) as u64, addr_of_mut!(medium) as u64],
    )
    .ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let interface = matches!(medium.tymed, super::TYMED_ISTREAM | super::TYMED_ISTORAGE);
    let invalid_owner = !medium.release.is_null() && method(medium.release, 2).is_none();
    let wrong_type = !medium.tymed.is_power_of_two() || medium.tymed & format.tymed == 0;
    if medium.tymed == super::TYMED_FILE && (wrong_type || hr != S_OK || invalid_owner) {
        if !medium.data.is_null() && crate::misc::combase::malloc::owns(medium.data) {
            CoTaskMemFree(medium.data);
        }
        medium.data = null_mut();
    }
    if invalid_owner {
        medium.release = null_mut();
        // A separate IStream or IStorage reference is still ours to release.
        if !interface {
            medium.data = null_mut();
        }
    }
    if interface && method(medium.data, 2).is_none() {
        medium.data = null_mut();
    }
    let reason = if hr != S_OK {
        E_FAIL
    } else if wrong_type {
        DV_E_TYMED
    } else if invalid_owner || medium.data.is_null() {
        DV_E_STGMEDIUM
    } else {
        return Ok(medium);
    };
    ReleaseStgMedium(addr_of_mut!(medium).cast());
    Err(reason)
}

unsafe extern "win64" fn data_changed(
    this: *mut HolderObj,
    data: *mut c_void,
    _reserved: u32,
    _flags: u32,
) -> HRESULT {
    // A notification may release the caller's reference or alter the set of
    // connections. Hold the holder and the exact subscriptions until done.
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return E_POINTER;
    };
    let holder = &(*this).inner;
    let snapshot = holder.snapshot();
    if snapshot
        .iter()
        .any(|entry| entry.record.flags & ADVF_NODATA == 0)
        && method(data, 3).is_none()
    {
        return E_POINTER;
    }
    for entry in snapshot {
        let record = &entry.record;
        if let Err(hr) = crate::misc::combase::interface::method(record.sink_ptr(), 3) {
            return hr;
        }
        let once = record.flags & ADVF_ONLYONCE != 0;
        if once && entry.notifying_once.swap(true, Ordering::AcqRel) {
            continue;
        }
        // The temporary FORMATETC and STGMEDIUM are borrowed by OnDataChange.
        // A callback may change the temporary values, never the stored copy.
        let mut target = record.format.target.clone();
        let mut format = record.format.raw(if target.is_empty() {
            null_mut()
        } else {
            target.as_mut_ptr()
        });
        let mut medium = if record.flags & ADVF_NODATA == 0 {
            // A failed request still produces a notification, with TYMED_NULL.
            request_medium(data, &format).unwrap_or_default()
        } else {
            Medium::default()
        };
        let mut borrowed = medium;
        let notified = com_call_slot_raw(
            record.sink_ptr(),
            3,
            &[addr_of_mut!(format) as u64, addr_of_mut!(borrowed) as u64],
        )
        .is_some();
        if once {
            if notified {
                holder.remove(record.cookie, Some(&entry));
            } else {
                entry.notifying_once.store(false, Ordering::Release);
            }
        }
        ReleaseStgMedium(addr_of_mut!(medium).cast());
        if !notified {
            return E_NOTIMPL;
        }
    }
    S_OK
}

unsafe fn create_holder(iid: Guid, table: *const usize, out: *mut *mut c_void) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let holder = HolderObj::new(
        table,
        Holder {
            iid,
            entries: Arc::new(Mutex::new(Vec::new())),
            delegate: Mutex::new(None),
            connecting: AtomicBool::new(false),
        },
    );
    out.write_unaligned(holder.cast());
    S_OK
}

pub unsafe extern "win64" fn CreateOleAdviseHolder(out: *mut *mut c_void) -> HRESULT {
    static TABLE: OnceLock<[usize; 9]> = OnceLock::new();
    let vtbl = register_vtable_once(&TABLE, || {
        [
            holder_qi as *const () as usize,
            com_add_ref::<Holder> as *const () as usize,
            com_release::<Holder> as *const () as usize,
            ole_advise as *const () as usize,
            unadvise as *const () as usize,
            enum_advise as *const () as usize,
            renamed as *const () as usize,
            saved as *const () as usize,
            closed as *const () as usize,
        ]
    });
    create_holder(IID_OLE_ADVISE, vtbl, out)
}

pub unsafe extern "win64" fn CreateDataAdviseHolder(out: *mut *mut c_void) -> HRESULT {
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let vtbl = register_vtable_once(&TABLE, || {
        [
            holder_qi as *const () as usize,
            com_add_ref::<Holder> as *const () as usize,
            com_release::<Holder> as *const () as usize,
            data_advise as *const () as usize,
            unadvise as *const () as usize,
            enum_advise as *const () as usize,
            data_changed as *const () as usize,
        ]
    });
    create_holder(IID_DATA_ADVISE, vtbl, out)
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub(in crate::misc) struct StatData {
    pub(in crate::misc) format: FormatEtc,
    pub(in crate::misc) flags: u32,
    pub(in crate::misc) sink: *mut c_void,
    pub(in crate::misc) cookie: u32,
}

const _: () = assert!(std::mem::size_of::<StatData>() == 56);

struct Enumerator {
    holder: Option<ComPtr>,
    records: Vec<Record>,
    cursor: EnumCursor,
}

type EnumObj = ComObj<Enumerator>;

unsafe extern "win64" fn enum_qi(
    this: *mut EnumObj,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_ENUM_STATDATA])
}

unsafe extern "win64" fn enum_next(
    this: *mut EnumObj,
    requested: u32,
    out: *mut StatData,
    fetched: *mut u32,
) -> HRESULT {
    enum_next_with(this, requested, out, fetched, |n| CoTaskMemAlloc(n))
}

unsafe fn enum_next_with(
    this: *mut EnumObj,
    requested: u32,
    out: *mut StatData,
    fetched: *mut u32,
    mut allocate: impl FnMut(usize) -> *mut c_void,
) -> HRESULT {
    if !fetched.is_null() {
        if !writable(fetched) {
            return E_POINTER;
        }
        fetched.write_unaligned(0);
    }
    if requested != 0 && out.is_null() {
        return E_POINTER;
    }
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return E_POINTER;
    };
    let inner = &(*this).inner;
    let range = inner.cursor.reserve(requested, inner.records.len());
    let count = range.count;
    let available = || {
        (count == 0
            || inaccessible(out as usize, count * std::mem::size_of::<StatData>(), true).is_none())
            && (fetched.is_null() || writable(fetched))
    };
    if !available() {
        inner.cursor.rollback(&range);
        return E_POINTER;
    }

    // Both IMallocSpy and the sink's AddRef can re-enter this enumerator.
    // Reserve the range once and stage all ownership outside the cursor lock.
    // On failure, a nested Next or Reset takes priority over our rollback.
    let mut pending = Vec::new();
    let stage = (|| -> Result<(), HRESULT> {
        pending
            .try_reserve_exact(count)
            .map_err(|_| E_OUTOFMEMORY)?;
        for record in &inner.records[range.start..range.start + count] {
            let bytes = &record.format.target;
            let target = if bytes.is_empty() {
                null_mut()
            } else {
                let ptr = allocate(bytes.len()).cast::<u8>();
                if ptr.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                ptr
            };
            pending.push((record, target, record.sink.clone()));
        }
        if available() {
            Ok(())
        } else {
            Err(E_POINTER)
        }
    })();
    if let Err(hr) = stage {
        for (_, target, _) in pending {
            if !target.is_null() {
                CoTaskMemFree(target.cast());
            }
        }
        inner.cursor.rollback(&range);
        return hr;
    }
    for (i, (record, target, sink)) in pending.into_iter().enumerate() {
        out.add(i).write_unaligned(StatData {
            format: record.format.raw(target),
            flags: record.flags,
            sink: sink.map_or(null_mut(), ComPtr::into_raw),
            cookie: record.cookie,
        });
    }
    if !fetched.is_null() {
        fetched.write_unaligned(count as u32);
    }
    if count == requested as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_skip(this: *mut EnumObj, requested: u32) -> HRESULT {
    let inner = &(*this).inner;
    let length = inner.records.len();
    let range = inner.cursor.reserve(requested, length);
    // Wine's EnumSTATDATA returns S_FALSE even for a skip exactly to the end.
    if range.start + range.count == length {
        S_FALSE
    } else {
        S_OK
    }
}

unsafe extern "win64" fn enum_reset(this: *mut EnumObj) -> HRESULT {
    (*this).inner.cursor.reset();
    S_OK
}

unsafe extern "win64" fn enum_clone(this: *mut EnumObj, out: *mut *mut c_void) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return E_POINTER;
    };
    let inner = &(*this).inner;
    let index = inner.cursor.position();
    out.write_unaligned(new_enum(inner.holder.clone(), inner.records.clone(), index));
    S_OK
}

/// IOleCache::EnumCache returns descriptions without a sink or a live holder.
pub(super) fn cache_enum(formats: Vec<(Format, u32, u32)>) -> *mut c_void {
    let records = formats
        .into_iter()
        .map(|(format, flags, cookie)| Record {
            format: Arc::new(format),
            flags,
            cookie,
            sink: None,
        })
        .collect();
    new_enum(None, records, 0)
}

fn new_enum(holder: Option<ComPtr>, records: Vec<Record>, index: usize) -> *mut c_void {
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let vtbl = register_vtable_once(&TABLE, || {
        [
            enum_qi as *const () as usize,
            com_add_ref::<Enumerator> as *const () as usize,
            com_release::<Enumerator> as *const () as usize,
            enum_next as *const () as usize,
            enum_skip as *const () as usize,
            enum_reset as *const () as usize,
            enum_clone as *const () as usize,
        ]
    });
    EnumObj::new(
        vtbl,
        Enumerator {
            holder,
            records,
            cursor: EnumCursor::new(index),
        },
    )
    .cast()
}

// IViewObject::Draw takes eleven Win64 slots. Passing null through the stack
// window is significant even for the optional continuation callback.
pub unsafe extern "win64" fn OleDraw(
    object: *mut c_void,
    aspect: u32,
    hdc: usize,
    bounds: *const crate::user32::RECT,
) -> HRESULT {
    if object.is_null() {
        return E_INVALIDARG;
    }
    if method(object, 0).is_none() {
        return DV_E_NOIVIEWOBJECT;
    }
    let mut view = null_mut();
    let hr = com_call_qi(object, &IID_VIEW_OBJECT, &mut view);
    if hr < 0 || method(view, 2).is_none() {
        return DV_E_NOIVIEWOBJECT;
    }
    let Some(view) = ComPtr::from_raw(view) else {
        return DV_E_NOIVIEWOBJECT;
    };
    let Some(draw) = method(view.as_ptr(), 3) else {
        return DV_E_NOIVIEWOBJECT;
    };
    crate::call_guest11(
        draw,
        [
            view.as_usize() as u64,
            aspect as u64,
            u32::MAX as u64,
            0,
            0,
            0,
            hdc as u64,
            bounds as u64,
            0,
            0,
            0,
        ],
    )
    .map_or(E_NOTIMPL, |raw| raw as HRESULT)
}

const CF_BITMAP: u16 = 2;
const CF_METAFILEPICT: u16 = 3;
const CF_DIB: u16 = 8;
const CF_PALETTE: u16 = 9;
const CF_ENHMETAFILE: u16 = 14;

unsafe fn embedding_formats() -> [u16; 3] {
    static FORMATS: OnceLock<[u16; 3]> = OnceLock::new();
    *FORMATS.get_or_init(|| {
        ["Embedded Object", "Embed Source", "FileName"].map(|name| {
            let wide = crate::strings::to_wide_z(name);
            crate::user32::misc::RegisterClipboardFormatW(wide.as_ptr()) as u16
        })
    })
}

pub unsafe extern "win64" fn OleQueryCreateFromData(data: *mut c_void) -> HRESULT {
    let embedding = embedding_formats();
    enumerated_formats(data, |format| {
        if format.cf != 0 && embedding.contains(&format.cf) {
            S_OK
        } else if matches!(format.cf, CF_METAFILEPICT | CF_BITMAP | CF_DIB) {
            OLE_S_STATIC
        } else {
            S_FALSE
        }
    })
}

// Microsoft Learn, OleQueryLinkFromData and OleCreateLinkFromData, specify
// a capability check for Link Source or a file-name fallback. Wine
// dlls/ole32/olestd.h and include/shlobj.h give the format names and media.
pub(super) fn link_formats() -> [(u16, u32); 3] {
    const TYMED_ISTREAM: u32 = 4;
    const TYMED_HGLOBAL: u32 = 1;
    static FORMATS: OnceLock<[(u16, u32); 3]> = OnceLock::new();
    *FORMATS.get_or_init(|| {
        [
            ("Link Source", TYMED_ISTREAM),
            ("FileNameW", TYMED_HGLOBAL),
            ("FileName", TYMED_HGLOBAL),
        ]
        .map(|(name, tymed)| {
            let wide = crate::strings::to_wide_z(name);
            let cf = unsafe { crate::user32::misc::RegisterClipboardFormatW(wide.as_ptr()) };
            (cf as u16, tymed)
        })
    })
}

pub unsafe extern "win64" fn OleQueryLinkFromData(data: *mut c_void) -> HRESULT {
    if data.is_null() {
        return E_POINTER;
    }
    let candidates = link_formats();
    // Query the source without reading a stream, retrieving a file name,
    // opening the clipboard or binding to a moniker.
    if method(data, 5).is_some() {
        let mut implemented = false;
        for (cf, tymed) in candidates {
            if cf == 0 {
                continue;
            }
            let mut request = FormatEtc {
                cf,
                ptd: null_mut(),
                aspect: 1,
                index: -1,
                tymed,
            };
            let hr = com_call_slot_raw(data, 5, &[addr_of_mut!(request) as u64])
                .map_or(E_NOTIMPL, |result| result as HRESULT);
            if hr == S_OK {
                return S_OK;
            }
            implemented |= hr != E_NOTIMPL;
        }
        if implemented {
            return S_FALSE;
        }
    }
    // Enumeration also supports data objects that only implement
    // DATADIR_GET and GetData. A descriptor alone is insufficient.
    let result = enumerated_formats(data, |format| {
        if format.cf != 0
            && format.aspect == 1
            && format.index == -1
            && candidates
                .iter()
                .any(|&(cf, medium)| cf == format.cf && format.tymed & medium != 0)
        {
            S_OK
        } else {
            S_FALSE
        }
    });
    if result == S_OK {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe fn enumerated_formats(
    data: *mut c_void,
    classify: impl Fn(FormatEtc) -> HRESULT,
) -> HRESULT {
    if method(data, 8).is_none() {
        return E_POINTER;
    }
    let mut formats = null_mut::<c_void>();
    let hr = com_call_slot_raw(data, 8, &[1, addr_of_mut!(formats) as u64])
        .unwrap_or(E_NOTIMPL as u64) as HRESULT;
    if hr < 0 {
        return hr;
    }
    if method(formats, 2).is_none() {
        return E_FAIL;
    }
    let Some(formats) = ComPtr::from_raw(formats) else {
        return E_FAIL;
    };
    if method(formats.as_ptr(), 3).is_none() {
        return E_FAIL;
    }
    let mut result = S_FALSE;
    // CLIPFORMAT is a WORD. Bound a non-terminating guest enumerator.
    for _ in 0..=u16::MAX {
        let mut format = FormatEtc::default();
        let hr = com_call_slot_raw(formats.as_ptr(), 3, &[1, addr_of_mut!(format) as u64, 0])
            .unwrap_or(E_NOTIMPL as u64) as HRESULT;
        if hr == S_FALSE {
            return result;
        }
        if hr != S_OK {
            return if hr < 0 { hr } else { E_FAIL };
        }
        let kind = classify(format);
        CoTaskMemFree(format.ptd.cast());
        match kind {
            S_OK => return S_OK,
            OLE_S_STATIC => result = OLE_S_STATIC,
            _ => {}
        }
    }
    E_FAIL
}

unsafe fn duplicate_bitmap(source: usize) -> usize {
    let mut bitmap = [0u8; 32];
    if gdi32::GetObjectW(source, 32, bitmap.as_mut_ptr()) != 32 {
        return 0;
    }
    let size = gdi32::GetBitmapBits(source, 0, null_mut());
    let mut bytes = Vec::<u8>::new();
    if size <= 0 || bytes.try_reserve_exact(size as usize).is_err() {
        return 0;
    }
    if gdi32::GetBitmapBits(source, size, bytes.as_mut_ptr()) != size {
        return 0;
    }
    bitmap
        .as_mut_ptr()
        .add(24)
        .cast::<*const u8>()
        .write_unaligned(bytes.as_ptr());
    gdi32::CreateBitmapIndirect(bitmap.as_ptr())
}

unsafe fn duplicate_palette(source: usize) -> usize {
    let count = gdi32::GetPaletteEntries(source, 0, 0, null_mut());
    if count == 0 || count > u16::MAX as u32 {
        return 0;
    }
    let mut palette = vec![0u8; 4 + 4 * count as usize];
    palette[..2].copy_from_slice(&0x0300u16.to_le_bytes());
    palette[2..4].copy_from_slice(&(count as u16).to_le_bytes());
    if gdi32::GetPaletteEntries(source, 0, count, palette.as_mut_ptr().add(4)) != count {
        return 0;
    }
    gdi32::CreatePalette(palette.as_ptr())
}

pub unsafe extern "win64" fn OleDuplicateData(source: HANDLE, format: u16, flags: u32) -> HANDLE {
    match format {
        CF_BITMAP => return duplicate_bitmap(source as usize) as HANDLE,
        CF_PALETTE => return duplicate_palette(source as usize) as HANDLE,
        // Wine's OleDuplicateData takes a direct HMETAFILE in this case.
        // METAFILEPICT wrapping is handled separately by IOleCache.
        CF_METAFILEPICT => {
            return gdi32::CopyMetaFileW(source as usize, std::ptr::null()) as HANDLE
        }
        CF_ENHMETAFILE => {
            log::warn!("ole32!OleDuplicateData: enhanced metafile duplication is unavailable");
            return null_mut();
        }
        _ => {}
    }
    let size = GlobalSize(source);
    if size == 0 {
        return null_mut();
    }
    let src = GlobalLock(source);
    if src.is_null() {
        return null_mut();
    }
    const GMEM_MOVEABLE: u32 = 2;
    let copy = GlobalAlloc(if flags == 0 { GMEM_MOVEABLE } else { flags }, size);
    if copy.is_null() {
        GlobalUnlock(source);
        return null_mut();
    }
    let dst = GlobalLock(copy);
    if dst.is_null() {
        GlobalUnlock(source);
        GlobalFree(copy);
        return null_mut();
    }
    copy_nonoverlapping(src.cast::<u8>(), dst.cast::<u8>(), size);
    GlobalUnlock(copy);
    GlobalUnlock(source);
    copy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, register_vtable};
    use crate::types::E_NOINTERFACE;
    use crate::user32::RECT;
    use std::ptr::null;
    use std::sync::atomic::AtomicU32;

    type Factory = unsafe extern "win64" fn(*mut *mut c_void) -> HRESULT;

    unsafe fn invoke(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
        com_call_slot_raw(obj, slot, args).expect("registered COM method") as HRESULT
    }

    unsafe fn holder(name: &str, factory: Factory, iid: Guid) -> *mut c_void {
        assert_eq!(crate::lookup("ole32.dll", name), Some(factory as *const ()));
        assert_eq!(factory(null_mut()), E_POINTER);
        let mut buf = [0x57u8; 10];
        let ptr = buf.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(factory(ptr), S_OK);
        let object = ptr.read_unaligned();
        assert!(!object.is_null());
        assert_eq!((buf[0], buf[9]), (0x57, 0x57));
        let mut queried = null_mut();
        assert_eq!(com_call_qi(object, &iid, &mut queried), S_OK);
        assert_eq!(queried, object);
        assert_eq!(com_call_release(queried), 1);
        assert_eq!(
            com_call_qi(object, &IID_VIEW_OBJECT, &mut queried),
            E_NOINTERFACE
        );
        assert!(queried.is_null());
        object
    }

    #[derive(Debug, PartialEq)]
    enum Notice {
        Rename(usize),
        Save,
        Close,
        Data(u16, u8, u32, usize),
        Replaced(HRESULT, HRESULT, u32),
    }
    #[derive(Default)]
    struct Sink {
        notices: Mutex<Vec<Notice>>,
        replace: Mutex<Option<(usize, u32)>>,
    }
    type SinkObj = ComObj<Sink>;

    unsafe fn push(sink: *mut SinkObj, notice: Notice) {
        (*sink)
            .inner
            .notices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(notice);
    }

    unsafe extern "win64" fn on_rename(sink: *mut SinkObj, mk: usize) {
        push(sink, Notice::Rename(mk));
    }

    unsafe extern "win64" fn on_save(sink: *mut SinkObj) {
        push(sink, Notice::Save);
    }

    unsafe extern "win64" fn on_close(sink: *mut SinkObj) {
        push(sink, Notice::Close);
    }

    unsafe extern "win64" fn on_data(sink: *mut SinkObj, fmt: *const FormatEtc, stg: *mut Medium) {
        let format = fmt.read_unaligned();
        let target = if format.ptd.is_null() {
            0
        } else {
            format.ptd.add(12).read()
        };
        let medium = stg.read_unaligned();
        push(
            sink,
            Notice::Data(format.cf, target, medium.tymed, medium.data as usize),
        );
        let replace = (*sink)
            .inner
            .replace
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((holder, cookie)) = replace {
            let mut new = 0u32;
            let removed = unadvise(holder as *mut HolderObj, cookie);
            let advised = data_advise(
                holder as *mut HolderObj,
                null_mut(),
                fmt,
                ADVF_NODATA,
                sink.cast(),
                &mut new,
            );
            push(sink, Notice::Replaced(removed, advised, new));
        }
    }

    unsafe fn sink() -> *mut SinkObj {
        static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                0,
                com_add_ref::<Sink> as *const () as usize,
                com_release::<Sink> as *const () as usize,
                on_data as *const () as usize,
                0,
                on_rename as *const () as usize,
                on_save as *const () as usize,
                on_close as *const () as usize,
            ]
        });
        SinkObj::new(table, Sink::default())
    }

    #[test]
    fn enum_allocation_rollback_preserves_reentrant_cursor_changes() {
        unsafe {
            let mut target = vec![0; 12];
            target[..4].copy_from_slice(&12u32.to_le_bytes());
            let format = Format {
                cf: 8,
                target,
                aspect: 1,
                index: -1,
                tymed: 1,
            };
            let p = cache_enum(vec![(format.clone(), 0, 81), (format, 0, 82)]);
            let e = p.cast::<EnumObj>();
            let mut row = StatData {
                cookie: 17,
                ..StatData::default()
            };
            let mut fetched = 99u32;
            assert_eq!(
                enum_next_with(e, 1, &mut row, &mut fetched, |_| null_mut()),
                E_OUTOFMEMORY
            );
            assert_eq!((fetched, row.cookie), (0, 17));
            assert_eq!((*e).inner.cursor.position(), 0);
            assert_eq!(enum_skip(e, 1), S_OK);
            assert_eq!(
                enum_next_with(e, 1, &mut row, &mut fetched, |_| {
                    assert_eq!(enum_reset(e), S_OK);
                    null_mut()
                }),
                E_OUTOFMEMORY
            );
            assert_eq!((fetched, row.cookie), (0, 17));
            assert_eq!(enum_next(e, 1, &mut row, &mut fetched), S_OK);
            assert_eq!((fetched, row.cookie), (1, 81));
            assert_eq!(row.format.ptd.cast::<u32>().read_unaligned(), 12);
            CoTaskMemFree(row.format.ptd.cast());
            assert_eq!(enum_skip(e, 1), S_FALSE);
            assert_eq!(EnumObj::release(e), 0);
        }
    }

    #[test]
    fn ole_advice_cookies_notifications_and_owned_enumeration() {
        unsafe {
            let h = holder(
                "CreateOleAdviseHolder",
                CreateOleAdviseHolder,
                IID_OLE_ADVISE,
            );
            let sink = sink();
            let mut cookie = 0u32;
            let register = [sink as u64, addr_of_mut!(cookie) as u64];
            assert_eq!(invoke(h, 3, &[sink as u64, 0]), E_POINTER);
            assert_eq!(invoke(h, 4, &[0]), OLE_E_NOCONNECTION);
            assert_eq!(invoke(h, 3, &register), S_OK);
            assert_eq!(cookie, 1);
            assert_eq!(invoke(h, 3, &register), S_OK);
            assert_eq!(cookie, 2);
            assert_eq!(invoke(h, 4, &[1]), S_OK);
            assert_eq!(invoke(h, 3, &register), S_OK);
            assert_eq!(cookie, 1);
            assert_eq!(invoke(h, 6, &[0x1122]), S_OK);
            assert_eq!(invoke(h, 7, &[]), S_OK);
            assert_eq!(invoke(h, 8, &[]), S_OK);
            assert_eq!(
                *(*sink).inner.notices.lock().unwrap(),
                [
                    Notice::Rename(0x1122),
                    Notice::Rename(0x1122),
                    Notice::Save,
                    Notice::Save,
                    Notice::Close,
                    Notice::Close,
                ]
            );

            let mut items = null_mut::<c_void>();
            assert_eq!(invoke(h, 5, &[addr_of_mut!(items) as u64]), S_OK);
            assert_eq!(SinkObj::ref_count(sink), 5);
            assert_eq!(invoke(h, 4, &[1]), S_OK);
            assert_eq!(invoke(h, 4, &[2]), S_OK);
            assert_eq!(com_call_release(h), 1); // Held by IEnumSTATDATA.
            assert_eq!(SinkObj::ref_count(sink), 3);

            let mut bytes = [0xceu8; 114];
            let rows = bytes.as_mut_ptr().add(1).cast::<StatData>();
            let mut n = 0u32;
            let args = [3, rows as u64, addr_of_mut!(n) as u64];
            assert_eq!(invoke(items, 3, &[1, rows as u64, 0]), S_OK);
            let first = rows.read_unaligned();
            assert_eq!((first.cookie, first.flags, first.format.index), (1, 0, -1));
            assert!(first.format.ptd.is_null());
            assert_eq!(first.sink, sink.cast());
            assert_eq!(com_call_release(first.sink), 3);
            let mut clone = null_mut::<c_void>();
            assert_eq!(invoke(items, 6, &[addr_of_mut!(clone) as u64]), S_OK);
            assert_eq!(invoke(items, 4, &[u32::MAX as u64]), S_FALSE);
            assert_eq!(invoke(items, 3, &args), S_FALSE);
            assert_eq!(n, 0);
            assert_eq!(invoke(clone, 3, &args), S_FALSE);
            assert_eq!(n, 1);
            let last = rows.read_unaligned();
            assert_eq!(last.cookie, 2);
            com_call_release(last.sink);
            assert_eq!(com_call_release(clone), 0);
            assert_eq!(invoke(items, 5, &[]), S_OK);
            assert_eq!(invoke(items, 3, &args), S_FALSE);
            assert_eq!(n, 2);
            assert_eq!((bytes[0], bytes[113]), (0xce, 0xce));
            for i in 0..2 {
                com_call_release(rows.add(i).read_unaligned().sink);
            }
            assert_eq!(com_call_release(items), 0);
            assert_eq!(SinkObj::release(sink), 0);
        }
    }

    unsafe extern "win64" fn get_data(
        this: *mut ComObj<AtomicU32>,
        fmt: *const FormatEtc,
        medium: *mut Medium,
    ) -> HRESULT {
        let f = fmt.read_unaligned();
        if f.cf != 37 || f.index != -1 || f.ptd.is_null() || f.ptd.add(12).read() != b'Q' {
            return E_FAIL;
        }
        (*this).inner.fetch_add(1, Ordering::Relaxed);
        ComObj::add_ref(this);
        medium.write_unaligned(Medium {
            tymed: 1,
            data: 0x1122usize as *mut c_void,
            release: this.cast(),
        });
        S_OK
    }

    unsafe extern "win64" fn wrong_medium(
        this: *mut ComObj<()>,
        format: *mut FormatEtc,
        out: *mut Medium,
    ) -> HRESULT {
        // The source does not own the incoming request. Trying to broaden
        // that mask must not make an unsolicited file acceptable.
        let mut raw = format.read_unaligned();
        raw.tymed = super::super::TYMED_FILE;
        if !raw.ptd.is_null() {
            raw.ptd.add(12).write(b'Z');
        }
        format.write_unaligned(raw);
        ComObj::add_ref(this);
        out.write_unaligned(Medium {
            tymed: raw.tymed,
            data: this.cast(),
            release: this.cast(),
        });
        S_OK
    }

    #[test]
    fn medium_rejects_unsolicited_file_and_balances_the_separate_owner() {
        unsafe {
            let methods = register_vtable([
                0,
                com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize,
                wrong_medium as *const () as usize,
            ]);
            let source = ComObj::new(methods.as_ptr(), ());
            let mut target = [16u8, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, b'Q', 0, 0, 0];
            let input = FormatEtc {
                cf: CF_DIB,
                aspect: 1,
                index: -1,
                tymed: 1,
                ptd: target.as_mut_ptr(),
            };
            assert!(matches!(request_medium(source.cast(), &input),
                Err(hr) if hr == 0x8004_0069u32 as HRESULT
            ));
            assert_eq!(input.tymed, 1);
            assert_eq!(target[12], b'Q');
            assert_eq!(ComObj::release(source), 0);
        }
    }

    #[test]
    fn data_advice_copies_devices_releases_media_and_survives_cookie_reuse() {
        unsafe {
            let h = holder(
                "CreateDataAdviseHolder",
                CreateDataAdviseHolder,
                IID_DATA_ADVISE,
            );
            let sink = sink();
            let table = register_vtable([
                0,
                com_add_ref::<AtomicU32> as *const () as usize,
                com_release::<AtomicU32> as *const () as usize,
                get_data as *const () as usize,
            ]);
            let source = ComObj::new(table.as_ptr(), AtomicU32::new(0));
            let mut device = [16u8, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, b'Q', 0, 0, 0];
            let mut fmt = FormatEtc {
                cf: 37,
                ptd: device.as_mut_ptr(),
                aspect: 1,
                index: -1,
                tymed: 1,
            };
            let mut cookie = 0u32;
            let mut args = [
                source as u64,
                addr_of_mut!(fmt) as u64,
                (ADVF_PRIMEFIRST | ADVF_ONLYONCE | ADVF_NODATA) as u64,
                sink as u64,
                addr_of_mut!(cookie) as u64,
            ];
            assert_eq!(invoke(h, 3, &args), S_OK);
            assert_eq!(cookie, 1);
            assert_eq!(invoke(h, 4, &[1]), OLE_E_NOCONNECTION);
            assert_eq!(SinkObj::ref_count(sink), 1);
            assert_eq!((*source).inner.load(Ordering::Relaxed), 0);

            args[2] = ADVF_ONLYONCE as u64;
            assert_eq!(invoke(h, 3, &args), S_OK);
            device[12] = b'X';
            let mut items = null_mut::<c_void>();
            assert_eq!(invoke(h, 5, &[addr_of_mut!(items) as u64]), S_OK);
            let mut row = StatData::default();
            assert_eq!(invoke(items, 3, &[1, addr_of_mut!(row) as u64, 0]), S_OK);
            assert_ne!(row.format.ptd, device.as_mut_ptr());
            assert_eq!(row.format.ptd.add(12).read(), b'Q');
            row.format.ptd.add(12).write(b'R');
            CoTaskMemFree(row.format.ptd.cast());
            com_call_release(row.sink);
            com_call_release(items);
            assert_eq!(invoke(h, 6, &[0, 0, 0]), E_POINTER);
            *(*sink).inner.replace.lock().unwrap() = Some((h as usize, cookie));
            assert_eq!(invoke(h, 6, &[source as u64, 0, 0]), S_OK);
            assert_eq!((*source).inner.load(Ordering::Relaxed), 1);
            assert_eq!(ComObj::ref_count(source), 1);
            assert_eq!(invoke(h, 6, &[0, 0, 0]), S_OK);
            assert_eq!(
                *(*sink).inner.notices.lock().unwrap(),
                [
                    Notice::Data(37, b'Q', 0, 0),
                    Notice::Data(37, b'Q', 1, 0x1122),
                    Notice::Replaced(S_OK, S_OK, 1),
                    Notice::Data(37, b'Q', 0, 0),
                ]
            );
            assert_eq!(invoke(h, 4, &[1]), S_OK);
            device[0] = 8;
            assert_eq!(invoke(h, 3, &args), 0x8004_0065u32 as i32);
            assert_eq!(cookie, 0);
            assert_eq!(device[0], 8);
            assert_eq!(SinkObj::release(sink), 0);
            assert_eq!(ComObj::release(source), 0);
            assert_eq!(com_call_release(h), 0);
        }
    }

    unsafe extern "win64" fn view_qi(
        this: *mut ComObj<()>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_VIEW_OBJECT])
    }

    unsafe extern "win64" fn draw(
        _this: *mut ComObj<()>,
        aspect: u32,
        index: i32,
        effect: usize,
        target: usize,
        device: usize,
        hdc: usize,
        bounds: *const RECT,
        window: usize,
        callback: usize,
        context: usize,
    ) -> HRESULT {
        if index != -1
            || effect | target | device | window | callback | context != 0
            || hdc != 0x1122_3344_5566
            || aspect != 1
        {
            return E_INVALIDARG;
        }
        if bounds.is_null() {
            return S_OK;
        }
        if bounds.read_unaligned() == RECT::new(-7, 8, 9, 10) {
            E_FAIL
        } else {
            E_INVALIDARG
        }
    }

    #[test]
    fn ole_draw_forwards_all_eleven_slots_and_releases_view() {
        unsafe {
            let call: unsafe extern "win64" fn(*mut c_void, u32, usize, *const RECT) -> HRESULT =
                OleDraw;
            assert_eq!(
                crate::lookup("ole32.dll", "OleDraw"),
                Some(call as *const ())
            );
            assert_eq!(call(null_mut(), 1, 1, null()), E_INVALIDARG);
            let sink = sink();
            assert_eq!(call(sink.cast(), 1, 1, null()), DV_E_NOIVIEWOBJECT);
            assert_eq!(SinkObj::release(sink), 0);
            let table = register_vtable([
                view_qi as *const () as usize,
                com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize,
                draw as *const () as usize,
            ]);
            let view = ComObj::new(table.as_ptr(), ());
            let bounds = RECT::new(-7, 8, 9, 10);
            assert_eq!(call(view.cast(), 1, 0x1122_3344_5566, null()), S_OK);
            assert_eq!(call(view.cast(), 1, 0x1122_3344_5566, &bounds), E_FAIL);
            assert_eq!(ComObj::release(view), 0);
        }
    }

    struct Source {
        formats: Vec<u16>,
        next: AtomicU32,
        status: HRESULT,
    }

    unsafe extern "win64" fn formats(
        this: *mut ComObj<Source>,
        direction: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if direction != 1 {
            return E_INVALIDARG;
        }
        if (*this).inner.status < 0 {
            return (*this).inner.status;
        }
        ComObj::add_ref(this);
        out.write_unaligned(this.cast());
        S_OK
    }

    unsafe extern "win64" fn next_format(
        this: *mut ComObj<Source>,
        count: u32,
        out: *mut FormatEtc,
        fetched: *mut u32,
    ) -> HRESULT {
        if count != 1 || !fetched.is_null() {
            return E_INVALIDARG;
        }
        let inner = &(*this).inner;
        let pos = inner.next.fetch_add(1, Ordering::Relaxed);
        let Some(&cf) = inner.formats.get(pos as usize) else {
            return S_FALSE;
        };
        out.write_unaligned(FormatEtc {
            cf,
            aspect: 1,
            index: -1,
            tymed: 1,
            ptd: null_mut(),
        });
        S_OK
    }

    #[test]
    fn ole_query_distinguishes_embedded_static_and_missing_formats() {
        unsafe {
            let query: unsafe extern "win64" fn(*mut c_void) -> HRESULT = OleQueryCreateFromData;
            assert_eq!(
                crate::lookup("ole32.dll", "OleQueryCreateFromData"),
                Some(query as *const ())
            );
            assert_eq!(query(null_mut()), E_POINTER);
            let table = register_vtable([
                0,
                com_add_ref::<Source> as *const () as usize,
                com_release::<Source> as *const () as usize,
                next_format as *const () as usize,
                0,
                0,
                0,
                0,
                formats as *const () as usize,
            ]);
            let embed = crate::strings::to_wide_z("Embed Source");
            let embed = crate::user32::misc::RegisterClipboardFormatW(embed.as_ptr()) as u16;
            assert_ne!(embed, 0);
            for (formats, status, answer) in [
                (vec![], E_FAIL, E_FAIL),
                (vec![1, 13], S_OK, S_FALSE),
                (vec![CF_DIB], S_OK, OLE_S_STATIC),
                (vec![CF_BITMAP, embed], S_OK, S_OK),
            ] {
                let source = ComObj::new(
                    table.as_ptr(),
                    Source {
                        formats,
                        next: AtomicU32::new(0),
                        status,
                    },
                );
                assert_eq!(query(source.cast()), answer);
                assert_eq!(ComObj::release(source), 0);
            }
        }
    }

    #[test]
    fn duplicate_independent_global_bitmap_and_palette_handles() {
        let _lock = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let duplicate: unsafe extern "win64" fn(HANDLE, u16, u32) -> HANDLE = OleDuplicateData;
            assert_eq!(
                crate::lookup("ole32.dll", "OleDuplicateData"),
                Some(duplicate as *const ())
            );
            assert!(duplicate(null_mut(), 1, 0).is_null());
            let src = GlobalAlloc(2, 8);
            assert!(!src.is_null());
            let original = GlobalLock(src).cast::<u64>();
            assert!(!original.is_null());
            original.write_unaligned(0x1234_5678_90ab_cdef);
            let dst = duplicate(src, CF_DIB, 0);
            assert!(!dst.is_null());
            assert_ne!(dst, src);
            let cloned = GlobalLock(dst).cast::<u64>();
            assert_eq!(cloned.read_unaligned(), original.read_unaligned());
            cloned.write_unaligned(0);
            assert_eq!(original.read_unaligned(), 0x1234_5678_90ab_cdef);
            assert!(duplicate(src, CF_ENHMETAFILE, 0).is_null());
            assert_eq!(GlobalUnlock(dst), 0);
            assert_eq!(GlobalUnlock(src), 0);
            assert!(GlobalFree(dst).is_null());
            assert!(GlobalFree(src).is_null());

            // Classic WMF header and one META_EOF record.
            let wmf = [
                1, 0, 9, 0, 0, 3, 12, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0,
            ];
            let original = gdi32::SetMetaFileBitsEx(wmf.len() as u32, wmf.as_ptr());
            assert_ne!(original, 0);
            let copy = duplicate(original as HANDLE, CF_METAFILEPICT, 0) as usize;
            assert_ne!(copy, 0);
            assert_ne!(copy, original);
            assert_ne!(gdi32::DeleteMetaFile(original), 0);
            assert_eq!(gdi32::metafile_bits(copy).as_deref(), Some(&wmf[..]));
            assert_ne!(gdi32::DeleteMetaFile(copy), 0);
            assert!(duplicate(original as HANDLE, CF_METAFILEPICT, 0).is_null());

            let pixels = [1, 2, 3, 4, 5, 6, 7, 8];
            let bitmap = gdi32::CreateBitmap(2, 1, 1, 32, pixels.as_ptr());
            assert_ne!(bitmap, 0);
            let copy = duplicate(bitmap as HANDLE, CF_BITMAP, 0) as usize;
            assert_ne!(copy, 0);
            assert_ne!(copy, bitmap);
            assert_ne!(gdi32::DeleteObject(bitmap), 0);
            let mut read = [0u8; 8];
            assert_eq!(gdi32::GetBitmapBits(copy, 8, read.as_mut_ptr()), 8);
            assert_eq!(read, pixels);
            assert_ne!(gdi32::DeleteObject(copy), 0);

            let colors = [0, 3, 2, 0, 0x11, 0x22, 0x33, 0, 0x44, 0x55, 0x66, 0];
            let palette = gdi32::CreatePalette(colors.as_ptr());
            assert_ne!(palette, 0);
            let copy = duplicate(palette as HANDLE, CF_PALETTE, 0) as usize;
            assert_ne!(copy, 0);
            assert_ne!(copy, palette);
            assert_ne!(gdi32::DeleteObject(palette), 0);
            assert_eq!(gdi32::GetPaletteEntries(copy, 0, 2, read.as_mut_ptr()), 2);
            assert_eq!(read, colors[4..]);
            assert_ne!(gdi32::DeleteObject(copy), 0);
        }
    }
    struct LinkSource {
        expected: Option<(u16, u32)>,
        calls: AtomicU32,
    }

    unsafe extern "win64" fn query_link(
        this: *mut ComObj<LinkSource>,
        format: *const FormatEtc,
    ) -> HRESULT {
        let format = format.read_unaligned();
        let source = &(*this).inner;
        source.calls.fetch_add(1, Ordering::Relaxed);
        if format.ptd.is_null()
            && format.aspect == 1
            && format.index == -1
            && source.expected == Some((format.cf, format.tymed))
        {
            S_OK
        } else {
            0x8004_0064u32 as HRESULT // DV_E_FORMATETC
        }
    }

    #[test]
    fn link_query_checks_stream_and_file_formats_without_rendering() {
        unsafe {
            let query: unsafe extern "win64" fn(*mut c_void) -> HRESULT = OleQueryLinkFromData;
            assert_eq!(
                crate::lookup("ole32.dll", "OleQueryLinkFromData"),
                Some(query as *const ())
            );
            assert_eq!(query(null_mut()), E_POINTER);
            let table = register_vtable([
                0,
                com_add_ref::<LinkSource> as *const () as usize,
                com_release::<LinkSource> as *const () as usize,
                0,
                0,
                query_link as *const () as usize,
                0,
                0,
                0,
            ]);
            let register = |name| {
                let wide = crate::strings::to_wide_z(name);
                crate::user32::misc::RegisterClipboardFormatW(wide.as_ptr()) as u16
            };
            let link = register("Link Source");
            let wide = register("FileNameW");
            let ansi = register("FileName");
            let descriptor = register("Link Source Descriptor");
            for (expected, answer, count) in [
                (Some((link, 4)), S_OK, 1),
                (Some((wide, 1)), S_OK, 2),
                (Some((ansi, 1)), S_OK, 3),
                (Some((link, 1)), S_FALSE, 3),
                (Some((descriptor, 1)), S_FALSE, 3),
                (None, S_FALSE, 3),
            ] {
                let source = ComObj::new(
                    table.as_ptr(),
                    LinkSource {
                        expected,
                        calls: AtomicU32::new(0),
                    },
                );
                assert_eq!(query(source.cast()), answer);
                assert_eq!((*source).inner.calls.load(Ordering::Relaxed), count);
                assert_eq!(ComObj::release(source), 0);
            }

            let table = register_vtable([
                0,
                com_add_ref::<Source> as *const () as usize,
                com_release::<Source> as *const () as usize,
                next_format as *const () as usize,
                0,
                0,
                0,
                0,
                formats as *const () as usize,
            ]);
            for (cf, status, answer) in [
                (wide, S_OK, S_OK),
                (ansi, S_OK, S_OK),
                (link, S_OK, S_FALSE), // This enumerator offers only HGLOBAL.
                (descriptor, S_OK, S_FALSE),
                (wide, E_FAIL, S_FALSE),
            ] {
                let source = ComObj::new(
                    table.as_ptr(),
                    Source {
                        formats: vec![1, cf],
                        next: AtomicU32::new(0),
                        status,
                    },
                );
                assert_eq!(query(source.cast()), answer);
                assert_eq!(ComObj::release(source), 0);
            }
        }
    }
}
