//! Verified guest-local Win64 `NtUser*` resize/layout synchronization syscalls
//! (`win32u::corelayout`), replacing 6 `win32u.dll` Wine 12 `-syscall` stubs
//! (which also back private `user32.dll` ordinals `#2538`, `#2614`–`#2617`,
//! and `#2621`):
//! - `NtUserEnableResizeLayoutSynchronization` (`user32!#2615`)
//! - `NtUserIsResizeLayoutSynchronizationEnabled` (`user32!#2617`)
//! - `NtUserBeginLayoutUpdate` (`user32!#2616`)
//! - `NtUserLayoutCompleted` (`user32!#2538`)
//! - `NtUserConfirmResizeCommit` (`user32!#2621`)
//! - `NtUserGetResizeDCompositionSynchronizationObject` (`user32!#2614`)
//!
//! # Primary sources
//! - System Informer (`winsiderss/systeminformer` `phnt/include/ntuser.h`,
//!   MIT/CC0) for Win10/Win11 `win32u.dll` Win64 direct syscall signatures and
//!   return types (`NtUserIsResizeLayoutSynchronizationEnabled`,
//!   `NtUserBeginLayoutUpdate`, `NtUserConfirmResizeCommit`,
//!   `NtUserEnableResizeLayoutSynchronization`, `NtUserLayoutCompleted`,
//!   `NtUserGetResizeDCompositionSynchronizationObject`).
//! - Wine 12 (`dlls/win32u/win32u.spec`, `dlls/user32/user32.spec`,
//!   LGPL-2.1-or-later) for syscall names and private `user32.dll` ordinal
//!   mappings (`#2538`, `#2614`, `#2615`, `#2616`, `#2617`, `#2621`).
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD) for x64
//!   presence and arity cross-checks (`NtUserLayoutCompleted` = 1 arg on
//!   Win8.1+, resize layout synchronization family added in Win10 1703).
//!
//! # Documented limits
//! - All resize/layout synchronization state and kernel synchronization handles
//!   stay strictly inside the guest process; no host window manager or host
//!   compositor state is modified.
//! - Resize handles share the guest DirectComposition synchronization object.
//!   Confirming a resize wakes waiters on every duplicate of the handle.
//! - `DESKTOP_HWND`, null, invalid, and destroying HWNDs are rejected with
//!   `ERROR_INVALID_WINDOW_HANDLE`.
//!
//! # Audited candidates intentionally left untouched (blocked / unverified ABI)
//! - All 16 `NtModerncore*` syscalls (`NtModerncoreBeginLayoutUpdate`,
//!   `NtModerncoreCreateDCompositionHwndTarget`,
//!   `NtModerncoreCreateGDIHwndTarget`,
//!   `NtModerncoreDestroyDCompositionHwndTarget`,
//!   `NtModerncoreDestroyGDIHwndTarget`,
//!   `NtModerncoreEnableResizeLayoutSynchronization`,
//!   `NtModerncoreGetNavigationWindowVisual`,
//!   `NtModerncoreGetResizeDCompositionSynchronizationObject`,
//!   `NtModerncoreGetWindowContentVisual`, `NtModerncoreIdleTimerThread`,
//!   `NtModerncoreIsResizeLayoutSynchronizationEnabled`,
//!   `NtModerncoreProcessConnect`,
//!   `NtModerncoreRegisterEnhancedNavigationWindowHandle`,
//!   `NtModerncoreRegisterNavigationWindowHandle`,
//!   `NtModerncoreSetNavigationServiceSid`,
//!   `NtModerncoreUnregisterNavigationWindowHandle`): `phnt/include/ntuser.h`
//!   marks parameters as undocumented `PVOID Param2`/`Param3`,
//!   `LayoutUpdateInfo`, `Visual`, or `LONG_PTR Param1`/`Param2` (and notes
//!   `NtModerncoreIdleTimerThread` has no public contract);
//!   `NtModerncoreSetNavigationServiceSid(PSID)` has no getter or verified
//!   navigation-window consumer, so implementing it alone would create
//!   unobserved state.
//! - `NtUserCreateDCompositionHwndTarget` / `NtUserDestroyDCompositionHwndTarget`:
//!   conflicting return-type and parameter contracts across primary sources
//!   (`phnt/include/ntuser.h` declares `LOGICAL` with `ULONG TargetType` and
//!   `PHANDLE TargetHandle`, whereas Win8.1/Win10 reverse-engineered call sites
//!   declare `NTSTATUS` with `BOOL topmost` and 4-byte target slots, and
//!   Dr. Memory records a Win8 4-arg vs Win8.1+ 3-arg break).
//! - `NtUserGetDCompositionHwndBitmap`: depends on an unverified kernel
//!   DComposition HWND target bitmap association and has no runtime producer.
//! - `NtUserEnableWindowResizeOptimization`: `phnt/include/ntuser.h` explicitly
//!   notes all three `ULONG` session-wide parameters have unconfirmed meanings
//!   and units and no observable query path.

