//! Verified guest-local retail Windows 10/11 x64 `combase.dll` COM/WinRT
//! catalog export replacing a Wine 12 stub entry in `db/wine12_exports.tsv`:
//! - `GetCatalogHelper`
//!
//! # Static binary & PDB evidence
//! Inspected statically via `xcrun llvm-objdump -d --x86-asm-syntax=intel` and
//! MSF `S_PUB32` public symbols from official Microsoft Symbol Server builds:
//! - Retail x64 `combase.dll` `10.0.10240.16384`
//!   (SHA-256 `0024eef8897e104a92580a5c7534248c1e89a7934535531d06897b5ccee5ac09`):
//!   - `GetCatalogHelper` (ord `280`, RVA `0xc9c20`):
//!     `HRESULT WINAPI GetCatalogHelper(REFIID riid, void **ppv)`.
//!     Calls `CComCatalog::InitializeCatalogIfNeccessary(&s_catalogObject)` and
//!     `CComCatalog::QueryInterface(&s_catalogObject, riid, ppv)`.
//! - Retail x64 `combase.dll` `10.0.22621.317`
//!   (SHA-256 `8114983b37d555c35466a528285ba610aa87bb336a3ac90f925e1a73c893f75e`,
//!    `combase.pdb` GUID `3E27B0DC43CA2CFFB5D5D62BD22CDCA5` age `1`):
//!   - `GetCatalogHelper` (ord `368`, RVA `0x6c1d0`): calls
//!     `CComCatalog::InitializeCatalogIfNeccessary` (`0xf87d8`) on singleton
//!     `s_catalogObject` (`0x337680`), then `CComCatalog::QueryInterface`
//!     (`0xf9320`) without requiring `CoInitializeEx`.
//!   - Internal consumer `GetComCatalogObject` (`0xdf1e0`, used by
//!     `CoGetTreatAsClassWorker` `0xdf080` and class activation) calls
//!     `GetCatalogHelper(IID_IComCatalog, &gpCatalog)`.
//!   - `CComCatalogCF_CreateInstance` (`0x65db0`, `CLSID_COMCatalog`
//!     `{00000346-0000-0000-c000-000000000046}`) exposes the same singleton,
//!     consumed by retail `ole32.dll` (`10.0.26100.712`, 5 call sites:
//!     `0x105b8`, `0x307cd`, `0x44cae`, `0x9ba92` for `IID_IComCatalogSCM` ->
//!     `GetClassInfo(..., IID_IComClassInfo, ...)`, and `0xcdd07` for
//!     `IID_ITypeLibCatalogInternal`); retail `ole32.dll` also forwards
//!     `GetCatalogHelper` to `api-ms-win-core-com-private-l1-1-1.GetCatalogHelper`.
//!   - Verified `CComCatalog` interfaces & vtable layouts:
//!     `IComCatalog` (`{000001e0-...}`, `0x27dc98`, 13 slots),
//!     `IComCatalogSCM` (`{000001fd-...}`, `0x27dd00`, 14 slots),
//!     `IComCatalogInternal` (`{a6304910-...}`, `0x27dd70`, 14 slots),
//!     `IComCatalog2` (`{000001fa-...}`, `0x27dbb8`, 7 slots),
//!     `IComCatalog2Internal` (`{3310dab4-...}`, `0x27db38`, 5 slots),
//!     `IWinRTCatalogInternal` (`{22de7513-...}`, `0x27db88`, 6 slots;
//!       `GetRuntimeClassInfo` `0xf8120` rejects `dwFlags & 0x0ce8 != 0` or
//!       bit 22 `0x00400000`),
//!     `IComCatalogSettings` (`{000001ff-...}`, `0x27db60`, 5 slots;
//!       `RefreshComPlusEnabled` `0xff2f0`, `GetHKCR` `0x33d90`),
//!     `IComCatalogTreatAsClass` (`{e6a49338-...}`, `0x27db18`, 4 slots;
//!       `GetTreatAsClass` `0x213190` returns `REGDB_E_CLASSNOTREG` on miss),
//!     `ITypeLibCatalogInternal` (`{e085ad58-...}`, `0x27dc60`, 7 slots;
//!       `GetTypeLibPath` `0x331c0`, `GetHelpDirectory` `0x212a20`,
//!       `IsTypeLibRegistered` `0x213420`).
//!   - Verified metadata object vtables & pointer ownership:
//!     - `CComClassInfo` (`IComClassInfo` `0x283d68`, `IClassClassicInfo`
//!       `0x283cb8`, `IClassClassicInfo2` `0x283c40`, `IRegistration`
//!       `0x283c88`): `GetConfiguredClsid` (`0xfef10`), `GetImplementedClsid`
//!       (`0xff010`), `GetProgId` (`0x6ce40`), `GetClassNameW` (`0x20f960`),
//!       `GetModulePath` (`0x55a40`, single-bit `CLSCTX` check, `E_FAIL` on
//!       miss) return borrowed object-lifetime pointers; `GetThreadingModel`
//!       (`0x646c0`) returns `REGDB_E_INVALIDVALUE` (`0x80040153`) if unset;
//!       `GetClassContext` (`0x57ca0`) masks available `CLSCTX` bits.
//!     - `CRuntimeClassInfo` (`IWinRTRuntimeClassInfo` `{3ca31250-...}`
//!       `0x280e70`, `IComClassInfo` `0x280de8`, `IClassClassicInfo` `0x280d38`,
//!       `IRegistration` `0x280d08`): `GetActivatableClassId` (`0x422f0`)
//!       returns caller-owned `HSTRING`; `GetDllPath` (`0x4af90`) returns
//!       borrowed wide pointer (`E_FAIL` if absent); `GetThreadingModel`
//!       (`0x218a00`) maps WinRT `BOTH(0)->Both(3)`, `STA(1)->Apartment(0)`,
//!       `MTA(2)->Free(1)`.
//!     - `CComProcessInfo` (`IComProcessInfo` `{000001ed-...}` `0x27b578`):
//!       registry `HKCR\AppID\{appid}` metadata with borrowed object-lifetime
//!       pointers.
//! - Retail x64 `combase.dll` `10.0.26100.863`
//!   (SHA-256 `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`):
//!   - `GetCatalogHelper` (ord `369`, RVA `0x14bec0`): verified identical
//!     `InitializeCatalogIfNeccessary` + `QueryInterface` dispatch.
//!
//! # Withheld candidate exports (intentionally kept as Wine 12 stubs)
//! - `UpdateDCOMSettings` (`10.0.22621.317` ord `572` RVA `0x1c1170`;
//!   `10.0.26100.863` ord `573` RVA `0x19f7d0`): `void` export tail-jumping to
//!   `CRpcResolver::UpdateActivationSettings` (`0x1c0efc`), which resets the
//!   private `ComPlusEnabled` byte via `IComCatalogSettings::RefreshComPlusEnabled`
//!   and then invokes out-of-process `rpcss` SCM RPC (`NdrClientCall2`). Withheld
//!   because no local-only consumer contract exists without `rpcss`.
//! - `CoRetireServer`, `InternalNotifyDDStartOrStop`:
//!   out-of-process `CRpcResolver` RPCSS calls.
//!
//! This catalog reads live guest registration keys. It has no COM+ service,
//! class-object locking or registration cache to flush.
//!
//! # Hardening invariants
//! - All guest-visible COM shells (`CatalogShell`, `ClassInfoShell`,
//!   `RuntimeClassInfoShell`, `ProcessInfoShell`) and all borrowed wide-string /
//!   `GUID` payloads live in private [`crate::heap::ProcessView`] allocations so
//!   guest `HeapFree` cannot prematurely free them and guest memory contains
//!   zero mutable refcounts or internal pointers.
//! - Every COM method validates `this` against the private live-object table
//!   (`LIVE_CLASS_INFOS`, `LIVE_RUNTIME_INFOS`, `LIVE_PROCESS_INFOS`, bounded by
//!   `MAX_LIVE_OBJECTS`), rejecting forged or released pointers cleanly.
//! - Singleton `CComCatalog` reference count is kept >= 1 so guest over-release
//!   cannot destroy the singleton or underflow.
//! - All guest input/output pointers are validated with `check` / `inaccessible`
//!   and accessed via `read_unaligned` / `write_unaligned`; writable out-params
//!   are cleared before secondary validation.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{checked_hstring, malloc, registration, rust_to_hstring};
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::heap::ProcessView;
use crate::kernel32::memory::inaccessible;
use crate::kernel32::process::ExpandEnvironmentStringsW;
use crate::kernel32::sysinfo::SYSTEM_DIR;
use crate::misc::guid_string;
use crate::misc::oleaut32::marshal::check;
use crate::misc::powrprof::scheme::parse_guid_bare;
use crate::strings::to_wide_z;
use crate::types::{
    err, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT,
    LPCWSTR, S_OK,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

const REGDB_E_KEYMISSING: HRESULT = 0x8004_0152u32 as HRESULT;
const REGDB_E_INVALIDVALUE: HRESULT = 0x8004_0153u32 as HRESULT;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as HRESULT;
const REGDB_E_IIDNOTREG: HRESULT = 0x8004_0155u32 as HRESULT;
const TYPE_E_LIBNOTREGISTERED: HRESULT = 0x8002_801Du32 as HRESULT;

const HKEY_CLASSES_ROOT: HANDLE = 0x8000_0000usize as HANDLE;
const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;

const CLSCTX_INPROC_SERVER: u32 = 0x1;
const CLSCTX_INPROC_HANDLER: u32 = 0x2;
const CLSCTX_LOCAL_SERVER: u32 = 0x4;
const CLSCTX_REMOTE_SERVER: u32 = 0x10;

const THREADING_APARTMENT: u32 = 0;
const THREADING_FREE: u32 = 1;
const THREADING_SINGLE: u32 = 2;
const THREADING_BOTH: u32 = 3;
const THREADING_NEUTRAL: u32 = 4;

const WINRT_ACTIVATION_INPROCESS: u32 = 0;
const WINRT_ACTIVATION_OUTOFPROCESS: u32 = 1;
const WINRT_THREADING_BOTH: u32 = 0;
const WINRT_THREADING_STA: u32 = 1;
const WINRT_THREADING_MTA: u32 = 2;
const WINRT_SCOPE_PER_MACHINE: u32 = 0;
const WINRT_SCOPE_PER_USER: u32 = 1;

const REGISTRATION_SOURCE_SYSTEM_REGISTRY: u32 = 2;
const LOCAL_SERVER_TYPE_32: u32 = 0;

const PROCESS_TYPE_NORMAL: u32 = 0;
const PROCESS_TYPE_SERVICE: u32 = 2;
const PROCESS_TYPE_LEGACY_SURROGATE: u32 = 3;

const RUNAS_SPECIFIED_USER: u32 = 0;
const RUNAS_INTERACTIVE_USER: u32 = 1;
const RUNAS_LAUNCHING_USER: u32 = 2;

const MAX_LIVE_OBJECTS: usize = 4096;
const MAX_REG_BYTES: usize = 32768;
const MAX_GUID_REG_BYTES: usize = 128;
const MAX_REG_KEY_CHARS: usize = 255;

// Retail CComCatalog IIDs verified against combase.dll 10.0.22621.317 + combase.pdb.
const IID_ICOM_CATALOG: Guid = guid("000001e0-0000-0000-c000-000000000046");
const IID_ICOM_CATALOG_SCM: Guid = guid("000001fd-0000-0000-c000-000000000046");
const IID_ICOM_CATALOG_INTERNAL: Guid = guid("a6304910-4115-11d2-8133-0060089f5fed");
const IID_ICOM_CATALOG2: Guid = guid("000001fa-0000-0000-c000-000000000046");
const IID_ICOM_CATALOG2_INTERNAL: Guid = guid("3310dab4-edc0-4ce9-8a9c-8fea2980fd89");
const IID_IWINRT_CATALOG_INTERNAL: Guid = guid("22de7513-3849-4767-847d-c66aebc88040");
const IID_ICOM_CATALOG_SETTINGS: Guid = guid("000001ff-0000-0000-c000-000000000046");
const IID_ICOM_CATALOG_TREAT_AS_CLASS: Guid = guid("e6a49338-463f-4c1d-b5dd-6ef13a6db3f7");
const IID_ITYPELIB_CATALOG_INTERNAL: Guid = guid("e085ad58-b839-4625-b40b-4cc546e82d75");

// Retail metadata object IIDs verified against combase.dll 10.0.22621.317 + combase.pdb.
const IID_ICOM_CLASS_INFO: Guid = guid("000001e1-0000-0000-c000-000000000046");
const IID_ICLASS_CLASSIC_INFO: Guid = guid("000001e2-0000-0000-c000-000000000046");
const IID_ICLASS_CLASSIC_INFO2: Guid = guid("000001df-0000-0000-c000-000000000046");
const IID_IWINRT_RUNTIME_CLASS_INFO: Guid = guid("3ca31250-4cd0-42ef-a711-2f5686e69e07");
const IID_IREGISTRATION: Guid = guid("430be197-0244-2f7b-80fd-c7c473983ad0");
const IID_ICOM_PROCESS_INFO: Guid = guid("000001ed-0000-0000-c000-000000000046");

// ============================================================================
// Guest memory & registry helpers
// ============================================================================

#[inline]
unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if check(ptr.cast(), size_of::<Guid>(), false).is_err() {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

#[inline]
unsafe fn write_guest<T: Copy>(out: *mut T, value: T) -> Result<(), HRESULT> {
    if check(out.cast(), size_of::<T>(), true).is_err() {
        return Err(E_POINTER);
    }
    out.write_unaligned(value);
    Ok(())
}

#[inline]
unsafe fn clear_guest_ptr(out: *mut *mut c_void) -> Result<(), HRESULT> {
    write_guest(out, null_mut())
}

#[inline]
fn add_ref_u32(refs: &mut u32) -> u32 {
    *refs = refs.saturating_add(1);
    *refs
}

#[inline]
fn release_u32(refs: &mut u32) -> Option<u32> {
    if *refs == u32::MAX {
        // Saturated refcount stays pinned to prevent premature drop / UAF.
        return Some(u32::MAX);
    }
    if *refs <= 1 {
        None
    } else {
        *refs -= 1;
        Some(*refs)
    }
}

unsafe fn read_guest_wide(ptr: LPCWSTR, max_chars: usize) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let limit = match malloc::extent(ptr.cast_mut().cast()) {
        Some(bytes) => {
            let cap_units = bytes / 2;
            if cap_units == 0 {
                return Err(E_INVALIDARG);
            }
            max_chars.min(cap_units - 1)
        }
        None => max_chars,
    };
    let mut units = Vec::new();
    for i in 0..=limit {
        let addr = (ptr as usize).checked_add(i * 2).ok_or(E_INVALIDARG)?;
        if inaccessible(addr, 2, false).is_some() {
            return Err(E_INVALIDARG);
        }
        let ch = (addr as *const u16).read_unaligned();
        if ch == 0 {
            return String::from_utf16(&units).map_err(|_| E_INVALIDARG);
        }
        units.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        units.push(ch);
    }
    Err(E_INVALIDARG)
}

fn is_valid_reg_component(name: &str) -> bool {
    !name.is_empty()
        && name.encode_utf16().count() <= MAX_REG_KEY_CHARS
        && !name.contains(['\\', '/', '\0'])
}

fn parse_braced_guid(text: &str) -> Option<Guid> {
    let inner = text.strip_prefix('{')?.strip_suffix('}')?;
    let bytes = parse_guid_bare(inner)?;
    Some(Guid::from_bytes(bytes))
}

fn parse_non_null_braced_guid(text: &str) -> Option<Guid> {
    parse_braced_guid(text).filter(|&g| g != Guid::ZERO)
}

fn format_guid_braced(g: &Guid) -> String {
    let bytes = g.to_bytes();
    unsafe { guid_string(bytes.as_ptr()) }
}

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

unsafe fn reg_open_read(root: HANDLE, subkey: &str) -> Option<RegKeyGuard> {
    let wide = to_wide_z(subkey);
    let mut handle: HANDLE = null_mut();
    if RegOpenKeyExW(root, wide.as_ptr(), 0, KEY_READ, &mut handle) == 0 && !handle.is_null() {
        Some(RegKeyGuard(handle))
    } else {
        None
    }
}

unsafe fn expand_env_string(raw: &str, max_wchars: usize) -> Option<String> {
    if !raw.contains('%') {
        return (raw.encode_utf16().count() < max_wchars).then(|| raw.to_string());
    }
    let wide = to_wide_z(raw);
    let needed = ExpandEnvironmentStringsW(wide.as_ptr(), null_mut(), 0);
    let needed_usize = needed as usize;
    if needed == 0 || needed_usize > max_wchars {
        return None;
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(needed_usize).ok()?;
    buf.resize(needed_usize, 0u16);
    let written = ExpandEnvironmentStringsW(wide.as_ptr(), buf.as_mut_ptr(), needed);
    if written == 0 || written as usize > buf.len() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16(&buf[..end]).ok()
}

unsafe fn reg_query_string_checked(
    key: HANDLE,
    value_name: Option<&str>,
    max_bytes: usize,
) -> Result<Option<String>, HRESULT> {
    let name_wide = value_name.map(to_wide_z);
    let name_ptr = name_wide.as_ref().map_or(null(), |v| v.as_ptr());
    let mut ty: u32 = 0;
    let mut cb: u32 = 0;
    let rc = RegQueryValueExW(key, name_ptr, null_mut(), &mut ty, null_mut(), &mut cb);
    if rc == err::ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != 0 {
        return Err(REGDB_E_INVALIDVALUE);
    }
    if (ty != REG_SZ && ty != REG_EXPAND_SZ)
        || cb < 2
        || (cb & 1) != 0
        || cb as usize > max_bytes
    {
        return Err(REGDB_E_INVALIDVALUE);
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(cb as usize).map_err(|_| E_OUTOFMEMORY)?;
    buf.resize(cb as usize, 0u8);
    let mut actual_cb = cb;
    let mut actual_ty: u32 = 0;
    if RegQueryValueExW(
        key,
        name_ptr,
        null_mut(),
        &mut actual_ty,
        buf.as_mut_ptr(),
        &mut actual_cb,
    ) != 0
    {
        return Err(REGDB_E_INVALIDVALUE);
    }
    if (actual_ty != REG_SZ && actual_ty != REG_EXPAND_SZ)
        || actual_cb < 2
        || (actual_cb & 1) != 0
        || actual_cb as usize > buf.len()
    {
        return Err(REGDB_E_INVALIDVALUE);
    }
    let byte_len = actual_cb as usize;
    let mut units = Vec::new();
    units
        .try_reserve_exact(byte_len / 2)
        .map_err(|_| E_OUTOFMEMORY)?;
    for chunk in buf[..byte_len].chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    let text = String::from_utf16(&units).map_err(|_| REGDB_E_INVALIDVALUE)?;
    if actual_ty == REG_EXPAND_SZ {
        let expanded = expand_env_string(&text, max_bytes / 2).ok_or(REGDB_E_INVALIDVALUE)?;
        Ok(Some(expanded))
    } else {
        Ok(Some(text))
    }
}

unsafe fn reg_query_string_value(key: HANDLE, value_name: Option<&str>) -> Option<String> {
    reg_query_string_checked(key, value_name, MAX_REG_BYTES)
        .ok()
        .flatten()
}

unsafe fn reg_query_dword_checked(key: HANDLE, value_name: &str) -> Result<Option<u32>, HRESULT> {
    let name_wide = to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut val = [0u8; 4];
    let mut cb: u32 = 4;
    let rc = RegQueryValueExW(
        key,
        name_wide.as_ptr(),
        null_mut(),
        &mut ty,
        val.as_mut_ptr(),
        &mut cb,
    );
    if rc == err::ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != 0 || ty != REG_DWORD || cb != 4 {
        return Err(REGDB_E_INVALIDVALUE);
    }
    Ok(Some(u32::from_le_bytes(val)))
}

unsafe fn reg_query_dword_value(key: HANDLE, value_name: &str) -> Option<u32> {
    reg_query_dword_checked(key, value_name).ok().flatten()
}

unsafe fn reg_query_subkey_default(root: HANDLE, subkey: &str) -> Option<String> {
    let guard = reg_open_read(root, subkey)?;
    reg_query_string_value(guard.0, None)
}

unsafe fn reg_query_guid_value(key: HANDLE, value_name: Option<&str>) -> Option<Guid> {
    reg_query_string_checked(key, value_name, MAX_GUID_REG_BYTES)
        .ok()
        .flatten()
        .and_then(|s| parse_non_null_braced_guid(&s))
}

unsafe fn reg_query_subkey_guid(root: HANDLE, subkey: &str) -> Option<Guid> {
    let guard = reg_open_read(root, subkey)?;
    reg_query_guid_value(guard.0, None)
}

fn alloc_wide_view(text: &str) -> Result<ProcessView, HRESULT> {
    let units: Vec<u16> = text.encode_utf16().collect();
    ProcessView::wide(&units).ok_or(E_OUTOFMEMORY)
}

fn alloc_opt_wide_view(text: Option<&str>) -> Result<Option<ProcessView>, HRESULT> {
    match text {
        Some(s) if !s.is_empty() => Ok(Some(alloc_wide_view(s)?)),
        _ => Ok(None),
    }
}

fn alloc_guid_view(value: Guid) -> Result<ProcessView, HRESULT> {
    let view = ProcessView::new(size_of::<Guid>()).ok_or(E_OUTOFMEMORY)?;
    unsafe {
        view.as_ptr().cast::<Guid>().write_unaligned(value);
    }
    Ok(view)
}

// ============================================================================
// CComProcessInfo (HKCR\AppID\{appid}, IComProcessInfo {000001ed-...})
// ============================================================================

#[repr(C)]
#[allow(dead_code)]
struct ProcessInfoShell {
    vtbl: *const usize,
}

struct ProcessInfoEntry {
    refs: u32,
    _shell: ProcessView,
    process_id: ProcessView,
    process_name: Option<ProcessView>,
    process_type: u32,
    surrogate_path: Option<ProcessView>,
    service_name: Option<ProcessView>,
    service_params: Option<ProcessView>,
    activate_at_storage: i32,
    run_as_type: u32,
    run_as_user: Option<ProcessView>,
    auth_level: Option<u32>,
    remote_server_name: Option<ProcessView>,
}

static LIVE_PROCESS_INFOS: LazyLock<Mutex<HashMap<usize, ProcessInfoEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn process_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            proc_qi as *const () as usize,
            proc_add_ref as *const () as usize,
            proc_release as *const () as usize,
            proc_get_process_id as *const () as usize,
            proc_get_process_name as *const () as usize,
            proc_get_process_type as *const () as usize,
            proc_get_surrogate_path as *const () as usize,
            proc_get_service_name as *const () as usize,
            proc_get_service_params as *const () as usize,
            proc_get_activate_at_storage as *const () as usize,
            proc_get_run_as_type as *const () as usize,
            proc_get_run_as_user as *const () as usize,
            proc_get_launch_permission as *const () as usize,
            proc_get_access_permission as *const () as usize,
            proc_get_auth_level as *const () as usize,
            proc_get_impersonation_level as *const () as usize,
            proc_get_auth_capabilities as *const () as usize,
            proc_get_endpoints as *const () as usize,
            proc_get_remote_server_name as *const () as usize,
            proc_sends_process_events as *const () as usize,
        ]
    })
}

