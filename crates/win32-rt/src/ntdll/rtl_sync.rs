//! NT views of the same condition variables, locks, lists, barriers and
//! run-once objects used by kernel32. Status handling adapted from Wine
//! 12.0-rc2 dlls/ntdll/sync.c and dlls/ntdll/tests/sync.c.
//! Copyright 1996-1998 Marcus Meissner, 1997-1999 Alexandre Julliard,
//! 1999-2000 Juergen Schmied, 2003 Eric Pouech and 2020 Zebediah Figura.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    nt_timeout_to_duration, STATUS_INVALID_PARAMETER, STATUS_SUCCESS, STATUS_TIMEOUT,
    STATUS_UNSUCCESSFUL,
};
use crate::sync::{self, CriticalSection, SListHeader};
use crate::{
    teb,
    types::{err, BOOL, INFINITE, NTSTATUS},
};
use std::ffi::c_void;

const STATUS_PENDING: NTSTATUS = 0x103;

// The remaining acquisitions, releases and the interlocked list operations
// have identical layout and calling convention at both export points.
pub use crate::sync::{
    InitOnceInitialize as RtlRunOnceInitialize,
    InitializeConditionVariable as RtlInitializeConditionVariable,
    InitializeSListHead as RtlInitializeSListHead,
    InterlockedFlushSList as RtlInterlockedFlushSList,
    InterlockedPopEntrySList as RtlInterlockedPopEntrySList,
    InterlockedPushEntrySList as RtlInterlockedPushEntrySList,
    InterlockedPushListSList as RtlInterlockedPushListSList,
    InterlockedPushListSListEx as RtlInterlockedPushListSListEx,
    QueryDepthSList as RtlQueryDepthSList,
    SetCriticalSectionSpinCount as RtlSetCriticalSectionSpinCount,
    TryAcquireSRWLockExclusive as RtlTryAcquireSRWLockExclusive,
    TryAcquireSRWLockShared as RtlTryAcquireSRWLockShared,
    WakeAllConditionVariable as RtlWakeAllConditionVariable, WakeByAddressAll as RtlWakeAddressAll,
    WakeByAddressSingle as RtlWakeAddressSingle, WakeConditionVariable as RtlWakeConditionVariable,
};

pub unsafe extern "win64" fn RtlFirstEntrySList(head: *const SListHeader) -> *mut c_void {
    if head.is_null() {
        return std::ptr::null_mut();
    }
    sync::first_entry_slist(head)
}

pub unsafe extern "win64" fn RtlIsCriticalSectionLocked(cs: *const CriticalSection) -> BOOL {
    sync::is_cs_locked(cs) as BOOL
}

pub unsafe extern "win64" fn RtlInitializeCriticalSectionEx(
    cs: *mut CriticalSection,
    spin: u32,
    flags: u32,
) -> NTSTATUS {
    if cs.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if sync::InitializeCriticalSectionEx(cs, spin, flags) != 0 {
        STATUS_SUCCESS
    } else {
        STATUS_UNSUCCESSFUL
    }
}

pub unsafe extern "win64" fn RtlInitBarrier(
    barrier: *mut c_void,
    threads: i32,
    spin_count: i32,
) -> NTSTATUS {
    sync::init_barrier(barrier, threads, spin_count)
}

pub unsafe extern "win64" fn RtlBarrier(barrier: *mut c_void, flags: u32) -> u8 {
    sync::enter_barrier(barrier, flags)
}

pub unsafe extern "win64" fn RtlDeleteBarrier(barrier: *mut c_void) {
    sync::DeleteSynchronizationBarrier(barrier);
}

// Native status-returning APIs must not leak the Win32 wrapper's LastError.
fn nt_result(f: impl FnOnce() -> BOOL) -> NTSTATUS {
    let saved = teb::last_error();
    let status = if f() != 0 {
        STATUS_SUCCESS
    } else {
        match teb::last_error() {
            err::ERROR_TIMEOUT => STATUS_TIMEOUT,
            err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
            _ => STATUS_UNSUCCESSFUL,
        }
    };
    teb::set_last_error(saved);
    status
}

unsafe fn nt_wait(timeout: *const i64, mut wait: impl FnMut(u32) -> BOOL) -> NTSTATUS {
    let mut remaining = match nt_timeout_to_duration(timeout) {
        None => return nt_result(|| wait(INFINITE)),
        Some(d) => d.as_nanos().div_ceil(1_000_000),
    };
    // Round up to the host primitive's millisecond granularity. A finite
    // interval of exactly 0xffffffff ms must not become the infinite sentinel.
    loop {
        let ms = remaining.min((INFINITE - 1) as u128) as u32;
        let status = nt_result(|| wait(ms));
        remaining -= ms as u128;
        if status != STATUS_TIMEOUT || remaining == 0 {
            return status;
        }
    }
}

