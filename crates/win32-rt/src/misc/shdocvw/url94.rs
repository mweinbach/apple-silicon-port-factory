//! Verified historical retail `shdocvw.dll` ordinal-only (`-noname`) URL,
//! PIDL, and link-safety exports:
//! - `#143` `ILIsWeb`
//! - `#153` `IsURLChild`
//! - `#172` `IURLQualify`
//! - `#183` `SHMapNbspToSp`
//! - `#198` `IsErrorUrl`
//! - `#210` `UrlHitsNetW`
//! - `#226` `IEIsLinkSafe`
//!
//! # Retail ABI and behavioral verification
//! Verified via read-only PE/PDB inspection and disassembly against historical
//! retail Microsoft `shdocvw.dll` images and matching CodeView RSDS PDBs from
//! Microsoft Symbol Server (MSF GUID/Age + `OMAP_FROM_SRC` verified):
//! - Windows XP SP3 `shdocvw.dll` 6.0.2900.5512 (`4802A110171000`, SHA-256
//!   `b113e03877ff2073abac1a7df53a575f15915438c5eb10401ffef7caaea902bc`),
//!   `shdocvw.pdb` (`709A33A5D8EE48BB8A437827FE342C0C2`, SHA-256
//!   `79e4b5934a944fc200a56819e6f45b0afc2563a586b12cae14b74f79f2a7f1d4`):
//!   - `#143` `0xb6f02` (`_ILIsWeb@4`) -> `_IsURLChild(pidl, TRUE)`,
//!     `_ILIsRooted(pidl)`, `SHLWAPI.#334` (`SHGetPathFromIDListW`),
//!     `PathIsContentTypeW(path, L"text/html" | L"text/xml")`.
//!   - `#153` `0x1590c` (`_IsURLChild@8`) -> `_FindUrlChild` (`0x1592b`,
//!     cold `0x26fc6`/`0x27f56`) -> `_IsValidUrlID` (`0x17b86`, cold `0x3f845`)
//!     -> `_IsValidDelegateID` (`0x17c4f`).
//!   - `#172` `0x25ea6` (`_IURLQualify@20`) -> `_IURLQualifyWithContext@28`
//!     (`0x22c88`, cold `0x22f2b`/`0x30524`/`0x413a1`), `ApplyURLSearch`
//!     (`0xb1b84`), `TryURLSearchHooks` (`0xb19b6`), `InvokeURLSearchHook`
//!     (`0xb18ee`), `InitURLSearchHooks` (`0xb1a8c`).
//!   - `#183` `0xb647b` (`_SHMapNbspToSp@12`): replaces `U+00A0` with `0x0020`
//!     and converts via `WideCharToMultiByte(CP_ACP, ...)` only when at least
//!     one NBSP was mapped.
//!   - `#198` `0x226d0` (`_IsErrorUrl@4`, cold `0x3c5b6`): case-sensitive
//!     `L"res://"` prefix, scans to first `'/'`, and matches the 16-entry
//!     error-page table at `0x7e36b0c4` (14 distinct filenames) via `StrCmpNW`.
//!   - `#210` `0x32ed9` (`_UrlHitsNetW@4`) -> `_GetUrlSchemeW@4` (`0x21da0`,
//!     cold `0x22354`) + `CoInternetQueryInfo(..., QUERY_USES_NETWORK = 8, ...)`.
//!   - `#226` `0xb88bf` (`_IEIsLinkSafe@12`) -> `_IsURLChild(pidl, FALSE)`,
//!     `GetUrlSchemeFromPidl` (`0xb8862`), checking `URL_SCHEME_JAVASCRIPT`
//!     (`15`) and `URL_SCHEME_VBSCRIPT` (`16`).
//! - Windows Server 2003 SP2 `shdocvw.dll` 6.0.3790.3959 (`45D70ABA173000`,
//!   SHA-256 `891fb47c41487825c1fefe7411ac74f7264aa47da8ab51c2c52e45ffd8d54f83`),
//!   `shdocvw.pdb` (`85A40D0BFA594E1AB6A9592CD4FDBFA82`, SHA-256
//!   `87f0df1ac338cbe220f11b2102ea9d0f609077ff1d702982ef91cea5efa0baf7`):
//!   - `#143` `0x21a9b` (cold `0x5ff00`), `#153` `0x181e3` (cold `0x2ba77`),
//!     `#172` `0x17f1e` (`_IURLQualifyWithContext@28` `0x17de3`, cold `0x14f50`/
//!     `0x5ef00`), `#183` `0xbd4ea`, `#198` `0x3048d` (cold `0x37bc6`, table
//!     at `0x77a5ce3c`, adds early `FALSE` guard when no `'/'` follows `res://`),
//!     `#210` `0x33c01`, `#226` `0xbed82`.
//!
//! # Scope and limitations
//! - Strictly guest-local: operates only on validated guest memory, guest
//!   registry (`HKCU`/`HKLM`/`HKCR`), guest COM objects, and guest `urlmon` /
//!   `shlwapi` / `shell32` providers with zero external network connections or
//!   host mutations.
//! - `#226` (`IEIsLinkSafe`) handles `javascript:` and `vbscript:` URL PIDLs
//!   non-interactively by returning `FALSE`, matching the safe `MB_DEFBUTTON2`
//!   (`IDNO`) default of retail's `MLShellMessageBox(..., 0x134)` prompt.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::{com_call_qi, com_call_release, com_call_slot_raw, guid, ComPtr, Guid};
use crate::kernel32::file::GetCurrentDirectoryW;
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::string::WideCharToMultiByte;
use crate::misc::ole32::{CLSIDFromString, CoCreateInstance};
use crate::misc::{shell32, shlwapi, urlmon};
use crate::strings::to_wide_z;
use crate::types::err::ERROR_SUCCESS;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, FALSE, HANDLE, HRESULT, HWND, LPCWSTR,
    LPSTR, LPWSTR, S_FALSE, S_OK, TRUE,
};
use crate::user32::guest;
use std::ffi::c_void;
use std::ptr::{addr_of_mut, null, null_mut, read_unaligned, write_unaligned};

const CLSID_INTERNET: Guid = guid("871c5380-42a0-1069-a2ea-08002b30309d");
const IID_ISHELLFOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
const IID_IURLSEARCHHOOK: Guid = guid("ac60f6a0-0fd9-11d0-99cb-00c04fd64497");
const IID_IURLSEARCHHOOK2: Guid = guid("5ee44da4-6d32-46e3-86bc-07540dedd0e0");

const E_ABORT: HRESULT = 0x8000_4004u32 as HRESULT;
const URL_E_INVALID_SYNTAX: HRESULT = 0x8004_1001u32 as HRESULT;

const INTERNET_MAX_URL_LENGTH: usize = 0x0824; // 2084
const MAX_PATH_CHARS: usize = 0x0104; // 260
const MAX_WIDE_SCAN: usize = 32768;
const MAX_PIDL_BYTES: usize = 65536;

const SHID_ROOT_REGITEM: u8 = 0x1f;
const SHID_ROOTEDREGITEM: u8 = 0x1e;
const URLID_URL: u8 = 0x61;
const URLID_FLAG_ANSI: u8 = 0x00;
const URLID_FLAG_UNICODE: u8 = 0x80;
const URLID_FLAG_DELEGATE: u8 = 0x03;

const SHGDN_FORPARSING: u32 = 0x8000;
const KEY_READ: u32 = 0x0002_0019;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const SHREGENUM_DEFAULT: u32 = 0x0;

// IURLQualify dwFlags bits verified in XP SP3 / WS2003 SP2 _IURLQualifyWithContext.
const UQF_GUESS_PROTOCOL: u32 = 0x0000_0001;
const UQF_USE_DEFAULT_PROTOCOL: u32 = 0x0000_0002;
const UQF_IGNORE_FILEPATHS: u32 = 0x0000_0004;
const UQF_CANONICALIZE: u32 = 0x0000_0008;
const UQF_AUTOCORRECT: u32 = 0x0000_0010;

