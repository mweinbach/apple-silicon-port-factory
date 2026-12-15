//! Additional verified named `user32.dll` exports (`user32::named_more`).
//!
//! Converts 13 remaining named `user32.dll` stub rows from `db/wine12_exports.tsv`
//! into native implementations with verified public Win64 ABIs:
//! - Frame drawing: `DrawFrame`
//! - Desktop & window station: `GetInputDesktop`, `LockWindowStation`,
//!   `UnlockWindowStation`
//! - Menu window procedure: `MenuWindowProcA`, `MenuWindowProcW`
//! - Display & window notifications: `SuppressWindowDisplayChange` (#2684),
//!   `IsWindowDisplayChangeSuppressed` (#2685),
//!   `RegisterForTooltipDismissNotification` (#2666),
//!   `RegisterCloakedNotification` (#2682)
//! - Cursor, thread setup & per-user settings: `SetCursorContents`,
//!   `ClientThreadSetup`, `UpdatePerUserSystemParameters`
//!
//! # Primary public ABI sources
//! - ReactOS (`win32ss/user/user32/windows/{paint,menu}.c`,
//!   `win32ss/user/user32/misc/{desktop,dllmain,logon}.c`,
//!   `win32ss/user/ntuser/{menu,winsta}.c`, `sdk/include/reactos/undocuser.h`).
//! - Microsoft Learn Win32 SDK (`RegisterForTooltipDismissNotification`,
//!   `RegisterCloakedNotification`, `WM_CLOAKED_STATE_CHANGED`, `MN_GETHMENU`).
//! - System Informer (`phnt/include/ntuser.h`) & DynamoRIO Dr. Memory
//!   (`drsyscall/table_windows_ntuser.c`).
//! - Wine 12 `dlls/user32/user32.spec` for fixed named ordinals.

use super::{
    cursor, defproc, e, guest, message, misc, set_error, window, wm, LPARAM, LRESULT, RECT, WPARAM,
};
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::misc::gdi32;
use crate::misc::win32u;
use crate::types::{err, BOOL, FALSE, HANDLE, HWND, LPCWSTR, TRUE};
use std::collections::{HashMap, HashSet};
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

const PATCOPY: u32 = 0x00F0_0021;
const PATINVERT: u32 = 0x005A_0049;

const MN_SETHMENU: u32 = 0x01E0;
const MN_GETHMENU: u32 = 0x01E1;
const MM_SETMENUHANDLE: u32 = wm::USER;
const MM_GETMENUHANDLE: u32 = wm::USER + 1;
const MA_NOACTIVATE: LRESULT = 3;
const COLOR_MENU: i32 = 4;
const IDC_ARROW: usize = 32512;
const ERROR_INVALID_MENU_HANDLE: u32 = 1401;

const WM_SETTINGCHANGE: u32 = 0x001A;
const HWND_BROADCAST: usize = 0xFFFF;

/// Window message delivered to windows registered via `RegisterCloakedNotification`.
pub const WM_CLOAKED_STATE_CHANGED: u32 = 0x0347;

// ReactOS `win32ss/user/user32/windows/paint.c` `CreateFrameBrushes` solid RGB
// COLORREF entries (`0x00BBGGRR`) plus an 8x8 monochrome checkerboard hatch.
const FRAME_BRUSH_COLORS: [u32; 12] = [
    0x0000_0000, // RGB(0, 0, 0)
    0x0080_0000, // RGB(0, 0, 128)
    0x006A_240A, // RGB(10, 36, 106)
    0x0080_8080, // RGB(128, 128, 128)
    0x00B5_B5B5, // RGB(181, 181, 181)
    0x00C8_D0D4, // RGB(212, 208, 200)
    0x00D8_E9EC, // RGB(236, 233, 216)
    0x00FF_FFFF, // RGB(255, 255, 255)
    0x00C5_6A31, // RGB(49, 106, 197)
    0x00A5_6E3A, // RGB(58, 110, 165)
    0x0040_4040, // RGB(64, 64, 64)
    0x00E1_FFFF, // RGB(255, 255, 225)
];

// Word-aligned 8x8 1bpp alternating checkerboard matching ReactOS `HatchBitmap[4]`
// (`0x5555AAAA` repeated four times in little-endian layout).
const HATCH_BITS: [u8; 16] = [
    0xAA, 0xAA, 0x55, 0x55, 0xAA, 0xAA, 0x55, 0x55, 0xAA, 0xAA, 0x55, 0x55, 0xAA, 0xAA, 0x55,
    0x55,
];

// ReactOS `MappingTable[33]` mapping `(type / 8).min(32)` -> `FrameBrushes[0..13]`.
const FRAME_MAPPING_TABLE: [u8; 33] = [
    5, 9, 2, 3, 5, 7, 0, 0, 0, 7, 5, 5, 3, 2, 7, 5, 3, 3, 0, 5, 7, 10, 5, 0, 11, 4, 1, 1, 3, 8,
    6, 12, 7,
];

static FRAME_BRUSHES: OnceLock<[usize; 13]> = OnceLock::new();
static MENU_WINDOWS: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
static CLOAKED_NOTIFY_WINDOWS: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();

unsafe fn frame_brushes() -> &'static [usize; 13] {
    FRAME_BRUSHES.get_or_init(|| {
        let mut brushes = [0usize; 13];
        for (i, &color) in FRAME_BRUSH_COLORS.iter().enumerate() {
            let hbr = gdi32::CreateSolidBrush(color);
            if hbr != 0 {
                gdi32::set_system_object(hbr, true);
            }
            brushes[i] = hbr;
        }
        let hbmp = gdi32::CreateBitmap(8, 8, 1, 1, HATCH_BITS.as_ptr());
        if hbmp != 0 {
            let hpat = gdi32::CreatePatternBrush(hbmp);
            let _ = gdi32::DeleteObject(hbmp);
            if hpat != 0 {
                gdi32::set_system_object(hpat, true);
                brushes[12] = hpat;
            }
        }
        brushes
    })
}

