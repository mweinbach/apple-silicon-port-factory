//! Retail Windows 10 x64 `shdocvw.dll` -> `ieframe.dll` forwarded ordinal
//! implementations for guest shortcuts and shell image lists:
//!
//! Verified via read-only `llvm-objdump -p -d --no-show-raw-insn` on
//! `shdocvw.dll` (export table forwards to `ieframe.#103/#105/#141/#142`) and
//! `ieframe.dll` matched against public CodeView `S_PUB32` records from
//! `ieframe.pdb` (`ordinal_symbols.py`):
//!
//! - `#103` (`CreateShortcutInDirW`, `ieframe.dll` RVA `0x188110`, ordinal-only
//!   `-noname` in Wine 12 `dlls/shdocvw/shdocvw.spec`):
//!   `unsafe extern "win64" fn(pidl: *const u8, psz_title: LPCWSTR, psz_dir: LPCWSTR, psz_out: LPWSTR, u_code_page: u32) -> HRESULT`.
//!   Constructs a 72-byte (`0x48`) `CreateShortcutInDirParams` with `b_unique = 0`,
//!   `cch_out = 0x824` when `psz_out != NULL` (or a local 260-`WCHAR` buffer when
//!   `psz_out == NULL`), stores `u_code_page` at `+0x24`, and delegates to
//!   `CreateShortcutInDirEx`.
//! - `#105` (`CreateShortcutInDirEx`, `ieframe.dll` RVA `0x187f40`, ordinal-only
//!   `-noname` in Wine 12 `dlls/shdocvw/shdocvw.spec`):
//!   `unsafe extern "win64" fn(p_params: *const CreateShortcutInDirParams) -> HRESULT`.
//!   Extracts a parsing URL/path from `pidl_target` (supporting both IE
//!   `CLSID_Internet` + `URLID_URL` (`0x61`) PIDLs and standard shell PIDLs via
//!   `SHBindToParent` + `IShellFolder::GetDisplayNameOf(SHGDN_FORPARSING)`),
//!   qualifies and validates the URL (rejecting invalid and `shell:` schemes),
//!   derives and sanitizes a `.url` filename (`PathCleanupSpec` + `MAX_PATH`
//!   budget + optional `b_unique` disambiguation), persists a guest-local
//!   `[InternetShortcut]\r\nURL=...\r\n` file, and copies the resulting path to
//!   `psz_out`.
//! - `#141` (`IEInvalidateImageList`, `ieframe.dll` RVA `0x15c010`, ordinal-only
//!   `-noname` in Wine 12 `dlls/shdocvw/shdocvw.spec`):
//!   `unsafe extern "win64" fn()`.
//!   Resets `g_IEIcons[0].iSystemIcon` to `-1` so subsequent IE icon remapping
//!   refreshes from the shell system image list.
//! - `#142` (`IEMapPIDLToSystemImageListIndex`, `ieframe.dll` RVA `0x15c080`,
//!   ordinal-only `-noname` in Wine 12 `dlls/shdocvw/shdocvw.spec`):
//!   `unsafe extern "win64" fn(psf_parent: *mut c_void, pidl_child: *const u8, pi_selected_index: *mut i32) -> i32`.
//!   Delegates to `shell32::SHMapPIDLToSystemImageListIndex` and, when hosted in
//!   `iexplore.exe`, lazily populates `g_IEIcons` (`MSHTML.DLL` / `URL.DLL` +
//!   `SHGetFileInfoW("C:\\notexist.htm", ...)`) and remaps matching `.htm`
//!   system icon indices (both return value and optional `*pi_selected_index`).
//!
//! # Excluded / withheld ordinals
//! - `#102`: forwards to `ieframe.#102` (`PromptBrowseInNewProcess`, RVA `0x250860`),
//!   which conflicts with Wine 12 `CreateShortcutInDirA` and is forbidden.
//! - `#167` (`IsIEDefaultBrowser`): out of scope and untouched.
//!
//! # Scope and limitations
//! - Strictly guest-local: `.url` shortcut files are written only via guest VFS
//!   (`CreateFileW`/`WriteFile`). Host EFS decryption (`EfsClientDecryptFile`),
//!   Protected Mode COM brokerage (`CoCreateUserBroker`/`CShdocvwBroker`),
//!   network favicon downloads (`DownloadAndAddIcon`), Start tile pinning
//!   (`AddTileForFavorite`), and Favorites Bar order-list registry sync are
//!   omitted.

use crate::com::{com_call_slot_raw, guid, ComPtr, Guid};
use crate::kernel32::file::{CreateFileW, WriteFile, FILE_ATTRIBUTE_NORMAL, INVALID_HANDLE_VALUE};
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::module::{GetModuleFileNameW, GetModuleHandleW};
use crate::kernel32::process::GetLastError;
use crate::kernel32::string::mb_to_wide;
use crate::kernel32::threads::CloseHandle;
use crate::misc::{shell32, shlwapi, windows_storage};
use crate::strings::to_wide_z;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, FALSE, HRESULT, LPCWSTR, LPWSTR, S_FALSE, S_OK,
};
use crate::user32::guest;
use std::ffi::c_void;
use std::ptr::{null, null_mut, read_unaligned, write_unaligned};
use std::sync::Mutex;

const CLSID_INTERNET: Guid = guid("871c5380-42a0-1069-a2ea-08002b30309d");
const IID_ISHELLFOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");

const SHGDN_FORPARSING: u32 = 0x8000;
const INTERNET_MAX_URL_LENGTH: usize = 0x824; // 2084
const MAX_PATH_CHARS: usize = 0x104; // 260
const MAX_WIDE_SCAN: usize = 32768;
const MAX_PIDL_BYTES: usize = 65536;
const SHORTCUT_EXT: &[u16] = &[b'.' as u16, b'u' as u16, b'r' as u16, b'l' as u16];