const URL_APPLY_DEFAULT: u32 = 0x0000_0001;
const URL_APPLY_GUESSSCHEME: u32 = 0x0000_0002;

const QUERY_USES_NETWORK: u32 = 8;

const URL_SCHEME_INVALID: i32 = -1;
const URL_SCHEME_FTP: i32 = 1;
const URL_SCHEME_HTTP: i32 = 2;
const URL_SCHEME_GOPHER: i32 = 3;
const URL_SCHEME_TELNET: i32 = 7;
const URL_SCHEME_WAIS: i32 = 8;
const URL_SCHEME_FILE: i32 = 9;
const URL_SCHEME_HTTPS: i32 = 11;
const URL_SCHEME_JAVASCRIPT: i32 = 15;
const URL_SCHEME_VBSCRIPT: i32 = 16;
const URL_SCHEME_RES: i32 = 18;

const NBSP_CHAR: u16 = 0x00a0;
const SPACE_CHAR: u16 = 0x0020;

const RES_PREFIX: &[u16] = &[
    b'r' as u16,
    b'e' as u16,
    b's' as u16,
    b':' as u16,
    b'/' as u16,
    b'/' as u16,
];

/// Verified 14 distinct error page names from the 16-entry retail table in
/// XP SP3 (`0x7e36b0c4`) and WS2003 SP2 (`0x77a5ce3c`).
const ERROR_PAGE_NAMES: &[&str] = &[
    "http_404.htm",
    "dnserror.htm",
    "navcancl.htm",
    "syntax.htm",
    "http_400.htm",
    "http_403.htm",
    "http_gen.htm",
    "http_406.htm",
    "servbusy.htm",
    "http_410.htm",
    "http_500.htm",
    "http_501.htm",
    "offcancl.htm",
    "cacheerr.htm",
];

// Win64 PARSEDURLW layout matching `crates/win32-rt/src/misc/shell32.rs`.
#[repr(C)]
struct ParsedUrlW {
    cb_size: u32,
    _pad0: u32,
    psz_protocol: LPCWSTR,
    cch_protocol: u32,
    _pad1: u32,
    psz_suffix: LPCWSTR,
    cch_suffix: u32,
    n_scheme: u32,
}

const _: () = assert!(std::mem::size_of::<ParsedUrlW>() == 40);

unsafe fn read_wide_checked(ptr: LPCWSTR, max_units: usize) -> Result<Option<Vec<u16>>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, max_units).map_err(|_| ())?;
    Ok(Some(
        bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect(),
    ))
}

unsafe fn write_wide_checked(dst: LPWSTR, cap: usize, units_no_nul: &[u16]) -> Result<(), HRESULT> {
    if dst.is_null() || cap == 0 {
        return Err(E_INVALIDARG);
    }
    let copy_len = units_no_nul.len().min(cap - 1);
    let byte_len = (copy_len + 1).checked_mul(2).ok_or(E_INVALIDARG)?;
    if !guest::valid(dst as usize, byte_len, true) {
        return Err(E_POINTER);
    }
    for (i, &u) in units_no_nul[..copy_len].iter().enumerate() {
        write_unaligned(dst.add(i), u);
    }
    write_unaligned(dst.add(copy_len), 0u16);
    Ok(())
}

unsafe fn valid_com_vtable(obj: *mut c_void, min_slots: usize) -> bool {
    (0..min_slots).all(|slot| crate::misc::combase::interface::method(obj, slot).is_ok())
}

unsafe fn validate_pidl_readable(pidl: *const u8) -> Result<usize, ()> {
    if pidl.is_null() {
        return Err(());
    }
    let mut offset = 0usize;
    loop {
        if offset + 2 > MAX_PIDL_BYTES {
            return Err(());
        }
        let addr = (pidl as usize).checked_add(offset).ok_or(())?;
        if !guest::valid(addr, 2, false) {
            return Err(());
        }
        let cb = read_unaligned(pidl.add(offset).cast::<u16>()) as usize;
        if cb == 0 {
            return Ok(offset + 2);
        }
        if cb < 2 || offset + cb > MAX_PIDL_BYTES {
            return Err(());
        }
        if !guest::valid(addr, cb, false) {
            return Err(());
        }
        offset += cb;
    }
}

fn trim_nul(units: &[u16]) -> Vec<u16> {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    units[..end].to_vec()
}

fn with_nul(units: &[u16]) -> Vec<u16> {
    let mut v = Vec::with_capacity(units.len() + 1);
    v.extend_from_slice(units);
    v.push(0);
    v
}

unsafe fn get_url_scheme_w(url_z: &[u16]) -> i32 {
    if url_z.is_empty() || url_z[0] == 0 {
        return URL_SCHEME_INVALID;
    }
    let mut parsed = ParsedUrlW {
        cb_size: std::mem::size_of::<ParsedUrlW>() as u32,
        _pad0: 0,
        psz_protocol: null(),
        cch_protocol: 0,
        _pad1: 0,
        psz_suffix: null(),
        cch_suffix: 0,
        n_scheme: 0,
    };
    let hr = shlwapi::ParseURLW(url_z.as_ptr(), (&mut parsed as *mut ParsedUrlW).cast::<u8>());
    if hr < 0 {
        URL_SCHEME_INVALID
    } else {
        parsed.n_scheme as i32
    }
}

/// Retail `_IsValidUrlID` (XP `0x17b86` / WS2003 `0x2ba48`) +
/// `_IsValidDelegateID` (XP `0x17c4f`): checks `cb >= 0x0c`, `item[2] == 0x61`,
/// and `item[3]` in `{0x00 (ANSI), 0x80 (Unicode), 0x03 (delegate 0x0361)}`.
unsafe fn is_valid_url_id(child: *const u8) -> bool {
    if child.is_null() || !guest::valid(child as usize, 4, false) {
        return false;
    }
    let cb = read_unaligned(child.cast::<u16>()) as usize;
    if cb < 0x0c || cb > MAX_PIDL_BYTES || !guest::valid(child as usize, cb, false) {
        return false;
    }
    if *child.add(2) != URLID_URL {
        return false;
    }
    matches!(
        *child.add(3),
        URLID_FLAG_ANSI | URLID_FLAG_UNICODE | URLID_FLAG_DELEGATE
    )
}

/// Retail `_ILIsRooted` / `_IsRooted` (XP `0x15967`/`0x15983`, WS2003 `0x184c5`):
/// true iff `pidl != NULL`, `cb > 0x14`, and `pidl[2] == 0x1e` (`SHID_ROOTEDREGITEM`).
unsafe fn il_is_rooted(pidl: *const u8) -> bool {
    if pidl.is_null() || !guest::valid(pidl as usize, 3, false) {
        return false;
    }
    let cb = read_unaligned(pidl.cast::<u16>());
    cb > 0x14 && *pidl.add(2) == SHID_ROOTEDREGITEM
}

