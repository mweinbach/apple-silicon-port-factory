//! Verified retail x64 `propsys.dll` ordinal-only property-provider and
//! property-description-list factories:
//! - `#400` `PSCreatePropertyProvider` (`CPropertyProvider`, RVA `0x2e6a0`)
//! - `#415` `PSCreateAggregatePropertyProvider` (`CAggregatePropertyProvider`, RVA `0x69b70`)
//! - `#416` `PSCreatePropertyDescriptionList` (`CPropertyDescriptionList`, RVA `0x5dda0`)
//!
//! Static ABI, QITAB, vtable, and method contracts verified across 8 historical
//! Microsoft retail x64 `propsys.dll` + matching MS PDB pairs
//! (`7.00.10240.17184` through `7.0.28000.1643`, including reference build
//! `7.0.26100.712` SHA-256
//! `082a5485522a4cfa9189edd7683b27b7325810242c04673c74c1dcbc90609c29`).
//!
//! Strictly guest-local: operates only on existing guest `IPropertyStore`,
//! `IPropertyStoreCache`, `INamedPropertyStore`, `IPropertyStoreCapabilities`,
//! `IPropertyDescription`, `IPropertyKeyStore`, and `IShellItemArray`/`IShellItem2`
//! objects with private host-side live object identities, per-operation `Arc`
//! pins, bounded recursion and allocations, checked unaligned reads, output
//! revalidation, and validated variant handling with rollback.
//!
//! `ord315` forwards the direct branch of `#417` (RVA `0x2d4f0`) to `#400`;
//! outside its bypass flags it requires `CItemFallbackPropertyStore` (86
//! `CCalc*` calculated-property helpers) and `CPropertyStoreOverFolder`
//! (`IShellFolder2::GetDetailsEx`/`GetDetailsOf`/PIDL cloning).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{IID_IMarshal, IID_IShellItem2};
use crate::kernel32::memory::inaccessible;
use crate::misc::ole32::CoCreateFreeThreadedMarshaler;
use crate::misc::oleaut32::SysFreeString;
use std::cell::Cell;
use std::cmp::Ordering as CmpOrdering;
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut};

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const INPLACE_S_TRUNCATED: HRESULT = 0x0004_01A0u32 as i32;
const TYPE_E_TYPEMISMATCH: HRESULT = 0x8002_8CA0u32 as i32;
const TYPE_E_OUTOFBOUNDS: HRESULT = 0x8002_8CA1u32 as i32;
const DISP_E_NOTACOLLECTION: u32 = 0x8002_0011u32;

const VT_CY: u16 = 6;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_UNKNOWN: u16 = 13;
const VT_DECIMAL: u16 = 14;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_STREAM: u16 = 66;
const VT_STORAGE: u16 = 67;
const VT_STREAMED_OBJECT: u16 = 68;
const VT_STORED_OBJECT: u16 = 69;
const VT_BLOB_OBJECT: u16 = 70;
const VT_CF: u16 = 71;
const VT_VERSIONED_STREAM: u16 = 73;
const VT_BSTR_BLOB: u16 = 0x0FFF;

const PSC_NOTINSOURCE: u32 = 1;
const PSC_DIRTY: u32 = 2;
const PDTF_ISGROUP: u32 = 0x0004;
const PVCU_DAY: i32 = 4;

const MAX_WCHARS: usize = 65_536;
const MAX_PROVIDERS: usize = 4_096;
const MAX_DESC_LIST: usize = 4_096;
const MAX_MULTI_VALUES: usize = 16_384;
const MAX_BLOB_BYTES: usize = 16 << 20;
const MAX_LIVE_OBJECTS: usize = 4_096;
const MAX_CALLBACK_DEPTH: u32 = 16;
const MAX_PV_DEPTH: u32 = 16;
const MAX_OPTIMISTIC_RETRIES: usize = 8;

const IID_IPROPERTY_PROVIDER: Guid = guid("44140b42-9155-4d7a-b952-55779d778b7b");
const IID_IPROPERTY_STORE_INIT: Guid = guid("f06a4b42-ca85-47fd-a35c-cc3c458938db");
const IID_IOBJECT_PROVIDER: Guid = guid("a6087428-3be3-4d73-b308-7c04a540bf1a");
const IID_IPROPERTY_STORE_WITH_DIAGNOSTIC: Guid = guid("cd0188d2-aec9-4c3b-8b58-b79ce800d0b6");
const IID_IOBJECT_WITH_CLASS_IDENTITY: Guid = guid("37941ab6-dadc-47a5-8f42-3f9ee5966224");
const IID_IINITIALIZE_WITH_DELEGATE: Guid = guid("465a756d-45ad-4305-85fd-d3321650f3b7");
const IID_ISET_FILE_CHANGE_SOURCE_INFO: Guid = guid("82ded34b-5e4c-48c8-8f58-c58064db7f41");

const IID_IPROPERTY_VALUE: Guid = guid("7af7f355-1066-4e17-b1f2-19fe2f099cd2");
const IID_IPROPERTY_VALUE_IMPL: Guid = guid("fc0ca0a7-c316-4fd2-9031-3e628e6d4f23");
const IID_IMULTIPLE_VALUES: Guid = guid("ad4ae633-00bf-4bb6-b527-91a0e28a6c78");

const IID_IPROPERTY_STORE_CONTAINER: Guid = guid("dc6044c7-1606-4b00-b43d-a5f461c76766");
const IID_IINITIALIZE_WITH_PROPERTY_STORES: Guid = guid("b8158717-9161-46fd-b8d2-26d42185bc69");
const IID_IINITIALIZE_WITH_ITEM_ARRAY_AND_GPS_FLAGS: Guid =
    guid("8c59322f-f915-4757-9925-4fb4df1dd7d7");

const IID_IPROPERTY_DESCRIPTION_LIST: Guid = guid("1f9fc1d0-c39b-4b26-817f-011967d3440e");
const IID_IPROPERTY_DESCRIPTION_LIST_INIT: Guid = guid("1c943eb9-337c-46de-a85a-77942b039099");
const IID_IPROPERTY_KEY_STORE: Guid = guid("75bd59aa-f23b-4963-aba4-0b355752a91b");
const IID_ISET_PROPERTY_DESCRIPTION_LIST: Guid = guid("706db0c9-ebd7-4b5e-82cc-0fe1b932f455");
const IID_IENUM_UNKNOWN: Guid = guid("00000100-0000-0000-c000-000000000046");

const PSGUID_FOLDER_COLUMNID: Guid = guid("9e5e05ac-1936-4a75-94f7-4704b8b01923");

// ---------------------------------------------------------------------------
// Checked guest memory, bounded recursion, private live identities & COM refs
// ---------------------------------------------------------------------------

#[inline]
unsafe fn readable(ptr: *const u8, len: usize) -> bool {
    len > 0
        && (ptr as usize).checked_add(len).is_some()
        && crate::user32::guest::valid(ptr as usize, len, false)
}

#[inline]
pub(super) unsafe fn writable(ptr: *mut u8, len: usize) -> bool {
    len > 0
        && (ptr as usize).checked_add(len).is_some()
        && crate::user32::guest::valid(ptr as usize, len, true)
}

#[inline]
fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

#[inline]
unsafe fn read_checked_guid(ptr: *const Guid) -> Option<Guid> {
    if !readable(ptr.cast(), size_of::<Guid>()) {
        return None;
    }
    Some(ptr.read_unaligned())
}

#[inline]
unsafe fn read_checked_pkey(ptr: *const u8) -> Option<PropertyKey> {
    if !readable(ptr, size_of::<PropertyKey>()) {
        return None;
    }
    Some(ptr.cast::<PropertyKey>().read_unaligned())
}

unsafe fn read_bounded_wide(ptr: LPCWSTR, max_units: usize) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let base = ptr as usize;
    if base <= u16::MAX as usize {
        return Err(E_POINTER);
    }
    let limit = crate::heap::size(ptr.cast_mut().cast()).unwrap_or(usize::MAX);
    let mut out = Vec::new();
    for i in 0..=max_units {
        let Some(offset) = i.checked_mul(2) else {
            return Err(E_POINTER);
        };
        let Some(end_off) = offset.checked_add(2) else {
            return Err(E_POINTER);
        };
        if end_off > limit {
            return Err(E_POINTER);
        }
        let Some(addr) = base.checked_add(offset) else {
            return Err(E_POINTER);
        };
        if addr.checked_add(2).is_none() || inaccessible(addr, 2, false).is_some() {
            return Err(E_POINTER);
        }
        let ch = (addr as *const u16).read_unaligned();
        if ch == 0 {
            return Ok(out);
        }
        if i == max_units {
            return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
        }
        out.push(ch);
    }
    Err(STRSAFE_E_INSUFFICIENT_BUFFER)
}

unsafe fn validate_bounded_ansi(ptr: *const u8, max_bytes: usize) -> Result<(), HRESULT> {
    if ptr.is_null() {
        return Ok(());
    }
    let base = ptr as usize;
    if base <= u16::MAX as usize {
        return Err(E_POINTER);
    }
    let limit = crate::heap::size(ptr.cast_mut().cast()).unwrap_or(usize::MAX);
    for i in 0..=max_bytes {
        let Some(end_off) = i.checked_add(1) else {
            return Err(E_POINTER);
        };
        if end_off > limit {
            return Err(E_POINTER);
        }
        let Some(addr) = base.checked_add(i) else {
            return Err(E_POINTER);
        };
        if addr.checked_add(1).is_none() || inaccessible(addr, 1, false).is_some() {
            return Err(E_POINTER);
        }
        if *(addr as *const u8) == 0 {
            return Ok(());
        }
        if i == max_bytes {
            return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
        }
    }
    Err(STRSAFE_E_INSUFFICIENT_BUFFER)
}

unsafe fn validate_bstr(ptr: *const u16) -> Result<(), HRESULT> {
    if ptr.is_null() {
        return Ok(());
    }
    let base = ptr as usize;
    if base < (u16::MAX as usize) + 4 {
        return Err(E_POINTER);
    }
    let len_addr = base - 4;
    if !readable(len_addr as *const u8, 4) {
        return Err(E_POINTER);
    }
    let blen = (len_addr as *const u32).read_unaligned() as usize;
    if blen > MAX_WCHARS * 2 {
        return Err(E_OUTOFMEMORY);
    }
    let Some(total) = blen.checked_add(2) else {
        return Err(E_OUTOFMEMORY);
    };
    if !readable(ptr.cast(), total) {
        return Err(E_POINTER);
    }
    Ok(())
}

