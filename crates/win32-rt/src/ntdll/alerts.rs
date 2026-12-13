//! Managed guest thread alerts and user APCs. ABI, coalescing and
//! argument order from Wine 12.0-rc2 dlls/ntdll/unix/{thread,sync}.c,
//! tests/sync.c and server/thread.c. Copyright 1996-1998 Marcus Meissner,
//! 1997, 1999 Alexandre Julliard, 1999-2000 Juergen Schmied, 2003 Eric
//! Pouech and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    checked_wait_timeout,
    registry::{read, writable},
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_CID, STATUS_INVALID_HANDLE,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_OBJECT_TYPE_MISMATCH,
    STATUS_SEMAPHORE_LIMIT_EXCEEDED, STATUS_SUCCESS, STATUS_TIMEOUT, STATUS_USER_APC,
};
use crate::{
    handles::{self, Event, KObject, WaitResult},
    kernel32::{memory, threads},
    teb,
    thread::{self, ThreadObj},
    types::{HANDLE, NTSTATUS},
};
use std::{
    collections::HashMap,
    ffi::c_void,
    sync::{atomic::Ordering, Arc},
};

const STATUS_ALERTED: NTSTATUS = 0x101;
const STATUS_THREAD_IS_TERMINATING: NTSTATUS = 0xc000004bu32 as i32;
const STATUS_MUTANT_NOT_OWNED: NTSTATUS = 0xc0000046u32 as i32;

pub(super) fn interruption() -> NTSTATUS {
    if thread::take_alert_delivery() {
        STATUS_ALERTED
    } else {
        STATUS_USER_APC
    }
}