/// Extract the parsing URL from a validated URL PIDL.
/// Mirrors `GetUrlSchemeFromPidl` (XP `0xb8862` / WS2003 `0xbed25`) ->
/// `IEGetNameAndFlags(pidl, SHGDN_FORPARSING, ...)`: handles direct
/// `CLSID_Internet` + `URLID_URL` (`0x61`) UTF-16LE/ANSI items and falls back
/// to `SHBindToParent` + `IShellFolder::GetDisplayNameOf(SHGDN_FORPARSING)`.
unsafe fn extract_url_from_pidl(pidl: *const u8) -> Option<Vec<u16>> {
    let total = validate_pidl_readable(pidl).ok()?;

    if total >= 0x14 + 0x0c {
        let cb0 = read_unaligned(pidl.cast::<u16>()) as usize;
        if cb0 == 0x14 && *pidl.add(2) == SHID_ROOT_REGITEM {
            let mut clsid_bytes = [0u8; 16];
            std::ptr::copy_nonoverlapping(pidl.add(4), clsid_bytes.as_mut_ptr(), 16);
            if clsid_bytes == CLSID_INTERNET.to_bytes() {
                let child = pidl.add(0x14);
                let cb1 = read_unaligned(child.cast::<u16>()) as usize;
                if cb1 >= 0x0c && *child.add(2) == URLID_URL {
                    let flags = *child.add(3);
                    let payload_bytes = cb1 - 8;
                    let payload = child.add(8);
                    if flags == URLID_FLAG_UNICODE {
                        let max_units = (payload_bytes / 2).min(INTERNET_MAX_URL_LENGTH - 1);
                        let mut units = Vec::with_capacity(max_units.min(256));
                        for i in 0..max_units {
                            let u = read_unaligned(payload.add(i * 2).cast::<u16>());
                            if u == 0 {
                                break;
                            }
                            units.push(u);
                        }
                        if !units.is_empty() {
                            return Some(units);
                        }
                    } else if flags == URLID_FLAG_ANSI {
                        let max_bytes = payload_bytes.min(INTERNET_MAX_URL_LENGTH - 1);
                        let mut bytes = Vec::with_capacity(max_bytes.min(256));
                        for i in 0..max_bytes {
                            let b = *payload.add(i);
                            if b == 0 {
                                break;
                            }
                            bytes.push(b);
                        }
                        if !bytes.is_empty() {
                            if let Ok(wide) = crate::kernel32::string::mb_to_wide(0, 0, &bytes) {
                                return Some(wide);
                            }
                        }
                    }
                }
            }
        }
    }

    let iid = IID_ISHELLFOLDER.to_bytes();
    let mut parent: *mut c_void = null_mut();
    let mut child: *const u8 = null();
    let hr = shell32::SHBindToParent(pidl, iid.as_ptr(), &mut parent, &mut child);
    if hr < 0 {
        return None;
    }
    let folder = ComPtr::from_raw(parent)?;
    let mut strret = [0u64; 34];
    let strret_ptr = strret.as_mut_ptr().cast::<u8>();
    let gdn_hr = com_call_slot_raw(
        folder.as_ptr(),
        11,
        &[child as u64, SHGDN_FORPARSING as u64, strret_ptr as u64],
    )
    .map_or(E_FAIL, |v| v as HRESULT);
    if gdn_hr < 0 {
        return None;
    }
    let mut buf = [0u16; INTERNET_MAX_URL_LENGTH];
    let conv_hr = shlwapi::StrRetToBufW(strret_ptr, child, buf.as_mut_ptr(), buf.len() as u32);
    if conv_hr < 0 {
        return None;
    }
    Some(trim_nul(&buf))
}

/// Retail `ApplyURLSearch` / `TryURLSearchHooks` / `InvokeURLSearchHook`
/// (XP `0xb18ee`..`0xb1b9d`, WS2003 `0xb9f68`): enumerates guest-registered
/// CLSIDs under `Software\Microsoft\Internet Explorer\URLSearchHooks`,
/// instantiates each in-process `IURLSearchHook` (preferring `IURLSearchHook2`
/// when supported), and runs `TranslateWithSearchContext` / `Translate`.
unsafe fn apply_url_search(input: &[u16]) -> Result<(HRESULT, Vec<u16>), HRESULT> {
    let subkey = to_wide_z(r"Software\Microsoft\Internet Explorer\URLSearchHooks");
    let mut us_key: HANDLE = null_mut();
    if shlwapi::SHRegOpenUSKeyW(subkey.as_ptr(), KEY_READ, null_mut(), &mut us_key, FALSE)
        != ERROR_SUCCESS
        || us_key.is_null()
    {
        return Err(E_FAIL);
    }

    let mut cur = input.to_vec();
    let mut final_hr = E_FAIL;
    let mut index = 0u32;
    let iid_hook = IID_IURLSEARCHHOOK.to_bytes();

    loop {
        let mut name = [0u16; 64];
        let mut name_cch = name.len() as u32;
        let rc = shlwapi::SHRegEnumUSValueW(
            us_key,
            index,
            name.as_mut_ptr(),
            &mut name_cch,
            null_mut(),
            null_mut(),
            null_mut(),
            SHREGENUM_DEFAULT,
        );
        if rc != ERROR_SUCCESS {
            break;
        }
        index = index.saturating_add(1);
        if index > 256 {
            break;
        }

        let mut clsid = [0u8; 16];
        if CLSIDFromString(name.as_ptr(), clsid.as_mut_ptr()) < 0 {
            continue;
        }
        let mut hook_ptr: *mut c_void = null_mut();
        if CoCreateInstance(
            clsid.as_ptr(),
            null_mut(),
            CLSCTX_INPROC_SERVER,
            iid_hook.as_ptr(),
            &mut hook_ptr,
        ) < 0
            || hook_ptr.is_null()
        {
            continue;
        }

        let mut work = [0u16; INTERNET_MAX_URL_LENGTH];
        let copy_len = cur.len().min(INTERNET_MAX_URL_LENGTH - 1);
        work[..copy_len].copy_from_slice(&cur[..copy_len]);
        work[copy_len] = 0;

        let mut hook2_ptr: *mut c_void = null_mut();
        let invoke_hr = if valid_com_vtable(hook_ptr, 4)
            && com_call_qi(hook_ptr, &IID_IURLSEARCHHOOK2, &mut hook2_ptr) >= 0
            && !hook2_ptr.is_null()
        {
            let hr2 = if valid_com_vtable(hook2_ptr, 5) {
                com_call_slot_raw(
                    hook2_ptr,
                    4,
                    &[
                        work.as_mut_ptr() as u64,
                        INTERNET_MAX_URL_LENGTH as u64,
                        0, // pSearchContext = NULL for IURLQualify
                    ],
                )
                .map_or(E_FAIL, |v| v as HRESULT)
            } else {
                E_NOINTERFACE
            };
            if valid_com_vtable(hook2_ptr, 3) {
                let _ = com_call_release(hook2_ptr);
            }
            hr2
        } else if valid_com_vtable(hook_ptr, 4) {
            com_call_slot_raw(
                hook_ptr,
                3,
                &[work.as_mut_ptr() as u64, INTERNET_MAX_URL_LENGTH as u64],
            )
            .map_or(E_FAIL, |v| v as HRESULT)
        } else {
            E_FAIL
        };

        if valid_com_vtable(hook_ptr, 3) {
            let _ = com_call_release(hook_ptr);
        }

        final_hr = invoke_hr;
        if invoke_hr >= 0 {
            cur = trim_nul(&work);
        }
        if invoke_hr == S_OK || invoke_hr == E_ABORT {
            break;
        }
    }

    let _ = shlwapi::SHRegCloseUSKey(us_key);
    if final_hr >= 0 {
        Ok((final_hr, cur))
    } else {
        Err(final_hr)
    }
}

unsafe fn canonicalize_wide(units: &[u16]) -> Result<Vec<u16>, HRESULT> {
    let src_z = with_nul(units);
    let mut buf = vec![0u16; INTERNET_MAX_URL_LENGTH];
    let mut len = buf.len() as u32;
    let mut hr = shlwapi::UrlCanonicalizeW(src_z.as_ptr(), buf.as_mut_ptr(), &mut len, 0);
    if hr == E_POINTER && (len as usize) > buf.len() && (len as usize) <= MAX_WIDE_SCAN {
        buf.resize(len as usize, 0);
        hr = shlwapi::UrlCanonicalizeW(src_z.as_ptr(), buf.as_mut_ptr(), &mut len, 0);
    }
    if hr < 0 {
        return Err(hr);
    }
    let out_len = (len as usize).min(buf.len());
    Ok(trim_nul(&buf[..out_len]))
}

