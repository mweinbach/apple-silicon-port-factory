//! Verified `windows.storage.dll` storage-item and shell-item helpers:
//! - `CreateStorageItemFromPath_FullTrustCaller` (named + Wine ordinal `#5`, Win11 `#10`)
//! - `STORAGE_CreateStorageItemFromPath_FullTrustCaller` (Win11 `#542`, same entry point)
//! - `CreateStorageItemFromPath_PartialTrustCaller` (Win11 `#162`, RVA `0x195ee0`, Wine named)
//! - `STORAGE_CreateStorageItemFromPath_PartialTrustCaller` (Win11 `#544`, RVA `0x51ea30` -> `0x195ee0`, Wine named)
//! - `STORAGE_GetShellItemFromStorageItem` (Win11 `#551`) and `#923` (`GetShellItemFromStorageItem`)
//! - `STORAGE_SHGetDesktopFolderWorker` (Win11 `#568`, tail-calls `SHGetDesktopFolder`)
//! - `SHCreateItemWithParentAndChildId` (Win11 `#419`)
//! - `SHCreateShellItemArrayWithFolderParent` (Win11 `#427`)
//!
//! ABI and semantics verified independently against Microsoft public PDB symbols,
//! x64 `windows.storage.dll` disassembly (`llvm-objdump -p/-s/-d`), Windows SDK
//! `shobjidl_core.h` / `windows.storage.h`, and `crate::misc::shell32`.

use super::{sf_add_ref, sf_qi, sf_release, IID_IStorageItem, StorageFolderObj};
use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable_once, write_null_out, Guid,
};
use crate::misc::combase::{hstring_to_rust, WindowsDeleteString};
use crate::misc::shell32;
use crate::strings;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HANDLE, HRESULT, LPCWSTR,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

/// Internal WinRT cross-process shell-item bridge interface queried by
/// `GetShellItemFromStorageItem` (`#923`) at `.rdata` `0x1806c2710`.
/// Vtable layout: `IUnknown` (slots 0..2), `GetShellItem(REFIID, void**)` (slot 3).
pub(crate) const IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS: Guid =
    guid("d75c13bb-3883-4bd2-9b7a-334ff6d83066");

/// `STORAGEITEM_CREATION_FLAGS` bit `0x20` (`0x1800b00c4` -> `0x1800b0f70`):
/// parse path with a simple `FILE_ATTRIBUTE_NORMAL` bind context without requiring
/// the file to exist on disk.
const SCF_USE_SIMPLE_PARSE: u32 = 0x20;

const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HRESULT_ERROR_PATH_NOT_FOUND: HRESULT = 0x8007_0003u32 as i32;
const HRESULT_E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const HRESULT_E_HANDLE: HRESULT = 0x8007_0006u32 as i32;
const HRESULT_RPC_E_CALL_COMPLETE: HRESULT = 0x8001_0117u32 as i32;

/// `ICallingProcessInfo` queried via `CoGetCallContext` in
/// `CallerIdentity::GetCallingProcessHandle` (`0x1800f527c`, `.rdata` `0x1806b70e0`).
/// Vtable layout: `IUnknown` (slots 0..2), `OpenCallerProcessHandle(DWORD, HANDLE*)` (slot 3).
const IID_ICALLING_PROCESS_INFO: Guid = guid("68c6a1b9-de39-42c3-8d28-bf40a5126541");

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_TYPE_CLASS: u32 = 8;
const TOKEN_IMPERSONATION_LEVEL_CLASS: u32 = 9;
const TOKEN_INTEGRITY_LEVEL_CLASS: u32 = 25;
const TOKEN_IS_APP_CONTAINER_CLASS: u32 = 29;
const TOKEN_IS_RESTRICTED_CLASS: u32 = 40;
const TOKEN_IMPERSONATION: u32 = 2;
const SECURITY_IMPERSONATION: u32 = 2;
const SECURITY_MANDATORY_LOW_RID: u32 = 0x1000;
const SECURITY_MANDATORY_MEDIUM_RID: u32 = 0x2000;
const SECURITY_MANDATORY_HIGH_RID: u32 = 0x3000;
const SECURITY_MANDATORY_SYSTEM_RID: u32 = 0x4000;
const SECURITY_MANDATORY_PROTECTED_PROCESS_RID: u32 = 0x5000;
const ERROR_NO_TOKEN: u32 = 1008;
const ERROR_BAD_IMPERSONATION_LEVEL: u32 = 1346;

pub(super) unsafe fn readable_iface(ptr: *mut c_void, slots: usize) -> bool {
    if ptr.is_null() {
        return false;
    }
    let base = ptr.cast::<*const usize>();
    if !shell32::accessible(base, 1, false) {
        return false;
    }
    let vtbl = base.read_unaligned();
    !vtbl.is_null() && shell32::accessible(vtbl, slots, false)
}

fn is_drive_rooted(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// Validate and normalize a guest-local Windows filesystem path.
/// Rejects empty, relative, UNC/network, and wildcard/invalid-character paths.
pub(super) fn parse_local_storage_path(raw: &str) -> Result<String, HRESULT> {
    if raw.is_empty() {
        return Err(E_INVALIDARG);
    }
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if is_drive_rooted(rest) {
            rest
        } else {
            return Err(E_INVALIDARG);
        }
    } else if raw.starts_with(r"\\") || raw.starts_with("//") {
        // Refuse UNC / network shares (guest-local storage only).
        return Err(E_INVALIDARG);
    } else {
        raw
    };
    if !is_drive_rooted(stripped) {
        return Err(E_INVALIDARG);
    }
    for ch in stripped[2..].chars() {
        if (ch as u32) < 0x20 || matches!(ch, '*' | '?' | '"' | '<' | '>' | '|' | ':') {
            return Err(E_INVALIDARG);
        }
    }
    let mut norm = crate::path::normalize(stripped);
    while norm.len() > 3 && norm.ends_with('\\') {
        norm.pop();
    }
    if !is_drive_rooted(&norm) {
        return Err(E_INVALIDARG);
    }
    Ok(norm)
}

unsafe fn create_shell_item_for_path(
    win_path: &str,
    simple: bool,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let wide = strings::to_wide_z(win_path);
    let iid_bytes = iid.to_bytes();
    let mut item: *mut c_void = null_mut();
    let hr = if simple {
        let pidl = shell32::SHSimpleIDListFromPath(wide.as_ptr());
        if pidl.is_null() {
            return E_FAIL;
        }
        let hr = shell32::SHCreateItemFromIDList(pidl, iid_bytes.as_ptr(), &mut item);
        shell32::ILFree(pidl);
        hr
    } else {
        shell32::SHCreateItemFromParsingName(
            wide.as_ptr(),
            null_mut(),
            iid_bytes.as_ptr(),
            &mut item,
        )
    };
    if hr >= 0 {
        ppv.write_unaligned(item);
    }
    hr
}

// ---------------------------------------------------------------------------
// Path-backed StorageFile / StorageFolder with internal ShellItem bridge
// ---------------------------------------------------------------------------

static PSI_INTERNAL_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe fn psi_from_internal(p: *mut c_void) -> *mut StorageFolderObj {
    (p as *mut u8).sub(std::mem::offset_of!(StorageFolderObj, vtbl_internal))
        as *mut StorageFolderObj
}

unsafe extern "win64" fn psi_internal_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    sf_qi(psi_from_internal(p), r, o)
}

unsafe extern "win64" fn psi_internal_add_ref(p: *mut c_void) -> u32 {
    sf_add_ref(psi_from_internal(p))
}

unsafe extern "win64" fn psi_internal_release(p: *mut c_void) -> u32 {
    sf_release(psi_from_internal(p))
}

unsafe extern "win64" fn psi_internal_get_shell_item(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let obj = psi_from_internal(p);
    create_shell_item_for_path(&(*obj).win_path, (*obj).simple, &iid, ppv)
}

pub(super) fn psi_internal_vtbl() -> *const usize {
    register_vtable_once(&PSI_INTERNAL_VTBL, || {
        [
            psi_internal_qi as *const () as usize,
            psi_internal_add_ref as *const () as usize,
            psi_internal_release as *const () as usize,
            psi_internal_get_shell_item as *const () as usize,
        ]
    })
}

/// `windows.storage.dll!CreateStorageItemFromPath_FullTrustCaller` (Wine ordinal `#5`, Win11 `#10`).
///
/// Verified signature (`storage1.map` RVA `0x373bc0`):
/// `HRESULT CreateStorageItemFromPath_FullTrustCaller(PCWSTR path, STORAGEITEM_CREATION_FLAGS flags, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CreateStorageItemFromPath_FullTrustCaller(
    path: LPCWSTR,
    creation_flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if path.is_null() || !shell32::accessible(path, 1, false) {
        return E_INVALIDARG;
    }
    if creation_flags & !SCF_USE_SIMPLE_PARSE != 0 {
        return E_NOTIMPL;
    }
    let Ok(raw) = crate::kernel32::memory::read_terminated_text(path as usize, true, 32768) else {
        return E_INVALIDARG;
    };
    let win_path = match parse_local_storage_path(&raw) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return HRESULT_ERROR_PATH_NOT_FOUND;
    };
    let (is_file, simple) = match std::fs::metadata(&host_path) {
        Ok(meta) => (!meta.is_dir(), false),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && (creation_flags & SCF_USE_SIMPLE_PARSE) != 0 =>
        {
            (true, true)
        }
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                let parent_missing = host_path.parent().is_some_and(|p| !p.exists());
                return if parent_missing {
                    HRESULT_ERROR_PATH_NOT_FOUND
                } else {
                    HRESULT_ERROR_FILE_NOT_FOUND
                };
            }
            return E_FAIL;
        }
    };
    let obj = super::storage_object(win_path, is_file, simple, psi_internal_vtbl());
    let hr = sf_qi(obj, &iid, ppv);
    sf_release(obj);
    hr
}

