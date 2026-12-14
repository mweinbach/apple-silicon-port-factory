//! Retail Windows x64 `odbccp32.dll` guest-local implementations replacing
//! reassessed Wine 12 stub rows in `db/wine12_exports.tsv`.
//!
//! # Reassessment of remaining `odbccp32.dll` Wine 12 stub rows (`db/wine12_exports.tsv`, 4 rows)
//! Verified via read-only `xcrun llvm-objdump -p -d -s` against the SHA-verified
//! Microsoft x64 `odbccp32.dll` reference binary (`10.0.26100.1150`, ImageBase
//! `0x180000000`):
//!
//! - **Implemented (3 exports — genuine guest-local subsets backed by existing `odbccp32`,
//!   `user32`, `kernel32`, `advapi32`, and `version` providers)**:
//!   - `SelectTransDlg` (retail ord `#112`, Wine ord `#112`, RVA `0xa880`):
//!     `INT_PTR WINAPI SelectTransDlg(HWND hdlg, UINT msg, WPARAM wparam, LPARAM lparam)`.
//!     Verified Win32 `DLGPROC` for `SQLGetTranslatorW` (`0x18000def8`..`0x18000e008`,
//!     56-byte `SelectTransParams` in `lparam` stored in `GWLP_USERDATA` = `-21`).
//!     Handles `WM_INITDIALOG` (`0x0110`: stores `GWLP_USERDATA`, centers dialog, populates
//!     child ListBox `0x463` from `ODBCINST.INI` `[ODBC Translators]`, inserts
//!     `"<No Translator>"` at index `0`, performs exact-length `LB_FINDSTRING` +
//!     `LB_GETTEXTLEN` match for `lpszName`, selects via `LB_SETCURSEL`, sets focus,
//!     returns `FALSE`) and `WM_COMMAND` (`0x0111`: `IDOK` clears outputs on
//!     `"<No Translator>"` or loads `[selected] Setup` via `LoadLibraryExW`, invokes
//!     `ConfigTranslator(hdlg, &dwOption)` with all locks released, writes `lpszName` /
//!     `pcbNameOut` / `lpszPath` / `pcbPathOut` / `pvOption` from `[selected] Translator`,
//!     and calls `EndDialog(hdlg, IDOK)`; `IDCANCEL` posts `ODBC_ERROR_USER_CANCELED`
//!     and calls `EndDialog(hdlg, IDCANCEL)`; `IDHELP` (`0x40e`) returns `TRUE`;
//!     ListBox `0x463` `LBN_DBLCLK` (`2`) posts `WM_COMMAND(IDOK)` via `PostMessageA`).
//!   - `SQLLoadDriverListBox` (retail ord `#231`, Wine ord `#231`, RVA `0x129d0`):
//!     `void WINAPI SQLLoadDriverListBox(HWND hwndListView)`.
//!     Configures ListView style (`(style & !0x3) | 0x19`: `LVS_REPORT | LVS_SHOWSELALWAYS |
//!     LVS_SORTASCENDING`), inserts the 5 report columns (`Name|Version|Company|File|Date`,
//!     width `100`, `LVM_INSERTCOLUMNW` `0x1061`), enumerates guest `ODBCINST.INI`
//!     `[ODBC Drivers]`, inserts each driver via `LVM_INSERTITEMW` (`0x104d`) and populates
//!     subitems `1..=4` via `LVM_SETITEMTEXTW` (`0x1074`: version via `GetFileVersionInfoW`,
//!     company via `VerQueryValueW`, uppercased driver filename, and short date via
//!     `FindFirstFileW` + `GetDateFormatW`, falling back to `"<Not Marked>"`), autosizes
//!     all 5 columns (`LVM_SETCOLUMNWIDTH` `0x101e` with `LVSCW_AUTOSIZE_USEHEADER = 0xfffe`),
//!     and updates window enable state (`LVM_GETITEMCOUNT` `0x1004` + `EnableWindow`).
//!   - `SQLLoadDataSourcesListBox` (retail ord `#232`, Wine ord `#232`, RVA `0xa150`):
//!     `void WINAPI SQLLoadDataSourcesListBox(HWND hwndListView)`.
//!     Saves current ListView selection (`LVM_GETNEXTITEM` `0x100c`, `LVM_GETITEMTEXTW`
//!     `0x1073`, `LVM_GETITEMW` `0x104b`), clears items (`LVM_DELETEALLITEMS` `0x1009`),
//!     enumerates guest `ODBC.INI` `[ODBC Data Sources]` (skipping names > 32 UTF-16 units
//!     and empty driver names, plus optional `[Default]` when matched against `ODBCINST.INI`),
//!     inserts each DSN under `ODBC_USER_DSN` (`lParam` base `0x04`) or `ODBC_SYSTEM_DSN`
//!     (`lParam` base `0x0c`, ORing `0x02` when the 64-bit driver is installed in guest
//!     `ODBCINST.INI` or guest `HKLM\Software\ODBC\ODBCINST.INI\<driver>`) via
//!     `LVM_INSERTITEMW` (`0x104d`) and sets subitem 1 (`"64-bit"` / `"N/A"`) and subitem 2
//!     (driver name) via `LVM_SETITEMTEXTW` (`0x1074`), restores selection (`LVM_FINDITEMW`
//!     `0x1053` + `LVM_SETITEMW` `0x104c`), and calls `EnableWindow(hwnd, has_any)`.
//!     Matches retail `0x1800100d2` when `config_mode == ODBC_BOTH_DSN` (aborts on first
//!     DSN after `LVM_DELETEALLITEMS`).
//!
//! - **Withheld (1 export — remains Wine 12 exception thunk)**:
//!   - `SQLCreateDataSourceEx` (retail ord `#30`, Wine ord `#30`, RVA `0x149f0`):
//!     Retail Windows x64 `odbccp32.dll` (`0x1800149f0`) is the 3-byte unconditional
//!     failure-only body `xorl %eax, %eax; retq` (`0x33 0xc0 0xc3`), returning `FALSE`
//!     without reading parameters or posting an installer error. Microsoft only specifies
//!     Unicode `SQLCreateDataSourceExW` (`#230`, already implemented). Withheld to avoid
//!     a failure-only stub or invented ANSI structure.
//!
//! # Scope and limits
//! - Strictly guest-local: operates only on guest `config_state()` (`ODBC.INI` /
//!   `ODBCINST.INI`), guest `user32` windows/dialogs/controls, guest VFS files (`version` /
//!   `FindFirstFileW`), guest registry (`HKLM\Software\ODBC\ODBCINST.INI`), and guest
//!   `ConfigTranslator` DLL callbacks.
//! - Never displays blocking modal `MessageBoxW` prompts or launches external `.CHM` help.
//! - Releases all `config_state()` locks before any Win32 window message, file/registry
//!   query, DLL load, or guest callback invocation.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut, read_unaligned, write_unaligned};

use crate::advapi32::{RegCloseKey, RegOpenKeyExW};
use crate::kernel32::file::{FindClose, FindFirstFileW};
use crate::kernel32::guest::writable;
use crate::kernel32::memory::{guest_io_accessible, read_terminated_text};
use crate::kernel32::module::{FreeLibrary, GetProcAddress, LoadLibraryExW};
use crate::kernel32::string::GetDateFormatW;
use crate::kernel32::threadpool::valid_callback;
use crate::kernel32::time::{FileTimeToLocalFileTime, FileTimeToSystemTime};
use crate::misc::version::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use crate::strings::to_wide_z;
use crate::types::err::ERROR_SUCCESS;
use crate::types::{
    FALSE, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, LPCWSTR, LPWSTR, SYSTEMTIME, TRUE,
};
use crate::user32::dialog::{EndDialog, GetDlgItem};
use crate::user32::input::SetFocus;
use crate::user32::message::{PostMessageA, SendMessageW};
use crate::user32::misc::GetSystemMetrics;
use crate::user32::window::{
    EnableWindow, GetParent, GetWindowLongPtrW, GetWindowRect, IsWindow, MoveWindow,
    SetWindowLongPtrW,
};
use crate::user32::{LPARAM, LRESULT, RECT, WPARAM};

use super::{config_state, ODBC_ERROR_USER_CANCELED, ODBC_SYSTEM_DSN, ODBC_USER_DSN};

// ---------------------------------------------------------------------------
// Verified Win32 / ODBC Installer constants (from retail odbccp32.dll)
// ---------------------------------------------------------------------------

const WM_INITDIALOG: u32 = 0x0110;
const WM_COMMAND: u32 = 0x0111;

const IDOK: u16 = 1;
const IDCANCEL: u16 = 2;
const IDHELP_ODBC: u16 = 0x040e; // 1038 (retail 0x18000a8f4)
const IDC_TRANS_LIST: u16 = 0x0463; // 1123 (retail 0x18000a9a2, 0x18000aad6)

const LBN_DBLCLK: u16 = 2; // retail 0x18000a909

const LB_ADDSTRING: u32 = 0x0180;
const LB_INSERTSTRING: u32 = 0x0181;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCURSEL: u32 = 0x0188;
const LB_GETTEXT: u32 = 0x0189;
const LB_GETTEXTLEN: u32 = 0x018a;
const LB_FINDSTRING: u32 = 0x018f;

