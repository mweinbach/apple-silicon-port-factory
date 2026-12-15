//! Guest-local Win64 `win32u.dll` IAM (Input/Activation Management) and SWM
//! (Shell Window Management) prerequisite syscalls (`win32u::iam284`).
//!
//! # Implemented exports (4 `win32u.dll` syscalls)
//! - `win32u!NtUserAcquireIAMKey(key_out: *mut u64) -> BOOL`:
//!   single-use retrieval of the 64-bit desktop IAM key generated when a genuine
//!   guest shell window is registered via `NtUserSetShellWindowEx`. Enforces
//!   shell-process identity, live shell window, unacquired key state, and
//!   4-byte-aligned writable user output probing (`ProbeForWrite(out, 8, 4)`)
//!   before consuming the key and binding `ptiIAM` to the calling thread.
//! - `win32u!NtUserEnableIAMAccess(key_in: *const u64, enable: BOOL) -> BOOL`:
//!   reads the caller-supplied 64-bit key first (`ERROR_INVALID_PARAMETER` on
//!   fault), validates shell identity, acquired-key state, and exact key match
//!   (`ERROR_ACCESS_DENIED`), then inserts or removes the calling thread in the
//!   desktop's `gIAMThreadList`.
//! - `win32u!NtUserRegisterWindowArrangementCallout(hwnd: HWND, register: BOOL) -> BOOL`:
//!   registers or unregisters the desktop's Shell Window Management arrangement
//!   callout window, enforcing `ValidateHwnd`, job UI restrictions,
//!   `IAMThreadAccessGranted`, `IsShellProcess`, `IsIAMThread` (exact thread
//!   that acquired the IAM key), thread window ownership, `IsMessageOnlyWindow`,
//!   and Per-Monitor DPI awareness (`(dpi_context & 0xf) == 2`).
//! - `win32u!NtUserEnableShellWindowManagementBehavior(mask: u32, flags: u32) -> BOOL`:
//!   enforces `IAMThreadAccessGranted`, 19041 reserved-bit checks
//!   (`flags & !0x1000_00FF == 0`), and live callout-window state
//!   (`ERROR_INVALID_STATE` when enabling nonzero bits without a callout window),
//!   and drives `SWMB_WINDOW_GROUPING (0x80)` initialization/teardown in
//!   `win32u::groups282` and live sizing cooperation in `win32u::moves294`.
//!
//! # Primary factual ABI & privilege evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 10 `10.0.19041.329` `win32kfull.sys` + `win32kfull.pdb`:
//!   - `NtUserSetShellWindowEx` (`0x31f60`) -> `xxxSetShellWindow` (`0x32110`) ->
//!     `CleanupIAMAccess` (`0x32430`) + `xxxGenerateIAMKey` (`0x322bc`,
//!     `SystemPrng` 8 bytes into `rpdesk+0x118`, `fIAMKeyValid` at `+0x110 = 1`).
//!   - `NtUserAcquireIAMKey` (`0x1274b0`, cold `0x1bb0ce..0x1bb150`, SEH filter
//!     `0x15dd5a` -> `0x127557`): checks `spwndShell != NULL`, `ppiShellProcess`,
//!     `ptiIAM (+0x120) == NULL`, `fIAMKeyValid (+0x110) != 0` (`ERROR_ACCESS_DENIED`),
//!     calls `ProbeForWrite(out, 8, 4)`, stores key, then clears `fIAMKeyValid`
//!     and binds `ptiIAM = gptiCurrent`. Fault returns `FALSE` without touching
//!     `LastError` or consuming the key.
//!   - `NtUserEnableIAMAccess` (`0x101e40`, SEH `0x101e63..0x101e8c` ->
//!     `0x101e8e` `ERROR_INVALID_PARAMETER`) -> `_EnableIAMThreadAccess`
//!     (`0x101f44`): checks key match + acquired state (`ERROR_ACCESS_DENIED`);
//!     `enable != 0` inserts into `gIAMThreadList` (`TRUE`), `enable == 0`
//!     removes (`TRUE`) or returns `FALSE` without changing `LastError` if absent.
//!   - `_RegisterWindowArrangementCallout` (`0x32310`, cold `0x17053a..0x170580`,
//!     `apfnSimpleCall[103]`) & Windows 11 `10.0.22000.194`
//!     `NtUserRegisterWindowArrangementCallout` (`0xf44b0` -> `0xf4574`):
//!     `ValidateHwnd`, restricted-process check, `IAMThreadAccessGranted`,
//!     duplicate -> `ERROR_ALREADY_REGISTERED (0x4DA = 1242)`, owner TID,
//!     `IsShellProcess`, `IsIAMThread`, `IsMessageOnlyWindow`,
//!     `(dpiContext & 0xf) == 2` (`ERROR_INVALID_PARAMETER`), and unregister
//!     idempotency when no callout is registered or `SetWindow(desktop, NULL)`
//!     clearing `swm_behavior = 0`.
//!   - `_EnableShellWindowManagementBehavior` (`0x128600`, cold `0x1bb714..0x1bb765`,
//!     `apfnSimpleCall[139]`) & Windows 11 `10.0.22000.194`
//!     `NtUserEnableShellWindowManagementBehavior` (`0x104600`):
//!     `IAMThreadAccessGranted`, `flags & 0xefffff00 != 0` ->
//!     `ERROR_INVALID_PARAMETER`, `next = (old & !mask) | (flags & mask)`,
//!     `next != 0 && callout == NULL` -> zeroes `swm_behavior` +
//!     `ERROR_INVALID_STATE (0x139F = 5023)`, and bit `0x80` edge toggles
//!     `WindowGroupingFeature::{Initialize,UnInitialize}WindowGroupFunctionality`.
//!   - Destruction hooks: `xxxFreeWindow` (`0x0ac8e8 -> 0x0ad876`) calls
//!     `CleanupIAMAccess` on shell-window teardown (clearing `gIAMThreadList`,
//!     `ptiIAM`, callout window, `swm_behavior`, and empty window groups), and
//!     (`0x0ac941 -> 0x196de2`) calls `ShellWindowManagement::SetWindow(desktop, NULL)`
//!     on callout-window teardown.
//!
//! # Lock ordering
//! Strictly `IAM_STATE -> GROUP_STATE`. Neither lock is held while calling into
//! `user32::window` (`table()` / `Window::data()`) to avoid lock inversions.