pub unsafe extern "win64" fn RtlWaitOnAddress(
    addr: *const c_void,
    cmp: *const c_void,
    size: usize,
    timeout: *const i64,
) -> NTSTATUS {
    if !matches!(size, 1 | 2 | 4 | 8) || addr.is_null() || cmp.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    nt_wait(timeout, |ms| {
        sync::WaitOnAddress(addr.cast_mut(), cmp, size, ms)
    })
}

pub unsafe extern "win64" fn RtlSleepConditionVariableCS(
    cv: *mut c_void,
    cs: *mut CriticalSection,
    timeout: *const i64,
) -> NTSTATUS {
    if cv.is_null() || cs.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    nt_wait(timeout, |ms| sync::SleepConditionVariableCS(cv, cs, ms))
}

pub unsafe extern "win64" fn RtlSleepConditionVariableSRW(
    cv: *mut c_void,
    lock: *mut c_void,
    timeout: *const i64,
    flags: u32,
) -> NTSTATUS {
    if cv.is_null() || lock.is_null() || flags & !1 != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    nt_wait(timeout, |ms| {
        sync::SleepConditionVariableSRW(cv, lock, ms, flags)
    })
}

pub unsafe extern "win64" fn RtlRunOnceBeginInitialize(
    once: *mut c_void,
    flags: u32,
    context: *mut *mut c_void,
) -> NTSTATUS {
    let mut pending = 0;
    let status = nt_result(|| sync::InitOnceBeginInitialize(once, flags, &mut pending, context));
    if status == STATUS_SUCCESS && pending != 0 {
        STATUS_PENDING
    } else {
        status
    }
}

pub unsafe extern "win64" fn RtlRunOnceComplete(
    once: *mut c_void,
    flags: u32,
    context: *mut c_void,
) -> NTSTATUS {
    const ASYNC: u32 = 2;
    const FAILED: u32 = 4;
    if once.is_null()
        || context as usize & 3 != 0
        || flags & !(ASYNC | FAILED) != 0
        || (flags & FAILED != 0 && (flags & ASYNC != 0 || !context.is_null()))
    {
        return STATUS_INVALID_PARAMETER;
    }
    // The NT interface distinguishes a missing initialization from mixed
    // synchronous/asynchronous use. The Win32 API collapses both errors.
    let flags = match sync::init_once_state(once) {
        0 | 2 => return STATUS_UNSUCCESSFUL,
        3 if flags & ASYNC == 0 => return STATUS_INVALID_PARAMETER,
        1 => flags & !ASYNC,
        _ => flags,
    };
    nt_result(|| sync::InitOnceComplete(once, flags, context))
}

