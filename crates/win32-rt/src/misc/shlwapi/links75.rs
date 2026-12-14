//! Verified historical retail `shlwapi.dll` ordinal-only (`-noname`) exports:
//! - `#296` `CreateURLFileContentsW`
//! - `#297` `CreateURLFileContentsA`
//! - `#374` `SHCheckDiskForMediaA`
//! - `#375` `SHCheckDiskForMediaW`
//! - `#411` `AssocMakeFileExtsToApplicationW`
//! - `#412` `AssocMakeFileExtsToApplicationA`
//! - `#421` `SHLoadPersistedDataObject`
//! - `#470` `IUnknown_ProfferServiceOld`
//! - `#550` `GetTemplateInfoFromHandle`
//!
//! # Retail ABI and behavioral verification
//! Verified via read-only PE/PDB inspection and disassembly against historical
//! retail Microsoft `shlwapi.dll` images and matching CodeView RSDS PDBs from
//! Microsoft Symbol Server (GUID/age verified):
//! - Windows XP SP3 `shlwapi.dll` 6.0.2900.5512 (`4802A11676000`, SHA-256
//!   `b31589b029d52f8a1e493507cedb58331d1651c2e76d4c7ac3db69c67a366329`),
//!   `shlwapi.pdb` (`8519E3403447478884CFFE7F1A91BAE02`, SHA-256
//!   `dbea2bad71bf5acc4b269624b83285629659e5e7e3f0691184322a4d9a21808a`):
//!   - `#296` (`0x598ad` `_CreateURLFileContentsW@8`), `#297` (`0x5991b`
//!     `_CreateURLFileContentsA@8`) -> `GenerateURLFileContents` (`0x597ec`),
//!     `Is7BitClean` (`0x5943b`), `CStrUTF7::SetUnicode` (`0x59465`, `CP_UTF7`
//!     `0xfde8`), `AddURLFileContents` (`0x5979b`), `AddURLFileSection` (`0x59731`).
//!   - `#374` (`0x58ba1` `_SHCheckDiskForMediaA@16`), `#375` (`0x58b37`
//!     `_SHCheckDiskForMediaW@16`) -> `CheckDiskForMedia` (`0x5898e`),
//!     `DoMediaPrompt` (`0x58815`).
//!   - `#411` (`0x50ec6` `_AssocMakeFileExtsToApplicationW@12`), `#412` (`0x46633`
//!     `_AssocMakeFileExtsToApplicationA@12`) -> `SHGetShellKey(0x6001, ext, app != NULL)`
//!     and `SHSetValueW/A` / `SHDeleteValueW/A` on value `"Application"`.
//!   - `#421` (`0x58e5b` `_SHLoadPersistedDataObject@8`): queries `punk` for
//!     `IID_IDataObject` (`{0000010e-0000-0000-c000-000000000046}`).
//!   - `#470` (`0x58ecc` `_IUnknown_ProfferServiceOld@20`):
//!     `IUnknown_QueryService(punkSite, sidProffer, &IID_IProfferService, &pProffer)`
//!     then `ProfferService(sidService, psp, pdwCookie)` when `psp != NULL` or
//!     `RevokeService(*pdwCookie)` when `psp == NULL`, followed by `Release()`.
//!   - `#550` (`0x55f92` `?GetTemplateInfoFromHandle@@YGJPAXPAEPAK@Z`):
//!     `GetFileSize` + `ReadFile` + `MD5Init`/`MD5Update`/`MD5Final`, writing
//!     the 16-byte MD5 digest and `DWORD` file size.
//! - Windows Server 2003 SP2 `shlwapi.dll` 6.0.3790.3959 (`45D70AC052000`, SHA-256
//!   `f42f5dead8b4fc144f08e2c64ffe8c35e42043d7f825eb88e3c8a1a0d436a4b8`),
//!   `shlwapi.pdb` (`8FA57A6E412A4F048D0BCFC235C7D8A42`, SHA-256
//!   `127ea0c19ce07e456106731d09c0e026fce38a3e4d3f5b3ed9ef2a23ef2cf292`):
//!   - `#296` (`0x40285`), `#297` (`0x402f3`), `#374` (`0x3f9b2`), `#375` (`0x3f948`),
//!     `#421` (`0x3fc45`), `#470` (`0x3fcaa`), `#550` (`0x3d5be`).
//!   - `#411`/`#412` (`0x384b5`) retired to `E_UNEXPECTED`.
//! - Windows Vista SP2 `shlwapi.dll` 6.0.6002.18005 (`49E037F159000`, SHA-256
//!   `7e9d96f64b19097f8346251fc4085b36a5a8730b7549d48fe473904462c095cf`),
//!   `shlwapi.pdb` (`4B71444384904537AE5971195A57C03D2`, SHA-256
//!   `205dce829b0d8c0b54ad3cdd1b4b38f3b0810813a95252cf71e79caa848858ea`):
//!   - `#296` (`0x43689`), `#297` (`0x436fb`), `GenerateURLFileContents` (`0x43527`,
//!     adds `0x7fff` max length guard returning `E_UNEXPECTED`), `#374` (`0x425d3`),
//!     `#375` (`0x42565`), `#421` (`0x41d87`), `#470` (`0x41db5`).
//!   - `#411`/`#412` (`0x36ca9`) retired to `E_UNEXPECTED`; `#550` forwarded to
//!     `SHUNIMPL.#174`.
//!
//! # Withheld / unwired ordinal
//! - `#420` (listed in Wine 12 `shlwapi.spec` as `420 stub @ # CMemStream::Commit`):
//!   Verified in XP SP3 (`0x58e4e`), WS03 SP2 (`0x432ca`), and Vista SP2 (`0x41439`)
//!   to be `_SHPersistDataObject@8`, COMDAT-folded (`/OPT:ICF`) with
//!   `CMemStream::Commit` and identical `E_NOTIMPL` stubs (`mov eax, 0x80004001; ret 8`).
//!   Because every verified retail reference is strictly failure-only with no
//!   persisted wire format, `#420` remains intentionally unwired.
//!
//! Strictly guest-local: operates only on guest memory, guest `GlobalAlloc` blocks,
//! guest VFS paths/handles, guest `HKCU` registry keys, and guest COM objects.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::paths::{PathBuildRootW, PathGetDriveNumberW};
use super::wine_com::{valid_buffer, IUnknown_EnableModeless};
use crate::misc::combase::interface::method;
use super::wine_shell_key::SHGetShellKey;
use crate::advapi32 as reg;
use crate::com::{self, guid, ComPtr, Guid};
use crate::kernel32::{file, guest, memory, string};
use crate::misc::shcore::{
    IUnknown_QueryService, SHDeleteValueA, SHDeleteValueW, SHSetValueA, SHSetValueW,
};
use crate::misc::shell32::{DriveType, IsNetDrive, PathFileExistsW, RealDriveType};
use crate::ntdll::{MD5Final, MD5Init, MD5Update};
use crate::teb;
use crate::types::{
    err, BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE,
    HANDLE, HRESULT, HWND, INVALID_HANDLE_VALUE, LPCSTR, LPCWSTR, LPSTR, LPVOID, S_OK, TRUE,
};
use std::mem::size_of;
use std::ptr::{null, null_mut};

const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;

const GMEM_FIXED: u32 = 0;
const CP_UTF7: u32 = 65000;
const MAX_URL_INPUT: usize = 32768;
const MAX_URL_FILE_BYTES: usize = 0x7fff;

const MAX_PATH_CHARS: usize = 260;
const MAX_ASSOC_APP_CHARS: usize = 4096;
const DRIVE_FIXED: i32 = 3;
const DRIVE_CDROM: i32 = 5;