use crate::kernel32::{memory, process};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{e, misc as u32_misc, set_error, window, ws};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

/// `ERROR_ALREADY_REGISTERED` (`0x4DA`).
const ERROR_ALREADY_REGISTERED: u32 = 1242;
/// `ERROR_INVALID_STATE` (`0x139F`).
const ERROR_INVALID_STATE: u32 = 5023;

/// Valid `flags` bits accepted by 19041.329 `_EnableShellWindowManagementBehavior`
/// (`test r10d, 0xefffff00; jne ERROR_INVALID_PARAMETER`).
const SWMB_VALID_VALUE_MASK_19041: u32 = 0x1000_00FF;
/// `SWMB_WINDOW_GROUPING` bit (`0x80`) controlling `CWindowGroupManager`.
const SWMB_WINDOW_GROUPING: u32 = 0x80;
const SWMB_SIZING: u32 = 0x40;
const SWMB_DISABLE_SIZING: u32 = 0x08;

pub(super) struct IamState {
    desktop_gen: u64,
    shell_hwnd: usize,
    iam_key: u64,
    key_available: bool,
    iam_owner_tid: Option<u32>,
    iam_threads: HashMap<u32, u64>,
    callout_hwnd: usize,
    callout_generation: u64,
    swm_behavior: u32,
}

impl IamState {
    pub(super) fn has_callout(&self) -> bool {
        self.callout_hwnd != 0
    }

    pub(super) fn behavior_enabled(&self, mask: u32) -> bool {
        self.callout_hwnd != 0 && (self.swm_behavior & mask) != 0
    }

