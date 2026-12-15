//! Guest-local Win64 `win32u.dll` Shell Window Management (SWM) live resize
//! tracking syscall (`win32u::moves294`) and `WM_SHELLWINDOWMANAGEMENTCALLOUT`
//! (`0x0341`) size-starting cooperation bridge.
//!
//! # Implemented export (1 `win32u.dll` syscall, plus `user32` ordinal `#2585` forward)
//! - `win32u!NtUserUpdateWindowTrackingInfo(hwnd: HWND, max_size: *const SIZE, min_size: *const SIZE) -> BOOL`
//!   (direct target of `user32.dll` ordinal-only `#2585` `UpdateWindowTrackingInfo`):
//!   - Validates `hwnd` via `ValidateHwnd` (`ERROR_INVALID_WINDOW_HANDLE = 1400`),
//!     silently rejecting `FNID_DESKTOP (0x29d)` and `FNID_MESSAGEWND (0x29f)`
//!     without modifying `LastError`.
//!   - Enforces `IsShellParticipatesInSizing(pwnd)`: desktop SWM behavior `0x40`
//!     enabled, `0x08` disabled, live SWM callout window registered, and `hwnd`
//!     currently in an active single-edge mouse resize drag whose
//!     `WM_SHELLWINDOWMANAGEMENTCALLOUT (0x0341)` (`message_type = 2`) callout
//!     returned `1` with `out_participates != 0` (`ERROR_INVALID_STATE = 5023`).
//!   - Enforces shell-process ownership + `IAMThreadAccessGranted`
//!     (`ERROR_ACCESS_DENIED = 5`).
//!   - Reads `*max_size` and `*min_size` under SEH semantics (unmapped/null
//!     pointer returns `FALSE` without modifying `LastError`), validates
//!     `max.cx > 0 && max.cy > 0 && min.cx > 0 && min.cy > 0 && max.cx >= min.cx
//!     && max.cy >= min.cy` (`ERROR_INVALID_PARAMETER = 87`), transforms from
//!     callout (monitor) DPI into target window DPI (`TransformWindowTrackInfo`,
//!     direction `1`), rejects monitor changes (`hmonCurrent != hmonStart`) or
//!     `max` exceeding the monitor work area without modifying `LastError`, and
//!     monotonically tightens the live `user32::window::nonclient` drag's
//!     `ptMaxTrack` (`min`) and `ptMinTrack` (`max`) bounds while preserving
//!     `LastError`.
//!
//! # Withheld candidates (verified retail x64 PE/PDB evidence)
//! - `win32u!NtUserInternalStartMoveSize` / `user32!InternalStartMoveSize` (`#2686`):
//!   verified in Windows 11 `10.0.26100.863` `win32kfull.sys` (`0x2a2120..0x2a2220`,
//!   PDB `AD4A432B6CF0B6268BFD5143A39F4EFA1`) and `user32.dll` `10.0.26100.712`
//!   (`#2686`, `0x73d10`, `jmp [win32u!NtUserInternalStartMoveSize]`): takes 1
//!   argument (`HWND`), validates `hwnd`, logs WPP `0x56`, unconditionally sets
//!   `ERROR_INVALID_STATE (0x139f)`, and always returns `FALSE`. In `10.0.26100.7019`
//!   (`0x295e30`) and `10.0.28000.1761` (`0x2afa20`), `#2686` was renamed to
//!   `NtUserEnterMoveSizeLoop(HWND, POINT, UINT)` / `user32!EnterMoveSizeLoop`
//!   with a different 3-argument ABI. Withheld to avoid a failure-only export or
//!   an ABI mismatch against `InternalStartMoveSize`.
//! - `win32u!NtUserRequestMoveSizeOperation`:
//!   verified in Windows 10 `10.0.19041` `win32kfull.sys` (`0x2012e0..0x20140c`,
//!   PDB `EEB95C9DABEA359AD2AAC0227B24AF701`; removed in Windows 11 `22000+`):
//!   calls `win32kbase!IsDesktopApp(gptiCurrent->ppi)` (`test byte [ppi+0x328], 0x30; sete al`)
//!   and rejects every Win32 desktop process with `ERROR_ACCESS_DENIED (5)` before
//!   checking cross-queue `CoreWindow` capture (`CompositeAppHasForeground`) and
//!   posting kernel `QEVENT 0x1a`. Withheld because `win32-rt` only runs desktop
//!   Win32 guest processes, making it failure-only.
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA1`), corroborated in `10.0.22000.194`
//!   (`0x202660`), `10.0.26100.7019` (`0x2a3140`), and `10.0.19041` (`0x204500`):
//!   - `NtUserUpdateWindowTrackingInfo` (`0x2a9660..0x2a97eb`, SEH scope
//!     `0x2a972c..0x2a9754` -> filter `0x33605d` -> `0x2a97bb`).
//!   - `IsShellParticipatesInSizing` (`0x7e850..0x7e8b3`):
//!     `BehaviorEnabled(0x40) && !BehaviorEnabled(0x08) && pMoveSizeData != NULL
//!     && pMoveSizeData->spwnd == pwnd && pMoveSizeData+0x13c != 0`.
//!   - `xxxQueryShellForSizeCooperation` (`0x2aeddc..0x2af0fc`, called from
//!     `xxxMoveSize` `0x769ce -> 0x7766c`): skips keyboard drags
//!     (`pMoveSizeData+0xc8 & 2`), accepts single edges `cmd in {1, 2, 3, 6}`,
//!     checks `!BehaviorEnabled(0x08)` and `WindowSubjectToBehavior(pwnd, 0x40, ...)`
//!     (arranged windows via `pwnd+0x178 & 0x4000000`), and invokes
//!     `CallShell::xxxWindowSizeStartingHandler(pwnd, cmd + 9)`.
//!   - `CallShell::xxxWindowSizeStartingHandler` (`0x2c60d8..0x2c6291`) ->
//!     `0x188a78`: sends `WM_SHELLWINDOWMANAGEMENTCALLOUT (0x0341)` (`wParam = 0`,
//!     `lParam = &0x68-byte info`) to `rpdesk->spwndSwmCallout`; if return == `1`,
//!     stores `+0x28` to `MOVESIZEDATA+0x138` and `+0x2c` to `MOVESIZEDATA+0x13c`.
//!   - `ShellWindowManagement::TransformWindowTrackInfo` (`0x2c5690..0x2c57bf`):
//!     scales `max` and `min` via `EngMulDiv(val, window_dpi, monitor_dpi)` when
//!     DPIs differ.
//!   - `UpdateSizeTrackingInfo` (`0x2aff0c..0x2affbf`, `22000` `0x212624`):
//!     checks `hmonCurrent == hmonStart`, `max.cx <= work_w && max.cy <= work_h`,
//!     and clamps `ptMaxTrack = min(ptMaxTrack, max)`, `ptMinTrack = max(ptMinTrack, min)`.
//! - Windows 11 `10.0.26100.712` (`0x74840`) / `10.0.28000.1516` (`0x75ac0`)
//!   `user32.dll` ordinal-only `#2585`:
//!   direct `jmp [win32u.dll!NtUserUpdateWindowTrackingInfo]`.
//!
//! # Lock ordering
//! Lock the window table, IAM, then the live drag. Release all three
//! before calling the shell or querying monitor geometry.

