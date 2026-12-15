//! Guest-local Win64 `win32u.dll` window-group management and query syscalls
//! (`win32u::groups282`).
//!
//! # Implemented exports (4 `win32u.dll` syscalls)
//! - `win32u!NtUserCreateWindowGroup(group_id: *mut u32) -> BOOL`:
//!   IAM/SWM-gated producer allocating a monotonic nonzero `WINDOW_GROUP_ID`
//!   (starting at `1`) in the desktop's `CWindowGroupManager` and writing it
//!   via checked unaligned guest I/O (`ERROR_ACCESS_DENIED` without IAM thread
//!   access, `ERROR_INVALID_STATE` unless `SWMB_WINDOW_GROUPING (0x80)` is
//!   active, `ERROR_INVALID_ADDRESS` on invalid output pointer).
//! - `win32u!NtUserDeleteWindowGroup(group_id: u32) -> BOOL`:
//!   IAM/SWM-gated group teardown removing `group_id` and clearing
//!   `dwWindowGroupId` back to `0` on every live member window; idempotently
//!   returns `TRUE` when `group_id` is `0` or already absent.
//! - `win32u!NtUserSetWindowGroup(group_id: u32, hwnd: HWND, options: u32, role: u32) -> BOOL`:
//!   IAM/SWM-gated membership mutator adding, moving, updating, or removing
//!   (`group_id == 0`) an unowned top-level window in a live window group.
//! - `win32u!NtUserGetWindowGroupId(hwnd: HWND, group_id: *mut u32) -> BOOL`:
//!   unprivileged query returning the live 32-bit `WINDOW_GROUP_ID` stored on
//!   any live window (`0` for ungrouped or desktop windows, nonzero when
//!   assigned via `NtUserSetWindowGroup`), validating `hwnd` before probing
//!   `group_id`.
//!
//! # Primary factual ABI & privilege evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 10 `10.0.19041.329` `win32kfull.sys` (`win32kfull.pdb`):
//!   - `NtUserGetWindowGroupId` (`0x007110..0x0071bf`, SEH `0x007165..0x00717a`,
//!     handler `0x00717a` -> `ERROR_INVALID_ADDRESS = 0x1E7`): shared crit,
//!     `ValidateHwnd` (accepts desktop `0x29D` and message-only `0x29F`), no IAM
//!     check, unaligned 4-byte copyout of `tagWND+0x134` (`dwWindowGroupId`).
//!   - `NtUserCreateWindowGroup` (`0x1f7a40..0x1f7b40`, SEH `0x1f7aed..0x1f7b04`
//!     -> `0x1f7b0b` `0x1E7`): `IAMThreadAccessGranted` (`ERROR_ACCESS_DENIED`),
//!     `g_windowGroupManager` desktop check (`0x34d80`, `ERROR_INVALID_STATE = 0x139F`),
//!     `CWindowGroupManager::CreateGroup` (`0x240578`, monotonic counter starting
//!     at `1` from `CWindowGroupManager::Initialize` `0x240a90`), unaligned write.
//!   - `NtUserDeleteWindowGroup` (`0x1f7d00..0x1f7dd2`): `IAMThreadAccessGranted`,
//!     `g_windowGroupManager` check, removes group and calls
//!     `CWindowGroup::RemoveAll` (`0x240c14`) -> `_FreeWindow` (`0x24103c`,
//!     zeroing `tagWND+0x134`), returning `TRUE` even if group was absent.
//!   - `NtUserSetWindowGroup` (`0x2031e0..0x203360`) ->
//!     `WindowGroupingWindowManagement::SetWindowGroup` (`0x240d0c`) ->
//!     `CWindowGroup::AddWindow` (`0x240158`), `_RemoveWindowAction` (`0x2410c8`),
//!     `_UpdateWindowInternal` (`0x24125c`), `_UpdateWindowRole` (`0x241358`):
//!     `ValidateHwnd` + rejects `0x29D`/`0x29F` before IAM check, then
//!     `IAMThreadAccessGranted` (`5`), `_IsTopLevelWindow` (`87`),
//!     `spwndOwner == NULL` (`87`), `g_windowGroupManager` (`5023`),
//!     `role <= 2` (`87`), `(options & !3) == 0` (`87`); `role == 2` is a no-op
//!     success; missing target group maps `STATUS_NOT_FOUND (0xC0000225)` to
//!     `ERROR_NOT_FOUND (1168)`; move removes from old group before adding to new.
//!   - `xxxDestroyWindow` (`0x0ac32d -> 0x2409a0` `HandleWindowDestruction` ->
//!     `0x24009c`): removes destroyed window from its group and promotes role `2`
//!     to role `1` if the primary window was destroyed.
//!   - `WindowGroupingFeature::{Initialize,UnInitialize}WindowGroupFunctionality`
//!     (`0x240af0`, `0x034be8`): driven by `SWMB_WINDOW_GROUPING (0x80)` in
//!     `win32u::iam284`; `CleanupShellWindowManagement` (`0x0324ac -> 0x170615`)
//!     runs `CWindowGroupManager::Cleanup(1)` removing empty groups.
//! - Windows 11 `10.0.22000.194`+: all `NtUser*WindowGroup*` syscalls were retired.

