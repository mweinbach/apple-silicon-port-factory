//! `IMFAttributes` and `IMFMediaType` COM implementations for `mfplat.dll`.
//!
//! Shares a single `#[repr(C)]` [`AttrHeader`] across `IMFAttributes`,
//! `IMFMediaType`, and `IMFSample`, backed by a reentrant-locked
//! ([`crate::sync::ReentrantLock`]) GUID key-value store with full
//! `PROPVARIANT` round-trip support.

pub(super) mod stream;

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, read_guid, register_vtable, write_null_out,
    ComPtr, Guid, IID_IUnknown,
};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::strings::{read_wide_units_z, DEFAULT_MAX_STR_LEN};
use crate::sync::ReentrantLock;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, FALSE,
    HRESULT, S_FALSE, S_OK, TRUE,
};

use super::{
    IID_IMFAttributes, IID_IMFMediaType, MF_ATTRIBUTES_MATCH_ALL_ITEMS,
    MF_ATTRIBUTES_MATCH_INTERSECTION, MF_ATTRIBUTES_MATCH_OUR_ITEMS, MF_ATTRIBUTES_MATCH_SMALLER,
    MF_ATTRIBUTES_MATCH_THEIR_ITEMS, MF_ATTRIBUTE_BLOB, MF_ATTRIBUTE_DOUBLE, MF_ATTRIBUTE_GUID,
    MF_ATTRIBUTE_IUNKNOWN, MF_ATTRIBUTE_STRING, MF_ATTRIBUTE_UINT32, MF_ATTRIBUTE_UINT64,
    MF_E_ATTRIBUTENOTFOUND, MF_E_INVALIDTYPE, MF_MEDIATYPE_EQUAL_FORMAT_DATA,
    MF_MEDIATYPE_EQUAL_FORMAT_TYPES, MF_MEDIATYPE_EQUAL_FORMAT_USER_DATA,
    MF_MEDIATYPE_EQUAL_MAJOR_TYPES, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_MT_USER_DATA, STRSAFE_E_INSUFFICIENT_BUFFER,
};

const VT_EMPTY: u16 = 0;
const VT_R8: u16 = 5;
const VT_UNKNOWN: u16 = 13;
const VT_UI4: u16 = 19;
const VT_UI8: u16 = 21;
const VT_LPWSTR: u16 = 31;
const VT_BLOB: u16 = 65;
const VT_CLSID: u16 = 72;
const VT_VECTOR_UI1: u16 = 0x1011; // 4113

#[derive(Clone)]
enum AttrValue {
    Uint32(u32),
    Uint64(u64),
    Double(f64),
    Guid(Guid),
    String(Vec<u16>), // UTF-16 without trailing NUL
    Blob(Vec<u8>),
    Unknown(usize), // AddRef'd COM pointer (or 0 for null)
}

impl AttrValue {
    fn mf_type(&self) -> u32 {
        match self {
            AttrValue::Uint32(_) => MF_ATTRIBUTE_UINT32,
            AttrValue::Uint64(_) => MF_ATTRIBUTE_UINT64,
            AttrValue::Double(_) => MF_ATTRIBUTE_DOUBLE,
            AttrValue::Guid(_) => MF_ATTRIBUTE_GUID,
            AttrValue::String(_) => MF_ATTRIBUTE_STRING,
            AttrValue::Blob(_) => MF_ATTRIBUTE_BLOB,
            AttrValue::Unknown(_) => MF_ATTRIBUTE_IUNKNOWN,
        }
    }

    fn equals(&self, other: &AttrValue) -> bool {
        match (self, other) {
            (AttrValue::Uint32(a), AttrValue::Uint32(b)) => a == b,
            (AttrValue::Uint64(a), AttrValue::Uint64(b)) => a == b,
            (AttrValue::Double(a), AttrValue::Double(b)) => a == b,
            (AttrValue::Guid(a), AttrValue::Guid(b)) => a == b,
            (AttrValue::String(a), AttrValue::String(b)) => a == b,
            (AttrValue::Blob(a), AttrValue::Blob(b)) => a == b,
            (AttrValue::Unknown(a), AttrValue::Unknown(b)) => a == b,
            _ => false,
        }
    }

    unsafe fn release_if_unk(&self) {
        if let AttrValue::Unknown(p) = *self {
            if p != 0 {
                com_call_release(p as *mut c_void);
            }
        }
    }
}

/// Write an [`AttrValue`] into a 24-byte Win64 `PROPVARIANT` buffer.
unsafe fn write_propvariant(pv: *mut u8, val: &AttrValue) -> HRESULT {
    std::ptr::write_bytes(pv, 0, 24);
    match val {
        AttrValue::Uint32(v) => {
            std::ptr::write_unaligned(pv as *mut u16, VT_UI4);
            std::ptr::write_unaligned(pv.add(8) as *mut u32, *v);
            S_OK
        }
        AttrValue::Uint64(v) => {
            std::ptr::write_unaligned(pv as *mut u16, VT_UI8);
            std::ptr::write_unaligned(pv.add(8) as *mut u64, *v);
            S_OK
        }
        AttrValue::Double(v) => {
            std::ptr::write_unaligned(pv as *mut u16, VT_R8);
            std::ptr::write_unaligned(pv.add(8) as *mut f64, *v);
            S_OK
        }
        AttrValue::Guid(g) => {
            let mem = CoTaskMemAlloc(16) as *mut Guid;
            if mem.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(mem, *g);
            std::ptr::write_unaligned(pv as *mut u16, VT_CLSID);
            std::ptr::write_unaligned(pv.add(8) as *mut *mut Guid, mem);
            S_OK
        }
        AttrValue::String(units) => {
            let bytes = (units.len() + 1) * 2;
            let mem = CoTaskMemAlloc(bytes) as *mut u16;
            if mem.is_null() {
                return E_OUTOFMEMORY;
            }
            if !units.is_empty() {
                std::ptr::copy_nonoverlapping(units.as_ptr(), mem, units.len());
            }
            std::ptr::write_unaligned(mem.add(units.len()), 0u16);
            std::ptr::write_unaligned(pv as *mut u16, VT_LPWSTR);
            std::ptr::write_unaligned(pv.add(8) as *mut *mut u16, mem);
            S_OK
        }
        AttrValue::Blob(bytes) => {
            let mem = if bytes.is_empty() {
                std::ptr::null_mut()
            } else {
                let p = CoTaskMemAlloc(bytes.len()) as *mut u8;
                if p.is_null() {
                    return E_OUTOFMEMORY;
                }
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
                p
            };
            std::ptr::write_unaligned(pv as *mut u16, VT_VECTOR_UI1);
            std::ptr::write_unaligned(pv.add(8) as *mut u32, bytes.len() as u32);
            std::ptr::write_unaligned(pv.add(16) as *mut *mut u8, mem);
            S_OK
        }
        AttrValue::Unknown(p) => {
            if *p != 0 {
                com_call_add_ref(*p as *mut c_void);
            }
            std::ptr::write_unaligned(pv as *mut u16, VT_UNKNOWN);
            std::ptr::write_unaligned(pv.add(8) as *mut usize, *p);
            S_OK
        }
    }
}

unsafe fn copy_blob(ptr: *const u8, len: usize) -> Result<Vec<u8>, HRESULT> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if crate::kernel32::memory::IsBadReadPtr(ptr.cast(), len) != 0 {
        return Err(E_POINTER);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    data.extend_from_slice(std::slice::from_raw_parts(ptr, len));
    Ok(data)
}

