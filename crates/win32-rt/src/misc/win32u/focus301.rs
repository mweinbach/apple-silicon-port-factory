//! Guest-local Win64 `win32u.dll` overlay-window notification and menu
//! drag-and-drop hit-testing syscalls (`win32u::focus301`).
//!
//! # Implemented exports (2 `win32u.dll` syscalls)
//! - `win32u!NtUserNotifyOverlayWindow(hwnd: HWND, enable: BOOL) -> BOOL`:
//!   tracks per-window hardware-overlay membership (`tagWND+0x178` bit `0x10000`)
//!   and the session-wide active overlay counter (`gcOverlays`), propagating
//!   top-level `WCA_VIDEO_OVERLAY_ACTIVE` (`14` / `0x0e`) state via
//!   [`video_overlay_active`], suppressing `SystemParametersInfo(SPI_GETDROPSHADOW)`
//!   via [`has_active_overlays`] while any overlay is active, and broadcasting
//!   `WM_SETTINGCHANGE` (`0x001A`) with `wParam = SPI_SETDROPSHADOW (0x1025)`
//!   and `lParam = 0` to live top-level guest windows on `0 -> 1` and `1 -> 0`
//!   active-overlay transitions. Validated via `window::with_live_window`
//!   (rejecting `NULL`, `DESKTOP_HWND`, non-live, destroying, and job-disallowed
//!   handles with `ERROR_INVALID_WINDOW_HANDLE = 1400`), bounded via
//!   `try_reserve`, and automatically released on window teardown via
//!   [`on_window_destroyed`]. Preserves `LastError` on success. Zero host
//!   compositor or OS setting mutations.
//! - `win32u!NtUserMNDragOver(pt: *const POINT, info: *mut u8) -> BOOL`:
//!   probes both the 8-byte guest `POINT` input and the 32-byte (`0x20`)
//!   `MNDRAGOVERINFO` output buffer before invoking `user32::misc::mn_drag_hit`
//!   on the calling thread's live `MNS_DRAGDROP` (`0x2000_0000`) popup tracking
//!   session with `SM_CYDRAG` (`69`), then writes `MNDRAGOVERINFO` unaligned
//!   with explicitly zeroed padding at `+0x04` and `+0x14`. Invalid/unmapped/
//!   read-only pointers return `FALSE` while preserving `LastError` and without
//!   mutating drag-boundary state (matching retail SEH behavior).
//!
//! # Primary factual ABI & behavior evidence (static retail Win64 PE/PDB inspection)
//! Verified against retail Win64 images and matching public PDBs:
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb`,
//!   `win32kbase.sys` + `win32kbase.pdb`, `win32u.dll`, `user32.dll` +
//!   `user32.pdb`, corroborated on Windows 11 `10.0.22000` and Windows 10
//!   `10.0.19041` x64:
//!   - `NtUserNotifyOverlayWindow` (`26100` `0x2a2d00..0x2a2d8e`, `22000`
//!     `0x1fcdd0`, `win32u` `0xac70`) -> `_NotifyOverlayWindow` (`26100`
//!     `0x29c0b8..0x29c20e`, `22000` `0x1d5bcc`, `19041` `0x1d7a10`):
//!     `ValidateHwnd` -> toggles `tagWND+0x178` bit `0x10000` and session
//!     `gcOverlays` (`session+0xe290`), idempotent `TRUE` when unchanged,
//!     calls `FixupOverlayWindowAttributes` (`0x29b4d4..0x29b5bb` ->
//!     `SetWindowCompositionVideoOverlayActive` `0x2b37e4..0x2b38a1`, WCA
//!     selector `0x0e` = 4-byte `BOOL` on `_GetTopLevelWindow(pwnd)` reflecting
//!     `top || any descendant`), and on `0 -> 1` or `1 -> 0` broadcasts
//!     `xxxSendNotifyMessage(HWND_BROADCAST, WM_SETTINGCHANGE=0x1a,
//!     SPI_SETDROPSHADOW=0x1025, 0)`. `FreeWindow_Phase3` (`0x5d2de..0x5d2f4`)
//!     calls `_NotifyOverlayWindow(pwnd, 0)` on destroy.
//!     `EditionxxxSystemParametersInfoWorker` (`0x1e5213..0x1e52ac`) forces
//!     `SPI_GETDROPSHADOW` (`0x1024`) output to `0` whenever `gcOverlays > 0`.
//!   - `NtUserMNDragOver` (`26100` `0x2a27a0..0x2a284c`, `22000` `0x1fb650`,
//!     `19041` `0x1fea70`, `win32u` `0xaa70`) -> `xxxMNDragOver` (`26100`
//!     `0x2d5cd4..0x2d5e48`, `22000` `0x2476fc`, `19041` `0x24a014`) ->
//!     `xxxMNUpdateDraggingInfo` (`0x2d6048..0x2d6219`) + `xxxMNStartMenu`
//!     (`0x18dead..0x18debf`, sets `fDragAndDrop` bit `0xa` when root menu has
//!     `MNS_DRAGDROP = 0x20000000`) + `NtUserMNDragLeave` (`0x2a2700..0x2a278b`)
//!     + `user32!tagMNIDROPTARGET::DragOver` (`0x8aad0..0x8ac1a`):
//!     probes 8-byte `POINT`, checks `pMenuState->fDragAndDrop`, hit-tests
//!     popup menu windows, computes `MNGOF_TOPGAP (1)` / `MNGOF_BOTTOMGAP (2)`
//!     via `SM_CYDRAG`, computes `MNGOF_CROSSBOUNDARY (4)` with adjacent-gap
//!     equivalence (`0x2d6173..0x2d61b4`), increments `uIndex` on `BOTTOMGAP`
//!     (`0x2d5dfb..0x2d5e01`), zeroes `+0x04` and `+0x14` (`0x2a27fd..0x2a2806`),
//!     and copies `0x20` bytes out under SEH (fault -> `FALSE`, `LastError`
//!     preserved).
//!
//! # Audited candidates explicitly withheld
//! - `win32u!NtUserNavigateFocus` + `user32.dll` `#2578` (`NavigateFocus`):
//!   every desktop path gates on `IsImmersiveAppRestricted` + `IsImmersiveBroker`
//!   or `IsPwndComponentWebview`, unconditionally failing with
//!   `ERROR_ACCESS_DENIED (5)` and returning `NULL` for Win32 desktop processes.
//! - `win32u!NtUserPostKeyboardInputMessage`:
//!   gates on `IsCurrentProcessDwm()` (`STATUS_ACCESS_DENIED`) and its callout
//!   returns unconditional `STATUS_NOT_SUPPORTED` across desktop Windows 10/11.
//!
//! # Lock ordering
//! `OVERLAY_STATE` is strictly a leaf lock:
//! - `NtUserNotifyOverlayWindow` acquires `window::table()` (via
//!   `window::with_live_window`) -> `Window::data()` (dropped) -> `OVERLAY_STATE`,
//!   then releases both before broadcasting `WM_SETTINGCHANGE`.
//! - `video_overlay_active` snapshots the bounded `OVERLAY_STATE` set and drops
//!   its lock BEFORE querying `window::exists` or `window::is_child_of`.
//! - `on_window_destroyed` acquires `OVERLAY_STATE` alone and drops it BEFORE
//!   broadcasting `WM_SETTINGCHANGE`.

use crate::kernel32::process;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{e, guest, message, misc, set_error, window, POINT};
use std::cell::Cell;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

const SPI_SETDROPSHADOW: u32 = 0x1025;
const MAX_BROADCAST_DEPTH: u32 = 4;
const MAX_OVERLAY_WINDOWS: usize = 4096;

const SM_CYDRAG: i32 = 69;

/// Retail `MNDRAGOVERINFO.dwFlags` bits (`win32kfull!xxxMNUpdateDraggingInfo`,
/// `win32kfull!xxxMNDragOver`, `user32!tagMNIDROPTARGET::DragOver`).
pub const MNGOF_TOPGAP: u32 = 0x0000_0001;
pub const MNGOF_BOTTOMGAP: u32 = 0x0000_0002;
pub const MNGOF_CROSSBOUNDARY: u32 = 0x0000_0004;

/// Win64 `MNDRAGOVERINFO` (`0x20` bytes; `win32kfull!NtUserMNDragOver`
/// `0x2a27a0..0x2a282b`, `user32!tagMNIDROPTARGET::DragOver` `0x8aad0..0x8ac1a`).
/// Padding fields `pad0` (`+0x04`) and `pad1` (`+0x14`) are explicitly zeroed
/// by retail `NtUserMNDragOver` before copying to user mode.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MnDragOverInfo {
    pub dw_flags: u32,
    pub pad0: u32,
    pub hmenu: usize,
    pub u_index: u32,
    pub pad1: u32,
    pub hwnd_notify: HWND,
}