/// `windows.storage.dll!STORAGE_CreateStorageItemFromPath_FullTrustCaller` (Win11 `#542`).
/// Shares RVA `0x373bc0` with `CreateStorageItemFromPath_FullTrustCaller`.
pub unsafe extern "win64" fn STORAGE_CreateStorageItemFromPath_FullTrustCaller(
    path: LPCWSTR,
    creation_flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CreateStorageItemFromPath_FullTrustCaller(path, creation_flags, riid, ppv)
}

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        crate::types::S_OK
    } else if (code as i32) < 0 {
        code as i32
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as i32
    }
}

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // Retail `0x1800e924c` (`lea rax, [rdx - 1]; cmp rax, -3; jbe CloseHandle`):
        // close real handles, never NULL or pseudo-handle `-1` (`CURRENT_PROCESS`).
        let h = self.0;
        if !h.is_null() && h != crate::handles::CURRENT_PROCESS {
            unsafe {
                let _ = crate::kernel32::threads::CloseHandle(h);
            }
        }
    }
}

unsafe fn query_token_u32(token: HANDLE, class: u32) -> Result<u32, HRESULT> {
    let mut val: u32 = 0;
    let mut ret_len: u32 = 0;
    if crate::advapi32::GetTokenInformation(
        token,
        class,
        (&mut val as *mut u32).cast(),
        4,
        &mut ret_len,
    ) == crate::types::FALSE
    {
        let err = crate::teb::last_error();
        return Err(if err != 0 {
            hresult_from_win32(err)
        } else {
            E_FAIL
        });
    }
    Ok(val)
}

/// Query `TokenIntegrityLevel` (25) and map the mandatory label RID to the retail
/// `windows.storage.dll` integrity bucket (`0x18002bb44` -> `0x18002bc04`):
/// `0` = Untrusted (`< 0x1000`), `1` = Low (`0x1000..0x1fff`),
/// `2` = Medium (`0x2000..0x2fff`), `3` = High (`0x3000..0x3fff`),
/// `4` = System (`0x4000..0x4fff`), `5` = Protected (`>= 0x5000`).
unsafe fn token_integrity_bucket(token: HANDLE) -> Result<u32, HRESULT> {
    let mut needed: u32 = 0;
    let ok = crate::advapi32::GetTokenInformation(
        token,
        TOKEN_INTEGRITY_LEVEL_CLASS,
        null_mut(),
        0,
        &mut needed,
    );
    if ok != crate::types::FALSE || needed < 28 {
        let err = crate::teb::last_error();
        if err != crate::types::err::ERROR_INSUFFICIENT_BUFFER || needed < 28 {
            return Err(if err != 0 {
                hresult_from_win32(err)
            } else {
                E_FAIL
            });
        }
    }
    let mut buf = vec![0u8; needed as usize];
    let mut returned: u32 = 0;
    if crate::advapi32::GetTokenInformation(
        token,
        TOKEN_INTEGRITY_LEVEL_CLASS,
        buf.as_mut_ptr(),
        needed,
        &mut returned,
    ) == crate::types::FALSE
    {
        let err = crate::teb::last_error();
        return Err(if err != 0 {
            hresult_from_win32(err)
        } else {
            E_FAIL
        });
    }
    if (returned as usize) < 28 || buf.len() < 16 {
        return Err(E_FAIL);
    }
    let sid_ptr = buf.as_ptr().cast::<*const u8>().read_unaligned();
    let base = buf.as_ptr() as usize;
    let end = base + buf.len();
    let sid_addr = sid_ptr as usize;
    if sid_ptr.is_null() || sid_addr < base || sid_addr.saturating_add(12) > end {
        return Err(E_FAIL);
    }
    let sid = &buf[sid_addr - base..];
    let rev = sid[0];
    let sub_count = sid[1] as usize;
    if rev != 1
        || sub_count == 0
        || sid.len() < 8 + sub_count * 4
        || sid[2..8] != [0, 0, 0, 0, 0, 16]
    {
        return Err(HRESULT_E_ACCESSDENIED);
    }
    let rid_off = 8 + (sub_count - 1) * 4;
    let rid = u32::from_le_bytes([
        sid[rid_off],
        sid[rid_off + 1],
        sid[rid_off + 2],
        sid[rid_off + 3],
    ]);
    let level = if rid < SECURITY_MANDATORY_LOW_RID {
        0
    } else if rid < SECURITY_MANDATORY_MEDIUM_RID {
        1
    } else if rid < SECURITY_MANDATORY_HIGH_RID {
        2
    } else if rid < SECURITY_MANDATORY_SYSTEM_RID {
        3
    } else if rid < SECURITY_MANDATORY_PROTECTED_PROCESS_RID {
        4
    } else {
        5
    };
    Ok(level)
}

/// Open the caller's effective token: thread impersonation token first, falling back
/// on `ERROR_NO_TOKEN` (`0x3f0`) to the process token
/// (retail `0x1801949da..0x180194a8f` and `0x18002acfc..0x18002ad85`).
unsafe fn open_effective_token(process: HANDLE) -> Result<OwnedHandle, HRESULT> {
    let mut tok: HANDLE = null_mut();
    if crate::advapi32::OpenThreadToken(
        crate::handles::CURRENT_THREAD,
        TOKEN_QUERY,
        crate::types::TRUE,
        &mut tok,
    ) != crate::types::FALSE
    {
        return Ok(OwnedHandle(tok));
    }
    let err = crate::teb::last_error();
    if err != ERROR_NO_TOKEN {
        return Err(if err != 0 {
            hresult_from_win32(err)
        } else {
            E_FAIL
        });
    }
    if crate::advapi32::OpenProcessToken(process, TOKEN_QUERY, &mut tok) == crate::types::FALSE {
        let perr = crate::teb::last_error();
        return Err(if perr != 0 {
            hresult_from_win32(perr)
        } else {
            E_FAIL
        });
    }
    Ok(OwnedHandle(tok))
}

/// Verify token eligibility for the non-AppContainer brokered local-storage path:
/// - `TokenIsAppContainer` (`0x1d`) must be 0 (`0x1801948f4..0x18019493b`; AppContainer
///   callers require UWP package/capability brokering which is unsupported here).
/// - Impersonation tokens must be at least `SecurityImpersonation` (2) (`0x18002a86c..0x18002a88e`).
/// - `TokenIntegrityLevel` (`0x19`) must be at least Medium (`0x2000`, bucket `>= 2`),
///   matching `CCapturedCallerContext` (`0x18002b888..0x18002b924`, `0x18013c0d4..0x18013c106`).
/// - `TokenIsRestricted` (`40`) must be 0 (restricting-SID tokens require NTFS DACL intersection).
unsafe fn verify_partial_trust_token(token: HANDLE) -> Result<(), HRESULT> {
    if query_token_u32(token, TOKEN_IS_APP_CONTAINER_CLASS)? != 0 {
        return Err(HRESULT_E_ACCESSDENIED);
    }
    if query_token_u32(token, TOKEN_TYPE_CLASS)? == TOKEN_IMPERSONATION {
        let imp_level = query_token_u32(token, TOKEN_IMPERSONATION_LEVEL_CLASS)?;
        if imp_level < SECURITY_IMPERSONATION {
            return Err(hresult_from_win32(ERROR_BAD_IMPERSONATION_LEVEL));
        }
    }
    if token_integrity_bucket(token)? < 2 {
        return Err(HRESULT_E_ACCESSDENIED);
    }
    if query_token_u32(token, TOKEN_IS_RESTRICTED_CLASS)? != 0 {
        return Err(HRESULT_E_ACCESSDENIED);
    }
    Ok(())
}

