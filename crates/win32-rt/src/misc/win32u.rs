//! win32u.dll: Win32k user32 / gdi32 syscall layer (`NtUser*` and `NtGdi*`),
//! forwarding to `crate::user32` and `crate::misc::gdi32`.
//!
//! Ported from Wine 11.23 dlls/win32u/ (LGPL-2.1-or-later).

use crate::misc::gdi32::{self, GdiRect, POINT as GdiPoint, SIZE as GdiSize, TEXTMETRICW, XFORM};
use crate::types::*;
use crate::user32::{
    class,
    cursor::{self, CURSORINFO, ICONINFO},
    input::{self, GUITHREADINFO, RAWINPUTDEVICE, RAWINPUTDEVICELIST},
    message,
    misc as u32_misc,
    monitor,
    window::{self, PAINTSTRUCT, WINDOWINFO, WINDOWPLACEMENT},
    LPARAM, LRESULT, MSG, POINT, RECT, WPARAM,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "NtGdiBitBlt", ptr: crate::Ptr(crate::bridge_entry!(NtGdiBitBlt)) },
    crate::Export { name: "NtGdiTransparentBlt", ptr: crate::Ptr(crate::bridge_entry!(NtGdiTransparentBlt)) },
    crate::Export { name: "NtGdiStretchBlt", ptr: crate::Ptr(crate::bridge_entry!(NtGdiStretchBlt)) },
    crate::Export { name: "NtGdiAlphaBlend", ptr: crate::Ptr(crate::bridge_entry!(NtGdiAlphaBlend)) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (2521, "GetProcessUIContextInformation"),
];

// Win32 / NtUser PROCESS_UICONTEXT & PROCESS_UI_FLAGS (ext-ms-win-ntuser-uicontext-ext-l1-1-0 #2521)
pub const PROCESS_UICONTEXT_DESKTOP: u32 = 0;
pub const PROCESS_UICONTEXT_IMMERSIVE: u32 = 1;
pub const PROCESS_UICONTEXT_IMMERSIVE_BROKER: u32 = 2;
pub const PROCESS_UICONTEXT_IMMERSIVE_BROWSER: u32 = 3;

pub const PROCESS_UIF_NONE: u32 = 0;
pub const PROCESS_UIF_AUTHORING_MODE: u32 = 1;
pub const PROCESS_UIF_RESTRICTIONS_DISABLED: u32 = 2;

/// Win32/NtUser `PROCESS_UICONTEXT_INFORMATION` (8 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessUiContextInformation {
    pub process_ui_context: u32,
    pub flags: u32,
}
const _: () = assert!(std::mem::size_of::<ProcessUiContextInformation>() == 8);

// ---------------------------------------------------------------------------
// Wine 11.23 NtUserCall* dispatch codes (include/ntuser.h)
// ---------------------------------------------------------------------------

const NTUSER_CALL_NO_PARAM_GET_DESKTOP_WINDOW: u32 = 0;
const NTUSER_CALL_NO_PARAM_GET_DIALOG_BASE_UNITS: u32 = 1;
const NTUSER_CALL_NO_PARAM_GET_LAST_INPUT_TIME: u32 = 2;
const NTUSER_CALL_NO_PARAM_GET_PROGMAN_WINDOW: u32 = 3;
const NTUSER_CALL_NO_PARAM_GET_SHELL_WINDOW: u32 = 4;
const NTUSER_CALL_NO_PARAM_GET_TASKMAN_WINDOW: u32 = 5;
const NTUSER_CALL_NO_PARAM_DISPLAY_MODE_CHANGED: u32 = 6;

const NTUSER_CALL_ONE_PARAM_CREATE_CURSOR_ICON: u32 = 0;
const NTUSER_CALL_ONE_PARAM_ENABLE_DC: u32 = 1;
const NTUSER_CALL_ONE_PARAM_GET_MENU_ITEM_COUNT: u32 = 4;
const NTUSER_CALL_ONE_PARAM_GET_PRIMARY_MONITOR_RECT: u32 = 5;
const NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR: u32 = 6;
const NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR_BRUSH: u32 = 7;
const NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR_PEN: u32 = 8;
const NTUSER_CALL_ONE_PARAM_GET_SYSTEM_METRICS: u32 = 9;
const NTUSER_CALL_ONE_PARAM_GET_VIRTUAL_SCREEN_RECT: u32 = 10;
const NTUSER_CALL_ONE_PARAM_SET_THREAD_DPI_AWARENESS_CONTEXT: u32 = 12;
const NTUSER_CALL_ONE_PARAM_GET_ASYNC_KEYBOARD_STATE: u32 = 14;

const NTUSER_CALL_TWO_PARAM_GET_MENU_INFO: u32 = 1;
const NTUSER_CALL_TWO_PARAM_GET_MONITOR_INFO: u32 = 2;
const NTUSER_CALL_TWO_PARAM_GET_SYSTEM_METRICS_FOR_DPI: u32 = 3;
const NTUSER_CALL_TWO_PARAM_MONITOR_FROM_RECT: u32 = 4;
const NTUSER_CALL_TWO_PARAM_ADJUST_WINDOW_RECT: u32 = 7;
const NTUSER_CALL_TWO_PARAM_GET_VIRTUAL_SCREEN_RECT: u32 = 8;

const NTUSER_CALL_HWND_GET_DPI_FOR_WINDOW: u32 = 2;
const NTUSER_CALL_HWND_GET_LAST_ACTIVE_POPUP: u32 = 3;
const NTUSER_CALL_HWND_GET_PARENT: u32 = 5;
const NTUSER_CALL_HWND_GET_WINDOW_DPI_AWARENESS_CONTEXT: u32 = 6;
const NTUSER_CALL_HWND_GET_WINDOW_TEXT_LENGTH: u32 = 9;
const NTUSER_CALL_HWND_IS_WINDOW: u32 = 10;
const NTUSER_CALL_HWND_IS_WINDOW_ENABLED: u32 = 11;
const NTUSER_CALL_HWND_IS_WINDOW_UNICODE: u32 = 12;
const NTUSER_CALL_HWND_IS_WINDOW_VISIBLE: u32 = 13;
const NTUSER_CALL_HWND_SET_FOREGROUND_WINDOW_INTERNAL: u32 = 14;

const NTUSER_CALL_HWND_PARAM_CLIENT_TO_SCREEN: u32 = 0;
const NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_A: u32 = 2;
const NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_W: u32 = 3;
const NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_PTR_A: u32 = 4;
const NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_PTR_W: u32 = 5;
const NTUSER_CALL_HWND_PARAM_GET_CLASS_WORD: u32 = 6;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_INFO: u32 = 8;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_A: u32 = 9;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_W: u32 = 10;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_PTR_A: u32 = 11;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_PTR_W: u32 = 12;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_RECT: u32 = 13;
const NTUSER_CALL_HWND_PARAM_GET_CLIENT_RECT: u32 = 14;
const NTUSER_CALL_HWND_PARAM_GET_PRESENT_RECT: u32 = 15;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_RELATIVE: u32 = 16;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_THREAD: u32 = 17;
const NTUSER_CALL_HWND_PARAM_GET_WINDOW_WORD: u32 = 18;
const NTUSER_CALL_HWND_PARAM_IS_CHILD: u32 = 19;
const NTUSER_CALL_HWND_PARAM_MONITOR_FROM_WINDOW: u32 = 22;
const NTUSER_CALL_HWND_PARAM_SCREEN_TO_CLIENT: u32 = 23;

// Wine 11.23 NtGdiGetDCDword / NtGdiGetAndSetDCDword / NtGdiTransformPoints codes
const NTGDI_LP_TO_DP: u32 = 0;
const NTGDI_DP_TO_LP: u32 = 1;
const NTGDI_LP_TO_DP_RAW: u32 = 2;

const NTGDI_SET_MAP_MODE: u32 = 8;
const NTGDI_SET_BK_COLOR: u32 = 100;
const NTGDI_SET_BK_MODE: u32 = 101;
const NTGDI_SET_TEXT_COLOR: u32 = 102;
const NTGDI_SET_GRAPHICS_MODE: u32 = 105;

const NTGDI_GET_GRAPHICS_MODE: u32 = 5;
const NTGDI_GET_IS_MEM_DC: u32 = 10;

const OBJ_MEMDC: u32 = 10;
const SYSRGN: i32 = 4;
const CLIPRGN: i32 = 1;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;
const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as i32;