/// Parse a Win64 `PROPVARIANT` (24 bytes) into an [`AttrValue`].
/// When `retain_unknown` is true, `AddRef`s any `VT_UNKNOWN` interface pointer.
unsafe fn read_propvariant(pv: *const u8, retain_unknown: bool) -> Result<AttrValue, HRESULT> {
    if pv.is_null() {
        return Err(E_POINTER);
    }
    let vt = std::ptr::read_unaligned(pv as *const u16);
    match vt {
        VT_UI4 => Ok(AttrValue::Uint32(std::ptr::read_unaligned(pv.add(8) as *const u32))),
        VT_UI8 => Ok(AttrValue::Uint64(std::ptr::read_unaligned(pv.add(8) as *const u64))),
        VT_R8 => Ok(AttrValue::Double(std::ptr::read_unaligned(pv.add(8) as *const f64))),
        VT_CLSID => {
            let p = std::ptr::read_unaligned(pv.add(8) as *const *const Guid);
            if p.is_null() {
                return Err(E_INVALIDARG);
            }
            Ok(AttrValue::Guid(std::ptr::read_unaligned(p)))
        }
        VT_LPWSTR => {
            let p = std::ptr::read_unaligned(pv.add(8) as *const *const u16);
            if p.is_null() {
                return Err(E_INVALIDARG);
            }
            Ok(AttrValue::String(read_wide_units_z(p, DEFAULT_MAX_STR_LEN)))
        }
        VT_VECTOR_UI1 | VT_BLOB => {
            let len = std::ptr::read_unaligned(pv.add(8) as *const u32) as usize;
            let p = std::ptr::read_unaligned(pv.add(16) as *const *const u8);
            if len > 0 && p.is_null() {
                return Err(E_INVALIDARG);
            }
            Ok(AttrValue::Blob(copy_blob(p, len)?))
        }
        VT_UNKNOWN => {
            let p = std::ptr::read_unaligned(pv.add(8) as *const usize);
            if retain_unknown && p != 0 {
                com_call_add_ref(p as *mut c_void);
            }
            Ok(AttrValue::Unknown(p))
        }
        VT_EMPTY => Err(MF_E_INVALIDTYPE),
        _ => Err(MF_E_INVALIDTYPE),
    }
}

/// Release any heap/COM payload owned by a temporary `PROPVARIANT`.
pub(super) unsafe fn clear_propvariant_local(pv: *mut u8) {
    let vt = std::ptr::read_unaligned(pv as *const u16);
    match vt {
        VT_CLSID | VT_LPWSTR => {
            let p = std::ptr::read_unaligned(pv.add(8) as *const *mut c_void);
            if !p.is_null() {
                CoTaskMemFree(p);
            }
        }
        VT_VECTOR_UI1 | VT_BLOB => {
            let p = std::ptr::read_unaligned(pv.add(16) as *const *mut c_void);
            if !p.is_null() {
                CoTaskMemFree(p);
            }
        }
        VT_UNKNOWN => {
            let p = std::ptr::read_unaligned(pv.add(8) as *const *mut c_void);
            if !p.is_null() {
                com_call_release(p);
            }
        }
        _ => {}
    }
    std::ptr::write_bytes(pv, 0, 24);
}

// Pin an object's reference between reading the store and calling its AddRef.
// Either AddRef or Release may call back into the store. Recursive LockStore
// does not make the inner Vec mutex reentrant.
#[derive(Clone)]
enum StoredValue {
    Value(AttrValue),
    Object(Arc<ComPtr>),
}

impl StoredValue {
    // A non-null VT_UNKNOWN is transferred with one owned reference.
    unsafe fn take(value: AttrValue) -> Self {
        if let AttrValue::Unknown(ptr) = value {
            if let Some(object) = ComPtr::from_raw(ptr as *mut c_void) {
                return Self::Object(Arc::new(object));
            }
        }
        Self::Value(value)
    }

    fn retained(self) -> AttrValue {
        match self {
            Self::Value(value) => value,
            Self::Object(object) => AttrValue::Unknown(object.as_ref().clone().into_raw() as usize),
        }
    }
}

pub(crate) struct AttrStore {
    lock: ReentrantLock,
    items: Mutex<Vec<(Guid, StoredValue)>>,
}

impl AttrStore {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            lock: ReentrantLock::new(),
            items: Mutex::new(Vec::with_capacity(cap.min(256))),
        }
    }

    unsafe fn set_item(&self, key: Guid, val: AttrValue) {
        let val = StoredValue::take(val);
        let old = self.lock.with_lock(|| {
            let mut items = self.items.lock().unwrap();
            if let Some((_, existing)) = items.iter_mut().find(|(k, _)| *k == key) {
                Some(std::mem::replace(existing, val))
            } else {
                items.push((key, val));
                None
            }
        });
        drop(old);
    }

    fn delete_item(&self, key: &Guid) {
        let old = self.lock.with_lock(|| {
            let mut items = self.items.lock().unwrap();
            let idx = items.iter().position(|(k, _)| k == key)?;
            Some(items.remove(idx))
        });
        drop(old);
    }

    fn delete_all(&self) {
        let old = self.lock.with_lock(|| std::mem::take(&mut *self.items.lock().unwrap()));
        drop(old);
    }

    unsafe fn replace_all(&self, items: Vec<(Guid, AttrValue)>) {
        let next = items.into_iter().map(|(k, v)| (k, StoredValue::take(v))).collect();
        let old = self.lock.with_lock(|| {
            std::mem::replace(&mut *self.items.lock().unwrap(), next)
        });
        drop(old);
    }

    fn get_clone(&self, key: &Guid) -> Option<AttrValue> {
        let value = self.lock.with_lock(|| {
            let items = self.items.lock().unwrap();
            items
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        });
        value.map(StoredValue::retained)
    }

    fn snapshot_keys_and_values(&self) -> Vec<(Guid, AttrValue)> {
        let snapshot = self.lock.with_lock(|| self.items.lock().unwrap().clone());
        snapshot.into_iter().map(|(k, v)| (k, v.retained())).collect()
    }
}

/// Common header for `IMFAttributes`, `IMFMediaType`, and `IMFSample` so all 30
/// attribute vtable slots share one zero-overhead implementation.
#[repr(C)]
pub(crate) struct AttrHeader {
    pub(crate) vtbl: *const usize,
    pub(crate) refs: AtomicU32,
    pub(crate) attrs: AttrStore,
}

// Private MF entry points require an actual allocation, not a copy of a
// public vtable. Serialize acquisition with retirement at the last Release.
static LIVE_ATTRIBUTES: std::sync::LazyLock<Mutex<std::collections::HashMap<usize, usize>>> =
    std::sync::LazyLock::new(Default::default);

pub(super) fn publish_attribute<T>(obj: Box<T>, vtable: &[usize]) -> *mut c_void {
    let raw = Box::into_raw(obj).cast::<c_void>();
    LIVE_ATTRIBUTES.lock().unwrap().insert(raw as usize, vtable.as_ptr() as usize);
    raw
}

pub(super) unsafe fn pin_attribute(raw: *mut c_void, vtable: &[usize]) -> Option<crate::com::ComPtr> {
    let live = LIVE_ATTRIBUTES.lock().unwrap();
    if live.get(&(raw as usize)).copied() != Some(vtable.as_ptr() as usize) {
        return None;
    }
    let header = &*raw.cast::<AttrHeader>();
    if header.vtbl != vtable.as_ptr() {
        return None;
    }
    header.refs.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
        if n == 0 { None } else { n.checked_add(1) }
    }).ok()?;
    crate::com::ComPtr::from_raw(raw)
}

#[repr(C)]
struct AttrObj {
    hdr: AttrHeader,
}

