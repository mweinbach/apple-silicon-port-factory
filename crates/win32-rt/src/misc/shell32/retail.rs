//! Retail-verified `shell32.dll` guest-local exports replacing Wine 12 stubs.
//!
//! # Factual ABI & behavior evidence (retail x64 `shell32.dll` + delay-loaded `Windows.Storage.dll`, `llvm-objdump -p/-d`)
//! - `#69` (`SHGetNetResource`, ordinal-only): `shell32.dll` `#69` RVA `0x215440` ->
//!   `Windows.Storage.dll` `#473` RVA `0x596870`.
//!   `(hnres: HANDLE, i_item: u32, pnres: *mut u8, cb_max: u32) -> u32`.
//!   Locks `NRESARRAY` (`{ cItems: u32, pad: u32, nr[]: NETRESOURCEW }`, 48 bytes per entry).
//!   When `i_item == u32::MAX`, returns `cItems`. Otherwise copies entry `i_item` into `pnres`
//!   and relocates non-zero UTF-16 `lpProvider` (`+0x28`) and `lpRemoteName` (`+0x18`) offsets
//!   from the `HGLOBAL` into the trailing bytes of `pnres`, returning `1` (`TRUE`) or `0` (`FALSE`).
//! - `DragQueryFileAorW` (named): `shell32.dll` `#291` RVA `0x214300` ->
//!   `Windows.Storage.dll` RVA `0x594a40`.
//!   `(hdrop: HANDLE, i_file: u32, out: *mut c_void, cch: u32, f_ansi: BOOL, f_shorten: BOOL) -> u32`.
//!   Reads Win32 (`pFiles >= 20`, `fWide` at `+16`) or legacy Win16 (`pFiles == 8`, ANSI)
//!   `DROPFILES`, optionally shortens paths `< MAX_PATH` via `GetShortPathNameA/W` when
//!   `f_shorten != 0`, converts between ANSI and UTF-16 according to `f_ansi`, and copies up
//!   to `cch - 1` code units plus NUL (or returns required length / count when `i_file == u32::MAX`).
//! - `DragQueryInfo` (named + `#76`): `shell32.dll` `#76` RVA `0x214340` ->
//!   `Windows.Storage.dll` `#191` RVA `0x594d30`.
//!   `(hdrop: HANDLE, lpdi: *mut u8) -> BOOL`.
//!   Validates `DRAGINFO.uSize == 0x20`, populates `pt` (`+0x04/+0x08`), `fNC` (`+0x0c`),
//!   zeros `grfKeyState` (`+0x18`), and allocates a double-NUL UTF-16 `lpFileList` (`+0x10`)
//!   via `CoTaskMemAlloc` from either Win32 (wide/ANSI) or Win16 (`pFiles == 8`, signed `i16`
//!   coordinates, ANSI) `DROPFILES`.
//! - `SheSetCurDrive` (named): `shell32.dll` `#567` RVA `0x218eb0`.
//!   `(i_drive: i32) -> DWORD`.
//!   0-based drive index (`0 = A:` .. `25 = Z:`). Returns `0` immediately if the process CWD
//!   is already on that drive; otherwise resolves the drive's current directory via `SheGetDirW`
//!   and switches to it via `SheChangeDirExW`.
//! - `PrintersGetCommand_RunDLL` / `PrintersGetCommand_RunDLLA` (named, `shell32.dll` RVA `0x231880`)
//!   and `PrintersGetCommand_RunDLLW` (named, `shell32.dll` RVA `0x231970`):
//!   `RunDLLW(hwnd, hinst, cmd_line: LPWSTR, n_cmd_show)` parses `<action>,<len1>,<len2>,<payload>`
//!   in-place (NUL-terminating the three commas and `payload[len1]`), checks exact payload length
//!   `len1 + (len2 != 0 ? len2 + 1 : 0)`, and dispatches to `SHInvokePrinterCommandW(..., TRUE)`.
//!   `RunDLL` / `RunDLLA` initialize OLE, convert the ANSI command line into a temporary wide buffer,
//!   invoke `RunDLLW`, and balance `OleUninitialize`.
//! - `Printers_AddPrinterPropPages` (named + `#212`): `shell32.dll` `#212`
//!   (`Printer_AddPrinterPropPages`, RVA `0x2321d0`, helper `0x1aceb8`, callback `0x2be870`).
//!   `(printer_name: LPCWSTR, lpsh: *mut u8)`.
//!   Opens `HKCR\Printers`, validates `printer_name` against the live guest spooler, builds a
//!   printer PIDL + `IDataObject`, activates `HKCR\Printers\shellex\PropertySheetHandlers` via
//!   `SHCreatePropSheetExtArrayEx`, and invokes `SHAddFromPropSheetExtArray` with a callback that
//!   appends `HPROPSHEETPAGE` handles to `PROPSHEETHEADERW.phpage[nPages++]` up to the retail
//!   32-page limit (`0x20`).
//!
//! # Documented rejections & limits
//! - Ordinal conflicts with Wine (`Desktop_UpdateBriefcaseOnEvent` `#139`, `SHGetFileIcon` `#199`,
//!   `Link_Add/Read/RemoveExtraDataSection` `#206-#208`) are omitted.
//! - Failure-only/retired/SHUNIMPL stubs (`RealShellExecute{A,W,ExA,ExW}` returning `SE_ERR_OOM=8`,
//!   `InternalExtractIconListA/W` returning `0`, `#211 Printers_GetPidl` returning `E_FAIL`, and
//!   `SHUNIMPL` forwarders `#185/#187/#197/#525/#643/#646/#648`) are omitted.
//! - Exports absent from retail x64 `shell32.dll` (`ExtractIconResInfoA/W`, `FOOBAR1217`,
//!   `FindExeDlgProc`, `FixupOptionalComponents`, `OCInstall`, `ReceiveAddToRecentDocs`,
//!   `SHGetFreeDiskSpace`, `SheConvertPathW`, `SheFullPathA/W`, `SheGetCurDrive`, `SheGetDirExW`,
//!   `SheGetPathOffsetW`, `SheShortenPathA/W`) are omitted.
//! - Network/elevation/UI-only exports (`#91 SHFindComputer`, `#160 SHNetConnectionDialog`,
//!   `Control_RunDLLAsUserW`) are omitted.

use super::dropfiles::GlobalView;
use super::wine_com::CIDLData_CreateFromIDArray;
use super::wine_paths::{SheChangeDirExW, SheGetDirW};
use super::wine_print::SHInvokePrinterCommandW;
use super::wine_propsheet::{
    SHAddFromPropSheetExtArray, SHCreatePropSheetExtArrayEx, SHDestroyPropSheetExtArray,
};
use super::MAX_PATH_CHARS;
use crate::advapi32::{RegCloseKey, RegOpenKeyExW};
use crate::com::com_call_release;
use crate::kernel32::file::{GetShortPathNameA, GetShortPathNameW};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes, read_terminated_text};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::ole32::{CoTaskMemAlloc, OleInitialize, OleUninitialize};
use crate::misc::winspool_drv::state::spooler;
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const ERROR_INVALID_DRIVE: u32 = 15;
const NETRESOURCEW_SIZE: usize = 0x30;
const NRESARRAY_FIRST_OFFSET: usize = 0x08;
const NETRESOURCEW_REMOTE_OFFSET: usize = 0x18;
const NETRESOURCEW_PROVIDER_OFFSET: usize = 0x28;

const DRAGINFO_SIZE: usize = 0x20;
const DROPFILES_WIN16_SIZE: usize = 8;
const DROPFILES_WIN32_SIZE: usize = 20;

