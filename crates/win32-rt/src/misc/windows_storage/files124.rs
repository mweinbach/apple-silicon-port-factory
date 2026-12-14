//! Verified `windows.storage.dll` shell registration, view settings, and
//! file-in-use COM exports:
//! - `CRegFolder_CreateAndInit` (Win11 `#129`, RVA `0x243980`; Wine 12 named)
//! - `CRegFolder_CreateInstance` (Win11 `#130`, RVA `0x2765A0`; Wine 12 named)
//! - `CViewSettings_CreateInstance` (Win11 `#143`, RVA `0x1D2200`; Wine 12 named)
//! - `GetInfoForFileInUse` (Win11 `#945`, RVA `0x3EE8D0`; Wine 12 `#945` + named)
//!
//! # Intentionally omitted export
//! `CPrivateProfileCache_Save` (Win11 `#127`, RVA `0x334830`) is left unresolved:
//! static disassembly of retail x64 `windows.storage.dll` `10.0.26100.863`
//! (`0x180334830` -> `GetPrivateProfileCache` `0x18025c5b0` ->
//! `CPrivateProfileCache::_SaveSharedMemCache` `0x1802a1978`) shows a zero-arg
//! `void` Explorer-only routine gated on `g_esServerMode == 3` that serializes
//! an unexported internal `CPrivateProfileCache` table (`[cache + 0x10]` count)
//! into Explorer's private cross-process shared-memory COM service
//! (`CLSID_MemoryMappedCacheMgr {1f486a52-3cb1-48fd-8f50-b8dc300d9f9d}` /
//! `{ecf31d61-e474-453c-bee7-de68e441c6d0}` / `GUID_PrivateProfileCache
//! {afbf9f1a-8ee8-4c77-af34-c647e37ca0d9}`). No exported API populates that
//! cache table, leaving zero genuine guest-local positive route without shipping
//! an inert `void` no-op or fabricating private COM services.
//!
//! # Static read-only ABI & behavior evidence
//! Verified against retail x64 `windows.storage.dll` `10.0.26100.863`
//! (SHA-256 `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//! ImageBase `0x180000000`) and matching public `Windows.Storage.pdb`
//! (CodeView GUID `3D78230DF041182ABEE03363FBB75385`):
//!
//! 1. `CRegFolder_CreateInstance(IUnknown *punkOuter, REFIID riid, void **ppv)` (`0x1802765A0`)
//!    and `CRegFolder_CreateAndInit(const REGITEMSINFO *prii, IUnknown *punkOuter, REFIID riid, void **ppv)` (`0x180243980`):
//!    - Zero `*ppv`; require `punkOuter != NULL` and `riid == IID_IUnknown` (else `E_FAIL`).
//!    - `_InitInstance` (`0x18012FC84`) weak-QIs `punkOuter` for `IID_IShellFolder2`
//!      (`93f2f68c-1d1b-11d3-a30e-00c04f79abd1`) and returns its `HRESULT` (`E_NOINTERFACE`
//!      if `punkOuter` does not expose `IShellFolder2`), plus optional `IShellIcon` /
//!      `IShellIconOverlay` / `IThumbnailHandlerFactory`.
//!    - `CRegFolder::Initialize(const REGITEMSINFO *prii)` (`0x18012F660`) validates
//!      `prii->dwFlags` (`+0x28`) in `{1, 2, 4}` (else `E_INVALIDARG`), copies `iReqItems`
//!      (`+0x1c`) `REQREGITEM` records (`0x30` bytes each, overflow -> `0x80070216`),
//!      `pszRegPath` (`+0x00`), `bFlags` (`+0x10`), `pszPrefix` (`+0x30`), `cbPadding`
//!      (`+0x38`), `bFlagsLegacy` (`+0x3c`).
//!    - Non-delegating `CUnkInner` (`0x18063D500`) answers `IID_IUnknown` directly and
//!      delegates other IIDs to `v_InternalQueryInterface` (`0x1801C8330`, QITAB `0x180637E90`:
//!      `IShellFolder`, `IShellFolder2`, `IRegItemFolder`, `IShellIcon`,
//!      `IObjectWithBackReferences`, plus `CLSID_RegFolder`). Inner tearoffs delegate
//!      `IUnknown` to `punkOuter`.
//!    - `IDLREGITEM` PIDL layout (`_CreateAndFillIDLREGITEM` `0x1800982D0`, `_IsReg`
//!      `0x18009C890`): `cb = cbPadding + 0x14`, `bFlags`, `bOrder`, zero padding,
//!      16-byte `CLSID`, 2-byte `0x0000` terminator. Enumerates `REQREGITEM`s plus
//!      `HKLM\<pszRegPath>` and `HKCU\<pszRegPath>` CLSID subkeys (`EnsureItems` `0x1800BBC58`).
//!
//! 2. `CViewSettings_CreateInstance(IShellFolder2 *psf, IShellFolderViewCB *psfvcb,
//!    IItemFilter *pif, REFIID riid, void **ppv)` (`0x1801D2200`):
//!    - QITAB `0x180650420`: `IViewSettings` (`782e7a6e-...`, 45 slots `0x180638CF8`),
//!      `IColumnManager` (`d8ec27bb-...`, 8 slots `0x180638E88`, `CM_COLUMNINFO.cbSize == 0xB8`
//!      else `E_UNEXPECTED` at `0x180506B3C`/`0x1805077C3`), `IObjectProvider` (`a6087428-...`),
//!      `IObjectWithSite` (`fc4801a3-...`), `IPersist` (`0000010c-...`), `IPersistFolder`
//!      (`000214ea-...`, `GetClassID` returns `E_NOTIMPL`, `Initialize` binds via
//!      `SHBindToObject` + `ReloadViewSettings`).
//!    - Fires `IViewSettingsEventSink` (`c9020956-e1b1-4ae2-a1c1-f74d5825ec01`, slot 3)
//!      outside internal locks with batching (`BeginBatchChange` / `EndBatchChange`).
//!    - Persists `"Mode"`, `"LogicalViewMode"`, `"FFlags"`, `"IconSize"` to site-provided
//!      `IPropertyBag` (`0x180171360`).
//!
//! 3. `GetInfoForFileInUse(IShellItem *psi, IFileIsInUse **ppfiu)` (`#945`, `0x1803EE8D0`):
//!    - Phase 1: `SearchRunningObjectTable` (`0x1803EE1C4`) calls `GetRunningObjectTable(0)`,
//!      `psi->GetDisplayName(SIGDN_FILESYSPATH = 0x80058000)`, `CreateFileMoniker`,
//!      `rot->EnumRunning`, filters `MKSYS_FILEMONIKER (2)`, checks
//!      `file_mk->CommonPrefixWith(mk)` + `file_mk->IsEqual(prefix) == S_OK`, calls
//!      `rot->GetObject(mk)` -> QI `IID_IFileIsInUse` (`64a1cbf0-3a1a-4461-9158-376969693950`),
//!      else wraps `IID_IOleObject` (`00000112-...`) in `CFileInUseWrapper` (`0x1803ED9C0`,
//!      vtable `0x1806681B8`: `GetAppName` via `GetUserClassID` + `ProgIDFromCLSID` +
//!      `AssocCreate` `ASSOCSTR_FRIENDLYAPPNAME`, `GetUsage` = `FUT_GENERIC (2)`,
//!      `GetCapabilities` = `OF_CAP_CANSWITCHTO (1)` iff `GetSwitchToHWND` returns non-null
//!      via `IOleWindow::GetWindow`, `CloseFile` = `E_UNEXPECTED`).
//!    - Phase 2: fallback `CFileInUseRestartManager_Create` (`0x1803ED910`, vtable
//!      `0x180668178`) runs `RmStartSession` -> `RmRegisterResources` -> `RmGetList`
//!      (5-attempt `ERROR_MORE_DATA` loop) -> `RmEndSession` -> `IFileIsInUse` (`GetAppName`
//!      returns `SHStrDupW` or `E_FAIL`, `GetUsage` = `2`, `GetCapabilities` = `0`,
//!      `GetSwitchToHWND` / `CloseFile` = `E_NOTIMPL`).

use crate::advapi32::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW};
use crate::com::{guid, register_vtable_once, Guid, IID_IPersist, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::{interface, ProgIDFromCLSID};
use crate::misc::ole32::{
    CoCreateInstance, CoTaskMemAlloc, CoTaskMemFree, CreateFileMoniker, GetRunningObjectTable,
};
use crate::misc::rstrtmgr::{
    RmEndSession, RmGetList, RmRegisterResources, RmStartSession, RM_PROCESS_INFO,
};
use crate::misc::shcore::SHStrDupW;
use crate::misc::shell32::{ILClone, ILCombine, ILFree, SHBindToObject};
use crate::misc::shlwapi::AssocCreate;
use crate::strings::to_wide_z;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE,
    HANDLE, HRESULT, LPCWSTR, LPWSTR, S_FALSE, S_OK, TRUE,
};
use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Verified IIDs, CLSIDs, PropertyKeys, and HRESULTs
// ---------------------------------------------------------------------------

const IID_ISHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
const IID_ISHELL_FOLDER2: Guid = guid("93f2f68c-1d1b-11d3-a30e-00c04f79abd1");
const IID_IENUM_IDLIST: Guid = guid("000214f2-0000-0000-c000-000000000046");
const IID_ISHELL_ICON: Guid = guid("000214e5-0000-0000-c000-000000000046");
const IID_IREG_ITEM_FOLDER: Guid = guid("94727de2-b2ed-41b5-9eb5-0939ea9d0efc");
const IID_IOBJECT_WITH_BACK_REFERENCES: Guid = guid("321a6a6a-d61f-4bf3-97ae-14be2986bb36");
const CLSID_REG_FOLDER: Guid = guid("0997898b-0713-11d2-a4aa-00c04f8eeb3e");

const IID_IVIEW_SETTINGS: Guid = guid("782e7a6e-99a8-46e8-bb94-896ede4f22e2");
const IID_ICOLUMN_MANAGER: Guid = guid("d8ec27bb-3f3b-4042-b10a-4acfd924d453");
const IID_IOBJECT_PROVIDER: Guid = guid("a6087428-3be3-4d73-b308-7c04a540bf1a");
const IID_IOBJECT_WITH_SITE: Guid = guid("fc4801a3-2ba9-11cf-a229-00aa003d7352");
const IID_IPERSIST_FOLDER: Guid = guid("000214ea-0000-0000-c000-000000000046");
const IID_IVIEW_SETTINGS_EVENT_SINK: Guid = guid("c9020956-e1b1-4ae2-a1c1-f74d5825ec01");
const IID_IPROPERTY_KEY_STORE: Guid = guid("75bd59aa-f23b-4963-aba4-0b355752a91b");
const IID_ISORT_COLUMN_ARRAY: Guid = guid("6dfc60fb-f2e9-459b-beb5-288f1a7c7d54");
const IID_IPROPERTY_BAG: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
const IID_ISERVICE_PROVIDER: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
const OID_PROPERTY_INFO: Guid = guid("94987089-9ae7-4590-8857-dc051da5c747");

const IID_IFILE_IS_IN_USE: Guid = guid("64a1cbf0-3a1a-4461-9158-376969693950");
const IID_IOLE_OBJECT: Guid = guid("00000112-0000-0000-c000-000000000046");
const IID_IOLE_WINDOW: Guid = guid("00000114-0000-0000-c000-000000000046");
const CLSID_QUERY_ASSOCIATIONS: Guid = guid("a07034fd-6caa-4954-ac3f-97a27216f98a");
const IID_IQUERY_ASSOCIATIONS: Guid = guid("c46ca590-3c3f-11d2-bee6-0000f805ca57");

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const INTSAFE_E_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as i32;
const HRESULT_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const TYPE_E_ELEMENTNOTFOUND: HRESULT = 0x8002_802Bu32 as i32;

const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const ERROR_SUCCESS: u32 = 0;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;

const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
const MKSYS_FILEMONIKER: u32 = 2;
const FUT_GENERIC: u32 = 2;
const OF_CAP_CANSWITCHTO: u32 = 0x0001;
const ASSOCF_NOTRUNCATE: u32 = 0x0000_0020;
const ASSOCSTR_FRIENDLYAPPNAME: u32 = 4;

const SHCONTF_FOLDERS: u32 = 0x0020;
const SHGDN_FORPARSING: u32 = 0x8000;
const SFGAO_FOLDER: u32 = 0x2000_0000;
const SFGAO_CANLINK: u32 = 0x0000_0004;
const CLSCTX_INPROC_AND_LOCAL: u32 = 0x5;

const FLVM_DETAILS: i32 = 1;
const FLVM_TILES: i32 = 2;
const FLVM_ICONS: i32 = 3;
const FLVM_LIST: i32 = 4;
const FLVM_CONTENT: i32 = 5;

const VSCE_VIEWMODE: u32 = 0x0001;
const VSCE_ICONSIZE: u32 = 0x0002;
const VSCE_SORT: u32 = 0x0004;
const VSCE_GROUPBY: u32 = 0x0008;
const VSCE_FOLDERFLAGS: u32 = 0x0010;
const VSCE_COLUMNS: u32 = 0x0020;
const VSCE_GROUPSUBSET: u32 = 0x0040;
const VSCE_GROUPSTATE: u32 = 0x0080;
const VSCE_RELOAD_ALL: u32 = 0x039F;

const CM_MASK_WIDTH: u32 = 0x0001;
const CM_MASK_DEFAULTWIDTH: u32 = 0x0002;
const CM_MASK_IDEALWIDTH: u32 = 0x0004;
const CM_MASK_NAME: u32 = 0x0008;
const CM_MASK_STATE: u32 = 0x0010;
const CM_STATE_VISIBLE: u32 = 0x0001;
const CM_ENUM_ALL: u32 = 1;
const CM_ENUM_VISIBLE: u32 = 2;

const MAX_WIDE_LEN: usize = 32_768;
const MAX_REQ_ITEMS: usize = 4096;
const MAX_REG_PADDING: u32 = 256;
const MAX_ROT_ITEMS: usize = 4096;
const MAX_COLUMNS: usize = 512;
const MAX_SINKS: usize = 1024;
const MAX_GROUP_STATES: usize = 4096;
const MAX_RM_PROCS: u32 = 65_536;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}
const _: () = assert!(size_of::<PropertyKey>() == 20);

const PKEY_NULL: PropertyKey = PropertyKey {
    fmtid: guid("00000000-0000-0000-0000-000000000000"),
    pid: 0,
};
const PKEY_ITEM_NAME_DISPLAY: PropertyKey = PropertyKey {
    fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
    pid: 10,
};
const PKEY_DATE_MODIFIED: PropertyKey = PropertyKey {
    fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
    pid: 14,
};
const PKEY_ITEM_TYPE_TEXT: PropertyKey = PropertyKey {
    fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
    pid: 4,
};
const PKEY_SIZE: PropertyKey = PropertyKey {
    fmtid: guid("b725f130-47ef-101a-a5f1-02608c9eebac"),
    pid: 12,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct SortColumn {
    propkey: PropertyKey,
    direction: i32,
}
const _: () = assert!(size_of::<SortColumn>() == 24);

/// Retail Win64 `CM_COLUMNINFO` (`0xB8` = 184 bytes; `0x180506B3C` / `0x1805077C3`).
#[repr(C)]
#[derive(Clone, Copy)]
struct CmColumnInfo {
    cb_size: u32,
    dw_mask: u32,
    dw_state: u32,
    u_width: u32,
    u_default_width: u32,
    u_ideal_width: u32,
    wsz_name: [u16; 80],
}
const _: () = assert!(size_of::<CmColumnInfo>() == 0xB8);

/// Retail Win64 `REQREGITEM` (`0x30` = 48 bytes; `g_asDesktopReqItems` `0x1807A6000`).
#[repr(C)]
#[derive(Clone, Copy)]
struct ReqRegItemRaw {
    pclsid: *const Guid,
    u_name_id: u32,
    _pad0: u32,
    psz_icon_file: LPCWSTR,
    i_def_icon: i32,
    b_order: u8,
    _pad1: [u8; 3],
    dw_attributes: u32,
    _pad2: u32,
    psz_policy: LPCWSTR,
}
const _: () = assert!(size_of::<ReqRegItemRaw>() == 0x30);

/// Retail Win64 `REGITEMSINFO` (`0x50` = 80 bytes; `CRegFolder::Initialize` `0x18012F660`).
#[repr(C)]
pub struct RegItemsInfo {
    pub psz_reg_path: LPCWSTR,
    pub pfn_create: *mut c_void,
    pub b_flags: u8,
    pub _pad0: [u8; 3],
    pub i_order: i32,
    pub dw_sort_attrib: u32,
    pub i_req_items: i32,
    pub p_req_items: *const c_void,
    pub dw_flags: u32,
    pub _pad1: u32,
    pub psz_prefix: LPCWSTR,
    pub cb_padding: u32,
    pub b_flags_legacy: u8,
    pub _pad2: [u8; 3],
    pub p_required_delegates: *const Guid,
    pub c_required_delegates: u32,
    pub _pad3: u32,
}
const _: () = assert!(size_of::<RegItemsInfo>() == 0x50);

/// Win64 `STRRET` (272 bytes: `uType` at `+0`, `pOleStr` / `uOffset` / `cStr[260]` at `+8`).
const STRRET_BYTES: usize = 272;
const STRRET_WSTR: u32 = 0;
const STRRET_CSTR: u32 = 2;
/// Win64 `SHELLDETAILS` (`fmt` + `cxChar` + `STRRET` = 280 bytes).
const SHELLDETAILS_BYTES: usize = 280;

/// Win64 `VARIANT` (24 bytes: `vt` at `+0`, `ulVal` at `+8`).
#[repr(C)]
#[derive(Clone, Copy)]
struct VariantRaw {
    vt: u16,
    res1: u16,
    res2: u16,
    res3: u16,
    val0: u64,
    val1: u64,
}
const _: () = assert!(size_of::<VariantRaw>() == 24);
const VT_UI4: u16 = 19;
const VT_I4: u16 = 3;

// ---------------------------------------------------------------------------
// Guard-page & unaligned guest memory + validated COM invocation helpers
// ---------------------------------------------------------------------------

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    let signed = code as i32;
    if signed <= 0 {
        signed
    } else {
        ((code & 0xFFFF) | 0x8007_0000) as i32
    }
}

#[inline]
fn is_accessible(addr: usize, len: usize, write: bool) -> bool {
    addr != 0 && addr.checked_add(len).is_some() && inaccessible(addr, len, write).is_none()
}

#[inline]
unsafe fn validate_pidl_head(pidl: *const u8) -> Result<usize, HRESULT> {
    if pidl.is_null() {
        return Err(E_INVALIDARG);
    }
    if !is_accessible(pidl as usize, 2, false) {
        return Err(E_POINTER);
    }
    let cb = pidl.cast::<u16>().read_unaligned() as usize;
    if cb == 0 {
        return Ok(0);
    }
    if cb < 2 || !is_accessible(pidl as usize, cb, false) {
        return Err(E_POINTER);
    }
    Ok(cb)
}

#[inline]
unsafe fn prepare_out_ptr<T>(ppv: *mut *mut T) -> Result<(), HRESULT> {
    if !is_accessible(ppv as usize, size_of::<*mut T>(), true) {
        return Err(E_POINTER);
    }
    ppv.write_unaligned(null_mut());
    Ok(())
}

#[inline]
unsafe fn read_guid_checked(ptr: *const Guid) -> Option<Guid> {
    if !is_accessible(ptr as usize, size_of::<Guid>(), false) {
        return None;
    }
    Some(ptr.read_unaligned())
}

#[inline]
unsafe fn read_pkey_checked(ptr: *const PropertyKey) -> Option<PropertyKey> {
    if !is_accessible(ptr as usize, size_of::<PropertyKey>(), false) {
        return None;
    }
    Some(ptr.read_unaligned())
}

#[inline]
unsafe fn write_pkey_checked(ptr: *mut PropertyKey, pk: PropertyKey) -> Result<(), HRESULT> {
    if !is_accessible(ptr as usize, size_of::<PropertyKey>(), true) {
        return Err(E_POINTER);
    }
    ptr.write_unaligned(pk);
    Ok(())
}

#[inline]
unsafe fn write_u32_checked(ptr: *mut u32, val: u32) -> Result<(), HRESULT> {
    if !is_accessible(ptr as usize, size_of::<u32>(), true) {
        return Err(E_POINTER);
    }
    ptr.write_unaligned(val);
    Ok(())
}

#[inline]
unsafe fn write_i32_checked(ptr: *mut i32, val: i32) -> Result<(), HRESULT> {
    if !is_accessible(ptr as usize, size_of::<i32>(), true) {
        return Err(E_POINTER);
    }
    ptr.write_unaligned(val);
    Ok(())
}

unsafe fn read_wide_z_checked(ptr: LPCWSTR, max_units: usize) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    let base = ptr as usize;
    let mut out = Vec::new();
    for i in 0..max_units {
        let Some(addr) = base.checked_add(i * 2) else {
            return Err(E_POINTER);
        };
        if !is_accessible(addr, 2, false) {
            return Err(E_POINTER);
        }
        let ch = (addr as *const u16).read_unaligned();
        if ch == 0 {
            return Ok(out);
        }
        out.push(ch);
    }
    Err(E_POINTER)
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

unsafe fn call_com_release(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    if let Ok(target) = interface::method(obj, 2) {
        let _ = crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn call_com_addref(obj: *mut c_void) -> Result<u32, HRESULT> {
    let target = interface::method(obj, 1)?;
    Ok(crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0) as u32)
}

unsafe fn pin_and_write_out_ptr_hr(
    ppv: *mut *mut c_void,
    obj: *mut c_void,
    ok_hr: HRESULT,
) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        call_com_release(obj);
        return E_POINTER;
    }
    ppv.write_unaligned(obj);
    ok_hr
}

unsafe fn pin_and_write_out_ptr(ppv: *mut *mut c_void, obj: *mut c_void) -> HRESULT {
    pin_and_write_out_ptr_hr(ppv, obj, S_OK)
}

struct GuardedComPtr(*mut c_void);

unsafe impl Send for GuardedComPtr {}
unsafe impl Sync for GuardedComPtr {}

impl GuardedComPtr {
    /// Take ownership of an already-AddRef'd COM pointer after validating its
    /// `Release` slot (slot 2) and every required interface slot. If a required
    /// slot check fails after `Release` succeeds, the guard drops and releases
    /// `raw` cleanly.
    unsafe fn from_raw_checked(raw: *mut c_void, required_slots: &[usize]) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_FAIL);
        }
        interface::method(raw, 2)?;
        let guard = Self(raw);
        for &slot in required_slots {
            interface::method(raw, slot)?;
        }
        Ok(guard)
    }

    unsafe fn retain(raw: *mut c_void, required_slots: &[usize]) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_POINTER);
        }
        interface::method(raw, 0)?;
        let addref = interface::method(raw, 1)?;
        interface::method(raw, 2)?;
        for &slot in required_slots {
            interface::method(raw, slot)?;
        }
        let refs = crate::call_guest8(addref, raw as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
        if refs == 0 {
            return Err(E_POINTER);
        }
        Ok(Self(raw))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    #[inline]
    fn into_raw(self) -> *mut c_void {
        let p = self.0;
        std::mem::forget(self);
        p
    }
}

impl Drop for GuardedComPtr {
    fn drop(&mut self) {
        unsafe {
            call_com_release(self.0);
        }
    }
}

struct CoTaskMemGuard<T>(*mut T);

impl<T> Drop for CoTaskMemGuard<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if crate::misc::combase::malloc::owns(self.0.cast()) {
                    CoTaskMemFree(self.0.cast());
                }
            }
        }
    }
}

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn format_guid_braced_upper(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    )
}

fn parse_guid_braced(s: &str) -> Option<Guid> {
    let b = s.as_bytes();
    if b.len() != 38 || b[0] != b'{' || b[37] != b'}' {
        return None;
    }
    if b[9] != b'-' || b[14] != b'-' || b[19] != b'-' || b[24] != b'-' {
        return None;
    }
    let d1 = u32::from_str_radix(&s[1..9], 16).ok()?;
    let d2 = u16::from_str_radix(&s[10..14], 16).ok()?;
    let d3 = u16::from_str_radix(&s[15..19], 16).ok()?;
    let mut d4 = [0u8; 8];
    d4[0] = u8::from_str_radix(&s[20..22], 16).ok()?;
    d4[1] = u8::from_str_radix(&s[22..24], 16).ok()?;
    for i in 0..6 {
        let start = 25 + i * 2;
        d4[2 + i] = u8::from_str_radix(&s[start..start + 2], 16).ok()?;
    }
    Some(Guid::new(d1, d2, d3, d4))
}

unsafe fn alloc_cotask_wide(text: &str) -> Result<*mut u16, HRESULT> {
    let wide = to_wide_z(text);
    let bytes = wide.len().checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    let buf = CoTaskMemAlloc(bytes).cast::<u16>();
    if buf.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), buf.cast::<u8>(), bytes);
    Ok(buf)
}

unsafe fn write_strret_wstr(p_str: *mut c_void, text: &str) -> HRESULT {
    if !is_accessible(p_str as usize, STRRET_BYTES, true) {
        return E_POINTER;
    }
    let wide = match alloc_cotask_wide(text) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    std::ptr::write_bytes(p_str.cast::<u8>(), 0, STRRET_BYTES);
    p_str.cast::<u32>().write_unaligned(STRRET_WSTR);
    p_str.cast::<u8>().add(8).cast::<*mut u16>().write_unaligned(wide);
    S_OK
}

unsafe fn read_reg_sz_value(root: HANDLE, subkey: &str, value_name: Option<&str>) -> Option<String> {
    let sub_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return None;
    }
    let _guard = RegKeyGuard(hkey);
    let val_w = value_name.map(to_wide_z);
    let val_ptr = val_w.as_ref().map_or(null(), |v| v.as_ptr());
    let mut ty = 0u32;
    let mut cb = 0u32;
    let rc = RegQueryValueExW(hkey, val_ptr, null_mut(), &mut ty, null_mut(), &mut cb);
    if rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) || cb < 2 || cb > 65_536 {
        return None;
    }
    let mut buf = vec![0u8; cb as usize];
    let rc2 = RegQueryValueExW(
        hkey,
        val_ptr,
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb,
    );
    if rc2 != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) || (cb as usize) > buf.len() {
        return None;
    }
    let units: Vec<u16> = buf[..(cb as usize & !1)]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    let s = String::from_utf16_lossy(&units);
    if s.is_empty() { None } else { Some(s) }
}

unsafe fn read_reg_dword_value(root: HANDLE, subkey: &str, value_name: &str) -> Option<u32> {
    let sub_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return None;
    }
    let _guard = RegKeyGuard(hkey);
    let val_w = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut val = 0u32;
    let mut cb = 4u32;
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        (&raw mut val).cast::<u8>(),
        &mut cb,
    );
    if rc == ERROR_SUCCESS && ty == REG_DWORD && cb == 4 {
        Some(val)
    } else {
        None
    }
}

// ===========================================================================
// 1. GetInfoForFileInUse (#945, RVA 0x3EE8D0)
// ===========================================================================

/// Guest-visible COM header contains only the vtable pointer; private COM
/// refcount and owned `IOleObject` live exclusively in `LIVE_FIU_WRAP`.
struct FileInUseWrapperObj {
    _header: Box<UnsafeCell<usize>>,
    ole_obj: Arc<GuardedComPtr>,
}

unsafe impl Send for FileInUseWrapperObj {}
unsafe impl Sync for FileInUseWrapperObj {}

type FiuWrapTable = HashMap<usize, (u32, Arc<FileInUseWrapperObj>)>;
static LIVE_FIU_WRAP: LazyLock<Mutex<FiuWrapTable>> = LazyLock::new(Default::default);

fn create_fiu_wrapper(ole_obj: Arc<GuardedComPtr>) -> *mut c_void {
    let header = Box::new(UnsafeCell::new(fiu_wrap_vtable() as usize));
    let addr = header.get() as usize;
    let obj = Arc::new(FileInUseWrapperObj {
        _header: header,
        ole_obj,
    });
    LIVE_FIU_WRAP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(addr, (1, obj));
    addr as *mut c_void
}

fn pin_fiu_wrap(this: *mut c_void) -> Option<Arc<FileInUseWrapperObj>> {
    if this.is_null() {
        return None;
    }
    let table = LIVE_FIU_WRAP.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&(this as usize))?.1))
}

unsafe extern "win64" fn fiu_wrap_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if this.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let mut table = LIVE_FIU_WRAP.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IFILE_IS_IN_USE {
        *refs = refs.saturating_add(1);
        drop(table);
        ppv.write_unaligned(this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn fiu_wrap_addref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut table = LIVE_FIU_WRAP.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

unsafe extern "win64" fn fiu_wrap_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let retired = {
        let mut table = LIVE_FIU_WRAP.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&(this as usize)) else {
            return 0;
        };
        *refs -= 1;
        if *refs != 0 {
            return *refs;
        }
        table.remove(&(this as usize))
    };
    drop(retired);
    0
}