const SHSK_ASSOC_USER: u32 = 0x6001;
const REG_SZ: u32 = 1;

const INVALID_FILE_SIZE: u32 = u32::MAX;
const MAX_TEMPLATE_FILE_BYTES: usize = 64 * 1024 * 1024;
const MD5_CTX_SIZE: usize = 104;
const MD5_DIGEST_OFFSET: usize = 88;
const MD5_DIGEST_LEN: usize = 16;

const IID_IDATAOBJECT: Guid = guid("0000010e-0000-0000-c000-000000000046");
const IID_IPROFFER_SERVICE: Guid = guid("cb728b20-f786-11ce-92ad-00aa00a74cd0");

const APPLICATION_VALUE_W: [u16; 12] = [
    b'A' as u16,
    b'p' as u16,
    b'p' as u16,
    b'l' as u16,
    b'i' as u16,
    b'c' as u16,
    b'a' as u16,
    b't' as u16,
    b'i' as u16,
    b'o' as u16,
    b'n' as u16,
    0,
];
const APPLICATION_VALUE_A: &[u8] = b"Application\0";

#[inline]
fn hr_from_win32(code: u32) -> HRESULT {
    if code == err::ERROR_SUCCESS {
        S_OK
    } else if (code as i32) <= 0 {
        code as HRESULT
    } else {
        (0x8007_0000 | (code & 0xffff)) as HRESULT
    }
}

#[inline]
fn guest_str_hr(code: u32) -> HRESULT {
    if code == err::ERROR_NOACCESS {
        E_POINTER
    } else {
        E_INVALIDARG
    }
}

#[inline]
fn is_7bit_clean(units: &[u16]) -> bool {
    units.iter().all(|&u| u <= 0x7f)
}

fn append_url_section(buf: &mut Vec<u8>, suffix: &[u8], url_bytes: &[u8]) {
    buf.extend_from_slice(b"[InternetShortcut");
    buf.extend_from_slice(suffix);
    buf.extend_from_slice(b"]\r\nURL=");
    buf.extend_from_slice(url_bytes);
    buf.extend_from_slice(b"\r\n");
}

unsafe fn generate_url_file_contents(
    wide_url: &[u16],
    ansi_url: &[u8],
    out: *mut LPSTR,
) -> HRESULT {
    let utf7_url = if is_7bit_clean(wide_url) {
        None
    } else {
        match string::wide_to_mb(CP_UTF7, 0, wide_url, None) {
            Ok((bytes, _)) => Some(bytes),
            Err(_) => return E_FAIL,
        }
    };

    let mut content = Vec::with_capacity(
        32 + ansi_url.len()
            + utf7_url
                .as_ref()
                .map_or(0, |u| 64 + ansi_url.len() + u.len()),
    );
    append_url_section(&mut content, b"", ansi_url);
    if let Some(ref utf7) = utf7_url {
        append_url_section(&mut content, b".A", ansi_url);
        append_url_section(&mut content, b".W", utf7);
    }

    if content.len() >= MAX_URL_FILE_BYTES {
        return E_UNEXPECTED;
    }

    if out.is_null() {
        return content.len() as HRESULT;
    }

    let alloc = memory::GlobalAlloc(GMEM_FIXED, content.len() + 1);
    if alloc.is_null() {
        return E_OUTOFMEMORY;
    }
    let dst = alloc.cast::<u8>();
    if !content.is_empty() {
        std::ptr::copy_nonoverlapping(content.as_ptr(), dst, content.len());
    }
    dst.add(content.len()).write(0);
    out.write_unaligned(dst);
    content.len() as HRESULT
}

/// `SHLWAPI` ordinal `#296` (`CreateURLFileContentsW`, ordinal-only).
///
/// Formats a `.url` Internet Shortcut file body from a UTF-16 URL string,
/// allocating a NUL-terminated `GlobalAlloc(GMEM_FIXED)` ANSI/UTF-7 buffer when
/// `out` is non-null and returning the byte count (excluding NUL) as a
/// non-negative `HRESULT`.
pub(super) unsafe extern "win64" fn CreateURLFileContentsW(
    url: LPCWSTR,
    out: *mut LPSTR,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    if !out.is_null() {
        if !valid_buffer(out, size_of::<LPSTR>(), true) {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
    }
    let wide = match guest::wide(url, MAX_URL_INPUT) {
        Ok(units) => units,
        Err(code) => return guest_str_hr(code),
    };
    let Ok((ansi, _)) = string::wide_to_mb(0, 0, &wide, None) else {
        return E_FAIL;
    };
    generate_url_file_contents(&wide, &ansi, out)
}

/// `SHLWAPI` ordinal `#297` (`CreateURLFileContentsA`, ordinal-only).
///
/// Formats a `.url` Internet Shortcut file body from an ANSI URL string,
/// allocating a NUL-terminated `GlobalAlloc(GMEM_FIXED)` buffer when `out` is
/// non-null and returning the byte count (excluding NUL) as a non-negative
/// `HRESULT`.
pub(super) unsafe extern "win64" fn CreateURLFileContentsA(
    url: LPCSTR,
    out: *mut LPSTR,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    if !out.is_null() {
        if !valid_buffer(out, size_of::<LPSTR>(), true) {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
    }
    let ansi = match guest::ansi(url, MAX_URL_INPUT) {
        Ok(bytes) => bytes,
        Err(code) => return guest_str_hr(code),
    };
    let Ok(wide) = string::mb_to_wide(0, 0, &ansi) else {
        return E_FAIL;
    };
    generate_url_file_contents(&wide, &ansi, out)
}

unsafe fn check_disk_for_media_drive(
    hwnd: HWND,
    punk_enable_modeless: LPVOID,
    drive: i32,
) -> BOOL {
    let mut root = [0u16; 8];
    if PathBuildRootW(root.as_mut_ptr(), drive).is_null() {
        return FALSE;
    }

    let real_type = RealDriveType(drive, FALSE);
    if real_type == DRIVE_CDROM {
        if PathFileExistsW(root.as_ptr()) != FALSE || hwnd.is_null() {
            return TRUE;
        }
        if !punk_enable_modeless.is_null() {
            IUnknown_EnableModeless(punk_enable_modeless, FALSE);
            IUnknown_EnableModeless(punk_enable_modeless, TRUE);
        }
        return FALSE;
    }

    let dt = DriveType(drive);
    if dt != DRIVE_FIXED && IsNetDrive(drive) == 1 {
        return TRUE;
    }

    if PathFileExistsW(root.as_ptr()) != FALSE {
        return TRUE;
    }

    // Non-interactive guest fallback for DoMediaPrompt: never block on host UI
    // dialogs; bracket modeless callbacks when an owner HWND and site exist.
    if !hwnd.is_null() && !punk_enable_modeless.is_null() {
        IUnknown_EnableModeless(punk_enable_modeless, FALSE);
        IUnknown_EnableModeless(punk_enable_modeless, TRUE);
    }
    FALSE
}

/// `SHLWAPI` ordinal `#375` (`SHCheckDiskForMediaW`, ordinal-only).
///
/// Extracts the drive letter from `path`, builds its root (`X:\`), and verifies
/// guest drive/media accessibility via `RealDriveType`, `DriveType`,
/// `IsNetDrive`, and `PathFileExistsW`.
pub(super) unsafe extern "win64" fn SHCheckDiskForMediaW(
    hwnd: HWND,
    punk_enable_modeless: LPVOID,
    path: LPCWSTR,
    _w_func: u32,
) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let Ok(mut wide) = guest::wide(path, MAX_URL_INPUT) else {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    };
    wide.push(0);
    let drive = PathGetDriveNumberW(wide.as_ptr());
    if drive < 0 {
        return FALSE;
    }
    check_disk_for_media_drive(hwnd, punk_enable_modeless, drive)
}

/// `SHLWAPI` ordinal `#374` (`SHCheckDiskForMediaA`, ordinal-only).
///
/// Converts `path` from CP_ACP (capped at `MAX_PATH` units) and delegates to
/// `SHCheckDiskForMediaW`.
pub(super) unsafe extern "win64" fn SHCheckDiskForMediaA(
    hwnd: HWND,
    punk_enable_modeless: LPVOID,
    path: LPCSTR,
    w_func: u32,
) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let Ok(ansi) = guest::ansi(path, MAX_URL_INPUT) else {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    };
    let Ok(mut wide) = string::mb_to_wide(0, 0, &ansi) else {
        return FALSE;
    };
    if wide.len() >= MAX_PATH_CHARS {
        wide.truncate(MAX_PATH_CHARS - 1);
    }
    wide.push(0);
    SHCheckDiskForMediaW(hwnd, punk_enable_modeless, wide.as_ptr(), w_func)
}