    pub(super) fn desktop_gen(&self) -> u64 {
        self.desktop_gen
    }

    pub(super) fn callout_hwnd(&self) -> usize {
        self.callout_hwnd
    }

    pub(super) fn callout_generation(&self) -> u64 {
        self.callout_generation
    }

    fn new() -> Self {
        Self {
            desktop_gen: 0,
            shell_hwnd: 0,
            iam_key: 0,
            key_available: false,
            iam_owner_tid: None,
            iam_threads: HashMap::new(),
            callout_hwnd: 0,
            callout_generation: 0,
            swm_behavior: 0,
        }
    }

    fn cleanup_locked(&mut self) {
        self.iam_threads.clear();
        self.iam_owner_tid = None;
        self.key_available = false;
        self.iam_key = 0;
        self.shell_hwnd = 0;
        super::filter292::cleanup_filters();
        super::shell286::clear_fallback();
        self.clear_callout();
    }

    fn is_iam_granted_locked(&self, tid: u32) -> bool {
        self.shell_hwnd != 0
            && self.iam_owner_tid.is_some()
            && self.iam_threads.get(&tid).copied() == Some(self.desktop_gen)
    }

    fn clear_callout(&mut self) {
        self.callout_generation = self.callout_generation.wrapping_add(1);
        self.callout_hwnd = 0;
        self.swm_behavior = 0;
        super::groups282::cleanup_empty_groups();
    }
}

fn state() -> &'static Mutex<IamState> {
    static STATE: OnceLock<Mutex<IamState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(IamState::new()))
}

fn generate_iam_key() -> u64 {
    let mut key = 0u64;
    while key == 0 {
        unsafe {
            libc::arc4random_buf((&mut key as *mut u64).cast::<c_void>(), 8);
        }
    }
    key
}

pub(super) fn is_eligible_shell_window(w: &window::Window) -> bool {
    let d = w.data();
    w.hwnd != window::DESKTOP_HWND
        && !d.destroying
        && !d.message_only
        && (d.style & ws::CHILD) == 0
        && (d.parent == 0 || d.parent == window::DESKTOP_HWND)
        && d.owner == 0
        && !d.topmost
}

/// Lifecycle hook invoked from `user32::window::desktop::SetShellWindowEx`
/// immediately after publishing a new guest shell window (`xxxSetShellWindow`:
/// `CleanupIAMAccess` followed by `xxxGenerateIAMKey`).
pub(crate) fn on_shell_window_set(shell: &window::Window) {
    let eligible = is_eligible_shell_window(shell);
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.cleanup_locked();
    if eligible {
        let next_gen = g.desktop_gen.wrapping_add(1);
        g.desktop_gen = if next_gen == 0 { 1 } else { next_gen };
        g.shell_hwnd = shell.hwnd;
        g.iam_key = generate_iam_key();
        g.key_available = true;
    }
}

/// Lifecycle hook invoked from `user32::window::free_window` when any guest
/// window is torn down (`xxxFreeWindow` shell/callout cleanup +
/// `WindowGroupingWindowManagement::HandleWindowDestruction`).
pub(crate) fn retire_iam_window(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if g.shell_hwnd == hwnd {
        g.cleanup_locked();
    } else if g.callout_hwnd == hwnd {
        g.clear_callout();
    }
    super::groups282::on_window_destroyed(hwnd);
    super::policy286::on_window_destroyed(hwnd);
    super::filter292::on_window_destroyed(hwnd);
    super::shell286::retire_fallback_window(hwnd);
}

/// Lifecycle hook invoked from `user32::message::detach_queue` when a guest
/// thread exits, removing its `gIAMThreadList` entry and releasing `ptiIAM`.
pub(crate) fn retire_iam_thread(tid: u32) {
    if tid == 0 {
        return;
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.iam_threads.remove(&tid);
    if g.iam_owner_tid == Some(tid) {
        super::filter292::cleanup_filters();
        super::shell286::clear_fallback();
        g.iam_owner_tid = None;
        g.iam_threads.clear();
        g.clear_callout();
    }
}

/// Internal check matching `win32kfull!IAMThreadAccessGranted(gptiCurrent)`
/// (`10.0.19041.329` RVA `0x873c4`).
pub(super) fn iam_access(tid: u32) -> Option<std::sync::MutexGuard<'static, IamState>> {
    // Shell changes and window teardown publish under the window table
    // write lock. Lock order: window table -> IAM -> groups.
    let g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.is_iam_granted_locked(tid).then_some(g)
}