unsafe fn get_app_name_from_clsid(clsid: &Guid) -> Result<*mut u16, HRESULT> {
    let mut qa_raw: *mut c_void = null_mut();
    let hr = AssocCreate(&CLSID_QUERY_ASSOCIATIONS, &IID_IQUERY_ASSOCIATIONS, &mut qa_raw);
    if hr < 0 {
        return Err(hr);
    }
    let qa = GuardedComPtr::from_raw_checked(qa_raw, &[3, 4])?;

    let mut progid_raw: LPWSTR = null_mut();
    let hr = ProgIDFromCLSID(clsid, &mut progid_raw);
    let _progid_guard: CoTaskMemGuard<u16>;
    let progid_fallback: Vec<u16>;
    let progid_ptr: LPCWSTR = if hr >= 0 && !progid_raw.is_null() {
        _progid_guard = CoTaskMemGuard(progid_raw);
        let units = read_wide_z_checked(progid_raw, MAX_WIDE_LEN)?;
        if units.is_empty() {
            return Err(E_FAIL);
        }
        progid_raw
    } else {
        _progid_guard = CoTaskMemGuard(null_mut());
        let user_key = format!(
            "Software\\Classes\\CLSID\\{}\\ProgID",
            format_guid_braced_upper(clsid)
        );
        let Some(progid_str) = read_reg_sz_value(HKCU, &user_key, None) else {
            return Err(if hr < 0 { hr } else { E_FAIL });
        };
        progid_fallback = to_wide_z(&progid_str);
        progid_fallback.as_ptr()
    };

    // IQueryAssociations::Init(0, progid, NULL, NULL) (slot 3)
    let hr = call_com_hr(qa.as_ptr(), 3, &[0, progid_ptr as u64, 0, 0]);
    if hr < 0 {
        return Err(hr);
    }

    // IQueryAssociations::GetString(ASSOCF_NOTRUNCATE, ASSOCSTR_FRIENDLYAPPNAME, NULL, NULL, &cch) (slot 4)
    let mut cch: u32 = 0;
    let hr_len = call_com_hr(
        qa.as_ptr(),
        4,
        &[
            ASSOCF_NOTRUNCATE as u64,
            ASSOCSTR_FRIENDLYAPPNAME as u64,
            0,
            0,
            (&raw mut cch) as u64,
        ],
    );
    if hr_len < 0 {
        return Err(hr_len);
    }
    if cch == 0 || cch as usize > MAX_WIDE_LEN {
        return Err(E_FAIL);
    }

    let mut buf = vec![0u16; cch as usize];
    let hr = call_com_hr(
        qa.as_ptr(),
        4,
        &[
            ASSOCF_NOTRUNCATE as u64,
            ASSOCSTR_FRIENDLYAPPNAME as u64,
            0,
            buf.as_mut_ptr() as u64,
            (&raw mut cch) as u64,
        ],
    );
    if hr < 0 {
        return Err(hr);
    }
    if !buf.contains(&0) {
        buf.push(0);
    }
    if buf[0] == 0 {
        return Err(E_FAIL);
    }
    let mut out_str: *mut u16 = null_mut();
    let hr = SHStrDupW(buf.as_ptr(), &mut out_str);
    if hr < 0 || out_str.is_null() {
        return Err(if hr < 0 { hr } else { E_OUTOFMEMORY });
    }
    Ok(out_str)
}

unsafe extern "win64" fn fiu_wrap_get_app_name(
    this: *mut c_void,
    ppsz_name: *mut LPWSTR,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsz_name) {
        return hr;
    }
    let Some(obj) = pin_fiu_wrap(this) else {
        return E_POINTER;
    };
    let mut clsid = Guid::default();
    // IOleObject::GetUserClassID (slot 15, +0x78)
    let hr = call_com_hr(obj.ole_obj.as_ptr(), 15, &[(&raw mut clsid) as u64]);
    if hr < 0 {
        return hr;
    }
    let name_ptr = match get_app_name_from_clsid(&clsid) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !is_accessible(ppsz_name as usize, size_of::<LPWSTR>(), true) {
        CoTaskMemFree(name_ptr.cast());
        return E_POINTER;
    }
    ppsz_name.write_unaligned(name_ptr);
    S_OK
}

unsafe extern "win64" fn fiu_wrap_get_usage(this: *mut c_void, pfut: *mut u32) -> HRESULT {
    if pin_fiu_wrap(this).is_none() {
        return E_POINTER;
    }
    match write_u32_checked(pfut, FUT_GENERIC) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe fn fiu_wrap_get_switch_to_hwnd_inner(
    obj: &FileInUseWrapperObj,
) -> Result<*mut c_void, HRESULT> {
    let mut ole_win_raw: *mut c_void = null_mut();
    let hr = call_com_hr(
        obj.ole_obj.as_ptr(),
        0,
        &[
            std::ptr::from_ref(&IID_IOLE_WINDOW) as u64,
            (&raw mut ole_win_raw) as u64,
        ],
    );
    if hr < 0 {
        return Err(hr);
    }
    if ole_win_raw.is_null() {
        return Err(E_NOINTERFACE);
    }
    let ole_win = GuardedComPtr::from_raw_checked(ole_win_raw, &[3])?;
    let mut hwnd: *mut c_void = null_mut();
    // IOleWindow::GetWindow (slot 3, +0x18)
    let hr = call_com_hr(ole_win.as_ptr(), 3, &[(&raw mut hwnd) as u64]);
    drop(ole_win);
    if hr < 0 {
        return Err(hr);
    }
    Ok(hwnd)
}

unsafe extern "win64" fn fiu_wrap_get_switch_to_hwnd(
    this: *mut c_void,
    phwnd: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(phwnd) {
        return hr;
    }
    let Some(obj) = pin_fiu_wrap(this) else {
        return E_POINTER;
    };
    let hwnd = match fiu_wrap_get_switch_to_hwnd_inner(&obj) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    if !is_accessible(phwnd as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    phwnd.write_unaligned(hwnd);
    S_OK
}

unsafe extern "win64" fn fiu_wrap_get_capabilities(
    this: *mut c_void,
    pdw_cap_flags: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_fiu_wrap(this) else {
        return E_POINTER;
    };
    if let Err(hr) = write_u32_checked(pdw_cap_flags, 0) {
        return hr;
    }
    let caps = match fiu_wrap_get_switch_to_hwnd_inner(&obj) {
        Ok(hwnd) if !hwnd.is_null() => OF_CAP_CANSWITCHTO,
        _ => 0,
    };
    if let Err(hr) = write_u32_checked(pdw_cap_flags, caps) {
        return hr;
    }
    S_OK
}

unsafe extern "win64" fn fiu_wrap_close_file(this: *mut c_void) -> HRESULT {
    if pin_fiu_wrap(this).is_none() {
        return E_POINTER;
    }
    E_UNEXPECTED
}

fn fiu_wrap_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fiu_wrap_qi as *const () as usize,
            fiu_wrap_addref as *const () as usize,
            fiu_wrap_release as *const () as usize,
            fiu_wrap_get_app_name as *const () as usize,
            fiu_wrap_get_usage as *const () as usize,
            fiu_wrap_get_capabilities as *const () as usize,
            fiu_wrap_get_switch_to_hwnd as *const () as usize,
            fiu_wrap_close_file as *const () as usize,
        ]
    })
}

/// Guest-visible COM header contains only the vtable pointer; private COM
/// refcount and Restart Manager app name live exclusively in `LIVE_FIU_RM`.
struct FileInUseRestartManagerObj {
    _header: Box<UnsafeCell<usize>>,
    app_name: Option<Vec<u16>>,
}

unsafe impl Send for FileInUseRestartManagerObj {}
unsafe impl Sync for FileInUseRestartManagerObj {}

type FiuRmTable = HashMap<usize, (u32, Arc<FileInUseRestartManagerObj>)>;
static LIVE_FIU_RM: LazyLock<Mutex<FiuRmTable>> = LazyLock::new(Default::default);

fn create_fiu_rm(app_name: Option<Vec<u16>>) -> *mut c_void {
    let header = Box::new(UnsafeCell::new(fiu_rm_vtable() as usize));
    let addr = header.get() as usize;
    let obj = Arc::new(FileInUseRestartManagerObj {
        _header: header,
        app_name,
    });
    LIVE_FIU_RM
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(addr, (1, obj));
    addr as *mut c_void
}

fn pin_fiu_rm(this: *mut c_void) -> Option<Arc<FileInUseRestartManagerObj>> {
    if this.is_null() {
        return None;
    }
    let table = LIVE_FIU_RM.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&(this as usize))?.1))
}

unsafe extern "win64" fn fiu_rm_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if this.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let mut table = LIVE_FIU_RM.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IFILE_IS_IN_USE {
        *refs = refs.saturating_add(1);
        drop(table);
        ppv.write_unaligned(this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn fiu_rm_addref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut table = LIVE_FIU_RM.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

unsafe extern "win64" fn fiu_rm_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let retired = {
        let mut table = LIVE_FIU_RM.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&(this as usize)) else {
            return 0;
        };
        *refs -= 1;
        if *refs != 0 {
            return *refs;
        }
        table.remove(&(this as usize))
    };
    drop(retired);
    0
}

unsafe extern "win64" fn fiu_rm_get_app_name(
    this: *mut c_void,
    ppsz_name: *mut LPWSTR,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsz_name) {
        return hr;
    }
    let Some(obj) = pin_fiu_rm(this) else {
        return E_POINTER;
    };
    let Some(name) = obj.app_name.as_ref() else {
        return E_FAIL;
    };
    let mut out_str: *mut u16 = null_mut();
    let hr = SHStrDupW(name.as_ptr(), &mut out_str);
    if hr < 0 || out_str.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    if !is_accessible(ppsz_name as usize, size_of::<LPWSTR>(), true) {
        CoTaskMemFree(out_str.cast());
        return E_POINTER;
    }
    ppsz_name.write_unaligned(out_str);
    S_OK
}

unsafe extern "win64" fn fiu_rm_get_usage(this: *mut c_void, pfut: *mut u32) -> HRESULT {
    if pin_fiu_rm(this).is_none() {
        return E_POINTER;
    }
    match write_u32_checked(pfut, FUT_GENERIC) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fiu_rm_get_capabilities(
    this: *mut c_void,
    pdw_cap_flags: *mut u32,
) -> HRESULT {
    if pin_fiu_rm(this).is_none() {
        return E_POINTER;
    }
    match write_u32_checked(pdw_cap_flags, 0) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fiu_rm_get_switch_to_hwnd(
    this: *mut c_void,
    phwnd: *mut *mut c_void,
) -> HRESULT {
    if pin_fiu_rm(this).is_none() {
        return E_POINTER;
    }
    if !phwnd.is_null() {
        if let Err(hr) = prepare_out_ptr(phwnd) {
            return hr;
        }
    }
    E_NOTIMPL
}

unsafe extern "win64" fn fiu_rm_close_file(this: *mut c_void) -> HRESULT {
    if pin_fiu_rm(this).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

fn fiu_rm_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fiu_rm_qi as *const () as usize,
            fiu_rm_addref as *const () as usize,
            fiu_rm_release as *const () as usize,
            fiu_rm_get_app_name as *const () as usize,
            fiu_rm_get_usage as *const () as usize,
            fiu_rm_get_capabilities as *const () as usize,
            fiu_rm_get_switch_to_hwnd as *const () as usize,
            fiu_rm_close_file as *const () as usize,
        ]
    })
}

unsafe fn get_info_from_moniker(rot: *mut c_void, mk: *mut c_void) -> Result<GuardedComPtr, HRESULT> {
    let mut punk_raw: *mut c_void = null_mut();
    // IRunningObjectTable::GetObject (slot 6, +0x30)
    let hr = call_com_hr(rot, 6, &[mk as u64, (&raw mut punk_raw) as u64]);
    if hr != S_OK {
        return Err(E_FAIL);
    }
    let punk = GuardedComPtr::from_raw_checked(punk_raw, &[0])?;

    // Direct IFileIsInUse QI first (`0x1803edd14`)
    let mut fiu_raw: *mut c_void = null_mut();
    let hr = call_com_hr(
        punk.as_ptr(),
        0,
        &[
            std::ptr::from_ref(&IID_IFILE_IS_IN_USE) as u64,
            (&raw mut fiu_raw) as u64,
        ],
    );
    if hr >= 0 && !fiu_raw.is_null() {
        return GuardedComPtr::from_raw_checked(fiu_raw, &[0, 1, 2, 3, 4, 5, 6, 7]);
    }

    // Fallback: CFileInUseWrapper_Create (`0x1803ed9c0`) wrapping IOleObject
    let mut ole_raw: *mut c_void = null_mut();
    let hr = call_com_hr(
        punk.as_ptr(),
        0,
        &[
            std::ptr::from_ref(&IID_IOLE_OBJECT) as u64,
            (&raw mut ole_raw) as u64,
        ],
    );
    if hr < 0 {
        return Err(hr);
    }
    if ole_raw.is_null() {
        return Err(E_NOINTERFACE);
    }
    let ole_obj = GuardedComPtr::from_raw_checked(ole_raw, &[0, 1, 2, 15])?;
    let wrapped = create_fiu_wrapper(Arc::new(ole_obj));
    Ok(GuardedComPtr(wrapped))
}

unsafe fn search_running_object_table(path_z: &[u16]) -> Result<GuardedComPtr, HRESULT> {
    let mut rot_raw: *mut c_void = null_mut();
    let hr = GetRunningObjectTable(0, &mut rot_raw);
    if hr < 0 {
        return Err(hr);
    }
    let rot = GuardedComPtr::from_raw_checked(rot_raw, &[6, 9])?;

    let mut file_mk_raw: *mut c_void = null_mut();
    let hr = CreateFileMoniker(path_z.as_ptr(), &mut file_mk_raw);
    if hr < 0 {
        return Err(hr);
    }
    let file_mk = GuardedComPtr::from_raw_checked(file_mk_raw, &[13, 18])?;

    let mut enum_raw: *mut c_void = null_mut();
    // IRunningObjectTable::EnumRunning (slot 9, +0x48)
    let hr = call_com_hr(rot.as_ptr(), 9, &[(&raw mut enum_raw) as u64]);
    if hr < 0 {
        return Err(hr);
    }
    let enum_mk = GuardedComPtr::from_raw_checked(enum_raw, &[3])?;

    let mut last_hr = E_FAIL;
    for _ in 0..MAX_ROT_ITEMS {
        let mut mk_raw: *mut c_void = null_mut();
        let mut fetched: u32 = 0;
        // IEnumMoniker::Next(1, &mk, &fetched) (slot 3, +0x18)
        let next_hr = call_com_hr(
            enum_mk.as_ptr(),
            3,
            &[1, (&raw mut mk_raw) as u64, (&raw mut fetched) as u64],
        );
        if next_hr != S_OK || fetched == 0 {
            break;
        }
        let Ok(mk) = GuardedComPtr::from_raw_checked(mk_raw, &[22]) else {
            last_hr = E_POINTER;
            continue;
        };

        let mut sys_mk: u32 = 0;
        // IMoniker::IsSystemMoniker (slot 22, +0xB0)
        let hr_sys = call_com_hr(mk.as_ptr(), 22, &[(&raw mut sys_mk) as u64]);
        if hr_sys < 0 || sys_mk != MKSYS_FILEMONIKER {
            continue;
        }

        let mut prefix_raw: *mut c_void = null_mut();
        // IMoniker::CommonPrefixWith (slot 18, +0x90)
        let hr_pre = call_com_hr(
            file_mk.as_ptr(),
            18,
            &[mk.as_ptr() as u64, (&raw mut prefix_raw) as u64],
        );
        if hr_pre < 0 {
            continue;
        }
        let Ok(prefix) = GuardedComPtr::from_raw_checked(prefix_raw, &[]) else {
            continue;
        };

        // IMoniker::IsEqual (slot 13, +0x68)
        let hr_eq = call_com_hr(file_mk.as_ptr(), 13, &[prefix.as_ptr() as u64]);
        drop(prefix);
        if hr_eq == S_OK {
            match get_info_from_moniker(rot.as_ptr(), mk.as_ptr()) {
                Ok(fiu) => return Ok(fiu),
                Err(hr) => last_hr = hr,
            }
        }
    }
    Err(last_hr)
}

unsafe fn file_in_use_restart_manager_create(path_z: &[u16]) -> Result<GuardedComPtr, HRESULT> {
    let mut session: u32 = u32::MAX;
    let mut key = [0u16; 33];
    let rc = RmStartSession(&mut session, 0, key.as_mut_ptr());
    let hr_start = hresult_from_win32(rc);
    if hr_start < 0 {
        return Err(hr_start);
    }

    let path_const: LPCWSTR = path_z.as_ptr();
    let rc_reg = RmRegisterResources(session, 1, &path_const, 0, null(), 0, null());
    let mut hr = hresult_from_win32(rc_reg);
    let mut app_name: Option<Vec<u16>> = None;

    if hr >= 0 {
        let mut needed: u32 = 0;
        let mut count: u32 = 0;
        let mut reasons: u32 = 0;
        let rc_list = RmGetList(session, &mut needed, &mut count, null_mut(), &mut reasons);
        hr = hresult_from_win32(rc_list);

        let mut attempt = 0u32;
        while hr == hresult_from_win32(ERROR_MORE_DATA) && needed > 0 && attempt < 5 {
            if needed > MAX_RM_PROCS {
                hr = E_OUTOFMEMORY;
                break;
            }
            count = needed;
            let mut infos = vec![
                RM_PROCESS_INFO {
                    Process: Default::default(),
                    strAppName: [0u16; 256],
                    strServiceShortName: [0u16; 64],
                    ApplicationType: 0,
                    AppStatus: 0,
                    TSSessionID: 0,
                    bRestartable: 0,
                };
                count as usize
            ];
            let rc2 = RmGetList(
                session,
                &mut needed,
                &mut count,
                infos.as_mut_ptr(),
                &mut reasons,
            );
            hr = hresult_from_win32(rc2);
            if hr >= 0 && count > 0 {
                let valid_count = (count as usize).min(infos.len());
                for info in &infos[..valid_count] {
                    let raw_name = &info.strAppName;
                    let len = raw_name.iter().position(|&c| c == 0).unwrap_or(raw_name.len());
                    if len > 0 {
                        let mut v = raw_name[..len].to_vec();
                        v.push(0);
                        app_name = Some(v);
                        break;
                    }
                }
                break;
            }
            attempt += 1;
        }
    }

    let _ = RmEndSession(session);
    if hr < 0 {
        return Err(hr);
    }

    let obj = create_fiu_rm(app_name);
    Ok(GuardedComPtr(obj))
}

/// `HRESULT WINAPI GetInfoForFileInUse(IShellItem *psi, IFileIsInUse **ppfiu)`
/// (Win11 `#945`, RVA `0x3EE8D0`).
pub unsafe extern "win64" fn GetInfoForFileInUse(
    psi: *mut c_void,
    ppfiu: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppfiu) {
        return hr;
    }
    if psi.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = interface::method(psi, 5) {
        return hr;
    }

    let mut path_raw: LPWSTR = null_mut();
    // IShellItem::GetDisplayName(SIGDN_FILESYSPATH, &path) (slot 5, +0x28)
    let hr = call_com_hr(
        psi,
        5,
        &[SIGDN_FILESYSPATH as u64, (&raw mut path_raw) as u64],
    );
    if hr < 0 {
        return hr;
    }
    if path_raw.is_null() {
        return E_FAIL;
    }
    let path_guard = CoTaskMemGuard(path_raw);
    let mut path_z = match read_wide_z_checked(path_raw, MAX_WIDE_LEN) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    drop(path_guard);
    if path_z.is_empty() {
        return E_FAIL;
    }
    path_z.push(0);

    let result = match search_running_object_table(&path_z) {
        Ok(fiu) => Ok(fiu),
        Err(_) => file_in_use_restart_manager_create(&path_z),
    };
    match result {
        Ok(fiu) => pin_and_write_out_ptr(ppfiu, fiu.into_raw()),
        Err(hr) => hr,
    }
}

// ===========================================================================
// 2. CRegFolder_CreateInstance (#130, RVA 0x2765A0) &
//    CRegFolder_CreateAndInit (#129, RVA 0x243980)
// ===========================================================================

#[derive(Clone)]
struct ReqRegItem {
    clsid: Guid,
    b_order: u8,
    dw_attributes: u32,
}

#[derive(Default)]
struct RegFolderState {
    reg_path: Option<String>,
    prefix: String,
    b_flags: u8,
    b_flags_legacy: u8,
    cb_padding: u32,
    req_items: Vec<ReqRegItem>,
}

/// Multi-interface aggregated `CRegFolder`.
/// The guest-visible header holds ONLY the 5 vtable pointers
/// `[unk_inner, sf2, reg_item, shell_icon, back_ref]`; private refcount, weak
/// outer COM pointers, and folder state live exclusively in `LIVE_REG_FOLDERS`.
struct RegFolderInner {
    header: Box<UnsafeCell<[usize; 5]>>,
    punk_outer: usize,       // weak (non-refcounted) controlling outer IUnknown
    outer_sf2: usize,        // weak (non-refcounted) outer IShellFolder2
    outer_shell_icon: usize, // weak optional outer IShellIcon (0 if absent)
    state: Mutex<RegFolderState>,
}

unsafe impl Send for RegFolderInner {}
unsafe impl Sync for RegFolderInner {}

impl RegFolderInner {
    #[inline]
    fn inner_ptr(&self) -> *mut c_void {
        self.header.get().cast()
    }
    #[inline]
    fn sf2_ptr(&self) -> *mut c_void {
        unsafe { self.header.get().cast::<usize>().add(1).cast() }
    }
    #[inline]
    fn reg_ptr(&self) -> *mut c_void {
        unsafe { self.header.get().cast::<usize>().add(2).cast() }
    }
    #[inline]
    fn icon_ptr(&self) -> *mut c_void {
        unsafe { self.header.get().cast::<usize>().add(3).cast() }
    }
    #[inline]
    fn backref_ptr(&self) -> *mut c_void {
        unsafe { self.header.get().cast::<usize>().add(4).cast() }
    }
}

type RegFolderTable = HashMap<usize, (u32, Arc<RegFolderInner>)>;
static LIVE_REG_FOLDERS: LazyLock<Mutex<RegFolderTable>> = LazyLock::new(Default::default);

fn pin_rf_at(p: *mut c_void, slot_index: usize) -> Option<Arc<RegFolderInner>> {
    if p.is_null() {
        return None;
    }
    let base = (p as usize).checked_sub(slot_index * size_of::<usize>())?;
    let table = LIVE_REG_FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&base)?.1))
}

#[inline]
fn pin_rf_inner(p: *mut c_void) -> Option<Arc<RegFolderInner>> {
    pin_rf_at(p, 0)
}
#[inline]
fn pin_rf_sf2(p: *mut c_void) -> Option<Arc<RegFolderInner>> {
    pin_rf_at(p, 1)
}
#[inline]
fn pin_rf_reg(p: *mut c_void) -> Option<Arc<RegFolderInner>> {
    pin_rf_at(p, 2)
}
#[inline]
fn pin_rf_icon(p: *mut c_void) -> Option<Arc<RegFolderInner>> {
    pin_rf_at(p, 3)
}
#[inline]
fn pin_rf_backref(p: *mut c_void) -> Option<Arc<RegFolderInner>> {
    pin_rf_at(p, 4)
}

/// Retail `CRegFolder::v_InternalQueryInterface` (`0x1801C8330`, QITAB `0x180637E90`).
unsafe fn rf_internal_qi(
    obj: &RegFolderInner,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let iface_ptr: *mut c_void = if *iid == IID_ISHELL_FOLDER || *iid == IID_ISHELL_FOLDER2 {
        obj.sf2_ptr()
    } else if *iid == IID_IREG_ITEM_FOLDER {
        obj.reg_ptr()
    } else if *iid == IID_ISHELL_ICON {
        obj.icon_ptr()
    } else if *iid == IID_IOBJECT_WITH_BACK_REFERENCES {
        obj.backref_ptr()
    } else if *iid == CLSID_REG_FOLDER {
        // Retail `0x1801C8376`: self-pointer without AddRef. Exposes only the
        // vtable header array, never private Rust fields.
        ppv.write_unaligned(obj.inner_ptr());
        return S_OK;
    } else {
        return E_NOINTERFACE;
    };

    // Inner tearoffs delegate AddRef to punk_outer (COM aggregation contract).
    let outer = obj.punk_outer as *mut c_void;
    match call_com_addref(outer) {
        Ok(0) => return E_POINTER,
        Ok(_) => {}
        Err(hr) => return hr,
    }
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        call_com_release(outer);
        return E_POINTER;
    }
    ppv.write_unaligned(iface_ptr);
    S_OK
}

// --- Non-delegating CUnkInner ---

unsafe extern "win64" fn rf_inner_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if this.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown {
        let mut table = LIVE_REG_FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&(this as usize)) else {
            return E_POINTER;
        };
        *refs = refs.saturating_add(1);
        drop(table);
        ppv.write_unaligned(this);
        return S_OK;
    }
    let Some(obj) = pin_rf_inner(this) else {
        return E_POINTER;
    };
    rf_internal_qi(&obj, &iid, ppv)
}

unsafe extern "win64" fn rf_inner_addref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut table = LIVE_REG_FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

unsafe extern "win64" fn rf_inner_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let retired = {
        let mut table = LIVE_REG_FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&(this as usize)) else {
            return 0;
        };
        *refs -= 1;
        if *refs != 0 {
            return *refs;
        }
        table.remove(&(this as usize))
    };
    drop(retired);
    0
}

// --- Delegating IUnknown thunks for inner interfaces ---

unsafe fn rf_outer_qi(obj: &RegFolderInner, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let mut out: *mut c_void = null_mut();
    let hr = call_com_hr(
        obj.punk_outer as *mut c_void,
        0,
        &[(&raw const iid) as u64, (&raw mut out) as u64],
    );
    if hr < 0 {
        return hr;
    }
    if out.is_null() {
        return E_NOINTERFACE;
    }
    pin_and_write_out_ptr_hr(ppv, out, hr)
}

unsafe fn rf_outer_addref(obj: &RegFolderInner) -> u32 {
    call_com_addref(obj.punk_outer as *mut c_void).unwrap_or(0)
}

unsafe fn rf_outer_release(obj: &RegFolderInner) -> u32 {
    let outer = obj.punk_outer as *mut c_void;
    if let Ok(target) = interface::method(outer, 2) {
        crate::call_guest8(target, outer as u64, 0, 0, 0, 0, 0, 0, 0) as u32
    } else {
        0
    }
}

unsafe extern "win64" fn rf_sf2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = pin_rf_sf2(p) else {
        let _ = prepare_out_ptr(ppv);
        return E_POINTER;
    };
    rf_outer_qi(&obj, riid, ppv)
}
unsafe extern "win64" fn rf_sf2_addref(p: *mut c_void) -> u32 {
    let Some(obj) = pin_rf_sf2(p) else { return 0; };
    rf_outer_addref(&obj)
}
unsafe extern "win64" fn rf_sf2_release(p: *mut c_void) -> u32 {
    let Some(obj) = pin_rf_sf2(p) else { return 0; };
    rf_outer_release(&obj)
}

unsafe extern "win64" fn rf_reg_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = pin_rf_reg(p) else {
        let _ = prepare_out_ptr(ppv);
        return E_POINTER;
    };
    rf_outer_qi(&obj, riid, ppv)
}
unsafe extern "win64" fn rf_reg_addref(p: *mut c_void) -> u32 {
    let Some(obj) = pin_rf_reg(p) else { return 0; };
    rf_outer_addref(&obj)
}
unsafe extern "win64" fn rf_reg_release(p: *mut c_void) -> u32 {
    let Some(obj) = pin_rf_reg(p) else { return 0; };
    rf_outer_release(&obj)
}

unsafe extern "win64" fn rf_icon_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = pin_rf_icon(p) else {
        let _ = prepare_out_ptr(ppv);
        return E_POINTER;
    };
    rf_outer_qi(&obj, riid, ppv)
}
unsafe extern "win64" fn rf_icon_addref(p: *mut c_void) -> u32 {
    let Some(obj) = pin_rf_icon(p) else { return 0; };
    rf_outer_addref(&obj)
}
unsafe extern "win64" fn rf_icon_release(p: *mut c_void) -> u32 {
    let Some(obj) = pin_rf_icon(p) else { return 0; };
    rf_outer_release(&obj)
}

unsafe extern "win64" fn rf_backref_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = pin_rf_backref(p) else {
        let _ = prepare_out_ptr(ppv);
        return E_POINTER;
    };
    rf_outer_qi(&obj, riid, ppv)
}
unsafe extern "win64" fn rf_backref_addref(p: *mut c_void) -> u32 {
    let Some(obj) = pin_rf_backref(p) else { return 0; };
    rf_outer_addref(&obj)
}
unsafe extern "win64" fn rf_backref_release(p: *mut c_void) -> u32 {
    let Some(obj) = pin_rf_backref(p) else { return 0; };
    rf_outer_release(&obj)
}

// --- IDLREGITEM helpers ---

#[derive(Clone)]
struct RegConfigSnap {
    reg_path: Option<String>,
    prefix: String,
    b_flags: u8,
    b_flags_legacy: u8,
    cb_padding: u32,
    req_items: Vec<ReqRegItem>,
}

impl RegConfigSnap {
    fn build_idl(&self, clsid: &Guid) -> Vec<u8> {
        let pad = self.cb_padding as usize;
        let cb = (pad + 0x14) as u16;
        let mut out = vec![0u8; pad + 0x16];
        out[0..2].copy_from_slice(&cb.to_le_bytes());
        out[2] = self.b_flags;
        out[3] = self.order_for_clsid(clsid);
        out[4 + pad..20 + pad].copy_from_slice(&clsid.to_bytes());
        // Trailing 2 bytes are already 0x0000 terminator.
        out
    }

    fn order_for_clsid(&self, clsid: &Guid) -> u8 {
        if let Some(req) = self.req_items.iter().find(|r| r.clsid == *clsid) {
            return req.b_order;
        }
        let braced = format_guid_braced_upper(clsid);
        let user_clsid_key = format!("Software\\Classes\\CLSID\\{braced}");
        let clsid_key = format!("CLSID\\{braced}");
        unsafe {
            if let Some(v) = read_reg_dword_value(HKCU, &user_clsid_key, "SortOrderIndex")
                .or_else(|| read_reg_dword_value(HKCR, &clsid_key, "SortOrderIndex"))
            {
                return (v & 0xFF) as u8;
            }
        }
        0x80
    }

    unsafe fn extract_reg_clsid(&self, pidl: *const u8) -> Option<(Guid, u8)> {
        if !is_accessible(pidl as usize, 2, false) {
            return None;
        }
        let cb = pidl.cast::<u16>().read_unaligned() as usize;
        if cb < 4 || !is_accessible(pidl as usize, cb, false) {
            return None;
        }
        let flags = pidl.add(2).read_unaligned();
        let order = pidl.add(3).read_unaligned();
        if flags == self.b_flags {
            let pad = self.cb_padding as usize;
            if cb >= pad + 0x14 {
                let mut raw = [0u8; 16];
                std::ptr::copy_nonoverlapping(pidl.add(4 + pad), raw.as_mut_ptr(), 16);
                return Some((Guid::from_bytes(raw), order));
            }
        } else if self.cb_padding != 0 && self.b_flags_legacy != 0 && flags == self.b_flags_legacy {
            if cb >= 0x14 {
                let mut raw = [0u8; 16];
                std::ptr::copy_nonoverlapping(pidl.add(4), raw.as_mut_ptr(), 16);
                return Some((Guid::from_bytes(raw), order));
            }
        }
        None
    }