const GWLP_USERDATA: i32 = -21; // 0xFFFF_FFEB (retail 0x18000a8ab)
const GWL_STYLE: i32 = -16; // 0xFFFF_FFF0 (retail 0x180012bef)

const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;

const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008; // retail 0x180009afa

const LVM_GETITEMCOUNT: u32 = 0x1004;
const LVM_DELETEALLITEMS: u32 = 0x1009;
const LVM_GETNEXTITEM: u32 = 0x100c;
const LVM_SETCOLUMNWIDTH: u32 = 0x101e;
const LVM_GETITEMW: u32 = 0x104b;
const LVM_SETITEMW: u32 = 0x104c;
const LVM_INSERTITEMW: u32 = 0x104d;
const LVM_FINDITEMW: u32 = 0x1053;
const LVM_INSERTCOLUMNW: u32 = 0x1061;
const LVM_GETITEMTEXTW: u32 = 0x1073;
const LVM_SETITEMTEXTW: u32 = 0x1074;

const LVSCW_AUTOSIZE_USEHEADER: LPARAM = 0xfffe; // retail 0x18001359e

const LVCF_FMT: u32 = 0x0001;
const LVCF_WIDTH: u32 = 0x0002;
const LVCF_TEXT: u32 = 0x0004;
const LVCF_SUBITEM: u32 = 0x0008;
const LVCF_ALL_DRIVER: u32 = LVCF_FMT | LVCF_WIDTH | LVCF_TEXT | LVCF_SUBITEM; // 0x0f

const LVIF_TEXT: u32 = 0x0001;
const LVIF_PARAM: u32 = 0x0004;
const LVIF_STATE: u32 = 0x0008;
const LVIF_DSN_INSERT: u32 = LVIF_TEXT | LVIF_PARAM | LVIF_STATE; // 0x0d

const LVIS_FOCUSED: u32 = 0x0001;
const LVIS_SELECTED: u32 = 0x0002;
const LVNI_SELECTED: LPARAM = 0x0002;
const LVFI_STRING: u32 = 0x0002;

const LVS_TYPEMASK: usize = 0x0003;
const LVS_REPORT: usize = 0x0001;
const LVS_SHOWSELALWAYS: usize = 0x0008;
const LVS_SORTASCENDING: usize = 0x0010;
const DRIVER_LV_STYLE_BITS: usize = LVS_REPORT | LVS_SHOWSELALWAYS | LVS_SORTASCENDING; // 0x19

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ_64: u32 = 0x0002_0019; // KEY_READ (retail 0x180009d72)
const KEY_READ_WOW64_32: u32 = 0x0002_0219; // KEY_READ | KEY_WOW64_32KEY (retail 0x180009d09)

const LOCALE_USER_DEFAULT: u32 = 0x0400;
const DATE_SHORTDATE: u32 = 0x0001;

const NO_TRANSLATOR_LABEL: &str = "<No Translator>";
const NOT_MARKED_LABEL: &str = "<Not Marked>";
const DRIVER_COLUMNS: [&str; 5] = ["Name", "Version", "Company", "File", "Date"];

const MAX_TRANS_NAME_CHARS: usize = 260;
const MAX_DSN_NAME_CHARS: usize = 32; // retail 0x18000a284 (`cmpq $0x20, %rax`)

// ---------------------------------------------------------------------------
// Verified Win64 ABI structures
// ---------------------------------------------------------------------------

/// Verified 56-byte (`0x38`) `lParam` parameter block passed to `SelectTransDlg`
/// on `WM_INITDIALOG` (observed in `SQLGetTranslatorW` helper `0x18000def8`..`0x18000e008`,
/// `SelectTransDlg` `0x18000a9f1`..`0x18000ab45`, and OK helper `0x180009b8c`..`0x180009c8d`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SelectTransParams {
    pub lpsz_name: LPWSTR,
    pub cb_name_max: u16,
    pub _pad0: [u16; 3],
    pub pcb_name_out: *mut u16,
    pub lpsz_path: LPWSTR,
    pub cb_path_max: u16,
    pub _pad1: [u16; 3],
    pub pcb_path_out: *mut u16,
    pub pv_option: *mut u32,
}

const _: () = assert!(size_of::<SelectTransParams>() == 0x38);
const _: () = assert!(offset_of!(SelectTransParams, lpsz_name) == 0x00);
const _: () = assert!(offset_of!(SelectTransParams, cb_name_max) == 0x08);
const _: () = assert!(offset_of!(SelectTransParams, pcb_name_out) == 0x10);
const _: () = assert!(offset_of!(SelectTransParams, lpsz_path) == 0x18);
const _: () = assert!(offset_of!(SelectTransParams, cb_path_max) == 0x20);
const _: () = assert!(offset_of!(SelectTransParams, pcb_path_out) == 0x28);
const _: () = assert!(offset_of!(SelectTransParams, pv_option) == 0x30);

/// Win64 `LVCOLUMNW` (56 bytes = `0x38`, verified at `0x180012c3d`..`0x180012cca`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct LvColumnW {
    mask: u32,
    fmt: i32,
    cx: i32,
    _pad0: u32,
    psz_text: LPWSTR,
    cch_text_max: i32,
    i_sub_item: i32,
    i_image: i32,
    i_order: i32,
    cx_min: i32,
    cx_default: i32,
    cx_ideal: i32,
    _pad1: u32,
}

const _: () = assert!(size_of::<LvColumnW>() == 0x38);
const _: () = assert!(offset_of!(LvColumnW, mask) == 0x00);
const _: () = assert!(offset_of!(LvColumnW, fmt) == 0x04);
const _: () = assert!(offset_of!(LvColumnW, cx) == 0x08);
const _: () = assert!(offset_of!(LvColumnW, psz_text) == 0x10);
const _: () = assert!(offset_of!(LvColumnW, cch_text_max) == 0x18);
const _: () = assert!(offset_of!(LvColumnW, i_sub_item) == 0x1c);

impl LvColumnW {
    fn zeroed() -> Self {
        Self {
            mask: 0,
            fmt: 0,
            cx: 0,
            _pad0: 0,
            psz_text: null_mut(),
            cch_text_max: 0,
            i_sub_item: 0,
            i_image: 0,
            i_order: 0,
            cx_min: 0,
            cx_default: 0,
            cx_ideal: 0,
            _pad1: 0,
        }
    }
}

/// Win64 `LVITEMW` (88 bytes = `0x58`, verified at `0x18000fdb1`, `0x180010119`, `0x180002d14`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct LvItemW {
    mask: u32,
    i_item: i32,
    i_sub_item: i32,
    state: u32,
    state_mask: u32,
    _pad0: u32,
    psz_text: LPWSTR,
    cch_text_max: i32,
    i_image: i32,
    l_param: LPARAM,
    i_indent: i32,
    i_group_id: i32,
    c_columns: u32,
    _pad1: u32,
    pu_columns: *mut u32,
    pi_col_fmt: *mut i32,
    i_group: i32,
    _pad2: u32,
}

const _: () = assert!(size_of::<LvItemW>() == 0x58);
const _: () = assert!(offset_of!(LvItemW, mask) == 0x00);
const _: () = assert!(offset_of!(LvItemW, i_item) == 0x04);
const _: () = assert!(offset_of!(LvItemW, i_sub_item) == 0x08);
const _: () = assert!(offset_of!(LvItemW, state) == 0x0c);
const _: () = assert!(offset_of!(LvItemW, state_mask) == 0x10);
const _: () = assert!(offset_of!(LvItemW, psz_text) == 0x18);
const _: () = assert!(offset_of!(LvItemW, cch_text_max) == 0x20);
const _: () = assert!(offset_of!(LvItemW, i_image) == 0x24);
const _: () = assert!(offset_of!(LvItemW, l_param) == 0x28);

impl LvItemW {
    fn zeroed() -> Self {
        Self {
            mask: 0,
            i_item: 0,
            i_sub_item: 0,
            state: 0,
            state_mask: 0,
            _pad0: 0,
            psz_text: null_mut(),
            cch_text_max: 0,
            i_image: 0,
            l_param: 0,
            i_indent: 0,
            i_group_id: 0,
            c_columns: 0,
            _pad1: 0,
            pu_columns: null_mut(),
            pi_col_fmt: null_mut(),
            i_group: 0,
            _pad2: 0,
        }
    }
}

/// Win64 `LVFINDINFOW` (40 bytes = `0x28`, verified at `0x180012d19`, `0x180012dea`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct LvFindInfoW {
    flags: u32,
    _pad0: u32,
    psz: LPCWSTR,
    l_param: LPARAM,
    pt_x: i32,
    pt_y: i32,
    vk_direction: u32,
    _pad1: u32,
}

const _: () = assert!(size_of::<LvFindInfoW>() == 0x28);
const _: () = assert!(offset_of!(LvFindInfoW, flags) == 0x00);
const _: () = assert!(offset_of!(LvFindInfoW, psz) == 0x08);
const _: () = assert!(offset_of!(LvFindInfoW, l_param) == 0x10);
const _: () = assert!(offset_of!(LvFindInfoW, pt_x) == 0x18);
const _: () = assert!(offset_of!(LvFindInfoW, pt_y) == 0x1c);
const _: () = assert!(offset_of!(LvFindInfoW, vk_direction) == 0x20);