use super::dconn::DCompSyncObject as ResizeSyncObject;
use crate::handles;
use crate::kernel32::memory;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, HWND, LONG, TRUE};
use crate::user32::{e, window};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

const ERROR_INVALID_STATE: u32 = 5023;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayoutPhase {
    Idle,
    Updating,
    Completed,
}

struct ResizeLayoutEntry {
    window: Weak<window::Window>,
    phase: LayoutPhase,
    sync_object: Option<Arc<ResizeSyncObject>>,
}

fn table() -> &'static Mutex<HashMap<usize, ResizeLayoutEntry>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, ResizeLayoutEntry>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fail_bool(code: u32) -> BOOL {
    teb::set_last_error(code);
    FALSE
}

fn live_window(hwnd: HWND) -> Result<(usize, Arc<window::Window>), u32> {
    let h = hwnd as usize;
    if h == 0 || h == window::DESKTOP_HWND {
        return Err(e::INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(h) else {
        return Err(e::INVALID_WINDOW_HANDLE);
    };
    if w.data().destroying {
        return Err(e::INVALID_WINDOW_HANDLE);
    }
    Ok((h, w))
}

fn prune_dead(map: &mut HashMap<usize, ResizeLayoutEntry>) {
    map.retain(|&h, entry| entry.window.strong_count() > 0 && window::exists(h));
}

fn entry_matches(entry: &ResizeLayoutEntry, live: &Arc<window::Window>) -> bool {
    entry
        .window
        .upgrade()
        .is_some_and(|w| Arc::ptr_eq(&w, live))
}

fn active_sync(entry: &mut ResizeLayoutEntry) -> Arc<ResizeSyncObject> {
    if let Some(obj) = &entry.sync_object {
        if !obj.committed() {
            return Arc::clone(obj);
        }
    }
    let obj = Arc::new(ResizeSyncObject::new());
    entry.sync_object = Some(Arc::clone(&obj));
    obj
}

/// Enables or disables synchronized layout updates during resize operations for
/// `hwnd` (`phnt/include/ntuser.h` `NtUserEnableResizeLayoutSynchronization`,
/// Wine 12 `user32!#2615`).
pub unsafe extern "win64" fn NtUserEnableResizeLayoutSynchronization(
    hwnd: HWND,
    enable: LONG,
) -> BOOL {
    let (h, w) = match live_window(hwnd) {
        Ok(pair) => pair,
        Err(code) => return fail_bool(code),
    };
    let mut map = table().lock().unwrap_or_else(|p| p.into_inner());
    prune_dead(&mut map);
    if enable == 0 {
        map.remove(&h);
        return TRUE;
    }
    if !map.get(&h).is_some_and(|entry| entry_matches(entry, &w)) {
        map.insert(
            h,
            ResizeLayoutEntry {
                window: Arc::downgrade(&w),
                phase: LayoutPhase::Idle,
                sync_object: None,
            },
        );
    }
    TRUE
}

/// Queries whether resize layout synchronization is currently enabled for
/// `hwnd` (`phnt/include/ntuser.h` `NtUserIsResizeLayoutSynchronizationEnabled`,
/// Wine 12 `user32!#2617`).
pub unsafe extern "win64" fn NtUserIsResizeLayoutSynchronizationEnabled(hwnd: HWND) -> BOOL {
    let (h, w) = match live_window(hwnd) {
        Ok(pair) => pair,
        Err(code) => return fail_bool(code),
    };
    let mut map = table().lock().unwrap_or_else(|p| p.into_inner());
    prune_dead(&mut map);
    let enabled = map.get(&h).is_some_and(|entry| entry_matches(entry, &w));
    if enabled {
        TRUE
    } else {
        FALSE
    }
}

/// Initiates a synchronized layout update transaction for `hwnd`
/// (`phnt/include/ntuser.h` `NtUserBeginLayoutUpdate`, Wine 12 `user32!#2616`).
pub unsafe extern "win64" fn NtUserBeginLayoutUpdate(hwnd: HWND) -> BOOL {
    let (h, w) = match live_window(hwnd) {
        Ok(pair) => pair,
        Err(code) => return fail_bool(code),
    };
    let mut map = table().lock().unwrap_or_else(|p| p.into_inner());
    prune_dead(&mut map);
    let Some(entry) = map.get_mut(&h).filter(|entry| entry_matches(entry, &w)) else {
        return fail_bool(ERROR_INVALID_STATE);
    };
    active_sync(entry);
    entry.phase = LayoutPhase::Updating;
    TRUE
}

/// Marks the active layout update transaction for `hwnd` as completed
/// (`phnt/include/ntuser.h` `NtUserLayoutCompleted`, Wine 12 `user32!#2538`).
pub unsafe extern "win64" fn NtUserLayoutCompleted(hwnd: HWND) -> BOOL {
    let (h, w) = match live_window(hwnd) {
        Ok(pair) => pair,
        Err(code) => return fail_bool(code),
    };
    let mut map = table().lock().unwrap_or_else(|p| p.into_inner());
    prune_dead(&mut map);
    let Some(entry) = map.get_mut(&h).filter(|entry| entry_matches(entry, &w)) else {
        return fail_bool(ERROR_INVALID_STATE);
    };
    if entry.phase != LayoutPhase::Updating {
        return fail_bool(ERROR_INVALID_STATE);
    }
    entry.phase = LayoutPhase::Completed;
    TRUE
}

/// Confirms and commits an active synchronized resize transaction for `hwnd`
/// (`phnt/include/ntuser.h` `NtUserConfirmResizeCommit`, Wine 12 `user32!#2621`).
pub unsafe extern "win64" fn NtUserConfirmResizeCommit(hwnd: HWND) -> BOOL {
    let (h, w) = match live_window(hwnd) {
        Ok(pair) => pair,
        Err(code) => return fail_bool(code),
    };
    let mut map = table().lock().unwrap_or_else(|p| p.into_inner());
    prune_dead(&mut map);
    let Some(entry) = map.get_mut(&h).filter(|entry| entry_matches(entry, &w)) else {
        return fail_bool(ERROR_INVALID_STATE);
    };
    let Some(sync_obj) = entry.sync_object.take() else {
        return fail_bool(ERROR_INVALID_STATE);
    };
    entry.phase = LayoutPhase::Idle;
    drop(map);
    sync_obj.commit();
    TRUE
}

/// Retrieves a guest kernel handle for the DirectComposition resize
/// synchronization object associated with `hwnd` (`phnt/include/ntuser.h`
/// `NtUserGetResizeDCompositionSynchronizationObject`, Wine 12 `user32!#2614`).
pub unsafe extern "win64" fn NtUserGetResizeDCompositionSynchronizationObject(
    hwnd: HWND,
    synchronization_object: *mut HANDLE,
) -> BOOL {
    let (h, w) = match live_window(hwnd) {
        Ok(pair) => pair,
        Err(code) => return fail_bool(code),
    };
    if synchronization_object.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(
        synchronization_object as usize,
        std::mem::size_of::<HANDLE>(),
        true,
    ) {
        return fail_bool(err::ERROR_NOACCESS);
    }

    let sync_obj = {
        let mut map = table().lock().unwrap_or_else(|p| p.into_inner());
        prune_dead(&mut map);
        let Some(entry) = map.get_mut(&h).filter(|entry| entry_matches(entry, &w)) else {
            return fail_bool(ERROR_INVALID_STATE);
        };
        active_sync(entry)
    };

    let handle = handles::insert(sync_obj);
    if memory::write_guest_io_bytes(
        synchronization_object.cast(),
        &(handle as usize).to_le_bytes(),
    )
    .is_err()
    {
        handles::close(handle);
        return fail_bool(err::ERROR_NOACCESS);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::{process, threads};
    use crate::user32::{class, cursor, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};

    const WS_OVERLAPPEDWINDOW: u32 = 0x00cf_0000;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str) -> (Vec<u16>, HWND) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as crate::types::LPCWSTR),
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
            WS_OVERLAPPEDWINDOW,
            10,
            10,
            240,
            160,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (cls, hwnd)
    }

    #[test]
    fn invalid_and_desktop_handles_rejected_across_all_syscalls() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let desktop = window::DESKTOP_HWND as HWND;
            let bogus = 0xDEAD_BEEFusize as HWND;
            let mut out_handle: HANDLE = 0x55usize as HANDLE;

            for bad in [null_mut(), desktop, bogus] {
                teb::set_last_error(0);
                assert_eq!(NtUserEnableResizeLayoutSynchronization(bad, 1), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                teb::set_last_error(0);
                assert_eq!(NtUserIsResizeLayoutSynchronizationEnabled(bad), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                teb::set_last_error(0);
                assert_eq!(NtUserBeginLayoutUpdate(bad), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                teb::set_last_error(0);
                assert_eq!(NtUserLayoutCompleted(bad), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                teb::set_last_error(0);
                assert_eq!(NtUserConfirmResizeCommit(bad), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                teb::set_last_error(0);
                assert_eq!(
                    NtUserGetResizeDCompositionSynchronizationObject(bad, &mut out_handle),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            }
            assert_eq!(out_handle, 0x55usize as HANDLE);
        }
    }

    #[test]
    fn resize_layout_lifecycle_sync_handles_unaligned_io_and_isolation() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (cls1, w1) = make_window("corelayout_w1");
            let (cls2, w2) = make_window("corelayout_w2");

            // Default disabled state on both windows.
            assert_eq!(NtUserIsResizeLayoutSynchronizationEnabled(w1), FALSE);
            assert_eq!(NtUserIsResizeLayoutSynchronizationEnabled(w2), FALSE);

            // Operations fail with ERROR_INVALID_STATE while disabled.
            let mut sync_h: HANDLE = null_mut();
            teb::set_last_error(0);
            assert_eq!(NtUserBeginLayoutUpdate(w1), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            teb::set_last_error(0);
            assert_eq!(NtUserLayoutCompleted(w1), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            teb::set_last_error(0);
            assert_eq!(NtUserConfirmResizeCommit(w1), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            teb::set_last_error(0);
            assert_eq!(
                NtUserGetResizeDCompositionSynchronizationObject(w1, &mut sync_h),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
            assert!(sync_h.is_null());

            // Enable resize layout synchronization on w1 (non-zero -1 also enables);
            // w2 remains unaffected.
            assert_eq!(NtUserEnableResizeLayoutSynchronization(w1, -1), TRUE);
            assert_eq!(NtUserIsResizeLayoutSynchronizationEnabled(w1), TRUE);
            assert_eq!(NtUserIsResizeLayoutSynchronizationEnabled(w2), FALSE);

            // Null / unwritable output pointers fail cleanly before handle allocation.
            teb::set_last_error(0);
            assert_eq!(
                NtUserGetResizeDCompositionSynchronizationObject(w1, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            teb::set_last_error(0);
            assert_eq!(
                NtUserGetResizeDCompositionSynchronizationObject(w1, 0x10usize as *mut HANDLE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // While enabled and idle, LayoutCompleted and ConfirmResizeCommit fail.
            teb::set_last_error(0);
            assert_eq!(NtUserLayoutCompleted(w1), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            teb::set_last_error(0);
            assert_eq!(NtUserConfirmResizeCommit(w1), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // Full transaction: BeginLayoutUpdate -> GetResizeSync (aligned & unaligned)
            // -> LayoutCompleted -> ConfirmResizeCommit.
            assert_eq!(NtUserBeginLayoutUpdate(w1), TRUE);
            assert_eq!(
                NtUserGetResizeDCompositionSynchronizationObject(w1, &mut sync_h),
                TRUE
            );
            assert!(!sync_h.is_null());

            // Unaligned (+1 byte) output buffer with guard sentinels.
            let mut raw = [0xA5u8; std::mem::size_of::<HANDLE>() + 2];
            let unaligned_out = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                NtUserGetResizeDCompositionSynchronizationObject(w1, unaligned_out),
                TRUE
            );
            let sync_h2 = unaligned_out.read_unaligned();
            assert!(!sync_h2.is_null());
            assert_ne!(sync_h2, sync_h);
            assert_eq!(raw[0], 0xA5);
            assert_eq!(raw[raw.len() - 1], 0xA5);

            // Both handles reference the same uncommitted transaction object.
            let obj1 = handles::get_as::<ResizeSyncObject>(sync_h).expect("sync_h live");
            let obj2 = handles::get_as::<ResizeSyncObject>(sync_h2).expect("sync_h2 live");
            assert!(Arc::ptr_eq(&obj1, &obj2));
            assert!(!obj1.committed());
            assert_eq!(threads::WaitForSingleObject(sync_h, 0), 258);

            // Real kernel handle semantics: GetHandleInformation, DuplicateHandle, CloseHandle.
            let mut hflags = 0xFFFFu32;
            assert_eq!(threads::GetHandleInformation(sync_h, &mut hflags), TRUE);
            let cur_proc = process::GetCurrentProcess();
            let mut dup_h: HANDLE = null_mut();
            assert_eq!(
                threads::DuplicateHandle(
                    cur_proc,
                    sync_h,
                    cur_proc,
                    &mut dup_h,
                    0,
                    FALSE,
                    DUPLICATE_SAME_ACCESS,
                ),
                TRUE
            );
            assert!(!dup_h.is_null());
            assert_ne!(dup_h, sync_h);
            assert_eq!(threads::CloseHandle(dup_h), TRUE);
            assert_eq!(threads::CloseHandle(sync_h2), TRUE);

            // Idempotent re-enable preserves the active transaction.
            assert_eq!(NtUserEnableResizeLayoutSynchronization(w1, 1), TRUE);

            // LayoutCompleted transitions Updating -> Completed (once).
            assert_eq!(NtUserLayoutCompleted(w1), TRUE);
            teb::set_last_error(0);
            assert_eq!(NtUserLayoutCompleted(w1), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // ConfirmResizeCommit commits the sync object and returns to Idle (once).
            assert_eq!(NtUserConfirmResizeCommit(w1), TRUE);
            assert!(obj1.committed());
            assert_eq!(threads::WaitForSingleObject(sync_h, 0), 0);
            teb::set_last_error(0);
            assert_eq!(NtUserConfirmResizeCommit(w1), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
            assert_eq!(threads::CloseHandle(sync_h), TRUE);
            assert_eq!(threads::CloseHandle(sync_h), FALSE);

            // Lazy sync-object workflow (without BeginLayoutUpdate) gets a new generation
            // and can be committed directly.
            let mut lazy_h: HANDLE = null_mut();
            assert_eq!(
                NtUserGetResizeDCompositionSynchronizationObject(w1, &mut lazy_h),
                TRUE
            );
            let lazy_obj = handles::get_as::<ResizeSyncObject>(lazy_h).expect("lazy_h live");
            assert!(!Arc::ptr_eq(&obj1, &lazy_obj));
            assert!(!lazy_obj.committed());
            assert_eq!(NtUserConfirmResizeCommit(w1), TRUE);
            assert!(lazy_obj.committed());
            assert_eq!(threads::CloseHandle(lazy_h), TRUE);

            // Disabling clears state and rejects subsequent layout updates.
            assert_eq!(NtUserBeginLayoutUpdate(w1), TRUE);
            assert_eq!(NtUserEnableResizeLayoutSynchronization(w1, 0), TRUE);
            assert_eq!(NtUserIsResizeLayoutSynchronizationEnabled(w1), FALSE);
            teb::set_last_error(0);
            assert_eq!(NtUserLayoutCompleted(w1), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // Re-enable, then destroy window: table prunes and rejects destroyed HWND.
            assert_eq!(NtUserEnableResizeLayoutSynchronization(w1, 1), TRUE);
            assert_eq!(NtUserBeginLayoutUpdate(w1), TRUE);
            assert_eq!(window::DestroyWindow(w1), TRUE);
            teb::set_last_error(0);
            assert_eq!(NtUserIsResizeLayoutSynchronizationEnabled(w1), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            teb::set_last_error(0);
            assert_eq!(NtUserConfirmResizeCommit(w1), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            assert_eq!(window::DestroyWindow(w2), TRUE);
            let _ = class::UnregisterClassW(cls1.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls2.as_ptr(), null_mut());
        }
    }
}
