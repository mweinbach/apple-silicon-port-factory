//! Guest execution state and checked NT system controls. The AMD64
//! guest has no driver manager, firmware variable store or worker factory.
//! Privileged requests use the effective guest token. A granted privilege
//! never permits changing host settings.
//! ABI and constants from Wine 12.0-rc2 include/winternl.h, ntdll.spec,
//! dlls/ntdll/unix/{system,sync,thread,virtual,debug}.c and tests/info.c.
//! Copyright 1996-1998 Marcus Meissner, 1997, 1999 Alexandre Julliard,
//! 1999-2000 Juergen Schmied, 2003 Eric Pouech and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    registry::{counted, read, writable, write},
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH,
    STATUS_INVALID_DEVICE_REQUEST, STATUS_INVALID_HANDLE, STATUS_INVALID_INFO_CLASS,
    STATUS_INVALID_PARAMETER, STATUS_NOT_IMPLEMENTED, STATUS_NOT_SUPPORTED,
    STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_TYPE_MISMATCH, STATUS_PRIVILEGE_NOT_HELD,
    STATUS_SUCCESS, UNICODE_STRING,
};
use crate::{
    handles,
    kernel32::{guest, memory, process, time},
    types::{err, now_filetime, HANDLE, NTSTATUS},
};
use std::ffi::c_void;

unsafe fn unavailable(privilege: u32, operation: &'static str) -> NTSTATUS {
    match guest::require_privilege(privilege) {
        Err(err::ERROR_PRIVILEGE_NOT_HELD) => STATUS_PRIVILEGE_NOT_HELD,
        Err(_) => STATUS_ACCESS_DENIED,
        Ok(()) => {
            log::warn!("ntdll: guest {operation} unavailable");
            STATUS_NOT_SUPPORTED
        }
    }
}

fn status(result: Result<(), NTSTATUS>) -> NTSTATUS {
    result.map_or_else(|e| e, |_| STATUS_SUCCESS)
}

pub unsafe extern "win64" fn NtPowerInformation(
    level: u32,
    input: *const c_void,
    input_len: u32,
    output: *mut c_void,
    output_len: u32,
) -> NTSTATUS {
    if input_len != 0 && input.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if memory::inaccessible(input as usize, input_len as usize, false).is_some()
        || (!output.is_null()
            && memory::inaccessible(output as usize, output_len as usize, true).is_some())
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let saved = crate::teb::last_error();
    let result =
        crate::misc::powrprof::CallNtPowerInformation(level, input, input_len, output, output_len);
    crate::teb::set_last_error(saved);
    result
}

pub unsafe extern "win64" fn NtSetThreadExecutionState(
    requested: u32,
    previous: *mut u32,
) -> NTSTATUS {
    if let Err(e) = writable(previous.cast(), 4) {
        return e;
    }
    let prior = process::SetThreadExecutionState(requested);
    if prior == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    status(write(previous.cast(), &prior.to_le_bytes()))
}

pub unsafe extern "win64" fn NtShutdownSystem(action: u32) -> NTSTATUS {
    if action > 2 {
        return STATUS_INVALID_PARAMETER;
    }
    unavailable(19, "shutdown")
}

pub unsafe extern "win64" fn NtInitiatePowerAction(
    action: u32,
    min_state: u32,
    _flags: u32,
    _asynchronous: u8,
) -> NTSTATUS {
    if !(2..=7).contains(&action) || !(1..=6).contains(&min_state) {
        return STATUS_INVALID_PARAMETER;
    }
    unavailable(19, "power transition")
}

pub unsafe extern "win64" fn NtSetSystemTime(
    requested: *const i64,
    previous: *mut i64,
) -> NTSTATUS {
    let target = match read(requested.cast()).map(i64::from_le_bytes) {
        Ok(value) if value >= 0 => value,
        Ok(_) => return STATUS_INVALID_PARAMETER,
        Err(e) => return e,
    };
    let current = now_filetime() as i64;
    if !previous.is_null() {
        if let Err(e) = write(previous.cast(), &current.to_le_bytes()) {
            return e;
        }
    }
    // Same idempotence window as the pinned NT clock implementation.
    // No host clock mutation, even with SeSystemtimePrivilege enabled.
    if target.abs_diff(current) < 5_000_000 {
        return STATUS_SUCCESS;
    }
    unavailable(12, "clock update")
}