// IMF{Audio,Video}MediaType views follow Wine 12.0-rc2
// dlls/mfplat/mediatype.c, Copyright 2017 Alistair Leslie-Hughes,
// LGPL-2.1-or-later. Each has its own borrowed format block. IUnknown,
// IMFAttributes and IMFMediaType identity and all state live on the owner.
#[repr(C)]
struct MediaTypeObj {
    hdr: AttrHeader,
    audio: FormatView,
    video: FormatView,
}

#[repr(C)]
struct FormatView {
    vtbl: *const usize,
    cached: Mutex<usize>,
}

impl FormatView {
    fn new(vtbl: *const usize) -> Self {
        Self {
            vtbl,
            cached: Mutex::new(0),
        }
    }
}

impl Drop for FormatView {
    fn drop(&mut self) {
        let mem = *self.cached.get_mut().unwrap_or_else(|e| e.into_inner());
        unsafe { CoTaskMemFree(mem as *mut c_void) };
    }
}

static AUDIO_VIEW: OnceLock<[usize; 39]> = OnceLock::new();
static VIDEO_VIEW: OnceLock<[usize; 40]> = OnceLock::new();

// All inherited methods use the existing attribute implementation. A view
// is embedded within its owner and lives for exactly the same refcount.
#[inline]
unsafe fn attr_owner(this: usize) -> usize {
    if this == 0 {
        return 0;
    }
    let vt = (this as *const *const usize).read_unaligned();
    if AUDIO_VIEW.get().is_some_and(|table| vt == table.as_ptr()) {
        this - std::mem::offset_of!(MediaTypeObj, audio)
    } else if VIDEO_VIEW.get().is_some_and(|table| vt == table.as_ptr()) {
        this - std::mem::offset_of!(MediaTypeObj, video)
    } else {
        this
    }
}

unsafe extern "win64" fn format_view_get(this: usize) -> *const u8 {
    if this == 0 {
        return std::ptr::null();
    }
    let view = &*(this as *const FormatView);
    let owner = attr_owner(this) as *mut c_void;
    let mut mem = std::ptr::null_mut();
    let mut size = 0;
    let hr = if AUDIO_VIEW
        .get()
        .is_some_and(|table| view.vtbl == table.as_ptr())
    {
        super::MFCreateWaveFormatExFromMFMediaType(owner, &mut mem, &mut size, 0)
    } else {
        super::MFCreateMFVideoFormatFromMFMediaType(owner, &mut mem, &mut size)
    };
    if hr < 0 {
        return std::ptr::null();
    }
    let old = {
        let mut cached = view.cached.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *cached, mem as usize)
    };
    CoTaskMemFree(old as *mut c_void);
    mem
}

unsafe extern "win64" fn format_view_get_video_representation(
    this: usize,
    guid: *const Guid,
    out: *mut *mut c_void,
    stride: i32,
) -> HRESULT {
    super::representations::get_representation(
        this as *mut c_void,
        guid,
        out,
        (stride != 0).then_some(stride),
        true,
    )
}

fn audio_vtable() -> &'static [usize; 39] {
    AUDIO_VIEW.get_or_init(|| {
        let mut vt = [0; 39];
        vt[..38].copy_from_slice(media_type_vtable());
        vt[38] = format_view_get as *const () as usize;
        register_vtable(vt)
    })
}

fn video_vtable() -> &'static [usize; 40] {
    VIDEO_VIEW.get_or_init(|| {
        let mut vt = [0; 40];
        vt[..38].copy_from_slice(media_type_vtable());
        vt[38] = format_view_get as *const () as usize;
        vt[39] = format_view_get_video_representation as *const () as usize;
        register_vtable(vt)
    })
}

#[inline]
unsafe fn hdr_ref<'a>(this: usize) -> Option<&'a AttrHeader> {
    if this == 0 {
        None
    } else {
        Some(&*(attr_owner(this) as *const AttrHeader))
    }
}

fn is_our_attr_vtable(vt: *const usize) -> bool {
    if vt.is_null() {
        return false;
    }
    let mut slot3_bytes = [0u8; 8];
    let slot3_addr = (vt as usize).wrapping_add(3 * std::mem::size_of::<usize>()) as u64;
    if !crate::crash::safe_read(slot3_addr, &mut slot3_bytes) {
        return false;
    }
    usize::from_ne_bytes(slot3_bytes) == attr_get_item as *const () as usize
}

pub(crate) unsafe fn qi_attr_common(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
    extra_iid: Option<Guid>,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let Some(h) = hdr_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFAttributes || extra_iid.is_some_and(|e| e == iid) {
        h.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn attr_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_attr_common(this, riid, ppv, None)
}

unsafe extern "win64" fn mediatype_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    use super::format_helpers::{MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO};
    use super::representations::{IID_AUDIO_TYPE, IID_VIDEO_TYPE};

    let owner = attr_owner(this);
    let iid = read_guid(riid);
    if owner != 0 && matches!(iid, Some(IID_AUDIO_TYPE | IID_VIDEO_TYPE)) {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let mut major = Guid::ZERO;
        if attr_get_guid(owner, &MF_MT_MAJOR_TYPE, &mut major) < 0 {
            return E_NOINTERFACE;
        }
        let obj = owner as *mut MediaTypeObj;
        let view = match (iid, major) {
            (Some(IID_AUDIO_TYPE), MF_MEDIA_TYPE_AUDIO) => std::ptr::addr_of_mut!((*obj).audio),
            (Some(IID_VIDEO_TYPE), MF_MEDIA_TYPE_VIDEO) => std::ptr::addr_of_mut!((*obj).video),
            _ => return E_NOINTERFACE,
        };
        attr_add_ref(owner);
        ppv.write_unaligned(view.cast());
        return S_OK;
    }
    qi_attr_common(owner, riid, ppv, Some(IID_IMFMediaType))
}

pub(crate) unsafe extern "win64" fn attr_add_ref(this: usize) -> u32 {
    let Some(h) = hdr_ref(this) else {
        return 0;
    };
    h.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn attr_release_obj<T>(this: usize) -> u32 {
    let this = attr_owner(this);
    let Some(h) = hdr_ref(this) else {
        return 0;
    };
    let prev = h.refs.fetch_sub(1, Ordering::AcqRel);
    let next = prev.saturating_sub(1);
    if next == 0 {
        LIVE_ATTRIBUTES.lock().unwrap().remove(&this);
        drop(Box::from_raw(this as *mut T));
    }
    next
}

// ---- IMFAttributes methods (slots 3..32) ----

unsafe extern "win64" fn attr_get_item(this: usize, key: *const Guid, pv: *mut u8) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    let hr = if pv.is_null() {
        S_OK
    } else {
        write_propvariant(pv, &v)
    };
    v.release_if_unk();
    hr
}

unsafe extern "win64" fn attr_get_item_type(
    this: usize,
    key: *const Guid,
    out_type: *mut u32,
) -> HRESULT {
    if out_type.is_null() {
        return E_POINTER;
    }
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    let ty = v.mf_type();
    v.release_if_unk();
    std::ptr::write_unaligned(out_type, ty);
    S_OK
}

unsafe extern "win64" fn attr_compare_item(
    this: usize,
    key: *const Guid,
    value: *const u8,
    result: *mut BOOL,
) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(result, FALSE);
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Ok(rhs) = read_propvariant(value, false) else {
        return E_INVALIDARG;
    };
    let Some(lhs) = h.attrs.get_clone(&k) else {
        return S_OK;
    };
    let eq = lhs.equals(&rhs);
    lhs.release_if_unk();
    std::ptr::write_unaligned(result, if eq { TRUE } else { FALSE });
    S_OK
}

