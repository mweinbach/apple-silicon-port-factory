//! Verified guest-local Win64 `win32u.dll` pointer input target redirection
//! syscall (`win32u::target301`), matching `user32.dll` wrappers
//! (`RegisterPointerInputTarget`, `UnregisterPointerInputTarget`), and guest
//! pointer injection routing hook.
//!
//! # Implemented exports
//! - `win32u!NtUserRegisterPointerInputTarget(hwnd: HWND, reserved: usize, pointer_type: u32, register: BOOL) -> BOOL`
//! - `user32!RegisterPointerInputTarget(hwnd: HWND, pointer_type: u32) -> BOOL`
//!   (forwards to `NtUserRegisterPointerInputTarget(hwnd, 0, pointer_type, TRUE)`)
//! - `user32!UnregisterPointerInputTarget(hwnd: HWND, pointer_type: u32) -> BOOL`
//!   (forwards to `NtUserRegisterPointerInputTarget(hwnd, 0, pointer_type, FALSE)`)
//!
//! # Real guest pointer routing consumer
//! - `redirect_target(pointer_type: u32) -> Option<usize>` (hooked into
//!   `user32::input::touch::injection::inject` ahead of `WindowFromPoint`):
//!   when a live, non-destroying window on the active window station and caller
//!   desktop is registered for `PT_TOUCH` (`2`) or `PT_PEN` (`3`), guest touch
//!   (`InjectTouchInput` / synthetic `PT_TOUCH`) or pen (synthetic `PT_PEN`)
//!   contacts are redirected to that registered target window instead of normal
//!   hit-testing (`WindowFromPoint` / `WM_NCHITTEST`), matching retail
//!   `CTouchProcessor::UpdateInputCaptureAndGetTarget` ->
//!   `EditionIsPointerInputRedirected`.
//! - `on_window_destroyed(hwnd: usize)` (hooked into
//!   `user32::window::free_window`) plus lazy `Weak<Window>` +
//!   `!destroying` pruning (`UpdatePointerRedirIsAlive` semantics) ensures
//!   destroying or destroyed windows never remain registered or receive
//!   redirected contacts.
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB inspection)
//! Verified against Microsoft retail x86/x64 binaries and matching public PDBs:
//! - Windows 10 `10.0.19041` x86 & x64 `win32kfull.sys` + `win32kfull.pdb`
//!   (`1CE4F654261F0DA5D6DC6C00E2DFDB8E`, `EEB95C9DABEA359AD2AAC0227B24AF70`):
//!   - `_NtUserRegisterPointerInputTarget@16` (`0x1581d5`) and
//!     `__RegisterPointerInputTarget@16` (`0x14bf68`) prove the 4-arg Win10/11
//!     ABI `(HWND, ULONG_PTR reserved, POINTER_INPUT_TYPE, BOOL fRegister) -> BOOL`.
//!   - x64 `NtUserRegisterPointerInputTarget` (`0x200f20..0x20102a`) and
//!     `_RegisterPointerInputTarget` (`0x1f2854`): identical to Win11.
//! - Windows 11 `10.0.22000` x64 `win32kfull.sys` + `win32kfull.pdb`
//!   (`0E4E8B01F7167A60959DC0F32707024D`, `0x1fde00`, `0x1ef2c4`) and Windows 11
//!   `10.0.26100.863` x64 `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA`):
//!   - `NtUserRegisterPointerInputTarget` (`0x2a3c90..0x2a3d95`):
//!     - Ignores `rdx` (`reserved`); validates `hwnd` via `ValidateHwnd`
//!       (`ERROR_INVALID_WINDOW_HANDLE = 1400` on invalid/null/destroyed).
//!     - Requires caller thread ownership (`pti == pwnd->head.pti`), else
//!       `ERROR_ACCESS_DENIED (5)`.
//!     - When `fRegister != 0`, rejects windows being destroyed
//!       (`pWnd+0x13 < 0 || pWnd+0x14 < 0`, matching `IsWindowBeingDestroyed`
//!       `0x053cb8`) with `ERROR_INVALID_PARAMETER (87)`.
//!     - Validates `pointerType` in `{PT_TOUCH (2), PT_PEN (3)}`
//!       (`(pointerType - 2) <= 1`), else `ERROR_INVALID_PARAMETER (87)`.
//!   - `_RegisterPointerInputTarget` (`0x29a01c..0x29a194`) and
//!     `UpdatePointerRedirIsAlive` (`0x1f1f5c..0x1f200a`):
//!     - Requires live desktop/windowstation (`pwnd->rpdesk != NULL &&
//!       rpdesk->rpwinstaParent != NULL`, else `ERROR_INVALID_PARAMETER`),
//!       prunes any destroying/dead targets in the two per-windowstation slots
//!       (`rpwinsta+0xd0` for `PT_TOUCH`, `+0xd8` for `PT_PEN`).
//!     - On register (`fRegister != 0`): if occupied by the same window returns
//!       `TRUE`; if occupied by a different live window fails with
//!       `ERROR_ACCESS_DENIED (5)`; if vacant stores the window and returns
//!       `TRUE`, preserving `LastError`.
//!     - On unregister (`fRegister == 0`): unlocks the slot iff occupied by
//!       `hwnd`, and always returns `TRUE` preserving `LastError`.
//!   - `EditionIsPointerInputRedirected` (`0x1f1e40..0x1f1f51`),
//!     `IsPointerInputRedirected` (`0x1f1dac..0x1f1e37`), and `win32kbase.sys`
//!     `CTouchProcessor::UpdateInputCaptureAndGetTarget` (`0x21c7f0..0x21c8c9`):
//!     redirects `PT_TOUCH`/`PT_PEN` pointer frames directly to the live
//!     registered target window before normal hit-testing.
//! - Retail `win32u.dll` (`10.0.22000` ord `1218` SSN `0x14ec`, `10.0.22621`
//!   ord `1223` SSN `0x14ed`, `10.0.26100.863` ord `1244` SSN `0x14f9`).
//! - Retail `user32.dll` + `user32.pdb` (`10.0.26100.712` `20E5AE40...` and
//!   `10.0.28000` `A5B0C75D...`):
//!   - `RegisterPointerInputTarget` (`0x76c80` / `0x78560`, named ord `2254`):
//!     `mov r8d, edx; mov r9d, 1; xor edx, edx; jmp [__imp_NtUserRegisterPointerInputTarget]`.
//!   - `UnregisterPointerInputTarget` (`0x76ca0` / `0x78620`, named ord `2462`):
//!     `mov r8d, edx; xor r9d, r9d; xor edx, edx; jmp [__imp_NtUserRegisterPointerInputTarget]`.
//!   - `RegisterPointerInputTargetEx` and `UnregisterPointerInputTargetEx`
//!     (`0x76bc0` / `0x78240`): unconditionally call
//!     `RtlSetLastWin32Error(ERROR_NOT_SUPPORTED (0x32))` and return `FALSE`
//!     (failure-only in retail Windows; absent from `db/wine12_exports.tsv`;
//!     intentionally withheld).
//!
//! # Audited candidates intentionally withheld (verified retail PE/PDB evidence)
//! - `win32u!NtUserGetInputContainerId` / `user32!#2650`
//!   (`-noname GetInputContainerId`, `win32kbase.sys` `26100.863` `0x1d38e0`,
//!   `ResolveContainerId` `0x1be968`, `ValidateHbwnd` `0x165440`,
//!   `win32kns.sys` `10.0.26100.1150` `IVResolveContainerId` `0x1510`,
//!   `user32.dll` `#2650` `26100`/`28000`):
//!   - Requires both an active Hyper-V / VAIL Input Virtualization container
//!     callback (`W32GetUserSessionState()+0x4a28` -> `win32kns!IVResolveContainerId`,
//!     else `STATUS_NOT_SUPPORTED` -> `ERROR_INVALID_PARAMETER`) and a type-`0x17`
//!     `HBWND` handle (`ValidateHbwnd`, produced only by unimplemented
//!     `NtUserCreateBaseWindow`). Failure-only without Hyper-V IV and `HBWND`.
//!
//! # Documented limits
//! - Strictly single-process, guest-local state: `win32-rt` has no separate
//!   `UIAccess` token elevation boundary or second Win32 process, so guest
//!   synthetic pointer injection is treated as external digitizer input and
//!   redirected to the registered target window (rather than self-exempted via
//!   cross-process `ppi` comparison). Host input services are never touched.