use crate::kernel32::{memory, process};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{e, set_error, window};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const WINDOW_GROUP_ID_BYTES: usize = std::mem::size_of::<u32>();
/// `ERROR_INVALID_STATE` (`0x139F`).
const ERROR_INVALID_STATE: u32 = 5023;
/// Valid `SET_WINDOW_GROUP_OPTIONS` mask (`0x20330a: test ebp, 0xfffffffc`).
const SET_WINDOW_GROUP_OPTIONS_MASK: u32 = 0x3;
/// Maximum valid `GROUP_WINDOW_ROLE` (`0x203305: cmp esi, 2; ja`).
const GROUP_WINDOW_ROLE_MAX: u32 = 2;

struct WindowGroup {
    members: HashMap<usize, u32>,
    role_windows: [Option<usize>; 2],
}

impl WindowGroup {
    fn new() -> Self {
        Self {
            members: HashMap::new(),
            role_windows: [None, None],
        }
    }

    fn set_role(&mut self, hwnd: usize, role: u32) {
        let Some(&old_role) = self.members.get(&hwnd) else {
            return;
        };
        if old_role == role {
            return;
        }
        if old_role == 1 || old_role == 2 {
            let slot = &mut self.role_windows[(old_role - 1) as usize];
            if *slot == Some(hwnd) {
                *slot = None;
            }
        }
        if role == 1 || role == 2 {
            if let Some(prev) = self.role_windows[(role - 1) as usize].replace(hwnd) {
                if let Some(prev_role) = self.members.get_mut(&prev) {
                    *prev_role = 0;
                }
            }
        }
        if let Some(cur_role) = self.members.get_mut(&hwnd) {
            *cur_role = role;
        }
    }

    fn remove_member(&mut self, hwnd: usize) -> bool {
        let Some(old_role) = self.members.remove(&hwnd) else {
            return false;
        };
        if old_role == 1 || old_role == 2 {
            let slot = &mut self.role_windows[(old_role - 1) as usize];
            if *slot == Some(hwnd) {
                *slot = None;
            }
        }
        true
    }

    fn handle_window_destruction(&mut self, hwnd: usize) {
        let was_primary = self.members.get(&hwnd).copied() == Some(1);
        if !self.remove_member(hwnd) {
            return;
        }
        if was_primary {
            if let Some(secondary) = self.role_windows[1] {
                self.set_role(secondary, 1);
            }
        }
    }
}

struct GroupManagerState {
    enabled: bool,
    next_group_id: u32,
    groups: HashMap<u32, WindowGroup>,
    window_group: HashMap<usize, u32>,
}

impl GroupManagerState {
    fn new() -> Self {
        Self {
            enabled: false,
            next_group_id: 1,
            groups: HashMap::new(),
            window_group: HashMap::new(),
        }
    }
}

fn state() -> &'static Mutex<GroupManagerState> {
    static STATE: OnceLock<Mutex<GroupManagerState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(GroupManagerState::new()))
}

/// Initializes `g_windowGroupManager` when `SWMB_WINDOW_GROUPING (0x80)` is
/// enabled (`WindowGroupingFeature::InitializeWindowGroupFunctionality`,
/// `10.0.19041.329` RVA `0x240af0`).
pub(super) fn initialize_window_grouping() {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if !g.enabled {
        g.enabled = true;
        g.next_group_id = 1;
        g.groups.clear();
        g.window_group.clear();
    }
}

/// Tears down `g_windowGroupManager` when `SWMB_WINDOW_GROUPING (0x80)` is
/// disabled (`WindowGroupingFeature::UnInitializeWindowGroupFunctionality` ->
/// `CWindowGroupManager::Uninitialize`, `10.0.19041.329` RVA `0x240fe8`),
/// resetting every live window's `dwWindowGroupId` to `0`.
pub(super) fn uninitialize_window_grouping() {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.enabled = false;
    g.groups.clear();
    g.window_group.clear();
}