/// Read all items from any `IMFAttributes*` (fast-path for ours, COM vtable fallback for foreign).
unsafe fn snapshot_any_attributes(ptr: *mut c_void) -> Result<Vec<(Guid, AttrValue)>, HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    let vt = std::ptr::read_unaligned(ptr as *const *const usize);
    if is_our_attr_vtable(vt) {
        let h = &*(attr_owner(ptr as usize) as *const AttrHeader);
        return Ok(h.attrs.snapshot_keys_and_values());
    }
    // Foreign vtables may contain translated guest functions. Invoke all
    // callbacks through the registry and keep the source store unlocked.
    let mut count = 0u32;
    let hr = com_call_slot(ptr, 30, (&mut count as *mut u32) as u64, 0, 0);
    if hr < 0 {
        return Err(hr);
    }
    let mut out: Vec<(Guid, AttrValue)> = Vec::new();
    for i in 0..count {
        // An untrusted count alone must not trigger a multi-gigabyte allocation.
        if out.try_reserve(1).is_err() {
            for (_, v) in out {
                v.release_if_unk();
            }
            return Err(E_OUTOFMEMORY);
        }
        let mut g = Guid::default();
        let mut pv = [0u8; 24];
        let hr = com_call_slot(ptr, 31, u64::from(i), (&mut g as *mut Guid) as u64, pv.as_mut_ptr() as u64);
        if hr < 0 {
            for (_, v) in out {
                v.release_if_unk();
            }
            return Err(hr);
        }
        let parsed = read_propvariant(pv.as_ptr(), true);
        clear_propvariant_local(pv.as_mut_ptr());
        match parsed {
            Ok(v) => out.push((g, v)),
            Err(e) => {
                for (_, v) in out {
                    v.release_if_unk();
                }
                return Err(e);
            }
        }
    }
    Ok(out)
}

fn compare_attr_lists(
    ours: &[(Guid, AttrValue)],
    theirs: &[(Guid, AttrValue)],
    match_type: u32,
) -> Result<bool, HRESULT> {
    let subset_match = |a: &[(Guid, AttrValue)], b: &[(Guid, AttrValue)]| -> bool {
        a.iter()
            .all(|(k, v)| b.iter().find(|(bk, _)| bk == k).is_some_and(|(_, bv)| v.equals(bv)))
    };
    match match_type {
        MF_ATTRIBUTES_MATCH_OUR_ITEMS => Ok(subset_match(ours, theirs)),
        MF_ATTRIBUTES_MATCH_THEIR_ITEMS => Ok(subset_match(theirs, ours)),
        MF_ATTRIBUTES_MATCH_ALL_ITEMS => {
            Ok(ours.len() == theirs.len() && subset_match(ours, theirs))
        }
        MF_ATTRIBUTES_MATCH_INTERSECTION => Ok(ours.iter().all(|(k, v)| {
            theirs
                .iter()
                .find(|(bk, _)| bk == k)
                .is_none_or(|(_, bv)| v.equals(bv))
        })),
        MF_ATTRIBUTES_MATCH_SMALLER => {
            if ours.len() <= theirs.len() {
                Ok(subset_match(ours, theirs))
            } else {
                Ok(subset_match(theirs, ours))
            }
        }
        _ => Err(E_INVALIDARG),
    }
}

unsafe extern "win64" fn attr_compare(
    this: usize,
    theirs: *mut c_void,
    match_type: u32,
    result: *mut BOOL,
) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(result, FALSE);
    let Some(h) = hdr_ref(this) else {
        return E_INVALIDARG;
    };
    if theirs.is_null() {
        return E_INVALIDARG;
    }
    let ours = h.attrs.snapshot_keys_and_values();
    let theirs_snap = match snapshot_any_attributes(theirs) {
        Ok(v) => v,
        Err(hr) => {
            for (_, v) in ours {
                v.release_if_unk();
            }
            return hr;
        }
    };
    let cmp = compare_attr_lists(&ours, &theirs_snap, match_type);
    for (_, v) in ours {
        v.release_if_unk();
    }
    for (_, v) in theirs_snap {
        v.release_if_unk();
    }
    match cmp {
        Ok(b) => {
            std::ptr::write_unaligned(result, if b { TRUE } else { FALSE });
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn attr_get_uint32(this: usize, key: *const Guid, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    match v {
        AttrValue::Uint32(val) => {
            std::ptr::write_unaligned(out, val);
            S_OK
        }
        other => {
            other.release_if_unk();
            MF_E_INVALIDTYPE
        }
    }
}

unsafe extern "win64" fn attr_get_uint64(this: usize, key: *const Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    match v {
        AttrValue::Uint64(val) => {
            std::ptr::write_unaligned(out, val);
            S_OK
        }
        other => {
            other.release_if_unk();
            MF_E_INVALIDTYPE
        }
    }
}

unsafe extern "win64" fn attr_get_double(this: usize, key: *const Guid, out: *mut f64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    match v {
        AttrValue::Double(val) => {
            std::ptr::write_unaligned(out, val);
            S_OK
        }
        other => {
            other.release_if_unk();
            MF_E_INVALIDTYPE
        }
    }
}

unsafe extern "win64" fn attr_get_guid(this: usize, key: *const Guid, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    match v {
        AttrValue::Guid(val) => {
            std::ptr::write_unaligned(out, val);
            S_OK
        }
        other => {
            other.release_if_unk();
            MF_E_INVALIDTYPE
        }
    }
}

unsafe extern "win64" fn attr_get_string_length(
    this: usize,
    key: *const Guid,
    out_len: *mut u32,
) -> HRESULT {
    if out_len.is_null() {
        return E_POINTER;
    }
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    match v {
        AttrValue::String(units) => {
            std::ptr::write_unaligned(out_len, units.len() as u32);
            S_OK
        }
        other => {
            other.release_if_unk();
            MF_E_INVALIDTYPE
        }
    }
}

unsafe extern "win64" fn attr_get_string(
    this: usize,
    key: *const Guid,
    buf: *mut u16,
    buf_cch: u32,
    out_len: *mut u32,
) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    let AttrValue::String(units) = v else {
        v.release_if_unk();
        return MF_E_INVALIDTYPE;
    };
    if !out_len.is_null() {
        std::ptr::write_unaligned(out_len, units.len() as u32);
    }
    if buf.is_null() || (buf_cch as usize) < units.len() + 1 {
        if !buf.is_null() && buf_cch > 0 {
            std::ptr::write_unaligned(buf, 0u16);
        }
        return STRSAFE_E_INSUFFICIENT_BUFFER;
    }
    if !units.is_empty() {
        std::ptr::copy_nonoverlapping(units.as_ptr(), buf, units.len());
    }
    std::ptr::write_unaligned(buf.add(units.len()), 0u16);
    S_OK
}

unsafe extern "win64" fn attr_get_allocated_string(
    this: usize,
    key: *const Guid,
    out_ptr: *mut *mut u16,
    out_len: *mut u32,
) -> HRESULT {
    if out_ptr.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_ptr, std::ptr::null_mut());
    if !out_len.is_null() {
        std::ptr::write_unaligned(out_len, 0);
    }
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    let AttrValue::String(units) = v else {
        v.release_if_unk();
        return MF_E_INVALIDTYPE;
    };
    let mem = CoTaskMemAlloc((units.len() + 1) * 2) as *mut u16;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    if !units.is_empty() {
        std::ptr::copy_nonoverlapping(units.as_ptr(), mem, units.len());
    }
    std::ptr::write_unaligned(mem.add(units.len()), 0u16);
    std::ptr::write_unaligned(out_ptr, mem);
    if !out_len.is_null() {
        std::ptr::write_unaligned(out_len, units.len() as u32);
    }
    S_OK
}