pub unsafe extern "win64" fn NtSetIntervalProfile(interval: u32, source: u32) -> NTSTATUS {
    if source >= 24 || interval == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    unavailable(11, "profile interval")
}

pub unsafe extern "win64" fn NtSetSystemInformation(
    class: u32,
    input: *const c_void,
    length: u32,
) -> NTSTATUS {
    let size = match class {
        21 | 81 => 64, // SYSTEM_FILECACHE_INFORMATION
        28 => 8,       // SYSTEM_TIME_ADJUSTMENT_SET
        44 => 172,     // RTL_TIME_ZONE_INFORMATION
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    if length != size {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if memory::inaccessible(input as usize, size as usize, false).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    match class {
        44 => time::set_zone_info(input.cast()),
        28 => unavailable(12, "clock adjustment"),
        _ => unavailable(5, "file cache limits"),
    }
}

unsafe fn driver_request(name: *const UNICODE_STRING, action: &'static str) -> NTSTATUS {
    let path = match counted(name, false) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if !path.starts_with('\\') || path.ends_with('\\') {
        return STATUS_OBJECT_NAME_INVALID;
    }
    unavailable(10, action)
}

pub unsafe extern "win64" fn NtLoadDriver(name: *const UNICODE_STRING) -> NTSTATUS {
    driver_request(name, "driver load")
}

pub unsafe extern "win64" fn NtUnloadDriver(name: *const UNICODE_STRING) -> NTSTATUS {
    driver_request(name, "driver unload")
}

pub unsafe extern "win64" fn NtCreatePagingFile(
    name: *const UNICODE_STRING,
    minimum: *const i64,
    maximum: *const i64,
    actual: *mut i64,
) -> NTSTATUS {
    match counted(name, false) {
        Ok(path) if path.starts_with('\\') && !path.ends_with('\\') => {}
        Ok(_) => return STATUS_OBJECT_NAME_INVALID,
        Err(e) => return e,
    }
    let (Ok(lo), Ok(hi)) = (read(minimum.cast()), read(maximum.cast())) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if !actual.is_null() && writable(actual.cast(), 8).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let (lo, hi) = (i64::from_le_bytes(lo), i64::from_le_bytes(hi));
    if lo < 0 || hi < lo {
        return STATUS_INVALID_PARAMETER;
    }
    unavailable(15, "paging file creation")
}

// Kernel32 reports FirmwareTypeUnknown. In particular the empty-name,
// all-zero-GUID probe must not consult the host firmware.
unsafe fn firmware_request(
    name: *const UNICODE_STRING,
    buffer: *mut u8,
    length: u32,
    length_out: *mut u32,
) -> NTSTATUS {
    if let Err(e) = counted(name, false) {
        return e;
    }
    if length != 0 && writable(buffer, length as usize).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if !length_out.is_null() && writable(length_out.cast(), 4).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_INVALID_DEVICE_REQUEST
}

pub unsafe extern "win64" fn NtQuerySystemEnvironmentValue(
    name: *const UNICODE_STRING,
    buffer: *mut u16,
    length: u32,
    written: *mut u32,
) -> NTSTATUS {
    firmware_request(name, buffer.cast(), length, written)
}

pub unsafe extern "win64" fn NtQuerySystemEnvironmentValueEx(
    name: *const UNICODE_STRING,
    vendor: *const u8,
    buffer: *mut c_void,
    length: *mut u32,
    attributes: *mut u32,
) -> NTSTATUS {
    if read::<16>(vendor).is_err()
        || (!attributes.is_null() && writable(attributes.cast(), 4).is_err())
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let size = match read(length.cast()).map(u32::from_le_bytes) {
        Ok(size) => size,
        Err(e) => return e,
    };
    firmware_request(name, buffer.cast(), size, length)
}

pub unsafe extern "win64" fn NtDisplayString(text: *const UNICODE_STRING) -> NTSTATUS {
    match counted(text, false) {
        Ok(s) => {
            log::error!("NtDisplayString: {s:?}");
            STATUS_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn NtRaiseHardError(
    error: NTSTATUS,
    count: u32,
    string_mask: u32,
    args: *const usize,
    option: u32,
    response: *mut u32,
) -> NTSTATUS {
    if count > 4 || string_mask >> count != 0 || option > 6 {
        return STATUS_INVALID_PARAMETER;
    }
    if let Err(e) = writable(response.cast(), 4) {
        return e;
    }
    for i in 0..count as usize {
        let value = match read(args.wrapping_add(i).cast()).map(usize::from_le_bytes) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if string_mask & (1 << i) != 0 {
            if let Err(e) = counted(value as *const UNICODE_STRING, false) {
                return e;
            }
        }
    }
    if option == 6 {
        return unavailable(19, "hard error shutdown");
    }
    // No user-mode error server owns a hard-error port. Return an
    // explicit non-interactive result instead of choosing a button.
    log::warn!("ntdll: unhandled guest hard error {error:#x} ({count} arguments, option {option})");
    if let Err(e) = write(response.cast(), &1u32.to_le_bytes()) {
        return e;
    }
    STATUS_NOT_SUPPORTED
}

pub unsafe extern "win64" fn NtSetLdtEntries(
    selector1: u32,
    _low1: u32,
    _high1: u32,
    selector2: u32,
    _low2: u32,
    _high2: u32,
) -> NTSTATUS {
    if (selector1 | selector2) >> 16 != 0 {
        return 0xc000_011au32 as NTSTATUS; // STATUS_INVALID_LDT_DESCRIPTOR
    }
    log::warn!("ntdll: LDT writes are unavailable in native Win64 mode");
    STATUS_NOT_IMPLEMENTED
}

// ETWTRACECONTROLCODE and ETW_TRACE_GUID_INFO_INFORMATION layout from
// System Informer phnt/include/ntwmi.h. These three read-only information
// requests have identical buffer layouts to their Win32 counterparts.
pub unsafe extern "win64" fn NtTraceControl(
    control: u32,
    input: *const c_void,
    input_size: u32,
    output: *mut c_void,
    output_size: u32,
    needed: *mut u32,
) -> NTSTATUS {
    let class = match control {
        21 => 0,  // EtwEnumTraceGuidList
        22 => 1,  // EtwGetTraceGuidInfo
        32 => 12, // EtwEnumTraceGroupList
        0 | 47.. => return STATUS_INVALID_PARAMETER,
        _ => {
            log::warn!("ntdll: unsupported guest trace operation {control}");
            return STATUS_NOT_SUPPORTED;
        }
    };
    if input_size != if class == 1 { 16 } else { 0 } {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if memory::inaccessible(input as usize, input_size as usize, false).is_some()
        || memory::inaccessible(output as usize, output_size as usize, true).is_some()
        || writable(needed.cast(), 4).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    match crate::advapi32::EnumerateTraceGuidsEx(
        class,
        input.cast(),
        input_size,
        output.cast(),
        output_size,
        needed,
    ) {
        0 => STATUS_SUCCESS,
        122 => super::STATUS_BUFFER_TOO_SMALL,
        4200 => 0xc000_0295u32 as NTSTATUS,
        code => super::user_security::ntstatus(code),
    }
}

pub unsafe extern "win64" fn NtWorkerFactoryWorkerReady(handle: HANDLE) -> NTSTATUS {
    // The in-process thread pool exposes no native worker-factory objects.
    // A thread or a completion port is not itself a worker-factory handle.
    if handle == handles::CURRENT_PROCESS || handle == handles::CURRENT_THREAD {
        return STATUS_OBJECT_TYPE_MISMATCH;
    }
    match handles::get(handle) {
        None => STATUS_INVALID_HANDLE,
        Some(obj) if obj.type_name() != "TpWorkerFactory" => STATUS_OBJECT_TYPE_MISMATCH,
        Some(_) => {
            log::warn!("ntdll: native worker factory dispatch is unavailable");
            STATUS_NOT_SUPPORTED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn execution_state_round_trips_on_unaligned_output() {
        unsafe {
            let mut buffer = [0xccu8; 6];
            let out = buffer.as_mut_ptr().add(1).cast();
            assert_eq!(
                NtSetThreadExecutionState(0x8000_0001, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(NtSetThreadExecutionState(0x8000_0001, out), 0);
            let old = out.read_unaligned();
            assert_eq!(
                NtSetThreadExecutionState(0x40, out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out.read_unaligned(), old);
            assert_eq!(NtPowerInformation(16, null(), 0, out.cast(), 4), 0);
            assert_ne!(out.read_unaligned() & 1, 0);
            assert_eq!(
                NtSetThreadExecutionState(0x8000_0004, out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out.read_unaligned() & 1, 1);
            assert_eq!(NtSetThreadExecutionState(0x8000_0040, out), 0);
            assert_eq!(out.read_unaligned(), 0x8000_0001);
            assert_eq!(NtSetThreadExecutionState(old, out), 0);
            assert_eq!(out.read_unaligned(), 0x8000_0040);
            assert_eq!([buffer[0], buffer[5]], [0xcc; 2]);
        }
    }

    #[test]
    fn trace_queries_share_the_user_mode_provider_lifetime() {
        unsafe {
            let guid = [0xb7u8; 16];
            let mut handle = 0;
            let mut length = 13;
            let mut storage = [0x55u8; 26];
            let input = guid.as_ptr().cast();
            let out = storage.as_mut_ptr().add(1).cast();
            assert_eq!(
                crate::advapi32::EventRegister(guid.as_ptr(), null(), null_mut(), &mut handle),
                0
            );
            assert_eq!(
                NtTraceControl(22, input, 15, out, 0, &mut length),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(length, 13);
            assert_eq!(
                NtTraceControl(22, input, 16, out, 23, &mut length),
                super::super::STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(length, 24);
            assert_eq!(storage, [0x55; 26]);
            assert_eq!(NtTraceControl(22, input, 16, out, length, &mut length), 0);
            assert_eq!(out.cast::<u32>().read_unaligned(), 1);
            assert_eq!([storage[0], storage[25]], [0x55; 2]);
            assert_eq!(crate::advapi32::EventUnregister(handle), 0);
            assert_eq!(
                NtTraceControl(22, input, 16, out, length, &mut length),
                0xc000_0295u32 as NTSTATUS
            );
        }
    }

    #[test]
    fn controls_reject_unavailable_services_and_bad_arguments() {
        unsafe {
            let mut response = 0x1234;
            assert_eq!(
                NtRaiseHardError(-1, 5, 0, null(), 0, &mut response),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtRaiseHardError(-1, 1, 1, null(), 0, &mut response),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(response, 0x1234);
            assert_eq!(
                NtRaiseHardError(-1, 0, 0, null(), 0, &mut response),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(response, 1);
            assert_eq!(NtSetSystemTime(&-1, null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(
                NtSetSystemInformation(21, null(), 48),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(NtSetIntervalProfile(1, 24), STATUS_INVALID_PARAMETER);
            assert_eq!(NtShutdownSystem(3), STATUS_INVALID_PARAMETER);
            assert_eq!(NtInitiatePowerAction(0, 0, 0, 0), STATUS_INVALID_PARAMETER);
            assert_eq!(NtShutdownSystem(2), STATUS_PRIVILEGE_NOT_HELD);
            assert_eq!(
                NtWorkerFactoryWorkerReady(null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtWorkerFactoryWorkerReady(handles::CURRENT_THREAD),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(NtSetLdtEntries(0, 0, 0, 0, 0, 0), STATUS_NOT_IMPLEMENTED);
        }
    }
}
