//! Verified retail Windows x64 `shdocvw.dll` ordinal-only (`-noname`) error
//! dialog export:
//! - `#188` `SHIEErrorMsgBox`
//!
//! # Retail PE/PDB verification
//! Verified via read-only static disassembly (`llvm-objdump -p -d --no-show-raw-insn`)
//! and CodeView RSDS `S_PUB32` symbol matching against retail Windows 10 x64
//! `ieframe.dll` (`SHA-256 0072bca088382edc764d9babdca6baaeb9ca4a31abfbb745ed5b740cd2f0377c`,
//! ImageBase `0x180000000`, `ieframe.pdb` SHA-256
//! `2c097790b96d7ae5f290670707aed01830559f8d38e07df32d272353a81e7e41`) and
//! `shdocvw.dll` (`SHA-256 2ff99695792793e0c7967a3d2a3de3ba650e7e6b17f12beacb90e918b04535a6`,
//! `shdocvw.pdb` SHA-256
//! `47fdd16858aee60870810e0c838c00c2b4932b2fdde104b1040d33613e1830bf`):
//!
//! - `#188` `SHIEErrorMsgBox` (Wine 12 `dlls/shdocvw/shdocvw.spec`:
//!   `188 stub -noname SHIEErrorMsgBox`; retired to `SHUNIMPL.#225` in Win10
//!   `shdocvw.dll` when the implementation moved into `ieframe.dll` at RVA
//!   `0x1b9890..0x1b9ba8`, with four retail Win64 callers at RVAs `0x106d86`,
//!   `0x169f67`, `0x18a304`, `0x208f56`):
//!   - Signature:
//!     `int WINAPI SHIEErrorMsgBox(IShellBrowser *psb, HWND hwnd, HRESULT hrError, LPCWSTR pszErrorUnused, LPCWSTR pszUrl, UINT idError, UINT uType)`
//!   - Resolves error text into `szError[0x104]` (`260` WCHARs incl. NUL):
//!     - Checks the 5-entry HRESULT table (`0x180620210` + `0x18066e6f0`):
//!       `0x80072EE5` -> `0x1000`, `0x80072EE7` -> `0x1001`,
//!       `0x800C000D` -> `0x1002`, `0x800C0014` -> `0x1003`,
//!       `0x800C0007` -> `0x1004` via `LoadStringW(g_hinstMUI, id, szError, 0x104)`.
//!     - Otherwise loads fallback `LoadStringW(g_hinstMUI, 0x2df, szError, 0x104)`
//!       and formats:
//!       - For WinINet HRESULTs `0x80072EE0..=0x80072F9D` (`hr + 0x7FF8D120 <= 0xBD`):
//!         `FormatMessageW(FORMAT_MESSAGE_FROM_HMODULE, hWinInetMui, hr & 0xFFFF, ...)`
//!         against guest `wininet.dll.mui` / `wininet.dll` `RT_MESSAGETABLE`.
//!       - Otherwise:
//!         `FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, NULL, hr, ...)`.
//!   - Resolves a visible owner `HWND` and active `IShellBrowser *psb_local`:
//!     - Retains `psb` (`AddRef`, slot 1) when non-null.
//!     - If `!IsWindowVisible(hwnd)`: calls `psb->GetWindow(&hwnd)` (slot 3);
//!       if that fails or is not visible, clears `hwnd`, releases `psb_local`,
//!       queries `IUnknown_QueryService(psb, SID_STopLevelBrowser, IID_IShellBrowser)`
//!       (`{a9227c3c-7f8e-11d0-8cb0-00a0c92dbfe8}` /
//!       `{000214e2-0000-0000-c000-000000000046}`), and calls `GetWindow` on the
//!       top-level browser.
//!     - If no visible `HWND` is resolved, returns `IDCANCEL (2)` (`0x1801b9b0d`).
//!   - Brackets the modal dialog (`IEMessageBox`, RVA `0x522360`) with
//!     `psb_local->EnableModelessSB(FALSE)` (slot 9) before and
//!     `psb_local->EnableModelessSB(TRUE)` after, releasing any retained COM
//!     reference cleanly on exit.
//!   - `IEMessageBox` (`0x180522360`) loads `MAKEINTRESOURCEW(idError & 0xFFFF)`
//!     (`0x202` WCHAR cap) from guest MUI (`ieframe`/`shdocvw`/`shdoclc`),
//!     returning `0` with `ERROR_OUTOFMEMORY (14)` when absent (`0x1805224e8`);
//!     formats `%1 = pszUrl` (or `L""` if NULL) and `%2 = szError`; resolves the
//!     caption via `GetWebBrowserTitleResource` (`0x18015a7a4`: `0x3145` for
//!     `iexplore.exe`, else `mshtml.dll` `0x8cb`) and `s_ConstructTitleString`
//!     (`0x1805226c8`: fallback to `GetWindowTextW(hwnd, ..., 0x50)` +
//!     `"Program Manager"` `pszDesktopTitleW` property); and presents a genuine
//!     modal Win32 USER32 dialog (`present_modal_dialog`) without headless
//!     auto-acceptance or invented fallback strings.
//!
//! # Withheld / blocked ordinals from this audit
//! - `#102` (`CreateShortcutInDirA` in Wine 12 `shdocvw.spec`): **reused ordinal**
//!   conflict with retail Windows 10 x64 `shdocvw.#102 -> ieframe.#102`
//!   (`PromptBrowseInNewProcess`, RVA `0x250860`, 1-arg `HWND -> BOOL`); also
//!   explicitly guarded as a Wine stub in `shortcuts53.rs` and
//!   `exception_wine_stub.c`. No Win64 retail `CreateShortcutInDirA` binary exists.
//! - `#229` (`SafeOpenPromptForPackager` in Wine 12 `shdocvw.spec`): retired to
//!   `SHUNIMPL.#227` in retail Windows 10 x64 `shdocvw.dll`, absent from both
//!   `shdocvw.pdb` and `ieframe.pdb`, with no corroborated Win64 retail ABI.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::os::unix::fs::FileExt;
use std::ptr::{null, null_mut, read_unaligned};

use crate::com::{com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, guid, Guid};
use crate::kernel32::file::{create_file, get_file, FileKind, FILE_ATTRIBUTE_NORMAL};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::module::GetModuleFileNameW;
use crate::kernel32::process::FormatMessageW;
use crate::kernel32::string::{GetThreadUILanguage, GetUserDefaultUILanguage, LCIDToLocaleName};
use crate::kernel32::sysinfo::GetSystemDirectoryW;
use crate::kernel32::threads::{CloseHandle, GetCurrentThreadId};
use crate::misc::windows_storage::{present_modal_dialog, GuestStringResourceStore};
use crate::ntdll::resource_language_order;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::{err, FALSE, HMODULE, HRESULT, HWND, LPCWSTR};
use crate::user32::window;
use crate::misc::combase::interface::method;

const IID_ISHELLBROWSER: Guid = guid("000214e2-0000-0000-c000-000000000046");
const SID_STOPLEVELBROWSER: Guid = guid("a9227c3c-7f8e-11d0-8cb0-00a0c92dbfe8");
const IID_ISERVICEPROVIDER: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");

/// Retail 5-entry HRESULT -> `RT_STRING` (`0x1000..=0x1004`) lookup table
/// (`ieframe.dll` `0x180620210` + `0x18066e6f0`, `0x1801b9921..0x1801b9a22`).
const SPECIAL_HR_TABLE: [(HRESULT, u32); 5] = [
    (0x8007_2EE5u32 as HRESULT, 0x1000), // ERROR_INTERNET_INVALID_URL
    (0x8007_2EE7u32 as HRESULT, 0x1001), // ERROR_INTERNET_NAME_NOT_RESOLVED
    (0x800C_000Du32 as HRESULT, 0x1002), // INET_E_UNKNOWN_PROTOCOL
    (0x800C_0014u32 as HRESULT, 0x1003), // INET_E_REDIRECT_FAILED
    (0x800C_0007u32 as HRESULT, 0x1004), // INET_E_DATA_NOT_AVAILABLE
];

const IDS_DEFAULT_IE_ERROR: u32 = 0x02DF;
const IDS_IE_APP_TITLE: u32 = 0x3145;
const IDS_MSHTML_WEB_TITLE: u32 = 0x08CB;

const WININET_HR_OFFSET: u32 = 0x7FF8_D120; // -(0x8007_2EE0) mod 2^32
const WININET_HR_SPAN: u32 = 0xBD; // 0x8007_2EE0..=0x8007_2F9D

const FORMAT_MESSAGE_IGNORE_INSERTS: u32 = 0x0000_0200;
const FORMAT_MESSAGE_FROM_HMODULE: u32 = 0x0000_0800;
const FORMAT_MESSAGE_FROM_SYSTEM: u32 = 0x0000_1000;

const GENERIC_READ: u32 = 0x8000_0000;
const OPEN_EXISTING: u32 = 3;