thread_local! {
    static CALLBACK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct CallbackDepthGuard;

impl CallbackDepthGuard {
    fn enter() -> Option<Self> {
        CALLBACK_DEPTH.with(|depth| {
            let cur = depth.get();
            if cur >= MAX_CALLBACK_DEPTH {
                None
            } else {
                depth.set(cur + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for CallbackDepthGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|depth| {
            depth.set(depth.get().saturating_sub(1));
        });
    }
}

/// Validate a single COM vtable slot and return its exact target address.
/// Callers invoke the returned address directly to eliminate vtable TOCTOU.
unsafe fn com_method_target(obj: *mut c_void, slot: usize) -> Option<usize> {
    if (obj as usize) <= u16::MAX as usize {
        return None;
    }
    crate::misc::combase::interface::method(obj, slot).ok()
}

unsafe fn call_com_slot(obj: *mut c_void, slot: usize, args: &[u64]) -> Result<u64, HRESULT> {
    let target = com_method_target(obj, slot).ok_or(E_POINTER)?;
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    Ok(crate::call_guest8(
        target,
        obj as u64,
        a(0),
        a(1),
        a(2),
        a(3),
        a(4),
        a(5),
        a(6),
    ))
}

pub(super) unsafe fn safe_release_raw(obj: *mut c_void) {
    if let Some(target) = com_method_target(obj, 2) {
        let _ = crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

/// Owned external/host COM pointer whose vtable methods are validated before
/// every dispatch and whose `Release` runs only after validating slot 2.
/// Deliberately not `Clone` so mutex-holding snapshots use `Arc<SafeComPtr>`
/// and never invoke guest `AddRef` under a lock.
struct SafeComPtr(usize);

unsafe impl Send for SafeComPtr {}
unsafe impl Sync for SafeComPtr {}

impl SafeComPtr {
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
        com_method_target(ptr, 2)?;
        Some(Self(ptr as usize))
    }

    unsafe fn retain(ptr: *mut c_void) -> Option<Self> {
        let add_ref = com_method_target(ptr, 1)?;
        com_method_target(ptr, 2)?;
        let _ = crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        Some(Self(ptr as usize))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }

    #[inline]
    fn into_raw(self) -> *mut c_void {
        let ptr = self.0 as *mut c_void;
        std::mem::forget(self);
        ptr
    }

    unsafe fn call_hr(&self, slot: usize, args: &[u64]) -> HRESULT {
        call_com_slot(self.as_ptr(), slot, args).map_or(E_POINTER, |v| v as HRESULT)
    }

    unsafe fn query_interface(&self, iid: &Guid) -> Result<Self, HRESULT> {
        let qi = com_method_target(self.as_ptr(), 0).ok_or(E_POINTER)?;
        let mut out: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            qi,
            self.as_ptr() as u64,
            (iid as *const Guid) as u64,
            (&raw mut out) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        Self::from_raw(out).ok_or(E_NOINTERFACE)
    }
}

impl Drop for SafeComPtr {
    fn drop(&mut self) {
        unsafe {
            safe_release_raw(self.as_ptr());
        }
    }
}

struct OwnedFtm(usize);

unsafe impl Send for OwnedFtm {}
unsafe impl Sync for OwnedFtm {}

impl OwnedFtm {
    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for OwnedFtm {
    fn drop(&mut self) {
        unsafe {
            safe_release_raw(self.as_ptr());
        }
    }
}

/// Guest-visible COM stub containing ONLY the `N` vtable pointers so no Rust
/// refcounts, mutexes, or owned host state live in guest-adjacent memory.
#[repr(C)]
struct MultiStub<const N: usize> {
    vtbls: [*const usize; N],
}

struct LiveEntry<S> {
    com_refs: u32,
    state: Arc<S>,
}

/// Private host-side registry mapping every live interface address of an `N`-
/// interface COM class to its base identity, slot index, refcount, and pinned
/// `Arc<S>` state. Leaf lock: never held while locking `S`, calling guest code,
/// or dropping `Arc<S>`.
struct LiveTable<S, const N: usize> {
    entries: HashMap<usize, LiveEntry<S>>,
    aliases: HashMap<usize, (usize, usize)>,
}

impl<S, const N: usize> LiveTable<S, N> {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            aliases: HashMap::new(),
        }
    }

    #[inline]
    fn iface_addr(base: usize, slot: usize) -> usize {
        base + slot * size_of::<*const usize>()
    }

    #[inline]
    fn owns_iface(base: usize, ptr: *const c_void) -> bool {
        let addr = ptr as usize;
        (0..N).any(|slot| Self::iface_addr(base, slot) == addr)
    }

    fn insert(&mut self, base: usize, state: Arc<S>) -> Result<(), HRESULT> {
        if self.entries.len() >= MAX_LIVE_OBJECTS {
            return Err(E_OUTOFMEMORY);
        }
        self.entries.insert(base, LiveEntry { com_refs: 1, state });
        for slot in 0..N {
            self.aliases.insert(Self::iface_addr(base, slot), (base, slot));
        }
        Ok(())
    }

    fn pin(&self, iface: *const c_void, expected_slot: usize) -> Option<Arc<S>> {
        if iface.is_null() {
            return None;
        }
        let &(base, slot) = self.aliases.get(&(iface as usize))?;
        if slot != expected_slot {
            return None;
        }
        self.entries.get(&base).map(|e| Arc::clone(&e.state))
    }

    fn add_ref(&mut self, iface: *const c_void, expected_slot: usize) -> u32 {
        if iface.is_null() {
            return 0;
        }
        let Some(&(base, slot)) = self.aliases.get(&(iface as usize)) else {
            return 0;
        };
        if slot != expected_slot {
            return 0;
        }
        self.add_ref_base(base).unwrap_or(0)
    }

    fn add_ref_base(&mut self, base: usize) -> Option<u32> {
        let entry = self.entries.get_mut(&base)?;
        entry.com_refs = entry.com_refs.saturating_add(1);
        Some(entry.com_refs)
    }

    fn release(&mut self, iface: *const c_void, expected_slot: usize) -> (u32, Option<Arc<S>>) {
        if iface.is_null() {
            return (0, None);
        }
        let Some(&(base, slot)) = self.aliases.get(&(iface as usize)) else {
            return (0, None);
        };
        if slot != expected_slot {
            return (0, None);
        }
        self.release_base(base)
    }

    fn release_base(&mut self, base: usize) -> (u32, Option<Arc<S>>) {
        let Some(entry) = self.entries.get_mut(&base) else {
            return (0, None);
        };
        if entry.com_refs > 1 {
            entry.com_refs -= 1;
            return (entry.com_refs, None);
        }
        let removed = self.entries.remove(&base);
        for slot in 0..N {
            self.aliases.remove(&Self::iface_addr(base, slot));
        }
        (0, removed.map(|e| e.state))
    }
}

unsafe fn query_ftm_with_pin<S, const N: usize>(
    table: &Mutex<LiveTable<S, N>>,
    base: usize,
    ftm: &Arc<OwnedFtm>,
    iid: &Guid,
    ppv: *mut *mut c_void,
    teardown: impl Fn(&S),
) -> HRESULT {
    // Hold a temporary COM ref so a concurrent Release cannot retire `base`
    // while `FtmObj::QueryInterface` calls `AddRef(outer)`.
    {
        let mut map = table.lock().unwrap_or_else(|e| e.into_inner());
        if map.add_ref_base(base).is_none() {
            return E_INVALIDARG;
        }
    }
    let mut iface = null_mut();
    let hr = com_call_qi(ftm.as_ptr(), iid, &mut iface);
    let retired = {
        let mut map = table.lock().unwrap_or_else(|e| e.into_inner());
        map.release_base(base).1
    };
    if let Some(state) = retired {
        teardown(&state);
        drop(state);
    }
    if hr < 0 {
        return hr;
    }
    if iface.is_null() {
        return E_NOINTERFACE;
    }
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        safe_release_raw(iface);
        return E_POINTER;
    }
    ppv.write_unaligned(iface);
    S_OK
}

// ---------------------------------------------------------------------------
// Validated PROPVARIANT ownership, comparison, and arithmetic helpers
// ---------------------------------------------------------------------------

unsafe fn validate_propvariant(src: *const u8, depth: u32) -> Result<(), HRESULT> {
    if depth >= MAX_PV_DEPTH {
        return Err(E_INVALIDARG);
    }
    if !readable(src, 24) {
        return Err(E_INVALIDARG);
    }
    let vt = pv_vt(src);
    if (vt & (VT_BYREF | VT_RESERVED)) != 0 {
        return Err(E_INVALIDARG);
    }
    if (vt & VT_VECTOR) != 0 && (vt & VT_ARRAY) != 0 {
        return Err(E_INVALIDARG);
    }

    if (vt & VT_VECTOR) != 0 {
        let base = vt & VT_TYPEMASK;
        let count = src.add(8).cast::<u32>().read_unaligned() as usize;
        let data = src.add(16).cast::<*const u8>().read_unaligned();
        if count == 0 {
            return Ok(());
        }
        if data.is_null() {
            return Err(E_INVALIDARG);
        }
        let (elem_sz, max_count) = match base {
            VT_I1 | VT_UI1 => (1usize, MAX_BLOB_BYTES),
            VT_I2 | VT_UI2 | VT_BOOL => (2, MAX_MULTI_VALUES),
            VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT => (4, MAX_MULTI_VALUES),
            VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE | VT_FILETIME | VT_BSTR | VT_LPSTR
            | VT_LPWSTR | VT_UNKNOWN | VT_DISPATCH => (8, MAX_MULTI_VALUES),
            VT_DECIMAL | VT_CLSID | VT_CF | VT_BSTR_BLOB => (16, MAX_MULTI_VALUES),
            VT_VARIANT => (24, MAX_MULTI_VALUES),
            _ => return Err(E_INVALIDARG),
        };
        if count > max_count {
            return Err(E_OUTOFMEMORY);
        }
        let Some(bytes) = count.checked_mul(elem_sz) else {
            return Err(HRESULT_ARITHMETIC_OVERFLOW);
        };
        if !readable(data, bytes) {
            return Err(E_POINTER);
        }
        match base {
            VT_LPWSTR => {
                for i in 0..count {
                    let s = data.add(i * 8).cast::<LPCWSTR>().read_unaligned();
                    if !s.is_null() {
                        let _ = read_bounded_wide(s, MAX_WCHARS)?;
                    }
                }
            }
            VT_LPSTR => {
                for i in 0..count {
                    let s = data.add(i * 8).cast::<*const u8>().read_unaligned();
                    validate_bounded_ansi(s, MAX_WCHARS)?;
                }
            }
            VT_BSTR => {
                for i in 0..count {
                    let s = data.add(i * 8).cast::<*const u16>().read_unaligned();
                    validate_bstr(s)?;
                }
            }
            VT_UNKNOWN | VT_DISPATCH => {
                for i in 0..count {
                    let obj = data.add(i * 8).cast::<*mut c_void>().read_unaligned();
                    if !obj.is_null()
                        && (com_method_target(obj, 1).is_none()
                            || com_method_target(obj, 2).is_none())
                    {
                        return Err(E_INVALIDARG);
                    }
                }
            }
            VT_VARIANT => {
                for i in 0..count {
                    validate_propvariant(data.add(i * 24), depth + 1)?;
                }
            }
            VT_CF | VT_BSTR_BLOB => {
                for i in 0..count {
                    let entry = data.add(i * 16);
                    let cb = entry.cast::<u32>().read_unaligned() as usize;
                    let ptr = entry.add(8).cast::<*const u8>().read_unaligned();
                    let payload = if base == VT_CF {
                        if cb < 4 {
                            return Err(E_INVALIDARG);
                        }
                        cb - 4
                    } else {
                        cb
                    };
                    if payload > MAX_BLOB_BYTES {
                        return Err(E_OUTOFMEMORY);
                    }
                    if payload > 0 && !readable(ptr, payload) {
                        return Err(E_POINTER);
                    }
                }
            }
            _ => {}
        }
        return Ok(());
    }

    if (vt & VT_ARRAY) != 0 {
        let psa = src.add(8).cast::<*const u8>().read_unaligned();
        if psa.is_null() {
            return Ok(());
        }
        if !readable(psa, 32) {
            return Err(E_POINTER);
        }
        let dims = psa.cast::<u16>().read_unaligned() as usize;
        if dims == 0 || dims > 16 {
            return Err(E_INVALIDARG);
        }
        let cb_elems = psa.add(4).cast::<u32>().read_unaligned() as usize;
        if cb_elems == 0 || cb_elems > 64 {
            return Err(E_INVALIDARG);
        }
        let header_bytes = 24usize
            .checked_add(dims.checked_mul(8).ok_or(HRESULT_ARITHMETIC_OVERFLOW)?)
            .ok_or(HRESULT_ARITHMETIC_OVERFLOW)?;
        if !readable(psa, header_bytes) {
            return Err(E_POINTER);
        }
        let mut total_elems = 1usize;
        for d in 0..dims {
            let cnt = psa.add(24 + d * 8).cast::<u32>().read_unaligned() as usize;
            total_elems = total_elems.checked_mul(cnt).ok_or(E_OUTOFMEMORY)?;
            if total_elems > MAX_MULTI_VALUES {
                return Err(E_OUTOFMEMORY);
            }
        }
        let total_bytes = total_elems.checked_mul(cb_elems).ok_or(E_OUTOFMEMORY)?;
        if total_bytes > MAX_BLOB_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        let pv_data = psa.add(16).cast::<*const u8>().read_unaligned();
        if total_bytes > 0 && !readable(pv_data, total_bytes) {
            return Err(E_POINTER);
        }
        return Ok(());
    }

    match vt {
        VT_EMPTY | VT_NULL | VT_I2 | VT_I4 | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_ERROR
        | VT_BOOL | VT_DECIMAL | VT_I1 | VT_UI1 | VT_UI2 | VT_UI4 | VT_I8 | VT_UI8 | VT_INT
        | VT_UINT | VT_FILETIME => Ok(()),
        VT_LPWSTR => {
            let s = src.add(8).cast::<LPCWSTR>().read_unaligned();
            if !s.is_null() {
                let _ = read_bounded_wide(s, MAX_WCHARS)?;
            }
            Ok(())
        }
        VT_LPSTR => {
            let s = src.add(8).cast::<*const u8>().read_unaligned();
            validate_bounded_ansi(s, MAX_WCHARS)
        }
        VT_BSTR => {
            let s = src.add(8).cast::<*const u16>().read_unaligned();
            validate_bstr(s)
        }
        VT_CLSID => {
            let p = src.add(8).cast::<*const u8>().read_unaligned();
            if !p.is_null() && !readable(p, 16) {
                return Err(E_POINTER);
            }
            Ok(())
        }
        VT_BLOB | VT_BLOB_OBJECT | VT_BSTR_BLOB => {
            let cb = src.add(8).cast::<u32>().read_unaligned() as usize;
            let data = src.add(16).cast::<*const u8>().read_unaligned();
            if cb > MAX_BLOB_BYTES {
                return Err(E_OUTOFMEMORY);
            }
            if cb > 0 && !readable(data, cb) {
                return Err(E_POINTER);
            }
            Ok(())
        }
        VT_CF => {
            let clip = src.add(8).cast::<*const u8>().read_unaligned();
            if !clip.is_null() {
                if !readable(clip, 16) {
                    return Err(E_POINTER);
                }
                let cb = clip.cast::<u32>().read_unaligned() as usize;
                if cb < 4 {
                    return Err(E_INVALIDARG);
                }
                let payload = cb - 4;
                if payload > MAX_BLOB_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                let data = clip.add(8).cast::<*const u8>().read_unaligned();
                if payload > 0 && !readable(data, payload) {
                    return Err(E_POINTER);
                }
            }
            Ok(())
        }
        VT_UNKNOWN | VT_DISPATCH | VT_STREAM | VT_STORAGE | VT_STREAMED_OBJECT
        | VT_STORED_OBJECT => {
            let obj = src.add(8).cast::<*mut c_void>().read_unaligned();
            if !obj.is_null()
                && (com_method_target(obj, 1).is_none() || com_method_target(obj, 2).is_none())
            {
                return Err(E_INVALIDARG);
            }
            Ok(())
        }
        VT_VERSIONED_STREAM => {
            let vs = src.add(8).cast::<*const u8>().read_unaligned();
            if !vs.is_null() {
                if !readable(vs, 24) {
                    return Err(E_POINTER);
                }
                let pstm = vs.add(16).cast::<*mut c_void>().read_unaligned();
                if !pstm.is_null()
                    && (com_method_target(pstm, 1).is_none()
                        || com_method_target(pstm, 2).is_none())
                {
                    return Err(E_INVALIDARG);
                }
            }
            Ok(())
        }
        _ => Err(E_INVALIDARG),
    }
}

unsafe fn safe_pv_clear(pv: *mut u8) {
    let vt = pv_vt(pv);
    match vt {
        VT_UNKNOWN | VT_DISPATCH | VT_STREAM | VT_STORAGE | VT_STREAMED_OBJECT
        | VT_STORED_OBJECT => {
            let obj = pv.add(8).cast::<*mut c_void>().read_unaligned();
            pv_init(pv);
            if !obj.is_null() {
                safe_release_raw(obj);
            }
        }
        VT_VERSIONED_STREAM => {
            let vs = pv.add(8).cast::<*mut u8>().read_unaligned();
            pv_init(pv);
            if !vs.is_null() && readable(vs, 24) {
                let pstm = vs.add(16).cast::<*mut c_void>().read_unaligned();
                if !pstm.is_null() {
                    safe_release_raw(pstm);
                }
                CoTaskMemFree(vs.cast());
            }
        }
        vt if (vt & VT_VECTOR) != 0 && matches!(vt & VT_TYPEMASK, VT_UNKNOWN | VT_DISPATCH) => {
            let count = pv.add(8).cast::<u32>().read_unaligned() as usize;
            let arr = pv.add(16).cast::<*mut u8>().read_unaligned();
            pv_init(pv);
            if !arr.is_null() {
                if let Some(bytes) = count.checked_mul(8) {
                    if count <= MAX_MULTI_VALUES && readable(arr, bytes) {
                        for i in 0..count {
                            let obj = arr.add(i * 8).cast::<*mut c_void>().read_unaligned();
                            if !obj.is_null() {
                                safe_release_raw(obj);
                            }
                        }
                    }
                }
                CoTaskMemFree(arr.cast());
            }
        }
        _ => {
            let _ = PropVariantClear(pv);
        }
    }
}

/// Validated owned `PROPVARIANT` snapshot cleared via `safe_pv_clear`.
struct SafePropVariant {
    raw: [u8; 24],
}

unsafe impl Send for SafePropVariant {}
unsafe impl Sync for SafePropVariant {}

impl Drop for SafePropVariant {
    fn drop(&mut self) {
        unsafe {
            safe_pv_clear(self.raw.as_mut_ptr());
        }
    }
}

/// Stack-local `PROPVARIANT` guard that clears valid variants on drop unless
/// disarmed for transfer into a revalidated output buffer.
struct LocalPropVariant {
    raw: [u8; 24],
    valid: bool,
}

impl LocalPropVariant {
    fn empty() -> Self {
        Self {
            raw: [0u8; 24],
            valid: true,
        }
    }

    #[inline]
    fn as_ptr(&self) -> *const u8 {
        self.raw.as_ptr()
    }

    #[inline]
    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.raw.as_mut_ptr()
    }

    unsafe fn clear(&mut self) {
        if self.valid {
            safe_pv_clear(self.raw.as_mut_ptr());
        }
        self.raw = [0u8; 24];
        self.valid = true;
    }

    fn zero_untrusted(&mut self) {
        self.raw = [0u8; 24];
        self.valid = true;
    }

    fn into_bytes(mut self) -> [u8; 24] {
        let out = self.raw;
        self.raw = [0u8; 24];
        self.valid = false;
        out
    }

    unsafe fn validate_or_zero(&mut self) -> Result<(), HRESULT> {
        match validate_propvariant(self.raw.as_ptr(), 0) {
            Ok(()) => {
                self.valid = true;
                Ok(())
            }
            Err(hr) => {
                self.zero_untrusted();
                Err(hr)
            }
        }
    }

    unsafe fn clear_after_failed_callback(&mut self) {
        if validate_propvariant(self.raw.as_ptr(), 0).is_ok() {
            safe_pv_clear(self.raw.as_mut_ptr());
        }
        self.raw = [0u8; 24];
        self.valid = true;
    }
}

impl Drop for LocalPropVariant {
    fn drop(&mut self) {
        if self.valid {
            unsafe {
                safe_pv_clear(self.raw.as_mut_ptr());
            }
        }
    }
}

unsafe fn safe_pv_copy_local(src: *const u8) -> Result<LocalPropVariant, HRESULT> {
    validate_propvariant(src, 0)?;
    let vt = pv_vt(src);
    let mut dst = LocalPropVariant::empty();
    match vt {
        VT_UNKNOWN | VT_DISPATCH | VT_STREAM | VT_STORAGE | VT_STREAMED_OBJECT
        | VT_STORED_OBJECT => {
            let obj = src.add(8).cast::<*mut c_void>().read_unaligned();
            let retained = if obj.is_null() {
                null_mut()
            } else {
                SafeComPtr::retain(obj).ok_or(E_INVALIDARG)?.into_raw()
            };
            pv_set_vt(dst.as_mut_ptr(), vt);
            dst.as_mut_ptr()
                .add(8)
                .cast::<*mut c_void>()
                .write_unaligned(retained);
            Ok(dst)
        }
        _ => {
            let hr = PropVariantCopy(dst.as_mut_ptr(), src);
            if hr < 0 {
                dst.zero_untrusted();
                return Err(hr);
            }
            Ok(dst)
        }
    }
}

unsafe fn owned_pv_from_copy(src: *const u8) -> Result<Arc<SafePropVariant>, HRESULT> {
    let local = safe_pv_copy_local(src)?;
    Ok(Arc::new(SafePropVariant {
        raw: local.into_bytes(),
    }))
}

/// Safe `PropVariantCompareEx` wrapper that guards against `VT_CLSID` null
/// pointer UB in `propsys::PropVariantCompareEx`.
unsafe fn safe_pv_compare(a: *const u8, b: *const u8, unit: i32, flags: i32) -> i32 {
    let vt1 = pv_vt(a);
    let vt2 = pv_vt(b);
    if vt1 == VT_CLSID || vt2 == VT_CLSID {
        if vt1 != VT_CLSID || vt2 != VT_CLSID {
            return if vt1 < vt2 { -1 } else { 1 };
        }
        let p1 = a.add(8).cast::<*const u8>().read_unaligned();
        let p2 = b.add(8).cast::<*const u8>().read_unaligned();
        match (p1.is_null(), p2.is_null()) {
            (true, true) => return 0,
            (true, false) => return -1,
            (false, true) => return 1,
            (false, false) => {
                if !readable(p1, 16) || !readable(p2, 16) {
                    return -1;
                }
                let mut g1 = [0u8; 16];
                let mut g2 = [0u8; 16];
                copy_nonoverlapping(p1, g1.as_mut_ptr(), 16);
                copy_nonoverlapping(p2, g2.as_mut_ptr(), 16);
                return match g1.cmp(&g2) {
                    CmpOrdering::Less => -1,
                    CmpOrdering::Equal => 0,
                    CmpOrdering::Greater => 1,
                };
            }
        }
    }
    PropVariantCompareEx(a, b, unit, flags)
}

/// Strict weak ordering comparator for `slice::sort_by` over validated
/// `PROPVARIANT` values. Never panics on mixed types, `NaN`, or opaque types.
unsafe fn safe_pv_total_cmp(a: *const u8, b: *const u8, flags: i32) -> CmpOrdering {
    let vt1 = pv_vt(a);
    let vt2 = pv_vt(b);
    let empty1 = vt1 == VT_EMPTY || vt1 == VT_NULL;
    let empty2 = vt2 == VT_EMPTY || vt2 == VT_NULL;
    if empty1 && empty2 {
        return CmpOrdering::Equal;
    }
    if empty1 {
        return if (flags & PVCF_TREATEMPTYASGREATERTHAN) != 0 {
            CmpOrdering::Greater
        } else {
            CmpOrdering::Less
        };
    }
    if empty2 {
        return if (flags & PVCF_TREATEMPTYASGREATERTHAN) != 0 {
            CmpOrdering::Less
        } else {
            CmpOrdering::Greater
        };
    }
    let is_str = |vt: u16| matches!(vt, VT_LPWSTR | VT_LPSTR | VT_BSTR);
    if is_str(vt1) && is_str(vt2) {
        return safe_pv_compare(a, b, 0, flags).cmp(&0);
    }
    if vt1 != vt2 {
        return vt1.cmp(&vt2);
    }
    match vt1 {
        VT_R4 => {
            let x = a.add(8).cast::<f32>().read_unaligned();
            let y = b.add(8).cast::<f32>().read_unaligned();
            x.total_cmp(&y)
        }
        VT_R8 => {
            let x = a.add(8).cast::<f64>().read_unaligned();
            let y = b.add(8).cast::<f64>().read_unaligned();
            x.total_cmp(&y)
        }
        VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_I4 | VT_UI4 | VT_I8 | VT_UI8 | VT_BOOL | VT_DATE
        | VT_FILETIME | VT_CLSID => safe_pv_compare(a, b, 0, flags).cmp(&0),
        _ => {
            let mut ba = [0u8; 24];
            let mut bb = [0u8; 24];
            copy_nonoverlapping(a, ba.as_mut_ptr(), 24);
            copy_nonoverlapping(b, bb.as_mut_ptr(), 24);
            ba.cmp(&bb)
        }
    }
}

unsafe fn pv_add(acc: *mut u8, rhs: *const u8) -> HRESULT {
    let vt = pv_vt(acc);
    if vt != pv_vt(rhs) {
        return E_INVALIDARG;
    }
    match vt {
        VT_I1 | VT_UI1 => {
            let a = acc.add(8).read_unaligned();
            let b = rhs.add(8).read_unaligned();
            acc.add(8).write_unaligned(a.wrapping_add(b));
            S_OK
        }
        VT_I2 | VT_UI2 => {
            let a = acc.add(8).cast::<u16>().read_unaligned();
            let b = rhs.add(8).cast::<u16>().read_unaligned();
            acc.add(8).cast::<u16>().write_unaligned(a.wrapping_add(b));
            S_OK
        }
        VT_I4 | VT_UI4 | VT_INT | VT_UINT => {
            let a = acc.add(8).cast::<u32>().read_unaligned();
            let b = rhs.add(8).cast::<u32>().read_unaligned();
            acc.add(8).cast::<u32>().write_unaligned(a.wrapping_add(b));
            S_OK
        }
        VT_I8 | VT_UI8 => {
            let a = acc.add(8).cast::<u64>().read_unaligned();
            let b = rhs.add(8).cast::<u64>().read_unaligned();
            acc.add(8).cast::<u64>().write_unaligned(a.wrapping_add(b));
            S_OK
        }
        VT_R4 => {
            let a = acc.add(8).cast::<f32>().read_unaligned();
            let b = rhs.add(8).cast::<f32>().read_unaligned();
            acc.add(8).cast::<f32>().write_unaligned(a + b);
            S_OK
        }
        VT_R8 => {
            let a = acc.add(8).cast::<f64>().read_unaligned();
            let b = rhs.add(8).cast::<f64>().read_unaligned();
            acc.add(8).cast::<f64>().write_unaligned(a + b);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

unsafe fn pv_div(acc: *mut u8, divisor: u32) -> HRESULT {
    if divisor == 0 {
        return E_INVALIDARG;
    }
    let div_i64 = i64::from(divisor);
    let div_u64 = u64::from(divisor);
    match pv_vt(acc) {
        VT_EMPTY => S_OK,
        VT_I1 => {
            let a = i64::from(acc.add(8).cast::<i8>().read_unaligned());
            acc.add(8).cast::<i8>().write_unaligned((a / div_i64) as i8);
            S_OK
        }
        VT_UI1 => {
            let a = u64::from(acc.add(8).read_unaligned());
            acc.add(8).write_unaligned((a / div_u64) as u8);
            S_OK
        }
        VT_I2 => {
            let a = i64::from(acc.add(8).cast::<i16>().read_unaligned());
            acc.add(8)
                .cast::<i16>()
                .write_unaligned((a / div_i64) as i16);
            S_OK
        }
        VT_UI2 => {
            let a = u64::from(acc.add(8).cast::<u16>().read_unaligned());
            acc.add(8)
                .cast::<u16>()
                .write_unaligned((a / div_u64) as u16);
            S_OK
        }
        VT_I4 | VT_INT => {
            let a = i64::from(acc.add(8).cast::<i32>().read_unaligned());
            acc.add(8)
                .cast::<i32>()
                .write_unaligned((a / div_i64) as i32);
            S_OK
        }
        VT_UI4 | VT_UINT => {
            let a = u64::from(acc.add(8).cast::<u32>().read_unaligned());
            acc.add(8)
                .cast::<u32>()
                .write_unaligned((a / div_u64) as u32);
            S_OK
        }
        VT_I8 => {
            let a = acc.add(8).cast::<i64>().read_unaligned();
            acc.add(8).cast::<i64>().write_unaligned(a / div_i64);
            S_OK
        }
        VT_UI8 => {
            let a = acc.add(8).cast::<u64>().read_unaligned();
            acc.add(8).cast::<u64>().write_unaligned(a / div_u64);
            S_OK
        }
        VT_R4 => {
            let a = acc.add(8).cast::<f32>().read_unaligned();
            acc.add(8).cast::<f32>().write_unaligned(a / divisor as f32);
            S_OK
        }
        VT_R8 => {
            let a = acc.add(8).cast::<f64>().read_unaligned();
            acc.add(8).cast::<f64>().write_unaligned(a / f64::from(divisor));
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

unsafe fn extract_pv_elements(src: *const u8) -> Result<Vec<Arc<SafePropVariant>>, HRESULT> {
    validate_propvariant(src, 0)?;
    let vt = pv_vt(src);
    if vt == VT_EMPTY || vt == VT_NULL {
        return Ok(Vec::new());
    }
    if (vt & VT_VECTOR) != 0 {
        let base = vt & VT_TYPEMASK;
        let count = src.add(8).cast::<u32>().read_unaligned() as usize;
        if count == 0 {
            return Ok(Vec::new());
        }
        if count > MAX_MULTI_VALUES {
            return Err(E_OUTOFMEMORY);
        }
        let stride = collections::width(base)?;
        let Some(bytes) = count.checked_mul(stride) else {
            return Err(HRESULT_ARITHMETIC_OVERFLOW);
        };
        let data = src.add(16).cast::<*const u8>().read_unaligned();
        if !readable(data, bytes) {
            return Err(E_POINTER);
        }
        let mut out = Vec::new();
        if out.try_reserve_exact(count).is_err() {
            return Err(E_OUTOFMEMORY);
        }
        for i in 0..count {
            let elem_ptr = data.add(i * stride);
            if base == VT_VARIANT {
                out.push(owned_pv_from_copy(elem_ptr)?);
            } else {
                let mut tmp = [0u8; 24];
                pv_set_vt(tmp.as_mut_ptr(), base);
                if base == VT_CLSID {
                    tmp.as_mut_ptr()
                        .add(8)
                        .cast::<*const u8>()
                        .write_unaligned(elem_ptr);
                } else {
                    copy_nonoverlapping(elem_ptr, tmp.as_mut_ptr().add(8), stride);
                }
                out.push(owned_pv_from_copy(tmp.as_ptr())?);
            }
        }
        Ok(out)
    } else {
        Ok(vec![owned_pv_from_copy(src)?])
    }
}

unsafe fn pack_pv_elements(items: &[Arc<SafePropVariant>]) -> Result<LocalPropVariant, HRESULT> {
    if items.is_empty() {
        return Ok(LocalPropVariant::empty());
    }
    if items.len() > MAX_MULTI_VALUES {
        return Err(E_OUTOFMEMORY);
    }
    let first_vt = pv_vt(items[0].raw.as_ptr());
    if (first_vt & !VT_TYPEMASK) != 0 {
        if items.len() == 1 {
            return safe_pv_copy_local(items[0].raw.as_ptr());
        }
        return Err(E_INVALIDARG);
    }
    let base = first_vt;
    if base == VT_LPWSTR {
        let mut ptrs = Vec::new();
        if ptrs.try_reserve_exact(items.len()).is_err() {
            return Err(E_OUTOFMEMORY);
        }
        for item in items {
            if pv_vt(item.raw.as_ptr()) != VT_LPWSTR {
                return Err(E_INVALIDARG);
            }
            ptrs.push(item.raw.as_ptr().add(8).cast::<LPCWSTR>().read_unaligned());
        }
        let mut dst = LocalPropVariant::empty();
        let hr = InitPropVariantFromStringVector(ptrs.as_ptr(), ptrs.len() as u32, dst.as_mut_ptr());
        if hr < 0 {
            dst.zero_untrusted();
            return Err(hr);
        }
        return Ok(dst);
    }
    let scalar_packable = matches!(
        base,
        VT_I1
            | VT_UI1
            | VT_I2
            | VT_UI2
            | VT_I4
            | VT_UI4
            | VT_I8
            | VT_UI8
            | VT_R4
            | VT_R8
            | VT_BOOL
            | VT_DATE
            | VT_FILETIME
    );
    if !scalar_packable {
        if items.len() == 1 {
            return safe_pv_copy_local(items[0].raw.as_ptr());
        }
        return Err(E_INVALIDARG);
    }
    let stride = collections::width(base)?;
    let Some(bytes) = items.len().checked_mul(stride) else {
        return Err(HRESULT_ARITHMETIC_OVERFLOW);
    };
    let mem = CoTaskMemAlloc(bytes.max(1)).cast::<u8>();
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (i, item) in items.iter().enumerate() {
        if pv_vt(item.raw.as_ptr()) != base {
            CoTaskMemFree(mem.cast());
            return Err(E_INVALIDARG);
        }
        copy_nonoverlapping(item.raw.as_ptr().add(8), mem.add(i * stride), stride);
    }
    let mut dst = LocalPropVariant::empty();
    pv_set_vt(dst.as_mut_ptr(), VT_VECTOR | base);
    dst.as_mut_ptr()
        .add(8)
        .cast::<u32>()
        .write_unaligned(items.len() as u32);
    dst.as_mut_ptr()
        .add(16)
        .cast::<*mut u8>()
        .write_unaligned(mem);
    Ok(dst)
}

// ---------------------------------------------------------------------------
// CPropertyValue & CMultipleValues (returned by IPropertyProvider::GetValueObject)
// ---------------------------------------------------------------------------

struct PropValueInner {
    retired: bool,
    key: PropertyKey,
    val: Option<Arc<SafePropVariant>>,
}

struct PropValueState {
    stub: usize,
    inner: Mutex<PropValueInner>,
}

fn teardown_propval(state: &PropValueState) {
    let val = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.retired = true;
        guard.val.take()
    };
    drop(val);
}

impl Drop for PropValueState {
    fn drop(&mut self) {
        teardown_propval(self);
        unsafe {
            drop(Box::from_raw(self.stub as *mut MultiStub<1>));
        }
    }
}

static LIVE_PROP_VALUES: OnceLock<Mutex<LiveTable<PropValueState, 1>>> = OnceLock::new();
static PROP_VALUE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

fn live_prop_values() -> &'static Mutex<LiveTable<PropValueState, 1>> {
    LIVE_PROP_VALUES.get_or_init(|| Mutex::new(LiveTable::new()))
}

fn pin_propval(ptr: *const c_void) -> Option<Arc<PropValueState>> {
    live_prop_values()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pin(ptr, 0)
}

fn release_propval_base(base: usize) -> u32 {
    let (refs, removed) = live_prop_values()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release_base(base);
    if let Some(state) = removed {
        teardown_propval(&state);
        drop(state);
    }
    refs
}

unsafe extern "win64" fn propval_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(state) = pin_propval(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IPROPERTY_VALUE || iid == IID_IPROPERTY_VALUE_IMPL {
        let added = live_prop_values()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .add_ref_base(state.stub)
            .is_some();
        if !added {
            return E_INVALIDARG;
        }
        ppv.write_unaligned(state.stub as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn propval_add_ref(this: *mut c_void) -> u32 {
    live_prop_values()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add_ref(this, 0)
}

unsafe extern "win64" fn propval_release(this: *mut c_void) -> u32 {
    let (refs, removed) = live_prop_values()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release(this, 0);
    if let Some(state) = removed {
        teardown_propval(&state);
        drop(state);
    }
    refs
}

unsafe extern "win64" fn propval_set_key(this: *mut c_void, pkey: *const u8) -> HRESULT {
    let Some(state) = pin_propval(this) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(pkey) else {
        return E_INVALIDARG;
    };
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if guard.retired {
        return E_INVALIDARG;
    }
    guard.key = pk;
    S_OK
}

unsafe extern "win64" fn propval_get_key(this: *mut c_void, pkey: *mut u8) -> HRESULT {
    if !writable(pkey, size_of::<PropertyKey>()) {
        return E_POINTER;
    }
    let Some(state) = pin_propval(this) else {
        return E_INVALIDARG;
    };
    let pk = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.key
    };
    write_pkey(pkey, pk);
    S_OK
}

unsafe extern "win64" fn propval_get_value(this: *mut c_void, pv: *mut u8) -> HRESULT {
    if !writable(pv, 24) {
        return E_POINTER;
    }
    pv_init(pv);
    let Some(state) = pin_propval(this) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let val = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.val.clone()
    };
    let Some(val) = val else {
        return S_OK;
    };
    let local = match safe_pv_copy_local(val.raw.as_ptr()) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if !writable(pv, 24) {
        return E_POINTER;
    }
    let bytes = local.into_bytes();
    copy_nonoverlapping(bytes.as_ptr(), pv, 24);
    S_OK
}

unsafe extern "win64" fn propval_init_value(this: *mut c_void, pv: *const u8) -> HRESULT {
    let Some(state) = pin_propval(this) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let copied = match owned_pv_from_copy(pv) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let (hr, old_or_rejected) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            (E_INVALIDARG, Some(copied))
        } else {
            (S_OK, guard.val.replace(copied))
        }
    };
    drop(old_or_rejected);
    hr
}

fn prop_value_vtbl() -> *const usize {
    register_vtable_once(&PROP_VALUE_VTBL, || {
        [
            propval_qi as *const () as usize,
            propval_add_ref as *const () as usize,
            propval_release as *const () as usize,
            propval_set_key as *const () as usize,
            propval_get_key as *const () as usize,
            propval_get_value as *const () as usize,
            propval_init_value as *const () as usize,
        ]
    })
}

unsafe fn create_property_value_obj(
    pv: *const u8,
    key: PropertyKey,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let copied = match owned_pv_from_copy(pv) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let stub = Box::into_raw(Box::new(MultiStub {
        vtbls: [prop_value_vtbl()],
    })) as usize;
    let state = Arc::new(PropValueState {
        stub,
        inner: Mutex::new(PropValueInner {
            retired: false,
            key,
            val: Some(copied),
        }),
    });
    if let Err(hr) = live_prop_values()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(stub, Arc::clone(&state))
    {
        teardown_propval(&state);
        drop(state);
        return hr;
    }
    let hr = propval_qi(stub as *mut c_void, iid, ppv);
    drop(state);
    release_propval_base(stub);
    hr
}

struct MultiValuesInner {
    retired: bool,
    version: u64,
    key: PropertyKey,
    items: Vec<Arc<SafePropVariant>>,
}

struct MultiValuesState {
    stub: usize,
    inner: Mutex<MultiValuesInner>,
}

fn teardown_multival(state: &MultiValuesState) {
    let items = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.retired = true;
        std::mem::take(&mut guard.items)
    };
    drop(items);
}

impl Drop for MultiValuesState {
    fn drop(&mut self) {
        teardown_multival(self);
        unsafe {
            drop(Box::from_raw(self.stub as *mut MultiStub<1>));
        }
    }
}

static LIVE_MULTI_VALUES: OnceLock<Mutex<LiveTable<MultiValuesState, 1>>> = OnceLock::new();
static MULTI_VALUES_VTBL: OnceLock<[usize; 13]> = OnceLock::new();

fn live_multi_values() -> &'static Mutex<LiveTable<MultiValuesState, 1>> {
    LIVE_MULTI_VALUES.get_or_init(|| Mutex::new(LiveTable::new()))
}

fn pin_multival(ptr: *const c_void) -> Option<Arc<MultiValuesState>> {
    live_multi_values()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pin(ptr, 0)
}

fn release_multival_base(base: usize) -> u32 {
    let (refs, removed) = live_multi_values()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release_base(base);
    if let Some(state) = removed {
        teardown_multival(&state);
        drop(state);
    }
    refs
}

unsafe extern "win64" fn multival_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IPROPERTY_VALUE
        || iid == IID_IPROPERTY_VALUE_IMPL
        || iid == IID_IMULTIPLE_VALUES
    {
        let added = live_multi_values()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .add_ref_base(state.stub)
            .is_some();
        if !added {
            return E_INVALIDARG;
        }
        ppv.write_unaligned(state.stub as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn multival_add_ref(this: *mut c_void) -> u32 {
    live_multi_values()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add_ref(this, 0)
}

unsafe extern "win64" fn multival_release(this: *mut c_void) -> u32 {
    let (refs, removed) = live_multi_values()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release(this, 0);
    if let Some(state) = removed {
        teardown_multival(&state);
        drop(state);
    }
    refs
}

unsafe extern "win64" fn multival_set_key(this: *mut c_void, pkey: *const u8) -> HRESULT {
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(pkey) else {
        return E_INVALIDARG;
    };
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if guard.retired {
        return E_INVALIDARG;
    }
    guard.key = pk;
    S_OK
}

unsafe extern "win64" fn multival_get_key(this: *mut c_void, pkey: *mut u8) -> HRESULT {
    if !writable(pkey, size_of::<PropertyKey>()) {
        return E_POINTER;
    }
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    let pk = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.key
    };
    write_pkey(pkey, pk);
    S_OK
}

unsafe extern "win64" fn multival_get_value(this: *mut c_void, pv: *mut u8) -> HRESULT {
    if !writable(pv, 24) {
        return E_POINTER;
    }
    pv_init(pv);
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let snap = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.clone()
    };
    let local = match pack_pv_elements(&snap) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if !writable(pv, 24) {
        return E_POINTER;
    }
    let bytes = local.into_bytes();
    copy_nonoverlapping(bytes.as_ptr(), pv, 24);
    S_OK
}

unsafe extern "win64" fn multival_init_value(this: *mut c_void, pv: *const u8) -> HRESULT {
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let elems = match extract_pv_elements(pv) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let (hr, old_or_rejected) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            (E_INVALIDARG, elems)
        } else {
            guard.version = guard.version.wrapping_add(1);
            (S_OK, std::mem::replace(&mut guard.items, elems))
        }
    };
    drop(old_or_rejected);
    hr
}

unsafe extern "win64" fn multival_has_value(
    this: *mut c_void,
    pv: *const u8,
    pf_has: *mut i32,
) -> HRESULT {
    if !writable(pf_has.cast(), 4) {
        return E_POINTER;
    }
    pf_has.write_unaligned(0);
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let needle = match owned_pv_from_copy(pv) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let snap = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.clone()
    };
    let found = snap
        .iter()
        .any(|item| safe_pv_compare(item.raw.as_ptr(), needle.raw.as_ptr(), 0, PVCF_USESTRCMPI) == 0);
    drop(snap);
    drop(needle);
    if !writable(pf_has.cast(), 4) {
        return E_POINTER;
    }
    pf_has.write_unaligned(if found { 1 } else { 0 });
    S_OK
}

