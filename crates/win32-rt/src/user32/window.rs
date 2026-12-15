//! Windows: the HWND table, CreateWindowEx/DestroyWindow, geometry,
//! show/position, window longs, text, painting.
//!
//! Geometry is stored in Win32 pixels (see the Retina policy in
//! [`super`]): `rect` is the window rectangle and `client` the client
//! rectangle, both in screen coordinates for top-level windows and in
//! parent-client coordinates for child windows. Non-client insets mirror
//! the macOS frame actually used: a captioned window has a title bar of
//! the real AppKit height and no side borders; everything else is
//! borderless (see [`nc_insets`]).
//!
//! Scrollbar geometry and placement handling adapted from Wine 12.0-rc2
//! dlls/win32u/defwnd.c and dlls/win32u/window.c. Copyright 1993, 1994, 1996
//! Alexandre Julliard, 1995 Alex Korobka, 2022 Jacek Caban for CodeWeavers.
//! LGPL-2.1-or-later.

use super::class::{self, Class, ClassName};
use super::message::{self, send_message};
use super::*;
use crate::types::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};

// Wine 12.0-rc2 window operations are implemented in the individual modules
// below. The user32 export scanner reads the immediate directory only.
mod dpi_changes;
mod reparent;
// @exports CloseWindow SetCoreWindow
pub use reparent::{CloseWindow, SetCoreWindow};
pub(super) use reparent::is_core_window;
pub(crate) use reparent::set_parent;
mod animation;
// @exports AnimateWindow DrawAnimatedRects
pub use animation::{AnimateWindow, DrawAnimatedRects};

mod dce;
pub(super) use dce::window_from_dc;

mod startup;
pub(crate) use startup::modify_startup_info_flags;

mod encoding;
pub(super) use encoding::dispatch_converted_proc;

mod flash;
mod tracking;
pub(super) use tracking::track_mouse_move;

// Queue owner only, called outside the queue's wait lock. INFINITE means
// no pending work. Returning a relative delay preserves the caller's own
// wait timeout and avoids creating guest-visible WM_TIMER messages.
pub(super) fn poll_window_timers() -> u32 {
    use crate::misc::win32u::palm294;
    palm294::flush_expired_delay_zones();
    tracking::poll_mouse_tracking().min(flash::poll())
        .min(palm294::next_delay_deadline_ms().unwrap_or(u32::MAX))
}

mod deferred;
// @exports BeginDeferWindowPos DeferWindowPos EndDeferWindowPos
pub use deferred::{BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos};
pub(crate) use deferred::is_valid_dwp;

mod desktop;
// @exports GetShellWindow SetShellWindow SetShellWindowEx GetProgmanWindow SetProgmanWindow
// @exports GetShellChangeNotifyWindow SetShellChangeNotifyWindow
// @exports GetTaskmanWindow SetTaskmanWindow PaintDesktop
// @exports RegisterShellHookWindow DeregisterShellHookWindow
pub use desktop::{
    GetShellChangeNotifyWindow, SetShellChangeNotifyWindow,
    DeregisterShellHookWindow, GetProgmanWindow, GetShellWindow, GetTaskmanWindow, PaintDesktop,
    RegisterShellHookWindow, SetProgmanWindow, SetShellWindow, SetShellWindowEx, SetTaskmanWindow,
};
pub(super) use desktop::{
    last_active_popup, notify_shell_activation, remember_active_popup,
};
pub(crate) use desktop::{
    ghost_window_from_hung, hung_window_from_ghost, register_ghost_window,
    publish_shell_clip, refresh_notify_worker, set_child_window_no_activate, set_shell_boost,
};

mod drawing;
// @exports IsWindowRedirectedForPrint LockWindowUpdate PrintWindow
pub use drawing::{IsWindowRedirectedForPrint, LockWindowUpdate, PrintWindow};
pub(super) use drawing::{default_nc_paint, default_print, paint_minimized};

mod hit;
pub(super) use hit::default_hit_test;
pub(crate) use hit::{
    logical_to_physical_dpi_point_for_window, physical_to_logical_dpi_point_for_window,
};
// @exports ChildWindowFromPoint ChildWindowFromPointEx RealChildWindowFromPoint WindowFromPhysicalPoint
// @exports LogicalToPhysicalPointForPerMonitorDPI PhysicalToLogicalPointForPerMonitorDPI
pub use hit::{
    ChildWindowFromPoint, ChildWindowFromPointEx, LogicalToPhysicalPointForPerMonitorDPI,
    PhysicalToLogicalPointForPerMonitorDPI, RealChildWindowFromPoint, WindowFromPhysicalPoint,
};

mod layered;
// @exports SetLayeredWindowAttributes GetLayeredWindowAttributes UpdateLayeredWindow UpdateLayeredWindowIndirect
pub use layered::{
    GetLayeredWindowAttributes, SetLayeredWindowAttributes, UpdateLayeredWindow,
    UpdateLayeredWindowIndirect, UPDATELAYEREDWINDOWINFO,
};
pub(crate) use layered::update_layered_window;

mod layout;
// @exports ArrangeIconicWindows CascadeChildWindows CascadeWindows TileChildWindows TileWindows
pub use layout::{ArrangeIconicWindows, CascadeChildWindows, CascadeWindows, TileChildWindows, TileWindows};

mod nonclient;
// @exports IsWindowArranged SetWindowCompositionAttribute
pub use nonclient::{IsWindowArranged, SetWindowCompositionAttribute};
pub(super) use nonclient::{move_size_window, nonclient_message};
pub(crate) use nonclient::{bind_sizing, sizing_session, update_drag_track_limits, SizingSession};
pub(crate) use nonclient::{
    active_move_drag_for_thread, bind_custom_dock, custom_dock_session, is_active_move_drag,
    update_custom_dock_session, CustomDockSession,
};

mod owned;
// @exports AnyPopup ShowOwnedPopups OpenIcon SwitchToThisWindow InternalGetWindowText
// @exports InternalGetWindowIcon GetTitleBarInfo
pub use owned::{
    AnyPopup, GetTitleBarInfo, InternalGetWindowIcon, InternalGetWindowText, OpenIcon,
    ShowOwnedPopups, SwitchToThisWindow, TITLEBARINFO,
};
pub(super) use owned::{default_get_icon, default_set_icon, default_show_window};

mod paint;
// @exports SetWindowRgn GetWindowRgn GetWindowRgnBox GetUpdateRgn ExcludeUpdateRgn
// @exports UpdateWindow GetUpdateRect InvalidateRgn ValidateRgn InvalidateRect ValidateRect RedrawWindow
// @exports BeginPaint EndPaint
pub use paint::{
    BeginPaint, EndPaint, ExcludeUpdateRgn, GetUpdateRect, GetUpdateRgn, GetWindowRgn,
    GetWindowRgnBox, InvalidateRect, InvalidateRgn, RedrawWindow, SetWindowRgn, UpdateWindow,
    ValidateRect, ValidateRgn,
};
pub(super) use paint::{consume_internal_paint, set_redraw, sync_paint};
pub(crate) use paint::invalidate_frame;

mod placement;

pub(crate) fn thread_in_move_size(tid: u32) -> bool {
    nonclient::move_size_window(tid) != 0
}

pub(crate) unsafe fn maximize_bounds_for(w: &Window) -> Option<RECT> {
    placement::maximize_bounds(w)
}
// @exports GetInternalWindowPos SetInternalWindowPos
pub use placement::{GetInternalWindowPos, SetInternalWindowPos};

mod scroll;
// @exports ScrollDC ScrollWindow ScrollWindowEx
pub use scroll::{ScrollDC, ScrollWindow, ScrollWindowEx};

pub(super) mod projection516;
pub use projection516::{NtUserDWP_GetEnabledPopupOffset, NtUserMapDesktopObject};
pub(crate) use projection516::enabled_popup_of;

fn guest_buffer<T>(p: *const T, count: usize, write: bool) -> bool {
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        set_error(e::INVALID_PARAMETER);
        return false;
    };
    if crate::kernel32::memory::inaccessible(p as usize, bytes, write).is_some()
        || unsafe { crate::heap::size(p as *mut _) }.is_some_and(|len| len < bytes)
    {
        set_error(e::NOACCESS);
        return false;
    }
    true
}

pub const GWLP_WNDPROC: i32 = -4;
pub const GWLP_HINSTANCE: i32 = -6;
pub const GWLP_HWNDPARENT: i32 = -8;
pub const GWLP_ID: i32 = -12;
pub const GWL_STYLE: i32 = -16;
pub const GWL_EXSTYLE: i32 = -20;
pub const GWLP_USERDATA: i32 = -21;

pub const SWP_NOSIZE: u32 = 0x0001;
pub const SWP_NOMOVE: u32 = 0x0002;
pub const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOREDRAW: u32 = 0x0008;
pub const SWP_NOACTIVATE: u32 = 0x0010;
pub const SWP_FRAMECHANGED: u32 = 0x0020;
pub const SWP_SHOWWINDOW: u32 = 0x0040;
pub const SWP_HIDEWINDOW: u32 = 0x0080;
pub const SWP_NOOWNERZORDER: u32 = 0x0200;
pub const SWP_NOSENDCHANGING: u32 = 0x0400;
pub const SWP_STATECHANGED: u32 = 0x8000;

pub const SW_HIDE: i32 = 0;
pub const SW_SHOWNORMAL: i32 = 1;
pub const SW_SHOWMINIMIZED: i32 = 2;
pub const SW_MAXIMIZE: i32 = 3;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const SW_SHOW: i32 = 5;
pub const SW_MINIMIZE: i32 = 6;
pub const SW_SHOWMINNOACTIVE: i32 = 7;
pub const SW_SHOWNA: i32 = 8;
pub const SW_RESTORE: i32 = 9;
pub const SW_SHOWDEFAULT: i32 = 10;
pub const SW_FORCEMINIMIZE: i32 = 11;

pub const SIZE_RESTORED: usize = 0;
pub const SIZE_MINIMIZED: usize = 1;
pub const SIZE_MAXIMIZED: usize = 2;

pub const HWND_TOP: usize = 0;
pub const HWND_BOTTOM: usize = 1;
pub const HWND_TOPMOST: usize = usize::MAX; // -1
pub const HWND_NOTOPMOST: usize = usize::MAX - 1; // -2
pub const HWND_MESSAGE: usize = usize::MAX - 2; // -3

const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;
const MINIMIZED_POS: i32 = -32000;

/// The desktop window (GetDesktopWindow).
pub const DESKTOP_HWND: usize = 0x0001_0010;

pub struct WinData {
    pub wndproc: usize,
    // None inherits the original class registration. Subclassing changes
    // the receiver encoding without changing the class or its siblings.
    proc_ansi: Option<bool>,
    pub style: u32,
    pub exstyle: u32,
    pub parent: usize,
    // Explicit designation and the effective (subtree) flag are independent.
    core_root: bool,
    core_member: bool,
    pub owner: usize,
    last_active_popup: usize,
    pub id: usize,
    pub instance: usize,
    pub userdata: usize,
    pub help_id: u32,
    pub extra: Vec<u8>,
    pub text: Vec<u16>,
    icons: owned::WindowIcons,
    // Outer window coordinates. None is rectangular, Some(empty) clips all pixels.
    shape: Option<crate::misc::gdi32::RegionData>,
    layer: layered::Layer,
    // Only popups hidden in response to SW_PARENTCLOSING are reopened.
    hidden_by_owner: bool,
    shell_announced: bool,
    shell_flashing: bool,
    pub(crate) flash_serial: u64,
    pressed_caption: usize,
    gesture: Option<nonclient::Gesture>,
    // A snapped window keeps its target through minimize and maximize.
    // The normal rectangle remains the pre-snap placement.
    pub(crate) arranged: Option<RECT>,
    close_pending: bool,
    animating: bool,
    pub rect: RECT,
    pub client: RECT,
    /// Window rect to return to from minimized/maximized.
    pub normal: RECT,
    min_pos: POINT,
    pub visible: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub(crate) restore_maximized: bool,
    pub enabled: bool,
    pub topmost: bool,
    pub native: bool,
    pub native_control: bool,
    pub message_only: bool,
    pub destroying: bool,
    paint: paint::PaintState,
    pub nc_activated: bool,
    /// Set by `SetWindowLong(GWL_STYLE / GWL_EXSTYLE)` so the next `SetWindowPos` /
    /// `MoveWindow` flushes style mask changes to AppKit even without `SWP_FRAMECHANGED`.
    pub style_dirty: bool,
    pub(super) child_dpi_message: bool,
    /// NtUserSetWindowFNID records the builtin behind a derived class.
    /// Ordinary GetClassName still reports the class used at creation.
    pub(crate) builtin_class: Option<&'static str>,
    /// Window-local registration is independent of the thread's capability count.
    pub(crate) touchpad_registration: Option<Arc<()>>,
    /// Only the already foreground-eligible owning process is supported.
    pub(crate) foreground_self: bool,
    /// Ordinal #2005 (`SetChildWindowNoActivate`): suppress mouse activation.
    pub(crate) child_no_activate: bool,
    /// Per-window non-client DPI scaling state (`EnableNonClientDpiScaling` / `#2703`).
    pub(crate) nc_dpi_scaling: bool,
    /// Ordinal #2709/#2710 (`EnableWindowGDIScaledDpiMessage`) opt-in flag.
    pub(crate) gdi_scaled_dpi_message: bool,
    /// Ordinal #2656 (`EnableMouseInPointerForWindow`) per-window mouse-in-pointer flag.
    pub(crate) mouse_in_pointer: bool,
    /// Inherited `HMONITOR` override set by `NtUserInheritWindowMonitor`, cleared on move or reset.
    pub(crate) inherited_monitor: Option<usize>,
    /// Suppresses `WM_DISPLAYCHANGE` delivery (`NtUserSuppressWindowDisplayChange`).
    pub(crate) suppress_display_change: bool,
    /// Per-window application IME compatibility level (`NtUserGetAppImeLevel` / `NtUserSetAppImeLevel`).
    pub(crate) app_ime_level: u32,
    /// Per-window touch/pen visual feedback overrides (`FEEDBACK_TYPE` 1..=11).
    pub(crate) feedback_settings: [Option<bool>; 12],
    /// Per-control PMv2 dialog DPI change behavior (`DCDC_*` bitmask).
    pub(crate) dialog_ctrl_dpi_behavior: u32,
    /// Dialog state pointer stored via `NtUserSetDialogPointer`.
    pub(crate) dialog_pointer: usize,
    /// Message box marker flag (`WFMSGBOX`, set via `NtUserSetMsgBox`).
    pub(crate) is_msgbox: bool,
    /// Z-order window band (`ZBID_*`, default `ZBID_DESKTOP = 1`).
    pub(crate) window_band: u32,
    pub(super) message_capabilities: super::misc::MessageCapabilities,
    /// Explicit window DPI override (`NtUserSetDpiForWindow` / `NtUserForceWindowToDpiForTest`).
    pub(crate) override_dpi: Option<u32>,
    /// True while DPI change notifications are deferred (`NtUserDeferWindowDpiChanges`).
    pub(crate) dpi_changes_deferred: bool,
    /// Deferred target DPI awaiting `NtUserRestoreWindowDpiChanges`.
    pub(crate) deferred_dpi: Option<u32>,
    /// Saved DPI override prior to `NtUserDeferWindowDpiChanges`.
    pub(crate) pre_defer_dpi: Option<u32>,
    /// Last IME show status delivered to this window (`NtUserBroadcastImeShowStatusChange` / `NtUserCheckImeShowStatusInThread`).
    pub(crate) ime_show_notified: Option<bool>,
}

pub struct Window {
    pub hwnd: usize,
    pub tid: u32,
    pub class: Arc<Class>,
    print_depth: AtomicUsize,
    // A native swapchain need not allocate a GDI frame. Nonclient
    // rendering begins with the first request for a window DC.
    outer_dc: AtomicUsize,
    // DPI metadata is captured at creation, not read from the caller
    // querying this window from a potentially different UI thread.
    pub(super) dpi_context: u32,
    pub(super) dpi_hosting: i32,
    d: Mutex<WinData>,
}

thread_local! {
    static ANCESTRY_LOCK_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static ANCESTRY_DIRTY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Defers HWND filter ancestry invalidation and waiter wakes until every
/// window table / `WinData` lock held on the current thread is released.
struct AncestryLockScope;

impl AncestryLockScope {
    #[inline]
    fn enter() -> Self {
        let _ = ANCESTRY_LOCK_DEPTH.try_with(|d| d.set(d.get() + 1));
        Self
    }
}

impl Drop for AncestryLockScope {
    #[inline]
    fn drop(&mut self) {
        let flush = ANCESTRY_LOCK_DEPTH
            .try_with(|d| {
                let next = d.get().saturating_sub(1);
                d.set(next);
                next == 0
                    && ANCESTRY_DIRTY
                        .try_with(|dirty| dirty.replace(false))
                        .unwrap_or(false)
            })
            .unwrap_or(false);
        if flush {
            message::on_window_ancestry_changed();
        }
    }
}

#[inline]
fn mark_ancestry_dirty() {
    message::invalidate_ancestry();
    let Ok(in_scope) = ANCESTRY_LOCK_DEPTH.try_with(|d| d.get() > 0) else {
        message::on_window_ancestry_changed();
        return;
    };
    if in_scope {
        let _ = ANCESTRY_DIRTY.try_with(|dirty| dirty.set(true));
    } else {
        message::on_window_ancestry_changed();
    }
}

pub struct WinDataGuard<'a> {
    window: &'a Window,
    guard: Option<MutexGuard<'a, WinData>>,
    mutated: bool,
    orig_parent: usize,
    orig_child: bool,
    _scope: AncestryLockScope,
}

impl std::ops::Deref for WinDataGuard<'_> {
    type Target = WinData;
    fn deref(&self) -> &WinData {
        self.guard.as_ref().unwrap()
    }
}

impl std::ops::DerefMut for WinDataGuard<'_> {
    fn deref_mut(&mut self) -> &mut WinData {
        self.mutated = true;
        self.guard.as_mut().unwrap()
    }
}

impl Drop for WinDataGuard<'_> {
    fn drop(&mut self) {
        let Some(guard) = self.guard.take() else {
            return;
        };
        let ancestry_changed = self.mutated
            && (guard.parent != self.orig_parent
                || (guard.style & ws::CHILD != 0) != self.orig_child);
        // Lock order: table -> window -> projection -> VM. Publish in mutation
        // order without reacquiring the table or looking up another window.
        if self.mutated && projection516::is_active() {
            projection516::sync_window(self.window, &guard);
        }
        if ancestry_changed {
            mark_ancestry_dirty();
        }
        drop(guard);
    }
}

impl Window {
    pub fn data(&self) -> WinDataGuard<'_> {
        let scope = AncestryLockScope::enter();
        let guard = self.d.lock().unwrap_or_else(|e| e.into_inner());
        let orig_parent = guard.parent;
        let orig_child = guard.style & ws::CHILD != 0;
        WinDataGuard {
            window: self,
            guard: Some(guard),
            mutated: false,
            orig_parent,
            orig_child,
            _scope: scope,
        }
    }
}

#[derive(Default)]
struct Table {
    map: super::meter::UserMap<usize, Arc<Window>>,
    desktop: desktop::Shell,
    /// Top-level windows, front to back.
    zorder: Vec<usize>,
    /// Child windows in front-to-back order, filtered by parent on lookup.
    children: Vec<usize>,
}

fn table() -> &'static RwLock<Table> {
    static T: OnceLock<RwLock<Table>> = OnceLock::new();
    T.get_or_init(Default::default)
}

static NEXT_HWND: AtomicUsize = AtomicUsize::new(0x0001_0040);

pub(super) fn full_window_handle(hwnd: usize) -> usize {
    let low = hwnd & 0xffff;
    if hwnd > u16::MAX as usize && hwnd != (low as i16 as isize) as usize {
        return hwnd;
    }
    if matches!(low, 0 | 0xffff | 0xfffe | 0xfffd) { return hwnd; }
    if low == DESKTOP_HWND & 0xffff { return DESKTOP_HWND; }
    let t = table().read().unwrap();
    let mut candidates = t.map.keys().copied().filter(|&h| h & 0xffff == low);
    match (candidates.next(), candidates.next()) {
        (Some(h), None) => h,
        _ => hwnd,
    }
}

pub fn get(hwnd: usize) -> Option<Arc<Window>> {
    table().read().unwrap().map.get(&hwnd).cloned()
}

pub fn exists(hwnd: usize) -> bool {
    table().read().unwrap().map.contains_key(&hwnd)
}

/// Serialize a short state update with `free_window`. The closure must not
/// call guest code or enter the window table again.
pub(crate) fn with_live_window<T>(hwnd: usize, f: impl FnOnce(&Window) -> T) -> Option<T> {
    let _ancestry = AncestryLockScope::enter();
    let t = table().read().unwrap();
    Some(f(t.map.get(&hwnd)?))
}

/// Revalidate both ends of a positioning operation after window callbacks.
/// As with `with_live_window`, the closure runs under the table read lock.
pub(crate) fn with_position_targets<T>(
    target: &Arc<Window>,
    after: Option<&Arc<Window>>,
    f: impl FnOnce(&Window) -> T,
) -> Option<T> {
    let _ancestry = AncestryLockScope::enter();
    let t = table().read().unwrap();
    let matches = |w: &Arc<Window>| t.map.get(&w.hwnd).is_some_and(|live| Arc::ptr_eq(live, w));
    (matches(target) && after.is_none_or(matches)).then(|| f(target))
}

pub(super) fn is_child_no_activate(mut hwnd: usize) -> bool {
    for _ in 0..64 {
        let Some(w) = get(hwnd) else {
            return false;
        };
        let d = w.data();
        if d.style & ws::CHILD == 0 {
            return false;
        }
        if d.child_no_activate {
            return true;
        }
        if d.parent == 0 || d.parent == hwnd {
            return false;
        }
        hwnd = d.parent;
    }
    false
}

pub(super) fn caption_button_pressed(hwnd: usize, index: usize) -> bool {
    (2..=5).contains(&index) && get(hwnd).is_some_and(|w| w.data().pressed_caption == index)
}

pub(crate) fn window_shape(hwnd: usize) -> Option<crate::misc::gdi32::RegionData> {
    get(hwnd).and_then(|w| w.data().shape.clone())
}

pub(crate) fn unload_class_module(selector: u16) -> bool {
    let windows = table().read().unwrap();
    class::unload_module(selector, |c| windows.map.values().any(|w| Arc::ptr_eq(&w.class, c)))
}

// Window table -> class table -> projection. A pending CreateWindowEx
// rechecks the same Arc under the window write lock before inserting it.
pub(super) fn with_unused_class(c: &Arc<Class>, remove: impl FnOnce() -> BOOL) -> BOOL {
    let t = table().read().unwrap();
    if t.map.values().any(|w| Arc::ptr_eq(&w.class, c)) {
        set_error(e::CLASS_HAS_WINDOWS);
        return FALSE;
    }
    remove()
}

pub fn top_level_windows() -> Vec<usize> {
    table().read().unwrap().zorder.clone()
}

pub fn windows_of_thread(tid: u32) -> Vec<usize> {
    table().read().unwrap().map.values().filter(|w| w.tid == tid).map(|w| w.hwnd).collect()
}

// Z-order groups adapted from Wine 12.0-rc2 server/window.c link_window,
// copyright 2001 Alexandre Julliard, LGPL-2.1-or-later. The table lock
// serializes order with WS_EX_TOPMOST. Inspect one window at a time.
fn reorder(t: &mut Table, hwnd: usize, mut after: usize, child: bool) {
    if hwnd == after {
        return;
    }
    let Some(win) = t.map.get(&hwnd) else { return };
    let (parent, owner, mut topmost) = {
        let d = win.data();
        (d.parent, d.owner, d.topmost)
    };
    if after == HWND_NOTOPMOST {
        if !topmost {
            return;
        }
        topmost = false;
        after = HWND_TOP;
    }
    let order = if child { &mut t.children } else { &mut t.zorder };
    let Some(old) = order.iter().position(|&h| h == hwnd) else { return };
    let sibling_topmost = |h: usize| {
        if h == hwnd { return None; }
        let d = t.map.get(&h)?.data();
        (d.parent == parent).then_some(d.topmost)
    };
    let next = match after {
        HWND_TOPMOST => {
            topmost = true;
            0
        }
        HWND_BOTTOM => {
            topmost = false;
            order.len()
        }
        HWND_TOP if topmost => 0,
        HWND_TOP => order.iter().position(|&h| {
            let Some(pinned) = sibling_topmost(h) else { return false };
            if pinned && h == owner { topmost = true; }
            !pinned || topmost
        }).unwrap_or(order.len()),
        other => {
            let Some(index) = order.iter().position(|&h| h == other) else { return };
            let Some(pinned) = sibling_topmost(other) else { return };
            if !pinned {
                topmost = false;
            } else if order[index + 1..].iter().copied().find_map(sibling_topmost) == Some(true) {
                topmost = true;
            }
            index + 1
        }
    };
    order.remove(old);
    order.insert(next - usize::from(next > old), hwnd);
    if !child {
        projection516::sync_order(order);
    }
    let mut d = win.data();
    d.topmost = topmost;
    if topmost {
        d.exstyle |= ws::EX_TOPMOST;
    } else {
        d.exstyle &= !ws::EX_TOPMOST;
    }
}