const MAX_ERR_BUF_CCH: usize = 0x104; // 260 WCHARs incl. NUL (`0x1801b996f`)
const MAX_TEMPLATE_LOAD_CCH: usize = 0x202; // 514 WCHARs incl. NUL (`0x1805227c7`)
const MAX_TITLE_RES_CCH: usize = 0x50; // 80 WCHARs (`0x1805226f6`)
const MAX_MSHTML_TITLE_CCH: usize = 0x80; // 128 WCHARs (`0x18015a7e1`)
const MAX_GUEST_STR_CCH: usize = 4096;
const MAX_DIALOG_STR_CCH: usize = 4095;
const MAX_PRINTF_PAD_WIDTH: usize = 4096;

const MAX_SYS_DIR_CHARS: usize = 0x209;
const MAX_LOCALE_NAME_CHARS: usize = 85;
const MAX_MUI_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PE_SECTIONS: usize = 96;
const MAX_RSRC_DIR_ENTRIES: usize = 4096;
const MAX_MSGTABLE_BYTES: usize = 512 * 1024;

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;
const IMAGE_NT_OPTIONAL_HDR32_MAGIC: u16 = 0x010B;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const RT_MESSAGETABLE_TYPE: u32 = 11;
const MESSAGE_RESOURCE_UNICODE: u16 = 0x0001;
const LANG_NEUTRAL: u16 = 0x0000;
const LANG_EN_US: u16 = 0x0409;

const MB_TYPEMASK: u32 = 0x0000_000F;
const MB_ICONMASK: u32 = 0x0000_00F0;
const MB_USERICON: u32 = 0x0000_0080;
const MB_SYSTEMMODAL: u32 = 0x0000_1000;
const MB_TASKMODAL: u32 = 0x0000_2000;
const MB_HELP: u32 = 0x0000_4000;
const MB_DEFAULT_DESKTOP_ONLY: u32 = 0x0002_0000;
const MB_SERVICE_NOTIFICATION: u32 = 0x0020_0000;

const IDCANCEL: i32 = 2;

const ISHELLBROWSER_MIN_SLOTS: usize = 10; // slots 0..=9 (EnableModelessSB is slot 9)