unsafe fn multival_merge_elements(
    state: &MultiValuesState,
    insert_at: Option<usize>,
    elems: Vec<Arc<SafePropVariant>>,
) -> HRESULT {
    for _ in 0..MAX_OPTIMISTIC_RETRIES {
        let (mut next, ver, mut pos) = {
            let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.retired {
                drop(guard);
                drop(elems);
                return E_INVALIDARG;
            }
            let pos = match insert_at {
                Some(idx) => {
                    if idx > guard.items.len() {
                        drop(guard);
                        drop(elems);
                        return E_INVALIDARG;
                    }
                    idx
                }
                None => guard.items.len(),
            };
            (guard.items.clone(), guard.version, pos)
        };

        // Deduplicate and enforce capacity completely outside the mutex so
        // failure leaves state untouched (rollback) and no drops run locked.
        for elem in &elems {
            let exists = next.iter().any(|cur| {
                safe_pv_compare(cur.raw.as_ptr(), elem.raw.as_ptr(), 0, PVCF_USESTRCMPI) == 0
            });
            if !exists {
                if next.len() >= MAX_MULTI_VALUES {
                    drop(next);
                    drop(elems);
                    return E_OUTOFMEMORY;
                }
                next.insert(pos, Arc::clone(elem));
                pos += 1;
            }
        }

        let committed = {
            let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.retired {
                Err(E_INVALIDARG)
            } else if guard.version == ver {
                guard.version = guard.version.wrapping_add(1);
                Ok(Some(std::mem::replace(&mut guard.items, next)))
            } else {
                Ok(None)
            }
        };
        match committed {
            Err(hr) => {
                drop(elems);
                return hr;
            }
            Ok(Some(old)) => {
                drop(old);
                drop(elems);
                return S_OK;
            }
            Ok(None) => {}
        }
    }
    drop(elems);
    E_FAIL
}

unsafe extern "win64" fn multival_insert_value(
    this: *mut c_void,
    index: i32,
    pv: *const u8,
) -> HRESULT {
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    if index < 0 {
        return E_INVALIDARG;
    }
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let elems = match extract_pv_elements(pv) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    multival_merge_elements(&state, Some(index as usize), elems)
}

unsafe extern "win64" fn multival_append_value(this: *mut c_void, pv: *const u8) -> HRESULT {
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let elems = match extract_pv_elements(pv) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    multival_merge_elements(&state, None, elems)
}

unsafe extern "win64" fn multival_delete_value(this: *mut c_void, pv: *const u8) -> HRESULT {
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let needle = match owned_pv_from_copy(pv) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let snap = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            drop(guard);
            drop(needle);
            return E_INVALIDARG;
        }
        guard.items.clone()
    };
    let target = snap
        .iter()
        .find(|cur| safe_pv_compare(cur.raw.as_ptr(), needle.raw.as_ptr(), 0, PVCF_USESTRCMPI) == 0)
        .cloned();
    drop(snap);
    drop(needle);
    if let Some(target) = target {
        let removed = {
            let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.retired {
                None
            } else if let Some(idx) = guard.items.iter().position(|cur| Arc::ptr_eq(cur, &target)) {
                guard.version = guard.version.wrapping_add(1);
                Some(guard.items.remove(idx))
            } else {
                None
            }
        };
        drop(removed);
        drop(target);
    }
    S_OK
}

unsafe extern "win64" fn multival_get_value_at(
    this: *mut c_void,
    index: i32,
    pv: *mut u8,
) -> HRESULT {
    if !writable(pv, 24) {
        return E_POINTER;
    }
    pv_init(pv);
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    if index < 0 {
        return E_INVALIDARG;
    }
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let item = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.get(index as usize).cloned()
    };
    let Some(item) = item else {
        return E_INVALIDARG;
    };
    let local = match safe_pv_copy_local(item.raw.as_ptr()) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if !writable(pv, 24) {
        return E_POINTER;
    }
    let bytes = local.into_bytes();
    copy_nonoverlapping(bytes.as_ptr(), pv, 24);
    S_OK
}

unsafe extern "win64" fn multival_get_count(this: *mut c_void, pc: *mut i32) -> HRESULT {
    if !writable(pc.cast(), 4) {
        return E_POINTER;
    }
    let Some(state) = pin_multival(this) else {
        return E_INVALIDARG;
    };
    let len = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.len()
    };
    pc.write_unaligned(len as i32);
    S_OK
}

fn multi_values_vtbl() -> *const usize {
    register_vtable_once(&MULTI_VALUES_VTBL, || {
        [
            multival_qi as *const () as usize,
            multival_add_ref as *const () as usize,
            multival_release as *const () as usize,
            multival_set_key as *const () as usize,
            multival_get_key as *const () as usize,
            multival_get_value as *const () as usize,
            multival_init_value as *const () as usize,
            multival_has_value as *const () as usize,
            multival_insert_value as *const () as usize,
            multival_append_value as *const () as usize,
            multival_delete_value as *const () as usize,
            multival_get_value_at as *const () as usize,
            multival_get_count as *const () as usize,
        ]
    })
}

unsafe fn create_multiple_values_obj(
    items: Vec<Arc<SafePropVariant>>,
    key: PropertyKey,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let stub = Box::into_raw(Box::new(MultiStub {
        vtbls: [multi_values_vtbl()],
    })) as usize;
    let state = Arc::new(MultiValuesState {
        stub,
        inner: Mutex::new(MultiValuesInner {
            retired: false,
            version: 0,
            key,
            items,
        }),
    });
    if let Err(hr) = live_multi_values()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(stub, Arc::clone(&state))
    {
        teardown_multival(&state);
        drop(state);
        return hr;
    }
    let hr = multival_qi(stub as *mut c_void, iid, ppv);
    drop(state);
    release_multival_base(stub);
    hr
}

unsafe fn create_value_object_for_key(
    pv: *const u8,
    key: PropertyKey,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let mut is_multi = false;
    let iid_desc = IID_IPropertyDescription.to_bytes();
    let mut desc_raw = null_mut();
    if PSGetPropertyDescription((&raw const key).cast(), iid_desc.as_ptr(), &mut desc_raw) >= 0 {
        if let Some(desc) = SafeComPtr::from_raw(desc_raw) {
            let mut flags = 0u32;
            if desc.call_hr(8, &[u64::from(PDTF_MULTIPLEVALUES), (&raw mut flags) as u64]) >= 0
                && (flags & PDTF_MULTIPLEVALUES) != 0
            {
                is_multi = true;
            }
        }
    }
    let mut out_raw = null_mut();
    let hr = if is_multi {
        let elems = match extract_pv_elements(pv) {
            Ok(v) => v,
            Err(ehr) => return ehr,
        };
        create_multiple_values_obj(elems, key, iid, &mut out_raw)
    } else {
        create_property_value_obj(pv, key, iid, &mut out_raw)
    };
    if hr < 0 {
        return hr;
    }
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        safe_release_raw(out_raw);
        return E_POINTER;
    }
    ppv.write_unaligned(out_raw);
    hr
}

// ---------------------------------------------------------------------------
// #400: PSCreatePropertyProvider (CPropertyProvider, RVA 0x2e6a0)
// ---------------------------------------------------------------------------

const PP_SLOT_PROVIDER: usize = 0;
const PP_SLOT_NAMED: usize = 1;
const PP_SLOT_INIT: usize = 2;
const PP_SLOT_OBJPROV: usize = 3;
const PP_SLOT_CAPS: usize = 4;
const PP_SLOT_DIAG: usize = 5;
const PP_SLOT_CLASSID: usize = 6;
const PP_SLOT_DELEGATE: usize = 7;
const PP_SLOT_USN: usize = 8;

#[derive(Default)]
struct PropertyProviderInner {
    retired: bool,
    delegate: Option<Arc<SafeComPtr>>,
    cache: Option<Arc<SafeComPtr>>,
    ftm: Option<Arc<OwnedFtm>>,
}

struct PropertyProviderState {
    stub: usize,
    inner: Mutex<PropertyProviderInner>,
}

impl PropertyProviderState {
    fn snapshot(&self) -> Result<(Option<Arc<SafeComPtr>>, Option<Arc<SafeComPtr>>), HRESULT> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return Err(E_INVALIDARG);
        }
        Ok((guard.delegate.clone(), guard.cache.clone()))
    }

    fn is_retired(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).retired
    }
}

fn teardown_pp(state: &PropertyProviderState) {
    let (delegate, cache, ftm) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.retired = true;
        (guard.delegate.take(), guard.cache.take(), guard.ftm.take())
    };
    drop(delegate);
    drop(cache);
    drop(ftm);
}

impl Drop for PropertyProviderState {
    fn drop(&mut self) {
        teardown_pp(self);
        unsafe {
            drop(Box::from_raw(self.stub as *mut MultiStub<9>));
        }
    }
}

static LIVE_PROP_PROVIDERS: OnceLock<Mutex<LiveTable<PropertyProviderState, 9>>> = OnceLock::new();
static PP_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static PP_NAMED_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static PP_INIT_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static PP_OBJPROV_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static PP_CAPS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static PP_DIAG_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static PP_CLASSID_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static PP_DELEGATE_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static PP_USN_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

fn live_pp() -> &'static Mutex<LiveTable<PropertyProviderState, 9>> {
    LIVE_PROP_PROVIDERS.get_or_init(|| Mutex::new(LiveTable::new()))
}

fn pin_pp(ptr: *const c_void, expected_slot: usize) -> Option<Arc<PropertyProviderState>> {
    live_pp()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pin(ptr, expected_slot)
}

fn release_pp_base(base: usize) -> u32 {
    let (refs, removed) = live_pp()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release_base(base);
    if let Some(state) = removed {
        teardown_pp(&state);
        drop(state);
    }
    refs
}

unsafe fn pp_get_or_create_ftm(state: &Arc<PropertyProviderState>) -> Result<Arc<OwnedFtm>, HRESULT> {
    {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return Err(E_INVALIDARG);
        }
        if let Some(ftm) = guard.ftm.as_ref() {
            return Ok(Arc::clone(ftm));
        }
    }
    let mut created = null_mut();
    let hr = CoCreateFreeThreadedMarshaler(state.stub as *mut c_void, &mut created);
    if hr < 0 {
        return Err(hr);
    }
    if created.is_null() || com_method_target(created, 2).is_none() {
        return Err(E_OUTOFMEMORY);
    }
    let candidate = Arc::new(OwnedFtm(created as usize));
    let (chosen, discarded) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.ftm.as_ref() {
            (Ok(Arc::clone(existing)), Some(candidate))
        } else if guard.retired {
            (Err(E_INVALIDARG), Some(candidate))
        } else {
            guard.ftm = Some(Arc::clone(&candidate));
            (Ok(candidate), None)
        }
    };
    drop(discarded);
    chosen
}

unsafe fn pp_qi_inner(
    state: &Arc<PropertyProviderState>,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let target_slot = if *iid == IID_IUnknown
        || *iid == IID_IPropertyStore
        || *iid == IID_IPROPERTY_PROVIDER
    {
        PP_SLOT_PROVIDER
    } else if *iid == IID_INamedPropertyStore {
        PP_SLOT_NAMED
    } else if *iid == IID_IPROPERTY_STORE_INIT {
        PP_SLOT_INIT
    } else if *iid == IID_IOBJECT_PROVIDER {
        PP_SLOT_OBJPROV
    } else if *iid == IID_IPropertyStoreCapabilities {
        PP_SLOT_CAPS
    } else if *iid == IID_IPROPERTY_STORE_WITH_DIAGNOSTIC {
        PP_SLOT_DIAG
    } else if *iid == IID_IOBJECT_WITH_CLASS_IDENTITY {
        PP_SLOT_CLASSID
    } else if *iid == IID_IINITIALIZE_WITH_DELEGATE {
        PP_SLOT_DELEGATE
    } else if *iid == IID_ISET_FILE_CHANGE_SOURCE_INFO {
        PP_SLOT_USN
    } else if *iid == IID_IMarshal {
        let ftm = match pp_get_or_create_ftm(state) {
            Ok(f) => f,
            Err(hr) => return hr,
        };
        return query_ftm_with_pin(live_pp(), state.stub, &ftm, iid, ppv, teardown_pp);
    } else {
        return E_NOINTERFACE;
    };
    let added = live_pp()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add_ref_base(state.stub)
        .is_some();
    if !added {
        return E_INVALIDARG;
    }
    let iface = LiveTable::<PropertyProviderState, 9>::iface_addr(state.stub, target_slot)
        as *mut c_void;
    ppv.write_unaligned(iface);
    S_OK
}

unsafe fn pp_qi_slot(
    this: *mut c_void,
    expected_slot: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(state) = pin_pp(this, expected_slot) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_INVALIDARG;
    };
    pp_qi_inner(&state, &iid, ppv)
}

unsafe fn pp_add_ref_slot(this: *mut c_void, expected_slot: usize) -> u32 {
    live_pp()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add_ref(this, expected_slot)
}

unsafe fn pp_release_slot(this: *mut c_void, expected_slot: usize) -> u32 {
    let (refs, removed) = live_pp()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release(this, expected_slot);
    if let Some(state) = removed {
        teardown_pp(&state);
        drop(state);
    }
    refs
}

unsafe extern "win64" fn pp_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    pp_qi_slot(this, PP_SLOT_PROVIDER, riid, ppv)
}

unsafe extern "win64" fn pp_add_ref(this: *mut c_void) -> u32 {
    pp_add_ref_slot(this, PP_SLOT_PROVIDER)
}

unsafe extern "win64" fn pp_release(this: *mut c_void) -> u32 {
    pp_release_slot(this, PP_SLOT_PROVIDER)
}

