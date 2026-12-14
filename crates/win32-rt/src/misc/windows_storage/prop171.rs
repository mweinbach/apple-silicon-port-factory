//! Verified `windows.storage.dll` custom-state property description and
//! storage-provider property store exports:
//! - `CustomStatePropertyDescription_CreateWithItemPropertyStore`
//!   (retail Win11 `#164`, RVA `0x19dd70`; Wine 12 `@`)
//! - `CustomStatePropertyDescription_CreateWithStateIdentifier`
//!   (retail Win11 `#165`, RVA `0x5112d0`; Wine 12 `@`)
//! - `CreateStorageProviderPropertyStore`
//!   (retail Win11 & Wine 12 `#947`, RVA `0x510e30`)
//!
//! ABI and semantics verified read-only against retail x64 `windows.storage.dll`
//! + matching Microsoft public `Windows.Storage.pdb` and Wine 12
//! `windows.storage.spec`.

use crate::com::{
    guid, register_vtable_once, Guid, IID_IAgileObject, IID_IMarshal, IID_IUnknown,
};
use crate::misc::combase::{interface, RoGetAgileReference};
use crate::misc::ole32::{
    CoCreateFreeThreadedMarshaler, CoCreateInstance, CoTaskMemAlloc, CoTaskMemFree,
    PropVariantClear,
};
use crate::misc::propsys::{PSCreateMemoryPropertyStore, PropVariantChangeType};
use crate::misc::shell32;
use crate::misc::shlwapi::SHLoadIndirectString;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, LPCWSTR,
    LPWSTR, S_OK,
};
use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// Standard HRESULTs verified in retail `windows.storage.dll`.
const E_BOUNDS: HRESULT = 0x8000_000Bu32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const DISP_E_TYPEMISMATCH: HRESULT = 0x8002_0005u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;
const HRESULT_ERROR_NOT_FOUND: HRESULT = 0x8007_0490u32 as i32;

const CLSCTX_INPROC_SERVER: u32 = 1;
const AGILEREFERENCE_DEFAULT: u32 = 0;

const STGM_WRITE_MASK: u32 = 0x3; // STGM_WRITE (1) | STGM_READWRITE (2)
const STGM_CREATE_BIT: u32 = 0x1000; // cleared via `btr ebx, 0xc` at RVA 0x50fb75

const VT_EMPTY: u16 = 0;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_CF: u16 = 71;
const VT_BSTR_BLOB: u16 = 0x0FFF;
const VT_VECTOR: u16 = 0x1000;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;
const VT_VECTOR_LPWSTR: u16 = 0x101F;
const PROPVARIANT_BYTES: usize = 24;

const PDDT_STRING: u32 = 0;
const SHCOLSTATE_TYPE_STR: u32 = 1;
const CUSTOM_STATE_COLUMN_WIDTH: u32 = 20;

const MAX_WIDE_UNITS: usize = 32768;
const MAX_PROP_KEYS: usize = 4096;
const MAX_CACHE_KEYS: u32 = 4096;
const MAX_LIVE_OBJECTS: usize = 4096;
const INDIRECT_BUF_LEN: usize = 1024;

// Verified COM/Shell IIDs and CLSIDs from retail `windows.storage.dll` + PDB.
const IID_IPROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
const IID_IINITIALIZE_WITH_FILE: Guid = guid("b7d14566-0509-4cce-a71f-0a554233bd9b");
const IID_IINITIALIZE_WITH_FILE_AND_PROPERTY_KEYS: Guid =
    guid("a591edcd-2213-4c11-9ee2-90fcddba6ce6");
const IID_IPROPERTY_DESCRIPTION: Guid = guid("6f79d558-3e96-4549-a1d1-7d75d2288814");
const IID_IPROPERTY_DESCRIPTION2: Guid = guid("57d2eded-5062-400e-b107-5dae79fe57a6");

const CLSID_SYNC_ROOT_MANAGER: Guid = guid("f324e4f9-8496-40b2-a1ff-9617c1c9affe");
const IID_ISYNC_ROOT_MANAGER: Guid = guid("692d40a4-efa1-4089-88f8-15fd6f5f8b64");
const IID_ISTORAGE_PROVIDER_HANDLER: Guid = guid("162c6fb5-44d3-435b-903d-e613fa093fb5");
const IID_ISTORAGE_PROVIDER_PROPERTY_HANDLER: Guid =
    guid("301dfbe5-524c-4b0f-8b2d-21c40b3a2988");

// Verified PROPERTYKEY definitions (`0x19d9a3`, `0x19d9ec`, `0x19da4e`, `0x19dafe`, `0x3113c0`).
const FMTID_STORAGE_PROVIDER_CUSTOM_STATE: Guid = guid("0e6b2b12-2ee4-43eb-ba9d-7cedfe743e6f");
const FMTID_STORAGE_PROVIDER: Guid = guid("fceff153-e839-4cf3-a9e7-ea22832094b8");

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawPropertyKey {
    fmtid: [u8; 16],
    pid: u32,
}

const _: () = assert!(size_of::<RawPropertyKey>() == 20);

impl RawPropertyKey {
    const fn new(fmtid: Guid, pid: u32) -> Self {
        Self {
            fmtid: fmtid.to_bytes(),
            pid,
        }
    }

    const ZERO: Self = Self {
        fmtid: [0u8; 16],
        pid: 0,
    };

    fn is_null(self) -> bool {
        self.fmtid == [0u8; 16] && self.pid == 0
    }
}

const PKEY_STORAGE_PROVIDER_FULLY_QUALIFIED_ID: RawPropertyKey =
    RawPropertyKey::new(FMTID_STORAGE_PROVIDER, 119);
const PKEY_ITEM_CUSTOM_STATE_STATE_LIST: RawPropertyKey =
    RawPropertyKey::new(FMTID_STORAGE_PROVIDER, 121);
const PKEY_ITEM_CUSTOM_STATE_VALUES: RawPropertyKey =
    RawPropertyKey::new(FMTID_STORAGE_PROVIDER, 122);
const PKEY_ITEM_CUSTOM_STATE_ICON_REFERENCES: RawPropertyKey =
    RawPropertyKey::new(FMTID_STORAGE_PROVIDER, 123);

// ---------------------------------------------------------------------------
// Checked unaligned memory, overlap detection, RAII, and validated COM calls
// ---------------------------------------------------------------------------

#[inline]
fn is_accessible(addr: usize, len: usize, write: bool) -> bool {
    addr != 0
        && addr.checked_add(len).is_some()
        && shell32::accessible(addr as *const u8, len, write)
}

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b.checked_add(b_len) else {
        return true;
    };
    a < b_end && b < a_end
}

#[inline]
unsafe fn read_guid_checked(ptr: *const Guid) -> Option<Guid> {
    if !is_accessible(ptr as usize, size_of::<Guid>(), false) {
        return None;
    }
    Some(ptr.read_unaligned())
}

unsafe fn read_wide_z_bounded(ptr: *const u16, max_units: usize) -> Option<Vec<u16>> {
    let base = ptr as usize;
    if base == 0 {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..=max_units {
        let byte_off = i.checked_mul(size_of::<u16>())?;
        let addr = base.checked_add(byte_off)?;
        if !is_accessible(addr, size_of::<u16>(), false) {
            return None;
        }
        let unit = (addr as *const u16).read_unaligned();
        out.push(unit);
        if unit == 0 {
            return Some(out);
        }
    }
    None
}

unsafe fn alloc_cotask_wide_z(units_z: &[u16]) -> Result<LPWSTR, HRESULT> {
    let bytes = units_z.len().checked_mul(size_of::<u16>()).ok_or(E_OUTOFMEMORY)?;
    let mem = CoTaskMemAlloc(bytes) as LPWSTR;
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    std::ptr::copy_nonoverlapping(units_z.as_ptr().cast::<u8>(), mem.cast::<u8>(), bytes);
    Ok(mem)
}

struct CoTaskStrGuard(LPWSTR);

impl CoTaskStrGuard {
    #[inline]
    fn as_ptr(&self) -> LPWSTR {
        self.0
    }

    #[inline]
    fn into_raw(mut self) -> LPWSTR {
        let p = self.0;
        self.0 = null_mut();
        p
    }
}

impl Drop for CoTaskStrGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(self.0.cast());
            }
        }
    }
}

/// Validated guest/host COM pointer wrapper. Every slot invoked is re-validated
/// via `combase::interface::method` immediately before dispatch, and `Drop`
/// validates slot 2 (`Release`) before calling it.
struct GuardedComPtr(*mut c_void);

unsafe impl Send for GuardedComPtr {}
unsafe impl Sync for GuardedComPtr {}

impl GuardedComPtr {
    unsafe fn from_raw_checked(
        raw: *mut c_void,
        required_slots: &[usize],
        err_if_null: HRESULT,
    ) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(err_if_null);
        }
        // Validate slot 2 (Release) BEFORE adopting so Drop can never jump to garbage.
        interface::method(raw, 2)?;
        let guard = Self(raw);
        for &slot in required_slots {
            interface::method(raw, slot)?;
        }
        Ok(guard)
    }

    unsafe fn retain(raw: *mut c_void, required_slots: &[usize]) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_INVALIDARG);
        }
        interface::method(raw, 0)?;
        let add_ref = interface::method(raw, 1)?;
        interface::method(raw, 2)?;
        for &slot in required_slots {
            interface::method(raw, slot)?;
        }
        let refs = crate::call_guest8(add_ref, raw as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
        if refs == 0 {
            return Err(E_INVALIDARG);
        }
        Ok(Self(raw))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    #[inline]
    fn into_raw(mut self) -> *mut c_void {
        let p = self.0;
        self.0 = null_mut();
        p
    }
}

impl Drop for GuardedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if let Ok(release) = interface::method(self.0, 2) {
                    let _ = crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

unsafe fn call_com_hr(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    let target = match interface::method(obj, slot) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    crate::call_guest8(
        target,
        obj as u64,
        a(0),
        a(1),
        a(2),
        a(3),
        a(4),
        a(5),
        a(6),
    ) as HRESULT
}

unsafe fn call_com_qi_checked(
    obj: *mut c_void,
    iid: &Guid,
    required_slots: &[usize],
) -> Result<GuardedComPtr, HRESULT> {
    let mut raw: *mut c_void = null_mut();
    let hr = call_com_hr(
        obj,
        0,
        &[iid as *const Guid as u64, (&raw mut raw) as u64],
    );
    if hr < 0 {
        return Err(hr);
    }
    GuardedComPtr::from_raw_checked(raw, required_slots, E_NOINTERFACE)
}

/// RAII Win64 `PROPVARIANT` (24 bytes) that safely calls `PropVariantClear` on drop.
#[repr(C)]
struct OwnedPropVariant {
    raw: [u64; 3],
    disarmed: bool,
}

impl OwnedPropVariant {
    fn empty() -> Self {
        Self {
            raw: [0u64; 3],
            disarmed: false,
        }
    }

    fn as_ptr(&self) -> *const u8 {
        self.raw.as_ptr().cast()
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.raw.as_mut_ptr().cast()
    }

    fn vt(&self) -> u16 {
        (self.raw[0] & 0xFFFF) as u16
    }

    /// Guard against malformed guest `PROPVARIANT` payloads that could fault
    /// inside `PropVariantClear` on drop.
    unsafe fn safe_to_clear(&self) -> bool {
        let vt = self.vt();
        if vt == VT_EMPTY {
            return false;
        }
        if (vt & VT_BYREF) != 0 {
            return true;
        }
        if (vt & VT_VECTOR) != 0 {
            let c_elems = (self.raw[1] & 0xFFFF_FFFF) as usize;
            let p_elems = self.raw[2] as usize;
            if p_elems == 0 {
                return true;
            }
            let base = vt & 0x0FFF;
            let elem_size = match base {
                VT_BSTR | VT_DISPATCH | VT_UNKNOWN | VT_LPSTR | VT_LPWSTR => size_of::<usize>(),
                VT_VARIANT => PROPVARIANT_BYTES,
                VT_CF | VT_BSTR_BLOB => 16,
                _ => 0,
            };
            if elem_size > 0 {
                if c_elems > MAX_PROP_KEYS {
                    return false;
                }
                let Some(total) = c_elems.checked_mul(elem_size) else {
                    return false;
                };
                if total > 0 && !is_accessible(p_elems, total, false) {
                    return false;
                }
                if matches!(base, VT_DISPATCH | VT_UNKNOWN) {
                    for i in 0..c_elems {
                        let ptr = ((p_elems + i * size_of::<usize>()) as *const *mut c_void)
                            .read_unaligned();
                        if !ptr.is_null() && interface::method(ptr, 2).is_err() {
                            return false;
                        }
                    }
                }
            } else if !is_accessible(p_elems, 1, false) {
                return false;
            }
            return true;
        }
        if (vt & VT_ARRAY) != 0 {
            let psa = self.raw[1] as usize;
            return psa == 0 || is_accessible(psa, 32, false);
        }
        if matches!(vt, VT_DISPATCH | VT_UNKNOWN) {
            let obj = self.raw[1] as *mut c_void;
            return obj.is_null() || interface::method(obj, 2).is_ok();
        }
        true
    }