/// Resolve the calling process handle via `CoGetCallContext(IID_ICallingProcessInfo)`
/// (`0x1800f5258` -> `0x1800f527c`). Falls back to `CURRENT_PROCESS` on
/// `RPC_E_CALL_COMPLETE` (`0x1800f5349..0x1800f535d`). Returns `(handle, invoked_callback)`.
unsafe fn resolve_caller_process_handle() -> Result<(OwnedHandle, bool), HRESULT> {
    use crate::misc::combase::interface::method;
    let mut info: *mut c_void = null_mut();
    let hr = crate::misc::combase::CoGetCallContext(&IID_ICALLING_PROCESS_INFO, &mut info);
    if hr == HRESULT_RPC_E_CALL_COMPLETE {
        return Ok((OwnedHandle(crate::handles::CURRENT_PROCESS), false));
    }
    if hr < 0 {
        return Err(hr);
    }
    method(info, 2)?;
    let mut caller_proc: HANDLE = null_mut();
    let hr_open = match method(info, 3) {
        Ok(open) => crate::call_guest8(
            open,
            info as u64,
            PROCESS_QUERY_LIMITED_INFORMATION as u64,
            &mut caller_proc as *mut HANDLE as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT,
        Err(hr) => hr,
    };
    // The open callback can change the vtable, including Release.
    let release = method(info, 2)?;
    crate::call_guest8(release, info as u64, 0, 0, 0, 0, 0, 0, 0);
    if hr_open < 0 {
        return Err(hr_open);
    }
    // Never adopt a random guest handle (e.g. an event) and close it on error.
    if !crate::kernel32::process::is_self(caller_proc) {
        return Err(HRESULT_E_HANDLE);
    }
    Ok((OwnedHandle(caller_proc), true))
}

fn is_reserved_dos_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validate a canonical local `C:` filesystem path for `PartialTrustCaller`.
///
/// Matches WinRT path trimming (`0x180028834..0x1800288dc`: `PathIsRootW` + trimming a
/// single trailing backslash on non-root paths) while strictly rejecting relative,
/// UNC, `\\?\`/`\\.\`, forward-slash, traversal (`.`/`..`), duplicate-separator,
/// reserved-device, ADS, and non-`C:`/removable paths.
fn parse_canonical_local_c_path(raw: &str) -> Result<String, HRESULT> {
    let bytes = raw.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return Err(E_INVALIDARG);
    }
    if raw.contains('/') || raw.contains("\\\\") {
        return Err(E_INVALIDARG);
    }
    for ch in raw[2..].chars() {
        if (ch as u32) < 0x20 || matches!(ch, '*' | '?' | '"' | '<' | '>' | '|' | ':') {
            return Err(E_INVALIDARG);
        }
    }
    let trimmed = if raw.len() > 3 {
        raw.strip_suffix('\\').unwrap_or(raw)
    } else {
        raw
    };
    if trimmed.len() > 3 {
        for seg in trimmed[3..].split('\\') {
            if seg.is_empty()
                || seg == "."
                || seg == ".."
                || seg.ends_with(' ')
                || seg.ends_with('.')
                || is_reserved_dos_device_name(seg)
            {
                return Err(E_INVALIDARG);
            }
        }
    }
    let mut canonical = String::with_capacity(trimmed.len());
    canonical.push(bytes[0].to_ascii_uppercase() as char);
    canonical.push_str(&trimmed[1..]);

    if !bytes[0].eq_ignore_ascii_case(&b'C') || crate::path::is_removable(&canonical) {
        return if crate::path::to_host(&canonical).is_none() {
            Err(HRESULT_ERROR_PATH_NOT_FOUND)
        } else {
            Err(HRESULT_E_ACCESSDENIED)
        };
    }
    Ok(canonical)
}

fn check_host_readable(
    win: &str,
    host: &std::path::Path,
    meta: &std::fs::Metadata,
) -> Result<(), HRESULT> {
    let root = crate::path::fixed_mount_root(win)
        .and_then(|p| p.canonicalize().ok())
        .ok_or(HRESULT_E_ACCESSDENIED)?;
    let target = host.canonicalize().map_err(|_| HRESULT_E_ACCESSDENIED)?;
    if !target.starts_with(root) || !(meta.is_dir() || meta.is_file()) {
        return Err(HRESULT_E_ACCESSDENIED);
    }
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if meta.mode() & 0o444 == 0 || (meta.is_dir() && meta.mode() & 0o111 == 0) {
        return Err(HRESULT_E_ACCESSDENIED);
    }
    // A replaced FIFO must not block a guest thread. Check the opened identity
    // against the type and permissions just inspected.
    let res = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(target)
        .and_then(|file| file.metadata());
    match res {
        Ok(opened) if (opened.dev(), opened.ino()) == (meta.dev(), meta.ino()) => Ok(()),
        Ok(_) => Err(HRESULT_E_ACCESSDENIED),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(HRESULT_E_ACCESSDENIED),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(HRESULT_ERROR_FILE_NOT_FOUND),
        Err(_) => Err(E_FAIL),
    }
}

/// `windows.storage.dll!CreateStorageItemFromPath_PartialTrustCaller`
/// (Win11 `#162`, RVA `0x195ee0`, Wine 12 named export).
///
/// Verified signature (`0x180195ee0`):
/// `HRESULT CreateStorageItemFromPath_PartialTrustCaller(PCWSTR path, STORAGEITEM_CREATION_FLAGS flags, REFIID riid, void **ppv)`.
///
/// Retail x64 flow:
/// - `0x180195f18` -> `0x1801949b4` -> `0x1801948f4`: opens effective thread/process token and
///   queries `TokenIsAppContainer` (`0x1d`).
/// - `0x180195f38` -> `0x1800f5258` -> `0x1800f527c`: for non-AppContainer callers, resolves caller
///   process handle via `CoGetCallContext(IID_ICallingProcessInfo)` (falling back on
///   `RPC_E_CALL_COMPLETE` to `GetCurrentProcess`).
/// - `0x180195f60` -> `0x1803b3464`: dispatches to brokered `StorageFolder`/`StorageFile` producers
///   gated by `CCapturedCallerContext` integrity (`>= Medium`, `0x18002bb44`, `0x18002b888`,
///   `0x18013c0d4`) and path canonicalization (`0x180028834`).
pub unsafe extern "win64" fn CreateStorageItemFromPath_PartialTrustCaller(
    path: LPCWSTR,
    creation_flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    // Snapshot `riid` before zeroing `*ppv` so an aliased `riid == ppv` buffer is preserved.
    let iid = if !riid.is_null() && shell32::accessible(riid, 1, false) {
        read_guid(riid)
    } else {
        None
    };
    write_null_out(ppv);
    let Some(iid) = iid else {
        return E_POINTER;
    };
    let Ok(units) = shell32::checked_units(path, 32768) else {
        return E_INVALIDARG;
    };
    if units.is_empty() || units.len() == 32768 {
        return E_INVALIDARG;
    }
    let Ok(raw) = String::from_utf16(&units) else {
        return E_INVALIDARG;
    };
    if creation_flags & !SCF_USE_SIMPLE_PARSE != 0 {
        return E_NOTIMPL;
    }

    // 1. Check effective caller token before COM context resolution (retail `0x180195f18`).
    let initial_tok = match open_effective_token(crate::handles::CURRENT_PROCESS) {
        Ok(tok) => tok,
        Err(hr) => return hr,
    };
    if let Err(hr) = verify_partial_trust_token(initial_tok.raw()) {
        return hr;
    }
    drop(initial_tok);

    // 2. Resolve caller process handle via `CoGetCallContext(IID_ICallingProcessInfo)`
    // (`0x180195f38` -> `0x1800f527c`), validating non-pseudo handles and re-verifying
    // the effective token after any guest COM callback.
    let (caller_proc, invoked_callback) = match resolve_caller_process_handle() {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if caller_proc.raw() != crate::handles::CURRENT_PROCESS {
        let mut proc_tok: HANDLE = null_mut();
        if crate::advapi32::OpenProcessToken(caller_proc.raw(), TOKEN_QUERY, &mut proc_tok)
            == crate::types::FALSE
        {
            let err = crate::teb::last_error();
            return if err != 0 {
                hresult_from_win32(err)
            } else {
                HRESULT_E_HANDLE
            };
        }
        let proc_tok = OwnedHandle(proc_tok);
        if let Err(hr) = verify_partial_trust_token(proc_tok.raw()) {
            return hr;
        }
    }
    if invoked_callback {
        let post_tok = match open_effective_token(caller_proc.raw()) {
            Ok(tok) => tok,
            Err(hr) => return hr,
        };
        if let Err(hr) = verify_partial_trust_token(post_tok.raw()) {
            return hr;
        }
    }

    // 3. Validate canonical local `C:` path and verify real host accessibility.
    let win_path = match parse_canonical_local_c_path(&raw) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return HRESULT_E_ACCESSDENIED;
    };
    let (is_file, simple) = match std::fs::metadata(&host_path) {
        Ok(meta) => {
            let is_dir = meta.is_dir();
            if let Err(hr) = check_host_readable(&win_path, &host_path, &meta) {
                return hr;
            }
            (!is_dir, false)
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return HRESULT_E_ACCESSDENIED;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(&host_path).is_ok_and(|m| m.file_type().is_symlink()) {
                return HRESULT_ERROR_FILE_NOT_FOUND;
            }
            let Some(parent) = host_path.parent() else {
                return HRESULT_ERROR_PATH_NOT_FOUND;
            };
            match std::fs::metadata(parent) {
                Ok(pmeta) if pmeta.is_dir() => {
                    if let Err(hr) = check_host_readable(&win_path, parent, &pmeta) {
                        return hr;
                    }
                    if (creation_flags & SCF_USE_SIMPLE_PARSE) != 0 {
                        (true, true)
                    } else {
                        return HRESULT_ERROR_FILE_NOT_FOUND;
                    }
                }
                Ok(_) => return HRESULT_ERROR_PATH_NOT_FOUND,
                Err(pe) if pe.kind() == std::io::ErrorKind::PermissionDenied => {
                    return HRESULT_E_ACCESSDENIED;
                }
                Err(_) => return HRESULT_ERROR_PATH_NOT_FOUND,
            }
        }
        Err(_) => return E_FAIL,
    };

    // 4. Construct storage producer and re-check `ppv` writability before writing
    // so guest callbacks cannot cause a write after invalidation.
    let obj = super::storage_object(win_path, is_file, simple, psi_internal_vtbl());
    let mut local_out: *mut c_void = null_mut();
    let hr = sf_qi(obj, &iid, &mut local_out);
    sf_release(obj);
    if hr < 0 {
        return hr;
    }
    if !shell32::accessible(ppv, 1, true) {
        com_call_release(local_out);
        return E_POINTER;
    }
    ppv.write_unaligned(local_out);
    crate::types::S_OK
}

/// `windows.storage.dll!STORAGE_CreateStorageItemFromPath_PartialTrustCaller`
/// (Win11 `#544`, RVA `0x51ea30` -> `jmp 0x180195ee0`, Wine 12 named export).
pub unsafe extern "win64" fn STORAGE_CreateStorageItemFromPath_PartialTrustCaller(
    path: LPCWSTR,
    creation_flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CreateStorageItemFromPath_PartialTrustCaller(path, creation_flags, riid, ppv)
}