use crate::kernel32::{memory, process};
use crate::misc::gdi32::SIZE;
use crate::types::{err, BOOL, FALSE, HWND};
use crate::user32::{e, message, monitor, set_error, window, LPARAM, POINT, RECT};
use super::iam284::with_sizing_callout;

/// `ERROR_INVALID_STATE` (`0x139F`).
const ERROR_INVALID_STATE: u32 = 5023;
/// Kernel-to-shell SWM arrangement/sizing callout window message (`0x0341`).
const WM_SHELLWINDOWMANAGEMENTCALLOUT: u32 = 0x0341;
/// `CallShell::xxxWindowSizeStartingHandler` message subtype (`+0x08 = 2`).
const SWM_CALLOUT_WINDOW_SIZE_STARTING: u32 = 2;
/// `MONITOR_DEFAULTTONEAREST`.
const MONITOR_DEFAULTTONEAREST: u32 = 2;

/// Wire payload delivered in `lParam` of `WM_SHELLWINDOWMANAGEMENTCALLOUT` (`0x0341`),
/// matching `win32kfull!CallShell::xxxWindowSizeStartingHandler` (`10.0.26100.863`
/// RVA `0x2c60d8`) and `user32!__fnSHELLWINDOWMANAGEMENTCALLOUT` (`0x615c0`, `0x68` bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ShellWindowManagementCalloutInfo {
    pub hwnd: HWND,
    pub message_type: u32,
    pub reserved_0c: u32,
    pub rect: RECT,
    pub hit_test: i32,
    pub input_flags: u32,
    pub out_flags: u32,
    pub out_participates: u32,
    pub reserved_30: [u8; 0x38],
}
const _: () = assert!(std::mem::size_of::<ShellWindowManagementCalloutInfo>() == 0x68);

