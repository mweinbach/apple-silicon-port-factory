//! Verified ordinal-only `windows.storage.dll` protocol and URL handler
//! enumeration exports replacing the Wine 12 stub rows in `db/wine12_exports.tsv`:
//!
//! - `#915` (`SHAssocEnumHandlersForUrl`, Wine 12 `windows.storage.spec` line 67:
//!   `915 stub @`; retail Windows 11 24H2 x64 `windows.storage.dll`
//!   `10.0.26100.863`, SHA-256
//!   `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//!   ImageBase `0x180000000`, RVA `0x1ab530..0x1ab850`; matching public
//!   `Windows.Storage.pdb` SHA-256
//!   `706a78772d03ec8e8b28d668c05c977bc86f166a4a91ef193d4fb46c7d770916`,
//!   public symbol
//!   `?SHAssocEnumHandlersForUrl@@YAJPEBGW4ASSOC_FILTER@@_NAEBU_GUID@@PEAPEAX@Z`).
//! - `#916` (`SHAssocEnumHandlersForProtocolByApplicationInternal`, Wine 12
//!   `windows.storage.spec` line 68: `916 stub @`; retail Windows 11 24H2 x64
//!   `windows.storage.dll` RVA `0x1ab400..0x1ab523`; `SHAssocEnumHandlersForProtocolByApplication`
//!   at RVA `0x376360` tail-jumps directly to `#916` with `edx = 0`).
//!
//! # Historical ordinal stability (verified offline against retail x64 DLL + PDB pairs)
//! - `10.0.10240.17976` (Win10 1507): `#915` absent, `#916` absent.
//! - `10.0.14393.3085` / `10.0.15063.1928` / `10.0.16299.1237` (Win10 1607..1709):
//!   `#915` = 4-arg `?SHAssocEnumHandlersForUrl@@YAJPEBGW4ASSOC_FILTER@@AEBU_GUID@@PEAPEAX@Z`,
//!   `#916` absent.
//! - `10.0.17134.1098` / `10.0.18362.449` / `10.0.19041.329` (Win10 1803..22H2):
//!   `#915` = 5-arg `?SHAssocEnumHandlersForUrl@@YAJPEBGW4ASSOC_FILTER@@_NAEBU_GUID@@PEAPEAX@Z`,
//!   `#916` absent.
//! - `10.0.22000.282` / `10.0.22621.317` / `10.0.26100.863` / `10.0.28000.1575` (Win11 21H2+):
//!   `#915` = 5-arg `SHAssocEnumHandlersForUrl`,
//!   `#916` = `SHAssocEnumHandlersForProtocolByApplicationInternal`.
//! - Neither ordinal has ever been assigned to a different function in
//!   `windows.storage.dll`. `shell32.dll` `#915` (`SHCreateLocalServer`) and
//!   `#916` (`GetSettingsEnvironmentInstance`) are unrelated and must not alias.
//!
//! # Verified retail Win64 ABI and semantics
//! - `#915`:
//!   `HRESULT WINAPI SHAssocEnumHandlersForUrl(PCWSTR pszUrl, ASSOC_FILTER filter, bool fIncludeProtocolHandlers, REFIID riid, void **ppv)`
//!   - 3rd argument is C++ 1-byte `bool` (`_N` in mangled symbol; retail reads
//!     `r8b` at `0x1801ab564` and compares `byte ptr [rsp + 0x30], 0` at
//!     `0x1801ab5f9`). Upper 56 bits of `r8` are ignored.
//!   - Queries `StateRepoHelpers::CreateStateRepoProgidArray(AssociationType::Uri [2], pszUrl, ...)`
//!     via WinRT `Windows.System.Internal.Launch.LauncherQueryInfo`
//!     (`IID_ILauncherQueryInfoStatics` `dca3c552-9d75-54a4-b78b-5c7fbfd8504b`,
//!     slot 11 `FindProgIds`). When no guest factory is registered
//!     (`REGDB_E_CLASSNOTREG` / `CLASS_E_CLASSNOTAVAILABLE`), StateRepo contributes
//!     zero URL handlers rather than aborting registry protocol enumeration.
//!   - Only when `fIncludeProtocolHandlers != 0` (`r8b != 0`): extracts scheme
//!     via `UrlGetPartW(pszUrl, szScheme[0x20], &cch, URL_PART_SCHEME [1], 0)`
//!     (`0x1801ab604..0x1801ab620`) and appends protocol handlers for that scheme.
//!   - Returns `HRESULT_FROM_WIN32(ERROR_NO_ASSOCIATION)` (`0x80070483`) when
//!     zero handlers are collected (`0x1801ab6a7`), otherwise `QueryInterface(riid, ppv)`
//!     on `CEnumProtocolHandlers` (`QITAB` at `0x180656d88`: `IID_IEnumAssocHandlers`
//!     `973810ae-9599-4b88-9e4d-6ee98c9552da` and `IID_IUnknown` only).
//! - `#916`:
//!   `HRESULT WINAPI SHAssocEnumHandlersForProtocolByApplicationInternal(PCWSTR protocol, ASSOC_FILTER filter, REFIID riid, void **ppv)`
//!   - Zeroes `*ppv` at entry (`0x1801ab41e`).
//!   - Reuses guest `SHAssocEnumHandlersForProtocolByApplication` and real
//!     registry enumeration in `shlwapi/assoc/handlers.rs` (plus optional guest
//!     WinRT `LauncherQueryInfo` with `AssociationType::Protocol [1]`).
//!   - Supports `ASSOC_FILTER_NONE (0)`, `ASSOC_FILTER_RECOMMENDED (1)` (verified
//!     caller at `0x180522a44`), and internal bit 12 (`0x1000`, verified in `#915`
//!     at `0x1801ab7b8`, `_FillEnumForProtocolByAppAssocReg` at `0x1801ac74e`,
//!     and `AreNewHandlersFound` at `0x1801ab266`), which filters via
//!     `CAssocHandler::IsRecentlyInstalled` (`0x18030da10`: checks
//!     `HKCU\Software\Microsoft\Windows\CurrentVersion\ApplicationAssociationToasts`
//!     DWORD `"{progid}_{subject}" == 0` and `<progid>\NoRecentlyInstalledPrompt`).
//!   - Returns `0x80070483` (`ERROR_NO_ASSOCIATION`) when zero handlers match,
//!     or `E_NOINTERFACE` for unsupported `riid` when handlers exist.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32 as reg;
use crate::com::private::PrivateComTable;
use crate::com::{guid, register_host_vtable, write_null_out, ComPtr, Guid, IID_IUnknown};
use crate::misc::combase::interface::method as checked_com_method;
use crate::misc::combase::{
    RoGetActivationFactory, WindowsCreateString, WindowsDeleteString, WindowsGetStringRawBuffer,
};
use crate::misc::ole32::CoTaskMemFree;
use crate::misc::shell32::{
    accessible, checked_units, SHAssocEnumHandlersForProtocolByApplication,
};
use crate::misc::shlwapi::UrlGetPartW;
use crate::strings::to_wide_z;
use crate::types::{
    err, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, LPCWSTR, LPVOID,
    LPWSTR, S_FALSE, S_OK,
};
use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};