    unsafe fn collect_all_clsids(&self) -> Vec<Guid> {
        let mut out: Vec<Guid> = Vec::new();
        for item in &self.req_items {
            if !out.contains(&item.clsid) {
                out.push(item.clsid);
            }
        }
        if let Some(ref reg_path) = self.reg_path {
            let sub_w = to_wide_z(reg_path);
            for hive in [HKLM, HKCU] {
                let mut hkey: HANDLE = null_mut();
                if RegOpenKeyExW(hive, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
                    continue;
                }
                let _guard = RegKeyGuard(hkey);
                for idx in 0..MAX_REQ_ITEMS as u32 {
                    let mut name_buf = [0u16; 128];
                    let mut cch = name_buf.len() as u32;
                    let rc = RegEnumKeyExW(
                        hkey,
                        idx,
                        name_buf.as_mut_ptr(),
                        &mut cch,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    );
                    if rc == ERROR_NO_MORE_ITEMS {
                        break;
                    }
                    if rc != ERROR_SUCCESS {
                        continue;
                    }
                    let name = String::from_utf16_lossy(&name_buf[..cch as usize]);
                    if let Some(clsid) = parse_guid_braced(&name) {
                        if !out.contains(&clsid) {
                            out.push(clsid);
                        }
                    }
                }
            }
        }
        out
    }

    unsafe fn display_name_for_clsid(&self, clsid: &Guid, flags: u32) -> String {
        let braced = format_guid_braced_upper(clsid);
        if (flags & SHGDN_FORPARSING) != 0 {
            if !self.prefix.is_empty() {
                return format!("{}{}", self.prefix, braced);
            }
            return format!("::{}", braced);
        }
        let clsid_key = format!("CLSID\\{braced}");
        let user_clsid_key = format!("Software\\Classes\\CLSID\\{braced}");
        if let Some(s) = read_reg_sz_value(HKCU, &user_clsid_key, None) {
            return s;
        }
        if let Some(s) = read_reg_sz_value(HKCR, &clsid_key, None) {
            return s;
        }
        if let Some(ref reg_path) = self.reg_path {
            let item_key = format!("{reg_path}\\{braced}");
            if let Some(s) = read_reg_sz_value(HKCU, &item_key, None) {
                return s;
            }
            if let Some(s) = read_reg_sz_value(HKLM, &item_key, None) {
                return s;
            }
        }
        format!("::{braced}")
    }

    unsafe fn attributes_for_clsid(&self, clsid: &Guid) -> u32 {
        let mut attrs = self
            .req_items
            .iter()
            .find(|r| r.clsid == *clsid)
            .map_or(SFGAO_FOLDER | SFGAO_CANLINK, |r| r.dw_attributes);
        let braced = format_guid_braced_upper(clsid);
        let user_sf_key = format!("Software\\Classes\\CLSID\\{braced}\\ShellFolder");
        let cr_sf_key = format!("CLSID\\{braced}\\ShellFolder");
        if let Some(v) = read_reg_dword_value(HKCU, &user_sf_key, "Attributes")
            .or_else(|| read_reg_dword_value(HKCR, &cr_sf_key, "Attributes"))
        {
            attrs = v;
        }
        attrs
    }
}

fn rf_snapshot(obj: &RegFolderInner) -> RegConfigSnap {
    let guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    RegConfigSnap {
        reg_path: guard.reg_path.clone(),
        prefix: guard.prefix.clone(),
        b_flags: guard.b_flags,
        b_flags_legacy: guard.b_flags_legacy,
        cb_padding: guard.cb_padding,
        req_items: guard.req_items.clone(),
    }
}

// --- IRegItemFolder implementation ---

unsafe fn rf_parse_init_info(prii: *const RegItemsInfo) -> Result<RegFolderState, HRESULT> {
    if !is_accessible(prii as usize, size_of::<RegItemsInfo>(), false) {
        return Err(E_POINTER);
    }
    let raw = prii.read_unaligned();

    // Retail `0x18012F82E..0x18012F845`: dwFlags (+0x28) must be 1, 2, or 4.
    if raw.dw_flags != 1 && raw.dw_flags != 2 && raw.dw_flags != 4 {
        return Err(E_INVALIDARG);
    }
    if raw.cb_padding > MAX_REG_PADDING {
        return Err(E_INVALIDARG);
    }
    // Reject unsupported custom creation callback rather than silently ignoring it.
    if !raw.pfn_create.is_null() {
        return Err(E_NOTIMPL);
    }
    // Reject unsupported required delegate CLSIDs (validate pointer/bounds first).
    if raw.c_required_delegates != 0 {
        let Some(del_bytes) = (raw.c_required_delegates as usize).checked_mul(size_of::<Guid>())
        else {
            return Err(INTSAFE_E_ARITHMETIC_OVERFLOW);
        };
        if raw.p_required_delegates.is_null()
            || !is_accessible(raw.p_required_delegates as usize, del_bytes, false)
        {
            return Err(E_POINTER);
        }
        return Err(E_NOTIMPL);
    }

    let reg_path = if raw.psz_reg_path.is_null() {
        None
    } else {
        let units = read_wide_z_checked(raw.psz_reg_path, MAX_WIDE_LEN)?;
        Some(String::from_utf16_lossy(&units))
    };

    let prefix = if raw.psz_prefix.is_null() {
        String::new()
    } else {
        let units = read_wide_z_checked(raw.psz_prefix, MAX_WIDE_LEN)?;
        String::from_utf16_lossy(&units)
    };

    // Retail `0x18012F854..0x18012F8BD`: signed count multiplied by 0x30 with overflow check.
    if raw.i_req_items < 0 {
        return Err(INTSAFE_E_ARITHMETIC_OVERFLOW);
    }
    let req_count = raw.i_req_items as usize;
    let Some(req_bytes) = req_count.checked_mul(size_of::<ReqRegItemRaw>()) else {
        return Err(INTSAFE_E_ARITHMETIC_OVERFLOW);
    };
    if req_count > MAX_REQ_ITEMS {
        return Err(E_OUTOFMEMORY);
    }
    let mut req_items = Vec::with_capacity(req_count);
    if req_count > 0 {
        if raw.p_req_items.is_null() || !is_accessible(raw.p_req_items as usize, req_bytes, false) {
            return Err(E_POINTER);
        }
        let ptr = raw.p_req_items.cast::<ReqRegItemRaw>();
        for i in 0..req_count {
            let entry = ptr.add(i).read_unaligned();
            let Some(clsid) = read_guid_checked(entry.pclsid) else {
                return Err(E_POINTER);
            };
            if !entry.psz_icon_file.is_null() {
                let _ = read_wide_z_checked(entry.psz_icon_file, MAX_WIDE_LEN)?;
            }
            if !entry.psz_policy.is_null() {
                let _ = read_wide_z_checked(entry.psz_policy, MAX_WIDE_LEN)?;
            }
            req_items.push(ReqRegItem {
                clsid,
                b_order: entry.b_order,
                dw_attributes: entry.dw_attributes,
            });
        }
    }

    Ok(RegFolderState {
        reg_path,
        prefix,
        b_flags: raw.b_flags,
        b_flags_legacy: raw.b_flags_legacy,
        cb_padding: raw.cb_padding,
        req_items,
    })
}

unsafe extern "win64" fn rf_reg_initialize(p: *mut c_void, prii: *const RegItemsInfo) -> HRESULT {
    let Some(obj) = pin_rf_reg(p) else {
        return E_POINTER;
    };
    let next_state = match rf_parse_init_info(prii) {
        Ok(st) => st,
        Err(hr) => return hr,
    };
    let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    *guard = next_state;
    S_OK
}

unsafe extern "win64" fn rf_reg_first_shot_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(obj) = pin_rf_reg(p) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid == IID_ISHELL_FOLDER || iid == IID_ISHELL_FOLDER2 {
        return rf_internal_qi(&obj, &iid, ppv);
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn rf_reg_set_delegate_creator(
    p: *mut c_void,
    _p_creator: *mut c_void,
) -> HRESULT {
    if pin_rf_reg(p).is_none() {
        return E_POINTER;
    }
    // Delegate-folder item creation is not supported; reject honestly instead of
    // storing an unused interface pointer and faking S_OK.
    E_NOTIMPL
}

// --- CRegFolderEnum (IEnumIDList) ---

struct RegFolderEnumState {
    reg_pidls: Vec<Vec<u8>>,
    index: usize,
    outer_enum: Option<Arc<GuardedComPtr>>,
}

/// Guest-visible COM header contains only the vtable pointer; private COM
/// refcount and enumeration state live exclusively in `LIVE_RF_ENUMS`.
struct RegFolderEnumInner {
    _header: Box<UnsafeCell<usize>>,
    state: Mutex<RegFolderEnumState>,
}

unsafe impl Send for RegFolderEnumInner {}
unsafe impl Sync for RegFolderEnumInner {}

impl Drop for RegFolderEnumInner {
    fn drop(&mut self) {
        let outer = self
            .state
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .outer_enum
            .take();
        drop(outer);
    }
}

type RfEnumTable = HashMap<usize, (u32, Arc<RegFolderEnumInner>)>;
static LIVE_RF_ENUMS: LazyLock<Mutex<RfEnumTable>> = LazyLock::new(Default::default);

fn create_rf_enum(
    reg_pidls: Vec<Vec<u8>>,
    index: usize,
    outer_enum: Option<Arc<GuardedComPtr>>,
) -> *mut c_void {
    let header = Box::new(UnsafeCell::new(rf_enum_vtable() as usize));
    let addr = header.get() as usize;
    let obj = Arc::new(RegFolderEnumInner {
        _header: header,
        state: Mutex::new(RegFolderEnumState {
            reg_pidls,
            index,
            outer_enum,
        }),
    });
    LIVE_RF_ENUMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(addr, (1, obj));
    addr as *mut c_void
}

fn pin_rf_enum(this: *mut c_void) -> Option<Arc<RegFolderEnumInner>> {
    if this.is_null() {
        return None;
    }
    let table = LIVE_RF_ENUMS.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&(this as usize))?.1))
}

unsafe extern "win64" fn rf_enum_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if this.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let mut table = LIVE_RF_ENUMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IENUM_IDLIST {
        *refs = refs.saturating_add(1);
        drop(table);
        ppv.write_unaligned(this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn rf_enum_addref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut table = LIVE_RF_ENUMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

unsafe extern "win64" fn rf_enum_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let retired = {
        let mut table = LIVE_RF_ENUMS.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&(this as usize)) else {
            return 0;
        };
        *refs -= 1;
        if *refs != 0 {
            return *refs;
        }
        table.remove(&(this as usize))
    };
    drop(retired);
    0
}

unsafe extern "win64" fn rf_enum_next(
    this: *mut c_void,
    celt: u32,
    rgelt: *mut *mut u8,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_rf_enum(this) else {
        return E_POINTER;
    };
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    if !pcelt_fetched.is_null() {
        if let Err(hr) = write_u32_checked(pcelt_fetched, 0) {
            return hr;
        }
    }
    if celt == 0 {
        return S_OK;
    }
    let Some(out_bytes) = (celt as usize).checked_mul(size_of::<*mut u8>()) else {
        return E_OUTOFMEMORY;
    };
    if !is_accessible(rgelt as usize, out_bytes, true) {
        return E_POINTER;
    }

    let mut fetched = 0u32;
    let mut produced: Vec<*mut u8> = Vec::with_capacity(celt.min(64) as usize);

    while fetched < celt {
        enum Step {
            Reg(Vec<u8>),
            Outer(Arc<GuardedComPtr>),
            Done,
        }
        let step = {
            let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.index < guard.reg_pidls.len() {
                let bytes = guard.reg_pidls[guard.index].clone();
                guard.index += 1;
                Step::Reg(bytes)
            } else if let Some(ref outer) = guard.outer_enum {
                Step::Outer(Arc::clone(outer))
            } else {
                Step::Done
            }
        };

        match step {
            Step::Reg(bytes) => {
                let cloned = ILClone(bytes.as_ptr());
                if cloned.is_null() {
                    for p in produced {
                        ILFree(p);
                    }
                    return E_OUTOFMEMORY;
                }
                produced.push(cloned);
                fetched += 1;
            }
            Step::Outer(outer) => {
                let mut item: *mut u8 = null_mut();
                let mut got: u32 = 0;
                let hr = call_com_hr(
                    outer.as_ptr(),
                    3,
                    &[1, (&raw mut item) as u64, (&raw mut got) as u64],
                );
                drop(outer);
                if hr < 0 {
                    for p in produced {
                        ILFree(p);
                    }
                    return hr;
                }
                if hr == S_OK && got > 0 && !item.is_null() {
                    produced.push(item);
                    fetched += 1;
                } else {
                    break;
                }
            }
            Step::Done => break,
        }
    }

    // Revalidate guest output buffers after any outer callback.
    let fetched_writable = pcelt_fetched.is_null()
        || is_accessible(pcelt_fetched as usize, size_of::<u32>(), true);
    if !is_accessible(rgelt as usize, out_bytes, true) || !fetched_writable {
        for p in produced {
            ILFree(p);
        }
        return E_POINTER;
    }
    for (i, ptr) in produced.into_iter().enumerate() {
        rgelt.add(i).write_unaligned(ptr);
    }
    if !pcelt_fetched.is_null() {
        pcelt_fetched.write_unaligned(fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn rf_enum_skip(this: *mut c_void, celt: u32) -> HRESULT {
    let Some(obj) = pin_rf_enum(this) else {
        return E_POINTER;
    };
    let (rem, outer) = {
        let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let avail = guard.reg_pidls.len().saturating_sub(guard.index);
        let take = (celt as usize).min(avail);
        guard.index += take;
        let rem = (celt as usize) - take;
        let outer = if rem > 0 {
            guard.outer_enum.as_ref().map(Arc::clone)
        } else {
            None
        };
        (rem, outer)
    };
    if rem == 0 {
        return S_OK;
    }
    if let Some(o) = outer {
        let hr = call_com_hr(o.as_ptr(), 4, &[rem as u64]);
        drop(o);
        return hr;
    }
    S_FALSE
}

unsafe extern "win64" fn rf_enum_reset(this: *mut c_void) -> HRESULT {
    let Some(obj) = pin_rf_enum(this) else {
        return E_POINTER;
    };
    let outer = {
        let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.index = 0;
        guard.outer_enum.as_ref().map(Arc::clone)
    };
    if let Some(o) = outer {
        let hr = call_com_hr(o.as_ptr(), 5, &[]);
        drop(o);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn rf_enum_clone(
    this: *mut c_void,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppenum) {
        return hr;
    }
    let Some(obj) = pin_rf_enum(this) else {
        return E_POINTER;
    };
    let (reg_pidls, index, outer) = {
        let guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.reg_pidls.clone(),
            guard.index,
            guard.outer_enum.as_ref().map(Arc::clone),
        )
    };
    let cloned_outer = if let Some(o) = outer {
        let mut raw: *mut c_void = null_mut();
        let hr = call_com_hr(o.as_ptr(), 6, &[(&raw mut raw) as u64]);
        drop(o);
        if hr < 0 {
            return hr;
        }
        if raw.is_null() {
            return E_FAIL;
        }
        match GuardedComPtr::from_raw_checked(raw, &[3]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    } else {
        None
    };
    let cloned = create_rf_enum(reg_pidls, index, cloned_outer);
    pin_and_write_out_ptr(ppenum, cloned)
}

fn rf_enum_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rf_enum_qi as *const () as usize,
            rf_enum_addref as *const () as usize,
            rf_enum_release as *const () as usize,
            rf_enum_next as *const () as usize,
            rf_enum_skip as *const () as usize,
            rf_enum_reset as *const () as usize,
            rf_enum_clone as *const () as usize,
        ]
    })
}

// --- CRegFolder::IShellFolder2 methods ---

unsafe extern "win64" fn rf_parse_display_name(
    p: *mut c_void,
    hwnd: *mut c_void,
    pbc: *mut c_void,
    psz_display_name: LPWSTR,
    pch_eaten: *mut u32,
    ppidl: *mut *mut u8,
    pdw_attributes: *mut u32,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppidl) {
        return hr;
    }
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if !pch_eaten.is_null() && !is_accessible(pch_eaten as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    if !pdw_attributes.is_null() && !is_accessible(pdw_attributes as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    let name_units = match read_wide_z_checked(psz_display_name, MAX_WIDE_LEN) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let name = String::from_utf16_lossy(&name_units);
    let snap = rf_snapshot(&obj);

    let after_prefix = if !snap.prefix.is_empty() && name.starts_with(&snap.prefix) {
        Some(&name[snap.prefix.len()..])
    } else if let Some(rest) = name.strip_prefix("::") {
        Some(rest)
    } else {
        None
    };

    if let Some(rest) = after_prefix {
        let (head, tail) = match rest.find('\\') {
            Some(pos) => (&rest[..pos], Some(&rest[pos + 1..])),
            None => (rest, None),
        };
        if let Some(clsid) = parse_guid_braced(head) {
            let idl_bytes = snap.build_idl(&clsid);
            let mut pidl = ILClone(idl_bytes.as_ptr());
            if pidl.is_null() {
                return E_OUTOFMEMORY;
            }
            if let Some(sub) = tail {
                if !sub.is_empty() {
                    let mut sub_sf_raw: *mut c_void = null_mut();
                    let hr_bind = rf_bind_to_object_inner(
                        &obj,
                        pidl,
                        pbc,
                        &IID_ISHELL_FOLDER,
                        &mut sub_sf_raw,
                    );
                    if hr_bind < 0 {
                        ILFree(pidl);
                        return hr_bind;
                    }
                    let sub_sf = match GuardedComPtr::from_raw_checked(sub_sf_raw, &[3]) {
                        Ok(g) => g,
                        Err(hr) => {
                            ILFree(pidl);
                            return hr;
                        }
                    };
                    let mut sub_w = to_wide_z(sub);
                    let mut sub_pidl: *mut u8 = null_mut();
                    let mut sub_eaten: u32 = 0;
                    let hr_sub = call_com_hr(
                        sub_sf.as_ptr(),
                        3,
                        &[
                            hwnd as u64,
                            pbc as u64,
                            sub_w.as_mut_ptr() as u64,
                            (&raw mut sub_eaten) as u64,
                            (&raw mut sub_pidl) as u64,
                            pdw_attributes as u64,
                        ],
                    );
                    drop(sub_sf);
                    if hr_sub < 0 || sub_pidl.is_null() {
                        ILFree(pidl);
                        return if hr_sub < 0 { hr_sub } else { E_FAIL };
                    }
                    let combined = ILCombine(pidl, sub_pidl);
                    ILFree(pidl);
                    ILFree(sub_pidl);
                    if combined.is_null() {
                        return E_OUTOFMEMORY;
                    }
                    pidl = combined;
                }
            } else if !pdw_attributes.is_null() {
                let req = pdw_attributes.read_unaligned();
                let attrs = snap.attributes_for_clsid(&clsid);
                pdw_attributes.write_unaligned(req & attrs);
            }
            if !is_accessible(ppidl as usize, size_of::<*mut u8>(), true) {
                ILFree(pidl);
                return E_POINTER;
            }
            ppidl.write_unaligned(pidl);
            if !pch_eaten.is_null() && is_accessible(pch_eaten as usize, size_of::<u32>(), true) {
                pch_eaten.write_unaligned(name_units.len() as u32);
            }
            return S_OK;
        }
    }

    // Delegate non-reg display names to outer IShellFolder2 (no locks held).
    let mut out_pidl: *mut u8 = null_mut();
    let hr = call_com_hr(
        obj.outer_sf2 as *mut c_void,
        3,
        &[
            hwnd as u64,
            pbc as u64,
            psz_display_name as u64,
            pch_eaten as u64,
            (&raw mut out_pidl) as u64,
            pdw_attributes as u64,
        ],
    );
    if hr < 0 {
        return hr;
    }
    if !is_accessible(ppidl as usize, size_of::<*mut u8>(), true) {
        if !out_pidl.is_null() {
            ILFree(out_pidl);
        }
        return E_POINTER;
    }
    ppidl.write_unaligned(out_pidl);
    hr
}

unsafe extern "win64" fn rf_enum_objects(
    p: *mut c_void,
    hwnd: *mut c_void,
    grf_flags: u32,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppenum) {
        return hr;
    }
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    let snap = rf_snapshot(&obj);

    let mut reg_pidls = Vec::new();
    if (grf_flags & SHCONTF_FOLDERS) != 0 {
        for clsid in snap.collect_all_clsids() {
            reg_pidls.push(snap.build_idl(&clsid));
        }
    }

    let mut outer_enum_raw: *mut c_void = null_mut();
    let hr_outer = call_com_hr(
        obj.outer_sf2 as *mut c_void,
        4,
        &[hwnd as u64, grf_flags as u64, (&raw mut outer_enum_raw) as u64],
    );
    let outer_enum = if hr_outer == S_OK && !outer_enum_raw.is_null() {
        match GuardedComPtr::from_raw_checked(outer_enum_raw, &[3]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    } else {
        None
    };

    if reg_pidls.is_empty() && outer_enum.is_none() {
        return S_FALSE;
    }

    let enumerator = create_rf_enum(reg_pidls, 0, outer_enum);
    pin_and_write_out_ptr(ppenum, enumerator)
}

unsafe fn rf_bind_to_object_inner(
    obj: &RegFolderInner,
    pidl: *const u8,
    pbc: *mut c_void,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let first_cb = match validate_pidl_head(pidl) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    let snap = rf_snapshot(obj);

    if let Some((clsid, _)) = snap.extract_reg_clsid(pidl) {
        let Some(next_addr) = (pidl as usize).checked_add(first_cb) else {
            return E_POINTER;
        };
        if !is_accessible(next_addr, 2, false) {
            return E_POINTER;
        }
        let next_cb = (next_addr as *const u16).read_unaligned();
        if next_cb != 0 {
            // Multi-segment PIDL: bind top-level reg item as IShellFolder, then bind remainder.
            let mut sub_raw: *mut c_void = null_mut();
            let hr = CoCreateInstance(
                (&raw const clsid).cast::<u8>(),
                null_mut(),
                CLSCTX_INPROC_AND_LOCAL,
                std::ptr::from_ref(&IID_ISHELL_FOLDER).cast::<u8>(),
                &mut sub_raw,
            );
            if hr < 0 {
                return hr;
            }
            let sub_sf = match GuardedComPtr::from_raw_checked(sub_raw, &[5]) {
                Ok(g) => g,
                Err(hr) => return hr,
            };
            let mut out: *mut c_void = null_mut();
            let hr_sub = call_com_hr(
                sub_sf.as_ptr(),
                5,
                &[
                    next_addr as u64,
                    pbc as u64,
                    (iid as *const Guid) as u64,
                    (&raw mut out) as u64,
                ],
            );
            drop(sub_sf);
            if hr_sub < 0 {
                return hr_sub;
            }
            if out.is_null() {
                return E_NOINTERFACE;
            }
            return pin_and_write_out_ptr_hr(ppv, out, hr_sub);
        }

        let mut inst: *mut c_void = null_mut();
        let hr = CoCreateInstance(
            (&raw const clsid).cast::<u8>(),
            null_mut(),
            CLSCTX_INPROC_AND_LOCAL,
            (iid as *const Guid).cast::<u8>(),
            &mut inst,
        );
        if hr < 0 {
            return hr;
        }
        if inst.is_null() {
            return E_NOINTERFACE;
        }
        return pin_and_write_out_ptr_hr(ppv, inst, hr);
    }

    let mut out: *mut c_void = null_mut();
    let hr = call_com_hr(
        obj.outer_sf2 as *mut c_void,
        5,
        &[
            pidl as u64,
            pbc as u64,
            (iid as *const Guid) as u64,
            (&raw mut out) as u64,
        ],
    );
    if hr < 0 {
        return hr;
    }
    if out.is_null() {
        return E_NOINTERFACE;
    }
    pin_and_write_out_ptr_hr(ppv, out, hr)
}

unsafe extern "win64" fn rf_bind_to_object(
    p: *mut c_void,
    pidl: *const u8,
    pbc: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    rf_bind_to_object_inner(&obj, pidl, pbc, &iid, ppv)
}

unsafe extern "win64" fn rf_bind_to_storage(
    p: *mut c_void,
    pidl: *const u8,
    pbc: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if let Err(hr) = validate_pidl_head(pidl) {
        return hr;
    }
    let snap = rf_snapshot(&obj);
    if snap.extract_reg_clsid(pidl).is_some() {
        return rf_bind_to_object_inner(&obj, pidl, pbc, &iid, ppv);
    }
    let mut out: *mut c_void = null_mut();
    let hr = call_com_hr(
        obj.outer_sf2 as *mut c_void,
        6,
        &[
            pidl as u64,
            pbc as u64,
            (&raw const iid) as u64,
            (&raw mut out) as u64,
        ],
    );
    if hr < 0 {
        return hr;
    }
    if out.is_null() {
        return E_NOINTERFACE;
    }
    pin_and_write_out_ptr_hr(ppv, out, hr)
}

unsafe extern "win64" fn rf_compare_ids(
    p: *mut c_void,
    lparam: isize,
    pidl1: *const u8,
    pidl2: *const u8,
) -> HRESULT {
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if let Err(hr) = validate_pidl_head(pidl1) {
        return hr;
    }
    if let Err(hr) = validate_pidl_head(pidl2) {
        return hr;
    }
    let snap = rf_snapshot(&obj);

    let r1 = snap.extract_reg_clsid(pidl1);
    let r2 = snap.extract_reg_clsid(pidl2);

    match (r1, r2) {
        (Some((c1, o1)), Some((c2, o2))) => {
            if c1 == c2 {
                return 0;
            }
            let ord = if (lparam & 0xFFFF) == 0 && o1 != o2 {
                o1.cmp(&o2)
            } else {
                let n1 = snap.display_name_for_clsid(&c1, 0).to_lowercase();
                let n2 = snap.display_name_for_clsid(&c2, 0).to_lowercase();
                n1.cmp(&n2).then_with(|| c1.to_bytes().cmp(&c2.to_bytes()))
            };
            match ord {
                std::cmp::Ordering::Less => 0x0000_FFFF,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }
        }
        (Some(_), None) => 0x0000_FFFF,
        (None, Some(_)) => 1,
        (None, None) => call_com_hr(
            obj.outer_sf2 as *mut c_void,
            7,
            &[lparam as u64, pidl1 as u64, pidl2 as u64],
        ),
    }
}

unsafe extern "win64" fn rf_create_view_object(
    p: *mut c_void,
    hwnd: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let mut out: *mut c_void = null_mut();
    let hr = call_com_hr(
        obj.outer_sf2 as *mut c_void,
        8,
        &[hwnd as u64, (&raw const iid) as u64, (&raw mut out) as u64],
    );
    if hr < 0 {
        return hr;
    }
    if out.is_null() {
        return E_NOINTERFACE;
    }
    pin_and_write_out_ptr_hr(ppv, out, hr)
}

unsafe extern "win64" fn rf_get_attributes_of(
    p: *mut c_void,
    cidl: u32,
    apidl: *const *const u8,
    rgf_in_out: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if !is_accessible(rgf_in_out as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    if cidl == 0 {
        return call_com_hr(
            obj.outer_sf2 as *mut c_void,
            9,
            &[0, apidl as u64, rgf_in_out as u64],
        );
    }
    let Some(arr_bytes) = (cidl as usize).checked_mul(size_of::<*const u8>()) else {
        return E_OUTOFMEMORY;
    };
    if apidl.is_null() || !is_accessible(apidl as usize, arr_bytes, false) {
        return E_POINTER;
    }
    let snap = rf_snapshot(&obj);
    let mask = rgf_in_out.read_unaligned();
    let mut result = mask;
    let mut outer_items: Vec<*const u8> = Vec::new();

    for i in 0..cidl as usize {
        let child = apidl.add(i).read_unaligned();
        if let Err(hr) = validate_pidl_head(child) {
            return hr;
        }
        if let Some((clsid, _)) = snap.extract_reg_clsid(child) {
            result &= snap.attributes_for_clsid(&clsid);
        } else {
            outer_items.push(child);
        }
    }

    if !outer_items.is_empty() {
        let mut outer_mask = result;
        let hr = call_com_hr(
            obj.outer_sf2 as *mut c_void,
            9,
            &[
                outer_items.len() as u64,
                outer_items.as_ptr() as u64,
                (&raw mut outer_mask) as u64,
            ],
        );
        if hr < 0 {
            return hr;
        }
        result &= outer_mask;
    }
    write_u32_checked(rgf_in_out, result).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn rf_get_ui_object_of(
    p: *mut c_void,
    hwnd: *mut c_void,
    cidl: u32,
    apidl: *const *const u8,
    riid: *const Guid,
    rgf_reserved: *mut u32,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if cidl > 0 {
        let Some(arr_bytes) = (cidl as usize).checked_mul(size_of::<*const u8>()) else {
            return E_OUTOFMEMORY;
        };
        if apidl.is_null() || !is_accessible(apidl as usize, arr_bytes, false) {
            return E_POINTER;
        }
        let snap = rf_snapshot(&obj);
        for i in 0..cidl as usize {
            let child = apidl.add(i).read_unaligned();
            if let Err(hr) = validate_pidl_head(child) {
                return hr;
            }
            if snap.extract_reg_clsid(child).is_some() {
                return E_NOINTERFACE;
            }
        }
    }
    let mut out: *mut c_void = null_mut();
    let hr = call_com_hr(
        obj.outer_sf2 as *mut c_void,
        10,
        &[
            hwnd as u64,
            cidl as u64,
            apidl as u64,
            (&raw const iid) as u64,
            rgf_reserved as u64,
            (&raw mut out) as u64,
        ],
    );
    if hr < 0 {
        return hr;
    }
    if out.is_null() {
        return E_NOINTERFACE;
    }
    pin_and_write_out_ptr_hr(ppv, out, hr)
}

unsafe extern "win64" fn rf_get_display_name_of(
    p: *mut c_void,
    pidl: *const u8,
    u_flags: u32,
    p_name: *mut c_void,
) -> HRESULT {
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if !is_accessible(p_name as usize, STRRET_BYTES, true) {
        return E_POINTER;
    }
    if !pidl.is_null() {
        if let Err(hr) = validate_pidl_head(pidl) {
            return hr;
        }
    }
    let snap = rf_snapshot(&obj);

    if !pidl.is_null() {
        if let Some((clsid, _)) = snap.extract_reg_clsid(pidl) {
            let text = snap.display_name_for_clsid(&clsid, u_flags);
            return write_strret_wstr(p_name, &text);
        }
    }

    call_com_hr(
        obj.outer_sf2 as *mut c_void,
        11,
        &[pidl as u64, u_flags as u64, p_name as u64],
    )
}

unsafe extern "win64" fn rf_set_name_of(
    p: *mut c_void,
    hwnd: *mut c_void,
    pidl: *const u8,
    psz_name: LPCWSTR,
    u_flags: u32,
    ppidl_out: *mut *mut u8,
) -> HRESULT {
    if !ppidl_out.is_null() {
        if let Err(hr) = prepare_out_ptr(ppidl_out) {
            return hr;
        }
    }
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if let Err(hr) = validate_pidl_head(pidl) {
        return hr;
    }
    if let Err(hr) = read_wide_z_checked(psz_name, MAX_WIDE_LEN) {
        return hr;
    }
    let snap = rf_snapshot(&obj);
    if snap.extract_reg_clsid(pidl).is_some() {
        return E_NOTIMPL;
    }
    call_com_hr(
        obj.outer_sf2 as *mut c_void,
        12,
        &[
            hwnd as u64,
            pidl as u64,
            psz_name as u64,
            u_flags as u64,
            ppidl_out as u64,
        ],
    )
}

unsafe extern "win64" fn rf_get_default_search_guid(p: *mut c_void, pguid: *mut Guid) -> HRESULT {
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if !is_accessible(pguid as usize, size_of::<Guid>(), true) {
        return E_POINTER;
    }
    call_com_hr(obj.outer_sf2 as *mut c_void, 13, &[pguid as u64])
}

unsafe extern "win64" fn rf_enum_searches(p: *mut c_void, ppenum: *mut *mut c_void) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppenum) {
        return hr;
    }
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    let mut out: *mut c_void = null_mut();
    let hr = call_com_hr(obj.outer_sf2 as *mut c_void, 14, &[(&raw mut out) as u64]);
    if hr < 0 {
        return hr;
    }
    if out.is_null() {
        return hr;
    }
    pin_and_write_out_ptr_hr(ppenum, out, hr)
}

unsafe extern "win64" fn rf_get_default_column(
    p: *mut c_void,
    res: u32,
    psort: *mut u32,
    pdisp: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if !psort.is_null() && !is_accessible(psort as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    if !pdisp.is_null() && !is_accessible(pdisp as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    call_com_hr(
        obj.outer_sf2 as *mut c_void,
        15,
        &[res as u64, psort as u64, pdisp as u64],
    )
}

unsafe extern "win64" fn rf_get_default_column_state(
    p: *mut c_void,
    icol: u32,
    pcs_flags: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if !is_accessible(pcs_flags as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    call_com_hr(
        obj.outer_sf2 as *mut c_void,
        16,
        &[icol as u64, pcs_flags as u64],
    )
}

unsafe extern "win64" fn rf_get_details_ex(
    p: *mut c_void,
    pidl: *const u8,
    pscid: *const PropertyKey,
    pv: *mut c_void,
) -> HRESULT {
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if read_pkey_checked(pscid).is_none() || !is_accessible(pv as usize, size_of::<VariantRaw>(), true) {
        return E_POINTER;
    }
    if !pidl.is_null() {
        if let Err(hr) = validate_pidl_head(pidl) {
            return hr;
        }
        let snap = rf_snapshot(&obj);
        if snap.extract_reg_clsid(pidl).is_some() {
            return E_NOTIMPL;
        }
    }
    call_com_hr(
        obj.outer_sf2 as *mut c_void,
        17,
        &[pidl as u64, pscid as u64, pv as u64],
    )
}

unsafe extern "win64" fn rf_get_details_of(
    p: *mut c_void,
    pidl: *const u8,
    icol: u32,
    psd: *mut c_void,
) -> HRESULT {
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if !is_accessible(psd as usize, SHELLDETAILS_BYTES, true) {
        return E_POINTER;
    }
    if !pidl.is_null() {
        if let Err(hr) = validate_pidl_head(pidl) {
            return hr;
        }
        let snap = rf_snapshot(&obj);
        if snap.extract_reg_clsid(pidl).is_some() {
            return E_NOTIMPL;
        }
    }
    call_com_hr(
        obj.outer_sf2 as *mut c_void,
        18,
        &[pidl as u64, icol as u64, psd as u64],
    )
}

unsafe extern "win64" fn rf_map_column_to_scid(
    p: *mut c_void,
    icol: u32,
    pscid: *mut PropertyKey,
) -> HRESULT {
    let Some(obj) = pin_rf_sf2(p) else {
        return E_POINTER;
    };
    if !is_accessible(pscid as usize, size_of::<PropertyKey>(), true) {
        return E_POINTER;
    }
    call_com_hr(
        obj.outer_sf2 as *mut c_void,
        19,
        &[icol as u64, pscid as u64],
    )
}

unsafe extern "win64" fn rf_get_icon_of(
    p: *mut c_void,
    pidl: *const u8,
    flags: u32,
    p_icon_index: *mut i32,
) -> HRESULT {
    let Some(obj) = pin_rf_icon(p) else {
        return E_POINTER;
    };
    if !is_accessible(p_icon_index as usize, size_of::<i32>(), true) {
        return E_POINTER;
    }
    if !pidl.is_null() {
        if let Err(hr) = validate_pidl_head(pidl) {
            return hr;
        }
        let snap = rf_snapshot(&obj);
        if snap.extract_reg_clsid(pidl).is_some() {
            return S_FALSE;
        }
    }
    if obj.outer_shell_icon != 0 {
        return call_com_hr(
            obj.outer_shell_icon as *mut c_void,
            3,
            &[pidl as u64, flags as u64, p_icon_index as u64],
        );
    }
    S_FALSE
}

unsafe extern "win64" fn rf_remove_back_references(p: *mut c_void) -> HRESULT {
    if pin_rf_backref(p).is_none() {
        return E_POINTER;
    }
    S_OK
}

fn rf_vtbls() -> (*const usize, *const usize, *const usize, *const usize, *const usize) {
    static INNER: OnceLock<[usize; 3]> = OnceLock::new();
    static SF2: OnceLock<[usize; 20]> = OnceLock::new();
    static REG: OnceLock<[usize; 6]> = OnceLock::new();
    static ICON: OnceLock<[usize; 4]> = OnceLock::new();
    static BACKREF: OnceLock<[usize; 4]> = OnceLock::new();

    let inner = register_vtable_once(&INNER, || {
        [
            rf_inner_qi as *const () as usize,
            rf_inner_addref as *const () as usize,
            rf_inner_release as *const () as usize,
        ]
    });
    let sf2 = register_vtable_once(&SF2, || {
        [
            rf_sf2_qi as *const () as usize,
            rf_sf2_addref as *const () as usize,
            rf_sf2_release as *const () as usize,
            rf_parse_display_name as *const () as usize,
            rf_enum_objects as *const () as usize,
            rf_bind_to_object as *const () as usize,
            rf_bind_to_storage as *const () as usize,
            rf_compare_ids as *const () as usize,
            rf_create_view_object as *const () as usize,
            rf_get_attributes_of as *const () as usize,
            rf_get_ui_object_of as *const () as usize,
            rf_get_display_name_of as *const () as usize,
            rf_set_name_of as *const () as usize,
            rf_get_default_search_guid as *const () as usize,
            rf_enum_searches as *const () as usize,
            rf_get_default_column as *const () as usize,
            rf_get_default_column_state as *const () as usize,
            rf_get_details_ex as *const () as usize,
            rf_get_details_of as *const () as usize,
            rf_map_column_to_scid as *const () as usize,
        ]
    });
    let reg = register_vtable_once(&REG, || {
        [
            rf_reg_qi as *const () as usize,
            rf_reg_addref as *const () as usize,
            rf_reg_release as *const () as usize,
            rf_reg_initialize as *const () as usize,
            rf_reg_first_shot_qi as *const () as usize,
            rf_reg_set_delegate_creator as *const () as usize,
        ]
    });
    let icon = register_vtable_once(&ICON, || {
        [
            rf_icon_qi as *const () as usize,
            rf_icon_addref as *const () as usize,
            rf_icon_release as *const () as usize,
            rf_get_icon_of as *const () as usize,
        ]
    });
    let backref = register_vtable_once(&BACKREF, || {
        [
            rf_backref_qi as *const () as usize,
            rf_backref_addref as *const () as usize,
            rf_backref_release as *const () as usize,
            rf_remove_back_references as *const () as usize,
        ]
    });
    (inner, sf2, reg, icon, backref)
}

unsafe fn create_reg_folder_common(
    prii: *const RegItemsInfo,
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
    // Retail `0x1802439AE..0x1802439D4` / `0x1802765C7..0x1802765ED`:
    // Must be aggregated (`punkOuter != NULL` and `riid == IID_IUnknown`), else `E_FAIL`.
    if punk_outer.is_null() || iid != IID_IUnknown {
        return E_FAIL;
    }
    if let Err(hr) = interface::method(punk_outer, 0)
        .and_then(|_| interface::method(punk_outer, 1))
        .and_then(|_| interface::method(punk_outer, 2))
    {
        return hr;
    }

    // Retail `_InitInstance` (`0x18012FC84`): weak-QI punkOuter for IID_IShellFolder2
    // (mandatory) and optional IID_IShellIcon.
    let mut outer_sf2_raw: *mut c_void = null_mut();
    let hr = call_com_hr(
        punk_outer,
        0,
        &[
            std::ptr::from_ref(&IID_ISHELL_FOLDER2) as u64,
            (&raw mut outer_sf2_raw) as u64,
        ],
    );
    if hr < 0 {
        return hr;
    }
    if outer_sf2_raw.is_null() {
        return E_NOINTERFACE;
    }
    let sf2_guard = match GuardedComPtr::from_raw_checked(
        outer_sf2_raw,
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19],
    ) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let outer_sf2_addr = sf2_guard.as_ptr() as usize;
    // Weak reference: release immediately so aggregate does not self-cycle.
    drop(sf2_guard);

    let mut outer_icon_addr: usize = 0;
    let mut outer_icon_raw: *mut c_void = null_mut();
    if call_com_hr(
        punk_outer,
        0,
        &[
            std::ptr::from_ref(&IID_ISHELL_ICON) as u64,
            (&raw mut outer_icon_raw) as u64,
        ],
    ) >= 0
        && !outer_icon_raw.is_null()
    {
        if let Ok(icon_guard) = GuardedComPtr::from_raw_checked(outer_icon_raw, &[3]) {
            outer_icon_addr = icon_guard.as_ptr() as usize;
            drop(icon_guard);
        }
    }

    let init_state = if !prii.is_null() {
        match rf_parse_init_info(prii) {
            Ok(st) => st,
            Err(hr) => return hr,
        }
    } else {
        RegFolderState::default()
    };

    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }

    let (vtbl_unk_inner, vtbl_sf2, vtbl_reg_item, vtbl_shell_icon, vtbl_back_ref) = rf_vtbls();
    let header = Box::new(UnsafeCell::new([
        vtbl_unk_inner as usize,
        vtbl_sf2 as usize,
        vtbl_reg_item as usize,
        vtbl_shell_icon as usize,
        vtbl_back_ref as usize,
    ]));
    let base_addr = header.get() as usize;
    let obj = Arc::new(RegFolderInner {
        header,
        punk_outer: punk_outer as usize,
        outer_sf2: outer_sf2_addr,
        outer_shell_icon: outer_icon_addr,
        state: Mutex::new(init_state),
    });
    LIVE_REG_FOLDERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(base_addr, (1, obj));
    ppv.write_unaligned(base_addr as *mut c_void);
    S_OK
}

/// `HRESULT WINAPI CRegFolder_CreateInstance(IUnknown *punkOuter, REFIID riid, void **ppv)`
/// (Win11 `#130`, RVA `0x2765A0`).
pub unsafe extern "win64" fn CRegFolder_CreateInstance(
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_reg_folder_common(null(), punk_outer, riid, ppv)
}

/// `HRESULT WINAPI CRegFolder_CreateAndInit(const REGITEMSINFO *prii, IUnknown *punkOuter, REFIID riid, void **ppv)`
/// (Win11 `#129`, RVA `0x243980`).
pub unsafe extern "win64" fn CRegFolder_CreateAndInit(
    prii: *const RegItemsInfo,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_reg_folder_common(prii, punk_outer, riid, ppv)
}

// ===========================================================================
// 3. CViewSettings_CreateInstance (#143, RVA 0x1D2200)
// ===========================================================================

// Local `IPropertyKeyStore` (`75bd59aa-f23b-4963-aba4-0b355752a91b`, 9 slots)
// returned by `IViewSettings::GetColumns`.

/// Guest-visible COM header contains only the vtable pointer; private COM
/// refcount and key list live exclusively in `LIVE_KEY_STORES`.
struct LocalKeyStoreInner {
    _header: Box<UnsafeCell<usize>>,
    keys: Mutex<Vec<PropertyKey>>,
}

unsafe impl Send for LocalKeyStoreInner {}
unsafe impl Sync for LocalKeyStoreInner {}

type KeyStoreTable = HashMap<usize, (u32, Arc<LocalKeyStoreInner>)>;
static LIVE_KEY_STORES: LazyLock<Mutex<KeyStoreTable>> = LazyLock::new(Default::default);

fn create_lks(keys: Vec<PropertyKey>) -> *mut c_void {
    let header = Box::new(UnsafeCell::new(lks_vtable() as usize));
    let addr = header.get() as usize;
    let obj = Arc::new(LocalKeyStoreInner {
        _header: header,
        keys: Mutex::new(keys),
    });
    LIVE_KEY_STORES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(addr, (1, obj));
    addr as *mut c_void
}

fn pin_lks(this: *mut c_void) -> Option<Arc<LocalKeyStoreInner>> {
    if this.is_null() {
        return None;
    }
    let table = LIVE_KEY_STORES.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&(this as usize))?.1))
}