/// Removes empty groups during `CleanupShellWindowManagement`
/// (`CWindowGroupManager::Cleanup(CleanupType=1)`, `10.0.19041.329` RVA `0x240454`).
pub(super) fn cleanup_empty_groups() {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if g.enabled {
        g.groups.retain(|_, grp| !grp.members.is_empty());
    }
}

/// Removes a destroyed window from its group and clears its `dwWindowGroupId`
/// (`WindowGroupingWindowManagement::HandleWindowDestruction`, `10.0.19041.329`
/// RVA `0x2409a0`).
pub(super) fn on_window_destroyed(hwnd: usize) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(gid) = g.window_group.remove(&hwnd) {
        if let Some(grp) = g.groups.get_mut(&gid) {
            grp.handle_window_destruction(hwnd);
        }
    }
}

#[inline]
fn guest_writable(ptr: *mut u8, len: usize) -> bool {
    let addr = ptr as usize;
    addr != 0
        && addr.checked_add(len).is_some()
        && memory::guest_io_accessible(addr, len, true)
}

/// Creates a new nonzero `WINDOW_GROUP_ID` on the active desktop
/// (`win32kfull!NtUserCreateWindowGroup`, `10.0.19041.329` RVA `0x1f7a40`).
pub unsafe extern "win64" fn NtUserCreateWindowGroup(group_id: *mut u32) -> BOOL {
    let Some(access) = super::iam284::iam_access(teb::thread_id()) else {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    };

    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if !access.grouping_active() || !g.enabled {
        drop(g);
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }

    let out = group_id.cast::<u8>();
    if !guest_writable(out, WINDOW_GROUP_ID_BYTES) {
        drop(g);
        set_error(err::ERROR_INVALID_ADDRESS);
        return FALSE;
    }

    if g.groups.len() >= 65536 || g.groups.try_reserve(1).is_err() {
        set_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    let mut id = if g.next_group_id == 0 {
        1
    } else {
        g.next_group_id
    };
    let start = id;
    while g.groups.contains_key(&id) {
        id = id.wrapping_add(1);
        if id == 0 {
            id = 1;
        }
        if id == start {
            drop(g);
            set_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
    }

    if memory::write_guest_io_bytes(out, &id.to_le_bytes()).is_err() {
        drop(g);
        set_error(err::ERROR_INVALID_ADDRESS);
        return FALSE;
    }

    g.groups.insert(id, WindowGroup::new());
    let next = id.wrapping_add(1);
    g.next_group_id = if next == 0 { 1 } else { next };
    TRUE
}

/// Deletes a window group and clears `dwWindowGroupId` to `0` on all member
/// windows (`win32kfull!NtUserDeleteWindowGroup`, `10.0.19041.329` RVA `0x1f7d00`).
pub unsafe extern "win64" fn NtUserDeleteWindowGroup(group_id: u32) -> BOOL {
    let Some(access) = super::iam284::iam_access(teb::thread_id()) else {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    };

    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if !access.grouping_active() || !g.enabled {
        drop(g);
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }

    if let Some(removed) = g.groups.remove(&group_id) {
        for hwnd in removed.members.keys() {
            g.window_group.remove(hwnd);
        }
    }
    TRUE
}

/// Adds, moves, updates, or removes (`group_id == 0`) an unowned top-level
/// window in a window group (`win32kfull!NtUserSetWindowGroup`, `10.0.19041.329`
/// RVA `0x2031e0`).
pub unsafe extern "win64" fn NtUserSetWindowGroup(
    group_id: u32,
    hwnd: HWND,
    options: u32,
    role: u32,
) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        // Retail 0x203247..0x203261 rejects desktop (0x29D) before IAM check
        // without changing LastError.
        return FALSE;
    }
    window::with_live_window(h, |w| set_window_group(group_id, w, options, role)).unwrap_or_else(|| {
        set_error(e::INVALID_WINDOW_HANDLE);
        FALSE
    })
}

