//! Verified `windows.storage.dll` library group-policy deployment and folder
//! destination parent-AppID resolution exports:
//! - `CopyDefaultLibrariesFromGroupPolicy` (Win11 `#150`, RVA `0x4bd8a0`; Wine 12 named)
//! - `DetermineFolderDestinationParentAppID` (Win11 `#176`, RVA `0x2feea0`; Wine 12 named)
//!
//! # Intentionally omitted exports (unbacked modal UI / missing `.mui` resources)
//! - `SHSysErrorMessageBox` (Win11 `#527`, RVA `0x568c40`):
//!   `int WINAPI SHSysErrorMessageBox(HWND hwnd, LPCWSTR pszTitle, UINT idTemplate, DWORD err, LPCWSTR pszParam, UINT fuStyle)`.
//!   Formats `err` via `FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM, ...)` (fallback
//!   `LoadStringW(hShell32, 0x1084)`), replaces `idTemplate == 0x1086` with `0x1087`
//!   when `pszParam == NULL` or already present in the formatted message, truncates
//!   `idTemplate` to a 16-bit resource ID (`movzx ebx, bx` at `0x180568d25`), and
//!   unconditionally calls blocking modal `ShellMessageBoxW(hShell32, hwnd, MAKEINTRESOURCEW(idTemplate), ...)`.
//!   Builtin `shell32.dll` carries no localized `shell32.dll.mui` `RT_STRING` table
//!   (`0x1084`, `0x1086`, `0x1087`, `0x2218`, `0x221a`), and headless execution must
//!   not unconditionally accept prompts.
//! - `STORAGE_SHConfirmOperation` (Win11 `#557`, RVA `0x51eab0` -> `SHConfirmOperation`
//!   `0x4fef58`) and `shell32.dll!#760` (`SHConfirmOperation`, RVA `0x232f80`, tail-jump
//!   to `STORAGE_SHConfirmOperation`; absent from `db/wine12_exports.tsv`):
//!   `HRESULT WINAPI STORAGE_SHConfirmOperation(const CONFIRMOP_WITH_SIZE *pco, CONFIRMATIONRESPONSE *pResponse, BOOL *pfAll)`.
//!   Verifies `*(DWORD*)pco == 0x68`, copies the 96-byte `CONFIRMOP` payload, creates
//!   `SHELL32_CTransferConfirmation_CreateInstance` (`IID_ITransferConfirmation
//!   {14cc750c-7b0b-43dc-910e-b687f84e7c3b}`), and invokes `CTransferConfirmationProxy::Confirm`
//!   (`shell32.dll` `0x3a0950`) -> `CTransferConfirmation::Confirm` (`0x2e6460`) ->
//!   `SHFusionDialogBoxParam` modal Shell transfer/conflict confirmation UI backed by
//!   `shell32.dll.mui` dialog templates. No non-UI path exists, and auto-accepting
//!   confirmation prompts is prohibited.
//!
//! # Static read-only ABI & behavior evidence
//! Verified against retail x64 `windows.storage.dll` `10.0.26100.863`
//! (ImageBase `0x180000000`, matching `Windows.Storage.pdb`) and retail x64
//! `shell32.dll` (matching `shell32.pdb`):
//!
//! 1. `CopyDefaultLibrariesFromGroupPolicy(LPCWSTR pszFileNameFilter)` (`0x1804bd8a0`):
//!    - Corroborated by caller `shell32!CRestoreLibrariesExecute::s_RestoreLibraries`
//!      (`0x1802d216c`, passes `NULL`).
//!    - Allocates `CLibraryGroupPolicySSO`, calls `Init(true)` (`0x1804bc858`):
//!      - Queries `SHWindowsPolicyGetStringValue` (`0x1802f0e48` -> `SHCORE!#191`
//!        `POLID_DefaultLibrariesLocation {b306baa3-3afa-4664-8cfa-900446d72749}`,
//!        `WCHAR[260]` / 520 bytes). Because `fFromCopyDefaultLibraries == true`,
//!        does NOT fall back to `POLID_DisableLibrariesDefaultSaveToOneDrive`.
//!      - Resolves `FOLDERID_Libraries {1b3ea5dc-b587-4786-b4ef-bd1dc332aeae}`
//!        (`0x1804bc8d7`, `KF_FLAG_NO_ALIAS = 0x1000`, `WCHAR[260]`).
//!    - Calls `CLibraryGroupPolicySSO::CopyGroupPolicyLibraryFiles(pszFilter, FALSE, TRUE)`
//!      (`0x1804bc558`):
//!      - Empty `szPolicyDir` -> `S_FALSE` (`1`).
//!      - Formats `L"%s\\%s"` (`WCHAR[260]`) with `pszFilter ? pszFilter : L"*.library-ms"`.
//!      - On `FindFirstFileW` failure, calls `_ClearDeletedLibrariesRegistryEntries`
//!        (`0x1804bcca0`) to prune `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Libraries\<name>`
//!        subkeys whose destination file in `FOLDERID_Libraries` returns `ERROR_FILE_NOT_FOUND`,
//!        and returns `HRESULT_FROM_WIN32(GetLastError())`.
//!      - For each enumerated file, `_ShouldUpdateLibraryFile(name, TRUE)` (`0x1804bd438`)
//!        compares source `LastWriteTime` against `REG_BINARY` 8-byte
//!        `PolicyFileModifiedTime` under `HKCU\...\Explorer\Libraries\<name>`, re-updating
//!        when missing, changed, or absent from `FOLDERID_Libraries`.
//!      - `_CopyFile` (`0x1804bcfd0`) stages the source library read-only via
//!        `kernel32::file::staging::Slot` (rejecting symlinks, hardlinks, and
//!        untrusted paths while respecting Win32 share leases), validates/tags
//!        the library in memory (`CLSID_LibraryDescription` on an isolated memory
//!        `IStream` when registered, else direct `.library-ms` `<ownerSID>` XML
//!        validation & update), writes into an exclusive sibling temporary file,
//!        atomically swaps into `FOLDERID_Libraries`, and records
//!        `PolicyFileModifiedTime` (`_UpdateRegistryEntry` `0x1804bd5c4`) with
//!        rollback on failure so existing destinations are preserved on error.
//!      - Returns `S_OK` if at least one file was copied, else `S_FALSE` (`1`).
//!
//! 2. `DetermineFolderDestinationParentAppID(IApplicationResolver *pAppResolver,
//!    IShellItem *psiFolder, IShellItem **ppsiAppItem, PWSTR *ppszAppID, BOOL *pfIsExplorer)`
//!    (`0x1802feea0`):
//!    - Corroborated by 3 retail callers: `windows.storage!AddToAutoDestList` (`0x1801b3355`),
//!      `windows.storage!DetermineAppIDToUseForDestinationItem` (`0x1802f4a30`), and
//!      `shell32!CTaskbandPin::_ProcessDestinationFolder` (`0x1803aa5f4`).
//!    - Zeroes `*ppszAppID`, optional `*ppsiAppItem`, and optional `*pfIsExplorer`.
//!    - QIs `psiFolder` for `IID_IShellItem2` (`7e9fb0d3-919f-4307-ab2e-9b1860310c93`).
//!    - Queries `psiFolder->GetAttributes(0x50800008, &attrib)` (`SFGAO_FILESYSTEM |
//!      SFGAO_FILESYSANCESTOR | SFGAO_STORAGEANCESTOR | SFGAO_STORAGE`).
//!    - When `attrib == 0`: checks `psi2->GetString(PKEY_AppUserModel_ID, &direct)` (slot 17);
//!      if that succeeds, frees `direct` with `CoTaskMemFree` and returns `0x80040F04`.
//!      Otherwise walks `GetParent` via `shell32!GetAppIDRoot` (`0x180184a70`) checking
//!      `IShellItem2::GetProperty(PKEY_AppUserModel_ID)` (slot 13) until a non-empty
//!      `PROPVARIANT` is found; converts via `PropVariantToStringAlloc`; if `ppsiAppItem`
//!      is non-null, calls `pAppResolver` slot 14 (`+0x70`) with `(psiRoot, ppsiAppItem)`.
//!    - When `attrib != 0` or `GetAppIDRoot` fails: allocates `"Microsoft.Windows.Explorer"`
//!      via `CoTaskMemAlloc`; if `ppsiAppItem` is non-null, calls `pAppResolver` slot 8
//!      (`+0x40`) with `(L"Microsoft.Windows.Explorer", ppsiAppItem)`; sets `*pfIsExplorer = TRUE`.

use crate::advapi32::{
    ConvertSidToStringSidW, GetTokenInformation, OpenProcessToken, OpenThreadToken, RegCloseKey,
    RegCreateKeyExW, RegDeleteTreeW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use crate::com::{guid, Guid, IID_IShellItem2};
use crate::kernel32::file::{
    meta_times, staging::Slot, CreateDirectoryW, FindClose, FindFirstFileW, FindNextFileW,
};
use crate::kernel32::memory::LocalFree;
use crate::kernel32::process::{ExpandEnvironmentStringsW, GetCurrentProcess};
use crate::kernel32::threads::{CloseHandle, GetCurrentThread};
use crate::kernel32::time::CompareFileTime;
use crate::misc::combase::interface::method as validate_com_slot;
use crate::misc::ole32::{memory_stream, CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::oleaut32::SysFreeString;
use crate::misc::propsys::PropVariantToStringAlloc;
use crate::misc::shell32::{self, SHCoCreateInstance, SHGetKnownFolderPath};
use crate::strings::{to_wide, to_wide_z};
use crate::teb::last_error;
use crate::types::{
    err, errno_to_win32, BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY,
    E_POINTER, FALSE, FILETIME, HANDLE, HRESULT, INVALID_HANDLE_VALUE, LPCWSTR, LPVOID, LPWSTR,
    S_FALSE, S_OK, TRUE,
};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::ptr::{null, null_mut};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_WRITE: u32 = 0x0002_0006;
const KEY_ENUM_AND_DELETE: u32 = 0x0002_001B;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_INFORMATION_USER: u32 = 1;
const ERROR_NO_TOKEN: u32 = 1008;

const STREAM_SEEK_SET: u32 = 0;

const KF_FLAG_NO_ALIAS: u32 = 0x0000_1000;

const MAX_PATH_CCH: usize = 260;
const MAX_ENUM_ENTRIES: usize = 4096;
const MAX_LIBRARY_XML_BYTES: usize = 1024 * 1024;
const MAX_APP_ID_CCH: usize = 1024;
const MAX_PARENT_DEPTH: usize = 64;

const STRSAFE_E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DESTS_E_DIRECT_APPID: HRESULT = 0x8004_0F04u32 as i32;
const HRESULT_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;

const SFGAO_FS_OR_STORAGE: u32 = 0x5080_0008;
const GPS_OPENSLOWITEM_HANDLERONLY: u32 = 0x11;
const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_UNKNOWN: u16 = 13;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_BLOB: u16 = 65;
const VT_STREAM: u16 = 66;
const VT_STORAGE: u16 = 67;
const VT_STREAMED_OBJECT: u16 = 68;
const VT_STORED_OBJECT: u16 = 69;
const VT_BLOB_OBJECT: u16 = 70;
const VT_CLSID: u16 = 72;
const VT_BSTR_BLOB: u16 = 0x0FFF;
const VT_BYREF: u16 = 0x4000;

/// `POLID_DefaultLibrariesLocation` (`windows.storage.dll` `0x1806d3950`).
const POLID_DEFAULT_LIBRARIES_LOCATION: Guid = guid("b306baa3-3afa-4664-8cfa-900446d72749");
/// `FOLDERID_Libraries` (`windows.storage.dll` `0x1806b5618`).
const FOLDERID_LIBRARIES: Guid = guid("1b3ea5dc-b587-4786-b4ef-bd1dc332aeae");
/// `FOLDERID_RoamingAppData` (parent of canonical `%APPDATA%\Microsoft\Windows\Libraries`).
const FOLDERID_ROAMING_APPDATA: Guid = guid("3eb685db-65f9-4cf6-a03a-e3ef65729f3d");
/// `CLSID_LibraryDescription` (`windows.storage.dll` `0x1806b9178`).
const CLSID_LIBRARY_DESCRIPTION: Guid = guid("fe5afcf2-e681-4ada-9703-ef39b8ecb9bf");
/// `IID_IPersistStream` (`windows.storage.dll` `0x1806b1590`).
const IID_IPERSIST_STREAM: Guid = guid("00000109-0000-0000-c000-000000000046");
/// `IID_ILibraryDescription` (`windows.storage.dll` `0x1806b5d78`).
const IID_ILIBRARY_DESCRIPTION: Guid = guid("86187c37-e662-4d1e-a122-7478676d7e6e");
/// `IID_IPropertyStore` (`windows.storage.dll` `0x1806b85e0`).
const IID_IPROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");

const LIBRARIES_REG_PREFIX: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Libraries";
const USER_SHELL_FOLDERS_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";
const FOLDERID_LIBRARIES_STR: &str = "{1B3EA5DC-B587-4786-B4EF-BD1DC332AEAE}";
const POLICY_MODIFIED_VALUE: &str = "PolicyFileModifiedTime";
const DEFAULT_LIBRARY_FILTER: &str = "*.library-ms";
const EXPLORER_APP_ID: &str = "Microsoft.Windows.Explorer";

#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}
const _: () = assert!(std::mem::size_of::<PropertyKey>() == 20);

/// `PKEY_AppUserModel_ID` (`windows.storage.dll` `0x1806d5160`).
const PKEY_APP_USER_MODEL_ID: PropertyKey = PropertyKey {
    fmtid: guid("9f4c2855-9f79-4b39-a8d0-e1d42de1d5f3"),
    pid: 5,
};

/// `PKEY_OwnerSID` (`windows.storage.dll` `0x1806d4e60`).
const PKEY_OWNER_SID: PropertyKey = PropertyKey {
    fmtid: guid("5d76b67f-9b3d-44bb-b6ae-25da4f638a67"),
    pid: 6,
};

fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else if (code as i32) < 0 {
        code as HRESULT
    } else {
        (0x8007_0000 | (code & 0xFFFF)) as HRESULT
    }
}

fn hresult_from_last_error() -> HRESULT {
    let code = last_error();
    if code == 0 {
        E_FAIL
    } else {
        hresult_from_win32(code)
    }
}

fn io_err_to_win32(e: &std::io::Error) -> u32 {
    e.raw_os_error()
        .map(errno_to_win32)
        .unwrap_or(err::ERROR_INVALID_FUNCTION)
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

/// Owned COM interface pointer whose target methods and `Release` slot are
/// validated via `combase::interface::method` before every dispatch (zero
/// unchecked jumps and zero vtable TOCTOU).
struct CheckedComPtr(*mut c_void);

impl CheckedComPtr {
    /// Adopt an already-`AddRef`'d COM pointer after verifying `Release` (slot 2).
    unsafe fn adopt(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_POINTER);
        }
        validate_com_slot(raw, 2)?;
        Ok(Self(raw))
    }

    /// Verify `AddRef` (slot 1) and `Release` (slot 2), then retain a borrowed
    /// caller-supplied COM pointer across callbacks.
    unsafe fn retain(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_POINTER);
        }
        let add_ref_fn = validate_com_slot(raw, 1)?;
        validate_com_slot(raw, 2)?;
        crate::call_guest8(add_ref_fn, raw as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Self(raw))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    fn into_raw(mut self) -> *mut c_void {
        let p = self.0;
        self.0 = null_mut();
        p
    }

    /// Validate `slot` and invoke the validated function pointer directly.
    unsafe fn call_slot(&self, slot: usize, a1: u64, a2: u64, a3: u64) -> Result<HRESULT, HRESULT> {
        let target = validate_com_slot(self.0, slot)?;
        Ok(crate::call_guest8(target, self.0 as u64, a1, a2, a3, 0, 0, 0, 0) as HRESULT)
    }

    /// Invoke `IUnknown::QueryInterface` (slot 0) via validated target and
    /// adopt the returned interface pointer after validating its `Release` slot.
    unsafe fn query_interface(&self, iid: &Guid) -> Result<Self, HRESULT> {
        let qi_fn = validate_com_slot(self.0, 0)?;
        let mut raw: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            qi_fn,
            self.0 as u64,
            (iid as *const Guid) as u64,
            (&mut raw as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        if raw.is_null() {
            return Err(E_NOINTERFACE);
        }
        Self::adopt(raw)
    }
}