unsafe fn pp_get_value_internal(
    state: &Arc<PropertyProviderState>,
    key: PropertyKey,
    pv_out: *mut u8,
    f_append: i32,
    ppsz_path: *mut *mut u16,
) -> HRESULT {
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let (delegate, cache) = match state.snapshot() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut local = LocalPropVariant::empty();
    let mut from_cache = false;
    let mut path_str: Option<String> = None;

    if ppsz_path.is_null() {
        if let Some(ref c) = cache {
            let mut state_val = 0u32;
            if let Ok(raw_chr) = call_com_slot(
                c.as_ptr(),
                9,
                &[
                    (&raw const key) as u64,
                    local.as_mut_ptr() as u64,
                    (&raw mut state_val) as u64,
                ],
            ) {
                let chr = raw_chr as HRESULT;
                if chr == S_OK && state_val == PSC_NORMAL {
                    if let Err(vhr) = local.validate_or_zero() {
                        return vhr;
                    }
                    from_cache = true;
                } else if chr >= 0 && matches!(state_val, PSC_DIRTY | PSC_NOTINSOURCE) {
                    local.clear_after_failed_callback();
                } else {
                    local.clear_after_failed_callback();
                }
            }
        }
    }

    let mut hr = S_OK;
    if !from_cache {
        let Some(ref del) = delegate else {
            return E_INVALIDARG;
        };
        if !ppsz_path.is_null() {
            let mut diag_ok = false;
            if let Ok(diag) = del.query_interface(&IID_IPROPERTY_STORE_WITH_DIAGNOSTIC) {
                let mut raw_path: *mut u16 = null_mut();
                if let Ok(raw_dhr) = call_com_slot(
                    diag.as_ptr(),
                    3,
                    &[
                        (&raw const key) as u64,
                        local.as_mut_ptr() as u64,
                        f_append as u32 as u64,
                        (&raw mut raw_path) as u64,
                    ],
                ) {
                    let dhr = raw_dhr as HRESULT;
                    if dhr >= 0 {
                        if let Err(vhr) = local.validate_or_zero() {
                            if !raw_path.is_null() {
                                CoTaskMemFree(raw_path.cast());
                            }
                            return vhr;
                        }
                        diag_ok = true;
                        hr = dhr;
                        if !raw_path.is_null() {
                            if let Ok(units) = read_bounded_wide(raw_path, MAX_WCHARS) {
                                path_str = Some(String::from_utf16_lossy(&units));
                            }
                            CoTaskMemFree(raw_path.cast());
                        }
                    } else {
                        local.clear_after_failed_callback();
                        if !raw_path.is_null() {
                            CoTaskMemFree(raw_path.cast());
                        }
                    }
                }
            }
            if !diag_ok {
                hr = del.call_hr(5, &[(&raw const key) as u64, local.as_mut_ptr() as u64]);
                if hr < 0 {
                    local.clear_after_failed_callback();
                    return hr;
                }
                if let Err(vhr) = local.validate_or_zero() {
                    return vhr;
                }
                if pv_vt(local.as_ptr()) != VT_EMPTY {
                    if let Ok(cid) = del.query_interface(&IID_IOBJECT_WITH_CLASS_IDENTITY) {
                        let mut raw_id: *mut u16 = null_mut();
                        if cid.call_hr(3, &[(&raw mut raw_id) as u64]) >= 0 && !raw_id.is_null() {
                            if let Ok(units) = read_bounded_wide(raw_id, MAX_WCHARS) {
                                path_str = Some(String::from_utf16_lossy(&units));
                            }
                            CoTaskMemFree(raw_id.cast());
                        }
                    }
                }
            }
        } else {
            hr = del.call_hr(5, &[(&raw const key) as u64, local.as_mut_ptr() as u64]);
            if hr < 0 {
                local.clear_after_failed_callback();
                return hr;
            }
            if let Err(vhr) = local.validate_or_zero() {
                return vhr;
            }
        }
    }

    let vt = pv_vt(local.as_ptr());
    if vt == VT_NULL {
        local.clear();
    } else if vt != VT_EMPTY && key.fmtid != PSGUID_FOLDER_COLUMNID {
        let iid_desc = IID_IPropertyDescription.to_bytes();
        let mut desc_raw = null_mut();
        if PSGetPropertyDescription((&raw const key).cast(), iid_desc.as_ptr(), &mut desc_raw) >= 0
        {
            if let Some(desc) = SafeComPtr::from_raw(desc_raw) {
                let chr = desc.call_hr(21, &[local.as_mut_ptr() as u64]);
                if chr < 0 {
                    if chr == E_OUTOFMEMORY {
                        local.clear();
                        return E_OUTOFMEMORY;
                    }
                    local.clear();
                    hr = INPLACE_S_TRUNCATED;
                } else {
                    hr = chr;
                }
            }
        }
    }

    if hr >= 0 && !from_cache && ppsz_path.is_null() && !state.is_retired() {
        if let Some(ref c) = cache {
            let _ = c.call_hr(6, &[(&raw const key) as u64, local.as_ptr() as u64]);
        }
    }

    let mut path_mem: *mut u16 = null_mut();
    if !ppsz_path.is_null() && pv_vt(local.as_ptr()) != VT_EMPTY {
        let final_path = if f_append != 0 {
            match path_str {
                Some(ref existing) if !existing.is_empty() => {
                    format!("{existing}\\PropertyProvider")
                }
                _ => "PropertyProvider".to_string(),
            }
        } else {
            path_str.unwrap_or_default()
        };
        if final_path.encode_utf16().count() > MAX_WCHARS {
            return E_OUTOFMEMORY;
        }
        if !final_path.is_empty() {
            path_mem = alloc_cotask_wide(&final_path);
            if path_mem.is_null() {
                return E_OUTOFMEMORY;
            }
        }
    }

    // Revalidate ALL output pointers before transferring any ownership so a
    // callback-retired buffer never leaks `path_mem` or leaves partial output.
    let pv_ok = writable(pv_out, 24);
    let path_ok = ppsz_path.is_null() || writable(ppsz_path.cast(), size_of::<*mut u16>());
    if !pv_ok || !path_ok {
        if !path_mem.is_null() {
            CoTaskMemFree(path_mem.cast());
        }
        return E_POINTER;
    }
    if !path_mem.is_null() {
        ppsz_path.write_unaligned(path_mem);
    }
    let bytes = local.into_bytes();
    copy_nonoverlapping(bytes.as_ptr(), pv_out, 24);
    hr
}

unsafe extern "win64" fn pp_get_count(this: *mut c_void, c_props: *mut u32) -> HRESULT {
    if !writable(c_props.cast(), 4) {
        return E_POINTER;
    }
    c_props.write_unaligned(0);
    let Some(state) = pin_pp(this, PP_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let (delegate, _) = match state.snapshot() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let Some(del) = delegate else {
        return E_INVALIDARG;
    };
    let mut count = 0u32;
    let hr = del.call_hr(3, &[(&raw mut count) as u64]);
    if hr >= 0 {
        if !writable(c_props.cast(), 4) {
            return E_POINTER;
        }
        c_props.write_unaligned(count);
    }
    hr
}

unsafe extern "win64" fn pp_get_at(this: *mut c_void, index: u32, pkey: *mut u8) -> HRESULT {
    if !writable(pkey, size_of::<PropertyKey>()) {
        return E_POINTER;
    }
    write_pkey(pkey, PropertyKey::default());
    let Some(state) = pin_pp(this, PP_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let (delegate, _) = match state.snapshot() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let Some(del) = delegate else {
        return E_INVALIDARG;
    };
    let mut out = PropertyKey::default();
    let hr = del.call_hr(4, &[u64::from(index), (&raw mut out) as u64]);
    if hr >= 0 {
        if !writable(pkey, size_of::<PropertyKey>()) {
            return E_POINTER;
        }
        write_pkey(pkey, out);
    }
    hr
}

unsafe extern "win64" fn pp_get_value(this: *mut c_void, key: *const u8, pv: *mut u8) -> HRESULT {
    if !writable(pv, 24) {
        return E_POINTER;
    }
    pv_init(pv);
    let Some(state) = pin_pp(this, PP_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(key) else {
        return E_INVALIDARG;
    };
    pp_get_value_internal(&state, pk, pv, 0, null_mut())
}

unsafe extern "win64" fn pp_set_value(
    this: *mut c_void,
    key: *const u8,
    pv: *const u8,
) -> HRESULT {
    let Some(state) = pin_pp(this, PP_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(key) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let mut owned = match safe_pv_copy_local(pv) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let (delegate, cache) = match state.snapshot() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let Some(del) = delegate else {
        return E_INVALIDARG;
    };
    if com_method_target(del.as_ptr(), 6).is_none() {
        return E_POINTER;
    }

    let mut truncated = false;
    let iid_desc = IID_IPropertyDescription.to_bytes();
    let mut desc_raw = null_mut();
    if PSGetPropertyDescription((&raw const pk).cast(), iid_desc.as_ptr(), &mut desc_raw) >= 0 {
        if let Some(desc) = SafeComPtr::from_raw(desc_raw) {
            let is_canon = desc.call_hr(23, &[owned.as_ptr() as u64]);
            if is_canon == S_FALSE {
                let chr = desc.call_hr(21, &[owned.as_mut_ptr() as u64]);
                if chr < 0 {
                    return chr;
                }
                if chr == INPLACE_S_TRUNCATED {
                    truncated = true;
                }
            } else if is_canon != S_OK && pv_vt(owned.as_ptr()) != VT_EMPTY {
                return TYPE_E_TYPEMISMATCH;
            }
        }
    }

    let hr = del.call_hr(6, &[(&raw const pk) as u64, owned.as_ptr() as u64]);
    if hr >= 0 && !state.is_retired() {
        if let Some(ref c) = cache {
            let _ = c.call_hr(6, &[(&raw const pk) as u64, owned.as_ptr() as u64]);
        }
    }
    if hr >= 0 && truncated {
        INPLACE_S_TRUNCATED
    } else {
        hr
    }
}

unsafe extern "win64" fn pp_commit(this: *mut c_void) -> HRESULT {
    let Some(state) = pin_pp(this, PP_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let (delegate, _) = match state.snapshot() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let Some(del) = delegate else {
        return E_INVALIDARG;
    };
    del.call_hr(7, &[])
}

unsafe extern "win64" fn pp_get_value_object(
    this: *mut c_void,
    key: *const u8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(state) = pin_pp(this, PP_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(key) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_INVALIDARG;
    };
    let mut local = LocalPropVariant::empty();
    let hr = pp_get_value_internal(&state, pk, local.as_mut_ptr(), 0, null_mut());
    if hr < 0 {
        return hr;
    }
    create_value_object_for_key(local.as_ptr(), pk, &iid, ppv)
}

macro_rules! pp_sub_iunknown {
    ($slot:expr, $qi:ident, $addref:ident, $release:ident) => {
        unsafe extern "win64" fn $qi(
            p: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            pp_qi_slot(p, $slot, riid, ppv)
        }
        unsafe extern "win64" fn $addref(p: *mut c_void) -> u32 {
            pp_add_ref_slot(p, $slot)
        }
        unsafe extern "win64" fn $release(p: *mut c_void) -> u32 {
            pp_release_slot(p, $slot)
        }
    };
}

pp_sub_iunknown!(PP_SLOT_NAMED, pp_named_qi, pp_named_add_ref, pp_named_release);
pp_sub_iunknown!(PP_SLOT_INIT, pp_init_qi, pp_init_add_ref, pp_init_release);
pp_sub_iunknown!(PP_SLOT_OBJPROV, pp_objprov_qi, pp_objprov_add_ref, pp_objprov_release);
pp_sub_iunknown!(PP_SLOT_CAPS, pp_caps_qi, pp_caps_add_ref, pp_caps_release);
pp_sub_iunknown!(PP_SLOT_DIAG, pp_diag_qi, pp_diag_add_ref, pp_diag_release);
pp_sub_iunknown!(PP_SLOT_CLASSID, pp_classid_qi, pp_classid_add_ref, pp_classid_release);
pp_sub_iunknown!(PP_SLOT_DELEGATE, pp_delegate_qi, pp_delegate_add_ref, pp_delegate_release);
pp_sub_iunknown!(PP_SLOT_USN, pp_usn_qi, pp_usn_add_ref, pp_usn_release);

unsafe fn pp_query_delegate_iface(
    state: &Arc<PropertyProviderState>,
    iid: &Guid,
) -> Result<SafeComPtr, HRESULT> {
    let (delegate, _) = state.snapshot()?;
    let Some(del) = delegate else {
        return Err(E_NOINTERFACE);
    };
    del.query_interface(iid)
}

unsafe extern "win64" fn pp_named_get_value(
    p: *mut c_void,
    name: LPCWSTR,
    pv: *mut u8,
) -> HRESULT {
    if !writable(pv, 24) {
        return E_POINTER;
    }
    pv_init(pv);
    let Some(state) = pin_pp(p, PP_SLOT_NAMED) else {
        return E_INVALIDARG;
    };
    let mut name_z = match read_bounded_wide(name, MAX_WCHARS) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    name_z.push(0);
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let named = match pp_query_delegate_iface(&state, &IID_INamedPropertyStore) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let mut local = LocalPropVariant::empty();
    let hr = named.call_hr(3, &[name_z.as_ptr() as u64, local.as_mut_ptr() as u64]);
    if hr < 0 {
        local.clear_after_failed_callback();
        return hr;
    }
    if let Err(vhr) = local.validate_or_zero() {
        return vhr;
    }
    if !writable(pv, 24) {
        return E_POINTER;
    }
    let bytes = local.into_bytes();
    copy_nonoverlapping(bytes.as_ptr(), pv, 24);
    hr
}

unsafe extern "win64" fn pp_named_set_value(
    p: *mut c_void,
    name: LPCWSTR,
    pv: *const u8,
) -> HRESULT {
    let Some(state) = pin_pp(p, PP_SLOT_NAMED) else {
        return E_INVALIDARG;
    };
    let mut name_z = match read_bounded_wide(name, MAX_WCHARS) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    name_z.push(0);
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let owned = match safe_pv_copy_local(pv) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let named = match pp_query_delegate_iface(&state, &IID_INamedPropertyStore) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    named.call_hr(4, &[name_z.as_ptr() as u64, owned.as_ptr() as u64])
}

unsafe extern "win64" fn pp_named_get_count(p: *mut c_void, count: *mut u32) -> HRESULT {
    if !writable(count.cast(), 4) {
        return E_POINTER;
    }
    count.write_unaligned(0);
    let Some(state) = pin_pp(p, PP_SLOT_NAMED) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let named = match pp_query_delegate_iface(&state, &IID_INamedPropertyStore) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let mut local_count = 0u32;
    let hr = named.call_hr(5, &[(&raw mut local_count) as u64]);
    if hr >= 0 {
        if !writable(count.cast(), 4) {
            return E_POINTER;
        }
        count.write_unaligned(local_count);
    }
    hr
}

unsafe extern "win64" fn pp_named_get_at(
    p: *mut c_void,
    index: u32,
    name: *mut *mut u16,
) -> HRESULT {
    if !writable(name.cast(), size_of::<*mut u16>()) {
        return E_POINTER;
    }
    write_null_out(name);
    let Some(state) = pin_pp(p, PP_SLOT_NAMED) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let named = match pp_query_delegate_iface(&state, &IID_INamedPropertyStore) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let mut local_name: *mut u16 = null_mut();
    let hr = named.call_hr(6, &[u64::from(index), (&raw mut local_name) as u64]);
    if hr >= 0 {
        if !writable(name.cast(), size_of::<*mut u16>()) {
            if !local_name.is_null() {
                SysFreeString(local_name);
            }
            return E_POINTER;
        }
        name.write_unaligned(local_name);
    }
    hr
}

unsafe extern "win64" fn pp_init_set_cache(p: *mut c_void, cache: *mut c_void) -> HRESULT {
    let Some(state) = pin_pp(p, PP_SLOT_INIT) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let next = if cache.is_null() {
        None
    } else {
        if LiveTable::<PropertyProviderState, 9>::owns_iface(state.stub, cache) {
            return E_INVALIDARG;
        }
        let Some(retained) = SafeComPtr::retain(cache) else {
            return E_INVALIDARG;
        };
        Some(Arc::new(retained))
    };
    let (hr, old_or_rejected) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            (E_INVALIDARG, next)
        } else {
            (S_OK, std::mem::replace(&mut guard.cache, next))
        }
    };
    drop(old_or_rejected);
    hr
}

unsafe extern "win64" fn pp_objprov_query_object(
    p: *mut c_void,
    guid_obj: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(state) = pin_pp(p, PP_SLOT_OBJPROV) else {
        return E_INVALIDARG;
    };
    let Some(obj_id) = read_checked_guid(guid_obj) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let prov = match pp_query_delegate_iface(&state, &IID_IOBJECT_PROVIDER) {
        Ok(o) => o,
        Err(hr) => return hr,
    };
    let mut out_raw: *mut c_void = null_mut();
    let hr = prov.call_hr(
        3,
        &[
            (&raw const obj_id) as u64,
            (&raw const iid) as u64,
            (&raw mut out_raw) as u64,
        ],
    );
    if hr >= 0 {
        if !writable(ppv.cast(), size_of::<*mut c_void>()) {
            if !out_raw.is_null() {
                safe_release_raw(out_raw);
            }
            return E_POINTER;
        }
        ppv.write_unaligned(out_raw);
    }
    hr
}

unsafe extern "win64" fn pp_caps_is_writable(p: *mut c_void, key: *const u8) -> HRESULT {
    let Some(state) = pin_pp(p, PP_SLOT_CAPS) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(key) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let Ok(caps) = pp_query_delegate_iface(&state, &IID_IPropertyStoreCapabilities) else {
        return S_OK;
    };
    let hr = caps.call_hr(3, &[(&raw const pk) as u64]);
    if hr == S_OK { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn pp_diag_get_value_and_path(
    p: *mut c_void,
    key: *const u8,
    pv: *mut u8,
    f_append: i32,
    ppsz_path: *mut *mut u16,
) -> HRESULT {
    if !writable(ppsz_path.cast(), size_of::<*mut u16>()) {
        return E_INVALIDARG;
    }
    if !writable(pv, 24) {
        write_null_out(ppsz_path);
        return E_POINTER;
    }
    if ranges_overlap(pv as usize, 24, ppsz_path as usize, size_of::<*mut u16>()) {
        return E_INVALIDARG;
    }
    write_null_out(ppsz_path);
    pv_init(pv);
    let Some(state) = pin_pp(p, PP_SLOT_DIAG) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(key) else {
        return E_INVALIDARG;
    };
    pp_get_value_internal(&state, pk, pv, f_append, ppsz_path)
}

unsafe extern "win64" fn pp_diag_get_named_and_path(
    p: *mut c_void,
    _name: LPCWSTR,
    pv: *mut u8,
    _f_append: i32,
    ppsz_path: *mut *mut u16,
) -> HRESULT {
    let Some(_state) = pin_pp(p, PP_SLOT_DIAG) else {
        return E_INVALIDARG;
    };
    if writable(pv, 24) {
        pv_init(pv);
    }
    if writable(ppsz_path.cast(), size_of::<*mut u16>()) {
        write_null_out(ppsz_path);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn pp_classid_get(p: *mut c_void, out: *mut *mut u16) -> HRESULT {
    if !writable(out.cast(), size_of::<*mut u16>()) {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(_state) = pin_pp(p, PP_SLOT_CLASSID) else {
        return E_INVALIDARG;
    };
    let mem = alloc_cotask_wide("PropertyProvider");
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(mem);
    S_OK
}

unsafe extern "win64" fn pp_delegate_init(p: *mut c_void, punk: *mut c_void) -> HRESULT {
    let Some(state) = pin_pp(p, PP_SLOT_DELEGATE) else {
        return E_INVALIDARG;
    };
    if LiveTable::<PropertyProviderState, 9>::owns_iface(state.stub, punk) {
        return E_INVALIDARG;
    }
    let Some(qi_target) = com_method_target(punk, 0) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let mut store_raw = null_mut();
    let hr = crate::call_guest8(
        qi_target,
        punk as u64,
        (&IID_IPropertyStore as *const Guid) as u64,
        (&raw mut store_raw) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let Some(store) = SafeComPtr::from_raw(store_raw) else {
        return E_NOINTERFACE;
    };
    if LiveTable::<PropertyProviderState, 9>::owns_iface(state.stub, store.as_ptr()) {
        drop(store);
        return E_INVALIDARG;
    }
    let next = Arc::new(store);
    let (res, old_or_rejected) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            (E_INVALIDARG, Some(next))
        } else {
            (S_OK, guard.delegate.replace(next))
        }
    };
    drop(old_or_rejected);
    res
}

unsafe extern "win64" fn pp_usn_set(p: *mut c_void, usn: u32) -> HRESULT {
    let Some(state) = pin_pp(p, PP_SLOT_USN) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let iface = match pp_query_delegate_iface(&state, &IID_ISET_FILE_CHANGE_SOURCE_INFO) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    iface.call_hr(3, &[u64::from(usn)])
}

unsafe extern "win64" fn pp_usn_get(p: *mut c_void, usn: *mut u32) -> HRESULT {
    if !writable(usn.cast(), 4) {
        return E_POINTER;
    }
    usn.write_unaligned(0);
    let Some(state) = pin_pp(p, PP_SLOT_USN) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let iface = match pp_query_delegate_iface(&state, &IID_ISET_FILE_CHANGE_SOURCE_INFO) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    let mut local_usn = 0u32;
    let hr = iface.call_hr(4, &[(&raw mut local_usn) as u64]);
    if hr >= 0 {
        if !writable(usn.cast(), 4) {
            return E_POINTER;
        }
        usn.write_unaligned(local_usn);
    }
    hr
}

fn pp_vtbl() -> *const usize {
    register_vtable_once(&PP_VTBL, || {
        [
            pp_qi as *const () as usize,
            pp_add_ref as *const () as usize,
            pp_release as *const () as usize,
            pp_get_count as *const () as usize,
            pp_get_at as *const () as usize,
            pp_get_value as *const () as usize,
            pp_set_value as *const () as usize,
            pp_commit as *const () as usize,
            pp_get_value_object as *const () as usize,
        ]
    })
}

fn pp_named_vtbl() -> *const usize {
    register_vtable_once(&PP_NAMED_VTBL, || {
        [
            pp_named_qi as *const () as usize,
            pp_named_add_ref as *const () as usize,
            pp_named_release as *const () as usize,
            pp_named_get_value as *const () as usize,
            pp_named_set_value as *const () as usize,
            pp_named_get_count as *const () as usize,
            pp_named_get_at as *const () as usize,
        ]
    })
}

fn pp_init_vtbl() -> *const usize {
    register_vtable_once(&PP_INIT_VTBL, || {
        [
            pp_init_qi as *const () as usize,
            pp_init_add_ref as *const () as usize,
            pp_init_release as *const () as usize,
            pp_init_set_cache as *const () as usize,
        ]
    })
}

fn pp_objprov_vtbl() -> *const usize {
    register_vtable_once(&PP_OBJPROV_VTBL, || {
        [
            pp_objprov_qi as *const () as usize,
            pp_objprov_add_ref as *const () as usize,
            pp_objprov_release as *const () as usize,
            pp_objprov_query_object as *const () as usize,
        ]
    })
}

fn pp_caps_vtbl() -> *const usize {
    register_vtable_once(&PP_CAPS_VTBL, || {
        [
            pp_caps_qi as *const () as usize,
            pp_caps_add_ref as *const () as usize,
            pp_caps_release as *const () as usize,
            pp_caps_is_writable as *const () as usize,
        ]
    })
}

fn pp_diag_vtbl() -> *const usize {
    register_vtable_once(&PP_DIAG_VTBL, || {
        [
            pp_diag_qi as *const () as usize,
            pp_diag_add_ref as *const () as usize,
            pp_diag_release as *const () as usize,
            pp_diag_get_value_and_path as *const () as usize,
            pp_diag_get_named_and_path as *const () as usize,
        ]
    })
}

fn pp_classid_vtbl() -> *const usize {
    register_vtable_once(&PP_CLASSID_VTBL, || {
        [
            pp_classid_qi as *const () as usize,
            pp_classid_add_ref as *const () as usize,
            pp_classid_release as *const () as usize,
            pp_classid_get as *const () as usize,
        ]
    })
}

fn pp_delegate_vtbl() -> *const usize {
    register_vtable_once(&PP_DELEGATE_VTBL, || {
        [
            pp_delegate_qi as *const () as usize,
            pp_delegate_add_ref as *const () as usize,
            pp_delegate_release as *const () as usize,
            pp_delegate_init as *const () as usize,
        ]
    })
}

fn pp_usn_vtbl() -> *const usize {
    register_vtable_once(&PP_USN_VTBL, || {
        [
            pp_usn_qi as *const () as usize,
            pp_usn_add_ref as *const () as usize,
            pp_usn_release as *const () as usize,
            pp_usn_set as *const () as usize,
            pp_usn_get as *const () as usize,
        ]
    })
}

/// `#400`: `HRESULT PSCreatePropertyProvider(IUnknown *punkDelegate, REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn PropsysOrdinal400(
    punk_delegate: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_checked_guid(riid.cast()) else {
        return E_INVALIDARG;
    };
    let Some(qi_target) = com_method_target(punk_delegate, 0) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };

    let mut store_raw = null_mut();
    let qhr = crate::call_guest8(
        qi_target,
        punk_delegate as u64,
        (&IID_IPropertyStore as *const Guid) as u64,
        (&raw mut store_raw) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if qhr < 0 {
        return qhr;
    }
    let Some(store) = SafeComPtr::from_raw(store_raw) else {
        return E_NOINTERFACE;
    };
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        drop(store);
        return E_POINTER;
    }

    let stub = Box::into_raw(Box::new(MultiStub {
        vtbls: [
            pp_vtbl(),
            pp_named_vtbl(),
            pp_init_vtbl(),
            pp_objprov_vtbl(),
            pp_caps_vtbl(),
            pp_diag_vtbl(),
            pp_classid_vtbl(),
            pp_delegate_vtbl(),
            pp_usn_vtbl(),
        ],
    })) as usize;
    let state = Arc::new(PropertyProviderState {
        stub,
        inner: Mutex::new(PropertyProviderInner {
            retired: false,
            delegate: Some(Arc::new(store)),
            cache: None,
            ftm: None,
        }),
    });
    if let Err(hr) = live_pp()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(stub, Arc::clone(&state))
    {
        teardown_pp(&state);
        drop(state);
        return hr;
    }
    let hr = pp_qi_inner(&state, &iid, ppv);
    drop(state);
    release_pp_base(stub);
    hr
}

// ---------------------------------------------------------------------------
// #415: PSCreateAggregatePropertyProvider (CAggregatePropertyProvider, RVA 0x69b70)
// ---------------------------------------------------------------------------

const AGG_SLOT_PROVIDER: usize = 0;
const AGG_SLOT_CAPS: usize = 1;
const AGG_SLOT_CONTAINER: usize = 2;
const AGG_SLOT_INIT_STORES: usize = 3;
const AGG_SLOT_INIT_ITEMS: usize = 4;
const AGG_SLOT_CLASSID: usize = 5;

#[derive(Default)]
struct AggregateProviderInner {
    retired: bool,
    initializing: bool,
    initialized: bool,
    stores: Vec<Arc<SafeComPtr>>,
    ftm: Option<Arc<OwnedFtm>>,
}

struct AggregateProviderState {
    stub: usize,
    inner: Mutex<AggregateProviderInner>,
}

impl AggregateProviderState {
    fn snapshot(&self) -> Result<Vec<Arc<SafeComPtr>>, HRESULT> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return Err(E_INVALIDARG);
        }
        Ok(guard.stores.clone())
    }
}

fn teardown_agg(state: &AggregateProviderState) {
    let (stores, ftm) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.retired = true;
        guard.initializing = false;
        (std::mem::take(&mut guard.stores), guard.ftm.take())
    };
    drop(stores);
    drop(ftm);
}

impl Drop for AggregateProviderState {
    fn drop(&mut self) {
        teardown_agg(self);
        unsafe {
            drop(Box::from_raw(self.stub as *mut MultiStub<6>));
        }
    }
}

static LIVE_AGG_PROVIDERS: OnceLock<Mutex<LiveTable<AggregateProviderState, 6>>> = OnceLock::new();
static AGG_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static AGG_CAPS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static AGG_CONT_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static AGG_INIT_STORES_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static AGG_INIT_ITEMS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static AGG_CLASSID_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn live_agg() -> &'static Mutex<LiveTable<AggregateProviderState, 6>> {
    LIVE_AGG_PROVIDERS.get_or_init(|| Mutex::new(LiveTable::new()))
}

fn pin_agg(ptr: *const c_void, expected_slot: usize) -> Option<Arc<AggregateProviderState>> {
    live_agg()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pin(ptr, expected_slot)
}

fn release_agg_base(base: usize) -> u32 {
    let (refs, removed) = live_agg()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release_base(base);
    if let Some(state) = removed {
        teardown_agg(&state);
        drop(state);
    }
    refs
}

unsafe fn agg_get_or_create_ftm(
    state: &Arc<AggregateProviderState>,
) -> Result<Arc<OwnedFtm>, HRESULT> {
    {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return Err(E_INVALIDARG);
        }
        if let Some(ftm) = guard.ftm.as_ref() {
            return Ok(Arc::clone(ftm));
        }
    }
    let mut created = null_mut();
    let hr = CoCreateFreeThreadedMarshaler(state.stub as *mut c_void, &mut created);
    if hr < 0 {
        return Err(hr);
    }
    if created.is_null() || com_method_target(created, 2).is_none() {
        return Err(E_OUTOFMEMORY);
    }
    let candidate = Arc::new(OwnedFtm(created as usize));
    let (chosen, discarded) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.ftm.as_ref() {
            (Ok(Arc::clone(existing)), Some(candidate))
        } else if guard.retired {
            (Err(E_INVALIDARG), Some(candidate))
        } else {
            guard.ftm = Some(Arc::clone(&candidate));
            (Ok(candidate), None)
        }
    };
    drop(discarded);
    chosen
}