    unsafe fn move_into_checked(
        mut self,
        dst: *mut u8,
        forbidden: Option<(usize, usize)>,
    ) -> Result<(), HRESULT> {
        if !is_accessible(dst as usize, PROPVARIANT_BYTES, true) {
            return Err(E_POINTER);
        }
        if let Some((base, len)) = forbidden {
            if spans_overlap(dst as usize, PROPVARIANT_BYTES, base, len) {
                return Err(E_INVALIDARG);
            }
        }
        std::ptr::copy_nonoverlapping(self.as_ptr(), dst, PROPVARIANT_BYTES);
        self.disarmed = true;
        Ok(())
    }
}

impl Drop for OwnedPropVariant {
    fn drop(&mut self) {
        if !self.disarmed && unsafe { self.safe_to_clear() } {
            unsafe {
                let _ = PropVariantClear(self.as_mut_ptr());
            }
        }
    }
}

/// Matches MSVC `_wtoi` (called at retail RVA `0x19da30`): skip leading ASCII
/// whitespace, parse optional sign + decimal digits, wrap to `i32` then `u32`.
fn parse_wtoi(units_z: &[u16]) -> u32 {
    let mut idx = 0usize;
    while idx < units_z.len() {
        let c = units_z[idx];
        if matches!(c, 0x09..=0x0d | 0x20) {
            idx += 1;
        } else {
            break;
        }
    }
    let mut neg = false;
    if idx < units_z.len() {
        if units_z[idx] == b'-' as u16 {
            neg = true;
            idx += 1;
        } else if units_z[idx] == b'+' as u16 {
            idx += 1;
        }
    }
    let mut acc: i32 = 0;
    while idx < units_z.len() {
        let c = units_z[idx];
        if (b'0' as u16..=b'9' as u16).contains(&c) {
            acc = acc.wrapping_mul(10).wrapping_add((c - b'0' as u16) as i32);
            idx += 1;
        } else {
            break;
        }
    }
    if neg {
        acc.wrapping_neg() as u32
    } else {
        acc as u32
    }
}

unsafe fn create_memory_store() -> Result<GuardedComPtr, HRESULT> {
    let mut raw: *mut c_void = null_mut();
    let iid = IID_IPROPERTY_STORE.to_bytes();
    let hr = PSCreateMemoryPropertyStore(iid.as_ptr(), &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    GuardedComPtr::from_raw_checked(raw, &[0, 1, 2, 3, 4, 5, 6, 7], E_OUTOFMEMORY)
}

/// Matches `wil::PropertyStoreHelperBase<IPropertyStore>::GetString` (retail RVA `0x254f4`).
unsafe fn property_store_get_string(
    store: &GuardedComPtr,
    key: RawPropertyKey,
) -> Result<Vec<u16>, HRESULT> {
    let mut pv = OwnedPropVariant::empty();
    let hr = call_com_hr(
        store.as_ptr(),
        5,
        &[std::ptr::from_ref(&key) as u64, pv.as_mut_ptr() as u64],
    );
    if hr < 0 {
        return Err(hr);
    }
    let vt = pv.vt();
    if vt == VT_EMPTY {
        return Err(HRESULT_ERROR_NOT_FOUND);
    }
    if vt != VT_LPWSTR {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let str_ptr = pv.raw[1] as *const u16;
    if str_ptr.is_null() {
        return Err(DISP_E_TYPEMISMATCH);
    }
    read_wide_z_bounded(str_ptr, MAX_WIDE_UNITS).ok_or(E_INVALIDARG)
}

/// Reads a property from `store`, coerces to `VT_VECTOR | VT_LPWSTR` via
/// `PropVariantChangeType` when needed (matching `wil::PropVariant::ChangeType`
/// at retail RVA `0x19df2c`), and extracts element `index` (returning `E_BOUNDS`
/// when out of range).
unsafe fn property_store_get_string_vector_elem(
    store: &GuardedComPtr,
    key: RawPropertyKey,
    index: u32,
) -> Result<Vec<u16>, HRESULT> {
    let mut pv = OwnedPropVariant::empty();
    let hr = call_com_hr(
        store.as_ptr(),
        5,
        &[std::ptr::from_ref(&key) as u64, pv.as_mut_ptr() as u64],
    );
    if hr < 0 {
        return Err(hr);
    }
    let mut coerced = OwnedPropVariant::empty();
    let active = if pv.vt() == VT_VECTOR_LPWSTR {
        &pv
    } else {
        if pv.vt() == VT_LPWSTR {
            let str_ptr = pv.raw[1] as *const u16;
            if read_wide_z_bounded(str_ptr, MAX_WIDE_UNITS).is_none() {
                return Err(E_INVALIDARG);
            }
        }
        let hr_ct = PropVariantChangeType(coerced.as_mut_ptr(), pv.as_ptr(), 0, VT_VECTOR_LPWSTR);
        if hr_ct < 0 {
            return Err(hr_ct);
        }
        &coerced
    };
    let count = (active.raw[1] & 0xFFFF_FFFF) as u32;
    let elems = active.raw[2] as usize;
    if index >= count {
        return Err(E_BOUNDS);
    }
    if elems == 0 {
        return Err(E_INVALIDARG);
    }
    let byte_off = (index as usize)
        .checked_mul(size_of::<*const u16>())
        .ok_or(E_INVALIDARG)?;
    let slot_addr = elems.checked_add(byte_off).ok_or(E_INVALIDARG)?;
    if !is_accessible(slot_addr, size_of::<*const u16>(), false) {
        return Err(E_INVALIDARG);
    }
    let elem_ptr = (slot_addr as *const *const u16).read_unaligned();
    read_wide_z_bounded(elem_ptr, MAX_WIDE_UNITS).ok_or(E_INVALIDARG)
}

unsafe fn co_create_sync_root_manager(required_slots: &[usize]) -> Result<GuardedComPtr, HRESULT> {
    let mut raw: *mut c_void = null_mut();
    let clsid = CLSID_SYNC_ROOT_MANAGER.to_bytes();
    let iid = IID_ISYNC_ROOT_MANAGER.to_bytes();
    let hr = CoCreateInstance(
        clsid.as_ptr(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        iid.as_ptr(),
        &mut raw,
    );
    if hr < 0 {
        return Err(hr);
    }
    GuardedComPtr::from_raw_checked(raw, required_slots, E_NOINTERFACE)
}

// ---------------------------------------------------------------------------
// CustomStatePropertyDescription (IPropertyDescription + IPropertyDescription2)
// ---------------------------------------------------------------------------

const CSPD_IFACE_COUNT: usize = 1;
const CSPD_HEADER_BYTES: usize = CSPD_IFACE_COUNT * size_of::<usize>();

/// Guest-visible memory holds ONLY the single vtable pointer; refcount and
/// immutable fields live exclusively inside the bounded `LIVE_CSPD` registry.
struct CustomStatePropertyDescObj {
    header: Box<UnsafeCell<[usize; CSPD_IFACE_COUNT]>>,
    state_id: u32,
    provider_id_z: Vec<u16>,
    display_value_z: Option<Vec<u16>>,
    icon_ref_z: Option<Vec<u16>>,
}

unsafe impl Send for CustomStatePropertyDescObj {}
unsafe impl Sync for CustomStatePropertyDescObj {}

impl CustomStatePropertyDescObj {
    #[inline]
    fn base_addr(&self) -> usize {
        self.header.get() as usize
    }

    #[inline]
    fn as_iface_ptr(&self) -> *mut c_void {
        self.header.get().cast()
    }
}

type CspdTable = HashMap<usize, (u32, Arc<CustomStatePropertyDescObj>)>;
static LIVE_CSPD: LazyLock<Mutex<CspdTable>> = LazyLock::new(Default::default);

static CSPD_VTBL: OnceLock<[usize; 25]> = OnceLock::new();

fn cspd_vtbl() -> *const usize {
    register_vtable_once(&CSPD_VTBL, || {
        [
            cspd_qi as *const () as usize,                         // 0: QueryInterface
            cspd_add_ref as *const () as usize,                    // 1: AddRef
            cspd_release as *const () as usize,                    // 2: Release
            cspd_get_property_key as *const () as usize,           // 3: GetPropertyKey
            cspd_not_impl as *const () as usize,                   // 4: GetCanonicalName
            cspd_get_property_type as *const () as usize,          // 5: GetPropertyType
            cspd_get_display_name as *const () as usize,           // 6: GetDisplayName
            cspd_not_impl as *const () as usize,                   // 7: GetEditInvitation
            cspd_not_impl as *const () as usize,                   // 8: GetTypeFlags
            cspd_not_impl as *const () as usize,                   // 9: GetViewFlags
            cspd_get_default_column_width as *const () as usize,   // 10: GetDefaultColumnWidth
            cspd_get_display_type as *const () as usize,           // 11: GetDisplayType
            cspd_get_column_state as *const () as usize,           // 12: GetColumnState
            cspd_not_impl as *const () as usize,                   // 13: GetGroupingRange
            cspd_not_impl as *const () as usize,                   // 14: GetRelativeDescriptionType
            cspd_not_impl as *const () as usize,                   // 15: GetRelativeDescription
            cspd_not_impl as *const () as usize,                   // 16: GetSortDescription
            cspd_not_impl as *const () as usize,                   // 17: GetSortDescriptionLabel
            cspd_not_impl as *const () as usize,                   // 18: GetAggregationType
            cspd_not_impl as *const () as usize,                   // 19: GetConditionType
            cspd_not_impl as *const () as usize,                   // 20: GetEnumTypeList
            cspd_not_impl as *const () as usize,                   // 21: CoerceToCanonicalValue
            cspd_format_for_display as *const () as usize,         // 22: FormatForDisplay
            cspd_not_impl as *const () as usize,                   // 23: IsValueCanonical
            cspd_get_image_ref_for_value as *const () as usize,    // 24: GetImageReferenceForValue
        ]
    })
}

fn pin_cspd(this: *mut c_void) -> Option<Arc<CustomStatePropertyDescObj>> {
    if this.is_null() {
        return None;
    }
    let table = LIVE_CSPD.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&(this as usize))?.1))
}

fn create_and_register_cspd(
    state_id: u32,
    provider_id_z: Vec<u16>,
    display_value_z: Option<Vec<u16>>,
    icon_ref_z: Option<Vec<u16>>,
) -> Result<(*mut c_void, Arc<CustomStatePropertyDescObj>), HRESULT> {
    let obj = Arc::new(CustomStatePropertyDescObj {
        header: Box::new(UnsafeCell::new([cspd_vtbl() as usize])),
        state_id,
        provider_id_z,
        display_value_z,
        icon_ref_z,
    });
    let base = obj.base_addr();
    {
        let mut table = LIVE_CSPD.lock().unwrap_or_else(|e| e.into_inner());
        if table.len() >= MAX_LIVE_OBJECTS {
            return Err(E_OUTOFMEMORY);
        }
        table.insert(base, (1, Arc::clone(&obj)));
    }
    Ok((base as *mut c_void, obj))
}

unsafe extern "win64" fn cspd_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    if !riid.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            riid as usize,
            size_of::<Guid>(),
        )
    {
        return E_INVALIDARG;
    }
    let pinned = pin_cspd(this);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            obj.base_addr(),
            CSPD_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    ppv.write_unaligned(null_mut());
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IPROPERTY_DESCRIPTION || iid == IID_IPROPERTY_DESCRIPTION2
    {
        let added = {
            let mut table = LIVE_CSPD.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((refs, _)) = table.get_mut(&obj.base_addr()) {
                *refs = refs.saturating_add(1);
                true
            } else {
                false
            }
        };
        if !added {
            return E_INVALIDARG;
        }
        if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
            cspd_release(obj.as_iface_ptr());
            return E_POINTER;
        }
        ppv.write_unaligned(obj.as_iface_ptr());
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn cspd_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut table = LIVE_CSPD.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

unsafe extern "win64" fn cspd_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let retired = {
        let mut table = LIVE_CSPD.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&(this as usize)) else {
            return 0;
        };
        if *refs > 1 {
            *refs -= 1;
            return *refs;
        }
        table.remove(&(this as usize)).map(|(_, obj)| obj)
    };
    drop(retired);
    0
}

unsafe extern "win64" fn cspd_not_impl(this: *mut c_void) -> HRESULT {
    if pin_cspd(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

/// `CustomStatePropertyDescription::GetPropertyKey` (retail RVA `0x3113c0`).
unsafe extern "win64" fn cspd_get_property_key(
    this: *mut c_void,
    pkey: *mut RawPropertyKey,
) -> HRESULT {
    if !is_accessible(pkey as usize, size_of::<RawPropertyKey>(), true) {
        return E_POINTER;
    }
    let Some(obj) = pin_cspd(this) else {
        return E_INVALIDARG;
    };
    if spans_overlap(
        pkey as usize,
        size_of::<RawPropertyKey>(),
        obj.base_addr(),
        CSPD_HEADER_BYTES,
    ) {
        return E_INVALIDARG;
    }
    pkey.write_unaligned(RawPropertyKey::new(
        FMTID_STORAGE_PROVIDER_CUSTOM_STATE,
        obj.state_id,
    ));
    S_OK
}

/// `CustomStatePropertyDescription::GetPropertyType` (retail RVA `0x511290`).
unsafe extern "win64" fn cspd_get_property_type(this: *mut c_void, pvartype: *mut u16) -> HRESULT {
    if !is_accessible(pvartype as usize, size_of::<u16>(), true) {
        return E_POINTER;
    }
    let Some(obj) = pin_cspd(this) else {
        return E_INVALIDARG;
    };
    if spans_overlap(
        pvartype as usize,
        size_of::<u16>(),
        obj.base_addr(),
        CSPD_HEADER_BYTES,
    ) {
        return E_INVALIDARG;
    }
    pvartype.write_unaligned(VT_LPWSTR);
    S_OK
}

/// `CustomStatePropertyDescription::GetDisplayName` (retail RVA `0x511120`).
///
/// Activates `CLSID_SyncRootManager` (`ISyncRootManager`), invokes slot 3
/// (`GetStorageProviderInfo(providerId, &info)`), then `IStorageProviderInfo`
/// slot 24 (`0xc0`, `GetCustomStateDisplayName(stateId, ppszName)`).
unsafe extern "win64" fn cspd_get_display_name(
    this: *mut c_void,
    ppsz_name: *mut LPWSTR,
) -> HRESULT {
    if !is_accessible(ppsz_name as usize, size_of::<LPWSTR>(), true) {
        return E_POINTER;
    }
    let pinned = pin_cspd(this);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            ppsz_name as usize,
            size_of::<LPWSTR>(),
            obj.base_addr(),
            CSPD_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    ppsz_name.write_unaligned(null_mut());
    // `obj` (Arc pin) keeps `this` and its data alive across external callbacks
    // even if a guest re-entrantly calls final `Release`.
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };

    let out_guard = {
        let mgr = match co_create_sync_root_manager(&[3]) {
            Ok(m) => m,
            Err(hr) => return hr,
        };
        let mut raw_info: *mut c_void = null_mut();
        let hr_info = call_com_hr(
            mgr.as_ptr(),
            3,
            &[
                obj.provider_id_z.as_ptr() as u64,
                (&raw mut raw_info) as u64,
            ],
        );
        if hr_info < 0 {
            return hr_info;
        }
        let info = match GuardedComPtr::from_raw_checked(raw_info, &[0, 1, 2, 24], E_FAIL) {
            Ok(i) => i,
            Err(hr) => return hr,
        };
        let mut out_str: LPWSTR = null_mut();
        let hr_name = call_com_hr(
            info.as_ptr(),
            24,
            &[obj.state_id as u64, (&raw mut out_str) as u64],
        );
        // Complete all guest Release callbacks BEFORE revalidating `ppsz_name`.
        drop(info);
        drop(mgr);
        if hr_name < 0 {
            return hr_name;
        }
        CoTaskStrGuard(out_str)
    };

    if !is_accessible(ppsz_name as usize, size_of::<LPWSTR>(), true) {
        return E_POINTER;
    }
    if spans_overlap(
        ppsz_name as usize,
        size_of::<LPWSTR>(),
        obj.base_addr(),
        CSPD_HEADER_BYTES,
    ) {
        return E_INVALIDARG;
    }
    if !out_guard.as_ptr().is_null()
        && spans_overlap(
            ppsz_name as usize,
            size_of::<LPWSTR>(),
            out_guard.as_ptr() as usize,
            size_of::<u16>(),
        )
    {
        return E_INVALIDARG;
    }
    ppsz_name.write_unaligned(out_guard.into_raw());
    S_OK
}

/// `CustomStatePropertyDescription::GetDefaultColumnWidth` (retail RVA `0x511100`).
unsafe extern "win64" fn cspd_get_default_column_width(
    this: *mut c_void,
    pcx_chars: *mut u32,
) -> HRESULT {
    if !is_accessible(pcx_chars as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    let Some(obj) = pin_cspd(this) else {
        return E_INVALIDARG;
    };
    if spans_overlap(
        pcx_chars as usize,
        size_of::<u32>(),
        obj.base_addr(),
        CSPD_HEADER_BYTES,
    ) {
        return E_INVALIDARG;
    }
    pcx_chars.write_unaligned(CUSTOM_STATE_COLUMN_WIDTH);
    S_OK
}

/// `CustomStatePropertyDescription::GetDisplayType` (retail RVA `0x335f10`).
unsafe extern "win64" fn cspd_get_display_type(
    this: *mut c_void,
    pdisplaytype: *mut u32,
) -> HRESULT {
    if !is_accessible(pdisplaytype as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    let Some(obj) = pin_cspd(this) else {
        return E_INVALIDARG;
    };
    if spans_overlap(
        pdisplaytype as usize,
        size_of::<u32>(),
        obj.base_addr(),
        CSPD_HEADER_BYTES,
    ) {
        return E_INVALIDARG;
    }
    pdisplaytype.write_unaligned(PDDT_STRING);
    S_OK
}

/// `CustomStatePropertyDescription::GetColumnState` (retail RVA `0x3417f0`).
unsafe extern "win64" fn cspd_get_column_state(this: *mut c_void, pcs_flags: *mut u32) -> HRESULT {
    if !is_accessible(pcs_flags as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    let Some(obj) = pin_cspd(this) else {
        return E_INVALIDARG;
    };
    if spans_overlap(
        pcs_flags as usize,
        size_of::<u32>(),
        obj.base_addr(),
        CSPD_HEADER_BYTES,
    ) {
        return E_INVALIDARG;
    }
    pcs_flags.write_unaligned(SHCOLSTATE_TYPE_STR);
    S_OK
}

/// `CustomStatePropertyDescription::FormatForDisplay` (retail RVA `0x2f7cd0`).
unsafe extern "win64" fn cspd_format_for_display(
    this: *mut c_void,
    propvar: *const u8,
    _pdf_flags: u32,
    ppsz_display: *mut LPWSTR,
) -> HRESULT {
    if !is_accessible(ppsz_display as usize, size_of::<LPWSTR>(), true) {
        return E_POINTER;
    }
    if !propvar.is_null()
        && spans_overlap(
            ppsz_display as usize,
            size_of::<LPWSTR>(),
            propvar as usize,
            PROPVARIANT_BYTES,
        )
    {
        return E_INVALIDARG;
    }
    let pinned = pin_cspd(this);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            ppsz_display as usize,
            size_of::<LPWSTR>(),
            obj.base_addr(),
            CSPD_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    ppsz_display.write_unaligned(null_mut());
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    let Some(ref text) = obj.display_value_z else {
        return E_UNEXPECTED;
    };
    let out_guard = match alloc_cotask_wide_z(text) {
        Ok(ptr) => CoTaskStrGuard(ptr),
        Err(hr) => return hr,
    };
    let text_bytes = text.len().saturating_mul(size_of::<u16>());
    if !is_accessible(ppsz_display as usize, size_of::<LPWSTR>(), true) {
        return E_POINTER;
    }
    if spans_overlap(
        ppsz_display as usize,
        size_of::<LPWSTR>(),
        out_guard.as_ptr() as usize,
        text_bytes,
    ) {
        return E_INVALIDARG;
    }
    ppsz_display.write_unaligned(out_guard.into_raw());
    S_OK
}

/// `CustomStatePropertyDescription::GetImageReferenceForValue` (retail RVA `0x301690`).
unsafe extern "win64" fn cspd_get_image_ref_for_value(
    this: *mut c_void,
    propvar: *const u8,
    ppsz_image_res: *mut LPWSTR,
) -> HRESULT {
    if !is_accessible(ppsz_image_res as usize, size_of::<LPWSTR>(), true) {
        return E_POINTER;
    }
    if !propvar.is_null()
        && spans_overlap(
            ppsz_image_res as usize,
            size_of::<LPWSTR>(),
            propvar as usize,
            PROPVARIANT_BYTES,
        )
    {
        return E_INVALIDARG;
    }
    let pinned = pin_cspd(this);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            ppsz_image_res as usize,
            size_of::<LPWSTR>(),
            obj.base_addr(),
            CSPD_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    ppsz_image_res.write_unaligned(null_mut());
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    let Some(ref icon_ref) = obj.icon_ref_z else {
        return E_UNEXPECTED;
    };
    let out_guard = match alloc_cotask_wide_z(icon_ref) {
        Ok(ptr) => CoTaskStrGuard(ptr),
        Err(hr) => return hr,
    };
    let ref_bytes = icon_ref.len().saturating_mul(size_of::<u16>());
    if !is_accessible(ppsz_image_res as usize, size_of::<LPWSTR>(), true) {
        return E_POINTER;
    }
    if spans_overlap(
        ppsz_image_res as usize,
        size_of::<LPWSTR>(),
        out_guard.as_ptr() as usize,
        ref_bytes,
    ) {
        return E_INVALIDARG;
    }
    ppsz_image_res.write_unaligned(out_guard.into_raw());
    S_OK
}

unsafe fn finalize_cspd(
    state_id: u32,
    provider_id_z: Vec<u16>,
    display_value_z: Option<Vec<u16>>,
    icon_ref_z: Option<Vec<u16>>,
    iid: Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iid != IID_IUnknown && iid != IID_IPROPERTY_DESCRIPTION && iid != IID_IPROPERTY_DESCRIPTION2
    {
        return E_NOINTERFACE;
    }
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    let (raw, obj) = match create_and_register_cspd(
        state_id,
        provider_id_z,
        display_value_z,
        icon_ref_z,
    ) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if spans_overlap(
        ppv as usize,
        size_of::<*mut c_void>(),
        obj.base_addr(),
        CSPD_HEADER_BYTES,
    ) {
        cspd_release(raw);
        return E_INVALIDARG;
    }
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        cspd_release(raw);
        return E_POINTER;
    }
    ppv.write_unaligned(raw);
    S_OK
}

/// `windows.storage.dll!CustomStatePropertyDescription_CreateWithItemPropertyStore`
/// (retail Win11 `#164`, RVA `0x19dd70`).
///
/// ```c
/// HRESULT CustomStatePropertyDescription_CreateWithItemPropertyStore(
///     IPropertyStore *itemPropertyStore,
///     UINT index,
///     REFIID riid,
///     void **ppv);
/// ```
pub unsafe extern "win64" fn CustomStatePropertyDescription_CreateWithItemPropertyStore(
    item_property_store: *mut c_void,
    index: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    if !riid.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            riid as usize,
            size_of::<Guid>(),
        )
    {
        return E_INVALIDARG;
    }
    if !item_property_store.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            item_property_store as usize,
            size_of::<usize>(),
        )
    {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid_checked(riid) else {
        ppv.write_unaligned(null_mut());
        return E_POINTER;
    };
    ppv.write_unaligned(null_mut());

    let store = match GuardedComPtr::retain(item_property_store, &[5]) {
        Ok(s) => s,
        Err(_) => return E_INVALIDARG,
    };

    let provider_id_z =
        match property_store_get_string(&store, PKEY_STORAGE_PROVIDER_FULLY_QUALIFIED_ID) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
    let state_text_z =
        match property_store_get_string_vector_elem(&store, PKEY_ITEM_CUSTOM_STATE_STATE_LIST, index)
        {
            Ok(v) => v,
            Err(hr) => return hr,
        };
    let state_id = parse_wtoi(&state_text_z);

    let value_raw_z =
        match property_store_get_string_vector_elem(&store, PKEY_ITEM_CUSTOM_STATE_VALUES, index) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
    let mut loaded_buf = [0u16; INDIRECT_BUF_LEN];
    let hr_load = SHLoadIndirectString(
        value_raw_z.as_ptr(),
        loaded_buf.as_mut_ptr(),
        INDIRECT_BUF_LEN as u32,
        null_mut(),
    );
    if hr_load < 0 {
        return hr_load;
    }
    let loaded_len = loaded_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(INDIRECT_BUF_LEN - 1);
    let mut display_value_z = Vec::with_capacity(loaded_len + 1);
    display_value_z.extend_from_slice(&loaded_buf[..loaded_len]);
    display_value_z.push(0);

    let icon_ref_z = match property_store_get_string_vector_elem(
        &store,
        PKEY_ITEM_CUSTOM_STATE_ICON_REFERENCES,
        index,
    ) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    // Release guest store BEFORE revalidating `ppv` and publishing the new object.
    drop(store);
    finalize_cspd(
        state_id,
        provider_id_z,
        Some(display_value_z),
        Some(icon_ref_z),
        iid,
        ppv,
    )
}

/// `windows.storage.dll!CustomStatePropertyDescription_CreateWithStateIdentifier`
/// (retail Win11 `#165`, RVA `0x5112d0`).
///
/// ```c
/// HRESULT CustomStatePropertyDescription_CreateWithStateIdentifier(
///     PCWSTR providerId,
///     UINT stateId,
///     REFIID riid,
///     void **ppv);
/// ```
pub unsafe extern "win64" fn CustomStatePropertyDescription_CreateWithStateIdentifier(
    provider_id: LPCWSTR,
    state_id: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    if !riid.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            riid as usize,
            size_of::<Guid>(),
        )
    {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid_checked(riid) else {
        ppv.write_unaligned(null_mut());
        return E_POINTER;
    };
    let Some(provider_id_z) = read_wide_z_bounded(provider_id, MAX_WIDE_UNITS) else {
        ppv.write_unaligned(null_mut());
        return E_INVALIDARG;
    };
    let prov_bytes = provider_id_z.len().saturating_mul(size_of::<u16>());
    if spans_overlap(
        ppv as usize,
        size_of::<*mut c_void>(),
        provider_id as usize,
        prov_bytes,
    ) {
        return E_INVALIDARG;
    }
    ppv.write_unaligned(null_mut());
    finalize_cspd(state_id, provider_id_z, None, None, iid, ppv)
}

// ---------------------------------------------------------------------------
// StorageProviderPropertyStore (Wine & Win11 #947, RVA 0x510e30)
// Implements IPropertyStore, IInitializeWithFile,
// IInitializeWithFileAndPropertyKeys, IMarshal, and IAgileObject.
// ---------------------------------------------------------------------------

const SPPS_IFACE_COUNT: usize = 3;
const SPPS_IDX_STORE: usize = 0;
const SPPS_IDX_INIT_FILE: usize = 1;
const SPPS_IDX_INIT_KEYS: usize = 2;
const SPPS_HEADER_BYTES: usize = SPPS_IFACE_COUNT * size_of::<usize>();

struct SppsState {
    file_path_z: Option<Vec<u16>>,
    grf_mode: u32,
    cache: Option<Arc<GuardedComPtr>>,
    agile_handler: Option<Arc<GuardedComPtr>>,
    ftm: Option<Arc<GuardedComPtr>>,
    init_epoch: u64,
    retired: bool,
}

struct SppsInitSnapshot {
    file_path_z: Option<Vec<u16>>,
    grf_mode: u32,
    cache: Option<Arc<GuardedComPtr>>,
    agile_handler: Option<Arc<GuardedComPtr>>,
}

/// Guest-visible memory holds ONLY the 3 interface vtable pointers
/// `[IPropertyStore, IInitializeWithFile, IInitializeWithFileAndPropertyKeys]`;
/// refcount and mutable state live exclusively in bounded `LIVE_SPPS`.
struct SppsObj {
    header: Box<UnsafeCell<[usize; SPPS_IFACE_COUNT]>>,
    state: Mutex<SppsState>,
}

unsafe impl Send for SppsObj {}
unsafe impl Sync for SppsObj {}

impl SppsObj {
    #[inline]
    fn base_addr(&self) -> usize {
        self.header.get() as usize
    }

    #[inline]
    fn iface_ptr(&self, idx: usize) -> *mut c_void {
        (self.base_addr() + idx * size_of::<usize>()) as *mut c_void
    }
}

impl Drop for SppsObj {
    fn drop(&mut self) {
        let (ftm, agile, cache) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.retired = true;
            (st.ftm.take(), st.agile_handler.take(), st.cache.take())
        };
        // Release all owned COM pointers strictly outside every lock.
        drop(ftm);
        drop(agile);
        drop(cache);
    }
}

type SppsTable = HashMap<usize, (u32, Arc<SppsObj>)>;
static LIVE_SPPS: LazyLock<Mutex<SppsTable>> = LazyLock::new(Default::default);

static SPPS_STORE_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static SPPS_INIT_FILE_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static SPPS_INIT_KEYS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn spps_store_vtbl() -> *const usize {
    register_vtable_once(&SPPS_STORE_VTBL, || {
        [
            spps_store_qi as *const () as usize,
            spps_store_add_ref as *const () as usize,
            spps_store_release as *const () as usize,
            spps_get_count as *const () as usize,
            spps_get_at as *const () as usize,
            spps_get_value as *const () as usize,
            spps_set_value as *const () as usize,
            spps_commit as *const () as usize,
        ]
    })
}

fn spps_init_file_vtbl() -> *const usize {
    register_vtable_once(&SPPS_INIT_FILE_VTBL, || {
        [
            spps_init_file_qi as *const () as usize,
            spps_init_file_add_ref as *const () as usize,
            spps_init_file_release as *const () as usize,
            spps_initialize as *const () as usize,
        ]
    })
}

fn spps_init_keys_vtbl() -> *const usize {
    register_vtable_once(&SPPS_INIT_KEYS_VTBL, || {
        [
            spps_init_keys_qi as *const () as usize,
            spps_init_keys_add_ref as *const () as usize,
            spps_init_keys_release as *const () as usize,
            spps_initialize_with_property_keys as *const () as usize,
        ]
    })
}

fn pin_spps_at(p: *mut c_void, slot: usize) -> Option<Arc<SppsObj>> {
    if p.is_null() {
        return None;
    }
    let base = (p as usize).checked_sub(slot * size_of::<usize>())?;
    let table = LIVE_SPPS.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&base)?.1))
}