/// Is `h` a (direct or indirect) child of `parent`?
pub fn is_child_of(h: usize, parent: usize) -> bool {
    let mut cur = h;
    for _ in 0..64 {
        let Some(w) = get(cur) else { return false };
        let d = w.data();
        if d.style & ws::CHILD == 0 || d.parent == 0 {
            return false;
        }
        if d.parent == parent {
            return true;
        }
        cur = d.parent;
    }
    false
}

/// Snapshot all `WS_CHILD` descendants of `root` reachable within 64 hops
/// (matching [`is_child_of`]) across all threads, sorted for binary search.
/// Must be called outside `handles::wait_lock()`.
pub(super) fn snapshot_child_descendants(root: usize) -> Option<Arc<[usize]>> {
    let mut edges: Vec<(usize, usize)> = Vec::new();
    let mut has_direct_child = false;
    {
        let t = table().read().unwrap();
        for (&hwnd, w) in t.map.iter() {
            let d = w.data();
            if d.style & ws::CHILD != 0 && d.parent != 0 {
                if d.parent == root {
                    has_direct_child = true;
                }
                edges.push((d.parent, hwnd));
            }
        }
    }
    if !has_direct_child {
        return None;
    }
    edges.sort_unstable_by_key(|&(parent, _)| parent);
    let mut descendants: Vec<usize> = Vec::new();
    let mut visited = std::collections::HashSet::new();
    visited.insert(root);
    let mut frontier = vec![root];
    let mut next_frontier = Vec::new();
    for _ in 0..64 {
        next_frontier.clear();
        for parent in frontier.drain(..) {
            let start = edges.partition_point(|&(p, _)| p < parent);
            for &(p, child) in &edges[start..] {
                if p != parent {
                    break;
                }
                if visited.insert(child) {
                    descendants.push(child);
                    next_frontier.push(child);
                }
            }
        }
        if next_frontier.is_empty() {
            break;
        }
        std::mem::swap(&mut frontier, &mut next_frontier);
    }
    if descendants.is_empty() {
        return None;
    }
    descendants.sort_unstable();
    Some(Arc::from(descendants))
}

fn layout_child(d: &WinData) -> bool {
    d.parent != 0 && d.parent != DESKTOP_HWND
}

fn is_top_level(d: &WinData) -> bool {
    !layout_child(d) && !d.message_only
}

pub(crate) fn message_only_windows() -> Vec<usize> {
    let t = table().read().unwrap();
    let mut v: Vec<usize> = t
        .map
        .values()
        .filter(|w| w.data().message_only)
        .map(|w| w.hwnd)
        .collect();
    v.sort();
    v
}

fn require(hwnd: usize) -> Option<Arc<Window>> {
    let w = get(hwnd);
    if w.is_none() {
        set_error(e::INVALID_WINDOW_HANDLE);
    }
    w
}

/// Call the window's current window procedure (on the calling thread).
pub fn call_window_proc(hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(w) = get(hwnd) else { return 0 };
    let (p, ansi) = {
        let d = w.data();
        (d.wndproc, encoding::proc_is_ansi(&w, &d))
    };
    if p == 0 {
        return 0;
    }
    if p == super::WNDPROC_HANDLE_DEF_DLG_A && super::dialog::unicode(hwnd) == Some(false) {
        return unsafe { super::dialog::dispatch_ansi(hwnd as HWND, msg, wparam, lparam) };
    }
    unsafe { dispatch_converted_proc(p, hwnd as HWND, msg, wparam, lparam, false, ansi) }
}

// ---------------------------------------------------------------------------
// Non-client metrics
// ---------------------------------------------------------------------------

/// Win32 pixels per macOS point on the primary display.
pub fn scale() -> f64 {
    crate::macos::display::scale()
}

/// (left, top, right, bottom) non-client insets in pixels for a style at a
/// specific display scale factor.
///
/// Top-level `WS_CAPTION` windows without extra Win32 frame edge styles keep
/// macOS AppKit's titlebar-only inset `(0, 28*s, 0, 0)` so `AdjustWindowRect*`
/// and `GetClientRect` stay consistent with native `NSWindow` frames.
/// Captionless border/dialog styles, menu bars, tool-window captions, and
/// extended edge styles (`WS_EX_CLIENTEDGE`, `WS_EX_STATICEDGE`,
/// `WS_EX_DLGMODALFRAME`) follow Wine 11.23 `dlls/win32u/defwnd.c`
/// `adjust_window_rect` (LGPL-2.1-or-later).
pub fn nc_insets_for_scale(style: u32, exstyle: u32, s: f64) -> (i32, i32, i32, i32) {
    nc_insets_for_scale_menu(style, exstyle, false, s)
}

fn nc_insets_for_scale_menu(style: u32, exstyle: u32, menu: bool, s: f64) -> (i32, i32, i32, i32) {
    if crate::macos::single_surface_mode() {
        return (0, 0, 0, 0);
    }
    let scale = s.max(0.5);
    let mut border = 0i32;
    let has_caption = (style & ws::CAPTION) == ws::CAPTION;

    // Extended edge styles (Wine 11.23 defwnd.c adjust_window_rect).
    if (exstyle & (ws::EX_STATICEDGE | ws::EX_DLGMODALFRAME)) == ws::EX_STATICEDGE {
        border += (1.0 * scale).round() as i32;
    } else if (exstyle & ws::EX_DLGMODALFRAME) != 0 {
        border += (3.0 * scale).round() as i32;
    }
    if (exstyle & ws::EX_CLIENTEDGE) != 0 {
        border += (2.0 * scale).round() as i32;
    }

    // Captionless border/dialog styles. Top-level WS_CAPTION windows on macOS
    // use AppKit's borderless side/bottom frame so CreateWindowEx + GetClientRect
    // round-trip cleanly.
    if has_caption && style & (ws::CHILD | ws::THICKFRAME) == (ws::CHILD | ws::THICKFRAME) {
        // Captioned MDI children have their own guest frame. Unlike the
        // native top-level caption these borders are actual size targets.
        border += (4.0 * scale).round() as i32;
    } else if !has_caption {
        if (style & ws::THICKFRAME) != 0 {
            border += (4.0 * scale).round() as i32;
        } else if (style & ws::DLGFRAME) != 0 {
            border += (3.0 * scale).round() as i32;
        } else if (style & ws::BORDER) != 0 {
            border += (1.0 * scale).round() as i32;
        }
    }

    let mut top = border;
    // Captioned children (notably MDI windows) reserve the same title
    // height. Their maximized outer frame extends above the parent client.
    if has_caption {
        let cap_pt = if (exstyle & ws::EX_TOOLWINDOW) != 0 {
            22.0
        } else {
            crate::macos::titlebar_height_pt()
        };
        top += (cap_pt * scale).round() as i32;
    }
    if menu {
        // SM_CYMENU = 20 at 96 DPI (Wine 11.23 ncm.iMenuHeight + 1).
        top += (20.0 * scale).round() as i32;
    }

    (border, top, border, border)
}

/// (left, top, right, bottom) non-client insets in pixels for a style.
pub fn nc_insets(style: u32, exstyle: u32) -> (i32, i32, i32, i32) {
    nc_insets_for_scale(style, exstyle, scale())
}

// Scrollbars consume client space at WM_NCCALCSIZE time. AdjustWindowRectEx
// only accounts for the surrounding frame and menu.
const SCROLLBAR_EXTENT: i32 = 17; // SM_CXVSCROLL and SM_CYHSCROLL
fn left_scrollbar(exstyle: u32) -> bool {
    const LEFTSCROLLBAR: u32 = 0x4000;
    const LAYOUTRTL: u32 = 0x0040_0000;
    (exstyle & LEFTSCROLLBAR != 0) ^ (exstyle & LAYOUTRTL != 0)
}

pub fn client_from_window_for_scale(r: &RECT, style: u32, exstyle: u32, s: f64) -> RECT {
    let (l, t, rr, b) = nc_insets_for_scale(style, exstyle, s);
    let mut c = RECT::new(
        r.left.saturating_add(l), r.top.saturating_add(t),
        r.right.saturating_sub(rr), r.bottom.saturating_sub(b),
    );
    if style & ws::VSCROLL != 0 && c.right.saturating_sub(c.left) >= SCROLLBAR_EXTENT {
        if left_scrollbar(exstyle) {
            c.left += SCROLLBAR_EXTENT;
        } else {
            c.right -= SCROLLBAR_EXTENT;
        }
    }
    if style & ws::HSCROLL != 0 && c.bottom.saturating_sub(c.top) > SCROLLBAR_EXTENT {
        c.bottom -= SCROLLBAR_EXTENT;
    }
    if c.right < c.left {
        c.right = c.left;
    }
    if c.bottom < c.top {
        c.bottom = c.top;
    }
    c
}

pub fn client_from_window(r: &RECT, style: u32, exstyle: u32) -> RECT {
    client_from_window_for_scale(r, style, exstyle, scale())
}

pub fn window_from_client_for_scale(c: &RECT, style: u32, exstyle: u32, s: f64) -> RECT {
    let (mut l, t, mut r, mut b) = nc_insets_for_scale(style, exstyle, s);
    if style & ws::VSCROLL != 0 {
        if left_scrollbar(exstyle) {
            l += SCROLLBAR_EXTENT;
        } else {
            r += SCROLLBAR_EXTENT;
        }
    }
    if style & ws::HSCROLL != 0 {
        b += SCROLLBAR_EXTENT;
    }
    RECT::new(c.left.saturating_sub(l), c.top.saturating_sub(t),
              c.right.saturating_add(r), c.bottom.saturating_add(b))
}

pub fn window_from_client(c: &RECT, style: u32, exstyle: u32) -> RECT {
    window_from_client_for_scale(c, style, exstyle, scale())
}

unsafe fn adjust(r: *mut RECT, style: u32, menu: BOOL, exstyle: u32, s: f64) -> BOOL {
    if r.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest_buffer(r, 1, true) {
        return FALSE;
    }
    let cur = r.read_unaligned();
    let (l, t, rr, b) = nc_insets_for_scale_menu(style, exstyle, menu != 0, s);
    r.write_unaligned(RECT::new(cur.left.saturating_sub(l), cur.top.saturating_sub(t),
                                cur.right.saturating_add(rr), cur.bottom.saturating_add(b)));
    TRUE
}

pub unsafe extern "win64" fn AdjustWindowRectEx(r: *mut RECT, style: u32, menu: BOOL, exstyle: u32) -> BOOL {
    adjust(r, style, menu, exstyle, scale())
}

pub unsafe extern "win64" fn AdjustWindowRect(r: *mut RECT, style: u32, menu: BOOL) -> BOOL {
    adjust(r, style, menu, 0, scale())
}

pub unsafe extern "win64" fn AdjustWindowRectExForDpi(r: *mut RECT, style: u32, menu: BOOL, exstyle: u32, dpi_arg: u32) -> BOOL {
    if dpi_arg == 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let s = dpi_arg as f64 / 96.0;
    adjust(r, style, menu, exstyle, s)
}

// ---------------------------------------------------------------------------
// Native backend glue
// ---------------------------------------------------------------------------

fn native_desc(w: &Window, d: &WinData) -> crate::macos::NativeDesc {
    // Guest topmost groups apply even on a virtual desktop. Only promote a
    // host window when the user explicitly opted into fullscreen takeover.
    let allow_topmost = !crate::macos::single_surface_mode() && crate::macos::fullscreen_takeover();
    crate::macos::NativeDesc {
        client: d.client,
        style: d.style,
        exstyle: if allow_topmost { d.exstyle } else { d.exstyle & !ws::EX_TOPMOST },
        title: String::from_utf16_lossy(&d.text),
        topmost: allow_topmost && d.topmost,
        dblclks: w.class.style.load(Ordering::Relaxed) & class::CS_DBLCLKS != 0,
    }
}

/// Events from the AppKit backend (main thread). They are re-dispatched as
/// internal calls on the window's owner thread.
#[derive(Clone, Copy, Debug)]
pub enum NativeEvent {
    /// The native content rect changed (user resize/move, zoom, screen change).
    Frame { client: RECT },
    /// The window moved to a monitor with a different backing scale / DPI.
    DpiChanged { dpi: u32, client: RECT },
    /// The display resolution or screen topology changed (`WM_DISPLAYCHANGE`).
    DisplayChanged { bpp: u32, width: i32, height: i32 },
    CloseRequested,
    Activated(bool),
    Minimized(bool),
    EnterSizeMove,
    ExitSizeMove,
}

pub fn native_event(hwnd: usize, ev: NativeEvent) {
    let Some(w) = get(hwnd) else { return };
    let Some(q) = message::queue_of(w.tid) else { return };
    log::trace!("native event {hwnd:#x}: {ev:?}");
    q.call(move || unsafe { handle_native_event(hwnd, ev) });
}

unsafe fn handle_native_event(hwnd: usize, ev: NativeEvent) {
    let Some(w) = get(hwnd) else { return };
    match ev {
        NativeEvent::Frame { client } => {
            let (style, exstyle, minimized, cur_rect, cur_client) = {
                let d = w.data();
                (d.style, d.exstyle, d.minimized, d.rect, d.client)
            };
            if minimized {
                return;
            }
            let s = crate::macos::display::scale_for_rect(&client);
            let r = window_from_client_for_scale(&client, style, exstyle, s);
            if cur_rect == r && cur_client == client {
                return;
            }
            // Do not echo the native AppKit frame back unless WM_WINDOWPOSCHANGING overrides it.
            set_window_pos_core(&w, 0, r.left, r.top, r.width(), r.height(), SWP_NOZORDER | SWP_NOACTIVATE, false, false);
        }
        NativeEvent::DpiChanged { dpi: new_dpi, client } => {
            let (style, exstyle, minimized) = {
                let d = w.data();
                (d.style, d.exstyle, d.minimized)
            };
            if minimized {
                return;
            }
            let s = (new_dpi.max(48) as f64) / 96.0;
            let initial_suggested = window_from_client_for_scale(&client, style, exstyle, s);
            let mut suggested = initial_suggested;
            let wp = ((new_dpi & 0xFFFF) | ((new_dpi & 0xFFFF) << 16)) as WPARAM;
            if !dpi_changes::notify(&w, wp, &mut suggested) {
                return;
            }
            if !exists(hwnd) {
                return;
            }
            let cur = w.data().rect;
            if cur != suggested {
                let sync_native = suggested != initial_suggested;
                set_window_pos_core(
                    &w,
                    0,
                    suggested.left,
                    suggested.top,
                    suggested.width(),
                    suggested.height(),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                    false,
                    sync_native,
                );
            }
        }
        NativeEvent::DisplayChanged { bpp, width, height } => {
            if !w.data().suppress_display_change {
                send_message(hwnd, wm::DISPLAYCHANGE, bpp as WPARAM, make_long(width, height));
            }
        }
        NativeEvent::CloseRequested => {
            send_message(hwnd, wm::SYSCOMMAND, super::defproc::SC_CLOSE, 0);
        }
        NativeEvent::Activated(true) => super::input::set_active_window(hwnd, true),
        NativeEvent::Activated(false) => super::input::native_deactivated(hwnd),
        NativeEvent::Minimized(m) => {
            let cur = w.data().minimized;
            if cur != m {
                show_window_impl(&w, if m { SW_SHOWMINNOACTIVE } else { SW_RESTORE }, false);
            }
        }
        NativeEvent::EnterSizeMove => {
            send_message(hwnd, wm::ENTERSIZEMOVE, 0, 0);
        }
        NativeEvent::ExitSizeMove => {
            send_message(hwnd, wm::EXITSIZEMOVE, 0, 0);
        }
    }
}

