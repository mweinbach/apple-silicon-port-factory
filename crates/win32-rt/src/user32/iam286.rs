//! Private ordinal-only USER32 IAM (Input/Activation Management) and SWM
//! (Shell Window Management) wrappers (`user32::iam286`), replacing verified
//! Wine 12 `-noname` stub slots by forwarding to `win32u::iam284`:
//! - `#2509` `AcquireIAMKey(key_out: *mut u64) -> BOOL`:
//!   forwards directly to `win32u!NtUserAcquireIAMKey`.
//! - `#2510` `EnableIAMAccess(key: u64, enable: BOOL) -> BOOL`:
//!   takes the 64-bit IAM key **by value** in `rcx`, spills it onto the stack,
//!   and forwards `&key` to `win32u!NtUserEnableIAMAccess(&key, enable)`.
//! - `#2564` `RegisterWindowArrangementCallout(hwnd: HWND, register: BOOL) -> BOOL`:
//!   forwards directly to `win32u!NtUserRegisterWindowArrangementCallout`.
//! - `#2567` `EnableShellWindowManagementBehavior(mask: u32, flags: u32) -> BOOL`:
//!   forwards directly to `win32u!NtUserEnableShellWindowManagementBehavior`.
//!
//! # Primary factual ABI & non-reuse evidence (static retail PE/PDB analysis)
//! Verified across historical and current Microsoft retail x64 `user32.dll`
//! images and matching public `user32.pdb` symbol streams, plus `win32kfull`
//! PE/PDBs, cross-checked against `db/wine12_exports.tsv` and Wine 12
//! `dlls/user32/user32.spec`:
//! - `10.0.10240.18394` (`th1.191023-1720`, PDB `C8B24324E0A0473D81F3C7C9ABA2064D`):
//!   - `#2509` (`0x33610`): `NtUserAcquireIAMKey` / `ZwUserAcquireIAMKey` (syscall `0x1341`, `-noname`).
//!   - `#2510` (`0x33940`): `NtUserEnableIAMAccess` / `ZwUserEnableIAMAccess` (syscall `0x1374`, `-noname`).
//!     In TH1/RS1 (`10.0.14393.1480` `win32kfull.sys` `0x3d7e0`), `NtUserEnableIAMAccess` took
//!     `ULONG64 key` directly by value in `rcx` (`mov rdi, rcx; cmp rdi, [rax+0x110]`).
//!   - `#2564` (`0x2f330`): `RegisterWindowArrangementCallout` (`NtUserCallHwndParam(hwnd, register, 0x64)`, `-noname`).
//!   - `#2567` (`0x2f370`): `EnableShellWindowManagementBehavior` (`NtUserCallTwoParam(mask, flags, 0x8b)`, `-noname`).
//! - `10.0.26100.712` (PDB `20E5AE406791F46E08CB670A76AD4B7B`) and
//!   `10.0.28000.1516` (PDB `A5B0C75DF61B7F59C22DF9AE5F2D1C85`):
//!   - `#2509` (`0x73260` / `0x74500`): `NtUserAcquireIAMKey` -> `jmp [__imp_NtUserAcquireIAMKey]` (`-noname`).
//!   - `#2510` (`0x5a610` / `0x57d60`): `EnableIAMAccess` (`-noname`, anonymous `2510 stub @` in Wine):
//!     `mov [rsp+8], rcx; sub rsp, 0x28; lea rcx, [rsp+0x30]; call [__imp_NtUserEnableIAMAccess]; add rsp, 0x28; ret`.
//!     Preserves the by-value `BOOL EnableIAMAccess(ULONG64 key, BOOL enable)` caller ABI
//!     after `win32u!NtUserEnableIAMAccess` switched to `(const ULONG64 *key, BOOL enable)`
//!     (verified in `win32kfull` `19041`, `22000`, `26100`).
//!   - `#2564` (`0x6d440` / `0x6e8b0`): `RegisterWindowArrangementCallout` -> `jmp [__imp_NtUserRegisterWindowArrangementCallout]` (`-noname`).
//!   - `#2567` (`0x6b520` / `0x6c5b0`): `EnableShellWindowManagementBehavior` -> `jmp [__imp_NtUserEnableShellWindowManagementBehavior]` (`-noname`).
//! - Zero ordinal reuse across `10.0.10240.18394`, `10.0.26100.712`, and `10.0.28000.1516`.
//!
//! # Audited non-target candidates left unimplemented
//! - `#2566` (`SetWindowArrangement`) and `#2804` (`EnableWindowShellWindowManagementBehavior`):
//!   their underlying `win32u` syscalls (`NtUserSetWindowArrangement`,
//!   `NtUserEnableWindowShellWindowManagementBehavior`) are not part of `win32u::iam284`
//!   and remain unimplemented.
//! - No other unresolved IAM wrappers exist in `db/wine12_exports.tsv`.
//!
//! All entry points are declared `pub(crate)` so `win32-rt/build.rs` keeps them
//! out of USER32's PE export name table; parent wires them strictly by ordinal
//! (`#2509`, `#2510`, `#2564`, `#2567`) in `user32::EXTRA_EXPORTS` and `user32::ORDINALS`.