fn menu_windows() -> &'static Mutex<HashMap<usize, usize>> {
    MENU_WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cloaked_notify_windows() -> &'static Mutex<HashSet<usize>> {
    CLOAKED_NOTIFY_WINDOWS.get_or_init(|| Mutex::new(HashSet::new()))
}

// ===========================================================================
// Frame Drawing
// ===========================================================================

/// Draws a rectangular frame of stroke thickness `width` around `*rect` using
/// the brush and raster operation encoded in `frame_type` (ReactOS
/// `win32ss/user/user32/windows/paint.c` `DrawFrame`).
///
/// Bit 2 (`frame_type & 4`) selects `PATINVERT`; otherwise `PATCOPY` is used.
/// `(frame_type / 8).min(32)` selects the frame brush through the Win32/ReactOS
/// frame-color mapping table (including the 8x8 gray checkerboard hatch at
/// index 31). Does not disturb the brush currently selected in `hdc`.
pub unsafe extern "win64" fn DrawFrame(
    hdc: usize,
    rect: *const RECT,
    width: u32,
    frame_type: u32,
) -> BOOL {
    if hdc == 0 {
        set_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if rect.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(rect as usize, std::mem::size_of::<RECT>(), false) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let r = rect.read_unaligned();
    let total_w = r.right.saturating_sub(r.left);
    let total_h = r.bottom.saturating_sub(r.top);
    if total_w <= 0 || total_h <= 0 {
        return FALSE;
    }

    let rop = if (frame_type & 4) != 0 {
        PATINVERT
    } else {
        PATCOPY
    };
    let table_idx = ((frame_type / 8) as usize).min(FRAME_MAPPING_TABLE.len() - 1);
    let brush_idx = FRAME_MAPPING_TABLE[table_idx] as usize;
    let hbr = frame_brushes()[brush_idx];
    if hbr == 0 {
        return FALSE;
    }

    let stroke = (width as i64).min(i32::MAX as i64) as i32;
    if stroke == 0 {
        return gdi32::pat_blt_with_brush(hdc, hbr, r.left, r.top, 0, 0, rop);
    }

    // Partition into up to 4 non-overlapping edge strips (top, bottom, left,
    // right) so PATINVERT never double-XORs overlapping corners or thick frames.
    let h_top = stroke.min(total_h);
    let h_bot = stroke.min(total_h - h_top);
    let mid_h = total_h - h_top - h_bot;

    let mut ok = gdi32::pat_blt_with_brush(hdc, hbr, r.left, r.top, total_w, h_top, rop);
    if ok == FALSE {
        return FALSE;
    }
    if h_bot > 0 {
        ok &= gdi32::pat_blt_with_brush(hdc, hbr, r.left, r.bottom - h_bot, total_w, h_bot, rop);
    }
    if ok != FALSE && mid_h > 0 {
        let w_left = stroke.min(total_w);
        let w_right = stroke.min(total_w - w_left);
        ok &= gdi32::pat_blt_with_brush(hdc, hbr, r.left, r.top + h_top, w_left, mid_h, rop);
        if ok != FALSE && w_right > 0 {
            ok &= gdi32::pat_blt_with_brush(
                hdc,
                hbr,
                r.right - w_right,
                r.top + h_top,
                w_right,
                mid_h,
                rop,
            );
        }
    }
    ok
}

// ===========================================================================
// Desktop & Window Station
// ===========================================================================

/// Returns a handle to the desktop currently receiving user input on the
/// interactive window station (`ReactOS win32ss/user/user32/misc/desktop.c`,
/// `win32u::NtUserGetInputDesktop`).
pub unsafe extern "win64" fn GetInputDesktop() -> usize {
    win32u::NtUserGetInputDesktop()
}

/// Marks a valid guest `HWINSTA` window station locked (`WSS_LOCKED`, ReactOS
/// `win32ss/user/ntuser/winsta.c` `NtUserLockWindowStation`). Rejects null,
/// invalid, closed, and desktop handles with `ERROR_INVALID_HANDLE`.
pub unsafe extern "win64" fn LockWindowStation(hwinsta: usize) -> BOOL {
    misc::station::set_station_lock(hwinsta, true)
}

/// Clears the locked state (`WSS_LOCKED`) on a valid guest `HWINSTA` window
/// station (`ReactOS win32ss/user/ntuser/winsta.c` `NtUserUnlockWindowStation`).
/// Rejects null, invalid, closed, and desktop handles with `ERROR_INVALID_HANDLE`.
pub unsafe extern "win64" fn UnlockWindowStation(hwinsta: usize) -> BOOL {
    misc::station::set_station_lock(hwinsta, false)
}

// ===========================================================================
// Menu Window Procedures (MenuWindowProcA / MenuWindowProcW)
// ===========================================================================

unsafe fn menu_window_proc(
    hwnd: HWND,
    menu_or_extra: usize,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    ansi: bool,
) -> LRESULT {
    let h = hwnd as usize;
    if !window::exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }

    match msg {
        wm::NCCREATE => {
            let mut attached = 0usize;
            if lparam != 0
                && guest::valid(
                    lparam as usize,
                    std::mem::size_of::<window::CREATESTRUCT>(),
                    false,
                )
            {
                let cs = lparam as *const window::CREATESTRUCT;
                let param = std::ptr::addr_of!((*cs).create_params).read_unaligned();
                if param != 0 && misc::IsMenu(param) != FALSE {
                    attached = param;
                }
            }
            if attached == 0 && menu_or_extra != 0 && misc::IsMenu(menu_or_extra) != FALSE {
                attached = menu_or_extra;
            }
            if attached != 0 {
                let mut map = menu_windows().lock().unwrap_or_else(|e| e.into_inner());
                map.retain(|&id, _| window::exists(id));
                map.insert(h, attached);
            }
            if ansi {
                defproc::DefWindowProcA(hwnd, msg, wparam, lparam)
            } else {
                defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        wm::CREATE => 0,
        MN_SETHMENU | MM_SETMENUHANDLE => {
            let mut map = menu_windows().lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|&id, _| window::exists(id));
            if wparam == 0 {
                map.remove(&h);
                return 0;
            }
            if misc::IsMenu(wparam) == FALSE {
                set_error(ERROR_INVALID_MENU_HANDLE);
                return 0;
            }
            map.insert(h, wparam);
            0
        }
        MN_GETHMENU | MM_GETMENUHANDLE => {
            let stored = {
                let mut map = menu_windows().lock().unwrap_or_else(|e| e.into_inner());
                match map.get(&h).copied() {
                    Some(m) if misc::IsMenu(m) != FALSE => Some(m),
                    Some(_) => {
                        map.remove(&h);
                        None
                    }
                    None => None,
                }
            };
            if let Some(m) = stored {
                return m as LRESULT;
            }
            if menu_or_extra != 0 && misc::IsMenu(menu_or_extra) != FALSE {
                return menu_or_extra as LRESULT;
            }
            0
        }
        wm::MOUSEACTIVATE => MA_NOACTIVATE,
        wm::ERASEBKGND => {
            if wparam != 0 {
                let mut rc = RECT::default();
                if window::GetClientRect(hwnd, &mut rc) != FALSE {
                    let hbr = misc::GetSysColorBrush(COLOR_MENU);
                    if hbr != 0 {
                        let _ = misc::FillRect(wparam, &rc, hbr);
                    }
                }
            }
            1
        }
        wm::SETCURSOR => {
            let arrow = cursor::LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR);
            if arrow != 0 {
                let _ = cursor::SetCursor(arrow);
            }
            1
        }
        wm::NCHITTEST => {
            let x = (lparam as u32 & 0xFFFF) as i16 as i32;
            let y = ((lparam as u32 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            if window::GetWindowRect(hwnd, &mut rc) != FALSE && rc.contains(x, y) {
                defproc::HTCLIENT
            } else {
                defproc::HTNOWHERE
            }
        }
        wm::CHAR | wm::SYSCHAR => 0,
        wm::DESTROY | wm::NCDESTROY => {
            menu_windows()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&h);
            if ansi {
                defproc::DefWindowProcA(hwnd, msg, wparam, lparam)
            } else {
                defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        _ => {
            if ansi {
                defproc::DefWindowProcA(hwnd, msg, wparam, lparam)
            } else {
                defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
    }
}

/// ANSI menu window procedure (5-parameter Win32 ABI, ReactOS
/// `win32ss/user/user32/windows/menu.c` `MenuWindowProcA@20`).
pub unsafe extern "win64" fn MenuWindowProcA(
    hwnd: HWND,
    menu_or_extra: usize,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    menu_window_proc(hwnd, menu_or_extra, msg, wparam, lparam, true)
}

/// Unicode menu window procedure (5-parameter Win32 ABI, ReactOS
/// `win32ss/user/user32/windows/menu.c` `MenuWindowProcW@20`).
pub unsafe extern "win64" fn MenuWindowProcW(
    hwnd: HWND,
    menu_or_extra: usize,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    menu_window_proc(hwnd, menu_or_extra, msg, wparam, lparam, false)
}

// ===========================================================================
// Display & Window Notifications + Cursor Contents
// ===========================================================================

/// Suppresses or re-enables `WM_DISPLAYCHANGE` delivery on `hwnd`
/// (`phnt/include/ntuser.h`, Wine `user32.spec` #2684).
pub unsafe extern "win64" fn SuppressWindowDisplayChange(hwnd: HWND, suppress: BOOL) -> BOOL {
    win32u::NtUserSuppressWindowDisplayChange(hwnd, suppress)
}

/// Queries whether `WM_DISPLAYCHANGE` delivery is suppressed on `hwnd`
/// (`phnt/include/ntuser.h`, Wine `user32.spec` #2685).
pub unsafe extern "win64" fn IsWindowDisplayChangeSuppressed(hwnd: HWND) -> BOOL {
    win32u::NtUserIsWindowDisplayChangeSuppressed(hwnd)
}

/// Registers or unregisters `hwnd` for `WM_TOOLTIPDISMISS` (`0x0345`)
/// notifications (`TDF_REGISTER = 1`, `TDF_UNREGISTER = 2`, Microsoft Learn,
/// Wine `user32.spec` #2666).
pub unsafe extern "win64" fn RegisterForTooltipDismissNotification(
    hwnd: HWND,
    td_flags: u32,
) -> BOOL {
    win32u::NtUserRegisterForTooltipDismissNotification(hwnd, td_flags)
}

/// Registers (`register != FALSE`) or unregisters (`register == FALSE`) `hwnd`
/// for `WM_CLOAKED_STATE_CHANGED` (`0x0347`) notifications (Microsoft Learn
/// `RegisterCloakedNotification`, Wine `user32.spec` #2682).
///
/// Must be called from the thread that owns `hwnd`.
pub unsafe extern "win64" fn RegisterCloakedNotification(hwnd: HWND, register: BOOL) -> BOOL {
    let h = hwnd as usize;
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if w.tid != crate::teb::thread_id() {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let mut set = cloaked_notify_windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    set.retain(|&id| window::exists(id));
    if register != FALSE {
        set.insert(h);
    } else {
        set.remove(&h);
    }
    TRUE
}

/// Queries whether `hwnd` is currently registered via `RegisterCloakedNotification`.
pub(crate) fn is_cloaked_notification_registered(hwnd: usize) -> bool {
    if !window::exists(hwnd) {
        return false;
    }
    cloaked_notify_windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&hwnd)
}

/// Delivers `WM_CLOAKED_STATE_CHANGED` (`0x0347`) to `hwnd` if it is registered
/// via `RegisterCloakedNotification`. Returns `true` if a notification was sent.
pub(crate) unsafe fn notify_cloaked_state_changed(hwnd: usize, cloaked: bool) -> bool {
    if !is_cloaked_notification_registered(hwnd) {
        return false;
    }
    message::SendNotifyMessageW(hwnd as HWND, WM_CLOAKED_STATE_CHANGED, cloaked as usize, 0)
        != FALSE
}

/// Replaces the bitmap and hotspot contents of an existing mutable custom
/// cursor or icon handle in-place (`ReactOS win32ss/include/ntuser.h`,
/// Dr. Memory, `win32u::NtUserSetCursorContents`).
pub unsafe extern "win64" fn SetCursorContents(
    handle: HANDLE,
    icon_info: *const cursor::ICONINFO,
) -> BOOL {
    win32u::NtUserSetCursorContents(handle, icon_info)
}

// ===========================================================================
// Client Thread Setup & Per-User System Parameters
// ===========================================================================

/// Initializes per-thread USER32 client state (message queue and desktop
/// association) on the calling thread (`ReactOS win32ss/user/user32/misc/dllmain.c`).
pub unsafe extern "win64" fn ClientThreadSetup() -> BOOL {
    if message::IsGUIThread(TRUE) == FALSE {
        return FALSE;
    }
    (misc::GetThreadDesktop(0) != 0) as BOOL
}

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;

const SPI_SETBEEP: u32 = 0x0002;
const SPI_SETKEYBOARDSPEED: u32 = 0x000B;
const SPI_SETSCREENSAVETIMEOUT: u32 = 0x000F;
const SPI_SETSCREENSAVEACTIVE: u32 = 0x0011;
const SPI_SETKEYBOARDDELAY: u32 = 0x0017;
const SPI_SETDOUBLECLICKTIME: u32 = 0x0020;
const SPI_SETMOUSEBUTTONSWAP: u32 = 0x0021;
const SPI_SETDRAGFULLWINDOWS: u32 = 0x0025;
const SPI_SETWHEELSCROLLLINES: u32 = 0x0069;
const SPI_SETWHEELSCROLLCHARS: u32 = 0x006D;
const SPI_SETMOUSESPEED: u32 = 0x0071;
const SPI_SETFOREGROUNDLOCKTIMEOUT: u32 = 0x2001;
const SPI_SETFOREGROUNDFLASHCOUNT: u32 = 0x2005;
const SPI_SETCARETWIDTH: u32 = 0x2007;

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn open_hkcu_subkey(subkey: &str) -> Option<HANDLE> {
    let sub = wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) == err::ERROR_SUCCESS
        && !hkey.is_null()
    {
        Some(hkey)
    } else {
        None
    }
}

unsafe fn query_reg_string(hkey: HANDLE, value_name: &str) -> Option<String> {
    let name = wide_z(value_name);
    let mut ty = 0u32;
    let mut bytes = [0u8; 256];
    let mut len = bytes.len() as u32;
    if RegQueryValueExW(
        hkey,
        name.as_ptr(),
        null_mut(),
        &mut ty,
        bytes.as_mut_ptr(),
        &mut len,
    ) != err::ERROR_SUCCESS
        || ty != REG_SZ
        || len < 2
    {
        return None;
    }
    let units_len = (len as usize / 2).min(bytes.len() / 2);
    let mut units = Vec::with_capacity(units_len);
    for i in 0..units_len {
        units.push(u16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]));
    }
    let s = String::from_utf16_lossy(&units);
    Some(s.trim_end_matches('\0').trim().to_owned())
}

unsafe fn query_reg_u32(hkey: HANDLE, value_name: &str) -> Option<u32> {
    let name = wide_z(value_name);
    let mut ty = 0u32;
    let mut bytes = [0u8; 128];
    let mut len = bytes.len() as u32;
    if RegQueryValueExW(
        hkey,
        name.as_ptr(),
        null_mut(),
        &mut ty,
        bytes.as_mut_ptr(),
        &mut len,
    ) != err::ERROR_SUCCESS
    {
        return None;
    }
    match ty {
        REG_DWORD if len >= 4 => Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        REG_SZ if len >= 2 => {
            let units_len = (len as usize / 2).min(bytes.len() / 2);
            let mut units = Vec::with_capacity(units_len);
            for i in 0..units_len {
                units.push(u16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]));
            }
            let s = String::from_utf16_lossy(&units);
            s.trim_end_matches('\0').trim().parse::<u32>().ok()
        }
        _ => None,
    }
}