unsafe extern "win64" fn attr_get_blob_size(
    this: usize,
    key: *const Guid,
    out_size: *mut u32,
) -> HRESULT {
    if out_size.is_null() {
        return E_POINTER;
    }
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    match v {
        AttrValue::Blob(b) => {
            std::ptr::write_unaligned(out_size, b.len() as u32);
            S_OK
        }
        other => {
            other.release_if_unk();
            MF_E_INVALIDTYPE
        }
    }
}

unsafe extern "win64" fn attr_get_blob(
    this: usize,
    key: *const Guid,
    buf: *mut u8,
    buf_size: u32,
    out_size: *mut u32,
) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    let AttrValue::Blob(bytes) = v else {
        v.release_if_unk();
        return MF_E_INVALIDTYPE;
    };
    if !out_size.is_null() {
        std::ptr::write_unaligned(out_size, bytes.len() as u32);
    }
    if (buf_size as usize) < bytes.len() {
        return STRSAFE_E_INSUFFICIENT_BUFFER;
    }
    if !bytes.is_empty() {
        if buf.is_null() {
            return E_POINTER;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    S_OK
}

unsafe extern "win64" fn attr_get_allocated_blob(
    this: usize,
    key: *const Guid,
    out_buf: *mut *mut u8,
    out_size: *mut u32,
) -> HRESULT {
    if out_buf.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_buf, std::ptr::null_mut());
    if !out_size.is_null() {
        std::ptr::write_unaligned(out_size, 0);
    }
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    let AttrValue::Blob(bytes) = v else {
        v.release_if_unk();
        return MF_E_INVALIDTYPE;
    };
    let mem = CoTaskMemAlloc(bytes.len().max(1)) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    }
    std::ptr::write_unaligned(out_buf, mem);
    if !out_size.is_null() {
        std::ptr::write_unaligned(out_size, bytes.len() as u32);
    }
    S_OK
}

unsafe extern "win64" fn attr_get_unknown(
    this: usize,
    key: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let (Some(h), Some(k), Some(iid)) = (hdr_ref(this), read_guid(key), read_guid(riid)) else {
        return E_INVALIDARG;
    };
    let Some(v) = h.attrs.get_clone(&k) else {
        return MF_E_ATTRIBUTENOTFOUND;
    };
    let AttrValue::Unknown(p) = v else {
        v.release_if_unk();
        return MF_E_INVALIDTYPE;
    };
    if p == 0 {
        return MF_E_INVALIDTYPE;
    }
    let hr = com_call_qi(p as *mut c_void, &iid, ppv);
    com_call_release(p as *mut c_void);
    hr
}

unsafe extern "win64" fn attr_set_item(this: usize, key: *const Guid, pv: *const u8) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    match read_propvariant(pv, true) {
        Ok(val) => {
            h.attrs.set_item(k, val);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn attr_delete_item(this: usize, key: *const Guid) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    h.attrs.delete_item(&k);
    S_OK
}

unsafe extern "win64" fn attr_delete_all_items(this: usize) -> HRESULT {
    let Some(h) = hdr_ref(this) else {
        return E_INVALIDARG;
    };
    h.attrs.delete_all();
    S_OK
}

unsafe extern "win64" fn attr_set_uint32(this: usize, key: *const Guid, value: u32) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    h.attrs.set_item(k, AttrValue::Uint32(value));
    S_OK
}

unsafe extern "win64" fn attr_set_uint64(this: usize, key: *const Guid, value: u64) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    h.attrs.set_item(k, AttrValue::Uint64(value));
    S_OK
}

pub(super) unsafe extern "win64" fn attr_set_double(
    this: usize,
    key: *const Guid,
    value: f64,
) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    h.attrs.set_item(k, AttrValue::Double(value));
    S_OK
}

// Slot 23 takes `f64` in Win64 slot 3 (`xmm2`) after two integer/pointer slots.
crate::win64_bridge!(fn attr_set_double(usize, *const Guid, f64) -> HRESULT);

unsafe extern "win64" fn attr_set_guid(
    this: usize,
    key: *const Guid,
    value: *const Guid,
) -> HRESULT {
    let (Some(h), Some(k), Some(v)) = (hdr_ref(this), read_guid(key), read_guid(value)) else {
        return E_INVALIDARG;
    };
    h.attrs.set_item(k, AttrValue::Guid(v));
    S_OK
}

unsafe extern "win64" fn attr_set_string(
    this: usize,
    key: *const Guid,
    value: *const u16,
) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    if value.is_null() {
        return E_INVALIDARG;
    }
    h.attrs
        .set_item(k, AttrValue::String(read_wide_units_z(value, DEFAULT_MAX_STR_LEN)));
    S_OK
}

unsafe extern "win64" fn attr_set_blob(
    this: usize,
    key: *const Guid,
    buf: *const u8,
    size: u32,
) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    if size > 0 && buf.is_null() {
        return E_POINTER;
    }
    let data = match copy_blob(buf, size as usize) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    h.attrs.set_item(k, AttrValue::Blob(data));
    S_OK
}

unsafe extern "win64" fn attr_set_unknown(
    this: usize,
    key: *const Guid,
    unk: *mut c_void,
) -> HRESULT {
    let (Some(h), Some(k)) = (hdr_ref(this), read_guid(key)) else {
        return E_INVALIDARG;
    };
    if !unk.is_null() {
        com_call_add_ref(unk);
    }
    h.attrs.set_item(k, AttrValue::Unknown(unk as usize));
    S_OK
}

unsafe extern "win64" fn attr_lock_store(this: usize) -> HRESULT {
    let Some(h) = hdr_ref(this) else {
        return E_INVALIDARG;
    };
    h.attrs.lock.lock();
    S_OK
}