unsafe fn agg_qi_inner(
    state: &Arc<AggregateProviderState>,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let target_slot = if *iid == IID_IUnknown
        || *iid == IID_IPropertyStore
        || *iid == IID_IPROPERTY_PROVIDER
    {
        AGG_SLOT_PROVIDER
    } else if *iid == IID_IPropertyStoreCapabilities {
        AGG_SLOT_CAPS
    } else if *iid == IID_IPROPERTY_STORE_CONTAINER {
        AGG_SLOT_CONTAINER
    } else if *iid == IID_IINITIALIZE_WITH_PROPERTY_STORES {
        AGG_SLOT_INIT_STORES
    } else if *iid == IID_IINITIALIZE_WITH_ITEM_ARRAY_AND_GPS_FLAGS {
        AGG_SLOT_INIT_ITEMS
    } else if *iid == IID_IOBJECT_WITH_CLASS_IDENTITY {
        AGG_SLOT_CLASSID
    } else if *iid == IID_IMarshal {
        let ftm = match agg_get_or_create_ftm(state) {
            Ok(f) => f,
            Err(hr) => return hr,
        };
        return query_ftm_with_pin(live_agg(), state.stub, &ftm, iid, ppv, teardown_agg);
    } else {
        return E_NOINTERFACE;
    };
    let added = live_agg()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add_ref_base(state.stub)
        .is_some();
    if !added {
        return E_INVALIDARG;
    }
    let iface = LiveTable::<AggregateProviderState, 6>::iface_addr(state.stub, target_slot)
        as *mut c_void;
    ppv.write_unaligned(iface);
    S_OK
}

unsafe fn agg_qi_slot(
    this: *mut c_void,
    expected_slot: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(state) = pin_agg(this, expected_slot) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_INVALIDARG;
    };
    agg_qi_inner(&state, &iid, ppv)
}

unsafe fn agg_add_ref_slot(this: *mut c_void, expected_slot: usize) -> u32 {
    live_agg()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add_ref(this, expected_slot)
}

unsafe fn agg_release_slot(this: *mut c_void, expected_slot: usize) -> u32 {
    let (refs, removed) = live_agg()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release(this, expected_slot);
    if let Some(state) = removed {
        teardown_agg(&state);
        drop(state);
    }
    refs
}

unsafe extern "win64" fn agg_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    agg_qi_slot(this, AGG_SLOT_PROVIDER, riid, ppv)
}

unsafe extern "win64" fn agg_add_ref(this: *mut c_void) -> u32 {
    agg_add_ref_slot(this, AGG_SLOT_PROVIDER)
}

unsafe extern "win64" fn agg_release(this: *mut c_void) -> u32 {
    agg_release_slot(this, AGG_SLOT_PROVIDER)
}

unsafe extern "win64" fn agg_get_count(this: *mut c_void, pc: *mut u32) -> HRESULT {
    let Some(_state) = pin_agg(this, AGG_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    if writable(pc.cast(), 4) {
        pc.write_unaligned(0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn agg_get_at(this: *mut c_void, _idx: u32, pkey: *mut u8) -> HRESULT {
    let Some(_state) = pin_agg(this, AGG_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    if writable(pkey, size_of::<PropertyKey>()) {
        write_pkey(pkey, PropertyKey::default());
    }
    E_NOTIMPL
}

unsafe extern "win64" fn agg_set_value(
    this: *mut c_void,
    _key: *const u8,
    _pv: *const u8,
) -> HRESULT {
    let Some(_state) = pin_agg(this, AGG_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn agg_commit(this: *mut c_void) -> HRESULT {
    let Some(_state) = pin_agg(this, AGG_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    STG_E_ACCESSDENIED
}

unsafe fn agg_read_store_pv(store: &SafeComPtr, key: PropertyKey) -> Result<LocalPropVariant, HRESULT> {
    let mut pv = LocalPropVariant::empty();
    let hr = store.call_hr(5, &[(&raw const key) as u64, pv.as_mut_ptr() as u64]);
    if hr < 0 {
        pv.clear_after_failed_callback();
        return Err(hr);
    }
    pv.validate_or_zero()?;
    Ok(pv)
}

unsafe fn agg_multival_intersection(
    stores: &[Arc<SafeComPtr>],
    key: PropertyKey,
) -> Result<Vec<Arc<SafePropVariant>>, HRESULT> {
    let mut common: Option<Vec<Arc<SafePropVariant>>> = None;
    for store in stores {
        let pv = match agg_read_store_pv(store, key) {
            Ok(v) => v,
            Err(_) => {
                common = Some(Vec::new());
                break;
            }
        };
        let elems = extract_pv_elements(pv.as_ptr())?;
        drop(pv);
        match common {
            None => {
                let mut dedup = Vec::new();
                for e in elems {
                    if !dedup.iter().any(|cur: &Arc<SafePropVariant>| {
                        safe_pv_compare(cur.raw.as_ptr(), e.raw.as_ptr(), 0, PVCF_USESTRCMPI) == 0
                    }) {
                        dedup.push(e);
                    }
                }
                common = Some(dedup);
            }
            Some(ref mut cur_list) => {
                cur_list.retain(|existing| {
                    elems.iter().any(|cand| {
                        safe_pv_compare(
                            existing.raw.as_ptr(),
                            cand.raw.as_ptr(),
                            0,
                            PVCF_USESTRCMPI,
                        ) == 0
                    })
                });
                if cur_list.is_empty() {
                    break;
                }
            }
        }
    }
    let mut items = common.unwrap_or_default();
    items.sort_by(|a, b| safe_pv_total_cmp(a.raw.as_ptr(), b.raw.as_ptr(), PVCF_USESTRCMPI));
    Ok(items)
}

unsafe fn agg_compute_value(
    stores: &[Arc<SafeComPtr>],
    key: PropertyKey,
) -> Result<(LocalPropVariant, HRESULT), HRESULT> {
    if stores.is_empty() {
        return Err(E_UNEXPECTED);
    }

    let mut agg_type = 0u32;
    let mut is_multi = false;
    let mut prop_vt = VT_EMPTY;

    let iid_desc = IID_IPropertyDescription.to_bytes();
    let mut desc_raw = null_mut();
    let dhr = PSGetPropertyDescription((&raw const key).cast(), iid_desc.as_ptr(), &mut desc_raw);
    if dhr < 0 {
        return Err(dhr);
    }
    let Some(desc) = SafeComPtr::from_raw(desc_raw) else {
        return Err(E_NOINTERFACE);
    };
    let mut tf = 0u32;
    if desc.call_hr(8, &[u64::from(PDTF_MULTIPLEVALUES), (&raw mut tf) as u64]) >= 0
        && (tf & PDTF_MULTIPLEVALUES) != 0
    {
        is_multi = true;
    }
    let _ = desc.call_hr(5, &[(&raw mut prop_vt) as u64]);

    // Retail CAggregatePropertyProvider::_GetValue (0x6a024): any PDTF_MULTIPLEVALUES
    // property with VT_VECTOR|VT_LPWSTR or VT_NULL computes the sorted intersection.
    if is_multi && (prop_vt == (VT_VECTOR | VT_LPWSTR) || prop_vt == VT_NULL) {
        let items = agg_multival_intersection(stores, key)?;
        return Ok((pack_pv_elements(&items)?, S_OK));
    }

    let _ = desc.call_hr(18, &[(&raw mut agg_type) as u64]);
    let mode = if is_multi { 0 } else { agg_type };
    match mode {
        // 0: PDAT_DEFAULT — equal across all stores else VT_ERROR(DISP_E_NOTACOLLECTION)
        0 => {
            let mut first = LocalPropVariant::empty();
            let mut differs = false;
            for (idx, store) in stores.iter().enumerate() {
                let cur = match agg_read_store_pv(store, key) {
                    Ok(v) => v,
                    Err(_) => LocalPropVariant::empty(),
                };
                if idx == 0 {
                    first = cur;
                } else {
                    if safe_pv_compare(cur.as_ptr(), first.as_ptr(), 0, 0) != 0 {
                        differs = true;
                    }
                    drop(cur);
                    if differs {
                        break;
                    }
                }
            }
            if differs {
                let mut err_pv = LocalPropVariant::empty();
                pv_set_vt(err_pv.as_mut_ptr(), VT_ERROR);
                err_pv
                    .as_mut_ptr()
                    .add(8)
                    .cast::<u32>()
                    .write_unaligned(DISP_E_NOTACOLLECTION);
                Ok((err_pv, S_OK))
            } else {
                Ok((first, S_OK))
            }
        }
        // 1: PDAT_FIRST — first non-empty value
        1 => {
            for store in stores {
                let Ok(cur) = agg_read_store_pv(store, key) else {
                    continue;
                };
                if pv_vt(cur.as_ptr()) != VT_EMPTY {
                    return Ok((cur, S_OK));
                }
            }
            Ok((LocalPropVariant::empty(), S_OK))
        }
        // 2: PDAT_SUM / 3: PDAT_AVERAGE
        2 | 3 => {
            let mut acc = LocalPropVariant::empty();
            let mut count = 0u32;
            for store in stores {
                let Ok(cur) = agg_read_store_pv(store, key) else {
                    continue;
                };
                if pv_vt(cur.as_ptr()) != VT_EMPTY {
                    if count == 0 {
                        acc = cur;
                        count = 1;
                        continue;
                    }
                    let hr = pv_add(acc.as_mut_ptr(), cur.as_ptr());
                    drop(cur);
                    if hr < 0 {
                        return Err(hr);
                    }
                    count += 1;
                }
            }
            if mode == 3 && count > 0 {
                let hr = pv_div(acc.as_mut_ptr(), count);
                if hr < 0 {
                    return Err(hr);
                }
            }
            Ok((acc, S_OK))
        }
        // 4: PDAT_DATERANGE — min/max VT_FILETIME via PVCU_DAY
        4 => {
            let mut min_pv = LocalPropVariant::empty();
            let mut max_pv = LocalPropVariant::empty();
            let mut distinct = 0u32;
            for store in stores {
                let Ok(cur) = agg_read_store_pv(store, key) else {
                    continue;
                };
                if pv_vt(cur.as_ptr()) == VT_EMPTY {
                    continue;
                }
                if distinct == 0 {
                    max_pv = safe_pv_copy_local(cur.as_ptr())?;
                    min_pv = cur;
                    distinct = 1;
                } else if safe_pv_compare(cur.as_ptr(), min_pv.as_ptr(), PVCU_DAY, 0) < 0 {
                    min_pv = cur;
                    distinct += 1;
                } else if safe_pv_compare(cur.as_ptr(), max_pv.as_ptr(), PVCU_DAY, 0) > 0 {
                    max_pv = cur;
                    distinct += 1;
                }
            }
            if distinct <= 1 {
                Ok((min_pv, S_OK))
            } else if pv_vt(min_pv.as_ptr()) != VT_FILETIME || pv_vt(max_pv.as_ptr()) != VT_FILETIME
            {
                Err(E_FAIL)
            } else {
                let mem = CoTaskMemAlloc(16).cast::<u8>();
                if mem.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                copy_nonoverlapping(min_pv.as_ptr().add(8), mem, 8);
                copy_nonoverlapping(max_pv.as_ptr().add(8), mem.add(8), 8);
                let mut out = LocalPropVariant::empty();
                pv_set_vt(out.as_mut_ptr(), VT_VECTOR | VT_FILETIME);
                out.as_mut_ptr().add(8).cast::<u32>().write_unaligned(2);
                out.as_mut_ptr()
                    .add(16)
                    .cast::<*mut u8>()
                    .write_unaligned(mem);
                Ok((out, S_OK))
            }
        }
        // 5: PDAT_UNION — deduplicated sorted union
        5 => {
            let mut union_items: Vec<Arc<SafePropVariant>> = Vec::new();
            for store in stores {
                let Ok(cur) = agg_read_store_pv(store, key) else {
                    continue;
                };
                if PropVariantGetElementCount(cur.as_ptr()) > 0 {
                    let elems = extract_pv_elements(cur.as_ptr())?;
                    drop(cur);
                    for elem in elems {
                        if union_items.len() >= MAX_MULTI_VALUES {
                            return Err(E_OUTOFMEMORY);
                        }
                        if !union_items.iter().any(|existing| {
                            safe_pv_compare(
                                existing.raw.as_ptr(),
                                elem.raw.as_ptr(),
                                0,
                                PVCF_USESTRCMPI,
                            ) == 0
                        }) {
                            union_items.push(elem);
                        }
                    }
                }
            }
            union_items
                .sort_by(|a, b| safe_pv_total_cmp(a.raw.as_ptr(), b.raw.as_ptr(), PVCF_USESTRCMPI));
            Ok((pack_pv_elements(&union_items)?, S_OK))
        }
        // 6: PDAT_MAX / 7: PDAT_MIN
        6 | 7 => {
            let want_max = mode == 6;
            let mut best = LocalPropVariant::empty();
            let mut has_best = false;
            for store in stores {
                let Ok(cur) = agg_read_store_pv(store, key) else {
                    continue;
                };
                if PropVariantGetElementCount(cur.as_ptr()) == 0 {
                    continue;
                }
                if !has_best {
                    best = cur;
                    has_best = true;
                } else {
                    let cmp = safe_pv_compare(cur.as_ptr(), best.as_ptr(), 0, 0);
                    if if want_max { cmp > 0 } else { cmp < 0 } {
                        best = cur;
                    }
                }
            }
            Ok((best, S_OK))
        }
        _ => Err(E_UNEXPECTED),
    }
}

unsafe extern "win64" fn agg_get_value(this: *mut c_void, key: *const u8, pv: *mut u8) -> HRESULT {
    if !writable(pv, 24) {
        return E_POINTER;
    }
    pv_init(pv);
    let Some(state) = pin_agg(this, AGG_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(key) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let stores = match state.snapshot() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let (local, hr) = match agg_compute_value(&stores, pk) {
        Ok(v) => v,
        Err(ehr) => return ehr,
    };
    if !writable(pv, 24) {
        return E_POINTER;
    }
    let bytes = local.into_bytes();
    copy_nonoverlapping(bytes.as_ptr(), pv, 24);
    hr
}

unsafe extern "win64" fn agg_get_value_object(
    this: *mut c_void,
    key: *const u8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(state) = pin_agg(this, AGG_SLOT_PROVIDER) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(key) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let stores = match state.snapshot() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let (local, _) = match agg_compute_value(&stores, pk) {
        Ok(v) => v,
        Err(ehr) => return ehr,
    };
    create_value_object_for_key(local.as_ptr(), pk, &iid, ppv)
}

macro_rules! agg_sub_iunknown {
    ($slot:expr, $qi:ident, $addref:ident, $release:ident) => {
        unsafe extern "win64" fn $qi(
            p: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            agg_qi_slot(p, $slot, riid, ppv)
        }
        unsafe extern "win64" fn $addref(p: *mut c_void) -> u32 {
            agg_add_ref_slot(p, $slot)
        }
        unsafe extern "win64" fn $release(p: *mut c_void) -> u32 {
            agg_release_slot(p, $slot)
        }
    };
}

agg_sub_iunknown!(AGG_SLOT_CAPS, agg_caps_qi, agg_caps_add_ref, agg_caps_release);
agg_sub_iunknown!(AGG_SLOT_CONTAINER, agg_cont_qi, agg_cont_add_ref, agg_cont_release);
agg_sub_iunknown!(AGG_SLOT_INIT_STORES, agg_init_stores_qi, agg_init_stores_add_ref, agg_init_stores_release);
agg_sub_iunknown!(AGG_SLOT_INIT_ITEMS, agg_init_items_qi, agg_init_items_add_ref, agg_init_items_release);
agg_sub_iunknown!(AGG_SLOT_CLASSID, agg_classid_qi, agg_classid_add_ref, agg_classid_release);

unsafe extern "win64" fn agg_caps_is_writable(p: *mut c_void, key: *const u8) -> HRESULT {
    let Some(state) = pin_agg(p, AGG_SLOT_CAPS) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(key) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let stores = match state.snapshot() {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    for store in stores {
        match store.query_interface(&IID_IPropertyStoreCapabilities) {
            Err(_) => return S_OK,
            Ok(caps) => {
                if caps.call_hr(3, &[(&raw const pk) as u64]) == S_OK {
                    return S_OK;
                }
            }
        }
    }
    S_FALSE
}

unsafe extern "win64" fn agg_cont_get_count(p: *mut c_void, count: *mut u32) -> HRESULT {
    if !writable(count.cast(), 4) {
        return E_POINTER;
    }
    let Some(state) = pin_agg(p, AGG_SLOT_CONTAINER) else {
        return E_INVALIDARG;
    };
    let len = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.stores.len()
    };
    count.write_unaligned(len as u32);
    S_OK
}

unsafe extern "win64" fn agg_cont_get_at(
    p: *mut c_void,
    index: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(state) = pin_agg(p, AGG_SLOT_CONTAINER) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let item = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.stores.get(index as usize).cloned()
    };
    let Some(store) = item else {
        return E_INVALIDARG;
    };
    let iface = match store.query_interface(&iid) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        drop(iface);
        return E_POINTER;
    }
    ppv.write_unaligned(iface.into_raw());
    S_OK
}

unsafe extern "win64" fn agg_add_store(p: *mut c_void, punk: *mut c_void) -> HRESULT {
    let Some(state) = pin_agg(p, AGG_SLOT_INIT_STORES) else {
        return E_INVALIDARG;
    };
    if LiveTable::<AggregateProviderState, 6>::owns_iface(state.stub, punk) {
        return E_INVALIDARG;
    }
    let Some(qi_target) = com_method_target(punk, 0) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };

    let mut prov_raw = null_mut();
    let mut hr = crate::call_guest8(
        qi_target,
        punk as u64,
        (&IID_IPROPERTY_PROVIDER as *const Guid) as u64,
        (&raw mut prov_raw) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        let iid_pp = IID_IPROPERTY_PROVIDER.to_bytes();
        hr = PropsysOrdinal400(punk, iid_pp.as_ptr(), &mut prov_raw);
        if hr < 0 {
            return hr;
        }
    }
    let Some(prov) = SafeComPtr::from_raw(prov_raw) else {
        return E_NOINTERFACE;
    };
    if LiveTable::<AggregateProviderState, 6>::owns_iface(state.stub, prov.as_ptr()) {
        drop(prov);
        return E_INVALIDARG;
    }

    let rejected = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            Err((E_INVALIDARG, prov))
        } else if guard.initializing {
            Err((E_UNEXPECTED, prov))
        } else if guard.stores.len() >= MAX_PROVIDERS {
            Err((E_OUTOFMEMORY, prov))
        } else {
            guard.stores.push(Arc::new(prov));
            Ok(())
        }
    };
    if let Err((ehr, unused)) = rejected {
        drop(unused);
        return ehr;
    }
    S_OK
}

struct AggInitGuard<'a> {
    state: &'a AggregateProviderState,
    active: bool,
}

impl Drop for AggInitGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut guard = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.initializing = false;
        }
    }
}