fn parse_rgb_triplet(s: &str) -> Option<u32> {
    let mut parts = s.split_whitespace();
    let r: u8 = parts.next()?.parse().ok()?;
    let g: u8 = parts.next()?.parse().ok()?;
    let b: u8 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

unsafe fn apply_per_user_registry_parameters() {
    if let Some(hkey) = open_hkcu_subkey("Control Panel\\Desktop") {
        if let Some(v) = query_reg_u32(hkey, "DragFullWindows") {
            let _ = misc::SystemParametersInfoW(SPI_SETDRAGFULLWINDOWS, (v != 0) as u32, null_mut(), 0);
        }
        if let Some(v) = query_reg_u32(hkey, "ScreenSaveTimeOut") {
            let _ = misc::SystemParametersInfoW(SPI_SETSCREENSAVETIMEOUT, v, null_mut(), 0);
        }
        if let Some(v) = query_reg_u32(hkey, "ScreenSaveActive") {
            let _ = misc::SystemParametersInfoW(SPI_SETSCREENSAVEACTIVE, (v != 0) as u32, null_mut(), 0);
        }
        if let Some(v) = query_reg_u32(hkey, "WheelScrollLines") {
            let _ = misc::SystemParametersInfoW(SPI_SETWHEELSCROLLLINES, v, null_mut(), 0);
        }
        if let Some(v) = query_reg_u32(hkey, "WheelScrollChars") {
            let _ = misc::SystemParametersInfoW(SPI_SETWHEELSCROLLCHARS, v, null_mut(), 0);
        }
        if let Some(v) = query_reg_u32(hkey, "CaretWidth") {
            if v >= 1 {
                let _ = misc::SystemParametersInfoW(SPI_SETCARETWIDTH, 0, v as usize as *mut u8, 0);
            }
        }
        if let Some(v) = query_reg_u32(hkey, "ForegroundLockTimeout") {
            let _ = misc::SystemParametersInfoW(
                SPI_SETFOREGROUNDLOCKTIMEOUT,
                0,
                v as usize as *mut u8,
                0,
            );
        }
        if let Some(v) = query_reg_u32(hkey, "ForegroundFlashCount") {
            let _ = misc::SystemParametersInfoW(
                SPI_SETFOREGROUNDFLASHCOUNT,
                0,
                v as usize as *mut u8,
                0,
            );
        }
        let _ = RegCloseKey(hkey);
    }

    if let Some(hkey) = open_hkcu_subkey("Control Panel\\Keyboard") {
        if let Some(v) = query_reg_u32(hkey, "KeyboardDelay") {
            let _ = misc::SystemParametersInfoW(SPI_SETKEYBOARDDELAY, v, null_mut(), 0);
        }
        if let Some(v) = query_reg_u32(hkey, "KeyboardSpeed") {
            let _ = misc::SystemParametersInfoW(SPI_SETKEYBOARDSPEED, v, null_mut(), 0);
        }
        let _ = RegCloseKey(hkey);
    }

    if let Some(hkey) = open_hkcu_subkey("Control Panel\\Mouse") {
        if let Some(v) = query_reg_u32(hkey, "DoubleClickSpeed") {
            let _ = misc::SystemParametersInfoW(SPI_SETDOUBLECLICKTIME, v, null_mut(), 0);
        }
        if let Some(v) = query_reg_u32(hkey, "SwapMouseButtons") {
            let _ = misc::SystemParametersInfoW(SPI_SETMOUSEBUTTONSWAP, (v != 0) as u32, null_mut(), 0);
        }
        if let Some(v) = query_reg_u32(hkey, "MouseSensitivity") {
            if (1..=20).contains(&v) {
                let _ = misc::SystemParametersInfoW(SPI_SETMOUSESPEED, 0, v as usize as *mut u8, 0);
            }
        }
        let _ = RegCloseKey(hkey);
    }

    if let Some(hkey) = open_hkcu_subkey("Control Panel\\Sound") {
        if let Some(s) = query_reg_string(hkey, "Beep") {
            let on = s.eq_ignore_ascii_case("yes") || s == "1";
            let off = s.eq_ignore_ascii_case("no") || s == "0";
            if on || off {
                let _ = misc::SystemParametersInfoW(SPI_SETBEEP, on as u32, null_mut(), 0);
            }
        }
        let _ = RegCloseKey(hkey);
    }

    if let Some(hkey) = open_hkcu_subkey("Control Panel\\Colors") {
        const COLOR_NAMES: [(&str, i32); 25] = [
            ("Scrollbar", 0),
            ("Background", 1),
            ("ActiveTitle", 2),
            ("InactiveTitle", 3),
            ("Menu", 4),
            ("Window", 5),
            ("WindowFrame", 6),
            ("MenuText", 7),
            ("WindowText", 8),
            ("TitleText", 9),
            ("ActiveBorder", 10),
            ("InactiveBorder", 11),
            ("AppWorkSpace", 12),
            ("Hilight", 13),
            ("HilightText", 14),
            ("ButtonFace", 15),
            ("ButtonShadow", 16),
            ("GrayText", 17),
            ("ButtonText", 18),
            ("InactiveTitleText", 19),
            ("ButtonHilight", 20),
            ("ButtonDkShadow", 21),
            ("ButtonLight", 22),
            ("InfoText", 23),
            ("InfoWindow", 24),
        ];
        let mut indices = Vec::new();
        let mut values = Vec::new();
        for &(name, idx) in &COLOR_NAMES {
            if let Some(raw) = query_reg_string(hkey, name) {
                if let Some(rgb) = parse_rgb_triplet(&raw) {
                    indices.push(idx);
                    values.push(rgb);
                }
            }
        }
        if !indices.is_empty() {
            let _ = misc::SetSysColors(indices.len() as i32, indices.as_ptr(), values.as_ptr());
        }
        let _ = RegCloseKey(hkey);
    }
}

/// Reloads per-user guest registry settings (`HKCU\Control Panel\{Desktop,
/// Keyboard,Mouse,Sound,Colors}`) into USER32 `SystemParametersInfo` / system
/// colors when `enable != FALSE` and broadcasts `WM_SETTINGCHANGE` to top-level
/// guest windows (`ReactOS sdk/include/reactos/undocuser.h`,
/// `win32ss/user/user32/misc/logon.c`, Dr. Memory).
pub unsafe extern "win64" fn UpdatePerUserSystemParameters(_reserved: u32, enable: BOOL) -> BOOL {
    let saved = crate::teb::last_error();
    if enable != FALSE {
        apply_per_user_registry_parameters();
        crate::misc::win32u::NtUserUpdatePerUserImmEnabling();
        // WM_SETTINGCHANGE carries a pointer and requires synchronous delivery.
        message::SendMessageTimeoutW(
            HWND_BROADCAST as HWND, WM_SETTINGCHANGE, 0, 0, 2 /* SMTO_ABORTIFHUNG */, 1000, null_mut(),
        );
    }
    set_error(saved);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::user32::{
        class, register_typed_host_wndproc, ws, MSG, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ptr::null;
    use std::sync::atomic::{AtomicU32, Ordering};

    const WS_OVERLAPPEDWINDOW: u32 =
        ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;
    const KEY_WRITE: u32 = 0x0002_0006;

    unsafe fn make_test_window(name: &str, wndproc: usize) -> HWND {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            WS_OVERLAPPEDWINDOW | ws::VISIBLE,
            20,
            30,
            200,
            140,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    #[test]
    fn draw_frame_paints_edges_patinvert_hatch_and_validates() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            let bmp = gdi32::CreateCompatibleBitmap(dc, 32, 32);
            let old_bmp = gdi32::SelectObject(dc, bmp);
            let sentinel = gdi32::CreateSolidBrush(0x0011_2233);
            let old_br = gdi32::SelectObject(dc, sentinel);

            // Clear surface to white.
            assert_eq!(gdi32::PatBlt(dc, 0, 0, 32, 32, 0x00FF_0062 /* WHITENESS */), TRUE);

            // Negative checks: invalid DC, null rect, empty rect.
            let rc = RECT::new(4, 4, 24, 24);
            assert_eq!(DrawFrame(0, &rc, 2, 0), FALSE);
            assert_eq!(DrawFrame(dc, null(), 2, 0), FALSE);
            let empty = RECT::new(10, 10, 10, 20);
            assert_eq!(DrawFrame(dc, &empty, 2, 0), FALSE);

            // Unaligned RECT input with type = 6 << 3 (MappingTable[6] = 0 -> black, PATCOPY).
            let mut raw = [0u8; 24];
            let unaligned_rc = raw.as_mut_ptr().add(1).cast::<RECT>();
            unaligned_rc.write_unaligned(rc);
            assert_eq!(DrawFrame(dc, unaligned_rc, 2, 6 << 3), TRUE);

            // Selected brush on DC must be untouched.
            assert_eq!(gdi32::GetCurrentObject(dc, 2 /* OBJ_BRUSH */), sentinel);

            // Border pixels (top, bottom, left, right) are black; interior stays white.
            assert_eq!(gdi32::GetPixel(dc, 4, 4), 0x0000_0000);
            assert_eq!(gdi32::GetPixel(dc, 23, 23), 0x0000_0000);
            assert_eq!(gdi32::GetPixel(dc, 5, 12), 0x0000_0000);
            assert_eq!(gdi32::GetPixel(dc, 22, 12), 0x0000_0000);
            assert_eq!(gdi32::GetPixel(dc, 12, 12), 0x00FF_FFFF);

            // PATINVERT (type = (5 << 3) | 4 -> white brush XORs black border to white,
            // and a second identical call restores it back to black).
            assert_eq!(DrawFrame(dc, &rc, 2, (5 << 3) | 4), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 4, 4), 0x00FF_FFFF);
            assert_eq!(DrawFrame(dc, &rc, 2, (5 << 3) | 4), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 4, 4), 0x0000_0000);

            // Checkerboard hatch brush (index 31 -> MappingTable[31] = 12).
            let hatch_rc = RECT::new(8, 8, 20, 20);
            assert_eq!(DrawFrame(dc, &hatch_rc, 2, 31 << 3), TRUE);
            let p0 = gdi32::GetPixel(dc, 8, 8);
            let p1 = gdi32::GetPixel(dc, 9, 8);
            assert_ne!(p0, p1);

            let _ = gdi32::SelectObject(dc, old_br);
            let _ = gdi32::DeleteObject(sentinel);
            let _ = gdi32::SelectObject(dc, old_bmp);
            let _ = gdi32::DeleteObject(bmp);
            let _ = gdi32::DeleteDC(dc);
        }
    }

    #[test]
    fn get_input_desktop_and_window_station_lock_unlock() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let desk = GetInputDesktop();
            assert_ne!(desk, 0);
            assert_eq!(desk, misc::GetThreadDesktop(0));

            // Negative checks for Lock/UnlockWindowStation: null, invalid, desktop handle.
            assert_eq!(LockWindowStation(0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(LockWindowStation(desk), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(UnlockWindowStation(desk), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            let winsta = misc::GetProcessWindowStation();
            assert_ne!(winsta, 0);
            assert_eq!(misc::SwitchDesktop(desk), TRUE);
            assert_eq!(LockWindowStation(winsta), TRUE);
            assert_eq!(misc::SwitchDesktop(desk), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(UnlockWindowStation(winsta), TRUE);
            assert_eq!(misc::SwitchDesktop(desk), TRUE);

            // Custom created window station lock state shares by station identity.
            let custom_name = wide_z("nm_lock_station");
            let custom = misc::CreateWindowStationW(custom_name.as_ptr(), 0, 0x000F_037F, null());
            assert_ne!(custom, 0);
            let dup = misc::OpenWindowStationW(custom_name.as_ptr(), FALSE, 0x000F_037F);
            assert_ne!(dup, 0);
            assert_eq!(LockWindowStation(custom), TRUE);
            assert_eq!(UnlockWindowStation(dup), TRUE);
            assert_eq!(misc::CloseWindowStation(dup), TRUE);
            assert_eq!(misc::CloseWindowStation(custom), TRUE);
            // Closed handle rejected.
            assert_eq!(LockWindowStation(custom), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn menu_window_proc_a_and_w_roundtrip() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = make_test_window("nm_menu_wnd", WNDPROC_HANDLE_DEF_WINDOW_W);
            assert!(!hwnd.is_null());

            // Invalid hwnd rejected.
            assert_eq!(MenuWindowProcW(null_mut(), 0, MN_GETHMENU, 0, 0), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            let menu = misc::CreatePopupMenu();
            assert_ne!(menu, 0);

            // MN_SETHMENU / MN_GETHMENU and MM_SETMENUHANDLE / MM_GETMENUHANDLE.
            assert_eq!(MenuWindowProcW(hwnd, 0, MN_GETHMENU, 0, 0), 0);
            assert_eq!(MenuWindowProcW(hwnd, menu, MN_GETHMENU, 0, 0), menu as LRESULT);
            assert_eq!(MenuWindowProcW(hwnd, 0, MN_SETHMENU, menu, 0), 0);
            assert_eq!(MenuWindowProcW(hwnd, 0, MN_GETHMENU, 0, 0), menu as LRESULT);
            assert_eq!(MenuWindowProcA(hwnd, 0, MM_GETMENUHANDLE, 0, 0), menu as LRESULT);

            // WM_MOUSEACTIVATE returns MA_NOACTIVATE (3); WM_ERASEBKGND paints COLOR_MENU.
            assert_eq!(MenuWindowProcW(hwnd, 0, wm::MOUSEACTIVATE, 0, 0), MA_NOACTIVATE);
            assert_eq!(MenuWindowProcA(hwnd, 0, wm::MOUSEACTIVATE, 0, 0), MA_NOACTIVATE);

            let dc = gdi32::CreateCompatibleDC(0);
            let bmp = gdi32::CreateCompatibleBitmap(dc, 64, 64);
            let old_bmp = gdi32::SelectObject(dc, bmp);
            assert_eq!(MenuWindowProcW(hwnd, 0, wm::ERASEBKGND, dc, 0), 1);
            assert_eq!(gdi32::GetPixel(dc, 2, 2), misc::GetSysColor(COLOR_MENU));
            let _ = gdi32::SelectObject(dc, old_bmp);
            let _ = gdi32::DeleteObject(bmp);
            let _ = gdi32::DeleteDC(dc);

            // ANSI vs Unicode default text handling.
            let title_a = b"AnsiMenu\0";
            assert_eq!(
                MenuWindowProcA(hwnd, 0, wm::SETTEXT, 0, title_a.as_ptr() as LPARAM),
                TRUE as LRESULT
            );
            let mut out_w = [0u16; 32];
            let got_w = MenuWindowProcW(
                hwnd,
                0,
                wm::GETTEXT,
                out_w.len(),
                out_w.as_mut_ptr() as LPARAM,
            );
            assert_eq!(got_w, 8);
            assert_eq!(String::from_utf16_lossy(&out_w[..8]), "AnsiMenu");

            // Detach via WM_DESTROY + cleanup.
            assert_eq!(MenuWindowProcW(hwnd, 0, wm::DESTROY, 0, 0), 0);
            assert_eq!(MenuWindowProcW(hwnd, 0, MN_GETHMENU, 0, 0), 0);
            assert_eq!(misc::DestroyMenu(menu), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }

    static DISP_COUNT: AtomicU32 = AtomicU32::new(0);
    static CLOAK_COUNT: AtomicU32 = AtomicU32::new(0);
    static SETTING_COUNT: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn notify_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        match msg {
            wm::DISPLAYCHANGE => {
                DISP_COUNT.fetch_add(1, Ordering::Relaxed);
                0
            }
            WM_CLOAKED_STATE_CHANGED => {
                CLOAK_COUNT.fetch_add(1 + (wp != 0) as u32, Ordering::Relaxed);
                0
            }
            WM_SETTINGCHANGE => {
                SETTING_COUNT.fetch_add(1, Ordering::Relaxed);
                0
            }
            _ => defproc::DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    #[test]
    fn display_suppression_tooltip_cloak_cursor_thread_and_per_user_params() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            DISP_COUNT.store(0, Ordering::Relaxed);
            CLOAK_COUNT.store(0, Ordering::Relaxed);
            SETTING_COUNT.store(0, Ordering::Relaxed);

            let proc_handle = register_typed_host_wndproc(notify_wndproc);
            let hwnd = make_test_window("nm_notify_wnd", proc_handle);
            assert!(!hwnd.is_null());

            // SuppressWindowDisplayChange / IsWindowDisplayChangeSuppressed
            assert_eq!(SuppressWindowDisplayChange(null_mut(), TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(IsWindowDisplayChangeSuppressed(hwnd), FALSE);
            assert_eq!(SuppressWindowDisplayChange(hwnd, TRUE), TRUE);
            assert_eq!(IsWindowDisplayChangeSuppressed(hwnd), TRUE);
            window::broadcast_display_change(32, 1280, 720);
            assert_eq!(DISP_COUNT.load(Ordering::Relaxed), 0);
            assert_eq!(SuppressWindowDisplayChange(hwnd, FALSE), TRUE);
            assert_eq!(IsWindowDisplayChangeSuppressed(hwnd), FALSE);
            window::broadcast_display_change(32, 1280, 720);
            assert_eq!(DISP_COUNT.load(Ordering::Relaxed), 1);

            // RegisterForTooltipDismissNotification
            assert_eq!(RegisterForTooltipDismissNotification(null_mut(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(RegisterForTooltipDismissNotification(hwnd, 9), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(RegisterForTooltipDismissNotification(hwnd, 0), FALSE);
            assert_eq!(RegisterForTooltipDismissNotification(hwnd, 1), TRUE);
            assert_eq!(RegisterForTooltipDismissNotification(hwnd, 2), TRUE);

            // RegisterCloakedNotification (owner thread succeeds; foreign thread denied)
            assert_eq!(RegisterCloakedNotification(null_mut(), TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            let hwnd_raw = hwnd as usize;
            let foreign_denied = std::thread::spawn(move || {
                let r = RegisterCloakedNotification(hwnd_raw as HWND, TRUE);
                r == FALSE && crate::teb::last_error() == err::ERROR_ACCESS_DENIED
            })
            .join()
            .unwrap();
            assert!(foreign_denied);
            assert!(!is_cloaked_notification_registered(hwnd as usize));
            assert_eq!(RegisterCloakedNotification(hwnd, TRUE), TRUE);
            assert!(is_cloaked_notification_registered(hwnd as usize));
            for _ in 0..2 {
                assert_eq!(crate::misc::dwmapi::DwmSetWindowAttribute(
                    hwnd, 13, (&1u32 as *const u32).cast(), 4
                ), 0);
            }
            assert_eq!(CLOAK_COUNT.load(Ordering::Relaxed), 2);
            assert_eq!(RegisterCloakedNotification(hwnd, FALSE), TRUE);
            assert!(!is_cloaked_notification_registered(hwnd as usize));

            // SetCursorContents on custom cursor
            let dc = gdi32::CreateCompatibleDC(0);
            let mask1 = gdi32::CreateBitmap(8, 8, 1, 1, null());
            let color1 = gdi32::CreateCompatibleBitmap(dc, 8, 8);
            let info1 = cursor::ICONINFO {
                f_icon: FALSE,
                x_hotspot: 1,
                y_hotspot: 2,
                hbm_mask: mask1,
                hbm_color: color1,
            };
            let hcur = cursor::CreateIconIndirect(&info1);
            assert_ne!(hcur, 0);
            let mask2 = gdi32::CreateBitmap(8, 8, 1, 1, null());
            let color2 = gdi32::CreateCompatibleBitmap(dc, 8, 8);
            let info2 = cursor::ICONINFO {
                f_icon: FALSE,
                x_hotspot: 5,
                y_hotspot: 6,
                hbm_mask: mask2,
                hbm_color: color2,
            };
            assert_eq!(SetCursorContents(null_mut(), &info2), FALSE);
            assert_eq!(SetCursorContents(hcur as HANDLE, null()), FALSE);
            assert_eq!(SetCursorContents(hcur as HANDLE, &info2), TRUE);
            let mut queried = cursor::ICONINFO {
                f_icon: 0,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask: 0,
                hbm_color: 0,
            };
            assert_eq!(cursor::GetIconInfo(hcur, &mut queried), TRUE);
            assert_eq!(queried.x_hotspot, 5);
            assert_eq!(queried.y_hotspot, 6);
            let _ = gdi32::DeleteObject(queried.hbm_mask);
            let _ = gdi32::DeleteObject(queried.hbm_color);
            let _ = cursor::DestroyIcon(hcur);
            let _ = gdi32::DeleteObject(mask1);
            let _ = gdi32::DeleteObject(color1);
            let _ = gdi32::DeleteObject(mask2);
            let _ = gdi32::DeleteObject(color2);
            let _ = gdi32::DeleteDC(dc);

            // ClientThreadSetup on fresh worker thread flips IsGUIThread(FALSE) -> TRUE.
            let worker_ok = std::thread::spawn(|| {
                let before = message::IsGUIThread(FALSE);
                let setup = ClientThreadSetup();
                let after = message::IsGUIThread(FALSE);
                let tid = crate::teb::thread_id();
                let posted = message::PostThreadMessageW(tid, wm::USER + 7, 11, 22);
                let mut msg = MSG::default();
                let got = message::PeekMessageW(&mut msg, null_mut(), 0, 0, 1 /* PM_REMOVE */);
                before == FALSE
                    && setup == TRUE
                    && after == TRUE
                    && posted == TRUE
                    && got == TRUE
                    && msg.message == wm::USER + 7
                    && msg.wparam == 11
                    && msg.lparam == 22
            })
            .join()
            .unwrap();
            assert!(worker_ok);

            // UpdatePerUserSystemParameters reads HKCU\Control Panel\Desktop + Colors
            // and broadcasts WM_SETTINGCHANGE.
            let mut prev_lines = 0u32;
            assert_eq!(
                misc::SystemParametersInfoW(
                    0x0068, /* SPI_GETWHEELSCROLLLINES */
                    0,
                    (&mut prev_lines as *mut u32).cast::<u8>(),
                    0
                ),
                TRUE
            );
            let sub_desk = wide_z("Control Panel\\Desktop");
            let val_name = wide_z("WheelScrollLines");
            let val_str = wide_z("7");
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    sub_desk.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE | KEY_READ,
                    null_mut(),
                    &mut hkey,
                    null_mut()
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    val_str.as_ptr().cast::<u8>(),
                    (val_str.len() * 2) as u32
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(UpdatePerUserSystemParameters(0, TRUE), TRUE);
            let mut new_lines = 0u32;
            assert_eq!(
                misc::SystemParametersInfoW(
                    0x0068,
                    0,
                    (&mut new_lines as *mut u32).cast::<u8>(),
                    0
                ),
                TRUE
            );
            assert_eq!(new_lines, 7);
            assert!(SETTING_COUNT.load(Ordering::Relaxed) >= 1);

            // Clean up registry value & restore previous SPI wheel lines.
            let _ = RegDeleteValueW(hkey, val_name.as_ptr());
            let _ = RegCloseKey(hkey);
            let _ = misc::SystemParametersInfoW(SPI_SETWHEELSCROLLLINES, prev_lines, null_mut(), 0);
            assert_eq!(UpdatePerUserSystemParameters(0, FALSE), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }
}
