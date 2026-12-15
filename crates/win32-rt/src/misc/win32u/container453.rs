//! Guest-local Win64 `win32u.dll` Shell Precision Touchpad listener syscall
//! (`win32u::container453`), integrated with `win32u::ptp298` and
//! `user32::input::touch::touchpad` for real guest HID 3-/4-finger `PT_TOUCHPAD`
//! (`5`) `WM_POINTER*` delivery.
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtUserRegisterShellPTPListener(hwnd: HWND, f_register: BOOL) -> BOOL`
//!   (Wine 12 `win32u.spec` `@ stub -syscall NtUserRegisterShellPTPListener`):
//!   - **Handle validation (`ValidateHwnd`)**: `NULL`, invalid, or destroyed
//!     handles fail with `ERROR_INVALID_WINDOW_HANDLE (1400)` before checking
//!     shell privilege.
//!   - **Shell privilege (`IsShellProcess`)**: requires a live guest shell
//!     window registered via `SetShellWindow` / `SetShellWindowEx` on the
//!     interactive window station, else fails with `ERROR_ACCESS_DENIED (5)`.
//!   - **Process/desktop ownership & teardown gating**: rejects `DESKTOP_HWND`,
//!     out-of-desktop/job-restricted windows, and (when registering) windows in
//!     teardown (`WFINDESTROY` / `WFDESTROYED`) with `ERROR_INVALID_PARAMETER (87)`.
//!     Same-process cross-thread windows are accepted, matching retail
//!     `pwnd->head.pti->ppi == PsGetCurrentProcessWin32Process()`.
//!   - **Desktop single-slot semantics (`pDeskInfo->spwndShellPTPListener`)**:
//!     - `f_register != FALSE`: when the desktop slot is already occupied by a
//!       live listener (including the same `hwnd`), returns `FALSE` **preserving
//!       `LastError`**; otherwise stores the listener with a fresh revocable
//!       `Arc<()>` grant and returns `TRUE` preserving `LastError`.
//!     - `f_register == FALSE`: clears the slot (revoking the grant and clearing
//!       any latched `ptp298` session) iff `hwnd` matches the current listener,
//!       and always returns `TRUE` preserving `LastError` even when unset or
//!       mismatched.
//!   - **Real guest Precision Touchpad consumer**:
//!     Routes live guest synthetic HID `(0x0D, 0x05)` 3-finger and 4-finger
//!     contacts (`NtUserInitializeInputDeviceInjection` +
//!     `NtUserInjectDeviceInput`) via `ptp298` -> `PointerFrame::publish_touchpad_frame`
//!     as real `PT_TOUCHPAD (5)` `WM_POINTER*` frames directly to the registered
//!     shell listener window, without requiring `NtUserRegisterPrecisionTouchpadWindow`
//!     or `NtUserRegisterTouchPadCapable` (matching retail `IsPTPAllowedOnThread`
//!     and `xxxInternalTPProcessing`). Unregistering, destroying the listener
//!     window, or destroying the shell window immediately revokes delivery and
//!     downlevel authority.
//!
//! # Audited candidates intentionally withheld (verified retail PE/PDB evidence)
//! - `win32u!NtUserGetInputContainerId` and `user32!#2650` (`-noname
//!   GetInputContainerId`):
//!   - Verified in retail `win32kbase.sys` `10.0.26100.863` (`0x1d38e0..0x1d4059`,
//!     `ResolveContainerId` `0x1be968`, `ValidateHbwnd` `0x165440`, PDB
//!     `6D76500C9E5AA59812CC93815DB95EA2`), older `win32kbase.sys` (`0x133a00`,
//!     PDB `79576A998A0C9DD76C4807FAFC6F05B7`), and `user32.dll` `26100.712`
//!     (`0x73890`) / `28000.1516` (`0x74b40`):
//!     1. Always invokes `W32GetUserSessionState()+0x4a28` /
//!        `gpfnIVResolveContainerId` (`win32kns.sys!IVResolveContainerId`,
//!        Hyper-V / VAIL Input Virtualization container driver); when absent,
//!        returns `STATUS_NOT_SUPPORTED (0xC00000BB)` -> `ERROR_INVALID_PARAMETER (87)`.
//!     2. On `26100+`, requires a type-`0x17` `HBWND` handle (`ValidateHbwnd`,
//!        `cmpb $0x17, 0x18(%rbx)`), produced only by unimplemented
//!        `NtUserCreateBaseWindow`.
//!     3. Retail ABI shifted from 2 args `(pGuid, pContainerId)` to 4 args
//!        `(pGuid, hbwnd, hRemoteHwnd, pContainerId)`.
//!   - Blocked without Hyper-V/VAIL IV and `HBWND`; intentionally withheld.
//! - `user32!#2542`: NOT bound due to verified retail ordinal reuse across
//!   desktop `user32.dll` releases (`10.0.10240.18394` `0x34280`
//!   `NtUserRegisterShellPTPListener` vs `10.0.26100.712` `0x74370` &
//!   `10.0.28000.1516` `0x75630` `SetCoveredWindowStates`).
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 10 `10.0.14393.1480` `win32kfull.sys` + `win32kfull.pdb`
//!   (`74D1085B956D4975860DC776FB4115FD`):
//!   - `NtUserRegisterShellPTPListener` (`0x121cf0..0x121d97`) ->
//!     `_RegisterShellPTPListener` (`0x121d98..0x121dec`, `pDeskInfo+0xe0`).
//!   - `GetPTPShellListener` (`0x1ea700`), `xxxInternalTPProcessing`
//!     (`0x1ef6ea..0x1ef756`: routes 3-/4-finger contacts `(count - 3) <= 1`
//!     to `CreateShellGestureFrame` `0x1e98c4` targeting `GetPTPShellListener()`),
//!     `IsPTPRedirected` (`0x1f2a38`).
//! - Windows 10 `10.0.19041.329` `win32kfull.sys` + `win32kfull.pdb`
//!   (`EEB95C9DABEA359AD2AAC0227B24AF70`) and Windows 11 `10.0.22000.194`
//!   `win32kfull.sys` + `win32kfull.pdb` (`0E4E8B01F7167A60959DC0F32707024D`):
//!   - `NtUserRegisterShellPTPListener` (`19041` `0x125f80`, cold `0x1baca8..0x1bacd3`;
//!     `22000` `0x1142d0`, cold `0x1b7084..0x1b70af`) -> `_RegisterShellPTPListener`
//!     (`19041` `0x126048`, `22000` `0x114394`, `pDeskInfo+0xe8`).
//!   - `GetPTPShellListener` (`19041` `0x213d58`, `22000` `0x2148c8`),
//!     `GetPTPShellTarget` (`19041` `0x213d90`, `22000` `0x214900`),
//!     `IsPTPAllowedOnThread` (`19041` `0x1f0fb4`, `22000` `0x1edcb0`),
//!     `IsShellProcess` (`19041` `0x63848`, `22000` `0xac7bc`),
//!     `xxxFreeWindow` (`19041` `0xac98f..0xac9a1 -> 0x196e62`: unlocks
//!     `pDeskInfo+0xe8` on listener destruction).
//! - Windows 11 `10.0.22000.1455` (`0xb1a0` SSN `0x14f1`) & `10.0.22621.1078`
//!   (`0xb2e0` SSN `0x14f2`) `win32u.dll`: live syscall. Retired to
//!   `RaiseFailFastException` in `10.0.26100` `win32u.dll` (`0x1010`).
//! - Older `win32kbase.sys` (`79576A998A0C9DD76C4807FAFC6F05B7`):
//!   `CPTPProcessor::OnEngineOutput` (`0x1a350c`) -> `ShellEndpointExists`
//!   (`0x1a47dc`) -> `ApiSetGetPTPShellTarget` (`0x1cb6b4`),
//!   `CTouchProcessor::UpdateInputCaptureAndGetTarget` (`0x19dad4..0x19db57`).
//!
//! # Lock ordering
//! `SHELL_PTP_STATE` is strictly leaf-level: it is never held while calling
//! `user32::window`, `Window::data()`, `user32::message`, `user32::misc`,
//! `kernel32::process`, `win32u::ptp298`, or any guest callback.

