//! Apartment-aware COM waits and IMessageFilter registration. Adapted from
//! Wine 12.0-rc2 dlls/combase/combase.c and dlls/ole32/tests/compobj.c.
//! Copyright 2005 Juan Lang, 2005-2006 Robert Shearman (for CodeWeavers).
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::{current_apartment_id, interface::method, ApartmentId, CO_E_NOT_SUPPORTED};
use crate::com::{com_call_release, ComPtr};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::threads::WaitForMultipleObjectsEx;
use crate::types::*;
use crate::user32::message::{
    DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW, PostQuitMessage, TranslateMessage,
    PM_REMOVE, QS_ALLINPUT, QS_ALLPOSTMESSAGE, QS_PAINT, QS_SENDMESSAGE,
};
use crate::user32::{wm, MSG};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::time::Instant;

const RPC_E_CALL_CANCELED: HRESULT = 0x8001_0002u32 as i32;
const RPC_S_CALLPENDING: HRESULT = 0x8001_0115u32 as i32;
const RPC_E_NO_SYNC: HRESULT = 0x8001_0120u32 as i32;
const COWAIT_WAITALL: u32 = 1;
const COWAIT_ALERTABLE: u32 = 2;
const COWAIT_INPUTAVAILABLE: u32 = 4;
const WM_DDE_FIRST: u32 = 0x03e0;
const WM_DDE_LAST: u32 = 0x03e8;
const PENDINGMSG_CANCELCALL: i32 = 0;
const PENDINGTYPE_TOPLEVEL: u64 = 1;
const PENDINGTYPE_NESTED: u64 = 2;