unsafe fn apply_scheme_wide(units: &[u16], flags: u32) -> (HRESULT, Vec<u16>) {
    let src_z = with_nul(units);
    let mut buf = vec![0u16; INTERNET_MAX_URL_LENGTH];
    let mut len = buf.len() as u32;
    let mut hr = shlwapi::UrlApplySchemeW(src_z.as_ptr(), buf.as_mut_ptr(), &mut len, flags);
    if hr == E_POINTER && (len as usize) > buf.len() && (len as usize) <= MAX_WIDE_SCAN {
        buf.resize(len as usize, 0);
        hr = shlwapi::UrlApplySchemeW(src_z.as_ptr(), buf.as_mut_ptr(), &mut len, flags);
    }
    if hr == S_OK {
        let out_len = (len as usize).min(buf.len());
        (S_OK, trim_nul(&buf[..out_len]))
    } else {
        (hr, Vec::new())
    }
}

fn is_local_path_shape(units: &[u16]) -> bool {
    (units.len() >= 2 && (units[1] == b':' as u16 || units[1] == b'|' as u16))
        || units.first() == Some(&(b'\\' as u16))
}

/// `SHDOCVW.#153` (`IsURLChild`): returns `TRUE` if `pidl` begins with a
/// 20-byte `CLSID_Internet` root item (`SHID_ROOT_REGITEM`, `0x1f`) followed
/// by a valid `URLID_URL` (`0x61`) child (ANSI `0x00`, Unicode `0x80`, or
/// delegate `0x0361`), or—when `f_include_sub_pidls != FALSE`—directly by the
/// zero terminator (`CLSID_Internet` root itself).
pub(super) unsafe extern "win64" fn is_url_child(
    pidl: *const u8,
    f_include_sub_pidls: BOOL,
) -> BOOL {
    if pidl.is_null() || !guest::valid(pidl as usize, 0x16, false) {
        return FALSE;
    }
    let cb0 = read_unaligned(pidl.cast::<u16>());
    if cb0 != 0x14 || *pidl.add(2) != SHID_ROOT_REGITEM {
        return FALSE;
    }
    let mut clsid_bytes = [0u8; 16];
    std::ptr::copy_nonoverlapping(pidl.add(4), clsid_bytes.as_mut_ptr(), 16);
    if clsid_bytes != CLSID_INTERNET.to_bytes() {
        return FALSE;
    }

    let child = pidl.add(0x14);
    let cb1 = read_unaligned(child.cast::<u16>());
    if f_include_sub_pidls != FALSE && cb1 == 0 {
        return TRUE;
    }
    if is_valid_url_id(child) {
        TRUE
    } else {
        FALSE
    }
}

/// `SHDOCVW.#143` (`ILIsWeb`): returns `TRUE` if `pidl` is an Internet URL
/// PIDL (including the `CLSID_Internet` root via `IsURLChild(pidl, TRUE)`), or
/// an unrooted filesystem PIDL whose path has content type `"text/html"` or
/// `"text/xml"`.
pub(super) unsafe extern "win64" fn il_is_web(pidl: *const u8) -> BOOL {
    if pidl.is_null() {
        return FALSE;
    }
    if is_url_child(pidl, TRUE) != FALSE {
        return TRUE;
    }
    if il_is_rooted(pidl) {
        return FALSE;
    }
    if validate_pidl_readable(pidl).is_err() {
        return FALSE;
    }
    let mut sz_path = [0u16; MAX_PATH_CHARS];
    if shell32::SHGetPathFromIDListW(pidl, sz_path.as_mut_ptr()) == FALSE || sz_path[0] == 0 {
        return FALSE;
    }
    let text_html = to_wide_z("text/html");
    if shlwapi::PathIsContentTypeW(sz_path.as_ptr(), text_html.as_ptr()) != FALSE {
        return TRUE;
    }
    let text_xml = to_wide_z("text/xml");
    if shlwapi::PathIsContentTypeW(sz_path.as_ptr(), text_xml.as_ptr()) != FALSE {
        return TRUE;
    }
    FALSE
}