const HKEY_CLASSES_ROOT: HANDLE = 0x8000_0000usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const PROPSHEETHEADERW_MIN_SIZE: usize = 0x40;
const PROPSHEETHEADERW_NPAGES_OFFSET: usize = 0x28;
const PROPSHEETHEADERW_PHPAGE_OFFSET: usize = 0x38;
const MAX_PRINTER_PROP_PAGES: u32 = 0x20;

const MAX_RUNDLL_WCHARS: usize = 32_768;

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

unsafe fn read_hglobal_wide_z(view: &GlobalView, offset: usize) -> Option<Vec<u16>> {
    if offset >= view.size {
        return None;
    }
    let mut pos = offset;
    let mut units = Vec::new();
    loop {
        let unit = view.word::<u16>(pos)?;
        if unit == 0 {
            return Some(units);
        }
        units.try_reserve(1).ok()?;
        units.push(unit);
        pos = pos.checked_add(2)?;
    }
}

unsafe fn write_wide_z_unaligned(dst: *mut u8, units: &[u16]) {
    for (i, &u) in units.iter().enumerate() {
        dst.add(i * 2).cast::<u16>().write_unaligned(u);
    }
    dst.add(units.len() * 2).cast::<u16>().write_unaligned(0u16);
}

enum DropEntry {
    Count(u32),
    Wide(Vec<u16>),
    Ansi(Vec<u8>),
}

unsafe fn parse_drop_header(view: &GlobalView) -> Option<(usize, bool, bool)> {
    // Returns (files_offset, is_wide, is_win16).
    if view.size >= DROPFILES_WIN16_SIZE && view.word::<u16>(0) == Some(DROPFILES_WIN16_SIZE as u16)
    {
        return Some((DROPFILES_WIN16_SIZE, false, true));
    }
    if view.size < DROPFILES_WIN32_SIZE {
        return None;
    }
    let offset = view.word::<u32>(0)? as usize;
    if offset < DROPFILES_WIN32_SIZE || offset >= view.size {
        return None;
    }
    let is_wide = view.word::<u32>(16)? != 0;
    Some((offset, is_wide, false))
}

unsafe fn query_drop_entry(view: &GlobalView, index: u32) -> Option<DropEntry> {
    let (mut pos, is_wide, _is_win16) = parse_drop_header(view)?;
    let stride = if is_wide { 2 } else { 1 };
    let mut count = 0u32;
    loop {
        let start = pos;
        loop {
            let unit = if is_wide {
                view.word::<u16>(pos)?
            } else {
                view.word::<u8>(pos)? as u16
            };
            if unit == 0 {
                break;
            }
            pos = pos.checked_add(stride)?;
        }
        if start == pos {
            return (index == u32::MAX).then_some(DropEntry::Count(count));
        }
        if count == index {
            if is_wide {
                let len = (pos - start) / 2;
                let mut units = Vec::new();
                units.try_reserve_exact(len).ok()?;
                for off in (start..pos).step_by(2) {
                    units.push(view.word::<u16>(off)?);
                }
                return Some(DropEntry::Wide(units));
            } else {
                let len = pos - start;
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(len).ok()?;
                bytes.extend_from_slice(std::slice::from_raw_parts(view.data.add(start), len));
                return Some(DropEntry::Ansi(bytes));
            }
        }
        pos = pos.checked_add(stride)?;
        count = count.checked_add(1)?;
    }
}

unsafe fn scan_double_nul_wide(view: &GlobalView, offset: usize) -> Option<usize> {
    let mut pos = offset;
    loop {
        let a = view.word::<u16>(pos)?;
        if a == 0 && view.word::<u16>(pos.checked_add(2)?)? == 0 {
            return pos.checked_sub(offset)?.checked_add(4);
        }
        pos = pos.checked_add(2)?;
    }
}

unsafe fn scan_double_nul_ansi(view: &GlobalView, offset: usize) -> Option<usize> {
    let mut pos = offset;
    loop {
        let a = view.word::<u8>(pos)?;
        if a == 0 && view.word::<u8>(pos.checked_add(1)?)? == 0 {
            return pos.checked_sub(offset)?.checked_add(2);
        }
        pos = pos.checked_add(1)?;
    }
}