use crate::kernel32::process;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{e, message, misc, set_error, window};
use std::sync::{Arc, LazyLock, Mutex, Weak};

struct ShellPtpListener {
    hwnd: usize,
    window: Weak<window::Window>,
    tid: u32,
    grant: Arc<()>,
    shell_hwnd: usize,
    shell_window: Weak<window::Window>,
}

struct ShellPtpState {
    listener: Option<ShellPtpListener>,
}

impl ShellPtpState {
    fn new() -> Self {
        Self { listener: None }
    }
}

static SHELL_PTP_STATE: LazyLock<Mutex<ShellPtpState>> =
    LazyLock::new(|| Mutex::new(ShellPtpState::new()));

fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

fn live_shell_window() -> Option<Arc<window::Window>> {
    if !misc::station::on_interactive_station() {
        return None;
    }
    let hwnd = unsafe { window::GetShellWindow() } as usize;
    if hwnd == 0 || hwnd == window::DESKTOP_HWND {
        return None;
    }
    let w = window::get(hwnd)?;
    if w.data().destroying {
        return None;
    }
    Some(w)
}

fn is_live_same_window(hwnd: usize, expected: &Arc<window::Window>) -> bool {
    let Some(live) = window::get(hwnd) else {
        return false;
    };
    Arc::ptr_eq(&live, expected) && !live.data().destroying
}

