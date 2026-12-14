//! Verified guest-local Win64 CoreMessaging queue IOCP initialization syscall
//! (`win32u::min68`) and its companion private `user32.dll` ordinal.
//!
//! # Implemented export (1 `win32u.dll` syscall + 1 `user32.dll` ordinal)
//! - `win32u!NtUserInitThreadCoreMessagingIocp2(hwnd: HWND, slot_out: *mut u32) -> HANDLE`
//!   and companion `-noname` `user32!#2669` (`InitThreadCoreMessagingIocp2`):
//!   validates `hwnd` (`ValidateHwnd` semantics), requires non-null writable
//!   4-byte `slot_out`, verifies `hwnd` is owned by the calling thread, tracks
//!   up to 2 live CoreMessaging window slots (`0` and `1`) per thread queue
//!   (rejecting duplicate registration with `ERROR_INVALID_PARAMETER` and full
//!   slots with `ERROR_ALREADY_INITIALIZED`, automatically reclaiming slots
//!   when windows are destroyed), initializes/attaches the calling thread's
//!   `message::Queue::dispatcher_port` via existing guest `coremessaging`
//!   producers, writes the assigned slot index (`0` or `1`) via checked
//!   unaligned guest I/O, returns a handle to that queue's `IoCompletionPort`,
//!   and preserves `LastError` on success.
//!
//! # Primary factual ABI & behavior evidence (read-only static PE inspection)
//! - Windows 11 `10.0.26100.863` x64 `win32kfull.sys` (ImageBase `0x1c0000000`):
//!   - Export `#1780` `NtUserInitThreadCoreMessagingIocp2` (`0x1c0210650..0x1c0210758`,
//!     internal helper `0x1c0210760..0x1c02108a3`, SEH scope
//!     `0x2106f0..0x210716 -> 0x210716`):
//!     - `%rcx = HWND`, `%rdx = ULONG *slot_out`, returns `HANDLE` in `%rax`.
//!     - Calls `win32kbase.sys!EnterCrit(0, 0)` and `ValidateHwnd(hwnd)`
//!       (`0x1c021067b`); `NULL` returns `0` (`ERROR_INVALID_WINDOW_HANDLE`).
//!     - Tests `slot_out == NULL` (`0x1c02106a3`); if null, sets
//!       `ERROR_INVALID_PARAMETER` (`0x57`) and returns `0`.
//!     - Helper `0x1c0210760`: checks `pwnd->head.pti == gptiCurrent()`
//!       (`0x1c021078d`, else `ERROR_ACCESS_DENIED` = `5`); scans 2-slot array
//!       `pti + 0x628[0..2]` (`0x1c02107a6..0x1c0210881`, duplicate `pwnd` ->
//!       `ERROR_INVALID_PARAMETER`, both occupied -> `ERROR_ALREADY_INITIALIZED`
//!       = `0x4DF` / `1247`); allocates reserve object if needed, locks `pwnd`
//!       into slot, sets `0x40` at `pwnd + 0x17c`, writes `slot` (`0` or `1`),
//!       and returns `pti->hCoreMessagingIocp` (`pti + 0x608`) without touching
//!       `LastError`.
//!     - Writes 4-byte `slot` to `slot_out` under SEH (`0x1c02106f0..0x1c0210714`);
//!       on fault (`0x1c0210716`), sets `ERROR_INVALID_PARAMETER` (`0x57`),
//!       unlocks `pti + 0x628[slot]`, and returns `0`.
//!   - `xxxDestroyWindow` (`0x1c005c4fa..0x1c005c514`) clears `pti + 0x628` /
//!     `pti + 0x630` on window destruction; `NtUserInitThreadCoreMessagingIocp`
//!     (`0x1c02a1a60`) wraps the same helper rejecting `slot != 0`;
//!     `NtUserDrainThreadCoreMessagingCompletions2` (`0x1c0072bc0`) verifies
//!     `pwnd` against the 2-slot array.
//! - Windows 11 `10.0.26100` x64 `user32.dll` (ImageBase `0x180000000`) &
//!   `win32u.dll` (`reference-7l7jm0tw/win32u.dll`):
//!   - `user32!#2669` (`0x180073c50`): pure tail-jump (`jmpq *0x1800a8bb8`) to
//!     `win32u!NtUserInitThreadCoreMessagingIocp2` (`0x18000a530`, syscall `0x1496`).
//! - Wine 12 `db/wine12_exports.tsv`:
//!   - `win32u.dll` `NtUserInitThreadCoreMessagingIocp2` (`syscall`, line 5537)
//!   - `user32.dll` `#2669` (`stub`, `InitThreadCoreMessagingIocp2`, `-noname`, line 5019).
//!
//! # Documented limits & intentionally preserved unresolved thunks
//! - `NtUserInitThreadCoreMessagingIocp2` / `user32!#2669`: guest-local current-thread
//!   `IoCompletionPort` (`message::Queue::dispatcher_port`) + 2-slot window registry
//!   interoperating with `coremessaging` `DispatcherQueue` and `queue_port` syscalls;
//!   no kernel reserve object or cross-process system broker.
//! - Intentionally preserved as unresolved Wine 12 thunks (`wine_unavailable::raise`):
//!   - `win32u!NtMinQPeekForInput` (`win32u.dll` `0x180007d30`, syscall `0x1356`)
//!   - `win32u!NtMinQSuspendInputProcessing` (`0x180007d50`, syscall `0x1357`)
//!   - `win32u!NtMinQUpdateWakeMask` (`0x180007d70`, syscall `0x1358`)
//!   - `win32u!NtMinInteropCoreMessagingWithInput` (`0x180007d10`, syscall `0x1355`)
//!   All four are absent from Windows 11 `10.0.26100.863` `win32kfull.sys` and
//!   `win32kbase.sys` (exports, strings, and `win32kbase.sys` `.rdata` syscall-filter
//!   table at `0x273e30..`) as well as Windows 10 `17763` `win32kbase.sys`, have no
//!   callers in the reference user-mode DLLs, and appear only as raw syscall stubs
//!   in `win32u.dll` and arity-0 `@ stub -syscall` placeholders in Wine 12
//!   (`win32u.spec:715-718`, `win32syscalls.h:717-720`). Their Win64 signatures,
//!   struct layouts, and return types cannot be verified without guessing.

