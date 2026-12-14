//! Verified `windows.storage.dll` URL user-choice, association-handler, and
//! Shell COM activation exports:
//! - `GetUserChoiceForUrl` (ref x64 `#33` RVA `0x25b2d0`, Wine 12 spec `#8`)
//! - `SHCoCreateInstanceWorker` (ref x64 `#397` RVA `0x97c80`)
//! - `SHCreateAssocHandler` (ref x64 `#399` RVA `0x1abb90`)
//!
//! ABI and semantics verified read-only via `xcrun llvm-objdump -p/-s/-d`
//! against the Windows x64 `windows.storage.dll` reference and backed solely
//! by existing guest providers (`shell32`, `shlwapi`, `shcore`, `ole32`,
//! `combase`, `advapi32`, `kernel32`).

use crate::advapi32 as reg;
use crate::com::{
    com_add_ref, com_call_slot, com_call_slot_raw, com_release, guid, qi_helper,
    register_host_vtable, register_vtable_once, ComObj, ComPtr, Guid, IID_IShellItem,
};
use crate::kernel32::file::{GetFileAttributesW, SearchPathW};
use crate::misc::combase::interface::method as checked_com_method;
use crate::misc::combase::{WindowsCreateString, WindowsDeleteString, WindowsGetStringRawBuffer};
use crate::misc::ole32::{CLSIDFromString, CoCreateInstance, CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shcore::SHStrDupW;
use crate::misc::shell32::{
    self, accessible, checked_units, registry_default, registry_string, version_string,
    SHAssocEnumHandlers, SHAssocEnumHandlersForProtocolByApplication,
    SHCreateShellItemArrayFromDataObject, SHCreateShellItemArrayFromShellItem,
    SHGetItemFromDataObject,
};
use crate::misc::shlwapi::{PathParseIconLocationW, SHLoadIndirectString};
use crate::strings::to_wide_z;
use crate::types::*;
use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock};

const MAX_WIDE_INPUT: usize = 32_768;
const MAX_CLSID_INPUT: usize = 256;
const MAX_URL_CANDIDATES: u32 = 16_384;
const HSTRING_HEADER_BYTES: usize = 24;

const CLSCTX_INPROC_SERVER: u32 = 0x1;
/// `CLSCTX_LOCAL_SERVER (0x4) | CLSCTX_ENABLE_CLOAKING (0x400)` (`0x18025b87b`).
const CLSCTX_BROKER: u32 = 0x404;

const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const CO_E_CLASSSTRING: HRESULT = 0x8004_01F3u32 as i32;
const HRESULT_NO_ASSOCIATION: HRESULT = 0x8007_0483u32 as i32;
const HRESULT_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;

const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_SET_VALUE: u32 = 0x0000_0002;
const REG_SZ: u32 = 1;

const DOGIF_ONLY_IF_ONE: u32 = 8;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

/// Verified `AHTYPE` dispatch flags in `CAssocHandler::Init` (`0x18006f0d5..0x18006f2e3`).
const AHTYPE_USER_APPLICATION: u32 = 0x08;
const AHTYPE_APPLICATION: u32 = 0x10;
const AHTYPE_MACHINEDEFAULT: u32 = 0x80;
const AHTYPE_PROGID_APPLICATION: u32 = 0x100;

/// Verified `GetUserChoiceForUrl` COM GUIDs from `.rdata`:
/// - `0x1806c81b0`: `CLSID_ShellServiceHostBrokerProvider`
/// - `0x1806c81a0`: `IID_IServiceHostBrokerProvider`
/// - `0x1806c81d0`: service GUID passed to `broker->vtable[3]`
/// - `0x1806c81c0`: statics IID passed to `broker->vtable[3]`
/// - `0x1806d4690`: `CLSID_AppUrlDefaults`
/// - `0x1806eb660`: `IID_IAppUrlDefaults`
const CLSID_SHELL_SERVICE_HOST_BROKER_PROVIDER: Guid = guid("3480a401-bde9-4407-bc02-798a866ac051");
const IID_ISERVICE_HOST_BROKER_PROVIDER: Guid = guid("0f4accb1-d8f9-4011-ba37-2557925a78cf");
const SID_APP_URI_HANDLER_STATICS: Guid = guid("9089c807-d432-4025-b7ab-622b7a253eb3");
const IID_IAPP_URI_HANDLER_STATICS: Guid = guid("5cb6a5e8-dfa2-599c-bbcb-5cdfb401649f");
const CLSID_APP_URL_DEFAULTS: Guid = guid("4e29e41b-d022-4d7d-9ade-e42352c23dd6");
const IID_IAPP_URL_DEFAULTS: Guid = guid("7bd0775a-6b34-4a94-9465-81963c09d4ba");

/// `IAssocHandler` / `IEnumAssocHandlers` / `IAssocHandlerInvoker` / `IExecuteCommand` /
/// `IObjectWithSelection` / `IShellItemArray` IIDs (`shobjidl.idl`).
const IID_IASSOC_HANDLER: Guid = guid("f04061ac-1659-4a3f-a954-775aa57fc083");
const IID_IENUM_ASSOC_HANDLERS: Guid = guid("973810ae-9599-4b88-9e4d-6ee98c9552da");
const IID_IASSOC_HANDLER_INVOKER: Guid = guid("92218cab-ecaa-4335-8133-807fd234c2ee");
const IID_ISHELL_ITEM_ARRAY: Guid = guid("b63ea76d-1f85-456f-a19c-48159efa858b");
const IID_IEXECUTE_COMMAND: Guid = guid("7f9185b0-cb92-43c5-80a9-92277a4f7b54");
const IID_IOBJECT_WITH_SELECTION: Guid = guid("1c9cd5bb-98e9-4491-a60f-31aacc72b83c");

/// `"Undecided"` UTF-16 (`0x1806b3b60`).
const UNDECIDED_UTF16: &[u16] = &[
    b'U' as u16,
    b'n' as u16,
    b'd' as u16,
    b'e' as u16,
    b'c' as u16,
    b'i' as u16,
    b'd' as u16,
    b'e' as u16,
    b'd' as u16,
];

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

unsafe fn prepare_out_ptr<T>(out: *mut *mut T) -> Result<(), HRESULT> {
    if out.is_null() || !accessible(out, 1, true) {
        return Err(E_POINTER);
    }
    out.write_unaligned(null_mut());
    Ok(())
}

unsafe fn read_guid_checked(ptr: *const u8) -> Result<[u8; 16], HRESULT> {
    if ptr.is_null() || !accessible(ptr, 16, false) {
        return Err(E_POINTER);
    }
    let mut bytes = [0u8; 16];
    for (i, slot) in bytes.iter_mut().enumerate() {
        *slot = ptr.add(i).read_unaligned();
    }
    Ok(bytes)
}

unsafe fn read_wide_units_checked(ptr: LPCWSTR, max_units: usize) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let units = checked_units::<u16>(ptr, max_units).map_err(|code| match code {
        err::ERROR_NOACCESS => E_POINTER,
        err::ERROR_INVALID_PARAMETER => E_INVALIDARG,
        other => hresult_from_win32(other),
    })?;
    if units.len() == max_units {
        return Err(E_INVALIDARG);
    }
    Ok(units)
}

unsafe fn read_wide_string_checked(ptr: LPCWSTR, max_units: usize) -> Result<String, HRESULT> {
    let units = read_wide_units_checked(ptr, max_units)?;
    String::from_utf16(&units).map_err(|_| E_INVALIDARG)
}

unsafe fn alloc_cotask_wide_units(units: &[u16]) -> Result<LPWSTR, HRESULT> {
    let total_units = units.len().checked_add(1).ok_or(E_OUTOFMEMORY)?;
    let bytes = total_units.checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    let raw = CoTaskMemAlloc(bytes) as LPWSTR;
    if raw.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (i, &u) in units.iter().enumerate() {
        raw.add(i).write_unaligned(u);
    }
    raw.add(units.len()).write_unaligned(0);
    Ok(raw)
}

/// Validate a guest or host COM object pointer and its `Release` slot before
/// taking ownership in a `ComPtr`, preventing jumps to non-executable memory.
unsafe fn adopt_checked_com(raw: *mut c_void, required_slots: &[usize]) -> Result<ComPtr, HRESULT> {
    if raw.is_null() {
        return Err(E_NOINTERFACE);
    }
    checked_com_method(raw, 2)?;
    let owned = ComPtr::from_raw(raw).ok_or(E_NOINTERFACE)?;
    for &slot in required_slots {
        checked_com_method(owned.as_ptr(), slot)?;
    }
    Ok(owned)
}

/// Call a COM method slot after verifying that the vtable slot holds a
/// validated executable target.
unsafe fn invoke_checked_slot(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    if let Err(hr) = checked_com_method(obj, slot) {
        return hr;
    }
    match com_call_slot_raw(obj, slot, args) {
        Some(ret) => ret as u32 as HRESULT,
        None => E_POINTER,
    }
}

/// RAII wrapper for a `WindowsCreateString`-owned `HSTRING`.
struct OwnedHString(usize);

impl OwnedHString {
    unsafe fn from_units(units: &[u16]) -> Result<Self, HRESULT> {
        if units.is_empty() {
            return Ok(Self(0));
        }
        let len = u32::try_from(units.len()).map_err(|_| E_INVALIDARG)?;
        let mut h = 0usize;
        let hr = WindowsCreateString(units.as_ptr(), len, &mut h);
        if hr < 0 {
            return Err(hr);
        }
        Ok(Self(h))
    }

    fn raw(&self) -> usize {
        self.0
    }
}

impl Drop for OwnedHString {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = WindowsDeleteString(self.0);
            }
            self.0 = 0;
        }
    }
}

