//! Verified `windows.storage.dll` cached-item, collection-factory, desktop-folder,
//! filesystem-folder, and file-enumerator exports:
//! - `CCachedShellItem_CreateInstance` (Win11 `#99`, RVA `0x1e9ce0`)
//! - `CCollectionFactory_CreateInstance` (Win11 `#104`, RVA `0x312860`)
//! - `CDesktopFolder_CreateInstanceWithBindContext` (Win11 `#105`, RVA `0x133b50`)
//! - `CFSFolder_CreateFolder` (Win11 `#109`, RVA `0xcd90`)
//! - `STORAGE_CEnumFiles_CreateInstance` (Win11 `#536`, RVA `0x51e9d0` -> `0x4b1a0`)
//!
//! All 5 exports are named-only (`-`) Wine 12 `windows.storage.spec` stubs.
//! ABI, signatures, QITABs, vtable layouts, GUIDs, struct sizes, and return
//! codes were verified read-only via `xcrun llvm-objdump -p/-s/-d` against the
//! verified x64 `windows.storage.dll` reference, backed by existing guest-local
//! providers (`shell32`, `propsys`, `ole32`, `combase`, `kernel32::file`, `crate::path`).

use crate::com::{
    com_call_qi, com_call_slot, com_call_slot_raw, guid, read_guid, register_vtable_once,
    write_guid, write_null_out, Guid, IID_IPersist, IID_IPersistIDList, IID_IShellItem,
    IID_IShellItem2, IID_IUnknown,
};
use crate::kernel32::file::{FindClose, FindFirstFileW, FindNextFileW, GetFileAttributesW};
use crate::kernel32::memory::read_terminated_text;
use crate::kernel32::process::GetLastError;
use crate::misc::combase::interface;
use crate::misc::ole32::{CoTaskMemAlloc, PropVariantClear};
use crate::misc::shell32;
use crate::strings::to_wide_z;
use crate::types::{
    err, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE,
    HRESULT, INVALID_HANDLE_VALUE, LPCWSTR, S_FALSE, S_OK,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// Standard HRESULTs verified from windows.storage.dll disassembly.
const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const ERROR_DIRECTORY: u32 = 267;
const MAX_WIDE_INPUT: usize = 32_768;

// Verified Windows CLSIDs / IIDs from windows.storage.dll QITABs and .rdata.
const CLSID_SHELL_DESKTOP: Guid = guid("00021400-0000-0000-c000-000000000046");
const CLSID_FS_FOLDER: Guid = guid("f3364ba0-65b9-11ce-a9ba-00aa004ae837");

const IID_IBIND_CTX: Guid = guid("0000000e-0000-0000-c000-000000000046");
const IID_IOBJECT_WITH_SITE: Guid = guid("fc4801a3-2ba9-11cf-a229-00aa003d7352");
const IID_IPERSIST_FOLDER3: Guid = guid("cef04fdf-fe72-11d2-87a5-00c04f6837cf");
const IID_IPARENT_AND_ITEM: Guid = guid("b3a4b685-b685-4805-99d9-5dead2873236");
const IID_IPROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
const IID_IPROPERTY_STORE_CACHE: Guid = guid("3017056d-9a91-4e90-937d-746c72abbf4f");
/// `CCachedShellItem` offset-0 QITAB (`0x180647008` -> `0x1806b6278`).
const IID_IPROPERTY_VALUE_PROVIDER: Guid = guid("2ad6c81c-42dc-46b8-931b-ee0db2a20d1b");
/// `CCollectionFactory` QITAB (`0x180690e10` -> `0x1806b70b0`).
const IID_ICOLLECTION_FACTORY: Guid = guid("56028b02-396d-4bf4-ad8d-03494890aee0");
/// `CCollectionFactory::CreateCollection` target interface (`0x1801d2839` -> `0x1806bf728`).
const IID_IITEM_COLLECTION_INIT: Guid = guid("1f074b83-6468-453b-82ab-1f4889934437");
/// `CEnumFiles` QITAB (`0x180648f08` -> `0x1806b0f90`).
const IID_IENUM_FILES: Guid = guid("4e31e71d-945b-471d-88a9-061b207facaa");

// Verified struct sizes from windows.storage.dll disassembly.
const PROPERTYKEY_SIZE: usize = 20;
const PROPVARIANT_SIZE: usize = 24;
const PERSIST_FOLDER_TARGET_INFO_SIZE: usize = 1056; // 0x420 (`0x180150225..0x1801502cb`)
const WIN32_FIND_DATAW_SIZE: usize = 592; // 0x250
const FIND_DATA_EX_SIZE: usize = 616; // 0x268 (`0x1801f6097`, `0x18004cc6a`)

// Verified `CEnumFiles` info-class constants (`0x1802c69c0`).
const FILE_FULL_DIRECTORY_INFORMATION: u32 = 0x02;
const FILE_BOTH_DIRECTORY_INFORMATION: u32 = 0x03;
const FILE_ID_BOTH_DIRECTORY_INFORMATION: u32 = 0x25;

// `PSC_STATE` values from `propsys.idl` / `0x1804cb963`.
const PSC_NORMAL: u32 = 0;
const PSC_NOTINSOURCE: u32 = 2;

// `PROPVARIANT` VT tags.
const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_BOOL: u16 = 11;
const VT_UI4: u16 = 19;
const VT_UI8: u16 = 21;
const VT_LPWSTR: u16 = 31;
const VT_FILETIME: u16 = 64;
const VT_CLSID: u16 = 72;

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

// ---------------------------------------------------------------------------
// Checked unaligned guest memory & executable COM slot validation helpers
// ---------------------------------------------------------------------------

#[inline]
unsafe fn prepare_out_ptr<T>(ppv: *mut *mut T) -> Result<(), HRESULT> {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return Err(E_POINTER);
    }
    write_null_out(ppv);
    Ok(())
}

#[inline]
unsafe fn read_guid_checked(riid: *const Guid) -> Option<Guid> {
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return None;
    }
    read_guid(riid)
}

#[inline]
fn bytes_readable(ptr: *const u8, len: usize) -> bool {
    !ptr.is_null() && shell32::accessible(ptr, len, false)
}

#[inline]
fn bytes_writable(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null() && shell32::accessible(ptr, len, true)
}

/// Validate that `obj` has executable vtable slots for every index in `slots`.
unsafe fn validate_slots(obj: *mut c_void, slots: &[usize]) -> Result<(), HRESULT> {
    if obj.is_null() {
        return Err(E_POINTER);
    }
    for &slot in slots {
        interface::method(obj, slot)?;
    }
    Ok(())
}

/// Owned COM interface pointer that validates executable `AddRef`/`Release` slots
/// via `combase::interface::method` before invoking guest callbacks.
struct GuardedComPtr(*mut c_void);

unsafe impl Send for GuardedComPtr {}
unsafe impl Sync for GuardedComPtr {}

impl GuardedComPtr {
    /// Validate `AddRef` (slot 1) and `Release` (slot 2), then retain `raw`.
    unsafe fn retain(raw: *mut c_void) -> Result<Self, HRESULT> {
        let addref = interface::method(raw, 1)?;
        interface::method(raw, 2)?;
        crate::call_guest8(addref, raw as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Self(raw))
    }

    /// Take ownership of an already-AddRef'd pointer after validating `Release` (slot 2).
    unsafe fn from_raw(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_FAIL);
        }
        interface::method(raw, 2)?;
        Ok(Self(raw))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    #[inline]
    fn into_raw(self) -> *mut c_void {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }
}

impl Drop for GuardedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if let Ok(release) = interface::method(self.0, 2) {
                    crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

/// Validate `QueryInterface` (slot 0) on `obj`, invoke it for `iid`, and wrap
/// the returned pointer in [`GuardedComPtr`] after validating `Release` (slot 2).
unsafe fn guarded_qi(obj: *mut c_void, iid: &Guid) -> Result<GuardedComPtr, HRESULT> {
    interface::method(obj, 0)?;
    let mut out: *mut c_void = null_mut();
    let hr = com_call_qi(obj, iid, &mut out);
    if hr < 0 {
        return Err(hr);
    }
    if out.is_null() {
        return Err(E_NOINTERFACE);
    }
    GuardedComPtr::from_raw(out)
}

/// Validate `obj` as an `IBindCtx` by verifying `QI`/`Release`/`GetBindOptions`
/// (slot 7) and probing `GetBindOptions` with `cbStruct = 16`.
unsafe fn validate_bind_ctx(pbc: *mut c_void) -> Result<(), HRESULT> {
    let ctx = guarded_qi(pbc, &IID_IBIND_CTX)?;
    let get_opts = interface::method(ctx.as_ptr(), 7)?;
    let mut bo = [0u32; 4]; // BIND_OPTS: cbStruct, grfFlags, grfMode, dwTickCountDeadline
    bo[0] = 16;
    let hr = crate::call_guest8(
        get_opts,
        ctx.as_ptr() as u64,
        bo.as_mut_ptr() as u64,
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
    Ok(())
}

/// Checked read of a PIDL's raw bytes (including the 2-byte zero terminator).
unsafe fn read_pidl_bytes_checked(pidl: *const u8) -> Option<Vec<u8>> {
    if pidl.is_null() {
        return None;
    }
    let mut total = 0usize;
    loop {
        if !bytes_readable(pidl.add(total), 2) {
            return None;
        }
        let cb = pidl.add(total).cast::<u16>().read_unaligned() as usize;
        if cb == 0 {
            total = total.checked_add(2)?;
            break;
        }
        if cb < 2 || total.checked_add(cb)? > 65_536 {
            return None;
        }
        if !bytes_readable(pidl.add(total), cb) {
            return None;
        }
        total += cb;
    }
    let mut out = vec![0u8; total];
    std::ptr::copy_nonoverlapping(pidl, out.as_mut_ptr(), total);
    Some(out)
}

unsafe fn alloc_cotask_bytes(data: &[u8]) -> *mut u8 {
    let mem = CoTaskMemAlloc(data.len()) as *mut u8;
    if mem.is_null() {
        return null_mut();
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), mem, data.len());
    mem
}

fn is_drive_rooted(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// Normalize a guest-local Windows path or search pattern, rejecting UNC,
/// network, device (`\\.\`), and relative paths.
fn normalize_local_path(raw: &str, allow_wildcards: bool) -> Result<String, HRESULT> {
    if raw.is_empty() {
        return Err(E_INVALIDARG);
    }
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if is_drive_rooted(rest) {
            rest
        } else {
            return Err(E_ACCESSDENIED);
        }
    } else if raw.starts_with(r"\\") || raw.starts_with("//") {
        return Err(E_ACCESSDENIED);
    } else {
        raw
    };
    if !is_drive_rooted(stripped) {
        return Err(E_INVALIDARG);
    }
    for ch in stripped[2..].chars() {
        if (ch as u32) < 0x20 || matches!(ch, '"' | '<' | '>' | '|' | ':') {
            return Err(E_INVALIDARG);
        }
        if !allow_wildcards && matches!(ch, '*' | '?') {
            return Err(E_INVALIDARG);
        }
    }
    let norm = crate::path::normalize(stripped);
    if !is_drive_rooted(&norm) {
        return Err(E_INVALIDARG);
    }
    Ok(norm)
}

// ---------------------------------------------------------------------------
// 1. CCachedShellItem_CreateInstance (`windows.storage.dll` #99, RVA 0x1e9ce0)
// ---------------------------------------------------------------------------

#[repr(C)]
struct CachedShellItemObj {
    vtbl_provider: *const usize, // offset 0: IPropertyValueProvider (6 slots)
    vtbl_item: *const usize,     // IShellItem / IShellItem2 (21 slots)
    vtbl_persist: *const usize,  // IPersist / IPersistIDList (6 slots)
    vtbl_parent: *const usize,   // IParentAndItem (5 slots)
    refs: AtomicU32,
    inner_item: GuardedComPtr, // backing IShellItem2 from shell32::SHCreateItemWithParent
    psf_parent: GuardedComPtr, // retained IShellFolder* (arg1)
    _child_id: GuardedComPtr,  // retained IChildId* (arg2)
    child_pidl: Vec<u8>,       // snapshot of child PIDL from child_id->GetIDList()
    cache_store: GuardedComPtr, // QI'd IID_IPropertyStoreCache (arg3)
    _extra: Option<GuardedComPtr>, // optional retained IUnknown* (arg4, +0xf0)
}

static CACHED_PROVIDER_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static CACHED_ITEM_VTBL: OnceLock<[usize; 21]> = OnceLock::new();
static CACHED_PERSIST_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static CACHED_PARENT_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

impl CachedShellItemObj {
    unsafe fn from_item(p: *mut c_void) -> *mut Self {
        p.cast::<u8>()
            .sub(std::mem::offset_of!(Self, vtbl_item))
            .cast()
    }