// ---------------------------------------------------------------------------
// CreateWindowEx / DestroyWindow
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct CREATESTRUCT {
    pub create_params: usize,
    pub instance: usize,
    pub menu: usize,
    pub parent: usize,
    pub cy: i32,
    pub cx: i32,
    pub y: i32,
    pub x: i32,
    pub style: i32,
    pub name: usize,
    pub class: usize,
    pub exstyle: u32,
}
const _: () = assert!(std::mem::size_of::<CREATESTRUCT>() == 80);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct WINDOWPOS {
    pub hwnd: usize,
    pub insert_after: usize,
    pub x: i32,
    pub y: i32,
    pub cx: i32,
    pub cy: i32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MINMAXINFO {
    pub reserved: POINT,
    pub max_size: POINT,
    pub max_position: POINT,
    pub min_track: POINT,
    pub max_track: POINT,
}

pub struct CreateArgs {
    pub exstyle: u32,
    pub class: ClassName,
    pub name: Vec<u16>,
    pub style: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub parent: usize,
    pub menu: usize,
    pub instance: usize,
    pub param: usize,
    pub class_ptr: usize,
    pub name_ptr: usize,
}

fn default_rect(style: u32, a: &CreateArgs) -> (i32, i32, i32, i32, i32) {
    let work = if a.parent != 0 && a.parent != HWND_MESSAGE {
        super::monitor::work_area_for_window(a.parent)
    } else {
        super::monitor::primary_work_area()
    };
    startup::info().coordinates(style, a.x, a.y, a.w, a.h, work)
}

fn single_surface_top_level_rect(style: u32) -> Option<RECT> {
    if crate::macos::single_surface_mode() && style & ws::CHILD == 0 {
        Some(super::monitor::primary_rect())
    } else {
        None
    }
}

/// On Windows, `rcWork.top` equals `rcMonitor.top` (the taskbar sits at the
/// bottom), so games frequently place full-display borderless windows at
/// `(rcWork.left, rcWork.top)` or subtract the workspace origin (`-rcWork.top`)
/// with size `(mon_w, mon_h)`. On macOS the menu bar sits at the top
/// (`work.top > rect.top`), which would shift a full-display borderless window
/// off-origin, clip one edge, and block menu-bar / Dock auto-hide. Snap any
/// full-display borderless window whose origin sits within the menu-bar /
/// work-area inset band of `mon.rect.top_left` cleanly onto `mon.rect.top_left`.
fn snap_borderless_fullscreen_rect(rect: RECT, style: u32) -> RECT {
    if style & ws::CHILD != 0 || style & ws::CAPTION == ws::CAPTION {
        return rect;
    }
    let w = rect.width();
    let h = rect.height();
    let ms = crate::user32::monitor::guest_monitors(false);
    let mon = ms
        .iter()
        .filter(|m| m.rect.intersect(&rect).is_some())
        .max_by_key(|m| {
            m.rect
                .intersect(&rect)
                .map(|r| r.width() as i64 * r.height() as i64)
                .unwrap_or(0)
        })
        .or_else(|| ms.first());
    if let Some(m) = mon {
        let left_inset = (m.work.left - m.rect.left).max(0);
        let top_inset = (m.work.top - m.rect.top).max(0);
        if w >= m.rect.width()
            && h >= m.rect.height()
            && rect.left >= m.rect.left - left_inset
            && rect.left <= m.work.left
            && rect.top >= m.rect.top - top_inset
            && rect.top <= m.work.top
        {
            return RECT::new(m.rect.left, m.rect.top, m.rect.left + w, m.rect.top + h);
        }
    }
    rect
}

/// Adjust a newly created top-level window rect only when:
/// - `PORT_WINDOW_SIZE` / `AW2_WINDOW_SIZE` explicitly overrides the initial client size,
/// - a full-display borderless window was anchored at `rcWork.top` (menu-bar offset), or
/// - a titled (`WS_CAPTION`) window's top edge would sit behind the macOS menu bar while its
///   height still fits within the work area (shift `top` down without altering width or height).
///
/// Explicit client sizes and aspect ratios are preserved untouched — never shrunk or forced to 16:9.
fn initial_top_level_rect(rect: RECT, style: u32, exstyle: u32) -> RECT {
    if style & ws::CHILD != 0 {
        return rect;
    }
    let work = super::monitor::primary_work_area();
    let (_, top_inset, _, _) = nc_insets(style, exstyle);
    if let Some((cfg_w, cfg_h)) = crate::macos::configured_window_size() {
        let max_cw = work.width().max(320);
        let max_ch = (work.height() - top_inset).max(200);
        let cw = cfg_w.min(max_cw);
        let ch = cfg_h.min(max_ch);
        let win_h = ch + top_inset;
        let wx = work.left + (work.width() - cw).max(0) / 2;
        let wy = work.top + (work.height() - win_h).max(0) / 2;
        return RECT::new(wx, wy, wx + cw, wy + win_h);
    }
    if style & ws::CAPTION != ws::CAPTION {
        return snap_borderless_fullscreen_rect(rect, style);
    }
    // Keep titled windows' titlebar accessible below the macOS menu bar when they fit.
    if rect.top < work.top && rect.height() <= work.height() {
        let dy = work.top - rect.top;
        return rect.offset(0, dy);
    }
    rect
}

const EX_NOINHERITLAYOUT: u32 = 0x0010_0000;
const EX_LAYOUTRTL: u32 = 0x0040_0000;
const EX_MDICHILD: u32 = 0x0000_0040;

// PROCESSINFO's UIAccess Z-order bit is independent of TokenUIAccess.
// Only the guest window manager consults it, never the host window backend.
pub(crate) static UIACCESS_ZORDER: AtomicBool = AtomicBool::new(false);
pub(crate) static WINDOW_FILTER_DISABLED: AtomicBool = AtomicBool::new(false);
pub(crate) const ZBID_UIACCESS: u32 = 2;

fn initial_band(parent: usize, message_only: bool, topmost: bool, style: u32) -> u32 {
    // win32kfull 26100.863 xxxCreateWindowEx, RVAs 87014 and 87095.
    if message_only {
        return 1;
    }
    if parent != 0 && parent != DESKTOP_HWND {
        return get(parent).map_or(1, |w| w.data().window_band);
    }
    if topmost && style & ws::CHILD == 0 && UIACCESS_ZORDER.load(Ordering::Acquire) {
        return ZBID_UIACCESS;
    }
    1
}

pub unsafe fn create_window(mut a: CreateArgs) -> usize {
    let Some(cls) = class::find(&a.class) else {
        log::warn!("CreateWindowEx: class {} not registered", a.class);
        set_error(e::CANNOT_FIND_WND_CLASS);
        return 0;
    };
    // CREATESTRUCT.lpCreateParams points at this allocation throughout
    // WM_NCCREATE / WM_CREATE. Keep it alive until creation callbacks finish.
    let mdi = if a.exstyle & EX_MDICHILD != 0 {
        let Some(params) = super::controls::prepare_mdi_child(&mut a) else { return 0 };
        Some(params)
    } else {
        None
    };
    let mut style = a.style;
    let mut exstyle = a.exstyle;
    let message_only = a.parent == HWND_MESSAGE;
    let parent = if message_only { 0 } else { a.parent };
    if style & ws::CHILD != 0 && (parent == 0 || !exists(parent)) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    // An owner is not a layout parent. Apply process defaults only for
    // parentless windows and inherit a layout only for actual child windows.
    if !message_only {
        if parent == 0 {
            if super::misc::process_layout() & 1 != 0 {
                exstyle |= EX_LAYOUTRTL;
            }
        } else if style & (ws::CHILD | ws::POPUP) == ws::CHILD {
            if let Some(parent) = get(parent) {
                let layout = parent.data().exstyle & (EX_LAYOUTRTL | EX_NOINHERITLAYOUT);
                if layout == EX_LAYOUTRTL {
                    exstyle |= EX_LAYOUTRTL;
                }
            }
        }
    }
    // Overlapped windows always get a caption (Windows forces WS_CLIPSIBLINGS|WS_CAPTION).
    if style & (ws::CHILD | ws::POPUP) == 0 && !message_only {
        style |= ws::CAPTION;
    }
    let (x, y, w, h, initial_show) = default_rect(style, &a);
    let tid = crate::teb::thread_id();
    let _ = message::current_queue();
    let hwnd = NEXT_HWND.fetch_add(4, Ordering::Relaxed);
    let mut rect = RECT::new(x, y, x.saturating_add(w), y.saturating_add(h));
    if !message_only {
        if let Some(locked) = single_surface_top_level_rect(style) {
            rect = locked;
        } else if style & ws::CHILD == 0 {
            rect = initial_top_level_rect(rect, style, exstyle);
        }
    }
    let (x, y, w, h) = (rect.left, rect.top, rect.width(), rect.height());
    let client = client_from_window(&rect, style, exstyle);
    let topmost = exstyle & ws::EX_TOPMOST != 0;
    let dpi_context = super::misc::thread_dpi_context();
    let win = Arc::new(Window {
        hwnd,
        tid,
        print_depth: AtomicUsize::new(0),
        outer_dc: AtomicUsize::new(0),
        dpi_context,
        dpi_hosting: super::misc::thread_dpi_hosting(),
        class: cls.clone(),
        d: Mutex::new(WinData {
            wndproc: cls.wndproc.load(Ordering::Relaxed),
            proc_ansi: None,
            style: style & !ws::VISIBLE,
            exstyle,
            parent: if style & ws::CHILD != 0 { parent } else { 0 },
            core_root: false,
            core_member: false,
            owner: if style & ws::CHILD == 0 { parent } else { 0 },
            last_active_popup: hwnd,
            id: if style & ws::CHILD != 0 { a.menu } else { 0 },
            instance: a.instance,
            userdata: 0,
            help_id: 0,
            extra: vec![0; cls.wnd_extra as usize],
            text: Vec::new(),
            icons: owned::WindowIcons::default(),
            shape: None,
            layer: layered::Layer::default(),
            hidden_by_owner: false,
            shell_announced: false,
            shell_flashing: false,
            flash_serial: 0,
            pressed_caption: 0,
            gesture: None,
            arranged: None,
            close_pending: false,
            animating: false,
            rect,
            client,
            normal: rect,
            min_pos: placement::EMPTY_POSITION,
            visible: false,
            minimized: false,
            maximized: false,
            restore_maximized: false,
            enabled: style & ws::DISABLED == 0,
            topmost,
            native: false,
            native_control: false,
            message_only,
            destroying: false,
            paint: paint::PaintState::default(),
            nc_activated: false,
            style_dirty: false,
            child_dpi_message: false,
            builtin_class: None,
            touchpad_registration: None,
            foreground_self: false,
            child_no_activate: false,
            nc_dpi_scaling: (dpi_context & 0x7fff_ffff) == 0x22 && (style & ws::CHILD == 0),
            gdi_scaled_dpi_message: false,
            mouse_in_pointer: false,
            inherited_monitor: None,
            suppress_display_change: false,
            app_ime_level: 0,
            feedback_settings: [None; 12],
            dialog_ctrl_dpi_behavior: 0,
            dialog_pointer: 0,
            is_msgbox: false,
            window_band: initial_band(parent, message_only, topmost, style),
            message_capabilities: Default::default(),
            override_dpi: None,
            dpi_changes_deferred: false,
            deferred_dpi: None,
            pre_defer_dpi: None,
            ime_show_notified: None,
        }),
    });
    {
        let _ancestry = AncestryLockScope::enter();
        let mut t = table().write().unwrap();
        if !class::still_registered(&cls) {
            set_error(e::CANNOT_FIND_WND_CLASS);
            return 0;
        }
        // win32kfull 26100.863 RVA 0x88d7d: inherit the effective bit at
        // creation, before the first guest callback. Owners are not parents.
        if style & ws::CHILD != 0 {
            if let Some(p) = t.map.get(&parent) {
                win.data().core_member = p.data().core_member;
            }
        }
        t.map.insert(hwnd, win.clone());
        mark_ancestry_dirty();
        if style & ws::CHILD != 0 {
            t.children.push(hwnd);
            if topmost {
                reorder(&mut t, hwnd, HWND_TOPMOST, true);
            }
        } else if !message_only {
            t.zorder.push(hwnd);
            reorder(&mut t, hwnd, HWND_TOP, false);
        }
    }
    if style & ws::CHILD == 0 && a.menu != 0 && super::misc::attach_menu(hwnd as HWND, a.menu) == FALSE {
        free_window(hwnd);
        return 0;
    }
    log::info!(
        "CreateWindowEx hwnd={hwnd:#x} class={} title={:?} style={style:#x} ex={exstyle:#x} rect=({x},{y} {w}x{h}) thread={tid:#x}",
        cls.name,
        String::from_utf16_lossy(&a.name),
    );

    // Insertion can promote a popup into its owner's topmost group.
    let exstyle = win.data().exstyle;
    let mut cs = CREATESTRUCT {
        create_params: a.param,
        instance: a.instance,
        menu: a.menu,
        parent: a.parent,
        cy: h,
        cx: w,
        y,
        x,
        style: style as i32,
        name: a.name_ptr,
        class: a.class_ptr,
        exstyle,
    };
    let name_z: Vec<u16> = a.name.iter().copied().chain(std::iter::once(0)).collect();
    if cs.name > u16::MAX as usize {
        cs.name = name_z.as_ptr() as usize;
    }
    let csp = &mut cs as *mut CREATESTRUCT as LPARAM;

    if style & ws::CHILD == 0 && style & (ws::CAPTION | ws::THICKFRAME) != 0 {
        let mut mmi = default_minmax(style, a.exstyle);
        send_message(hwnd, wm::GETMINMAXINFO, 0, &mut mmi as *mut MINMAXINFO as LPARAM);
    }
    if send_message(hwnd, wm::NCCREATE, 0, csp) == 0 {
        log::warn!("CreateWindowEx {hwnd:#x}: WM_NCCREATE returned FALSE");
        free_window(hwnd);
        return 0;
    }
    // WM_NCCALCSIZE: let the window compute its client area.
    let mut r = rect;
    send_message(hwnd, wm::NCCALCSIZE, 0, &mut r as *mut RECT as LPARAM);
    if !exists(hwnd) {
        return 0;
    }
    win.data().client = r;

    if style & ws::CHILD == 0 {
        if !message_only {
            let desc = native_desc(&win, &win.data());
            if let Some(actual_client) = crate::macos::window_create(hwnd, desc) {
                let mut d = win.data();
                d.native = true;
                if actual_client != d.client && !crate::macos::single_surface_mode() {
                    let s = crate::macos::display::scale_for_rect(&actual_client);
                    let actual_rect = window_from_client_for_scale(&actual_client, d.style, d.exstyle, s);
                    d.client = actual_client;
                    d.rect = actual_rect;
                    d.normal = actual_rect;
                }
                crate::macos::set_window_logical_client(hwnd, d.client);
            }
        }
    } else {
        create_native_control(&win);
    }

    if !message_only && style & ws::CHILD == 0 {
        crate::misc::imm32::initialize_window_context();
    }
    if send_message(hwnd, wm::CREATE, 0, csp) == -1 {
        log::warn!("CreateWindowEx {hwnd:#x}: WM_CREATE returned -1");
        DestroyWindow(hwnd as HWND);
        return 0;
    }
    if !exists(hwnd) {
        return 0;
    }
    // Size/move notifications (CreateWindow sends these after WM_CREATE).
    let (c, wr) = {
        let d = win.data();
        (d.client, d.rect)
    };
    let origin = client_origin_in_parent(&win, &c, &wr);
    send_message(hwnd, wm::SIZE, SIZE_RESTORED, make_long(c.width(), c.height()));
    send_message(hwnd, wm::MOVE, 0, make_long(origin.x, origin.y));

    if style & ws::VISIBLE != 0 {
        let cmd = if style & ws::MINIMIZE != 0 {
            SW_SHOWMINIMIZED
        } else if style & ws::MAXIMIZE != 0 {
            SW_MAXIMIZE
        } else {
            initial_show
        };
        show_window_impl(&win, cmd, true);
    }
    if mdi.is_some() && exists(hwnd) {
        super::controls::mdi_child_created(hwnd);
    }
    if !exists(hwnd) {
        return 0;
    }
    desktop::created(&win);
    hwnd
}

fn client_origin_in_parent(_w: &Window, c: &RECT, _r: &RECT) -> POINT {
    POINT { x: c.left, y: c.top }
}

pub(crate) fn default_minmax(style: u32, exstyle: u32) -> MINMAXINFO {
    let work = super::monitor::primary_work_area();
    let full = window_from_client(&work, style, exstyle);
    MINMAXINFO {
        reserved: POINT::default(),
        max_size: POINT { x: full.width(), y: full.height() },
        max_position: POINT { x: full.left, y: full.top },
        min_track: POINT { x: 136, y: 39 },
        max_track: POINT { x: super::misc::virtual_screen().width() + 16, y: super::misc::virtual_screen().height() + 16 },
    }
}

/// True when `hwnd` and every `WS_CHILD` ancestor up to (excluding) the
/// top-level window are visible. Used so flattened AppKit child views reflect
/// hidden/shown intermediate child containers (e.g. tabbed dialog pages).
pub(crate) fn effective_child_visible(hwnd: usize) -> bool {
    let mut cur = hwnd;
    for _ in 0..64 {
        let Some(w) = get(cur) else { return false };
        let d = w.data();
        if (d.style & ws::CHILD) == 0 {
            return true;
        }
        if !d.visible {
            return false;
        }
        cur = d.parent;
    }
    false
}

/// True when `hwnd` and every ancestor (including the root top-level window)
/// are enabled (`WS_DISABLED` clear). Used so flattened AppKit child views and
/// native click/edit callbacks respect `EnableWindow(container, FALSE)`.
pub(crate) fn effective_child_enabled(hwnd: usize) -> bool {
    let mut cur = hwnd;
    for _ in 0..64 {
        let Some(w) = get(cur) else { return false };
        let d = w.data();
        if !d.enabled {
            return false;
        }
        if (d.style & ws::CHILD) == 0 {
            return true;
        }
        cur = d.parent;
    }
    false
}

/// Propagate container visibility, enabled state, and/or frame offset changes
/// down to all descendant native AppKit controls attached to the root top-level
/// content view.
fn sync_descendant_native_controls(
    parent_hwnd: usize,
    sync_frame: bool,
    sync_vis: bool,
    sync_enabled: bool,
) {
    if !sync_frame && !sync_vis && !sync_enabled {
        return;
    }
    let mut stack = children_of(parent_hwnd);
    let mut visited = 0usize;
    while let Some(ch) = stack.pop() {
        visited += 1;
        if visited > 4096 {
            break;
        }
        let is_native_ctrl = get(ch).is_some_and(|w| w.data().native_control);
        if is_native_ctrl {
            if sync_frame {
                if let Some((_, root_rect)) = root_top_level_and_rect(ch) {
                    crate::macos::control_set_frame(ch, root_rect);
                }
            }
            if sync_vis {
                crate::macos::control_set_visible(ch, effective_child_visible(ch));
            }
            if sync_enabled {
                crate::macos::control_set_enabled(ch, effective_child_enabled(ch));
            }
        }
        stack.extend(children_of(ch));
    }
}

/// Walk up `WS_CHILD` ancestors to find the root top-level HWND and this
/// child's rectangle in that top-level window's client pixel coordinates.
pub(crate) fn root_top_level_and_rect(hwnd: usize) -> Option<(usize, RECT)> {
    let w = get(hwnd)?;
    let (mut cur, mut rect, is_child) = {
        let d = w.data();
        (d.parent, d.rect, (d.style & ws::CHILD) != 0)
    };
    if !is_child {
        return None;
    }
    let mut child = rect;
    for _ in 0..64 {
        let pw = get(cur)?;
        let pd = pw.data();
        let dx = child_layout_offset(&pd, child)?;
        if (pd.style & ws::CHILD) == 0 {
            return Some((cur, translate_rect(rect, dx, 0)?));
        }
        rect = translate_rect(rect, pd.client.left.checked_add(dx)?, pd.client.top)?;
        child = pd.rect;
        cur = pd.parent;
    }
    None
}

fn create_native_control(win: &Arc<Window>) {
    let hwnd = win.hwnd;
    if let Some(kind) = super::controls::control_kind_for_class(&win.class.name) {
        if let Some((root_hwnd, root_rect)) = root_top_level_and_rect(hwnd) {
            if get(root_hwnd).is_some_and(|rw| rw.data().native) {
                let desc = {
                    let d = win.data();
                    crate::macos::NativeControlDesc {
                        kind,
                        rect: root_rect,
                        style: d.style,
                        exstyle: d.exstyle,
                        text: String::from_utf16_lossy(&d.text),
                        enabled: d.enabled,
                        visible: false,
                    }
                };
                let mut desc = desc;
                desc.enabled = effective_child_enabled(hwnd);
                desc.visible = effective_child_visible(hwnd);
                crate::macos::control_create(hwnd, root_hwnd, desc);
                win.data().native_control = true;
            }
        }
    }
}

fn free_window(hwnd: usize) {
    let w = {
        let _ancestry = AncestryLockScope::enter();
        let mut t = table().write().unwrap();
        t.zorder.retain(|&h| h != hwnd);
        projection516::retire_window(hwnd);
        projection516::sync_order(&t.zorder);
        t.children.retain(|&h| h != hwnd);
        t.desktop.forget(hwnd);
        crate::misc::win32u::container453::on_window_destroyed(hwnd);
        crate::misc::win32u::retire_iam_window(hwnd);
        crate::misc::win32u::retire_dde_window(hwnd);
        crate::misc::win32u::con294::retire_console_window(hwnd);
        let removed = t.map.remove(&hwnd);
        if removed.is_some() {
            mark_ancestry_dirty();
        }
        removed
    };
    // Retire touch ownership before purging the queue. Late delivery must
    // not enqueue new input destined for this destroyed HWND.
    if let Some(window) = &w {
        window.data().touchpad_registration = None;
    }
    super::misc::forget_window_settings(hwnd);
    crate::misc::win32u::target301::on_window_destroyed(hwnd);
    crate::misc::win32u::delegate316::on_window_destroyed(hwnd);
    crate::misc::win32u::dial319::on_window_destroyed(hwnd);
    // The final overlay can broadcast WM_SETTINGCHANGE. Release the table first.
    crate::misc::win32u::focus301::on_window_destroyed(hwnd);
    crate::misc::win32u::retire_activation_window(hwnd);
    crate::misc::win32u::retire_magnification_window(hwnd);
    crate::misc::win32u::retire_dcomp_target_window(hwnd);
    crate::misc::combase::comwin110::on_window_destroyed(hwnd);
    if let Some(w) = w {
        if let Some(q) = message::queue_of(w.tid) {
            {
                let mut slots = q.dispatcher_windows.lock().unwrap_or_else(|e| e.into_inner());
                for slot in slots.iter_mut() {
                    if slot.as_ptr() == Arc::as_ptr(&w) {
                        *slot = Default::default();
                    }
                }
            }
            q.purge_window(hwnd);
        }
        let (native, native_control) = {
            let d = w.data();
            (d.native, d.native_control)
        };
        if native {
            crate::macos::window_destroy(hwnd);
        }
        if native_control {
            crate::macos::control_destroy(hwnd);
        }
    }
    drawing::forget(hwnd);
    tracking::forget(hwnd);
    flash::forget(hwnd);
    dce::forget(hwnd);
    crate::misc::gdi32::forget_window_dc(hwnd);
    crate::misc::shell32::forget_window_properties(hwnd);
    super::input::forget_window(hwnd);
    super::misc::forget_window_menus(hwnd);
    super::misc::forget_clipboard_window(hwnd);
    super::misc::forget_device_notifications(hwnd);
    super::misc::forget_hotkeys(hwnd);
    crate::misc::uxtheme::forget_window_subclasses(hwnd);
    crate::misc::winmm::forget_joy_capture_window(hwnd);
    super::dialog::forget_dialog(hwnd);
    super::controls::forget_control(hwnd);
    super::defproc::switcher::destroyed(hwnd);
    forget_window_props(hwnd);
}

/// Keep guest text bounded as in SendMessageA. UTF-16 text can contain
/// unpaired surrogate units and must round-trip through GetWindowTextW.
pub(super) unsafe fn read_window_text(ptr: *const u8, ansi: bool) -> Option<Vec<u16>> {
    const MAX_UNITS: usize = 16 * 1024 * 1024;
    let units = if ptr.is_null() {
        Some(Vec::new())
    } else if ansi {
        guest::text(ptr, true, MAX_UNITS).map(|s| s.encode_utf16().collect())
    } else {
        guest::wide_units(ptr.cast(), MAX_UNITS)
    };
    if units.is_none() {
        set_error(e::NOACCESS);
    }
    units
}

unsafe fn read_class_name(ptr: *const u8, ansi: bool) -> Option<ClassName> {
    if is_int_resource(ptr.cast()) {
        return Some(ClassName::Atom(ptr as usize as ATOM));
    }
    let Some(name) = guest::text(ptr, ansi, 65_536) else {
        set_error(e::NOACCESS);
        return None;
    };
    Some(ClassName::Name(name))
}

pub unsafe fn create_window_w(
    exstyle: u32,
    class: LPCWSTR,
    name: LPCWSTR,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: HWND,
    menu: usize,
    inst: HINSTANCE,
    param: LPVOID,
) -> HWND {
    if class.is_null() {
        set_error(e::CANNOT_FIND_WND_CLASS);
        return std::ptr::null_mut();
    }
    let Some(class_name) = read_class_name(class.cast(), false) else {
        return std::ptr::null_mut();
    };
    let window_name = if is_int_resource(name) {
        Vec::new()
    } else if let Some(text) = read_window_text(name.cast(), false) {
        text
    } else {
        return std::ptr::null_mut();
    };
    let a = CreateArgs {
        exstyle,
        class: class_name,
        name: window_name,
        style,
        x,
        y,
        w,
        h,
        parent: parent as usize,
        menu,
        instance: inst as usize,
        param: param as usize,
        class_ptr: class as usize,
        name_ptr: name as usize,
    };
    create_window(a) as HWND
}

pub unsafe extern "win64" fn CreateWindowExW(
    exstyle: u32,
    class: LPCWSTR,
    name: LPCWSTR,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: HWND,
    menu: usize,
    inst: HINSTANCE,
    param: LPVOID,
) -> HWND {
    if let Some(result) = super::controls::wow::create_hook(&mut CREATESTRUCT {
        create_params: param as usize, instance: inst as usize, menu, parent: parent as usize,
        cy: h, cx: w, y, x, style: style as i32, name: name as usize, class: class as usize, exstyle,
    }, class, TRUE) {
        return result;
    }
    create_window_w(exstyle, class, name, style, x, y, w, h, parent, menu, inst, param)
}

pub unsafe extern "win64" fn CreateWindowExA(
    exstyle: u32,
    class: LPCSTR,
    name: LPCSTR,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: HWND,
    menu: usize,
    inst: HINSTANCE,
    param: LPVOID,
) -> HWND {
    let cls_w;
    let cls_ptr = if is_int_resource(class as *const u16) {
        class as *const u16
    } else {
        let Some(ClassName::Name(s)) = read_class_name(class, true) else {
            return std::ptr::null_mut();
        };
        cls_w = crate::strings::to_wide_z(&s);
        cls_w.as_ptr()
    };
    if let Some(result) = super::controls::wow::create_hook(&mut CREATESTRUCT {
        create_params: param as usize, instance: inst as usize, menu, parent: parent as usize,
        cy: h, cx: w, y, x, style: style as i32, name: name as usize, class: class as usize, exstyle,
    }, cls_ptr, FALSE) {
        return result;
    }
    let mut name_w;
    let name_ptr = if is_int_resource(name.cast()) {
        name.cast()
    } else {
        let Some(units) = read_window_text(name, true) else { return std::ptr::null_mut() };
        name_w = units;
        name_w.push(0);
        name_w.as_ptr()
    };
    create_window_w(exstyle, cls_ptr, name_ptr, style, x, y, w, h, parent, menu, inst, param)
}

pub unsafe extern "win64" fn DestroyWindow(hwnd: HWND) -> BOOL {
    let hwnd = hwnd as usize;
    let Some(w) = require(hwnd) else { return FALSE };
    if w.tid != crate::teb::thread_id() {
        set_error(5); // ERROR_ACCESS_DENIED
        return FALSE;
    }
    {
        let mut d = w.data();
        if d.destroying {
            return TRUE;
        }
        d.destroying = true;
    }
    log::info!("DestroyWindow {hwnd:#x}");
    desktop::destroyed(&w);
    // Hide first (sends WINDOWPOSCHANGING/CHANGED), then deactivate.
    if w.data().visible {
        set_window_pos_impl(&w, 0, 0, 0, 0, 0, SWP_HIDEWINDOW | SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE, true);
    }
    super::input::window_going_away(hwnd);
    send_message(hwnd, wm::DESTROY, 0, 0);
    // Children (and owned windows) go first-to-last.
    let children: Vec<usize> = {
        let t = table().read().unwrap();
        t.map
            .values()
            .filter(|c| {
                let d = c.data();
                d.parent == hwnd || (is_top_level(&d) && d.owner == hwnd)
            })
            .map(|c| c.hwnd)
            .collect()
    };
    for c in children {
        DestroyWindow(c as HWND);
    }
    super::controls::destroy_window_caret(hwnd);
    send_message(hwnd, wm::NCDESTROY, 0, 0);
    free_window(hwnd);
    TRUE
}

pub unsafe extern "win64" fn IsWindow(hwnd: HWND) -> BOOL {
    exists(hwnd as usize) as BOOL
}

pub unsafe extern "win64" fn IsWindowVisible(hwnd: HWND) -> BOOL {
    let mut cur = hwnd as usize;
    for _ in 0..64 {
        let Some(w) = get(cur) else { return FALSE };
        let d = w.data();
        if d.message_only || !d.visible {
            return FALSE;
        }
        if d.style & ws::CHILD == 0 {
            return TRUE;
        }
        cur = d.parent;
    }
    FALSE
}

pub unsafe extern "win64" fn IsIconic(hwnd: HWND) -> BOOL {
    get(hwnd as usize).map(|w| w.data().minimized as BOOL).unwrap_or(FALSE)
}

pub unsafe extern "win64" fn IsZoomed(hwnd: HWND) -> BOOL {
    get(hwnd as usize).map(|w| w.data().maximized as BOOL).unwrap_or(FALSE)
}

pub unsafe extern "win64" fn IsWindowEnabled(hwnd: HWND) -> BOOL {
    get(hwnd as usize).map(|w| w.data().enabled as BOOL).unwrap_or(FALSE)
}

pub unsafe extern "win64" fn EnableWindow(hwnd: HWND, enable: BOOL) -> BOOL {
    if matches!(hwnd as usize, 0xffff | usize::MAX) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let Some(w) = require(hwnd as usize) else { return FALSE };
    if enable == 0 {
        // The owner must see WM_CANCELMODE before WS_DISABLED changes.
        // A resize or control tracker can synchronously release capture.
        send_message(hwnd as usize, 0x001f, 0, 0);
        if !exists(hwnd as usize) {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        }
    }
    let (was_disabled, native_control) = {
        let mut d = w.data();
        let was = !d.enabled;
        d.enabled = enable != 0;
        if enable != 0 {
            d.style &= !ws::DISABLED;
        } else {
            d.style |= ws::DISABLED;
        }
        (was, d.native_control)
    };
    if native_control {
        crate::macos::control_set_enabled(hwnd as usize, effective_child_enabled(hwnd as usize));
    }
    if was_disabled == (enable != 0) {
        super::misc::dispatch_win_event(0x800a, hwnd as usize, 0, 0); // EVENT_OBJECT_STATECHANGE
        if enable == 0 {
            super::input::clear_focus_if_in_subtree(hwnd as usize);
        }
        sync_descendant_native_controls(hwnd as usize, false, false, true);
        if exists(hwnd as usize) {
            send_message(hwnd as usize, wm::ENABLE, (enable != 0) as usize, 0);
        }
    }
    was_disabled as BOOL
}

// ---------------------------------------------------------------------------
// Position / size / visibility
// ---------------------------------------------------------------------------

/// SetWindowPos core. `internal` suppresses activation side effects used by
/// ShowWindow/DestroyWindow.
pub unsafe fn set_window_pos_impl(w: &Arc<Window>, after: usize, x: i32, y: i32, cx: i32, cy: i32, flags: u32, internal: bool) -> bool {
    set_window_pos_core(w, after, x, y, cx, cy, flags, internal, true)
}

unsafe fn set_window_pos_core(
    w: &Arc<Window>,
    after: usize,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    mut flags: u32,
    internal: bool,
    sync_native: bool,
) -> bool {
    let hwnd = w.hwnd;
    let (old_rect, old_client, style, was_visible, style_dirty) = {
        let d = w.data();
        (d.rect, d.client, d.style, d.visible, d.style_dirty)
    };
    let mut wp = WINDOWPOS {
        hwnd,
        insert_after: after,
        x: if flags & SWP_NOMOVE != 0 { old_rect.left } else { x },
        y: if flags & SWP_NOMOVE != 0 { old_rect.top } else { y },
        cx: if flags & SWP_NOSIZE != 0 { old_rect.width() } else { cx.max(0) },
        cy: if flags & SWP_NOSIZE != 0 { old_rect.height() } else { cy.max(0) },
        flags,
    };
    let req_rect = RECT::new(wp.x, wp.y, wp.x.saturating_add(wp.cx), wp.y.saturating_add(wp.cy));
    if wp.x == old_rect.left && wp.y == old_rect.top {
        wp.flags |= SWP_NOMOVE;
    }
    if wp.cx == old_rect.width() && wp.cy == old_rect.height() {
        wp.flags |= SWP_NOSIZE;
    }
    if flags & SWP_SHOWWINDOW != 0 && was_visible {
        wp.flags &= !SWP_SHOWWINDOW;
    }
    if flags & SWP_HIDEWINDOW != 0 && !was_visible {
        wp.flags &= !SWP_HIDEWINDOW;
    }
    if wp.flags & SWP_NOSENDCHANGING == 0 {
        send_message(hwnd, wm::WINDOWPOSCHANGING, 0, &mut wp as *mut WINDOWPOS as LPARAM);
        if !exists(hwnd) {
            return false;
        }
    }
    flags = wp.flags;
    if flags & SWP_NOMOVE != 0 {
        (wp.x, wp.y) = (old_rect.left, old_rect.top);
    }
    if flags & SWP_NOSIZE != 0 {
        (wp.cx, wp.cy) = (old_rect.width(), old_rect.height());
    }
    let new_rect = RECT::new(wp.x, wp.y, wp.x.saturating_add(wp.cx.max(0)), wp.y.saturating_add(wp.cy.max(0)));
    let mut new_client = old_client;
    if new_rect != old_rect || style_dirty || flags & SWP_FRAMECHANGED != 0 {
        let mut r = new_rect;
        send_message(hwnd, wm::NCCALCSIZE, 0, &mut r as *mut RECT as LPARAM);
        if !exists(hwnd) {
            return false;
        }
        new_client = r;
    }
    // If client origin or size changed (for example, toggling WS_CAPTION while
    // keeping outer rect constant), ensure DefWindowProc(WM_WINDOWPOSCHANGED)
    // dispatches WM_MOVE / WM_SIZE in order.
    if new_client.left != old_client.left || new_client.top != old_client.top {
        wp.flags &= !SWP_NOMOVE;
    }
    if new_client.width() != old_client.width() || new_client.height() != old_client.height() {
        wp.flags &= !SWP_NOSIZE;
    }
    let (native, native_control, minimized, before) = {
        let mut d = w.data();
        let before = paint::Previous::capture_position(&d, flags);
        if !d.minimized && !d.maximized && d.arranged != Some(new_rect) {
            d.arranged = None;
        }
        if new_rect.left != old_rect.left || new_rect.top != old_rect.top {
            d.inherited_monitor = None;
        }
        d.rect = new_rect;
        d.client = new_client;
        d.style_dirty = false;
        if flags & SWP_SHOWWINDOW != 0 {
            d.visible = true;
            d.style |= ws::VISIBLE;
        }
        if flags & SWP_HIDEWINDOW != 0 {
            d.visible = false;
            d.style &= !ws::VISIBLE;
        }
        if d.minimized && flags & SWP_NOMOVE == 0 && (wp.x != MINIMIZED_POS || wp.y != MINIMIZED_POS) {
            d.min_pos = POINT { x: wp.x, y: wp.y };
        }
        (d.native, d.native_control, d.minimized, before)
    };
    if flags & SWP_NOZORDER == 0 {
        let child = layout_child(&w.data());
        reorder(&mut table().write().unwrap(), hwnd, wp.insert_after, child);
    }
    if native {
        crate::macos::set_window_logical_client(hwnd, new_client);
        if style_dirty || flags & SWP_FRAMECHANGED != 0 || flags & SWP_NOZORDER == 0 {
            let desc = native_desc(w, &w.data());
            crate::macos::window_set_style(hwnd, desc);
        }
        let should_sync_frame = sync_native || new_rect != req_rect;
        if should_sync_frame && (new_client != old_client || style_dirty || flags & SWP_FRAMECHANGED != 0) && !minimized {
            crate::macos::window_set_frame(hwnd, new_client);
        }
        if flags & SWP_HIDEWINDOW != 0 {
            crate::macos::window_show(hwnd, false, false);
        }
        if flags & SWP_SHOWWINDOW != 0 {
            crate::macos::window_show(hwnd, true, flags & SWP_NOACTIVATE == 0);
        }
    } else if native_control {
        if new_rect != old_rect || flags & SWP_FRAMECHANGED != 0 {
            if let Some((_, root_rect)) = root_top_level_and_rect(hwnd) {
                crate::macos::control_set_frame(hwnd, root_rect);
            }
        }
        if flags & (SWP_HIDEWINDOW | SWP_SHOWWINDOW) != 0 {
            crate::macos::control_set_visible(hwnd, effective_child_visible(hwnd));
        }
    }
    if (style & ws::CHILD) != 0 {
        let moved_or_resized = new_rect != old_rect || flags & SWP_FRAMECHANGED != 0;
        let vis_changed = flags & (SWP_HIDEWINDOW | SWP_SHOWWINDOW) != 0;
        if moved_or_resized || vis_changed {
            sync_descendant_native_controls(hwnd, moved_or_resized, vis_changed, false);
        }
    }
    paint::geometry_changed(w, before, paint::Change::Position(flags));
    if flags & SWP_HIDEWINDOW != 0 {
        super::input::clear_focus_if_in_subtree(hwnd);
        super::input::window_hidden(hwnd);
    }
    if !internal && flags & SWP_NOACTIVATE == 0 {
        let activate = {
            let d = w.data();
            d.visible && is_top_level(&d)
        };
        if activate {
            super::input::set_active_window(hwnd, false);
        }
    }
    send_message(hwnd, wm::WINDOWPOSCHANGED, 0, &mut wp as *mut WINDOWPOS as LPARAM);
    true
}

/// Broadcast `WM_DISPLAYCHANGE` to all top-level windows without blocking on
/// cross-thread window owners.
pub fn broadcast_display_change(bpp: u32, width: i32, height: i32) {
    super::input::touch::display_changed();
    let cur_tid = if crate::macos::is_main_thread() { 0 } else { crate::teb::thread_id() };
    let lp = make_long(width, height);
    for hwnd in top_level_windows() {
        let Some(w) = get(hwnd) else { continue };
        if w.data().suppress_display_change {
            continue;
        }
        if cur_tid != 0 && w.tid == cur_tid {
            send_message(hwnd, wm::DISPLAYCHANGE, bpp as WPARAM, lp);
        } else if let Some(q) = message::queue_of(w.tid) {
            q.call(move || {
                if get(hwnd).is_some_and(|w| !w.data().suppress_display_change) {
                    send_message(hwnd, wm::DISPLAYCHANGE, bpp as WPARAM, lp);
                }
            });
        }
    }
}

pub(crate) unsafe fn suppress_display_change(hwnd: HWND, suppress: i32) -> BOOL {
    let Some(w) = get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    w.data().suppress_display_change = suppress != 0;
    TRUE
}

pub(crate) unsafe fn is_display_change_suppressed(hwnd: HWND) -> BOOL {
    let Some(w) = get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let suppressed = w.data().suppress_display_change;
    suppressed as BOOL
}

/// Apply a DXGI fullscreen or fullscreen-`ResizeTarget` geometry transition to `hwnd`:
/// 1. Synchronously updates Win32 `rect` and `client` so immediate `GetClientRect` /
///    `ResizeBuffers(0, 0)` calls see the new dimensions even cross-thread.
/// 2. Delivers Windows' documented message ordering on the window's owner thread:
///    optional `WM_DISPLAYCHANGE` -> `WM_WINDOWPOSCHANGING` -> `WM_WINDOWPOSCHANGED`
///    (which dispatches `WM_MOVE` and `WM_SIZE` via `DefWindowProc`).
///
/// Does not call `macos::window_set_frame` so AppKit's full-display borderless
/// fullscreen frame is never shrunk when presenting a non-native fullscreen mode.
pub unsafe fn apply_dxgi_geometry(
    hwnd: usize,
    new_rect: RECT,
    new_client: RECT,
    display_change: Option<(u32, i32, i32)>,
) {
    let Some(w) = get(hwnd) else { return };
    let (old_rect, old_client) = {
        let mut d = w.data();
        let old = (d.rect, d.client);
        d.arranged = None;
        if new_rect.left != old.0.left || new_rect.top != old.0.top {
            d.inherited_monitor = None;
        }
        d.rect = new_rect;
        d.client = new_client;
        old
    };
    crate::macos::set_window_logical_client(hwnd, new_client);
    let mut wp_flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
    if new_client.left == old_client.left && new_client.top == old_client.top && new_rect.left == old_rect.left && new_rect.top == old_rect.top {
        wp_flags |= SWP_NOMOVE;
    }
    if new_client.width() == old_client.width() && new_client.height() == old_client.height() && new_rect.width() == old_rect.width() && new_rect.height() == old_rect.height() {
        wp_flags |= SWP_NOSIZE;
    }
    let deliver = move || {
        if let Some((bpp, dw, dh)) = display_change {
            if get(hwnd).is_some_and(|w| !w.data().suppress_display_change) {
                send_message(hwnd, wm::DISPLAYCHANGE, bpp as WPARAM, make_long(dw, dh));
            }
        }
        let mut wp = WINDOWPOS {
            hwnd,
            insert_after: 0,
            x: new_rect.left,
            y: new_rect.top,
            cx: new_rect.width(),
            cy: new_rect.height(),
            flags: wp_flags,
        };
        send_message(hwnd, wm::WINDOWPOSCHANGING, 0, &mut wp as *mut WINDOWPOS as LPARAM);
        send_message(hwnd, wm::WINDOWPOSCHANGED, 0, &mut wp as *mut WINDOWPOS as LPARAM);
    };
    if w.tid == crate::teb::thread_id() {
        deliver();
    } else if let Some(q) = message::queue_of(w.tid) {
        q.call(deliver);
    }
}

/// Resize a windowed HWND's client area to `(client_w, client_h)` for
/// `IDXGISwapChain::ResizeTarget`, updating the native `NSWindow` / `CAMetalLayer`
/// and dispatching `WM_WINDOWPOSCHANGING` -> `WM_WINDOWPOSCHANGED` -> `WM_SIZE`.
pub unsafe fn resize_window_client(hwnd: usize, client_w: i32, client_h: i32) -> bool {
    let Some(w) = get(hwnd) else { return false };
    if crate::macos::single_surface_mode() {
        return true;
    }
    let (old_rect, old_client, style, exstyle, native, minimized) = {
        let d = w.data();
        (d.rect, d.client, d.style, d.exstyle, d.native, d.minimized)
    };
    let s = crate::macos::display::scale_for_rect(&old_rect);
    let new_client = RECT::new(old_client.left, old_client.top, old_client.left + client_w.max(1), old_client.top + client_h.max(1));
    let new_win = window_from_client_for_scale(&new_client, style, exstyle, s);
    let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
    if w.tid == crate::teb::thread_id() {
        return set_window_pos_core(&w, 0, old_rect.left, old_rect.top, new_win.width(), new_win.height(), flags, false, true);
    }
    // Cross-thread ResizeTarget: update Win32 geometry and native frame immediately so
    // an ensuing ResizeBuffers(0, 0) on this thread sees the exact new size right away.
    let updated_rect = RECT::new(old_rect.left, old_rect.top, old_rect.left + new_win.width(), old_rect.top + new_win.height());
    let updated_client = client_from_window_for_scale(&updated_rect, style, exstyle, s);
    {
        let mut d = w.data();
        d.arranged = None;
        d.rect = updated_rect;
        d.client = updated_client;
    }
    crate::macos::set_window_logical_client(hwnd, updated_client);
    if native && !minimized {
        crate::macos::window_set_frame(hwnd, updated_client);
    }
    if let Some(q) = message::queue_of(w.tid) {
        q.call(move || {
            let mut wp = WINDOWPOS {
                hwnd,
                insert_after: 0,
                x: updated_rect.left,
                y: updated_rect.top,
                cx: updated_rect.width(),
                cy: updated_rect.height(),
                flags,
            };
            send_message(hwnd, wm::WINDOWPOSCHANGING, 0, &mut wp as *mut WINDOWPOS as LPARAM);
            send_message(hwnd, wm::WINDOWPOSCHANGED, 0, &mut wp as *mut WINDOWPOS as LPARAM);
        });
    }
    true
}

pub unsafe extern "win64" fn SetWindowPos(hwnd: HWND, after: HWND, mut x: i32, mut y: i32, mut cx: i32, mut cy: i32, mut flags: u32) -> BOOL {
    let Some(w) = require(hwnd as usize) else { return FALSE };
    let mut a = after as usize;
    if flags & SWP_NOZORDER == 0 {
        a = match a {
            0xffff => HWND_TOPMOST,
            0xfffe => HWND_NOTOPMOST,
            other => other,
        };
        if !matches!(a, HWND_TOP | HWND_BOTTOM | HWND_TOPMOST | HWND_NOTOPMOST) {
            if require(a).is_none() {
                return FALSE;
            }
            // Windows ignores an insert-after window from another sibling group.
            if GetAncestor(hwnd, 1) != GetAncestor(a as HWND, 1) {
                return TRUE;
            }
        }
    }
    // Wine's set_window_pos narrows the requested geometry before sending
    // WM_WINDOWPOSCHANGING. In particular, an extreme size cannot wrap x + cx.
    if flags & SWP_NOMOVE == 0 {
        x = x.clamp(i16::MIN as i32, i16::MAX as i32);
        y = y.clamp(i16::MIN as i32, i16::MAX as i32);
    }
    if flags & SWP_NOSIZE == 0 {
        cx = cx.clamp(0, i16::MAX as i32);
        cy = cy.clamp(0, i16::MAX as i32);
    }
    if crate::macos::single_surface_mode() {
        let (top_level, style) = {
            let d = w.data();
            (is_top_level(&d), d.style)
        };
        if top_level {
            if let Some(locked) = single_surface_top_level_rect(style) {
                if flags & (SWP_NOMOVE | SWP_NOSIZE) != (SWP_NOMOVE | SWP_NOSIZE) {
                    x = locked.left;
                    y = locked.top;
                    cx = locked.width();
                    cy = locked.height();
                    flags &= !(SWP_NOMOVE | SWP_NOSIZE);
                }
            }
        }
    } else {
        let (top_level, old_rect, style) = {
            let d = w.data();
            (is_top_level(&d), d.rect, d.style)
        };
        if top_level {
            if style & ws::CAPTION != ws::CAPTION && flags & (SWP_NOMOVE | SWP_NOSIZE) != (SWP_NOMOVE | SWP_NOSIZE) {
                let rx = if flags & SWP_NOMOVE != 0 { old_rect.left } else { x };
                let ry = if flags & SWP_NOMOVE != 0 { old_rect.top } else { y };
                let rw = if flags & SWP_NOSIZE != 0 { old_rect.width() } else { cx.max(0) };
                let rh = if flags & SWP_NOSIZE != 0 { old_rect.height() } else { cy.max(0) };
                let req = RECT::new(rx, ry, rx.saturating_add(rw), ry.saturating_add(rh));
                let snapped = snap_borderless_fullscreen_rect(req, style);
                if snapped != req {
                    x = snapped.left;
                    y = snapped.top;
                    cx = snapped.width();
                    cy = snapped.height();
                    flags &= !SWP_NOMOVE;
                }
            }
        }
    }
    log::debug!("SetWindowPos {:#x} after={a:#x} ({x},{y} {cx}x{cy}) flags={flags:#x}", hwnd as usize);
    if w.tid != crate::teb::thread_id() {
        // The existing owner-thread queue performs cross-thread changes
        // asynchronously. Never invoke a foreign WndProc on this thread.
        let h = hwnd as usize;
        if let Some(q) = message::queue_of(w.tid) {
            q.call(move || {
                if let Some(w) = get(h) {
                    set_window_pos_impl(&w, a, x, y, cx, cy, flags, false);
                }
            });
            return TRUE;
        }
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    set_window_pos_impl(&w, a, x, y, cx, cy, flags, false) as BOOL
}

pub unsafe extern "win64" fn MoveWindow(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, repaint: BOOL) -> BOOL {
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
    if repaint == FALSE {
        flags |= SWP_NOREDRAW;
    }
    SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, flags)
}

pub unsafe extern "win64" fn BringWindowToTop(hwnd: HWND) -> BOOL {
    SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE)
}