fn validate_style(u_type: u32) -> Result<(), u32> {
    if (u_type & MB_TYPEMASK) > 6
        || (u_type & (MB_SYSTEMMODAL | MB_TASKMODAL)) == (MB_SYSTEMMODAL | MB_TASKMODAL)
    {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    if (u_type & (MB_HELP | MB_DEFAULT_DESKTOP_ONLY | MB_SERVICE_NOTIFICATION)) != 0
        || (u_type & MB_ICONMASK) == MB_USERICON
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

/// Checked page-by-page unaligned reader for a NUL-terminated UTF-16LE guest string.
/// Returns `None` if any byte up to and including the terminator is inaccessible.
unsafe fn read_guest_wide_bounded(ptr: LPCWSTR, max_units: usize) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return None;
    }
    let base = ptr as usize;
    if base <= u16::MAX as usize {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..max_units {
        let addr = base.checked_add(i.checked_mul(2)?)?;
        if inaccessible(addr, 2, false).is_some() {
            return None;
        }
        let u = read_unaligned(addr as *const u16);
        if u == 0 {
            return Some(out);
        }
        out.push(u);
    }
    Some(out)
}

/// RAII guard for a retained guest COM interface pointer; preserves `LastError`.
struct ComRefGuard(*mut c_void);

impl ComRefGuard {
    unsafe fn release_and_null(&mut self) {
        let ptr = self.0;
        self.0 = null_mut();
        if !ptr.is_null() && method(ptr, 2).is_ok() {
            let saved = last_error();
            let _ = com_call_release(ptr);
            set_last_error(saved);
        }
    }
}

impl Drop for ComRefGuard {
    fn drop(&mut self) {
        unsafe {
            self.release_and_null();
        }
    }
}

/// RAII guard balancing `IShellBrowser::EnableModelessSB(FALSE)` with
/// `EnableModelessSB(TRUE)` across the modal dialog call while preserving `LastError`.
struct ModelessGuard(*mut c_void);

impl Drop for ModelessGuard {
    fn drop(&mut self) {
        let ptr = self.0;
        if !ptr.is_null() {
            unsafe {
                let saved = last_error();
                if method(ptr, 9).is_ok() {
                    let _ = com_call_slot_raw(ptr, 9, &[1u64]);
                }
                set_last_error(saved);
            }
        }
    }
}

unsafe fn query_service_checked(
    obj: *mut c_void,
    sid: &Guid,
    iid: &Guid,
) -> Option<*mut c_void> {
    if method(obj, 0).is_err() {
        return None;
    }
    let mut p_sp: *mut c_void = null_mut();
    let hr_qi = com_call_qi(obj, &IID_ISERVICEPROVIDER, &mut p_sp);
    if hr_qi < 0 || p_sp.is_null() {
        return None;
    }
    let _sp_guard = ComRefGuard(p_sp);
    if method(p_sp, 3).is_err() {
        return None;
    }
    let mut out: *mut c_void = null_mut();
    let hr_qs = com_call_slot_raw(
        p_sp,
        3,
        &[
            sid as *const Guid as u64,
            iid as *const Guid as u64,
            &mut out as *mut *mut c_void as u64,
        ],
    )? as HRESULT;
    if hr_qs < 0 || out.is_null() {
        None
    } else {
        Some(out)
    }
}

unsafe fn shell_browser_get_window(psb: *mut c_void) -> Option<HWND> {
    if method(psb, 3).is_err() {
        return None;
    }
    let mut out: HWND = null_mut();
    let hr = com_call_slot_raw(psb, 3, &[&mut out as *mut HWND as u64])? as HRESULT;
    if hr < 0 || out.is_null() {
        None
    } else {
        Some(out)
    }
}

/// Opens available guest IE/shdocvw `RT_STRING` resource stores in retail
/// priority order (`ieframe`, `shdocvw`, `shdoclc`). Zero invented strings.
struct IeStringStores {
    stores: Vec<GuestStringResourceStore>,
}

impl IeStringStores {
    unsafe fn open() -> Self {
        let mut stores = Vec::new();
        for (dll, mui) in [
            ("ieframe.dll", "ieframe.dll.mui"),
            ("shdocvw.dll", "shdocvw.dll.mui"),
            ("shdoclc.dll", "shdoclc.dll.mui"),
        ] {
            if let Some(s) = GuestStringResourceStore::open_for_module(dll, mui) {
                stores.push(s);
            }
        }
        Self { stores }
    }

    fn load_string(&self, res_id: u32, max_cch: usize) -> Option<Vec<u16>> {
        for s in &self.stores {
            if let Some(v) = s.load_string(res_id, max_cch) {
                return Some(v);
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Bounded PE RT_MESSAGETABLE reader for guest wininet.dll.mui / wininet.dll
// ---------------------------------------------------------------------------

#[inline]
fn rd_u16(bytes: &[u8], off: usize) -> Option<u16> {
    let s = bytes.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn rd_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn search_message_table_slice(blob: &[u8], id: u32, max_cch: usize) -> Option<Vec<u16>> {
    if blob.len() < 4 || max_cch <= 1 {
        return None;
    }
    let num_blocks = rd_u32(blob, 0)? as usize;
    let header_end = 4usize.checked_add(num_blocks.checked_mul(12)?)?;
    if header_end > blob.len() {
        return None;
    }
    for b in 0..num_blocks {
        let blk_off = 4 + b * 12;
        let low_id = rd_u32(blob, blk_off)?;
        let high_id = rd_u32(blob, blk_off + 4)?;
        let mut off = rd_u32(blob, blk_off + 8)? as usize;
        if id < low_id || id > high_id {
            continue;
        }
        let target_idx = id - low_id;
        for idx in 0..=target_idx {
            let entry_len = rd_u16(blob, off)? as usize;
            let entry_flags = rd_u16(blob, off + 2)?;
            if entry_len < 4 || off.checked_add(entry_len).is_none_or(|e| e > blob.len()) {
                break;
            }
            if idx == target_idx {
                let payload = &blob[off + 4..off + entry_len];
                let limit = max_cch - 1;
                if (entry_flags & MESSAGE_RESOURCE_UNICODE) != 0 {
                    let mut units = Vec::new();
                    for chunk in payload.chunks_exact(2) {
                        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
                        if u == 0 {
                            break;
                        }
                        if units.len() < limit {
                            units.push(u);
                        }
                    }
                    return Some(units);
                } else {
                    let mut units = Vec::new();
                    for &ch in payload {
                        if ch == 0 {
                            break;
                        }
                        if units.len() < limit {
                            units.push(ch as u16);
                        }
                    }
                    return Some(units);
                }
            }
            off += entry_len;
        }
    }
    None
}

fn parse_pe_msgtable(bytes: &[u8], msg_id: u32, lang_order: &[u16], max_cch: usize) -> Option<Vec<u16>> {
    if rd_u16(bytes, 0)? != IMAGE_DOS_SIGNATURE {
        return None;
    }
    let pe_off = rd_u32(bytes, 0x3C)? as usize;
    if rd_u32(bytes, pe_off)? != IMAGE_NT_SIGNATURE {
        return None;
    }
    let num_sections = rd_u16(bytes, pe_off + 6)? as usize;
    if num_sections == 0 || num_sections > MAX_PE_SECTIONS {
        return None;
    }
    let opt_size = rd_u16(bytes, pe_off + 20)? as usize;
    let opt_off = pe_off.checked_add(24)?;
    let magic = rd_u16(bytes, opt_off)?;
    let (num_rva_rel, dd_rel) = match magic {
        IMAGE_NT_OPTIONAL_HDR32_MAGIC => (92usize, 96usize),
        IMAGE_NT_OPTIONAL_HDR64_MAGIC => (108usize, 112usize),
        _ => return None,
    };
    if opt_size < dd_rel + 24 {
        return None;
    }
    if rd_u32(bytes, opt_off + num_rva_rel)? <= 2 {
        return None;
    }
    let rsrc_rva = rd_u32(bytes, opt_off + dd_rel + 16)?;
    let rsrc_size = rd_u32(bytes, opt_off + dd_rel + 20)? as usize;
    if rsrc_rva == 0 || rsrc_size < 16 {
        return None;
    }

    let sec_base = opt_off.checked_add(opt_size)?;
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let s = sec_base.checked_add(i * 40)?;
        let vsize = rd_u32(bytes, s + 8)? as usize;
        let vaddr = rd_u32(bytes, s + 12)?;
        let raw_size = rd_u32(bytes, s + 16)? as usize;
        let raw_ptr = rd_u32(bytes, s + 20)? as usize;
        sections.push((vaddr, vsize, raw_ptr, raw_size));
    }

    let rva_to_slice = |rva: u32, len: usize| -> Option<&[u8]> {
        for &(vaddr, vsize, raw_ptr, raw_size) in &sections {
            let span = vsize.max(raw_size);
            if rva >= vaddr {
                let delta = (rva - vaddr) as usize;
                if delta < span && delta <= raw_size {
                    let avail = raw_size - delta;
                    if len <= avail {
                        let start = raw_ptr.checked_add(delta)?;
                        let end = start.checked_add(len)?;
                        return bytes.get(start..end);
                    }
                }
            }
        }
        None
    };

    let rsrc = rva_to_slice(rsrc_rva, rsrc_size)?;
    let find_id_entry = |dir_off: usize, target_id: u32| -> Option<u32> {
        let named = rd_u16(rsrc, dir_off.checked_add(12)?)? as usize;
        let id_count = rd_u16(rsrc, dir_off.checked_add(14)?)? as usize;
        let total = named.checked_add(id_count)?;
        if total > MAX_RSRC_DIR_ENTRIES {
            return None;
        }
        let entries_base = dir_off.checked_add(16)?;
        if entries_base.checked_add(total.checked_mul(8)?)? > rsrc.len() {
            return None;
        }
        let id_base = entries_base.checked_add(named.checked_mul(8)?)?;
        for i in 0..id_count {
            let e = id_base + i * 8;
            let name_or_id = rd_u32(rsrc, e)?;
            if (name_or_id & 0x8000_0000) == 0 && name_or_id == target_id {
                return rd_u32(rsrc, e + 4);
            }
        }
        None
    };

    let type_entry = find_id_entry(0, RT_MESSAGETABLE_TYPE)?;
    if (type_entry & 0x8000_0000) == 0 {
        return None;
    }
    let name_dir_off = (type_entry & 0x7FFF_FFFF) as usize;
    let named = rd_u16(rsrc, name_dir_off.checked_add(12)?)? as usize;
    let id_count = rd_u16(rsrc, name_dir_off.checked_add(14)?)? as usize;
    let total = named.checked_add(id_count)?;
    if total == 0 || total > MAX_RSRC_DIR_ENTRIES {
        return None;
    }
    let entries_base = name_dir_off.checked_add(16)?;
    if entries_base.checked_add(total.checked_mul(8)?)? > rsrc.len() {
        return None;
    }

    for i in 0..total {
        let e = entries_base + i * 8;
        let sub = rd_u32(rsrc, e + 4)?;
        if (sub & 0x8000_0000) == 0 {
            continue;
        }
        let lang_dir_off = (sub & 0x7FFF_FFFF) as usize;
        let l_named = rd_u16(rsrc, lang_dir_off.checked_add(12)?)? as usize;
        let l_ids = rd_u16(rsrc, lang_dir_off.checked_add(14)?)? as usize;
        let l_total = l_named.checked_add(l_ids)?;
        if l_ids == 0 || l_total > MAX_RSRC_DIR_ENTRIES {
            continue;
        }
        let l_base = lang_dir_off.checked_add(16)?;
        if l_base.checked_add(l_total.checked_mul(8)?)? > rsrc.len() {
            continue;
        }
        let l_id_base = l_base.checked_add(l_named.checked_mul(8)?)?;

        let mut best_rank: Option<(usize, usize)> = None;
        let mut en_us: Option<usize> = None;
        let mut neutral: Option<usize> = None;
        let mut first_valid: Option<usize> = None;
        for j in 0..l_ids {
            let le = l_id_base + j * 8;
            let lang_raw = rd_u32(rsrc, le)?;
            let data_field = rd_u32(rsrc, le + 4)?;
            if (lang_raw & 0x8000_0000) != 0 || (data_field & 0x8000_0000) != 0 {
                continue;
            }
            let data_off = data_field as usize;
            if data_off.checked_add(16).is_none_or(|end| end > rsrc.len()) {
                continue;
            }
            let lang_id = (lang_raw & 0xFFFF) as u16;
            if first_valid.is_none() {
                first_valid = Some(data_off);
            }
            if let Some(rank) = lang_order.iter().position(|&w| w != 0 && w == lang_id) {
                if best_rank.is_none_or(|(prev, _)| rank < prev) {
                    best_rank = Some((rank, data_off));
                }
            }
            if lang_id == LANG_EN_US && en_us.is_none() {
                en_us = Some(data_off);
            }
            if lang_id == LANG_NEUTRAL && neutral.is_none() {
                neutral = Some(data_off);
            }
        }
        let Some(data_off) = best_rank
            .map(|(_, o)| o)
            .or(en_us)
            .or(neutral)
            .or(first_valid)
        else {
            continue;
        };
        let data_rva = rd_u32(rsrc, data_off)?;
        let data_size = rd_u32(rsrc, data_off + 4)? as usize;
        if data_size < 4 || data_size > MAX_MSGTABLE_BYTES {
            continue;
        }
        if let Some(blob) = rva_to_slice(data_rva, data_size) {
            if let Some(found) = search_message_table_slice(blob, msg_id, max_cch) {
                return Some(found);
            }
        }
    }
    None
}

unsafe fn read_guest_pe_file_bytes(win_path: &str) -> Option<Vec<u8>> {
    let saved = last_error();
    let res = (|| -> Option<Vec<u8>> {
        let handle = create_file(
            win_path,
            GENERIC_READ,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
        )
        .ok()?;
        let file_obj = get_file(handle);
        let _ = CloseHandle(handle);
        let file_obj = file_obj.filter(|f| f.kind == FileKind::Disk)?;
        let meta = file_obj.file().metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let file_len = meta.len();
        if !(64..=MAX_MUI_FILE_BYTES).contains(&file_len) {
            return None;
        }
        let mut buf = Vec::new();
        buf.try_reserve_exact(file_len as usize).ok()?;
        buf.resize(file_len as usize, 0);
        file_obj.file().read_exact_at(&mut buf, 0).ok()?;
        Some(buf)
    })();
    set_last_error(saved);
    res
}

unsafe fn format_wininet_error(msg_id: u32) -> Option<Vec<u16>> {
    // 1. Live non-builtin guest wininet.dll.mui / wininet.dll via FormatMessageW.
    if let Some(loader) = crate::try_loader() {
        let mut live_bases: Vec<(bool, usize)> = Vec::new();
        for (is_mui, name) in [(true, "wininet.dll.mui"), (false, "wininet.dll")] {
            if let Some(base) = loader.get_module_handle(Some(name)) {
                if loader.is_module_live(base) && !loader.is_builtin_module(base) {
                    live_bases.push((is_mui, base));
                }
            }
        }
        live_bases.sort_by_key(|&(is_mui, _)| !is_mui);
        for (_, base) in live_bases {
            let mut buf = [0u16; MAX_ERR_BUF_CCH];
            let saved = last_error();
            let written = FormatMessageW(
                FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_IGNORE_INSERTS,
                base as HMODULE as *const c_void,
                msg_id,
                0,
                buf.as_mut_ptr(),
                buf.len() as u32,
                null(),
            );
            set_last_error(saved);
            if written > 0 {
                let len = (written as usize).min(buf.len() - 1);
                let end = buf[..len].iter().position(|&u| u == 0).unwrap_or(len);
                return Some(buf[..end].to_vec());
            }
        }
    }

    // 2. Bounded disk PE/MUI in guest %SystemRoot%\System32 (no code mapping / DllMain).
    let lang = {
        let t = GetThreadUILanguage();
        if t != 0 {
            t
        } else {
            GetUserDefaultUILanguage()
        }
    };
    let mut lang_order = resource_language_order(lang as u32);
    if lang != 0 && !lang_order.contains(&lang) {
        lang_order.insert(0, lang);
    }
    if !lang_order.contains(&LANG_EN_US) {
        lang_order.push(LANG_EN_US);
    }

    let locale_name = if lang != 0 {
        let mut lbuf = [0u16; MAX_LOCALE_NAME_CHARS];
        let n = LCIDToLocaleName(lang as u32, lbuf.as_mut_ptr(), lbuf.len() as i32, 0);
        if n > 1 {
            String::from_utf16(&lbuf[..(n as usize - 1)]).ok()
        } else {
            None
        }
    } else {
        None
    };

    let mut sys_buf = [0u16; MAX_SYS_DIR_CHARS];
    let sys_len = GetSystemDirectoryW(sys_buf.as_mut_ptr(), sys_buf.len() as u32) as usize;
    if sys_len == 0 || sys_len >= sys_buf.len() {
        return None;
    }
    let sys_dir = String::from_utf16(&sys_buf[..sys_len]).ok()?;
    let trimmed = sys_dir.trim_end_matches(['\\', '/']);

    let mut candidates = Vec::new();
    let push_uniq = |list: &mut Vec<String>, cand: String| {
        if !list.iter().any(|p| p.eq_ignore_ascii_case(&cand)) {
            list.push(cand);
        }
    };
    if let Some(loc) = locale_name.as_deref() {
        push_uniq(&mut candidates, format!("{trimmed}\\{loc}\\wininet.dll.mui"));
    }
    push_uniq(&mut candidates, format!("{trimmed}\\en-US\\wininet.dll.mui"));
    push_uniq(&mut candidates, format!("{trimmed}\\wininet.dll.mui"));
    push_uniq(&mut candidates, format!("{trimmed}\\wininet.dll"));

    for path in &candidates {
        if let Some(bytes) = read_guest_pe_file_bytes(path) {
            if let Some(units) = parse_pe_msgtable(&bytes, msg_id, &lang_order, MAX_ERR_BUF_CCH) {
                return Some(units);
            }
        }
    }
    None
}

unsafe fn resolve_error_text(hr_error: HRESULT, ie_stores: &IeStringStores) -> Vec<u16> {
    // Retail `0x1801b9947..0x1801b9a22`: 5-entry special HRESULT table -> 0x1000..=0x1004.
    for &(code, res_id) in &SPECIAL_HR_TABLE {
        if hr_error == code {
            return ie_stores
                .load_string(res_id, MAX_ERR_BUF_CCH)
                .unwrap_or_default();
        }
    }

    // Retail `0x1801b9963..0x1801b997a`: pre-load fallback 0x2df before FormatMessageW.
    let fallback = ie_stores
        .load_string(IDS_DEFAULT_IE_ERROR, MAX_ERR_BUF_CCH)
        .unwrap_or_default();

    let hr_u32 = hr_error as u32;
    if hr_u32.wrapping_add(WININET_HR_OFFSET) <= WININET_HR_SPAN {
        // Retail `0x1801b9980..0x1801b99db`: WinINet HRESULT range 0x80072EE0..=0x80072F9D.
        if let Some(units) = format_wininet_error(hr_u32 & 0xFFFF) {
            if !units.is_empty() {
                return units;
            }
        }
        return fallback;
    }

    // Retail `0x1801b99dd..0x1801b9a08`: FormatMessageW(FROM_SYSTEM | IGNORE_INSERTS = 0x1200).
    let mut buf = [0u16; MAX_ERR_BUF_CCH];
    let saved = last_error();
    let written = FormatMessageW(
        FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
        null(),
        hr_u32,
        0,
        buf.as_mut_ptr(),
        buf.len() as u32,
        null(),
    );
    set_last_error(saved);

    if written > 0 {
        let len = (written as usize).min(buf.len() - 1);
        let end = buf[..len].iter().position(|&u| u == 0).unwrap_or(len);
        return buf[..end].to_vec();
    }
    fallback
}

/// Bounded UTF-16 `FormatMessageW(FORMAT_MESSAGE_FROM_STRING, ...)` for two
/// string arguments (`%1` = URL, `%2` = error text), rejecting out-of-range
/// insert indices (`>= 3`) or unclosed `%!...` specifiers.
fn format_single_string_spec(spec: &[u16], value: &[u16]) -> Option<Vec<u16>> {
    let mut pos = 0usize;
    let mut left_align = false;
    while pos < spec.len() {
        match spec[pos] {
            0x2D => {
                left_align = true;
                pos += 1;
            }
            0x2B | 0x20 | 0x23 | 0x30 => pos += 1,
            _ => break,
        }
    }
    let mut width = 0usize;
    while pos < spec.len() && (0x30..=0x39).contains(&spec[pos]) {
        width = width
            .saturating_mul(10)
            .saturating_add((spec[pos] - 0x30) as usize)
            .min(MAX_PRINTF_PAD_WIDTH);
        pos += 1;
    }
    let mut precision: Option<usize> = None;
    if pos < spec.len() && spec[pos] == b'.' as u16 {
        pos += 1;
        let mut prec = 0usize;
        while pos < spec.len() && (0x30..=0x39).contains(&spec[pos]) {
            prec = prec
                .saturating_mul(10)
                .saturating_add((spec[pos] - 0x30) as usize)
                .min(MAX_PRINTF_PAD_WIDTH);
            pos += 1;
        }
        precision = Some(prec);
    }
    if pos < spec.len() && matches!(spec[pos], 0x6C | 0x77 | 0x68) {
        // 'l', 'w', 'h'
        pos += 1;
    }
    if pos + 1 != spec.len() || !matches!(spec[pos], 0x73 | 0x53) {
        // 's' / 'S'
        return None;
    }
    let truncated = match precision {
        Some(p) => &value[..value.len().min(p)],
        None => value,
    };
    let pad = width.saturating_sub(truncated.len());
    let mut out = Vec::with_capacity(truncated.len().saturating_add(pad));
    if left_align {
        out.extend_from_slice(truncated);
        out.resize(out.len() + pad, b' ' as u16);
    } else {
        out.resize(pad, b' ' as u16);
        out.extend_from_slice(truncated);
    }
    Some(out)
}

fn format_message_two_args(
    template: &[u16],
    arg1: &[u16],
    arg2: &[u16],
    cap: usize,
) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let push_u16 = |dst: &mut Vec<u16>, u: u16| {
        if dst.len() < cap {
            dst.push(u);
        }
    };
    let push_slice = |dst: &mut Vec<u16>, s: &[u16]| {
        let room = cap.saturating_sub(dst.len());
        let take = s.len().min(room);
        dst.extend_from_slice(&s[..take]);
    };

    while i < template.len() {
        let ch = template[i];
        if ch != b'%' as u16 {
            push_u16(&mut out, ch);
            i += 1;
            continue;
        }
        i += 1;
        if i >= template.len() {
            push_u16(&mut out, b'%' as u16);
            break;
        }
        let next = template[i];
        match next {
            0x30 => break, // %0 terminates cleanly
            0x31..=0x39 => {
                let mut num = (next - 0x30) as u32;
                i += 1;
                if i < template.len() && (0x30..=0x39).contains(&template[i]) {
                    num = num * 10 + (template[i] - 0x30) as u32;
                    i += 1;
                }
                let val = match num {
                    1 => arg1,
                    2 => arg2,
                    _ => return None,
                };
                let mut spec: Option<&[u16]> = None;
                if i < template.len() && template[i] == b'!' as u16 {
                    let spec_start = i + 1;
                    let rel_end = template[spec_start..]
                        .iter()
                        .position(|&u| u == b'!' as u16)?;
                    spec = Some(&template[spec_start..spec_start + rel_end]);
                    i = spec_start + rel_end + 1;
                }
                if let Some(sp) = spec {
                    let formatted = format_single_string_spec(sp, val)?;
                    push_slice(&mut out, &formatted);
                } else {
                    push_slice(&mut out, val);
                }
            }
            0x25 => {
                push_u16(&mut out, b'%' as u16);
                i += 1;
            }
            0x20 | 0x2E | 0x21 => {
                push_u16(&mut out, next);
                i += 1;
            }
            0x6E => {
                push_u16(&mut out, b'\r' as u16);
                push_u16(&mut out, b'\n' as u16);
                i += 1;
            }
            0x72 => {
                push_u16(&mut out, b'\r' as u16);
                i += 1;
            }
            0x74 => {
                push_u16(&mut out, b'\t' as u16);
                i += 1;
            }
            _ => {
                push_u16(&mut out, next);
                i += 1;
            }
        }
    }
    Some(out)
}

unsafe fn is_iexplore_process() -> bool {
    let mut buf = [0u16; MAX_ERR_BUF_CCH];
    let n = GetModuleFileNameW(null_mut(), buf.as_mut_ptr(), buf.len() as u32) as usize;
    if n == 0 || n >= buf.len() {
        return false;
    }
    let path = String::from_utf16_lossy(&buf[..n]);
    let leaf = path.rsplit(['\\', '/']).next().unwrap_or("");
    leaf.eq_ignore_ascii_case("iexplore.exe")
}

/// Resolves the dialog caption per retail `GetWebBrowserTitleResource` (`0x18015a7a4`)
/// and `CIEMessageBoxHelper::s_ConstructTitleString` (`0x1805226c8`).
unsafe fn resolve_title(hwnd: HWND, ie_stores: &IeStringStores) -> String {
    if is_iexplore_process() {
        if let Some(units) = ie_stores.load_string(IDS_IE_APP_TITLE, MAX_TITLE_RES_CCH) {
            return String::from_utf16_lossy(&units);
        }
    } else {
        for (dll, mui) in [
            ("mshtml.dll", "mshtml.dll.mui"),
            ("edgehtml.dll", "edgehtml.dll.mui"),
        ] {
            if let Some(store) = GuestStringResourceStore::open_for_module(dll, mui) {
                if let Some(units) = store.load_string(IDS_MSHTML_WEB_TITLE, MAX_MSHTML_TITLE_CCH) {
                    return String::from_utf16_lossy(&units);
                }
            }
        }
    }

    // Fallback (`0x18052270b..0x18052276a`): owner window text (up to 0x50 WCHARs),
    // checking `"Program Manager"` + `GetPropW(hwnd, L"pszDesktopTitleW")` on current thread.
    if hwnd.is_null() {
        return String::new();
    }
    let mut buf = [0u16; MAX_TITLE_RES_CCH];
    let copied = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if copied <= 0 {
        return String::new();
    }
    let n = (copied as usize).min(buf.len() - 1);
    let end = buf[..n].iter().position(|&u| u == 0).unwrap_or(n);
    let title = String::from_utf16_lossy(&buf[..end]);
    if title == "Program Manager"
        && window::GetWindowThreadProcessId(hwnd, null_mut()) == GetCurrentThreadId()
    {
        let prop_name = to_wide_z("pszDesktopTitleW");
        let prop = window::GetPropW(hwnd, prop_name.as_ptr());
        if prop != 0 {
            if let Some(custom) = read_guest_wide_bounded(prop as LPCWSTR, MAX_GUEST_STR_CCH) {
                return String::from_utf16_lossy(&custom);
            }
        }
    }
    title
}

/// Retail `shdocvw.#188` (`SHIEErrorMsgBox`, verified against Win10 x64
/// `ieframe.dll` RVA `0x1b9890..0x1b9ba8`, ordinal-only `-noname` in Wine 12).
pub(super) unsafe extern "win64" fn sh_ie_error_msg_box(
    psb: *mut c_void,
    hwnd: HWND,
    hr_error: HRESULT,
    _psz_error_unused: LPCWSTR,
    psz_url: LPCWSTR,
    id_error: u32,
    u_type: u32,
) -> i32 {
    // 1. Snapshot optional guest `psz_url` via checked unaligned reads before COM/UI callbacks.
    let url_units: Vec<u16> = if psz_url.is_null() {
        Vec::new()
    } else {
        match read_guest_wide_bounded(psz_url, MAX_GUEST_STR_CCH) {
            Some(v) => v,
            None => {
                set_last_error(err::ERROR_NOACCESS);
                return 0;
            }
        }
    };

    // Validate optional `IShellBrowser *psb` vtable before invoking any COM slot.
    if !psb.is_null() && [1, 2, ISHELLBROWSER_MIN_SLOTS - 1].into_iter().any(|i| method(psb, i).is_err()) {
        set_last_error(err::ERROR_NOACCESS);
        return 0;
    }

    // 2. Open guest IE/shdocvw MUI stores and resolve `szError[0x104]` from `hr_error`.
    let ie_stores = IeStringStores::open();
    let err_units = resolve_error_text(hr_error, &ie_stores);

    // 3. Retain `psb` (`AddRef`) and resolve a visible owner `HWND` (`0x1801b9a28..0x1801b9b10`).
    let mut psb_local = ComRefGuard(null_mut());
    if !psb.is_null() {
        if method(psb, 1).is_err() || com_call_add_ref(psb) == 0 {
            set_last_error(err::ERROR_NOACCESS);
            return 0;
        }
        psb_local.0 = psb;
    }

    let mut hwnd_target = hwnd;
    if hwnd_target.is_null() || window::IsWindowVisible(hwnd_target) == FALSE {
        let mut resolved = false;
        if !psb.is_null() {
            if let Some(h) = shell_browser_get_window(psb) {
                if window::IsWindowVisible(h) != FALSE {
                    hwnd_target = h;
                    resolved = true;
                }
            }
        }
        if !resolved {
            hwnd_target = null_mut();
            psb_local.release_and_null();
            if !psb.is_null() {
                if let Some(p_top) =
                    query_service_checked(psb, &SID_STOPLEVELBROWSER, &IID_ISHELLBROWSER)
                {
                    psb_local.0 = p_top;
                    if let Some(h) = shell_browser_get_window(p_top) {
                        if window::IsWindowVisible(h) != FALSE {
                            hwnd_target = h;
                        }
                    }
                }
            }
        }
    }

    // Retail `0x1801b9b0d -> 0x1801b9b7f`: no visible owner window -> IDCANCEL (2).
    if hwnd_target.is_null() || !window::exists(hwnd_target as usize) {
        return IDCANCEL;
    }

    // 4. Disable browser modeless UI before entering the modal dialog (`0x1801b9b12`).
    //    `modeless_guard` drops before `psb_local`, restoring EnableModelessSB(TRUE)
    //    before `psb_local->Release()`.
    let _modeless_guard = if !psb_local.0.is_null() && method(psb_local.0, 9).is_ok() {
        let _ = com_call_slot_raw(psb_local.0, 9, &[0u64]);
        ModelessGuard(psb_local.0)
    } else {
        ModelessGuard(null_mut())
    };

    // 5. `IEMessageBox` phase (`0x180522360..0x180522538`).
    if let Err(code) = validate_style(u_type) {
        set_last_error(code);
        return 0;
    }

    // Retail `0x1801b9b2b`: `movzwl 0x1c8(%rbp), %r8d` truncates `id_error` to 16 bits.
    let template_id = (id_error & 0xFFFF) as u16;
    let Some(template_units) = (template_id != 0)
        .then(|| ie_stores.load_string(template_id as u32, MAX_TEMPLATE_LOAD_CCH))
        .flatten()
    else {
        // Retail `0x18052242a -> 0x1805224e8`: missing string resource -> ERROR_OUTOFMEMORY (14), return 0.
        set_last_error(err::ERROR_OUTOFMEMORY);
        return 0;
    };

    let body_units = if template_units.is_empty() {
        Vec::new()
    } else {
        let Some(formatted) =
            format_message_two_args(&template_units, &url_units, &err_units, MAX_DIALOG_STR_CCH)
        else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return 0;
        };
        formatted
    };
    let body = String::from_utf16_lossy(&body_units);
    let caption = resolve_title(hwnd_target, &ie_stores);

    // Release resource stores before entering the modal message loop.
    drop(ie_stores);

    // 6. Present genuine guest Win32 modal dialog (zero headless auto-acceptance).
    present_modal_dialog(hwnd_target, &caption, &body, u_type)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::ptr::write_unaligned;
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::OnceLock;

    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, IID_IUnknown};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::path::tests::temp_mount;
    use crate::types::{BOOL, E_FAIL, E_NOINTERFACE, S_OK, TRUE};
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};
    use crate::user32::{dialog, input, message, misc, wm, ws, LPARAM, LRESULT, WPARAM};

    const PAGE_STRIDE: usize = 0x4000;
    const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

    const IDOK: i32 = 1;
    const IDNO: i32 = 7;
    const IDICON: i32 = 20;
    const IDTEXT: i32 = 0xFFFF;

    const MB_OK: u32 = 0x0000_0000;
    const MB_OKCANCEL: u32 = 0x0000_0001;
    const MB_YESNO: u32 = 0x0000_0004;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_DEFBUTTON2: u32 = 0x0000_0100;

    fn put16(buf: &mut [u8], off: usize, v: u16) {
        buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn put32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn build_synthetic_mui_pe(pe32_plus: bool, lang_id: u16, entries: &[(u16, &str)]) -> Vec<u8> {
        let mut blocks: Vec<(u16, [Option<String>; 16])> = Vec::new();
        for &(id, text) in entries {
            let bid = (id >> 4) + 1;
            let slot = (id & 0x0F) as usize;
            if let Some((_, arr)) = blocks.iter_mut().find(|(b, _)| *b == bid) {
                arr[slot] = Some(text.to_string());
            } else {
                let mut arr: [Option<String>; 16] = Default::default();
                arr[slot] = Some(text.to_string());
                blocks.push((bid, arr));
            }
        }
        blocks.sort_by_key(|(b, _)| *b);

        const RSRC_RVA: u32 = 0x1000;

        let block_count = blocks.len();
        let name_dir_off = 24usize;
        let lang_dirs_base = name_dir_off + 16 + block_count * 8;
        let data_entries_base = lang_dirs_base + block_count * 24;
        let mut rsrc = vec![0u8; (data_entries_base + block_count * 16 + 3) & !3];

        put16(&mut rsrc, 14, 1);
        put32(&mut rsrc, 16, 6); // RT_STRING
        put32(&mut rsrc, 20, 0x8000_0000 | name_dir_off as u32);

        put16(&mut rsrc, name_dir_off + 14, block_count as u16);

        for (i, (bid, arr)) in blocks.iter().enumerate() {
            let lang_dir_off = lang_dirs_base + i * 24;
            let data_entry_off = data_entries_base + i * 16;

            put32(&mut rsrc, name_dir_off + 16 + i * 8, *bid as u32);
            put32(&mut rsrc, name_dir_off + 20 + i * 8, 0x8000_0000 | lang_dir_off as u32);

            put16(&mut rsrc, lang_dir_off + 14, 1);
            put32(&mut rsrc, lang_dir_off + 16, lang_id as u32);
            put32(&mut rsrc, lang_dir_off + 20, data_entry_off as u32);

            while rsrc.len() % 4 != 0 {
                rsrc.push(0);
            }
            let blob_off = rsrc.len();
            for slot in arr {
                let units: Vec<u16> = slot
                    .as_deref()
                    .map(|s| s.encode_utf16().collect())
                    .unwrap_or_default();
                rsrc.extend_from_slice(&(units.len() as u16).to_le_bytes());
                for u in units {
                    rsrc.extend_from_slice(&u.to_le_bytes());
                }
            }
            let blob_len = rsrc.len() - blob_off;
            put32(&mut rsrc, data_entry_off, RSRC_RVA + blob_off as u32);
            put32(&mut rsrc, data_entry_off + 4, blob_len as u32);
        }

        wrap_rsrc_in_pe(pe32_plus, &rsrc)
    }

    fn build_synthetic_msgtable_pe(lang_id: u16, msg_id: u32, text: &str) -> Vec<u8> {
        const RSRC_RVA: u32 = 0x1000;
        let name_dir_off = 24usize;
        let lang_dir_off = name_dir_off + 24;
        let data_entry_off = lang_dir_off + 24;
        let blob_off = (data_entry_off + 16 + 3) & !3;

        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.push(0);
        let entry_len = ((4 + units.len() * 2 + 3) & !3) as u16;
        let mut blob = Vec::new();
        blob.extend_from_slice(&1u32.to_le_bytes()); // NumberOfBlocks
        blob.extend_from_slice(&msg_id.to_le_bytes()); // LowId
        blob.extend_from_slice(&msg_id.to_le_bytes()); // HighId
        blob.extend_from_slice(&16u32.to_le_bytes()); // OffsetToEntries
        blob.extend_from_slice(&entry_len.to_le_bytes());
        blob.extend_from_slice(&MESSAGE_RESOURCE_UNICODE.to_le_bytes());
        for u in units {
            blob.extend_from_slice(&u.to_le_bytes());
        }
        while blob.len() < 16 + entry_len as usize {
            blob.push(0);
        }

        let mut rsrc = vec![0u8; blob_off];
        put16(&mut rsrc, 14, 1);
        put32(&mut rsrc, 16, RT_MESSAGETABLE_TYPE);
        put32(&mut rsrc, 20, 0x8000_0000 | name_dir_off as u32);

        put16(&mut rsrc, name_dir_off + 14, 1);
        put32(&mut rsrc, name_dir_off + 16, 1);
        put32(&mut rsrc, name_dir_off + 20, 0x8000_0000 | lang_dir_off as u32);

        put16(&mut rsrc, lang_dir_off + 14, 1);
        put32(&mut rsrc, lang_dir_off + 16, lang_id as u32);
        put32(&mut rsrc, lang_dir_off + 20, data_entry_off as u32);

        put32(&mut rsrc, data_entry_off, RSRC_RVA + blob_off as u32);
        put32(&mut rsrc, data_entry_off + 4, blob.len() as u32);
        rsrc.extend_from_slice(&blob);

        wrap_rsrc_in_pe(true, &rsrc)
    }

    fn wrap_rsrc_in_pe(pe32_plus: bool, rsrc: &[u8]) -> Vec<u8> {
        const RSRC_RVA: u32 = 0x1000;
        const RSRC_RAW_OFF: usize = 0x200;

        let rsrc_vsize = rsrc.len() as u32;
        let rsrc_raw_size = (rsrc.len() + 0x1FF) & !0x1FF;
        let size_of_image = RSRC_RVA + ((rsrc_vsize + 0xFFF) & !0xFFF);
        let mut out = vec![0u8; RSRC_RAW_OFF + rsrc_raw_size];

        out[0] = b'M';
        out[1] = b'Z';
        put32(&mut out, 0x3C, 0x40);
        out[0x40] = b'P';
        out[0x41] = b'E';

        let (machine, opt_size, opt_magic, num_rva_rel, dd_rel) = if pe32_plus {
            (0x8664u16, 240u16, IMAGE_NT_OPTIONAL_HDR64_MAGIC, 108usize, 112usize)
        } else {
            (0x014Cu16, 224u16, IMAGE_NT_OPTIONAL_HDR32_MAGIC, 92usize, 96usize)
        };
        put16(&mut out, 0x44, machine);
        put16(&mut out, 0x46, 1);
        put16(&mut out, 0x54, opt_size);
        put16(&mut out, 0x56, 0x2102);

        let opt_off = 0x58usize;
        put16(&mut out, opt_off, opt_magic);
        put32(&mut out, opt_off + 56, size_of_image);
        put32(&mut out, opt_off + 60, RSRC_RAW_OFF as u32);
        put32(&mut out, opt_off + num_rva_rel, 16);
        put32(&mut out, opt_off + dd_rel + 16, RSRC_RVA);
        put32(&mut out, opt_off + dd_rel + 20, rsrc_vsize);

        let sec_off = opt_off + opt_size as usize;
        out[sec_off..sec_off + 5].copy_from_slice(b".rsrc");
        put32(&mut out, sec_off + 8, rsrc_vsize);
        put32(&mut out, sec_off + 12, RSRC_RVA);
        put32(&mut out, sec_off + 16, rsrc_raw_size as u32);
        put32(&mut out, sec_off + 20, RSRC_RAW_OFF as u32);
        put32(&mut out, sec_off + 36, 0x4000_0040);

        out[RSRC_RAW_OFF..RSRC_RAW_OFF + rsrc.len()].copy_from_slice(rsrc);
        out
    }

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let len = window::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..(n as usize).min(len as usize)])
    }

    unsafe fn create_test_window(title: &str, visible: bool) -> HWND {
        let cls = to_wide_z("Static");
        let name = to_wide_z(title);
        let style = if visible { ws::POPUP | ws::VISIBLE } else { ws::POPUP };
        let h = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            name.as_ptr(),
            style,
            0,
            0,
            120,
            40,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        h
    }

    enum DismissAction {
        ClickButton(i32),
        Close,
        CloseThenClick(i32),
    }

    struct HookPlan {
        action: DismissAction,
        owner_to_check: HWND,
        modeless_counter: Option<*const AtomicI32>,
        captured_caption: String,
        captured_body: String,
        captured_focus_id: i32,
        owner_disabled_during_modal: bool,
        modeless_state_during_modal: i32,
        has_icon: bool,
        fired: bool,
    }

    impl HookPlan {
        fn new(
            action: DismissAction,
            owner_to_check: HWND,
            modeless_counter: Option<*const AtomicI32>,
        ) -> Self {
            Self {
                action,
                owner_to_check,
                modeless_counter,
                captured_caption: String::new(),
                captured_body: String::new(),
                captured_focus_id: 0,
                owner_disabled_during_modal: false,
                modeless_state_during_modal: -99,
                has_icon: false,
                fired: false,
            }
        }
    }

    thread_local! {
        static TEST_HOOK_PLAN: RefCell<Option<HookPlan>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_callwndproc_hook(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = read_unaligned(lparam as *const CWPSTRUCT);
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                if !dialog::GetDlgItem(hdlg, IDTEXT).is_null() {
                    let should_run = TEST_HOOK_PLAN.with(|p| {
                        p.borrow_mut().as_mut().is_some_and(|plan| {
                            if plan.fired {
                                false
                            } else {
                                plan.fired = true;
                                true
                            }
                        })
                    });
                    if should_run {
                        let caption = read_window_text(hdlg);
                        let txt = dialog::GetDlgItem(hdlg, IDTEXT);
                        let body = if txt.is_null() {
                            String::new()
                        } else {
                            read_window_text(txt)
                        };
                        let has_icon = !dialog::GetDlgItem(hdlg, IDICON).is_null();
                        let focus = input::GetFocus();
                        let focus_id = if focus.is_null() {
                            0
                        } else {
                            dialog::GetDlgCtrlID(focus)
                        };
                        let (owner, mc_ptr) = TEST_HOOK_PLAN.with(|p| {
                            let b = p.borrow();
                            let pl = b.as_ref().unwrap();
                            (pl.owner_to_check, pl.modeless_counter)
                        });
                        let owner_disabled =
                            !owner.is_null() && window::IsWindowEnabled(owner) == FALSE;
                        let modeless_val = mc_ptr
                            .map(|p| (*p).load(Ordering::SeqCst))
                            .unwrap_or(-99);

                        TEST_HOOK_PLAN.with(|p| {
                            if let Some(plan) = p.borrow_mut().as_mut() {
                                plan.captured_caption = caption;
                                plan.captured_body = body;
                                plan.captured_focus_id = focus_id;
                                plan.owner_disabled_during_modal = owner_disabled;
                                plan.modeless_state_during_modal = modeless_val;
                                plan.has_icon = has_icon;
                            }
                        });

                        let act = TEST_HOOK_PLAN.with(|p| match p.borrow().as_ref().unwrap().action {
                            DismissAction::ClickButton(id) => (0, id),
                            DismissAction::Close => (1, 0),
                            DismissAction::CloseThenClick(id) => (2, id),
                        });
                        match act {
                            (0, id) => {
                                let btn = dialog::GetDlgItem(hdlg, id);
                                assert!(!btn.is_null());
                                message::PostMessageW(btn, wm::BM_CLICK, 0, 0);
                            }
                            (1, _) => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                            }
                            (2, id) => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                                let btn = dialog::GetDlgItem(hdlg, id);
                                assert!(!btn.is_null());
                                message::PostMessageW(btn, wm::BM_CLICK, 0, 0);
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    unsafe fn with_hook_plan<F: FnOnce()>(plan: HookPlan, f: F) -> HookPlan {
        TEST_HOOK_PLAN.with(|p| *p.borrow_mut() = Some(plan));
        let hook_ptr = test_callwndproc_hook as *const () as usize;
        crate::register_native_va(hook_ptr as u64, hook_ptr);
        let hhk = SetWindowsHookExW(misc::WH_CALLWNDPROC, hook_ptr, null_mut(), GetCurrentThreadId());
        assert_ne!(hhk, 0);
        f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        TEST_HOOK_PLAN.with(|p| p.borrow_mut().take().unwrap())
    }

    struct MockBrowserInner {
        hwnd: HWND,
        top_browser: *mut c_void,
        get_window_calls: AtomicU32,
        enable_disable_calls: AtomicU32,
        enable_restore_calls: AtomicU32,
        modeless_state: AtomicI32, // 1 = enabled, 0 = disabled
    }

    struct MockSpInner {
        top_browser: *mut c_void,
    }

    static MOCK_SB_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    static MOCK_SP_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "win64" fn mock_sp_qi(
        this: *mut ComObj<MockSpInner>,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, out, &[IID_IUnknown, IID_ISERVICEPROVIDER])
    }

    unsafe extern "win64" fn mock_sp_query_service(
        this: *mut ComObj<MockSpInner>,
        sid: *const Guid,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        write_unaligned(out, null_mut());
        if read_unaligned(sid) == SID_STOPLEVELBROWSER && read_unaligned(iid) == IID_ISHELLBROWSER {
            let top = (*this).inner.top_browser;
            if !top.is_null() {
                let _ = com_call_add_ref(top);
                write_unaligned(out, top);
                return S_OK;
            }
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_sb_qi(
        this: *mut ComObj<MockBrowserInner>,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if read_unaligned(riid) == IID_ISERVICEPROVIDER && !(*this).inner.top_browser.is_null() {
            let sp_vtbl = register_vtable_once(&MOCK_SP_VTBL, || {
                [
                    mock_sp_qi as *const () as usize,
                    com_add_ref::<MockSpInner> as *const () as usize,
                    com_release::<MockSpInner> as *const () as usize,
                    mock_sp_query_service as *const () as usize,
                ]
            });
            let sp = ComObj::new(
                sp_vtbl,
                MockSpInner {
                    top_browser: (*this).inner.top_browser,
                },
            );
            write_unaligned(out, sp.cast());
            return S_OK;
        }
        qi_helper(this, riid, out, &[IID_IUnknown, IID_ISHELLBROWSER])
    }

    unsafe extern "win64" fn mock_sb_get_window(
        this: *mut ComObj<MockBrowserInner>,
        phwnd: *mut HWND,
    ) -> HRESULT {
        (*this).inner.get_window_calls.fetch_add(1, Ordering::SeqCst);
        let h = (*this).inner.hwnd;
        write_unaligned(phwnd, h);
        if h.is_null() {
            E_FAIL
        } else {
            S_OK
        }
    }

    unsafe extern "win64" fn mock_sb_unused(_this: *mut ComObj<MockBrowserInner>) -> HRESULT {
        E_FAIL
    }

    unsafe extern "win64" fn mock_sb_enable_modeless(
        this: *mut ComObj<MockBrowserInner>,
        f_enable: BOOL,
    ) -> HRESULT {
        if f_enable == FALSE {
            (*this)
                .inner
                .enable_disable_calls
                .fetch_add(1, Ordering::SeqCst);
            (*this).inner.modeless_state.store(0, Ordering::SeqCst);
        } else {
            (*this)
                .inner
                .enable_restore_calls
                .fetch_add(1, Ordering::SeqCst);
            (*this).inner.modeless_state.store(1, Ordering::SeqCst);
        }
        S_OK
    }

    unsafe fn make_mock_browser(hwnd: HWND, top_browser: *mut c_void) -> *mut ComObj<MockBrowserInner> {
        let vtbl = register_vtable_once(&MOCK_SB_VTBL, || {
            [
                mock_sb_qi as *const () as usize,
                com_add_ref::<MockBrowserInner> as *const () as usize,
                com_release::<MockBrowserInner> as *const () as usize,
                mock_sb_get_window as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_unused as *const () as usize,
                mock_sb_enable_modeless as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            MockBrowserInner {
                hwnd,
                top_browser,
                get_window_calls: AtomicU32::new(0),
                enable_disable_calls: AtomicU32::new(0),
                enable_restore_calls: AtomicU32::new(0),
                modeless_state: AtomicI32::new(1),
            },
        )
    }

    #[test]
    fn export_188_is_ordinal_only() {
        let _: unsafe extern "win64" fn(
            *mut c_void,
            HWND,
            HRESULT,
            LPCWSTR,
            LPCWSTR,
            u32,
            u32,
        ) -> i32 = sh_ie_error_msg_box;

        assert_eq!(
            crate::lookup_ordinal("shdocvw.dll", 188),
            Some(sh_ie_error_msg_box as *const ())
        );
        assert!(crate::lookup("shdocvw.dll", "SHIEErrorMsgBox").is_none());
        assert!(crate::lookup("shdocvw.dll", "#188").is_none());
    }

    #[test]
    fn hidden_window_missing_mui_headless_and_guard_checks() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mount = temp_mount(r"C:\Windows\System32");
        let en_dir = mount.root.join("en-US");
        std::fs::create_dir_all(&en_dir).unwrap();
        let ie_mui = en_dir.join("ieframe.dll.mui");

        unsafe {
            let hidden = create_test_window("Hidden", false);
            let visible = create_test_window("Visible Owner", true);

            // NULL / hidden / bogus HWND without psb -> IDCANCEL (2).
            assert_eq!(
                sh_ie_error_msg_box(null_mut(), null_mut(), 0x8007_0005u32 as HRESULT, null(), null(), 0x2F4, MB_OK),
                IDCANCEL
            );
            assert_eq!(
                sh_ie_error_msg_box(null_mut(), hidden, 0x8007_0005u32 as HRESULT, null(), null(), 0x2F4, MB_OK),
                IDCANCEL
            );
            assert_eq!(
                sh_ie_error_msg_box(null_mut(), 0xDEAD_BEEFusize as HWND, 0x8007_0005u32 as HRESULT, null(), null(), 0x2F4, MB_OK),
                IDCANCEL
            );

            // Missing MUI -> 0 + ERROR_OUTOFMEMORY (zero invented strings).
            assert_eq!(
                sh_ie_error_msg_box(null_mut(), visible, 0x8007_0005u32 as HRESULT, null(), null(), 0x2F4, MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_OUTOFMEMORY);

            // Corrupt garbage MUI -> 0 + ERROR_OUTOFMEMORY.
            std::fs::write(&ie_mui, b"not a valid PE mui").unwrap();
            assert_eq!(
                sh_ie_error_msg_box(null_mut(), visible, 0x8007_0005u32 as HRESULT, null(), null(), 0x2F4, MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_OUTOFMEMORY);

            let pe = build_synthetic_mui_pe(
                true,
                LANG_EN_US,
                &[
                    (0x02DF, "Fallback IE error"),
                    (0x02F4, "Cannot open %1: %2"),
                    (0x0399, "Bad %3 insert"),
                ],
            );
            // Truncated PE -> 0 + ERROR_OUTOFMEMORY.
            std::fs::write(&ie_mui, &pe[..0x220]).unwrap();
            assert_eq!(
                sh_ie_error_msg_box(null_mut(), visible, 0x8007_0005u32 as HRESULT, null(), null(), 0x2F4, MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_OUTOFMEMORY);

            // Valid MUI staged -> headless without hook refuses honestly (1459).
            std::fs::write(&ie_mui, &pe).unwrap();
            assert_eq!(
                sh_ie_error_msg_box(null_mut(), visible, 0x8007_0005u32 as HRESULT, null(), null(), 0x2F4, MB_OK),
                0
            );
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            // Invalid/unsupported flags & hostile %3 insert.
            assert_eq!(
                sh_ie_error_msg_box(null_mut(), visible, 0x8007_0005u32 as HRESULT, null(), null(), 0x2F4, 7),
                0
            );
            assert_eq!(last_error(), err::ERROR_INVALID_FLAGS);

            assert_eq!(
                sh_ie_error_msg_box(null_mut(), visible, 0x8007_0005u32 as HRESULT, null(), null(), 0x2F4, MB_HELP),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            assert_eq!(
                sh_ie_error_msg_box(null_mut(), visible, 0x8007_0005u32 as HRESULT, null(), null(), 0x0399, MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // Guard page checks for psz_url and invalid psb.
            let pages = VirtualAlloc(null_mut(), PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) as *mut u8;
            assert!(!pages.is_null());
            let guard = pages.add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot), TRUE);

            assert_eq!(
                sh_ie_error_msg_box(null_mut(), visible, 0x8007_0005u32 as HRESULT, null(), guard.cast(), 0x2F4, MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            assert_eq!(
                sh_ie_error_msg_box(guard.cast(), visible, 0x8007_0005u32 as HRESULT, null(), null(), 0x2F4, MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);
            assert_eq!(window::DestroyWindow(visible), TRUE);
            assert_eq!(window::DestroyWindow(hidden), TRUE);
        }
    }

    #[test]
    fn interactive_positive_paths_browser_com_wininet_and_titles() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mount = temp_mount(r"C:\Windows\System32");
        let en_dir = mount.root.join("en-US");
        std::fs::create_dir_all(&en_dir).unwrap();

        let ie_pe = build_synthetic_mui_pe(
            true,
            LANG_EN_US,
            &[
                (0x02DF, "Generic IE failure"),
                (0x02F4, "Cannot open %1: %2"),
                (0x0341, "Download %1 failed (%2!s!)"),
                (0x1000, "Invalid URL syntax"),
                (0x1001, "Server name not resolved"),
                (0x1002, "Unknown protocol"),
                (0x1003, "Redirect failed"),
                (0x1004, "Data not available"),
            ],
        );
        std::fs::write(en_dir.join("ieframe.dll.mui"), &ie_pe).unwrap();

        let wininet_pe = build_synthetic_msgtable_pe(LANG_EN_US, 12029, "Cannot connect to server");
        std::fs::write(en_dir.join("wininet.dll.mui"), &wininet_pe).unwrap();

        let mshtml_pe = build_synthetic_mui_pe(true, LANG_EN_US, &[(0x08CB, "Web Browser Title")]);
        let mshtml_path = en_dir.join("mshtml.dll.mui");
        std::fs::write(&mshtml_path, &mshtml_pe).unwrap();

        unsafe {
            let visible = create_test_window("Visible Owner", true);
            let hidden = create_test_window("Hidden", false);

            // 1. Special HRESULT table + mshtml 0x8cb title + IShellBrowser EnableModelessSB ordering.
            let sb = make_mock_browser(visible, null_mut());
            let url = to_wide_z("https://example.test/page");
            let mut ret = 0;
            let plan = with_hook_plan(
                HookPlan::new(
                    DismissAction::ClickButton(IDCANCEL),
                    visible,
                    Some(&(*sb).inner.modeless_state as *const AtomicI32),
                ),
                || {
                    ret = sh_ie_error_msg_box(
                        sb.cast(),
                        visible,
                        0x8007_2EE7u32 as HRESULT,
                        null(),
                        url.as_ptr(),
                        0x0001_02F4, // verifies 16-bit truncation to 0x02F4
                        MB_OKCANCEL | MB_ICONERROR,
                    );
                },
            );
            assert_eq!(ret, IDCANCEL);
            assert!(plan.fired && plan.has_icon && plan.owner_disabled_during_modal);
            assert_eq!(plan.modeless_state_during_modal, 0);
            assert_eq!(plan.captured_caption, "Web Browser Title");
            assert_eq!(
                plan.captured_body,
                "Cannot open https://example.test/page: Server name not resolved"
            );
            assert_eq!((*sb).inner.enable_disable_calls.load(Ordering::SeqCst), 1);
            assert_eq!((*sb).inner.enable_restore_calls.load(Ordering::SeqCst), 1);
            assert_eq!((*sb).inner.modeless_state.load(Ordering::SeqCst), 1);
            assert_eq!((*sb).refs.load(Ordering::SeqCst), 1);

            // 2. Hidden hwnd + inner psb with hidden GetWindow -> QueryService(SID_STopLevelBrowser)
            //    resolves visible top browser + WinINet RT_MESSAGETABLE (0x80072EFD = 12029).
            let inner_sb = make_mock_browser(hidden, sb.cast());
            let mut ret2 = 0;
            let plan2 = with_hook_plan(
                HookPlan::new(
                    DismissAction::CloseThenClick(IDNO),
                    visible,
                    Some(&(*sb).inner.modeless_state as *const AtomicI32),
                ),
                || {
                    ret2 = sh_ie_error_msg_box(
                        inner_sb.cast(),
                        hidden,
                        0x8007_2EFDu32 as HRESULT,
                        null(),
                        url.as_ptr(),
                        0x0341,
                        MB_YESNO | MB_DEFBUTTON2,
                    );
                },
            );
            assert_eq!(ret2, IDNO);
            assert!(plan2.fired);
            assert_eq!(plan2.captured_focus_id, IDNO);
            assert_eq!(plan2.modeless_state_during_modal, 0);
            assert_eq!(
                plan2.captured_body,
                "Download https://example.test/page failed (Cannot connect to server)"
            );
            assert_eq!((*inner_sb).inner.get_window_calls.load(Ordering::SeqCst), 1);
            assert_eq!((*inner_sb).inner.enable_disable_calls.load(Ordering::SeqCst), 0);
            assert_eq!((*sb).inner.get_window_calls.load(Ordering::SeqCst), 1);
            assert_eq!((*sb).inner.enable_disable_calls.load(Ordering::SeqCst), 2);
            assert_eq!((*sb).inner.enable_restore_calls.load(Ordering::SeqCst), 2);
            assert_eq!((*inner_sb).refs.load(Ordering::SeqCst), 1);
            assert_eq!((*sb).refs.load(Ordering::SeqCst), 1);

            // 3. Remove mshtml.dll.mui -> title falls back to owner text (and Program Manager prop);
            //    unknown HRESULT uses 0x2df fallback; WM_CLOSE on MB_OK normalizes to IDOK.
            std::fs::remove_file(&mshtml_path).unwrap();
            let pm = create_test_window("Program Manager", true);
            let desktop_title = to_wide_z("Desktop Custom Caption");
            let prop_key = to_wide_z("pszDesktopTitleW");
            assert_eq!(
                window::SetPropW(pm, prop_key.as_ptr(), desktop_title.as_ptr() as usize),
                TRUE
            );
            let mut ret3 = 0;
            let plan3 = with_hook_plan(HookPlan::new(DismissAction::Close, pm, None), || {
                ret3 = sh_ie_error_msg_box(
                    null_mut(),
                    pm,
                    0x8004_9999u32 as HRESULT,
                    null(),
                    null(),
                    0x02F4,
                    MB_OK,
                );
            });
            assert_eq!(ret3, IDOK);
            assert!(plan3.fired);
            assert_eq!(plan3.captured_caption, "Desktop Custom Caption");
            assert_eq!(plan3.captured_body, "Cannot open : Generic IE failure");

            com_release(inner_sb);
            com_release(sb);
            assert_eq!(window::DestroyWindow(pm), TRUE);
            assert_eq!(window::DestroyWindow(visible), TRUE);
            assert_eq!(window::DestroyWindow(hidden), TRUE);
        }
    }
}