unsafe extern "win64" fn attr_unlock_store(this: usize) -> HRESULT {
    let Some(h) = hdr_ref(this) else {
        return E_INVALIDARG;
    };
    if h.attrs.lock.unlock() {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn attr_get_count(this: usize, out_count: *mut u32) -> HRESULT {
    if out_count.is_null() {
        return E_POINTER;
    }
    let Some(h) = hdr_ref(this) else {
        return E_INVALIDARG;
    };
    let n = h
        .attrs
        .lock
        .with_lock(|| h.attrs.items.lock().unwrap().len() as u32);
    std::ptr::write_unaligned(out_count, n);
    S_OK
}

unsafe extern "win64" fn attr_get_item_by_index(
    this: usize,
    index: u32,
    out_key: *mut Guid,
    out_pv: *mut u8,
) -> HRESULT {
    if out_key.is_null() {
        return E_POINTER;
    }
    let Some(h) = hdr_ref(this) else {
        return E_INVALIDARG;
    };
    let entry = h.attrs.lock.with_lock(|| {
        let items = h.attrs.items.lock().unwrap();
        items.get(index as usize).cloned()
    });
    let Some((k, v)) = entry else {
        return E_INVALIDARG;
    };
    let v = v.retained();
    std::ptr::write_unaligned(out_key, k);
    let hr = if out_pv.is_null() {
        S_OK
    } else {
        write_propvariant(out_pv, &v)
    };
    v.release_if_unk();
    hr
}

unsafe extern "win64" fn attr_copy_all_items(this: usize, dest: *mut c_void) -> HRESULT {
    let Some(h) = hdr_ref(this) else {
        return E_INVALIDARG;
    };
    if dest.is_null() {
        return E_POINTER;
    }
    if dest as usize == this || std::ptr::eq(h, dest.cast::<AttrHeader>()) {
        return S_OK;
    }
    let snap = h.attrs.snapshot_keys_and_values();
    let dst_vt = std::ptr::read_unaligned(dest as *const *const usize);
    if is_our_attr_vtable(dst_vt) {
        let dh = &*(attr_owner(dest as usize) as *const AttrHeader);
        dh.attrs.replace_all(snap);
        return S_OK;
    }
    let hr = com_call_slot(dest, 20, 0, 0, 0);
    if hr < 0 {
        for (_, v) in snap {
            v.release_if_unk();
        }
        return hr;
    }
    let mut final_hr = S_OK;
    for (k, v) in snap {
        let mut pv = [0u8; 24];
        let whr = write_propvariant(pv.as_mut_ptr(), &v);
        v.release_if_unk();
        if whr < 0 {
            final_hr = whr;
            continue;
        }
        let shr = com_call_slot(dest, 18, (&k as *const Guid) as u64, pv.as_ptr() as u64, 0);
        clear_propvariant_local(pv.as_mut_ptr());
        if shr < 0 && final_hr == S_OK {
            final_hr = shr;
        }
    }
    final_hr
}

pub(crate) fn fill_attr_slots<T>(qi: usize) -> [usize; 33] {
    [
        qi,
        attr_add_ref as *const () as usize,
        attr_release_obj::<T> as *const () as usize,
        attr_get_item as *const () as usize,
        attr_get_item_type as *const () as usize,
        attr_compare_item as *const () as usize,
        attr_compare as *const () as usize,
        attr_get_uint32 as *const () as usize,
        attr_get_uint64 as *const () as usize,
        attr_get_double as *const () as usize,
        attr_get_guid as *const () as usize,
        attr_get_string_length as *const () as usize,
        attr_get_string as *const () as usize,
        attr_get_allocated_string as *const () as usize,
        attr_get_blob_size as *const () as usize,
        attr_get_blob as *const () as usize,
        attr_get_allocated_blob as *const () as usize,
        attr_get_unknown as *const () as usize,
        attr_set_item as *const () as usize,
        attr_delete_item as *const () as usize,
        attr_delete_all_items as *const () as usize,
        attr_set_uint32 as *const () as usize,
        attr_set_uint64 as *const () as usize,
        crate::bridge_entry!(attr_set_double) as usize,
        attr_set_guid as *const () as usize,
        attr_set_string as *const () as usize,
        attr_set_blob as *const () as usize,
        attr_set_unknown as *const () as usize,
        attr_lock_store as *const () as usize,
        attr_unlock_store as *const () as usize,
        attr_get_count as *const () as usize,
        attr_get_item_by_index as *const () as usize,
        attr_copy_all_items as *const () as usize,
    ]
}

fn attr_vtable() -> &'static [usize; 33] {
    static VTBL: OnceLock<[usize; 33]> = OnceLock::new();
    VTBL.get_or_init(|| register_vtable(fill_attr_slots::<AttrObj>(attr_qi as *const () as usize)))
}

pub(super) unsafe fn create_attributes(
    pp_mf_attributes: *mut *mut c_void,
    c_initial_size: u32,
) -> HRESULT {
    if pp_mf_attributes.is_null() {
        return E_POINTER;
    }
    let obj = Box::new(AttrObj {
        hdr: AttrHeader {
            vtbl: attr_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(c_initial_size as usize),
        },
    });
    std::ptr::write_unaligned(pp_mf_attributes, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// ============================================================================
// IMFMediaType (inherits IMFAttributes, slots 33..37)
// ============================================================================

unsafe extern "win64" fn mediatype_get_major_type(this: usize, out: *mut Guid) -> HRESULT {
    attr_get_guid(this, &MF_MT_MAJOR_TYPE, out)
}

unsafe extern "win64" fn mediatype_is_compressed_format(this: usize, out: *mut BOOL) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(h) = hdr_ref(this) else {
        return E_INVALIDARG;
    };
    let uncompressed = match h.attrs.get_clone(&MF_MT_ALL_SAMPLES_INDEPENDENT) {
        Some(AttrValue::Uint32(v)) => v != 0,
        Some(other) => {
            other.release_if_unk();
            false
        }
        None => false,
    };
    std::ptr::write_unaligned(out, if uncompressed { FALSE } else { TRUE });
    S_OK
}

unsafe extern "win64" fn mediatype_is_equal(
    this: usize,
    other: *mut c_void,
    out_flags: *mut u32,
) -> HRESULT {
    if other.is_null() || out_flags.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out_flags, 0);
    let Some(h) = hdr_ref(this) else {
        return E_INVALIDARG;
    };
    let ours = h.attrs.snapshot_keys_and_values();
    let theirs = match snapshot_any_attributes(other) {
        Ok(v) => v,
        Err(hr) => {
            for (_, v) in ours {
                v.release_if_unk();
            }
            return hr;
        }
    };
    fn find_attr<'a>(list: &'a [(Guid, AttrValue)], key: &Guid) -> Option<&'a AttrValue> {
        list.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    let (Some(our_major), Some(their_major)) = (
        find_attr(&ours, &MF_MT_MAJOR_TYPE),
        find_attr(&theirs, &MF_MT_MAJOR_TYPE),
    ) else {
        for (_, v) in ours {
            v.release_if_unk();
        }
        for (_, v) in theirs {
            v.release_if_unk();
        }
        return E_INVALIDARG;
    };
    let mut flags = 0u32;
    if our_major.equals(their_major) {
        flags |= MF_MEDIATYPE_EQUAL_MAJOR_TYPES;
    }
    let sub_eq = match (
        find_attr(&ours, &MF_MT_SUBTYPE),
        find_attr(&theirs, &MF_MT_SUBTYPE),
    ) {
        (None, None) => true,
        (Some(a), Some(b)) => a.equals(b),
        _ => false,
    };
    if sub_eq {
        flags |= MF_MEDIATYPE_EQUAL_FORMAT_TYPES;
    }
    let user_eq = match (
        find_attr(&ours, &MF_MT_USER_DATA),
        find_attr(&theirs, &MF_MT_USER_DATA),
    ) {
        (None, None) => true,
        (Some(a), Some(b)) => a.equals(b),
        _ => false,
    };
    if user_eq {
        flags |= MF_MEDIATYPE_EQUAL_FORMAT_USER_DATA;
    }
    let is_format_data_key = |k: &Guid| {
        *k != MF_MT_MAJOR_TYPE && *k != MF_MT_SUBTYPE && *k != MF_MT_USER_DATA
    };
    let format_data_eq = {
        let ours_f: Vec<_> = ours.iter().filter(|(k, _)| is_format_data_key(k)).collect();
        let theirs_f: Vec<_> = theirs.iter().filter(|(k, _)| is_format_data_key(k)).collect();
        ours_f.len() == theirs_f.len()
            && ours_f.iter().all(|(k, v)| {
                theirs_f
                    .iter()
                    .find(|(bk, _)| bk == k)
                    .is_some_and(|(_, bv)| v.equals(bv))
            })
    };
    if format_data_eq {
        flags |= MF_MEDIATYPE_EQUAL_FORMAT_DATA;
    }
    for (_, v) in ours {
        v.release_if_unk();
    }
    for (_, v) in theirs {
        v.release_if_unk();
    }
    std::ptr::write_unaligned(out_flags, flags);
    const ALL_EQUAL: u32 = MF_MEDIATYPE_EQUAL_MAJOR_TYPES
        | MF_MEDIATYPE_EQUAL_FORMAT_TYPES
        | MF_MEDIATYPE_EQUAL_FORMAT_DATA
        | MF_MEDIATYPE_EQUAL_FORMAT_USER_DATA;
    if flags == ALL_EQUAL {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn mediatype_get_representation(
    this: usize,
    guid_repr: *const Guid,
    out_repr: *mut *mut c_void,
) -> HRESULT {
    let video_view = this != 0 && VIDEO_VIEW.get().is_some_and(|table| {
        (this as *const *const usize).read_unaligned() == table.as_ptr()
    });
    super::representations::get_representation(
        this as *mut c_void, guid_repr, out_repr, None, video_view,
    )
}

unsafe extern "win64" fn mediatype_free_representation(
    _this: usize,
    _guid_repr: *const Guid,
    repr: *const c_void,
) -> HRESULT {
    super::representations::free_representation(repr)
}

pub(super) fn media_type_vtable() -> &'static [usize; 38] {
    static VTBL: OnceLock<[usize; 38]> = OnceLock::new();
    VTBL.get_or_init(|| {
        let base = fill_attr_slots::<MediaTypeObj>(mediatype_qi as *const () as usize);
        let mut full = [0usize; 38];
        full[..33].copy_from_slice(&base);
        full[33] = mediatype_get_major_type as *const () as usize;
        full[34] = mediatype_is_compressed_format as *const () as usize;
        full[35] = mediatype_is_equal as *const () as usize;
        full[36] = mediatype_get_representation as *const () as usize;
        full[37] = mediatype_free_representation as *const () as usize;
        register_vtable(full)
    })
}

pub(super) unsafe fn create_media_type(pp_mf_type: *mut *mut c_void) -> HRESULT {
    if pp_mf_type.is_null() {
        return E_POINTER;
    }
    let obj = Box::new(MediaTypeObj {
        hdr: AttrHeader {
            vtbl: media_type_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(16),
        },
        audio: FormatView::new(audio_vtable().as_ptr()),
        video: FormatView::new(video_vtable().as_ptr()),
    });
    std::ptr::write_unaligned(pp_mf_type, publish_attribute(obj, media_type_vtable()));
    S_OK
}

// Attribute-store format and media type wrapping adapted from Wine 12.0-rc2
// dlls/mfplat/main.c (Copyright 2014 Austin English) and mediatype.c
// (Copyright 2017 Alistair Leslie-Hughes), LGPL-2.1-or-later.
const STORE_MAGIC: u32 = 0x494d_4641;
const STORE_HEADER_SIZE: u32 = 8;
const STORE_ITEM_SIZE: u32 = 32;
const WRAPPED_TYPE: Guid = crate::com::guid("4d3f7b23-d02f-4e6c-9bee-e4bf2c6c695d");

pub(super) struct AttributeBlob {
    pub(super) size: u32,
    items: Vec<(Guid, AttrValue)>,
}

impl AttributeBlob {
    // Keep the size and data from the same snapshot, even if another thread
    // mutates the source. Unknowns reserve space but never go on the wire.
    pub(super) unsafe fn snapshot(source: *mut c_void) -> Result<Self, HRESULT> {
        if source.is_null() {
            return Err(E_POINTER);
        }
        if is_our_attr_vtable(source.cast::<*const usize>().read_unaligned()) {
            let store = &(*(attr_owner(source as usize) as *const AttrHeader)).attrs;
            return store.lock.with_lock(|| {
                let items = store.items.lock().unwrap();
                let mut blob = Self::new(items.len() as u32)?;
                for (key, item) in items.iter() {
                    if let StoredValue::Value(item) = item {
                        blob.push(*key, item.clone())?;
                    }
                }
                Ok(blob)
            });
        }
        // External IMFAttributes implementations need not share AttrHeader.
        let hr = com_call_slot(source, 28, 0, 0, 0); // LockStore
        if hr < 0 {
            return Err(hr);
        }
        let result = Self::snapshot_external(source);
        let hr = com_call_slot(source, 29, 0, 0, 0);
        if hr < 0 && result.is_ok() {
            return Err(hr);
        }
        result
    }

    fn new(count: u32) -> Result<Self, HRESULT> {
        let size = count
            .checked_mul(STORE_ITEM_SIZE)
            .and_then(|v| v.checked_add(STORE_HEADER_SIZE))
            .ok_or(E_OUTOFMEMORY)?;
        Ok(Self { size, items: Vec::new() })
    }

    fn push(&mut self, key: Guid, value: AttrValue) -> Result<(), HRESULT> {
        let extra = match &value {
            AttrValue::Unknown(_) => return Ok(()),
            AttrValue::Guid(_) => 16,
            AttrValue::String(units) => (units.len() + 1) * 2,
            AttrValue::Blob(bytes) => bytes.len(),
            _ => 0,
        };
        let extra = u32::try_from(extra).map_err(|_| E_OUTOFMEMORY)?;
        self.size = self.size.checked_add(extra).ok_or(E_OUTOFMEMORY)?;
        self.items.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.items.push((key, value));
        Ok(())
    }

    unsafe fn snapshot_external(source: *mut c_void) -> Result<Self, HRESULT> {
        let mut count = 0u32;
        let hr = com_call_slot(source, 30, (&mut count as *mut u32) as u64, 0, 0);
        if hr < 0 {
            return Err(hr);
        }
        let mut blob = Self::new(count)?;
        for index in 0..count {
            let mut key = Guid::ZERO;
            let mut pv = [0u64; 3];
            let hr = com_call_slot(
                source,
                31,
                index as u64,
                (&mut key as *mut Guid) as u64,
                pv.as_mut_ptr() as u64,
            );
            if hr < 0 {
                return Err(hr);
            }
            // A foreign GetItemByIndex may report a BLOB larger than the
            // remaining wire representation. Reject it before allocation.
            let value = if matches!(pv[0] as u16, VT_VECTOR_UI1 | VT_BLOB)
                && blob.size.checked_add(pv[1] as u32).is_none()
            {
                Err(E_OUTOFMEMORY)
            } else {
                read_propvariant(pv.as_ptr().cast(), false)
            };
            clear_propvariant_local(pv.as_mut_ptr().cast());
            blob.push(key, value?)?;
        }
        Ok(blob)
    }

    pub(super) unsafe fn write(&self, out: *mut u8, capacity: u32) -> HRESULT {
        if capacity < self.size {
            return super::MF_E_BUFFERTOOSMALL;
        }
        if out.is_null() || crate::kernel32::memory::IsBadWritePtr(out.cast(), self.size as usize) != 0 {
            return E_POINTER;
        }
        out.cast::<u32>().write_unaligned(STORE_MAGIC);
        out.add(4).cast::<u32>().write_unaligned(self.items.len() as u32);
        let mut tail = self.size as usize;
        for (index, (key, value)) in self.items.iter().enumerate() {
            let item = out.add(STORE_HEADER_SIZE as usize + index * STORE_ITEM_SIZE as usize);
            item.cast::<Guid>().write_unaligned(*key);
            item.add(16).cast::<u64>().write_unaligned(value.mf_type() as u64);
            let data = item.add(24);
            let (ptr, len, terminated) = match value {
                AttrValue::Uint32(v) => {
                    data.cast::<u64>().write_unaligned(*v as u64);
                    continue;
                }
                AttrValue::Uint64(v) => {
                    data.cast::<u64>().write_unaligned(*v);
                    continue;
                }
                AttrValue::Double(v) => {
                    data.cast::<u64>().write_unaligned(v.to_bits());
                    continue;
                }
                AttrValue::Guid(v) => ((v as *const Guid).cast::<u8>(), 16, false),
                AttrValue::String(v) => (v.as_ptr().cast::<u8>(), v.len() * 2, true),
                AttrValue::Blob(v) => (v.as_ptr(), v.len(), false),
                AttrValue::Unknown(_) => unreachable!(),
            };
            let size = len + if terminated { 2 } else { 0 };
            tail -= size;
            data.cast::<u32>().write_unaligned(size as u32);
            data.add(4).cast::<u32>().write_unaligned(tail as u32);
            std::ptr::copy_nonoverlapping(ptr, out.add(tail), len);
            if terminated {
                out.add(tail + len).cast::<u16>().write_unaligned(0);
            }
        }
        S_OK
    }
}

// Validate all records and copy any pointed-to data before modifying the target.
// This also permits the source blob to belong to the destination store.
unsafe fn decode_blob(
    data: *const u8,
    size: u32,
    allow_empty_blobs: bool,
) -> Result<Vec<(Guid, AttrValue)>, HRESULT> {
    use super::E_UNEXPECTED;
    if size < STORE_HEADER_SIZE {
        return Err(E_INVALIDARG);
    }
    if crate::kernel32::memory::IsBadReadPtr(data.cast(), size as usize) != 0 {
        return Err(E_POINTER);
    }
    if data.cast::<u32>().read_unaligned() != STORE_MAGIC {
        return Err(E_UNEXPECTED);
    }
    let count = data.add(4).cast::<u32>().read_unaligned();
    if count > (size - STORE_HEADER_SIZE) / STORE_ITEM_SIZE {
        return Err(E_INVALIDARG);
    }
    let table_end = STORE_HEADER_SIZE + count * STORE_ITEM_SIZE;
    let mut remaining = size - table_end;
    let mut items = Vec::new();
    let mut keys = std::collections::HashMap::new();
    for i in 0..count {
        let item = data.add((STORE_HEADER_SIZE + STORE_ITEM_SIZE * i) as usize);
        let key = item.cast::<Guid>().read_unaligned();
        let ty = item.add(16).cast::<u64>().read_unaligned();
        let ty = u32::try_from(ty).map_err(|_| E_UNEXPECTED)?;
        let payload = item.add(24);
        let value = match ty {
            MF_ATTRIBUTE_UINT32 => AttrValue::Uint32(payload.cast::<u32>().read_unaligned()),
            MF_ATTRIBUTE_UINT64 => AttrValue::Uint64(payload.cast::<u64>().read_unaligned()),
            MF_ATTRIBUTE_DOUBLE => AttrValue::Double(payload.cast::<f64>().read_unaligned()),
            MF_ATTRIBUTE_GUID | MF_ATTRIBUTE_STRING | MF_ATTRIBUTE_BLOB => {
                let len = payload.cast::<u32>().read_unaligned();
                let offset = payload.add(4).cast::<u32>().read_unaligned();
                if offset < table_end || offset > size || len > size - offset {
                    return Err(E_UNEXPECTED);
                }
                // Repeated offsets must not amplify a small blob into an
                // unbounded number of copies during decoding.
                remaining = remaining.checked_sub(len).ok_or(E_UNEXPECTED)?;
                let ptr = data.add(offset as usize);
                match ty {
                    MF_ATTRIBUTE_GUID if len == 16 => {
                        AttrValue::Guid(ptr.cast::<Guid>().read_unaligned())
                    }
                    MF_ATTRIBUTE_STRING if len >= 2 && len % 2 == 0 => {
                        if ptr.add(len as usize - 2).cast::<u16>().read_unaligned() != 0 {
                            return Err(E_UNEXPECTED);
                        }
                        let text = read_wide_units_z(ptr.cast(), (len / 2) as usize);
                        AttrValue::String(text)
                    }
                    MF_ATTRIBUTE_BLOB if len != 0 || allow_empty_blobs => {
                        let mut bytes = Vec::new();
                        bytes.try_reserve_exact(len as usize).map_err(|_| E_OUTOFMEMORY)?;
                        bytes.extend_from_slice(std::slice::from_raw_parts(ptr, len as usize));
                        AttrValue::Blob(bytes)
                    }
                    _ => return Err(E_UNEXPECTED),
                }
            }
            _ => return Err(E_UNEXPECTED),
        };
        if let Some(&index) = keys.get(&key) {
            items[index] = (key, value);
        } else {
            keys.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            items.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            keys.insert(key, items.len());
            items.push((key, value));
        }
    }
    Ok(items)
}

// Only used for fresh native objects from the descriptor and media type
// factories. The stream format permits empty blobs, unlike the public blob API.
pub(super) unsafe fn load_descriptor_values(
    object: &ComPtr,
    data: &[u8],
) -> Result<(), HRESULT> {
    let items = decode_blob(data.as_ptr(), data.len() as u32, true)?;
    let store = &(*object.as_ptr().cast::<AttrHeader>()).attrs;
    store.replace_all(items);
    Ok(())
}

pub(super) unsafe fn init_from_blob(dest: *mut c_void, data: *const u8, size: u32) -> HRESULT {
    if dest.is_null() || data.is_null() {
        return E_POINTER;
    }
    let items = match decode_blob(data, size, false) {
        Ok(items) => items,
        Err(hr) => return hr,
    };
    if is_our_attr_vtable(dest.cast::<*const usize>().read_unaligned()) {
        let store = &(*(attr_owner(dest as usize) as *const AttrHeader)).attrs;
        store.replace_all(items);
        return S_OK;
    }
    let hr = com_call_slot(dest, 20, 0, 0, 0); // DeleteAllItems
    if hr < 0 {
        return hr;
    }
    for (key, value) in items {
        let mut pv = [0u64; 3];
        let hr = write_propvariant(pv.as_mut_ptr().cast(), &value);
        if hr < 0 {
            return hr;
        }
        let hr = com_call_slot(dest, 18, (&key as *const Guid) as u64, pv.as_ptr() as u64, 0);
        clear_propvariant_local(pv.as_mut_ptr().cast());
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

pub(super) unsafe fn wrap_media_type(
    original: *mut c_void,
    major: *const Guid,
    subtype: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || major.is_null() || subtype.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let blob = match AttributeBlob::snapshot(original) {
        Ok(blob) => blob,
        Err(hr) => return hr,
    };
    let mut bytes = Vec::<u8>::new();
    if bytes.try_reserve_exact(blob.size as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    bytes.resize(blob.size as usize, 0);
    let hr = blob.write(bytes.as_mut_ptr(), blob.size);
    if hr < 0 {
        return hr;
    }
    let mut media = std::ptr::null_mut();
    let hr = create_media_type(&mut media);
    if hr < 0 {
        return hr;
    }
    let store = &(*media.cast::<AttrHeader>()).attrs;
    store.set_item(MF_MT_MAJOR_TYPE, AttrValue::Guid(major.read_unaligned()));
    store.set_item(MF_MT_SUBTYPE, AttrValue::Guid(subtype.read_unaligned()));
    store.set_item(WRAPPED_TYPE, AttrValue::Blob(bytes));
    out.write_unaligned(media);
    S_OK
}

pub(super) unsafe fn unwrap_media_type(wrapper: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut data: *mut u8 = std::ptr::null_mut();
    let mut size = 0u32;
    let hr = com_call_slot(
        wrapper,
        16,
        (&WRAPPED_TYPE as *const Guid) as u64,
        (&mut data as *mut *mut u8) as u64,
        (&mut size as *mut u32) as u64,
    );
    if hr < 0 {
        return hr;
    }
    let mut media = std::ptr::null_mut();
    let mut hr = create_media_type(&mut media);
    if hr >= 0 {
        hr = init_from_blob(media, data, size);
        if hr >= 0 {
            out.write_unaligned(media);
        } else {
            com_call_release(media);
        }
    }
    CoTaskMemFree(data.cast());
    hr
}