// ---------------------------------------------------------------------------
// Internal helpers (guest-local, lock-free during Win32 / guest callbacks)
// ---------------------------------------------------------------------------

unsafe fn center_window_on_parent_or_screen(hwnd: HWND) {
    let mut parent_rc = RECT::new(0, 0, 0, 0);
    let mut dlg_rc = RECT::new(0, 0, 0, 0);
    let parent = GetParent(hwnd);
    if !parent.is_null() && IsWindow(parent) != FALSE {
        if GetWindowRect(parent, &mut parent_rc) == FALSE {
            return;
        }
    } else {
        parent_rc.right = GetSystemMetrics(SM_CXSCREEN);
        parent_rc.bottom = GetSystemMetrics(SM_CYSCREEN);
    }
    if GetWindowRect(hwnd, &mut dlg_rc) == FALSE {
        return;
    }
    let w = dlg_rc.right - dlg_rc.left;
    let h = dlg_rc.bottom - dlg_rc.top;
    let mut x = (parent_rc.left + parent_rc.right) / 2 - w / 2;
    let mut y = (parent_rc.top + parent_rc.bottom) / 2 - h / 2;
    if x <= 0 {
        x = 1;
    } else {
        let max_x = GetSystemMetrics(SM_CXSCREEN);
        if x + w > max_x {
            x = (max_x - w).max(1);
        }
    }
    if y <= 0 {
        y = 1;
    } else {
        let max_y = GetSystemMetrics(SM_CYSCREEN);
        if y + h > max_y {
            y = (max_y - h).max(1);
        }
    }
    MoveWindow(hwnd, x, y, w, h, TRUE);
}

fn snapshot_ini_section_keys(file_upper: &str, section: &str) -> Vec<String> {
    let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(fmap) = st.ini.get(file_upper) else {
        return Vec::new();
    };
    let Some((_, smap)) = fmap.iter().find(|(k, _)| k.eq_ignore_ascii_case(section)) else {
        return Vec::new();
    };
    smap.keys().cloned().collect()
}

fn snapshot_ini_value(file_upper: &str, section: &str, entry: &str) -> Option<String> {
    let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    let fmap = st.ini.get(file_upper)?;
    let (_, smap) = fmap.iter().find(|(k, _)| k.eq_ignore_ascii_case(section))?;
    smap.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(entry))
        .map(|(_, v)| v.clone())
}

