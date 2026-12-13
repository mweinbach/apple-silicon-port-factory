//! Wine 12.0-rc2 dlls/kernel32/thread.c, dlls/kernelbase/thread.c,
//! Alexandre Julliard 1996, 2002, 2019. LGPL-2.1-or-later.
//! Local guest threads only. Never open or inspect a foreign task.

use crate::kernel32::{guest, process, threadpool};
use crate::types::{err, BOOL, HANDLE, TRUE};
use crate::{handles, ntdll, thread};
use std::ffi::c_void;
use std::ptr::null_mut;

pub unsafe extern "win64" fn CreateRemoteThreadEx(
    process: HANDLE,
    security: *mut c_void,
    stack: usize,
    start: Option<thread::ThreadProc>,
    param: *mut c_void,
    flags: u32,
    attributes: *const c_void,
    id: *mut u32,
) -> HANDLE {
    let fail = |code| {
        guest::fail(code);
        null_mut()
    };
    if !process::is_self(process) {
        return fail(
            if handles::get_as::<process::ChildProcessObj>(process).is_some() {
                err::ERROR_ACCESS_DENIED
            } else {
                err::ERROR_INVALID_HANDLE
            },
        );
    }
    if flags & !(super::CREATE_SUSPENDED | super::STACK_SIZE_PARAM_IS_A_RESERVATION) != 0
        || !start.is_some_and(|f| threadpool::valid_callback(f as usize))
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if let Err(e) = process::validate_thread_attributes(attributes) {
        return fail(e);
    }
    if !id.is_null() && !guest::writable(id, 4) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut attributes = if security.is_null() {
        [0; 20]
    } else {
        match guest::read::<20>(security.cast()) {
            Ok(sec) => sec,
            Err(e) => return fail(e),
        }
    };
    // CreateThread honors inheritance but cannot apply a custom object DACL.
    if usize::from_le_bytes(attributes[8..16].try_into().unwrap()) != 0 {
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    let mut local_id = 0;
    let h = super::CreateThread(
        attributes.as_mut_ptr().cast(),
        stack,
        start,
        param,
        flags,
        &mut local_id,
    );
    if !h.is_null() && !id.is_null() {
        if let Err(e) = guest::write(id, &local_id.to_le_bytes()) {
            handles::close(h);
            return fail(e);
        }
    }
    h
}

pub unsafe extern "win64" fn QueueUserAPC2(
    f: Option<thread::ApcProc>,
    h: HANDLE,
    data: usize,
    flags: u32,
) -> u32 {
    if !f.is_some_and(|f| threadpool::valid_callback(f as usize)) || flags & !1 != 0 {
        return guest::fail(err::ERROR_INVALID_PARAMETER) as u32;
    }
    if flags != 0 {
        // Interrupting arbitrary non-alertable code requires a separate
        // delivery mechanism. Never silently defer a special APC.
        return guest::fail(if super::thread_obj(h).is_none() {
            err::ERROR_INVALID_HANDLE
        } else {
            err::ERROR_NOT_SUPPORTED
        }) as u32;
    }
    super::QueueUserAPC(f, h, data)
}

pub unsafe extern "win64" fn GetThreadSelectorEntry(
    h: HANDLE,
    selector: u32,
    entry: *mut u8,
) -> BOOL {
    let mut query = [0u8; 12];
    query[..4].copy_from_slice(&selector.to_le_bytes());
    let status = ntdll::NtQueryInformationThread(h, 6, query.as_mut_ptr(), 12, null_mut());
    if status < 0 {
        return guest::fail(ntdll::RtlNtStatusToDosError(status));
    }
    match guest::write(entry, &query[4..]) {
        Ok(()) => TRUE,
        Err(e) => guest::fail(e),
    }
}

pub unsafe extern "win64" fn Wow64GetThreadSelectorEntry(
    h: HANDLE,
    selector: u32,
    entry: *mut u8,
) -> BOOL {
    // No 32-bit guest thread has a WOW64 segment descriptor in a native
    // AMD64 instance. Validate the handle without copying a native entry.
    let mut scratch = [0; 8];
    if GetThreadSelectorEntry(h, selector, scratch.as_mut_ptr()) == 0 {
        return 0;
    }
    if entry.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    guest::fail(err::ERROR_NOT_SUPPORTED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_thread_attributes_and_selector_queries_do_not_publish() {
        unsafe {
            let mut slot = [0xcc; 8];
            assert_eq!(
                GetThreadSelectorEntry(null_mut(), 0x23, slot.as_mut_ptr()),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                Wow64GetThreadSelectorEntry(handles::CURRENT_THREAD, 0x23, slot.as_mut_ptr()),
                0
            );
            assert_eq!(slot, [0xcc; 8]);
            let mut tid = 123;
            assert!(CreateRemoteThreadEx(
                handles::CURRENT_PROCESS,
                null_mut(),
                0,
                None,
                null_mut(),
                0,
                null_mut(),
                &mut tid
            )
            .is_null());
            assert_eq!(tid, 123);
            assert_eq!(QueueUserAPC2(None, handles::CURRENT_THREAD, 0, 0), 0);
            let mut n = 0;
            assert_eq!(
                process::InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut n),
                0
            );
            let mut b = vec![0u8; n + 1];
            let list = b.as_mut_ptr().add(1).cast();
            assert_eq!(
                process::InitializeProcThreadAttributeList(list, 1, 0, &mut n),
                TRUE
            );
            assert_eq!(process::validate_thread_attributes(list), Ok(()));
            process::DeleteProcThreadAttributeList(list);
            assert_eq!(
                process::validate_thread_attributes(list),
                Err(err::ERROR_INVALID_PARAMETER)
            );
        }
    }
}