fn parse_str_to_int_w(units: &[u16]) -> i32 {
    let mut i = 0usize;
    while i < units.len() && matches!(units[i], 0x20 | 0x09..=0x0d) {
        i += 1;
    }
    let mut neg = false;
    if i < units.len() {
        if units[i] == b'-' as u16 {
            neg = true;
            i += 1;
        } else if units[i] == b'+' as u16 {
            i += 1;
        }
    }
    let mut acc: u32 = 0;
    while i < units.len() {
        let u = units[i];
        if (b'0' as u16..=b'9' as u16).contains(&u) {
            acc = acc.wrapping_mul(10).wrapping_add((u - b'0' as u16) as u32);
            i += 1;
        } else {
            break;
        }
    }
    if neg {
        acc.wrapping_neg() as i32
    } else {
        acc as i32
    }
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

fn build_printer_pidl(name: &str) -> Option<Vec<u8>> {
    let wide = to_wide_z(name);
    let item_len = 4usize.checked_add(wide.len().checked_mul(2)?)?;
    if item_len > u16::MAX as usize {
        return None;
    }
    let mut pidl = Vec::new();
    pidl.try_reserve_exact(item_len + 2).ok()?;
    pidl.extend_from_slice(&(item_len as u16).to_le_bytes());
    pidl.push(0x32);
    pidl.push(0x00);
    for u in wide {
        pidl.extend_from_slice(&u.to_le_bytes());
    }
    pidl.extend_from_slice(&0u16.to_le_bytes());
    Some(pidl)
}

/// Retail `shell32.dll` `_AddPropSheetPage` (`0x2be870`): appends `page` into
/// `PROPSHEETHEADERW.phpage[nPages++]` while `nPages < 32`.
unsafe extern "win64" fn add_printer_prop_sheet_page(page: HANDLE, lparam: isize) -> BOOL {
    let lpsh = lparam as *mut u8;
    if lpsh.is_null() || inaccessible(lpsh as usize, PROPSHEETHEADERW_MIN_SIZE, true).is_some() {
        return FALSE;
    }
    let n_pages = lpsh
        .add(PROPSHEETHEADERW_NPAGES_OFFSET)
        .cast::<u32>()
        .read_unaligned();
    if n_pages >= MAX_PRINTER_PROP_PAGES {
        return FALSE;
    }
    let phpage = lpsh
        .add(PROPSHEETHEADERW_PHPAGE_OFFSET)
        .cast::<usize>()
        .read_unaligned();
    if phpage == 0 {
        return FALSE;
    }
    let Some(slot) = (n_pages as usize)
        .checked_mul(std::mem::size_of::<HANDLE>())
        .and_then(|off| phpage.checked_add(off))
    else {
        return FALSE;
    };
    if inaccessible(slot, std::mem::size_of::<HANDLE>(), true).is_some() {
        return FALSE;
    }
    (slot as *mut HANDLE).write_unaligned(page);
    lpsh.add(PROPSHEETHEADERW_NPAGES_OFFSET)
        .cast::<u32>()
        .write_unaligned(n_pages + 1);
    TRUE
}

// ---------------------------------------------------------------------------
// Exported retail shell32 functions
// ---------------------------------------------------------------------------

/// Retail `#69` (`SHGetNetResource`, ordinal-only; `shell32.dll` `0x215440` ->
/// `Windows.Storage.dll` `0x596870`).
pub(super) unsafe extern "win64" fn SHGetNetResource(
    hnres: HANDLE,
    i_item: u32,
    pnres: *mut u8,
    cb_max: u32,
) -> u32 {
    let Some(view) = GlobalView::lock(hnres) else {
        return 0;
    };
    let Some(c_items) = view.word::<u32>(0) else {
        return 0;
    };
    if i_item == u32::MAX {
        return c_items;
    }
    if i_item >= c_items {
        return 0;
    }
    let Some(entry_off) = (i_item as usize)
        .checked_mul(NETRESOURCEW_SIZE)
        .and_then(|o| o.checked_add(NRESARRAY_FIRST_OFFSET))
    else {
        return 0;
    };
    let Some(entry_end) = entry_off.checked_add(NETRESOURCEW_SIZE) else {
        return 0;
    };
    if entry_end > view.size {
        return 0;
    }
    let cb = cb_max as usize;
    if pnres.is_null() || cb < NETRESOURCEW_SIZE || inaccessible(pnres as usize, cb, true).is_some()
    {
        return 0;
    }
    let Some(raw_remote_off) = view.word::<usize>(entry_off + NETRESOURCEW_REMOTE_OFFSET) else {
        return 0;
    };
    let Some(raw_provider_off) = view.word::<usize>(entry_off + NETRESOURCEW_PROVIDER_OFFSET)
    else {
        return 0;
    };

    let mut rem_wchars = (cb - NETRESOURCEW_SIZE) / 2;
    let provider = if raw_provider_off != 0 {
        let Some(units) = read_hglobal_wide_z(&view, raw_provider_off) else {
            return 0;
        };
        let need = units.len() + 1;
        if need > rem_wchars {
            return 0;
        }
        rem_wchars -= need;
        Some(units)
    } else {
        None
    };

    let remote = if raw_remote_off != 0 {
        let Some(units) = read_hglobal_wide_z(&view, raw_remote_off) else {
            return 0;
        };
        let need = units.len() + 1;
        if need > rem_wchars {
            return 0;
        }
        Some(units)
    } else {
        None
    };

    std::ptr::copy(view.data.add(entry_off), pnres, NETRESOURCEW_SIZE);
    let mut dst_off = NETRESOURCEW_SIZE;
    if let Some(units) = provider {
        let dst = pnres.add(dst_off);
        pnres
            .add(NETRESOURCEW_PROVIDER_OFFSET)
            .cast::<usize>()
            .write_unaligned(dst as usize);
        write_wide_z_unaligned(dst, &units);
        dst_off += (units.len() + 1) * 2;
    }
    if let Some(units) = remote {
        let dst = pnres.add(dst_off);
        pnres
            .add(NETRESOURCEW_REMOTE_OFFSET)
            .cast::<usize>()
            .write_unaligned(dst as usize);
        write_wide_z_unaligned(dst, &units);
    }
    1
}

/// Retail `DragQueryFileAorW` (`shell32.dll` `0x214300` -> `Windows.Storage.dll` `0x594a40`).
pub unsafe extern "win64" fn DragQueryFileAorW(
    hdrop: HANDLE,
    i_file: u32,
    out: *mut c_void,
    cch: u32,
    f_ansi: BOOL,
    f_shorten: BOOL,
) -> u32 {
    let Some(view) = GlobalView::lock(hdrop) else {
        return 0;
    };
    let entry = match query_drop_entry(&view, i_file) {
        Some(DropEntry::Count(n)) => return n,
        Some(e) => e,
        None => return 0,
    };

    match entry {
        DropEntry::Wide(mut units) => {
            if f_shorten != FALSE && units.len() < MAX_PATH_CHARS {
                let mut src_z = Vec::with_capacity(units.len() + 1);
                src_z.extend_from_slice(&units);
                src_z.push(0);
                let mut short_buf = [0u16; MAX_PATH_CHARS];
                let got = GetShortPathNameW(
                    src_z.as_ptr(),
                    short_buf.as_mut_ptr(),
                    MAX_PATH_CHARS as u32,
                );
                if got > 0 && (got as usize) < MAX_PATH_CHARS {
                    units = short_buf[..got as usize].to_vec();
                }
            }
            if f_ansi != FALSE {
                let Ok((bytes, _)) = wide_to_mb(0, 0, &units, None) else {
                    return 0;
                };
                if bytes.is_empty() {
                    return 0;
                }
                if out.is_null() || cch == 0 {
                    return bytes.len() as u32;
                }
                if inaccessible(out as usize, cch as usize, true).is_some() {
                    return 0;
                }
                let n = bytes.len().min(cch as usize - 1);
                let dst = out.cast::<u8>();
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, n);
                dst.add(n).write_unaligned(0u8);
                n as u32
            } else {
                if units.is_empty() {
                    return 0;
                }
                if out.is_null() || cch == 0 {
                    return units.len() as u32;
                }
                let Some(byte_cap) = (cch as usize).checked_mul(2) else {
                    return 0;
                };
                if inaccessible(out as usize, byte_cap, true).is_some() {
                    return 0;
                }
                let n = units.len().min(cch as usize - 1);
                write_wide_z_unaligned(out.cast::<u8>(), &units[..n]);
                n as u32
            }
        }
        DropEntry::Ansi(mut bytes) => {
            if f_shorten != FALSE && bytes.len() < MAX_PATH_CHARS {
                let mut src_z = Vec::with_capacity(bytes.len() + 1);
                src_z.extend_from_slice(&bytes);
                src_z.push(0);
                let mut short_buf = [0u8; MAX_PATH_CHARS];
                let got = GetShortPathNameA(
                    src_z.as_ptr().cast(),
                    short_buf.as_mut_ptr().cast(),
                    MAX_PATH_CHARS as u32,
                );
                if got > 0 && (got as usize) < MAX_PATH_CHARS {
                    bytes = short_buf[..got as usize].to_vec();
                }
            }
            if f_ansi != FALSE {
                if bytes.is_empty() {
                    return 0;
                }
                if out.is_null() || cch == 0 {
                    return bytes.len() as u32;
                }
                if inaccessible(out as usize, cch as usize, true).is_some() {
                    return 0;
                }
                let n = bytes.len().min(cch as usize - 1);
                let dst = out.cast::<u8>();
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, n);
                dst.add(n).write_unaligned(0u8);
                n as u32
            } else {
                let Ok(units) = mb_to_wide(0, 0, &bytes) else {
                    return 0;
                };
                if units.is_empty() {
                    return 0;
                }
                if out.is_null() || cch == 0 {
                    return units.len() as u32;
                }
                let Some(byte_cap) = (cch as usize).checked_mul(2) else {
                    return 0;
                };
                if inaccessible(out as usize, byte_cap, true).is_some() {
                    return 0;
                }
                let n = units.len().min(cch as usize - 1);
                write_wide_z_unaligned(out.cast::<u8>(), &units[..n]);
                n as u32
            }
        }
        DropEntry::Count(_) => unreachable!(),
    }
}