fn valid_ext_component(units: &[u16]) -> bool {
    if units.is_empty() || units.len() >= MAX_PATH_CHARS {
        return false;
    }
    if units == [b'.' as u16] || units == [b'.' as u16, b'.' as u16] {
        return false;
    }
    !units
        .iter()
        .any(|&u| u == 0 || u == b'\\' as u16 || u == b'/' as u16)
}

/// `SHLWAPI` ordinal `#411` (`AssocMakeFileExtsToApplicationW`, ordinal-only).
///
/// Historical Windows XP contract: opens or creates
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\<ext>`
/// via `SHGetShellKey(0x6001, ext, app != NULL)` and sets (or deletes when
/// `app == NULL`) its `REG_SZ` `"Application"` value.
pub(super) unsafe extern "win64" fn AssocMakeFileExtsToApplicationW(
    _flags: u32,
    ext: LPCWSTR,
    app: LPCWSTR,
) -> HRESULT {
    if ext.is_null() {
        return E_INVALIDARG;
    }
    let mut ext_w = match guest::wide(ext, MAX_PATH_CHARS) {
        Ok(units) if valid_ext_component(&units) => units,
        Ok(_) => return E_INVALIDARG,
        Err(code) => return guest_str_hr(code),
    };
    ext_w.push(0);

    let app_w = if app.is_null() {
        None
    } else {
        let mut units = match guest::wide(app, MAX_ASSOC_APP_CHARS) {
            Ok(units) => units,
            Err(code) => return guest_str_hr(code),
        };
        units.push(0);
        Some(units)
    };

    let hkey = SHGetShellKey(SHSK_ASSOC_USER, ext_w.as_ptr(), app_w.is_some() as BOOL);
    if hkey.is_null() {
        return hr_from_win32(err::ERROR_FILE_NOT_FOUND);
    }

    let status = if let Some(ref value) = app_w {
        let bytes = (value.len() * size_of::<u16>()) as u32;
        SHSetValueW(
            hkey,
            null(),
            APPLICATION_VALUE_W.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            bytes,
        )
    } else {
        SHDeleteValueW(hkey, null(), APPLICATION_VALUE_W.as_ptr())
    };
    reg::RegCloseKey(hkey);
    hr_from_win32(status)
}

/// `SHLWAPI` ordinal `#412` (`AssocMakeFileExtsToApplicationA`, ordinal-only).
///
/// Historical Windows XP ANSI counterpart to `AssocMakeFileExtsToApplicationW`.
pub(super) unsafe extern "win64" fn AssocMakeFileExtsToApplicationA(
    _flags: u32,
    ext: LPCSTR,
    app: LPCSTR,
) -> HRESULT {
    if ext.is_null() {
        return E_INVALIDARG;
    }
    let ext_a = match guest::ansi(ext, MAX_PATH_CHARS) {
        Ok(bytes) => bytes,
        Err(code) => return guest_str_hr(code),
    };
    let Ok(mut ext_w) = string::mb_to_wide(0, 0, &ext_a) else {
        return E_INVALIDARG;
    };
    if !valid_ext_component(&ext_w) {
        return E_INVALIDARG;
    }
    ext_w.push(0);

    let app_a = if app.is_null() {
        None
    } else {
        let mut bytes = match guest::ansi(app, MAX_ASSOC_APP_CHARS) {
            Ok(bytes) => bytes,
            Err(code) => return guest_str_hr(code),
        };
        bytes.push(0);
        Some(bytes)
    };

    let hkey = SHGetShellKey(SHSK_ASSOC_USER, ext_w.as_ptr(), app_a.is_some() as BOOL);
    if hkey.is_null() {
        return hr_from_win32(err::ERROR_FILE_NOT_FOUND);
    }

    let status = if let Some(ref value) = app_a {
        SHSetValueA(
            hkey,
            null(),
            APPLICATION_VALUE_A.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            value.len() as u32,
        )
    } else {
        SHDeleteValueA(hkey, null(), APPLICATION_VALUE_A.as_ptr())
    };
    reg::RegCloseKey(hkey);
    hr_from_win32(status)
}

/// `SHLWAPI` ordinal `#421` (`SHLoadPersistedDataObject`, ordinal-only).
///
/// Queries `punk` for `IID_IDataObject` and writes the resulting interface
/// pointer to `ppdo`.
pub(super) unsafe extern "win64" fn SHLoadPersistedDataObject(
    punk: LPVOID,
    ppdo: *mut LPVOID,
) -> HRESULT {
    if ppdo.is_null() || !valid_buffer(ppdo, size_of::<LPVOID>(), true) {
        return E_POINTER;
    }
    ppdo.write_unaligned(null_mut());
    if punk.is_null() {
        return E_INVALIDARG;
    }
    if method(punk, 0).is_err() {
        return E_POINTER;
    }
    let mut raw = null_mut();
    let hr = com::com_call_qi(punk, &IID_IDATAOBJECT, &mut raw);
    if hr >= 0 {
        if raw.is_null() || method(raw, 2).is_err() {
            return E_NOINTERFACE;
        }
        if !valid_buffer(ppdo, size_of::<LPVOID>(), true) {
            com::com_call_release(raw);
            return E_POINTER;
        }
        ppdo.write_unaligned(raw);
    }
    hr
}

