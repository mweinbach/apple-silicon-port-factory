//! Legacy native thread pool calls use the same wait registrations, timer queues,
//! completion events and guest callback path as kernel32. Status handling follows
//! Wine 12.0-rc2 dlls/ntdll/threadpool.c, Copyright 2006 Robert Shearman,
//! 2014-2016 Sebastian Lackner. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS,
    STATUS_UNSUCCESSFUL,
};
use crate::kernel32::threadpool;
use crate::teb;
use crate::types::{err, BOOL, HANDLE, INVALID_HANDLE_VALUE, NTSTATUS};
use std::ffi::c_void;

type WaitCallback = unsafe extern "win64" fn(*mut c_void, u8);
type WorkCallback = unsafe extern "win64" fn(*mut c_void);
const STATUS_PENDING: NTSTATUS = 0x103;
const STATUS_INVALID_PARAMETER_1: NTSTATUS = 0xc000_00efu32 as i32;

fn nt_status(action: impl FnOnce() -> BOOL) -> NTSTATUS {
    let saved = teb::last_error();
    let status = if action() != 0 {
        STATUS_SUCCESS
    } else {
        match teb::last_error() {
            err::ERROR_IO_PENDING => STATUS_PENDING,
            err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
            err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
            err::ERROR_NOT_ENOUGH_MEMORY => STATUS_NO_MEMORY,
            err::ERROR_NOT_SUPPORTED => super::STATUS_NOT_SUPPORTED,
            err::ERROR_NOACCESS => super::STATUS_ACCESS_VIOLATION,
            _ => STATUS_UNSUCCESSFUL,
        }
    };
    teb::set_last_error(saved);
    status
}

pub unsafe extern "win64" fn RtlQueueWorkItem(
    callback: Option<WorkCallback>,
    context: *mut c_void,
    flags: u32,
) -> NTSTATUS {
    let Some(callback) = callback else {
        return STATUS_INVALID_PARAMETER;
    };
    // QueueUserWorkItem passes only the address to call_guest8 and discards
    // the return register. A native void callback need not provide a DWORD.
    let start =
        std::mem::transmute::<WorkCallback, unsafe extern "win64" fn(*mut c_void) -> u32>(callback);
    nt_status(|| threadpool::QueueUserWorkItem(start, context, flags))
}

