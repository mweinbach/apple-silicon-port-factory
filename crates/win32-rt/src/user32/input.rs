//! Input: activation/focus/capture, keyboard state, translation of native
//! (AppKit) input into queued Win32 input messages, and raw input.
//!
//! The `native_*` entry points run on the AppKit main thread: they only
//! touch atomics/mutexes and queue messages — no TEB, no guest code.

pub(super) mod groups;
// @exports AttachThreadInput BlockInput IsThreadMessageQueueAttached
pub use groups::{AttachThreadInput, BlockInput, IsThreadMessageQueueAttached};
pub(crate) use groups::{queue_attached, register_system_thread_no_merge, set_thread_queue_merge};
mod foreground;
pub(crate) use foreground::foreground_locked;
// @exports LockSetForegroundWindow SetProcessLaunchForegroundPolicy
pub use foreground::{LockSetForegroundWindow, SetProcessLaunchForegroundPolicy};
pub(crate) use foreground::{allow_foreground_activation, allow_set_foreground_window};
mod delegation;
// Win11 26100 and 28000 USER32 tail-jump directly to these syscalls.
// #2503 consumes five x64 arguments; Wine's sixth slot is ignored.
// @exports DelegateInput UndelegateInput HandleDelegatedInput
// @exports ShellHandwritingDelegateInput ShellHandwritingUndelegateInput ShellHandwritingHandleDelegatedInput
pub use crate::misc::win32u::{
    NtUserDelegateInput as DelegateInput, NtUserUndelegateInput as UndelegateInput,
    NtUserHandleDelegatedInput as HandleDelegatedInput,
    NtUserShellHandwritingDelegateInput as ShellHandwritingDelegateInput,
    NtUserShellHandwritingUndelegateInput as ShellHandwritingUndelegateInput,
    NtUserShellHandwritingHandleDelegatedInput as ShellHandwritingHandleDelegatedInput,
};
// @exports CliImmSetHotKey
pub use delegation::{CliImmSetHotKey, is_child_window_dpi_message_enabled};
pub use delegation::enable_child_window_dpi_message;
pub(crate) use delegation::{
    enable_window_gdi_scaled_dpi_message, is_non_client_dpi_scaling_enabled,
    is_window_broadcasting_dpi_to_children, is_window_gdi_scaled_dpi_message_enabled,
};
pub(crate) mod inject;
pub(crate) mod ext;
pub(crate) mod generic309;

pub(crate) fn soft_key_blocked() -> bool {
    groups::injection_blocked()
}
mod layout;
pub(crate) use layout::{active as layout_in_use, load_checked, set_thread_layout_handles};
pub(super) mod touch;
pub(crate) use touch::Frame as PointerFrame;
pub(crate) use touch::{current_pointer_frame_times, discard_pointer_frame, inject_gesture_packet, is_touch_or_pen_source};
// @exports RegisterTouchWindow UnregisterTouchWindow IsTouchWindow GetGestureConfig SetGestureConfig
// @exports InitializeTouchInjection InjectTouchInput CreateSyntheticPointerDevice
// @exports DestroySyntheticPointerDevice InjectSyntheticPointerInput
// @exports GetPointerTouchInfo GetPointerTouchInfoHistory GetPointerFrameTouchInfo GetPointerFrameTouchInfoHistory
// @exports GetPointerPenInfo GetPointerPenInfoHistory GetPointerFramePenInfo GetPointerFramePenInfoHistory
// @exports GetTouchInputInfo CloseTouchInputHandle GetGestureInfo CloseGestureInfoHandle
// @exports GetPointerDevices GetPointerDeviceProperties GetRawPointerDeviceData RegisterPointerDeviceNotifications
// @exports EvaluateProximityToRect PackTouchHitTestingProximityEvaluation RegisterTouchHitTestingWindow GetGestureExtraArgs
pub use touch::{
    EvaluateProximityToRect, PackTouchHitTestingProximityEvaluation, RegisterTouchHitTestingWindow, GetGestureExtraArgs,
    GetPointerDeviceProperties, GetPointerDevices, GetRawPointerDeviceData, RegisterPointerDeviceNotifications,
    CloseGestureInfoHandle, CloseTouchInputHandle, CreateSyntheticPointerDevice,
    DestroySyntheticPointerDevice, GetGestureConfig, GetGestureInfo, GetPointerFramePenInfo,
    GetPointerFramePenInfoHistory, GetPointerFrameTouchInfo, GetPointerFrameTouchInfoHistory,
    GetPointerPenInfo, GetPointerPenInfoHistory, GetPointerTouchInfo, GetPointerTouchInfoHistory,
    GetTouchInputInfo, InitializeTouchInjection, InjectSyntheticPointerInput, InjectTouchInput,
    IsTouchWindow, RegisterTouchWindow, SetGestureConfig, UnregisterTouchWindow,
};
mod pointer;
// @exports GetMouseMovePointsEx GetPointerDeviceRects GetPointerType
// @exports EnableMouseInPointer IsMouseInPointerEnabled GetPointerInfo GetPointerInfoHistory
// @exports GetPointerFrameInfo GetPointerFrameInfoHistory
pub use pointer::{
    EnableMouseInPointer, GetMouseMovePointsEx, GetPointerDeviceRects, GetPointerFrameInfo,
    GetPointerFrameInfoHistory, GetPointerInfo, GetPointerInfoHistory, GetPointerType,
    IsMouseInPointerEnabled,
};
pub(crate) use pointer::{
    auto_promote_mouse_in_pointer, enable_mouse_in_pointer_for_thread,
    enable_mouse_in_pointer_for_window, pointer_info_list, promote_mouse_in_pointer,
    record_mouse_move,
};

use super::keymap::{self, *};
use super::message::{self, InputMsg};
use super::window;
use super::*;
use crate::types::*;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// Process mousewheel routing mode (0 = FOCUS, 1 = HYBRID, 2 = MOUSE_POS).
static WHEEL_ROUTING_MODE: AtomicU32 = AtomicU32::new(0);

pub(super) fn wheel_routing_mode() -> u32 {
    WHEEL_ROUTING_MODE.load(Ordering::Acquire)
}

pub(crate) fn set_wheel_routing_mode(mode: u32) -> BOOL {
    if mode > 2 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    WHEEL_ROUTING_MODE.store(mode, Ordering::Release);
    TRUE
}

/// Last hardware input tick timestamp (bit 32 set once recorded so tick `0` is distinguishable).
static LAST_INPUT_TICK: AtomicU64 = AtomicU64::new(0);
static INITIAL_INPUT_TICK: OnceLock<u32> = OnceLock::new();

#[inline]
fn record_last_input(time: u32) {
    LAST_INPUT_TICK.store((time as u64) | (1u64 << 32), Ordering::Release);
}

// ---------------------------------------------------------------------------
// Activation / focus / capture (process-wide; Windows tracks these per
// input context, which for a single-window game is the same thing)
// ---------------------------------------------------------------------------

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static FOCUS: AtomicUsize = AtomicUsize::new(0);
/// `(capture_hwnd, capture_top_level_hwnd)` leaf-locked so the AppKit main thread
/// can resolve a child capture window's owning `NSWindow` viewport without taking
/// `user32::window` locks.
static CAPTURE_STATE: Mutex<(usize, usize)> = Mutex::new((0, 0));
static APP_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Last `(target_hwnd, target_top_level_hwnd)` that received a legacy button-down
/// for each mouse button (Left, Right, Middle, X1, X2), ensuring paired
/// `WM_*BUTTONUP` delivery (and viewport mapping for child targets) even when
/// the pointer leaves the viewport or window without `SetCapture`.
static PRESSED_TARGETS: Mutex<[(usize, usize); 5]> = Mutex::new([(0, 0); 5]);
/// Tracks active raw-input-only (`RIDEV_NOLEGACY`) mouse button presses so
/// releases outside the viewport or in black bars still deliver the raw
/// button-up packet and clear async button state without synthesizing legacy
/// `WM_*BUTTONUP`.
static RAW_BUTTON_PRESSED: [AtomicBool; 5] = [const { AtomicBool::new(false) }; 5];

fn button_index(b: MouseButton) -> usize {
    match b {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
        MouseButton::X1 => 3,
        MouseButton::X2 => 4,
    }
}

fn set_capture_state(hwnd: usize, top: usize) -> usize {
    let mut g = CAPTURE_STATE.lock().unwrap();
    let old = g.0;
    *g = (hwnd, top);
    old
}

pub(crate) fn clear_capture_if(pred: impl FnOnce(usize, usize) -> bool) -> usize {
    let mut g = CAPTURE_STATE.lock().unwrap();
    if g.0 != 0 && pred(g.0, g.1) {
        let old = g.0;
        *g = (0, 0);
        old
    } else {
        0
    }
}

pub fn capture_window() -> usize {
    CAPTURE_STATE.lock().unwrap().0
}

pub fn capture_window_and_top() -> (usize, usize) {
    *CAPTURE_STATE.lock().unwrap()
}

pub fn button_has_active_press(b: MouseButton) -> bool {
    let i = button_index(b);
    PRESSED_TARGETS.lock().unwrap()[i].0 != 0 || RAW_BUTTON_PRESSED[i].load(Ordering::Acquire)
}

pub fn button_press_target_and_top(b: MouseButton) -> (usize, usize) {
    PRESSED_TARGETS.lock().unwrap()[button_index(b)]
}

pub fn any_button_pressed() -> bool {
    PRESSED_TARGETS.lock().unwrap().iter().any(|(t, _)| *t != 0)
        || RAW_BUTTON_PRESSED.iter().any(|p| p.load(Ordering::Acquire))
}

pub fn any_legacy_button_pressed() -> bool {
    PRESSED_TARGETS.lock().unwrap().iter().any(|(t, _)| *t != 0)
}

pub fn any_legacy_button_pressed_on(hwnd: usize) -> bool {
    hwnd != 0
        && PRESSED_TARGETS
            .lock()
            .unwrap()
            .iter()
            .any(|(t, top)| *t == hwnd || *top == hwnd)
}

fn clear_pressed_targets_for(hwnd: usize) {
    let mut targets = PRESSED_TARGETS.lock().unwrap();
    for slot in targets.iter_mut() {
        if hwnd == 0 || slot.0 == hwnd || slot.1 == hwnd {
            *slot = (0, 0);
        }
    }
    drop(targets);
    if hwnd == 0 {
        for p in &RAW_BUTTON_PRESSED {
            p.store(false, Ordering::Release);
        }
    }
}

const WA_INACTIVE: usize = 0;
const WA_ACTIVE: usize = 1;

pub fn active_window() -> usize {
    ACTIVE.load(Ordering::Acquire)
}

pub fn focus_window() -> usize {
    FOCUS.load(Ordering::Acquire)
}

pub fn app_active() -> bool {
    APP_ACTIVE.load(Ordering::Acquire)
}

// WM_ACTIVATE is synchronous only for windows sharing an input queue.
// A previous foreground thread can be waiting for the new owner to finish.
fn notify_previous(hwnd: usize, msg: u32, wp: WPARAM, lp: LPARAM) {
    let Some(w) = window::get(hwnd) else { return };
    if groups::same(crate::teb::thread_id(), w.tid) {
        message::send_message(hwnd, msg, wp, lp);
    } else {
        message::send_notify(hwnd, msg, wp, lp);
    }
}

/// Make `hwnd` the active window (runs on its owner thread). Sends
/// WM_NCACTIVATE/WM_ACTIVATE to the old window, WM_ACTIVATEAPP when the app
/// becomes active, WM_NCACTIVATE/WM_ACTIVATE (-> DefWindowProc focus) to
/// the new one. `from_native`: AppKit already made the window key.
pub fn set_active_window(hwnd: usize, from_native: bool) {
    // AppKit activation can arrive after destruction or be superseded
    // from a synchronous WM_ACTIVATE callback.
    let Some(target) = window::get(hwnd) else { return };
    let Some(old) = window::with_live_window(hwnd, |w| {
        if !std::ptr::eq(w, &*target) || w.data().destroying {
            return None;
        }
        Some(ACTIVE.swap(hwnd, Ordering::AcqRel))
    }).flatten() else { return };
    let still_active = || active_window() == hwnd
        && window::get(hwnd).is_some_and(|w| std::sync::Arc::ptr_eq(&w, &target) && !w.data().destroying);
    if from_native {
        foreground::user_action();
    }
    if old == hwnd {
        if from_native && !APP_ACTIVE.swap(true, Ordering::AcqRel) {
            message::send_message(hwnd, wm::ACTIVATEAPP, 1, 0);
            if !still_active() { return; }
            super::misc::dispatch_win_event(0x0003 /* EVENT_SYSTEM_FOREGROUND */, hwnd, 0, 0);
            super::cursor::update_state();
        }
        return;
    }
    groups::select(hwnd, old, false);
    window::remember_active_popup(hwnd);
    log::debug!("activate {hwnd:#x} (old {old:#x}, native={from_native})");
    if old != 0 {
        notify_previous(old, wm::NCACTIVATE, 0, 0);
        if !still_active() { return; }
        notify_previous(old, wm::ACTIVATE, WA_INACTIVE, hwnd as LPARAM);
        if !still_active() { return; }
    }
    if !APP_ACTIVE.swap(true, Ordering::AcqRel) {
        message::send_message(hwnd, wm::ACTIVATEAPP, 1, 0);
        if !still_active() { return; }
    }
    message::send_message(hwnd, wm::NCACTIVATE, 1, 0);
    if !still_active() { return; }
    message::send_message(hwnd, wm::ACTIVATE, WA_ACTIVE, old as LPARAM);
    if !still_active() { return; }
    window::notify_shell_activation(hwnd);
    if !still_active() { return; }
    super::misc::dispatch_win_event(0x0003 /* EVENT_SYSTEM_FOREGROUND */, hwnd, 0, 0);
    if !still_active() { return; }
    if FOCUS.load(Ordering::Acquire) == 0 || !belongs_to(FOCUS.load(Ordering::Acquire), hwnd) {
        set_focus(hwnd);
    }
    if !from_native && still_active() {
        if let Some(w) = window::get(hwnd) {
            if w.data().native {
                crate::macos::window_activate(hwnd);
            }
        }
    }
    super::cursor::update_state();
}

fn belongs_to(h: usize, top: usize) -> bool {
    h == top || window::is_child_of(h, top)
}

/// AppKit says `hwnd` stopped being key (another app or window took over).
pub fn native_deactivated(hwnd: usize) {
    if ACTIVE.load(Ordering::Acquire) != hwnd {
        return;
    }
    foreground::user_action();
    ACTIVE.store(0, Ordering::Release);
    groups::select(0, hwnd, false);
    log::debug!("deactivate {hwnd:#x}");
    let old_cap = set_capture_state(0, 0);
    if old_cap != 0 && window::exists(old_cap) {
        message::send_message(old_cap, wm::CAPTURECHANGED, 0, 0);
    }
    clear_pressed_targets_for(0);
    *VIRT_ACC.lock().unwrap() = (0.0, 0.0);
    message::send_message(hwnd, wm::NCACTIVATE, 0, 0);
    message::send_message(hwnd, wm::ACTIVATE, WA_INACTIVE, 0);
    if APP_ACTIVE.swap(false, Ordering::AcqRel) {
        message::send_message(hwnd, wm::ACTIVATEAPP, 0, 0);
    }
    set_focus(0);
    release_all_keys();
    super::cursor::update_state();
}

fn sync_native_focus(old: usize, old_is_native: bool, old_root: usize, new: usize) {
    let new_is_native = new != 0 && window::get(new).is_some_and(|w| w.data().native_control);
    let new_root = if new != 0 { top_level_of(new) } else { 0 };
    if new_is_native {
        if old_is_native && old_root != 0 && old_root != new_root {
            crate::macos::control_unfocus(old);
        }
        crate::macos::control_focus(new);
        return;
    }
    if old_is_native {
        crate::macos::control_unfocus(old);
    }
    if new_root != 0 && window::get(new_root).is_some_and(|w| w.data().native) {
        crate::macos::window_clear_control_focus(new_root);
    } else if !old_is_native && old_root != 0 && window::get(old_root).is_some_and(|w| w.data().native) {
        crate::macos::window_clear_control_focus(old_root);
    }
}

/// Change the keyboard focus; returns the previous focus window.
pub fn set_focus(hwnd: usize) -> usize {
    let old = FOCUS.swap(hwnd, Ordering::AcqRel);
    groups::select(hwnd, old, true);
    if old == hwnd {
        return old;
    }
    let old_is_native = old != 0 && window::get(old).is_some_and(|w| w.data().native_control);
    let old_root = if old != 0 { top_level_of(old) } else { 0 };
    if old != 0 {
        notify_previous(old, wm::KILLFOCUS, hwnd, 0);
    }
    if FOCUS.load(Ordering::Acquire) == hwnd {
        sync_native_focus(old, old_is_native, old_root, hwnd);
        if hwnd != 0 {
            message::send_message(hwnd, wm::SETFOCUS, old, 0);
            if focus_window() != hwnd || !window::exists(hwnd) { return old; }
            super::misc::dispatch_win_event(0x8005 /* EVENT_OBJECT_FOCUS */, hwnd, 0, 0);
        }
        unsafe { crate::misc::win32u::tsf295::on_focus_changed(old, hwnd) };
    }
    old
}

/// Non-blocking activation/focus helper for `AW2_AUTO_PLAY` (safe to call from
/// the render/present thread without blocking on the window owner thread).
pub fn force_focus_for_autoplay(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let was_app = APP_ACTIVE.swap(true, Ordering::AcqRel);
    let old_act = ACTIVE.swap(hwnd, Ordering::AcqRel);
    let old_foc = FOCUS.swap(hwnd, Ordering::AcqRel);
    groups::select(hwnd, old_act, false);
    groups::select(hwnd, old_foc, true);
    if !was_app {
        post_input_to(hwnd, wm::ACTIVATEAPP, 1, 0, Vec::new());
    }
    if old_act != hwnd {
        post_input_to(hwnd, wm::NCACTIVATE, 1, 0, Vec::new());
        post_input_to(hwnd, wm::ACTIVATE, WA_ACTIVE, 0, Vec::new());
    }
    if old_foc != hwnd {
        post_input_to(hwnd, wm::SETFOCUS, 0, 0, Vec::new());
    }
}

/// A window is being destroyed.
pub fn window_going_away(hwnd: usize) {
    groups::forget(hwnd);
    clear_pressed_targets_for(hwnd);
    let (cap, cap_top) = capture_window_and_top();
    if cap != 0 && (cap == hwnd || cap_top == hwnd || window::is_child_of(cap, hwnd)) {
        clear_capture_if(|c, _| c == cap);
    }
    let cur_focus = FOCUS.load(Ordering::Acquire);
    if cur_focus != 0 && (cur_focus == hwnd || window::is_child_of(cur_focus, hwnd)) {
        FOCUS.store(0, Ordering::Release);
        groups::forget(cur_focus);
        if window::get(cur_focus).is_some_and(|w| w.data().native_control) {
            crate::macos::control_unfocus(cur_focus);
        }
    }
    if ACTIVE.compare_exchange(hwnd, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        replace_hidden_foreground(hwnd);
        super::cursor::update_state();
    }
}

/// Clear Win32 focus (delivering `WM_KILLFOCUS` and resigning any native AppKit
/// editor) when the currently focused window is `hwnd` or one of its descendants.
pub fn clear_focus_if_in_subtree(hwnd: usize) {
    let cur = FOCUS.load(Ordering::Acquire);
    if cur != 0 && (cur == hwnd || window::is_child_of(cur, hwnd)) {
        on_owner(cur, move || {
            let cur_now = FOCUS.load(Ordering::Acquire);
            if cur_now == cur && (cur_now == hwnd || window::is_child_of(cur_now, hwnd)) {
                set_focus(0);
            }
        });
    }
}

/// A window was hidden or minimized: it loses activation.
pub fn window_hidden(hwnd: usize) {
    groups::forget(hwnd);
    clear_pressed_targets_for(hwnd);
    let (cap, cap_top) = capture_window_and_top();
    if cap != 0 && (cap == hwnd || cap_top == hwnd || window::is_child_of(cap, hwnd)) {
        clear_capture_if(|c, _| c == cap);
        if window::exists(cap) {
            message::send_message(cap, wm::CAPTURECHANGED, 0, 0);
        }
    }
    if ACTIVE.compare_exchange(hwnd, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        message::send_message(hwnd, wm::NCACTIVATE, 0, 0);
        message::send_message(hwnd, wm::ACTIVATE, WA_INACTIVE, 0);
        if active_window() == 0 {
            set_focus(0);
            replace_hidden_foreground(hwnd);
        }
        super::cursor::update_state();
    }
}

/// Forget a freed window everywhere.
pub fn forget_window(hwnd: usize) {
    groups::forget(hwnd);
    if let Some(td) = TOOLTIP_DISMISS.get() {
        td.lock().unwrap_or_else(|e| e.into_inner()).windows.remove(&hwnd);
    }
    clear_pressed_targets_for(hwnd);
    for a in [&ACTIVE, &FOCUS] {
        let _ = a.compare_exchange(hwnd, 0, Ordering::AcqRel, Ordering::Acquire);
    }
    clear_capture_if(|c, top| c == hwnd || top == hwnd);
    RAW_REGS.lock().unwrap().retain(|r| r.target != hwnd);
}

#[derive(Default)]
struct TooltipDismiss {
    windows: std::collections::HashSet<usize>,
    ctrl_solo: bool,
}

static TOOLTIP_DISMISS: OnceLock<Mutex<TooltipDismiss>> = OnceLock::new();

fn tooltip_dismiss_state() -> std::sync::MutexGuard<'static, TooltipDismiss> {
    TOOLTIP_DISMISS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Registers or unregisters `hwnd` for `WM_TOOLTIPDISMISS` (`0x0345`) on
/// solitary Ctrl release or Ctrl+Shift+F10, auto-unregistering upon delivery.
pub(crate) unsafe fn register_tooltip_dismiss(hwnd: HWND, td_flags: u32) -> BOOL {
    const TDF_REGISTER: u32 = 1;
    const TDF_UNREGISTER: u32 = 2;
    let h = hwnd as usize;
    if !window::exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if !matches!(td_flags, TDF_REGISTER | TDF_UNREGISTER) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = tooltip_dismiss_state();
    st.windows.retain(|&id| window::exists(id));
    if td_flags == TDF_REGISTER {
        st.windows.insert(h);
    } else {
        st.windows.remove(&h);
    }
    TRUE
}

pub(super) fn on_key_tooltip_dismiss(vk: u8, down: bool) {
    let targets = {
        let mut st = tooltip_dismiss_state();
        let is_ctrl = matches!(vk, VK_CONTROL | VK_LCONTROL | VK_RCONTROL);
        let fire = if is_ctrl {
            if down {
                st.ctrl_solo = true;
                false
            } else {
                std::mem::take(&mut st.ctrl_solo)
            }
        } else if down {
            st.ctrl_solo = false;
            vk == VK_F10 && async_down(VK_CONTROL) && async_down(VK_SHIFT)
        } else {
            false
        };
        if fire && !st.windows.is_empty() {
            st.windows.drain().collect::<Vec<_>>()
        } else {
            return;
        }
    };
    let time = tick_ms();
    let pt = cursor_screen();
    for hwnd in targets {
        let Some(w) = window::get(hwnd) else { continue };
        if let Some(q) = message::queue_of(w.tid) {
            q.post(MSG {
                hwnd,
                message: wm::TOOLTIPDISMISS,
                wparam: 0,
                lparam: 0,
                time,
                pt,
                l_private: 0,
            });
        }
    }
}

/// Clear just the calling input group. A different group may currently
/// own the global selection, which must then be left alone.
pub(crate) fn zap_active_and_focus() {
    let tid = crate::teb::thread_id();
    for (focus, global) in [(true, &FOCUS), (false, &ACTIVE)] {
        let previous = groups::selection(tid, focus);
        if previous != 0 {
            groups::select(0, previous, focus);
            let _ = global.compare_exchange(previous, 0, Ordering::AcqRel, Ordering::Acquire);
        }
    }
}

pub unsafe extern "win64" fn GetActiveWindow() -> HWND {
    groups::selection(crate::teb::thread_id(), false) as HWND
}