unsafe fn write_wide_bounded_unaligned(dst: LPWSTR, cap: u16, text: &str) -> u16 {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    let cap_u = cap as usize;
    let Some(cap_bytes) = cap_u.checked_mul(size_of::<u16>()) else {
        return 0;
    };
    if !writable(dst, cap_bytes) {
        return 0;
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let copy_n = units.len().min(cap_u.saturating_sub(1));
    for (i, &u) in units[..copy_n].iter().enumerate() {
        write_unaligned(dst.add(i), u);
    }
    write_unaligned(dst.add(copy_n), 0u16);
    copy_n.min(u16::MAX as usize) as u16
}

unsafe fn read_trans_params(ptr: *const SelectTransParams) -> Option<SelectTransParams> {
    if ptr.is_null() || !guest_io_accessible(ptr as usize, size_of::<SelectTransParams>(), false) {
        return None;
    }
    Some(read_unaligned(ptr))
}

unsafe fn find_exact_listbox_index(list_hwnd: HWND, needle: &str) -> i32 {
    let needle_w = to_wide_z(needle);
    let needle_len = needle_w.len().saturating_sub(1) as isize;
    let mut start: isize = -1;
    let mut prev: isize = -1;
    loop {
        let idx = SendMessageW(
            list_hwnd,
            LB_FINDSTRING,
            start as WPARAM,
            needle_w.as_ptr() as LPARAM,
        );
        if idx == -1 || idx <= prev {
            if idx != -1 {
                let len = SendMessageW(list_hwnd, LB_GETTEXTLEN, idx as WPARAM, 0);
                if len == needle_len {
                    return idx as i32;
                }
            }
            return 0;
        }
        let len = SendMessageW(list_hwnd, LB_GETTEXTLEN, idx as WPARAM, 0);
        if len == needle_len {
            return idx as i32;
        }
        prev = idx;
        start = idx;
    }
}

unsafe fn select_trans_ok_with_driver(
    hdlg: HWND,
    selected_name: &str,
    params_ptr: *const SelectTransParams,
    params: &SelectTransParams,
) -> bool {
    let Some(setup_path) = snapshot_ini_value("ODBCINST.INI", selected_name, "Setup") else {
        return false;
    };
    if setup_path.is_empty() {
        return false;
    }
    if crate::try_loader().is_none() {
        return false;
    }
    let setup_w = to_wide_z(&setup_path);
    let hmod = LoadLibraryExW(setup_w.as_ptr(), null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
    if hmod.is_null() {
        return false;
    }
    let proc = GetProcAddress(hmod, b"ConfigTranslator\0".as_ptr());
    if proc.is_null() || !valid_callback(proc as usize) {
        FreeLibrary(hmod);
        return false;
    }
    if params.pv_option.is_null() || !writable(params.pv_option, size_of::<u32>()) {
        FreeLibrary(hmod);
        return false;
    }
    let mut option_val = read_unaligned(params.pv_option);

    // Invoke guest ConfigTranslator(HWND hwndParent, DWORD *pvOption) with no locks held.
    let cb_ret = crate::call_guest8(
        proc as usize,
        hdlg as usize as u64,
        (&mut option_val as *mut u32) as usize as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    if (cb_ret as i32) == 0 {
        FreeLibrary(hmod);
        return false;
    }

    let Some(trans_path) = snapshot_ini_value("ODBCINST.INI", selected_name, "Translator") else {
        FreeLibrary(hmod);
        return false;
    };
    if trans_path.is_empty() {
        FreeLibrary(hmod);
        return false;
    }

    // Re-read params after guest callback in case the caller's structure is still live.
    let Some(live_params) = read_trans_params(params_ptr) else {
        FreeLibrary(hmod);
        return false;
    };
    if IsWindow(hdlg) == FALSE
        || GetWindowLongPtrW(hdlg, GWLP_USERDATA) as *const SelectTransParams != params_ptr
        || !writable(live_params.pv_option, 4)
        || !writable(live_params.pcb_name_out, 2)
        || !writable(live_params.pcb_path_out, 2)
        || !writable(live_params.lpsz_name, live_params.cb_name_max as usize * 2)
        || !writable(live_params.lpsz_path, live_params.cb_path_max as usize * 2)
    {
        FreeLibrary(hmod);
        return false;
    }
    let name_len = write_wide_bounded_unaligned(
        live_params.lpsz_name,
        live_params.cb_name_max,
        selected_name,
    );
    if !live_params.pcb_name_out.is_null() && writable(live_params.pcb_name_out, size_of::<u16>()) {
        write_unaligned(live_params.pcb_name_out, name_len);
    }

    let path_len =
        write_wide_bounded_unaligned(live_params.lpsz_path, live_params.cb_path_max, &trans_path);
    if !live_params.pcb_path_out.is_null() && writable(live_params.pcb_path_out, size_of::<u16>()) {
        write_unaligned(live_params.pcb_path_out, path_len);
    }

    if !live_params.pv_option.is_null() && writable(live_params.pv_option, size_of::<u32>()) {
        write_unaligned(live_params.pv_option, option_val);
    }

    FreeLibrary(hmod);
    true
}

fn file_basename_upper(path: &str) -> String {
    let leaf = path.rsplit(['\\', '/']).next().unwrap_or(path);
    leaf.to_ascii_uppercase()
}

unsafe fn query_driver_version_and_company(driver_path: &str) -> (String, String) {
    let mut version_str = NOT_MARKED_LABEL.to_string();
    let mut company_str = NOT_MARKED_LABEL.to_string();

    let path_w = to_wide_z(driver_path);
    let mut handle = 0u32;
    let sz = GetFileVersionInfoSizeW(path_w.as_ptr(), &mut handle);
    if sz == 0 {
        return (version_str, company_str);
    }
    let mut block = vec![0u8; sz as usize];
    if GetFileVersionInfoW(path_w.as_ptr(), handle, sz, block.as_mut_ptr()) == FALSE {
        return (version_str, company_str);
    }

    // VS_FIXEDFILEINFO at "\\"
    let root_w = to_wide_z("\\");
    let mut fixed_ptr: *mut u8 = null_mut();
    let mut fixed_len = 0u32;
    if VerQueryValueW(
        block.as_ptr(),
        root_w.as_ptr(),
        &mut fixed_ptr,
        &mut fixed_len,
    ) != FALSE
        && !fixed_ptr.is_null()
        && fixed_len as usize >= 16
    {
        // VS_FIXEDFILEINFO: dwFileVersionMS at +0x08, dwFileVersionLS at +0x0c.
        let ms = read_unaligned(fixed_ptr.add(8).cast::<u32>());
        let ls = read_unaligned(fixed_ptr.add(12).cast::<u32>());
        version_str = format!(
            "{}.{:02}.{:02}.{:02}",
            (ms >> 16) & 0xffff,
            ms & 0xffff,
            (ls >> 16) & 0xffff,
            ls & 0xffff
        );
    }

    // Translation + CompanyName
    let trans_w = to_wide_z("\\VarFileInfo\\Translation");
    let mut trans_ptr: *mut u8 = null_mut();
    let mut trans_len = 0u32;
    let (lang, cp) = if VerQueryValueW(
        block.as_ptr(),
        trans_w.as_ptr(),
        &mut trans_ptr,
        &mut trans_len,
    ) != FALSE
        && !trans_ptr.is_null()
        && trans_len as usize >= 4
    {
        (
            read_unaligned(trans_ptr.cast::<u16>()),
            read_unaligned(trans_ptr.add(2).cast::<u16>()),
        )
    } else {
        (0x0409u16, 0x04b0u16)
    };

    let company_key = to_wide_z(&format!(
        "\\StringFileInfo\\{lang:04X}{cp:04X}\\CompanyName"
    ));
    let mut comp_ptr: *mut u8 = null_mut();
    let mut comp_len = 0u32;
    if VerQueryValueW(
        block.as_ptr(),
        company_key.as_ptr(),
        &mut comp_ptr,
        &mut comp_len,
    ) != FALSE
        && !comp_ptr.is_null()
        && comp_len > 0
    {
        if let Ok(s) = read_terminated_text(comp_ptr as usize, true, (comp_len as usize).min(256)) {
            if !s.is_empty() {
                company_str = s;
            }
        }
    }

    (version_str, company_str)
}

unsafe fn query_driver_file_date(driver_path: &str) -> String {
    let path_w = to_wide_z(driver_path);
    // WIN32_FIND_DATAW is 592 bytes (0x250); ftLastWriteTime sits at offset +0x14 (20).
    let mut find_data = [0u8; 0x250];
    let hfind = FindFirstFileW(path_w.as_ptr(), find_data.as_mut_ptr());
    if hfind == INVALID_HANDLE_VALUE || hfind.is_null() {
        return NOT_MARKED_LABEL.to_string();
    }
    FindClose(hfind);

    let last_write = read_unaligned(find_data.as_ptr().add(20).cast::<FILETIME>());
    let mut local_ft = FILETIME::default();
    let mut st = SYSTEMTIME::default();
    if FileTimeToLocalFileTime(&last_write, &mut local_ft) == FALSE
        || FileTimeToSystemTime(&local_ft, &mut st) == FALSE
    {
        return NOT_MARKED_LABEL.to_string();
    }
    let mut date_buf = [0u16; 128];
    let written = GetDateFormatW(
        LOCALE_USER_DEFAULT,
        DATE_SHORTDATE,
        &st,
        null(),
        date_buf.as_mut_ptr(),
        date_buf.len() as i32,
    );
    if written <= 1 {
        return NOT_MARKED_LABEL.to_string();
    }
    let len = (written as usize).saturating_sub(1).min(date_buf.len());
    String::from_utf16_lossy(&date_buf[..len])
}

unsafe fn set_listview_subitem_text(hwnd: HWND, item_idx: i32, sub_item: i32, text: &str) {
    let mut text_w = to_wide_z(text);
    let mut lvi = LvItemW::zeroed();
    lvi.i_sub_item = sub_item;
    lvi.psz_text = text_w.as_mut_ptr();
    SendMessageW(
        hwnd,
        LVM_SETITEMTEXTW,
        item_idx as WPARAM,
        (&lvi as *const LvItemW) as LPARAM,
    );
}

unsafe fn check_reg_driver_key(driver_name: &str, sam: u32) -> bool {
    let sub = to_wide_z(&format!("Software\\ODBC\\ODBCINST.INI\\{driver_name}"));
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, sam, &mut hkey) == ERROR_SUCCESS {
        if !hkey.is_null() {
            RegCloseKey(hkey);
        }
        true
    } else {
        false
    }
}

unsafe fn compute_driver_arch_bits(driver_name: &str, installed_drivers: &[String]) -> u32 {
    let mut bits = 0u32;
    if installed_drivers
        .iter()
        .any(|d| d.eq_ignore_ascii_case(driver_name))
        || check_reg_driver_key(driver_name, KEY_READ_64)
    {
        bits |= 0x02; // 64-bit driver present
    }
    if check_reg_driver_key(driver_name, KEY_READ_WOW64_32) {
        bits |= 0x01; // 32-bit driver present
    }
    bits
}

fn dsn_platform_label(config_mode: u16, flags: u32) -> Option<&'static str> {
    if config_mode == ODBC_USER_DSN {
        Some(match flags & 0x03 {
            0 => "N/A",
            1 => "32-bit",
            2 => "64-bit",
            _ => "32/64-bit",
        })
    } else if config_mode == ODBC_SYSTEM_DSN {
        if (flags & 0x0c) == 0x0c && (flags & 0x02) != 0 {
            Some("64-bit")
        } else if (flags & 0x0c) == 0x08 && (flags & 0x01) != 0 {
            Some("32-bit")
        } else {
            Some("N/A")
        }
    } else {
        // Retail 0x1800100d2: ODBC_BOTH_DSN (internal mode 4) aborts insertion.
        None
    }
}

unsafe fn save_listview_selection(hwnd: HWND) -> (String, LPARAM) {
    let sel_idx = SendMessageW(hwnd, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED) as i32;
    if sel_idx < 0 {
        return (String::new(), 0);
    }
    let mut text_buf = [0u16; 128];
    let mut lvi = LvItemW::zeroed();
    lvi.i_sub_item = 0;
    lvi.psz_text = text_buf.as_mut_ptr();
    lvi.cch_text_max = text_buf.len() as i32;
    SendMessageW(
        hwnd,
        LVM_GETITEMTEXTW,
        sel_idx as WPARAM,
        (&mut lvi as *mut LvItemW) as LPARAM,
    );
    let end = text_buf
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(text_buf.len());
    let name = String::from_utf16_lossy(&text_buf[..end]);

    let mut lvi_param = LvItemW::zeroed();
    lvi_param.mask = LVIF_PARAM;
    lvi_param.i_item = sel_idx;
    lvi_param.i_sub_item = 0;
    SendMessageW(
        hwnd,
        LVM_GETITEMW,
        0,
        (&mut lvi_param as *mut LvItemW) as LPARAM,
    );
    (name, lvi_param.l_param)
}

unsafe fn restore_listview_selection(hwnd: HWND, prev_name: &str, prev_lparam: LPARAM) {
    let mut target_idx: i32 = 0;
    if !prev_name.is_empty() {
        let name_w = to_wide_z(prev_name);
        let lvfi = LvFindInfoW {
            flags: LVFI_STRING,
            _pad0: 0,
            psz: name_w.as_ptr(),
            l_param: 0,
            pt_x: 0,
            pt_y: 0,
            vk_direction: 0,
            _pad1: 0,
        };
        let found = SendMessageW(
            hwnd,
            LVM_FINDITEMW,
            usize::MAX,
            (&lvfi as *const LvFindInfoW) as LPARAM,
        ) as i32;
        if found != -1 {
            let mut query = LvItemW::zeroed();
            query.mask = LVIF_PARAM;
            query.i_item = found;
            query.i_sub_item = 0;
            let got = SendMessageW(
                hwnd,
                LVM_GETITEMW,
                0,
                (&mut query as *mut LvItemW) as LPARAM,
            );
            if got != 0 {
                if query.l_param == prev_lparam {
                    target_idx = found;
                } else {
                    let found2 = SendMessageW(
                        hwnd,
                        LVM_FINDITEMW,
                        found as WPARAM,
                        (&lvfi as *const LvFindInfoW) as LPARAM,
                    ) as i32;
                    target_idx = if found2 != -1 { found2 } else { 0 };
                }
            }
        }
    }

    let mut sel_lvi = LvItemW::zeroed();
    sel_lvi.mask = LVIF_STATE;
    sel_lvi.i_item = target_idx;
    sel_lvi.i_sub_item = 0;
    sel_lvi.state = LVIS_SELECTED;
    sel_lvi.state_mask = LVIS_SELECTED;
    SendMessageW(
        hwnd,
        LVM_SETITEMW,
        0,
        (&sel_lvi as *const LvItemW) as LPARAM,
    );
}

// ---------------------------------------------------------------------------
// Exported retail odbccp32.dll routines
// ---------------------------------------------------------------------------

/// Retail `odbccp32.dll` `#112` (`SelectTransDlg`, RVA `0xa880`).
pub unsafe extern "win64" fn SelectTransDlg(
    hdlg: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if hdlg.is_null() || IsWindow(hdlg) == FALSE {
        return 0;
    }

    let stored_ptr = GetWindowLongPtrW(hdlg, GWLP_USERDATA) as *const SelectTransParams;

    match msg {
        WM_INITDIALOG => {
            SetWindowLongPtrW(hdlg, GWLP_USERDATA, lparam);
            center_window_on_parent_or_screen(hdlg);

            let list_hwnd = GetDlgItem(hdlg, IDC_TRANS_LIST as i32);
            if !list_hwnd.is_null() && IsWindow(list_hwnd) != FALSE {
                let translators = snapshot_ini_section_keys("ODBCINST.INI", "ODBC Translators");
                for name in &translators {
                    let name_w = to_wide_z(name);
                    SendMessageW(list_hwnd, LB_ADDSTRING, 0, name_w.as_ptr() as LPARAM);
                }

                let no_trans_w = to_wide_z(NO_TRANSLATOR_LABEL);
                SendMessageW(list_hwnd, LB_INSERTSTRING, 0, no_trans_w.as_ptr() as LPARAM);

                let sel_idx =
                    if let Some(params) = read_trans_params(lparam as *const SelectTransParams) {
                        if !params.lpsz_name.is_null() {
                            match read_terminated_text(
                                params.lpsz_name as usize,
                                true,
                                MAX_TRANS_NAME_CHARS + 1,
                            ) {
                                Ok(initial) if !initial.is_empty() => {
                                    find_exact_listbox_index(list_hwnd, &initial)
                                }
                                _ => 0,
                            }
                        } else {
                            0
                        }
                    } else {
                        0
                    };

                SendMessageW(list_hwnd, LB_SETCURSEL, sel_idx as WPARAM, 0);
                SetFocus(list_hwnd);
            }
            0
        }

        WM_COMMAND => {
            let ctrl_id = (wparam & 0xffff) as u16;
            let notify_code = ((wparam >> 16) & 0xffff) as u16;

            match ctrl_id {
                IDOK => {
                    let list_hwnd = GetDlgItem(hdlg, IDC_TRANS_LIST as i32);
                    if list_hwnd.is_null() || IsWindow(list_hwnd) == FALSE {
                        return 1;
                    }
                    let cur = SendMessageW(list_hwnd, LB_GETCURSEL, 0, 0) as i32;
                    if cur < 0 {
                        return 1;
                    }
                    let text_len = SendMessageW(list_hwnd, LB_GETTEXTLEN, cur as WPARAM, 0);
                    if text_len < 0 || text_len as usize > MAX_TRANS_NAME_CHARS {
                        return 1;
                    }
                    let mut text_buf = vec![0u16; text_len as usize + 1];
                    let got = SendMessageW(
                        list_hwnd,
                        LB_GETTEXT,
                        cur as WPARAM,
                        text_buf.as_mut_ptr() as LPARAM,
                    );
                    if got < 0 {
                        return 1;
                    }
                    let end = text_buf
                        .iter()
                        .position(|&u| u == 0)
                        .unwrap_or(text_buf.len());
                    let selected = String::from_utf16_lossy(&text_buf[..end]);

                    let Some(params) = read_trans_params(stored_ptr) else {
                        return 1;
                    };

                    if selected.eq_ignore_ascii_case(NO_TRANSLATOR_LABEL) {
                        if !params.pcb_path_out.is_null()
                            && writable(params.pcb_path_out, size_of::<u16>())
                        {
                            write_unaligned(params.pcb_path_out, 0u16);
                        }
                        if !params.pcb_name_out.is_null()
                            && writable(params.pcb_name_out, size_of::<u16>())
                        {
                            write_unaligned(params.pcb_name_out, 0u16);
                        }
                        EndDialog(hdlg, IDOK as isize);
                        return 1;
                    }

                    if select_trans_ok_with_driver(hdlg, &selected, stored_ptr, &params) {
                        EndDialog(hdlg, IDOK as isize);
                    }
                    1
                }

                IDCANCEL => {
                    {
                        let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
                        st.push_error(ODBC_ERROR_USER_CANCELED, "User canceled");
                    }
                    EndDialog(hdlg, IDCANCEL as isize);
                    1
                }

                IDHELP_ODBC => 1,

                IDC_TRANS_LIST => {
                    if notify_code == LBN_DBLCLK {
                        PostMessageA(hdlg, WM_COMMAND, IDOK as WPARAM, 0);
                        1
                    } else {
                        0
                    }
                }

                _ => 0,
            }
        }

        _ => 0,
    }
}

/// Retail `odbccp32.dll` `#231` (`SQLLoadDriverListBox`, RVA `0x129d0`).
pub unsafe extern "win64" fn SQLLoadDriverListBox(hwnd: HWND) {
    if hwnd.is_null() || IsWindow(hwnd) == FALSE {
        return;
    }

    // Configure ListView report/selection/sort style (retail 0x180012bef..0x180012c11).
    let cur_style = GetWindowLongPtrW(hwnd, GWL_STYLE) as usize;
    let new_style = (cur_style & !LVS_TYPEMASK) | DRIVER_LV_STYLE_BITS;
    SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);

    // Insert 5 driver report columns (retail 0x180012c5f..0x180012ce9).
    for (col_idx, &title) in DRIVER_COLUMNS.iter().enumerate() {
        let mut title_w = to_wide_z(title);
        let mut lvc = LvColumnW::zeroed();
        lvc.mask = LVCF_ALL_DRIVER;
        lvc.cx = 100;
        lvc.psz_text = title_w.as_mut_ptr();
        lvc.i_sub_item = col_idx as i32;
        let rc = SendMessageW(
            hwnd,
            LVM_INSERTCOLUMNW,
            col_idx,
            (&lvc as *const LvColumnW) as LPARAM,
        ) as i32;
        if rc == -1 {
            return;
        }
    }

    // Snapshot driver names + DLL paths with lock released before Win32 / VFS calls.
    let drivers: Vec<(String, Option<String>)> = {
        let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = Vec::new();
        if let Some(inst) = st.ini.get("ODBCINST.INI") {
            if let Some((_, drv_map)) = inst
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("ODBC Drivers"))
            {
                for drv_name in drv_map.keys() {
                    let drv_path = inst
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(drv_name))
                        .and_then(|(_, sec)| {
                            sec.iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case("Driver"))
                                .map(|(_, v)| v.clone())
                        })
                        .filter(|p| !p.is_empty());
                    rows.push((drv_name.clone(), drv_path));
                }
            }
        }
        rows
    };

    for (row_idx, (drv_name, drv_path)) in drivers.iter().enumerate() {
        if IsWindow(hwnd) == FALSE {
            return;
        }
        let mut drv_w = to_wide_z(drv_name);
        let mut lvi = LvItemW::zeroed();
        lvi.mask = LVIF_TEXT;
        lvi.i_item = row_idx as i32;
        lvi.i_sub_item = 0;
        lvi.psz_text = drv_w.as_mut_ptr();
        let inserted =
            SendMessageW(hwnd, LVM_INSERTITEMW, 0, (&lvi as *const LvItemW) as LPARAM) as i32;
        if inserted != -1 {
            if let Some(path) = drv_path {
                let (ver, company) = query_driver_version_and_company(path);
                let file_upper = file_basename_upper(path);
                let date_str = query_driver_file_date(path);
                set_listview_subitem_text(hwnd, inserted, 1, &ver);
                set_listview_subitem_text(hwnd, inserted, 2, &company);
                set_listview_subitem_text(hwnd, inserted, 3, &file_upper);
                set_listview_subitem_text(hwnd, inserted, 4, &date_str);
            }
        }
    }

    if IsWindow(hwnd) == FALSE {
        return;
    }

    // Autosize all 5 columns (retail 0x180013584).
    for col in 0..DRIVER_COLUMNS.len() {
        SendMessageW(hwnd, LVM_SETCOLUMNWIDTH, col, LVSCW_AUTOSIZE_USEHEADER);
    }

    // Update enable state (retail 0x180012b34..0x180012b73).
    let count = SendMessageW(hwnd, LVM_GETITEMCOUNT, 0, 0) as i32;
    EnableWindow(hwnd, if count != 0 { TRUE } else { FALSE });
    EnableWindow(hwnd, TRUE);
}