fn spps_add_ref_at(p: *mut c_void, slot: usize) -> u32 {
    if p.is_null() {
        return 0;
    }
    let Some(base) = (p as usize).checked_sub(slot * size_of::<usize>()) else {
        return 0;
    };
    let mut table = LIVE_SPPS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&base) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

fn spps_release_at(p: *mut c_void, slot: usize) -> u32 {
    if p.is_null() {
        return 0;
    }
    let Some(base) = (p as usize).checked_sub(slot * size_of::<usize>()) else {
        return 0;
    };
    let retired = {
        let mut table = LIVE_SPPS.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&base) else {
            return 0;
        };
        if *refs > 1 {
            *refs -= 1;
            return *refs;
        }
        table.remove(&base).map(|(_, obj)| obj)
    };
    if let Some(obj) = retired {
        {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            st.retired = true;
        }
        // Drop strictly outside BOTH `LIVE_SPPS` and `obj.state` locks.
        drop(obj);
    }
    0
}

/// Temporary COM refcount pin used only across internal host FTM `QueryInterface`
/// so `FtmObj`'s `AddRef(outer)` cannot race with concurrent retirement.
struct SppsComPin {
    base: usize,
    obj: Arc<SppsObj>,
}

impl SppsComPin {
    fn acquire_at(p: *mut c_void, slot: usize) -> Option<Self> {
        if p.is_null() {
            return None;
        }
        let base = (p as usize).checked_sub(slot * size_of::<usize>())?;
        let mut table = LIVE_SPPS.lock().unwrap_or_else(|e| e.into_inner());
        let (refs, obj) = table.get_mut(&base)?;
        *refs = refs.saturating_add(1);
        Some(Self {
            base,
            obj: Arc::clone(obj),
        })
    }
}

impl Drop for SppsComPin {
    fn drop(&mut self) {
        spps_release_at(self.base as *mut c_void, SPPS_IDX_STORE);
    }
}

unsafe fn spps_get_or_create_ftm(obj: &SppsObj) -> Result<Arc<GuardedComPtr>, HRESULT> {
    {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.retired {
            return Err(E_INVALIDARG);
        }
        if let Some(ref ftm) = st.ftm {
            return Ok(Arc::clone(ftm));
        }
    }
    let mut raw_ftm: *mut c_void = null_mut();
    let hr = CoCreateFreeThreadedMarshaler(obj.iface_ptr(SPPS_IDX_STORE), &mut raw_ftm);
    if hr < 0 {
        return Err(hr);
    }
    let candidate = Arc::new(GuardedComPtr::from_raw_checked(
        raw_ftm,
        &[0, 1, 2],
        E_OUTOFMEMORY,
    )?);
    let (chosen, discarded) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.retired {
            (Err(E_INVALIDARG), Some(candidate))
        } else if let Some(ref existing) = st.ftm {
            (Ok(Arc::clone(existing)), Some(candidate))
        } else {
            st.ftm = Some(Arc::clone(&candidate));
            (Ok(candidate), None)
        }
    };
    drop(discarded);
    chosen
}

unsafe fn spps_qi_at(
    this: *mut c_void,
    slot: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    if !riid.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            riid as usize,
            size_of::<Guid>(),
        )
    {
        return E_INVALIDARG;
    }
    let pinned = pin_spps_at(this, slot);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            obj.base_addr(),
            SPPS_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    ppv.write_unaligned(null_mut());
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };

    let direct_slot = if iid == IID_IUnknown || iid == IID_IPROPERTY_STORE {
        Some(SPPS_IDX_STORE)
    } else if iid == IID_IINITIALIZE_WITH_FILE {
        Some(SPPS_IDX_INIT_FILE)
    } else if iid == IID_IINITIALIZE_WITH_FILE_AND_PROPERTY_KEYS {
        Some(SPPS_IDX_INIT_KEYS)
    } else {
        None
    };

    if let Some(target_slot) = direct_slot {
        let added = {
            let mut table = LIVE_SPPS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((refs, _)) = table.get_mut(&obj.base_addr()) {
                *refs = refs.saturating_add(1);
                true
            } else {
                false
            }
        };
        if !added {
            return E_INVALIDARG;
        }
        if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
            spps_release_at(obj.iface_ptr(SPPS_IDX_STORE), SPPS_IDX_STORE);
            return E_POINTER;
        }
        ppv.write_unaligned(obj.iface_ptr(target_slot));
        return S_OK;
    }

    if iid == IID_IMarshal || iid == IID_IAgileObject {
        let Some(com_pin) = SppsComPin::acquire_at(this, slot) else {
            return E_INVALIDARG;
        };
        let ftm = match spps_get_or_create_ftm(&com_pin.obj) {
            Ok(f) => f,
            Err(hr) => return hr,
        };
        let out_iface = match call_com_qi_checked(ftm.as_ptr(), &iid, &[0, 1, 2]) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        drop(ftm);
        if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
            return E_POINTER;
        }
        if spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            com_pin.obj.base_addr(),
            SPPS_HEADER_BYTES,
        ) || spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            out_iface.as_ptr() as usize,
            size_of::<usize>(),
        ) {
            return E_INVALIDARG;
        }
        ppv.write_unaligned(out_iface.into_raw());
        return S_OK;
    }

    E_NOINTERFACE
}

unsafe extern "win64" fn spps_store_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    spps_qi_at(this, SPPS_IDX_STORE, riid, ppv)
}

unsafe extern "win64" fn spps_store_add_ref(this: *mut c_void) -> u32 {
    spps_add_ref_at(this, SPPS_IDX_STORE)
}

unsafe extern "win64" fn spps_store_release(this: *mut c_void) -> u32 {
    spps_release_at(this, SPPS_IDX_STORE)
}

unsafe extern "win64" fn spps_init_file_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    spps_qi_at(this, SPPS_IDX_INIT_FILE, riid, ppv)
}

unsafe extern "win64" fn spps_init_file_add_ref(this: *mut c_void) -> u32 {
    spps_add_ref_at(this, SPPS_IDX_INIT_FILE)
}

unsafe extern "win64" fn spps_init_file_release(this: *mut c_void) -> u32 {
    spps_release_at(this, SPPS_IDX_INIT_FILE)
}

unsafe extern "win64" fn spps_init_keys_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    spps_qi_at(this, SPPS_IDX_INIT_KEYS, riid, ppv)
}

unsafe extern "win64" fn spps_init_keys_add_ref(this: *mut c_void) -> u32 {
    spps_add_ref_at(this, SPPS_IDX_INIT_KEYS)
}

unsafe extern "win64" fn spps_init_keys_release(this: *mut c_void) -> u32 {
    spps_release_at(this, SPPS_IDX_INIT_KEYS)
}

/// Acquires an `IAgileReference` wrapping `IStorageProviderPropertyHandler`
/// strictly outside all locks. Matches `StorageProviderPropertyStore::EnsureStorageProviderPropertyHandler`
/// (retail RVA `0x50f494`).
unsafe fn create_property_handler(path_z: &[u16]) -> Result<Arc<GuardedComPtr>, HRESULT> {
    let mgr = co_create_sync_root_manager(&[6])?;

    // ISyncRootManager::GetStorageProviderHandlerFromPath (vtable slot 6, offset 0x30).
    let mut raw_handler: *mut c_void = null_mut();
    let iid_handler = IID_ISTORAGE_PROVIDER_HANDLER.to_bytes();
    let hr_handler = call_com_hr(
        mgr.as_ptr(),
        6,
        &[
            path_z.as_ptr() as u64,
            iid_handler.as_ptr() as u64,
            (&raw mut raw_handler) as u64,
        ],
    );
    if hr_handler < 0 {
        return Err(hr_handler);
    }
    let handler = GuardedComPtr::from_raw_checked(raw_handler, &[0, 1, 2, 3], E_NOINTERFACE)?;

    // IStorageProviderHandler::GetPropertyHandlerFromPath (vtable slot 3, offset 0x18).
    let mut raw_prop_handler: *mut c_void = null_mut();
    let hr_ph = call_com_hr(
        handler.as_ptr(),
        3,
        &[path_z.as_ptr() as u64, (&raw mut raw_prop_handler) as u64],
    );
    if hr_ph < 0 {
        return Err(hr_ph);
    }
    let prop_handler =
        GuardedComPtr::from_raw_checked(raw_prop_handler, &[0, 1, 2, 3, 4], E_NOINTERFACE)?;

    // Wrap via RoGetAgileReference(AGILEREFERENCE_DEFAULT, IID_IStorageProviderPropertyHandler, ...).
    let mut raw_agile: *mut c_void = null_mut();
    let iid_ph = IID_ISTORAGE_PROVIDER_PROPERTY_HANDLER.to_bytes();
    let hr_agile = RoGetAgileReference(
        AGILEREFERENCE_DEFAULT,
        iid_ph.as_ptr(),
        prop_handler.as_ptr(),
        &mut raw_agile,
    );
    if hr_agile < 0 {
        return Err(hr_agile);
    }
    let agile = GuardedComPtr::from_raw_checked(raw_agile, &[0, 1, 2, 3], E_OUTOFMEMORY)?;
    drop(prop_handler);
    drop(handler);
    drop(mgr);
    Ok(Arc::new(agile))
}

