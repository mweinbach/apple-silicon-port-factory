//! Verified guest-local Win64 `win32u.dll` process clipboard-access query
//! syscall (`win32u::proc68`).
//!
//! # Implemented export (1)
//! - `win32u!NtUserCheckProcessForClipboardAccess(pid: u32, allowed: *mut BOOL) -> BOOL`:
//!   validates `pid` against the current guest GUI process in the active session,
//!   evaluates whether the process currently holds foreground access (live
//!   non-destroying foreground window in the guest process) or an attached
//!   debugger (`PEB.BeingDebugged` / `IsDebuggerPresent`), and writes the 4-byte
//!   `BOOL` result to `allowed` with checked unaligned guest I/O.
//!
//! # Primary factual ABI & behavior evidence (read-only static PE inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `win32kfull.sys` and
//! `win32kbase.sys` (ImageBase `0x1c0000000`) plus Windows 10 `17763`
//! `win32kbase.sys` (`xcrun llvm-objdump -p/-d`) and `db/wine12_exports.tsv`:
//! - `win32kfull.sys!NtUserCheckProcessForClipboardAccess` (`#1546`, RVA
//!   `0x236d50`, `0x1c0236d50..0x1c0236f19`):
//!   - Signature: `(DWORD dwProcessId /* %ecx, sign-extended via movslq */, BOOL *pfAllowed /* %rdx */) -> BOOL`.
//!   - Enters shared crit (`EnterSharedCrit`), performs no DWM or broker
//!     privilege check, and resolves `dwProcessId` via helper `0x1c00bab88`
//!     (`PsLookupProcessByProcessId` + `PsGetProcessSessionId == current session`)
//!     followed by `PsGetProcessWin32Process`. On lookup/session/Win32-process
//!     failure, sets `LastError = ERROR_INVALID_PARAMETER (0x57)` and returns
//!     `FALSE` before touching `pfAllowed`.
//!   - Walks the target `PROCESSINFO` thread list (`+0x140`, next `+0x2c0`),
//!     calling `0x1c007a720(pti, 1)`:
//!     1. `0x1c00794d4(ppi)`: allows access when `PsGetProcessDebugPort != NULL`
//!        (for non-AppContainer processes or with dev license).
//!     2. Checks `gpqForeground` (`session_state+0x4788`): returns `0` when
//!        null; allows access when `pti->pq == gpqForeground` or helper
//!        `0x1c021fc90` matches `gpqForeground`'s active/focus window owner
//!        (`+0x68` / `+0x60`) to the target process.
//!   - If no thread matched, falls back to a 500 ms (`0x1f4`) grace window
//!     against `ppi+0x42c` (recorded on foreground loss at `0x1c00f6301`).
//!   - Writes 4-byte `BOOL` (`movl %r14d, (%r15)`) under SEH scope
//!     `0x1c0236df1..0x1c0236e07` with filter `0x1c0335207` (returns
//!     `EXCEPTION_EXECUTE_HANDLER` without calling `UserSetLastError`, jumping
//!     to `0x1c0236e07` which clears return value to `FALSE`), so both success
//!     and bad-pointer failure preserve `LastError`.
//!
//! # Documented limits
//! - Partial: single-process guest runtime only; non-current PIDs have no
//!   in-process Win32 `PROCESSINFO` and fail with `ERROR_INVALID_PARAMETER`.
//! - The 500 ms post-foreground-loss grace timestamp (`ppi+0x42c`) is not
//!   tracked in `user32::input`; eligibility reflects live foreground window
//!   ownership and debugger attachment (`PEB.BeingDebugged`). Zero external
//!   network, host policy, or hardware mutations.
//!
use crate::kernel32::process;
use crate::teb;
use crate::types::{err, BOOL, FALSE, TRUE};
use crate::user32::{guest, input, window};

#[inline]
unsafe fn current_process_has_clipboard_access() -> bool {
    if teb::field::<u8>(teb::peb(), teb::peb_off::BEING_DEBUGGED) != 0
        || process::IsDebuggerPresent() != FALSE
    {
        return true;
    }
    let fg = input::GetForegroundWindow();
    !fg.is_null() && window::get(fg as usize).is_some_and(|w| !w.data().destroying)
}

