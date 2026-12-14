//! Verified guest-local Win64 `win32u.dll` queue-attach wait syscall
//! (`win32u::wait152`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtUserSetWaitForQueueAttach(wait: i32) -> BOOL`:
//!   strictly validates `wait` (`0` or `1` only; any other value returns
//!   `FALSE` without modifying `LastError` or thread state), ensures the
//!   calling thread has a Win32 GUI queue (`message::current_queue()`), sets or
//!   clears the thread's `wait_for_queue_attach` bit (`tagTHREADINFO+0x550`
//!   bit 10 / `0x400`) without altering its pending-attach latch (`+0x550`
//!   bit 9 / `0x200`) or `LastError`, and returns `TRUE`.
//!
//! Both latch bits live on the queue itself. Only MsgWait watches them,
//! so a pending attach cannot spin GetMessage or a synchronous send.
//!
//! # Primary factual ABI & behavior evidence (static read-only PE inspection)
//! Verified against retail Windows 11 x64 `win32u.dll` (`7l7jm0tw`, ImageBase
//! `0x180000000`), `win32kfull.sys` (`qnt2bcs5` ImageBase `0x1c0000000`,
//! `43bds43r` ImageBase `0x140000000`, `zp91opoo` ImageBase `0x140000000`),
//! Windows 10 `win32kfull.sys` (`yz0rg4hr`), `win32kbase.sys` (`pexk4xyk`,
//! `s4f3gs9n`), `user32.dll` (`ke1f8san`), and `db/wine12_exports.tsv`:
//! - `win32u!NtUserSetWaitForQueueAttach` (`7l7jm0tw` RVA `0xc130`, syscall
//!   `0x1576`) -> `win32kfull!NtUserSetWaitForQueueAttach` (`qnt2bcs5` RVA
//!   `0x2a6b60..0x2a6b96`, helper `0x25c37c..0x25c3c4`; identical in `43bds43r`
//!   `0x2a0530` -> `0x21be9c` and `zp91opoo` `0x2bc0e0` -> `0x2524b0`):
//!   - Signature: `(BOOL fWait /* %ecx, 32-bit */) -> BOOL`.
//!   - Acquires crit via `win32kbase!EnterCrit(0, 0)`.
//!   - Helper validates strict `{0, 1}` boolean:
//!     `xorl %eax,%eax; movslq %ecx,%rbx; testl %ecx,%ecx; setne %al; cmpl %ebx,%eax; jne return_0`.
//!     Any value other than `0` or `1` returns `0` without calling
//!     `UserSetLastError`.
//!   - Resolves `gptiCurrent` (`PsGetCurrentThreadWin32Thread` via `0x5b920`)
//!     and updates bit 10 (`0x400`) of `*(gptiCurrent + 0x550)` while leaving
//!     all other bits (including bit 9) untouched, then returns `1`.
//! - `win32kfull!NtUserAttachThreadInput` (`qnt2bcs5` `0xdd570..0xdda74`):
//!   - Duplicate attach (`0xdd885..0xdd896`) and partial detach
//!     (`0xdd9c7..0xdd9cb`) skip the wake path.
//!   - New link (`0xdd89b..0xdd935`) and final unlink (`0xdd990..0xdd9a5` ->
//!     `0xdd8f5`) set bit 9 (`0x200`) on `0x550(%rsi)` and `0x550(%rdi)`, then
//!     test bit 10 (`btq $0xa`) on `ptiTo` (`0xdd908` -> `0xdda37`) and
//!     `ptiFrom` (`0xdd91d` -> `0xdda56`), calling
//!     `ntoskrnl!KeSetEvent(pti->pEventQueueServer /* +0x300 */, 1, FALSE)`.
//! - `win32kfull!NtUserMsgWaitForMultipleObjectsEx` (`qnt2bcs5` `0x6e590`):
//!   - Accepts `dwFlags` bits `0..=4` (`testl $0xffffffe0, %r12d` at `0x6e5fd`).
//!   - If `(dwFlags & 0x8) != 0` (`0x6e954`), calls helper `0x25c37c(1)`
//!     (`0x6eac5..0x6eacf`) to persistently enable bit 10.
//!   - Queue readiness helper (`0x6eae0`, checks `0x6eb3f..0x6eb63`): if
//!     `(bit10 || (dwFlags & 0x8)) && bit9`, jumps to `0x6ef1f` calling
//!     `KeSetEvent(pti->pEventQueueServer, 2, FALSE)` regardless of
//!     `MWMO_INPUTAVAILABLE` (`0x6eb22` / `0x6ece0`) or `wake_mask`.
//! - `win32kfull!NtUserThreadMessageQueueAttached` (`qnt2bcs5` `0x1becc0`,
//!   helper `0x1bed00`, `user32!IsThreadMessageQueueAttached` `ke1f8san`
//!   `0x58290` tail-jumps directly to it): clears bit 9 on the calling thread
//!   (`0x1bed2c: btrq $0x9, 0x550(%rdi)`) before inspecting `tid`.
//!
//! # Audited companion syscalls intentionally omitted
//! - `NtUserWaitForMsgAndEvent`: Win11 `win32u.dll` (`7l7jm0tw` RVA `0x1010`)
//!   aliases `NtUserYieldTask` fail-fast (`RaiseFailFastException(0,0,0);
//!   return 0`); Win10 `win32kfull.sys` (`yz0rg4hr` RVA `0x21e310..0x21e32d`)
//!   reads 0 args (`EnterCrit(0,1); LeaveCrit(); return 0`); absent from Win11
//!   `win32kfull.sys`/`win32kbase.sys` and all retail DLL callsites. Retired.
//! - `NtUserDirectedYield`: Win11 `win32u.dll` (`7l7jm0tw` RVA `0x1010`)
//!   aliases the same `RaiseFailFastException(0,0,0); return 0` stub; absent
//!   from `0yn_yhlg/win32u.dll`, all `win32kfull.sys`/`win32kbase.sys`, and
//!   all retail user-mode DLLs (legacy 16-bit scheduler relic). Retired.
//! - `NtUserCheckProcessSession`: Win11 `win32kbase.sys` (`pexk4xyk` RVA
//!   `0x11590..0x115ef`) and Win10 `win32kbase.sys` (`s4f3gs9n` RVA
//!   `0x77420..0x7752c`), imported by `user32.dll` `#1579` `CheckProcessSession`
//!   (`ke1f8san` `0x73340`), immediately gates on `UserUnsafeIsCurrentProcessDwm`
//!   (`0x125a8` -> `0x12620`, `PsGetCurrentProcess() == gpepDwm`) and fails with
//!   `FALSE` + `ERROR_ACCESS_DENIED (5)` for every non-DWM process. Omitted as
//!   DWM-only / failure-only in normal guest processes.