impl Drop for CheckedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if let Ok(release_fn) = validate_com_slot(self.0, 2) {
                    crate::call_guest8(release_fn, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
            self.0 = null_mut();
        }
    }
}

/// RAII guard for a `CoTaskMemAlloc`-allocated wide string.
struct CoTaskMemGuard(*mut c_void);

impl CoTaskMemGuard {
    fn as_wide_ptr(&self) -> LPWSTR {
        self.0.cast::<u16>()
    }

    fn into_wide_ptr(mut self) -> LPWSTR {
        let p = self.0;
        self.0 = null_mut();
        p.cast::<u16>()
    }
}

impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(self.0) };
            self.0 = null_mut();
        }
    }
}

/// RAII guard for a 24-byte `PROPVARIANT` filled by a guest COM callback.
/// Cleans up owned payloads without blindly dereferencing untrusted pointers.
struct PropVariantGuard([u8; 24]);

impl PropVariantGuard {
    fn new() -> Self {
        Self([0u8; 24])
    }

    fn vt(&self) -> u16 {
        u16::from_le_bytes([self.0[0], self.0[1]])
    }

    fn ptr_at(&self, offset: usize) -> *mut c_void {
        u64::from_le_bytes([
            self.0[offset],
            self.0[offset + 1],
            self.0[offset + 2],
            self.0[offset + 3],
            self.0[offset + 4],
            self.0[offset + 5],
            self.0[offset + 6],
            self.0[offset + 7],
        ]) as usize as *mut c_void
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }
}

impl Drop for PropVariantGuard {
    fn drop(&mut self) {
        let vt = self.vt();
        if vt != VT_EMPTY && (vt & VT_BYREF) == 0 {
            unsafe {
                match vt {
                    VT_LPWSTR | VT_LPSTR | VT_CLSID => {
                        let p = self.ptr_at(8);
                        if !p.is_null() {
                            CoTaskMemFree(p);
                        }
                    }
                    VT_BSTR => {
                        let bstr = self.ptr_at(8).cast::<u16>();
                        let addr = bstr as usize;
                        if addr >= 4 && shell32::accessible((addr - 4) as *const u8, 4, false) {
                            SysFreeString(bstr);
                        }
                    }
                    VT_DISPATCH
                    | VT_UNKNOWN
                    | VT_STREAM
                    | VT_STORAGE
                    | VT_STREAMED_OBJECT
                    | VT_STORED_OBJECT => {
                        let obj = self.ptr_at(8);
                        if !obj.is_null() {
                            if let Ok(release_fn) = validate_com_slot(obj, 2) {
                                crate::call_guest8(release_fn, obj as u64, 0, 0, 0, 0, 0, 0, 0);
                            }
                        }
                    }
                    VT_BLOB | VT_BLOB_OBJECT | VT_BSTR_BLOB => {
                        let p = self.ptr_at(16);
                        if !p.is_null() {
                            CoTaskMemFree(p);
                        }
                    }
                    _ => {}
                }
            }
        }
        self.0 = [0u8; 24];
    }
}

unsafe fn checked_wide_units(ptr: LPCWSTR, limit: usize) -> Result<Vec<u16>, HRESULT> {
    shell32::checked_units::<u16>(ptr, limit).map_err(|code| {
        if code == err::ERROR_NOACCESS {
            E_POINTER
        } else {
            hresult_from_win32(code)
        }
    })
}

unsafe fn alloc_cotask_wide_units(units: &[u16]) -> Option<(CoTaskMemGuard, usize)> {
    let total = units.len().checked_add(1)?;
    let bytes = total.checked_mul(2)?;
    let raw = CoTaskMemAlloc(bytes);
    if raw.is_null() {
        return None;
    }
    let dst = raw.cast::<u16>();
    for (i, &u) in units.iter().enumerate() {
        dst.add(i).write_unaligned(u);
    }
    dst.add(units.len()).write_unaligned(0);
    Some((CoTaskMemGuard(raw), bytes))
}

unsafe fn alloc_cotask_wide(text: &str) -> Option<(CoTaskMemGuard, usize)> {
    let units = to_wide(text);
    alloc_cotask_wide_units(&units)
}

unsafe fn query_default_libraries_location() -> Result<Vec<u16>, HRESULT> {
    type ShWindowsPolicyGetValueFn =
        unsafe extern "win64" fn(*const Guid, LPVOID, *mut DWORD) -> HRESULT;

    let Some(entry) = crate::lookup_ordinal("shcore.dll", 191) else {
        return Err(E_FAIL);
    };
    let get_value: ShWindowsPolicyGetValueFn = std::mem::transmute(entry);
    let mut buf = [0u16; MAX_PATH_CCH];
    let mut cb = (MAX_PATH_CCH * 2) as DWORD;
    let hr = get_value(
        &POLID_DEFAULT_LIBRARIES_LOCATION,
        buf.as_mut_ptr().cast::<c_void>(),
        &mut cb,
    );
    if hr < 0 {
        return Err(hr);
    }
    let cch = (cb as usize) / 2;
    let len = if cch == 0 {
        0
    } else {
        let clamped = cch.min(MAX_PATH_CCH);
        buf[clamped - 1] = 0;
        buf[..clamped]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(clamped - 1)
    };
    Ok(buf[..len].to_vec())
}

unsafe fn query_user_shell_folder_libraries() -> Option<Vec<u16>> {
    let subkey = to_wide_z(USER_SHELL_FOLDERS_KEY);
    let val_name = to_wide_z(FOLDERID_LIBRARIES_STR);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKCU, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) != err::ERROR_SUCCESS {
        return None;
    }
    let mut ty: u32 = 0;
    let mut cb: u32 = 0;
    let rc = RegQueryValueExW(
        hkey,
        val_name.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut cb,
    );
    if rc != err::ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) || cb < 2 || cb > 2048 {
        let _ = RegCloseKey(hkey);
        return None;
    }
    let mut raw = vec![0u8; cb as usize];
    let rc2 = RegQueryValueExW(
        hkey,
        val_name.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut cb,
    );
    let _ = RegCloseKey(hkey);
    if rc2 != err::ERROR_SUCCESS || cb < 2 {
        return None;
    }
    raw.truncate(cb as usize);
    let mut units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if let Some(nul) = units.iter().position(|&c| c == 0) {
        units.truncate(nul);
    }
    if units.is_empty() {
        return None;
    }
    if ty == REG_EXPAND_SZ {
        let mut src = units;
        src.push(0);
        let mut expanded = [0u16; MAX_PATH_CCH];
        let written =
            ExpandEnvironmentStringsW(src.as_ptr(), expanded.as_mut_ptr(), MAX_PATH_CCH as u32);
        if written == 0 || (written as usize) > MAX_PATH_CCH {
            return None;
        }
        let end = expanded
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(written as usize - 1);
        if end == 0 {
            return None;
        }
        return Some(expanded[..end].to_vec());
    }
    Some(units)
}

unsafe fn resolve_libraries_dir() -> Result<Vec<u16>, HRESULT> {
    let mut ptr: LPWSTR = null_mut();
    let hr = SHGetKnownFolderPath(
        FOLDERID_LIBRARIES.to_bytes().as_ptr(),
        KF_FLAG_NO_ALIAS,
        null_mut(),
        &mut ptr,
    );
    if hr >= 0 && !ptr.is_null() {
        let guard = CoTaskMemGuard(ptr.cast());
        let units = checked_wide_units(guard.as_wide_ptr(), MAX_PATH_CCH + 1)?;
        if units.len() >= MAX_PATH_CCH {
            return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
        }
        return Ok(units);
    }
    if hr != HRESULT_FILE_NOT_FOUND {
        return Err(hr);
    }

    if let Some(redirected) = query_user_shell_folder_libraries() {
        if redirected.len() >= MAX_PATH_CCH {
            return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
        }
        return Ok(redirected);
    }

    let mut appdata_ptr: LPWSTR = null_mut();
    let hr_app = SHGetKnownFolderPath(
        FOLDERID_ROAMING_APPDATA.to_bytes().as_ptr(),
        KF_FLAG_NO_ALIAS,
        null_mut(),
        &mut appdata_ptr,
    );
    if hr_app < 0 || appdata_ptr.is_null() {
        return Err(if hr_app < 0 { hr_app } else { E_FAIL });
    }
    let guard = CoTaskMemGuard(appdata_ptr.cast());
    let mut base = checked_wide_units(guard.as_wide_ptr(), MAX_PATH_CCH + 1)?;
    while base.last() == Some(&(b'\\' as u16)) {
        base.pop();
    }
    base.extend_from_slice(&to_wide(r"\Microsoft\Windows\Libraries"));
    if base.len() >= MAX_PATH_CCH {
        return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
    }
    Ok(base)
}

/// Validate a filename filter (`pszFileNameFilter`): single leaf pattern,
/// wildcards `*`/`?` permitted, no separators, traversal, devices, or `%`.
fn validate_filter_name(units: &[u16]) -> Result<String, HRESULT> {
    if units.len() >= MAX_PATH_CCH {
        return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
    }
    let s = String::from_utf16(units).map_err(|_| hresult_from_win32(err::ERROR_INVALID_NAME))?;
    if s.is_empty()
        || s == "."
        || s == ".."
        || s.ends_with('.')
        || s.ends_with(' ')
        || s.chars()
            .any(|c| (c as u32) < 0x20 || matches!(c, '\\' | '/' | ':' | '%' | '<' | '>' | '"' | '|'))
        || crate::path::device_name(&s).is_some()
    {
        return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
    }
    Ok(s)
}

/// Validate a single concrete filename leaf (no wildcards, separators, traversal, or devices).
fn validate_leaf_name(units: &[u16]) -> Result<String, HRESULT> {
    let s = validate_filter_name(units)?;
    if s.contains('*') || s.contains('?') {
        return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
    }
    Ok(s)
}

/// Validate a guest directory path (`DefaultLibrariesLocation` or `FOLDERID_Libraries`):
/// must be an absolute drive-rooted DOS path with no UNC/device prefixes, forward slashes,
/// `%`, wildcards, `:`, traversal (`.`/`..`), or DOS device components.
fn validate_trusted_dir_path(units: &[u16]) -> Result<String, HRESULT> {
    if units.len() >= MAX_PATH_CCH {
        return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
    }
    let s = String::from_utf16(units).map_err(|_| hresult_from_win32(err::ERROR_INVALID_NAME))?;
    if s.is_empty()
        || s.starts_with(r"\\")
        || s.starts_with('/')
        || crate::path::is_unc_path(&s)
        || s.contains('/')
        || s.contains('%')
        || s.chars()
            .any(|c| (c as u32) < 0x20 || matches!(c, '*' | '?' | '<' | '>' | '"' | '|'))
    {
        return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
    }
    let b = s.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
        return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
    }
    if s[2..].contains(':') {
        return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
    }
    let norm = if s.len() > 3 && s.ends_with('\\') {
        &s[..s.len() - 1]
    } else {
        s.as_str()
    };
    if norm.len() > 3 && norm.ends_with('\\') {
        return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
    }
    if crate::path::device_name(norm).is_some() {
        return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
    }
    if norm.len() > 3 {
        for seg in norm[3..].split('\\') {
            if seg.is_empty()
                || seg == "."
                || seg == ".."
                || seg.ends_with('.')
                || seg.ends_with(' ')
                || crate::path::device_name(seg).is_some()
            {
                return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
            }
        }
    }
    Ok(norm.to_string())
}

/// Format `"%s\\%s"` with NUL terminator enforcing `CLibraryGroupPolicySSO`'s
/// `WCHAR[260]` (`0x104`) `StringCchPrintfW` limit.
fn join_dir_leaf_260(dir: &str, leaf: &str) -> Result<(String, Vec<u16>), HRESULT> {
    let joined = if dir.ends_with('\\') {
        format!("{dir}{leaf}")
    } else {
        format!("{dir}\\{leaf}")
    };
    let units = to_wide_z(&joined);
    if units.len() > MAX_PATH_CCH {
        return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
    }
    Ok((joined, units))
}

/// Resolve the longest matching guest mount for a validated absolute directory path.
fn resolve_mount_for_dir(dir: &str) -> Result<(String, String, PathBuf), HRESULT> {
    let abs = crate::path::absolute(dir);
    let upper = abs.to_ascii_uppercase();
    let (prefix, mount_host) = crate::path::list_mounts()
        .into_iter()
        .find_map(|(prefix, host)| {
            let tail = upper.strip_prefix(&prefix.to_ascii_uppercase())?;
            (tail.is_empty() || tail.starts_with('\\')).then_some((prefix, host))
        })
        .ok_or_else(|| hresult_from_win32(err::ERROR_ACCESS_DENIED))?;
    let canon_root =
        std::fs::canonicalize(&mount_host).map_err(|_| hresult_from_win32(err::ERROR_ACCESS_DENIED))?;
    if !canon_root.is_dir() {
        return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
    }
    let tail = abs.get(prefix.len()..).unwrap_or("").to_string();
    Ok((prefix, tail, canon_root))
}

/// Verify that no existing component of `dir` below its guest mount root is a
/// symlink or non-directory, and that every existing component resolves inside
/// the mount root (and outside protected host write paths when `writable_target`).
fn verify_no_dir_symlinks(dir: &str, writable_target: bool) -> Result<(), HRESULT> {
    let (prefix, tail, canon_root) = resolve_mount_for_dir(dir)?;
    let rel = tail.trim_start_matches('\\');
    if rel.is_empty() {
        if writable_target && crate::path::is_protected_host_write(&canon_root) {
            return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
        }
        return Ok(());
    }
    let mut cur_win = prefix;
    for comp in rel.split('\\') {
        if comp.is_empty() {
            return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
        }
        cur_win.push('\\');
        cur_win.push_str(comp);
        let host = crate::path::to_host(&cur_win)
            .ok_or_else(|| hresult_from_win32(err::ERROR_ACCESS_DENIED))?;
        match std::fs::symlink_metadata(&host) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
                }
                let canon = std::fs::canonicalize(&host)
                    .map_err(|_| hresult_from_win32(err::ERROR_ACCESS_DENIED))?;
                if !canon.starts_with(&canon_root)
                    || (writable_target && crate::path::is_protected_host_write(&canon))
                {
                    return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED)),
        }
    }
    Ok(())
}

/// Ensure each directory component of a validated guest path exists via Win32
/// `CreateDirectoryW`, refusing to traverse or create through symlinks.
unsafe fn ensure_trusted_dir_chain(dir: &str) -> Result<(), HRESULT> {
    verify_no_dir_symlinks(dir, true)?;
    let (prefix, tail, canon_root) = resolve_mount_for_dir(dir)?;
    let rel = tail.trim_start_matches('\\');
    if rel.is_empty() {
        return Ok(());
    }
    let mut cur_win = prefix;
    for comp in rel.split('\\') {
        cur_win.push('\\');
        cur_win.push_str(comp);
        let host = crate::path::to_host(&cur_win)
            .ok_or_else(|| hresult_from_win32(err::ERROR_ACCESS_DENIED))?;
        let exists = match std::fs::symlink_metadata(&host) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
                }
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED)),
        };
        if !exists {
            let cur_w = to_wide_z(&cur_win);
            if CreateDirectoryW(cur_w.as_ptr(), null_mut()) == FALSE {
                let code = last_error();
                if code != err::ERROR_ALREADY_EXISTS {
                    return Err(hresult_from_win32(code));
                }
            }
            let host_after = crate::path::to_host(&cur_win)
                .ok_or_else(|| hresult_from_win32(err::ERROR_ACCESS_DENIED))?;
            let meta = std::fs::symlink_metadata(&host_after)
                .map_err(|_| hresult_from_win32(err::ERROR_ACCESS_DENIED))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
            }
            let canon = std::fs::canonicalize(&host_after)
                .map_err(|_| hresult_from_win32(err::ERROR_ACCESS_DENIED))?;
            if !canon.starts_with(&canon_root) || crate::path::is_protected_host_write(&canon) {
                return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
            }
        }
    }
    Ok(())
}