unsafe extern "win64" fn lks_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if this.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let mut table = LIVE_KEY_STORES.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IPROPERTY_KEY_STORE {
        *refs = refs.saturating_add(1);
        drop(table);
        ppv.write_unaligned(this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn lks_addref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut table = LIVE_KEY_STORES.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

unsafe extern "win64" fn lks_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let retired = {
        let mut table = LIVE_KEY_STORES.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&(this as usize)) else {
            return 0;
        };
        *refs -= 1;
        if *refs != 0 {
            return *refs;
        }
        table.remove(&(this as usize))
    };
    drop(retired);
    0
}

unsafe extern "win64" fn lks_get_key_count(this: *mut c_void, count: *mut i32) -> HRESULT {
    let Some(obj) = pin_lks(this) else {
        return E_POINTER;
    };
    let n = obj.keys.lock().unwrap_or_else(|e| e.into_inner()).len() as i32;
    write_i32_checked(count, n).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn lks_get_key_at(
    this: *mut c_void,
    index: i32,
    pkey: *mut PropertyKey,
) -> HRESULT {
    let Some(obj) = pin_lks(this) else {
        return E_POINTER;
    };
    if index < 0 {
        return E_INVALIDARG;
    }
    let guard = obj.keys.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&key) = guard.get(index as usize) else {
        return E_INVALIDARG;
    };
    drop(guard);
    write_pkey_checked(pkey, key).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn lks_append_key(
    this: *mut c_void,
    pkey: *const PropertyKey,
) -> HRESULT {
    let Some(obj) = pin_lks(this) else {
        return E_POINTER;
    };
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    let mut guard = obj.keys.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= MAX_COLUMNS {
        return E_OUTOFMEMORY;
    }
    guard.push(key);
    S_OK
}

unsafe extern "win64" fn lks_delete_key(this: *mut c_void, index: i32) -> HRESULT {
    let Some(obj) = pin_lks(this) else {
        return E_POINTER;
    };
    if index < 0 {
        return E_INVALIDARG;
    }
    let mut guard = obj.keys.lock().unwrap_or_else(|e| e.into_inner());
    if (index as usize) >= guard.len() {
        return E_INVALIDARG;
    }
    guard.remove(index as usize);
    S_OK
}

unsafe extern "win64" fn lks_is_key_in_store(
    this: *mut c_void,
    pkey: *const PropertyKey,
) -> HRESULT {
    let Some(obj) = pin_lks(this) else {
        return E_POINTER;
    };
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    let guard = obj.keys.lock().unwrap_or_else(|e| e.into_inner());
    if guard.contains(&key) { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn lks_remove_key(
    this: *mut c_void,
    pkey: *const PropertyKey,
) -> HRESULT {
    let Some(obj) = pin_lks(this) else {
        return E_POINTER;
    };
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    let mut guard = obj.keys.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = guard.iter().position(|k| *k == key) {
        guard.remove(pos);
        S_OK
    } else {
        TYPE_E_ELEMENTNOTFOUND
    }
}

fn lks_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            lks_qi as *const () as usize,
            lks_addref as *const () as usize,
            lks_release as *const () as usize,
            lks_get_key_count as *const () as usize,
            lks_get_key_at as *const () as usize,
            lks_append_key as *const () as usize,
            lks_delete_key as *const () as usize,
            lks_is_key_in_store as *const () as usize,
            lks_remove_key as *const () as usize,
        ]
    })
}

#[derive(Clone)]
struct ColumnEntry {
    key: PropertyKey,
    name: String,
    visible: bool,
    width: u32,
    default_width: u32,
    ideal_width: u32,
    lv_fmt: u32,
    col_state: u32,
}

#[derive(Clone)]
struct ViewDefaults {
    view_mode: i32,
    image_size: u32,
    folder_flags: u32,
    group_by: PropertyKey,
    group_asc: BOOL,
}

impl Default for ViewDefaults {
    fn default() -> Self {
        Self {
            view_mode: FLVM_DETAILS,
            image_size: 16,
            folder_flags: 0,
            group_by: PKEY_NULL,
            group_asc: TRUE,
        }
    }
}

struct ViewSettingsState {
    site: Option<Arc<GuardedComPtr>>,
    psf: Option<Arc<GuardedComPtr>>,
    sort_columns: Option<Arc<GuardedComPtr>>,
    _folder_pidl: Option<Vec<u8>>,
    view_mode: i32,
    image_size: u32,
    folder_flags: u32,
    group_by: PropertyKey,
    group_asc: BOOL,
    group_subset_rows: u32,
    _view_hwnd: usize,
    char_width: u32,
    col_padding: u32,
    _theme: Option<String>,
    columns_loaded: bool,
    columns: Vec<ColumnEntry>,
    defaults: ViewDefaults,
    saved_snapshot: Option<ViewDefaults>,
    batch_depth: u32,
    pending_change_flags: u32,
    next_cookie: u32,
    sinks: Vec<(u32, Arc<GuardedComPtr>)>,
    group_states: HashMap<usize, u32>,
}

impl ViewSettingsState {
    fn new(psf: Option<Arc<GuardedComPtr>>) -> Self {
        let d = ViewDefaults::default();
        Self {
            site: None,
            psf,
            sort_columns: None,
            _folder_pidl: None,
            view_mode: d.view_mode,
            image_size: d.image_size,
            folder_flags: d.folder_flags,
            group_by: d.group_by,
            group_asc: d.group_asc,
            group_subset_rows: 0,
            _view_hwnd: 0,
            char_width: 8,
            col_padding: 12,
            _theme: None,
            columns_loaded: false,
            columns: Vec::new(),
            defaults: d,
            saved_snapshot: None,
            batch_depth: 0,
            pending_change_flags: 0,
            next_cookie: 1,
            sinks: Vec::new(),
            group_states: HashMap::new(),
        }
    }

    fn default_columns() -> Vec<ColumnEntry> {
        vec![
            ColumnEntry {
                key: PKEY_ITEM_NAME_DISPLAY,
                name: "Name".to_string(),
                visible: true,
                width: 240,
                default_width: 240,
                ideal_width: 240,
                lv_fmt: 0,
                col_state: 0x11, // SHCOLSTATE_TYPE_STR | SHCOLSTATE_ONBYDEFAULT
            },
            ColumnEntry {
                key: PKEY_DATE_MODIFIED,
                name: "Date modified".to_string(),
                visible: true,
                width: 140,
                default_width: 140,
                ideal_width: 140,
                lv_fmt: 0,
                col_state: 0x13, // SHCOLSTATE_TYPE_DATE | SHCOLSTATE_ONBYDEFAULT
            },
            ColumnEntry {
                key: PKEY_ITEM_TYPE_TEXT,
                name: "Type".to_string(),
                visible: true,
                width: 120,
                default_width: 120,
                ideal_width: 120,
                lv_fmt: 0,
                col_state: 0x11,
            },
            ColumnEntry {
                key: PKEY_SIZE,
                name: "Size".to_string(),
                visible: true,
                width: 96,
                default_width: 96,
                ideal_width: 96,
                lv_fmt: 1, // LVCFMT_RIGHT
                col_state: 0x12, // SHCOLSTATE_TYPE_INT | SHCOLSTATE_ONBYDEFAULT
            },
        ]
    }
}

/// Guest-visible header contains ONLY the 5 vtable pointers
/// `[site, vs, cm, provider, persist]`; private refcount and mutable state live
/// exclusively in `LIVE_VIEW_SETTINGS`.
struct ViewSettingsInner {
    header: Box<UnsafeCell<[usize; 5]>>,
    state: Mutex<ViewSettingsState>,
}

unsafe impl Send for ViewSettingsInner {}
unsafe impl Sync for ViewSettingsInner {}

impl Drop for ViewSettingsInner {
    fn drop(&mut self) {
        let g = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        let site = g.site.take();
        let psf = g.psf.take();
        let sort = g.sort_columns.take();
        let sinks = std::mem::take(&mut g.sinks);
        drop(sinks);
        drop(sort);
        drop(psf);
        drop(site);
    }
}

impl ViewSettingsInner {
    #[inline]
    fn base_addr(&self) -> usize {
        self.header.get() as usize
    }

    #[inline]
    fn iface_ptr(&self, slot_index: usize) -> *mut c_void {
        unsafe { self.header.get().cast::<usize>().add(slot_index).cast() }
    }
}

type ViewSettingsTable = HashMap<usize, (u32, Arc<ViewSettingsInner>)>;
static LIVE_VIEW_SETTINGS: LazyLock<Mutex<ViewSettingsTable>> = LazyLock::new(Default::default);

fn vs_slot_for_iid(iid: &Guid) -> Option<usize> {
    if *iid == IID_IUnknown || *iid == IID_IOBJECT_WITH_SITE {
        Some(0)
    } else if *iid == IID_IVIEW_SETTINGS {
        Some(1)
    } else if *iid == IID_ICOLUMN_MANAGER {
        Some(2)
    } else if *iid == IID_IOBJECT_PROVIDER {
        Some(3)
    } else if *iid == IID_IPersist || *iid == IID_IPERSIST_FOLDER {
        Some(4)
    } else {
        None
    }
}

fn pin_vs_at(p: *mut c_void, slot_index: usize) -> Option<Arc<ViewSettingsInner>> {
    if p.is_null() {
        return None;
    }
    let base = (p as usize).checked_sub(slot_index * size_of::<usize>())?;
    let table = LIVE_VIEW_SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&base)?.1))
}

#[inline]
fn pin_vs_site(p: *mut c_void) -> Option<Arc<ViewSettingsInner>> {
    pin_vs_at(p, 0)
}
#[inline]
fn pin_vs_vs(p: *mut c_void) -> Option<Arc<ViewSettingsInner>> {
    pin_vs_at(p, 1)
}
#[inline]
fn pin_vs_cm(p: *mut c_void) -> Option<Arc<ViewSettingsInner>> {
    pin_vs_at(p, 2)
}
#[inline]
fn pin_vs_provider(p: *mut c_void) -> Option<Arc<ViewSettingsInner>> {
    pin_vs_at(p, 3)
}
#[inline]
fn pin_vs_persist(p: *mut c_void) -> Option<Arc<ViewSettingsInner>> {
    pin_vs_at(p, 4)
}

fn vs_addref_at(p: *mut c_void, slot_index: usize) -> u32 {
    if p.is_null() {
        return 0;
    }
    let Some(base) = (p as usize).checked_sub(slot_index * size_of::<usize>()) else {
        return 0;
    };
    let mut table = LIVE_VIEW_SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&base) else {
        return 0;
    };
    *refs = refs.saturating_add(1);
    *refs
}

fn vs_release_at(p: *mut c_void, slot_index: usize) -> u32 {
    if p.is_null() {
        return 0;
    }
    let Some(base) = (p as usize).checked_sub(slot_index * size_of::<usize>()) else {
        return 0;
    };
    let retired = {
        let mut table = LIVE_VIEW_SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&base) else {
            return 0;
        };
        *refs -= 1;
        if *refs != 0 {
            return *refs;
        }
        table.remove(&base)
    };
    drop(retired);
    0
}

unsafe fn vs_qi_base(base: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let mut table = LIVE_VIEW_SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, obj)) = table.get_mut(&base) else {
        return E_POINTER;
    };
    let Some(slot_index) = vs_slot_for_iid(&iid) else {
        return E_NOINTERFACE;
    };
    let ptr = obj.iface_ptr(slot_index);
    *refs = refs.saturating_add(1);
    drop(table);
    ppv.write_unaligned(ptr);
    S_OK
}

unsafe fn vs_qi_at(p: *mut c_void, slot_index: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if p.is_null() {
        return E_POINTER;
    }
    let Some(base) = (p as usize).checked_sub(slot_index * size_of::<usize>()) else {
        return E_POINTER;
    };
    vs_qi_base(base, riid, ppv)
}

unsafe extern "win64" fn vs_site_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    vs_qi_at(p, 0, riid, ppv)
}
unsafe extern "win64" fn vs_site_addref(p: *mut c_void) -> u32 { vs_addref_at(p, 0) }
unsafe extern "win64" fn vs_site_release(p: *mut c_void) -> u32 { vs_release_at(p, 0) }

unsafe extern "win64" fn vs_vs_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    vs_qi_at(p, 1, riid, ppv)
}
unsafe extern "win64" fn vs_vs_addref(p: *mut c_void) -> u32 { vs_addref_at(p, 1) }
unsafe extern "win64" fn vs_vs_release(p: *mut c_void) -> u32 { vs_release_at(p, 1) }

unsafe extern "win64" fn vs_cm_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    vs_qi_at(p, 2, riid, ppv)
}
unsafe extern "win64" fn vs_cm_addref(p: *mut c_void) -> u32 { vs_addref_at(p, 2) }
unsafe extern "win64" fn vs_cm_release(p: *mut c_void) -> u32 { vs_release_at(p, 2) }

unsafe extern "win64" fn vs_prov_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    vs_qi_at(p, 3, riid, ppv)
}
unsafe extern "win64" fn vs_prov_addref(p: *mut c_void) -> u32 { vs_addref_at(p, 3) }
unsafe extern "win64" fn vs_prov_release(p: *mut c_void) -> u32 { vs_release_at(p, 3) }

unsafe extern "win64" fn vs_pers_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    vs_qi_at(p, 4, riid, ppv)
}
unsafe extern "win64" fn vs_pers_addref(p: *mut c_void) -> u32 { vs_addref_at(p, 4) }
unsafe extern "win64" fn vs_pers_release(p: *mut c_void) -> u32 { vs_release_at(p, 4) }

/// Retail `_FireChangeEvent` (`0x18016EFE0`): snapshots `Arc` handles under lock
/// (zero guest calls while locked!) and invokes `IViewSettingsEventSink::OnViewSettingsChanged`
/// (slot 3) outside all locks.
unsafe fn vs_fire_change(obj: &ViewSettingsInner, flags: u32) {
    if flags == 0 {
        return;
    }
    let sinks_to_call: Vec<Arc<GuardedComPtr>> = {
        let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.batch_depth > 0 {
            guard.pending_change_flags |= flags;
            return;
        }
        guard.sinks.iter().map(|(_, s)| Arc::clone(s)).collect()
    };
    for sink in sinks_to_call {
        let mut target_raw: *mut c_void = null_mut();
        let hr = call_com_hr(
            sink.as_ptr(),
            0,
            &[
                std::ptr::from_ref(&IID_IVIEW_SETTINGS_EVENT_SINK) as u64,
                (&raw mut target_raw) as u64,
            ],
        );
        if hr >= 0 && !target_raw.is_null() {
            if let Ok(target) = GuardedComPtr::from_raw_checked(target_raw, &[3]) {
                let _ = call_com_hr(target.as_ptr(), 3, &[flags as u64]);
            }
        } else {
            let _ = call_com_hr(sink.as_ptr(), 3, &[flags as u64]);
        }
    }
}