use crate::handles;
use crate::kernel32::file::IoCompletionPort;
use crate::kernel32::process;
use crate::misc::coremessaging::{dispatcher_completion, CompletionAction};
use crate::teb;
use crate::types::{err, HANDLE, HWND};
use crate::user32::{e, guest, message, set_error, window};
use std::ptr::null_mut;
use std::sync::Arc;

const ERROR_ALREADY_INITIALIZED: u32 = 1247;

pub unsafe extern "win64" fn NtUserInitThreadCoreMessagingIocp2(
    hwnd: HWND,
    slot_out: *mut u32,
) -> HANDLE {
    attach_window(hwnd, slot_out, 2)
}

pub(super) unsafe fn attach_window(hwnd: HWND, slot_out: *mut u32, capacity: usize) -> HANDLE {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        if !process::job_allows_session_handle(h) {
            set_error(err::ERROR_ACCESS_DENIED);
            return null_mut();
        }
        if slot_out.is_null() {
            set_error(err::ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        set_error(err::ERROR_ACCESS_DENIED);
        return null_mut();
    }

    let Some(win) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return null_mut();
    };
    if win.data().destroying {
        set_error(e::INVALID_WINDOW_HANDLE);
        return null_mut();
    }

    if slot_out.is_null() {
        set_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }

    let tid = teb::thread_id();
    if win.tid != tid {
        set_error(err::ERROR_ACCESS_DENIED);
        return null_mut();
    }

    let queue = message::current_queue();
    {
        let mut slots = queue
            .dispatcher_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if slots
            .iter()
            .filter_map(|w| w.upgrade())
            .any(|w| Arc::ptr_eq(&w, &win))
        {
            set_error(err::ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        let Some(idx) = slots[..capacity]
            .iter()
            .position(|w| w.upgrade().is_none_or(|w| w.data().destroying))
        else {
            set_error(ERROR_ALREADY_INITIALIZED);
            return null_mut();
        };
        if !guest::valid(slot_out as usize, 4, true) {
            set_error(err::ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        slot_out.write_unaligned(idx as u32);
        slots[idx] = Arc::downgrade(&win);
    }
    let port = queue
        .dispatcher_port
        .get_or_init(|| Arc::new(IoCompletionPort::named(None)));
    dispatcher_completion(CompletionAction::Attach);
    handles::insert(port.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot, register_vtable_once, Guid, IID_IUnknown};
    use crate::kernel32::file::{
        GetQueuedCompletionStatus, PostQueuedCompletionStatus, OVERLAPPED,
    };
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY,
    };
    use crate::misc::coremessaging::CreateDispatcherQueueForCurrentThread;
    use crate::misc::win32u::{NtUserDrainThreadCoreMessagingCompletions2, NtUserGetQueueIocp};
    use crate::types::{E_NOINTERFACE, E_POINTER, FALSE, HRESULT, LPCWSTR, S_OK, TRUE};
    use crate::user32::{class, cursor, ws, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ffi::c_void;
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::OnceLock;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_popup(class_name: &str) -> HWND {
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
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP,
            0,
            0,
            32,
            32,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    #[repr(C)]
    struct MockHandler {
        _vtbl: *const usize,
        refs: AtomicU32,
        invoked: Arc<AtomicBool>,
        ran_tid: Arc<AtomicU32>,
    }

    unsafe extern "win64" fn mock_qi(
        this: *mut MockHandler,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        std::ptr::write_unaligned(ppv, null_mut());
        if riid.is_null() {
            return E_POINTER;
        }
        if std::ptr::read_unaligned(riid) == IID_IUnknown {
            mock_add_ref(this);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_add_ref(this: *mut MockHandler) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn mock_release(this: *mut MockHandler) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn mock_invoke(this: *mut MockHandler) -> HRESULT {
        (*this).ran_tid.store(teb::thread_id(), Ordering::Release);
        (*this).invoked.store(true, Ordering::Release);
        S_OK
    }

    fn mock_handler_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_qi as *const () as usize,
                mock_add_ref as *const () as usize,
                mock_release as *const () as usize,
                mock_invoke as *const () as usize,
            ]
        })
    }

    #[test]
    fn init_thread_core_messaging_iocp2_error_precedence_and_validation() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let mut slot = 0xCAFE_BABEu32;

            // 1. Null / bogus HWND fails ValidateHwnd before inspecting slot_out.
            set_error(0);
            assert!(NtUserInitThreadCoreMessagingIocp2(null_mut(), null_mut()).is_null());
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            set_error(0);
            assert!(NtUserInitThreadCoreMessagingIocp2(null_mut(), &mut slot).is_null());
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(slot, 0xCAFE_BABE);

            set_error(0);
            assert!(
                NtUserInitThreadCoreMessagingIocp2(0x0009_8760usize as HWND, &mut slot).is_null()
            );
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(slot, 0xCAFE_BABE);

            // 2. DESKTOP_HWND: NULL slot_out -> ERROR_INVALID_PARAMETER, non-NULL -> ERROR_ACCESS_DENIED.
            set_error(0);
            assert!(
                NtUserInitThreadCoreMessagingIocp2(window::DESKTOP_HWND as HWND, null_mut())
                    .is_null()
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert!(
                NtUserInitThreadCoreMessagingIocp2(window::DESKTOP_HWND as HWND, &mut slot)
                    .is_null()
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(slot, 0xCAFE_BABE);

            // 3. Owned window with NULL or read-only slot_out -> ERROR_INVALID_PARAMETER, no slot leak.
            let hwnd = make_popup("min68_err_cls");
            assert!(!hwnd.is_null());

            set_error(0);
            assert!(NtUserInitThreadCoreMessagingIocp2(hwnd, null_mut()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let ro_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
            assert!(!ro_page.is_null());
            set_error(0);
            assert!(NtUserInitThreadCoreMessagingIocp2(hwnd, ro_page.cast::<u32>()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);

            // 4. Foreign-thread window: NULL slot_out -> ERROR_INVALID_PARAMETER,
            //    valid slot_out -> ERROR_ACCESS_DENIED without touching slot_out.
            let hwnd_raw = hwnd as usize;
            let (null_err, foreign_err, foreign_slot) = std::thread::spawn(move || {
                set_error(0);
                assert!(NtUserInitThreadCoreMessagingIocp2(hwnd_raw as HWND, null_mut()).is_null());
                let e1 = teb::last_error();

                let mut s = 0x1122_3344u32;
                set_error(0);
                assert!(NtUserInitThreadCoreMessagingIocp2(hwnd_raw as HWND, &mut s).is_null());
                let e2 = teb::last_error();
                (e1, e2, s)
            })
            .join()
            .unwrap();
            assert_eq!(null_err, err::ERROR_INVALID_PARAMETER);
            assert_eq!(foreign_err, err::ERROR_ACCESS_DENIED);
            assert_eq!(foreign_slot, 0x1122_3344);

            // 5. Mid-destruction window is rejected by ValidateHwnd.
            {
                let w = window::get(hwnd as usize).expect("live window");
                w.data().destroying = true;
            }
            set_error(0);
            assert!(NtUserInitThreadCoreMessagingIocp2(hwnd, &mut slot).is_null());
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            {
                let w = window::get(hwnd as usize).expect("restore destroying");
                w.data().destroying = false;
            }

            // 6. Because the earlier read-only write failed cleanly, slot 0 is still free.
            set_error(0x4321);
            let h = NtUserInitThreadCoreMessagingIocp2(hwnd, &mut slot);
            assert!(!h.is_null());
            assert_eq!(slot, 0);
            assert_eq!(teb::last_error(), 0x4321);
            assert!(handles::close(h));

            // 7. Destroyed window fails ValidateHwnd.
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            set_error(0);
            assert!(NtUserInitThreadCoreMessagingIocp2(hwnd, &mut slot).is_null());
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn init_thread_core_messaging_iocp2_two_slot_lifecycle_and_queue_interop() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let my_tid = teb::thread_id();
            assert!(NtUserGetQueueIocp().is_null());

            let w0 = make_popup("min68_slot_cls");
            let w1 = make_popup("min68_slot_cls");
            let w2 = make_popup("min68_slot_cls");
            assert!(!w0.is_null() && !w1.is_null() && !w2.is_null());

            // Create a current-thread DispatcherQueue and enqueue a task before attaching IOCP.
            let mut dq: *mut c_void = null_mut();
            assert_eq!(CreateDispatcherQueueForCurrentThread(&mut dq), S_OK);
            assert!(!dq.is_null());

            let ran = Arc::new(AtomicBool::new(false));
            let ran_tid = Arc::new(AtomicU32::new(0));
            let handler = Box::into_raw(Box::new(MockHandler {
                _vtbl: mock_handler_vtbl(),
                refs: AtomicU32::new(1),
                invoked: Arc::clone(&ran),
                ran_tid: Arc::clone(&ran_tid),
            })) as *mut c_void;
            let mut queued = 0u8;
            assert_eq!(
                com_call_slot(dq, 7, handler as u64, &mut queued as *mut u8 as u64, 0),
                S_OK
            );
            com_call_release(handler);
            assert_eq!(queued, 1);

            // Slot 0 allocation attaches the thread IOCP, preserves LastError, and wakes pending task.
            let mut slot0 = 99u32;
            set_error(0x1357);
            let h0 = NtUserInitThreadCoreMessagingIocp2(w0, &mut slot0);
            assert!(!h0.is_null());
            assert_eq!(slot0, 0);
            assert_eq!(teb::last_error(), 0x1357);

            let qport = NtUserGetQueueIocp();
            assert!(!qport.is_null());
            let io0 = handles::get_as::<IoCompletionPort>(h0).unwrap();
            let ioq = handles::get_as::<IoCompletionPort>(qport).unwrap();
            assert!(Arc::ptr_eq(&io0, &ioq));
            assert_eq!(io0.depth(), 1);

            // Duplicate registration on w0 fails with ERROR_INVALID_PARAMETER.
            let mut dup_slot = 77u32;
            set_error(0);
            assert!(NtUserInitThreadCoreMessagingIocp2(w0, &mut dup_slot).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(dup_slot, 77);

            // Slot 1 allocation on w1 shares the exact same IoCompletionPort and preserves LastError.
            let mut slot1 = 99u32;
            set_error(0x2468);
            let h1 = NtUserInitThreadCoreMessagingIocp2(w1, &mut slot1);
            assert!(!h1.is_null());
            assert_eq!(slot1, 1);
            assert_eq!(teb::last_error(), 0x2468);
            let io1 = handles::get_as::<IoCompletionPort>(h1).unwrap();
            assert!(Arc::ptr_eq(&io0, &io1));

            // Third live window while slots 0 and 1 are occupied -> ERROR_ALREADY_INITIALIZED.
            let mut full_slot = 55u32;
            set_error(0);
            assert!(NtUserInitThreadCoreMessagingIocp2(w2, &mut full_slot).is_null());
            assert_eq!(teb::last_error(), ERROR_ALREADY_INITIALIZED);
            assert_eq!(full_slot, 55);

            // Drain runs the enqueued DispatcherQueue callback on this thread and clears the wake packet.
            assert_eq!(NtUserDrainThreadCoreMessagingCompletions2(w0), 1);
            assert!(ran.load(Ordering::Acquire));
            assert_eq!(ran_tid.load(Ordering::Acquire), my_tid);
            assert_eq!(io0.depth(), 0);

            // Direct IOCP packet posted to h0 is received via h1.
            assert_eq!(
                PostQueuedCompletionStatus(h0, 0x2A, 0xBEEF, null_mut()),
                TRUE
            );
            assert_eq!(io1.depth(), 1);
            let mut bytes = 0u32;
            let mut key = 0usize;
            let mut ov = 1usize as *mut OVERLAPPED;
            assert_eq!(
                GetQueuedCompletionStatus(h1, &mut bytes, &mut key, &mut ov, 0),
                TRUE
            );
            assert_eq!(bytes, 0x2A);
            assert_eq!(key, 0xBEEF);
            assert!(ov.is_null());
            assert_eq!(io0.depth(), 0);

            // Destroying w0 reclaims slot 0 so w2 takes slot 0 while w1 remains in slot 1.
            assert_eq!(window::DestroyWindow(w0), TRUE);
            let mut slot2 = 99u32;
            set_error(0x9999);
            let h2 = NtUserInitThreadCoreMessagingIocp2(w2, &mut slot2);
            assert!(!h2.is_null());
            assert_eq!(slot2, 0);
            assert_eq!(teb::last_error(), 0x9999);
            let io2 = handles::get_as::<IoCompletionPort>(h2).unwrap();
            assert!(Arc::ptr_eq(&io0, &io2));

            // w1 is still registered in slot 1 -> duplicate rejected.
            set_error(0);
            assert!(NtUserInitThreadCoreMessagingIocp2(w1, &mut dup_slot).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Uninitialized handles and cleanup.
            assert_eq!(window::DestroyWindow(w1), TRUE);
            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w0), FALSE);
            com_call_release(dq);
            assert!(handles::close(h0));
            assert!(handles::close(h1));
            assert!(handles::close(h2));
            assert!(handles::close(qport));
        })
        .join()
        .unwrap();
    }
}