use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{e, misc, set_error, window};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};

const PT_TOUCH: u32 = 2;
const PT_PEN: u32 = 3;

#[derive(Clone)]
struct TargetEntry {
    hwnd: usize,
    weak: Weak<window::Window>,
    tid: u32,
}

/// Per-(window station, pointer slot) redirection table mirroring
/// `tagWINDOWSTATION` `+0xd0` (`PT_TOUCH`, slot 0) and `+0xd8` (`PT_PEN`, slot 1).
/// Never held while querying `window::get`, `Window::data`, `same_desktop`, or
/// invoking any guest callback.
static POINTER_TARGETS: LazyLock<Mutex<HashMap<(usize, usize), TargetEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[inline]
fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

#[inline]
fn slot_index(pointer_type: u32) -> Option<usize> {
    match pointer_type {
        PT_TOUCH => Some(0),
        PT_PEN => Some(1),
        _ => None,
    }
}

/// Revalidates a snapshotted slot entry outside `POINTER_TARGETS`
/// (`UpdatePointerRedirIsAlive` + `IsWindowBeingDestroyed` semantics).
fn resolve_live_entry(entry: &TargetEntry) -> Option<Arc<window::Window>> {
    let w = entry.weak.upgrade()?;
    let live = window::get(entry.hwnd)?;
    if !Arc::ptr_eq(&live, &w) || live.tid != entry.tid || live.data().destroying {
        return None;
    }
    Some(live)
}