/// Validate and copy a borrowed `HSTRING` into a NUL-terminated UTF-16 buffer.
unsafe fn copy_hstring_units_z(handle: usize) -> Result<Vec<u16>, HRESULT> {
    if handle == 0 {
        return Ok(vec![0u16]);
    }
    if !accessible(handle as *const u8, HSTRING_HEADER_BYTES, false) {
        return Err(E_POINTER);
    }
    let mut len: u32 = 0;
    let raw = WindowsGetStringRawBuffer(handle, &mut len);
    let len = len as usize;
    if len > MAX_WIDE_INPUT {
        return Err(E_INVALIDARG);
    }
    if raw.is_null() || !accessible(raw, len + 1, false) {
        return Err(E_POINTER);
    }
    let mut out = Vec::with_capacity(len + 1);
    for i in 0..len {
        out.push(raw.add(i).read_unaligned());
    }
    if raw.add(len).read_unaligned() != 0 {
        return Err(E_INVALIDARG);
    }
    out.push(0);
    Ok(out)
}

// ---------------------------------------------------------------------------
// SHCoCreateInstanceWorker (ref x64 #397, RVA 0x97c80)
// ---------------------------------------------------------------------------

/// `windows.storage.dll!SHCoCreateInstanceWorker`:
/// Activates a Shell or COM class in-process (`CLSCTX_INPROC_SERVER`).
///
/// Verified at `0x180097c80`:
/// - Zeroes `*ppv` first.
/// - If `psz_clsid != NULL`, parses `psz_clsid` via `SHCLSIDFromString`
///   (taking precedence over `pclsid` and failing immediately on parse error).
/// - Otherwise uses `pclsid`.
/// - Checks local built-in Shell classes first (`shell32::create_instance`),
///   then delegates to `ole32::CoCreateInstance(..., CLSCTX_INPROC_SERVER, ...)`,
///   supporting guest `CoRegisterClassObject` factories without loading
///   arbitrary host DLLs from registry `InprocServer32` paths.
pub unsafe extern "win64" fn SHCoCreateInstanceWorker(
    psz_clsid: LPCWSTR,
    pclsid: *const u8,
    punk_outer: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }

    let clsid_bytes = if !psz_clsid.is_null() {
        let mut units = match read_wide_units_checked(psz_clsid, MAX_CLSID_INPUT) {
            Ok(u) => u,
            Err(hr) => return hr,
        };
        units.push(0);
        let mut parsed = [0u8; 16];
        let hr = CLSIDFromString(units.as_ptr(), parsed.as_mut_ptr());
        if hr < 0 {
            return if hr == E_INVALIDARG {
                CO_E_CLASSSTRING
            } else {
                hr
            };
        }
        parsed
    } else if pclsid.is_null() {
        return REGDB_E_CLASSNOTREG;
    } else {
        match read_guid_checked(pclsid) {
            Ok(b) => b,
            Err(hr) => return hr,
        }
    };

    let iid_bytes = match read_guid_checked(riid) {
        Ok(b) => b,
        Err(hr) => return hr,
    };

    if !punk_outer.is_null() {
        for slot in 0..=2 {
            if let Err(hr) = checked_com_method(punk_outer, slot) {
                return hr;
            }
        }
    }

    let clsid = Guid::from_bytes(clsid_bytes);
    let iid = Guid::from_bytes(iid_bytes);
    let mut result: *mut c_void = null_mut();

    let hr = if let Some(hr) = shell32::create_instance(&clsid, &iid, punk_outer, &mut result) {
        hr
    } else {
        CoCreateInstance(
            clsid_bytes.as_ptr(),
            punk_outer,
            CLSCTX_INPROC_SERVER,
            iid_bytes.as_ptr(),
            &mut result,
        )
    };

    if hr >= 0 {
        ppv.write_unaligned(result);
    }
    hr
}

// ---------------------------------------------------------------------------
// GetUserChoiceForUrl (ref x64 #33, RVA 0x25b2d0; Wine 12 spec #8)
// ---------------------------------------------------------------------------

unsafe fn acquire_app_uri_statics() -> Result<ComPtr, HRESULT> {
    let clsid = CLSID_SHELL_SERVICE_HOST_BROKER_PROVIDER.to_bytes();
    let iid = IID_ISERVICE_HOST_BROKER_PROVIDER.to_bytes();
    let mut broker_raw: *mut c_void = null_mut();
    let hr = CoCreateInstance(
        clsid.as_ptr(),
        null_mut(),
        CLSCTX_BROKER,
        iid.as_ptr(),
        &mut broker_raw,
    );
    if hr < 0 {
        return Err(hr);
    }
    let broker = adopt_checked_com(broker_raw, &[3])?;

    let sid = SID_APP_URI_HANDLER_STATICS.to_bytes();
    let statics_iid = IID_IAPP_URI_HANDLER_STATICS.to_bytes();
    let mut statics_raw: *mut c_void = null_mut();
    let hr = invoke_checked_slot(
        broker.as_ptr(),
        3,
        &[
            sid.as_ptr() as u64,
            statics_iid.as_ptr() as u64,
            &mut statics_raw as *mut *mut c_void as u64,
        ],
    );
    if hr < 0 {
        return Err(hr);
    }
    adopt_checked_com(statics_raw, &[14])
}

/// `windows.storage.dll!GetUserChoiceForUrl`:
/// Resolves the user's App URI handler choice for `psz_url` (optional
/// `psz_user_sid`) via the verified `ShellServiceHostBrokerProvider` and
/// `AppUrlDefaults` COM providers.
///
/// Verified at `0x18025b2d0` (`appurldefaults.cpp`) and `0x1804ddc08`:
/// - Zeroes `*ppsz_choice` immediately.
/// - Queries `statics->vtable[14](h_url, h_user_sid, &vec)` (`ERROR_NO_ASSOCIATION`
///   if `vec == NULL`).
/// - If `vec->vtable[7](&count)` yields `0`, returns `S_OK` with `*ppsz_choice = NULL`.
/// - Otherwise activates `CLSID_AppUrlDefaults` (`IID_IAppUrlDefaults`), queries
///   `defaults->vtable[3](progid, host, &state)` (`0`=enabled, `2`=undecided)
///   and `statics->vtable[15](h_progid, h_url, &is_default)` (the verified
///   fallback at `0x1804dddaa` when no StateRepository cache service is present).
/// - Returns the single enabled ProgID, or the single default when undecided,
///   or `"Undecided"` when ambiguous/undecided, or `NULL` when none apply.
pub unsafe extern "win64" fn GetUserChoiceForUrl(
    psz_url: LPCWSTR,
    psz_user_sid: LPCWSTR,
    ppsz_choice: *mut LPWSTR,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppsz_choice) {
        return hr;
    }

    let url_units = match read_wide_units_checked(psz_url, MAX_WIDE_INPUT) {
        Ok(u) if !u.is_empty() => u,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };

    let user_sid_units = if psz_user_sid.is_null() {
        None
    } else {
        match read_wide_units_checked(psz_user_sid, MAX_WIDE_INPUT) {
            Ok(u) => Some(u),
            Err(hr) => return hr,
        }
    };

    let statics = match acquire_app_uri_statics() {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let h_url = match OwnedHString::from_units(&url_units) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    let h_user_sid = match &user_sid_units {
        Some(units) => match OwnedHString::from_units(units) {
            Ok(h) => h,
            Err(hr) => return hr,
        },
        None => OwnedHString(0),
    };

    let mut vec_raw: *mut c_void = null_mut();
    let hr = invoke_checked_slot(
        statics.as_ptr(),
        14,
        &[
            h_url.raw() as u64,
            h_user_sid.raw() as u64,
            &mut vec_raw as *mut *mut c_void as u64,
        ],
    );
    if hr < 0 {
        return hr;
    }
    if vec_raw.is_null() {
        return HRESULT_NO_ASSOCIATION;
    }
    let vec = match adopt_checked_com(vec_raw, &[6, 7]) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let mut count: u32 = 0;
    let hr = invoke_checked_slot(vec.as_ptr(), 7, &[&mut count as *mut u32 as u64]);
    if hr < 0 {
        return hr;
    }
    if count == 0 {
        return S_OK;
    }
    if count > MAX_URL_CANDIDATES {
        return E_OUTOFMEMORY;
    }

    let defaults_clsid = CLSID_APP_URL_DEFAULTS.to_bytes();
    let defaults_iid = IID_IAPP_URL_DEFAULTS.to_bytes();
    let mut defaults_raw: *mut c_void = null_mut();
    let hr = CoCreateInstance(
        defaults_clsid.as_ptr(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        defaults_iid.as_ptr(),
        &mut defaults_raw,
    );
    if hr < 0 {
        return hr;
    }
    let defaults = match adopt_checked_com(defaults_raw, &[3]) {
        Ok(d) => d,
        Err(hr) => return hr,
    };

    let mut enabled_count: u32 = 0;
    let mut default_count: u32 = 0;
    let mut has_undecided = false;
    let mut enabled_choice: Option<Vec<u16>> = None;
    let mut default_choice: Option<Vec<u16>> = None;

    for i in 0..count {
        if enabled_count > 1 {
            break;
        }
        let mut pair = [0usize; 2];
        let hr = invoke_checked_slot(vec.as_ptr(), 6, &[i as u64, pair.as_mut_ptr() as u64]);
        if hr < 0 {
            return hr;
        }

        let first_z = match copy_hstring_units_z(pair[0]) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        let second_z = match copy_hstring_units_z(pair[1]) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        let second_no_nul = &second_z[..second_z.len().saturating_sub(1)];

        // Exact argument order verified at 0x18025b422..0x18025b467:
        // state initialized to 1; rdx = pair[1], r8 = pair[0], r9 = &state.
        let mut state: u32 = 1;
        let hr = invoke_checked_slot(
            defaults.as_ptr(),
            3,
            &[
                second_z.as_ptr() as u64,
                first_z.as_ptr() as u64,
                &mut state as *mut u32 as u64,
            ],
        );
        if hr < 0 {
            return hr;
        }
        if state == 0 {
            enabled_choice = Some(second_no_nul.to_vec());
            enabled_count = enabled_count.saturating_add(1);
        } else if state == 2 {
            has_undecided = true;
        }

        // Verified fallback at 0x1804dddaa: statics->vtable[15](h_progid, h_url, &is_default).
        let h_progid = match OwnedHString::from_units(second_no_nul) {
            Ok(h) => h,
            Err(hr) => return hr,
        };
        let mut is_default: u8 = 0;
        let hr = invoke_checked_slot(
            statics.as_ptr(),
            15,
            &[
                h_progid.raw() as u64,
                h_url.raw() as u64,
                &mut is_default as *mut u8 as u64,
            ],
        );
        if hr < 0 {
            return hr;
        }
        if is_default != 0 {
            default_choice = Some(second_no_nul.to_vec());
            default_count = default_count.saturating_add(1);
        }
    }

    let selected: Option<&[u16]> = if enabled_count == 1 && !has_undecided {
        enabled_choice.as_deref()
    } else if default_count == 1 && has_undecided {
        default_choice.as_deref()
    } else if has_undecided || enabled_count > 1 {
        Some(UNDECIDED_UTF16)
    } else {
        None
    };

    if let Some(units) = selected {
        let copy = match alloc_cotask_wide_units(units) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        ppsz_choice.write_unaligned(copy);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// SHCreateAssocHandler (ref x64 #399, RVA 0x1abb90)
// ---------------------------------------------------------------------------

struct RegKey(usize);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = reg::RegCloseKey(self.raw());
        }
    }
}