const URL_APPLY_DEFAULT: u32 = 0x0000_0001;
const URL_APPLY_GUESSSCHEME: u32 = 0x0000_0002;
const URL_APPLY_GUESSFILE: u32 = 0x0000_0004;

const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const CREATE_ALWAYS: u32 = 2;

const CSIDL_SYSTEM: i32 = 0x0025;
const SHGFI_USEFILEATTRIBUTES: u32 = 0x0000_0010;
const SHGFI_SYSICONINDEX: u32 = 0x0000_4000;
const SHFILEINFOW_SIZE: usize = 0x2b8; // 696 bytes on Win64

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CreateShortcutInDirParams {
    pidl_target: *const u8,
    psz_title: LPCWSTR,
    psz_dir: LPCWSTR,
    psz_out: LPWSTR,
    cch_out: i32,
    _code_page: u32,
    b_unique: BOOL,
    _reserved_2c: u32,
    pcmd_target: *mut c_void,
    _reserved_38: usize,
    _dw_flags: u32,
    _reserved_44: u32,
}

const _: () = assert!(std::mem::size_of::<CreateShortcutInDirParams>() == 0x48);
const _: () = assert!(std::mem::offset_of!(CreateShortcutInDirParams, pidl_target) == 0x00);
const _: () = assert!(std::mem::offset_of!(CreateShortcutInDirParams, psz_title) == 0x08);
const _: () = assert!(std::mem::offset_of!(CreateShortcutInDirParams, psz_dir) == 0x10);
const _: () = assert!(std::mem::offset_of!(CreateShortcutInDirParams, psz_out) == 0x18);
const _: () = assert!(std::mem::offset_of!(CreateShortcutInDirParams, cch_out) == 0x20);
const _: () = assert!(std::mem::offset_of!(CreateShortcutInDirParams, _code_page) == 0x24);
const _: () = assert!(std::mem::offset_of!(CreateShortcutInDirParams, b_unique) == 0x28);
const _: () = assert!(std::mem::offset_of!(CreateShortcutInDirParams, pcmd_target) == 0x30);
const _: () = assert!(std::mem::offset_of!(CreateShortcutInDirParams, _dw_flags) == 0x40);

#[derive(Clone, Copy, Debug)]
struct IeIconCache {
    sys_htm_icon: i32,
    ie_htm_icon: i32,
}

impl IeIconCache {
    const fn new() -> Self {
        Self {
            sys_htm_icon: -1,
            ie_htm_icon: -1,
        }
    }
}

static IE_ICON_CACHE: Mutex<IeIconCache> = Mutex::new(IeIconCache::new());

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        E_FAIL
    } else {
        ((code & 0x0000_FFFF) | 0x8007_0000) as HRESULT
    }
}

unsafe fn read_wide_checked(ptr: LPCWSTR, max_units: usize) -> Result<Option<Vec<u16>>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, max_units).map_err(|_| ())?;
    Ok(Some(
        bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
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
        return Err(E_INVALIDARG);
    }
    for (i, &u) in units_no_nul[..copy_len].iter().enumerate() {
        write_unaligned(dst.add(i), u);
    }
    write_unaligned(dst.add(copy_len), 0u16);
    Ok(())
}