pub(super) fn same_track_callout_active(
    caller_tid: u32,
    desktop_gen: u64,
    callout_hwnd: usize,
    callout_gen: u64,
    required_mask: u32,
) -> bool {
    let g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.desktop_gen == desktop_gen
        && g.is_iam_granted_locked(caller_tid)
        && g.callout_hwnd != 0
        && g.callout_hwnd == callout_hwnd
        && g.callout_generation == callout_gen
        && (g.swm_behavior & required_mask) == required_mask
}

pub(super) fn custom_dock_grant_valid(
    registrar_tid: u32,
    desktop_gen: u64,
    callout_gen: u64,
) -> bool {
    let g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.desktop_gen == desktop_gen
        && g.callout_generation == callout_gen
        && g.is_iam_granted_locked(registrar_tid)
}

/// Keep the registration pinned while binding or updating a live drag.
/// Callers entering the window table must do so before taking this lock.
pub(super) fn with_sizing_callout<T>(f: impl FnOnce(usize, u64, bool) -> T) -> Option<T> {
    let tid = teb::thread_id();
    let g = state().lock().unwrap_or_else(|e| e.into_inner());
    (g.callout_hwnd != 0 && g.swm_behavior & (SWMB_SIZING | SWMB_DISABLE_SIZING) == SWMB_SIZING)
        .then(|| f(g.callout_hwnd, g.callout_generation, g.is_iam_granted_locked(tid)))
}

pub(crate) fn has_iam_owner() -> bool {
    state().lock().unwrap_or_else(|e| e.into_inner()).iam_owner_tid.is_some()
}

pub(super) fn swm_window_behavior_access(tid: u32) -> Option<std::sync::MutexGuard<'static, IamState>> {
    let g = state().lock().unwrap_or_else(|e| e.into_inner());
    // Only the IAM owner can register the callout. Its lifetime is
    // independent of that thread temporarily revoking its own IAM grant.
    (g.is_iam_granted_locked(tid) || (g.callout_hwnd != 0 && g.iam_owner_tid == Some(tid)))
        .then_some(g)
}

impl IamState {
    pub(super) fn is_owner(&self, tid: u32) -> bool {
        self.iam_owner_tid == Some(tid)
    }

    pub(super) fn grouping_active(&self) -> bool {
        self.callout_hwnd != 0 && self.swm_behavior & SWMB_WINDOW_GROUPING != 0
    }
}

#[inline]
fn probe_for_write_u64_aligned4(ptr: *mut u64) -> bool {
    let addr = ptr as usize;
    addr != 0
        && (addr & 3) == 0
        && addr.checked_add(std::mem::size_of::<u64>()).is_some()
        && memory::guest_io_accessible(addr, std::mem::size_of::<u64>(), true)
}

#[inline]
fn guest_readable_u64(ptr: *const u64) -> bool {
    let addr = ptr as usize;
    addr != 0
        && addr.checked_add(std::mem::size_of::<u64>()).is_some()
        && memory::guest_io_accessible(addr, std::mem::size_of::<u64>(), false)
}