/// Extract last-write `FILETIME` from an open, symlink-safe `Slot`.
fn slot_mtime(slot: &Slot) -> Result<FILETIME, HRESULT> {
    slot.inspect(|file, _| {
        let meta = file.metadata().map_err(|e| io_err_to_win32(&e))?;
        Ok(FILETIME::from_u64(meta_times(&meta).write))
    })
    .map_err(hresult_from_win32)
}

/// Mirror of `CLibraryGroupPolicySSO::_DoesLibraryFileNotExist` (`0x1804bd244`)
/// without following symlinks or hardlinks.
fn does_library_file_not_exist(libraries_dir: &str, file_name: &str) -> Result<bool, HRESULT> {
    let (dst_str, _) = join_dir_leaf_260(libraries_dir, file_name)?;
    match Slot::source(&dst_str) {
        Ok(_) => Ok(false),
        Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => Ok(true),
        Err(err::ERROR_SHARING_VIOLATION) => Ok(false),
        Err(code) => Err(hresult_from_win32(code)),
    }
}

/// Mirror of `CLibraryGroupPolicySSO::_ShouldUpdateLibraryFile` (`0x1804bd438`).
unsafe fn should_update_library_file(
    ft_policy: FILETIME,
    libraries_dir: &str,
    file_name: &str,
) -> Result<bool, HRESULT> {
    let Ok((_, subkey)) = join_dir_leaf_260(LIBRARIES_REG_PREFIX, file_name) else {
        return Ok(true);
    };
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKCU, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) != err::ERROR_SUCCESS {
        return Ok(true);
    }
    let val_name = to_wide_z(POLICY_MODIFIED_VALUE);
    let mut ty: u32 = 0;
    let mut raw = [0u8; 8];
    let mut cb = raw.len() as u32;
    let rc = RegQueryValueExW(
        hkey,
        val_name.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut cb,
    );
    let _ = RegCloseKey(hkey);
    let mut need_update = true;
    if rc == err::ERROR_SUCCESS && ty == REG_BINARY && cb == 8 {
        let ft_reg = FILETIME {
            dwLowDateTime: u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
            dwHighDateTime: u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
        };
        if CompareFileTime(&ft_policy, &ft_reg) == 0 {
            need_update = false;
        }
    }
    if !need_update {
        does_library_file_not_exist(libraries_dir, file_name)
    } else {
        Ok(true)
    }
}

fn is_valid_sid_string(sid: &str) -> bool {
    let Some(rest) = sid.strip_prefix("S-") else {
        return false;
    };
    let mut parts = rest.split('-');
    let Some(rev) = parts.next() else {
        return false;
    };
    let Some(auth) = parts.next() else {
        return false;
    };
    if rev.is_empty()
        || auth.is_empty()
        || !rev.bytes().all(|b| b.is_ascii_digit())
        || !auth.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    parts.all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Mirror of `SHGetUserSid` (`0x180070cc0`): queries thread token (falling back to
/// process token) for `TokenUser` and formats its SID via `ConvertSidToStringSidW`.
unsafe fn get_current_user_sid_string() -> Result<String, HRESULT> {
    let mut token: HANDLE = null_mut();
    if OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, FALSE, &mut token) == FALSE {
        let err_code = last_error();
        if err_code != ERROR_NO_TOKEN {
            return Err(hresult_from_win32(err_code));
        }
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == FALSE {
            return Err(hresult_from_last_error());
        }
    }
    let mut needed: u32 = 0;
    let _ = GetTokenInformation(
        token,
        TOKEN_INFORMATION_USER,
        null_mut(),
        0,
        &mut needed,
    );
    if needed < 16 || needed > 4096 {
        let hr = hresult_from_last_error();
        let _ = CloseHandle(token);
        return Err(hr);
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = GetTokenInformation(
        token,
        TOKEN_INFORMATION_USER,
        buf.as_mut_ptr(),
        needed,
        &mut needed,
    );
    let _ = CloseHandle(token);
    if ok == FALSE {
        return Err(hresult_from_last_error());
    }
    let sid_ptr = buf.as_ptr().cast::<*const u8>().read_unaligned();
    if sid_ptr.is_null() {
        return Err(E_FAIL);
    }
    let mut sid_w: LPWSTR = null_mut();
    if ConvertSidToStringSidW(sid_ptr, &mut sid_w) == FALSE || sid_w.is_null() {
        return Err(hresult_from_last_error());
    }
    let units = checked_wide_units(sid_w, 256);
    let _ = LocalFree(sid_w.cast());
    let units = units?;
    let sid_str = String::from_utf16(&units).map_err(|_| E_FAIL)?;
    if !is_valid_sid_string(&sid_str) {
        Err(E_FAIL)
    } else {
        Ok(sid_str)
    }
}

/// Read entire contents of an `IStream` (bounded to `MAX_LIBRARY_XML_BYTES`).
unsafe fn read_all_istream(stream: &CheckedComPtr) -> Result<Vec<u8>, HRESULT> {
    let hr_seek = stream.call_slot(5, 0, STREAM_SEEK_SET as u64, 0)?;
    if hr_seek < 0 {
        return Err(hr_seek);
    }
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut got: u32 = 0;
        let hr = stream.call_slot(
            3,
            chunk.as_mut_ptr() as u64,
            chunk.len() as u64,
            (&mut got as *mut u32) as u64,
        )?;
        if hr < 0 {
            return Err(hr);
        }
        if got == 0 {
            break;
        }
        if out.len().saturating_add(got as usize) > MAX_LIBRARY_XML_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        out.extend_from_slice(&chunk[..got as usize]);
        if (got as usize) < chunk.len() {
            break;
        }
    }
    Ok(out)
}

fn is_valid_xml_ws_and_comments(mut s: &str, mut allow_xml_decl: bool) -> bool {
    loop {
        s = s.trim_start_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n'));
        if s.is_empty() {
            return true;
        }
        if allow_xml_decl && s.starts_with("<?xml") {
            let rest = &s["<?xml".len()..];
            if !rest
                .as_bytes()
                .first()
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            {
                return false;
            }
            let Some(end) = rest.find("?>") else {
                return false;
            };
            s = &rest[end + 2..];
            allow_xml_decl = false;
        } else if let Some(rest) = s.strip_prefix("<!--") {
            let Some(end) = rest.find("-->") else {
                return false;
            };
            s = &rest[end + 3..];
        } else {
            return false;
        }
    }
}

/// Validate a genuine Microsoft `.library-ms` XML document (`<libraryDescription>`)
/// and update/insert `<ownerSID>...</ownerSID>` with `user_sid`.
fn update_library_xml_owner_sid(raw: &[u8], user_sid: &str) -> Result<Vec<u8>, HRESULT> {
    if raw.is_empty() || raw.len() > MAX_LIBRARY_XML_BYTES || !is_valid_sid_string(user_sid) {
        return Err(E_FAIL);
    }

    enum Encoding {
        Utf8 { bom: bool },
        Utf16LeBom,
    }

    let (encoding, text) = if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        if raw.len() & 1 != 0 {
            return Err(E_FAIL);
        }
        let units: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let s = String::from_utf16(&units).map_err(|_| E_FAIL)?;
        (Encoding::Utf16LeBom, s)
    } else if raw.len() >= 3 && raw[0] == 0xEF && raw[1] == 0xBB && raw[2] == 0xBF {
        let s = std::str::from_utf8(&raw[3..]).map_err(|_| E_FAIL)?.to_string();
        (Encoding::Utf8 { bom: true }, s)
    } else {
        let s = std::str::from_utf8(raw).map_err(|_| E_FAIL)?.to_string();
        (Encoding::Utf8 { bom: false }, s)
    };

    if text.contains('\0') || text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
        return Err(E_FAIL);
    }

    let open_pos = text.find("<libraryDescription").ok_or(E_FAIL)?;
    if !is_valid_xml_ws_and_comments(&text[..open_pos], true) {
        return Err(E_FAIL);
    }
    let after_name = open_pos + "<libraryDescription".len();
    let next_ch = text.as_bytes().get(after_name).copied().ok_or(E_FAIL)?;
    if !matches!(next_ch, b' ' | b'\t' | b'\r' | b'\n' | b'>') {
        return Err(E_FAIL);
    }
    let open_end = text[after_name..].find('>').ok_or(E_FAIL)? + after_name;
    if text[open_pos..open_end].trim_end().ends_with('/') {
        return Err(E_FAIL);
    }
    let close_tag = "</libraryDescription>";
    let close_pos = text[open_end + 1..].find(close_tag).ok_or(E_FAIL)? + open_end + 1;
    let after_close = close_pos + close_tag.len();
    if !is_valid_xml_ws_and_comments(&text[after_close..], false) {
        return Err(E_FAIL);
    }

    let body = &text[open_end + 1..close_pos];
    if body.contains("<libraryDescription") {
        return Err(E_FAIL);
    }

    let has_open_prefix = body.contains("<ownerSID");
    let has_close = body.contains("</ownerSID>");
    let updated = if has_open_prefix || has_close {
        let sid_open = body.find("<ownerSID>").ok_or(E_FAIL)?;
        let sid_close = body.find("</ownerSID>").ok_or(E_FAIL)?;
        let val_rel_start = sid_open + "<ownerSID>".len();
        if val_rel_start > sid_close {
            return Err(E_FAIL);
        }
        let existing_val = &body[val_rel_start..sid_close];
        if existing_val.contains('<') || existing_val.contains('>') {
            return Err(E_FAIL);
        }
        let tail = &body[sid_close + "</ownerSID>".len()..];
        if tail.contains("<ownerSID") || tail.contains("</ownerSID>") {
            return Err(E_FAIL);
        }
        let val_start = open_end + 1 + val_rel_start;
        let val_end = open_end + 1 + sid_close;
        let mut s = String::with_capacity(text.len() + user_sid.len());
        s.push_str(&text[..val_start]);
        s.push_str(user_sid);
        s.push_str(&text[val_end..]);
        s
    } else {
        let insertion = format!("  <ownerSID>{user_sid}</ownerSID>\r\n");
        let mut s = String::with_capacity(text.len() + insertion.len());
        s.push_str(&text[..close_pos]);
        s.push_str(&insertion);
        s.push_str(&text[close_pos..]);
        s
    };

    match encoding {
        Encoding::Utf8 { bom: false } => Ok(updated.into_bytes()),
        Encoding::Utf8 { bom: true } => {
            let mut out = Vec::with_capacity(3 + updated.len());
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            out.extend_from_slice(updated.as_bytes());
            Ok(out)
        }
        Encoding::Utf16LeBom => {
            let mut out = Vec::with_capacity(2 + updated.len() * 2);
            out.extend_from_slice(&[0xFF, 0xFE]);
            for u in updated.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            Ok(out)
        }
    }
}

