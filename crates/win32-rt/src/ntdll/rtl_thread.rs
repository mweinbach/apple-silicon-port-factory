//! Thread state and process queries from Wine 12.0-rc2 dlls/ntdll/
//! {thread,process,error,version}.c and include/winternl.h.
//! Copyright 1996-1998 Marcus Meissner, 1996, 1997, 2000, 2003, 2018
//! Alexandre Julliard, 1998 Patrik Stridvall, 1998 and 2003 Andreas Mohr,
//! 2002 Andriy Palamarchuk, 2010 André Hentschel.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{RtlNtStatusToDosError, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS};
use crate::kernel32::{process, sysinfo, threads};
use crate::types::{HANDLE, NTSTATUS};
use crate::{handles, teb, thread};
use std::ffi::c_void;
use std::sync::atomic::Ordering;

// All entry points below share the same state as their Win32 counterparts.
pub use super::RtlSetLastWin32Error as RtlRestoreLastWin32Error;
pub use crate::kernel32::{
    memory::GetProcessHeaps as RtlGetProcessHeaps,
    process::{
        DecodePointer as RtlDecodePointer, DecodeSystemPointer as RtlDecodeSystemPointer,
        EncodePointer as RtlEncodePointer, EncodeSystemPointer as RtlEncodeSystemPointer,
    },
    threads::GetCurrentProcessorNumberEx as RtlGetCurrentProcessorNumberEx,
};

// Offsets in the guest x64 TEB and TEB_ACTIVE_FRAME, never the host TLS.
const HARD_ERROR_MODE: usize = 0x16b0;
const ACTIVE_FRAME: usize = 0x17c0;
const FRAME_PREVIOUS: usize = 8;
const STATUS_INVALID_PARAMETER_1: NTSTATUS = 0xc000_00efu32 as i32;

pub unsafe extern "win64" fn RtlGetLastNtStatus() -> NTSTATUS {
    teb::last_status() as NTSTATUS
}

pub unsafe extern "win64" fn RtlSetLastWin32ErrorAndNtStatusFromNtStatus(status: NTSTATUS) {
    teb::set_last_error(RtlNtStatusToDosError(status));
}

pub unsafe extern "win64" fn RtlGetThreadErrorMode() -> u32 {
    teb::field(teb::current(), HARD_ERROR_MODE)
}