fn mul_div_round(value: i32, numer: i32, denom: i32) -> i32 {
    if denom == 0 {
        return value;
    }
    let prod = i64::from(value) * i64::from(numer);
    let d = i64::from(denom);
    let half = d / 2;
    let rounded = if prod >= 0 {
        (prod + half) / d
    } else {
        (prod - half) / d
    };
    rounded.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn scale_size(sz: SIZE, numer: u32, denom: u32) -> SIZE {
    if numer == 0 || denom == 0 || numer == denom {
        return sz;
    }
    SIZE {
        cx: mul_div_round(sz.cx, numer as i32, denom as i32),
        cy: mul_div_round(sz.cy, numer as i32, denom as i32),
    }
}

fn scale_rect(r: RECT, numer: u32, denom: u32) -> RECT {
    if numer == 0 || denom == 0 || numer == denom {
        return r;
    }
    RECT {
        left: mul_div_round(r.left, numer as i32, denom as i32),
        top: mul_div_round(r.top, numer as i32, denom as i32),
        right: mul_div_round(r.right, numer as i32, denom as i32),
        bottom: mul_div_round(r.bottom, numer as i32, denom as i32),
    }
}

unsafe fn read_guest_size(ptr: *const SIZE) -> Option<SIZE> {
    let addr = ptr as usize;
    if addr == 0
        || addr.checked_add(std::mem::size_of::<SIZE>()).is_none()
        || !memory::guest_io_accessible(addr, std::mem::size_of::<SIZE>(), false)
    {
        return None;
    }
    let mut raw = [0u8; 8];
    if memory::read_guest_io_bytes(ptr.cast::<u8>(), &mut raw).is_err() {
        return None;
    }
    Some(SIZE {
        cx: i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
        cy: i32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
    })
}

/// Nonclient hook matching `win32kfull!xxxQueryShellForSizeCooperation` +
/// `CallShell::xxxWindowSizeStartingHandler` (`10.0.26100.863` RVAs `0x2aeddc`,
/// `0x2c60d8`), invoked from `user32::window::nonclient::begin_drag` right
/// after `WM_ENTERSIZEMOVE` on a resize drag (`edge != 0`).
pub(crate) unsafe fn on_begin_size_drag(
    hwnd: usize,
    drag_id: usize,
    edge: usize,
    keyboard: bool,
) {
    // Retail xxxQueryShellForSizeCooperation (0x2aee02..0x2aeec9):
    // skips keyboard drags and corner resizes; only single edges LEFT(1),
    // RIGHT(2), TOP(3), BOTTOM(6) cooperate with shell sizing.
    if keyboard || !matches!(edge, 1 | 2 | 3 | 6) {
        return;
    }
    let Some((callout_hwnd, generation)) = with_sizing_callout(|h, epoch, _| (h, epoch)) else {
        return;
    };
    if !window::exists(hwnd) || !window::exists(callout_hwnd) {
        return;
    }

    let mut rect = RECT::default();
    if window::GetWindowRect(hwnd as HWND, &mut rect) == FALSE {
        return;
    }
    let start_monitor = monitor::MonitorFromWindow(hwnd as HWND, MONITOR_DEFAULTTONEAREST);
    let window_dpi = window::GetDpiForWindow(hwnd as HWND);
    let monitor_dpi = monitor::dpi_for_window(hwnd);
    let callout_rect = scale_rect(rect, monitor_dpi, window_dpi);

    let mut info = ShellWindowManagementCalloutInfo {
        hwnd: hwnd as HWND,
        message_type: SWM_CALLOUT_WINDOW_SIZE_STARTING,
        reserved_0c: 0,
        rect: callout_rect,
        hit_test: (edge as i32) + 9,
        input_flags: 0,
        out_flags: 0,
        out_participates: 0,
        reserved_30: [0u8; 0x38],
    };

    let res = message::send_message(
        callout_hwnd,
        WM_SHELLWINDOWMANAGEMENTCALLOUT,
        0,
        std::ptr::addr_of_mut!(info) as LPARAM,
    );
    if res != 1 || info.out_participates == 0 {
        return;
    }
    window::with_live_window(hwnd, |w| {
        with_sizing_callout(|h, current, _| {
            if h == callout_hwnd && current == generation {
                window::bind_sizing(w, window::SizingSession { drag_id, start_monitor, generation });
            }
        })
    });
}

/// Tightens the live min/max tracking sizes of a window currently in a
/// shell-cooperating resize drag (`win32kfull!NtUserUpdateWindowTrackingInfo`,
/// `10.0.26100.863` RVA `0x2a9660`, `10.0.22000.194` RVA `0x202660`,
/// `10.0.19041` RVA `0x204500`; direct target of `user32` ordinal `#2585`).
pub unsafe extern "win64" fn NtUserUpdateWindowTrackingInfo(
    hwnd: HWND,
    max_size: *const SIZE,
    min_size: *const SIZE,
) -> BOOL {
    let h = hwnd as usize;
    if h == 0 || !process::job_allows_session_handle(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if h == window::DESKTOP_HWND {
        // Retail 0x2a96af..0x2a96c9 rejects FNID_DESKTOP (0x29d) without
        // modifying LastError.
        return FALSE;
    }
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if w.data().message_only {
        // Retail 0x2a96af..0x2a96c9 rejects FNID_MESSAGEWND (0x29f) without
        // modifying LastError.
        return FALSE;
    }
    // 1. IsShellParticipatesInSizing(pwnd) (0x7e850):
    //    BehaviorEnabled(0x40) && !BehaviorEnabled(0x08) && active cooperating drag.
    let Some(session) = window::sizing_session(&w) else {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    };

    // 2. Shell process ownership + IAMThreadAccessGranted (0x2a9704..0x2a972a).
    match with_sizing_callout(|_, current, granted| (current, granted)) {
        Some((current, true)) if current == session.generation => {}
        Some((current, false)) if current == session.generation => {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        _ => {
            set_error(ERROR_INVALID_STATE);
            return FALSE;
        }
    }

    // 3. SEH-protected user-mode probe & copy of *max_size and *min_size
    //    (0x2a972c..0x2a9754 -> filter 0x33605d -> 0x2a97bb returns FALSE
    //    without modifying LastError).
    let (Some(mut max), Some(mut min)) = (read_guest_size(max_size), read_guest_size(min_size))
    else {
        return FALSE;
    };

    // 4. Positive bounds and max >= min validation (0x2a9754..0x2a977e).
    if max.cx <= 0
        || max.cy <= 0
        || min.cx <= 0
        || min.cy <= 0
        || max.cx < min.cx
        || max.cy < min.cy
    {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    // 5. TransformWindowTrackInfo(pwnd, &max, &min, 1) (0x2c5690):
    //    scale from callout/monitor DPI into target window DPI.
    let window_dpi = window::GetDpiForWindow(hwnd);
    let monitor_dpi = monitor::dpi_for_window(h);
    if window_dpi != 0 && monitor_dpi != 0 && window_dpi != monitor_dpi {
        max = scale_size(max, window_dpi, monitor_dpi);
        min = scale_size(min, window_dpi, monitor_dpi);
    }

    // 6. UpdateSizeTrackingInfo(pwnd, &max, &min) (0x2aff0c, 22000 0x212624):
    //    verify monitor unchanged and max fits within monitor work rect, then
    //    tighten the live nonclient drag limits while preserving LastError.
    let cur_monitor = monitor::MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    if cur_monitor != session.start_monitor {
        return FALSE;
    }

    let work = monitor::work_area_for_window(h);
    let work_size = scale_size(
        SIZE {
            cx: work.right.saturating_sub(work.left),
            cy: work.bottom.saturating_sub(work.top),
        },
        window_dpi,
        monitor_dpi,
    );
    if max.cx > work_size.cx || max.cy > work_size.cy {
        return FALSE;
    }

    window::with_live_window(h, |live| {
        std::ptr::eq(live, &*w) && with_sizing_callout(|_, current, granted| {
            granted && current == session.generation && window::update_drag_track_limits(
                live, session,
                POINT { x: max.cx, y: max.cy },
                POINT { x: min.cx, y: min.cy },
            )
        }).unwrap_or(false)
    }).unwrap_or(false) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::misc::win32u::iam284::{
        NtUserAcquireIAMKey, NtUserEnableIAMAccess, NtUserEnableShellWindowManagementBehavior,
        NtUserRegisterWindowArrangementCallout,
    };
    use crate::types::{LPCWSTR, TRUE};
    use crate::user32::{
        class, cursor, defproc, make_long, misc as u32_misc, register_typed_host_wndproc, wm, ws,
        LRESULT, WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};

    const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    const HTCAPTION: WPARAM = 2;
    const HTRIGHT: WPARAM = 11;
    const HTBOTTOMRIGHT: WPARAM = 17;
    const VK_ESCAPE: WPARAM = 0x1B;
    const VK_RIGHT: WPARAM = 0x27;
    const PAGE_STRIDE: usize = 0x4000;

    static CALLOUT_COUNT: AtomicU32 = AtomicU32::new(0);
    static CALLOUT_LAST_HWND: AtomicUsize = AtomicUsize::new(0);
    static CALLOUT_LAST_TYPE: AtomicU32 = AtomicU32::new(0);
    static CALLOUT_LAST_HIT: AtomicI32 = AtomicI32::new(0);
    static CALLOUT_PARTICIPATE: AtomicBool = AtomicBool::new(true);

    unsafe extern "win64" fn callout_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_SHELLWINDOWMANAGEMENTCALLOUT && lparam != 0 {
            let info = &mut *(lparam as *mut ShellWindowManagementCalloutInfo);
            CALLOUT_COUNT.fetch_add(1, Ordering::AcqRel);
            CALLOUT_LAST_HWND.store(info.hwnd as usize, Ordering::Release);
            CALLOUT_LAST_TYPE.store(info.message_type, Ordering::Release);
            CALLOUT_LAST_HIT.store(info.hit_test, Ordering::Release);
            if CALLOUT_PARTICIPATE.load(Ordering::Acquire) {
                info.out_flags = 1;
                info.out_participates = 1;
                return 1;
            }
            info.out_participates = 0;
            return 0;
        }
        defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn register_class(class_name: &str, wndproc: usize) -> Vec<u16> {
        let cls = wide_z(class_name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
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
        cls
    }

    unsafe fn create_win(
        cls: &[u16],
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
    ) -> HWND {
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            x,
            y,
            w,
            h,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    unsafe fn client_xy(hwnd: HWND, sx: i32, sy: i32) -> LPARAM {
        let mut pt = POINT { x: sx, y: sy };
        assert_eq!(window::ScreenToClient(hwnd, &mut pt), TRUE);
        make_long(pt.x, pt.y)
    }

    unsafe fn snap_left_half(hwnd: HWND) -> RECT {
        let mut before = RECT::default();
        assert_eq!(window::GetWindowRect(hwnd, &mut before), TRUE);
        let mon = monitor::monitor_rect_for_window(hwnd as usize);
        let edge = POINT {
            x: mon.left,
            y: (mon.top + mon.bottom) / 2,
        };
        let edge_client = client_xy(hwnd, edge.x, edge.y);
        let cap_x = before.left + 80;
        let cap_y = before.top + 8;
        message::send_message(hwnd as usize, WM_NCLBUTTONDOWN, HTCAPTION, make_long(cap_x, cap_y));
        message::send_message(hwnd as usize, wm::LBUTTONUP, 0, edge_client);
        assert_eq!(window::IsWindowArranged(hwnd), TRUE);
        let mut after = RECT::default();
        assert_eq!(window::GetWindowRect(hwnd, &mut after), TRUE);
        after
    }

    #[test]
    fn update_window_tracking_info_enforces_gates_and_clamps_live_resize() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            crate::macos::with_single_surface_mode(false, || {
                CALLOUT_COUNT.store(0, Ordering::Release);
                CALLOUT_LAST_HWND.store(0, Ordering::Release);
                CALLOUT_LAST_TYPE.store(0, Ordering::Release);
                CALLOUT_LAST_HIT.store(0, Ordering::Release);
                CALLOUT_PARTICIPATE.store(true, Ordering::Release);

                let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(-4);
                let plain_cls = register_class("moves294_plain_cls", WNDPROC_HANDLE_DEF_WINDOW_W);
                let callout_proc = register_typed_host_wndproc(callout_wndproc);
                let callout_cls = register_class("moves294_callout_cls", callout_proc);

                let shell = create_win(&plain_cls, ws::POPUP, 0, 0, 100, 100, null_mut());
                let callout = create_win(&callout_cls, 0, 0, 0, 0, 0, window::HWND_MESSAGE as HWND);
                let msg_win = create_win(&plain_cls, 0, 0, 0, 0, 0, window::HWND_MESSAGE as HWND);
                let top_style =
                    ws::VISIBLE | ws::CAPTION | ws::THICKFRAME | ws::SYSMENU | ws::MAXIMIZEBOX;
                let target = create_win(&plain_cls, top_style, 80, 80, 360, 260, null_mut());
                assert!(!shell.is_null() && !callout.is_null() && !msg_win.is_null() && !target.is_null());

                let mut max_ok = SIZE { cx: 600, cy: 500 };
                let mut min_ok = SIZE { cx: 200, cy: 200 };

                // 1. Invalid HWND -> ERROR_INVALID_WINDOW_HANDLE (1400).
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(null_mut(), &max_ok, &min_ok), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                set_error(0);
                assert_eq!(
                    NtUserUpdateWindowTrackingInfo(0xDEAD_BEEFu64 as HWND, &max_ok, &min_ok),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                // 2. Desktop & message-only windows silently return FALSE preserving LastError.
                set_error(0x2940_0001);
                assert_eq!(
                    NtUserUpdateWindowTrackingInfo(window::GetDesktopWindow(), &max_ok, &min_ok),
                    FALSE
                );
                assert_eq!(teb::last_error(), 0x2940_0001);

                set_error(0x2940_0002);
                assert_eq!(NtUserUpdateWindowTrackingInfo(msg_win, &max_ok, &min_ok), FALSE);
                assert_eq!(teb::last_error(), 0x2940_0002);

                // 3. Before SWM setup / active cooperating drag -> ERROR_INVALID_STATE (5023).
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max_ok, &min_ok), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

                // 4. Register shell, IAM, SWM callout, and enable SWMB_SIZING_COOPERATION (0x40).
                assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
                let mut iam_key = 0u64;
                assert_eq!(NtUserAcquireIAMKey(&mut iam_key), TRUE);
                assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
                assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);
                assert_eq!(NtUserEnableShellWindowManagementBehavior(0x40, 0x40), TRUE);

                // Non-arranged target resize does not trigger shell cooperation.
                let mut r = RECT::default();
                assert_eq!(window::GetWindowRect(target, &mut r), TRUE);
                let ry = (r.top + r.bottom) / 2;
                message::send_message(target as usize, WM_NCLBUTTONDOWN, HTRIGHT, make_long(r.right - 1, ry));
                assert_eq!(CALLOUT_COUNT.load(Ordering::Acquire), 0);
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max_ok, &min_ok), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
                message::send_message(target as usize, wm::KEYDOWN, VK_ESCAPE, 1);

                // 5. Snap target to left half so IsWindowArranged(target) == TRUE.
                let snapped = snap_left_half(target);
                let work = monitor::work_area_for_window(target as usize);
                let work_w = work.right - work.left;
                let work_h = work.bottom - work.top;
                let half_w = snapped.right - snapped.left;
                let mid_y = (snapped.top + snapped.bottom) / 2;

                // Corner resize (HTBOTTOMRIGHT) does NOT trigger shell cooperation.
                message::send_message(
                    target as usize,
                    WM_NCLBUTTONDOWN,
                    HTBOTTOMRIGHT,
                    make_long(snapped.right - 1, snapped.bottom - 1),
                );
                assert_eq!(CALLOUT_COUNT.load(Ordering::Acquire), 0);
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max_ok, &min_ok), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
                message::send_message(target as usize, wm::KEYDOWN, VK_ESCAPE, 1);

                // Keyboard resize (SC_SIZE + VK_RIGHT) does NOT trigger shell cooperation.
                message::send_message(target as usize, wm::SYSCOMMAND, defproc::SC_SIZE, 0);
                message::send_message(target as usize, wm::KEYDOWN, VK_RIGHT, 1);
                assert_eq!(CALLOUT_COUNT.load(Ordering::Acquire), 0);
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max_ok, &min_ok), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
                message::send_message(target as usize, wm::KEYDOWN, VK_ESCAPE, 1);

                // Callout returning 0 declines participation -> ERROR_INVALID_STATE.
                CALLOUT_PARTICIPATE.store(false, Ordering::Release);
                message::send_message(
                    target as usize,
                    WM_NCLBUTTONDOWN,
                    HTRIGHT,
                    make_long(snapped.right - 1, mid_y),
                );
                assert_eq!(CALLOUT_COUNT.load(Ordering::Acquire), 1);
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max_ok, &min_ok), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
                message::send_message(target as usize, wm::KEYDOWN, VK_ESCAPE, 1);

                // 6. Active single-edge mouse resize on arranged window with callout participating.
                CALLOUT_PARTICIPATE.store(true, Ordering::Release);
                let orig_x = snapped.right - 1;
                message::send_message(
                    target as usize,
                    WM_NCLBUTTONDOWN,
                    HTRIGHT,
                    make_long(orig_x, mid_y),
                );
                assert_eq!(CALLOUT_COUNT.load(Ordering::Acquire), 2);
                assert_eq!(CALLOUT_LAST_HWND.load(Ordering::Acquire), target as usize);
                assert_eq!(CALLOUT_LAST_TYPE.load(Ordering::Acquire), SWM_CALLOUT_WINDOW_SIZE_STARTING);
                assert_eq!(CALLOUT_LAST_HIT.load(Ordering::Acquire), HTRIGHT as i32);

                let min_w1 = (half_w - 60).max(120);
                let max_w1 = (half_w + 80).min(work_w);
                max_ok = SIZE { cx: max_w1, cy: work_h };
                min_ok = SIZE { cx: min_w1, cy: 200.min(work_h) };

                // Non-IAM worker thread fails with ERROR_ACCESS_DENIED (5), then succeeds with IAM.
                let target_raw = target as usize;
                let worker_ok = std::thread::spawn(move || {
                    let h = target_raw as HWND;
                    set_error(0);
                    assert_eq!(NtUserUpdateWindowTrackingInfo(h, &max_ok, &min_ok), FALSE);
                    assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

                    assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
                    set_error(0x2940_0099);
                    assert_eq!(NtUserUpdateWindowTrackingInfo(h, &max_ok, &min_ok), TRUE);
                    assert_eq!(teb::last_error(), 0x2940_0099);
                    assert_eq!(NtUserEnableIAMAccess(&iam_key, FALSE), TRUE);
                    true
                })
                .join()
                .unwrap();
                assert!(worker_ok);

                // Subsequent WM_MOUSEMOVE during live resize obeys tightened [min_w1, max_w1].
                message::send_message(
                    target as usize,
                    wm::MOUSEMOVE,
                    1,
                    client_xy(target, orig_x + 180, mid_y),
                );
                let mut live = RECT::default();
                assert_eq!(window::GetWindowRect(target, &mut live), TRUE);
                assert_eq!(live.right - live.left, max_w1);

                message::send_message(
                    target as usize,
                    wm::MOUSEMOVE,
                    1,
                    client_xy(target, orig_x - 160, mid_y),
                );
                assert_eq!(window::GetWindowRect(target, &mut live), TRUE);
                assert_eq!(live.right - live.left, min_w1);

                // SEH fault paths (NULL / PAGE_NOACCESS) return FALSE preserving LastError.
                let noaccess = VirtualAlloc(
                    null_mut(),
                    PAGE_STRIDE,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_READWRITE,
                );
                assert!(!noaccess.is_null());
                let mut old_prot = 0u32;
                assert_eq!(VirtualProtect(noaccess, PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot), TRUE);

                set_error(0x2940_0101);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, null(), &min_ok), FALSE);
                assert_eq!(teb::last_error(), 0x2940_0101);

                set_error(0x2940_0102);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max_ok, noaccess.cast()), FALSE);
                assert_eq!(teb::last_error(), 0x2940_0102);

                // Parameter validation errors -> ERROR_INVALID_PARAMETER (87).
                let zero_cx = SIZE { cx: 0, cy: 200 };
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max_ok, &zero_cx), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                let swapped_max = SIZE { cx: min_w1 - 10, cy: work_h };
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &swapped_max, &min_ok), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                // Exceeding monitor work area returns FALSE preserving LastError.
                let too_wide = SIZE { cx: work_w + 1, cy: work_h };
                set_error(0x2940_0103);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &too_wide, &min_ok), FALSE);
                assert_eq!(teb::last_error(), 0x2940_0103);

                // Enabling SWMB_DISABLE_SIZING_COOPERATION (0x08) blocks updates with ERROR_INVALID_STATE.
                assert_eq!(NtUserEnableShellWindowManagementBehavior(0x08, 0x08), TRUE);
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max_ok, &min_ok), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
                assert_eq!(NtUserEnableShellWindowManagementBehavior(0x08, 0), TRUE);

                // Further tightening works monotonically; wider bounds cannot relax it.
                let min_w2 = (half_w - 30).max(min_w1);
                let max_w2 = (half_w + 40).min(max_w1);
                let max2 = SIZE { cx: max_w2, cy: work_h };
                let min2 = SIZE { cx: min_w2, cy: min_ok.cy };
                set_error(0x2940_0104);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max2, &min2), TRUE);
                assert_eq!(teb::last_error(), 0x2940_0104);

                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max_ok, &min_ok), TRUE);
                message::send_message(
                    target as usize,
                    wm::MOUSEMOVE,
                    1,
                    client_xy(target, orig_x + 180, mid_y),
                );
                assert_eq!(window::GetWindowRect(target, &mut live), TRUE);
                assert_eq!(live.right - live.left, max_w2);

                message::send_message(
                    target as usize,
                    wm::MOUSEMOVE,
                    1,
                    client_xy(target, orig_x - 160, mid_y),
                );
                assert_eq!(window::GetWindowRect(target, &mut live), TRUE);
                assert_eq!(live.right - live.left, min_w2);

                // Re-registering the same HWND cannot inherit an earlier
                // registration's consent, even while the drag is still live.
                assert_eq!(NtUserRegisterWindowArrangementCallout(callout, FALSE), TRUE);
                assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);
                assert_eq!(NtUserEnableShellWindowManagementBehavior(0x40, 0x40), TRUE);
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max2, &min2), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

                // Ending the drag clears cooperation -> ERROR_INVALID_STATE.
                message::send_message(target as usize, wm::KEYDOWN, VK_ESCAPE, 1);
                set_error(0);
                assert_eq!(NtUserUpdateWindowTrackingInfo(target, &max2, &min2), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

                assert_eq!(VirtualFree(noaccess.cast::<c_void>(), 0, MEM_RELEASE), TRUE);
                assert_eq!(window::DestroyWindow(target), TRUE);
                assert_eq!(window::DestroyWindow(msg_win), TRUE);
                assert_eq!(window::DestroyWindow(callout), TRUE);
                assert_eq!(window::DestroyWindow(shell), TRUE);
                u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
                let _ = class::UnregisterClassW(callout_cls.as_ptr(), null_mut());
                let _ = class::UnregisterClassW(plain_cls.as_ptr(), null_mut());
            });
        })
        .join()
        .unwrap();
    }
}