/// Microsoft Learn, EndTask. Only windows in this runtime's window table
/// are eligible. The WM_CLOSE path can run arbitrary guest code, so release
/// the window guard before sending and check for destruction afterward.
pub unsafe extern "win64" fn EndTask(hwnd: HWND, shutdown: BOOL, force: BOOL) -> BOOL {
    if shutdown != FALSE {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let Some(w) = require(hwnd as usize) else { return FALSE };
    if crate::macos::is_main_thread() {
        log::warn!("EndTask cannot wait for guest window dispatch on the host main thread");
        set_error(e::NOT_SUPPORTED);
        return FALSE;
    }
    {
        let mut d = w.data();
        if d.destroying || d.close_pending {
            set_error(170); // ERROR_BUSY
            return FALSE;
        }
        d.close_pending = true;
    }
    let delivered = message::send_message_timeout(w.hwnd, wm::CLOSE, 0, 0, 5_000);
    w.data().close_pending = false;
    if !exists(w.hwnd) {
        return TRUE;
    }
    if force != FALSE {
        log::warn!("EndTask cannot forcibly destroy a window that did not close on WM_CLOSE");
        set_error(e::NOT_SUPPORTED);
    } else if delivered.is_some() {
        set_error(1223); // ERROR_CANCELLED
    }
    FALSE
}

const FLASHW_STOP: u32 = 0;
const FLASHW_CAPTION: u32 = 0x0000_0001;
const FLASHW_TRAY: u32 = 0x0000_0002;
const FLASHW_ALL: u32 = FLASHW_CAPTION | FLASHW_TRAY;

/// `FLASHWINFO` (32 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct FLASHWINFO {
    cb_size: u32,
    hwnd: usize,
    dw_flags: u32,
    u_count: u32,
    dw_timeout: u32,
}
const _: () = assert!(std::mem::size_of::<FLASHWINFO>() == 32);

/// Based on Wine 11.23 dlls/user32/win.c `FlashWindow` (LGPL-2.1-or-later).
pub unsafe extern "win64" fn FlashWindow(hwnd: HWND, invert: BOOL) -> BOOL {
    let info = FLASHWINFO {
        cb_size: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd: hwnd as usize,
        dw_flags: if invert != 0 { FLASHW_ALL } else { FLASHW_STOP },
        u_count: 1,
        dw_timeout: 0,
    };
    FlashWindowEx(&info as *const FLASHWINFO as *const u8)
}

/// Non-blocking cross-thread `FlashWindowEx` using `SendNotifyMessage` semantics
/// so calling from another thread never blocks on the window's owner thread.
/// Based on Wine 11.23 dlls/win32u/window.c `NtUserFlashWindowEx` (LGPL-2.1-or-later).
pub unsafe extern "win64" fn FlashWindowEx(info_ptr: *const u8) -> BOOL {
    if info_ptr.is_null() {
        set_error(e::NOACCESS);
        return FALSE;
    }
    if !guest_buffer(info_ptr.cast::<u32>(), 1, false) {
        return FALSE;
    }
    if info_ptr.cast::<u32>().read_unaligned() != std::mem::size_of::<FLASHWINFO>() as u32 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest_buffer(info_ptr.cast::<FLASHWINFO>(), 1, false) {
        return FALSE;
    }
    let info = info_ptr.cast::<FLASHWINFO>();
    let hwnd = std::ptr::addr_of!((*info).hwnd).read_unaligned();
    if hwnd == 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let Some(w) = get(hwnd) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    if hwnd == DESKTOP_HWND {
        return FALSE;
    }
    let flags = std::ptr::addr_of!((*info).dw_flags).read_unaligned();
    if flags == FLASHW_STOP {
        return flash::start(&w, flags, 0, 0);
    }
    let count = std::ptr::addr_of!((*info).u_count).read_unaligned();
    let timeout = std::ptr::addr_of!((*info).dw_timeout).read_unaligned();
    flash::start(&w, flags, count, timeout)
}

pub unsafe extern "win64" fn TrackMouseEvent(tme: *mut u8) -> BOOL {
    tracking::track(tme)
}

pub unsafe extern "win64" fn GetDoubleClickTime() -> u32 {
    super::misc::double_click_time()
}

/// ShowWindow core; returns the previous visibility.
pub unsafe fn show_window_impl(w: &Arc<Window>, cmd: i32, from_guest: bool) -> bool {
    let hwnd = w.hwnd;
    let (was_visible, minimized, maximized, native, style, owner, message_only) = {
        let d = w.data();
        (d.visible, d.minimized, d.maximized, d.native, d.style, d.owner, d.message_only)
    };
    let child = style & ws::CHILD != 0;
    let cmd = if from_guest && !message_only {
        startup::info().show_command(style, owner, cmd)
    } else {
        cmd
    };
    log::debug!("ShowWindow {hwnd:#x} cmd={cmd} (visible={was_visible} min={minimized} max={maximized})");
    let activate = !matches!(cmd, SW_SHOWNOACTIVATE | SW_SHOWNA | SW_SHOWMINNOACTIVE | SW_HIDE | SW_MINIMIZE | SW_FORCEMINIMIZE);
    if minimized && matches!(cmd, SW_SHOWNORMAL | SW_RESTORE | SW_SHOWDEFAULT | SW_SHOWNOACTIVATE | SW_MAXIMIZE) {
        // Give the owner a chance to veto reopening the icon. A callback
        // may close or restore the target before returning to us.
        if send_message(hwnd, 0x0013, 0, 0) == 0 || !exists(hwnd) || !w.data().minimized {
            return was_visible;
        }
    }
    let cmd = if minimized && matches!(cmd, SW_SHOWNORMAL | SW_RESTORE | SW_SHOWDEFAULT)
        && w.data().restore_maximized
    {
        SW_MAXIMIZE
    } else {
        cmd
    };
    match cmd {
        SW_HIDE => {
            if !was_visible {
                return false;
            }
            send_message(hwnd, wm::SHOWWINDOW, 0, 0);
            set_window_pos_impl(w, 0, 0, 0, 0, 0, SWP_HIDEWINDOW | SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE, true);
            return true;
        }
        SW_MINIMIZE | SW_SHOWMINIMIZED | SW_SHOWMINNOACTIVE | SW_FORCEMINIMIZE => {
            if !was_visible {
                send_message(hwnd, wm::SHOWWINDOW, 1, 0);
            }
            if !minimized {
                let pos = {
                    let mut d = w.data();
                    if !d.maximized && d.arranged.is_none() {
                        d.normal = d.rect;
                    }
                    d.restore_maximized = d.maximized;
                    d.maximized = false;
                    d.minimized = true;
                    d.style = (d.style | ws::MINIMIZE) & !ws::MAXIMIZE;
                    d.min_pos
                };
                if native && from_guest {
                    crate::macos::window_minimize(hwnd, true);
                }
                let (mw, mh) = if child {
                    (misc::GetSystemMetrics(57), misc::GetSystemMetrics(58))
                } else {
                    (160, (crate::macos::titlebar_height_pt() * scale()) as i32)
                };
                set_window_pos_impl(
                    w,
                    0,
                    if pos == placement::EMPTY_POSITION { MINIMIZED_POS } else { pos.x },
                    if pos == placement::EMPTY_POSITION { MINIMIZED_POS } else { pos.y },
                    mw,
                    mh,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_STATECHANGED | if was_visible { 0 } else { SWP_SHOWWINDOW },
                    true,
                );
            }
            if super::input::active_window() == hwnd {
                super::input::window_hidden(hwnd);
                if !child && cmd == SW_MINIMIZE && super::input::active_window() == 0 {
                    crate::misc::win32u::activate_on_minimize(hwnd);
                }
            }
            return was_visible;
        }
        SW_MAXIMIZE => {
            if !was_visible {
                send_message(hwnd, wm::SHOWWINDOW, 1, 0);
            }
            let Some(r) = placement::maximize_bounds(w) else {
                return was_visible;
            };
            {
                let mut d = w.data();
                if !d.maximized && !d.minimized && d.arranged.is_none() {
                    d.normal = d.rect;
                }
                if d.minimized {
                    d.restore_maximized = true;
                }
                d.maximized = true;
                d.minimized = false;
                d.style = (d.style | ws::MAXIMIZE) & !ws::MINIMIZE;
            }
            if minimized && native && from_guest {
                crate::macos::window_minimize(hwnd, false);
            }
            set_window_pos_impl(
                w,
                0,
                r.left,
                r.top,
                r.width(),
                r.height(),
                SWP_NOZORDER | SWP_FRAMECHANGED | SWP_STATECHANGED | SWP_SHOWWINDOW | if activate { 0 } else { SWP_NOACTIVATE },
                true,
            );
        }
        _ => {
            // SW_SHOWNORMAL / SW_SHOW / SW_SHOWNA / SW_SHOWNOACTIVATE / SW_RESTORE / SW_SHOWDEFAULT
            if !was_visible {
                send_message(hwnd, wm::SHOWWINDOW, 1, 0);
            }
            let restore = matches!(cmd, SW_SHOWNORMAL | SW_RESTORE | SW_SHOWDEFAULT | SW_SHOWNOACTIVATE)
                && (minimized || maximized || w.data().arranged.is_some());
            if restore {
                let n = {
                    let mut d = w.data();
                    if !d.minimized && !d.maximized {
                        d.arranged = None;
                    }
                    d.minimized = false;
                    d.maximized = false;
                    d.restore_maximized = false;
                    d.style &= !(ws::MINIMIZE | ws::MAXIMIZE);
                    d.arranged.unwrap_or(d.normal)
                };
                if minimized && native && from_guest {
                    crate::macos::window_minimize(hwnd, false);
                }
                set_window_pos_impl(
                    w,
                    0,
                    n.left,
                    n.top,
                    n.width(),
                    n.height(),
                    SWP_NOZORDER | SWP_STATECHANGED | SWP_FRAMECHANGED | SWP_SHOWWINDOW | if activate { 0 } else { SWP_NOACTIVATE },
                    true,
                );
            } else {
                set_window_pos_impl(
                    w,
                    0,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOMOVE | SWP_SHOWWINDOW | if activate && !child {
                        0
                    } else {
                        SWP_NOACTIVATE | SWP_NOZORDER
                    },
                    true,
                );
            }
        }
    }
    let visible_top = {
        let d = w.data();
        d.visible && is_top_level(&d)
    };
    if activate && visible_top {
        super::input::set_active_window(hwnd, false);
    }
    was_visible
}

pub unsafe extern "win64" fn ShowWindow(hwnd: HWND, cmd: i32) -> BOOL {
    let Some(w) = require(hwnd as usize) else { return FALSE };
    if w.tid != crate::teb::thread_id() {
        let h = hwnd as usize;
        let was = w.data().visible;
        if let Some(q) = message::queue_of(w.tid) {
            q.call(move || {
                if let Some(w) = get(h) {
                    show_window_impl(&w, cmd, true);
                }
            });
        }
        return was as BOOL;
    }
    show_window_impl(&w, cmd, true) as BOOL
}

pub unsafe extern "win64" fn ShowWindowAsync(hwnd: HWND, cmd: i32) -> BOOL {
    let Some(w) = require(hwnd as usize) else { return FALSE };
    let h = hwnd as usize;
    if let Some(q) = message::queue_of(w.tid) {
        q.call(move || {
            if let Some(w) = get(h) {
                show_window_impl(&w, cmd, true);
            }
        });
    }
    TRUE
}

// ---------------------------------------------------------------------------
// Geometry queries
// ---------------------------------------------------------------------------