/// Acquires the single-use 64-bit IAM key for the current guest shell process
/// (`win32kfull!NtUserAcquireIAMKey`, `10.0.19041.329` RVA `0x1274b0`,
/// `10.0.22000.194` RVA `0x116390`).
pub unsafe extern "win64" fn NtUserAcquireIAMKey(key_out: *mut u64) -> BOOL {
    let current_shell = window::GetShellWindow() as usize;
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());

    if g.shell_hwnd == 0
        || g.shell_hwnd != current_shell
        || g.iam_owner_tid.is_some()
        || !g.key_available
    {
        drop(g);
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    if !probe_for_write_u64_aligned4(key_out)
        || memory::write_guest_io_bytes(key_out.cast::<u8>(), &g.iam_key.to_le_bytes()).is_err()
    {
        // Retail SEH filter (0x15dd5a -> 0x127557) returns FALSE without
        // modifying LastError and without consuming fIAMKeyValid / ptiIAM.
        return FALSE;
    }

    g.key_available = false;
    g.iam_owner_tid = Some(teb::thread_id());
    TRUE
}

/// Grants or revokes IAM thread access for the calling thread in the guest
/// shell process (`win32kfull!NtUserEnableIAMAccess`, `10.0.19041.329` RVA
/// `0x101e40`).
pub unsafe extern "win64" fn NtUserEnableIAMAccess(key_in: *const u64, enable: BOOL) -> BOOL {
    let mut key_bytes = [0u8; 8];
    if !guest_readable_u64(key_in)
        || memory::read_guest_io_bytes(key_in.cast::<u8>(), &mut key_bytes).is_err()
    {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let supplied_key = u64::from_le_bytes(key_bytes);

    let current_shell = window::GetShellWindow() as usize;
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());

    if g.shell_hwnd == 0
        || g.shell_hwnd != current_shell
        || g.iam_owner_tid.is_none()
        || supplied_key != g.iam_key
    {
        drop(g);
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    let tid = teb::thread_id();
    if enable != FALSE {
        if !g.iam_threads.contains_key(&tid) && (g.iam_threads.len() >= 65536 || g.iam_threads.try_reserve(1).is_err()) {
            set_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
        let generation = g.desktop_gen;
        g.iam_threads.insert(tid, generation);
        TRUE
    } else if g.iam_threads.remove(&tid).is_some() {
        TRUE
    } else {
        // Retail _EnableIAMThreadAccess (0x101f5c..0x101f96) returns FALSE
        // without changing LastError when disabling a thread not in gIAMThreadList.
        FALSE
    }
}

/// Registers or unregisters the Shell Window Management window-arrangement
/// callout window (`win32kfull!_RegisterWindowArrangementCallout`,
/// `10.0.19041.329` RVA `0x32310`; `win32kfull!NtUserRegisterWindowArrangementCallout`,
/// `10.0.22000.194` RVA `0xf44b0`).
pub unsafe extern "win64" fn NtUserRegisterWindowArrangementCallout(
    hwnd: HWND,
    register: BOOL,
) -> BOOL {
    let h = hwnd as usize;
    let (w_tid, is_message_only, dpi_awareness) = if h == window::DESKTOP_HWND {
        (0u32, false, -1i32)
    } else {
        let Some(w) = window::get(h) else {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        };
        let msg_only = w.data().message_only;
        let dpi_ctx = u32_misc::GetWindowDpiAwarenessContext(hwnd);
        let awareness = u32_misc::GetAwarenessFromDpiAwarenessContext(dpi_ctx);
        (w.tid, msg_only, awareness)
    };

    if !process::job_allows_session_handle(h) {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    let tid = teb::thread_id();
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());

    if !g.is_iam_granted_locked(tid) {
        drop(g);
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    if register == FALSE {
        if g.callout_hwnd == 0 {
            return TRUE;
        }
        if g.callout_hwnd != h || h == window::DESKTOP_HWND || w_tid != tid {
            drop(g);
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        g.clear_callout();
        return TRUE;
    }

    if g.callout_hwnd != 0 {
        drop(g);
        set_error(ERROR_ALREADY_REGISTERED);
        return FALSE;
    }
    if h == window::DESKTOP_HWND
        || w_tid != tid
        || g.iam_owner_tid != Some(tid)
    {
        drop(g);
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    if !is_message_only || dpi_awareness != 2 {
        drop(g);
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    g.callout_generation = g.callout_generation.wrapping_add(1);
    g.callout_hwnd = h;
    TRUE
}

/// Enables or disables Shell Window Management desktop behavior bits
/// (`win32kfull!_EnableShellWindowManagementBehavior`, `10.0.19041.329` RVA
/// `0x128600`; `win32kfull!NtUserEnableShellWindowManagementBehavior`,
/// `10.0.22000.194` RVA `0x104600`).
///
/// Toggling `SWMB_WINDOW_GROUPING (0x80)` initializes or tears down the
/// guest `CWindowGroupManager` in `win32u::groups282`.
pub unsafe extern "win64" fn NtUserEnableShellWindowManagementBehavior(
    mask: u32,
    flags: u32,
) -> BOOL {
    let tid = teb::thread_id();
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());

    if !g.is_iam_granted_locked(tid) {
        drop(g);
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    if (flags & !SWMB_VALID_VALUE_MASK_19041) != 0 {
        drop(g);
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let old = g.swm_behavior;
    let next = (old & !mask) | (flags & mask);
    if next & !(SWMB_WINDOW_GROUPING | SWMB_SIZING | SWMB_DISABLE_SIZING) != 0 {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if next != 0 && g.callout_hwnd == 0 {
        g.swm_behavior = 0;
        drop(g);
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }

    let changed = old ^ next;
    g.swm_behavior = next;
    if (changed & SWMB_WINDOW_GROUPING) != 0 {
        if g.callout_hwnd != 0 && (next & SWMB_WINDOW_GROUPING) != 0 {
            super::groups282::initialize_window_grouping();
        } else {
            super::groups282::uninitialize_window_grouping();
        }
    }

    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::types::LPCWSTR;
    use crate::user32::{class, cursor, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};
    use std::sync::{Arc, Barrier};

    const PAGE_STRIDE: usize = 0x4000;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn register_class(class_name: &str) -> Vec<u16> {
        let cls = wide_z(class_name);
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

    unsafe fn create_win(cls: &[u16], style: u32, parent: HWND) -> HWND {
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            0,
            0,
            32,
            32,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    #[test]
    fn iam_and_swm_privilege_gates_validation_and_teardown() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("iam284_gates_cls");
            let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(-4); // PerMonitorV2

            let shell = create_win(&cls, ws::POPUP, null_mut());
            assert!(!shell.is_null());
            let callout_pm2 = create_win(&cls, 0, window::HWND_MESSAGE as HWND);
            assert!(!callout_pm2.is_null());
            let callout_pm2_alt = create_win(&cls, 0, window::HWND_MESSAGE as HWND);
            assert!(!callout_pm2_alt.is_null());

            u32_misc::SetThreadDpiAwarenessContext(-1); // Unaware
            let callout_unaware = create_win(&cls, 0, window::HWND_MESSAGE as HWND);
            assert!(!callout_unaware.is_null());
            u32_misc::SetThreadDpiAwarenessContext(-4);

            // 1. Without a shell window, every IAM/SWM syscall fails closed.
            let mut key = 0xDEAD_BEEF_CAFE_BABEu64;
            set_error(0);
            assert_eq!(NtUserAcquireIAMKey(&mut key), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(key, 0xDEAD_BEEF_CAFE_BABE);

            // EnableIAMAccess probes key pointer BEFORE shell/IAM checks.
            set_error(0);
            assert_eq!(NtUserEnableIAMAccess(null(), TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            set_error(0);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout_pm2, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            set_error(0);
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0x80), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 2. Registering an ineligible message-only window as shell must NOT
            //    mint an IAM key (retail SetShellWindowEx rejects 0x29F).
            assert_eq!(window::SetShellWindowEx(callout_unaware, callout_unaware), TRUE);
            set_error(0);
            assert_eq!(NtUserAcquireIAMKey(&mut key), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(window::DestroyWindow(callout_unaware), TRUE);

            // Recreate unaware message-only window for callout DPI test later.
            u32_misc::SetThreadDpiAwarenessContext(-1);
            let callout_unaware = create_win(&cls, 0, window::HWND_MESSAGE as HWND);
            assert!(!callout_unaware.is_null());
            u32_misc::SetThreadDpiAwarenessContext(-4);

            // 3. Register genuine top-level unowned shell window -> generates IAM key.
            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);

            // ProbeForWrite(out, 8, 4) rejects NULL, misaligned (+1/+2/+3), and
            // PAGE_READONLY without modifying LastError and without consuming key.
            let mut raw = [0xAAAA_AAAA_AAAA_AAAAu64; 2];
            for off in 1..=3usize {
                set_error(0x7000_0000 + off as u32);
                assert_eq!(
                    NtUserAcquireIAMKey(raw.as_mut_ptr().cast::<u8>().add(off).cast::<u64>()),
                    FALSE
                );
                assert_eq!(teb::last_error(), 0x7000_0000 + off as u32);
            }
            set_error(0x7000_0010);
            assert_eq!(NtUserAcquireIAMKey(null_mut()), FALSE);
            assert_eq!(teb::last_error(), 0x7000_0010);

            let pages = VirtualAlloc(
                null_mut(),
                2 * PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    pages.add(PAGE_STRIDE).cast::<c_void>(),
                    PAGE_STRIDE,
                    PAGE_READONLY,
                    &mut old_prot,
                ),
                TRUE
            );
            set_error(0x7000_0020);
            assert_eq!(NtUserAcquireIAMKey(pages.add(PAGE_STRIDE).cast::<u64>()), FALSE);
            assert_eq!(teb::last_error(), 0x7000_0020);

            // 4-byte-aligned straddle into PAGE_READONLY fails without consuming key.
            set_error(0x7000_0030);
            assert_eq!(
                NtUserAcquireIAMKey(pages.add(PAGE_STRIDE - 4).cast::<u64>()),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x7000_0030);

            // 4. Valid 4-byte-aligned acquisition succeeds once, then single-use gate rejects.
            let aligned_out = pages.add(PAGE_STRIDE - 8).cast::<u64>();
            set_error(0x1122_3344);
            assert_eq!(NtUserAcquireIAMKey(aligned_out), TRUE);
            assert_eq!(teb::last_error(), 0x1122_3344);
            let iam_key = aligned_out.read_unaligned();
            assert_ne!(iam_key, 0);

            let mut key2 = 0u64;
            set_error(0);
            assert_eq!(NtUserAcquireIAMKey(&mut key2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 5. EnableIAMAccess: bad pointer, wrong key, disable-when-absent, then enable.
            assert_eq!(
                VirtualProtect(
                    pages.add(PAGE_STRIDE).cast::<c_void>(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            set_error(0);
            assert_eq!(NtUserEnableIAMAccess(pages.add(PAGE_STRIDE).cast::<u64>(), TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let wrong_key = iam_key ^ 1;
            set_error(0);
            assert_eq!(NtUserEnableIAMAccess(&wrong_key, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Disabling when not yet enabled returns FALSE preserving LastError.
            set_error(0x4433_2211);
            assert_eq!(NtUserEnableIAMAccess(&iam_key, FALSE), FALSE);
            assert_eq!(teb::last_error(), 0x4433_2211);

            // Unaligned read of valid key succeeds and grants IAM thread access.
            let mut unaligned_key_buf = [0u8; 16];
            unaligned_key_buf[1..9].copy_from_slice(&iam_key.to_le_bytes());
            set_error(0x5566_7788);
            assert_eq!(
                NtUserEnableIAMAccess(unaligned_key_buf.as_ptr().add(1).cast::<u64>(), TRUE),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x5566_7788);

            // 6. SWM behavior fails with ERROR_INVALID_STATE until callout is registered.
            set_error(0);
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0x80), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // 7. Callout registration validates HWND, IsIAMThread, message-only, PM DPI.
            set_error(0);
            assert_eq!(NtUserRegisterWindowArrangementCallout(null_mut(), TRUE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // Top-level (non-message-only) rejected with ERROR_INVALID_PARAMETER.
            set_error(0);
            assert_eq!(NtUserRegisterWindowArrangementCallout(shell, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Unaware message-only window rejected with ERROR_INVALID_PARAMETER.
            set_error(0);
            assert_eq!(
                NtUserRegisterWindowArrangementCallout(callout_unaware, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // A second thread WITH IAM access still fails IsIAMThread for callout registration.
            let cls_clone = cls.clone();
            let other_res = std::thread::spawn(move || {
                let prev = u32_misc::SetThreadDpiAwarenessContext(-4);
                let w = create_win(&cls_clone, 0, window::HWND_MESSAGE as HWND);
                assert!(!w.is_null());
                assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
                set_error(0);
                let ok = NtUserRegisterWindowArrangementCallout(w, TRUE);
                let err_code = teb::last_error();
                assert_eq!(NtUserEnableIAMAccess(&iam_key, FALSE), TRUE);
                assert_eq!(window::DestroyWindow(w), TRUE);
                u32_misc::SetThreadDpiAwarenessContext(prev);
                (ok, err_code)
            })
            .join()
            .unwrap();
            assert_eq!(other_res, (FALSE, err::ERROR_ACCESS_DENIED));

            // Idempotent unregister when nothing registered succeeds.
            set_error(0x3333_4444);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout_pm2, FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x3333_4444);

            // Genuine PMv2 message-only callout on IAM thread succeeds.
            set_error(0x1010_2020);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout_pm2, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x1010_2020);

            // Second registration fails with ERROR_ALREADY_REGISTERED (1242).
            set_error(0);
            assert_eq!(
                NtUserRegisterWindowArrangementCallout(callout_pm2_alt, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_ALREADY_REGISTERED);

            // Unregistering with wrong HWND fails with ERROR_ACCESS_DENIED.
            set_error(0);
            assert_eq!(
                NtUserRegisterWindowArrangementCallout(callout_pm2_alt, FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 8. SWM behavior reserved-bit check + enable/disable.
            set_error(0);
            assert_eq!(
                NtUserEnableShellWindowManagementBehavior(0x200, 0x200),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0x80), TRUE);
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0), TRUE);

            // Destroying callout window clears callout + behavior; enabling again
            // fails with ERROR_INVALID_STATE until a new callout is registered.
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0x80), TRUE);
            assert_eq!(window::DestroyWindow(callout_pm2), TRUE);
            set_error(0);
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0x80), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // Re-registering alternate callout succeeds on the same IAM thread.
            assert_eq!(
                NtUserRegisterWindowArrangementCallout(callout_pm2_alt, TRUE),
                TRUE
            );
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0x80), TRUE);
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0), TRUE);

            // Destroying shell window tears down IAM access completely.
            assert_eq!(window::DestroyWindow(shell), TRUE);
            set_error(0);
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0x80), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(window::DestroyWindow(callout_pm2_alt), TRUE);
            assert_eq!(window::DestroyWindow(callout_unaware), TRUE);
            assert_eq!(VirtualFree(pages.cast::<c_void>(), 0, MEM_RELEASE), TRUE);
            u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn acquire_iam_key_is_atomic_single_use_across_concurrent_threads() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("iam284_race_cls");
            let shell = create_win(&cls, ws::POPUP, null_mut());
            assert!(!shell.is_null());
            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);

            let barrier = Arc::new(Barrier::new(4));
            let mut joins = Vec::with_capacity(4);
            for _ in 0..4 {
                let b = barrier.clone();
                joins.push(std::thread::spawn(move || {
                    let mut key = 0u64;
                    b.wait();
                    set_error(0);
                    let ok = NtUserAcquireIAMKey(&mut key);
                    (ok, key, teb::last_error())
                }));
            }
            let mut winners = 0usize;
            for j in joins {
                let (ok, key, err_code) = j.join().unwrap();
                if ok == TRUE {
                    winners += 1;
                    assert_ne!(key, 0);
                } else {
                    assert_eq!(err_code, err::ERROR_ACCESS_DENIED);
                    assert_eq!(key, 0);
                }
            }
            assert_eq!(winners, 1);

            assert_eq!(window::DestroyWindow(shell), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }
}