pub unsafe extern "win64" fn RtlRunOnceExecuteOnce(
    once: *mut c_void,
    callback: usize,
    parameter: *mut c_void,
    context: *mut *mut c_void,
) -> NTSTATUS {
    if callback == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let status = RtlRunOnceBeginInitialize(once, 0, context);
    if status != STATUS_PENDING {
        return status;
    }
    // Unlike the Win32 wrapper, NT passes through the caller's optional
    // context pointer, including a literal NULL, to the guest callback.
    if crate::call_guest8(
        callback,
        once as u64,
        parameter as u64,
        context as u64,
        0,
        0,
        0,
        0,
        0,
    ) as u32
        == 0
    {
        RtlRunOnceComplete(once, 4, std::ptr::null_mut());
        return STATUS_UNSUCCESSFUL;
    }
    let value = if context.is_null() {
        std::ptr::null_mut()
    } else {
        context.read_unaligned()
    };
    RtlRunOnceComplete(once, 0, value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn rtl_list_and_win32_header_are_interchangeable() {
        #[repr(align(16))]
        struct Entry([usize; 2]);
        unsafe {
            let mut raw = [0u8; 17];
            let h = raw.as_mut_ptr().add(1).cast::<SListHeader>();
            let mut a = Entry([0; 2]);
            let mut b = Entry([0; 2]);
            let pa = a.0.as_mut_ptr().cast::<*mut c_void>();
            let pb = b.0.as_mut_ptr().cast::<*mut c_void>();
            RtlInitializeSListHead(h);
            assert!(RtlFirstEntrySList(h).is_null());
            assert!(RtlInterlockedPushEntrySList(h, pa).is_null());
            assert_eq!(sync::InterlockedPushEntrySList(h, pb), pa.cast());
            assert_eq!(RtlFirstEntrySList(h), pb.cast());
            assert_eq!(RtlQueryDepthSList(h), 2);
            assert_eq!(RtlInterlockedPopEntrySList(h), pb.cast());
            assert_eq!(RtlInterlockedFlushSList(h), pa.cast());
            assert_eq!(RtlQueryDepthSList(h), 0);
        }
    }

    #[test]
    fn native_waits_and_barrier_statuses() {
        unsafe {
            let mut barrier = [0u8; 33];
            let p = barrier.as_mut_ptr().add(1).cast();
            assert_eq!(RtlInitBarrier(null_mut(), 1, 0), STATUS_INVALID_PARAMETER);
            assert_eq!(RtlInitBarrier(p, 1, 0), STATUS_SUCCESS);
            assert_eq!(RtlBarrier(p, 0), 1);
            assert_eq!(RtlBarrier(p, 0x10000), 1);
            RtlDeleteBarrier(p);
            let a = 1u32;
            let b = 2u32;
            let addr = (&a as *const u32).cast();
            let cmp = (&b as *const u32).cast();
            let saved = teb::last_error();
            teb::set_last_error(0x1234);
            assert_eq!(
                RtlWaitOnAddress(addr, cmp, 3, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlWaitOnAddress(addr, cmp, 4, null()), STATUS_SUCCESS);
            assert_eq!(RtlWaitOnAddress(addr, addr, 4, &0), STATUS_TIMEOUT);
            assert_eq!(teb::last_error(), 0x1234);
            teb::set_last_error(saved);
        }
    }

    #[test]
    fn critical_section_wait_restores_ownership_and_spin_count() {
        unsafe {
            let mut storage = [0u8; 41];
            let cs = storage.as_mut_ptr().add(1).cast::<CriticalSection>();
            assert_eq!(RtlInitializeCriticalSectionEx(cs, 12, 0), STATUS_SUCCESS);
            assert_eq!(RtlSetCriticalSectionSpinCount(cs, 23), 12);
            assert_eq!(RtlIsCriticalSectionLocked(cs), 0);
            assert_eq!(super::super::RtlEnterCriticalSection(cs), STATUS_SUCCESS);
            let mut cv = 0usize;
            let cv = (&mut cv as *mut usize).cast();
            RtlInitializeConditionVariable(cv);
            assert_eq!(RtlSleepConditionVariableCS(cv, cs, &0), STATUS_TIMEOUT);
            assert_eq!(RtlIsCriticalSectionLocked(cs), 1);
            assert_eq!(super::super::RtlLeaveCriticalSection(cs), STATUS_SUCCESS);
            assert_eq!(RtlIsCriticalSectionLocked(cs), 0);
            assert_eq!(super::super::RtlDeleteCriticalSection(cs), STATUS_SUCCESS);
        }
    }

    #[test]
    fn once_pending_failure_retry_and_context() {
        unsafe {
            let mut buf = [0u8; 9];
            let p = buf.as_mut_ptr().add(1).cast();
            RtlRunOnceInitialize(p);
            let mut ctx = null_mut();
            assert_eq!(
                RtlRunOnceBeginInitialize(p, 1, &mut ctx),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(
                RtlRunOnceBeginInitialize(p, 3, &mut ctx),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlRunOnceBeginInitialize(p, 0, &mut ctx), STATUS_PENDING);
            assert_eq!(RtlRunOnceComplete(p, 4, null_mut()), STATUS_SUCCESS);
            assert_eq!(RtlRunOnceBeginInitialize(p, 0, &mut ctx), STATUS_PENDING);
            assert_eq!(
                RtlRunOnceComplete(p, 0, 42usize as *mut c_void),
                STATUS_INVALID_PARAMETER
            );
            let expected = 0x1000usize as *mut c_void;
            assert_eq!(RtlRunOnceComplete(p, 0, expected), STATUS_SUCCESS);
            assert_eq!(RtlRunOnceBeginInitialize(p, 1, &mut ctx), STATUS_SUCCESS);
            assert_eq!(ctx, expected);
            assert_eq!(RtlRunOnceComplete(p, 0, expected), STATUS_UNSUCCESSFUL);
            RtlRunOnceInitialize(p);
            assert_eq!(RtlRunOnceBeginInitialize(p, 2, null_mut()), STATUS_PENDING);
            assert_eq!(
                RtlRunOnceBeginInitialize(p, 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlRunOnceComplete(p, 0, expected), STATUS_INVALID_PARAMETER);
            assert_eq!(RtlRunOnceComplete(p, 2, expected), STATUS_SUCCESS);
        }
    }
}