/// Screen coordinates of both rectangles from one ancestry walk. The table
/// and window locks are never nested while moving from a child to its
/// parent. A malformed or concurrently changing hierarchy has a depth bound.
#[derive(Clone, Copy)]
struct ScreenRects {
    outer: RECT,
    client: RECT,
    style: u32,
    exstyle: u32,
}

fn translate_rect(r: RECT, x: i32, y: i32) -> Option<RECT> {
    Some(RECT::new(
        r.left.checked_add(x)?, r.top.checked_add(y)?,
        r.right.checked_add(x)?, r.bottom.checked_add(y)?,
    ))
}

fn child_layout_offset(parent: &WinData, child: RECT) -> Option<i32> {
    if parent.exstyle & EX_LAYOUTRTL == 0 {
        return Some(0);
    }
    let width = parent.client.right.checked_sub(parent.client.left)?;
    width.checked_sub(child.right)?.checked_sub(child.left)
}

/// Convert a child's stored logical placement to physical parent-client
/// coordinates for clipping, native control geometry, hit testing and GDI.
fn physical_child_rects(parent: usize, outer: RECT, client: RECT) -> Option<(RECT, RECT)> {
    let p = get(parent)?;
    let dx = child_layout_offset(&p.data(), outer)?;
    Some((translate_rect(outer, dx, 0)?, translate_rect(client, dx, 0)?))
}

fn screen_rects(hwnd: usize) -> Option<ScreenRects> {
    let w = get(hwnd)?;
    let (mut rects, mut parent) = {
        let d = w.data();
        (ScreenRects { outer: d.rect, client: d.client, style: d.style, exstyle: d.exstyle },
         d.parent)
    };
    let mut child = rects.outer;
    for _ in 0..64 {
        if parent == 0 || parent == DESKTOP_HWND {
            return Some(rects);
        }
        let w = get(parent)?;
        let d = w.data();
        let x = d.client.left.checked_add(child_layout_offset(&d, child)?)?;
        rects.outer = translate_rect(rects.outer, x, d.client.top)?;
        rects.client = translate_rect(rects.client, x, d.client.top)?;
        child = d.rect;
        parent = d.parent;
    }
    None
}

/// Unmirrored screen location of the top-left client pixel. USER32 point
/// mapping uses the right edge for logical coordinates of RTL windows.
pub fn client_origin_screen(hwnd: usize) -> Option<POINT> {
    if hwnd == DESKTOP_HWND {
        return Some(POINT::default());
    }
    let client = screen_rects(hwnd)?.client;
    Some(POINT { x: client.left, y: client.top })
}

pub fn client_size(hwnd: usize) -> Option<(i32, i32)> {
    if hwnd == DESKTOP_HWND {
        let v = super::misc::virtual_screen();
        return Some((v.width(), v.height()));
    }
    let w = get(hwnd)?;
    let d = w.data();
    if d.minimized {
        return Some((0, 0));
    }
    Some((d.client.width(), d.client.height()))
}

pub fn window_rect_screen(hwnd: usize) -> Option<RECT> {
    if hwnd == DESKTOP_HWND {
        return Some(super::misc::virtual_screen());
    }
    Some(screen_rects(hwnd)?.outer)
}

pub(super) fn desktop_handle_allowed(hwnd: usize) -> bool {
    if hwnd != DESKTOP_HWND || crate::kernel32::process::job_allows_session_handle(hwnd) {
        return true;
    }
    set_error(err::ERROR_ACCESS_DENIED);
    false
}