use crate::misc::win32u;
use crate::types::{BOOL, HWND};

/// Ordinal `#2509` (`AcquireIAMKey`, `-noname`):
/// forwards to `win32u!NtUserAcquireIAMKey(key_out)`.
pub(crate) unsafe extern "win64" fn acquire_iam_key(key_out: *mut u64) -> BOOL {
    win32u::NtUserAcquireIAMKey(key_out)
}

/// Ordinal `#2510` (`EnableIAMAccess`, `-noname`):
/// spills by-value `key` to stack storage and calls
/// `win32u!NtUserEnableIAMAccess(&key, enable)`.
pub(crate) unsafe extern "win64" fn enable_iam_access(key: u64, enable: BOOL) -> BOOL {
    let key_val = key;
    win32u::NtUserEnableIAMAccess(&key_val, enable)
}

/// Ordinal `#2564` (`RegisterWindowArrangementCallout`, `-noname`):
/// forwards to `win32u!NtUserRegisterWindowArrangementCallout(hwnd, register)`.
pub(crate) unsafe extern "win64" fn register_window_arrangement_callout(
    hwnd: HWND,
    register: BOOL,
) -> BOOL {
    win32u::NtUserRegisterWindowArrangementCallout(hwnd, register)
}

/// Ordinal `#2567` (`EnableShellWindowManagementBehavior`, `-noname`):
/// forwards to `win32u!NtUserEnableShellWindowManagementBehavior(mask, flags)`.
pub(crate) unsafe extern "win64" fn enable_shell_window_management_behavior(
    mask: u32,
    flags: u32,
) -> BOOL {
    win32u::NtUserEnableShellWindowManagementBehavior(mask, flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::teb;
    use crate::types::{err, FALSE, LPCWSTR, TRUE};
    use crate::user32::{
        class, cursor, e, misc as u32_misc, set_error, window, ws, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    const ERROR_ALREADY_REGISTERED: u32 = 1242;
    const ERROR_INVALID_STATE: u32 = 5023;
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
    fn user32_iam_ordinals_forward_full_shell_lifecycle_and_grouping() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("iam286_u32_cls");
            let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(-4); // PerMonitorV2

            let shell = create_win(&cls, ws::POPUP, null_mut());
            let target = create_win(&cls, ws::POPUP, null_mut());
            let callout_pm2 = create_win(&cls, 0, window::HWND_MESSAGE as HWND);
            let callout_alt = create_win(&cls, 0, window::HWND_MESSAGE as HWND);
            assert!(!shell.is_null() && !target.is_null());
            assert!(!callout_pm2.is_null() && !callout_alt.is_null());

            u32_misc::SetThreadDpiAwarenessContext(-1); // Unaware
            let callout_unaware = create_win(&cls, 0, window::HWND_MESSAGE as HWND);
            assert!(!callout_unaware.is_null());
            u32_misc::SetThreadDpiAwarenessContext(-4);

            // 1. Pre-shell: all 4 USER32 IAM/SWM wrappers fail closed with ERROR_ACCESS_DENIED.
            let mut key = 0x1122_3344_5566_7788u64;
            set_error(0);
            assert_eq!(acquire_iam_key(&mut key), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(key, 0x1122_3344_5566_7788);

            set_error(0);
            assert_eq!(enable_iam_access(key, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            set_error(0);
            assert_eq!(register_window_arrangement_callout(callout_pm2, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            set_error(0);
            assert_eq!(enable_shell_window_management_behavior(0x80, 0x80), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 2. Register genuine top-level unowned shell window -> mints IAM key.
            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);

            // #2509 output probing rejects NULL, misaligned, and PAGE_READONLY without consuming key.
            let mut raw = [0u64; 2];
            for off in 1..=3usize {
                set_error(0x6100_0000 + off as u32);
                assert_eq!(
                    acquire_iam_key(raw.as_mut_ptr().cast::<u8>().add(off).cast::<u64>()),
                    FALSE
                );
                assert_eq!(teb::last_error(), 0x6100_0000 + off as u32);
            }
            set_error(0x6100_0010);
            assert_eq!(acquire_iam_key(null_mut()), FALSE);
            assert_eq!(teb::last_error(), 0x6100_0010);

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
            set_error(0x6100_0020);
            assert_eq!(acquire_iam_key(pages.add(PAGE_STRIDE).cast::<u64>()), FALSE);
            assert_eq!(teb::last_error(), 0x6100_0020);

            // Valid 4-byte-aligned acquisition succeeds once; second call is denied.
            let aligned_out = pages.add(PAGE_STRIDE - 8).cast::<u64>();
            set_error(0x1357_2468);
            assert_eq!(acquire_iam_key(aligned_out), TRUE);
            assert_eq!(teb::last_error(), 0x1357_2468);
            let iam_key = aligned_out.read_unaligned();
            assert_ne!(iam_key, 0);

            let mut key2 = 0u64;
            set_error(0);
            assert_eq!(acquire_iam_key(&mut key2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 3. #2510 EnableIAMAccess takes u64 by value and spills to win32u!NtUserEnableIAMAccess.
            set_error(0);
            assert_eq!(enable_iam_access(iam_key ^ 1, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Disabling when not yet in gIAMThreadList returns FALSE preserving LastError.
            set_error(0x4242_1010);
            assert_eq!(enable_iam_access(iam_key, FALSE), FALSE);
            assert_eq!(teb::last_error(), 0x4242_1010);

            // Enabling with exact by-value key grants IAM thread access preserving LastError.
            set_error(0x5353_2020);
            assert_eq!(enable_iam_access(iam_key, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x5353_2020);

            // Worker thread can grant/revoke via #2510 by value, but still fails IsIAMThread on #2564.
            let cls_clone = cls.clone();
            let worker_res = std::thread::spawn(move || {
                let prev = u32_misc::SetThreadDpiAwarenessContext(-4);
                let w = create_win(&cls_clone, 0, window::HWND_MESSAGE as HWND);
                assert!(!w.is_null());
                assert_eq!(enable_iam_access(iam_key, TRUE), TRUE);
                set_error(0);
                let ok = register_window_arrangement_callout(w, TRUE);
                let err_code = teb::last_error();
                assert_eq!(enable_iam_access(iam_key, FALSE), TRUE);
                assert_eq!(window::DestroyWindow(w), TRUE);
                u32_misc::SetThreadDpiAwarenessContext(prev);
                (ok, err_code)
            })
            .join()
            .unwrap();
            assert_eq!(worker_res, (FALSE, err::ERROR_ACCESS_DENIED));

            // 4. #2567 requires a registered callout window first (ERROR_INVALID_STATE).
            set_error(0);
            assert_eq!(enable_shell_window_management_behavior(0x80, 0x80), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // 5. #2564 RegisterWindowArrangementCallout validation and positive registration.
            set_error(0);
            assert_eq!(register_window_arrangement_callout(null_mut(), TRUE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            set_error(0);
            assert_eq!(register_window_arrangement_callout(shell, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(register_window_arrangement_callout(callout_unaware, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Idempotent unregister when none registered succeeds preserving LastError.
            set_error(0x3131_4242);
            assert_eq!(register_window_arrangement_callout(callout_pm2, FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x3131_4242);

            set_error(0x2121_5353);
            assert_eq!(register_window_arrangement_callout(callout_pm2, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2121_5353);

            // Duplicate registration -> ERROR_ALREADY_REGISTERED (1242).
            set_error(0);
            assert_eq!(register_window_arrangement_callout(callout_alt, TRUE), FALSE);
            assert_eq!(teb::last_error(), ERROR_ALREADY_REGISTERED);

            // Unregistering with wrong HWND -> ERROR_ACCESS_DENIED.
            set_error(0);
            assert_eq!(register_window_arrangement_callout(callout_alt, FALSE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 6. #2567 EnableShellWindowManagementBehavior validation and positive SWMB_WINDOW_GROUPING.
            set_error(0);
            assert_eq!(enable_shell_window_management_behavior(0x200, 0x200), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(enable_shell_window_management_behavior(0x80, 0x80), TRUE);

            // Positive downstream verification: SWMB_WINDOW_GROUPING enables real window groups.
            let mut gid = 0u32;
            assert_eq!(win32u::NtUserCreateWindowGroup(&mut gid), TRUE);
            assert_ne!(gid, 0);
            assert_eq!(win32u::NtUserSetWindowGroup(gid, target, 0, 1), TRUE);
            let mut queried = 0u32;
            assert_eq!(win32u::NtUserGetWindowGroupId(target, &mut queried), TRUE);
            assert_eq!(queried, gid);
            assert_eq!(win32u::NtUserDeleteWindowGroup(gid), TRUE);
            assert_eq!(win32u::NtUserGetWindowGroupId(target, &mut queried), TRUE);
            assert_eq!(queried, 0);

            // Disabling SWMB_WINDOW_GROUPING via #2567 tears down window grouping.
            assert_eq!(enable_shell_window_management_behavior(0x80, 0), TRUE);
            let mut gid2 = 0u32;
            set_error(0);
            assert_eq!(win32u::NtUserCreateWindowGroup(&mut gid2), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // Unregistering callout via #2564 succeeds and allows re-registering callout_alt.
            assert_eq!(register_window_arrangement_callout(callout_pm2, FALSE), TRUE);
            assert_eq!(register_window_arrangement_callout(callout_alt, TRUE), TRUE);
            assert_eq!(enable_shell_window_management_behavior(0x80, 0x80), TRUE);
            assert_eq!(enable_shell_window_management_behavior(0x80, 0), TRUE);

            // 7. Destroying shell window revokes IAM access cleanly.
            assert_eq!(window::DestroyWindow(shell), TRUE);
            set_error(0);
            assert_eq!(enable_shell_window_management_behavior(0x80, 0x80), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            set_error(0);
            assert_eq!(enable_iam_access(iam_key, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(window::DestroyWindow(target), TRUE);
            assert_eq!(window::DestroyWindow(callout_pm2), TRUE);
            assert_eq!(window::DestroyWindow(callout_alt), TRUE);
            assert_eq!(window::DestroyWindow(callout_unaware), TRUE);
            assert_eq!(VirtualFree(pages.cast::<c_void>(), 0, MEM_RELEASE), TRUE);
            u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }
}