/// Retail `DragQueryInfo` (named + `#76`; `shell32.dll` `0x214340` ->
/// `Windows.Storage.dll` `0x594d30`).
pub unsafe extern "win64" fn DragQueryInfo(hdrop: HANDLE, lpdi: *mut u8) -> BOOL {
    if hdrop.is_null()
        || lpdi.is_null()
        || inaccessible(lpdi as usize, DRAGINFO_SIZE, true).is_some()
    {
        return FALSE;
    }
    if lpdi.cast::<u32>().read_unaligned() != DRAGINFO_SIZE as u32 {
        return FALSE;
    }
    let Some(view) = GlobalView::lock(hdrop) else {
        lpdi.add(0x10).cast::<usize>().write_unaligned(0);
        return FALSE;
    };
    lpdi.add(0x10).cast::<usize>().write_unaligned(0);

    let Some((offset, is_wide, is_win16)) = parse_drop_header(&view) else {
        return FALSE;
    };
    let (pt_x, pt_y, f_nc) = if is_win16 {
        let (Some(x), Some(y), Some(nc)) = (
            view.word::<i16>(2),
            view.word::<i16>(4),
            view.word::<u16>(6),
        ) else {
            return FALSE;
        };
        (x as i32, y as i32, nc as u32)
    } else {
        let (Some(x), Some(y), Some(nc)) = (
            view.word::<i32>(4),
            view.word::<i32>(8),
            view.word::<u32>(12),
        ) else {
            return FALSE;
        };
        (x, y, nc)
    };

    lpdi.add(0x04).cast::<i32>().write_unaligned(pt_x);
    lpdi.add(0x08).cast::<i32>().write_unaligned(pt_y);
    lpdi.add(0x0c).cast::<u32>().write_unaligned(f_nc);
    lpdi.add(0x18).cast::<u32>().write_unaligned(0);

    let allocated = if is_wide {
        let Some(total_bytes) = scan_double_nul_wide(&view, offset) else {
            return FALSE;
        };
        let dst = CoTaskMemAlloc(total_bytes).cast::<u8>();
        if dst.is_null() {
            return FALSE;
        }
        std::ptr::copy_nonoverlapping(view.data.add(offset), dst, total_bytes);
        dst
    } else {
        let Some(total_ansi) = scan_double_nul_ansi(&view, offset) else {
            return FALSE;
        };
        let raw = std::slice::from_raw_parts(view.data.add(offset), total_ansi);
        let Ok(wide) = mb_to_wide(0, 0, raw) else {
            return FALSE;
        };
        let Some(total_bytes) = wide.len().checked_mul(2) else {
            return FALSE;
        };
        let dst = CoTaskMemAlloc(total_bytes).cast::<u8>();
        if dst.is_null() {
            return FALSE;
        }
        for (i, &u) in wide.iter().enumerate() {
            dst.add(i * 2).cast::<u16>().write_unaligned(u);
        }
        dst
    };

    lpdi.add(0x10)
        .cast::<usize>()
        .write_unaligned(allocated as usize);
    TRUE
}

/// Retail `SheSetCurDrive` (`shell32.dll` `#567`, RVA `0x218eb0`).
pub unsafe extern "win64" fn SheSetCurDrive(i_drive: i32) -> DWORD {
    if !(0..26).contains(&i_drive) {
        set_last_error(ERROR_INVALID_DRIVE);
        return ERROR_INVALID_DRIVE;
    }
    let target = b'A' + i_drive as u8;
    let cur = crate::path::cwd();
    let cur_bytes = cur.as_bytes();
    if cur_bytes.len() >= 2 && cur_bytes[0].to_ascii_uppercase() == target && cur_bytes[1] == b':' {
        return err::ERROR_SUCCESS;
    }
    let mut dir_buf = [0u16; MAX_PATH_CHARS];
    let rc = SheGetDirW((i_drive + 1) as DWORD, dir_buf.as_mut_ptr());
    if rc != err::ERROR_SUCCESS {
        return rc;
    }
    SheChangeDirExW(dir_buf.as_mut_ptr())
}

/// Retail `PrintersGetCommand_RunDLLW` (`shell32.dll` RVA `0x231970`).
pub unsafe extern "win64" fn PrintersGetCommand_RunDLLW(
    hwnd: HWND,
    _hinst: HINSTANCE,
    cmd_line: LPWSTR,
    _n_cmd_show: i32,
) {
    if cmd_line.is_null() {
        return;
    }
    let raw = match read_terminated_bytes::<2>(cmd_line as usize, MAX_RUNDLL_WCHARS) {
        Ok(b) => b,
        Err(e) => {
            set_last_error(e);
            return;
        }
    };
    let mut units = Vec::with_capacity(raw.len() / 2);
    for chunk in raw.chunks_exact(2) {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }

    let comma = b',' as u16;
    let Some(c1) = units.iter().position(|&u| u == comma) else {
        return;
    };
    if inaccessible(cmd_line.add(c1) as usize, 2, true).is_some() {
        set_last_error(err::ERROR_NOACCESS);
        return;
    }
    cmd_line.add(c1).write_unaligned(0u16);
    let action = parse_str_to_int_w(&units[..c1]);

    let Some(rel_c2) = units[c1 + 1..].iter().position(|&u| u == comma) else {
        return;
    };
    let c2 = c1 + 1 + rel_c2;
    if inaccessible(cmd_line.add(c2) as usize, 2, true).is_some() {
        set_last_error(err::ERROR_NOACCESS);
        return;
    }
    cmd_line.add(c2).write_unaligned(0u16);
    let len1 = parse_str_to_int_w(&units[c1 + 1..c2]);

    let Some(rel_c3) = units[c2 + 1..].iter().position(|&u| u == comma) else {
        return;
    };
    let c3 = c2 + 1 + rel_c3;
    if inaccessible(cmd_line.add(c3) as usize, 2, true).is_some() {
        set_last_error(err::ERROR_NOACCESS);
        return;
    }
    cmd_line.add(c3).write_unaligned(0u16);
    let len2 = parse_str_to_int_w(&units[c2 + 1..c3]);

    if len1 < 0 || len2 < 0 {
        return;
    }
    let payload_off = c3 + 1;
    let actual_len = units.len() - payload_off;
    let len1_u = len1 as usize;
    let len2_u = len2 as usize;
    let expected = match if len2_u != 0 {
        len2_u.checked_add(1).and_then(|v| len1_u.checked_add(v))
    } else {
        Some(len1_u)
    } {
        Some(v) => v,
        None => return,
    };
    if actual_len != expected {
        return;
    }

    let sep_idx = payload_off + len1_u;
    if inaccessible(cmd_line.add(sep_idx) as usize, 2, true).is_some() {
        set_last_error(err::ERROR_NOACCESS);
        return;
    }
    cmd_line.add(sep_idx).write_unaligned(0u16);

    let mut buf1 = Vec::with_capacity(len1_u + 1);
    buf1.extend_from_slice(&units[payload_off..sep_idx]);
    buf1.push(0);

    let buf2 = if len2_u != 0 {
        let mut v = Vec::with_capacity(len2_u + 1);
        v.extend_from_slice(&units[sep_idx + 1..]);
        v.push(0);
        Some(v)
    } else {
        None
    };

    SHInvokePrinterCommandW(
        hwnd,
        action as UINT,
        buf1.as_ptr(),
        buf2.as_ref().map_or(null(), |v| v.as_ptr()),
        TRUE,
    );
}

/// Retail `PrintersGetCommand_RunDLLA` (`shell32.dll` RVA `0x231880`).
pub unsafe extern "win64" fn PrintersGetCommand_RunDLLA(
    hwnd: HWND,
    hinst: HINSTANCE,
    cmd_line: LPCSTR,
    n_cmd_show: i32,
) {
    let ole_hr = OleInitialize(null_mut());
    if !cmd_line.is_null() {
        if let Ok(raw) = read_terminated_bytes::<1>(cmd_line as usize, MAX_RUNDLL_WCHARS) {
            if let Ok(mut wide) = mb_to_wide(0, 0, &raw) {
                wide.push(0);
                PrintersGetCommand_RunDLLW(hwnd, hinst, wide.as_mut_ptr(), n_cmd_show);
            }
        }
    }
    if ole_hr >= 0 {
        OleUninitialize();
    }
}

/// Retail `PrintersGetCommand_RunDLL` (`shell32.dll` RVA `0x231880`, alias of `RunDLLA`).
pub unsafe extern "win64" fn PrintersGetCommand_RunDLL(
    hwnd: HWND,
    hinst: HINSTANCE,
    cmd_line: LPCSTR,
    n_cmd_show: i32,
) {
    PrintersGetCommand_RunDLLA(hwnd, hinst, cmd_line, n_cmd_show);
}