/// Retail `odbccp32.dll` `#232` (`SQLLoadDataSourcesListBox`, RVA `0xa150`).
pub unsafe extern "win64" fn SQLLoadDataSourcesListBox(hwnd: HWND) {
    if hwnd.is_null() || IsWindow(hwnd) == FALSE {
        return;
    }

    let (prev_sel_name, prev_sel_lparam) = save_listview_selection(hwnd);
    SendMessageW(hwnd, LVM_DELETEALLITEMS, 0, 0);

    // Snapshot DSN list, optional Default DSN, installed drivers, and config mode.
    let (config_mode, dsns, default_dsn, installed_drivers) = {
        let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
        let mode = st.config_mode;
        let mut dsn_rows = Vec::new();
        if let Some(odbc) = st.ini.get("ODBC.INI") {
            if let Some((_, ds_sec)) = odbc
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("ODBC Data Sources"))
            {
                for (dsn, drv) in ds_sec {
                    dsn_rows.push((dsn.clone(), drv.clone()));
                }
            }
        }

        // Check optional [Default] DSN matching retail 0x18000a527..0x18000a6ea.
        let mut default_entry: Option<String> = None;
        if let (Some(inst), Some(odbc)) = (st.ini.get("ODBCINST.INI"), st.ini.get("ODBC.INI")) {
            let inst_default_drv = inst
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("Default"))
                .and_then(|(_, s)| {
                    s.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("Driver"))
                        .map(|(_, v)| v.clone())
                })
                .filter(|v| !v.is_empty());
            if let Some(drv_name) = inst_default_drv {
                let inst_dll = inst
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&drv_name))
                    .and_then(|(_, s)| {
                        s.iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("Driver"))
                            .map(|(_, v)| v.clone())
                    });
                let odbc_dll = odbc
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("Default"))
                    .and_then(|(_, s)| {
                        s.iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("Driver"))
                            .map(|(_, v)| v.clone())
                    });
                if let (Some(a), Some(b)) = (inst_dll, odbc_dll) {
                    if !a.is_empty()
                        && !b.is_empty()
                        && file_basename_upper(&a) == file_basename_upper(&b)
                    {
                        default_entry = Some(drv_name);
                    }
                }
            }
        }

        let mut drivers = Vec::new();
        if let Some(inst) = st.ini.get("ODBCINST.INI") {
            if let Some((_, drv_map)) = inst
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("ODBC Drivers"))
            {
                for (k, v) in drv_map {
                    if v.eq_ignore_ascii_case("Installed") {
                        drivers.push(k.clone());
                    }
                }
            }
        }
        (mode, dsn_rows, default_entry, drivers)
    };

    let base_flags: u32 = if config_mode == ODBC_USER_DSN {
        0x04
    } else {
        0x0c
    };

    let mut row_idx: i32 = 0;
    let mut has_any = false;

    for (dsn_name, drv_name) in &dsns {
        if IsWindow(hwnd) == FALSE {
            return;
        }
        if dsn_name.encode_utf16().count() > MAX_DSN_NAME_CHARS || drv_name.is_empty() {
            continue;
        }
        let flags = base_flags | compute_driver_arch_bits(drv_name, &installed_drivers);
        let Some(platform) = dsn_platform_label(config_mode, flags) else {
            return;
        };

        let mut dsn_w = to_wide_z(dsn_name);
        let mut lvi = LvItemW::zeroed();
        lvi.mask = LVIF_DSN_INSERT;
        lvi.i_item = row_idx;
        lvi.i_sub_item = 0;
        lvi.state = 0;
        lvi.state_mask = LVIS_FOCUSED | LVIS_SELECTED;
        lvi.psz_text = dsn_w.as_mut_ptr();
        lvi.l_param = flags as LPARAM;

        let inserted =
            SendMessageW(hwnd, LVM_INSERTITEMW, 0, (&lvi as *const LvItemW) as LPARAM) as i32;
        if inserted == -1 {
            return;
        }
        set_listview_subitem_text(hwnd, inserted, 1, platform);
        set_listview_subitem_text(hwnd, inserted, 2, drv_name);
        has_any = true;
        row_idx += 1;
    }

    if let Some(default_drv) = default_dsn {
        if IsWindow(hwnd) == FALSE {
            return;
        }
        let flags = base_flags | compute_driver_arch_bits(&default_drv, &installed_drivers);
        let Some(platform) = dsn_platform_label(config_mode, flags) else {
            return;
        };
        let mut dsn_w = to_wide_z("Default");
        let mut lvi = LvItemW::zeroed();
        lvi.mask = LVIF_DSN_INSERT;
        lvi.i_item = row_idx;
        lvi.i_sub_item = 0;
        lvi.state = 0;
        lvi.state_mask = LVIS_FOCUSED | LVIS_SELECTED;
        lvi.psz_text = dsn_w.as_mut_ptr();
        lvi.l_param = flags as LPARAM;
        let inserted =
            SendMessageW(hwnd, LVM_INSERTITEMW, 0, (&lvi as *const LvItemW) as LPARAM) as i32;
        if inserted == -1 {
            return;
        }
        set_listview_subitem_text(hwnd, inserted, 1, platform);
        set_listview_subitem_text(hwnd, inserted, 2, &default_drv);
        has_any = true;
    }

    if IsWindow(hwnd) == FALSE {
        return;
    }
    restore_listview_selection(hwnd, &prev_sel_name, prev_sel_lparam);
    EnableWindow(hwnd, if has_any { TRUE } else { FALSE });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};

    use super::super::{
        OdbcConfigState, SQLInstallerErrorW, SQLRemoveDSNFromIniW, SQLSetConfigMode,
        SQLWriteDSNToIniW, SQLWritePrivateProfileStringW, BUILTIN_SQLITE_DRIVER, ODBC_BOTH_DSN,
        SQL_SUCCESS_WITH_INFO,
    };
    use crate::user32::class::{RegisterClassW, UnregisterClassW, WNDCLASS};
    use crate::user32::defproc::DefWindowProcW;
    use crate::user32::dialog::CreateDialogIndirectParamW;
    use crate::user32::input::GetFocus;
    use crate::user32::message::{PeekMessageA, PM_REMOVE};
    use crate::user32::window::{CreateWindowExW, DestroyWindow, IsWindowEnabled, IsWindowVisible};
    use crate::user32::{register_typed_host_wndproc, ws, MSG};

    struct RestoreOdbcState(OdbcConfigState);
    impl Drop for RestoreOdbcState {
        fn drop(&mut self) {
            let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::swap(&mut *st, &mut self.0);
        }
    }

    fn reset_odbc_state() -> RestoreOdbcState {
        let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
        RestoreOdbcState(std::mem::replace(&mut *st, OdbcConfigState::new()))
    }

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_wide_z(buf: &mut Vec<u8>, s: &str) {
        for u in s.encode_utf16() {
            push_u16(buf, u);
        }
        push_u16(buf, 0);
    }

    fn align4(buf: &mut Vec<u8>) {
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
    }

    fn build_select_trans_template() -> Vec<u8> {
        const LBS_NOTIFY: u32 = 0x0001;
        const LBS_HASSTRINGS: u32 = 0x0040;
        let mut b = Vec::new();
        push_u32(&mut b, ws::POPUP | ws::VISIBLE | ws::CAPTION);
        push_u32(&mut b, 0);
        push_u16(&mut b, 1); // 1 child control (ListBox 0x463)
        push_u16(&mut b, 0);
        push_u16(&mut b, 0);
        push_u16(&mut b, 200);
        push_u16(&mut b, 120);
        push_u16(&mut b, 0); // menu
        push_u16(&mut b, 0); // class
        push_wide_z(&mut b, "Select Translator");

        align4(&mut b);
        push_u32(
            &mut b,
            ws::CHILD | ws::VISIBLE | LBS_NOTIFY | LBS_HASSTRINGS,
        );
        push_u32(&mut b, 0);
        push_u16(&mut b, 8);
        push_u16(&mut b, 8);
        push_u16(&mut b, 160);
        push_u16(&mut b, 80);
        push_u16(&mut b, IDC_TRANS_LIST);
        push_u16(&mut b, 0xffff);
        push_u16(&mut b, 0x0083); // ListBox
        push_wide_z(&mut b, "");
        push_u16(&mut b, 0);
        b
    }

    #[derive(Default)]
    struct MockListViewState {
        fail_col_insert: bool,
        columns: Vec<(i32, i32, String)>,
        col_widths: Vec<(usize, LPARAM)>,
        delete_all_count: usize,
        items: Vec<MockLvRow>,
        selected_idx: Option<usize>,
    }

    #[derive(Default, Clone)]
    struct MockLvRow {
        text: String,
        l_param: LPARAM,
        subitems: [String; 5],
    }

    fn mock_lv_state() -> &'static Mutex<MockListViewState> {
        static STATE: OnceLock<Mutex<MockListViewState>> = OnceLock::new();
        STATE.get_or_init(|| Mutex::new(MockListViewState::default()))
    }

    unsafe extern "win64" fn mock_listview_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            LVM_INSERTCOLUMNW => {
                let mut st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                if st.fail_col_insert {
                    return -1;
                }
                let lvc = read_unaligned(lparam as *const LvColumnW);
                let title = if lvc.psz_text.is_null() {
                    String::new()
                } else {
                    read_terminated_text(lvc.psz_text as usize, true, 256).unwrap_or_default()
                };
                let idx = st.columns.len() as LRESULT;
                st.columns.push((lvc.i_sub_item, lvc.cx, title));
                idx
            }
            LVM_SETCOLUMNWIDTH => {
                let mut st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                st.col_widths.push((wparam, lparam));
                1
            }
            LVM_DELETEALLITEMS => {
                let mut st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                st.delete_all_count += 1;
                st.items.clear();
                st.selected_idx = None;
                1
            }
            LVM_GETITEMCOUNT => {
                let st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                st.items.len() as LRESULT
            }
            LVM_INSERTITEMW => {
                let mut st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                let lvi = read_unaligned(lparam as *const LvItemW);
                let text = if lvi.psz_text.is_null() {
                    String::new()
                } else {
                    read_terminated_text(lvi.psz_text as usize, true, 256).unwrap_or_default()
                };
                let idx = st.items.len();
                let mut row = MockLvRow {
                    text: text.clone(),
                    l_param: if (lvi.mask & LVIF_PARAM) != 0 {
                        lvi.l_param
                    } else {
                        0
                    },
                    subitems: Default::default(),
                };
                row.subitems[0] = text;
                st.items.push(row);
                idx as LRESULT
            }
            LVM_SETITEMTEXTW => {
                let mut st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                let lvi = read_unaligned(lparam as *const LvItemW);
                let text = if lvi.psz_text.is_null() {
                    String::new()
                } else {
                    read_terminated_text(lvi.psz_text as usize, true, 256).unwrap_or_default()
                };
                if let Some(row) = st.items.get_mut(wparam) {
                    if (lvi.i_sub_item as usize) < row.subitems.len() {
                        row.subitems[lvi.i_sub_item as usize] = text;
                    }
                    1
                } else {
                    0
                }
            }
            LVM_GETNEXTITEM => {
                let st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                if lparam == LVNI_SELECTED {
                    st.selected_idx.map_or(-1, |i| i as LRESULT)
                } else {
                    -1
                }
            }
            LVM_GETITEMTEXTW => {
                let st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                let lvi = read_unaligned(lparam as *const LvItemW);
                let Some(row) = st.items.get(wparam) else {
                    return 0;
                };
                let s = row
                    .subitems
                    .get(lvi.i_sub_item as usize)
                    .map(String::as_str)
                    .unwrap_or("");
                write_wide_bounded_unaligned(lvi.psz_text, lvi.cch_text_max.max(0) as u16, s)
                    as LRESULT
            }
            LVM_GETITEMW => {
                let st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                let mut lvi = read_unaligned(lparam as *const LvItemW);
                let Some(row) = st.items.get(lvi.i_item as usize) else {
                    return 0;
                };
                if (lvi.mask & LVIF_PARAM) != 0 {
                    lvi.l_param = row.l_param;
                }
                write_unaligned(lparam as *mut LvItemW, lvi);
                1
            }
            LVM_FINDITEMW => {
                let st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                let lvfi = read_unaligned(lparam as *const LvFindInfoW);
                let needle = if lvfi.psz.is_null() {
                    String::new()
                } else {
                    read_terminated_text(lvfi.psz as usize, true, 256).unwrap_or_default()
                };
                let start = if wparam == usize::MAX {
                    0
                } else {
                    wparam.saturating_add(1)
                };
                for (i, row) in st.items.iter().enumerate().skip(start) {
                    if row.text.eq_ignore_ascii_case(&needle) {
                        return i as LRESULT;
                    }
                }
                -1
            }
            LVM_SETITEMW => {
                let mut st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                let lvi = read_unaligned(lparam as *const LvItemW);
                if (lvi.mask & LVIF_STATE) != 0
                    && (lvi.state_mask & LVIS_SELECTED) != 0
                    && (lvi.state & LVIS_SELECTED) != 0
                {
                    let idx = lvi.i_item as usize;
                    if idx < st.items.len() {
                        st.selected_idx = Some(idx);
                        return 1;
                    }
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    #[test]
    fn odbccp32_retail_export_and_ordinal_bindings() {
        for (slot, name, expected) in [
            (112u16, "SelectTransDlg", SelectTransDlg as *const ()),
            (
                231,
                "SQLLoadDriverListBox",
                SQLLoadDriverListBox as *const (),
            ),
            (
                232,
                "SQLLoadDataSourcesListBox",
                SQLLoadDataSourcesListBox as *const (),
            ),
        ] {
            let by_name = crate::lookup("odbccp32.dll", name).expect(name);
            assert_eq!(by_name, expected, "odbccp32.dll!{name} pointer mismatch");
            assert_eq!(
                crate::lookup_ordinal("odbccp32.dll", slot),
                Some(by_name),
                "odbccp32.dll #{slot} must bind {name}"
            );
            assert!(
                !crate::is_wine_stub(by_name),
                "odbccp32.dll!{name} must not be a wine stub"
            );
        }

        // Retail #30 SQLCreateDataSourceEx is an unconditional 3-byte `xor eax,eax; ret`
        // failure-only stub in retail x64 odbccp32.dll and remains withheld.
        let stub30 =
            crate::lookup("odbccp32.dll", "SQLCreateDataSourceEx").expect("SQLCreateDataSourceEx");
        assert_eq!(crate::lookup_ordinal("odbccp32.dll", 30), Some(stub30));
        assert!(crate::is_wine_stub(stub30));
    }

    #[test]
    fn select_trans_dlg_init_dblclk_no_translator_and_cancel() {
        let _restore = reset_odbc_state();
        std::thread::spawn(|| unsafe {
            assert_eq!(
                SQLWritePrivateProfileStringW(
                    to_wide_z("ODBC Translators").as_ptr(),
                    to_wide_z("GuestTransA").as_ptr(),
                    to_wide_z("Installed").as_ptr(),
                    to_wide_z("ODBCINST.INI").as_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                SQLWritePrivateProfileStringW(
                    to_wide_z("ODBC Translators").as_ptr(),
                    to_wide_z("GuestTransAB").as_ptr(),
                    to_wide_z("Installed").as_ptr(),
                    to_wide_z("ODBCINST.INI").as_ptr(),
                ),
                TRUE
            );

            // Invalid HWNDs safely return 0.
            assert_eq!(SelectTransDlg(null_mut(), WM_INITDIALOG, 0, 0), 0);
            assert_eq!(
                SelectTransDlg(0xdeadusize as HWND, WM_COMMAND, IDOK as WPARAM, 0),
                0
            );

            let dlg_proc = register_typed_host_wndproc(SelectTransDlg);
            let tmpl = build_select_trans_template();

            // Place SelectTransParams and out-lengths at unaligned odd offsets with sentinels.
            let mut name_buf = [0u16; 64];
            let init_w = to_wide_z("GuestTransA");
            name_buf[..init_w.len()].copy_from_slice(&init_w);
            let mut path_buf = [0u16; 64];
            let mut raw_lens = [0x5Au8; 16];
            let pcb_name = raw_lens.as_mut_ptr().add(1).cast::<u16>();
            let pcb_path = raw_lens.as_mut_ptr().add(5).cast::<u16>();
            let pv_opt = raw_lens.as_mut_ptr().add(9).cast::<u32>();
            write_unaligned(pcb_name, 0x1234u16);
            write_unaligned(pcb_path, 0x5678u16);
            write_unaligned(pv_opt, 0x99u32);

            let params = SelectTransParams {
                lpsz_name: name_buf.as_mut_ptr(),
                cb_name_max: name_buf.len() as u16,
                _pad0: [0; 3],
                pcb_name_out: pcb_name,
                lpsz_path: path_buf.as_mut_ptr(),
                cb_path_max: path_buf.len() as u16,
                _pad1: [0; 3],
                pcb_path_out: pcb_path,
                pv_option: pv_opt,
            };
            let mut raw_params = [0xA5u8; size_of::<SelectTransParams>() + 2];
            let unaligned_params = raw_params.as_mut_ptr().add(1).cast::<SelectTransParams>();
            write_unaligned(unaligned_params, params);

            let hdlg = CreateDialogIndirectParamW(
                null_mut(),
                tmpl.as_ptr(),
                null_mut(),
                dlg_proc,
                unaligned_params as LPARAM,
            );
            assert!(!hdlg.is_null());
            assert_eq!(
                GetWindowLongPtrW(hdlg, GWLP_USERDATA),
                unaligned_params as isize
            );

            let hlist = GetDlgItem(hdlg, IDC_TRANS_LIST as i32);
            assert!(!hlist.is_null());
            assert_eq!(GetFocus(), hlist);

            // Index 0 is "<No Translator>" and initial selection matches exact "GuestTransA".
            let mut item0 = [0u16; 64];
            assert!(SendMessageW(hlist, LB_GETTEXT, 0, item0.as_mut_ptr() as LPARAM) > 0);
            let s0 = read_terminated_text(item0.as_ptr() as usize, true, 64).unwrap();
            assert_eq!(s0, NO_TRANSLATOR_LABEL);

            let cur = SendMessageW(hlist, LB_GETCURSEL, 0, 0);
            assert!(cur > 0);
            let mut sel_text = [0u16; 64];
            assert!(
                SendMessageW(
                    hlist,
                    LB_GETTEXT,
                    cur as WPARAM,
                    sel_text.as_mut_ptr() as LPARAM
                ) > 0
            );
            assert_eq!(
                read_terminated_text(sel_text.as_ptr() as usize, true, 64).unwrap(),
                "GuestTransA"
            );

            // Unknown message & unknown command ID return 0; IDHELP returns 1.
            assert_eq!(SelectTransDlg(hdlg, 0x0400, 0, 0), 0);
            assert_eq!(SelectTransDlg(hdlg, WM_COMMAND, 9999, 0), 0);
            assert_eq!(
                SelectTransDlg(hdlg, WM_COMMAND, IDHELP_ODBC as WPARAM, 0),
                1
            );

            // Double-click on list control posts WM_COMMAND(IDOK).
            let dbl_wp = (IDC_TRANS_LIST as WPARAM) | ((LBN_DBLCLK as WPARAM) << 16);
            assert_eq!(SelectTransDlg(hdlg, WM_COMMAND, dbl_wp, hlist as LPARAM), 1);
            let mut msg = MSG::default();
            assert_eq!(
                PeekMessageA(&mut msg, hdlg, WM_COMMAND, WM_COMMAND, PM_REMOVE),
                TRUE
            );
            assert_eq!(msg.message, WM_COMMAND);
            assert_eq!(msg.wparam, IDOK as WPARAM);

            // Select "<No Translator>" and click OK -> zeros unaligned out-lengths and ends dialog.
            assert_eq!(SendMessageW(hlist, LB_SETCURSEL, 0, 0), 0);
            assert_eq!(IsWindowVisible(hdlg), TRUE);
            assert_eq!(SelectTransDlg(hdlg, WM_COMMAND, IDOK as WPARAM, 0), 1);
            assert_eq!(read_unaligned(pcb_name), 0u16);
            assert_eq!(read_unaligned(pcb_path), 0u16);
            assert_eq!(raw_lens[0], 0x5A);
            assert_eq!(raw_lens[3], 0x5A);
            assert_eq!(raw_lens[7], 0x5A);
            assert_eq!(raw_params[0], 0xA5);
            assert_eq!(*raw_params.last().unwrap(), 0xA5);
            assert_eq!(IsWindowVisible(hdlg), FALSE);
            DestroyWindow(hdlg);

            // IDCANCEL posts ODBC_ERROR_USER_CANCELED and ends dialog.
            let hdlg2 = CreateDialogIndirectParamW(
                null_mut(),
                tmpl.as_ptr(),
                null_mut(),
                dlg_proc,
                0x1234isize, // inaccessible lParam safely ignored
            );
            assert!(!hdlg2.is_null());
            assert_eq!(SelectTransDlg(hdlg2, WM_COMMAND, IDCANCEL as WPARAM, 0), 1);
            let mut err_code = 0u32;
            assert_eq!(
                SQLInstallerErrorW(1, &mut err_code, null_mut(), 0, null_mut()),
                SQL_SUCCESS_WITH_INFO
            );
            assert_eq!(err_code, ODBC_ERROR_USER_CANCELED);
            assert_eq!(IsWindowVisible(hdlg2), FALSE);
            DestroyWindow(hdlg2);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn load_driver_and_data_sources_listboxes() {
        let _restore = reset_odbc_state();
        std::thread::spawn(|| unsafe {
            let cls_name = to_wide_z("OdbcCp32RetailMockLv");
            let wndproc = register_typed_host_wndproc(mock_listview_wndproc);
            let wc = WNDCLASS {
                style: 0,
                wndproc,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls_name.as_ptr() as usize,
            };
            assert_ne!(RegisterClassW(&wc), 0);

            let hwnd = CreateWindowExW(
                0,
                cls_name.as_ptr(),
                to_wide_z("LV").as_ptr(),
                ws::POPUP | ws::VISIBLE,
                0,
                0,
                300,
                200,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());

            // Invalid HWND safety.
            SQLLoadDriverListBox(null_mut());
            SQLLoadDriverListBox(0xbeefusize as HWND);
            SQLLoadDataSourcesListBox(null_mut());
            SQLLoadDataSourcesListBox(0xbeefusize as HWND);

            // Column insertion failure aborts cleanly before inserting items.
            {
                let mut st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                *st = MockListViewState::default();
                st.fail_col_insert = true;
            }
            SQLLoadDriverListBox(hwnd);
            {
                let st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                assert!(st.columns.is_empty());
                assert!(st.items.is_empty());
            }

            // Add second driver and load driver ListView.
            assert_eq!(
                SQLWritePrivateProfileStringW(
                    to_wide_z("ODBC Drivers").as_ptr(),
                    to_wide_z("Custom Guest Driver").as_ptr(),
                    to_wide_z("Installed").as_ptr(),
                    to_wide_z("ODBCINST.INI").as_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                SQLWritePrivateProfileStringW(
                    to_wide_z("Custom Guest Driver").as_ptr(),
                    to_wide_z("Driver").as_ptr(),
                    to_wide_z("C:\\Drivers\\customdrv.dll").as_ptr(),
                    to_wide_z("ODBCINST.INI").as_ptr(),
                ),
                TRUE
            );

            {
                let mut st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                *st = MockListViewState::default();
            }
            SQLLoadDriverListBox(hwnd);

            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as usize;
            assert_eq!(style & LVS_TYPEMASK, LVS_REPORT);
            assert_eq!(style & DRIVER_LV_STYLE_BITS, DRIVER_LV_STYLE_BITS);
            assert_eq!(IsWindowEnabled(hwnd), TRUE);

            {
                let st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                let titles: Vec<&str> = st.columns.iter().map(|c| c.2.as_str()).collect();
                assert_eq!(titles, DRIVER_COLUMNS);
                assert_eq!(st.col_widths.len(), 5);
                assert!(st
                    .col_widths
                    .iter()
                    .all(|&(_, w)| w == LVSCW_AUTOSIZE_USEHEADER));

                let sqlite = st
                    .items
                    .iter()
                    .find(|r| r.text == BUILTIN_SQLITE_DRIVER)
                    .expect("SQLite driver row");
                assert_eq!(sqlite.subitems[3], "WINSQLITE3.DLL");
                assert!(!sqlite.subitems[1].is_empty());

                let custom = st
                    .items
                    .iter()
                    .find(|r| r.text == "Custom Guest Driver")
                    .expect("Custom driver row");
                assert_eq!(custom.subitems[1], NOT_MARKED_LABEL);
                assert_eq!(custom.subitems[2], NOT_MARKED_LABEL);
                assert_eq!(custom.subitems[3], "CUSTOMDRV.DLL");
                assert_eq!(custom.subitems[4], NOT_MARKED_LABEL);
            }

            // Data sources ListView: User DSN, selection restoration, System DSN, Both DSN, Empty.
            assert_eq!(
                SQLWriteDSNToIniW(
                    to_wide_z("AlphaDsn").as_ptr(),
                    to_wide_z(BUILTIN_SQLITE_DRIVER).as_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                SQLWriteDSNToIniW(
                    to_wide_z("BetaDsn").as_ptr(),
                    to_wide_z("MissingDriver").as_ptr(),
                ),
                TRUE
            );
            // Overlong (>32 UTF-16 units) DSN name must be skipped by SQLLoadDataSourcesListBox.
            assert_eq!(
                SQLWritePrivateProfileStringW(
                    to_wide_z("ODBC Data Sources").as_ptr(),
                    to_wide_z("ThisDsnNameIsThirtyThreeCharsLong").as_ptr(),
                    to_wide_z(BUILTIN_SQLITE_DRIVER).as_ptr(),
                    to_wide_z("ODBC.INI").as_ptr(),
                ),
                TRUE
            );

            assert_eq!(SQLSetConfigMode(ODBC_USER_DSN), TRUE);
            {
                let mut st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                *st = MockListViewState::default();
            }
            SQLLoadDataSourcesListBox(hwnd);
            assert_eq!(IsWindowEnabled(hwnd), TRUE);
            {
                let mut st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(st.delete_all_count, 1);
                assert_eq!(st.items.len(), 2);
                assert_eq!(st.items[0].text, "AlphaDsn");
                assert_eq!(st.items[0].l_param, 0x06);
                assert_eq!(st.items[0].subitems[1], "64-bit");
                assert_eq!(st.items[0].subitems[2], BUILTIN_SQLITE_DRIVER);
                assert_eq!(st.items[1].text, "BetaDsn");
                assert_eq!(st.items[1].l_param, 0x04);
                assert_eq!(st.items[1].subitems[1], "N/A");
                assert_eq!(st.items[1].subitems[2], "MissingDriver");
                assert_eq!(st.selected_idx, Some(0));

                // Pre-select BetaDsn and verify reload preserves selection.
                st.selected_idx = Some(1);
            }
            SQLLoadDataSourcesListBox(hwnd);
            {
                let st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(st.selected_idx, Some(1));
            }

            // System DSN mode uses 0x0c base flags.
            assert_eq!(SQLSetConfigMode(ODBC_SYSTEM_DSN), TRUE);
            SQLLoadDataSourcesListBox(hwnd);
            {
                let st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(st.items.len(), 2);
                assert_eq!(st.items[0].l_param, 0x0e);
                assert_eq!(st.items[0].subitems[1], "64-bit");
                assert_eq!(st.items[1].l_param, 0x0c);
                assert_eq!(st.items[1].subitems[1], "N/A");
            }

            // ODBC_BOTH_DSN clears list and aborts insertion (matches retail 0x1800100d2).
            assert_eq!(SQLSetConfigMode(ODBC_BOTH_DSN), TRUE);
            SQLLoadDataSourcesListBox(hwnd);
            {
                let st = mock_lv_state().lock().unwrap_or_else(|e| e.into_inner());
                assert!(st.items.is_empty());
            }

            // Empty DSN list under ODBC_USER_DSN disables the ListView.
            assert_eq!(SQLRemoveDSNFromIniW(to_wide_z("AlphaDsn").as_ptr()), TRUE);
            assert_eq!(SQLRemoveDSNFromIniW(to_wide_z("BetaDsn").as_ptr()), TRUE);
            assert_eq!(
                SQLWritePrivateProfileStringW(
                    to_wide_z("ODBC Data Sources").as_ptr(),
                    to_wide_z("ThisDsnNameIsThirtyThreeCharsLong").as_ptr(),
                    null(),
                    to_wide_z("ODBC.INI").as_ptr(),
                ),
                TRUE
            );
            assert_eq!(SQLSetConfigMode(ODBC_USER_DSN), TRUE);
            SQLLoadDataSourcesListBox(hwnd);
            assert_eq!(IsWindowEnabled(hwnd), FALSE);

            DestroyWindow(hwnd);
            UnregisterClassW(cls_name.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }
}