fn prune_if_same(key: (usize, usize), stale: &TargetEntry) {
    let mut map = POINTER_TARGETS.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(cur) = map.get(&key) {
        if cur.hwnd == stale.hwnd && cur.weak.ptr_eq(&stale.weak) {
            map.remove(&key);
        }
    }
}

/// Clears any registered pointer input target slots owned by `hwnd` on window
/// teardown (`user32::window::free_window`).
pub(crate) fn on_window_destroyed(hwnd: usize) {
    POINTER_TARGETS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .retain(|_, entry| entry.hwnd != hwnd);
}

/// Returns the live registered pointer input target HWND for `pointer_type`
/// (`PT_TOUCH` or `PT_PEN`) on the active window station and caller desktop,
/// pruning stale or destroying entries cleanly (`EditionIsPointerInputRedirected`
/// + `UpdatePointerRedirIsAlive`). Preserves `TEB.LastErrorValue`.
pub(crate) fn redirect_target(pointer_type: u32) -> Option<usize> {
    let slot = slot_index(pointer_type)?;
    let winsta = unsafe { misc::GetProcessWindowStation() };
    if winsta == 0 {
        return None;
    }
    let key = (winsta, slot);
    let entry = {
        let map = POINTER_TARGETS.lock().unwrap_or_else(|p| p.into_inner());
        map.get(&key).cloned()?
    };
    let Some(live) = resolve_live_entry(&entry) else {
        prune_if_same(key, &entry);
        return None;
    };
    if !misc::same_desktop(teb::thread_id(), live.tid) {
        return None;
    }
    Some(live.hwnd)
}

/// Registers or unregisters `hwnd` as the per-window-station pointer input
/// redirection target for `PT_TOUCH` (`2`) or `PT_PEN` (`3`)
/// (`win32kfull.sys` `0x2a3c90`, `_RegisterPointerInputTarget` `0x29a01c`).
pub unsafe extern "win64" fn NtUserRegisterPointerInputTarget(
    hwnd: HWND,
    _reserved: usize,
    pointer_type: u32,
    register: BOOL,
) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        return fail(e::INVALID_WINDOW_HANDLE);
    };
    if w.tid != teb::thread_id() {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    let is_register = register != FALSE;
    if is_register && w.data().destroying {
        return fail(e::INVALID_PARAMETER);
    }
    let Some(slot) = slot_index(pointer_type) else {
        return fail(e::INVALID_PARAMETER);
    };
    let winsta = misc::GetProcessWindowStation();
    if winsta == 0 {
        return fail(e::INVALID_PARAMETER);
    }

    let key = (winsta, slot);
    let self_weak = Arc::downgrade(&w);

    loop {
        let existing = {
            let map = POINTER_TARGETS.lock().unwrap_or_else(|p| p.into_inner());
            map.get(&key).cloned()
        };
        if let Some(ref cur) = existing {
            if resolve_live_entry(cur).is_none() {
                prune_if_same(key, cur);
                continue;
            }
        }

        let mut map = POINTER_TARGETS.lock().unwrap_or_else(|p| p.into_inner());
        if is_register {
            if let Some(cur) = map.get(&key) {
                if cur.hwnd == w.hwnd && cur.weak.ptr_eq(&self_weak) {
                    return TRUE;
                }
                if existing
                    .as_ref()
                    .is_some_and(|e| e.hwnd == cur.hwnd && e.weak.ptr_eq(&cur.weak))
                {
                    drop(map);
                    return fail(err::ERROR_ACCESS_DENIED);
                }
                // Slot changed concurrently; re-validate outside lock.
                continue;
            }
            if map.try_reserve(1).is_err() {
                return fail(err::ERROR_OUTOFMEMORY);
            }
            map.insert(
                key,
                TargetEntry {
                    hwnd: w.hwnd,
                    weak: self_weak,
                    tid: w.tid,
                },
            );
            return TRUE;
        } else {
            if let Some(cur) = map.get(&key) {
                if cur.hwnd == w.hwnd && cur.weak.ptr_eq(&self_weak) {
                    map.remove(&key);
                }
            }
            return TRUE;
        }
    }
}