fn current_or_live(handle: HANDLE) -> Result<Arc<ThreadObj>, NTSTATUS> {
    let thread = threads::thread_obj(handle).ok_or_else(|| {
        if handles::get(handle).is_some() || handle == handles::CURRENT_PROCESS {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        }
    })?;
    if thread.exit_code().is_some() {
        return Err(STATUS_THREAD_IS_TERMINATING);
    }
    let tid = thread.tid.load(Ordering::Acquire) as u32;
    if !thread::current_thread_object().is_some_and(|obj| Arc::ptr_eq(&obj, &thread))
        && !thread::find_by_tid(tid).is_some_and(|obj| Arc::ptr_eq(&obj, &thread))
    {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(thread)
}

fn alert_event(id: usize) -> Result<Arc<Event>, NTSTATUS> {
    let id = u32::try_from(id).map_err(|_| STATUS_INVALID_CID)?;
    if id == 0 {
        return Err(STATUS_INVALID_CID);
    }
    let obj = if id == teb::thread_id() {
        thread::ensure_current_thread_object()
    } else {
        thread::find_by_tid(id).ok_or(STATUS_INVALID_CID)?
    };
    if obj.exit_code().is_some() {
        return Err(STATUS_INVALID_CID);
    }
    Ok(obj
        .tid_alert
        .get_or_init(|| Arc::new(Event::new(false, false, None)))
        .clone())
}

pub unsafe extern "win64" fn NtAlertThreadByThreadId(id: HANDLE) -> NTSTATUS {
    let event = match alert_event(id as usize) {
        Ok(v) => v,
        Err(e) => return e,
    };
    event.set();
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtAlertMultipleThreadByThreadId(
    ids: *const HANDLE,
    count: u32,
    reserved: *const c_void,
    reserved2: *const c_void,
) -> NTSTATUS {
    if !reserved.is_null() || !reserved2.is_null() {
        return STATUS_NOT_SUPPORTED;
    }
    if count == 0 {
        return STATUS_SUCCESS;
    }
    if !memory::guest_io_accessible(ids as usize, count as usize * 8, false) {
        return STATUS_ACCESS_VIOLATION;
    }
    // Resolve the complete input before delivering the first alert. One
    // invalid ID must not leave earlier threads signaled.
    let mut events = HashMap::new();
    for i in 0..count as usize {
        let id = match read(ids.wrapping_add(i).cast()).map(usize::from_le_bytes) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if let std::collections::hash_map::Entry::Vacant(slot) = events.entry(id) {
            let event = match alert_event(id) {
                Ok(v) => v,
                Err(e) => return e,
            };
            slot.insert(event);
        }
    }
    for event in events.values() {
        event.set();
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtWaitForAlertByThreadId(
    _address: *const c_void,
    timeout: *const i64,
) -> NTSTATUS {
    // The address is informational. It may be a non-dereferenceable tag.
    let delay = match checked_wait_timeout(timeout) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let event = match alert_event(teb::thread_id() as usize) {
        Ok(v) => v,
        Err(e) => return e,
    };
    match handles::wait_for_duration(&[event], false, delay, false) {
        WaitResult::Object(_) => STATUS_ALERTED,
        WaitResult::Timeout => STATUS_TIMEOUT,
        _ => STATUS_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn NtAlertThread(handle: HANDLE) -> NTSTATUS {
    let obj = match current_or_live(handle) {
        Ok(v) => v,
        Err(e) => return e,
    };
    thread::queue_native_apc(&obj, None, [0; 3]);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtAlertResumeThread(handle: HANDLE, previous: *mut u32) -> NTSTATUS {
    if !previous.is_null() && writable(previous.cast(), 4).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let status = NtAlertThread(handle);
    if status < 0 {
        return status;
    }
    super::NtResumeThread(handle, previous)
}

pub unsafe extern "win64" fn NtQueueApcThreadEx2(
    handle: HANDLE,
    reserve: HANDLE,
    flags: u32,
    routine: *const c_void,
    a: usize,
    b: usize,
    c: usize,
) -> NTSTATUS {
    let obj = match current_or_live(handle) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if flags & !0x0001_0001 != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    // Only a normal managed alertable wait can deliver a guest callback.
    // A special APC or context-bearing callback needs a different ABI.
    if flags != 0 {
        return STATUS_NOT_SUPPORTED;
    }
    if !routine.is_null() {
        if !crate::has_guest_dispatcher() {
            return STATUS_NOT_SUPPORTED;
        }
        if crate::is_unregistered_host_text(routine as usize)
            || memory::inaccessible(routine as usize, 1, false).is_some()
        {
            return STATUS_INVALID_PARAMETER;
        }
    }
    let data = [routine as usize, a, b, c];
    let [callback, a, b, c] = if reserve.is_null() {
        data
    } else {
        match super::completion::stage(reserve, 0, data) {
            Ok(v) => v,
            Err(e) => return e,
        }
    };
    thread::queue_native_apc(&obj, Some(callback), [a, b, c]);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtQueueApcThreadEx(
    handle: HANDLE,
    reserve: HANDLE,
    routine: *const c_void,
    a: usize,
    b: usize,
    c: usize,
) -> NTSTATUS {
    let bits = reserve as usize;
    NtQueueApcThreadEx2(
        handle,
        (bits & !3) as HANDLE,
        (bits & 3) as u32,
        routine,
        a,
        b,
        c,
    )
}
pub unsafe extern "win64" fn NtQueueApcThread(
    handle: HANDLE,
    routine: *const c_void,
    a: usize,
    b: usize,
    c: usize,
) -> NTSTATUS {
    NtQueueApcThreadEx2(handle, std::ptr::null_mut(), 0, routine, a, b, c)
}

pub unsafe extern "win64" fn NtSignalAndWaitForSingleObject(
    signal: HANDLE,
    wait: HANDLE,
    alertable: u8,
    timeout: *const i64,
) -> NTSTATUS {
    let delay = match checked_wait_timeout(timeout) {
        Ok(v) => v,
        Err(e) => return e,
    };
    // Pin the target before signaling. This also leaves the signal
    // object unchanged on a bad wait handle or invalid timeout.
    let target: Arc<dyn KObject> = if wait == handles::CURRENT_THREAD {
        thread::ensure_current_thread_object()
    } else if wait == handles::CURRENT_PROCESS {
        crate::kernel32::process::current_process_object()
    } else if let Some(target) = handles::get(wait) {
        target
    } else {
        return STATUS_INVALID_HANDLE;
    };
    if target.waitable().is_none() {
        return if target.wait_error() == crate::types::err::ERROR_ACCESS_DENIED {
            STATUS_ACCESS_DENIED
        } else {
            STATUS_OBJECT_TYPE_MISMATCH
        };
    }
    let Some(object) = handles::get(signal) else {
        return STATUS_INVALID_HANDLE;
    };
    if let Some(event) = object.as_any().downcast_ref::<Event>() {
        event.set();
    } else if let Some(semaphore) = object.as_any().downcast_ref::<handles::Semaphore>() {
        if semaphore.release(1).is_none() {
            return STATUS_SEMAPHORE_LIMIT_EXCEEDED;
        }
    } else if let Some(mutex) = object.as_any().downcast_ref::<handles::MutexObj>() {
        if !mutex.release(teb::thread_id()) {
            return STATUS_MUTANT_NOT_OWNED;
        }
    } else {
        return STATUS_OBJECT_TYPE_MISMATCH;
    }
    match handles::wait_for_duration(&[target], false, delay, alertable != 0) {
        WaitResult::Object(_) => STATUS_SUCCESS,
        WaitResult::Abandoned(_) => super::STATUS_ABANDONED_WAIT_0,
        WaitResult::Timeout => STATUS_TIMEOUT,
        WaitResult::IoCompletion => interruption(),
        WaitResult::Failed(e) => super::user_security::ntstatus(e),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        NtAllocateReserveObject, NtDelayExecution, NtTestAlert, NtWaitForSingleObject,
    };
    use super::*;
    use std::ptr::{null, null_mut};
    #[test]
    fn invalid_lists_deliver_nothing_and_duplicates_coalesce() {
        unsafe {
            let self_id = teb::thread_id() as usize as HANDLE;
            let bad = [self_id, null_mut()];
            let ids = [self_id, self_id];
            assert_eq!(
                NtAlertMultipleThreadByThreadId(null(), 0, null(), null()),
                0
            );
            assert_eq!(
                NtAlertMultipleThreadByThreadId(null(), 1, null(), null()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtAlertMultipleThreadByThreadId(bad.as_ptr(), 2, null(), null()),
                STATUS_INVALID_CID
            );
            assert_eq!(NtWaitForAlertByThreadId(null(), &0), STATUS_TIMEOUT);
            assert_eq!(
                NtAlertMultipleThreadByThreadId(ids.as_ptr(), 2, null(), null()),
                0
            );
            assert_eq!(
                NtWaitForAlertByThreadId(123usize as *const c_void, &0),
                STATUS_ALERTED
            );
            assert_eq!(NtWaitForAlertByThreadId(null(), &0), STATUS_TIMEOUT);
            assert_eq!(NtAlertThread(handles::CURRENT_THREAD), 0);
            assert_eq!(NtDelayExecution(0, &0), 0);
            assert_eq!(NtDelayExecution(1, &0), STATUS_ALERTED);
            assert_eq!(NtDelayExecution(1, &0), 0);
        }
    }

    #[test]
    fn invalid_wait_target_does_not_signal() {
        unsafe {
            let event = handles::insert(Arc::new(Event::new(false, false, None)));
            assert_eq!(
                NtSignalAndWaitForSingleObject(event, null_mut(), 0, &0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(NtWaitForSingleObject(event, 0, &0), STATUS_TIMEOUT);
            assert_eq!(NtSignalAndWaitForSingleObject(event, event, 0, &0), 0);
            assert_eq!(NtWaitForSingleObject(event, 0, &0), STATUS_TIMEOUT);
            assert!(handles::close(event));
        }
    }

    #[test]
    fn apcs_preserve_three_pointer_arguments_and_release_queue_before_dispatch() {
        static CALLS: Mutex<Vec<[u64; 4]>> = Mutex::new(Vec::new());
        use std::sync::Mutex;
        unsafe fn dispatch(
            addr: u64,
            a: u64,
            b: u64,
            c: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            assert!(thread::current_thread_object()
                .unwrap()
                .apcs
                .try_lock()
                .is_ok());
            CALLS.lock().unwrap().push([addr, a, b, c]);
            0
        }
        unsafe {
            let _guard = crate::tests::install_test_guest_dispatcher(Some(dispatch));
            let mut reserve = null_mut();
            assert_eq!(NtAllocateReserveObject(&mut reserve, null(), 0), 0);
            let marker = 7u8;
            let ptr = (&marker as *const u8).cast();
            let current = handles::CURRENT_THREAD;
            let a = 0x1122_3344_5566_7788;
            assert_eq!(
                NtQueueApcThreadEx2(current, reserve, 1, ptr, 1, 2, 3),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtQueueApcThread(null_mut(), ptr, 1, 2, 3),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtQueueApcThreadEx(current, reserve, ptr, a, a + 1, a + 2),
                0
            );
            assert!(handles::close(reserve));
            assert_eq!(NtDelayExecution(0, &0), 0);
            assert!(CALLS.lock().unwrap().is_empty());
            assert_eq!(NtDelayExecution(1, &0), STATUS_USER_APC);
            assert_eq!(NtTestAlert(), 0);
            assert_eq!(
                *CALLS.lock().unwrap(),
                [[ptr as u64, a as u64, (a + 1) as u64, (a + 2) as u64]]
            );
        }
    }
}