/// Retail `Printers_AddPrinterPropPages` (named + `#212`; `shell32.dll` RVA `0x2321d0`).
pub unsafe extern "win64" fn Printers_AddPrinterPropPages(printer_name: LPCWSTR, lpsh: *mut u8) {
    if printer_name.is_null()
        || lpsh.is_null()
        || inaccessible(lpsh as usize, PROPSHEETHEADERW_MIN_SIZE, true).is_some()
    {
        return;
    }
    if (lpsh.cast::<u32>().read_unaligned() as usize) < PROPSHEETHEADERW_MIN_SIZE {
        return;
    }
    let Ok(name) = read_terminated_text(printer_name as usize, true, 1024) else {
        return;
    };
    if name.trim().is_empty() {
        return;
    }

    let mut hkey = null_mut();
    let printers_key = to_wide_z("Printers");
    if RegOpenKeyExW(
        HKEY_CLASSES_ROOT,
        printers_key.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut hkey,
    ) != err::ERROR_SUCCESS
        || hkey.is_null()
    {
        return;
    }
    let _key_guard = RegKeyGuard(hkey);

    let canonical = {
        let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
        st.find_printer(&name).map(|p| p.name.clone())
    };
    let Some(canonical) = canonical else {
        return;
    };

    let Some(pidl) = build_printer_pidl(&canonical) else {
        return;
    };
    let child_ptr = pidl.as_ptr();
    let mut data_obj = null_mut();
    if CIDLData_CreateFromIDArray(null(), 1, &child_ptr, &mut data_obj) < 0 || data_obj.is_null() {
        return;
    }

    let hpsxa = SHCreatePropSheetExtArrayEx(hkey, null(), MAX_PRINTER_PROP_PAGES, data_obj);
    if !hpsxa.is_null() {
        let cb = add_printer_prop_sheet_page as *const () as usize;
        crate::register_native_va(cb as u64, cb);
        SHAddFromPropSheetExtArray(hpsxa, cb, lpsh as isize);
        SHDestroyPropSheetExtArray(hpsxa);
    }

    com_call_release(data_obj);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW};
    use crate::com::{self, com_add_ref, com_release, guid, qi_helper, ComObj, Guid};
    use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock};
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject, CoTaskMemFree};
    use crate::strings::from_wide;
    use crate::teb::last_error;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, OnceLock};

    const GMEM_ZEROINIT: u32 = 0x0040;
    const GMEM_MOVEABLE: u32 = 0x0002;

    unsafe fn alloc_global(bytes: &[u8]) -> HANDLE {
        let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len());
        assert!(!h.is_null());
        let p = GlobalLock(h).cast::<u8>();
        assert!(!p.is_null());
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        GlobalUnlock(h);
        h
    }

    fn make_dropfiles_win32(wide: bool, x: i32, y: i32, nc: u32, files: &[&str]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(DROPFILES_WIN32_SIZE as u32).to_le_bytes());
        buf.extend_from_slice(&x.to_le_bytes());
        buf.extend_from_slice(&y.to_le_bytes());
        buf.extend_from_slice(&nc.to_le_bytes());
        buf.extend_from_slice(&(wide as u32).to_le_bytes());
        for f in files {
            if wide {
                for u in f.encode_utf16() {
                    buf.extend_from_slice(&u.to_le_bytes());
                }
                buf.extend_from_slice(&0u16.to_le_bytes());
            } else {
                buf.extend_from_slice(f.as_bytes());
                buf.push(0);
            }
        }
        if wide {
            buf.extend_from_slice(&0u16.to_le_bytes());
        } else {
            buf.push(0);
        }
        buf
    }

    fn make_dropfiles_win16(x: i16, y: i16, nc: u16, files: &[&str]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(DROPFILES_WIN16_SIZE as u16).to_le_bytes());
        buf.extend_from_slice(&x.to_le_bytes());
        buf.extend_from_slice(&y.to_le_bytes());
        buf.extend_from_slice(&nc.to_le_bytes());
        for f in files {
            buf.extend_from_slice(f.as_bytes());
            buf.push(0);
        }
        buf.push(0);
        buf
    }

    #[test]
    fn sh_get_net_resource_parses_nresarray_and_rejects_bad_inputs() {
        unsafe {
            // Build NRESARRAY with 2 items: item 0 has provider + remote, item 1 has neither.
            let header_len = NRESARRAY_FIRST_OFFSET + 2 * NETRESOURCEW_SIZE;
            let prov_off = header_len;
            let prov_w = to_wide_z("Guest Net Provider");
            let rem_off = prov_off + prov_w.len() * 2;
            let rem_w = to_wide_z(r"\\guest-srv\share");
            let mut blob = vec![0u8; rem_off + rem_w.len() * 2];

            blob[0..4].copy_from_slice(&2u32.to_le_bytes());
            // Item 0
            let e0 = NRESARRAY_FIRST_OFFSET;
            blob[e0..e0 + 4].copy_from_slice(&2u32.to_le_bytes()); // dwScope = RESOURCE_GLOBALNET
            blob[e0 + 4..e0 + 8].copy_from_slice(&1u32.to_le_bytes()); // dwType = RESOURCETYPE_DISK
            blob[e0 + 8..e0 + 12].copy_from_slice(&3u32.to_le_bytes()); // dwDisplayType = SHARE
            blob[e0 + 12..e0 + 16].copy_from_slice(&1u32.to_le_bytes()); // dwUsage = CONNECTABLE
            blob[e0 + NETRESOURCEW_REMOTE_OFFSET..e0 + NETRESOURCEW_REMOTE_OFFSET + 8]
                .copy_from_slice(&(rem_off as u64).to_le_bytes());
            blob[e0 + NETRESOURCEW_PROVIDER_OFFSET..e0 + NETRESOURCEW_PROVIDER_OFFSET + 8]
                .copy_from_slice(&(prov_off as u64).to_le_bytes());
            // Item 1 (no strings)
            let e1 = NRESARRAY_FIRST_OFFSET + NETRESOURCEW_SIZE;
            blob[e1..e1 + 4].copy_from_slice(&1u32.to_le_bytes());
            blob[e1 + 4..e1 + 8].copy_from_slice(&2u32.to_le_bytes());

            for (i, u) in prov_w.iter().enumerate() {
                blob[prov_off + i * 2..prov_off + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            for (i, u) in rem_w.iter().enumerate() {
                blob[rem_off + i * 2..rem_off + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }

            let h = alloc_global(&blob);

            // Count query works with null output buffer.
            assert_eq!(SHGetNetResource(h, u32::MAX, null_mut(), 0), 2);

            // Extract item 0 into an unaligned (+1) buffer with guard bytes.
            let mut raw_out = [0xAAu8; 256];
            let unaligned = raw_out.as_mut_ptr().add(1);
            assert_eq!(SHGetNetResource(h, 0, unaligned, 250), 1);
            assert_eq!(raw_out[0], 0xAA);
            assert_eq!(unaligned.cast::<u32>().read_unaligned(), 2);
            assert_eq!(unaligned.add(4).cast::<u32>().read_unaligned(), 1);
            assert_eq!(unaligned.add(8).cast::<u32>().read_unaligned(), 3);
            assert_eq!(unaligned.add(12).cast::<u32>().read_unaligned(), 1);
            let got_prov_ptr = unaligned
                .add(NETRESOURCEW_PROVIDER_OFFSET)
                .cast::<usize>()
                .read_unaligned() as LPCWSTR;
            let got_rem_ptr = unaligned
                .add(NETRESOURCEW_REMOTE_OFFSET)
                .cast::<usize>()
                .read_unaligned() as LPCWSTR;
            assert!(!got_prov_ptr.is_null() && !got_rem_ptr.is_null());
            assert_eq!(from_wide(got_prov_ptr), "Guest Net Provider");
            assert_eq!(from_wide(got_rem_ptr), r"\\guest-srv\share");

            // Exact-header item 1 succeeds with cb_max == 48.
            let mut item1 = [0u8; NETRESOURCEW_SIZE];
            assert_eq!(
                SHGetNetResource(h, 1, item1.as_mut_ptr(), NETRESOURCEW_SIZE as u32),
                1
            );
            assert_eq!(u32::from_le_bytes(item1[0..4].try_into().unwrap()), 1);
            assert_eq!(u32::from_le_bytes(item1[4..8].try_into().unwrap()), 2);

            // Negative checks: too small for header, too small for strings, out-of-range index, nulls.
            assert_eq!(SHGetNetResource(h, 0, raw_out.as_mut_ptr(), 47), 0);
            assert_eq!(
                SHGetNetResource(h, 0, raw_out.as_mut_ptr(), NETRESOURCEW_SIZE as u32),
                0
            );
            assert_eq!(SHGetNetResource(h, 2, raw_out.as_mut_ptr(), 250), 0);
            assert_eq!(
                SHGetNetResource(null_mut(), 0, raw_out.as_mut_ptr(), 250),
                0
            );
            assert_eq!(SHGetNetResource(h, 0, null_mut(), 250), 0);
            GlobalFree(h);

            // Out-of-bounds string offset inside HGLOBAL fails cleanly.
            let mut bad = vec![0u8; NRESARRAY_FIRST_OFFSET + NETRESOURCEW_SIZE];
            bad[0..4].copy_from_slice(&1u32.to_le_bytes());
            bad[NRESARRAY_FIRST_OFFSET + NETRESOURCEW_REMOTE_OFFSET
                ..NRESARRAY_FIRST_OFFSET + NETRESOURCEW_REMOTE_OFFSET + 8]
                .copy_from_slice(&0x1000u64.to_le_bytes());
            let h_bad = alloc_global(&bad);
            assert_eq!(SHGetNetResource(h_bad, 0, raw_out.as_mut_ptr(), 250), 0);
            GlobalFree(h_bad);
        }
    }

    #[test]
    fn drag_query_file_aorw_handles_win32_win16_conversion_and_shorten() {
        unsafe {
            // Win32 wide DROPFILES -> query count, wide, ANSI, and truncated unaligned output.
            let h_wide = alloc_global(&make_dropfiles_win32(
                true,
                10,
                20,
                1,
                &[r"C:\Alpha.txt", r"C:\BetaFile.bin"],
            ));
            assert_eq!(
                DragQueryFileAorW(h_wide, u32::MAX, null_mut(), 0, FALSE, FALSE),
                2
            );
            assert_eq!(DragQueryFileAorW(h_wide, 1, null_mut(), 0, TRUE, FALSE), 15);
            assert_eq!(
                DragQueryFileAorW(h_wide, 1, null_mut(), 0, FALSE, FALSE),
                15
            );

            let mut ansi_buf = [0xEEu8; 32];
            assert_eq!(
                DragQueryFileAorW(
                    h_wide,
                    0,
                    ansi_buf.as_mut_ptr().add(1).cast(),
                    8,
                    TRUE,
                    FALSE
                ),
                7
            );
            assert_eq!(ansi_buf[0], 0xEE);
            assert_eq!(&ansi_buf[1..9], b"C:\\Alph\0");

            let mut wide_buf = [0xEEu8; 64];
            let w_unaligned = wide_buf.as_mut_ptr().add(1);
            assert_eq!(
                DragQueryFileAorW(h_wide, 1, w_unaligned.cast(), 6, FALSE, FALSE),
                5
            );
            assert_eq!(wide_buf[0], 0xEE);
            assert_eq!(from_wide(w_unaligned.cast()), r"C:\Be");

            // Out-of-range index returns 0.
            assert_eq!(
                DragQueryFileAorW(h_wide, 2, ansi_buf.as_mut_ptr().cast(), 16, TRUE, FALSE),
                0
            );
            GlobalFree(h_wide);

            // Win16 8-byte DROPFILES (always ANSI) -> convert to wide.
            let h_w16 = alloc_global(&make_dropfiles_win16(-5, 9, 1, &[r"C:\OLD.DAT"]));
            assert_eq!(
                DragQueryFileAorW(h_w16, u32::MAX, null_mut(), 0, FALSE, FALSE),
                1
            );
            let mut out_w = [0u16; 32];
            assert_eq!(
                DragQueryFileAorW(h_w16, 0, out_w.as_mut_ptr().cast(), 32, FALSE, FALSE),
                10
            );
            assert_eq!(from_wide(out_w.as_ptr()), r"C:\OLD.DAT");
            GlobalFree(h_w16);

            // fShorten = TRUE on a real mounted guest file.
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "pf_shell_retail_drag_{}_{nonce}",
                std::process::id()
            ));
            std::fs::create_dir(&root).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\", &root);
            std::fs::write(root.join("longfilename.txt"), b"x").unwrap();
            let h_short = alloc_global(&make_dropfiles_win32(
                true,
                0,
                0,
                0,
                &[r"Q:\longfilename.txt"],
            ));
            let mut short_out = [0u16; 64];
            let got = DragQueryFileAorW(h_short, 0, short_out.as_mut_ptr().cast(), 64, FALSE, TRUE);
            assert!(got > 0);
            assert!(!from_wide(short_out.as_ptr()).is_empty());
            GlobalFree(h_short);
            let _ = std::fs::remove_dir_all(&root);

            // Null/truncated handle returns 0.
            assert_eq!(
                DragQueryFileAorW(null_mut(), 0, null_mut(), 0, FALSE, FALSE),
                0
            );
            let h_trunc = alloc_global(&[20, 0, 0, 0, 1, 2]);
            assert_eq!(
                DragQueryFileAorW(h_trunc, 0, null_mut(), 0, FALSE, FALSE),
                0
            );
            GlobalFree(h_trunc);
        }
    }

    #[test]
    fn drag_query_info_handles_win32_wide_ansi_and_win16() {
        unsafe {
            // 1. Win32 wide into unaligned DRAGINFO buffer.
            let h_wide = alloc_global(&make_dropfiles_win32(
                true,
                -42,
                1337,
                1,
                &[r"C:\One.txt", r"C:\Two.txt"],
            ));
            let mut raw = [0xCCu8; DRAGINFO_SIZE + 2];
            let di = raw.as_mut_ptr().add(1);
            di.cast::<u32>().write_unaligned(DRAGINFO_SIZE as u32);
            di.add(0x18).cast::<u32>().write_unaligned(0xDEAD_BEEF);
            assert_eq!(DragQueryInfo(h_wide, di), TRUE);
            assert_eq!(raw[0], 0xCC);
            assert_eq!(raw[DRAGINFO_SIZE + 1], 0xCC);
            assert_eq!(di.add(0x04).cast::<i32>().read_unaligned(), -42);
            assert_eq!(di.add(0x08).cast::<i32>().read_unaligned(), 1337);
            assert_eq!(di.add(0x0c).cast::<u32>().read_unaligned(), 1);
            assert_eq!(di.add(0x18).cast::<u32>().read_unaligned(), 0);
            let list = di.add(0x10).cast::<usize>().read_unaligned() as *mut u16;
            assert!(!list.is_null());
            let first = from_wide(list);
            let second = from_wide(list.add(first.len() + 1));
            assert_eq!(first, r"C:\One.txt");
            assert_eq!(second, r"C:\Two.txt");
            assert_eq!(
                list.add(first.len() + 1 + second.len() + 1)
                    .read_unaligned(),
                0
            );
            CoTaskMemFree(list.cast());
            GlobalFree(h_wide);

            // 2. Win32 ANSI -> converted to UTF-16 CoTaskMemAlloc list.
            let h_ansi = alloc_global(&make_dropfiles_win32(false, 7, 8, 0, &[r"C:\Ansi.txt"]));
            let mut di_ansi = [0u8; DRAGINFO_SIZE];
            di_ansi[0..4].copy_from_slice(&(DRAGINFO_SIZE as u32).to_le_bytes());
            assert_eq!(DragQueryInfo(h_ansi, di_ansi.as_mut_ptr()), TRUE);
            let list_a = di_ansi.as_ptr().add(0x10).cast::<usize>().read_unaligned() as *mut u16;
            assert!(!list_a.is_null());
            assert_eq!(from_wide(list_a), r"C:\Ansi.txt");
            CoTaskMemFree(list_a.cast());
            GlobalFree(h_ansi);

            // 3. Win16 8-byte DROPFILES -> sign-extended i16 coordinates.
            let h_w16 = alloc_global(&make_dropfiles_win16(-123, 456, 1, &[r"C:\W16.BIN"]));
            let mut di_w16 = [0u8; DRAGINFO_SIZE];
            di_w16[0..4].copy_from_slice(&(DRAGINFO_SIZE as u32).to_le_bytes());
            assert_eq!(DragQueryInfo(h_w16, di_w16.as_mut_ptr()), TRUE);
            assert_eq!(i32::from_le_bytes(di_w16[4..8].try_into().unwrap()), -123);
            assert_eq!(i32::from_le_bytes(di_w16[8..12].try_into().unwrap()), 456);
            assert_eq!(u32::from_le_bytes(di_w16[12..16].try_into().unwrap()), 1);
            let list_16 = di_w16.as_ptr().add(0x10).cast::<usize>().read_unaligned() as *mut u16;
            assert!(!list_16.is_null());
            assert_eq!(from_wide(list_16), r"C:\W16.BIN");
            CoTaskMemFree(list_16.cast());
            GlobalFree(h_w16);

            // Negative checks: wrong uSize, null args, unterminated DROPFILES.
            let mut bad_size = [0u8; DRAGINFO_SIZE];
            bad_size[0..4].copy_from_slice(&16u32.to_le_bytes());
            let h_ok = alloc_global(&make_dropfiles_win32(true, 0, 0, 0, &[r"C:\A"]));
            assert_eq!(DragQueryInfo(h_ok, bad_size.as_mut_ptr()), FALSE);
            assert_eq!(DragQueryInfo(null_mut(), di_w16.as_mut_ptr()), FALSE);
            assert_eq!(DragQueryInfo(h_ok, null_mut()), FALSE);
            GlobalFree(h_ok);

            let mut unterminated = Vec::new();
            unterminated.extend_from_slice(&(DROPFILES_WIN32_SIZE as u32).to_le_bytes());
            unterminated.extend_from_slice(&[0u8; 16]);
            unterminated.extend_from_slice(b"abc"); // missing double-NUL
            let h_unterm = alloc_global(&unterminated);
            let mut di_bad = [0u8; DRAGINFO_SIZE];
            di_bad[0..4].copy_from_slice(&(DRAGINFO_SIZE as u32).to_le_bytes());
            assert_eq!(DragQueryInfo(h_unterm, di_bad.as_mut_ptr()), FALSE);
            assert_eq!(
                di_bad.as_ptr().add(0x10).cast::<usize>().read_unaligned(),
                0
            );
            GlobalFree(h_unterm);
        }
    }

    #[test]
    fn she_set_cur_drive_switches_between_mounted_drives_and_rejects_invalid() {
        struct CwdRestore(String, std::path::PathBuf);
        impl Drop for CwdRestore {
            fn drop(&mut self) {
                crate::path::set_cwd(&self.0);
                let _ = std::fs::remove_dir_all(&self.1);
            }
        }

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pf_shell_retail_drive_{}_{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let _system = crate::path::tests::temp_mount(r"C:\");
        let _restore = CwdRestore(crate::path::cwd(), root.clone());
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\", &root);

        unsafe {
            // Switch to mounted Q: (index 16).
            assert_eq!(SheSetCurDrive(16), err::ERROR_SUCCESS);
            assert!(crate::path::cwd().to_ascii_uppercase().starts_with("Q:"));
            // Re-selecting the current drive is a fast no-op success.
            assert_eq!(SheSetCurDrive(16), err::ERROR_SUCCESS);

            // Switch back to C: (index 2).
            assert_eq!(SheSetCurDrive(2), err::ERROR_SUCCESS);
            assert!(crate::path::cwd().to_ascii_uppercase().starts_with("C:"));

            // Invalid indices fail with ERROR_INVALID_DRIVE.
            assert_eq!(SheSetCurDrive(-1), ERROR_INVALID_DRIVE);
            assert_eq!(SheSetCurDrive(26), ERROR_INVALID_DRIVE);
            assert_eq!(SheSetCurDrive(1), ERROR_INVALID_DRIVE); // B: unmounted
        }
    }

    #[test]
    fn printers_get_command_rundll_parses_in_place_and_dispatches() {
        unsafe {
            // Unknown printer dispatches to SHInvokePrinterCommandW and sets ERROR_INVALID_PRINTER_NAME (1801).
            let mut cmd = to_wide_z("0,15,0,NoSuchPrinter99");
            set_last_error(0);
            PrintersGetCommand_RunDLLW(null_mut(), null_mut(), cmd.as_mut_ptr(), 1);
            assert_eq!(last_error(), 1801);
            // Verify in-place NUL termination of the 3 commas.
            assert_eq!(cmd[1], 0);
            assert_eq!(cmd[4], 0);
            assert_eq!(cmd[6], 0);

            // Action 1 with unsupported second page argument ("Other") sets ERROR_NOT_SUPPORTED (50).
            let mut cmd2 = to_wide_z("1,22,5,Microsoft Print to PDF Other");
            set_last_error(0);
            PrintersGetCommand_RunDLLW(null_mut(), null_mut(), cmd2.as_mut_ptr(), 1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(cmd2[7 + 22], 0); // separator NUL-terminated in-place

            // Length mismatch does NOT dispatch (preserves sentinel last_error).
            let mut bad_len = to_wide_z("0,99,0,NoSuchPrinter99");
            set_last_error(0x1234);
            PrintersGetCommand_RunDLLW(null_mut(), null_mut(), bad_len.as_mut_ptr(), 1);
            assert_eq!(last_error(), 0x1234);

            // Missing commas / null command line return safely without dispatching.
            let mut no_commas = to_wide_z("0,15");
            set_last_error(0x5678);
            PrintersGetCommand_RunDLLW(null_mut(), null_mut(), no_commas.as_mut_ptr(), 1);
            assert_eq!(last_error(), 0x5678);
            PrintersGetCommand_RunDLLW(null_mut(), null_mut(), null_mut(), 1);
            assert_eq!(last_error(), 0x5678);

            // ANSI entry points convert without mutating caller's ANSI string.
            let ansi_src = b"2,22,0,Microsoft Print to PDF\0";
            let ansi_copy = ansi_src.to_vec();
            set_last_error(0);
            PrintersGetCommand_RunDLLA(null_mut(), null_mut(), ansi_copy.as_ptr().cast(), 1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(ansi_copy.as_slice(), ansi_src);

            set_last_error(0);
            PrintersGetCommand_RunDLL(
                null_mut(),
                null_mut(),
                b"0,15,0,NoSuchPrinter99\0".as_ptr().cast(),
                1,
            );
            assert_eq!(last_error(), 1801);
        }
    }

    #[test]
    fn printers_add_printer_prop_pages_loads_extensions_and_caps_at_32() {
        const IID_SHELL_EXT_INIT: Guid = guid("000214e8-0000-0000-c000-000000000046");
        const IID_SHELL_PROP_SHEET_EXT: Guid = guid("000214e9-0000-0000-c000-000000000046");
        const IID_CLASS_FACTORY: Guid = guid("00000001-0000-0000-c000-000000000046");

        struct ExtState {
            init_calls: AtomicU32,
            saw_data_obj: AtomicU32,
            add_calls: AtomicU32,
            pages_to_propose: u32,
            accepted_by_cb: AtomicU32,
        }

        unsafe extern "win64" fn ext_qi(
            this: *mut ComObj<Arc<ExtState>>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(
                this,
                riid,
                ppv,
                &[IID_SHELL_EXT_INIT, IID_SHELL_PROP_SHEET_EXT],
            )
        }

        // Slot 3 is shared by both IShellExtInit::Initialize(pidl, pdtobj, hkey)
        // and IShellPropSheetExt::AddPages(lpfnAddPage, lParam). We use two
        // separate ComObj vtables pointing to the same Arc<ExtState> below.
        unsafe extern "win64" fn init_initialize(
            this: *mut ComObj<Arc<ExtState>>,
            _pidl: *const u8,
            data_obj: *mut c_void,
            hkey: HANDLE,
        ) -> HRESULT {
            let st = &(*this).inner;
            st.init_calls.fetch_add(1, Ordering::Relaxed);
            if !data_obj.is_null() && !hkey.is_null() {
                st.saw_data_obj.fetch_add(1, Ordering::Relaxed);
            }
            S_OK
        }

        unsafe extern "win64" fn pse_qi(
            this: *mut ComObj<Arc<ExtState>>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if !riid.is_null() && riid.read_unaligned() == IID_SHELL_EXT_INIT {
                static INIT_VT: OnceLock<[usize; 4]> = OnceLock::new();
                let vt = com::register_vtable_once(&INIT_VT, || {
                    [
                        ext_qi as *const () as usize,
                        com_add_ref::<Arc<ExtState>> as *const () as usize,
                        com_release::<Arc<ExtState>> as *const () as usize,
                        init_initialize as *const () as usize,
                    ]
                });
                let obj = ComObj::new(vt, (*this).inner.clone());
                ppv.write_unaligned(obj.cast());
                return S_OK;
            }
            qi_helper(this, riid, ppv, &[IID_SHELL_PROP_SHEET_EXT])
        }

        unsafe extern "win64" fn pse_add_pages(
            this: *mut ComObj<Arc<ExtState>>,
            lpfn_add: usize,
            lparam: isize,
        ) -> HRESULT {
            let st = &(*this).inner;
            st.add_calls.fetch_add(1, Ordering::Relaxed);
            for i in 0..st.pages_to_propose {
                let fake_page = (0x7000 + i as usize) as u64;
                let ok = crate::call_guest8(lpfn_add, fake_page, lparam as u64, 0, 0, 0, 0, 0, 0)
                    as BOOL;
                if ok != FALSE {
                    st.accepted_by_cb.fetch_add(1, Ordering::Relaxed);
                }
            }
            S_OK
        }

        unsafe extern "win64" fn factory_qi(
            this: *mut ComObj<Arc<ExtState>>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, riid, ppv, &[IID_CLASS_FACTORY])
        }

        unsafe extern "win64" fn factory_create(
            this: *mut ComObj<Arc<ExtState>>,
            outer: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if !outer.is_null() {
                return 0x8004_0110u32 as HRESULT; // CLASS_E_NOAGGREGATION
            }
            static PSE_VT: OnceLock<[usize; 5]> = OnceLock::new();
            let vt = com::register_vtable_once(&PSE_VT, || {
                [
                    pse_qi as *const () as usize,
                    com_add_ref::<Arc<ExtState>> as *const () as usize,
                    com_release::<Arc<ExtState>> as *const () as usize,
                    pse_add_pages as *const () as usize,
                    0,
                ]
            });
            let obj = ComObj::new(vt, (*this).inner.clone());
            let hr = pse_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }

        struct Cleanup {
            cookie: u32,
            subkey: Vec<u16>,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe {
                    if self.cookie != 0 {
                        CoRevokeClassObject(self.cookie);
                    }
                    RegDeleteTreeW(HKEY_CLASSES_ROOT, self.subkey.as_ptr());
                }
            }
        }

        unsafe {
            let state = Arc::new(ExtState {
                init_calls: AtomicU32::new(0),
                saw_data_obj: AtomicU32::new(0),
                add_calls: AtomicU32::new(0),
                pages_to_propose: 3,
                accepted_by_cb: AtomicU32::new(0),
            });
            static FACTORY_VT: OnceLock<[usize; 5]> = OnceLock::new();
            let fvt = com::register_vtable_once(&FACTORY_VT, || {
                [
                    factory_qi as *const () as usize,
                    com_add_ref::<Arc<ExtState>> as *const () as usize,
                    com_release::<Arc<ExtState>> as *const () as usize,
                    factory_create as *const () as usize,
                    0,
                ]
            });
            let factory = ComObj::new(fvt, state.clone());
            let clsid = crate::misc::new_guid();
            let mut cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(clsid.as_ptr(), factory.cast(), 1, 1, &mut cookie),
                S_OK
            );
            ComObj::release(factory);

            let clsid_str = crate::misc::guid_string(clsid.as_ptr());
            let handler_path = format!(r"Printers\shellex\PropertySheetHandlers\{clsid_str}");
            let handler_w = to_wide_z(&handler_path);
            let mut created = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CLASSES_ROOT,
                    handler_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x20006,
                    null_mut(),
                    &mut created,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            RegCloseKey(created);
            let _cleanup = Cleanup {
                cookie,
                subkey: handler_w,
            };

            // Positive: appends 3 pages into unaligned PROPSHEETHEADERW starting at nPages = 30 -> caps at 32!
            let mut pages = [null_mut(); 34];
            let mut psh_raw = [0u8; 0x50];
            let psh = psh_raw.as_mut_ptr().add(1);
            psh.cast::<u32>().write_unaligned(0x48);
            psh.add(PROPSHEETHEADERW_NPAGES_OFFSET)
                .cast::<u32>()
                .write_unaligned(30);
            psh.add(PROPSHEETHEADERW_PHPAGE_OFFSET)
                .cast::<usize>()
                .write_unaligned(pages.as_mut_ptr() as usize);

            let known = to_wide_z("Microsoft Print to PDF");
            Printers_AddPrinterPropPages(known.as_ptr(), psh);
            assert_eq!(state.init_calls.load(Ordering::Relaxed), 1);
            assert_eq!(state.saw_data_obj.load(Ordering::Relaxed), 1);
            assert_eq!(state.add_calls.load(Ordering::Relaxed), 1);
            assert_eq!(state.accepted_by_cb.load(Ordering::Relaxed), 2); // 30->31->32, 3rd rejected
            assert_eq!(
                psh.add(PROPSHEETHEADERW_NPAGES_OFFSET)
                    .cast::<u32>()
                    .read_unaligned(),
                32
            );
            assert_eq!(pages[30], 0x7000usize as HANDLE);
            assert_eq!(pages[31], 0x7001usize as HANDLE);
            assert!(pages[32].is_null());

            // Negative: unknown printer name or bad dwSize does not invoke handler.
            let unknown = to_wide_z("NoSuchGuestPrinter_XYZ");
            psh.add(PROPSHEETHEADERW_NPAGES_OFFSET)
                .cast::<u32>()
                .write_unaligned(0);
            Printers_AddPrinterPropPages(unknown.as_ptr(), psh);
            assert_eq!(state.init_calls.load(Ordering::Relaxed), 1);
            assert_eq!(
                psh.add(PROPSHEETHEADERW_NPAGES_OFFSET)
                    .cast::<u32>()
                    .read_unaligned(),
                0
            );

            psh.cast::<u32>().write_unaligned(0x10); // too small dwSize
            Printers_AddPrinterPropPages(known.as_ptr(), psh);
            assert_eq!(state.init_calls.load(Ordering::Relaxed), 1);
            Printers_AddPrinterPropPages(null(), psh);
            Printers_AddPrinterPropPages(known.as_ptr(), null_mut());
            assert_eq!(state.init_calls.load(Ordering::Relaxed), 1);
        }
    }
}
