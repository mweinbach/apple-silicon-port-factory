//! Guest job lifetimes, members and limits. ABI and result conventions adapted
//! from Wine 12.0-rc2 dlls/ntdll/unix/sync.c and include/winnt.h.
//! Copyright 1996-1998 Marcus Meissner, 1997, 1999 Alexandre Julliard,
//! 1999, 2000 Juergen Schmied, 2003 Eric Pouech.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The kernel32 implementation owns the job's members and limits.
//! Share that model and its explicit failures for unaccounted children.

use super::{
    user_security::ntstatus, STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::kernel32::{memory, process};
use crate::types::{HANDLE, NTSTATUS};
use crate::{handles, teb};
use std::ffi::c_void;

const STATUS_MORE_ENTRIES: NTSTATUS = 0x105;
const STATUS_PROCESS_NOT_IN_JOB: NTSTATUS = 0x123;
const STATUS_PROCESS_IN_JOB: NTSTATUS = 0x124;

fn invalid_handle(handle: HANDLE) -> NTSTATUS {
    if handle == handles::CURRENT_PROCESS
        || handle == handles::CURRENT_THREAD
        || handles::get(handle).is_some()
    {
        STATUS_OBJECT_TYPE_MISMATCH
    } else {
        STATUS_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn NtIsProcessInJob(proc: HANDLE, job: HANDLE) -> NTSTATUS {
    if !process::is_self(proc) && handles::get_as::<process::ChildProcessObj>(proc).is_none() {
        return invalid_handle(proc);
    }
    let last = teb::last_error();
    let mut member = 0;
    let ok = process::IsProcessInJob(proc, job, &mut member);
    let error = teb::last_error();
    teb::set_last_error(last);
    if ok == 0 {
        if error == 6 {
            return invalid_handle(job);
        }
        return ntstatus(error);
    }
    if member == 0 {
        STATUS_PROCESS_NOT_IN_JOB
    } else {
        STATUS_PROCESS_IN_JOB
    }
}

pub unsafe extern "win64" fn NtQueryInformationJobObject(
    job: HANDLE,
    class: u32,
    info: *mut u8,
    len: u32,
    returned: *mut u32,
) -> NTSTATUS {
    let minimum = match class {
        1 => 48,  // JobObjectBasicAccountingInformation
        2 => 64,  // JobObjectBasicLimitInformation
        3 => 16,  // JobObjectBasicProcessIdList includes one ULONG_PTR
        4 => 4,   // JobObjectBasicUIRestrictions
        9 => 144, // JobObjectExtendedLimitInformation
        11 => 2,  // JobObjectGroupInformation
        14 => 16, // JobObjectGroupInformationEx
        53.. => return STATUS_INVALID_PARAMETER,
        _ => return STATUS_NOT_SUPPORTED,
    };
    if len < minimum {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if !returned.is_null() && !memory::guest_io_accessible(returned as usize, 4, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    // Snapshot to private memory first. A large len from a client must not
    // force a matching allocation. Grow only to a measured member count or
    // affinity list length, never beyond the caller's capacity.
    let mut scratch = vec![0u8; len.min(144) as usize];
    loop {
        let mut written = 0u32;
        let last = teb::last_error();
        let ok = process::QueryInformationJobObject(
            job,
            class,
            scratch.as_mut_ptr().cast(),
            scratch.len() as u32,
            &mut written,
        );
        let error = teb::last_error();
        teb::set_last_error(last);
        let status = if ok != 0 {
            STATUS_SUCCESS
        } else if error == 234 && matches!(class, 3 | 11 | 14) {
            let needed = if class == 3 {
                let count = u32::from_le_bytes(scratch[..4].try_into().unwrap());
                count.saturating_mul(8).saturating_add(8)
            } else {
                written
            };
            let next = needed.min(len) as usize;
            if next > scratch.len() {
                if scratch.try_reserve_exact(next - scratch.len()).is_err() {
                    return STATUS_NO_MEMORY;
                }
                scratch.resize(next, 0);
                continue;
            }
            if class != 3 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            STATUS_MORE_ENTRIES
        } else {
            return match error {
                0 => STATUS_UNSUCCESSFUL,
                6 => invalid_handle(job),
                24 => STATUS_INFO_LENGTH_MISMATCH,
                _ => ntstatus(error),
            };
        };
        let Some(bytes) = scratch.get(..written as usize) else {
            return STATUS_UNSUCCESSFUL;
        };
        if !memory::guest_io_accessible(info as usize, bytes.len(), true)
            || memory::write_guest_io_bytes(info, bytes).is_err()
            || (!returned.is_null()
                && memory::write_guest_io_bytes(returned.cast(), &written.to_le_bytes()).is_err())
        {
            return STATUS_ACCESS_VIOLATION;
        }
        return status;
    }
}

unsafe fn connect(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
    create: bool,
) -> NTSTATUS {
    use super::{
        registry::write, sync_objects::Attributes, OBJ_INHERIT, OBJ_OPENIF,
        STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_EXISTS, STATUS_OBJECT_NAME_NOT_FOUND,
    };
    if let Err(e) = write(output.cast(), &[0; 8]) {
        return e;
    }
    if !create && attributes.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    // The existing job backend grants full access to every handle.
    // Never turn a restricted open into an all-access handle.
    if !matches!(access, 0x001f_003f | 0x1000_0000 | 0x0200_0000) {
        return STATUS_NOT_SUPPORTED;
    }
    let attr = match Attributes::parse_for(attributes, create) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if !create && attr.name.is_none() {
        return 0xc000_003bu32 as i32;
    }
    let name = attr
        .name
        .map(|value| value.encode_utf16().chain(Some(0)).collect::<Vec<_>>());
    let ptr = name.as_ref().map_or(std::ptr::null(), |text| text.as_ptr());
    let inherit = attr.flags & OBJ_INHERIT != 0;
    let saved = teb::last_error();
    let handle = if create {
        process::CreateJobObjectW(std::ptr::null_mut(), ptr)
    } else {
        process::OpenJobObjectW(access, inherit as i32, ptr)
    };
    let error = teb::last_error();
    teb::set_last_error(saved);
    if handle.is_null() {
        return match error {
            2 => STATUS_OBJECT_NAME_NOT_FOUND,
            6 => STATUS_OBJECT_TYPE_MISMATCH,
            0 => STATUS_UNSUCCESSFUL,
            _ => ntstatus(error),
        };
    }
    let status = if create && error == 183 {
        if attr.flags & OBJ_OPENIF == 0 {
            handles::close(handle);
            return STATUS_OBJECT_NAME_COLLISION;
        }
        STATUS_OBJECT_NAME_EXISTS
    } else {
        STATUS_SUCCESS
    };
    if create && inherit {
        handles::set_flags(
            handle,
            handles::HANDLE_FLAG_INHERIT,
            handles::HANDLE_FLAG_INHERIT,
        );
    }
    if let Err(e) = write(output.cast(), &(handle as usize).to_le_bytes()) {
        handles::close(handle);
        return e;
    }
    status
}

pub unsafe extern "win64" fn NtCreateJobObject(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
) -> NTSTATUS {
    connect(output, access, attributes, true)
}
pub unsafe extern "win64" fn NtOpenJobObject(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
) -> NTSTATUS {
    connect(output, access, attributes, false)
}

fn job_operation(job: HANDLE, operation: impl FnOnce() -> i32) -> NTSTATUS {
    if handles::get_as::<process::JobObj>(job).is_none() {
        return invalid_handle(job);
    }
    let saved = teb::last_error();
    let ok = operation();
    let error = teb::last_error();
    teb::set_last_error(saved);
    if ok != 0 {
        return STATUS_SUCCESS;
    }
    match error {
        0 => STATUS_UNSUCCESSFUL,
        24 => STATUS_INFO_LENGTH_MISMATCH,
        1816 => 0xc000_0044u32 as i32,
        _ => ntstatus(error),
    }
}

pub unsafe extern "win64" fn NtAssignProcessToJobObject(job: HANDLE, proc: HANDLE) -> NTSTATUS {
    if !process::is_self(proc) {
        if handles::get_as::<process::ChildProcessObj>(proc).is_some() {
            return super::STATUS_ACCESS_DENIED;
        }
        return invalid_handle(proc);
    }
    job_operation(job, || process::AssignProcessToJobObject(job, proc))
}

pub unsafe extern "win64" fn NtTerminateJobObject(job: HANDLE, status: NTSTATUS) -> NTSTATUS {
    let Some(job) = handles::get_as::<process::JobObj>(job) else {
        return invalid_handle(job);
    };
    match job.local_termination_target() {
        None => super::STATUS_ACCESS_DENIED,
        Some(true) => super::NtTerminateProcess(handles::CURRENT_PROCESS, status),
        Some(false) => STATUS_SUCCESS, // No live member remains to terminate.
    }
}

pub unsafe extern "win64" fn NtSetInformationJobObject(
    job: HANDLE,
    class: u32,
    info: *const c_void,
    len: u32,
) -> NTSTATUS {
    let valid = match class {
        2 => len == 64,
        4 | 6 => len == 4,
        7 => len == 16,
        9 => len == 144,
        11 => len != 0 && len % 2 == 0,
        12 => len == 72,
        14 => len != 0 && len % 16 == 0,
        15 => len == 8,
        53.. => return STATUS_INVALID_PARAMETER,
        _ => return STATUS_NOT_SUPPORTED,
    };
    if !valid {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    // A Windows group number is USHORT. Larger lists cannot represent
    // distinct groups and should never force a caller-sized allocation.
    if (class == 11 && len / 2 > 65536) || (class == 14 && len / 16 > 65536) {
        return STATUS_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(info as usize, len as usize, false) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut bytes = vec![0u8; len as usize];
    if memory::read_guest_io_bytes(info.cast(), &mut bytes).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    // KILL_ON_JOB_CLOSE applies to future members too. The Win32 backend
    // also manages externally hosted child processes, so the NT provider
    // cannot promise current-guest-only termination for that option.
    if matches!(class, 2 | 9) && u32::from_le_bytes(bytes[16..20].try_into().unwrap()) & 0x2000 != 0
    {
        return STATUS_NOT_SUPPORTED;
    }
    job_operation(job, || {
        process::SetInformationJobObject(job, class, bytes.as_ptr().cast(), len)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use crate::ntdll::{NtClose, NtCreateEvent};
    use std::ptr::{null, null_mut};

    #[test]
    fn real_job_limits_are_shared_and_empty_pid_lists_report_eight_bytes() {
        unsafe {
            let mut h = null_mut();
            assert_eq!(NtCreateJobObject(&mut h, 0x1f003f, null()), 0);
            assert!(!h.is_null());
            let mut limits = [0u8; 64];
            // Restrict only this empty job. No process is assigned.
            limits[16..20].copy_from_slice(&8u32.to_le_bytes());
            limits[40..44].copy_from_slice(&7u32.to_le_bytes());
            assert_eq!(
                NtSetInformationJobObject(h, 2, limits.as_ptr().cast(), 63),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(
                NtSetInformationJobObject(h, 2, limits.as_ptr().cast(), 64),
                STATUS_SUCCESS
            );
            let mut storage = [0x55u8; 150];
            let out = storage.as_mut_ptr().add(1);
            let length = out.add(144).cast::<u32>();
            let last = teb::last_error();
            assert_eq!(
                NtIsProcessInJob(CURRENT_PROCESS, h),
                STATUS_PROCESS_NOT_IN_JOB
            );
            assert_eq!(
                NtQueryInformationJobObject(h, 3, out, 15, length),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(storage, [0x55; 150]);
            assert_eq!(NtQueryInformationJobObject(h, 3, out, u32::MAX, length), 0);
            assert_eq!(length.read_unaligned(), 8);
            assert_eq!(&storage[1..9], &[0; 8]);
            assert_eq!(storage[9], 0x55);
            for (class, size) in [(1, 48), (2, 64), (4, 4), (9, 144), (11, 2), (14, 16)] {
                storage.fill(0x55);
                assert_eq!(
                    NtQueryInformationJobObject(h, class, out, size - 1, length),
                    STATUS_INFO_LENGTH_MISMATCH
                );
                assert_eq!(storage, [0x55; 150]);
                assert_eq!(NtQueryInformationJobObject(h, class, out, size, length), 0);
                assert_eq!(length.read_unaligned(), size);
                if class == 2 || class == 9 {
                    assert_eq!(&storage[1..65], &limits);
                }
                if class == 1 {
                    assert_eq!(&storage[1..49], &[0; 48]);
                }
                assert_eq!([storage[0], storage[149]], [0x55; 2]);
            }
            assert_eq!(teb::last_error(), last);
            assert_eq!(NtClose(h), 0);
        }
    }

    #[test]
    fn errors_do_not_publish_job_records() {
        unsafe {
            let mut event = null_mut();
            assert_eq!(NtCreateEvent(&mut event, 0, null(), 0, 0), 0);
            let h = process::CreateJobObjectW(null_mut(), null());
            assert!(!h.is_null());
            let mut storage = [0x55u8; 64];
            let out = storage.as_mut_ptr();
            let mut len = 50;
            let last = teb::last_error();
            assert_eq!(
                NtIsProcessInJob(CURRENT_PROCESS, event),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(NtIsProcessInJob(null_mut(), h), STATUS_INVALID_HANDLE);
            assert_eq!(NtIsProcessInJob(event, h), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(
                NtQueryInformationJobObject(event, 2, out, 64, &mut len),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtQueryInformationJobObject(h, 8, out, 64, &mut len),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtQueryInformationJobObject(h, 53, out, 64, &mut len),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtQueryInformationJobObject(h, 2, out, 64, 1usize as _),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQueryInformationJobObject(h, 2, 1usize as _, 64, &mut len),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(teb::last_error(), last);
            assert_eq!(NtClose(h), 0);
            assert_eq!(NtClose(event), 0);
            assert_eq!(
                NtQueryInformationJobObject(h, 2, out, 64, &mut len),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(len, 50);
            assert_eq!(storage, [0x55; 64]);
        }
    }

    #[test]
    fn named_job_honors_the_ui_mask_and_rejects_kill_on_close() {
        unsafe {
            let name = r"\BaseNamedObjects\ntJobLimits";
            super::super::sync_objects::tests::named(name, 0, |attrs| {
                let (mut h, mut second) = (null_mut(), null_mut());
                assert_eq!(NtCreateJobObject(&mut h, 0x1f003f, attrs), 0);
                assert_eq!(NtOpenJobObject(&mut second, 0x1f003f, attrs), 0);
                assert_eq!(
                    super::super::object_nt_name(&handles::get(second).unwrap()).as_deref(),
                    Some(name)
                );
                let mut bytes = [0u8; 144];
                bytes[16..20].copy_from_slice(&0x2000u32.to_le_bytes());
                assert_eq!(
                    NtSetInformationJobObject(h, 9, bytes.as_ptr().cast(), 144),
                    STATUS_NOT_SUPPORTED
                );
                bytes[0] = 1;
                assert_eq!(NtSetInformationJobObject(h, 4, bytes.as_ptr().cast(), 4), 0);
                bytes.fill(0);
                assert_eq!(
                    NtQueryInformationJobObject(second, 4, bytes.as_mut_ptr(), 4, null_mut()),
                    0
                );
                assert_eq!(&bytes[..4], &1u32.to_le_bytes());
                assert_eq!(NtTerminateJobObject(h, 1234), 0);
                assert_eq!(NtClose(h), 0);
                assert_eq!(NtClose(second), 0);
            });
        }
    }
}