use crate::types::{BOOL, FALSE, TRUE};
use crate::user32::message;
use std::sync::atomic::Ordering;

/// Enables or disables waking `MsgWaitForMultipleObjectsEx` on input-queue
/// attach/detach transitions for the calling thread.
///
/// Matches Windows 11 `win32kfull!NtUserSetWaitForQueueAttach` (`0x1c02a6b60`,
/// helper `0x1c025c37c`):
/// - Accepts strictly `0` (`FALSE`) or `1` (`TRUE`). Any other value returns
///   `FALSE` without changing `LastError` or thread state.
/// - Initializes the calling thread's GUI queue (`message::current_queue()`),
///   updates bit 10 (`wait_enabled`) while preserving bit 9 (`pending`) and
///   `LastError`, and returns `TRUE`.
pub unsafe extern "win64" fn NtUserSetWaitForQueueAttach(wait: i32) -> BOOL {
    if wait != FALSE && wait != TRUE {
        return FALSE;
    }
    let q = message::current_queue();
    q.wait_for_attach.store(wait != FALSE, Ordering::Release);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{CloseHandle, CreateEventW};
    use crate::teb;
    use crate::types::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use crate::user32::input::{AttachThreadInput, IsThreadMessageQueueAttached};
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;
    use std::time::Duration;

    const MWMO_WAITFORQUEUEATTACH: u32 = 0x0000_0008;

    #[test]
    fn set_wait_for_queue_attach_strict_boolean_validation_and_last_error() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let worker = std::thread::spawn(|| unsafe {
            let tid = teb::thread_id();
            assert_eq!(message::IsGUIThread(FALSE), FALSE);

            // Non-0/1 values fail without modifying LastError or creating state.
            for bad in [2, -1, 0x100, i32::MAX, i32::MIN] {
                teb::set_last_error(0x1357_2468);
                assert_eq!(NtUserSetWaitForQueueAttach(bad), FALSE);
                assert_eq!(teb::last_error(), 0x1357_2468);
            }
            assert!(message::queue_of(tid).is_none());

            // 1 enables wait_for_queue_attach, initializes GUI queue, preserves LastError.
            teb::set_last_error(0x2468_1357);
            assert_eq!(NtUserSetWaitForQueueAttach(TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2468_1357);
            assert_eq!(message::IsGUIThread(FALSE), TRUE);

            // Invalid value after enabling does not clear bit 10 or clobber LastError.
            teb::set_last_error(0xCAFE_0152);
            assert_eq!(NtUserSetWaitForQueueAttach(2), FALSE);
            assert_eq!(teb::last_error(), 0xCAFE_0152);
            assert!(message::current_queue().wait_for_attach.load(Ordering::Acquire));

            // 0 clears bit 10, preserves LastError.
            teb::set_last_error(0xBEEF_0152);
            assert_eq!(NtUserSetWaitForQueueAttach(FALSE), TRUE);
            assert_eq!(teb::last_error(), 0xBEEF_0152);
            assert!(!message::current_queue().wait_for_attach.load(Ordering::Acquire));
        });
        worker.join().unwrap();
    }

    #[test]
    fn wait_for_queue_attach_wakes_on_attach_and_final_detach_and_clears_on_query() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (peer_tid_tx, peer_tid_rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel::<u32>();
        let (ack_tx, ack_rx) = mpsc::channel();

        let peer = std::thread::spawn(move || unsafe {
            let ptid = message::current_queue().tid;
            peer_tid_tx.send(ptid).unwrap();
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    1 => {
                        // Attach peer -> main after brief delay while main waits.
                        std::thread::sleep(Duration::from_millis(20));
                        let main_tid = cmd_rx.recv().unwrap();
                        assert_eq!(AttachThreadInput(ptid, main_tid, TRUE), TRUE);
                        ack_tx.send(()).unwrap();
                    }
                    2 => {
                        // Final detach peer -> main after brief delay while main waits.
                        std::thread::sleep(Duration::from_millis(20));
                        let main_tid = cmd_rx.recv().unwrap();
                        assert_eq!(AttachThreadInput(ptid, main_tid, FALSE), TRUE);
                        ack_tx.send(()).unwrap();
                    }
                    _ => break,
                }
            }
        });

        let main_handle = std::thread::spawn(move || unsafe {
            let main_tid = message::current_queue().tid;
            let peer_tid = peer_tid_rx.recv().unwrap();
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());

            // 1. Default (bit 10 = 0): AttachThreadInput does NOT wake wait,
            //    but DOES latch bit 9.
            assert_eq!(NtUserSetWaitForQueueAttach(FALSE), TRUE);
            assert_eq!(IsThreadMessageQueueAttached(0), FALSE);
            assert_eq!(AttachThreadInput(peer_tid, main_tid, TRUE), TRUE);
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 20, 0, 0),
                WAIT_TIMEOUT
            );

            // Invalid arg does not enable bit 10.
            assert_eq!(NtUserSetWaitForQueueAttach(-1), FALSE);
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 0, 0, 0),
                WAIT_TIMEOUT
            );

            // Enabling bit 10 reveals latched bit 9 immediately.
            assert_eq!(NtUserSetWaitForQueueAttach(TRUE), TRUE);
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 0, 0, 0),
                WAIT_OBJECT_0
            );

            // Disabling bit 10 suppresses waking without clearing bit 9.
            assert_eq!(NtUserSetWaitForQueueAttach(FALSE), TRUE);
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 0, 0, 0),
                WAIT_TIMEOUT
            );
            assert_eq!(NtUserSetWaitForQueueAttach(TRUE), TRUE);
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 0, 0, 0),
                WAIT_OBJECT_0
            );

            // IsThreadMessageQueueAttached acknowledges & clears bit 9.
            assert_eq!(IsThreadMessageQueueAttached(0), TRUE);
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 0, 0, 0),
                WAIT_TIMEOUT
            );

            // 2. Duplicate attach (1 -> 2) and partial detach (2 -> 1) do NOT wake.
            assert_eq!(AttachThreadInput(peer_tid, main_tid, TRUE), TRUE);
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 20, 0, 0),
                WAIT_TIMEOUT
            );
            assert_eq!(AttachThreadInput(peer_tid, main_tid, FALSE), TRUE);
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 20, 0, 0),
                WAIT_TIMEOUT
            );

            // 3. Final detach (1 -> 0) from peer wakes blocking MsgWait with WAIT_OBJECT_0 + 1.
            cmd_tx.send(2).unwrap();
            cmd_tx.send(main_tid).unwrap();
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(1, &ev, 2_000, 0, 0),
                WAIT_OBJECT_0 + 1
            );
            ack_rx.recv().unwrap();
            assert_eq!(IsThreadMessageQueueAttached(0), FALSE);
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 0, 0, 0),
                WAIT_TIMEOUT
            );

            // 4. New attach (0 -> 1) from peer wakes blocking MsgWait with WAIT_OBJECT_0 + 1.
            cmd_tx.send(1).unwrap();
            cmd_tx.send(main_tid).unwrap();
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(1, &ev, 2_000, 0, 0),
                WAIT_OBJECT_0 + 1
            );
            ack_rx.recv().unwrap();
            assert_eq!(IsThreadMessageQueueAttached(peer_tid), TRUE);
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 0, 0, 0),
                WAIT_TIMEOUT
            );
            assert_eq!(AttachThreadInput(peer_tid, main_tid, FALSE), TRUE);
            assert_eq!(IsThreadMessageQueueAttached(0), FALSE);

            // 5. MWMO_WAITFORQUEUEATTACH (0x8) persistently sets bit 10 and wakes.
            assert_eq!(NtUserSetWaitForQueueAttach(FALSE), TRUE);
            cmd_tx.send(1).unwrap();
            cmd_tx.send(main_tid).unwrap();
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 2_000, 0, MWMO_WAITFORQUEUEATTACH),
                WAIT_OBJECT_0
            );
            ack_rx.recv().unwrap();
            assert_eq!(IsThreadMessageQueueAttached(0), TRUE);
            assert_eq!(AttachThreadInput(peer_tid, main_tid, FALSE), TRUE);
            // Bit 10 remained enabled persistently from 0x8 flag.
            assert_eq!(
                message::MsgWaitForMultipleObjectsEx(0, null(), 0, 0, 0),
                WAIT_OBJECT_0
            );
            assert_eq!(IsThreadMessageQueueAttached(0), FALSE);

            cmd_tx.send(0).unwrap();
            assert_eq!(CloseHandle(ev), TRUE);
            (main_tid, peer_tid)
        });

        let (main_tid, peer_tid) = main_handle.join().unwrap();
        peer.join().unwrap();

        // Both threads retired via detach_queue -> no leaked state entries.
        assert!(message::queue_of(main_tid).is_none());
        assert!(message::queue_of(peer_tid).is_none());
    }
}