/// Lazily discovers columns from attached `IShellFolder2` (outside lock!).
/// Only loads built-in Explorer defaults when no `IShellFolder2` delegate is attached.
unsafe fn vs_ensure_columns(obj: &ViewSettingsInner) {
    let psf_opt = {
        let guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.columns_loaded {
            return;
        }
        guard.psf.as_ref().map(Arc::clone)
    };

    let has_psf = psf_opt.is_some();
    let mut discovered: Vec<ColumnEntry> = Vec::new();
    if let Some(psf) = psf_opt {
        for idx in 0..64u32 {
            let mut key = PKEY_NULL;
            // IShellFolder2::MapColumnToSCID (slot 19)
            let hr = call_com_hr(psf.as_ptr(), 19, &[idx as u64, (&raw mut key) as u64]);
            if hr < 0 || key == PKEY_NULL {
                break;
            }
            if discovered.iter().any(|c| c.key == key) {
                continue;
            }
            let mut col_state = 0x11u32;
            let _ = call_com_hr(psf.as_ptr(), 16, &[idx as u64, (&raw mut col_state) as u64]);
            let visible = (col_state & 0x10) != 0; // SHCOLSTATE_ONBYDEFAULT

            // SHELLDETAILS: fmt (4) + cxChar (4) + STRRET (272) = 280 bytes
            let mut sd = [0u8; SHELLDETAILS_BYTES];
            let mut name = String::new();
            let mut lv_fmt = 0u32;
            let mut width = 120u32;
            if call_com_hr(psf.as_ptr(), 18, &[0, idx as u64, sd.as_mut_ptr() as u64]) >= 0 {
                lv_fmt = u32::from_le_bytes([sd[0], sd[1], sd[2], sd[3]]);
                let cx_char = u32::from_le_bytes([sd[4], sd[5], sd[6], sd[7]]);
                if cx_char > 0 && cx_char <= 256 {
                    width = cx_char * 8;
                }
                let u_type = u32::from_le_bytes([sd[8], sd[9], sd[10], sd[11]]);
                if u_type == STRRET_WSTR {
                    let wstr = sd.as_ptr().add(16).cast::<*mut u16>().read_unaligned();
                    if !wstr.is_null() {
                        if let Ok(units) = read_wide_z_checked(wstr, 260) {
                            name = String::from_utf16_lossy(&units);
                        }
                        if crate::misc::combase::malloc::owns(wstr.cast()) {
                            CoTaskMemFree(wstr.cast());
                        }
                    }
                } else if u_type == STRRET_CSTR {
                    let cstr = &sd[16..276];
                    let len = cstr.iter().position(|&b| b == 0).unwrap_or(cstr.len());
                    name = String::from_utf8_lossy(&cstr[..len]).into_owned();
                }
            }
            discovered.push(ColumnEntry {
                key,
                name,
                visible,
                width,
                default_width: width,
                ideal_width: width,
                lv_fmt,
                col_state,
            });
        }
        drop(psf);
    }

    if !has_psf && discovered.is_empty() {
        discovered = ViewSettingsState::default_columns();
    }

    let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.columns_loaded {
        guard.columns = discovered;
        guard.columns_loaded = true;
    }
}

fn image_size_for_view_mode(mode: i32) -> u32 {
    match mode {
        FLVM_DETAILS | FLVM_LIST => 16,
        FLVM_TILES => 48,
        FLVM_CONTENT => 32,
        FLVM_ICONS => 48,
        _ => 16,
    }
}

fn legacy_fvm_from_logical(mode: i32) -> u32 {
    match mode {
        FLVM_DETAILS => 4,  // FVM_DETAILS
        FLVM_TILES => 6,    // FVM_TILE
        FLVM_ICONS => 1,    // FVM_ICON
        FLVM_LIST => 3,     // FVM_LIST
        FLVM_CONTENT => 8,  // FVM_CONTENT
        _ => 4,
    }
}

/// Queries the attached site (outside lock) for `IPropertyBag` (direct QI or via `IServiceProvider`).
unsafe fn vs_acquire_property_bag(obj: &ViewSettingsInner) -> Option<GuardedComPtr> {
    let site = {
        let guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.site.as_ref().map(Arc::clone)
    }?;
    let mut bag_raw: *mut c_void = null_mut();
    if call_com_hr(
        site.as_ptr(),
        0,
        &[
            std::ptr::from_ref(&IID_IPROPERTY_BAG) as u64,
            (&raw mut bag_raw) as u64,
        ],
    ) >= 0
        && !bag_raw.is_null()
    {
        if let Ok(b) = GuardedComPtr::from_raw_checked(bag_raw, &[3, 4]) {
            return Some(b);
        }
    }
    let mut sp_raw: *mut c_void = null_mut();
    if call_com_hr(
        site.as_ptr(),
        0,
        &[
            std::ptr::from_ref(&IID_ISERVICE_PROVIDER) as u64,
            (&raw mut sp_raw) as u64,
        ],
    ) >= 0
        && !sp_raw.is_null()
    {
        if let Ok(sp) = GuardedComPtr::from_raw_checked(sp_raw, &[3]) {
            let mut bag2: *mut c_void = null_mut();
            let hr = call_com_hr(
                sp.as_ptr(),
                3,
                &[
                    std::ptr::from_ref(&IID_IPROPERTY_BAG) as u64,
                    std::ptr::from_ref(&IID_IPROPERTY_BAG) as u64,
                    (&raw mut bag2) as u64,
                ],
            );
            drop(sp);
            if hr >= 0 && !bag2.is_null() {
                return GuardedComPtr::from_raw_checked(bag2, &[3, 4]).ok();
            }
        }
    }
    None
}

unsafe fn bag_write_dword(bag: *mut c_void, prop_name: &str, val: u32) -> HRESULT {
    let name_w = to_wide_z(prop_name);
    let mut v = VariantRaw {
        vt: VT_UI4,
        res1: 0,
        res2: 0,
        res3: 0,
        val0: val as u64,
        val1: 0,
    };
    // IPropertyBag::Write (slot 4)
    call_com_hr(bag, 4, &[name_w.as_ptr() as u64, (&raw mut v) as u64])
}

unsafe fn bag_read_dword(bag: *mut c_void, prop_name: &str) -> Option<u32> {
    let name_w = to_wide_z(prop_name);
    let mut v = VariantRaw {
        vt: VT_UI4,
        res1: 0,
        res2: 0,
        res3: 0,
        val0: 0,
        val1: 0,
    };
    // IPropertyBag::Read (slot 3)
    let hr = call_com_hr(bag, 3, &[name_w.as_ptr() as u64, (&raw mut v) as u64, 0]);
    if hr >= 0 && (v.vt == VT_UI4 || v.vt == VT_I4) {
        Some(v.val0 as u32)
    } else {
        None
    }
}

// --- IObjectWithSite methods ---

unsafe extern "win64" fn vs_set_site(p: *mut c_void, punk_site: *mut c_void) -> HRESULT {
    let Some(obj) = pin_vs_site(p) else {
        return E_POINTER;
    };
    let next = if punk_site.is_null() {
        None
    } else {
        match GuardedComPtr::retain(punk_site, &[]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    };
    let old = {
        let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut guard.site, next)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn vs_get_site(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(obj) = pin_vs_site(p) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let site = {
        let guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.site.as_ref().map(Arc::clone)
    };
    let Some(site) = site else {
        return E_FAIL;
    };
    let mut out: *mut c_void = null_mut();
    let hr = call_com_hr(
        site.as_ptr(),
        0,
        &[(&raw const iid) as u64, (&raw mut out) as u64],
    );
    drop(site);
    if hr < 0 {
        return hr;
    }
    if out.is_null() {
        return E_NOINTERFACE;
    }
    pin_and_write_out_ptr_hr(ppv, out, hr)
}

// --- IViewSettings methods (slots 3..=44) ---

unsafe extern "win64" fn vs_get_group_by_property(
    p: *mut c_void,
    pkey: *mut PropertyKey,
    pf_asc: *mut BOOL,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    if !pkey.is_null() && !is_accessible(pkey as usize, size_of::<PropertyKey>(), true) {
        return E_POINTER;
    }
    if !pf_asc.is_null() && !is_accessible(pf_asc as usize, size_of::<BOOL>(), true) {
        return E_POINTER;
    }
    let (k, asc) = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (g.group_by, g.group_asc)
    };
    if !pkey.is_null() {
        pkey.write_unaligned(k);
    }
    if !pf_asc.is_null() {
        pf_asc.write_unaligned(asc);
    }
    S_OK
}

unsafe extern "win64" fn vs_set_group_by_property(
    p: *mut c_void,
    pkey: *const PropertyKey,
    f_asc: BOOL,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    let asc = if f_asc != 0 { TRUE } else { FALSE };
    let changed = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let diff = g.group_by != key || (key != PKEY_NULL && g.group_asc != asc);
        g.group_by = key;
        g.group_asc = if key == PKEY_NULL { TRUE } else { asc };
        diff
    };
    if changed {
        vs_fire_change(&obj, VSCE_GROUPBY);
    }
    S_OK
}

unsafe extern "win64" fn vs_get_view_mode(p: *mut c_void, plvm: *mut i32) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let mode = obj.state.lock().unwrap_or_else(|e| e.into_inner()).view_mode;
    write_i32_checked(plvm, mode).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_get_logical_image_size(p: *mut c_void, pu_size: *mut u32) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let sz = obj.state.lock().unwrap_or_else(|e| e.into_inner()).image_size;
    write_u32_checked(pu_size, sz).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_set_view_mode_and_image_size(
    p: *mut c_void,
    lvm: i32,
    u_size: u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    if lvm != -1 && !(FLVM_DETAILS..=FLVM_CONTENT).contains(&lvm) {
        return E_INVALIDARG;
    }
    let change_flags = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let target_mode = if lvm == -1 { g.view_mode } else { lvm };
        let target_size = if u_size == u32::MAX {
            image_size_for_view_mode(target_mode)
        } else {
            u_size
        };
        let mut flags = 0u32;
        if g.view_mode != target_mode {
            g.view_mode = target_mode;
            flags |= VSCE_VIEWMODE;
        }
        if g.image_size != target_size {
            g.image_size = target_size;
            flags |= VSCE_ICONSIZE;
        }
        flags
    };
    if change_flags != 0 {
        vs_fire_change(&obj, change_flags);
    }
    S_OK
}

unsafe extern "win64" fn vs_get_folder_flags(p: *mut c_void, p_flags: *mut u32) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let flags = obj.state.lock().unwrap_or_else(|e| e.into_inner()).folder_flags;
    write_u32_checked(p_flags, flags).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_set_folder_flags(
    p: *mut c_void,
    dw_mask: u32,
    dw_flags: u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let changed = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let next = (g.folder_flags & !dw_mask) | (dw_flags & dw_mask);
        let diff = next != g.folder_flags;
        g.folder_flags = next;
        diff
    };
    if changed {
        vs_fire_change(&obj, VSCE_FOLDERFLAGS);
    }
    S_OK
}

unsafe extern "win64" fn vs_get_sort_columns(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let existing = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        g.sort_columns.as_ref().map(Arc::clone)
    };
    let sort_obj = if let Some(s) = existing {
        s
    } else {
        let def_col = SortColumn {
            propkey: PKEY_ITEM_NAME_DISPLAY,
            direction: 1,
        };
        let mut raw: *mut c_void = null_mut();
        let hr = super::storage_sort::CreateSortColumnArray(
            0,
            (&raw const def_col).cast(),
            1,
            &IID_ISORT_COLUMN_ARRAY,
            &mut raw,
        );
        if hr < 0 {
            return hr;
        }
        let created = match GuardedComPtr::from_raw_checked(raw, &[0, 3, 4]) {
            Ok(g) => Arc::new(g),
            Err(hr) => return hr,
        };
        let (chosen, unused) = {
            let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref cur) = g.sort_columns {
                (Arc::clone(cur), Some(created))
            } else {
                g.sort_columns = Some(Arc::clone(&created));
                (created, None)
            }
        };
        drop(unused);
        chosen
    };
    let mut out: *mut c_void = null_mut();
    let hr = call_com_hr(
        sort_obj.as_ptr(),
        0,
        &[(&raw const iid) as u64, (&raw mut out) as u64],
    );
    drop(sort_obj);
    if hr < 0 {
        return hr;
    }
    if out.is_null() {
        return E_NOINTERFACE;
    }
    pin_and_write_out_ptr_hr(ppv, out, hr)
}

unsafe extern "win64" fn vs_set_sort_columns(p: *mut c_void, psca: *mut c_void) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let next = if psca.is_null() {
        None
    } else {
        // Validate ISortColumnArray slots (3=GetCount, 4=GetAt).
        match GuardedComPtr::retain(psca, &[3, 4]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    };
    let old = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.sort_columns, next)
    };
    drop(old);
    vs_fire_change(&obj, VSCE_SORT);
    S_OK
}

unsafe extern "win64" fn vs_set_group_subset_rows(p: *mut c_void, c_rows: u32) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let changed = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let diff = g.group_subset_rows != c_rows;
        g.group_subset_rows = c_rows;
        diff
    };
    if changed {
        vs_fire_change(&obj, VSCE_GROUPSUBSET);
    }
    S_OK
}

unsafe extern "win64" fn vs_get_group_subset_rows(p: *mut c_void, pc_rows: *mut u32) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let rows = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .group_subset_rows;
    write_u32_checked(pc_rows, rows).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_set_view_window(p: *mut c_void, hwnd: *mut c_void) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner())._view_hwnd = hwnd as usize;
    S_OK
}

unsafe extern "win64" fn vs_get_columns(
    p: *mut c_void,
    cs: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if cs != 0 && cs != 1 {
        return E_INVALIDARG;
    }
    if iid != IID_IUnknown && iid != IID_IPROPERTY_KEY_STORE {
        return E_NOINTERFACE;
    }
    vs_ensure_columns(&obj);

    let keys: Vec<PropertyKey> = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        g.columns
            .iter()
            .filter(|c| cs == 0 || c.visible)
            .map(|c| c.key)
            .collect()
    };
    let store = create_lks(keys);
    pin_and_write_out_ptr(ppv, store)
}

unsafe extern "win64" fn vs_set_columns(
    p: *mut c_void,
    cs: u32,
    pks: *mut c_void,
    _opts: u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    if cs != 0 && cs != 1 {
        return E_INVALIDARG;
    }
    if pks.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = interface::method(pks, 3).and_then(|_| interface::method(pks, 4)) {
        return hr;
    }

    let mut count: i32 = 0;
    let hr = call_com_hr(pks, 3, &[(&raw mut count) as u64]);
    if hr < 0 {
        return hr;
    }
    if count < 0 || count as usize > MAX_COLUMNS {
        return E_INVALIDARG;
    }
    let mut new_keys = Vec::with_capacity(count as usize);
    for i in 0..count {
        let mut k = PKEY_NULL;
        let hr_at = call_com_hr(pks, 4, &[i as u64, (&raw mut k) as u64]);
        if hr_at < 0 {
            return hr_at;
        }
        if k == PKEY_NULL {
            return E_INVALIDARG;
        }
        if !new_keys.contains(&k) {
            new_keys.push(k);
        }
    }
    vs_ensure_columns(&obj);

    {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if cs == 1 {
            for col in &mut g.columns {
                col.visible = false;
            }
        }
        let mut reordered = Vec::with_capacity(g.columns.len() + new_keys.len());
        for &k in &new_keys {
            if let Some(pos) = g.columns.iter().position(|c| c.key == k) {
                let mut col = g.columns.remove(pos);
                if cs == 1 {
                    col.visible = true;
                }
                reordered.push(col);
            } else {
                reordered.push(ColumnEntry {
                    key: k,
                    name: String::new(),
                    visible: true,
                    width: 120,
                    default_width: 120,
                    ideal_width: 120,
                    lv_fmt: 0,
                    col_state: 0x11,
                });
            }
        }
        reordered.append(&mut g.columns);
        g.columns = reordered;
    }
    vs_fire_change(&obj, VSCE_COLUMNS);
    S_OK
}

unsafe extern "win64" fn vs_get_column_display_name(
    p: *mut c_void,
    pkey: *const PropertyKey,
    psz_name: LPWSTR,
    cch_name: u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    if cch_name == 0 {
        return E_INVALIDARG;
    }
    let Some(bytes) = (cch_name as usize).checked_mul(2) else {
        return E_OUTOFMEMORY;
    };
    if !is_accessible(psz_name as usize, bytes, true) {
        return E_POINTER;
    }
    vs_ensure_columns(&obj);
    let name = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        match g.columns.iter().find(|c| c.key == key) {
            Some(c) => c.name.clone(),
            None => return E_FAIL,
        }
    };
    let wide = to_wide_z(&name);
    if wide.len() > cch_name as usize {
        return HRESULT_INSUFFICIENT_BUFFER;
    }
    if !is_accessible(psz_name as usize, bytes, true) {
        return E_POINTER;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), psz_name.cast::<u8>(), wide.len() * 2);
    S_OK
}

unsafe extern "win64" fn vs_get_column_lv_format(
    p: *mut c_void,
    pkey: *const PropertyKey,
    pdw_fmt: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    vs_ensure_columns(&obj);
    let fmt = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        match g.columns.iter().find(|c| c.key == key) {
            Some(c) => c.lv_fmt,
            None => return E_FAIL,
        }
    };
    write_u32_checked(pdw_fmt, fmt).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_get_column_state_flags(
    p: *mut c_void,
    pkey: *const PropertyKey,
    pdw_state: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    vs_ensure_columns(&obj);
    let state = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        match g.columns.iter().find(|c| c.key == key) {
            Some(c) => c.col_state,
            None => return E_FAIL,
        }
    };
    write_u32_checked(pdw_state, state).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_get_physical_column_width(
    p: *mut c_void,
    width_type: u32,
    pkey: *const PropertyKey,
    pu_width: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    if let Err(hr) = write_u32_checked(pu_width, 0) {
        return hr;
    }
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    vs_ensure_columns(&obj);
    let w = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(col) = g.columns.iter().find(|c| c.key == key) else {
            return E_FAIL;
        };
        match width_type {
            0 => col.width,
            1 => col.default_width,
            2 => col.ideal_width,
            _ => return E_INVALIDARG,
        }
    };
    write_u32_checked(pu_width, w).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_set_physical_column_width(
    p: *mut c_void,
    width_type: u32,
    pkey: *const PropertyKey,
    u_width: u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    vs_ensure_columns(&obj);
    let changed = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(col) = g.columns.iter_mut().find(|c| c.key == key) else {
            return E_FAIL;
        };
        match width_type {
            0 => {
                let d = col.width != u_width;
                col.width = u_width;
                d
            }
            1 => {
                let d = col.default_width != u_width;
                col.default_width = u_width;
                d
            }
            2 => {
                let d = col.ideal_width != u_width;
                col.ideal_width = u_width;
                d
            }
            _ => return E_INVALIDARG,
        }
    };
    if changed {
        vs_fire_change(&obj, VSCE_COLUMNS);
    }
    S_OK
}

unsafe extern "win64" fn vs_get_physical_char_width(p: *mut c_void, pu_w: *mut u32) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let w = obj.state.lock().unwrap_or_else(|e| e.into_inner()).char_width;
    write_u32_checked(pu_w, w).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_set_physical_char_width(p: *mut c_void, u_w: u32) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    if u_w == 0 {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).char_width = u_w;
    S_OK
}

unsafe extern "win64" fn vs_get_physical_column_padding(p: *mut c_void, pu_p: *mut u32) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let pad = obj.state.lock().unwrap_or_else(|e| e.into_inner()).col_padding;
    write_u32_checked(pu_p, pad).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_set_physical_column_padding(p: *mut c_void, u_p: u32) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).col_padding = u_p;
    S_OK
}

unsafe extern "win64" fn vs_map_column_to_key(
    p: *mut c_void,
    cs: u32,
    i_col: u32,
    pkey: *mut PropertyKey,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    if let Err(hr) = write_pkey_checked(pkey, PKEY_NULL) {
        return hr;
    }
    if cs != 0 && cs != 1 {
        return E_FAIL;
    }
    vs_ensure_columns(&obj);
    let key = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let opt = g
            .columns
            .iter()
            .filter(|c| cs == 0 || c.visible)
            .nth(i_col as usize)
            .map(|c| c.key);
        match opt {
            Some(k) => k,
            None => return E_FAIL,
        }
    };
    write_pkey_checked(pkey, key).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_map_key_to_column(
    p: *mut c_void,
    cs: u32,
    pkey: *const PropertyKey,
    pi_col: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    if let Err(hr) = write_u32_checked(pi_col, u32::MAX) {
        return hr;
    }
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    if cs != 0 && cs != 1 {
        return E_FAIL;
    }
    vs_ensure_columns(&obj);
    let idx = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let opt = g
            .columns
            .iter()
            .filter(|c| cs == 0 || c.visible)
            .position(|c| c.key == key);
        match opt {
            Some(i) => i as u32,
            None => return E_FAIL,
        }
    };
    write_u32_checked(pi_col, idx).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_map_private_key(
    p: *mut c_void,
    pkey_in: *const PropertyKey,
    pkey_out: *mut PropertyKey,
) -> HRESULT {
    if pin_vs_vs(p).is_none() {
        return E_POINTER;
    }
    let Some(k) = read_pkey_checked(pkey_in) else {
        return E_POINTER;
    };
    write_pkey_checked(pkey_out, k).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_set_window_theme(p: *mut c_void, psz_theme: LPCWSTR) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let theme = if psz_theme.is_null() {
        None
    } else {
        match read_wide_z_checked(psz_theme, 512) {
            Ok(units) => Some(String::from_utf16_lossy(&units)),
            Err(hr) => return hr,
        }
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner())._theme = theme;
    S_OK
}

unsafe extern "win64" fn vs_get_edit_property_control(
    p: *mut c_void,
    _pkey: *const PropertyKey,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if pin_vs_vs(p).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn vs_get_draw_property_control(
    p: *mut c_void,
    _pkey: *const PropertyKey,
    _draw: BOOL,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if pin_vs_vs(p).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn vs_get_format_for_display_flags(
    p: *mut c_void,
    pkey: *const PropertyKey,
    p_flags: *mut u32,
) -> HRESULT {
    if pin_vs_vs(p).is_none() {
        return E_POINTER;
    }
    if read_pkey_checked(pkey).is_none() {
        return E_POINTER;
    }
    write_u32_checked(p_flags, 0).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_get_result_shape(
    p: *mut c_void,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    if pin_vs_vs(p).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn vs_set_as_folder_type_default(p: *mut c_void) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    g.defaults = ViewDefaults {
        view_mode: g.view_mode,
        image_size: g.image_size,
        folder_flags: g.folder_flags,
        group_by: g.group_by,
        group_asc: g.group_asc,
    };
    S_OK
}

unsafe extern "win64" fn vs_reset_to_folder_type_default(p: *mut c_void) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let d = g.defaults.clone();
        g.view_mode = d.view_mode;
        g.image_size = d.image_size;
        g.folder_flags = d.folder_flags;
        g.group_by = d.group_by;
        g.group_asc = d.group_asc;
    }
    vs_fire_change(&obj, VSCE_RELOAD_ALL);
    S_OK
}

unsafe extern "win64" fn vs_save_view_settings(p: *mut c_void) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let snap = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let s = ViewDefaults {
            view_mode: g.view_mode,
            image_size: g.image_size,
            folder_flags: g.folder_flags,
            group_by: g.group_by,
            group_asc: g.group_asc,
        };
        g.saved_snapshot = Some(s.clone());
        s
    };
    if let Some(bag) = vs_acquire_property_bag(&obj) {
        let writes = [
            ("Mode", legacy_fvm_from_logical(snap.view_mode)),
            ("LogicalViewMode", snap.view_mode as u32),
            ("FFlags", snap.folder_flags),
            ("IconSize", snap.image_size),
        ];
        for (name, val) in writes {
            let hr = bag_write_dword(bag.as_ptr(), name, val);
            if hr < 0 {
                drop(bag);
                return hr;
            }
        }
        drop(bag);
    }
    S_OK
}

unsafe fn vs_reload_view_settings_inner(obj: &ViewSettingsInner) -> HRESULT {
    let bag_vals = if let Some(bag) = vs_acquire_property_bag(obj) {
        let lvm = bag_read_dword(bag.as_ptr(), "LogicalViewMode").map(|v| v as i32);
        let fflags = bag_read_dword(bag.as_ptr(), "FFlags");
        let icon = bag_read_dword(bag.as_ptr(), "IconSize");
        drop(bag);
        Some((lvm, fflags, icon))
    } else {
        None
    };

    {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        g.columns_loaded = false;
        g.columns.clear();
        if let Some((lvm, fflags, icon)) = bag_vals {
            if let Some(m) = lvm {
                if (FLVM_DETAILS..=FLVM_CONTENT).contains(&m) {
                    g.view_mode = m;
                }
            }
            if let Some(f) = fflags {
                g.folder_flags = f;
            }
            if let Some(sz) = icon {
                g.image_size = sz;
            }
        } else if let Some(saved) = g.saved_snapshot.clone() {
            g.view_mode = saved.view_mode;
            g.image_size = saved.image_size;
            g.folder_flags = saved.folder_flags;
            g.group_by = saved.group_by;
            g.group_asc = saved.group_asc;
        }
    }
    vs_fire_change(obj, VSCE_RELOAD_ALL);
    S_OK
}

unsafe extern "win64" fn vs_reload_view_settings(p: *mut c_void) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    vs_reload_view_settings_inner(&obj)
}

unsafe extern "win64" fn vs_advise_settings_changed(
    p: *mut c_void,
    p_sink: *mut c_void,
    pdw_cookie: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    if let Err(hr) = write_u32_checked(pdw_cookie, 0) {
        return hr;
    }
    let sink = match GuardedComPtr::retain(p_sink, &[3]) {
        Ok(s) => Arc::new(s),
        Err(hr) => return hr,
    };
    let cookie = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.sinks.len() >= MAX_SINKS {
            drop(g);
            drop(sink);
            return E_OUTOFMEMORY;
        }
        let mut c = g.next_cookie;
        loop {
            if c != 0 && !g.sinks.iter().any(|(k, _)| *k == c) {
                break;
            }
            c = c.wrapping_add(1);
        }
        g.next_cookie = c.wrapping_add(1).max(1);
        g.sinks.push((c, sink));
        c
    };
    if let Err(hr) = write_u32_checked(pdw_cookie, cookie) {
        let removed = {
            let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            g.sinks
                .iter()
                .position(|(k, _)| *k == cookie)
                .map(|idx| g.sinks.remove(idx).1)
        };
        drop(removed);
        return hr;
    }
    S_OK
}

unsafe extern "win64" fn vs_unadvise_settings_changed(p: *mut c_void, dw_cookie: u32) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let removed = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        g.sinks
            .iter()
            .position(|(k, _)| *k == dw_cookie)
            .map(|idx| g.sinks.remove(idx).1)
    };
    if let Some(s) = removed {
        drop(s);
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn vs_begin_batch_change(p: *mut c_void) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    g.batch_depth = g.batch_depth.saturating_add(1);
    S_OK
}

unsafe extern "win64" fn vs_end_batch_change(p: *mut c_void) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let pending = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.batch_depth == 0 {
            return S_OK;
        }
        g.batch_depth -= 1;
        if g.batch_depth == 0 {
            let f = g.pending_change_flags;
            g.pending_change_flags = 0;
            f
        } else {
            0
        }
    };
    if pending != 0 {
        vs_fire_change(&obj, pending);
    }
    S_OK
}

unsafe extern "win64" fn vs_clear_all_group_states(p: *mut c_void) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    let had = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let non_empty = !g.group_states.is_empty();
        g.group_states.clear();
        non_empty
    };
    if had {
        vs_fire_change(&obj, VSCE_GROUPSTATE);
    }
    S_OK
}

unsafe extern "win64" fn vs_get_group_state(
    p: *mut c_void,
    p_item: *mut c_void,
    p_state: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    if p_item.is_null() {
        return E_INVALIDARG;
    }
    let st = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .group_states
        .get(&(p_item as usize))
        .copied()
        .unwrap_or(0);
    write_u32_checked(p_state, st).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_set_group_state(
    p: *mut c_void,
    p_item: *mut c_void,
    dw_mask: u32,
    dw_state: u32,
) -> HRESULT {
    let Some(obj) = pin_vs_vs(p) else {
        return E_POINTER;
    };
    if p_item.is_null() {
        return E_INVALIDARG;
    }
    let changed = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let key = p_item as usize;
        let cur = g.group_states.get(&key).copied().unwrap_or(0);
        let next = (cur & !dw_mask) | (dw_state & dw_mask);
        if next != cur {
            if !g.group_states.contains_key(&key) && g.group_states.len() >= MAX_GROUP_STATES {
                return E_OUTOFMEMORY;
            }
            g.group_states.insert(key, next);
            true
        } else {
            false
        }
    };
    if changed {
        vs_fire_change(&obj, VSCE_GROUPSTATE);
    }
    S_OK
}

// --- IColumnManager methods (slots 3..=7) ---

unsafe extern "win64" fn vs_cm_set_column_info(
    p: *mut c_void,
    pkey: *const PropertyKey,
    pci: *const CmColumnInfo,
) -> HRESULT {
    let Some(obj) = pin_vs_cm(p) else {
        return E_POINTER;
    };
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    if !is_accessible(pci as usize, size_of::<CmColumnInfo>(), false) {
        return E_POINTER;
    }
    let ci = pci.read_unaligned();
    // Retail `0x1805077C3`: cbSize must be 0xB8 (184), else E_UNEXPECTED.
    if ci.cb_size as usize != size_of::<CmColumnInfo>() {
        return E_UNEXPECTED;
    }
    vs_ensure_columns(&obj);
    let changed = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(col) = g.columns.iter_mut().find(|c| c.key == key) else {
            return E_FAIL;
        };
        let mut diff = false;
        if (ci.dw_mask & CM_MASK_WIDTH) != 0 && col.width != ci.u_width {
            col.width = ci.u_width;
            diff = true;
        }
        if (ci.dw_mask & CM_MASK_DEFAULTWIDTH) != 0 && col.default_width != ci.u_default_width {
            col.default_width = ci.u_default_width;
            diff = true;
        }
        if (ci.dw_mask & CM_MASK_IDEALWIDTH) != 0 && col.ideal_width != ci.u_ideal_width {
            col.ideal_width = ci.u_ideal_width;
            diff = true;
        }
        if (ci.dw_mask & CM_MASK_NAME) != 0 {
            let len = ci.wsz_name.iter().position(|&c| c == 0).unwrap_or(ci.wsz_name.len());
            let next_name = String::from_utf16_lossy(&ci.wsz_name[..len]);
            if col.name != next_name {
                col.name = next_name;
                diff = true;
            }
        }
        if (ci.dw_mask & CM_MASK_STATE) != 0 {
            let vis = (ci.dw_state & CM_STATE_VISIBLE) != 0;
            if col.visible != vis {
                col.visible = vis;
                diff = true;
            }
        }
        diff
    };
    if changed {
        vs_fire_change(&obj, VSCE_COLUMNS);
    }
    S_OK
}