unsafe fn create_process_info(appid: Guid, riid: Guid, ppv: *mut *mut c_void) -> HRESULT {
    if riid != IID_IUnknown && riid != IID_ICOM_PROCESS_INFO {
        return E_NOINTERFACE;
    }
    if appid == Guid::ZERO {
        return REGDB_E_CLASSNOTREG;
    }
    let key_path = format!(r"AppID\{}", format_guid_braced(&appid));
    let Some(key) = reg_open_read(HKEY_CLASSES_ROOT, &key_path) else {
        return REGDB_E_CLASSNOTREG;
    };

    let process_name = reg_query_string_value(key.0, None);
    let surrogate_path = reg_query_string_value(key.0, Some("DllSurrogate"));
    let service_name = reg_query_string_value(key.0, Some("LocalService"));
    let service_params = reg_query_string_value(key.0, Some("ServiceParameters"));
    let activate_at_storage = reg_query_string_value(key.0, Some("ActivateAtStorage"))
        .map(|s| i32::from(s.eq_ignore_ascii_case("Y") || s == "1"))
        .unwrap_or(0);
    let run_as_user = reg_query_string_value(key.0, Some("RunAs"));
    let run_as_type = match run_as_user.as_deref() {
        Some(s) if s.eq_ignore_ascii_case("Interactive User") => RUNAS_INTERACTIVE_USER,
        Some(s) if !s.is_empty() => RUNAS_SPECIFIED_USER,
        _ => RUNAS_LAUNCHING_USER,
    };
    let process_type = if service_name.as_deref().is_some_and(|s| !s.is_empty()) {
        PROCESS_TYPE_SERVICE
    } else if surrogate_path.is_some() {
        PROCESS_TYPE_LEGACY_SURROGATE
    } else {
        PROCESS_TYPE_NORMAL
    };
    let auth_level = reg_query_dword_value(key.0, "AuthenticationLevel");
    let remote_server_name = reg_query_string_value(key.0, Some("RemoteServerName"));
    drop(key);

    if LIVE_PROCESS_INFOS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len()
        >= MAX_LIVE_OBJECTS
    {
        return E_OUTOFMEMORY;
    }

    let Some(shell) = ProcessView::new(size_of::<ProcessInfoShell>()) else {
        return E_OUTOFMEMORY;
    };
    let base = shell.as_ptr() as usize;
    shell.as_ptr().cast::<ProcessInfoShell>().write_unaligned(ProcessInfoShell {
        vtbl: process_info_vtbl(),
    });

    let Ok(process_id) = alloc_guid_view(appid) else {
        return E_OUTOFMEMORY;
    };
    let Ok(process_name) = alloc_opt_wide_view(process_name.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(surrogate_path) = alloc_opt_wide_view(surrogate_path.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(service_name) = alloc_opt_wide_view(service_name.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(service_params) = alloc_opt_wide_view(service_params.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(run_as_user) = alloc_opt_wide_view(run_as_user.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(remote_server_name) = alloc_opt_wide_view(remote_server_name.as_deref()) else {
        return E_OUTOFMEMORY;
    };

    let entry = ProcessInfoEntry {
        refs: 1,
        _shell: shell,
        process_id,
        process_name,
        process_type,
        surrogate_path,
        service_name,
        service_params,
        activate_at_storage,
        run_as_type,
        run_as_user,
        auth_level,
        remote_server_name,
    };

    let mut table = LIVE_PROCESS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    if table.len() >= MAX_LIVE_OBJECTS || table.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    table.insert(base, entry);
    drop(table);

    ppv.write_unaligned(base as *mut c_void);
    S_OK
}

fn is_live_process_info(this: *mut c_void) -> bool {
    LIVE_PROCESS_INFOS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(this as usize))
}

unsafe extern "win64" fn proc_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let base = this as usize;
    let mut table = LIVE_PROCESS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get_mut(&base) else {
        return E_INVALIDARG;
    };
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_ICOM_PROCESS_INFO {
        add_ref_u32(&mut entry.refs);
        out.write_unaligned(base as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn proc_add_ref(this: *mut c_void) -> u32 {
    let mut table = LIVE_PROCESS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = table.get_mut(&(this as usize)) {
        add_ref_u32(&mut entry.refs)
    } else {
        0
    }
}

unsafe extern "win64" fn proc_release(this: *mut c_void) -> u32 {
    let removed = {
        let mut table = LIVE_PROCESS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&(this as usize)) else {
            return 0;
        };
        match release_u32(&mut entry.refs) {
            Some(remaining) => return remaining,
            None => table.remove(&(this as usize)),
        }
    };
    drop(removed);
    0
}

unsafe extern "win64" fn proc_get_process_id(this: *mut c_void, out: *mut *const Guid) -> HRESULT {
    let table = LIVE_PROCESS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.process_id.as_ptr().cast()).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe fn proc_borrowed_wide(
    this: *mut c_void,
    out: *mut LPCWSTR,
    select: impl FnOnce(&ProcessInfoEntry) -> Option<&ProcessView>,
) -> HRESULT {
    let table = LIVE_PROCESS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(view) = select(entry) {
        out.write_unaligned(view.as_ptr().cast());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn proc_get_process_name(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    proc_borrowed_wide(this, out, |e| e.process_name.as_ref())
}

unsafe extern "win64" fn proc_get_process_type(this: *mut c_void, out: *mut u32) -> HRESULT {
    let table = LIVE_PROCESS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.process_type).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn proc_get_surrogate_path(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    proc_borrowed_wide(this, out, |e| e.surrogate_path.as_ref())
}

unsafe extern "win64" fn proc_get_service_name(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    proc_borrowed_wide(this, out, |e| e.service_name.as_ref())
}

unsafe extern "win64" fn proc_get_service_params(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    proc_borrowed_wide(this, out, |e| e.service_params.as_ref())
}

unsafe extern "win64" fn proc_get_activate_at_storage(
    this: *mut c_void,
    out: *mut i32,
) -> HRESULT {
    let table = LIVE_PROCESS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.activate_at_storage).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn proc_get_run_as_type(this: *mut c_void, out: *mut u32) -> HRESULT {
    let table = LIVE_PROCESS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.run_as_type).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn proc_get_run_as_user(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    proc_borrowed_wide(this, out, |e| e.run_as_user.as_ref())
}

unsafe extern "win64" fn proc_get_launch_permission(
    this: *mut c_void,
    sd: *mut *mut c_void,
    cb: *mut u32,
) -> HRESULT {
    if !is_live_process_info(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(sd).is_err() || write_guest(cb, 0u32).is_err() {
        return E_POINTER;
    }
    REGDB_E_KEYMISSING
}

unsafe extern "win64" fn proc_get_access_permission(
    this: *mut c_void,
    sd: *mut *mut c_void,
    cb: *mut u32,
) -> HRESULT {
    if !is_live_process_info(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(sd).is_err() || write_guest(cb, 0u32).is_err() {
        return E_POINTER;
    }
    REGDB_E_KEYMISSING
}

unsafe extern "win64" fn proc_get_auth_level(this: *mut c_void, out: *mut u32) -> HRESULT {
    let table = LIVE_PROCESS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<u32>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(level) = entry.auth_level {
        out.write_unaligned(level);
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn proc_get_impersonation_level(
    this: *mut c_void,
    out: *mut u32,
) -> HRESULT {
    if !is_live_process_info(this) {
        return E_INVALIDARG;
    }
    if check(out.cast(), size_of::<u32>(), true).is_err() {
        return E_POINTER;
    }
    E_FAIL
}

unsafe extern "win64" fn proc_get_auth_capabilities(this: *mut c_void, out: *mut u32) -> HRESULT {
    if !is_live_process_info(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0u32).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn proc_get_endpoints(
    this: *mut c_void,
    count: *mut u32,
    endpoints: *mut *mut c_void,
) -> HRESULT {
    if !is_live_process_info(this) {
        return E_INVALIDARG;
    }
    if write_guest(count, 0u32).is_err() || clear_guest_ptr(endpoints).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn proc_get_remote_server_name(
    this: *mut c_void,
    out: *mut LPCWSTR,
) -> HRESULT {
    proc_borrowed_wide(this, out, |e| e.remote_server_name.as_ref())
}

unsafe extern "win64" fn proc_sends_process_events(this: *mut c_void, out: *mut i32) -> HRESULT {
    if !is_live_process_info(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0i32).is_err() {
        return E_POINTER;
    }
    S_OK
}

// ============================================================================
// CComClassInfo (HKCR\CLSID\{clsid})
// Multi-interface shell:
//   [0] +0x00 IComClassInfo       ({000001e1-...})
//   [1] +0x08 IClassClassicInfo   ({000001e2-...})
//   [2] +0x10 IClassClassicInfo2  ({000001df-...})
//   [3] +0x18 IRegistration       ({430be197-...})
// ============================================================================

#[repr(C)]
#[allow(dead_code)]
struct ClassInfoShell {
    vtbls: [*const usize; 4],
}

struct ClassInfoEntry {
    refs: u32,
    _shell: ProcessView,
    configured_clsid: ProcessView,
    implemented_clsid: ProcessView,
    prog_id: Option<ProcessView>,
    class_name: Option<ProcessView>,
    inproc_server32: Option<ProcessView>,
    inproc_handler32: Option<ProcessView>,
    local_server32: Option<ProcessView>,
    remote_server_name: Option<ProcessView>,
    avail_ctx: u32,
    threading_model: Option<u32>,
    app_id: Option<Guid>,
}

static LIVE_CLASS_INFOS: LazyLock<Mutex<HashMap<usize, ClassInfoEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[inline]
fn class_info_base<const SLOT: usize>(this: *mut c_void) -> Option<usize> {
    (this as usize).checked_sub(SLOT * size_of::<usize>())
}

fn class_info_vtbl_primary() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ci_qi::<0> as *const () as usize,
            ci_add_ref::<0> as *const () as usize,
            ci_release::<0> as *const () as usize,
            ci_get_configured_clsid as *const () as usize,
            ci_get_prog_id as *const () as usize,
            ci_get_class_name as *const () as usize,
            ci_get_application as *const () as usize,
            ci_get_class_context as *const () as usize,
            ci_get_custom_activator_count as *const () as usize,
            ci_get_custom_activator_clsids as *const () as usize,
            ci_get_custom_activators as *const () as usize,
            ci_get_type_info as *const () as usize,
            ci_is_complus_configured as *const () as usize,
            ci_must_run_in_client_ctx as *const () as usize,
            ci_get_version_number as *const () as usize,
            ci_lock_unlock as *const () as usize,
            ci_lock_unlock as *const () as usize,
        ]
    })
}

fn class_info_vtbl_classic() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ci_qi::<1> as *const () as usize,
            ci_add_ref::<1> as *const () as usize,
            ci_release::<1> as *const () as usize,
            ci_get_threading_model as *const () as usize,
            ci_get_module_path as *const () as usize,
            ci_get_implemented_clsid as *const () as usize,
            ci_get_process as *const () as usize,
            ci_get_remote_server_name as *const () as usize,
            ci_get_local_server_type as *const () as usize,
            ci_get_surrogate_command_line as *const () as usize,
        ]
    })
}

fn class_info_vtbl_classic2() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ci_qi::<2> as *const () as usize,
            ci_add_ref::<2> as *const () as usize,
            ci_release::<2> as *const () as usize,
            ci_get_server_executable as *const () as usize,
        ]
    })
}

fn class_info_vtbl_registration() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ci_qi::<3> as *const () as usize,
            ci_add_ref::<3> as *const () as usize,
            ci_release::<3> as *const () as usize,
            ci_reg_get_source as *const () as usize,
            ci_reg_get_deploying_package_name as *const () as usize,
            ci_reg_get_has_verified_machine_scope as *const () as usize,
        ]
    })
}