/// Win64 `UNICODE_STRING` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UnicodeString {
    pub length: u16,
    pub maximum_length: u16,
    pub _pad: u32,
    pub buffer: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdjustWindowRectParams {
    style: u32,
    ex_style: u32,
    menu: BOOL,
    dpi: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GetWindowRectsParams {
    rect: *mut RECT,
    dpi: u32,
}

static PROGMAN_WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static TASKMAN_WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static CARET_BLINK_TIME: AtomicU32 = AtomicU32::new(530);
static CARET_X: AtomicI32 = AtomicI32::new(0);
static CARET_Y: AtomicI32 = AtomicI32::new(0);

unsafe fn read_unicode_string(us: *const UnicodeString) -> Option<Vec<u16>> {
    if us.is_null() {
        return None;
    }
    let u = std::ptr::read_unaligned(us);
    if u.buffer.is_null() || u.length == 0 {
        return Some(vec![0u16]);
    }
    let count = (u.length as usize) / 2;
    let mut out = crate::strings::read_wide_slice(u.buffer, count);
    if out.last().copied() != Some(0) {
        out.push(0);
    }
    Some(out)
}

unsafe fn write_unicode_string(us: *mut UnicodeString, text: &str) -> i32 {
    if us.is_null() {
        return 0;
    }
    let mut u = std::ptr::read_unaligned(us);
    let cap = (u.maximum_length as usize) / 2;
    if u.buffer.is_null() || cap == 0 {
        return 0;
    }
    let written = crate::strings::write_wide_z(u.buffer, cap, text);
    u.length = (written * 2).min(u16::MAX as usize) as u16;
    std::ptr::write_unaligned(us, u);
    written as i32
}

// ===========================================================================
// NtUser* — DC, Painting & Window Regions
// ===========================================================================

pub unsafe extern "win64" fn NtUserGetDC(hwnd: HWND) -> usize {
    window::GetDC(hwnd)
}

pub unsafe extern "win64" fn NtUserGetDCEx(hwnd: HWND, clip_rgn: usize, flags: u32) -> usize {
    window::GetDCEx(hwnd, clip_rgn, flags)
}

pub unsafe extern "win64" fn NtUserReleaseDC(hwnd: HWND, hdc: usize) -> i32 {
    window::ReleaseDC(hwnd, hdc)
}

pub unsafe extern "win64" fn NtUserBeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> usize {
    window::BeginPaint(hwnd, ps)
}

pub unsafe extern "win64" fn NtUserEndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> BOOL {
    window::EndPaint(hwnd, ps)
}

pub unsafe extern "win64" fn NtUserInvalidateRect(
    hwnd: HWND,
    rect: *const RECT,
    erase: BOOL,
) -> BOOL {
    window::InvalidateRect(hwnd, rect, erase)
}

pub unsafe extern "win64" fn NtUserValidateRect(hwnd: HWND, rect: *const RECT) -> BOOL {
    window::ValidateRect(hwnd, rect)
}

pub unsafe extern "win64" fn NtUserValidateRgn(hwnd: HWND, _hrgn: usize) -> BOOL {
    window::ValidateRect(hwnd, std::ptr::null())
}

pub unsafe extern "win64" fn NtUserRedrawWindow(
    hwnd: HWND,
    rect: *const RECT,
    rgn: usize,
    flags: u32,
) -> BOOL {
    window::RedrawWindow(hwnd, rect, rgn, flags)
}

pub unsafe extern "win64" fn NtUserGetUpdateRect(
    hwnd: HWND,
    rect: *mut RECT,
    erase: BOOL,
) -> BOOL {
    window::GetUpdateRect(hwnd, rect, erase)
}

pub unsafe extern "win64" fn NtUserSetWindowRgn(hwnd: HWND, hrgn: usize, redraw: BOOL) -> i32 {
    window::SetWindowRgn(hwnd, hrgn, redraw)
}

pub unsafe extern "win64" fn NtUserWindowFromDC(_hdc: usize) -> HWND {
    std::ptr::null_mut()
}

// ===========================================================================
// NtUser* — Messages & Timers
// ===========================================================================

pub unsafe extern "win64" fn NtUserGetMessage(
    msg: *mut MSG,
    hwnd: HWND,
    first: u32,
    last: u32,
) -> BOOL {
    message::GetMessageW(msg, hwnd, first, last)
}

pub unsafe extern "win64" fn NtUserPeekMessage(
    msg: *mut MSG,
    hwnd: HWND,
    first: u32,
    last: u32,
    flags: u32,
) -> BOOL {
    message::PeekMessageW(msg, hwnd, first, last, flags)
}

pub unsafe extern "win64" fn NtUserDispatchMessage(msg: *const MSG) -> LRESULT {
    message::DispatchMessageW(msg)
}

pub unsafe extern "win64" fn NtUserTranslateMessage(msg: *const MSG, _flags: u32) -> BOOL {
    message::TranslateMessage(msg)
}

pub unsafe extern "win64" fn NtUserWaitMessage() -> BOOL {
    message::WaitMessage()
}

pub unsafe extern "win64" fn NtUserGetMessagePos() -> u32 {
    message::GetMessagePos()
}

pub unsafe extern "win64" fn NtUserReplyMessage(result: LRESULT) -> BOOL {
    message::ReplyMessage(result)
}

pub unsafe extern "win64" fn NtUserPostMessage(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> BOOL {
    message::PostMessageW(hwnd, msg, wparam, lparam)
}

pub unsafe extern "win64" fn NtUserPostThreadMessage(
    tid: u32,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> BOOL {
    message::PostThreadMessageW(tid, msg, wparam, lparam)
}

pub unsafe extern "win64" fn NtUserSetTimer(
    hwnd: HWND,
    id: usize,
    timeout: u32,
    proc_: usize,
    tolerance: u32,
) -> usize {
    message::SetCoalescableTimer(hwnd, id, timeout, proc_, tolerance)
}

pub unsafe extern "win64" fn NtUserSetSystemTimer(hwnd: HWND, id: usize, timeout: u32) -> usize {
    message::SetSystemTimer(hwnd, id, timeout, 0)
}

pub unsafe extern "win64" fn NtUserKillSystemTimer(hwnd: HWND, id: usize) -> BOOL {
    message::KillSystemTimer(hwnd, id)
}

pub unsafe extern "win64" fn NtUserGetQueueStatus(flags: u32) -> u32 {
    message::GetQueueStatus(flags)
}

pub unsafe extern "win64" fn NtUserSetMessageExtraInfo(value: LPARAM) -> LPARAM {
    message::SetMessageExtraInfo(value)
}

pub unsafe extern "win64" fn NtUserPostQuitMessage(code: i32) -> BOOL {
    message::PostQuitMessage(code);
    TRUE
}

pub unsafe extern "win64" fn NtUserNotifyWinEvent(event: u32, hwnd: HWND, object: i32, child: i32) {
    u32_misc::NotifyWinEvent(event, hwnd, object, child);
}

pub unsafe extern "win64" fn NtUserKillTimer(hwnd: HWND, id: usize) -> BOOL {
    message::KillTimer(hwnd, id)
}

pub unsafe extern "win64" fn NtUserMsgWaitForMultipleObjectsEx(
    count: u32,
    handles: *const HANDLE,
    timeout: u32,
    mask: u32,
    flags: u32,
) -> u32 {
    message::MsgWaitForMultipleObjectsEx(count, handles, timeout, mask, flags)
}

pub unsafe extern "win64" fn NtUserRegisterWindowMessage(name: *const UnicodeString) -> u32 {
    match read_unicode_string(name) {
        Some(w) => u32_misc::RegisterWindowMessageW(w.as_ptr()),
        None => 0,
    }
}

// ===========================================================================
// NtUser* — Window Lifecycle, Geometry, Style & Properties
// ===========================================================================

pub unsafe extern "win64" fn NtUserDestroyWindow(hwnd: HWND) -> BOOL {
    window::DestroyWindow(hwnd)
}

pub unsafe extern "win64" fn NtUserShowWindow(hwnd: HWND, cmd: i32) -> BOOL {
    window::ShowWindow(hwnd, cmd)
}

pub unsafe extern "win64" fn NtUserShowWindowAsync(hwnd: HWND, cmd: i32) -> BOOL {
    window::ShowWindowAsync(hwnd, cmd)
}

pub unsafe extern "win64" fn NtUserMoveWindow(
    hwnd: HWND,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    repaint: BOOL,
) -> BOOL {
    window::MoveWindow(hwnd, x, y, cx, cy, repaint)
}

pub unsafe extern "win64" fn NtUserSetWindowPos(
    hwnd: HWND,
    after: HWND,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> BOOL {
    window::SetWindowPos(hwnd, after, x, y, cx, cy, flags)
}

pub unsafe extern "win64" fn NtUserEnableWindow(hwnd: HWND, enable: BOOL) -> BOOL {
    window::EnableWindow(hwnd, enable)
}

pub unsafe extern "win64" fn NtUserSetWindowLong(
    hwnd: HWND,
    offset: i32,
    newval: i32,
    ansi: BOOL,
) -> i32 {
    if ansi != 0 {
        window::SetWindowLongA(hwnd, offset, newval)
    } else {
        window::SetWindowLongW(hwnd, offset, newval)
    }
}

pub unsafe extern "win64" fn NtUserSetWindowLongPtr(
    hwnd: HWND,
    offset: i32,
    newval: isize,
    ansi: BOOL,
) -> isize {
    if ansi != 0 {
        window::SetWindowLongPtrA(hwnd, offset, newval)
    } else {
        window::SetWindowLongPtrW(hwnd, offset, newval)
    }
}

pub unsafe extern "win64" fn NtUserSetSysColors(count: i32, indices: *const i32, values: *const u32) -> BOOL {
    u32_misc::SetSysColors(count, indices, values)
}

pub unsafe extern "win64" fn NtUserGetWindowContextHelpId(hwnd: HWND) -> u32 {
    window::GetWindowContextHelpId(hwnd)
}

pub unsafe extern "win64" fn NtUserSetWindowContextHelpId(hwnd: HWND, id: u32) -> BOOL {
    window::SetWindowContextHelpId(hwnd, id)
}

pub unsafe extern "win64" fn NtUserSetWindowWord(hwnd: HWND, offset: i32, value: u16) -> u16 {
    window::SetWindowWord(hwnd, offset, value)
}

pub unsafe extern "win64" fn NtUserSetClassWord(hwnd: HWND, offset: i32, value: u16) -> u16 {
    window::SetClassWord(hwnd, offset, value)
}

pub unsafe extern "win64" fn NtUserSetClassLong(
    hwnd: HWND,
    offset: i32,
    newval: i32,
    _ansi: BOOL,
) -> u32 {
    window::SetClassLongW(hwnd, offset, newval)
}

pub unsafe extern "win64" fn NtUserSetClassLongPtr(
    hwnd: HWND,
    offset: i32,
    newval: isize,
    _ansi: BOOL,
) -> usize {
    window::SetClassLongPtrW(hwnd, offset, newval as usize)
}

pub unsafe extern "win64" fn NtUserGetWindowPlacement(
    hwnd: HWND,
    wpl: *mut WINDOWPLACEMENT,
) -> BOOL {
    window::GetWindowPlacement(hwnd, wpl)
}

pub unsafe extern "win64" fn NtUserSetWindowPlacement(
    hwnd: HWND,
    wpl: *const WINDOWPLACEMENT,
) -> BOOL {
    window::SetWindowPlacement(hwnd, wpl)
}

pub unsafe extern "win64" fn NtUserGetLayeredWindowAttributes(
    hwnd: HWND,
    key: *mut u32,
    alpha: *mut u8,
    flags: *mut u32,
) -> BOOL {
    window::GetLayeredWindowAttributes(hwnd, key, alpha, flags)
}

pub unsafe extern "win64" fn NtUserSetLayeredWindowAttributes(
    hwnd: HWND,
    key: u32,
    alpha: u8,
    flags: u32,
) -> BOOL {
    window::SetLayeredWindowAttributes(hwnd, key, alpha, flags)
}

pub unsafe extern "win64" fn NtUserSetParent(hwnd: HWND, parent: HWND) -> HWND {
    let prev = window::GetParent(hwnd);
    if let Some(w) = window::get(hwnd as usize) {
        w.data().parent = parent as usize;
    }
    prev
}

pub unsafe extern "win64" fn NtUserGetAncestor(hwnd: HWND, flags: u32) -> HWND {
    window::GetAncestor(hwnd, flags)
}

pub unsafe extern "win64" fn NtUserFindWindowEx(
    parent: HWND,
    child: HWND,
    class_us: *const UnicodeString,
    title_us: *const UnicodeString,
    _unk: u32,
) -> HWND {
    let cls_w = read_unicode_string(class_us);
    let title_w = read_unicode_string(title_us);
    let cls_ptr = cls_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    let title_ptr = title_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    window::FindWindowExW(parent, child, cls_ptr, title_ptr)
}

pub unsafe extern "win64" fn NtUserFlashWindowEx(info: *const u8) -> BOOL {
    window::FlashWindowEx(info)
}

pub unsafe extern "win64" fn NtUserWindowFromPoint(x: i32, y: i32) -> HWND {
    window::WindowFromPoint(POINT { x, y })
}

pub unsafe extern "win64" fn NtUserGetProp(hwnd: HWND, name: LPCWSTR) -> usize {
    window::GetPropW(hwnd, name)
}

pub unsafe extern "win64" fn NtUserBuildPropList(
    hwnd: HWND, count: u32, buffer: *mut u8, total: *mut u32,
) -> NTSTATUS {
    if buffer.is_null() || total.is_null() { return 0xc000_000du32 as NTSTATUS; }
    let Some(props) = window::property_snapshot(hwnd as usize) else {
        return 0xc000_0008u32 as NTSTATUS;
    };
    // struct ntuser_property_list, Wine 12.0-rc2 include/ntuser.h.
    for (i, prop) in props.iter().take(count as usize).enumerate() {
        let p = buffer.add(i * 16);
        p.cast::<u64>().write_unaligned(prop.data as u64);
        p.add(8).cast::<u16>().write_unaligned(prop.atom);
        p.add(10).write(prop.string as u8);
    }
    total.write_unaligned(props.len() as u32);
    if props.len() > count as usize { 0xc000_0023u32 as NTSTATUS } else { STATUS_SUCCESS }
}

pub unsafe extern "win64" fn NtUserGetAtomName(atom: u16, name: *mut UnicodeString) -> u32 {
    if name.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let dst = std::ptr::addr_of!((*name).buffer).read_unaligned();
    let cap = usize::from(std::ptr::addr_of!((*name).maximum_length).read_unaligned()) / 2;
    if cap == 0 || dst.is_null() {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let mut tmp = [0u16; 256];
    let len = crate::kernel32::process::GlobalGetAtomNameW(atom, tmp.as_mut_ptr(), 256);
    if len == 0 { return 0; }
    let n = (len as usize).min(cap - 1);
    std::ptr::copy_nonoverlapping(tmp.as_ptr().cast::<u8>(), dst.cast::<u8>(), n * 2);
    dst.add(n).write_unaligned(0);
    n as u32
}

pub unsafe extern "win64" fn NtUserSetProp(hwnd: HWND, str_w: LPCWSTR, handle: usize) -> BOOL {
    window::SetPropW(hwnd, str_w, handle)
}

pub unsafe extern "win64" fn NtUserRemoveProp(hwnd: HWND, str_w: LPCWSTR) -> usize {
    window::RemovePropW(hwnd, str_w)
}

pub unsafe extern "win64" fn NtUserGetWindowThread(hwnd: HWND, pid: *mut u32) -> u32 {
    window::GetWindowThreadProcessId(hwnd, pid)
}

pub unsafe extern "win64" fn NtUserGetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32 {
    window::GetWindowThreadProcessId(hwnd, pid)
}

pub unsafe extern "win64" fn NtUserGetClassName(
    hwnd: HWND,
    _real: BOOL,
    out: *mut UnicodeString,
) -> i32 {
    let Some(w) = window::get(hwnd as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    };
    write_unicode_string(out, &w.class.name)
}

pub unsafe extern "win64" fn NtUserUnregisterClass(
    name: *const UnicodeString,
    instance: HINSTANCE,
    _menu_name: *mut *mut c_void,
) -> BOOL {
    let Some(w) = read_unicode_string(name) else {
        return FALSE;
    };
    class::UnregisterClassW(w.as_ptr(), instance)
}

pub unsafe extern "win64" fn NtUserSetProgmanWindow(hwnd: HWND) -> HWND {
    PROGMAN_WINDOW.swap(hwnd as usize, Ordering::AcqRel) as HWND
}

pub unsafe extern "win64" fn NtUserSetTaskmanWindow(hwnd: HWND) -> HWND {
    TASKMAN_WINDOW.swap(hwnd as usize, Ordering::AcqRel) as HWND
}

// ===========================================================================
// NtUser* — Input, Focus, Keyboard, Cursor & RawInput
// ===========================================================================

pub unsafe extern "win64" fn NtUserGetKeyState(vkey: i32) -> i16 {
    input::GetKeyState(vkey)
}

pub unsafe extern "win64" fn NtUserGetAsyncKeyState(key: i32) -> i16 {
    input::GetAsyncKeyState(key)
}

pub unsafe extern "win64" fn NtUserGetKeyboardState(state: *mut u8) -> BOOL {
    input::GetKeyboardState(state)
}

pub unsafe extern "win64" fn NtUserSetKeyboardState(state: *const u8) -> BOOL {
    input::SetKeyboardState(state)
}

pub unsafe extern "win64" fn NtUserGetCursorPos(pt: *mut POINT) -> BOOL {
    cursor::GetCursorPos(pt)
}

pub unsafe extern "win64" fn NtUserSetCursorPos(x: i32, y: i32) -> BOOL {
    cursor::SetCursorPos(x, y)
}

pub unsafe extern "win64" fn NtUserClipCursor(rect: *const RECT) -> BOOL {
    cursor::ClipCursor(rect)
}

pub unsafe extern "win64" fn NtUserGetClipCursor(rect: *mut RECT) -> BOOL {
    cursor::GetClipCursor(rect)
}

pub unsafe extern "win64" fn NtUserGetCursor() -> usize {
    cursor::GetCursor()
}

pub unsafe extern "win64" fn NtUserSetCursor(hcursor: usize) -> usize {
    cursor::SetCursor(hcursor)
}

pub unsafe extern "win64" fn NtUserShowCursor(show: BOOL) -> i32 {
    cursor::ShowCursor(show)
}

pub unsafe extern "win64" fn NtUserGetCursorInfo(info: *mut CURSORINFO) -> BOOL {
    cursor::GetCursorInfo(info)
}

pub unsafe extern "win64" fn NtUserDestroyCursor(hcursor: usize, _arg: u32) -> BOOL {
    cursor::DestroyCursor(hcursor)
}

/// Wine 12 include/ntuser.h and win32u.spec both declare nine arguments.
pub unsafe extern "win64" fn NtUserDrawIconEx(
    hdc: usize, x: i32, y: i32, icon: usize, width: i32, height: i32,
    step: u32, brush: usize, flags: u32,
) -> BOOL {
    gdi32::DrawIconEx(hdc, x, y, icon, width, height, step, brush, flags)
}

pub unsafe extern "win64" fn NtUserGetIconInfo(
    icon: usize,
    info: *mut ICONINFO,
    _module: *mut UnicodeString,
    _res_name: *mut UnicodeString,
    _bpp: *mut u32,
    _unk: i32,
) -> BOOL {
    cursor::GetIconInfo(icon, info)
}

pub unsafe extern "win64" fn NtUserGetForegroundWindow() -> HWND {
    input::GetForegroundWindow()
}

pub unsafe extern "win64" fn NtUserSetForegroundWindow(hwnd: HWND) -> BOOL {
    input::SetForegroundWindow(hwnd)
}

pub unsafe extern "win64" fn NtUserSetActiveWindow(hwnd: HWND) -> HWND {
    input::SetActiveWindow(hwnd)
}

pub unsafe extern "win64" fn NtUserSetFocus(hwnd: HWND) -> HWND {
    input::SetFocus(hwnd)
}

pub unsafe extern "win64" fn NtUserSetCapture(hwnd: HWND) -> HWND {
    input::SetCapture(hwnd)
}

pub unsafe extern "win64" fn NtUserReleaseCapture() -> BOOL {
    input::ReleaseCapture()
}

pub unsafe extern "win64" fn NtUserGetGUIThreadInfo(id: u32, info: *mut GUITHREADINFO) -> BOOL {
    input::GetGUIThreadInfo(id, info)
}

pub unsafe extern "win64" fn NtUserMapVirtualKeyEx(code: u32, maptype: u32, layout: usize) -> u32 {
    input::MapVirtualKeyExW(code, maptype, layout)
}

pub unsafe extern "win64" fn NtUserToUnicodeEx(
    virt: u32,
    scan: u32,
    state: *const u8,
    buf: *mut u16,
    size: i32,
    flags: u32,
    layout: usize,
) -> i32 {
    input::ToUnicodeEx(virt, scan, state, buf, size, flags, layout)
}

pub unsafe extern "win64" fn NtUserVkKeyScanEx(chr: u16, layout: usize) -> u16 {
    input::VkKeyScanExW(chr, layout) as u16
}

pub unsafe extern "win64" fn NtUserGetKeyNameText(lparam: i32, buf: *mut u16, size: i32) -> i32 {
    input::GetKeyNameTextW(lparam, buf, size)
}

pub unsafe extern "win64" fn NtUserGetKeyboardLayout(tid: u32) -> usize {
    input::GetKeyboardLayout(tid)
}

pub unsafe extern "win64" fn NtUserGetKeyboardLayoutList(size: i32, list: *mut usize) -> u32 {
    input::GetKeyboardLayoutList(size, list) as u32
}

pub unsafe extern "win64" fn NtUserGetKeyboardLayoutName(name: *mut u16) -> BOOL {
    input::GetKeyboardLayoutNameW(name)
}

pub unsafe extern "win64" fn NtUserActivateKeyboardLayout(layout: usize, flags: u32) -> usize {
    input::ActivateKeyboardLayout(layout, flags)
}

pub unsafe extern "win64" fn NtUserSendInput(count: u32, inputs: *const u8, size: i32) -> u32 {
    u32_misc::SendInput(count, inputs, size)
}

pub unsafe extern "win64" fn NtUserTrackMouseEvent(info: *mut u8) -> BOOL {
    window::TrackMouseEvent(info)
}

pub unsafe extern "win64" fn NtUserRegisterRawInputDevices(
    devices: *const RAWINPUTDEVICE,
    count: u32,
    size: u32,
) -> BOOL {
    input::RegisterRawInputDevices(devices, count, size)
}

pub unsafe extern "win64" fn NtUserGetRegisteredRawInputDevices(
    devices: *mut RAWINPUTDEVICE,
    count: *mut u32,
    size: u32,
) -> u32 {
    input::GetRegisteredRawInputDevices(devices, count, size)
}

pub unsafe extern "win64" fn NtUserGetRawInputData(
    rawinput: usize,
    command: u32,
    data: *mut u8,
    size: *mut u32,
    header_size: u32,
) -> u32 {
    input::GetRawInputData(rawinput, command, data, size, header_size)
}

pub unsafe extern "win64" fn NtUserGetRawInputDeviceList(
    devices: *mut RAWINPUTDEVICELIST,
    count: *mut u32,
    size: u32,
) -> u32 {
    input::GetRawInputDeviceList(devices, count, size)
}

pub unsafe extern "win64" fn NtUserGetRawInputDeviceInfo(
    handle: usize,
    command: u32,
    data: *mut u8,
    size: *mut u32,
) -> u32 {
    input::GetRawInputDeviceInfoW(handle, command, data, size)
}

pub unsafe extern "win64" fn NtUserGetRawInputBuffer(
    data: *mut *mut u8,
    size: *mut u32,
    header_size: u32,
) -> u32 {
    input::GetRawInputBuffer(data as *mut u8, size, header_size)
}

pub unsafe extern "win64" fn NtUserGetDoubleClickTime() -> u32 {
    window::GetDoubleClickTime()
}

pub unsafe extern "win64" fn NtUserRegisterHotKey(
    hwnd: HWND,
    id: i32,
    modifiers: u32,
    vk: u32,
) -> BOOL {
    u32_misc::RegisterHotKey(hwnd, id, modifiers, vk)
}

pub unsafe extern "win64" fn NtUserUnregisterHotKey(hwnd: HWND, id: i32) -> BOOL {
    u32_misc::UnregisterHotKey(hwnd, id)
}

pub unsafe extern "win64" fn NtUserGetCaretBlinkTime() -> u32 {
    CARET_BLINK_TIME.load(Ordering::Relaxed)
}

pub unsafe extern "win64" fn NtUserSetCaretBlinkTime(time: u32) -> BOOL {
    CARET_BLINK_TIME.store(time, Ordering::Relaxed);
    TRUE
}

pub unsafe extern "win64" fn NtUserSetCaretPos(x: i32, y: i32) -> BOOL {
    CARET_X.store(x, Ordering::Relaxed);
    CARET_Y.store(y, Ordering::Relaxed);
    TRUE
}

pub unsafe extern "win64" fn NtUserGetCaretPos(pt: *mut POINT) -> BOOL {
    if pt.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(
        pt,
        POINT {
            x: CARET_X.load(Ordering::Relaxed),
            y: CARET_Y.load(Ordering::Relaxed),
        },
    );
    TRUE
}

pub unsafe extern "win64" fn NtUserCreateCaret(
    hwnd: HWND,
    _bitmap: usize,
    _width: i32,
    _height: i32,
) -> BOOL {
    if hwnd.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn NtUserDestroyCaret() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn NtUserShowCaret(_hwnd: HWND) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn NtUserHideCaret(_hwnd: HWND) -> BOOL {
    TRUE
}

// ===========================================================================
// NtUser* — Metrics, SystemParametersInfo, Monitors, DPI, Clipboard, Menus
// ===========================================================================

pub unsafe extern "win64" fn NtUserGetSystemMetrics(index: i32) -> i32 {
    u32_misc::GetSystemMetrics(index)
}

pub unsafe extern "win64" fn NtUserGetSystemMetricsForDpi(index: i32, dpi: u32) -> i32 {
    u32_misc::GetSystemMetricsForDpi(index, dpi)
}

pub unsafe extern "win64" fn NtUserSystemParametersInfo(
    action: u32,
    val: u32,
    ptr: *mut u8,
    winini: u32,
) -> BOOL {
    u32_misc::SystemParametersInfoW(action, val, ptr, winini)
}

pub unsafe extern "win64" fn NtUserSystemParametersInfoForDpi(
    action: u32,
    val: u32,
    ptr: *mut u8,
    winini: u32,
    dpi: u32,
) -> BOOL {
    u32_misc::SystemParametersInfoForDpi(action, val, ptr, winini, dpi)
}

pub unsafe extern "win64" fn NtUserGetDpiForMonitor(
    hmonitor: usize,
    dpi_type: u32,
    x: *mut u32,
    y: *mut u32,
) -> BOOL {
    u32_misc::GetDpiForMonitorInternal(hmonitor, dpi_type as i32, x, y)
}

pub unsafe extern "win64" fn NtUserGetProcessDpiAwarenessContext(process: HANDLE) -> u32 {
    u32_misc::GetDpiAwarenessContextForProcess(process) as u32
}

pub unsafe extern "win64" fn NtUserSetProcessDpiAwarenessContext(
    awareness: u32,
    _unknown: u32,
) -> BOOL {
    u32_misc::SetProcessDpiAwarenessContext(awareness as i32 as isize)
}

pub unsafe extern "win64" fn NtUserEnumDisplayMonitors(
    hdc: usize,
    rect: *const RECT,
    proc_: Option<unsafe extern "win64" fn(usize, usize, *mut RECT, LPARAM) -> BOOL>,
    lp: LPARAM,
) -> BOOL {
    monitor::EnumDisplayMonitors(hdc, rect, proc_, lp)
}

pub unsafe extern "win64" fn NtUserEnumDisplayDevices(
    device: *const UnicodeString,
    index: u32,
    info: *mut u8,
    flags: u32,
) -> NTSTATUS {
    let dev_w = read_unicode_string(device);
    let ptr = dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    if monitor::EnumDisplayDevicesW(ptr, index, info, flags) != 0 {
        STATUS_SUCCESS
    } else {
        0xC000_0001u32 as i32 // STATUS_UNSUCCESSFUL
    }
}

pub unsafe extern "win64" fn NtUserEnumDisplaySettings(
    device: *const UnicodeString,
    mode: u32,
    dm: *mut u8,
    flags: u32,
) -> BOOL {
    let dev_w = read_unicode_string(device);
    let ptr = dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    monitor::EnumDisplaySettingsExW(ptr, mode, dm, flags)
}

pub unsafe extern "win64" fn NtUserChangeDisplaySettings(
    device: *const UnicodeString,
    dm: *const u8,
    hwnd: HWND,
    flags: u32,
    lparam: *mut c_void,
) -> i32 {
    let dev_w = read_unicode_string(device);
    let ptr = dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    monitor::ChangeDisplaySettingsExW(ptr, dm, hwnd, flags, lparam)
}

pub unsafe extern "win64" fn NtUserGetDisplayConfigBufferSizes(
    flags: u32,
    num_paths: *mut u32,
    num_modes: *mut u32,
) -> i32 {
    monitor::GetDisplayConfigBufferSizes(flags, num_paths, num_modes)
}

pub unsafe extern "win64" fn NtUserDisplayConfigGetDeviceInfo(packet: *mut u8) -> NTSTATUS {
    monitor::DisplayConfigGetDeviceInfo(packet)
}

pub unsafe extern "win64" fn NtUserOpenClipboard(hwnd: HWND, _unk: u32) -> BOOL {
    u32_misc::OpenClipboard(hwnd)
}

pub unsafe extern "win64" fn NtUserCloseClipboard() -> BOOL {
    u32_misc::CloseClipboard()
}

pub unsafe extern "win64" fn NtUserEmptyClipboard() -> BOOL {
    u32_misc::EmptyClipboard()
}

pub unsafe extern "win64" fn NtUserCountClipboardFormats() -> i32 {
    u32_misc::CountClipboardFormats()
}

pub unsafe extern "win64" fn NtUserEnumClipboardFormats(format: u32) -> u32 {
    u32_misc::EnumClipboardFormats(format)
}

pub unsafe extern "win64" fn NtUserIsClipboardFormatAvailable(format: u32) -> BOOL {
    u32_misc::IsClipboardFormatAvailable(format)
}

pub unsafe extern "win64" fn NtUserGetClipboardSequenceNumber() -> u32 {
    u32_misc::GetClipboardSequenceNumber()
}

pub unsafe extern "win64" fn NtUserGetPriorityClipboardFormat(formats: *const u32, count: i32) -> i32 {
    u32_misc::GetPriorityClipboardFormat(formats, count)
}

pub unsafe extern "win64" fn NtUserGetUpdatedClipboardFormats(formats: *mut u32, count: u32, out: *mut u32) -> BOOL {
    u32_misc::GetUpdatedClipboardFormats(formats, count, out)
}

pub unsafe extern "win64" fn NtUserGetClipboardOwner() -> HWND {
    u32_misc::GetClipboardOwner()
}

pub unsafe extern "win64" fn NtUserGetOpenClipboardWindow() -> HWND {
    u32_misc::GetOpenClipboardWindow()
}

pub unsafe extern "win64" fn NtUserGetClipboardViewer() -> HWND {
    u32_misc::GetClipboardViewer()
}

pub unsafe extern "win64" fn NtUserSetClipboardViewer(hwnd: HWND) -> HWND {
    u32_misc::SetClipboardViewer(hwnd)
}

pub unsafe extern "win64" fn NtUserChangeClipboardChain(hwnd: HWND, next: HWND) -> BOOL {
    u32_misc::ChangeClipboardChain(hwnd, next)
}

pub unsafe extern "win64" fn NtUserAddClipboardFormatListener(hwnd: HWND) -> BOOL {
    u32_misc::AddClipboardFormatListener(hwnd)
}

pub unsafe extern "win64" fn NtUserRemoveClipboardFormatListener(hwnd: HWND) -> BOOL {
    u32_misc::RemoveClipboardFormatListener(hwnd)
}

pub unsafe extern "win64" fn NtUserGetClipboardFormatName(
    format: u32,
    buf: LPWSTR,
    maxlen: i32,
) -> i32 {
    u32_misc::GetClipboardFormatNameW(format, buf, maxlen)
}

pub unsafe extern "win64" fn NtUserCreateAcceleratorTable(table: *const u8, count: i32) -> usize {
    u32_misc::CreateAcceleratorTableW(table, count)
}

pub unsafe extern "win64" fn NtUserCopyAcceleratorTable(h: usize, table: *mut u8, count: i32) -> i32 {
    u32_misc::CopyAcceleratorTableW(h, table, count)
}

pub unsafe extern "win64" fn NtUserDestroyAcceleratorTable(h: usize) -> BOOL {
    u32_misc::DestroyAcceleratorTable(h)
}

pub unsafe extern "win64" fn NtUserTranslateAccelerator(hwnd: HWND, h: usize, msg: *const MSG) -> i32 {
    u32_misc::TranslateAcceleratorW(hwnd, h, msg)
}

pub unsafe extern "win64" fn NtUserCreateMenu() -> usize {
    u32_misc::CreateMenu()
}

pub unsafe extern "win64" fn NtUserCreatePopupMenu() -> usize {
    u32_misc::CreatePopupMenu()
}

pub unsafe extern "win64" fn NtUserDestroyMenu(hmenu: usize) -> BOOL {
    u32_misc::DestroyMenu(hmenu)
}

pub unsafe extern "win64" fn NtUserSetMenu(hwnd: HWND, hmenu: usize) -> BOOL {
    u32_misc::SetMenu(hwnd, hmenu)
}

pub unsafe extern "win64" fn NtUserDrawMenuBar(hwnd: HWND) -> BOOL {
    u32_misc::DrawMenuBar(hwnd)
}

pub unsafe extern "win64" fn NtUserDeleteMenu(hmenu: usize, id: u32, flags: u32) -> BOOL {
    u32_misc::DeleteMenu(hmenu, id, flags)
}

pub unsafe extern "win64" fn NtUserRemoveMenu(hmenu: usize, id: u32, flags: u32) -> BOOL {
    u32_misc::RemoveMenu(hmenu, id, flags)
}

pub unsafe extern "win64" fn NtUserEnableMenuItem(hmenu: usize, id: u32, flags: u32) -> BOOL {
    u32_misc::EnableMenuItem(hmenu, id, flags)
}

pub unsafe extern "win64" fn NtUserCheckMenuItem(hmenu: usize, id: u32, flags: u32) -> u32 {
    u32_misc::CheckMenuItem(hmenu, id, flags)
}

pub unsafe extern "win64" fn NtUserGetSystemMenu(hwnd: HWND, revert: BOOL) -> usize {
    u32_misc::GetSystemMenu(hwnd, revert)
}

pub unsafe extern "win64" fn NtUserSetMenuContextHelpId(menu: usize, help: u32) -> BOOL {
    u32_misc::SetMenuContextHelpId(menu, help)
}

pub unsafe extern "win64" fn NtUserSetMenuDefaultItem(menu: usize, id: u32, by_pos: u32) -> BOOL {
    u32_misc::SetMenuDefaultItem(menu, id, by_pos)
}

pub unsafe extern "win64" fn NtUserThunkedMenuInfo(menu: usize, info: *const u8) -> BOOL {
    if info.is_null() {
        crate::teb::set_last_error(998); // ERROR_NOACCESS
        return FALSE;
    }
    u32_misc::SetMenuInfo(menu, info)
}

// Wine 12.0-rc2 include/ntuser.h, NtUserThunkedMenuItemInfo dispatch codes.
// Methods 2–8 are Wine extensions to the native insertion/update call.
pub unsafe extern "win64" fn NtUserThunkedMenuItemInfo(
    menu: usize, pos: u32, flags: u32, method: u32, info: *mut u8, _text: *const UnicodeString,
) -> u32 {
    let by_pos = (flags & 0x400 != 0) as BOOL;
    if matches!(method, 0 | 1 | 5 | 6) && (info.is_null() || info.cast::<u32>().read_unaligned() != 80) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    match method {
        0 => u32_misc::SetMenuItemInfoW(menu, pos, by_pos, info) as u32,
        1 => u32_misc::InsertMenuItemW(menu, pos, by_pos, info) as u32,
        2 if !info.is_null() => {
            let last = info.add(64).cast::<u32>().read_unaligned();
            let check = info.add(4).cast::<u32>().read_unaligned();
            u32_misc::CheckMenuRadioItem(menu, pos, last, check, flags) as u32
        }
        3 => u32_misc::GetMenuDefaultItem(menu, pos, flags),
        4 => u32_misc::GetMenuItemID(menu, pos as i32),
        5 => u32_misc::GetMenuItemInfoA(menu, pos, by_pos, info) as u32,
        6 => u32_misc::GetMenuItemInfoW(menu, pos, by_pos, info) as u32,
        7 => u32_misc::GetMenuState(menu, pos, flags),
        8 => u32_misc::GetSubMenu(menu, pos as i32) as u32,
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtUserTrackPopupMenuEx(
    hmenu: usize,
    flags: u32,
    x: i32,
    y: i32,
    hwnd: HWND,
    params: *const u8,
) -> BOOL {
    u32_misc::TrackPopupMenuEx(hmenu, flags, x, y, hwnd, params)
}

pub unsafe extern "win64" fn NtUserSetWindowsHookEx(
    inst: HINSTANCE,
    _module: *const UnicodeString,
    tid: u32,
    id: i32,
    proc_: usize,
    ansi: BOOL,
) -> usize {
    if ansi != 0 {
        u32_misc::SetWindowsHookExA(id, proc_, inst, tid)
    } else {
        u32_misc::SetWindowsHookExW(id, proc_, inst, tid)
    }
}

pub unsafe extern "win64" fn NtUserUnhookWindowsHookEx(handle: usize) -> BOOL {
    u32_misc::UnhookWindowsHookEx(handle)
}

pub unsafe extern "win64" fn NtUserCallNextHookEx(
    hhook: usize,
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    u32_misc::CallNextHookEx(hhook, code, wparam, lparam)
}

pub unsafe extern "win64" fn NtUserSetWinEventHook(
    event_min: u32,
    event_max: u32,
    inst: HINSTANCE,
    _module: *const UnicodeString,
    proc_: usize,
    pid: u32,
    tid: u32,
    flags: u32,
) -> usize {
    u32_misc::SetWinEventHook(event_min, event_max, inst, proc_, pid, tid, flags)
}

pub unsafe extern "win64" fn NtUserUnhookWinEvent(handle: usize) -> BOOL {
    u32_misc::UnhookWinEvent(handle)
}

pub unsafe extern "win64" fn NtUserGetProcessWindowStation() -> usize {
    u32_misc::GetProcessWindowStation()
}

pub unsafe extern "win64" fn NtUserCloseWindowStation(handle: usize) -> BOOL {
    u32_misc::CloseWindowStation(handle)
}

pub unsafe extern "win64" fn NtUserGetThreadDesktop(tid: u32) -> usize {
    u32_misc::GetThreadDesktop(tid)
}

pub unsafe extern "win64" fn NtUserSetThreadDesktop(handle: usize) -> BOOL {
    u32_misc::SetThreadDesktop(handle)
}

pub unsafe extern "win64" fn NtUserCloseDesktop(handle: usize) -> BOOL {
    u32_misc::CloseDesktop(handle)
}

pub unsafe extern "win64" fn NtUserOpenInputDesktop(
    flags: u32,
    inherit: BOOL,
    access: u32,
) -> usize {
    u32_misc::OpenInputDesktop(flags, inherit, access)
}

pub unsafe extern "win64" fn NtUserGetObjectInformation(
    handle: usize,
    index: i32,
    info: *mut u8,
    len: u32,
    needed: *mut u32,
) -> BOOL {
    u32_misc::GetUserObjectInformationW(handle, index, info, len, needed)
}

pub unsafe extern "win64" fn NtUserWaitForInputIdle(
    _process: HANDLE,
    _timeout: u32,
    _wow: BOOL,
) -> u32 {
    0
}

// ===========================================================================
// NtUserCallNoParam / OneParam / TwoParam / Hwnd / HwndParam
// ===========================================================================

pub unsafe extern "win64" fn NtUserCallNoParam(code: u32) -> usize {
    match code {
        NTUSER_CALL_NO_PARAM_GET_DESKTOP_WINDOW => window::GetDesktopWindow() as usize,
        NTUSER_CALL_NO_PARAM_GET_DIALOG_BASE_UNITS => crate::user32::dialog::GetDialogBaseUnits() as usize,
        NTUSER_CALL_NO_PARAM_GET_LAST_INPUT_TIME => {
            let mut lii = [0u8; 8];
            lii[0..4].copy_from_slice(&8u32.to_le_bytes());
            if input::GetLastInputInfo(lii.as_mut_ptr()) != 0 {
                u32::from_le_bytes([lii[4], lii[5], lii[6], lii[7]]) as usize
            } else {
                0
            }
        }
        NTUSER_CALL_NO_PARAM_GET_PROGMAN_WINDOW => PROGMAN_WINDOW.load(Ordering::Acquire),
        NTUSER_CALL_NO_PARAM_GET_SHELL_WINDOW => window::GetShellWindow() as usize,
        NTUSER_CALL_NO_PARAM_GET_TASKMAN_WINDOW => TASKMAN_WINDOW.load(Ordering::Acquire),
        NTUSER_CALL_NO_PARAM_DISPLAY_MODE_CHANGED => 0,
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtUserCallOneParam(arg: usize, code: u32) -> usize {
    match code {
        NTUSER_CALL_ONE_PARAM_CREATE_CURSOR_ICON => 0,
        NTUSER_CALL_ONE_PARAM_ENABLE_DC => 1,
        NTUSER_CALL_ONE_PARAM_GET_MENU_ITEM_COUNT => u32_misc::GetMenuItemCount(arg) as usize,
        NTUSER_CALL_ONE_PARAM_GET_PRIMARY_MONITOR_RECT => {
            if arg != 0 {
                let r = RECT::new(
                    0,
                    0,
                    u32_misc::GetSystemMetrics(SM_CXSCREEN),
                    u32_misc::GetSystemMetrics(SM_CYSCREEN),
                );
                std::ptr::write_unaligned(arg as *mut RECT, r);
            }
            1
        }
        NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR => u32_misc::GetSysColor(arg as i32) as usize,
        NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR_BRUSH => u32_misc::GetSysColorBrush(arg as i32),
        NTUSER_CALL_ONE_PARAM_GET_SYS_COLOR_PEN => u32_misc::paint::sys_color_pen(arg as i32),
        NTUSER_CALL_ONE_PARAM_GET_SYSTEM_METRICS => {
            u32_misc::GetSystemMetrics(arg as i32) as isize as usize
        }
        NTUSER_CALL_ONE_PARAM_GET_VIRTUAL_SCREEN_RECT => {
            if arg != 0 {
                let x = u32_misc::GetSystemMetrics(SM_XVIRTUALSCREEN);
                let y = u32_misc::GetSystemMetrics(SM_YVIRTUALSCREEN);
                let w = u32_misc::GetSystemMetrics(SM_CXVIRTUALSCREEN);
                let h = u32_misc::GetSystemMetrics(SM_CYVIRTUALSCREEN);
                std::ptr::write_unaligned(arg as *mut RECT, RECT::new(x, y, x + w, y + h));
            }
            1
        }
        NTUSER_CALL_ONE_PARAM_SET_THREAD_DPI_AWARENESS_CONTEXT => {
            u32_misc::SetThreadDpiAwarenessContext(arg as isize) as usize
        }
        NTUSER_CALL_ONE_PARAM_GET_ASYNC_KEYBOARD_STATE => {
            input::GetKeyboardState(arg as *mut u8) as usize
        }
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtUserCallTwoParam(arg1: usize, arg2: usize, code: u32) -> usize {
    match code {
        NTUSER_CALL_TWO_PARAM_GET_MENU_INFO => u32_misc::GetMenuInfo(arg1, arg2 as *mut u8) as usize,
        NTUSER_CALL_TWO_PARAM_GET_MONITOR_INFO => {
            monitor::GetMonitorInfoW(arg1, arg2 as *mut u8) as usize
        }
        NTUSER_CALL_TWO_PARAM_GET_SYSTEM_METRICS_FOR_DPI => {
            u32_misc::GetSystemMetricsForDpi(arg1 as i32, arg2 as u32) as isize as usize
        }
        NTUSER_CALL_TWO_PARAM_MONITOR_FROM_RECT => {
            monitor::MonitorFromRect(arg1 as *const RECT, arg2 as u32)
        }
        NTUSER_CALL_TWO_PARAM_ADJUST_WINDOW_RECT => {
            if arg1 == 0 || arg2 == 0 {
                return 0;
            }
            let p = std::ptr::read_unaligned(arg2 as *const AdjustWindowRectParams);
            window::AdjustWindowRectExForDpi(
                arg1 as *mut RECT,
                p.style,
                p.menu,
                p.ex_style,
                p.dpi,
            ) as usize
        }
        NTUSER_CALL_TWO_PARAM_GET_VIRTUAL_SCREEN_RECT => {
            if arg1 != 0 {
                let x = u32_misc::GetSystemMetrics(SM_XVIRTUALSCREEN);
                let y = u32_misc::GetSystemMetrics(SM_YVIRTUALSCREEN);
                let w = u32_misc::GetSystemMetrics(SM_CXVIRTUALSCREEN);
                let h = u32_misc::GetSystemMetrics(SM_CYVIRTUALSCREEN);
                std::ptr::write_unaligned(arg1 as *mut RECT, RECT::new(x, y, x + w, y + h));
            }
            1
        }
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtUserCallHwnd(hwnd: HWND, code: u32) -> usize {
    match code {
        NTUSER_CALL_HWND_GET_DPI_FOR_WINDOW => window::GetDpiForWindow(hwnd) as usize,
        NTUSER_CALL_HWND_GET_LAST_ACTIVE_POPUP => u32_misc::GetLastActivePopup(hwnd) as usize,
        NTUSER_CALL_HWND_GET_PARENT => window::GetParent(hwnd) as usize,
        NTUSER_CALL_HWND_GET_WINDOW_DPI_AWARENESS_CONTEXT => {
            u32_misc::GetWindowDpiAwarenessContext(hwnd) as usize
        }
        NTUSER_CALL_HWND_GET_WINDOW_TEXT_LENGTH => window::GetWindowTextLengthW(hwnd) as usize,
        NTUSER_CALL_HWND_IS_WINDOW => window::IsWindow(hwnd) as usize,
        NTUSER_CALL_HWND_IS_WINDOW_ENABLED => window::IsWindowEnabled(hwnd) as usize,
        NTUSER_CALL_HWND_IS_WINDOW_UNICODE => window::IsWindowUnicode(hwnd) as usize,
        NTUSER_CALL_HWND_IS_WINDOW_VISIBLE => window::IsWindowVisible(hwnd) as usize,
        NTUSER_CALL_HWND_SET_FOREGROUND_WINDOW_INTERNAL => {
            input::SetForegroundWindow(hwnd) as usize
        }
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtUserCallHwndParam(hwnd: HWND, param: usize, code: u32) -> usize {
    match code {
        NTUSER_CALL_HWND_PARAM_CLIENT_TO_SCREEN => {
            window::ClientToScreen(hwnd, param as *mut POINT) as usize
        }
        NTUSER_CALL_HWND_PARAM_SCREEN_TO_CLIENT => {
            window::ScreenToClient(hwnd, param as *mut POINT) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_A | NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_W => {
            window::GetClassLongW(hwnd, param as i32) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_PTR_A
        | NTUSER_CALL_HWND_PARAM_GET_CLASS_LONG_PTR_W => {
            window::GetClassLongPtrW(hwnd, param as i32)
        }
        NTUSER_CALL_HWND_PARAM_GET_CLASS_WORD => window::GetClassWord(hwnd, param as i32) as usize,
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_WORD => window::GetWindowWord(hwnd, param as i32) as usize,
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_INFO => {
            window::GetWindowInfo(hwnd, param as *mut WINDOWINFO) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_A => {
            window::GetWindowLongA(hwnd, param as i32) as u32 as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_W => {
            window::GetWindowLongW(hwnd, param as i32) as u32 as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_PTR_A => {
            window::GetWindowLongPtrA(hwnd, param as i32) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_PTR_W => {
            window::GetWindowLongPtrW(hwnd, param as i32) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_RECT => {
            if param == 0 {
                return 0;
            }
            let p = std::ptr::read_unaligned(param as *const GetWindowRectsParams);
            window::GetWindowRect(hwnd, p.rect) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_CLIENT_RECT | NTUSER_CALL_HWND_PARAM_GET_PRESENT_RECT => {
            if param == 0 {
                return 0;
            }
            let p = std::ptr::read_unaligned(param as *const GetWindowRectsParams);
            window::GetClientRect(hwnd, p.rect) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_RELATIVE => {
            window::GetWindow(hwnd, param as u32) as usize
        }
        NTUSER_CALL_HWND_PARAM_GET_WINDOW_THREAD => {
            window::GetWindowThreadProcessId(hwnd, param as *mut u32) as usize
        }
        NTUSER_CALL_HWND_PARAM_IS_CHILD => window::IsChild(hwnd, param as HWND) as usize,
        NTUSER_CALL_HWND_PARAM_MONITOR_FROM_WINDOW => {
            monitor::MonitorFromWindow(hwnd, param as u32)
        }
        _ => 0,
    }
}

// ===========================================================================
// NtGdi* — DC, Bitmaps, Brushes, Pens, Fonts, Blitting & Drawing
// ===========================================================================

pub unsafe extern "win64" fn NtGdiCreateCompatibleDC(hdc: usize) -> usize {
    gdi32::CreateCompatibleDC(hdc)
}

pub unsafe extern "win64" fn NtGdiDeleteObjectApp(obj: usize) -> BOOL {
    if obj == 0 {
        return FALSE;
    }
    let ty = gdi32::GetObjectType(obj);
    if ty == 3 || ty == OBJ_MEMDC {
        gdi32::DeleteDC(obj)
    } else {
        gdi32::DeleteObject(obj)
    }
}

pub unsafe extern "win64" fn NtGdiCreateCompatibleBitmap(
    hdc: usize,
    width: i32,
    height: i32,
) -> usize {
    gdi32::CreateCompatibleBitmap(hdc, width, height)
}

pub unsafe extern "win64" fn NtGdiCreateBitmap(
    width: i32,
    height: i32,
    planes: u32,
    bpp: u32,
    bits: *const u8,
) -> usize {
    gdi32::CreateBitmap(width, height, planes, bpp, bits)
}

pub unsafe extern "win64" fn NtGdiCreateDIBSection(
    hdc: usize,
    section: HANDLE,
    offset: u32,
    bmi: *const u8,
    usage: u32,
    _header_size: u32,
    _flags: u32,
    _color_space: usize,
    bits: *mut *mut c_void,
) -> usize {
    gdi32::CreateDIBSection(hdc, bmi, usage, bits, section, offset)
}

// Wine 12.0-rc2 include/ntgdi.h and dlls/win32u/painting.c.
pub unsafe extern "win64" fn NtGdiFillRgn(hdc: usize, rgn: usize, brush: usize) -> BOOL {
    gdi32::FillRgn(hdc, rgn, brush)
}

pub unsafe extern "win64" fn NtGdiInvertRgn(hdc: usize, rgn: usize) -> BOOL {
    gdi32::InvertRgn(hdc, rgn)
}

pub unsafe extern "win64" fn NtGdiMoveTo(hdc: usize, x: i32, y: i32, old: *mut GdiPoint) -> BOOL {
    gdi32::MoveToEx(hdc, x, y, old)
}

pub unsafe extern "win64" fn NtGdiLineTo(hdc: usize, x: i32, y: i32) -> BOOL {
    gdi32::LineTo(hdc, x, y)
}

pub unsafe extern "win64" fn NtGdiPolyPolyDraw(
    hdc: usize, points: *const GdiPoint, counts: *const u32, count: u32, function: u32,
) -> u32 {
    if count == 0 || counts.is_null()
        || crate::kernel32::memory::inaccessible(counts as usize, count as usize * 4, false).is_some() {
        return 0;
    }
    match function {
        1 => gdi32::PolyPolygon(hdc, points, counts.cast(), count as i32) as u32,
        2 => gdi32::PolyPolyline(hdc, points, counts, count) as u32,
        3 if count == 1 => gdi32::PolyBezier(hdc, points, counts.read_unaligned()) as u32,
        4 if count == 1 => gdi32::PolyBezierTo(hdc, points, counts.read_unaligned()) as u32,
        5 if count == 1 => gdi32::PolylineTo(hdc, points, counts.read_unaligned()) as u32,
        // For NtGdiPolyPolygonRgn the nominal HDC carries the fill mode.
        6 => gdi32::CreatePolyPolygonRgn(points, counts.cast(), count as i32, hdc as i32) as u32,
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtGdiGetCharWidthW(
    hdc: usize, first: u32, last: u32, chars: *const u16, flags: u32, out: *mut i32,
) -> BOOL {
    if flags & 8 != 0 { return gdi32::GetCharWidthI(hdc, first, last, chars, out); }
    if chars.is_null() {
        return if flags & 2 != 0 { gdi32::GetCharWidthW(hdc, first, last, out) }
            else { gdi32::GetCharWidthFloatW(hdc, first, last, out.cast()) };
    }
    gdi32::character_list_widths(hdc, chars, last, flags & 2 == 0, out)
}

pub unsafe extern "win64" fn NtGdiGradientFill(
    hdc: usize, vertices: *const u8, vertex_count: u32,
    mesh: *const u32, primitive_count: u32, mode: u32,
) -> BOOL {
    crate::misc::gdi32::GdiGradientFill(hdc, vertices, vertex_count, mesh, primitive_count, mode)
}

// Darwin packs adjacent 32-bit stack arguments. The Win64 dispatcher
// supplies a separate eight-byte slot for each width, height and operation.
mod blit {
    use super::*;

    pub unsafe extern "win64" fn NtGdiBitBlt(
        hdc_dst: usize,
        x_dst: i32,
        y_dst: i32,
        width: i32,
        height: i32,
        hdc_src: usize,
        x_src: i32,
        y_src: i32,
        rop: u32,
        _bk_color: u32,
        _fl: u32,
    ) -> BOOL {
        gdi32::BitBlt(hdc_dst, x_dst, y_dst, width, height, hdc_src, x_src, y_src, rop)
    }

    pub unsafe extern "win64" fn NtGdiTransparentBlt(
        dst: usize, x: i32, y: i32, cx: i32, cy: i32, src: usize,
        x1: i32, y1: i32, w1: i32, h1: i32, key: u32,
    ) -> BOOL {
        crate::misc::gdi32::GdiTransparentBlt(dst, x, y, cx, cy, src, x1, y1, w1, h1, key)
    }

    pub unsafe extern "win64" fn NtGdiStretchBlt(
        hdc_dst: usize,
        x_dst: i32,
        y_dst: i32,
        w_dst: i32,
        h_dst: i32,
        hdc_src: usize,
        x_src: i32,
        y_src: i32,
        w_src: i32,
        h_src: i32,
        rop: u32,
        _bk_color: u32,
    ) -> BOOL {
        gdi32::StretchBlt(
            hdc_dst, x_dst, y_dst, w_dst, h_dst, hdc_src, x_src, y_src, w_src, h_src, rop,
        )
    }

    pub unsafe extern "win64" fn NtGdiAlphaBlend(
        hdc_dst: usize,
        x_dst: i32,
        y_dst: i32,
        w_dst: i32,
        h_dst: i32,
        hdc_src: usize,
        x_src: i32,
        y_src: i32,
        w_src: i32,
        h_src: i32,
        blend_fn: u32,
        _xform: HANDLE,
    ) -> BOOL {
        gdi32::GdiAlphaBlend(
            hdc_dst, x_dst, y_dst, w_dst, h_dst, hdc_src, x_src, y_src, w_src, h_src, blend_fn,
        )
    }
}
pub use blit::{NtGdiBitBlt, NtGdiTransparentBlt};
crate::win64_bridge!(fn NtGdiBitBlt(usize, i32, i32, i32, i32, usize, i32, i32, u32, u32, u32) -> BOOL);
crate::win64_bridge!(fn NtGdiTransparentBlt(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32) -> BOOL);
pub use blit::{NtGdiStretchBlt, NtGdiAlphaBlend};
crate::win64_bridge!(fn NtGdiStretchBlt(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32, u32) -> BOOL);
crate::win64_bridge!(fn NtGdiAlphaBlend(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32, HANDLE) -> BOOL);

pub unsafe extern "win64" fn NtGdiPatBlt(
    hdc: usize,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    rop: u32,
) -> BOOL {
    gdi32::PatBlt(hdc, left, top, width, height, rop)
}

pub unsafe extern "win64" fn NtGdiRectangle(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> BOOL {
    gdi32::Rectangle(hdc, left, top, right, bottom)
}

pub unsafe extern "win64" fn NtGdiGetDeviceCaps(hdc: usize, cap: i32) -> i32 {
    gdi32::GetDeviceCaps(hdc, cap)
}

pub unsafe extern "win64" fn NtGdiSelectBitmap(hdc: usize, handle: usize) -> usize {
    gdi32::SelectObject(hdc, handle)
}

pub unsafe extern "win64" fn NtGdiSelectBrush(hdc: usize, handle: usize) -> usize {
    gdi32::SelectObject(hdc, handle)
}

pub unsafe extern "win64" fn NtGdiSelectFont(hdc: usize, handle: usize) -> usize {
    gdi32::SelectObject(hdc, handle)
}

pub unsafe extern "win64" fn NtGdiSelectPen(hdc: usize, handle: usize) -> usize {
    gdi32::SelectObject(hdc, handle)
}

pub unsafe extern "win64" fn NtGdiExtTextOutW(
    hdc: usize,
    x: i32,
    y: i32,
    flags: u32,
    rect: *const RECT,
    str_w: LPCWSTR,
    count: u32,
    dx: *const i32,
    _cp: u32,
) -> BOOL {
    gdi32::ExtTextOutW(hdc, x, y, flags, rect.cast(), str_w, count, dx)
}

pub unsafe extern "win64" fn NtGdiGetTextExtentExW(
    hdc: usize,
    str_w: LPCWSTR,
    count: i32,
    max_ext: i32,
    nfit: *mut i32,
    dxs: *mut i32,
    size: *mut GdiSize,
    flags: u32,
) -> BOOL {
    if flags != 0 {
        gdi32::GetTextExtentExPointI(hdc, str_w, count, max_ext, nfit, dxs, size)
    } else {
        gdi32::GetTextExtentExPointW(hdc, str_w, count, max_ext, nfit, dxs, size)
    }
}

pub unsafe extern "win64" fn NtGdiGetGlyphIndicesW(
    hdc: usize, text: LPCWSTR, count: i32, glyphs: *mut u16, flags: u32,
) -> u32 {
    gdi32::GetGlyphIndicesW(hdc, text, count, glyphs, flags)
}

pub unsafe extern "win64" fn NtGdiGetTextFaceW(
    hdc: usize, count: i32, name: *mut u16, _alias: BOOL,
) -> i32 {
    gdi32::GetTextFaceW(hdc, count, name)
}

pub unsafe extern "win64" fn NtGdiGetTextMetricsW(
    hdc: usize,
    metrics: *mut TEXTMETRICW,
    _flags: u32,
) -> BOOL {
    gdi32::GetTextMetricsW(hdc, metrics)
}

pub unsafe extern "win64" fn NtGdiCreateSolidBrush(color: u32, _brush: usize) -> usize {
    gdi32::CreateSolidBrush(color)
}

pub unsafe extern "win64" fn NtGdiCreateHatchBrushInternal(
    style: i32,
    color: u32,
    _pen: BOOL,
) -> usize {
    gdi32::CreateHatchBrush(style, color)
}

pub unsafe extern "win64" fn NtGdiCreatePen(
    style: i32,
    width: i32,
    color: u32,
    _brush: usize,
) -> usize {
    gdi32::CreatePen(style, width, color)
}

pub unsafe extern "win64" fn NtGdiHfontCreate(
    logfont: *const u8,
    _unk2: u32,
    _unk3: u32,
    _unk4: u32,
    _data: *mut c_void,
) -> usize {
    gdi32::CreateFontIndirectW(logfont)
}

pub unsafe extern "win64" fn NtGdiGetStockObject(index: i32) -> usize {
    gdi32::GetStockObject(index)
}

pub unsafe extern "win64" fn NtGdiSetPixel(hdc: usize, x: i32, y: i32, color: u32) -> u32 {
    gdi32::SetPixel(hdc, x, y, color)
}

pub unsafe extern "win64" fn NtGdiGetPixel(hdc: usize, x: i32, y: i32) -> u32 {
    gdi32::GetPixel(hdc, x, y)
}

pub unsafe extern "win64" fn NtGdiGetDIBitsInternal(
    hdc: usize,
    hbm: usize,
    startscan: u32,
    lines: u32,
    bits: *mut u8,
    bmi: *mut u8,
    usage: u32,
    _max_bits: u32,
    _max_info: u32,
) -> i32 {
    gdi32::GetDIBits(hdc, hbm, startscan, lines, bits, bmi, usage)
}

pub unsafe extern "win64" fn NtGdiSetBitmapBits(hbm: usize, count: i32, bits: *const u8) -> i32 {
    if count < 0 {
        return 0;
    }
    gdi32::SetBitmapBits(hbm, count as u32, bits)
}

pub unsafe extern "win64" fn NtGdiExtGetObjectW(handle: usize, count: i32, buf: *mut u8) -> i32 {
    gdi32::GetObjectW(handle, count, buf)
}

pub unsafe extern "win64" fn NtGdiAddFontMemResourceEx(
    ptr: *const u8,
    size: u32,
    dv: *const u8,
    _dv_size: u32,
    count: *mut u32,
) -> usize {
    gdi32::AddFontMemResourceEx(ptr, size, dv, count)
}

pub unsafe extern "win64" fn NtGdiRemoveFontMemResourceEx(handle: usize) -> BOOL {
    gdi32::RemoveFontMemResourceEx(handle)
}

// ===========================================================================
// NtGdi* — Regions & Clipping
// ===========================================================================

pub unsafe extern "win64" fn NtGdiCreateRectRgn(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> usize {
    gdi32::CreateRectRgn(left, top, right, bottom)
}

pub unsafe extern "win64" fn NtGdiCreateEllipticRgn(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> usize {
    gdi32::CreateEllipticRgn(left, top, right, bottom)
}

pub unsafe extern "win64" fn NtGdiCreateRoundRectRgn(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    width: i32,
    height: i32,
) -> usize {
    gdi32::CreateRoundRectRgn(left, top, right, bottom, width, height)
}

pub unsafe extern "win64" fn NtGdiSetRectRgn(
    hrgn: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> BOOL {
    gdi32::SetRectRgn(hrgn, left, top, right, bottom)
}

pub unsafe extern "win64" fn NtGdiCombineRgn(
    dest: usize,
    src1: usize,
    src2: usize,
    mode: i32,
) -> i32 {
    gdi32::CombineRgn(dest, src1, src2, mode)
}

pub unsafe extern "win64" fn NtGdiEqualRgn(hrgn1: usize, hrgn2: usize) -> BOOL {
    gdi32::EqualRgn(hrgn1, hrgn2)
}

pub unsafe extern "win64" fn NtGdiOffsetRgn(hrgn: usize, dx: i32, dy: i32) -> i32 {
    gdi32::OffsetRgn(hrgn, dx, dy)
}

pub unsafe extern "win64" fn NtGdiPtInRegion(hrgn: usize, x: i32, y: i32) -> BOOL {
    gdi32::PtInRegion(hrgn, x, y)
}

pub unsafe extern "win64" fn NtGdiRectInRegion(hrgn: usize, rect: *const GdiRect) -> BOOL {
    gdi32::RectInRegion(hrgn, rect)
}

pub unsafe extern "win64" fn NtGdiGetRgnBox(hrgn: usize, rect: *mut GdiRect) -> i32 {
    gdi32::GetRgnBox(hrgn, rect)
}

pub unsafe extern "win64" fn NtGdiGetRegionData(
    hrgn: usize,
    count: u32,
    data: *mut u8,
) -> u32 {
    gdi32::GetRegionData(hrgn, count, data)
}

pub unsafe extern "win64" fn NtGdiExtSelectClipRgn(hdc: usize, hrgn: usize, mode: i32) -> i32 {
    gdi32::ExtSelectClipRgn(hdc, hrgn, mode)
}

pub unsafe extern "win64" fn NtGdiGetRandomRgn(hdc: usize, hrgn: usize, code: i32) -> i32 {
    let base = code & 0xFFFF;
    if base == CLIPRGN || base == SYSRGN {
        gdi32::GetClipRgn(hdc, hrgn)
    } else {
        0
    }
}

pub unsafe extern "win64" fn NtGdiGetAppClipBox(hdc: usize, rect: *mut GdiRect) -> i32 {
    gdi32::GetClipBox(hdc, rect)
}

pub unsafe extern "win64" fn NtGdiIntersectClipRect(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> i32 {
    gdi32::IntersectClipRect(hdc, left, top, right, bottom)
}

pub unsafe extern "win64" fn NtGdiExcludeClipRect(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> i32 {
    gdi32::ExcludeClipRect(hdc, left, top, right, bottom)
}

// ===========================================================================
// NtGdi* — Transforms, Mapping Modes, DC Properties, Gamma & Pixel Format
// ===========================================================================

pub unsafe extern "win64" fn NtGdiModifyWorldTransform(
    hdc: usize,
    xform: *const XFORM,
    mode: u32,
) -> BOOL {
    gdi32::ModifyWorldTransform(hdc, xform, mode)
}

pub unsafe extern "win64" fn NtGdiCombineTransform(
    out: *mut XFORM,
    x1: *const XFORM,
    x2: *const XFORM,
) -> BOOL {
    gdi32::CombineTransform(out, x1, x2)
}

pub unsafe extern "win64" fn NtGdiTransformPoints(
    hdc: usize,
    points_in: *const GdiPoint,
    points_out: *mut GdiPoint,
    count: i32,
    mode: u32,
) -> BOOL {
    if points_in.is_null() || points_out.is_null() || count < 0 {
        return FALSE;
    }
    if points_in != points_out as *const GdiPoint && count > 0 {
        std::ptr::copy(
            points_in as *const u8,
            points_out as *mut u8,
            (count as usize) * std::mem::size_of::<GdiPoint>(),
        );
    }
    match mode {
        NTGDI_LP_TO_DP | NTGDI_LP_TO_DP_RAW => gdi32::LPtoDP(hdc, points_out, count),
        NTGDI_DP_TO_LP => gdi32::DPtoLP(hdc, points_out, count),
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn NtGdiGetAndSetDCDword(
    hdc: usize,
    method: u32,
    value: u32,
    result: *mut u32,
) -> BOOL {
    let prev = match method {
        NTGDI_SET_MAP_MODE => gdi32::SetMapMode(hdc, value as i32) as u32,
        NTGDI_SET_BK_COLOR => gdi32::SetBkColor(hdc, value),
        NTGDI_SET_BK_MODE => gdi32::SetBkMode(hdc, value as i32) as u32,
        NTGDI_SET_TEXT_COLOR => gdi32::SetTextColor(hdc, value),
        NTGDI_SET_GRAPHICS_MODE => gdi32::SetGraphicsMode(hdc, value as i32) as u32,
        _ => return FALSE,
    };
    if !result.is_null() {
        std::ptr::write_unaligned(result, prev);
    }
    TRUE
}

pub unsafe extern "win64" fn NtGdiGetDCDword(hdc: usize, method: u32, result: *mut u32) -> BOOL {
    if result.is_null() {
        return FALSE;
    }
    let val = match method {
        NTGDI_GET_GRAPHICS_MODE => gdi32::GetGraphicsMode(hdc) as u32,
        NTGDI_GET_IS_MEM_DC => (gdi32::GetObjectType(hdc) == OBJ_MEMDC) as u32,
        _ => 0,
    };
    std::ptr::write_unaligned(result, val);
    TRUE
}

pub unsafe extern "win64" fn NtGdiGetDCPoint(
    hdc: usize,
    _method: u32,
    result: *mut GdiPoint,
) -> BOOL {
    if result.is_null() {
        return FALSE;
    }
    gdi32::GetViewportOrgEx(hdc, result)
}

pub unsafe extern "win64" fn NtGdiScaleWindowExtEx(
    hdc: usize,
    xn: i32,
    xd: i32,
    yn: i32,
    yd: i32,
    size: *mut GdiSize,
) -> BOOL {
    gdi32::ScaleWindowExtEx(hdc, xn, xd, yn, yd, size)
}

pub unsafe extern "win64" fn NtGdiScaleViewportExtEx(
    hdc: usize,
    xn: i32,
    xd: i32,
    yn: i32,
    yd: i32,
    size: *mut GdiSize,
) -> BOOL {
    gdi32::ScaleViewportExtEx(hdc, xn, xd, yn, yd, size)
}

pub unsafe extern "win64" fn NtGdiComputeXformCoefficients(hdc: usize) -> BOOL {
    (gdi32::GetMapMode(hdc) != 0) as BOOL
}

pub unsafe extern "win64" fn NtGdiGetDeviceGammaRamp(hdc: usize, ptr: *mut u16) -> BOOL {
    gdi32::GetDeviceGammaRamp(hdc, ptr)
}

pub unsafe extern "win64" fn NtGdiSetDeviceGammaRamp(hdc: usize, ptr: *const u16) -> BOOL {
    gdi32::SetDeviceGammaRamp(hdc, ptr)
}

pub unsafe extern "win64" fn NtGdiFlush() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn NtGdiCancelDC(_hdc: usize) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn NtGdiSwapBuffers(hdc: usize) -> BOOL {
    gdi32::SwapBuffers(hdc)
}

pub unsafe extern "win64" fn NtGdiSetPixelFormat(hdc: usize, format: i32) -> BOOL {
    gdi32::SetPixelFormat(hdc, format, std::ptr::null())
}

pub unsafe extern "win64" fn NtGdiDescribePixelFormat(
    hdc: usize,
    _format: i32,
    _size: u32,
    pfd: *const u8,
) -> i32 {
    gdi32::ChoosePixelFormat(hdc, pfd)
}

pub unsafe extern "win64" fn NtGdiOpenDCW(
    device: *const UnicodeString,
    devmode: *const u8,
    _output: *const UnicodeString,
    _type: u32,
    _is_display: BOOL,
    _hspool: HANDLE,
    _driver_info: *mut c_void,
    _pdev: *mut c_void,
) -> usize {
    let dev_w = read_unicode_string(device);
    let ptr = dev_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    gdi32::CreateDCW(ptr, ptr, std::ptr::null(), devmode)
}

pub unsafe extern "win64" fn NtUserGetProcessUIContextInformation(
    process: HANDLE,
    info: *mut ProcessUiContextInformation,
) -> BOOL {
    if info.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let valid_process = crate::kernel32::process::is_self(process)
        || crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(process).is_some();
    if !valid_process {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    std::ptr::write_unaligned(
        info,
        ProcessUiContextInformation {
            process_ui_context: PROCESS_UICONTEXT_DESKTOP,
            flags: PROCESS_UIF_NONE,
        },
    );
    TRUE
}

pub unsafe extern "win64" fn GetProcessUIContextInformation(
    process: HANDLE,
    info: *mut ProcessUiContextInformation,
) -> BOOL {
    NtUserGetProcessUIContextInformation(process, info)
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenAdapterFromLuid(_params: *mut c_void) -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntuser_quit_reports_success_and_posts_exit_code() {
        // Use a fresh Win32 queue and avoid consuming another test's messages.
        std::thread::spawn(|| unsafe {
            let mut msg = MSG::default();
            assert_eq!(NtUserPostQuitMessage(0x1234), TRUE);
            assert_eq!(NtUserPeekMessage(&mut msg, std::ptr::null_mut(), 0, 0, message::PM_REMOVE), TRUE);
            assert_eq!(msg.message, crate::user32::wm::QUIT);
            assert_eq!(msg.wparam, 0x1234);
            assert!(!message::has_pending_quit());
        }).join().unwrap();
    }

    #[test]
    fn win32u_gdi_dc_bitmap_bitblt_and_region_roundtrip() {
        unsafe {
            let dc1 = NtGdiCreateCompatibleDC(0);
            let dc2 = NtGdiCreateCompatibleDC(0);
            assert_ne!(dc1, 0);
            assert_ne!(dc2, 0);

            let bmp1 = NtGdiCreateCompatibleBitmap(dc1, 8, 8);
            let bmp2 = NtGdiCreateCompatibleBitmap(dc2, 8, 8);
            assert_ne!(bmp1, 0);
            assert_ne!(bmp2, 0);
            let old1 = NtGdiSelectBitmap(dc1, bmp1);
            let old2 = NtGdiSelectBitmap(dc2, bmp2);
            assert_ne!(old1, 0);
            assert_ne!(old2, 0);

            let color = 0x0011_2233u32;
            NtGdiSetPixel(dc1, 2, 3, color);
            assert_eq!(NtGdiGetPixel(dc1, 2, 3), color);
            assert_eq!(
                NtGdiBitBlt(dc2, 0, 0, 8, 8, dc1, 0, 0, 0x00CC_0020, 0, 0),
                TRUE
            );
            assert_eq!(NtGdiGetPixel(dc2, 2, 3), color);

            // Regions & CombineRgn
            let r1 = NtGdiCreateRectRgn(0, 0, 10, 10);
            let r2 = NtGdiCreateRectRgn(5, 5, 15, 15);
            let dst = NtGdiCreateRectRgn(0, 0, 0, 0);
            assert_ne!(r1, 0);
            assert_ne!(r2, 0);
            assert_ne!(dst, 0);
            assert_ne!(NtGdiCombineRgn(dst, r1, r2, 1), 0); // RGN_AND
            let mut box_rc = GdiRect::default();
            assert_ne!(NtGdiGetRgnBox(dst, &mut box_rc), 0);
            assert_eq!(box_rc, GdiRect { left: 5, top: 5, right: 10, bottom: 10 });
            assert_eq!(NtGdiPtInRegion(dst, 7, 7), TRUE);
            assert_eq!(NtGdiPtInRegion(dst, 2, 2), FALSE);

            // Brush, Pen, DeviceCaps, ExtTextOutW
            let br = NtGdiCreateSolidBrush(0x00FF_0000, 0);
            let pen = NtGdiCreatePen(0, 1, 0x0000_FF00, 0);
            assert_ne!(br, 0);
            assert_ne!(pen, 0);
            assert!(NtGdiGetDeviceCaps(dc1, 88) > 0); // LOGPIXELSX
            let hello = crate::strings::to_wide_z("Hi");
            assert_eq!(
                NtGdiExtTextOutW(dc1, 0, 0, 0, std::ptr::null(), hello.as_ptr(), 2, std::ptr::null(), 0),
                TRUE
            );

            assert_eq!(NtGdiSelectBitmap(dc1, old1), bmp1);
            assert_eq!(NtGdiSelectBitmap(dc2, old2), bmp2);
            assert_eq!(NtGdiDeleteObjectApp(br), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(pen), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(r1), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(r2), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(dst), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(bmp1), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(bmp2), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(dc1), TRUE);
            assert_eq!(NtGdiDeleteObjectApp(dc2), TRUE);
        }
    }

    #[test]
    fn win32u_ntuser_metrics_calls_and_keyboard() {
        unsafe {
            let cx = NtUserGetSystemMetrics(SM_CXSCREEN);
            let cy = NtUserGetSystemMetrics(SM_CYSCREEN);
            assert!(cx > 0 && cy > 0);
            assert_eq!(
                NtUserCallOneParam(SM_CXSCREEN as usize, NTUSER_CALL_ONE_PARAM_GET_SYSTEM_METRICS) as i32,
                cx
            );
            let mut primary = RECT::default();
            assert_eq!(
                NtUserCallOneParam(
                    &mut primary as *mut RECT as usize,
                    NTUSER_CALL_ONE_PARAM_GET_PRIMARY_MONITOR_RECT
                ),
                1
            );
            assert_eq!(primary.right, cx);
            assert_eq!(primary.bottom, cy);

            assert_ne!(NtUserCallNoParam(NTUSER_CALL_NO_PARAM_GET_DESKTOP_WINDOW), 0);
            assert_ne!(NtUserCallNoParam(NTUSER_CALL_NO_PARAM_GET_DIALOG_BASE_UNITS), 0);

            let mut kbd = [0u8; 256];
            assert_eq!(NtUserGetKeyboardState(kbd.as_mut_ptr()), TRUE);
            let _ = NtUserGetKeyState(0x41);
            let _ = NtUserGetAsyncKeyState(0x41);

            let mut pt = POINT::default();
            assert_eq!(NtUserGetCursorPos(&mut pt), TRUE);

            let dc = NtUserGetDC(std::ptr::null_mut());
            assert_ne!(dc, 0);
            assert_eq!(NtUserReleaseDC(std::ptr::null_mut(), dc), 1);

            // Caret pos roundtrip (unaligned buffer check)
            assert_eq!(NtUserSetCaretPos(17, 29), TRUE);
            let mut raw = [0u8; 16];
            let unaligned_pt = raw.as_mut_ptr().add(1) as *mut POINT;
            assert_eq!(NtUserGetCaretPos(unaligned_pt), TRUE);
            assert_eq!(std::ptr::read_unaligned(unaligned_pt), POINT { x: 17, y: 29 });
        }
    }

    #[test]
    fn exports_present_in_win32u_table() {
        for sym in [
            "NtUserGetDC",
            "NtUserReleaseDC",
            "NtUserGetMessage",
            "NtUserPeekMessage",
            "NtUserDestroyWindow",
            "NtUserShowWindow",
            "NtUserMoveWindow",
            "NtUserGetKeyState",
            "NtUserGetAsyncKeyState",
            "NtUserGetKeyboardState",
            "NtUserGetCursorPos",
            "NtUserSetCursorPos",
            "NtUserGetForegroundWindow",
            "NtUserGetWindowThread",
            "NtUserGetSystemMetrics",
            "NtUserSystemParametersInfo",
            "NtUserCallNoParam",
            "NtUserCallOneParam",
            "NtGdiCreateCompatibleDC",
            "NtGdiDeleteObjectApp",
            "NtGdiCreateCompatibleBitmap",
            "NtGdiCreateDIBSection",
            "NtGdiBitBlt",
            "NtGdiGetDeviceCaps",
            "NtGdiSelectBitmap",
            "NtGdiExtTextOutW",
            "NtGdiCreateSolidBrush",
            "NtGdiCreatePen",
            "NtGdiCreateRectRgn",
            "NtGdiCombineRgn",
            "NtUserGetProcessUIContextInformation",
            "GetProcessUIContextInformation",
        ] {
            assert!(crate::lookup("win32u.dll", sym).is_some(), "missing win32u!{sym}");
        }
        assert!(
            crate::lookup("user32.dll", "GetProcessUIContextInformation").is_some(),
            "missing user32!GetProcessUIContextInformation"
        );
        assert!(
            crate::lookup_ordinal("win32u.dll", 2521).is_some(),
            "missing win32u ordinal #2521"
        );
        assert!(
            crate::lookup_ordinal("ext-ms-win-ntuser-uicontext-ext-l1-1-0.dll", 2521).is_some(),
            "missing ext-ms-win-ntuser-uicontext-ext-l1-1-0!#2521"
        );
    }

    #[test]
    fn process_ui_context_information_desktop_and_validation() {
        unsafe {
            let cur = crate::kernel32::process::GetCurrentProcess();

            // Null info -> FALSE + ERROR_INVALID_PARAMETER
            crate::teb::set_last_error(0);
            assert_eq!(GetProcessUIContextInformation(cur, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Invalid/null process handle -> FALSE + ERROR_INVALID_HANDLE
            let mut info = ProcessUiContextInformation {
                process_ui_context: 99,
                flags: 99,
            };
            crate::teb::set_last_error(0);
            assert_eq!(GetProcessUIContextInformation(std::ptr::null_mut(), &mut info), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(info.process_ui_context, 99);

            crate::teb::set_last_error(0);
            assert_eq!(GetProcessUIContextInformation(0x1234usize as HANDLE, &mut info), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Current process -> TRUE, desktop UI context, no restrictions
            assert_eq!(GetProcessUIContextInformation(cur, &mut info), TRUE);
            assert_eq!(
                info,
                ProcessUiContextInformation {
                    process_ui_context: PROCESS_UICONTEXT_DESKTOP,
                    flags: PROCESS_UIF_NONE,
                }
            );

            // Unaligned guest output buffer works safely via ordinal thunk pointer
            let fn_ptr = crate::lookup_ordinal("ext-ms-win-ntuser-uicontext-ext-l1-1-0.dll", 2521)
                .expect("ordinal #2521 must resolve");
            let ord_fn: unsafe extern "win64" fn(HANDLE, *mut ProcessUiContextInformation) -> BOOL =
                std::mem::transmute(fn_ptr);
            let mut raw = [0xAAu8; 16];
            let unaligned = raw.as_mut_ptr().add(1) as *mut ProcessUiContextInformation;
            assert_eq!(ord_fn(cur, unaligned), TRUE);
            assert_eq!(
                std::ptr::read_unaligned(unaligned),
                ProcessUiContextInformation {
                    process_ui_context: PROCESS_UICONTEXT_DESKTOP,
                    flags: PROCESS_UIF_NONE,
                }
            );
        }
    }
}