thread_local! {
    // Store the apartment's owned reference as a raw pointer. Guest Release
    // is safe at final CoUninitialize, never in a host TLS destructor.
    static FILTER: Cell<Option<(ApartmentId, *mut c_void)>> = const { Cell::new(None) };
    static IN_DISPATCH: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn uninitialize(id: ApartmentId) {
    let old = FILTER.with(|slot| {
        if slot.get().is_some_and(|(owner, _)| owner == id) {
            slot.take()
        } else {
            None
        }
    });
    if let Some((_, ptr)) = old {
        unsafe {
            com_call_release(ptr);
        }
    }
}

pub unsafe extern "win64" fn CoRegisterMessageFilter(
    filter: *mut c_void,
    previous: *mut *mut c_void,
) -> HRESULT {
    let Some(id @ ApartmentId::Sta(_)) = current_apartment_id() else {
        return CO_E_NOT_SUPPORTED;
    };
    if !previous.is_null()
        && inaccessible(previous as usize, size_of::<*mut c_void>(), true).is_some()
    {
        return E_POINTER;
    }
    if !filter.is_null() {
        // Confirm all slots this implementation uses before taking ownership.
        for slot in [1, 2, 5] {
            if let Err(hr) = method(filter, slot) {
                return hr;
            }
        }
    }
    // A guest AddRef can re-enter COM, including uninitializing the STA.
    let retained = ComPtr::retain(filter);
    if current_apartment_id() != Some(id) {
        return CO_E_NOT_SUPPORTED;
    }
    let new = retained.map(|filter| (id, filter.into_raw()));
    let old = FILTER.with(|slot| slot.replace(new));
    if !previous.is_null() {
        // Transfer the apartment's old reference without a second AddRef.
        previous.write_unaligned(old.map_or(null_mut(), |(_, ptr)| ptr));
    } else if let Some((_, ptr)) = old {
        com_call_release(ptr);
    }
    S_OK
}

unsafe fn notify_filter(id: ApartmentId, elapsed_ms: u32, nested: bool) -> HRESULT {
    let filter = FILTER.with(|slot| slot.get());
    let Some((_, ptr)) = filter.filter(|(owner, _)| *owner == id) else {
        return S_OK;
    };
    // MessagePending can revoke or replace its own registration. Hold a
    // separate reference and no TLS borrow across that call.
    let Some(held) = ComPtr::retain(ptr) else {
        return E_POINTER;
    };
    let target = match method(held.as_ptr(), 5) {
        Ok(target) => target,
        Err(hr) => return hr,
    };
    let pending = if nested {
        PENDINGTYPE_NESTED
    } else {
        PENDINGTYPE_TOPLEVEL
    };
    let action = crate::call_guest8(
        target,
        held.as_ptr() as u64,
        0,
        elapsed_ms as u64,
        pending,
        0,
        0,
        0,
        0,
    ) as i32;
    if action == PENDINGMSG_CANCELCALL {
        RPC_E_CALL_CANCELED
    } else {
        S_OK
    }
}

// PeekMessage dispatches sent messages before scanning. In a default STA wait, only DDE and paint
// are removed here. Ordinary posted messages and hardware input remain in
// the caller's queue. Bound each batch so a busy window cannot starve a
// signaled wait object, and preserve WM_QUIT until the outer wait returns.
unsafe fn pump(quit: &mut Option<i32>, dispatch_windows: bool) -> bool {
    const PM_NOYIELD: u32 = 2;
    const REMOVE: u32 = PM_REMOVE | PM_NOYIELD;
    const PAINT: u32 = REMOVE | ((QS_PAINT | QS_SENDMESSAGE) << 16);
    let mut last_paint = None;
    for _ in 0..100 {
        let mut msg = MSG::default();
        if dispatch_windows {
            if PeekMessageW(&mut msg, null_mut(), 0, 0, REMOVE) == FALSE {
                return false;
            }
        } else if PeekMessageW(&mut msg, null_mut(), WM_DDE_FIRST, WM_DDE_LAST, REMOVE) == FALSE
            && PeekMessageW(&mut msg, null_mut(), 0, 0, PAINT) == FALSE
        {
            return false;
        }
        if msg.message == wm::QUIT {
            *quit = Some(msg.wparam as i32);
            continue;
        }
        // Invalidated windows keep generating WM_PAINT until validated.
        if msg.message == wm::PAINT {
            if last_paint == Some(msg.hwnd) {
                return false;
            }
            last_paint = Some(msg.hwnd);
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    true
}

unsafe fn finish_wait(result: u32, index: *mut u32) -> HRESULT {
    match result {
        WAIT_TIMEOUT => RPC_S_CALLPENDING,
        WAIT_FAILED => {
            let code = crate::teb::last_error();
            if code == 0 {
                E_FAIL
            } else {
                (0x8007_0000 | (code & 0xffff)) as i32
            }
        }
        _ => {
            // Includes WAIT_ABANDONED_0 + i and WAIT_IO_COMPLETION.
            index.write_unaligned(result);
            S_OK
        }
    }
}

// CWMO_DISPATCH_CALLS and CWMO_DISPATCH_WINDOW_MESSAGES correspond to
// bits 3 and 4 in COWAIT_FLAGS. The first has an effect only in an ASTA.
pub unsafe extern "win64" fn CoWaitForMultipleObjects(
    flags: u32,
    timeout: u32,
    count: u32,
    handles: *const HANDLE,
    index: *mut u32,
) -> HRESULT {
    if flags & !3 != 0 || count > 56 {
        return E_INVALIDARG;
    }
    CoWaitForMultipleHandles(flags << 3, timeout, count, handles, index)
}

pub unsafe extern "win64" fn CoWaitForMultipleHandles(
    flags: u32,
    timeout: u32,
    count: u32,
    handles: *const HANDLE,
    index: *mut u32,
) -> HRESULT {
    if index.is_null() {
        return E_INVALIDARG;
    }
    if inaccessible(index as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    index.write_unaligned(0);
    if handles.is_null() {
        return E_INVALIDARG;
    }
    if count == 0 {
        return RPC_E_NO_SYNC;
    }
    if count <= 64
        && inaccessible(
            handles as usize,
            count as usize * size_of::<HANDLE>(),
            false,
        )
        .is_some()
    {
        return E_POINTER;
    }
    let all = (flags & COWAIT_WAITALL != 0) as BOOL;
    let alertable = (flags & COWAIT_ALERTABLE != 0) as BOOL;
    let wait = |ms| WaitForMultipleObjectsEx(count, handles, all, ms, alertable);
    let Some(id @ ApartmentId::Sta(_)) = current_apartment_id() else {
        return finish_wait(wait(timeout), index);
    };
    let start = Instant::now();
    let mut quit = None;
    let dispatch_windows = flags & 0x10 != 0;
    let wake_mask = if dispatch_windows {
        QS_ALLINPUT | QS_ALLPOSTMESSAGE
    } else {
        QS_SENDMESSAGE | QS_ALLPOSTMESSAGE | QS_PAINT
    };
    // PeekMessage(PM_NOREMOVE) clears the USER queue's wake bits. Wine's
    // compobj tests still require a normal STA wait to dispatch previously
    // peeked DDE. Include the existing queue in the initial wait-any poll.
    // For wait-all, old input counts only when explicitly requested.
    let mut check_input = all == FALSE || flags & COWAIT_INPUTAVAILABLE != 0;
    // As in Wine, queued APCs have priority over STA message dispatch.
    if alertable != FALSE {
        let result = wait(0);
        if result != WAIT_TIMEOUT {
            return finish_wait(result, index);
        }
    }

    let hr = loop {
        let elapsed = start.elapsed().as_millis().min(u32::MAX as u128) as u32;
        let remaining = if timeout == INFINITE {
            INFINITE
        } else {
            timeout.saturating_sub(elapsed)
        };
        if current_apartment_id() != Some(id) {
            break finish_wait(wait(remaining), index);
        }
        if timeout != INFINITE && elapsed > timeout {
            break RPC_S_CALLPENDING;
        }
        // COWAIT's low three flag bits correspond to MWMO flags. Scan old
        // input once, then wait for a new arrival unless a full batch was
        // consumed. A queued WM_USER must not cause a busy loop.
        let mut mode = flags & (COWAIT_WAITALL | COWAIT_ALERTABLE);
        if check_input {
            mode |= COWAIT_INPUTAVAILABLE;
        }
        let result = MsgWaitForMultipleObjectsEx(count, handles, remaining, wake_mask, mode);
        if result != WAIT_OBJECT_0.wrapping_add(count) || result == WAIT_FAILED {
            break finish_wait(result, index);
        }
        let nested = IN_DISPATCH.with(|slot| slot.replace(true));
        let elapsed = start.elapsed().as_millis().min(u32::MAX as u128) as u32;
        let decision = notify_filter(id, elapsed, nested);
        if decision == S_OK {
            check_input = pump(&mut quit, dispatch_windows);
        }
        IN_DISPATCH.with(|slot| slot.set(nested));
        if decision != S_OK {
            break decision;
        }
    };
    if let Some(code) = quit {
        PostQuitMessage(code);
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::super::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use super::*;
    use crate::com::{com_add_ref, com_release, register_vtable_once, ComObj};
    use crate::kernel32::threads::{
        CloseHandle, CreateEventW, GetCurrentThread, QueueUserAPC, SetEvent,
    };
    use crate::user32::message::{current_queue, PM_NOREMOVE};
    use std::ptr::null;
    use std::sync::OnceLock;

    type Wait = unsafe extern "win64" fn(u32, u32, u32, *const HANDLE, *mut u32) -> HRESULT;
    type Register = unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT;

    fn bindings(dll: &str) -> (Wait, Register) {
        let wait = crate::lookup(dll, "CoWaitForMultipleHandles").unwrap();
        let register = crate::lookup(dll, "CoRegisterMessageFilter").unwrap();
        assert_eq!(wait, CoWaitForMultipleHandles as Wait as *const ());
        assert_eq!(register, CoRegisterMessageFilter as Register as *const ());
        unsafe {
            (
                std::mem::transmute::<*const (), Wait>(wait),
                std::mem::transmute::<*const (), Register>(register),
            )
        }
    }

    fn post(message: u32) {
        current_queue().post(MSG {
            message,
            ..MSG::default()
        });
    }

    unsafe fn take(message: u32) -> Option<MSG> {
        let mut msg = MSG::default();
        (PeekMessageW(&mut msg, null_mut(), message, message, PM_REMOVE) != FALSE).then_some(msg)
    }

    #[test]
    fn uninitialized_and_mta_wait_for_kernel_objects_without_pumping() {
        std::thread::spawn(|| unsafe {
            let (wait, register) = bindings("combase.dll");
            let first = CreateEventW(null_mut(), TRUE, FALSE, null());
            let second = CreateEventW(null_mut(), TRUE, TRUE, null());
            assert!(!first.is_null() && !second.is_null());
            let mut raw = [0xa5u8; 22];
            let handles = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            handles.write_unaligned(first);
            handles.add(1).write_unaligned(second);
            let out = raw.as_mut_ptr().add(17).cast::<u32>();
            let mut old = first;
            assert_eq!(register(null_mut(), &mut old), CO_E_NOT_SUPPORTED);
            assert_eq!(old, first);
            assert_eq!(wait(0, 0, 1, handles, null_mut()), E_INVALIDARG);
            assert_eq!(wait(0, 0, 0, null(), out), E_INVALIDARG);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(wait(0, 0, 0, handles, out), RPC_E_NO_SYNC);
            assert_eq!(wait(0, 0, 2, handles, out), S_OK);
            assert_eq!(out.read_unaligned(), 1);
            assert_eq!(wait(COWAIT_WAITALL, 0, 2, handles, out), RPC_S_CALLPENDING);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(SetEvent(first), TRUE);
            assert_eq!(wait(COWAIT_WAITALL, 0, 2, handles, out), S_OK);
            assert_eq!(out.read_unaligned(), 0);
            let invalid = null_mut();
            assert_eq!(wait(0, 0, 1, &invalid, out), 0x8007_0006u32 as i32);
            assert_eq!((raw[0], raw[21]), (0xa5, 0xa5));
            assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
            assert_eq!(register(null_mut(), &mut old), CO_E_NOT_SUPPORTED);
            assert_eq!(old, first);
            post(WM_DDE_FIRST);
            let idle = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert_eq!(wait(0, 1, 1, &idle, out), RPC_S_CALLPENDING);
            assert!(take(WM_DDE_FIRST).is_some());
            CoUninitialize();
            CloseHandle(idle);
            CloseHandle(first);
            CloseHandle(second);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn sta_handles_take_priority_then_sent_dde_and_quit_are_processed() {
        std::thread::spawn(|| unsafe {
            let (wait, _) = bindings("ole32.dll");
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let event = CreateEventW(null_mut(), FALSE, TRUE, null());
            assert!(!event.is_null());
            let mut index = u32::MAX;
            post(WM_DDE_FIRST);
            assert_eq!(wait(0, 100, 1, &event, &mut index), S_OK);
            assert_eq!(index, 0);
            assert!(take(WM_DDE_FIRST).is_some());

            post(wm::USER);
            post(WM_DDE_LAST);
            PostQuitMessage(42);
            let signal = event as usize;
            current_queue().call(move || {
                SetEvent(signal as HANDLE);
            });
            assert_eq!(wait(0, 200, 1, &event, &mut index), S_OK);
            let quit = take(wm::QUIT).unwrap();
            assert_eq!((quit.message, quit.wparam), (wm::QUIT, 42));
            assert!(take(WM_DDE_LAST).is_none());
            assert_eq!(take(wm::USER).unwrap().message, wm::USER);

            for flags in [0, COWAIT_INPUTAVAILABLE] {
                post(WM_DDE_FIRST);
                let mut m = MSG::default();
                assert_eq!(PeekMessageW(&mut m, null_mut(), 0, 0, PM_NOREMOVE), TRUE);
                assert_eq!(wait(flags, 3, 1, &event, &mut index), RPC_S_CALLPENDING);
                assert!(take(WM_DDE_FIRST).is_none());
            }
            CloseHandle(event);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    unsafe extern "win64" fn apc(data: usize) {
        (data as *mut u32).write_unaligned(123);
    }

    #[test]
    fn object_wait_checks_count_and_opt_in_sta_pump() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            let mut index = u32::MAX;
            assert_eq!(
                CoWaitForMultipleObjects(4, 0, 1, &event, &mut index),
                E_INVALIDARG
            );
            assert_eq!(
                CoWaitForMultipleObjects(0, 0, 57, &event, &mut index),
                E_INVALIDARG
            );
            assert_eq!(index, u32::MAX);
            post(wm::USER);
            assert_eq!(
                CoWaitForMultipleObjects(1, 3, 1, &event, &mut index),
                RPC_S_CALLPENDING
            );
            assert!(take(wm::USER).is_some());
            post(wm::USER);
            assert_eq!(
                CoWaitForMultipleObjects(2, 3, 1, &event, &mut index),
                RPC_S_CALLPENDING
            );
            assert!(take(wm::USER).is_none());
            CloseHandle(event);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn sta_alertable_wait_reports_completion_before_messages() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            let mut value = 0u32;
            let mut index = 0;
            let target = apc as *const () as usize;
            crate::register_native_va(target as u64, target);
            post(WM_DDE_FIRST);
            assert_ne!(
                QueueUserAPC(
                    Some(apc),
                    GetCurrentThread(),
                    (&mut value as *mut u32) as usize
                ),
                0
            );
            assert_eq!(
                CoWaitForMultipleHandles(COWAIT_ALERTABLE, 100, 1, &event, &mut index),
                S_OK
            );
            assert_eq!((index, value), (WAIT_IO_COMPLETION, 123));
            assert!(take(WM_DDE_FIRST).is_some());
            CloseHandle(event);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[derive(Default)]
    struct Filter {
        calls: Cell<u32>,
        context: Cell<u32>,
        revoke_result: Cell<HRESULT>,
    }

    unsafe extern "win64" fn pending(
        this: *mut ComObj<Filter>,
        _task: usize,
        _elapsed: u32,
        context: u32,
    ) -> u32 {
        let filter = ComObj::inner(this);
        filter.calls.set(filter.calls.get() + 1);
        filter.context.set(context);
        filter
            .revoke_result
            .set(CoRegisterMessageFilter(null_mut(), null_mut()));
        PENDINGMSG_CANCELCALL as u32
    }

    #[test]
    fn sta_filter_owns_transfers_and_releases_reentrant_registrations() {
        std::thread::spawn(|| unsafe {
            let (wait, register) = bindings("combase.dll");
            static SLOT: OnceLock<[usize; 6]> = OnceLock::new();
            let table = register_vtable_once(&SLOT, || {
                [
                    0,
                    com_add_ref::<Filter> as *const () as usize,
                    com_release::<Filter> as *const () as usize,
                    0,
                    0,
                    pending as *const () as usize,
                ]
            });
            let obj = ComObj::new(table, Filter::default());
            let p = obj.cast::<c_void>();
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut bytes = [0xa5u8; 10];
            let old = bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(register(p, old), S_OK);
            assert!(old.read_unaligned().is_null());
            assert_eq!(ComObj::ref_count(obj), 2);
            assert_eq!(register(null_mut(), old), S_OK);
            assert_eq!(old.read_unaligned(), p);
            assert_eq!(com_call_release(old.read_unaligned()), 1);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));

            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            let mut index = u32::MAX;
            assert_eq!(register(p, null_mut()), S_OK);
            post(WM_DDE_FIRST);
            assert_eq!(wait(0, 100, 1, &event, &mut index), RPC_E_CALL_CANCELED);
            assert_eq!(index, 0);
            assert!(take(WM_DDE_FIRST).is_some());
            assert_eq!(ComObj::inner(obj).calls.get(), 1);
            assert_eq!(
                ComObj::inner(obj).context.get(),
                PENDINGTYPE_TOPLEVEL as u32
            );
            assert_eq!(ComObj::inner(obj).revoke_result.get(), S_OK);
            assert_eq!(ComObj::ref_count(obj), 1);
            assert_eq!(register(p, null_mut()), S_OK);
            assert_eq!(
                CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_FALSE
            );
            CoUninitialize();
            assert_eq!(ComObj::ref_count(obj), 2);
            CoUninitialize();
            assert_eq!(ComObj::ref_count(obj), 1);
            assert_eq!(com_release(obj), 0);
            CloseHandle(event);
        })
        .join()
        .unwrap();
    }
}
