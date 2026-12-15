//! user32 odds and ends: rectangles, system metrics, SystemParametersInfo,
//! window stations, device/hotkey registration, clipboard, dialogs,
//! DPI-awareness switches, MessageBox.

use super::*;
use crate::types::*;
use crate::va::win64_varargs_thunk;
use std::sync::atomic::{AtomicUsize, Ordering};

mod api_hook;
// @exports RegisterUserApiHook UnregisterUserApiHook
pub use api_hook::{RegisterUserApiHook, UnregisterUserApiHook};
pub(super) use api_hook::{call_proc as user_api_proc, scroll_draw_target};
pub(crate) use api_hook::{install_theme_hooks, theme_hooks_active};

mod session;
// @exports ExitWindowsEx LockWorkStation RegisterLogonProcess RegisterServicesProcess RegisterSystemThread
// @exports RegisterTasklist SetLogonNotifyWindow SetWindowStationUser UserSignalProc
pub use session::{
    ExitWindowsEx, LockWorkStation, RegisterLogonProcess, RegisterServicesProcess, RegisterSystemThread,
    RegisterTasklist, SetLogonNotifyWindow, SetWindowStationUser, UserSignalProc,
};

mod jobs;
// @exports UserHandleGrantAccess
pub use jobs::UserHandleGrantAccess;

mod legacy;
// @exports AlignRects CharNextExW CharPrevExW DisableProcessWindowsGhosting GetAppCompatFlags GetAppCompatFlags2
// @exports IsImmersiveProcess LoadLocalFonts LoadRemoteFonts MBToWCSEx SetDebugErrorLevel SetSysColorsTemp WCSToMBEx
pub use legacy::{
    AlignRects, CharNextExW, CharPrevExW, DisableProcessWindowsGhosting, GetAppCompatFlags,
    GetAppCompatFlags2, IsImmersiveProcess, LoadLocalFonts, LoadRemoteFonts, MBToWCSEx, SetDebugErrorLevel,
    SetSysColorsTemp, WCSToMBEx,
};
pub(crate) use legacy::{disable_process_windows_ghosting, is_process_windows_ghosting_disabled};

mod wallpaper;
// @exports SetDeskWallpaper
pub use wallpaper::SetDeskWallpaper;
pub(super) use wallpaper::paint as paint_wallpaper;

mod filter;
// @exports ChangeWindowMessageFilter ChangeWindowMessageFilterEx
pub use filter::{ChangeWindowMessageFilter, ChangeWindowMessageFilterEx};

mod power;
// @exports RegisterPowerSettingNotification UnregisterPowerSettingNotification
// @exports RegisterSuspendResumeNotification UnregisterSuspendResumeNotification
pub use power::{
    RegisterPowerSettingNotification, RegisterSuspendResumeNotification,
    UnregisterPowerSettingNotification, UnregisterSuspendResumeNotification,
};

mod winhelp;
// @exports WinHelpA WinHelpW
pub use winhelp::{WinHelpA, WinHelpW};

mod state;
// @exports DrawStateA DrawStateW GrayStringA GrayStringW
pub use state::{DrawStateA, DrawStateW, GrayStringA, GrayStringW};

mod caption;
// @exports DrawCaption DrawCaptionTempA DrawCaptionTempW
pub use caption::{DrawCaption, DrawCaptionTempA, DrawCaptionTempW};

mod edge;
// @exports DrawEdge
pub use edge::DrawEdge;
pub(crate) use edge::draw_edge;

// Wine 12.0-rc2 user32.spec. Legacy IME enablement is independent from
// composition open status and does not sever the window association.
pub unsafe extern "win64" fn SendIMEMessageExA(hwnd: HWND, param: LPARAM) -> LRESULT {
    crate::misc::imm32::send_ime_request(hwnd, param, false)
}

pub unsafe extern "win64" fn SendIMEMessageExW(hwnd: HWND, param: LPARAM) -> LRESULT {
    crate::misc::imm32::send_ime_request(hwnd, param, true)
}

pub unsafe extern "win64" fn WINNLSEnableIME(hwnd: HWND, enable: BOOL) -> BOOL {
    crate::misc::imm32::legacy_enabled(hwnd, Some(enable != FALSE))
}

pub unsafe extern "win64" fn WINNLSGetEnableStatus(hwnd: HWND) -> BOOL {
    crate::misc::imm32::legacy_enabled(hwnd, None)
}

// Wine 12 user32/misc.c (User32InitializeImmEntryTable). Resolve only
// the matching built-in procedure. A guest override is never converted
// into a native function pointer.
const IMM_INIT_MAGIC: u32 = 0x1965_0412;
static IME_ENTRY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub unsafe extern "win64" fn User32InitializeImmEntryTable(magic: u32) -> BOOL {
    if magic != IMM_INIT_MAGIC {
        return FALSE;
    }
    let expected = crate::misc::imm32::__wine_ime_wnd_proc as *const ();
    if crate::lookup("imm32.dll", "__wine_ime_wnd_proc") != Some(expected) {
        return FALSE;
    }
    IME_ENTRY.store(true, Ordering::Release);
    TRUE
}

pub(super) unsafe extern "win64" fn ime_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if IME_ENTRY.load(Ordering::Acquire) || User32InitializeImmEntryTable(IMM_INIT_MAGIC) != FALSE {
        crate::misc::imm32::__wine_ime_wnd_proc(hwnd, msg, wp, lp, FALSE)
    } else {
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }
}

pub unsafe extern "win64" fn UserClientDllInitialize(
    _instance: HINSTANCE,
    reason: u32,
    _reserved: LPVOID,
) -> BOOL {
    match reason {
        0 => IME_ENTRY.store(false, Ordering::Release),
        1 => {
            if class::find(&class::ClassName::Name("IME".to_owned())).is_none() {
                return FALSE;
            }
            return User32InitializeImmEntryTable(IMM_INIT_MAGIC);
        }
        3 => {
            forget_thread_hotkeys(crate::teb::thread_id());
            message::detach_current_queue();
        }
        _ => (),
    }
    TRUE
}

// Win32 keeps this legacy single-hotkey query at zero. Per-ID keyboard
// bindings are available through ImmGetHotKey.
pub unsafe extern "win64" fn WINNLSGetIMEHotkey(_hwnd: HWND) -> u32 {
    0
}

mod settings;
// @exports GetAutoRotationState GetDisplayAutoRotationPreferences SetDisplayAutoRotationPreferences
// @exports ShutdownBlockReasonCreate ShutdownBlockReasonDestroy ShutdownBlockReasonQuery
pub use settings::{
    GetAutoRotationState, GetDisplayAutoRotationPreferences, SetDisplayAutoRotationPreferences,
    ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy, ShutdownBlockReasonQuery,
};
pub(crate) use settings::{
    get_display_auto_rotation_preferences_by_process_id, set_auto_rotation,
};

pub(super) fn forget_window_settings(hwnd: usize) {
    super::dde::quality::forget(hwnd);
    filter::forget(hwnd);
    settings::forget(hwnd);
    super::input::touch::forget(hwnd);
}

// Wine 12.0-rc2 USER32.UserRealizePalette and GDI32.RealizePalette
// share the NT palette realization contract.
pub unsafe extern "win64" fn UserRealizePalette(hdc: usize) -> u32 {
    crate::misc::gdi32::RealizePalette(hdc)
}

mod layout;
// @exports GetProcessDefaultLayout SetProcessDefaultLayout
pub use layout::{GetProcessDefaultLayout, SetProcessDefaultLayout, nt_get_process_default_layout};
pub(crate) use layout::process_layout;

// ---------------------------------------------------------------------------
// Rectangles
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SetRect(r: *mut RECT, l: i32, t: i32, rt: i32, b: i32) -> BOOL {
    if r.is_null() {
        return FALSE;
    }
    r.write_unaligned(RECT { left: l, top: t, right: rt, bottom: b });
    TRUE
}

pub unsafe extern "win64" fn SetRectEmpty(r: *mut RECT) -> BOOL {
    SetRect(r, 0, 0, 0, 0)
}

pub unsafe extern "win64" fn IsRectEmpty(r: *const RECT) -> BOOL {
    if r.is_null() {
        return TRUE;
    }
    let r = r.read_unaligned();
    (r.right <= r.left || r.bottom <= r.top) as BOOL
}

pub unsafe extern "win64" fn CopyRect(d: *mut RECT, s: *const RECT) -> BOOL {
    if d.is_null() || s.is_null() {
        return FALSE;
    }
    d.write_unaligned(s.read_unaligned());
    TRUE
}

pub unsafe extern "win64" fn OffsetRect(r: *mut RECT, dx: i32, dy: i32) -> BOOL {
    if r.is_null() {
        return FALSE;
    }
    let rect = r.read_unaligned();
    r.write_unaligned(RECT::new(
        rect.left.wrapping_add(dx),
        rect.top.wrapping_add(dy),
        rect.right.wrapping_add(dx),
        rect.bottom.wrapping_add(dy),
    ));
    TRUE
}

pub unsafe extern "win64" fn InflateRect(r: *mut RECT, dx: i32, dy: i32) -> BOOL {
    if r.is_null() {
        return FALSE;
    }
    let v = r.read_unaligned();
    r.write_unaligned(RECT::new(
        v.left.wrapping_sub(dx),
        v.top.wrapping_sub(dy),
        v.right.wrapping_add(dx),
        v.bottom.wrapping_add(dy),
    ));
    TRUE
}

pub unsafe extern "win64" fn IntersectRect(d: *mut RECT, a: *const RECT, b: *const RECT) -> BOOL {
    if d.is_null() || a.is_null() || b.is_null() {
        return FALSE;
    }
    match a.read_unaligned().intersect(&b.read_unaligned()) {
        Some(r) => {
            d.write_unaligned(r);
            TRUE
        }
        None => {
            d.write_unaligned(RECT::default());
            FALSE
        }
    }
}

pub unsafe extern "win64" fn UnionRect(d: *mut RECT, a: *const RECT, b: *const RECT) -> BOOL {
    if d.is_null() || a.is_null() || b.is_null() {
        return FALSE;
    }
    let (a, b) = (a.read_unaligned(), b.read_unaligned());
    let ea = IsRectEmpty(&a) != 0;
    let eb = IsRectEmpty(&b) != 0;
    d.write_unaligned(match (ea, eb) {
        (true, true) => RECT::default(),
        (true, false) => b,
        (false, true) => a,
        (false, false) => RECT::new(a.left.min(b.left), a.top.min(b.top), a.right.max(b.right), a.bottom.max(b.bottom)),
    });
    (IsRectEmpty(d) == 0) as BOOL
}

// Adapted from Wine 12.0-rc2 dlls/user32/uitools.c (LGPL-2.1-or-later).
// Copyright 1997 Dimitrie O. Paun and Bertho A. Stultiens.
/// Return the bounding rectangle of the remaining area. A partial notch
/// does not shrink the bounds. The destination can alias either input.
pub unsafe extern "win64" fn SubtractRect(dst: *mut RECT, src: *const RECT, cut: *const RECT) -> BOOL {
    if dst.is_null() {
        return FALSE;
    }
    if IsRectEmpty(src) != FALSE {
        dst.write_unaligned(RECT::default());
        return FALSE;
    }
    let mut result = src.read_unaligned();
    let mut overlap = RECT::default();
    if IntersectRect(&mut overlap, &result, cut) != FALSE {
        if result == overlap {
            dst.write_unaligned(RECT::default());
            return FALSE;
        }
        if result.left == overlap.left && result.right == overlap.right {
            if overlap.top == result.top {
                result.top = overlap.bottom;
            } else if overlap.bottom == result.bottom {
                result.bottom = overlap.top;
            }
        } else if result.top == overlap.top && result.bottom == overlap.bottom {
            if overlap.left == result.left {
                result.left = overlap.right;
            } else if overlap.right == result.right {
                result.right = overlap.left;
            }
        }
    }
    dst.write_unaligned(result);
    TRUE
}

pub unsafe extern "win64" fn EqualRect(a: *const RECT, b: *const RECT) -> BOOL {
    if a.is_null() || b.is_null() {
        return FALSE;
    }
    (a.read_unaligned() == b.read_unaligned()) as BOOL
}

/// `POINT` passed by value in one register.
pub unsafe extern "win64" fn PtInRect(r: *const RECT, p: u64) -> BOOL {
    if r.is_null() {
        return FALSE;
    }
    r.read_unaligned().contains(p as u32 as i32, (p >> 32) as u32 as i32) as BOOL
}

/// Follow Wine 12.0-rc2 dlls/win32u/dce.c NtUserWindowFromDC (LGPL-2.1-or-later,
/// Alexandre Julliard and Alex Korobka). A stale DC may outlive its window.
pub unsafe extern "win64" fn WindowFromDC(hdc: usize) -> HWND {
    window::window_from_dc(hdc)
}

pub(crate) mod paint;
// @exports FillRect FrameRect InvertRect DrawFocusRect GetSysColor GetSysColorBrush SetSysColors
pub use self::paint::{DrawFocusRect, FillRect, FrameRect, GetSysColor, GetSysColorBrush, InvertRect, SetSysColors};

pub unsafe extern "win64" fn RegisterWindowMessageW(lp_string: LPCWSTR) -> u32 {
    if lp_string.is_null() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    crate::kernel32::process::GlobalAddAtomW(lp_string) as u32
}

pub unsafe extern "win64" fn RegisterWindowMessageA(lp_string: LPCSTR) -> u32 {
    if lp_string.is_null() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    crate::kernel32::process::GlobalAddAtomA(lp_string) as u32
}

pub unsafe extern "win64" fn SendInput(c_inputs: u32, p_inputs: *const u8, cb_size: i32) -> u32 {
    input::inject::send_input(c_inputs, p_inputs, cb_size)
}

pub unsafe extern "win64" fn keybd_event(vk: u8, scan: u8, flags: u32, extra: usize) {
    if !input::inject::keyboard(vk as u16, scan as u16, flags, 0, extra) {
        set_error(e::INVALID_PARAMETER);
    }
}

pub unsafe extern "win64" fn mouse_event(flags: u32, dx: u32, dy: u32, data: u32, extra: usize) {
    if !input::inject::mouse(dx as i32, dy as i32, data, flags, 0, extra) {
        set_error(e::INVALID_PARAMETER);
    }
}

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/user32/sysparams.c and dlls/win32u/sysparams.c,
// Copyright 1994 Alexandre Julliard, 2019 Zhiyi Zhang and 2021 Jacek Caban
// for CodeWeavers, LGPL-2.1-or-later. Settings belong to
// the guest desktop. No AppKit or system preferences are changed.
const SPI_SETDOUBLECLICKTIME: u32 = 32;
const SPI_SETMOUSEBUTTONSWAP: u32 = 33;
pub(super) const DOUBLE_CLICK_SIZE: u32 = 4;
static DOUBLE_CLICK_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(500);
static SWAPPED_BUTTONS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn double_click_time() -> u32 {
    DOUBLE_CLICK_MS.load(Ordering::Relaxed)
}

pub(super) fn swapped_buttons() -> bool {
    SWAPPED_BUTTONS.load(Ordering::Relaxed)
}

pub unsafe extern "win64" fn SetDoubleClickTime(ms: u32) -> BOOL {
    SystemParametersInfoW(SPI_SETDOUBLECLICKTIME, ms, std::ptr::null_mut(), 0)
}

pub unsafe extern "win64" fn SwapMouseButton(swap: BOOL) -> BOOL {
    SWAPPED_BUTTONS.swap(swap != FALSE, Ordering::Relaxed) as BOOL
}

/// Bounding rect of all monitors.
pub fn virtual_screen() -> RECT {
    let ms = crate::user32::monitor::guest_monitors(false);
    let mut r = ms[0].rect;
    for m in &ms[1..] {
        r = RECT::new(r.left.min(m.rect.left), r.top.min(m.rect.top), r.right.max(m.rect.right), r.bottom.max(m.rect.bottom));
    }
    r
}

/// Screen metrics come from the display cache (Win32 pixels); the fixed
/// ones are Windows 10 defaults at 96 DPI. Per Microsoft Learn, unknown
/// `SM_*` indices return 0 without setting last error.
pub unsafe extern "win64" fn GetSystemMetrics(index: i32) -> i32 {
    let p = super::monitor::primary_rect();
    let work = super::monitor::primary_work_area();
    let v = virtual_screen();
    let cap = window::nc_insets(ws::CAPTION, 0).1;
    let is_ios = cfg!(target_os = "ios");
    match index {
        0 => p.width(),                                                   // SM_CXSCREEN
        1 => p.height(),                                                  // SM_CYSCREEN
        2 | 3 => 17,                                                      // SM_CXVSCROLL, SM_CYHSCROLL
        4 => cap,                                                         // SM_CYCAPTION
        5 | 6 => 1,                                                       // SM_CXBORDER, SM_CYBORDER
        7 | 8 => 3,                                                       // SM_CXDLGFRAME / SM_CXFIXEDFRAME
        9 | 10 => 17,                                                     // SM_CYVTHUMB, SM_CXHTHUMB
        11 | 12 => 32,                                                    // SM_CXICON, SM_CYICON
        13 | 14 => 32,                                                    // SM_CXCURSOR, SM_CYCURSOR
        15 => 20,                                                         // SM_CYMENU
        16 => work.width(),                                               // SM_CXFULLSCREEN
        17 => work.height() - cap,                                        // SM_CYFULLSCREEN
        18 => 0,                                                          // SM_CYKANJIWINDOW
        19 => if is_ios { 0 } else { 1 },                                 // SM_MOUSEPRESENT
        20 | 21 => 17,                                                    // SM_CYVSCROLL, SM_CXHSCROLL
        22 => 0,                                                          // SM_DEBUG
        23 => swapped_buttons() as i32,                                   // SM_SWAPBUTTON
        24..=27 => 0,                                                     // reserved
        28 | 29 => 136,                                                   // SM_CXMIN, SM_CYMIN
        30 => 36,                                                         // SM_CXSIZE
        31 => cap,                                                        // SM_CYSIZE
        32 | 33 => 4,                                                     // SM_CXFRAME / SM_CXSIZEFRAME
        34 => 136,                                                        // SM_CXMINTRACK
        35 => 39,                                                         // SM_CYMINTRACK
        36 | 37 => DOUBLE_CLICK_SIZE as i32,                              // SM_CXDOUBLECLK, SM_CYDOUBLECLK
        38 | 39 => 75,                                                    // SM_CXICONSPACING, SM_CYICONSPACING
        40 => 0,                                                          // SM_MENUDROPALIGNMENT
        41 => 0,                                                          // SM_PENWINDOWS
        42 => 1,                                                          // SM_DBCSENABLED
        43 => if is_ios { 0 } else { 5 },                                 // SM_CMOUSEBUTTONS
        44 => 0,                                                          // SM_SECURE
        45 | 46 => 2,                                                     // SM_CXEDGE, SM_CYEDGE
        47 => 160,                                                        // SM_CXMINSPACING
        48 => 24,                                                         // SM_CYMINSPACING
        49 | 50 => 16,                                                    // SM_CXSMICON, SM_CYSMICON
        51 => 22,                                                         // SM_CYSMCAPTION
        52 | 53 => 22,                                                    // SM_CXSMSIZE, SM_CYSMSIZE
        54 | 55 => 19,                                                    // SM_CXMENUSIZE, SM_CYMENUSIZE
        56 => 8,                                                          // SM_ARRANGE (ARW_HIDE)
        57 => 160,                                                        // SM_CXMINIMIZED
        58 => 24,                                                         // SM_CYMINIMIZED
        59 => v.width() + 16,                                             // SM_CXMAXTRACK
        60 => v.height() + 16,                                            // SM_CYMAXTRACK
        61 => work.width(),                                               // SM_CXMAXIMIZED
        62 => work.height(),                                              // SM_CYMAXIMIZED
        63 => 0x1,                                                        // SM_NETWORK
        64..=66 => 0,                                                     // reserved
        67 => 0,                                                          // SM_CLEANBOOT
        68 | 69 => 4,                                                     // SM_CXDRAG, SM_CYDRAG
        70 => 0,                                                          // SM_SHOWSOUNDS
        71 | 72 => 15,                                                    // SM_CXMENUCHECK, SM_CYMENUCHECK
        73 => 0,                                                          // SM_SLOWMACHINE
        74 => 0,                                                          // SM_MIDEASTENABLED
        75 => if is_ios { 0 } else { 1 },                                 // SM_MOUSEWHEELPRESENT
        76 => v.left,                                                     // SM_XVIRTUALSCREEN
        77 => v.top,                                                      // SM_YVIRTUALSCREEN
        78 => v.width(),                                                  // SM_CXVIRTUALSCREEN
        79 => v.height(),                                                 // SM_CYVIRTUALSCREEN
        80 => crate::macos::display::monitors().len() as i32,             // SM_CMONITORS
        81 => 1,                                                          // SM_SAMEDISPLAYFORMAT
        82 => crate::misc::win32u::imm463::is_imm_enabled() as i32,       // SM_IMMENABLED
        83 | 84 => 1,                                                     // SM_CXFOCUSBORDER, SM_CYFOCUSBORDER
        86 => if is_ios { 1 } else { 0 },                                 // SM_TABLETPC
        87 => 0,                                                          // SM_MEDIACENTER
        88 => 0,                                                          // SM_STARTER
        89 => 0,                                                          // SM_SERVERR2
        91 => if is_ios { 0 } else { 1 },                                 // SM_MOUSEHORIZONTALWHEELPRESENT
        92 => 0,                                                          // SM_CXPADDEDBORDER
        94 => if is_ios { 0xC1 } else { 0 },                              // SM_DIGITIZER
        95 => if is_ios { 10 } else { 0 },                                // SM_MAXIMUMTOUCHES
        0x1000 => 0,                                                      // SM_REMOTESESSION
        0x2000 => 0,                                                      // SM_SHUTTINGDOWN
        0x2001 => 0,                                                      // SM_REMOTECONTROL
        0x2003 => {
            let ov = CONVERTIBLE_SLATE_OVERRIDE.load(Ordering::Acquire);
            if ov >= 0 { ov as i32 } else if is_ios { 0 } else { 1 }
        } // SM_CONVERTIBLESLATEMODE (1 = not slate)
        0x2004 => {
            let ov = SYSTEM_DOCKED_OVERRIDE.load(Ordering::Acquire);
            if ov >= 0 { ov as i32 } else { 0 }
        } // SM_SYSTEMDOCKED
        _ => 0,                                                           // Undefined index: Windows returns 0
    }
}

static CONVERTIBLE_SLATE_OVERRIDE: std::sync::atomic::AtomicI8 =
    std::sync::atomic::AtomicI8::new(-1);
static SYSTEM_DOCKED_OVERRIDE: std::sync::atomic::AtomicI8 =
    std::sync::atomic::AtomicI8::new(-1);

pub(crate) fn set_convertible_slate_override(val: i8) {
    CONVERTIBLE_SLATE_OVERRIDE.store(val, Ordering::Release);
}

pub(crate) fn set_system_docked_override(val: i8) {
    SYSTEM_DOCKED_OVERRIDE.store(val, Ordering::Release);
}

pub unsafe extern "win64" fn GetSystemMetricsForDpi(index: i32, dpi: u32) -> i32 {
    if index == 4 {
        // SM_CYCAPTION: derive from the 96-DPI baseline rather than the primary
        // display's already device-scaled caption inset so Retina displays do not
        // double-scale when queried at high DPI.
        let base_96 = window::nc_insets_for_scale(ws::CAPTION, 0, 1.0).1;
        return if dpi >= 48 { scale_dpi(base_96, dpi) } else { base_96 };
    }
    let base = GetSystemMetrics(index);
    if dpi < 48 || dpi == 96 {
        return base;
    }
    // Scale UI element dimensions linearly with DPI; screen pixel metrics stay unscaled.
    match index {
        2 | 3 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15 | 20 | 21 | 28 | 29 | 30
        | 31 | 32 | 33 | 34 | 35 | 36 | 37 | 38 | 39 | 45 | 46 | 47 | 48 | 49 | 50 | 51 | 52
        | 53 | 54 | 55 | 57 | 58 | 71 | 72 | 83 | 84 | 92 => {
            let scaled = (base as i64 * dpi as i64 + 48) / 96;
            scaled as i32
        }
        _ => base,
    }
}

// ---------------------------------------------------------------------------
// SystemParametersInfo
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/win32u/sysparams.c NtUserMessageBeep,
// Copyright 1994 Alexandre Julliard, 2019 Zhiyi Zhang and 2021
// Jacek Caban for CodeWeavers, LGPL-2.1-or-later. The macOS fallback
// is a standard alert. No main-queue wait or SPI lock crosses AppKit.
pub unsafe extern "win64" fn MessageBeep(kind: u32) -> BOOL {
    if spi_state().lock().unwrap().beep == 0 {
        return TRUE;
    }
    #[cfg(target_os = "macos")]
    if crate::macos::active() {
        crate::macos::run_async(|| objc2_app_kit::NSBeep());
        return TRUE;
    }
    log::warn!("user32!MessageBeep({kind:#x}) has no active platform alert backend");
    set_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

const SPI_GETBEEP: u32 = 0x0001;
const SPI_SETBEEP: u32 = 0x0002;
const SPI_GETMOUSE: u32 = 0x0003;
const SPI_SETMOUSE: u32 = 0x0004;
const SPI_GETBORDER: u32 = 0x0005;
const SPI_SETBORDER: u32 = 0x0006;
const SPI_GETKEYBOARDSPEED: u32 = 0x000A;
const SPI_SETKEYBOARDSPEED: u32 = 0x000B;
const SPI_GETSCREENSAVETIMEOUT: u32 = 0x000E;
const SPI_SETSCREENSAVETIMEOUT: u32 = 0x000F;
const SPI_GETSCREENSAVEACTIVE: u32 = 0x0010;
const SPI_SETSCREENSAVEACTIVE: u32 = 0x0011;
const SPI_GETKEYBOARDDELAY: u32 = 0x0016;
const SPI_SETKEYBOARDDELAY: u32 = 0x0017;
const SPI_GETICONTITLEWRAP: u32 = 0x0019;
const SPI_GETMENUDROPALIGNMENT: u32 = 0x001B;
const SPI_GETICONTITLELOGFONT: u32 = 0x001F;
const SPI_GETFASTTASKSWITCH: u32 = 0x0023;
const SPI_SETDRAGFULLWINDOWS: u32 = 0x0025;
const SPI_GETDRAGFULLWINDOWS: u32 = 0x0026;
const SPI_GETNONCLIENTMETRICS: u32 = 0x0029;
const SPI_GETMINIMIZEDMETRICS: u32 = 0x002B;
const SPI_GETICONMETRICS: u32 = 0x002D;
const SPI_GETWORKAREA: u32 = 0x0030;
const SPI_GETFILTERKEYS: u32 = 0x0032;
const SPI_SETFILTERKEYS: u32 = 0x0033;
const SPI_GETTOGGLEKEYS: u32 = 0x0034;
const SPI_SETTOGGLEKEYS: u32 = 0x0035;
const SPI_GETMOUSEKEYS: u32 = 0x0036;
const SPI_SETMOUSEKEYS: u32 = 0x0037;
const SPI_GETSHOWSOUNDS: u32 = 0x0038;
const SPI_GETSTICKYKEYS: u32 = 0x003A;
const SPI_SETSTICKYKEYS: u32 = 0x003B;
const SPI_GETSOUNDSENTRY: u32 = 0x0040;
const SPI_SETSOUNDSENTRY: u32 = 0x0041;
const SPI_GETHIGHCONTRAST: u32 = 0x0042;
const SPI_GETSCREENREADER: u32 = 0x0046;
const SPI_GETANIMATION: u32 = 0x0048;
const SPI_GETFONTSMOOTHING: u32 = 0x004A;
const SPI_GETSNAPTODEFBUTTON: u32 = 0x005F;
const SPI_GETMOUSEHOVERWIDTH: u32 = 0x0062;
const SPI_GETMOUSEHOVERHEIGHT: u32 = 0x0064;
const SPI_GETMOUSEHOVERTIME: u32 = 0x0066;
const SPI_GETWHEELSCROLLLINES: u32 = 0x0068;
const SPI_SETWHEELSCROLLLINES: u32 = 0x0069;
const SPI_GETWHEELSCROLLCHARS: u32 = 0x006C;
const SPI_SETWHEELSCROLLCHARS: u32 = 0x006D;
const SPI_GETMOUSESPEED: u32 = 0x0070;
const SPI_SETMOUSESPEED: u32 = 0x0071;
const SPI_GETSCREENSAVERRUNNING: u32 = 0x0072;
const SPI_SETDESKWALLPAPER: u32 = 0x0014;
const SPI_GETDESKWALLPAPER: u32 = 0x0073;
const SPI_GETWINARRANGING: u32 = 0x0082;
const SPI_GETDOCKMOVING: u32 = 0x0090;
const SPI_GETKEYBOARDCUES: u32 = 0x100A;
const SPI_GETMOUSEVANISH: u32 = 0x1020;
const SPI_GETFLATMENU: u32 = 0x1022;
const SPI_GETDROPSHADOW: u32 = 0x1024;
const SPI_GETUIEFFECTS: u32 = 0x103E;
const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
const SPI_GETFOREGROUNDLOCKTIMEOUT: u32 = 0x2000;
const SPI_SETFOREGROUNDLOCKTIMEOUT: u32 = 0x2001;
const SPI_GETACTIVEWNDTRKTIMEOUT: u32 = 0x2002;
const SPI_GETFOREGROUNDFLASHCOUNT: u32 = 0x2004;
const SPI_SETFOREGROUNDFLASHCOUNT: u32 = 0x2005;
const SPI_GETCARETWIDTH: u32 = 0x2006;
const SPI_SETCARETWIDTH: u32 = 0x2007;
const SPI_GETFONTSMOOTHINGTYPE: u32 = 0x200A;
const SPI_GETFONTSMOOTHINGCONTRAST: u32 = 0x200C;
const SPI_GETFONTSMOOTHINGORIENTATION: u32 = 0x2012;
const SPI_GETMESSAGEDURATION: u32 = 0x2016;

struct SpiState {
    beep: u32,
    mouse: [i32; 3],
    border: u32,
    kbd_speed: u32,
    kbd_delay: u32,
    screensave_timeout: u32,
    screensave_active: u32,
    drag_full_windows: u32,
    mouse_speed: u32,
    wheel_lines: u32,
    wheel_chars: u32,
    fg_lock_timeout: u32,
    fg_flash_count: u32,
    caret_width: u32,
    sticky_flags: u32,
    toggle_flags: u32,
    filter_keys: [u32; 5],
    mouse_keys: [u32; 6],
    sound_sentry_flags: u32,
    sound_sentry_win_effect: u32,
    sound_sentry_win_msec: u32,
}

fn spi_state() -> &'static std::sync::Mutex<SpiState> {
    static S: std::sync::OnceLock<std::sync::Mutex<SpiState>> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        std::sync::Mutex::new(SpiState {
            beep: 1,
            mouse: [6, 10, 1],
            border: 1,
            kbd_speed: 31,
            kbd_delay: 1,
            screensave_timeout: 600,
            screensave_active: 0,
            drag_full_windows: 1,
            mouse_speed: 10,
            wheel_lines: 3,
            wheel_chars: 3,
            fg_lock_timeout: 200_000,
            fg_flash_count: 7,
            caret_width: 1,
            sticky_flags: 0,
            toggle_flags: 0,
            filter_keys: [0; 5],
            mouse_keys: [0; 6],
            sound_sentry_flags: 0,
            sound_sentry_win_effect: 0,
            sound_sentry_win_msec: 0,
        })
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct LogFontA {
    pub lf_height: i32,
    pub lf_width: i32,
    pub lf_escapement: i32,
    pub lf_orientation: i32,
    pub lf_weight: i32,
    pub lf_italic: u8,
    pub lf_underline: u8,
    pub lf_strike_out: u8,
    pub lf_char_set: u8,
    pub lf_out_precision: u8,
    pub lf_clip_precision: u8,
    pub lf_quality: u8,
    pub lf_pitch_and_family: u8,
    pub lf_face_name: [u8; 32],
}

impl LogFontA {
    fn segoe_ui_9pt() -> Self {
        let mut lf_face_name = [0u8; 32];
        let name = b"Segoe UI\0";
        lf_face_name[..name.len()].copy_from_slice(name);
        Self {
            lf_height: -12,
            lf_width: 0,
            lf_escapement: 0,
            lf_orientation: 0,
            lf_weight: 400,
            lf_italic: 0,
            lf_underline: 0,
            lf_strike_out: 0,
            lf_char_set: 1, // DEFAULT_CHARSET
            lf_out_precision: 0,
            lf_clip_precision: 0,
            lf_quality: 0,
            lf_pitch_and_family: 0,
            lf_face_name,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct LogFontW {
    pub lf_height: i32,
    pub lf_width: i32,
    pub lf_escapement: i32,
    pub lf_orientation: i32,
    pub lf_weight: i32,
    pub lf_italic: u8,
    pub lf_underline: u8,
    pub lf_strike_out: u8,
    pub lf_char_set: u8,
    pub lf_out_precision: u8,
    pub lf_clip_precision: u8,
    pub lf_quality: u8,
    pub lf_pitch_and_family: u8,
    pub lf_face_name: [u16; 32],
}

impl LogFontW {
    fn segoe_ui_9pt() -> Self {
        let mut lf_face_name = [0u16; 32];
        for (i, u) in "Segoe UI".encode_utf16().enumerate() {
            lf_face_name[i] = u;
        }
        Self {
            lf_height: -12,
            lf_width: 0,
            lf_escapement: 0,
            lf_orientation: 0,
            lf_weight: 400,
            lf_italic: 0,
            lf_underline: 0,
            lf_strike_out: 0,
            lf_char_set: 1, // DEFAULT_CHARSET
            lf_out_precision: 0,
            lf_clip_precision: 0,
            lf_quality: 0,
            lf_pitch_and_family: 0,
            lf_face_name,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct NonClientMetricsA {
    pub cb_size: u32,
    pub i_border_width: i32,
    pub i_scroll_width: i32,
    pub i_scroll_height: i32,
    pub i_caption_width: i32,
    pub i_caption_height: i32,
    pub lf_caption_font: LogFontA,
    pub i_sm_caption_width: i32,
    pub i_sm_caption_height: i32,
    pub lf_sm_caption_font: LogFontA,
    pub i_menu_width: i32,
    pub i_menu_height: i32,
    pub lf_menu_font: LogFontA,
    pub lf_status_font: LogFontA,
    pub lf_message_font: LogFontA,
    pub i_padded_border_width: i32,
}

impl NonClientMetricsA {
    fn windows_default(cb_size: u32, caption_height: i32) -> Self {
        let font = LogFontA::segoe_ui_9pt();
        Self {
            cb_size,
            i_border_width: 1,
            i_scroll_width: 17,
            i_scroll_height: 17,
            i_caption_width: 36,
            i_caption_height: caption_height,
            lf_caption_font: font,
            i_sm_caption_width: 22,
            i_sm_caption_height: 22,
            lf_sm_caption_font: font,
            i_menu_width: 19,
            i_menu_height: 19,
            lf_menu_font: font,
            lf_status_font: font,
            lf_message_font: font,
            i_padded_border_width: 4,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct NonClientMetricsW {
    pub cb_size: u32,
    pub i_border_width: i32,
    pub i_scroll_width: i32,
    pub i_scroll_height: i32,
    pub i_caption_width: i32,
    pub i_caption_height: i32,
    pub lf_caption_font: LogFontW,
    pub i_sm_caption_width: i32,
    pub i_sm_caption_height: i32,
    pub lf_sm_caption_font: LogFontW,
    pub i_menu_width: i32,
    pub i_menu_height: i32,
    pub lf_menu_font: LogFontW,
    pub lf_status_font: LogFontW,
    pub lf_message_font: LogFontW,
    pub i_padded_border_width: i32,
}

impl NonClientMetricsW {
    fn windows_default(cb_size: u32, caption_height: i32) -> Self {
        let font = LogFontW::segoe_ui_9pt();
        Self {
            cb_size,
            i_border_width: 1,
            i_scroll_width: 17,
            i_scroll_height: 17,
            i_caption_width: 36,
            i_caption_height: caption_height,
            lf_caption_font: font,
            i_sm_caption_width: 22,
            i_sm_caption_height: 22,
            lf_sm_caption_font: font,
            i_menu_width: 19,
            i_menu_height: 19,
            lf_menu_font: font,
            lf_status_font: font,
            lf_message_font: font,
            i_padded_border_width: 4,
        }
    }
}

const _: () = assert!(std::mem::size_of::<LogFontA>() == 60);
const _: () = assert!(std::mem::size_of::<LogFontW>() == 92);
const _: () = assert!(std::mem::size_of::<NonClientMetricsA>() == 344);
const _: () = assert!(std::mem::size_of::<NonClientMetricsW>() == 504);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsA, lf_caption_font) == 24);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsA, i_sm_caption_width) == 84);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsA, lf_sm_caption_font) == 92);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsA, i_menu_width) == 152);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsA, lf_menu_font) == 160);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsA, lf_status_font) == 220);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsA, lf_message_font) == 280);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsA, i_padded_border_width) == 340);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsW, lf_caption_font) == 24);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsW, i_sm_caption_width) == 116);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsW, lf_sm_caption_font) == 124);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsW, i_menu_width) == 216);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsW, lf_menu_font) == 224);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsW, lf_status_font) == 316);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsW, lf_message_font) == 408);
const _: () = assert!(std::mem::offset_of!(NonClientMetricsW, i_padded_border_width) == 500);