/// `SHLWAPI` ordinal `#470` (`IUnknown_ProfferServiceOld`, ordinal-only).
///
/// Legacy 5-argument predecessor to `IUnknown_ProfferService` (`#514`) that
/// accepts an explicit service ID `sid_proffer` for locating `IProfferService`
/// via `IUnknown_QueryService(site, sid_proffer, &IID_IProfferService, ...)`,
/// then invokes `IProfferService::ProfferService` (`provider != NULL`) or
/// `IProfferService::RevokeService(*cookie)` (`provider == NULL`).
pub(super) unsafe extern "win64" fn IUnknown_ProfferServiceOld(
    site: LPVOID,
    sid_proffer: *const Guid,
    sid_service: *const Guid,
    provider: LPVOID,
    cookie: *mut u32,
) -> HRESULT {
    if sid_proffer.is_null() || !valid_buffer(sid_proffer, size_of::<Guid>(), false) {
        return E_POINTER;
    }
    if site.is_null() {
        return E_FAIL;
    }
    if method(site, 0).is_err() {
        return E_POINTER;
    }

    let proffer_sid = sid_proffer.read_unaligned();
    let mut raw_proffer = null_mut();
    let qs_hr = IUnknown_QueryService(site, &proffer_sid, &IID_IPROFFER_SERVICE, &mut raw_proffer);
    if qs_hr < 0 {
        return qs_hr;
    }
    if method(raw_proffer, 2).is_err() {
        return E_NOINTERFACE;
    }
    let Some(proffer) = ComPtr::from_raw(raw_proffer) else {
        return E_NOINTERFACE;
    };

    if provider.is_null() {
        if cookie.is_null() || !valid_buffer(cookie, size_of::<u32>(), false) {
            return E_POINTER;
        }
        if method(proffer.as_ptr(), 4).is_err() {
            return E_POINTER;
        }
        let token = cookie.read_unaligned();
        com::com_call_slot_raw(proffer.as_ptr(), 4, &[u64::from(token)])
            .map_or(E_NOTIMPL, |r| r as HRESULT)
    } else {
        if sid_service.is_null()
            || !valid_buffer(sid_service, size_of::<Guid>(), false)
            || cookie.is_null()
            || !valid_buffer(cookie, size_of::<u32>(), true)
        {
            return E_POINTER;
        }
        if method(proffer.as_ptr(), 3).is_err() {
            return E_POINTER;
        }
        let service_sid = sid_service.read_unaligned();
        let mut local_cookie = cookie.read_unaligned();
        let hr = com::com_call_slot_raw(
            proffer.as_ptr(),
            3,
            &[
                (&service_sid as *const Guid) as u64,
                provider as u64,
                (&mut local_cookie as *mut u32) as u64,
            ],
        )
        .map_or(E_NOTIMPL, |r| r as HRESULT);
        if !valid_buffer(cookie, size_of::<u32>(), true) {
            return E_POINTER;
        }
        cookie.write_unaligned(local_cookie);
        hr
    }
}