/// `user32!RegisterPointerInputTarget(hwnd, pointerType) -> BOOL`
/// (`user32.dll` `10.0.26100.712` `0x76c80`, `10.0.28000` `0x78560`).
pub(crate) unsafe extern "win64" fn register_pointer_input_target(
    hwnd: HWND,
    pointer_type: u32,
) -> BOOL {
    NtUserRegisterPointerInputTarget(hwnd, 0, pointer_type, TRUE)
}

/// `user32!UnregisterPointerInputTarget(hwnd, pointerType) -> BOOL`
/// (`user32.dll` `10.0.26100.712` `0x76ca0`, `10.0.28000` `0x78620`).
pub(crate) unsafe extern "win64" fn unregister_pointer_input_target(
    hwnd: HWND,
    pointer_type: u32,
) -> BOOL {
    NtUserRegisterPointerInputTarget(hwnd, 0, pointer_type, FALSE)
}

#[cfg(test)]
fn reset_targets_for_test() {
    POINTER_TARGETS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::user32::{
        class, defproc, input, message, register_typed_host_wndproc, wm, ws, LPARAM, LRESULT, MSG,
        WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    const PT_POINTER: u32 = 1;
    const PT_MOUSE: u32 = 4;
    const PT_TOUCHPAD: u32 = 5;
    const POINTER_FEEDBACK_NONE: u32 = 3;
    const POINTER_FLAG_INRANGE: u32 = 0x0000_0002;
    const POINTER_FLAG_INCONTACT: u32 = 0x0000_0004;
    const POINTER_FLAG_DOWN: u32 = 0x0001_0000;
    const POINTER_FLAG_UP: u32 = 0x0004_0000;
    const WM_POINTERDOWN: u32 = 0x0246;
    const WM_POINTERUP: u32 = 0x0247;
    const PM_REMOVE: u32 = 0x0001;
    const TOUCH_INFO_SIZE: usize = 144;
    const PTI_SIZE: usize = 152;
    const POINTER_INFO_SIZE: usize = 96;
    const PEN_INFO_SIZE: usize = 120;

    struct TargetResetGuard;

    impl TargetResetGuard {
        fn new() -> Self {
            reset_targets_for_test();
            Self
        }
    }

    impl Drop for TargetResetGuard {
        fn drop(&mut self) {
            reset_targets_for_test();
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(
        name: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        wndproc: usize,
    ) -> (HWND, Vec<u16>) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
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
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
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
        (hwnd, cls)
    }

    fn build_touch_info(id: u32, x: i32, y: i32, flags: u32) -> [u8; TOUCH_INFO_SIZE] {
        let mut buf = [0u8; TOUCH_INFO_SIZE];
        buf[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        buf[4..8].copy_from_slice(&id.to_le_bytes());
        buf[12..16].copy_from_slice(&flags.to_le_bytes());
        buf[32..36].copy_from_slice(&x.to_le_bytes());
        buf[36..40].copy_from_slice(&y.to_le_bytes());
        buf[100..104].copy_from_slice(&1u32.to_le_bytes()); // TOUCH_MASK_CONTACTAREA
        buf[104..108].copy_from_slice(&(x - 2).to_le_bytes());
        buf[108..112].copy_from_slice(&(y - 2).to_le_bytes());
        buf[112..116].copy_from_slice(&(x + 2).to_le_bytes());
        buf[116..120].copy_from_slice(&(y + 2).to_le_bytes());
        buf
    }

    fn build_touch_pti(id: u32, x: i32, y: i32, flags: u32) -> [u8; PTI_SIZE] {
        let mut buf = [0u8; PTI_SIZE];
        buf[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        buf[8..8 + TOUCH_INFO_SIZE].copy_from_slice(&build_touch_info(id, x, y, flags));
        buf
    }

    fn build_pen_pti(id: u32, x: i32, y: i32, flags: u32) -> [u8; PTI_SIZE] {
        let mut buf = [0u8; PTI_SIZE];
        buf[0..4].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[8..12].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[12..16].copy_from_slice(&id.to_le_bytes());
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        buf[40..44].copy_from_slice(&x.to_le_bytes());
        buf[44..48].copy_from_slice(&y.to_le_bytes());
        buf[108..112].copy_from_slice(&1u32.to_le_bytes()); // PEN_MASK_PRESSURE
        buf[112..116].copy_from_slice(&512u32.to_le_bytes());
        buf
    }

    unsafe fn drain_pointer_msgs(hwnd: HWND) {
        let mut msg: MSG = std::mem::zeroed();
        while message::PeekMessageW(&mut msg, hwnd, 0x0245, 0x024A, PM_REMOVE) != FALSE {}
    }

    #[test]
    fn validation_exclusive_ownership_and_cross_thread_contract() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = TargetResetGuard::new();

        unsafe {
            // Invalid / null / desktop HWNDs -> ERROR_INVALID_WINDOW_HANDLE (1400).
            for bad_hwnd in [
                null_mut(),
                0xDEAD_BEEFusize as HWND,
                window::DESKTOP_HWND as HWND,
            ] {
                teb::set_last_error(0);
                assert_eq!(
                    NtUserRegisterPointerInputTarget(bad_hwnd, 0, PT_TOUCH, TRUE),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                teb::set_last_error(0);
                assert_eq!(register_pointer_input_target(bad_hwnd, PT_TOUCH), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                teb::set_last_error(0);
                assert_eq!(unregister_pointer_input_target(bad_hwnd, PT_TOUCH), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            }

            let (hwnd_a, cls_a) = make_window(
                "target301_val_a",
                20,
                20,
                80,
                80,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let (hwnd_b, cls_b) = make_window(
                "target301_val_b",
                120,
                20,
                80,
                80,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );

            // Invalid pointer types -> ERROR_INVALID_PARAMETER (87) on both register and unregister.
            for bad_type in [0u32, PT_POINTER, PT_MOUSE, PT_TOUCHPAD, 6, u32::MAX] {
                teb::set_last_error(0);
                assert_eq!(
                    NtUserRegisterPointerInputTarget(hwnd_a, 0, bad_type, TRUE),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

                teb::set_last_error(0);
                assert_eq!(
                    NtUserRegisterPointerInputTarget(hwnd_a, 0, bad_type, FALSE),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            }

            // Unregistering when slot is vacant succeeds and preserves LastError.
            teb::set_last_error(0x1357_0301);
            assert_eq!(unregister_pointer_input_target(hwnd_a, PT_TOUCH), TRUE);
            assert_eq!(teb::last_error(), 0x1357_0301);

            // Register PT_TOUCH on hwnd_a with non-zero reserved arg (ignored by retail kernel).
            teb::set_last_error(0x2468_0301);
            assert_eq!(
                NtUserRegisterPointerInputTarget(hwnd_a, 0xCAFE_BABE, PT_TOUCH, TRUE),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2468_0301);
            assert_eq!(redirect_target(PT_TOUCH), Some(hwnd_a as usize));
            assert_eq!(redirect_target(PT_PEN), None);

            // Idempotent re-register by same owner preserves LastError.
            teb::set_last_error(0x3579_0301);
            assert_eq!(register_pointer_input_target(hwnd_a, PT_TOUCH), TRUE);
            assert_eq!(teb::last_error(), 0x3579_0301);

            // Conflicting registration by a different live window fails with ERROR_ACCESS_DENIED (5).
            teb::set_last_error(0);
            assert_eq!(register_pointer_input_target(hwnd_b, PT_TOUCH), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(redirect_target(PT_TOUCH), Some(hwnd_a as usize));

            // Independent PT_PEN slot can be held simultaneously by hwnd_b.
            teb::set_last_error(0x468A_0301);
            assert_eq!(register_pointer_input_target(hwnd_b, PT_PEN), TRUE);
            assert_eq!(teb::last_error(), 0x468A_0301);
            assert_eq!(redirect_target(PT_TOUCH), Some(hwnd_a as usize));
            assert_eq!(redirect_target(PT_PEN), Some(hwnd_b as usize));

            // Non-owner unregister succeeds preserving LastError without clearing owner's slot.
            teb::set_last_error(0x579B_0301);
            assert_eq!(unregister_pointer_input_target(hwnd_b, PT_TOUCH), TRUE);
            assert_eq!(teb::last_error(), 0x579B_0301);
            assert_eq!(redirect_target(PT_TOUCH), Some(hwnd_a as usize));

            // Cross-thread registration & unregistration are rejected with ERROR_ACCESS_DENIED (5).
            let raw_a = hwnd_a as usize;
            let cross = std::thread::spawn(move || {
                teb::set_last_error(0);
                let r1 = NtUserRegisterPointerInputTarget(raw_a as HWND, 0, PT_TOUCH, TRUE);
                let e1 = teb::last_error();
                teb::set_last_error(0);
                let r2 = NtUserRegisterPointerInputTarget(raw_a as HWND, 0, PT_TOUCH, FALSE);
                let e2 = teb::last_error();
                (r1, e1, r2, e2)
            })
            .join()
            .unwrap();
            assert_eq!(
                cross,
                (FALSE, err::ERROR_ACCESS_DENIED, FALSE, err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(redirect_target(PT_TOUCH), Some(hwnd_a as usize));

            // Owner unregister frees slot so hwnd_b can now register PT_TOUCH.
            teb::set_last_error(0x68AC_0301);
            assert_eq!(unregister_pointer_input_target(hwnd_a, PT_TOUCH), TRUE);
            assert_eq!(teb::last_error(), 0x68AC_0301);
            assert_eq!(redirect_target(PT_TOUCH), None);

            assert_eq!(register_pointer_input_target(hwnd_b, PT_TOUCH), TRUE);
            assert_eq!(redirect_target(PT_TOUCH), Some(hwnd_b as usize));

            // Destroying hwnd_b clears both PT_TOUCH and PT_PEN slots without explicit unregister.
            assert_eq!(window::DestroyWindow(hwnd_b), TRUE);
            assert_eq!(redirect_target(PT_TOUCH), None);
            assert_eq!(redirect_target(PT_PEN), None);

            // Destroyed handle is rejected with ERROR_INVALID_WINDOW_HANDLE (1400).
            teb::set_last_error(0);
            assert_eq!(register_pointer_input_target(hwnd_b, PT_TOUCH), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            assert_eq!(window::DestroyWindow(hwnd_a), TRUE);
            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_b.as_ptr(), null_mut());
        }
    }

    #[test]
    fn destroying_callback_revalidation_and_slot_takeover() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = TargetResetGuard::new();

        static BACKUP_HWND: AtomicUsize = AtomicUsize::new(0);
        static SELF_REG_OK: AtomicU32 = AtomicU32::new(99);
        static SELF_REG_ERR: AtomicU32 = AtomicU32::new(0);
        static TAKEOVER_OK: AtomicU32 = AtomicU32::new(99);

        unsafe extern "win64" fn destroy_probe_wndproc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == wm::DESTROY {
                // While destroying, re-registering self must fail with ERROR_INVALID_PARAMETER.
                teb::set_last_error(0);
                let self_r = NtUserRegisterPointerInputTarget(hwnd, 0, PT_TOUCH, TRUE);
                SELF_REG_OK.store(self_r as u32, Ordering::SeqCst);
                SELF_REG_ERR.store(teb::last_error(), Ordering::SeqCst);

                // Meanwhile a live second window can immediately take over the slot
                // because UpdatePointerRedirIsAlive prunes destroying targets.
                let backup = BACKUP_HWND.load(Ordering::SeqCst) as HWND;
                if !backup.is_null() {
                    let take_r = NtUserRegisterPointerInputTarget(backup, 0, PT_TOUCH, TRUE);
                    TAKEOVER_OK.store(take_r as u32, Ordering::SeqCst);
                }
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            SELF_REG_OK.store(99, Ordering::SeqCst);
            SELF_REG_ERR.store(0, Ordering::SeqCst);
            TAKEOVER_OK.store(99, Ordering::SeqCst);

            let wproc = register_typed_host_wndproc(destroy_probe_wndproc);
            let (hwnd_a, cls_a) = make_window("target301_cb_a", 20, 20, 80, 80, wproc);
            let (hwnd_b, cls_b) = make_window(
                "target301_cb_b",
                120,
                20,
                80,
                80,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            BACKUP_HWND.store(hwnd_b as usize, Ordering::SeqCst);

            assert_eq!(register_pointer_input_target(hwnd_a, PT_TOUCH), TRUE);
            assert_eq!(redirect_target(PT_TOUCH), Some(hwnd_a as usize));

            assert_eq!(window::DestroyWindow(hwnd_a), TRUE);
            BACKUP_HWND.store(0, Ordering::SeqCst);

            assert_eq!(SELF_REG_OK.load(Ordering::SeqCst), FALSE as u32);
            assert_eq!(SELF_REG_ERR.load(Ordering::SeqCst), e::INVALID_PARAMETER);
            assert_eq!(TAKEOVER_OK.load(Ordering::SeqCst), TRUE as u32);
            assert_eq!(redirect_target(PT_TOUCH), Some(hwnd_b as usize));

            assert_eq!(window::DestroyWindow(hwnd_b), TRUE);
            assert_eq!(redirect_target(PT_TOUCH), None);

            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_b.as_ptr(), null_mut());
        }
    }

    #[test]
    fn guest_pointer_injection_redirection_touch_and_pen() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _reset = TargetResetGuard::new();

        static OTHER_NCHITTEST_COUNT: AtomicU32 = AtomicU32::new(0);

        unsafe extern "win64" fn count_hittest_wndproc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == wm::NCHITTEST {
                OTHER_NCHITTEST_COUNT.fetch_add(1, Ordering::SeqCst);
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            OTHER_NCHITTEST_COUNT.store(0, Ordering::SeqCst);
            let hit_proc = register_typed_host_wndproc(count_hittest_wndproc);
            let (target_wnd, cls_t) = make_window(
                "target301_redir_target",
                20,
                20,
                100,
                100,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let (other_wnd, cls_o) =
                make_window("target301_redir_other", 220, 20, 100, 100, hit_proc);

            assert_eq!(input::InitializeTouchInjection(2, POINTER_FEEDBACK_NONE), TRUE);

            // Unaligned buffers (+1 byte offset) to exercise checked unaligned guest I/O.
            let mut touch_buf = [0u8; TOUCH_INFO_SIZE + 4];
            let mut info_buf = [0u8; POINTER_INFO_SIZE + 4];
            let mut touch_out = [0u8; TOUCH_INFO_SIZE + 4];
            let mut pen_out = [0u8; PEN_INFO_SIZE + 4];
            let mut pti_buf = [0u8; PTI_SIZE + 4];
            let mut msg: MSG = std::mem::zeroed();

            // 1. Baseline without registration: touch at (260, 60) hits other_wnd.
            let hits_before = OTHER_NCHITTEST_COUNT.load(Ordering::SeqCst);
            touch_buf[1..1 + TOUCH_INFO_SIZE].copy_from_slice(&build_touch_info(
                0,
                260,
                60,
                POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
            ));
            assert_eq!(input::InjectTouchInput(1, touch_buf.as_ptr().add(1)), TRUE);
            assert!(OTHER_NCHITTEST_COUNT.load(Ordering::SeqCst) > hits_before);
            assert_eq!(
                message::PeekMessageW(&mut msg, other_wnd, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            let base_pid = (msg.wparam & 0xFFFF) as u32;
            assert_eq!(input::GetPointerInfo(base_pid, info_buf.as_mut_ptr().add(1)), TRUE);
            let base_target =
                usize::from_le_bytes(info_buf[1 + 24..1 + 32].try_into().unwrap());
            assert_eq!(base_target, other_wnd as usize);
            touch_buf[1..1 + TOUCH_INFO_SIZE]
                .copy_from_slice(&build_touch_info(0, 260, 60, POINTER_FLAG_UP));
            assert_eq!(input::InjectTouchInput(1, touch_buf.as_ptr().add(1)), TRUE);
            drain_pointer_msgs(other_wnd);
            drain_pointer_msgs(target_wnd);

            // 2. Register target_wnd for PT_TOUCH: touch at (260, 60) redirects to target_wnd
            //    without invoking other_wnd's WM_NCHITTEST.
            assert_eq!(register_pointer_input_target(target_wnd, PT_TOUCH), TRUE);
            let hits_while_redir = OTHER_NCHITTEST_COUNT.load(Ordering::SeqCst);
            touch_buf[1..1 + TOUCH_INFO_SIZE].copy_from_slice(&build_touch_info(
                0,
                260,
                60,
                POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
            ));
            assert_eq!(input::InjectTouchInput(1, touch_buf.as_ptr().add(1)), TRUE);
            assert_eq!(OTHER_NCHITTEST_COUNT.load(Ordering::SeqCst), hits_while_redir);
            assert_eq!(
                message::PeekMessageW(&mut msg, other_wnd, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                FALSE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, target_wnd, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            let redir_pid = (msg.wparam & 0xFFFF) as u32;
            assert_eq!(
                input::GetPointerTouchInfo(redir_pid, touch_out.as_mut_ptr().add(1)),
                TRUE
            );
            let redir_target =
                usize::from_le_bytes(touch_out[1 + 24..1 + 32].try_into().unwrap());
            let redir_x = i32::from_le_bytes(touch_out[1 + 32..1 + 36].try_into().unwrap());
            let redir_y = i32::from_le_bytes(touch_out[1 + 36..1 + 40].try_into().unwrap());
            assert_eq!(redir_target, target_wnd as usize);
            assert_eq!((redir_x, redir_y), (260, 60));
            touch_buf[1..1 + TOUCH_INFO_SIZE]
                .copy_from_slice(&build_touch_info(0, 260, 60, POINTER_FLAG_UP));
            assert_eq!(input::InjectTouchInput(1, touch_buf.as_ptr().add(1)), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut msg, target_wnd, WM_POINTERUP, WM_POINTERUP, PM_REMOVE),
                TRUE
            );
            drain_pointer_msgs(target_wnd);

            // 3. Synthetic PT_PEN is NOT redirected while only PT_TOUCH is registered.
            let screen = misc::virtual_screen();
            let (syn_x, syn_y) = (260 - screen.left, 60 - screen.top);
            let pen_dev = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert_ne!(pen_dev, 0);
            pti_buf[1..1 + PTI_SIZE].copy_from_slice(&build_pen_pti(
                0,
                syn_x,
                syn_y,
                POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
            ));
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, pti_buf.as_ptr().add(1), 1),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, other_wnd, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            let pen_pid_unredir = (msg.wparam & 0xFFFF) as u32;
            assert_eq!(
                input::GetPointerPenInfo(pen_pid_unredir, pen_out.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!(
                usize::from_le_bytes(pen_out[1 + 24..1 + 32].try_into().unwrap()),
                other_wnd as usize
            );
            pti_buf[1..1 + PTI_SIZE]
                .copy_from_slice(&build_pen_pti(0, syn_x, syn_y, POINTER_FLAG_UP));
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, pti_buf.as_ptr().add(1), 1),
                TRUE
            );
            drain_pointer_msgs(other_wnd);

            // 4. Register target_wnd for PT_PEN via syscall -> synthetic PT_PEN redirects to target_wnd.
            assert_eq!(
                NtUserRegisterPointerInputTarget(target_wnd, 0, PT_PEN, TRUE),
                TRUE
            );
            pti_buf[1..1 + PTI_SIZE].copy_from_slice(&build_pen_pti(
                0,
                syn_x,
                syn_y,
                POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
            ));
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, pti_buf.as_ptr().add(1), 1),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, other_wnd, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                FALSE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, target_wnd, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            let pen_pid_redir = (msg.wparam & 0xFFFF) as u32;
            assert_eq!(
                input::GetPointerPenInfo(pen_pid_redir, pen_out.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!(
                usize::from_le_bytes(pen_out[1 + 24..1 + 32].try_into().unwrap()),
                target_wnd as usize
            );
            pti_buf[1..1 + PTI_SIZE]
                .copy_from_slice(&build_pen_pti(0, syn_x, syn_y, POINTER_FLAG_UP));
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, pti_buf.as_ptr().add(1), 1),
                TRUE
            );
            input::DestroySyntheticPointerDevice(pen_dev);
            drain_pointer_msgs(target_wnd);

            // 5. Synthetic PT_TOUCH device also follows PT_TOUCH redirection.
            let touch_dev = input::CreateSyntheticPointerDevice(PT_TOUCH, 2, POINTER_FEEDBACK_NONE);
            assert_ne!(touch_dev, 0);
            pti_buf[1..1 + PTI_SIZE].copy_from_slice(&build_touch_pti(
                0,
                syn_x,
                syn_y,
                POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
            ));
            assert_eq!(
                input::InjectSyntheticPointerInput(touch_dev, pti_buf.as_ptr().add(1), 1),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, target_wnd, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            pti_buf[1..1 + PTI_SIZE]
                .copy_from_slice(&build_touch_pti(0, syn_x, syn_y, POINTER_FLAG_UP));
            assert_eq!(
                input::InjectSyntheticPointerInput(touch_dev, pti_buf.as_ptr().add(1), 1),
                TRUE
            );
            input::DestroySyntheticPointerDevice(touch_dev);
            drain_pointer_msgs(target_wnd);

            // 6. Unregister restores normal hit-testing back to other_wnd.
            assert_eq!(unregister_pointer_input_target(target_wnd, PT_TOUCH), TRUE);
            assert_eq!(unregister_pointer_input_target(target_wnd, PT_PEN), TRUE);
            let hits_after = OTHER_NCHITTEST_COUNT.load(Ordering::SeqCst);
            touch_buf[1..1 + TOUCH_INFO_SIZE].copy_from_slice(&build_touch_info(
                0,
                260,
                60,
                POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
            ));
            assert_eq!(input::InjectTouchInput(1, touch_buf.as_ptr().add(1)), TRUE);
            assert!(OTHER_NCHITTEST_COUNT.load(Ordering::SeqCst) > hits_after);
            assert_eq!(
                message::PeekMessageW(&mut msg, other_wnd, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE),
                TRUE
            );
            touch_buf[1..1 + TOUCH_INFO_SIZE]
                .copy_from_slice(&build_touch_info(0, 260, 60, POINTER_FLAG_UP));
            assert_eq!(input::InjectTouchInput(1, touch_buf.as_ptr().add(1)), TRUE);
            drain_pointer_msgs(other_wnd);

            assert_eq!(window::DestroyWindow(target_wnd), TRUE);
            assert_eq!(window::DestroyWindow(other_wnd), TRUE);
            let _ = class::UnregisterClassW(cls_t.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_o.as_ptr(), null_mut());
        }
    }
}