unsafe fn resolve_property_handler(agile: &GuardedComPtr) -> Result<GuardedComPtr, HRESULT> {
    let mut raw_ph: *mut c_void = null_mut();
    let iid_ph = IID_ISTORAGE_PROVIDER_PROPERTY_HANDLER.to_bytes();
    // IAgileReference::Resolve is vtable slot 3 (offset 0x18).
    let hr = call_com_hr(
        agile.as_ptr(),
        3,
        &[iid_ph.as_ptr() as u64, (&raw mut raw_ph) as u64],
    );
    if hr < 0 {
        return Err(hr);
    }
    GuardedComPtr::from_raw_checked(raw_ph, &[0, 1, 2, 3, 4], E_NOINTERFACE)
}

/// Matches `StorageProviderPropertyStore::TryRetrieveProperties` (retail RVA `0x510a00` -> `0x5101c0`).
unsafe fn try_retrieve_properties(
    obj: &SppsObj,
    keys: &[RawPropertyKey],
) -> Result<Option<GuardedComPtr>, HRESULT> {
    let agile = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.agile_handler.as_ref() {
            Some(a) => Arc::clone(a),
            None => return Err(E_HANDLE),
        }
    };
    let ph = resolve_property_handler(&agile)?;
    drop(agile);
    let mut raw_store: *mut c_void = null_mut();
    let keys_ptr = if keys.is_empty() {
        null()
    } else {
        keys.as_ptr()
    };
    // IStorageProviderPropertyHandler::RetrieveProperties (vtable slot 3, offset 0x18).
    let hr = call_com_hr(
        ph.as_ptr(),
        3,
        &[
            keys_ptr as u64,
            keys.len() as u32 as u64,
            (&raw mut raw_store) as u64,
        ],
    );
    drop(ph);
    if hr < 0 {
        return Err(hr);
    }
    if raw_store.is_null() {
        return Ok(None);
    }
    let store = GuardedComPtr::from_raw_checked(raw_store, &[0, 1, 2, 5], E_NOINTERFACE)?;
    Ok(Some(store))
}

unsafe fn copy_selected_properties(
    src: &GuardedComPtr,
    dst: &GuardedComPtr,
    keys: &[RawPropertyKey],
) -> HRESULT {
    for &key in keys {
        let mut pv = OwnedPropVariant::empty();
        let hr_get = call_com_hr(
            src.as_ptr(),
            5,
            &[std::ptr::from_ref(&key) as u64, pv.as_mut_ptr() as u64],
        );
        if hr_get >= 0 && pv.vt() != VT_EMPTY {
            let hr_set = call_com_hr(
                dst.as_ptr(),
                6,
                &[std::ptr::from_ref(&key) as u64, pv.as_ptr() as u64],
            );
            if hr_set < 0 {
                return hr_set;
            }
        }
    }
    S_OK
}

unsafe fn copy_all_properties_bounded(src: &GuardedComPtr, dst: &GuardedComPtr) -> HRESULT {
    let mut count: u32 = 0;
    let hr_cnt = call_com_hr(src.as_ptr(), 3, &[(&raw mut count) as u64]);
    if hr_cnt < 0 {
        return hr_cnt;
    }
    let limit = count.min(MAX_CACHE_KEYS);
    for i in 0..limit {
        let mut key = RawPropertyKey::ZERO;
        let hr_at = call_com_hr(
            src.as_ptr(),
            4,
            &[i as u64, std::ptr::from_mut(&mut key) as u64],
        );
        if hr_at < 0 {
            return hr_at;
        }
        let mut pv = OwnedPropVariant::empty();
        let hr_get = call_com_hr(
            src.as_ptr(),
            5,
            &[std::ptr::from_ref(&key) as u64, pv.as_mut_ptr() as u64],
        );
        if hr_get >= 0 {
            let hr_set = call_com_hr(
                dst.as_ptr(),
                6,
                &[std::ptr::from_ref(&key) as u64, pv.as_ptr() as u64],
            );
            if hr_set < 0 {
                return hr_set;
            }
        }
    }
    S_OK
}

unsafe fn spps_initialize_core(
    obj: &SppsObj,
    path_z: Vec<u16>,
    grf_mode: u32,
) -> Result<(u64, SppsInitSnapshot), HRESULT> {
    let need_handler = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.retired {
            return Err(E_INVALIDARG);
        }
        !(st.agile_handler.is_some() && st.file_path_z.as_deref() == Some(path_z.as_slice()))
    };

    // Acquire external COM dependencies strictly outside the mutex before
    // mutating any state so failures perform a clean zero-mutation rollback.
    let new_agile = if need_handler {
        Some(create_property_handler(&path_z)?)
    } else {
        None
    };
    let new_cache = Arc::new(create_memory_store()?);

    let result = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.retired {
            Err((new_cache, new_agile))
        } else {
            let prev = SppsInitSnapshot {
                file_path_z: st.file_path_z.clone(),
                grf_mode: st.grf_mode,
                cache: st.cache.as_ref().map(Arc::clone),
                agile_handler: st.agile_handler.as_ref().map(Arc::clone),
            };
            st.file_path_z = Some(path_z);
            st.grf_mode = grf_mode & !STGM_CREATE_BIT;
            let old_cache = st.cache.replace(new_cache);
            let old_agile = match new_agile {
                Some(a) => st.agile_handler.replace(a),
                None => None,
            };
            st.init_epoch = st.init_epoch.wrapping_add(1);
            Ok((st.init_epoch, prev, old_cache, old_agile))
        }
    };

    match result {
        Ok((epoch, prev, old_cache, old_agile)) => {
            drop(old_cache);
            drop(old_agile);
            Ok((epoch, prev))
        }
        Err((discard_cache, discard_agile)) => {
            drop(discard_cache);
            drop(discard_agile);
            Err(E_INVALIDARG)
        }
    }
}

fn spps_rollback_init(obj: &SppsObj, epoch: u64, prev: SppsInitSnapshot) {
    let (discard_cache, discard_agile) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.retired && st.init_epoch == epoch {
            st.file_path_z = prev.file_path_z;
            st.grf_mode = prev.grf_mode;
            let old_cache = std::mem::replace(&mut st.cache, prev.cache);
            let old_agile = std::mem::replace(&mut st.agile_handler, prev.agile_handler);
            (old_cache, old_agile)
        } else {
            (prev.cache, prev.agile_handler)
        }
    };
    drop(discard_cache);
    drop(discard_agile);
}

/// `StorageProviderPropertyStore::Initialize` (retail RVA `0x50fb20`).
unsafe extern "win64" fn spps_initialize(
    this: *mut c_void,
    psz_file_path: LPCWSTR,
    grf_mode: u32,
) -> HRESULT {
    let Some(obj) = pin_spps_at(this, SPPS_IDX_INIT_FILE) else {
        return E_INVALIDARG;
    };
    let Some(path_z) = read_wide_z_bounded(psz_file_path, MAX_WIDE_UNITS) else {
        return E_INVALIDARG;
    };
    match spps_initialize_core(&obj, path_z, grf_mode) {
        Ok((_, prev)) => {
            drop(prev);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// `StorageProviderPropertyStore::InitializeFileWithPropertyKeys` (retail RVA `0x50fc80`).
unsafe extern "win64" fn spps_initialize_with_property_keys(
    this: *mut c_void,
    psz_file_path: LPCWSTR,
    grf_mode: u32,
    rg_keys: *const RawPropertyKey,
    c_keys: u32,
) -> HRESULT {
    let Some(obj) = pin_spps_at(this, SPPS_IDX_INIT_KEYS) else {
        return E_INVALIDARG;
    };
    let count = c_keys as usize;
    if count > MAX_PROP_KEYS {
        return E_INVALIDARG;
    }
    let mut keys = Vec::with_capacity(count);
    if count > 0 {
        let Some(bytes) = count.checked_mul(size_of::<RawPropertyKey>()) else {
            return E_INVALIDARG;
        };
        if !is_accessible(rg_keys as usize, bytes, false) {
            return E_INVALIDARG;
        }
        let base = rg_keys as usize;
        for i in 0..count {
            let elem = (base + i * size_of::<RawPropertyKey>()) as *const RawPropertyKey;
            keys.push(elem.read_unaligned());
        }
    }
    let Some(path_z) = read_wide_z_bounded(psz_file_path, MAX_WIDE_UNITS) else {
        return E_INVALIDARG;
    };

    let (epoch, prev) = match spps_initialize_core(&obj, path_z, grf_mode) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let retrieved = match try_retrieve_properties(&obj, &keys) {
        Ok(opt) => opt,
        Err(hr) => {
            spps_rollback_init(&obj, epoch, prev);
            return hr;
        }
    };
    if let Some(src) = retrieved {
        let (retired, cache) = {
            let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.retired, st.cache.as_ref().map(Arc::clone))
        };
        if !retired {
            let Some(dst) = cache else {
                drop(src);
                spps_rollback_init(&obj, epoch, prev);
                return E_UNEXPECTED;
            };
            let hr_copy = copy_selected_properties(&src, &dst, &keys);
            drop(dst);
            drop(src);
            if hr_copy < 0 {
                spps_rollback_init(&obj, epoch, prev);
                return hr_copy;
            }
        } else {
            drop(cache);
            drop(src);
        }
    }
    drop(prev);
    S_OK
}

/// `StorageProviderPropertyStore::GetCount` (retail RVA `0x50f700`).
unsafe extern "win64" fn spps_get_count(this: *mut c_void, pc_props: *mut u32) -> HRESULT {
    if !is_accessible(pc_props as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    let pinned = pin_spps_at(this, SPPS_IDX_STORE);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            pc_props as usize,
            size_of::<u32>(),
            obj.base_addr(),
            SPPS_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    pc_props.write_unaligned(0);
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    let cache = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.cache.as_ref().map(Arc::clone)
    };
    let Some(cache) = cache else {
        return E_UNEXPECTED;
    };
    let mut count: u32 = 0;
    let hr = call_com_hr(cache.as_ptr(), 3, &[(&raw mut count) as u64]);
    drop(cache);
    if hr >= 0 {
        if !is_accessible(pc_props as usize, size_of::<u32>(), true) {
            return E_POINTER;
        }
        pc_props.write_unaligned(count);
    }
    hr
}

/// `StorageProviderPropertyStore::GetAt` (retail RVA `0x50f660`).
unsafe extern "win64" fn spps_get_at(
    this: *mut c_void,
    i_prop: u32,
    pkey: *mut RawPropertyKey,
) -> HRESULT {
    if !is_accessible(pkey as usize, size_of::<RawPropertyKey>(), true) {
        return E_POINTER;
    }
    let pinned = pin_spps_at(this, SPPS_IDX_STORE);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            pkey as usize,
            size_of::<RawPropertyKey>(),
            obj.base_addr(),
            SPPS_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    pkey.write_unaligned(RawPropertyKey::ZERO);
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    let cache = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.cache.as_ref().map(Arc::clone)
    };
    let Some(cache) = cache else {
        return E_UNEXPECTED;
    };
    let mut out_key = RawPropertyKey::ZERO;
    let hr = call_com_hr(
        cache.as_ptr(),
        4,
        &[i_prop as u64, std::ptr::from_mut(&mut out_key) as u64],
    );
    drop(cache);
    if hr >= 0 {
        if !is_accessible(pkey as usize, size_of::<RawPropertyKey>(), true) {
            return E_POINTER;
        }
        pkey.write_unaligned(out_key);
    }
    hr
}

/// `StorageProviderPropertyStore::GetValue` (retail RVA `0x50f780`).
unsafe extern "win64" fn spps_get_value(
    this: *mut c_void,
    key_ptr: *const RawPropertyKey,
    pv_out: *mut u8,
) -> HRESULT {
    if !is_accessible(pv_out as usize, PROPVARIANT_BYTES, true) {
        return E_POINTER;
    }
    if !key_ptr.is_null()
        && spans_overlap(
            pv_out as usize,
            PROPVARIANT_BYTES,
            key_ptr as usize,
            size_of::<RawPropertyKey>(),
        )
    {
        return E_INVALIDARG;
    }
    let pinned = pin_spps_at(this, SPPS_IDX_STORE);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            pv_out as usize,
            PROPVARIANT_BYTES,
            obj.base_addr(),
            SPPS_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    std::ptr::write_bytes(pv_out, 0, PROPVARIANT_BYTES);
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    if !is_accessible(key_ptr as usize, size_of::<RawPropertyKey>(), false) {
        return E_POINTER;
    }
    let key = key_ptr.read_unaligned();
    let cache = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.cache.as_ref().map(Arc::clone)
    };
    let Some(cache) = cache else {
        return E_UNEXPECTED;
    };

    // Fast path: non-empty cached value returns without invoking the provider handler.
    let mut cached_pv = OwnedPropVariant::empty();
    let hr_cached = call_com_hr(
        cache.as_ptr(),
        5,
        &[std::ptr::from_ref(&key) as u64, cached_pv.as_mut_ptr() as u64],
    );
    if hr_cached >= 0 && cached_pv.vt() != VT_EMPTY {
        drop(cache);
        return match cached_pv.move_into_checked(pv_out, Some((obj.base_addr(), SPPS_HEADER_BYTES)))
        {
            Ok(()) => S_OK,
            Err(hr) => hr,
        };
    }
    drop(cached_pv);

    // PKEY_Null resolves to VT_EMPTY without querying the provider (RVA 0x50f945).
    if key.is_null() {
        drop(cache);
        return S_OK;
    }

    let retrieved = match try_retrieve_properties(&obj, &[key]) {
        Ok(opt) => opt,
        Err(hr) => return hr,
    };
    let Some(src) = retrieved else {
        drop(cache);
        return S_OK;
    };

    let mut val_pv = OwnedPropVariant::empty();
    let hr_get = call_com_hr(
        src.as_ptr(),
        5,
        &[std::ptr::from_ref(&key) as u64, val_pv.as_mut_ptr() as u64],
    );
    // Complete guest Release callback BEFORE revalidating `pv_out` or updating cache.
    drop(src);
    if hr_get < 0 {
        drop(cache);
        return hr_get;
    }

    // Revalidate `pv_out` BEFORE caching so rollback leaves cache untouched on failure.
    if !is_accessible(pv_out as usize, PROPVARIANT_BYTES, true) {
        drop(cache);
        return E_POINTER;
    }
    if spans_overlap(
        pv_out as usize,
        PROPVARIANT_BYTES,
        obj.base_addr(),
        SPPS_HEADER_BYTES,
    ) {
        drop(cache);
        return E_INVALIDARG;
    }

    if val_pv.vt() != VT_EMPTY {
        let (retired, active_cache) = {
            let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.retired, st.cache.as_ref().map(Arc::clone))
        };
        if !retired {
            let target_cache = active_cache.unwrap_or_else(|| Arc::clone(&cache));
            let hr_set = call_com_hr(
                target_cache.as_ptr(),
                6,
                &[std::ptr::from_ref(&key) as u64, val_pv.as_ptr() as u64],
            );
            drop(target_cache);
            if hr_set < 0 {
                drop(cache);
                return hr_set;
            }
        } else {
            drop(active_cache);
        }
    }
    drop(cache);
    match val_pv.move_into_checked(pv_out, Some((obj.base_addr(), SPPS_HEADER_BYTES))) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

/// `StorageProviderPropertyStore::SetValue` (retail RVA `0x510260`).
unsafe extern "win64" fn spps_set_value(
    this: *mut c_void,
    key_ptr: *const RawPropertyKey,
    pv_in: *const u8,
) -> HRESULT {
    if !is_accessible(key_ptr as usize, size_of::<RawPropertyKey>(), false) {
        return E_POINTER;
    }
    if !is_accessible(pv_in as usize, PROPVARIANT_BYTES, false) {
        return E_POINTER;
    }
    let Some(obj) = pin_spps_at(this, SPPS_IDX_STORE) else {
        return E_INVALIDARG;
    };
    let key = key_ptr.read_unaligned();
    let mut pv_copy = [0u64; 3];
    std::ptr::copy_nonoverlapping(pv_in, pv_copy.as_mut_ptr().cast(), PROPVARIANT_BYTES);
    let cache = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.cache.as_ref().map(Arc::clone)
    };
    let Some(cache) = cache else {
        return E_UNEXPECTED;
    };
    let hr = call_com_hr(
        cache.as_ptr(),
        6,
        &[std::ptr::from_ref(&key) as u64, pv_copy.as_ptr() as u64],
    );
    drop(cache);
    hr
}

/// `StorageProviderPropertyStore::Commit` (retail RVA `0x50f310`).
unsafe extern "win64" fn spps_commit(this: *mut c_void) -> HRESULT {
    let Some(obj) = pin_spps_at(this, SPPS_IDX_STORE) else {
        return E_INVALIDARG;
    };
    let (grf_mode, cache, agile) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.grf_mode,
            st.cache.as_ref().map(Arc::clone),
            st.agile_handler.as_ref().map(Arc::clone),
        )
    };
    let Some(cache) = cache else {
        drop(agile);
        return E_UNEXPECTED;
    };
    if (grf_mode & STGM_WRITE_MASK) == 0 {
        drop(cache);
        drop(agile);
        return STG_E_ACCESSDENIED;
    }
    let Some(agile) = agile else {
        drop(cache);
        return E_HANDLE;
    };
    let snapshot = match create_memory_store() {
        Ok(s) => s,
        Err(hr) => {
            drop(cache);
            drop(agile);
            return hr;
        }
    };
    let hr_copy = copy_all_properties_bounded(&cache, &snapshot);
    drop(cache);
    if hr_copy < 0 {
        drop(agile);
        return hr_copy;
    }
    let ph = match resolve_property_handler(&agile) {
        Ok(p) => p,
        Err(hr) => {
            drop(agile);
            return hr;
        }
    };
    drop(agile);
    // IStorageProviderPropertyHandler::SaveProperties (vtable slot 4, offset 0x20).
    call_com_hr(ph.as_ptr(), 4, &[snapshot.as_ptr() as u64])
}