fn snapshot_active_listener() -> Option<(Arc<window::Window>, Arc<()>)> {
    let shell = live_shell_window()?;
    let snap = {
        let st = SHELL_PTP_STATE.lock().unwrap_or_else(|p| p.into_inner());
        let entry = st.listener.as_ref()?;
        let w = entry.window.upgrade()?;
        let s = entry.shell_window.upgrade()?;
        (entry.hwnd, w, s, Arc::clone(&entry.grant))
    };
    let (hwnd, w, entry_shell, grant) = snap;
    if !Arc::ptr_eq(&shell, &entry_shell) || !is_live_same_window(hwnd, &w) {
        return None;
    }
    Some((w, grant))
}

/// Returns `true` for 3-finger and 4-finger Precision Touchpad contact counts,
/// matching retail `win32kfull!xxxInternalTPProcessing` (`14393` `0x1ef6f3`:
/// `(contact_count - 3) <= 1`).
#[inline]
pub(crate) fn is_shell_ptp_gesture_count(contact_count: usize) -> bool {
    matches!(contact_count, 3 | 4)
}

/// Returns the live revocable `Arc<()>` grant iff `target` is currently the
/// registered, live guest Shell PTP Listener window under a live shell window
/// on an interactive station (`user32::input::touch::touchpad` and
/// `win32u::ptp298::downlevel`).
pub(crate) fn listener_grant_for(target: &Arc<window::Window>) -> Option<Arc<()>> {
    let (active, grant) = snapshot_active_listener()?;
    if Arc::ptr_eq(&active, target) {
        Some(grant)
    } else {
        None
    }
}

/// Resolves the active Shell PTP Listener target and its owned message queue
/// when a Precision Touchpad report carries a 3- or 4-finger shell gesture
/// (`win32u::ptp298`).
pub(crate) fn resolve_shell_ptp_target(
    contact_count: usize,
) -> Option<(Arc<window::Window>, Arc<message::Queue>, Weak<()>)> {
    if !is_shell_ptp_gesture_count(contact_count) {
        return None;
    }
    let (w, grant) = snapshot_active_listener()?;
    if !misc::same_desktop(teb::thread_id(), w.tid) || w.data().message_only
        || !window::effective_child_enabled(w.hwnd) {
        return None;
    }
    let q = message::queue_of(w.tid).filter(|q| q.has_owner())?;
    Some((w, q, Arc::downgrade(&grant)))
}

/// Clears the desktop Shell PTP Listener slot (and revokes its `Arc<()>` grant)
/// when either the listener window or the shell window is destroyed
/// (`user32::window::free_window`, matching `win32kfull!xxxFreeWindow`
/// `0xac98f..0xac9a1 -> 0x196e62`).
pub(crate) fn on_window_destroyed(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let mut st = SHELL_PTP_STATE.lock().unwrap_or_else(|p| p.into_inner());
    let should_clear = st
        .listener
        .as_ref()
        .is_some_and(|l| l.hwnd == hwnd || l.shell_hwnd == hwnd);
    if should_clear {
        st.listener = None;
    }
}

/// Leaf-lock-only teardown invoked when a thread's message queue exits.
/// Never calls `user32::window`, `user32::message`, or `teb`.
pub(crate) fn on_thread_exit(tid: u32) {
    if tid == 0 {
        return;
    }
    let mut st = SHELL_PTP_STATE.lock().unwrap_or_else(|p| p.into_inner());
    let should_clear = st.listener.as_ref().is_some_and(|l| {
        l.tid == tid
            || l.window.upgrade().is_none()
            || l.shell_window.upgrade().is_none_or(|s| s.tid == tid)
    });
    if should_clear {
        st.listener = None;
    }
}