/// `SHDOCVW.#172` (`IURLQualify`): qualify a URL or local path into a
/// caller-supplied `INTERNET_MAX_URL_LENGTH` (`0x824`) wide buffer according
/// to `UQF_*` flags (`0x01..=0x10`), with optional search-hook and autocorrect
/// status outputs.
pub(super) unsafe extern "win64" fn iurl_qualify(
    pcsz_url: LPCWSTR,
    dw_flags: u32,
    psz_translated_url: LPWSTR,
    pf_was_search_url: *mut BOOL,
    pf_was_corrected: *mut BOOL,
) -> HRESULT {
    if !pf_was_search_url.is_null() {
        if !guest::valid(pf_was_search_url as usize, std::mem::size_of::<BOOL>(), true) {
            return E_POINTER;
        }
        write_unaligned(pf_was_search_url, FALSE);
    }
    if !pf_was_corrected.is_null()
        && !guest::valid(pf_was_corrected as usize, std::mem::size_of::<BOOL>(), true)
    {
        return E_POINTER;
    }

    let write_corrected = |val: BOOL| {
        if !pf_was_corrected.is_null() {
            write_unaligned(pf_was_corrected, val);
        }
    };

    if pcsz_url.is_null() || psz_translated_url.is_null() {
        write_corrected(FALSE);
        return E_INVALIDARG;
    }
    let input = match read_wide_checked(pcsz_url, MAX_WIDE_SCAN) {
        Ok(Some(units)) => units,
        _ => {
            write_corrected(FALSE);
            return E_POINTER;
        }
    };

    let mut f_was_corrected = FALSE;
    let input_z = with_nul(&input);

    // Branch A: already has a URL scheme (`PathIsURLW != FALSE`).
    if shlwapi::PathIsURLW(input_z.as_ptr()) != FALSE {
        let mut cur = input;
        let mut modified = false;

        if (dw_flags & UQF_AUTOCORRECT) != 0 {
            let cur_z = with_nul(&cur);
            let mut fix_buf = [0u16; INTERNET_MAX_URL_LENGTH];
            if shlwapi::UrlFixupW(cur_z.as_ptr(), fix_buf.as_mut_ptr(), fix_buf.len() as u32)
                == S_OK
            {
                f_was_corrected = TRUE;
                cur = trim_nul(&fix_buf);
                modified = true;
            }
        }

        let mut hr = S_OK;
        if (dw_flags & UQF_CANONICALIZE) != 0 {
            match canonicalize_wide(&cur) {
                Ok(canon) => {
                    if let Err(err_hr) =
                        write_wide_checked(psz_translated_url, INTERNET_MAX_URL_LENGTH, &canon)
                    {
                        hr = err_hr;
                    }
                }
                Err(_) => {
                    // Retail ignores UrlCanonicalizeW failure on the PathIsURLW
                    // fast path and still returns S_OK.
                    if modified || (psz_translated_url as usize) != (pcsz_url as usize) {
                        if let Err(err_hr) =
                            write_wide_checked(psz_translated_url, INTERNET_MAX_URL_LENGTH, &cur)
                        {
                            hr = err_hr;
                        }
                    }
                }
            }
        } else if modified || (psz_translated_url as usize) != (pcsz_url as usize) {
            if let Err(err_hr) =
                write_wide_checked(psz_translated_url, INTERNET_MAX_URL_LENGTH, &cur)
            {
                hr = err_hr;
            }
        }

        write_corrected(f_was_corrected);
        return hr;
    }

    // Branch B1: local drive (`X:` / `X|`) or leading-backslash path unless
    // `UQF_IGNORE_FILEPATHS` (`0x04`) is set.
    if (dw_flags & UQF_IGNORE_FILEPATHS) == 0 && is_local_path_shape(&input) {
        let mut cwd = [0u16; MAX_PATH_CHARS];
        let cwd_len = GetCurrentDirectoryW(cwd.len() as u32, cwd.as_mut_ptr());
        let path_z = if cwd_len > 0 && (cwd_len as usize) < cwd.len() {
            let mut combined = [0u16; MAX_PATH_CHARS];
            let p = shlwapi::PathCombineW(combined.as_mut_ptr(), cwd.as_ptr(), input_z.as_ptr());
            if !p.is_null() {
                with_nul(&trim_nul(&combined))
            } else {
                input_z
            }
        } else {
            input_z
        };

        let mut url_buf = vec![0u16; MAX_PATH_CHARS.max(path_z.len() + 16)];
        let mut url_len = url_buf.len() as u32;
        let mut hr =
            shlwapi::UrlCreateFromPathW(path_z.as_ptr(), url_buf.as_mut_ptr(), &mut url_len, 0);
        if hr == E_POINTER && (url_len as usize) > url_buf.len() && (url_len as usize) <= MAX_WIDE_SCAN
        {
            url_buf.resize(url_len as usize, 0);
            hr = shlwapi::UrlCreateFromPathW(
                path_z.as_ptr(),
                url_buf.as_mut_ptr(),
                &mut url_len,
                0,
            );
        }
        if hr >= 0 {
            let out_len = (url_len as usize).min(url_buf.len());
            let result = trim_nul(&url_buf[..out_len]);
            if let Err(err_hr) =
                write_wide_checked(psz_translated_url, INTERNET_MAX_URL_LENGTH, &result)
            {
                hr = err_hr;
            }
        }

        write_corrected(f_was_corrected);
        return hr;
    }

    // Branch B2: scheme guessing -> autocorrect -> URLSearchHooks / default
    // scheme -> optional canonicalization. Matches XP SP3 (`0x41459`) and
    // WS2003 SP2 (`0x1503f`), where `hr` starts at `S_OK` from `ShStrW::SetSize`
    // and only enters the `hr == S_FALSE` fallback chain when `UQF_GUESS_PROTOCOL`
    // was requested and returned `S_FALSE`.
    let mut hr = S_OK;
    let mut out_units: Vec<u16> = Vec::new();

    if (dw_flags & UQF_GUESS_PROTOCOL) != 0 {
        let (guess_hr, guessed) = apply_scheme_wide(&input, URL_APPLY_GUESSSCHEME);
        hr = guess_hr;
        if hr == S_OK {
            out_units = guessed;
        }
    }

    if hr == S_FALSE {
        if (dw_flags & UQF_AUTOCORRECT) != 0 {
            let mut fix_buf = [0u16; INTERNET_MAX_URL_LENGTH];
            hr = shlwapi::UrlFixupW(input_z.as_ptr(), fix_buf.as_mut_ptr(), fix_buf.len() as u32);
            f_was_corrected = if hr == S_OK { TRUE } else { FALSE };
            if hr == S_OK {
                out_units = trim_nul(&fix_buf);
            }
        }

        if hr == S_FALSE {
            if (dw_flags & UQF_USE_DEFAULT_PROTOCOL) != 0 {
                let result = apply_url_search(&input);
                // A search hook may have reentered the guest and unmapped either flag.
                if [pf_was_search_url, pf_was_corrected].iter().any(|p| {
                    !p.is_null() && !guest::valid(*p as usize, size_of::<BOOL>(), true)
                }) {
                    return E_POINTER;
                }
                match result {
                    Ok((search_hr, searched)) => {
                        if !pf_was_search_url.is_null() {
                            write_unaligned(pf_was_search_url, TRUE);
                        }
                        hr = search_hr;
                        out_units = searched;
                    }
                    Err(err_hr) => {
                        hr = err_hr;
                    }
                }
                if hr < 0 || hr == S_FALSE {
                    let (def_hr, defaulted) = apply_scheme_wide(&input, URL_APPLY_DEFAULT);
                    hr = def_hr;
                    if hr == S_OK {
                        out_units = defaulted;
                    }
                }
            }
            if hr == S_FALSE {
                hr = URL_E_INVALID_SYNTAX;
            }
        }
    }

    if hr >= 0 {
        if (dw_flags & UQF_CANONICALIZE) != 0 {
            match canonicalize_wide(&out_units) {
                Ok(canon) => out_units = canon,
                Err(err_hr) => hr = err_hr,
            }
        }
        if hr >= 0 {
            if let Err(err_hr) =
                write_wide_checked(psz_translated_url, INTERNET_MAX_URL_LENGTH, &out_units)
            {
                hr = err_hr;
            }
        }
    }

    write_corrected(f_was_corrected);
    hr
}

/// `SHDOCVW.#183` (`SHMapNbspToSp`): copies `lpwsz_in`, replaces Unicode
/// non-breaking spaces (`U+00A0`) with ASCII spaces (`0x0020`), and—only if at
/// least one replacement occurred—converts the result to `CP_ACP` in `lpbuf`.
///
/// Returns `S_OK` when at least one `U+00A0` was mapped and `CP_ACP` encoding
/// succeeded without default-character substitution (NUL-terminating `lpbuf`
/// on truncation), `S_FALSE` when no `U+00A0` was present or a default
/// character was used, and `E_FAIL` on invalid parameters or inaccessible
/// guest memory.
pub(super) unsafe extern "win64" fn sh_map_nbsp_to_sp(
    lpwsz_in: LPCWSTR,
    lpbuf: LPSTR,
    cbsz: i32,
) -> HRESULT {
    if lpwsz_in.is_null() || lpbuf.is_null() || cbsz == 0 {
        return E_FAIL;
    }
    let mut wide = match read_wide_checked(lpwsz_in, MAX_WIDE_SCAN) {
        Ok(Some(units)) => units,
        _ => return E_FAIL,
    };
    if cbsz < 0 {
        // Retail passes negative cbsz to WideCharToMultiByte, which fails with
        // 0 leaving fUsedDefault = TRUE and returning S_FALSE without writing.
        return S_FALSE;
    }
    let cap = cbsz as usize;
    if !guest::valid(lpbuf as usize, cap, true) {
        return E_FAIL;
    }

    let mut mapped = false;
    for ch in &mut wide {
        if *ch == NBSP_CHAR {
            *ch = SPACE_CHAR;
            mapped = true;
        }
    }
    if !mapped {
        return S_FALSE;
    }

    wide.push(0);
    let mut used_default: BOOL = TRUE;
    let written = WideCharToMultiByte(
        0, // CP_ACP
        0,
        wide.as_ptr(),
        -1,
        lpbuf,
        cbsz,
        null(),
        addr_of_mut!(used_default),
    );
    if used_default == FALSE {
        if written == 0 {
            write_unaligned(lpbuf.add(cap - 1), 0u8);
        }
        S_OK
    } else {
        S_FALSE
    }
}

/// `SHDOCVW.#198` (`IsErrorUrl`): returns `TRUE` iff `psz_url` begins with
/// lowercase `"res://"`, contains a `'/'` following the module segment, and
/// the resource name immediately after that first `'/'` begins with one of the
/// 14 retail IE error-page names (case-sensitive prefix match).
pub(super) unsafe extern "win64" fn is_error_url(psz_url: LPCWSTR) -> BOOL {
    let Ok(Some(mut units)) = read_wide_checked(psz_url, MAX_WIDE_SCAN) else {
        return FALSE;
    };
    if units.len() >= INTERNET_MAX_URL_LENGTH {
        units.truncate(INTERNET_MAX_URL_LENGTH - 1);
    }
    if !units.starts_with(RES_PREFIX) {
        return FALSE;
    }
    let Some(rel_slash) = units[RES_PREFIX.len()..].iter().position(|&u| u == b'/' as u16) else {
        return FALSE;
    };
    let rest = &units[RES_PREFIX.len() + rel_slash + 1..];
    for &name in ERROR_PAGE_NAMES {
        let nb = name.as_bytes();
        if rest.len() >= nb.len()
            && rest[..nb.len()]
                .iter()
                .zip(nb.iter())
                .all(|(&u, &b)| u == u16::from(b))
        {
            return TRUE;
        }
    }
    FALSE
}