const _: () = assert!(std::mem::size_of::<MnDragOverInfo>() == 0x20);

thread_local! {
    static OVERLAY_BROADCAST_DEPTH: Cell<u32> = const { Cell::new(0) };
}

fn overlay_state() -> &'static Mutex<HashSet<usize>> {
    static STATE: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(HashSet::new()))
}

struct BroadcastDepthGuard;

impl BroadcastDepthGuard {
    fn enter() -> Option<Self> {
        OVERLAY_BROADCAST_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= MAX_BROADCAST_DEPTH {
                return None;
            }
            d.set(cur + 1);
            Some(Self)
        })
    }
}

impl Drop for BroadcastDepthGuard {
    fn drop(&mut self) {
        OVERLAY_BROADCAST_DEPTH.with(|d| {
            d.set(d.get().saturating_sub(1));
        });
    }
}

fn broadcast_drop_shadow_change() {
    let Some(_depth) = BroadcastDepthGuard::enter() else {
        return;
    };
    // Retail _NotifyOverlayWindow broadcasts WM_SETTINGCHANGE(SPI_SETDROPSHADOW, 0)
    // via xxxSendNotifyMessage without modifying the caller's LastError.
    let saved_err = teb::last_error();
    message::notify_setting_change(SPI_SETDROPSHADOW);
    teb::set_last_error(saved_err);
}

#[inline]
unsafe fn checked_guest_range(address: usize, size: usize, write: bool) -> bool {
    size > 0 && address.checked_add(size).is_some() && guest::valid(address, size, write)
}