unsafe fn valid_com_vtable(obj: *mut c_void, min_slots: usize) -> bool {
    let ptr_size = std::mem::size_of::<usize>();
    if obj.is_null() || !guest::valid(obj as usize, ptr_size, false) {
        return false;
    }
    let vtbl = read_unaligned(obj.cast::<*const usize>());
    let Some(vtbl_bytes) = min_slots.checked_mul(ptr_size) else {
        return false;
    };
    if vtbl.is_null() || !guest::valid(vtbl as usize, vtbl_bytes, false) {
        return false;
    }
    for slot in 0..min_slots {
        let entry = read_unaligned(vtbl.add(slot));
        if entry == 0 || !guest::valid(entry, 1, false) {
            return false;
        }
    }
    true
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

/// Extract the parsing URL or filesystem path from `pidl`.
/// Mirrors `ieframe!IEGetNameAndFlagsEx` (RVA `0x5df90`): handles IE
/// `CLSID_Internet` + `URLID_URL` (`0x61`) PIDLs directly, then falls back to
/// `SHBindToParent` + `IShellFolder::GetDisplayNameOf(SHGDN_FORPARSING)`.
unsafe fn extract_pidl_url(pidl: *const u8) -> Result<Vec<u16>, HRESULT> {
    let total = validate_pidl_readable(pidl).map_err(|_| E_INVALIDARG)?;

    // Fast path: IE URL PIDL (0x14-byte SHID_ROOT_REGITEM(0x1f) CLSID_Internet +
    // >= 0x0c-byte URLID_URL(0x61) child with flags 0x80 UTF-16LE or 0x00 ANSI).
    if total >= 0x14 + 0x0c {
        let cb0 = read_unaligned(pidl.cast::<u16>()) as usize;
        if cb0 == 0x14 && *pidl.add(2) == 0x1f {
            let mut clsid_bytes = [0u8; 16];
            std::ptr::copy_nonoverlapping(pidl.add(4), clsid_bytes.as_mut_ptr(), 16);
            if clsid_bytes == CLSID_INTERNET.to_bytes() {
                let child = pidl.add(0x14);
                let cb1 = read_unaligned(child.cast::<u16>()) as usize;
                if cb1 >= 0x0c && *child.add(2) == 0x61 {
                    let flags = *child.add(3);
                    if (flags & 0x7f) == 0 {
                        let payload_bytes = cb1 - 8;
                        let payload = child.add(8);
                        if flags == 0x80 {
                            let max_units = (payload_bytes / 2).min(INTERNET_MAX_URL_LENGTH - 1);
                            let mut units = Vec::with_capacity(max_units.min(256));
                            for i in 0..max_units {
                                let u = read_unaligned(payload.add(i * 2).cast::<u16>());
                                if u == 0 {
                                    break;
                                }
                                units.push(u);
                            }
                            return Ok(units);
                        } else if flags == 0x00 {
                            let max_bytes = payload_bytes.min(INTERNET_MAX_URL_LENGTH - 1);
                            let mut raw = Vec::with_capacity(max_bytes.min(256));
                            for i in 0..max_bytes {
                                let b = *payload.add(i);
                                if b == 0 {
                                    break;
                                }
                                raw.push(b);
                            }
                            if raw.is_empty() {
                                return Ok(Vec::new());
                            }
                            let wide = mb_to_wide(0, 0, &raw).map_err(|_| E_INVALIDARG)?;
                            return Ok(wide);
                        }
                    }
                }
            }
        }
    }

    // Standard shell PIDL fallback: SHBindToParent -> GetDisplayNameOf(SHGDN_FORPARSING).
    let iid = IID_ISHELLFOLDER.to_bytes();
    let mut parent: *mut c_void = null_mut();
    let mut child: *const u8 = null();
    let hr = shell32::SHBindToParent(pidl, iid.as_ptr(), &mut parent, &mut child);
    if hr < 0 {
        return Err(hr);
    }
    let folder = ComPtr::from_raw(parent).ok_or(E_NOINTERFACE)?;
    let mut strret = [0u64; 34]; // Win64 STRRET (272 bytes)
    let strret_ptr = strret.as_mut_ptr().cast::<u8>();
    let hr = com_call_slot_raw(
        folder.as_ptr(),
        11,
        &[child as u64, SHGDN_FORPARSING as u64, strret_ptr as u64],
    )
    .map_or(E_FAIL, |v| v as HRESULT);
    if hr < 0 {
        return Err(hr);
    }
    let mut out = vec![0u16; INTERNET_MAX_URL_LENGTH];
    let conv = shlwapi::StrRetToBufW(
        strret_ptr,
        child,
        out.as_mut_ptr(),
        INTERNET_MAX_URL_LENGTH as u32,
    );
    if conv < 0 {
        return Err(conv);
    }
    let len = out.iter().position(|&c| c == 0).unwrap_or(out.len());
    out.truncate(len);
    Ok(out)
}

fn parse_url_scheme_ascii(url: &str) -> Option<&str> {
    let colon = url.find(':')?;
    if colon == 0 {
        return None;
    }
    let scheme = &url[..colon];
    let mut bytes = scheme.bytes();
    if !bytes.next()?.is_ascii_alphabetic() {
        return None;
    }
    if bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        Some(scheme)
    } else {
        None
    }
}

/// Mirrors `ieframe!_ValidateURL` (RVA `0x26994`): qualifies local paths and
/// scheme-less URLs, then rejects `URL_SCHEME_INVALID` (-1) and
/// `URL_SCHEME_SHELL` (12 / `0xc`).
unsafe fn qualify_and_validate_url(raw_units: &[u16]) -> Result<String, HRESULT> {
    if raw_units.is_empty() || raw_units.iter().any(|&u| u < 0x20) {
        return Err(E_INVALIDARG);
    }
    // URL_APPLY_DEFAULT prepends http:// even to arbitrary prose. Do not
    // persist a shortcut with a blank or whitespace-containing authority.
    let raw = String::from_utf16(raw_units).map_err(|_| E_INVALIDARG)?;
    if parse_url_scheme_ascii(&raw).is_none()
        && raw.split(['/', '\\', '?', '#']).next().is_some_and(|host| host.contains(char::is_whitespace))
    {
        return Err(E_INVALIDARG);
    }
    let mut input_z = Vec::with_capacity(raw_units.len() + 1);
    input_z.extend_from_slice(raw_units);
    input_z.push(0);

    let mut applied = vec![0u16; INTERNET_MAX_URL_LENGTH];
    let mut applied_len = applied.len() as u32;
    let hr = shlwapi::UrlApplySchemeW(
        input_z.as_ptr(),
        applied.as_mut_ptr(),
        &mut applied_len,
        URL_APPLY_DEFAULT | URL_APPLY_GUESSSCHEME | URL_APPLY_GUESSFILE,
    );
    let url_str = if hr == S_OK {
        let len = (applied_len as usize).min(applied.len());
        let actual = applied[..len].iter().position(|&c| c == 0).unwrap_or(len);
        String::from_utf16_lossy(&applied[..actual])
    } else if hr == S_FALSE {
        String::from_utf16_lossy(raw_units)
    } else {
        return Err(E_INVALIDARG);
    };

    let Some(scheme) = parse_url_scheme_ascii(&url_str) else {
        return Err(E_INVALIDARG);
    };
    if scheme.eq_ignore_ascii_case("shell") {
        return Err(E_INVALIDARG);
    }
    if ["http", "https", "ftp"].iter().any(|s| scheme.eq_ignore_ascii_case(s)) {
        let authority = url_str[scheme.len() + 1..].strip_prefix("//")
            .and_then(|s| s.split(['/', '?', '#']).next()).ok_or(E_INVALIDARG)?;
        if authority.is_empty() || authority.contains(char::is_whitespace) {
            return Err(E_INVALIDARG);
        }
    }
    Ok(url_str)
}

/// Mirrors `ieframe!_GetShortcutFileNameFromURL` (RVA `0x187d10`):
/// extracts the final non-empty URL path segment with extension stripped,
/// falling back to the host name when the path is empty.
fn derive_name_from_url(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r)?;
    let before_extra = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, path_raw) = match before_extra.find('/') {
        Some(idx) => (&before_extra[..idx], &before_extra[idx..]),
        None => (before_extra, ""),
    };
    let path_trimmed = path_raw.trim_end_matches(['/', '\\']);
    if !path_trimmed.is_empty() {
        let segment = path_trimmed.rsplit(['/', '\\']).next().unwrap_or("");
        let stem = match segment.rfind('.') {
            Some(dot) if dot > 0 => &segment[..dot],
            Some(_) => "",
            None => segment,
        };
        if !stem.is_empty() {
            return Some(stem.to_string());
        }
    }
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if !host.is_empty() {
        Some(host.to_string())
    } else {
        None
    }
}