/// `windows.storage.dll!STORAGE_GetShellItemFromStorageItem` (Win11 `#551`, tail-calls `#923`).
///
/// Verified signature (`0x18033e100` -> `0x1800eecc0`):
/// `HRESULT GetShellItemFromStorageItem(IUnknown *storageItem, REFIID riid, void **ppv)`.
/// Queries `{d75c13bb-3883-4bd2-9b7a-334ff6d83066}` and invokes slot 3 (`GetShellItem(riid, ppv)`),
/// with an `IStorageItem::get_Path` -> `SHCreateItemFromParsingName` fallback for WinRT storage
/// items that do not expose the internal bridge interface.
pub unsafe extern "win64" fn STORAGE_GetShellItemFromStorageItem(
    storage_item: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if storage_item.is_null() || !readable_iface(storage_item, 3) {
        return E_INVALIDARG;
    }

    // Primary path: exact Windows internal cross-process shell-item interface.
    let mut internal: *mut c_void = null_mut();
    let hr_qi = com_call_qi(
        storage_item,
        &IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS,
        &mut internal,
    );
    if hr_qi >= 0 && !internal.is_null() {
        let mut local: *mut c_void = null_mut();
        let hr = com_call_slot(
            internal,
            3,
            &iid as *const Guid as u64,
            &mut local as *mut *mut c_void as u64,
            0,
        );
        com_call_release(internal);
        if hr >= 0 {
            ppv.write_unaligned(local);
        }
        return hr;
    }

    // Fallback path: standard IStorageItem::get_Path -> SHCreateItemFromParsingName.
    let mut item: *mut c_void = null_mut();
    let hr_item = com_call_qi(storage_item, &IID_IStorageItem, &mut item);
    if hr_item < 0 || item.is_null() {
        return if hr_qi < 0 { hr_qi } else { E_NOINTERFACE };
    }
    let mut hpath: usize = 0;
    let hr_path = com_call_slot(item, 12, &mut hpath as *mut usize as u64, 0, 0);
    com_call_release(item);
    if hr_path < 0 {
        return hr_path;
    }
    let path_str = hstring_to_rust(hpath);
    let _ = WindowsDeleteString(hpath);
    let win_path = match parse_local_storage_path(&path_str) {
        Ok(p) => p,
        Err(_) => return E_FAIL,
    };
    create_shell_item_for_path(&win_path, false, &iid, ppv)
}

/// `windows.storage.dll` ordinal-only `#923` (`GetShellItemFromStorageItem`).
pub unsafe extern "win64" fn get_shell_item_from_storage_item(
    storage_item: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    STORAGE_GetShellItemFromStorageItem(storage_item, riid, ppv)
}

/// `windows.storage.dll!STORAGE_SHGetDesktopFolderWorker` (Win11 `#568`).
/// Tail-calls `SHGetDesktopFolder` (`0x1802a8440: jmp 0x18012dd90`).
pub unsafe extern "win64" fn STORAGE_SHGetDesktopFolderWorker(ppshf: *mut *mut c_void) -> HRESULT {
    if ppshf.is_null() || !shell32::accessible(ppshf, 1, true) {
        return E_INVALIDARG;
    }
    write_null_out(ppshf);
    shell32::SHGetDesktopFolder(ppshf)
}

/// `windows.storage.dll!SHCreateItemWithParentAndChildId` (Win11 `#419`).
///
/// Verified signature (`0x1802568f0` + `0x1802569a0` + `CShellItem::SetParentAndItem`):
/// `HRESULT SHCreateItemWithParentAndChildId(IShellFolder *psfParent, IChildId *pChildId, REFIID riid, void **ppv)`.
/// `IChildId` vtable slot 3 (`0x18`) returns `PCUITEMID_CHILD GetIDList(void)`.
pub unsafe extern "win64" fn SHCreateItemWithParentAndChildId(
    psf_parent: *mut c_void,
    p_child_id: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if psf_parent.is_null() || !readable_iface(psf_parent, 3) {
        return E_INVALIDARG;
    }
    if p_child_id.is_null() || !readable_iface(p_child_id, 4) {
        return E_INVALIDARG;
    }

    com_call_add_ref(p_child_id);
    let raw_pidl = com_call_slot_raw(p_child_id, 3, &[]).unwrap_or(0) as *const u8;
    let hr = if raw_pidl.is_null() || !shell32::accessible(raw_pidl, 2, false) {
        E_INVALIDARG
    } else {
        let mut local: *mut c_void = null_mut();
        let hr = shell32::SHCreateItemWithParent(
            null(),
            psf_parent,
            raw_pidl,
            iid.to_bytes().as_ptr(),
            &mut local,
        );
        if hr >= 0 {
            ppv.write_unaligned(local);
        }
        hr
    };
    com_call_release(p_child_id);
    hr
}