unsafe extern "win64" fn agg_init_item_array(
    p: *mut c_void,
    psia: *mut c_void,
    flags: u32,
) -> HRESULT {
    let Some(state) = pin_agg(p, AGG_SLOT_INIT_ITEMS) else {
        return E_INVALIDARG;
    };
    if com_method_target(psia, 7).is_none() || com_method_target(psia, 8).is_none() {
        return E_INVALIDARG;
    }
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        if guard.initializing || guard.initialized || !guard.stores.is_empty() {
            return E_UNEXPECTED;
        }
        guard.initializing = true;
    }
    let mut init_guard = AggInitGuard {
        state: &state,
        active: true,
    };

    let mut count = 0u32;
    let hr = call_com_slot(psia, 7, &[(&raw mut count) as u64]).map_or(E_POINTER, |v| v as HRESULT);
    if hr < 0 {
        return hr;
    }
    if count as usize > MAX_PROVIDERS {
        return E_OUTOFMEMORY;
    }
    let mut added: Vec<Arc<SafeComPtr>> = Vec::new();
    if added.try_reserve_exact(count as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    let iid_pp = IID_IPROPERTY_PROVIDER.to_bytes();
    let iid_ps = IID_IPropertyStore.to_bytes();
    for i in 0..count {
        let mut item_raw = null_mut();
        let ihr = call_com_slot(psia, 8, &[u64::from(i), (&raw mut item_raw) as u64])
            .map_or(E_POINTER, |v| v as HRESULT);
        if ihr < 0 {
            return ihr;
        }
        let Some(item) = SafeComPtr::from_raw(item_raw) else {
            return E_FAIL;
        };
        let si2 = match item.query_interface(&IID_IShellItem2) {
            Ok(s) => s,
            Err(ehr) => return ehr,
        };
        let mut prov_raw = null_mut();
        let ghr = si2.call_hr(
            8,
            &[
                u64::from(flags),
                iid_pp.as_ptr() as u64,
                (&raw mut prov_raw) as u64,
            ],
        );
        if ghr < 0 {
            let mut ps_raw = null_mut();
            let ghr2 = si2.call_hr(
                8,
                &[
                    u64::from(flags),
                    iid_ps.as_ptr() as u64,
                    (&raw mut ps_raw) as u64,
                ],
            );
            if ghr2 < 0 {
                return ghr;
            }
            let Some(ps) = SafeComPtr::from_raw(ps_raw) else {
                return E_NOINTERFACE;
            };
            let phr = PropsysOrdinal400(ps.as_ptr(), iid_pp.as_ptr(), &mut prov_raw);
            if phr < 0 {
                return phr;
            }
        }
        let Some(prov) = SafeComPtr::from_raw(prov_raw) else {
            return E_NOINTERFACE;
        };
        if LiveTable::<AggregateProviderState, 6>::owns_iface(state.stub, prov.as_ptr()) {
            drop(prov);
            return E_INVALIDARG;
        }
        added.push(Arc::new(prov));
    }

    let commit_err = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.initializing = false;
        init_guard.active = false;
        if guard.retired {
            Some((E_INVALIDARG, added))
        } else if guard.initialized || !guard.stores.is_empty() {
            Some((E_UNEXPECTED, added))
        } else {
            guard.stores = added;
            guard.initialized = true;
            None
        }
    };
    if let Some((ehr, discarded)) = commit_err {
        drop(discarded);
        return ehr;
    }
    S_OK
}

unsafe extern "win64" fn agg_classid_get(p: *mut c_void, out: *mut *mut u16) -> HRESULT {
    if !writable(out.cast(), size_of::<*mut u16>()) {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(_state) = pin_agg(p, AGG_SLOT_CLASSID) else {
        return E_INVALIDARG;
    };
    let mem = alloc_cotask_wide("AggregatePropertyProvider");
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(mem);
    S_OK
}

fn agg_vtbl() -> *const usize {
    register_vtable_once(&AGG_VTBL, || {
        [
            agg_qi as *const () as usize,
            agg_add_ref as *const () as usize,
            agg_release as *const () as usize,
            agg_get_count as *const () as usize,
            agg_get_at as *const () as usize,
            agg_get_value as *const () as usize,
            agg_set_value as *const () as usize,
            agg_commit as *const () as usize,
            agg_get_value_object as *const () as usize,
        ]
    })
}

fn agg_caps_vtbl() -> *const usize {
    register_vtable_once(&AGG_CAPS_VTBL, || {
        [
            agg_caps_qi as *const () as usize,
            agg_caps_add_ref as *const () as usize,
            agg_caps_release as *const () as usize,
            agg_caps_is_writable as *const () as usize,
        ]
    })
}

fn agg_cont_vtbl() -> *const usize {
    register_vtable_once(&AGG_CONT_VTBL, || {
        [
            agg_cont_qi as *const () as usize,
            agg_cont_add_ref as *const () as usize,
            agg_cont_release as *const () as usize,
            agg_cont_get_count as *const () as usize,
            agg_cont_get_at as *const () as usize,
        ]
    })
}

fn agg_init_stores_vtbl() -> *const usize {
    register_vtable_once(&AGG_INIT_STORES_VTBL, || {
        [
            agg_init_stores_qi as *const () as usize,
            agg_init_stores_add_ref as *const () as usize,
            agg_init_stores_release as *const () as usize,
            agg_add_store as *const () as usize,
        ]
    })
}

fn agg_init_items_vtbl() -> *const usize {
    register_vtable_once(&AGG_INIT_ITEMS_VTBL, || {
        [
            agg_init_items_qi as *const () as usize,
            agg_init_items_add_ref as *const () as usize,
            agg_init_items_release as *const () as usize,
            agg_init_item_array as *const () as usize,
        ]
    })
}

fn agg_classid_vtbl() -> *const usize {
    register_vtable_once(&AGG_CLASSID_VTBL, || {
        [
            agg_classid_qi as *const () as usize,
            agg_classid_add_ref as *const () as usize,
            agg_classid_release as *const () as usize,
            agg_classid_get as *const () as usize,
        ]
    })
}

/// `#415`: `HRESULT PSCreateAggregatePropertyProvider(REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn PropsysOrdinal415(
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_checked_guid(riid.cast()) else {
        return E_INVALIDARG;
    };
    let stub = Box::into_raw(Box::new(MultiStub {
        vtbls: [
            agg_vtbl(),
            agg_caps_vtbl(),
            agg_cont_vtbl(),
            agg_init_stores_vtbl(),
            agg_init_items_vtbl(),
            agg_classid_vtbl(),
        ],
    })) as usize;
    let state = Arc::new(AggregateProviderState {
        stub,
        inner: Mutex::new(AggregateProviderInner::default()),
    });
    if let Err(hr) = live_agg()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(stub, Arc::clone(&state))
    {
        teardown_agg(&state);
        drop(state);
        return hr;
    }
    let hr = agg_qi_inner(&state, &iid, ppv);
    drop(state);
    release_agg_base(stub);
    hr
}

// ---------------------------------------------------------------------------
// #416: PSCreatePropertyDescriptionList (CPropertyDescriptionList, RVA 0x5dda0)
// ---------------------------------------------------------------------------

const PDL_SLOT_LIST: usize = 0;
const PDL_SLOT_INIT: usize = 1;
const PDL_SLOT_KEYSTORE: usize = 2;
const PDL_SLOT_SET: usize = 3;
const PDL_SLOT_ENUM: usize = 4;

#[derive(Default)]
struct PropDescListInner {
    retired: bool,
    items: Vec<Arc<SafeComPtr>>,
    cursor: usize,
}

struct PropDescListState {
    stub: usize,
    inner: Mutex<PropDescListInner>,
}

fn teardown_pdl(state: &PropDescListState) {
    let items = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.retired = true;
        guard.cursor = 0;
        std::mem::take(&mut guard.items)
    };
    drop(items);
}

impl Drop for PropDescListState {
    fn drop(&mut self) {
        teardown_pdl(self);
        unsafe {
            drop(Box::from_raw(self.stub as *mut MultiStub<5>));
        }
    }
}

static LIVE_DESC_LISTS: OnceLock<Mutex<LiveTable<PropDescListState, 5>>> = OnceLock::new();
static PDL_LIST_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static PDL_INIT_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static PDL_KS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static PDL_SET_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static PDL_ENUM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

fn live_pdl() -> &'static Mutex<LiveTable<PropDescListState, 5>> {
    LIVE_DESC_LISTS.get_or_init(|| Mutex::new(LiveTable::new()))
}

fn pin_pdl(ptr: *const c_void, expected_slot: usize) -> Option<Arc<PropDescListState>> {
    live_pdl()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pin(ptr, expected_slot)
}

fn release_pdl_base(base: usize) -> u32 {
    let (refs, removed) = live_pdl()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release_base(base);
    if let Some(state) = removed {
        teardown_pdl(&state);
        drop(state);
    }
    refs
}

unsafe fn pdl_make_desc_with_masked_flags(
    desc: SystemPropDesc,
    mask: u32,
    flags: u32,
) -> Result<Arc<SafeComPtr>, HRESULT> {
    let base = desc.view_flags();
    let final_flags = (base & !mask) | (flags & mask);
    let mut raw = null_mut();
    let hr = create_propdesc_with_flags(desc, final_flags, &IID_IPropertyDescription, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    SafeComPtr::from_raw(raw).map(Arc::new).ok_or(E_NOINTERFACE)
}

unsafe fn pdl_get_desc_key(desc: &SafeComPtr) -> Result<PropertyKey, HRESULT> {
    let mut pk = PropertyKey::default();
    let hr = desc.call_hr(3, &[(&raw mut pk) as u64]);
    if hr < 0 { Err(hr) } else { Ok(pk) }
}

unsafe fn pdl_parse_proplist_string(
    text: &str,
) -> Result<(Vec<Arc<SafeComPtr>>, bool), HRESULT> {
    if !text
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("prop:"))
    {
        return Err(E_FAIL);
    }
    let mut out = Vec::new();
    let mut truncated = false;
    for raw_entry in text[5..].split(';') {
        if raw_entry.is_empty() {
            continue;
        }
        let mut s = raw_entry;
        let mut mask = 0u32;
        let mut flags = 0u32;
        let mut neg_star = false;
        let mut plus_flag = false;
        loop {
            let bytes = s.as_bytes();
            let Some(&b) = bytes.first() else {
                break;
            };
            match b {
                b'|' => {
                    flags |= 0x0001;
                    mask |= 0x0001;
                    s = &s[1..];
                }
                b'/' => {
                    flags |= 0x0002;
                    mask |= 0x0002;
                    s = &s[1..];
                }
                b'^' => {
                    flags |= 0x0004;
                    mask |= 0x0004;
                    s = &s[1..];
                }
                b'#' => {
                    flags |= 0x0008;
                    mask |= 0x0008;
                    s = &s[1..];
                }
                b'-' => {
                    flags |= 0x0010;
                    mask |= 0x0010;
                    s = &s[1..];
                }
                b'*' => {
                    neg_star = true;
                    s = &s[1..];
                }
                b'+' => {
                    plus_flag = true;
                    s = &s[1..];
                }
                b'0' => {
                    flags |= 0x01c0;
                    mask |= 0x01c0;
                    s = &s[1..];
                }
                b'1' => {
                    flags |= 0x0180;
                    mask |= 0x0180;
                    s = &s[1..];
                }
                b'2' => {
                    flags |= 0x0100;
                    mask |= 0x0100;
                    s = &s[1..];
                }
                b'3' => {
                    flags |= 0x0800;
                    mask |= 0x0800;
                    s = &s[1..];
                }
                b'~' => {
                    flags |= 0x0200;
                    mask |= 0x0200;
                    s = &s[1..];
                }
                b'!' => {
                    flags |= 0x1000;
                    mask |= 0x1000;
                    s = &s[1..];
                }
                b'(' => {
                    let rest = &s[1..];
                    let Some(close) = rest.find(')') else {
                        break;
                    };
                    let num_part = &rest[..close];
                    if num_part.is_empty() || num_part.parse::<i32>().is_err() {
                        break;
                    }
                    s = &rest[close + 1..];
                }
                _ => break,
            }
        }
        if neg_star {
            flags |= 0x0020;
            mask |= 0x0020;
        }
        if plus_flag {
            // Retail '+' sets mask bit 0x10 without setting flag bit 0x10 (clears PDVF_SORTDESCENDING)
            mask |= 0x0010;
        }
        let name = s.trim();
        if name.is_empty() {
            continue;
        }
        if let Some(desc) = find_system_prop_by_name(name) {
            if out.len() >= MAX_DESC_LIST {
                return Err(E_OUTOFMEMORY);
            }
            out.push(pdl_make_desc_with_masked_flags(desc, mask, flags)?);
        } else {
            truncated = true;
        }
    }
    Ok((out, truncated))
}

unsafe fn pdl_qi_inner(
    state: &Arc<PropDescListState>,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let target_slot = if *iid == IID_IUnknown || *iid == IID_IPROPERTY_DESCRIPTION_LIST {
        PDL_SLOT_LIST
    } else if *iid == IID_IPROPERTY_DESCRIPTION_LIST_INIT {
        PDL_SLOT_INIT
    } else if *iid == IID_IPROPERTY_KEY_STORE {
        PDL_SLOT_KEYSTORE
    } else if *iid == IID_ISET_PROPERTY_DESCRIPTION_LIST {
        PDL_SLOT_SET
    } else if *iid == IID_IENUM_UNKNOWN {
        PDL_SLOT_ENUM
    } else {
        return E_NOINTERFACE;
    };
    let added = live_pdl()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add_ref_base(state.stub)
        .is_some();
    if !added {
        return E_INVALIDARG;
    }
    let iface = LiveTable::<PropDescListState, 5>::iface_addr(state.stub, target_slot)
        as *mut c_void;
    ppv.write_unaligned(iface);
    S_OK
}

unsafe fn pdl_qi_slot(
    this: *mut c_void,
    expected_slot: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(state) = pin_pdl(this, expected_slot) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_INVALIDARG;
    };
    pdl_qi_inner(&state, &iid, ppv)
}

unsafe fn pdl_add_ref_slot(this: *mut c_void, expected_slot: usize) -> u32 {
    live_pdl()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add_ref(this, expected_slot)
}

unsafe fn pdl_release_slot(this: *mut c_void, expected_slot: usize) -> u32 {
    let (refs, removed) = live_pdl()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .release(this, expected_slot);
    if let Some(state) = removed {
        teardown_pdl(&state);
        drop(state);
    }
    refs
}

unsafe extern "win64" fn pdl_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    pdl_qi_slot(this, PDL_SLOT_LIST, riid, ppv)
}

unsafe extern "win64" fn pdl_add_ref(this: *mut c_void) -> u32 {
    pdl_add_ref_slot(this, PDL_SLOT_LIST)
}

unsafe extern "win64" fn pdl_release(this: *mut c_void) -> u32 {
    pdl_release_slot(this, PDL_SLOT_LIST)
}

unsafe extern "win64" fn pdl_get_count(this: *mut c_void, pc: *mut u32) -> HRESULT {
    if !writable(pc.cast(), 4) {
        return E_POINTER;
    }
    let Some(state) = pin_pdl(this, PDL_SLOT_LIST) else {
        return E_INVALIDARG;
    };
    let len = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.len()
    };
    pc.write_unaligned(len as u32);
    S_OK
}

unsafe extern "win64" fn pdl_get_at(
    this: *mut c_void,
    index: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(state) = pin_pdl(this, PDL_SLOT_LIST) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let item = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.get(index as usize).cloned()
    };
    let Some(desc) = item else {
        return TYPE_E_OUTOFBOUNDS;
    };
    let iface = match desc.query_interface(&iid) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        drop(iface);
        return E_POINTER;
    }
    ppv.write_unaligned(iface.into_raw());
    S_OK
}

macro_rules! pdl_sub_iunknown {
    ($slot:expr, $qi:ident, $addref:ident, $release:ident) => {
        unsafe extern "win64" fn $qi(
            p: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            pdl_qi_slot(p, $slot, riid, ppv)
        }
        unsafe extern "win64" fn $addref(p: *mut c_void) -> u32 {
            pdl_add_ref_slot(p, $slot)
        }
        unsafe extern "win64" fn $release(p: *mut c_void) -> u32 {
            pdl_release_slot(p, $slot)
        }
    };
}

pdl_sub_iunknown!(PDL_SLOT_INIT, pdl_init_qi, pdl_init_add_ref, pdl_init_release);
pdl_sub_iunknown!(PDL_SLOT_KEYSTORE, pdl_ks_qi, pdl_ks_add_ref, pdl_ks_release);
pdl_sub_iunknown!(PDL_SLOT_SET, pdl_set_qi, pdl_set_add_ref, pdl_set_release);
pdl_sub_iunknown!(PDL_SLOT_ENUM, pdl_enum_qi, pdl_enum_add_ref, pdl_enum_release);

// IPropertyDescriptionListInit
unsafe extern "win64" fn pdl_init_from_shell_items(
    p: *mut c_void,
    psia: *mut c_void,
    pkey: *const u8,
) -> HRESULT {
    let Some(state) = pin_pdl(p, PDL_SLOT_INIT) else {
        return E_INVALIDARG;
    };
    if com_method_target(psia, 7).is_none() || com_method_target(psia, 8).is_none() {
        return E_INVALIDARG;
    }
    let Some(pk) = read_checked_pkey(pkey) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };

    let mut count = 0u32;
    let hr = call_com_slot(psia, 7, &[(&raw mut count) as u64]).map_or(E_POINTER, |v| v as HRESULT);
    if hr < 0 {
        return hr;
    }
    if count as usize > MAX_DESC_LIST {
        return E_OUTOFMEMORY;
    }

    // Build replacement list completely outside the lock so any failure leaves
    // the existing list untouched (atomic rollback).
    let mut result: Vec<Arc<SafeComPtr>> = Vec::new();
    for i in 0..count {
        let mut item_raw = null_mut();
        let ihr = call_com_slot(psia, 8, &[u64::from(i), (&raw mut item_raw) as u64])
            .map_or(E_POINTER, |v| v as HRESULT);
        if ihr < 0 {
            return ihr;
        }
        let Some(item) = SafeComPtr::from_raw(item_raw) else {
            return E_FAIL;
        };
        let si2 = match item.query_interface(&IID_IShellItem2) {
            Ok(s) => s,
            Err(ehr) => return ehr,
        };
        let mut raw_str: *mut u16 = null_mut();
        let shr = si2.call_hr(17, &[(&raw const pk) as u64, (&raw mut raw_str) as u64]);
        if shr < 0 {
            if !raw_str.is_null() {
                CoTaskMemFree(raw_str.cast());
            }
            return shr;
        }
        if raw_str.is_null() {
            return E_FAIL;
        }
        let units = match read_bounded_wide(raw_str, MAX_WCHARS) {
            Ok(u) => {
                CoTaskMemFree(raw_str.cast());
                u
            }
            Err(ehr) => {
                CoTaskMemFree(raw_str.cast());
                return ehr;
            }
        };
        let text = String::from_utf16_lossy(&units);
        let (parsed, _) = match pdl_parse_proplist_string(&text) {
            Ok(v) => v,
            Err(ehr) => return ehr,
        };
        if i == 0 {
            result = parsed;
        } else {
            let mut next_keys = HashSet::new();
            for d in &parsed {
                if let Ok(k) = pdl_get_desc_key(d) {
                    next_keys.insert(k);
                }
            }
            let mut filtered = Vec::new();
            for existing in result {
                let mut tf = 0u32;
                let is_group = existing.call_hr(
                    8,
                    &[u64::from(PDTF_ISGROUP), (&raw mut tf) as u64],
                ) >= 0
                    && (tf & PDTF_ISGROUP) != 0;
                if is_group {
                    filtered.push(existing);
                } else if let Ok(ek) = pdl_get_desc_key(&existing) {
                    if next_keys.contains(&ek) {
                        filtered.push(existing);
                    }
                }
            }
            result = filtered;
        }
    }

    let (res, old_or_rejected) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            (E_INVALIDARG, result)
        } else {
            guard.cursor = 0;
            (S_OK, std::mem::replace(&mut guard.items, result))
        }
    };
    drop(old_or_rejected);
    res
}

unsafe extern "win64" fn pdl_init_from_string(p: *mut c_void, proplist: LPCWSTR) -> HRESULT {
    let Some(state) = pin_pdl(p, PDL_SLOT_INIT) else {
        return E_INVALIDARG;
    };
    let units = match read_bounded_wide(proplist, MAX_WCHARS) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let text = String::from_utf16_lossy(&units);
    let (items, truncated) = match pdl_parse_proplist_string(&text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let (res, old_or_rejected) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            (E_INVALIDARG, items)
        } else {
            guard.cursor = 0;
            (
                if truncated { INPLACE_S_TRUNCATED } else { S_OK },
                std::mem::replace(&mut guard.items, items),
            )
        }
    };
    drop(old_or_rejected);
    res
}

unsafe extern "win64" fn pdl_init_from_keys(p: *mut c_void, pks: *mut c_void) -> HRESULT {
    let Some(state) = pin_pdl(p, PDL_SLOT_INIT) else {
        return E_INVALIDARG;
    };
    if com_method_target(pks, 3).is_none() || com_method_target(pks, 4).is_none() {
        return E_INVALIDARG;
    }
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };

    let mut count = 0i32;
    let hr = call_com_slot(pks, 3, &[(&raw mut count) as u64]).map_or(E_POINTER, |v| v as HRESULT);
    if hr < 0 {
        return hr;
    }
    if count < 0 {
        return E_INVALIDARG;
    }
    let count = count as usize;
    if count > MAX_DESC_LIST {
        return E_OUTOFMEMORY;
    }

    let mut new_items = Vec::new();
    if new_items.try_reserve_exact(count).is_err() {
        return E_OUTOFMEMORY;
    }
    for i in 0..count {
        let mut pk = PropertyKey::default();
        let ghr = call_com_slot(pks, 4, &[i as u64, (&raw mut pk) as u64])
            .map_or(E_POINTER, |v| v as HRESULT);
        if ghr < 0 {
            return ghr;
        }
        let Some(desc) = find_system_prop_by_key(pk) else {
            return TYPE_E_ELEMENTNOTFOUND;
        };
        let item = match pdl_make_desc_with_masked_flags(desc, 0x1c0, 0x100) {
            Ok(v) => v,
            Err(ehr) => return ehr,
        };
        new_items.push(item);
    }

    let (res, old_or_rejected) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            (E_INVALIDARG, new_items)
        } else {
            guard.cursor = 0;
            (S_OK, std::mem::replace(&mut guard.items, new_items))
        }
    };
    drop(old_or_rejected);
    res
}

unsafe extern "win64" fn pdl_add_property(p: *mut c_void, desc: *mut c_void) -> HRESULT {
    let Some(state) = pin_pdl(p, PDL_SLOT_INIT) else {
        return E_INVALIDARG;
    };
    if LiveTable::<PropDescListState, 5>::owns_iface(state.stub, desc) {
        return E_INVALIDARG;
    }
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let Some(owned) = SafeComPtr::retain(desc) else {
        return E_INVALIDARG;
    };
    let rejected = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            Err((E_INVALIDARG, owned))
        } else if guard.items.len() >= MAX_DESC_LIST {
            Err((E_OUTOFMEMORY, owned))
        } else {
            guard.items.push(Arc::new(owned));
            Ok(())
        }
    };
    if let Err((ehr, unused)) = rejected {
        drop(unused);
        return ehr;
    }
    S_OK
}

unsafe extern "win64" fn pdl_add_key_and_flags(
    p: *mut c_void,
    pkey: *const u8,
    flags: u32,
) -> HRESULT {
    let Some(state) = pin_pdl(p, PDL_SLOT_INIT) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(pkey) else {
        return E_INVALIDARG;
    };
    let Some(desc) = find_system_prop_by_key(pk) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    // Exact retail view-flag translation from CPropertyDescriptionList::AddKeyAndFlags
    let view_val = if (flags & 0x100) != 0 {
        0x800u32
    } else if (flags & 0x10) != 0 {
        0x1c0u32
    } else {
        0x100u32 | ((!flags) & 0x80)
    };
    let item = match pdl_make_desc_with_masked_flags(desc, 0x9c0, view_val) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let rejected = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            Err((E_INVALIDARG, item))
        } else if guard.items.len() >= MAX_DESC_LIST {
            Err((E_OUTOFMEMORY, item))
        } else {
            guard.items.push(item);
            Ok(())
        }
    };
    if let Err((ehr, unused)) = rejected {
        drop(unused);
        return ehr;
    }
    S_OK
}