    unsafe fn from_persist(p: *mut c_void) -> *mut Self {
        p.cast::<u8>()
            .sub(std::mem::offset_of!(Self, vtbl_persist))
            .cast()
    }

    unsafe fn from_parent(p: *mut c_void) -> *mut Self {
        p.cast::<u8>()
            .sub(std::mem::offset_of!(Self, vtbl_parent))
            .cast()
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if let Err(hr) = prepare_out_ptr(ppv) {
            return hr;
        }
        let Some(iid) = read_guid_checked(riid) else {
            return E_POINTER;
        };
        let ptr: *mut c_void = if iid == IID_IUnknown || iid == IID_IPROPERTY_VALUE_PROVIDER {
            this.cast()
        } else if iid == IID_IShellItem || iid == IID_IShellItem2 {
            std::ptr::addr_of_mut!((*this).vtbl_item).cast()
        } else if iid == IID_IPersist || iid == IID_IPersistIDList {
            std::ptr::addr_of_mut!((*this).vtbl_persist).cast()
        } else if iid == IID_IPARENT_AND_ITEM {
            std::ptr::addr_of_mut!((*this).vtbl_parent).cast()
        } else {
            return E_NOINTERFACE;
        };
        Self::add_ref_impl(this);
        ppv.write_unaligned(ptr);
        S_OK
    }
}

/// Core `CCachedShellItem` property lookup matching `0x1800c9e40` -> `0x1800c73b0`:
/// - `flags & 1 != 0`: cache-only lookup against `cache_store` (`GetState` + `GetValue`).
/// - `(flags & 3) == 0`: cache-first (skipping `PSC_NOTINSOURCE`), falling back to `inner_item`
///   and caching the result via `cache_store->SetValueAndState(key, val, PSC_NORMAL)`.
/// - `(flags & 3) == 2`: bypass cache, read from `inner_item`, and update `cache_store`.
unsafe fn cached_get_property_value_impl(
    obj: *mut CachedShellItemObj,
    key: *const u8,
    flags: u32,
    ppropvar: *mut u8,
) -> HRESULT {
    if !bytes_writable(ppropvar, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    ppropvar.write_bytes(0, PROPVARIANT_SIZE);
    if !bytes_readable(key, PROPERTYKEY_SIZE) {
        return E_POINTER;
    }

    let cache = (*obj).cache_store.as_ptr();
    let cache_only = (flags & 1) != 0;
    let force_refresh = !cache_only && (flags & 2) != 0;

    if !force_refresh {
        let mut state: u32 = PSC_NORMAL;
        let hr_state = match interface::method(cache, 8) {
            Ok(m) => crate::call_guest8(
                m,
                cache as u64,
                key as u64,
                (&mut state as *mut u32) as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT,
            Err(hr) => return hr,
        };
        if hr_state >= 0 && (cache_only || state != PSC_NOTINSOURCE) {
            let get_val = match interface::method(cache, 5) {
                Ok(m) => m,
                Err(hr) => return hr,
            };
            return crate::call_guest8(
                get_val,
                cache as u64,
                key as u64,
                ppropvar as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
        }
        if cache_only {
            return if hr_state < 0 { hr_state } else { E_FAIL };
        }
    }

    // Fallback to backing IShellItem2::GetProperty (slot 13).
    let inner = (*obj).inner_item.as_ptr();
    let hr = com_call_slot(inner, 13, key as u64, ppropvar as u64, 0);
    if hr >= 0 {
        if let Ok(set_vs) = interface::method(cache, 11) {
            let _ = crate::call_guest8(
                set_vs,
                cache as u64,
                key as u64,
                ppropvar as u64,
                PSC_NORMAL as u64,
                0,
                0,
                0,
                0,
            );
        }
    }
    hr
}

// --- IPropertyValueProvider (offset 0, 6 slots) ---

unsafe extern "win64" fn cached_prov_qi(
    this: *mut CachedShellItemObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CachedShellItemObj::qi_impl(this, riid, ppv)
}

unsafe extern "win64" fn cached_prov_add_ref(this: *mut CachedShellItemObj) -> u32 {
    CachedShellItemObj::add_ref_impl(this)
}

unsafe extern "win64" fn cached_prov_release(this: *mut CachedShellItemObj) -> u32 {
    CachedShellItemObj::release_impl(this)
}

unsafe extern "win64" fn cached_prov_get_value(
    this: *mut CachedShellItemObj,
    key: *const u8,
    flags: u32,
    ppropvar: *mut u8,
) -> HRESULT {
    cached_get_property_value_impl(this, key, flags, ppropvar)
}

/// Verified at `0x1804cc230`: requires `(flags & 1) != 0` else `STG_E_ACCESSDENIED`,
/// then invokes `cache_store->SetValue(key, propvar)` (slot 6).
unsafe extern "win64" fn cached_prov_set_value(
    this: *mut CachedShellItemObj,
    key: *const u8,
    flags: u32,
    propvar: *const u8,
) -> HRESULT {
    if !bytes_readable(key, PROPERTYKEY_SIZE) || !bytes_readable(propvar, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    if (flags & 1) == 0 {
        return STG_E_ACCESSDENIED;
    }
    let cache = (*this).cache_store.as_ptr();
    let set_val = match interface::method(cache, 6) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    crate::call_guest8(
        set_val,
        cache as u64,
        key as u64,
        propvar as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT
}

/// Verified at `0x1804cb8f0`: calls `cache_store->GetState(key, &state)` (slot 8);
/// if `hr >= 0 && state == PSC_NOTINSOURCE (2)`, maps to `E_FAIL`.
unsafe extern "win64" fn cached_prov_has_property(
    this: *mut CachedShellItemObj,
    key: *const u8,
) -> HRESULT {
    if !bytes_readable(key, PROPERTYKEY_SIZE) {
        return E_POINTER;
    }
    let cache = (*this).cache_store.as_ptr();
    let get_state = match interface::method(cache, 8) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let mut state: u32 = 0;
    let hr = crate::call_guest8(
        get_state,
        cache as u64,
        key as u64,
        (&mut state as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr >= 0 && state == PSC_NOTINSOURCE {
        return E_FAIL;
    }
    hr
}

// --- IShellItem / IShellItem2 tearoff (21 slots) ---

unsafe extern "win64" fn cached_item_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CachedShellItemObj::qi_impl(CachedShellItemObj::from_item(iface), riid, ppv)
}

unsafe extern "win64" fn cached_item_add_ref(iface: *mut c_void) -> u32 {
    CachedShellItemObj::add_ref_impl(CachedShellItemObj::from_item(iface))
}

unsafe extern "win64" fn cached_item_release(iface: *mut c_void) -> u32 {
    CachedShellItemObj::release_impl(CachedShellItemObj::from_item(iface))
}

unsafe extern "win64" fn cached_item_bind_to_handler(
    iface: *mut c_void,
    pbc: *mut c_void,
    bhid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let (Some(req_bhid), Some(req_iid)) = (read_guid_checked(bhid), read_guid_checked(riid)) else {
        return E_POINTER;
    };
    if !pbc.is_null() {
        if let Err(hr) = validate_bind_ctx(pbc) {
            return hr;
        }
    }
    let obj = CachedShellItemObj::from_item(iface);
    let inner = (*obj).inner_item.as_ptr();
    let bhid_bytes = req_bhid.to_bytes();
    let iid_bytes = req_iid.to_bytes();
    let mut local: *mut c_void = null_mut();
    let hr = com_call_slot_raw(
        inner,
        3,
        &[
            pbc as u64,
            bhid_bytes.as_ptr() as u64,
            iid_bytes.as_ptr() as u64,
            (&mut local as *mut *mut c_void) as u64,
        ],
    )
    .map_or(E_FAIL, |r| r as HRESULT);
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_parent(
    iface: *mut c_void,
    ppsi: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsi) {
        return hr;
    }
    let obj = CachedShellItemObj::from_item(iface);
    let mut local: *mut c_void = null_mut();
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        4,
        (&mut local as *mut *mut c_void) as u64,
        0,
        0,
    );
    if hr >= 0 {
        ppsi.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_display_name(
    iface: *mut c_void,
    sigdn: u32,
    ppsz: *mut *mut u16,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsz) {
        return hr;
    }
    let obj = CachedShellItemObj::from_item(iface);
    let mut local: *mut u16 = null_mut();
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        5,
        sigdn as u64,
        (&mut local as *mut *mut u16) as u64,
        0,
    );
    if hr >= 0 {
        ppsz.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_attributes(
    iface: *mut c_void,
    mask: u32,
    out: *mut u32,
) -> HRESULT {
    if !bytes_writable(out.cast(), 4) {
        return E_POINTER;
    }
    let obj = CachedShellItemObj::from_item(iface);
    let mut local: u32 = 0;
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        6,
        mask as u64,
        (&mut local as *mut u32) as u64,
        0,
    );
    out.write_unaligned(local);
    hr
}

unsafe extern "win64" fn cached_item_compare(
    iface: *mut c_void,
    other: *mut c_void,
    hint: u32,
    order: *mut i32,
) -> HRESULT {
    if !bytes_writable(order.cast(), 4) {
        return E_POINTER;
    }
    if other.is_null() {
        return E_INVALIDARG;
    }
    let obj = CachedShellItemObj::from_item(iface);
    let mut local: i32 = 0;
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        7,
        other as u64,
        hint as u64,
        (&mut local as *mut i32) as u64,
    );
    order.write_unaligned(local);
    hr
}

unsafe extern "win64" fn cached_item_get_property_store(
    iface: *mut c_void,
    flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let obj = CachedShellItemObj::from_item(iface);
    if iid == IID_IPROPERTY_STORE || iid == IID_IPROPERTY_STORE_CACHE || iid == IID_IUnknown {
        if let Ok(store) = guarded_qi((*obj).cache_store.as_ptr(), &iid) {
            ppv.write_unaligned(store.into_raw());
            return S_OK;
        }
    }
    let mut local: *mut c_void = null_mut();
    let iid_bytes = iid.to_bytes();
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        8,
        flags as u64,
        iid_bytes.as_ptr() as u64,
        (&mut local as *mut *mut c_void) as u64,
    );
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_property_store_with_create_object(
    iface: *mut c_void,
    flags: u32,
    punk_create: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let obj = CachedShellItemObj::from_item(iface);
    let mut local: *mut c_void = null_mut();
    let iid_bytes = iid.to_bytes();
    let hr = com_call_slot_raw(
        (*obj).inner_item.as_ptr(),
        9,
        &[
            flags as u64,
            punk_create as u64,
            iid_bytes.as_ptr() as u64,
            (&mut local as *mut *mut c_void) as u64,
        ],
    )
    .map_or(E_FAIL, |r| r as HRESULT);
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_property_store_for_keys(
    iface: *mut c_void,
    keys: *const u8,
    count: u32,
    flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let obj = CachedShellItemObj::from_item(iface);
    if count > 0 && !bytes_readable(keys, (count as usize).saturating_mul(PROPERTYKEY_SIZE)) {
        return E_POINTER;
    }
    if iid == IID_IPROPERTY_STORE || iid == IID_IPROPERTY_STORE_CACHE || iid == IID_IUnknown {
        if let Ok(store) = guarded_qi((*obj).cache_store.as_ptr(), &iid) {
            ppv.write_unaligned(store.into_raw());
            return S_OK;
        }
    }
    let mut local: *mut c_void = null_mut();
    let iid_bytes = iid.to_bytes();
    let hr = com_call_slot_raw(
        (*obj).inner_item.as_ptr(),
        10,
        &[
            keys as u64,
            count as u64,
            flags as u64,
            iid_bytes.as_ptr() as u64,
            (&mut local as *mut *mut c_void) as u64,
        ],
    )
    .map_or(E_FAIL, |r| r as HRESULT);
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_property_desc_list(
    iface: *mut c_void,
    key: *const u8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if !bytes_readable(key, PROPERTYKEY_SIZE) {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let obj = CachedShellItemObj::from_item(iface);
    let mut local: *mut c_void = null_mut();
    let iid_bytes = iid.to_bytes();
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        11,
        key as u64,
        iid_bytes.as_ptr() as u64,
        (&mut local as *mut *mut c_void) as u64,
    );
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_update(iface: *mut c_void, pbc: *mut c_void) -> HRESULT {
    if !pbc.is_null() {
        if let Err(hr) = validate_bind_ctx(pbc) {
            return hr;
        }
    }
    let obj = CachedShellItemObj::from_item(iface);
    com_call_slot((*obj).inner_item.as_ptr(), 12, pbc as u64, 0, 0)
}

unsafe extern "win64" fn cached_item_get_property(
    iface: *mut c_void,
    key: *const u8,
    ppropvar: *mut u8,
) -> HRESULT {
    cached_get_property_value_impl(CachedShellItemObj::from_item(iface), key, 0, ppropvar)
}

/// Try reading a cached `PROPVARIANT` from `cache_store` only (`flags = 1`),
/// returning `Some(raw_24_bytes)` when present and non-empty.
unsafe fn try_read_cached_pv(obj: *mut CachedShellItemObj, key: *const u8) -> Option<[u8; 24]> {
    let mut pv = [0u8; PROPVARIANT_SIZE];
    let hr = cached_get_property_value_impl(obj, key, 1, pv.as_mut_ptr());
    if hr >= 0 {
        let vt = u16::from_le_bytes([pv[0], pv[1]]);
        if vt != VT_EMPTY {
            return Some(pv);
        }
    }
    None
}

unsafe extern "win64" fn cached_item_get_clsid(
    iface: *mut c_void,
    key: *const u8,
    out: *mut Guid,
) -> HRESULT {
    if !bytes_writable(out.cast(), 16) || !bytes_readable(key, PROPERTYKEY_SIZE) {
        return E_POINTER;
    }
    let obj = CachedShellItemObj::from_item(iface);
    if let Some(mut pv) = try_read_cached_pv(obj, key) {
        let vt = u16::from_le_bytes([pv[0], pv[1]]);
        let res = if vt == VT_CLSID {
            let p = usize::from_le_bytes(pv[8..16].try_into().unwrap()) as *const Guid;
            if let Some(g) = read_guid_checked(p) {
                write_guid(out, g);
                Some(S_OK)
            } else {
                Some(E_FAIL)
            }
        } else {
            None
        };
        let _ = PropVariantClear(pv.as_mut_ptr());
        if let Some(hr) = res {
            return hr;
        }
    }
    let mut local = Guid::new(0, 0, 0, [0; 8]);
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        14,
        key as u64,
        (&mut local as *mut Guid) as u64,
        0,
    );
    if hr >= 0 {
        write_guid(out, local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_filetime(
    iface: *mut c_void,
    key: *const u8,
    out: *mut u64,
) -> HRESULT {
    if !bytes_writable(out.cast(), 8) || !bytes_readable(key, PROPERTYKEY_SIZE) {
        return E_POINTER;
    }
    let obj = CachedShellItemObj::from_item(iface);
    if let Some(mut pv) = try_read_cached_pv(obj, key) {
        let vt = u16::from_le_bytes([pv[0], pv[1]]);
        let val = u64::from_le_bytes(pv[8..16].try_into().unwrap());
        let _ = PropVariantClear(pv.as_mut_ptr());
        if vt == VT_FILETIME {
            out.write_unaligned(val);
            return S_OK;
        }
    }
    let mut local = 0u64;
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        15,
        key as u64,
        (&mut local as *mut u64) as u64,
        0,
    );
    if hr >= 0 {
        out.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_int32(
    iface: *mut c_void,
    key: *const u8,
    out: *mut i32,
) -> HRESULT {
    if !bytes_writable(out.cast(), 4) || !bytes_readable(key, PROPERTYKEY_SIZE) {
        return E_POINTER;
    }
    let obj = CachedShellItemObj::from_item(iface);
    if let Some(mut pv) = try_read_cached_pv(obj, key) {
        let vt = u16::from_le_bytes([pv[0], pv[1]]);
        let val = i32::from_le_bytes(pv[8..12].try_into().unwrap());
        let _ = PropVariantClear(pv.as_mut_ptr());
        if vt == VT_I4 {
            out.write_unaligned(val);
            return S_OK;
        }
    }
    let mut local = 0i32;
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        16,
        key as u64,
        (&mut local as *mut i32) as u64,
        0,
    );
    if hr >= 0 {
        out.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_string(
    iface: *mut c_void,
    key: *const u8,
    out: *mut *mut u16,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(out) {
        return hr;
    }
    if !bytes_readable(key, PROPERTYKEY_SIZE) {
        return E_POINTER;
    }
    let obj = CachedShellItemObj::from_item(iface);
    if let Some(mut pv) = try_read_cached_pv(obj, key) {
        let vt = u16::from_le_bytes([pv[0], pv[1]]);
        if vt == VT_LPWSTR {
            let p = usize::from_le_bytes(pv[8..16].try_into().unwrap()) as *mut u16;
            if !p.is_null() {
                // Transfer ownership of the CoTaskMem-allocated LPWSTR directly without clearing it.
                out.write_unaligned(p);
                return S_OK;
            }
        }
        let _ = PropVariantClear(pv.as_mut_ptr());
    }
    let mut local: *mut u16 = null_mut();
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        17,
        key as u64,
        (&mut local as *mut *mut u16) as u64,
        0,
    );
    if hr >= 0 {
        out.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_uint32(
    iface: *mut c_void,
    key: *const u8,
    out: *mut u32,
) -> HRESULT {
    if !bytes_writable(out.cast(), 4) || !bytes_readable(key, PROPERTYKEY_SIZE) {
        return E_POINTER;
    }
    let obj = CachedShellItemObj::from_item(iface);
    if let Some(mut pv) = try_read_cached_pv(obj, key) {
        let vt = u16::from_le_bytes([pv[0], pv[1]]);
        let val = u32::from_le_bytes(pv[8..12].try_into().unwrap());
        let _ = PropVariantClear(pv.as_mut_ptr());
        if vt == VT_UI4 {
            out.write_unaligned(val);
            return S_OK;
        }
    }
    let mut local = 0u32;
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        18,
        key as u64,
        (&mut local as *mut u32) as u64,
        0,
    );
    if hr >= 0 {
        out.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_uint64(
    iface: *mut c_void,
    key: *const u8,
    out: *mut u64,
) -> HRESULT {
    if !bytes_writable(out.cast(), 8) || !bytes_readable(key, PROPERTYKEY_SIZE) {
        return E_POINTER;
    }
    let obj = CachedShellItemObj::from_item(iface);
    if let Some(mut pv) = try_read_cached_pv(obj, key) {
        let vt = u16::from_le_bytes([pv[0], pv[1]]);
        let val = u64::from_le_bytes(pv[8..16].try_into().unwrap());
        let _ = PropVariantClear(pv.as_mut_ptr());
        if vt == VT_UI8 {
            out.write_unaligned(val);
            return S_OK;
        }
    }
    let mut local = 0u64;
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        19,
        key as u64,
        (&mut local as *mut u64) as u64,
        0,
    );
    if hr >= 0 {
        out.write_unaligned(local);
    }
    hr
}

unsafe extern "win64" fn cached_item_get_bool(
    iface: *mut c_void,
    key: *const u8,
    out: *mut i32,
) -> HRESULT {
    if !bytes_writable(out.cast(), 4) || !bytes_readable(key, PROPERTYKEY_SIZE) {
        return E_POINTER;
    }
    let obj = CachedShellItemObj::from_item(iface);
    if let Some(mut pv) = try_read_cached_pv(obj, key) {
        let vt = u16::from_le_bytes([pv[0], pv[1]]);
        let vbool = i16::from_le_bytes([pv[8], pv[9]]);
        let _ = PropVariantClear(pv.as_mut_ptr());
        if vt == VT_BOOL {
            out.write_unaligned(if vbool != 0 { 1 } else { 0 });
            return S_OK;
        }
    }
    let mut local = 0i32;
    let hr = com_call_slot(
        (*obj).inner_item.as_ptr(),
        20,
        key as u64,
        (&mut local as *mut i32) as u64,
        0,
    );
    if hr >= 0 {
        out.write_unaligned(local);
    }
    hr
}

// --- IPersist / IPersistIDList tearoff (6 slots) ---

unsafe extern "win64" fn cached_persist_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CachedShellItemObj::qi_impl(CachedShellItemObj::from_persist(iface), riid, ppv)
}

unsafe extern "win64" fn cached_persist_add_ref(iface: *mut c_void) -> u32 {
    CachedShellItemObj::add_ref_impl(CachedShellItemObj::from_persist(iface))
}

unsafe extern "win64" fn cached_persist_release(iface: *mut c_void) -> u32 {
    CachedShellItemObj::release_impl(CachedShellItemObj::from_persist(iface))
}

unsafe extern "win64" fn cached_persist_get_class_id(
    iface: *mut c_void,
    out: *mut Guid,
) -> HRESULT {
    if !bytes_writable(out.cast(), 16) {
        return E_POINTER;
    }
    let obj = CachedShellItemObj::from_persist(iface);
    let Ok(persist) = guarded_qi((*obj).inner_item.as_ptr(), &IID_IPersistIDList) else {
        return E_FAIL;
    };
    let mut clsid = Guid::new(0, 0, 0, [0; 8]);
    let hr = com_call_slot(persist.as_ptr(), 3, (&mut clsid as *mut Guid) as u64, 0, 0);
    if hr >= 0 {
        write_guid(out, clsid);
    }
    hr
}

unsafe extern "win64" fn cached_persist_set_id_list(
    _iface: *mut c_void,
    _pidl: *const u8,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn cached_persist_get_id_list(
    iface: *mut c_void,
    ppidl: *mut *mut u8,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppidl) {
        return hr;
    }
    let obj = CachedShellItemObj::from_persist(iface);
    let Ok(persist) = guarded_qi((*obj).inner_item.as_ptr(), &IID_IPersistIDList) else {
        return E_FAIL;
    };
    let mut local: *mut u8 = null_mut();
    let hr = com_call_slot(
        persist.as_ptr(),
        5,
        (&mut local as *mut *mut u8) as u64,
        0,
        0,
    );
    if hr >= 0 {
        ppidl.write_unaligned(local);
    }
    hr
}

// --- IParentAndItem tearoff (5 slots) ---

unsafe extern "win64" fn cached_parent_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CachedShellItemObj::qi_impl(CachedShellItemObj::from_parent(iface), riid, ppv)
}

unsafe extern "win64" fn cached_parent_add_ref(iface: *mut c_void) -> u32 {
    CachedShellItemObj::add_ref_impl(CachedShellItemObj::from_parent(iface))
}

unsafe extern "win64" fn cached_parent_release(iface: *mut c_void) -> u32 {
    CachedShellItemObj::release_impl(CachedShellItemObj::from_parent(iface))
}

unsafe extern "win64" fn cached_parent_set(
    _iface: *mut c_void,
    _pidl_parent: *const u8,
    _psf: *mut c_void,
    _pidl_child: *const u8,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn cached_parent_get(
    iface: *mut c_void,
    ppidl_parent: *mut *mut u8,
    ppsf: *mut *mut c_void,
    ppidl_child: *mut *mut u8,
) -> HRESULT {
    if !ppidl_parent.is_null() {
        if let Err(hr) = prepare_out_ptr(ppidl_parent) {
            return hr;
        }
    }
    if !ppsf.is_null() {
        if let Err(hr) = prepare_out_ptr(ppsf) {
            return hr;
        }
    }
    if !ppidl_child.is_null() {
        if let Err(hr) = prepare_out_ptr(ppidl_child) {
            return hr;
        }
    }
    let obj = CachedShellItemObj::from_parent(iface);
    let mut parent_pidl: *mut u8 = null_mut();
    if !ppidl_parent.is_null() {
        if let Ok(pf2) = guarded_qi(
            (*obj).psf_parent.as_ptr(),
            &guid("1ac3d9f0-175c-11d1-95be-00609797ea4f"),
        ) {
            let get_cur = match interface::method(pf2.as_ptr(), 5) {
                Ok(m) => m,
                Err(hr) => return hr,
            };
            let hr = crate::call_guest8(
                get_cur,
                pf2.as_ptr() as u64,
                (&mut parent_pidl as *mut *mut u8) as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr < 0 {
                return hr;
            }
        } else {
            return E_FAIL;
        }
    }
    let mut child_copy: *mut u8 = null_mut();
    if !ppidl_child.is_null() {
        child_copy = alloc_cotask_bytes(&(*obj).child_pidl);
        if child_copy.is_null() {
            if !parent_pidl.is_null() {
                shell32::ILFree(parent_pidl);
            }
            return E_OUTOFMEMORY;
        }
    }
    if !ppsf.is_null() {
        let Ok(retained) = GuardedComPtr::retain((*obj).psf_parent.as_ptr()) else {
            if !parent_pidl.is_null() {
                shell32::ILFree(parent_pidl);
            }
            if !child_copy.is_null() {
                shell32::ILFree(child_copy);
            }
            return E_FAIL;
        };
        ppsf.write_unaligned(retained.into_raw());
    }
    if !ppidl_parent.is_null() {
        ppidl_parent.write_unaligned(parent_pidl);
    }
    if !ppidl_child.is_null() {
        ppidl_child.write_unaligned(child_copy);
    }
    S_OK
}

fn cached_vtables() -> (*const usize, *const usize, *const usize, *const usize) {
    let provider = register_vtable_once(&CACHED_PROVIDER_VTBL, || {
        [
            cached_prov_qi as *const () as usize,
            cached_prov_add_ref as *const () as usize,
            cached_prov_release as *const () as usize,
            cached_prov_get_value as *const () as usize,
            cached_prov_set_value as *const () as usize,
            cached_prov_has_property as *const () as usize,
        ]
    });
    let item = register_vtable_once(&CACHED_ITEM_VTBL, || {
        [
            cached_item_qi as *const () as usize,
            cached_item_add_ref as *const () as usize,
            cached_item_release as *const () as usize,
            cached_item_bind_to_handler as *const () as usize,
            cached_item_get_parent as *const () as usize,
            cached_item_get_display_name as *const () as usize,
            cached_item_get_attributes as *const () as usize,
            cached_item_compare as *const () as usize,
            cached_item_get_property_store as *const () as usize,
            cached_item_get_property_store_with_create_object as *const () as usize,
            cached_item_get_property_store_for_keys as *const () as usize,
            cached_item_get_property_desc_list as *const () as usize,
            cached_item_update as *const () as usize,
            cached_item_get_property as *const () as usize,
            cached_item_get_clsid as *const () as usize,
            cached_item_get_filetime as *const () as usize,
            cached_item_get_int32 as *const () as usize,
            cached_item_get_string as *const () as usize,
            cached_item_get_uint32 as *const () as usize,
            cached_item_get_uint64 as *const () as usize,
            cached_item_get_bool as *const () as usize,
        ]
    });
    let persist = register_vtable_once(&CACHED_PERSIST_VTBL, || {
        [
            cached_persist_qi as *const () as usize,
            cached_persist_add_ref as *const () as usize,
            cached_persist_release as *const () as usize,
            cached_persist_get_class_id as *const () as usize,
            cached_persist_set_id_list as *const () as usize,
            cached_persist_get_id_list as *const () as usize,
        ]
    });
    let parent = register_vtable_once(&CACHED_PARENT_VTBL, || {
        [
            cached_parent_qi as *const () as usize,
            cached_parent_add_ref as *const () as usize,
            cached_parent_release as *const () as usize,
            cached_parent_set as *const () as usize,
            cached_parent_get as *const () as usize,
        ]
    });
    (provider, item, persist, parent)
}

/// `windows.storage.dll!CCachedShellItem_CreateInstance` (Win11 `#99`, RVA `0x1e9ce0`).
///
/// Verified signature (`0x1801e9ce0`):
/// `HRESULT CCachedShellItem_CreateInstance(IShellFolder *psfParent, IChildId *pChildId,
///  IUnknown *punkStore, IUnknown *punkExtra, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CCachedShellItem_CreateInstance(
    psf_parent: *mut c_void,
    child_id: *mut c_void,
    punk_store: *mut c_void,
    punk_extra: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if psf_parent.is_null() || child_id.is_null() || punk_store.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = validate_slots(psf_parent, &[0, 1, 2]) {
        return hr;
    }
    if let Err(hr) = validate_slots(child_id, &[0, 1, 2, 3]) {
        return hr;
    }
    if let Err(hr) = validate_slots(punk_store, &[0]) {
        return hr;
    }
    let extra = if punk_extra.is_null() {
        None
    } else {
        match GuardedComPtr::retain(punk_extra) {
            Ok(p) => Some(p),
            Err(hr) => return hr,
        }
    };

    let retained_parent = match GuardedComPtr::retain(psf_parent) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let retained_child = match GuardedComPtr::retain(child_id) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    // Call IChildId::GetIDList (slot 3) via validated executable slot.
    let get_idlist = match interface::method(child_id, 3) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let raw_pidl =
        crate::call_guest8(get_idlist, child_id as u64, 0, 0, 0, 0, 0, 0, 0) as *const u8;
    let Some(child_pidl) = read_pidl_bytes_checked(raw_pidl) else {
        return E_INVALIDARG;
    };
    if child_pidl.len() <= 2 {
        return E_INVALIDARG;
    }

    // QI punk_store for IID_IPropertyStoreCache (`0x1801e9d64..0x1801e9d84`).
    let cache_store = match guarded_qi(punk_store, &IID_IPROPERTY_STORE_CACHE) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if let Err(hr) = validate_slots(cache_store.as_ptr(), &[0, 1, 2, 5, 6, 8]) {
        return hr;
    }

    // Create backing IShellItem2 via existing shell32 provider.
    let mut raw_inner: *mut c_void = null_mut();
    let hr = shell32::SHCreateItemWithParent(
        null(),
        psf_parent,
        child_pidl.as_ptr(),
        IID_IShellItem2.to_bytes().as_ptr(),
        &mut raw_inner,
    );
    if hr < 0 {
        return hr;
    }
    let inner_item = match GuardedComPtr::from_raw(raw_inner) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let (vtbl_provider, vtbl_item, vtbl_persist, vtbl_parent) = cached_vtables();
    let obj = Box::into_raw(Box::new(CachedShellItemObj {
        vtbl_provider,
        vtbl_item,
        vtbl_persist,
        vtbl_parent,
        refs: AtomicU32::new(1),
        inner_item,
        psf_parent: retained_parent,
        _child_id: retained_child,
        child_pidl,
        cache_store,
        _extra: extra,
    }));
    let hr = CachedShellItemObj::qi_impl(obj, &iid, ppv);
    CachedShellItemObj::release_impl(obj);
    hr
}

// ---------------------------------------------------------------------------
// 2. CCollectionFactory_CreateInstance (`windows.storage.dll` #104, RVA 0x312860)
// ---------------------------------------------------------------------------

#[repr(C)]
struct CollectionFactoryObj {
    vtbl: *const usize, // ICollectionFactory (4 slots)
    refs: AtomicU32,
    _punk_item: Option<GuardedComPtr>,   // +0x10 (arg1)
    punk_service: Option<GuardedComPtr>, // +0x18 (arg3)
    punk_shape: Option<GuardedComPtr>,   // +0x20 (arg2)
    arg6: u32,                           // +0x28
    arg4: u32,                           // +0x2c
    arg5: u32,                           // +0x30
    arg7: u32,                           // +0x34
    arg8: u32,                           // +0x38
}

static COLLECTION_FACTORY_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe extern "win64" fn coll_factory_qi(
    this: *mut CollectionFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_ICOLLECTION_FACTORY {
        coll_factory_add_ref(this);
        ppv.write_unaligned(this.cast());
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn coll_factory_add_ref(this: *mut CollectionFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn coll_factory_release(this: *mut CollectionFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

/// `ICollectionFactory::CreateCollection` (`0x1801d27d0`):
/// When caller supplies `punk_coll` (supporting `IID_IITEM_COLLECTION_INIT`) and the
/// factory holds a non-null `punk_shape` (`arg2`), invokes `pInit->vtable[3]` with
/// the exact 11 verified arguments (`0x1801d285f..0x1801d28a7`) and QIs for `riid`.
/// When `punk_coll` or `punk_shape` is null (requiring Explorer's internal
/// `CItemCollection` / `CViewSettings_CreateInstance`), returns `E_NOTIMPL`.
unsafe extern "win64" fn coll_factory_create_collection(
    this: *mut CollectionFactoryObj,
    _flags: u32,
    punk_coll: *mut c_void,
    punk_param4: *mut c_void,
    punk_param5: *mut c_void,
    _param6: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if punk_coll.is_null() {
        return E_NOTIMPL;
    }
    let Some(shape) = (*this).punk_shape.as_ref() else {
        return E_NOTIMPL;
    };

    let init_iface = match guarded_qi(punk_coll, &IID_IITEM_COLLECTION_INIT) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let init_slot = match interface::method(init_iface.as_ptr(), 3) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    if let Err(hr) = interface::method(init_iface.as_ptr(), 0) {
        return hr;
    }

    let service_ptr = (*this)
        .punk_service
        .as_ref()
        .map_or(null_mut(), GuardedComPtr::as_ptr);

    let args: [u64; 11] = [
        init_iface.as_ptr() as u64,
        (*this).arg6 as u64,
        punk_param4 as u64,
        shape.as_ptr() as u64,
        service_ptr as u64,
        (*this).arg4 as u64,
        (*this).arg5 as u64,
        punk_param5 as u64,
        (*this).arg7 as u64,
        (*this).arg8 as u64,
        this as u64,
    ];
    let Some(raw_hr) = crate::call_guest11(init_slot, args) else {
        return E_FAIL;
    };
    let hr = raw_hr as HRESULT;
    if hr < 0 {
        return hr;
    }

    let result = match guarded_qi(init_iface.as_ptr(), &iid) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    ppv.write_unaligned(result.into_raw());
    S_OK
}

fn collection_factory_vtbl() -> *const usize {
    register_vtable_once(&COLLECTION_FACTORY_VTBL, || {
        [
            coll_factory_qi as *const () as usize,
            coll_factory_add_ref as *const () as usize,
            coll_factory_release as *const () as usize,
            coll_factory_create_collection as *const () as usize,
        ]
    })
}

/// `windows.storage.dll!CCollectionFactory_CreateInstance` (Win11 `#104`, RVA `0x312860`).
///
/// Verified 10-argument signature (`0x180312860`):
/// `HRESULT CCollectionFactory_CreateInstance(IUnknown *punkItem, IUnknown *punkShape,
///  IUnknown *punkService, DWORD arg4, DWORD arg5, DWORD arg6, DWORD arg7, DWORD arg8,
///  REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CCollectionFactory_CreateInstance(
    punk_item: *mut c_void,
    punk_shape: *mut c_void,
    punk_service: *mut c_void,
    arg4: u32,
    // Win64 stack arguments each occupy eight bytes on Apple ARM64.
    arg5: usize,
    arg6: usize,
    arg7: usize,
    arg8: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let item = if punk_item.is_null() {
        None
    } else {
        match GuardedComPtr::retain(punk_item) {
            Ok(p) => Some(p),
            Err(hr) => return hr,
        }
    };
    let service = if punk_service.is_null() {
        None
    } else {
        match GuardedComPtr::retain(punk_service) {
            Ok(p) => Some(p),
            Err(hr) => return hr,
        }
    };
    let shape = if punk_shape.is_null() {
        None
    } else {
        match GuardedComPtr::retain(punk_shape) {
            Ok(p) => Some(p),
            Err(hr) => return hr,
        }
    };

    let obj = Box::into_raw(Box::new(CollectionFactoryObj {
        vtbl: collection_factory_vtbl(),
        refs: AtomicU32::new(1),
        _punk_item: item,
        punk_service: service,
        punk_shape: shape,
        arg6: arg6 as u32,
        arg4,
        arg5: arg5 as u32,
        arg7: arg7 as u32,
        arg8: arg8 as u32,
    }));
    let hr = coll_factory_qi(obj, &iid, ppv);
    coll_factory_release(obj);
    hr
}

// ---------------------------------------------------------------------------
// 3. CDesktopFolder_CreateInstanceWithBindContext (`windows.storage.dll` #105, RVA 0x133b50)
// ---------------------------------------------------------------------------

/// `windows.storage.dll!CDesktopFolder_CreateInstanceWithBindContext` (Win11 `#105`, RVA `0x133b50`).
///
/// Verified signature (`0x180133b50`):
/// `HRESULT CDesktopFolder_CreateInstanceWithBindContext(IUnknown *punkOuter, IBindCtx *pbc,
///  REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CDesktopFolder_CreateInstanceWithBindContext(
    punk_outer: *mut c_void,
    pbc: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if !pbc.is_null() {
        if let Err(hr) = validate_bind_ctx(pbc) {
            return hr;
        }
    }
    let mut local: *mut c_void = null_mut();
    let hr = shell32::create_instance(&CLSID_SHELL_DESKTOP, &iid, null_mut(), &mut local)
        .unwrap_or(E_FAIL);
    if hr >= 0 {
        ppv.write_unaligned(local);
    }
    hr
}

// ---------------------------------------------------------------------------
// 4. CFSFolder_CreateFolder (`windows.storage.dll` #109, RVA 0xcd90)
// ---------------------------------------------------------------------------

/// `windows.storage.dll!CFSFolder_CreateFolder` (Win11 `#109`, RVA `0xcd90`).
///
/// Verified signature (`0x18000cd90` -> `IPersistFolder3::InitializeEx` at `0x1801501d0`):
/// `HRESULT CFSFolder_CreateFolder(IUnknown *punkOuter, IBindCtx *pbc, PCIDLIST_ABSOLUTE pidlRoot,
///  const PERSIST_FOLDER_TARGET_INFO *ppfti, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CFSFolder_CreateFolder(
    punk_outer: *mut c_void,
    pbc: *mut c_void,
    pidl_root: *const u8,
    ppfti: *const u8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if !pbc.is_null() {
        if let Err(hr) = validate_bind_ctx(pbc) {
            return hr;
        }
    }
    if !ppfti.is_null() && !bytes_readable(ppfti, PERSIST_FOLDER_TARGET_INFO_SIZE) {
        return E_INVALIDARG;
    }

    let mut raw_pf3: *mut c_void = null_mut();
    let hr_create = shell32::create_instance(
        &CLSID_FS_FOLDER,
        &IID_IPERSIST_FOLDER3,
        null_mut(),
        &mut raw_pf3,
    )
    .unwrap_or(E_FAIL);
    if hr_create < 0 {
        return hr_create;
    }
    let pf3 = match GuardedComPtr::from_raw(raw_pf3) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    // IPersistFolder3::InitializeEx is slot 6 (`0x18000cdfb`: offset 0x30).
    let hr_init = com_call_slot(pf3.as_ptr(), 6, pbc as u64, pidl_root as u64, ppfti as u64);
    if hr_init < 0 {
        return hr_init;
    }

    let mut local: *mut c_void = null_mut();
    let hr_qi = com_call_qi(pf3.as_ptr(), &iid, &mut local);
    if hr_qi < 0 {
        return hr_qi;
    }
    if local.is_null() {
        return E_NOINTERFACE;
    }
    ppv.write_unaligned(local);
    S_OK
}

// ---------------------------------------------------------------------------
// 5. STORAGE_CEnumFiles_CreateInstance (`windows.storage.dll` #536, RVA 0x51e9d0 -> 0x4b1a0)
// ---------------------------------------------------------------------------

struct EnumFilesState {
    handle: HANDLE,
    info_class: u32,
    base_dir: String,
    site: Option<Arc<GuardedComPtr>>,
}

impl EnumFilesState {
    fn close_handle(&mut self) {
        if self.handle != INVALID_HANDLE_VALUE && !self.handle.is_null() {
            unsafe {
                let _ = FindClose(self.handle);
            }
            self.handle = INVALID_HANDLE_VALUE;
        }
    }
}

impl Drop for EnumFilesState {
    fn drop(&mut self) {
        self.close_handle();
    }
}

#[repr(C)]
struct EnumFilesObj {
    vtbl_enum: *const usize, // offset 0: IEnumFiles (9 slots)
    vtbl_site: *const usize, // offset 8: IObjectWithSite (5 slots)
    refs: AtomicU32,
    state: Mutex<EnumFilesState>,
}

static ENUM_FILES_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static ENUM_SITE_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

impl EnumFilesObj {
    unsafe fn from_site(p: *mut c_void) -> *mut Self {
        p.cast::<u8>()
            .sub(std::mem::offset_of!(Self, vtbl_site))
            .cast()
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if let Err(hr) = prepare_out_ptr(ppv) {
            return hr;
        }
        let Some(iid) = read_guid_checked(riid) else {
            return E_POINTER;
        };
        let ptr: *mut c_void = if iid == IID_IUnknown || iid == IID_IENUM_FILES {
            this.cast()
        } else if iid == IID_IOBJECT_WITH_SITE {
            std::ptr::addr_of_mut!((*this).vtbl_site).cast()
        } else {
            return E_NOINTERFACE;
        };
        Self::add_ref_impl(this);
        ppv.write_unaligned(ptr);
        S_OK
    }
}

fn file_id_for_entry(base_dir: &str, find_data: &[u8; WIN32_FIND_DATAW_SIZE]) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // cFileName sits at offset 0x2c (260 WCHARs = 520 bytes).
        let mut units = Vec::new();
        for chunk in find_data[0x2c..0x234].chunks_exact(2) {
            let u = u16::from_le_bytes([chunk[0], chunk[1]]);
            if u == 0 {
                break;
            }
            units.push(u);
        }
        let name = String::from_utf16_lossy(&units);
        let full_win = if name == "." {
            base_dir.to_string()
        } else if name == ".." {
            let trimmed = base_dir.trim_end_matches('\\');
            match trimmed.rfind('\\') {
                Some(idx) if idx > 2 => trimmed[..idx].to_string(),
                _ => format!("{}\\", &trimmed[..2]),
            }
        } else {
            let trimmed = base_dir.trim_end_matches('\\');
            format!(r"{trimmed}\{name}")
        };
        if let Some(host) = crate::path::to_host(&full_win) {
            if let Ok(meta) = std::fs::symlink_metadata(&host) {
                return meta.ino();
            }
        }
    }
    0
}

unsafe fn write_find_data_ex(
    dst: *mut u8,
    find_data: &[u8; WIN32_FIND_DATAW_SIZE],
    info_class: u32,
    base_dir: &str,
) {
    let mut out = [0u8; FIND_DATA_EX_SIZE];
    out[..WIN32_FIND_DATAW_SIZE].copy_from_slice(find_data);
    if info_class == FILE_ID_BOTH_DIRECTORY_INFORMATION {
        let fid = file_id_for_entry(base_dir, find_data);
        out[0x250..0x258].copy_from_slice(&fid.to_le_bytes());
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), dst, FIND_DATA_EX_SIZE);
}

fn split_parent_dir(win_path: &str) -> String {
    let trimmed = win_path.trim_end_matches('\\');
    match trimmed.rfind('\\') {
        Some(idx) if idx > 2 => trimmed[..idx].to_string(),
        Some(idx) => format!("{}\\", &trimmed[..idx]),
        None => win_path.to_string(),
    }
}

unsafe fn enum_files_start(
    this: *mut EnumFilesObj,
    raw_path: LPCWSTR,
    is_folder_only: bool,
    pfd: *mut u8,
) -> HRESULT {
    if !bytes_writable(pfd, FIND_DATA_EX_SIZE) {
        return E_POINTER;
    }
    if raw_path.is_null() || !shell32::accessible(raw_path, 1, false) {
        return E_INVALIDARG;
    }
    let Ok(raw_str) = read_terminated_text(raw_path as usize, true, MAX_WIDE_INPUT) else {
        return E_INVALIDARG;
    };
    let norm = match normalize_local_path(&raw_str, !is_folder_only) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let (pattern, base_dir) = if is_folder_only {
        let dir_w = to_wide_z(&norm);
        let attrs = GetFileAttributesW(dir_w.as_ptr());
        if attrs == u32::MAX {
            let code = GetLastError();
            return hresult_from_win32(if code == 0 {
                err::ERROR_PATH_NOT_FOUND
            } else {
                code
            });
        }
        if (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 {
            return hresult_from_win32(ERROR_DIRECTORY);
        }
        let trimmed = norm.trim_end_matches('\\');
        (format!(r"{trimmed}\*"), norm)
    } else {
        let base = split_parent_dir(&norm);
        (norm, base)
    };

    let mut find_data = [0u8; WIN32_FIND_DATAW_SIZE];
    let pat_w = to_wide_z(&pattern);
    let h = FindFirstFileW(pat_w.as_ptr(), find_data.as_mut_ptr());
    if h == INVALID_HANDLE_VALUE {
        let code = GetLastError();
        // Verified at `0x18004cda4..0x18004cdb5`: ERROR_FILE_NOT_FOUND (2) /
        // ERROR_NO_MORE_FILES (18) map to S_FALSE when enumerating an empty match.
        if code == err::ERROR_FILE_NOT_FOUND || code == err::ERROR_NO_MORE_FILES {
            if is_folder_only || crate::path::to_host(&base_dir).is_some_and(|p| p.is_dir()) {
                let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
                g.close_handle();
                return S_FALSE;
            }
        }
        return hresult_from_win32(if code == 0 {
            err::ERROR_FILE_NOT_FOUND
        } else {
            code
        });
    }

    let info_class = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.close_handle();
        g.handle = h;
        g.base_dir = base_dir.clone();
        g.info_class
    };
    write_find_data_ex(pfd, &find_data, info_class, &base_dir);
    S_OK
}

unsafe extern "win64" fn enum_files_qi(
    this: *mut EnumFilesObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    EnumFilesObj::qi_impl(this, riid, ppv)
}

unsafe extern "win64" fn enum_files_add_ref(this: *mut EnumFilesObj) -> u32 {
    EnumFilesObj::add_ref_impl(this)
}

unsafe extern "win64" fn enum_files_release(this: *mut EnumFilesObj) -> u32 {
    EnumFilesObj::release_impl(this)
}

/// `IEnumFiles::FindFirstFile` (slot 3, `0x18004c0e0`).
unsafe extern "win64" fn enum_files_find_first_file(
    this: *mut EnumFilesObj,
    psz_path: LPCWSTR,
    _dw_flags: u32,
    pfd: *mut u8,
) -> HRESULT {
    enum_files_start(this, psz_path, false, pfd)
}

/// `IEnumFiles::FindFirst` (slot 4, `0x18004c070`).
unsafe extern "win64" fn enum_files_find_first(
    this: *mut EnumFilesObj,
    psz_folder: LPCWSTR,
    pfd: *mut u8,
) -> HRESULT {
    enum_files_start(this, psz_folder, true, pfd)
}

/// `IEnumFiles::FindFirstWithHandler` (slot 5, `0x18004b4e0`).
unsafe extern "win64" fn enum_files_find_first_with_handler(
    this: *mut EnumFilesObj,
    psz_folder: LPCWSTR,
    pfd: *mut u8,
    _hwnd: *mut c_void,
    _punk: *mut c_void,
) -> HRESULT {
    enum_files_start(this, psz_folder, true, pfd)
}

/// `IEnumFiles` slot 6 (`0x18051ca10`): offline/network reconnect UI helper — unavailable.
unsafe extern "win64" fn enum_files_slot6_unimpl(
    _this: *mut EnumFilesObj,
    _a1: *mut c_void,
    _a2: *mut c_void,
    _a3: *mut c_void,
    _a4: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

/// `IEnumFiles::FindNext` (slot 7, `0x1801f5fd0`).
unsafe extern "win64" fn enum_files_find_next(this: *mut EnumFilesObj, pfd: *mut u8) -> HRESULT {
    if !bytes_writable(pfd, FIND_DATA_EX_SIZE) {
        return E_POINTER;
    }
    let (h, info_class, base_dir) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if g.handle == INVALID_HANDLE_VALUE || g.handle.is_null() {
            return E_UNEXPECTED;
        }
        (g.handle, g.info_class, g.base_dir.clone())
    };

    let mut find_data = [0u8; WIN32_FIND_DATAW_SIZE];
    if FindNextFileW(h, find_data.as_mut_ptr()) != FALSE {
        write_find_data_ex(pfd, &find_data, info_class, &base_dir);
        return S_OK;
    }
    let code = GetLastError();
    if code == err::ERROR_NO_MORE_FILES {
        return S_FALSE;
    }
    hresult_from_win32(if code == 0 {
        err::ERROR_NO_MORE_FILES
    } else {
        code
    })
}

/// `IEnumFiles::SetInfoClass` (slot 8, `0x1802c69c0`).
unsafe extern "win64" fn enum_files_set_info_class(this: *mut EnumFilesObj, mode: u32) -> HRESULT {
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.handle != INVALID_HANDLE_VALUE && !g.handle.is_null() {
        return E_UNEXPECTED;
    }
    g.info_class = match mode {
        0 => FILE_ID_BOTH_DIRECTORY_INFORMATION,
        1 => FILE_BOTH_DIRECTORY_INFORMATION,
        2 => FILE_FULL_DIRECTORY_INFORMATION,
        _ => return E_INVALIDARG,
    };
    S_OK
}

// --- IObjectWithSite tearoff (offset 8, 5 slots) ---

unsafe extern "win64" fn enum_site_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    EnumFilesObj::qi_impl(EnumFilesObj::from_site(iface), riid, ppv)
}

unsafe extern "win64" fn enum_site_add_ref(iface: *mut c_void) -> u32 {
    EnumFilesObj::add_ref_impl(EnumFilesObj::from_site(iface))
}

unsafe extern "win64" fn enum_site_release(iface: *mut c_void) -> u32 {
    EnumFilesObj::release_impl(EnumFilesObj::from_site(iface))
}

unsafe extern "win64" fn enum_site_set_site(iface: *mut c_void, punk_site: *mut c_void) -> HRESULT {
    let new_site = if punk_site.is_null() {
        None
    } else {
        if let Err(hr) = validate_slots(punk_site, &[0, 1, 2]) {
            return hr;
        }
        match GuardedComPtr::retain(punk_site) {
            Ok(p) => Some(p),
            Err(hr) => return hr,
        }
    };
    let obj = EnumFilesObj::from_site(iface);
    let old = {
        let mut g = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.site, new_site.map(Arc::new))
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn enum_site_get_site(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let obj = EnumFilesObj::from_site(iface);
    let site_ptr = {
        let g = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(site) = g.site.as_ref() else {
            return E_FAIL;
        };
        // Pin without calling a reentrant guest AddRef under the state lock.
        Arc::clone(site)
    };
    let res = match guarded_qi(site_ptr.as_ptr(), &iid) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    ppv.write_unaligned(res.into_raw());
    S_OK
}

fn enum_files_vtables() -> (*const usize, *const usize) {
    let vtbl_enum = register_vtable_once(&ENUM_FILES_VTBL, || {
        [
            enum_files_qi as *const () as usize,
            enum_files_add_ref as *const () as usize,
            enum_files_release as *const () as usize,
            enum_files_find_first_file as *const () as usize,
            enum_files_find_first as *const () as usize,
            enum_files_find_first_with_handler as *const () as usize,
            enum_files_slot6_unimpl as *const () as usize,
            enum_files_find_next as *const () as usize,
            enum_files_set_info_class as *const () as usize,
        ]
    });
    let vtbl_site = register_vtable_once(&ENUM_SITE_VTBL, || {
        [
            enum_site_qi as *const () as usize,
            enum_site_add_ref as *const () as usize,
            enum_site_release as *const () as usize,
            enum_site_set_site as *const () as usize,
            enum_site_get_site as *const () as usize,
        ]
    });
    (vtbl_enum, vtbl_site)
}

/// `windows.storage.dll!STORAGE_CEnumFiles_CreateInstance` (Win11 `#536`, RVA `0x51e9d0` -> `0x4b1a0`).
///
/// Verified signature (`0x18004b1a0`):
/// `HRESULT STORAGE_CEnumFiles_CreateInstance(IUnknown *punkOuter, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn STORAGE_CEnumFiles_CreateInstance(
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }

    let (vtbl_enum, vtbl_site) = enum_files_vtables();
    let obj = Box::into_raw(Box::new(EnumFilesObj {
        vtbl_enum,
        vtbl_site,
        refs: AtomicU32::new(1),
        state: Mutex::new(EnumFilesState {
            handle: INVALID_HANDLE_VALUE,
            info_class: FILE_ID_BOTH_DIRECTORY_INFORMATION,
            base_dir: String::new(),
            site: None,
        }),
    }));
    let hr = EnumFilesObj::qi_impl(obj, &iid, ppv);
    EnumFilesObj::release_impl(obj);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_call_release, com_release, qi_helper, ComObj};
    use crate::misc::ole32::{CoTaskMemFree, CreateBindCtx};
    use crate::misc::propsys::PSCreateMemoryPropertyStore;
    use crate::strings::from_wide;
    use crate::types::LPWSTR;

    const IID_ISHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
    const IID_IPERSIST_FOLDER2: Guid = guid("1ac3d9f0-175c-11d1-95be-00609797ea4f");
    const IID_ICHILD_ID: Guid = guid("c412bf5b-91ea-4904-b34a-855504fbbf0b");
    const IID_UNKNOWN_DUMMY: Guid = guid("12345678-9abc-4def-8001-23456789abcd");
    const SIGDN_FILESYSPATH: u64 = 0x8005_8000;

    // --- Test Mock: IChildId ---
    struct MockChildId {
        pidl: Vec<u8>,
        refs_log: std::sync::Arc<AtomicU32>,
    }
    type MockChildIdObj = ComObj<MockChildId>;

    unsafe extern "win64" fn mc_qi(
        this: *mut MockChildIdObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_ICHILD_ID])
    }
    unsafe extern "win64" fn mc_add_ref(this: *mut MockChildIdObj) -> u32 {
        ComObj::inner(this).refs_log.fetch_add(1, Ordering::AcqRel);
        com_add_ref(this)
    }
    unsafe extern "win64" fn mc_release(this: *mut MockChildIdObj) -> u32 {
        ComObj::inner(this).refs_log.fetch_sub(1, Ordering::AcqRel);
        com_release(this)
    }
    unsafe extern "win64" fn mc_get_idlist(this: *mut MockChildIdObj) -> *const u8 {
        ComObj::inner(this).pidl.as_ptr()
    }
    fn new_mock_child(pidl: Vec<u8>, refs_log: std::sync::Arc<AtomicU32>) -> *mut c_void {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mc_qi as *const () as usize,
                mc_add_ref as *const () as usize,
                mc_release as *const () as usize,
                mc_get_idlist as *const () as usize,
            ]
        });
        refs_log.fetch_add(1, Ordering::AcqRel);
        ComObj::new(vtbl, MockChildId { pidl, refs_log }).cast()
    }

    // --- Test Mock: Lifetime Tracker IUnknown ---
    struct TrackedUnk {
        live: std::sync::Arc<AtomicU32>,
    }
    type TrackedUnkObj = ComObj<TrackedUnk>;

    unsafe extern "win64" fn tu_qi(
        this: *mut TrackedUnkObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let hr = qi_helper(this, riid, ppv, &[]);
        // qi_helper increments the COM header directly, bypassing tu_add_ref.
        if hr == S_OK {
            ComObj::inner(this).live.fetch_add(1, Ordering::AcqRel);
        }
        hr
    }
    unsafe extern "win64" fn tu_add_ref(this: *mut TrackedUnkObj) -> u32 {
        ComObj::inner(this).live.fetch_add(1, Ordering::AcqRel);
        com_add_ref(this)
    }
    unsafe extern "win64" fn tu_release(this: *mut TrackedUnkObj) -> u32 {
        ComObj::inner(this).live.fetch_sub(1, Ordering::AcqRel);
        com_release(this)
    }
    fn new_tracked_unk(live: std::sync::Arc<AtomicU32>) -> *mut c_void {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                tu_qi as *const () as usize,
                tu_add_ref as *const () as usize,
                tu_release as *const () as usize,
            ]
        });
        live.fetch_add(1, Ordering::AcqRel);
        ComObj::new(vtbl, TrackedUnk { live }).cast()
    }