/// Returns `true` while one or more live guest windows have active overlay
/// notification (`gcOverlays > 0`). Wired into `SystemParametersInfo`
/// `SPI_GETDROPSHADOW` (`0x1024`), matching
/// `win32kfull!EditionxxxSystemParametersInfoWorker` (`0x1e5259`).
pub(crate) fn has_active_overlays() -> bool {
    !overlay_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
}

/// Returns `true` when `hwnd` or any of its live descendant windows currently
/// has active overlay notification (`WCA_VIDEO_OVERLAY_ACTIVE = 14`), matching
/// `win32kfull!FixupOverlayWindowAttributes` (`0x29b4d4`).
pub(crate) fn video_overlay_active(hwnd: HWND) -> bool {
    let root = hwnd as usize;
    if root == 0 || root == window::DESKTOP_HWND {
        return false;
    }
    // Snapshot the bounded overlay set and drop OVERLAY_STATE before touching
    // window::table() so lock order never inverts against NtUserNotifyOverlayWindow.
    let (self_active, candidates) = {
        let guard = overlay_state().lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_empty() {
            return false;
        }
        if guard.contains(&root) {
            (true, Vec::new())
        } else {
            let mut snap = Vec::new();
            if snap.try_reserve(guard.len()).is_err() {
                return false;
            }
            snap.extend(guard.iter().copied());
            (false, snap)
        }
    };
    if !window::exists(root) {
        return false;
    }
    self_active
        || candidates
            .into_iter()
            .any(|candidate| window::is_child_of(candidate, root))
}

/// Releases overlay membership for a destroyed window (`win32kfull!FreeWindow_Phase3`
/// `0x5d2de..0x5d2f4` -> `_NotifyOverlayWindow(pwnd, FALSE)`), broadcasting
/// `WM_SETTINGCHANGE(SPI_SETDROPSHADOW, 0)` if the last active overlay closed.
pub(crate) fn on_window_destroyed(hwnd: usize) {
    let transitioned_to_zero = {
        let mut set = overlay_state().lock().unwrap_or_else(|e| e.into_inner());
        set.remove(&hwnd) && set.is_empty()
    };
    if transitioned_to_zero {
        broadcast_drop_shadow_change();
    }
}

/// `win32u!NtUserNotifyOverlayWindow(HWND hwnd, BOOL bEnable) -> BOOL`.
///
/// Registers or clears guest hardware-overlay notification state for `hwnd`,
/// updating `WCA_VIDEO_OVERLAY_ACTIVE`, `SPI_GETDROPSHADOW`, and broadcasting
/// `WM_SETTINGCHANGE(SPI_SETDROPSHADOW, 0)` on `0 -> 1` and `1 -> 0`
/// active-overlay transitions.
pub unsafe extern "win64" fn NtUserNotifyOverlayWindow(hwnd: HWND, enable: BOOL) -> BOOL {
    let h = hwnd as usize;
    if h == 0 || h == window::DESKTOP_HWND || !process::job_allows_session_handle(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }

    let enable = enable != FALSE;
    let outcome = window::with_live_window(h, |w| {
        if w.data().destroying {
            return Err(e::INVALID_WINDOW_HANDLE);
        }
        let mut set = overlay_state().lock().unwrap_or_else(|e| e.into_inner());
        if enable {
            if set.contains(&h) {
                Ok(false)
            } else if set.len() >= MAX_OVERLAY_WINDOWS || set.try_reserve(1).is_err() {
                Err(err::ERROR_NOT_ENOUGH_MEMORY)
            } else {
                let was_empty = set.is_empty();
                set.insert(h);
                Ok(was_empty)
            }
        } else if !set.remove(&h) {
            Ok(false)
        } else {
            Ok(set.is_empty())
        }
    });

    let should_broadcast = match outcome {
        Some(Ok(should_broadcast)) => should_broadcast,
        Some(Err(code)) => {
            set_error(code);
            return FALSE;
        }
        None => {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        }
    };

    if should_broadcast {
        broadcast_drop_shadow_change();
    }
    TRUE
}