// IPropertyKeyStore on CPropertyDescriptionList
unsafe extern "win64" fn pdl_ks_get_key_count(p: *mut c_void, pc: *mut i32) -> HRESULT {
    if !writable(pc.cast(), 4) {
        return E_POINTER;
    }
    let Some(state) = pin_pdl(p, PDL_SLOT_KEYSTORE) else {
        return E_INVALIDARG;
    };
    let len = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.len()
    };
    pc.write_unaligned(len as i32);
    S_OK
}

unsafe extern "win64" fn pdl_ks_get_key_at(
    p: *mut c_void,
    index: i32,
    pkey: *mut u8,
) -> HRESULT {
    if !writable(pkey, size_of::<PropertyKey>()) {
        return E_POINTER;
    }
    write_pkey(pkey, PropertyKey::default());
    let Some(state) = pin_pdl(p, PDL_SLOT_KEYSTORE) else {
        return E_INVALIDARG;
    };
    if index < 0 {
        return TYPE_E_OUTOFBOUNDS;
    }
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let item = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.get(index as usize).cloned()
    };
    let Some(desc) = item else {
        return TYPE_E_OUTOFBOUNDS;
    };
    match pdl_get_desc_key(&desc) {
        Ok(pk) => {
            if !writable(pkey, size_of::<PropertyKey>()) {
                return E_POINTER;
            }
            write_pkey(pkey, pk);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn pdl_ks_append_key(p: *mut c_void, pkey: *const u8) -> HRESULT {
    let Some(state) = pin_pdl(p, PDL_SLOT_KEYSTORE) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(pkey) else {
        return E_INVALIDARG;
    };
    let Some(desc) = find_system_prop_by_key(pk) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    let item = match pdl_make_desc_with_masked_flags(desc, 0x1c0, 0x100) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let rejected = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            Err((E_INVALIDARG, item))
        } else if guard.items.len() >= MAX_DESC_LIST {
            Err((E_OUTOFMEMORY, item))
        } else {
            guard.items.push(item);
            Ok(())
        }
    };
    if let Err((ehr, unused)) = rejected {
        drop(unused);
        return ehr;
    }
    S_OK
}

unsafe extern "win64" fn pdl_ks_delete_key(p: *mut c_void, _index: i32) -> HRESULT {
    let Some(_state) = pin_pdl(p, PDL_SLOT_KEYSTORE) else {
        return E_INVALIDARG;
    };
    E_NOTIMPL
}

unsafe extern "win64" fn pdl_ks_is_key_in_store(p: *mut c_void, pkey: *const u8) -> HRESULT {
    let Some(state) = pin_pdl(p, PDL_SLOT_KEYSTORE) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(pkey) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let snap = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.clone()
    };
    for desc in snap {
        if pdl_get_desc_key(&desc).is_ok_and(|k| k == pk) {
            return S_OK;
        }
    }
    S_FALSE
}

unsafe extern "win64" fn pdl_ks_remove_key(p: *mut c_void, pkey: *const u8) -> HRESULT {
    let Some(state) = pin_pdl(p, PDL_SLOT_KEYSTORE) else {
        return E_INVALIDARG;
    };
    let Some(pk) = read_checked_pkey(pkey) else {
        return E_INVALIDARG;
    };
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };
    let snap = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.clone()
    };
    let mut target = None;
    for desc in &snap {
        if pdl_get_desc_key(desc).is_ok_and(|k| k == pk) {
            target = Some(Arc::clone(desc));
            break;
        }
    }
    drop(snap);
    if let Some(target) = target {
        let removed = {
            let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.retired {
                None
            } else if let Some(idx) = guard.items.iter().position(|d| Arc::ptr_eq(d, &target)) {
                let r = guard.items.remove(idx);
                if guard.cursor > guard.items.len() {
                    guard.cursor = guard.items.len();
                }
                Some(r)
            } else {
                None
            }
        };
        drop(removed);
        drop(target);
    }
    S_OK
}

// ISetPropertyDescriptionList::OverrideWith(const PROPLIST_ELEMENT *elems, UINT count)
// Win64 PROPLIST_ELEMENT layout: { const PROPERTYKEY *pkey (+0); DWORD mask (+8); DWORD flags (+12); } (16 bytes)
unsafe extern "win64" fn pdl_set_override_with(
    p: *mut c_void,
    elems: *const u8,
    count: u32,
) -> HRESULT {
    let Some(state) = pin_pdl(p, PDL_SLOT_SET) else {
        return E_INVALIDARG;
    };
    if count == 0 {
        return S_OK;
    }
    let count = count as usize;
    if count > MAX_DESC_LIST {
        return E_OUTOFMEMORY;
    }
    let Some(bytes) = count.checked_mul(16) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    if !readable(elems, bytes) {
        return E_INVALIDARG;
    }
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };

    let mut overrides = Vec::new();
    if overrides.try_reserve_exact(count).is_err() {
        return E_OUTOFMEMORY;
    }
    for i in 0..count {
        let entry = elems.add(i * 16);
        let pkey_ptr = entry.cast::<*const u8>().read_unaligned();
        let Some(pk) = read_checked_pkey(pkey_ptr) else {
            return E_INVALIDARG;
        };
        let mask = entry.add(8).cast::<u32>().read_unaligned();
        let flags = entry.add(12).cast::<u32>().read_unaligned();
        overrides.push((pk, mask, flags));
    }

    let mut items = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        guard.items.clone()
    };
    let mut keys = Vec::new();
    if keys.try_reserve_exact(items.len()).is_err() {
        return E_OUTOFMEMORY;
    }
    for desc in &items {
        keys.push(pdl_get_desc_key(desc).ok());
    }

    let mut out_idx = 0usize;
    for (pk, mask, flags) in overrides {
        if out_idx >= items.len() {
            break;
        }
        if let Some(rel) = keys[out_idx..].iter().position(|k| *k == Some(pk)) {
            let found = out_idx + rel;
            let mut item = items.remove(found);
            let k = keys.remove(found);
            if mask != 0 {
                if let Some(sys_desc) = find_system_prop_by_key(pk) {
                    let mut cur_flags = sys_desc.view_flags();
                    let _ = item.call_hr(9, &[(&raw mut cur_flags) as u64]);
                    let merged = (cur_flags & !mask) | (flags & mask);
                    let mut raw = null_mut();
                    if create_propdesc_with_flags(
                        sys_desc,
                        merged,
                        &IID_IPropertyDescription,
                        &mut raw,
                    ) >= 0
                    {
                        if let Some(updated) = SafeComPtr::from_raw(raw) {
                            item = Arc::new(updated);
                        }
                    }
                }
            }
            items.insert(out_idx, item);
            keys.insert(out_idx, k);
            out_idx += 1;
        }
    }

    let (res, old_or_rejected) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            (E_INVALIDARG, items)
        } else {
            let old = std::mem::replace(&mut guard.items, items);
            if guard.cursor > guard.items.len() {
                guard.cursor = guard.items.len();
            }
            (S_OK, old)
        }
    };
    drop(old_or_rejected);
    res
}