const IID_IENUM_ASSOC_HANDLERS: Guid = guid("973810ae-9599-4b88-9e4d-6ee98c9552da");
const IID_IASSOC_HANDLER: Guid = guid("f04061ac-1659-4a3f-a954-775aa57fc083");
const IID_IOBJECT_WITH_PROG_ID: Guid = guid("71e806fb-8dee-46fc-bf8c-7748a8a1ae13");
/// `0x1806b1f38`: `ILauncherQueryInfoStatics` queried by `CreateStateRepoProgidArray`.
const IID_ILAUNCHER_QUERY_INFO_STATICS: Guid = guid("dca3c552-9d75-54a4-b78b-5c7fbfd8504b");
/// `0x1806b1f50`: `RuntimeClass_Windows_System_Internal_Launch_LauncherQueryInfo`.
const RUNTIME_CLASS_LAUNCHER_QUERY_INFO: &str = "Windows.System.Internal.Launch.LauncherQueryInfo";

const ASSOC_TYPE_PROTOCOL: u32 = 1;
const ASSOC_TYPE_URI: u32 = 2;
/// Retail internal `ASSOC_FILTER` bit 12 (`bt r13d, 0xc`) filtering to recently installed handlers.
const ASSOC_FILTER_RECENTLY_INSTALLED: u32 = 0x1000;
/// `AHTYPE` value (`0x40`) passed to `SHCreateCAssocHandler` in `#915` (`0x1801ab7aa`) and
/// `_FillEnumForProtocolByAppAssocReg` (`0x1801ac740`).
const AHTYPE_PROGID: u32 = 0x40;
const URL_PART_SCHEME: u32 = 1;
/// Retail `UrlGetPartW` scheme buffer capacity (`0x1801ab604: mov dword ptr [rsp + 0x50], 0x20`).
const MAX_SCHEME_CCH: usize = 0x20;
/// Retail `IsRecentlyInstalled` toast value name buffer (`0x18030db18: mov edx, 0x104`).
const MAX_TOAST_VALUE_CCH: usize = 0x104;
const MAX_WIDE_INPUT: usize = 32_768;
const MAX_HANDLERS: usize = 16_384;
const HSTRING_HEADER_BYTES: usize = 24;

const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_DWORD: u32 = 4;

const HRESULT_NO_ASSOCIATION: HRESULT = 0x8007_0483u32 as i32;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const TOASTS_REG_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\ApplicationAssociationToasts";

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

unsafe fn prepare_out_ptr(out: *mut LPVOID) -> Result<(), HRESULT> {
    if !enum_output(out, 1) {
        return Err(E_POINTER);
    }
    write_null_out(out);
    Ok(())
}

unsafe fn read_guid_checked(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if ptr.is_null() || !accessible(ptr, 1, false) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

unsafe fn read_wide_string_checked(ptr: LPCWSTR, max_units: usize) -> Result<String, HRESULT> {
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
    String::from_utf16(&units).map_err(|_| E_INVALIDARG)
}

fn valid_protocol_scheme(s: &str) -> bool {
    if s.is_empty() || s.contains(['\\', '/', '\0', ':']) {
        return false;
    }
    let mut bytes = s.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

unsafe fn extract_url_scheme(url: &str) -> Option<String> {
    let url_z = to_wide_z(url);
    let mut buf = [0u16; MAX_SCHEME_CCH];
    let mut cch = MAX_SCHEME_CCH as u32;
    let hr = UrlGetPartW(
        url_z.as_ptr(),
        buf.as_mut_ptr(),
        &mut cch,
        URL_PART_SCHEME,
        0,
    );
    if hr < 0 || cch == 0 || (cch as usize) >= MAX_SCHEME_CCH {
        return None;
    }
    let scheme = String::from_utf16(&buf[..cch as usize]).ok()?;
    valid_protocol_scheme(&scheme).then_some(scheme)
}

struct OwnedHString(usize);

impl OwnedHString {
    unsafe fn from_str(text: &str) -> Result<Self, HRESULT> {
        let units: Vec<u16> = text.encode_utf16().collect();
        if units.is_empty() {
            return Ok(Self(0));
        }
        let len = u32::try_from(units.len()).map_err(|_| E_INVALIDARG)?;
        let mut handle = 0usize;
        let hr = WindowsCreateString(units.as_ptr(), len, &mut handle);
        if hr < 0 {
            return Err(hr);
        }
        Ok(Self(handle))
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

/// Owned COM pointer whose `Release` slot is validated both at adoption and
/// again immediately before dropping so mid-callback vtable tampering cannot
/// jump into non-executable memory.
struct CheckedComPtr(*mut c_void);

impl CheckedComPtr {
    unsafe fn adopt(raw: *mut c_void, required_slots: &[usize]) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_NOINTERFACE);
        }
        checked_com_method(raw, 2)?;
        let owned = Self(raw);
        for &slot in required_slots {
            checked_com_method(owned.0, slot)?;
        }
        Ok(owned)
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for CheckedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = invoke_checked_slot(self.0, 2, &[]);
            }
            self.0 = null_mut();
        }
    }
}

/// Re-validate a COM vtable slot immediately before every call.
/// Returns `Err(hr)` when vtable/target validation fails, or `Ok(hr)` for the
/// method's own HRESULT return value.
unsafe fn invoke_checked_slot(
    obj: *mut c_void,
    slot: usize,
    args: &[u64],
) -> Result<HRESULT, HRESULT> {
    let target = checked_com_method(obj, slot)?;
    let mut a = [0; 7];
    if args.len() > a.len() {
        return Err(E_INVALIDARG);
    }
    a[..args.len()].copy_from_slice(args);
    Ok(crate::call_guest8(target, obj as u64, a[0], a[1], a[2], a[3], a[4], a[5], a[6]) as HRESULT)
}