/// Registers or unregisters the guest desktop's Shell Precision Touchpad
/// listener window (`win32kfull!NtUserRegisterShellPTPListener`,
/// `10.0.14393.1480` `0x121cf0`, `10.0.19041.329` `0x125f80`,
/// `10.0.22000.194` `0x1142d0`).
pub unsafe extern "win64" fn NtUserRegisterShellPTPListener(
    hwnd: HWND,
    f_register: BOOL,
) -> BOOL {
    let h = hwnd as usize;
    if h == 0 {
        return fail(e::INVALID_WINDOW_HANDLE);
    }

    // 1. ValidateHwnd precedes IsShellProcess in retail win32kfull.
    let target_window = if h == window::DESKTOP_HWND {
        None
    } else {
        match window::get(h) {
            Some(w) => Some(w),
            None => return fail(e::INVALID_WINDOW_HANDLE),
        }
    };

    // 2. IsShellProcess(gptiCurrent->ppi) -> ERROR_ACCESS_DENIED (5).
    let Some(shell) = live_shell_window() else {
        return fail(err::ERROR_ACCESS_DENIED);
    };

    // 3. Process/desktop ownership and destroying checks -> ERROR_INVALID_PARAMETER (87).
    let Some(w) = target_window else {
        // DESKTOP_HWND is system-owned (not owned by the calling process).
        return fail(e::INVALID_PARAMETER);
    };
    let caller_tid = teb::thread_id();
    if !process::job_allows_session_handle(h) || !misc::same_desktop(caller_tid, w.tid) {
        return fail(e::INVALID_PARAMETER);
    }
    let is_register = f_register != FALSE;
    if is_register && w.data().destroying {
        return fail(e::INVALID_PARAMETER);
    }

    // Serialize both window identities with free_window, which retires this
    // slot under the same table lock. Never call back into USER while locked.
    window::with_position_targets(&w, Some(&shell), |_| {
        let mut st = SHELL_PTP_STATE.lock().unwrap_or_else(|p| p.into_inner());
        if !is_register {
            if st.listener.as_ref().is_some_and(|l| l.hwnd == h) {
                st.listener = None;
            }
            return TRUE;
        }
        if st.listener.is_some() {
            return FALSE;
        }
        st.listener = Some(ShellPtpListener {
            hwnd: h,
            window: Arc::downgrade(&w),
            tid: w.tid,
            grant: Arc::new(()),
            shell_hwnd: shell.hwnd,
            shell_window: Arc::downgrade(&shell),
        });
        TRUE
    }).unwrap_or_else(|| fail(e::INVALID_WINDOW_HANDLE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{HANDLE, LPCWSTR};
    use crate::user32::input::ext::{
        initialize_input_device_injection, inject_device_input, remove_input_device,
        InputInjectionValue, UsageProperties,
    };
    use crate::user32::{
        class, cursor, input, message, ws, MSG, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ptr::{null, null_mut};

    const PM_REMOVE: u32 = 0x0001;
    const WM_POINTERUPDATE: u32 = 0x0245;
    const WM_POINTERDOWN: u32 = 0x0246;
    const WM_POINTERUP: u32 = 0x0247;
    const WM_POINTERLEAVE: u32 = 0x024A;
    const PT_TOUCHPAD: u32 = 5;

    const HID_PAGE_GD: u16 = 0x01;
    const HID_USAGE_X: u16 = 0x30;
    const HID_USAGE_Y: u16 = 0x31;
    const HID_PAGE_BTN: u16 = 0x09;
    const HID_USAGE_BTN1: u16 = 0x01;
    const HID_PAGE_DIG: u16 = 0x0D;
    const HID_USAGE_TOUCHPAD: u16 = 0x05;
    const HID_USAGE_TIP: u16 = 0x42;
    const HID_USAGE_CONF: u16 = 0x47;
    const HID_USAGE_CID: u16 = 0x51;
    const HID_USAGE_CMAX: u16 = 0x55;

    struct StateResetGuard;

    impl StateResetGuard {
        fn new() -> Self {
            Self::clear();
            Self
        }

        fn clear() {
            SHELL_PTP_STATE
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .listener = None;
        }
    }

    impl Drop for StateResetGuard {
        fn drop(&mut self) {
            Self::clear();
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn register_class(name: &str) -> Vec<u16> {
        let cls = wide_z(name);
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
        cls
    }

    unsafe fn make_window(cls: &[u16], style: u32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            x,
            y,
            w,
            h,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    fn ptp_props() -> Vec<UsageProperties> {
        let mk = |page, usage, lo, hi| UsageProperties {
            level: 1,
            page,
            usage,
            logical_minimum: lo,
            logical_maximum: hi,
            unit: 0,
            exponent: 0,
            count: 1,
            physical_minimum: lo,
            physical_maximum: hi,
        };
        vec![
            mk(HID_PAGE_GD, HID_USAGE_X, 0, 1000),
            mk(HID_PAGE_GD, HID_USAGE_Y, 0, 1000),
            mk(HID_PAGE_DIG, HID_USAGE_TIP, 0, 1),
            mk(HID_PAGE_DIG, HID_USAGE_CONF, 0, 1),
            mk(HID_PAGE_DIG, HID_USAGE_CID, 0, 5),
            mk(HID_PAGE_DIG, HID_USAGE_CMAX, 1, 5),
            mk(HID_PAGE_BTN, HID_USAGE_BTN1, 0, 1),
        ]
    }

    fn push_contact(
        out: &mut Vec<InputInjectionValue>,
        idx: u16,
        cid: i32,
        x: i32,
        y: i32,
        tip: i32,
    ) {
        out.push(InputInjectionValue {
            page: HID_PAGE_DIG,
            usage: HID_USAGE_CID,
            value: cid,
            index: idx,
        });
        out.push(InputInjectionValue {
            page: HID_PAGE_DIG,
            usage: HID_USAGE_TIP,
            value: tip,
            index: idx,
        });
        out.push(InputInjectionValue {
            page: HID_PAGE_DIG,
            usage: HID_USAGE_CONF,
            value: 1,
            index: idx,
        });
        out.push(InputInjectionValue {
            page: HID_PAGE_GD,
            usage: HID_USAGE_X,
            value: x,
            index: idx,
        });
        out.push(InputInjectionValue {
            page: HID_PAGE_GD,
            usage: HID_USAGE_Y,
            value: y,
            index: idx,
        });
    }

    unsafe fn drain_pointer_msgs(hwnd: HWND) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        let mut msg = std::mem::zeroed::<MSG>();
        while message::PeekMessageW(&mut msg, hwnd, WM_POINTERUPDATE, WM_POINTERLEAVE, PM_REMOVE)
            != FALSE
        {
            out.push((msg.message, (msg.wparam & 0xFFFF) as u32));
            assert!(out.len() < 512, "pointer queue drain did not settle");
        }
        out
    }

    #[test]
    fn register_shell_ptp_listener_validation_and_error_precedence() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = StateResetGuard::new();

        std::thread::spawn(|| unsafe {
            let cls = register_class("container453_valid_cls");
            let shell = make_window(&cls, ws::POPUP, 0, 0, 40, 40);
            let listener_a = make_window(&cls, ws::POPUP | ws::VISIBLE, 10, 10, 80, 80);
            let listener_b = make_window(&cls, ws::POPUP | ws::VISIBLE, 100, 10, 80, 80);

            // Clear any preexisting shell window from earlier tests.
            let prev_shell = window::GetShellWindow();
            if !prev_shell.is_null() {
                let _ = window::DestroyWindow(prev_shell);
            }

            // 1. ValidateHwnd runs before IsShellProcess.
            teb::set_last_error(0);
            assert_eq!(NtUserRegisterShellPTPListener(null_mut(), TRUE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            teb::set_last_error(0);
            assert_eq!(
                NtUserRegisterShellPTPListener(0x00DE_AD00usize as HWND, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // 2. Valid windows & DESKTOP_HWND fail with ERROR_ACCESS_DENIED before SetShellWindow.
            teb::set_last_error(0);
            assert_eq!(NtUserRegisterShellPTPListener(listener_a, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            teb::set_last_error(0);
            assert_eq!(NtUserRegisterShellPTPListener(listener_a, FALSE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            teb::set_last_error(0);
            assert_eq!(
                NtUserRegisterShellPTPListener(window::DESKTOP_HWND as HWND, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 3. Establish guest shell process identity.
            assert_eq!(window::SetShellWindow(shell), TRUE);

            // DESKTOP_HWND is system-owned -> ERROR_INVALID_PARAMETER (87).
            teb::set_last_error(0);
            assert_eq!(
                NtUserRegisterShellPTPListener(window::DESKTOP_HWND as HWND, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // 4. Positive registration preserves LastError and activates grant.
            teb::set_last_error(0x4530_0001);
            assert_eq!(NtUserRegisterShellPTPListener(listener_a, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x4530_0001);

            let arc_a = window::get(listener_a as usize).expect("listener_a live");
            let grant_a = listener_grant_for(&arc_a).expect("listener_a grant");
            let grant_a_weak = Arc::downgrade(&grant_a);
            drop(grant_a);
            assert!(grant_a_weak.upgrade().is_some());

            // 5. Duplicate registration (same or different window) returns FALSE preserving LastError.
            teb::set_last_error(0x4530_0002);
            assert_eq!(NtUserRegisterShellPTPListener(listener_a, TRUE), FALSE);
            assert_eq!(teb::last_error(), 0x4530_0002);

            teb::set_last_error(0x4530_0003);
            assert_eq!(NtUserRegisterShellPTPListener(listener_b, TRUE), FALSE);
            assert_eq!(teb::last_error(), 0x4530_0003);

            // 6. Mismatched unregister returns TRUE preserving LastError without clearing listener_a.
            teb::set_last_error(0x4530_0004);
            assert_eq!(NtUserRegisterShellPTPListener(listener_b, FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x4530_0004);
            assert!(grant_a_weak.upgrade().is_some());
            assert!(listener_grant_for(&arc_a).is_some());

            // 7. Matching unregister returns TRUE preserving LastError and revokes grant immediately.
            teb::set_last_error(0x4530_0005);
            assert_eq!(NtUserRegisterShellPTPListener(listener_a, FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x4530_0005);
            assert!(grant_a_weak.upgrade().is_none());
            assert!(listener_grant_for(&arc_a).is_none());

            // Idempotent second unregister preserves LastError.
            teb::set_last_error(0x4530_0006);
            assert_eq!(NtUserRegisterShellPTPListener(listener_a, FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x4530_0006);

            // 8. Different window can now register, including cross-thread same-process window.
            let (tx, rx) = std::sync::mpsc::channel::<usize>();
            let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let wcls = register_class("container453_worker_cls");
                let whwnd = make_window(&wcls, ws::POPUP | ws::VISIBLE, 10, 10, 50, 50);
                tx.send(whwnd as usize).unwrap();
                done_rx.recv().unwrap();
                let _ = window::DestroyWindow(whwnd);
                let _ = class::UnregisterClassW(wcls.as_ptr(), null_mut());
            });
            let worker_hwnd = rx.recv().unwrap() as HWND;
            teb::set_last_error(0x4530_0007);
            assert_eq!(NtUserRegisterShellPTPListener(worker_hwnd, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x4530_0007);
            assert_eq!(NtUserRegisterShellPTPListener(worker_hwnd, FALSE), TRUE);
            done_tx.send(()).unwrap();
            worker.join().unwrap();

            assert_eq!(window::DestroyWindow(listener_b), TRUE);
            assert_eq!(window::DestroyWindow(listener_a), TRUE);
            assert_eq!(window::DestroyWindow(shell), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn shell_ptp_listener_revocation_on_window_and_shell_destroy() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = StateResetGuard::new();

        std::thread::spawn(|| unsafe {
            let cls = register_class("container453_revoke_cls");
            let prev_shell = window::GetShellWindow();
            if !prev_shell.is_null() {
                let _ = window::DestroyWindow(prev_shell);
            }
            let shell = make_window(&cls, ws::POPUP, 0, 0, 40, 40);
            let listener_a = make_window(&cls, ws::POPUP | ws::VISIBLE, 10, 10, 80, 80);
            let listener_b = make_window(&cls, ws::POPUP | ws::VISIBLE, 100, 10, 80, 80);

            assert_eq!(window::SetShellWindow(shell), TRUE);
            assert_eq!(NtUserRegisterShellPTPListener(listener_a, TRUE), TRUE);

            // Only 3- and 4-finger counts resolve the shell PTP target.
            assert!(resolve_shell_ptp_target(1).is_none());
            assert!(resolve_shell_ptp_target(2).is_none());
            assert!(resolve_shell_ptp_target(5).is_none());
            let (t3, _, _) = resolve_shell_ptp_target(3).expect("3-finger target");
            assert_eq!(t3.hwnd, listener_a as usize);
            let (t4, _, _) = resolve_shell_ptp_target(4).expect("4-finger target");
            assert_eq!(t4.hwnd, listener_a as usize);

            let grant_a = listener_grant_for(&t3).expect("grant_a");
            let weak_a = Arc::downgrade(&grant_a);
            drop(grant_a);

            // Destroy listener_a -> immediate revocation and slot release.
            assert_eq!(window::DestroyWindow(listener_a), TRUE);
            assert!(weak_a.upgrade().is_none());
            assert!(resolve_shell_ptp_target(3).is_none());

            teb::set_last_error(0);
            assert_eq!(NtUserRegisterShellPTPListener(listener_a, TRUE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // listener_b can now register cleanly.
            assert_eq!(NtUserRegisterShellPTPListener(listener_b, TRUE), TRUE);
            let (tb, _, _) = resolve_shell_ptp_target(3).expect("listener_b active");
            assert_eq!(tb.hwnd, listener_b as usize);
            let weak_b = Arc::downgrade(&listener_grant_for(&tb).expect("grant_b"));

            // Destroy shell window -> revokes active listener and shell privilege.
            assert_eq!(window::DestroyWindow(shell), TRUE);
            assert!(weak_b.upgrade().is_none());
            assert!(resolve_shell_ptp_target(3).is_none());

            teb::set_last_error(0);
            assert_eq!(NtUserRegisterShellPTPListener(listener_b, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(window::DestroyWindow(listener_b), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn shell_ptp_listener_routes_real_hid_3_and_4_finger_contacts() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = StateResetGuard::new();

        std::thread::spawn(|| unsafe {
            let cls = register_class("container453_hid_cls");
            let prev_shell = window::GetShellWindow();
            if !prev_shell.is_null() {
                let _ = window::DestroyWindow(prev_shell);
            }
            let shell = make_window(&cls, ws::POPUP, 0, 0, 40, 40);
            // Notice: listener intentionally does NOT call NtUserRegisterPrecisionTouchpadWindow
            // or NtUserRegisterTouchPadCapable; retail IsPTPAllowedOnThread grants PT_TOUCHPAD
            // delivery to the registered shell PTP listener directly.
            let listener = make_window(&cls, ws::POPUP | ws::VISIBLE, 40, 40, 200, 200);
            let app = make_window(&cls, ws::POPUP | ws::VISIBLE, 300, 40, 200, 200);

            assert_eq!(window::SetShellWindow(shell), TRUE);
            assert_eq!(NtUserRegisterShellPTPListener(listener, TRUE), TRUE);
            assert_eq!(cursor::SetCursorPos(350, 100), TRUE);

            let props = ptp_props();
            let mut hdev: HANDLE = null_mut();
            assert_eq!(
                initialize_input_device_injection(
                    HID_PAGE_DIG,
                    HID_USAGE_TOUCHPAD,
                    props.as_ptr(),
                    props.len() as u32,
                    null_mut(),
                    3,
                    &mut hdev,
                ),
                TRUE
            );
            assert!(!hdev.is_null());

            // 1. 1-finger contact must NOT route WM_POINTER* to shell listener.
            let mut one = Vec::new();
            push_contact(&mut one, 0, 1, 200, 200, 1);
            assert_eq!(
                inject_device_input(hdev, one.as_ptr(), one.len() as u32),
                TRUE
            );
            let mut one_up = Vec::new();
            push_contact(&mut one_up, 0, 1, 200, 200, 0);
            assert_eq!(
                inject_device_input(hdev, one_up.as_ptr(), one_up.len() as u32),
                TRUE
            );
            assert!(drain_pointer_msgs(listener).is_empty());

            // 2. 3-finger down + update + up routes real PT_TOUCHPAD WM_POINTER* to shell listener.
            let mut three_down = Vec::new();
            push_contact(&mut three_down, 0, 1, 200, 400, 1);
            push_contact(&mut three_down, 1, 2, 400, 400, 1);
            push_contact(&mut three_down, 2, 3, 600, 400, 1);
            assert_eq!(
                inject_device_input(hdev, three_down.as_ptr(), three_down.len() as u32),
                TRUE
            );

            let mut three_move = Vec::new();
            push_contact(&mut three_move, 0, 1, 240, 360, 1);
            push_contact(&mut three_move, 1, 2, 440, 360, 1);
            push_contact(&mut three_move, 2, 3, 640, 360, 1);
            assert_eq!(
                inject_device_input(hdev, three_move.as_ptr(), three_move.len() as u32),
                TRUE
            );

            let mut three_up = Vec::new();
            push_contact(&mut three_up, 0, 1, 240, 360, 0);
            push_contact(&mut three_up, 1, 2, 440, 360, 0);
            push_contact(&mut three_up, 2, 3, 640, 360, 0);
            assert_eq!(
                inject_device_input(hdev, three_up.as_ptr(), three_up.len() as u32),
                TRUE
            );

            let mut downs = 0usize;
            let mut updates = 0usize;
            let mut ups = 0usize;
            let mut msg = std::mem::zeroed::<MSG>();
            while message::PeekMessageW(
                &mut msg,
                listener,
                WM_POINTERUPDATE,
                WM_POINTERLEAVE,
                PM_REMOVE,
            ) != FALSE
            {
                let pid = (msg.wparam & 0xFFFF) as u32;
                if msg.message == WM_POINTERDOWN {
                    downs += 1;
                    let mut ptype = 0u32;
                    assert_eq!(input::GetPointerType(pid, &mut ptype), TRUE);
                    assert_eq!(ptype, PT_TOUCHPAD);
                    let mut info = [0u8; 96];
                    assert_eq!(input::GetPointerInfo(pid, info.as_mut_ptr()), TRUE);
                    assert_eq!(u32::from_le_bytes(info[0..4].try_into().unwrap()), PT_TOUCHPAD);
                    assert_eq!(
                        u64::from_le_bytes(info[24..32].try_into().unwrap()) as usize,
                        listener as usize
                    );
                } else if msg.message == WM_POINTERUPDATE {
                    updates += 1;
                } else if msg.message == WM_POINTERUP {
                    ups += 1;
                }
            }
            assert_eq!(downs, 3);
            assert_eq!(updates, 3);
            assert_eq!(ups, 3);
            assert!(drain_pointer_msgs(app).is_empty());

            // 2b. 4-finger gesture also routes real PT_TOUCHPAD WM_POINTER* to shell listener.
            let mut four_down = Vec::new();
            push_contact(&mut four_down, 0, 1, 150, 400, 1);
            push_contact(&mut four_down, 1, 2, 350, 400, 1);
            push_contact(&mut four_down, 2, 3, 550, 400, 1);
            push_contact(&mut four_down, 3, 4, 750, 400, 1);
            assert_eq!(
                inject_device_input(hdev, four_down.as_ptr(), four_down.len() as u32),
                TRUE
            );
            let mut four_up = Vec::new();
            push_contact(&mut four_up, 0, 1, 150, 400, 0);
            push_contact(&mut four_up, 1, 2, 350, 400, 0);
            push_contact(&mut four_up, 2, 3, 550, 400, 0);
            push_contact(&mut four_up, 3, 4, 750, 400, 0);
            assert_eq!(
                inject_device_input(hdev, four_up.as_ptr(), four_up.len() as u32),
                TRUE
            );
            let four_msgs = drain_pointer_msgs(listener);
            let four_downs = four_msgs.iter().filter(|&&(m, _)| m == WM_POINTERDOWN).count();
            let four_ups = four_msgs.iter().filter(|&&(m, _)| m == WM_POINTERUP).count();
            assert_eq!(four_downs, 4);
            assert_eq!(four_ups, 4);

            // 3. Unregister revokes subsequent 3-/4-finger shell delivery immediately.
            assert_eq!(NtUserRegisterShellPTPListener(listener, FALSE), TRUE);
            assert_eq!(
                inject_device_input(hdev, three_down.as_ptr(), three_down.len() as u32),
                TRUE
            );
            assert_eq!(
                inject_device_input(hdev, three_up.as_ptr(), three_up.len() as u32),
                TRUE
            );
            assert!(drain_pointer_msgs(listener).is_empty());

            assert!(remove_input_device(hdev as usize));
            assert_eq!(window::DestroyWindow(app), TRUE);
            assert_eq!(window::DestroyWindow(listener), TRUE);
            assert_eq!(window::DestroyWindow(shell), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }
}