/// Mirror of `TagLibraryWithUserSID(ILibraryDescription*, 0)` (`0x1804bcafc`)
/// when a registered `CLSID_LibraryDescription` COM server is active.
unsafe fn tag_library_com_with_user_sid(lib_desc: &CheckedComPtr, sid_str: &str) -> HRESULT {
    let sid_w = to_wide_z(sid_str);

    let mut prop_store_raw: *mut c_void = null_mut();
    let hr = match lib_desc.call_slot(
        12, // ILibraryDescription::GetPropertyStore
        GPS_OPENSLOWITEM_HANDLERONLY as u64,
        (&IID_IPROPERTY_STORE as *const Guid) as u64,
        (&mut prop_store_raw as *mut *mut c_void) as u64,
    ) {
        Ok(hr) => hr,
        Err(hr) => return hr,
    };
    if hr < 0 {
        return hr;
    }
    let prop_store = match CheckedComPtr::adopt(prop_store_raw) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let mut pv = [0u8; 24];
    pv[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
    pv[8..16].copy_from_slice(&(sid_w.as_ptr() as u64).to_le_bytes());
    let hr_set = match prop_store.call_slot(
        6, // IPropertyStore::SetValue
        (&PKEY_OWNER_SID as *const PropertyKey) as u64,
        pv.as_ptr() as u64,
        0,
    ) {
        Ok(hr) => hr,
        Err(hr) => return hr,
    };
    if hr_set < 0 {
        return hr_set;
    }
    drop(prop_store);

    match lib_desc.call_slot(18, 0, 0, 0) {
        Ok(hr) => hr, // ILibraryDescription::Commit
        Err(hr) => hr,
    }
}

/// Mirror of `CLibraryGroupPolicySSO::_UpdateRegistryEntry` (`0x1804bd5c4`).
unsafe fn update_library_registry_entry(reg_subkey_w: &[u16], ft: FILETIME) -> HRESULT {
    let mut hkey: HANDLE = null_mut();
    let rc = RegCreateKeyExW(
        HKCU,
        reg_subkey_w.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_WRITE,
        null_mut(),
        &mut hkey,
        null_mut(),
    );
    if rc != err::ERROR_SUCCESS {
        return hresult_from_win32(rc);
    }
    let mut bytes = [0u8; 8];
    bytes[0..4].copy_from_slice(&ft.dwLowDateTime.to_le_bytes());
    bytes[4..8].copy_from_slice(&ft.dwHighDateTime.to_le_bytes());
    let val_name = to_wide_z(POLICY_MODIFIED_VALUE);
    let rc_set = RegSetValueExW(
        hkey,
        val_name.as_ptr(),
        0,
        REG_BINARY,
        bytes.as_ptr(),
        bytes.len() as u32,
    );
    let _ = RegCloseKey(hkey);
    hresult_from_win32(rc_set)
}

/// Roll back a newly installed library file if post-install registry recording fails.
fn rollback_installed_library(dst_str: &str, dst_existed: bool, backup: Option<&[u8]>) {
    if !dst_existed {
        if let Ok(slot) = Slot::destination(dst_str) {
            let _ = slot.remove();
        }
    } else if let Some(prev) = backup {
        if let Ok(slot) = Slot::destination(dst_str) {
            if let Ok(temp) = slot.temporary("lrb") {
                if temp.write_all(prev).is_ok() {
                    let _ = slot.install(temp);
                }
            }
        }
    }
}

/// Mirror of `CLibraryGroupPolicySSO::_CopyFile` (`0x1804bcfd0`), implemented
/// non-destructively via `kernel32::file::staging::Slot`: validates library XML
/// and tags `<ownerSID>` (or runs registered `CLSID_LibraryDescription` on an
/// isolated memory stream) before writing an exclusive sibling temp file and
/// atomically installing into `FOLDERID_Libraries`, with rollback on failure.
unsafe fn copy_and_tag_library_file(
    src_slot: &Slot,
    ft_policy: FILETIME,
    libraries_dir: &str,
    file_name: &str,
) -> HRESULT {
    let (_, reg_subkey) = match join_dir_leaf_260(LIBRARIES_REG_PREFIX, file_name) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let (dst_str, _) = match join_dir_leaf_260(libraries_dir, file_name) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let raw_xml = match src_slot.read_all(MAX_LIBRARY_XML_BYTES) {
        Ok(b) => b,
        Err(code) => return hresult_from_win32(code),
    };
    let user_sid = match get_current_user_sid_string() {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let mut persist_raw: *mut c_void = null_mut();
    let hr_co = SHCoCreateInstance(
        null(),
        CLSID_LIBRARY_DESCRIPTION.to_bytes().as_ptr(),
        null_mut(),
        IID_IPERSIST_STREAM.to_bytes().as_ptr(),
        &mut persist_raw,
    );

    let (dst_existed, backup_bytes) = if hr_co >= 0 && !persist_raw.is_null() {
        let persist = match CheckedComPtr::adopt(persist_raw) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        if let Err(hr) = ensure_trusted_dir_chain(libraries_dir) {
            return hr;
        }
        let dest_slot = match Slot::destination(&dst_str) {
            Ok(s) => s,
            Err(code) => return hresult_from_win32(code),
        };
        let existed = dest_slot.exists();
        let backup = if existed {
            dest_slot.read_all(MAX_LIBRARY_XML_BYTES).ok()
        } else {
            None
        };
        let temp = match dest_slot.temporary("lib") {
            Ok(t) => t,
            Err(code) => return hresult_from_win32(code),
        };

        let stream_raw = memory_stream(&raw_xml);
        let stream = match CheckedComPtr::adopt(stream_raw) {
            Ok(s) => s,
            Err(_) => return E_OUTOFMEMORY,
        };

        let hr_load = match persist.call_slot(5, stream.as_ptr() as u64, 0, 0) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr_load < 0 {
            return hr_load;
        }
        let lib_desc = match persist.query_interface(&IID_ILIBRARY_DESCRIPTION) {
            Ok(l) => l,
            Err(hr) => return hr,
        };

        // Resolve each ILocationDescription (retail 0x1804bd089..0x1804bd0f3).
        if validate_com_slot(lib_desc.as_ptr(), 13).is_ok()
            && validate_com_slot(lib_desc.as_ptr(), 14).is_ok()
        {
            let mut count: u32 = 0;
            if lib_desc
                .call_slot(13, (&mut count as *mut u32) as u64, 0, 0)
                .is_ok_and(|hr| hr >= 0)
            {
                for idx in 0..count.min(256) {
                    let mut loc_raw: *mut c_void = null_mut();
                    let hr_loc = match lib_desc.call_slot(
                        14,
                        idx as u64,
                        (&mut loc_raw as *mut *mut c_void) as u64,
                        0,
                    ) {
                        Ok(hr) => hr,
                        Err(hr) => return hr,
                    };
                    if hr_loc >= 0 && !loc_raw.is_null() {
                        let loc = match CheckedComPtr::adopt(loc_raw) {
                            Ok(l) => l,
                            Err(hr) => return hr,
                        };
                        if validate_com_slot(loc.as_ptr(), 27).is_ok() {
                            let _ = loc.call_slot(27, 0, 0, 0);
                        }
                    }
                }
            }
        }

        let hr_tag = tag_library_com_with_user_sid(&lib_desc, &user_sid);
        drop(lib_desc);
        drop(persist);
        if hr_tag < 0 {
            return hr_tag;
        }

        let tagged_bytes = match read_all_istream(&stream) {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => return E_FAIL,
            Err(hr) => return hr,
        };
        drop(stream);

        if let Err(code) = temp.write_all(&tagged_bytes) {
            return hresult_from_win32(code);
        }
        if let Err(code) = dest_slot.install(temp) {
            return hresult_from_win32(code);
        }
        drop(dest_slot);
        (existed, backup)
    } else if hr_co == REGDB_E_CLASSNOTREG || hr_co == CLASS_E_CLASSNOTAVAILABLE {
        // Validate genuine `.library-ms` XML and tag `<ownerSID>` strictly BEFORE
        // creating directories, temp files, or touching the destination file.
        let tagged_bytes = match update_library_xml_owner_sid(&raw_xml, &user_sid) {
            Ok(b) => b,
            Err(hr) => return hr,
        };
        if let Err(hr) = ensure_trusted_dir_chain(libraries_dir) {
            return hr;
        }
        let dest_slot = match Slot::destination(&dst_str) {
            Ok(s) => s,
            Err(code) => return hresult_from_win32(code),
        };
        let existed = dest_slot.exists();
        let backup = if existed {
            dest_slot.read_all(MAX_LIBRARY_XML_BYTES).ok()
        } else {
            None
        };
        let temp = match dest_slot.temporary("lib") {
            Ok(t) => t,
            Err(code) => return hresult_from_win32(code),
        };
        if let Err(code) = temp.write_all(&tagged_bytes) {
            return hresult_from_win32(code);
        }
        if let Err(code) = dest_slot.install(temp) {
            return hresult_from_win32(code);
        }
        drop(dest_slot);
        (existed, backup)
    } else {
        return if hr_co < 0 { hr_co } else { E_FAIL };
    };

    let hr_reg = update_library_registry_entry(&reg_subkey, ft_policy);
    if hr_reg < 0 {
        rollback_installed_library(&dst_str, dst_existed, backup_bytes.as_deref());
    }
    hr_reg
}

/// Mirror of `CLibraryGroupPolicySSO::_ClearDeletedLibrariesRegistryEntries` (`0x1804bcca0`).
unsafe fn clear_deleted_libraries_registry_entries(libraries_dir: &str) {
    let parent_w = to_wide_z(LIBRARIES_REG_PREFIX);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKCU, parent_w.as_ptr(), 0, KEY_ENUM_AND_DELETE, &mut hkey)
        != err::ERROR_SUCCESS
    {
        return;
    }
    let mut idx: u32 = 0;
    let mut steps = 0usize;
    let mut name_buf = [0u16; MAX_PATH_CCH];
    while steps < MAX_ENUM_ENTRIES {
        steps += 1;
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
        if rc != err::ERROR_SUCCESS {
            break;
        }
        let len = (cch as usize).min(name_buf.len() - 1);
        let sub_slice = &name_buf[..len];
        if let Ok(leaf) = validate_leaf_name(sub_slice) {
            if matches!(does_library_file_not_exist(libraries_dir, &leaf), Ok(true)) {
                name_buf[len] = 0;
                if RegDeleteTreeW(hkey, name_buf.as_ptr()) == err::ERROR_SUCCESS {
                    continue;
                }
            }
        }
        idx = idx.saturating_add(1);
    }
    let _ = RegCloseKey(hkey);
}

/// `HRESULT WINAPI CopyDefaultLibrariesFromGroupPolicy(LPCWSTR pszFileNameFilter)`
/// (`windows.storage.dll` Win11 `#150`, RVA `0x4bd8a0`).
///
/// Copies matching `.library-ms` files from the guest Group Policy directory
/// (`DefaultLibrariesLocation`) into `FOLDERID_Libraries` using sharing-aware
/// atomic staging (`kernel32::file::staging::Slot`), validates XML and tags each
/// library with the current guest user SID before installing, rejects untrusted
/// paths/filters/symlinks, and tracks `PolicyFileModifiedTime` under
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Libraries\<name>`.
pub unsafe extern "win64" fn CopyDefaultLibrariesFromGroupPolicy(
    file_name_filter: LPCWSTR,
) -> HRESULT {
    let custom_filter = if file_name_filter.is_null() {
        None
    } else {
        let units = match checked_wide_units(file_name_filter, MAX_PATH_CCH + 1) {
            Ok(u) => u,
            Err(hr) => return hr,
        };
        match validate_filter_name(&units) {
            Ok(f) => Some(f),
            Err(hr) => return hr,
        }
    };

    let policy_dir_units = match query_default_libraries_location() {
        Ok(dir) => dir,
        Err(hr) => return hr,
    };
    let libraries_dir_units = match resolve_libraries_dir() {
        Ok(dir) => dir,
        Err(hr) => return hr,
    };

    if policy_dir_units.is_empty() {
        return S_FALSE;
    }

    let policy_dir = match validate_trusted_dir_path(&policy_dir_units) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let libraries_dir = match validate_trusted_dir_path(&libraries_dir_units) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    if let Err(hr) = verify_no_dir_symlinks(&policy_dir, false) {
        return hr;
    }
    if let Err(hr) = verify_no_dir_symlinks(&libraries_dir, true) {
        return hr;
    }

    let filter_str = custom_filter.as_deref().unwrap_or(DEFAULT_LIBRARY_FILTER);
    let (_, search_pattern) = match join_dir_leaf_260(&policy_dir, filter_str) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let mut wfd = [0u8; 0x250];
    let handle = FindFirstFileW(search_pattern.as_ptr(), wfd.as_mut_ptr());
    if handle == INVALID_HANDLE_VALUE {
        let hr = hresult_from_last_error();
        clear_deleted_libraries_registry_entries(&libraries_dir);
        return hr;
    }

    let mut copied_any = false;
    let mut hr = S_OK;
    let mut count = 0usize;

    loop {
        if count >= MAX_ENUM_ENTRIES {
            break;
        }
        count += 1;

        let attrs = u32::from_le_bytes([wfd[0], wfd[1], wfd[2], wfd[3]]);
        let mut fname = Vec::new();
        for i in 0..MAX_PATH_CCH {
            let off = 44 + i * 2;
            let ch = u16::from_le_bytes([wfd[off], wfd[off + 1]]);
            if ch == 0 {
                break;
            }
            fname.push(ch);
        }

        if (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 && !fname.is_empty() {
            if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                hr = hresult_from_win32(err::ERROR_ACCESS_DENIED);
                break;
            }
            let leaf = match validate_leaf_name(&fname) {
                Ok(l) => l,
                Err(e) => {
                    hr = e;
                    break;
                }
            };
            let (src_str, _) = match join_dir_leaf_260(&policy_dir, &leaf) {
                Ok(v) => v,
                Err(e) => {
                    hr = e;
                    break;
                }
            };
            let src_slot = match Slot::source(&src_str) {
                Ok(s) => s,
                Err(code) => {
                    hr = hresult_from_win32(code);
                    break;
                }
            };
            let ft_policy = match slot_mtime(&src_slot) {
                Ok(ft) => ft,
                Err(e) => {
                    hr = e;
                    break;
                }
            };
            match should_update_library_file(ft_policy, &libraries_dir, &leaf) {
                Ok(true) => {
                    hr = copy_and_tag_library_file(&src_slot, ft_policy, &libraries_dir, &leaf);
                    if hr < 0 {
                        break;
                    }
                    copied_any = true;
                }
                Ok(false) => {}
                Err(e) => {
                    hr = e;
                    break;
                }
            }
        }

        wfd.fill(0);
        if FindNextFileW(handle, wfd.as_mut_ptr()) == FALSE {
            break;
        }
    }

    let _ = FindClose(handle);
    if hr < 0 {
        hr
    } else if copied_any {
        S_OK
    } else {
        S_FALSE
    }
}

/// Validate a non-empty `PKEY_AppUserModel_ID` `PROPVARIANT` filled by a guest
/// `IShellItem2::GetProperty` callback and allocate a standalone `CoTaskMem`
/// wide string copy without TOCTOU or unchecked pointer dereferences.
unsafe fn extract_validated_app_id(pv: &PropVariantGuard) -> Result<(CoTaskMemGuard, usize), HRESULT> {
    let vt = pv.vt();
    match vt {
        VT_LPWSTR => {
            let ptr = pv.ptr_at(8).cast::<u16>() as LPCWSTR;
            if ptr.is_null() {
                return Err(E_INVALIDARG);
            }
            let units = checked_wide_units(ptr, MAX_APP_ID_CCH + 1)?;
            if units.is_empty() || units.len() > MAX_APP_ID_CCH {
                return Err(E_INVALIDARG);
            }
            alloc_cotask_wide_units(&units).ok_or(E_OUTOFMEMORY)
        }
        VT_BSTR => {
            let ptr = pv.ptr_at(8).cast::<u16>() as LPCWSTR;
            let addr = ptr as usize;
            if ptr.is_null() || addr < 4 {
                return Err(E_INVALIDARG);
            }
            if !shell32::accessible((addr - 4) as *const u8, 4, false) {
                return Err(E_POINTER);
            }
            let bstr_bytes = ((addr - 4) as *const u32).read_unaligned() as usize;
            if (bstr_bytes & 1) != 0 || bstr_bytes == 0 || bstr_bytes / 2 > MAX_APP_ID_CCH {
                return Err(E_INVALIDARG);
            }
            let units = checked_wide_units(ptr, MAX_APP_ID_CCH + 1)?;
            if units.is_empty() || units.len() > MAX_APP_ID_CCH {
                return Err(E_INVALIDARG);
            }
            alloc_cotask_wide_units(&units).ok_or(E_OUTOFMEMORY)
        }
        VT_LPSTR => {
            let ptr = pv.ptr_at(8).cast::<u8>() as *const u8;
            if ptr.is_null() {
                return Err(E_INVALIDARG);
            }
            let mut bytes = shell32::checked_units::<u8>(ptr, MAX_APP_ID_CCH + 1).map_err(|code| {
                if code == err::ERROR_NOACCESS {
                    E_POINTER
                } else {
                    hresult_from_win32(code)
                }
            })?;
            if bytes.is_empty() || bytes.len() > MAX_APP_ID_CCH {
                return Err(E_INVALIDARG);
            }
            bytes.push(0);
            let mut local_pv = [0u8; 24];
            local_pv[0..2].copy_from_slice(&VT_LPSTR.to_le_bytes());
            local_pv[8..16].copy_from_slice(&(bytes.as_ptr() as u64).to_le_bytes());
            let mut out_raw: LPWSTR = null_mut();
            let hr = PropVariantToStringAlloc(local_pv.as_ptr(), &mut out_raw);
            if hr < 0 || out_raw.is_null() {
                return Err(if hr < 0 { hr } else { E_FAIL });
            }
            let guard = CoTaskMemGuard(out_raw.cast());
            let units = checked_wide_units(guard.as_wide_ptr(), MAX_APP_ID_CCH + 1)?;
            if units.is_empty() || units.len() > MAX_APP_ID_CCH {
                return Err(E_INVALIDARG);
            }
            let byte_len = units.len().checked_add(1).and_then(|n| n.checked_mul(2)).ok_or(E_OUTOFMEMORY)?;
            Ok((guard, byte_len))
        }
        VT_EMPTY | VT_NULL => Err(E_INVALIDARG),
        _ => Err(E_INVALIDARG),
    }
}

/// Mirror of `shell32!SHELL32_GetAppIDRoot` (`shell32.dll` `0x180184a70`):
/// walks `IShellItem::GetParent` upward from a non-filesystem `IShellItem`
/// until an `IShellItem2` yields a non-empty `PKEY_AppUserModel_ID` via
/// `IShellItem2::GetProperty` (slot 13).
///
/// Returns `Ok(Some((root_item2, app_id, app_id_bytes)))` when an ancestor
/// AppID is found, `Ok(None)` when the chain ends or cycles without one
/// (triggering the Explorer fallback), and `Err(hr)` on invalid COM objects
/// or malformed properties.
unsafe fn get_app_id_root(
    folder: &CheckedComPtr,
) -> Result<Option<(CheckedComPtr, CoTaskMemGuard, usize)>, HRESULT> {
    let mut attrib: u32 = 0;
    let hr_attr = folder.call_slot(
        6, // IShellItem::GetAttributes
        SFGAO_FS_OR_STORAGE as u64,
        (&mut attrib as *mut u32) as u64,
        0,
    )?;
    if hr_attr < 0 {
        return Err(hr_attr);
    }
    if attrib != 0 {
        return Ok(None);
    }

    let mut cur = match folder.query_interface(&IID_IShellItem2) {
        Ok(item2) => item2,
        Err(E_NOINTERFACE) => return Ok(None),
        Err(hr) => return Err(hr),
    };
    let mut seen: Vec<usize> = Vec::new();

    for _ in 0..MAX_PARENT_DEPTH {
        let cur_addr = cur.as_ptr() as usize;
        if seen.contains(&cur_addr) {
            return Ok(None);
        }
        seen.push(cur_addr);

        let mut pv = PropVariantGuard::new();
        let hr_prop = cur.call_slot(
            13, // IShellItem2::GetProperty
            (&PKEY_APP_USER_MODEL_ID as *const PropertyKey) as u64,
            pv.as_mut_ptr() as u64,
            0,
        )?;
        if hr_prop >= 0 && pv.vt() != VT_EMPTY {
            let (app_id, app_id_bytes) = extract_validated_app_id(&pv)?;
            drop(pv);
            return Ok(Some((cur, app_id, app_id_bytes)));
        }
        drop(pv);

        let mut parent_raw: *mut c_void = null_mut();
        let hr_parent = cur.call_slot(
            4, // IShellItem::GetParent
            (&mut parent_raw as *mut *mut c_void) as u64,
            0,
            0,
        )?;
        drop(cur);
        if hr_parent < 0 || parent_raw.is_null() {
            return Ok(None);
        }
        let parent = CheckedComPtr::adopt(parent_raw)?;
        let next = match parent.query_interface(&IID_IShellItem2) {
            Ok(n) => n,
            Err(E_NOINTERFACE) => return Ok(None),
            Err(hr) => return Err(hr),
        };
        drop(parent);
        cur = next;
    }

    Ok(None)
}

fn outputs_alias(
    out_app_id: *mut LPWSTR,
    out_app_item: *mut *mut c_void,
    out_is_explorer: *mut BOOL,
) -> bool {
    let id_addr = out_app_id as usize;
    let item_addr = out_app_item as usize;
    let exp_addr = out_is_explorer as usize;
    (!out_app_item.is_null()
        && spans_overlap(id_addr, size_of::<LPWSTR>(), item_addr, size_of::<*mut c_void>()))
        || (!out_is_explorer.is_null()
            && spans_overlap(id_addr, size_of::<LPWSTR>(), exp_addr, size_of::<BOOL>()))
        || (!out_app_item.is_null()
            && !out_is_explorer.is_null()
            && spans_overlap(item_addr, size_of::<*mut c_void>(), exp_addr, size_of::<BOOL>()))
}

fn outputs_alias_span(
    out_app_id: *mut LPWSTR,
    out_app_item: *mut *mut c_void,
    out_is_explorer: *mut BOOL,
    base: usize,
    len: usize,
) -> bool {
    spans_overlap(out_app_id as usize, size_of::<LPWSTR>(), base, len)
        || (!out_app_item.is_null()
            && spans_overlap(out_app_item as usize, size_of::<*mut c_void>(), base, len))
        || (!out_is_explorer.is_null()
            && spans_overlap(out_is_explorer as usize, size_of::<BOOL>(), base, len))
}

/// Re-validate every output pointer, COM result ownership, and alias invariants
/// AFTER all guest COM callbacks (including internal `Release` calls) have
/// completed, then write all outputs atomically.
unsafe fn commit_parent_appid_outputs(
    out_app_id: *mut LPWSTR,
    out_app_item: *mut *mut c_void,
    out_is_explorer: *mut BOOL,
    app_id: CoTaskMemGuard,
    app_id_bytes: usize,
    resolved_item: Option<CheckedComPtr>,
    is_explorer: bool,
    hr_final: HRESULT,
) -> HRESULT {
    if !shell32::accessible(out_app_id, 1, true)
        || (!out_app_item.is_null() && !shell32::accessible(out_app_item, 1, true))
        || (!out_is_explorer.is_null() && !shell32::accessible(out_is_explorer, 1, true))
    {
        return E_POINTER;
    }
    if outputs_alias(out_app_id, out_app_item, out_is_explorer)
        || outputs_alias_span(
            out_app_id,
            out_app_item,
            out_is_explorer,
            app_id.as_wide_ptr() as usize,
            app_id_bytes,
        )
    {
        return E_INVALIDARG;
    }
    if let Some(ref item) = resolved_item {
        let ptr = item.as_ptr();
        if let Err(hr) = validate_com_slot(ptr, 2) {
            return hr;
        }
        let vtable = ptr.cast::<*const usize>().read_unaligned() as usize;
        if outputs_alias_span(out_app_id, out_app_item, out_is_explorer, ptr as usize, 8)
            || outputs_alias_span(out_app_id, out_app_item, out_is_explorer, vtable, 24)
        {
            return E_INVALIDARG;
        }
    }

    out_app_id.write_unaligned(app_id.into_wide_ptr());
    if let Some(item) = resolved_item {
        out_app_item.write_unaligned(item.into_raw());
    }
    if !out_is_explorer.is_null() {
        out_is_explorer.write_unaligned(if is_explorer { TRUE } else { FALSE });
    }
    hr_final
}

/// `HRESULT WINAPI DetermineFolderDestinationParentAppID(IApplicationResolver *pAppResolver,
/// IShellItem *psiFolder, IShellItem **ppsiAppItem, PWSTR *ppszAppID, BOOL *pfIsExplorer)`
/// (`windows.storage.dll` Win11 `#176`, RVA `0x2feea0`).
///
/// Resolves the owning parent AppUserModelID (and optional app `IShellItem`) for a
/// folder destination, falling back to `"Microsoft.Windows.Explorer"` with
/// `*pfIsExplorer = TRUE` for filesystem/storage folders or virtual folders without
/// an ancestor AppID, and returning `0x80040F04` when the folder itself carries
/// `PKEY_AppUserModel_ID`.
pub unsafe extern "win64" fn DetermineFolderDestinationParentAppID(
    app_resolver: *mut c_void,
    folder_item: *mut c_void,
    out_app_item: *mut *mut c_void,
    out_app_id: *mut LPWSTR,
    out_is_explorer: *mut BOOL,
) -> HRESULT {
    if out_app_id.is_null() || !shell32::accessible(out_app_id, 1, true) {
        return E_POINTER;
    }
    if outputs_alias(out_app_id, out_app_item, out_is_explorer) {
        return E_INVALIDARG;
    }
    if (!folder_item.is_null()
        && outputs_alias_span(out_app_id, out_app_item, out_is_explorer, folder_item as usize, 8))
        || (!app_resolver.is_null()
            && outputs_alias_span(
                out_app_id,
                out_app_item,
                out_is_explorer,
                app_resolver as usize,
                8,
            ))
    {
        return E_INVALIDARG;
    }
    out_app_id.write_unaligned(null_mut());

    if !out_app_item.is_null() {
        if !shell32::accessible(out_app_item, 1, true) {
            return E_POINTER;
        }
        out_app_item.write_unaligned(null_mut());
    }
    if !out_is_explorer.is_null() {
        if !shell32::accessible(out_is_explorer, 1, true) {
            return E_POINTER;
        }
        out_is_explorer.write_unaligned(FALSE);
    }

    // Retain borrowed COM inputs across all guest callbacks.
    let folder = match CheckedComPtr::retain(folder_item) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let resolver = if !out_app_item.is_null() && !app_resolver.is_null() {
        match CheckedComPtr::retain(app_resolver) {
            Ok(r) => Some(r),
            Err(hr) => return hr,
        }
    } else {
        None
    };

    let item2 = match folder.query_interface(&IID_IShellItem2) {
        Ok(i) => i,
        Err(hr) => return hr,
    };

    let mut attrib: u32 = 0;
    let hr_attr = match folder.call_slot(
        6, // IShellItem::GetAttributes
        SFGAO_FS_OR_STORAGE as u64,
        (&mut attrib as *mut u32) as u64,
        0,
    ) {
        Ok(hr) => hr,
        Err(hr) => return hr,
    };
    if hr_attr < 0 {
        return hr_attr;
    }

    if attrib == 0 {
        // Non-filesystem folder: reject items that carry PKEY_AppUserModel_ID directly.
        let mut direct_id: LPWSTR = null_mut();
        let hr_direct = match item2.call_slot(
            17, // IShellItem2::GetString
            (&PKEY_APP_USER_MODEL_ID as *const PropertyKey) as u64,
            (&mut direct_id as *mut LPWSTR) as u64,
            0,
        ) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr_direct >= 0 {
            if !direct_id.is_null() {
                CoTaskMemFree(direct_id.cast());
            }
            return DESTS_E_DIRECT_APPID;
        }

        // Walk ancestor chain for an enclosing AppID root.
        match get_app_id_root(&folder) {
            Err(hr) => return hr,
            Ok(Some((root_item2, app_id_guard, app_id_bytes))) => {
                let mut resolved_item: Option<CheckedComPtr> = None;
                let mut hr_final = S_OK;
                if !out_app_item.is_null() {
                    let Some(ref res) = resolver else {
                        return E_POINTER;
                    };
                    let mut item_raw: *mut c_void = null_mut();
                    hr_final = match res.call_slot(
                        14, // IApplicationResolver slot +0x70
                        root_item2.as_ptr() as u64,
                        (&mut item_raw as *mut *mut c_void) as u64,
                        0,
                    ) {
                        Ok(hr) => hr,
                        Err(hr) => return hr,
                    };
                    if hr_final < 0 {
                        return hr_final;
                    }
                    match CheckedComPtr::adopt(item_raw) {
                        Ok(adopted) => resolved_item = Some(adopted),
                        Err(hr) => return hr,
                    }
                }

                // Release all internal COM references BEFORE final output & alias validation.
                drop(root_item2);
                drop(item2);
                drop(resolver);
                drop(folder);

                return commit_parent_appid_outputs(
                    out_app_id,
                    out_app_item,
                    out_is_explorer,
                    app_id_guard,
                    app_id_bytes,
                    resolved_item,
                    false,
                    hr_final,
                );
            }
            Ok(None) => {}
        }
    }

    // Explorer fallback (`attrib != 0` or no ancestor AppID root).
    let Some((explorer_id, explorer_bytes)) = alloc_cotask_wide(EXPLORER_APP_ID) else {
        return E_OUTOFMEMORY;
    };
    let mut resolved_item: Option<CheckedComPtr> = None;
    let mut hr_final = S_OK;
    if !out_app_item.is_null() {
        let Some(ref res) = resolver else {
            return E_POINTER;
        };
        let mut item_raw: *mut c_void = null_mut();
        hr_final = match res.call_slot(
            8, // IApplicationResolver slot +0x40
            explorer_id.as_wide_ptr() as u64,
            (&mut item_raw as *mut *mut c_void) as u64,
            0,
        ) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr_final < 0 {
            return hr_final;
        }
        match CheckedComPtr::adopt(item_raw) {
            Ok(adopted) => resolved_item = Some(adopted),
            Err(hr) => return hr,
        }
    }

    // Release all internal COM references BEFORE final output & alias validation.
    drop(item2);
    drop(resolver);
    drop(folder);

    commit_parent_appid_outputs(
        out_app_id,
        out_app_item,
        out_is_explorer,
        explorer_id,
        explorer_bytes,
        resolved_item,
        true,
        hr_final,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::IsLibraryCreatedByPolicy;
    use crate::advapi32::{RegDeleteKeyW, RegDeleteValueW};
    use crate::com::{
        com_add_ref, com_call_qi, com_call_release, com_release, qi_helper, register_vtable_once,
        ComObj, IID_IShellItem, IID_IUnknown,
    };
    use crate::kernel32::file::{CreateFileW, DeleteFileW, SetFileAttributesW, SetFileTime};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use crate::misc::shell32::SHCreateItemFromParsingName;
    use crate::strings::from_wide;
    use crate::types::E_NOTIMPL;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_DWORD: u32 = 4;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_READONLY: u32 = 0x0000_0001;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;

    const POLICY_SUBKEY: &str = r"Software\Policies\Microsoft\Windows\Explorer";
    const POLICY_VALUE: &str = "DefaultLibrariesLocation";

    const IID_ICLASS_FACTORY: Guid = guid("00000001-0000-0000-c000-000000000046");
    const CLSCTX_INPROC_SERVER: u32 = 1;
    const REGCLS_MULTIPLEUSE: u32 = 1;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());
    static TEST_SEQ: AtomicU32 = AtomicU32::new(1);

    struct SavedRegValue {
        root: HANDLE,
        subkey: String,
        value: String,
        key_existed: bool,
        prev: Option<(u32, Vec<u8>)>,
    }

    impl SavedRegValue {
        unsafe fn capture_and_clear(root: HANDLE, subkey: &str, value: &str) -> Self {
            let sub_w = to_wide_z(subkey);
            let val_w = to_wide_z(value);
            let mut hkey: HANDLE = null_mut();
            let mut key_existed = false;
            let mut prev = None;
            if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_ALL_ACCESS, &mut hkey)
                == err::ERROR_SUCCESS
            {
                key_existed = true;
                let mut ty = 0u32;
                let mut len = 0u32;
                if RegQueryValueExW(hkey, val_w.as_ptr(), null_mut(), &mut ty, null_mut(), &mut len)
                    == err::ERROR_SUCCESS
                {
                    let mut buf = vec![0u8; len as usize];
                    let ptr = if len == 0 { null_mut() } else { buf.as_mut_ptr() };
                    if RegQueryValueExW(hkey, val_w.as_ptr(), null_mut(), &mut ty, ptr, &mut len)
                        == err::ERROR_SUCCESS
                    {
                        buf.truncate(len as usize);
                        prev = Some((ty, buf));
                    }
                    let _ = RegDeleteValueW(hkey, val_w.as_ptr());
                }
                let _ = RegCloseKey(hkey);
            }
            Self {
                root,
                subkey: subkey.to_string(),
                value: value.to_string(),
                key_existed,
                prev,
            }
        }

        unsafe fn set_raw(&self, ty: u32, bytes: &[u8]) {
            let sub_w = to_wide_z(&self.subkey);
            let val_w = to_wide_z(&self.value);
            let mut hkey: HANDLE = null_mut();
            let rc = RegCreateKeyExW(
                self.root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hkey,
                null_mut(),
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
            let ptr = if bytes.is_empty() { null() } else { bytes.as_ptr() };
            assert_eq!(
                RegSetValueExW(hkey, val_w.as_ptr(), 0, ty, ptr, bytes.len() as u32),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hkey), err::ERROR_SUCCESS);
        }

        unsafe fn set_sz(&self, value: &str) {
            let w = to_wide_z(value);
            self.set_raw(
                REG_SZ,
                std::slice::from_raw_parts(w.as_ptr().cast::<u8>(), w.len() * 2),
            );
        }

        unsafe fn clear(&self) {
            let sub_w = to_wide_z(&self.subkey);
            let val_w = to_wide_z(&self.value);
            let mut hkey: HANDLE = null_mut();
            if RegOpenKeyExW(self.root, sub_w.as_ptr(), 0, KEY_SET_VALUE, &mut hkey)
                == err::ERROR_SUCCESS
            {
                let _ = RegDeleteValueW(hkey, val_w.as_ptr());
                let _ = RegCloseKey(hkey);
            }
        }
    }

    impl Drop for SavedRegValue {
        fn drop(&mut self) {
            unsafe {
                if let Some((ty, ref bytes)) = self.prev {
                    self.set_raw(ty, bytes);
                } else {
                    self.clear();
                    if !self.key_existed {
                        let sub_w = to_wide_z(&self.subkey);
                        let _ = RegDeleteKeyW(self.root, sub_w.as_ptr());
                    }
                }
            }
        }
    }

    struct LibKeyCleanup(Vec<String>);

    impl Drop for LibKeyCleanup {
        fn drop(&mut self) {
            unsafe {
                for name in &self.0 {
                    let full = to_wide_z(&format!(r"{LIBRARIES_REG_PREFIX}\{name}"));
                    let _ = RegDeleteTreeW(HKCU, full.as_ptr());
                }
            }
        }
    }

    struct GuardRegion {
        base: *mut c_void,
        guard: *mut u8,
    }

    impl GuardRegion {
        unsafe fn new() -> Self {
            let base = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let guard = base.cast::<u8>().add(GUARD_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(guard.cast(), GUARD_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            Self { base, guard }
        }
    }

    impl Drop for GuardRegion {
        fn drop(&mut self) {
            unsafe {
                let _ = VirtualFree(self.base, 0, MEM_RELEASE);
            }
        }
    }

    // -------------------------------------------------------------------------
    // Mock COM objects for DetermineFolderDestinationParentAppID tests
    // -------------------------------------------------------------------------

    struct MockShellItem {
        attribs: u32,
        direct_string: Option<String>,
        prop_app_id: Option<String>,
        raw_prop: Option<(u16, u64)>,
        parent: AtomicUsize,
        owns_parent: bool,
        fail_qi_item2: bool,
        fail_attrs: Option<HRESULT>,
        live_counter: *const AtomicU32,
    }

    impl Drop for MockShellItem {
        fn drop(&mut self) {
            unsafe {
                let p = self.parent.load(Ordering::SeqCst) as *mut c_void;
                if self.owns_parent && !p.is_null() {
                    com_call_release(p);
                }
                if !self.live_counter.is_null() {
                    (*self.live_counter).fetch_sub(1, Ordering::SeqCst);
                }
            }
        }
    }

    type MockShellItemObj = ComObj<MockShellItem>;

    unsafe extern "win64" fn msi_qi(
        this: *mut MockShellItemObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if ComObj::inner(this).fail_qi_item2 && !iid.is_null() && iid.read_unaligned() == IID_IShellItem2
        {
            if !out.is_null() {
                out.write_unaligned(null_mut());
            }
            return E_NOINTERFACE;
        }
        qi_helper(this, iid, out, &[IID_IShellItem, IID_IShellItem2])
    }

    unsafe extern "win64" fn msi_notimpl(_this: *mut MockShellItemObj) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn msi_get_parent(
        this: *mut MockShellItemObj,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        let p = ComObj::inner(this).parent.load(Ordering::SeqCst) as *mut c_void;
        if p.is_null() {
            return E_FAIL;
        }
        let _ = com_call_qi(p, &IID_IShellItem, out);
        if out.read_unaligned().is_null() {
            E_FAIL
        } else {
            S_OK
        }
    }

    unsafe extern "win64" fn msi_get_attributes(
        this: *mut MockShellItemObj,
        mask: u32,
        out: *mut u32,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let inner = ComObj::inner(this);
        if let Some(hr) = inner.fail_attrs {
            out.write_unaligned(0);
            return hr;
        }
        let matched = inner.attribs & mask;
        out.write_unaligned(matched);
        if matched == mask { S_OK } else { S_FALSE }
    }

    unsafe extern "win64" fn msi_get_property(
        this: *mut MockShellItemObj,
        key: *const PropertyKey,
        out_pv: *mut u8,
    ) -> HRESULT {
        if key.is_null() || out_pv.is_null() {
            return E_POINTER;
        }
        std::ptr::write_bytes(out_pv, 0, 24);
        let k = key.read_unaligned();
        if k.fmtid == PKEY_APP_USER_MODEL_ID.fmtid && k.pid == PKEY_APP_USER_MODEL_ID.pid {
            let inner = ComObj::inner(this);
            if let Some((vt, raw_val)) = inner.raw_prop {
                out_pv.cast::<u16>().write_unaligned(vt);
                out_pv.add(8).cast::<u64>().write_unaligned(raw_val);
                return S_OK;
            }
            if let Some(ref s) = inner.prop_app_id {
                let Some((mem, _)) = alloc_cotask_wide(s) else {
                    return E_OUTOFMEMORY;
                };
                out_pv.cast::<u16>().write_unaligned(VT_LPWSTR);
                out_pv
                    .add(8)
                    .cast::<u64>()
                    .write_unaligned(mem.into_wide_ptr() as u64);
                return S_OK;
            }
        }
        E_FAIL
    }

    unsafe extern "win64" fn msi_get_string(
        this: *mut MockShellItemObj,
        key: *const PropertyKey,
        out: *mut LPWSTR,
    ) -> HRESULT {
        if key.is_null() || out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        let k = key.read_unaligned();
        if k.fmtid == PKEY_APP_USER_MODEL_ID.fmtid && k.pid == PKEY_APP_USER_MODEL_ID.pid {
            if let Some(ref s) = ComObj::inner(this).direct_string {
                let Some((mem, _)) = alloc_cotask_wide(s) else {
                    return E_OUTOFMEMORY;
                };
                out.write_unaligned(mem.into_wide_ptr());
                return S_OK;
            }
        }
        E_FAIL
    }

    static MOCK_SHELL_ITEM_VTBL: OnceLock<[usize; 18]> = OnceLock::new();

    unsafe fn new_mock_shell_item(inner: MockShellItem) -> *mut c_void {
        if !inner.live_counter.is_null() {
            (*inner.live_counter).fetch_add(1, Ordering::SeqCst);
        }
        let vtbl = register_vtable_once(&MOCK_SHELL_ITEM_VTBL, || [
            msi_qi as *const () as usize,             // 0 QueryInterface
            com_add_ref::<MockShellItem> as *const () as usize, // 1 AddRef
            com_release::<MockShellItem> as *const () as usize, // 2 Release
            msi_notimpl as *const () as usize,        // 3 BindToHandler
            msi_get_parent as *const () as usize,     // 4 GetParent
            msi_notimpl as *const () as usize,        // 5 GetDisplayName
            msi_get_attributes as *const () as usize, // 6 GetAttributes
            msi_notimpl as *const () as usize,        // 7 Compare
            msi_notimpl as *const () as usize,        // 8 GetPropertyStore
            msi_notimpl as *const () as usize,        // 9 GetPropertyStoreWithCreateObject
            msi_notimpl as *const () as usize,        // 10 GetPropertyStoreForKeys
            msi_notimpl as *const () as usize,        // 11 GetPropertyDescriptionList
            msi_notimpl as *const () as usize,        // 12 Update
            msi_get_property as *const () as usize,   // 13 GetProperty
            msi_notimpl as *const () as usize,        // 14 GetCLSID
            msi_notimpl as *const () as usize,        // 15 GetFileTime
            msi_notimpl as *const () as usize,        // 16 GetInt32
            msi_get_string as *const () as usize,     // 17 GetString
        ]);
        ComObj::new(vtbl, inner) as *mut c_void
    }

    struct MockAppResolver {
        slot8_calls: AtomicU32,
        slot14_calls: AtomicU32,
        last_slot8_appid: Mutex<String>,
        fail_hr: HRESULT,
        reenter_item: *mut c_void,
        reenter_ok: AtomicBool,
        bogus_out: *mut c_void,
        protect_page: *mut c_void,
        live_counter: *const AtomicU32,
    }

    type MockAppResolverObj = ComObj<MockAppResolver>;

    unsafe extern "win64" fn mar_qi(
        this: *mut MockAppResolverObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IUnknown])
    }

    unsafe extern "win64" fn mar_notimpl(_this: *mut MockAppResolverObj) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mar_slot8(
        this: *mut MockAppResolverObj,
        app_id: LPCWSTR,
        out_item: *mut *mut c_void,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.slot8_calls.fetch_add(1, Ordering::SeqCst);
        if !app_id.is_null() {
            *inner.last_slot8_appid.lock().unwrap() = from_wide(app_id);
        }
        if !inner.protect_page.is_null() {
            let mut old = 0u32;
            let _ = VirtualProtect(inner.protect_page, GUARD_STRIDE, PAGE_NOACCESS, &mut old);
        }
        if !inner.reenter_item.is_null() {
            let mut nested_id: LPWSTR = null_mut();
            let mut nested_exp: BOOL = FALSE;
            let hr_nested = DetermineFolderDestinationParentAppID(
                null_mut(),
                inner.reenter_item,
                null_mut(),
                &mut nested_id,
                &mut nested_exp,
            );
            if hr_nested == S_OK && !nested_id.is_null() && nested_exp == TRUE {
                inner
                    .reenter_ok
                    .store(from_wide(nested_id) == EXPLORER_APP_ID, Ordering::SeqCst);
                CoTaskMemFree(nested_id.cast());
            }
        }
        if !inner.bogus_out.is_null() && !out_item.is_null() {
            out_item.write_unaligned(inner.bogus_out);
            return inner.fail_hr;
        }
        if inner.fail_hr < 0 {
            return inner.fail_hr;
        }
        if !out_item.is_null() {
            let dummy = new_mock_shell_item(MockShellItem {
                attribs: SFGAO_FS_OR_STORAGE,
                direct_string: None,
                prop_app_id: None,
                raw_prop: None,
                parent: AtomicUsize::new(0),
                owns_parent: false,
                fail_qi_item2: false,
                fail_attrs: None,
                live_counter: inner.live_counter,
            });
            out_item.write_unaligned(dummy);
        }
        S_OK
    }

    unsafe extern "win64" fn mar_slot14(
        this: *mut MockAppResolverObj,
        root_item: *mut c_void,
        out_item: *mut *mut c_void,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.slot14_calls.fetch_add(1, Ordering::SeqCst);
        if !inner.protect_page.is_null() {
            let mut old = 0u32;
            let _ = VirtualProtect(inner.protect_page, GUARD_STRIDE, PAGE_NOACCESS, &mut old);
        }
        if !inner.bogus_out.is_null() && !out_item.is_null() {
            out_item.write_unaligned(inner.bogus_out);
            return inner.fail_hr;
        }
        if inner.fail_hr < 0 {
            return inner.fail_hr;
        }
        if !out_item.is_null() && !root_item.is_null() {
            return com_call_qi(root_item, &IID_IShellItem, out_item);
        }
        E_INVALIDARG
    }

    static MOCK_APP_RESOLVER_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

    unsafe fn new_mock_app_resolver_ex(
        fail_hr: HRESULT,
        reenter_item: *mut c_void,
        bogus_out: *mut c_void,
        protect_page: *mut c_void,
        live_counter: *const AtomicU32,
    ) -> *mut c_void {
        let vtbl = register_vtable_once(&MOCK_APP_RESOLVER_VTBL, || [
            mar_qi as *const () as usize,
            com_add_ref::<MockAppResolver> as *const () as usize,
            com_release::<MockAppResolver> as *const () as usize,
            mar_notimpl as *const () as usize,
            mar_notimpl as *const () as usize,
            mar_notimpl as *const () as usize,
            mar_notimpl as *const () as usize,
            mar_notimpl as *const () as usize,
            mar_slot8 as *const () as usize,  // 8 (+0x40)
            mar_notimpl as *const () as usize,
            mar_notimpl as *const () as usize,
            mar_notimpl as *const () as usize,
            mar_notimpl as *const () as usize,
            mar_notimpl as *const () as usize,
            mar_slot14 as *const () as usize, // 14 (+0x70)
        ]);
        ComObj::new(
            vtbl,
            MockAppResolver {
                slot8_calls: AtomicU32::new(0),
                slot14_calls: AtomicU32::new(0),
                last_slot8_appid: Mutex::new(String::new()),
                fail_hr,
                reenter_item,
                reenter_ok: AtomicBool::new(false),
                bogus_out,
                protect_page,
                live_counter,
            },
        ) as *mut c_void
    }

    unsafe fn new_mock_app_resolver(fail_hr: HRESULT, reenter_item: *mut c_void) -> *mut c_void {
        new_mock_app_resolver_ex(fail_hr, reenter_item, null_mut(), null_mut(), null())
    }

    // -------------------------------------------------------------------------
    // Mock CLSID_LibraryDescription COM server for CoRegisterClassObject test
    // -------------------------------------------------------------------------

    struct MockLibTelemetry {
        loads: AtomicU32,
        resolves: AtomicU32,
        commits: AtomicU32,
        fail_commit: AtomicBool,
        live: AtomicU32,
        owner_sid: Mutex<String>,
    }

    static MOCK_LIB_TELEM: OnceLock<MockLibTelemetry> = OnceLock::new();

    fn lib_telem() -> &'static MockLibTelemetry {
        MOCK_LIB_TELEM.get_or_init(|| MockLibTelemetry {
            loads: AtomicU32::new(0),
            resolves: AtomicU32::new(0),
            commits: AtomicU32::new(0),
            fail_commit: AtomicBool::new(false),
            live: AtomicU32::new(0),
            owner_sid: Mutex::new(String::new()),
        })
    }

    struct MockLocDesc;
    impl Drop for MockLocDesc {
        fn drop(&mut self) {
            lib_telem().live.fetch_sub(1, Ordering::SeqCst);
        }
    }
    type MockLocDescObj = ComObj<MockLocDesc>;
    static MOCK_LOC_VTBL: OnceLock<[usize; 28]> = OnceLock::new();

    unsafe extern "win64" fn mloc_qi(
        this: *mut MockLocDescObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IUnknown])
    }

    unsafe extern "win64" fn mloc_notimpl(_this: *mut MockLocDescObj) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mloc_resolve(_this: *mut MockLocDescObj) -> HRESULT {
        lib_telem().resolves.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe fn new_mock_loc_desc() -> *mut c_void {
        let vtbl = register_vtable_once(&MOCK_LOC_VTBL, || {
            let mut slots = [mloc_notimpl as *const () as usize; 28];
            slots[0] = mloc_qi as *const () as usize;
            slots[1] = com_add_ref::<MockLocDesc> as *const () as usize;
            slots[2] = com_release::<MockLocDesc> as *const () as usize;
            slots[27] = mloc_resolve as *const () as usize;
            slots
        });
        lib_telem().live.fetch_add(1, Ordering::SeqCst);
        ComObj::new(vtbl, MockLocDesc) as *mut c_void
    }

    struct MockPropStore;
    impl Drop for MockPropStore {
        fn drop(&mut self) {
            lib_telem().live.fetch_sub(1, Ordering::SeqCst);
        }
    }
    type MockPropStoreObj = ComObj<MockPropStore>;
    static MOCK_PSTORE_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

    unsafe extern "win64" fn mps_qi(
        this: *mut MockPropStoreObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IPROPERTY_STORE])
    }

    unsafe extern "win64" fn mps_notimpl(_this: *mut MockPropStoreObj) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mps_set_value(
        _this: *mut MockPropStoreObj,
        key: *const PropertyKey,
        pv: *const u8,
    ) -> HRESULT {
        if key.is_null() || pv.is_null() {
            return E_POINTER;
        }
        let k = key.read_unaligned();
        let vt = pv.cast::<u16>().read_unaligned();
        if k.fmtid == PKEY_OWNER_SID.fmtid && k.pid == PKEY_OWNER_SID.pid && vt == VT_LPWSTR {
            let wstr = pv.add(8).cast::<LPCWSTR>().read_unaligned();
            if !wstr.is_null() {
                *lib_telem().owner_sid.lock().unwrap() = from_wide(wstr);
                return S_OK;
            }
        }
        E_INVALIDARG
    }

    unsafe fn new_mock_prop_store() -> *mut c_void {
        let vtbl = register_vtable_once(&MOCK_PSTORE_VTBL, || [
            mps_qi as *const () as usize,
            com_add_ref::<MockPropStore> as *const () as usize,
            com_release::<MockPropStore> as *const () as usize,
            mps_notimpl as *const () as usize,
            mps_notimpl as *const () as usize,
            mps_notimpl as *const () as usize,
            mps_set_value as *const () as usize, // 6 SetValue
            mps_notimpl as *const () as usize,
        ]);
        lib_telem().live.fetch_add(1, Ordering::SeqCst);
        ComObj::new(vtbl, MockPropStore) as *mut c_void
    }

    struct MockLibDesc;
    impl Drop for MockLibDesc {
        fn drop(&mut self) {
            lib_telem().live.fetch_sub(1, Ordering::SeqCst);
        }
    }
    type MockLibDescObj = ComObj<MockLibDesc>;
    static MOCK_LIB_VTBL: OnceLock<[usize; 19]> = OnceLock::new();

    unsafe extern "win64" fn mlib_qi(
        this: *mut MockLibDescObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(
            this,
            iid,
            out,
            &[IID_IPERSIST_STREAM, IID_ILIBRARY_DESCRIPTION],
        )
    }

    unsafe extern "win64" fn mlib_notimpl(_this: *mut MockLibDescObj) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mlib_load(_this: *mut MockLibDescObj, stream: *mut c_void) -> HRESULT {
        if stream.is_null() {
            return E_INVALIDARG;
        }
        lib_telem().loads.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "win64" fn mlib_get_pstore(
        _this: *mut MockLibDescObj,
        flags: u32,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if flags != GPS_OPENSLOWITEM_HANDLERONLY
            || riid.is_null()
            || riid.read_unaligned() != IID_IPROPERTY_STORE
            || out.is_null()
        {
            return E_INVALIDARG;
        }
        out.write_unaligned(new_mock_prop_store());
        S_OK
    }

    unsafe extern "win64" fn mlib_get_loc_count(
        _this: *mut MockLibDescObj,
        out: *mut u32,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(1);
        S_OK
    }

    unsafe extern "win64" fn mlib_get_loc(
        _this: *mut MockLibDescObj,
        idx: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if idx != 0 || out.is_null() {
            return E_INVALIDARG;
        }
        out.write_unaligned(new_mock_loc_desc());
        S_OK
    }

    unsafe extern "win64" fn mlib_commit(_this: *mut MockLibDescObj) -> HRESULT {
        lib_telem().commits.fetch_add(1, Ordering::SeqCst);
        if lib_telem().fail_commit.load(Ordering::SeqCst) {
            E_FAIL
        } else {
            S_OK
        }
    }

    struct MockLibFactory;
    type MockLibFactoryObj = ComObj<MockLibFactory>;
    static MOCK_LIB_FACTORY_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe extern "win64" fn mlf_qi(
        this: *mut MockLibFactoryObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ICLASS_FACTORY])
    }

    unsafe extern "win64" fn mlf_create(
        _this: *mut MockLibFactoryObj,
        outer: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !outer.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        let vtbl = register_vtable_once(&MOCK_LIB_VTBL, || {
            let mut slots = [mlib_notimpl as *const () as usize; 19];
            slots[0] = mlib_qi as *const () as usize;
            slots[1] = com_add_ref::<MockLibDesc> as *const () as usize;
            slots[2] = com_release::<MockLibDesc> as *const () as usize;
            slots[5] = mlib_load as *const () as usize;
            slots[12] = mlib_get_pstore as *const () as usize;
            slots[13] = mlib_get_loc_count as *const () as usize;
            slots[14] = mlib_get_loc as *const () as usize;
            slots[18] = mlib_commit as *const () as usize;
            slots
        });
        lib_telem().live.fetch_add(1, Ordering::SeqCst);
        let obj = ComObj::new(vtbl, MockLibDesc) as *mut c_void;
        let hr = com_call_qi(obj, iid, out);
        com_call_release(obj);
        hr
    }

    unsafe extern "win64" fn mlf_lock(_this: *mut MockLibFactoryObj, _lock: BOOL) -> HRESULT {
        S_OK
    }

    unsafe fn new_mock_lib_factory() -> *mut c_void {
        let vtbl = register_vtable_once(&MOCK_LIB_FACTORY_VTBL, || [
            mlf_qi as *const () as usize,
            com_add_ref::<MockLibFactory> as *const () as usize,
            com_release::<MockLibFactory> as *const () as usize,
            mlf_create as *const () as usize,
            mlf_lock as *const () as usize,
        ]);
        ComObj::new(vtbl, MockLibFactory) as *mut c_void
    }

    #[test]
    fn copy_default_libraries_from_group_policy_end_to_end_and_guards() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let mount = crate::path::tests::temp_mount(r"L:\");
            let policy_host = mount.root.join("policy");
            let dest_host = mount.root.join("dest_libs");
            std::fs::create_dir_all(&policy_host).unwrap();
            std::fs::create_dir_all(&dest_host).unwrap();

            let guard = GuardRegion::new();
            let hklm_pol = SavedRegValue::capture_and_clear(HKLM, POLICY_SUBKEY, POLICY_VALUE);
            let hkcu_pol = SavedRegValue::capture_and_clear(HKCU, POLICY_SUBKEY, POLICY_VALUE);
            let lib_redir = SavedRegValue::capture_and_clear(
                HKCU,
                USER_SHELL_FOLDERS_KEY,
                FOLDERID_LIBRARIES_STR,
            );

            let alpha_name = format!("lib137_{pid}_{seq}_a.library-ms");
            let utf16_name = format!("lib137_{pid}_{seq}_u.library-ms");
            let bad_name = format!("lib137_{pid}_{seq}_bad.library-ms");
            let stale_name = format!("lib137_{pid}_{seq}_stale.library-ms");
            let _cleanup = LibKeyCleanup(vec![
                alpha_name.clone(),
                utf16_name.clone(),
                bad_name.clone(),
                stale_name.clone(),
            ]);

            // 1. Policy disabled -> ERROR_FILE_NOT_FOUND; guard filter -> E_POINTER.
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(null()),
                HRESULT_FILE_NOT_FOUND
            );
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(guard.guard.cast::<u16>()),
                E_POINTER
            );

            // Wrong policy type (REG_DWORD) -> type mismatch error.
            hkcu_pol.set_raw(REG_DWORD, &1u32.to_le_bytes());
            assert!(CopyDefaultLibrariesFromGroupPolicy(null()) < 0);

            // Empty REG_SZ policy -> S_FALSE.
            lib_redir.set_sz(r"L:\dest_libs");
            hkcu_pol.set_sz("");
            assert_eq!(CopyDefaultLibrariesFromGroupPolicy(null()), S_FALSE);

            // 2. Point policy at L:\policy with genuine UTF-8 and UTF-16LE .library-ms files.
            hkcu_pol.set_sz(r"L:\policy");
            let sample_xml = concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n",
                "<libraryDescription xmlns=\"http://schemas.microsoft.com/windows/2009/library\">\r\n",
                "  <name>PolicyAlpha</name>\r\n",
                "  <version>1</version>\r\n",
                "</libraryDescription>\r\n"
            );
            std::fs::write(policy_host.join(&alpha_name), sample_xml.as_bytes()).unwrap();

            let mut utf16_bytes = vec![0xFFu8, 0xFEu8];
            let utf16_xml = concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n",
                "<libraryDescription xmlns=\"http://schemas.microsoft.com/windows/2009/library\">\r\n",
                "  <name>PolicyUtf16</name>\r\n",
                "  <ownerSID>S-1-5-OLD</ownerSID>\r\n",
                "</libraryDescription>\r\n"
            );
            for u in utf16_xml.encode_utf16() {
                utf16_bytes.extend_from_slice(&u.to_le_bytes());
            }
            std::fs::write(policy_host.join(&utf16_name), &utf16_bytes).unwrap();

            // Unaligned specific filter copies alpha and tags <ownerSID> with guest user SID.
            let alpha_w = to_wide_z(&alpha_name);
            let mut unaligned = vec![0x5Au8; alpha_w.len() * 2 + 2];
            std::ptr::copy_nonoverlapping(
                alpha_w.as_ptr().cast::<u8>(),
                unaligned.as_mut_ptr().add(1),
                alpha_w.len() * 2,
            );
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(unaligned.as_ptr().add(1).cast::<u16>()),
                S_OK
            );
            assert_eq!((unaligned[0], unaligned[1 + alpha_w.len() * 2]), (0x5A, 0x5A));
            assert_eq!(IsLibraryCreatedByPolicy(alpha_w.as_ptr()), TRUE);

            let expected_sid = get_current_user_sid_string().unwrap();
            let copied_alpha = std::fs::read_to_string(dest_host.join(&alpha_name)).unwrap();
            assert!(copied_alpha.contains(&format!("<ownerSID>{expected_sid}</ownerSID>")));

            // Second run for unchanged alpha -> S_FALSE (no copy needed).
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()),
                S_FALSE
            );

            // Wildcard NULL filter copies remaining UTF-16LE file (and skips unchanged alpha).
            assert_eq!(CopyDefaultLibrariesFromGroupPolicy(null()), S_OK);
            let copied_u16_raw = std::fs::read(dest_host.join(&utf16_name)).unwrap();
            assert!(copied_u16_raw.starts_with(&[0xFF, 0xFE]));
            let u16_units: Vec<u16> = copied_u16_raw[2..]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let copied_u16 = String::from_utf16(&u16_units).unwrap();
            assert!(copied_u16.contains(&format!("<ownerSID>{expected_sid}</ownerSID>")));
            assert!(!copied_u16.contains("S-1-5-OLD"));

            // Third wildcard run with nothing changed -> S_FALSE.
            assert_eq!(CopyDefaultLibrariesFromGroupPolicy(null()), S_FALSE);

            // Deleting destination file forces restore on next run -> S_OK.
            let dst_alpha_win = to_wide_z(&format!(r"L:\dest_libs\{alpha_name}"));
            assert_eq!(DeleteFileW(dst_alpha_win.as_ptr()), TRUE);
            assert_eq!(CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()), S_OK);
            assert!(dest_host.join(&alpha_name).exists());

            // Updating source mtime forces re-copy -> S_OK.
            let src_alpha_win = to_wide_z(&format!(r"L:\policy\{alpha_name}"));
            let h_src = CreateFileW(
                src_alpha_win.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h_src, INVALID_HANDLE_VALUE);
            let newer = FILETIME::from_u64(133_500_000_000_000_000);
            assert_eq!(SetFileTime(h_src, null(), null(), &newer), TRUE);
            assert_eq!(CloseHandle(h_src), TRUE);
            assert_eq!(CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()), S_OK);

            // Corrupt non-XML .library-ms fails cleanly, never creates dest file or registry entry.
            std::fs::write(policy_host.join(&bad_name), b"not-xml-library-payload").unwrap();
            let bad_w = to_wide_z(&bad_name);
            assert_eq!(CopyDefaultLibrariesFromGroupPolicy(bad_w.as_ptr()), E_FAIL);
            assert!(!dest_host.join(&bad_name).exists());
            assert_eq!(IsLibraryCreatedByPolicy(bad_w.as_ptr()), FALSE);
            let _ = std::fs::remove_file(policy_host.join(&bad_name));

            // Preservation on failure: updating existing valid library with corrupt XML
            // preserves previous valid destination content and leaves zero temp files.
            let preserved_alpha = std::fs::read(dest_host.join(&alpha_name)).unwrap();
            std::fs::write(policy_host.join(&alpha_name), b"corrupt-non-xml-update").unwrap();
            let h_src2 = CreateFileW(
                src_alpha_win.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h_src2, INVALID_HANDLE_VALUE);
            let newer2 = FILETIME::from_u64(133_510_000_000_000_000);
            assert_eq!(SetFileTime(h_src2, null(), null(), &newer2), TRUE);
            assert_eq!(CloseHandle(h_src2), TRUE);
            assert_eq!(CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()), E_FAIL);
            assert_eq!(std::fs::read(dest_host.join(&alpha_name)).unwrap(), preserved_alpha);
            assert!(std::fs::read_dir(&dest_host)
                .unwrap()
                .filter_map(|e| e.ok())
                .all(|e| !e.file_name().to_string_lossy().ends_with(".tmp")));

            // Restore valid XML on source for subsequent tests.
            std::fs::write(policy_host.join(&alpha_name), sample_xml.as_bytes()).unwrap();
            let h_src3 = CreateFileW(
                src_alpha_win.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h_src3, INVALID_HANDLE_VALUE);
            let newer3 = FILETIME::from_u64(133_520_000_000_000_000);
            assert_eq!(SetFileTime(h_src3, null(), null(), &newer3), TRUE);
            assert_eq!(CloseHandle(h_src3), TRUE);

            // Sharing-aware staging: exclusive reader on destination blocks overwrite
            // with ERROR_SHARING_VIOLATION and preserves existing destination content.
            let h_lock = CreateFileW(
                dst_alpha_win.as_ptr(),
                GENERIC_READ,
                0,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h_lock, INVALID_HANDLE_VALUE);
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()),
                hresult_from_win32(err::ERROR_SHARING_VIOLATION)
            );
            assert_eq!(CloseHandle(h_lock), TRUE);
            assert_eq!(std::fs::read(dest_host.join(&alpha_name)).unwrap(), preserved_alpha);

            // Read-only destination fails with ERROR_WRITE_PROTECT and preserves content.
            assert_eq!(
                SetFileAttributesW(dst_alpha_win.as_ptr(), FILE_ATTRIBUTE_READONLY),
                TRUE
            );
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()),
                hresult_from_win32(err::ERROR_WRITE_PROTECT)
            );
            assert_eq!(
                SetFileAttributesW(dst_alpha_win.as_ptr(), FILE_ATTRIBUTE_NORMAL),
                TRUE
            );
            assert_eq!(std::fs::read(dest_host.join(&alpha_name)).unwrap(), preserved_alpha);

            // Untrusted filters (empty, separators, traversal, ADS, %, DOS devices) rejected.
            for bad_flt in [
                "",
                "..",
                r"..\a.library-ms",
                r"sub\a.library-ms",
                "sub/a.library-ms",
                "a:ads.library-ms",
                "%TEMP%.library-ms",
                "CON.library-ms",
            ] {
                let w = to_wide_z(bad_flt);
                assert_eq!(
                    CopyDefaultLibrariesFromGroupPolicy(w.as_ptr()),
                    hresult_from_win32(err::ERROR_INVALID_NAME)
                );
            }

            // Untrusted policy directory paths (UNC, traversal, relative, %) rejected.
            for bad_dir in [
                r"\\server\share",
                r"L:\policy\..\escape",
                r"relative\policy",
                r"L:\%UNEXPANDED%",
            ] {
                hkcu_pol.set_sz(bad_dir);
                assert_eq!(
                    CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()),
                    hresult_from_win32(err::ERROR_INVALID_NAME)
                );
            }
            hkcu_pol.set_sz(r"L:\policy");

            // Symlinks (source file, destination file, policy dir, destination dir) rejected.
            let sym_src_name = format!("lib137_{pid}_{seq}_symsrc.library-ms");
            let sym_dst_name = format!("lib137_{pid}_{seq}_symdst.library-ms");
            let sym_target = mount.root.join("sym_target.txt");
            std::fs::write(&sym_target, b"SENTINEL_TARGET").unwrap();
            std::os::unix::fs::symlink(policy_host.join(&alpha_name), policy_host.join(&sym_src_name))
                .unwrap();
            let sym_src_w = to_wide_z(&sym_src_name);
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(sym_src_w.as_ptr()),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert!(!dest_host.join(&sym_src_name).exists());
            let _ = std::fs::remove_file(policy_host.join(&sym_src_name));

            std::fs::write(policy_host.join(&sym_dst_name), sample_xml.as_bytes()).unwrap();
            std::os::unix::fs::symlink(&sym_target, dest_host.join(&sym_dst_name)).unwrap();
            let sym_dst_w = to_wide_z(&sym_dst_name);
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(sym_dst_w.as_ptr()),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(std::fs::read(&sym_target).unwrap(), b"SENTINEL_TARGET");
            let _ = std::fs::remove_file(dest_host.join(&sym_dst_name));
            let _ = std::fs::remove_file(policy_host.join(&sym_dst_name));

            let sym_pol_dir = mount.root.join("pol_link");
            std::os::unix::fs::symlink(&policy_host, &sym_pol_dir).unwrap();
            hkcu_pol.set_sz(r"L:\pol_link");
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            hkcu_pol.set_sz(r"L:\policy");
            let _ = std::fs::remove_file(&sym_pol_dir);

            let sym_dst_dir = mount.root.join("dst_link");
            std::os::unix::fs::symlink(&dest_host, &sym_dst_dir).unwrap();
            lib_redir.set_sz(r"L:\dst_link");
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            lib_redir.set_sz(r"L:\dest_libs");
            let _ = std::fs::remove_file(&sym_dst_dir);

            // Overlong filter (> 259 WCHARs) -> STRSAFE_E_INSUFFICIENT_BUFFER.
            let long_filter = to_wide_z(&"x".repeat(255));
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(long_filter.as_ptr()),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );

            // 3. Deleted-library registry cleanup when FindFirstFileW finds no matches.
            let stale_sub = to_wide_z(&format!(r"{LIBRARIES_REG_PREFIX}\{stale_name}"));
            let mut h_stale: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    stale_sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_stale,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(h_stale), err::ERROR_SUCCESS);
            let stale_w = to_wide_z(&stale_name);
            assert_eq!(IsLibraryCreatedByPolicy(stale_w.as_ptr()), TRUE);

            let miss_filter = to_wide_z("no_such_match_137_*.library-ms");
            assert_eq!(
                CopyDefaultLibrariesFromGroupPolicy(miss_filter.as_ptr()),
                HRESULT_FILE_NOT_FOUND
            );
            assert_eq!(IsLibraryCreatedByPolicy(stale_w.as_ptr()), FALSE);
            assert_eq!(IsLibraryCreatedByPolicy(alpha_w.as_ptr()), TRUE);

            // 4. Registered CLSID_LibraryDescription COM override path (failure preserves dest,
            //    success installs atomically, zero COM object leaks and zero temp leftovers).
            let factory = new_mock_lib_factory();
            let mut cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    CLSID_LIBRARY_DESCRIPTION.to_bytes().as_ptr(),
                    factory,
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie,
                ),
                S_OK
            );
            lib_telem().fail_commit.store(true, Ordering::SeqCst);
            assert_eq!(CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()), E_FAIL);
            assert_eq!(std::fs::read(dest_host.join(&alpha_name)).unwrap(), preserved_alpha);
            assert_eq!(lib_telem().live.load(Ordering::SeqCst), 0);
            assert!(std::fs::read_dir(&dest_host)
                .unwrap()
                .filter_map(|e| e.ok())
                .all(|e| !e.file_name().to_string_lossy().ends_with(".tmp")));

            lib_telem().fail_commit.store(false, Ordering::SeqCst);
            let _ = DeleteFileW(dst_alpha_win.as_ptr());
            let loads_before = lib_telem().loads.load(Ordering::SeqCst);
            let resolves_before = lib_telem().resolves.load(Ordering::SeqCst);
            let commits_before = lib_telem().commits.load(Ordering::SeqCst);
            assert_eq!(CopyDefaultLibrariesFromGroupPolicy(alpha_w.as_ptr()), S_OK);
            assert_eq!(lib_telem().loads.load(Ordering::SeqCst), loads_before + 1);
            assert_eq!(
                lib_telem().resolves.load(Ordering::SeqCst),
                resolves_before + 1
            );
            assert_eq!(
                lib_telem().commits.load(Ordering::SeqCst),
                commits_before + 1
            );
            assert_eq!(*lib_telem().owner_sid.lock().unwrap(), expected_sid);
            assert_eq!(lib_telem().live.load(Ordering::SeqCst), 0);
            assert_eq!(CoRevokeClassObject(cookie), S_OK);
            com_call_release(factory);

            drop(lib_redir);
            drop(hkcu_pol);
            drop(hklm_pol);
        }
    }

    #[test]
    fn determine_folder_destination_parent_appid_routes_reentry_and_guards() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let guard = GuardRegion::new();
            let live = AtomicU32::new(0);

            // 1. Null / guard-page out-params and invalid COM objects return E_POINTER safely.
            let mut out_id: LPWSTR = 0x1234usize as LPWSTR;
            let mut out_item: *mut c_void = 0x5678usize as *mut c_void;
            let mut is_exp: BOOL = TRUE;

            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    guard.guard.cast::<LPWSTR>(),
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    null_mut(),
                    guard.guard.cast::<c_void>(),
                    &mut out_item,
                    &mut out_id,
                    &mut is_exp,
                ),
                E_POINTER
            );
            assert!(out_id.is_null() && out_item.is_null() && is_exp == FALSE);

            // 2. Real built-in SHCreateItemFromParsingName filesystem folder -> Explorer fallback.
            let mount = crate::path::tests::temp_mount(r"M:\");
            let folder_host = mount.root.join("FolderA");
            std::fs::create_dir_all(&folder_host).unwrap();
            let folder_win = to_wide_z(r"M:\FolderA");
            let mut fs_item: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(
                    folder_win.as_ptr(),
                    null_mut(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut fs_item,
                ),
                S_OK
            );
            assert!(!fs_item.is_null());

            // Nullable app_resolver & out_app_item work with unaligned out_app_id / out_is_explorer.
            let mut unaligned = [0xAAu8; 32];
            let p_id = unaligned.as_mut_ptr().add(1).cast::<LPWSTR>();
            let p_exp = unaligned.as_mut_ptr().add(11).cast::<BOOL>();
            assert_eq!(
                DetermineFolderDestinationParentAppID(null_mut(), fs_item, null_mut(), p_id, p_exp),
                S_OK
            );
            let got_id = p_id.read_unaligned();
            assert!(!got_id.is_null());
            assert_eq!(from_wide(got_id), EXPLORER_APP_ID);
            assert_eq!(p_exp.read_unaligned(), TRUE);
            CoTaskMemFree(got_id.cast());

            // With live IApplicationResolver + callback reentry into DetermineFolderDestinationParentAppID.
            let resolver_ok = new_mock_app_resolver(S_OK, fs_item);
            let mut app_item: *mut c_void = null_mut();
            out_id = null_mut();
            is_exp = FALSE;
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    resolver_ok,
                    fs_item,
                    &mut app_item,
                    &mut out_id,
                    &mut is_exp,
                ),
                S_OK
            );
            assert_eq!(from_wide(out_id), EXPLORER_APP_ID);
            assert_eq!(is_exp, TRUE);
            assert!(!app_item.is_null());
            let r_inner = ComObj::inner(resolver_ok.cast::<MockAppResolverObj>());
            assert_eq!(r_inner.slot8_calls.load(Ordering::SeqCst), 1);
            assert_eq!(*r_inner.last_slot8_appid.lock().unwrap(), EXPLORER_APP_ID);
            assert!(r_inner.reenter_ok.load(Ordering::SeqCst));
            CoTaskMemFree(out_id.cast());
            com_call_release(app_item);

            // 3. Direct PKEY_AppUserModel_ID on non-filesystem item -> 0x80040F04.
            let direct_item = new_mock_shell_item(MockShellItem {
                attribs: 0,
                direct_string: Some("Contoso.DirectApp".into()),
                prop_app_id: None,
                raw_prop: None,
                parent: AtomicUsize::new(0),
                owns_parent: false,
                fail_qi_item2: false,
                fail_attrs: None,
                live_counter: &live,
            });
            out_id = 0x1usize as LPWSTR;
            is_exp = TRUE;
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    resolver_ok,
                    direct_item,
                    null_mut(),
                    &mut out_id,
                    &mut is_exp,
                ),
                DESTS_E_DIRECT_APPID
            );
            assert!(out_id.is_null() && is_exp == FALSE);
            com_call_release(direct_item);

            // 4. Ancestor chain walk (child -> mid -> app_root) -> parent AppID + resolver slot 14.
            let app_root = new_mock_shell_item(MockShellItem {
                attribs: 0,
                direct_string: None,
                prop_app_id: Some("Contoso.ParentApp".into()),
                raw_prop: None,
                parent: AtomicUsize::new(0),
                owns_parent: false,
                fail_qi_item2: false,
                fail_attrs: None,
                live_counter: &live,
            });
            let mid = new_mock_shell_item(MockShellItem {
                attribs: 0,
                direct_string: None,
                prop_app_id: None,
                raw_prop: None,
                parent: AtomicUsize::new(app_root as usize),
                owns_parent: true,
                fail_qi_item2: false,
                fail_attrs: None,
                live_counter: &live,
            });
            let child = new_mock_shell_item(MockShellItem {
                attribs: 0,
                direct_string: None,
                prop_app_id: None,
                raw_prop: None,
                parent: AtomicUsize::new(mid as usize),
                owns_parent: true,
                fail_qi_item2: false,
                fail_attrs: None,
                live_counter: &live,
            });
            app_item = null_mut();
            out_id = null_mut();
            is_exp = TRUE;
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    resolver_ok,
                    child,
                    &mut app_item,
                    &mut out_id,
                    &mut is_exp,
                ),
                S_OK
            );
            assert_eq!(from_wide(out_id), "Contoso.ParentApp");
            assert_eq!(is_exp, FALSE);
            assert_eq!(app_item, app_root);
            assert_eq!(r_inner.slot14_calls.load(Ordering::SeqCst), 1);
            CoTaskMemFree(out_id.cast());
            com_call_release(app_item);

            // Resolver slot 14 failure propagates error and cleans out-params.
            let resolver_fail = new_mock_app_resolver(E_FAIL, null_mut());
            out_id = 0x1usize as LPWSTR;
            app_item = 0x1usize as *mut c_void;
            is_exp = TRUE;
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    resolver_fail,
                    child,
                    &mut app_item,
                    &mut out_id,
                    &mut is_exp,
                ),
                E_FAIL
            );
            assert!(out_id.is_null() && app_item.is_null() && is_exp == FALSE);
            com_call_release(child);

            // 5. Non-filesystem item without any ancestor AppID -> Explorer fallback.
            let orphan = new_mock_shell_item(MockShellItem {
                attribs: 0,
                direct_string: None,
                prop_app_id: None,
                raw_prop: None,
                parent: AtomicUsize::new(0),
                owns_parent: false,
                fail_qi_item2: false,
                fail_attrs: None,
                live_counter: &live,
            });
            out_id = null_mut();
            is_exp = FALSE;
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    null_mut(),
                    orphan,
                    null_mut(),
                    &mut out_id,
                    &mut is_exp,
                ),
                S_OK
            );
            assert_eq!(from_wide(out_id), EXPLORER_APP_ID);
            assert_eq!(is_exp, TRUE);
            CoTaskMemFree(out_id.cast());

            // Resolver slot 8 failure propagates cleanly.
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    resolver_fail,
                    orphan,
                    &mut app_item,
                    &mut out_id,
                    &mut is_exp,
                ),
                E_FAIL
            );
            assert!(out_id.is_null() && app_item.is_null() && is_exp == FALSE);

            // 5b. Output aliasing & COM header aliasing rejected before writes.
            let mut alias_buf = [0x5Au8; 16];
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    resolver_ok,
                    orphan,
                    alias_buf.as_mut_ptr().cast::<*mut c_void>(),
                    alias_buf.as_mut_ptr().cast::<LPWSTR>(),
                    null_mut(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    null_mut(),
                    orphan,
                    null_mut(),
                    alias_buf.as_mut_ptr().cast::<LPWSTR>(),
                    alias_buf.as_mut_ptr().add(4).cast::<BOOL>(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    resolver_ok,
                    orphan,
                    alias_buf.as_mut_ptr().cast::<*mut c_void>(),
                    &mut out_id,
                    alias_buf.as_mut_ptr().cast::<BOOL>(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    null_mut(),
                    orphan,
                    null_mut(),
                    orphan.cast::<LPWSTR>(),
                    null_mut(),
                ),
                E_INVALIDARG
            );
            assert_eq!(alias_buf, [0x5Au8; 16]);

            // 5c. Malformed PROPVARIANT payloads rejected without crashing or leaking.
            for (vt, raw_val, expected_hr) in [
                (VT_LPWSTR, guard.guard as u64, E_POINTER),
                (VT_LPWSTR, 0u64, E_INVALIDARG),
                (VT_UNKNOWN, guard.guard as u64, E_INVALIDARG),
            ] {
                let bad_prop_item = new_mock_shell_item(MockShellItem {
                    attribs: 0,
                    direct_string: None,
                    prop_app_id: None,
                    raw_prop: Some((vt, raw_val)),
                    parent: AtomicUsize::new(0),
                    owns_parent: false,
                    fail_qi_item2: false,
                    fail_attrs: None,
                    live_counter: &live,
                });
                out_id = 0x1usize as LPWSTR;
                is_exp = TRUE;
                assert_eq!(
                    DetermineFolderDestinationParentAppID(
                        null_mut(),
                        bad_prop_item,
                        null_mut(),
                        &mut out_id,
                        &mut is_exp,
                    ),
                    expected_hr
                );
                assert!(out_id.is_null() && is_exp == FALSE);
                com_call_release(bad_prop_item);
            }
            let empty_prop_item = new_mock_shell_item(MockShellItem {
                attribs: 0,
                direct_string: None,
                prop_app_id: Some(String::new()),
                raw_prop: None,
                parent: AtomicUsize::new(0),
                owns_parent: false,
                fail_qi_item2: false,
                fail_attrs: None,
                live_counter: &live,
            });
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    null_mut(),
                    empty_prop_item,
                    null_mut(),
                    &mut out_id,
                    &mut is_exp,
                ),
                E_INVALIDARG
            );
            com_call_release(empty_prop_item);

            // 5d. Bogus COM output on failing/succeeding resolver & post-callback page revocation.
            let res_bogus_fail = new_mock_app_resolver_ex(
                E_FAIL,
                null_mut(),
                guard.guard.cast(),
                null_mut(),
                &live,
            );
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    res_bogus_fail,
                    orphan,
                    &mut app_item,
                    &mut out_id,
                    &mut is_exp,
                ),
                E_FAIL
            );
            com_call_release(res_bogus_fail);

            let res_bogus_ok = new_mock_app_resolver_ex(
                S_OK,
                null_mut(),
                guard.guard.cast(),
                null_mut(),
                &live,
            );
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    res_bogus_ok,
                    orphan,
                    &mut app_item,
                    &mut out_id,
                    &mut is_exp,
                ),
                E_POINTER
            );
            com_call_release(res_bogus_ok);

            let rev_page = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!rev_page.is_null());
            let res_revoke = new_mock_app_resolver_ex(S_OK, null_mut(), null_mut(), rev_page, &live);
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    res_revoke,
                    orphan,
                    &mut app_item,
                    &mut out_id,
                    rev_page.cast::<BOOL>(),
                ),
                E_POINTER
            );
            assert!(out_id.is_null() && app_item.is_null());
            assert_eq!(VirtualFree(rev_page, 0, MEM_RELEASE), TRUE);
            com_call_release(res_revoke);
            com_call_release(orphan);

            // 6. Cyclic parent chain (cycle_a -> cycle_b -> cycle_a) terminates boundedly.
            let cycle_a = new_mock_shell_item(MockShellItem {
                attribs: 0,
                direct_string: None,
                prop_app_id: None,
                raw_prop: None,
                parent: AtomicUsize::new(0),
                owns_parent: false,
                fail_qi_item2: false,
                fail_attrs: None,
                live_counter: &live,
            });
            let cycle_b = new_mock_shell_item(MockShellItem {
                attribs: 0,
                direct_string: None,
                prop_app_id: None,
                raw_prop: None,
                parent: AtomicUsize::new(cycle_a as usize),
                owns_parent: false,
                fail_qi_item2: false,
                fail_attrs: None,
                live_counter: &live,
            });
            ComObj::inner(cycle_a.cast::<MockShellItemObj>())
                .parent
                .store(cycle_b as usize, Ordering::SeqCst);
            out_id = null_mut();
            is_exp = FALSE;
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    null_mut(),
                    cycle_a,
                    null_mut(),
                    &mut out_id,
                    &mut is_exp,
                ),
                S_OK
            );
            assert_eq!(from_wide(out_id), EXPLORER_APP_ID);
            assert_eq!(is_exp, TRUE);
            CoTaskMemFree(out_id.cast());
            ComObj::inner(cycle_a.cast::<MockShellItemObj>())
                .parent
                .store(0, Ordering::SeqCst);
            com_call_release(cycle_b);
            com_call_release(cycle_a);

            // 7. QI(IID_IShellItem2) failure and GetAttributes failure propagate cleanly.
            let no_item2 = new_mock_shell_item(MockShellItem {
                attribs: 0,
                direct_string: None,
                prop_app_id: None,
                raw_prop: None,
                parent: AtomicUsize::new(0),
                owns_parent: false,
                fail_qi_item2: true,
                fail_attrs: None,
                live_counter: &live,
            });
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    null_mut(),
                    no_item2,
                    null_mut(),
                    &mut out_id,
                    null_mut(),
                ),
                E_NOINTERFACE
            );
            com_call_release(no_item2);

            let bad_attr = new_mock_shell_item(MockShellItem {
                attribs: 0,
                direct_string: None,
                prop_app_id: None,
                raw_prop: None,
                parent: AtomicUsize::new(0),
                owns_parent: false,
                fail_qi_item2: false,
                fail_attrs: Some(E_INVALIDARG),
                live_counter: &live,
            });
            assert_eq!(
                DetermineFolderDestinationParentAppID(
                    null_mut(),
                    bad_attr,
                    null_mut(),
                    &mut out_id,
                    null_mut(),
                ),
                E_INVALIDARG
            );
            com_call_release(bad_attr);

            com_call_release(resolver_fail);
            com_call_release(resolver_ok);
            com_call_release(fs_item);
            assert_eq!(live.load(Ordering::SeqCst), 0);
        }
    }
}