/// `windows.storage.dll!CreateStorageProviderPropertyStore`
/// (retail Win11 & Wine 12 `#947`, RVA `0x510e30`).
///
/// ```c
/// HRESULT CreateStorageProviderPropertyStore(REFIID riid, void **ppv);
/// ```
pub unsafe extern "win64" fn CreateStorageProviderPropertyStore(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    if !riid.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            riid as usize,
            size_of::<Guid>(),
        )
    {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid_checked(riid) else {
        ppv.write_unaligned(null_mut());
        return E_POINTER;
    };
    ppv.write_unaligned(null_mut());

    if iid != IID_IUnknown
        && iid != IID_IPROPERTY_STORE
        && iid != IID_IINITIALIZE_WITH_FILE
        && iid != IID_IINITIALIZE_WITH_FILE_AND_PROPERTY_KEYS
        && iid != IID_IMarshal
        && iid != IID_IAgileObject
    {
        return E_NOINTERFACE;
    }

    let obj = Arc::new(SppsObj {
        header: Box::new(UnsafeCell::new([
            spps_store_vtbl() as usize,
            spps_init_file_vtbl() as usize,
            spps_init_keys_vtbl() as usize,
        ])),
        state: Mutex::new(SppsState {
            file_path_z: None,
            grf_mode: 0,
            cache: None,
            agile_handler: None,
            ftm: None,
            init_epoch: 0,
            retired: false,
        }),
    });
    let base = obj.base_addr();
    {
        let mut table = LIVE_SPPS.lock().unwrap_or_else(|e| e.into_inner());
        if table.len() >= MAX_LIVE_OBJECTS {
            return E_OUTOFMEMORY;
        }
        table.insert(base, (1, Arc::clone(&obj)));
    }
    let base_ptr = base as *mut c_void;
    let hr = spps_qi_at(base_ptr, SPPS_IDX_STORE, &iid, ppv);
    spps_release_at(base_ptr, SPPS_IDX_STORE);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, read_guid,
        write_null_out, ComObj, ComPtr, IID_IClassFactory,
    };
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use crate::strings;

    const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
    const REGCLS_MULTIPLEUSE: u32 = 1;
    const VT_UI4: u16 = 19;
    const PAGE_STRIDE: usize = 0x4000;

    // Serialize tests that register CLSID_SyncRootManager via CoRegisterClassObject.
    fn sync_root_test_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    unsafe fn make_lpwstr_pv(text: &str) -> OwnedPropVariant {
        let wide = strings::to_wide_z(text);
        let ptr = alloc_cotask_wide_z(&wide).expect("alloc lpwstr");
        let mut pv = OwnedPropVariant::empty();
        pv.raw[0] = VT_LPWSTR as u64;
        pv.raw[1] = ptr as u64;
        pv
    }

    unsafe fn make_vector_lpwstr_pv(items: &[&str]) -> OwnedPropVariant {
        let count = items.len();
        let arr = CoTaskMemAlloc(count.max(1) * std::mem::size_of::<LPWSTR>()) as *mut LPWSTR;
        assert!(!arr.is_null());
        for (i, &s) in items.iter().enumerate() {
            let wide = strings::to_wide_z(s);
            let p = alloc_cotask_wide_z(&wide).expect("alloc vec elem");
            arr.add(i).write_unaligned(p);
        }
        let mut pv = OwnedPropVariant::empty();
        pv.raw[0] = VT_VECTOR_LPWSTR as u64;
        pv.raw[1] = count as u64;
        pv.raw[2] = arr as u64;
        pv
    }

    unsafe fn set_store_pv(store: &GuardedComPtr, key: RawPropertyKey, pv: &OwnedPropVariant) {
        let hr = com_call_slot(
            store.as_ptr(),
            6,
            std::ptr::from_ref(&key) as u64,
            pv.as_ptr() as u64,
            0,
        );
        assert_eq!(hr, S_OK);
    }

    // -----------------------------------------------------------------------
    // Mock COM hierarchy for CLSID_SyncRootManager -> ISyncRootManager ->
    //   IStorageProviderInfo (slot 24: GetCustomStateDisplayName)
    //   IStorageProviderHandler (slot 3: GetPropertyHandlerFromPath) ->
    //   IStorageProviderPropertyHandler (slot 3: RetrieveProperties, slot 4: SaveProperties)
    // -----------------------------------------------------------------------

    #[derive(Default)]
    struct MockSyncState {
        last_provider_id: Option<String>,
        last_state_id: Option<u32>,
        last_handler_path: Option<String>,
        last_prop_path: Option<String>,
        retrieve_calls: u32,
        last_retrieve_keys: Vec<RawPropertyKey>,
        save_calls: u32,
        saved_ui4: Vec<(RawPropertyKey, u32)>,
        fail_get_handler_hr: Option<HRESULT>,
        fail_retrieve_hr: Option<HRESULT>,
        fail_save_hr: Option<HRESULT>,
        reenter_store: Option<usize>,
        reenter_count: Option<u32>,
        provider_values: Vec<(RawPropertyKey, u32)>,
        release_cspd_in_display_name: Option<usize>,
        cspd_release1_ret: Option<u32>,
        cspd_release2_ret: Option<u32>,
        cspd_post_release_key_hr: Option<HRESULT>,
        protect_page_in_display_name: Option<usize>,
        release_spps_in_retrieve: Option<usize>,
        spps_retrieve_release1_ret: Option<u32>,
        spps_retrieve_release2_ret: Option<u32>,
        protect_page_in_retrieve: Option<usize>,
        release_spps_in_save: Option<usize>,
        reenter_spps_in_ph_release: Option<usize>,
        teardown_reentered: bool,
        teardown_release_ret: u32,
        teardown_addref_ret: u32,
        teardown_get_count_hr: HRESULT,
    }

    struct MockInfoInner {
        shared: Arc<Mutex<MockSyncState>>,
    }

    static MOCK_INFO_VTBL: OnceLock<[usize; 25]> = OnceLock::new();
    fn mock_info_vtbl() -> *const usize {
        register_vtable_once(&MOCK_INFO_VTBL, || {
            let mut v = [mock_info_stub as *const () as usize; 25];
            v[0] = mock_info_qi as *const () as usize;
            v[1] = mock_info_add_ref as *const () as usize;
            v[2] = mock_info_release as *const () as usize;
            v[24] = mock_info_get_custom_state_display_name as *const () as usize;
            v
        })
    }

    unsafe extern "win64" fn mock_info_qi(
        this: *mut ComObj<MockInfoInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        if read_guid(riid) == Some(IID_IUnknown) {
            com_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mock_info_add_ref(this: *mut ComObj<MockInfoInner>) -> u32 {
        com_add_ref(this)
    }
    unsafe extern "win64" fn mock_info_release(this: *mut ComObj<MockInfoInner>) -> u32 {
        com_release(this)
    }
    unsafe extern "win64" fn mock_info_stub(_this: *mut ComObj<MockInfoInner>) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mock_info_get_custom_state_display_name(
        this: *mut ComObj<MockInfoInner>,
        state_id: u32,
        out_name: *mut LPWSTR,
    ) -> HRESULT {
        write_null_out(out_name);
        let shared = Arc::clone(&ComObj::inner(this).shared);
        let (provider, rel_cspd, prot_page) = {
            let mut st = shared.lock().unwrap();
            st.last_state_id = Some(state_id);
            (
                st.last_provider_id.clone().unwrap_or_default(),
                st.release_cspd_in_display_name.take(),
                st.protect_page_in_display_name.take(),
            )
        };
        if let Some(cspd_addr) = rel_cspd {
            let p = cspd_addr as *mut c_void;
            let r1 = com_call_release(p);
            let r2 = cspd_release(p);
            let mut pk = RawPropertyKey::ZERO;
            let hr_k = cspd_get_property_key(p, &mut pk);
            let mut st = shared.lock().unwrap();
            st.cspd_release1_ret = Some(r1);
            st.cspd_release2_ret = Some(r2);
            st.cspd_post_release_key_hr = Some(hr_k);
        }
        if let Some(page) = prot_page {
            let mut old = 0u32;
            let _ = VirtualProtect(page as *mut c_void, PAGE_STRIDE, PAGE_NOACCESS, &mut old);
        }
        let label = format!("State-{state_id}@{provider}");
        let wide = strings::to_wide_z(&label);
        match alloc_cotask_wide_z(&wide) {
            Ok(ptr) => {
                out_name.write_unaligned(ptr);
                S_OK
            }
            Err(hr) => hr,
        }
    }

    struct MockPropHandlerInner {
        shared: Arc<Mutex<MockSyncState>>,
    }

    static MOCK_PH_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    fn mock_ph_vtbl() -> *const usize {
        register_vtable_once(&MOCK_PH_VTBL, || {
            [
                mock_ph_qi as *const () as usize,
                mock_ph_add_ref as *const () as usize,
                mock_ph_release as *const () as usize,
                mock_ph_retrieve as *const () as usize,
                mock_ph_save as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn mock_ph_qi(
        this: *mut ComObj<MockPropHandlerInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_ISTORAGE_PROVIDER_PROPERTY_HANDLER {
            com_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mock_ph_add_ref(this: *mut ComObj<MockPropHandlerInner>) -> u32 {
        com_add_ref(this)
    }
    unsafe extern "win64" fn mock_ph_release(this: *mut ComObj<MockPropHandlerInner>) -> u32 {
        let shared = Arc::clone(&ComObj::inner(this).shared);
        let rem = com_release(this);
        if rem == 0 {
            let target = shared.lock().unwrap().reenter_spps_in_ph_release.take();
            if let Some(spps_addr) = target {
                let p = spps_addr as *mut c_void;
                let r_rel = spps_store_release(p);
                let r_add = spps_store_add_ref(p);
                let mut cnt: u32 = 0xDEAD_BEEF;
                let hr_cnt = spps_get_count(p, &mut cnt);
                let mut st = shared.lock().unwrap();
                st.teardown_reentered = true;
                st.teardown_release_ret = r_rel;
                st.teardown_addref_ret = r_add;
                st.teardown_get_count_hr = hr_cnt;
            }
        }
        rem
    }
    unsafe extern "win64" fn mock_ph_retrieve(
        this: *mut ComObj<MockPropHandlerInner>,
        rg_keys: *const RawPropertyKey,
        c_keys: u32,
        out_store: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out_store);
        let shared = Arc::clone(&ComObj::inner(this).shared);
        let mut keys = Vec::new();
        for i in 0..c_keys as usize {
            keys.push(rg_keys.add(i).read_unaligned());
        }
        let (fail_hr, values, reenter, rel_spps, prot_page) = {
            let mut st = shared.lock().unwrap();
            st.retrieve_calls += 1;
            st.last_retrieve_keys = keys.clone();
            (
                st.fail_retrieve_hr,
                st.provider_values.clone(),
                st.reenter_store,
                st.release_spps_in_retrieve.take(),
                st.protect_page_in_retrieve.take(),
            )
        };
        if let Some(store_addr) = reenter {
            let mut cnt: u32 = 0;
            let _ = com_call_slot(store_addr as *mut c_void, 3, &mut cnt as *mut u32 as u64, 0, 0);
            shared.lock().unwrap().reenter_count = Some(cnt);
        }
        if let Some(spps_addr) = rel_spps {
            let p = spps_addr as *mut c_void;
            let r1 = com_call_release(p);
            let r2 = spps_store_release(p);
            let mut st = shared.lock().unwrap();
            st.spps_retrieve_release1_ret = Some(r1);
            st.spps_retrieve_release2_ret = Some(r2);
        }
        if let Some(page) = prot_page {
            let mut old = 0u32;
            let _ = VirtualProtect(page as *mut c_void, PAGE_STRIDE, PAGE_NOACCESS, &mut old);
        }
        if let Some(hr) = fail_hr {
            return hr;
        }
        let store = match create_memory_store() {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        for k in keys {
            if let Some(&(_, v)) = values.iter().find(|&&(vk, _)| vk == k) {
                let mut pv = OwnedPropVariant::empty();
                pv.raw[0] = VT_UI4 as u64;
                pv.raw[1] = v as u64;
                set_store_pv(&store, k, &pv);
            }
        }
        out_store.write_unaligned(store.into_raw());
        S_OK
    }
    unsafe extern "win64" fn mock_ph_save(
        this: *mut ComObj<MockPropHandlerInner>,
        props: *mut c_void,
    ) -> HRESULT {
        let shared = Arc::clone(&ComObj::inner(this).shared);
        let (fail_hr, reenter, rel_spps) = {
            let mut st = shared.lock().unwrap();
            st.save_calls += 1;
            (
                st.fail_save_hr,
                st.reenter_store,
                st.release_spps_in_save.take(),
            )
        };
        if let Some(store_addr) = reenter {
            let mut cnt: u32 = 0;
            let _ = com_call_slot(store_addr as *mut c_void, 3, &mut cnt as *mut u32 as u64, 0, 0);
            shared.lock().unwrap().reenter_count = Some(cnt);
        }
        if let Some(spps_addr) = rel_spps {
            let _ = com_call_release(spps_addr as *mut c_void);
        }
        if let Some(hr) = fail_hr {
            return hr;
        }
        let mut count: u32 = 0;
        let hr = com_call_slot(props, 3, &mut count as *mut u32 as u64, 0, 0);
        if hr < 0 {
            return hr;
        }
        let mut saved = Vec::new();
        for i in 0..count {
            let mut key = RawPropertyKey::ZERO;
            assert_eq!(
                com_call_slot(props, 4, i as u64, std::ptr::from_mut(&mut key) as u64, 0),
                S_OK
            );
            let mut pv = OwnedPropVariant::empty();
            assert_eq!(
                com_call_slot(
                    props,
                    5,
                    std::ptr::from_ref(&key) as u64,
                    pv.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            if pv.vt() == VT_UI4 {
                saved.push((key, (pv.raw[1] & 0xFFFF_FFFF) as u32));
            }
        }
        shared.lock().unwrap().saved_ui4 = saved;
        S_OK
    }

    struct MockHandlerInner {
        shared: Arc<Mutex<MockSyncState>>,
    }

    static MOCK_HANDLER_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    fn mock_handler_vtbl() -> *const usize {
        register_vtable_once(&MOCK_HANDLER_VTBL, || {
            [
                mock_handler_qi as *const () as usize,
                mock_handler_add_ref as *const () as usize,
                mock_handler_release as *const () as usize,
                mock_handler_get_prop_handler as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn mock_handler_qi(
        this: *mut ComObj<MockHandlerInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_ISTORAGE_PROVIDER_HANDLER {
            com_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mock_handler_add_ref(this: *mut ComObj<MockHandlerInner>) -> u32 {
        com_add_ref(this)
    }
    unsafe extern "win64" fn mock_handler_release(this: *mut ComObj<MockHandlerInner>) -> u32 {
        com_release(this)
    }
    unsafe extern "win64" fn mock_handler_get_prop_handler(
        this: *mut ComObj<MockHandlerInner>,
        path: LPCWSTR,
        out_ph: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out_ph);
        let shared = Arc::clone(&ComObj::inner(this).shared);
        let units = read_wide_z_bounded(path, MAX_WIDE_UNITS).unwrap();
        let text = String::from_utf16_lossy(&units[..units.len() - 1]);
        shared.lock().unwrap().last_prop_path = Some(text);
        let ph = ComObj::new(mock_ph_vtbl(), MockPropHandlerInner { shared });
        out_ph.write_unaligned(ph.cast());
        S_OK
    }

    struct MockSyncMgrInner {
        shared: Arc<Mutex<MockSyncState>>,
    }

    static MOCK_SYNC_MGR_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    fn mock_sync_mgr_vtbl() -> *const usize {
        register_vtable_once(&MOCK_SYNC_MGR_VTBL, || {
            [
                mock_mgr_qi as *const () as usize,
                mock_mgr_add_ref as *const () as usize,
                mock_mgr_release as *const () as usize,
                mock_mgr_get_provider_info as *const () as usize,
                mock_mgr_stub as *const () as usize,
                mock_mgr_stub as *const () as usize,
                mock_mgr_get_handler_from_path as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn mock_mgr_qi(
        this: *mut ComObj<MockSyncMgrInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_ISYNC_ROOT_MANAGER {
            com_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mock_mgr_add_ref(this: *mut ComObj<MockSyncMgrInner>) -> u32 {
        com_add_ref(this)
    }
    unsafe extern "win64" fn mock_mgr_release(this: *mut ComObj<MockSyncMgrInner>) -> u32 {
        com_release(this)
    }
    unsafe extern "win64" fn mock_mgr_stub(_this: *mut ComObj<MockSyncMgrInner>) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mock_mgr_get_provider_info(
        this: *mut ComObj<MockSyncMgrInner>,
        provider_id: LPCWSTR,
        out_info: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out_info);
        let shared = Arc::clone(&ComObj::inner(this).shared);
        let units = read_wide_z_bounded(provider_id, MAX_WIDE_UNITS).unwrap();
        let text = String::from_utf16_lossy(&units[..units.len() - 1]);
        shared.lock().unwrap().last_provider_id = Some(text);
        let info = ComObj::new(mock_info_vtbl(), MockInfoInner { shared });
        out_info.write_unaligned(info.cast());
        S_OK
    }
    unsafe extern "win64" fn mock_mgr_get_handler_from_path(
        this: *mut ComObj<MockSyncMgrInner>,
        path: LPCWSTR,
        riid: *const Guid,
        out_handler: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out_handler);
        let shared = Arc::clone(&ComObj::inner(this).shared);
        let units = read_wide_z_bounded(path, MAX_WIDE_UNITS).unwrap();
        let text = String::from_utf16_lossy(&units[..units.len() - 1]);
        let fail_hr = {
            let mut st = shared.lock().unwrap();
            st.last_handler_path = Some(text);
            st.fail_get_handler_hr
        };
        if let Some(hr) = fail_hr {
            return hr;
        }
        let handler = ComObj::new(mock_handler_vtbl(), MockHandlerInner { shared });
        let hr = mock_handler_qi(handler, riid, out_handler);
        com_release(handler);
        hr
    }

    struct MockFactoryInner {
        shared: Arc<Mutex<MockSyncState>>,
    }

    static MOCK_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    fn mock_cf_vtbl() -> *const usize {
        register_vtable_once(&MOCK_CF_VTBL, || {
            [
                mock_cf_qi as *const () as usize,
                mock_cf_add_ref as *const () as usize,
                mock_cf_release as *const () as usize,
                mock_cf_create_instance as *const () as usize,
                mock_cf_lock_server as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn mock_cf_qi(
        this: *mut ComObj<MockFactoryInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IClassFactory {
            com_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mock_cf_add_ref(this: *mut ComObj<MockFactoryInner>) -> u32 {
        com_add_ref(this)
    }
    unsafe extern "win64" fn mock_cf_release(this: *mut ComObj<MockFactoryInner>) -> u32 {
        com_release(this)
    }
    unsafe extern "win64" fn mock_cf_create_instance(
        this: *mut ComObj<MockFactoryInner>,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        if !outer.is_null() {
            return E_NOINTERFACE;
        }
        let shared = Arc::clone(&ComObj::inner(this).shared);
        let mgr = ComObj::new(mock_sync_mgr_vtbl(), MockSyncMgrInner { shared });
        let hr = mock_mgr_qi(mgr, riid, ppv);
        com_release(mgr);
        hr
    }
    unsafe extern "win64" fn mock_cf_lock_server(
        _this: *mut ComObj<MockFactoryInner>,
        _lock: i32,
    ) -> HRESULT {
        S_OK
    }

    struct ScopedSyncRootReg {
        cookie: u32,
    }

    impl ScopedSyncRootReg {
        unsafe fn register(shared: Arc<Mutex<MockSyncState>>) -> Self {
            let cf = ComObj::new(mock_cf_vtbl(), MockFactoryInner { shared });
            let clsid = CLSID_SYNC_ROOT_MANAGER.to_bytes();
            let mut cookie: u32 = 0;
            let hr = CoRegisterClassObject(
                clsid.as_ptr(),
                cf.cast(),
                CLSCTX_INPROC_SERVER,
                REGCLS_MULTIPLEUSE,
                &mut cookie,
            );
            com_release(cf);
            assert_eq!(hr, S_OK);
            assert_ne!(cookie, 0);
            Self { cookie }
        }
    }

    impl Drop for ScopedSyncRootReg {
        fn drop(&mut self) {
            unsafe {
                let _ = CoRevokeClassObject(self.cookie);
            }
        }
    }

    #[test]
    fn custom_state_with_item_property_store_full_and_errors() {
        let _guard = sync_root_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let store = create_memory_store().expect("memory store");

            // Missing PKEY_StorageProviderFullyQualifiedId -> ERROR_NOT_FOUND.
            let mut out: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(
                CustomStatePropertyDescription_CreateWithItemPropertyStore(
                    store.as_ptr(),
                    0,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut out,
                ),
                HRESULT_ERROR_NOT_FOUND
            );
            assert!(out.is_null());

            // Non-string PKEY_StorageProviderFullyQualifiedId -> DISP_E_TYPEMISMATCH.
            let mut bad_pv = OwnedPropVariant::empty();
            bad_pv.raw[0] = VT_UI4 as u64;
            bad_pv.raw[1] = 77;
            set_store_pv(&store, PKEY_STORAGE_PROVIDER_FULLY_QUALIFIED_ID, &bad_pv);
            assert_eq!(
                CustomStatePropertyDescription_CreateWithItemPropertyStore(
                    store.as_ptr(),
                    0,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut out,
                ),
                DISP_E_TYPEMISMATCH
            );

            // Populate full custom state arrays (two entries; test index 1 + _wtoi whitespace).
            let pv_prov = make_lpwstr_pv("ContosoSync!S-1-5-21!Personal");
            let pv_states = make_vector_lpwstr_pv(&["10", "  42abc"]);
            let pv_vals = make_vector_lpwstr_pv(&["Synced", "Shared Externally"]);
            let pv_icons = make_vector_lpwstr_pv(&["C:\\icons\\a.ico,0", "C:\\icons\\b.ico,-3"]);
            set_store_pv(&store, PKEY_STORAGE_PROVIDER_FULLY_QUALIFIED_ID, &pv_prov);
            set_store_pv(&store, PKEY_ITEM_CUSTOM_STATE_STATE_LIST, &pv_states);
            set_store_pv(&store, PKEY_ITEM_CUSTOM_STATE_VALUES, &pv_vals);
            set_store_pv(&store, PKEY_ITEM_CUSTOM_STATE_ICON_REFERENCES, &pv_icons);

            // Out-of-bounds index -> E_BOUNDS.
            assert_eq!(
                CustomStatePropertyDescription_CreateWithItemPropertyStore(
                    store.as_ptr(),
                    2,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut out,
                ),
                E_BOUNDS
            );

            // Valid index 1 -> query IPropertyDescription2.
            let mut pd2_raw: *mut c_void = null_mut();
            assert_eq!(
                CustomStatePropertyDescription_CreateWithItemPropertyStore(
                    store.as_ptr(),
                    1,
                    &IID_IPROPERTY_DESCRIPTION2,
                    &mut pd2_raw,
                ),
                S_OK
            );
            let pd2 = ComPtr::from_raw(pd2_raw).expect("pd2");

            // Unaligned GetPropertyKey check.
            let mut pk_buf = [0x5au8; 22];
            let unaligned_pk = pk_buf.as_mut_ptr().add(1).cast::<RawPropertyKey>();
            assert_eq!(com_call_slot(pd2.as_ptr(), 3, unaligned_pk as u64, 0, 0), S_OK);
            assert_eq!((pk_buf[0], pk_buf[21]), (0x5a, 0x5a));
            assert_eq!(
                unaligned_pk.read_unaligned(),
                RawPropertyKey::new(FMTID_STORAGE_PROVIDER_CUSTOM_STATE, 42)
            );

            // GetPropertyType -> VT_LPWSTR, GetDefaultColumnWidth -> 20,
            // GetDisplayType -> 0, GetColumnState -> 1, GetCanonicalName -> E_NOTIMPL.
            let mut vt: u16 = 0;
            assert_eq!(
                com_call_slot(pd2.as_ptr(), 5, &mut vt as *mut u16 as u64, 0, 0),
                S_OK
            );
            assert_eq!(vt, VT_LPWSTR);

            let mut width: u32 = 0;
            assert_eq!(
                com_call_slot(pd2.as_ptr(), 10, &mut width as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(width, 20);

            let mut dt: u32 = 99;
            assert_eq!(
                com_call_slot(pd2.as_ptr(), 11, &mut dt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(dt, 0);

            let mut cs: u32 = 99;
            assert_eq!(
                com_call_slot(pd2.as_ptr(), 12, &mut cs as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(cs, 1);

            let mut dummy: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(pd2.as_ptr(), 4, &mut dummy as *mut LPWSTR as u64, 0, 0),
                E_NOTIMPL
            );

            // FormatForDisplay (slot 22) & GetImageReferenceForValue (slot 24).
            let empty_pv = OwnedPropVariant::empty();
            let mut disp: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(
                    pd2.as_ptr(),
                    22,
                    empty_pv.as_ptr() as u64,
                    0,
                    &mut disp as *mut LPWSTR as u64,
                ),
                S_OK
            );
            assert!(!disp.is_null());
            let disp_u = read_wide_z_bounded(disp, MAX_WIDE_UNITS).unwrap();
            assert_eq!(
                String::from_utf16_lossy(&disp_u[..disp_u.len() - 1]),
                "Shared Externally"
            );
            CoTaskMemFree(disp.cast());

            let mut icon: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(
                    pd2.as_ptr(),
                    24,
                    empty_pv.as_ptr() as u64,
                    &mut icon as *mut LPWSTR as u64,
                    0,
                ),
                S_OK
            );
            assert!(!icon.is_null());
            let icon_u = read_wide_z_bounded(icon, MAX_WIDE_UNITS).unwrap();
            assert_eq!(
                String::from_utf16_lossy(&icon_u[..icon_u.len() - 1]),
                "C:\\icons\\b.ico,-3"
            );
            CoTaskMemFree(icon.cast());

            // GetDisplayName via registered CLSID_SyncRootManager.
            let shared = Arc::new(Mutex::new(MockSyncState::default()));
            let reg = ScopedSyncRootReg::register(Arc::clone(&shared));
            let mut name_ptr: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(pd2.as_ptr(), 6, &mut name_ptr as *mut LPWSTR as u64, 0, 0),
                S_OK
            );
            let name_u = read_wide_z_bounded(name_ptr, MAX_WIDE_UNITS).unwrap();
            assert_eq!(
                String::from_utf16_lossy(&name_u[..name_u.len() - 1]),
                "State-42@ContosoSync!S-1-5-21!Personal"
            );
            CoTaskMemFree(name_ptr.cast());
            drop(reg);

            // Unregistered CLSID_SyncRootManager -> REGDB_E_CLASSNOTREG.
            let mut fail_name: LPWSTR = 0x1 as LPWSTR;
            assert_eq!(
                com_call_slot(pd2.as_ptr(), 6, &mut fail_name as *mut LPWSTR as u64, 0, 0),
                REGDB_E_CLASSNOTREG
            );
            assert!(fail_name.is_null());

            // Null / unsupported IID checks.
            assert_eq!(
                CustomStatePropertyDescription_CreateWithItemPropertyStore(
                    store.as_ptr(),
                    0,
                    &IID_IPROPERTY_DESCRIPTION,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                CustomStatePropertyDescription_CreateWithItemPropertyStore(
                    null_mut(),
                    0,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CustomStatePropertyDescription_CreateWithItemPropertyStore(
                    store.as_ptr(),
                    0,
                    &IID_IPROPERTY_STORE,
                    &mut out,
                ),
                E_NOINTERFACE
            );
        }
    }

    #[test]
    fn custom_state_with_state_identifier_and_coercion() {
        let _guard = sync_root_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let shared = Arc::new(Mutex::new(MockSyncState::default()));
            let _reg = ScopedSyncRootReg::register(Arc::clone(&shared));

            let prov = strings::to_wide_z("OneDrive!UserA!Work");
            let mut pd_raw: *mut c_void = null_mut();
            assert_eq!(
                CustomStatePropertyDescription_CreateWithStateIdentifier(
                    prov.as_ptr(),
                    7,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut pd_raw,
                ),
                S_OK
            );
            let pd = ComPtr::from_raw(pd_raw).expect("pd");
            let pd2 = pd
                .query_interface(&IID_IPROPERTY_DESCRIPTION2)
                .expect("QI IPropertyDescription2");

            let mut pk = RawPropertyKey::ZERO;
            assert_eq!(
                com_call_slot(pd.as_ptr(), 3, std::ptr::from_mut(&mut pk) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                pk,
                RawPropertyKey::new(FMTID_STORAGE_PROVIDER_CUSTOM_STATE, 7)
            );

            // Display value & icon are absent -> E_UNEXPECTED.
            let empty_pv = OwnedPropVariant::empty();
            let mut s: LPWSTR = 0x1 as LPWSTR;
            assert_eq!(
                com_call_slot(
                    pd.as_ptr(),
                    22,
                    empty_pv.as_ptr() as u64,
                    0,
                    &mut s as *mut LPWSTR as u64,
                ),
                E_UNEXPECTED
            );
            assert!(s.is_null());
            s = 0x1 as LPWSTR;
            assert_eq!(
                com_call_slot(
                    pd2.as_ptr(),
                    24,
                    empty_pv.as_ptr() as u64,
                    &mut s as *mut LPWSTR as u64,
                    0,
                ),
                E_UNEXPECTED
            );
            assert!(s.is_null());

            // GetDisplayName resolves through SyncRootManager.
            assert_eq!(
                com_call_slot(pd.as_ptr(), 6, &mut s as *mut LPWSTR as u64, 0, 0),
                S_OK
            );
            let u = read_wide_z_bounded(s, MAX_WIDE_UNITS).unwrap();
            assert_eq!(
                String::from_utf16_lossy(&u[..u.len() - 1]),
                "State-7@OneDrive!UserA!Work"
            );
            CoTaskMemFree(s.cast());

            // Scalar VT_LPWSTR properties coerce to VT_VECTOR | VT_LPWSTR via PropVariantChangeType.
            let scalar_store = create_memory_store().expect("scalar store");
            let pv_prov = make_lpwstr_pv("ScalarProv");
            let pv_state = make_lpwstr_pv("99");
            let pv_val = make_lpwstr_pv("Locked");
            let pv_icon = make_lpwstr_pv("shell32.dll,-1");
            set_store_pv(&scalar_store, PKEY_STORAGE_PROVIDER_FULLY_QUALIFIED_ID, &pv_prov);
            set_store_pv(&scalar_store, PKEY_ITEM_CUSTOM_STATE_STATE_LIST, &pv_state);
            set_store_pv(&scalar_store, PKEY_ITEM_CUSTOM_STATE_VALUES, &pv_val);
            set_store_pv(&scalar_store, PKEY_ITEM_CUSTOM_STATE_ICON_REFERENCES, &pv_icon);

            let mut coerced_raw: *mut c_void = null_mut();
            assert_eq!(
                CustomStatePropertyDescription_CreateWithItemPropertyStore(
                    scalar_store.as_ptr(),
                    0,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut coerced_raw,
                ),
                S_OK
            );
            let coerced = ComPtr::from_raw(coerced_raw).expect("coerced");
            assert_eq!(
                com_call_slot(coerced.as_ptr(), 3, std::ptr::from_mut(&mut pk) as u64, 0, 0),
                S_OK
            );
            assert_eq!(pk.pid, 99);

            // Null args.
            let mut neg: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(
                CustomStatePropertyDescription_CreateWithStateIdentifier(
                    null(),
                    1,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut neg,
                ),
                E_INVALIDARG
            );
            assert!(neg.is_null());
            assert_eq!(
                CustomStatePropertyDescription_CreateWithStateIdentifier(
                    prov.as_ptr(),
                    1,
                    &IID_IPROPERTY_DESCRIPTION,
                    null_mut(),
                ),
                E_POINTER
            );
        }
    }

    #[test]
    fn storage_provider_property_store_full_lifecycle_and_reentrancy() {
        let _guard = sync_root_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let k1 = RawPropertyKey::new(guid("11111111-2222-3333-4444-555555555555"), 10);
            let k2 = RawPropertyKey::new(guid("11111111-2222-3333-4444-555555555555"), 20);
            let k3 = RawPropertyKey::new(guid("11111111-2222-3333-4444-555555555555"), 30);

            let shared = Arc::new(Mutex::new(MockSyncState {
                provider_values: vec![(k1, 101), (k2, 202)],
                ..Default::default()
            }));
            let reg = ScopedSyncRootReg::register(Arc::clone(&shared));

            // Create store + verify QI across all 5 interfaces & canonical IUnknown identity.
            let mut ps_raw: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, &mut ps_raw),
                S_OK
            );
            let ps = ComPtr::from_raw(ps_raw).expect("ps");
            let init_file = ps.query_interface(&IID_IINITIALIZE_WITH_FILE).expect("init_file");
            let init_keys = ps
                .query_interface(&IID_IINITIALIZE_WITH_FILE_AND_PROPERTY_KEYS)
                .expect("init_keys");
            let marshal = ps.query_interface(&IID_IMarshal).expect("marshal");
            let agile = ps.query_interface(&IID_IAgileObject).expect("agile");
            let u0 = ps.query_interface(&IID_IUnknown).unwrap();
            let u1 = init_file.query_interface(&IID_IUnknown).unwrap();
            let u2 = init_keys.query_interface(&IID_IUnknown).unwrap();
            let u3 = marshal.query_interface(&IID_IUnknown).unwrap();
            assert_eq!(u0.as_ptr(), u1.as_ptr());
            assert_eq!(u0.as_ptr(), u2.as_ptr());
            assert_eq!(u0.as_ptr(), u3.as_ptr());
            drop((u0, u1, u2, u3, agile, marshal));

            // Uninitialized calls return E_UNEXPECTED.
            let mut cnt: u32 = 99;
            assert_eq!(
                com_call_slot(ps.as_ptr(), 3, &mut cnt as *mut u32 as u64, 0, 0),
                E_UNEXPECTED
            );
            assert_eq!(cnt, 0);
            assert_eq!(com_call_slot(ps.as_ptr(), 7, 0, 0, 0), E_UNEXPECTED);

            // InitializeFileWithPropertyKeys with STGM_CREATE | STGM_READ (0x1000 -> stripped to 0).
            let path_w = strings::to_wide_z("C:\\Cloud\\doc.txt");
            shared.lock().unwrap().reenter_store = Some(ps.as_ptr() as usize);
            let hr_ik = crate::com::com_call_slot_raw(
                init_keys.as_ptr(),
                3,
                &[
                    path_w.as_ptr() as u64,
                    STGM_CREATE_BIT as u64,
                    std::ptr::from_ref(&k1) as u64,
                    1,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_ik, S_OK);
            assert_eq!(shared.lock().unwrap().retrieve_calls, 1);
            assert_eq!(shared.lock().unwrap().reenter_count, Some(0));

            // k1 is already cached -> GetValue serves it without another RetrieveProperties call.
            let mut pv_out = OwnedPropVariant::empty();
            assert_eq!(
                com_call_slot(
                    ps.as_ptr(),
                    5,
                    std::ptr::from_ref(&k1) as u64,
                    pv_out.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(pv_out.vt(), VT_UI4);
            assert_eq!(pv_out.raw[1] as u32, 101);
            assert_eq!(shared.lock().unwrap().retrieve_calls, 1);

            // PKEY_Null returns VT_EMPTY without calling provider.
            let pkey_null = RawPropertyKey::ZERO;
            let mut pv_null = OwnedPropVariant::empty();
            assert_eq!(
                com_call_slot(
                    ps.as_ptr(),
                    5,
                    std::ptr::from_ref(&pkey_null) as u64,
                    pv_null.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(pv_null.vt(), VT_EMPTY);
            assert_eq!(shared.lock().unwrap().retrieve_calls, 1);

            // Lazy GetValue for k2 retrieves once and caches.
            let mut pv2 = OwnedPropVariant::empty();
            assert_eq!(
                com_call_slot(
                    ps.as_ptr(),
                    5,
                    std::ptr::from_ref(&k2) as u64,
                    pv2.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(pv2.vt(), VT_UI4);
            assert_eq!(pv2.raw[1] as u32, 202);
            assert_eq!(shared.lock().unwrap().retrieve_calls, 2);

            let mut pv2_again = OwnedPropVariant::empty();
            assert_eq!(
                com_call_slot(
                    ps.as_ptr(),
                    5,
                    std::ptr::from_ref(&k2) as u64,
                    pv2_again.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(pv2_again.raw[1] as u32, 202);
            assert_eq!(shared.lock().unwrap().retrieve_calls, 2);

            // Commit on read-only (0x1000 had STGM_CREATE cleared to 0) -> STG_E_ACCESSDENIED.
            assert_eq!(com_call_slot(ps.as_ptr(), 7, 0, 0, 0), STG_E_ACCESSDENIED);
            assert_eq!(shared.lock().unwrap().save_calls, 0);

            // Re-initialize with STGM_READWRITE (2) -> SetValue + Commit calls SaveProperties.
            assert_eq!(
                com_call_slot(init_file.as_ptr(), 3, path_w.as_ptr() as u64, 2, 0),
                S_OK
            );
            let mut pv3 = OwnedPropVariant::empty();
            pv3.raw[0] = VT_UI4 as u64;
            pv3.raw[1] = 303;
            assert_eq!(
                com_call_slot(
                    ps.as_ptr(),
                    6,
                    std::ptr::from_ref(&k3) as u64,
                    pv3.as_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(ps.as_ptr(), 3, &mut cnt as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(cnt, 1);
            assert_eq!(com_call_slot(ps.as_ptr(), 7, 0, 0, 0), S_OK);
            {
                let st = shared.lock().unwrap();
                assert_eq!(st.save_calls, 1);
                assert_eq!(st.saved_ui4, vec![(k3, 303)]);
                assert_eq!(st.reenter_count, Some(1));
            }
            drop((init_file, init_keys, ps));

            // Unregistered CLSID_SyncRootManager -> Initialize propagates REGDB_E_CLASSNOTREG.
            drop(reg);
            let mut ps2_raw: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IINITIALIZE_WITH_FILE, &mut ps2_raw),
                S_OK
            );
            let ps2 = ComPtr::from_raw(ps2_raw).expect("ps2");
            assert_eq!(
                com_call_slot(ps2.as_ptr(), 3, path_w.as_ptr() as u64, 0, 0),
                REGDB_E_CLASSNOTREG
            );

            // Null / bad pointer checks.
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, null_mut()),
                E_POINTER
            );
            let mut neg: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(CreateStorageProviderPropertyStore(null(), &mut neg), E_POINTER);
            assert!(neg.is_null());
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_DESCRIPTION, &mut neg),
                E_NOINTERFACE
            );
        }
    }

    #[test]
    fn forged_stale_tiny_and_cross_interface_rejected() {
        let _guard = sync_root_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. CSPD forged headers (aligned & +1 unaligned), tiny ptr, and post-release stale ptr.
            let prov = strings::to_wide_z("TestProv");
            let mut pd_raw: *mut c_void = null_mut();
            assert_eq!(
                CustomStatePropertyDescription_CreateWithStateIdentifier(
                    prov.as_ptr(),
                    5,
                    &IID_IPROPERTY_DESCRIPTION2,
                    &mut pd_raw,
                ),
                S_OK
            );
            let mut forged_cspd = [0u8; 32];
            for off in [0usize, 1usize] {
                forged_cspd.fill(0);
                std::ptr::copy_nonoverlapping(
                    pd_raw.cast::<u8>(),
                    forged_cspd.as_mut_ptr().add(off),
                    CSPD_HEADER_BYTES,
                );
                let f = forged_cspd.as_mut_ptr().add(off).cast::<c_void>();
                let mut out: *mut c_void = 0x1 as *mut c_void;
                let mut pk = RawPropertyKey::ZERO;
                let mut vt: u16 = 0;
                let mut u32v: u32 = 0;
                let mut s_out: LPWSTR = 0x1 as LPWSTR;
                let empty_pv = OwnedPropVariant::empty();
                assert_eq!(cspd_add_ref(f), 0);
                assert_eq!(cspd_release(f), 0);
                assert_eq!(cspd_qi(f, &IID_IUnknown, &mut out), E_INVALIDARG);
                assert!(out.is_null());
                assert_eq!(cspd_get_property_key(f, &mut pk), E_INVALIDARG);
                assert_eq!(cspd_get_property_type(f, &mut vt), E_INVALIDARG);
                assert_eq!(cspd_get_display_name(f, &mut s_out), E_INVALIDARG);
                assert!(s_out.is_null());
                assert_eq!(cspd_get_default_column_width(f, &mut u32v), E_INVALIDARG);
                assert_eq!(cspd_get_display_type(f, &mut u32v), E_INVALIDARG);
                assert_eq!(cspd_get_column_state(f, &mut u32v), E_INVALIDARG);
                assert_eq!(cspd_not_impl(f), E_INVALIDARG);
                s_out = 0x1 as LPWSTR;
                assert_eq!(cspd_format_for_display(f, empty_pv.as_ptr(), 0, &mut s_out), E_INVALIDARG);
                assert!(s_out.is_null());
                s_out = 0x1 as LPWSTR;
                assert_eq!(cspd_get_image_ref_for_value(f, empty_pv.as_ptr(), &mut s_out), E_INVALIDARG);
                assert!(s_out.is_null());
            }
            // Tiny pointer never faults.
            let tiny = 4usize as *mut c_void;
            let mut pk = RawPropertyKey::ZERO;
            assert_eq!(cspd_add_ref(tiny), 0);
            assert_eq!(cspd_release(tiny), 0);
            assert_eq!(cspd_get_property_key(tiny, &mut pk), E_INVALIDARG);

            // Final release retires CSPD; stale pointer rejected.
            assert_eq!(com_call_release(pd_raw), 0);
            assert_eq!(cspd_add_ref(pd_raw), 0);
            assert_eq!(cspd_release(pd_raw), 0);
            assert_eq!(cspd_get_property_key(pd_raw, &mut pk), E_INVALIDARG);

            // 2. SPPS forged headers (aligned & +1 unaligned), tiny ptr, cross-interface, stale ptr.
            let mut ps_raw: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, &mut ps_raw),
                S_OK
            );
            let mut init_file_raw: *mut c_void = null_mut();
            let mut init_keys_raw: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ps_raw, &IID_IINITIALIZE_WITH_FILE, &mut init_file_raw), S_OK);
            assert_eq!(
                com_call_qi(
                    ps_raw,
                    &IID_IINITIALIZE_WITH_FILE_AND_PROPERTY_KEYS,
                    &mut init_keys_raw,
                ),
                S_OK
            );

            let path_w = strings::to_wide_z("C:\\Sync\\a.txt");
            let mut forged_spps = [0u8; 48];
            for off in [0usize, 1usize] {
                forged_spps.fill(0);
                std::ptr::copy_nonoverlapping(
                    ps_raw.cast::<u8>(),
                    forged_spps.as_mut_ptr().add(off),
                    SPPS_HEADER_BYTES,
                );
                let f_store = forged_spps.as_mut_ptr().add(off).cast::<c_void>();
                let f_file = forged_spps
                    .as_mut_ptr()
                    .add(off + size_of::<usize>())
                    .cast::<c_void>();
                let f_keys = forged_spps
                    .as_mut_ptr()
                    .add(off + 2 * size_of::<usize>())
                    .cast::<c_void>();
                let mut out: *mut c_void = 0x1 as *mut c_void;
                let mut cnt: u32 = 9;
                let mut pv = OwnedPropVariant::empty();
                assert_eq!(spps_store_add_ref(f_store), 0);
                assert_eq!(spps_store_release(f_store), 0);
                assert_eq!(spps_store_qi(f_store, &IID_IUnknown, &mut out), E_INVALIDARG);
                assert!(out.is_null());
                assert_eq!(spps_get_count(f_store, &mut cnt), E_INVALIDARG);
                assert_eq!(cnt, 0);
                assert_eq!(spps_get_at(f_store, 0, &mut pk), E_INVALIDARG);
                assert_eq!(
                    spps_get_value(f_store, &PKEY_STORAGE_PROVIDER_FULLY_QUALIFIED_ID, pv.as_mut_ptr()),
                    E_INVALIDARG
                );
                assert_eq!(
                    spps_set_value(f_store, &PKEY_STORAGE_PROVIDER_FULLY_QUALIFIED_ID, pv.as_ptr()),
                    E_INVALIDARG
                );
                assert_eq!(spps_commit(f_store), E_INVALIDARG);

                assert_eq!(spps_init_file_add_ref(f_file), 0);
                assert_eq!(spps_init_file_release(f_file), 0);
                assert_eq!(spps_initialize(f_file, path_w.as_ptr(), 0), E_INVALIDARG);

                assert_eq!(spps_init_keys_add_ref(f_keys), 0);
                assert_eq!(spps_init_keys_release(f_keys), 0);
                assert_eq!(
                    spps_initialize_with_property_keys(f_keys, path_w.as_ptr(), 0, null(), 0),
                    E_INVALIDARG
                );
            }

            // Tiny non-null pointer must never underflow slot offset subtraction.
            assert_eq!(spps_init_file_add_ref(4usize as *mut c_void), 0);
            assert_eq!(spps_init_file_release(4usize as *mut c_void), 0);
            assert_eq!(spps_init_keys_add_ref(8usize as *mut c_void), 0);
            assert_eq!(spps_init_keys_release(8usize as *mut c_void), 0);
            assert_eq!(spps_initialize(4usize as *mut c_void, path_w.as_ptr(), 0), E_INVALIDARG);
            assert_eq!(
                spps_initialize_with_property_keys(8usize as *mut c_void, path_w.as_ptr(), 0, null(), 0),
                E_INVALIDARG
            );

            // Cross-interface confusion rejected cleanly.
            let mut cnt: u32 = 9;
            assert_eq!(spps_initialize(ps_raw, path_w.as_ptr(), 0), E_INVALIDARG);
            assert_eq!(
                spps_initialize_with_property_keys(ps_raw, path_w.as_ptr(), 0, null(), 0),
                E_INVALIDARG
            );
            assert_eq!(spps_get_count(init_file_raw, &mut cnt), E_INVALIDARG);
            assert_eq!(spps_commit(init_file_raw), E_INVALIDARG);
            assert_eq!(
                spps_initialize_with_property_keys(init_file_raw, path_w.as_ptr(), 0, null(), 0),
                E_INVALIDARG
            );

            // Release all refs -> stale pointers across all 3 interfaces rejected.
            assert_eq!(com_call_release(init_keys_raw), 2);
            assert_eq!(com_call_release(init_file_raw), 1);
            assert_eq!(com_call_release(ps_raw), 0);
            assert_eq!(spps_store_add_ref(ps_raw), 0);
            assert_eq!(spps_store_release(ps_raw), 0);
            assert_eq!(spps_init_file_add_ref(init_file_raw), 0);
            assert_eq!(spps_init_keys_release(init_keys_raw), 0);
            assert_eq!(spps_get_count(ps_raw, &mut cnt), E_INVALIDARG);
            assert_eq!(spps_initialize(init_file_raw, path_w.as_ptr(), 0), E_INVALIDARG);
        }
    }

    #[test]
    fn overlapping_outputs_and_unaligned_checked_io() {
        let _guard = sync_root_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Overlap riid and ppv in factories -> E_INVALIDARG, riid bytes preserved.
            let mut iid_buf = IID_IPROPERTY_STORE;
            let orig_iid = iid_buf;
            let iid_ptr: *mut Guid = &raw mut iid_buf;
            assert_eq!(
                CreateStorageProviderPropertyStore(
                    iid_ptr.cast_const(),
                    iid_ptr.cast::<u8>().add(4).cast::<*mut c_void>(),
                ),
                E_INVALIDARG
            );
            assert_eq!(iid_buf, orig_iid);

            let prov = strings::to_wide_z("OverlapProv");
            let mut cspd_iid = IID_IPROPERTY_DESCRIPTION;
            let orig_cspd_iid = cspd_iid;
            let cspd_iid_ptr: *mut Guid = &raw mut cspd_iid;
            assert_eq!(
                CustomStatePropertyDescription_CreateWithStateIdentifier(
                    prov.as_ptr(),
                    1,
                    cspd_iid_ptr.cast_const(),
                    cspd_iid_ptr.cast::<u8>().add(2).cast::<*mut c_void>(),
                ),
                E_INVALIDARG
            );
            assert_eq!(cspd_iid, orig_cspd_iid);

            let mut prov_mut = strings::to_wide_z("OverlapProviderName");
            let prov_orig = prov_mut.clone();
            let prov_mut_ptr = prov_mut.as_mut_ptr();
            assert_eq!(
                CustomStatePropertyDescription_CreateWithStateIdentifier(
                    prov_mut_ptr.cast_const(),
                    1,
                    &IID_IPROPERTY_DESCRIPTION,
                    prov_mut_ptr.cast::<u8>().add(2).cast::<*mut c_void>(),
                ),
                E_INVALIDARG
            );
            assert_eq!(prov_mut, prov_orig);

            // Overlap ppv with item_property_store in CreateWithItemPropertyStore -> E_INVALIDARG.
            let mem_store = create_memory_store().expect("mem_store");
            let orig_vtbl = mem_store.as_ptr().cast::<usize>().read_unaligned();
            assert_eq!(
                CustomStatePropertyDescription_CreateWithItemPropertyStore(
                    mem_store.as_ptr(),
                    0,
                    &IID_IPROPERTY_DESCRIPTION,
                    mem_store.as_ptr().cast::<*mut c_void>(),
                ),
                E_INVALIDARG
            );
            assert_eq!(mem_store.as_ptr().cast::<usize>().read_unaligned(), orig_vtbl);

            // Overlap outputs with live CSPD object header & riid.
            let mut pd_raw: *mut c_void = null_mut();
            assert_eq!(
                CustomStatePropertyDescription_CreateWithStateIdentifier(
                    prov.as_ptr(),
                    17,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut pd_raw,
                ),
                S_OK
            );
            let cspd_iid_ptr2: *mut Guid = &raw mut cspd_iid;
            assert_eq!(
                cspd_qi(pd_raw, cspd_iid_ptr2.cast_const(), cspd_iid_ptr2.cast::<*mut c_void>()),
                E_INVALIDARG
            );
            assert_eq!(cspd_iid, orig_cspd_iid);
            assert_eq!(
                cspd_qi(pd_raw, &IID_IUnknown, pd_raw.cast::<*mut c_void>()),
                E_INVALIDARG
            );
            assert_eq!(
                cspd_get_property_key(pd_raw, pd_raw.cast::<RawPropertyKey>()),
                E_INVALIDARG
            );
            assert_eq!(
                cspd_get_property_type(pd_raw, pd_raw.cast::<u16>()),
                E_INVALIDARG
            );
            assert_eq!(
                cspd_get_display_name(pd_raw, pd_raw.cast::<LPWSTR>()),
                E_INVALIDARG
            );
            // Live CSPD header must still be intact after rejected overlapping calls.
            let mut pk = RawPropertyKey::ZERO;
            assert_eq!(com_call_slot(pd_raw, 3, (&raw mut pk) as u64, 0, 0), S_OK);
            assert_eq!(pk.pid, 17);
            assert_eq!(com_call_release(pd_raw), 0);

            // Overlap outputs with live SPPS header & key_ptr + unaligned SetValue/GetValue.
            let shared = Arc::new(Mutex::new(MockSyncState::default()));
            let _reg = ScopedSyncRootReg::register(Arc::clone(&shared));
            let mut ps_raw: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, &mut ps_raw),
                S_OK
            );
            let ps = ComPtr::from_raw(ps_raw).expect("ps");
            let init_file = ps.query_interface(&IID_IINITIALIZE_WITH_FILE).unwrap();
            let path_w = strings::to_wide_z("C:\\Sync\\align.bin");
            assert_eq!(
                com_call_slot(init_file.as_ptr(), 3, path_w.as_ptr() as u64, 2, 0),
                S_OK
            );

            let iid_ptr2: *mut Guid = &raw mut iid_buf;
            assert_eq!(
                spps_store_qi(ps.as_ptr(), iid_ptr2.cast_const(), iid_ptr2.cast::<*mut c_void>()),
                E_INVALIDARG
            );
            assert_eq!(iid_buf, orig_iid);
            assert_eq!(
                spps_store_qi(ps.as_ptr(), &IID_IUnknown, ps.as_ptr().cast::<*mut c_void>()),
                E_INVALIDARG
            );
            assert_eq!(
                spps_get_count(ps.as_ptr(), ps.as_ptr().cast::<u32>()),
                E_INVALIDARG
            );
            assert_eq!(
                spps_get_at(ps.as_ptr(), 0, ps.as_ptr().cast::<RawPropertyKey>()),
                E_INVALIDARG
            );

            // Overlap key_ptr and pv_out in GetValue -> E_INVALIDARG, key_ptr untouched.
            let mut overlap = [0u8; 40];
            let k1 = RawPropertyKey::new(guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"), 91);
            let ov_base = overlap.as_mut_ptr();
            ov_base.add(4).cast::<RawPropertyKey>().write_unaligned(k1);
            assert_eq!(
                spps_get_value(
                    ps.as_ptr(),
                    ov_base.add(4).cast::<RawPropertyKey>().cast_const(),
                    ov_base,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                overlap.as_ptr().add(4).cast::<RawPropertyKey>().read_unaligned(),
                k1
            );
            assert_eq!(
                spps_get_value(ps.as_ptr(), &k1, ps.as_ptr().cast::<u8>()),
                E_INVALIDARG
            );

            // Unaligned SetValue + unaligned GetValue with canary bytes.
            let mut key_buf = [0x33u8; size_of::<RawPropertyKey>() + 2];
            key_buf.as_mut_ptr().add(1).cast::<RawPropertyKey>().write_unaligned(k1);
            let mut pv_in_buf = [0x44u8; PROPVARIANT_BYTES + 2];
            let mut pv_src = OwnedPropVariant::empty();
            pv_src.raw[0] = VT_UI4 as u64;
            pv_src.raw[1] = 0x1234_5678;
            std::ptr::copy_nonoverlapping(pv_src.as_ptr(), pv_in_buf.as_mut_ptr().add(1), PROPVARIANT_BYTES);
            assert_eq!(
                spps_set_value(
                    ps.as_ptr(),
                    key_buf.as_ptr().add(1).cast::<RawPropertyKey>(),
                    pv_in_buf.as_ptr().add(1),
                ),
                S_OK
            );
            let mut pv_out_buf = [0x77u8; PROPVARIANT_BYTES + 2];
            assert_eq!(
                spps_get_value(
                    ps.as_ptr(),
                    key_buf.as_ptr().add(1).cast::<RawPropertyKey>(),
                    pv_out_buf.as_mut_ptr().add(1),
                ),
                S_OK
            );
            assert_eq!((pv_out_buf[0], pv_out_buf[PROPVARIANT_BYTES + 1]), (0x77, 0x77));
            let got_vt = pv_out_buf.as_ptr().add(1).cast::<u16>().read_unaligned();
            let got_val = pv_out_buf.as_ptr().add(9).cast::<u32>().read_unaligned();
            assert_eq!((got_vt, got_val), (VT_UI4, 0x1234_5678));
        }
    }

    #[test]
    fn reentrant_final_release_callback_revalidation_and_rollback() {
        let _guard = sync_root_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let k1 = RawPropertyKey::new(guid("33333333-4444-5555-6666-777777777777"), 1);
            let k2 = RawPropertyKey::new(guid("33333333-4444-5555-6666-777777777777"), 2);
            let shared = Arc::new(Mutex::new(MockSyncState {
                provider_values: vec![(k1, 101), (k2, 202)],
                ..Default::default()
            }));
            let _reg = ScopedSyncRootReg::register(Arc::clone(&shared));

            // 1. Reentrant final Release on CSPD during GetDisplayName callback.
            let prov = strings::to_wide_z("ReenterProv");
            let mut pd_raw: *mut c_void = null_mut();
            assert_eq!(
                CustomStatePropertyDescription_CreateWithStateIdentifier(
                    prov.as_ptr(),
                    13,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut pd_raw,
                ),
                S_OK
            );
            shared.lock().unwrap().release_cspd_in_display_name = Some(pd_raw as usize);
            let mut disp_name: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(pd_raw, 6, (&raw mut disp_name) as u64, 0, 0),
                S_OK
            );
            assert!(!disp_name.is_null());
            let disp_u = read_wide_z_bounded(disp_name, MAX_WIDE_UNITS).unwrap();
            assert_eq!(
                String::from_utf16_lossy(&disp_u[..disp_u.len() - 1]),
                "State-13@ReenterProv"
            );
            CoTaskMemFree(disp_name.cast());
            {
                let st = shared.lock().unwrap();
                assert_eq!(st.cspd_release1_ret, Some(0));
                assert_eq!(st.cspd_release2_ret, Some(0));
                assert_eq!(st.cspd_post_release_key_hr, Some(E_INVALIDARG));
            }
            assert_eq!(cspd_release(pd_raw), 0);

            // 2. Reentrant final Release on SPPS during RetrieveProperties + during Commit.
            let mut ps_raw: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, &mut ps_raw),
                S_OK
            );
            let mut if_file_raw: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ps_raw, &IID_IINITIALIZE_WITH_FILE, &mut if_file_raw), S_OK);
            let path_w = strings::to_wide_z("C:\\Sync\\reenter.bin");
            assert_eq!(com_call_slot(if_file_raw, 3, path_w.as_ptr() as u64, 2, 0), S_OK);
            assert_eq!(com_call_release(if_file_raw), 1);

            shared.lock().unwrap().release_spps_in_retrieve = Some(ps_raw as usize);
            let mut pv2 = OwnedPropVariant::empty();
            assert_eq!(
                com_call_slot(
                    ps_raw,
                    5,
                    std::ptr::from_ref(&k2) as u64,
                    pv2.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!((pv2.vt(), pv2.raw[1] as u32), (VT_UI4, 202));
            {
                let st = shared.lock().unwrap();
                assert_eq!(st.spps_retrieve_release1_ret, Some(0));
                assert_eq!(st.spps_retrieve_release2_ret, Some(0));
            }
            assert_eq!(spps_store_release(ps_raw), 0);

            // 3. Reentrant final Release during SppsObj::drop teardown (prop_handler->Release).
            let mut ps_td: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, &mut ps_td),
                S_OK
            );
            let mut if_td: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ps_td, &IID_IINITIALIZE_WITH_FILE, &mut if_td), S_OK);
            assert_eq!(com_call_slot(if_td, 3, path_w.as_ptr() as u64, 2, 0), S_OK);
            assert_eq!(com_call_release(if_td), 1);
            shared.lock().unwrap().reenter_spps_in_ph_release = Some(ps_td as usize);
            assert_eq!(com_call_release(ps_td), 0);
            {
                let st = shared.lock().unwrap();
                assert!(st.teardown_reentered);
                assert_eq!(st.teardown_release_ret, 0);
                assert_eq!(st.teardown_addref_ret, 0);
                assert_eq!(st.teardown_get_count_hr, E_INVALIDARG);
            }

            // 4. Reentrant final Release during Commit -> SaveProperties.
            let mut ps_cm: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, &mut ps_cm),
                S_OK
            );
            let mut if_cm: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ps_cm, &IID_IINITIALIZE_WITH_FILE, &mut if_cm), S_OK);
            assert_eq!(com_call_slot(if_cm, 3, path_w.as_ptr() as u64, 2, 0), S_OK);
            assert_eq!(com_call_release(if_cm), 1);
            shared.lock().unwrap().release_spps_in_save = Some(ps_cm as usize);
            assert_eq!(com_call_slot(ps_cm, 7, 0, 0, 0), S_OK);
            assert_eq!(spps_store_release(ps_cm), 0);

            // 5. Post-callback output pointer revalidation + rollback (VirtualProtect PAGE_NOACCESS).
            let page = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!page.is_null());

            // 5a. CSPD::GetDisplayName revalidates ppsz_name after callback and frees string on E_POINTER.
            let mut pd_prot: *mut c_void = null_mut();
            assert_eq!(
                CustomStatePropertyDescription_CreateWithStateIdentifier(
                    prov.as_ptr(),
                    21,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut pd_prot,
                ),
                S_OK
            );
            shared.lock().unwrap().protect_page_in_display_name = Some(page as usize);
            assert_eq!(
                com_call_slot(pd_prot, 6, page as u64, 0, 0),
                E_POINTER
            );
            assert_eq!(com_call_release(pd_prot), 0);

            let mut old_prot = 0u32;
            assert_ne!(VirtualProtect(page, PAGE_STRIDE, PAGE_READWRITE, &mut old_prot), 0);

            // 5b. SPPS::GetValue revalidates pv_out after RetrieveProperties and does NOT cache on E_POINTER.
            let mut ps_prot: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, &mut ps_prot),
                S_OK
            );
            let ps_prot_guard = ComPtr::from_raw(ps_prot).expect("ps_prot");
            let if_prot = ps_prot_guard.query_interface(&IID_IINITIALIZE_WITH_FILE).unwrap();
            assert_eq!(com_call_slot(if_prot.as_ptr(), 3, path_w.as_ptr() as u64, 0, 0), S_OK);
            let prev_calls = shared.lock().unwrap().retrieve_calls;
            shared.lock().unwrap().protect_page_in_retrieve = Some(page as usize);
            assert_eq!(
                com_call_slot(
                    ps_prot_guard.as_ptr(),
                    5,
                    std::ptr::from_ref(&k2) as u64,
                    page as u64,
                    0,
                ),
                E_POINTER
            );
            assert_eq!(shared.lock().unwrap().retrieve_calls, prev_calls + 1);
            // Verify k2 was NOT cached when pv_out revalidation failed.
            let mut valid_pv = OwnedPropVariant::empty();
            assert_eq!(
                com_call_slot(
                    ps_prot_guard.as_ptr(),
                    5,
                    std::ptr::from_ref(&k2) as u64,
                    valid_pv.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(shared.lock().unwrap().retrieve_calls, prev_calls + 2);
            assert_eq!((valid_pv.vt(), valid_pv.raw[1] as u32), (VT_UI4, 202));

            // 5c. CreateWithItemPropertyStore revalidates ppv after guest GetValue protects page.
            assert_ne!(VirtualProtect(page, PAGE_STRIDE, PAGE_READWRITE, &mut old_prot), 0);
            struct ProtStoreInner {
                inner: GuardedComPtr,
                page_to_protect: usize,
            }
            static PROT_STORE_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
            unsafe extern "win64" fn prot_store_qi(
                this: *mut ComObj<ProtStoreInner>,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                write_null_out(ppv);
                if read_guid(riid) == Some(IID_IUnknown)
                    || read_guid(riid) == Some(IID_IPROPERTY_STORE)
                {
                    com_add_ref(this);
                    ppv.write_unaligned(this.cast());
                    S_OK
                } else {
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn prot_store_addref(this: *mut ComObj<ProtStoreInner>) -> u32 {
                com_add_ref(this)
            }
            unsafe extern "win64" fn prot_store_release(this: *mut ComObj<ProtStoreInner>) -> u32 {
                com_release(this)
            }
            unsafe extern "win64" fn prot_store_stub(_this: *mut ComObj<ProtStoreInner>) -> HRESULT {
                E_NOTIMPL
            }
            unsafe extern "win64" fn prot_store_get_value(
                this: *mut ComObj<ProtStoreInner>,
                key: *const RawPropertyKey,
                pv: *mut u8,
            ) -> HRESULT {
                let inner = ComObj::inner(this);
                let mut old = 0u32;
                let _ = VirtualProtect(
                    inner.page_to_protect as *mut c_void,
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old,
                );
                call_com_hr(inner.inner.as_ptr(), 5, &[key as u64, pv as u64])
            }
            let prot_vtbl = register_vtable_once(&PROT_STORE_VTBL, || {
                [
                    prot_store_qi as *const () as usize,
                    prot_store_addref as *const () as usize,
                    prot_store_release as *const () as usize,
                    prot_store_stub as *const () as usize,
                    prot_store_stub as *const () as usize,
                    prot_store_get_value as *const () as usize,
                    prot_store_stub as *const () as usize,
                    prot_store_stub as *const () as usize,
                ]
            });
            let backing = create_memory_store().expect("backing");
            set_store_pv(&backing, PKEY_STORAGE_PROVIDER_FULLY_QUALIFIED_ID, &make_lpwstr_pv("P"));
            set_store_pv(&backing, PKEY_ITEM_CUSTOM_STATE_STATE_LIST, &make_lpwstr_pv("3"));
            set_store_pv(&backing, PKEY_ITEM_CUSTOM_STATE_VALUES, &make_lpwstr_pv("V"));
            set_store_pv(&backing, PKEY_ITEM_CUSTOM_STATE_ICON_REFERENCES, &make_lpwstr_pv("I"));
            let prot_store = ComObj::new(
                prot_vtbl,
                ProtStoreInner {
                    inner: backing,
                    page_to_protect: page as usize,
                },
            );
            let cspd_before = LIVE_CSPD.lock().unwrap_or_else(|e| e.into_inner()).len();
            assert_eq!(
                CustomStatePropertyDescription_CreateWithItemPropertyStore(
                    prot_store.cast(),
                    0,
                    &IID_IPROPERTY_DESCRIPTION,
                    page.cast::<*mut c_void>(),
                ),
                E_POINTER
            );
            assert_eq!(LIVE_CSPD.lock().unwrap_or_else(|e| e.into_inner()).len(), cspd_before);
            assert_eq!(com_release(prot_store), 0);
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);

            // 6. State rollback on failed Initialize and failed InitializeFileWithPropertyKeys.
            let mut ps_rb_raw: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, &mut ps_rb_raw),
                S_OK
            );
            let ps_rb = ComPtr::from_raw(ps_rb_raw).expect("ps_rb");
            let if_rb = ps_rb.query_interface(&IID_IINITIALIZE_WITH_FILE).unwrap();
            let ik_rb = ps_rb
                .query_interface(&IID_IINITIALIZE_WITH_FILE_AND_PROPERTY_KEYS)
                .unwrap();

            // Failed InitializeFileWithPropertyKeys rolls back uninitialized store.
            shared.lock().unwrap().fail_retrieve_hr = Some(E_FAIL);
            let hr_fail_ik = crate::com::com_call_slot_raw(
                ik_rb.as_ptr(),
                3,
                &[path_w.as_ptr() as u64, 2, std::ptr::from_ref(&k1) as u64, 1],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_fail_ik, E_FAIL);
            shared.lock().unwrap().fail_retrieve_hr = None;
            let mut cnt = 99u32;
            assert_eq!(
                com_call_slot(ps_rb.as_ptr(), 3, (&raw mut cnt) as u64, 0, 0),
                E_UNEXPECTED
            );

            // Succeed read-only init + cache k1, then fail re-init with STGM_READWRITE on new path:
            // read-only mode & cached k1 must remain intact!
            assert_eq!(
                crate::com::com_call_slot_raw(
                    ik_rb.as_ptr(),
                    3,
                    &[path_w.as_ptr() as u64, 0, std::ptr::from_ref(&k1) as u64, 1],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let other_path = strings::to_wide_z("C:\\Sync\\failed_new.bin");
            shared.lock().unwrap().fail_get_handler_hr = Some(E_FAIL);
            assert_eq!(
                com_call_slot(if_rb.as_ptr(), 3, other_path.as_ptr() as u64, 2, 0),
                E_FAIL
            );
            shared.lock().unwrap().fail_get_handler_hr = None;
            // Mode must NOT have been mutated to STGM_READWRITE.
            assert_eq!(com_call_slot(ps_rb.as_ptr(), 7, 0, 0, 0), STG_E_ACCESSDENIED);
            let mut pv_k1 = OwnedPropVariant::empty();
            assert_eq!(
                com_call_slot(
                    ps_rb.as_ptr(),
                    5,
                    std::ptr::from_ref(&k1) as u64,
                    pv_k1.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!((pv_k1.vt(), pv_k1.raw[1] as u32), (VT_UI4, 101));
        }
    }

    #[test]
    fn bounded_live_registry_enforces_cap_and_cleans_up() {
        let _guard = sync_root_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. CSPD bounded registry cap.
            let base_cspd = LIVE_CSPD.lock().unwrap_or_else(|e| e.into_inner()).len();
            let prov = strings::to_wide_z("CapProv");
            let mut cspd_objs = Vec::with_capacity(MAX_LIVE_OBJECTS);
            for i in 0..(MAX_LIVE_OBJECTS - base_cspd) {
                let mut raw: *mut c_void = null_mut();
                assert_eq!(
                    CustomStatePropertyDescription_CreateWithStateIdentifier(
                        prov.as_ptr(),
                        i as u32,
                        &IID_IPROPERTY_DESCRIPTION,
                        &mut raw,
                    ),
                    S_OK
                );
                cspd_objs.push(raw);
            }
            let mut overflow_cspd: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(
                CustomStatePropertyDescription_CreateWithStateIdentifier(
                    prov.as_ptr(),
                    9999,
                    &IID_IPROPERTY_DESCRIPTION,
                    &mut overflow_cspd,
                ),
                E_OUTOFMEMORY
            );
            assert!(overflow_cspd.is_null());
            for raw in cspd_objs {
                assert_eq!(com_call_release(raw), 0);
            }
            assert_eq!(LIVE_CSPD.lock().unwrap_or_else(|e| e.into_inner()).len(), base_cspd);

            // 2. SPPS bounded registry cap.
            let base_spps = LIVE_SPPS.lock().unwrap_or_else(|e| e.into_inner()).len();
            let mut spps_objs = Vec::with_capacity(MAX_LIVE_OBJECTS);
            for _ in 0..(MAX_LIVE_OBJECTS - base_spps) {
                let mut raw: *mut c_void = null_mut();
                assert_eq!(
                    CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, &mut raw),
                    S_OK
                );
                spps_objs.push(raw);
            }
            let mut overflow_spps: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(
                CreateStorageProviderPropertyStore(&IID_IPROPERTY_STORE, &mut overflow_spps),
                E_OUTOFMEMORY
            );
            assert!(overflow_spps.is_null());
            for raw in spps_objs {
                assert_eq!(com_call_release(raw), 0);
            }
            assert_eq!(LIVE_SPPS.lock().unwrap_or_else(|e| e.into_inner()).len(), base_spps);
        }
    }
}