// IEnumUnknown on CPropertyDescriptionList
unsafe extern "win64" fn pdl_enum_next(
    p: *mut c_void,
    celt: u32,
    rgelt: *mut *mut c_void,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if !pcelt_fetched.is_null() {
        if !writable(pcelt_fetched.cast(), 4) {
            return E_POINTER;
        }
        pcelt_fetched.write_unaligned(0);
    }
    let Some(state) = pin_pdl(p, PDL_SLOT_ENUM) else {
        return E_INVALIDARG;
    };
    if celt == 0 {
        return E_INVALIDARG;
    }
    if celt as usize > MAX_DESC_LIST {
        return E_OUTOFMEMORY;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    let Some(bytes) = (celt as usize).checked_mul(size_of::<*mut c_void>()) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    if !writable(rgelt.cast(), bytes) {
        return E_POINTER;
    }
    if !pcelt_fetched.is_null()
        && ranges_overlap(rgelt as usize, bytes, pcelt_fetched as usize, 4)
    {
        return E_INVALIDARG;
    }
    for i in 0..celt as usize {
        rgelt.add(i).write_unaligned(null_mut());
    }
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };

    let (start_cursor, batch) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        let start = guard.cursor;
        let avail = guard.items.len().saturating_sub(start);
        let take = avail.min(celt as usize);
        let slice = guard.items[start..start + take].to_vec();
        guard.cursor = start + take;
        (start, slice)
    };
    let end_cursor = start_cursor + batch.len();

    let mut retained: Vec<SafeComPtr> = Vec::new();
    if retained.try_reserve_exact(batch.len()).is_err() {
        drop(batch);
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.retired && guard.cursor == end_cursor {
            guard.cursor = start_cursor;
        }
        return E_OUTOFMEMORY;
    }
    for item in &batch {
        let Some(r) = SafeComPtr::retain(item.as_ptr()) else {
            drop(retained);
            drop(batch);
            let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.retired && guard.cursor == end_cursor {
                guard.cursor = start_cursor;
            }
            return E_POINTER;
        };
        retained.push(r);
    }

    // Revalidate outputs after all guest `AddRef` callbacks before transferring
    // refcounts; rollback cursor and release retained refs on failure.
    let rgelt_ok = writable(rgelt.cast(), bytes);
    let fetched_ok = pcelt_fetched.is_null() || writable(pcelt_fetched.cast(), 4);
    if !rgelt_ok || !fetched_ok {
        drop(retained);
        drop(batch);
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.retired && guard.cursor == end_cursor {
            guard.cursor = start_cursor;
        }
        return E_POINTER;
    }

    let fetched = retained.len() as u32;
    for (i, r) in retained.into_iter().enumerate() {
        rgelt.add(i).write_unaligned(r.into_raw());
    }
    if !pcelt_fetched.is_null() {
        pcelt_fetched.write_unaligned(fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn pdl_enum_skip(p: *mut c_void, _celt: u32) -> HRESULT {
    let Some(_state) = pin_pdl(p, PDL_SLOT_ENUM) else {
        return E_INVALIDARG;
    };
    E_NOTIMPL
}

unsafe extern "win64" fn pdl_enum_reset(p: *mut c_void) -> HRESULT {
    let Some(state) = pin_pdl(p, PDL_SLOT_ENUM) else {
        return E_INVALIDARG;
    };
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if guard.retired {
        return E_INVALIDARG;
    }
    guard.cursor = 0;
    S_OK
}

unsafe extern "win64" fn pdl_enum_clone(p: *mut c_void, ppenum: *mut *mut c_void) -> HRESULT {
    if !writable(ppenum.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppenum);
    let Some(state) = pin_pdl(p, PDL_SLOT_ENUM) else {
        return E_INVALIDARG;
    };
    let (items, cursor) = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.retired {
            return E_INVALIDARG;
        }
        (guard.items.clone(), guard.cursor)
    };
    let cloned = match create_pdl_registered(items, cursor) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let hr = pdl_qi_inner(&cloned, &IID_IENUM_UNKNOWN, ppenum);
    let base = cloned.stub;
    drop(cloned);
    release_pdl_base(base);
    hr
}

fn pdl_list_vtbl() -> *const usize {
    register_vtable_once(&PDL_LIST_VTBL, || {
        [
            pdl_qi as *const () as usize,
            pdl_add_ref as *const () as usize,
            pdl_release as *const () as usize,
            pdl_get_count as *const () as usize,
            pdl_get_at as *const () as usize,
        ]
    })
}

fn pdl_init_vtbl() -> *const usize {
    register_vtable_once(&PDL_INIT_VTBL, || {
        [
            pdl_init_qi as *const () as usize,
            pdl_init_add_ref as *const () as usize,
            pdl_init_release as *const () as usize,
            pdl_init_from_shell_items as *const () as usize,
            pdl_init_from_string as *const () as usize,
            pdl_init_from_keys as *const () as usize,
            pdl_add_property as *const () as usize,
            pdl_add_key_and_flags as *const () as usize,
        ]
    })
}

fn pdl_ks_vtbl() -> *const usize {
    register_vtable_once(&PDL_KS_VTBL, || {
        [
            pdl_ks_qi as *const () as usize,
            pdl_ks_add_ref as *const () as usize,
            pdl_ks_release as *const () as usize,
            pdl_ks_get_key_count as *const () as usize,
            pdl_ks_get_key_at as *const () as usize,
            pdl_ks_append_key as *const () as usize,
            pdl_ks_delete_key as *const () as usize,
            pdl_ks_is_key_in_store as *const () as usize,
            pdl_ks_remove_key as *const () as usize,
        ]
    })
}

fn pdl_set_vtbl() -> *const usize {
    register_vtable_once(&PDL_SET_VTBL, || {
        [
            pdl_set_qi as *const () as usize,
            pdl_set_add_ref as *const () as usize,
            pdl_set_release as *const () as usize,
            pdl_set_override_with as *const () as usize,
        ]
    })
}

fn pdl_enum_vtbl() -> *const usize {
    register_vtable_once(&PDL_ENUM_VTBL, || {
        [
            pdl_enum_qi as *const () as usize,
            pdl_enum_add_ref as *const () as usize,
            pdl_enum_release as *const () as usize,
            pdl_enum_next as *const () as usize,
            pdl_enum_skip as *const () as usize,
            pdl_enum_reset as *const () as usize,
            pdl_enum_clone as *const () as usize,
        ]
    })
}

fn create_pdl_registered(
    items: Vec<Arc<SafeComPtr>>,
    cursor: usize,
) -> Result<Arc<PropDescListState>, HRESULT> {
    let stub = Box::into_raw(Box::new(MultiStub {
        vtbls: [
            pdl_list_vtbl(),
            pdl_init_vtbl(),
            pdl_ks_vtbl(),
            pdl_set_vtbl(),
            pdl_enum_vtbl(),
        ],
    })) as usize;
    let state = Arc::new(PropDescListState {
        stub,
        inner: Mutex::new(PropDescListInner {
            retired: false,
            items,
            cursor,
        }),
    });
    if let Err(hr) = live_pdl()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(stub, Arc::clone(&state))
    {
        teardown_pdl(&state);
        drop(state);
        return Err(hr);
    }
    Ok(state)
}

/// `#416`: `HRESULT PSCreatePropertyDescriptionList(REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn PropsysOrdinal416(
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_checked_guid(riid.cast()) else {
        return E_INVALIDARG;
    };
    let state = match create_pdl_registered(Vec::new(), 0) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let hr = pdl_qi_inner(&state, &iid, ppv);
    let base = state.stub;
    drop(state);
    release_pdl_base(base);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot, com_call_slot_raw, ComPtr};
    use std::ptr::null;
    use std::sync::atomic::AtomicI32;

    unsafe fn make_mem_store() -> ComPtr {
        let mut raw = null_mut();
        let iid = IID_IPropertyStore.to_bytes();
        assert_eq!(PSCreateMemoryPropertyStore(iid.as_ptr(), &mut raw), S_OK);
        ComPtr::from_raw(raw).expect("mem store")
    }

    unsafe fn read_cotask_wide_and_free(ptr: *mut u16) -> String {
        assert!(!ptr.is_null());
        let units = read_bounded_wide(ptr, MAX_WCHARS).expect("wide string");
        CoTaskMemFree(ptr.cast());
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn ordinal_400_property_provider_positive_and_negative() {
        unsafe {
            let store = make_mem_store();
            let cache = make_mem_store();

            // Negative creation checks: NULL delegate, NULL riid, NULL ppv, bogus IID.
            let iid_pp = IID_IPROPERTY_PROVIDER.to_bytes();
            let iid_bogus = guid("11112222-3333-4444-5555-666677778888").to_bytes();
            let mut raw = null_mut();
            assert_eq!(
                PropsysOrdinal400(store.as_ptr(), iid_pp.as_ptr(), null_mut()),
                E_POINTER
            );
            assert_eq!(
                PropsysOrdinal400(null_mut(), iid_pp.as_ptr(), &mut raw),
                E_INVALIDARG
            );
            assert_eq!(
                PropsysOrdinal400(store.as_ptr(), null(), &mut raw),
                E_INVALIDARG
            );
            assert_eq!(
                PropsysOrdinal400(store.as_ptr(), iid_bogus.as_ptr(), &mut raw),
                E_NOINTERFACE
            );
            assert!(raw.is_null());

            // Positive creation with unaligned riid/ppv buffer.
            let mut unaligned_riid = [0u8; 17];
            unaligned_riid[1..17].copy_from_slice(&iid_pp);
            let mut unaligned_out = [0u8; 9];
            assert_eq!(
                PropsysOrdinal400(
                    store.as_ptr(),
                    unaligned_riid.as_ptr().add(1),
                    unaligned_out.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            let prov_ptr = unaligned_out
                .as_ptr()
                .add(1)
                .cast::<*mut c_void>()
                .read_unaligned();
            let prov = ComPtr::from_raw(prov_ptr).expect("provider");

            // Secondary interfaces: ClassIdentity, Capabilities, Marshal, Init, Diagnostic, Named.
            let cid = prov
                .query_interface(&IID_IOBJECT_WITH_CLASS_IDENTITY)
                .expect("class identity");
            let mut id_str: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot(cid.as_ptr(), 3, (&raw mut id_str) as u64, 0, 0),
                S_OK
            );
            assert_eq!(read_cotask_wide_and_free(id_str), "PropertyProvider");

            let _marshal = prov.query_interface(&IID_IMarshal).expect("IMarshal");
            let caps = prov
                .query_interface(&IID_IPropertyStoreCapabilities)
                .expect("caps");
            let size_key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 12, // System.Size (VT_UI8)
            };
            assert_eq!(
                com_call_slot(caps.as_ptr(), 3, (&raw const size_key) as u64, 0, 0),
                S_OK
            );

            // Attach cache via IPropertyStoreInit::SetCache.
            let init = prov
                .query_interface(&IID_IPROPERTY_STORE_INIT)
                .expect("IPropertyStoreInit");
            let cache_iface = cache
                .query_interface(&IID_IPropertyStoreCache)
                .expect("IPropertyStoreCache");
            assert_eq!(
                com_call_slot(init.as_ptr(), 3, cache_iface.as_ptr() as u64, 0, 0),
                S_OK
            );

            // SetValue coerces VT_LPWSTR "4096" -> VT_UI8 for System.Size and populates cache.
            let w_num = strings::to_wide_z("4096");
            let mut pv_in = [0u8; 24];
            assert_eq!(InitPropVariantFromString(w_num.as_ptr(), pv_in.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(
                    prov.as_ptr(),
                    6,
                    (&raw const size_key) as u64,
                    pv_in.as_ptr() as u64,
                    0,
                ),
                S_OK
            );
            let _ = PropVariantClear(pv_in.as_mut_ptr());

            let mut pv_out = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    prov.as_ptr(),
                    5,
                    (&raw const size_key) as u64,
                    pv_out.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(pv_vt(pv_out.as_ptr()), VT_UI8);
            assert_eq!(pv_out.as_ptr().add(8).cast::<u64>().read_unaligned(), 4096);
            let _ = PropVariantClear(pv_out.as_mut_ptr());

            // Cache hit verification: mutate delegate behind cache's back; cache still returns 4096.
            let mut pv_override = [0u8; 24];
            assert_eq!(InitPropVariantFromUInt64(9999, pv_override.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(
                    store.as_ptr(),
                    6,
                    (&raw const size_key) as u64,
                    pv_override.as_ptr() as u64,
                    0,
                ),
                S_OK
            );
            let _ = PropVariantClear(pv_override.as_mut_ptr());
            assert_eq!(
                com_call_slot(
                    prov.as_ptr(),
                    5,
                    (&raw const size_key) as u64,
                    pv_out.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(pv_out.as_ptr().add(8).cast::<u64>().read_unaligned(), 4096);
            let _ = PropVariantClear(pv_out.as_mut_ptr());

            // Marking cache entry PSC_DIRTY forces refresh from delegate (9999).
            assert_eq!(
                com_call_slot(
                    cache_iface.as_ptr(),
                    10,
                    (&raw const size_key) as u64,
                    u64::from(PSC_DIRTY),
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    prov.as_ptr(),
                    5,
                    (&raw const size_key) as u64,
                    pv_out.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(pv_out.as_ptr().add(8).cast::<u64>().read_unaligned(), 9999);
            let _ = PropVariantClear(pv_out.as_mut_ptr());

            // GetValueObject returns CPropertyValue for scalar System.Size.
            let mut val_obj_raw = null_mut();
            let iid_pv = IID_IPROPERTY_VALUE.to_bytes();
            assert_eq!(
                com_call_slot(
                    prov.as_ptr(),
                    8,
                    (&raw const size_key) as u64,
                    iid_pv.as_ptr() as u64,
                    (&raw mut val_obj_raw) as u64,
                ),
                S_OK
            );
            let val_obj = ComPtr::from_raw(val_obj_raw).expect("IPropertyValue");
            let mut got_key = PropertyKey::default();
            assert_eq!(
                com_call_slot(val_obj.as_ptr(), 4, (&raw mut got_key) as u64, 0, 0),
                S_OK
            );
            assert_eq!(got_key, size_key);
            assert_eq!(
                com_call_slot(val_obj.as_ptr(), 5, pv_out.as_mut_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(pv_out.as_ptr().add(8).cast::<u64>().read_unaligned(), 9999);
            let _ = PropVariantClear(pv_out.as_mut_ptr());

            // Diagnostic path appends "PropertyProvider"; GetNamedValueAndPath -> E_NOTIMPL.
            let diag = prov
                .query_interface(&IID_IPROPERTY_STORE_WITH_DIAGNOSTIC)
                .expect("diagnostic");
            let mut diag_path: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    diag.as_ptr(),
                    3,
                    &[
                        (&raw const size_key) as u64,
                        pv_out.as_mut_ptr() as u64,
                        1,
                        (&raw mut diag_path) as u64,
                    ],
                )
                .map(|v| v as HRESULT),
                Some(S_OK)
            );
            assert_eq!(read_cotask_wide_and_free(diag_path), "PropertyProvider");
            let _ = PropVariantClear(pv_out.as_mut_ptr());
            assert_eq!(
                com_call_slot_raw(
                    diag.as_ptr(),
                    3,
                    &[(&raw const size_key) as u64, pv_out.as_mut_ptr() as u64, 1, 0],
                )
                .map(|v| v as HRESULT),
                Some(E_INVALIDARG)
            );
            assert_eq!(
                com_call_slot_raw(diag.as_ptr(), 4, &[0, pv_out.as_mut_ptr() as u64, 0, 0])
                    .map(|v| v as HRESULT),
                Some(E_NOTIMPL)
            );
        }
    }

    #[test]
    fn ordinal_415_aggregate_provider_modes_and_errors() {
        unsafe {
            let iid_pp = IID_IPROPERTY_PROVIDER.to_bytes();
            let mut raw = null_mut();
            assert_eq!(PropsysOrdinal415(iid_pp.as_ptr(), null_mut()), E_POINTER);
            assert_eq!(PropsysOrdinal415(null(), &mut raw), E_INVALIDARG);
            assert_eq!(PropsysOrdinal415(iid_pp.as_ptr(), &mut raw), S_OK);
            let agg = ComPtr::from_raw(raw).expect("aggregate provider");

            let size_key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 12,
            };
            let title_key = PropertyKey {
                fmtid: FMTID_SUMMARY_INFO,
                pid: 2,
            };
            let author_key = PropertyKey {
                fmtid: FMTID_SUMMARY_INFO,
                pid: 4,
            };
            let date_key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 14,
            };

            let mut pv = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    agg.as_ptr(),
                    5,
                    (&raw const size_key) as u64,
                    pv.as_mut_ptr() as u64,
                    0,
                ),
                E_UNEXPECTED
            );
            assert_eq!(
                com_call_slot(
                    agg.as_ptr(),
                    6,
                    (&raw const size_key) as u64,
                    pv.as_ptr() as u64,
                    0,
                ),
                STG_E_ACCESSDENIED
            );
            assert_eq!(com_call_slot(agg.as_ptr(), 7, 0, 0, 0), STG_E_ACCESSDENIED);
            let mut cnt = 99u32;
            assert_eq!(
                com_call_slot(agg.as_ptr(), 3, (&raw mut cnt) as u64, 0, 0),
                E_NOTIMPL
            );
            assert_eq!(cnt, 0);

            let caps = agg
                .query_interface(&IID_IPropertyStoreCapabilities)
                .expect("caps");
            assert_eq!(
                com_call_slot(caps.as_ptr(), 3, (&raw const size_key) as u64, 0, 0),
                S_FALSE
            );

            let s1 = make_mem_store();
            let s2 = make_mem_store();

            let mut tmp = [0u8; 24];
            assert_eq!(InitPropVariantFromUInt64(100, tmp.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(s1.as_ptr(), 6, (&raw const size_key) as u64, tmp.as_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(InitPropVariantFromUInt64(250, tmp.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(s2.as_ptr(), 6, (&raw const size_key) as u64, tmp.as_ptr() as u64, 0),
                S_OK
            );

            let t1 = strings::to_wide_z("Alpha");
            let t2 = strings::to_wide_z("Beta");
            assert_eq!(InitPropVariantFromString(t1.as_ptr(), tmp.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(s1.as_ptr(), 6, (&raw const title_key) as u64, tmp.as_ptr() as u64, 0),
                S_OK
            );
            let _ = PropVariantClear(tmp.as_mut_ptr());
            assert_eq!(InitPropVariantFromString(t2.as_ptr(), tmp.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(s2.as_ptr(), 6, (&raw const title_key) as u64, tmp.as_ptr() as u64, 0),
                S_OK
            );
            let _ = PropVariantClear(tmp.as_mut_ptr());

            let a1 = strings::to_wide_z("Zoe");
            let a2 = strings::to_wide_z("Alice");
            let a3 = strings::to_wide_z("alice");
            let vec1 = [a1.as_ptr(), a2.as_ptr()];
            let vec2 = [a3.as_ptr()];
            assert_eq!(InitPropVariantFromStringVector(vec1.as_ptr(), 2, tmp.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(s1.as_ptr(), 6, (&raw const author_key) as u64, tmp.as_ptr() as u64, 0),
                S_OK
            );
            let _ = PropVariantClear(tmp.as_mut_ptr());
            assert_eq!(InitPropVariantFromStringVector(vec2.as_ptr(), 1, tmp.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(s2.as_ptr(), 6, (&raw const author_key) as u64, tmp.as_ptr() as u64, 0),
                S_OK
            );
            let _ = PropVariantClear(tmp.as_mut_ptr());

            let ft1 = FILETIME { dwLowDateTime: 10, dwHighDateTime: 0x1da0000 };
            let ft2 = FILETIME { dwLowDateTime: 50, dwHighDateTime: 0x1db0000 };
            assert_eq!(InitPropVariantFromFileTime(&ft1, tmp.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(s1.as_ptr(), 6, (&raw const date_key) as u64, tmp.as_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(InitPropVariantFromFileTime(&ft2, tmp.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(s2.as_ptr(), 6, (&raw const date_key) as u64, tmp.as_ptr() as u64, 0),
                S_OK
            );

            let init_stores = agg
                .query_interface(&IID_IINITIALIZE_WITH_PROPERTY_STORES)
                .expect("init stores");
            assert_eq!(com_call_slot(init_stores.as_ptr(), 3, 0, 0, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(init_stores.as_ptr(), 3, s1.as_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(init_stores.as_ptr(), 3, s2.as_ptr() as u64, 0, 0),
                S_OK
            );

            let cont = agg
                .query_interface(&IID_IPROPERTY_STORE_CONTAINER)
                .expect("container");
            let mut scount = 0u32;
            assert_eq!(
                com_call_slot(cont.as_ptr(), 3, (&raw mut scount) as u64, 0, 0),
                S_OK
            );
            assert_eq!(scount, 2);
            let mut s_out: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    cont.as_ptr(),
                    4,
                    2,
                    iid_pp.as_ptr() as u64,
                    (&raw mut s_out) as u64,
                ),
                E_INVALIDARG
            );

            assert_eq!(
                com_call_slot(agg.as_ptr(), 5, (&raw const size_key) as u64, pv.as_mut_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(pv_vt(pv.as_ptr()), VT_UI8);
            assert_eq!(pv.as_ptr().add(8).cast::<u64>().read_unaligned(), 350);
            let _ = PropVariantClear(pv.as_mut_ptr());

            assert_eq!(
                com_call_slot(agg.as_ptr(), 5, (&raw const title_key) as u64, pv.as_mut_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(pv_vt(pv.as_ptr()), VT_ERROR);
            assert_eq!(
                pv.as_ptr().add(8).cast::<u32>().read_unaligned(),
                DISP_E_NOTACOLLECTION
            );
            let _ = PropVariantClear(pv.as_mut_ptr());

            let mut mv_raw = null_mut();
            let iid_mv = IID_IMULTIPLE_VALUES.to_bytes();
            assert_eq!(
                com_call_slot(
                    agg.as_ptr(),
                    8,
                    (&raw const author_key) as u64,
                    iid_mv.as_ptr() as u64,
                    (&raw mut mv_raw) as u64,
                ),
                S_OK
            );
            let mv = ComPtr::from_raw(mv_raw).expect("IMultipleValues");
            let mut mv_cnt = 0i32;
            assert_eq!(
                com_call_slot(mv.as_ptr(), 12, (&raw mut mv_cnt) as u64, 0, 0),
                S_OK
            );
            assert_eq!(mv_cnt, 1);

            let unknown_key = PropertyKey {
                fmtid: guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"),
                pid: 999,
            };
            assert_eq!(
                com_call_slot(
                    agg.as_ptr(),
                    5,
                    (&raw const unknown_key) as u64,
                    pv.as_mut_ptr() as u64,
                    0,
                ),
                TYPE_E_ELEMENTNOTFOUND
            );

            assert_eq!(
                com_call_slot(agg.as_ptr(), 5, (&raw const date_key) as u64, pv.as_mut_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(pv_vt(pv.as_ptr()), VT_FILETIME);
            let got_ft = pv.as_ptr().add(8).cast::<FILETIME>().read_unaligned();
            assert_eq!(got_ft.dwHighDateTime, ft2.dwHighDateTime);
            assert_eq!(got_ft.dwLowDateTime, 50);
            let _ = PropVariantClear(pv.as_mut_ptr());

            let cid = agg
                .query_interface(&IID_IOBJECT_WITH_CLASS_IDENTITY)
                .expect("class id");
            let mut cid_str: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot(cid.as_ptr(), 3, (&raw mut cid_str) as u64, 0, 0),
                S_OK
            );
            assert_eq!(read_cotask_wide_and_free(cid_str), "AggregatePropertyProvider");
        }
    }

    #[test]
    fn ordinal_416_description_list_init_override_keystore_and_enum() {
        unsafe {
            let iid_pdl = IID_IPROPERTY_DESCRIPTION_LIST.to_bytes();
            let mut raw = null_mut();
            assert_eq!(PropsysOrdinal416(iid_pdl.as_ptr(), null_mut()), E_POINTER);
            assert_eq!(PropsysOrdinal416(null(), &mut raw), E_INVALIDARG);
            assert_eq!(PropsysOrdinal416(iid_pdl.as_ptr(), &mut raw), S_OK);
            let pdl = ComPtr::from_raw(raw).expect("IPropertyDescriptionList");

            let iid_pd = IID_IPropertyDescription.to_bytes();
            let mut pd_raw = null_mut();
            assert_eq!(
                com_call_slot(
                    pdl.as_ptr(),
                    4,
                    0,
                    iid_pd.as_ptr() as u64,
                    (&raw mut pd_raw) as u64,
                ),
                TYPE_E_OUTOFBOUNDS
            );

            let init = pdl
                .query_interface(&IID_IPROPERTY_DESCRIPTION_LIST_INIT)
                .expect("IPropertyDescriptionListInit");
            let bad = strings::to_wide_z("System.Title");
            assert_eq!(com_call_slot(init.as_ptr(), 4, bad.as_ptr() as u64, 0, 0), E_FAIL);
            assert_eq!(com_call_slot(init.as_ptr(), 4, 0, 0, 0), E_INVALIDARG);

            let spec = strings::to_wide_z(
                "prop:~System.Title;*System.Size;System.DoesNotExist;(20)System.Author",
            );
            assert_eq!(
                com_call_slot(init.as_ptr(), 4, spec.as_ptr() as u64, 0, 0),
                INPLACE_S_TRUNCATED
            );

            let mut count = 0u32;
            assert_eq!(
                com_call_slot(pdl.as_ptr(), 3, (&raw mut count) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 3);

            // Failed InitFromString must preserve prior list (rollback).
            assert_eq!(com_call_slot(init.as_ptr(), 4, bad.as_ptr() as u64, 0, 0), E_FAIL);
            count = 0;
            assert_eq!(
                com_call_slot(pdl.as_ptr(), 3, (&raw mut count) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 3);

            assert_eq!(
                com_call_slot(
                    pdl.as_ptr(),
                    4,
                    0,
                    iid_pd.as_ptr() as u64,
                    (&raw mut pd_raw) as u64,
                ),
                S_OK
            );
            let pd0 = ComPtr::from_raw(pd_raw).expect("pd0");
            let mut vf = 0u32;
            assert_eq!(com_call_slot(pd0.as_ptr(), 9, (&raw mut vf) as u64, 0, 0), S_OK);
            assert_ne!(vf & 0x200, 0);

            let setter = pdl
                .query_interface(&IID_ISET_PROPERTY_DESCRIPTION_LIST)
                .expect("ISetPropertyDescriptionList");
            let author_key = PropertyKey {
                fmtid: FMTID_SUMMARY_INFO,
                pid: 4,
            };
            let mut elem_buf = [0u8; 17];
            elem_buf
                .as_mut_ptr()
                .add(1)
                .cast::<*const PropertyKey>()
                .write_unaligned(&author_key);
            elem_buf.as_mut_ptr().add(9).cast::<u32>().write_unaligned(0x1);
            elem_buf.as_mut_ptr().add(13).cast::<u32>().write_unaligned(0x1);
            assert_eq!(
                com_call_slot(
                    setter.as_ptr(),
                    3,
                    elem_buf.as_ptr().add(1) as u64,
                    1,
                    0,
                ),
                S_OK
            );

            let ks = pdl
                .query_interface(&IID_IPROPERTY_KEY_STORE)
                .expect("IPropertyKeyStore");
            let mut k0 = PropertyKey::default();
            assert_eq!(
                com_call_slot(ks.as_ptr(), 4, 0, (&raw mut k0) as u64, 0),
                S_OK
            );
            assert_eq!(k0, author_key);
            assert_eq!(
                com_call_slot(ks.as_ptr(), 7, (&raw const author_key) as u64, 0, 0),
                S_OK
            );
            assert_eq!(com_call_slot(ks.as_ptr(), 6, 0, 0, 0), E_NOTIMPL);
            assert_eq!(
                com_call_slot(ks.as_ptr(), 8, (&raw const author_key) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(ks.as_ptr(), 7, (&raw const author_key) as u64, 0, 0),
                S_FALSE
            );

            let en = pdl
                .query_interface(&IID_IENUM_UNKNOWN)
                .expect("IEnumUnknown");
            let mut out_ptrs = [null_mut::<c_void>(); 2];
            let mut fetched = 0u32;
            assert_eq!(
                com_call_slot(
                    en.as_ptr(),
                    3,
                    0,
                    out_ptrs.as_mut_ptr() as u64,
                    (&raw mut fetched) as u64,
                ),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(en.as_ptr(), 4, 1, 0, 0), E_NOTIMPL);
            assert_eq!(
                com_call_slot(
                    en.as_ptr(),
                    3,
                    1,
                    out_ptrs.as_mut_ptr() as u64,
                    (&raw mut fetched) as u64,
                ),
                S_OK
            );
            assert_eq!(fetched, 1);
            let _e0 = ComPtr::from_raw(out_ptrs[0]).expect("enum elem 0");

            let mut clone_raw = null_mut();
            assert_eq!(
                com_call_slot(en.as_ptr(), 6, (&raw mut clone_raw) as u64, 0, 0),
                S_OK
            );
            let cloned = ComPtr::from_raw(clone_raw).expect("cloned enum");
            assert_eq!(
                com_call_slot(
                    cloned.as_ptr(),
                    3,
                    2,
                    out_ptrs.as_mut_ptr() as u64,
                    (&raw mut fetched) as u64,
                ),
                S_FALSE
            );
            assert_eq!(fetched, 1);
            let _e1 = ComPtr::from_raw(out_ptrs[0]).expect("cloned elem 1");
            assert_eq!(com_call_slot(en.as_ptr(), 5, 0, 0, 0), S_OK);
        }
    }

    #[repr(C)]
    struct ReentrantStore {
        vtbl: *const usize,
        refs: AtomicI32,
        target_to_release: Mutex<usize>,
        reentered_hr: AtomicI32,
        return_bad_variant: bool,
    }

    static REENTRANT_STORE_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

    unsafe extern "win64" fn rs_qi(
        this: *mut ReentrantStore,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = null_mut();
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IPropertyStore {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            *ppv = this.cast();
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn rs_add_ref(this: *mut ReentrantStore) -> u32 {
        ((*this).refs.fetch_add(1, Ordering::AcqRel) + 1) as u32
    }

    unsafe extern "win64" fn rs_release(this: *mut ReentrantStore) -> u32 {
        ((*this).refs.fetch_sub(1, Ordering::AcqRel) - 1) as u32
    }

    unsafe extern "win64" fn rs_get_count(_this: *mut ReentrantStore, pc: *mut u32) -> HRESULT {
        *pc = 0;
        S_OK
    }

    unsafe extern "win64" fn rs_get_at(
        _this: *mut ReentrantStore,
        _idx: u32,
        _pk: *mut u8,
    ) -> HRESULT {
        E_INVALIDARG
    }

    unsafe extern "win64" fn rs_get_value(
        this: *mut ReentrantStore,
        _pk: *const u8,
        pv: *mut u8,
    ) -> HRESULT {
        let target = {
            let mut g = (*this)
                .target_to_release
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *g, 0)
        };
        if target != 0 {
            // Release the last COM ref on our parent provider mid-callback, then
            // attempt to re-enter it to prove no UAF and no refcount resurrection.
            let rem = pp_release(target as *mut c_void);
            assert_eq!(rem, 0);
            assert_eq!(pp_add_ref(target as *mut c_void), 0);
            let mut dummy_cnt = 0u32;
            let hr = pp_get_count(target as *mut c_void, &mut dummy_cnt);
            (*this).reentered_hr.store(hr, Ordering::Release);
        }
        if (*this).return_bad_variant {
            pv_set_vt(pv, VT_LPWSTR);
            pv.add(8).cast::<usize>().write_unaligned(0x1234usize);
            return S_OK;
        }
        InitPropVariantFromUInt64(777, pv)
    }

    unsafe extern "win64" fn rs_set_value(
        _this: *mut ReentrantStore,
        _pk: *const u8,
        _pv: *const u8,
    ) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn rs_commit(_this: *mut ReentrantStore) -> HRESULT {
        S_OK
    }

    fn reentrant_store_vtbl() -> *const usize {
        register_vtable_once(&REENTRANT_STORE_VTBL, || {
            [
                rs_qi as *const () as usize,
                rs_add_ref as *const () as usize,
                rs_release as *const () as usize,
                rs_get_count as *const () as usize,
                rs_get_at as *const () as usize,
                rs_get_value as *const () as usize,
                rs_set_value as *const () as usize,
                rs_commit as *const () as usize,
            ]
        })
    }

    #[test]
    fn reentrant_release_forged_identity_cycles_and_variant_hardening() {
        unsafe {
            let size_key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 12,
            };
            let iid_pp = IID_IPROPERTY_PROVIDER.to_bytes();

            // 1. Re-entrant Release during delegate GetValue must not UAF or resurrect.
            let mut rs = Box::new(ReentrantStore {
                vtbl: reentrant_store_vtbl(),
                refs: AtomicI32::new(1),
                target_to_release: Mutex::new(0),
                reentered_hr: AtomicI32::new(0),
                return_bad_variant: false,
            });
            let mut prov_raw = null_mut();
            assert_eq!(
                PropsysOrdinal400((&raw mut *rs).cast(), iid_pp.as_ptr(), &mut prov_raw),
                S_OK
            );
            assert_eq!(rs.refs.load(Ordering::Acquire), 2);
            *rs.target_to_release.lock().unwrap_or_else(|e| e.into_inner()) = prov_raw as usize;

            let mut pv_out = [0u8; 24];
            assert_eq!(
                pp_get_value(prov_raw, (&raw const size_key).cast(), pv_out.as_mut_ptr()),
                S_OK
            );
            assert_eq!(pv_vt(pv_out.as_ptr()), VT_UI8);
            assert_eq!(pv_out.as_ptr().add(8).cast::<u64>().read_unaligned(), 777);
            let _ = PropVariantClear(pv_out.as_mut_ptr());
            assert_eq!(rs.reentered_hr.load(Ordering::Acquire), E_INVALIDARG);
            assert_eq!(rs.refs.load(Ordering::Acquire), 1);

            // 2. Forged stub and wrong-slot interface pointer are rejected cleanly.
            let mut forged = MultiStub { vtbls: [pp_vtbl()] };
            let forged_ptr = (&raw mut forged).cast::<c_void>();
            assert_eq!(pp_add_ref(forged_ptr), 0);
            assert_eq!(pp_release(forged_ptr), 0);
            assert_eq!(
                pp_get_value(forged_ptr, (&raw const size_key).cast(), pv_out.as_mut_ptr()),
                E_INVALIDARG
            );

            // 3. Hostile delegate returning malformed VT_LPWSTR is rejected without crash.
            rs.return_bad_variant = true;
            prov_raw = null_mut();
            assert_eq!(
                PropsysOrdinal400((&raw mut *rs).cast(), iid_pp.as_ptr(), &mut prov_raw),
                S_OK
            );
            let bad_hr = pp_get_value(prov_raw, (&raw const size_key).cast(), pv_out.as_mut_ptr());
            assert!(bad_hr < 0);
            assert_eq!(pv_vt(pv_out.as_ptr()), VT_EMPTY);
            assert_eq!(pp_release(prov_raw), 0);
            assert_eq!(rs.refs.load(Ordering::Acquire), 1);

            // 4. Direct self-delegation and indirect 2-cycle recursion bound.
            let s1 = make_mem_store();
            let s2 = make_mem_store();
            let mut p1_raw = null_mut();
            let mut p2_raw = null_mut();
            assert_eq!(PropsysOrdinal400(s1.as_ptr(), iid_pp.as_ptr(), &mut p1_raw), S_OK);
            assert_eq!(PropsysOrdinal400(s2.as_ptr(), iid_pp.as_ptr(), &mut p2_raw), S_OK);
            let p1 = ComPtr::from_raw(p1_raw).expect("p1");
            let p2 = ComPtr::from_raw(p2_raw).expect("p2");

            let d1 = p1
                .query_interface(&IID_IINITIALIZE_WITH_DELEGATE)
                .expect("d1");
            let d2 = p2
                .query_interface(&IID_IINITIALIZE_WITH_DELEGATE)
                .expect("d2");
            let init1 = p1.query_interface(&IID_IPROPERTY_STORE_INIT).expect("init1");
            // Self-delegation and self-cache rejected immediately.
            assert_eq!(com_call_slot(d1.as_ptr(), 3, p1.as_ptr() as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(init1.as_ptr(), 3, p1.as_ptr() as u64, 0, 0), E_INVALIDARG);
            // Wrong interface slot pointer rejected by primary method.
            assert_eq!(
                pp_get_value(init1.as_ptr(), (&raw const size_key).cast(), pv_out.as_mut_ptr()),
                E_INVALIDARG
            );
            // Indirect cycle p1 <-> p2 terminates via MAX_CALLBACK_DEPTH with E_FAIL.
            assert_eq!(com_call_slot(d1.as_ptr(), 3, p2.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(d2.as_ptr(), 3, p1.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(
                    p1.as_ptr(),
                    5,
                    (&raw const size_key) as u64,
                    pv_out.as_mut_ptr() as u64,
                    0,
                ),
                E_FAIL
            );
            // Break cycle before drop.
            assert_eq!(com_call_slot(d1.as_ptr(), 3, s1.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(d2.as_ptr(), 3, s2.as_ptr() as u64, 0, 0), S_OK);

            // 5. Variant validation, pv_div > 255 no-truncation, and total_cmp sort safety.
            let mut byref_pv = [0u8; 24];
            pv_set_vt(byref_pv.as_mut_ptr(), VT_BYREF | VT_UI4);
            assert!(validate_propvariant(byref_pv.as_ptr(), 0).is_err());

            let mut huge_vec = [0u8; 24];
            pv_set_vt(huge_vec.as_mut_ptr(), VT_VECTOR | VT_LPWSTR);
            huge_vec.as_mut_ptr().add(8).cast::<u32>().write_unaligned(0x10_0000);
            huge_vec.as_mut_ptr().add(16).cast::<usize>().write_unaligned(0x1234);
            assert!(validate_propvariant(huge_vec.as_ptr(), 0).is_err());

            let mut ui1_pv = [0u8; 24];
            pv_set_vt(ui1_pv.as_mut_ptr(), VT_UI1);
            ui1_pv[8] = 200;
            assert_eq!(pv_div(ui1_pv.as_mut_ptr(), 257), S_OK);
            assert_eq!(ui1_pv[8], 0);

            let mut nan_pv = [0u8; 24];
            pv_set_vt(nan_pv.as_mut_ptr(), VT_R8);
            nan_pv.as_mut_ptr().add(8).cast::<f64>().write_unaligned(f64::NAN);
            let mut str_pv = [0u8; 24];
            let w = strings::to_wide_z("abc");
            assert_eq!(InitPropVariantFromString(w.as_ptr(), str_pv.as_mut_ptr()), S_OK);
            let mut mixed = vec![
                owned_pv_from_copy(nan_pv.as_ptr()).expect("nan"),
                owned_pv_from_copy(str_pv.as_ptr()).expect("str"),
                owned_pv_from_copy(nan_pv.as_ptr()).expect("nan2"),
            ];
            let _ = PropVariantClear(str_pv.as_mut_ptr());
            mixed.sort_by(|a, b| safe_pv_total_cmp(a.raw.as_ptr(), b.raw.as_ptr(), PVCF_USESTRCMPI));
            assert_eq!(mixed.len(), 3);
        }
    }
}