pub unsafe extern "win64" fn RtlCreateTimerQueue(out: *mut HANDLE) -> NTSTATUS {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let queue = threadpool::CreateTimerQueue();
    if queue.is_null() {
        return STATUS_NO_MEMORY;
    }
    out.write_unaligned(queue);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlCreateTimer(
    queue: HANDLE,
    out: *mut HANDLE,
    callback: Option<WaitCallback>,
    context: *mut c_void,
    due: u32,
    period: u32,
    flags: u32,
) -> NTSTATUS {
    // Publish the handle before arming so an immediate callback can cancel itself.
    nt_status(|| {
        threadpool::create_legacy_timer_inner(out, queue, callback, context, due, period, flags)
    })
}

pub unsafe extern "win64" fn RtlUpdateTimer(
    queue: HANDLE,
    timer: HANDLE,
    due: u32,
    period: u32,
) -> NTSTATUS {
    nt_status(|| threadpool::ChangeTimerQueueTimer(queue, timer, due, period))
}

pub unsafe extern "win64" fn RtlDeleteTimer(
    queue: HANDLE,
    timer: HANDLE,
    completion: HANDLE,
) -> NTSTATUS {
    if timer.is_null() {
        return STATUS_INVALID_PARAMETER_1;
    }
    nt_status(|| threadpool::DeleteTimerQueueTimer(queue, timer, completion))
}

pub unsafe extern "win64" fn RtlDeleteTimerQueueEx(queue: HANDLE, completion: HANDLE) -> NTSTATUS {
    let status = nt_status(|| threadpool::DeleteTimerQueueEx(queue, completion));
    // Wine returns STATUS_PENDING for asynchronous queue destruction even
    // when there were no callbacks outstanding and the event is already set.
    if status == STATUS_SUCCESS && completion != INVALID_HANDLE_VALUE {
        STATUS_PENDING
    } else {
        status
    }
}

pub unsafe extern "win64" fn RtlRegisterWait(
    out: *mut HANDLE,
    object: HANDLE,
    callback: Option<WaitCallback>,
    context: *mut c_void,
    timeout: u32,
    flags: u32,
) -> NTSTATUS {
    nt_status(|| threadpool::register_wait_inner(out, object, callback, context, timeout, flags))
}

pub unsafe extern "win64" fn RtlDeregisterWaitEx(handle: HANDLE, completion: HANDLE) -> NTSTATUS {
    nt_status(|| threadpool::UnregisterWaitEx(handle, completion))
}

pub unsafe extern "win64" fn RtlDeregisterWait(handle: HANDLE) -> NTSTATUS {
    RtlDeregisterWaitEx(handle, std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
    use crate::types::{INFINITE, WAIT_OBJECT_0};
    use std::ptr::{null, null_mut};

    unsafe extern "win64" fn callback(_: *mut c_void, _: u8) {}

    #[test]
    fn native_registration_preserves_specific_errors_and_last_error() {
        let saved = teb::last_error();
        for (error, expected) in [
            (err::ERROR_NOT_SUPPORTED, crate::ntdll::STATUS_NOT_SUPPORTED),
            (err::ERROR_NOACCESS, crate::ntdll::STATUS_ACCESS_VIOLATION),
        ] {
            assert_eq!(
                nt_status(|| {
                    teb::set_last_error(error);
                    0
                }),
                expected
            );
            assert_eq!(teb::last_error(), saved);
        }
    }

    #[test]
    fn native_timer_handles_interoperate_and_preserve_status_and_last_error() {
        unsafe {
            let mut buf = [0xa5u8; 18];
            let q = buf.as_mut_ptr().add(1).cast::<HANDLE>();
            let t = q.add(1);
            let old = teb::last_error();
            teb::set_last_error(0x4200);
            assert_eq!(RtlCreateTimerQueue(q), STATUS_SUCCESS);
            let queue = q.read_unaligned();
            assert_eq!(
                RtlCreateTimer(queue, t, Some(callback), null_mut(), INFINITE, 0, 0),
                STATUS_SUCCESS
            );
            let timer = t.read_unaligned();
            assert_eq!(RtlUpdateTimer(queue, timer, INFINITE, 99), STATUS_SUCCESS);
            assert_eq!(
                RtlDeleteTimer(queue, null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER_1
            );
            assert_eq!(RtlDeleteTimer(queue, timer, null_mut()), STATUS_PENDING);
            assert_eq!(
                RtlDeleteTimer(queue, timer, INVALID_HANDLE_VALUE),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                RtlDeleteTimerQueueEx(queue, INVALID_HANDLE_VALUE),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlCreateTimer(queue, t, Some(callback), null_mut(), INFINITE, 0, 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(t.read_unaligned(), timer);
            assert_eq!((buf[0], buf[17]), (0xa5, 0xa5));
            assert_eq!(teb::last_error(), 0x4200);
            teb::set_last_error(old);
        }
    }

    #[test]
    fn native_wait_and_queue_destruction_signal_the_supplied_event() {
        unsafe {
            let event = CreateEventW(null_mut(), 1, 0, null());
            let done = CreateEventW(null_mut(), 1, 0, null());
            let mut handle = null_mut();
            assert_eq!(
                RtlRegisterWait(&mut handle, event, Some(callback), null_mut(), INFINITE, 0),
                STATUS_SUCCESS
            );
            assert_eq!(RtlDeregisterWaitEx(handle, done), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(done, 5000), WAIT_OBJECT_0);
            assert_eq!(RtlDeregisterWait(handle), STATUS_INVALID_HANDLE);
            assert_eq!(RtlCreateTimerQueue(&mut handle), STATUS_SUCCESS);
            assert_eq!(RtlDeleteTimerQueueEx(handle, event), STATUS_PENDING);
            assert_eq!(WaitForSingleObject(event, 5000), WAIT_OBJECT_0);
            assert_ne!(CloseHandle(done), 0);
            assert_ne!(CloseHandle(event), 0);
        }
    }
}