impl RegKey {
    fn raw(&self) -> HANDLE {
        self.0 as HANDLE
    }

    fn open(root: HANDLE, path: &str) -> Result<Self, HRESULT> {
        if root.is_null() || path.contains('\0') {
            return Err(E_INVALIDARG);
        }
        let mut h: HANDLE = null_mut();
        let status =
            unsafe { reg::RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, KEY_READ, &mut h) };
        if status != 0 {
            return Err(hresult_from_win32(status));
        }
        Ok(Self(h as usize))
    }

    fn child(&self, path: &str) -> Result<Self, HRESULT> {
        Self::open(self.raw(), path)
    }

    fn open_class(name: &str) -> Option<Self> {
        if name.is_empty() {
            return None;
        }
        let sub = format!(r"Software\Classes\{name}");
        Self::open(HKCU, &sub)
            .or_else(|_| Self::open(HKCR, name))
            .or_else(|_| Self::open(HKLM, &sub))
            .ok()
    }

    fn has_value(&self, name: &str) -> bool {
        let mut bytes = 0u32;
        unsafe {
            reg::RegQueryValueExW(
                self.raw(),
                to_wide_z(name).as_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut bytes,
            ) == 0
        }
    }

    fn text(&self, path: &str, name: Option<&str>) -> Option<String> {
        if let Some(name) = name {
            registry_string(self.raw(), path, Some(name))
        } else {
            registry_default(self.raw(), path)
        }
    }

    fn first_subkey(&self) -> Option<String> {
        let mut buf = [0u16; 256];
        let mut cap = buf.len() as u32;
        let status = unsafe {
            reg::RegEnumKeyExW(
                self.raw(),
                0,
                buf.as_mut_ptr(),
                &mut cap,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if status != 0 {
            return None;
        }
        String::from_utf16(buf.get(..cap as usize)?).ok()
    }
}

fn valid_component(s: &str) -> bool {
    !s.is_empty() && !s.contains(['\\', '/', '\0'])
}

fn valid_scheme(s: &str) -> bool {
    let mut bytes = s.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn application_leaf(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn is_unc_path(s: &str) -> bool {
    s.starts_with(r"\\") || s.starts_with("//")
}

fn find_local_file(name: &str) -> Option<String> {
    if name.is_empty() || is_unc_path(name) || name.contains(['*', '?', '"', '\0']) {
        return None;
    }
    let wide = to_wide_z(name);
    let mut out = [0u16; 260];
    let n = unsafe {
        SearchPathW(
            null(),
            wide.as_ptr(),
            null(),
            out.len() as u32,
            out.as_mut_ptr(),
            null_mut(),
        )
    } as usize;
    if n == 0 || n >= out.len() {
        return None;
    }
    let attrs = unsafe { GetFileAttributesW(out.as_ptr()) };
    if attrs == u32::MAX || attrs & 0x10 != 0 {
        return None;
    }
    let resolved = String::from_utf16(&out[..n]).ok()?;
    if is_unc_path(&resolved) {
        return None;
    }
    Some(resolved)
}

fn command_executable(command: &str) -> Result<String, HRESULT> {
    let command = command.trim_start();
    if let Some(quoted) = command.strip_prefix('"') {
        let (exe, _) = quoted.split_once('"').ok_or(HRESULT_FILE_NOT_FOUND)?;
        return find_local_file(exe).ok_or(HRESULT_FILE_NOT_FOUND);
    }
    for (offset, _) in command.match_indices([' ', '\t']) {
        if command[..offset].encode_utf16().count() >= 260 {
            return Err(HRESULT_FILE_NOT_FOUND);
        }
        if let Some(exe) = find_local_file(&command[..offset]) {
            return Ok(exe);
        }
    }
    find_local_file(command).ok_or(HRESULT_FILE_NOT_FOUND)
}

fn localized_text(value: String) -> Option<String> {
    if !value.starts_with('@') {
        return Some(value);
    }
    let mut buf = vec![0u16; 4096];
    let hr = unsafe {
        SHLoadIndirectString(
            to_wide_z(&value).as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            null_mut(),
        )
    };
    if hr < 0 {
        return None;
    }
    String::from_utf16(&buf[..buf.iter().position(|&x| x == 0)?]).ok()
}

fn parse_icon_location(value: String) -> Option<(String, i32)> {
    let mut buf = to_wide_z(&value);
    let index = unsafe { PathParseIconLocationW(buf.as_mut_ptr()) };
    let path = String::from_utf16(&buf[..buf.iter().position(|&u| u == 0)?]).ok()?;
    if path.starts_with('%') {
        return None;
    }
    find_local_file(&path).map(|resolved| (resolved, index))
}

fn parse_delegate_clsid(value: &str) -> Option<Guid> {
    if value.len() != 38 || !value.starts_with('{') || !value.ends_with('}') {
        return None;
    }
    let mut bytes = [0u8; 16];
    let hr = unsafe { CLSIDFromString(to_wide_z(value).as_ptr(), bytes.as_mut_ptr()) };
    (hr >= 0 && bytes != [0u8; 16]).then(|| Guid::from_bytes(bytes))
}

fn selection_limit(model: Option<&str>, delegated: bool) -> usize {
    match model.map(str::to_ascii_lowercase).as_deref() {
        Some("single") => 1,
        Some("document") => 15,
        Some("player") if !delegated => 100,
        Some("player") => usize::MAX,
        None if delegated => usize::MAX,
        None => 15,
        _ => 1,
    }
}

fn open_default_verb(root: &RegKey) -> Result<RegKey, HRESULT> {
    let shell = root.child("shell")?;
    if let Some(verbs) = shell.text("", None) {
        for verb in verbs
            .split(',')
            .map(str::trim)
            .filter(|v| valid_component(v))
        {
            if let Ok(key) = shell.child(verb) {
                return Ok(key);
            }
        }
    }
    if let Ok(key) = shell.child("open") {
        return Ok(key);
    }
    let first = shell.first_subkey().ok_or(HRESULT_FILE_NOT_FOUND)?;
    shell.child(&first)
}

/// Register a guest-local user-selected executable under
/// `HKCU\Software\Classes\Applications\<leaf>\shell\open\command` (verified at
/// `0x18006f8e4` + `.rdata` `0x1806f8430` / `0x1806f8418`). Never touches host.
unsafe fn register_user_application(exe_path: &str, leaf: &str) -> Result<(), HRESULT> {
    let sub = format!(r"Software\Classes\Applications\{leaf}\shell\open\command");
    let mut key: HANDLE = null_mut();
    let status = reg::RegCreateKeyExW(
        HKCU,
        to_wide_z(&sub).as_ptr(),
        0,
        null_mut(),
        0,
        KEY_READ | KEY_SET_VALUE,
        null_mut(),
        &mut key,
        null_mut(),
    );
    if status != 0 {
        return Err(hresult_from_win32(status));
    }
    let key = RegKey(key as usize);
    let cmd = format!("\"{exe_path}\" \"%1\"");
    let cmd_w = to_wide_z(&cmd);
    let status = reg::RegSetValueExW(
        key.raw(),
        null(),
        0,
        REG_SZ,
        cmd_w.as_ptr().cast(),
        (cmd_w.len() * 2) as u32,
    );
    if status != 0 {
        return Err(hresult_from_win32(status));
    }
    Ok(())
}

/// Enumerate handlers via the existing `SHAssocEnumHandlers` /
/// `SHAssocEnumHandlersForProtocolByApplication` provider to check whether
/// `exe` appears for `subject`.
unsafe fn enumerated_contains_exe(
    subject: &str,
    protocol: bool,
    recommended_only: bool,
    exe: &str,
) -> Result<bool, HRESULT> {
    let mut enumerator: LPVOID = null_mut();
    let hr = if protocol {
        SHAssocEnumHandlersForProtocolByApplication(
            to_wide_z(subject).as_ptr(),
            &IID_IENUM_ASSOC_HANDLERS,
            &mut enumerator,
        )
    } else {
        SHAssocEnumHandlers(
            to_wide_z(subject).as_ptr(),
            u32::from(recommended_only),
            &mut enumerator,
        )
    };
    if hr < 0 {
        return Err(hr);
    }
    let Some(enumerator) = ComPtr::from_raw(enumerator) else {
        return Ok(false);
    };
    loop {
        let mut item: LPVOID = null_mut();
        let mut fetched: u32 = 0;
        let next_hr = com_call_slot(
            enumerator.as_ptr(),
            3,
            1,
            &mut item as *mut LPVOID as u64,
            &mut fetched as *mut u32 as u64,
        );
        if next_hr < 0 || fetched == 0 || item.is_null() {
            break;
        }
        let item = match ComPtr::from_raw(item) {
            Some(p) => p,
            None => continue,
        };
        let mut name: LPWSTR = null_mut();
        if com_call_slot(item.as_ptr(), 3, &mut name as *mut LPWSTR as u64, 0, 0) >= 0
            && !name.is_null()
        {
            let matched = read_wide_string_checked(name, MAX_WIDE_INPUT)
                .ok()
                .is_some_and(|s| s.eq_ignore_ascii_case(exe));
            CoTaskMemFree(name.cast());
            if matched {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

struct AssocHandlerData {
    subject: Arc<str>,
    protocol: bool,
    exe: String,
    label: String,
    icon: (String, i32),
    delegate: Option<Guid>,
    max_items: usize,
}

#[derive(Clone)]
struct AssocInvocation {
    handler: Arc<AssocHandlerData>,
    selection: ComPtr,
}

type AssocHandlerObj = *mut ComObj<Arc<AssocHandlerData>>;
type AssocInvokerObj = *mut ComObj<AssocInvocation>;

unsafe fn copy_cotask_str(text: &str, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() || !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    SHStrDupW(to_wide_z(text).as_ptr(), out)
}

unsafe fn selection_from_data_object(pdo: LPVOID) -> Result<ComPtr, HRESULT> {
    if pdo.is_null() {
        return Err(E_INVALIDARG);
    }
    for slot in 0..=3 {
        checked_com_method(pdo, slot)?;
    }
    let object = ComPtr::retain(pdo).ok_or(E_INVALIDARG)?;
    let mut array: LPVOID = null_mut();
    let array_iid = IID_ISHELL_ITEM_ARRAY.to_bytes();
    let hr = SHCreateShellItemArrayFromDataObject(object.as_ptr(), array_iid.as_ptr(), &mut array);
    if hr < 0 {
        let mut item: LPVOID = null_mut();
        let fallback = SHGetItemFromDataObject(
            object.as_ptr(),
            DOGIF_ONLY_IF_ONE,
            IID_IShellItem.to_bytes().as_ptr(),
            &mut item,
        );
        if fallback < 0 {
            return Err(hr);
        }
        let item = ComPtr::from_raw(item).ok_or(E_FAIL)?;
        let hr2 =
            SHCreateShellItemArrayFromShellItem(item.as_ptr(), array_iid.as_ptr(), &mut array);
        if hr2 < 0 {
            return Err(hr2);
        }
    }
    ComPtr::from_raw(array).ok_or(E_FAIL)
}

unsafe fn item_extension(items: LPVOID, index: u32) -> Option<String> {
    let mut item: LPVOID = null_mut();
    if com_call_slot(items, 8, index as u64, &mut item as *mut LPVOID as u64, 0) < 0 {
        return None;
    }
    let item = ComPtr::from_raw(item)?;
    let mut path: LPWSTR = null_mut();
    if com_call_slot(
        item.as_ptr(),
        5,
        SIGDN_FILESYSPATH as u64,
        &mut path as *mut LPWSTR as u64,
        0,
    ) < 0
    {
        return None;
    }
    let text = read_wide_string_checked(path, MAX_WIDE_INPUT).ok();
    CoTaskMemFree(path.cast());
    let text = text?;
    let leaf = application_leaf(&text);
    let dot = leaf.rfind('.')?;
    (dot + 1 < leaf.len()).then(|| leaf[dot..].to_lowercase())
}

impl AssocInvocation {
    unsafe fn prepare(this: AssocHandlerObj, pdo: LPVOID) -> Result<Self, HRESULT> {
        Ok(Self {
            handler: ComObj::inner(this).clone(),
            selection: selection_from_data_object(pdo)?,
        })
    }

    unsafe fn supports(&self) -> bool {
        let handler = &self.handler;
        let items = self.selection.as_ptr();
        let mut count: u32 = 0;
        if handler.protocol
            || com_call_slot(items, 7, &mut count as *mut u32 as u64, 0, 0) < 0
            || count == 0
            || count as usize > handler.max_items
        {
            return false;
        }
        let mut known = HashSet::from([handler.subject.to_lowercase()]);
        for index in 0..count {
            let Some(ext) = item_extension(items, index) else {
                return false;
            };
            if known.contains(&ext) {
                continue;
            }
            if !enumerated_contains_exe(&ext, false, false, &handler.exe).unwrap_or(false) {
                return false;
            }
            known.insert(ext);
        }
        true
    }

    unsafe fn execute(&self) -> HRESULT {
        if !self.supports() {
            return HRESULT_NO_ASSOCIATION;
        }
        let Some(delegate) = self.handler.delegate else {
            log::warn!("IAssocHandler::Invoke requires an in-process DelegateExecute handler");
            return hresult_from_win32(err::ERROR_NOT_SUPPORTED);
        };
        let mut cmd_raw: LPVOID = null_mut();
        let clsid = delegate.to_bytes();
        let iid = IID_IEXECUTE_COMMAND.to_bytes();
        let hr = SHCoCreateInstanceWorker(
            null(),
            clsid.as_ptr(),
            null_mut(),
            iid.as_ptr(),
            &mut cmd_raw,
        );
        if hr < 0 {
            return hr;
        }
        let cmd = match adopt_checked_com(cmd_raw, &[0, 9]) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        let mut sel_raw: LPVOID = null_mut();
        let sel_iid = IID_IOBJECT_WITH_SELECTION.to_bytes();
        let hr = invoke_checked_slot(
            cmd.as_ptr(),
            0,
            &[sel_iid.as_ptr() as u64, &mut sel_raw as *mut LPVOID as u64],
        );
        if hr < 0 {
            return hr;
        }
        let sel = match adopt_checked_com(sel_raw, &[3]) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        let hr = invoke_checked_slot(sel.as_ptr(), 3, &[self.selection.as_ptr() as u64]);
        if hr != S_OK {
            return hr;
        }
        invoke_checked_slot(cmd.as_ptr(), 9, &[])
    }
}

unsafe extern "win64" fn invoker_qi(
    this: AssocInvokerObj,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IASSOC_HANDLER_INVOKER])
}

unsafe extern "win64" fn invoker_supports(this: AssocInvokerObj) -> HRESULT {
    if ComObj::inner(this).supports() {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn invoker_invoke(this: AssocInvokerObj) -> HRESULT {
    ComObj::inner(this).clone().execute()
}

unsafe extern "win64" fn handler_qi(
    this: AssocHandlerObj,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IASSOC_HANDLER])
}

unsafe extern "win64" fn handler_get_name(this: AssocHandlerObj, out: *mut LPWSTR) -> HRESULT {
    copy_cotask_str(&ComObj::inner(this).exe, out)
}

unsafe extern "win64" fn handler_get_ui_name(this: AssocHandlerObj, out: *mut LPWSTR) -> HRESULT {
    copy_cotask_str(&ComObj::inner(this).label, out)
}

unsafe extern "win64" fn handler_get_icon(
    this: AssocHandlerObj,
    out: *mut LPWSTR,
    index: *mut i32,
) -> HRESULT {
    if out.is_null() || !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if index.is_null() || !accessible(index, 1, true) {
        return E_POINTER;
    }
    let (path, resource) = &ComObj::inner(this).icon;
    let hr = copy_cotask_str(path, out);
    index.write_unaligned(if hr < 0 { 0 } else { *resource });
    hr
}

unsafe extern "win64" fn handler_is_recommended(this: AssocHandlerObj) -> HRESULT {
    let item = ComObj::inner(this);
    match enumerated_contains_exe(&item.subject, item.protocol, true, &item.exe) {
        Ok(true) => S_OK,
        Ok(false) => S_FALSE,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn handler_make_default(
    _this: AssocHandlerObj,
    description: LPCWSTR,
) -> HRESULT {
    match read_wide_string_checked(description, MAX_WIDE_INPUT) {
        Ok(s) if !s.is_empty() => {}
        _ => return E_INVALIDARG,
    }
    log::warn!("IAssocHandler::MakeDefault requires user selection in a default-app picker");
    hresult_from_win32(err::ERROR_ACCESS_DENIED)
}

unsafe extern "win64" fn handler_invoke(this: AssocHandlerObj, pdo: LPVOID) -> HRESULT {
    match AssocInvocation::prepare(this, pdo) {
        Ok(inv) => inv.execute(),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn handler_create_invoker(
    this: AssocHandlerObj,
    pdo: LPVOID,
    out: *mut LPVOID,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(out) {
        return hr;
    }
    let inv = match AssocInvocation::prepare(this, pdo) {
        Ok(inv) => inv,
        Err(hr) => return hr,
    };
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    let vt = register_vtable_once(&VTBL, || {
        [
            invoker_qi as *const () as usize,
            com_add_ref::<AssocInvocation> as *const () as usize,
            com_release::<AssocInvocation> as *const () as usize,
            invoker_supports as *const () as usize,
            invoker_invoke as *const () as usize,
        ]
    });
    register_host_vtable(IID_IASSOC_HANDLER_INVOKER, vt, 5);
    out.write_unaligned(ComObj::new(vt, inv).cast());
    S_OK
}

unsafe fn new_assoc_handler(data: Arc<AssocHandlerData>) -> LPVOID {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    let vt = register_vtable_once(&VTBL, || {
        [
            handler_qi as *const () as usize,
            com_add_ref::<Arc<AssocHandlerData>> as *const () as usize,
            com_release::<Arc<AssocHandlerData>> as *const () as usize,
            handler_get_name as *const () as usize,
            handler_get_ui_name as *const () as usize,
            handler_get_icon as *const () as usize,
            handler_is_recommended as *const () as usize,
            handler_make_default as *const () as usize,
            handler_invoke as *const () as usize,
            handler_create_invoker as *const () as usize,
        ]
    });
    register_host_vtable(IID_IASSOC_HANDLER, vt, 10);
    ComObj::new(vt, data).cast()
}

/// `windows.storage.dll!SHCreateAssocHandler`:
/// Constructs an `IAssocHandler` for `(flags, psz_ext, psz_app)` backed by the
/// guest registry and VFS.
///
/// Verified at `0x1801abb90` -> `0x1801ac7ec` -> `0x18006efa8` -> `0x18006f054`:
/// - `flags` (`AHTYPE`):
///   - `0x08` (`AHTYPE_USER_APPLICATION`): validates guest-local executable path,
///     registers `"<exe>" "%1"` under guest `HKCU\Software\Classes\Applications\<leaf>`,
///     and opens `Applications\<leaf>` without rejecting `NoOpenWith`.
///   - `0x10` / `0x100`: opens `Applications\<leaf>` and rejects `NoOpenWith`.
///   - `0x80`: opens `Applications\<leaf>`, rejects `NoOpenWith`, and requires
///     `psz_ext` under `SupportedTypes` when that subkey exists (`0x1805b9c5c`).
///   - `0x20` / `0x40` / other: opens ProgID or protocol class `<psz_app>`
///     (extension when `psz_ext` begins with `.`, protocol otherwise; `0x18006d700`).
pub unsafe extern "win64" fn SHCreateAssocHandler(
    flags: u32,
    psz_ext: LPCWSTR,
    psz_app: LPCWSTR,
    ppah: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppah) {
        return hr;
    }

    let ext = match read_wide_string_checked(psz_ext, MAX_WIDE_INPUT) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let app = match read_wide_string_checked(psz_app, MAX_WIDE_INPUT) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if !valid_component(&ext) || app.is_empty() {
        return E_INVALIDARG;
    }

    let is_extension = ext.starts_with('.');
    if is_extension {
        if ext.len() <= 1 || ext.contains(['*', '?', ':']) {
            return E_INVALIDARG;
        }
    } else if ext.contains(':') || !valid_scheme(&ext) {
        return E_INVALIDARG;
    }

    let leaf = application_leaf(&app);
    let root = match flags {
        AHTYPE_USER_APPLICATION => {
            if !valid_component(leaf) {
                return E_FAIL;
            }
            let Some(resolved) = find_local_file(&app) else {
                return E_FAIL;
            };
            if register_user_application(&resolved, leaf).is_err() {
                return E_FAIL;
            }
            match RegKey::open_class(&format!(r"Applications\{leaf}")) {
                Some(k) => k,
                None => return E_FAIL,
            }
        }
        AHTYPE_APPLICATION | AHTYPE_MACHINEDEFAULT | AHTYPE_PROGID_APPLICATION => {
            if !valid_component(leaf) {
                return E_FAIL;
            }
            let Some(k) = RegKey::open_class(&format!(r"Applications\{leaf}")) else {
                return E_FAIL;
            };
            if k.has_value("NoOpenWith") {
                return E_FAIL;
            }
            if flags == AHTYPE_MACHINEDEFAULT {
                if let Ok(types) = k.child("SupportedTypes") {
                    if !types.has_value(&ext) {
                        return E_FAIL;
                    }
                }
            }
            k
        }
        _ => {
            if !valid_component(&app) {
                return E_FAIL;
            }
            let Some(k) = RegKey::open_class(&app) else {
                return E_FAIL;
            };
            if k.has_value("NoOpenWith") {
                return E_FAIL;
            }
            k
        }
    };

    let Ok(verb) = open_default_verb(&root) else {
        return E_FAIL;
    };
    let Some(command) = verb.text("command", None) else {
        return E_FAIL;
    };
    let Ok(exe) = command_executable(&command) else {
        return E_FAIL;
    };

    let exe_leaf = application_leaf(&exe);
    let app_key = RegKey::open_class(&format!(r"Applications\{exe_leaf}"));
    let label = root
        .text("Application", Some("ApplicationName"))
        .or_else(|| app_key.as_ref()?.text("", Some("FriendlyAppName")))
        .and_then(localized_text)
        .filter(|s| !s.is_empty())
        .or_else(|| version_string(&exe, "FileDescription"))
        .unwrap_or_else(|| {
            exe_leaf
                .rsplit_once('.')
                .map_or(exe_leaf, |(stem, _)| stem)
                .to_owned()
        });
    let icon = app_key
        .as_ref()
        .and_then(|k| k.text("DefaultIcon", None))
        .or_else(|| root.text("Application", Some("ApplicationIcon")))
        .or_else(|| root.text("DefaultIcon", None))
        .and_then(parse_icon_location)
        .unwrap_or_else(|| (exe.clone(), 0));
    let delegate = verb
        .text("command", Some("DelegateExecute"))
        .and_then(|s| parse_delegate_clsid(&s));
    let max_items = selection_limit(
        verb.text("", Some("MultiSelectModel")).as_deref(),
        delegate.is_some(),
    );

    let handler = Arc::new(AssocHandlerData {
        subject: Arc::from(ext),
        protocol: !is_extension,
        exe,
        label,
        icon,
        delegate,
        max_items,
    });
    ppah.write_unaligned(new_assoc_handler(handler));
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, register_vtable_ptrs, IID_IClassFactory, IID_IUnknown};
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use crate::misc::shell32::{ILFree, SHCreateDataObject, SHSimpleIDListFromPath};
    use crate::strings::from_wide;
    use std::sync::atomic::{AtomicU32, Ordering};

    const CLSID_SHELL_DESKTOP: Guid = guid("00021400-0000-0000-c000-000000000046");
    const IID_ISHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
    const IID_IDATA_OBJECT: Guid = guid("0000010e-0000-0000-c000-000000000046");
    const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;

    struct OwnedKeys(Vec<(HANDLE, String)>);

    impl OwnedKeys {
        fn new() -> Self {
            Self(Vec::new())
        }

        unsafe fn create(&mut self, root: HANDLE, sub: &str) -> RegKey {
            let mut h: HANDLE = null_mut();
            let status = reg::RegCreateKeyExW(
                root,
                to_wide_z(sub).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_READ | KEY_SET_VALUE,
                null_mut(),
                &mut h,
                null_mut(),
            );
            assert_eq!(status, 0);
            self.0.push((root, sub.to_owned()));
            RegKey(h as usize)
        }

        fn track(&mut self, root: HANDLE, sub: String) {
            self.0.push((root, sub));
        }
    }

    impl Drop for OwnedKeys {
        fn drop(&mut self) {
            for (root, sub) in self.0.drain(..).rev() {
                unsafe {
                    let _ = reg::RegDeleteTreeW(root, to_wide_z(&sub).as_ptr());
                }
            }
        }
    }

    unsafe fn reg_put(key: &RegKey, name: &str, value: &str) {
        let wide_val = to_wide_z(value);
        let wide_name = to_wide_z(name);
        let name_ptr = if name.is_empty() {
            null()
        } else {
            wide_name.as_ptr()
        };
        assert_eq!(
            reg::RegSetValueExW(
                key.raw(),
                name_ptr,
                0,
                REG_SZ,
                wide_val.as_ptr().cast(),
                (wide_val.len() * 2) as u32,
            ),
            0
        );
    }

    // --- Mock COM providers for GetUserChoiceForUrl native tests ---

    #[derive(Clone)]
    struct MockUrlCandidate {
        host: String,
        progid: String,
        state: u32,
        is_default: bool,
    }

    #[derive(Clone)]
    struct MockUrlScenario {
        candidates: Option<Vec<MockUrlCandidate>>,
        expected_url: String,
        expected_sid: Option<String>,
        bad_statics_slot15: bool,
    }

    struct MockVec {
        items: Vec<(OwnedHString, OwnedHString)>,
    }

    unsafe extern "win64" fn mock_vec_qi(
        this: *mut ComObj<MockVec>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    unsafe extern "win64" fn mock_vec_get_at(
        this: *mut ComObj<MockVec>,
        index: u32,
        out: *mut [usize; 2],
    ) -> HRESULT {
        let items = &ComObj::inner(this).items;
        let Some((h0, h1)) = items.get(index as usize) else {
            return E_INVALIDARG;
        };
        out.write_unaligned([h0.raw(), h1.raw()]);
        S_OK
    }

    unsafe extern "win64" fn mock_vec_get_size(
        this: *mut ComObj<MockVec>,
        out: *mut u32,
    ) -> HRESULT {
        out.write_unaligned(ComObj::inner(this).items.len() as u32);
        S_OK
    }

    unsafe fn new_mock_vec(candidates: &[MockUrlCandidate]) -> LPVOID {
        static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vt = register_vtable_once(&VTBL, || {
            [
                mock_vec_qi as *const () as usize,
                com_add_ref::<MockVec> as *const () as usize,
                com_release::<MockVec> as *const () as usize,
                0,
                0,
                0,
                mock_vec_get_at as *const () as usize,
                mock_vec_get_size as *const () as usize,
            ]
        });
        let mut items = Vec::with_capacity(candidates.len());
        for c in candidates {
            let h0 = OwnedHString::from_units(&c.host.encode_utf16().collect::<Vec<_>>()).unwrap();
            let h1 =
                OwnedHString::from_units(&c.progid.encode_utf16().collect::<Vec<_>>()).unwrap();
            items.push((h0, h1));
        }
        ComObj::new(vt, MockVec { items }).cast()
    }

    struct MockStatics {
        scenario: Arc<MockUrlScenario>,
    }

    unsafe extern "win64" fn mock_statics_qi(
        this: *mut ComObj<MockStatics>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IAPP_URI_HANDLER_STATICS])
    }

    unsafe extern "win64" fn mock_statics_find(
        this: *mut ComObj<MockStatics>,
        h_url: usize,
        h_sid: usize,
        out_vec: *mut LPVOID,
    ) -> HRESULT {
        let sc = &ComObj::inner(this).scenario;
        let url_z = copy_hstring_units_z(h_url).unwrap();
        let url = String::from_utf16(&url_z[..url_z.len() - 1]).unwrap();
        if url != sc.expected_url {
            return E_INVALIDARG;
        }
        match &sc.expected_sid {
            Some(expected) => {
                let sid_z = copy_hstring_units_z(h_sid).unwrap();
                let sid = String::from_utf16(&sid_z[..sid_z.len() - 1]).unwrap();
                if &sid != expected {
                    return E_INVALIDARG;
                }
            }
            None => {
                if h_sid != 0 {
                    return E_INVALIDARG;
                }
            }
        }
        match &sc.candidates {
            Some(list) => {
                out_vec.write_unaligned(new_mock_vec(list));
                S_OK
            }
            None => {
                out_vec.write_unaligned(null_mut());
                S_OK
            }
        }
    }

    unsafe extern "win64" fn mock_statics_is_default(
        this: *mut ComObj<MockStatics>,
        h_progid: usize,
        h_url: usize,
        out_default: *mut u8,
    ) -> HRESULT {
        let sc = &ComObj::inner(this).scenario;
        let prog_z = copy_hstring_units_z(h_progid).unwrap();
        let prog = String::from_utf16(&prog_z[..prog_z.len() - 1]).unwrap();
        let url_z = copy_hstring_units_z(h_url).unwrap();
        let url = String::from_utf16(&url_z[..url_z.len() - 1]).unwrap();
        assert_eq!(url, sc.expected_url);
        let flag = sc
            .candidates
            .as_ref()
            .and_then(|list| list.iter().find(|c| c.progid == prog))
            .is_some_and(|c| c.is_default);
        out_default.write_unaligned(u8::from(flag));
        S_OK
    }

    unsafe fn new_mock_statics(scenario: Arc<MockUrlScenario>) -> LPVOID {
        static GOOD_VTBL: OnceLock<[usize; 16]> = OnceLock::new();
        static BAD_VTBL: OnceLock<[usize; 16]> = OnceLock::new();
        static NON_EXEC_SENTINEL: AtomicU32 = AtomicU32::new(0x1234_5678);
        let vt = if scenario.bad_statics_slot15 {
            BAD_VTBL
                .get_or_init(|| {
                    let mut t = [0usize; 16];
                    t[0] = mock_statics_qi as *const () as usize;
                    t[1] = com_add_ref::<MockStatics> as *const () as usize;
                    t[2] = com_release::<MockStatics> as *const () as usize;
                    t[14] = mock_statics_find as *const () as usize;
                    register_vtable_ptrs(&[t[0], t[1], t[2], t[14]]);
                    t[15] = &NON_EXEC_SENTINEL as *const AtomicU32 as usize;
                    t
                })
                .as_ptr()
        } else {
            register_vtable_once(&GOOD_VTBL, || {
                let mut t = [0usize; 16];
                t[0] = mock_statics_qi as *const () as usize;
                t[1] = com_add_ref::<MockStatics> as *const () as usize;
                t[2] = com_release::<MockStatics> as *const () as usize;
                t[14] = mock_statics_find as *const () as usize;
                t[15] = mock_statics_is_default as *const () as usize;
                t
            })
        };
        ComObj::new(vt, MockStatics { scenario }).cast()
    }

    struct MockBroker {
        scenario: Arc<MockUrlScenario>,
    }

    unsafe extern "win64" fn mock_broker_qi(
        this: *mut ComObj<MockBroker>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ISERVICE_HOST_BROKER_PROVIDER])
    }

    unsafe extern "win64" fn mock_broker_get_service(
        this: *mut ComObj<MockBroker>,
        sid: *const Guid,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        if sid.read_unaligned() != SID_APP_URI_HANDLER_STATICS
            || iid.read_unaligned() != IID_IAPP_URI_HANDLER_STATICS
        {
            return E_NOINTERFACE;
        }
        out.write_unaligned(new_mock_statics(ComObj::inner(this).scenario.clone()));
        S_OK
    }

    unsafe fn new_mock_broker(scenario: Arc<MockUrlScenario>) -> LPVOID {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vt = register_vtable_once(&VTBL, || {
            [
                mock_broker_qi as *const () as usize,
                com_add_ref::<MockBroker> as *const () as usize,
                com_release::<MockBroker> as *const () as usize,
                mock_broker_get_service as *const () as usize,
            ]
        });
        ComObj::new(vt, MockBroker { scenario }).cast()
    }

    struct MockDefaults {
        scenario: Arc<MockUrlScenario>,
    }

    unsafe extern "win64" fn mock_defaults_qi(
        this: *mut ComObj<MockDefaults>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IAPP_URL_DEFAULTS])
    }

    unsafe extern "win64" fn mock_defaults_query(
        this: *mut ComObj<MockDefaults>,
        progid: LPCWSTR,
        host: LPCWSTR,
        out_state: *mut u32,
    ) -> HRESULT {
        let p = from_wide(progid);
        let h = from_wide(host);
        let sc = &ComObj::inner(this).scenario;
        if let Some(cand) = sc
            .candidates
            .as_ref()
            .and_then(|list| list.iter().find(|c| c.progid == p && c.host == h))
        {
            out_state.write_unaligned(cand.state);
        }
        S_OK
    }

    unsafe fn new_mock_defaults(scenario: Arc<MockUrlScenario>) -> LPVOID {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vt = register_vtable_once(&VTBL, || {
            [
                mock_defaults_qi as *const () as usize,
                com_add_ref::<MockDefaults> as *const () as usize,
                com_release::<MockDefaults> as *const () as usize,
                mock_defaults_query as *const () as usize,
            ]
        });
        ComObj::new(vt, MockDefaults { scenario }).cast()
    }

    enum FactoryKind {
        Broker(Arc<MockUrlScenario>),
        Defaults(Arc<MockUrlScenario>),
        Delegate(Arc<AtomicU32>),
    }

    struct TestFactory(FactoryKind);

    unsafe extern "win64" fn test_factory_qi(
        this: *mut ComObj<TestFactory>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IClassFactory])
    }

    unsafe extern "win64" fn test_factory_create(
        this: *mut ComObj<TestFactory>,
        outer: LPVOID,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        out.write_unaligned(null_mut());
        if !outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        let requested = iid.read_unaligned();
        match &ComObj::inner(this).0 {
            FactoryKind::Broker(sc) => {
                if requested != IID_ISERVICE_HOST_BROKER_PROVIDER && requested != IID_IUnknown {
                    return E_NOINTERFACE;
                }
                out.write_unaligned(new_mock_broker(sc.clone()));
                S_OK
            }
            FactoryKind::Defaults(sc) => {
                if requested != IID_IAPP_URL_DEFAULTS && requested != IID_IUnknown {
                    return E_NOINTERFACE;
                }
                out.write_unaligned(new_mock_defaults(sc.clone()));
                S_OK
            }
            FactoryKind::Delegate(hits) => {
                if requested != IID_IEXECUTE_COMMAND && requested != IID_IUnknown {
                    return E_NOINTERFACE;
                }
                out.write_unaligned(new_mock_execute_cmd(hits.clone()));
                S_OK
            }
        }
    }

    unsafe extern "win64" fn test_factory_lock(
        _this: *mut ComObj<TestFactory>,
        _l: BOOL,
    ) -> HRESULT {
        S_OK
    }

    unsafe fn new_test_factory(kind: FactoryKind) -> ComPtr {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vt = register_vtable_once(&VTBL, || {
            [
                test_factory_qi as *const () as usize,
                com_add_ref::<TestFactory> as *const () as usize,
                com_release::<TestFactory> as *const () as usize,
                test_factory_create as *const () as usize,
                test_factory_lock as *const () as usize,
            ]
        });
        ComPtr::from_raw(ComObj::new(vt, TestFactory(kind)).cast()).unwrap()
    }

    // --- Mock DelegateExecute COM object (IExecuteCommand + IObjectWithSelection) ---

    struct MockExecCmd {
        hits: Arc<AtomicU32>,
        sel_count: AtomicU32,
    }

    unsafe extern "win64" fn exec_qi(
        this: *mut ComObj<MockExecCmd>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(
            this,
            iid,
            out,
            &[IID_IEXECUTE_COMMAND, IID_IOBJECT_WITH_SELECTION],
        )
    }

    unsafe extern "win64" fn exec_set_selection(
        this: *mut ComObj<MockExecCmd>,
        items: LPVOID,
    ) -> HRESULT {
        let mut count: u32 = 0;
        if com_call_slot(items, 7, &mut count as *mut u32 as u64, 0, 0) < 0 {
            return E_FAIL;
        }
        ComObj::inner(this).sel_count.store(count, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "win64" fn exec_execute(this: *mut ComObj<MockExecCmd>) -> HRESULT {
        let inner = ComObj::inner(this);
        if inner.sel_count.load(Ordering::SeqCst) == 0 {
            return E_FAIL;
        }
        inner.hits.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe fn new_mock_execute_cmd(hits: Arc<AtomicU32>) -> LPVOID {
        static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
        let vt = register_vtable_once(&VTBL, || {
            let mut t = [0usize; 10];
            t[0] = exec_qi as *const () as usize;
            t[1] = com_add_ref::<MockExecCmd> as *const () as usize;
            t[2] = com_release::<MockExecCmd> as *const () as usize;
            // Slot 3 is shared with IObjectWithSelection::SetSelection when QI returns self.
            t[3] = exec_set_selection as *const () as usize;
            t[9] = exec_execute as *const () as usize;
            t
        });
        ComObj::new(
            vt,
            MockExecCmd {
                hits,
                sel_count: AtomicU32::new(0),
            },
        )
        .cast()
    }

    struct RegisteredClass(u32);

    impl Drop for RegisteredClass {
        fn drop(&mut self) {
            unsafe {
                let _ = CoRevokeClassObject(self.0);
            }
        }
    }

    unsafe fn register_class(clsid: Guid, factory: &ComPtr, ctx: u32) -> RegisteredClass {
        let mut cookie = 0u32;
        assert_eq!(
            CoRegisterClassObject(
                clsid.to_bytes().as_ptr(),
                factory.as_ptr(),
                ctx,
                1, // REGCLS_MULTIPLEUSE
                &mut cookie,
            ),
            S_OK
        );
        RegisteredClass(cookie)
    }

    #[test]
    fn sh_co_create_instance_worker_string_clsid_override_and_guest_factory() {
        unsafe {
            // Unaligned ppv, pclsid, and riid validation.
            let mut bad_out = null_mut();
            assert_eq!(
                SHCoCreateInstanceWorker(
                    null(),
                    null(),
                    null_mut(),
                    IID_ISHELL_FOLDER.to_bytes().as_ptr(),
                    &mut bad_out,
                ),
                REGDB_E_CLASSNOTREG
            );
            assert!(bad_out.is_null());
            assert_eq!(
                SHCoCreateInstanceWorker(
                    null(),
                    CLSID_SHELL_DESKTOP.to_bytes().as_ptr(),
                    null_mut(),
                    IID_ISHELL_FOLDER.to_bytes().as_ptr(),
                    null_mut(),
                ),
                E_POINTER
            );

            // psz_clsid takes precedence over pclsid and rejects invalid syntax immediately.
            let invalid = to_wide_z("not-a-clsid");
            let mut out = 1usize as LPVOID;
            assert_eq!(
                SHCoCreateInstanceWorker(
                    invalid.as_ptr(),
                    CLSID_SHELL_DESKTOP.to_bytes().as_ptr(),
                    null_mut(),
                    IID_ISHELL_FOLDER.to_bytes().as_ptr(),
                    &mut out,
                ),
                CO_E_CLASSSTRING
            );
            assert!(out.is_null());

            // Positive built-in shell activation via string CLSID with unaligned out/riid.
            let desktop_str = to_wide_z("{00021400-0000-0000-C000-000000000046}");
            let mut packed_iid = [0xAAu8; 18];
            packed_iid[1..17].copy_from_slice(&IID_ISHELL_FOLDER.to_bytes());
            let mut packed_out = [0x5Au8; 10];
            let out_ptr = packed_out.as_mut_ptr().add(1).cast::<LPVOID>();
            assert_eq!(
                SHCoCreateInstanceWorker(
                    desktop_str.as_ptr(),
                    null(),
                    null_mut(),
                    packed_iid.as_ptr().add(1),
                    out_ptr,
                ),
                S_OK
            );
            assert_eq!((packed_out[0], packed_out[9]), (0x5A, 0x5A));
            let desktop = out_ptr.read_unaligned();
            assert!(!desktop.is_null());
            // The shell keeps a permanent reference to its desktop singleton.
            assert!(com_call_release(desktop) >= 1);

            // Reject non-executable punk_outer.
            let mut fake_vtbl = [0usize; 3];
            let fake_slot = 0x1234u32;
            fake_vtbl[0] = &fake_slot as *const u32 as usize;
            fake_vtbl[1] = fake_vtbl[0];
            fake_vtbl[2] = fake_vtbl[0];
            let mut fake_obj = fake_vtbl.as_ptr();
            assert_eq!(
                SHCoCreateInstanceWorker(
                    null(),
                    CLSID_SHELL_DESKTOP.to_bytes().as_ptr(),
                    (&mut fake_obj as *mut *const usize).cast(),
                    IID_IUnknown.to_bytes().as_ptr(),
                    &mut bad_out,
                ),
                E_POINTER
            );

            // Positive activation of a guest-registered in-proc COM class.
            let custom_clsid = guid("7f6d9b11-53a4-4e82-92ab-6c10e7d4a201");
            let hits = Arc::new(AtomicU32::new(0));
            let factory = new_test_factory(FactoryKind::Delegate(hits.clone()));
            let _reg = register_class(custom_clsid, &factory, CLSCTX_INPROC_SERVER);
            let mut packed_clsid = [0xCCu8; 18];
            packed_clsid[1..17].copy_from_slice(&custom_clsid.to_bytes());
            let mut cmd: LPVOID = null_mut();
            assert_eq!(
                SHCoCreateInstanceWorker(
                    null(),
                    packed_clsid.as_ptr().add(1),
                    null_mut(),
                    IID_IEXECUTE_COMMAND.to_bytes().as_ptr(),
                    &mut cmd,
                ),
                S_OK
            );
            assert!(!cmd.is_null());
            assert_eq!(com_call_release(cmd), 0);
        }
    }

    #[test]
    fn get_user_choice_for_url_routes_through_verified_com_providers() {
        unsafe {
            let url = to_wide_z("https://example.invalid/open");
            let sid = to_wide_z("S-1-5-21-1000");

            // Invalid arguments and unregistered service provider fail honestly.
            let mut out: LPWSTR = 1usize as LPWSTR;
            assert_eq!(
                GetUserChoiceForUrl(url.as_ptr(), null(), null_mut()),
                E_POINTER
            );
            assert_eq!(GetUserChoiceForUrl(null(), null(), &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(
                GetUserChoiceForUrl(url.as_ptr(), null(), &mut out),
                REGDB_E_CLASSNOTREG
            );
            assert!(out.is_null());

            // Case 1: single enabled candidate -> returns its ProgID (unaligned output).
            let sc_single = Arc::new(MockUrlScenario {
                candidates: Some(vec![MockUrlCandidate {
                    host: "example.invalid".into(),
                    progid: "App.Choice.Single".into(),
                    state: 0,
                    is_default: false,
                }]),
                expected_url: "https://example.invalid/open".into(),
                expected_sid: Some("S-1-5-21-1000".into()),
                bad_statics_slot15: false,
            });
            let f_broker = new_test_factory(FactoryKind::Broker(sc_single.clone()));
            let f_defaults = new_test_factory(FactoryKind::Defaults(sc_single));
            let _r1 = register_class(CLSID_SHELL_SERVICE_HOST_BROKER_PROVIDER, &f_broker, 4);
            let _r2 = register_class(CLSID_APP_URL_DEFAULTS, &f_defaults, 1);

            let mut packed = [0xA5u8; 10];
            let unaligned_out = packed.as_mut_ptr().add(1).cast::<LPWSTR>();
            assert_eq!(
                GetUserChoiceForUrl(url.as_ptr(), sid.as_ptr(), unaligned_out),
                S_OK
            );
            assert_eq!((packed[0], packed[9]), (0xA5, 0xA5));
            let got = unaligned_out.read_unaligned();
            assert!(!got.is_null());
            assert_eq!(from_wide(got), "App.Choice.Single");
            CoTaskMemFree(got.cast());
            drop(_r2);
            drop(_r1);

            // Case 2: undecided + single default -> returns default ProgID.
            let sc_default = Arc::new(MockUrlScenario {
                candidates: Some(vec![
                    MockUrlCandidate {
                        host: "example.invalid".into(),
                        progid: "App.Choice.One".into(),
                        state: 2,
                        is_default: false,
                    },
                    MockUrlCandidate {
                        host: "example.invalid".into(),
                        progid: "App.Choice.Default".into(),
                        state: 2,
                        is_default: true,
                    },
                ]),
                expected_url: "https://example.invalid/open".into(),
                expected_sid: None,
                bad_statics_slot15: false,
            });
            let f_broker = new_test_factory(FactoryKind::Broker(sc_default.clone()));
            let f_defaults = new_test_factory(FactoryKind::Defaults(sc_default));
            let _r1 = register_class(CLSID_SHELL_SERVICE_HOST_BROKER_PROVIDER, &f_broker, 4);
            let _r2 = register_class(CLSID_APP_URL_DEFAULTS, &f_defaults, 1);
            let mut choice: LPWSTR = null_mut();
            assert_eq!(GetUserChoiceForUrl(url.as_ptr(), null(), &mut choice), S_OK);
            assert_eq!(from_wide(choice), "App.Choice.Default");
            CoTaskMemFree(choice.cast());
            drop(_r2);
            drop(_r1);

            // Case 3: multiple enabled -> returns "Undecided".
            let sc_multi = Arc::new(MockUrlScenario {
                candidates: Some(vec![
                    MockUrlCandidate {
                        host: "example.invalid".into(),
                        progid: "App.A".into(),
                        state: 0,
                        is_default: false,
                    },
                    MockUrlCandidate {
                        host: "example.invalid".into(),
                        progid: "App.B".into(),
                        state: 0,
                        is_default: false,
                    },
                ]),
                expected_url: "https://example.invalid/open".into(),
                expected_sid: None,
                bad_statics_slot15: false,
            });
            let f_broker = new_test_factory(FactoryKind::Broker(sc_multi.clone()));
            let f_defaults = new_test_factory(FactoryKind::Defaults(sc_multi));
            let _r1 = register_class(CLSID_SHELL_SERVICE_HOST_BROKER_PROVIDER, &f_broker, 4);
            let _r2 = register_class(CLSID_APP_URL_DEFAULTS, &f_defaults, 1);
            choice = null_mut();
            assert_eq!(GetUserChoiceForUrl(url.as_ptr(), null(), &mut choice), S_OK);
            assert_eq!(from_wide(choice), "Undecided");
            CoTaskMemFree(choice.cast());
            drop(_r2);
            drop(_r1);

            // Case 4: empty vector -> S_OK with NULL output; NULL vector -> ERROR_NO_ASSOCIATION.
            let sc_empty = Arc::new(MockUrlScenario {
                candidates: Some(Vec::new()),
                expected_url: "https://example.invalid/open".into(),
                expected_sid: None,
                bad_statics_slot15: false,
            });
            let f_broker = new_test_factory(FactoryKind::Broker(sc_empty));
            let _r1 = register_class(CLSID_SHELL_SERVICE_HOST_BROKER_PROVIDER, &f_broker, 4);
            choice = 1usize as LPWSTR;
            assert_eq!(GetUserChoiceForUrl(url.as_ptr(), null(), &mut choice), S_OK);
            assert!(choice.is_null());
            drop(_r1);

            let sc_null = Arc::new(MockUrlScenario {
                candidates: None,
                expected_url: "https://example.invalid/open".into(),
                expected_sid: None,
                bad_statics_slot15: false,
            });
            let f_broker = new_test_factory(FactoryKind::Broker(sc_null));
            let _r1 = register_class(CLSID_SHELL_SERVICE_HOST_BROKER_PROVIDER, &f_broker, 4);
            assert_eq!(
                GetUserChoiceForUrl(url.as_ptr(), null(), &mut choice),
                HRESULT_NO_ASSOCIATION
            );
            assert!(choice.is_null());
            drop(_r1);

            // Case 5: non-executable slot 15 in statics is rejected with E_POINTER.
            let sc_bad = Arc::new(MockUrlScenario {
                candidates: Some(vec![MockUrlCandidate {
                    host: "example.invalid".into(),
                    progid: "App.BadSlot".into(),
                    state: 0,
                    is_default: false,
                }]),
                expected_url: "https://example.invalid/open".into(),
                expected_sid: None,
                bad_statics_slot15: true,
            });
            let f_broker = new_test_factory(FactoryKind::Broker(sc_bad.clone()));
            let f_defaults = new_test_factory(FactoryKind::Defaults(sc_bad));
            let _r1 = register_class(CLSID_SHELL_SERVICE_HOST_BROKER_PROVIDER, &f_broker, 4);
            let _r2 = register_class(CLSID_APP_URL_DEFAULTS, &f_defaults, 1);
            assert_eq!(
                GetUserChoiceForUrl(url.as_ptr(), null(), &mut choice),
                E_POINTER
            );
            assert!(choice.is_null());
        }
    }

    #[test]
    fn sh_create_assoc_handler_progid_application_supported_types_and_delegate_invoke() {
        unsafe {
            let win_dir = r"Q:\ChoiceMount";
            let mount = crate::path::tests::temp_mount(win_dir);
            for leaf in [
                "viewer.exe",
                "app-tool.exe",
                "user-picked.exe",
                "doc1.choice-ext",
                "doc2.choice-ext",
                "other.diff-ext",
            ] {
                std::fs::write(mount.root.join(leaf), b"fixture").unwrap();
            }

            let mut keys = OwnedKeys::new();
            let delegate_clsid = guid("88a3f112-40b9-4d7c-a42e-117722883399");
            let delegate_str = "{88a3f112-40b9-4d7c-a42e-117722883399}";
            let hits = Arc::new(AtomicU32::new(0));
            let del_factory = new_test_factory(FactoryKind::Delegate(hits.clone()));
            let _del_reg = register_class(delegate_clsid, &del_factory, CLSCTX_INPROC_SERVER);

            // Register ProgID with friendly name, icon, MultiSelectModel=Single, and DelegateExecute.
            let ext_key = keys.create(HKCR, ".choice-ext");
            reg_put(&ext_key, "", "Port.Choice.Prog.1");
            keys.track(HKCR, "Port.Choice.Prog.1".to_owned());
            let verb_key = keys.create(HKCR, r"Port.Choice.Prog.1\shell\open");
            reg_put(&verb_key, "MultiSelectModel", "Single");
            let cmd_key = keys.create(HKCR, r"Port.Choice.Prog.1\shell\open\command");
            reg_put(&cmd_key, "", r#""Q:\ChoiceMount\viewer.exe" "%1""#);
            reg_put(&cmd_key, "DelegateExecute", delegate_str);
            let app_meta = keys.create(HKCR, r"Port.Choice.Prog.1\Application");
            reg_put(&app_meta, "ApplicationName", "Choice Viewer");
            reg_put(
                &app_meta,
                "ApplicationIcon",
                r"Q:\ChoiceMount\viewer.exe,-3",
            );

            // Unaligned output pointer for SHCreateAssocHandler (0x20 ProgID).
            let mut packed = [0x3Cu8; 10];
            let out_ptr = packed.as_mut_ptr().add(1).cast::<LPVOID>();
            assert_eq!(
                SHCreateAssocHandler(
                    0x20,
                    to_wide_z(".choice-ext").as_ptr(),
                    to_wide_z("Port.Choice.Prog.1").as_ptr(),
                    out_ptr,
                ),
                S_OK
            );
            assert_eq!((packed[0], packed[9]), (0x3C, 0x3C));
            let handler = out_ptr.read_unaligned();
            assert!(!handler.is_null());

            // Verify GetName, GetUIName, GetIconLocation, IsRecommended, MakeDefault.
            let mut s: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(handler, 3, &mut s as *mut LPWSTR as u64, 0, 0),
                S_OK
            );
            assert_eq!(from_wide(s), r"Q:\ChoiceMount\viewer.exe");
            CoTaskMemFree(s.cast());

            s = null_mut();
            assert_eq!(
                com_call_slot(handler, 4, &mut s as *mut LPWSTR as u64, 0, 0),
                S_OK
            );
            assert_eq!(from_wide(s), "Choice Viewer");
            CoTaskMemFree(s.cast());

            let mut icon: LPWSTR = null_mut();
            let mut idx: i32 = 0;
            assert_eq!(
                com_call_slot(
                    handler,
                    5,
                    &mut icon as *mut LPWSTR as u64,
                    &mut idx as *mut i32 as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(from_wide(icon), r"Q:\ChoiceMount\viewer.exe");
            assert_eq!(idx, -3);
            CoTaskMemFree(icon.cast());

            assert_eq!(com_call_slot(handler, 6, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(handler, 7, 0, 0, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(handler, 7, to_wide_z("Desc").as_ptr() as u64, 0, 0),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );

            // CreateInvoker + DelegateExecute Invoke via SHCoCreateInstanceWorker.
            let pidl1 =
                SHSimpleIDListFromPath(to_wide_z(r"Q:\ChoiceMount\doc1.choice-ext").as_ptr());
            let pidl2 =
                SHSimpleIDListFromPath(to_wide_z(r"Q:\ChoiceMount\doc2.choice-ext").as_ptr());
            assert!(!pidl1.is_null() && !pidl2.is_null());
            let one = [pidl1.cast_const()];
            let two = [pidl1.cast_const(), pidl2.cast_const()];
            let mut dobj1: LPVOID = null_mut();
            let mut dobj2: LPVOID = null_mut();
            assert_eq!(
                SHCreateDataObject(
                    null(),
                    1,
                    one.as_ptr(),
                    null_mut(),
                    IID_IDATA_OBJECT.to_bytes().as_ptr(),
                    &mut dobj1
                ),
                S_OK
            );
            assert_eq!(
                SHCreateDataObject(
                    null(),
                    2,
                    two.as_ptr(),
                    null_mut(),
                    IID_IDATA_OBJECT.to_bytes().as_ptr(),
                    &mut dobj2
                ),
                S_OK
            );
            ILFree(pidl1);
            ILFree(pidl2);

            let mut inv1: LPVOID = null_mut();
            assert_eq!(
                com_call_slot(handler, 9, dobj1 as u64, &mut inv1 as *mut LPVOID as u64, 0),
                S_OK
            );
            assert_eq!(com_call_release(dobj1), 0);
            assert_eq!(com_call_slot(inv1, 3, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(inv1, 4, 0, 0, 0), S_OK);
            assert_eq!(hits.load(Ordering::SeqCst), 1);
            assert_eq!(com_call_release(inv1), 0);

            // MultiSelectModel=Single rejects 2 items.
            let mut inv2: LPVOID = null_mut();
            assert_eq!(
                com_call_slot(handler, 9, dobj2 as u64, &mut inv2 as *mut LPVOID as u64, 0),
                S_OK
            );
            assert_eq!(com_call_release(dobj2), 0);
            assert_eq!(com_call_slot(inv2, 3, 0, 0, 0), S_FALSE);
            assert_eq!(com_call_slot(inv2, 4, 0, 0, 0), HRESULT_NO_ASSOCIATION);
            assert_eq!(com_call_release(inv2), 0);
            assert_eq!(com_call_release(handler), 0);

            // AHTYPE_APPLICATION (0x10), AHTYPE_MACHINEDEFAULT (0x80) SupportedTypes + NoOpenWith.
            let app_root = keys.create(HKCR, r"Applications\app-tool.exe");
            let app_cmd = keys.create(HKCR, r"Applications\app-tool.exe\shell\open\command");
            reg_put(&app_cmd, "", r#""Q:\ChoiceMount\app-tool.exe" "%1""#);
            let sup = keys.create(HKCR, r"Applications\app-tool.exe\SupportedTypes");
            reg_put(&sup, ".other", "");

            let mut h_app: LPVOID = null_mut();
            assert_eq!(
                SHCreateAssocHandler(
                    AHTYPE_MACHINEDEFAULT,
                    to_wide_z(".choice-ext").as_ptr(),
                    to_wide_z("app-tool.exe").as_ptr(),
                    &mut h_app,
                ),
                E_FAIL
            );
            assert!(h_app.is_null());

            reg_put(&sup, ".choice-ext", "");
            assert_eq!(
                SHCreateAssocHandler(
                    AHTYPE_MACHINEDEFAULT,
                    to_wide_z(".choice-ext").as_ptr(),
                    to_wide_z("app-tool.exe").as_ptr(),
                    &mut h_app,
                ),
                S_OK
            );
            assert_eq!(com_call_release(h_app), 0);

            reg_put(&app_root, "NoOpenWith", "");
            assert_eq!(
                SHCreateAssocHandler(
                    AHTYPE_APPLICATION,
                    to_wide_z(".choice-ext").as_ptr(),
                    to_wide_z("app-tool.exe").as_ptr(),
                    &mut h_app,
                ),
                E_FAIL
            );

            // AHTYPE_USER_APPLICATION (0x08) registers under HKCU\Software\Classes\Applications\<leaf>.
            keys.track(
                HKCU,
                r"Software\Classes\Applications\user-picked.exe".to_owned(),
            );
            assert_eq!(
                SHCreateAssocHandler(
                    AHTYPE_USER_APPLICATION,
                    to_wide_z(".choice-ext").as_ptr(),
                    to_wide_z(r"Q:\ChoiceMount\user-picked.exe").as_ptr(),
                    &mut h_app,
                ),
                S_OK
            );
            let mut picked_name: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(h_app, 3, &mut picked_name as *mut LPWSTR as u64, 0, 0),
                S_OK
            );
            assert_eq!(from_wide(picked_name), r"Q:\ChoiceMount\user-picked.exe");
            CoTaskMemFree(picked_name.cast());
            assert_eq!(com_call_release(h_app), 0);

            // UNC path is rejected.
            assert_eq!(
                SHCreateAssocHandler(
                    AHTYPE_USER_APPLICATION,
                    to_wide_z(".choice-ext").as_ptr(),
                    to_wide_z(r"\\server\share\user-picked.exe").as_ptr(),
                    &mut h_app,
                ),
                E_FAIL
            );

            // Protocol handler (no leading dot) resolves via protocol branch.
            let proto = keys.create(HKCR, "choice-proto");
            reg_put(&proto, "URL Protocol", "");
            let proto_cmd = keys.create(HKCR, r"choice-proto\shell\open\command");
            reg_put(&proto_cmd, "", r#""Q:\ChoiceMount\viewer.exe" "%1""#);
            let mut h_proto: LPVOID = null_mut();
            assert_eq!(
                SHCreateAssocHandler(
                    0x20,
                    to_wide_z("choice-proto").as_ptr(),
                    to_wide_z("choice-proto").as_ptr(),
                    &mut h_proto,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(h_proto, 6, 0, 0, 0), S_OK);
            assert_eq!(com_call_release(h_proto), 0);
        }
    }
}