/// Queries whether the Win32 GUI process identified by `pid` currently has
/// clipboard access eligibility, writing the 4-byte `BOOL` outcome to
/// `allowed`.
///
/// Follows Windows 11 `10.0.26100.863` `win32kfull.sys`
/// `NtUserCheckProcessForClipboardAccess` (`0x1c0236d50..0x1c0236f19`):
/// - Rejects unknown/non-GUI/cross-session `pid` with `FALSE` and
///   `ERROR_INVALID_PARAMETER` (`87`) before touching `allowed`.
/// - Returns `FALSE` while preserving `LastError` if `allowed` is not a
///   writable 4-byte guest address (SEH filter `0x1c0335207` -> `0x1c0236e07`).
/// - Returns `TRUE` while preserving `LastError` after writing `TRUE`/`FALSE`
///   to `allowed`.
pub unsafe extern "win64" fn NtUserCheckProcessForClipboardAccess(
    pid: u32,
    allowed: *mut BOOL,
) -> BOOL {
    if pid == 0 || pid != process::GetCurrentProcessId() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let permitted = current_process_has_clipboard_access();

    if !guest::valid(allowed as usize, std::mem::size_of::<BOOL>(), true) {
        return FALSE;
    }

    allowed.write_unaligned(if permitted { TRUE } else { FALSE });
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::types::{HWND, LPCWSTR};
    use crate::user32::{class, cursor, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::null_mut;

    const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn clear_foreground() {
        let fg = input::GetForegroundWindow();
        if !fg.is_null() {
            input::native_deactivated(fg as usize);
        }
        assert!(input::GetForegroundWindow().is_null());
    }

    unsafe fn create_top_window(cls_name: &str, style: u32) -> (Vec<u16>, HWND) {
        let cls = wide_z(cls_name);
        let title = wide_z("proc68_test");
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
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            style,
            16,
            16,
            160,
            100,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        (cls, hwnd)
    }

    #[test]
    fn clipboard_access_validates_pid_and_output_pointer() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            clear_foreground();
            let pid = process::GetCurrentProcessId();

            // Invalid PIDs set ERROR_INVALID_PARAMETER and leave output untouched.
            for bad_pid in [0u32, pid.wrapping_add(1), 0x7FFF_FFFF, u32::MAX] {
                let mut out: BOOL = 0x5A5A_1234;
                teb::set_last_error(0x1111);
                assert_eq!(NtUserCheckProcessForClipboardAccess(bad_pid, &mut out), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(out, 0x5A5A_1234);

                // PID validation precedes output pointer probing.
                teb::set_last_error(0x2222);
                assert_eq!(NtUserCheckProcessForClipboardAccess(bad_pid, null_mut()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // Valid PID with null/low/read-only/straddling pointer fails while
            // preserving LastError (SEH filter 0x1c0335207 -> 0x1c0236e07).
            teb::set_last_error(0xCAFE_0001);
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, null_mut()), FALSE);
            assert_eq!(teb::last_error(), 0xCAFE_0001);

            teb::set_last_error(0xCAFE_0002);
            assert_eq!(
                NtUserCheckProcessForClipboardAccess(pid, 0x1000usize as *mut BOOL),
                FALSE
            );
            assert_eq!(teb::last_error(), 0xCAFE_0002);

            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let pages = VirtualAlloc(null_mut(), 2 * page, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(pages.cast::<u8>().add(page).cast(), page, PAGE_READONLY, &mut old_prot),
                TRUE
            );

            teb::set_last_error(0xCAFE_0003);
            assert_eq!(
                NtUserCheckProcessForClipboardAccess(
                    pid,
                    pages.cast::<u8>().add(page).cast::<BOOL>()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), 0xCAFE_0003);

            // Straddling RW -> RO boundary (2 writable + 2 read-only bytes).
            teb::set_last_error(0xCAFE_0004);
            assert_eq!(
                NtUserCheckProcessForClipboardAccess(
                    pid,
                    pages.cast::<u8>().add(page - 2).cast::<BOOL>()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), 0xCAFE_0004);

            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn clipboard_access_tracks_foreground_debugger_and_unaligned_output() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            clear_foreground();
            let pid = process::GetCurrentProcessId();
            let peb = teb::peb();
            let saved_debugged: u8 = teb::field(peb, teb::peb_off::BEING_DEBUGGED);
            teb::set_field(peb, teb::peb_off::BEING_DEBUGGED, 0u8);

            // 1. No foreground window and no debugger -> TRUE with *allowed = FALSE.
            let mut out: BOOL = TRUE;
            teb::set_last_error(0x1357_2468);
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, &mut out), TRUE);
            assert_eq!(out, FALSE);
            assert_eq!(teb::last_error(), 0x1357_2468);

            // 2. Hidden window does not grant foreground clipboard access.
            let (cls, hwnd) = create_top_window("Proc68ClipAccessCls", WS_OVERLAPPEDWINDOW);
            assert!(!hwnd.is_null());
            assert!(input::GetForegroundWindow().is_null());
            out = TRUE;
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, &mut out), TRUE);
            assert_eq!(out, FALSE);

            // 3. Showing & activating top-level window grants access.
            window::ShowWindow(hwnd, window::SW_SHOW);
            assert_eq!(input::GetForegroundWindow(), hwnd);
            out = FALSE;
            teb::set_last_error(0x2468_1357);
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, &mut out), TRUE);
            assert_eq!(out, TRUE);
            assert_eq!(teb::last_error(), 0x2468_1357);

            // 4. Unaligned guest output pointer writes exact 4-byte BOOL.
            let mut raw = [0xA5u8; 8];
            let unaligned = raw.as_mut_ptr().add(1).cast::<BOOL>();
            teb::set_last_error(0x55AA_33CC);
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, unaligned), TRUE);
            assert_eq!(teb::last_error(), 0x55AA_33CC);
            assert_eq!(raw[0], 0xA5);
            assert_eq!(i32::from_le_bytes([raw[1], raw[2], raw[3], raw[4]]), TRUE);
            assert_eq!(raw[5], 0xA5);

            // 5. Cross-thread query observes the process foreground state.
            let worker = std::thread::spawn(move || {
                let mut w_out: BOOL = FALSE;
                teb::set_last_error(0x9876_5432);
                let ok = NtUserCheckProcessForClipboardAccess(pid, &mut w_out);
                (ok, w_out, teb::last_error())
            })
            .join()
            .unwrap();
            assert_eq!(worker, (TRUE, TRUE, 0x9876_5432));

            // 6. Hiding window revokes foreground access.
            window::ShowWindow(hwnd, window::SW_HIDE);
            assert!(input::GetForegroundWindow().is_null());
            out = TRUE;
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, &mut out), TRUE);
            assert_eq!(out, FALSE);

            // 7. Re-activating then native deactivation revokes access.
            window::ShowWindow(hwnd, window::SW_SHOW);
            assert_eq!(input::GetForegroundWindow(), hwnd);
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, &mut out), TRUE);
            assert_eq!(out, TRUE);
            input::native_deactivated(hwnd as usize);
            assert!(input::GetForegroundWindow().is_null());
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, &mut out), TRUE);
            assert_eq!(out, FALSE);

            // 8. SetForegroundWindow grants access; DestroyWindow revokes it.
            assert_eq!(input::SetForegroundWindow(hwnd), TRUE);
            assert_eq!(input::GetForegroundWindow(), hwnd);
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, &mut out), TRUE);
            assert_eq!(out, TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert!(input::GetForegroundWindow().is_null());
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, &mut out), TRUE);
            assert_eq!(out, FALSE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);

            // 9. Attached debugger (PEB.BeingDebugged) allows clipboard access
            //    even without a foreground window (win32kfull 0x1c00794d4).
            teb::set_field(peb, teb::peb_off::BEING_DEBUGGED, 1u8);
            out = FALSE;
            teb::set_last_error(0x7777_8888);
            assert_eq!(NtUserCheckProcessForClipboardAccess(pid, &mut out), TRUE);
            assert_eq!(out, TRUE);
            assert_eq!(teb::last_error(), 0x7777_8888);

            teb::set_field(peb, teb::peb_off::BEING_DEBUGGED, saved_debugged);
        }
    }
}