    // --- Test Mock: IItemCollectionInit (11-arg slot 3) ---
    struct MockCollInit {
        captured: std::sync::Arc<Mutex<Option<[u64; 11]>>>,
    }
    type MockCollInitObj = ComObj<MockCollInit>;

    unsafe extern "win64" fn mci_qi(
        this: *mut MockCollInitObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(
            this,
            riid,
            ppv,
            &[IID_IITEM_COLLECTION_INIT, IID_UNKNOWN_DUMMY],
        )
    }
    unsafe extern "win64" fn mci_init(
        a0: u64,
        a1: u64,
        a2: u64,
        a3: u64,
        a4: u64,
        a5: u64,
        a6: u64,
        a7: u64,
        a8: u64,
        a9: u64,
        a10: u64,
    ) -> HRESULT {
        let this = a0 as *mut MockCollInitObj;
        let mut g = ComObj::inner(this).captured.lock().unwrap();
        *g = Some([a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10]);
        S_OK
    }
    fn new_mock_coll_init(captured: std::sync::Arc<Mutex<Option<[u64; 11]>>>) -> *mut c_void {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mci_qi as *const () as usize,
                com_add_ref::<MockCollInit> as *const () as usize,
                com_release::<MockCollInit> as *const () as usize,
                mci_init as *const () as usize,
            ]
        });
        ComObj::new(vtbl, MockCollInit { captured }).cast()
    }

    fn make_pkey(pid: u32) -> [u8; PROPERTYKEY_SIZE] {
        let mut buf = [0u8; PROPERTYKEY_SIZE];
        let g = guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9").to_bytes();
        buf[..16].copy_from_slice(&g);
        buf[16..20].copy_from_slice(&pid.to_le_bytes());
        buf
    }

    fn make_pv_u32(v: u32) -> [u8; PROPVARIANT_SIZE] {
        let mut pv = [0u8; PROPVARIANT_SIZE];
        pv[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
        pv[8..12].copy_from_slice(&v.to_le_bytes());
        pv
    }

    #[test]
    fn desktop_and_fs_folder_create_instance_bind_ctx_and_target_info() {
        let win_dir = String::from(r"C:\Temp\ws_storage_cached_folders");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let target_dir = format!(r"{win_dir}\SubTarget");
        std::fs::create_dir_all(mount.root.join("SubTarget")).unwrap();
        std::fs::write(mount.root.join("SubTarget").join("alpha.txt"), b"ok").unwrap();

        unsafe {
            // 1. CDesktopFolder_CreateInstanceWithBindContext: NULL pbc + real IBindCtx + unaligned out.
            let mut raw_out = [0xA5u8; 10];
            let unaligned_out = raw_out.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                CDesktopFolder_CreateInstanceWithBindContext(
                    null_mut(),
                    null_mut(),
                    &IID_ISHELL_FOLDER,
                    unaligned_out,
                ),
                S_OK
            );
            assert_eq!((raw_out[0], raw_out[9]), (0xA5, 0xA5));
            let desktop = unaligned_out.read_unaligned();
            assert!(!desktop.is_null());

            let mut pbc: *mut c_void = null_mut();
            assert_eq!(CreateBindCtx(0, &mut pbc), S_OK);
            assert!(!pbc.is_null());

            let mut desktop2: *mut c_void = null_mut();
            assert_eq!(
                CDesktopFolder_CreateInstanceWithBindContext(
                    null_mut(),
                    pbc,
                    &IID_ISHELL_FOLDER,
                    &mut desktop2,
                ),
                S_OK
            );
            assert!(!desktop2.is_null());

            // Non-executable / bogus pbc and non-null punkOuter are rejected cleanly.
            let mut fake_slot_mem = [0x90u8; 16]; // RW non-exec stack data
            let fake_vtbl = [fake_slot_mem.as_mut_ptr() as usize; 8];
            let mut fake_obj_ptr = fake_vtbl.as_ptr();
            let mut bad: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                CDesktopFolder_CreateInstanceWithBindContext(
                    null_mut(),
                    (&mut fake_obj_ptr as *mut *const usize).cast(),
                    &IID_ISHELL_FOLDER,
                    &mut bad,
                ),
                E_POINTER
            );
            assert!(bad.is_null());
            assert_eq!(
                CDesktopFolder_CreateInstanceWithBindContext(
                    desktop,
                    null_mut(),
                    &IID_ISHELL_FOLDER,
                    &mut bad,
                ),
                CLASS_E_NOAGGREGATION
            );

            // 2. CFSFolder_CreateFolder with real root PIDL + PERSIST_FOLDER_TARGET_INFO.
            let mut root_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHParseDisplayName(
                    to_wide_z(&win_dir).as_ptr(),
                    null_mut(),
                    &mut root_pidl,
                    0,
                    null_mut(),
                ),
                S_OK
            );
            let mut pfti = [0u8; PERSIST_FOLDER_TARGET_INFO_SIZE];
            let target_w = to_wide_z(&target_dir);
            std::ptr::copy_nonoverlapping(
                target_w.as_ptr().cast::<u8>(),
                pfti.as_mut_ptr().add(8),
                target_w.len() * 2,
            );
            pfti[1048..1052].copy_from_slice(&FILE_ATTRIBUTE_DIRECTORY.to_le_bytes());
            pfti[1052..1056].copy_from_slice(&(-1i32).to_le_bytes());

            let mut fs_raw = [0x5Cu8; 10];
            let fs_unaligned = fs_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                CFSFolder_CreateFolder(
                    null_mut(),
                    pbc,
                    root_pidl,
                    pfti.as_ptr(),
                    &IID_IPERSIST_FOLDER2,
                    fs_unaligned,
                ),
                S_OK
            );
            assert_eq!((fs_raw[0], fs_raw[9]), (0x5C, 0x5C));
            let pf2 = fs_unaligned.read_unaligned();
            assert!(!pf2.is_null());

            // Verify GetCurFolder returns the root PIDL.
            let mut cur_pidl: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(pf2, 5, (&mut cur_pidl as *mut *mut u8) as u64, 0, 0),
                S_OK
            );
            assert!(!cur_pidl.is_null());
            let mut path_buf = [0u16; 260];
            assert_ne!(
                shell32::SHGetPathFromIDListW(cur_pidl, path_buf.as_mut_ptr()),
                FALSE
            );
            let cur_str = from_wide(path_buf.as_ptr());
            assert!(cur_str.eq_ignore_ascii_case(&win_dir));
            shell32::ILFree(cur_pidl);

            // Reject network provider in PERSIST_FOLDER_TARGET_INFO and non-exec pbc.
            let mut net_pfti = pfti;
            let prov_w = to_wide_z("Microsoft Windows Network");
            std::ptr::copy_nonoverlapping(
                prov_w.as_ptr().cast::<u8>(),
                net_pfti.as_mut_ptr().add(528),
                prov_w.len() * 2,
            );
            assert_eq!(
                CFSFolder_CreateFolder(
                    null_mut(),
                    null_mut(),
                    root_pidl,
                    net_pfti.as_ptr(),
                    &IID_ISHELL_FOLDER,
                    &mut bad,
                ),
                hresult_from_win32(err::ERROR_NOT_SUPPORTED)
            );
            assert!(bad.is_null());

            assert_eq!(
                CFSFolder_CreateFolder(
                    null_mut(),
                    (&mut fake_obj_ptr as *mut *const usize).cast(),
                    root_pidl,
                    null(),
                    &IID_ISHELL_FOLDER,
                    &mut bad,
                ),
                E_POINTER
            );

            com_call_release(pf2);
            com_call_release(pbc);
            com_call_release(desktop2);
            com_call_release(desktop);
            shell32::ILFree(root_pidl);
        }
    }

    #[test]
    fn cached_shell_item_property_provider_and_lifetimes() {
        let win_dir = String::from(r"C:\Temp\ws_storage_cached_item");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let file_win = format!(r"{win_dir}\memo.txt");
        std::fs::write(mount.root.join("memo.txt"), b"cached-content").unwrap();

        unsafe {
            let mut dir_pidl: *mut u8 = null_mut();
            let mut file_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHParseDisplayName(
                    to_wide_z(&win_dir).as_ptr(),
                    null_mut(),
                    &mut dir_pidl,
                    0,
                    null_mut(),
                ),
                S_OK
            );
            assert_eq!(
                shell32::SHParseDisplayName(
                    to_wide_z(&file_win).as_ptr(),
                    null_mut(),
                    &mut file_pidl,
                    0,
                    null_mut(),
                ),
                S_OK
            );

            let mut fs_folder: *mut c_void = null_mut();
            assert_eq!(
                CFSFolder_CreateFolder(
                    null_mut(),
                    null_mut(),
                    dir_pidl,
                    null(),
                    &IID_ISHELL_FOLDER,
                    &mut fs_folder,
                ),
                S_OK
            );

            let last = shell32::ILFindLastID(file_pidl);
            let child_bytes = read_pidl_bytes_checked(last).unwrap();
            let child_refs = std::sync::Arc::new(AtomicU32::new(0));
            let child_id = new_mock_child(child_bytes, std::sync::Arc::clone(&child_refs));

            let extra_refs = std::sync::Arc::new(AtomicU32::new(0));
            let extra_obj = new_tracked_unk(std::sync::Arc::clone(&extra_refs));

            let mut store: *mut c_void = null_mut();
            assert_eq!(
                PSCreateMemoryPropertyStore(
                    IID_IPROPERTY_STORE_CACHE.to_bytes().as_ptr(),
                    &mut store,
                ),
                S_OK
            );

            let key = make_pkey(42);
            let pv_in = make_pv_u32(777);
            assert_eq!(
                com_call_slot(store, 6, key.as_ptr() as u64, pv_in.as_ptr() as u64, 0,),
                S_OK
            );

            let mut out_raw = [0x33u8; 10];
            let unaligned = out_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                CCachedShellItem_CreateInstance(
                    fs_folder,
                    child_id,
                    store,
                    extra_obj,
                    &IID_IShellItem2,
                    unaligned,
                ),
                S_OK
            );
            assert_eq!((out_raw[0], out_raw[9]), (0x33, 0x33));
            let item2 = unaligned.read_unaligned();
            assert!(!item2.is_null());
            assert_eq!(child_refs.load(Ordering::Acquire), 2);
            assert_eq!(extra_refs.load(Ordering::Acquire), 2);

            // Display name from backing IShellItem2.
            let mut dn: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(
                    item2,
                    5,
                    SIGDN_FILESYSPATH,
                    (&mut dn as *mut LPWSTR) as u64,
                    0,
                ),
                S_OK
            );
            assert!(from_wide(dn).eq_ignore_ascii_case(&file_win));
            CoTaskMemFree(dn.cast());

            // Cached UInt32 read through IShellItem2::GetUInt32 (slot 18).
            let mut val_u32 = 0u32;
            assert_eq!(
                com_call_slot(
                    item2,
                    18,
                    key.as_ptr() as u64,
                    (&mut val_u32 as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(val_u32, 777);

            // QI for verified IPropertyValueProvider (2ad6c81c-42dc-46b8-931b-ee0db2a20d1b).
            let mut prov: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(item2, &IID_IPROPERTY_VALUE_PROVIDER, &mut prov),
                S_OK
            );
            // HasProperty (slot 5) -> S_OK for cached key.
            assert_eq!(com_call_slot(prov, 5, key.as_ptr() as u64, 0, 0), S_OK);
            // SetPropertyValue (slot 4) with flags=0 -> STG_E_ACCESSDENIED; flags=1 -> S_OK.
            let pv_new = make_pv_u32(999);
            assert_eq!(
                com_call_slot(prov, 4, key.as_ptr() as u64, 0, pv_new.as_ptr() as u64),
                STG_E_ACCESSDENIED
            );
            assert_eq!(
                com_call_slot(prov, 4, key.as_ptr() as u64, 1, pv_new.as_ptr() as u64),
                S_OK
            );
            // GetPropertyValue (slot 3) with flags=1 (cache-only) reads updated value 999.
            let mut pv_out = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                com_call_slot(prov, 3, key.as_ptr() as u64, 1, pv_out.as_mut_ptr() as u64),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([pv_out[0], pv_out[1]]), VT_UI4);
            assert_eq!(u32::from_le_bytes(pv_out[8..12].try_into().unwrap()), 999);

            // Set state to PSC_NOTINSOURCE (2) -> HasProperty returns E_FAIL.
            assert_eq!(
                com_call_slot(store, 10, key.as_ptr() as u64, PSC_NOTINSOURCE as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(prov, 5, key.as_ptr() as u64, 0, 0), E_FAIL);

            com_call_release(prov);
            com_call_release(item2);
            // Verify retained callback lifetimes dropped back to caller's single reference.
            assert_eq!(child_refs.load(Ordering::Acquire), 1);
            assert_eq!(extra_refs.load(Ordering::Acquire), 1);

            com_call_release(store);
            com_call_release(extra_obj);
            com_call_release(child_id);
            com_call_release(fs_folder);
            shell32::ILFree(file_pidl);
            shell32::ILFree(dir_pidl);
            assert_eq!(child_refs.load(Ordering::Acquire), 0);
            assert_eq!(extra_refs.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn collection_factory_forwards_all_11_args_and_tracks_lifetimes() {
        unsafe {
            let live_item = std::sync::Arc::new(AtomicU32::new(0));
            let live_shape = std::sync::Arc::new(AtomicU32::new(0));
            let live_svc = std::sync::Arc::new(AtomicU32::new(0));
            let p_item = new_tracked_unk(std::sync::Arc::clone(&live_item));
            let p_shape = new_tracked_unk(std::sync::Arc::clone(&live_shape));
            let p_svc = new_tracked_unk(std::sync::Arc::clone(&live_svc));

            let mut factory: *mut c_void = null_mut();
            assert_eq!(
                CCollectionFactory_CreateInstance(
                    p_item,
                    p_shape,
                    p_svc,
                    0x14,
                    0x15,
                    0x16,
                    0x17,
                    0x18,
                    &IID_ICOLLECTION_FACTORY,
                    &mut factory,
                ),
                S_OK
            );
            assert!(!factory.is_null());
            assert_eq!(live_item.load(Ordering::Acquire), 2);
            assert_eq!(live_shape.load(Ordering::Acquire), 2);
            assert_eq!(live_svc.load(Ordering::Acquire), 2);

            let captured = std::sync::Arc::new(Mutex::new(None));
            let coll = new_mock_coll_init(std::sync::Arc::clone(&captured));
            let param4 = 0x1111_2222usize as *mut c_void;
            let param5 = 0x3333_4444usize as *mut c_void;
            let mut out_coll: *mut c_void = null_mut();

            // ICollectionFactory::CreateCollection is slot 3 (8 args including this).
            let create_fn = interface::method(factory, 3).unwrap();
            let hr = crate::call_guest8(
                create_fn,
                factory as u64,
                0,
                coll as u64,
                param4 as u64,
                param5 as u64,
                0,
                (&IID_UNKNOWN_DUMMY as *const Guid) as u64,
                (&mut out_coll as *mut *mut c_void) as u64,
            ) as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!(out_coll, coll);
            com_call_release(out_coll);

            let got = captured.lock().unwrap().expect("InitCollection invoked");
            assert_eq!(got[0], coll as u64);
            assert_eq!(got[1], 0x16); // arg6
            assert_eq!(got[2], param4 as u64);
            assert_eq!(got[3], p_shape as u64);
            assert_eq!(got[4], p_svc as u64);
            assert_eq!(got[5], 0x14); // arg4
            assert_eq!(got[6], 0x15); // arg5
            assert_eq!(got[7], param5 as u64);
            assert_eq!(got[8], 0x17); // arg7
            assert_eq!(got[9], 0x18); // arg8
            assert_eq!(got[10], factory as u64);

            // NULL punkColl honestly returns E_NOTIMPL.
            let mut null_res: *mut c_void = 0x1usize as *mut c_void;
            let hr_null = crate::call_guest8(
                create_fn,
                factory as u64,
                0,
                0,
                0,
                0,
                0,
                (&IID_IUnknown as *const Guid) as u64,
                (&mut null_res as *mut *mut c_void) as u64,
            ) as HRESULT;
            assert_eq!(hr_null, E_NOTIMPL);
            assert!(null_res.is_null());

            com_call_release(coll);
            com_call_release(factory);
            assert_eq!(live_item.load(Ordering::Acquire), 1);
            assert_eq!(live_shape.load(Ordering::Acquire), 1);
            assert_eq!(live_svc.load(Ordering::Acquire), 1);
            com_call_release(p_item);
            com_call_release(p_shape);
            com_call_release(p_svc);
            assert_eq!(live_item.load(Ordering::Acquire), 0);
            assert_eq!(live_shape.load(Ordering::Acquire), 0);
            assert_eq!(live_svc.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn enum_files_enumerates_temp_mount_info_classes_site_and_errors() {
        let win_dir = String::from(r"C:\Temp\ws_storage_cached_enum");
        let mount = crate::path::tests::temp_mount(&win_dir);
        std::fs::write(mount.root.join("one.txt"), b"111").unwrap();
        std::fs::write(mount.root.join("two.bin"), b"22222").unwrap();

        unsafe {
            let mut enum_raw = [0x77u8; 10];
            let unaligned = enum_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                STORAGE_CEnumFiles_CreateInstance(null_mut(), &IID_IENUM_FILES, unaligned),
                S_OK
            );
            assert_eq!((enum_raw[0], enum_raw[9]), (0x77, 0x77));
            let ef = unaligned.read_unaligned();
            assert!(!ef.is_null());

            // FindNext before FindFirst -> E_UNEXPECTED.
            let mut fd = [0u8; FIND_DATA_EX_SIZE];
            assert_eq!(
                com_call_slot(ef, 7, fd.as_mut_ptr() as u64, 0, 0),
                E_UNEXPECTED
            );

            // SetInfoClass (slot 8): invalid value 3 -> E_INVALIDARG; valid 0 -> S_OK.
            assert_eq!(com_call_slot(ef, 8, 3, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(ef, 8, 0, 0, 0), S_OK);

            // Reject UNC paths cleanly without host/network I/O.
            assert_eq!(
                com_call_slot(
                    ef,
                    4,
                    to_wide_z(r"\\server\share").as_ptr() as u64,
                    fd.as_mut_ptr() as u64,
                    0,
                ),
                E_ACCESSDENIED
            );

            // Enumerate all entries with FindFirst (slot 4) + FindNext (slot 7).
            let mut names = Vec::new();
            let mut saw_nonzero_fid = false;
            let mut hr = com_call_slot(
                ef,
                4,
                to_wide_z(&win_dir).as_ptr() as u64,
                fd.as_mut_ptr() as u64,
                0,
            );
            // SetInfoClass after handle open -> E_UNEXPECTED.
            assert_eq!(com_call_slot(ef, 8, 1, 0, 0), E_UNEXPECTED);
            while hr == S_OK {
                let name = from_wide(fd.as_ptr().add(0x2c).cast());
                let fid = u64::from_le_bytes(fd[0x250..0x258].try_into().unwrap());
                if name == "one.txt" || name == "two.bin" {
                    assert_ne!(fid, 0);
                    saw_nonzero_fid = true;
                }
                names.push(name);
                hr = com_call_slot(ef, 7, fd.as_mut_ptr() as u64, 0, 0);
            }
            assert_eq!(hr, S_FALSE);
            assert!(saw_nonzero_fid);
            assert!(names.iter().any(|n| n == "one.txt"));
            assert!(names.iter().any(|n| n == "two.bin"));

            // FindFirstFile (slot 3) with wildcard *.bin on a fresh instance with SetInfoClass(1) -> file_id == 0.
            let mut ef2: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CEnumFiles_CreateInstance(null_mut(), &IID_IENUM_FILES, &mut ef2),
                S_OK
            );
            assert_eq!(com_call_slot(ef2, 8, 1, 0, 0), S_OK);
            let pat = format!(r"{win_dir}\*.bin");
            assert_eq!(
                com_call_slot(
                    ef2,
                    3,
                    to_wide_z(&pat).as_ptr() as u64,
                    0,
                    fd.as_mut_ptr() as u64,
                ),
                S_OK
            );
            assert_eq!(from_wide(fd.as_ptr().add(0x2c).cast()), "two.bin");
            assert_eq!(u64::from_le_bytes(fd[0x250..0x258].try_into().unwrap()), 0);
            assert_eq!(com_call_slot(ef2, 7, fd.as_mut_ptr() as u64, 0, 0), S_FALSE);

            // IObjectWithSite roundtrip + lifetime check.
            let mut ows: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ef2, &IID_IOBJECT_WITH_SITE, &mut ows), S_OK);
            let site_live = std::sync::Arc::new(AtomicU32::new(0));
            let site = new_tracked_unk(std::sync::Arc::clone(&site_live));
            assert_eq!(com_call_slot(ows, 3, site as u64, 0, 0), S_OK);
            assert_eq!(site_live.load(Ordering::Acquire), 2);
            let mut got_site: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    ows,
                    4,
                    (&IID_IUnknown as *const Guid) as u64,
                    (&mut got_site as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(got_site, site);
            com_call_release(got_site);
            com_call_release(ows);
            com_call_release(ef2);
            assert_eq!(site_live.load(Ordering::Acquire), 1);
            com_call_release(site);
            assert_eq!(site_live.load(Ordering::Acquire), 0);

            com_call_release(ef);
        }
    }
}