#[inline]
fn scale_dpi(val: i32, dpi: u32) -> i32 {
    if dpi < 48 || dpi == 96 {
        val
    } else if val >= 0 {
        ((val as i64 * dpi as i64 + 48) / 96) as i32
    } else {
        -((((-val) as i64 * dpi as i64 + 48) / 96) as i32)
    }
}

unsafe fn spi(action: u32, uparam: u32, pv: *mut u8, wide: bool, winini: u32, dpi_override: Option<u32>) -> BOOL {
    let dpi = dpi_override.unwrap_or(96);
    let put_u32 = |v: u32| {
        if pv.is_null() {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
        std::ptr::write_unaligned(pv as *mut u32, v);
        TRUE
    };
    match action {
        crate::misc::win32u::ptp298::SPI_GETTOUCHPADPARAMETERS if dpi_override.is_none() => {
            crate::misc::win32u::ptp298::spi_get_touchpad_parameters(uparam, pv)
        }
        crate::misc::win32u::ptp298::SPI_SETTOUCHPADPARAMETERS if dpi_override.is_none() => {
            crate::misc::win32u::ptp298::spi_set_touchpad_parameters(uparam, pv, winini)
        }
        0x009e | 0x009f | 0x00a5..=0x00a7 if dpi_override.is_none() => {
            crate::misc::shcore::scale157::spi_scaling_override(action, uparam, pv, winini)
        }
        SPI_SETDOUBLECLICKTIME => {
            // SetDoubleClickTime documents zero as 500 ms and a 5 s ceiling.
            DOUBLE_CLICK_MS.store(if uparam == 0 { 500 } else { uparam.min(5000) }, Ordering::Relaxed);
            TRUE
        }
        0x0057 => { // SPI_SETCURSORS
            super::cursor::reset_system_cursors();
            TRUE
        }
        SPI_SETMOUSEBUTTONSWAP => {
            SwapMouseButton(uparam as BOOL);
            TRUE
        }
        SPI_GETBEEP => put_u32(spi_state().lock().unwrap().beep),
        SPI_SETBEEP => {
            spi_state().lock().unwrap().beep = (uparam != 0) as u32;
            TRUE
        }
        SPI_GETWORKAREA => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            std::ptr::write_unaligned(pv as *mut RECT, super::monitor::primary_work_area());
            TRUE
        }
        // Accessibility structs: { UINT cbSize; DWORD dwFlags; ... }.
        SPI_GETSTICKYKEYS | SPI_GETTOGGLEKEYS => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let st = spi_state().lock().unwrap();
            let flags = if action == SPI_GETSTICKYKEYS { st.sticky_flags } else { st.toggle_flags };
            std::ptr::write_unaligned(pv as *mut u32, 8);
            std::ptr::write_unaligned(pv.add(4) as *mut u32, flags);
            TRUE
        }
        SPI_SETSTICKYKEYS | SPI_SETTOGGLEKEYS => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let flags = std::ptr::read_unaligned(pv.add(4) as *const u32);
            let mut st = spi_state().lock().unwrap();
            if action == SPI_SETSTICKYKEYS {
                st.sticky_flags = flags;
            } else {
                st.toggle_flags = flags;
            }
            TRUE
        }
        SPI_GETFILTERKEYS => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let fk = spi_state().lock().unwrap().filter_keys;
            std::ptr::write_unaligned(pv as *mut u32, 24);
            for (i, &w) in fk.iter().enumerate() {
                std::ptr::write_unaligned(pv.add(4 + i * 4) as *mut u32, w);
            }
            TRUE
        }
        SPI_SETFILTERKEYS => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let mut fk = [0u32; 5];
            for (i, slot) in fk.iter_mut().enumerate() {
                *slot = std::ptr::read_unaligned(pv.add(4 + i * 4) as *const u32);
            }
            spi_state().lock().unwrap().filter_keys = fk;
            TRUE
        }
        SPI_GETMOUSEKEYS => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let mk = spi_state().lock().unwrap().mouse_keys;
            std::ptr::write_unaligned(pv as *mut u32, 28);
            for (i, &w) in mk.iter().enumerate() {
                std::ptr::write_unaligned(pv.add(4 + i * 4) as *mut u32, w);
            }
            TRUE
        }
        SPI_SETMOUSEKEYS => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let mut mk = [0u32; 6];
            for (i, slot) in mk.iter_mut().enumerate() {
                *slot = std::ptr::read_unaligned(pv.add(4 + i * 4) as *const u32);
            }
            spi_state().lock().unwrap().mouse_keys = mk;
            TRUE
        }
        SPI_GETBORDER => put_u32(spi_state().lock().unwrap().border),
        SPI_SETBORDER => {
            spi_state().lock().unwrap().border = uparam.max(1);
            TRUE
        }
        SPI_GETSCREENSAVETIMEOUT => put_u32(spi_state().lock().unwrap().screensave_timeout),
        SPI_SETSCREENSAVETIMEOUT => {
            spi_state().lock().unwrap().screensave_timeout = uparam;
            TRUE
        }
        SPI_GETSCREENSAVEACTIVE => put_u32(spi_state().lock().unwrap().screensave_active),
        SPI_SETSCREENSAVEACTIVE => {
            spi_state().lock().unwrap().screensave_active = (uparam != 0) as u32;
            TRUE
        }
        SPI_GETSCREENSAVERRUNNING => put_u32(0),
        SPI_GETKEYBOARDDELAY => put_u32(spi_state().lock().unwrap().kbd_delay),
        SPI_SETKEYBOARDDELAY => {
            spi_state().lock().unwrap().kbd_delay = uparam.min(3);
            TRUE
        }
        SPI_GETKEYBOARDSPEED => put_u32(spi_state().lock().unwrap().kbd_speed),
        SPI_SETKEYBOARDSPEED => {
            spi_state().lock().unwrap().kbd_speed = uparam.min(31);
            TRUE
        }
        SPI_GETMOUSE => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let m = spi_state().lock().unwrap().mouse;
            for (i, &val) in m.iter().enumerate() {
                std::ptr::write_unaligned((pv as *mut i32).add(i), val);
            }
            TRUE
        }
        SPI_SETMOUSE => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let mut m = [0i32; 3];
            for (i, slot) in m.iter_mut().enumerate() {
                *slot = std::ptr::read_unaligned((pv as *const i32).add(i));
            }
            spi_state().lock().unwrap().mouse = m;
            TRUE
        }
        0x200E => put_u32(GetSystemMetricsForDpi(83, dpi) as u32), // SPI_GETFOCUSBORDERWIDTH
        0x2010 => put_u32(GetSystemMetricsForDpi(84, dpi) as u32), // SPI_GETFOCUSBORDERHEIGHT
        SPI_GETMOUSESPEED => put_u32(spi_state().lock().unwrap().mouse_speed),
        SPI_SETMOUSESPEED => {
            let v = pv as usize as u32;
            if !(1..=20).contains(&v) {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            spi_state().lock().unwrap().mouse_speed = v;
            TRUE
        }
        SPI_GETWHEELSCROLLLINES => put_u32(spi_state().lock().unwrap().wheel_lines),
        SPI_SETWHEELSCROLLLINES => {
            spi_state().lock().unwrap().wheel_lines = uparam;
            TRUE
        }
        SPI_GETWHEELSCROLLCHARS => put_u32(spi_state().lock().unwrap().wheel_chars),
        SPI_SETWHEELSCROLLCHARS => {
            spi_state().lock().unwrap().wheel_chars = uparam;
            TRUE
        }
        SPI_GETICONTITLEWRAP => put_u32(1),
        SPI_GETMENUDROPALIGNMENT => put_u32(0),
        SPI_GETFASTTASKSWITCH => put_u32(1),
        SPI_GETDRAGFULLWINDOWS => put_u32(spi_state().lock().unwrap().drag_full_windows),
        SPI_SETDRAGFULLWINDOWS => {
            spi_state().lock().unwrap().drag_full_windows = (uparam != 0) as u32;
            TRUE
        }
        SPI_GETFONTSMOOTHING => put_u32(1),
        SPI_GETFONTSMOOTHINGTYPE => put_u32(2),        // FE_FONTSMOOTHINGCLEARTYPE
        SPI_GETFONTSMOOTHINGCONTRAST => put_u32(1200), // standard gamma 1.2
        SPI_GETFONTSMOOTHINGORIENTATION => put_u32(1), // FE_FONTSMOOTHINGORIENTATIONRGB
        SPI_GETSCREENREADER => put_u32(0),
        SPI_GETSHOWSOUNDS => put_u32(0),
        SPI_GETSNAPTODEFBUTTON => put_u32(0),
        SPI_GETMOUSEHOVERWIDTH | SPI_GETMOUSEHOVERHEIGHT => put_u32(4),
        SPI_GETMOUSEHOVERTIME => put_u32(400),
        SPI_GETWINARRANGING | SPI_GETDOCKMOVING => put_u32(1),
        SPI_GETKEYBOARDCUES => put_u32(0),
        SPI_GETMOUSEVANISH => put_u32(0),
        SPI_GETDROPSHADOW => {
            if !super::guest::valid(pv as usize, 4, true) {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            put_u32(u32::from(!crate::misc::win32u::focus301::has_active_overlays()))
        }
        SPI_GETFLATMENU | SPI_GETUIEFFECTS | SPI_GETCLIENTAREAANIMATION => put_u32(1),
        SPI_GETFOREGROUNDLOCKTIMEOUT => put_u32(spi_state().lock().unwrap().fg_lock_timeout),
        SPI_SETFOREGROUNDLOCKTIMEOUT => {
            spi_state().lock().unwrap().fg_lock_timeout = pv as usize as u32;
            TRUE
        }
        SPI_GETACTIVEWNDTRKTIMEOUT => put_u32(0),
        SPI_GETFOREGROUNDFLASHCOUNT => put_u32(spi_state().lock().unwrap().fg_flash_count),
        SPI_SETFOREGROUNDFLASHCOUNT => {
            spi_state().lock().unwrap().fg_flash_count = pv as usize as u32;
            TRUE
        }
        SPI_GETCARETWIDTH => put_u32(spi_state().lock().unwrap().caret_width),
        SPI_SETCARETWIDTH => {
            let v = pv as usize as u32;
            if v == 0 {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            spi_state().lock().unwrap().caret_width = v;
            TRUE
        }
        SPI_GETMESSAGEDURATION => put_u32(5),
        SPI_GETDESKWALLPAPER => wallpaper::get(uparam, pv, wide),
        SPI_SETDESKWALLPAPER => wallpaper::set(pv, wide),
        SPI_GETHIGHCONTRAST => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            // HIGHCONTRAST { UINT cbSize; DWORD dwFlags; LPTSTR lpszDefaultScheme; } (16 bytes on x64)
            std::ptr::write_unaligned(pv.add(4) as *mut u32, 0);
            std::ptr::write_unaligned(pv.add(8) as *mut usize, 0);
            TRUE
        }
        SPI_GETSOUNDSENTRY => {
            // Win64 SOUNDSENTRYW/A is 56 bytes: dwFlags @ +4, iWindowsEffect @ +32,
            // iWindowsEffectMSec @ +36, lpszWindowsEffectDLL @ +40, iWindowsEffectOrdinal @ +48.
            if pv.is_null() || !guest::valid(pv as usize, 4, false) {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let cb = std::ptr::read_unaligned(pv as *const u32) as usize;
            if cb < 56 || !guest::valid(pv as usize, cb, true) {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            std::ptr::write_bytes(pv.add(4), 0, cb - 4);
            let s = spi_state().lock().unwrap();
            std::ptr::write_unaligned(pv.add(4) as *mut u32, s.sound_sentry_flags | 2 /* SSF_AVAILABLE */);
            std::ptr::write_unaligned(pv.add(32) as *mut u32, s.sound_sentry_win_effect);
            std::ptr::write_unaligned(pv.add(36) as *mut u32, s.sound_sentry_win_msec);
            TRUE
        }
        SPI_SETSOUNDSENTRY => {
            if pv.is_null() || !guest::valid(pv as usize, 56, false) {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let cb = std::ptr::read_unaligned(pv as *const u32) as usize;
            if cb < 56 {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let flags = std::ptr::read_unaligned(pv.add(4) as *const u32);
            if flags & !0x7 != 0 {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let win_effect = std::ptr::read_unaligned(pv.add(32) as *const u32);
            let win_msec = std::ptr::read_unaligned(pv.add(36) as *const u32);
            match win_effect {
                0..=2 => {} // SSWF_NONE, SSWF_TITLE, SSWF_WINDOW
                3..=4 => {
                    set_error(err::ERROR_NOT_SUPPORTED);
                    return FALSE;
                }
                _ => {
                    set_error(e::INVALID_PARAMETER);
                    return FALSE;
                }
            }
            let mut s = spi_state().lock().unwrap();
            s.sound_sentry_flags = flags & !2;
            s.sound_sentry_win_effect = win_effect;
            s.sound_sentry_win_msec = win_msec;
            TRUE
        }
        SPI_GETANIMATION => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            std::ptr::write_unaligned(pv.add(4) as *mut i32, 1);
            TRUE
        }
        SPI_GETMINIMIZEDMETRICS => {
            // MINIMIZEDMETRICS { UINT cbSize; int iWidth, iHorzGap, iVertGap, iArrange; } (20 bytes)
            if pv.is_null() || std::ptr::read_unaligned(pv as *const u32) < 20 {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            std::ptr::write_unaligned(pv.add(4) as *mut i32, scale_dpi(154, dpi));
            std::ptr::write_unaligned(pv.add(8) as *mut i32, 0);
            std::ptr::write_unaligned(pv.add(12) as *mut i32, 0);
            std::ptr::write_unaligned(pv.add(16) as *mut i32, 8); // ARW_HIDE
            TRUE
        }
        SPI_GETICONTITLELOGFONT => {
            let need = if wide { std::mem::size_of::<LogFontW>() } else { std::mem::size_of::<LogFontA>() };
            if pv.is_null() || (uparam != 0 && (uparam as usize) < need) {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            if wide {
                let mut lf = LogFontW::segoe_ui_9pt();
                lf.lf_height = scale_dpi(lf.lf_height, dpi);
                std::ptr::write_unaligned(pv as *mut LogFontW, lf);
            } else {
                let mut lf = LogFontA::segoe_ui_9pt();
                lf.lf_height = scale_dpi(lf.lf_height, dpi);
                std::ptr::write_unaligned(pv as *mut LogFontA, lf);
            }
            TRUE
        }
        SPI_GETICONMETRICS => {
            // ICONMETRICSA = 16 + 60 = 76 bytes; ICONMETRICSW = 16 + 92 = 108 bytes.
            let need = if wide { 108usize } else { 76usize };
            if pv.is_null() || (std::ptr::read_unaligned(pv as *const u32) as usize) < need {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            std::ptr::write_unaligned(pv.add(4) as *mut i32, scale_dpi(75, dpi)); // iHorzSpacing
            std::ptr::write_unaligned(pv.add(8) as *mut i32, scale_dpi(75, dpi)); // iVertSpacing
            std::ptr::write_unaligned(pv.add(12) as *mut i32, 1); // iTitleWrap
            if wide {
                let mut lf = LogFontW::segoe_ui_9pt();
                lf.lf_height = scale_dpi(lf.lf_height, dpi);
                std::ptr::write_unaligned(pv.add(16) as *mut LogFontW, lf);
            } else {
                let mut lf = LogFontA::segoe_ui_9pt();
                lf.lf_height = scale_dpi(lf.lf_height, dpi);
                std::ptr::write_unaligned(pv.add(16) as *mut LogFontA, lf);
            }
            TRUE
        }
        SPI_GETNONCLIENTMETRICS => {
            if pv.is_null() {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            // Documented Win32 layouts:
            //   NONCLIENTMETRICSA: 340 bytes (344 with iPaddedBorderWidth)
            //   NONCLIENTMETRICSW: 500 bytes (504 with iPaddedBorderWidth)
            let base_sz: usize = if wide { 500 } else { 340 };
            let padded_sz = base_sz + 4;
            let cb = std::ptr::read_unaligned(pv as *const u32) as usize;
            if cb < base_sz {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            let write_len = cb.min(padded_sz);
            let cap = if dpi_override.is_some() {
                // SystemParametersInfoForDpi expects a 96-DPI baseline before scaling
                // to the requested DPI so Retina displays are not double-scaled.
                super::window::nc_insets_for_scale(ws::CAPTION, 0, 1.0).1
            } else {
                super::window::nc_insets(ws::CAPTION, 0).1
            };
            if wide {
                let mut ncm = NonClientMetricsW::windows_default(cb as u32, cap);
                if dpi >= 48 && dpi != 96 {
                    ncm.i_border_width = scale_dpi(ncm.i_border_width, dpi);
                    ncm.i_scroll_width = scale_dpi(ncm.i_scroll_width, dpi);
                    ncm.i_scroll_height = scale_dpi(ncm.i_scroll_height, dpi);
                    ncm.i_caption_width = scale_dpi(ncm.i_caption_width, dpi);
                    ncm.i_caption_height = scale_dpi(ncm.i_caption_height, dpi);
                    ncm.i_sm_caption_width = scale_dpi(ncm.i_sm_caption_width, dpi);
                    ncm.i_sm_caption_height = scale_dpi(ncm.i_sm_caption_height, dpi);
                    ncm.i_menu_width = scale_dpi(ncm.i_menu_width, dpi);
                    ncm.i_menu_height = scale_dpi(ncm.i_menu_height, dpi);
                    ncm.i_padded_border_width = scale_dpi(ncm.i_padded_border_width, dpi);
                    let fh = scale_dpi(ncm.lf_caption_font.lf_height, dpi);
                    ncm.lf_caption_font.lf_height = fh;
                    ncm.lf_sm_caption_font.lf_height = fh;
                    ncm.lf_menu_font.lf_height = fh;
                    ncm.lf_status_font.lf_height = fh;
                    ncm.lf_message_font.lf_height = fh;
                }
                std::ptr::copy_nonoverlapping(
                    &ncm as *const NonClientMetricsW as *const u8,
                    pv,
                    write_len,
                );
            } else {
                let ncm = NonClientMetricsA::windows_default(cb as u32, cap);
                std::ptr::copy_nonoverlapping(
                    &ncm as *const NonClientMetricsA as *const u8,
                    pv,
                    write_len,
                );
            }
            TRUE
        }
        _ => {
            // Per Microsoft Learn SystemParametersInfo: invalid/unsupported uiAction
            // returns FALSE with ERROR_INVALID_PARAMETER.
            set_error(e::INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn SystemParametersInfoA(action: u32, uparam: u32, pv: *mut u8, winini: u32) -> BOOL {
    spi(action, uparam, pv, false, winini, None)
}

pub unsafe extern "win64" fn SystemParametersInfoW(action: u32, uparam: u32, pv: *mut u8, winini: u32) -> BOOL {
    spi(action, uparam, pv, true, winini, None)
}

pub unsafe extern "win64" fn SystemParametersInfoForDpi(action: u32, uparam: u32, pv: *mut u8, winini: u32, dpi: u32) -> BOOL {
    spi(action, uparam, pv, true, winini, Some(dpi))
}

// ---------------------------------------------------------------------------
// Window station & Desktop
// ---------------------------------------------------------------------------

const UOI_FLAGS: i32 = 1;
const UOI_NAME: i32 = 2;
const UOI_TYPE: i32 = 3;
const UOI_USER_SID: i32 = 4;
const UOI_HEAPSIZE: i32 = 5;
const UOI_IO: i32 = 6;
const WSF_VISIBLE: u32 = 1;

pub(crate) mod station;
pub(crate) use station::{is_station_or_desktop, same_desktop};
// @exports GetProcessWindowStation SetProcessWindowStation CloseWindowStation
// @exports CreateWindowStationA CreateWindowStationW OpenWindowStationA OpenWindowStationW
// @exports GetThreadDesktop SetThreadDesktop OpenInputDesktop CloseDesktop SwitchDesktop
// @exports CreateDesktopA CreateDesktopW OpenDesktopA OpenDesktopW
// @exports EnumWindowStationsA EnumWindowStationsW EnumDesktopsA EnumDesktopsW
// @exports GetUserObjectInformationA GetUserObjectInformationW SetUserObjectInformationA SetUserObjectInformationW
// @exports GetUserObjectSecurity SetUserObjectSecurity
pub use station::{
    GetUserObjectSecurity, SetUserObjectSecurity,
    CloseDesktop, CloseWindowStation, CreateDesktopA, CreateDesktopW, CreateWindowStationA,
    CreateWindowStationW, EnumDesktopsA, EnumDesktopsW, EnumWindowStationsA, EnumWindowStationsW,
    GetProcessWindowStation, GetThreadDesktop, GetUserObjectInformationA, GetUserObjectInformationW,
    OpenDesktopA, OpenDesktopW, OpenInputDesktop, OpenWindowStationA, OpenWindowStationW,
    SetProcessWindowStation, SetThreadDesktop, SetUserObjectInformationA, SetUserObjectInformationW,
    SwitchDesktop,
};

// ---------------------------------------------------------------------------
// Device notifications, hotkeys
// ---------------------------------------------------------------------------

pub const DBT_DEVNODES_CHANGED: usize = 0x0007;
pub const DBT_DEVICEARRIVAL: usize = 0x8000;
pub const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
const DBT_DEVTYP_DEVICEINTERFACE: u32 = 5;
const DEVICE_NOTIFY_SERVICE_HANDLE: u32 = 0x0000_0001;

#[repr(C)]
struct DevBroadcastDeviceInterfaceW {
    dbcc_size: u32,
    dbcc_devicetype: u32,
    dbcc_reserved: u32,
    dbcc_classguid: [u8; 16],
    dbcc_name: [u16; 1],
}

/// Permanently readable `DEV_BROADCAST_DEVICEINTERFACE_W` (`GUID_DEVINTERFACE_HID`)
/// passed as `lParam` for asynchronous `WM_DEVICECHANGE` arrival/removal posts.
static HID_BROADCAST_IFACE: DevBroadcastDeviceInterfaceW = DevBroadcastDeviceInterfaceW {
    dbcc_size: std::mem::size_of::<DevBroadcastDeviceInterfaceW>() as u32,
    dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE,
    dbcc_reserved: 0,
    // {4D1E55B2-F16F-11CF-88CB-001111000030} (GUID_DEVINTERFACE_HID)
    dbcc_classguid: [
        0xB2, 0x55, 0x1E, 0x4D, 0x6F, 0xF1, 0xCF, 0x11, 0x88, 0xCB, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30,
    ],
    dbcc_name: [0],
};

#[derive(Clone, Copy)]
struct DevNotifyReg {
    handle: usize,
    hwnd: usize,
}

static NEXT_DEVNOTIFY: AtomicUsize = AtomicUsize::new(0x0000_D000);
static DEV_NOTIFIES: std::sync::Mutex<Vec<DevNotifyReg>> = std::sync::Mutex::new(Vec::new());

/// Remove any `RegisterDeviceNotification` entries for a destroyed window.
pub(crate) fn forget_device_notifications(hwnd: usize) {
    DEV_NOTIFIES.lock().unwrap().retain(|r| r.hwnd != hwnd);
}

/// Broadcast `WM_DEVICECHANGE` when a HID or XInput controller connects or
/// disconnects. Safe to call from any thread (including the macOS/iOS main
/// thread — never touches the Win32 TEB).
pub fn notify_device_change(arrived: bool) {
    crate::misc::sechost::notify_device_change(arrived);
    let registered_hwnds: Vec<usize> = {
        let regs = DEV_NOTIFIES.lock().unwrap();
        let mut out = Vec::with_capacity(regs.len());
        for r in regs.iter() {
            if !out.contains(&r.hwnd) {
                out.push(r.hwnd);
            }
        }
        out
    };
    let top_hwnds = super::window::top_level_windows();
    if registered_hwnds.is_empty() && top_hwnds.is_empty() {
        return;
    }

    let iface_evt = if arrived { DBT_DEVICEARRIVAL } else { DBT_DEVICEREMOVECOMPLETE };
    let iface_ptr = &HID_BROADCAST_IFACE as *const DevBroadcastDeviceInterfaceW as LPARAM;
    for hwnd in registered_hwnds {
        super::message::post_device_notification(hwnd, super::wm::DEVICECHANGE, iface_evt, iface_ptr);
    }
    for hwnd in top_hwnds {
        super::message::post_device_notification(hwnd, super::wm::DEVICECHANGE, DBT_DEVNODES_CHANGED, 0);
    }
}

pub unsafe extern "win64" fn RegisterDeviceNotificationW(recipient: usize, filter: *const u32, flags: u32) -> usize {
    let ty = if filter.is_null() { 0 } else { std::ptr::read_unaligned(filter.add(1)) };
    let handle = NEXT_DEVNOTIFY.fetch_add(4, Ordering::Relaxed);
    if recipient != 0 && (flags & DEVICE_NOTIFY_SERVICE_HANDLE) == 0 {
        DEV_NOTIFIES.lock().unwrap().push(DevNotifyReg { handle, hwnd: recipient });
        log::info!(
            "user32: RegisterDeviceNotificationW(hwnd={recipient:#x}, devtype={ty}, flags={flags:#x}) -> {handle:#x}"
        );
    } else {
        log::debug!(
            "user32: RegisterDeviceNotificationW(recipient={recipient:#x}, devtype={ty}, flags={flags:#x}) -> {handle:#x}"
        );
    }
    handle
}

pub unsafe extern "win64" fn RegisterDeviceNotificationA(recipient: usize, filter: *const u32, flags: u32) -> usize {
    RegisterDeviceNotificationW(recipient, filter, flags)
}

pub unsafe extern "win64" fn UnregisterDeviceNotification(h: usize) -> BOOL {
    let mut regs = DEV_NOTIFIES.lock().unwrap();
    let before = regs.len();
    regs.retain(|r| r.handle != h);
    if regs.len() != before {
        log::debug!("user32: UnregisterDeviceNotification({h:#x})");
    }
    TRUE
}

const MOD_MASK: u32 = 0x000F; // MOD_ALT | MOD_CONTROL | MOD_SHIFT | MOD_WIN
const MOD_NOREPEAT: u32 = 0x4000;

#[derive(Clone, Copy, Debug)]
struct HotKeyEntry {
    hwnd: usize,
    tid: u32,
    id: i32,
    mods: u32,
    norepeat: bool,
    vk: u32,
}

static HOTKEYS: std::sync::Mutex<Vec<HotKeyEntry>> = std::sync::Mutex::new(Vec::new());

struct HotKeyThreadGuard(u32);
impl Drop for HotKeyThreadGuard {
    fn drop(&mut self) {
        forget_thread_hotkeys(self.0);
    }
}

thread_local! {
    static HOTKEY_THREAD_GUARD: std::cell::RefCell<Option<HotKeyThreadGuard>> =
        const { std::cell::RefCell::new(None) };
}

fn arm_hotkey_thread_cleanup(tid: u32) {
    HOTKEY_THREAD_GUARD.with(|cell| {
        let mut guard = cell.borrow_mut();
        if guard.as_ref().map_or(true, |g| g.0 != tid) {
            *guard = Some(HotKeyThreadGuard(tid));
        }
    });
}

fn prune_dead_hotkeys(list: &mut Vec<HotKeyEntry>) {
    list.retain(|e| {
        if e.hwnd != 0 && !super::window::exists(e.hwnd) {
            return false;
        }
        if let Some(t) = crate::thread::find_by_tid(e.tid) {
            if t.exit_code().is_some() {
                return false;
            }
        }
        true
    });
}

/// Remove any registered hotkeys belonging to a destroyed window.
pub(crate) fn forget_hotkeys(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    HOTKEYS.lock().unwrap().retain(|h| h.hwnd != hwnd);
}

/// Remove any registered hotkeys belonging to an exiting thread (including
/// `hwnd == NULL` thread-targeted registrations).
pub(crate) fn forget_thread_hotkeys(tid: u32) {
    if tid == 0 {
        return;
    }
    HOTKEYS.lock().unwrap().retain(|h| h.tid != tid);
}

/// Return `true` if a live registered hotkey matches `(mods, vk)` without posting
/// `WM_HOTKEY` yet (used when `WH_KEYBOARD_LL` evaluation must be deferred onto a
/// Win32 thread before deciding whether the hotkey is suppressed).
pub(crate) fn has_matching_hotkey(mods: u32, vk: u32) -> bool {
    let norm_mods = mods & MOD_MASK;
    let mut list = HOTKEYS.lock().unwrap();
    prune_dead_hotkeys(&mut list);
    list.iter().any(|h| h.mods == norm_mods && h.vk == vk)
}

/// Check if an incoming keydown matches a registered hotkey; if so, post
/// `WM_HOTKEY` (0x0312) to the target window (or thread queue if `hwnd == 0`)
/// and return `true` to consume the keystroke.
pub(crate) fn try_dispatch_hotkey(mods: u32, vk: u32, is_repeat: bool) -> bool {
    let norm_mods = mods & MOD_MASK;
    let matched = {
        let mut list = HOTKEYS.lock().unwrap();
        prune_dead_hotkeys(&mut list);
        list.iter().find(|h| h.mods == norm_mods && h.vk == vk).copied()
    };
    let Some(entry) = matched else {
        return false;
    };
    if is_repeat && entry.norepeat {
        return true;
    }
    let lparam = ((entry.mods & 0xFFFF) | ((entry.vk & 0xFFFF) << 16)) as u32 as isize;
    if entry.hwnd != 0 {
        super::message::post_message(entry.hwnd, super::wm::HOTKEY, entry.id as usize, lparam);
    } else {
        let q = super::message::queue_for(entry.tid);
        q.post(MSG {
            hwnd: 0,
            message: super::wm::HOTKEY,
            wparam: entry.id as usize,
            lparam,
            time: tick_ms(),
            pt: super::cursor::cursor_pos(),
            l_private: 0,
        });
    }
    true
}

/// Register a hotkey (`WM_HOTKEY`) for `hwnd` (or the calling thread when `hwnd == NULL`).
/// Fires whenever the registered `(mods, vk)` combination is pressed while the app receives
/// keyboard events (note: macOS does not permit background global key capture without
/// user-granted Accessibility permissions).
pub unsafe extern "win64" fn RegisterHotKey(hwnd: HWND, id: i32, mods: u32, vk: u32) -> BOOL {
    if vk == 0 || (mods & !(MOD_MASK | MOD_NOREPEAT)) != 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let h = hwnd as usize;
    let tid = crate::teb::thread_id();
    if h != 0 {
        match super::window::get(h) {
            Some(w) if w.tid == tid => {}
            Some(_) => {
                set_error(e::WINDOW_OF_OTHER_THREAD);
                return FALSE;
            }
            None => {
                set_error(e::INVALID_WINDOW_HANDLE);
                return FALSE;
            }
        }
    } else {
        // Ensure a thread message queue exists immediately so a hotkey arriving
        // before the thread's first PeekMessage/GetMessage is queued rather than dropped.
        let _ = super::message::queue_for(tid);
    }
    let norm_mods = mods & MOD_MASK;
    let norepeat = (mods & MOD_NOREPEAT) != 0;
    let mut list = HOTKEYS.lock().unwrap();
    prune_dead_hotkeys(&mut list);
    // Reject if another registration already owns this (mods, vk) pair.
    if list
        .iter()
        .any(|e| e.mods == norm_mods && e.vk == vk && !(e.hwnd == h && e.tid == tid && e.id == id))
    {
        set_error(e::HOTKEY_ALREADY_REGISTERED);
        return FALSE;
    }
    // Per Microsoft Learn RegisterHotKey (Vista+): registering a different key combination
    // with an existing (hwnd, id) maintains the existing hotkey alongside the new one; only
    // an identical (hwnd, tid, id, mods, vk) updates MOD_NOREPEAT in place.
    if let Some(existing) = list
        .iter_mut()
        .find(|e| e.hwnd == h && e.tid == tid && e.id == id && e.mods == norm_mods && e.vk == vk)
    {
        existing.norepeat = norepeat;
    } else {
        list.push(HotKeyEntry { hwnd: h, tid, id, mods: norm_mods, norepeat, vk });
    }
    drop(list);
    arm_hotkey_thread_cleanup(tid);
    log::debug!("user32: RegisterHotKey(hwnd={h:#x}, id={id}, mods={mods:#x}, vk={vk:#x})");
    TRUE
}

pub unsafe extern "win64" fn UnregisterHotKey(hwnd: HWND, id: i32) -> BOOL {
    let h = hwnd as usize;
    let tid = crate::teb::thread_id();
    let mut list = HOTKEYS.lock().unwrap();
    let before = list.len();
    list.retain(|e| !(e.hwnd == h && e.tid == tid && e.id == id));
    if list.len() == before {
        set_error(e::HOTKEY_NOT_REGISTERED);
        return FALSE;
    }
    TRUE
}

// ---------------------------------------------------------------------------
// Windows hooks (SetWindowsHookEx / UnhookWindowsHookEx / CallNextHookEx)
// and WinEvent hooks (SetWinEventHook / UnhookWinEvent)
// ---------------------------------------------------------------------------

pub const WH_MSGFILTER: i32 = -1;
pub const WH_SYSMSGFILTER: i32 = 6;
pub const WH_KEYBOARD: i32 = 2;
pub const WH_GETMESSAGE: i32 = 3;
pub const WH_CALLWNDPROC: i32 = 4;
pub const WH_MOUSE: i32 = 7;
pub const WH_KEYBOARD_LL: i32 = 13;
pub const WH_MOUSE_LL: i32 = 14;

pub const HC_ACTION: i32 = 0;
pub const HC_NOREMOVE: i32 = 3;
pub const PM_NOREMOVE_HOOK: WPARAM = 0;
pub const PM_REMOVE_HOOK: WPARAM = 1;

const ERROR_INVALID_HOOK_HANDLE: u32 = 1404;
const ERROR_INVALID_HOOK_FILTER: u32 = 1426;
const ERROR_INVALID_FILTER_PROC: u32 = 1427;

/// `CWPSTRUCT` (Win64: 32 bytes) passed as `lParam` to `WH_CALLWNDPROC` hooks.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CWPSTRUCT {
    pub lparam: LPARAM,
    pub wparam: WPARAM,
    pub message: u32,
    pub _pad: u32,
    pub hwnd: usize,
}
const _: () = assert!(std::mem::size_of::<CWPSTRUCT>() == 32);

/// `MOUSEHOOKSTRUCTEX` (Win64: 40 bytes; first 32 bytes are `MOUSEHOOKSTRUCT`)
/// passed as `lParam` to `WH_MOUSE` hooks.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MOUSEHOOKSTRUCTEX {
    pub pt: POINT,
    pub hwnd: usize,
    pub w_hit_test_code: u32,
    pub _pad0: u32,
    pub dw_extra_info: usize,
    pub mouse_data: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<MOUSEHOOKSTRUCTEX>() == 40);

/// `KBDLLHOOKSTRUCT` (Win64: 24 bytes) passed as `lParam` to `WH_KEYBOARD_LL` hooks.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct KBDLLHOOKSTRUCT {
    pub vk_code: u32,
    pub scan_code: u32,
    pub flags: u32,
    pub time: u32,
    pub dw_extra_info: usize,
}
const _: () = assert!(std::mem::size_of::<KBDLLHOOKSTRUCT>() == 24);

/// `MSLLHOOKSTRUCT` (Win64: 32 bytes) passed as `lParam` to `WH_MOUSE_LL` hooks.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MSLLHOOKSTRUCT {
    pub pt: POINT,
    pub mouse_data: u32,
    pub flags: u32,
    pub time: u32,
    pub _pad: u32,
    pub dw_extra_info: usize,
}
const _: () = assert!(std::mem::size_of::<MSLLHOOKSTRUCT>() == 32);

#[derive(Clone, Copy, Debug)]
struct HookEntry {
    handle: usize,
    id_hook: i32,
    lpfn: usize,
    tid: u32,
    /// Thread that installed the hook (receives deferred `WH_KEYBOARD_LL` /
    /// `WH_MOUSE_LL` callbacks on its message loop when events originate from
    /// a non-Win32 thread such as the AppKit main thread).
    owner_tid: u32,
}

static NEXT_HOOK: AtomicUsize = AtomicUsize::new(0x4000_0010);
static HOOKS: std::sync::Mutex<Vec<HookEntry>> = std::sync::Mutex::new(Vec::new());
/// Per-`id_hook` fast-path counters indexed by `(id_hook + 1)` for `-1..=14`.
static HOOK_COUNTS: [std::sync::atomic::AtomicU32; 16] = [const { std::sync::atomic::AtomicU32::new(0) }; 16];
/// Always `false` in production; unit tests toggle this via `tests::set_force_defer_guest_hooks`
/// to simulate the AppKit main-thread path where guest hooks must be deferred.
static FORCE_DEFER_GUEST_HOOKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct ActiveHookFrame {
    /// Snapshot of matching `(handle, lpfn)` in LIFO dispatch order.
    chain: Vec<(usize, usize)>,
    /// Index of the next hook in `chain` to invoke on `CallNextHookEx`.
    next_index: usize,
}

thread_local! {
    static HOOK_STACK: std::cell::RefCell<Vec<ActiveHookFrame>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[inline]
fn hook_slot(id_hook: i32) -> Option<usize> {
    if (-1..=14).contains(&id_hook) && id_hook != 8 {
        Some((id_hook + 1) as usize)
    } else {
        None
    }
}

pub(crate) fn is_valid_hook(handle: usize) -> bool {
    handle != 0
        && HOOKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|entry| entry.handle == handle)
}

#[inline]
pub(crate) fn has_hooks(id_hook: i32) -> bool {
    hook_slot(id_hook).is_some_and(|slot| HOOK_COUNTS[slot].load(Ordering::Acquire) != 0)
}

/// A hook on an unrelated thread cannot drive this thread's modal loop.
pub(crate) fn has_hooks_on_current_thread(id_hook: i32) -> bool {
    if !has_hooks(id_hook) {
        return false;
    }
    let tid = crate::teb::thread_id();
    HOOKS.lock().unwrap().iter().any(|e| {
        e.id_hook == id_hook && (e.tid == 0 || e.tid == tid)
    })
}

pub(crate) fn has_modal_driver() -> bool {
    can_invoke_guest_hooks_on_this_thread()
        && [WH_CALLWNDPROC, WH_GETMESSAGE, WH_MSGFILTER, WH_SYSMSGFILTER]
            .into_iter()
            .any(has_hooks_on_current_thread)
}

#[inline]
pub(crate) fn can_invoke_guest_hooks_on_this_thread() -> bool {
    if FORCE_DEFER_GUEST_HOOKS.load(Ordering::Acquire) {
        return false;
    }
    // When AppKit/UIKit is active, the platform main thread has no Win32 TEB
    // and must never run guest code. In headless / unit-test runs, `active()`
    // is false so tests can run hooks on any thread.
    !(crate::macos::active() && crate::macos::is_main_thread())
}

/// Return the owning Win32 thread ID for the most recently registered hook of
/// type `id_hook` so low-level hooks (`WH_KEYBOARD_LL` / `WH_MOUSE_LL`) can be
/// deferred onto that thread's message loop when legacy input messages are not
/// queued (e.g. under `RIDEV_NOLEGACY`, relative mouse mode, or unfocused input).
pub(crate) fn ll_hook_owner_tid(id_hook: i32) -> Option<u32> {
    if !has_hooks(id_hook) {
        return None;
    }
    HOOKS
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e.id_hook == id_hook)
        .map(|e| if e.tid != 0 { e.tid } else { e.owner_tid })
        .filter(|&tid| tid != 0)
}

fn is_hook_registered(handle: usize) -> bool {
    HOOKS.lock().unwrap().iter().any(|e| e.handle == handle)
}

/// Dispatch all registered hooks of type `id_hook` matching `target_tid` (or
/// global `tid == 0`) in LIFO order. Tracks the active chain in a thread-local
/// stack so `CallNextHookEx` advances cleanly through the remaining hooks.
pub(crate) fn dispatch_hook(
    id_hook: i32,
    target_tid: u32,
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if !has_hooks(id_hook) || !can_invoke_guest_hooks_on_this_thread() {
        return 0;
    }
    let chain: Vec<(usize, usize)> = {
        let hooks = HOOKS.lock().unwrap();
        hooks
            .iter()
            .rev()
            .filter(|e| e.id_hook == id_hook && (e.tid == 0 || e.tid == target_tid))
            .map(|e| (e.handle, e.lpfn))
            .collect()
    };
    if chain.is_empty() {
        return 0;
    }
    let first_lpfn = chain[0].1;
    HOOK_STACK.with(|stack| {
        stack.borrow_mut().push(ActiveHookFrame { chain, next_index: 1 });
    });
    struct PopGuard;
    impl Drop for PopGuard {
        fn drop(&mut self) {
            HOOK_STACK.with(|stack| {
                stack.borrow_mut().pop();
            });
        }
    }
    let _pop = PopGuard;
    unsafe {
        crate::call_guest8(
            first_lpfn,
            code as i64 as u64,
            wparam as u64,
            lparam as u64,
            0,
            0,
            0,
            0,
            0,
        ) as LRESULT
    }
}

/// Dispatch `WH_GETMESSAGE` hooks for a message retrieved by `GetMessage` or
/// `PeekMessage`. Hooks may inspect or modify `msg` in place.
pub(crate) fn dispatch_getmessage_hook(msg: &mut MSG, remove: bool) {
    if !has_hooks(WH_GETMESSAGE) || !can_invoke_guest_hooks_on_this_thread() {
        return;
    }
    let tid = crate::teb::thread_id();
    let wp = if remove { PM_REMOVE_HOOK } else { PM_NOREMOVE_HOOK };
    let _ = dispatch_hook(WH_GETMESSAGE, tid, HC_ACTION, wp, msg as *mut MSG as LPARAM);
}

/// Dispatch `WH_CALLWNDPROC` hooks before `SendMessage` invokes a window proc.
pub(crate) fn dispatch_callwndproc_hook(
    hwnd: usize,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    from_current_thread: bool,
) {
    if !has_hooks(WH_CALLWNDPROC) || !can_invoke_guest_hooks_on_this_thread() {
        return;
    }
    let cwp = CWPSTRUCT { lparam, wparam, message, _pad: 0, hwnd };
    let tid = crate::teb::thread_id();
    let wp = if from_current_thread { 1usize } else { 0usize };
    let _ = dispatch_hook(WH_CALLWNDPROC, tid, HC_ACTION, wp, &cwp as *const CWPSTRUCT as LPARAM);
}

// Wine 12.0-rc2 dlls/user32/hook.c, dlls/win32u/hook.c and server/hook.c,
// Copyright 2002 Alexandre Julliard and 2005 Dmitry Timoshkov, LGPL-2.1-or-later.
// The legacy overloads install a thread hook. They never imply a global hook.
pub unsafe extern "win64" fn SetWindowsHookA(id: i32, proc_: usize) -> usize {
    SetWindowsHookExA(id, proc_, std::ptr::null_mut(), crate::teb::thread_id())
}

pub unsafe extern "win64" fn SetWindowsHookW(id: i32, proc_: usize) -> usize {
    SetWindowsHookExW(id, proc_, std::ptr::null_mut(), crate::teb::thread_id())
}

pub unsafe extern "win64" fn UnhookWindowsHook(id: i32, proc_: usize) -> BOOL {
    let tid = crate::teb::thread_id();
    let mut hooks = HOOKS.lock().unwrap();
    if let Some(pos) = hooks.iter().rposition(|e| e.id_hook == id && e.lpfn == proc_ && e.tid == tid) {
        hooks.remove(pos);
        super::meter::released(1);
        HOOK_COUNTS[(id + 1) as usize].fetch_sub(1, Ordering::Release);
        return TRUE;
    }
    drop(hooks);
    set_error(e::INVALID_PARAMETER);
    FALSE
}

pub unsafe extern "win64" fn CallMsgFilterW(msg: *mut MSG, code: i32) -> BOOL {
    let len = std::mem::size_of::<MSG>();
    if msg.is_null()
        || crate::kernel32::memory::inaccessible(msg as usize, len, true).is_some()
        || crate::heap::size(msg.cast()).is_some_and(|size| size < len)
    {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let tid = crate::teb::thread_id();
    if dispatch_hook(WH_SYSMSGFILTER, tid, code, 0, msg as LPARAM) != 0 {
        return TRUE;
    }
    dispatch_hook(WH_MSGFILTER, tid, code, 0, msg as LPARAM) as BOOL
}

// All three names target the same NtUserCallMsgFilter ABI in user32.spec.
// @exports CallMsgFilter CallMsgFilterA
pub use self::CallMsgFilterW as CallMsgFilter;
pub use self::CallMsgFilterW as CallMsgFilterA;

pub unsafe extern "win64" fn SetWindowsHookExW(
    id_hook: i32,
    lpfn: usize,
    _hmod: HINSTANCE,
    tid: u32,
) -> usize {
    let Some(slot) = hook_slot(id_hook) else {
        set_error(ERROR_INVALID_HOOK_FILTER);
        return 0;
    };
    if lpfn == 0 {
        set_error(ERROR_INVALID_FILTER_PROC);
        return 0;
    }
    let owner_tid = crate::teb::thread_id();
    let h = NEXT_HOOK.fetch_add(4, Ordering::Relaxed);
    {
        let mut hooks = HOOKS.lock().unwrap();
        hooks.push(HookEntry { handle: h, id_hook, lpfn, tid, owner_tid });
        super::meter::acquired(1);
        HOOK_COUNTS[slot].fetch_add(1, Ordering::Release);
    }
    if matches!(id_hook, WH_KEYBOARD_LL | WH_MOUSE_LL) {
        let queue_tid = if tid != 0 { tid } else { owner_tid };
        if queue_tid != 0 {
            let _ = super::message::queue_for(queue_tid);
        }
    }
    log::debug!("user32: SetWindowsHookExW(id={id_hook}, lpfn={lpfn:#x}, tid={tid}, owner={owner_tid}) -> {h:#x}");
    h
}

pub unsafe extern "win64" fn SetWindowsHookExA(
    id_hook: i32,
    lpfn: usize,
    hmod: HINSTANCE,
    tid: u32,
) -> usize {
    SetWindowsHookExW(id_hook, lpfn, hmod, tid)
}

pub unsafe extern "win64" fn UnhookWindowsHookEx(hhk: usize) -> BOOL {
    if hhk == 0 {
        set_error(ERROR_INVALID_HOOK_HANDLE);
        return FALSE;
    }
    let removed = {
        let mut hooks = HOOKS.lock().unwrap();
        if let Some(pos) = hooks.iter().position(|e| e.handle == hhk) {
            let entry = hooks.remove(pos);
            super::meter::released(1);
            if let Some(slot) = hook_slot(entry.id_hook) {
                HOOK_COUNTS[slot].fetch_sub(1, Ordering::Release);
            }
            Some(entry)
        } else {
            None
        }
    };
    match removed {
        Some(entry) => {
            log::debug!("user32: UnhookWindowsHookEx({hhk:#x}, id={})", entry.id_hook);
            TRUE
        }
        None => {
            set_error(ERROR_INVALID_HOOK_HANDLE);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn CallNextHookEx(
    _hhk: usize,
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Windows ignores the `hhk` parameter and uses the current thread's active
    // hook chain to advance to the next registered hook procedure.
    let next: Option<(usize, usize)> = HOOK_STACK.with(|stack| {
        let mut s = stack.borrow_mut();
        let frame = s.last_mut()?;
        let saved = frame.next_index;
        let mut idx = saved;
        while idx < frame.chain.len() {
            let (cand_h, cand_fn) = frame.chain[idx];
            idx += 1;
            if is_hook_registered(cand_h) {
                frame.next_index = idx;
                return Some((saved, cand_fn));
            }
        }
        None
    });
    let Some((saved_next_index, next_lpfn)) = next else {
        return 0;
    };
    struct RestoreIndexGuard(usize);
    impl Drop for RestoreIndexGuard {
        fn drop(&mut self) {
            HOOK_STACK.with(|stack| {
                if let Some(frame) = stack.borrow_mut().last_mut() {
                    frame.next_index = self.0;
                }
            });
        }
    }
    let _restore = RestoreIndexGuard(saved_next_index);
    crate::call_guest8(
        next_lpfn,
        code as i64 as u64,
        wparam as u64,
        lparam as u64,
        0,
        0,
        0,
        0,
        0,
    ) as LRESULT
}

#[derive(Clone, Copy, Debug)]
struct WinEventHookEntry {
    handle: usize,
    event_min: u32,
    event_max: u32,
    proc_: usize,
    pid: u32,
    tid: u32,
}

static WIN_EVENT_HOOKS: std::sync::Mutex<Vec<WinEventHookEntry>> = std::sync::Mutex::new(Vec::new());
static WIN_EVENT_HOOK_COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Dispatch active `SetWinEventHook` callbacks matching `event`, current PID,
/// and current TID.
pub(crate) fn dispatch_win_event(event: u32, hwnd: usize, id_object: i32, id_child: i32) {
    if WIN_EVENT_HOOK_COUNT.load(Ordering::Acquire) == 0 || !can_invoke_guest_hooks_on_this_thread() {
        return;
    }
    let cur_pid = unsafe { crate::kernel32::process::GetCurrentProcessId() };
    let cur_tid = crate::teb::thread_id();
    let matched: Vec<(usize, usize)> = {
        let hooks = WIN_EVENT_HOOKS.lock().unwrap();
        hooks
            .iter()
            .filter(|e| {
                event >= e.event_min
                    && event <= e.event_max
                    && (e.pid == 0 || e.pid == cur_pid)
                    && (e.tid == 0 || e.tid == cur_tid)
            })
            .map(|e| (e.handle, e.proc_))
            .collect()
    };
    if matched.is_empty() {
        return;
    }
    let time = tick_ms();
    for (handle, proc_) in matched {
        // An earlier callback can unhook a sibling or revoke its code.
        if !WIN_EVENT_HOOKS.lock().unwrap().iter().any(|e| e.handle == handle && e.proc_ == proc_)
            || (crate::has_guest_dispatcher() && !super::is_validated_guest_wndproc_target(proc_))
        {
            continue;
        }
        unsafe {
            crate::call_guest8(
                proc_,
                handle as u64,
                event as u64,
                hwnd as u64,
                id_object as i64 as u64,
                id_child as i64 as u64,
                cur_tid as u64,
                time as u64,
                0,
            );
        }
    }
}

pub unsafe extern "win64" fn SetWinEventHook(
    event_min: u32,
    event_max: u32,
    _hmod: HINSTANCE,
    proc_: usize,
    pid: u32,
    tid: u32,
    flags: u32,
) -> usize {
    if proc_ == 0 || event_min > event_max {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let h = NEXT_HOOK.fetch_add(4, Ordering::Relaxed);
    {
        let mut hooks = WIN_EVENT_HOOKS.lock().unwrap();
        hooks.push(WinEventHookEntry { handle: h, event_min, event_max, proc_, pid, tid });
        super::meter::acquired(1);
        WIN_EVENT_HOOK_COUNT.fetch_add(1, Ordering::Release);
    }
    log::debug!(
        "user32: SetWinEventHook({event_min:#x}..={event_max:#x}, proc={proc_:#x}, pid={pid}, tid={tid}, flags={flags:#x}) -> {h:#x}"
    );
    h
}

pub unsafe extern "win64" fn UnhookWinEvent(h: usize) -> BOOL {
    if h == 0 {
        set_error(crate::types::err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let removed = {
        let mut hooks = WIN_EVENT_HOOKS.lock().unwrap();
        if let Some(pos) = hooks.iter().position(|e| e.handle == h) {
            hooks.remove(pos);
            super::meter::released(1);
            WIN_EVENT_HOOK_COUNT.fetch_sub(1, Ordering::Release);
            true
        } else {
            false
        }
    };
    if removed {
        log::debug!("user32: UnhookWinEvent({h:#x})");
        TRUE
    } else {
        set_error(crate::types::err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

// ---------------------------------------------------------------------------
// Menu and accelerator resources use the PE loader's bounded resource view.
// The ANSI name may also be a MAKEINTRESOURCE ordinal.
unsafe fn ui_resource(instance: HINSTANCE, name: *const u8, wide: bool, kind: usize) -> Option<(*const u8, usize)> {
    use crate::kernel32::module;
    if instance.is_null() && crate::try_loader().is_none() {
        set_error(e::RESOURCE_TYPE_NOT_FOUND);
        return None;
    }
    let res = if wide {
        module::FindResourceW(instance, name.cast(), kind as LPCWSTR)
    } else {
        module::FindResourceA(instance, name, kind as LPCSTR)
    };
    if res.is_null() { return None; }
    let size = module::SizeofResource(instance, res) as usize;
    let data = module::LoadResource(instance, res);
    if data.is_null() { return None; }
    let ptr = module::LockResource(data) as *const u8;
    if ptr.is_null() || size == 0 {
        set_error(e::INVALID_DATA);
        return None;
    }
    Some((ptr, size))
}

mod menu;
pub use self::menu::NtUserGetSysMenuOffset;
pub(crate) use self::menu::existing_system_menu;
// @exports CalcMenuBar DrawMenuBarTemp GetMenuBarInfo GetMenuItemRect HiliteMenuItem MenuItemFromPoint SetSystemMenu
pub use self::menu::bar::{
    CalcMenuBar, DrawMenuBarTemp, GetMenuBarInfo, GetMenuItemRect, HiliteMenuItem, MenuItemFromPoint, SetSystemMenu,
};
pub(crate) use self::menu::bar::menu_bar_height;
// @exports CreateMenu CreatePopupMenu IsMenu DestroyMenu GetMenu SetUserObjectCapability
pub use self::menu::{NtUserSetUserObjectCapability, SetUserObjectCapability};
// @exports SetWindowMessageCapability
pub use self::menu::{NtUserSetWindowMessageCapability, SetWindowMessageCapability};
pub(super) use self::menu::MessageCapabilities;
// @exports SetMenu GetSystemMenu DrawMenuBar GetSubMenu GetMenuItemCount
// @exports GetMenuItemID GetMenuIndex GetMenuState AppendMenuW AppendMenuA InsertMenuW
// @exports InsertMenuA ModifyMenuW ModifyMenuA ChangeMenuA ChangeMenuW
// @exports RemoveMenu DeleteMenu EnableMenuItem CheckMenuItem CheckMenuRadioItem
// @exports SetMenuDefaultItem GetMenuDefaultItem GetMenuCheckMarkDimensions SetMenuItemBitmaps InsertMenuItemW
// @exports InsertMenuItemA SetMenuItemInfoW SetMenuItemInfoA GetMenuItemInfoW GetMenuItemInfoA
// @exports GetMenuStringW GetMenuStringA GetMenuInfo SetMenuInfo GetMenuContextHelpId
// @exports SetMenuContextHelpId LoadMenuIndirectW LoadMenuIndirectA LoadMenuW LoadMenuA
pub use self::menu::{
    AppendMenuA, AppendMenuW, ChangeMenuA, ChangeMenuW, CheckMenuItem,
    CheckMenuRadioItem, CreateMenu, CreatePopupMenu, DeleteMenu, DestroyMenu,
    DrawMenuBar, EnableMenuItem, GetMenu, GetMenuCheckMarkDimensions, GetMenuContextHelpId,
    GetMenuDefaultItem, GetMenuIndex, GetMenuInfo, GetMenuItemCount, GetMenuItemID, GetMenuItemInfoA,
    GetMenuItemInfoW, GetMenuState, GetMenuStringA, GetMenuStringW, GetSubMenu,
    GetSystemMenu, InsertMenuA, InsertMenuItemA, InsertMenuItemW, InsertMenuW,
    IsMenu, LoadMenuA, LoadMenuIndirectA, LoadMenuIndirectW, LoadMenuW,
    ModifyMenuA, ModifyMenuW, RemoveMenu, SetMenu, SetMenuContextHelpId,
    SetMenuDefaultItem, SetMenuInfo, SetMenuItemBitmaps, SetMenuItemInfoA, SetMenuItemInfoW,
};
pub(crate) use self::menu::{
    attach_menu, enable_per_monitor_menu_scaling, forget_window_menus, set_menu_flag_rtl,
};
pub(crate) use self::menu::tracking::{mn_drag_hit, mn_drag_leave};

mod accelerator;
pub(crate) use accelerator::{is_valid_accel, retire_accelerators_only};
// @exports CopyAcceleratorTableA CopyAcceleratorTableW CreateAcceleratorTableA
// @exports CreateAcceleratorTableW DestroyAcceleratorTable LoadAcceleratorsA
// @exports LoadAcceleratorsW TranslateAccelerator TranslateAcceleratorA
// @exports TranslateAcceleratorW
pub use self::accelerator::{
    CopyAcceleratorTableA, CopyAcceleratorTableW, CreateAcceleratorTableA,
    CreateAcceleratorTableW, DestroyAcceleratorTable, LoadAcceleratorsA,
    LoadAcceleratorsW, TranslateAccelerator, TranslateAcceleratorA,
    TranslateAcceleratorW,
};

// @exports EndMenu TrackPopupMenu TrackPopupMenuEx
pub use self::menu::tracking::{EndMenu, TrackPopupMenu, TrackPopupMenuEx};
pub(crate) use self::menu::tracking::track_popup_observed;

// ---------------------------------------------------------------------------
// Clipboard (in-process GlobalAlloc handles + CF_UNICODETEXT <-> CF_TEXT +
// custom registered formats + real macOS NSPasteboard sync)
// ---------------------------------------------------------------------------

// Clipboard ownership and notification sequencing follow Wine 12.0-rc2
// dlls/win32u/clipboard.c and server/clipboard.c, LGPL-2.1-or-later.
// Copyright 2002 Ulrich Czekalla and 2016 Alexandre Julliard.
const WM_RENDERFORMAT: u32 = 0x0305;
const WM_DESTROYCLIPBOARD: u32 = 0x0307;
const WM_DRAWCLIPBOARD: u32 = 0x0308;
const WM_CHANGECBCHAIN: u32 = 0x030d;
const WM_CLIPBOARDUPDATE: u32 = 0x031d;
static CLIPBOARD_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
const ERROR_CLIPBOARD_NOT_OPEN: u32 = 1418;
const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const CF_UNICODETEXT: u32 = 13;

/// Wine's win32u interface can publish a marshaled snapshot distinct from
/// the USER32 handle, and unmarshal it into a client cache later.
#[derive(Clone)]
pub(crate) struct ClipboardWire {
    pub(crate) bytes: std::sync::Arc<Vec<u8>>,
    pub(crate) sequence: u32,
    pub(crate) cached: bool,
}

struct ClipboardState {
    formats: std::collections::BTreeMap<u32, usize>,
    synthetic: std::collections::BTreeSet<u32>,
    wire: std::collections::BTreeMap<u32, ClipboardWire>,
    /// Transferred HGLOBALs and synthesized text, deduplicated across formats.
    /// The value is the nested HMETAFILE of a transferred METAFILEPICT, or zero.
    /// Record it at transfer so teardown never trusts a mutated guest pointer.
    owned_handles: std::collections::HashMap<usize, usize>,
    retired: Vec<(ClipboardStorage, usize, usize)>,
    format_order: Vec<u32>,
    open_thread: Option<u32>,
    open_hwnd: usize,
    open_seq: u32,
    owner: usize,
    viewer: usize,
    listeners: std::collections::BTreeSet<usize>,
    rendering: std::collections::HashSet<u32>,
    /// Last observed `NSPasteboard.generalPasteboard.changeCount`.
    last_macos_change: Option<isize>,
}

fn clipboard_state() -> &'static std::sync::Mutex<ClipboardState> {
    static S: std::sync::OnceLock<std::sync::Mutex<ClipboardState>> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        std::sync::Mutex::new(ClipboardState {
            formats: std::collections::BTreeMap::new(),
            synthetic: Default::default(),
            wire: std::collections::BTreeMap::new(),
            owned_handles: std::collections::HashMap::new(),
            retired: Vec::new(),
            format_order: Vec::new(),
            open_thread: None,
            open_hwnd: 0,
            open_seq: 0,
            owner: 0,
            viewer: 0,
            listeners: std::collections::BTreeSet::new(),
            rendering: std::collections::HashSet::new(),
            last_macos_change: None,
        })
    })
}

/// Convert Windows CRLF line endings to macOS LF line endings.
pub(crate) fn win_to_macos_newlines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

/// Convert macOS LF (or lone CR) line endings to Windows CRLF without doubling
/// existing CRLF sequences.
pub(crate) fn macos_to_win_newlines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("\r\n");
            }
            '\n' => out.push_str("\r\n"),
            _ => out.push(c),
        }
    }
    out
}

// A clipboard HGLOBAL can move between locks. Read at most GlobalSize
// bytes and copy into an owned string before releasing the lock.
unsafe fn read_clipboard_text(h: usize, wide: bool) -> Option<String> {
    use crate::kernel32::memory::{GlobalLock, GlobalSize, GlobalUnlock};
    let handle = h as HANDLE;
    let ptr = GlobalLock(handle).cast::<u8>();
    if ptr.is_null() { return None; }
    let size = GlobalSize(handle);
    let text = if size < if wide { 2 } else { 1 } {
        None
    } else if wide {
        Some(crate::strings::read_wide_z(ptr.cast(), size / 2))
    } else {
        Some(crate::strings::read_ansi_z(ptr, size))
    };
    GlobalUnlock(handle);
    text
}

pub(crate) unsafe fn alloc_clipboard_bytes(bytes: &[u8]) -> usize {
    use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock};
    let h = GlobalAlloc(0x0042, bytes.len().max(1)); // GMEM_MOVEABLE | GMEM_ZEROINIT
    if h.is_null() { return 0; }
    let ptr = GlobalLock(h).cast::<u8>();
    if ptr.is_null() { GlobalFree(h); return 0; }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    GlobalUnlock(h);
    h as usize
}

// Wine 12.0-rc2 dlls/user32/clipboard.c (LGPL-2.1-or-later).
// Copyright 1994 Martin Ayotte, 1996 Alex Korobka, 1999 Noel Borthwick,
// 2003 Ulrich Czekalla for CodeWeavers and 2016 Alexandre Julliard.
// free_cached_data distinguishes movable data from graphics handles. CF_PRIVATEFIRST..CF_PRIVATELAST is
// application-managed and must never be passed to GlobalFree.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipboardStorage { Global, Bitmap, Palette, Opaque }

// Never nest teardown of GDI or movable handles under the clipboard lock.
// The guard also covers delayed rendering and early error paths.
struct ClipboardGuard(Option<std::sync::MutexGuard<'static, ClipboardState>>);

fn lock_clipboard() -> ClipboardGuard {
    ClipboardGuard(Some(clipboard_state().lock().unwrap_or_else(|e| e.into_inner())))
}

impl std::ops::Deref for ClipboardGuard {
    type Target = ClipboardState;
    fn deref(&self) -> &ClipboardState { self.0.as_deref().unwrap() }
}

impl std::ops::DerefMut for ClipboardGuard {
    fn deref_mut(&mut self) -> &mut ClipboardState { self.0.as_deref_mut().unwrap() }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        let retired = std::mem::take(&mut self.retired);
        drop(self.0.take());
        if retired.is_empty() { return; }
        let error = crate::teb::last_error();
        for (storage, handle, nested) in retired {
            unsafe { release_clipboard_handle(storage, handle, nested); }
        }
        set_error(error);
    }
}

fn clipboard_storage(fmt: u32) -> ClipboardStorage {
    match fmt {
        2 | 0x82 => ClipboardStorage::Bitmap,
        9 => ClipboardStorage::Palette,
        // No enhanced-metafile backend is registered. Never free these as HGLOBAL.
        14 | 0x8e => ClipboardStorage::Opaque,
        // Text, METAFILEPICT containers, SYLK/DIF/TIFF, DIB, pen data,
        // RIFF/WAVE, HDROP, locale, DIBV5, display text and registered data.
        1 | 3..=8 | 10..=13 | 15..=17 | 0x81 | 0x83 | 0xc000..=0xffff => ClipboardStorage::Global,
        _ => ClipboardStorage::Opaque,
    }
}

unsafe fn release_clipboard_handle(storage: ClipboardStorage, handle: usize, nested: usize) {
    match storage {
        ClipboardStorage::Global => {
            if crate::kernel32::memory::GlobalFree(handle as HANDLE).is_null() && nested != 0 {
                crate::misc::gdi32::DeleteMetaFile(nested);
            }
        }
        ClipboardStorage::Bitmap | ClipboardStorage::Palette => { crate::misc::gdi32::DeleteObject(handle); }
        ClipboardStorage::Opaque => {}
    }
}

unsafe fn release_unused_format(st: &mut ClipboardState, fmt: u32, handle: usize) {
    let storage = clipboard_storage(fmt);
    if st.formats.iter().any(|(&key, &value)| value == handle && clipboard_storage(key) == storage) {
        return;
    }
    if storage != ClipboardStorage::Global {
        st.retired.push((storage, handle, 0));
    } else if let Some(mut nested) = st.owned_handles.remove(&handle) {
        // Distinct CF_METAFILEPICT and CF_DSPMETAFILEPICT containers can
        // refer to one picture. Delete it only when its last owner leaves.
        if nested != 0 && st.owned_handles.values().any(|&file| file == nested) {
            nested = 0;
        }
        st.retired.push((storage, handle, nested));
    }
}

unsafe fn insert_owned_format(st: &mut ClipboardState, fmt: u32, h: usize) {
    if h == 0 { return; }
    st.synthetic.remove(&fmt);
    st.wire.remove(&fmt);
    if let Some(old) = st.formats.insert(fmt, h) {
        if old != 0 && old != h { release_unused_format(st, fmt, old); }
    } else {
        st.format_order.push(fmt);
    }
    if clipboard_storage(fmt) == ClipboardStorage::Global { st.owned_handles.entry(h).or_insert(0); }
}

unsafe fn insert_synthetic_text(st: &mut ClipboardState, fmt: u32, h: usize) {
    if h != 0 {
        insert_owned_format(st, fmt, h);
        st.synthetic.insert(fmt);
    }
}

pub(crate) fn clipboard_metadata(fmt: u32) -> Result<(bool, bool), u32> {
    let st = lock_clipboard();
    if st.open_thread != Some(crate::teb::thread_id()) {
        return Err(ERROR_CLIPBOARD_NOT_OPEN);
    }
    let handle = st.formats.get(&fmt).ok_or(err::ERROR_NOT_FOUND)?;
    Ok((*handle == 0, st.synthetic.contains(&fmt)))
}

unsafe fn clear_all_formats(st: &mut ClipboardState) {
    st.synthetic.clear();
    st.format_order.clear();
    st.wire.clear();
    let mut graphics = std::collections::HashSet::new();
    for (fmt, h) in std::mem::take(&mut st.formats) {
        let storage = clipboard_storage(fmt);
        if h != 0 && !matches!(storage, ClipboardStorage::Global | ClipboardStorage::Opaque) && graphics.insert(h) {
            st.retired.push((storage, h, 0));
        }
    }
    for (h, nested) in st.owned_handles.drain() {
        let file = if nested != 0 && graphics.insert(nested) { nested } else { 0 };
        st.retired.push((ClipboardStorage::Global, h, file));
    }
}

unsafe fn remove_text_formats(st: &mut ClipboardState) {
    st.format_order.retain(|&fmt| !matches!(fmt, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT));
    for fmt in [CF_TEXT, CF_OEMTEXT, CF_UNICODETEXT] {
        st.synthetic.remove(&fmt);
        st.wire.remove(&fmt);
        if let Some(old) = st.formats.remove(&fmt) {
            release_unused_format(st, fmt, old);
        }
    }
}

unsafe fn populate_text_formats_from_win_str(st: &mut ClipboardState, win_text: &str) {
    let mut ansi = win_text.as_bytes().to_vec();
    ansi.push(0);
    let mut wide: Vec<u8> = Vec::with_capacity((win_text.len() + 1) * 2);
    for u in win_text.encode_utf16().chain(std::iter::once(0u16)) {
        wide.extend_from_slice(&u.to_le_bytes());
    }
    let a_handle = alloc_clipboard_bytes(&ansi);
    let w_handle = alloc_clipboard_bytes(&wide);
    insert_synthetic_text(st, CF_TEXT, a_handle);
    insert_synthetic_text(st, CF_OEMTEXT, a_handle);
    insert_owned_format(st, CF_UNICODETEXT, w_handle);
}

unsafe fn ingest_macos_text(st: &mut ClipboardState, mac_text: Option<&str>) {
    remove_text_formats(st);
    if let Some(text) = mac_text {
        let win_text = macos_to_win_newlines(text);
        populate_text_formats_from_win_str(st, &win_text);
    }
    CLIPBOARD_SEQ.fetch_add(1, Ordering::Relaxed);
    st.owner = 0;
    if st.open_thread.is_none() {
        // A platform pasteboard update can be observed during a query.
        // Enqueue only, never dispatch a viewer under the clipboard lock.
        ClipboardNotices::snapshot(st).deliver(true);
    }
}

unsafe fn sync_from_macos_if_changed(st: &mut ClipboardState) {
    let Some(cc) = crate::macos::clipboard_change_count() else {
        return;
    };
    if st.last_macos_change == Some(cc) {
        return;
    }
    st.last_macos_change = Some(cc);
    let text = crate::macos::clipboard_get_text();
    ingest_macos_text(st, text.as_deref());
}

/// High-level helper to put UTF-8 text onto the Win32 clipboard (and macOS
/// `NSPasteboard` when active), converting line endings cleanly.
pub fn clipboard_set_text(text: &str) {
    unsafe {
        let mut st = lock_clipboard();
        clear_all_formats(&mut st);
        let win_text = macos_to_win_newlines(text);
        populate_text_formats_from_win_str(&mut st, &win_text);
        let mac_text = win_to_macos_newlines(&win_text);
        if let Some(cc) = crate::macos::clipboard_set_text(mac_text) {
            st.last_macos_change = Some(cc);
        }
        CLIPBOARD_SEQ.fetch_add(1, Ordering::Relaxed);
        if st.open_thread.is_none() {
            st.owner = 0;
            let notices = ClipboardNotices::snapshot(&st);
            drop(st);
            notices.deliver(false);
        }
    }
}

/// High-level helper to read text from the Win32 clipboard (pulling from macOS
/// `NSPasteboard` first if it changed externally).
pub fn clipboard_get_text() -> Option<String> {
    unsafe {
        let mut st = lock_clipboard();
        sync_from_macos_if_changed(&mut st);
        for fmt in [CF_UNICODETEXT, CF_TEXT] {
            if let Some(&h) = st.formats.get(&fmt) {
                if let Some(text) = read_clipboard_text(h, fmt == CF_UNICODETEXT) {
                    return Some(text);
                }
            }
        }
        None
    }
}

#[derive(Default)]
struct ClipboardNotices {
    owner: usize,
    viewer: usize,
    listeners: Vec<usize>,
}

impl ClipboardNotices {
    fn snapshot(st: &ClipboardState) -> Self {
        Self { owner: st.owner, viewer: st.viewer, listeners: st.listeners.iter().copied().collect() }
    }

    fn deliver(self, queued_only: bool) {
        for hwnd in self.listeners {
            if window::exists(hwnd) {
                message::post_message(hwnd, WM_CLIPBOARDUPDATE, 0, 0);
            }
        }
        if self.viewer != 0 && window::exists(self.viewer) {
            if queued_only {
                // Thread teardown must not call back into a guest window procedure.
                message::post_message(self.viewer, WM_DRAWCLIPBOARD, self.owner, 0);
            } else {
                message::send_notify(self.viewer, WM_DRAWCLIPBOARD, self.owner, 0);
            }
        }
    }
}

fn close_clipboard_locked(st: &mut ClipboardState) -> ClipboardNotices {
    st.open_thread = None;
    st.open_hwnd = 0;
    if st.open_seq == CLIPBOARD_SEQ.load(Ordering::Acquire) {
        ClipboardNotices::default()
    } else {
        ClipboardNotices::snapshot(st)
    }
}

struct ClipboardThread(u32);

impl Drop for ClipboardThread {
    fn drop(&mut self) {
        let mut st = lock_clipboard();
        if st.open_thread == Some(self.0) {
            let notices = close_clipboard_locked(&mut st);
            drop(st);
            notices.deliver(true);
        }
    }
}

thread_local! {
    static CLIPBOARD_THREAD: ClipboardThread = ClipboardThread(crate::teb::thread_id());
}

pub(crate) fn forget_clipboard_window(hwnd: usize) {
    let mut st = lock_clipboard();
    st.listeners.remove(&hwnd);
    if st.viewer == hwnd { st.viewer = 0; }
    if st.owner == hwnd {
        st.owner = 0;
        st.formats.retain(|_, h| *h != 0);
        let st = &mut *st;
        st.format_order.retain(|id| st.formats.contains_key(id));
    }
    if st.open_hwnd == hwnd {
        let notices = close_clipboard_locked(&mut st);
        drop(st);
        notices.deliver(false);
    }
}

fn valid_clipboard_window(hwnd: usize) -> bool {
    if hwnd == window::DESKTOP_HWND { return window::desktop_handle_allowed(hwnd); }
    if window::exists(hwnd) { return true; }
    set_error(e::INVALID_WINDOW_HANDLE);
    false
}

pub unsafe extern "win64" fn OpenClipboard(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    if h != 0 && !valid_clipboard_window(h) { return FALSE; }
    let tid = CLIPBOARD_THREAD.with(|thread| thread.0);
    let mut st = lock_clipboard();
    if st.open_thread.is_some() && st.open_hwnd != h {
        set_error(5); // ERROR_ACCESS_DENIED
        return FALSE;
    }
    if st.open_thread.is_none() {
        sync_from_macos_if_changed(&mut st);
        st.open_seq = CLIPBOARD_SEQ.load(Ordering::Acquire);
    }
    st.open_thread = Some(tid);
    st.open_hwnd = h;
    TRUE
}

pub unsafe extern "win64" fn CloseClipboard() -> BOOL {
    let mut st = lock_clipboard();
    if st.open_thread != Some(crate::teb::thread_id()) {
        set_error(ERROR_CLIPBOARD_NOT_OPEN);
        return FALSE;
    }
    let notices = close_clipboard_locked(&mut st);
    drop(st);
    notices.deliver(false);
    TRUE
}

pub unsafe extern "win64" fn EmptyClipboard() -> BOOL {
    let mut st = lock_clipboard();
    let tid = crate::teb::thread_id();
    if st.open_thread != Some(tid) {
        set_error(ERROR_CLIPBOARD_NOT_OPEN);
        return FALSE;
    }
    let old_owner = std::mem::take(&mut st.owner);
    if old_owner != 0 && window::exists(old_owner) {
        drop(st);
        message::send_message_timeout(old_owner, WM_DESTROYCLIPBOARD, 0, 0, 5000);
        st = lock_clipboard();
        if st.open_thread != Some(tid) {
            set_error(ERROR_CLIPBOARD_NOT_OPEN);
            return FALSE;
        }
    }
    clear_all_formats(&mut st);
    st.owner = st.open_hwnd;
    if let Some(cc) = crate::macos::clipboard_clear() {
        st.last_macos_change = Some(cc);
    }
    CLIPBOARD_SEQ.fetch_add(1, Ordering::Relaxed);
    TRUE
}

pub(crate) fn clipboard_has_data_or_owner() -> bool {
    let st = lock_clipboard();
    st.owner != 0 || !st.formats.is_empty()
}

pub unsafe extern "win64" fn GetClipboardOwner() -> HWND {
    lock_clipboard().owner as HWND
}

pub unsafe extern "win64" fn GetOpenClipboardWindow() -> HWND {
    lock_clipboard().open_hwnd as HWND
}

pub unsafe extern "win64" fn GetClipboardViewer() -> HWND {
    lock_clipboard().viewer as HWND
}

pub unsafe extern "win64" fn SetClipboardViewer(hwnd: HWND) -> HWND {
    let h = hwnd as usize;
    if h != 0 && !valid_clipboard_window(h) { return std::ptr::null_mut(); }
    let mut st = lock_clipboard();
    let previous = std::mem::replace(&mut st.viewer, h);
    let owner = st.owner;
    drop(st);
    if window::exists(h) { message::send_notify(h, WM_DRAWCLIPBOARD, owner, 0); }
    previous as HWND
}

pub unsafe extern "win64" fn ChangeClipboardChain(hwnd: HWND, next: HWND) -> BOOL {
    let (h, next) = (hwnd as usize, next as usize);
    if h == 0 || !valid_clipboard_window(h) || (next != 0 && !valid_clipboard_window(next)) {
        return FALSE;
    }
    let mut st = lock_clipboard();
    if st.viewer == h {
        st.viewer = next;
        return TRUE;
    }
    let viewer = st.viewer;
    drop(st);
    (viewer != 0 && message::send_message(viewer, WM_CHANGECBCHAIN, h, next as LPARAM) == 0) as BOOL
}

pub unsafe extern "win64" fn AddClipboardFormatListener(hwnd: HWND) -> BOOL {
    if !valid_clipboard_window(hwnd as usize) { return FALSE; }
    if !lock_clipboard().listeners.insert(hwnd as usize) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn RemoveClipboardFormatListener(hwnd: HWND) -> BOOL {
    if !valid_clipboard_window(hwnd as usize) { return FALSE; }
    if !lock_clipboard().listeners.remove(&(hwnd as usize)) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn GetUpdatedClipboardFormats(formats: *mut u32, count: u32, out: *mut u32) -> BOOL {
    if out.is_null() { set_error(err::ERROR_NOACCESS); return FALSE; }
    let mut st = lock_clipboard();
    sync_from_macos_if_changed(&mut st);
    let needed = st.format_order.len();
    out.write_unaligned(needed as u32);
    if needed != 0 && formats.is_null() { set_error(err::ERROR_NOACCESS); return FALSE; }
    if needed > count as usize { set_error(err::ERROR_INSUFFICIENT_BUFFER); return FALSE; }
    for (i, &fmt) in st.format_order.iter().enumerate() { formats.add(i).write_unaligned(fmt); }
    TRUE
}

pub unsafe extern "win64" fn GetPriorityClipboardFormat(formats: *const u32, count: i32) -> i32 {
    let mut st = lock_clipboard();
    sync_from_macos_if_changed(&mut st);
    if st.formats.is_empty() { return 0; }
    if formats.is_null() && count > 0 { set_error(err::ERROR_NOACCESS); return -1; }
    for i in 0..count.max(0) as usize {
        let fmt = formats.add(i).read_unaligned();
        if st.formats.contains_key(&fmt) { return fmt as i32; }
    }
    -1
}

pub unsafe extern "win64" fn GetClipboardSequenceNumber() -> u32 {
    let mut st = lock_clipboard();
    sync_from_macos_if_changed(&mut st);
    CLIPBOARD_SEQ.load(Ordering::Relaxed)
}

pub unsafe extern "win64" fn CountClipboardFormats() -> i32 {
    let mut st = lock_clipboard();
    sync_from_macos_if_changed(&mut st);
    st.formats.len() as i32
}

pub unsafe extern "win64" fn EnumClipboardFormats(prev: u32) -> u32 {
    let mut st = lock_clipboard();
    if st.open_thread != Some(crate::teb::thread_id()) {
        set_error(ERROR_CLIPBOARD_NOT_OPEN);
        return 0;
    }
    set_error(0);
    if prev == 0 {
        sync_from_macos_if_changed(&mut st);
        st.formats.keys().next().copied().unwrap_or(0)
    } else if st.formats.contains_key(&prev) {
        st.formats.range((std::ops::Bound::Excluded(prev), std::ops::Bound::Unbounded))
            .next().map(|(k, _)| *k).unwrap_or(0)
    } else {
        0
    }
}

pub unsafe extern "win64" fn IsClipboardFormatAvailable(fmt: u32) -> BOOL {
    let mut st = lock_clipboard();
    if matches!(fmt, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT) {
        sync_from_macos_if_changed(&mut st);
    }
    st.formats.contains_key(&fmt) as BOOL
}

pub unsafe extern "win64" fn GetClipboardData(fmt: u32) -> usize {
    let mut st = lock_clipboard();
    if st.open_thread != Some(crate::teb::thread_id()) {
        set_error(ERROR_CLIPBOARD_NOT_OPEN);
        return 0;
    }
    if matches!(fmt, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT) {
        sync_from_macos_if_changed(&mut st);
    }
    let Some(&handle) = st.formats.get(&fmt) else {
        set_error(1168); // ERROR_NOT_FOUND
        return 0;
    };
    let owner = st.owner;
    if handle != 0 || owner == 0 || !st.rendering.insert(fmt) { return handle; }
    // A delayed format is materialized by its owner, which may reenter
    // SetClipboardData. Never invoke the owner under the clipboard lock.
    drop(st);
    message::send_message_timeout(owner, WM_RENDERFORMAT, fmt as usize, 0, 5000);
    let mut st = lock_clipboard();
    st.rendering.remove(&fmt);
    st.formats.get(&fmt).copied().unwrap_or(0)
}

pub unsafe extern "win64" fn SetClipboardData(fmt: u32, h: usize) -> usize {
    set_clipboard_data(fmt, h, None)
}

pub(crate) fn clipboard_global_bytes(fmt: u32) -> bool {
    !matches!(fmt, 3 | 0x83) && clipboard_storage(fmt) == ClipboardStorage::Global
}

/// Keep the published HGLOBAL alive while a data-only read copies bytes.
/// The reader must not dispatch or reenter USER32 under this lock.
pub(crate) fn with_clipboard_wire<T>(
    fmt: u32, h: usize, read: impl FnOnce(Option<&ClipboardWire>) -> Result<T, u32>,
) -> Result<T, u32> {
    let st = lock_clipboard();
    if st.formats.get(&fmt) != Some(&h) { return Err(err::ERROR_NOT_FOUND); }
    read(st.wire.get(&fmt))
}

/// A cache fill is conditional on the sequence of this format. It must
/// neither rebroadcast the clipboard nor invalidate other formats.
pub(crate) unsafe fn cache_clipboard_data(fmt: u32, h: usize, sequence: u32) -> bool {
    let mut st = lock_clipboard();
    let Some(mut wire) = st.wire.get(&fmt).cloned() else { return false };
    if wire.sequence != sequence || h == 0 { return false; }
    if st.formats.get(&fmt) != Some(&h) {
        if !clipboard_global_bytes(fmt) || crate::kernel32::memory::GlobalSize(h as HANDLE) == 0 {
            return false;
        }
        insert_owned_format(&mut st, fmt, h);
    }
    wire.cached = true;
    st.wire.insert(fmt, wire);
    true
}

pub(crate) unsafe fn set_clipboard_data(fmt: u32, h: usize, wire: Option<ClipboardWire>) -> usize {
    // Capture handles before locking. Publishing still requires a valid open
    // clipboard, including reentrant calls made during WM_RENDERFORMAT.
    let file = if h != 0 && matches!(fmt, 3 | 0x83) {
        crate::misc::ole32::clipboard_metafile(h)
    } else {
        Some(0)
    };
    let graphic = match clipboard_storage(fmt) {
        ClipboardStorage::Bitmap | ClipboardStorage::Palette if h != 0 => crate::misc::gdi32::GetObjectType(h),
        _ => 0,
    };
    let mut st = lock_clipboard();
    if st.open_thread.is_none() || fmt == 0 {
        set_error(ERROR_CLIPBOARD_NOT_OPEN);
        return 0;
    }
    if h == 0 {
        st.synthetic.remove(&fmt);
        st.wire.remove(&fmt);
        if let Some(old) = st.formats.insert(fmt, 0) {
            if old != 0 { release_unused_format(&mut st, fmt, old); }
        } else {
            st.format_order.push(fmt);
        }
        CLIPBOARD_SEQ.fetch_add(1, Ordering::Relaxed);
        return 0;
    }
    // Verify ownership can transfer before changing the previous format.
    let valid = match clipboard_storage(fmt) {
        ClipboardStorage::Global => crate::kernel32::memory::GlobalSize(h as HANDLE) != 0,
        ClipboardStorage::Bitmap => graphic == 7,
        ClipboardStorage::Palette => graphic == 5,
        ClipboardStorage::Opaque => true,
    };
    if !valid { set_error(e::INVALID_PARAMETER); return 0; }
    let decoded = if matches!(fmt, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT) {
        let Some(text) = read_clipboard_text(h, fmt == CF_UNICODETEXT) else {
            set_error(e::INVALID_PARAMETER);
            return 0;
        };
        Some(text)
    } else {
        None
    };
    if matches!(fmt, 3 | 0x83) {
        // CF_METAFILEPICT and its display variant transfer two handles.
        let Some(nested) = file else {
            set_error(e::INVALID_PARAMETER);
            return 0;
        };
        if st.owned_handles.get(&h).is_some_and(|&old| old != 0 && old != nested) {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        // Publish the new ownership before releasing a replaced container.
        st.owned_handles.insert(h, nested);
    }
    insert_owned_format(&mut st, fmt, h);
    if let Some(s) = decoded.as_deref().filter(|_| fmt == CF_UNICODETEXT) {
        let mut ansi = s.as_bytes().to_vec();
        ansi.push(0);
        let a_handle = alloc_clipboard_bytes(&ansi);
        insert_synthetic_text(&mut st, CF_TEXT, a_handle);
        insert_synthetic_text(&mut st, CF_OEMTEXT, a_handle);
        if let Some(cc) = crate::macos::clipboard_set_text(win_to_macos_newlines(s)) {
            st.last_macos_change = Some(cc);
        }
    } else if let Some(s) = decoded.as_deref() {
        let mut wide = Vec::with_capacity((s.len() + 1) * 2);
        for u in s.encode_utf16().chain(std::iter::once(0u16)) {
            wide.extend_from_slice(&u.to_le_bytes());
        }
        let w_handle = alloc_clipboard_bytes(&wide);
        insert_synthetic_text(&mut st, CF_UNICODETEXT, w_handle);
        let other = if fmt == CF_TEXT { CF_OEMTEXT } else { CF_TEXT };
        let mut ansi = s.as_bytes().to_vec();
        ansi.push(0);
        let a_handle = alloc_clipboard_bytes(&ansi);
        insert_synthetic_text(&mut st, other, a_handle);
        if let Some(cc) = crate::macos::clipboard_set_text(win_to_macos_newlines(s)) {
            st.last_macos_change = Some(cc);
        }
    }
    if let Some(mut wire) = wire {
        wire.sequence = CLIPBOARD_SEQ.load(Ordering::Relaxed);
        st.wire.insert(fmt, wire);
    }
    if !st.rendering.contains(&fmt) { CLIPBOARD_SEQ.fetch_add(1, Ordering::Relaxed); }
    h
}

pub unsafe extern "win64" fn RegisterClipboardFormatW(name: LPCWSTR) -> u32 {
    RegisterWindowMessageW(name)
}

pub unsafe extern "win64" fn RegisterClipboardFormatA(name: LPCSTR) -> u32 {
    RegisterWindowMessageA(name)
}

pub unsafe extern "win64" fn GetClipboardFormatNameW(fmt: u32, buf: LPWSTR, max_count: i32) -> i32 {
    if !(0xc000..=0xffff).contains(&fmt) { return 0; }
    crate::kernel32::process::GlobalGetAtomNameW(fmt as u16, buf, max_count) as i32
}

pub unsafe extern "win64" fn GetClipboardFormatNameA(fmt: u32, buf: LPSTR, max_count: i32) -> i32 {
    if !(0xc000..=0xffff).contains(&fmt) { return 0; }
    crate::kernel32::process::GlobalGetAtomNameA(fmt as u16, buf, max_count) as i32
}

// ---------------------------------------------------------------------------
// DPI awareness (always per-monitor aware v2; see the Retina policy)
// ---------------------------------------------------------------------------

// DPI contexts adapted from Wine 12.0-rc2 include/ntuser.h,
// dlls/user32/sysparams.c and dlls/win32u/sysparams.c.
// Copyright 1994 Alexandre Julliard and the Wine authors, LGPL-2.1-or-later.
// Zero means the guest has not made its one allowed process selection.
// Keep the runtime's existing backing-pixel default (per-monitor v2).
const DPI_PROCESS: u32 = 0x8000_0000;
const DPI_GDI_SCALED: u32 = 0x4000_0000;
const DPI_UNAWARE: u32 = (96 << 8) | 0x10;
const DPI_PER_MONITOR_V2: u32 = 0x22;
static PROCESS_DPI: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
thread_local! {
    static THREAD_DPI: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static DPI_HOSTING: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

fn process_dpi_context() -> u32 {
    match PROCESS_DPI.load(Ordering::Acquire) {
        0 => DPI_PER_MONITOR_V2,
        ctx => ctx,
    }
}

pub(super) fn thread_dpi_context() -> u32 {
    THREAD_DPI.with(|slot| match slot.get() {
        0 => process_dpi_context(),
        ctx => ctx,
    })
}

pub(super) fn thread_dpi_hosting() -> i32 {
    DPI_HOSTING.with(|slot| slot.get())
}

fn dpi_context_bits(context: isize) -> u32 {
    match context {
        -1 => DPI_UNAWARE,
        -2 => (window::dpi() << 8) | 0x11,
        -3 => 0x12,
        -4 => DPI_PER_MONITOR_V2,
        -5 => DPI_UNAWARE | DPI_GDI_SCALED,
        _ if (context as usize) <= u32::MAX as usize => context as u32,
        _ => 0,
    }
}

fn valid_dpi_bits(bits: u32, setting: bool) -> bool {
    let ctx = bits & !DPI_PROCESS;
    match ctx {
        DPI_UNAWARE | 0x4000_6010 | 0x12 | DPI_PER_MONITOR_V2 => true,
        _ if ctx & !0x0001_ff00 == 0x11 => !setting || ctx >> 8 == window::dpi(),
        _ => false,
    }
}

pub unsafe extern "win64" fn GetAwarenessFromDpiAwarenessContext(context: isize) -> i32 {
    let bits = dpi_context_bits(context);
    if valid_dpi_bits(bits, false) { (bits & 0xf) as i32 } else { -1 }
}

pub unsafe extern "win64" fn GetDpiFromDpiAwarenessContext(context: isize) -> u32 {
    let bits = dpi_context_bits(context);
    if valid_dpi_bits(bits, false) { (bits >> 8) & 0x1ff } else { 0 }
}

pub unsafe extern "win64" fn IsValidDpiAwarenessContext(context: isize) -> BOOL {
    valid_dpi_bits(dpi_context_bits(context), false) as BOOL
}

pub unsafe extern "win64" fn SetProcessDPIAware() -> BOOL {
    SetProcessDpiAwarenessContext(-2)
}

pub unsafe extern "win64" fn IsProcessDPIAware() -> BOOL {
    (thread_dpi_context() & 0xf != 0) as BOOL
}

pub unsafe extern "win64" fn SetProcessDpiAwarenessContext(context: isize) -> BOOL {
    let bits = dpi_context_bits(context);
    if !valid_dpi_bits(bits, true) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if PROCESS_DPI.compare_exchange(0, bits & !DPI_PROCESS, Ordering::AcqRel, Ordering::Acquire).is_err() {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn SetThreadDpiAwarenessContext(context: isize) -> isize {
    // user32 26100.712 ff72/1006e: explicit calls share a process-wide
    // latch, even when validation fails or no ETW session is listening.
    static SENT: std::sync::Once = std::sync::Once::new();
    let previous = set_thread_dpi_context(context);
    SENT.call_once(crate::advapi32::trace_mixed_dpi);
    previous
}

pub(crate) unsafe fn set_thread_dpi_context(context: isize) -> isize {
    let bits = dpi_context_bits(context);
    if !valid_dpi_bits(bits, true) {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    // A PROCESS-tagged token restores inheritance, even if the process
    // switched awareness between the save and the restore.
    let next = if bits & DPI_PROCESS != 0 { 0 } else { bits };
    THREAD_DPI.with(|slot| match slot.replace(next) {
        0 => (process_dpi_context() | DPI_PROCESS) as isize,
        old => old as isize,
    })
}

pub unsafe extern "win64" fn GetThreadDpiAwarenessContext() -> isize {
    thread_dpi_context() as isize
}

pub unsafe extern "win64" fn GetWindowDpiAwarenessContext(hwnd: HWND) -> isize {
    if !window::desktop_handle_allowed(hwnd as usize) { return 0; }
    if hwnd as usize == window::DESKTOP_HWND {
        return DPI_PER_MONITOR_V2 as isize;
    }
    let Some(w) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    w.dpi_context as isize
}

pub unsafe extern "win64" fn AreDpiAwarenessContextsEqual(a: isize, b: isize) -> BOOL {
    let (a, b) = (dpi_context_bits(a), dpi_context_bits(b));
    (valid_dpi_bits(a, false) && valid_dpi_bits(b, false) && (a & !DPI_PROCESS) == (b & !DPI_PROCESS)) as BOOL
}

pub unsafe extern "win64" fn GetDpiAwarenessContextForProcess(process: HANDLE) -> isize {
    if !process.is_null() {
        let pid = crate::kernel32::process::GetProcessId(process);
        if pid == 0 {
            return 0;
        }
        if pid != crate::kernel32::process::GetCurrentProcessId() {
            set_error(err::ERROR_ACCESS_DENIED);
            return 0;
        }
    }
    process_dpi_context() as isize
}

pub unsafe extern "win64" fn SetProcessDpiAwarenessInternal(value: i32) -> BOOL {
    if !(0..=2).contains(&value) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    SetProcessDpiAwarenessContext(-1 - value as isize)
}

pub unsafe extern "win64" fn GetProcessDpiAwarenessInternal(process: HANDLE, value: *mut i32) -> BOOL {
    if value.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let context = GetDpiAwarenessContextForProcess(process);
    if context == 0 {
        return FALSE;
    }
    value.write_unaligned((context & 0xf) as i32);
    TRUE
}

fn dpi_hresult(ok: BOOL) -> HRESULT {
    if ok != FALSE {
        S_OK
    } else {
        (0x8007_0000u32 | (crate::teb::last_error() & 0xffff)) as HRESULT
    }
}

pub unsafe extern "win64" fn GetProcessDpiAwareness(process: HANDLE, value: *mut i32) -> HRESULT {
    dpi_hresult(GetProcessDpiAwarenessInternal(process, value))
}

pub unsafe extern "win64" fn SetProcessDpiAwareness(value: i32) -> HRESULT {
    dpi_hresult(SetProcessDpiAwarenessInternal(value))
}

pub unsafe extern "win64" fn SetThreadDpiHostingBehavior(value: i32) -> i32 {
    if !(0..=1).contains(&value) {
        set_error(e::INVALID_PARAMETER);
        return -1;
    }
    DPI_HOSTING.with(|slot| slot.replace(value))
}

pub unsafe extern "win64" fn GetThreadDpiHostingBehavior() -> i32 {
    thread_dpi_hosting()
}

pub unsafe extern "win64" fn GetWindowDpiHostingBehavior(hwnd: HWND) -> i32 {
    if !window::desktop_handle_allowed(hwnd as usize) { return -1; }
    if hwnd as usize == window::DESKTOP_HWND {
        return 0;
    }
    let Some(w) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return -1;
    };
    w.dpi_hosting
}

pub unsafe extern "win64" fn EnableNonClientDpiScaling(hwnd: HWND) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    // Microsoft Learn: EnableNonClientDpiScaling supports only top-level windows.
    if w.data().style & ws::CHILD != 0 {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    // The runtime applies native non-client insets to per-monitor windows.
    if GetAwarenessFromDpiAwarenessContext(GetWindowDpiAwarenessContext(hwnd)) != 2 {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    w.data().nc_dpi_scaling = true;
    TRUE
}

pub unsafe extern "win64" fn GetSystemDpiForProcess(process: HANDLE) -> u32 {
    let ctx = GetDpiAwarenessContextForProcess(process);
    if ctx == 0 { 0 } else if ctx & 0xf == 0 { 96 } else { window::dpi() }
}

pub unsafe extern "win64" fn GetDpiForMonitorInternal(
    monitor: usize, kind: i32, x: *mut u32, y: *mut u32,
) -> BOOL {
    if !(0..=2).contains(&kind) {
        set_error(err::ERROR_BAD_ARGUMENTS);
        return FALSE;
    }
    if x.is_null() || y.is_null() {
        set_error(err::ERROR_INVALID_ADDRESS);
        return FALSE;
    }
    let Some(physical) = super::monitor::dpi_for_monitor(monitor) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    let dpi = match thread_dpi_context() & 0xf {
        0 => 96,
        1 => window::dpi(),
        _ => physical,
    };
    x.write_unaligned(dpi);
    y.write_unaligned(dpi);
    TRUE
}

pub unsafe extern "win64" fn GetDpiForMonitor(monitor: usize, kind: i32, x: *mut u32, y: *mut u32) -> HRESULT {
    dpi_hresult(GetDpiForMonitorInternal(monitor, kind, x, y))
}

pub(super) fn descendant_windows(parent: usize) -> Vec<usize> {
    // Capture descendants before calling guest code. Reentrant callbacks
    // may destroy windows or add children and must never hold a table lock.
    let mut pending = vec![parent];
    let mut seen = std::collections::HashSet::new();
    let mut children = Vec::new();
    while let Some(hwnd) = pending.pop() {
        if !seen.insert(hwnd) {
            continue;
        }
        if hwnd != parent {
            children.push(hwnd);
        }
        pending.extend(window::children_of(hwnd).into_iter().rev());
    }
    children
}

pub unsafe extern "win64" fn EnumChildWindows(parent: HWND, callback: usize, param: LPARAM) -> BOOL {
    if callback == 0 {
        return FALSE;
    }
    if parent.is_null() {
        return window::EnumWindows(callback, param);
    }
    if !window::exists(parent as usize) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    for child in descendant_windows(parent as usize) {
        if window::exists(child) && crate::call_guest8(callback, child as u64, param as u64, 0, 0, 0, 0, 0, 0) as BOOL == FALSE {
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn EnumDesktopWindows(desktop: usize, callback: usize, param: LPARAM) -> BOOL {
    if desktop != 0 {
        match station::desktop_has_windows(desktop) {
            Ok(true) => {}
            Ok(false) => return (callback != 0) as BOOL,
            Err(code) => {
                set_error(code);
                return FALSE;
            }
        }
    }
    window::EnumWindows(callback, param)
}

pub unsafe extern "win64" fn SetLastErrorEx(code: u32, kind: u32) {
    legacy::report_error(code, kind);
    set_error(code);
}

pub unsafe extern "win64" fn IsWinEventHookInstalled(event: u32) -> BOOL {
    WIN_EVENT_HOOKS.lock().unwrap().iter().any(|h| (h.event_min..=h.event_max).contains(&event)) as BOOL
}

pub unsafe extern "win64" fn NotifyWinEvent(event: u32, hwnd: HWND, object: i32, child: i32) {
    dispatch_win_event(event, hwnd as usize, object, child);
}

pub(crate) unsafe fn trigger_sound_sentry() -> BOOL {
    let (flags, win_effect) = {
        let s = spi_state().lock().unwrap();
        (s.sound_sentry_flags, s.sound_sentry_win_effect)
    };
    if (flags & 1) != 0 && matches!(win_effect, 1 | 2) {
        let fg = input::GetForegroundWindow();
        if !fg.is_null() {
            let _ = window::FlashWindow(fg, TRUE);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn AllowSetForegroundWindow(pid: u32) -> BOOL {
    input::allow_set_foreground_window(pid)
}

pub unsafe extern "win64" fn GetWindowTextLengthA(hwnd: HWND) -> i32 {
    if window::get(hwnd as usize).is_some_and(|w| w.tid == crate::teb::thread_id()) {
        return super::message::SendMessageA(hwnd, wm::GETTEXTLENGTH, 0, 0) as i32;
    }
    window::internal_text_ansi(hwnd, std::ptr::null_mut(), 0, true)
}

pub unsafe extern "win64" fn CharLowerBuffW(lpsz: LPWSTR, cch_length: u32) -> u32 {
    if lpsz.is_null() || cch_length == 0 {
        return 0;
    }
    for i in 0..cch_length as usize {
        let p = lpsz.add(i);
        p.write_unaligned(lowercase_utf16_unit(p.read_unaligned()));
    }
    cch_length
}

// Character and buffer contracts adapted from Wine 12.0-rc2
// dlls/kernelbase/string.c (Copyright 2019 Nikolay Sivov for CodeWeavers)
// and dlls/user32/lstr.c (Copyright 1993 Yngvi Sigurjonsson, 1996 Alexandre
// Julliard and Marcus Meissner). LGPL-2.1-or-later.
fn lowercase_utf16_unit(unit: u16) -> u16 {
    let Some(ch) = char::from_u32(unit.into()) else { return unit };
    let mut iter = ch.to_lowercase();
    match (iter.next(), iter.next()) {
        (Some(c), None) if c.len_utf16() == 1 => c as u16,
        _ => unit,
    }
}

pub unsafe extern "win64" fn CharLowerW(text: LPWSTR) -> LPWSTR {
    if text as usize <= 0xffff {
        return lowercase_utf16_unit(text as usize as u16) as usize as LPWSTR;
    }
    CharLowerBuffW(text, crate::strings::wcslen(text) as u32);
    text
}

unsafe fn case_ansi(text: LPSTR, count: u32, upper: bool) -> u32 {
    if text.is_null() || count == 0 {
        return 0;
    }
    let bytes = std::slice::from_raw_parts(text, count as usize);
    let Ok(s) = std::str::from_utf8(bytes) else {
        set_error(crate::types::err::ERROR_NO_UNICODE_TRANSLATION);
        return 0;
    };
    let map = if upper { uppercase_utf16_unit } else { lowercase_utf16_unit };
    let units = s.encode_utf16().map(map).collect::<Vec<_>>();
    let result = String::from_utf16_lossy(&units);
    if result.len() > count as usize {
        set_error(crate::types::err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(result.as_ptr(), text, result.len());
    result.len() as u32
}

pub unsafe extern "win64" fn CharLowerBuffA(text: LPSTR, count: u32) -> u32 {
    case_ansi(text, count, false)
}

pub unsafe extern "win64" fn CharUpperBuffA(text: LPSTR, count: u32) -> u32 {
    case_ansi(text, count, true)
}

unsafe fn case_string_ansi(text: LPSTR, upper: bool) -> LPSTR {
    if text as usize <= 0xffff {
        let mut byte = text as usize as u8;
        if byte.is_ascii() {
            byte = if upper { byte.to_ascii_uppercase() } else { byte.to_ascii_lowercase() };
        }
        return byte as usize as LPSTR;
    }
    let len = crate::strings::strlen(text);
    if let Ok(n) = u32::try_from(len) {
        let written = case_ansi(text, n, upper);
        if written != 0 {
            text.add(written as usize).write(0);
        }
    }
    text
}

pub unsafe extern "win64" fn CharUpperA(text: LPSTR) -> LPSTR {
    case_string_ansi(text, true)
}

pub unsafe extern "win64" fn CharLowerA(text: LPSTR) -> LPSTR {
    case_string_ansi(text, false)
}

pub unsafe extern "win64" fn CharNextExA(cp: u16, current: LPCSTR, _flags: u32) -> LPSTR {
    if current.is_null() || current.read() == 0 {
        return current.cast_mut();
    }
    let dbcs = crate::kernel32::string::IsDBCSLeadByteEx(cp.into(), current.read()) != FALSE;
    current.add(if dbcs && current.add(1).read() != 0 { 2 } else { 1 }).cast_mut()
}

pub unsafe extern "win64" fn CharNextA(current: LPCSTR) -> LPSTR {
    CharNextExA(0, current, 0)
}

pub unsafe extern "win64" fn CharPrevExA(cp: u16, start: LPCSTR, current: LPCSTR, _flags: u32) -> LPSTR {
    if start.is_null() || current <= start {
        return current.cast_mut();
    }
    let pair = current as usize - start as usize >= 2
        && crate::kernel32::string::IsDBCSLeadByteEx(cp.into(), current.sub(2).read()) != FALSE;
    current.sub(if pair { 2 } else { 1 }).cast_mut()
}

pub unsafe extern "win64" fn CharPrevA(start: LPCSTR, current: LPCSTR) -> LPSTR {
    CharPrevExA(0, start, current, 0)
}

pub unsafe extern "win64" fn CharNextW(current: LPCWSTR) -> LPWSTR {
    if current.is_null() || current.read_unaligned() == 0 {
        current.cast_mut()
    } else {
        current.add(1).cast_mut()
    }
}

pub unsafe extern "win64" fn CharPrevW(start: LPCWSTR, current: LPCWSTR) -> LPWSTR {
    if start.is_null() || current <= start {
        current.cast_mut()
    } else {
        current.sub(1).cast_mut()
    }
}

// Use the same CT_CTYPE1 data as GetStringType. A single non-ASCII
// byte is never a complete character with the runtime's UTF-8 ACP.
unsafe fn char_has_type(ch: u16, mask: u16) -> BOOL {
    let mut bits = 0;
    crate::kernel32::string::GetStringTypeW(1, &ch, 1, &mut bits);
    (bits & mask != 0) as BOOL
}

pub unsafe extern "win64" fn IsCharAlphaW(ch: u16) -> BOOL {
    char_has_type(ch, 0x0100)
}

pub unsafe extern "win64" fn IsCharAlphaA(ch: u8) -> BOOL {
    (ch.is_ascii() && IsCharAlphaW(ch.into()) != FALSE) as BOOL
}

pub unsafe extern "win64" fn IsCharAlphaNumericW(ch: u16) -> BOOL {
    char_has_type(ch, 0x0100 | 0x0004)
}

pub unsafe extern "win64" fn IsCharAlphaNumericA(ch: u8) -> BOOL {
    (ch.is_ascii() && IsCharAlphaNumericW(ch.into()) != FALSE) as BOOL
}

pub unsafe extern "win64" fn IsCharLowerW(ch: u16) -> BOOL {
    char_has_type(ch, 0x0002)
}

pub unsafe extern "win64" fn IsCharLowerA(ch: u8) -> BOOL {
    (ch.is_ascii() && IsCharLowerW(ch.into()) != FALSE) as BOOL
}

pub unsafe extern "win64" fn IsCharUpperW(ch: u16) -> BOOL {
    char_has_type(ch, 0x0001)
}

pub unsafe extern "win64" fn IsCharUpperA(ch: u8) -> BOOL {
    (ch.is_ascii() && IsCharUpperW(ch.into()) != FALSE) as BOOL
}

// win32kfull 26100 RVA 0x2a1a10 -> 0x293e5c copies two 256-byte
// tables to session offsets 0x564 and 0x664. USER32's A entry points
// (e.g. RVAs 0x56b00 and 0x59cf0) index them one byte at a time.
static ANSI_OEM: std::sync::RwLock<Option<[[u8; 256]; 2]>> = std::sync::RwLock::new(None);

pub(crate) unsafe extern "win64" fn init_ansi_oem(to_ansi: LPCSTR, to_oem: LPCSTR) -> BOOL {
    if !guest::valid(to_ansi as usize, 256, false) || !guest::valid(to_oem as usize, 256, false) {
        return FALSE;
    }
    let pair = [to_ansi.cast::<[u8; 256]>().read_unaligned(), to_oem.cast::<[u8; 256]>().read_unaligned()];
    *ANSI_OEM.write().unwrap_or_else(|e| e.into_inner()) = Some(pair);
    TRUE
}

unsafe fn transcode_ansi(src: LPCSTR, dst: LPSTR, count: u32, to_oem: bool) -> BOOL {
    use crate::kernel32::string::{GetACP, GetOEMCP};
    if src.is_null() || dst.is_null() {
        return FALSE;
    }
    if count == 0 { return TRUE; }
    if !guest::valid(src as usize, count as usize, false) || !guest::valid(dst as usize, count as usize, true) {
        return FALSE;
    }
    let table = ANSI_OEM.read().unwrap_or_else(|e| e.into_inner())
        .as_ref().map(|pair| pair[to_oem as usize]);
    if let Some(table) = table {
        for i in 0..count as usize {
            dst.add(i).write(table[src.add(i).read() as usize]);
        }
        return TRUE;
    }
    let (from, to) = if to_oem { (GetACP(), GetOEMCP()) } else { (GetOEMCP(), GetACP()) };
    // The process can use identical ANSI and OEM pages. In that case all
    // bytes, including embedded NUL and incomplete sequences, are preserved.
    if from == to {
        std::ptr::copy(src, dst, count as usize);
        return TRUE;
    }
    let input = std::slice::from_raw_parts(src, count as usize);
    let result = crate::kernel32::string::decode_cp_to_utf16(from, input)
        .and_then(|units| crate::kernel32::string::encode_utf16_to_cp(to, &units, None));
    match result {
        Ok((bytes, _)) if bytes.len() <= count as usize => {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            TRUE
        }
        other => {
            set_error(other.err().unwrap_or(crate::types::err::ERROR_INSUFFICIENT_BUFFER));
            FALSE
        }
    }
}

pub unsafe extern "win64" fn CharToOemBuffA(src: LPCSTR, dst: LPSTR, count: u32) -> BOOL {
    transcode_ansi(src, dst, count, true)
}

pub unsafe extern "win64" fn OemToCharBuffA(src: LPCSTR, dst: LPSTR, count: u32) -> BOOL {
    transcode_ansi(src, dst, count, false)
}

pub unsafe extern "win64" fn CharToOemBuffW(src: LPCWSTR, dst: LPSTR, count: u32) -> BOOL {
    if src.is_null() || dst.is_null() || src.cast::<u8>() == dst.cast_const() || count > i32::MAX as u32 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if count == 0 {
        return TRUE;
    }
    // As in Wine the destination has at most two bytes per input unit.
    // UTF-8 can exceed that bound. Fail without writing a partial sequence.
    let units = (0..count as usize).map(|i| src.add(i).read_unaligned()).collect::<Vec<_>>();
    let bytes = String::from_utf16_lossy(&units);
    if bytes.len() > count as usize * 2 {
        set_error(crate::types::err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
    TRUE
}

pub unsafe extern "win64" fn OemToCharBuffW(src: LPCSTR, dst: LPWSTR, count: u32) -> BOOL {
    if src.is_null() || dst.is_null() || src == dst.cast::<u8>().cast_const() || count > i32::MAX as u32 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if count == 0 {
        return TRUE;
    }
    let text = String::from_utf8_lossy(std::slice::from_raw_parts(src, count as usize));
    // Snapshot the source first in case the caller provided overlapping buffers.
    let units = text.encode_utf16().collect::<Vec<_>>();
    std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), dst.cast(), units.len() * 2);
    TRUE
}

pub unsafe extern "win64" fn CharToOemA(src: LPCSTR, dst: LPSTR) -> BOOL {
    if src.is_null() || dst.is_null() {
        return FALSE;
    }
    let Some(bytes) = guest::ansi_bytes(src, 1 << 20) else { return FALSE };
    CharToOemBuffA(src, dst, bytes.len() as u32 + 1)
}

pub unsafe extern "win64" fn OemToCharA(src: LPCSTR, dst: LPSTR) -> BOOL {
    if src.is_null() || dst.is_null() {
        return FALSE;
    }
    let Some(bytes) = guest::ansi_bytes(src, 1 << 20) else { return FALSE };
    OemToCharBuffA(src, dst, bytes.len() as u32 + 1)
}

pub unsafe extern "win64" fn CharToOemW(src: LPCWSTR, dst: LPSTR) -> BOOL {
    if src.is_null() || dst.is_null() {
        return FALSE;
    }
    let Ok(count) = u32::try_from(crate::strings::wcslen(src) + 1) else { return FALSE };
    CharToOemBuffW(src, dst, count)
}

pub unsafe extern "win64" fn OemToCharW(src: LPCSTR, dst: LPWSTR) -> BOOL {
    if src.is_null() || dst.is_null() {
        return FALSE;
    }
    let Ok(count) = u32::try_from(crate::strings::strlen(src) + 1) else { return FALSE };
    OemToCharBuffW(src, dst, count)
}

/// Win32 `wsprintfA` / `wsprintfW` output buffer limit (1024 characters including NUL).
const WSPRINTF_MAX_CHARS: usize = 1023;

unsafe extern "win64" fn wsprintf_a_impl(args: *const u64) -> i32 {
    let mut va = crate::va::VaList::new(args as *const u8);
    let out = va.next_ptr::<u8>();
    let fmt = va.next_ptr::<u8>() as *const u8;
    wvsprintfA(out, fmt, va.as_ptr())
}

pub unsafe extern "win64" fn wvsprintfA(out: LPSTR, fmt: LPCSTR, args: *const u8) -> i32 {
    if out.is_null() || fmt.is_null() {
        return 0;
    }
    let Some(bytes) = crate::ucrt::printf::format_narrow_va(fmt, args) else {
        std::ptr::write_unaligned(out, 0);
        return 0;
    };
    let n = bytes.len().min(WSPRINTF_MAX_CHARS);
    if n > 0 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n);
    }
    std::ptr::write_unaligned(out.add(n), 0);
    n as i32
}

unsafe extern "win64" fn wsprintf_w_impl(args: *const u64) -> i32 {
    let mut va = crate::va::VaList::new(args as *const u8);
    let out = va.next_ptr::<u16>();
    let fmt = va.next_ptr::<u16>() as *const u16;
    wvsprintfW(out, fmt, va.as_ptr())
}

pub unsafe extern "win64" fn wvsprintfW(out: LPWSTR, fmt: LPCWSTR, args: *const u8) -> i32 {
    if out.is_null() || fmt.is_null() {
        return 0;
    }
    let Some(units) = crate::ucrt::printf::format_wide_va(fmt, args) else {
        std::ptr::write_unaligned(out, 0);
        return 0;
    };
    let n = units.len().min(WSPRINTF_MAX_CHARS);
    if n > 0 {
        std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, out as *mut u8, n * 2);
    }
    std::ptr::write_unaligned(out.add(n), 0);
    n as i32
}

win64_varargs_thunk!(wsprintfA => wsprintf_a_impl);
win64_varargs_thunk!(wsprintfW => wsprintf_w_impl);

pub unsafe extern "win64" fn GetLastActivePopup(hwnd: HWND) -> HWND {
    super::window::last_active_popup(hwnd)
}

// ---------------------------------------------------------------------------
// MessageBox
// ---------------------------------------------------------------------------

mod msgbox;
// @exports MessageBoxTimeoutA MessageBoxTimeoutW
pub use msgbox::{MessageBoxTimeoutA, MessageBoxTimeoutW};
// @exports MessageBoxExA MessageBoxExW MessageBoxIndirectA MessageBoxIndirectW
pub use msgbox::{MessageBoxExA, MessageBoxExW, MessageBoxIndirectA, MessageBoxIndirectW};

const MB_TYPEMASK: u32 = 0xF;
const MB_ICONMASK: u32 = 0xF0;
const MB_ICONHAND: u32 = 0x10;
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDABORT: i32 = 3;
const IDRETRY: i32 = 4;
const IDIGNORE: i32 = 5;
const IDYES: i32 = 6;
const IDNO: i32 = 7;
const IDTRYAGAIN: i32 = 10;
const IDCONTINUE: i32 = 11;

fn box_buttons(ty: u32) -> &'static [(&'static str, i32)] {
    match ty & MB_TYPEMASK {
        0 => &[("OK", IDOK)],
        1 => &[("OK", IDOK), ("Cancel", IDCANCEL)],
        2 => &[("Abort", IDABORT), ("Retry", IDRETRY), ("Ignore", IDIGNORE)],
        3 => &[("Yes", IDYES), ("No", IDNO), ("Cancel", IDCANCEL)],
        4 => &[("Yes", IDYES), ("No", IDNO)],
        5 => &[("Retry", IDRETRY), ("Cancel", IDCANCEL)],
        6 => &[("Cancel", IDCANCEL), ("Try Again", IDTRYAGAIN), ("Continue", IDCONTINUE)],
        _ => &[("OK", IDOK)],
    }
}

fn message_box(text: Option<String>, caption: Option<String>, ty: u32) -> i32 {
    let caption = caption.unwrap_or_else(|| "Error".into());
    let text = text.unwrap_or_default();
    log::error!(target: "messagebox", "MessageBox [{caption}] {text}");
    let buttons = box_buttons(ty);
    // NSAlert assigns the default action to its first button. Keep the
    // original Windows ID paired with each rearranged label.
    let mut buttons = buttons.to_vec();
    let default = ((ty >> 8) & 3) as usize;
    if default < buttons.len() {
        buttons[..=default].rotate_right(1);
    }
    let names = buttons.iter().map(|b| b.0.to_string()).collect();
    match crate::macos::alert(caption, text, names, ty & MB_ICONMASK == MB_ICONHAND) {
        Some(i) => {
            let r = buttons[i.min(buttons.len() - 1)].1;
            log::info!(target: "messagebox", "MessageBox answer: {}", buttons[i.min(buttons.len() - 1)].0);
            r
        }
        None if buttons.len() == 1 => IDOK,
        None => {
            // Native-unsupported in headless/non-interactive mode (`PORT_HEADLESS=1` / no GUI
            // session): interactive macOS displays a real `NSAlert` above. When there is no
            // interactive desktop, Windows itself fails multi-choice `MessageBox` with 0 and
            // `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION` (1459; Microsoft Learn `MessageBox`).
            log::warn!(target: "messagebox", "MessageBox type {ty:#x}: non-interactive headless session -> 0 (ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)");
            set_error(e::REQUIRES_INTERACTIVE_WINDOWSTATION);
            0
        }
    }
}

pub unsafe extern "win64" fn MessageBoxW(_hwnd: HWND, text: LPCWSTR, caption: LPCWSTR, ty: u32) -> i32 {
    message_box(crate::strings::from_wide_opt(text), crate::strings::from_wide_opt(caption), ty)
}

pub unsafe extern "win64" fn MessageBoxA(_hwnd: HWND, text: LPCSTR, caption: LPCSTR, ty: u32) -> i32 {
    message_box(crate::strings::from_ansi_opt(text), crate::strings::from_ansi_opt(caption), ty)
}

/// ANSI resource strings use the low word of the resource ID and a
/// zero-sized ANSI output buffer returns -1 (Wine 12.0-rc2 kernelbase/string.c).
pub unsafe extern "win64" fn LoadStringA(instance: HINSTANCE, id: u32, out: LPSTR, cap: i32) -> i32 {
    if cap == 0 {
        return -1;
    }
    if out.is_null() || cap < 0 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let mut resource: LPCWSTR = std::ptr::null();
    let len = LoadStringW(instance, id & 0xffff, (&mut resource as *mut LPCWSTR).cast(), 0);
    if len <= 0 || resource.is_null() {
        out.write(0);
        return 0;
    }
    let units = (0..len as usize).map(|i| resource.add(i).read_unaligned()).collect::<Vec<_>>();
    let s = String::from_utf16_lossy(&units);
    let mut n = s.len().min(cap as usize - 1);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    std::ptr::copy_nonoverlapping(s.as_ptr(), out, n);
    out.add(n).write(0);
    n as i32
}

const RT_STRING: usize = 6;

/// Load a string resource from `hinstance`'s `RT_STRING` table (16 strings per block).
///
/// Follows the Win32 `LoadStringW` contract:
/// * `block_id = (u_id >> 4) + 1`, `index = u_id & 0x0F`.
/// * When `cch_buffer_max == 0`, writes a read-only `*const u16` pointer directly into
///   the resource block at `*(lp_buffer as *mut *const u16)` and returns the UTF-16 code-unit
///   length (without NUL termination).
/// * When `cch_buffer_max > 0`, copies up to `cch_buffer_max - 1` UTF-16 code units, writes
///   a trailing NUL terminator, and returns the number of copied code units (excluding NUL).
pub unsafe extern "win64" fn LoadStringW(
    hinstance: HINSTANCE,
    u_id: u32,
    lp_buffer: LPWSTR,
    cch_buffer_max: i32,
) -> i32 {
    if lp_buffer.is_null() || cch_buffer_max < 0 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let block_id = ((u_id >> 4) as usize).wrapping_add(1);
    let index = (u_id & 0x0F) as usize;
    if block_id == 0 || block_id > 0xFFFF {
        if cch_buffer_max > 0 {
            std::ptr::write_unaligned(lp_buffer, 0);
        } else {
            std::ptr::write_unaligned(lp_buffer as *mut *const u16, std::ptr::null());
        }
        set_error(e::RESOURCE_NAME_NOT_FOUND);
        return 0;
    }
    if hinstance.is_null() && crate::try_loader().is_none() {
        if cch_buffer_max > 0 {
            std::ptr::write_unaligned(lp_buffer, 0);
        } else {
            std::ptr::write_unaligned(lp_buffer as *mut *const u16, std::ptr::null());
        }
        set_error(e::RESOURCE_TYPE_NOT_FOUND);
        return 0;
    }
    let hres = crate::kernel32::module::FindResourceW(
        hinstance,
        block_id as LPCWSTR,
        RT_STRING as LPCWSTR,
    );
    if hres.is_null() {
        if cch_buffer_max > 0 {
            std::ptr::write_unaligned(lp_buffer, 0);
        } else {
            std::ptr::write_unaligned(lp_buffer as *mut *const u16, std::ptr::null());
        }
        return 0;
    }
    let byte_size = crate::kernel32::module::SizeofResource(hinstance, hres) as usize;
    let hglob = crate::kernel32::module::LoadResource(hinstance, hres);
    if hglob.is_null() {
        if cch_buffer_max > 0 {
            std::ptr::write_unaligned(lp_buffer, 0);
        } else {
            std::ptr::write_unaligned(lp_buffer as *mut *const u16, std::ptr::null());
        }
        set_error(crate::types::err::ERROR_RESOURCE_DATA_NOT_FOUND);
        return 0;
    }
    let ptr = crate::kernel32::module::LockResource(hglob) as *const u8;
    if ptr.is_null() || byte_size < 2 {
        if cch_buffer_max > 0 {
            std::ptr::write_unaligned(lp_buffer, 0);
        } else {
            std::ptr::write_unaligned(lp_buffer as *mut *const u16, std::ptr::null());
        }
        set_error(crate::types::err::ERROR_RESOURCE_DATA_NOT_FOUND);
        return 0;
    }

    let mut off = 0usize;
    let mut str_ptr: *const u16 = std::ptr::null();
    let mut str_len = 0usize;
    for i in 0..=index {
        let Some(after_len) = off.checked_add(2) else {
            set_error(e::INVALID_DATA);
            return 0;
        };
        if after_len > byte_size {
            if cch_buffer_max > 0 {
                std::ptr::write_unaligned(lp_buffer, 0);
            } else {
                std::ptr::write_unaligned(lp_buffer as *mut *const u16, std::ptr::null());
            }
            set_error(crate::types::err::ERROR_RESOURCE_DATA_NOT_FOUND);
            return 0;
        }
        let entry_len = std::ptr::read_unaligned(ptr.add(off) as *const u16) as usize;
        off = after_len;
        let Some(entry_bytes) = entry_len.checked_mul(2) else {
            set_error(e::INVALID_DATA);
            return 0;
        };
        let Some(after_str) = off.checked_add(entry_bytes) else {
            set_error(e::INVALID_DATA);
            return 0;
        };
        if after_str > byte_size {
            if cch_buffer_max > 0 {
                std::ptr::write_unaligned(lp_buffer, 0);
            } else {
                std::ptr::write_unaligned(lp_buffer as *mut *const u16, std::ptr::null());
            }
            set_error(crate::types::err::ERROR_RESOURCE_DATA_NOT_FOUND);
            return 0;
        }
        if i == index {
            str_ptr = ptr.add(off) as *const u16;
            str_len = entry_len;
            break;
        }
        off = after_str;
    }

    if str_len == 0 {
        if cch_buffer_max > 0 {
            std::ptr::write_unaligned(lp_buffer, 0);
        } else {
            std::ptr::write_unaligned(lp_buffer as *mut *const u16, std::ptr::null());
        }
        set_error(e::RESOURCE_NAME_NOT_FOUND);
        return 0;
    }

    if cch_buffer_max == 0 {
        std::ptr::write_unaligned(lp_buffer as *mut *const u16, str_ptr);
        set_error(0);
        return str_len.min(i32::MAX as usize) as i32;
    }

    let copy_len = str_len.min((cch_buffer_max - 1) as usize);
    for i in 0..copy_len {
        let ch = std::ptr::read_unaligned(str_ptr.add(i));
        std::ptr::write_unaligned(lp_buffer.add(i), ch);
    }
    std::ptr::write_unaligned(lp_buffer.add(copy_len), 0);
    set_error(0);
    copy_len as i32
}

// ---------------------------------------------------------------------------
// Character casing & text/control drawing
// ---------------------------------------------------------------------------

#[inline]
fn uppercase_utf16_unit(u: u16) -> u16 {
    if (b'a' as u16..=b'z' as u16).contains(&u) {
        return u - 32;
    }
    if let Some(ch) = char::from_u32(u as u32) {
        let mut upper = ch.to_uppercase();
        if let (Some(first), None) = (upper.next(), upper.next()) {
            let cp = first as u32;
            if cp <= 0xFFFF {
                return cp as u16;
            }
        }
    }
    u
}

pub unsafe extern "win64" fn CharUpperBuffW(lpsz: LPWSTR, cch_length: u32) -> u32 {
    if lpsz.is_null() || cch_length == 0 {
        return 0;
    }
    for i in 0..(cch_length as usize) {
        let p = lpsz.add(i);
        let u = p.read_unaligned();
        p.write_unaligned(uppercase_utf16_unit(u));
    }
    cch_length
}

pub unsafe extern "win64" fn CharUpperW(lpsz: LPWSTR) -> LPWSTR {
    if lpsz.is_null() {
        return std::ptr::null_mut();
    }
    let addr = lpsz as usize;
    if addr <= 0xFFFF {
        return uppercase_utf16_unit(addr as u16) as usize as LPWSTR;
    }
    let mut i = 0usize;
    loop {
        let p = lpsz.add(i);
        let u = p.read_unaligned();
        if u == 0 {
            break;
        }
        p.write_unaligned(uppercase_utf16_unit(u));
        i += 1;
    }
    lpsz
}

const DT_WORDBREAK: u32 = 0x0010;
const DT_SINGLELINE: u32 = 0x0020;
const DT_CALCRECT: u32 = 0x0400;
const DT_NOPREFIX: u32 = 0x0800;

unsafe fn measure_u16_width(hdc: usize, units: &[u16]) -> Option<i32> {
    let mut sz = crate::misc::gdi32::SIZE { cx: 0, cy: 0 };
    let ptr = if units.is_empty() { std::ptr::null() } else { units.as_ptr() };
    if crate::misc::gdi32::GetTextExtentPoint32W(hdc, ptr, units.len() as i32, &mut sz) == FALSE {
        return None;
    }
    Some(sz.cx)
}

unsafe fn wrap_paragraph_wordbreak(hdc: usize, para: &[u16], max_w: i32) -> Option<Vec<Vec<u16>>> {
    if para.is_empty() {
        return Some(vec![Vec::new()]);
    }
    let mut out: Vec<Vec<u16>> = Vec::new();
    let mut cur: Vec<u16> = Vec::new();
    let mut i = 0usize;
    let is_ws = |u: u16| u == b' ' as u16 || u == b'\t' as u16;

    while i < para.len() {
        let sep_start = i;
        while i < para.len() && is_ws(para[i]) {
            i += 1;
        }
        let sep = &para[sep_start..i];
        let word_start = i;
        while i < para.len() && !is_ws(para[i]) {
            i += 1;
        }
        let word = &para[word_start..i];

        if cur.is_empty() {
            if out.is_empty() {
                cur.extend_from_slice(sep);
            }
            cur.extend_from_slice(word);
            continue;
        }
        if word.is_empty() {
            // Trailing whitespace at end of paragraph.
            continue;
        }

        let mut cand = Vec::with_capacity(cur.len() + sep.len() + word.len());
        cand.extend_from_slice(&cur);
        cand.extend_from_slice(sep);
        cand.extend_from_slice(word);
        if measure_u16_width(hdc, &cand)? <= max_w {
            cur = cand;
        } else {
            out.push(std::mem::take(&mut cur));
            cur.extend_from_slice(word);
        }
    }
    out.push(cur);
    Some(out)
}

mod text;
// @exports DrawTextA DrawTextW DrawTextExA DrawTextExW
// @exports GetTabbedTextExtentA GetTabbedTextExtentW TabbedTextOutA TabbedTextOutW
pub use self::text::{
    DrawTextA, DrawTextW, DrawTextExA, DrawTextExW,
    GetTabbedTextExtentA, GetTabbedTextExtentW, TabbedTextOutA, TabbedTextOutW,
};

pub unsafe extern "win64" fn DrawFrameControl(
    hdc: usize,
    lprc: *mut RECT,
    u_type: u32,
    u_state: u32,
) -> BOOL {
    const DFCS_ADJUSTRECT: u32 = 0x2000;
    if hdc == 0 || lprc.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut rc = lprc.read_unaligned();
    match crate::misc::gdi32::draw_frame_control(hdc, rc.left, rc.top, rc.right, rc.bottom, u_type, u_state) {
        Ok(inset) => {
            if (u_state & DFCS_ADJUSTRECT) != 0 {
                rc.left = rc.left.saturating_add(inset);
                rc.top = rc.top.saturating_add(inset);
                rc.right = rc.right.saturating_sub(inset);
                rc.bottom = rc.bottom.saturating_sub(inset);
                lprc.write_unaligned(rc);
            }
            TRUE
        }
        Err(()) => {
            set_error(e::INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn GetProcessUIContextInformation(
    process: HANDLE,
    info: *mut crate::misc::win32u::ProcessUiContextInformation,
) -> BOOL {
    crate::misc::win32u::NtUserGetProcessUIContextInformation(process, info)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn set_process_windows_ghosting_disabled_for_test(disabled: bool) {
        legacy::tests::set_process_windows_ghosting_disabled_for_test(disabled);
    }

    pub(in crate::user32) fn set_force_defer_guest_hooks(defer: bool) {
        FORCE_DEFER_GUEST_HOOKS.store(defer, Ordering::Release);
    }

    unsafe fn read_wide_unaligned(p: *const u16) -> String {
        String::from_utf16_lossy(&crate::strings::wide_vec_unaligned(p))
    }

    #[test]
    fn window_from_dc_recognizes_only_live_bindings() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let hwnd = window::create_virtual_dialog_hwnd(
            "WindowDcTests", "", 0, WNDPROC_HANDLE_DEF_WINDOW_W,
        ) as HWND;
        assert!(!hwnd.is_null());
        unsafe {
            let dc = window::GetDC(hwnd);
            let mem = crate::misc::gdi32::CreateCompatibleDC(dc);
            let api: unsafe extern "win64" fn(usize) -> HWND = WindowFromDC;
            assert_eq!(crate::lookup("user32.dll", "WindowFromDC"), Some(api as *const ()));
            assert_eq!(api(dc), hwnd);
            let screen = window::GetDC(NULL);
            assert_eq!(api(screen), window::GetDesktopWindow());
            assert_eq!(window::ReleaseDC(NULL, screen), 1);
            assert_eq!(window::ReleaseDC(hwnd, dc), 1);
            assert!(api(dc).is_null());
            let dc = window::GetDC(hwnd);
            assert_eq!(api(dc), hwnd);
            assert!(api(mem).is_null());
            assert!(api(usize::MAX).is_null());
            assert_eq!(crate::misc::gdi32::DeleteDC(mem), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert!(api(dc).is_null());
        }
    }

    #[test]
    fn clipboard_reads_are_bounded_and_release_movable_handles() {
        use crate::kernel32::memory::{GlobalFree, GlobalLock, GlobalUnlock};
        unsafe {
            let h = alloc_clipboard_bytes(&[b'A', 0, b'B', 0, 0, 0]);
            assert_ne!(h, 0);
            assert_eq!(read_clipboard_text(h, true).as_deref(), Some("AB"));
            assert_eq!(read_clipboard_text(h, false).as_deref(), Some("A"));
            assert!(!GlobalLock(h as HANDLE).is_null());
            assert_eq!(GlobalUnlock(h as HANDLE), FALSE);
            assert!(GlobalFree(h as HANDLE).is_null());
        }
    }

    #[test]
    fn dpi_contexts_validate_and_restore_process_inheritance() {
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        struct Reset(u32, u32, i32);
        impl Drop for Reset {
            fn drop(&mut self) {
                PROCESS_DPI.store(self.0, Ordering::Release);
                THREAD_DPI.with(|s| s.set(self.1));
                DPI_HOSTING.with(|s| s.set(self.2));
            }
        }
        let _reset = Reset(
            PROCESS_DPI.swap(0, Ordering::AcqRel),
            THREAD_DPI.with(|s| s.replace(0)),
            DPI_HOSTING.with(|s| s.replace(0)),
        );
        unsafe {
            let current = crate::kernel32::process::GetCurrentProcess();
            let null = std::ptr::null_mut();
            assert_eq!(GetProcessDpiAwareness(current, std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(SetProcessDpiAwareness(3), E_INVALIDARG);
            assert_eq!(SetThreadDpiAwarenessContext(0x6012), 0);
            assert_eq!(GetAwarenessFromDpiAwarenessContext(0), -1);
            assert_eq!(AreDpiAwarenessContextsEqual(0, 0), FALSE);
            assert_eq!(AreDpiAwarenessContextsEqual(-3, -4), FALSE);
            assert_eq!(IsValidDpiAwarenessContext(-5), TRUE);
            assert_eq!(GetDpiFromDpiAwarenessContext(-5), 96);
            assert_eq!(GetDpiFromDpiAwarenessContext(-3), 0);
            assert_eq!(GetDpiFromDpiAwarenessContext(-2), window::dpi());
            let old = SetThreadDpiAwarenessContext(-1);
            assert_eq!(AreDpiAwarenessContextsEqual(old, -4), TRUE);
            assert_eq!(IsProcessDPIAware(), FALSE);
            assert_eq!(SetProcessDpiAwareness(1), S_OK);
            assert_eq!(SetProcessDpiAwareness(2), 0x8007_0005u32 as HRESULT);
            let mut storage = [0xa5u8; 6];
            let result = storage.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(GetProcessDpiAwareness(null, result), S_OK);
            assert_eq!(result.read_unaligned(), 1);
            assert_eq!(GetProcessDpiAwareness(current, result), S_OK);
            assert_eq!(GetProcessDpiAwareness(0x1234usize as HANDLE, result), 0x8007_0006u32 as HRESULT);
            assert_eq!(result.read_unaligned(), 1);
            assert_eq!((storage[0], storage[5]), (0xa5, 0xa5));
            assert_eq!(IsProcessDPIAware(), FALSE);
            assert_eq!(std::thread::spawn(|| thread_dpi_context() & 0xf).join().unwrap(), 1);
            let previous = SetThreadDpiAwarenessContext(old);
            assert_eq!(AreDpiAwarenessContextsEqual(previous, -1), TRUE);
            assert_eq!(AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), -2), TRUE);
            assert_eq!(SetThreadDpiHostingBehavior(1), 0);
            assert_eq!(SetThreadDpiHostingBehavior(99), -1);
            assert_eq!(GetThreadDpiHostingBehavior(), 1);
            assert_eq!(SetThreadDpiHostingBehavior(0), 1);
        }
    }

    #[test]
    fn rect_subtraction_aliased_and_odd_buffers() {
        let mut raw = [0xa5u8; 18];
        unsafe {
            let rect = raw.as_mut_ptr().add(1).cast::<RECT>();
            assert_eq!(SetRect(rect, 0, 0, 20, 10), TRUE);
            assert_eq!(SubtractRect(rect, rect, &RECT::new(4, 0, 8, 10)), TRUE);
            assert_eq!(EqualRect(rect, &RECT::new(0, 0, 20, 10)), TRUE);
            assert_eq!(SubtractRect(rect, rect, &RECT::new(-2, 0, 8, 12)), TRUE);
            assert_eq!(rect.read_unaligned(), RECT::new(8, 0, 20, 10));
            assert_eq!(OffsetRect(rect, 2, -1), TRUE);
            assert_eq!(InflateRect(rect, 4, 2), TRUE);
            assert_eq!(rect.read_unaligned(), RECT::new(6, -3, 26, 11));
            assert_eq!(SubtractRect(rect, &RECT::new(7, 1, 20, 5), rect), FALSE);
            assert_eq!(IsRectEmpty(rect), TRUE);
            assert_eq!(SubtractRect(std::ptr::null_mut(), rect, rect), FALSE);
            assert_eq!((raw[0], raw[17]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn installed_ansi_oem_tables_are_copied_as_a_pair() {
        let mut a = std::array::from_fn::<u8, 256, _>(|i| i as u8);
        let mut b = a;
        a[250] = b'Q';
        b[b'Q' as usize] = 250;
        unsafe {
            let prior = *ANSI_OEM.read().unwrap();
            assert_eq!(init_ansi_oem(a.as_ptr(), b.as_ptr()), TRUE);
            a.fill(0);
            assert_eq!(init_ansi_oem(a.as_ptr(), std::ptr::null()), FALSE);
            let mut bytes = [250, 0, 250];
            let r = OemToCharBuffA(bytes.as_ptr(), bytes.as_mut_ptr(), 3);
            let decoded = bytes;
            let r2 = CharToOemA(bytes.as_ptr(), bytes.as_mut_ptr());
            *ANSI_OEM.write().unwrap() = prior;
            assert_eq!((r, r2), (TRUE, TRUE));
            assert_eq!(&decoded, b"Q\0Q");
            assert_eq!(bytes, [250, 0, b'Q']);
        }
    }

    #[test]
    fn character_navigation_conversion_and_ansi_resource_edges() {
        unsafe {
            let mut ansi = *b"aB\0d!";
            assert_eq!(CharUpperBuffA(ansi.as_mut_ptr(), 4), 4);
            assert_eq!(&ansi, b"AB\0D!");
            assert_eq!(CharLowerA(ansi.as_mut_ptr()), ansi.as_mut_ptr());
            assert_eq!(&ansi, b"ab\0D!");
            assert_eq!(CharUpperA(b'z' as usize as LPSTR) as usize, b'Z' as usize);
            assert_eq!(CharLowerW(0xc9usize as LPWSTR) as usize, 0xe9);
            assert_eq!(IsCharAlphaW(0xe9), TRUE);
            assert_eq!(IsCharUpperA(b'Q'), TRUE);
            assert_eq!(IsCharAlphaNumericA(b'9'), TRUE);
            assert_eq!(IsCharAlphaA(b'9'), FALSE);
            assert_eq!(IsCharLowerA(b'!'), FALSE);
            let dbcs = [0x81u8, 0x40, 0x81, 0];
            let first = dbcs.as_ptr();
            let next = CharNextExA(932, first, 0);
            assert_eq!(next, first.add(2).cast_mut());
            assert_eq!(CharPrevExA(932, first, next, 0), first.cast_mut());
            assert_eq!(CharNextExA(932, next, 0), first.add(3).cast_mut());
            assert_eq!(CharNextA(first.add(3)), first.add(3).cast_mut());
            let mut wide = [0xccu8; 12];
            let w = wide.as_mut_ptr().add(1).cast::<u16>();
            let input = "Éy\0".as_bytes();
            assert_eq!(OemToCharW(input.as_ptr(), w), TRUE);
            assert_eq!(CharLowerBuffW(w, 2), 2);
            assert_eq!(CharNextW(w), w.add(1));
            assert_eq!(CharPrevW(w, w.add(1)), w);
            let mut out = [0xa5u8; 7];
            assert_eq!(CharToOemW(w, out.as_mut_ptr()), TRUE);
            assert_eq!(&out[..4], "éy\0".as_bytes());
            assert_eq!(out[4], 0xa5);
            assert_eq!(CharToOemBuffA(out.as_ptr(), out.as_mut_ptr(), 4), TRUE);
            assert_eq!(OemToCharBuffA(std::ptr::null(), out.as_mut_ptr(), 1), FALSE);
            assert_eq!(LoadStringA(std::ptr::null_mut(), 1, out.as_mut_ptr(), 0), -1);
            assert_eq!(out[0], 0xc3);
            let args = [0x23u64];
            assert_eq!(wvsprintfA(out.as_mut_ptr(), b"%02X\0".as_ptr(), args.as_ptr().cast()), 2);
            assert_eq!(&out[..3], b"23\0");
        }
    }

    #[test]
    fn rects_and_metrics() {
        unsafe {
            let mut r = RECT::default();
            assert_eq!(IsRectEmpty(&r), TRUE);
            SetRect(&mut r, 0, 0, 10, 5);
            assert_eq!(IsRectEmpty(&r), FALSE);
            let mut i = RECT::default();
            let o = RECT::new(5, 2, 20, 20);
            assert_eq!(IntersectRect(&mut i, &r, &o), TRUE);
            assert_eq!(i, RECT::new(5, 2, 10, 5));
            let mut u = RECT::default();
            UnionRect(&mut u, &r, &o);
            assert_eq!(u, RECT::new(0, 0, 20, 20));
            assert_eq!(PtInRect(&r, 3 | (4u64 << 32)), TRUE);
            assert_eq!(PtInRect(&r, 10), FALSE);
            assert!(GetSystemMetrics(0) > 0);
            assert!(GetSystemMetrics(80) >= 1);
        }
    }

    #[test]
    fn spi_accessibility() {
        unsafe {
            let mut sk = [0xAAu8; 8];
            assert_eq!(SystemParametersInfoA(SPI_GETSTICKYKEYS, 8, sk.as_mut_ptr(), 0), TRUE);
            assert_eq!(&sk, &[8, 0, 0, 0, 0, 0, 0, 0]);
            assert_eq!(SystemParametersInfoA(SPI_SETSTICKYKEYS, 8, sk.as_mut_ptr(), 0), TRUE);
        }
    }

    #[test]
    fn clipboard_owner_viewer_and_listener_support_reentrant_delayed_rendering() {
        static DRAWS: AtomicUsize = AtomicUsize::new(0);
        static RENDERS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn proc(_: HWND, msg: u32, wp: usize, _: isize) -> isize {
            if msg == WM_DRAWCLIPBOARD {
                let _ = GetClipboardOwner(); // prove the clipboard lock was released
                DRAWS.fetch_add(1, Ordering::Relaxed);
            } else if msg == WM_RENDERFORMAT {
                RENDERS.fetch_add(1, Ordering::Relaxed);
                let data = alloc_clipboard_bytes(&[3, 2, 1, 0]);
                SetClipboardData(wp as u32, data);
            }
            0
        }
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::clipboard_sync_enabled());
        std::thread::spawn(|| unsafe {
            let proc = crate::user32::register_typed_host_wndproc(proc);
            let hwnd = window::create_virtual_dialog_hwnd("ClipboardListenerTest", "", 0, proc) as HWND;
            let null = std::ptr::null_mut();
            assert_eq!(AddClipboardFormatListener(hwnd), TRUE);
            assert_eq!(AddClipboardFormatListener(hwnd), FALSE);
            assert!(SetClipboardViewer(hwnd).is_null());
            assert_eq!(GetClipboardViewer(), hwnd);
            assert_eq!(DRAWS.load(Ordering::Relaxed), 1);
            assert_eq!(OpenClipboard(hwnd), TRUE);
            assert_eq!(OpenClipboard(hwnd), TRUE);
            assert_eq!(GetOpenClipboardWindow(), hwnd);
            assert_eq!(OpenClipboard(null), FALSE);
            assert_eq!(EmptyClipboard(), TRUE);
            assert_eq!(GetClipboardOwner(), hwnd);
            let custom = RegisterClipboardFormatA(b"Port Runtime Clipboard Test\0".as_ptr());
            assert!(custom >= 0xc000);
            let name = crate::strings::to_wide_z("PORT RUNTIME CLIPBOARD TEST");
            assert_eq!(RegisterWindowMessageW(name.as_ptr()), custom);
            assert_eq!(SetClipboardData(custom, 0), 0);
            assert_eq!(SetClipboardData(15, alloc_clipboard_bytes(&[0; 24])), GetClipboardData(15));
            let mut bytes = [0x55u8; 14];
            let ids = bytes.as_mut_ptr().add(1).cast::<u32>();
            let count = ids.add(2);
            assert_eq!(GetUpdatedClipboardFormats(ids, 1, count), FALSE);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(ids.read_unaligned(), 0x55555555);
            assert_eq!(GetUpdatedClipboardFormats(ids, 2, count), TRUE);
            assert_eq!(ids.read_unaligned(), custom);
            assert_eq!(ids.add(1).read_unaligned(), 15);
            assert_eq!(GetPriorityClipboardFormat(ids, 2), custom as i32);
            assert_eq!(GetPriorityClipboardFormat([8u32, 17].as_ptr(), 2), -1);
            assert_eq!((bytes[0], bytes[13]), (0x55, 0x55));
            assert_eq!(CloseClipboard(), TRUE);
            assert!(GetOpenClipboardWindow().is_null());
            assert_eq!(GetClipboardOwner(), hwnd);
            assert_eq!(DRAWS.load(Ordering::Relaxed), 2);
            let mut msg = MSG::default();
            assert_eq!(message::PeekMessageW(&mut msg, hwnd, WM_CLIPBOARDUPDATE, WM_CLIPBOARDUPDATE, 1), TRUE);
            assert_eq!(message::PeekMessageW(&mut msg, hwnd, WM_CLIPBOARDUPDATE, WM_CLIPBOARDUPDATE, 1), FALSE);
            assert_eq!(OpenClipboard(null), TRUE);
            let seq = GetClipboardSequenceNumber();
            let data = GetClipboardData(custom);
            assert_ne!(data, 0);
            assert_eq!(GetClipboardData(custom), data);
            assert_eq!(RENDERS.load(Ordering::Relaxed), 1);
            assert_eq!(GetClipboardSequenceNumber(), seq);
            assert_eq!(CloseClipboard(), TRUE);
            assert_eq!(DRAWS.load(Ordering::Relaxed), 2);
            assert_eq!(RemoveClipboardFormatListener(hwnd), TRUE);
            assert_eq!(RemoveClipboardFormatListener(hwnd), FALSE);
            assert_eq!(ChangeClipboardChain(hwnd, null), TRUE);
            assert!(GetClipboardViewer().is_null());
            assert_eq!(OpenClipboard(hwnd), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert!(GetClipboardOwner().is_null());
            assert!(GetOpenClipboardWindow().is_null());
            assert_eq!(CloseClipboard(), FALSE);
            assert_eq!(OpenClipboard(null), TRUE);
            assert_eq!(EmptyClipboard(), TRUE);
            assert_eq!(CloseClipboard(), TRUE);
        }).join().unwrap();
    }

    #[test]
    fn clipboard_open_ends_when_thread_exits() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::clipboard_sync_enabled());
        std::thread::spawn(|| unsafe {
            assert_eq!(OpenClipboard(window::DESKTOP_HWND as HWND), TRUE);
            assert_eq!(GetOpenClipboardWindow(), window::DESKTOP_HWND as HWND);
        }).join().unwrap();
        unsafe {
            assert!(GetOpenClipboardWindow().is_null());
            assert_eq!(OpenClipboard(std::ptr::null_mut()), TRUE);
            assert_eq!(CloseClipboard(), TRUE);
        }
    }

    #[test]
    fn clipboard_owns_transferred_global_data_and_distinguishes_private_and_gdi_handles() {
        use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalSize};
        use crate::misc::gdi32::{CreateBitmap, GetObjectType};
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::clipboard_sync_enabled());
        unsafe {
            assert_eq!(OpenClipboard(std::ptr::null_mut()), TRUE);
            assert_eq!(EmptyClipboard(), TRUE);
            let dib = GlobalAlloc(0x42, 64);
            let replacement = GlobalAlloc(0x42, 80);
            let files = GlobalAlloc(0x42, 48);
            let private = GlobalAlloc(0x42, 20);
            let bitmap = CreateBitmap(2, 2, 1, 32, std::ptr::null());
            assert_ne!(bitmap, 0);
            for (fmt, handle) in [(8, dib), (15, files), (0x202, private)] {
                assert!(!handle.is_null());
                assert_eq!(SetClipboardData(fmt, handle as usize), handle as usize);
            }
            assert_eq!(SetClipboardData(2, bitmap), bitmap);
            assert_eq!(SetClipboardData(8, bitmap), 0);
            assert_eq!(GetClipboardData(8), dib as usize);
            assert_eq!(SetClipboardData(8, replacement as usize), replacement as usize);
            assert_eq!(GlobalSize(dib), 0);
            assert_eq!(SetClipboardData(17, replacement as usize), replacement as usize);
            assert_eq!(SetClipboardData(8, files as usize), files as usize);
            assert!(GlobalSize(replacement) >= 80);
            assert_eq!(EnumClipboardFormats(u32::MAX), 0);
            assert_eq!(EmptyClipboard(), TRUE);
            assert_eq!(GlobalSize(replacement), 0);
            assert_eq!(GlobalSize(files), 0);
            assert!(GlobalSize(private) >= 20);
            assert_eq!(GetObjectType(bitmap), 0);
            assert!(GlobalFree(private).is_null());
            assert_eq!(CloseClipboard(), TRUE);
        }
    }

    #[test]
    fn clipboard_metafile_tracks_nested_ownership_through_aliases_and_replacement() {
        use crate::kernel32::memory::{GlobalFree, GlobalSize};
        use crate::misc::gdi32::{metafile_bits, SetMetaFileBitsEx};
        const EMPTY: [u8; 24] = [
            1, 0, 9, 0, 0, 3, 12, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0,
        ];
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::clipboard_sync_enabled());
        unsafe {
            let make_picture = |file: usize| {
                let mut bytes = [0u8; 24];
                bytes[0] = 8; // MM_ANISOTROPIC
                bytes[16..24].copy_from_slice(&file.to_le_bytes());
                alloc_clipboard_bytes(&bytes)
            };
            assert_eq!(OpenClipboard(std::ptr::null_mut()), TRUE);
            assert_eq!(EmptyClipboard(), TRUE);
            let first = SetMetaFileBitsEx(24, EMPTY.as_ptr());
            let second = SetMetaFileBitsEx(24, EMPTY.as_ptr());
            assert_ne!(first, 0);
            assert_ne!(second, 0);
            let a = make_picture(first);
            let b = make_picture(first);
            let c = make_picture(second);
            assert_eq!(SetClipboardData(3, a), a);
            assert_eq!(SetClipboardData(0x83, b), b);
            for invalid in [make_picture(usize::MAX), alloc_clipboard_bytes(&[0u8; 4])] {
                assert_eq!(SetClipboardData(3, invalid), 0);
                assert_eq!(GetClipboardData(3), a);
                assert!(GlobalFree(invalid as HANDLE).is_null());
            }
            assert_eq!(SetClipboardData(3, c), c);
            assert_eq!(GlobalSize(a as HANDLE), 0);
            assert!(metafile_bits(first).is_some());
            assert_eq!(SetClipboardData(0x83, c), c);
            assert_eq!(GlobalSize(b as HANDLE), 0);
            assert!(metafile_bits(first).is_none());
            assert!(metafile_bits(second).is_some());
            assert_eq!(EmptyClipboard(), TRUE);
            assert_eq!(GlobalSize(c as HANDLE), 0);
            assert!(metafile_bits(second).is_none());
            assert_eq!(CloseClipboard(), TRUE);
        }
    }

    #[test]
    fn clipboard_unicode_and_ansi_roundtrip() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::clipboard_sync_enabled(), "unit tests must not touch host desktop clipboard");

        // Verify CRLF <-> LF helpers.
        assert_eq!(win_to_macos_newlines("a\r\nb\rc\nd"), "a\nb\nc\nd");
        assert_eq!(macos_to_win_newlines("a\nb\r\nc\rd"), "a\r\nb\r\nc\r\nd");

        unsafe {
            // 1. Win32 CF_UNICODETEXT -> GlobalLock -> exact UTF-16 & synthesized CF_TEXT roundtrip.
            let sample = "Héllo — 世界\r\nLine 2";
            let wide_z = crate::strings::to_wide_z(sample);
            let h_mem = crate::kernel32::memory::GlobalAlloc(0x0042, wide_z.len() * 2);
            assert!(!h_mem.is_null());
            let locked = crate::kernel32::memory::GlobalLock(h_mem) as *mut u16;
            std::ptr::copy_nonoverlapping(wide_z.as_ptr(), locked, wide_z.len());
            crate::kernel32::memory::GlobalUnlock(h_mem);

            assert_eq!(OpenClipboard(std::ptr::null_mut()), TRUE);
            assert_eq!(EmptyClipboard(), TRUE);
            let seq0 = GetClipboardSequenceNumber();
            assert_eq!(SetClipboardData(CF_UNICODETEXT, h_mem as usize), h_mem as usize);
            assert_eq!(GetClipboardSequenceNumber(), seq0 + 1);
            assert_eq!(CloseClipboard(), TRUE);

            assert_eq!(OpenClipboard(std::ptr::null_mut()), TRUE);
            assert_eq!(IsClipboardFormatAvailable(CF_UNICODETEXT), TRUE);
            assert_eq!(IsClipboardFormatAvailable(CF_TEXT), TRUE);
            assert_eq!(IsClipboardFormatAvailable(CF_OEMTEXT), TRUE);

            // EnumClipboardFormats walks CF_TEXT (1), CF_OEMTEXT (7), CF_UNICODETEXT (13).
            let mut fmts = Vec::new();
            let mut cur = 0u32;
            loop {
                cur = EnumClipboardFormats(cur);
                if cur == 0 {
                    break;
                }
                fmts.push(cur);
            }
            assert_eq!(fmts, vec![CF_TEXT, CF_OEMTEXT, CF_UNICODETEXT]);

            let h_w = GetClipboardData(CF_UNICODETEXT);
            assert_ne!(h_w, 0);
            let p_w = crate::kernel32::memory::GlobalLock(h_w as *mut std::ffi::c_void) as *const u16;
            assert_eq!(read_wide_unaligned(p_w), sample);
            crate::kernel32::memory::GlobalUnlock(h_w as HANDLE);

            let h_a = GetClipboardData(CF_TEXT);
            assert_ne!(h_a, 0);
            let p_a = crate::kernel32::memory::GlobalLock(h_a as *mut std::ffi::c_void) as *const u8;
            assert_eq!(crate::strings::from_ansi(p_a), sample);
            crate::kernel32::memory::GlobalUnlock(h_a as HANDLE);

            // 2. Win32 CF_TEXT -> synthesized CF_UNICODETEXT roundtrip.
            let ansi_sample = b"Plain ASCII\r\nRow 2\0";
            let h_ansi = crate::kernel32::memory::GlobalAlloc(0x0042, ansi_sample.len());
            let locked_a = crate::kernel32::memory::GlobalLock(h_ansi) as *mut u8;
            std::ptr::copy_nonoverlapping(ansi_sample.as_ptr(), locked_a, ansi_sample.len());
            crate::kernel32::memory::GlobalUnlock(h_ansi);
            assert_eq!(EmptyClipboard(), TRUE);
            assert_eq!(SetClipboardData(CF_TEXT, h_ansi as usize), h_ansi as usize);
            let h_w2 = GetClipboardData(CF_UNICODETEXT);
            let p_w2 = crate::kernel32::memory::GlobalLock(h_w2 as *mut std::ffi::c_void) as *const u16;
            assert_eq!(read_wide_unaligned(p_w2), "Plain ASCII\r\nRow 2");
            crate::kernel32::memory::GlobalUnlock(h_w2 as HANDLE);

            // 3. Simulated macOS pasteboard text import converts LF -> CRLF.
            {
                let mut st = clipboard_state().lock().unwrap();
                ingest_macos_text(&mut st, Some("from macOS\nsecond line"));
            }
            let h_w3 = GetClipboardData(CF_UNICODETEXT);
            let p_w3 = crate::kernel32::memory::GlobalLock(h_w3 as *mut std::ffi::c_void) as *const u16;
            assert_eq!(read_wide_unaligned(p_w3), "from macOS\r\nsecond line");
            crate::kernel32::memory::GlobalUnlock(h_w3 as HANDLE);

            assert_eq!(EmptyClipboard(), TRUE);
            assert_eq!(IsClipboardFormatAvailable(CF_UNICODETEXT), FALSE);
            assert_eq!(CloseClipboard(), TRUE);
        }

        // 4. High-level clipboard_set_text / clipboard_get_text helper roundtrip.
        clipboard_set_text("Helper\nUnicode: 日本語");
        assert_eq!(clipboard_get_text().as_deref(), Some("Helper\r\nUnicode: 日本語"));
        unsafe {
            assert_eq!(OpenClipboard(std::ptr::null_mut()), TRUE);
            assert_eq!(EmptyClipboard(), TRUE);
            assert_eq!(CloseClipboard(), TRUE);
        }
    }

    #[test]
    fn device_notification_posts_wm_devicechange_on_hotplug() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| {
            let cls = crate::strings::to_wide_z("DevNotifyTestWnd");
            let wc = super::super::class::WNDCLASSEX {
                cb_size: std::mem::size_of::<super::super::class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: super::super::WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
                icon_sm: 0,
            };
            unsafe {
                let _ = super::super::class::RegisterClassExW(&wc);
                let hwnd = super::super::window::CreateWindowExW(
                    0,
                    cls.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    320,
                    200,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                assert!(!hwnd.is_null());

                let filter = [32u32, DBT_DEVTYP_DEVICEINTERFACE, 0, 0, 0, 0, 0, 0];
                let hdev = RegisterDeviceNotificationW(hwnd as usize, filter.as_ptr(), 0);
                assert_ne!(hdev, 0);

                notify_device_change(true);
                notify_device_change(false);

                let mut events = Vec::new();
                let mut msg = super::super::MSG::default();
                for _ in 0..16 {
                    if super::super::message::PeekMessageW(
                        &mut msg,
                        hwnd,
                        super::super::wm::DEVICECHANGE,
                        super::super::wm::DEVICECHANGE,
                        1,
                    ) == 0
                    {
                        break;
                    }
                    events.push((msg.wparam, msg.lparam));
                }
                assert_eq!(events.len(), 4);
                assert_eq!(events[0].0, DBT_DEVICEARRIVAL);
                assert_ne!(events[0].1, 0);
                assert_eq!(events[1], (DBT_DEVNODES_CHANGED, 0));
                assert_eq!(events[2].0, DBT_DEVICEREMOVECOMPLETE);
                assert_ne!(events[2].1, 0);
                assert_eq!(events[3], (DBT_DEVNODES_CHANGED, 0));

                assert_eq!(UnregisterDeviceNotification(hdev), TRUE);

                notify_device_change(true);
                let mut after = Vec::new();
                for _ in 0..16 {
                    if super::super::message::PeekMessageW(
                        &mut msg,
                        hwnd,
                        super::super::wm::DEVICECHANGE,
                        super::super::wm::DEVICECHANGE,
                        1,
                    ) == 0
                    {
                        break;
                    }
                    after.push((msg.wparam, msg.lparam));
                }
                // After unregistering, only the top-level DBT_DEVNODES_CHANGED broadcast arrives.
                assert_eq!(after, vec![(DBT_DEVNODES_CHANGED, 0)]);

                let _ = super::super::window::DestroyWindow(hwnd);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn legacy_hooks_filter_messages_in_order_and_remove_only_the_nearest_match() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe extern "win64" fn system(code: i32, _wp: WPARAM, _lp: LPARAM) -> LRESULT {
            if code == 4 { 99 } else { 0 }
        }
        unsafe extern "win64" fn local(code: i32, _wp: WPARAM, lp: LPARAM) -> LRESULT {
            let mut message = (lp as *const MSG).read_unaligned();
            message.wparam = message.wparam.wrapping_add(1);
            (lp as *mut MSG).write_unaligned(message);
            CallNextHookEx(0, code, 0, lp);
            7
        }
        unsafe {
            let install: unsafe extern "win64" fn(i32, usize) -> usize = SetWindowsHookA;
            let hook = local as *const () as usize;
            let sys = SetWindowsHookExW(WH_SYSMSGFILTER, system as *const () as usize, NULL, 0);
            let first = install(WH_MSGFILTER, hook);
            let second = SetWindowsHookW(WH_MSGFILTER, hook);
            assert!(sys != 0 && first != 0 && second != 0 && first != second);
            let mut bytes = [0xadu8; std::mem::size_of::<MSG>() + 2];
            let p = bytes.as_mut_ptr().add(1).cast::<MSG>();
            p.write_unaligned(MSG::default());
            assert_eq!(CallMsgFilterA(p, 4), TRUE);
            assert_eq!(p.read_unaligned().wparam, 0);
            assert_eq!(CallMsgFilterW(p, 2), 7);
            assert_eq!(p.read_unaligned().wparam, 2);
            assert_eq!(UnhookWindowsHook(WH_MSGFILTER, hook), TRUE);
            assert_eq!(UnhookWindowsHookEx(second), FALSE);
            assert_eq!(CallMsgFilter(p, 2), 7);
            assert_eq!(p.read_unaligned().wparam, 3);
            assert_eq!(UnhookWindowsHookEx(first), TRUE);
            assert_eq!(UnhookWindowsHook(WH_MSGFILTER, hook), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(UnhookWindowsHookEx(sys), TRUE);
            assert_eq!(CallMsgFilterW(p, 4), FALSE);
            assert_eq!(CallMsgFilterW(std::ptr::null_mut(), 4), FALSE);
            assert_eq!((bytes[0], bytes[bytes.len() - 1]), (0xad, 0xad));
            for name in ["CallMsgFilter", "CallMsgFilterA", "CallMsgFilterW"] {
                assert_eq!(crate::lookup("user32.dll", name), Some(CallMsgFilterW as *const ()));
            }
            for (name, ptr) in [
                ("SetWindowsHookA", install as *const ()),
                ("SetWindowsHookW", SetWindowsHookW as *const ()),
                ("UnhookWindowsHook", UnhookWindowsHook as *const ()),
            ] {
                assert_eq!(crate::lookup("user32.dll", name), Some(ptr));
            }
        }
    }

    #[test]
    fn windows_hooks_chaining_suppression_getmessage_callwndproc_and_unhook() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        static EVENTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        static SUPPRESS_VK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

        unsafe extern "win64" fn kbd_hook_outer(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            EVENTS.lock().unwrap().push(format!("kbd_outer:{code}:{wparam:#x}"));
            if code >= 0 && wparam == SUPPRESS_VK.load(Ordering::Acquire) {
                return 1; // suppress without calling next hook
            }
            CallNextHookEx(0, code, wparam, lparam)
        }

        unsafe extern "win64" fn kbd_hook_inner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            EVENTS.lock().unwrap().push(format!("kbd_inner:{code}:{wparam:#x}"));
            CallNextHookEx(0, code, wparam, lparam)
        }

        unsafe extern "win64" fn getmsg_hook_outer(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            let m = (lparam as *const MSG).read_unaligned();
            EVENTS.lock().unwrap().push(format!("getmsg_outer:{code}:{wparam}:{:#x}", m.message));
            // Mutate wparam on WM_USER + 10 to prove in-place MSG modification.
            if m.message == super::super::wm::USER + 10 {
                let mut mutated = m;
                mutated.wparam = 0xCAFE;
                (lparam as *mut MSG).write_unaligned(mutated);
            }
            CallNextHookEx(0, code, wparam, lparam)
        }

        unsafe extern "win64" fn getmsg_hook_inner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            let m = (lparam as *const MSG).read_unaligned();
            EVENTS.lock().unwrap().push(format!("getmsg_inner:{code}:{wparam}:{:#x}:{:#x}", m.message, m.wparam));
            CallNextHookEx(0, code, wparam, lparam)
        }

        unsafe extern "win64" fn cwp_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            let cwp = (lparam as *const CWPSTRUCT).read_unaligned();
            EVENTS
                .lock()
                .unwrap()
                .push(format!("cwp:{code}:{wparam}:{:#x}:{:#x}", cwp.message, cwp.wparam));
            CallNextHookEx(0, code, wparam, lparam)
        }

        unsafe extern "win64" fn win_event_cb(
            _h: usize,
            event: u32,
            hwnd: usize,
            _id_obj: i32,
            _id_child: i32,
            _tid: u32,
            _time: u32,
        ) {
            EVENTS.lock().unwrap().push(format!("winevt:{event:#x}:{hwnd:#x}"));
        }

        std::thread::spawn(|| unsafe {
            EVENTS.lock().unwrap().clear();
            SUPPRESS_VK.store(0, Ordering::Release);
            let tid = crate::teb::thread_id();

            // Validation errors.
            assert_eq!(SetWindowsHookExW(99, kbd_hook_outer as *const () as usize, std::ptr::null_mut(), tid), 0);
            assert_eq!(SetWindowsHookExW(WH_KEYBOARD, 0, std::ptr::null_mut(), tid), 0);
            assert_eq!(UnhookWindowsHookEx(0), FALSE);
            assert_eq!(UnhookWindowsHookEx(0xDEAD_BEEF), FALSE);

            // Install inner first, then outer -> LIFO dispatch calls outer -> CallNextHookEx -> inner.
            let h_kbd_inner = SetWindowsHookExW(
                WH_KEYBOARD,
                kbd_hook_inner as *const () as usize,
                std::ptr::null_mut(),
                tid,
            );
            let h_kbd_outer = SetWindowsHookExA(
                WH_KEYBOARD,
                kbd_hook_outer as *const () as usize,
                std::ptr::null_mut(),
                tid,
            );
            // A hook registered for a different thread must NOT fire on this thread.
            let h_kbd_other = SetWindowsHookExW(
                WH_KEYBOARD,
                kbd_hook_inner as *const () as usize,
                std::ptr::null_mut(),
                tid.wrapping_add(12345),
            );
            let h_gm_inner = SetWindowsHookExW(
                WH_GETMESSAGE,
                getmsg_hook_inner as *const () as usize,
                std::ptr::null_mut(),
                tid,
            );
            let h_gm_outer = SetWindowsHookExW(
                WH_GETMESSAGE,
                getmsg_hook_outer as *const () as usize,
                std::ptr::null_mut(),
                0, // global tid == 0
            );
            let h_cwp = SetWindowsHookExW(
                WH_CALLWNDPROC,
                cwp_hook as *const () as usize,
                std::ptr::null_mut(),
                tid,
            );
            let h_wevt = SetWinEventHook(0x0003, 0x8005, std::ptr::null_mut(), win_event_cb as *const () as usize, 0, tid, 0);
            assert_ne!(h_kbd_inner, 0);
            assert_ne!(h_kbd_outer, 0);
            assert_ne!(h_kbd_other, 0);
            assert_ne!(h_gm_inner, 0);
            assert_ne!(h_gm_outer, 0);
            assert_ne!(h_cwp, 0);
            assert_ne!(h_wevt, 0);

            // 1. Allowed keydown traverses outer -> inner -> WH_GETMESSAGE (outer -> inner) and is returned.
            super::super::message::PostMessageW(std::ptr::null_mut(), super::super::wm::KEYDOWN, b'A' as usize, 1 | (0x1E << 16));
            let mut m = MSG::default();
            assert_eq!(super::super::message::PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, super::super::message::PM_REMOVE), TRUE);
            assert_eq!(m.message, super::super::wm::KEYDOWN);
            assert_eq!(m.wparam, b'A' as usize);
            {
                let evs = EVENTS.lock().unwrap().clone();
                assert_eq!(
                    evs,
                    vec![
                        "kbd_outer:0:0x41",
                        "kbd_inner:0:0x41",
                        "getmsg_outer:0:1:0x100",
                        "getmsg_inner:0:1:0x100:0x41",
                    ]
                );
            }

            // 2. Suppressed keydown (VK 'B') stops at outer, does NOT reach inner or WH_GETMESSAGE,
            //    and is discarded so PeekMessage retrieves the subsequent WM_USER+10 message (mutated by WH_GETMESSAGE).
            EVENTS.lock().unwrap().clear();
            SUPPRESS_VK.store(b'B' as usize, Ordering::Release);
            super::super::message::PostMessageW(std::ptr::null_mut(), super::super::wm::KEYDOWN, b'B' as usize, 1 | (0x30 << 16));
            super::super::message::PostMessageW(std::ptr::null_mut(), super::super::wm::USER + 10, 0x1111, 0);
            assert_eq!(super::super::message::PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, super::super::message::PM_REMOVE), TRUE);
            assert_eq!(m.message, super::super::wm::USER + 10);
            assert_eq!(m.wparam, 0xCAFE);
            {
                let evs = EVENTS.lock().unwrap().clone();
                assert_eq!(
                    evs,
                    vec![
                        "kbd_outer:0:0x42",
                        "getmsg_outer:0:1:0x40a",
                        "getmsg_inner:0:1:0x40a:0xcafe",
                    ]
                );
            }

            // 3. Unhook outer keyboard hook -> VK 'B' is no longer suppressed and reaches inner hook directly.
            EVENTS.lock().unwrap().clear();
            assert_eq!(UnhookWindowsHookEx(h_kbd_outer), TRUE);
            assert_eq!(UnhookWindowsHookEx(h_kbd_outer), FALSE);
            super::super::message::PostMessageW(std::ptr::null_mut(), super::super::wm::KEYDOWN, b'B' as usize, 1 | (0x30 << 16));
            assert_eq!(super::super::message::GetMessageW(&mut m, std::ptr::null_mut(), 0, 0), TRUE);
            assert_eq!(m.message, super::super::wm::KEYDOWN);
            assert_eq!(m.wparam, b'B' as usize);
            {
                let evs = EVENTS.lock().unwrap().clone();
                assert_eq!(
                    evs,
                    vec![
                        "kbd_inner:0:0x42",
                        "getmsg_outer:0:1:0x100",
                        "getmsg_inner:0:1:0x100:0x42",
                    ]
                );
            }

            // 4. WH_CALLWNDPROC fires on SendMessageW with exact CWPSTRUCT fields.
            let cls = crate::strings::to_wide_z("HookTestWndCls");
            let wc = super::super::class::WNDCLASSEX {
                cb_size: std::mem::size_of::<super::super::class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: super::super::WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
                icon_sm: 0,
            };
            let _ = super::super::class::RegisterClassExW(&wc);
            let hwnd = super::super::window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                100,
                100,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            EVENTS.lock().unwrap().clear();
            let _ = super::super::message::SendMessageW(hwnd, super::super::wm::USER + 77, 0x4242, 0);
            assert!(EVENTS.lock().unwrap().iter().any(|s| s == "cwp:0:1:0x44d:0x4242"));

            // 5. WinEvent hook fires and cleanly unhooks.
            EVENTS.lock().unwrap().clear();
            dispatch_win_event(0x8005, hwnd as usize, 0, 0);
            assert_eq!(EVENTS.lock().unwrap().clone(), vec![format!("winevt:0x8005:{:#x}", hwnd as usize)]);
            assert_eq!(UnhookWinEvent(h_wevt), TRUE);
            assert_eq!(UnhookWinEvent(h_wevt), FALSE);
            EVENTS.lock().unwrap().clear();
            dispatch_win_event(0x8005, hwnd as usize, 0, 0);
            assert!(EVENTS.lock().unwrap().is_empty());

            // Cleanup all remaining hooks + window.
            assert_eq!(UnhookWindowsHookEx(h_kbd_inner), TRUE);
            assert!(has_hooks(WH_KEYBOARD));
            assert!(!has_hooks_on_current_thread(WH_KEYBOARD));
            assert_eq!(UnhookWindowsHookEx(h_kbd_other), TRUE);
            assert_eq!(UnhookWindowsHookEx(h_gm_inner), TRUE);
            assert_eq!(UnhookWindowsHookEx(h_gm_outer), TRUE);
            assert_eq!(UnhookWindowsHookEx(h_cwp), TRUE);
            let _ = super::super::window::DestroyWindow(hwnd);
        })
        .join()
        .unwrap();
    }

    /// Build a minimal mapped PE32+ image containing an `.rsrc` `RT_STRING` directory
    /// with the supplied `(block_id, [16 strings])` blocks.
    fn build_pe_with_string_blocks(blocks: &[(u16, [&str; 16])]) -> Vec<u8> {
        const NT_OFF: usize = 0x80;
        const RSRC_RVA: usize = 0x1000;
        let mut img = vec![0u8; 0x4000];
        let wr16 = |buf: &mut [u8], off: usize, v: u16| {
            buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
        };
        let wr32 = |buf: &mut [u8], off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };

        // DOS + NT PE32+ headers sufficient for `kernel32::module::FindResourceW`.
        wr16(&mut img, 0, 0x5A4D);
        wr32(&mut img, 0x3C, NT_OFF as u32);
        wr32(&mut img, NT_OFF, 0x0000_4550);
        wr16(&mut img, NT_OFF + 4, 0x8664); // IMAGE_FILE_MACHINE_AMD64
        wr16(&mut img, NT_OFF + 6, 1); // NumberOfSections
        wr16(&mut img, NT_OFF + 20, 240); // SizeOfOptionalHeader
        wr16(&mut img, NT_OFF + 22, 0x2022); // executable, large address aware, DLL
        let opt = NT_OFF + 0x18;
        wr16(&mut img, opt, 0x020B);
        wr32(&mut img, opt + 32, 0x1000); // SectionAlignment
        wr32(&mut img, opt + 36, 0x200); // FileAlignment
        wr32(&mut img, opt + 60, 0x200); // SizeOfHeaders
        let img_size = img.len() as u32;
        wr32(&mut img, opt + 56, img_size); // SizeOfImage
        wr32(&mut img, opt + 108, 16); // NumberOfRvaAndSizes
        wr32(&mut img, opt + 112 + 2 * 8, RSRC_RVA as u32); // DataDirectory[2].RVA
        wr32(&mut img, opt + 112 + 2 * 8 + 4, 0x2000); // DataDirectory[2].Size

        let section = opt + 240;
        img[section..section + 5].copy_from_slice(b".rsrc");
        wr32(&mut img, section + 8, img_size - RSRC_RVA as u32);
        wr32(&mut img, section + 12, RSRC_RVA as u32);
        wr32(&mut img, section + 16, 0x2000);
        wr32(&mut img, section + 20, 0x200);
        wr32(&mut img, section + 36, 0x4000_0040); // initialized data, read

        // Resource tree layout inside RSRC_RVA:
        // [0x000] Root dir (1 entry: RT_STRING = 6 -> type_dir)
        // [0x020] Type dir (blocks.len() entries: block_id -> lang_dir[i])
        // [lang_base + i*0x20] Lang dir (1 entry: 0x0409 -> data_entry[i])
        // [data_entry_base + i*0x10] IMAGE_RESOURCE_DATA_ENTRY (rva, size, 0, 0)
        // [payload_cursor..] Packed RT_STRING blocks
        let type_dir_off = 0x20usize;
        let type_dir_size = 16 + blocks.len() * 8;
        let lang_base = (type_dir_off + type_dir_size + 15) & !15;
        let data_entry_base = lang_base + blocks.len() * 0x20;
        let mut payload_off = (data_entry_base + blocks.len() * 0x10 + 15) & !15;

        // Root directory: 1 integer ID entry (RT_STRING = 6).
        wr16(&mut img, RSRC_RVA + 14, 1);
        wr32(&mut img, RSRC_RVA + 16, RT_STRING as u32);
        wr32(&mut img, RSRC_RVA + 20, 0x8000_0000 | type_dir_off as u32);

        // Type directory: one entry per block_id.
        wr16(&mut img, RSRC_RVA + type_dir_off + 14, blocks.len() as u16);
        for (i, (block_id, entries)) in blocks.iter().enumerate() {
            let lang_off = lang_base + i * 0x20;
            let data_ent_off = data_entry_base + i * 0x10;

            wr32(&mut img, RSRC_RVA + type_dir_off + 16 + i * 8, *block_id as u32);
            wr32(&mut img, RSRC_RVA + type_dir_off + 20 + i * 8, 0x8000_0000 | lang_off as u32);

            // Lang directory: 1 entry (en-US 0x0409 -> leaf data entry).
            wr16(&mut img, RSRC_RVA + lang_off + 14, 1);
            wr32(&mut img, RSRC_RVA + lang_off + 16, 0x0409);
            wr32(&mut img, RSRC_RVA + lang_off + 20, data_ent_off as u32);

            let mut block_bytes = Vec::new();
            for s in entries {
                let units: Vec<u16> = s.encode_utf16().collect();
                block_bytes.extend_from_slice(&(units.len() as u16).to_le_bytes());
                for u in units {
                    block_bytes.extend_from_slice(&u.to_le_bytes());
                }
            }
            let data_rva = RSRC_RVA + payload_off;
            img[data_rva..data_rva + block_bytes.len()].copy_from_slice(&block_bytes);
            wr32(&mut img, RSRC_RVA + data_ent_off, data_rva as u32);
            wr32(&mut img, RSRC_RVA + data_ent_off + 4, block_bytes.len() as u32);
            payload_off = (payload_off + block_bytes.len() + 15) & !15;
        }
        img
    }

    #[test]
    fn load_string_w_blocks_truncation_and_zero_buffer_pointer() {
        let mut blk1 = [""; 16];
        blk1[0] = "ZeroId";
        blk1[5] = "Hello, Win32!";
        blk1[15] = "LastInBlock1";

        let mut blk2 = [""; 16];
        blk2[0] = "BlockTwoFirst";
        blk2[3] = "Héllo — 世界";

        let img = build_pe_with_string_blocks(&[(1, blk1), (2, blk2)]);

        std::thread::spawn(move || unsafe {
            let hinst = img.as_ptr() as HINSTANCE;
            let img_len = img.len();
            // 1. Block 1 entries (IDs 0, 5, 15).
            let mut buf = [0xBEEFu16; 64];
            assert_eq!(LoadStringW(hinst, 0, buf.as_mut_ptr(), buf.len() as i32), 6);
            assert_eq!(read_wide_unaligned(buf.as_ptr()), "ZeroId");

            assert_eq!(LoadStringW(hinst, 5, buf.as_mut_ptr(), buf.len() as i32), 13);
            assert_eq!(read_wide_unaligned(buf.as_ptr()), "Hello, Win32!");

            assert_eq!(LoadStringW(hinst, 15, buf.as_mut_ptr(), buf.len() as i32), 12);
            assert_eq!(read_wide_unaligned(buf.as_ptr()), "LastInBlock1");

            // 2. Block 2 entries (ID 16 -> block 2 index 0; ID 19 -> block 2 index 3).
            assert_eq!(LoadStringW(hinst, 16, buf.as_mut_ptr(), buf.len() as i32), 13);
            assert_eq!(read_wide_unaligned(buf.as_ptr()), "BlockTwoFirst");

            let unicode_expected: Vec<u16> = "Héllo — 世界".encode_utf16().collect();
            assert_eq!(
                LoadStringW(hinst, 19, buf.as_mut_ptr(), buf.len() as i32),
                unicode_expected.len() as i32
            );
            assert_eq!(read_wide_unaligned(buf.as_ptr()), "Héllo — 世界");

            // 3. Truncation: cch_buffer_max = 6 copies 5 chars + NUL; cch_buffer_max = 1 writes only NUL.
            let mut small = [0xAAAAu16; 8];
            assert_eq!(LoadStringW(hinst, 5, small.as_mut_ptr(), 6), 5);
            assert_eq!(read_wide_unaligned(small.as_ptr()), "Hello");
            assert_eq!(small[5], 0);
            assert_eq!(small[6], 0xAAAA);

            let mut one = [0xAAAAu16; 2];
            assert_eq!(LoadStringW(hinst, 5, one.as_mut_ptr(), 1), 0);
            assert_eq!(one[0], 0);
            assert_eq!(one[1], 0xAAAA);

            // 4. Zero-buffer read-only pointer mode (`cch_buffer_max == 0`):
            //    writes `*const u16` into `lp_buffer` pointing directly inside the resource block.
            let mut ro_ptr: *const u16 = std::ptr::null();
            let ro_len = LoadStringW(
                hinst,
                19,
                &mut ro_ptr as *mut *const u16 as LPWSTR,
                0,
            );
            assert_eq!(ro_len, unicode_expected.len() as i32);
            assert!(!ro_ptr.is_null());
            let img_lo = hinst as usize;
            let img_hi = img_lo + img_len;
            assert!(
                (ro_ptr as usize) >= img_lo && (ro_ptr as usize) < img_hi,
                "zero-buffer pointer must point into the PE resource block"
            );
            let ro_slice: Vec<u16> = (0..ro_len as usize)
                .map(|i| std::ptr::read_unaligned(ro_ptr.add(i)))
                .collect();
            assert_eq!(String::from_utf16(&ro_slice).unwrap(), "Héllo — 世界");

            // 5. Empty slot in existing block and missing block return 0 with resource error.
            let mut empty_out: *const u16 = 0x1234usize as *const u16;
            assert_eq!(
                LoadStringW(hinst, 2, &mut empty_out as *mut *const u16 as LPWSTR, 0),
                0
            );
            assert!(empty_out.is_null());
            assert_eq!(crate::teb::last_error(), e::RESOURCE_NAME_NOT_FOUND);

            buf[0] = b'X' as u16;
            assert_eq!(LoadStringW(hinst, 2, buf.as_mut_ptr(), 16), 0);
            assert_eq!(buf[0], 0);
            assert_eq!(crate::teb::last_error(), e::RESOURCE_NAME_NOT_FOUND);

            assert_eq!(LoadStringW(hinst, 999, buf.as_mut_ptr(), 16), 0);
            assert_eq!(crate::teb::last_error(), e::RESOURCE_NAME_NOT_FOUND);

            // 6. Invalid parameters: null buffer or negative capacity.
            assert_eq!(LoadStringW(hinst, 5, std::ptr::null_mut(), 16), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(LoadStringW(hinst, 5, buf.as_mut_ptr(), -1), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn wsprintf_a_and_w_format_varargs_and_cap_at_1023() {
        unsafe {
            // The x86-64 variadic entry is a naked thunk with no Rust
            // parameters. Call both exports using this fixture's Win64 slots.
            type Printf = unsafe extern "win64" fn(
                u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64,
            ) -> i32;
            let print_a: Printf = std::mem::transmute(crate::lookup("user32.dll", "wsprintfA").unwrap());
            let print_w: Printf = std::mem::transmute(crate::lookup("user32.dll", "wsprintfW").unwrap());

            let mut abuf = [0u8; 1040];
            let fmt_a = c"val=%d hex=%x str=%s".as_ptr() as u64;
            let s_arg = c"ok".as_ptr() as u64;
            let n = print_a(abuf.as_mut_ptr() as u64, fmt_a, 42, 0xAB, s_arg, 0, 0, 0, 0, 0, 0, 0);
            assert_eq!(n, 20);
            assert_eq!(crate::strings::from_ansi(abuf.as_ptr()), "val=42 hex=ab str=ok");

            // 1024-char cap (max 1023 formatted chars + NUL).
            let long_str = format!("{}\0", "X".repeat(1200));
            let n_cap = print_a(
                abuf.as_mut_ptr() as u64,
                c"%s".as_ptr() as u64,
                long_str.as_ptr() as u64,
                0, 0, 0, 0, 0, 0, 0, 0, 0,
            );
            assert_eq!(n_cap, 1023);
            assert_eq!(abuf[1023], 0);

            let mut wbuf = [0u16; 1040];
            let fmt_w = crate::strings::to_wide_z("val=%d hex=%X str=%s");
            let ws_arg = crate::strings::to_wide_z("wide");
            let wn = print_w(
                wbuf.as_mut_ptr() as u64,
                fmt_w.as_ptr() as u64,
                42,
                0xAB,
                ws_arg.as_ptr() as u64,
                0, 0, 0, 0, 0, 0, 0,
            );
            assert_eq!(wn, 22);
            assert_eq!(read_wide_unaligned(wbuf.as_ptr()), "val=42 hex=AB str=wide");

            let long_w = crate::strings::to_wide_z(&"Y".repeat(1200));
            let fmt_ws = crate::strings::to_wide_z("%s");
            let wn_cap = print_w(
                wbuf.as_mut_ptr() as u64,
                fmt_ws.as_ptr() as u64,
                long_w.as_ptr() as u64,
                0, 0, 0, 0, 0, 0, 0, 0, 0,
            );
            assert_eq!(wn_cap, 1023);
            assert_eq!(wbuf[1023], 0);

            // Odd-address (unaligned) UTF-16 output buffer, format string, and wide string
            // arguments (full, precision-limited, and narrow %S/%ls conversion) must all work
            // without misaligned-pointer panics or UB.
            let mut raw = vec![0xA5u8; 128];
            let odd_out = raw.as_mut_ptr().add(1) as *mut u16;
            assert!(!odd_out.is_aligned(), "expected odd-address unaligned u16 pointer");
            let mut raw_arg = vec![0xA5u8; 64];
            let odd_arg = raw_arg.as_mut_ptr().add(1) as *mut u16;
            assert!(!odd_arg.is_aligned(), "expected odd-address unaligned u16 string argument");
            for (k, &ch) in ws_arg.iter().enumerate() {
                std::ptr::write_unaligned(odd_arg.add(k), ch);
            }
            let fmt_odd_w = crate::strings::to_wide_z("s=%s ls=%ls p=%.2s");
            let mut raw_fmt = vec![0xA5u8; 64];
            let odd_fmt = raw_fmt.as_mut_ptr().add(1) as *mut u16;
            for (k, &ch) in fmt_odd_w.iter().enumerate() {
                std::ptr::write_unaligned(odd_fmt.add(k), ch);
            }
            let wn_odd = print_w(
                odd_out as u64,
                odd_fmt as u64,
                odd_arg as u64,
                odd_arg as u64,
                odd_arg as u64,
                0, 0, 0, 0, 0, 0, 0,
            );
            assert_eq!(wn_odd, 19);
            assert_eq!(read_wide_unaligned(odd_out), "s=wide ls=wide p=wi");
            assert_eq!(std::ptr::read_unaligned(odd_out.add(19)), 0);
            assert_eq!(raw[0], 0xA5);

            let mut abuf_odd = [0u8; 64];
            let na_odd = print_a(
                abuf_odd.as_mut_ptr() as u64,
                c"S=%S ls=%ls p=%.2S".as_ptr() as u64,
                odd_arg as u64,
                odd_arg as u64,
                odd_arg as u64,
                0, 0, 0, 0, 0, 0, 0,
            );
            assert_eq!(na_odd, 19);
            assert_eq!(crate::strings::from_ansi(abuf_odd.as_ptr()), "S=wide ls=wide p=wi");

            // %c / %C with 0 argument must emit an embedded NUL, count it in the return length,
            // and continue formatting subsequent characters rather than terminating early.
            let mut nul_a = [0xFFu8; 16];
            let n_c = print_a(nul_a.as_mut_ptr() as u64, c"a%cb".as_ptr() as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
            assert_eq!(n_c, 3);
            assert_eq!(&nul_a[..4], &[b'a', 0, b'b', 0]);

            let mut nul_a_upper = [0xFFu8; 16];
            let n_cu = print_a(nul_a_upper.as_mut_ptr() as u64, c"a%Cb".as_ptr() as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
            assert_eq!(n_cu, 3);
            assert_eq!(&nul_a_upper[..4], &[b'a', 0, b'b', 0]);

            let mut nul_w = [0xFFFFu16; 16];
            let fmt_wc0 = crate::strings::to_wide_z("a%cb");
            let nw_c = print_w(nul_w.as_mut_ptr() as u64, fmt_wc0.as_ptr() as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
            assert_eq!(nw_c, 3);
            assert_eq!(&nul_w[..4], &[b'a' as u16, 0, b'b' as u16, 0]);

            let mut nul_w_upper = [0xFFFFu16; 16];
            let fmt_wcu0 = crate::strings::to_wide_z("a%Cb");
            let nw_cu = print_w(nul_w_upper.as_mut_ptr() as u64, fmt_wcu0.as_ptr() as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
            assert_eq!(nw_cu, 3);
            assert_eq!(&nul_w_upper[..4], &[b'a' as u16, 0, b'b' as u16, 0]);

            // Precision must not limit %c / %C output.
            let mut prec_a = [0u8; 32];
            let n_prec_a = print_a(
                prec_a.as_mut_ptr() as u64,
                c"%.0c|%.0C|%4.0c|%-4.0C".as_ptr() as u64,
                b'X' as u64,
                b'Y' as u64,
                b'Z' as u64,
                b'W' as u64,
                0, 0, 0, 0, 0, 0,
            );
            assert_eq!(n_prec_a, 13);
            assert_eq!(crate::strings::from_ansi(prec_a.as_ptr()), "X|Y|   Z|W   ");

            let mut prec_w = [0u16; 32];
            let fmt_wprec = crate::strings::to_wide_z("%.0c|%.0C|%4.0c|%-4.0C");
            let n_prec_w = print_w(
                prec_w.as_mut_ptr() as u64,
                fmt_wprec.as_ptr() as u64,
                b'X' as u64,
                b'Y' as u64,
                b'Z' as u64,
                b'W' as u64,
                0, 0, 0, 0, 0, 0,
            );
            assert_eq!(n_prec_w, 13);
            assert_eq!(read_wide_unaligned(prec_w.as_ptr()), "X|Y|   Z|W   ");

            // On ARM64, guest calls with >12 total Win64 arguments must read all remaining
            // variadic slots from the caller's guest Win64 stack via `incoming_rsp()`.
            #[cfg(target_arch = "aarch64")]
            {
                use std::sync::atomic::{AtomicU64, Ordering};
                static TEST_WS_RSP_LO: AtomicU64 = AtomicU64::new(0);
                static TEST_WS_RSP_HI: AtomicU64 = AtomicU64::new(0);
                fn test_ws_rsp() -> (u64, u64) {
                    (TEST_WS_RSP_LO.load(Ordering::Acquire), TEST_WS_RSP_HI.load(Ordering::Acquire))
                }
                let s11 = c"eleven".as_ptr() as u64;
                let s13 = c"thirteen".as_ptr() as u64;
                let mut big_a = [0u8; 128];
                let fmt_many_a = c"%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%s,%d,%s".as_ptr() as u64;
                // Win64 stack frame: [0..4] shadow space, [4..15] args 4..14 (15 total args).
                let mut stack = [0u64; 32];
                stack[4] = 3;
                stack[5] = 4;
                stack[6] = 5;
                stack[7] = 6;
                stack[8] = 7;
                stack[9] = 8;
                stack[10] = 9;
                stack[11] = 10;
                stack[12] = s11;
                stack[13] = 12;
                stack[14] = s13;
                let lo = stack.as_ptr() as u64;
                TEST_WS_RSP_LO.store(lo, Ordering::Release);
                TEST_WS_RSP_HI.store(lo + 256, Ordering::Release);
                crate::set_incoming_rsp_reader(test_ws_rsp);
                let nm = wsprintfA(big_a.as_mut_ptr() as u64, fmt_many_a, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10);
                TEST_WS_RSP_LO.store(0, Ordering::Release);
                TEST_WS_RSP_HI.store(0, Ordering::Release);
                assert_eq!(nm, 39);
                assert_eq!(
                    crate::strings::from_ansi(big_a.as_ptr()),
                    "1,2,3,4,5,6,7,8,9,10,eleven,12,thirteen"
                );
            }
        }
    }

    #[test]
    fn system_metrics_spi_user_object_info_hotkeys_and_headless_messagebox() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. GetSystemMetrics covers newly added SM_* indices and returns 0 for unknown.
            assert_eq!(GetSystemMetrics(42), 1); // SM_DBCSENABLED
            assert_eq!(GetSystemMetrics(45), 2); // SM_CXEDGE
            assert_eq!(GetSystemMetrics(82), 1); // SM_IMMENABLED
            assert_eq!(GetSystemMetrics(9999), 0); // undefined -> 0
            assert_eq!(GetSystemMetricsForDpi(45, 192), 4); // 2 * 192/96

            // 2. SystemParametersInfo GET/SET persistence + DPI-scaled NONCLIENTMETRICS.
            let mut lines = 0u32;
            assert_eq!(SystemParametersInfoW(SPI_SETWHEELSCROLLLINES, 7, std::ptr::null_mut(), 0), TRUE);
            assert_eq!(SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &mut lines as *mut u32 as *mut u8, 0), TRUE);
            assert_eq!(lines, 7);
            assert_eq!(SystemParametersInfoW(SPI_SETWHEELSCROLLLINES, 3, std::ptr::null_mut(), 0), TRUE);

            let mut ncm = std::mem::zeroed::<NonClientMetricsW>();
            ncm.cb_size = std::mem::size_of::<NonClientMetricsW>() as u32;
            assert_eq!(
                SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, ncm.cb_size, &mut ncm as *mut _ as *mut u8, 0, 192),
                TRUE
            );
            assert_eq!(ncm.i_scroll_width, 34); // 17 * 2
            assert_eq!(ncm.lf_caption_font.lf_height, -24); // -12 * 2

            // On a 2x Retina display (28 pt title bar -> 56 px primary inset), DPI-explicit
            // queries must scale from the 96-DPI baseline (28) rather than double-scaling 56 -> 112.
            let retina_displays = crate::macos::display::build_displays(
                &[crate::macos::display::ScreenDesc {
                    id: 1,
                    frame_pt: (0.0, 0.0, 1440.0, 900.0),
                    visible_pt: (0.0, 0.0, 1440.0, 875.0),
                    backing_scale: 2.0,
                    refresh_hz: 60,
                    name: "Retina".to_string(),
                }],
                28.0,
                true,
            );
            crate::macos::display::with_test_displays(retina_displays, || {
                assert_eq!(GetSystemMetrics(4 /* SM_CYCAPTION */), 56);
                assert_eq!(GetSystemMetricsForDpi(4, 96), 28);
                assert_eq!(GetSystemMetricsForDpi(4, 144), 42);
                assert_eq!(GetSystemMetricsForDpi(4, 192), 56);

                let mut ncm_sys = std::mem::zeroed::<NonClientMetricsW>();
                ncm_sys.cb_size = std::mem::size_of::<NonClientMetricsW>() as u32;
                assert_eq!(
                    SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, ncm_sys.cb_size, &mut ncm_sys as *mut _ as *mut u8, 0),
                    TRUE
                );
                assert_eq!(ncm_sys.i_caption_height, 56);

                let mut ncm_96 = std::mem::zeroed::<NonClientMetricsW>();
                ncm_96.cb_size = std::mem::size_of::<NonClientMetricsW>() as u32;
                assert_eq!(
                    SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, ncm_96.cb_size, &mut ncm_96 as *mut _ as *mut u8, 0, 96),
                    TRUE
                );
                assert_eq!(ncm_96.i_caption_height, 28);

                let mut ncm_192 = std::mem::zeroed::<NonClientMetricsW>();
                ncm_192.cb_size = std::mem::size_of::<NonClientMetricsW>() as u32;
                assert_eq!(
                    SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, ncm_192.cb_size, &mut ncm_192 as *mut _ as *mut u8, 0, 192),
                    TRUE
                );
                assert_eq!(ncm_192.i_caption_height, 56);
            });

            // Unknown SPI action returns FALSE + ERROR_INVALID_PARAMETER.
            assert_eq!(SystemParametersInfoW(0xDEAD, 0, std::ptr::null_mut(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // 3. GetUserObjectInformation on WindowStation AND Desktop handles for all UOI_* indices.
            let winsta = GetProcessWindowStation();
            let desk = GetThreadDesktop(0);
            let mut needed = 0u32;
            let mut name_buf = [0u16; 32];
            assert_eq!(GetUserObjectInformationW(desk, UOI_NAME, name_buf.as_mut_ptr() as *mut u8, 64, &mut needed), TRUE);
            assert_eq!(read_wide_unaligned(name_buf.as_ptr()), "Default");
            assert_eq!(GetUserObjectInformationW(desk, UOI_TYPE, name_buf.as_mut_ptr() as *mut u8, 64, &mut needed), TRUE);
            assert_eq!(read_wide_unaligned(name_buf.as_ptr()), "Desktop");
            let mut heap_kb = 0u32;
            assert_eq!(GetUserObjectInformationW(desk, UOI_HEAPSIZE, &mut heap_kb as *mut u32 as *mut u8, 4, &mut needed), TRUE);
            assert!(heap_kb > 0);
            let mut io_flag: BOOL = 0;
            assert_eq!(GetUserObjectInformationW(winsta, UOI_IO, &mut io_flag as *mut BOOL as *mut u8, 4, &mut needed), TRUE);
            assert_eq!(io_flag, TRUE);
            assert_eq!(GetUserObjectInformationW(winsta, UOI_USER_SID, std::ptr::null_mut(), 0, &mut needed), TRUE);
            assert_eq!(needed, 0);
            assert_eq!(GetUserObjectInformationW(0x1234, UOI_NAME, std::ptr::null_mut(), 0, &mut needed), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_HANDLE);
            assert_eq!(GetUserObjectInformationW(winsta, 99, std::ptr::null_mut(), 0, &mut needed), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // 4. Headless multi-button MessageBox returns 0 + ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION.
            let title = crate::strings::to_wide_z("Confirm");
            let text = crate::strings::to_wide_z("Proceed?");
            assert_eq!(MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), 4 /* MB_YESNO */), 0);
            assert_eq!(crate::teb::last_error(), e::REQUIRES_INTERACTIVE_WINDOWSTATION);
            assert_eq!(MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), 0 /* MB_OK */), IDOK);
        }

        // 5. RegisterHotKey -> native_key -> WM_HOTKEY -> UnregisterHotKey.
        std::thread::spawn(|| unsafe {
            let cls = crate::strings::to_wide_z("HotKeyTestWnd");
            let wc = super::super::class::WNDCLASSEX {
                cb_size: std::mem::size_of::<super::super::class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: super::super::WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
                icon_sm: 0,
            };
            let _ = super::super::class::RegisterClassExW(&wc);
            let hwnd = super::super::window::CreateWindowExW(
                0, cls.as_ptr(), std::ptr::null(), ws::POPUP,
                0, 0, 50, 50, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            assert_eq!(RegisterHotKey(hwnd, 7, 0x0002 /* MOD_CONTROL */ | MOD_NOREPEAT, b'A' as u32), TRUE);
            // Registering a second key combination with the same (hwnd, id) preserves BOTH bindings.
            assert_eq!(RegisterHotKey(hwnd, 7, 0x0002 /* MOD_CONTROL */, b'C' as u32), TRUE);
            // Duplicate registration with different ID fails with HOTKEY_ALREADY_REGISTERED.
            assert_eq!(RegisterHotKey(hwnd, 8, 0x0002, b'A' as u32), FALSE);
            assert_eq!(crate::teb::last_error(), e::HOTKEY_ALREADY_REGISTERED);
            assert_eq!(RegisterHotKey(hwnd, 8, 0x0002, b'C' as u32), FALSE);
            assert_eq!(crate::teb::last_error(), e::HOTKEY_ALREADY_REGISTERED);

            // Press Ctrl + 'A' (mac 0x3B = LCtrl, 0x00 = 'A') and Ctrl + 'C' (mac 0x08 = 'C').
            super::super::input::native_key(super::super::input::NativeKey { mac: 0x3B, down: true, repeat: false, chars: Vec::new() });
            super::super::input::native_key(super::super::input::NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            // Repeat must be suppressed by MOD_NOREPEAT on Ctrl+A.
            super::super::input::native_key(super::super::input::NativeKey { mac: 0x00, down: true, repeat: true, chars: vec![b'a' as u16] });
            // Earlier binding (Ctrl+A) AND second binding (Ctrl+C) must both fire with id=7.
            super::super::input::native_key(super::super::input::NativeKey { mac: 0x08, down: true, repeat: false, chars: vec![b'c' as u16] });
            super::super::input::release_all_keys();

            let mut m = MSG::default();
            assert_eq!(super::super::message::PeekMessageW(&mut m, hwnd, wm::HOTKEY, wm::HOTKEY, super::super::message::PM_REMOVE), TRUE);
            assert_eq!(m.wparam, 7);
            assert_eq!(m.lparam, ((0x0002u32) | ((b'A' as u32) << 16)) as isize);
            assert_eq!(super::super::message::PeekMessageW(&mut m, hwnd, wm::HOTKEY, wm::HOTKEY, super::super::message::PM_REMOVE), TRUE);
            assert_eq!(m.wparam, 7);
            assert_eq!(m.lparam, ((0x0002u32) | ((b'C' as u32) << 16)) as isize);
            assert_eq!(super::super::message::PeekMessageW(&mut m, hwnd, wm::HOTKEY, wm::HOTKEY, super::super::message::PM_REMOVE), FALSE);

            // UnregisterHotKey removes all bindings registered under (hwnd, 7).
            assert_eq!(UnregisterHotKey(hwnd, 7), TRUE);
            assert_eq!(UnregisterHotKey(hwnd, 7), FALSE);
            assert_eq!(crate::teb::last_error(), e::HOTKEY_NOT_REGISTERED);
            // Both Ctrl+A and Ctrl+C are now free for another ID.
            assert_eq!(RegisterHotKey(hwnd, 9, 0x0002, b'A' as u32), TRUE);
            assert_eq!(RegisterHotKey(hwnd, 10, 0x0002, b'C' as u32), TRUE);
            assert_eq!(UnregisterHotKey(hwnd, 9), TRUE);
            assert_eq!(UnregisterHotKey(hwnd, 10), TRUE);
            let _ = super::super::window::DestroyWindow(hwnd);
        })
        .join()
        .unwrap();

        // 6. Thread-targeted RegisterHotKey(NULL, ...) creates its queue before first pump
        //    AND automatically releases its hotkey binding when the owning thread exits.
        std::thread::spawn(|| unsafe {
            // Register Ctrl+B on a brand-new thread with no window and no prior message pump.
            assert_eq!(RegisterHotKey(std::ptr::null_mut(), 42, 0x0002, b'B' as u32), TRUE);
            // Fire Ctrl+B before this thread ever calls PeekMessageW.
            super::super::input::native_key(super::super::input::NativeKey {
                mac: 0x3B, down: true, repeat: false, chars: Vec::new(),
            });
            super::super::input::native_key(super::super::input::NativeKey {
                mac: 0x0B, down: true, repeat: false, chars: vec![b'b' as u16],
            });
            super::super::input::release_all_keys();

            let mut m = MSG::default();
            assert_eq!(
                super::super::message::PeekMessageW(
                    &mut m,
                    std::ptr::null_mut(),
                    wm::HOTKEY,
                    wm::HOTKEY,
                    super::super::message::PM_REMOVE,
                ),
                TRUE,
                "hotkey arriving before first pump must be delivered to thread queue"
            );
            assert_eq!(m.hwnd, 0);
            assert_eq!(m.wparam, 42);
            assert_eq!(m.lparam, ((0x0002u32) | ((b'B' as u32) << 16)) as isize);
            // Intentionally exit WITHOUT calling UnregisterHotKey to verify teardown cleanup.
        })
        .join()
        .unwrap();

        // A replacement thread must now be able to register Ctrl+B cleanly (no stale conflict).
        std::thread::spawn(|| unsafe {
            assert_eq!(RegisterHotKey(std::ptr::null_mut(), 43, 0x0002, b'B' as u32), TRUE);
            assert_eq!(UnregisterHotKey(std::ptr::null_mut(), 43), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn char_upper_w_draw_text_w_and_draw_frame_control() {
        unsafe {
            // 1. CharUpperW single-character (HIWORD == 0) and NUL-terminated string modes.
            assert_eq!(CharUpperW(std::ptr::null_mut()), std::ptr::null_mut());
            assert_eq!(CharUpperW(b'a' as usize as LPWSTR) as usize, b'A' as usize);
            assert_eq!(CharUpperW(0x00E9usize as LPWSTR) as usize, 0x00C9usize); // é -> É
            let mut text = crate::strings::to_wide_z("abC-é1");
            assert_eq!(CharUpperW(text.as_mut_ptr()), text.as_mut_ptr());
            assert_eq!(read_wide_unaligned(text.as_ptr()), "ABC-É1");

            // 2. CharUpperBuffW handles unaligned odd-offset UTF-16 buffers and exact length.
            let mut raw = vec![0xA5u8; 32];
            let odd_ptr = raw.as_mut_ptr().add(1) as LPWSTR;
            assert!(!odd_ptr.is_aligned());
            for (i, u) in "hi!z".encode_utf16().enumerate() {
                odd_ptr.add(i).write_unaligned(u);
            }
            assert_eq!(CharUpperBuffW(odd_ptr, 3), 3);
            let got: Vec<u16> = (0..4).map(|i| odd_ptr.add(i).read_unaligned()).collect();
            assert_eq!(String::from_utf16(&got).unwrap(), "HI!z");
            assert_eq!(CharUpperBuffW(std::ptr::null_mut(), 4), 0);

            // 3. DrawTextW measures single-line, mnemonic-stripped, and multi-line text with DT_CALCRECT.
            let dc = crate::misc::gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let single = crate::strings::to_wide_z("&File");
            let mut rc = RECT::new(10, 20, 0, 0);
            let h1 = DrawTextW(dc, single.as_ptr(), -1, &mut rc, DT_SINGLELINE | DT_CALCRECT);
            assert!(h1 > 0);
            assert_eq!(rc.bottom - rc.top, h1);
            assert!(rc.right > rc.left);

            let multi = crate::strings::to_wide_z("Line1\r\nLine2");
            let mut rc2 = RECT::new(0, 0, 0, 0);
            let h2 = DrawTextW(dc, multi.as_ptr(), -1, &mut rc2, DT_CALCRECT);
            assert_eq!(h2, h1 * 2);
            assert_eq!(rc2.bottom, h2);
            assert_eq!(DrawTextW(0, multi.as_ptr(), -1, &mut rc2, 0), 0);

            // 3b. DrawTextW without DT_CALCRECT actually rasterizes glyphs onto a DIB-backed DC,
            // respects clipping to lprc, and DT_CALCRECT leaves pixels untouched.
            let mut bmi = [0u8; 40];
            bmi[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
            bmi[4..8].copy_from_slice(&128i32.to_le_bytes()); // biWidth
            bmi[8..12].copy_from_slice(&(-48i32).to_le_bytes()); // top-down biHeight
            bmi[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
            bmi[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm = crate::misc::gdi32::CreateDIBSection(
                dc,
                bmi.as_ptr(),
                0,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            assert_ne!(hbm, 0);
            assert!(!bits.is_null());
            let old_bm = crate::misc::gdi32::SelectObject(dc, hbm);
            let buf = std::slice::from_raw_parts_mut(bits as *mut u8, 128 * 48 * 4);
            buf.fill(0);

            crate::misc::gdi32::SetBkMode(dc, 1 /* TRANSPARENT */);
            crate::misc::gdi32::SetTextColor(dc, 0x0000_00FF /* bright red COLORREF */);
            let label = crate::strings::to_wide_z("HELLO");

            // DT_CALCRECT must measure only and never write pixels.
            let mut calc_rc = RECT::new(8, 8, 120, 40);
            assert!(DrawTextW(dc, label.as_ptr(), -1, &mut calc_rc, DT_SINGLELINE | DT_CALCRECT) > 0);
            assert!(buf.iter().all(|&b| b == 0), "DT_CALCRECT must not draw pixels");

            // Painting mode draws non-zero red glyph pixels strictly inside paint_rc.
            let mut paint_rc = RECT::new(8, 8, 96, 36);
            let drawn_h = DrawTextW(dc, label.as_ptr(), -1, &mut paint_rc, DT_SINGLELINE);
            assert!(drawn_h > 0);
            assert_eq!(paint_rc, RECT::new(8, 8, 96, 36), "painting must not mutate lprc");

            let mut lit_inside = 0usize;
            let mut lit_outside = 0usize;
            for py in 0..48usize {
                for px in 0..128usize {
                    let off = (py * 128 + px) * 4;
                    let r = buf[off + 2];
                    let inside = px >= 8 && px < 96 && py >= 8 && py < 36;
                    if r > 0 {
                        if inside {
                            lit_inside += 1;
                        } else {
                            lit_outside += 1;
                        }
                    }
                }
            }
            assert!(lit_inside > 20, "expected rasterized glyph pixels inside lprc, got {lit_inside}");
            assert_eq!(lit_outside, 0, "glyph pixels must be clipped to lprc");

            // 3c. DT_WORDBREAK wraps text at word boundaries to lprc width for both DT_CALCRECT and painting.
            let phrase = crate::strings::to_wide_z("alpha beta gamma delta");
            let mut single_rc = RECT::new(0, 0, 64, 0);
            let single_h = DrawTextW(dc, phrase.as_ptr(), -1, &mut single_rc, DT_SINGLELINE | DT_CALCRECT);
            assert!(single_rc.right > 64, "unwrapped phrase must exceed 64px width");
            let mut wrap_rc = RECT::new(4, 4, 68, 0);
            let wrap_h = DrawTextW(dc, phrase.as_ptr(), -1, &mut wrap_rc, DT_WORDBREAK | DT_CALCRECT);
            assert!(wrap_h >= single_h * 2, "DT_WORDBREAK must wrap into multiple lines (got {wrap_h} vs {single_h})");
            assert!(wrap_rc.right - wrap_rc.left <= 64, "wrapped width {} must fit within 64px", wrap_rc.right - wrap_rc.left);
            assert_eq!(wrap_rc.bottom - wrap_rc.top, wrap_h);

            buf.fill(0);
            let mut wrap_paint_rc = RECT::new(4, 4, 68, 44);
            let wrap_drawn_h = DrawTextW(dc, phrase.as_ptr(), -1, &mut wrap_paint_rc, DT_WORDBREAK);
            assert_eq!(wrap_drawn_h, wrap_h);
            let ro: &[u8] = buf;
            let line1_lit = (4..(4 + single_h as usize))
                .flat_map(|py| (4..68).map(move |px| ro[(py * 128 + px) * 4 + 2]))
                .filter(|&r| r > 0)
                .count();
            let line2_lit = ((4 + single_h as usize)..44)
                .flat_map(|py| (4..68).map(move |px| ro[(py * 128 + px) * 4 + 2]))
                .filter(|&r| r > 0)
                .count();
            assert!(line1_lit > 10 && line2_lit > 10, "DT_WORDBREAK must render glyphs on both line 1 ({line1_lit}) and line 2+ ({line2_lit})");

            // 4. DrawFrameControl renders distinct real controls/states into the DIB
            //    and rejects unsupported control types or null/invalid args.
            let mut render_ctrl = |u_type: u32, u_state: u32| -> Vec<u8> {
                buf.fill(0);
                let mut r = RECT::new(0, 0, 20, 20);
                assert_eq!(DrawFrameControl(dc, &mut r, u_type, u_state), TRUE);
                buf[..128 * 20 * 4].to_vec()
            };
            let chk_off = render_ctrl(4 /* DFC_BUTTON */, 0x0000 /* DFCS_BUTTONCHECK */);
            let chk_on = render_ctrl(4, 0x0000 | 0x0400 /* DFCS_CHECKED */);
            assert_ne!(chk_off, chk_on, "checked checkbox must render a checkmark");
            let radio_off = render_ctrl(4, 0x0004 /* DFCS_BUTTONRADIO */);
            let radio_on = render_ctrl(4, 0x0004 | 0x0400 /* DFCS_CHECKED */);
            assert_ne!(radio_off, radio_on, "checked radio button must render a center dot");
            assert_ne!(chk_off, radio_off, "checkbox and radio button must render distinct artwork");
            let cap_close = render_ctrl(1 /* DFC_CAPTION */, 0x0000 /* DFCS_CAPTIONCLOSE */);
            let scroll_up = render_ctrl(3 /* DFC_SCROLL */, 0x0000 /* DFCS_SCROLLUP */);
            assert_ne!(cap_close, scroll_up, "caption close and scroll arrow must render distinct glyphs");
            let push_up = render_ctrl(4, 0x0010 /* DFCS_BUTTONPUSH */);
            let push_dn = render_ctrl(4, 0x0010 | 0x0200 /* DFCS_PUSHED */);
            assert_ne!(push_up, push_dn, "pushed button must invert 3D bevel");

            let mut adj_rc = RECT::new(0, 0, 20, 20);
            assert_eq!(DrawFrameControl(dc, &mut adj_rc, 4, 0x0010 | 0x2000 /* DFCS_ADJUSTRECT */), TRUE);
            assert_eq!(adj_rc, RECT::new(2, 2, 18, 18));

            let mut frame_rc = RECT::new(0, 0, 16, 16);
            assert_eq!(DrawFrameControl(dc, &mut frame_rc, 99, 0), FALSE);
            assert_eq!(DrawFrameControl(0, &mut frame_rc, 4, 0), FALSE);
            assert_eq!(DrawFrameControl(dc, std::ptr::null_mut(), 4, 0), FALSE);

            crate::misc::gdi32::SelectObject(dc, old_bm);
            crate::misc::gdi32::DeleteObject(hbm);
            crate::misc::gdi32::DeleteDC(dc);
        }
    }

    #[test]
    fn set_thread_desktop_accepts_default_and_rejects_invalid() {
        unsafe {
            assert!(crate::lookup("user32.dll", "SetThreadDesktop").is_some());
            let desk = GetThreadDesktop(0);
            assert_eq!(SetThreadDesktop(desk), TRUE);
            assert_eq!(SetThreadDesktop(0), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_HANDLE);
            assert_eq!(SetThreadDesktop(0xDEAD_BEEF), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_HANDLE);
        }
    }
}