/// Mirrors `ieframe!GetShortcutFileName` (RVA `0x1881fc`) plus optional
/// `PathYetAnotherMakeUniqueName` disambiguation when `b_unique != FALSE`.
unsafe fn build_shortcut_path(
    url: &str,
    title_opt: Option<&[u16]>,
    dir_opt: Option<&[u16]>,
    b_unique: BOOL,
) -> Result<Vec<u16>, HRESULT> {
    let ext_len = SHORTCUT_EXT.len();
    let max_title = MAX_PATH_CHARS - ext_len;

    let mut base_units: Vec<u16> = match title_opt {
        Some(t) if !t.is_empty() => t[..t.len().min(max_title - 1)].to_vec(),
        _ => {
            let derived = derive_name_from_url(url).unwrap_or_else(|| "New Shortcut".to_string());
            derived.encode_utf16().take(max_title - 1).collect()
        }
    };

    let dir_len = dir_opt.map_or(0, |d| d.len());
    // Retail budget: dir_len + 5 + ext_len + 1 <= MAX_PATH (260).
    let overhead = dir_len.checked_add(5 + ext_len).ok_or(E_FAIL)?;
    if overhead + 1 > MAX_PATH_CHARS {
        return Err(E_FAIL);
    }
    let max_base = MAX_PATH_CHARS - overhead;
    if base_units.len() > max_base {
        base_units.truncate(max_base);
    }
    if base_units.is_empty() {
        base_units.extend("New Shortcut".encode_utf16().take(max_base));
    }

    let mut name_buf = [0u16; MAX_PATH_CHARS];
    let mut pos = 0usize;
    for &u in &base_units {
        if pos + ext_len + 1 >= MAX_PATH_CHARS {
            break;
        }
        name_buf[pos] = u;
        pos += 1;
    }
    for &u in SHORTCUT_EXT {
        name_buf[pos] = u;
        pos += 1;
    }
    name_buf[pos] = 0;

    let mut full_buf = [0u16; MAX_PATH_CHARS];
    if let Some(dir_units) = dir_opt.filter(|d| !d.is_empty()) {
        let mut dir_z = Vec::with_capacity(dir_units.len() + 1);
        dir_z.extend_from_slice(dir_units);
        dir_z.push(0);
        if windows_storage::PathCleanupSpec(dir_z.as_ptr(), name_buf.as_mut_ptr()) < 0 {
            return Err(E_FAIL);
        }
        if shell32::PathCombineW(full_buf.as_mut_ptr(), dir_z.as_ptr(), name_buf.as_ptr()).is_null()
        {
            return Err(E_FAIL);
        }
    } else {
        if windows_storage::PathCleanupSpec(null(), name_buf.as_mut_ptr()) < 0 {
            return Err(E_FAIL);
        }
        full_buf = name_buf;
    }

    let full_len = full_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(full_buf.len());
    if full_len == 0 {
        return Err(E_FAIL);
    }

    if b_unique != FALSE {
        let ext_ptr = shell32::PathFindExtensionW(full_buf.as_ptr());
        let ext_offset = ((ext_ptr as usize).saturating_sub(full_buf.as_ptr() as usize)) / 2;
        let ext_offset = ext_offset.min(full_len);
        let Some(mut unique) = windows_storage::unique_shell_name(
            &full_buf[..full_len],
            ext_offset,
            MAX_PATH_CHARS,
            |cand| shell32::PathFileExistsW(cand.as_ptr()) != FALSE,
        ) else {
            return Err(E_FAIL);
        };
        if unique.last() == Some(&0) {
            unique.pop();
        }
        Ok(unique)
    } else {
        Ok(full_buf[..full_len].to_vec())
    }
}

unsafe fn persist_url_shortcut(path_units: &[u16], url: &str) -> HRESULT {
    let mut path_z = Vec::with_capacity(path_units.len() + 1);
    path_z.extend_from_slice(path_units);
    path_z.push(0);

    let handle = CreateFileW(
        path_z.as_ptr(),
        GENERIC_WRITE,
        FILE_SHARE_READ,
        null_mut(),
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        return hresult_from_win32(GetLastError());
    }

    let body = format!("[InternetShortcut]\r\nURL={url}\r\n");
    let bytes = body.as_bytes();
    let mut written: u32 = 0;
    let ok = WriteFile(
        handle,
        bytes.as_ptr().cast::<c_void>(),
        bytes.len() as u32,
        &mut written,
        null_mut(),
    );
    let write_err = if ok == FALSE || written as usize != bytes.len() {
        GetLastError()
    } else {
        0
    };
    let closed = CloseHandle(handle);

    if ok == FALSE || written as usize != bytes.len() {
        hresult_from_win32(if write_err == 0 { 29 } else { write_err })
    } else if closed == FALSE {
        hresult_from_win32(GetLastError().max(1))
    } else {
        S_OK
    }
}

