//! Independently verified Win64 `NtUser*` syscalls (`ntuser_a` partition)
//! replacing `win32u.dll` Wine 12 `-syscall` stubs.
//!
//! # Primary sources
//! - System Informer (`phnt/include/ntuser.h`) for Win10/Win11 `win32u.dll`
//!   Win64 syscall signatures, struct layouts, and live x64 validation notes
//!   (`NtUserCalculatePopupWindowPosition`, `NtUserConvertMemHandle`,
//!   `NtUserCreateEmptyCursorObject`, `NtUserCreateLocalMemHandle`,
//!   `NtUserDefSetText`, `NtUserFillWindow`, `NtUserGetCIMSSM`,
//!   `NtUserGetClassIcoCur`, `NtUserGetControlBrush`, `NtUserGetControlColor`,
//!   `NtUserGetDisplayAutoRotationPreferencesByProcessId`,
//!   `NtUserGetDpiForCurrentProcess`, `NtUserGetGestureExtArgs`,
//!   `NtUserGetInputDesktop`, `NtUserGetMenuIndex`,
//!   `NtUserGetPhysicalDeviceRect`, `NtUserGetPointerCursorId`,
//!   `NtUserGetPointerDevice`, `NtUserGetPointerDeviceCursors`,
//!   `NtUserGetPointerDeviceOrientation`, `NtUserGetPointerInputTransform`,
//!   `NtUserGetProp2`, `NtUserGetSystemContentRects`,
//!   `NtUserGetTopLevelWindow`, `NtUserGetUnpredictedMessagePos`,
//!   `NtUserGetWindowBand`, `NtUserGetWindowCompositionAttribute`,
//!   `NtUserGetWindowMinimizeRect`, `NtUserGetWindowProcessHandle`,
//!   `NtUserSetSystemContentRects`).
//! - Microsoft retail Windows 11 `10.0.26100.863` x64 `win32kbase.sys`
//!   (`ImageBase 0x1c0000000`, PDB `6D76500C9E5AA59812CC93815DB95EA21`):
//!   - `NtUserSetSystemContentRects` (`0x1d7000..0x1d73c6`, SEH scope
//!     `0x1d71da..0x1d723a` filter `0x2559d5` -> handler `0x1d7259..0x1d72f1`):
//!     2-arg `(UINT32 count, const RECT *rects) -> BOOL`. Checks
//!     `CheckCapability(L"windowManagementSystem")` (`0x195b30` ->
//!     `RtlCapabilityCheck(NULL, ...)`; failure -> `ERROR_ACCESS_DENIED = 5`),
//!     validates `1 <= count <= 4` and `rects != NULL` (`ERROR_INVALID_PARAMETER = 87`),
//!     enforces native x64 4-byte alignment (`ExRaiseDatatypeMisalignment`) and
//!     readable `count * 16` user bytes under SEH (any fault ->
//!     `ERROR_INVALID_PARAMETER = 87`), then stores verbatim rects via
//!     `CContentRects::SetContentRects` (`0x1c8234` -> `CContentRects::Set` `0x1c8148`),
//!     preserving `LastError` on success and preserving prior state on any failure.
//!   - `NtUserGetSystemContentRects` (`0x1d41b0..0x1d44d7`, SEH scopes
//!     `0x1d41f5..0x1d4212`, `0x1d42c6..0x1d4314`, `0x1d432c..0x1d4360`; all
//!     handlers overwrite `LastError` with `ERROR_INVALID_PARAMETER = 87`):
//!     2-arg `(UINT32 *count, RECT *rects) -> BOOL` with no capability gate.
//!     `count == NULL` -> `ERROR_INVALID_PARAMETER (87)`.
//!     `rects == NULL` -> queries `CContentRects::GetCount` (`0x1c8108`, initial `0`
//!     from `CContentRects::GetInstance` `0x19fd40`), writes `*count` without
//!     alignment requirement, preserves `LastError`.
//!     `rects != NULL` -> reads `cap = *count` (no alignment check), runs
//!     `ProbeForWrite(rects, cap * 16, 4)` (no-op when `cap == 0`; enforces 4-byte
//!     alignment and full-capacity writability before lookup when `cap > 0`),
//!     calls `CContentRects::GetContentRects` (`0x1c8090` -> `CContentRects::Get`
//!     `0x1c7ef0`), always writes `*count = actual`, copies `actual * 16` bytes if
//!     `cap >= actual` (preserving `LastError`), else fails with
//!     `ERROR_INSUFFICIENT_BUFFER (122)`.
//! - ReactOS (`win32ss/include/ntuser.h`, `win32ss/user/ntuser/{clipboard,
//!   defwnd,menu,misc,painting,window}.c`) for Win32k syscall contracts,
//!   `LARGE_STRING`, `DefWndControlColor`, and `IntFillWindow`.
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`) for empirical
//!   x64 syscall arity and return-type cross-checks.
//! - Microsoft Learn (`CalculatePopupWindowPosition`,
//!   `GetDisplayAutoRotationPreferencesByProcessId`, `GetGestureExtraArgs`,
//!   `GetPointerCursorId`, `GetPointerDevice`, `GetPointerDeviceCursors`,
//!   `GetPointerInputTransform`, `GetUnpredictedMessagePos`) and Wine 12.0-rc2
//!   `include/winuser.h` (`TPM_*`, `POINTER_DEVICE_CURSOR_INFO`,
//!   `INPUT_TRANSFORM`, LGPL-2.1-or-later).

use super::*;
use crate::kernel32::memory::{
    is_global_handle, GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock,
};
use crate::user32::{e, guest};
use std::ptr::null_mut;
use std::sync::atomic::Ordering;
use std::sync::RwLock;

const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as NTSTATUS;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xc000_0023u32 as NTSTATUS;
const STATUS_BUFFER_OVERFLOW: NTSTATUS = 0x8000_0005u32 as NTSTATUS;
const GMEM_MOVEABLE_ZERO: u32 = 0x0042;

const OBJ_BRUSH: u32 = 2;
const WM_CTLCOLORMSGBOX: u32 = 0x0132;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const CTLCOLOR_EDIT: u32 = 1;
const CTLCOLOR_LISTBOX: u32 = 2;
const CTLCOLOR_SCROLLBAR: u32 = 5;
const CTLCOLOR_MAX: usize = 7;

const COLOR_SCROLLBAR: i32 = 0;
const COLOR_WINDOW: i32 = 5;
const COLOR_WINDOWTEXT: i32 = 8;
const COLOR_3DFACE: i32 = 15;
const COLOR_3DHILIGHT: i32 = 20;

const CS_PARENTDC: u32 = 0x0080;
const SM_CXMINIMIZED: i32 = 57;
const SM_CYMINIMIZED: i32 = 58;
const ZBID_DESKTOP: u32 = 1;

const TPM_CENTERALIGN: u32 = 0x0004;
const TPM_RIGHTALIGN: u32 = 0x0008;
const TPM_VCENTERALIGN: u32 = 0x0010;
const TPM_BOTTOMALIGN: u32 = 0x0020;
const TPM_VERTICAL: u32 = 0x0040;
const TPM_LAYOUTRTL: u32 = 0x8000;
const TPM_WORKAREA: u32 = 0x1_0000;

const MONITOR_DEFAULTTONEAREST: u32 = 2;

const PT_MOUSE: u32 = 4;
const POINTER_DEVICE_TYPE_EXTERNAL_PEN: u32 = 2;
const POINTER_DEVICE_CURSOR_TYPE_TIP: u32 = 1;
const POINTER_DEVICE_CURSOR_TYPE_ERASER: u32 = 2;
const POINTER_INFO_SIZE: usize = 96;
const INPUT_TRANSFORM_SIZE: usize = 64;
const MAX_CLIP_MEM: usize = 64 * 1024 * 1024;
const MAX_DEF_TEXT_BYTES: usize = 16 * 1024 * 1024;
const MAX_SYSTEM_CONTENT_RECTS: usize = 4;
const RECT_SIZE: usize = std::mem::size_of::<RECT>();

/// UTF-16 NUL-terminated `"windowManagementSystem"` (`win32kbase.sys` `0x27fa38`).
const WINDOW_MANAGEMENT_SYSTEM_CAP: [u16; 23] = [
    b'w' as u16, b'i' as u16, b'n' as u16, b'd' as u16, b'o' as u16, b'w' as u16,
    b'M' as u16, b'a' as u16, b'n' as u16, b'a' as u16, b'g' as u16, b'e' as u16,
    b'm' as u16, b'e' as u16, b'n' as u16, b't' as u16, b'S' as u16, b'y' as u16,
    b's' as u16, b't' as u16, b'e' as u16, b'm' as u16, 0,
];

/// Guest-local session store mirroring `win32kbase.sys!CContentRects` (`0x19fd40`):
/// zero-initialized with `count = 0` and up to 4 raw `RECT` entries.
/// `SYSTEM_CONTENT_RECTS` is a strict leaf lock (never held across capability
/// checks or guest memory probes/copies).
struct ContentRectsState {
    rects: [RECT; MAX_SYSTEM_CONTENT_RECTS],
    count: u32,
}

impl ContentRectsState {
    const fn new() -> Self {
        Self {
            rects: [RECT::new(0, 0, 0, 0); MAX_SYSTEM_CONTENT_RECTS],
            count: 0,
        }
    }

    fn get_count(&self) -> u32 {
        self.count
    }

    /// Mirrors `CContentRects::Get` (`win32kbase.sys` `0x1c7ef0`).
    fn get(&self, cap: u32, out: &mut [RECT; MAX_SYSTEM_CONTENT_RECTS]) -> (bool, u32) {
        let actual = self.count;
        if cap < actual {
            return (false, actual);
        }
        let n = actual as usize;
        out[..n].copy_from_slice(&self.rects[..n]);
        (true, actual)
    }

    /// Mirrors `CContentRects::Set` (`win32kbase.sys` `0x1c8148`).
    fn set(&mut self, count: u32, src: &[RECT]) {
        let n = count as usize;
        self.rects[..n].copy_from_slice(&src[..n]);
        self.count = count;
    }
}

static SYSTEM_CONTENT_RECTS: RwLock<ContentRectsState> = RwLock::new(ContentRectsState::new());

/// Win64 `LARGE_STRING` (16 bytes, ReactOS `win32ss/include/ntuser.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LargeString {
    pub length: u32,
    pub max_and_ansi: u32,
    pub buffer: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CompositionAttribute {
    selector: u32,
    _pad0: u32,
    data: *mut u8,
    bytes: u32,
    _pad1: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PointerDeviceInfo {
    orientation: u32,
    _pad0: u32,
    handle: usize,
    kind: u32,
    _pad1: u32,
    _monitor: usize,
    first_cursor: u32,
    _contacts: u16,
    _product: [u16; 520],
    _pad2: u16,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct PointerDeviceCursorInfo {
    cursor_id: u32,
    cursor_type: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PointerInfoHeader {
    kind: u32,
    _id: u32,
    _frame: u32,
    _flags: u32,
    source: usize,
    _target: usize,
    _coords: [i32; 8],
    _time: u32,
    history: u32,
    _tail: [u32; 6],
}

const _: () = {
    assert!(std::mem::size_of::<LargeString>() == 16);
    assert!(std::mem::size_of::<CompositionAttribute>() == 24);
    assert!(std::mem::size_of::<PointerDeviceInfo>() == 1080);
    assert!(std::mem::size_of::<PointerDeviceCursorInfo>() == 8);
    assert!(std::mem::size_of::<PointerInfoHeader>() == POINTER_INFO_SIZE);
    assert!(RECT_SIZE == 16);
};

fn fail(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

// ===========================================================================
// Re-exports with exact Win64 ABI parity
// ===========================================================================

pub use crate::user32::input::GetGestureExtraArgs as NtUserGetGestureExtArgs;
pub use crate::user32::message::GetCurrentInputMessageSource as NtUserGetCIMSSM;

// ===========================================================================
// Popup positioning, window hierarchy, properties, text, band & attributes
// ===========================================================================

fn rect_non_empty(r: RECT) -> bool {
    r.right > r.left && r.bottom > r.top
}

fn rect_intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

fn point_in_rect(p: POINT, r: RECT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

fn clamp_axis(pos: i32, len: i32, lo: i32, hi: i32) -> i32 {
    let max_pos = hi.saturating_sub(len);
    if max_pos < lo {
        lo
    } else {
        pos.clamp(lo, max_pos)
    }
}

fn popup_candidate(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x.saturating_add(w),
        bottom: y.saturating_add(h),
    }
}

fn fits_in(r: RECT, bounds: RECT) -> bool {
    r.left >= bounds.left && r.top >= bounds.top && r.right <= bounds.right && r.bottom <= bounds.bottom
}

pub unsafe extern "win64" fn NtUserCalculatePopupWindowPosition(
    anchor: *const POINT,
    size: *const GdiSize,
    flags: u32,
    exclude: *const RECT,
    out: *mut RECT,
) -> BOOL {
    if anchor.is_null() || size.is_null() || out.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(anchor as usize, std::mem::size_of::<POINT>(), false)
        || !guest::valid(size as usize, std::mem::size_of::<GdiSize>(), false)
        || !guest::valid(out as usize, std::mem::size_of::<RECT>(), true)
    {
        return fail(err::ERROR_NOACCESS);
    }
    let excl = if exclude.is_null() {
        None
    } else {
        if !guest::valid(exclude as usize, std::mem::size_of::<RECT>(), false) {
            return fail(err::ERROR_NOACCESS);
        }
        let r = exclude.read_unaligned();
        rect_non_empty(r).then_some(r)
    };

    let pt = anchor.read_unaligned();
    let sz = size.read_unaligned();
    if sz.cx < 0 || sz.cy < 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    let packed_pt = (pt.x as u32 as u64) | ((pt.y as u32 as u64) << 32);
    let hmon = monitor::MonitorFromPoint(packed_pt, MONITOR_DEFAULTTONEAREST);
    let mut mi = [0u8; 40];
    mi.as_mut_ptr().cast::<u32>().write_unaligned(40);
    let (mon_rect, work_rect) = if hmon != 0 && monitor::GetMonitorInfoW(hmon, mi.as_mut_ptr()) != FALSE {
        let rc_mon = mi.as_ptr().add(4).cast::<RECT>().read_unaligned();
        let rc_work = mi.as_ptr().add(20).cast::<RECT>().read_unaligned();
        (rc_mon, rc_work)
    } else {
        (monitor::primary_rect(), monitor::primary_work_area())
    };
    let bounds = if flags & TPM_WORKAREA != 0 || point_in_rect(pt, work_rect) {
        work_rect
    } else {
        mon_rect
    };

    let rtl = flags & TPM_LAYOUTRTL != 0;
    let h_align = flags & (TPM_CENTERALIGN | TPM_RIGHTALIGN);
    let mut x = match h_align {
        TPM_CENTERALIGN => pt.x.saturating_sub(sz.cx / 2),
        TPM_RIGHTALIGN => if rtl { pt.x } else { pt.x.saturating_sub(sz.cx) },
        _ => if rtl { pt.x.saturating_sub(sz.cx) } else { pt.x },
    };
    let v_align = flags & (TPM_VCENTERALIGN | TPM_BOTTOMALIGN);
    let mut y = match v_align {
        TPM_VCENTERALIGN => pt.y.saturating_sub(sz.cy / 2),
        TPM_BOTTOMALIGN => pt.y.saturating_sub(sz.cy),
        _ => pt.y,
    };

    let mut rect = popup_candidate(x, y, sz.cx, sz.cy);

    if let Some(ex) = excl {
        if rect_intersects(rect, ex) {
            let prefer_vertical = flags & TPM_VERTICAL != 0;
            let try_h = || -> Option<RECT> {
                let candidates = if h_align == TPM_RIGHTALIGN && !rtl || (h_align == 0 && rtl) {
                    [ex.left.saturating_sub(sz.cx), ex.right]
                } else {
                    [ex.right, ex.left.saturating_sub(sz.cx)]
                };
                candidates.into_iter().find_map(|cx| {
                    let cy = clamp_axis(y, sz.cy, bounds.top, bounds.bottom);
                    let c = popup_candidate(cx, cy, sz.cx, sz.cy);
                    (fits_in(c, bounds) && !rect_intersects(c, ex)).then_some(c)
                })
            };
            let try_v = || -> Option<RECT> {
                let candidates = if v_align == TPM_BOTTOMALIGN {
                    [ex.top.saturating_sub(sz.cy), ex.bottom]
                } else {
                    [ex.bottom, ex.top.saturating_sub(sz.cy)]
                };
                candidates.into_iter().find_map(|cy| {
                    let cx = clamp_axis(x, sz.cx, bounds.left, bounds.right);
                    let c = popup_candidate(cx, cy, sz.cx, sz.cy);
                    (fits_in(c, bounds) && !rect_intersects(c, ex)).then_some(c)
                })
            };
            let chosen = if prefer_vertical {
                try_v().or_else(try_h)
            } else {
                try_h().or_else(try_v)
            };
            if let Some(c) = chosen {
                out.write_unaligned(c);
                return TRUE;
            }
        }
    }

    x = clamp_axis(x, sz.cx, bounds.left, bounds.right);
    y = clamp_axis(y, sz.cy, bounds.top, bounds.bottom);
    rect = popup_candidate(x, y, sz.cx, sz.cy);
    out.write_unaligned(rect);
    TRUE
}

pub unsafe extern "win64" fn NtUserGetTopLevelWindow(hwnd: HWND) -> HWND {
    // GA_ROOT (2) returns NULL for DESKTOP_HWND, sets ERROR_INVALID_WINDOW_HANDLE
    // for invalid HWNDs, walks child chains to the top-level ancestor, and
    // returns top-level and message-only windows unchanged.
    window::GetAncestor(hwnd, 2)
}

pub unsafe extern "win64" fn NtUserGetWindowProcessHandle(
    hwnd: HWND,
    desired_access: u32,
) -> HANDLE {
    let mut pid = 0u32;
    let tid = window::GetWindowThreadProcessId(hwnd, &mut pid);
    if tid == 0 {
        return null_mut();
    }
    crate::kernel32::process::OpenProcess(desired_access, FALSE, pid)
}

pub unsafe extern "win64" fn NtUserGetWindowCompositionAttribute(
    hwnd: HWND,
    data: *mut u8,
) -> BOOL {
    if !window::exists(hwnd as usize) {
        return fail(e::INVALID_WINDOW_HANDLE);
    }
    if data.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(data as usize, std::mem::size_of::<CompositionAttribute>(), false) {
        return fail(err::ERROR_NOACCESS);
    }
    let req = data.cast::<CompositionAttribute>().read_unaligned();
    if req.data.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // Mirror NtUserSetWindowCompositionAttribute selectors plus read-only DWM queries.
    if req.selector == 14 {
        let Some(w) = window::get(hwnd as usize) else {
            return fail(e::INVALID_WINDOW_HANDLE);
        };
        if !crate::misc::dwmapi::dwm132::is_top_level_window(&w) {
            return fail(e::INVALID_WINDOW_HANDLE);
        }
        if req.bytes < 4 {
            return fail(err::ERROR_INSUFFICIENT_BUFFER);
        }
        if !guest::valid(req.data as usize, 4, true) {
            return fail(err::ERROR_NOACCESS);
        }
        let active = super::focus301::video_overlay_active(hwnd);
        req.data.cast::<BOOL>().write_unaligned(active as BOOL);
        return TRUE;
    }
    if req.selector == 19 && req.bytes == 16 {
        let Some(w) = crate::misc::dwmapi::live_window(hwnd) else {
            return fail(e::INVALID_WINDOW_HANDLE);
        };
        if w.data().native {
            return fail(err::ERROR_NOT_SUPPORTED);
        }
        if !guest::valid(req.data as usize, 16, true) {
            return fail(err::ERROR_NOACCESS);
        }
        req.data.cast::<[u32; 4]>().write_unaligned(crate::misc::dwmapi::get_accent(&w));
        return TRUE;
    }
    let dwm_attr = match req.selector {
        1 => 1,   // WCA_NCRENDERING_ENABLED -> DWMWA_NCRENDERING_ENABLED
        2 => 2,   // WCA_NCRENDERING_POLICY -> DWMWA_NCRENDERING_POLICY
        6 => 6,   // WCA_NONCLIENT_RTL_LAYOUT -> DWMWA_NONCLIENT_RTL_LAYOUT
        18 => 14, // WCA_CLOAKED -> DWMWA_CLOAKED
        26 => 20, // WCA_USEDARKMODECOLORS -> DWMWA_USE_IMMERSIVE_DARK_MODE
        _ => return fail(err::ERROR_NOT_SUPPORTED),
    };
    if req.bytes < 4 {
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !guest::valid(req.data as usize, 4, true) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut value = 0u32;
    let hr = crate::misc::dwmapi::DwmGetWindowAttribute(
        hwnd,
        dwm_attr,
        (&mut value as *mut u32).cast::<u8>(),
        4,
    );
    if hr < 0 {
        return fail(if hr == E_INVALIDARG {
            err::ERROR_INVALID_PARAMETER
        } else {
            e::INVALID_WINDOW_HANDLE
        });
    }
    req.data.cast::<u32>().write_unaligned(value);
    TRUE
}

/// Win11 win32u RVA 8eb0, win32kfull 26100.863 RVA 2430d0. The runtime
/// allocates CLIENTINFO with the TEB, so a live guest has both flag words.
pub unsafe extern "win64" fn NtUserDisableProcessWindowFiltering() -> BOOL {
    let teb = crate::teb::current();
    window::WINDOW_FILTER_DISABLED.store(true, Ordering::Release);
    let offset = crate::teb::off::WIN32_CLIENT_FLAGS;
    let flags = crate::teb::field::<u64>(teb, offset);
    crate::teb::set_field(teb, offset, flags | 4);
    TRUE
}

/// win32kfull 26100.863 RVA 2a66e0. The process bit is sticky, but only
/// set when RtlQueryElevationFlags reports UAC disabled. No token change.
pub unsafe extern "win64" fn NtUserSetProcessUIAccessZorder() -> BOOL {
    enable_uiaccess_zorder(crate::teb::kuser_shadow_page())
}

unsafe fn enable_uiaccess_zorder(shared: *const u8) -> BOOL {
    // SharedDataFlags.DbgElevationEnabled is clear in the guest's initial
    // KUSER_SHARED_DATA. A missing or inaccessible page cannot grant a bit.
    let mut flags = [0u8; 4];
    if !shared.is_null()
        && read_guest_bytes(shared.wrapping_add(0x2f0), &mut flags)
        && u32::from_le_bytes(flags) & 2 == 0
    {
        window::UIACCESS_ZORDER.store(true, Ordering::Release);
    }
    TRUE
}

pub unsafe extern "win64" fn NtUserGetWindowBand(hwnd: HWND, band: *mut u32) -> BOOL {
    let h = hwnd as usize;
    let value = if h == window::DESKTOP_HWND {
        ZBID_DESKTOP
    } else if let Some(w) = window::get(h) {
        w.data().window_band
    } else {
        return fail(e::INVALID_WINDOW_HANDLE);
    };
    if band.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !write_guest_bytes(band.cast(), &value.to_le_bytes()) {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

pub unsafe extern "win64" fn NtUserGetWindowMinimizeRect(hwnd: HWND, out: *mut RECT) -> BOOL {
    if !window::exists(hwnd as usize) {
        return fail(e::INVALID_WINDOW_HANDLE);
    }
    if out.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(out as usize, std::mem::size_of::<RECT>(), true) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut wp = std::mem::zeroed::<WINDOWPLACEMENT>();
    wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    if window::GetWindowPlacement(hwnd, &mut wp) == FALSE {
        return FALSE;
    }
    let width = u32_misc::GetSystemMetrics(SM_CXMINIMIZED).max(1);
    let height = u32_misc::GetSystemMetrics(SM_CYMINIMIZED).max(1);
    let (x, y) = if wp.min_pos.x != -1
        && wp.min_pos.y != -1
        && wp.min_pos.x > -30_000
        && wp.min_pos.y > -30_000
    {
        (wp.min_pos.x, wp.min_pos.y)
    } else {
        let work = monitor::work_area_for_window(hwnd as usize);
        (work.left, work.bottom.saturating_sub(height))
    };
    out.write_unaligned(RECT {
        left: x,
        top: y,
        right: x.saturating_add(width),
        bottom: y.saturating_add(height),
    });
    TRUE
}

pub unsafe extern "win64" fn NtUserGetProp2(hwnd: HWND, string: *const UnicodeString) -> HANDLE {
    if !window::exists(hwnd as usize) {
        crate::teb::set_last_error(e::INVALID_WINDOW_HANDLE);
        return null_mut();
    }
    if string.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    match super::read_unicode_string(string) {
        Ok(Some(w)) if w.len() > 1 => window::GetPropW(hwnd, w.as_ptr()) as HANDLE,
        Ok(_) => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            null_mut()
        }
        Err(()) => {
            crate::teb::set_last_error(err::ERROR_NOACCESS);
            null_mut()
        }
    }
}

pub unsafe extern "win64" fn NtUserDefSetText(hwnd: HWND, text: *const LargeString) -> BOOL {
    if !window::exists(hwnd as usize) {
        return fail(e::INVALID_WINDOW_HANDLE);
    }
    if text.is_null() {
        window::set_internal_text(hwnd as usize, Vec::new());
        return TRUE;
    }
    if !guest::valid(text as usize, std::mem::size_of::<LargeString>(), false) {
        return fail(err::ERROR_NOACCESS);
    }
    let ls = text.read_unaligned();
    let max_len = ls.max_and_ansi & 0x7fff_ffff;
    let is_ansi = (ls.max_and_ansi >> 31) != 0;
    if ls.length == 0 {
        window::set_internal_text(hwnd as usize, Vec::new());
        return TRUE;
    }
    if ls.buffer.is_null()
        || (max_len != 0 && ls.length > max_len)
        || (ls.length as usize) > MAX_DEF_TEXT_BYTES
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(ls.buffer as usize, ls.length as usize, false) {
        return fail(err::ERROR_NOACCESS);
    }
    let units = if is_ansi {
        let mut bytes = std::slice::from_raw_parts(ls.buffer, ls.length as usize);
        if bytes.last() == Some(&0) {
            bytes = &bytes[..bytes.len() - 1];
        }
        match crate::strings::decode_cp(crate::strings::ACP, bytes) {
            Ok(s) => s.encode_utf16().collect(),
            Err(()) => bytes.iter().map(|&b| b as u16).collect(),
        }
    } else {
        if ls.length % 2 != 0 {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        let mut w = crate::strings::read_wide_slice(ls.buffer.cast::<u16>(), (ls.length / 2) as usize);
        if w.last() == Some(&0) {
            w.pop();
        }
        w
    };
    window::set_internal_text(hwnd as usize, units);
    TRUE
}

pub unsafe extern "win64" fn NtUserGetClassIcoCur(hwnd: HWND, index: u32) -> usize {
    if !window::exists(hwnd as usize) {
        crate::teb::set_last_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    let idx = index as i32;
    if !matches!(idx, -12 | -14 | -34) {
        crate::teb::set_last_error(e::INVALID_INDEX);
        return 0;
    }
    window::GetClassLongPtrW(hwnd, idx)
}

// ===========================================================================
// Control colors, window fill, menu index & cursor object reservation
// ===========================================================================

unsafe fn default_control_color(hdc: usize, ctl_type: u32) -> usize {
    if ctl_type == CTLCOLOR_SCROLLBAR {
        gdi32::SetTextColor(hdc, u32_misc::GetSysColor(COLOR_3DFACE));
        gdi32::SetBkColor(hdc, u32_misc::GetSysColor(COLOR_3DHILIGHT));
        return u32_misc::GetSysColorBrush(COLOR_SCROLLBAR);
    }
    gdi32::SetTextColor(hdc, u32_misc::GetSysColor(COLOR_WINDOWTEXT));
    if matches!(ctl_type, CTLCOLOR_EDIT | CTLCOLOR_LISTBOX) {
        gdi32::SetBkColor(hdc, u32_misc::GetSysColor(COLOR_WINDOW));
        u32_misc::GetSysColorBrush(COLOR_WINDOW)
    } else {
        gdi32::SetBkColor(hdc, u32_misc::GetSysColor(COLOR_3DFACE));
        u32_misc::GetSysColorBrush(COLOR_3DFACE)
    }
}

pub unsafe extern "win64" fn NtUserGetControlColor(
    parent: HWND,
    hwnd: HWND,
    hdc: usize,
    ctl_msg: u32,
) -> usize {
    if hdc == 0
        || !(WM_CTLCOLORMSGBOX..=WM_CTLCOLORSTATIC).contains(&ctl_msg)
        || !window::exists(hwnd as usize)
    {
        return 0;
    }
    let target = if parent.is_null() {
        hwnd
    } else if parent as usize == window::DESKTOP_HWND {
        return default_control_color(hdc, ctl_msg - WM_CTLCOLORMSGBOX);
    } else if window::exists(parent as usize) {
        parent
    } else {
        return 0;
    };
    let brush = message::send_message(target as usize, ctl_msg, hdc, hwnd as usize as LPARAM) as usize;
    if brush != 0 && gdi32::GetObjectType(brush) == OBJ_BRUSH {
        return brush;
    }
    default_control_color(hdc, ctl_msg - WM_CTLCOLORMSGBOX)
}

pub unsafe extern "win64" fn NtUserGetControlBrush(
    hwnd: HWND,
    hdc: usize,
    ctl_msg: u32,
) -> usize {
    if hdc == 0
        || !(WM_CTLCOLORMSGBOX..=WM_CTLCOLORSTATIC).contains(&ctl_msg)
        || !window::exists(hwnd as usize)
    {
        return 0;
    }
    let parent = window::GetParent(hwnd);
    NtUserGetControlColor(parent, hwnd, hdc, ctl_msg)
}

pub unsafe extern "win64" fn NtUserFillWindow(
    brush_hwnd: HWND,
    hwnd: HWND,
    hdc: usize,
    brush: usize,
) -> BOOL {
    if hdc == 0 || !matches!(gdi32::GetObjectType(hdc), OBJ_DC | OBJ_MEMDC) {
        return FALSE;
    }
    let Some(w) = window::get(hwnd as usize) else {
        return FALSE;
    };
    let parent = if brush_hwnd.is_null() {
        hwnd
    } else if brush_hwnd as usize != window::DESKTOP_HWND && !window::exists(brush_hwnd as usize) {
        return FALSE;
    } else {
        brush_hwnd
    };

    let mut clip = GdiRect::default();
    let clip_type = gdi32::GetClipBox(hdc, &mut clip);
    if clip_type <= 1 {
        return FALSE;
    }
    let mut fill_rect = RECT {
        left: clip.left,
        top: clip.top,
        right: clip.right,
        bottom: clip.bottom,
    };
    let is_parent_dc = w.class.style.load(Ordering::Relaxed) & CS_PARENTDC != 0;
    let child_client = w.data().client;
    drop(w);

    if is_parent_dc {
        let mut client = RECT::default();
        if window::GetClientRect(hwnd, &mut client) == FALSE {
            return FALSE;
        }
        fill_rect = RECT {
            left: fill_rect.left.max(client.left),
            top: fill_rect.top.max(client.top),
            right: fill_rect.right.min(client.right),
            bottom: fill_rect.bottom.min(client.bottom),
        };
        if !rect_non_empty(fill_rect) {
            return FALSE;
        }
    }

    let (org_x, org_y) = if parent as usize != window::DESKTOP_HWND {
        if let Some(pw) = window::get(parent as usize) {
            let pc = pw.data().client;
            (
                pc.left.saturating_sub(child_client.left),
                pc.top.saturating_sub(child_client.top),
            )
        } else {
            (0, 0)
        }
    } else {
        (0, 0)
    };

    let mut old_org = GdiPoint { x: 0, y: 0 };
    gdi32::SetBrushOrgEx(hdc, org_x, org_y, &mut old_org);

    let resolved_brush = if brush < CTLCOLOR_MAX {
        NtUserGetControlColor(parent, hwnd, hdc, WM_CTLCOLORMSGBOX + brush as u32)
    } else {
        brush
    };
    let filled = if resolved_brush != 0 {
        u32_misc::FillRect(hdc, &fill_rect, resolved_brush) != 0
    } else {
        false
    };
    gdi32::SetBrushOrgEx(hdc, old_org.x, old_org.y, null_mut());
    filled as BOOL
}

pub unsafe extern "win64" fn NtUserGetMenuIndex(menu: usize, submenu: usize) -> u32 {
    u32_misc::GetMenuIndex(menu, submenu)
}

pub unsafe extern "win64" fn NtUserCreateEmptyCursorObject(_animated: i32) -> usize {
    // Reserves an empty cursor slot in win32u::icons (supports both static and
    // animated NtUserSetCursorIconData payloads and DestroyCursor/DestroyIcon).
    super::icons::reserve(false)
}

// ===========================================================================
// Clipboard memory handles (NtUserConvertMemHandle / NtUserCreateLocalMemHandle)
// ===========================================================================

pub unsafe extern "win64" fn NtUserConvertMemHandle(data: *const u8, length: u32) -> HANDLE {
    let len = length as usize;
    if len > MAX_CLIP_MEM {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    if len > 0 {
        if data.is_null() {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        if !guest::valid(data as usize, len, false) {
            crate::teb::set_last_error(err::ERROR_NOACCESS);
            return null_mut();
        }
    }
    let handle = GlobalAlloc(GMEM_MOVEABLE_ZERO, len);
    if handle.is_null() {
        return null_mut();
    }
    if len > 0 {
        let dst = GlobalLock(handle).cast::<u8>();
        if dst.is_null() {
            let _ = GlobalFree(handle);
            crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return null_mut();
        }
        std::ptr::copy_nonoverlapping(data, dst, len);
        let _ = GlobalUnlock(handle);
    }
    handle
}

pub unsafe extern "win64" fn NtUserCreateLocalMemHandle(
    handle: HANDLE,
    buffer: *mut u8,
    size: u32,
    bytes_needed: *mut u32,
) -> NTSTATUS {
    let saved_err = crate::teb::last_error();
    let status = (|| {
        if handle.is_null() || !is_global_handle(handle) {
            return STATUS_INVALID_HANDLE;
        }
        let total = GlobalSize(handle);
        let Ok(total_u32) = u32::try_from(total) else {
            return STATUS_INVALID_PARAMETER;
        };
        if !bytes_needed.is_null() {
            if !guest::valid(bytes_needed as usize, 4, true) {
                return STATUS_ACCESS_VIOLATION;
            }
            bytes_needed.write_unaligned(total_u32);
        }
        let cap = size as usize;
        if buffer.is_null() {
            if cap > 0 {
                return STATUS_ACCESS_VIOLATION;
            }
            return if total == 0 {
                STATUS_SUCCESS
            } else {
                STATUS_BUFFER_TOO_SMALL
            };
        }
        let copy_len = cap.min(total);
        if copy_len > 0 {
            if !guest::valid(buffer as usize, copy_len, true) {
                return STATUS_ACCESS_VIOLATION;
            }
            let src = GlobalLock(handle).cast::<u8>();
            if src.is_null() {
                return STATUS_INVALID_HANDLE;
            }
            std::ptr::copy(src, buffer, copy_len);
            let _ = GlobalUnlock(handle);
        }
        if cap < total {
            STATUS_BUFFER_OVERFLOW
        } else {
            STATUS_SUCCESS
        }
    })();
    crate::teb::set_last_error(saved_err);
    status
}

// ===========================================================================
// DPI, display auto-rotation, system content rects, desktop & message pos
// ===========================================================================

pub unsafe extern "win64" fn NtUserGetDpiForCurrentProcess() -> u32 {
    let ctx = u32_misc::GetDpiAwarenessContextForProcess(null_mut());
    if u32_misc::GetAwarenessFromDpiAwarenessContext(ctx) == 0 {
        96
    } else {
        window::dpi()
    }
}

pub unsafe extern "win64" fn NtUserGetDisplayAutoRotationPreferencesByProcessId(
    pid: u32,
    orientation: *mut u32,
    rotate_screen: *mut BOOL,
) -> BOOL {
    if pid == 0 || orientation.is_null() || rotate_screen.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(orientation as usize, 4, true) || !guest::valid(rotate_screen as usize, 4, true)
    {
        return fail(err::ERROR_NOACCESS);
    }
    if pid != crate::kernel32::process::GetCurrentProcessId() {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    let mut pref = 0u32;
    if u32_misc::GetDisplayAutoRotationPreferences(&mut pref) == FALSE {
        return FALSE;
    }
    orientation.write_unaligned(pref);
    rotate_screen.write_unaligned(FALSE);
    TRUE
}

unsafe fn has_window_management_system_capability() -> bool {
    let mut has_cap: u8 = 0;
    let status = crate::misc::sechost::CapabilityCheck(
        null_mut(),
        WINDOW_MANAGEMENT_SYSTEM_CAP.as_ptr(),
        &mut has_cap,
    );
    status >= 0 && has_cap != 0
}

unsafe fn read_guest_bytes(src: *const u8, dst: &mut [u8]) -> bool {
    if dst.is_empty() {
        return true;
    }
    let addr = src as usize;
    addr > u16::MAX as usize
        && crate::kernel32::memory::guest_io_accessible(addr, dst.len(), false)
        && crate::kernel32::memory::read_guest_io_bytes(src, dst).is_ok()
}

unsafe fn write_guest_bytes(dst: *mut u8, src: &[u8]) -> bool {
    if src.is_empty() {
        return true;
    }
    let addr = dst as usize;
    addr > u16::MAX as usize
        && crate::kernel32::memory::guest_io_accessible(addr, src.len(), true)
        && crate::kernel32::memory::write_guest_io_bytes(dst, src).is_ok()
}

unsafe fn probe_guest_write(dst: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let addr = dst as usize;
    addr > u16::MAX as usize && crate::kernel32::memory::guest_io_accessible(addr, len, true)
}

pub unsafe extern "win64" fn NtUserSetSystemContentRects(
    count: u32,
    rects: *const RECT,
) -> BOOL {
    if !has_window_management_system_capability() {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    if count == 0 || count as usize > MAX_SYSTEM_CONTENT_RECTS || rects.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // Native x64 win32kbase.sys 0x1d71e6..0x1d7234 enforces 4-byte alignment
    // and readable `count * 16` user bytes under SEH scope 0 (`0x1d71da..0x1d723a`);
    // handler `0x1d7259..0x1d72f1` sets `ERROR_INVALID_PARAMETER (87)`.
    if (rects as usize) & 3 != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let n = count as usize;
    let byte_len = n * RECT_SIZE;
    let mut raw = [0u8; MAX_SYSTEM_CONTENT_RECTS * RECT_SIZE];
    if !read_guest_bytes(rects.cast::<u8>(), &mut raw[..byte_len]) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut local = [RECT::new(0, 0, 0, 0); MAX_SYSTEM_CONTENT_RECTS];
    for (i, chunk) in raw[..byte_len].chunks_exact(RECT_SIZE).enumerate() {
        local[i] = RECT {
            left: i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
            top: i32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]),
            right: i32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]),
            bottom: i32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]),
        };
    }
    let mut state = SYSTEM_CONTENT_RECTS
        .write()
        .unwrap_or_else(|e| e.into_inner());
    state.set(count, &local[..n]);
    TRUE
}

pub unsafe extern "win64" fn NtUserGetSystemContentRects(
    count: *mut u32,
    rects: *mut RECT,
) -> BOOL {
    if count.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if rects.is_null() {
        // Retail win32kbase.sys 0x1d41ec..0x1d42aa (SEH scope 0):
        // CContentRects::GetCount() then ProbeAndWriteUlong without alignment check.
        let actual = SYSTEM_CONTENT_RECTS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get_count();
        if !write_guest_bytes(count.cast::<u8>(), &actual.to_le_bytes()) {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        return TRUE;
    }

    // Retail win32kbase.sys 0x1d42c6..0x1d4314 (SEH scope 1):
    // Read `*count` (no alignment check), then `ProbeForWrite(rects, cap * 16, 4)`
    // (no-op when `cap == 0`; enforces 4-byte alignment and full-capacity writability
    // when `cap > 0`). Faults set `ERROR_INVALID_PARAMETER (87)` without touching `*count`.
    let mut cap_raw = [0u8; 4];
    if !read_guest_bytes(count.cast::<u8>(), &mut cap_raw) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let cap = u32::from_le_bytes(cap_raw);
    if cap > 0 {
        if (rects as usize) & 3 != 0 {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        let Some(probe_len) = (cap as usize).checked_mul(RECT_SIZE) else {
            return fail(err::ERROR_INVALID_PARAMETER);
        };
        if !probe_guest_write(rects.cast::<u8>(), probe_len) {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
    }

    let mut local = [RECT::new(0, 0, 0, 0); MAX_SYSTEM_CONTENT_RECTS];
    let (ok, actual) = {
        let state = SYSTEM_CONTENT_RECTS
            .read()
            .unwrap_or_else(|e| e.into_inner());
        state.get(cap, &mut local)
    };

    // Retail win32kbase.sys 0x1d432c..0x1d4360 (SEH scope 2):
    // Always write `*count = actual`; copy `actual * 16` bytes only when `cap >= actual`.
    if !write_guest_bytes(count.cast::<u8>(), &actual.to_le_bytes()) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !ok {
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let copy_n = actual as usize;
    if copy_n > 0 {
        let mut raw = [0u8; MAX_SYSTEM_CONTENT_RECTS * RECT_SIZE];
        for (i, r) in local[..copy_n].iter().enumerate() {
            let off = i * RECT_SIZE;
            raw[off..off + 4].copy_from_slice(&r.left.to_le_bytes());
            raw[off + 4..off + 8].copy_from_slice(&r.top.to_le_bytes());
            raw[off + 8..off + 12].copy_from_slice(&r.right.to_le_bytes());
            raw[off + 12..off + 16].copy_from_slice(&r.bottom.to_le_bytes());
        }
        if !write_guest_bytes(rects.cast::<u8>(), &raw[..copy_n * RECT_SIZE]) {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn NtUserGetInputDesktop() -> usize {
    if !u32_misc::station::on_interactive_station() {
        crate::teb::set_last_error(err::ERROR_ACCESS_DENIED);
        return 0;
    }
    u32_misc::GetThreadDesktop(0)
}

pub unsafe extern "win64" fn NtUserGetUnpredictedMessagePos() -> u32 {
    message::GetMessagePos()
}

// ===========================================================================
// Pointer devices, cursors, transforms & frame discarding
// ===========================================================================

unsafe fn find_pointer_device(handle: usize) -> Option<PointerDeviceInfo> {
    if handle == 0 {
        return None;
    }
    let saved = crate::teb::last_error();
    let mut count = 0u32;
    if input::GetPointerDevices(&mut count, null_mut()) == FALSE || count == 0 {
        crate::teb::set_last_error(saved);
        return None;
    }
    let mut buf = vec![std::mem::zeroed::<PointerDeviceInfo>(); count as usize];
    let ok = input::GetPointerDevices(&mut count, buf.as_mut_ptr().cast::<u8>()) != FALSE;
    crate::teb::set_last_error(saved);
    if !ok {
        return None;
    }
    buf.truncate(count as usize);
    buf.into_iter().find(|d| d.handle == handle)
}

pub unsafe extern "win64" fn NtUserGetPointerDevice(device: HANDLE, out: *mut u8) -> BOOL {
    if out.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(out as usize, std::mem::size_of::<PointerDeviceInfo>(), true) {
        return fail(err::ERROR_NOACCESS);
    }
    let Some(info) = find_pointer_device(device as usize) else {
        return fail(err::ERROR_INVALID_HANDLE);
    };
    out.cast::<PointerDeviceInfo>().write_unaligned(info);
    TRUE
}

pub unsafe extern "win64" fn NtUserGetPointerDeviceCursors(
    device: HANDLE,
    count: *mut u32,
    out: *mut u8,
) -> BOOL {
    let Some(info) = find_pointer_device(device as usize) else {
        return fail(err::ERROR_INVALID_HANDLE);
    };
    if count.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(count as usize, 4, true) {
        return fail(err::ERROR_NOACCESS);
    }
    let cursors: &[PointerDeviceCursorInfo] = if info.kind == POINTER_DEVICE_TYPE_EXTERNAL_PEN {
        &[
            PointerDeviceCursorInfo {
                cursor_id: info.first_cursor,
                cursor_type: POINTER_DEVICE_CURSOR_TYPE_TIP,
            },
            PointerDeviceCursorInfo {
                cursor_id: info.first_cursor.wrapping_add(1),
                cursor_type: POINTER_DEVICE_CURSOR_TYPE_ERASER,
            },
        ]
    } else {
        &[PointerDeviceCursorInfo {
            cursor_id: info.first_cursor,
            cursor_type: POINTER_DEVICE_CURSOR_TYPE_TIP,
        }]
    };
    let needed = cursors.len() as u32;
    if !out.is_null() {
        if count.read_unaligned() < needed {
            count.write_unaligned(needed);
            return fail(err::ERROR_INSUFFICIENT_BUFFER);
        }
        let bytes = std::mem::size_of_val(cursors);
        if !guest::valid(out as usize, bytes, true) {
            return fail(err::ERROR_NOACCESS);
        }
        std::ptr::copy_nonoverlapping(cursors.as_ptr().cast::<u8>(), out, bytes);
    }
    count.write_unaligned(needed);
    TRUE
}

pub unsafe extern "win64" fn NtUserGetPointerCursorId(
    pointer_id: u32,
    cursor_id: *mut u32,
) -> BOOL {
    if cursor_id.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(cursor_id as usize, 4, true) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut pi = std::mem::zeroed::<PointerInfoHeader>();
    if input::GetPointerInfo(pointer_id, (&mut pi as *mut PointerInfoHeader).cast::<u8>()) == FALSE
    {
        return FALSE;
    }
    let id = if pi.kind == PT_MOUSE {
        0
    } else {
        find_pointer_device(pi.source).map_or(0, |d| d.first_cursor)
    };
    cursor_id.write_unaligned(id);
    TRUE
}

pub unsafe extern "win64" fn NtUserGetPointerInputTransform(
    pointer_id: u32,
    history_count: u32,
    out: *mut u8,
) -> BOOL {
    if history_count == 0 || out.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let Some(bytes) = (history_count as usize).checked_mul(INPUT_TRANSFORM_SIZE) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    if !guest::valid(out as usize, bytes, true) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut pi = std::mem::zeroed::<PointerInfoHeader>();
    if input::GetPointerInfo(pointer_id, (&mut pi as *mut PointerInfoHeader).cast::<u8>()) == FALSE
    {
        return FALSE;
    }
    let available = pi.history.max(1);
    if history_count > available {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // Guest windows have no compositor affine input transform; emit identity 4x4 matrices.
    const IDENTITY: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ];
    for i in 0..history_count as usize {
        std::ptr::copy_nonoverlapping(
            IDENTITY.as_ptr().cast::<u8>(),
            out.add(i * INPUT_TRANSFORM_SIZE),
            INPUT_TRANSFORM_SIZE,
        );
    }
    TRUE
}

pub unsafe extern "win64" fn NtUserGetPhysicalDeviceRect(device: HANDLE, out: *mut RECT) -> BOOL {
    if out.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(out as usize, std::mem::size_of::<RECT>(), true) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut dev_rect = RECT::default();
    let mut disp_rect = RECT::default();
    if input::GetPointerDeviceRects(device, &mut dev_rect, &mut disp_rect) == FALSE {
        return FALSE;
    }
    out.write_unaligned(dev_rect);
    TRUE
}

pub unsafe extern "win64" fn NtUserGetPointerDeviceOrientation(
    device: HANDLE,
    out: *mut u32,
) -> BOOL {
    if out.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(out as usize, 4, true) {
        return fail(err::ERROR_NOACCESS);
    }
    let Some(info) = find_pointer_device(device as usize) else {
        return fail(err::ERROR_INVALID_HANDLE);
    };
    out.write_unaligned(info.orientation);
    TRUE
}

/// Win64 signature from phnt/include/ntuser.h.
pub unsafe extern "win64" fn NtUserDiscardPointerFrameMessages(id: u32) -> crate::types::BOOL {
    crate::user32::input::discard_pointer_frame(id)
}

/// Inverse of NtUserHungWindowFromGhostWindow for the same live
/// guest desktop association (phnt/include/ntuser.h).
pub unsafe extern "win64" fn NtUserGhostWindowFromHungWindow(hwnd: crate::types::HWND) -> crate::types::HWND {
    crate::user32::window::ghost_window_from_hung(hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{ws, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::null;

    unsafe fn make_test_window(class_name: &str, style: u32, parent: HWND) -> (Vec<u16>, HWND) {
        let cls = crate::strings::to_wide_z(class_name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            20,
            20,
            160,
            120,
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        (cls, hwnd)
    }

    #[test]
    fn calculate_popup_window_position_alignment_exclusion_and_unaligned() {
        unsafe {
            let mut out = RECT::default();
            let sz = GdiSize { cx: 100, cy: 50 };
            let anchor = POINT { x: 200, y: 150 };

            // Null checks
            assert_eq!(NtUserCalculatePopupWindowPosition(null(), &sz, 0, null(), &mut out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserCalculatePopupWindowPosition(&anchor, null(), 0, null(), &mut out), FALSE);
            assert_eq!(NtUserCalculatePopupWindowPosition(&anchor, &sz, 0, null(), null_mut()), FALSE);

            // Negative size rejected
            let bad_sz = GdiSize { cx: -1, cy: 10 };
            assert_eq!(NtUserCalculatePopupWindowPosition(&anchor, &bad_sz, 0, null(), &mut out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Default left/top alignment
            assert_eq!(NtUserCalculatePopupWindowPosition(&anchor, &sz, TPM_WORKAREA, null(), &mut out), TRUE);
            assert_eq!(out.right - out.left, 100);
            assert_eq!(out.bottom - out.top, 50);

            // Center + bottom alignment with unaligned output buffer
            let mut raw = [0u8; 32];
            let unaligned_out = raw.as_mut_ptr().add(1).cast::<RECT>();
            assert_eq!(
                NtUserCalculatePopupWindowPosition(
                    &anchor,
                    &sz,
                    TPM_CENTERALIGN | TPM_BOTTOMALIGN | TPM_WORKAREA,
                    null(),
                    unaligned_out,
                ),
                TRUE
            );
            let r = unaligned_out.read_unaligned();
            assert_eq!(r.right - r.left, 100);
            assert_eq!(r.bottom - r.top, 50);
            assert_eq!(r.bottom, anchor.y);

            // Exclusion rect pushes popup outside excluded region
            let exclude = RECT { left: 190, top: 140, right: 260, bottom: 180 };
            assert_eq!(
                NtUserCalculatePopupWindowPosition(&anchor, &sz, TPM_WORKAREA, &exclude, &mut out),
                TRUE
            );
            assert!(!rect_intersects(out, exclude));
        }
    }

    #[test]
    fn disable_filter_changes_navigation_and_kernel_enumeration_independently() {
        let _lock = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                window::WINDOW_FILTER_DISABLED.store(self.0, Ordering::Release);
            }
        }
        let _restore = Restore(window::WINDOW_FILTER_DISABLED.swap(false, Ordering::AcqRel));
        std::thread::spawn(|| unsafe {
            let (cls, hwnd) = make_test_window("WindowFilter410", ws::POPUP, null_mut());
            let window = window::get(hwnd as usize).unwrap();
            let listed = |filter| {
                let mut out = [null_mut(); 8];
                let mut n = 0;
                assert_eq!(crate::misc::win32u::NtUserBuildHwndList(
                    0, null_mut(), FALSE, filter, window.tid, 8, out.as_mut_ptr(), &mut n,
                ), 0);
                out[..n as usize].contains(&hwnd)
            };
            for band in [1, 2, 16] {
                window.data().window_band = band;
                assert!(listed(TRUE));
            }
            // Supply the immersive band internally: ordinary desktop clients
            // cannot assign it via SetWindowBand.
            window.data().window_band = 4;
            assert!(!listed(TRUE));
            assert!(listed(FALSE));
            // The test popup may be below another thread's topmost window.
            let order = window::top_level_windows();
            let pos = order.iter().position(|&h| h == hwnd as usize).unwrap();
            let navigate = || if pos == 0 {
                window::GetWindow(hwnd, 0) // GW_HWNDFIRST
            } else {
                window::GetWindow(order[pos - 1] as HWND, 2) // GW_HWNDNEXT
            };
            assert_ne!(navigate(), hwnd);
            let t = crate::teb::current();
            let off = crate::teb::off::WIN32_CLIENT_FLAGS;
            crate::teb::set_field(t, off, 4u64);
            assert_eq!(navigate(), hwnd);
            assert!(!listed(TRUE));
            crate::teb::set_field(t, off, 0u64);
            assert_eq!(NtUserDisableProcessWindowFiltering(), TRUE);
            assert!(listed(TRUE));
            assert_eq!(navigate(), hwnd);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        }).join().unwrap();
    }

    #[test]
    fn uiaccess_zorder_requires_disabled_guest_uac_and_stays_set() {
        let _lock = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        struct Restore(bool, u32);
        impl Drop for Restore {
            fn drop(&mut self) {
                window::UIACCESS_ZORDER.store(self.0, Ordering::Release);
                crate::teb::set_last_error(self.1);
            }
        }
        let _restore = Restore(window::UIACCESS_ZORDER.swap(false, Ordering::AcqRel), crate::teb::last_error());
        let mut page = [0u8; 0x300];
        unsafe {
            crate::teb::set_last_error(0x1234);
            assert_eq!(enable_uiaccess_zorder(std::ptr::null()), TRUE);
            page[0x2f0] = 2;
            assert_eq!(enable_uiaccess_zorder(page.as_ptr()), TRUE);
            assert!(!window::UIACCESS_ZORDER.load(Ordering::Acquire));
            page[0x2f0] = 1;
            assert_eq!(enable_uiaccess_zorder(page.as_ptr()), TRUE);
            assert!(window::UIACCESS_ZORDER.load(Ordering::Acquire));
            page[0x2f0] = 2;
            assert_eq!(enable_uiaccess_zorder(page.as_ptr()), TRUE);
            assert!(window::UIACCESS_ZORDER.load(Ordering::Acquire));
            assert_eq!(crate::teb::last_error(), 0x1234);
        }
    }

    #[test]
    fn window_hierarchy_text_props_band_process_and_composition() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let (cls_p, parent) = make_test_window("NtUserATopTest", ws::POPUP, null_mut());
            assert!(!parent.is_null());
            let (cls_c, child) = make_test_window("NtUserAChildTest", ws::CHILD, parent);
            assert!(!child.is_null());

            // NtUserGetTopLevelWindow
            assert_eq!(NtUserGetTopLevelWindow(parent), parent);
            assert_eq!(NtUserGetTopLevelWindow(child), parent);
            assert!(NtUserGetTopLevelWindow(window::DESKTOP_HWND as HWND).is_null());
            assert!(NtUserGetTopLevelWindow(null_mut()).is_null());
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // NtUserGetWindowProcessHandle (caller closes returned handle)
            let hproc = NtUserGetWindowProcessHandle(parent, 0x1000 /* PROCESS_QUERY_LIMITED_INFORMATION */);
            assert!(!hproc.is_null());
            assert_eq!(
                crate::kernel32::process::GetProcessId(hproc),
                crate::kernel32::process::GetCurrentProcessId()
            );
            assert_eq!(crate::kernel32::threads::CloseHandle(hproc), TRUE);
            assert!(NtUserGetWindowProcessHandle(null_mut(), 0x1000).is_null());

            // NtUserGetWindowBand (unaligned output + desktop + invalid)
            let mut raw_band = [0u8; 8];
            let u_band = raw_band.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(NtUserGetWindowBand(parent, u_band), TRUE);
            assert_eq!(u_band.read_unaligned(), ZBID_DESKTOP);
            assert_eq!(NtUserGetWindowBand(window::DESKTOP_HWND as HWND, u_band), TRUE);
            assert_eq!(NtUserGetWindowBand(null_mut(), u_band), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // NtUserGetWindowMinimizeRect
            let mut min_rc = RECT::default();
            assert_eq!(NtUserGetWindowMinimizeRect(parent, &mut min_rc), TRUE);
            assert!(min_rc.right > min_rc.left && min_rc.bottom > min_rc.top);
            assert_eq!(NtUserGetWindowMinimizeRect(null_mut(), &mut min_rc), FALSE);

            // NtUserDefSetText (Unicode, ANSI, and NULL clear)
            let wide_title = crate::strings::to_wide_z("HelloWin32u");
            let ls_w = LargeString {
                length: ((wide_title.len() - 1) * 2) as u32,
                max_and_ansi: (wide_title.len() * 2) as u32,
                buffer: wide_title.as_ptr().cast::<u8>(),
            };
            assert_eq!(NtUserDefSetText(parent, &ls_w), TRUE);
            assert_eq!(window::internal_text(parent as usize).unwrap(), &wide_title[..wide_title.len() - 1]);

            let ansi_title = b"AnsiText";
            let ls_a = LargeString {
                length: ansi_title.len() as u32,
                max_and_ansi: (ansi_title.len() as u32) | 0x8000_0000,
                buffer: ansi_title.as_ptr(),
            };
            assert_eq!(NtUserDefSetText(parent, &ls_a), TRUE);
            assert_eq!(
                window::internal_text(parent as usize).unwrap(),
                crate::strings::to_wide("AnsiText")
            );
            assert_eq!(NtUserDefSetText(parent, null()), TRUE);
            assert!(window::internal_text(parent as usize).unwrap().is_empty());

            // NtUserGetProp2 (round-trip with SetPropW)
            let prop_name = crate::strings::to_wide_z("NtUserAProp");
            assert_eq!(window::SetPropW(parent, prop_name.as_ptr(), 0x1234), TRUE);
            let us = UnicodeString {
                length: ((prop_name.len() - 1) * 2) as u16,
                maximum_length: (prop_name.len() * 2) as u16,
                _pad: 0,
                buffer: prop_name.as_ptr().cast_mut(),
            };
            assert_eq!(NtUserGetProp2(parent, &us) as usize, 0x1234);
            assert_eq!(window::RemovePropW(parent, prop_name.as_ptr()), 0x1234);
            assert!(NtUserGetProp2(parent, &us).is_null());

            // NtUserGetClassIcoCur
            assert_ne!(NtUserGetClassIcoCur(parent, (-12i32) as u32), 0);
            assert_eq!(NtUserGetClassIcoCur(parent, 0), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_INDEX);

            // NtUserGetWindowCompositionAttribute round-trip with SetWindowCompositionAttribute
            let mut dark_in = 1u32;
            let set_attr = CompositionAttribute {
                selector: 26,
                _pad0: 0,
                data: (&mut dark_in as *mut u32).cast::<u8>(),
                bytes: 4,
                _pad1: 0,
            };
            assert_eq!(
                window::SetWindowCompositionAttribute(parent, (&set_attr as *const CompositionAttribute).cast::<u8>()),
                TRUE
            );
            let mut dark_out = 0u32;
            let mut get_attr = CompositionAttribute {
                selector: 26,
                _pad0: 0,
                data: (&mut dark_out as *mut u32).cast::<u8>(),
                bytes: 4,
                _pad1: 0,
            };
            assert_eq!(
                NtUserGetWindowCompositionAttribute(parent, (&mut get_attr as *mut CompositionAttribute).cast::<u8>()),
                TRUE
            );
            assert_eq!(dark_out, 1);

            let mut unsupported = CompositionAttribute {
                selector: 19,
                _pad0: 0,
                data: (&mut dark_out as *mut u32).cast::<u8>(),
                bytes: 4,
                _pad1: 0,
            };
            assert_eq!(
                NtUserGetWindowCompositionAttribute(parent, (&mut unsupported as *mut CompositionAttribute).cast::<u8>()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            let _ = window::DestroyWindow(child);
            let _ = window::DestroyWindow(parent);
            let _ = class::UnregisterClassW(cls_c.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_p.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn control_color_fill_window_menu_index_and_empty_cursor() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let (cls, hwnd) = make_test_window("NtUserAFillTest", ws::POPUP, null_mut());
            assert!(!hwnd.is_null());

            let dc = gdi32::CreateCompatibleDC(0);
            let bmp = gdi32::CreateCompatibleBitmap(dc, 32, 32);
            let old = gdi32::SelectObject(dc, bmp);

            // NtUserGetControlColor / NtUserGetControlBrush
            let hbr = NtUserGetControlColor(null_mut(), hwnd, dc, 0x0133 /* WM_CTLCOLOREDIT */);
            assert_ne!(hbr, 0);
            assert_eq!(gdi32::GetObjectType(hbr), OBJ_BRUSH);
            assert_ne!(NtUserGetControlBrush(hwnd, dc, 0x0138 /* WM_CTLCOLORSTATIC */), 0);
            assert_eq!(NtUserGetControlBrush(hwnd, dc, 0x0001), 0);

            // NtUserFillWindow paints DC pixels using a solid brush
            let solid = gdi32::CreateSolidBrush(0x0011_2233);
            assert_eq!(NtUserFillWindow(null_mut(), hwnd, dc, solid), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 4, 4), 0x0011_2233);
            assert_eq!(NtUserFillWindow(null_mut(), null_mut(), dc, solid), FALSE);

            gdi32::DeleteObject(solid);
            gdi32::SelectObject(dc, old);
            gdi32::DeleteObject(bmp);
            gdi32::DeleteDC(dc);

            // NtUserGetMenuIndex
            let root = u32_misc::CreateMenu();
            let sub0 = u32_misc::CreatePopupMenu();
            let sub1 = u32_misc::CreatePopupMenu();
            let label = crate::strings::to_wide_z("Sub");
            assert_eq!(u32_misc::AppendMenuW(root, 0x0010 /* MF_POPUP */, sub0, label.as_ptr()), TRUE);
            assert_eq!(u32_misc::AppendMenuW(root, 0x0010 /* MF_POPUP */, sub1, label.as_ptr()), TRUE);
            assert_eq!(NtUserGetMenuIndex(root, sub0), 0);
            assert_eq!(NtUserGetMenuIndex(root, sub1), 1);
            assert_eq!(NtUserGetMenuIndex(root, root), u32::MAX);
            crate::teb::set_last_error(0);
            assert_eq!(NtUserGetMenuIndex(0, sub0), u32::MAX);
            assert_eq!(crate::teb::last_error(), 1401 /* ERROR_INVALID_MENU_HANDLE */);
            u32_misc::DestroyMenu(root);

            // NtUserCreateEmptyCursorObject + DestroyCursor
            let cur = NtUserCreateEmptyCursorObject(0);
            assert_ne!(cur, 0);
            assert_eq!(cursor::DestroyCursor(cur), TRUE);
            assert_eq!(cursor::DestroyCursor(cur), FALSE);

            let _ = window::DestroyWindow(hwnd);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn clipboard_mem_handles_dpi_rotation_rects_desktop_and_pointer_devices() {
        let _g = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // NtUserConvertMemHandle + NtUserCreateLocalMemHandle backed by live HGLOBALs
            // interoperable with USER32 clipboard ownership & cleanup.
            let payload = b"clipboard-ntuser-a";
            let h = NtUserConvertMemHandle(payload.as_ptr(), payload.len() as u32);
            assert!(!h.is_null());

            let mut needed = 0u32;
            crate::teb::set_last_error(0x4321);
            assert_eq!(
                NtUserCreateLocalMemHandle(h, null_mut(), 0, &mut needed),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(needed as usize, payload.len());
            assert_eq!(crate::teb::last_error(), 0x4321);

            let mut short = [0u8; 4];
            assert_eq!(
                NtUserCreateLocalMemHandle(h, short.as_mut_ptr(), 4, &mut needed),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(&short, &payload[..4]);

            let mut full = [0u8; 32];
            assert_eq!(
                NtUserCreateLocalMemHandle(h, full.as_mut_ptr(), 32, &mut needed),
                STATUS_SUCCESS
            );
            assert_eq!(&full[..payload.len()], payload);

            // Place handle on a private registered clipboard format and verify ownership transfer.
            let fmt = u32_misc::RegisterClipboardFormatA(b"PortNtUserAMemTest\0".as_ptr().cast());
            assert!(fmt >= 0xc000);
            assert_eq!(u32_misc::OpenClipboard(null_mut()), TRUE);
            assert_eq!(u32_misc::SetClipboardData(fmt, h as usize), h as usize);
            let fetched = u32_misc::GetClipboardData(fmt) as HANDLE;
            assert_eq!(fetched, h);
            full.fill(0);
            assert_eq!(
                NtUserCreateLocalMemHandle(fetched, full.as_mut_ptr(), 32, &mut needed),
                STATUS_SUCCESS
            );
            assert_eq!(&full[..payload.len()], payload);
            // Delayed replacement retires the clipboard-owned HGLOBAL via GlobalFree.
            assert_eq!(u32_misc::SetClipboardData(fmt, 0), 0);
            assert_eq!(
                NtUserCreateLocalMemHandle(h, full.as_mut_ptr(), 32, null_mut()),
                STATUS_INVALID_HANDLE
            );

            // Real HGLOBAL placed on clipboard directly is readable by NtUserCreateLocalMemHandle.
            let direct = b"direct-hglobal-clip";
            let h_direct = u32_misc::alloc_clipboard_bytes(direct) as HANDLE;
            assert!(!h_direct.is_null());
            assert_eq!(u32_misc::SetClipboardData(fmt, h_direct as usize), h_direct as usize);
            let got_direct = u32_misc::GetClipboardData(fmt) as HANDLE;
            assert_eq!(got_direct, h_direct);
            full.fill(0);
            assert_eq!(
                NtUserCreateLocalMemHandle(got_direct, full.as_mut_ptr(), 32, &mut needed),
                STATUS_SUCCESS
            );
            assert_eq!(needed as usize, direct.len());
            assert_eq!(&full[..direct.len()], direct);
            assert_eq!(u32_misc::SetClipboardData(fmt, 0), 0);
            assert_eq!(u32_misc::CloseClipboard(), TRUE);
            assert_eq!(
                NtUserCreateLocalMemHandle(h_direct, full.as_mut_ptr(), 32, null_mut()),
                STATUS_INVALID_HANDLE
            );

            // Zero-length handle round-trips and frees cleanly via GlobalFree.
            let h_zero = NtUserConvertMemHandle(null(), 0);
            assert!(!h_zero.is_null());
            needed = 99;
            assert_eq!(NtUserCreateLocalMemHandle(h_zero, null_mut(), 0, &mut needed), STATUS_SUCCESS);
            assert_eq!(needed, 0);
            assert!(GlobalFree(h_zero).is_null());
            assert_eq!(
                NtUserCreateLocalMemHandle(h_zero, null_mut(), 0, null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtUserCreateLocalMemHandle(0xdeadusize as HANDLE, full.as_mut_ptr(), 32, null_mut()),
                STATUS_INVALID_HANDLE
            );

            // DPI, rotation, system content rects, input desktop, CIMSSM, unpredicted pos
            assert!(NtUserGetDpiForCurrentProcess() >= 96);

            let pid = crate::kernel32::process::GetCurrentProcessId();
            let mut pref = 0x55u32;
            let mut rotated = TRUE;
            assert_eq!(u32_misc::SetDisplayAutoRotationPreferences(1), TRUE);
            assert_eq!(
                NtUserGetDisplayAutoRotationPreferencesByProcessId(pid, &mut pref, &mut rotated),
                TRUE
            );
            assert_eq!(pref, 1);
            assert_eq!(rotated, FALSE);
            assert_eq!(
                NtUserGetDisplayAutoRotationPreferencesByProcessId(0, &mut pref, &mut rotated),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtUserGetDisplayAutoRotationPreferencesByProcessId(
                    pid.wrapping_add(1),
                    &mut pref,
                    &mut rotated
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

            let _reset_rects = ContentRectsResetGuard;
            *SYSTEM_CONTENT_RECTS.write().unwrap_or_else(|e| e.into_inner()) =
                ContentRectsState::new();
            let mut rc_count = 99u32;
            assert_eq!(NtUserGetSystemContentRects(&mut rc_count, null_mut()), TRUE);
            assert_eq!(rc_count, 0);
            let sample = [
                RECT::new(0, 0, 1280, 720),
                RECT::new(1280, 0, 2560, 720),
            ];
            assert_eq!(NtUserSetSystemContentRects(2, sample.as_ptr()), TRUE);
            assert_eq!(NtUserGetSystemContentRects(&mut rc_count, null_mut()), TRUE);
            assert_eq!(rc_count, 2);
            let mut rects = [RECT::default(); 4];
            let mut zero_cap = 0u32;
            assert_eq!(NtUserGetSystemContentRects(&mut zero_cap, rects.as_mut_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(zero_cap, 2);
            assert_eq!(NtUserGetSystemContentRects(&mut zero_cap, rects.as_mut_ptr()), TRUE);
            assert_eq!(zero_cap, 2);
            assert_eq!(&rects[..2], &sample);

            assert_ne!(NtUserGetInputDesktop(), 0);
            let _ = NtUserGetUnpredictedMessagePos();
            let mut src = [0u32; 2];
            assert_eq!(NtUserGetCIMSSM(src.as_mut_ptr()), TRUE);

            // Pointer device queries over a real synthetic touch device
            let dev = input::CreateSyntheticPointerDevice(2 /* PT_TOUCH */, 2, 1) as HANDLE;
            if !dev.is_null() {
                let mut info = std::mem::zeroed::<PointerDeviceInfo>();
                assert_eq!(
                    NtUserGetPointerDevice(dev, (&mut info as *mut PointerDeviceInfo).cast::<u8>()),
                    TRUE
                );
                assert_eq!(info.handle, dev as usize);

                let mut cur_n = 0u32;
                assert_eq!(NtUserGetPointerDeviceCursors(dev, &mut cur_n, null_mut()), TRUE);
                assert_eq!(cur_n, 1);
                let mut cur_info = PointerDeviceCursorInfo { cursor_id: 0, cursor_type: 0 };
                assert_eq!(
                    NtUserGetPointerDeviceCursors(
                        dev,
                        &mut cur_n,
                        (&mut cur_info as *mut PointerDeviceCursorInfo).cast::<u8>(),
                    ),
                    TRUE
                );
                assert_eq!(cur_info.cursor_type, POINTER_DEVICE_CURSOR_TYPE_TIP);

                let mut dev_rc = RECT::default();
                assert_eq!(NtUserGetPhysicalDeviceRect(dev, &mut dev_rc), TRUE);
                assert!(dev_rc.right > dev_rc.left && dev_rc.bottom > dev_rc.top);

                let mut orient = 99u32;
                assert_eq!(NtUserGetPointerDeviceOrientation(dev, &mut orient), TRUE);
                assert_eq!(orient, 0);

                input::DestroySyntheticPointerDevice(dev as usize);
            }
            let mut bad_cur = 0u32;
            assert_eq!(NtUserGetPointerCursorId(9999, &mut bad_cur), FALSE);
            let mut xform = [0u8; INPUT_TRANSFORM_SIZE];
            assert_eq!(NtUserGetPointerInputTransform(9999, 1, xform.as_mut_ptr()), FALSE);
            assert_eq!(NtUserGetGestureExtArgs(0, 0, null_mut()), FALSE);
        }
    }

    struct ContentRectsResetGuard;
    impl Drop for ContentRectsResetGuard {
        fn drop(&mut self) {
            *SYSTEM_CONTENT_RECTS
                .write()
                .unwrap_or_else(|e| e.into_inner()) = ContentRectsState::new();
        }
    }

    #[test]
    fn system_content_rects_abi_lookup_alignment_probes_and_preservation() {
        use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};

        let set_fn: unsafe extern "win64" fn(u32, *const RECT) -> BOOL =
            NtUserSetSystemContentRects;
        let get_fn: unsafe extern "win64" fn(*mut u32, *mut RECT) -> BOOL =
            NtUserGetSystemContentRects;
        let _ = (set_fn, get_fn);

        const MEM_COMMIT_RESERVE: u32 = 0x3000;
        const MEM_RELEASE: u32 = 0x8000;
        const PAGE_NOACCESS: u32 = 0x01;
        const PAGE_READONLY: u32 = 0x02;
        const PAGE_READWRITE: u32 = 0x04;
        const PAGE_STRIDE: usize = 0x4000;

        struct RegionGuard(*mut std::ffi::c_void);
        impl Drop for RegionGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        let _ = VirtualFree(self.0, 0, MEM_RELEASE);
                    }
                }
            }
        }

        let _g = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ContentRectsResetGuard;
        *SYSTEM_CONTENT_RECTS
            .write()
            .unwrap_or_else(|e| e.into_inner()) = ContentRectsState::new();

        unsafe {
            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 3,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let _region_guard = RegionGuard(region.cast());
            let page1 = region.add(PAGE_STRIDE);
            let page2 = region.add(PAGE_STRIDE * 2);

            // Seed page2 with a valid u32 count (4) and 1 RECT before marking PAGE_READONLY.
            let ro_rect = RECT::new(-100, -50, 300, 400);
            page2.cast::<u32>().write_unaligned(4);
            page2.add(16).cast::<RECT>().write_unaligned(ro_rect);

            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(page1.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                0
            );
            assert_ne!(
                VirtualProtect(page2.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );

            let canary = RECT::new(0x1111, 0x2222, 0x3333, 0x4444);

            // 1. Initial empty CContentRects state (count == 0, LastError preserved).
            crate::teb::set_last_error(0x1234);
            let mut cnt = 77u32;
            assert_eq!(NtUserGetSystemContentRects(&mut cnt, null_mut()), TRUE);
            assert_eq!(cnt, 0);
            assert_eq!(crate::teb::last_error(), 0x1234);

            // cap == 0 with non-null rects (even unaligned or read-only): ProbeForWrite(rects, 0, 4)
            // is a no-op, so empty store succeeds without touching rects.
            let mut zero_cap = 0u32;
            assert_eq!(
                NtUserGetSystemContentRects(&mut zero_cap, page2.add(17).cast::<RECT>()),
                TRUE
            );
            assert_eq!(zero_cap, 0);
            assert_eq!(crate::teb::last_error(), 0x1234);

            // cap > 0 on empty store still runs ProbeForWrite before CContentRects::Get:
            // misaligned rects fails with ERROR_INVALID_PARAMETER and leaves *count unchanged.
            let mut raw_buf_words = [0u64; 10];
            let raw_buf = raw_buf_words.as_mut_ptr().cast::<u8>();
            let mut cap_two = 2u32;
            assert_eq!(
                NtUserGetSystemContentRects(&mut cap_two, raw_buf.add(1).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(cap_two, 2);

            // cap > 0 with valid aligned rects on empty store succeeds, sets *count = 0, leaves buffer untouched.
            crate::teb::set_last_error(0x2345);
            let mut out = [canary; 4];
            let mut cap = 4u32;
            assert_eq!(NtUserGetSystemContentRects(&mut cap, out.as_mut_ptr()), TRUE);
            assert_eq!(cap, 0);
            assert_eq!(out, [canary; 4]);
            assert_eq!(crate::teb::last_error(), 0x2345);

            // 2. Exact round-trip for 4 rects (including negative, zero, inverted) and shrinking to 2.
            let four = [
                RECT::new(-1920, 0, 0, 1080),
                RECT::new(0, 0, 0, 0),
                RECT::new(500, 400, 100, 50),
                RECT::new(10, 20, 3840, 2160),
            ];
            crate::teb::set_last_error(0x3456);
            assert_eq!(NtUserSetSystemContentRects(4, four.as_ptr()), TRUE);
            assert_eq!(crate::teb::last_error(), 0x3456);

            cap = 4;
            out = [canary; 4];
            assert_eq!(NtUserGetSystemContentRects(&mut cap, out.as_mut_ptr()), TRUE);
            assert_eq!(cap, 4);
            assert_eq!(out, four);
            assert_eq!(crate::teb::last_error(), 0x3456);

            // Shrink to 2 rects via 4-byte aligned (non-8-byte aligned, +4) buffer.
            let two = [
                RECT::new(10, 20, 640, 480),
                RECT::new(640, 20, 1280, 480),
            ];
            let aligned4_in = raw_buf.add(4);
            assert_eq!((aligned4_in as usize) & 7, 4);
            std::ptr::copy_nonoverlapping(two.as_ptr().cast::<u8>(), aligned4_in, 32);
            assert_eq!(NtUserSetSystemContentRects(2, aligned4_in.cast()), TRUE);

            // Read back with unaligned count pointer (+1) and 4-byte aligned rects (+4), cap = 4.
            let mut unaligned_cnt_words = [0u64; 2];
            let unaligned_cnt_base = unaligned_cnt_words.as_mut_ptr().cast::<u8>();
            let unaligned_cnt = unaligned_cnt_base.add(1).cast::<u32>();
            unaligned_cnt.write_unaligned(4);
            let mut aligned4_out_words = [0u64; 10];
            let aligned4_out = aligned4_out_words.as_mut_ptr().cast::<u8>().add(4).cast::<RECT>();
            assert_eq!((aligned4_out as usize) & 7, 4);
            for i in 0..4 {
                aligned4_out.add(i).write_unaligned(canary);
            }
            crate::teb::set_last_error(0x4567);
            assert_eq!(NtUserGetSystemContentRects(unaligned_cnt, aligned4_out), TRUE);
            assert_eq!(unaligned_cnt.read_unaligned(), 2);
            assert_eq!(aligned4_out.add(0).read_unaligned(), two[0]);
            assert_eq!(aligned4_out.add(1).read_unaligned(), two[1]);
            assert_eq!(aligned4_out.add(2).read_unaligned(), canary);
            assert_eq!(aligned4_out.add(3).read_unaligned(), canary);
            assert_eq!(crate::teb::last_error(), 0x4567);

            // Query count-only with unaligned count pointer (+3).
            let unaligned_cnt3 = unaligned_cnt_base.add(3).cast::<u32>();
            unaligned_cnt3.write_unaligned(0);
            assert_eq!(NtUserGetSystemContentRects(unaligned_cnt3, null_mut()), TRUE);
            assert_eq!(unaligned_cnt3.read_unaligned(), 2);

            // 3. Failed Set updates preserve existing stored rects (`two`).
            let bogus = [RECT::new(9, 9, 9, 9); 5];
            // count == 0
            assert_eq!(NtUserSetSystemContentRects(0, bogus.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            // count > 4
            assert_eq!(NtUserSetSystemContentRects(5, bogus.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserSetSystemContentRects(u32::MAX, bogus.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            // null rects
            assert_eq!(NtUserSetSystemContentRects(1, null()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            // misaligned rects (+1, +2, +3)
            for off in 1usize..=3 {
                assert_eq!(
                    NtUserSetSystemContentRects(1, raw_buf.add(off).cast()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            // PAGE_NOACCESS and straddling into PAGE_NOACCESS
            assert_eq!(NtUserSetSystemContentRects(1, page1.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let exact_two = page1.sub(32);
            std::ptr::copy_nonoverlapping(bogus.as_ptr().cast::<u8>(), exact_two, 32);
            assert_eq!(NtUserSetSystemContentRects(3, exact_two.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Verify `two` is completely intact after all failed Set calls.
            cap = 4;
            out = [canary; 4];
            assert_eq!(NtUserGetSystemContentRects(&mut cap, out.as_mut_ptr()), TRUE);
            assert_eq!(cap, 2);
            assert_eq!(&out[..2], &two);

            // 4. Get error paths, ProbeForWrite ordering, and SEH ERROR_INVALID_PARAMETER mapping.
            assert_eq!(NtUserGetSystemContentRects(null_mut(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserGetSystemContentRects(null_mut(), out.as_mut_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Read-only / no-access count pointer in query-count mode (rects == NULL).
            assert_eq!(NtUserGetSystemContentRects(page2.cast(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserGetSystemContentRects(page1.cast(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // cap = 1 (< stored 2) with misaligned or read-only rects: ProbeForWrite faults BEFORE
            // CContentRects::Get -> ERROR_INVALID_PARAMETER (not INSUFFICIENT_BUFFER), *count untouched.
            for off in 1usize..=3 {
                let mut c = 1u32;
                assert_eq!(
                    NtUserGetSystemContentRects(&mut c, raw_buf.add(off).cast()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(c, 1);
            }
            let mut c = 1u32;
            assert_eq!(NtUserGetSystemContentRects(&mut c, page2.add(16).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(c, 1);

            // cap = 0 (< stored 2) with misaligned/read-only rects: ProbeForWrite(rects, 0, 4) is a no-op
            // -> writes *count = 2 and fails with ERROR_INSUFFICIENT_BUFFER.
            c = 0;
            assert_eq!(NtUserGetSystemContentRects(&mut c, page2.add(17).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(c, 2);

            // cap = 1 (< stored 2) with valid writable rects: writes *count = 2, ERROR_INSUFFICIENT_BUFFER,
            // leaves rects untouched.
            c = 1;
            out = [canary; 4];
            assert_eq!(NtUserGetSystemContentRects(&mut c, out.as_mut_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(c, 2);
            assert_eq!(out, [canary; 4]);

            // Full-capacity ProbeForWrite: cap = 4 (> stored 2) straddling into PAGE_NOACCESS fails
            // with ERROR_INVALID_PARAMETER and leaves *count unchanged and exact_two untouched.
            std::ptr::copy_nonoverlapping([canary; 2].as_ptr().cast::<u8>(), exact_two, 32);
            c = 4;
            assert_eq!(NtUserGetSystemContentRects(&mut c, exact_two.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(c, 4);
            assert_eq!(exact_two.cast::<RECT>().read_unaligned(), canary);
            assert_eq!(exact_two.add(16).cast::<RECT>().read_unaligned(), canary);

            // Huge cap (u32::MAX): fails ProbeForWrite with ERROR_INVALID_PARAMETER, *count unchanged.
            c = u32::MAX;
            assert_eq!(NtUserGetSystemContentRects(&mut c, out.as_mut_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(c, u32::MAX);

            // Read-only count pointer with non-null valid rects: scope 2 write to *count fails
            // with ERROR_INVALID_PARAMETER and leaves rects untouched.
            out = [canary; 4];
            assert_eq!(NtUserGetSystemContentRects(page2.cast(), out.as_mut_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(out, [canary; 4]);

            // Set from PAGE_READONLY readable buffer succeeds and updates stored rects.
            assert_eq!(NtUserSetSystemContentRects(1, page2.add(16).cast()), TRUE);
            cap = 4;
            out = [canary; 4];
            assert_eq!(NtUserGetSystemContentRects(&mut cap, out.as_mut_ptr()), TRUE);
            assert_eq!(cap, 1);
            assert_eq!(out[0], ro_rect);
            assert_eq!(out[1], canary);
        }
    }

    #[test]
    fn system_content_rects_capability_check_enforced_and_preserves_state() {
        use crate::advapi32::{
            CreateRestrictedToken, DuplicateTokenEx, ImpersonateAnonymousToken, ImpersonateSelf,
            OpenProcessToken, RevertToSelf, SetThreadToken,
        };
        use crate::handles::{CURRENT_PROCESS, CURRENT_THREAD};
        use crate::ntdll::NtClose;

        const TOKEN_ALL_ACCESS: u32 = 0x000F_01FF;
        const TOKEN_IMPERSONATION: u32 = 2;
        const SECURITY_IMPERSONATION: u32 = 2;
        // S-1-5-4 (NT AUTHORITY\INTERACTIVE)
        const SID_INTERACTIVE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 4, 0, 0, 0];

        struct OwnedHandle(HANDLE);
        impl Drop for OwnedHandle {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        NtClose(self.0);
                    }
                }
            }
        }

        struct RevertGuard;
        impl Drop for RevertGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = RevertToSelf();
                }
            }
        }

        let _g = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ContentRectsResetGuard;
        *SYSTEM_CONTENT_RECTS
            .write()
            .unwrap_or_else(|e| e.into_inner()) = ContentRectsState::new();

        unsafe {
            let initial = [
                RECT::new(0, 40, 1920, 1040),
                RECT::new(1920, 40, 3840, 1040),
            ];
            let replacement = [RECT::new(1, 2, 3, 4)];
            assert_eq!(NtUserSetSystemContentRects(2, initial.as_ptr()), TRUE);

            // Build restricted impersonation token disabling S-1-5-4 (Interactive),
            // which denies CapabilityCheck(NULL, L"windowManagementSystem", &has).
            let mut primary_raw: HANDLE = null_mut();
            assert_ne!(
                OpenProcessToken(CURRENT_PROCESS, TOKEN_ALL_ACCESS, &mut primary_raw),
                0
            );
            let primary = OwnedHandle(primary_raw);
            let mut disable_entry = [0usize; 2];
            disable_entry[0] = SID_INTERACTIVE.as_ptr() as usize;
            let mut restricted_raw: HANDLE = null_mut();
            assert_ne!(
                CreateRestrictedToken(
                    primary.0,
                    0,
                    1,
                    disable_entry.as_ptr().cast::<u8>(),
                    0,
                    null(),
                    0,
                    null(),
                    &mut restricted_raw,
                ),
                0
            );
            let restricted = OwnedHandle(restricted_raw);
            let mut imp_raw: HANDLE = null_mut();
            assert_ne!(
                DuplicateTokenEx(
                    restricted.0,
                    TOKEN_ALL_ACCESS,
                    null_mut(),
                    SECURITY_IMPERSONATION,
                    TOKEN_IMPERSONATION,
                    &mut imp_raw,
                ),
                0
            );
            let imp = OwnedHandle(imp_raw);

            // 1. Restricted token denies Set with ERROR_ACCESS_DENIED before param checks;
            //    Get still succeeds and returns the preserved rects.
            {
                let _revert = RevertGuard;
                assert_ne!(SetThreadToken(null(), imp.0), 0);

                assert_eq!(NtUserSetSystemContentRects(1, replacement.as_ptr()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

                // Capability check precedes count == 0 / count > 4 / null rects validation.
                assert_eq!(NtUserSetSystemContentRects(0, null()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
                assert_eq!(NtUserSetSystemContentRects(5, replacement.as_ptr()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

                let mut out = [RECT::default(); 4];
                let mut cap = 4u32;
                assert_eq!(NtUserGetSystemContentRects(&mut cap, out.as_mut_ptr()), TRUE);
                assert_eq!(cap, 2);
                assert_eq!(&out[..2], &initial);
            }

            // 2. Anonymous thread impersonation denies Set and preserves stored rects.
            {
                let _revert = RevertGuard;
                assert_ne!(ImpersonateAnonymousToken(CURRENT_THREAD), 0);
                assert_eq!(NtUserSetSystemContentRects(1, replacement.as_ptr()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            }

            // 3. SecurityIdentification thread impersonation denies Set and preserves stored rects.
            {
                let _revert = RevertGuard;
                assert_ne!(ImpersonateSelf(1), 0);
                assert_eq!(NtUserSetSystemContentRects(1, replacement.as_ptr()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            }

            // Verify state remained preserved across all denied updates.
            let mut out = [RECT::default(); 4];
            let mut cap = 4u32;
            assert_eq!(NtUserGetSystemContentRects(&mut cap, out.as_mut_ptr()), TRUE);
            assert_eq!(cap, 2);
            assert_eq!(&out[..2], &initial);

            // After reverting to self, Set succeeds again.
            assert_eq!(NtUserSetSystemContentRects(1, replacement.as_ptr()), TRUE);
            cap = 4;
            assert_eq!(NtUserGetSystemContentRects(&mut cap, out.as_mut_ptr()), TRUE);
            assert_eq!(cap, 1);
            assert_eq!(out[0], replacement[0]);
        }
    }
}