pub unsafe extern "win64" fn RtlSetThreadErrorMode(mode: u32, old: *mut u32) -> NTSTATUS {
    if mode & !0x70 != 0 {
        return STATUS_INVALID_PARAMETER_1;
    }
    if !old.is_null() {
        old.write_unaligned(RtlGetThreadErrorMode());
    }
    teb::set_field(teb::current(), HARD_ERROR_MODE, mode);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlGetNtGlobalFlags() -> u32 {
    teb::field(teb::peb(), teb::peb_off::NT_GLOBAL_FLAG)
}

pub unsafe extern "win64" fn RtlGetFrame() -> *mut u8 {
    teb::field(teb::current(), ACTIVE_FRAME)
}

pub unsafe extern "win64" fn RtlPushFrame(frame: *mut u8) {
    if !frame.is_null() {
        frame
            .add(FRAME_PREVIOUS)
            .cast::<*mut u8>()
            .write_unaligned(RtlGetFrame());
        teb::set_field(teb::current(), ACTIVE_FRAME, frame);
    }
}

pub unsafe extern "win64" fn RtlPopFrame(frame: *const u8) {
    if !frame.is_null() {
        let previous = frame.add(FRAME_PREVIOUS).cast::<*mut u8>().read_unaligned();
        teb::set_field(teb::current(), ACTIVE_FRAME, previous);
    }
}

pub unsafe extern "win64" fn RtlIsCurrentThread(handle: HANDLE) -> u8 {
    (handle == handles::CURRENT_THREAD
        || threads::thread_obj(handle)
            .is_some_and(|obj| obj.tid.load(Ordering::Relaxed) as u32 == teb::thread_id()))
        as u8
}

pub unsafe extern "win64" fn RtlIsCurrentProcess(handle: HANDLE) -> u8 {
    (handle == handles::CURRENT_PROCESS || handles::get_as::<process::ProcessObj>(handle).is_some())
        as u8
}

pub unsafe extern "win64" fn RtlGetNtProductType(out: *mut u32) -> u8 {
    if !out.is_null() {
        out.write_unaligned(super::VER_NT_WORKSTATION as u32);
    }
    1
}

pub unsafe extern "win64" fn RtlGetProductInfo(
    major: u32,
    minor: u32,
    sp_major: u32,
    sp_minor: u32,
    out: *mut u32,
) -> u8 {
    (sysinfo::GetProductInfo(major, minor, sp_major, sp_minor, out) != 0) as u8
}

// Share allocation, guest callback dispatch and per-fiber values with
// kernel32. Native calls return NTSTATUS instead of modifying LastError.
pub unsafe extern "win64" fn RtlFlsAlloc(
    callback: Option<thread::FlsCallback>,
    out: *mut u32,
) -> NTSTATUS {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let index = thread::fls_alloc(callback);
    if index == thread::FLS_OUT_OF_INDEXES {
        return STATUS_NO_MEMORY;
    }
    out.write_unaligned(index);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlFlsFree(index: u32) -> NTSTATUS {
    if thread::fls_free(index) {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_PARAMETER
    }
}

pub unsafe extern "win64" fn RtlFlsGetValue(index: u32, out: *mut *mut c_void) -> NTSTATUS {
    if !thread::fls_valid(index) || out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(thread::fls_get(index) as *mut c_void);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlFlsSetValue(index: u32, value: *mut c_void) -> NTSTATUS {
    if !thread::fls_valid(index) {
        return STATUS_INVALID_PARAMETER;
    }
    thread::fls_set(index, value as usize);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::err;
    use std::ptr::null_mut;

    #[test]
    fn native_and_win32_error_modes_are_per_thread_and_reject_extra_bits() {
        unsafe {
            let original = RtlGetThreadErrorMode();
            let process_mode = process::GetErrorMode();
            let last = teb::last_error();
            let mut odd = [0xcdu8; 6];
            let old = odd.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(RtlSetThreadErrorMode(0x50, old), STATUS_SUCCESS);
            assert_eq!(old.read_unaligned(), original);
            assert_eq!(process::GetThreadErrorMode(), 0x8001);
            assert_ne!(process::SetThreadErrorMode(2, old), 0);
            assert_eq!(old.read_unaligned(), 0x8001);
            assert_eq!(RtlGetThreadErrorMode(), 0x20);
            assert_eq!(RtlSetThreadErrorMode(1, old), STATUS_INVALID_PARAMETER_1);
            assert_eq!(process::SetThreadErrorMode(4, old), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(old.read_unaligned(), 0x8001);
            assert_eq!((odd[0], odd[5]), (0xcd, 0xcd));
            assert_eq!(process::GetErrorMode(), process_mode);
            std::thread::spawn(|| {
                assert_eq!(RtlSetThreadErrorMode(0x70, null_mut()), STATUS_SUCCESS);
                assert_eq!(process::GetThreadErrorMode(), 0x8003);
            })
            .join()
            .unwrap();
            assert_eq!(RtlGetThreadErrorMode(), 0x20);
            RtlSetThreadErrorMode(original, null_mut());
            teb::set_last_error(last);
        }
    }

    #[test]
    fn thread_error_and_active_frame_state_live_in_the_guest_teb() {
        unsafe {
            let saved = (teb::last_error(), teb::last_status());
            RtlSetLastWin32ErrorAndNtStatusFromNtStatus(STATUS_INVALID_PARAMETER);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            RtlRestoreLastWin32Error(17);
            assert_eq!(teb::last_error(), 17);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);
            teb::set_last_status(saved.1);
            teb::set_last_error(saved.0);

            let original = RtlGetFrame();
            let mut data = [0xcdu8; 50];
            let first = data.as_mut_ptr().add(1);
            let second = first.add(24);
            RtlPushFrame(first);
            RtlPushFrame(second);
            assert_eq!(RtlGetFrame(), second);
            assert_eq!(second.add(8).cast::<*mut u8>().read_unaligned(), first);
            RtlPopFrame(second);
            assert_eq!(RtlGetFrame(), first);
            RtlPopFrame(first);
            assert_eq!(RtlGetFrame(), original);
            assert!(data[..9].iter().all(|&b| b == 0xcd));
            assert!(data[41..].iter().all(|&b| b == 0xcd));
        }
    }

    #[test]
    fn native_fls_uses_the_win32_slots_and_preserves_last_error() {
        unsafe {
            let last = teb::last_error();
            let mut index = u32::MAX;
            let mut fields = [0xcdu8; 10];
            let output = fields.as_mut_ptr().add(1).cast::<*mut c_void>();
            let p = fields.as_mut_ptr().cast::<c_void>();
            assert_eq!(RtlFlsAlloc(None, &mut index), STATUS_SUCCESS);
            assert_eq!(RtlFlsGetValue(index, output), STATUS_SUCCESS);
            assert!(output.read_unaligned().is_null());
            assert_ne!(threads::FlsSetValue(index, p), 0);
            assert_eq!(RtlFlsGetValue(index, output), STATUS_SUCCESS);
            assert_eq!(output.read_unaligned(), p);
            assert_eq!(RtlFlsSetValue(index, null_mut()), STATUS_SUCCESS);
            assert!(threads::FlsGetValue2(index).is_null());
            assert_eq!(RtlFlsFree(index), STATUS_SUCCESS);
            assert_eq!(RtlFlsFree(index), STATUS_INVALID_PARAMETER);
            assert_eq!(RtlFlsGetValue(index, output), STATUS_INVALID_PARAMETER);
            assert_eq!(output.read_unaligned(), p);
            assert_eq!((fields[0], fields[9]), (0xcd, 0xcd));
            assert_eq!(teb::last_error(), last);
        }
    }

    #[test]
    fn identity_and_version_queries_agree_with_kernel32() {
        unsafe {
            assert_eq!(RtlIsCurrentThread(threads::GetCurrentThread()), 1);
            assert_eq!(RtlIsCurrentProcess(process::GetCurrentProcess()), 1);
            assert_eq!(RtlIsCurrentThread(process::GetCurrentProcess()), 0);
            assert_eq!(RtlIsCurrentProcess(null_mut()), 0);
            let mut product = 42;
            assert_eq!(RtlGetProductInfo(5, 1, 0, 0, &mut product), 0);
            assert_eq!(product, 0);
            assert_eq!(RtlGetProductInfo(10, 0, 0, 0, &mut product), 1);
            assert_eq!(product, 0x30);
            assert_eq!(RtlGetNtProductType(&mut product), 1);
            assert_eq!(product, 1);
            let p = (&mut product as *mut u32).cast();
            assert_eq!(RtlDecodePointer(process::EncodePointer(p)), p);
            assert_eq!(process::DecodeSystemPointer(RtlEncodeSystemPointer(p)), p);
        }
    }
}