fn class_info_slot_for_iid(iid: Guid) -> Option<usize> {
    if iid == IID_IUnknown || iid == IID_ICOM_CLASS_INFO {
        Some(0)
    } else if iid == IID_ICLASS_CLASSIC_INFO {
        Some(1)
    } else if iid == IID_ICLASS_CLASSIC_INFO2 {
        Some(2)
    } else if iid == IID_IREGISTRATION {
        Some(3)
    } else {
        None
    }
}

fn parse_com_threading_model(raw: Option<&str>, has_inproc: bool) -> Option<u32> {
    match raw.map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("Apartment") => Some(THREADING_APARTMENT),
        Some(s) if s.eq_ignore_ascii_case("Free") => Some(THREADING_FREE),
        Some(s) if s.eq_ignore_ascii_case("Both") => Some(THREADING_BOTH),
        Some(s) if s.eq_ignore_ascii_case("Neutral") => Some(THREADING_NEUTRAL),
        Some(s) if s.eq_ignore_ascii_case("Single") => Some(THREADING_SINGLE),
        None if has_inproc => Some(THREADING_SINGLE),
        _ => None,
    }
}

unsafe fn lookup_class_info(clsid: Guid, riid: Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(slot) = class_info_slot_for_iid(riid) else {
        return E_NOINTERFACE;
    };
    if clsid == Guid::ZERO {
        return REGDB_E_CLASSNOTREG;
    }
    let clsid_str = format_guid_braced(&clsid);
    let key_path = format!(r"CLSID\{clsid_str}");
    let Some(key) = reg_open_read(HKEY_CLASSES_ROOT, &key_path) else {
        return REGDB_E_CLASSNOTREG;
    };

    let class_name = reg_query_string_value(key.0, None);
    let prog_id = reg_query_subkey_default(key.0, "ProgID");
    let treat_as = reg_query_subkey_guid(key.0, "TreatAs");
    let app_id = reg_query_guid_value(key.0, Some("AppID"));

    let mut avail_ctx: u32 = 0;
    let (inproc_server32, threading_model) = if let Some(inproc) = reg_open_read(key.0, "InprocServer32") {
        let path = reg_query_string_value(inproc.0, None);
        let has_path = path.as_deref().is_some_and(|s| !s.is_empty());
        if has_path {
            avail_ctx |= CLSCTX_INPROC_SERVER;
        }
        let tm = match reg_query_string_checked(inproc.0, Some("ThreadingModel"), MAX_REG_BYTES) {
            Ok(raw) => parse_com_threading_model(raw.as_deref(), has_path),
            Err(_) => None,
        };
        (path, tm)
    } else {
        (None, None)
    };

    let inproc_handler32 = reg_query_subkey_default(key.0, "InprocHandler32");
    if inproc_handler32.as_deref().is_some_and(|s| !s.is_empty()) {
        avail_ctx |= CLSCTX_INPROC_HANDLER;
    }

    let local_server32 = reg_query_subkey_default(key.0, "LocalServer32");
    if local_server32.as_deref().is_some_and(|s| !s.is_empty()) {
        avail_ctx |= CLSCTX_LOCAL_SERVER;
    }
    drop(key);

    let remote_server_name = if let Some(aid) = app_id {
        let app_path = format!(r"AppID\{}", format_guid_braced(&aid));
        reg_open_read(HKEY_CLASSES_ROOT, &app_path)
            .and_then(|ak| reg_query_string_value(ak.0, Some("RemoteServerName")))
    } else {
        None
    };
    if remote_server_name.as_deref().is_some_and(|s| !s.is_empty()) {
        avail_ctx |= CLSCTX_REMOTE_SERVER;
    }

    if LIVE_CLASS_INFOS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len()
        >= MAX_LIVE_OBJECTS
    {
        return E_OUTOFMEMORY;
    }

    let Some(shell) = ProcessView::new(size_of::<ClassInfoShell>()) else {
        return E_OUTOFMEMORY;
    };
    let base = shell.as_ptr() as usize;
    shell.as_ptr().cast::<ClassInfoShell>().write_unaligned(ClassInfoShell {
        vtbls: [
            class_info_vtbl_primary(),
            class_info_vtbl_classic(),
            class_info_vtbl_classic2(),
            class_info_vtbl_registration(),
        ],
    });

    let Ok(configured_clsid) = alloc_guid_view(clsid) else {
        return E_OUTOFMEMORY;
    };
    let Ok(implemented_clsid) = alloc_guid_view(treat_as.unwrap_or(clsid)) else {
        return E_OUTOFMEMORY;
    };
    let Ok(prog_id) = alloc_opt_wide_view(prog_id.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(class_name) = alloc_opt_wide_view(class_name.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(inproc_server32) = alloc_opt_wide_view(inproc_server32.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(inproc_handler32) = alloc_opt_wide_view(inproc_handler32.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(local_server32) = alloc_opt_wide_view(local_server32.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(remote_server_name) = alloc_opt_wide_view(remote_server_name.as_deref()) else {
        return E_OUTOFMEMORY;
    };

    let entry = ClassInfoEntry {
        refs: 1,
        _shell: shell,
        configured_clsid,
        implemented_clsid,
        prog_id,
        class_name,
        inproc_server32,
        inproc_handler32,
        local_server32,
        remote_server_name,
        avail_ctx,
        threading_model,
        app_id,
    };

    let mut table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    if table.len() >= MAX_LIVE_OBJECTS || table.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    table.insert(base, entry);
    drop(table);

    ppv.write_unaligned((base + slot * size_of::<usize>()) as *mut c_void);
    S_OK
}

fn is_live_class_info<const SLOT: usize>(this: *mut c_void) -> bool {
    let Some(base) = class_info_base::<SLOT>(this) else {
        return false;
    };
    LIVE_CLASS_INFOS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&base)
}

unsafe extern "win64" fn ci_qi<const SLOT: usize>(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = class_info_base::<SLOT>(this) else {
        return E_INVALIDARG;
    };
    let mut table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get_mut(&base) else {
        return E_INVALIDARG;
    };
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    let Some(target_slot) = class_info_slot_for_iid(iid) else {
        return E_NOINTERFACE;
    };
    add_ref_u32(&mut entry.refs);
    out.write_unaligned((base + target_slot * size_of::<usize>()) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn ci_add_ref<const SLOT: usize>(this: *mut c_void) -> u32 {
    let Some(base) = class_info_base::<SLOT>(this) else {
        return 0;
    };
    let mut table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = table.get_mut(&base) {
        add_ref_u32(&mut entry.refs)
    } else {
        0
    }
}

unsafe extern "win64" fn ci_release<const SLOT: usize>(this: *mut c_void) -> u32 {
    let Some(base) = class_info_base::<SLOT>(this) else {
        return 0;
    };
    let removed = {
        let mut table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return 0;
        };
        match release_u32(&mut entry.refs) {
            Some(remaining) => return remaining,
            None => table.remove(&base),
        }
    };
    drop(removed);
    0
}

unsafe extern "win64" fn ci_get_configured_clsid(
    this: *mut c_void,
    out: *mut *const Guid,
) -> HRESULT {
    let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.configured_clsid.as_ptr().cast()).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn ci_get_prog_id(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(view) = entry.prog_id.as_ref() {
        out.write_unaligned(view.as_ptr().cast());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn ci_get_class_name(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(view) = entry.class_name.as_ref() {
        out.write_unaligned(view.as_ptr().cast());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn ci_get_application(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !is_live_class_info::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() || read_guest_guid(riid).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ci_get_class_context(
    this: *mut c_void,
    requested: u32,
    out: *mut u32,
) -> HRESULT {
    let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.avail_ctx & requested).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn ci_get_custom_activator_count(
    this: *mut c_void,
    _stage: u32,
    out: *mut u32,
) -> HRESULT {
    if !is_live_class_info::<0>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0u32).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn ci_get_custom_activator_clsids(
    this: *mut c_void,
    _stage: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_class_info::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ci_get_custom_activators(
    this: *mut c_void,
    _stage: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_class_info::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ci_get_type_info(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_class_info::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() || read_guest_guid(riid).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ci_is_complus_configured(this: *mut c_void, out: *mut i32) -> HRESULT {
    if !is_live_class_info::<0>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0i32).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn ci_must_run_in_client_ctx(this: *mut c_void, out: *mut i32) -> HRESULT {
    if !is_live_class_info::<0>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0i32).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn ci_get_version_number(
    this: *mut c_void,
    ms: *mut u32,
    ls: *mut u32,
) -> HRESULT {
    if !is_live_class_info::<0>(this) {
        return E_INVALIDARG;
    }
    if check(ms.cast(), size_of::<u32>(), true).is_err()
        || check(ls.cast(), size_of::<u32>(), true).is_err()
    {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ci_lock_unlock(this: *mut c_void) -> HRESULT {
    if is_live_class_info::<0>(this) {
        E_NOTIMPL
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn ci_get_threading_model(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(base) = class_info_base::<1>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<u32>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(tm) = entry.threading_model {
        out.write_unaligned(tm);
        S_OK
    } else {
        REGDB_E_INVALIDVALUE
    }
}

unsafe extern "win64" fn ci_get_module_path(
    this: *mut c_void,
    clsctx: u32,
    out: *mut LPCWSTR,
) -> HRESULT {
    let Some(base) = class_info_base::<1>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    // Retail combase.dll 0x55a46 requires a single CLSCTX power-of-two bit.
    if clsctx == 0 || (clsctx & (clsctx - 1)) != 0 {
        return E_FAIL;
    }
    if (entry.avail_ctx & clsctx) == 0 {
        return E_FAIL;
    }
    let view = match clsctx {
        CLSCTX_INPROC_SERVER => entry.inproc_server32.as_ref(),
        CLSCTX_INPROC_HANDLER => entry.inproc_handler32.as_ref(),
        CLSCTX_LOCAL_SERVER => entry.local_server32.as_ref(),
        _ => None,
    };
    if let Some(v) = view {
        out.write_unaligned(v.as_ptr().cast());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn ci_get_implemented_clsid(
    this: *mut c_void,
    out: *mut *const Guid,
) -> HRESULT {
    let Some(base) = class_info_base::<1>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.implemented_clsid.as_ptr().cast()).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn ci_get_process(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = class_info_base::<1>(this) else {
        return E_INVALIDARG;
    };
    let app_id = {
        let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get(&base) else {
            return E_INVALIDARG;
        };
        entry.app_id
    };
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    match app_id {
        Some(aid) => create_process_info(aid, iid, out),
        None => E_FAIL,
    }
}

unsafe extern "win64" fn ci_get_remote_server_name(
    this: *mut c_void,
    out: *mut LPCWSTR,
) -> HRESULT {
    let Some(base) = class_info_base::<1>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(view) = entry.remote_server_name.as_ref() {
        out.write_unaligned(view.as_ptr().cast());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn ci_get_local_server_type(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(base) = class_info_base::<1>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<u32>(), true).is_err() {
        return E_POINTER;
    }
    if entry.local_server32.is_some() {
        out.write_unaligned(LOCAL_SERVER_TYPE_32);
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn ci_get_surrogate_command_line(
    this: *mut c_void,
    out: *mut LPCWSTR,
) -> HRESULT {
    if !is_live_class_info::<1>(this) {
        return E_INVALIDARG;
    }
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    E_FAIL
}

unsafe extern "win64" fn ci_get_server_executable(
    this: *mut c_void,
    out: *mut LPCWSTR,
) -> HRESULT {
    let Some(base) = class_info_base::<2>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_CLASS_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(view) = entry.local_server32.as_ref() {
        out.write_unaligned(view.as_ptr().cast());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn ci_reg_get_source(this: *mut c_void, out: *mut u32) -> HRESULT {
    if !is_live_class_info::<3>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, REGISTRATION_SOURCE_SYSTEM_REGISTRY).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn ci_reg_get_deploying_package_name(
    this: *mut c_void,
    out: *mut usize,
) -> HRESULT {
    if !is_live_class_info::<3>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0usize).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn ci_reg_get_has_verified_machine_scope(
    this: *mut c_void,
    out: *mut i32,
) -> HRESULT {
    if !is_live_class_info::<3>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 1i32).is_err() {
        return E_POINTER;
    }
    S_OK
}

// ============================================================================
// CRuntimeClassInfo (WinRT Activation Store + builtin WinRT server catalog)
// Multi-interface shell:
//   [0] +0x00 IComClassInfo           ({000001e1-...})
//   [1] +0x08 IClassClassicInfo       ({000001e2-...})
//   [2] +0x10 IWinRTRuntimeClassInfo  ({3ca31250-...})
//   [3] +0x18 IRegistration           ({430be197-...})
// ============================================================================

#[repr(C)]
#[allow(dead_code)]
struct RuntimeClassInfoShell {
    vtbls: [*const usize; 4],
}

struct RuntimeClassInfoEntry {
    refs: u32,
    _shell: ProcessView,
    class_id: String,
    class_name_wide: ProcessView,
    dll_path: Option<ProcessView>,
    server_name: Option<ProcessView>,
    clsid: Option<ProcessView>,
    activation_type: u32,
    threading_type: u32,
    trust_level: u32,
    registration_scope: u32,
}

static LIVE_RUNTIME_INFOS: LazyLock<Mutex<HashMap<usize, RuntimeClassInfoEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[inline]
fn rt_info_base<const SLOT: usize>(this: *mut c_void) -> Option<usize> {
    (this as usize).checked_sub(SLOT * size_of::<usize>())
}

fn rt_info_slot_for_iid(iid: Guid) -> Option<usize> {
    if iid == IID_IUnknown || iid == IID_ICOM_CLASS_INFO {
        Some(0)
    } else if iid == IID_ICLASS_CLASSIC_INFO {
        Some(1)
    } else if iid == IID_IWINRT_RUNTIME_CLASS_INFO {
        Some(2)
    } else if iid == IID_IREGISTRATION {
        Some(3)
    } else {
        None
    }
}

fn rt_info_vtbl_class_info() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rt_qi::<0> as *const () as usize,
            rt_add_ref::<0> as *const () as usize,
            rt_release::<0> as *const () as usize,
            rt_get_configured_clsid as *const () as usize,
            rt_get_prog_id as *const () as usize,
            rt_get_class_name as *const () as usize,
            rt_get_application as *const () as usize,
            rt_get_class_context as *const () as usize,
            rt_get_custom_activator_count as *const () as usize,
            rt_get_custom_activator_clsids as *const () as usize,
            rt_get_custom_activators as *const () as usize,
            rt_get_type_info as *const () as usize,
            rt_is_complus_configured as *const () as usize,
            rt_must_run_in_client_ctx as *const () as usize,
            rt_get_version_number as *const () as usize,
            rt_lock_unlock as *const () as usize,
            rt_lock_unlock as *const () as usize,
        ]
    })
}

fn rt_info_vtbl_classic() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rt_qi::<1> as *const () as usize,
            rt_add_ref::<1> as *const () as usize,
            rt_release::<1> as *const () as usize,
            rt_classic_get_threading_model as *const () as usize,
            rt_classic_get_module_path as *const () as usize,
            rt_classic_get_implemented_clsid as *const () as usize,
            rt_classic_get_process as *const () as usize,
            rt_classic_fail_wide as *const () as usize,
            rt_classic_fail_u32 as *const () as usize,
            rt_classic_fail_wide as *const () as usize,
        ]
    })
}

fn rt_info_vtbl_winrt() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rt_qi::<2> as *const () as usize,
            rt_add_ref::<2> as *const () as usize,
            rt_release::<2> as *const () as usize,
            rt_get_activatable_class_id as *const () as usize,
            rt_get_activation_type as *const () as usize,
            rt_get_dll_path as *const () as usize,
            rt_get_server_name as *const () as usize,
            rt_get_threading_model as *const () as usize,
            rt_get_trust_level as *const () as usize,
            rt_get_registration_scope as *const () as usize,
            rt_get_execution_package_name as *const () as usize,
            rt_get_server_info as *const () as usize,
            rt_get_activate_as_user as *const () as usize,
            rt_get_activate_in_shared_broker as *const () as usize,
            rt_get_activate_in_broker_medium_il as *const () as usize,
            rt_get_attributes as *const () as usize,
            rt_get_permissions as *const () as usize,
        ]
    })
}

fn rt_info_vtbl_registration() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rt_qi::<3> as *const () as usize,
            rt_add_ref::<3> as *const () as usize,
            rt_release::<3> as *const () as usize,
            rt_reg_get_source as *const () as usize,
            rt_reg_get_deploying_package_name as *const () as usize,
            rt_reg_get_has_verified_machine_scope as *const () as usize,
        ]
    })
}

struct WinRtClassRecord {
    dll_path: Option<String>,
    server_name: Option<String>,
    clsid: Option<Guid>,
    activation_type: u32,
    threading_type: u32,
    trust_level: u32,
    registration_scope: u32,
}

unsafe fn lookup_winrt_registry_record(
    root: HANDLE,
    class_id: &str,
    scope: u32,
) -> Result<Option<WinRtClassRecord>, HRESULT> {
    if !is_valid_reg_component(class_id) {
        return Ok(None);
    }
    let subkey = format!(r"SOFTWARE\Microsoft\WindowsRuntime\ActivatableClassId\{class_id}");
    let Some(key) = reg_open_read(root, &subkey) else {
        return Ok(None);
    };
    let activation_type = reg_query_dword_checked(key.0, "ActivationType")?
        .unwrap_or(WINRT_ACTIVATION_INPROCESS);
    if activation_type > WINRT_ACTIVATION_OUTOFPROCESS {
        return Err(REGDB_E_INVALIDVALUE);
    }
    let threading_type = reg_query_dword_checked(key.0, "Threading")?.unwrap_or(WINRT_THREADING_BOTH);
    if threading_type > WINRT_THREADING_MTA {
        return Err(REGDB_E_INVALIDVALUE);
    }
    let trust_level = reg_query_dword_checked(key.0, "TrustLevel")?.unwrap_or(0);
    if trust_level > 2 {
        return Err(REGDB_E_INVALIDVALUE);
    }
    let dll_path = if activation_type == WINRT_ACTIVATION_INPROCESS {
        reg_query_string_checked(key.0, Some("DllPath"), MAX_REG_BYTES)?
    } else {
        None
    };
    let server_name = if activation_type == WINRT_ACTIVATION_OUTOFPROCESS {
        reg_query_string_checked(key.0, Some("Server"), MAX_REG_BYTES)?
    } else {
        None
    };
    let clsid = match reg_query_string_checked(key.0, Some("CLSID"), MAX_GUID_REG_BYTES)? {
        Some(s) if !s.is_empty() => Some(parse_non_null_braced_guid(&s).ok_or(REGDB_E_INVALIDVALUE)?),
        _ => None,
    };
    Ok(Some(WinRtClassRecord {
        dll_path,
        server_name,
        clsid,
        activation_type,
        threading_type,
        trust_level,
        registration_scope: scope,
    }))
}

fn lookup_builtin_winrt_record(class_id: &str) -> Option<WinRtClassRecord> {
    let dll = match class_id {
        "Windows.Foundation.PropertyValue" | "Windows.Foundation.Uri" => "combase.dll",
        "Windows.Foundation.Metadata.ApiInformation" => "wintypes.dll",
        _ => registration::dll_server(class_id).map(|(name, _)| name)?,
    };
    Some(WinRtClassRecord {
        dll_path: Some(format!("{SYSTEM_DIR}\\{dll}")),
        server_name: None,
        clsid: None,
        activation_type: WINRT_ACTIVATION_INPROCESS,
        threading_type: WINRT_THREADING_BOTH,
        trust_level: 0,
        registration_scope: WINRT_SCOPE_PER_MACHINE,
    })
}

unsafe fn lookup_runtime_class_info(
    class_id: &str,
    riid: Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(slot) = rt_info_slot_for_iid(riid) else {
        return E_NOINTERFACE;
    };

    let record = match lookup_winrt_registry_record(
        HKEY_LOCAL_MACHINE,
        class_id,
        WINRT_SCOPE_PER_MACHINE,
    ) {
        Ok(Some(rec)) => rec,
        Ok(None) => match lookup_winrt_registry_record(
            HKEY_CURRENT_USER,
            class_id,
            WINRT_SCOPE_PER_USER,
        ) {
            Ok(Some(rec)) => rec,
            Ok(None) => match lookup_builtin_winrt_record(class_id) {
                Some(rec) => rec,
                None => return REGDB_E_CLASSNOTREG,
            },
            Err(hr) => return hr,
        },
        Err(hr) => return hr,
    };

    if LIVE_RUNTIME_INFOS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len()
        >= MAX_LIVE_OBJECTS
    {
        return E_OUTOFMEMORY;
    }

    let Some(shell) = ProcessView::new(size_of::<RuntimeClassInfoShell>()) else {
        return E_OUTOFMEMORY;
    };
    let base = shell.as_ptr() as usize;
    shell
        .as_ptr()
        .cast::<RuntimeClassInfoShell>()
        .write_unaligned(RuntimeClassInfoShell {
            vtbls: [
                rt_info_vtbl_class_info(),
                rt_info_vtbl_classic(),
                rt_info_vtbl_winrt(),
                rt_info_vtbl_registration(),
            ],
        });

    let Ok(class_name_wide) = alloc_wide_view(class_id) else {
        return E_OUTOFMEMORY;
    };
    let Ok(dll_path) = alloc_opt_wide_view(record.dll_path.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let Ok(server_name) = alloc_opt_wide_view(record.server_name.as_deref()) else {
        return E_OUTOFMEMORY;
    };
    let clsid = match record.clsid {
        Some(g) => match alloc_guid_view(g) {
            Ok(v) => Some(v),
            Err(hr) => return hr,
        },
        None => None,
    };

    let entry = RuntimeClassInfoEntry {
        refs: 1,
        _shell: shell,
        class_id: class_id.to_string(),
        class_name_wide,
        dll_path,
        server_name,
        clsid,
        activation_type: record.activation_type,
        threading_type: record.threading_type,
        trust_level: record.trust_level,
        registration_scope: record.registration_scope,
    };

    let mut table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    if table.len() >= MAX_LIVE_OBJECTS || table.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    table.insert(base, entry);
    drop(table);

    ppv.write_unaligned((base + slot * size_of::<usize>()) as *mut c_void);
    S_OK
}

fn is_live_runtime_info<const SLOT: usize>(this: *mut c_void) -> bool {
    let Some(base) = rt_info_base::<SLOT>(this) else {
        return false;
    };
    LIVE_RUNTIME_INFOS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&base)
}

unsafe extern "win64" fn rt_qi<const SLOT: usize>(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = rt_info_base::<SLOT>(this) else {
        return E_INVALIDARG;
    };
    let mut table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get_mut(&base) else {
        return E_INVALIDARG;
    };
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    let Some(target_slot) = rt_info_slot_for_iid(iid) else {
        return E_NOINTERFACE;
    };
    add_ref_u32(&mut entry.refs);
    out.write_unaligned((base + target_slot * size_of::<usize>()) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn rt_add_ref<const SLOT: usize>(this: *mut c_void) -> u32 {
    let Some(base) = rt_info_base::<SLOT>(this) else {
        return 0;
    };
    let mut table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = table.get_mut(&base) {
        add_ref_u32(&mut entry.refs)
    } else {
        0
    }
}

unsafe extern "win64" fn rt_release<const SLOT: usize>(this: *mut c_void) -> u32 {
    let Some(base) = rt_info_base::<SLOT>(this) else {
        return 0;
    };
    let removed = {
        let mut table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return 0;
        };
        match release_u32(&mut entry.refs) {
            Some(remaining) => return remaining,
            None => table.remove(&base),
        }
    };
    drop(removed);
    0
}

unsafe extern "win64" fn rt_get_configured_clsid(
    this: *mut c_void,
    out: *mut *const Guid,
) -> HRESULT {
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<*const Guid>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(g) = entry.clsid.as_ref() {
        out.write_unaligned(g.as_ptr().cast());
        S_OK
    } else {
        E_NOTIMPL
    }
}

unsafe extern "win64" fn rt_get_prog_id(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    if !is_live_runtime_info::<0>(this) {
        return E_INVALIDARG;
    }
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn rt_get_class_name(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.class_name_wide.as_ptr().cast()).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_application(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_runtime_info::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() || read_guest_guid(riid).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn rt_get_class_context(
    this: *mut c_void,
    requested: u32,
    out: *mut u32,
) -> HRESULT {
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(this as usize)) else {
        return E_INVALIDARG;
    };
    let avail = if entry.activation_type == WINRT_ACTIVATION_OUTOFPROCESS {
        CLSCTX_LOCAL_SERVER
    } else {
        CLSCTX_INPROC_SERVER
    };
    if write_guest(out, avail & requested).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_custom_activator_count(
    this: *mut c_void,
    _stage: u32,
    out: *mut u32,
) -> HRESULT {
    if !is_live_runtime_info::<0>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0u32).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_custom_activator_clsids(
    this: *mut c_void,
    _stage: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_runtime_info::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn rt_get_custom_activators(
    this: *mut c_void,
    _stage: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_runtime_info::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn rt_get_type_info(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_runtime_info::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() || read_guest_guid(riid).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn rt_is_complus_configured(this: *mut c_void, out: *mut i32) -> HRESULT {
    if !is_live_runtime_info::<0>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0i32).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_must_run_in_client_ctx(this: *mut c_void, out: *mut i32) -> HRESULT {
    if !is_live_runtime_info::<0>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0i32).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_version_number(
    this: *mut c_void,
    ms: *mut u32,
    ls: *mut u32,
) -> HRESULT {
    if !is_live_runtime_info::<0>(this) {
        return E_INVALIDARG;
    }
    if check(ms.cast(), size_of::<u32>(), true).is_err()
        || check(ls.cast(), size_of::<u32>(), true).is_err()
    {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn rt_lock_unlock(this: *mut c_void) -> HRESULT {
    if is_live_runtime_info::<0>(this) {
        E_NOTIMPL
    } else {
        E_INVALIDARG
    }
}

// Retail CRuntimeClassInfo::GetThreadingModel(ThreadingModel*) 0x218a00:
// WinRT BOTH(0) -> COM BothThreaded(3); STA(1) -> ApartmentThreaded(0); MTA(2) -> FreeThreaded(1).
unsafe extern "win64" fn rt_classic_get_threading_model(
    this: *mut c_void,
    out: *mut u32,
) -> HRESULT {
    let Some(base) = rt_info_base::<1>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<u32>(), true).is_err() {
        return E_POINTER;
    }
    let com_model = match entry.threading_type {
        WINRT_THREADING_BOTH => THREADING_BOTH,
        WINRT_THREADING_STA => THREADING_APARTMENT,
        WINRT_THREADING_MTA => THREADING_FREE,
        _ => return REGDB_E_INVALIDVALUE,
    };
    out.write_unaligned(com_model);
    S_OK
}

unsafe extern "win64" fn rt_classic_get_module_path(
    this: *mut c_void,
    clsctx: u32,
    out: *mut LPCWSTR,
) -> HRESULT {
    let Some(base) = rt_info_base::<1>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    if clsctx != CLSCTX_INPROC_SERVER {
        return E_FAIL;
    }
    if entry.activation_type != WINRT_ACTIVATION_INPROCESS {
        return E_FAIL;
    }
    if let Some(view) = entry.dll_path.as_ref() {
        out.write_unaligned(view.as_ptr().cast());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn rt_classic_get_implemented_clsid(
    this: *mut c_void,
    out: *mut *const Guid,
) -> HRESULT {
    let Some(base) = rt_info_base::<1>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<*const Guid>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(g) = entry.clsid.as_ref() {
        out.write_unaligned(g.as_ptr().cast());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn rt_classic_get_process(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_runtime_info::<1>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() || read_guest_guid(riid).is_err() {
        return E_POINTER;
    }
    E_FAIL
}

unsafe extern "win64" fn rt_classic_fail_wide(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    if !is_live_runtime_info::<1>(this) {
        return E_INVALIDARG;
    }
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    E_FAIL
}

unsafe extern "win64" fn rt_classic_fail_u32(this: *mut c_void, out: *mut u32) -> HRESULT {
    if !is_live_runtime_info::<1>(this) {
        return E_INVALIDARG;
    }
    if check(out.cast(), size_of::<u32>(), true).is_err() {
        return E_POINTER;
    }
    E_FAIL
}

// IWinRTRuntimeClassInfo methods (slot 2)
unsafe extern "win64" fn rt_get_activatable_class_id(
    this: *mut c_void,
    out: *mut usize,
) -> HRESULT {
    let Some(base) = rt_info_base::<2>(this) else {
        return E_INVALIDARG;
    };
    let name = {
        let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get(&base) else {
            return E_INVALIDARG;
        };
        entry.class_id.clone()
    };
    if write_guest(out, 0usize).is_err() {
        return E_POINTER;
    }
    match rust_to_hstring(&name) {
        Ok(h) => {
            out.write_unaligned(h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn rt_get_activation_type(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(base) = rt_info_base::<2>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.activation_type).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_dll_path(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    let Some(base) = rt_info_base::<2>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(view) = entry.dll_path.as_ref() {
        out.write_unaligned(view.as_ptr().cast());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn rt_get_server_name(this: *mut c_void, out: *mut LPCWSTR) -> HRESULT {
    let Some(base) = rt_info_base::<2>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if check(out.cast(), size_of::<LPCWSTR>(), true).is_err() {
        return E_POINTER;
    }
    if let Some(view) = entry.server_name.as_ref() {
        out.write_unaligned(view.as_ptr().cast());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn rt_get_threading_model(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(base) = rt_info_base::<2>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.threading_type).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_trust_level(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(base) = rt_info_base::<2>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.trust_level).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_registration_scope(this: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(base) = rt_info_base::<2>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    if write_guest(out, entry.registration_scope).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_execution_package_name(
    this: *mut c_void,
    out: *mut usize,
) -> HRESULT {
    if !is_live_runtime_info::<2>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0usize).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_server_info(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_runtime_info::<2>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn rt_get_activate_as_user(this: *mut c_void, out: *mut u32) -> HRESULT {
    if !is_live_runtime_info::<2>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0u32).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_activate_in_shared_broker(
    this: *mut c_void,
    out: *mut i32,
) -> HRESULT {
    if !is_live_runtime_info::<2>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0i32).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_activate_in_broker_medium_il(
    this: *mut c_void,
    out: *mut i32,
) -> HRESULT {
    if !is_live_runtime_info::<2>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0i32).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_get_attributes(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_runtime_info::<2>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() || read_guest_guid(riid).is_err() {
        return E_POINTER;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn rt_get_permissions(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !is_live_runtime_info::<2>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn rt_reg_get_source(this: *mut c_void, out: *mut u32) -> HRESULT {
    if !is_live_runtime_info::<3>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, REGISTRATION_SOURCE_SYSTEM_REGISTRY).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_reg_get_deploying_package_name(
    this: *mut c_void,
    out: *mut usize,
) -> HRESULT {
    if !is_live_runtime_info::<3>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out, 0usize).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rt_reg_get_has_verified_machine_scope(
    this: *mut c_void,
    out: *mut i32,
) -> HRESULT {
    let Some(base) = rt_info_base::<3>(this) else {
        return E_INVALIDARG;
    };
    let is_machine = {
        let table = LIVE_RUNTIME_INFOS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get(&base) else {
            return E_INVALIDARG;
        };
        i32::from(entry.registration_scope == WINRT_SCOPE_PER_MACHINE)
    };
    if write_guest(out, is_machine).is_err() {
        return E_POINTER;
    }
    S_OK
}

// ============================================================================
// CComCatalog singleton
// Multi-interface shell:
//   [0] +0x00 IComCatalog               ({000001e0-...})
//   [1] +0x08 IComCatalogSCM            ({000001fd-...})
//   [2] +0x10 IComCatalogInternal       ({a6304910-...})
//   [3] +0x18 IComCatalog2              ({000001fa-...})
//   [4] +0x20 IComCatalog2Internal      ({3310dab4-...})
//   [5] +0x28 IWinRTCatalogInternal     ({22de7513-...})
//   [6] +0x30 IComCatalogSettings       ({000001ff-...})
//   [7] +0x38 IComCatalogTreatAsClass   ({e6a49338-...})
//   [8] +0x40 ITypeLibCatalogInternal   ({e085ad58-...})
// ============================================================================

#[repr(C)]
#[allow(dead_code)]
struct CatalogShell {
    vtbls: [*const usize; 9],
}

struct CatalogSingleton {
    _shell: ProcessView,
    base: usize,
}

static CATALOG_SINGLETON: Mutex<Option<CatalogSingleton>> = Mutex::new(None);
static CATALOG_REFS: AtomicU32 = AtomicU32::new(1);

fn catalog_slot_for_iid(iid: Guid) -> Option<usize> {
    if iid == IID_IUnknown || iid == IID_ICOM_CATALOG {
        Some(0)
    } else if iid == IID_ICOM_CATALOG_SCM {
        Some(1)
    } else if iid == IID_ICOM_CATALOG_INTERNAL {
        Some(2)
    } else if iid == IID_ICOM_CATALOG2 {
        Some(3)
    } else if iid == IID_ICOM_CATALOG2_INTERNAL {
        Some(4)
    } else if iid == IID_IWINRT_CATALOG_INTERNAL {
        Some(5)
    } else if iid == IID_ICOM_CATALOG_SETTINGS {
        Some(6)
    } else if iid == IID_ICOM_CATALOG_TREAT_AS_CLASS {
        Some(7)
    } else if iid == IID_ITYPELIB_CATALOG_INTERNAL {
        Some(8)
    } else {
        None
    }
}

fn ensure_catalog_singleton() -> Result<usize, HRESULT> {
    let mut slot = CATALOG_SINGLETON.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = slot.as_ref() {
        return Ok(existing.base);
    }
    let shell = ProcessView::new(size_of::<CatalogShell>()).ok_or(E_OUTOFMEMORY)?;
    let base = shell.as_ptr() as usize;
    unsafe {
        shell.as_ptr().cast::<CatalogShell>().write_unaligned(CatalogShell {
            vtbls: [
                cat_vtbl_icom_catalog(),
                cat_vtbl_icom_catalog_scm(),
                cat_vtbl_icom_catalog_internal(),
                cat_vtbl_icom_catalog2(),
                cat_vtbl_icom_catalog2_internal(),
                cat_vtbl_iwinrt_catalog_internal(),
                cat_vtbl_icom_catalog_settings(),
                cat_vtbl_icom_catalog_treat_as(),
                cat_vtbl_itypelib_catalog_internal(),
            ],
        });
    }
    *slot = Some(CatalogSingleton { _shell: shell, base });
    Ok(base)
}

fn verify_catalog_this<const SLOT: usize>(this: *mut c_void) -> bool {
    let Some(base) = (this as usize).checked_sub(SLOT * size_of::<usize>()) else {
        return false;
    };
    let slot = CATALOG_SINGLETON.lock().unwrap_or_else(|e| e.into_inner());
    slot.as_ref().is_some_and(|s| s.base == base)
}

fn catalog_add_ref_inner() -> u32 {
    let mut cur = CATALOG_REFS.load(Ordering::Relaxed);
    loop {
        let next = cur.saturating_add(1).max(1);
        match CATALOG_REFS.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(actual) => cur = actual,
        }
    }
}

fn catalog_release_inner() -> u32 {
    let mut cur = CATALOG_REFS.load(Ordering::Relaxed);
    loop {
        // Singleton stays alive across guest over-release (floor = 1)
        // and stays pinned if refcount saturated at u32::MAX.
        if cur <= 1 || cur == u32::MAX {
            return cur.max(1);
        }
        let next = cur - 1;
        match CATALOG_REFS.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(actual) => cur = actual,
        }
    }
}

unsafe extern "win64" fn cat_qi<const SLOT: usize>(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<SLOT>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out).is_err() {
        return E_POINTER;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    let Ok(base) = ensure_catalog_singleton() else {
        return E_OUTOFMEMORY;
    };
    let Some(target_slot) = catalog_slot_for_iid(iid) else {
        return E_NOINTERFACE;
    };
    catalog_add_ref_inner();
    out.write_unaligned((base + target_slot * size_of::<usize>()) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn cat_add_ref<const SLOT: usize>(this: *mut c_void) -> u32 {
    if !verify_catalog_this::<SLOT>(this) {
        return 0;
    }
    catalog_add_ref_inner()
}

unsafe extern "win64" fn cat_release<const SLOT: usize>(this: *mut c_void) -> u32 {
    if !verify_catalog_this::<SLOT>(this) {
        return 0;
    }
    catalog_release_inner()
}

unsafe fn lookup_class_info_from_progid(
    progid_ptr: LPCWSTR,
    riid: Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Ok(progid) = read_guest_wide(progid_ptr, MAX_REG_KEY_CHARS) else {
        return E_INVALIDARG;
    };
    if !is_valid_reg_component(&progid) {
        return E_INVALIDARG;
    }
    let clsid_key = format!(r"{progid}\CLSID");
    let Some(clsid) = reg_query_subkey_guid(HKEY_CLASSES_ROOT, &clsid_key) else {
        return REGDB_E_CLASSNOTREG;
    };
    lookup_class_info(clsid, riid, ppv)
}

unsafe fn lookup_proxy_stub_clsid(iid: Guid, out_clsid: *mut Guid) -> HRESULT {
    if iid == Guid::ZERO {
        return REGDB_E_IIDNOTREG;
    }
    let key = format!(r"Interface\{}\ProxyStubClsid32", format_guid_braced(&iid));
    let Some(clsid) = reg_query_subkey_guid(HKEY_CLASSES_ROOT, &key) else {
        return REGDB_E_IIDNOTREG;
    };
    out_clsid.write_unaligned(clsid);
    S_OK
}

// --- IComCatalog (slot 0) ---

unsafe extern "win64" fn cat0_get_class_info(
    this: *mut c_void,
    clsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(clsid) = read_guest_guid(clsid) else {
        return E_POINTER;
    };
    let Ok(riid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    lookup_class_info(clsid, riid, ppv)
}

unsafe extern "win64" fn cat0_get_process_info(
    this: *mut c_void,
    guid_proc: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(appid) = read_guest_guid(guid_proc) else {
        return E_POINTER;
    };
    let Ok(riid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    create_process_info(appid, riid, ppv)
}

unsafe extern "win64" fn cat0_not_impl_guid(
    this: *mut c_void,
    _guid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat0_not_impl_str(
    this: *mut c_void,
    _name: LPCWSTR,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat_flush_cache<const SLOT: usize>(this: *mut c_void) -> HRESULT {
    if !verify_catalog_this::<SLOT>(this) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat0_get_class_info_from_progid(
    this: *mut c_void,
    progid: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<0>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(riid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    lookup_class_info_from_progid(progid, riid, ppv)
}

fn cat_vtbl_icom_catalog() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cat_qi::<0> as *const () as usize,
            cat_add_ref::<0> as *const () as usize,
            cat_release::<0> as *const () as usize,
            cat0_get_class_info as *const () as usize,
            cat0_not_impl_guid as *const () as usize,
            cat0_get_process_info as *const () as usize,
            cat0_not_impl_guid as *const () as usize,
            cat0_not_impl_str as *const () as usize,
            cat0_not_impl_str as *const () as usize,
            cat0_not_impl_guid as *const () as usize,
            cat0_not_impl_guid as *const () as usize,
            cat_flush_cache::<0> as *const () as usize,
            cat0_get_class_info_from_progid as *const () as usize,
        ]
    })
}

// --- IComCatalogSCM (slot 1) ---

unsafe extern "win64" fn cat1_get_class_info(
    this: *mut c_void,
    _flags: u32,
    _user_token: *mut c_void,
    clsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<1>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(clsid) = read_guest_guid(clsid) else {
        return E_POINTER;
    };
    let Ok(riid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    lookup_class_info(clsid, riid, ppv)
}

unsafe extern "win64" fn cat1_get_process_info(
    this: *mut c_void,
    _flags: u32,
    _user_token: *mut c_void,
    guid_proc: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<1>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(appid) = read_guest_guid(guid_proc) else {
        return E_POINTER;
    };
    let Ok(riid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    create_process_info(appid, riid, ppv)
}

unsafe extern "win64" fn cat1_not_impl_tok_guid(
    this: *mut c_void,
    _user_token: *mut c_void,
    _guid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<1>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat1_not_impl_tok_str(
    this: *mut c_void,
    _user_token: *mut c_void,
    _name: LPCWSTR,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<1>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat1_get_class_info_from_progid(
    this: *mut c_void,
    _user_token: *mut c_void,
    progid: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<1>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(riid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    lookup_class_info_from_progid(progid, riid, ppv)
}

fn cat_vtbl_icom_catalog_scm() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cat_qi::<1> as *const () as usize,
            cat_add_ref::<1> as *const () as usize,
            cat_release::<1> as *const () as usize,
            cat1_get_class_info as *const () as usize,
            cat1_not_impl_tok_guid as *const () as usize,
            cat1_get_process_info as *const () as usize,
            cat1_not_impl_tok_guid as *const () as usize,
            cat1_not_impl_tok_str as *const () as usize,
            cat1_not_impl_tok_str as *const () as usize,
            cat1_not_impl_tok_guid as *const () as usize,
            cat1_not_impl_tok_guid as *const () as usize,
            cat_flush_cache::<1> as *const () as usize,
            cat1_get_class_info_from_progid as *const () as usize,
            cat_flush_cache::<1> as *const () as usize,
        ]
    })
}

// --- IComCatalogInternal (slot 2) ---

unsafe extern "win64" fn cat2_get_class_info(
    this: *mut c_void,
    _flags: u32,
    _user_token: *mut c_void,
    clsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
    _callback: *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<2>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(clsid) = read_guest_guid(clsid) else {
        return E_POINTER;
    };
    let Ok(riid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    lookup_class_info(clsid, riid, ppv)
}

unsafe extern "win64" fn cat2_get_process_info(
    this: *mut c_void,
    _user_token: *mut c_void,
    guid_proc: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
    _callback: *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<2>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(appid) = read_guest_guid(guid_proc) else {
        return E_POINTER;
    };
    let Ok(riid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    create_process_info(appid, riid, ppv)
}

unsafe extern "win64" fn cat2_not_impl_guid(
    this: *mut c_void,
    _user_token: *mut c_void,
    _guid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
    _callback: *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<2>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat2_not_impl_str(
    this: *mut c_void,
    _user_token: *mut c_void,
    _name: LPCWSTR,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
    _callback: *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<2>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat2_get_class_info_from_progid(
    this: *mut c_void,
    _user_token: *mut c_void,
    progid: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
    _callback: *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<2>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(riid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    lookup_class_info_from_progid(progid, riid, ppv)
}

unsafe extern "win64" fn cat2_get_proxy_stub_clsid(
    this: *mut c_void,
    iid: *const Guid,
    out_clsid: *mut Guid,
) -> HRESULT {
    if !verify_catalog_this::<2>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out_clsid, Guid::ZERO).is_err() {
        return E_POINTER;
    }
    let Ok(iid) = read_guest_guid(iid) else {
        return E_POINTER;
    };
    lookup_proxy_stub_clsid(iid, out_clsid)
}

fn cat_vtbl_icom_catalog_internal() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cat_qi::<2> as *const () as usize,
            cat_add_ref::<2> as *const () as usize,
            cat_release::<2> as *const () as usize,
            cat2_get_class_info as *const () as usize,
            cat2_not_impl_guid as *const () as usize,
            cat2_get_process_info as *const () as usize,
            cat2_not_impl_guid as *const () as usize,
            cat2_not_impl_str as *const () as usize,
            cat2_not_impl_str as *const () as usize,
            cat2_not_impl_guid as *const () as usize,
            cat2_not_impl_guid as *const () as usize,
            cat_flush_cache::<2> as *const () as usize,
            cat2_get_class_info_from_progid as *const () as usize,
            cat2_get_proxy_stub_clsid as *const () as usize,
        ]
    })
}

// --- IComCatalog2 (slot 3) ---

unsafe extern "win64" fn cat3_not_impl_part(
    this: *mut c_void,
    _clsid: *const Guid,
    _part: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<3>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat3_not_impl_app(
    this: *mut c_void,
    _clsid: *const Guid,
    _part: *const Guid,
    _app: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<3>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat3_get_native_registry_catalog(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<3>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    let Ok(base) = ensure_catalog_singleton() else {
        return E_OUTOFMEMORY;
    };
    // Preserve canonical COM IUnknown identity (slot 0) on the shared singleton.
    let target_slot = if iid == IID_IUnknown || iid == IID_ICOM_CATALOG {
        0
    } else if iid == IID_ICOM_CATALOG_INTERNAL {
        2
    } else if iid == IID_ICOM_CATALOG_SETTINGS {
        6
    } else if iid == IID_ICOM_CATALOG_TREAT_AS_CLASS {
        7
    } else {
        return E_NOINTERFACE;
    };
    catalog_add_ref_inner();
    ppv.write_unaligned((base + target_slot * size_of::<usize>()) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn cat3_get_non_native_registry_catalog(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<3>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() || read_guest_guid(riid).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

fn cat_vtbl_icom_catalog2() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cat_qi::<3> as *const () as usize,
            cat_add_ref::<3> as *const () as usize,
            cat_release::<3> as *const () as usize,
            cat3_not_impl_part as *const () as usize,
            cat3_not_impl_app as *const () as usize,
            cat3_get_native_registry_catalog as *const () as usize,
            cat3_get_non_native_registry_catalog as *const () as usize,
        ]
    })
}

// --- IComCatalog2Internal (slot 4) ---

unsafe extern "win64" fn cat4_not_impl_part(
    this: *mut c_void,
    _flags: u32,
    _tok: *mut c_void,
    _clsid: *const Guid,
    _part: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
    _cb: *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<4>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat4_not_impl_app(
    this: *mut c_void,
    _flags: u32,
    _tok: *mut c_void,
    _clsid: *const Guid,
    _part: *const Guid,
    _app: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
    _cb: *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<4>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

fn cat_vtbl_icom_catalog2_internal() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cat_qi::<4> as *const () as usize,
            cat_add_ref::<4> as *const () as usize,
            cat_release::<4> as *const () as usize,
            cat4_not_impl_part as *const () as usize,
            cat4_not_impl_app as *const () as usize,
        ]
    })
}

// --- IWinRTCatalogInternal (slot 5) ---

unsafe extern "win64" fn cat5_get_runtime_class_info(
    this: *mut c_void,
    flags: u32,
    _user_token: *mut c_void,
    activatable_class_id: LPCWSTR,
    package_moniker: LPCWSTR,
    _allow_private: i32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
    _callback: *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<5>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    // Retail combase.dll 0xf8181..0xf8191 rejects reserved flag bits 0x0ce8 and bit 22.
    if (flags & 0x0040_0CE8) != 0 {
        return E_INVALIDARG;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    let Ok(class_id) = read_guest_wide(activatable_class_id, MAX_REG_KEY_CHARS) else {
        return E_INVALIDARG;
    };
    if !is_valid_reg_component(&class_id) {
        return E_INVALIDARG;
    }
    if !package_moniker.is_null() {
        let Ok(pkg) = read_guest_wide(package_moniker, MAX_REG_KEY_CHARS) else {
            return E_INVALIDARG;
        };
        if !pkg.is_empty() {
            return REGDB_E_CLASSNOTREG;
        }
    }
    lookup_runtime_class_info(&class_id, iid, ppv)
}

unsafe extern "win64" fn cat5_get_server_info(
    this: *mut c_void,
    _flags: u32,
    _user_token: *mut c_void,
    _server_name: LPCWSTR,
    _package_moniker: LPCWSTR,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
    _callback: *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<5>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat5_get_proxy_stub_clsid(
    this: *mut c_void,
    _flags: u32,
    iid: *const Guid,
    package_moniker: LPCWSTR,
    out_clsid: *mut Guid,
) -> HRESULT {
    if !verify_catalog_this::<5>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out_clsid, Guid::ZERO).is_err() {
        return E_POINTER;
    }
    let Ok(iid) = read_guest_guid(iid) else {
        return E_POINTER;
    };
    if !package_moniker.is_null() {
        let Ok(pkg) = read_guest_wide(package_moniker, MAX_REG_KEY_CHARS) else {
            return E_INVALIDARG;
        };
        if !pkg.is_empty() {
            return REGDB_E_IIDNOTREG;
        }
    }
    lookup_proxy_stub_clsid(iid, out_clsid)
}

fn cat_vtbl_iwinrt_catalog_internal() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cat_qi::<5> as *const () as usize,
            cat_add_ref::<5> as *const () as usize,
            cat_release::<5> as *const () as usize,
            cat5_get_runtime_class_info as *const () as usize,
            cat5_get_server_info as *const () as usize,
            cat5_get_proxy_stub_clsid as *const () as usize,
        ]
    })
}

// --- IComCatalogSettings (slot 6) ---

unsafe extern "win64" fn cat6_refresh_complus_enabled(this: *mut c_void) -> HRESULT {
    if !verify_catalog_this::<6>(this) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat6_get_hkcr(this: *mut c_void) -> HANDLE {
    if !verify_catalog_this::<6>(this) {
        return null_mut();
    }
    HKEY_CLASSES_ROOT
}

fn cat_vtbl_icom_catalog_settings() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cat_qi::<6> as *const () as usize,
            cat_add_ref::<6> as *const () as usize,
            cat_release::<6> as *const () as usize,
            cat6_refresh_complus_enabled as *const () as usize,
            cat6_get_hkcr as *const () as usize,
        ]
    })
}

// --- IComCatalogTreatAsClass (slot 7) ---

unsafe extern "win64" fn cat7_get_treat_as_class(
    this: *mut c_void,
    clsid_old: *const Guid,
    out_clsid_new: *mut Guid,
) -> HRESULT {
    if !verify_catalog_this::<7>(this) {
        return E_INVALIDARG;
    }
    if check(out_clsid_new.cast(), size_of::<Guid>(), true).is_err() {
        return E_POINTER;
    }
    let Ok(old) = read_guest_guid(clsid_old) else {
        return E_POINTER;
    };
    if old == Guid::ZERO {
        return REGDB_E_CLASSNOTREG;
    }
    let key = format!(r"CLSID\{}\TreatAs", format_guid_braced(&old));
    let Some(target) = reg_query_subkey_guid(HKEY_CLASSES_ROOT, &key) else {
        return REGDB_E_CLASSNOTREG;
    };
    if write_guest(out_clsid_new, target).is_err() {
        return E_POINTER;
    }
    S_OK
}

fn cat_vtbl_icom_catalog_treat_as() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cat_qi::<7> as *const () as usize,
            cat_add_ref::<7> as *const () as usize,
            cat_release::<7> as *const () as usize,
            cat7_get_treat_as_class as *const () as usize,
        ]
    })
}

// --- ITypeLibCatalogInternal (slot 8) ---

unsafe extern "win64" fn cat8_get_typelib_path(
    this: *mut c_void,
    typelib_id: *const Guid,
    major: u32,
    minor: u32,
    _select_bitness: u8,
    lcid: u32,
    out_path: *mut usize,
    out_major: *mut u32,
    out_minor: *mut u32,
) -> HRESULT {
    if !verify_catalog_this::<8>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out_path, 0usize).is_err() {
        return E_POINTER;
    }
    if !out_major.is_null() && write_guest(out_major, 0u32).is_err() {
        return E_POINTER;
    }
    if !out_minor.is_null() && write_guest(out_minor, 0u32).is_err() {
        return E_POINTER;
    }
    let Ok(lib_id) = read_guest_guid(typelib_id) else {
        return E_POINTER;
    };
    if lib_id == Guid::ZERO {
        return TYPE_E_LIBNOTREGISTERED;
    }
    let ver_root = format!(r"TypeLib\{}\{major:x}.{minor:x}", format_guid_braced(&lib_id));
    let mut candidates = Vec::with_capacity(4);
    if lcid != 0 {
        candidates.push(format!(r"{ver_root}\{lcid:x}\win64"));
    }
    candidates.push(format!(r"{ver_root}\0\win64"));
    if lcid != 0 {
        candidates.push(format!(r"{ver_root}\{lcid:x}\win32"));
    }
    candidates.push(format!(r"{ver_root}\0\win32"));
    let Some(path) = candidates
        .iter()
        .find_map(|sub| reg_query_subkey_default(HKEY_CLASSES_ROOT, sub))
        .filter(|s| !s.is_empty())
    else {
        return TYPE_E_LIBNOTREGISTERED;
    };
    let h = match rust_to_hstring(&path) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    out_path.write_unaligned(h);
    if !out_major.is_null() {
        out_major.write_unaligned(major);
    }
    if !out_minor.is_null() {
        out_minor.write_unaligned(minor);
    }
    S_OK
}

unsafe extern "win64" fn cat8_get_help_directory(
    this: *mut c_void,
    typelib_id: *const Guid,
    major: u32,
    minor: u32,
    _lcid: u32,
    out_dir: *mut usize,
) -> HRESULT {
    if !verify_catalog_this::<8>(this) {
        return E_INVALIDARG;
    }
    if write_guest(out_dir, 0usize).is_err() {
        return E_POINTER;
    }
    let Ok(lib_id) = read_guest_guid(typelib_id) else {
        return E_POINTER;
    };
    if lib_id == Guid::ZERO {
        return TYPE_E_LIBNOTREGISTERED;
    }
    let sub = format!(
        r"TypeLib\{}\{major:x}.{minor:x}\HELPDIR",
        format_guid_braced(&lib_id)
    );
    let Some(dir) = reg_query_subkey_default(HKEY_CLASSES_ROOT, &sub).filter(|s| !s.is_empty())
    else {
        return TYPE_E_LIBNOTREGISTERED;
    };
    match rust_to_hstring(&dir) {
        Ok(h) => {
            out_dir.write_unaligned(h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn cat8_get_typelib_reg_iterator(
    this: *mut c_void,
    out_iter: *mut *mut c_void,
) -> HRESULT {
    if !verify_catalog_this::<8>(this) {
        return E_INVALIDARG;
    }
    if clear_guest_ptr(out_iter).is_err() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cat8_is_typelib_registered(
    this: *mut c_void,
    typelib_id: *const Guid,
    package_id: usize,
    _lcid: u32,
) -> u8 {
    if !verify_catalog_this::<8>(this) {
        return 0;
    }
    let Ok(lib_id) = read_guest_guid(typelib_id) else {
        return 0;
    };
    if lib_id == Guid::ZERO {
        return 0;
    }
    if package_id != 0 {
        let Ok(pkg) = checked_hstring(package_id) else {
            return 0;
        };
        if !pkg.is_empty() {
            return 0;
        }
    }
    let key = format!(r"TypeLib\{}", format_guid_braced(&lib_id));
    u8::from(reg_open_read(HKEY_CLASSES_ROOT, &key).is_some())
}

fn cat_vtbl_itypelib_catalog_internal() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cat_qi::<8> as *const () as usize,
            cat_add_ref::<8> as *const () as usize,
            cat_release::<8> as *const () as usize,
            cat8_get_typelib_path as *const () as usize,
            cat8_get_help_directory as *const () as usize,
            cat8_get_typelib_reg_iterator as *const () as usize,
            cat8_is_typelib_registered as *const () as usize,
        ]
    })
}

// ============================================================================
// Exported entry point
// ============================================================================

/// `HRESULT WINAPI GetCatalogHelper(REFIID riid, void **ppv)`
///
/// Initializes the process-local `CComCatalog` singleton and queries it for
/// `riid`. Does not require COM apartment initialization (`CoInitializeEx`).
pub unsafe extern "win64" fn GetCatalogHelper(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if clear_guest_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    let Ok(base) = ensure_catalog_singleton() else {
        return E_OUTOFMEMORY;
    };
    let Some(slot) = catalog_slot_for_iid(iid) else {
        return E_NOINTERFACE;
    };
    catalog_add_ref_inner();
    ppv.write_unaligned((base + slot * size_of::<usize>()) as *mut c_void);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::{hstring_to_rust, WindowsDeleteString};
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};

    const KEY_WRITE: u32 = 0x0002_0006;

    unsafe fn reg_write_sz(root: HANDLE, subkey: &str, name: Option<&str>, val: &str) {
        let sub_w = to_wide_z(subkey);
        let mut h: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_WRITE,
                null_mut(),
                &mut h,
                null_mut(),
            ),
            0
        );
        let name_w = name.map(to_wide_z);
        let name_p = name_w.as_ref().map_or(null(), |v| v.as_ptr());
        let val_w = to_wide_z(val);
        assert_eq!(
            RegSetValueExW(
                h,
                name_p,
                0,
                REG_SZ,
                val_w.as_ptr().cast(),
                (val_w.len() * 2) as u32,
            ),
            0
        );
        RegCloseKey(h);
    }

    unsafe fn reg_write_dword(root: HANDLE, subkey: &str, name: &str, val: u32) {
        let sub_w = to_wide_z(subkey);
        let mut h: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_WRITE,
                null_mut(),
                &mut h,
                null_mut(),
            ),
            0
        );
        let name_w = to_wide_z(name);
        let bytes = val.to_le_bytes();
        assert_eq!(
            RegSetValueExW(h, name_w.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
            0
        );
        RegCloseKey(h);
    }

    unsafe fn reg_delete_tree(root: HANDLE, subkey: &str) {
        let sub_w = to_wide_z(subkey);
        let _ = RegDeleteTreeW(root, sub_w.as_ptr());
    }

    unsafe fn read_wide_z(p: LPCWSTR) -> String {
        assert!(!p.is_null());
        let mut len = 0usize;
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16(std::slice::from_raw_parts(p, len)).unwrap()
    }

    #[test]
    fn get_catalog_helper_validates_args_and_preserves_com_identity() {
        unsafe {
            assert_eq!(GetCatalogHelper(&IID_ICOM_CATALOG, null_mut()), E_POINTER);
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(GetCatalogHelper(null(), &mut out), E_POINTER);
            assert!(out.is_null());

            let bogus = guid("11111111-2222-3333-4444-555555555555");
            out = 1usize as *mut c_void;
            assert_eq!(GetCatalogHelper(&bogus, &mut out), E_NOINTERFACE);
            assert!(out.is_null());

            let mut cat: *mut c_void = null_mut();
            assert_eq!(GetCatalogHelper(&IID_ICOM_CATALOG, &mut cat), S_OK);
            assert!(!cat.is_null());

            let mut scm: *mut c_void = null_mut();
            assert_eq!(GetCatalogHelper(&IID_ICOM_CATALOG_SCM, &mut scm), S_OK);
            assert_eq!(scm as usize, cat as usize + size_of::<usize>());

            let mut unk_from_scm: *mut c_void = null_mut();
            assert_eq!(cat_qi::<1>(scm, &IID_IUnknown, &mut unk_from_scm), S_OK);
            assert_eq!(unk_from_scm, cat);

            let mut settings: *mut c_void = null_mut();
            assert_eq!(cat_qi::<0>(cat, &IID_ICOM_CATALOG_SETTINGS, &mut settings), S_OK);
            assert_eq!(cat6_get_hkcr(settings), HKEY_CLASSES_ROOT);
            assert_eq!(cat6_refresh_complus_enabled(settings), E_NOTIMPL);

            // Unaligned output pointer write.
            let mut raw = [0xAAu8; 16];
            let unaligned = raw.as_mut_ptr().add(3).cast::<*mut c_void>();
            assert_eq!(GetCatalogHelper(&IID_IWINRT_CATALOG_INTERNAL, unaligned), S_OK);
            let winrt_ptr = unaligned.read_unaligned();
            assert_eq!(winrt_ptr as usize, cat as usize + 5 * size_of::<usize>());
            assert_eq!((raw[2], raw[11]), (0xAA, 0xAA));

            // Over-release cannot destroy the singleton.
            for _ in 0..16 {
                assert!(cat_release::<0>(cat) >= 1);
            }
            assert!(cat_release::<5>(winrt_ptr) >= 1);
            assert!(cat_release::<6>(settings) >= 1);
            assert!(cat_release::<1>(scm) >= 1);
            assert!(cat_release::<0>(unk_from_scm) >= 1);
        }
    }

    #[test]
    fn classic_registry_class_progid_treatas_appid_psclsid_and_typelib() {
        unsafe {
            let clsid = guid("46900001-1234-4690-a001-000000000001");
            let treat_as = guid("46900002-1234-4690-a001-000000000002");
            let appid = guid("46900003-1234-4690-a001-000000000003");
            let iface = guid("46900004-1234-4690-a001-000000000004");
            let ps_clsid = guid("46900005-1234-4690-a001-000000000005");
            let tlib = guid("46900006-1234-4690-a001-000000000006");
            let progid = "Catalog469.NativeTest.1";

            let clsid_s = format_guid_braced(&clsid);
            let treat_s = format_guid_braced(&treat_as);
            let appid_s = format_guid_braced(&appid);
            let iface_s = format_guid_braced(&iface);
            let ps_s = format_guid_braced(&ps_clsid);
            let tlib_s = format_guid_braced(&tlib);

            reg_write_sz(HKEY_CLASSES_ROOT, &format!(r"CLSID\{clsid_s}"), None, "Catalog469 Native Class");
            reg_write_sz(HKEY_CLASSES_ROOT, &format!(r"CLSID\{clsid_s}"), Some("AppID"), &appid_s);
            reg_write_sz(HKEY_CLASSES_ROOT, &format!(r"CLSID\{clsid_s}\ProgID"), None, progid);
            reg_write_sz(HKEY_CLASSES_ROOT, &format!(r"CLSID\{clsid_s}\TreatAs"), None, &treat_s);
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"CLSID\{clsid_s}\InprocServer32"),
                None,
                r"C:\Windows\System32\catalog469_test.dll",
            );
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"CLSID\{clsid_s}\InprocServer32"),
                Some("ThreadingModel"),
                "Both",
            );
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"CLSID\{clsid_s}\LocalServer32"),
                None,
                r"C:\Windows\System32\catalog469_srv.exe",
            );
            reg_write_sz(HKEY_CLASSES_ROOT, &format!(r"{progid}\CLSID"), None, &clsid_s);
            reg_write_sz(HKEY_CLASSES_ROOT, &format!(r"AppID\{appid_s}"), None, "Catalog469 App");
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"AppID\{appid_s}"),
                Some("DllSurrogate"),
                r"C:\Windows\System32\dllhost.exe",
            );
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"AppID\{appid_s}"),
                Some("RunAs"),
                "Interactive User",
            );
            reg_write_dword(
                HKEY_CLASSES_ROOT,
                &format!(r"AppID\{appid_s}"),
                "AuthenticationLevel",
                5,
            );
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"Interface\{iface_s}\ProxyStubClsid32"),
                None,
                &ps_s,
            );
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"TypeLib\{tlib_s}\1.2\0\win64"),
                None,
                r"C:\Windows\System32\catalog469.tlb",
            );
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"TypeLib\{tlib_s}\1.2\HELPDIR"),
                None,
                r"C:\Windows\Help",
            );

            let mut cat: *mut c_void = null_mut();
            assert_eq!(GetCatalogHelper(&IID_ICOM_CATALOG, &mut cat), S_OK);
            let mut scm: *mut c_void = null_mut();
            assert_eq!(cat_qi::<0>(cat, &IID_ICOM_CATALOG_SCM, &mut scm), S_OK);

            // IComCatalogSCM::GetClassInfo -> IComClassInfo + IClassClassicInfo + IClassClassicInfo2 + IRegistration
            let mut ci: *mut c_void = null_mut();
            assert_eq!(
                cat1_get_class_info(scm, 0x17, null_mut(), &clsid, &IID_ICOM_CLASS_INFO, &mut ci),
                S_OK
            );
            assert!(!ci.is_null());

            let mut cfg_ptr: *const Guid = null();
            assert_eq!(ci_get_configured_clsid(ci, &mut cfg_ptr), S_OK);
            assert_eq!(cfg_ptr.read_unaligned(), clsid);

            let mut name_ptr: LPCWSTR = null();
            assert_eq!(ci_get_class_name(ci, &mut name_ptr), S_OK);
            assert_eq!(read_wide_z(name_ptr), "Catalog469 Native Class");

            let mut pid_ptr: LPCWSTR = null();
            assert_eq!(ci_get_prog_id(ci, &mut pid_ptr), S_OK);
            assert_eq!(read_wide_z(pid_ptr), progid);

            let mut ctx_bits: u32 = 0;
            assert_eq!(ci_get_class_context(ci, 0x17, &mut ctx_bits), S_OK);
            assert_eq!(ctx_bits, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER);

            let mut classic: *mut c_void = null_mut();
            assert_eq!(ci_qi::<0>(ci, &IID_ICLASS_CLASSIC_INFO, &mut classic), S_OK);
            let mut tm: u32 = 99;
            assert_eq!(ci_get_threading_model(classic, &mut tm), S_OK);
            assert_eq!(tm, THREADING_BOTH);

            let mut mod_path: LPCWSTR = null();
            assert_eq!(ci_get_module_path(classic, CLSCTX_INPROC_SERVER, &mut mod_path), S_OK);
            assert_eq!(read_wide_z(mod_path), r"C:\Windows\System32\catalog469_test.dll");
            assert_eq!(ci_get_module_path(classic, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER, &mut mod_path), E_FAIL);

            let mut impl_ptr: *const Guid = null();
            assert_eq!(ci_get_implemented_clsid(classic, &mut impl_ptr), S_OK);
            assert_eq!(impl_ptr.read_unaligned(), treat_as);

            let mut proc_info: *mut c_void = null_mut();
            assert_eq!(ci_get_process(classic, &IID_ICOM_PROCESS_INFO, &mut proc_info), S_OK);
            let mut ptype: u32 = 0;
            assert_eq!(proc_get_process_type(proc_info, &mut ptype), S_OK);
            assert_eq!(ptype, PROCESS_TYPE_LEGACY_SURROGATE);
            let mut run_as: u32 = 99;
            assert_eq!(proc_get_run_as_type(proc_info, &mut run_as), S_OK);
            assert_eq!(run_as, RUNAS_INTERACTIVE_USER);
            let mut auth: u32 = 0;
            assert_eq!(proc_get_auth_level(proc_info, &mut auth), S_OK);
            assert_eq!(auth, 5);
            assert_eq!(proc_release(proc_info), 0);

            let mut classic2: *mut c_void = null_mut();
            assert_eq!(ci_qi::<1>(classic, &IID_ICLASS_CLASSIC_INFO2, &mut classic2), S_OK);
            let mut exe_path: LPCWSTR = null();
            assert_eq!(ci_get_server_executable(classic2, &mut exe_path), S_OK);
            assert_eq!(read_wide_z(exe_path), r"C:\Windows\System32\catalog469_srv.exe");
            assert_eq!(ci_release::<2>(classic2), 2);
            assert_eq!(ci_release::<1>(classic), 1);
            assert_eq!(ci_release::<0>(ci), 0);

            // ProgID lookup
            let progid_w = to_wide_z(progid);
            let mut ci2: *mut c_void = null_mut();
            assert_eq!(
                cat0_get_class_info_from_progid(cat, progid_w.as_ptr(), &IID_ICOM_CLASS_INFO, &mut ci2),
                S_OK
            );
            assert_eq!(ci_release::<0>(ci2), 0);

            // TreatAs & ProxyStub & TypeLib
            let mut treat_ifc: *mut c_void = null_mut();
            assert_eq!(cat_qi::<0>(cat, &IID_ICOM_CATALOG_TREAT_AS_CLASS, &mut treat_ifc), S_OK);
            let mut resolved_treat = Guid::ZERO;
            assert_eq!(cat7_get_treat_as_class(treat_ifc, &clsid, &mut resolved_treat), S_OK);
            assert_eq!(resolved_treat, treat_as);
            assert_eq!(cat7_get_treat_as_class(treat_ifc, &treat_as, &mut resolved_treat), REGDB_E_CLASSNOTREG);

            let mut internal: *mut c_void = null_mut();
            assert_eq!(cat_qi::<0>(cat, &IID_ICOM_CATALOG_INTERNAL, &mut internal), S_OK);
            let mut resolved_ps = Guid::ZERO;
            assert_eq!(cat2_get_proxy_stub_clsid(internal, &iface, &mut resolved_ps), S_OK);
            assert_eq!(resolved_ps, ps_clsid);
            assert_eq!(cat2_get_proxy_stub_clsid(internal, &clsid, &mut resolved_ps), REGDB_E_IIDNOTREG);

            let mut tl_cat: *mut c_void = null_mut();
            assert_eq!(cat_qi::<0>(cat, &IID_ITYPELIB_CATALOG_INTERNAL, &mut tl_cat), S_OK);
            assert_eq!(cat8_is_typelib_registered(tl_cat, &tlib, 0, 0), 1);
            let mut h_path: usize = 0;
            let mut act_maj: u32 = 0;
            let mut act_min: u32 = 0;
            assert_eq!(
                cat8_get_typelib_path(tl_cat, &tlib, 1, 2, 1, 0, &mut h_path, &mut act_maj, &mut act_min),
                S_OK
            );
            assert_eq!(hstring_to_rust(h_path), r"C:\Windows\System32\catalog469.tlb");
            assert_eq!((act_maj, act_min), (1, 2));
            WindowsDeleteString(h_path);

            let mut h_help: usize = 0;
            assert_eq!(cat8_get_help_directory(tl_cat, &tlib, 1, 2, 0, &mut h_help), S_OK);
            assert_eq!(hstring_to_rust(h_help), r"C:\Windows\Help");
            WindowsDeleteString(h_help);

            // Cleanup registry
            reg_delete_tree(HKEY_CLASSES_ROOT, &format!(r"CLSID\{clsid_s}"));
            reg_delete_tree(HKEY_CLASSES_ROOT, progid);
            reg_delete_tree(HKEY_CLASSES_ROOT, &format!(r"AppID\{appid_s}"));
            reg_delete_tree(HKEY_CLASSES_ROOT, &format!(r"Interface\{iface_s}"));
            reg_delete_tree(HKEY_CLASSES_ROOT, &format!(r"TypeLib\{tlib_s}"));
        }
    }

    #[test]
    fn winrt_catalog_resolves_registry_and_builtin_runtime_classes() {
        unsafe {
            let class_name = "Catalog469.Native.RuntimeWidget";
            let reg_path = format!(r"SOFTWARE\Microsoft\WindowsRuntime\ActivatableClassId\{class_name}");
            let widget_clsid = guid("46900010-1234-4690-a001-000000000010");
            reg_write_dword(HKEY_LOCAL_MACHINE, &reg_path, "ActivationType", WINRT_ACTIVATION_INPROCESS);
            reg_write_dword(HKEY_LOCAL_MACHINE, &reg_path, "Threading", WINRT_THREADING_STA);
            reg_write_dword(HKEY_LOCAL_MACHINE, &reg_path, "TrustLevel", 1);
            reg_write_sz(
                HKEY_LOCAL_MACHINE,
                &reg_path,
                Some("DllPath"),
                r"C:\Windows\System32\catalog469_winrt.dll",
            );
            reg_write_sz(
                HKEY_LOCAL_MACHINE,
                &reg_path,
                Some("CLSID"),
                &format_guid_braced(&widget_clsid),
            );

            let mut winrt_cat: *mut c_void = null_mut();
            assert_eq!(GetCatalogHelper(&IID_IWINRT_CATALOG_INTERNAL, &mut winrt_cat), S_OK);

            // Reject invalid retail flags (0x0ce8 / bit 22).
            let class_w = to_wide_z(class_name);
            let mut rt_info: *mut c_void = null_mut();
            assert_eq!(
                cat5_get_runtime_class_info(
                    winrt_cat,
                    0x0040_0000,
                    null_mut(),
                    class_w.as_ptr(),
                    null(),
                    0,
                    &IID_IWINRT_RUNTIME_CLASS_INFO,
                    &mut rt_info,
                    null_mut(),
                ),
                E_INVALIDARG
            );

            // Resolve registry-registered WinRT runtime class.
            assert_eq!(
                cat5_get_runtime_class_info(
                    winrt_cat,
                    0,
                    null_mut(),
                    class_w.as_ptr(),
                    null(),
                    0,
                    &IID_IWINRT_RUNTIME_CLASS_INFO,
                    &mut rt_info,
                    null_mut(),
                ),
                S_OK
            );
            assert!(!rt_info.is_null());

            let mut h_id: usize = 0;
            assert_eq!(rt_get_activatable_class_id(rt_info, &mut h_id), S_OK);
            assert_eq!(hstring_to_rust(h_id), class_name);
            WindowsDeleteString(h_id);

            let mut dll_p: LPCWSTR = null();
            assert_eq!(rt_get_dll_path(rt_info, &mut dll_p), S_OK);
            assert_eq!(read_wide_z(dll_p), r"C:\Windows\System32\catalog469_winrt.dll");

            let mut th: u32 = 99;
            assert_eq!(rt_get_threading_model(rt_info, &mut th), S_OK);
            assert_eq!(th, WINRT_THREADING_STA);

            let mut trust: u32 = 99;
            assert_eq!(rt_get_trust_level(rt_info, &mut trust), S_OK);
            assert_eq!(trust, 1);

            let mut scope: u32 = 99;
            assert_eq!(rt_get_registration_scope(rt_info, &mut scope), S_OK);
            assert_eq!(scope, WINRT_SCOPE_PER_MACHINE);

            // QI to IClassClassicInfo and verify retail STA(1) -> ApartmentThreaded(0) mapping.
            let mut classic: *mut c_void = null_mut();
            assert_eq!(rt_qi::<2>(rt_info, &IID_ICLASS_CLASSIC_INFO, &mut classic), S_OK);
            let mut com_tm: u32 = 99;
            assert_eq!(rt_classic_get_threading_model(classic, &mut com_tm), S_OK);
            assert_eq!(com_tm, THREADING_APARTMENT);
            let mut impl_g: *const Guid = null();
            assert_eq!(rt_classic_get_implemented_clsid(classic, &mut impl_g), S_OK);
            assert_eq!(impl_g.read_unaligned(), widget_clsid);
            assert_eq!(rt_release::<1>(classic), 1);
            assert_eq!(rt_release::<2>(rt_info), 0);

            // Resolve built-in WinRT runtime class matching RoGetActivatableClassRegistration.
            let builtin_w = to_wide_z("Windows.Foundation.Uri");
            let mut uri_info: *mut c_void = null_mut();
            assert_eq!(
                cat5_get_runtime_class_info(
                    winrt_cat,
                    0,
                    null_mut(),
                    builtin_w.as_ptr(),
                    null(),
                    0,
                    &IID_IWINRT_RUNTIME_CLASS_INFO,
                    &mut uri_info,
                    null_mut(),
                ),
                S_OK
            );
            let mut uri_dll: LPCWSTR = null();
            assert_eq!(rt_get_dll_path(uri_info, &mut uri_dll), S_OK);
            assert_eq!(read_wide_z(uri_dll), format!(r"{SYSTEM_DIR}\combase.dll"));
            assert_eq!(rt_release::<2>(uri_info), 0);

            // Missing runtime class -> REGDB_E_CLASSNOTREG.
            let missing_w = to_wide_z("Catalog469.DoesNotExist");
            let mut none_info: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                cat5_get_runtime_class_info(
                    winrt_cat,
                    0,
                    null_mut(),
                    missing_w.as_ptr(),
                    null(),
                    0,
                    &IID_IWINRT_RUNTIME_CLASS_INFO,
                    &mut none_info,
                    null_mut(),
                ),
                REGDB_E_CLASSNOTREG
            );
            assert!(none_info.is_null());

            reg_delete_tree(HKEY_LOCAL_MACHINE, &reg_path);
        }
    }

    unsafe fn reg_write_raw(
        root: HANDLE,
        subkey: &str,
        name: Option<&str>,
        ty: u32,
        bytes: &[u8],
    ) {
        let sub_w = to_wide_z(subkey);
        let mut h: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_WRITE,
                null_mut(),
                &mut h,
                null_mut(),
            ),
            0
        );
        let name_w = name.map(to_wide_z);
        let name_p = name_w.as_ref().map_or(null(), |v| v.as_ptr());
        assert_eq!(
            RegSetValueExW(h, name_p, 0, ty, bytes.as_ptr(), bytes.len() as u32),
            0
        );
        RegCloseKey(h);
    }

    #[test]
    fn parse_braced_guid_rejects_plus_signs_non_ascii_utf8_whitespace_and_null_guid() {
        // Signed hex digits accepted by u32::from_str_radix must be rejected.
        assert_eq!(parse_braced_guid("{+1234567-+123-+123-+1+1-+1+1+1+1+1+1}"), None);
        // Non-ASCII UTF-8 whose byte length is 36 with '-' at offsets 8/13/18/23
        // and a 3-byte char straddling offset 21 must not panic.
        let crafted = "{\u{20AC}\u{20AC}aa-\u{20AC}a-\u{20AC}a-a\u{20AC}-\u{20AC}\u{20AC}\u{20AC}\u{20AC}}";
        assert_eq!(crafted.len(), 38);
        assert_eq!(parse_braced_guid(crafted), None);
        // Leading/trailing whitespace is not a valid braced GUID.
        assert_eq!(parse_braced_guid(" {46900001-1234-4690-a001-000000000001} "), None);
        // GUID_NULL parses as ZERO but is rejected by non-null registry target parser.
        assert_eq!(
            parse_braced_guid("{00000000-0000-0000-0000-000000000000}"),
            Some(Guid::ZERO)
        );
        assert_eq!(
            parse_non_null_braced_guid("{00000000-0000-0000-0000-000000000000}"),
            None
        );
    }

    #[test]
    fn native_registry_catalog_preserves_canonical_iunknown_identity() {
        unsafe {
            let mut cat: *mut c_void = null_mut();
            assert_eq!(GetCatalogHelper(&IID_ICOM_CATALOG, &mut cat), S_OK);
            let mut cat2: *mut c_void = null_mut();
            assert_eq!(cat_qi::<0>(cat, &IID_ICOM_CATALOG2, &mut cat2), S_OK);

            let mut native_unk: *mut c_void = null_mut();
            assert_eq!(
                cat3_get_native_registry_catalog(cat2, &IID_IUnknown, &mut native_unk),
                S_OK
            );
            assert_eq!(native_unk, cat);

            let mut native_internal: *mut c_void = null_mut();
            assert_eq!(
                cat3_get_native_registry_catalog(
                    cat2,
                    &IID_ICOM_CATALOG_INTERNAL,
                    &mut native_internal,
                ),
                S_OK
            );
            let mut unk_from_internal: *mut c_void = null_mut();
            assert_eq!(
                cat_qi::<2>(native_internal, &IID_IUnknown, &mut unk_from_internal),
                S_OK
            );
            assert_eq!(unk_from_internal, native_unk);

            assert!(cat_release::<0>(unk_from_internal) >= 1);
            assert!(cat_release::<2>(native_internal) >= 1);
            assert!(cat_release::<0>(native_unk) >= 1);
            assert!(cat_release::<3>(cat2) >= 1);
            assert!(cat_release::<0>(cat) >= 1);
        }
    }

    #[test]
    fn forged_stale_wrong_slot_and_cross_class_this_rejected_without_mutating_outputs() {
        unsafe {
            let clsid = guid("46900021-1234-4690-a001-000000000021");
            let appid = guid("46900022-1234-4690-a001-000000000022");
            let clsid_s = format_guid_braced(&clsid);
            let appid_s = format_guid_braced(&appid);
            reg_write_sz(HKEY_CLASSES_ROOT, &format!(r"CLSID\{clsid_s}"), None, "Forged Test");
            reg_write_sz(HKEY_CLASSES_ROOT, &format!(r"CLSID\{clsid_s}"), Some("AppID"), &appid_s);
            reg_write_sz(HKEY_CLASSES_ROOT, &format!(r"AppID\{appid_s}"), None, "Forged App");

            let mut cat: *mut c_void = null_mut();
            assert_eq!(GetCatalogHelper(&IID_ICOM_CATALOG, &mut cat), S_OK);
            let mut scm: *mut c_void = null_mut();
            assert_eq!(cat_qi::<0>(cat, &IID_ICOM_CATALOG_SCM, &mut scm), S_OK);

            let mut ci: *mut c_void = null_mut();
            assert_eq!(cat0_get_class_info(cat, &clsid, &IID_ICOM_CLASS_INFO, &mut ci), S_OK);
            let mut classic: *mut c_void = null_mut();
            assert_eq!(ci_qi::<0>(ci, &IID_ICLASS_CLASSIC_INFO, &mut classic), S_OK);
            let mut proc_info: *mut c_void = null_mut();
            assert_eq!(ci_get_process(classic, &IID_ICOM_PROCESS_INFO, &mut proc_info), S_OK);

            // Forged and wrong-slot pointers must fail with E_INVALIDARG and preserve sentinel output.
            let forged = 0x1234_5678usize as *mut c_void;
            let sentinel = 0xDEADusize as *mut c_void;
            let mut out_ptr = sentinel;
            let mut out_u32 = 0x7777u32;
            let mut out_wide: LPCWSTR = 0xBEEFusize as LPCWSTR;

            // Catalog wrong-slot & forged on both implemented and E_NOTIMPL methods.
            assert_eq!(cat0_get_class_info(scm, &clsid, &IID_ICOM_CLASS_INFO, &mut out_ptr), E_INVALIDARG);
            assert_eq!(out_ptr, sentinel);
            assert_eq!(cat0_not_impl_guid(forged, &clsid, &IID_ICOM_CLASS_INFO, &mut out_ptr), E_INVALIDARG);
            assert_eq!(out_ptr, sentinel);
            assert_eq!(cat3_get_non_native_registry_catalog(cat, &IID_ICOM_CATALOG, &mut out_ptr), E_INVALIDARG);
            assert_eq!(out_ptr, sentinel);
            assert_eq!(cat8_get_typelib_reg_iterator(forged, &mut out_ptr), E_INVALIDARG);
            assert_eq!(out_ptr, sentinel);

            // Cross-class and wrong-slot rejection on ClassInfo, ProcessInfo, RuntimeClassInfo.
            assert_eq!(ci_get_application(forged, &IID_IUnknown, &mut out_ptr), E_INVALIDARG);
            assert_eq!(out_ptr, sentinel);
            assert_eq!(ci_get_application(classic, &IID_IUnknown, &mut out_ptr), E_INVALIDARG);
            assert_eq!(out_ptr, sentinel);
            assert_eq!(ci_get_surrogate_command_line(ci, &mut out_wide), E_INVALIDARG);
            assert_eq!(out_wide, 0xBEEFusize as LPCWSTR);
            assert_eq!(ci_get_module_path(forged, 0, &mut out_wide), E_INVALIDARG);
            assert_eq!(proc_get_launch_permission(ci, &mut out_ptr, &mut out_u32), E_INVALIDARG);
            assert_eq!((out_ptr, out_u32), (sentinel, 0x7777));
            assert_eq!(proc_get_endpoints(forged, &mut out_u32, &mut out_ptr), E_INVALIDARG);
            assert_eq!((out_ptr, out_u32), (sentinel, 0x7777));
            assert_eq!(rt_get_server_info(ci, &mut out_ptr), E_INVALIDARG);
            assert_eq!(out_ptr, sentinel);
            assert_eq!(rt_get_attributes(forged, &IID_IUnknown, &mut out_ptr), E_INVALIDARG);
            assert_eq!(out_ptr, sentinel);

            // Release objects and verify stale pointers are rejected across all methods.
            assert_eq!(proc_release(proc_info), 0);
            assert_eq!(proc_add_ref(proc_info), 0);
            assert_eq!(proc_get_launch_permission(proc_info, &mut out_ptr, &mut out_u32), E_INVALIDARG);
            assert_eq!((out_ptr, out_u32), (sentinel, 0x7777));

            assert_eq!(ci_release::<1>(classic), 1);
            assert_eq!(ci_release::<0>(ci), 0);
            assert_eq!(ci_add_ref::<0>(ci), 0);
            assert_eq!(ci_get_application(ci, &IID_IUnknown, &mut out_ptr), E_INVALIDARG);
            assert_eq!(ci_get_surrogate_command_line(classic, &mut out_wide), E_INVALIDARG);
            let mut out_ms = 0x7777u32;
            let mut out_ls = 0x8888u32;
            assert_eq!(ci_get_version_number(ci, &mut out_ms, &mut out_ls), E_INVALIDARG);
            assert_eq!((out_ms, out_ls), (0x7777, 0x8888));

            assert!(cat_release::<1>(scm) >= 1);
            assert!(cat_release::<0>(cat) >= 1);
            reg_delete_tree(HKEY_CLASSES_ROOT, &format!(r"CLSID\{clsid_s}"));
            reg_delete_tree(HKEY_CLASSES_ROOT, &format!(r"AppID\{appid_s}"));
        }
    }

    #[test]
    fn bounded_registry_values_wrong_types_and_key_traversal_rejected() {
        unsafe {
            let clsid = guid("46900031-1234-4690-a001-000000000031");
            let clsid_s = format_guid_braced(&clsid);
            let winrt_bad_type = "Catalog469.Native.BadType";
            let winrt_bad_clsid = "Catalog469.Native.BadClsid";
            let winrt_expand = "Catalog469.Native.ExpandBound";

            // 1. Wrong-type ThreadingModel (REG_DWORD) must NOT default to THREADING_SINGLE.
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"CLSID\{clsid_s}\InprocServer32"),
                None,
                r"C:\Windows\System32\cat469_tm.dll",
            );
            reg_write_dword(
                HKEY_CLASSES_ROOT,
                &format!(r"CLSID\{clsid_s}\InprocServer32"),
                "ThreadingModel",
                3,
            );
            // Odd-byte malformed REG_SZ ProgID and signed '+' TreatAs must be rejected.
            reg_write_raw(
                HKEY_CLASSES_ROOT,
                &format!(r"CLSID\{clsid_s}\ProgID"),
                None,
                REG_SZ,
                &[b'A', 0, b'B'],
            );
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"CLSID\{clsid_s}\TreatAs"),
                None,
                "{+4690002-+234-+690-+0+1-+0+0+0+0+0+2}",
            );

            let mut cat: *mut c_void = null_mut();
            assert_eq!(GetCatalogHelper(&IID_ICOM_CATALOG, &mut cat), S_OK);
            let mut ci: *mut c_void = null_mut();
            assert_eq!(cat0_get_class_info(cat, &clsid, &IID_ICOM_CLASS_INFO, &mut ci), S_OK);
            let mut prog: LPCWSTR = null();
            assert_eq!(ci_get_prog_id(ci, &mut prog), E_FAIL);

            let mut classic: *mut c_void = null_mut();
            assert_eq!(ci_qi::<0>(ci, &IID_ICLASS_CLASSIC_INFO, &mut classic), S_OK);
            let mut tm: u32 = 99;
            assert_eq!(ci_get_threading_model(classic, &mut tm), REGDB_E_INVALIDVALUE);
            let mut impl_clsid: *const Guid = null();
            assert_eq!(ci_get_implemented_clsid(classic, &mut impl_clsid), S_OK);
            assert_eq!(impl_clsid.read_unaligned(), clsid);
            assert_eq!(ci_release::<1>(classic), 1);
            assert_eq!(ci_release::<0>(ci), 0);

            // 2. WinRT wrong-type ActivationType (REG_SZ) and invalid CLSID -> REGDB_E_INVALIDVALUE.
            let bad_type_path = format!(r"SOFTWARE\Microsoft\WindowsRuntime\ActivatableClassId\{winrt_bad_type}");
            reg_write_sz(HKEY_LOCAL_MACHINE, &bad_type_path, Some("ActivationType"), "inproc");
            let bad_clsid_path = format!(r"SOFTWARE\Microsoft\WindowsRuntime\ActivatableClassId\{winrt_bad_clsid}");
            reg_write_dword(HKEY_LOCAL_MACHINE, &bad_clsid_path, "ActivationType", WINRT_ACTIVATION_INPROCESS);
            reg_write_sz(
                HKEY_LOCAL_MACHINE,
                &bad_clsid_path,
                Some("CLSID"),
                "{00000000-0000-0000-0000-000000000000}",
            );

            let mut winrt_cat: *mut c_void = null_mut();
            assert_eq!(cat_qi::<0>(cat, &IID_IWINRT_CATALOG_INTERNAL, &mut winrt_cat), S_OK);
            let mut rt_out: *mut c_void = null_mut();
            let bad_type_w = to_wide_z(winrt_bad_type);
            assert_eq!(
                cat5_get_runtime_class_info(
                    winrt_cat, 0, null_mut(), bad_type_w.as_ptr(), null(), 0,
                    &IID_IWINRT_RUNTIME_CLASS_INFO, &mut rt_out, null_mut(),
                ),
                REGDB_E_INVALIDVALUE
            );
            let bad_clsid_w = to_wide_z(winrt_bad_clsid);
            assert_eq!(
                cat5_get_runtime_class_info(
                    winrt_cat, 0, null_mut(), bad_clsid_w.as_ptr(), null(), 0,
                    &IID_IWINRT_RUNTIME_CLASS_INFO, &mut rt_out, null_mut(),
                ),
                REGDB_E_INVALIDVALUE
            );

            // 3. REG_EXPAND_SZ expansion exceeding MAX_REG_BYTES must be rejected cleanly.
            let env_name = to_wide_z("CAT469_BIG_EXPAND");
            let big_val = "X".repeat(20_000);
            let big_val_w = to_wide_z(&big_val);
            assert_ne!(
                crate::kernel32::process::SetEnvironmentVariableW(env_name.as_ptr(), big_val_w.as_ptr()),
                0
            );
            let expand_path = format!(r"SOFTWARE\Microsoft\WindowsRuntime\ActivatableClassId\{winrt_expand}");
            reg_write_dword(HKEY_LOCAL_MACHINE, &expand_path, "ActivationType", WINRT_ACTIVATION_INPROCESS);
            let expand_src = to_wide_z("%CAT469_BIG_EXPAND%");
            let expand_bytes: Vec<u8> = expand_src.iter().flat_map(|u| u.to_le_bytes()).collect();
            reg_write_raw(HKEY_LOCAL_MACHINE, &expand_path, Some("DllPath"), REG_EXPAND_SZ, &expand_bytes);
            let expand_w = to_wide_z(winrt_expand);
            assert_eq!(
                cat5_get_runtime_class_info(
                    winrt_cat, 0, null_mut(), expand_w.as_ptr(), null(), 0,
                    &IID_IWINRT_RUNTIME_CLASS_INFO, &mut rt_out, null_mut(),
                ),
                REGDB_E_INVALIDVALUE
            );
            assert_ne!(
                crate::kernel32::process::SetEnvironmentVariableW(env_name.as_ptr(), null()),
                0
            );

            // 4. Key-path traversal ('\\' / '/') and short unterminated heap wide inputs rejected.
            for bad_name in [r"\", "/", r"Foo\Bar", "Foo/Bar"] {
                let w = to_wide_z(bad_name);
                assert_eq!(
                    cat0_get_class_info_from_progid(cat, w.as_ptr(), &IID_ICOM_CLASS_INFO, &mut rt_out),
                    E_INVALIDARG
                );
                assert_eq!(
                    cat5_get_runtime_class_info(
                        winrt_cat, 0, null_mut(), w.as_ptr(), null(), 0,
                        &IID_IWINRT_RUNTIME_CLASS_INFO, &mut rt_out, null_mut(),
                    ),
                    E_INVALIDARG
                );
            }
            let short_heap = crate::heap::alloc(4, false);
            assert!(!short_heap.is_null());
            short_heap.cast::<u16>().write_unaligned(b'A' as u16);
            short_heap.cast::<u16>().add(1).write_unaligned(b'B' as u16);
            assert_eq!(
                cat0_get_class_info_from_progid(cat, short_heap.cast(), &IID_ICOM_CLASS_INFO, &mut rt_out),
                E_INVALIDARG
            );
            assert!(crate::heap::free(short_heap));

            assert!(cat_release::<5>(winrt_cat) >= 1);
            assert!(cat_release::<0>(cat) >= 1);
            reg_delete_tree(HKEY_CLASSES_ROOT, &format!(r"CLSID\{clsid_s}"));
            reg_delete_tree(HKEY_LOCAL_MACHINE, &bad_type_path);
            reg_delete_tree(HKEY_LOCAL_MACHINE, &bad_clsid_path);
            reg_delete_tree(HKEY_LOCAL_MACHINE, &expand_path);
        }
    }

    #[test]
    fn typelib_unwritable_version_outputs_and_package_moniker_validation() {
        unsafe {
            let tlib = guid("46900041-1234-4690-a001-000000000041");
            let tlib_s = format_guid_braced(&tlib);
            reg_write_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"TypeLib\{tlib_s}\1.0\0\win64"),
                None,
                r"C:\Windows\System32\cat469_ro.tlb",
            );

            let mut tl_cat: *mut c_void = null_mut();
            assert_eq!(GetCatalogHelper(&IID_ITYPELIB_CATALOG_INTERNAL, &mut tl_cat), S_OK);

            // Read-only out_major must fail with E_POINTER and leave out_path == 0 (no HSTRING leak).
            let ro = crate::kernel32::memory::VirtualAlloc(null_mut(), 4096, 0x3000, 0x04);
            assert!(!ro.is_null());
            let mut old_prot = 0u32;
            assert_ne!(crate::kernel32::memory::VirtualProtect(ro, 4096, 0x02, &mut old_prot), 0);
            let mut h_path: usize = 0x1234;
            assert_eq!(
                cat8_get_typelib_path(tl_cat, &tlib, 1, 0, 1, 0, &mut h_path, ro.cast(), null_mut()),
                E_POINTER
            );
            assert_eq!(h_path, 0);
            assert_ne!(crate::kernel32::memory::VirtualFree(ro, 0, 0x8000), 0);

            // Non-empty package HSTRING or invalid HSTRING handle reports unregistered (0).
            let pkg_h = rust_to_hstring("Example.Package_1.0_x64").unwrap();
            assert_eq!(cat8_is_typelib_registered(tl_cat, &tlib, pkg_h, 0), 0);
            WindowsDeleteString(pkg_h);
            assert_eq!(cat8_is_typelib_registered(tl_cat, &tlib, 0x1234, 0), 0);
            assert_eq!(cat8_is_typelib_registered(tl_cat, &Guid::ZERO, 0, 0), 0);

            // WinRT non-empty package_moniker does not falsely resolve system/builtin class.
            let mut winrt_cat: *mut c_void = null_mut();
            assert_eq!(cat_qi::<8>(tl_cat, &IID_IWINRT_CATALOG_INTERNAL, &mut winrt_cat), S_OK);
            let builtin_w = to_wide_z("Windows.Foundation.Uri");
            let pkg_w = to_wide_z("Example.Package_1.0_x64");
            let mut rt_out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                cat5_get_runtime_class_info(
                    winrt_cat, 0, null_mut(), builtin_w.as_ptr(), pkg_w.as_ptr(), 0,
                    &IID_IWINRT_RUNTIME_CLASS_INFO, &mut rt_out, null_mut(),
                ),
                REGDB_E_CLASSNOTREG
            );
            assert!(rt_out.is_null());

            // ProxyStub lookup clears out_clsid on invalid iid.
            let mut internal: *mut c_void = null_mut();
            assert_eq!(cat_qi::<8>(tl_cat, &IID_ICOM_CATALOG_INTERNAL, &mut internal), S_OK);
            let mut ps_out = tlib;
            assert_eq!(cat2_get_proxy_stub_clsid(internal, null(), &mut ps_out), E_POINTER);
            assert_eq!(ps_out, Guid::ZERO);

            assert!(cat_release::<2>(internal) >= 1);
            assert!(cat_release::<5>(winrt_cat) >= 1);
            assert!(cat_release::<8>(tl_cat) >= 1);
            reg_delete_tree(HKEY_CLASSES_ROOT, &format!(r"TypeLib\{tlib_s}"));
        }
    }

    #[test]
    fn refcount_saturation_pins_without_premature_drop() {
        let mut refs = u32::MAX - 1;
        assert_eq!(add_ref_u32(&mut refs), u32::MAX);
        assert_eq!(add_ref_u32(&mut refs), u32::MAX);
        assert_eq!(release_u32(&mut refs), Some(u32::MAX));
        assert_eq!(refs, u32::MAX);

        let mut normal = 2u32;
        assert_eq!(release_u32(&mut normal), Some(1));
        assert_eq!(release_u32(&mut normal), None);
    }
}