fn set_window_group(group_id: u32, w: &window::Window, options: u32, role: u32) -> BOOL {
    let h = w.hwnd;
    let d = w.data();
    if d.message_only {
        // Retail 0x203247..0x203261 rejects message-only (0x29F) before IAM check.
        return FALSE;
    }

    let Some(access) = super::iam284::iam_access(teb::thread_id()) else {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    };

    // Retail 0x2032c0..0x2032d7: must be top-level and unowned before SWM state check.
    let is_top_level = d.parent == 0 || d.parent == window::DESKTOP_HWND;
    if !is_top_level || d.owner != 0 {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if !access.grouping_active() || !g.enabled {
        drop(g);
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }

    if role > GROUP_WINDOW_ROLE_MAX || (options & !SET_WINDOW_GROUP_OPTIONS_MASK) != 0 {
        drop(g);
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    if options != 0 {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    // Retail WindowGroupingWindowManagement::SetWindowGroup (0x240d36..0x240d7c):
    // role == 2 leaves action = 0 and succeeds as a no-op.
    if role == 2 {
        return TRUE;
    }

    let cur_gid = g.window_group.get(&h).copied().unwrap_or(0);
    if group_id == cur_gid {
        if cur_gid == 0 || ((options & SET_WINDOW_GROUP_OPTIONS_MASK) == 0 && role == 0) {
            return TRUE;
        }
        let Some(grp) = g.groups.get_mut(&cur_gid) else {
            drop(g);
            set_error(err::ERROR_NOT_FOUND);
            return FALSE;
        };
        if !grp.members.contains_key(&h) {
            drop(g);
            set_error(err::ERROR_NOT_FOUND);
            return FALSE;
        }
        if role != 0 {
            grp.set_role(h, role);
        }
        return TRUE;
    }

    // Reserve before detaching from the previous group. A missing group
    // still follows the retail remove-then-lookup path.
    if let Some(target) = g.groups.get_mut(&group_id) {
        if target.members.try_reserve(1).is_err()
            || (cur_gid == 0 && (g.window_group.len() >= 65536 || g.window_group.try_reserve(1).is_err()))
        {
            set_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
    }
    if cur_gid != 0 {
        let removed = g
            .groups
            .get_mut(&cur_gid)
            .is_some_and(|grp| grp.remove_member(h));
        if !removed {
            drop(g);
            set_error(err::ERROR_NOT_FOUND);
            return FALSE;
        }
        g.window_group.remove(&h);
        if group_id == 0 {
            return TRUE;
        }
    }

    let Some(target) = g.groups.get_mut(&group_id) else {
        drop(g);
        set_error(err::ERROR_NOT_FOUND);
        return FALSE;
    };
    target.members.insert(h, 0);
    if role != 0 {
        target.set_role(h, role);
    }
    g.window_group.insert(h, group_id);
    TRUE
}

/// Queries the 32-bit `WINDOW_GROUP_ID` associated with `hwnd`
/// (`win32kfull!NtUserGetWindowGroupId`, `10.0.19041.329` RVA `0x7110`,
/// `10.0.17763.592` RVA `0x61a0`).
///
/// Validates `hwnd` before probing `group_id` (`ERROR_INVALID_WINDOW_HANDLE`
/// for null, invalid, sentinel, or destroyed handles; `ERROR_ACCESS_DENIED` if
/// the desktop handle is blocked by a UI-restricted job). Writes the window's
/// live `dwWindowGroupId` (`0` when ungrouped or desktop, nonzero when assigned
/// via `NtUserSetWindowGroup`) to `group_id` via checked unaligned guest I/O
/// while preserving `LastError`, or fails with `ERROR_INVALID_ADDRESS` (`487`)
/// without partial writes on an invalid output pointer.
pub unsafe extern "win64" fn NtUserGetWindowGroupId(hwnd: HWND, group_id: *mut u32) -> BOOL {
    let h = hwnd as usize;
    let gid = if h == window::DESKTOP_HWND {
        if !process::job_allows_session_handle(h) {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        0u32
    } else if let Some(id) = window::with_live_window(h, |_| {
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        g.window_group.get(&h).copied().unwrap_or(0)
    }) {
        id
    } else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };

    let out = group_id.cast::<u8>();
    if !guest_writable(out, WINDOW_GROUP_ID_BYTES)
        || memory::write_guest_io_bytes(out, &gid.to_le_bytes()).is_err()
    {
        set_error(err::ERROR_INVALID_ADDRESS);
        return FALSE;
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
    use crate::misc::win32u::iam284::{
        NtUserAcquireIAMKey, NtUserEnableIAMAccess, NtUserEnableShellWindowManagementBehavior,
        NtUserRegisterWindowArrangementCallout,
    };
    use crate::types::LPCWSTR;
    use crate::user32::{
        class, cursor, defproc, misc as u32_misc, register_typed_host_wndproc, wm, ws, LPARAM,
        LRESULT, WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Barrier};

    const PAGE_STRIDE: usize = 0x4000;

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

    unsafe fn enable_guest_shell_grouping(cls: &[u16]) -> (HWND, HWND, u64, isize) {
        let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(-4);
        let shell = create_win(cls, ws::POPUP, null_mut());
        assert!(!shell.is_null());
        let callout = create_win(cls, 0, window::HWND_MESSAGE as HWND);
        assert!(!callout.is_null());
        assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
        let mut iam_key = 0u64;
        assert_eq!(NtUserAcquireIAMKey(&mut iam_key), TRUE);
        assert_ne!(iam_key, 0);
        assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
        assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);
        assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0x80), TRUE);
        (shell, callout, iam_key, saved_dpi)
    }

    unsafe fn teardown_guest_shell_grouping(shell: HWND, callout: HWND, saved_dpi: isize) {
        let _ = NtUserEnableShellWindowManagementBehavior(0x80, 0);
        let _ = window::DestroyWindow(callout);
        let _ = window::DestroyWindow(shell);
        u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
    }

    #[test]
    fn window_group_full_shell_lifecycle_nonzero_membership_and_gates() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("groups282_full_cls", WNDPROC_HANDLE_DEF_WINDOW_W);
            let top1 = create_win(&cls, ws::POPUP, null_mut());
            let top2 = create_win(&cls, ws::POPUP, null_mut());
            let child = create_win(&cls, ws::CHILD, top1);
            let owned = create_win(&cls, ws::POPUP, top1);
            let msg_only = create_win(&cls, 0, window::HWND_MESSAGE as HWND);
            assert!(
                !top1.is_null()
                    && !top2.is_null()
                    && !child.is_null()
                    && !owned.is_null()
                    && !msg_only.is_null()
            );

            // 1. Without IAM/SWM, all mutators fail with ERROR_ACCESS_DENIED (5).
            let mut g = 0u32;
            set_error(0);
            assert_eq!(NtUserCreateWindowGroup(&mut g), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            set_error(0);
            assert_eq!(NtUserDeleteWindowGroup(1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Desktop/message-only fail SetWindowGroup before IAM check; live top-level fails IAM.
            set_error(0x3131_0001);
            assert_eq!(NtUserSetWindowGroup(1, window::DESKTOP_HWND as HWND, 0, 0), FALSE);
            assert_eq!(teb::last_error(), 0x3131_0001);
            set_error(0x3131_0002);
            assert_eq!(NtUserSetWindowGroup(1, msg_only, 0, 0), FALSE);
            assert_eq!(teb::last_error(), 0x3131_0002);

            set_error(0);
            assert_eq!(NtUserSetWindowGroup(1, top1, 0, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 2. Establish genuine guest shell + IAM + callout, but BEFORE enabling 0x80:
            //    mutators fail with ERROR_INVALID_STATE (5023), while child/owned fail 87 first.
            let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(-4);
            let shell = create_win(&cls, ws::POPUP, null_mut());
            let callout = create_win(&cls, 0, window::HWND_MESSAGE as HWND);
            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            let mut iam_key = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut iam_key), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);

            set_error(0);
            assert_eq!(NtUserCreateWindowGroup(&mut g), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
            set_error(0);
            assert_eq!(NtUserDeleteWindowGroup(1), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
            set_error(0);
            assert_eq!(NtUserSetWindowGroup(1, child, 0, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            set_error(0);
            assert_eq!(NtUserSetWindowGroup(1, owned, 0, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            set_error(0);
            assert_eq!(NtUserSetWindowGroup(1, top1, 0, 0), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // 3. Enable SWMB_WINDOW_GROUPING (0x80) and create real nonzero groups.
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0x80), TRUE);

            let mut g1 = 0u32;
            let mut g2 = 0u32;
            set_error(0x2820_0001);
            assert_eq!(NtUserCreateWindowGroup(&mut g1), TRUE);
            assert_eq!(teb::last_error(), 0x2820_0001);
            assert_eq!(g1, 1);

            set_error(0x2820_0002);
            assert_eq!(NtUserCreateWindowGroup(&mut g2), TRUE);
            assert_eq!(teb::last_error(), 0x2820_0002);
            assert_eq!(g2, 2);

            // Bad options/role/missing group errors.
            set_error(0);
            assert_eq!(NtUserSetWindowGroup(g1, top1, 4, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            set_error(0);
            assert_eq!(NtUserSetWindowGroup(g1, top1, 0, 3), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            set_error(0);
            assert_eq!(NtUserSetWindowGroup(9999, top1, 0, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            // 4. Assign real nonzero group IDs and verify unprivileged & cross-thread queries.
            set_error(0x2820_0003);
            assert_eq!(NtUserSetWindowGroup(g1, top1, 0, 1), TRUE);
            assert_eq!(teb::last_error(), 0x2820_0003);
            assert_eq!(NtUserSetWindowGroup(g1, top2, 0, 0), TRUE);

            let mut out = 0u32;
            set_error(0x2820_0004);
            assert_eq!(NtUserGetWindowGroupId(top1, &mut out), TRUE);
            assert_eq!(out, g1);
            assert_eq!(teb::last_error(), 0x2820_0004);
            assert_eq!(NtUserGetWindowGroupId(top2, &mut out), TRUE);
            assert_eq!(out, g1);
            assert_eq!(NtUserSetWindowGroup(g2, top2, 1, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(NtUserGetWindowGroupId(top2, &mut out), TRUE);
            assert_eq!(out, g1);
            // Child/owned/message-only/desktop remain 0.
            for ungrouped in [window::DESKTOP_HWND as HWND, child, owned, msg_only] {
                out = 0xDEAD_BEEF;
                assert_eq!(NtUserGetWindowGroupId(ungrouped, &mut out), TRUE);
                assert_eq!(out, 0);
            }

            // Unprivileged cross-thread query observes the real nonzero group ID.
            let top1_raw = top1 as usize;
            let cross = std::thread::spawn(move || {
                let mut tid_out = 0u32;
                set_error(0x2468_1357);
                let ok = NtUserGetWindowGroupId(top1_raw as HWND, &mut tid_out);
                // Non-IAM thread cannot mutate membership.
                let mut g_bad = 0u32;
                set_error(0);
                let mut_ok = NtUserCreateWindowGroup(&mut g_bad);
                let mut_err = teb::last_error();
                (ok, tid_out, mut_ok, mut_err)
            })
            .join()
            .unwrap();
            assert_eq!(cross, (TRUE, g1, FALSE, err::ERROR_ACCESS_DENIED));

            // 5. Move top1 from g1 -> g2; role 2 is a no-op; move to nonexistent ungroups.
            assert_eq!(NtUserSetWindowGroup(g2, top1, 0, 1), TRUE);
            assert_eq!(NtUserGetWindowGroupId(top1, &mut out), TRUE);
            assert_eq!(out, g2);
            assert_eq!(NtUserGetWindowGroupId(top2, &mut out), TRUE);
            assert_eq!(out, g1);

            assert_eq!(NtUserSetWindowGroup(g1, top1, 0, 2), TRUE);
            assert_eq!(NtUserGetWindowGroupId(top1, &mut out), TRUE);
            assert_eq!(out, g2);

            // Ungroup via group_id == 0, then re-add to g2.
            assert_eq!(NtUserSetWindowGroup(0, top1, 0, 0), TRUE);
            assert_eq!(NtUserGetWindowGroupId(top1, &mut out), TRUE);
            assert_eq!(out, 0);
            assert_eq!(NtUserSetWindowGroup(g2, top1, 0, 1), TRUE);
            assert_eq!(NtUserGetWindowGroupId(top1, &mut out), TRUE);
            assert_eq!(out, g2);

            // 6. Deleting g2 clears top1 back to 0 and rejects subsequent adds; delete is idempotent.
            set_error(0x2820_0005);
            assert_eq!(NtUserDeleteWindowGroup(g2), TRUE);
            assert_eq!(teb::last_error(), 0x2820_0005);
            assert_eq!(NtUserGetWindowGroupId(top1, &mut out), TRUE);
            assert_eq!(out, 0);
            assert_eq!(NtUserDeleteWindowGroup(g2), TRUE);
            assert_eq!(NtUserDeleteWindowGroup(0), TRUE);
            set_error(0);
            assert_eq!(NtUserSetWindowGroup(g2, top1, 0, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            // 7. Toggling SWMB_WINDOW_GROUPING (0x80) off clears remaining member top2 to 0.
            assert_eq!(NtUserGetWindowGroupId(top2, &mut out), TRUE);
            assert_eq!(out, g1);
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x80, 0), TRUE);
            assert_eq!(NtUserGetWindowGroupId(top2, &mut out), TRUE);
            assert_eq!(out, 0);
            set_error(0);
            assert_eq!(NtUserCreateWindowGroup(&mut g), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // 8. Destroying shell window revokes IAM access completely.
            assert_eq!(window::DestroyWindow(shell), TRUE);
            set_error(0);
            assert_eq!(NtUserCreateWindowGroup(&mut g), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(window::DestroyWindow(callout), TRUE);
            assert_eq!(window::DestroyWindow(msg_only), TRUE);
            assert_eq!(window::DestroyWindow(top2), TRUE);
            assert_eq!(window::DestroyWindow(top1), TRUE);
            u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn get_and_create_window_group_unaligned_and_page_boundary_probes() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("groups282_mem_cls", WNDPROC_HANDLE_DEF_WINDOW_W);
            let (shell, callout, _key, saved_dpi) = enable_guest_shell_grouping(&cls);
            let hwnd = create_win(&cls, ws::POPUP, null_mut());
            assert!(!hwnd.is_null());

            // ValidateHwnd precedence before output probing.
            for bad in [
                null_mut(),
                0x0009_8760usize as HWND,
                window::HWND_MESSAGE as HWND,
                0xFFFFusize as HWND,
            ] {
                set_error(0);
                assert_eq!(NtUserGetWindowGroupId(bad, null_mut()), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            }

            let mut gid = 0u32;
            assert_eq!(NtUserCreateWindowGroup(&mut gid), TRUE);
            assert_ne!(gid, 0);
            assert_eq!(NtUserSetWindowGroup(gid, hwnd, 0, 1), TRUE);

            // 1. Unaligned offsets (+1, +2, +3) write exact nonzero group ID bytes
            //    without disturbing adjacent canary bytes or LastError.
            let gid_bytes = gid.to_le_bytes();
            for off in 1..=3usize {
                let mut buf = [0xA5u8; 16];
                set_error(0xBEEF_0000 + off as u32);
                let ptr = buf.as_mut_ptr().add(off).cast::<u32>();
                assert_eq!(NtUserGetWindowGroupId(hwnd, ptr), TRUE);
                assert_eq!(teb::last_error(), 0xBEEF_0000 + off as u32);
                assert_eq!(&buf[off..off + 4], &gid_bytes);
                for (i, &b) in buf.iter().enumerate() {
                    if i < off || i >= off + 4 {
                        assert_eq!(b, 0xA5, "canary byte {i} corrupted for offset {off}");
                    }
                }
            }

            // 2. Null, wraparound, and kernel-range output pointers -> ERROR_INVALID_ADDRESS.
            for bad_ptr in [
                null_mut(),
                (usize::MAX - 2) as *mut u32,
                0xFFFF_8000_0000_0000usize as *mut u32,
            ] {
                set_error(0);
                assert_eq!(NtUserGetWindowGroupId(hwnd, bad_ptr), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);
                set_error(0);
                assert_eq!(NtUserCreateWindowGroup(bad_ptr), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);
            }

            // 3. Guard-page straddles and read-only / no-access pages fail cleanly
            //    with ERROR_INVALID_ADDRESS and zero partial writes.
            let base = VirtualAlloc(
                null_mut(),
                2 * PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!base.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    base.add(PAGE_STRIDE).cast::<c_void>(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );

            set_error(0);
            assert_eq!(
                NtUserGetWindowGroupId(hwnd, base.add(PAGE_STRIDE).cast::<u32>()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);
            set_error(0);
            assert_eq!(
                NtUserCreateWindowGroup(base.add(PAGE_STRIDE).cast::<u32>()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);

            for tail in 1..=3usize {
                let p = base.add(PAGE_STRIDE - tail);
                for k in 0..tail {
                    *p.add(k) = 0x5A;
                }
                set_error(0);
                assert_eq!(NtUserGetWindowGroupId(hwnd, p.cast::<u32>()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);
                for k in 0..tail {
                    assert_eq!(*p.add(k), 0x5A);
                }
            }

            // Exact end-of-page writable boundary succeeds with real nonzero ID.
            *base.add(PAGE_STRIDE - 5) = 0x5A;
            for k in 0..4usize {
                *base.add(PAGE_STRIDE - 4 + k) = 0xCC;
            }
            set_error(0x4242_0282);
            assert_eq!(
                NtUserGetWindowGroupId(hwnd, base.add(PAGE_STRIDE - 4).cast::<u32>()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x4242_0282);
            assert_eq!(*base.add(PAGE_STRIDE - 5), 0x5A);
            assert_eq!(
                std::slice::from_raw_parts(base.add(PAGE_STRIDE - 4), 4),
                &gid_bytes
            );

            assert_eq!(
                VirtualProtect(
                    base.add(PAGE_STRIDE).cast::<c_void>(),
                    PAGE_STRIDE,
                    PAGE_READONLY,
                    &mut old_prot,
                ),
                TRUE
            );
            set_error(0);
            assert_eq!(
                NtUserGetWindowGroupId(hwnd, base.add(PAGE_STRIDE).cast::<u32>()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);
            set_error(0);
            assert_eq!(
                NtUserCreateWindowGroup(base.add(PAGE_STRIDE).cast::<u32>()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);

            assert_eq!(VirtualFree(base.cast::<c_void>(), 0, MEM_RELEASE), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            teardown_guest_shell_grouping(shell, callout, saved_dpi);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn get_window_group_id_reentrancy_on_grouped_window_and_concurrency() {
        static EXPECTED_CREATE_GID: AtomicU32 = AtomicU32::new(0);
        static EXPECTED_DESTROY_GID: AtomicU32 = AtomicU32::new(0);
        static CALLBACK_MASK: AtomicU32 = AtomicU32::new(0);
        static CALLBACK_OK_MASK: AtomicU32 = AtomicU32::new(0);

        unsafe extern "win64" fn probe_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            let (bit, expected) = match msg {
                wm::NCCREATE => (1u32 << 0, EXPECTED_CREATE_GID.load(Ordering::Acquire)),
                wm::CREATE => (1u32 << 1, EXPECTED_CREATE_GID.load(Ordering::Acquire)),
                wm::DESTROY => (1u32 << 2, EXPECTED_DESTROY_GID.load(Ordering::Acquire)),
                wm::NCDESTROY => (1u32 << 3, EXPECTED_DESTROY_GID.load(Ordering::Acquire)),
                _ => (0, 0),
            };
            if bit != 0 {
                CALLBACK_MASK.fetch_or(bit, Ordering::AcqRel);
                let mut id = 0x9988_7766u32;
                let sentinel = 0x5151_0000u32 | bit;
                set_error(sentinel);
                let ok = NtUserGetWindowGroupId(hwnd, &mut id);
                if ok == TRUE && id == expected && teb::last_error() == sentinel {
                    CALLBACK_OK_MASK.fetch_or(bit, Ordering::AcqRel);
                }
            }
            defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            EXPECTED_CREATE_GID.store(0, Ordering::Release);
            EXPECTED_DESTROY_GID.store(0, Ordering::Release);
            CALLBACK_MASK.store(0, Ordering::Release);
            CALLBACK_OK_MASK.store(0, Ordering::Release);

            let plain_cls = register_class("groups282_shell_cls", WNDPROC_HANDLE_DEF_WINDOW_W);
            let (shell, callout, _key, saved_dpi) = enable_guest_shell_grouping(&plain_cls);

            let proc_handle = register_typed_host_wndproc(probe_wndproc);
            let cls = register_class("groups282_reent_cls", proc_handle);
            let hwnd = create_win(&cls, ws::POPUP, null_mut());
            assert!(!hwnd.is_null());

            let mut gid = 0u32;
            assert_eq!(NtUserCreateWindowGroup(&mut gid), TRUE);
            assert_ne!(gid, 0);
            assert_eq!(NtUserSetWindowGroup(gid, hwnd, 0, 1), TRUE);
            EXPECTED_DESTROY_GID.store(gid, Ordering::Release);

            // 4-thread concurrent queries on the grouped window observe real nonzero gid.
            let barrier = Arc::new(Barrier::new(4));
            let hwnd_raw = hwnd as usize;
            let mut joins = Vec::with_capacity(4);
            for tid_idx in 0..4u32 {
                let b = barrier.clone();
                joins.push(std::thread::spawn(move || {
                    b.wait();
                    for iter in 0..32u32 {
                        let mut id = 0x7777_0000u32 | iter;
                        let sentinel = 0x3300_0000u32 | (tid_idx << 8) | iter;
                        set_error(sentinel);
                        assert_eq!(NtUserGetWindowGroupId(hwnd_raw as HWND, &mut id), TRUE);
                        assert_eq!(id, gid);
                        assert_eq!(teb::last_error(), sentinel);
                    }
                }));
            }
            for j in joins {
                j.join().unwrap();
            }

            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(CALLBACK_MASK.load(Ordering::Acquire), 0b1111);
            assert_eq!(CALLBACK_OK_MASK.load(Ordering::Acquire), 0b1111);

            let mut after = 0x1234_5678u32;
            set_error(0);
            assert_eq!(NtUserGetWindowGroupId(hwnd, &mut after), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(after, 0x1234_5678);

            teardown_guest_shell_grouping(shell, callout, saved_dpi);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(plain_cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }
}