/// `windows.storage.dll!SHCreateShellItemArrayWithFolderParent` (Win11 `#427`).
///
/// Verified signature (`0x1804cd3c0` -> `0x1801feb58`, identical init path to `SHCreateShellItemArray(NULL, psf, cidl, apidl, out)`):
/// `HRESULT SHCreateShellItemArrayWithFolderParent(IShellFolder *psfParent, UINT cidl, PCUITEMID_CHILD_ARRAY apidl, IShellItemArray **ppsiItemArray)`.
pub unsafe extern "win64" fn SHCreateShellItemArrayWithFolderParent(
    psf_parent: *mut c_void,
    cidl: u32,
    apidl: *const *const u8,
    ppsi_item_array: *mut *mut c_void,
) -> HRESULT {
    if ppsi_item_array.is_null() || !shell32::accessible(ppsi_item_array, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppsi_item_array);
    if cidl == 0 || apidl.is_null() {
        return E_INVALIDARG;
    }
    if psf_parent.is_null() {
        return E_POINTER;
    }
    if !readable_iface(psf_parent, 3) {
        return E_INVALIDARG;
    }
    let mut local: *mut c_void = null_mut();
    let hr = shell32::SHCreateShellItemArray(null(), psf_parent, cidl, apidl, &mut local);
    if hr >= 0 {
        ppsi_item_array.write_unaligned(local);
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::super::{
        create_storage_folder, IID_IStorageFile, IID_IStorageFolder, STORAGE_ITEM_TYPE_FILE,
        STORAGE_ITEM_TYPE_FOLDER,
    };
    use super::*;
    use crate::com::{
        com_add_ref, com_release, qi_helper, ComObj, IID_IPersistIDList, IID_IShellItem,
        IID_IShellItem2,
    };
    use crate::misc::ole32::CoTaskMemFree;
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::{LPWSTR, S_OK};

    const IID_ISHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
    const IID_ISHELL_ITEM_ARRAY: Guid = guid("b63ea76d-1f85-456f-a19c-48159efa858b");
    const IID_ICHILD_ID: Guid = guid("c412bf5b-91ea-4904-b34a-855504fbbf0b");
    const SIGDN_FILESYSPATH: u64 = 0x8005_8000;

    // Mock IChildId whose slot 3 returns a raw PCUITEMID_CHILD pointer.
    struct MockChildId {
        pidl: *const u8,
    }
    type MockChildIdObj = ComObj<MockChildId>;

    unsafe extern "win64" fn mock_child_qi(
        this: *mut MockChildIdObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ICHILD_ID])
    }

    unsafe extern "win64" fn mock_child_get_id_list(this: *mut MockChildIdObj) -> *const u8 {
        ComObj::inner(this).pidl
    }

    fn new_mock_child_id(pidl: *const u8) -> *mut c_void {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mock_child_qi as *const () as usize,
                com_add_ref::<MockChildId> as *const () as usize,
                com_release::<MockChildId> as *const () as usize,
                mock_child_get_id_list as *const () as usize,
            ]
        });
        ComObj::new(vtbl, MockChildId { pidl }).cast()
    }

    // Mock object implementing ONLY IStorageItemInternalAvailableCrossProcess.
    struct MockInternalBridge {
        path: String,
    }
    type MockInternalObj = ComObj<MockInternalBridge>;

    unsafe extern "win64" fn mock_internal_qi(
        this: *mut MockInternalObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS])
    }

    unsafe extern "win64" fn mock_internal_get_shell_item(
        this: *mut MockInternalObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        create_shell_item_for_path(&ComObj::inner(this).path, false, &iid, ppv)
    }

    fn new_mock_internal_bridge(path: String) -> *mut c_void {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mock_internal_qi as *const () as usize,
                com_add_ref::<MockInternalBridge> as *const () as usize,
                com_release::<MockInternalBridge> as *const () as usize,
                mock_internal_get_shell_item as *const () as usize,
            ]
        });
        ComObj::new(vtbl, MockInternalBridge { path }).cast()
    }

    // Minimal unrelated IUnknown object (implements neither internal bridge nor IStorageItem).
    struct UnrelatedObj;
    unsafe extern "win64" fn unrelated_qi(
        this: *mut ComObj<UnrelatedObj>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }
    fn new_unrelated() -> *mut c_void {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                unrelated_qi as *const () as usize,
                com_add_ref::<UnrelatedObj> as *const () as usize,
                com_release::<UnrelatedObj> as *const () as usize,
            ]
        });
        ComObj::new(vtbl, UnrelatedObj).cast()
    }

    unsafe fn shell_item_fs_path(item: *mut c_void) -> String {
        let mut raw: LPWSTR = null_mut();
        assert_eq!(
            com_call_slot(
                item,
                5,
                SIGDN_FILESYSPATH,
                &mut raw as *mut LPWSTR as u64,
                0
            ),
            S_OK
        );
        assert!(!raw.is_null());
        let s = from_wide(raw);
        CoTaskMemFree(raw.cast());
        s
    }

    #[test]
    fn create_storage_item_and_get_shell_item_cover_files_folders_simple_and_errors() {
        let win_dir = String::from(r"C:\Temp\ws_storage_items");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let host_dir = &mount.root;
        let sub_win = format!(r"{win_dir}\SubDir");
        let file_win = format!(r"{win_dir}\report.txt");
        let virtual_win = format!(r"{win_dir}\future.bin");
        let missing_win = format!(r"{win_dir}\absent.txt");
        let missing_dir_win = format!(r"{win_dir}\NoSuchDir\absent.txt");
        std::fs::create_dir_all(host_dir.join("SubDir")).unwrap();
        std::fs::write(host_dir.join("report.txt"), b"storage-item-data").unwrap();

        unsafe {
            // 1. Existing file via CreateStorageItemFromPath_FullTrustCaller (unaligned output).
            let mut raw_out = [0x5Au8; 10];
            let unaligned_out = raw_out.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    &IID_IStorageFile,
                    unaligned_out,
                ),
                S_OK
            );
            assert_eq!((raw_out[0], raw_out[9]), (0x5A, 0x5A));
            let sfile = unaligned_out.read_unaligned();
            assert!(!sfile.is_null());

            // Verify IStorageFile::get_FileType and IStorageItem::get_Path/get_Name/IsOfType.
            let mut ext_h: usize = 0;
            assert_eq!(
                com_call_slot(sfile, 6, &mut ext_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(hstring_to_rust(ext_h), ".txt");
            let _ = WindowsDeleteString(ext_h);

            let mut sitem: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sfile, &IID_IStorageItem, &mut sitem), S_OK);
            let mut name_h: usize = 0;
            let mut path_h: usize = 0;
            let mut is_file: u8 = 0;
            let mut is_folder: u8 = 1;
            assert_eq!(
                com_call_slot(sitem, 11, &mut name_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(sitem, 12, &mut path_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    sitem,
                    15,
                    STORAGE_ITEM_TYPE_FILE as u64,
                    &mut is_file as *mut u8 as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    sitem,
                    15,
                    STORAGE_ITEM_TYPE_FOLDER as u64,
                    &mut is_folder as *mut u8 as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(hstring_to_rust(name_h), "report.txt");
            assert!(hstring_to_rust(path_h).eq_ignore_ascii_case(&file_win));
            assert_eq!((is_file, is_folder), (1, 0));
            let _ = WindowsDeleteString(name_h);
            let _ = WindowsDeleteString(path_h);

            // Roundtrip to IShellItem via STORAGE_GetShellItemFromStorageItem and #923.
            let mut sh_item: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(sitem, &IID_IShellItem, &mut sh_item),
                S_OK
            );
            assert!(shell_item_fs_path(sh_item).eq_ignore_ascii_case(&file_win));
            com_call_release(sh_item);

            let mut raw_sh = [0xA5u8; 10];
            let unaligned_sh = raw_sh.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                get_shell_item_from_storage_item(sfile, &IID_IShellItem2, unaligned_sh),
                S_OK
            );
            assert_eq!((raw_sh[0], raw_sh[9]), (0xA5, 0xA5));
            let sh_item2 = unaligned_sh.read_unaligned();
            assert!(shell_item_fs_path(sh_item2).eq_ignore_ascii_case(&file_win));
            com_call_release(sh_item2);

            // File rejects IID_IStorageFolder.
            let mut wrong_iface: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                STORAGE_CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    &IID_IStorageFolder,
                    &mut wrong_iface,
                ),
                E_NOINTERFACE
            );
            assert!(wrong_iface.is_null());

            com_call_release(sitem);
            com_call_release(sfile);

            // 2. Existing directory via STORAGE_CreateStorageItemFromPath_FullTrustCaller + extended prefix.
            let ext_sub = format!(r"\\?\{sub_win}\");
            let mut sfolder: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&ext_sub).as_ptr(),
                    0,
                    &IID_IStorageFolder,
                    &mut sfolder,
                ),
                S_OK
            );
            assert!(!sfolder.is_null());
            let mut folder_as_file: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(sfolder, &IID_IStorageFile, &mut folder_as_file),
                E_NOINTERFACE
            );
            let mut folder_sh: *mut c_void = null_mut();
            assert_eq!(
                get_shell_item_from_storage_item(sfolder, &IID_IShellItem, &mut folder_sh),
                S_OK
            );
            assert!(shell_item_fs_path(folder_sh).eq_ignore_ascii_case(&sub_win));
            com_call_release(folder_sh);
            com_call_release(sfolder);

            // 3. SCF_USE_SIMPLE_PARSE (0x20) allows a non-existent local file path without creating it.
            let mut simple_item: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&virtual_win).as_ptr(),
                    SCF_USE_SIMPLE_PARSE,
                    &IID_IStorageItem,
                    &mut simple_item,
                ),
                S_OK
            );
            assert!(!host_dir.join("future.bin").exists());
            let mut simple_sh: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(simple_item, &IID_IShellItem, &mut simple_sh),
                S_OK
            );
            assert!(shell_item_fs_path(simple_sh).eq_ignore_ascii_case(&virtual_win));
            com_call_release(simple_sh);
            com_call_release(simple_item);

            // 4. Fallback path: windows_storage.rs StorageFolder without internal cross-process bridge.
            let plain_folder = create_storage_folder(sub_win.clone());
            let mut fb_sh: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(plain_folder, &IID_IShellItem, &mut fb_sh),
                S_OK
            );
            assert!(shell_item_fs_path(fb_sh).eq_ignore_ascii_case(&sub_win));
            com_call_release(fb_sh);
            com_call_release(plain_folder);

            // 5. Custom object implementing only IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS.
            let custom = new_mock_internal_bridge(file_win.clone());
            let mut custom_sh: *mut c_void = null_mut();
            assert_eq!(
                get_shell_item_from_storage_item(custom, &IID_IShellItem, &mut custom_sh),
                S_OK
            );
            assert!(shell_item_fs_path(custom_sh).eq_ignore_ascii_case(&file_win));
            com_call_release(custom_sh);
            com_call_release(custom);

            // 6. Negative checks: null/invalid pointers, relative/UNC/wildcard/missing paths, unrelated COM object.
            let mut out: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    &IID_IStorageItem,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    null(),
                    &mut out,
                ),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(null(), 0, &IID_IStorageItem, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z("").as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(r"relative\report.txt").as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(r"\\server\share\report.txt").as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(r"C:\Temp\bad*.txt").as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&missing_win).as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                HRESULT_ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&missing_dir_win).as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                HRESULT_ERROR_PATH_NOT_FOUND
            );

            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(null_mut(), &IID_IShellItem, null_mut()),
                E_POINTER
            );
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(null_mut(), null(), &mut out),
                E_POINTER
            );
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(null_mut(), &IID_IShellItem, &mut out),
                E_INVALIDARG
            );
            let unrelated = new_unrelated();
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(unrelated, &IID_IShellItem, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            com_call_release(unrelated);
        }
    }

    #[test]
    fn desktop_worker_child_id_item_and_folder_parent_array_work() {
        let win_dir = String::from(r"C:\Temp\ws_shell_helpers");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let host_dir = &mount.root;
        let sub_win = format!(r"{win_dir}\FolderA");
        let file_win = format!(r"{win_dir}\alpha.txt");
        std::fs::create_dir_all(host_dir.join("FolderA")).unwrap();
        std::fs::write(host_dir.join("alpha.txt"), b"abc").unwrap();

        unsafe {
            // 1. STORAGE_SHGetDesktopFolderWorker: NULL rejection + unaligned output.
            assert_eq!(STORAGE_SHGetDesktopFolderWorker(null_mut()), E_INVALIDARG);
            let mut raw_desk = [0x3Cu8; 10];
            let unaligned_desk = raw_desk.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(STORAGE_SHGetDesktopFolderWorker(unaligned_desk), S_OK);
            assert_eq!((raw_desk[0], raw_desk[9]), (0x3C, 0x3C));
            let desktop = unaligned_desk.read_unaligned();
            assert!(!desktop.is_null());

            // Bind parent IShellFolder for win_dir.
            let mut dir_pidl: *mut u8 = null_mut();
            let mut sub_pidl: *mut u8 = null_mut();
            let mut file_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&win_dir).as_ptr(),
                    &mut dir_pidl,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&sub_win).as_ptr(),
                    &mut sub_pidl,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&file_win).as_ptr(),
                    &mut file_pidl,
                    null_mut()
                ),
                S_OK
            );
            let c_sub = shell32::ILFindChild(dir_pidl, sub_pidl).cast_const();
            let c_file = shell32::ILFindChild(dir_pidl, file_pidl).cast_const();
            assert!(!c_sub.is_null() && !c_file.is_null());

            let mut folder: *mut c_void = null_mut();
            assert_eq!(
                shell32::SHBindToObject(
                    desktop,
                    dir_pidl,
                    null_mut(),
                    IID_ISHELL_FOLDER.to_bytes().as_ptr(),
                    &mut folder,
                ),
                S_OK
            );
            assert!(!folder.is_null());

            // 2. SHCreateItemWithParentAndChildId: positive (subfolder + IChildId) + unaligned output.
            let child_obj = new_mock_child_id(c_file);
            let mut raw_item = [0x77u8; 10];
            let unaligned_item = raw_item.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    folder,
                    child_obj,
                    &IID_IShellItem,
                    unaligned_item,
                ),
                S_OK
            );
            assert_eq!((raw_item[0], raw_item[9]), (0x77, 0x77));
            let created_item = unaligned_item.read_unaligned();
            assert!(!created_item.is_null());
            assert!(shell_item_fs_path(created_item).eq_ignore_ascii_case(&file_win));
            let mut roundtrip_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHGetIDListFromObject(created_item, &mut roundtrip_pidl),
                S_OK
            );
            assert_eq!(
                shell32::ILIsEqual(roundtrip_pidl, file_pidl),
                crate::types::TRUE
            );
            shell32::ILFree(roundtrip_pidl);
            com_call_release(created_item);

            // Verify requesting IPersistIDList and rejecting unknown IID.
            let mut persist: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    folder,
                    child_obj,
                    &IID_IPersistIDList,
                    &mut persist
                ),
                S_OK
            );
            com_call_release(persist);
            let mut bad_iface: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    folder,
                    child_obj,
                    &IID_ISHELL_ITEM_ARRAY,
                    &mut bad_iface
                ),
                E_NOINTERFACE
            );
            assert!(bad_iface.is_null());

            // Negative checks for SHCreateItemWithParentAndChildId.
            assert_eq!(
                SHCreateItemWithParentAndChildId(folder, child_obj, &IID_IShellItem, null_mut()),
                E_POINTER
            );
            assert_eq!(
                SHCreateItemWithParentAndChildId(folder, child_obj, null(), &mut bad_iface),
                E_POINTER
            );
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    null_mut(),
                    child_obj,
                    &IID_IShellItem,
                    &mut bad_iface
                ),
                E_INVALIDARG
            );
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    folder,
                    null_mut(),
                    &IID_IShellItem,
                    &mut bad_iface
                ),
                E_INVALIDARG
            );
            let null_child = new_mock_child_id(null());
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    folder,
                    null_child,
                    &IID_IShellItem,
                    &mut bad_iface
                ),
                E_INVALIDARG
            );
            com_call_release(null_child);
            assert_eq!(com_call_release(child_obj), 0);

            // 3. SHCreateShellItemArrayWithFolderParent: positive + unaligned output + negative checks.
            let children = [c_sub, c_file];
            let mut raw_arr = [0xEEu8; 10];
            let unaligned_arr = raw_arr.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(folder, 2, children.as_ptr(), unaligned_arr),
                S_OK
            );
            assert_eq!((raw_arr[0], raw_arr[9]), (0xEE, 0xEE));
            let arr = unaligned_arr.read_unaligned();
            assert!(!arr.is_null());

            let mut count: u32 = 0;
            assert_eq!(
                com_call_slot(arr, 7, &mut count as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 2);
            let mut item0: *mut c_void = null_mut();
            let mut item1: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(arr, 8, 0, &mut item0 as *mut *mut c_void as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(arr, 8, 1, &mut item1 as *mut *mut c_void as u64, 0),
                S_OK
            );
            assert!(shell_item_fs_path(item0).eq_ignore_ascii_case(&sub_win));
            assert!(shell_item_fs_path(item1).eq_ignore_ascii_case(&file_win));
            com_call_release(item0);
            com_call_release(item1);
            com_call_release(arr);

            let mut out_arr: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(folder, 2, children.as_ptr(), null_mut()),
                E_POINTER
            );
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(folder, 0, children.as_ptr(), &mut out_arr),
                E_INVALIDARG
            );
            assert!(out_arr.is_null());
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(folder, 1, null(), &mut out_arr),
                E_INVALIDARG
            );
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(
                    null_mut(),
                    1,
                    children.as_ptr(),
                    &mut out_arr
                ),
                E_POINTER
            );
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(
                    0x10usize as *mut c_void,
                    1,
                    children.as_ptr(),
                    &mut out_arr,
                ),
                E_INVALIDARG
            );

            com_call_release(folder);
            com_call_release(desktop);
            shell32::ILFree(file_pidl);
            shell32::ILFree(sub_pidl);
            shell32::ILFree(dir_pidl);
        }
    }

    #[test]
    fn storage_item_exports_visibility_and_forpackage_stub_boundaries() {
        for sym in [
            "CreateStorageItemFromPath_FullTrustCaller",
            "STORAGE_CreateStorageItemFromPath_FullTrustCaller",
            "CreateStorageItemFromPath_PartialTrustCaller",
            "STORAGE_CreateStorageItemFromPath_PartialTrustCaller",
            "STORAGE_GetShellItemFromStorageItem",
            "STORAGE_SHGetDesktopFolderWorker",
            "SHCreateItemWithParentAndChildId",
            "SHCreateShellItemArrayWithFolderParent",
        ] {
            let ptr = crate::lookup("windows.storage.dll", sym)
                .unwrap_or_else(|| panic!("missing windows.storage.dll!{sym}"));
            assert!(
                !crate::is_wine_stub(ptr),
                "windows.storage.dll!{sym} should resolve to a native provider"
            );
        }

        // Wine 12 spec ordinal #5 is CreateStorageItemFromPath_FullTrustCaller.
        let ord5 = crate::lookup_ordinal("windows.storage.dll", 5)
            .expect("missing windows.storage.dll!#5");
        assert!(!crate::is_wine_stub(ord5));

        // #923 is ordinal-only (GetShellItemFromStorageItem is not exported by name).
        let ord923 = crate::lookup_ordinal("windows.storage.dll", 923)
            .expect("missing windows.storage.dll!#923");
        assert!(!crate::is_wine_stub(ord923));
        assert_eq!(crate::lookup("windows.storage.dll", "#923"), None);
        assert_eq!(
            crate::lookup("windows.storage.dll", "GetShellItemFromStorageItem"),
            None
        );

        for name in [
            "CreateStorageItemFromPath_FullTrustCaller_ForPackage",
            "STORAGE_CreateStorageItemFromPath_FullTrustCaller_ForPackage",
        ] {
            assert!(!crate::is_wine_stub(
                crate::lookup("windows.storage.dll", name).expect(name)
            ));
        }
        let ord6 = crate::lookup_ordinal("windows.storage.dll", 6)
            .expect("missing windows.storage.dll!#6");
        assert_eq!(
            Some(ord6),
            crate::lookup(
                "windows.storage.dll",
                "CreateStorageItemFromPath_FullTrustCaller_ForPackage"
            )
        );
    }

    struct RevertGuard;
    impl Drop for RevertGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = crate::advapi32::RevertToSelf();
            }
        }
    }

    struct CallContextGuard(*mut c_void);
    impl Drop for CallContextGuard {
        fn drop(&mut self) {
            unsafe {
                let mut prev: *mut c_void = null_mut();
                let _ = crate::misc::combase::CoSwitchCallContext(self.0, &mut prev);
            }
        }
    }

    unsafe fn impersonate_integrity_rid(rid: u32) -> RevertGuard {
        let mut proc_tok: HANDLE = null_mut();
        assert_eq!(
            crate::advapi32::OpenProcessToken(
                crate::handles::CURRENT_PROCESS,
                0x000F_01FF,
                &mut proc_tok,
            ),
            crate::types::TRUE
        );
        let mut imp_tok: HANDLE = null_mut();
        assert_eq!(
            crate::advapi32::DuplicateTokenEx(
                proc_tok,
                0x000F_01FF,
                null_mut(),
                SECURITY_IMPERSONATION,
                TOKEN_IMPERSONATION,
                &mut imp_tok,
            ),
            crate::types::TRUE
        );
        let _ = crate::kernel32::threads::CloseHandle(proc_tok);
        let mut sid = [0u8; 12];
        sid[0] = 1;
        sid[1] = 1;
        sid[7] = 16;
        sid[8..12].copy_from_slice(&rid.to_le_bytes());
        let mut label = [0u8; 16];
        label[0..8].copy_from_slice(&(sid.as_ptr() as usize).to_le_bytes());
        label[8..12].copy_from_slice(&0x0000_0020u32.to_le_bytes()); // SE_GROUP_INTEGRITY
        assert_eq!(
            crate::advapi32::SetTokenInformation(
                imp_tok,
                TOKEN_INTEGRITY_LEVEL_CLASS,
                label.as_ptr(),
                16,
            ),
            crate::types::TRUE
        );
        assert_eq!(
            crate::advapi32::SetThreadToken(null(), imp_tok),
            crate::types::TRUE
        );
        let _ = crate::kernel32::threads::CloseHandle(imp_tok);
        RevertGuard
    }

    #[derive(Clone, Copy)]
    enum CallerInfoMode {
        SelfOpenProcess,
        BogusHandle,
        DowngradeLow,
        ProtectPpvReadOnly(usize, usize),
        Reenter(usize),
    }

    struct MockCallingProcessInfo {
        mode: CallerInfoMode,
        calls: std::sync::atomic::AtomicU32,
        reenter_hr: std::sync::atomic::AtomicI32,
    }
    type MockCallingProcessInfoObj = ComObj<MockCallingProcessInfo>;

    unsafe extern "win64" fn mock_cpi_qi(
        this: *mut MockCallingProcessInfoObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ICALLING_PROCESS_INFO])
    }

    unsafe extern "win64" fn mock_cpi_open_caller_proc(
        this: *mut MockCallingProcessInfoObj,
        access: u32,
        out: *mut HANDLE,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        let inner = ComObj::inner(this);
        inner
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if access != PROCESS_QUERY_LIMITED_INFORMATION {
            return E_INVALIDARG;
        }
        match inner.mode {
            CallerInfoMode::SelfOpenProcess => {
                let h = crate::kernel32::process::OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    crate::types::FALSE,
                    std::process::id(),
                );
                if h.is_null() {
                    return E_FAIL;
                }
                out.write_unaligned(h);
                S_OK
            }
            CallerInfoMode::BogusHandle => {
                out.write_unaligned(0x1234_5678usize as HANDLE);
                S_OK
            }
            CallerInfoMode::DowngradeLow => {
                let guard = impersonate_integrity_rid(SECURITY_MANDATORY_LOW_RID);
                std::mem::forget(guard);
                let h = crate::kernel32::process::OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    crate::types::FALSE,
                    std::process::id(),
                );
                out.write_unaligned(h);
                S_OK
            }
            CallerInfoMode::ProtectPpvReadOnly(page_addr, len) => {
                let mut old: u32 = 0;
                assert_eq!(
                    crate::kernel32::memory::VirtualProtect(
                        page_addr as *mut c_void,
                        len,
                        0x02, // PAGE_READONLY
                        &mut old,
                    ),
                    crate::types::TRUE
                );
                let h = crate::kernel32::process::OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    crate::types::FALSE,
                    std::process::id(),
                );
                out.write_unaligned(h);
                S_OK
            }
            CallerInfoMode::Reenter(reenter_path_addr) => {
                let mut prev: *mut c_void = null_mut();
                let _ = crate::misc::combase::CoSwitchCallContext(null_mut(), &mut prev);
                let mut inner_item: *mut c_void = null_mut();
                let hr = CreateStorageItemFromPath_PartialTrustCaller(
                    reenter_path_addr as LPCWSTR,
                    0,
                    &IID_IStorageFile,
                    &mut inner_item,
                );
                if hr == S_OK && !inner_item.is_null() {
                    com_call_release(inner_item);
                }
                let mut dummy: *mut c_void = null_mut();
                let _ = crate::misc::combase::CoSwitchCallContext(prev, &mut dummy);
                inner
                    .reenter_hr
                    .store(hr, std::sync::atomic::Ordering::Release);
                let h = crate::kernel32::process::OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    crate::types::FALSE,
                    std::process::id(),
                );
                out.write_unaligned(h);
                S_OK
            }
        }
    }

    fn new_mock_calling_process_info(mode: CallerInfoMode) -> *mut MockCallingProcessInfoObj {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mock_cpi_qi as *const () as usize,
                com_add_ref::<MockCallingProcessInfo> as *const () as usize,
                com_release::<MockCallingProcessInfo> as *const () as usize,
                mock_cpi_open_caller_proc as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            MockCallingProcessInfo {
                mode,
                calls: std::sync::atomic::AtomicU32::new(0),
                reenter_hr: std::sync::atomic::AtomicI32::new(E_FAIL),
            },
        )
    }

    #[test]
    fn partial_trust_caller_produces_storage_items_and_enforces_token_path_and_callbacks() {
        let win_dir = String::from(r"C:\Temp\ws_partial_trust");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let host_dir = &mount.root;
        let sub_win = format!(r"{win_dir}\SubDir");
        let sub_trailing = format!(r"{sub_win}\");
        let file_win = format!(r"{win_dir}\report.txt");
        let lower_file_win = String::from(r"c:\Temp\ws_partial_trust\report.txt");
        let future_win = format!(r"{win_dir}\future.bin");
        let missing_win = format!(r"{win_dir}\absent.txt");
        let missing_dir_win = format!(r"{win_dir}\NoSuchDir\absent.txt");
        std::fs::create_dir_all(host_dir.join("SubDir")).unwrap();
        std::fs::write(host_dir.join("report.txt"), b"partial-trust-data").unwrap();

        unsafe {
            // 1. Canonical local C: file via unaligned output + COM identity + IShellItem roundtrip.
            let mut raw_out = [0x5Au8; 10];
            let unaligned_out = raw_out.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    &IID_IStorageFile,
                    unaligned_out,
                ),
                S_OK
            );
            assert_eq!((raw_out[0], raw_out[9]), (0x5A, 0x5A));
            let sfile = unaligned_out.read_unaligned();
            assert!(!sfile.is_null());

            let mut ext_h: usize = 0;
            assert_eq!(
                com_call_slot(sfile, 6, &mut ext_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(hstring_to_rust(ext_h), ".txt");
            let _ = WindowsDeleteString(ext_h);

            let mut sitem: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sfile, &IID_IStorageItem, &mut sitem), S_OK);
            let mut unk_a: *mut c_void = null_mut();
            let mut unk_b: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(sfile, &crate::com::IID_IUnknown, &mut unk_a),
                S_OK
            );
            assert_eq!(
                com_call_qi(sitem, &crate::com::IID_IUnknown, &mut unk_b),
                S_OK
            );
            assert_eq!(unk_a, unk_b);
            com_call_release(unk_a);
            com_call_release(unk_b);

            let mut path_h: usize = 0;
            assert_eq!(
                com_call_slot(sitem, 12, &mut path_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert!(hstring_to_rust(path_h).eq_ignore_ascii_case(&file_win));
            let _ = WindowsDeleteString(path_h);

            let mut sh_item: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(sitem, &IID_IShellItem, &mut sh_item),
                S_OK
            );
            assert!(shell_item_fs_path(sh_item).eq_ignore_ascii_case(&file_win));
            com_call_release(sh_item);
            com_call_release(sitem);
            com_call_release(sfile);

            // Aliased riid == ppv buffer succeeds without clobbering riid.
            let mut aliased = IID_IStorageFile;
            let aliased_ptr = std::ptr::addr_of_mut!(aliased);
            let aliased_riid = aliased_ptr.cast_const();
            let aliased_ppv = aliased_ptr.cast::<*mut c_void>();
            assert_eq!(
                STORAGE_CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&lower_file_win).as_ptr(),
                    0,
                    aliased_riid,
                    aliased_ppv,
                ),
                S_OK
            );
            let aliased_obj = aliased_ppv.read_unaligned();
            assert!(!aliased_obj.is_null());
            com_call_release(aliased_obj);

            // Directory (with single trailing backslash) produces IStorageFolder and rejects IStorageFile.
            let mut sfolder: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&sub_trailing).as_ptr(),
                    0,
                    &IID_IStorageFolder,
                    &mut sfolder,
                ),
                S_OK
            );
            assert!(!sfolder.is_null());
            let mut wrong: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                STORAGE_CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&sub_win).as_ptr(),
                    0,
                    &IID_IStorageFile,
                    &mut wrong,
                ),
                E_NOINTERFACE
            );
            assert!(wrong.is_null());
            com_call_release(sfolder);

            // SCF_USE_SIMPLE_PARSE on non-existent file with readable parent succeeds without creating file.
            let mut simple_item: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&future_win).as_ptr(),
                    SCF_USE_SIMPLE_PARSE,
                    &IID_IStorageItem,
                    &mut simple_item,
                ),
                S_OK
            );
            assert!(!host_dir.join("future.bin").exists());
            com_call_release(simple_item);

            // 2. Token integrity, impersonation level, anonymous token, and restricted SID checks.
            {
                assert_eq!(
                    crate::advapi32::ImpersonateSelf(SECURITY_IMPERSONATION),
                    crate::types::TRUE
                );
                let _revert = RevertGuard;
                let mut med_item: *mut c_void = null_mut();
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut med_item,
                    ),
                    S_OK
                );
                com_call_release(med_item);
            }
            {
                let _low = impersonate_integrity_rid(SECURITY_MANDATORY_LOW_RID);
                let mut denied: *mut c_void = 0x1usize as *mut c_void;
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut denied,
                    ),
                    HRESULT_E_ACCESSDENIED
                );
                assert!(denied.is_null());
            }
            {
                let _untrusted = impersonate_integrity_rid(0);
                let mut denied: *mut c_void = 0x1usize as *mut c_void;
                assert_eq!(
                    STORAGE_CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut denied,
                    ),
                    HRESULT_E_ACCESSDENIED
                );
                assert!(denied.is_null());
            }
            {
                // Restricted token with restricting SID (S-1-5-12 Restricted Code).
                let mut proc_tok: HANDLE = null_mut();
                assert_eq!(
                    crate::advapi32::OpenProcessToken(
                        crate::handles::CURRENT_PROCESS,
                        0x000F_01FF,
                        &mut proc_tok,
                    ),
                    crate::types::TRUE
                );
                let restricted_sid: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 12, 0, 0, 0];
                let mut sid_attr = [0u8; 16];
                sid_attr[0..8].copy_from_slice(&(restricted_sid.as_ptr() as usize).to_le_bytes());
                let mut res_tok: HANDLE = null_mut();
                assert_eq!(
                    crate::advapi32::CreateRestrictedToken(
                        proc_tok,
                        0,
                        0,
                        null(),
                        0,
                        null(),
                        1,
                        sid_attr.as_ptr(),
                        &mut res_tok,
                    ),
                    crate::types::TRUE
                );
                let mut imp_res: HANDLE = null_mut();
                assert_eq!(
                    crate::advapi32::DuplicateTokenEx(
                        res_tok,
                        0x000F_01FF,
                        null_mut(),
                        SECURITY_IMPERSONATION,
                        TOKEN_IMPERSONATION,
                        &mut imp_res,
                    ),
                    crate::types::TRUE
                );
                assert_eq!(
                    crate::advapi32::SetThreadToken(null(), imp_res),
                    crate::types::TRUE
                );
                let _revert = RevertGuard;
                let _ = crate::kernel32::threads::CloseHandle(imp_res);
                let _ = crate::kernel32::threads::CloseHandle(res_tok);
                let _ = crate::kernel32::threads::CloseHandle(proc_tok);
                let mut out: *mut c_void = 0x1usize as *mut c_void;
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut out,
                    ),
                    HRESULT_E_ACCESSDENIED
                );
                assert!(out.is_null());
            }
            {
                // Identification-level impersonation cannot broker storage access.
                assert_eq!(crate::advapi32::ImpersonateSelf(1), crate::types::TRUE);
                let _revert = RevertGuard;
                let mut out: *mut c_void = null_mut();
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut out,
                    ),
                    hresult_from_win32(ERROR_BAD_IMPERSONATION_LEVEL)
                );
            }
            {
                // Anonymous thread token fails OpenThreadToken with ERROR_CANT_OPEN_ANONYMOUS.
                assert_eq!(
                    crate::advapi32::ImpersonateAnonymousToken(crate::handles::CURRENT_THREAD),
                    crate::types::TRUE
                );
                let _revert = RevertGuard;
                let mut out: *mut c_void = null_mut();
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut out,
                    ),
                    hresult_from_win32(1347)
                );
            }

            // 3. COM Call Context (`CoSwitchCallContext`) + callback safety + no writes after invalidation.
            {
                let unrelated = new_unrelated();
                let mut prev: *mut c_void = null_mut();
                assert_eq!(
                    crate::misc::combase::CoSwitchCallContext(unrelated, &mut prev),
                    S_OK
                );
                let _ctx = CallContextGuard(prev);
                let mut out: *mut c_void = null_mut();
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut out,
                    ),
                    E_NOINTERFACE
                );
                drop(_ctx);
                com_call_release(unrelated);
            }
            {
                let cpi = new_mock_calling_process_info(CallerInfoMode::SelfOpenProcess);
                let mut prev: *mut c_void = null_mut();
                assert_eq!(
                    crate::misc::combase::CoSwitchCallContext(cpi.cast(), &mut prev),
                    S_OK
                );
                let _ctx = CallContextGuard(prev);
                let mut out: *mut c_void = null_mut();
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut out,
                    ),
                    S_OK
                );
                assert_eq!(
                    ComObj::inner(cpi)
                        .calls
                        .load(std::sync::atomic::Ordering::Acquire),
                    1
                );
                assert!(!out.is_null());
                com_call_release(out);
                drop(_ctx);
                assert_eq!(com_call_release(cpi.cast()), 0);
            }
            {
                let cpi = new_mock_calling_process_info(CallerInfoMode::BogusHandle);
                let mut prev: *mut c_void = null_mut();
                assert_eq!(
                    crate::misc::combase::CoSwitchCallContext(cpi.cast(), &mut prev),
                    S_OK
                );
                let _ctx = CallContextGuard(prev);
                let mut out: *mut c_void = null_mut();
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut out,
                    ),
                    HRESULT_E_HANDLE
                );
                drop(_ctx);
                assert_eq!(com_call_release(cpi.cast()), 0);
            }
            {
                let cpi = new_mock_calling_process_info(CallerInfoMode::DowngradeLow);
                let mut prev: *mut c_void = null_mut();
                assert_eq!(
                    crate::misc::combase::CoSwitchCallContext(cpi.cast(), &mut prev),
                    S_OK
                );
                let _ctx = CallContextGuard(prev);
                let _revert = RevertGuard;
                let mut out: *mut c_void = null_mut();
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut out,
                    ),
                    HRESULT_E_ACCESSDENIED
                );
                drop(_ctx);
                assert_eq!(com_call_release(cpi.cast()), 0);
            }
            {
                // Callback invalidates `ppv` writability mid-call: must return E_POINTER without writing.
                let page = crate::kernel32::memory::VirtualAlloc(
                    null_mut(),
                    0x4000,
                    0x3000, // MEM_COMMIT | MEM_RESERVE
                    0x04,   // PAGE_READWRITE
                );
                assert!(!page.is_null());
                let ppv_slot = page.cast::<*mut c_void>();
                ppv_slot.write_unaligned(0x1usize as *mut c_void);
                let cpi = new_mock_calling_process_info(CallerInfoMode::ProtectPpvReadOnly(
                    page as usize,
                    0x4000,
                ));
                let mut prev: *mut c_void = null_mut();
                assert_eq!(
                    crate::misc::combase::CoSwitchCallContext(cpi.cast(), &mut prev),
                    S_OK
                );
                let _ctx = CallContextGuard(prev);
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&file_win).as_ptr(),
                        0,
                        &IID_IStorageFile,
                        ppv_slot,
                    ),
                    E_POINTER
                );
                assert!(ppv_slot.read_unaligned().is_null());
                drop(_ctx);
                assert_eq!(com_call_release(cpi.cast()), 0);
                let mut old: u32 = 0;
                let _ = crate::kernel32::memory::VirtualProtect(page, 0x4000, 0x04, &mut old);
                assert_eq!(
                    crate::kernel32::memory::VirtualFree(page, 0, 0x8000),
                    crate::types::TRUE
                );
            }
            {
                // Re-entrant callback succeeds safely on both inner and outer calls.
                let w_file = to_wide_z(&file_win);
                let cpi = new_mock_calling_process_info(CallerInfoMode::Reenter(
                    w_file.as_ptr() as usize
                ));
                let mut prev: *mut c_void = null_mut();
                assert_eq!(
                    crate::misc::combase::CoSwitchCallContext(cpi.cast(), &mut prev),
                    S_OK
                );
                let _ctx = CallContextGuard(prev);
                let mut out: *mut c_void = null_mut();
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        w_file.as_ptr(),
                        0,
                        &IID_IStorageFile,
                        &mut out,
                    ),
                    S_OK
                );
                assert_eq!(
                    ComObj::inner(cpi)
                        .reenter_hr
                        .load(std::sync::atomic::Ordering::Acquire),
                    S_OK
                );
                com_call_release(out);
                drop(_ctx);
                assert_eq!(com_call_release(cpi.cast()), 0);
            }

            // 4. Non-canonical, invalid, inaccessible, non-C:, and unsupported-flag rejections.
            let mut out: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    &IID_IStorageFile,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    null(),
                    &mut out,
                ),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(
                CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0x1,
                    &IID_IStorageFile,
                    &mut out,
                ),
                E_NOTIMPL
            );
            for bad_path in [
                "",
                r"relative\report.txt",
                r"C:report.txt",
                r"\Temp\ws_partial_trust\report.txt",
                r"\\server\share\report.txt",
                r"\\?\C:\Temp\ws_partial_trust\report.txt",
                r"\\.\C:\Temp\ws_partial_trust\report.txt",
                "C:/Temp/ws_partial_trust/report.txt",
                r"C:\Temp\ws_partial_trust\..\ws_partial_trust\report.txt",
                r"C:\Temp\ws_partial_trust\.\report.txt",
                r"C:\\Temp\ws_partial_trust\report.txt",
                r"C:\Temp\ws_partial_trust\SubDir\\",
                r"C:\Temp\ws_partial_trust\bad*.txt",
                r"C:\Temp\ws_partial_trust\report.txt:stream",
                r"C:\Temp\ws_partial_trust\CON",
            ] {
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(bad_path).as_ptr(),
                        0,
                        &IID_IStorageItem,
                        &mut out,
                    ),
                    E_INVALIDARG,
                    "expected E_INVALIDARG for {bad_path}"
                );
            }
            assert_eq!(
                CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&missing_win).as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                HRESULT_ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&missing_dir_win).as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                HRESULT_ERROR_PATH_NOT_FOUND
            );
            assert_eq!(
                CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&missing_dir_win).as_ptr(),
                    SCF_USE_SIMPLE_PARSE,
                    &IID_IStorageItem,
                    &mut out,
                ),
                HRESULT_ERROR_PATH_NOT_FOUND
            );
            assert_eq!(
                CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(r"Q:\absent.txt").as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                HRESULT_ERROR_PATH_NOT_FOUND
            );
            {
                // Mounted non-C: drive is rejected as unsupported for partial-trust local C: paths.
                let d_mount = crate::path::tests::temp_mount(r"D:\ws_partial_other");
                std::fs::write(d_mount.root.join("other.txt"), b"x").unwrap();
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(r"D:\ws_partial_other\other.txt").as_ptr(),
                        0,
                        &IID_IStorageItem,
                        &mut out,
                    ),
                    HRESULT_E_ACCESSDENIED
                );
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // Unreadable file (0o000) is rejected with E_ACCESSDENIED.
                let locked_file = host_dir.join("locked.txt");
                std::fs::write(&locked_file, b"secret").unwrap();
                std::fs::set_permissions(&locked_file, std::fs::Permissions::from_mode(0o000))
                    .unwrap();
                let locked_hr = CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&format!(r"{win_dir}\locked.txt")).as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                );
                let _ =
                    std::fs::set_permissions(&locked_file, std::fs::Permissions::from_mode(0o644));
                assert_eq!(locked_hr, HRESULT_E_ACCESSDENIED);

                // Another valid C: mount must not authorize this path.
                let outside = crate::path::tests::temp_mount(r"C:\Temp\ws_partial_other");
                let outside_file = outside.root.join("escape.txt");
                std::fs::write(&outside_file, b"outside").unwrap();
                let link_path = host_dir.join("escape_link.txt");
                std::os::unix::fs::symlink(&outside_file, &link_path).unwrap();
                let esc_hr = CreateStorageItemFromPath_PartialTrustCaller(
                    to_wide_z(&format!(r"{win_dir}\escape_link.txt")).as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                );
                let _ = std::fs::remove_file(&link_path);
                assert_eq!(esc_hr, HRESULT_E_ACCESSDENIED);
                let pipe =
                    std::ffi::CString::new(host_dir.join("pipe").as_os_str().as_encoded_bytes())
                        .unwrap();
                assert_eq!(libc::mkfifo(pipe.as_ptr(), 0o600), 0);
                assert_eq!(
                    CreateStorageItemFromPath_PartialTrustCaller(
                        to_wide_z(&format!(r"{win_dir}\pipe")).as_ptr(),
                        0,
                        &IID_IStorageItem,
                        &mut out,
                    ),
                    HRESULT_E_ACCESSDENIED
                );
            }
        }
    }
}