unsafe fn copy_hstring_string_checked(handle: usize) -> Result<String, HRESULT> {
    if handle == 0 {
        return Ok(String::new());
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
    let mut units = Vec::with_capacity(len);
    for i in 0..len {
        units.push(raw.add(i).read_unaligned());
    }
    if raw.add(len).read_unaligned() != 0 {
        return Err(E_INVALIDARG);
    }
    String::from_utf16(&units).map_err(|_| E_INVALIDARG)
}

/// Mirrors `StateRepoHelpers::CreateStateRepoProgidArray` (`0x1800842c4`):
/// activates `Windows.System.Internal.Launch.LauncherQueryInfo` for
/// `IID_ILauncherQueryInfoStatics` (`dca3c552-9d75-54a4-b78b-5c7fbfd8504b`)
/// and invokes slot 11 (`FindProgIds(assoc_type, subject, &vector_view)`).
///
/// When no guest activation factory is registered for `LauncherQueryInfo`
/// (`REGDB_E_CLASSNOTREG` / `CLASS_E_CLASSNOTAVAILABLE`), returns `Ok(vec![])`.
unsafe fn query_state_repo_progids(assoc_type: u32, subject: &str) -> Result<Vec<String>, HRESULT> {
    thread_local! {
        static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    struct QueryGuard;
    impl Drop for QueryGuard {
        fn drop(&mut self) {
            DEPTH.set(DEPTH.get() - 1);
        }
    }
    if DEPTH.get() >= 16 {
        return Err(E_OUTOFMEMORY);
    }
    DEPTH.set(DEPTH.get() + 1);
    let _guard = QueryGuard;
    let class_hstr = OwnedHString::from_str(RUNTIME_CLASS_LAUNCHER_QUERY_INFO)?;
    let iid_bytes = IID_ILAUNCHER_QUERY_INFO_STATICS.to_bytes();
    let mut factory_raw: *mut c_void = null_mut();
    let hr = RoGetActivationFactory(class_hstr.raw(), iid_bytes.as_ptr(), &mut factory_raw);
    if hr == REGDB_E_CLASSNOTREG || hr == CLASS_E_CLASSNOTAVAILABLE {
        return Ok(Vec::new());
    }
    if hr < 0 {
        return Err(hr);
    }
    let factory = CheckedComPtr::adopt(factory_raw, &[11])?;
    let subject_hstr = OwnedHString::from_str(subject)?;
    let mut vec_raw: *mut c_void = null_mut();
    let find_hr = invoke_checked_slot(
        factory.as_ptr(),
        11,
        &[
            assoc_type as u64,
            subject_hstr.raw() as u64,
            &mut vec_raw as *mut LPVOID as u64,
        ],
    )?;
    if find_hr < 0 {
        return Err(find_hr);
    }
    if vec_raw.is_null() {
        return Ok(Vec::new());
    }
    let vec = CheckedComPtr::adopt(vec_raw, &[6, 7])?;
    let mut size: u32 = 0;
    let size_hr = invoke_checked_slot(vec.as_ptr(), 7, &[&mut size as *mut u32 as u64])?;
    if size_hr < 0 || size == 0 {
        return Ok(Vec::new());
    }
    let count = size as usize;
    if count > MAX_HANDLERS {
        return Err(E_OUTOFMEMORY);
    }
    let mut remaining_units = 1024 * 1024usize;
    let mut progids = Vec::with_capacity(count.min(64));
    let mut seen = HashSet::new();
    for idx in 0..count {
        let mut raw_hstr: usize = 0;
        let get_hr = invoke_checked_slot(
            vec.as_ptr(),
            6,
            &[idx as u64, &mut raw_hstr as *mut usize as u64],
        )?;
        let item_hstr = OwnedHString(raw_hstr);
        if get_hr < 0 {
            break;
        }
        if let Ok(progid) = copy_hstring_string_checked(item_hstr.raw()) {
            remaining_units = remaining_units
                .checked_sub(progid.len())
                .ok_or(E_OUTOFMEMORY)?;
            if !progid.is_empty() && seen.insert(progid.to_ascii_lowercase()) {
                progids.push(progid);
            }
        }
    }
    Ok(progids)
}

unsafe fn reg_has_value(root: HANDLE, subkey: &str, value_name: &str) -> bool {
    let mut key: HANDLE = null_mut();
    if reg::RegOpenKeyExW(root, to_wide_z(subkey).as_ptr(), 0, KEY_READ, &mut key) != 0 {
        return false;
    }
    let mut cb = 0u32;
    let exists = reg::RegQueryValueExW(
        key,
        to_wide_z(value_name).as_ptr(),
        null_mut(),
        null_mut(),
        null_mut(),
        &mut cb,
    ) == 0;
    let _ = reg::RegCloseKey(key);
    exists
}

unsafe fn reg_query_dword(root: HANDLE, subkey: &str, value_name: &str) -> Option<u32> {
    let mut key: HANDLE = null_mut();
    if reg::RegOpenKeyExW(root, to_wide_z(subkey).as_ptr(), 0, KEY_READ, &mut key) != 0 {
        return None;
    }
    let mut ty = 0u32;
    let mut buf = [0u8; 4];
    let mut cb = buf.len() as u32;
    let status = reg::RegQueryValueExW(
        key,
        to_wide_z(value_name).as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb,
    );
    let _ = reg::RegCloseKey(key);
    if status == 0 && ty == REG_DWORD && cb == 4 {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

/// Mirrors `CAssocHandler::IsRecentlyInstalled` (`0x18030da10`):
/// 1. If `HKCU\Software\Microsoft\Windows\CurrentVersion\ApplicationAssociationToasts`
///    has `REG_DWORD` value `"{progid}_{subject}" == 0`, returns `false`.
/// 2. If the ProgID class key defines `"NoRecentlyInstalledPrompt"`, returns `false`.
/// 3. Otherwise returns `true`.
unsafe fn is_recently_installed(progid: &str, subject: &str) -> bool {
    if !progid.is_empty() && !subject.is_empty() {
        let toast_name = format!("{progid}_{subject}");
        if toast_name.encode_utf16().count() < MAX_TOAST_VALUE_CCH
            && reg_query_dword(HKCU, TOASTS_REG_PATH, &toast_name) == Some(0)
        {
            return false;
        }
    }
    if !progid.is_empty() && !progid.contains(['\\', '/', '\0']) {
        let classes_path = format!(r"Software\Classes\{progid}");
        if reg_has_value(HKCU, &classes_path, "NoRecentlyInstalledPrompt")
            || reg_has_value(HKCR, progid, "NoRecentlyInstalledPrompt")
            || reg_has_value(HKLM, &classes_path, "NoRecentlyInstalledPrompt")
        {
            return false;
        }
    }
    true
}

unsafe fn query_handler_progid(item: &ComPtr) -> Option<String> {
    let owp = item.query_interface(&IID_IOBJECT_WITH_PROG_ID).ok()?;
    let mut raw: LPWSTR = null_mut();
    let hr = invoke_checked_slot(owp.as_ptr(), 4, &[&mut raw as *mut LPWSTR as u64]).ok()?;
    if hr < 0 || raw.is_null() {
        return None;
    }
    let result = read_wide_string_checked(raw, MAX_WIDE_INPUT).ok();
    CoTaskMemFree(raw.cast());
    result.filter(|s| !s.is_empty())
}

unsafe fn query_handler_exe(item: &ComPtr) -> Option<String> {
    let mut raw: LPWSTR = null_mut();
    let hr = invoke_checked_slot(item.as_ptr(), 3, &[&mut raw as *mut LPWSTR as u64]).ok()?;
    if hr < 0 || raw.is_null() {
        return None;
    }
    let result = read_wide_string_checked(raw, MAX_WIDE_INPUT).ok();
    CoTaskMemFree(raw.cast());
    result.filter(|s| !s.is_empty())
}

struct HandlerCollector {
    seen_progids: HashSet<String>,
    seen_exes: HashSet<String>,
    items: Vec<ComPtr>,
}

impl HandlerCollector {
    fn new() -> Self {
        Self {
            seen_progids: HashSet::new(),
            seen_exes: HashSet::new(),
            items: Vec::new(),
        }
    }

    unsafe fn try_push(
        &mut self,
        item: ComPtr,
        progid: Option<String>,
        toast_subject: &str,
        filter: u32,
    ) -> Result<(), HRESULT> {
        if filter & ASSOC_FILTER_RECENTLY_INSTALLED != 0 {
            let pid = progid.as_deref().unwrap_or(toast_subject);
            if !is_recently_installed(pid, toast_subject) {
                return Ok(());
            }
        }
        let progid_key = progid.map(|s| s.to_ascii_lowercase());
        if let Some(ref key) = progid_key {
            if self.seen_progids.contains(key) {
                return Ok(());
            }
        }
        let exe_key = query_handler_exe(&item).map(|s| s.to_ascii_lowercase());
        if let Some(ref key) = exe_key {
            if self.seen_exes.contains(key) {
                return Ok(());
            }
        }
        if self.items.len() >= MAX_HANDLERS {
            return Err(E_OUTOFMEMORY);
        }
        if let Some(key) = progid_key {
            self.seen_progids.insert(key);
        }
        if let Some(key) = exe_key {
            self.seen_exes.insert(key);
        }
        self.items.push(item);
        Ok(())
    }
}

/// Enumerates protocol handlers for `protocol` by reusing guest
/// `SHAssocEnumHandlersForProtocolByApplication` (real registry enumeration in
/// `shlwapi/assoc/handlers.rs`) plus optional StateRepo `AssociationType::Protocol`
/// ProgIDs resolved via `SHCreateAssocHandler(0x40, ...)`.
unsafe fn collect_protocol_handlers(
    protocol: &str,
    filter: u32,
    collector: &mut HandlerCollector,
) -> Result<(), HRESULT> {
    let proto_z = to_wide_z(protocol);
    let mut raw_enum: LPVOID = null_mut();
    let hr = SHAssocEnumHandlersForProtocolByApplication(
        proto_z.as_ptr(),
        &IID_IENUM_ASSOC_HANDLERS,
        &mut raw_enum,
    );
    if hr < 0 {
        return Err(hr);
    }
    if let Some(enumerator) = ComPtr::from_raw(raw_enum) {
        for _ in 0..MAX_HANDLERS {
            let mut raw_item: LPVOID = null_mut();
            let mut fetched: u32 = 0;
            let next_hr = invoke_checked_slot(
                enumerator.as_ptr(),
                3,
                &[
                    1,
                    &mut raw_item as *mut LPVOID as u64,
                    &mut fetched as *mut u32 as u64,
                ],
            )?;
            if next_hr < 0 || fetched == 0 || raw_item.is_null() {
                break;
            }
            let Some(item) = ComPtr::from_raw(raw_item) else {
                continue;
            };
            let progid = query_handler_progid(&item);
            collector.try_push(item, progid, protocol, filter)?;
        }
    }

    // Mirrors `CProgidArray::EnumerateCapableUrlHandlers` (`0x18006be9e`):
    // StateRepo protocol query failures do not abort registry enumeration.
    if let Ok(progids) = query_state_repo_progids(ASSOC_TYPE_PROTOCOL, protocol) {
        for progid in progids {
            if collector
                .seen_progids
                .contains(&progid.to_ascii_lowercase())
            {
                continue;
            }
            let progid_z = to_wide_z(&progid);
            let mut raw_item: LPVOID = null_mut();
            let create_hr = super::SHCreateAssocHandler(
                AHTYPE_PROGID,
                proto_z.as_ptr(),
                progid_z.as_ptr(),
                &mut raw_item,
            );
            if create_hr >= 0 {
                if let Some(item) = ComPtr::from_raw(raw_item) {
                    collector.try_push(item, Some(progid), protocol, filter)?;
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// CEnumProtocolHandlers COM object (`QITAB` at `0x180656d88`)
// ---------------------------------------------------------------------------

struct ProtocolHandlerEnumerator {
    entries: Vec<ComPtr>,
    next: AtomicUsize,
}

static ENUMS: LazyLock<PrivateComTable<ProtocolHandlerEnumerator>> =
    LazyLock::new(|| PrivateComTable::new(1024));

type EnumObj = LPVOID;

fn enum_output<T>(out: *mut T, count: usize) -> bool {
    accessible(out, count, true)
        && !ENUMS.overlaps_any(out as usize, count.saturating_mul(std::mem::size_of::<T>()))
}

unsafe extern "win64" fn enum_qi(this: EnumObj, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    ENUMS.query_interface(this, iid, out, &[IID_IENUM_ASSOC_HANDLERS], |p| {
        enum_output(p, 1)
    })
}

unsafe extern "win64" fn enum_add_ref(this: EnumObj) -> u32 {
    ENUMS.add_ref(this)
}

unsafe extern "win64" fn enum_release(this: EnumObj) -> u32 {
    ENUMS.release(this).0
}

unsafe extern "win64" fn enum_next(
    this: EnumObj,
    requested: u32,
    out: *mut LPVOID,
    fetched: *mut u32,
) -> HRESULT {
    let Some(data) = ENUMS.pin(this) else {
        return E_INVALIDARG;
    };
    if !fetched.is_null() {
        if !enum_output(fetched, 1) {
            return E_POINTER;
        }
        if (fetched as usize) < (out as usize).saturating_add(requested as usize * 8)
            && (out as usize) < (fetched as usize).saturating_add(4)
            && requested != 0
        {
            return E_INVALIDARG;
        }
        fetched.write_unaligned(0);
    } else if requested != 1 {
        return E_POINTER;
    }
    if requested == 0 {
        return S_OK;
    }
    let requested = requested as usize;
    if !enum_output(out, requested) {
        return E_POINTER;
    }
    let end_for = |start: usize| start.saturating_add(requested).min(data.entries.len());
    let start = data
        .next
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |i| Some(end_for(i)))
        .unwrap();
    let slice = &data.entries[start..end_for(start)];
    // Keep ownership private until all QIs succeed. Never release pointers
    // read back from a guest buffer after reentry.
    let mut staged = Vec::with_capacity(slice.len());
    for item in slice {
        if let Err(hr) = checked_com_method(item.as_ptr(), 0) {
            return hr;
        }
        match item.query_interface(&IID_IASSOC_HANDLER) {
            Ok(iface) => staged.push(iface),
            Err(hr) => return hr,
        }
    }
    if !enum_output(out, requested) || (!fetched.is_null() && !enum_output(fetched, 1)) {
        return E_POINTER;
    }
    let written = staged.len();
    for (index, iface) in staged.into_iter().enumerate() {
        out.add(index).write_unaligned(iface.into_raw());
    }
    if !fetched.is_null() {
        fetched.write_unaligned(written as u32);
    }
    if written == requested {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe fn finish_enumerator(entries: Vec<ComPtr>, riid: Guid, ppv: *mut LPVOID) -> HRESULT {
    if entries.is_empty() {
        return HRESULT_NO_ASSOCIATION;
    }
    if riid != IID_IENUM_ASSOC_HANDLERS && riid != IID_IUnknown {
        return E_NOINTERFACE;
    }
    static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
    let vt = TABLE.get_or_init(|| {
        [
            enum_qi as *const () as usize,
            enum_add_ref as *const () as usize,
            enum_release as *const () as usize,
            enum_next as *const () as usize,
        ]
    });
    register_host_vtable(IID_IENUM_ASSOC_HANDLERS, vt.as_ptr(), vt.len());
    // Activation, FindProgIds, GetAt and Release may have reentered the guest.
    if !enum_output(ppv, 1) {
        return E_POINTER;
    }
    let state = Arc::new(ProtocolHandlerEnumerator {
        entries,
        next: AtomicUsize::new(0),
    });
    match ENUMS.alloc(vt.as_ptr(), state) {
        Ok(raw) => ppv.write_unaligned(raw),
        Err(hr) => return hr,
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Ordinal-only exports (#915 and #916)
// ---------------------------------------------------------------------------

/// `windows.storage.dll` ordinal `#915`: `SHAssocEnumHandlersForUrl`.
///
/// Verified Win64 ABI (`0x1801ab530`):
/// `HRESULT WINAPI SHAssocEnumHandlersForUrl(PCWSTR pszUrl, ASSOC_FILTER filter, bool fIncludeProtocolHandlers, REFIID riid, void **ppv)`.
/// `include_protocol_handlers` is passed as a 1-byte C++ `bool` (`r8b` only).
pub(super) unsafe extern "win64" fn sh_assoc_enum_handlers_for_url(
    psz_url: LPCWSTR,
    filter: u32,
    include_protocol_handlers: u8,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let url = match read_wide_string_checked(psz_url, MAX_WIDE_INPUT) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let url_progids = match query_state_repo_progids(ASSOC_TYPE_URI, &url) {
        Ok(ids) => ids,
        Err(hr) => return hr,
    };

    let extracted_scheme = extract_url_scheme(&url);
    let mut collector = HandlerCollector::new();

    if let Some(ref scheme) = extracted_scheme {
        let scheme_z = to_wide_z(scheme);
        for progid in url_progids {
            let progid_z = to_wide_z(&progid);
            let mut raw_item: LPVOID = null_mut();
            let create_hr = super::SHCreateAssocHandler(
                AHTYPE_PROGID,
                scheme_z.as_ptr(),
                progid_z.as_ptr(),
                &mut raw_item,
            );
            if create_hr >= 0 {
                if let Some(item) = ComPtr::from_raw(raw_item) {
                    if let Err(hr) = collector.try_push(item, Some(progid), &url, filter) {
                        return hr;
                    }
                }
            }
        }
    }

    if include_protocol_handlers != 0 {
        if let Some(ref scheme) = extracted_scheme {
            if let Err(hr) = collect_protocol_handlers(scheme, filter, &mut collector) {
                return hr;
            }
        }
    }

    finish_enumerator(collector.items, iid, ppv)
}

/// `windows.storage.dll` ordinal `#916`:
/// `SHAssocEnumHandlersForProtocolByApplicationInternal`.
///
/// Verified Win64 ABI (`0x1801ab400`):
/// `HRESULT WINAPI SHAssocEnumHandlersForProtocolByApplicationInternal(PCWSTR protocol, ASSOC_FILTER filter, REFIID riid, void **ppv)`.
pub(super) unsafe extern "win64" fn sh_assoc_enum_handlers_for_protocol_by_application_internal(
    protocol: LPCWSTR,
    filter: u32,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let proto = match read_wide_string_checked(protocol, MAX_WIDE_INPUT) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if !valid_protocol_scheme(&proto) {
        return E_INVALIDARG;
    }

    let mut collector = HandlerCollector::new();
    if let Err(hr) = collect_protocol_handlers(&proto, filter, &mut collector) {
        return hr;
    }

    finish_enumerator(collector.items, iid, ppv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, qi_helper,
        register_vtable_once, ComObj,
    };
    use crate::misc::combase::{RoRegisterActivationFactories, RoRevokeActivationFactories};
    use crate::strings::from_wide;
    use std::sync::atomic::AtomicU32;
    use std::sync::Mutex;

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const KEY_SET_VALUE: u32 = 0x0000_0002;
    const REG_SZ: u32 = 1;
    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

    struct OwnedKeys {
        trees: Vec<(HANDLE, String)>,
        values: Vec<(HANDLE, String, String)>,
    }

    impl OwnedKeys {
        fn new() -> Self {
            Self {
                trees: Vec::new(),
                values: Vec::new(),
            }
        }

        unsafe fn create_tree(&mut self, root: HANDLE, subkey: &str) -> HANDLE {
            let mut key: HANDLE = null_mut();
            let rc = reg::RegCreateKeyExW(
                root,
                to_wide_z(subkey).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut key,
                null_mut(),
            );
            assert_eq!(rc, 0, "RegCreateKeyExW({subkey}) failed: {rc}");
            self.trees.push((root, subkey.to_owned()));
            key
        }

        unsafe fn set_sz(&mut self, root: HANDLE, subkey: &str, name: &str, value: &str) {
            let mut key: HANDLE = null_mut();
            let rc = reg::RegCreateKeyExW(
                root,
                to_wide_z(subkey).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut key,
                null_mut(),
            );
            assert_eq!(rc, 0);
            let w = to_wide_z(value);
            let rc2 = reg::RegSetValueExW(
                key,
                to_wide_z(name).as_ptr(),
                0,
                REG_SZ,
                w.as_ptr().cast(),
                (w.len() * 2) as u32,
            );
            assert_eq!(rc2, 0);
            let _ = reg::RegCloseKey(key);
            self.values.push((root, subkey.to_owned(), name.to_owned()));
        }

        unsafe fn set_dword(&mut self, root: HANDLE, subkey: &str, name: &str, value: u32) {
            let mut key: HANDLE = null_mut();
            let rc = reg::RegCreateKeyExW(
                root,
                to_wide_z(subkey).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut key,
                null_mut(),
            );
            assert_eq!(rc, 0);
            let bytes = value.to_le_bytes();
            let rc2 = reg::RegSetValueExW(
                key,
                to_wide_z(name).as_ptr(),
                0,
                REG_DWORD,
                bytes.as_ptr(),
                4,
            );
            assert_eq!(rc2, 0);
            let _ = reg::RegCloseKey(key);
            self.values.push((root, subkey.to_owned(), name.to_owned()));
        }

        unsafe fn put_sz_in_key(key: HANDLE, name: &str, value: &str) {
            let w = to_wide_z(value);
            let rc = reg::RegSetValueExW(
                key,
                to_wide_z(name).as_ptr(),
                0,
                REG_SZ,
                w.as_ptr().cast(),
                (w.len() * 2) as u32,
            );
            assert_eq!(rc, 0);
        }
    }

    impl Drop for OwnedKeys {
        fn drop(&mut self) {
            unsafe {
                for (root, subkey, name) in self.values.drain(..).rev() {
                    let mut key: HANDLE = null_mut();
                    if reg::RegOpenKeyExW(
                        root,
                        to_wide_z(&subkey).as_ptr(),
                        0,
                        KEY_SET_VALUE,
                        &mut key,
                    ) == 0
                    {
                        let _ = reg::RegDeleteValueW(key, to_wide_z(&name).as_ptr());
                        let _ = reg::RegCloseKey(key);
                    }
                }
                for (root, subkey) in self.trees.drain(..).rev() {
                    let _ = reg::RegDeleteTreeW(root, to_wide_z(&subkey).as_ptr());
                }
            }
        }
    }

    struct TempDirGuard(std::path::PathBuf);

    impl TempDirGuard {
        fn create(tag: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("port-assoc213-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    unsafe fn drain_handler_names(enumerator: LPVOID) -> Vec<String> {
        let mut out = Vec::new();
        loop {
            let mut packed_item = [0x5Au8; 10];
            let item_ptr = packed_item.as_mut_ptr().add(1).cast::<LPVOID>();
            let mut packed_count = [0xA5u8; 6];
            let count_ptr = packed_count.as_mut_ptr().add(1).cast::<u32>();
            let hr = com_call_slot(enumerator, 3, 1, item_ptr as u64, count_ptr as u64);
            assert_eq!((packed_item[0], packed_item[9]), (0x5A, 0x5A));
            assert_eq!((packed_count[0], packed_count[5]), (0xA5, 0xA5));
            let fetched = count_ptr.read_unaligned();
            if fetched == 0 {
                assert_eq!(hr, S_FALSE);
                break;
            }
            assert_eq!(hr, S_OK);
            assert_eq!(fetched, 1);
            let item = item_ptr.read_unaligned();
            assert!(!item.is_null());
            let mut name_ptr: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(item, 3, &mut name_ptr as *mut LPWSTR as u64, 0, 0),
                S_OK
            );
            assert!(!name_ptr.is_null());
            out.push(from_wide(name_ptr));
            CoTaskMemFree(name_ptr.cast());
            // The enumerator still owns the collected item.
            assert_eq!(com_call_release(item), 1);
        }
        out
    }

    #[test]
    fn internal_protocol_enum_filters_toasts_prompts_and_checks_iid() {
        unsafe {
            let tmp = TempDirGuard::create("proto916");
            let mount_prefix = r"Q:\Assoc213Proto";
            let _mount = crate::path::tests::scoped_mount_for_test(mount_prefix, &tmp.0);
            std::fs::write(tmp.0.join("app_a.exe"), b"fixture-a").unwrap();
            std::fs::write(tmp.0.join("app_b.exe"), b"fixture-b").unwrap();

            let mut keys = OwnedKeys::new();
            let proto = "port-assoc213-proto";
            let prog_a = "Port.Assoc213.AppA";
            let prog_b = "Port.Assoc213.AppB";

            // Register two capability-backed protocol handlers under HKCU\Software\RegisteredApplications.
            let k_a = keys.create_tree(HKCR, &format!(r"{prog_a}\shell\open\command"));
            OwnedKeys::put_sz_in_key(k_a, "", r#""Q:\Assoc213Proto\app_a.exe" "%1""#);
            let _ = reg::RegCloseKey(k_a);
            let k_b = keys.create_tree(HKCR, &format!(r"{prog_b}\shell\open\command"));
            OwnedKeys::put_sz_in_key(k_b, "", r#""Q:\Assoc213Proto\app_b.exe" "%1""#);
            let _ = reg::RegCloseKey(k_b);

            let cap_a = r"Software\PortAssoc213AppA\Capabilities";
            let cap_b = r"Software\PortAssoc213AppB\Capabilities";
            let kc_a = keys.create_tree(HKCU, &format!(r"{cap_a}\URLAssociations"));
            OwnedKeys::put_sz_in_key(kc_a, proto, prog_a);
            let _ = reg::RegCloseKey(kc_a);
            let kc_b = keys.create_tree(HKCU, &format!(r"{cap_b}\URLAssociations"));
            OwnedKeys::put_sz_in_key(kc_b, proto, prog_b);
            let _ = reg::RegCloseKey(kc_b);
            keys.set_sz(
                HKCU,
                r"Software\RegisteredApplications",
                "PortAssoc213AppA",
                cap_a,
            );
            keys.set_sz(
                HKCU,
                r"Software\RegisteredApplications",
                "PortAssoc213AppB",
                cap_b,
            );

            // Unregistered protocol returns ERROR_NO_ASSOCIATION (0x80070483).
            let mut out: LPVOID = 1usize as LPVOID;
            assert_eq!(
                sh_assoc_enum_handlers_for_protocol_by_application_internal(
                    to_wide_z("port-assoc213-unregistered").as_ptr(),
                    0,
                    &IID_IENUM_ASSOC_HANDLERS,
                    &mut out,
                ),
                HRESULT_NO_ASSOCIATION
            );
            assert!(out.is_null());

            // Invalid inputs: NULL ppv, NULL riid, NULL/malformed protocol.
            assert_eq!(
                sh_assoc_enum_handlers_for_protocol_by_application_internal(
                    to_wide_z(proto).as_ptr(),
                    0,
                    &IID_IENUM_ASSOC_HANDLERS,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                sh_assoc_enum_handlers_for_protocol_by_application_internal(
                    to_wide_z(proto).as_ptr(),
                    0,
                    std::ptr::null(),
                    &mut out,
                ),
                E_POINTER
            );
            assert_eq!(
                sh_assoc_enum_handlers_for_protocol_by_application_internal(
                    std::ptr::null(),
                    0,
                    &IID_IENUM_ASSOC_HANDLERS,
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                sh_assoc_enum_handlers_for_protocol_by_application_internal(
                    to_wide_z("bad:proto").as_ptr(),
                    0,
                    &IID_IENUM_ASSOC_HANDLERS,
                    &mut out,
                ),
                E_INVALIDARG
            );

            // Unsupported IID returns E_NOINTERFACE when handlers exist.
            out = 1usize as LPVOID;
            assert_eq!(
                sh_assoc_enum_handlers_for_protocol_by_application_internal(
                    to_wide_z(proto).as_ptr(),
                    0,
                    &IID_IASSOC_HANDLER,
                    &mut out,
                ),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            // Unaligned riid and unaligned ppv succeed for both filter=0 and filter=1.
            for filter in [0u32, 1u32] {
                let mut packed_iid = [0xCCu8; 18];
                packed_iid[1..17].copy_from_slice(&IID_IENUM_ASSOC_HANDLERS.to_bytes());
                let mut packed_out = [0x33u8; 10];
                let out_ptr = packed_out.as_mut_ptr().add(1).cast::<LPVOID>();
                assert_eq!(
                    sh_assoc_enum_handlers_for_protocol_by_application_internal(
                        to_wide_z(proto).as_ptr(),
                        filter,
                        packed_iid.as_ptr().add(1).cast::<Guid>(),
                        out_ptr,
                    ),
                    S_OK
                );
                assert_eq!((packed_out[0], packed_out[9]), (0x33, 0x33));
                let enumerator = out_ptr.read_unaligned();
                assert!(!enumerator.is_null());
                let mut names = drain_handler_names(enumerator);
                names.sort();
                assert_eq!(
                    names,
                    vec![
                        r"Q:\Assoc213Proto\app_a.exe".to_owned(),
                        r"Q:\Assoc213Proto\app_b.exe".to_owned(),
                    ]
                );
                assert_eq!(com_call_release(enumerator), 0);
            }

            // IID_IUnknown is accepted by CEnumProtocolHandlers::QueryInterface and QIs to IEnumAssocHandlers.
            assert_eq!(
                sh_assoc_enum_handlers_for_protocol_by_application_internal(
                    to_wide_z(proto).as_ptr(),
                    0,
                    &IID_IUnknown,
                    &mut out,
                ),
                S_OK
            );
            let mut enum_iface: LPVOID = null_mut();
            let mut copied_vtable = out.cast::<usize>().read_unaligned();
            let forged = (&raw mut copied_vtable).cast();
            assert_eq!(enum_add_ref(forged), 0);
            assert_eq!(enum_release(forged), 0);
            assert_eq!(
                enum_next(forged, 1, &mut enum_iface, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(enum_qi(out, &IID_IUnknown, out.cast()), E_POINTER);
            assert_eq!(
                com_call_qi(out, &IID_IENUM_ASSOC_HANDLERS, &mut enum_iface),
                S_OK
            );
            assert_eq!(enum_iface, out);
            assert_eq!(com_call_release(enum_iface), 1);
            assert_eq!(com_call_release(out), 0);

            // filter = 0x1000 (IsRecentlyInstalled):
            // Mark prog_a toasted (DWORD 0) and prog_b nonzero (DWORD 1 -> still recently installed).
            keys.set_dword(HKCU, TOASTS_REG_PATH, &format!("{prog_a}_{proto}"), 0);
            keys.set_dword(HKCU, TOASTS_REG_PATH, &format!("{prog_b}_{proto}"), 1);
            assert_eq!(
                sh_assoc_enum_handlers_for_protocol_by_application_internal(
                    to_wide_z(proto).as_ptr(),
                    ASSOC_FILTER_RECENTLY_INSTALLED,
                    &IID_IENUM_ASSOC_HANDLERS,
                    &mut out,
                ),
                S_OK
            );
            let names = drain_handler_names(out);
            assert_eq!(names, vec![r"Q:\Assoc213Proto\app_b.exe".to_owned()]);
            assert_eq!(com_call_release(out), 0);

            // Suppress prog_b via NoRecentlyInstalledPrompt -> 0x1000 now yields ERROR_NO_ASSOCIATION.
            keys.set_sz(HKCR, prog_b, "NoRecentlyInstalledPrompt", "");
            assert_eq!(
                sh_assoc_enum_handlers_for_protocol_by_application_internal(
                    to_wide_z(proto).as_ptr(),
                    ASSOC_FILTER_RECENTLY_INSTALLED,
                    &IID_IENUM_ASSOC_HANDLERS,
                    &mut out,
                ),
                HRESULT_NO_ASSOCIATION
            );
            assert!(out.is_null());

            // Unfiltered (0) still returns both handlers.
            assert_eq!(
                sh_assoc_enum_handlers_for_protocol_by_application_internal(
                    to_wide_z(proto).as_ptr(),
                    0,
                    &IID_IENUM_ASSOC_HANDLERS,
                    &mut out,
                ),
                S_OK
            );
            assert_eq!(drain_handler_names(out).len(), 2);
            assert_eq!(com_call_release(out), 0);
        }
    }

    #[test]
    fn url_enum_respects_one_byte_bool_and_scheme_extraction() {
        unsafe {
            let tmp = TempDirGuard::create("url915");
            let mount_prefix = r"Q:\Assoc213Url";
            let _mount = crate::path::tests::scoped_mount_for_test(mount_prefix, &tmp.0);
            std::fs::write(tmp.0.join("proto_app.exe"), b"fixture").unwrap();

            let mut keys = OwnedKeys::new();
            let proto = "port-url213";
            let k_root = keys.create_tree(HKCR, proto);
            OwnedKeys::put_sz_in_key(k_root, "URL Protocol", "");
            let _ = reg::RegCloseKey(k_root);
            let k_cmd = keys.create_tree(HKCR, &format!(r"{proto}\shell\open\command"));
            OwnedKeys::put_sz_in_key(k_cmd, "", r#""Q:\Assoc213Url\proto_app.exe" "%1""#);
            let _ = reg::RegCloseKey(k_cmd);

            let url = to_wide_z("port-url213://example.test/item?q=1");
            let mut out: LPVOID = 1usize as LPVOID;

            // include_protocol_handlers == 0 -> skips protocol fallback -> ERROR_NO_ASSOCIATION.
            assert_eq!(
                sh_assoc_enum_handlers_for_url(
                    url.as_ptr(),
                    0,
                    0,
                    &IID_IENUM_ASSOC_HANDLERS,
                    &mut out,
                ),
                HRESULT_NO_ASSOCIATION
            );
            assert!(out.is_null());

            // Nonzero 1-byte bool values (1 and 0x80) both enable protocol fallback.
            for flag in [1u8, 0x80u8] {
                assert_eq!(
                    sh_assoc_enum_handlers_for_url(
                        url.as_ptr(),
                        0,
                        flag,
                        &IID_IENUM_ASSOC_HANDLERS,
                        &mut out,
                    ),
                    S_OK
                );
                let names = drain_handler_names(out);
                assert_eq!(names, vec![r"Q:\Assoc213Url\proto_app.exe".to_owned()]);
                assert_eq!(com_call_release(out), 0);
            }

            // Scheme-less URL and 32-char scheme (>= MAX_SCHEME_CCH) yield ERROR_NO_ASSOCIATION.
            assert_eq!(
                sh_assoc_enum_handlers_for_url(
                    to_wide_z("not-a-valid-url").as_ptr(),
                    0,
                    1,
                    &IID_IENUM_ASSOC_HANDLERS,
                    &mut out,
                ),
                HRESULT_NO_ASSOCIATION
            );
            assert_eq!(
                sh_assoc_enum_handlers_for_url(
                    to_wide_z("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa://host").as_ptr(),
                    0,
                    1,
                    &IID_IENUM_ASSOC_HANDLERS,
                    &mut out,
                ),
                HRESULT_NO_ASSOCIATION
            );

            // Wrong IID with valid URL + protocol handler returns E_NOINTERFACE.
            assert_eq!(
                sh_assoc_enum_handlers_for_url(url.as_ptr(), 0, 1, &IID_IASSOC_HANDLER, &mut out,),
                E_NOINTERFACE
            );
            assert!(out.is_null());
        }
    }

    // --- Mock WinRT LauncherQueryInfo for StateRepo + callback revalidation tests ---

    struct MockLauncherConfig {
        uri_progids: Vec<String>,
        proto_progids: Vec<String>,
        fail_hr: HRESULT,
        tamper_get_at_after_first: bool,
        live_objs: AtomicU32,
    }

    static ACTIVE_MOCK: Mutex<Option<Arc<MockLauncherConfig>>> = Mutex::new(None);
    // Immutable constants may live in executable __TEXT on Darwin.
    static NON_EXEC_SENTINEL: AtomicU32 = AtomicU32::new(0xDEAD_BEEF);

    struct MockVec {
        items: Vec<String>,
        cfg: Arc<MockLauncherConfig>,
        tampered_vtbl: Option<Box<[usize; 8]>>,
    }

    impl Drop for MockVec {
        fn drop(&mut self) {
            self.cfg.live_objs.fetch_sub(1, Ordering::AcqRel);
        }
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
        out: *mut usize,
    ) -> HRESULT {
        let inner = &mut (*this).inner;
        let Some(text) = inner.items.get(index as usize) else {
            return E_INVALIDARG;
        };
        let Ok(h) = OwnedHString::from_str(text) else {
            return E_OUTOFMEMORY;
        };
        out.write_unaligned(h.raw());
        std::mem::forget(h);
        if inner.cfg.tamper_get_at_after_first && index == 0 {
            let mut bad = Box::new([
                mock_vec_qi as *const () as usize,
                com_add_ref::<MockVec> as *const () as usize,
                com_release::<MockVec> as *const () as usize,
                0,
                0,
                0,
                (&NON_EXEC_SENTINEL as *const AtomicU32) as usize,
                mock_vec_get_size as *const () as usize,
            ]);
            (*this).vtbl = bad.as_mut_ptr();
            inner.tampered_vtbl = Some(bad);
        }
        S_OK
    }

    unsafe extern "win64" fn mock_vec_get_size(
        this: *mut ComObj<MockVec>,
        out: *mut u32,
    ) -> HRESULT {
        out.write_unaligned(ComObj::inner(this).items.len() as u32);
        S_OK
    }

    struct MockStatics {
        cfg: Arc<MockLauncherConfig>,
    }

    impl Drop for MockStatics {
        fn drop(&mut self) {
            self.cfg.live_objs.fetch_sub(1, Ordering::AcqRel);
        }
    }

    unsafe extern "win64" fn mock_statics_qi(
        this: *mut ComObj<MockStatics>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ILAUNCHER_QUERY_INFO_STATICS])
    }

    unsafe extern "win64" fn mock_statics_find(
        this: *mut ComObj<MockStatics>,
        assoc_type: u32,
        _subject: usize,
        out_vec: *mut LPVOID,
    ) -> HRESULT {
        out_vec.write_unaligned(null_mut());
        let cfg = ComObj::inner(this).cfg.clone();
        if cfg.fail_hr < 0 {
            return cfg.fail_hr;
        }
        let items = match assoc_type {
            ASSOC_TYPE_URI => cfg.uri_progids.clone(),
            ASSOC_TYPE_PROTOCOL => cfg.proto_progids.clone(),
            _ => Vec::new(),
        };
        static VEC_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vt = register_vtable_once(&VEC_VTBL, || {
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
        cfg.live_objs.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(
            vt,
            MockVec {
                items,
                cfg,
                tampered_vtbl: None,
            },
        );
        out_vec.write_unaligned(obj.cast());
        S_OK
    }

    unsafe extern "win64" fn mock_get_activation_factory(
        _class_id: usize,
        out: *mut LPVOID,
    ) -> HRESULT {
        out.write_unaligned(null_mut());
        let cfg = {
            let guard = ACTIVE_MOCK.lock().unwrap();
            match guard.as_ref() {
                Some(c) => c.clone(),
                None => return REGDB_E_CLASSNOTREG,
            }
        };
        static STATICS_VTBL: OnceLock<[usize; 12]> = OnceLock::new();
        let vt = register_vtable_once(&STATICS_VTBL, || {
            [
                mock_statics_qi as *const () as usize,
                com_add_ref::<MockStatics> as *const () as usize,
                com_release::<MockStatics> as *const () as usize,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                mock_statics_find as *const () as usize,
            ]
        });
        cfg.live_objs.fetch_add(1, Ordering::AcqRel);
        out.write_unaligned(ComObj::new(vt, MockStatics { cfg }).cast());
        S_OK
    }

    struct ScopedLauncherFactory(usize);

    impl ScopedLauncherFactory {
        unsafe fn register(cfg: Arc<MockLauncherConfig>) -> Self {
            *ACTIVE_MOCK.lock().unwrap() = Some(cfg);
            let cls = OwnedHString::from_str(RUNTIME_CLASS_LAUNCHER_QUERY_INFO).unwrap();
            let ids = [cls.raw()];
            let cbs = [mock_get_activation_factory as *const () as usize];
            let mut cookie = 0usize;
            assert_eq!(
                RoRegisterActivationFactories(ids.as_ptr(), cbs.as_ptr(), 1, &mut cookie),
                S_OK
            );
            assert_ne!(cookie, 0);
            Self(cookie)
        }
    }

    impl Drop for ScopedLauncherFactory {
        fn drop(&mut self) {
            unsafe {
                RoRevokeActivationFactories(self.0);
            }
            *ACTIVE_MOCK.lock().unwrap() = None;
        }
    }

    #[test]
    fn url_and_protocol_staterepo_integration_and_callback_revalidation() {
        unsafe {
            let tmp = TempDirGuard::create("sr213");
            let mount_prefix = r"Q:\Assoc213SR";
            let _mount = crate::path::tests::scoped_mount_for_test(mount_prefix, &tmp.0);
            std::fs::write(tmp.0.join("uri_app.exe"), b"fixture-u").unwrap();
            std::fs::write(tmp.0.join("proto_app.exe"), b"fixture-p").unwrap();

            let mut keys = OwnedKeys::new();
            let proto = "port-sr213";
            let uri_prog = "Port.SR213.UriHandler";
            let k_uri = keys.create_tree(HKCR, &format!(r"{uri_prog}\shell\open\command"));
            OwnedKeys::put_sz_in_key(k_uri, "", r#""Q:\Assoc213SR\uri_app.exe" "%1""#);
            let _ = reg::RegCloseKey(k_uri);
            let k_proto = keys.create_tree(HKCR, &format!(r"{proto}\shell\open\command"));
            OwnedKeys::put_sz_in_key(k_proto, "", r#""Q:\Assoc213SR\proto_app.exe" "%1""#);
            let _ = reg::RegCloseKey(k_proto);

            let url_str = "port-sr213://deep.example/path";
            let url_w = to_wide_z(url_str);

            // 1. StateRepo returns URL-specific handler:
            //    - include_protocol_handlers == 0 returns ONLY uri_app.exe
            //    - include_protocol_handlers == 1 returns uri_app.exe followed by proto_app.exe
            let cfg = Arc::new(MockLauncherConfig {
                uri_progids: vec![uri_prog.to_owned()],
                proto_progids: vec![],
                fail_hr: S_OK,
                tamper_get_at_after_first: false,
                live_objs: AtomicU32::new(0),
            });
            {
                let _reg = ScopedLauncherFactory::register(cfg.clone());
                let mut out: LPVOID = null_mut();
                assert_eq!(
                    sh_assoc_enum_handlers_for_url(
                        url_w.as_ptr(),
                        0,
                        0,
                        &IID_IENUM_ASSOC_HANDLERS,
                        &mut out,
                    ),
                    S_OK
                );
                assert_eq!(
                    drain_handler_names(out),
                    vec![r"Q:\Assoc213SR\uri_app.exe".to_owned()]
                );
                assert_eq!(com_call_release(out), 0);

                assert_eq!(
                    sh_assoc_enum_handlers_for_url(
                        url_w.as_ptr(),
                        0,
                        1,
                        &IID_IENUM_ASSOC_HANDLERS,
                        &mut out,
                    ),
                    S_OK
                );
                assert_eq!(
                    drain_handler_names(out),
                    vec![
                        r"Q:\Assoc213SR\uri_app.exe".to_owned(),
                        r"Q:\Assoc213SR\proto_app.exe".to_owned(),
                    ]
                );
                assert_eq!(com_call_release(out), 0);
            }
            assert_eq!(cfg.live_objs.load(Ordering::Acquire), 0);

            // 2. FindProgIds failure propagates in #915, while #916 still returns registry handlers.
            let fail_cfg = Arc::new(MockLauncherConfig {
                uri_progids: vec![],
                proto_progids: vec![],
                fail_hr: E_ACCESSDENIED,
                tamper_get_at_after_first: false,
                live_objs: AtomicU32::new(0),
            });
            {
                let _reg = ScopedLauncherFactory::register(fail_cfg.clone());
                let mut out: LPVOID = 1usize as LPVOID;
                assert_eq!(
                    sh_assoc_enum_handlers_for_url(
                        url_w.as_ptr(),
                        0,
                        1,
                        &IID_IENUM_ASSOC_HANDLERS,
                        &mut out,
                    ),
                    E_ACCESSDENIED
                );
                assert!(out.is_null());

                assert_eq!(
                    sh_assoc_enum_handlers_for_protocol_by_application_internal(
                        to_wide_z(proto).as_ptr(),
                        0,
                        &IID_IENUM_ASSOC_HANDLERS,
                        &mut out,
                    ),
                    S_OK
                );
                assert_eq!(
                    drain_handler_names(out),
                    vec![r"Q:\Assoc213SR\proto_app.exe".to_owned()]
                );
                assert_eq!(com_call_release(out), 0);
            }
            assert_eq!(fail_cfg.live_objs.load(Ordering::Acquire), 0);

            // 3. Mid-iteration vtable tampering on IVectorView::GetAt is caught by callback revalidation.
            let tamper_cfg = Arc::new(MockLauncherConfig {
                uri_progids: vec![uri_prog.to_owned(), "Port.SR213.Second".to_owned()],
                proto_progids: vec![],
                fail_hr: S_OK,
                tamper_get_at_after_first: true,
                live_objs: AtomicU32::new(0),
            });
            {
                let _reg = ScopedLauncherFactory::register(tamper_cfg.clone());
                let mut out: LPVOID = 1usize as LPVOID;
                assert_eq!(
                    sh_assoc_enum_handlers_for_url(
                        url_w.as_ptr(),
                        0,
                        0,
                        &IID_IENUM_ASSOC_HANDLERS,
                        &mut out,
                    ),
                    E_POINTER
                );
                assert!(out.is_null());
            }
            assert_eq!(tamper_cfg.live_objs.load(Ordering::Acquire), 0);
        }
    }
}