/// `SHDOCVW.#210` (`UrlHitsNetW`): returns `TRUE` for built-in network URL
/// schemes (`ftp`, `http`, `gopher`, `telnet`, `wais`, `https`), `FALSE` for
/// `file` and `res`, and queries `urlmon::CoInternetQueryInfo(...,
/// QUERY_USES_NETWORK = 8, ...)` for all other schemes.
pub(super) unsafe extern "win64" fn url_hits_net_w(psz_url: LPCWSTR) -> BOOL {
    let Ok(Some(units)) = read_wide_checked(psz_url, MAX_WIDE_SCAN) else {
        return FALSE;
    };
    let url_z = with_nul(&units);
    match get_url_scheme_w(&url_z) {
        URL_SCHEME_FTP
        | URL_SCHEME_HTTP
        | URL_SCHEME_GOPHER
        | URL_SCHEME_TELNET
        | URL_SCHEME_WAIS
        | URL_SCHEME_HTTPS => TRUE,
        URL_SCHEME_FILE | URL_SCHEME_RES => FALSE,
        _ => {
            let mut uses_net: u32 = 0;
            let mut cb_ret: u32 = 0;
            let hr = urlmon::CoInternetQueryInfo(
                url_z.as_ptr(),
                QUERY_USES_NETWORK,
                0,
                (&mut uses_net as *mut u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
                &mut cb_ret,
                0,
            );
            if hr >= 0 && uses_net != 0 {
                TRUE
            } else {
                FALSE
            }
        }
    }
}

/// `SHDOCVW.#226` (`IEIsLinkSafe`): returns `TRUE` for non-URL PIDLs and safe
/// URL schemes, and `FALSE` for `javascript:` and `vbscript:` URL PIDLs
/// (non-interactive safe default matching retail `MB_DEFBUTTON2` / `IDNO`).
pub(super) unsafe extern "win64" fn ie_is_link_safe(
    _hwnd: HWND,
    pidl: *const u8,
    _u_flags: u32,
) -> BOOL {
    if is_url_child(pidl, FALSE) == FALSE {
        return TRUE;
    }
    let Some(url_units) = extract_url_from_pidl(pidl) else {
        return TRUE;
    };
    let url_z = with_nul(&url_units);
    match get_url_scheme_w(&url_z) {
        URL_SCHEME_JAVASCRIPT | URL_SCHEME_VBSCRIPT => FALSE,
        _ => TRUE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shcore::{SHDeleteKeyW, SHSetValueW};
    use crate::strings::from_wide;

    const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
    const REG_SZ: u32 = 1;

    fn build_internet_root_pidl() -> Vec<u8> {
        let mut buf = Vec::with_capacity(0x16);
        buf.extend_from_slice(&0x0014u16.to_le_bytes());
        buf.push(SHID_ROOT_REGITEM);
        buf.push(0x80);
        buf.extend_from_slice(&CLSID_INTERNET.to_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf
    }

    fn build_url_pidl_wide(url: &str) -> Vec<u8> {
        let wide = to_wide_z(url);
        let cb1 = (8 + wide.len() * 2) as u16;
        let mut buf = Vec::with_capacity(0x14 + cb1 as usize + 2);
        buf.extend_from_slice(&0x0014u16.to_le_bytes());
        buf.push(SHID_ROOT_REGITEM);
        buf.push(0x80);
        buf.extend_from_slice(&CLSID_INTERNET.to_bytes());
        buf.extend_from_slice(&cb1.to_le_bytes());
        buf.push(URLID_URL);
        buf.push(URLID_FLAG_UNICODE);
        buf.extend_from_slice(&0u32.to_le_bytes());
        for u in wide {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf
    }

    fn build_url_pidl_ansi(url: &str) -> Vec<u8> {
        let mut bytes = url.as_bytes().to_vec();
        bytes.push(0);
        let cb1 = (8 + bytes.len()) as u16;
        let mut buf = Vec::with_capacity(0x14 + cb1 as usize + 2);
        buf.extend_from_slice(&0x0014u16.to_le_bytes());
        buf.push(SHID_ROOT_REGITEM);
        buf.push(0x80);
        buf.extend_from_slice(&CLSID_INTERNET.to_bytes());
        buf.extend_from_slice(&cb1.to_le_bytes());
        buf.push(URLID_URL);
        buf.push(URLID_FLAG_ANSI);
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&bytes);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf
    }

    fn build_url_pidl_delegate() -> Vec<u8> {
        let mut buf = Vec::with_capacity(0x14 + 0x10 + 2);
        buf.extend_from_slice(&0x0014u16.to_le_bytes());
        buf.push(SHID_ROOT_REGITEM);
        buf.push(0x80);
        buf.extend_from_slice(&CLSID_INTERNET.to_bytes());
        buf.extend_from_slice(&0x0010u16.to_le_bytes());
        buf.push(URLID_URL);
        buf.push(URLID_FLAG_DELEGATE);
        buf.extend_from_slice(&[0u8; 12]);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf
    }

    fn make_unaligned_wide(s: &str) -> Vec<u8> {
        let mut raw = vec![0x5au8];
        for u in to_wide_z(s) {
            raw.extend_from_slice(&u.to_le_bytes());
        }
        raw
    }

    #[test]
    fn is_url_child_verifies_root_subpidl_ansi_unicode_delegate_and_invalid_inputs() {
        unsafe {
            assert_eq!(is_url_child(null(), FALSE), FALSE);
            assert_eq!(is_url_child(null(), TRUE), FALSE);
            assert_eq!(is_url_child(0x1234 as *const u8, TRUE), FALSE);

            let root = build_internet_root_pidl();
            assert_eq!(is_url_child(root.as_ptr(), FALSE), FALSE);
            assert_eq!(is_url_child(root.as_ptr(), TRUE), TRUE);

            let wide = build_url_pidl_wide("https://example.invalid/page");
            assert_eq!(is_url_child(wide.as_ptr(), FALSE), TRUE);
            assert_eq!(is_url_child(wide.as_ptr(), TRUE), TRUE);

            // Unaligned PIDL at +1 byte offset.
            let mut unaligned = vec![0xa5u8];
            unaligned.extend_from_slice(&wide);
            assert_eq!(is_url_child(unaligned.as_ptr().add(1), FALSE), TRUE);
            assert_eq!(is_url_child(unaligned.as_ptr().add(1), TRUE), TRUE);

            let ansi = build_url_pidl_ansi("http://example.invalid/");
            assert_eq!(is_url_child(ansi.as_ptr(), FALSE), TRUE);
            assert_eq!(is_url_child(ansi.as_ptr(), TRUE), TRUE);

            let del = build_url_pidl_delegate();
            assert_eq!(is_url_child(del.as_ptr(), FALSE), TRUE);
            assert_eq!(is_url_child(del.as_ptr(), TRUE), TRUE);

            // Invalid child flag (0x01) rejected even when fIncludeSubPIDLs == TRUE.
            let mut bad_flag = wide.clone();
            bad_flag[0x17] = 0x01;
            assert_eq!(is_url_child(bad_flag.as_ptr(), FALSE), FALSE);
            assert_eq!(is_url_child(bad_flag.as_ptr(), TRUE), FALSE);

            // Short child item (cb == 0x0a < 0x0c) rejected.
            let mut short_child = wide.clone();
            short_child[0x14..0x16].copy_from_slice(&0x000au16.to_le_bytes());
            assert_eq!(is_url_child(short_child.as_ptr(), FALSE), FALSE);
            assert_eq!(is_url_child(short_child.as_ptr(), TRUE), FALSE);

            // Wrong CLSID rejected.
            let mut bad_clsid = root.clone();
            bad_clsid[4] ^= 0xff;
            assert_eq!(is_url_child(bad_clsid.as_ptr(), TRUE), FALSE);
        }
    }

    #[test]
    fn il_is_web_handles_url_pidls_rooted_pidls_and_content_types() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pf_url94_web_{}_{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let htm_file = dir.join("page.url94htm");
        let xml_file = dir.join("feed.url94xml");
        let txt_file = dir.join("note.url94txt");
        std::fs::write(&htm_file, b"<html></html>").unwrap();
        std::fs::write(&xml_file, b"<root/>").unwrap();
        std::fs::write(&txt_file, b"plain").unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\Url94Web", &dir);

        unsafe {
            assert_eq!(il_is_web(null()), FALSE);
            assert_eq!(il_is_web(0x1234 as *const u8), FALSE);

            let root = build_internet_root_pidl();
            let wide = build_url_pidl_wide("https://example.invalid/");
            assert_eq!(il_is_web(root.as_ptr()), TRUE);
            assert_eq!(il_is_web(wide.as_ptr()), TRUE);

            // Rooted PIDL (cb > 0x14, type 0x1e) returns FALSE.
            let mut rooted = vec![0u8; 0x1a];
            rooted[0..2].copy_from_slice(&0x0018u16.to_le_bytes());
            rooted[2] = SHID_ROOTEDREGITEM;
            assert_eq!(il_is_web(rooted.as_ptr()), FALSE);

            let ct_val = to_wide_z("Content Type");
            for (ext, mime) in [
                (".url94htm", "text/html"),
                (".url94xml", "text/xml"),
                (".url94txt", "text/plain"),
            ] {
                let ext_w = to_wide_z(ext);
                let mime_w = to_wide_z(mime);
                assert_eq!(
                    SHSetValueW(
                        HKCR,
                        ext_w.as_ptr(),
                        ct_val.as_ptr(),
                        REG_SZ,
                        mime_w.as_ptr().cast(),
                        (mime_w.len() * 2) as u32,
                    ),
                    ERROR_SUCCESS
                );
            }

            let pidl_htm = shell32::ILCreateFromPathW(to_wide_z(r"Q:\Url94Web\page.url94htm").as_ptr());
            let pidl_xml = shell32::ILCreateFromPathW(to_wide_z(r"Q:\Url94Web\feed.url94xml").as_ptr());
            let pidl_txt = shell32::ILCreateFromPathW(to_wide_z(r"Q:\Url94Web\note.url94txt").as_ptr());
            assert!(!pidl_htm.is_null() && !pidl_xml.is_null() && !pidl_txt.is_null());

            assert_eq!(il_is_web(pidl_htm), TRUE);
            assert_eq!(il_is_web(pidl_xml), TRUE);
            assert_eq!(il_is_web(pidl_txt), FALSE);

            shell32::ILFree(pidl_htm);
            shell32::ILFree(pidl_xml);
            shell32::ILFree(pidl_txt);
            for ext in [".url94htm", ".url94xml", ".url94txt"] {
                let _ = SHDeleteKeyW(HKCR, to_wide_z(ext).as_ptr());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn iurl_qualify_covers_urls_filepaths_flags_autocorrect_and_unaligned_outputs() {
        unsafe {
            let mut out = [0u16; INTERNET_MAX_URL_LENGTH];
            let mut was_search: BOOL = TRUE;
            let mut was_corrected: BOOL = TRUE;

            assert_eq!(
                iurl_qualify(null(), 0, out.as_mut_ptr(), &mut was_search, &mut was_corrected),
                E_INVALIDARG
            );
            assert_eq!(was_search, FALSE);
            assert_eq!(was_corrected, FALSE);
            assert_eq!(
                iurl_qualify(to_wide_z("https://example.invalid").as_ptr(), 0, null_mut(), null_mut(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                iurl_qualify(0x1234 as LPCWSTR, 0, out.as_mut_ptr(), null_mut(), null_mut()),
                E_POINTER
            );

            // Already-URL with autocorrect + canonicalize + unaligned BOOL outs.
            let mut search_raw = [0x5au8; 8];
            let mut corr_raw = [0x5au8; 8];
            let search_ptr = search_raw.as_mut_ptr().add(1).cast::<BOOL>();
            let corr_ptr = corr_raw.as_mut_ptr().add(1).cast::<BOOL>();
            let typo = make_unaligned_wide("htp://example.invalid/a/../b");
            assert_eq!(
                iurl_qualify(
                    typo.as_ptr().add(1).cast::<u16>(),
                    UQF_AUTOCORRECT | UQF_CANONICALIZE,
                    out.as_mut_ptr(),
                    search_ptr,
                    corr_ptr,
                ),
                S_OK
            );
            assert_eq!(from_wide(out.as_ptr()), "http://example.invalid/b");
            assert_eq!(read_unaligned(search_ptr), FALSE);
            assert_eq!(read_unaligned(corr_ptr), TRUE);
            assert_eq!(search_raw[0], 0x5a);
            assert_eq!(corr_raw[0], 0x5a);

            // In-place URL qualification with no flags preserves string.
            let mut inplace = [0u16; 128];
            let src = to_wide_z("https://example.invalid/keep");
            inplace[..src.len()].copy_from_slice(&src);
            assert_eq!(
                iurl_qualify(inplace.as_ptr(), 0, inplace.as_mut_ptr(), null_mut(), null_mut()),
                S_OK
            );
            assert_eq!(from_wide(inplace.as_ptr()), "https://example.invalid/keep");

            // Local file path conversion (`C:\Temp\demo.txt` -> `file:///C:/Temp/demo.txt`).
            assert_eq!(
                iurl_qualify(
                    to_wide_z(r"C:\Temp\demo.txt").as_ptr(),
                    0,
                    out.as_mut_ptr(),
                    &mut was_search,
                    &mut was_corrected,
                ),
                S_OK
            );
            assert_eq!(from_wide(out.as_ptr()), "file:///C:/Temp/demo.txt");
            assert_eq!(was_search, FALSE);
            assert_eq!(was_corrected, FALSE);

            // UQF_IGNORE_FILEPATHS skips drive-path handling.
            assert_eq!(
                iurl_qualify(
                    to_wide_z(r"C:\Temp\demo.txt").as_ptr(),
                    UQF_IGNORE_FILEPATHS | UQF_GUESS_PROTOCOL,
                    out.as_mut_ptr(),
                    null_mut(),
                    null_mut(),
                ),
                URL_E_INVALID_SYNTAX
            );

            // Protocol guessing + canonicalization.
            assert_eq!(
                iurl_qualify(
                    to_wide_z("www.example.invalid/dir/../doc").as_ptr(),
                    UQF_GUESS_PROTOCOL | UQF_CANONICALIZE,
                    out.as_mut_ptr(),
                    null_mut(),
                    null_mut(),
                ),
                S_OK
            );
            assert_eq!(from_wide(out.as_ptr()), "http://www.example.invalid/doc");

            assert_eq!(
                iurl_qualify(
                    to_wide_z("ftp.example.invalid").as_ptr(),
                    UQF_GUESS_PROTOCOL,
                    out.as_mut_ptr(),
                    null_mut(),
                    null_mut(),
                ),
                S_OK
            );
            assert_eq!(from_wide(out.as_ptr()), "ftp://ftp.example.invalid");

            // Unknown prefix with UQF_GUESS_PROTOCOL only fails with URL_E_INVALID_SYNTAX.
            assert_eq!(
                iurl_qualify(
                    to_wide_z("example.invalid").as_ptr(),
                    UQF_GUESS_PROTOCOL,
                    out.as_mut_ptr(),
                    null_mut(),
                    null_mut(),
                ),
                URL_E_INVALID_SYNTAX
            );

            // Unknown prefix with UQF_GUESS_PROTOCOL | UQF_USE_DEFAULT_PROTOCOL applies http://.
            assert_eq!(
                iurl_qualify(
                    to_wide_z("example.invalid").as_ptr(),
                    UQF_GUESS_PROTOCOL | UQF_USE_DEFAULT_PROTOCOL,
                    out.as_mut_ptr(),
                    &mut was_search,
                    &mut was_corrected,
                ),
                S_OK
            );
            assert_eq!(from_wide(out.as_ptr()), "http://example.invalid");
            assert_eq!(was_search, FALSE);
            assert_eq!(was_corrected, FALSE);
        }
    }

    #[test]
    fn sh_map_nbsp_to_sp_matches_retail_mapping_truncation_and_default_char_paths() {
        unsafe {
            let mut buf = [0x5au8; 32];
            assert_eq!(sh_map_nbsp_to_sp(null(), buf.as_mut_ptr(), 32), E_FAIL);
            assert_eq!(sh_map_nbsp_to_sp(to_wide_z("a\u{00a0}b").as_ptr(), null_mut(), 32), E_FAIL);
            assert_eq!(sh_map_nbsp_to_sp(to_wide_z("a\u{00a0}b").as_ptr(), buf.as_mut_ptr(), 0), E_FAIL);
            assert_eq!(sh_map_nbsp_to_sp(0x1234 as LPCWSTR, buf.as_mut_ptr(), 32), E_FAIL);
            assert_eq!(sh_map_nbsp_to_sp(to_wide_z("a\u{00a0}b").as_ptr(), 0x1234 as LPSTR, 32), E_FAIL);

            // No NBSP -> S_FALSE and destination buffer untouched.
            assert_eq!(
                sh_map_nbsp_to_sp(to_wide_z("plain text").as_ptr(), buf.as_mut_ptr(), 32),
                S_FALSE
            );
            assert!(buf.iter().all(|&b| b == 0x5a));
            assert_eq!(
                sh_map_nbsp_to_sp(to_wide_z("").as_ptr(), buf.as_mut_ptr(), 32),
                S_FALSE
            );
            assert!(buf.iter().all(|&b| b == 0x5a));

            // NBSP mapped to ASCII space into unaligned buffer.
            let unaligned_in = make_unaligned_wide("one\u{00a0}two\u{00a0}three");
            let mut out_raw = [0x5au8; 32];
            assert_eq!(
                sh_map_nbsp_to_sp(
                    unaligned_in.as_ptr().add(1).cast::<u16>(),
                    out_raw.as_mut_ptr().add(1),
                    24,
                ),
                S_OK
            );
            assert_eq!(out_raw[0], 0x5a);
            assert_eq!(&out_raw[1..15], b"one two three\0");

            // Tight buffer truncates cleanly and NUL-terminates last byte, returning S_OK.
            let mut tight = [0x5au8; 12];
            assert_eq!(
                sh_map_nbsp_to_sp(
                    to_wide_z("alpha\u{00a0}beta").as_ptr(),
                    tight.as_mut_ptr(),
                    8,
                ),
                S_OK
            );
            assert_eq!(&tight[..8], b"alpha b\0");
            assert_eq!(tight[8], 0x5a);

            // Unmappable code unit (lone UTF-16 surrogate) sets fUsedDefault = TRUE
            // under both UTF-8 and single-byte ACPs -> returns S_FALSE.
            let mut def_buf = [0u8; 16];
            let lone_surrogate = [b'a' as u16, NBSP_CHAR, 0xd800u16, 0u16];
            assert_eq!(
                sh_map_nbsp_to_sp(
                    lone_surrogate.as_ptr(),
                    def_buf.as_mut_ptr(),
                    16,
                ),
                S_FALSE
            );
        }
    }

    #[test]
    fn is_error_url_matches_exact_retail_res_table_and_case_sensitivity() {
        unsafe {
            assert_eq!(is_error_url(null()), FALSE);
            assert_eq!(is_error_url(0x1234 as LPCWSTR), FALSE);
            assert_eq!(is_error_url(to_wide_z("").as_ptr()), FALSE);
            assert_eq!(is_error_url(to_wide_z("res://shdoclc.dll").as_ptr()), FALSE);
            assert_eq!(is_error_url(to_wide_z("http://example.invalid/http_404.htm").as_ptr()), FALSE);
            assert_eq!(is_error_url(to_wide_z("RES://shdoclc.dll/http_404.htm").as_ptr()), FALSE);
            assert_eq!(is_error_url(to_wide_z("res://shdoclc.dll/HTTP_404.HTM").as_ptr()), FALSE);
            assert_eq!(is_error_url(to_wide_z("res://shdoclc.dll/other.htm").as_ptr()), FALSE);
            assert_eq!(is_error_url(to_wide_z("res://shdoclc.dll/23/http_404.htm").as_ptr()), FALSE);

            for &page in ERROR_PAGE_NAMES {
                let url = format!("res://shdoclc.dll/{page}#http://example.invalid/");
                let raw = make_unaligned_wide(&url);
                assert_eq!(
                    is_error_url(raw.as_ptr().add(1).cast::<u16>()),
                    TRUE,
                    "expected error URL for {page}"
                );
            }
        }
    }

    #[test]
    fn url_hits_net_w_matches_scheme_table_and_cointernet_fallback() {
        unsafe {
            assert_eq!(url_hits_net_w(null()), FALSE);
            assert_eq!(url_hits_net_w(0x1234 as LPCWSTR), FALSE);
            assert_eq!(url_hits_net_w(to_wide_z("").as_ptr()), FALSE);

            for url in [
                "http://example.invalid/",
                "HTTPS://example.invalid/secure",
                "ftp://example.invalid/pub",
                "gopher://example.invalid/",
                "telnet://example.invalid/",
                "wais://example.invalid/db",
            ] {
                let raw = make_unaligned_wide(url);
                assert_eq!(
                    url_hits_net_w(raw.as_ptr().add(1).cast::<u16>()),
                    TRUE,
                    "expected network hit for {url}"
                );
            }

            for url in [
                "file:///C:/Temp/doc.txt",
                "res://shdoclc.dll/http_404.htm",
                "about:blank",
                "javascript:void(0)",
                "vbscript:MsgBox(1)",
                "mailto:user@example.invalid",
                "customproto://local/item",
            ] {
                assert_eq!(
                    url_hits_net_w(to_wide_z(url).as_ptr()),
                    FALSE,
                    "expected non-network for {url}"
                );
            }
        }
    }

    #[test]
    fn ie_is_link_safe_allows_safe_and_non_url_pidls_and_blocks_script_schemes() {
        unsafe {
            assert_eq!(ie_is_link_safe(null_mut(), null(), 0), TRUE);
            assert_eq!(ie_is_link_safe(null_mut(), 0x1234 as *const u8, 0), TRUE);

            let root = build_internet_root_pidl();
            assert_eq!(ie_is_link_safe(null_mut(), root.as_ptr(), 0), TRUE);

            for url in [
                "https://example.invalid/doc",
                "http://example.invalid/",
                "ftp://example.invalid/file",
                "mailto:test@example.invalid",
                "file:///C:/Temp/doc.htm",
            ] {
                let wide = build_url_pidl_wide(url);
                let ansi = build_url_pidl_ansi(url);
                assert_eq!(ie_is_link_safe(null_mut(), wide.as_ptr(), 0), TRUE, "{url}");
                assert_eq!(ie_is_link_safe(null_mut(), ansi.as_ptr(), 1), TRUE, "{url}");
            }

            for url in [
                "javascript:alert(1)",
                "JavaScript:void(0)",
                "vbscript:MsgBox(1)",
                "VBSCRIPT:window.close()",
            ] {
                let wide = build_url_pidl_wide(url);
                let ansi = build_url_pidl_ansi(url);
                let mut unaligned = vec![0x5au8];
                unaligned.extend_from_slice(&wide);
                assert_eq!(ie_is_link_safe(null_mut(), wide.as_ptr(), 0), FALSE, "{url}");
                assert_eq!(ie_is_link_safe(null_mut(), ansi.as_ptr(), 0), FALSE, "{url}");
                assert_eq!(
                    ie_is_link_safe(null_mut(), unaligned.as_ptr().add(1), 2),
                    FALSE,
                    "{url}"
                );
            }
        }
    }
}
