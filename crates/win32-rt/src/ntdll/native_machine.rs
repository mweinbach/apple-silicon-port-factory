//! Native AMD64 thread queries for a process without an emulated 32-bit
//! environment. Contracts from Wine 12.0-rc2 dlls/ntdll/process.c and
//! dlls/ntdll/tests/wow64.c, Copyright 1996-1998 Marcus Meissner,
//! 2018 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    registry::{read, writable, write},
    user_security::ntstatus,
    STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_HANDLE,
    STATUS_INVALID_PARAMETER, STATUS_NOT_IMPLEMENTED, STATUS_NOT_SUPPORTED, STATUS_SUCCESS,
    STATUS_UNSUCCESSFUL,
};
use crate::{
    kernel32::threads::thread_obj,
    types::{HANDLE, NTSTATUS},
};
use std::{ffi::c_void, ptr::null_mut};

pub unsafe extern "win64" fn RtlWow64EnableFsRedirection(enable: u8) -> NTSTATUS {
    let mut previous = 0;
    RtlWow64EnableFsRedirectionEx((enable == 0) as u32, &mut previous)
}

pub unsafe extern "win64" fn RtlWow64EnableFsRedirectionEx(
    _disable: u32,
    _previous: *mut u32,
) -> NTSTATUS {
    // NtCurrentTeb64() is unavailable to a native x64 caller. In
    // particular, do not consume a regular TLS slot or write old_value.
    log::debug!("RtlWow64EnableFsRedirectionEx: native AMD64 process");
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn RtlWow64GetCurrentCpuArea(
    _machine: *mut u16,
    _context: *mut *mut c_void,
    _context_ex: *mut *mut c_void,
) -> NTSTATUS {
    // The same validation as a missing WOW64_TLS_CPURESERVED slot.
    super::RtlWow64GetCpuAreaInfo(null_mut(), 0, null_mut())
}

pub unsafe extern "win64" fn RtlOpenCrossProcessEmulatorWorkConnection(
    process: HANDLE,
    section: *mut HANDLE,
    address: *mut *mut c_void,
) {
    if writable(section.cast(), 8).is_err() || writable(address.cast(), 8).is_err() {
        return;
    }
    // Both the current process and processes without WOW64INFO lack
    // a work section. Do not open a host process or share host memory.
    let _ = write(address.cast(), &[0; 8]);
    let _ = write(section.cast(), &[0; 8]);
    if super::RtlIsCurrentProcess(process) == 0 {
        log::debug!("RtlOpenCrossProcessEmulatorWorkConnection: no guest WOW64 process");
    }
}

pub unsafe extern "win64" fn RtlWow64SetThreadContext(
    thread: HANDLE,
    context: *const c_void,
) -> NTSTATUS {
    super::NtSetInformationThread(
        thread,
        29,
        context,
        std::mem::size_of::<crate::misc::wow64cpu::WOW64_CONTEXT>() as u32,
    )
}

pub(super) unsafe fn set_wow_context(thread: HANDLE, context: *const c_void, len: u32) -> NTSTATUS {
    if len as usize != std::mem::size_of::<crate::misc::wow64cpu::WOW64_CONTEXT>() {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if thread_obj(thread).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    if context.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !crate::kernel32::memory::guest_io_accessible(context as usize, len as usize, false) {
        return STATUS_ACCESS_VIOLATION;
    }
    // No I386 context exists for any native thread. Keep the AMD64
    // context untouched, including for an otherwise valid WOW64_CONTEXT.
    STATUS_INVALID_PARAMETER
}

pub unsafe extern "win64" fn RtlWow64GetThreadSelectorEntry(
    thread: HANDLE,
    info: *mut u8,
    size: u32,
    returned: *mut u32,
) -> NTSTATUS {
    use crate::misc::wow64cpu::{CS32_DEFAULT, DS32_DEFAULT, FS32_DEFAULT};
    if size != 12 {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let Ok(selector) = read(info).map(u32::from_le_bytes) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if thread_obj(thread).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    // No 32-bit TEB is installed for native threads. Report the descriptor
    // attributes only, with its unbound base left at zero.
    let descriptor = match selector | 3 {
        3 => [0u8; 8],
        CS32_DEFAULT => [0xff, 0xff, 0, 0, 0, 0xfb, 0xcf, 0],
        DS32_DEFAULT => [0xff, 0xff, 0, 0, 0, 0xf3, 0xcf, 0],
        FS32_DEFAULT => [0xff, 0x0f, 0, 0, 0, 0xf3, 0x40, 0],
        _ => return STATUS_UNSUCCESSFUL,
    };
    if !returned.is_null() && writable(returned.cast(), 4).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if write(info.wrapping_add(4), &descriptor).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if !returned.is_null() && write(returned.cast(), &8u32.to_le_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

unsafe fn change_suspend_count(thread: HANDLE, previous: *mut u32, suspend: bool) -> NTSTATUS {
    if !previous.is_null() && writable(previous.cast(), 4).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let Some(thread) = thread_obj(thread) else {
        return STATUS_INVALID_HANDLE;
    };
    let result = if suspend {
        thread.suspend()
    } else {
        thread.resume_checked()
    };
    match result {
        Err(156) => 0xc000_004au32 as i32, // STATUS_SUSPEND_COUNT_EXCEEDED
        Err(error) => ntstatus(error),
        Ok(count) => {
            if !previous.is_null() && write(previous.cast(), &count.to_le_bytes()).is_err() {
                return STATUS_ACCESS_VIOLATION;
            }
            STATUS_SUCCESS
        }
    }
}

pub unsafe extern "win64" fn NtSuspendThread(thread: HANDLE, previous: *mut u32) -> NTSTATUS {
    change_suspend_count(thread, previous, true)
}
pub unsafe extern "win64" fn NtResumeThread(thread: HANDLE, previous: *mut u32) -> NTSTATUS {
    change_suspend_count(thread, previous, false)
}
pub unsafe extern "win64" fn RtlWow64SuspendThread(thread: HANDLE, previous: *mut u32) -> NTSTATUS {
    NtSuspendThread(thread, previous)
}

// This guest publishes QPC as its sole performance counter and has no
// independent auxiliary source. Follow Wine dlls/ntdll/unix/sync.c.
pub unsafe extern "win64" fn NtConvertBetweenAuxiliaryCounterAndPerformanceCounter(
    _flag: u32,
    from: *const u64,
    _to: *mut u64,
    _error: *mut u64,
) -> NTSTATUS {
    if read::<8>(from.cast()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_NOT_SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_THREAD;
    #[test]
    fn non_wow64_and_missing_counter_reject_without_mutating_outputs() {
        unsafe {
            let mut old = 0xfeed;
            assert_eq!(
                RtlWow64EnableFsRedirectionEx(1, &mut old),
                STATUS_NOT_IMPLEMENTED
            );
            assert_eq!(old, 0xfeed);
            let context = crate::misc::wow64cpu::WOW64_CONTEXT::default_wow64();
            assert_eq!(
                RtlWow64SetThreadContext(CURRENT_THREAD, (&raw const context).cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(NtSuspendThread(null_mut(), &mut old), STATUS_INVALID_HANDLE);
            assert_eq!(old, 0xfeed);
            let mut ticks = 987;
            assert_eq!(
                NtConvertBetweenAuxiliaryCounterAndPerformanceCounter(
                    1,
                    &91,
                    &mut ticks,
                    null_mut()
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(ticks, 987);
            assert_eq!(
                NtConvertBetweenAuxiliaryCounterAndPerformanceCounter(
                    0,
                    std::ptr::null(),
                    &mut ticks,
                    null_mut()
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(ticks, 987);
        }
    }
    #[test]
    fn descriptor_size_flags_and_selector_rejection() {
        unsafe {
            let mut buffer = [0xcdu8; 14];
            let info = buffer.as_mut_ptr().add(1);
            let mut returned = 17;
            assert_eq!(
                RtlWow64GetThreadSelectorEntry(CURRENT_THREAD, info, 11, &mut returned),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(returned, 17);
            assert_eq!(
                RtlWow64GetThreadSelectorEntry(CURRENT_THREAD, info, 12, &mut returned),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(buffer, [0xcd; 14]);
            info.cast::<u32>().write_unaligned(0x20);
            assert_eq!(
                RtlWow64GetThreadSelectorEntry(CURRENT_THREAD, info, 12, &mut returned),
                STATUS_SUCCESS
            );
            assert_eq!(returned, 8);
            assert_eq!(&buffer[5..], &[0xff, 0xff, 0, 0, 0, 0xfb, 0xcf, 0, 0xcd]);
        }
    }
}