/// Retail `shdocvw.#105` -> `ieframe.#105` (`CreateShortcutInDirEx`, RVA `0x187f40`).
pub(super) unsafe extern "win64" fn create_shortcut_in_dir_ex(
    p_params: *const CreateShortcutInDirParams,
) -> HRESULT {
    if p_params.is_null()
        || !guest::valid(
            p_params as usize,
            std::mem::size_of::<CreateShortcutInDirParams>(),
            false,
        )
    {
        return E_INVALIDARG;
    }
    let params = read_unaligned(p_params);

    if !params.psz_out.is_null() {
        if params.cch_out <= 0 || !guest::valid(params.psz_out as usize, 2, true) {
            return E_INVALIDARG;
        }
        // Matches CreateNewFavorite (RVA 0x187229) clearing *pszOut at entry.
        write_unaligned(params.psz_out, 0u16);
    }

    let Ok(title_opt) = read_wide_checked(params.psz_title, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };
    let Ok(dir_opt) = read_wide_checked(params.psz_dir, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };
    if !params.pcmd_target.is_null() && !valid_com_vtable(params.pcmd_target, 5) {
        return E_INVALIDARG;
    }

    let raw_url = match extract_pidl_url(params.pidl_target) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let url = match qualify_and_validate_url(&raw_url) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let shortcut_path = match build_shortcut_path(
        &url,
        title_opt.as_deref(),
        dir_opt.as_deref(),
        params.b_unique,
    ) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    // Pre-validate full writable output range before writing to disk so an
    // invalid/read-only/undersized heap buffer leaves no stray file behind.
    if !params.psz_out.is_null() {
        let cap = params.cch_out as usize;
        let write_units = shortcut_path.len().min(cap - 1) + 1;
        let Some(byte_len) = write_units.checked_mul(2) else {
            return E_INVALIDARG;
        };
        if !guest::valid(params.psz_out as usize, byte_len, true) {
            return E_INVALIDARG;
        }
    }

    let hr = persist_url_shortcut(&shortcut_path, &url);
    if hr < 0 {
        return hr;
    }

    if !params.psz_out.is_null() {
        if let Err(err_hr) =
            write_wide_checked(params.psz_out, params.cch_out as usize, &shortcut_path)
        {
            return err_hr;
        }
    }
    S_OK
}

/// Retail `shdocvw.#103` -> `ieframe.#103` (`CreateShortcutInDirW`, RVA `0x188110`).
pub(super) unsafe extern "win64" fn create_shortcut_in_dir_w(
    pidl: *const u8,
    psz_title: LPCWSTR,
    psz_dir: LPCWSTR,
    psz_out: LPWSTR,
    u_code_page: u32,
) -> HRESULT {
    let mut local_out = [0u16; MAX_PATH_CHARS];
    let (out_ptr, cch_out) = if !psz_out.is_null() {
        (psz_out, INTERNET_MAX_URL_LENGTH as i32)
    } else {
        (local_out.as_mut_ptr(), MAX_PATH_CHARS as i32)
    };
    let params = CreateShortcutInDirParams {
        pidl_target: pidl,
        psz_title,
        psz_dir,
        psz_out: out_ptr,
        cch_out,
        _code_page: u_code_page,
        b_unique: FALSE,
        _reserved_2c: 0,
        pcmd_target: null_mut(),
        _reserved_38: 0,
        _dw_flags: 0,
        _reserved_44: 0,
    };
    create_shortcut_in_dir_ex(&params)
}

unsafe fn is_internet_explorer_app() -> bool {
    let mut buf = [0u16; MAX_PATH_CHARS];
    let n = GetModuleFileNameW(null_mut(), buf.as_mut_ptr(), MAX_PATH_CHARS as u32) as usize;
    if n == 0 || n >= MAX_PATH_CHARS {
        return false;
    }
    buf[n] = 0;
    let file_ptr = shell32::PathFindFileNameW(buf.as_ptr());
    if file_ptr.is_null() {
        return false;
    }
    let start = ((file_ptr as usize).saturating_sub(buf.as_ptr() as usize)) / 2;
    if start >= n {
        return false;
    }
    let name = String::from_utf16_lossy(&buf[start..n]);
    name.eq_ignore_ascii_case("iexplore.exe")
}