pub unsafe extern "win64" fn GetForegroundWindow() -> HWND {
    if APP_ACTIVE.load(Ordering::Acquire) {
        ACTIVE.load(Ordering::Acquire) as HWND
    } else {
        // Another application is in front.
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn GetFocus() -> HWND {
    groups::selection(crate::teb::thread_id(), true) as HWND
}

fn top_level_of(hwnd: usize) -> usize {
    let mut cur = hwnd;
    for _ in 0..64 {
        let Some(w) = window::get(cur) else { return 0 };
        let d = w.data();
        if d.style & ws::CHILD == 0 {
            return cur;
        }
        cur = d.parent;
    }
    0
}

/// Run `f` on the owner thread of `hwnd` (directly if that is us).
fn on_owner(hwnd: usize, f: impl FnOnce() + Send + 'static) -> bool {
    let Some(w) = window::get(hwnd) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return false;
    };
    if w.tid == crate::teb::thread_id() {
        f();
        return true;
    }
    match message::queue_of(w.tid) {
        Some(q) => {
            q.call(f);
            true
        }
        None => false,
    }
}

// ComputeWindowToActivate (19041: 0x502b0, 22000: 0xe1d30). For a guest
// shell, prefer the outgoing window's owner, then the registered fallback,
// then the next eligible window in Z order. Minimize has its own path.
fn replace_hidden_foreground(hwnd: usize) {
    use crate::misc::win32u;
    if active_window() != 0 || !app_active() || !win32u::has_iam_owner() {
        return;
    }
    let Some(w) = window::get(hwnd) else { return };
    let owner = {
        let d = w.data();
        if (d.visible && !d.destroying) || d.style & ws::CHILD != 0 || matches!(d.window_band, 2 | 16) {
            return;
        }
        d.owner
    };
    for candidate in [owner, win32u::fallback_foreground()] {
        if candidate != 0 && candidate != hwnd && can_activate_replacement(candidate, true) {
            activate_replacement(candidate, true);
            return;
        }
    }
    win32u::activate_on_minimize(hwnd);
}

fn can_activate_replacement(hwnd: usize, fallback: bool) -> bool {
    let Some(w) = window::get(hwnd) else { return false };
    {
        let d = w.data();
        if d.destroying || d.message_only || !d.visible || !d.enabled
            || (!fallback && d.minimized) || d.style & (ws::CHILD | ws::DISABLED) != 0
            || d.exstyle & ws::EX_NOACTIVATE != 0
        {
            return false;
        }
    }
    crate::misc::dwmapi::cloaked(&w) == 0
        && (fallback || !crate::misc::win32u::skip_window_on_monitor(hwnd))
}

// Automatic activation runs on the chosen window's thread. Another window
// may already have taken focus during WA_INACTIVE or before queue delivery.
pub(crate) fn activate_replacement(hwnd: usize, fallback: bool) {
    on_owner(hwnd, move || {
        if can_activate_replacement(hwnd, fallback) && active_window() == 0 && app_active() {
            set_active_window(hwnd, false);
        }
    });
}

pub unsafe extern "win64" fn SetActiveWindow(hwnd: HWND) -> HWND {
    let old = ACTIVE.load(Ordering::Acquire);
    let h = hwnd as usize;
    if h == 0 {
        return old as HWND;
    }
    if on_owner(h, move || set_active_window(h, false)) {
        old as HWND
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn SetForegroundWindow(hwnd: HWND) -> BOOL {
    let h = top_level_of(hwnd as usize);
    if h == 0 {
        return FALSE;
    }
    if !foreground::permits(h) {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    on_owner(h, move || set_active_window(h, false)) as BOOL
}

pub unsafe extern "win64" fn SetFocus(hwnd: HWND) -> HWND {
    let h = hwnd as usize;
    let old = FOCUS.load(Ordering::Acquire);
    if h == 0 {
        set_focus(0);
        return old as HWND;
    }
    if !window::exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return std::ptr::null_mut();
    }
    let top = top_level_of(h);
    on_owner(h, move || {
        if ACTIVE.load(Ordering::Acquire) != top {
            set_active_window(top, false);
        }
        set_focus(h);
    });
    old as HWND
}

pub unsafe extern "win64" fn GetCapture() -> HWND {
    let h = capture_window();
    let tid = crate::teb::thread_id();
    if window::get(h).is_some_and(|w| groups::same(tid, w.tid)) {
        h as HWND
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn SetCapture(hwnd: HWND) -> HWND {
    let h = hwnd as usize;
    let top = if h != 0 {
        let Some(w) = window::get(h) else {
            set_error(e::INVALID_WINDOW_HANDLE);
            return std::ptr::null_mut();
        };
        if w.tid != crate::teb::thread_id() {
            set_error(e::INVALID_WINDOW_HANDLE);
            return std::ptr::null_mut();
        }
        top_level_of(h)
    } else {
        0
    };
    let old = set_capture_state(h, top);
    if old != 0 && old != h && window::exists(old) {
        message::send_message(old, wm::CAPTURECHANGED, 0, h as LPARAM);
    }
    old as HWND
}

pub unsafe extern "win64" fn ReleaseCapture() -> BOOL {
    let old = set_capture_state(0, 0);
    if old != 0 && window::exists(old) {
        message::send_message(old, wm::CAPTURECHANGED, 0, 0);
    }
    TRUE
}

// Based on Wine 12.0-rc2 dlls/win32u/window.c and the client coordinate
// boundary tests in dlls/user32/tests/win.c. Copyright 1993, 1994, 2002
// Alexandre Julliard, 2002 Bill Medland, 2003 Dmitry Timoshkov.
// LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//
// On Win64 the by-value POINT occupies a single argument slot. Use the
// signed client coordinates from the mouse packet, including posted moves,
// and the half-open rectangle observed by test_DragDetect on Windows.
pub unsafe extern "win64" fn DragDetect(hwnd: HWND, packed: u64) -> BOOL {
    if GetKeyState(VK_LBUTTON as i32) >= 0 {
        return FALSE;
    }
    let target = hwnd as usize;
    if window::get(target).is_none_or(|w| w.tid != crate::teb::thread_id()) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let x = packed as i32 as i64;
    let y = (packed >> 32) as i32 as i64;
    let width = super::misc::GetSystemMetrics(68) as i64; // SM_CXDRAG
    let height = super::misc::GetSystemMetrics(69) as i64; // SM_CYDRAG
    SetCapture(hwnd);
    let mut m = MSG::default();
    let result = loop {
        // Mouse capture can change during any synchronous dispatch, including
        // PeekMessage. Never release the replacement owner's capture.
        if capture_window() != target || !window::exists(target) {
            break FALSE;
        }
        if async_down(VK_ESCAPE) {
            break FALSE;
        }
        let thread = std::ptr::null_mut();
        // Leave unrelated keys and WM_QUIT in the queue for the caller.
        if message::PeekMessageW(&mut m, thread, wm::KEYDOWN, wm::SYSKEYDOWN, 0) != FALSE
            && (m.message == wm::QUIT
                || (matches!(m.message, wm::KEYDOWN | wm::SYSKEYDOWN) && m.wparam == VK_ESCAPE as usize))
        {
            break FALSE;
        }
        if capture_window() != target {
            break FALSE;
        }
        if message::PeekMessageW(&mut m, thread, wm::MOUSEFIRST, wm::MOUSELAST, message::PM_REMOVE) == FALSE {
            if capture_window() != target {
                break FALSE;
            }
            // A bounded wait also notices a capture change from a different
            // input queue and keys arriving between our two filtered peeks.
            let mask = message::QS_MOUSE | message::QS_KEY | message::QS_POSTMESSAGE;
            if message::MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 50, mask, 0) == WAIT_FAILED {
                break FALSE;
            }
            continue;
        }
        if m.message == wm::QUIT {
            message::PostQuitMessage(m.wparam as i32);
            break FALSE;
        }
        if capture_window() != target || m.message == wm::LBUTTONUP {
            break FALSE;
        }
        if m.message == wm::MOUSEMOVE {
            let dx = m.lparam as i16 as i64 - x;
            let dy = (m.lparam >> 16) as i16 as i64 - y;
            if !(-width..width).contains(&dx) || !(-height..height).contains(&dy) {
                break TRUE;
            }
        }
    };
    if clear_capture_if(|current, _| current == target) != 0 && window::exists(target) {
        message::send_message(target, wm::CAPTURECHANGED, 0, 0);
    }
    result
}

#[repr(C)]
pub struct GUITHREADINFO {
    pub cb_size: u32,
    pub flags: u32,
    pub active: usize,
    pub focus: usize,
    pub capture: usize,
    pub menu_owner: usize,
    pub move_size: usize,
    pub caret: usize,
    pub rc_caret: RECT,
}
const _: () = assert!(std::mem::size_of::<GUITHREADINFO>() == 72);

pub unsafe extern "win64" fn GetGUIThreadInfo(tid: u32, gti: *mut GUITHREADINFO) -> BOOL {
    if !gti.is_null() && !super::guest::valid(gti as usize, 4, false) {
        set_error(crate::types::err::ERROR_NOACCESS);
        return FALSE;
    }
    if gti.is_null() || gti.cast::<u32>().read_unaligned() as usize != std::mem::size_of::<GUITHREADINFO>() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !super::guest::valid(gti as usize, std::mem::size_of::<GUITHREADINFO>(), true) {
        set_error(crate::types::err::ERROR_NOACCESS);
        return FALSE;
    }
    let owned = |h: usize| -> usize {
        if h == 0 {
            return 0;
        }
        match window::get(h) {
            Some(w) if tid == 0 || groups::same(tid, w.tid) => h,
            _ => 0,
        }
    };
    let active = if tid == 0 { owned(active_window()) } else { groups::selection(tid, false) };
    let owner_tid = if tid == 0 {
        window::get(active).map_or_else(crate::teb::thread_id, |w| w.tid)
    } else {
        tid
    };
    let (caret, rc_caret, showing) = super::controls::caret_info(owner_tid)
        .or_else(|| crate::misc::win32u::con294::console_caret_for_gui_thread(tid == 0 && active == 0))
        .unwrap_or_default();
    let move_size = window::move_size_window(owner_tid);
    gti.write_unaligned(GUITHREADINFO {
        cb_size: std::mem::size_of::<GUITHREADINFO>() as u32,
        flags: showing as u32 | (((move_size != 0) as u32) << 1), // GUI_CARETBLINKING | GUI_INMOVESIZE
        active,
        focus: if tid == 0 { owned(focus_window()) } else { groups::selection(tid, true) },
        capture: owned(capture_window()),
        menu_owner: 0,
        move_size,
        caret,
        rc_caret,
    });
    TRUE
}

// ---------------------------------------------------------------------------
// Keyboard state
// ---------------------------------------------------------------------------

/// Live ("async") key state: 0x80 = down, 0x01 = toggled.
static ASYNC: [AtomicU8; 256] = [const { AtomicU8::new(0) }; 256];
/// Set when the async state changed since GetAsyncKeyState last looked (bit 0).
static PRESSED_SINCE: [AtomicU8; 256] = [const { AtomicU8::new(0) }; 256];

/// Non-consuming read of the live async key-down state (does not clear `PRESSED_SINCE`).
pub(crate) fn async_down(vk: u8) -> bool {
    ASYNC[vk as usize].load(Ordering::Relaxed) & 0x80 != 0
}

fn set_async(vk: u8, down: bool) {
    let a = &ASYNC[vk as usize];
    if down {
        let prev = a.fetch_or(0x80, Ordering::Relaxed);
        if prev & 0x80 == 0 {
            a.fetch_xor(0x01, Ordering::Relaxed);
            PRESSED_SINCE[vk as usize].store(1, Ordering::Relaxed);
        }
    } else {
        a.fetch_and(!0x80, Ordering::Relaxed);
    }
}

fn set_async_key(k: &keymap::Key, down: bool) {
    if down && k.vk == VK_MENU {
        foreground::user_action();
    }
    set_async(k.vk_lr, down);
    if k.vk != k.vk_lr {
        // Generic modifier = either side down.
        let (l, r) = match k.vk {
            VK_SHIFT => (VK_LSHIFT, VK_RSHIFT),
            VK_CONTROL => (VK_LCONTROL, VK_RCONTROL),
            _ => (VK_LMENU, VK_RMENU),
        };
        set_async(k.vk, async_down(l) || async_down(r));
    }
}

pub fn shift_down() -> bool {
    async_down(VK_SHIFT)
}

pub fn caps_on() -> bool {
    ASYNC[VK_CAPITAL as usize].load(Ordering::Relaxed) & 1 != 0
}

pub(crate) fn release_all_keys() {
    clear_pressed_targets_for(0);
    let mut cleared_mouse = false;
    let mut cleared_key = false;
    for (i, a) in ASYNC.iter().enumerate() {
        if i != VK_CAPITAL as usize && i != VK_NUMLOCK as usize {
            let prev = a.fetch_and(!0x80, Ordering::Relaxed);
            if prev & 0x80 != 0 {
                if matches!(i as u8, VK_LBUTTON | VK_RBUTTON | VK_MBUTTON | VK_XBUTTON1 | VK_XBUTTON2) {
                    cleared_mouse = true;
                } else {
                    cleared_key = true;
                }
            }
        }
    }
    groups::release_keys();
    if cleared_key {
        crate::misc::gameinput::on_keyboard_changed();
    }
    if cleared_mouse {
        crate::misc::gameinput::on_mouse_changed();
    }
}

/// Called on the Win32 thread when it removes an input message.
pub fn on_input_retrieved(m: &MSG) {
    match m.message {
        wm::KEYDOWN | wm::SYSKEYDOWN | wm::KEYUP | wm::SYSKEYUP => {
            let down = matches!(m.message, wm::KEYDOWN | wm::SYSKEYDOWN);
            let scan = ((m.lparam >> 16) & 0xFF) as u32;
            let ext = (m.lparam >> 24) & 1 != 0;
            let vk = m.wparam as u8;
            let lr = keymap::map_virtual_key(if ext { 0xE000 | scan } else { scan }, MAPVK_VSC_TO_VK_EX) as u8;
            groups::keys(crate::teb::thread_id(), |s| {
                for v in [vk, lr] {
                    if v == 0 {
                        continue;
                    }
                    let e = &mut s[v as usize];
                    if down {
                        if *e & 0x80 == 0 {
                            *e ^= 1;
                        }
                        *e |= 0x80;
                    } else {
                        *e &= !0x80;
                    }
                }
            });
        }
        m2 if (wm::MOUSEFIRST..=wm::MOUSELAST).contains(&m2) => {
            groups::keys(crate::teb::thread_id(), |s| {
                for (vk, bit) in [(VK_LBUTTON, 1usize), (VK_RBUTTON, 2), (VK_MBUTTON, 0x10), (VK_XBUTTON1, 0x20), (VK_XBUTTON2, 0x40)] {
                    if m.wparam & bit != 0 {
                        s[vk as usize] |= 0x80;
                    } else {
                        s[vk as usize] &= !0x80;
                    }
                }
            });
            pointer::promote(m);
            if capture_window() == 0 && m.hwnd != 0 && m2 != wm::MOUSEWHEEL && m2 != wm::MOUSEHWHEEL {
                message::send_message(m.hwnd, wm::SETCURSOR, m.hwnd, make_long(super::defproc::HTCLIENT as i32, m2 as i32));
            }
        }
        _ => {}
    }
}

pub unsafe extern "win64" fn GetKeyState(vk: i32) -> i16 {
    let v = groups::keys(message::current_queue().tid, |s| s[(vk & 0xFF) as usize]);
    (if v & 0x80 != 0 { 0x8000u16 as i16 } else { 0 }) | (v & 1) as i16
}

unsafe fn valid_keyboard_state(ptr: usize, write: bool) -> bool {
    if ptr == 0 {
        set_error(e::INVALID_PARAMETER);
        return false;
    }
    if !super::guest::valid(ptr, 256, write) {
        set_error(crate::types::err::ERROR_NOACCESS);
        return false;
    }
    true
}

pub unsafe extern "win64" fn GetKeyboardState(out: *mut u8) -> BOOL {
    if !valid_keyboard_state(out as usize, true) {
        return FALSE;
    }
    let state = groups::keys(message::current_queue().tid, |s| *s);
    out.cast::<[u8; 256]>().write_unaligned(state);
    TRUE
}

/// NtUserCallOneParam_GetAsyncKeyboardState reads the desktop's live table.
/// Reading this snapshot must not consume any GetAsyncKeyState press latches.
pub(crate) unsafe fn get_async_keyboard_state(out: *mut u8) -> BOOL {
    if !valid_keyboard_state(out as usize, true) {
        return FALSE;
    }
    let state = std::array::from_fn(|i| ASYNC[i].load(Ordering::Relaxed));
    out.cast::<[u8; 256]>().write_unaligned(state);
    TRUE
}

/// Set the synchronous key table only. This must not synthesize key
/// presses or change the live GetAsyncKeyState table.
pub unsafe extern "win64" fn SetKeyboardState(state: *const u8) -> BOOL {
    if !valid_keyboard_state(state as usize, false) {
        return FALSE;
    }
    let next = state.cast::<[u8; 256]>().read_unaligned();
    groups::keys(message::current_queue().tid, |s| *s = next);
    TRUE
}

pub unsafe extern "win64" fn GetAsyncKeyState(vk: i32) -> i16 {
    let i = (vk & 0xFF) as usize;
    let down = ASYNC[i].load(Ordering::Relaxed) & 0x80 != 0;
    let pressed = PRESSED_SINCE[i].swap(0, Ordering::Relaxed) != 0;
    (if down { 0x8000u16 as i16 } else { 0 }) | pressed as i16
}

pub unsafe extern "win64" fn MapVirtualKeyA(code: u32, ty: u32) -> u32 {
    keymap::map_virtual_key_ansi(code, ty)
}

pub unsafe extern "win64" fn MapVirtualKeyExA(code: u32, ty: u32, _hkl: usize) -> u32 {
    keymap::map_virtual_key_ansi(code, ty)
}

pub unsafe extern "win64" fn MapVirtualKeyW(code: u32, ty: u32) -> u32 {
    keymap::map_virtual_key(code, ty)
}

pub unsafe extern "win64" fn MapVirtualKeyExW(code: u32, ty: u32, _hkl: usize) -> u32 {
    keymap::map_virtual_key(code, ty)
}

/// Persistent dead-key state across `ToUnicode` / `ToUnicodeEx` calls (cleared
/// on composition or reset; preserved when `wFlags & 0x4` is set).
static TO_UNICODE_DEAD_KEY: Mutex<u32> = Mutex::new(0);

unsafe fn write_utf16_result(chars: &[u16], buf: *mut u16, cap: i32) -> i32 {
    if cap < 1 || buf.is_null() || chars.is_empty() {
        return 0;
    }
    let n = chars.len().min(cap as usize);
    for (i, &u) in chars[..n].iter().enumerate() {
        buf.add(i).write_unaligned(u);
    }
    if n < cap as usize {
        buf.add(n).write_unaligned(0);
    }
    n as i32
}

fn normalize_macos_chars(vk: u32, chars: Vec<u16>) -> Vec<u16> {
    chars
        .into_iter()
        .filter_map(|c| match c {
            0xF700..=0xF8FF => None, // Apple function-key private use
            0x03 => Some(0x0D),      // keypad Enter -> CR
            0x19 => Some(0x09),      // Shift+Tab -> Tab
            0x7F if vk == VK_BACK as u32 => Some(0x08),
            c => Some(c),
        })
        .collect()
}

thread_local! {
    static FORCE_NUMPAD_TRANSLATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn force_enable_numpad_translation(force: BOOL) -> usize {
    FORCE_NUMPAD_TRANSLATION.with(|c| c.replace(force != FALSE) as usize)
}

fn forced_numpad_char(vk: u32, scan: u32) -> Option<u16> {
    if !FORCE_NUMPAD_TRANSLATION.with(std::cell::Cell::get) {
        return None;
    }
    // Non-extended numpad scan codes (0x47..=0x53) translate to digits / '.'
    // even when NumLock is off and VK is a navigation key (VK_HOME..VK_DELETE).
    if scan & 0x0100 != 0 {
        return None;
    }
    match (vk, scan & 0xFF) {
        (0x2D, 0x52) => Some(b'0' as u16), // VK_INSERT -> '0'
        (0x23, 0x4F) => Some(b'1' as u16), // VK_END -> '1'
        (0x28, 0x50) => Some(b'2' as u16), // VK_DOWN -> '2'
        (0x22, 0x51) => Some(b'3' as u16), // VK_NEXT -> '3'
        (0x25, 0x4B) => Some(b'4' as u16), // VK_LEFT -> '4'
        (0x0C, 0x4C) => Some(b'5' as u16), // VK_CLEAR -> '5'
        (0x27, 0x4D) => Some(b'6' as u16), // VK_RIGHT -> '6'
        (0x24, 0x47) => Some(b'7' as u16), // VK_HOME -> '7'
        (0x26, 0x48) => Some(b'8' as u16), // VK_UP -> '8'
        (0x21, 0x49) => Some(b'9' as u16), // VK_PRIOR -> '9'
        (0x2E, 0x53) => Some(b'.' as u16), // VK_DELETE -> '.'
        _ => None,
    }
}

/// `ToUnicode` backed by the active macOS keyboard layout (`UCKeyTranslate`
/// over the cached `'uchr'` table), falling back to the static US layout table
/// when headless/unavailable or for unmapped keys.
pub unsafe extern "win64" fn ToUnicode(vk: u32, scan: u32, state: *const u8, buf: *mut u16, cap: i32, flags: u32) -> i32 {
    // High bit of scan code signals key-up (no translation on Windows).
    if scan & 0x8000 != 0 {
        return 0;
    }
    if let Some(ch) = forced_numpad_char(vk, scan) {
        return write_utf16_result(&[ch], buf, cap);
    }
    if !keymap::is_character_vk(vk) {
        return 0;
    }
    let (shift, caps, ctrl, alt) = if state.is_null() {
        (false, false, false, false)
    } else {
        let s = std::slice::from_raw_parts(state, 256);
        let shift = (s[VK_SHIFT as usize] | s[VK_LSHIFT as usize] | s[VK_RSHIFT as usize]) & 0x80 != 0;
        let caps = s[VK_CAPITAL as usize] & 1 != 0;
        let ctrl = (s[VK_CONTROL as usize] | s[VK_LCONTROL as usize] | s[VK_RCONTROL as usize]) & 0x80 != 0;
        let alt = (s[VK_MENU as usize] | s[VK_LMENU as usize] | s[VK_RMENU as usize]) & 0x80 != 0;
        (shift, caps, ctrl, alt)
    };
    // Windows 10 1607+ flag: do not modify keyboard / dead-key state.
    let preserve_state = flags & 0x0004 != 0;
    // Windows AltGr (Ctrl+Alt) and macOS Option both map to macOS optionKey;
    // avoid passing controlKey alongside AltGr so third-level glyphs resolve.
    let option = alt;
    let effective_ctrl = ctrl && !alt;

    if let Some(mac) = keymap::vk_to_mac(vk, scan) {
        let mut dead_guard = TO_UNICODE_DEAD_KEY.lock().unwrap();
        let outcome = crate::macos::keyboard::translate_key(
            mac,
            shift,
            caps,
            option,
            effective_ctrl,
            preserve_state,
            &mut dead_guard,
        );
        drop(dead_guard);
        match outcome {
            crate::macos::keyboard::TranslateOutcome::Chars(raw) => {
                let chars = normalize_macos_chars(vk, raw);
                return write_utf16_result(&chars, buf, cap);
            }
            crate::macos::keyboard::TranslateOutcome::DeadKey(raw) => {
                let chars = normalize_macos_chars(vk, raw);
                let _ = write_utf16_result(&chars, buf, cap);
                return -1;
            }
            crate::macos::keyboard::TranslateOutcome::None => {
                return 0;
            }
            crate::macos::keyboard::TranslateOutcome::Unavailable => {
                // Fall through to the static US layout table below.
            }
        }
    }

    let c = match keymap::us_char(vk, shift, caps) {
        Some(c) if effective_ctrl && (b'a' as u16..=b'z' as u16).contains(&(c | 0x20)) => (c | 0x20) - b'a' as u16 + 1,
        Some(c) => c,
        None => return 0,
    };
    write_utf16_result(&[c], buf, cap)
}

pub unsafe extern "win64" fn ToUnicodeEx(vk: u32, scan: u32, state: *const u8, buf: *mut u16, cap: i32, flags: u32, _hkl: usize) -> i32 {
    ToUnicode(vk, scan, state, buf, cap, flags)
}

// Keyboard helpers adapted from Wine 12.0-rc2 dlls/user32/input.c.
// Copyright 1993 Bob Amstadt, 1996 Albrecht Kleine, 1997 David Faure,
// 1998 Morten Welinder and Ulrich Weigand, 2012 Henri Verbeet,
// 2018 Zebediah Figura for CodeWeavers. LGPL-2.1-or-later.
pub unsafe extern "win64" fn GetKBCodePage() -> u32 {
    crate::kernel32::string::GetOEMCP()
}

pub unsafe extern "win64" fn GetKeyboardType(kind: i32) -> i32 {
    let japanese = GetKeyboardLayout(0) as u16 == 0x0411;
    match kind {
        0 if japanese => 7,
        0 => 4,
        1 if japanese && MapVirtualKeyW(0xe2, 0) == 0x73 && MapVirtualKeyW(0x73, 1) == 0xe2 => 2,
        2 => 12,
        _ => 0,
    }
}

pub unsafe extern "win64" fn OemKeyScan(oem: u16) -> u32 {
    let mut unit = 0u16;
    if super::misc::OemToCharBuffW(&(oem as u8), &mut unit, 1) == FALSE {
        return u32::MAX;
    }
    let key = VkKeyScanW(unit) as u16;
    let scan = MapVirtualKeyW((key & 0xff).into(), MAPVK_VK_TO_VSC);
    if scan == 0 || key == u16::MAX {
        return u32::MAX;
    }
    ((key as u32 & 0xff00) << 8) | scan
}

pub unsafe extern "win64" fn ToAsciiEx(
    vk: u32, scan: u32, state: *const u8, out: *mut u16, flags: u32, layout: usize,
) -> i32 {
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let mut units = [0u16; 2];
    let result = ToUnicodeEx(vk, scan, state, units.as_mut_ptr(), 2, flags, layout);
    if result != 0 {
        let n = if result < 0 { 1 } else { result as usize };
        let text = String::from_utf16_lossy(&units[..n]);
        // Win32 allows exactly two bytes in the caller's WORD. A single
        // character must leave the high byte unchanged. The process ACP
        // is UTF-8, so some keys do not fit even when ToUnicode succeeds.
        if text.len() <= 2 {
            std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), text.len());
        } else {
            set_error(e::INSUFFICIENT_BUFFER);
        }
    }
    result
}

pub unsafe extern "win64" fn ToAscii(vk: u32, scan: u32, state: *const u8, out: *mut u16, flags: u32) -> i32 {
    ToAsciiEx(vk, scan, state, out, flags, GetKeyboardLayout(0))
}

pub unsafe extern "win64" fn GetKeyboardLayout(tid: u32) -> usize {
    layout::current(tid)
}

pub unsafe extern "win64" fn GetKeyboardLayoutList(n_buff: i32, list: *mut usize) -> i32 {
    layout::list(n_buff, list)
}

pub unsafe extern "win64" fn GetKeyboardLayoutNameW(buf: *mut u16) -> BOOL {
    layout::name(buf.cast(), true)
}

pub unsafe extern "win64" fn GetKeyboardLayoutNameA(buf: *mut u8) -> BOOL {
    layout::name(buf, false)
}

pub unsafe extern "win64" fn LoadKeyboardLayoutW(name: LPCWSTR, flags: u32) -> usize {
    layout::load(name.cast(), false, flags)
}

pub unsafe extern "win64" fn LoadKeyboardLayoutA(name: LPCSTR, flags: u32) -> usize {
    layout::load(name, true, flags)
}

// Wine 12.0-rc2 dlls/user32/input.c requires a non-NULL prior HKL and
// otherwise uses the same layout-list operation as LoadKeyboardLayoutW.
pub unsafe extern "win64" fn LoadKeyboardLayoutEx(previous: usize, name: LPCWSTR, flags: u32) -> usize {
    if previous == 0 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    LoadKeyboardLayoutW(name, flags)
}

pub unsafe extern "win64" fn ActivateKeyboardLayout(hkl: usize, flags: u32) -> usize {
    layout::activate(hkl, flags)
}

pub unsafe extern "win64" fn UnloadKeyboardLayout(hkl: usize) -> BOOL {
    layout::unload(hkl)
}

pub unsafe extern "win64" fn VkKeyScanW(ch: u16) -> i16 {
    keymap::vk_key_scan(ch)
}

pub unsafe extern "win64" fn VkKeyScanExW(ch: u16, _hkl: usize) -> i16 {
    keymap::vk_key_scan(ch)
}

pub unsafe extern "win64" fn VkKeyScanA(ch: u8) -> i16 {
    keymap::vk_key_scan(keymap::cp1252_to_wch(ch))
}

pub unsafe extern "win64" fn VkKeyScanExA(ch: u8, _hkl: usize) -> i16 {
    keymap::vk_key_scan(keymap::cp1252_to_wch(ch))
}

// Based on Wine 11.23 dlls/win32u/input.c `key_names` / `key_names_ext` (LGPL-2.1-or-later).
fn key_name_us(scan: u32, ext: bool, dont_care: bool) -> Option<&'static str> {
    match (scan, ext) {
        (0x01, false) => Some("Esc"),
        (0x0E, false) => Some("Backspace"),
        (0x0F, false) => Some("Tab"),
        (0x1C, false) => Some("Enter"),
        (0x1C, true) => Some("Num Enter"),
        (0x1D, false) => Some("Ctrl"),
        (0x1D, true) => Some(if dont_care { "Ctrl" } else { "Right Ctrl" }),
        (0x2A, false) => Some("Shift"),
        (0x35, true) => Some("Num /"),
        (0x36, false) => Some(if dont_care { "Shift" } else { "Right Shift" }),
        (0x37, false) => Some("Num *"),
        (0x37, true) => Some("Prnt Scrn"),
        (0x38, false) => Some("Alt"),
        (0x38, true) => Some(if dont_care { "Alt" } else { "Right Alt" }),
        (0x39, false) => Some("Space"),
        (0x3A, false) => Some("Caps Lock"),
        (0x3B, false) => Some("F1"),
        (0x3C, false) => Some("F2"),
        (0x3D, false) => Some("F3"),
        (0x3E, false) => Some("F4"),
        (0x3F, false) => Some("F5"),
        (0x40, false) => Some("F6"),
        (0x41, false) => Some("F7"),
        (0x42, false) => Some("F8"),
        (0x43, false) => Some("F9"),
        (0x44, false) => Some("F10"),
        (0x45, false) => Some("Pause"),
        (0x45, true) => Some("Num Lock"),
        (0x46, false) => Some("Scroll Lock"),
        (0x46, true) => Some("Break"),
        (0x47, false) => Some("Num 7"),
        (0x47, true) => Some("Home"),
        (0x48, false) => Some("Num 8"),
        (0x48, true) => Some("Up"),
        (0x49, false) => Some("Num 9"),
        (0x49, true) => Some("Page Up"),
        (0x4A, false) => Some("Num -"),
        (0x4B, false) => Some("Num 4"),
        (0x4B, true) => Some("Left"),
        (0x4C, false) => Some("Num 5"),
        (0x4D, false) => Some("Num 6"),
        (0x4D, true) => Some("Right"),
        (0x4E, false) => Some("Num +"),
        (0x4F, false) => Some("Num 1"),
        (0x4F, true) => Some("End"),
        (0x50, false) => Some("Num 2"),
        (0x50, true) => Some("Down"),
        (0x51, false) => Some("Num 3"),
        (0x51, true) => Some("Page Down"),
        (0x52, false) => Some("Num 0"),
        (0x52, true) => Some("Insert"),
        (0x53, false) => Some("Num Del"),
        (0x53, true) => Some("Delete"),
        (0x54, false) => Some("Sys Req"),
        (0x54, true) => Some("<00>"),
        (0x56, true) => Some("Help"),
        (0x57, false) => Some("F11"),
        (0x58, false) => Some("F12"),
        (0x59, false) => Some("Num ="),
        (0x5B, true) => Some("Left Windows"),
        (0x5C, true) => Some("Right Windows"),
        (0x5D, true) => Some("Application"),
        (0x64 | 0x7C, false) => Some("F13"),
        (0x65 | 0x7D, false) => Some("F14"),
        (0x66 | 0x7E, false) => Some("F15"),
        (0x67 | 0x7F, false) => Some("F16"),
        (0x68 | 0x80, false) => Some("F17"),
        (0x69 | 0x81, false) => Some("F18"),
        (0x6A | 0x82, false) => Some("F19"),
        (0x6B | 0x83, false) => Some("F20"),
        (0x6C | 0x84, false) => Some("F21"),
        (0x6D | 0x85, false) => Some("F22"),
        (0x6E | 0x86, false) => Some("F23"),
        (0x6F | 0x87, false) => Some("F24"),
        _ => None,
    }
}

pub unsafe extern "win64" fn GetKeyNameTextA(lparam: i32, buf: *mut u8, cap: i32) -> i32 {
    if buf.is_null() || cap <= 0 {
        return 0;
    }
    let mut w = [0u16; 64];
    let n = GetKeyNameTextW(lparam, w.as_mut_ptr(), w.len() as i32);
    if n <= 0 {
        buf.write_unaligned(0);
        return 0;
    }
    let mut out_len = 0usize;
    let max_chars = (cap as usize).saturating_sub(1);
    let truncated = (n as usize) > max_chars;
    for &u in &w[..(n as usize).min(max_chars)] {
        buf.add(out_len).write_unaligned(keymap::wch_to_cp1252(u));
        out_len += 1;
    }
    buf.add(out_len).write_unaligned(0);
    set_error(if truncated { e::INSUFFICIENT_BUFFER } else { 0 });
    out_len as i32
}

pub unsafe extern "win64" fn GetKeyNameTextW(lparam: i32, buf: *mut u16, cap: i32) -> i32 {
    if buf.is_null() || cap <= 0 {
        return 0;
    }
    let scan = ((lparam >> 16) & 0xFF) as u32;
    let ext = (lparam >> 24) & 1 != 0;
    let dont_care = (lparam >> 25) & 1 != 0;
    if scan == 0 {
        buf.write_unaligned(0);
        set_error(0);
        return 0;
    }
    let owned;
    let name: &str = if let Some(special) = key_name_us(scan, ext, dont_care) {
        special
    } else {
        // Use the same keyboard layout for both maps, as in Wine
        // 12.0-rc2 dlls/win32u/input.c NtUserGetKeyNameText.
        let layout = GetKeyboardLayout(0);
        let vk = MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK, layout);
        let ch = MapVirtualKeyExW(vk, MAPVK_VK_TO_CHAR, layout) as u16;
        if ch == 0 {
            buf.write_unaligned(0);
            set_error(0);
            return 0;
        }
        owned = String::from_utf16_lossy(&[ch]);
        &owned
    };
    let truncated = name.encode_utf16().count() >= cap as usize;
    let written = crate::strings::write_wide_trunc(name, buf, cap as usize).1 as i32;
    set_error(if truncated { e::INSUFFICIENT_BUFFER } else { 0 });
    written
}

// ---------------------------------------------------------------------------
// Native input (main thread)
// ---------------------------------------------------------------------------

/// A key event from AppKit.
#[derive(Clone, Debug)]
pub struct NativeKey {
    pub mac: u16,
    pub down: bool,
    pub repeat: bool,
    /// UTF-16 text produced by the key (layout-correct), for WM_CHAR.
    pub chars: Vec<u16>,
}

fn cursor_screen() -> POINT {
    super::cursor::cursor_pos()
}

fn post_input_to(hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM, chars: Vec<u16>) {
    let _ = post_input_to_checked(hwnd, msg, wparam, lparam, chars, false);
}

fn post_input_to_checked(hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM, chars: Vec<u16>, ll_checked: bool) -> bool {
    post_input_at(hwnd, msg, wparam, lparam, chars, ll_checked, tick_ms(), cursor_screen())
}

fn post_input_at(
    hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM,
    chars: Vec<u16>, ll_checked: bool, time: u32, pt: POINT,
) -> bool {
    let Some(w) = window::get(hwnd) else { return false };
    let Some(q) = message::queue_of(w.tid) else { return false };
    if is_keyboard_msg(msg) || is_mouse_msg(msg) {
        record_last_input(time);
    }
    q.post_input(InputMsg {
        msg: MSG { hwnd, message: msg, wparam, lparam, time, pt, l_private: 0 },
        chars,
        ll_checked,
        injected: None,
        seq: 0,
    });
    true
}

/// Queue a deferred `WH_KEYBOARD_LL` callback onto the hook-owning Win32
/// thread's message queue when an event arrives on a non-Win32 thread (such as
/// the AppKit main thread) and no legacy keyboard message is queued (e.g.
/// `RIDEV_NOLEGACY`, hotkey interception, or unfocused input).
#[allow(clippy::too_many_arguments)]
fn defer_keyboard_ll_hook(
    fallback_hwnd: usize,
    msg: u32,
    vk: u32,
    scan: u32,
    ext: bool,
    alt: bool,
    up: bool,
    time: u32,
) {
    if !super::misc::has_hooks(super::misc::WH_KEYBOARD_LL) {
        return;
    }
    let q = super::misc::ll_hook_owner_tid(super::misc::WH_KEYBOARD_LL)
        .map(message::queue_for)
        .or_else(|| window::get(fallback_hwnd).and_then(|w| message::queue_of(w.tid)));
    if let Some(q) = q {
        q.call(move || {
            let _ = dispatch_keyboard_ll_hook(msg, vk, scan, ext, alt, up, time);
        });
    }
}

/// Queue a deferred `WH_MOUSE_LL` callback onto the hook-owning Win32 thread's
/// message queue when an event arrives on a non-Win32 thread and no legacy
/// mouse message is queued (e.g. `RIDEV_NOLEGACY`, relative mouse mode, or
/// unfocused input).
fn defer_mouse_ll_hook(
    fallback_hwnd: usize,
    msg: u32,
    pt: POINT,
    mouse_data: u32,
    time: u32,
) {
    if !super::misc::has_hooks(super::misc::WH_MOUSE_LL) {
        return;
    }
    let q = super::misc::ll_hook_owner_tid(super::misc::WH_MOUSE_LL)
        .map(message::queue_for)
        .or_else(|| window::get(fallback_hwnd).and_then(|w| message::queue_of(w.tid)));
    if let Some(q) = q {
        q.call(move || {
            let _ = dispatch_mouse_ll_hook(msg, pt, mouse_data, time);
        });
    }
}

fn is_keyboard_msg(msg: u32) -> bool {
    matches!(msg, wm::KEYDOWN | wm::KEYUP | wm::SYSKEYDOWN | wm::SYSKEYUP)
}

fn is_mouse_msg(msg: u32) -> bool {
    (wm::MOUSEFIRST..=wm::MOUSELAST).contains(&msg)
}

fn mouse_msg_data(m: &MSG) -> u32 {
    if matches!(
        m.message,
        wm::MOUSEWHEEL | wm::MOUSEHWHEEL | wm::XBUTTONDOWN | wm::XBUTTONUP | wm::XBUTTONDBLCLK
    ) {
        (m.wparam & 0xFFFF_0000) as u32
    } else {
        0
    }
}

fn ll_mouse_msg(msg: u32) -> u32 {
    match msg {
        wm::LBUTTONDBLCLK => wm::LBUTTONDOWN,
        wm::RBUTTONDBLCLK => wm::RBUTTONDOWN,
        wm::MBUTTONDBLCLK => wm::MBUTTONDOWN,
        wm::XBUTTONDBLCLK => wm::XBUTTONDOWN,
        other => other,
    }
}

/// Dispatch `WH_KEYBOARD_LL` hooks. Returns `true` if a hook suppressed the event.
pub(crate) fn dispatch_keyboard_ll_hook(
    msg: u32,
    vk: u32,
    scan: u32,
    ext: bool,
    alt: bool,
    up: bool,
    time: u32,
) -> bool {
    if !super::misc::has_hooks(super::misc::WH_KEYBOARD_LL)
        || !super::misc::can_invoke_guest_hooks_on_this_thread()
    {
        return false;
    }
    let mut flags = 0u32;
    if ext {
        flags |= 0x01; // LLKHF_EXTENDED
    }
    if alt {
        flags |= 0x20; // LLKHF_ALTDOWN
    }
    if up {
        flags |= 0x80; // LLKHF_UP
    }
    let ks = super::misc::KBDLLHOOKSTRUCT {
        vk_code: vk,
        scan_code: scan,
        flags,
        time,
        dw_extra_info: 0,
    };
    let tid = crate::teb::thread_id();
    super::misc::dispatch_hook(
        super::misc::WH_KEYBOARD_LL,
        tid,
        super::misc::HC_ACTION,
        msg as WPARAM,
        &ks as *const super::misc::KBDLLHOOKSTRUCT as LPARAM,
    ) != 0
}

/// Dispatch `WH_MOUSE_LL` hooks. Returns `true` if a hook suppressed the event.
pub(crate) fn dispatch_mouse_ll_hook(msg: u32, pt: POINT, mouse_data: u32, time: u32) -> bool {
    if !super::misc::has_hooks(super::misc::WH_MOUSE_LL)
        || !super::misc::can_invoke_guest_hooks_on_this_thread()
    {
        return false;
    }
    let ms = super::misc::MSLLHOOKSTRUCT {
        pt,
        mouse_data,
        flags: 0,
        time,
        _pad: 0,
        dw_extra_info: 0,
    };
    let tid = crate::teb::thread_id();
    super::misc::dispatch_hook(
        super::misc::WH_MOUSE_LL,
        tid,
        super::misc::HC_ACTION,
        msg as WPARAM,
        &ms as *const super::misc::MSLLHOOKSTRUCT as LPARAM,
    ) != 0
}

/// Dispatch `WH_KEYBOARD` hooks. Returns `true` if a hook suppressed the event.
pub(crate) fn dispatch_keyboard_hook(m: &MSG, remove: bool) -> bool {
    if !super::misc::has_hooks(super::misc::WH_KEYBOARD)
        || !super::misc::can_invoke_guest_hooks_on_this_thread()
    {
        return false;
    }
    let code = if remove { super::misc::HC_ACTION } else { super::misc::HC_NOREMOVE };
    let tid = crate::teb::thread_id();
    super::misc::dispatch_hook(super::misc::WH_KEYBOARD, tid, code, m.wparam, m.lparam) != 0
}

/// Dispatch `WH_MOUSE` hooks. Returns `true` if a hook suppressed the event.
pub(crate) fn dispatch_mouse_hook(m: &MSG, remove: bool) -> bool {
    if !super::misc::has_hooks(super::misc::WH_MOUSE)
        || !super::misc::can_invoke_guest_hooks_on_this_thread()
    {
        return false;
    }
    let code = if remove { super::misc::HC_ACTION } else { super::misc::HC_NOREMOVE };
    let ms = super::misc::MOUSEHOOKSTRUCTEX {
        pt: m.pt,
        hwnd: m.hwnd,
        w_hit_test_code: super::defproc::HTCLIENT as u32,
        _pad0: 0,
        dw_extra_info: 0,
        mouse_data: mouse_msg_data(m),
        _pad1: 0,
    };
    let tid = crate::teb::thread_id();
    super::misc::dispatch_hook(
        super::misc::WH_MOUSE,
        tid,
        code,
        m.message as WPARAM,
        &ms as *const super::misc::MOUSEHOOKSTRUCTEX as LPARAM,
    ) != 0
}

/// Run keyboard/mouse hooks for a queued hardware-input message on the Win32
/// thread. Returns `true` if the event was suppressed and should be discarded.
pub(crate) fn filter_input_msg(m: &MSG, raw: &MSG, remove: bool, ll_already_checked: bool, injected: Option<inject::Injected>) -> bool {
    if let Some(info) = injected {
        if !ll_already_checked && info.suppressed(raw) { return true; }
        if is_keyboard_msg(m.message) { return dispatch_keyboard_hook(m, remove); }
        if is_mouse_msg(m.message) { return dispatch_mouse_hook(m, remove); }
        return false;
    }
    if is_keyboard_msg(m.message) {
        if !ll_already_checked {
            let vk = m.wparam as u32;
            let scan = ((m.lparam >> 16) & 0xFF) as u32;
            let ext = (m.lparam >> 24) & 1 != 0;
            let alt = (m.lparam >> 29) & 1 != 0;
            let up = matches!(m.message, wm::KEYUP | wm::SYSKEYUP) || ((m.lparam >> 31) & 1 != 0);
            if dispatch_keyboard_ll_hook(m.message, vk, scan, ext, alt, up, m.time) {
                return true;
            }
        }
        return dispatch_keyboard_hook(m, remove);
    }
    if is_mouse_msg(m.message) {
        if !ll_already_checked
            && dispatch_mouse_ll_hook(ll_mouse_msg(raw.message), raw.pt, mouse_msg_data(raw), raw.time)
        {
            return true;
        }
        return dispatch_mouse_hook(m, remove);
    }
    false
}

/// Run `WH_KEYBOARD` / `WH_MOUSE` hooks for a message posted via `PostMessage`.
/// Returns `true` if the event was suppressed and should be discarded.
pub(crate) fn filter_posted_msg(m: &MSG, remove: bool) -> bool {
    if is_keyboard_msg(m.message) {
        return dispatch_keyboard_hook(m, remove);
    }
    if is_mouse_msg(m.message) {
        return dispatch_mouse_hook(m, remove);
    }
    false
}

pub fn native_key(k: NativeKey) {
    native_key_with_target(k, None);
}

/// Deliver a native key event directly to `target_hwnd` (e.g. a focused native
/// `EDIT` control's dialog navigation/cancel key) while updating Win32 key state.
pub fn native_key_for_hwnd(target_hwnd: usize, k: NativeKey) {
    native_key_with_target(k, Some(target_hwnd));
}

/// Update Win32 async and synchronous key state (`GetAsyncKeyState` /
/// `GetKeyState` / `GetKeyboardState`) without posting a duplicate `WM_KEYDOWN`
/// / `WM_CHAR` message. Used when a native AppKit text field handles the text
/// edit directly and reports the updated string via its delegate.
pub fn native_key_state_only(k: NativeKey) {
    if groups::blocked() {
        return;
    }
    let Some(key) = keymap::from_mac(k.mac) else {
        return;
    };
    record_last_input(tick_ms());
    set_async_key(key, k.down);
    // This path can run on AppKit's main thread. Identify the owning
    // queue by HWND without creating or adopting a thread-local TEB.
    let tid = window::get(focus_window()).map_or_else(crate::teb::current_tid, |w| w.tid);
    groups::keys(tid, |s| {
        for v in [key.vk, key.vk_lr] {
            if v == 0 {
                continue;
            }
            let e = &mut s[v as usize];
            if k.down {
                if *e & 0x80 == 0 {
                    *e ^= 1;
                }
                *e |= 0x80;
            } else {
                *e &= !0x80;
            }
        }
    });
    crate::misc::gameinput::on_keyboard_changed();
}

fn native_key_with_target(k: NativeKey, target_override: Option<usize>) {
    if groups::blocked() {
        return;
    }
    let Some(key) = keymap::from_mac(k.mac) else {
        log::trace!("unmapped mac key code {:#x}", k.mac);
        return;
    };
    let was_down = async_down(key.vk_lr);
    if key.vk == VK_CAPITAL || key.mac == 0x47 {
        // Lock keys report press+release per toggle.
    }
    let alt_after = if key.vk == VK_MENU { k.down } else { async_down(VK_MENU) };
    let ctrl_after = if key.vk == VK_CONTROL { k.down } else { async_down(VK_CONTROL) };
    let sys = (alt_after && !ctrl_after) || key.vk == VK_F10 || (key.vk == VK_MENU && !ctrl_after);
    let msg = match (k.down, sys) {
        (true, false) => wm::KEYDOWN,
        (true, true) => wm::SYSKEYDOWN,
        (false, false) => wm::KEYUP,
        (false, true) => wm::SYSKEYUP,
    };
    let time = tick_ms();
    record_last_input(time);
    let ll_checked = if super::misc::can_invoke_guest_hooks_on_this_thread() {
        if dispatch_keyboard_ll_hook(msg, key.vk as u32, key.scan as u32, key.ext, alt_after, !k.down, time) {
            return;
        }
        true
    } else {
        false
    };
    set_async_key(key, k.down);
    on_key_tooltip_dismiss(key.vk, k.down);
    if k.down {
        crate::misc::win32u::ptp298::on_guest_key_activity(key.vk as u16);
    }
    crate::misc::gameinput::on_keyboard_changed();
    let alt = async_down(VK_MENU);
    // Registered hotkeys (RegisterHotKey) intercept keydown before WM_KEYDOWN,
    // posting WM_HOTKEY to the registering window/thread — unless the foreground
    // raw-keyboard registration opted out via RIDEV_NOHOTKEYS.
    // Raw input (WM_INPUT) is a separate device-input stream, so deliver the raw
    // keyboard record before consuming the legacy keydown via WM_HOTKEY.
    let target_hwnd = target_override.filter(|&h| h != 0).unwrap_or_else(|| FOCUS.load(Ordering::Acquire));
    let mut raw_delivered = false;
    if k.down && !raw_nohotkeys_active() && !ext::keyboard_intercept_active(target_hwnd)
        && !crate::misc::win32u::con294::console_key_reserved(target_hwnd, key.vk, alt) {
        let mut mods = 0u32;
        if alt {
            mods |= 0x0001; // MOD_ALT
        }
        if async_down(VK_CONTROL) {
            mods |= 0x0002; // MOD_CONTROL
        }
        if async_down(VK_SHIFT) {
            mods |= 0x0004; // MOD_SHIFT
        }
        if async_down(0x5B) || async_down(0x5C) {
            mods |= 0x0008; // MOD_WIN (VK_LWIN / VK_RWIN)
        }
        let is_repeat = was_down || k.repeat;
        if !ll_checked
            && super::misc::has_hooks(super::misc::WH_KEYBOARD_LL)
            && (super::misc::has_matching_hotkey(mods, key.vk as u32)
                || ext::has_matching_shell_hotkey(mods, key.vk as u32))
        {
            // Defer both WH_KEYBOARD_LL evaluation and conditional raw + WM_HOTKEY
            // delivery onto the hook-owning Win32 thread so a suppressing hook blocks both.
            let raw_key = *key;
            let vk = key.vk as u32;
            let scan = key.scan as u32;
            let ext_flag = key.ext;
            let up = !k.down;
            let q = super::misc::ll_hook_owner_tid(super::misc::WH_KEYBOARD_LL)
                .map(message::queue_for)
                .or_else(|| {
                    window::get(target_hwnd).and_then(|w| message::queue_of(w.tid))
                });
            if let Some(q) = q {
                q.call(move || {
                    if !dispatch_keyboard_ll_hook(msg, vk, scan, ext_flag, alt_after, up, time) {
                        raw_keyboard(&raw_key, true, msg);
                        if !super::misc::try_dispatch_hotkey(mods, vk, is_repeat) {
                            let _ = ext::try_dispatch_shell_hotkey(mods, vk, is_repeat);
                        }
                    }
                });
                return;
            }
        }
        if super::misc::has_matching_hotkey(mods, key.vk as u32)
            || ext::has_matching_shell_hotkey(mods, key.vk as u32)
        {
            raw_keyboard(key, k.down, msg);
            raw_delivered = true;
            if super::misc::try_dispatch_hotkey(mods, key.vk as u32, is_repeat)
                || ext::try_dispatch_shell_hotkey(mods, key.vk as u32, is_repeat)
            {
                if !ll_checked {
                    defer_keyboard_ll_hook(0, msg, key.vk as u32, key.scan as u32, key.ext, alt_after, !k.down, time);
                }
                return;
            }
        }
    }
    let target = target_hwnd;
    if target == 0 || !window::effective_child_enabled(target) {
        if !ll_checked {
            defer_keyboard_ll_hook(target, msg, key.vk as u32, key.scan as u32, key.ext, alt_after, !k.down, time);
        }
        return;
    }
    // Raw input first (Windows delivers WM_INPUT ahead of the legacy message).
    if !raw_delivered {
        raw_keyboard(key, k.down, msg);
    }
    if raw_nolegacy_active(1, 6) {
        if !ll_checked {
            defer_keyboard_ll_hook(target, msg, key.vk as u32, key.scan as u32, key.ext, alt_after, !k.down, time);
        }
        return;
    }
    let mut lp: u32 = 1 | (key.scan as u32) << 16;
    if key.ext {
        lp |= 1 << 24;
    }
    if alt {
        lp |= 1 << 29;
    }
    if k.down {
        if was_down || k.repeat {
            lp |= 1 << 30;
        }
    } else {
        lp |= 1 << 30 | 1 << 31;
    }
    let chars: Vec<u16> = if k.down {
        k.chars
            .into_iter()
            .filter_map(|c| match c {
                0xF700..=0xF8FF => None, // AppKit function-key private use
                0x7F => Some(0x08),      // Backspace
                0x03 => Some(0x0D),      // keypad Enter
                0x19 => Some(0x09),      // Shift+Tab
                c => Some(c),
            })
            .collect()
    } else {
        Vec::new()
    };
    if !post_input_to_checked(target, msg, key.vk as usize, lp as i32 as isize, chars, ll_checked) && !ll_checked {
        defer_keyboard_ll_hook(target, msg, key.vk as u32, key.scan as u32, key.ext, alt_after, !k.down, time);
    }
}

/// Modifier key transitions from `flagsChanged:` are delivered as NativeKey too.
pub fn native_caps_toggle(mac: u16) {
    native_key(NativeKey { mac, down: true, repeat: false, chars: Vec::new() });
    native_key(NativeKey { mac, down: false, repeat: false, chars: Vec::new() });
}

fn ascii_char_to_mac(ch: char) -> Option<u16> {
    let b = ch as u32;
    if b > 0x7F {
        return None;
    }
    match b as u8 {
        b'\r' | b'\n' => Some(0x24),
        b'\t' => Some(0x30),
        0x08 | 0x7F => Some(0x33),
        0x1B => Some(0x35),
        b' ' => Some(0x31),
        _ => {
            for k in keymap::KEYS {
                for shift in [false, true] {
                    if keymap::us_char(k.vk as u32, shift, false) == Some(b as u16) {
                        return Some(k.mac);
                    }
                }
            }
            None
        }
    }
}

/// Deliver Unicode text entered via a native software keyboard (e.g. iOS `UIKeyInput` /
/// IME / dictation / autocorrect) into the focused (or active) Win32 window.
///
/// ASCII characters with a known physical key emit `WM_KEYDOWN` (with `chars` for
/// `WM_CHAR`) followed by `WM_KEYUP` so games polling `WM_KEYDOWN`, `GetAsyncKeyState`,
/// or `WM_CHAR` all receive the keystroke; non-ASCII UTF-16 code units post `WM_CHAR`
/// directly.
pub fn native_text(text: &str) {
    if groups::blocked() {
        return;
    }
    for ch in text.chars() {
        let normalized = if ch == '\n' { '\r' } else { ch };
        if let Some(mac) = ascii_char_to_mac(normalized) {
            let unit = normalized as u16;
            native_key(NativeKey { mac, down: true, repeat: false, chars: vec![unit] });
            native_key(NativeKey { mac, down: false, repeat: false, chars: Vec::new() });
        } else {
            let target = {
                let f = FOCUS.load(Ordering::Acquire);
                if f != 0 { f } else { ACTIVE.load(Ordering::Acquire) }
            };
            if target == 0 {
                continue;
            }
            let mut buf = [0u16; 2];
            for unit in normalized.encode_utf16(&mut buf).iter().copied() {
                post_input_to(target, wm::CHAR, unit as usize, 1, Vec::new());
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

#[derive(Clone, Copy, Debug)]
pub enum NativeMouse {
    /// `hwnd`/`client`: window under the event (0/None if not ours).
    /// `screen`: Win32 screen pixels. `dx`/`dy`: relative motion (points).
    Move { hwnd: usize, client: Option<POINT>, screen: POINT, dx: f64, dy: f64 },
    Button { hwnd: usize, client: Option<POINT>, screen: POINT, button: MouseButton, down: bool, clicks: i64 },
    /// `delta` in WHEEL_DELTA units (120 per notch).
    Wheel { screen: POINT, delta: i32, horizontal: bool },
}

pub(super) fn mk_state() -> usize {
    let mut w = 0;
    for (vk, bit) in [(VK_LBUTTON, 1usize), (VK_RBUTTON, 2), (VK_SHIFT, 4), (VK_CONTROL, 8), (VK_MBUTTON, 0x10), (VK_XBUTTON1, 0x20), (VK_XBUTTON2, 0x40)] {
        if async_down(vk) {
            w |= bit;
        }
    }
    w
}

fn client_of(hwnd: usize, screen: POINT) -> Option<POINT> {
    let o = window::client_origin_screen(hwnd)?;
    Some(POINT { x: screen.x.wrapping_sub(o.x), y: screen.y.wrapping_sub(o.y) })
}

static RAW_ACC: Mutex<(f64, f64)> = Mutex::new((0.0, 0.0));
static RAW_ACC_GC: Mutex<(f64, f64)> = Mutex::new((0.0, 0.0));
static VIRT_ACC: Mutex<(f64, f64)> = Mutex::new((0.0, 0.0));
/// `tick_ms()` of the last GCMouse delta (0 = never).
static GC_RAW_LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Where `RIM_TYPEMOUSE` deltas come from (`AW2_RAW_MOUSE`):
/// * `auto` (default): GCMouse (unaccelerated device counts, like Windows
///   raw input) while it is delivering, NSEvent deltas (accelerated
///   points) otherwise. Absolute pointers, such as KVMs and tablets,
///   produce no GCMouse deltas.
/// * `gc`: GCMouse only.
/// * `nsevent`: NSEvent only.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RawSource {
    Auto,
    Gc,
    NsEvent,
}

fn raw_source() -> RawSource {
    static S: std::sync::OnceLock<RawSource> = std::sync::OnceLock::new();
    *S.get_or_init(|| match std::env::var("AW2_RAW_MOUSE").as_deref() {
        Ok("gc") => RawSource::Gc,
        Ok("nsevent") => RawSource::NsEvent,
        _ => RawSource::Auto,
    })
}

/// NSEvent deltas feed raw input unless GCMouse delivered within 500 ms.
fn nsevent_raw_active(now: u32) -> bool {
    match raw_source() {
        RawSource::NsEvent => true,
        RawSource::Gc => false,
        RawSource::Auto => {
            let last = GC_RAW_LAST.load(Ordering::Acquire);
            last == 0 || now.wrapping_sub(last) > 500
        }
    }
}

fn accumulate(acc: &Mutex<(f64, f64)>, dx: f64, dy: f64) -> Option<(i32, i32)> {
    let mut a = acc.lock().unwrap();
    a.0 += dx;
    a.1 += dy;
    let (ix, iy) = (a.0.trunc(), a.1.trunc());
    a.0 -= ix;
    a.1 -= iy;
    (ix != 0.0 || iy != 0.0).then_some((ix as i32, iy as i32))
}

/// Raw mouse motion from GCMouse (main thread), +Y down.
pub fn native_raw_mouse(dx: f64, dy: f64) {
    if groups::blocked() {
        return;
    }
    if raw_source() == RawSource::NsEvent {
        return;
    }
    let now = tick_ms();
    record_last_input(now);
    GC_RAW_LAST.store(now.max(1), Ordering::Release);
    if let Some((x, y)) = accumulate(&RAW_ACC_GC, dx, dy) {
        raw_mouse(x, y, 0, 0);
    }
}

/// Deliver NSEvent raw mouse motion (`WM_INPUT`) and low-level mouse hooks
/// without emitting legacy `WM_MOUSEMOVE` or overwriting the cached cursor
/// position (used over pillarbox/letterbox black bars when no capture or
/// button drag is active).
pub fn native_raw_mouse_move(screen: POINT, dx: f64, dy: f64) {
    if groups::blocked() {
        return;
    }
    let time = tick_ms();
    record_last_input(time);
    let ll_checked = if super::misc::can_invoke_guest_hooks_on_this_thread() {
        if dispatch_mouse_ll_hook(wm::MOUSEMOVE, screen, 0, time) {
            return;
        }
        true
    } else {
        false
    };
    if nsevent_raw_active(time) {
        if let Some((x, y)) = accumulate(&RAW_ACC, dx, dy) {
            raw_mouse(x, y, 0, 0);
        }
    }
    if !ll_checked {
        defer_mouse_ll_hook(0, wm::MOUSEMOVE, screen, 0, time);
    }
}

fn mouse_button_codes(button: MouseButton, down: bool) -> (u8, u16, u16, u32, usize) {
    match (button, down) {
        (MouseButton::Left, true) => (VK_LBUTTON, 0x1u16, 0x2u16, wm::LBUTTONDOWN, 0usize),
        (MouseButton::Left, false) => (VK_LBUTTON, 0x1, 0x2, wm::LBUTTONUP, 0),
        (MouseButton::Right, true) => (VK_RBUTTON, 0x4, 0x8, wm::RBUTTONDOWN, 0),
        (MouseButton::Right, false) => (VK_RBUTTON, 0x4, 0x8, wm::RBUTTONUP, 0),
        (MouseButton::Middle, true) => (VK_MBUTTON, 0x10, 0x20, wm::MBUTTONDOWN, 0),
        (MouseButton::Middle, false) => (VK_MBUTTON, 0x10, 0x20, wm::MBUTTONUP, 0),
        (MouseButton::X1, true) => (VK_XBUTTON1, 0x40, 0x80, wm::XBUTTONDOWN, 1),
        (MouseButton::X1, false) => (VK_XBUTTON1, 0x40, 0x80, wm::XBUTTONUP, 1),
        (MouseButton::X2, true) => (VK_XBUTTON2, 0x100, 0x200, wm::XBUTTONDOWN, 2),
        (MouseButton::X2, false) => (VK_XBUTTON2, 0x100, 0x200, wm::XBUTTONUP, 2),
    }
}

/// Deliver raw mouse button input (`WM_INPUT`), async button state, GameInput,
/// and low-level mouse hooks without posting legacy `WM_*BUTTON*` or overwriting
/// the cached viewport cursor position (used over pillarbox/letterbox black bars
/// when no capture or legacy viewport press is active).
pub fn native_raw_mouse_button(screen: POINT, button: MouseButton, down: bool) {
    if groups::blocked() {
        return;
    }
    let (vk, raw_down, raw_up, ll_msg, ll_xbtn) = mouse_button_codes(button, down);
    let time = tick_ms();
    record_last_input(time);
    let ll_mouse_data = (ll_xbtn << 16) as u32;
    let ll_checked = if super::misc::can_invoke_guest_hooks_on_this_thread() {
        if dispatch_mouse_ll_hook(ll_msg, screen, ll_mouse_data, time) {
            return;
        }
        true
    } else {
        false
    };
    set_async(vk, down);
    raw_mouse(0, 0, if down { raw_down } else { raw_up }, 0);
    crate::misc::gameinput::on_mouse_changed();
    RAW_BUTTON_PRESSED[button_index(button)].store(down, Ordering::Release);
    if !ll_checked {
        defer_mouse_ll_hook(0, ll_msg, screen, ll_mouse_data, time);
    }
}

/// Deliver raw mouse wheel input (`WM_INPUT`), GameInput wheel deltas, and
/// low-level mouse hooks without posting legacy `WM_MOUSEWHEEL` / `WM_MOUSEHWHEEL`
/// (used when scrolling over pillarbox/letterbox black bars or outside the viewport).
pub fn native_raw_mouse_wheel(screen: POINT, delta: i32, horizontal: bool) {
    if groups::blocked() {
        return;
    }
    if delta == 0 {
        return;
    }
    let time = tick_ms();
    record_last_input(time);
    let msg = if horizontal { wm::MOUSEHWHEEL } else { wm::MOUSEWHEEL };
    let mouse_data = ((delta as i16 as u16) as u32) << 16;
    let ll_checked = if super::misc::can_invoke_guest_hooks_on_this_thread() {
        if dispatch_mouse_ll_hook(msg, screen, mouse_data, time) {
            return;
        }
        true
    } else {
        false
    };
    raw_mouse(0, 0, if horizontal { 0x800 } else { 0x400 }, delta as i16 as u16);
    crate::misc::gameinput::record_mouse_wheel(
        if horizontal { delta as i64 } else { 0 },
        if horizontal { 0 } else { delta as i64 },
    );
    if !ll_checked {
        defer_mouse_ll_hook(0, msg, screen, mouse_data, time);
    }
}

pub fn native_mouse(ev: NativeMouse) {
    if groups::blocked() {
        return;
    }
    match ev {
        NativeMouse::Move { hwnd, client, screen, dx, dy } => {
            let time = tick_ms();
            record_last_input(time);
            let ll_checked = if super::misc::can_invoke_guest_hooks_on_this_thread() {
                if dispatch_mouse_ll_hook(wm::MOUSEMOVE, screen, 0, time) {
                    return;
                }
                true
            } else {
                false
            };
            let relative = super::cursor::relative_mode();
            if let Some(c) = super::cursor::clip_violation(screen) {
                crate::macos::cursor_warp(c);
            }
            let mut sampled = screen;
            if !relative {
                super::cursor::set_cached_pos(screen);
                sampled = cursor_screen();
                record_mouse_move(sampled, time, 0);
                crate::misc::gameinput::on_mouse_changed();
            }
            if nsevent_raw_active(time) {
                if let Some((x, y)) = accumulate(&RAW_ACC, dx, dy) {
                    raw_mouse(x, y, 0, 0);
                }
            }
            if raw_nolegacy_active(1, 2) {
                if !ll_checked {
                    defer_mouse_ll_hook(hwnd, wm::MOUSEMOVE, screen, 0, time);
                }
                return;
            }
            if relative {
                let (cap, cap_top) = capture_window_and_top();
                let target = if cap != 0 {
                    cap
                } else if hwnd != 0 {
                    hwnd
                } else {
                    active_window()
                };
                let scale = crate::macos::window_shared(target)
                    .or_else(|| (cap_top != 0 && cap_top != target).then(|| crate::macos::window_shared(cap_top)).flatten())
                    .map(|s| f64::from_bits(s.scale.load(Ordering::Acquire)))
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .unwrap_or(1.0);
                let Some((ix, iy)) = accumulate(&VIRT_ACC, dx * scale, dy * scale) else {
                    if !ll_checked {
                        defer_mouse_ll_hook(target, wm::MOUSEMOVE, super::cursor::cursor_pos(), 0, time);
                    }
                    return;
                };
                let bounds_hwnd = if cap != 0 && cap_top != 0 { cap_top } else { target };
                let bounds = (bounds_hwnd != 0)
                    .then(|| window::get(bounds_hwnd).map(|w| w.data().client))
                    .flatten();
                let virt_screen = super::cursor::advance_virtual_pos(ix, iy, bounds);
                record_mouse_move(virt_screen, time, 0);
                crate::misc::gameinput::on_mouse_changed();
                let posted = if target != 0 {
                    if let Some(p) = client_of(target, virt_screen) {
                        post_input_at(target, wm::MOUSEMOVE, mk_state(), make_long(p.x, p.y), Vec::new(), ll_checked, time, virt_screen)
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !posted && !ll_checked {
                    defer_mouse_ll_hook(target, wm::MOUSEMOVE, virt_screen, 0, time);
                }
                return;
            }
            let cap = capture_window();
            let target = if cap != 0 { cap } else { hwnd };
            // Native client coordinates belong to the original point only.
            let pos = client.filter(|_| target == hwnd && sampled == screen)
                .or_else(|| (target != 0).then(|| client_of(target, sampled)).flatten());
            if target == 0 {
                if !ll_checked {
                    defer_mouse_ll_hook(0, wm::MOUSEMOVE, screen, 0, time);
                }
                return;
            }
            let posted = if let Some(p) = pos {
                post_input_at(target, wm::MOUSEMOVE, mk_state(), make_long(p.x, p.y), Vec::new(), ll_checked, time, sampled)
            } else {
                false
            };
            if !posted && !ll_checked {
                defer_mouse_ll_hook(target, wm::MOUSEMOVE, screen, 0, time);
            }
        }
        NativeMouse::Button { hwnd, client, screen, button, down, clicks: _ } => {
            let (vk, raw_down, raw_up, ll_msg, ll_xbtn) = mouse_button_codes(button, down);
            let time = tick_ms();
            record_last_input(time);
            let ll_mouse_data = (ll_xbtn << 16) as u32;
            let ll_checked = if super::misc::can_invoke_guest_hooks_on_this_thread() {
                if dispatch_mouse_ll_hook(ll_msg, screen, ll_mouse_data, time) {
                    return;
                }
                true
            } else {
                false
            };
            let relative = super::cursor::relative_mode();
            set_async(vk, down);
            raw_mouse(0, 0, if down { raw_down } else { raw_up }, 0);
            if !relative {
                super::cursor::set_cached_pos(screen);
            }
            crate::misc::gameinput::on_mouse_changed();
            let bidx = button_index(button);
            if raw_nolegacy_active(1, 2) {
                PRESSED_TARGETS.lock().unwrap()[bidx] = (0, 0);
                RAW_BUTTON_PRESSED[bidx].store(down, Ordering::Release);
                if !ll_checked {
                    defer_mouse_ll_hook(hwnd, ll_msg, screen, ll_mouse_data, time);
                }
                return;
            }
            if !down {
                RAW_BUTTON_PRESSED[bidx].store(false, Ordering::Release);
            }
            let cap = capture_window();
            let prev_press = if down {
                0
            } else {
                let mut g = PRESSED_TARGETS.lock().unwrap();
                let old = g[bidx].0;
                g[bidx] = (0, 0);
                old
            };
            let (target, pos) = if cap != 0 {
                if cap == hwnd {
                    (cap, client.or_else(|| client_of(cap, screen)))
                } else {
                    (cap, client_of(cap, screen))
                }
            } else if hwnd != 0 {
                (hwnd, client.or_else(|| client_of(hwnd, screen)))
            } else if relative {
                let act = active_window();
                (act, client_of(act, super::cursor::cursor_pos()))
            } else if !down && prev_press != 0 && window::exists(prev_press) {
                (prev_press, client_of(prev_press, screen))
            } else {
                (0, None)
            };
            if target == 0 {
                if !ll_checked {
                    defer_mouse_ll_hook(0, ll_msg, screen, ll_mouse_data, time);
                }
                return;
            }
            let pos = if relative {
                client_of(target, super::cursor::cursor_pos())
            } else {
                pos
            };
            let Some(p) = pos else {
                if !ll_checked {
                    defer_mouse_ll_hook(target, ll_msg, screen, ll_mouse_data, time);
                }
                return;
            };
            if down {
                let top = top_level_of(target);
                PRESSED_TARGETS.lock().unwrap()[bidx] = (target, top);
            }
            // The owning guest queue applies the guest double-click interval,
            // class style, logical button order and coordinate threshold.
            let (msg, xbtn) = (ll_msg, ll_xbtn);
            if !post_input_to_checked(target, msg, mk_state() | (xbtn << 16), make_long(p.x, p.y), Vec::new(), ll_checked) && !ll_checked {
                defer_mouse_ll_hook(target, ll_msg, screen, ll_mouse_data, time);
            }
        }
        NativeMouse::Wheel { screen, delta, horizontal } => {
            let delta = if message::in_touchpad_wheel() {
                let Some(filtered) = crate::misc::win32u::ptp298::filter_touchpad_wheel(
                    delta.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                ) else { return };
                i32::from(filtered)
            } else {
                delta
            };
            if delta == 0 {
                return;
            }
            let time = tick_ms();
            record_last_input(time);
            let msg = if horizontal { wm::MOUSEHWHEEL } else { wm::MOUSEWHEEL };
            let pos = if super::cursor::relative_mode() { super::cursor::cursor_pos() } else { screen };
            let mouse_data = ((delta as i16 as u16) as u32) << 16;
            let ll_checked = if super::misc::can_invoke_guest_hooks_on_this_thread() {
                if dispatch_mouse_ll_hook(msg, pos, mouse_data, time) {
                    return;
                }
                true
            } else {
                false
            };
            raw_mouse(0, 0, if horizontal { 0x800 } else { 0x400 }, delta as i16 as u16);
            crate::misc::gameinput::record_mouse_wheel(
                if horizontal { delta as i64 } else { 0 },
                if horizontal { 0 } else { delta as i64 },
            );
            let focus = FOCUS.load(Ordering::Acquire);
            let target = if wheel_routing_mode() != 0 {
                let under = unsafe { window::WindowFromPoint(pos) as usize };
                if under != 0 { under } else { focus }
            } else {
                focus
            };
            if raw_nolegacy_active(1, 2) {
                if !ll_checked {
                    defer_mouse_ll_hook(target, msg, pos, mouse_data, time);
                }
                return;
            }
            if target == 0 {
                if !ll_checked {
                    defer_mouse_ll_hook(0, msg, pos, mouse_data, time);
                }
                return;
            }
            if !post_input_to_checked(target, msg, mk_state() | ((delta as i16 as u16 as usize) << 16), make_long(pos.x, pos.y), Vec::new(), ll_checked) && !ll_checked {
                defer_mouse_ll_hook(target, msg, pos, mouse_data, time);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Raw input
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RAWINPUTDEVICE {
    pub usage_page: u16,
    pub usage: u16,
    pub flags: u32,
    pub target: usize,
}
const _: () = assert!(std::mem::size_of::<RAWINPUTDEVICE>() == 16);

const RIDEV_REMOVE: u32 = 0x0000_0001;
const RIDEV_EXCLUDE: u32 = 0x0000_0010;
const RIDEV_PAGEONLY: u32 = 0x0000_0020;
const RIDEV_NOLEGACY: u32 = 0x0000_0030;
const RIDEV_INPUTSINK: u32 = 0x0000_0100;
const RIDEV_NOHOTKEYS: u32 = 0x0000_0200;
const RIDEV_DEVNOTIFY: u32 = 0x0000_2000;
const RIM_TYPEMOUSE: u32 = 0;
const RIM_TYPEKEYBOARD: u32 = 1;
const RIM_TYPEHID: u32 = 2;
const GIDC_ARRIVAL: usize = 1;
const GIDC_REMOVAL: usize = 2;
const RID_INPUT: u32 = 0x1000_0003;
const RID_HEADER: u32 = 0x1000_0005;
const HEADER_SIZE: usize = 24;
pub(crate) const FAKE_MOUSE_DEVICE: usize = 0x0001_0001;
pub(crate) const FAKE_KEYBOARD_DEVICE: usize = 0x0001_0002;
const FAKE_MOUSE_PATH: &str =
    "\\\\?\\HID#VID_05AC&PID_0001#Mouse#{378de44c-56ef-11d1-bc8c-00a0c91405dd}";
const FAKE_KEYBOARD_PATH: &str =
    "\\\\?\\HID#VID_05AC&PID_0002#Keyboard#{884b96c3-56ef-11d1-bc8c-00a0c91405dd}";
/// Base tag for Raw Input `HANDLE`s backed by `misc::hid::Device` (`inst >= 1`).
const HID_RAW_HANDLE_BASE: usize = 0x0001_0000_0000;

#[inline]
pub(crate) fn raw_hid_handle(inst: u32) -> usize {
    HID_RAW_HANDLE_BASE | (inst as usize)
}

/// Resolved live raw-input device backed by existing `user32::input` / `misc::hid`
/// metadata.
pub(crate) enum RawInputDeviceKind {
    Mouse,
    Keyboard,
    Hid(std::sync::Arc<crate::misc::hid::Device>),
}

/// Resolves a live raw-input device handle without starting host HID backends.
pub(crate) fn resolve_raw_input_device(h_device: usize) -> Option<RawInputDeviceKind> {
    if h_device == FAKE_MOUSE_DEVICE {
        Some(RawInputDeviceKind::Mouse)
    } else if h_device == FAKE_KEYBOARD_DEVICE {
        Some(RawInputDeviceKind::Keyboard)
    } else {
        hid_inst_from_raw_handle(h_device)
            .and_then(crate::misc::hid::device_by_inst)
            .map(RawInputDeviceKind::Hid)
    }
}

/// Looks up a live raw-input device handle by its Win32 (`\\?\...`) or NT
/// (`\??\...`) device interface path (ASCII case-insensitive), without starting
/// host HID backends.
pub(crate) fn find_raw_input_device_by_path(path: &str) -> Option<usize> {
    fn strip_device_prefix(p: &str) -> Option<&str> {
        p.strip_prefix("\\\\?\\").or_else(|| p.strip_prefix("\\??\\"))
    }
    let query = strip_device_prefix(path)?;
    if query.is_empty() {
        return None;
    }
    if strip_device_prefix(FAKE_MOUSE_PATH).is_some_and(|p| p.eq_ignore_ascii_case(query)) {
        return Some(FAKE_MOUSE_DEVICE);
    }
    if strip_device_prefix(FAKE_KEYBOARD_PATH).is_some_and(|p| p.eq_ignore_ascii_case(query)) {
        return Some(FAKE_KEYBOARD_DEVICE);
    }
    crate::misc::hid::devices()
        .into_iter()
        .find(|d| {
            d.connected()
                && strip_device_prefix(d.path.as_str())
                    .is_some_and(|p| p.eq_ignore_ascii_case(query))
        })
        .map(|d| raw_hid_handle(d.inst))
}

#[inline]
fn hid_inst_from_raw_handle(h: usize) -> Option<u32> {
    if (h >> 32) == 1 && (h as u32) != 0 {
        Some(h as u32)
    } else {
        None
    }
}

#[inline]
fn is_page_only(flags: u32) -> bool {
    (flags & RIDEV_NOLEGACY) == RIDEV_PAGEONLY
}

#[inline]
fn is_exclude(flags: u32) -> bool {
    (flags & RIDEV_NOLEGACY) == RIDEV_EXCLUDE
}

/// Resolve the winning Raw Input registration for `(page, usage)`, honoring exact
/// overrides, `RIDEV_EXCLUDE` exclusions, and `RIDEV_PAGEONLY` wildcards.
fn raw_reg_matches(regs: &[RawReg], page: u16, usage: u16) -> Option<RawReg> {
    if let Some(exact) = regs.iter().find(|r| r.page == page && r.usage == usage && !is_page_only(r.flags)) {
        return (!is_exclude(exact.flags)).then_some(*exact);
    }
    regs.iter().find(|r| r.page == page && is_page_only(r.flags)).copied()
}

#[derive(Clone, Copy, Debug)]
struct RawReg {
    page: u16,
    usage: u16,
    flags: u32,
    target: usize,
    #[allow(dead_code)] // registering thread (Windows scopes registrations per thread)
    tid: u32,
    /// Highest `hid::Device::inst` already announced by this registration's initial
    /// `RIDEV_DEVNOTIFY` replay; live `GIDC_ARRIVAL` callbacks with `inst <= this`
    /// are suppressed so a device is never announced twice.
    devnotify_after_inst: u32,
}

static RAW_REGS: Mutex<Vec<RawReg>> = Mutex::new(Vec::new());

const RING: usize = 4096;
struct RawRing {
    seq: u32,
    slots: Vec<(usize, Vec<u8>)>,
}
static RAW_RING: Mutex<RawRing> = Mutex::new(RawRing { seq: 0, slots: Vec::new() });

fn raw_store(data: Vec<u8>) -> usize {
    let mut r = RAW_RING.lock().unwrap();
    if r.slots.is_empty() {
        r.slots = vec![(0, Vec::new()); RING];
    }
    r.seq = r.seq.wrapping_add(1).max(1);
    let h = 0x2000_0000usize | (r.seq as usize & 0x0FFF_FFFF);
    let i = r.seq as usize % RING;
    r.slots[i] = (h, data);
    h
}

fn raw_fetch(h: usize) -> Option<Vec<u8>> {
    let r = RAW_RING.lock().unwrap();
    if r.slots.is_empty() {
        return None;
    }
    let i = (h & 0x0FFF_FFFF) % RING;
    let (sh, d) = &r.slots[i];
    (*sh == h).then(|| d.clone())
}

pub fn raw_mouse_registered() -> bool {
    raw_reg_matches(&RAW_REGS.lock().unwrap(), 1, 2).is_some()
}

/// Resolve the live target HWND and foreground flag (`RIM_INPUT` vs `RIM_INPUTSINK`)
/// for a process-wide raw input registration.
///
/// On Windows, raw input registrations are scoped to the calling application:
/// whenever the application is in the foreground (`APP_ACTIVE`), an explicit
/// `hwndTarget` receives `WM_INPUT` even when another window of the same
/// application is active, while `hwndTarget == NULL` follows keyboard focus.
fn raw_active_target(reg: RawReg) -> Option<(usize, bool)> {
    let native_key = crate::macos::native_key_hwnd();
    let fg = APP_ACTIVE.load(Ordering::Acquire) || native_key != 0;
    if !fg && reg.flags & RIDEV_INPUTSINK == 0 {
        return None;
    }
    let target = if reg.target != 0 {
        reg.target
    } else {
        let f = FOCUS.load(Ordering::Acquire);
        if f != 0 { f } else { native_key }
    };
    if target == 0 || !window::exists(target) {
        return None;
    }
    Some((target, fg))
}

/// Resolve the destination HWND for `WM_INPUT_DEVICE_CHANGE` (`RIDEV_DEVNOTIFY`).
fn raw_devnotify_target(reg: RawReg) -> Option<usize> {
    let target = if reg.target != 0 { reg.target } else { FOCUS.load(Ordering::Acquire) };
    (target != 0 && window::exists(target)).then_some(target)
}

/// True when the given legacy HID device (`(1, 2)` mouse or `(1, 6)` keyboard)
/// has a live raw-input registration with `RIDEV_NOLEGACY`, suppressing legacy
/// `WM_MOUSE*` / `WM_KEY*` messages while `WM_INPUT` is delivered to that target.
fn raw_nolegacy_active(page: u16, usage: u16) -> bool {
    let reg = raw_reg_matches(&RAW_REGS.lock().unwrap(), page, usage)
        .filter(|r| (r.flags & RIDEV_NOLEGACY) == RIDEV_NOLEGACY);
    reg.and_then(raw_active_target).is_some()
}

/// True when the foreground application has an active raw keyboard (`(1, 6)`)
/// registration with `RIDEV_NOHOTKEYS`, disabling application-defined `RegisterHotKey`
/// interception so keydowns flow through to raw input and normal dispatch.
fn raw_nohotkeys_active() -> bool {
    let reg = raw_reg_matches(&RAW_REGS.lock().unwrap(), 1, 6)
        .filter(|r| (r.flags & RIDEV_NOHOTKEYS) != 0);
    reg.and_then(raw_active_target).is_some_and(|(_, fg)| fg)
}

/// Deliver a raw input record to the registered target (if any).
fn raw_deliver(page: u16, usage: u16, build: impl FnOnce(usize, usize) -> Vec<u8>) {
    let reg = raw_reg_matches(&RAW_REGS.lock().unwrap(), page, usage);
    let Some((target, fg)) = reg.and_then(raw_active_target) else { return };
    let device = if page == 1 && usage == 2 { FAKE_MOUSE_DEVICE } else { FAKE_KEYBOARD_DEVICE };
    let wparam = if fg { 0 } else { 1 }; // RIM_INPUT / RIM_INPUTSINK
    let h = raw_store(build(device, wparam));
    post_input_to(target, wm::INPUT, wparam, h as isize, Vec::new());
}

/// Deliver a normalized HID input report (`RIM_TYPEHID`) to any active Raw Input
/// registration matching `(usage_page, usage)`. Safe to call from any thread.
pub fn native_raw_hid(inst: u32, usage_page: u16, usage: u16, report: &[u8]) {
    let reg = raw_reg_matches(&RAW_REGS.lock().unwrap(), usage_page, usage);
    let Some((target, fg)) = reg.and_then(raw_active_target) else { return };
    let wparam = if fg { 0 } else { 1 }; // RIM_INPUT / RIM_INPUTSINK
    let total_size = (HEADER_SIZE + 8 + report.len()) as u32;
    let mut v = header(RIM_TYPEHID, total_size, raw_hid_handle(inst), wparam);
    v.extend_from_slice(&(report.len() as u32).to_le_bytes()); // RAWHID.dwSizeHid
    v.extend_from_slice(&1u32.to_le_bytes()); // RAWHID.dwCount
    v.extend_from_slice(report);
    let h = raw_store(v);
    post_input_to(target, wm::INPUT, wparam, h as isize, Vec::new());
}

/// True when a `RegisterRawInputDevices` batch includes any live registration
/// that can match a HID device (anything beyond legacy mouse `(1, 2)` and
/// keyboard `(1, 6)`), regardless of whether `RIDEV_DEVNOTIFY` was requested.
fn raw_batch_needs_hid_backend(parsed: &[RAWINPUTDEVICE]) -> bool {
    parsed.iter().any(|d| {
        (d.flags & RIDEV_REMOVE) == 0
            && !is_exclude(d.flags)
            && (is_page_only(d.flags) || !(d.usage_page == 1 && matches!(d.usage, 2 | 6)))
    })
}

/// Notify Raw Input `RIDEV_DEVNOTIFY` listeners (`WM_INPUT_DEVICE_CHANGE`) when
/// a HID device arrives or is removed. Safe to call from any thread.
pub fn notify_raw_hid_device_change(inst: u32, usage_page: u16, usage: u16, arrived: bool) {
    let reg = raw_reg_matches(&RAW_REGS.lock().unwrap(), usage_page, usage)
        .filter(|r| (r.flags & RIDEV_DEVNOTIFY) != 0);
    let Some(reg) = reg else { return };
    if arrived && inst <= reg.devnotify_after_inst {
        return;
    }
    let Some(target) = raw_devnotify_target(reg) else { return };
    let wparam = if arrived { GIDC_ARRIVAL } else { GIDC_REMOVAL };
    message::post_device_notification(target, wm::INPUT_DEVICE_CHANGE, wparam, raw_hid_handle(inst) as LPARAM);
}

fn header(ty: u32, size: u32, device: usize, wparam: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(size as usize);
    v.extend_from_slice(&ty.to_le_bytes());
    v.extend_from_slice(&size.to_le_bytes());
    v.extend_from_slice(&(device as u64).to_le_bytes());
    v.extend_from_slice(&(wparam as u64).to_le_bytes());
    v
}

fn raw_mouse(dx: i32, dy: i32, button_flags: u16, button_data: u16) {
    raw_mouse_extra(dx, dy, button_flags, button_data, 0);
}

fn raw_mouse_extra(dx: i32, dy: i32, button_flags: u16, button_data: u16, extra: u32) {
    raw_deliver(1, 2, |dev, wp| {
        let mut v = header(RIM_TYPEMOUSE, 48, dev, wp);
        v.extend_from_slice(&0u16.to_le_bytes()); // usFlags = MOUSE_MOVE_RELATIVE
        v.extend_from_slice(&0u16.to_le_bytes()); // padding
        v.extend_from_slice(&button_flags.to_le_bytes());
        v.extend_from_slice(&button_data.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes()); // ulRawButtons
        v.extend_from_slice(&dx.to_le_bytes());
        v.extend_from_slice(&dy.to_le_bytes());
        v.extend_from_slice(&extra.to_le_bytes()); // ulExtraInformation
        v
    });
}

fn raw_keyboard(k: &keymap::Key, down: bool, msg: u32) {
    raw_keyboard_extra(k, down, msg, 0);
}

fn raw_keyboard_extra(k: &keymap::Key, down: bool, msg: u32, extra: u32) {
    raw_deliver(1, 6, |dev, wp| {
        let mut v = header(RIM_TYPEKEYBOARD, 40, dev, wp);
        let flags: u16 = (!down) as u16 | if k.ext { 2 } else { 0 };
        v.extend_from_slice(&(k.scan as u16).to_le_bytes());
        v.extend_from_slice(&flags.to_le_bytes());
        v.extend_from_slice(&0u16.to_le_bytes());
        v.extend_from_slice(&(k.vk as u16).to_le_bytes());
        v.extend_from_slice(&msg.to_le_bytes());
        v.extend_from_slice(&extra.to_le_bytes());
        v
    });
}

pub unsafe extern "win64" fn RegisterRawInputDevices(devs: *const RAWINPUTDEVICE, n: u32, size: u32) -> BOOL {
    if devs.is_null() || n == 0 || size as usize != std::mem::size_of::<RAWINPUTDEVICE>() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let tid = crate::teb::thread_id();
    let mut parsed = Vec::with_capacity(n as usize);
    for i in 0..n as usize {
        parsed.push(std::ptr::read_unaligned(devs.add(i)));
    }
    // Validate the full batch atomically before mutating `RAW_REGS`.
    for d in &parsed {
        if d.flags & RIDEV_REMOVE != 0 {
            if d.target != 0
                || (d.flags & RIDEV_NOLEGACY) == RIDEV_NOLEGACY
                || is_exclude(d.flags)
                || (is_page_only(d.flags) && d.usage != 0)
            {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            continue;
        }
        if is_exclude(d.flags) {
            if d.target != 0 {
                set_error(e::INVALID_PARAMETER);
                return FALSE;
            }
            continue;
        }
        if is_page_only(d.flags) && d.usage != 0 {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
        if d.target != 0 && !window::exists(d.target) {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        }
        // Per Microsoft Learn, RIDEV_NOLEGACY (0x30 = RIDEV_EXCLUDE | RIDEV_PAGEONLY) is only
        // valid for legacy keyboard (1, 6) and mouse (1, 2) top-level collections. Test the full
        // composite mask so standalone RIDEV_PAGEONLY (0x20) / RIDEV_EXCLUDE (0x10) are not rejected.
        if (d.flags & RIDEV_NOLEGACY) == RIDEV_NOLEGACY
            && !(d.usage_page == 1 && matches!(d.usage, 2 | 6))
        {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
    }

    // Start the HID backend BEFORE installing the new registrations so:
    // 1. HID registrations without RIDEV_DEVNOTIFY still start IOHIDManager and receive WM_INPUT;
    // 2. initial HID matches delivered during backend startup cannot race ahead of our
    //    RIDEV_DEVNOTIFY initial-arrival replay and announce the same device twice.
    if raw_batch_needs_hid_backend(&parsed) {
        crate::misc::hid::ensure_started();
    }

    let mut newly_devnotify: Vec<(u16, u16, bool)> = Vec::new();
    let mut has_devnotify = false;
    for d in &parsed {
        if (d.flags & RIDEV_REMOVE) == 0 && !is_exclude(d.flags) && (d.flags & RIDEV_DEVNOTIFY) != 0 {
            has_devnotify = true;
            let key = (d.usage_page, d.usage, is_page_only(d.flags));
            if !newly_devnotify.contains(&key) {
                newly_devnotify.push(key);
            }
        }
    }

    let (final_regs, hid_snapshot) = {
        let mut regs = RAW_REGS.lock().unwrap();
        // Lock order is strictly `RAW_REGS` -> `hid::registry()` (`hid.rs` always releases
        // `registry()` before calling into `user32::input`). Recording `max_inst` under
        // `RAW_REGS` ensures any concurrent `hid::device_added` arrival already in
        // `hid_snapshot` is suppressed in `notify_raw_hid_device_change`, while any device
        // added afterwards (`inst > max_inst`) is announced once by the live callback.
        let (hid_snapshot, max_inst) = if has_devnotify {
            crate::misc::hid::devices_with_max_inst()
        } else {
            (Vec::new(), 0)
        };
        for d in &parsed {
            let page_only = is_page_only(d.flags);
            if d.flags & RIDEV_REMOVE != 0 {
                regs.retain(|r| {
                    !(r.page == d.usage_page
                        && is_page_only(r.flags) == page_only
                        && (page_only || r.usage == d.usage))
                });
                log::info!("RegisterRawInputDevices: removed ({},{}) flags={:#x}", d.usage_page, d.usage, d.flags);
                continue;
            }
            regs.retain(|r| {
                !(r.page == d.usage_page
                    && is_page_only(r.flags) == page_only
                    && (page_only || r.usage == d.usage))
            });
            let devnotify_after_inst = if !is_exclude(d.flags) && (d.flags & RIDEV_DEVNOTIFY) != 0 {
                max_inst
            } else {
                0
            };
            regs.push(RawReg {
                page: d.usage_page,
                usage: d.usage,
                flags: d.flags,
                target: d.target,
                tid,
                devnotify_after_inst,
            });
            log::info!("RegisterRawInputDevices: ({},{}) flags={:#x} target={:#x}", d.usage_page, d.usage, d.flags, d.target);
        }
        (regs.clone(), hid_snapshot)
    };

    // Per Microsoft Learn, registering with RIDEV_DEVNOTIFY delivers initial
    // WM_INPUT_DEVICE_CHANGE(GIDC_ARRIVAL) notifications for already-present matching devices.
    if !newly_devnotify.is_empty() {
        let mut present: Vec<(u16, u16, usize)> = vec![
            (1, 2, FAKE_MOUSE_DEVICE),
            (1, 6, FAKE_KEYBOARD_DEVICE),
        ];
        for dev in hid_snapshot {
            if dev.connected() {
                present.push((dev.caps.usage_page, dev.caps.usage, raw_hid_handle(dev.inst)));
            }
        }
        for (page, usage, h_dev) in present {
            let Some(reg) = raw_reg_matches(&final_regs, page, usage) else { continue };
            if (reg.flags & RIDEV_DEVNOTIFY) == 0 {
                continue;
            }
            if !newly_devnotify.contains(&(reg.page, reg.usage, is_page_only(reg.flags))) {
                continue;
            }
            if let Some(target) = raw_devnotify_target(reg) {
                message::post_message(target, wm::INPUT_DEVICE_CHANGE, GIDC_ARRIVAL, h_dev as LPARAM);
            }
        }
    }

    super::cursor::update_state();
    TRUE
}

// Based on Wine 11.23 dlls/win32u/rawinput.c `NtUserGetRegisteredRawInputDevices` (LGPL-2.1-or-later).
pub unsafe extern "win64" fn GetRegisteredRawInputDevices(out: *mut RAWINPUTDEVICE, n: *mut u32, size: u32) -> u32 {
    if n.is_null() || size as usize != std::mem::size_of::<RAWINPUTDEVICE>() {
        set_error(e::INVALID_PARAMETER);
        return u32::MAX;
    }
    let cap = std::ptr::read_unaligned(n) as usize;
    if !out.is_null() && cap == 0 {
        set_error(e::INVALID_PARAMETER);
        return u32::MAX;
    }
    let regs = RAW_REGS.lock().unwrap();
    let count = regs.len();
    std::ptr::write_unaligned(n, count as u32);
    if out.is_null() {
        return 0;
    }
    if cap < count {
        set_error(e::INSUFFICIENT_BUFFER);
        return u32::MAX;
    }
    for (i, r) in regs.iter().enumerate() {
        std::ptr::write_unaligned(
            out.add(i),
            RAWINPUTDEVICE { usage_page: r.page, usage: r.usage, flags: r.flags, target: r.target },
        );
    }
    count as u32
}

pub unsafe extern "win64" fn GetRawInputData(h: usize, cmd: u32, data: *mut u8, size: *mut u32, header_size: u32) -> u32 {
    if header_size as usize != HEADER_SIZE || size.is_null() || (cmd != RID_INPUT && cmd != RID_HEADER) {
        set_error(e::INVALID_PARAMETER);
        return u32::MAX;
    }
    let Some(rec) = raw_fetch(h) else {
        set_error(e::INVALID_PARAMETER);
        return u32::MAX;
    };
    let need = if cmd == RID_HEADER { HEADER_SIZE } else { rec.len() };
    if data.is_null() {
        std::ptr::write_unaligned(size, need as u32);
        return 0;
    }
    if (std::ptr::read_unaligned(size) as usize) < need {
        set_error(e::INSUFFICIENT_BUFFER);
        return u32::MAX;
    }
    std::ptr::copy_nonoverlapping(rec.as_ptr(), data, need);
    need as u32
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RAWINPUTDEVICELIST {
    pub h_device: usize,
    pub dw_type: u32,
}

pub unsafe extern "win64" fn GetRawInputDeviceList(
    list: *mut RAWINPUTDEVICELIST,
    num_devices: *mut u32,
    cb_size: u32,
) -> u32 {
    if num_devices.is_null() || cb_size as usize != std::mem::size_of::<RAWINPUTDEVICELIST>() {
        set_error(e::INVALID_PARAMETER);
        return u32::MAX;
    }
    crate::misc::hid::ensure_started();
    let hid_devs = crate::misc::hid::devices();
    let mut devs = Vec::with_capacity(2 + hid_devs.len());
    devs.push(RAWINPUTDEVICELIST { h_device: FAKE_MOUSE_DEVICE, dw_type: RIM_TYPEMOUSE });
    devs.push(RAWINPUTDEVICELIST { h_device: FAKE_KEYBOARD_DEVICE, dw_type: RIM_TYPEKEYBOARD });
    for d in hid_devs {
        if d.connected() {
            devs.push(RAWINPUTDEVICELIST { h_device: raw_hid_handle(d.inst), dw_type: RIM_TYPEHID });
        }
    }
    let cap = std::ptr::read_unaligned(num_devices) as usize;
    if list.is_null() {
        std::ptr::write_unaligned(num_devices, devs.len() as u32);
        return 0;
    }
    if cap < devs.len() {
        std::ptr::write_unaligned(num_devices, devs.len() as u32);
        set_error(e::INSUFFICIENT_BUFFER);
        return u32::MAX;
    }
    for (i, d) in devs.iter().enumerate() {
        std::ptr::write_unaligned(list.add(i), RAWINPUTDEVICELIST { h_device: d.h_device, dw_type: d.dw_type });
    }
    devs.len() as u32
}

// Based on Wine 11.23 dlls/win32u/rawinput.c `NtUserGetRawInputDeviceInfo`
// and dlls/user32/input.c `GetRawInputDeviceInfoA` (LGPL-2.1-or-later).
unsafe fn raw_device_info_impl(h_device: usize, cmd: u32, data: *mut u8, pcb_size: *mut u32, wide: bool) -> u32 {
    const RIDI_PREPARSEDDATA: u32 = 0x2000_0005;
    const RIDI_DEVICENAME: u32 = 0x2000_0007;
    const RIDI_DEVICEINFO: u32 = 0x2000_000B;
    if pcb_size.is_null() {
        set_error(e::NOACCESS);
        return u32::MAX;
    }
    if cmd != RIDI_PREPARSEDDATA && cmd != RIDI_DEVICENAME && cmd != RIDI_DEVICEINFO {
        set_error(e::INVALID_PARAMETER);
        return u32::MAX;
    }
    let is_mouse = h_device == FAKE_MOUSE_DEVICE;
    let is_kbd = h_device == FAKE_KEYBOARD_DEVICE;
    let hid_dev = if !is_mouse && !is_kbd {
        hid_inst_from_raw_handle(h_device).and_then(crate::misc::hid::device_by_inst)
    } else {
        None
    };
    if !is_mouse && !is_kbd && hid_dev.is_none() {
        set_error(crate::types::err::ERROR_INVALID_HANDLE);
        return u32::MAX;
    }
    let cap = std::ptr::read_unaligned(pcb_size) as usize;
    match cmd {
        RIDI_DEVICENAME => {
            let name: &str = if is_mouse {
                FAKE_MOUSE_PATH
            } else if is_kbd {
                FAKE_KEYBOARD_PATH
            } else {
                hid_dev.as_ref().unwrap().path.as_str()
            };
            let need = if wide { name.encode_utf16().count() + 1 } else { name.len() + 1 };
            std::ptr::write_unaligned(pcb_size, need as u32);
            if data.is_null() {
                return 0;
            }
            if cap < need {
                set_error(e::INSUFFICIENT_BUFFER);
                return u32::MAX;
            }
            if wide {
                crate::strings::write_wide_buf(name, data as *mut u16, cap);
            } else {
                crate::strings::write_ansi_buf(name, data, cap);
            }
            need as u32
        }
        RIDI_DEVICEINFO => {
            // sizeof(RID_DEVICE_INFO) == 32
            const SIZE: usize = 32;
            std::ptr::write_unaligned(pcb_size, SIZE as u32);
            if data.is_null() {
                return 0;
            }
            if cap < SIZE {
                set_error(e::INSUFFICIENT_BUFFER);
                return u32::MAX;
            }
            std::ptr::write_bytes(data, 0, SIZE);
            std::ptr::write_unaligned(data as *mut u32, SIZE as u32);
            if is_mouse {
                std::ptr::write_unaligned(data.add(4) as *mut u32, RIM_TYPEMOUSE);
                std::ptr::write_unaligned(data.add(8) as *mut u32, 1); // dwId
                std::ptr::write_unaligned(data.add(12) as *mut u32, 5); // dwNumberOfButtons
                std::ptr::write_unaligned(data.add(16) as *mut u32, 1000); // dwSampleRate
                std::ptr::write_unaligned(data.add(20) as *mut u32, 1); // fHasHorizontalWheel
            } else if is_kbd {
                std::ptr::write_unaligned(data.add(4) as *mut u32, RIM_TYPEKEYBOARD);
                std::ptr::write_unaligned(data.add(8) as *mut u32, 4); // dwType (enhanced)
                std::ptr::write_unaligned(data.add(16) as *mut u32, 1); // dwKeyboardMode
                std::ptr::write_unaligned(data.add(20) as *mut u32, 12); // dwNumberOfFunctionKeys
                std::ptr::write_unaligned(data.add(24) as *mut u32, 3); // dwNumberOfIndicators
                std::ptr::write_unaligned(data.add(28) as *mut u32, 104); // dwNumberOfKeysTotal
            } else {
                let dev = hid_dev.as_ref().unwrap();
                std::ptr::write_unaligned(data.add(4) as *mut u32, RIM_TYPEHID);
                std::ptr::write_unaligned(data.add(8) as *mut u32, dev.desc.vendor_id as u32);
                std::ptr::write_unaligned(data.add(12) as *mut u32, dev.desc.product_id as u32);
                std::ptr::write_unaligned(data.add(16) as *mut u32, dev.desc.version as u32);
                std::ptr::write_unaligned(data.add(20) as *mut u16, dev.caps.usage_page);
                std::ptr::write_unaligned(data.add(22) as *mut u16, dev.caps.usage);
            }
            SIZE as u32
        }
        RIDI_PREPARSEDDATA => {
            if let Some(dev) = hid_dev.as_ref() {
                let blob = crate::misc::hid::raw_preparsed_bytes(dev);
                let need = blob.len();
                std::ptr::write_unaligned(pcb_size, need as u32);
                if data.is_null() {
                    return 0;
                }
                if cap < need {
                    set_error(e::INSUFFICIENT_BUFFER);
                    return u32::MAX;
                }
                std::ptr::copy_nonoverlapping(blob.as_ptr(), data, need);
                need as u32
            } else {
                std::ptr::write_unaligned(pcb_size, 0);
                0
            }
        }
        _ => unreachable!(),
    }
}

pub unsafe extern "win64" fn GetRawInputDeviceInfoA(
    h_device: usize,
    cmd: u32,
    data: *mut u8,
    pcb_size: *mut u32,
) -> u32 {
    raw_device_info_impl(h_device, cmd, data, pcb_size, false)
}

pub unsafe extern "win64" fn GetRawInputDeviceInfoW(
    h_device: usize,
    cmd: u32,
    data: *mut u8,
    pcb_size: *mut u32,
) -> u32 {
    raw_device_info_impl(h_device, cmd, data, pcb_size, true)
}

pub unsafe extern "win64" fn GetRawInputBuffer(
    _data: *mut u8,
    pcb_size: *mut u32,
    _header_size: u32,
) -> u32 {
    if !pcb_size.is_null() {
        std::ptr::write_unaligned(pcb_size, 0);
    }
    0
}

pub unsafe extern "win64" fn DefRawInputProc(_raw: *mut *mut u8, _n: i32, header_size: u32) -> LRESULT {
    if header_size as usize == HEADER_SIZE { 0 } else { -1 }
}

/// `LASTINPUTINFO`: `{ UINT cbSize; DWORD dwTime; }` (8 bytes).
pub unsafe extern "win64" fn GetLastInputInfo(plii: *mut u8) -> BOOL {
    if plii.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let cb_size = (plii as *const u32).read_unaligned();
    if cb_size != 8 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let raw = LAST_INPUT_TICK.load(Ordering::Acquire);
    let dw_time = if raw != 0 {
        raw as u32
    } else {
        *INITIAL_INPUT_TICK.get_or_init(tick_ms)
    };
    (plii.add(4) as *mut u32).write_unaligned(dw_time);
    TRUE
}

/// Marks a live guest window to receive raw mouse (`(1, 2)`) `WM_INPUT` records
/// (`NtUserMarkWindowForRawMouse`), updating `RAW_REGS` without touching host
/// HID services.
pub(crate) fn mark_window_for_raw_mouse(hwnd: usize) -> NTSTATUS {
    const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as NTSTATUS;
    if hwnd == 0 || hwnd == window::DESKTOP_HWND {
        return STATUS_INVALID_HANDLE;
    }
    let Some(w) = window::get(hwnd) else {
        return STATUS_INVALID_HANDLE;
    };
    if w.data().destroying {
        return STATUS_INVALID_HANDLE;
    }
    let tid = crate::teb::thread_id();
    let mut regs = RAW_REGS.lock().unwrap();
    regs.retain(|r| !(r.page == 1 && r.usage == 2 && !is_page_only(r.flags)));
    regs.push(RawReg {
        page: 1,
        usage: 2,
        flags: 0,
        target: hwnd,
        tid,
        devnotify_after_inst: 0,
    });
    drop(regs);
    super::cursor::update_state();
    0
}

/// Delivers a guest-local synthetic HID injection report (`RIM_TYPEHID`) to any
/// active `RegisterRawInputDevices` listener matching `(usage_page, usage)`.
pub(crate) fn deliver_synthetic_hid_raw(
    device: usize,
    usage_page: u16,
    usage: u16,
    report: &[u8],
) {
    record_last_input(tick_ms());
    let reg = raw_reg_matches(&RAW_REGS.lock().unwrap(), usage_page, usage);
    let Some((target, fg)) = reg.and_then(raw_active_target) else {
        return;
    };
    let wparam = if fg { 0 } else { 1 }; // RIM_INPUT / RIM_INPUTSINK
    let total_size = (HEADER_SIZE + 8 + report.len()) as u32;
    let mut v = header(RIM_TYPEHID, total_size, device, wparam);
    v.extend_from_slice(&(report.len() as u32).to_le_bytes()); // RAWHID.dwSizeHid
    v.extend_from_slice(&1u32.to_le_bytes()); // RAWHID.dwCount
    v.extend_from_slice(report);
    let h = raw_store(v);
    post_input_to(target, wm::INPUT, wparam, h as isize, Vec::new());
}

/// Promotes an active guest pointer contact (`2..=65535`) on the calling thread
/// to a synthesized guest mouse message (`NtUserPromotePointer`).
pub(crate) fn promote_pointer(pointer_id: u32, flags: u32) -> BOOL {
    if !(2..=65535).contains(&pointer_id) || (flags & 0xFF00_0000) != 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let (target, _source, kind, pointer_flags, pixel) = match touch::current_contact_info(pointer_id)
    {
        Ok(info) => info,
        Err(code) => {
            set_error(code);
            return FALSE;
        }
    };
    inject::post_promoted_pointer_mouse(target, pointer_flags, kind, pixel, pointer_id)
}

/// Retrieves a deterministic 16-byte proprietary GUID for an active 32-bit
/// `pointer_id` on the calling thread (`NtUserGetPointerProprietaryId`).
/// Failure sets `ERROR_NO_DATA` (or parameter/access error) without modifying
/// `*out_guid`.
pub(crate) unsafe fn pointer_proprietary_id(pointer_id: u32, out_guid: *mut [u8; 16]) -> BOOL {
    const ERROR_NO_DATA: u32 = 232;
    if out_guid.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !crate::user32::guest::valid(out_guid as usize, 16, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    if pointer_id == 0 {
        set_error(ERROR_NO_DATA);
        return FALSE;
    }
    let (_target, source, kind, _flags, _pixel) = match touch::current_contact_info(pointer_id) {
        Ok(info) => info,
        Err(code) => {
            let err_code = if code == e::INVALID_PARAMETER {
                ERROR_NO_DATA
            } else {
                code
            };
            set_error(err_code);
            return FALSE;
        }
    };
    let mix = |mut z: u64| -> u64 {
        z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let seed = ((source as u64) << 8) ^ (kind as u64) ^ 0x504f_494e_5445_5200;
    let lo = mix(seed);
    let hi = mix(seed ^ 0xa5a5_5a5a_f00d_cafe);
    let mut guid = [0u8; 16];
    guid[0..8].copy_from_slice(&lo.to_le_bytes());
    guid[8..16].copy_from_slice(&hi.to_le_bytes());
    // RFC 4122 version 4 / variant 1 tags so the GUID is always well-formed and non-zero.
    guid[7] = (guid[7] & 0x0F) | 0x40;
    guid[8] = (guid[8] & 0x3F) | 0x80;
    out_guid.write_unaligned(guid);
    TRUE
}

/// Activates a live top-level guest window as the guest foreground window via
/// brokered foreground activation (`NtUserSetBrokeredForeground`), bypassing
/// `LockSetForegroundWindow` within the guest virtual desktop.
pub(crate) unsafe fn set_brokered_foreground(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    if h == 0 || h == window::DESKTOP_HWND {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    {
        let d = w.data();
        if d.destroying || d.parent != 0 || d.message_only {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        }
    }
    let _ = foreground::allow_foreground_activation();
    SetForegroundWindow(hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_input_ring_and_contract() {
        let h = raw_store(header(RIM_TYPEMOUSE, 48, FAKE_MOUSE_DEVICE, 0).into_iter().chain([0u8; 24]).collect());
        unsafe {
            let mut sz = 0u32;
            assert_eq!(GetRawInputData(h, RID_INPUT, std::ptr::null_mut(), &mut sz, 24), 0);
            assert_eq!(sz, 48);
            let mut buf = [0u8; 64];
            let mut cb = 64u32;
            assert_eq!(GetRawInputData(h, RID_INPUT, buf.as_mut_ptr(), &mut cb, 24), 48);
            assert_eq!(u32::from_le_bytes(buf[4..8].try_into().unwrap()), 48);
            let mut small = 16u32;
            assert_eq!(GetRawInputData(h, RID_INPUT, buf.as_mut_ptr(), &mut small, 24), u32::MAX);
            assert_eq!(GetRawInputData(h, RID_INPUT, buf.as_mut_ptr(), &mut cb, 16), u32::MAX);
            assert_eq!(GetRawInputData(h ^ 0x0100_0000, RID_INPUT, buf.as_mut_ptr(), &mut cb, 24), u32::MAX);
        }
    }

    #[test]
    fn key_lparam_and_state() {
        // Synthesize the sync state update path.
        let m = MSG { message: wm::KEYDOWN, wparam: b'A' as usize, lparam: 1 | (0x1E << 16), ..Default::default() };
        on_input_retrieved(&m);
        unsafe { assert!(GetKeyState(b'A' as i32) < 0) };
        let m = MSG { message: wm::KEYUP, wparam: b'A' as usize, lparam: 1 | (0x1E << 16) | (3 << 30), ..Default::default() };
        on_input_retrieved(&m);
        unsafe { assert!(GetKeyState(b'A' as i32) >= 0) };
    }

    #[test]
    fn key_name_text_covers_special_numpad_modifiers_and_printable() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let get_w = |scan: i32, ext: bool, dont_care: bool| -> String {
                let lparam = (scan << 16) | ((ext as i32) << 24) | ((dont_care as i32) << 25);
                let mut buf = [0u16; 32];
                let n = GetKeyNameTextW(lparam, buf.as_mut_ptr(), buf.len() as i32);
                String::from_utf16_lossy(&buf[..n.max(0) as usize])
            };

            // Printable keys: uppercase letters and unshifted digits/punctuation.
            assert_eq!(get_w(0x1E, false, false), "A");
            assert_eq!(get_w(0x02, false, false), "1");
            assert_eq!(get_w(0x0C, false, false), "-");
            assert_eq!(get_w(0x35, false, false), "/");

            // Special, modifier (with bit 25 don't-care), navigation, and numpad keys.
            assert_eq!(get_w(0x01, false, false), "Esc");
            assert_eq!(get_w(0x39, false, false), "Space");
            assert_eq!(get_w(0x1C, false, false), "Enter");
            assert_eq!(get_w(0x1C, true, false), "Num Enter");
            assert_eq!(get_w(0x1D, false, false), "Ctrl");
            assert_eq!(get_w(0x1D, true, false), "Right Ctrl");
            assert_eq!(get_w(0x1D, true, true), "Ctrl");
            assert_eq!(get_w(0x2A, false, false), "Shift");
            assert_eq!(get_w(0x36, false, false), "Right Shift");
            assert_eq!(get_w(0x36, false, true), "Shift");
            assert_eq!(get_w(0x38, true, false), "Right Alt");
            assert_eq!(get_w(0x38, true, true), "Alt");
            assert_eq!(get_w(0x48, true, false), "Up");
            assert_eq!(get_w(0x48, false, false), "Num 8");
            assert_eq!(get_w(0x35, true, false), "Num /");
            assert_eq!(get_w(0x3B, false, false), "F1");
            assert_eq!(get_w(0x58, false, false), "F12");
            assert_eq!(get_w(0x00, false, false), "");

            // Truncation sets ERROR_INSUFFICIENT_BUFFER; full fit clears it.
            let mut tiny = [0u16; 4];
            let n_trunc = GetKeyNameTextW(0x39 << 16, tiny.as_mut_ptr(), tiny.len() as i32);
            assert_eq!(n_trunc, 3);
            assert_eq!(String::from_utf16_lossy(&tiny[..3]), "Spa");
            assert_eq!(crate::teb::last_error(), e::INSUFFICIENT_BUFFER);

            let mut full = [0u16; 16];
            let n_full = GetKeyNameTextW(0x39 << 16, full.as_mut_ptr(), full.len() as i32);
            assert_eq!(n_full, 5);
            assert_eq!(String::from_utf16_lossy(&full[..5]), "Space");
            assert_eq!(crate::teb::last_error(), 0);

            // ANSI wrapper returns matching name.
            let mut ansi = [0u8; 16];
            let na = GetKeyNameTextA((0x48 << 16) | (1 << 24), ansi.as_mut_ptr(), ansi.len() as i32);
            assert_eq!(na, 2);
            assert_eq!(&ansi[..2], b"Up");
            assert_eq!(crate::teb::last_error(), 0);
        }
    }

    #[test]
    fn keyboard_state_and_ascii_wrappers_preserve_unaligned_outputs() {
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut saved = [0u8; 256];
            assert_eq!(GetKeyboardState(saved.as_mut_ptr()), TRUE);
            let mut state = [0u8; 256];
            state[VK_SHIFT as usize] = 0x80;
            state[VK_CAPITAL as usize] = 1;
            let before = async_down(VK_SHIFT);
            assert_eq!(SetKeyboardState(state.as_ptr()), TRUE);
            let shift = GetKeyState(VK_SHIFT as i32);
            let caps = GetKeyState(VK_CAPITAL as i32);
            let after = async_down(VK_SHIFT);
            let mut returned = [0u8; 256];
            GetKeyboardState(returned.as_mut_ptr());
            SetKeyboardState(saved.as_ptr());
            assert_eq!(returned, state);
            assert_eq!((shift, caps), (i16::MIN, 1));
            assert_eq!(before, after);
            assert_eq!(SetKeyboardState(std::ptr::null()), FALSE);
            assert_eq!(GetKeyboardType(0), 4);
            assert_eq!(GetKeyboardType(2), 12);
            assert_eq!(GetKeyboardType(-1), 0);
            assert_eq!(GetKBCodePage(), crate::kernel32::string::GetOEMCP());
            assert_eq!(OemKeyScan(b'A' as u16), 0x0001_001e);
            assert_eq!(OemKeyScan(b'a' as u16), 0x001e);
            let mut storage = [0xa5u8; 4];
            let out = storage.as_mut_ptr().add(1).cast::<u16>();
            state[VK_CAPITAL as usize] = 0;
            crate::macos::keyboard::with_test_layout(None, || {
                assert_eq!(ToAscii(b'A' as u32, 0x1e, state.as_ptr(), out, 4), 1);
                assert_eq!(storage, [0xa5, b'A', 0xa5, 0xa5]);
                assert_eq!(ToAsciiEx(b'A' as u32, 0x801e, state.as_ptr(), out, 0, 0), 0);
                assert_eq!(storage, [0xa5, b'A', 0xa5, 0xa5]);
            });
            let mut gui_bytes = [0xa5u8; 74];
            let gui = gui_bytes.as_mut_ptr().add(1).cast::<GUITHREADINFO>();
            gui.cast::<u32>().write_unaligned(72);
            assert_eq!(GetGUIThreadInfo(0, gui), TRUE);
            assert_eq!((gui_bytes[0], gui_bytes[73]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn to_unicode_non_us_layout_and_fallback() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        *TO_UNICODE_DEAD_KEY.lock().unwrap() = 0;

        // 1. Non-US synthetic layout (AZERTY + German umlaut + AltGr Euro).
        let azerty = crate::macos::keyboard::build_test_uchr(
            &[
                (0x0C, b'a' as u16), // physical Q -> 'a'
                (0x00, b'q' as u16), // physical A -> 'q'
                (0x12, b'&' as u16), // physical 1 -> '&'
                (0x21, 0x00FC),      // physical [ -> 'ü'
            ],
            &[
                (0x0C, b'A' as u16),
                (0x00, b'Q' as u16),
                (0x12, b'1' as u16),
                (0x21, 0x00DC),
            ],
            &[(0x0E, 0x20AC)], // Option/AltGr + E -> '€'
        );
        crate::macos::keyboard::with_test_layout(Some(azerty), || unsafe {
            let mut ks = [0u8; 256];
            let mut buf = [0u16; 8];

            // Unshifted physical Q (VK 'Q') -> 'a'.
            assert_eq!(ToUnicode(b'Q' as u32, 0x10, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 1);
            assert_eq!(buf[0], b'a' as u16);

            // Shifted physical Q -> 'A'.
            ks[VK_SHIFT as usize] = 0x80;
            assert_eq!(ToUnicodeEx(b'Q' as u32, 0x10, ks.as_ptr(), buf.as_mut_ptr(), 8, 0, 0), 1);
            assert_eq!(buf[0], b'A' as u16);

            // Number row: Shift+1 -> '1', unshifted 1 -> '&'.
            assert_eq!(ToUnicode(b'1' as u32, 0x02, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 1);
            assert_eq!(buf[0], b'1' as u16);
            ks[VK_SHIFT as usize] = 0;
            assert_eq!(ToUnicode(b'1' as u32, 0x02, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 1);
            assert_eq!(buf[0], b'&' as u16);

            // Non-ASCII character 'ü' (U+00FC) and CapsLock -> 'Ü' (U+00DC).
            assert_eq!(ToUnicode(0xDB, 0x1A, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 1);
            assert_eq!(buf[0], 0x00FC);
            ks[VK_CAPITAL as usize] = 0x01;
            assert_eq!(ToUnicode(0xDB, 0x1A, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 1);
            assert_eq!(buf[0], 0x00DC);
            ks[VK_CAPITAL as usize] = 0;

            // AltGr (Ctrl+Alt) + E -> '€' (U+20AC).
            ks[VK_CONTROL as usize] = 0x80;
            ks[VK_MENU as usize] = 0x80;
            assert_eq!(ToUnicodeEx(b'E' as u32, 0x12, ks.as_ptr(), buf.as_mut_ptr(), 8, 0, 0), 1);
            assert_eq!(buf[0], 0x20AC);
            ks[VK_CONTROL as usize] = 0;
            ks[VK_MENU as usize] = 0;

            // Non-character keys (F1, Left arrow, key-up high bit) return 0.
            assert_eq!(ToUnicode(0x70, 0x3B, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 0);
            assert_eq!(ToUnicode(0x25, 0x4B, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 0);
            assert_eq!(ToUnicode(b'Q' as u32, 0x8010, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 0);
        });

        // 2. Fallback to US layout table when macOS layout is unavailable.
        crate::macos::keyboard::with_test_layout(None, || unsafe {
            let mut ks = [0u8; 256];
            let mut buf = [0u16; 8];
            assert_eq!(ToUnicode(b'A' as u32, 0x1E, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 1);
            assert_eq!(buf[0], b'a' as u16);
            ks[VK_SHIFT as usize] = 0x80;
            assert_eq!(ToUnicode(b'1' as u32, 0x02, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 1);
            assert_eq!(buf[0], b'!' as u16);
            ks[VK_SHIFT as usize] = 0;
            ks[VK_CONTROL as usize] = 0x80;
            assert_eq!(ToUnicode(b'C' as u32, 0x2E, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 1);
            assert_eq!(buf[0], 0x03);
        });
    }

    #[test]
    fn to_unicode_dead_key_state_hygiene() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        *TO_UNICODE_DEAD_KEY.lock().unwrap() = 0;
        unsafe {
            let mut ks = [0u8; 256];
            let mut buf = [0u16; 8];

            // Probe with wFlags = 0x4 (do not change keyboard state): if the host
            // layout has a dead key on Option+E (standard US/ABC/etc.), verify
            // that wFlags=0x4 leaves TO_UNICODE_DEAD_KEY == 0 while wFlags=0
            // sets it and composes cleanly.
            ks[VK_MENU as usize] = 0x80;
            let peek = ToUnicode(b'E' as u32, 0x12, ks.as_ptr(), buf.as_mut_ptr(), 8, 0x0004);
            assert_eq!(*TO_UNICODE_DEAD_KEY.lock().unwrap(), 0, "wFlags=0x4 must not mutate dead-key state");

            if peek == -1 {
                // Real dead key (e.g., acute accent on US/ABC layout).
                assert_eq!(ToUnicode(b'E' as u32, 0x12, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), -1);
                assert_ne!(*TO_UNICODE_DEAD_KEY.lock().unwrap(), 0);
                let saved = *TO_UNICODE_DEAD_KEY.lock().unwrap();

                // Pressing Shift alone must not clobber dead-key state.
                ks[VK_MENU as usize] = 0;
                ks[VK_SHIFT as usize] = 0x80;
                assert_eq!(ToUnicode(VK_SHIFT as u32, 0x2A, ks.as_ptr(), buf.as_mut_ptr(), 8, 0), 0);
                assert_eq!(*TO_UNICODE_DEAD_KEY.lock().unwrap(), saved);

                // Peeking 'E' with wFlags=0x4 must not consume dead-key state.
                let n_peek = ToUnicode(b'E' as u32, 0x12, ks.as_ptr(), buf.as_mut_ptr(), 8, 0x0004);
                assert_eq!(n_peek, 1);
                assert_eq!(*TO_UNICODE_DEAD_KEY.lock().unwrap(), saved);

                // Actually translating Shift+'E' consumes dead-key state and composes ('É').
                let n = ToUnicode(b'E' as u32, 0x12, ks.as_ptr(), buf.as_mut_ptr(), 8, 0);
                assert_eq!(n, 1);
                assert_eq!(buf[0], 'É' as u16);
                assert_eq!(*TO_UNICODE_DEAD_KEY.lock().unwrap(), 0);
            }
            *TO_UNICODE_DEAD_KEY.lock().unwrap() = 0;
        }
    }

    #[test]
    fn low_level_keyboard_and_mouse_hooks_suppress_and_deliver() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        static SEEN_KBD: Mutex<Vec<(WPARAM, u32, u32, u32)>> = Mutex::new(Vec::new());
        static SEEN_MOUSE: Mutex<Vec<(WPARAM, POINT, u32)>> = Mutex::new(Vec::new());

        unsafe extern "win64" fn kbd_ll(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            let ks = (lparam as *const super::misc::KBDLLHOOKSTRUCT).read_unaligned();
            SEEN_KBD.lock().unwrap().push((wparam, ks.vk_code, ks.scan_code, ks.flags));
            if code >= 0 && ks.vk_code == b'X' as u32 {
                return 1; // suppress 'X'
            }
            super::misc::CallNextHookEx(0, code, wparam, lparam)
        }

        unsafe extern "win64" fn mouse_ll(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            let ms = (lparam as *const super::misc::MSLLHOOKSTRUCT).read_unaligned();
            SEEN_MOUSE.lock().unwrap().push((wparam, ms.pt, ms.mouse_data));
            if code >= 0 && wparam as u32 == wm::RBUTTONDOWN {
                return 1; // suppress right button down
            }
            super::misc::CallNextHookEx(0, code, wparam, lparam)
        }

        std::thread::spawn(|| unsafe {
            SEEN_KBD.lock().unwrap().clear();
            SEEN_MOUSE.lock().unwrap().clear();

            let cls = crate::strings::to_wide_z("LLHookInputTestCls");
            let wc = super::class::WNDCLASSEX {
                cb_size: std::mem::size_of::<super::class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: super::WNDPROC_HANDLE_DEF_WINDOW_W,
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
            let _ = super::class::RegisterClassExW(&wc);
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                200,
                200,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            set_focus(hwnd as usize);

            let h_k = super::misc::SetWindowsHookExW(
                super::misc::WH_KEYBOARD_LL,
                kbd_ll as *const () as usize,
                std::ptr::null_mut(),
                0,
            );
            let h_m = super::misc::SetWindowsHookExW(
                super::misc::WH_MOUSE_LL,
                mouse_ll as *const () as usize,
                std::ptr::null_mut(),
                0,
            );
            assert_ne!(h_k, 0);
            assert_ne!(h_m, 0);

            // 'X' (mac 0x07) is suppressed; 'A' (mac 0x00) is delivered.
            native_key(NativeKey { mac: 0x07, down: true, repeat: false, chars: vec![b'x' as u16] });
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            let mut m = MSG::default();
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::KEYFIRST, wm::KEYLAST, message::PM_REMOVE), TRUE);
            assert_eq!(m.message, wm::KEYDOWN);
            assert_eq!(m.wparam, b'A' as usize);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::KEYFIRST, wm::KEYLAST, message::PM_REMOVE), FALSE);
            {
                let ks = SEEN_KBD.lock().unwrap().clone();
                assert_eq!(ks.len(), 2);
                assert_eq!(ks[0], (wm::KEYDOWN as WPARAM, b'X' as u32, 0x2D, 0));
                assert_eq!(ks[1], (wm::KEYDOWN as WPARAM, b'A' as u32, 0x1E, 0));
            }

            // Right button down is suppressed; left button down is delivered.
            native_mouse(NativeMouse::Button {
                hwnd: hwnd as usize,
                client: Some(POINT { x: 10, y: 20 }),
                screen: POINT { x: 110, y: 120 },
                button: MouseButton::Right,
                down: true,
                clicks: 1,
            });
            native_mouse(NativeMouse::Button {
                hwnd: hwnd as usize,
                client: Some(POINT { x: 15, y: 25 }),
                screen: POINT { x: 115, y: 125 },
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            });
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::MOUSEFIRST, wm::MOUSELAST, message::PM_REMOVE), TRUE);
            assert_eq!(m.message, wm::LBUTTONDOWN);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::MOUSEFIRST, wm::MOUSELAST, message::PM_REMOVE), FALSE);
            {
                let ms = SEEN_MOUSE.lock().unwrap().clone();
                assert_eq!(ms.len(), 2);
                assert_eq!(ms[0], (wm::RBUTTONDOWN as WPARAM, POINT { x: 110, y: 120 }, 0));
                assert_eq!(ms[1], (wm::LBUTTONDOWN as WPARAM, POINT { x: 115, y: 125 }, 0));
            }

            assert_eq!(super::misc::UnhookWindowsHookEx(h_k), TRUE);
            assert_eq!(super::misc::UnhookWindowsHookEx(h_m), TRUE);
            release_all_keys();
            let _ = window::DestroyWindow(hwnd);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn raw_input_nolegacy_suppresses_legacy_messages_and_keeps_wm_input() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = crate::strings::to_wide_z("RawNoLegacyTestWnd");
            let wc = super::class::WNDCLASSEX {
                cb_size: std::mem::size_of::<super::class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: super::WNDPROC_HANDLE_DEF_WINDOW_W,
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
            let _ = super::class::RegisterClassExW(&wc);
            let hwnd = window::CreateWindowExW(
                0, cls.as_ptr(), std::ptr::null(), ws::POPUP | ws::VISIBLE,
                0, 0, 200, 200, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            APP_ACTIVE.store(true, Ordering::Release);
            SetFocus(hwnd);
            ACTIVE.store(hwnd as usize, Ordering::Release);

            // RIDEV_NOLEGACY (0x30) on a non-legacy usage (e.g. gamepad 1,5) must fail with INVALID_PARAMETER.
            let bad = RAWINPUTDEVICE { usage_page: 1, usage: 5, flags: RIDEV_NOLEGACY, target: hwnd as usize };
            assert_eq!(RegisterRawInputDevices(&bad, 1, 16), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // Standalone RIDEV_PAGEONLY (0x20) and RIDEV_EXCLUDE (0x10) overlap RIDEV_NOLEGACY's
            // bits and must NOT be rejected as RIDEV_NOLEGACY or suppress legacy messages.
            const RIDEV_EXCLUDE: u32 = 0x0000_0010;
            const RIDEV_PAGEONLY: u32 = 0x0000_0020;
            let page_only_batch = [
                RAWINPUTDEVICE { usage_page: 1, usage: 0, flags: RIDEV_PAGEONLY, target: hwnd as usize },
                RAWINPUTDEVICE { usage_page: 1, usage: 5, flags: RIDEV_EXCLUDE, target: 0 },
            ];
            assert_eq!(RegisterRawInputDevices(page_only_batch.as_ptr(), 2, 16), TRUE);
            assert!(!raw_nolegacy_active(1, 2));
            assert!(!raw_nolegacy_active(1, 6));
            let rem_page = [
                RAWINPUTDEVICE { usage_page: 1, usage: 0, flags: RIDEV_REMOVE, target: 0 },
                RAWINPUTDEVICE { usage_page: 1, usage: 5, flags: RIDEV_REMOVE, target: 0 },
            ];
            assert_eq!(RegisterRawInputDevices(rem_page.as_ptr(), 2, 16), TRUE);

            // Register mouse (1,2) and keyboard (1,6) with RIDEV_NOLEGACY.
            let devs = [
                RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_NOLEGACY, target: hwnd as usize },
                RAWINPUTDEVICE { usage_page: 1, usage: 6, flags: RIDEV_NOLEGACY, target: hwnd as usize },
            ];
            assert_eq!(RegisterRawInputDevices(devs.as_ptr(), 2, 16), TRUE);

            // Key press: WM_INPUT delivered, WM_KEYDOWN suppressed, async state updated.
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            let mut m = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE),
                TRUE,
                "WM_INPUT must still arrive under RIDEV_NOLEGACY"
            );
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::KEYFIRST, wm::KEYLAST, message::PM_REMOVE),
                FALSE,
                "WM_KEYDOWN must be suppressed under RIDEV_NOLEGACY"
            );
            assert!(GetAsyncKeyState(b'A' as i32) < 0);

            // Mouse button: WM_INPUT delivered, WM_LBUTTONDOWN suppressed.
            native_mouse(NativeMouse::Button {
                hwnd: hwnd as usize,
                client: Some(POINT { x: 10, y: 10 }),
                screen: POINT { x: 10, y: 10 },
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            });
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE),
                TRUE,
                "mouse WM_INPUT must still arrive under RIDEV_NOLEGACY"
            );
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::MOUSEFIRST, wm::MOUSELAST, message::PM_REMOVE),
                FALSE,
                "WM_LBUTTONDOWN must be suppressed under RIDEV_NOLEGACY"
            );

            // Remove registrations -> legacy messages flow again.
            let rem = [
                RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_REMOVE, target: 0 },
                RAWINPUTDEVICE { usage_page: 1, usage: 6, flags: RIDEV_REMOVE, target: 0 },
            ];
            assert_eq!(RegisterRawInputDevices(rem.as_ptr(), 2, 16), TRUE);
            release_all_keys();
            let _ = window::DestroyWindow(hwnd);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn deferred_low_level_hooks_fire_under_ridev_nolegacy_and_once_without_it() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            static KB_LL_EVENTS: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
            static MS_LL_EVENTS: Mutex<Vec<(u32, i32, i32, u32)>> = Mutex::new(Vec::new());

            unsafe extern "win64" fn kb_ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
                if code >= 0 && lp != 0 {
                    let ks = (lp as *const super::super::misc::KBDLLHOOKSTRUCT).read_unaligned();
                    KB_LL_EVENTS.lock().unwrap().push((wp as u32, ks.vk_code));
                }
                super::super::misc::CallNextHookEx(0, code, wp, lp)
            }
            unsafe extern "win64" fn ms_ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
                if code >= 0 && lp != 0 {
                    let ms = (lp as *const super::super::misc::MSLLHOOKSTRUCT).read_unaligned();
                    MS_LL_EVENTS
                        .lock()
                        .unwrap()
                        .push((wp as u32, ms.pt.x, ms.pt.y, ms.mouse_data));
                }
                super::super::misc::CallNextHookEx(0, code, wp, lp)
            }

            KB_LL_EVENTS.lock().unwrap().clear();
            MS_LL_EVENTS.lock().unwrap().clear();

            let cls = crate::strings::to_wide_z("DeferredLlNoLegacyWnd");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(defproc::DefWindowProcW),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                0,
                0,
                200,
                200,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            set_active_window(hwnd as usize, false);
            set_focus(hwnd as usize);

            let h_kb = super::super::misc::SetWindowsHookExW(
                super::super::misc::WH_KEYBOARD_LL,
                kb_ll_proc as *const () as usize,
                std::ptr::null_mut(),
                0,
            );
            let h_ms = super::super::misc::SetWindowsHookExW(
                super::super::misc::WH_MOUSE_LL,
                ms_ll_proc as *const () as usize,
                std::ptr::null_mut(),
                0,
            );
            assert_ne!(h_kb, 0);
            assert_ne!(h_ms, 0);

            // Register both mouse and keyboard with RIDEV_NOLEGACY.
            let devs = [
                RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_NOLEGACY, target: hwnd as usize },
                RAWINPUTDEVICE { usage_page: 1, usage: 6, flags: RIDEV_NOLEGACY, target: hwnd as usize },
            ];
            assert_eq!(RegisterRawInputDevices(devs.as_ptr(), 2, 16), TRUE);

            // Simulate AppKit main thread where guest hooks cannot execute inline.
            super::super::misc::tests::set_force_defer_guest_hooks(true);
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            native_key(NativeKey { mac: 0x00, down: false, repeat: false, chars: Vec::new() });
            native_mouse(NativeMouse::Move {
                hwnd: hwnd as usize,
                client: Some(POINT { x: 12, y: 34 }),
                screen: POINT { x: 12, y: 34 },
                dx: 5.0,
                dy: -3.0,
            });
            native_mouse(NativeMouse::Button {
                hwnd: hwnd as usize,
                client: Some(POINT { x: 12, y: 34 }),
                screen: POINT { x: 12, y: 34 },
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            });
            native_mouse(NativeMouse::Wheel {
                screen: POINT { x: 12, y: 34 },
                delta: 120,
                horizontal: false,
            });
            // Hooks must NOT have fired synchronously on the simulated AppKit thread.
            assert!(KB_LL_EVENTS.lock().unwrap().is_empty());
            assert!(MS_LL_EVENTS.lock().unwrap().is_empty());
            super::super::misc::tests::set_force_defer_guest_hooks(false);

            // Pump on the Win32 thread: WM_INPUT arrives, legacy messages stay suppressed,
            // and all deferred WH_KEYBOARD_LL and WH_MOUSE_LL callbacks fire.
            let mut m = MSG::default();
            let mut raw_count = 0usize;
            while message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE) != 0 {
                raw_count += 1;
            }
            assert!(raw_count >= 4, "expected WM_INPUT messages under RIDEV_NOLEGACY, got {raw_count}");
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::KEYFIRST, wm::KEYLAST, message::PM_REMOVE), FALSE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::MOUSEFIRST, wm::MOUSELAST, message::PM_REMOVE), FALSE);

            assert_eq!(
                KB_LL_EVENTS.lock().unwrap().clone(),
                vec![(wm::KEYDOWN, b'A' as u32), (wm::KEYUP, b'A' as u32)],
                "deferred WH_KEYBOARD_LL must fire under RIDEV_NOLEGACY"
            );
            assert_eq!(
                MS_LL_EVENTS.lock().unwrap().clone(),
                vec![
                    (wm::MOUSEMOVE, 12, 34, 0),
                    (wm::LBUTTONDOWN, 12, 34, 0),
                    (wm::MOUSEWHEEL, 12, 34, (120u16 as u32) << 16),
                ],
                "deferred WH_MOUSE_LL must fire under RIDEV_NOLEGACY"
            );

            // Without RIDEV_NOLEGACY, deferred hooks on the legacy path must fire exactly once (no duplicates).
            let rem = [
                RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_REMOVE, target: 0 },
                RAWINPUTDEVICE { usage_page: 1, usage: 6, flags: RIDEV_REMOVE, target: 0 },
            ];
            assert_eq!(RegisterRawInputDevices(rem.as_ptr(), 2, 16), TRUE);
            KB_LL_EVENTS.lock().unwrap().clear();
            MS_LL_EVENTS.lock().unwrap().clear();
            super::super::misc::tests::set_force_defer_guest_hooks(true);
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            native_mouse(NativeMouse::Button {
                hwnd: hwnd as usize,
                client: Some(POINT { x: 20, y: 25 }),
                screen: POINT { x: 20, y: 25 },
                button: MouseButton::Right,
                down: true,
                clicks: 1,
            });
            super::super::misc::tests::set_force_defer_guest_hooks(false);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::KEYFIRST, wm::KEYLAST, message::PM_REMOVE), TRUE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::MOUSEFIRST, wm::MOUSELAST, message::PM_REMOVE), TRUE);
            assert_eq!(KB_LL_EVENTS.lock().unwrap().clone(), vec![(wm::KEYDOWN, b'A' as u32)]);
            assert_eq!(MS_LL_EVENTS.lock().unwrap().clone(), vec![(wm::RBUTTONDOWN, 20, 25, 0)]);

            assert_eq!(super::super::misc::UnhookWindowsHookEx(h_kb), TRUE);
            assert_eq!(super::super::misc::UnhookWindowsHookEx(h_ms), TRUE);
            release_all_keys();
            let _ = window::DestroyWindow(hwnd);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn ridev_nohotkeys_disables_hotkey_interception_and_delivers_raw_keydown() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = crate::strings::to_wide_z("RawNoHotkeysTestWnd");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(defproc::DefWindowProcW),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                0,
                0,
                200,
                200,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            set_active_window(hwnd as usize, false);
            set_focus(hwnd as usize);

            // Register Ctrl+A as a hotkey.
            assert_eq!(
                super::super::misc::RegisterHotKey(hwnd, 55, 0x0002 /* MOD_CONTROL */, b'A' as u32),
                TRUE
            );

            // Register raw keyboard with RIDEV_NOHOTKEYS | RIDEV_NOLEGACY.
            let dev = RAWINPUTDEVICE {
                usage_page: 1,
                usage: 6,
                flags: RIDEV_NOHOTKEYS | RIDEV_NOLEGACY,
                target: hwnd as usize,
            };
            assert_eq!(RegisterRawInputDevices(&dev, 1, 16), TRUE);

            // Press and release Ctrl+A: hotkey must NOT fire, and raw input must receive BOTH
            // keydown and keyup for 'A' (not just an orphaned keyup).
            native_key(NativeKey { mac: 0x3B, down: true, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            native_key(NativeKey { mac: 0x00, down: false, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x3B, down: false, repeat: false, chars: Vec::new() });
            release_all_keys();

            let mut m = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::HOTKEY, wm::HOTKEY, message::PM_REMOVE),
                FALSE,
                "RIDEV_NOHOTKEYS must disable WM_HOTKEY interception"
            );

            // Inspect WM_INPUT records for 'A' (VK 0x41): both make (flags & 1 == 0) and break (flags & 1 == 1).
            let mut a_events: Vec<(u16, u32)> = Vec::new();
            while message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE) != 0 {
                let mut buf = [0u8; 64];
                let mut sz = buf.len() as u32;
                let got = GetRawInputData(
                    m.lparam as usize,
                    RID_INPUT,
                    buf.as_mut_ptr(),
                    &mut sz,
                    HEADER_SIZE as u32,
                );
                assert_eq!(got, 40);
                let flags = u16::from_le_bytes([buf[26], buf[27]]);
                let vk = u16::from_le_bytes([buf[30], buf[31]]);
                let msg = u32::from_le_bytes([buf[32], buf[33], buf[34], buf[35]]);
                if vk == b'A' as u16 {
                    a_events.push((flags, msg));
                }
            }
            assert_eq!(
                a_events,
                vec![(0, wm::KEYDOWN), (1, wm::KEYUP)],
                "raw keyboard consumer must receive both keydown and keyup under RIDEV_NOHOTKEYS"
            );

            // Removing the raw keyboard registration restores normal hotkey interception.
            let rem = RAWINPUTDEVICE { usage_page: 1, usage: 6, flags: RIDEV_REMOVE, target: 0 };
            assert_eq!(RegisterRawInputDevices(&rem, 1, 16), TRUE);
            native_key(NativeKey { mac: 0x3B, down: true, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            release_all_keys();
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::HOTKEY, wm::HOTKEY, message::PM_REMOVE),
                TRUE,
                "removing RIDEV_NOHOTKEYS registration must restore WM_HOTKEY"
            );
            assert_eq!(m.wparam, 55);

            assert_eq!(super::super::misc::UnregisterHotKey(hwnd, 55), TRUE);
            let _ = window::DestroyWindow(hwnd);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn deferred_keyboard_ll_hook_suppresses_or_allows_registered_hotkey() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            static SUPPRESS_A: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(true);
            static SEEN_VKS: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());

            unsafe extern "win64" fn hotkey_ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
                if code >= 0 && lp != 0 {
                    let ks = (lp as *const super::super::misc::KBDLLHOOKSTRUCT).read_unaligned();
                    SEEN_VKS.lock().unwrap().push((wp as u32, ks.vk_code));
                    if ks.vk_code == b'A' as u32 && SUPPRESS_A.load(Ordering::Acquire) {
                        return 1;
                    }
                }
                super::super::misc::CallNextHookEx(0, code, wp, lp)
            }

            SEEN_VKS.lock().unwrap().clear();
            let cls = crate::strings::to_wide_z("DeferredHotkeyLlWnd");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(defproc::DefWindowProcW),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                0,
                0,
                200,
                200,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            set_active_window(hwnd as usize, false);
            set_focus(hwnd as usize);

            let h_kb = super::super::misc::SetWindowsHookExW(
                super::super::misc::WH_KEYBOARD_LL,
                hotkey_ll_proc as *const () as usize,
                std::ptr::null_mut(),
                0,
            );
            assert_ne!(h_kb, 0);
            assert_eq!(
                super::super::misc::RegisterHotKey(hwnd, 77, 0x0002 /* MOD_CONTROL */, b'A' as u32),
                TRUE
            );

            // 1. Suppressing WH_KEYBOARD_LL hook on deferred AppKit path must prevent WM_HOTKEY.
            SUPPRESS_A.store(true, Ordering::Release);
            super::super::misc::tests::set_force_defer_guest_hooks(true);
            native_key(NativeKey { mac: 0x3B, down: true, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            native_key(NativeKey { mac: 0x00, down: false, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x3B, down: false, repeat: false, chars: Vec::new() });
            assert!(SEEN_VKS.lock().unwrap().is_empty(), "hook must remain deferred on AppKit thread");
            super::super::misc::tests::set_force_defer_guest_hooks(false);
            release_all_keys();

            let mut m = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::HOTKEY, wm::HOTKEY, message::PM_REMOVE),
                FALSE,
                "deferred WH_KEYBOARD_LL returning nonzero must suppress WM_HOTKEY"
            );
            assert!(
                SEEN_VKS.lock().unwrap().contains(&(wm::KEYDOWN, b'A' as u32)),
                "deferred WH_KEYBOARD_LL must have observed the hotkey keydown"
            );

            // 2. Allowing WH_KEYBOARD_LL hook on deferred AppKit path must deliver WM_HOTKEY.
            SEEN_VKS.lock().unwrap().clear();
            SUPPRESS_A.store(false, Ordering::Release);
            super::super::misc::tests::set_force_defer_guest_hooks(true);
            native_key(NativeKey { mac: 0x3B, down: true, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            native_key(NativeKey { mac: 0x00, down: false, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x3B, down: false, repeat: false, chars: Vec::new() });
            super::super::misc::tests::set_force_defer_guest_hooks(false);
            release_all_keys();

            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::HOTKEY, wm::HOTKEY, message::PM_REMOVE),
                TRUE,
                "deferred WH_KEYBOARD_LL returning 0 must allow WM_HOTKEY delivery"
            );
            assert_eq!(m.wparam, 77);

            assert_eq!(super::super::misc::UnregisterHotKey(hwnd, 77), TRUE);
            assert_eq!(super::super::misc::UnhookWindowsHookEx(h_kb), TRUE);
            let _ = window::DestroyWindow(hwnd);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn hotkey_interception_preserves_raw_keyboard_keydown_direct_and_deferred() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            static SUPPRESS_A: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);

            unsafe extern "win64" fn raw_hotkey_ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
                if code >= 0 && lp != 0 {
                    let ks = (lp as *const super::super::misc::KBDLLHOOKSTRUCT).read_unaligned();
                    if ks.vk_code == b'A' as u32 && SUPPRESS_A.load(Ordering::Acquire) {
                        return 1;
                    }
                }
                super::super::misc::CallNextHookEx(0, code, wp, lp)
            }

            let cls = crate::strings::to_wide_z("RawHotkeyPreserveWnd");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(defproc::DefWindowProcW),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                0,
                0,
                200,
                200,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            set_active_window(hwnd as usize, false);
            set_focus(hwnd as usize);

            // Register foreground raw keyboard WITHOUT RIDEV_NOHOTKEYS, plus Ctrl+A hotkey.
            let dev = RAWINPUTDEVICE {
                usage_page: 1,
                usage: 6,
                flags: 0,
                target: hwnd as usize,
            };
            assert_eq!(RegisterRawInputDevices(&dev, 1, 16), TRUE);
            assert_eq!(
                super::super::misc::RegisterHotKey(hwnd, 88, 0x0002 /* MOD_CONTROL */, b'A' as u32),
                TRUE
            );

            let drain_raw_a = |hwnd: HWND| -> Vec<(u16, u32)> {
                let mut m = MSG::default();
                let mut events = Vec::new();
                while message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE) != 0 {
                    let mut buf = [0u8; 64];
                    let mut sz = buf.len() as u32;
                    let got = GetRawInputData(
                        m.lparam as usize,
                        RID_INPUT,
                        buf.as_mut_ptr(),
                        &mut sz,
                        HEADER_SIZE as u32,
                    );
                    assert_eq!(got, 40);
                    let flags = u16::from_le_bytes([buf[26], buf[27]]);
                    let vk = u16::from_le_bytes([buf[30], buf[31]]);
                    let msg = u32::from_le_bytes([buf[32], buf[33], buf[34], buf[35]]);
                    if vk == b'A' as u16 {
                        events.push((flags, msg));
                    }
                }
                events
            };

            // 1. Direct hotkey interception: delivers WM_HOTKEY, consumes legacy WM_KEYDOWN for 'A',
            //    and still delivers BOTH make and break WM_INPUT records for 'A'.
            native_key(NativeKey { mac: 0x3B, down: true, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            native_key(NativeKey { mac: 0x00, down: false, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x3B, down: false, repeat: false, chars: Vec::new() });
            release_all_keys();

            let mut m = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::HOTKEY, wm::HOTKEY, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(m.wparam, 88);
            let mut legacy_a_down = false;
            while message::PeekMessageW(&mut m, hwnd, wm::KEYDOWN, wm::KEYDOWN, message::PM_REMOVE) != 0 {
                if m.wparam == b'A' as usize {
                    legacy_a_down = true;
                }
            }
            assert!(!legacy_a_down, "hotkey interception must still consume legacy WM_KEYDOWN");
            assert_eq!(
                drain_raw_a(hwnd),
                vec![(0, wm::KEYDOWN), (1, wm::KEYUP)],
                "raw keyboard consumer must receive both make and break when a hotkey intercepts keydown"
            );

            // 2. Deferred WH_KEYBOARD_LL hotkey path: when allowed, delivers both WM_INPUT make and WM_HOTKEY;
            //    when suppressed, blocks both WM_INPUT make and WM_HOTKEY.
            let h_kb = super::super::misc::SetWindowsHookExW(
                super::super::misc::WH_KEYBOARD_LL,
                raw_hotkey_ll_proc as *const () as usize,
                std::ptr::null_mut(),
                0,
            );
            assert_ne!(h_kb, 0);

            SUPPRESS_A.store(false, Ordering::Release);
            super::super::misc::tests::set_force_defer_guest_hooks(true);
            native_key(NativeKey { mac: 0x3B, down: true, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            native_key(NativeKey { mac: 0x00, down: false, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x3B, down: false, repeat: false, chars: Vec::new() });
            super::super::misc::tests::set_force_defer_guest_hooks(false);
            release_all_keys();

            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::HOTKEY, wm::HOTKEY, message::PM_REMOVE),
                TRUE,
                "allowed deferred WH_KEYBOARD_LL must deliver WM_HOTKEY"
            );
            let deferred_allowed = drain_raw_a(hwnd);
            assert!(
                deferred_allowed.contains(&(0, wm::KEYDOWN)) && deferred_allowed.contains(&(1, wm::KEYUP)),
                "allowed deferred WH_KEYBOARD_LL must deliver both make and break raw records, got {deferred_allowed:?}"
            );

            SUPPRESS_A.store(true, Ordering::Release);
            super::super::misc::tests::set_force_defer_guest_hooks(true);
            native_key(NativeKey { mac: 0x3B, down: true, repeat: false, chars: Vec::new() });
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            super::super::misc::tests::set_force_defer_guest_hooks(false);
            release_all_keys();

            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::HOTKEY, wm::HOTKEY, message::PM_REMOVE),
                FALSE,
                "suppressing deferred WH_KEYBOARD_LL must block WM_HOTKEY"
            );
            let deferred_suppressed = drain_raw_a(hwnd);
            assert!(
                !deferred_suppressed.contains(&(0, wm::KEYDOWN)),
                "suppressing deferred WH_KEYBOARD_LL must block raw keydown, got {deferred_suppressed:?}"
            );

            let rem = RAWINPUTDEVICE { usage_page: 1, usage: 6, flags: RIDEV_REMOVE, target: 0 };
            assert_eq!(RegisterRawInputDevices(&rem, 1, 16), TRUE);
            assert_eq!(super::super::misc::UnregisterHotKey(hwnd, 88), TRUE);
            assert_eq!(super::super::misc::UnhookWindowsHookEx(h_kb), TRUE);
            let _ = window::DestroyWindow(hwnd);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn raw_input_nolegacy_delivers_to_registered_target_when_another_app_window_is_active() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = crate::strings::to_wide_z("RawMultiWinNoLegacyCls");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(defproc::DefWindowProcW),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);
            let hwnd_a = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                0,
                0,
                200,
                200,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let hwnd_b = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                0,
                0,
                200,
                200,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hwnd_a.is_null() && !hwnd_b.is_null());

            // Register keyboard + mouse with RIDEV_NOLEGACY targeting window A (no RIDEV_INPUTSINK).
            let devs = [
                RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_NOLEGACY, target: hwnd_a as usize },
                RAWINPUTDEVICE { usage_page: 1, usage: 6, flags: RIDEV_NOLEGACY, target: hwnd_a as usize },
            ];
            assert_eq!(RegisterRawInputDevices(devs.as_ptr(), 2, 16), TRUE);

            // Activate independent window B in the same application.
            set_active_window(hwnd_b as usize, false);
            set_focus(hwnd_b as usize);

            // Keyboard + mouse events must still deliver WM_INPUT to target A (not drop input)
            // while suppressing legacy messages on window B.
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            native_mouse(NativeMouse::Button {
                hwnd: hwnd_b as usize,
                client: Some(POINT { x: 10, y: 10 }),
                screen: POINT { x: 10, y: 10 },
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            });

            let mut m = MSG::default();
            let mut raw_a = 0usize;
            while message::PeekMessageW(&mut m, hwnd_a, wm::INPUT, wm::INPUT, message::PM_REMOVE) != 0 {
                assert_eq!(m.wparam, 0, "expected foreground RIM_INPUT delivery");
                raw_a += 1;
            }
            assert_eq!(raw_a, 2, "window A must receive both keyboard and mouse WM_INPUT while B is active");
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd_b, wm::KEYFIRST, wm::KEYLAST, message::PM_REMOVE),
                FALSE
            );
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd_b, wm::MOUSEFIRST, wm::MOUSELAST, message::PM_REMOVE),
                FALSE
            );

            // Once target A is destroyed, legacy delivery to active window B must resume
            // rather than dropping both raw and legacy input.
            assert_eq!(window::DestroyWindow(hwnd_a), TRUE);
            release_all_keys();
            native_key(NativeKey { mac: 0x00, down: true, repeat: false, chars: vec![b'a' as u16] });
            native_mouse(NativeMouse::Button {
                hwnd: hwnd_b as usize,
                client: Some(POINT { x: 10, y: 10 }),
                screen: POINT { x: 10, y: 10 },
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            });
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd_b, wm::KEYFIRST, wm::KEYLAST, message::PM_REMOVE),
                TRUE,
                "legacy keyboard input must not be suppressed when raw target A is gone"
            );
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd_b, wm::MOUSEFIRST, wm::MOUSELAST, message::PM_REMOVE),
                TRUE,
                "legacy mouse input must not be suppressed when raw target A is gone"
            );

            let rem = [
                RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_REMOVE, target: 0 },
                RAWINPUTDEVICE { usage_page: 1, usage: 6, flags: RIDEV_REMOVE, target: 0 },
            ];
            assert_eq!(RegisterRawInputDevices(rem.as_ptr(), 2, 16), TRUE);
            release_all_keys();
            let _ = window::DestroyWindow(hwnd_b);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn get_last_input_info_tracks_input_ticks_and_validates_size() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(GetLastInputInfo(std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let mut bad = [0u8; 8];
            (bad.as_mut_ptr() as *mut u32).write_unaligned(4);
            assert_eq!(GetLastInputInfo(bad.as_mut_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // Unaligned 8-byte LASTINPUTINFO succeeds and advances after native input.
            let mut raw = [0u8; 12];
            let lii = raw.as_mut_ptr().add(1);
            (lii as *mut u32).write_unaligned(8);
            assert_eq!(GetLastInputInfo(lii), TRUE);
            let t0 = (lii.add(4) as *const u32).read_unaligned();

            std::thread::sleep(std::time::Duration::from_millis(5));
            native_key_state_only(NativeKey { mac: 0x00, down: true, repeat: false, chars: Vec::new() });
            native_key_state_only(NativeKey { mac: 0x00, down: false, repeat: false, chars: Vec::new() });

            assert_eq!(GetLastInputInfo(lii), TRUE);
            let t1 = (lii.add(4) as *const u32).read_unaligned();
            assert!(t1.wrapping_sub(t0) < 60_000 && t1 != t0, "expected dwTime to advance: t0={t0}, t1={t1}");
        }
    }

    #[test]
    fn raw_input_enumerates_hid_devices_preparsed_data_and_delivers_reports() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        const RIDI_PREPARSEDDATA: u32 = 0x2000_0005;
        const RIDI_DEVICENAME: u32 = 0x2000_0007;
        const RIDI_DEVICEINFO: u32 = 0x2000_000B;
        const DEV_ID: u64 = 0xD5_7701;

        std::thread::spawn(|| unsafe {
            let _be = crate::misc::hid::tests::install_fake_dualsense(DEV_ID);
            let dev = crate::misc::hid::devices()
                .into_iter()
                .find(|d| d.desc.id == DEV_ID)
                .expect("fake DualSense should be registered");
            let expected_h = raw_hid_handle(dev.inst);

            // 1. GetRawInputDeviceList reports mouse, keyboard, and the connected HID device.
            let mut count = 0u32;
            let entry_size = std::mem::size_of::<RAWINPUTDEVICELIST>() as u32;
            assert_eq!(GetRawInputDeviceList(std::ptr::null_mut(), &mut count, entry_size), 0);
            assert!(count >= 3, "expected at least mouse + keyboard + DualSense, got {count}");

            let mut small = [RAWINPUTDEVICELIST { h_device: 0, dw_type: 0 }; 1];
            let mut small_cnt = 1u32;
            assert_eq!(GetRawInputDeviceList(small.as_mut_ptr(), &mut small_cnt, entry_size), u32::MAX);
            assert_eq!(crate::teb::last_error(), e::INSUFFICIENT_BUFFER);
            assert_eq!(small_cnt, count);

            let mut list = vec![RAWINPUTDEVICELIST { h_device: 0, dw_type: 0 }; count as usize];
            let got = GetRawInputDeviceList(list.as_mut_ptr(), &mut count, entry_size);
            assert_eq!(got, count);
            assert!(list.iter().any(|d| d.h_device == FAKE_MOUSE_DEVICE && d.dw_type == RIM_TYPEMOUSE));
            assert!(list.iter().any(|d| d.h_device == FAKE_KEYBOARD_DEVICE && d.dw_type == RIM_TYPEKEYBOARD));
            assert!(list.iter().any(|d| d.h_device == expected_h && d.dw_type == RIM_TYPEHID));

            // 2. GetRawInputDeviceInfoW/A returns device path, RID_DEVICE_INFO_HID, and HidP-usable preparsed data.
            let mut name_len = 0u32;
            assert_eq!(GetRawInputDeviceInfoW(expected_h, RIDI_DEVICENAME, std::ptr::null_mut(), &mut name_len), 0);
            let mut wbuf = vec![0u16; name_len as usize];
            let written = GetRawInputDeviceInfoW(expected_h, RIDI_DEVICENAME, wbuf.as_mut_ptr().cast(), &mut name_len);
            assert_eq!(written, name_len);
            let name_w = String::from_utf16_lossy(&wbuf[..wbuf.len().saturating_sub(1)]);
            assert_eq!(name_w, dev.path);

            let mut ansi_len = 0u32;
            assert_eq!(GetRawInputDeviceInfoA(expected_h, RIDI_DEVICENAME, std::ptr::null_mut(), &mut ansi_len), 0);
            let mut abuf = vec![0u8; ansi_len as usize];
            assert_eq!(GetRawInputDeviceInfoA(expected_h, RIDI_DEVICENAME, abuf.as_mut_ptr(), &mut ansi_len), ansi_len);
            assert_eq!(std::str::from_utf8(&abuf[..abuf.len() - 1]).unwrap(), dev.path);

            let mut info = [0u8; 32];
            let mut info_sz = 32u32;
            assert_eq!(GetRawInputDeviceInfoW(expected_h, RIDI_DEVICEINFO, info.as_mut_ptr(), &mut info_sz), 32);
            assert_eq!(u32::from_le_bytes(info[0..4].try_into().unwrap()), 32);
            assert_eq!(u32::from_le_bytes(info[4..8].try_into().unwrap()), RIM_TYPEHID);
            assert_eq!(u32::from_le_bytes(info[8..12].try_into().unwrap()), 0x054c);
            assert_eq!(u32::from_le_bytes(info[12..16].try_into().unwrap()), 0x0ce6);
            assert_eq!(u32::from_le_bytes(info[16..20].try_into().unwrap()), 0x0100);
            assert_eq!(u16::from_le_bytes(info[20..22].try_into().unwrap()), dev.caps.usage_page);
            assert_eq!(u16::from_le_bytes(info[22..24].try_into().unwrap()), dev.caps.usage);

            let mut pp_sz = 0u32;
            assert_eq!(GetRawInputDeviceInfoW(expected_h, RIDI_PREPARSEDDATA, std::ptr::null_mut(), &mut pp_sz), 0);
            assert_eq!(pp_sz as usize, crate::misc::hid::RAW_PREPARSED_SIZE);
            let mut pp_buf = vec![0u8; pp_sz as usize];
            assert_eq!(GetRawInputDeviceInfoW(expected_h, RIDI_PREPARSEDDATA, pp_buf.as_mut_ptr(), &mut pp_sz), pp_sz);
            let mut caps = [0u8; 64];
            assert_eq!(crate::misc::hid::HidP_GetCaps(pp_buf.as_ptr(), caps.as_mut_ptr()), 0x0011_0000);
            assert_eq!(u16::from_le_bytes([caps[0], caps[1]]), dev.caps.usage);
            assert_eq!(u16::from_le_bytes([caps[2], caps[3]]), dev.caps.usage_page);
            assert_eq!(u16::from_le_bytes([caps[4], caps[5]]), dev.caps.report_len[0]);
            // Caller-owned RIDI_PREPARSEDDATA buffer must not be accepted by HidD_FreePreparsedData.
            assert_eq!(crate::misc::hid::HidD_FreePreparsedData(pp_buf.as_mut_ptr()), 0);

            // 3. RIDEV_PAGEONLY + RIDEV_EXCLUDE + RIDEV_DEVNOTIFY + WM_INPUT (RIM_TYPEHID) + hotplug removal.
            let cls = crate::strings::to_wide_z("RawHidTestCls");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(defproc::DefWindowProcW),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);
            let hwnd = window::CreateWindowExW(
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
            assert!(!hwnd.is_null());
            set_active_window(hwnd as usize, false);
            set_focus(hwnd as usize);

            // Invalid RIDEV_PAGEONLY with non-zero usage must fail atomically without modifying RAW_REGS.
            let bad_regs = [
                RAWINPUTDEVICE { usage_page: 1, usage: 5, flags: RIDEV_DEVNOTIFY, target: hwnd as usize },
                RAWINPUTDEVICE { usage_page: 1, usage: 5, flags: RIDEV_PAGEONLY, target: hwnd as usize },
            ];
            assert_eq!(RegisterRawInputDevices(bad_regs.as_ptr(), 2, 16), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // Register page 1 with RIDEV_PAGEONLY | RIDEV_DEVNOTIFY while excluding mouse (1, 2).
            let regs = [
                RAWINPUTDEVICE { usage_page: 1, usage: 0, flags: RIDEV_PAGEONLY | RIDEV_DEVNOTIFY, target: hwnd as usize },
                RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_EXCLUDE, target: 0 },
            ];
            assert_eq!(RegisterRawInputDevices(regs.as_ptr(), 2, 16), TRUE);
            assert!(!raw_mouse_registered(), "excluded mouse must not match page-only registration");

            let mut arrivals = Vec::new();
            let mut m = MSG::default();
            while message::PeekMessageW(&mut m, hwnd, wm::INPUT_DEVICE_CHANGE, wm::INPUT_DEVICE_CHANGE, message::PM_REMOVE) != 0 {
                assert_eq!(m.wparam, GIDC_ARRIVAL);
                arrivals.push(m.lparam as usize);
            }
            assert!(arrivals.contains(&expected_h), "expected initial GIDC_ARRIVAL for DualSense: {arrivals:#x?}");
            assert_eq!(
                arrivals.iter().filter(|&&h| h == expected_h).count(),
                1,
                "already-connected DualSense must receive exactly one GIDC_ARRIVAL"
            );
            assert!(arrivals.contains(&FAKE_KEYBOARD_DEVICE), "expected initial GIDC_ARRIVAL for keyboard");
            assert!(!arrivals.contains(&FAKE_MOUSE_DEVICE), "excluded mouse must not fire GIDC_ARRIVAL");

            // A delayed/in-flight startup callback for the already-announced instance must not replay a second arrival.
            notify_raw_hid_device_change(dev.inst, dev.caps.usage_page, dev.caps.usage, true);
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::INPUT_DEVICE_CHANGE, wm::INPUT_DEVICE_CHANGE, message::PM_REMOVE),
                FALSE,
                "delayed arrival for an already-replayed inst must be deduplicated"
            );

            // A subsequent hotplug arrival (higher inst) must fire GIDC_ARRIVAL once.
            const DEV_ID_2: u64 = 0xD5_7702;
            let _be2 = crate::misc::hid::tests::install_fake_dualsense(DEV_ID_2);
            let dev2 = crate::misc::hid::devices()
                .into_iter()
                .find(|d| d.desc.id == DEV_ID_2)
                .expect("second fake DualSense should be registered");
            let expected_h2 = raw_hid_handle(dev2.inst);
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::INPUT_DEVICE_CHANGE, wm::INPUT_DEVICE_CHANGE, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(m.wparam, GIDC_ARRIVAL);
            assert_eq!(m.lparam as usize, expected_h2);
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::INPUT_DEVICE_CHANGE, wm::INPUT_DEVICE_CHANGE, message::PM_REMOVE),
                FALSE
            );
            crate::misc::hid::device_removed(DEV_ID_2);
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::INPUT_DEVICE_CHANGE, wm::INPUT_DEVICE_CHANGE, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(m.wparam, GIDC_REMOVAL);
            assert_eq!(m.lparam as usize, expected_h2);

            // Non-DEVNOTIFY HID registrations (flags=0, RIDEV_INPUTSINK, RIDEV_PAGEONLY) still require starting the HID backend,
            // while legacy mouse/keyboard-only, REMOVE, and EXCLUDE batches do not.
            assert!(raw_batch_needs_hid_backend(&[RAWINPUTDEVICE { usage_page: 1, usage: 5, flags: 0, target: hwnd as usize }]));
            assert!(raw_batch_needs_hid_backend(&[RAWINPUTDEVICE { usage_page: 1, usage: 4, flags: RIDEV_INPUTSINK, target: hwnd as usize }]));
            assert!(raw_batch_needs_hid_backend(&[RAWINPUTDEVICE { usage_page: 1, usage: 0, flags: RIDEV_PAGEONLY, target: hwnd as usize }]));
            assert!(!raw_batch_needs_hid_backend(&[
                RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_NOLEGACY, target: hwnd as usize },
                RAWINPUTDEVICE { usage_page: 1, usage: 6, flags: RIDEV_DEVNOTIFY, target: hwnd as usize },
            ]));
            assert!(!raw_batch_needs_hid_backend(&[RAWINPUTDEVICE { usage_page: 1, usage: 5, flags: RIDEV_REMOVE, target: 0 }]));
            assert!(!raw_batch_needs_hid_backend(&[RAWINPUTDEVICE { usage_page: 1, usage: 5, flags: RIDEV_EXCLUDE, target: 0 }]));

            // Deliver a HID report and verify WM_INPUT + GetRawInputData(RID_INPUT) RAWHID payload.
            let mut rep = [0u8; 64];
            rep[0] = 0x01;
            rep[1] = 0x42;
            rep[2] = 0x99;
            crate::misc::hid::input_report(DEV_ID, 1, &rep);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE), TRUE);
            assert_eq!(m.wparam, 0);
            let mut raw_sz = 0u32;
            assert_eq!(GetRawInputData(m.lparam as usize, RID_INPUT, std::ptr::null_mut(), &mut raw_sz, 24), 0);
            assert_eq!(raw_sz as usize, HEADER_SIZE + 8 + 64);
            let mut raw_buf = vec![0u8; raw_sz as usize];
            assert_eq!(GetRawInputData(m.lparam as usize, RID_INPUT, raw_buf.as_mut_ptr(), &mut raw_sz, 24), raw_sz);
            assert_eq!(u32::from_le_bytes(raw_buf[0..4].try_into().unwrap()), RIM_TYPEHID);
            assert_eq!(u64::from_le_bytes(raw_buf[8..16].try_into().unwrap()) as usize, expected_h);
            assert_eq!(u32::from_le_bytes(raw_buf[24..28].try_into().unwrap()), 64);
            assert_eq!(u32::from_le_bytes(raw_buf[28..32].try_into().unwrap()), 1);
            assert_eq!((raw_buf[32], raw_buf[33], raw_buf[34]), (0x01, 0x42, 0x99));

            // Removing the HID device posts GIDC_REMOVAL and invalidates its Raw Input handle.
            crate::misc::hid::device_removed(DEV_ID);
            assert_eq!(
                message::PeekMessageW(&mut m, hwnd, wm::INPUT_DEVICE_CHANGE, wm::INPUT_DEVICE_CHANGE, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(m.wparam, GIDC_REMOVAL);
            assert_eq!(m.lparam as usize, expected_h);
            assert_eq!(GetRawInputDeviceInfoW(expected_h, RIDI_DEVICEINFO, info.as_mut_ptr(), &mut info_sz), u32::MAX);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_HANDLE);

            // Clean up registrations & window.
            let rem = [
                RAWINPUTDEVICE { usage_page: 1, usage: 0, flags: RIDEV_REMOVE | RIDEV_PAGEONLY, target: 0 },
                RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_REMOVE, target: 0 },
            ];
            assert_eq!(RegisterRawInputDevices(rem.as_ptr(), 2, 16), TRUE);
            let _ = window::DestroyWindow(hwnd);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn capture_focus_release_button_pairing_and_first_click_raw_input() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            use std::sync::atomic::AtomicU32;
            static CAPTURE_CHANGED_COUNT: AtomicU32 = AtomicU32::new(0);
            CAPTURE_CHANGED_COUNT.store(0, Ordering::SeqCst);

            unsafe extern "win64" fn cap_proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
                if m == wm::CAPTURECHANGED {
                    CAPTURE_CHANGED_COUNT.fetch_add(1, Ordering::SeqCst);
                }
                super::defproc::DefWindowProcW(h, m, w, l)
            }

            let cls = crate::strings::to_wide_z("TestCaptureAndClicks");
            let wc = super::class::WNDCLASS {
                style: 0,
                wndproc: super::register_typed_host_wndproc(cap_proc),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            let _ = super::class::RegisterClassW(&wc);
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP | ws::VISIBLE,
                100,
                200,
                1280,
                720,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            let h = hwnd as usize;
            set_active_window(h, true);
            let mut m = MSG::default();
            let drain = |m: &mut MSG| {
                while message::PeekMessageW(m, hwnd, 0, 0, message::PM_REMOVE) != 0 {
                    message::DispatchMessageW(m);
                }
            };
            drain(&mut m);

            // 1. SetCapture + mapped viewport client coordinates are preserved (not overwritten by unmapped screen).
            assert_eq!(SetCapture(hwnd), std::ptr::null_mut());
            assert_eq!(capture_window(), h);
            native_mouse(NativeMouse::Button {
                hwnd: h,
                client: Some(POINT { x: 950, y: 360 }),
                screen: POINT { x: 1050, y: 560 },
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            });
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::LBUTTONDOWN, wm::LBUTTONDOWN, message::PM_REMOVE), TRUE);
            assert_eq!((m.lparam as i16 as i32, (m.lparam >> 16) as i16 as i32), (950, 360));

            // 2. Focus loss (native_deactivated) immediately releases capture, sends WM_CAPTURECHANGED, and clears pressed target.
            native_deactivated(h);
            assert_eq!(capture_window(), 0);
            assert!(!button_has_active_press(MouseButton::Left));
            assert_eq!(CAPTURE_CHANGED_COUNT.load(Ordering::SeqCst), 1);

            // 3. Button-down without SetCapture still delivers paired WM_LBUTTONUP even if release occurs outside (hwnd=0).
            set_active_window(h, true);
            native_mouse(NativeMouse::Button {
                hwnd: h,
                client: Some(POINT { x: 400, y: 300 }),
                screen: POINT { x: 500, y: 500 },
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            });
            assert!(button_has_active_press(MouseButton::Left));
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::LBUTTONDOWN, wm::LBUTTONDOWN, message::PM_REMOVE), TRUE);
            native_mouse(NativeMouse::Button {
                hwnd: 0,
                client: None,
                screen: POINT { x: 50, y: 50 },
                button: MouseButton::Left,
                down: false,
                clicks: 1,
            });
            assert!(!button_has_active_press(MouseButton::Left));
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::LBUTTONUP, wm::LBUTTONUP, message::PM_REMOVE), TRUE);
            assert_eq!((m.lparam as i16 as i32, (m.lparam >> 16) as i16 as i32), (-50, -150));

            // 4. First-click-to-focus: native_key_hwnd() set on AppKit main thread allows WM_INPUT
            //    delivery even before Win32 pumps Activated(true).
            let dev_add = RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: 0, target: h };
            let dev_rem = RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_REMOVE, target: 0 };
            assert_eq!(RegisterRawInputDevices(&dev_add, 1, 16), TRUE);
            native_deactivated(h);
            assert!(!app_active());
            crate::macos::set_native_key_hwnd(h);
            native_mouse(NativeMouse::Button {
                hwnd: h,
                client: Some(POINT { x: 300, y: 200 }),
                screen: POINT { x: 400, y: 400 },
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            });
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE), TRUE);
            assert_eq!(m.wparam, 0, "RIM_INPUT foreground delivery on first-click activation");
            native_mouse(NativeMouse::Button {
                hwnd: h,
                client: Some(POINT { x: 300, y: 200 }),
                screen: POINT { x: 400, y: 400 },
                button: MouseButton::Left,
                down: false,
                clicks: 1,
            });
            crate::macos::set_native_key_hwnd(0);
            drain(&mut m);

            // 5. Relative mode delivers virtual WM_MOUSEMOVE + paired clicks at clamped virtual cursor position.
            set_active_window(h, true);
            let prev_nc = crate::macos::mouse_on_nonclient();
            let prev_resizing = crate::macos::live_resizing();
            crate::macos::set_mouse_on_nonclient(false);
            crate::macos::set_live_resizing(false);
            let mut hides = 0;
            while super::cursor::ShowCursor(FALSE) >= 0 {
                hides += 1;
            }
            hides += 1;
            assert!(super::cursor::relative_mode());
            super::cursor::SetCursorPos(740, 560);
            drain(&mut m);
            native_mouse(NativeMouse::Move {
                hwnd: h,
                client: None,
                screen: POINT { x: 740, y: 560 },
                dx: 15.0,
                dy: -10.0,
            });
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::MOUSEMOVE, wm::MOUSEMOVE, message::PM_REMOVE), TRUE);
            assert_eq!((m.lparam as i16 as i32, (m.lparam >> 16) as i16 as i32), (655, 350));

            // Restore state before testing RIDEV_NOLEGACY release tracking.
            for _ in 0..hides {
                super::cursor::ShowCursor(TRUE);
            }
            crate::macos::set_mouse_on_nonclient(prev_nc);
            crate::macos::set_live_resizing(prev_resizing);
            drain(&mut m);

            // 6. RIDEV_NOLEGACY visible-cursor press without SetCapture must still track the
            //    active raw press so releasing outside/in a black bar (hwnd=0) delivers the raw
            //    button-up packet and clears async state without synthesizing legacy WM_LBUTTONUP.
            let dev_nolegacy = RAWINPUTDEVICE {
                usage_page: 1,
                usage: 2,
                flags: RIDEV_NOLEGACY,
                target: h,
            };
            assert_eq!(RegisterRawInputDevices(&dev_nolegacy, 1, 16), TRUE);
            assert!(!super::cursor::relative_mode());
            assert_eq!(capture_window(), 0);
            native_mouse(NativeMouse::Button {
                hwnd: h,
                client: Some(POINT { x: 250, y: 180 }),
                screen: POINT { x: 350, y: 380 },
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            });
            assert!(button_has_active_press(MouseButton::Left));
            assert!(any_button_pressed());
            assert_eq!(button_press_target_and_top(MouseButton::Left), (0, 0), "no legacy press target under RIDEV_NOLEGACY");
            assert!(GetAsyncKeyState(VK_LBUTTON as i32) < 0);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::LBUTTONDOWN, wm::LBUTTONDOWN, message::PM_REMOVE), FALSE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE), TRUE);
            let mut buf = [0u8; 64];
            let mut sz = buf.len() as u32;
            let got = GetRawInputData(m.lparam as usize, RID_INPUT, buf.as_mut_ptr(), &mut sz, HEADER_SIZE as u32);
            assert!(got >= (HEADER_SIZE + 8) as u32);
            assert_eq!(u16::from_le_bytes([buf[HEADER_SIZE + 4], buf[HEADER_SIZE + 5]]), 0x1, "RI_MOUSE_LEFT_BUTTON_DOWN");

            // Release outside viewport / in black bar (events.rs forwards hwnd=button_press_target=0).
            native_mouse(NativeMouse::Button {
                hwnd: button_press_target_and_top(MouseButton::Left).0,
                client: None,
                screen: POINT { x: 20, y: 20 },
                button: MouseButton::Left,
                down: false,
                clicks: 1,
            });
            assert!(!button_has_active_press(MouseButton::Left));
            assert!(!any_button_pressed());
            assert!(GetAsyncKeyState(VK_LBUTTON as i32) >= 0, "VK_LBUTTON must be cleared on outside release");
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::LBUTTONUP, wm::LBUTTONUP, message::PM_REMOVE), FALSE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE), TRUE);
            sz = buf.len() as u32;
            let got = GetRawInputData(m.lparam as usize, RID_INPUT, buf.as_mut_ptr(), &mut sz, HEADER_SIZE as u32);
            assert!(got >= (HEADER_SIZE + 8) as u32);
            assert_eq!(u16::from_le_bytes([buf[HEADER_SIZE + 4], buf[HEADER_SIZE + 5]]), 0x2, "RI_MOUSE_LEFT_BUTTON_UP");

            // 7. Hovering over pillarbox/letterbox black bars without capture or button drag
            //    must still deliver NSEvent raw mouse motion (`WM_INPUT`) without synthesizing
            //    legacy `WM_MOUSEMOVE` or clobbering the cached viewport cursor position.
            let prev_gc_last = GC_RAW_LAST.swap(0, Ordering::AcqRel);
            *RAW_ACC.lock().unwrap() = (0.0, 0.0);
            let dev_raw = RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: 0, target: h };
            assert_eq!(RegisterRawInputDevices(&dev_raw, 1, 16), TRUE);
            drain(&mut m);
            let saved_pos = POINT { x: 420, y: 310 };
            super::cursor::set_cached_pos(saved_pos);
            native_raw_mouse_move(POINT { x: 15, y: 310 }, 7.0, -4.0);
            assert_eq!(super::cursor::cursor_pos(), saved_pos, "black-bar hover must not overwrite cached cursor pos");
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::MOUSEMOVE, wm::MOUSEMOVE, message::PM_REMOVE), FALSE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE), TRUE);
            sz = buf.len() as u32;
            let got = GetRawInputData(m.lparam as usize, RID_INPUT, buf.as_mut_ptr(), &mut sz, HEADER_SIZE as u32);
            assert!(got >= (HEADER_SIZE + 20) as u32);
            let rx = i32::from_le_bytes(buf[HEADER_SIZE + 12..HEADER_SIZE + 16].try_into().unwrap());
            let ry = i32::from_le_bytes(buf[HEADER_SIZE + 16..HEADER_SIZE + 20].try_into().unwrap());
            assert_eq!((rx, ry), (7, -4), "black-bar raw mouse motion must preserve deltas");

            // 8. Black-bar raw button and wheel input must deliver WM_INPUT + async button state
            //    without synthesizing legacy WM_*BUTTON* / WM_MOUSEWHEEL or overwriting cursor pos.
            native_raw_mouse_button(POINT { x: 15, y: 310 }, MouseButton::Right, true);
            assert!(button_has_active_press(MouseButton::Right));
            assert!(!any_legacy_button_pressed());
            assert!(GetAsyncKeyState(VK_RBUTTON as i32) < 0);
            assert_eq!(super::cursor::cursor_pos(), saved_pos);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::RBUTTONDOWN, wm::RBUTTONDOWN, message::PM_REMOVE), FALSE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE), TRUE);
            sz = buf.len() as u32;
            let got = GetRawInputData(m.lparam as usize, RID_INPUT, buf.as_mut_ptr(), &mut sz, HEADER_SIZE as u32);
            assert!(got >= (HEADER_SIZE + 8) as u32);
            assert_eq!(u16::from_le_bytes([buf[HEADER_SIZE + 4], buf[HEADER_SIZE + 5]]), 0x4, "RI_MOUSE_RIGHT_BUTTON_DOWN");

            native_raw_mouse_button(POINT { x: 15, y: 310 }, MouseButton::Right, false);
            assert!(!button_has_active_press(MouseButton::Right));
            assert!(GetAsyncKeyState(VK_RBUTTON as i32) >= 0);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::RBUTTONUP, wm::RBUTTONUP, message::PM_REMOVE), FALSE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE), TRUE);
            sz = buf.len() as u32;
            let got = GetRawInputData(m.lparam as usize, RID_INPUT, buf.as_mut_ptr(), &mut sz, HEADER_SIZE as u32);
            assert!(got >= (HEADER_SIZE + 8) as u32);
            assert_eq!(u16::from_le_bytes([buf[HEADER_SIZE + 4], buf[HEADER_SIZE + 5]]), 0x8, "RI_MOUSE_RIGHT_BUTTON_UP");

            native_raw_mouse_wheel(POINT { x: 15, y: 310 }, -120, false);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::MOUSEWHEEL, wm::MOUSEWHEEL, message::PM_REMOVE), FALSE);
            assert_eq!(message::PeekMessageW(&mut m, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE), TRUE);
            sz = buf.len() as u32;
            let got = GetRawInputData(m.lparam as usize, RID_INPUT, buf.as_mut_ptr(), &mut sz, HEADER_SIZE as u32);
            assert!(got >= (HEADER_SIZE + 8) as u32);
            assert_eq!(u16::from_le_bytes([buf[HEADER_SIZE + 4], buf[HEADER_SIZE + 5]]), 0x400, "RI_MOUSE_WHEEL");
            assert_eq!(i16::from_le_bytes([buf[HEADER_SIZE + 6], buf[HEADER_SIZE + 7]]), -120);

            GC_RAW_LAST.store(prev_gc_last, Ordering::Release);

            // 9. Child-window SetCapture resolves its owning top-level HWND so macOS can map
            //    events through the parent's aspect-fit viewport and translate into child coords.
            assert_eq!(RegisterRawInputDevices(&dev_rem, 1, 16), TRUE);
            let child = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                std::ptr::null(),
                ws::CHILD | ws::VISIBLE,
                150,
                50,
                200,
                100,
                hwnd,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!child.is_null());
            let ch = child as usize;
            let parent_origin = window::client_origin_screen(h).unwrap();
            let child_origin = window::client_origin_screen(ch).unwrap();
            assert_eq!(child_origin.x - parent_origin.x, 150);
            assert_eq!(child_origin.y - parent_origin.y, 50);

            assert_eq!(SetCapture(child), std::ptr::null_mut());
            assert_eq!(capture_window_and_top(), (ch, h));
            // Simulate viewport-mapped unclamped screen coords computed via parent's geometry
            // (parent client = (-120, 80) -> screen = parent_origin + (-120, 80)).
            let vp_screen = POINT { x: parent_origin.x - 120, y: parent_origin.y + 80 };
            native_mouse(NativeMouse::Move {
                hwnd: ch,
                client: None,
                screen: vp_screen,
                dx: -10.0,
                dy: 0.0,
            });
            assert_eq!(message::PeekMessageW(&mut m, child, wm::MOUSEMOVE, wm::MOUSEMOVE, message::PM_REMOVE), TRUE);
            assert_eq!(
                (m.lparam as i16 as i32, (m.lparam >> 16) as i16 as i32),
                (-270, 30),
                "child captured move must translate parent viewport-mapped coords into child client space"
            );
            native_mouse(NativeMouse::Button {
                hwnd: ch,
                client: None,
                screen: vp_screen,
                button: MouseButton::Left,
                down: true,
                clicks: 1,
            });
            assert_eq!(button_press_target_and_top(MouseButton::Left), (ch, h));
            assert!(any_legacy_button_pressed_on(h));
            assert_eq!(ReleaseCapture(), TRUE);
            assert_eq!(capture_window_and_top(), (0, 0));
            // Uncaptured release targeting child with parent viewport-mapped screen coords.
            native_mouse(NativeMouse::Button {
                hwnd: ch,
                client: None,
                screen: vp_screen,
                button: MouseButton::Left,
                down: false,
                clicks: 1,
            });
            assert_eq!(message::PeekMessageW(&mut m, child, wm::LBUTTONUP, wm::LBUTTONUP, message::PM_REMOVE), TRUE);
            assert_eq!((m.lparam as i16 as i32, (m.lparam >> 16) as i16 as i32), (-270, 30));
            let _ = window::DestroyWindow(child);
            let _ = window::DestroyWindow(hwnd);
            let _ = super::class::UnregisterClassW(cls.as_ptr(), std::ptr::null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn map_virtual_key_non_ascii_dead_keys_vk_key_scan_and_raw_input_edges() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Test Wine bug #60542 (non-ASCII layout characters like AZERTY '2' -> 'é' -> 'É')
            // across MapVirtualKeyW/ExW/A/ExA, VkKeyScanW/A, and GetKeyNameTextW/A.
            let azerty = crate::macos::keyboard::build_test_uchr(
                &[
                    (0x13, 0x00E9), // mac 0x13 (VK '2') -> 'é'
                    (0x1A, 0x00E8), // mac 0x1A (VK '7') -> 'è'
                    (0x0C, b'a' as u16),
                ],
                &[
                    (0x13, b'2' as u16),
                    (0x1A, b'7' as u16),
                    (0x0C, b'A' as u16),
                ],
                &[
                    (0x0E, 0x20AC), // Option+E -> '€'
                ],
            );
            crate::macos::keyboard::with_test_layout(Some(azerty), || {
                // MAPVK_VK_TO_CHAR returns uppercase Unicode 'É' (0xC9) for W and CP-1252 0xC9 for A.
                assert_eq!(MapVirtualKeyW(b'2' as u32, MAPVK_VK_TO_CHAR), 0x00C9);
                assert_eq!(MapVirtualKeyExW(b'7' as u32, MAPVK_VK_TO_CHAR, 0x040C_040C), 0x00C8);
                assert_eq!(MapVirtualKeyA(b'2' as u32, MAPVK_VK_TO_CHAR), 0x00C9);
                assert_eq!(MapVirtualKeyExA(b'7' as u32, MAPVK_VK_TO_CHAR, 0x040C_040C), 0x00C8);

                // VkKeyScanW/A locate 'é', '2' (shifted), and '€' (AltGr = Ctrl+Alt = 0x06).
                assert_eq!(VkKeyScanW(0x00E9), b'2' as i16);
                assert_eq!(VkKeyScanA(0xE9), b'2' as i16);
                assert_eq!(VkKeyScanW(b'2' as u16), 0x0100 | (b'2' as i16));
                assert_eq!(VkKeyScanW(0x20AC), 0x0600 | (b'E' as i16));
                assert_eq!(VkKeyScanA(0x80), 0x0600 | (b'E' as i16)); // CP-1252 0x80 == '€'

                // GetKeyNameTextW/A reflect the active layout's character ('É').
                let mut wbuf = [0u16; 16];
                let wn = GetKeyNameTextW(0x03 << 16, wbuf.as_mut_ptr(), 16);
                assert_eq!(wn, 1);
                assert_eq!(wbuf[0], 0x00C9);
                let mut abuf = [0u8; 16];
                let an = GetKeyNameTextA(0x03 << 16, abuf.as_mut_ptr(), 16);
                assert_eq!(an, 1);
                assert_eq!(abuf[0], 0xC9);
            });

            // Special Wine 11.23 GetKeyNameText entries (Sys Req, <00>, Help, F13..F24 @ 0x7C..0x87).
            let get_w = |scan: i32, ext: bool| -> String {
                let mut b = [0u16; 32];
                let n = GetKeyNameTextW((scan << 16) | ((ext as i32) << 24), b.as_mut_ptr(), 32);
                String::from_utf16_lossy(&b[..n.max(0) as usize])
            };
            assert_eq!(get_w(0x54, false), "Sys Req");
            assert_eq!(get_w(0x54, true), "<00>");
            assert_eq!(get_w(0x56, true), "Help");
            assert_eq!(get_w(0x7C, false), "F13");
            assert_eq!(get_w(0x87, false), "F24");

            // GetRegisteredRawInputDevices: non-null buffer with *n == 0 fails with INVALID_PARAMETER,
            // and successful query updates *n with the actual count.
            let mut one = [RAWINPUTDEVICE { usage_page: 0, usage: 0, flags: 0, target: 0 }];
            let mut zero_cap = 0u32;
            assert_eq!(GetRegisteredRawInputDevices(one.as_mut_ptr(), &mut zero_cap, 16), u32::MAX);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // GetRawInputDeviceInfo: updates *pcb_size on success, rejects invalid command before handle,
            // and DefRawInputProc validates header size.
            let mut info = [0u8; 64];
            let mut sz = 64u32;
            assert_eq!(GetRawInputDeviceInfoW(FAKE_MOUSE_DEVICE, 0x2000_000B, info.as_mut_ptr(), &mut sz), 32);
            assert_eq!(sz, 32);
            let mut bad_sz = 32u32;
            assert_eq!(GetRawInputDeviceInfoW(0xDEAD, 0x1234_5678, info.as_mut_ptr(), &mut bad_sz), u32::MAX);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(GetRawInputDeviceInfoW(FAKE_MOUSE_DEVICE, 0x2000_000B, info.as_mut_ptr(), std::ptr::null_mut()), u32::MAX);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(DefRawInputProc(std::ptr::null_mut(), 0, HEADER_SIZE as u32), 0);
            assert_eq!(DefRawInputProc(std::ptr::null_mut(), 0, (HEADER_SIZE - 4) as u32), -1);
        }
    }
}