/// `SHLWAPI` ordinal `#550` (`GetTemplateInfoFromHandle`, ordinal-only).
///
/// Historical Windows XP / Server 2003 contract: queries `GetFileSize`, reads
/// from `file_handle` via `ReadFile`, computes the 16-byte RFC 1321 MD5 digest
/// over the bytes read, and writes the digest to `hash_out` and the file size
/// to `size_out`.
pub(super) unsafe extern "win64" fn GetTemplateInfoFromHandle(
    file_handle: HANDLE,
    hash_out: *mut u8,
    size_out: *mut u32,
) -> HRESULT {
    if hash_out.is_null()
        || !valid_buffer(hash_out, MD5_DIGEST_LEN, true)
        || size_out.is_null()
        || !valid_buffer(size_out, size_of::<u32>(), true)
        || ((hash_out as usize) < (size_out as usize).saturating_add(4)
            && (size_out as usize) < (hash_out as usize).saturating_add(MD5_DIGEST_LEN))
    {
        return E_POINTER;
    }
    if file_handle.is_null() || file_handle == INVALID_HANDLE_VALUE {
        return E_FAIL;
    }

    teb::set_last_error(err::ERROR_SUCCESS);
    let mut high = 0;
    let file_size = file::GetFileSize(file_handle, &mut high);
    if file_size == INVALID_FILE_SIZE && teb::last_error() != err::ERROR_SUCCESS {
        return E_FAIL;
    }
    let byte_len = file_size as usize;
    if high != 0 || byte_len > MAX_TEMPLATE_FILE_BYTES {
        return E_OUTOFMEMORY;
    }

    let mut data = Vec::new();
    if byte_len > 0 {
        if data.try_reserve_exact(byte_len).is_err() {
            return E_OUTOFMEMORY;
        }
        data.resize(byte_len, 0);
    }

    let mut dummy = 0u8;
    let buf_ptr = if byte_len == 0 {
        (&mut dummy as *mut u8).cast()
    } else {
        data.as_mut_ptr().cast()
    };
    let mut bytes_read = 0u32;
    if file::ReadFile(file_handle, buf_ptr, file_size, &mut bytes_read, null_mut()) == FALSE {
        return E_FAIL;
    }

    let mut ctx = [0u8; MD5_CTX_SIZE];
    MD5Init(ctx.as_mut_ptr());
    if bytes_read > 0 {
        MD5Update(ctx.as_mut_ptr(), data.as_ptr(), bytes_read);
    }
    MD5Final(ctx.as_mut_ptr());

    std::ptr::copy_nonoverlapping(
        ctx[MD5_DIGEST_OFFSET..MD5_DIGEST_OFFSET + MD5_DIGEST_LEN].as_ptr(),
        hash_out,
        MD5_DIGEST_LEN,
    );
    size_out.write_unaligned(file_size);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj};
    use crate::kernel32::threads::CloseHandle;
    use crate::strings::{from_wide, to_wide_z};
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};

    const IID_SERVICE_PROVIDER: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
    const IID_IOLEWINDOW: Guid = guid("00000114-0000-0000-c000-000000000046");
    const IID_IOLEINPLACEFRAME: Guid = guid("00000116-0000-0000-c000-000000000046");
    const SID_CUSTOM_PROFFER: Guid = guid("75a01001-2233-4455-8899-aabbccddeeff");
    const SID_SAMPLE_SERVICE: Guid = guid("75a01002-2233-4455-8899-aabbccddeeff");

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const CREATE_ALWAYS: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const FILE_BEGIN: u32 = 0;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn links75_ordinals_stay_ordinal_only() {
        let cases: [(u16, &str, *const ()); 9] = [
            (
                296,
                "CreateURLFileContentsW",
                CreateURLFileContentsW as *const (),
            ),
            (
                297,
                "CreateURLFileContentsA",
                CreateURLFileContentsA as *const (),
            ),
            (
                374,
                "SHCheckDiskForMediaA",
                SHCheckDiskForMediaA as *const (),
            ),
            (
                375,
                "SHCheckDiskForMediaW",
                SHCheckDiskForMediaW as *const (),
            ),
            (
                411,
                "AssocMakeFileExtsToApplicationW",
                AssocMakeFileExtsToApplicationW as *const (),
            ),
            (
                412,
                "AssocMakeFileExtsToApplicationA",
                AssocMakeFileExtsToApplicationA as *const (),
            ),
            (
                421,
                "SHLoadPersistedDataObject",
                SHLoadPersistedDataObject as *const (),
            ),
            (
                470,
                "IUnknown_ProfferServiceOld",
                IUnknown_ProfferServiceOld as *const (),
            ),
            (
                550,
                "GetTemplateInfoFromHandle",
                GetTemplateInfoFromHandle as *const (),
            ),
        ];
        for (ord, hidden, ptr) in cases {
            assert_eq!(
                crate::lookup_ordinal("shlwapi.dll", ord),
                Some(ptr),
                "ord #{ord}"
            );
            assert!(crate::lookup("shlwapi.dll", hidden).is_none(), "{hidden}");
            assert!(
                crate::lookup("shlwapi.dll", &format!("#{ord}")).is_none(),
                "#{ord}"
            );
        }
    }

    #[test]
    fn create_url_file_contents_formats_ascii_and_utf7_and_round_trips_ini() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Negative paths: NULL URL, bad pointers.
            let mut out_sentinel = 0x1234usize as LPSTR;
            assert_eq!(CreateURLFileContentsW(null(), &mut out_sentinel), E_INVALIDARG);
            assert_eq!(out_sentinel, 0x1234usize as LPSTR);
            assert_eq!(CreateURLFileContentsA(null(), &mut out_sentinel), E_INVALIDARG);
            assert_eq!(out_sentinel, 0x1234usize as LPSTR);

            let ok_w = to_wide_z("https://example.test/path?q=1");
            assert_eq!(CreateURLFileContentsW(ok_w.as_ptr(), 1usize as *mut LPSTR), E_POINTER);
            assert_eq!(
                CreateURLFileContentsA(b"https://example.test/\0".as_ptr(), 1usize as *mut LPSTR),
                E_POINTER
            );
            assert_eq!(CreateURLFileContentsW(1usize as LPCWSTR, &mut out_sentinel), E_POINTER);
            assert!(out_sentinel.is_null());
            out_sentinel = 0x5678usize as LPSTR;
            assert_eq!(CreateURLFileContentsA(1usize as LPCSTR, &mut out_sentinel), E_POINTER);
            assert!(out_sentinel.is_null());

            // 7-bit-clean W + size query + unaligned output slot.
            let expected_ascii = "[InternetShortcut]\r\nURL=https://example.test/path?q=1\r\n";
            assert_eq!(
                CreateURLFileContentsW(ok_w.as_ptr(), null_mut()),
                expected_ascii.len() as HRESULT
            );
            let mut raw_out = [0xabu8; 1 + size_of::<LPSTR>() + 1];
            let hr = CreateURLFileContentsW(
                ok_w.as_ptr(),
                raw_out.as_mut_ptr().add(1).cast::<LPSTR>(),
            );
            assert_eq!(hr, expected_ascii.len() as HRESULT);
            assert_eq!(raw_out[0], 0xab);
            assert_eq!(raw_out[raw_out.len() - 1], 0xab);
            let ptr = raw_out.as_ptr().add(1).cast::<LPSTR>().read_unaligned();
            assert!(!ptr.is_null());
            let got = std::slice::from_raw_parts(ptr, expected_ascii.len());
            assert_eq!(got, expected_ascii.as_bytes());
            assert_eq!(ptr.add(expected_ascii.len()).read(), 0);
            assert!(memory::GlobalFree(ptr.cast()).is_null());

            // 7-bit-clean A with unaligned input.
            let mut raw_in = [0xcdu8; 1 + 23 + 1];
            let url_a = b"https://a.example/test\0";
            raw_in[1..1 + url_a.len()].copy_from_slice(url_a);
            let mut ptr_a = null_mut();
            let expected_a = "[InternetShortcut]\r\nURL=https://a.example/test\r\n";
            assert_eq!(
                CreateURLFileContentsA(raw_in.as_ptr().add(1), &mut ptr_a),
                expected_a.len() as HRESULT
            );
            assert!(!ptr_a.is_null());
            assert_eq!(
                std::slice::from_raw_parts(ptr_a, expected_a.len()),
                expected_a.as_bytes()
            );
            assert_eq!(ptr_a.add(expected_a.len()).read(), 0);
            assert!(memory::GlobalFree(ptr_a.cast()).is_null());

            // Non-7-bit-clean W emits [InternetShortcut], [.A], and [.W] UTF-7,
            // and round-trips through SHGetIniStringUTF7W (#473).
            let unicode_url = "https://example.test/caf\u{00e9}/\u{65e5}\u{672c}";
            let uni_w = to_wide_z(unicode_url);
            let mut ptr_u = null_mut();
            let hr_u = CreateURLFileContentsW(uni_w.as_ptr(), &mut ptr_u);
            assert!(hr_u > 0 && !ptr_u.is_null());
            let bytes_u = std::slice::from_raw_parts(ptr_u, hr_u as usize);
            let text_u = String::from_utf8_lossy(bytes_u);
            assert!(text_u.contains("[InternetShortcut]\r\nURL="));
            assert!(text_u.contains("[InternetShortcut.A]\r\nURL="));
            assert!(text_u.contains("[InternetShortcut.W]\r\nURL="));

            let dir = std::env::temp_dir().join(format!("port-links75-url-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\Links75Url", &dir);
            let url_file = dir.join("sample.url");
            std::fs::write(&url_file, bytes_u).unwrap();
            assert!(memory::GlobalFree(ptr_u.cast()).is_null());

            let ini_path = to_wide_z(r"Q:\Links75Url\sample.url");
            let mut decoded = [0u16; 256];
            let n = super::super::property::SHGetIniStringUTF7W(
                to_wide_z("InternetShortcut").as_ptr(),
                to_wide_z("@URL").as_ptr(),
                decoded.as_mut_ptr(),
                decoded.len() as u32,
                ini_path.as_ptr(),
            );
            assert_eq!(n as usize, unicode_url.encode_utf16().count());
            assert_eq!(from_wide(decoded.as_ptr()), unicode_url);

            // Non-7-bit ANSI (CP1252 0xe9 = é) also produces [.A] and [.W].
            let ansi_non_ascii = b"https://example.test/caf\xe9\0";
            let mut ptr_na = null_mut();
            let hr_na = CreateURLFileContentsA(ansi_non_ascii.as_ptr(), &mut ptr_na);
            assert!(hr_na > 0 && !ptr_na.is_null());
            let bytes_na = std::slice::from_raw_parts(ptr_na, hr_na as usize);
            let text_na = String::from_utf8_lossy(bytes_na);
            assert!(text_na.contains("[InternetShortcut.A]\r\nURL="));
            assert!(text_na.contains("[InternetShortcut.W]\r\nURL="));
            assert!(memory::GlobalFree(ptr_na.cast()).is_null());

            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    struct MockModelessState {
        calls: AtomicU32,
        last_enable: AtomicI32,
        disabled_seen: AtomicU32,
        enabled_seen: AtomicU32,
    }
    static MODELESS_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

    unsafe extern "win64" fn modeless_qi(
        this: *mut ComObj<MockModelessState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IOLEWINDOW, IID_IOLEINPLACEFRAME])
    }

    unsafe extern "win64" fn modeless_enable(
        this: *mut ComObj<MockModelessState>,
        enable: BOOL,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        st.calls.fetch_add(1, Ordering::SeqCst);
        st.last_enable.store(enable, Ordering::SeqCst);
        if enable == FALSE {
            st.disabled_seen.fetch_add(1, Ordering::SeqCst);
        } else {
            st.enabled_seen.fetch_add(1, Ordering::SeqCst);
        }
        S_OK
    }

    unsafe extern "win64" fn dummy_slot(_this: LPVOID) -> HRESULT {
        E_NOTIMPL
    }

    #[test]
    fn check_disk_for_media_checks_mounted_and_missing_drives() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("port-links75-media-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\", &dir);

        unsafe {
            // Negative inputs: NULL, invalid pointers, UNC, relative, empty.
            assert_eq!(SHCheckDiskForMediaW(null_mut(), null_mut(), null(), 0), FALSE);
            assert_eq!(SHCheckDiskForMediaA(null_mut(), null_mut(), null(), 0), FALSE);
            assert_eq!(
                SHCheckDiskForMediaW(null_mut(), null_mut(), 1usize as LPCWSTR, 0),
                FALSE
            );
            assert_eq!(
                SHCheckDiskForMediaA(null_mut(), null_mut(), 1usize as LPCSTR, 0),
                FALSE
            );
            assert_eq!(
                SHCheckDiskForMediaW(null_mut(), null_mut(), to_wide_z(r"\\srv\share\a").as_ptr(), 0),
                FALSE
            );
            assert_eq!(
                SHCheckDiskForMediaA(null_mut(), null_mut(), b"relative\\file.txt\0".as_ptr(), 0),
                FALSE
            );

            // Positive: mounted drive Q:\ (even when leaf file does not exist).
            let mut raw_w = [0xa5u8; 1 + 64];
            let q_path = to_wide_z(r"Q:\missing_leaf\file.dat");
            std::ptr::copy_nonoverlapping(
                q_path.as_ptr().cast::<u8>(),
                raw_w.as_mut_ptr().add(1),
                q_path.len() * 2,
            );
            assert_eq!(
                SHCheckDiskForMediaW(null_mut(), null_mut(), raw_w.as_ptr().add(1).cast(), 1),
                TRUE
            );
            assert_eq!(
                SHCheckDiskForMediaA(null_mut(), null_mut(), b"q:\\another.dat\0".as_ptr(), 2),
                TRUE
            );

            // Unmounted drive: pick an unused drive letter from GetLogicalDrives().
            let mask = file::GetLogicalDrives();
            if let Some(unused) = (3..26).rev().find(|&i| (mask & (1u32 << i)) == 0) {
                let letter = (b'A' + unused as u8) as char;
                let missing_w = to_wide_z(&format!("{letter}:\\file.bin"));
                let missing_a = format!("{letter}:\\file.bin\0");
                assert_eq!(
                    SHCheckDiskForMediaW(null_mut(), null_mut(), missing_w.as_ptr(), 0),
                    FALSE
                );
                assert_eq!(
                    SHCheckDiskForMediaA(null_mut(), null_mut(), missing_a.as_ptr(), 0),
                    FALSE
                );

                // With non-null HWND and IOleInPlaceFrame site, modeless callback brackets FALSE->TRUE.
                let vtbl = register_vtable_once(&MODELESS_VTBL, || {
                    [
                        modeless_qi as *const () as usize,
                        com_add_ref::<MockModelessState> as *const () as usize,
                        com_release::<MockModelessState> as *const () as usize,
                        dummy_slot as *const () as usize,
                        dummy_slot as *const () as usize,
                        dummy_slot as *const () as usize,
                        dummy_slot as *const () as usize,
                        dummy_slot as *const () as usize,
                        dummy_slot as *const () as usize,
                        dummy_slot as *const () as usize,
                        dummy_slot as *const () as usize,
                        dummy_slot as *const () as usize,
                        dummy_slot as *const () as usize,
                        modeless_enable as *const () as usize,
                        dummy_slot as *const () as usize,
                    ]
                });
                let site = ComObj::new(
                    vtbl,
                    MockModelessState {
                        calls: AtomicU32::new(0),
                        last_enable: AtomicI32::new(-1),
                        disabled_seen: AtomicU32::new(0),
                        enabled_seen: AtomicU32::new(0),
                    },
                );
                assert_eq!(
                    SHCheckDiskForMediaW(
                        0x1234usize as HWND,
                        site.cast(),
                        missing_w.as_ptr(),
                        0
                    ),
                    FALSE
                );
                let st = ComObj::inner(site);
                assert_eq!(st.calls.load(Ordering::SeqCst), 2);
                assert_eq!(st.disabled_seen.load(Ordering::SeqCst), 1);
                assert_eq!(st.enabled_seen.load(Ordering::SeqCst), 1);
                assert_eq!(st.last_enable.load(Ordering::SeqCst), TRUE);
                com_release(site);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn assoc_make_file_exts_to_application_round_trips_and_deletes() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
        let ext_w_str = ".links75w";
        let ext_a_str = ".links75a";
        let ext_w = to_wide_z(ext_w_str);
        let app_w = to_wide_z("Links75AppW.exe");
        let reg_w = to_wide_z(&format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext_w_str}"
        ));
        let reg_a = to_wide_z(&format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext_a_str}"
        ));

        unsafe {
            let _ = reg::RegDeleteTreeW(HKCU, reg_w.as_ptr());
            let _ = reg::RegDeleteTreeW(HKCU, reg_a.as_ptr());

            // Negative checks.
            assert_eq!(AssocMakeFileExtsToApplicationW(0, null(), app_w.as_ptr()), E_INVALIDARG);
            assert_eq!(
                AssocMakeFileExtsToApplicationA(0, null(), b"App.exe\0".as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                AssocMakeFileExtsToApplicationW(0, to_wide_z(r"bad\ext").as_ptr(), app_w.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                AssocMakeFileExtsToApplicationW(0, 1usize as LPCWSTR, app_w.as_ptr()),
                E_POINTER
            );
            assert_eq!(
                AssocMakeFileExtsToApplicationW(0, ext_w.as_ptr(), 1usize as LPCWSTR),
                E_POINTER
            );
            assert_eq!(
                AssocMakeFileExtsToApplicationA(0, 1usize as LPCSTR, null()),
                E_POINTER
            );
            assert_eq!(
                AssocMakeFileExtsToApplicationA(0, b".links75a\0".as_ptr(), 1usize as LPCSTR),
                E_POINTER
            );
            // Deleting before key exists fails with HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND).
            assert_eq!(
                AssocMakeFileExtsToApplicationW(0, ext_w.as_ptr(), null()),
                hr_from_win32(err::ERROR_FILE_NOT_FOUND)
            );

            // Positive W set + verify via real consumer SKGetValueW (#516).
            assert_eq!(AssocMakeFileExtsToApplicationW(0, ext_w.as_ptr(), app_w.as_ptr()), S_OK);
            let mut ty = 0u32;
            let mut buf = [0u16; 64];
            let mut cb = (buf.len() * 2) as u32;
            assert_eq!(
                super::super::wine_shell_key::SKGetValueW(
                    SHSK_ASSOC_USER,
                    ext_w.as_ptr(),
                    APPLICATION_VALUE_W.as_ptr(),
                    &mut ty,
                    buf.as_mut_ptr().cast(),
                    &mut cb,
                ),
                S_OK
            );
            assert_eq!(ty, REG_SZ);
            assert_eq!(from_wide(buf.as_ptr()), "Links75AppW.exe");

            // Positive W delete (app == NULL).
            assert_eq!(AssocMakeFileExtsToApplicationW(0, ext_w.as_ptr(), null()), S_OK);
            cb = (buf.len() * 2) as u32;
            assert!(
                super::super::wine_shell_key::SKGetValueW(
                    SHSK_ASSOC_USER,
                    ext_w.as_ptr(),
                    APPLICATION_VALUE_W.as_ptr(),
                    &mut ty,
                    buf.as_mut_ptr().cast(),
                    &mut cb,
                ) < 0
            );

            // Positive A with unaligned inputs + verify via SKGetValueW + delete.
            let mut raw_ext = [0xeeu8; 1 + 10 + 1];
            raw_ext[1..11].copy_from_slice(b".links75a\0");
            let mut raw_app = [0xddu8; 1 + 16 + 1];
            raw_app[1..17].copy_from_slice(b"Links75AppA.exe\0");
            assert_eq!(
                AssocMakeFileExtsToApplicationA(0, raw_ext.as_ptr().add(1), raw_app.as_ptr().add(1)),
                S_OK
            );
            let ext_a_w = to_wide_z(ext_a_str);
            cb = (buf.len() * 2) as u32;
            assert_eq!(
                super::super::wine_shell_key::SKGetValueW(
                    SHSK_ASSOC_USER,
                    ext_a_w.as_ptr(),
                    APPLICATION_VALUE_W.as_ptr(),
                    &mut ty,
                    buf.as_mut_ptr().cast(),
                    &mut cb,
                ),
                S_OK
            );
            assert_eq!(ty, REG_SZ);
            assert_eq!(from_wide(buf.as_ptr()), "Links75AppA.exe");
            assert_eq!(
                AssocMakeFileExtsToApplicationA(0, raw_ext.as_ptr().add(1), null()),
                S_OK
            );

            let _ = reg::RegDeleteTreeW(HKCU, reg_w.as_ptr());
            let _ = reg::RegDeleteTreeW(HKCU, reg_a.as_ptr());
        }
    }

    struct MockDataObjState {
        supports_data_object: bool,
        qi_calls: AtomicU32,
        query_get_data_calls: AtomicU32,
    }
    static DATAOBJ_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

    unsafe extern "win64" fn dataobj_qi(
        this: *mut ComObj<MockDataObjState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        st.qi_calls.fetch_add(1, Ordering::SeqCst);
        if st.supports_data_object {
            qi_helper(this, iid, out, &[IID_IDATAOBJECT])
        } else {
            qi_helper(this, iid, out, &[])
        }
    }

    unsafe extern "win64" fn dataobj_query_get_data(
        this: *mut ComObj<MockDataObjState>,
        _fmt: LPVOID,
    ) -> HRESULT {
        ComObj::inner(this)
            .query_get_data_calls
            .fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    #[test]
    fn load_persisted_data_object_queries_idataobject_and_checks_buffers() {
        unsafe {
            assert_eq!(SHLoadPersistedDataObject(null_mut(), null_mut()), E_POINTER);
            assert_eq!(
                SHLoadPersistedDataObject(null_mut(), 1usize as *mut LPVOID),
                E_POINTER
            );
            let mut out = 0xdeadusize as LPVOID;
            assert_eq!(SHLoadPersistedDataObject(null_mut(), &mut out), E_INVALIDARG);
            assert!(out.is_null());
            out = 0xbeefusize as LPVOID;
            assert_eq!(
                SHLoadPersistedDataObject(1usize as LPVOID, &mut out),
                E_POINTER
            );
            assert!(out.is_null());

            let vtbl = register_vtable_once(&DATAOBJ_VTBL, || {
                [
                    dataobj_qi as *const () as usize,
                    com_add_ref::<MockDataObjState> as *const () as usize,
                    com_release::<MockDataObjState> as *const () as usize,
                    dummy_slot as *const () as usize, // GetData
                    dummy_slot as *const () as usize, // GetDataHere
                    dataobj_query_get_data as *const () as usize, // QueryGetData
                ]
            });

            let good = ComObj::new(
                vtbl,
                MockDataObjState {
                    supports_data_object: true,
                    qi_calls: AtomicU32::new(0),
                    query_get_data_calls: AtomicU32::new(0),
                },
            );
            let mut raw_out = [0x5au8; 1 + size_of::<LPVOID>() + 1];
            assert_eq!(
                SHLoadPersistedDataObject(
                    good.cast(),
                    raw_out.as_mut_ptr().add(1).cast::<LPVOID>()
                ),
                S_OK
            );
            assert_eq!(raw_out[0], 0x5a);
            assert_eq!(raw_out[raw_out.len() - 1], 0x5a);
            let loaded = raw_out.as_ptr().add(1).cast::<LPVOID>().read_unaligned();
            assert_eq!(loaded, good.cast());
            assert_eq!(ComObj::inner(good).qi_calls.load(Ordering::SeqCst), 1);
            // Invoke real IDataObject::QueryGetData (slot 5) on returned interface.
            assert_eq!(com::com_call_slot(loaded, 5, 0, 0, 0), S_OK);
            assert_eq!(
                ComObj::inner(good).query_get_data_calls.load(Ordering::SeqCst),
                1
            );
            assert_eq!(com::com_call_release(loaded), 1);
            assert_eq!(com_release(good), 0);

            let plain = ComObj::new(
                vtbl,
                MockDataObjState {
                    supports_data_object: false,
                    qi_calls: AtomicU32::new(0),
                    query_get_data_calls: AtomicU32::new(0),
                },
            );
            out = 0x7777usize as LPVOID;
            assert_eq!(SHLoadPersistedDataObject(plain.cast(), &mut out), E_NOINTERFACE);
            assert!(out.is_null());
            assert_eq!(com_release(plain), 0);
        }
    }

    struct MockProfferState {
        proffer_calls: AtomicU32,
        revoke_calls: AtomicU32,
        last_sid_data1: AtomicU32,
        last_provider: AtomicU32,
        last_revoked_cookie: AtomicU32,
        next_cookie: AtomicU32,
    }
    struct MockSiteState {
        expected_proffer_sid: Guid,
        proffer: *mut ComObj<MockProfferState>,
        qs_calls: AtomicU32,
    }
    static PROFFER_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    static SITE_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "win64" fn proffer_qi(
        this: *mut ComObj<MockProfferState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IPROFFER_SERVICE])
    }

    unsafe extern "win64" fn proffer_service_fn(
        this: *mut ComObj<MockProfferState>,
        sid: *const Guid,
        psp: LPVOID,
        cookie: *mut u32,
    ) -> HRESULT {
        if sid.is_null() || cookie.is_null() {
            return E_POINTER;
        }
        let st = ComObj::inner(this);
        st.proffer_calls.fetch_add(1, Ordering::SeqCst);
        st.last_sid_data1
            .store(sid.read_unaligned().d1, Ordering::SeqCst);
        st.last_provider
            .store(psp as usize as u32, Ordering::SeqCst);
        let assigned = st.next_cookie.fetch_add(1, Ordering::SeqCst);
        cookie.write_unaligned(assigned);
        S_OK
    }

    unsafe extern "win64" fn revoke_service_fn(
        this: *mut ComObj<MockProfferState>,
        cookie: u32,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        st.revoke_calls.fetch_add(1, Ordering::SeqCst);
        st.last_revoked_cookie.store(cookie, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "win64" fn site_qi(
        this: *mut ComObj<MockSiteState>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_SERVICE_PROVIDER])
    }

    unsafe extern "win64" fn site_query_service(
        this: *mut ComObj<MockSiteState>,
        sid: *const Guid,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        let st = ComObj::inner(this);
        st.qs_calls.fetch_add(1, Ordering::SeqCst);
        if sid.is_null() || iid.is_null() {
            return E_INVALIDARG;
        }
        if sid.read_unaligned() == st.expected_proffer_sid
            && iid.read_unaligned() == IID_IPROFFER_SERVICE
        {
            ComObj::add_ref(st.proffer);
            out.write_unaligned(st.proffer.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    #[test]
    fn proffer_service_old_routes_custom_proffer_sid_proffer_and_revoke() {
        unsafe {
            let mut cookie = 0u32;
            assert_eq!(
                IUnknown_ProfferServiceOld(
                    null_mut(),
                    &SID_CUSTOM_PROFFER,
                    &SID_SAMPLE_SERVICE,
                    null_mut(),
                    &mut cookie,
                ),
                E_FAIL
            );
            assert_eq!(
                IUnknown_ProfferServiceOld(
                    1usize as LPVOID,
                    &SID_CUSTOM_PROFFER,
                    &SID_SAMPLE_SERVICE,
                    null_mut(),
                    &mut cookie,
                ),
                E_POINTER
            );
            assert_eq!(
                IUnknown_ProfferServiceOld(
                    null_mut(),
                    null(),
                    &SID_SAMPLE_SERVICE,
                    null_mut(),
                    &mut cookie,
                ),
                E_POINTER
            );

            let proffer_vtbl = register_vtable_once(&PROFFER_VTBL, || {
                [
                    proffer_qi as *const () as usize,
                    com_add_ref::<MockProfferState> as *const () as usize,
                    com_release::<MockProfferState> as *const () as usize,
                    proffer_service_fn as *const () as usize,
                    revoke_service_fn as *const () as usize,
                ]
            });
            let site_vtbl = register_vtable_once(&SITE_VTBL, || {
                [
                    site_qi as *const () as usize,
                    com_add_ref::<MockSiteState> as *const () as usize,
                    com_release::<MockSiteState> as *const () as usize,
                    site_query_service as *const () as usize,
                ]
            });

            let proffer = ComObj::new(
                proffer_vtbl,
                MockProfferState {
                    proffer_calls: AtomicU32::new(0),
                    revoke_calls: AtomicU32::new(0),
                    last_sid_data1: AtomicU32::new(0),
                    last_provider: AtomicU32::new(0),
                    last_revoked_cookie: AtomicU32::new(0),
                    next_cookie: AtomicU32::new(0x7501),
                },
            );
            let site = ComObj::new(
                site_vtbl,
                MockSiteState {
                    expected_proffer_sid: SID_CUSTOM_PROFFER,
                    proffer,
                    qs_calls: AtomicU32::new(0),
                },
            );

            // Wrong proffer SID fails with E_NOINTERFACE.
            assert_eq!(
                IUnknown_ProfferServiceOld(
                    site.cast(),
                    &IID_IPROFFER_SERVICE,
                    &SID_SAMPLE_SERVICE,
                    site.cast(),
                    &mut cookie,
                ),
                E_NOINTERFACE
            );

            // Positive ProfferService with odd-aligned GUIDs and cookie.
            let mut raw_proffer_sid = [0x11u8; 1 + size_of::<Guid>() + 1];
            raw_proffer_sid
                .as_mut_ptr()
                .add(1)
                .cast::<Guid>()
                .write_unaligned(SID_CUSTOM_PROFFER);
            let mut raw_service_sid = [0x22u8; 1 + size_of::<Guid>() + 1];
            raw_service_sid
                .as_mut_ptr()
                .add(1)
                .cast::<Guid>()
                .write_unaligned(SID_SAMPLE_SERVICE);
            let mut raw_cookie = [0x33u8; 1 + size_of::<u32>() + 1];
            raw_cookie.as_mut_ptr().add(1).cast::<u32>().write_unaligned(0);

            assert_eq!(
                IUnknown_ProfferServiceOld(
                    site.cast(),
                    raw_proffer_sid.as_ptr().add(1).cast(),
                    raw_service_sid.as_ptr().add(1).cast(),
                    site.cast(),
                    raw_cookie.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!(raw_cookie[0], 0x33);
            assert_eq!(raw_cookie[raw_cookie.len() - 1], 0x33);
            let got_cookie = raw_cookie.as_ptr().add(1).cast::<u32>().read_unaligned();
            assert_eq!(got_cookie, 0x7501);
            let pst = ComObj::inner(proffer);
            assert_eq!(pst.proffer_calls.load(Ordering::SeqCst), 1);
            assert_eq!(pst.last_sid_data1.load(Ordering::SeqCst), SID_SAMPLE_SERVICE.d1);
            assert_eq!(pst.last_provider.load(Ordering::SeqCst), site as usize as u32);

            // Positive RevokeService (provider == NULL) reads unaligned cookie without clearing it.
            assert_eq!(
                IUnknown_ProfferServiceOld(
                    site.cast(),
                    raw_proffer_sid.as_ptr().add(1).cast(),
                    null(),
                    null_mut(),
                    raw_cookie.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!(pst.revoke_calls.load(Ordering::SeqCst), 1);
            assert_eq!(pst.last_revoked_cookie.load(Ordering::SeqCst), 0x7501);
            assert_eq!(
                raw_cookie.as_ptr().add(1).cast::<u32>().read_unaligned(),
                0x7501
            );

            // Null cookie rejected cleanly and proffer reference still released.
            assert_eq!(
                IUnknown_ProfferServiceOld(
                    site.cast(),
                    &SID_CUSTOM_PROFFER,
                    &SID_SAMPLE_SERVICE,
                    site.cast(),
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                IUnknown_ProfferServiceOld(
                    site.cast(),
                    &SID_CUSTOM_PROFFER,
                    null(),
                    null_mut(),
                    null_mut(),
                ),
                E_POINTER
            );

            assert_eq!(ComObj::inner(site).qs_calls.load(Ordering::SeqCst), 5);
            assert_eq!(com_release(site), 0);
            assert_eq!(com_release(proffer), 0);
        }
    }

    #[test]
    fn get_template_info_from_handle_hashes_file_md5_and_size() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("port-links75-tpl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\Links75Tpl", &dir);

        unsafe {
            let mut hash = [0u8; 16];
            let mut size = 0u32;
            assert_eq!(
                GetTemplateInfoFromHandle(INVALID_HANDLE_VALUE, null_mut(), &mut size),
                E_POINTER
            );
            assert_eq!(
                GetTemplateInfoFromHandle(INVALID_HANDLE_VALUE, hash.as_mut_ptr(), null_mut()),
                E_POINTER
            );
            assert_eq!(
                GetTemplateInfoFromHandle(INVALID_HANDLE_VALUE, hash.as_mut_ptr(), &mut size),
                E_FAIL
            );
            assert_eq!(
                GetTemplateInfoFromHandle(null_mut(), hash.as_mut_ptr(), &mut size),
                E_FAIL
            );

            // Create template file containing "message digest" (RFC 1321 test vector).
            let path = to_wide_z(r"Q:\Links75Tpl\folder.htt");
            let h = file::CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            let payload = b"message digest";
            let mut written = 0u32;
            assert_eq!(
                file::WriteFile(
                    h,
                    payload.as_ptr().cast(),
                    payload.len() as u32,
                    &mut written,
                    null_mut(),
                ),
                TRUE
            );
            assert_eq!(written as usize, payload.len());
            assert_eq!(file::SetFilePointer(h, 0, null_mut(), FILE_BEGIN), 0);

            // Unaligned outputs with canary bytes.
            let mut raw_hash = [0x99u8; 1 + 16 + 1];
            let mut raw_size = [0x77u8; 1 + 4 + 1];
            assert_eq!(
                GetTemplateInfoFromHandle(
                    h,
                    raw_hash.as_mut_ptr().add(1),
                    raw_size.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!(raw_hash[0], 0x99);
            assert_eq!(raw_hash[17], 0x99);
            assert_eq!(raw_size[0], 0x77);
            assert_eq!(raw_size[5], 0x77);
            let expected_md5: [u8; 16] = [
                0xf9, 0x6b, 0x69, 0x7d, 0x7c, 0xb7, 0x93, 0x8d, 0x52, 0x5a, 0x2f, 0x31, 0xaa, 0xf1,
                0x61, 0xd0,
            ];
            assert_eq!(&raw_hash[1..17], &expected_md5);
            assert_eq!(
                raw_size.as_ptr().add(1).cast::<u32>().read_unaligned(),
                payload.len() as u32
            );
            assert_eq!(CloseHandle(h), TRUE);

            // Empty file -> RFC 1321 MD5 of "" and size 0.
            let empty_path = to_wide_z(r"Q:\Links75Tpl\empty.htt");
            let he = file::CreateFileW(
                empty_path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(he, INVALID_HANDLE_VALUE);
            assert_eq!(
                GetTemplateInfoFromHandle(he, hash.as_mut_ptr(), &mut size),
                S_OK
            );
            let empty_md5: [u8; 16] = [
                0xd4, 0x1d, 0x8c, 0xd9, 0x8f, 0x00, 0xb2, 0x04, 0xe9, 0x80, 0x09, 0x98, 0xec, 0xf8,
                0x42, 0x7e,
            ];
            assert_eq!(hash, empty_md5);
            assert_eq!(size, 0);
            assert_eq!(CloseHandle(he), TRUE);

            // Closed handle fails cleanly.
            let reopened = file::CreateFileW(
                path.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(reopened, INVALID_HANDLE_VALUE);
            assert_eq!(CloseHandle(reopened), TRUE);
            assert_eq!(
                GetTemplateInfoFromHandle(reopened, hash.as_mut_ptr(), &mut size),
                E_FAIL
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