unsafe fn resolve_system_dll_path(dll_name: &str) -> Option<Vec<u16>> {
    let dll_w = to_wide_z(dll_name);
    let hmod = GetModuleHandleW(dll_w.as_ptr());
    let mut buf = [0u16; MAX_PATH_CHARS];
    if !hmod.is_null() {
        let len = GetModuleFileNameW(hmod, buf.as_mut_ptr(), MAX_PATH_CHARS as u32) as usize;
        if len > 0 && len < MAX_PATH_CHARS {
            buf[len] = 0;
            return Some(buf[..=len].to_vec());
        }
    }
    let mut sys_dir = [0u16; MAX_PATH_CHARS];
    if shell32::SHGetFolderPathW(null_mut(), CSIDL_SYSTEM, null_mut(), 0, sys_dir.as_mut_ptr()) < 0
    {
        return None;
    }
    if shell32::PathCombineW(buf.as_mut_ptr(), sys_dir.as_ptr(), dll_w.as_ptr()).is_null() {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(buf[..=len.min(MAX_PATH_CHARS - 1)].to_vec())
}

/// Mirrors `ieframe!_GenerateIEIcons` (RVA `0x15ad94`) without host side effects.
unsafe fn query_ie_icon_cache_entries() -> (i32, i32) {
    let ie_htm_icon = resolve_system_dll_path("MSHTML.DLL")
        .map(|p| shell32::Shell_GetCachedImageIndexW(p.as_ptr(), 0, 0))
        .unwrap_or(-1);

    let probe = to_wide_z(r"C:\notexist.htm");
    let mut sfi = [0u8; SHFILEINFOW_SIZE];
    let ret = shell32::SHGetFileInfoW(
        probe.as_ptr(),
        FILE_ATTRIBUTE_NORMAL,
        sfi.as_mut_ptr(),
        SHFILEINFOW_SIZE as u32,
        SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES,
    );
    let sys_htm_icon = if ret != 0 {
        read_unaligned(sfi.as_ptr().add(8).cast::<i32>())
    } else {
        -1
    };
    (sys_htm_icon, ie_htm_icon)
}

/// Retail `shdocvw.#141` -> `ieframe.#141` (`IEInvalidateImageList`, RVA `0x15c010`).
pub(super) unsafe extern "win64" fn ie_invalidate_image_list() {
    let mut cache = IE_ICON_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.sys_htm_icon = -1;
    cache.ie_htm_icon = -1;
}

unsafe fn ie_map_pidl_inner(
    psf_parent: *mut c_void,
    pidl_child: *const u8,
    pi_selected_index: *mut i32,
    is_ie_app: bool,
) -> i32 {
    if !pi_selected_index.is_null() && !guest::valid(pi_selected_index as usize, 4, true) {
        return -1;
    }
    let mut icon =
        shell32::SHMapPIDLToSystemImageListIndex(psf_parent, pidl_child, pi_selected_index);
    if icon == -1 || !is_ie_app {
        return icon;
    }

    let (mut sys_htm, mut ie_htm) = {
        let cache = IE_ICON_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        (cache.sys_htm_icon, cache.ie_htm_icon)
    };
    if sys_htm == -1 {
        let (fresh_sys, fresh_ie_htm) = query_ie_icon_cache_entries();
        let mut cache = IE_ICON_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.sys_htm_icon == -1 {
            cache.sys_htm_icon = fresh_sys;
            cache.ie_htm_icon = fresh_ie_htm;
        }
        sys_htm = cache.sys_htm_icon;
        ie_htm = cache.ie_htm_icon;
    }

    if sys_htm != -1 && ie_htm >= 0 {
        let sel_matches = !pi_selected_index.is_null()
            && read_unaligned(pi_selected_index.cast::<i32>()) == sys_htm;
        if icon == sys_htm || sel_matches {
            icon = ie_htm;
            if !pi_selected_index.is_null() {
                write_unaligned(pi_selected_index, icon);
            }
        }
    }
    icon
}

/// Retail `shdocvw.#142` -> `ieframe.#142` (`IEMapPIDLToSystemImageListIndex`, RVA `0x15c080`).
pub(super) unsafe extern "win64" fn ie_map_pidl_to_system_image_list_index(
    psf_parent: *mut c_void,
    pidl_child: *const u8,
    pi_selected_index: *mut i32,
) -> i32 {
    ie_map_pidl_inner(
        psf_parent,
        pidl_child,
        pi_selected_index,
        is_internet_explorer_app(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_call_release, com_release, register_vtable_once, ComObj};
    use crate::types::TRUE;
    use std::sync::OnceLock;

    fn make_url_pidl_wide(url: &str) -> Vec<u8> {
        let mut out = Vec::new();
        // Item 0: 0x14-byte CLSID_Internet regitem
        out.extend_from_slice(&0x0014u16.to_le_bytes());
        out.push(0x1f);
        out.push(0x80);
        out.extend_from_slice(&CLSID_INTERNET.to_bytes());
        // Item 1: URLID_URL (0x61), flags 0x80 (UTF-16LE)
        let mut wide: Vec<u16> = url.encode_utf16().collect();
        wide.push(0);
        let cb1 = (8 + wide.len() * 2) as u16;
        out.extend_from_slice(&cb1.to_le_bytes());
        out.push(0x61);
        out.push(0x80);
        out.extend_from_slice(&0u32.to_le_bytes());
        for u in wide {
            out.extend_from_slice(&u.to_le_bytes());
        }
        // Terminator
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn make_url_pidl_ansi(url: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&0x0014u16.to_le_bytes());
        out.push(0x1f);
        out.push(0x80);
        out.extend_from_slice(&CLSID_INTERNET.to_bytes());
        let raw = url.as_bytes();
        let cb1 = (8 + raw.len() + 1) as u16;
        out.extend_from_slice(&cb1.to_le_bytes());
        out.push(0x61);
        out.push(0x00);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(raw);
        out.push(0);
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn shortcuts_103_105_create_unique_sanitize_and_validate() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("pf_shdocvw_sc53_{}_{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let target_file = dir.join("guide.txt");
        std::fs::write(&target_file, b"hello").unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\Sc53", &dir);

        unsafe {
            // Ordinal-only visibility per Wine 12 spec.
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 103),
                Some(create_shortcut_in_dir_w as *const ())
            );
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 105),
                Some(create_shortcut_in_dir_ex as *const ())
            );
            assert!(crate::lookup("shdocvw.dll", "CreateShortcutInDirW").is_none());
            assert!(crate::lookup("shdocvw.dll", "CreateShortcutInDirEx").is_none());
            assert!(crate::lookup_ordinal("shdocvw.dll", 102).is_some_and(crate::is_wine_stub));

            // Negative checks on #105 and #103.
            assert_eq!(create_shortcut_in_dir_ex(null()), E_INVALIDARG);
            assert_eq!(
                create_shortcut_in_dir_ex(0x1234usize as *const CreateShortcutInDirParams),
                E_INVALIDARG
            );

            let dir_w = to_wide_z(r"Q:\Sc53");
            let title_w = to_wide_z("My:Site*Link");
            let pidl_https = make_url_pidl_wide("https://example.invalid/docs/page.html?x=1#top");

            // Bad output pointer and zero cch_out rejected cleanly.
            assert_eq!(
                create_shortcut_in_dir_w(
                    pidl_https.as_ptr(),
                    title_w.as_ptr(),
                    dir_w.as_ptr(),
                    0x1234usize as LPWSTR,
                    0,
                ),
                E_INVALIDARG
            );
            let mut scratch_out = [0u16; 8];
            let mut zero_cch = CreateShortcutInDirParams {
                pidl_target: pidl_https.as_ptr(),
                psz_title: title_w.as_ptr(),
                psz_dir: dir_w.as_ptr(),
                psz_out: scratch_out.as_mut_ptr(),
                cch_out: 0,
                _code_page: 0,
                b_unique: FALSE,
                _reserved_2c: 0,
                pcmd_target: null_mut(),
                _reserved_38: 0,
                _dw_flags: 0,
                _reserved_44: 0,
            };
            assert_eq!(create_shortcut_in_dir_ex(&zero_cch), E_INVALIDARG);
            zero_cch.cch_out = 8;
            zero_cch.pcmd_target = 0x1234usize as *mut c_void;
            assert_eq!(create_shortcut_in_dir_ex(&zero_cch), E_INVALIDARG);

            // Rejected schemes: shell: (URL_SCHEME_SHELL=12) and scheme-less text.
            let shell_pidl = make_url_pidl_wide("shell:Desktop");
            let mut out_buf = [0u16; MAX_PATH_CHARS];
            assert_eq!(
                create_shortcut_in_dir_w(
                    shell_pidl.as_ptr(),
                    title_w.as_ptr(),
                    dir_w.as_ptr(),
                    out_buf.as_mut_ptr(),
                    0,
                ),
                E_INVALIDARG
            );
            let bad_url_pidl = make_url_pidl_ansi("plain text without scheme");
            assert_eq!(
                create_shortcut_in_dir_w(
                    bad_url_pidl.as_ptr(),
                    title_w.as_ptr(),
                    dir_w.as_ptr(),
                    out_buf.as_mut_ptr(),
                    0,
                ),
                E_INVALIDARG
            );

            // Positive #103 with sanitized title + unaligned output buffer.
            let mut raw_out = [0x5au8; MAX_PATH_CHARS * 2 + 4];
            let unaligned_out = raw_out.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                create_shortcut_in_dir_w(
                    pidl_https.as_ptr(),
                    title_w.as_ptr(),
                    dir_w.as_ptr(),
                    unaligned_out,
                    65001,
                ),
                S_OK
            );
            assert_eq!(raw_out[0], 0x5a);
            let created1 = crate::strings::from_wide(unaligned_out);
            assert!(created1.eq_ignore_ascii_case(r"Q:\Sc53\My-Site-Link.url"));
            let body1 = std::fs::read_to_string(dir.join("My-Site-Link.url")).unwrap();
            assert_eq!(
                body1,
                "[InternetShortcut]\r\nURL=https://example.invalid/docs/page.html?x=1#top\r\n"
            );

            // Positive #103 with NULL psz_out and NULL psz_title (derives "page.url" from URL path).
            assert_eq!(
                create_shortcut_in_dir_w(pidl_https.as_ptr(), null(), dir_w.as_ptr(), null_mut(), 0),
                S_OK
            );
            assert!(dir.join("page.url").is_file());

            // Positive #105 with unaligned params struct + b_unique = TRUE produces "My-Site-Link (2).url".
            let ex_params = CreateShortcutInDirParams {
                pidl_target: pidl_https.as_ptr(),
                psz_title: title_w.as_ptr(),
                psz_dir: dir_w.as_ptr(),
                psz_out: out_buf.as_mut_ptr(),
                cch_out: MAX_PATH_CHARS as i32,
                _code_page: 0,
                b_unique: TRUE,
                _reserved_2c: 0,
                pcmd_target: null_mut(),
                _reserved_38: 0,
                _dw_flags: 0,
                _reserved_44: 0,
            };
            let mut unaligned_params = [0xa5u8; std::mem::size_of::<CreateShortcutInDirParams>() + 4];
            write_unaligned(
                unaligned_params
                    .as_mut_ptr()
                    .add(1)
                    .cast::<CreateShortcutInDirParams>(),
                ex_params,
            );
            assert_eq!(
                create_shortcut_in_dir_ex(
                    unaligned_params
                        .as_ptr()
                        .add(1)
                        .cast::<CreateShortcutInDirParams>(),
                ),
                S_OK
            );
            assert_eq!((unaligned_params[0], *unaligned_params.last().unwrap()), (0xa5, 0xa5));
            let created2 = crate::strings::from_wide(out_buf.as_ptr());
            assert!(created2.eq_ignore_ascii_case(r"Q:\Sc53\My-Site-Link (2).url"));
            assert!(dir.join("My-Site-Link (2).url").is_file());

            // Positive #105 with host-only ANSI URL PIDL -> "example.invalid.url".
            let host_pidl = make_url_pidl_ansi("https://example.invalid/");
            let host_params = CreateShortcutInDirParams {
                pidl_target: host_pidl.as_ptr(),
                psz_title: null(),
                psz_dir: dir_w.as_ptr(),
                psz_out: out_buf.as_mut_ptr(),
                cch_out: MAX_PATH_CHARS as i32,
                _code_page: 0,
                b_unique: FALSE,
                _reserved_2c: 0,
                pcmd_target: null_mut(),
                _reserved_38: 0,
                _dw_flags: 0,
                _reserved_44: 0,
            };
            assert_eq!(create_shortcut_in_dir_ex(&host_params), S_OK);
            assert!(dir.join("example.invalid.url").is_file());

            // Positive #103 from a real shell filesystem PIDL -> file:///Q:/Sc53/guide.txt.
            let target_w = to_wide_z(r"Q:\Sc53\guide.txt");
            let fs_pidl = shell32::ILCreateFromPathW(target_w.as_ptr());
            assert!(!fs_pidl.is_null());
            let fs_title = to_wide_z("LocalGuide");
            assert_eq!(
                create_shortcut_in_dir_w(
                    fs_pidl,
                    fs_title.as_ptr(),
                    dir_w.as_ptr(),
                    out_buf.as_mut_ptr(),
                    0,
                ),
                S_OK
            );
            shell32::ILFree(fs_pidl);
            let fs_body = std::fs::read_to_string(dir.join("LocalGuide.url")).unwrap();
            assert!(fs_body.starts_with("[InternetShortcut]\r\nURL=file:///"));
            assert!(fs_body.to_ascii_lowercase().contains("guide.txt"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct StubCmdTarget;
    type StubCmdObj = ComObj<StubCmdTarget>;
    static STUB_CMD_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe extern "win64" fn stub_cmd_qi(
        _this: *mut StubCmdObj,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !ppv.is_null() {
            write_unaligned(ppv, null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn stub_cmd_noop(_this: *mut StubCmdObj) -> HRESULT {
        S_OK
    }

    fn stub_cmd_vtbl() -> *const usize {
        register_vtable_once(&STUB_CMD_VTBL, || {
            [
                stub_cmd_qi as *const () as usize,
                com_add_ref::<StubCmdTarget> as *const () as usize,
                com_release::<StubCmdTarget> as *const () as usize,
                stub_cmd_noop as *const () as usize,
                stub_cmd_noop as *const () as usize,
            ]
        })
    }

    #[test]
    fn image_list_141_142_map_invalidate_and_ie_remap() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("pf_shdocvw_il53_{}_{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let htm_file = dir.join("sample.htm");
        std::fs::write(&htm_file, b"<html></html>").unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\Il53", &dir);

        unsafe {
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 141),
                Some(ie_invalidate_image_list as *const ())
            );
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 142),
                Some(ie_map_pidl_to_system_image_list_index as *const ())
            );
            assert!(crate::lookup("shdocvw.dll", "IEInvalidateImageList").is_none());
            assert!(crate::lookup("shdocvw.dll", "IEMapPIDLToSystemImageListIndex").is_none());

            let mut desktop: *mut c_void = null_mut();
            assert_eq!(shell32::SHGetDesktopFolder(&mut desktop), S_OK);
            let dir_w = to_wide_z(r"Q:\Il53");
            let pidl_dir = shell32::ILCreateFromPathW(dir_w.as_ptr());
            assert!(!pidl_dir.is_null());

            // Negative checks: null/bad folder, null pidl, bad selected out pointer.
            assert_eq!(
                ie_map_pidl_to_system_image_list_index(null_mut(), pidl_dir, null_mut()),
                -1
            );
            assert_eq!(
                ie_map_pidl_to_system_image_list_index(
                    desktop,
                    pidl_dir,
                    0x1234usize as *mut i32,
                ),
                -1
            );

            // Positive mapping with unaligned selected-index pointer matches shell32.
            let mut raw_sel = [0x5au8; 8];
            let unaligned_sel = raw_sel.as_mut_ptr().add(1).cast::<i32>();
            let idx = ie_map_pidl_to_system_image_list_index(desktop, pidl_dir, unaligned_sel);
            let mut expected_sel = -1i32;
            let expected =
                shell32::SHMapPIDLToSystemImageListIndex(desktop, pidl_dir, &mut expected_sel);
            assert!(idx >= 0);
            assert_eq!(idx, expected);
            assert_eq!(read_unaligned(unaligned_sel), expected_sel);
            assert_eq!((raw_sel[0], raw_sel[5]), (0x5a, 0x5a));

            // NULL pi_selected_index also succeeds.
            assert_eq!(
                ie_map_pidl_to_system_image_list_index(desktop, pidl_dir, null_mut()),
                expected
            );

            // Verify IEInvalidateImageList resets the cache and IE-app remap path refreshes & remaps.
            ie_invalidate_image_list();
            assert_eq!(IE_ICON_CACHE.lock().unwrap().sys_htm_icon, -1);

            let htm_w = to_wide_z(r"Q:\Il53\sample.htm");
            let pidl_htm = shell32::ILCreateFromPathW(htm_w.as_ptr());
            assert!(!pidl_htm.is_null());
            let mut sel_ie = -1i32;
            let htm_idx = ie_map_pidl_inner(desktop, pidl_htm, &mut sel_ie, true);
            assert!(htm_idx >= 0);
            let cached_sys = IE_ICON_CACHE.lock().unwrap().sys_htm_icon;
            assert!(cached_sys >= 0);

            // Seed a distinct IE replacement index to verify remap of both normal and selected indices.
            {
                let mut cache = IE_ICON_CACHE.lock().unwrap();
                cache.sys_htm_icon = htm_idx;
                cache.ie_htm_icon = htm_idx + 7;
            }
            let mut remapped_sel = -1i32;
            assert_eq!(
                ie_map_pidl_inner(desktop, pidl_htm, &mut remapped_sel, true),
                htm_idx + 7
            );
            assert_eq!(remapped_sel, htm_idx + 7);

            // Invalidation clears the cached remap entry cleanly.
            ie_invalidate_image_list();
            {
                let cache = IE_ICON_CACHE.lock().unwrap();
                assert_eq!(cache.sys_htm_icon, -1);
                assert_eq!(cache.ie_htm_icon, -1);
            }

            // Validated pcmd_target COM object accepted by #105 without external effects.
            let cmd = ComObj::new(stub_cmd_vtbl(), StubCmdTarget);
            let url_pidl = make_url_pidl_wide("https://example.invalid/ok");
            let params = CreateShortcutInDirParams {
                pidl_target: url_pidl.as_ptr(),
                psz_title: null(),
                psz_dir: dir_w.as_ptr(),
                psz_out: null_mut(),
                cch_out: 0,
                _code_page: 0,
                b_unique: FALSE,
                _reserved_2c: 0,
                pcmd_target: cmd as *mut c_void,
                _reserved_38: 0,
                _dw_flags: 0,
                _reserved_44: 0,
            };
            assert_eq!(create_shortcut_in_dir_ex(&params), S_OK);
            assert!(dir.join("ok.url").is_file());
            assert_eq!(com_call_release(cmd as *mut c_void), 0);

            shell32::ILFree(pidl_htm);
            shell32::ILFree(pidl_dir);
            com_call_release(desktop);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