unsafe extern "win64" fn vs_cm_get_column_info(
    p: *mut c_void,
    pkey: *const PropertyKey,
    pci: *mut CmColumnInfo,
) -> HRESULT {
    let Some(obj) = pin_vs_cm(p) else {
        return E_POINTER;
    };
    let Some(key) = read_pkey_checked(pkey) else {
        return E_POINTER;
    };
    if !is_accessible(pci as usize, size_of::<CmColumnInfo>(), true) {
        return E_POINTER;
    }
    let mut ci = pci.read_unaligned();
    // Retail `0x180506B3C`: cbSize must be 0xB8 (184), else E_UNEXPECTED.
    if ci.cb_size as usize != size_of::<CmColumnInfo>() {
        return E_UNEXPECTED;
    }
    vs_ensure_columns(&obj);
    let col = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        match g.columns.iter().find(|c| c.key == key) {
            Some(c) => c.clone(),
            None => return E_FAIL,
        }
    };
    if (ci.dw_mask & CM_MASK_WIDTH) != 0 {
        ci.u_width = col.width;
    }
    if (ci.dw_mask & CM_MASK_DEFAULTWIDTH) != 0 {
        ci.u_default_width = col.default_width;
    }
    if (ci.dw_mask & CM_MASK_IDEALWIDTH) != 0 {
        ci.u_ideal_width = col.ideal_width;
    }
    if (ci.dw_mask & CM_MASK_STATE) != 0 {
        ci.dw_state = if col.visible { CM_STATE_VISIBLE } else { 0 };
    }
    if (ci.dw_mask & CM_MASK_NAME) != 0 {
        ci.wsz_name = [0u16; 80];
        let wide: Vec<u16> = col.name.encode_utf16().take(79).collect();
        ci.wsz_name[..wide.len()].copy_from_slice(&wide);
    }
    if !is_accessible(pci as usize, size_of::<CmColumnInfo>(), true) {
        return E_POINTER;
    }
    pci.write_unaligned(ci);
    S_OK
}

unsafe extern "win64" fn vs_cm_get_column_count(
    p: *mut c_void,
    dw_flags: u32,
    pu_count: *mut u32,
) -> HRESULT {
    let Some(obj) = pin_vs_cm(p) else {
        return E_POINTER;
    };
    if let Err(hr) = write_u32_checked(pu_count, 0) {
        return hr;
    }
    if dw_flags != CM_ENUM_ALL && dw_flags != CM_ENUM_VISIBLE {
        return E_INVALIDARG;
    }
    vs_ensure_columns(&obj);
    let cnt = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        g.columns
            .iter()
            .filter(|c| dw_flags == CM_ENUM_ALL || c.visible)
            .count() as u32
    };
    write_u32_checked(pu_count, cnt).err().unwrap_or(S_OK)
}

unsafe extern "win64" fn vs_cm_get_columns(
    p: *mut c_void,
    dw_flags: u32,
    rg_keys: *mut PropertyKey,
    c_columns: u32,
) -> HRESULT {
    let Some(obj) = pin_vs_cm(p) else {
        return E_POINTER;
    };
    if dw_flags != CM_ENUM_ALL && dw_flags != CM_ENUM_VISIBLE {
        return E_INVALIDARG;
    }
    vs_ensure_columns(&obj);
    let keys: Vec<PropertyKey> = {
        let g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        g.columns
            .iter()
            .filter(|c| dw_flags == CM_ENUM_ALL || c.visible)
            .map(|c| c.key)
            .collect()
    };
    if c_columns as usize != keys.len() {
        return E_INVALIDARG;
    }
    if keys.is_empty() {
        return S_OK;
    }
    let Some(bytes) = keys.len().checked_mul(size_of::<PropertyKey>()) else {
        return E_OUTOFMEMORY;
    };
    if !is_accessible(rg_keys as usize, bytes, true) {
        return E_POINTER;
    }
    for (i, &k) in keys.iter().enumerate() {
        rg_keys.add(i).write_unaligned(k);
    }
    S_OK
}

unsafe extern "win64" fn vs_cm_set_columns(
    p: *mut c_void,
    rg_keys: *const PropertyKey,
    c_columns: u32,
) -> HRESULT {
    let Some(obj) = pin_vs_cm(p) else {
        return E_POINTER;
    };
    if c_columns as usize > MAX_COLUMNS {
        return E_INVALIDARG;
    }
    let mut new_keys = Vec::with_capacity(c_columns as usize);
    if c_columns > 0 {
        let Some(bytes) = (c_columns as usize).checked_mul(size_of::<PropertyKey>()) else {
            return E_OUTOFMEMORY;
        };
        if !is_accessible(rg_keys as usize, bytes, false) {
            return E_POINTER;
        }
        for i in 0..c_columns as usize {
            let k = rg_keys.add(i).read_unaligned();
            if k == PKEY_NULL {
                return E_INVALIDARG;
            }
            if !new_keys.contains(&k) {
                new_keys.push(k);
            }
        }
    }
    vs_ensure_columns(&obj);
    {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        for col in &mut g.columns {
            col.visible = false;
        }
        let mut reordered = Vec::with_capacity(g.columns.len() + new_keys.len());
        for &k in &new_keys {
            if let Some(pos) = g.columns.iter().position(|c| c.key == k) {
                let mut col = g.columns.remove(pos);
                col.visible = true;
                reordered.push(col);
            } else {
                reordered.push(ColumnEntry {
                    key: k,
                    name: String::new(),
                    visible: true,
                    width: 120,
                    default_width: 120,
                    ideal_width: 120,
                    lv_fmt: 0,
                    col_state: 0x11,
                });
            }
        }
        reordered.append(&mut g.columns);
        g.columns = reordered;
    }
    vs_fire_change(&obj, VSCE_COLUMNS);
    S_OK
}

// --- IObjectProvider & IPersistFolder methods ---