/// `win32u!NtUserMNDragOver(LPPOINT ppt, LPMNDRAGOVERINFO pmndoi) -> BOOL`.
///
/// Probes both `*ppt` and `*pmndoi`, hit-tests `*ppt` against the calling
/// thread's live `MNS_DRAGDROP` popup tracking session via
/// `user32::misc::mn_drag_hit`, and writes `*pmndoi` (`0x20` bytes) with
/// explicitly zeroed padding.
pub unsafe extern "win64" fn NtUserMNDragOver(pt: *const POINT, info: *mut u8) -> BOOL {
    if !checked_guest_range(pt as usize, std::mem::size_of::<POINT>(), false)
        || !checked_guest_range(info as usize, std::mem::size_of::<MnDragOverInfo>(), true)
    {
        return FALSE;
    }
    let pt = pt.read_unaligned();
    let cy_drag = misc::GetSystemMetrics(SM_CYDRAG).max(1);
    let Some((owner, menu, index, flags)) = misc::mn_drag_hit(pt, cy_drag) else {
        return FALSE;
    };
    info.cast::<MnDragOverInfo>().write_unaligned(MnDragOverInfo {
        dw_flags: flags,
        pad0: 0,
        hmenu: menu,
        u_index: index,
        pad1: 0,
        hwnd_notify: owner as HWND,
    });
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::user32::{
        class, defproc, register_typed_host_wndproc, wm, ws, LPARAM, LRESULT, RECT, TEST_SERIAL,
    };
    use crate::user32::WPARAM;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;
    const WS_OVERLAPPEDWINDOW: u32 =
        ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;

    const WM_ENTERIDLE: u32 = 0x0121;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const MSGF_MENU: usize = 2;
    const MIM_STYLE: u32 = 0x0000_0010;
    const MNS_DRAGDROP: u32 = 0x2000_0000;
    const MF_STRING: u32 = 0x0000_0000;
    const TPM_LEFTALIGN: u32 = 0x0000;
    const TPM_TOPALIGN: u32 = 0x0000;
    const TPM_RETURNCMD: u32 = 0x0100;

    static SC_COUNT: AtomicU32 = AtomicU32::new(0);
    static SC_LAST_WP: AtomicUsize = AtomicUsize::new(0);
    static SC_LAST_LP: AtomicUsize = AtomicUsize::new(0);
    static SC_OBSERVED_ACTIVE: AtomicU32 = AtomicU32::new(0);
    static SC_REENTER_MODE: AtomicU32 = AtomicU32::new(0);
    static SC_REENTER_TARGET: AtomicUsize = AtomicUsize::new(0);
    static SC_REENTER_OK: AtomicU32 = AtomicU32::new(0);
    static DESTROYING_TARGET: AtomicUsize = AtomicUsize::new(0);
    static DESTROYING_OK: AtomicU32 = AtomicU32::new(0);

    static MN_ACTIVE_MENU: AtomicUsize = AtomicUsize::new(0);
    static MN_MODE: AtomicU32 = AtomicU32::new(0);
    static MN_RAN: AtomicU32 = AtomicU32::new(0);
    static MN_FAIL_LINE: AtomicU32 = AtomicU32::new(0);
    static MN_GUARD_PAGES: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn overlay_watch_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == wm::DESTROY {
            let expected = DESTROYING_TARGET.load(Ordering::Relaxed);
            if expected != 0 && expected == hwnd as usize {
                DESTROYING_TARGET.store(0, Ordering::Relaxed);
                teb::set_last_error(0);
                let ret = NtUserNotifyOverlayWindow(hwnd, TRUE);
                if ret == FALSE && teb::last_error() == e::INVALID_WINDOW_HANDLE {
                    DESTROYING_OK.store(1, Ordering::Relaxed);
                }
            }
        }
        if msg == WM_SETTINGCHANGE && wp == SPI_SETDROPSHADOW as WPARAM {
            SC_COUNT.fetch_add(1, Ordering::Relaxed);
            SC_LAST_WP.store(wp, Ordering::Relaxed);
            SC_LAST_LP.store(lp as usize, Ordering::Relaxed);
            SC_OBSERVED_ACTIVE.store(has_active_overlays() as u32, Ordering::Relaxed);

            let mode = SC_REENTER_MODE.swap(0, Ordering::Relaxed);
            let target = SC_REENTER_TARGET.load(Ordering::Relaxed) as HWND;
            if mode == 1 && !target.is_null() {
                if NtUserNotifyOverlayWindow(target, FALSE) == TRUE {
                    SC_REENTER_OK.store(1, Ordering::Relaxed);
                }
            } else if mode == 2 && !target.is_null() {
                if window::DestroyWindow(target) == TRUE {
                    SC_REENTER_OK.store(2, Ordering::Relaxed);
                }
            }
            return 0;
        }
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    unsafe extern "win64" fn menu_drag_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        macro_rules! cb_check {
            ($cond:expr) => {
                if !($cond) {
                    let _ = MN_FAIL_LINE.compare_exchange(
                        0,
                        line!(),
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    );
                    let _ = misc::EndMenu();
                    return 0;
                }
            };
        }

        if msg == WM_ENTERIDLE && wp == MSGF_MENU {
            let mode = MN_MODE.swap(0, Ordering::Relaxed);
            let menu = MN_ACTIVE_MENU.load(Ordering::Relaxed);
            if mode != 0 && menu != 0 {
                let mut rc0 = RECT::default();
                let mut rc1 = RECT::default();
                let mut rc2 = RECT::default();
                cb_check!(misc::GetMenuItemRect(hwnd, menu, 0, &mut rc0) == TRUE);
                cb_check!(misc::GetMenuItemRect(hwnd, menu, 1, &mut rc1) == TRUE);
                cb_check!(misc::GetMenuItemRect(hwnd, menu, 2, &mut rc2) == TRUE);
                cb_check!(rc0.right > rc0.left && rc0.bottom > rc0.top);
                cb_check!(rc1.top >= rc0.bottom - 1 && rc1.bottom > rc1.top);

                let mid_x = rc0.left + (rc0.right - rc0.left) / 2;
                let cy_drag = misc::GetSystemMetrics(SM_CYDRAG).max(1);

                if mode == 1 {
                    let pt = POINT {
                        x: mid_x,
                        y: rc0.top + (rc0.bottom - rc0.top) / 2,
                    };
                    let mut out = [0xCCu8; 32];
                    teb::set_last_error(0x3011);
                    cb_check!(NtUserMNDragOver(&pt, out.as_mut_ptr()) == FALSE);
                    cb_check!(teb::last_error() == 0x3011);
                    cb_check!(out.iter().all(|&b| b == 0xCC));
                    cb_check!(misc::EndMenu() == TRUE);
                    MN_RAN.store(1, Ordering::Relaxed);
                    return 0;
                }

                if mode == 2 {
                    let mut out = [0xCCu8; 32];

                    // 1. Item 0 top gap -> TOPGAP | CROSSBOUNDARY, u_index = 0, zeroed padding.
                    let pt0_top = POINT { x: mid_x, y: rc0.top + 1 };
                    teb::set_last_error(0x4242);
                    cb_check!(NtUserMNDragOver(&pt0_top, out.as_mut_ptr()) == TRUE);
                    cb_check!(teb::last_error() == 0x4242);
                    let info0 = out.as_ptr().cast::<MnDragOverInfo>().read_unaligned();
                    cb_check!(info0.dw_flags == (MNGOF_TOPGAP | MNGOF_CROSSBOUNDARY));
                    cb_check!(info0.pad0 == 0);
                    cb_check!(info0.hmenu == menu);
                    cb_check!(info0.u_index == 0);
                    cb_check!(info0.pad1 == 0);
                    cb_check!(info0.hwnd_notify == hwnd);

                    // 2. Repeat in item 0 top gap -> CROSSBOUNDARY cleared.
                    let pt0_top_again = POINT { x: mid_x + 2, y: rc0.top + 1 };
                    cb_check!(NtUserMNDragOver(&pt0_top_again, out.as_mut_ptr()) == TRUE);
                    let info0b = out.as_ptr().cast::<MnDragOverInfo>().read_unaligned();
                    cb_check!(info0b.dw_flags == MNGOF_TOPGAP);
                    cb_check!(info0b.u_index == 0);

                    // 3. Middle of item 0 -> CROSSBOUNDARY only, u_index = 0.
                    if rc0.bottom - rc0.top > cy_drag * 2 + 2 {
                        let pt0_mid = POINT {
                            x: mid_x,
                            y: rc0.top + (rc0.bottom - rc0.top) / 2,
                        };
                        cb_check!(NtUserMNDragOver(&pt0_mid, out.as_mut_ptr()) == TRUE);
                        let info_mid = out.as_ptr().cast::<MnDragOverInfo>().read_unaligned();
                        cb_check!(info_mid.dw_flags == MNGOF_CROSSBOUNDARY);
                        cb_check!(info_mid.u_index == 0);
                    }

                    // 4. Bottom gap of item 0 -> BOTTOMGAP | CROSSBOUNDARY, u_index = 1.
                    let pt0_bot = POINT { x: mid_x, y: rc0.bottom - 1 };
                    cb_check!(NtUserMNDragOver(&pt0_bot, out.as_mut_ptr()) == TRUE);
                    let info_bot = out.as_ptr().cast::<MnDragOverInfo>().read_unaligned();
                    cb_check!(info_bot.dw_flags == (MNGOF_BOTTOMGAP | MNGOF_CROSSBOUNDARY));
                    cb_check!(info_bot.u_index == 1);

                    // 5. Adjacent top gap of item 1 -> same insertion boundary (no CROSSBOUNDARY).
                    let pt1_top = POINT { x: mid_x, y: rc1.top + 1 };
                    cb_check!(NtUserMNDragOver(&pt1_top, out.as_mut_ptr()) == TRUE);
                    let info1_top = out.as_ptr().cast::<MnDragOverInfo>().read_unaligned();
                    cb_check!(info1_top.dw_flags == MNGOF_TOPGAP);
                    cb_check!(info1_top.u_index == 1);

                    // 6. Back to bottom gap of item 0 -> still same insertion boundary.
                    cb_check!(NtUserMNDragOver(&pt0_bot, out.as_mut_ptr()) == TRUE);
                    let info0_back = out.as_ptr().cast::<MnDragOverInfo>().read_unaligned();
                    cb_check!(info0_back.dw_flags == MNGOF_BOTTOMGAP);
                    cb_check!(info0_back.u_index == 1);

                    // 7. mn_drag_leave resets boundary -> CROSSBOUNDARY set again.
                    cb_check!(misc::mn_drag_leave() == TRUE);
                    cb_check!(NtUserMNDragOver(&pt0_bot, out.as_mut_ptr()) == TRUE);
                    let info_leave = out.as_ptr().cast::<MnDragOverInfo>().read_unaligned();
                    cb_check!(info_leave.dw_flags == (MNGOF_BOTTOMGAP | MNGOF_CROSSBOUNDARY));
                    cb_check!(info_leave.u_index == 1);

                    // 8. Border padding inside popup bounds but outside all rows -> u_index = -1.
                    let pt_border = POINT { x: rc0.left - 1, y: rc0.top - 1 };
                    cb_check!(NtUserMNDragOver(&pt_border, out.as_mut_ptr()) == TRUE);
                    let info_border = out.as_ptr().cast::<MnDragOverInfo>().read_unaligned();
                    cb_check!(info_border.dw_flags == MNGOF_CROSSBOUNDARY);
                    cb_check!(info_border.u_index == u32::MAX);
                    cb_check!(info_border.hmenu == menu);
                    cb_check!(info_border.hwnd_notify == hwnd);

                    // 9. Unaligned guest POINT and MNDRAGOVERINFO buffers on item 2 top gap.
                    let pt2 = POINT { x: mid_x, y: rc2.top + 1 };
                    let mut raw = [0xEEu8; 64];
                    raw[1..5].copy_from_slice(&pt2.x.to_le_bytes());
                    raw[5..9].copy_from_slice(&pt2.y.to_le_bytes());
                    let unaligned_pt = raw.as_ptr().add(1).cast::<POINT>();
                    let unaligned_out = raw.as_mut_ptr().add(11);
                    cb_check!(NtUserMNDragOver(unaligned_pt, unaligned_out) == TRUE);
                    let info_u = unaligned_out.cast::<MnDragOverInfo>().read_unaligned();
                    cb_check!(info_u.dw_flags == (MNGOF_TOPGAP | MNGOF_CROSSBOUNDARY));
                    cb_check!(info_u.pad0 == 0);
                    cb_check!(info_u.hmenu == menu);
                    cb_check!(info_u.u_index == 2);
                    cb_check!(info_u.pad1 == 0);
                    cb_check!(info_u.hwnd_notify == hwnd);

                    // 10. Outside popup bounds -> FALSE without clobbering output.
                    out.fill(0xAA);
                    let pt_outside = POINT { x: -500, y: -500 };
                    cb_check!(NtUserMNDragOver(&pt_outside, out.as_mut_ptr()) == FALSE);
                    cb_check!(out.iter().all(|&b| b == 0xAA));

                    // 11. NULL / straddling 0x4000 boundary / PAGE_READONLY probes preserve
                    //     LastError and do NOT mutate drag_boundary before hit-testing.
                    cb_check!(misc::mn_drag_leave() == TRUE);
                    teb::set_last_error(0x55AA);
                    cb_check!(NtUserMNDragOver(null(), out.as_mut_ptr()) == FALSE);
                    cb_check!(teb::last_error() == 0x55AA);
                    cb_check!(NtUserMNDragOver(&pt2, null_mut()) == FALSE);
                    cb_check!(teb::last_error() == 0x55AA);
                    let pages = MN_GUARD_PAGES.load(Ordering::Relaxed) as *mut u8;
                    cb_check!(!pages.is_null());
                    cb_check!(
                        NtUserMNDragOver(pages.add(PAGE_STRIDE - 4).cast::<POINT>(), out.as_mut_ptr())
                            == FALSE
                    );
                    cb_check!(teb::last_error() == 0x55AA);
                    cb_check!(NtUserMNDragOver(&pt2, pages.add(PAGE_STRIDE - 16)) == FALSE);
                    cb_check!(teb::last_error() == 0x55AA);
                    let mut old_prot = 0u32;
                    cb_check!(
                        VirtualProtect(pages.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot)
                            == TRUE
                    );
                    teb::set_last_error(0x55AB);
                    cb_check!(NtUserMNDragOver(&pt2, pages) == FALSE);
                    cb_check!(teb::last_error() == 0x55AB);
                    cb_check!(
                        VirtualProtect(pages.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old_prot)
                            == TRUE
                    );
                    // Failed output probes left boundary reset, so CROSSBOUNDARY is still set.
                    cb_check!(NtUserMNDragOver(&pt2, out.as_mut_ptr()) == TRUE);
                    let info_after_probe = out.as_ptr().cast::<MnDragOverInfo>().read_unaligned();
                    cb_check!(info_after_probe.dw_flags == (MNGOF_TOPGAP | MNGOF_CROSSBOUNDARY));
                    cb_check!(info_after_probe.u_index == 2);

                    // 12. EndMenu ends tracking -> subsequent NtUserMNDragOver returns FALSE.
                    cb_check!(misc::EndMenu() == TRUE);
                    cb_check!(NtUserMNDragOver(&pt2, out.as_mut_ptr()) == FALSE);
                    MN_RAN.store(2, Ordering::Relaxed);
                    return 0;
                }
            }
        }

        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_test_window(cls: &[u16], style: u32, parent: HWND) -> HWND {
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            16,
            24,
            180,
            120,
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    unsafe fn set_menu_style(menu: usize, style: u32) -> BOOL {
        let mut mi = [0u8; 40];
        mi.as_mut_ptr().cast::<u32>().write_unaligned(40);
        mi.as_mut_ptr().add(4).cast::<u32>().write_unaligned(MIM_STYLE);
        mi.as_mut_ptr().add(8).cast::<u32>().write_unaligned(style);
        misc::SetMenuInfo(menu, mi.as_ptr())
    }

    fn clear_overlay_test_state() {
        overlay_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    #[test]
    fn notify_overlay_validation_refcount_broadcast_hierarchy_and_reentrancy() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear_overlay_test_state();

        unsafe {
            let cls = wide_z("Focus301OverlayTestWnd");
            let wc = class::WNDCLASSEX {
                cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: register_typed_host_wndproc(overlay_watch_wndproc),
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
            let _ = class::RegisterClassExW(&wc);

            // 1. Invalid / NULL / desktop handles fail with ERROR_INVALID_WINDOW_HANDLE.
            teb::set_last_error(0);
            assert_eq!(NtUserNotifyOverlayWindow(null_mut(), TRUE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            teb::set_last_error(0);
            assert_eq!(NtUserNotifyOverlayWindow(0xDEADusize as HWND, TRUE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            teb::set_last_error(0);
            assert_eq!(
                NtUserNotifyOverlayWindow(window::DESKTOP_HWND as HWND, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert!(!has_active_overlays());

            let top_a = make_test_window(&cls, WS_OVERLAPPEDWINDOW, null_mut());
            let top_b = make_test_window(&cls, WS_OVERLAPPEDWINDOW, null_mut());
            let child_a = make_test_window(&cls, ws::CHILD, top_a);

            // 2. Disabling a window that was never an overlay is an idempotent no-op.
            SC_COUNT.store(0, Ordering::Relaxed);
            teb::set_last_error(0x1357);
            assert_eq!(NtUserNotifyOverlayWindow(top_a, FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x1357);
            assert_eq!(SC_COUNT.load(Ordering::Relaxed), 0);
            assert!(!has_active_overlays());
            assert!(!video_overlay_active(top_a));

            // 3. 0 -> 1 transition broadcasts WM_SETTINGCHANGE(SPI_SETDROPSHADOW, 0),
            //    sets has_active_overlays() and video_overlay_active(top_a), preserves LastError.
            teb::set_last_error(0x2468);
            assert_eq!(NtUserNotifyOverlayWindow(top_a, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2468);
            assert!(has_active_overlays());
            assert!(video_overlay_active(top_a));
            assert!(!video_overlay_active(top_b));
            let after_on = SC_COUNT.load(Ordering::Relaxed);
            assert!(after_on >= 2);
            assert_eq!(SC_LAST_WP.load(Ordering::Relaxed), SPI_SETDROPSHADOW as usize);
            assert_eq!(SC_LAST_LP.load(Ordering::Relaxed), 0);
            assert_eq!(SC_OBSERVED_ACTIVE.load(Ordering::Relaxed), 1);

            // 4. Repeat enable on same window is idempotent (no extra broadcast).
            assert_eq!(NtUserNotifyOverlayWindow(top_a, 7), TRUE);
            assert_eq!(SC_COUNT.load(Ordering::Relaxed), after_on);

            // 5. 1 -> 2 transition (child_a) updates count without extra broadcast.
            assert_eq!(NtUserNotifyOverlayWindow(child_a, TRUE), TRUE);
            assert_eq!(SC_COUNT.load(Ordering::Relaxed), after_on);
            assert!(video_overlay_active(top_a));

            // 6. Disabling top_a leaves child_a active: count 2 -> 1 (no broadcast),
            //    top_a still reports video_overlay_active via live child_a.
            assert_eq!(NtUserNotifyOverlayWindow(top_a, FALSE), TRUE);
            assert_eq!(SC_COUNT.load(Ordering::Relaxed), after_on);
            assert!(has_active_overlays());
            assert!(video_overlay_active(top_a));
            assert!(!video_overlay_active(top_b));

            // 7. Reparenting child_a from top_a to top_b moves WCA_VIDEO_OVERLAY_ACTIVE.
            assert_eq!(window::set_parent(child_a, top_b), top_a);
            assert!(!video_overlay_active(top_a));
            assert!(video_overlay_active(top_b));

            // 8. Destroying child_a while active drops count 1 -> 0 via window teardown hook.
            assert_eq!(window::DestroyWindow(child_a), TRUE);
            assert!(!has_active_overlays());
            assert!(!video_overlay_active(top_b));
            assert!(SC_COUNT.load(Ordering::Relaxed) > after_on);
            assert_eq!(SC_OBSERVED_ACTIVE.load(Ordering::Relaxed), 0);

            // 9. Destroyed handle fails with ERROR_INVALID_WINDOW_HANDLE.
            teb::set_last_error(0);
            assert_eq!(NtUserNotifyOverlayWindow(child_a, TRUE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // 10. Window currently destroying (during WM_DESTROY) is rejected.
            let doomed_destroy = make_test_window(&cls, WS_OVERLAPPEDWINDOW, null_mut());
            DESTROYING_OK.store(0, Ordering::Relaxed);
            DESTROYING_TARGET.store(doomed_destroy as usize, Ordering::Relaxed);
            assert_eq!(window::DestroyWindow(doomed_destroy), TRUE);
            assert_eq!(DESTROYING_OK.load(Ordering::Relaxed), 1);
            assert!(!has_active_overlays());

            // 11. Re-entrant disable inside WM_SETTINGCHANGE stays deadlock-free.
            SC_REENTER_OK.store(0, Ordering::Relaxed);
            SC_REENTER_TARGET.store(top_a as usize, Ordering::Relaxed);
            SC_REENTER_MODE.store(1, Ordering::Relaxed);
            assert_eq!(NtUserNotifyOverlayWindow(top_a, TRUE), TRUE);
            assert_eq!(SC_REENTER_OK.load(Ordering::Relaxed), 1);
            assert!(!has_active_overlays());
            assert!(!video_overlay_active(top_a));

            // 12. Re-entrant DestroyWindow inside WM_SETTINGCHANGE stays deadlock-free.
            let doomed = make_test_window(&cls, WS_OVERLAPPEDWINDOW, null_mut());
            SC_REENTER_OK.store(0, Ordering::Relaxed);
            SC_REENTER_TARGET.store(doomed as usize, Ordering::Relaxed);
            SC_REENTER_MODE.store(2, Ordering::Relaxed);
            assert_eq!(NtUserNotifyOverlayWindow(doomed, TRUE), TRUE);
            assert_eq!(SC_REENTER_OK.load(Ordering::Relaxed), 2);
            assert!(!has_active_overlays());
            assert!(!window::exists(doomed as usize));

            // 13. Bounded overlay table rejects insertions past MAX_OVERLAY_WINDOWS.
            {
                let mut set = overlay_state().lock().unwrap_or_else(|e| e.into_inner());
                for i in 1..=MAX_OVERLAY_WINDOWS {
                    set.insert(0x7000_0000usize + i);
                }
            }
            teb::set_last_error(0);
            assert_eq!(NtUserNotifyOverlayWindow(top_a, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            clear_overlay_test_state();

            assert_eq!(window::DestroyWindow(top_b), TRUE);
            assert_eq!(window::DestroyWindow(top_a), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
        clear_overlay_test_state();
    }

    #[test]
    fn mn_drag_over_real_popup_geometry_gaps_boundaries_and_guard_pages() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());

        unsafe {
            let cls = wide_z("Focus301MenuDragTestWnd");
            let wc = class::WNDCLASSEX {
                cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: register_typed_host_wndproc(menu_drag_wndproc),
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
            let _ = class::RegisterClassExW(&wc);

            let owner = make_test_window(&cls, WS_OVERLAPPEDWINDOW, null_mut());

            // 1. Outside active menu tracking -> FALSE, output untouched, LastError preserved.
            let mut out = [0xCCu8; 32];
            let pt_idle = POINT { x: 50, y: 50 };
            teb::set_last_error(0x3141);
            assert_eq!(NtUserMNDragOver(&pt_idle, out.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), 0x3141);
            assert!(out.iter().all(|&b| b == 0xCC));

            // 2. Allocate 0x8000 bytes (0x4000 RW + 0x4000 NOACCESS) for straddling/RO probes.
            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    pages.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );
            MN_GUARD_PAGES.store(pages as usize, Ordering::Relaxed);

            // 3. Non-MNS_DRAGDROP popup menu via TrackPopupMenuEx -> FALSE inside WM_ENTERIDLE.
            let plain_menu = misc::CreatePopupMenu();
            assert_ne!(plain_menu, 0);
            let a = wide_z("Alpha");
            let b = wide_z("Beta");
            let c = wide_z("Gamma");
            assert_eq!(misc::AppendMenuW(plain_menu, MF_STRING, 101, a.as_ptr()), TRUE);
            assert_eq!(misc::AppendMenuW(plain_menu, MF_STRING, 102, b.as_ptr()), TRUE);
            assert_eq!(misc::AppendMenuW(plain_menu, MF_STRING, 103, c.as_ptr()), TRUE);

            MN_FAIL_LINE.store(0, Ordering::Relaxed);
            MN_RAN.store(0, Ordering::Relaxed);
            MN_ACTIVE_MENU.store(plain_menu, Ordering::Relaxed);
            MN_MODE.store(1, Ordering::Relaxed);
            let _ = misc::TrackPopupMenuEx(
                plain_menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
                40,
                40,
                owner,
                null(),
            );
            assert_eq!(MN_FAIL_LINE.load(Ordering::Relaxed), 0);
            assert_eq!(MN_RAN.load(Ordering::Relaxed), 1);
            assert_eq!(misc::DestroyMenu(plain_menu), TRUE);

            // 4. MNS_DRAGDROP popup menu via TrackPopupMenuEx -> real geometry & guard probes.
            let drag_menu = misc::CreatePopupMenu();
            assert_ne!(drag_menu, 0);
            let item1 = wide_z("First Item");
            let item2 = wide_z("Second Item");
            let item3 = wide_z("Third Item");
            assert_eq!(misc::AppendMenuW(drag_menu, MF_STRING, 201, item1.as_ptr()), TRUE);
            assert_eq!(misc::AppendMenuW(drag_menu, MF_STRING, 202, item2.as_ptr()), TRUE);
            assert_eq!(misc::AppendMenuW(drag_menu, MF_STRING, 203, item3.as_ptr()), TRUE);
            assert_eq!(set_menu_style(drag_menu, MNS_DRAGDROP), TRUE);

            MN_FAIL_LINE.store(0, Ordering::Relaxed);
            MN_RAN.store(0, Ordering::Relaxed);
            MN_ACTIVE_MENU.store(drag_menu, Ordering::Relaxed);
            MN_MODE.store(2, Ordering::Relaxed);
            let _ = misc::TrackPopupMenuEx(
                drag_menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
                40,
                40,
                owner,
                null(),
            );
            assert_eq!(MN_FAIL_LINE.load(Ordering::Relaxed), 0);
            assert_eq!(MN_RAN.load(Ordering::Relaxed), 2);
            assert_eq!(misc::DestroyMenu(drag_menu), TRUE);

            // 5. After TrackPopupMenuEx exits, NtUserMNDragOver returns FALSE again.
            assert_eq!(NtUserMNDragOver(&pt_idle, out.as_mut_ptr()), FALSE);

            MN_GUARD_PAGES.store(0, Ordering::Relaxed);
            MN_ACTIVE_MENU.store(0, Ordering::Relaxed);
            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);
            assert_eq!(window::DestroyWindow(owner), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }
}