pub unsafe extern "win64" fn GetWindowRect(hwnd: HWND, out: *mut RECT) -> BOOL {
    if !desktop_handle_allowed(hwnd as usize) { return FALSE; }
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    match window_rect_screen(hwnd as usize) {
        Some(r) => {
            if !guest_buffer(out, 1, true) {
                return FALSE;
            }
            std::ptr::write_unaligned(out, r);
            TRUE
        }
        None => {
            set_error(e::INVALID_WINDOW_HANDLE);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn GetClientRect(hwnd: HWND, out: *mut RECT) -> BOOL {
    if !desktop_handle_allowed(hwnd as usize) { return FALSE; }
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    match client_size(hwnd as usize) {
        Some((w, h)) => {
            if !guest_buffer(out, 1, true) {
                return FALSE;
            }
            std::ptr::write_unaligned(out, RECT::new(0, 0, w, h));
            TRUE
        }
        None => {
            set_error(e::INVALID_WINDOW_HANDLE);
            FALSE
        }
    }
}

// Wine 12.0-rc2 dlls/win32u/{window,sysparams}.c. Rectangle queries
// use zero for unscaled coordinates. For point mapping zero requests each
// origin in its own monitor coordinates before subtracting them.
pub(crate) unsafe fn map_window_rect_dpi(hwnd: HWND, r: RECT, dpi: Option<u32>) -> Option<RECT> {
    let target = dpi.unwrap_or_else(|| match super::misc::thread_dpi_context() & 0xf {
        0 => 96,
        1 => self::dpi(),
        _ => 0,
    });
    if target == 0 {
        return Some(r);
    }
    let source = GetDpiForWindow(hwnd);
    Some(RECT::new(
        hit::mul_div(r.left, target, source)?,
        hit::mul_div(r.top, target, source)?,
        hit::mul_div(r.right, target, source)?,
        hit::mul_div(r.bottom, target, source)?,
    ))
}

unsafe fn mapping_origin(hwnd: HWND, dpi: Option<u32>) -> Option<(POINT, bool)> {
    if !desktop_handle_allowed(hwnd as usize) { return None; }
    if hwnd.is_null() || hwnd as usize == DESKTOP_HWND {
        return Some((POINT::default(), false));
    }
    let r = screen_rects(hwnd as usize)?;
    let mirror = r.exstyle & EX_LAYOUTRTL != 0;
    let mut pt = POINT { x: if mirror { r.client.right } else { r.client.left }, y: r.client.top };
    if let Some(dpi) = dpi {
        let source = GetDpiForWindow(hwnd);
        let target = if dpi == 0 { super::monitor::dpi_for_window(hwnd as usize) } else { dpi };
        pt.x = hit::mul_div(pt.x, target, source)?;
        pt.y = hit::mul_div(pt.y, target, source)?;
    }
    Some((pt, mirror))
}

unsafe fn map_points(from: HWND, to: HWND, pts: *mut POINT, n: u32) -> Option<i32> {
    map_points_dpi(from, to, pts, n, None)
}

pub(crate) unsafe fn map_points_dpi(
    from: HWND, to: HWND, pts: *mut POINT, n: u32, dpi: Option<u32>,
) -> Option<i32> {
    if n > 0 && pts.is_null() {
        set_error(e::INVALID_PARAMETER);
        return None;
    }
    if n != 0 && !guest_buffer(pts, n as usize, true) {
        return None;
    }
    let (Some((a, src_rtl)), Some((b, dst_rtl))) = (mapping_origin(from, dpi), mapping_origin(to, dpi)) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return None;
    };
    // Wine's get_windows_offset returns a source-relative translation.
    // Mirroring happens after applying it, with a rectangle-specific swap.
    let dx = if src_rtl { b.x.wrapping_sub(a.x) } else { a.x.wrapping_sub(b.x) };
    let dy = a.y.wrapping_sub(b.y);
    let mirror = src_rtl != dst_rtl;
    for i in 0..n as usize {
        let p = pts.add(i);
        let mut pt = p.read_unaligned();
        pt.x = pt.x.wrapping_add(dx);
        pt.y = pt.y.wrapping_add(dy);
        if mirror {
            pt.x = pt.x.wrapping_neg();
        }
        p.write_unaligned(pt);
    }
    if mirror && n == 2 {
        let left = std::ptr::addr_of_mut!((*pts).x);
        let right = std::ptr::addr_of_mut!((*pts.add(1)).x);
        let tmp = left.read_unaligned();
        left.write_unaligned(right.read_unaligned());
        right.write_unaligned(tmp);
    }
    Some(make_long(dx, dy) as i32)
}

pub unsafe extern "win64" fn ClientToScreen(hwnd: HWND, p: *mut POINT) -> BOOL {
    if hwnd.is_null() {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    map_points(hwnd, std::ptr::null_mut(), p, 1).is_some() as BOOL
}

pub unsafe extern "win64" fn ScreenToClient(hwnd: HWND, p: *mut POINT) -> BOOL {
    if hwnd.is_null() {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    map_points(std::ptr::null_mut(), hwnd, p, 1).is_some() as BOOL
}

pub unsafe extern "win64" fn MapWindowPoints(from: HWND, to: HWND, pts: *mut POINT, n: u32) -> i32 {
    let Some(offset) = map_points(from, to, pts, n) else { return 0 };
    set_error(0);
    offset
}

#[repr(C)]
pub struct WINDOWPLACEMENT {
    pub length: u32,
    pub flags: u32,
    pub show_cmd: u32,
    pub min_pos: POINT,
    pub max_pos: POINT,
    pub normal: RECT,
}

pub unsafe extern "win64" fn GetWindowPlacement(hwnd: HWND, out: *mut WINDOWPLACEMENT) -> BOOL {
    let Some(w) = require(hwnd as usize) else { return FALSE };
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    out.write_unaligned(placement::snapshot(&w, true));
    TRUE
}

pub unsafe extern "win64" fn SetWindowPlacement(hwnd: HWND, p: *const WINDOWPLACEMENT) -> BOOL {
    let Some(w) = require(hwnd as usize) else { return FALSE };
    if p.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest_buffer(p, 1, false) {
        return FALSE;
    }
    let wp = p.read_unaligned();
    if wp.length as usize != std::mem::size_of::<WINDOWPLACEMENT>() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let minimum = (wp.flags & placement::WPF_SETMINPOSITION != 0).then_some(wp.min_pos);
    placement::set(&w, wp.show_cmd, Some(wp.normal), minimum, Some(wp.max_pos), wp.flags, true)
}

#[repr(C)]
pub struct WINDOWINFO {
    pub cb_size: u32,
    pub rc_window: RECT,
    pub rc_client: RECT,
    pub dw_style: u32,
    pub dw_ex_style: u32,
    pub dw_window_status: u32,
    pub cx_window_borders: u32,
    pub cy_window_borders: u32,
    pub atom_window_type: u16,
    pub w_creator_version: u16,
}

pub unsafe extern "win64" fn GetWindowInfo(hwnd: HWND, out: *mut WINDOWINFO) -> BOOL {
    let Some(w) = require(hwnd as usize) else { return FALSE };
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let Some(r) = screen_rects(w.hwnd) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let active = super::input::active_window() == hwnd as usize;
    let cx = r.client.left.saturating_sub(r.outer.left).max(0) as u32;
    let cy = r.outer.bottom.saturating_sub(r.client.bottom).max(0) as u32;
    // cbSize is an ignored input field. Leave it untouched without reading
    // potentially uninitialized guest bytes.
    std::ptr::addr_of_mut!((*out).rc_window).write_unaligned(r.outer);
    std::ptr::addr_of_mut!((*out).rc_client).write_unaligned(r.client);
    std::ptr::addr_of_mut!((*out).dw_style).write_unaligned(r.style);
    std::ptr::addr_of_mut!((*out).dw_ex_style).write_unaligned(r.exstyle);
    std::ptr::addr_of_mut!((*out).dw_window_status).write_unaligned(active as u32);
    std::ptr::addr_of_mut!((*out).cx_window_borders).write_unaligned(cx);
    std::ptr::addr_of_mut!((*out).cy_window_borders).write_unaligned(cy);
    std::ptr::addr_of_mut!((*out).atom_window_type).write_unaligned(w.class.atom);
    std::ptr::addr_of_mut!((*out).w_creator_version).write_unaligned(0x0400);
    TRUE
}

pub unsafe extern "win64" fn SetWindowDisplayAffinity(hwnd: HWND, affinity: u32) -> BOOL {
    let Some(w) = require(hwnd as usize) else { return FALSE };
    if !is_top_level(&w.data()) || !matches!(affinity, 0 | 1 | 0x11) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if affinity != 0 {
        // Restricting PrintWindow alone would still expose pixels through
        // shared bitmap handles, GDI+ and native capture. Do not advertise
        // a restriction unless every relevant capture path can enforce it.
        log::warn!("SetWindowDisplayAffinity: cannot enforce affinity {affinity:#x} across GDI and native capture paths");
        set_error(e::NOT_SUPPORTED);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn GetWindowDisplayAffinity(hwnd: HWND, affinity: *mut u32) -> BOOL {
    if require(hwnd as usize).is_none() || !guest_buffer(affinity, 1, true) {
        return FALSE;
    }
    affinity.write_unaligned(0); // WDA_NONE is the only effective mode.
    TRUE
}

pub unsafe extern "win64" fn WindowFromPoint(p: POINT) -> HWND {
    hit::window_from_point(p)
}

pub unsafe extern "win64" fn GetDesktopWindow() -> HWND {
    DESKTOP_HWND as HWND
}

pub unsafe extern "win64" fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32 {
    let Some(w) = require(hwnd as usize) else { return 0 };
    let (owner_pid, owner_tid) = crate::misc::win32u::con294::console_window_owner(hwnd as usize)
        .unwrap_or_else(|| (libc::getpid() as u32, w.tid));
    if !pid.is_null() {
        if !guest_buffer(pid, 1, true) {
            return 0;
        }
        std::ptr::write_unaligned(pid, owner_pid);
    }
    owner_tid
}

pub unsafe extern "win64" fn GetParent(hwnd: HWND) -> HWND {
    if hwnd as usize == DESKTOP_HWND { return std::ptr::null_mut(); }
    let Some(w) = require(hwnd as usize) else { return std::ptr::null_mut() };
    let d = w.data();
    (if d.style & ws::POPUP != 0 {
        d.owner
    } else if d.style & ws::CHILD != 0 {
        d.parent
    } else {
        0
    }) as HWND
}

pub unsafe extern "win64" fn IsChild(parent: HWND, hwnd: HWND) -> BOOL {
    is_child_of(hwnd as usize, parent as usize) as BOOL
}

pub unsafe extern "win64" fn GetAncestor(hwnd: HWND, flags: u32) -> HWND {
    if hwnd as usize == DESKTOP_HWND || !matches!(flags, 1..=3) {
        return std::ptr::null_mut();
    }
    let Some(w) = require(hwnd as usize) else { return std::ptr::null_mut() };
    match flags {
        1 => {
            // GA_PARENT
            let d = w.data();
            let parent = if d.message_only {
                HWND_MESSAGE
            } else if d.parent != 0 {
                d.parent
            } else {
                DESKTOP_HWND
            };
            parent as HWND
        }
        _ => {
            // GA_ROOT / GA_ROOTOWNER
            let mut cur = hwnd as usize;
            for _ in 0..64 {
                let Some(w) = get(cur) else { break };
                let d = w.data();
                if (flags == 2 && layout_child(&d)) ||
                    (flags == 3 && d.style & ws::CHILD != 0 && d.parent != 0) {
                    cur = d.parent;
                } else if flags == 3 && d.style & ws::POPUP != 0 && d.owner != 0 {
                    cur = d.owner;
                } else {
                    break;
                }
            }
            cur as HWND
        }
    }
}

const GW_HWNDFIRST: u32 = 0;
const GW_HWNDLAST: u32 = 1;
const GW_HWNDNEXT: u32 = 2;
const GW_HWNDPREV: u32 = 3;
const GW_OWNER: u32 = 4;
const GW_CHILD: u32 = 5;
const GW_ENABLEDPOPUP: u32 = 6;

fn siblings_of(hwnd: usize) -> Vec<usize> {
    let Some(w) = get(hwnd) else { return Vec::new() };
    let d = w.data();
    if !layout_child(&d) {
        drop(d);
        return top_level_windows();
    }
    let parent = d.parent;
    drop(d);
    children_of(parent)
}

pub(crate) fn children_of(parent: usize) -> Vec<usize> {
    let mut order = table().read().unwrap().children.clone();
    order.retain(|&hwnd| get(hwnd).is_some_and(|w| {
        let d = w.data();
        d.parent == parent
    }));
    order
}

/// IsNonImmersiveBand (win32kfull 26100.863 RVA 18aeb8). Desktop and
/// message roots are pseudo-handles, outside the normal window table.
pub(crate) fn non_immersive(hwnd: usize) -> bool {
    matches!(hwnd, DESKTOP_HWND | HWND_MESSAGE)
        || get(hwnd).is_some_and(|w| matches!(w.data().window_band, 1 | 2 | 16))
}

pub unsafe extern "win64" fn GetWindow(hwnd: HWND, cmd: u32) -> HWND {
    if !desktop_handle_allowed(hwnd as usize) { return std::ptr::null_mut(); }
    let h = hwnd as usize;
    if h != DESKTOP_HWND && !exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return std::ptr::null_mut();
    }
    // USER32 26100.712 _GetWindow, RVAs 8111..819a. The public navigation
    // path uses the client copy. InternalGetWindow deliberately skips this.
    let teb = crate::teb::current();
    let unfiltered = crate::teb::field::<u8>(teb, 0x81c) & 8 != 0
        || crate::teb::field::<u8>(teb, crate::teb::off::WIN32_CLIENT_FLAGS) & 7 != 0;
    let visible = |&candidate: &usize| unfiltered || non_immersive(candidate);
    let r = match cmd {
        GW_CHILD => {
            if h == DESKTOP_HWND {
                top_level_windows().into_iter().find(visible)
            } else {
                children_of(h).into_iter().find(visible)
            }
        }
        GW_OWNER => get(h).map(|w| w.data().owner).filter(|&o| o != 0),
        GW_ENABLEDPOPUP => projection516::enabled_popup_of(h).filter(visible),
        GW_HWNDFIRST => siblings_of(h).into_iter().find(visible),
        GW_HWNDLAST => siblings_of(h).into_iter().rev().find(visible),
        GW_HWNDNEXT | GW_HWNDPREV => {
            let s = siblings_of(h);
            s.iter().position(|&x| x == h).and_then(|i| {
                if cmd == GW_HWNDNEXT {
                    s[i + 1..].iter().copied().find(visible)
                } else {
                    s[..i].iter().rev().copied().find(visible)
                }
            })
        }
        _ => {
            set_error(e::INVALID_PARAMETER);
            None
        }
    };
    r.unwrap_or(0) as HWND
}

pub unsafe extern "win64" fn GetTopWindow(hwnd: HWND) -> HWND {
    if !desktop_handle_allowed(hwnd as usize) { return std::ptr::null_mut(); }
    if hwnd.is_null() || hwnd as usize == DESKTOP_HWND {
        return top_level_windows().first().copied().unwrap_or(0) as HWND;
    }
    children_of(hwnd as usize).first().copied().unwrap_or(0) as HWND
}

pub unsafe extern "win64" fn EnumWindows(cb: usize, lparam: LPARAM) -> BOOL {
    if cb == 0 {
        return FALSE;
    }
    let unfiltered = WINDOW_FILTER_DISABLED.load(Ordering::Acquire);
    let mut handles = top_level_windows();
    if !unfiltered {
        handles.retain(|&h| non_immersive(h));
    }
    for h in handles {
        if crate::call_guest8(cb, h as u64, lparam as u64, 0, 0, 0, 0, 0, 0) as BOOL == 0 {
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn EnumThreadWindows(tid: u32, cb: usize, lparam: LPARAM) -> BOOL {
    if cb == 0 {
        return FALSE;
    }
    for h in top_level_windows() {
        if get(h).map(|w| w.tid) == Some(tid)
            && crate::call_guest8(cb, h as u64, lparam as u64, 0, 0, 0, 0, 0, 0) as BOOL == 0
        {
            return FALSE;
        }
    }
    TRUE
}

// Window search follows Wine 12.0-rc2 dlls/win32u/window.c and
// server/window.c. Copyright 1993, 1994, 2001 Alexandre Julliard.
// LGPL-2.1-or-later.
unsafe fn find_window_ex(
    parent: usize, child_after: usize, class: *const u8, title: *const u8, ansi: bool,
) -> HWND {
    let class = if class.is_null() {
        None
    } else {
        let Some(name) = read_class_name(class, ansi) else { return std::ptr::null_mut() };
        Some(name)
    };
    let title = if title.is_null() {
        None
    } else {
        let Some(text) = read_window_text(title, ansi) else { return std::ptr::null_mut() };
        Some(text)
    };
    let list = if parent == 0 || parent == DESKTOP_HWND {
        let mut list = top_level_windows();
        // FindWindowEx without a parent or starting sibling searches
        // ordinary top-level windows first, then message-only roots.
        if parent == 0 && child_after == 0 {
            list.extend(message_only_windows());
        }
        list
    } else if parent == HWND_MESSAGE {
        message_only_windows()
    } else if exists(parent) {
        children_of(parent)
    } else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return std::ptr::null_mut();
    };
    let start = if child_after == 0 {
        0
    } else {
        match list.iter().position(|&x| x == child_after) {
            Some(idx) => idx + 1,
            None => return std::ptr::null_mut(),
        }
    };
    use crate::strings::wupper;
    for &h in &list[start..] {
        let Some(w) = get(h) else { continue };
        if let Some(c) = &class {
            let ok = match c {
                ClassName::Atom(a) => w.class.atom == *a,
                ClassName::Name(n) => w.class.name.encode_utf16().map(wupper).eq(n.encode_utf16().map(wupper)),
            };
            if !ok {
                continue;
            }
        }
        if let Some(t) = &title {
            let d = w.data();
            if d.text.len() != t.len() || !d.text.iter().copied().map(wupper).eq(t.iter().copied().map(wupper)) {
                continue;
            }
        }
        return h as HWND;
    }
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn FindWindowW(class: LPCWSTR, title: LPCWSTR) -> HWND {
    find_window_ex(DESKTOP_HWND, 0, class.cast(), title.cast(), false)
}

pub unsafe extern "win64" fn FindWindowA(class: LPCSTR, title: LPCSTR) -> HWND {
    find_window_ex(DESKTOP_HWND, 0, class.cast(), title.cast(), true)
}

pub unsafe extern "win64" fn FindWindowExW(parent: HWND, child_after: HWND, class: LPCWSTR, title: LPCWSTR) -> HWND {
    if !desktop_handle_allowed(parent as usize) { return std::ptr::null_mut(); }
    find_window_ex(parent as usize, child_after as usize, class.cast(), title.cast(), false)
}

pub unsafe extern "win64" fn FindWindowExA(parent: HWND, child_after: HWND, class: LPCSTR, title: LPCSTR) -> HWND {
    if !desktop_handle_allowed(parent as usize) { return std::ptr::null_mut(); }
    find_window_ex(parent as usize, child_after as usize, class.cast(), title.cast(), true)
}

// ---------------------------------------------------------------------------
// Window longs
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/win32u/window.c. Copyright 1993, 1994
// Alexandre Julliard. LGPL-2.1-or-later.
fn is_button(w: &Window) -> bool {
    w.class.system && w.class.name.eq_ignore_ascii_case("Button")
}

fn window_word(hwnd: usize, index: i32, replacement: Option<u16>) -> u16 {
    let Some(w) = require(hwnd) else { return 0 };
    if index == GWLP_USERDATA {
        let mut d = w.data();
        let old = d.userdata as u16;
        if let Some(value) = replacement { d.userdata = value as usize; }
        return old;
    }
    if index == 0 && is_button(&w) {
        return super::controls::button_word(hwnd, replacement);
    }
    let mut d = w.data();
    if index < 0 || is_button(&w) || (index as usize).saturating_add(2) > d.extra.len() {
        set_error(e::INVALID_INDEX);
        return 0;
    }
    let offset = index as usize;
    let bytes = &mut d.extra[offset..offset + 2];
    let old = u16::from_le_bytes([bytes[0], bytes[1]]);
    if let Some(value) = replacement { bytes.copy_from_slice(&value.to_le_bytes()); }
    old
}

pub unsafe extern "win64" fn GetWindowContextHelpId(hwnd: HWND) -> u32 {
    require(hwnd as usize).map_or(0, |w| w.data().help_id)
}

pub unsafe extern "win64" fn SetWindowContextHelpId(hwnd: HWND, id: u32) -> BOOL {
    let Some(w) = require(hwnd as usize) else { return FALSE };
    w.data().help_id = id;
    TRUE
}

pub unsafe extern "win64" fn GetWindowWord(hwnd: HWND, index: i32) -> u16 {
    window_word(hwnd as usize, index, None)
}

pub unsafe extern "win64" fn SetWindowWord(hwnd: HWND, index: i32, value: u16) -> u16 {
    window_word(hwnd as usize, index, Some(value))
}

pub(crate) fn get_long(hwnd: usize, idx: i32, size: usize) -> isize {
    if !matches!(size, 4 | 8) {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let Some(w) = require(hwnd) else { return 0 };
    if idx >= 0 && is_button(&w) {
        set_error(e::INVALID_INDEX);
        return 0;
    }
    let d = w.data();
    match idx {
        GWLP_WNDPROC => d.wndproc as isize,
        GWLP_HINSTANCE => d.instance as isize,
        GWLP_HWNDPARENT => (if layout_child(&d) { d.parent } else { d.owner }) as isize,
        GWLP_ID => d.id as isize,
        GWL_STYLE => d.style as i32 as isize,
        GWL_EXSTYLE => d.exstyle as i32 as isize,
        GWLP_USERDATA => d.userdata as isize,
        i if i >= 0 && (i as usize) + size <= d.extra.len() => {
            let mut b = [0u8; 8];
            b[..size].copy_from_slice(&d.extra[i as usize..i as usize + size]);
            if size == 4 {
                i32::from_le_bytes(b[..4].try_into().unwrap()) as isize
            } else {
                i64::from_le_bytes(b) as isize
            }
        }
        _ => {
            drop(d);
            set_error(e::INVALID_INDEX);
            0
        }
    }
}

#[repr(C)]
struct STYLESTRUCT {
    old: u32,
    new: u32,
}

// Keep the GWLP_HWNDPARENT validity check and write together. Otherwise
// simultaneous A->B and B->A owner changes can both see an acyclic chain.
fn replace_parent_slot(hwnd: usize, new: usize) -> isize {
    let _ancestry = AncestryLockScope::enter();
    let t = table().write().unwrap();
    let Some(w) = t.map.get(&hwnd) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    let mut candidate = new;
    for _ in 0..=t.map.len() {
        if candidate == 0 || candidate == DESKTOP_HWND {
            let mut d = w.data();
            let old = if layout_child(&d) || d.style & ws::CHILD != 0 {
                std::mem::replace(&mut d.parent, if new == DESKTOP_HWND { 0 } else { new })
            } else {
                std::mem::replace(&mut d.owner, new)
            };
            set_error(0);
            return old as isize;
        }
        if candidate == hwnd {
            break;
        }
        let Some(target) = t.map.get(&candidate) else {
            set_error(e::INVALID_WINDOW_HANDLE);
            return 0;
        };
        let d = target.data();
        candidate = if layout_child(&d) { d.parent } else { d.owner };
    }
    set_error(e::INVALID_PARAMETER);
    0
}

pub(crate) fn set_long(hwnd: usize, idx: i32, val: isize, size: usize) -> isize {
    if !matches!(size, 4 | 8) {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let Some(w) = require(hwnd) else { return 0 };
    if idx >= 0 && is_button(&w) {
        set_error(e::INVALID_INDEX);
        return 0;
    }
    match idx {
        GWLP_HWNDPARENT => replace_parent_slot(hwnd, val as usize),
        GWL_STYLE | GWL_EXSTYLE => {
            let old = {
                let d = w.data();
                if idx == GWL_STYLE {
                    d.style
                } else {
                    d.exstyle
                }
            };
            let mut ss = STYLESTRUCT { old, new: val as u32 };
            let which = if idx == GWL_STYLE { -16isize } else { -20isize } as usize;
            send_message(hwnd, 0x007C, which, &mut ss as *mut STYLESTRUCT as LPARAM); // WM_STYLECHANGING
            if !exists(hwnd) {
                set_error(e::INVALID_WINDOW_HANDLE);
                return 0;
            }
            let (sync_ctrl, sync_child_vis, sync_child_en, clear_focus) = {
                let mut d = w.data();
                if idx == GWL_STYLE {
                    let was_vis = d.visible;
                    let was_en = d.enabled;
                    // A style change alone cannot restore a minimized window.
                    ss.new |= d.style & ws::MINIMIZE;
                    // WS_VISIBLE changes the visibility state directly (no messages).
                    d.visible = ss.new & ws::VISIBLE != 0;
                    d.enabled = ss.new & ws::DISABLED == 0;
                    if d.style != ss.new {
                        d.style = ss.new;
                        d.style_dirty = true;
                    }
                    let child_vis_changed = (d.style & ws::CHILD) != 0 && d.visible != was_vis;
                    let child_en_changed = d.enabled != was_en;
                    let lost_focus_eligibility = (was_vis && !d.visible) || (was_en && !d.enabled);
                    (
                        d.native_control.then_some(ss.new),
                        child_vis_changed,
                        child_en_changed,
                        lost_focus_eligibility,
                    )
                } else {
                    // WS_EX_TOPMOST is controlled by SetWindowPos. A raw
                    // style write cannot move an HWND between Z-order groups.
                    ss.new = (ss.new & !ws::EX_TOPMOST) | (d.exstyle & ws::EX_TOPMOST);
                    if d.exstyle != ss.new {
                        if (d.exstyle ^ ss.new) & layered::EX_LAYERED != 0 {
                            d.layer = layered::Layer::default();
                        }
                        d.exstyle = ss.new;
                        d.style_dirty = true;
                    }
                    d.topmost = ss.new & ws::EX_TOPMOST != 0;
                    (None, false, false, false)
                }
            };
            if let Some(new_style) = sync_ctrl {
                crate::macos::control_set_visible(hwnd, effective_child_visible(hwnd));
                crate::macos::control_set_enabled(hwnd, effective_child_enabled(hwnd));
                crate::macos::control_set_style(hwnd, new_style);
            }
            if clear_focus {
                super::input::clear_focus_if_in_subtree(hwnd);
            }
            if sync_child_vis || sync_child_en {
                sync_descendant_native_controls(hwnd, false, sync_child_vis, sync_child_en);
            }
            log::debug!("SetWindowLong {hwnd:#x} {} {old:#x} -> {:#x}", if idx == GWL_STYLE { "GWL_STYLE" } else { "GWL_EXSTYLE" }, ss.new);
            send_message(hwnd, 0x007D, which, &mut ss as *mut STYLESTRUCT as LPARAM); // WM_STYLECHANGED
            old as i32 as isize
        }
        _ => {
            let mut d = w.data();
            let old;
            match idx {
                GWLP_WNDPROC => {
                    old = d.wndproc as isize;
                    d.wndproc = val as usize;
                }
                GWLP_HINSTANCE => {
                    old = d.instance as isize;
                    d.instance = val as usize;
                }
                GWLP_ID => {
                    old = d.id as isize;
                    d.id = val as usize;
                }
                GWLP_USERDATA => {
                    old = d.userdata as isize;
                    d.userdata = val as usize;
                }
                i if i >= 0 && (i as usize) + size <= d.extra.len() => {
                    let i = i as usize;
                    let mut b = [0u8; 8];
                    b[..size].copy_from_slice(&d.extra[i..i + size]);
                    old = if size == 4 { i32::from_le_bytes(b[..4].try_into().unwrap()) as isize } else { i64::from_le_bytes(b) as isize };
                    d.extra[i..i + size].copy_from_slice(&(val as i64).to_le_bytes()[..size]);
                }
                _ => {
                    drop(d);
                    set_error(e::INVALID_INDEX);
                    return 0;
                }
            }
            drop(d);
            set_error(0);
            old
        }
    }
}

pub unsafe extern "win64" fn GetWindowLongPtrW(hwnd: HWND, idx: i32) -> isize {
    encoding::long_pointer(hwnd, idx, None, false)
}
pub unsafe extern "win64" fn GetWindowLongPtrA(hwnd: HWND, idx: i32) -> isize {
    encoding::long_pointer(hwnd, idx, None, true)
}
pub unsafe extern "win64" fn GetWindowLongW(hwnd: HWND, idx: i32) -> i32 {
    // USER32 Win64 rejects pointer-only slots before entering NtUser.
    // The corresponding LONG_PTR APIs retain the full handle or procedure.
    if matches!(idx, GWLP_WNDPROC | GWLP_HINSTANCE | GWLP_HWNDPARENT) {
        set_error(e::INVALID_INDEX);
        return 0;
    }
    get_long(hwnd as usize, idx, 4) as i32
}
pub unsafe extern "win64" fn GetWindowLongA(hwnd: HWND, idx: i32) -> i32 {
    GetWindowLongW(hwnd, idx)
}
pub unsafe extern "win64" fn SetWindowLongPtrW(hwnd: HWND, idx: i32, v: isize) -> isize {
    encoding::long_pointer(hwnd, idx, Some(v), false)
}
pub unsafe extern "win64" fn SetWindowLongPtrA(hwnd: HWND, idx: i32, v: isize) -> isize {
    encoding::long_pointer(hwnd, idx, Some(v), true)
}
pub unsafe extern "win64" fn SetWindowLongW(hwnd: HWND, idx: i32, v: i32) -> i32 {
    if matches!(idx, GWLP_WNDPROC | GWLP_HINSTANCE | GWLP_HWNDPARENT) {
        set_error(e::INVALID_INDEX);
        return 0;
    }
    set_long(hwnd as usize, idx, v as isize, 4) as i32
}
pub unsafe extern "win64" fn SetWindowLongA(hwnd: HWND, idx: i32, v: i32) -> i32 {
    SetWindowLongW(hwnd, idx, v)
}

const GCLP_MENUNAME: i32 = -8;
const GCLP_HBRBACKGROUND: i32 = -10;
const GCLP_HCURSOR: i32 = -12;
const GCLP_HICON: i32 = -14;
const GCLP_HMODULE: i32 = -16;
const GCL_CBWNDEXTRA: i32 = -18;
const GCL_CBCLSEXTRA: i32 = -20;
const GCLP_WNDPROC: i32 = -24;
const GCL_STYLE: i32 = -26;
const GCW_ATOM: i32 = -32;
const GCLP_HICONSM: i32 = -34;
const ERROR_INVALID_INDEX: u32 = 1413;

// Class-extra reads use the requested width, including unaligned offsets.
// Wine 12.0-rc2 dlls/{user32,win32u}/class.c. Copyright 1993, 1996, 2003
// Alexandre Julliard, 1995 Martin von Loewis, 1998 Juergen Schmied.
// LGPL-2.1-or-later.
fn class_extra(w: &Window, offset: usize, width: usize, replacement: Option<usize>) -> usize {
    let mut extra = w.class.extra.lock().unwrap();
    let Some(bytes) = extra.get_mut(offset..offset.saturating_add(width)) else {
        set_error(ERROR_INVALID_INDEX);
        return 0;
    };
    let mut previous = [0u8; 8];
    previous[..width].copy_from_slice(bytes);
    if let Some(value) = replacement {
        bytes.copy_from_slice(&value.to_le_bytes()[..width]);
        projection516::sync_class_extra(&w.class, offset, bytes);
    }
    usize::from_le_bytes(previous)
}

fn class_value(hwnd: HWND, idx: i32, size: usize) -> usize {
    let Some(w) = require(hwnd as usize) else { return 0 };
    if idx >= 0 { return class_extra(&w, idx as usize, size, None); }
    match idx {
        GCLP_MENUNAME => w.class.menu_name.load(Ordering::Relaxed),
        GCLP_HBRBACKGROUND => w.class.background.load(Ordering::Relaxed),
        GCLP_HCURSOR => *w.class.cursor.lock().unwrap(),
        GCLP_HICON => w.class.icon.load(Ordering::Relaxed),
        GCLP_HMODULE => w.class.instance.load(Ordering::Relaxed),
        GCL_CBWNDEXTRA => w.class.wnd_extra as usize,
        GCL_CBCLSEXTRA => w.class.cls_extra as usize,
        GCLP_WNDPROC => w.class.wndproc.load(Ordering::Relaxed),
        GCL_STYLE => w.class.style.load(Ordering::Relaxed) as usize,
        GCW_ATOM => w.class.atom as usize,
        GCLP_HICONSM => w.class.icon_sm.load(Ordering::Relaxed),
        _ => {
            set_error(ERROR_INVALID_INDEX);
            0
        }
    }
}

fn replace_class_value(hwnd: HWND, idx: i32, size: usize, v: usize) -> usize {
    let Some(w) = require(hwnd as usize) else { return 0 };
    if idx >= 0 { return class_extra(&w, idx as usize, size, Some(v)); }
    match idx {
        GCLP_MENUNAME | GCLP_HBRBACKGROUND | GCLP_HMODULE | GCLP_WNDPROC | GCLP_HICONSM =>
            projection516::set_class_field(&w.class, idx, v),
        GCLP_HCURSOR => std::mem::replace(&mut *w.class.cursor.lock().unwrap(), v),
        GCLP_HICON => w.class.icon.swap(v, Ordering::AcqRel),
        GCL_STYLE => projection516::set_class_style(&w.class, v as u32) as usize,
        _ => {
            set_error(ERROR_INVALID_INDEX);
            0
        }
    }
}

pub unsafe extern "win64" fn GetClassLongPtrW(hwnd: HWND, idx: i32) -> usize {
    class_value(hwnd, idx, 8)
}
pub unsafe extern "win64" fn GetClassLongPtrA(hwnd: HWND, idx: i32) -> usize {
    class_value(hwnd, idx, 8)
}
pub unsafe extern "win64" fn GetClassLongW(hwnd: HWND, idx: i32) -> u32 {
    class_value(hwnd, idx, 4) as u32
}
pub unsafe extern "win64" fn GetClassLongA(hwnd: HWND, idx: i32) -> u32 {
    class_value(hwnd, idx, 4) as u32
}
pub unsafe extern "win64" fn GetClassWord(hwnd: HWND, idx: i32) -> u16 {
    class_value(hwnd, idx, 2) as u16
}
pub unsafe extern "win64" fn SetClassLongPtrW(hwnd: HWND, idx: i32, value: usize) -> usize {
    replace_class_value(hwnd, idx, 8, value)
}
pub unsafe extern "win64" fn SetClassLongPtrA(hwnd: HWND, idx: i32, value: usize) -> usize {
    replace_class_value(hwnd, idx, 8, value)
}
pub unsafe extern "win64" fn SetClassLongW(hwnd: HWND, idx: i32, value: i32) -> u32 {
    replace_class_value(hwnd, idx, 4, value as u32 as usize) as u32
}
pub unsafe extern "win64" fn SetClassLongA(hwnd: HWND, idx: i32, value: i32) -> u32 {
    replace_class_value(hwnd, idx, 4, value as u32 as usize) as u32
}
pub unsafe extern "win64" fn SetClassWord(hwnd: HWND, idx: i32, value: u16) -> u16 {
    replace_class_value(hwnd, idx, 2, value as usize) as u16
}

unsafe fn write_window_name(name: &str, out: *mut u8, cap: usize, wide: bool) -> (usize, bool) {
    if wide {
        let mut n = 0;
        let mut truncated = false;
        let dst = out.cast::<u16>();
        let units = name.encode_utf16().take(cap - 1).count() + 1;
        if !guest_buffer(dst, units, true) { return (0, false); }
        for unit in name.encode_utf16() {
            if n == cap - 1 { truncated = true; break; }
            dst.add(n).write_unaligned(unit);
            n += 1;
        }
        dst.add(n).write_unaligned(0);
        (n, truncated)
    } else {
        let mut n = name.len().min(cap - 1);
        while !name.is_char_boundary(n) { n -= 1; }
        if !guest_buffer(out, n + 1, true) { return (0, false); }
        std::ptr::copy_nonoverlapping(name.as_ptr(), out, n);
        out.add(n).write(0);
        (n, n != name.len())
    }
}

unsafe fn class_name(hwnd: HWND, out: *mut u8, count: i32, wide: bool) -> i32 {
    if out.is_null() || count <= 0 { return 0; }
    let Some(w) = require(hwnd as usize) else { return 0 };
    write_window_name(&w.class.name, out, count as usize, wide).0 as i32
}
pub unsafe extern "win64" fn GetClassNameW(hwnd: HWND, out: LPWSTR, count: i32) -> i32 {
    class_name(hwnd, out.cast(), count, true)
}
pub unsafe extern "win64" fn GetClassNameA(hwnd: HWND, out: LPSTR, count: i32) -> i32 {
    class_name(hwnd, out, count, false)
}
unsafe fn real_class_name(hwnd: HWND, out: *mut u8, count: u32, wide: bool) -> u32 {
    if out.is_null() || count == 0 { return 0; }
    let Some(w) = require(hwnd as usize) else { return 0 };
    let builtin = w.data().builtin_class;
    let name = builtin.unwrap_or(&w.class.name);
    write_window_name(name, out, count as usize, wide).0 as u32
}
pub unsafe extern "win64" fn RealGetWindowClassW(hwnd: HWND, out: LPWSTR, count: u32) -> u32 {
    real_class_name(hwnd, out.cast(), count, true)
}
pub unsafe extern "win64" fn RealGetWindowClassA(hwnd: HWND, out: LPSTR, count: u32) -> u32 {
    real_class_name(hwnd, out, count, false)
}
pub unsafe extern "win64" fn RealGetWindowClass(hwnd: HWND, out: LPSTR, count: u32) -> u32 {
    RealGetWindowClassA(hwnd, out, count)
}

unsafe fn window_module_file_name(hwnd: HWND, out: *mut u8, cap: u32, wide: bool) -> u32 {
    let Some(w) = require(hwnd as usize) else { return 0 };
    if out.is_null() || cap == 0 { set_error(e::INVALID_PARAMETER); return 0; }
    let instance = w.data().instance;
    let Some(name) = crate::try_loader().and_then(|l| l.module_path((instance != 0).then_some(instance))) else {
        set_error(err::ERROR_MOD_NOT_FOUND);
        return 0;
    };
    let (n, truncated) = write_window_name(&name, out, cap as usize, wide);
    if truncated { set_error(e::INSUFFICIENT_BUFFER); cap } else { n as u32 }
}

pub unsafe extern "win64" fn GetWindowModuleFileNameW(hwnd: HWND, out: LPWSTR, cap: u32) -> u32 {
    window_module_file_name(hwnd, out.cast(), cap, true)
}
pub unsafe extern "win64" fn GetWindowModuleFileNameA(hwnd: HWND, out: LPSTR, cap: u32) -> u32 {
    window_module_file_name(hwnd, out, cap, false)
}
pub unsafe extern "win64" fn GetWindowModuleFileName(hwnd: HWND, out: LPSTR, cap: u32) -> u32 {
    GetWindowModuleFileNameA(hwnd, out, cap)
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

pub fn internal_text(hwnd: usize) -> Option<Vec<u16>> {
    get(hwnd).map(|w| w.data().text.clone())
}

pub fn set_internal_text(hwnd: usize, text: Vec<u16>) {
    if let Some(w) = get(hwnd) {
        let (native, native_control, changed) = {
            let mut d = w.data();
            let changed = d.text != text;
            d.text = text.clone();
            (d.native, d.native_control, changed)
        };
        if native {
            crate::macos::window_set_title(hwnd, String::from_utf16_lossy(&text));
        } else if native_control {
            crate::macos::control_set_text(hwnd, String::from_utf16_lossy(&text));
        }
        if changed {
            desktop::redraw(&w);
        }
    }
}

/// Update stored window text in response to a native AppKit text edit without
/// echoing the string back to the AppKit control.
pub fn set_internal_text_from_native(hwnd: usize, text: Vec<u16>) {
    if let Some(w) = get(hwnd) {
        w.data().text = text;
    }
}

pub unsafe extern "win64" fn SetWindowTextW(hwnd: HWND, text: LPCWSTR) -> BOOL {
    if require(hwnd as usize).is_none() {
        return FALSE;
    }
    let empty = [0u16];
    let p = if text.is_null() { empty.as_ptr() } else { text };
    send_message(hwnd as usize, wm::SETTEXT, 0, p as LPARAM) as BOOL
}

pub unsafe extern "win64" fn SetWindowTextA(hwnd: HWND, text: LPCSTR) -> BOOL {
    if require(hwnd as usize).is_none() {
        return FALSE;
    }
    message::SendMessageA(hwnd, wm::SETTEXT, 0, text as LPARAM) as BOOL
}

pub unsafe extern "win64" fn GetWindowTextW(hwnd: HWND, buf: LPWSTR, cap: i32) -> i32 {
    let Some(w) = require(hwnd as usize) else { return 0 };
    if buf.is_null() || cap <= 0 {
        return 0;
    }
    if w.tid == crate::teb::thread_id() {
        return send_message(hwnd as usize, wm::GETTEXT, cap as usize, buf as LPARAM) as i32;
    }
    InternalGetWindowText(hwnd, buf, cap)
}

pub(super) unsafe fn internal_text_ansi(hwnd: HWND, buf: LPSTR, cap: usize, length_only: bool) -> i32 {
    let Some(t) = internal_text(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    // The runtime's ANSI encoding is UTF-8. Do not split a multibyte
    // character at the caller's byte limit.
    let text = String::from_utf16_lossy(&t);
    if length_only {
        return text.len().min(i32::MAX as usize) as i32;
    }
    if buf.is_null() || cap == 0 {
        return 0;
    }
    let mut n = text.len().min(cap - 1).min(i32::MAX as usize);
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    if !guest_buffer(buf, n + 1, true) {
        return 0;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), buf, n);
    buf.add(n).write(0);
    n as i32
}

pub unsafe extern "win64" fn GetWindowTextA(hwnd: HWND, buf: LPSTR, cap: i32) -> i32 {
    let Some(w) = require(hwnd as usize) else { return 0 };
    if buf.is_null() || cap <= 0 {
        return 0;
    }
    if w.tid == crate::teb::thread_id() {
        return message::SendMessageA(hwnd, wm::GETTEXT, cap as usize, buf as LPARAM) as i32;
    }
    internal_text_ansi(hwnd, buf, cap as usize, false)
}

pub unsafe extern "win64" fn GetWindowTextLengthW(hwnd: HWND) -> i32 {
    let Some(w) = require(hwnd as usize) else { return 0 };
    if w.tid == crate::teb::thread_id() {
        return send_message(hwnd as usize, wm::GETTEXTLENGTH, 0, 0) as i32;
    }
    let n = w.data().text.len() as i32;
    n
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct PAINTSTRUCT {
    pub hdc: usize,
    pub erase: BOOL,
    pub rc_paint: RECT,
    pub restore: BOOL,
    pub inc_update: BOOL,
    pub reserved: [u8; 32],
}
const _: () = assert!(std::mem::size_of::<PAINTSTRUCT>() == 72);

pub unsafe extern "win64" fn GetDC(hwnd: HWND) -> usize {
    dce::acquire(hwnd, 0, dce::DCX_USESTYLE)
}

pub unsafe extern "win64" fn GetWindowDC(hwnd: HWND) -> usize {
    dce::acquire(hwnd, 0, dce::DCX_USESTYLE | dce::DCX_WINDOW)
}

pub unsafe extern "win64" fn GetDCEx(hwnd: HWND, clip: usize, flags: u32) -> usize {
    dce::acquire(hwnd, clip, flags)
}

pub unsafe extern "win64" fn ReleaseDC(_hwnd: HWND, hdc: usize) -> i32 {
    dce::release(hdc)
}

// ---------------------------------------------------------------------------
// DPI
// ---------------------------------------------------------------------------

/// Reported system (primary monitor) DPI (`scale * 96`, e.g. 192 on 2x Retina,
/// 96 on 1x external / headless). `PORT_DPI=<n>` / `AW2_DPI=<n>` overrides.
pub fn dpi() -> u32 {
    super::monitor::primary_dpi()
}

pub unsafe extern "win64" fn GetDpiForWindow(hwnd: HWND) -> u32 {
    if !desktop_handle_allowed(hwnd as usize) { return 0; }
    let h = hwnd as usize;
    if h == DESKTOP_HWND {
        return dpi();
    }
    let Some(w) = get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    if let Some(d) = w.data().override_dpi {
        return d;
    }
    match w.dpi_context & 0xf {
        0 => 96,
        1 => dpi(),
        _ => super::monitor::dpi_for_window(h),
    }
}

pub(crate) unsafe fn apply_dpi_change(hwnd: usize, old_dpi: u32, new_dpi: u32) {
    let Some(w) = get(hwnd) else { return };
    dpi_changes::notify_with_relayout(&w, old_dpi, new_dpi);
}

pub unsafe extern "win64" fn GetDpiForSystem() -> u32 {
    if super::misc::thread_dpi_context() & 0xf == 0 { 96 } else { dpi() }
}

/// Allocate a lightweight dialog-owned Win32 `HWND` for native modal alerts
/// (such as `comctl32!TaskDialogIndirect`) without spawning an extra `NSWindow`.
/// Callers must tear it down with [`DestroyWindow`] on the creating thread.
pub(crate) fn create_virtual_dialog_hwnd(
    class_name: &str,
    title: &str,
    owner: usize,
    wndproc: usize,
) -> usize {
    let cls_key = ClassName::Name(class_name.to_string());
    let cls = match class::find(&cls_key) {
        Some(c) => c,
        None => {
            let _ = class::register(class::ClassDesc {
                name: class_name.to_string(),
                style: 0,
                wndproc,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                icon_sm: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                unicode: true,
            });
            let Some(c) = class::find(&cls_key) else { return 0 };
            c
        }
    };
    let tid = crate::teb::thread_id();
    let _ = message::current_queue();
    let hwnd = NEXT_HWND.fetch_add(4, Ordering::Relaxed);
    let style = ws::POPUP | ws::CAPTION;
    let rect = RECT::new(0, 0, 320, 160);
    let dpi_context = super::misc::thread_dpi_context();
    let win = Arc::new(Window {
        hwnd,
        tid,
        print_depth: AtomicUsize::new(0),
        outer_dc: AtomicUsize::new(0),
        dpi_context,
        dpi_hosting: super::misc::thread_dpi_hosting(),
        class: cls,
        d: Mutex::new(WinData {
            wndproc,
            proc_ansi: None,
            style,
            exstyle: 0,
            parent: 0,
            core_root: false,
            core_member: false,
            owner: if owner != 0 && exists(owner) { owner } else { 0 },
            last_active_popup: hwnd,
            id: 0,
            instance: 0,
            userdata: 0,
            help_id: 0,
            extra: Vec::new(),
            text: title.encode_utf16().collect(),
            icons: owned::WindowIcons::default(),
            shape: None,
            layer: layered::Layer::default(),
            hidden_by_owner: false,
            shell_announced: false,
            shell_flashing: false,
            flash_serial: 0,
            pressed_caption: 0,
            gesture: None,
            arranged: None,
            close_pending: false,
            animating: false,
            rect,
            client: rect,
            normal: rect,
            min_pos: placement::EMPTY_POSITION,
            visible: false,
            minimized: false,
            maximized: false,
            restore_maximized: false,
            enabled: true,
            topmost: false,
            native: false,
            native_control: false,
            message_only: false,
            destroying: false,
            paint: paint::PaintState::default(),
            nc_activated: false,
            style_dirty: false,
            child_dpi_message: false,
            builtin_class: None,
            touchpad_registration: None,
            foreground_self: false,
            child_no_activate: false,
            nc_dpi_scaling: (dpi_context & 0x7fff_ffff) == 0x22,
            gdi_scaled_dpi_message: false,
            mouse_in_pointer: false,
            inherited_monitor: None,
            suppress_display_change: false,
            app_ime_level: 0,
            feedback_settings: [None; 12],
            dialog_ctrl_dpi_behavior: 0,
            dialog_pointer: 0,
            is_msgbox: false,
            window_band: 1,
            message_capabilities: Default::default(),
            override_dpi: None,
            dpi_changes_deferred: false,
            deferred_dpi: None,
            pre_defer_dpi: None,
            ime_show_notified: None,
        }),
    });
    {
        let _ancestry = AncestryLockScope::enter();
        let mut windows = table().write().unwrap();
        if !class::still_registered(&win.class) {
            set_error(e::CLASS_DOES_NOT_EXIST);
            return 0;
        }
        windows.map.insert(hwnd, win);
        mark_ancestry_dirty();
    }
    hwnd
}

// ---------------------------------------------------------------------------
// Window properties & DPI coordinate conversion
// ---------------------------------------------------------------------------

/// Window properties are keyed by canonical global atom (`u16`), matching Windows
/// where string property names and their `GlobalAddAtomA/W` atoms alias the same entry.
#[derive(Clone, Copy)]
pub(crate) struct WindowProperty {
    pub atom: u16,
    pub data: usize,
    pub string: bool,
}

fn window_props() -> &'static Mutex<HashMap<usize, Vec<WindowProperty>>> {
    static P: OnceLock<Mutex<HashMap<usize, Vec<WindowProperty>>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

fn release_property(entry: WindowProperty) {
    if entry.string {
        unsafe { crate::kernel32::process::GlobalDeleteAtom(entry.atom); }
    }
}

fn forget_window_props(hwnd: usize) {
    let old = window_props().lock().unwrap().remove(&hwnd);
    for entry in old.into_iter().flatten() { release_property(entry); }
}

pub(crate) fn property_snapshot(hwnd: usize) -> Option<Vec<WindowProperty>> {
    require(hwnd)?;
    Some(window_props().lock().unwrap().get(&hwnd).cloned().unwrap_or_default())
}

enum PropLookup {
    Invalid,
    Missing,
    Atom(u16),
}

unsafe fn resolve_prop(lp_string: *const u8, ansi: bool, create: bool) -> PropLookup {
    let addr = lp_string as usize;
    if addr == 0 {
        return PropLookup::Invalid;
    }
    if addr <= 0xFFFF {
        return PropLookup::Atom(addr as u16);
    }
    // String atoms have at most 255 UTF-16 code units. ANSI guest strings
    // use UTF-8, so allow room for multibyte sequences and check after decoding.
    let Some(s) = guest::text(lp_string, ansi, if ansi { 1024 } else { 256 }) else {
        return PropLookup::Invalid;
    };
    if s.is_empty() || s.encode_utf16().count() > 255 {
        return PropLookup::Invalid;
    }
    if create {
        let atom = crate::kernel32::process::global_add_atom(&s);
        if atom == 0 { PropLookup::Invalid } else { PropLookup::Atom(atom) }
    } else {
        match crate::kernel32::process::global_find_atom(&s) {
            Some(atom) => PropLookup::Atom(atom),
            None => PropLookup::Missing,
        }
    }
}

fn set_prop_impl(hwnd: usize, key: PropLookup, data: usize, string: bool) -> BOOL {
    let PropLookup::Atom(atom) = key else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    let new = WindowProperty { atom, data, string };
    // free_window removes the HWND before taking the property lock. Recheck
    // here so a concurrent destroy cannot leave an orphaned atom reference.
    let mut table = window_props().lock().unwrap();
    if !exists(hwnd) {
        drop(table);
        release_property(new);
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let props = table.entry(hwnd).or_default();
    if let Some(slot) = props.iter_mut().find(|prop| prop.atom == atom) {
        // A named property owns a global atom reference. Preserve that
        // reference when updating the same key through its numeric alias.
        let duplicate = string && slot.string;
        slot.string |= string;
        slot.data = data;
        drop(table);
        if duplicate { release_property(new); }
    } else {
        props.push(new);
    }
    TRUE
}

fn get_prop_impl(hwnd: usize, key: PropLookup) -> usize {
    if !exists(hwnd) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    let atom = match key {
        PropLookup::Atom(a) => a,
        PropLookup::Missing => return 0,
        PropLookup::Invalid => {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
    };
    window_props()
        .lock()
        .unwrap()
        .get(&hwnd)
        .and_then(|m| m.iter().find(|prop| prop.atom == atom).map(|prop| prop.data))
        .unwrap_or(0)
}

fn remove_prop_impl(hwnd: usize, key: PropLookup) -> usize {
    if !exists(hwnd) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    let atom = match key {
        PropLookup::Atom(a) => a,
        PropLookup::Missing => return 0,
        PropLookup::Invalid => {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
    };
    let mut table = window_props().lock().unwrap();
    let Some(props) = table.get_mut(&hwnd) else { return 0 };
    let Some(pos) = props.iter().position(|prop| prop.atom == atom) else { return 0 };
    let old = props.remove(pos);
    if props.is_empty() { table.remove(&hwnd); }
    drop(table);
    release_property(old);
    old.data
}

pub unsafe extern "win64" fn SetPropA(hwnd: HWND, lp_string: LPCSTR, h_data: usize) -> BOOL {
    set_prop_impl(hwnd as usize, resolve_prop(lp_string.cast(), true, true), h_data, lp_string as usize > 0xffff)
}

pub unsafe extern "win64" fn GetPropA(hwnd: HWND, lp_string: LPCSTR) -> usize {
    get_prop_impl(hwnd as usize, resolve_prop(lp_string.cast(), true, false))
}

pub unsafe extern "win64" fn RemovePropA(hwnd: HWND, lp_string: LPCSTR) -> usize {
    remove_prop_impl(hwnd as usize, resolve_prop(lp_string.cast(), true, false))
}

pub unsafe extern "win64" fn SetPropW(hwnd: HWND, lp_string: LPCWSTR, h_data: usize) -> BOOL {
    set_prop_impl(hwnd as usize, resolve_prop(lp_string.cast(), false, true), h_data, lp_string as usize > 0xffff)
}

pub unsafe extern "win64" fn GetPropW(hwnd: HWND, lp_string: LPCWSTR) -> usize {
    get_prop_impl(hwnd as usize, resolve_prop(lp_string.cast(), false, false))
}

pub unsafe extern "win64" fn RemovePropW(hwnd: HWND, lp_string: LPCWSTR) -> usize {
    remove_prop_impl(hwnd as usize, resolve_prop(lp_string.cast(), false, false))
}

// Wine 12.0-rc2 dlls/user32/property.c, LGPL-2.1-or-later.
// Copyright 1995, 1996, 2001 Alexandre Julliard.
unsafe fn enum_props(hwnd: HWND, callback: usize, param: LPARAM, wide: bool) -> i32 {
    if callback == 0 { set_error(e::INVALID_PARAMETER); return -1; }
    let Some(props) = property_snapshot(hwnd as usize) else { return -1 };
    let mut result = -1;
    // Do not hold the table lock across a callback. Each callback may
    // synchronously add/remove properties or destroy the window.
    for prop in props {
        let mut wide_name = [0u16; 256];
        let mut ansi_name = [0u8; 256];
        let (ptr, length) = if wide {
            let buf = wide_name.as_mut_ptr();
            (buf as usize, crate::kernel32::process::GlobalGetAtomNameW(prop.atom, buf, 256))
        } else {
            let buf = ansi_name.as_mut_ptr();
            (buf as usize, crate::kernel32::process::GlobalGetAtomNameA(prop.atom, buf, 256))
        };
        if length == 0 { continue; }
        result = crate::call_guest8(callback, hwnd as u64, ptr as u64, prop.data as u64, param as u64, 0, 0, 0, 0) as i32;
        if result == 0 { break; }
    }
    result
}

pub unsafe extern "win64" fn EnumPropsExW(hwnd: HWND, callback: usize, param: LPARAM) -> i32 {
    enum_props(hwnd, callback, param, true)
}
pub unsafe extern "win64" fn EnumPropsExA(hwnd: HWND, callback: usize, param: LPARAM) -> i32 {
    enum_props(hwnd, callback, param, false)
}
pub unsafe extern "win64" fn EnumPropsW(hwnd: HWND, callback: usize) -> i32 {
    enum_props(hwnd, callback, 0, true)
}
pub unsafe extern "win64" fn EnumPropsA(hwnd: HWND, callback: usize) -> i32 {
    enum_props(hwnd, callback, 0, false)
}
pub unsafe extern "win64" fn IsWindowUnicode(hwnd: HWND) -> BOOL {
    require(hwnd as usize).is_some_and(|w| {
        let (proc, ansi) = {
            let d = w.data();
            (d.wndproc, encoding::proc_is_ansi(&w, &d))
        };
        if matches!(proc, WNDPROC_HANDLE_DEF_DLG_A | WNDPROC_HANDLE_DEF_DLG_W) {
            super::dialog::unicode(w.hwnd).unwrap_or(!ansi)
        } else {
            !ansi
        }
    }) as BOOL
}

/// For DPI-aware processes on Windows 8.1/10/11, logical and physical screen
/// coordinates are identical (1:1).
pub unsafe extern "win64" fn LogicalToPhysicalPoint(hwnd: HWND, lp_point: *mut POINT) -> BOOL {
    if !desktop_handle_allowed(hwnd as usize) { return FALSE; }
    let h = hwnd as usize;
    if h != DESKTOP_HWND && require(h).is_none() {
        return FALSE;
    }
    if lp_point.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    guest_buffer(lp_point, 1, true) as BOOL
}

/// For DPI-aware processes on Windows 8.1/10/11, physical and logical screen
/// coordinates are identical (1:1).
pub unsafe extern "win64" fn PhysicalToLogicalPoint(hwnd: HWND, lp_point: *mut POINT) -> BOOL {
    if !desktop_handle_allowed(hwnd as usize) { return FALSE; }
    let h = hwnd as usize;
    if h != DESKTOP_HWND && require(h).is_none() {
        return FALSE;
    }
    if lp_point.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    guest_buffer(lp_point, 1, true) as BOOL
}

#[cfg(test)]
pub(super) fn with_table_write_lock_for_test<R>(f: impl FnOnce() -> R) -> R {
    let _t = table().write().unwrap();
    f()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    mod operations;

    #[test]
    fn ansi_class_is_distinct_from_an_invalid_or_unicode_window() {
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let class_name = c"AnsiWindowEncoding";
            let wc = class::WNDCLASS {
                style: 0, wndproc: WNDPROC_HANDLE_DEF_WINDOW_A, cls_extra: 0, wnd_extra: 0,
                instance: 0, icon: 0, cursor: 0, background: 0, menu_name: 0,
                class_name: class_name.as_ptr() as usize,
            };
            assert_ne!(class::RegisterClassA(&wc), 0);
            let h = create_virtual_dialog_hwnd("AnsiWindowEncoding", "", 0, wc.wndproc) as HWND;
            assert_eq!(IsWindow(h), TRUE);
            assert_eq!(IsWindowUnicode(h), FALSE);
            assert_eq!(crate::misc::win32u::NtUserCallHwnd(h, 12), 0);
            assert_eq!(DestroyWindow(h), TRUE);
            assert_eq!(class::UnregisterClassA(class_name.as_ptr().cast(), std::ptr::null_mut()), TRUE);
        }
    }

    #[test]
    fn property_lists_are_unaligned_safe_and_callbacks_can_remove_properties() {
        use crate::misc::win32u::{NtUserBuildPropList, NtUserGetAtomName, NtUserGetProp, UnicodeString};
        type Collected = Vec<(String, usize)>;
        unsafe extern "win64" fn collect(hwnd: HWND, key: LPCWSTR, data: usize, param: LPARAM) -> i32 {
            let items = &mut *(param as *mut Collected);
            items.push((crate::strings::from_wide(key), data));
            RemovePropW(hwnd, key);
            7
        }
        unsafe extern "win64" fn stop(_: HWND, key: LPCSTR, _: usize, _: LPARAM) -> i32 {
            (crate::strings::from_ansi(key) != "PropEnumerationKey") as i32
        }
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let h = create_virtual_dialog_hwnd("EnumPropTest", "", 0, WNDPROC_HANDLE_DEF_WINDOW_W) as HWND;
            let callback = collect as *const () as usize;
            let stop = stop as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            crate::register_native_va(stop as u64, stop);
            assert_eq!(IsWindowUnicode(h), TRUE);
            assert_eq!(EnumPropsExW(h, callback, 0), -1);
            let key = c"PropEnumerationKey".as_ptr().cast();
            assert_eq!(SetPropA(h, key, 0x1234), TRUE);
            assert_eq!(SetPropW(h, 42usize as LPCWSTR, 0x4242), TRUE);
            assert_eq!(EnumPropsExA(h, stop, 0), 0);
            let mut storage = [0xabu8; 39];
            let records = storage.as_mut_ptr().add(1);
            let total = records.add(32).cast::<u32>();
            assert_eq!(NtUserBuildPropList(h, 1, records, total), 0xc000_0023u32 as i32);
            assert_eq!(total.read_unaligned(), 2);
            assert_eq!(records.cast::<u64>().read_unaligned(), 0x1234);
            assert_eq!(*records.add(10), 1);
            assert_eq!(*records.add(16), 0xab);
            assert_eq!(NtUserBuildPropList(h, 2, records, total), 0);
            let atom = records.add(8).cast::<u16>().read_unaligned();
            assert_eq!(NtUserGetProp(h, atom as usize as LPCWSTR), 0x1234);
            assert_eq!(records.add(24).cast::<u16>().read_unaligned(), 42);
            assert_eq!(*records.add(26), 0);
            let mut name = [0xeeu8; 10];
            let mut desc = UnicodeString {
                length: 0, maximum_length: 8, _pad: 0, buffer: name.as_mut_ptr().add(1).cast(),
            };
            assert_eq!(NtUserGetAtomName(42, &mut desc), 3);
            assert_eq!(&name, &[0xee, b'#', 0, b'4', 0, b'2', 0, 0, 0, 0xee]);
            let mut items = Collected::new();
            assert_eq!(EnumPropsExW(h, callback, (&mut items as *mut Collected) as LPARAM), 7);
            assert_eq!(items, vec![("PropEnumerationKey".into(), 0x1234), ("#42".into(), 0x4242)]);
            assert_eq!(GetPropA(h, key), 0);
            assert_eq!(crate::kernel32::process::GlobalFindAtomA(key), 0);
            assert_eq!(DestroyWindow(h), TRUE);
        }
    }

    #[test]
    fn button_window_word_shares_check_state_and_rejects_longs() {
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = create_virtual_dialog_hwnd("Button", "", 0, WNDPROC_HANDLE_BUTTON) as HWND;
            get(hwnd as usize).unwrap().data().style |= controls::BS_CHECKBOX;
            assert_eq!(GetClassLongA(hwnd, GCL_CBWNDEXTRA), 8);
            assert_eq!(GetWindowWord(hwnd, 0), 0);
            set_error(0xdead_beef);
            assert_eq!(SetWindowWord(hwnd, 0, 0xdead), 0);
            assert_eq!(GetWindowWord(hwnd, 0), 0xdead);
            assert_eq!(crate::teb::last_error(), 0xdead_beef);
            assert_eq!(GetWindowLongW(hwnd, 0), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_INDEX);
            assert_eq!(SetWindowLongA(hwnd, 0, 0x12345678), 0);
            assert_eq!(send_message(hwnd as usize, wm::BM_GETCHECK, 0, 0), 1);
            send_message(hwnd as usize, wm::BM_SETCHECK, 0, 0);
            assert_eq!(GetWindowWord(hwnd, 0), 0xdeac);
            send_message(hwnd as usize, wm::BM_SETSTATE, 0, 0);
            assert_eq!(GetWindowWord(hwnd, 0), 0xdea8);
            assert_eq!(SetWindowWord(hwnd, GWL_STYLE, 1), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_INDEX);
            assert_eq!(DestroyWindow(hwnd), TRUE);
        }
    }

    #[test]
    fn class_and_window_extra_widths_names_and_unaligned_outputs() {
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let name = crate::strings::to_wide_z("ClassExtraWidths");
            let wc = class::WNDCLASS {
                style: 0, wndproc: test_proc_handle(), cls_extra: 5, wnd_extra: 3, instance: 0,
                icon: 0, cursor: 0, background: 0, menu_name: 0, class_name: name.as_ptr() as usize,
            };
            let atom = class::RegisterClassW(&wc);
            assert_ne!(atom, 0);
            let mut raw = [0xa5u8; 74];
            let plain = raw.as_mut_ptr().add(1).cast::<class::WNDCLASS>();
            let null = std::ptr::null_mut();
            assert_eq!(class::GetClassInfoA(null, b"ClassExtraWidths\0".as_ptr(), plain), atom as BOOL);
            assert_eq!(std::ptr::addr_of!((*plain).cls_extra).read_unaligned(), 5);
            assert_eq!((raw[0], raw[73]), (0xa5, 0xa5));
            let hwnd = CreateWindowExW(0, name.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0,
                HWND_MESSAGE as HWND, 0, null, null);
            assert!(!hwnd.is_null());
            assert_eq!(SetWindowWord(hwnd, 1, 0x1122), 0);
            assert_eq!(GetWindowWord(hwnd, 1), 0x1122);
            assert_eq!(SetClassLongA(hwnd, 1, 0x12345678), 0);
            assert_eq!(GetClassLongW(hwnd, 1), 0x12345678);
            assert_eq!(SetClassWord(hwnd, 3, 0x9abc), 0x1234);
            assert_eq!(GetClassWord(hwnd, 3), 0x9abc);
            assert_eq!(GetClassLongA(hwnd, 1), 0x9abc_5678);
            assert_eq!(GetClassLongPtrA(hwnd, 1), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_INDEX);
            assert_eq!(GetClassWord(hwnd, GCW_ATOM), atom);
            let mut result = [0xceu8; 10];
            let out = result.as_mut_ptr().add(1);
            assert_eq!(GetClassNameW(hwnd, out.cast(), 4), 3);
            assert_eq!(result, [0xce, b'C', 0, b'l', 0, b'a', 0, 0, 0, 0xce]);
            assert_eq!(RealGetWindowClassA(hwnd, out, 4), 3);
            assert_eq!(&result[1..5], b"Cla\0");
            assert_eq!(DestroyWindow(hwnd), TRUE);
            assert_eq!(class::UnregisterClassW(name.as_ptr(), null), TRUE);
        }
    }

    static LOG: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    static SIZES: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn test_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        LOG.lock().unwrap().push(m);
        if m == wm::SIZE {
            SIZES.store(l as u32, Ordering::SeqCst);
        }
        super::super::defproc::DefWindowProcW(h, m, w, l)
    }

    fn test_proc_handle() -> usize {
        super::super::register_typed_host_wndproc(test_proc)
    }

    fn register(name: &str) -> Vec<u16> {
        let n = crate::strings::to_wide_z(name);
        let wc = class::WNDCLASS {
            style: 0,
            wndproc: test_proc_handle(),
            cls_extra: 0,
            wnd_extra: 16,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: n.as_ptr() as usize,
        };
        unsafe { assert_ne!(class::RegisterClassW(&wc), 0) };
        n
    }

    /// The message log and activation state are global: run the window
    /// tests one at a time (shared with other user32-state tests).
    use super::super::TEST_SERIAL as SERIAL;

    #[test]
    fn create_show_destroy_sequence() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register("Aw2TestWinSeq");
            let title = crate::strings::to_wide_z("hello");
            LOG.lock().unwrap().clear();
            let style = ws::CAPTION | ws::SYSMENU | ws::THICKFRAME;
            let h = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), style, 10, 20, 640, 480, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut());
            assert!(!h.is_null());
            let log = LOG.lock().unwrap().clone();
            assert_eq!(&log[..], &[wm::GETMINMAXINFO, wm::NCCREATE, wm::NCCALCSIZE, wm::CREATE, wm::SIZE, wm::MOVE]);
            // Title set by DefWindowProc(WM_NCCREATE).
            let mut buf = [0u16; 16];
            assert_eq!(GetWindowTextW(h, buf.as_mut_ptr(), 16), 5);
            // Client = window minus title bar.
            let mut r = RECT::default();
            GetClientRect(h, &mut r);
            let (_, t, _, _) = nc_insets(style, 0);
            assert_eq!((r.right, r.bottom), (640, 480 - t));
            let mut wr = RECT::default();
            GetWindowRect(h, &mut wr);
            assert_eq!(wr, RECT::new(10, 20, 650, 500));
            let mut p = POINT { x: 0, y: 0 };
            ClientToScreen(h, &mut p);
            assert_eq!((p.x, p.y), (10, 20 + t));
            // Window longs.
            SetWindowLongPtrW(h, GWLP_USERDATA, 0x1234);
            assert_eq!(GetWindowLongPtrW(h, GWLP_USERDATA), 0x1234);
            SetWindowLongPtrW(h, 8, 0x55);
            assert_eq!(GetWindowLongPtrW(h, 8), 0x55);
            assert_eq!(GetWindowLongW(h, GWL_STYLE) as u32 & ws::CAPTION, ws::CAPTION);
            // Show: activation + focus.
            LOG.lock().unwrap().clear();
            assert_eq!(ShowWindow(h, SW_SHOW), FALSE);
            let log = LOG.lock().unwrap().clone();
            assert_eq!(log[0], wm::SHOWWINDOW);
            assert_eq!(log[1], wm::WINDOWPOSCHANGING);
            assert!(log.contains(&wm::ACTIVATE));
            assert!(log.contains(&wm::SETFOCUS));
            assert_eq!(super::super::input::GetFocus() as usize, h as usize);
            assert_eq!(IsWindowVisible(h), TRUE);
            // Paint is pending after show and cleared by BeginPaint (DefWindowProc).
            let mut m = MSG::default();
            assert_eq!(message::PeekMessageW(&mut m, h, wm::PAINT, wm::PAINT, 0), TRUE);
            message::DispatchMessageW(&m);
            assert_eq!(message::PeekMessageW(&mut m, h, wm::PAINT, wm::PAINT, 0), FALSE);
            // Resize -> WM_SIZE through DefWindowProc(WM_WINDOWPOSCHANGED).
            SetWindowPos(h, std::ptr::null_mut(), 0, 0, 800, 600, SWP_NOMOVE | SWP_NOZORDER);
            assert_eq!(SIZES.load(Ordering::SeqCst), make_long(800, 600 - t) as u32);
            // Close -> DestroyWindow via DefWindowProc.
            LOG.lock().unwrap().clear();
            message::SendMessageW(h, wm::CLOSE, 0, 0);
            assert_eq!(IsWindow(h), FALSE);
            let log = LOG.lock().unwrap().clone();
            assert!(log.contains(&wm::DESTROY) && log.ends_with(&[wm::NCDESTROY]));
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    static OLD_PROC: AtomicUsize = AtomicUsize::new(0);
    static SUB_HITS: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn sub_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == 0x0400 {
            SUB_HITS.fetch_add(1, Ordering::SeqCst);
        }
        message::CallWindowProcW(OLD_PROC.load(Ordering::SeqCst), h, m, w, l)
    }

    /// Close a window owned by a thread running a GetMessage loop and wait
    /// for that thread to exit. WM_QUIT is posted after WM_CLOSE, and posted
    /// messages are retrieved first, so the owner has dispatched WM_CLOSE (and
    /// DefWindowProc has destroyed the window) by the time it sees WM_QUIT.
    /// No timing assumptions: `tid` must be captured while the window exists.
    unsafe fn close_and_join(h: usize, tid: u32, owner: std::thread::JoinHandle<()>) {
        message::PostMessageW(h as HWND, wm::CLOSE, 0, 0);
        message::PostThreadMessageW(tid, wm::QUIT, 0, 0);
        owner.join().unwrap();
        assert!(!exists(h), "WM_CLOSE did not destroy {h:#x}");
    }

    /// Owner thread: create a window, report (hwnd, owner tid), pump messages
    /// until WM_QUIT.
    fn spawn_owner(class: &'static str, style: u32, foreground: bool) -> (usize, u32, std::thread::JoinHandle<()>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let owner = std::thread::spawn(move || unsafe {
            let cls = register(class);
            let h = CreateWindowExW(0, cls.as_ptr(), std::ptr::null(), style, 0, 0, 10, 10, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut());
            assert!(!h.is_null());
            if foreground {
                super::super::input::SetForegroundWindow(h);
            }
            tx.send((h as usize, get(h as usize).unwrap().tid)).unwrap();
            let mut m = MSG::default();
            while message::GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
                message::DispatchMessageW(&m);
            }
        });
        let (h, tid) = rx.recv().unwrap();
        (h, tid, owner)
    }

    /// Wwise (0x14152d2b0) subclasses the game's window from its own thread:
    /// GetForegroundWindow, Get/SetWindowLongPtrW(GWLP_WNDPROC), CallWindowProcW.
    #[test]
    fn subclass_from_other_thread() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (hu, tid, owner) = spawn_owner("Aw2TestWinSub", ws::POPUP | ws::VISIBLE, true);
        let h = hu as HWND;
        unsafe {
            assert_eq!(super::super::input::GetForegroundWindow() as usize, hu);
            let old = GetWindowLongPtrW(h, GWLP_WNDPROC);
            assert_eq!(old as usize, test_proc_handle());
            OLD_PROC.store(old as usize, Ordering::SeqCst);
            let sub_handle = super::super::register_typed_host_wndproc(sub_proc);
            assert_eq!(SetWindowLongPtrW(h, GWLP_WNDPROC, sub_handle as isize), old);
            assert_eq!(GetWindowLongPtrW(h, GWLP_WNDPROC) as usize, sub_handle);
            LOG.lock().unwrap().clear();
            // Cross-thread SendMessage returns only after the owner processed it.
            message::SendMessageW(h, 0x0400, 0, 0);
            assert_eq!(SUB_HITS.load(Ordering::SeqCst), 1);
            // Chained to the original procedure.
            assert!(LOG.lock().unwrap().contains(&0x0400));
            close_and_join(hu, tid, owner);
        }
    }

    #[test]
    fn cross_thread_send_message() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (h, tid, owner) = spawn_owner("Aw2TestWinXT", ws::POPUP, false);
        let title = crate::strings::to_wide_z("xt");
        unsafe {
            assert_eq!(message::SendMessageW(h as HWND, wm::SETTEXT, 0, title.as_ptr() as LPARAM), 1);
        }
        assert_eq!(String::from_utf16_lossy(&internal_text(h).unwrap()), "xt");
        // Window is destroyed by DefWindowProc(WM_CLOSE) on the owner thread.
        unsafe { close_and_join(h, tid, owner) };
    }

    #[test]
    fn per_monitor_dpi_for_window_and_adjust_rect() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = crate::macos::display::build_displays(
            &[
                crate::macos::display::ScreenDesc {
                    id: 951,
                    frame_pt: (0.0, 0.0, 1512.0, 982.0),
                    visible_pt: (0.0, 0.0, 1512.0, 950.0),
                    backing_scale: 2.0,
                    refresh_hz: 120,
                    name: "Retina".into(),
                },
                crate::macos::display::ScreenDesc {
                    id: 952,
                    frame_pt: (1512.0, -98.0, 1920.0, 1080.0),
                    visible_pt: (1512.0, -98.0, 1920.0, 1055.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "External".into(),
                },
            ],
            28.0,
            true,
        );
        crate::macos::display::with_test_displays(d, || {
            std::thread::spawn(|| unsafe {
                let cls = register("Aw2TestWinMixedDpi");
                let style = ws::CAPTION | ws::SYSMENU | ws::THICKFRAME;
                // Create on primary Retina monitor (0..3024, 192 DPI).
                let h = CreateWindowExW(
                    0,
                    cls.as_ptr(),
                    std::ptr::null(),
                    style,
                    100,
                    100,
                    800,
                    600,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                assert!(!h.is_null());
                assert_eq!(GetDpiForSystem(), 192);
                assert_eq!(GetDpiForWindow(h), 192);

                // Client inset on 2x Retina monitor should be 28*2 = 56 px.
                let mut rc_ret = RECT::default();
                GetClientRect(h, &mut rc_ret);
                assert_eq!(rc_ret.height(), 600 - 56);

                // Move window onto 1x external monitor (3024..4944, 96 DPI).
                SetWindowPos(h, std::ptr::null_mut(), 3200, 100, 800, 600, SWP_NOZORDER | SWP_NOACTIVATE);
                assert_eq!(GetDpiForWindow(h), 96);
                let mut rc_ext = RECT::default();
                GetClientRect(h, &mut rc_ext);
                assert_eq!(rc_ext.height(), 600 - 28);

                // AdjustWindowRectExForDpi respects passed DPI.
                let mut r96 = RECT::new(0, 0, 800, 600);
                let mut r192 = RECT::new(0, 0, 800, 600);
                assert_eq!(AdjustWindowRectExForDpi(&mut r96, style, FALSE, 0, 96), TRUE);
                assert_eq!(AdjustWindowRectExForDpi(&mut r192, style, FALSE, 0, 192), TRUE);
                assert_eq!(r96.height(), 600 + 28);
                assert_eq!(r192.height(), 600 + 56);

                DestroyWindow(h);
                class::UnregisterClassW(cls.as_ptr(), std::ptr::null_mut());
            })
            .join()
            .unwrap();
        });
    }

    #[test]
    fn single_surface_mode_locks_windowed_borderless_and_fullscreen_identically() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = crate::macos::display::build_displays(
            &[crate::macos::display::ScreenDesc {
                id: 960,
                frame_pt: (0.0, 0.0, 956.0, 440.0),
                visible_pt: (0.0, 0.0, 956.0, 440.0),
                backing_scale: 1600.0 / 956.0,
                refresh_hz: 120,
                name: "iOS Locked".into(),
            }],
            0.0,
            true,
        );
        crate::macos::display::with_test_displays(d, || {
            crate::macos::with_single_surface_mode(true, || {
                std::thread::spawn(|| unsafe {
                    let cls = register("Aw2TestSingleSurface");
                    // Windowed creation with WS_OVERLAPPEDWINDOW + smaller size (1280x720)
                    let windowed_style = ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;
                    let h = CreateWindowExW(
                        0,
                        cls.as_ptr(),
                        std::ptr::null(),
                        windowed_style,
                        100,
                        50,
                        1280,
                        720,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    assert!(!h.is_null());

                    let mut wr = RECT::default();
                    let mut cr = RECT::default();
                    GetWindowRect(h, &mut wr);
                    GetClientRect(h, &mut cr);
                    assert_eq!(wr, RECT::new(0, 0, 1600, 736));
                    assert_eq!(cr, RECT::new(0, 0, 1600, 736));

                    // AdjustWindowRectEx adds zero non-client insets in single-surface mode
                    let mut adj = RECT::new(0, 0, 1600, 736);
                    assert_eq!(AdjustWindowRectEx(&mut adj, windowed_style, FALSE, 0), TRUE);
                    assert_eq!(adj, RECT::new(0, 0, 1600, 736));

                    // Switching to Borderless (WS_POPUP) + SetWindowPos to an arbitrary rect stays locked
                    SetWindowLongW(h, GWL_STYLE, (ws::POPUP | ws::VISIBLE) as i32);
                    SetWindowPos(h, std::ptr::null_mut(), 200, 120, 800, 600, SWP_FRAMECHANGED | SWP_NOZORDER);
                    GetWindowRect(h, &mut wr);
                    GetClientRect(h, &mut cr);
                    assert_eq!(wr, RECT::new(0, 0, 1600, 736));
                    assert_eq!(cr, RECT::new(0, 0, 1600, 736));

                    // Switching back to Windowed + MoveWindow stays locked to the exact same rect
                    SetWindowLongW(h, GWL_STYLE, (windowed_style | ws::VISIBLE) as i32);
                    MoveWindow(h, 50, 50, 1024, 576, TRUE);
                    GetWindowRect(h, &mut wr);
                    GetClientRect(h, &mut cr);
                    assert_eq!(wr, RECT::new(0, 0, 1600, 736));
                    assert_eq!(cr, RECT::new(0, 0, 1600, 736));

                    DestroyWindow(h);
                    class::UnregisterClassW(cls.as_ptr(), std::ptr::null_mut());
                })
                .join()
                .unwrap();
            });
        });
    }

    #[test]
    fn window_props_and_logical_physical_points() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register("Aw2TestPropsAndDpiPts");
            let h = CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                0,
                0,
                100,
                100,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h.is_null());

            // Case-insensitive string keys and integer atom keys roundtrip and clean up on destroy.
            assert_eq!(SetPropA(h, c"MyCustomProp".as_ptr().cast(), 0xDEAD_BEEF), TRUE);
            assert_eq!(GetPropA(h, c"mycustomprop".as_ptr().cast()), 0xDEAD_BEEF);
            let wide_key = crate::strings::to_wide_z("MYCUSTOMPROP");
            assert_eq!(GetPropW(h, wide_key.as_ptr()), 0xDEAD_BEEF);
            assert_eq!(RemovePropA(h, c"MYCUSTOMPROP".as_ptr().cast()), 0xDEAD_BEEF);
            assert_eq!(GetPropA(h, c"MyCustomProp".as_ptr().cast()), 0);

            assert_eq!(SetPropA(h, 0xC001usize as LPCSTR, 0x1234_5678), TRUE);
            assert_eq!(GetPropA(h, 0xC001usize as LPCSTR), 0x1234_5678);

            // Global atom <-> string interoperability in both directions (A & W, case-insensitive).
            let atom_w_name = crate::strings::to_wide_z("SharedAtomProp");
            let atom = crate::kernel32::process::GlobalAddAtomW(atom_w_name.as_ptr());
            assert!(atom >= 0xC000);
            assert_eq!(SetPropW(h, atom as usize as LPCWSTR, 0xCAFE_BABE), TRUE);
            assert_eq!(GetPropA(h, c"sharedatomprop".as_ptr().cast()), 0xCAFE_BABE);
            assert_eq!(GetPropW(h, atom_w_name.as_ptr()), 0xCAFE_BABE);
            assert_eq!(RemovePropA(h, c"SHAREDATOMPROP".as_ptr().cast()), 0xCAFE_BABE);
            assert_eq!(GetPropW(h, atom as usize as LPCWSTR), 0);

            // Set via string first, then look up and remove via GlobalAddAtomA atom.
            assert_eq!(SetPropA(h, c"StringFirstProp".as_ptr().cast(), 0x55AA_1122), TRUE);
            let atom2 = crate::kernel32::process::GlobalAddAtomA(c"stringfirstprop".as_ptr().cast());
            assert!(atom2 >= 0xC000);
            assert_eq!(GetPropW(h, atom2 as usize as LPCWSTR), 0x55AA_1122);
            assert_eq!(RemovePropW(h, atom2 as usize as LPCWSTR), 0x55AA_1122);
            assert_eq!(GetPropA(h, c"StringFirstProp".as_ptr().cast()), 0);

            assert_eq!(SetPropA(std::ptr::null_mut(), c"x".as_ptr().cast(), 1), FALSE);
            assert_eq!(SetPropA(h, std::ptr::null(), 1), FALSE);

            // LogicalToPhysicalPoint / PhysicalToLogicalPoint validate HWND + pointer.
            let mut pt = POINT { x: 320, y: 240 };
            assert_eq!(LogicalToPhysicalPoint(h, &mut pt), TRUE);
            assert_eq!(pt, POINT { x: 320, y: 240 });
            assert_eq!(PhysicalToLogicalPoint(h, &mut pt), TRUE);
            assert_eq!(pt, POINT { x: 320, y: 240 });
            assert_eq!(LogicalToPhysicalPoint(h, std::ptr::null_mut()), FALSE);
            assert_eq!(PhysicalToLogicalPoint(0xBADusize as HWND, &mut pt), FALSE);

            let hu = h as usize;
            DestroyWindow(h);
            assert!(!window_props().lock().unwrap().contains_key(&hu));
            class::UnregisterClassW(cls.as_ptr(), std::ptr::null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn message_only_windows_enum_stop_placement_and_child_hwndparent() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        static ENUM_SEEN: AtomicU32 = AtomicU32::new(0);
        unsafe fn enum_stop_dispatcher(
            _va: u64,
            _rcx: u64,
            rdx: u64,
            _r8: u64,
            _r9: u64,
            _a5: u64,
            _a6: u64,
            _a7: u64,
            _a8: u64,
        ) -> u64 {
            ENUM_SEEN.fetch_add(1, Ordering::SeqCst);
            // Return lparam (0 = stop immediately, 1 = continue).
            rdx
        }

        std::thread::spawn(|| unsafe {
            let cls = register("TestWinConformanceEdge");
            let title_msg1 = crate::strings::to_wide_z("MsgOnly1");
            let title_msg2 = crate::strings::to_wide_z("MsgOnly2");

            // 1. HWND_MESSAGE windows: invisible even with WS_VISIBLE, not in top-level zorder,
            //    no native window, GA_PARENT == HWND_MESSAGE, discoverable via FindWindowEx(HWND_MESSAGE).
            let m1 = CreateWindowExW(
                0,
                cls.as_ptr(),
                title_msg1.as_ptr(),
                ws::POPUP | ws::VISIBLE,
                10,
                10,
                100,
                100,
                HWND_MESSAGE as HWND,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let m2 = CreateWindowExW(
                0,
                cls.as_ptr(),
                title_msg2.as_ptr(),
                ws::POPUP,
                10,
                10,
                100,
                100,
                HWND_MESSAGE as HWND,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!m1.is_null() && !m2.is_null());
            assert!(GetParent(m1).is_null());
            assert_eq!(GetAncestor(m1, 1 /* GA_PARENT */) as usize, HWND_MESSAGE);
            assert_eq!(IsChild(HWND_MESSAGE as HWND, m1), FALSE);
            assert_eq!(IsWindowVisible(m1), FALSE);
            assert!(!get(m1 as usize).unwrap().data().native);
            assert!(!top_level_windows().contains(&(m1 as usize)));
            assert!(FindWindowW(cls.as_ptr(), title_msg1.as_ptr()).is_null());
            assert_eq!(FindWindowExW(HWND_MESSAGE as HWND, std::ptr::null_mut(), cls.as_ptr(), std::ptr::null()), m1);
            assert_eq!(FindWindowExW(HWND_MESSAGE as HWND, m1, cls.as_ptr(), std::ptr::null()), m2);

            // 2. Top-level windows + EnumWindows/EnumThreadWindows returning FALSE when callback returns FALSE.
            let p1 = CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                20,
                30,
                200,
                150,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let p2 = CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                40,
                50,
                200,
                150,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!p1.is_null() && !p2.is_null());
            {
                let _disp = crate::tests::install_test_guest_dispatcher(Some(enum_stop_dispatcher));
                let tid = crate::teb::thread_id();
                ENUM_SEEN.store(0, Ordering::SeqCst);
                assert_eq!(EnumWindows(0x1000, 0), FALSE);
                assert_eq!(ENUM_SEEN.load(Ordering::SeqCst), 1);

                ENUM_SEEN.store(0, Ordering::SeqCst);
                assert_eq!(EnumThreadWindows(tid, 0x1000, 0), FALSE);
                assert_eq!(ENUM_SEEN.load(Ordering::SeqCst), 1);

                ENUM_SEEN.store(0, Ordering::SeqCst);
                assert_eq!(EnumThreadWindows(tid, 0x1000, 1), TRUE);
                assert_eq!(ENUM_SEEN.load(Ordering::SeqCst), 2, "message-only windows must be excluded from EnumThreadWindows");
            }

            // 3. SetWindowPlacement length validation + unaligned geometry/placement I/O + MapWindowPoints null guard.
            let bad_wp = WINDOWPLACEMENT {
                length: 0,
                flags: 0,
                show_cmd: SW_SHOWNORMAL as u32,
                min_pos: POINT::default(),
                max_pos: POINT::default(),
                normal: RECT::new(0, 0, 100, 100),
            };
            crate::teb::set_last_error(0);
            assert_eq!(SetWindowPlacement(p1, &bad_wp), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let mut wp_buf = vec![0u8; std::mem::size_of::<WINDOWPLACEMENT>() + 1];
            let unaligned_wp = wp_buf.as_mut_ptr().add(1) as *mut WINDOWPLACEMENT;
            assert_eq!(GetWindowPlacement(p1, unaligned_wp), TRUE);
            let mut got_wp = std::ptr::read_unaligned(unaligned_wp);
            assert_eq!(got_wp.length as usize, std::mem::size_of::<WINDOWPLACEMENT>());
            got_wp.normal = RECT::new(10, 15, 210, 165);
            std::ptr::write_unaligned(unaligned_wp, got_wp);
            assert_eq!(SetWindowPlacement(p1, unaligned_wp), TRUE);

            crate::teb::set_last_error(0);
            assert_eq!(MapWindowPoints(p1, p2, std::ptr::null_mut(), 1), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let mut pt_buf = [0u8; std::mem::size_of::<POINT>() + 1];
            let unaligned_pt = pt_buf.as_mut_ptr().add(1) as *mut POINT;
            std::ptr::write_unaligned(unaligned_pt, POINT { x: 5, y: 7 });
            assert_eq!(ClientToScreen(p2, unaligned_pt), TRUE);
            assert_eq!(std::ptr::read_unaligned(unaligned_pt), POINT { x: 45, y: 57 });
            assert_eq!(ScreenToClient(p2, unaligned_pt), TRUE);
            assert_eq!(std::ptr::read_unaligned(unaligned_pt), POINT { x: 5, y: 7 });

            // 4. SetWindowLongPtrW(GWLP_HWNDPARENT) reparents child windows and returns old parent.
            let child = CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::CHILD,
                0,
                0,
                50,
                50,
                p1,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!child.is_null());
            assert_eq!(GetWindowLongPtrW(child, GWLP_HWNDPARENT) as usize, p1 as usize);
            assert_eq!(SetWindowLongPtrW(child, GWLP_HWNDPARENT, p2 as isize) as usize, p1 as usize);
            assert_eq!(GetWindowLongPtrW(child, GWLP_HWNDPARENT) as usize, p2 as usize);
            assert_eq!(GetParent(child), p2);

            DestroyWindow(child);
            DestroyWindow(p2);
            DestroyWindow(p1);
            DestroyWindow(m2);
            DestroyWindow(m1);
            class::UnregisterClassW(cls.as_ptr(), std::ptr::null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn adjust_window_rect_styles_and_flash_window_ex_cross_thread() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            crate::macos::display::with_test_displays(
                crate::macos::display::build_displays(&[], 28.0, false),
                || {
                    // AdjustWindowRectExForDpi: dpi=0 fails cleanly; menu & extended edges scale by DPI.
                    let mut r0 = RECT::new(0, 0, 400, 300);
                    assert_eq!(AdjustWindowRectExForDpi(&mut r0, ws::CAPTION, FALSE, 0, 0), FALSE);
                    assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

                    let mut r_menu = RECT::new(0, 0, 400, 300);
                    assert_eq!(AdjustWindowRectExForDpi(&mut r_menu, ws::CAPTION, TRUE, 0, 96), TRUE);
                    assert_eq!(r_menu, RECT::new(0, -(28 + 20), 400, 300));

                    let mut r_tool = RECT::new(0, 0, 400, 300);
                    assert_eq!(AdjustWindowRectExForDpi(&mut r_tool, ws::CAPTION, FALSE, ws::EX_TOOLWINDOW | ws::EX_CLIENTEDGE, 96), TRUE);
                    assert_eq!(r_tool, RECT::new(-2, -(22 + 2), 402, 302));

                    let mut r_border = RECT::new(10, 20, 110, 120);
                    assert_eq!(AdjustWindowRectExForDpi(&mut r_border, ws::BORDER, FALSE, ws::EX_STATICEDGE, 192), TRUE);
                    assert_eq!(r_border, RECT::new(10 - 4, 20 - 4, 110 + 4, 120 + 4));
                },
            );

            // FlashWindowEx validation + cross-thread non-blocking behavior (owner thread NOT pumping).
            assert_eq!(FlashWindowEx(std::ptr::null()), FALSE);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            let bad = FLASHWINFO { cb_size: 16, hwnd: 0x1234, dw_flags: FLASHW_ALL, u_count: 1, dw_timeout: 0 };
            assert_eq!(FlashWindowEx(&bad as *const FLASHWINFO as *const u8), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let (tx, rx) = std::sync::mpsc::channel::<usize>();
            let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
            let owner = std::thread::spawn(move || {
                let cls = register("Aw2FlashOwner");
                let h = CreateWindowExW(
                    0,
                    cls.as_ptr(),
                    std::ptr::null(),
                    ws::CAPTION,
                    0,
                    0,
                    200,
                    150,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                assert!(!h.is_null());
                tx.send(h as usize).unwrap();
                // Deliberately block WITHOUT pumping messages until FlashWindowEx returns on caller thread!
                done_rx.recv().unwrap();
                let mut m = MSG::default();
                // The non-blocking WM_NCACTIVATE notification must have been delivered to our queue.
                let _ = message::PeekMessageW(&mut m, h, wm::NCACTIVATE, wm::NCACTIVATE, message::PM_REMOVE);
                DestroyWindow(h);
                class::UnregisterClassW(cls.as_ptr(), std::ptr::null_mut());
            });

            let hwnd = rx.recv().unwrap() as HWND;
            // Must return immediately without deadlocking on the blocked owner thread.
            let fi = FLASHWINFO { cb_size: 32, hwnd: hwnd as usize, dw_flags: FLASHW_CAPTION, u_count: 1, dw_timeout: 0 };
            assert_eq!(FlashWindowEx(&fi as *const FLASHWINFO as *const u8), TRUE);
            assert_eq!(FlashWindowEx(&fi as *const FLASHWINFO as *const u8), FALSE);
            assert_eq!(FlashWindow(hwnd, TRUE), TRUE);
            done_tx.send(()).unwrap();
            owner.join().unwrap();
        }
    }

    #[test]
    fn borderless_and_windowed_modes_preserve_style_aspect_and_message_order() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = crate::macos::display::build_displays(
            &[crate::macos::display::ScreenDesc {
                id: 978,
                frame_pt: (0.0, 0.0, 3440.0, 1440.0),
                visible_pt: (0.0, 0.0, 3440.0, 1400.0),
                backing_scale: 1.0,
                refresh_hz: 175,
                name: "Ultrawide".into(),
            }],
            28.0,
            true,
        );
        crate::macos::display::with_test_displays(d, || {
            crate::macos::with_single_surface_mode(false, || {
                std::thread::spawn(|| unsafe {
                    let cls = register("Aw2TestThreeModes");
                    // 1. Borderless WS_POPUP covering full 3440x1440 ultrawide anchored at +work.top (y=40)
                    //    or workspace-relative -work.top (y=-40) must snap to (0, 0) covering the full display
                    //    and must NOT be shrunk or given WS_CAPTION.
                    assert_eq!(
                        snap_borderless_fullscreen_rect(RECT::new(0, -40, 3440, 1400), ws::POPUP | ws::VISIBLE),
                        RECT::new(0, 0, 3440, 1440),
                    );
                    let h = CreateWindowExW(
                        0, cls.as_ptr(), std::ptr::null(), ws::POPUP | ws::VISIBLE,
                        0, 40, 3440, 1440, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(),
                    );
                    assert!(!h.is_null());
                    assert_eq!(GetWindowLongW(h, GWL_STYLE) as u32 & (ws::POPUP | ws::CAPTION), ws::POPUP);
                    let mut wr = RECT::default();
                    let mut cr = RECT::default();
                    GetWindowRect(h, &mut wr);
                    GetClientRect(h, &mut cr);
                    assert_eq!(wr, RECT::new(0, 0, 3440, 1440));
                    assert_eq!((cr.width(), cr.height()), (3440, 1440));

                    // 2. Switch Borderless -> Windowed via SetWindowLong(GWL_STYLE) + MoveWindow (no SWP_FRAMECHANGED).
                    LOG.lock().unwrap().clear();
                    let windowed_style = ws::CAPTION | ws::SYSMENU | ws::MINIMIZEBOX | ws::MAXIMIZEBOX | ws::THICKFRAME | ws::VISIBLE;
                    SetWindowLongW(h, GWL_STYLE, windowed_style as i32);
                    assert!(get(h as usize).unwrap().data().style_dirty);
                    MoveWindow(h, 100, 100, 2560, 1080 + 28, TRUE);
                    assert!(!get(h as usize).unwrap().data().style_dirty);
                    GetClientRect(h, &mut cr);
                    assert_eq!((cr.width(), cr.height()), (2560, 1080));
                    let seq = LOG.lock().unwrap().clone();
                    let pos_changing = seq.iter().position(|&m| m == wm::WINDOWPOSCHANGING).expect("WM_WINDOWPOSCHANGING");
                    let nccalc = seq.iter().position(|&m| m == wm::NCCALCSIZE).expect("WM_NCCALCSIZE");
                    let pos_changed = seq.iter().position(|&m| m == wm::WINDOWPOSCHANGED).expect("WM_WINDOWPOSCHANGED");
                    let mv = seq.iter().position(|&m| m == wm::MOVE).expect("WM_MOVE");
                    let sz = seq.iter().position(|&m| m == wm::SIZE).expect("WM_SIZE");
                    assert!(pos_changing < nccalc && nccalc < pos_changed && pos_changed < mv && mv < sz, "bad message order: {seq:?}");

                    // 3. Switch Windowed -> Borderless keeping outer rect unchanged still triggers WM_SIZE because client height grows by titlebar.
                    LOG.lock().unwrap().clear();
                    SetWindowLongW(h, GWL_STYLE, (ws::POPUP | ws::VISIBLE) as i32);
                    SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
                    GetClientRect(h, &mut cr);
                    assert_eq!((cr.width(), cr.height()), (2560, 1080 + 28));
                    assert!(LOG.lock().unwrap().contains(&wm::SIZE));

                    // 4. NativeEvent::DisplayChanged delivers WM_DISPLAYCHANGE.
                    LOG.lock().unwrap().clear();
                    handle_native_event(h as usize, NativeEvent::DisplayChanged { bpp: 32, width: 3440, height: 1440 });
                    assert_eq!(*LOG.lock().unwrap(), vec![wm::DISPLAYCHANGE]);

                    DestroyWindow(h);
                    class::UnregisterClassW(cls.as_ptr(), std::ptr::null_mut());
                })
                .join()
                .unwrap();
            });
        });
    }
}