unsafe extern "win64" fn vs_query_object(
    p: *mut c_void,
    guid_obj: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(obj) = pin_vs_provider(p) else {
        return E_POINTER;
    };
    let Some(oid) = read_guid_checked(guid_obj) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if oid == OID_PROPERTY_INFO || oid == IID_IVIEW_SETTINGS {
        return vs_qi_base(obj.base_addr(), &iid, ppv);
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn vs_persist_get_class_id(p: *mut c_void, p_clsid: *mut Guid) -> HRESULT {
    if pin_vs_persist(p).is_none() {
        return E_POINTER;
    }
    if !p_clsid.is_null() && !is_accessible(p_clsid as usize, size_of::<Guid>(), true) {
        return E_POINTER;
    }
    // Retail `0x180638E60[3]` -> `0x180339440`: returns `E_NOTIMPL`.
    E_NOTIMPL
}

unsafe extern "win64" fn vs_persist_initialize(p: *mut c_void, pidl: *const u8) -> HRESULT {
    let Some(obj) = pin_vs_persist(p) else {
        return E_POINTER;
    };
    if pidl.is_null() || !is_accessible(pidl as usize, 2, false) {
        return E_POINTER;
    }

    // Copy and validate full absolute PIDL bytes BEFORE invoking SHBindToObject.
    let mut pidl_bytes = Vec::new();
    let mut off = 0usize;
    loop {
        let Some(seg_addr) = (pidl as usize).checked_add(off) else {
            return E_POINTER;
        };
        if off > 65_536 || !is_accessible(seg_addr, 2, false) {
            return E_POINTER;
        }
        let cb = (seg_addr as *const u16).read_unaligned() as usize;
        if cb == 0 {
            pidl_bytes.extend_from_slice(&[0, 0]);
            break;
        }
        if cb < 2 || off + cb > 65_536 || !is_accessible(seg_addr, cb, false) {
            return E_POINTER;
        }
        let slice = std::slice::from_raw_parts(seg_addr as *const u8, cb);
        pidl_bytes.extend_from_slice(slice);
        off += cb;
    }

    let mut sf2_raw: *mut c_void = null_mut();
    let hr = SHBindToObject(
        null_mut(),
        pidl_bytes.as_ptr(),
        null_mut(),
        std::ptr::from_ref(&IID_ISHELL_FOLDER2).cast::<u8>(),
        &mut sf2_raw,
    );
    if hr < 0 {
        return hr;
    }
    let sf2 = match GuardedComPtr::from_raw_checked(sf2_raw, &[16, 18, 19]) {
        Ok(g) => Arc::new(g),
        Err(hr) => return hr,
    };

    let old_psf = {
        let mut g = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        g._folder_pidl = Some(pidl_bytes);
        g.psf.replace(sf2)
    };
    drop(old_psf);

    vs_reload_view_settings_inner(&obj)
}

fn vs_vtbls() -> (*const usize, *const usize, *const usize, *const usize, *const usize) {
    static SITE: OnceLock<[usize; 5]> = OnceLock::new();
    static VS: OnceLock<[usize; 45]> = OnceLock::new();
    static CM: OnceLock<[usize; 8]> = OnceLock::new();
    static PROV: OnceLock<[usize; 4]> = OnceLock::new();
    static PERS: OnceLock<[usize; 5]> = OnceLock::new();

    let site = register_vtable_once(&SITE, || {
        [
            vs_site_qi as *const () as usize,
            vs_site_addref as *const () as usize,
            vs_site_release as *const () as usize,
            vs_set_site as *const () as usize,
            vs_get_site as *const () as usize,
        ]
    });
    let vs = register_vtable_once(&VS, || {
        [
            vs_vs_qi as *const () as usize,
            vs_vs_addref as *const () as usize,
            vs_vs_release as *const () as usize,
            vs_get_group_by_property as *const () as usize,
            vs_set_group_by_property as *const () as usize,
            vs_get_view_mode as *const () as usize,
            vs_get_logical_image_size as *const () as usize,
            vs_set_view_mode_and_image_size as *const () as usize,
            vs_get_folder_flags as *const () as usize,
            vs_set_folder_flags as *const () as usize,
            vs_get_sort_columns as *const () as usize,
            vs_set_sort_columns as *const () as usize,
            vs_set_group_subset_rows as *const () as usize,
            vs_get_group_subset_rows as *const () as usize,
            vs_set_view_window as *const () as usize,
            vs_get_columns as *const () as usize,
            vs_set_columns as *const () as usize,
            vs_get_column_display_name as *const () as usize,
            vs_get_column_lv_format as *const () as usize,
            vs_get_column_state_flags as *const () as usize,
            vs_get_physical_column_width as *const () as usize,
            vs_set_physical_column_width as *const () as usize,
            vs_get_physical_char_width as *const () as usize,
            vs_set_physical_char_width as *const () as usize,
            vs_get_physical_column_padding as *const () as usize,
            vs_set_physical_column_padding as *const () as usize,
            vs_map_column_to_key as *const () as usize,
            vs_map_key_to_column as *const () as usize,
            vs_map_private_key as *const () as usize,
            vs_set_window_theme as *const () as usize,
            vs_get_edit_property_control as *const () as usize,
            vs_get_draw_property_control as *const () as usize,
            vs_get_format_for_display_flags as *const () as usize,
            vs_get_result_shape as *const () as usize,
            vs_set_as_folder_type_default as *const () as usize,
            vs_reset_to_folder_type_default as *const () as usize,
            vs_save_view_settings as *const () as usize,
            vs_reload_view_settings as *const () as usize,
            vs_advise_settings_changed as *const () as usize,
            vs_unadvise_settings_changed as *const () as usize,
            vs_begin_batch_change as *const () as usize,
            vs_end_batch_change as *const () as usize,
            vs_clear_all_group_states as *const () as usize,
            vs_get_group_state as *const () as usize,
            vs_set_group_state as *const () as usize,
        ]
    });
    let cm = register_vtable_once(&CM, || {
        [
            vs_cm_qi as *const () as usize,
            vs_cm_addref as *const () as usize,
            vs_cm_release as *const () as usize,
            vs_cm_set_column_info as *const () as usize,
            vs_cm_get_column_info as *const () as usize,
            vs_cm_get_column_count as *const () as usize,
            vs_cm_get_columns as *const () as usize,
            vs_cm_set_columns as *const () as usize,
        ]
    });
    let prov = register_vtable_once(&PROV, || {
        [
            vs_prov_qi as *const () as usize,
            vs_prov_addref as *const () as usize,
            vs_prov_release as *const () as usize,
            vs_query_object as *const () as usize,
        ]
    });
    let pers = register_vtable_once(&PERS, || {
        [
            vs_pers_qi as *const () as usize,
            vs_pers_addref as *const () as usize,
            vs_pers_release as *const () as usize,
            vs_persist_get_class_id as *const () as usize,
            vs_persist_initialize as *const () as usize,
        ]
    });
    (site, vs, cm, prov, pers)
}

/// `HRESULT WINAPI CViewSettings_CreateInstance(IShellFolder2 *psf,
/// IShellFolderViewCB *psfvcb, IItemFilter *pif, REFIID riid, void **ppv)`
/// (Win11 `#143`, RVA `0x1D2200`).
pub unsafe extern "win64" fn CViewSettings_CreateInstance(
    psf: *mut c_void,
    psfvcb: *mut c_void,
    pif: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    // Reject unsupported IShellFolderViewCB and IItemFilter delegates honestly
    // rather than retaining them silently without dispatching callbacks.
    if !psfvcb.is_null() || !pif.is_null() {
        return E_NOTIMPL;
    }
    let Some(slot_index) = vs_slot_for_iid(&iid) else {
        return E_NOINTERFACE;
    };

    let retained_psf = if psf.is_null() {
        None
    } else {
        if let Err(hr) = interface::method(psf, 0) {
            return hr;
        }
        let mut sf2_raw: *mut c_void = null_mut();
        let hr = call_com_hr(
            psf,
            0,
            &[
                std::ptr::from_ref(&IID_ISHELL_FOLDER2) as u64,
                (&raw mut sf2_raw) as u64,
            ],
        );
        if hr < 0 {
            return hr;
        }
        if sf2_raw.is_null() {
            return E_NOINTERFACE;
        }
        match GuardedComPtr::from_raw_checked(sf2_raw, &[0, 1, 2, 16, 18, 19]) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => return hr,
        }
    };

    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        drop(retained_psf);
        return E_POINTER;
    }

    let (vtbl_site, vtbl_vs, vtbl_cm, vtbl_provider, vtbl_persist) = vs_vtbls();
    let header = Box::new(UnsafeCell::new([
        vtbl_site as usize,
        vtbl_vs as usize,
        vtbl_cm as usize,
        vtbl_provider as usize,
        vtbl_persist as usize,
    ]));
    let base_addr = header.get() as usize;
    let obj = Arc::new(ViewSettingsInner {
        header,
        state: Mutex::new(ViewSettingsState::new(retained_psf)),
    });
    let iface_ptr = obj.iface_ptr(slot_index);
    LIVE_VIEW_SETTINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(base_addr, (1, obj));
    ppv.write_unaligned(iface_ptr);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
    use crate::com::{
        com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot,
        com_call_slot_raw, com_release, ComObj,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::ole32::{CoInitializeEx, CoUninitialize, CreateItemMoniker};
    use crate::misc::shell32::{SHCreateItemFromParsingName, SHParseDisplayName};
    use std::mem::offset_of;
    use std::sync::atomic::{AtomicU32, Ordering};

    const KEY_READ_WRITE: u32 = 0x0002_001F;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const GUARD_STRIDE: usize = 0x4000;
    const IID_ISHELL_ITEM: Guid = guid("43826d1e-e718-42ee-bc55-a1e261c37bfe");

    static SERIAL_LOCK: Mutex<()> = Mutex::new(());

    struct GuardPages(*mut u8);
    impl GuardPages {
        unsafe fn new() -> Self {
            let base = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!base.is_null());
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(base.add(GUARD_STRIDE).cast(), GUARD_STRIDE, PAGE_NOACCESS, &mut old),
                TRUE
            );
            Self(base)
        }
        unsafe fn boundary(&self) -> *mut u8 {
            self.0.add(GUARD_STRIDE)
        }
    }
    impl Drop for GuardPages {
        fn drop(&mut self) {
            unsafe {
                let _ = VirtualFree(self.0.cast(), 0, MEM_RELEASE);
            }
        }
    }

    struct RegCleanup(HANDLE, Vec<u16>);
    impl RegCleanup {
        fn new(hive: HANDLE, sub: &str) -> Self {
            let w = to_wide_z(sub);
            unsafe {
                let _ = RegDeleteTreeW(hive, w.as_ptr());
            }
            Self(hive, w)
        }
    }
    impl Drop for RegCleanup {
        fn drop(&mut self) {
            unsafe {
                let _ = RegDeleteTreeW(self.0, self.1.as_ptr());
            }
        }
    }

    unsafe fn reg_write_sz(hive: HANDLE, sub: &str, name: Option<&str>, val: &str) {
        let sub_w = to_wide_z(sub);
        let mut hk: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                hive,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_READ_WRITE,
                null_mut(),
                &mut hk,
                null_mut()
            ),
            ERROR_SUCCESS
        );
        let _g = RegKeyGuard(hk);
        let name_w = name.map(to_wide_z);
        let val_w = to_wide_z(val);
        assert_eq!(
            RegSetValueExW(
                hk,
                name_w.as_ref().map_or(null(), |v| v.as_ptr()),
                0,
                REG_SZ,
                val_w.as_ptr().cast::<u8>(),
                (val_w.len() * 2) as u32
            ),
            ERROR_SUCCESS
        );
    }

    unsafe fn reg_write_dword(hive: HANDLE, sub: &str, name: &str, val: u32) {
        let sub_w = to_wide_z(sub);
        let mut hk: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                hive,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_READ_WRITE,
                null_mut(),
                &mut hk,
                null_mut()
            ),
            ERROR_SUCCESS
        );
        let _g = RegKeyGuard(hk);
        let name_w = to_wide_z(name);
        assert_eq!(
            RegSetValueExW(
                hk,
                name_w.as_ptr(),
                0,
                REG_DWORD,
                (&raw const val).cast::<u8>(),
                4
            ),
            ERROR_SUCCESS
        );
    }

    // --- Test outer IShellFolder2 for CRegFolder aggregation tests ---
    struct MockOuterFolder {
        expose_sf2: bool,
        outer_parse_calls: AtomicU32,
        outer_name_calls: AtomicU32,
        outer_attr_calls: AtomicU32,
    }

    unsafe extern "win64" fn mock_outer_qi(
        this: *mut ComObj<MockOuterFolder>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown
            || (ComObj::inner(this).expose_sf2
                && (iid == IID_ISHELL_FOLDER || iid == IID_ISHELL_FOLDER2))
        {
            ComObj::add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_outer_parse(
        this: *mut ComObj<MockOuterFolder>,
        _hwnd: *mut c_void,
        _pbc: *mut c_void,
        _name: LPWSTR,
        _eaten: *mut u32,
        ppidl: *mut *mut u8,
        _attr: *mut u32,
    ) -> HRESULT {
        ComObj::inner(this).outer_parse_calls.fetch_add(1, Ordering::Relaxed);
        let sample = [4u8, 0, 0x32, 0x01, 0, 0];
        ppidl.write_unaligned(ILClone(sample.as_ptr()));
        S_OK
    }

    unsafe extern "win64" fn mock_outer_enum(
        _this: *mut ComObj<MockOuterFolder>,
        _hwnd: *mut c_void,
        _flags: u32,
        ppenum: *mut *mut c_void,
    ) -> HRESULT {
        ppenum.write_unaligned(null_mut());
        S_FALSE
    }

    unsafe extern "win64" fn mock_outer_get_attrs(
        this: *mut ComObj<MockOuterFolder>,
        _cidl: u32,
        _apidl: *const *const u8,
        rgf: *mut u32,
    ) -> HRESULT {
        ComObj::inner(this).outer_attr_calls.fetch_add(1, Ordering::Relaxed);
        rgf.write_unaligned(rgf.read_unaligned() & 0x0000_0040);
        S_OK
    }

    unsafe extern "win64" fn mock_outer_get_name(
        this: *mut ComObj<MockOuterFolder>,
        _pidl: *const u8,
        _flags: u32,
        pstr: *mut c_void,
    ) -> HRESULT {
        ComObj::inner(this).outer_name_calls.fetch_add(1, Ordering::Relaxed);
        write_strret_wstr(pstr, "OuterChild")
    }

    unsafe extern "win64" fn mock_outer_notimpl() -> HRESULT {
        E_NOTIMPL
    }

    fn mock_outer_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 20]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_outer_qi as *const () as usize,
                com_add_ref::<MockOuterFolder> as *const () as usize,
                com_release::<MockOuterFolder> as *const () as usize,
                mock_outer_parse as *const () as usize,
                mock_outer_enum as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_get_attrs as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_get_name as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_notimpl as *const () as usize,
                mock_outer_notimpl as *const () as usize,
            ]
        })
    }

    #[test]
    fn reg_folder_aggregation_registry_and_guard_pages() {
        let _serial = SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let guard = GuardPages::new();
            let boundary = guard.boundary();

            // 1. Guard pages & strict retail aggregation contract.
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(CRegFolder_CreateInstance(null_mut(), &IID_IUnknown, null_mut()), E_POINTER);
            assert_eq!(
                CRegFolder_CreateInstance(null_mut(), &IID_IUnknown, boundary.sub(4).cast()),
                E_POINTER
            );
            assert_eq!(CRegFolder_CreateInstance(null_mut(), boundary.sub(8).cast(), &mut out), E_POINTER);
            assert!(out.is_null());
            // Null outer or non-IUnknown riid returns E_FAIL (`0x1802765C7`).
            assert_eq!(CRegFolder_CreateInstance(null_mut(), &IID_IUnknown, &mut out), E_FAIL);

            let outer_no_sf2 = ComObj::new(
                mock_outer_vtbl(),
                MockOuterFolder {
                    expose_sf2: false,
                    outer_parse_calls: AtomicU32::new(0),
                    outer_name_calls: AtomicU32::new(0),
                    outer_attr_calls: AtomicU32::new(0),
                },
            );
            // Outer lacks IShellFolder2 -> `_InitInstance` returns E_NOINTERFACE.
            assert_eq!(
                CRegFolder_CreateInstance(outer_no_sf2.cast(), &IID_IUnknown, &mut out),
                E_NOINTERFACE
            );
            assert_eq!(com_call_release(outer_no_sf2.cast()), 0);

            let outer = ComObj::new(
                mock_outer_vtbl(),
                MockOuterFolder {
                    expose_sf2: true,
                    outer_parse_calls: AtomicU32::new(0),
                    outer_name_calls: AtomicU32::new(0),
                    outer_attr_calls: AtomicU32::new(0),
                },
            );
            // Non-IUnknown riid with valid outer still returns E_FAIL.
            assert_eq!(
                CRegFolder_CreateInstance(outer.cast(), &IID_ISHELL_FOLDER2, &mut out),
                E_FAIL
            );

            // 2. Guest registry fixture + REQREGITEM initialization via CRegFolder_CreateAndInit.
            let ns_path = "Software\\PortFactoryTest\\Files124\\RegNS";
            let _c_ns = RegCleanup::new(HKCU, ns_path);
            let clsid_reg = guid("11223344-5566-7788-99aa-bbccddeeff01");
            let clsid_req = guid("22334455-6677-8899-aabb-ccddeeff0202");
            let reg_clsid_str = format_guid_braced_upper(&clsid_reg);
            let req_clsid_str = format_guid_braced_upper(&clsid_req);

            let ns_item = format!("{ns_path}\\{reg_clsid_str}");
            reg_write_sz(HKCU, &ns_item, None, "RegItemFromNS");
            let usr_clsid_key = format!("Software\\Classes\\CLSID\\{reg_clsid_str}");
            let _c_clsid = RegCleanup::new(HKCU, &usr_clsid_key);
            reg_write_sz(HKCU, &usr_clsid_key, None, "FriendlyRegFolderItem");
            let usr_sf_key = format!("{usr_clsid_key}\\ShellFolder");
            reg_write_dword(HKCU, &usr_sf_key, "Attributes", 0x2000_0044);

            let ns_w = to_wide_z(ns_path);
            let prefix_w = to_wide_z("::");
            let req_raw = ReqRegItemRaw {
                pclsid: &clsid_req,
                u_name_id: 0,
                _pad0: 0,
                psz_icon_file: null(),
                i_def_icon: 0,
                b_order: 0x30,
                _pad1: [0; 3],
                dw_attributes: 0x2000_0008,
                _pad2: 0,
                psz_policy: null(),
            };

            // Invalid dwFlags (3) rejected with E_INVALIDARG (`0x18012F842`).
            let mut rii = RegItemsInfo {
                psz_reg_path: ns_w.as_ptr(),
                pfn_create: null_mut(),
                b_flags: 0x1F,
                _pad0: [0; 3],
                i_order: 1,
                dw_sort_attrib: 0,
                i_req_items: 1,
                p_req_items: (&raw const req_raw).cast(),
                dw_flags: 3,
                _pad1: 0,
                psz_prefix: prefix_w.as_ptr(),
                cb_padding: 0,
                b_flags_legacy: 0,
                _pad2: [0; 3],
                p_required_delegates: null(),
                c_required_delegates: 0,
                _pad3: 0,
            };
            assert_eq!(
                CRegFolder_CreateAndInit(&rii, outer.cast(), &IID_IUnknown, &mut out),
                E_INVALIDARG
            );
            // Guard-straddling prii rejected with E_POINTER.
            assert_eq!(
                CRegFolder_CreateAndInit(boundary.sub(16).cast(), outer.cast(), &IID_IUnknown, &mut out),
                E_POINTER
            );

            // Positive creation with dwFlags = 1 and unaligned GUID/out pointer.
            rii.dw_flags = 1;
            let mut unaligned = [0u8; 64];
            unaligned[1..17].copy_from_slice(&IID_IUnknown.to_bytes());
            assert_eq!(
                CRegFolder_CreateAndInit(
                    &rii,
                    outer.cast(),
                    unaligned.as_ptr().add(1).cast::<Guid>(),
                    unaligned.as_mut_ptr().add(19).cast::<*mut c_void>()
                ),
                S_OK
            );
            let inner_unk = unaligned.as_ptr().add(19).cast::<*mut c_void>().read_unaligned();
            assert!(!inner_unk.is_null());

            // QI inner_unk for IShellFolder2 (increments outer refcount!).
            let mut sf2: *mut c_void = null_mut();
            assert_eq!(com_call_qi(inner_unk, &IID_ISHELL_FOLDER2, &mut sf2), S_OK);
            assert!(!sf2.is_null());

            // EnumObjects yields both req_item and reg_item IDLREGITEM PIDLs.
            let mut enum_id: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(sf2, 4, 0, SHCONTF_FOLDERS as u64, (&raw mut enum_id) as u64),
                S_OK
            );
            let mut pidls = [null_mut::<u8>(); 4];
            let mut fetched = 0u32;
            assert_eq!(
                com_call_slot(
                    enum_id,
                    3,
                    4,
                    pidls.as_mut_ptr() as u64,
                    (&raw mut fetched) as u64
                ),
                S_FALSE
            );
            assert_eq!(fetched, 2);
            // Verify IDLREGITEM binary layout (cb = 0x14, bFlags = 0x1F, CLSID at +4).
            assert_eq!(pidls[0].cast::<u16>().read_unaligned(), 0x14);
            assert_eq!(pidls[0].add(2).read_unaligned(), 0x1F);
            assert_eq!(pidls[0].add(3).read_unaligned(), 0x30);

            // GetDisplayNameOf for reg item reads HKCU\Software\Classes\CLSID\{...}.
            let mut sr = [0u8; STRRET_BYTES];
            assert_eq!(
                com_call_slot(sf2, 11, pidls[1] as u64, 0, sr.as_mut_ptr() as u64),
                S_OK
            );
            let wstr = sr.as_ptr().add(8).cast::<*mut u16>().read_unaligned();
            let got_name = String::from_utf16_lossy(&read_wide_z_checked(wstr, 256).unwrap());
            CoTaskMemFree(wstr.cast());
            assert_eq!(got_name, "FriendlyRegFolderItem");

            // GetDisplayNameOf(SHGDN_FORPARSING) returns ::{CLSID}.
            assert_eq!(
                com_call_slot(
                    sf2,
                    11,
                    pidls[0] as u64,
                    SHGDN_FORPARSING as u64,
                    sr.as_mut_ptr() as u64
                ),
                S_OK
            );
            let wstr2 = sr.as_ptr().add(8).cast::<*mut u16>().read_unaligned();
            let got_parse = String::from_utf16_lossy(&read_wide_z_checked(wstr2, 256).unwrap());
            CoTaskMemFree(wstr2.cast());
            assert_eq!(got_parse, format!("::{req_clsid_str}"));

            // GetAttributesOf reads ShellFolder\Attributes DWORD.
            let mut attrs = 0xFFFF_FFFFu32;
            let p1 = pidls[1] as *const u8;
            assert_eq!(
                com_call_slot(sf2, 9, 1, (&raw const p1) as u64, (&raw mut attrs) as u64),
                S_OK
            );
            assert_eq!(attrs, 0x2000_0044);

            // CompareIDs: equal -> 0, order 0x30 < 0x80 -> 0xFFFF.
            assert_eq!(com_call_slot(sf2, 7, 0, pidls[0] as u64, pidls[0] as u64), 0);
            assert_eq!(
                com_call_slot(sf2, 7, 0, pidls[0] as u64, pidls[1] as u64),
                0x0000_FFFF
            );

            // ParseDisplayName: reg item vs outer delegation.
            let mut parse_reg_w = to_wide_z(&format!("::{reg_clsid_str}"));
            let mut parsed: *mut u8 = null_mut();
            let mut eaten = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    sf2,
                    3,
                    &[
                        0,
                        0,
                        parse_reg_w.as_mut_ptr() as u64,
                        (&raw mut eaten) as u64,
                        (&raw mut parsed) as u64,
                        0,
                    ]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert!(!parsed.is_null());
            assert_eq!(com_call_slot(sf2, 7, 0, parsed as u64, pidls[1] as u64), 0);
            ILFree(parsed);

            let mut parse_plain_w = to_wide_z("regular_file.txt");
            let mut parsed_outer: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    sf2,
                    3,
                    &[
                        0,
                        0,
                        parse_plain_w.as_mut_ptr() as u64,
                        0,
                        (&raw mut parsed_outer) as u64,
                        0,
                    ]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(ComObj::inner(outer).outer_parse_calls.load(Ordering::Relaxed), 1);
            ILFree(parsed_outer);

            // Also verify CRegFolder_CreateInstance + IRegItemFolder::Initialize + FirstShotQI.
            let mut inner2: *mut c_void = null_mut();
            assert_eq!(
                CRegFolder_CreateInstance(outer.cast(), &IID_IUnknown, &mut inner2),
                S_OK
            );
            let mut reg_if: *mut c_void = null_mut();
            assert_eq!(com_call_qi(inner2, &IID_IREG_ITEM_FOLDER, &mut reg_if), S_OK);
            assert_eq!(com_call_slot(reg_if, 3, (&raw const rii) as u64, 0, 0), S_OK);
            let mut fsqi_sf: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    reg_if,
                    4,
                    std::ptr::from_ref(&IID_ISHELL_FOLDER) as u64,
                    (&raw mut fsqi_sf) as u64,
                    0
                ),
                S_OK
            );
            assert!(!fsqi_sf.is_null());
            assert_eq!(com_call_release(fsqi_sf), 3);
            assert_eq!(com_call_release(reg_if), 2);
            assert_eq!(com_call_release(inner2), 0);

            for i in 0..fetched as usize {
                ILFree(pidls[i]);
            }
            assert_eq!(com_call_release(enum_id), 0);
            // Releasing sf2 decrements outer refcount back to 1.
            assert_eq!(com_call_release(sf2), 1);
            // Releasing inner_unk destroys CRegFolder.
            assert_eq!(com_call_release(inner_unk), 0);
            assert_eq!(com_call_release(outer.cast()), 0);
        }
    }

    // --- Reentrant EventSink + PropertyBag for CViewSettings tests ---
    struct TestViewSink {
        vs_ptr: *mut c_void,
        calls: AtomicU32,
        last_flags: AtomicU32,
        reentered_mode: AtomicU32,
        dropped: Arc<AtomicU32>,
    }

    unsafe extern "win64" fn test_sink_qi(
        this: *mut ComObj<TestViewSink>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IVIEW_SETTINGS_EVENT_SINK {
            ComObj::add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn test_sink_release(this: *mut ComObj<TestViewSink>) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            let b = Box::from_raw(this);
            b.inner.dropped.fetch_add(1, Ordering::AcqRel);
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn test_sink_on_change(
        this: *mut ComObj<TestViewSink>,
        flags: u32,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.calls.fetch_add(1, Ordering::Relaxed);
        inner.last_flags.store(flags, Ordering::Relaxed);
        // Reenter CViewSettings::GetViewMode inside the callback (proves lock was dropped!).
        let mut mode: i32 = -1;
        if com_call_slot(inner.vs_ptr, 5, (&raw mut mode) as u64, 0, 0) == S_OK {
            inner.reentered_mode.store(mode as u32, Ordering::Relaxed);
        }
        S_OK
    }

    struct TestPropBag {
        map: Mutex<HashMap<String, u32>>,
    }

    unsafe extern "win64" fn test_bag_qi(
        this: *mut ComObj<TestPropBag>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IPROPERTY_BAG {
            ComObj::add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn test_bag_read(
        this: *mut ComObj<TestPropBag>,
        name: LPCWSTR,
        var: *mut VariantRaw,
        _err: *mut c_void,
    ) -> HRESULT {
        let Ok(u) = read_wide_z_checked(name, 128) else {
            return E_POINTER;
        };
        let key = String::from_utf16_lossy(&u);
        let g = ComObj::inner(this).map.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&val) = g.get(&key) else {
            return E_INVALIDARG;
        };
        var.write_unaligned(VariantRaw {
            vt: VT_UI4,
            res1: 0,
            res2: 0,
            res3: 0,
            val0: val as u64,
            val1: 0,
        });
        S_OK
    }

    unsafe extern "win64" fn test_bag_write(
        this: *mut ComObj<TestPropBag>,
        name: LPCWSTR,
        var: *const VariantRaw,
    ) -> HRESULT {
        let Ok(u) = read_wide_z_checked(name, 128) else {
            return E_POINTER;
        };
        let key = String::from_utf16_lossy(&u);
        let v = var.read_unaligned();
        ComObj::inner(this)
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, v.val0 as u32);
        S_OK
    }

    #[test]
    fn view_settings_lifecycle_columns_events_bag_and_guards() {
        let _serial = SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let guard = GuardPages::new();
            let boundary = guard.boundary();

            let mut vs: *mut c_void = null_mut();
            assert_eq!(
                CViewSettings_CreateInstance(null_mut(), null_mut(), null_mut(), &IID_IVIEW_SETTINGS, null_mut()),
                E_POINTER
            );
            assert_eq!(
                CViewSettings_CreateInstance(
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &IID_IVIEW_SETTINGS,
                    boundary.sub(4).cast()
                ),
                E_POINTER
            );
            assert_eq!(
                CViewSettings_CreateInstance(
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    boundary.sub(8).cast(),
                    &mut vs
                ),
                E_POINTER
            );
            assert_eq!(
                CViewSettings_CreateInstance(null_mut(), null_mut(), null_mut(), &IID_IVIEW_SETTINGS, &mut vs),
                S_OK
            );
            assert!(!vs.is_null());

            // QI all retail QITAB interfaces.
            let mut cm: *mut c_void = null_mut();
            let mut site: *mut c_void = null_mut();
            let mut prov: *mut c_void = null_mut();
            let mut pers: *mut c_void = null_mut();
            assert_eq!(com_call_qi(vs, &IID_ICOLUMN_MANAGER, &mut cm), S_OK);
            assert_eq!(com_call_qi(vs, &IID_IOBJECT_WITH_SITE, &mut site), S_OK);
            assert_eq!(com_call_qi(vs, &IID_IOBJECT_PROVIDER, &mut prov), S_OK);
            assert_eq!(com_call_qi(vs, &IID_IPERSIST_FOLDER, &mut pers), S_OK);

            // IPersist::GetClassID returns E_NOTIMPL (`0x180638E60[3]`).
            let mut clsid = Guid::default();
            assert_eq!(com_call_slot(pers, 3, (&raw mut clsid) as u64, 0, 0), E_NOTIMPL);

            // Advise reentrant sink + batching.
            static SINK_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
            let sink_vtbl = register_vtable_once(&SINK_VTBL, || {
                [
                    test_sink_qi as *const () as usize,
                    com_add_ref::<TestViewSink> as *const () as usize,
                    test_sink_release as *const () as usize,
                    test_sink_on_change as *const () as usize,
                ]
            });
            let dropped = Arc::new(AtomicU32::new(0));
            let sink = ComObj::new(
                sink_vtbl,
                TestViewSink {
                    vs_ptr: vs,
                    calls: AtomicU32::new(0),
                    last_flags: AtomicU32::new(0),
                    reentered_mode: AtomicU32::new(0),
                    dropped: Arc::clone(&dropped),
                },
            );
            let mut cookie = 0u32;
            assert_eq!(
                com_call_slot(vs, 38, sink as u64, (&raw mut cookie) as u64, 0),
                S_OK
            );
            assert_ne!(cookie, 0);

            assert_eq!(com_call_slot(vs, 40, 0, 0, 0), S_OK); // BeginBatchChange
            assert_eq!(com_call_slot(vs, 7, FLVM_ICONS as u64, 64, 0), S_OK);
            assert_eq!(com_call_slot(vs, 9, 0x0003, 0x0001, 0), S_OK); // SetFolderFlags
            assert_eq!(ComObj::inner(sink).calls.load(Ordering::Relaxed), 0);
            assert_eq!(com_call_slot(vs, 41, 0, 0, 0), S_OK); // EndBatchChange
            assert_eq!(ComObj::inner(sink).calls.load(Ordering::Relaxed), 1);
            assert_eq!(
                ComObj::inner(sink).last_flags.load(Ordering::Relaxed),
                VSCE_VIEWMODE | VSCE_ICONSIZE | VSCE_FOLDERFLAGS
            );
            assert_eq!(
                ComObj::inner(sink).reentered_mode.load(Ordering::Relaxed),
                FLVM_ICONS as u32
            );

            // IColumnManager: cbSize validation (`E_UNEXPECTED`), GetColumnCount, Get/SetColumnInfo.
            let mut bad_ci = CmColumnInfo {
                cb_size: 4,
                dw_mask: CM_MASK_WIDTH,
                dw_state: 0,
                u_width: 0,
                u_default_width: 0,
                u_ideal_width: 0,
                wsz_name: [0; 80],
            };
            assert_eq!(
                com_call_slot(
                    cm,
                    4,
                    std::ptr::from_ref(&PKEY_ITEM_NAME_DISPLAY) as u64,
                    (&raw mut bad_ci) as u64,
                    0
                ),
                E_UNEXPECTED
            );
            let mut col_cnt = 0u32;
            assert_eq!(
                com_call_slot(cm, 5, CM_ENUM_VISIBLE as u64, (&raw mut col_cnt) as u64, 0),
                S_OK
            );
            assert_eq!(col_cnt, 4);

            let mut ci = CmColumnInfo {
                cb_size: size_of::<CmColumnInfo>() as u32,
                dw_mask: CM_MASK_WIDTH | CM_MASK_NAME | CM_MASK_STATE,
                dw_state: 0,
                u_width: 0,
                u_default_width: 0,
                u_ideal_width: 0,
                wsz_name: [0; 80],
            };
            assert_eq!(
                com_call_slot(
                    cm,
                    4,
                    std::ptr::from_ref(&PKEY_ITEM_NAME_DISPLAY) as u64,
                    (&raw mut ci) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(ci.u_width, 240);
            assert_eq!(ci.dw_state, CM_STATE_VISIBLE);

            // SaveViewSettings / ReloadViewSettings round-trip through site IPropertyBag.
            static BAG_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let bag_vtbl = register_vtable_once(&BAG_VTBL, || {
                [
                    test_bag_qi as *const () as usize,
                    com_add_ref::<TestPropBag> as *const () as usize,
                    com_release::<TestPropBag> as *const () as usize,
                    test_bag_read as *const () as usize,
                    test_bag_write as *const () as usize,
                ]
            });
            let bag = ComObj::new(
                bag_vtbl,
                TestPropBag {
                    map: Mutex::new(HashMap::new()),
                },
            );
            assert_eq!(com_call_slot(site, 3, bag as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(vs, 36, 0, 0, 0), S_OK); // SaveViewSettings
            assert_eq!(com_call_slot(vs, 7, FLVM_LIST as u64, 24, 0), S_OK);
            assert_eq!(com_call_slot(vs, 37, 0, 0, 0), S_OK); // ReloadViewSettings
            let mut mode = 0i32;
            let mut size = 0u32;
            assert_eq!(com_call_slot(vs, 5, (&raw mut mode) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(vs, 6, (&raw mut size) as u64, 0, 0), S_OK);
            assert_eq!(mode, FLVM_ICONS);
            assert_eq!(size, 64);

            // GetSortColumns returns live ISortColumnArray.
            let mut sca: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    vs,
                    10,
                    std::ptr::from_ref(&IID_ISORT_COLUMN_ARRAY) as u64,
                    (&raw mut sca) as u64,
                    0
                ),
                S_OK
            );
            assert!(!sca.is_null());
            let mut sc_count = 0u32;
            assert_eq!(com_call_slot(sca, 3, (&raw mut sc_count) as u64, 0, 0), S_OK);
            assert_eq!(sc_count, 1);
            assert_eq!(com_call_release(sca), 1);

            // IPersistFolder::Initialize with a real VFS directory PIDL.
            let vs_dir = String::from(r"C:\Temp\ws_files124_vs");
            let _vs_mount = crate::path::tests::temp_mount(&vs_dir);
            let mut dir_pidl: *mut u8 = null_mut();
            assert_eq!(
                SHParseDisplayName(
                    to_wide_z(&vs_dir).as_ptr(),
                    null_mut(),
                    &mut dir_pidl,
                    0,
                    null_mut()
                ),
                S_OK
            );
            assert!(!dir_pidl.is_null());
            assert_eq!(com_call_slot(pers, 4, dir_pidl as u64, 0, 0), S_OK);
            ILFree(dir_pidl);

            // IViewSettings::GetColumns + MapColumnToKey / MapKeyToColumn + IObjectProvider::QueryObject.
            let mut ks: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    vs,
                    15,
                    1,
                    std::ptr::from_ref(&IID_IPROPERTY_KEY_STORE) as u64,
                    (&raw mut ks) as u64
                ),
                S_OK
            );
            let mut ks_cnt = 0i32;
            assert_eq!(com_call_slot(ks, 3, (&raw mut ks_cnt) as u64, 0, 0), S_OK);
            assert!(ks_cnt >= 1);
            assert_eq!(com_call_release(ks), 0);

            let mut prov_vs: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    prov,
                    3,
                    std::ptr::from_ref(&OID_PROPERTY_INFO) as u64,
                    std::ptr::from_ref(&IID_IVIEW_SETTINGS) as u64,
                    (&raw mut prov_vs) as u64
                ),
                S_OK
            );
            assert_eq!(com_call_release(prov_vs), 5);

            // Unadvise + ownership cleanup.
            assert_eq!(com_call_slot(vs, 39, cookie as u64, 0, 0), S_OK);
            assert_eq!(com_call_release(sink.cast()), 0);
            assert_eq!(dropped.load(Ordering::Acquire), 1);
            assert_eq!(com_call_release(bag.cast()), 1);
            assert_eq!(com_call_release(pers), 4);
            assert_eq!(com_call_release(prov), 3);
            assert_eq!(com_call_release(site), 2);
            assert_eq!(com_call_release(cm), 1);
            assert_eq!(com_call_release(vs), 0);
        }
    }

    // --- Mock IFileIsInUse and IOleObject+IOleWindow for GetInfoForFileInUse tests ---
    struct DirectFileInUse {
        app_name: String,
    }

    unsafe extern "win64" fn direct_fiu_qi(
        this: *mut ComObj<DirectFileInUse>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IFILE_IS_IN_USE {
            ComObj::add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn direct_fiu_get_app_name(
        this: *mut ComObj<DirectFileInUse>,
        out: *mut LPWSTR,
    ) -> HRESULT {
        let wide = to_wide_z(&ComObj::inner(this).app_name);
        SHStrDupW(wide.as_ptr(), out)
    }

    unsafe extern "win64" fn direct_fiu_get_usage(_this: *mut c_void, pfut: *mut u32) -> HRESULT {
        pfut.write_unaligned(1); // FUT_EDITING
        S_OK
    }

    unsafe extern "win64" fn direct_fiu_get_caps(_this: *mut c_void, pcaps: *mut u32) -> HRESULT {
        pcaps.write_unaligned(3); // OF_CAP_CANSWITCHTO | OF_CAP_CANCLOSE
        S_OK
    }

    unsafe extern "win64" fn direct_fiu_get_hwnd(
        _this: *mut c_void,
        phwnd: *mut *mut c_void,
    ) -> HRESULT {
        phwnd.write_unaligned(0x1234usize as *mut c_void);
        S_OK
    }

    unsafe extern "win64" fn direct_fiu_close(_this: *mut c_void) -> HRESULT {
        S_OK
    }

    #[repr(C)]
    struct MockOleObject {
        vtbl_ole: *const usize,
        vtbl_win: *const usize,
        refs: AtomicU32,
        clsid: Guid,
        hwnd: usize,
    }

    unsafe extern "win64" fn mock_ole_qi(
        p: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let base = p.cast::<MockOleObject>();
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IOLE_OBJECT {
            (*base).refs.fetch_add(1, Ordering::Relaxed);
            ppv.write_unaligned((&raw mut (*base).vtbl_ole).cast());
            return S_OK;
        }
        if iid == IID_IOLE_WINDOW {
            (*base).refs.fetch_add(1, Ordering::Relaxed);
            ppv.write_unaligned((&raw mut (*base).vtbl_win).cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_ole_addref(p: *mut c_void) -> u32 {
        (*p.cast::<MockOleObject>()).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_ole_release(p: *mut c_void) -> u32 {
        let base = p.cast::<MockOleObject>();
        let prev = (*base).refs.fetch_sub(1, Ordering::Release);
        if prev <= 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(base));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn mock_win_qi(
        p: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let base = p.cast::<u8>().sub(offset_of!(MockOleObject, vtbl_win)).cast();
        mock_ole_qi(base, riid, ppv)
    }
    unsafe extern "win64" fn mock_win_addref(p: *mut c_void) -> u32 {
        let base = p.cast::<u8>().sub(offset_of!(MockOleObject, vtbl_win)).cast();
        mock_ole_addref(base)
    }
    unsafe extern "win64" fn mock_win_release(p: *mut c_void) -> u32 {
        let base = p.cast::<u8>().sub(offset_of!(MockOleObject, vtbl_win)).cast();
        mock_ole_release(base)
    }
    unsafe extern "win64" fn mock_win_get_window(p: *mut c_void, phwnd: *mut *mut c_void) -> HRESULT {
        let base = p.cast::<u8>().sub(offset_of!(MockOleObject, vtbl_win)).cast::<MockOleObject>();
        phwnd.write_unaligned((*base).hwnd as *mut c_void);
        S_OK
    }

    unsafe extern "win64" fn mock_ole_get_user_clsid(p: *mut c_void, pclsid: *mut Guid) -> HRESULT {
        pclsid.write_unaligned((*p.cast::<MockOleObject>()).clsid);
        S_OK
    }

    unsafe extern "win64" fn mock_ole_notimpl() -> HRESULT {
        E_NOTIMPL
    }

    #[test]
    fn get_info_for_file_in_use_rot_direct_wrapper_rm_and_guards() {
        let _serial = SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _ = CoInitializeEx(null_mut(), 0);
            let guard = GuardPages::new();
            let boundary = guard.boundary();

            // 1. Null and guard-page checks.
            let mut fiu: *mut c_void = null_mut();
            assert_eq!(GetInfoForFileInUse(null_mut(), null_mut()), E_POINTER);
            assert_eq!(GetInfoForFileInUse(null_mut(), boundary.sub(4).cast()), E_POINTER);
            assert_eq!(GetInfoForFileInUse(null_mut(), &mut fiu), E_INVALIDARG);
            assert_eq!(GetInfoForFileInUse(0x1234usize as *mut c_void, &mut fiu), E_POINTER);

            // Create isolated VFS file + IShellItem.
            let win_dir = String::from(r"C:\Temp\ws_files124_inuse");
            let mount = crate::path::tests::temp_mount(&win_dir);
            let win_path = format!(r"{win_dir}\doc.txt");
            let host_path = mount.root.join("doc.txt");
            std::fs::write(&host_path, b"files124-in-use").unwrap();

            let path_w = to_wide_z(&win_path);
            let mut psi: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    path_w.as_ptr(),
                    null_mut(),
                    std::ptr::from_ref(&IID_ISHELL_ITEM).cast::<u8>(),
                    &mut psi
                ),
                S_OK
            );
            assert!(!psi.is_null());

            // 2. Direct ROT IFileIsInUse path (ROTFLAGS_REGISTRATIONKEEPSALIVE = 1).
            let mut rot: *mut c_void = null_mut();
            assert_eq!(GetRunningObjectTable(0, &mut rot), S_OK);
            let mut mk: *mut c_void = null_mut();
            assert_eq!(CreateFileMoniker(path_w.as_ptr(), &mut mk), S_OK);

            static DIRECT_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
            let direct_vtbl = register_vtable_once(&DIRECT_VTBL, || {
                [
                    direct_fiu_qi as *const () as usize,
                    com_add_ref::<DirectFileInUse> as *const () as usize,
                    com_release::<DirectFileInUse> as *const () as usize,
                    direct_fiu_get_app_name as *const () as usize,
                    direct_fiu_get_usage as *const () as usize,
                    direct_fiu_get_caps as *const () as usize,
                    direct_fiu_get_hwnd as *const () as usize,
                    direct_fiu_close as *const () as usize,
                ]
            });
            let direct = ComObj::new(
                direct_vtbl,
                DirectFileInUse {
                    app_name: "DirectEditor".to_string(),
                },
            );
            let mut cookie1 = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    rot,
                    3,
                    &[1, direct as u64, mk as u64, (&raw mut cookie1) as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );

            assert_eq!(GetInfoForFileInUse(psi, &mut fiu), S_OK);
            assert!(!fiu.is_null());
            let mut name_ptr: LPWSTR = null_mut();
            assert_eq!(com_call_slot(fiu, 3, (&raw mut name_ptr) as u64, 0, 0), S_OK);
            let got = String::from_utf16_lossy(&read_wide_z_checked(name_ptr, 128).unwrap());
            CoTaskMemFree(name_ptr.cast());
            assert_eq!(got, "DirectEditor");
            assert_eq!(com_call_release(fiu), 2);
            assert_eq!(com_call_slot(rot, 4, cookie1 as u64, 0, 0), S_OK);
            assert_eq!(com_call_release(direct.cast()), 0);

            // 3. ROT IOleObject -> CFileInUseWrapper path (with ProgID + FriendlyAppName in registry).
            let ole_clsid = guid("33445566-7788-99aa-bbcc-ddeeff001240");
            let clsid_str = format_guid_braced_upper(&ole_clsid);
            let clsid_reg = format!("Software\\Classes\\CLSID\\{clsid_str}");
            let progid_reg = "Software\\Classes\\PortFactoryFiles124.Doc";
            let app_reg = "Software\\Classes\\Applications\\files124host.exe";
            // IQueryAssociations resolves the executable before looking up its friendly name.
            std::fs::write(mount.root.join("files124host.exe"), b"MZ").unwrap();
            let _c1 = RegCleanup::new(HKCU, &clsid_reg);
            let _c2 = RegCleanup::new(HKCU, progid_reg);
            let _c3 = RegCleanup::new(HKCU, app_reg);
            reg_write_sz(HKCU, &format!("{clsid_reg}\\ProgID"), None, "PortFactoryFiles124.Doc");
            reg_write_sz(
                HKCU,
                &format!("{progid_reg}\\shell\\open\\command"),
                None,
                &format!("\"{win_dir}\\files124host.exe\" \"%1\""),
            );
            reg_write_sz(HKCU, app_reg, Some("FriendlyAppName"), "Files124 Friendly Editor");

            static OLE_VTBL: OnceLock<[usize; 16]> = OnceLock::new();
            let ole_vtbl = register_vtable_once(&OLE_VTBL, || {
                [
                    mock_ole_qi as *const () as usize,
                    mock_ole_addref as *const () as usize,
                    mock_ole_release as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_notimpl as *const () as usize,
                    mock_ole_get_user_clsid as *const () as usize,
                ]
            });
            static WIN_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
            let win_vtbl = register_vtable_once(&WIN_VTBL, || {
                [
                    mock_win_qi as *const () as usize,
                    mock_win_addref as *const () as usize,
                    mock_win_release as *const () as usize,
                    mock_win_get_window as *const () as usize,
                ]
            });
            let ole = Box::into_raw(Box::new(MockOleObject {
                vtbl_ole: ole_vtbl,
                vtbl_win: win_vtbl,
                refs: AtomicU32::new(1),
                clsid: ole_clsid,
                hwnd: 0x5678,
            }));
            let mut cookie2 = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    rot,
                    3,
                    &[1, ole as u64, mk as u64, (&raw mut cookie2) as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );

            let mut wrapped: *mut c_void = null_mut();
            assert_eq!(GetInfoForFileInUse(psi, &mut wrapped), S_OK);
            assert!(!wrapped.is_null());
            let mut app_name: LPWSTR = null_mut();
            assert_eq!(com_call_slot(wrapped, 3, (&raw mut app_name) as u64, 0, 0), S_OK);
            let app_str = String::from_utf16_lossy(&read_wide_z_checked(app_name, 128).unwrap());
            CoTaskMemFree(app_name.cast());
            assert_eq!(app_str, "Files124 Friendly Editor");

            let mut usage = 0u32;
            let mut caps = 0u32;
            let mut hwnd: *mut c_void = null_mut();
            assert_eq!(com_call_slot(wrapped, 4, (&raw mut usage) as u64, 0, 0), S_OK);
            assert_eq!(usage, FUT_GENERIC);
            assert_eq!(com_call_slot(wrapped, 5, (&raw mut caps) as u64, 0, 0), S_OK);
            assert_eq!(caps, OF_CAP_CANSWITCHTO);
            assert_eq!(com_call_slot(wrapped, 6, (&raw mut hwnd) as u64, 0, 0), S_OK);
            assert_eq!(hwnd as usize, 0x5678);
            assert_eq!(com_call_slot(wrapped, 7, 0, 0, 0), E_UNEXPECTED);
            assert_eq!(com_call_release(wrapped), 0);
            assert_eq!(com_call_slot(rot, 4, cookie2 as u64, 0, 0), S_OK);
            assert_eq!(com_call_release(ole.cast()), 0);

            // 4. Restart Manager fallback path when file is not in ROT.
            let mut rm_fiu: *mut c_void = null_mut();
            assert_eq!(GetInfoForFileInUse(psi, &mut rm_fiu), S_OK);
            assert!(!rm_fiu.is_null());
            let mut rm_app: LPWSTR = 0x1234usize as LPWSTR;
            assert_eq!(com_call_slot(rm_fiu, 3, (&raw mut rm_app) as u64, 0, 0), E_FAIL);
            assert!(rm_app.is_null());
            let mut rm_usage = 0u32;
            let mut rm_caps = 99u32;
            assert_eq!(com_call_slot(rm_fiu, 4, (&raw mut rm_usage) as u64, 0, 0), S_OK);
            assert_eq!(rm_usage, FUT_GENERIC);
            assert_eq!(com_call_slot(rm_fiu, 5, (&raw mut rm_caps) as u64, 0, 0), S_OK);
            assert_eq!(rm_caps, 0);
            assert_eq!(com_call_slot(rm_fiu, 6, (&raw mut hwnd) as u64, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(rm_fiu, 7, 0, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_release(rm_fiu), 0);

            assert_eq!(com_call_release(mk), 0);
            // GetRunningObjectTable returns the process singleton.
            assert_eq!(com_call_release(rot), 1);
            assert_eq!(com_call_release(psi), 0);
            let _ = std::fs::remove_file(&host_path);
            CoUninitialize();
        }
    }

    #[test]
    fn forged_headers_and_retired_objects_rejected() {
        let _serial = SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. CRegFolder + CRegFolderEnum forged headers (aligned & unaligned),
            //    cross-interface confusion, tiny address, and post-release retirement.
            let outer = ComObj::new(
                mock_outer_vtbl(),
                MockOuterFolder {
                    expose_sf2: true,
                    outer_parse_calls: AtomicU32::new(0),
                    outer_name_calls: AtomicU32::new(0),
                    outer_attr_calls: AtomicU32::new(0),
                },
            );
            let mut inner_unk: *mut c_void = null_mut();
            assert_eq!(
                CRegFolder_CreateInstance(outer.cast(), &IID_IUnknown, &mut inner_unk),
                S_OK
            );
            let mut sf2: *mut c_void = null_mut();
            let mut reg_if: *mut c_void = null_mut();
            let mut icon_if: *mut c_void = null_mut();
            let mut backref_if: *mut c_void = null_mut();
            assert_eq!(com_call_qi(inner_unk, &IID_ISHELL_FOLDER2, &mut sf2), S_OK);
            assert_eq!(com_call_qi(inner_unk, &IID_IREG_ITEM_FOLDER, &mut reg_if), S_OK);
            assert_eq!(com_call_qi(inner_unk, &IID_ISHELL_ICON, &mut icon_if), S_OK);
            assert_eq!(
                com_call_qi(inner_unk, &IID_IOBJECT_WITH_BACK_REFERENCES, &mut backref_if),
                S_OK
            );

            // Copy the 5-vtable header into a forged stack buffer (both aligned and +1 unaligned).
            let mut forged_rf = [0u8; 64];
            for off in [0usize, 1usize] {
                forged_rf.fill(0);
                std::ptr::copy_nonoverlapping(
                    inner_unk.cast::<u8>(),
                    forged_rf.as_mut_ptr().add(off),
                    5 * size_of::<usize>(),
                );
                let f_inner = forged_rf.as_mut_ptr().add(off).cast::<c_void>();
                let f_sf2 = forged_rf.as_mut_ptr().add(off + size_of::<usize>()).cast::<c_void>();
                let f_reg = forged_rf.as_mut_ptr().add(off + 2 * size_of::<usize>()).cast::<c_void>();
                let f_icon = forged_rf.as_mut_ptr().add(off + 3 * size_of::<usize>()).cast::<c_void>();
                let f_back = forged_rf.as_mut_ptr().add(off + 4 * size_of::<usize>()).cast::<c_void>();

                let mut tmp: *mut c_void = null_mut();
                assert_eq!(com_call_add_ref(f_inner), 0);
                assert_eq!(com_call_release(f_inner), 0);
                assert_eq!(com_call_qi(f_inner, &IID_IUnknown, &mut tmp), E_POINTER);
                assert_eq!(com_call_qi(f_sf2, &IID_ISHELL_FOLDER2, &mut tmp), E_POINTER);
                assert_eq!(com_call_add_ref(f_sf2), 0);
                assert_eq!(com_call_release(f_sf2), 0);
                assert_eq!(com_call_slot(f_reg, 3, 0, 0, 0), E_POINTER);
                let mut idx = 0i32;
                assert_eq!(com_call_slot(f_icon, 3, 0, 0, (&raw mut idx) as u64), E_POINTER);
                assert_eq!(com_call_slot(f_back, 3, 0, 0, 0), E_POINTER);
            }

            // Tiny non-null pointer must never underflow base offset subtraction.
            assert_eq!(rf_sf2_addref(4usize as *mut c_void), 0);
            assert_eq!(rf_sf2_release(4usize as *mut c_void), 0);
            assert_eq!(rf_remove_back_references(4usize as *mut c_void), E_POINTER);
            // Cross-interface confusion: passing inner_unk to sf2 method fails cleanly.
            let mut dummy_enum: *mut c_void = null_mut();
            assert_eq!(rf_enum_objects(inner_unk, null_mut(), SHCONTF_FOLDERS, &mut dummy_enum), E_POINTER);

            // Release real CRegFolder and verify retired pointers are rejected.
            assert_eq!(com_call_release(backref_if), 4);
            assert_eq!(com_call_release(icon_if), 3);
            assert_eq!(com_call_release(reg_if), 2);
            assert_eq!(com_call_release(sf2), 1);
            assert_eq!(com_call_release(inner_unk), 0);
            assert_eq!(rf_inner_addref(inner_unk), 0);
            assert_eq!(rf_inner_release(inner_unk), 0);
            assert_eq!(rf_remove_back_references(backref_if), E_POINTER);
            assert_eq!(com_call_release(outer.cast()), 0);

            // 2. CViewSettings + LocalKeyStore forged headers and retirement.
            let mut vs: *mut c_void = null_mut();
            assert_eq!(
                CViewSettings_CreateInstance(null_mut(), null_mut(), null_mut(), &IID_IVIEW_SETTINGS, &mut vs),
                S_OK
            );
            let mut site: *mut c_void = null_mut();
            let mut cm: *mut c_void = null_mut();
            let mut prov: *mut c_void = null_mut();
            let mut pers: *mut c_void = null_mut();
            assert_eq!(com_call_qi(vs, &IID_IOBJECT_WITH_SITE, &mut site), S_OK);
            assert_eq!(com_call_qi(vs, &IID_ICOLUMN_MANAGER, &mut cm), S_OK);
            assert_eq!(com_call_qi(vs, &IID_IOBJECT_PROVIDER, &mut prov), S_OK);
            assert_eq!(com_call_qi(vs, &IID_IPERSIST_FOLDER, &mut pers), S_OK);

            let mut forged_vs = [0u8; 64];
            for off in [0usize, 1usize] {
                forged_vs.fill(0);
                std::ptr::copy_nonoverlapping(
                    site.cast::<u8>(),
                    forged_vs.as_mut_ptr().add(off),
                    5 * size_of::<usize>(),
                );
                let f_site = forged_vs.as_mut_ptr().add(off).cast::<c_void>();
                let f_vs = forged_vs.as_mut_ptr().add(off + size_of::<usize>()).cast::<c_void>();
                let f_cm = forged_vs.as_mut_ptr().add(off + 2 * size_of::<usize>()).cast::<c_void>();
                let f_prov = forged_vs.as_mut_ptr().add(off + 3 * size_of::<usize>()).cast::<c_void>();
                let f_pers = forged_vs.as_mut_ptr().add(off + 4 * size_of::<usize>()).cast::<c_void>();

                let mut mode = 0i32;
                let mut col_cnt = 0u32;
                let mut tmp: *mut c_void = null_mut();
                assert_eq!(com_call_add_ref(f_site), 0);
                assert_eq!(com_call_release(f_site), 0);
                assert_eq!(com_call_qi(f_vs, &IID_IVIEW_SETTINGS, &mut tmp), E_POINTER);
                assert_eq!(com_call_slot(f_vs, 5, (&raw mut mode) as u64, 0, 0), E_POINTER);
                assert_eq!(com_call_slot(f_cm, 5, CM_ENUM_ALL as u64, (&raw mut col_cnt) as u64, 0), E_POINTER);
                assert_eq!(
                    com_call_slot(
                        f_prov,
                        3,
                        std::ptr::from_ref(&OID_PROPERTY_INFO) as u64,
                        std::ptr::from_ref(&IID_IVIEW_SETTINGS) as u64,
                        (&raw mut tmp) as u64
                    ),
                    E_POINTER
                );
                let mut g = Guid::default();
                assert_eq!(com_call_slot(f_pers, 3, (&raw mut g) as u64, 0, 0), E_POINTER);
            }
            assert_eq!(vs_vs_addref(4usize as *mut c_void), 0);
            assert_eq!(vs_vs_release(4usize as *mut c_void), 0);

            // LocalKeyStore forged header check.
            let mut ks: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    vs,
                    15,
                    1,
                    std::ptr::from_ref(&IID_IPROPERTY_KEY_STORE) as u64,
                    (&raw mut ks) as u64
                ),
                S_OK
            );
            let mut forged_ks = [0usize; 2];
            forged_ks[0] = ks.cast::<usize>().read_unaligned();
            let mut ks_cnt = 0i32;
            assert_eq!(com_call_add_ref(forged_ks.as_mut_ptr().cast()), 0);
            assert_eq!(com_call_release(forged_ks.as_mut_ptr().cast()), 0);
            assert_eq!(
                com_call_slot(forged_ks.as_mut_ptr().cast(), 3, (&raw mut ks_cnt) as u64, 0, 0),
                E_POINTER
            );
            assert_eq!(com_call_release(ks), 0);
            assert_eq!(lks_addref(ks), 0);

            assert_eq!(com_call_release(pers), 4);
            assert_eq!(com_call_release(prov), 3);
            assert_eq!(com_call_release(cm), 2);
            assert_eq!(com_call_release(site), 1);
            assert_eq!(com_call_release(vs), 0);
            assert_eq!(vs_vs_addref(vs), 0);
            let mut mode_after = 0i32;
            assert_eq!(vs_get_view_mode(vs, &mut mode_after), E_POINTER);

            // 3. FileInUseRestartManager + FileInUseWrapper forged headers & cross-type rejection.
            let rm = create_fiu_rm(None);
            let mut forged_rm = [0usize; 2];
            forged_rm[0] = rm.cast::<usize>().read_unaligned();
            let mut usage = 0u32;
            assert_eq!(com_call_add_ref(forged_rm.as_mut_ptr().cast()), 0);
            assert_eq!(com_call_release(forged_rm.as_mut_ptr().cast()), 0);
            assert_eq!(
                com_call_slot(forged_rm.as_mut_ptr().cast(), 4, (&raw mut usage) as u64, 0, 0),
                E_POINTER
            );
            // Cross-type: passing rm pointer into fiu_wrap_* fails cleanly.
            assert_eq!(fiu_wrap_get_usage(rm, &mut usage), E_POINTER);
            assert_eq!(fiu_wrap_close_file(rm), E_POINTER);
            assert_eq!(com_call_release(rm), 0);
            assert_eq!(fiu_rm_addref(rm), 0);
            assert_eq!(fiu_rm_get_usage(rm, &mut usage), E_POINTER);
        }
    }

    #[test]
    fn unsupported_delegates_rejected_without_fake_success() {
        let _serial = SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let guard = GuardPages::new();
            let boundary = guard.boundary();

            let outer = ComObj::new(
                mock_outer_vtbl(),
                MockOuterFolder {
                    expose_sf2: true,
                    outer_parse_calls: AtomicU32::new(0),
                    outer_name_calls: AtomicU32::new(0),
                    outer_attr_calls: AtomicU32::new(0),
                },
            );
            let mut out: *mut c_void = 0x1234usize as *mut c_void;

            // 1. CRegFolder_CreateAndInit rejects non-null pfn_create with E_NOTIMPL.
            let mut rii = RegItemsInfo {
                psz_reg_path: null(),
                pfn_create: 0x1000usize as *mut c_void,
                b_flags: 0x1F,
                _pad0: [0; 3],
                i_order: 0,
                dw_sort_attrib: 0,
                i_req_items: 0,
                p_req_items: null(),
                dw_flags: 1,
                _pad1: 0,
                psz_prefix: null(),
                cb_padding: 0,
                b_flags_legacy: 0,
                _pad2: [0; 3],
                p_required_delegates: null(),
                c_required_delegates: 0,
                _pad3: 0,
            };
            assert_eq!(
                CRegFolder_CreateAndInit(&rii, outer.cast(), &IID_IUnknown, &mut out),
                E_NOTIMPL
            );
            assert!(out.is_null());

            // 2. CRegFolder_CreateAndInit rejects required delegates (E_POINTER on bad ptr, E_NOTIMPL on valid).
            rii.pfn_create = null_mut();
            rii.c_required_delegates = 1;
            rii.p_required_delegates = boundary.sub(8).cast();
            assert_eq!(
                CRegFolder_CreateAndInit(&rii, outer.cast(), &IID_IUnknown, &mut out),
                E_POINTER
            );
            let del_guid = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
            rii.p_required_delegates = &del_guid;
            assert_eq!(
                CRegFolder_CreateAndInit(&rii, outer.cast(), &IID_IUnknown, &mut out),
                E_NOTIMPL
            );
            assert!(out.is_null());

            // 3. IRegItemFolder::SetDelegateCreator rejects with E_NOTIMPL without AddRef'ing delegate.
            let mut inner: *mut c_void = null_mut();
            assert_eq!(
                CRegFolder_CreateInstance(outer.cast(), &IID_IUnknown, &mut inner),
                S_OK
            );
            let mut reg_if: *mut c_void = null_mut();
            assert_eq!(com_call_qi(inner, &IID_IREG_ITEM_FOLDER, &mut reg_if), S_OK);
            let dummy_delegate = ComObj::new(
                mock_outer_vtbl(),
                MockOuterFolder {
                    expose_sf2: false,
                    outer_parse_calls: AtomicU32::new(0),
                    outer_name_calls: AtomicU32::new(0),
                    outer_attr_calls: AtomicU32::new(0),
                },
            );
            assert_eq!(
                com_call_slot(reg_if, 5, dummy_delegate as u64, 0, 0),
                E_NOTIMPL
            );
            // dummy_delegate was NOT retained; single Release drops it to 0.
            assert_eq!(com_call_release(dummy_delegate.cast()), 0);
            assert_eq!(com_call_release(reg_if), 1);
            assert_eq!(com_call_release(inner), 0);

            // 4. CViewSettings_CreateInstance rejects non-null psfvcb / pif with E_NOTIMPL.
            let mut vs: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                CViewSettings_CreateInstance(null_mut(), outer.cast(), null_mut(), &IID_IVIEW_SETTINGS, &mut vs),
                E_NOTIMPL
            );
            assert!(vs.is_null());
            assert_eq!(
                CViewSettings_CreateInstance(null_mut(), null_mut(), outer.cast(), &IID_IVIEW_SETTINGS, &mut vs),
                E_NOTIMPL
            );
            assert!(vs.is_null());

            // 5. CViewSettings_CreateInstance rejects psf that lacks IShellFolder2.
            let non_sf2 = ComObj::new(
                mock_outer_vtbl(),
                MockOuterFolder {
                    expose_sf2: false,
                    outer_parse_calls: AtomicU32::new(0),
                    outer_name_calls: AtomicU32::new(0),
                    outer_attr_calls: AtomicU32::new(0),
                },
            );
            assert_eq!(
                CViewSettings_CreateInstance(non_sf2.cast(), null_mut(), null_mut(), &IID_IVIEW_SETTINGS, &mut vs),
                E_NOINTERFACE
            );
            assert!(vs.is_null());
            assert_eq!(com_call_release(non_sf2.cast()), 0);

            // 6. When a real IShellFolder2 delegate reports 0 columns, CViewSettings does not invent fake ones.
            assert_eq!(
                CViewSettings_CreateInstance(outer.cast(), null_mut(), null_mut(), &IID_ICOLUMN_MANAGER, &mut vs),
                S_OK
            );
            let mut col_cnt = 99u32;
            assert_eq!(
                com_call_slot(vs, 5, CM_ENUM_ALL as u64, (&raw mut col_cnt) as u64, 0),
                S_OK
            );
            assert_eq!(col_cnt, 0);
            assert_eq!(com_call_release(vs), 0);
            assert_eq!(com_call_release(outer.cast()), 0);
        }
    }

    struct ReentrantOuterEnum {
        rf_enum_ptr: Mutex<usize>,
        next_calls: AtomicU32,
        reentered_skip_hr: AtomicU32,
        release_rf_enum_in_next: bool,
    }

    unsafe extern "win64" fn re_enum_qi(
        this: *mut ComObj<ReentrantOuterEnum>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IENUM_IDLIST {
            ComObj::add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn re_enum_next(
        this: *mut ComObj<ReentrantOuterEnum>,
        _celt: u32,
        rgelt: *mut *mut u8,
        fetched: *mut u32,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        let n = inner.next_calls.fetch_add(1, Ordering::Relaxed);
        let rf_ptr = *inner.rf_enum_ptr.lock().unwrap_or_else(|e| e.into_inner()) as *mut c_void;
        if !rf_ptr.is_null() {
            // Reenter CRegFolderEnum::Skip while inside outer Next -> proves no lock held.
            let hr = com_call_slot(rf_ptr, 4, 0, 0, 0);
            inner.reentered_skip_hr.store(hr as u32, Ordering::Relaxed);
            if inner.release_rf_enum_in_next && n == 0 {
                // Drop CRegFolderEnum COM refcount to 0 mid-callback -> proves method pin prevents UAF.
                let _ = com_call_release(rf_ptr);
                *inner.rf_enum_ptr.lock().unwrap_or_else(|e| e.into_inner()) = 0;
            }
        }
        if n == 0 {
            let sample = [4u8, 0, 0x32, 0x09, 0, 0];
            rgelt.write_unaligned(ILClone(sample.as_ptr()));
            if !fetched.is_null() {
                fetched.write_unaligned(1);
            }
            S_OK
        } else {
            if !fetched.is_null() {
                fetched.write_unaligned(0);
            }
            S_FALSE
        }
    }

    unsafe extern "win64" fn re_enum_ok(_this: *mut c_void) -> HRESULT {
        S_OK
    }

    struct ReleasingViewSink {
        vs_ptr: Mutex<usize>,
        calls: AtomicU32,
        reentered_mode: AtomicU32,
    }

    unsafe extern "win64" fn rel_sink_qi(
        this: *mut ComObj<ReleasingViewSink>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IVIEW_SETTINGS_EVENT_SINK {
            ComObj::add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn rel_sink_on_change(
        this: *mut ComObj<ReleasingViewSink>,
        _flags: u32,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.calls.fetch_add(1, Ordering::Relaxed);
        let vs_ptr = *inner.vs_ptr.lock().unwrap_or_else(|e| e.into_inner()) as *mut c_void;
        if !vs_ptr.is_null() {
            let mut mode = -1i32;
            if com_call_slot(vs_ptr, 5, (&raw mut mode) as u64, 0, 0) == S_OK {
                inner.reentered_mode.store(mode as u32, Ordering::Relaxed);
            }
            // Release CViewSettings to 0 mid-callback -> proves method pin prevents UAF!
            let _ = com_call_release(vs_ptr);
            *inner.vs_ptr.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        }
        S_OK
    }

    struct FailingPropBag {
        writes: AtomicU32,
    }

    unsafe extern "win64" fn fail_bag_qi(
        this: *mut ComObj<FailingPropBag>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IPROPERTY_BAG {
            ComObj::add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn fail_bag_read(
        _this: *mut ComObj<FailingPropBag>,
        _name: LPCWSTR,
        _var: *mut VariantRaw,
        _err: *mut c_void,
    ) -> HRESULT {
        E_FAIL
    }

    unsafe extern "win64" fn fail_bag_write(
        this: *mut ComObj<FailingPropBag>,
        _name: LPCWSTR,
        _var: *const VariantRaw,
    ) -> HRESULT {
        ComObj::inner(this).writes.fetch_add(1, Ordering::Relaxed);
        E_FAIL
    }

    #[test]
    fn reentrant_callbacks_and_release_no_deadlock_no_uaf() {
        let _serial = SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. CRegFolderEnum reentrant outer Next that calls Skip AND releases CRegFolderEnum mid-call.
            static RE_ENUM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
            let re_enum_vtbl = register_vtable_once(&RE_ENUM_VTBL, || {
                [
                    re_enum_qi as *const () as usize,
                    com_add_ref::<ReentrantOuterEnum> as *const () as usize,
                    com_release::<ReentrantOuterEnum> as *const () as usize,
                    re_enum_next as *const () as usize,
                    re_enum_ok as *const () as usize,
                    re_enum_ok as *const () as usize,
                    re_enum_ok as *const () as usize,
                ]
            });
            let outer_enum = ComObj::new(
                re_enum_vtbl,
                ReentrantOuterEnum {
                    rf_enum_ptr: Mutex::new(0),
                    next_calls: AtomicU32::new(0),
                    reentered_skip_hr: AtomicU32::new(0xDEAD_BEEF),
                    release_rf_enum_in_next: true,
                },
            );
            let outer_guard = GuardedComPtr::retain(outer_enum.cast(), &[3]).unwrap();
            let rf_enum = create_rf_enum(Vec::new(), 0, Some(Arc::new(outer_guard)));
            *ComObj::inner(outer_enum).rf_enum_ptr.lock().unwrap() = rf_enum as usize;

            let mut pidls = [null_mut::<u8>(); 2];
            let mut fetched = 0u32;
            // Requests 2 items; callback #1 reenters Skip (proving no lock held) and releases rf_enum to 0.
            let hr = com_call_slot(
                rf_enum,
                3,
                2,
                pidls.as_mut_ptr() as u64,
                (&raw mut fetched) as u64,
            );
            assert_eq!(hr, S_FALSE);
            assert_eq!(fetched, 1);
            assert!(!pidls[0].is_null());
            assert_eq!(
                ComObj::inner(outer_enum).reentered_skip_hr.load(Ordering::Relaxed) as HRESULT,
                S_OK
            );
            ILFree(pidls[0]);
            // rf_enum is already retired; calling Release again returns 0 cleanly.
            assert_eq!(rf_enum_release(rf_enum), 0);
            assert_eq!(com_call_release(outer_enum.cast()), 0);

            // 2. CViewSettings sink callback that reenters GetViewMode and releases CViewSettings to 0 mid-call.
            let mut vs: *mut c_void = null_mut();
            assert_eq!(
                CViewSettings_CreateInstance(null_mut(), null_mut(), null_mut(), &IID_IVIEW_SETTINGS, &mut vs),
                S_OK
            );
            static REL_SINK_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
            let rel_sink_vtbl = register_vtable_once(&REL_SINK_VTBL, || {
                [
                    rel_sink_qi as *const () as usize,
                    com_add_ref::<ReleasingViewSink> as *const () as usize,
                    com_release::<ReleasingViewSink> as *const () as usize,
                    rel_sink_on_change as *const () as usize,
                ]
            });
            let rel_sink = ComObj::new(
                rel_sink_vtbl,
                ReleasingViewSink {
                    vs_ptr: Mutex::new(vs as usize),
                    calls: AtomicU32::new(0),
                    reentered_mode: AtomicU32::new(0),
                },
            );
            let mut cookie = 0u32;
            assert_eq!(
                com_call_slot(vs, 38, rel_sink as u64, (&raw mut cookie) as u64, 0),
                S_OK
            );
            // SetViewModeAndImageSize fires OnViewSettingsChanged which releases vs to 0 mid-call.
            assert_eq!(com_call_slot(vs, 7, FLVM_ICONS as u64, 48, 0), S_OK);
            assert_eq!(ComObj::inner(rel_sink).calls.load(Ordering::Relaxed), 1);
            assert_eq!(
                ComObj::inner(rel_sink).reentered_mode.load(Ordering::Relaxed),
                FLVM_ICONS as u32
            );
            // vs is already retired and released rel_sink when its last Arc dropped.
            assert_eq!(vs_vs_release(vs), 0);
            assert_eq!(com_call_release(rel_sink.cast()), 0);

            // 3. SaveViewSettings propagates IPropertyBag::Write failure instead of faking S_OK.
            let mut vs2: *mut c_void = null_mut();
            assert_eq!(
                CViewSettings_CreateInstance(null_mut(), null_mut(), null_mut(), &IID_IVIEW_SETTINGS, &mut vs2),
                S_OK
            );
            let mut site2: *mut c_void = null_mut();
            assert_eq!(com_call_qi(vs2, &IID_IOBJECT_WITH_SITE, &mut site2), S_OK);
            static FAIL_BAG_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let fail_bag_vtbl = register_vtable_once(&FAIL_BAG_VTBL, || {
                [
                    fail_bag_qi as *const () as usize,
                    com_add_ref::<FailingPropBag> as *const () as usize,
                    com_release::<FailingPropBag> as *const () as usize,
                    fail_bag_read as *const () as usize,
                    fail_bag_write as *const () as usize,
                ]
            });
            let fail_bag = ComObj::new(
                fail_bag_vtbl,
                FailingPropBag {
                    writes: AtomicU32::new(0),
                },
            );
            assert_eq!(com_call_slot(site2, 3, fail_bag as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(vs2, 36, 0, 0, 0), E_FAIL);
            assert_eq!(ComObj::inner(fail_bag).writes.load(Ordering::Relaxed), 1);
            assert_eq!(com_call_release(site2), 1);
            assert_eq!(com_call_release(vs2), 0);
            assert_eq!(com_call_release(fail_bag.cast()), 0);
        }
    }

    struct MockBadShellItem {
        calls: AtomicU32,
        hr: HRESULT,
        ret_ptr: usize,
    }

    unsafe extern "win64" fn bad_si_qi(
        this: *mut ComObj<MockBadShellItem>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_ISHELL_ITEM {
            ComObj::add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn bad_si_get_display_name(
        this: *mut ComObj<MockBadShellItem>,
        _sigdn: u32,
        ppsz_name: *mut LPWSTR,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.calls.fetch_add(1, Ordering::Relaxed);
        ppsz_name.write_unaligned(inner.ret_ptr as LPWSTR);
        inner.hr
    }

    unsafe extern "win64" fn bad_si_notimpl() -> HRESULT {
        E_NOTIMPL
    }

    struct BadRotTarget {
        bogus_fiu: usize,
    }

    unsafe extern "win64" fn bad_rot_qi(
        this: *mut ComObj<BadRotTarget>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown {
            ComObj::add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        if iid == IID_IFILE_IS_IN_USE {
            // Lie with S_OK and a non-executable/unmapped bogus pointer.
            ppv.write_unaligned(ComObj::inner(this).bogus_fiu as *mut c_void);
            return S_OK;
        }
        E_NOINTERFACE
    }

    #[test]
    fn get_info_for_file_in_use_rot_genuine_matching_and_bad_callbacks() {
        let _serial = SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _ = CoInitializeEx(null_mut(), 0);
            let guard = GuardPages::new();
            let boundary = guard.boundary();

            // 1. Failing IShellItem::GetDisplayName is called ONCE and propagates failure (no RM fallback).
            static BAD_SI_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
            let bad_si_vtbl = register_vtable_once(&BAD_SI_VTBL, || {
                [
                    bad_si_qi as *const () as usize,
                    com_add_ref::<MockBadShellItem> as *const () as usize,
                    com_release::<MockBadShellItem> as *const () as usize,
                    bad_si_notimpl as *const () as usize,
                    bad_si_notimpl as *const () as usize,
                    bad_si_get_display_name as *const () as usize,
                ]
            });
            let fail_si = ComObj::new(
                bad_si_vtbl,
                MockBadShellItem {
                    calls: AtomicU32::new(0),
                    hr: E_FAIL,
                    ret_ptr: 0,
                },
            );
            let mut fiu: *mut c_void = null_mut();
            assert_eq!(GetInfoForFileInUse(fail_si.cast(), &mut fiu), E_FAIL);
            assert!(fiu.is_null());
            assert_eq!(ComObj::inner(fail_si).calls.load(Ordering::Relaxed), 1);
            assert_eq!(com_call_release(fail_si.cast()), 0);

            // 2. IShellItem returning guard-page display name pointer is rejected with E_POINTER (no crash).
            boundary.sub(2).cast::<u16>().write_unaligned(b'C' as u16);
            let guard_si = ComObj::new(
                bad_si_vtbl,
                MockBadShellItem {
                    calls: AtomicU32::new(0),
                    hr: S_OK,
                    ret_ptr: boundary.sub(2) as usize,
                },
            );
            assert_eq!(GetInfoForFileInUse(guard_si.cast(), &mut fiu), E_POINTER);
            assert!(fiu.is_null());
            assert_eq!(com_call_release(guard_si.cast()), 0);

            // 3. Genuine ROT matching: item moniker, unrelated file, and prefix-name sibling
            //    must NOT falsely match; child file inside folder DOES genuinely match folder item.
            let win_dir = String::from(r"C:\Temp\ws_files124_rot_genuine");
            let mount = crate::path::tests::temp_mount(&win_dir);
            let target_path = format!(r"{win_dir}\doc.txt");
            let other_path = format!(r"{win_dir}\other.txt");
            let sibling_path = format!(r"{win_dir}\doc.txt.bak");
            let sub_dir = format!(r"{win_dir}\sub");
            let child_path = format!(r"{sub_dir}\nested.txt");
            std::fs::create_dir_all(mount.root.join("sub")).unwrap();
            std::fs::write(mount.root.join("doc.txt"), b"target").unwrap();
            std::fs::write(mount.root.join("other.txt"), b"other").unwrap();
            std::fs::write(mount.root.join("doc.txt.bak"), b"sibling").unwrap();
            std::fs::write(mount.root.join("sub").join("nested.txt"), b"child").unwrap();

            let mut psi_target: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    to_wide_z(&target_path).as_ptr(),
                    null_mut(),
                    std::ptr::from_ref(&IID_ISHELL_ITEM).cast::<u8>(),
                    &mut psi_target
                ),
                S_OK
            );
            let mut psi_sub: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    to_wide_z(&sub_dir).as_ptr(),
                    null_mut(),
                    std::ptr::from_ref(&IID_ISHELL_ITEM).cast::<u8>(),
                    &mut psi_sub
                ),
                S_OK
            );

            let mut rot: *mut c_void = null_mut();
            assert_eq!(GetRunningObjectTable(0, &mut rot), S_OK);

            static DIRECT2_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
            let direct_vtbl = register_vtable_once(&DIRECT2_VTBL, || {
                [
                    direct_fiu_qi as *const () as usize,
                    com_add_ref::<DirectFileInUse> as *const () as usize,
                    com_release::<DirectFileInUse> as *const () as usize,
                    direct_fiu_get_app_name as *const () as usize,
                    direct_fiu_get_usage as *const () as usize,
                    direct_fiu_get_caps as *const () as usize,
                    direct_fiu_get_hwnd as *const () as usize,
                    direct_fiu_close as *const () as usize,
                ]
            });
            let wrong_app = ComObj::new(
                direct_vtbl,
                DirectFileInUse {
                    app_name: "WrongMatch".to_string(),
                },
            );
            let child_app = ComObj::new(
                direct_vtbl,
                DirectFileInUse {
                    app_name: "NestedChildEditor".to_string(),
                },
            );

            let mut mk_item: *mut c_void = null_mut();
            let mut mk_other: *mut c_void = null_mut();
            let mut mk_sibling: *mut c_void = null_mut();
            let mut mk_child: *mut c_void = null_mut();
            assert_eq!(
                CreateItemMoniker(to_wide_z("!").as_ptr(), to_wide_z(&target_path).as_ptr(), &mut mk_item),
                S_OK
            );
            assert_eq!(CreateFileMoniker(to_wide_z(&other_path).as_ptr(), &mut mk_other), S_OK);
            assert_eq!(CreateFileMoniker(to_wide_z(&sibling_path).as_ptr(), &mut mk_sibling), S_OK);
            assert_eq!(CreateFileMoniker(to_wide_z(&child_path).as_ptr(), &mut mk_child), S_OK);

            let mut c_item = 0u32;
            let mut c_other = 0u32;
            let mut c_sib = 0u32;
            let mut c_child = 0u32;
            assert_eq!(
                com_call_slot_raw(rot, 3, &[1, wrong_app as u64, mk_item as u64, (&raw mut c_item) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(rot, 3, &[1, wrong_app as u64, mk_other as u64, (&raw mut c_other) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(rot, 3, &[1, wrong_app as u64, mk_sibling as u64, (&raw mut c_sib) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(rot, 3, &[1, child_app as u64, mk_child as u64, (&raw mut c_child) as u64]).unwrap() as HRESULT,
                S_OK
            );

            // Target doc.txt must NOT match item moniker, other.txt, or doc.txt.bak -> falls through to RM (no app name).
            let mut target_fiu: *mut c_void = null_mut();
            assert_eq!(GetInfoForFileInUse(psi_target, &mut target_fiu), S_OK);
            let mut name_ptr: LPWSTR = null_mut();
            assert_eq!(com_call_slot(target_fiu, 3, (&raw mut name_ptr) as u64, 0, 0), E_FAIL);
            assert!(name_ptr.is_null());
            assert_eq!(com_call_release(target_fiu), 0);

            // Subfolder item DOES genuinely match nested.txt inside it via CommonPrefixWith + IsEqual.
            let mut sub_fiu: *mut c_void = null_mut();
            assert_eq!(GetInfoForFileInUse(psi_sub, &mut sub_fiu), S_OK);
            assert_eq!(com_call_slot(sub_fiu, 3, (&raw mut name_ptr) as u64, 0, 0), S_OK);
            let got = String::from_utf16_lossy(&read_wide_z_checked(name_ptr, 128).unwrap());
            CoTaskMemFree(name_ptr.cast());
            assert_eq!(got, "NestedChildEditor");
            assert_eq!(com_call_release(sub_fiu), 2);

            // 4. ROT object whose QI(IFileIsInUse) lies with an invalid pointer is rejected cleanly.
            static BAD_ROT_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
            let bad_rot_vtbl = register_vtable_once(&BAD_ROT_VTBL, || {
                [
                    bad_rot_qi as *const () as usize,
                    com_add_ref::<BadRotTarget> as *const () as usize,
                    com_release::<BadRotTarget> as *const () as usize,
                ]
            });
            let bad_rot = ComObj::new(
                bad_rot_vtbl,
                BadRotTarget {
                    bogus_fiu: 0x1234usize,
                },
            );
            let mut mk_target: *mut c_void = null_mut();
            assert_eq!(CreateFileMoniker(to_wide_z(&target_path).as_ptr(), &mut mk_target), S_OK);
            let mut c_bad = 0u32;
            assert_eq!(
                com_call_slot_raw(rot, 3, &[1, bad_rot as u64, mk_target as u64, (&raw mut c_bad) as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut fiu_after_bad: *mut c_void = null_mut();
            assert_eq!(GetInfoForFileInUse(psi_target, &mut fiu_after_bad), S_OK);
            // Must NOT be the bogus 0x1234 pointer!
            assert_ne!(fiu_after_bad as usize, 0x1234usize);
            assert_eq!(com_call_release(fiu_after_bad), 0);

            assert_eq!(com_call_slot(rot, 4, c_bad as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(rot, 4, c_child as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(rot, 4, c_sib as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(rot, 4, c_other as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(rot, 4, c_item as u64, 0, 0), S_OK);
            assert_eq!(com_call_release(bad_rot.cast()), 0);
            assert_eq!(com_call_release(child_app.cast()), 0);
            assert_eq!(com_call_release(wrong_app.cast()), 0);
            assert_eq!(com_call_release(mk_target), 0);
            assert_eq!(com_call_release(mk_child), 0);
            assert_eq!(com_call_release(mk_sibling), 0);
            assert_eq!(com_call_release(mk_other), 0);
            assert_eq!(com_call_release(mk_item), 0);
            assert_eq!(com_call_release(rot), 1);
            assert_eq!(com_call_release(psi_sub), 0);
            assert_eq!(com_call_release(psi_target), 0);
            CoUninitialize();
        }
    }
}
