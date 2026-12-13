//! Native TP calls on the Win32 runtime's shared scheduler, timers, waits and
//! cleanup groups. Both APIs share object references and callback instances.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/{threadpool.c,tests/threadpool.c}
//! and include/{winnt.h,winternl.h}. Copyright 2006 Robert Shearman,
//! 2014-2016 Sebastian Lackner. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::kernel32::{
    memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes},
    threadpool::{self as tp, TpIo, TpTimer, TpWait, TpWork},
};
use crate::teb;
use crate::types::{err, BOOL, FALSE, FILETIME, HANDLE, NTSTATUS};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

// These signatures are identical, including full-width HANDLEs. The shared
// handlers pin typed objects before access, retire each public reference
// exactly once and defer actions on the current callback instance.
pub use crate::kernel32::module::FreeLibraryWhenCallbackReturns as TpCallbackUnloadDllOnCompletion;
pub use tp::{
    CancelThreadpoolIo as TpCancelAsyncIoOperation, CloseThreadpool as TpReleasePool,
    CloseThreadpoolCleanupGroup as TpReleaseCleanupGroup,
    CloseThreadpoolCleanupGroupMembers as TpReleaseCleanupGroupMembers,
    CloseThreadpoolIo as TpReleaseIoCompletion, CloseThreadpoolTimer as TpReleaseTimer,
    CloseThreadpoolWait as TpReleaseWait, CloseThreadpoolWork as TpReleaseWork,
    DisassociateCurrentThreadFromCallback as TpDisassociateCallback,
    IsThreadpoolTimerSet as TpIsTimerSet,
    LeaveCriticalSectionWhenCallbackReturns as TpCallbackLeaveCriticalSectionOnCompletion,
    ReleaseMutexWhenCallbackReturns as TpCallbackReleaseMutexOnCompletion,
    ReleaseSemaphoreWhenCallbackReturns as TpCallbackReleaseSemaphoreOnCompletion,
    SetEventWhenCallbackReturns as TpCallbackSetEventOnCompletion,
    SetThreadpoolThreadMaximum as TpSetPoolMaxThreads,
    StartThreadpoolIo as TpStartAsyncIoOperation, SubmitThreadpoolWork as TpPostWork,
    WaitForThreadpoolIoCallbacks as TpWaitForIoCompletion,
    WaitForThreadpoolTimerCallbacks as TpWaitForTimer,
    WaitForThreadpoolWaitCallbacks as TpWaitForWait,
    WaitForThreadpoolWorkCallbacks as TpWaitForWork,
};

// The fourth argument is a callback-local IO_STATUS_BLOCK, followed by
// the TP_IO. Win32 callbacks instead receive a DOS error and a byte count.
type IoCallback = unsafe extern "win64" fn(HANDLE, HANDLE, HANDLE, *mut u8, *mut TpIo);
type WorkCallback = unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void);
type WaitCallback = unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, u32);
type SimpleCallback = unsafe extern "win64" fn(*mut c_void, *mut c_void);

unsafe fn read<const N: usize>(address: *const u8) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    (guest_io_accessible(address as usize, N, false)
        && read_guest_io_bytes(address, &mut bytes).is_ok())
    .then_some(bytes)
}

// V1 and V3 share a 60-byte prefix on Win64. The next DWORD is V1 padding
// or V3 CallbackPriority. The shared constructors synchronously consume
// this prefix. Neither version needs a read past the V1 allocation.
unsafe fn with_environment(
    env: *const c_void,
    submit: impl FnOnce(*mut c_void) -> NTSTATUS,
) -> NTSTATUS {
    if env.is_null() {
        return submit(null_mut());
    }
    let Some(mut raw) = read::<64>(env.cast()) else {
        return STATUS_INVALID_PARAMETER;
    };
    match u32::from_le_bytes(raw[..4].try_into().unwrap()) {
        1 => {}
        3 if u32::from_le_bytes(raw[60..64].try_into().unwrap()) <= 2 => {}
        _ => return STATUS_INVALID_PARAMETER,
    }
    // RaceDll, FinalizationCallback and LongFunction are captured by the
    // shared constructors. Activation contexts and Persistent are unsupported.
    let flags = u32::from_le_bytes(raw[56..60].try_into().unwrap());
    if raw[40..48].iter().any(|&b| b != 0) || flags & !1 != 0 {
        return STATUS_NOT_SUPPORTED;
    }
    let pool = usize::from_le_bytes(raw[8..16].try_into().unwrap()) as *mut c_void;
    let _pool = if pool.is_null() {
        None
    } else {
        let Some(guard) = tp::pin_pool(pool) else {
            return STATUS_INVALID_HANDLE;
        };
        Some(guard)
    };
    let group = usize::from_le_bytes(raw[16..24].try_into().unwrap()) as *mut c_void;
    let _group = if group.is_null() {
        None
    } else {
        let Some(guard) = tp::pin_cleanup_group(group) else {
            return STATUS_INVALID_HANDLE;
        };
        Some(guard)
    };
    submit(raw.as_mut_ptr().cast())
}

// A pool or group may close during membership acquisition. Preserve the
// corresponding NT failure without exposing the Win32 helper's LastError.
fn nt_status(action: impl FnOnce() -> bool) -> NTSTATUS {
    let saved = teb::last_error();
    teb::set_last_error(0);
    let status = if action() {
        STATUS_SUCCESS
    } else {
        match teb::last_error() {
            err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
            err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
            err::ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
            0 | err::ERROR_NOT_ENOUGH_MEMORY | err::ERROR_OUTOFMEMORY => STATUS_NO_MEMORY,
            _ => STATUS_UNSUCCESSFUL,
        }
    };
    teb::set_last_error(saved);
    status
}

unsafe fn allocate<T>(
    out: *mut *mut T,
    release: unsafe extern "win64" fn(*mut T),
    create: impl FnOnce() -> *mut T,
) -> NTSTATUS {
    let writable = || guest_io_accessible(out as usize, size_of::<*mut T>(), true);
    if !writable() {
        return STATUS_INVALID_PARAMETER;
    }
    nt_status(|| {
        let object = create();
        if object.is_null() {
            return false;
        }
        // Guest pages may require a staging copy on a 16 KiB host. If
        // publication fails, retire this object through its own handler.
        if !writable()
            || write_guest_io_bytes(out.cast(), &(object as usize).to_le_bytes()).is_err()
        {
            release(object);
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return false;
        }
        true
    })
}

pub unsafe extern "win64" fn TpAllocPool(out: *mut HANDLE, reserved: HANDLE) -> NTSTATUS {
    allocate(out, TpReleasePool, || tp::CreateThreadpool(reserved))
}

pub unsafe extern "win64" fn TpSetPoolMinThreads(pool: HANDLE, minimum: u32) -> BOOL {
    let saved = teb::last_error();
    let ok = tp::SetThreadpoolThreadMinimum(pool, minimum);
    teb::set_last_error(saved);
    ok
}

pub unsafe extern "win64" fn TpSetPoolStackInformation(pool: HANDLE, info: *mut usize) -> NTSTATUS {
    tp::pool_stack_info(pool, info, true)
}

pub unsafe extern "win64" fn TpQueryPoolStackInformation(
    pool: HANDLE,
    info: *mut usize,
) -> NTSTATUS {
    tp::pool_stack_info(pool, info, false)
}

pub unsafe extern "win64" fn TpCallbackMayRunLong(instance: HANDLE) -> NTSTATUS {
    tp::callback_may_run_long(instance)
}

pub unsafe extern "win64" fn TpAllocIoCompletion(
    out: *mut *mut TpIo,
    handle: HANDLE,
    callback: Option<IoCallback>,
    context: HANDLE,
    env: *const c_void,
) -> NTSTATUS {
    let Some(callback) = callback else {
        return STATUS_INVALID_PARAMETER;
    };
    let file = match super::scatter::completion_file(handle) {
        Ok(file) => file,
        Err(status) => return status,
    };
    with_environment(env, |env| {
        allocate(out, TpReleaseIoCompletion, || {
            tp::create_native_io(file.completion_binding(), callback as usize, context, env)
        })
    })
}

pub unsafe extern "win64" fn TpAllocWork(
    out: *mut *mut TpWork,
    callback: Option<WorkCallback>,
    context: *mut c_void,
    env: *const c_void,
) -> NTSTATUS {
    let Some(callback) = callback else {
        return STATUS_INVALID_PARAMETER;
    };
    with_environment(env, |env| {
        allocate(out, TpReleaseWork, || {
            tp::CreateThreadpoolWork(callback, context, env)
        })
    })
}

pub unsafe extern "win64" fn TpSimpleTryPost(
    callback: Option<SimpleCallback>,
    context: *mut c_void,
    env: *const c_void,
) -> NTSTATUS {
    let Some(callback) = callback else {
        return STATUS_INVALID_PARAMETER;
    };
    with_environment(env, |env| {
        nt_status(|| tp::TrySubmitThreadpoolCallback(callback, context, env) != FALSE)
    })
}

pub unsafe extern "win64" fn TpAllocTimer(
    out: *mut *mut TpTimer,
    callback: Option<WorkCallback>,
    context: *mut c_void,
    env: *const c_void,
) -> NTSTATUS {
    let Some(callback) = callback else {
        return STATUS_INVALID_PARAMETER;
    };
    with_environment(env, |env| {
        allocate(out, TpReleaseTimer, || {
            tp::CreateThreadpoolTimer(callback, context, env)
        })
    })
}

// LARGE_INTEGER and FILETIME carry the same 100 ns units and sign convention.
// Keep a null pointer (disarm) distinct from a non-null zero (immediate).
unsafe fn deadline(time: *const i64) -> Result<Option<FILETIME>, ()> {
    if time.is_null() {
        return Ok(None);
    }
    let bytes = read(time.cast()).ok_or(())?;
    Ok(Some(FILETIME::from_u64(u64::from_le_bytes(bytes))))
}

pub unsafe extern "win64" fn TpSetTimerEx(
    timer: *mut TpTimer,
    due: *const i64,
    period: i32,
    window: i32,
) -> BOOL {
    let Ok(due) = deadline(due) else {
        return FALSE;
    };
    tp::SetThreadpoolTimerEx(
        timer,
        due.as_ref().map_or(null(), std::ptr::from_ref),
        period as u32,
        window as u32,
    )
}

pub unsafe extern "win64" fn TpSetTimer(
    timer: *mut TpTimer,
    due: *const i64,
    period: i32,
    window: i32,
) {
    TpSetTimerEx(timer, due, period, window);
}

pub unsafe extern "win64" fn TpAllocWait(
    out: *mut *mut TpWait,
    callback: Option<WaitCallback>,
    context: *mut c_void,
    env: *const c_void,
) -> NTSTATUS {
    let Some(callback) = callback else {
        return STATUS_INVALID_PARAMETER;
    };
    with_environment(env, |env| {
        allocate(out, TpReleaseWait, || {
            tp::CreateThreadpoolWait(callback, context, env)
        })
    })
}

pub unsafe extern "win64" fn TpSetWait(wait: *mut TpWait, handle: HANDLE, timeout: *const i64) {
    let Ok(due) = deadline(if handle.is_null() { null() } else { timeout }) else {
        return;
    };
    tp::SetThreadpoolWait(
        wait,
        handle,
        due.as_ref().map_or(null(), std::ptr::from_ref),
    );
}

pub unsafe extern "win64" fn TpAllocCleanupGroup(out: *mut *mut c_void) -> NTSTATUS {
    allocate(out, TpReleaseCleanupGroup, || {
        tp::CreateThreadpoolCleanupGroup()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{
        CloseHandle, CreateEventW, CreateMutexW, CreateSemaphoreW, ReleaseMutex, ResetEvent,
        SetEvent, WaitForSingleObject,
    };
    use crate::sync::{
        CriticalSection, DeleteCriticalSection, EnterCriticalSection, InitializeCriticalSection,
        LeaveCriticalSection, TryEnterCriticalSection,
    };
    use crate::types::{TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    #[test]
    fn tp_exports_have_native_signatures_and_share_callback_instances() {
        macro_rules! check {
            ($name:ident($($arg:ty),*) -> $result:ty) => {{
                let function: unsafe extern "win64" fn($($arg),*) -> $result = $name;
                let name = stringify!($name);
                let direct = crate::ntdll::EXPORTS.iter().find(|e| e.name == name).unwrap();
                assert_eq!(direct.ptr.0, function as *const (), "{name}");
                assert_eq!(crate::lookup("ntdll.dll", name), Some(function as *const ()), "{name}");
            }};
        }
        type Env = *const c_void;
        type Io = *mut TpIo;
        type Work = *mut TpWork;
        type Timer = *mut TpTimer;
        type Wait = *mut TpWait;
        check!(TpAllocPool(*mut HANDLE, HANDLE) -> NTSTATUS);
        check!(TpReleasePool(HANDLE) -> ());
        check!(TpSetPoolMinThreads(HANDLE, u32) -> BOOL);
        check!(TpSetPoolMaxThreads(HANDLE, u32) -> ());
        check!(TpQueryPoolStackInformation(HANDLE, *mut usize) -> NTSTATUS);
        check!(TpSetPoolStackInformation(HANDLE, *mut usize) -> NTSTATUS);
        check!(TpCallbackMayRunLong(HANDLE) -> NTSTATUS);
        check!(TpDisassociateCallback(HANDLE) -> ());
        check!(TpAllocIoCompletion(*mut Io, HANDLE, Option<IoCallback>, HANDLE, Env) -> NTSTATUS);
        check!(TpCancelAsyncIoOperation(Io) -> ());
        check!(TpReleaseIoCompletion(Io) -> ());
        check!(TpStartAsyncIoOperation(Io) -> ());
        check!(TpWaitForIoCompletion(Io, BOOL) -> ());
        check!(TpAllocWork(*mut Work, Option<WorkCallback>, HANDLE, Env) -> NTSTATUS);
        check!(TpPostWork(Work) -> ());
        check!(TpWaitForWork(Work, BOOL) -> ());
        check!(TpReleaseWork(Work) -> ());
        check!(TpSimpleTryPost(Option<SimpleCallback>, HANDLE, Env) -> NTSTATUS);
        check!(TpAllocTimer(*mut Timer, Option<WorkCallback>, HANDLE, Env) -> NTSTATUS);
        check!(TpSetTimer(Timer, *const i64, i32, i32) -> ());
        check!(TpSetTimerEx(Timer, *const i64, i32, i32) -> BOOL);
        check!(TpIsTimerSet(Timer) -> BOOL);
        check!(TpWaitForTimer(Timer, BOOL) -> ());
        check!(TpReleaseTimer(Timer) -> ());
        check!(TpAllocWait(*mut Wait, Option<WaitCallback>, HANDLE, Env) -> NTSTATUS);
        check!(TpSetWait(Wait, HANDLE, *const i64) -> ());
        check!(TpWaitForWait(Wait, BOOL) -> ());
        check!(TpReleaseWait(Wait) -> ());
        check!(TpAllocCleanupGroup(*mut HANDLE) -> NTSTATUS);
        check!(TpReleaseCleanupGroupMembers(HANDLE, BOOL, HANDLE) -> ());
        check!(TpReleaseCleanupGroup(HANDLE) -> ());
        check!(TpCallbackLeaveCriticalSectionOnCompletion(HANDLE, *mut CriticalSection) -> ());
        check!(TpCallbackReleaseMutexOnCompletion(HANDLE, HANDLE) -> ());
        check!(TpCallbackReleaseSemaphoreOnCompletion(HANDLE, HANDLE, u32) -> ());
        check!(TpCallbackSetEventOnCompletion(HANDLE, HANDLE) -> ());
        check!(TpCallbackUnloadDllOnCompletion(HANDLE, HANDLE) -> ());
        for (name, forward) in [
            (
                "TpDisassociateCallback",
                "DisassociateCurrentThreadFromCallback",
            ),
            ("TpCancelAsyncIoOperation", "CancelThreadpoolIo"),
            ("TpReleaseIoCompletion", "CloseThreadpoolIo"),
            ("TpStartAsyncIoOperation", "StartThreadpoolIo"),
            ("TpWaitForIoCompletion", "WaitForThreadpoolIoCallbacks"),
            ("TpReleasePool", "CloseThreadpool"),
            ("TpSetPoolMaxThreads", "SetThreadpoolThreadMaximum"),
            ("TpPostWork", "SubmitThreadpoolWork"),
            ("TpWaitForWork", "WaitForThreadpoolWorkCallbacks"),
            ("TpWaitForTimer", "WaitForThreadpoolTimerCallbacks"),
            ("TpWaitForWait", "WaitForThreadpoolWaitCallbacks"),
            ("TpIsTimerSet", "IsThreadpoolTimerSet"),
            ("TpReleaseWork", "CloseThreadpoolWork"),
            ("TpReleaseTimer", "CloseThreadpoolTimer"),
            ("TpReleaseWait", "CloseThreadpoolWait"),
            ("TpReleaseCleanupGroup", "CloseThreadpoolCleanupGroup"),
            (
                "TpReleaseCleanupGroupMembers",
                "CloseThreadpoolCleanupGroupMembers",
            ),
            (
                "TpCallbackLeaveCriticalSectionOnCompletion",
                "LeaveCriticalSectionWhenCallbackReturns",
            ),
            (
                "TpCallbackReleaseMutexOnCompletion",
                "ReleaseMutexWhenCallbackReturns",
            ),
            (
                "TpCallbackReleaseSemaphoreOnCompletion",
                "ReleaseSemaphoreWhenCallbackReturns",
            ),
            (
                "TpCallbackSetEventOnCompletion",
                "SetEventWhenCallbackReturns",
            ),
            (
                "TpCallbackUnloadDllOnCompletion",
                "FreeLibraryWhenCallbackReturns",
            ),
        ] {
            assert_eq!(
                crate::lookup("ntdll.dll", name),
                crate::lookup("kernel32.dll", forward)
            );
        }
    }

    unsafe extern "win64" fn signal(instance: HANDLE, event: HANDLE, _: HANDLE) {
        TpCallbackSetEventOnCompletion(instance, event);
    }

    unsafe extern "win64" fn simple(instance: HANDLE, event: HANDLE) {
        TpCallbackSetEventOnCompletion(instance, event);
    }

    #[test]
    fn invalid_environments_fail_before_publishing_an_object() {
        unsafe {
            let mut raw = [0u8; 73];
            let bytes = raw.as_mut_ptr().add(1);
            let env = bytes.cast::<c_void>();
            let bad = std::ptr::dangling_mut::<TpWork>();
            let mut work = bad;
            let saved = teb::last_error();
            teb::set_last_error(0x1975);
            assert_eq!(
                TpAllocWork(null_mut(), Some(signal), null_mut(), null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                TpAllocWork(&mut work, None, null_mut(), null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(TpAllocCleanupGroup(null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(
                TpSimpleTryPost(None, null_mut(), null()),
                STATUS_INVALID_PARAMETER
            );
            bytes.cast::<u32>().write_unaligned(9999);
            assert_eq!(
                TpAllocWork(&mut work, Some(signal), null_mut(), env),
                STATUS_INVALID_PARAMETER
            );
            bytes.cast::<u32>().write_unaligned(3);
            bytes.add(60).cast::<u32>().write_unaligned(10);
            assert_eq!(
                TpSimpleTryPost(Some(simple), null_mut(), env),
                STATUS_INVALID_PARAMETER
            );
            bytes.add(60).cast::<u32>().write_unaligned(1);
            bytes.add(56).cast::<u32>().write_unaligned(2);
            assert_eq!(
                TpAllocWork(&mut work, Some(signal), null_mut(), env),
                STATUS_NOT_SUPPORTED
            );
            bytes.add(56).cast::<u32>().write_unaligned(0);
            for (offset, expected) in [
                (40, STATUS_NOT_SUPPORTED),
                (48, STATUS_INVALID_PARAMETER),
                (32, STATUS_INVALID_HANDLE),
            ] {
                bytes.add(offset).cast::<usize>().write_unaligned(1);
                assert_eq!(
                    TpAllocWork(&mut work, Some(signal), null_mut(), env),
                    expected
                );
                bytes.add(offset).cast::<usize>().write_unaligned(0);
            }
            bytes.add(8).cast::<usize>().write_unaligned(1);
            assert_eq!(
                TpAllocWork(&mut work, Some(signal), null_mut(), env),
                STATUS_INVALID_HANDLE
            );
            bytes.add(8).cast::<usize>().write_unaligned(0);
            bytes.add(16).cast::<usize>().write_unaligned(1);
            assert_eq!(
                TpAllocWork(&mut work, Some(signal), null_mut(), env),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(work, bad);
            assert_eq!(teb::last_error(), 0x1975);
            teb::set_last_error(saved);
        }
    }

    #[test]
    fn staged_timer_arguments_keep_the_protected_guest_sibling_inaccessible() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };
        const PAGE: usize = 4096;
        unsafe {
            let region = VirtualAlloc(
                null_mut(),
                PAGE * 4,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!region.is_null());
            let base = region.cast::<u8>();
            let env = base.add(1);
            env.cast::<u32>().write_unaligned(3);
            env.add(60).cast::<u32>().write_unaligned(1);
            env.add(64).cast::<u32>().write_unaligned(72);
            base.add(96).write_bytes(0x6d, 10);
            let out = base.add(97).cast::<*mut TpTimer>();
            let immediate = base.add(125).cast::<i64>();
            let crossing = base.add(PAGE - 3);
            crossing.write_bytes(0x4b, 8);
            let mut old = 0;
            let denied = base.add(PAGE).cast();
            assert_eq!(VirtualProtect(denied, PAGE, PAGE_NOACCESS, &mut old), TRUE);
            let done = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!done.is_null());
            assert_eq!(
                TpAllocTimer(crossing.cast(), Some(signal), done, env.cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                TpAllocTimer(out, Some(signal), done, crossing.cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                TpAllocTimer(out, Some(signal), done, env.cast()),
                STATUS_SUCCESS
            );
            let bytes = read::<10>(base.add(96)).unwrap();
            assert_eq!((bytes[0], bytes[9]), (0x6d, 0x6d));
            let timer = usize::from_le_bytes(bytes[1..9].try_into().unwrap()) as *mut TpTimer;
            assert!(tp::pin_timer(timer).is_some());
            assert_eq!(TpSetTimerEx(timer, crossing.cast(), 0, 0), FALSE);
            assert_eq!(TpIsTimerSet(timer), FALSE);
            TpSetTimer(timer, immediate, 0, 0);
            TpWaitForTimer(timer, FALSE);
            assert_eq!(WaitForSingleObject(done, 0), WAIT_OBJECT_0);
            TpReleaseTimer(timer);
            assert_eq!(CloseHandle(done), TRUE);
            assert_eq!(VirtualProtect(denied, PAGE, PAGE_READWRITE, &mut old), TRUE);
            assert_eq!(old, PAGE_NOACCESS);
            assert_eq!(crossing.cast::<[u8; 8]>().read_unaligned(), [0x4b; 8]);

            // Fail publication after a real constructor returns. The new
            // public reference must be retired, with no output written.
            let slot = base.add(161).cast::<HANDLE>();
            let mut created = null_mut();
            let result = allocate(slot, TpReleaseCleanupGroup, || {
                created = tp::CreateThreadpoolCleanupGroup();
                assert_eq!(VirtualProtect(region, PAGE, PAGE_NOACCESS, &mut old), TRUE);
                created
            });
            assert_eq!(result, STATUS_INVALID_PARAMETER);
            assert!(!created.is_null() && tp::pin_cleanup_group(created).is_none());
            assert_eq!(VirtualProtect(region, PAGE, PAGE_READWRITE, &mut old), TRUE);
            assert!(slot.read_unaligned().is_null());
            assert_eq!(VirtualFree(region, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn predeclared_long_timer_invokes_finalizer_on_the_same_callback_instance() {
        struct State {
            instance: AtomicUsize,
            step: AtomicU32,
            event: HANDLE,
        }
        unsafe extern "win64" fn timer(instance: HANDLE, ctx: HANDLE, _: HANDLE) {
            let state = &*ctx.cast::<State>();
            if TpCallbackMayRunLong(instance) == STATUS_SUCCESS {
                state.instance.store(instance as usize, Ordering::Release);
                state.step.store(1, Ordering::Release);
            }
        }
        unsafe extern "win64" fn finalize(instance: HANDLE, ctx: HANDLE) {
            let state = &*ctx.cast::<State>();
            if state.instance.load(Ordering::Acquire) == instance as usize
                && TpCallbackMayRunLong(instance) == STATUS_SUCCESS
                && state.step.load(Ordering::Acquire) == 1
            {
                state.step.store(2, Ordering::Release);
                TpCallbackSetEventOnCompletion(instance, state.event);
            }
        }
        unsafe {
            let mut pool = null_mut();
            assert_eq!(TpAllocPool(&mut pool, null_mut()), STATUS_SUCCESS);
            TpSetPoolMaxThreads(pool, 1);
            let state = State {
                instance: AtomicUsize::new(0),
                step: AtomicU32::new(0),
                event: CreateEventW(null_mut(), TRUE, FALSE, null()),
            };
            let mut bytes = [0u8; 73];
            let env = bytes.as_mut_ptr().add(1);
            env.cast::<u32>().write_unaligned(3);
            env.add(8).cast::<HANDLE>().write_unaligned(pool);
            env.add(48)
                .cast::<usize>()
                .write_unaligned(finalize as *const () as usize);
            env.add(56).cast::<u32>().write_unaligned(1);
            env.add(60).cast::<u32>().write_unaligned(1);
            env.add(64).cast::<u32>().write_unaligned(72);
            let mut object = null_mut();
            let context = std::ptr::from_ref(&state).cast_mut().cast();
            assert_eq!(
                TpAllocTimer(&mut object, Some(timer), context, env.cast()),
                STATUS_SUCCESS
            );
            bytes.fill(0);
            TpSetTimer(object, &0, 0, 0);
            TpWaitForTimer(object, FALSE);
            TpReleaseTimer(object);
            TpReleasePool(pool);
            assert_eq!(state.step.load(Ordering::Acquire), 2);
            assert_eq!(WaitForSingleObject(state.event, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(state.event), TRUE);
        }
    }

    #[test]
    fn work_and_simple_callbacks_defer_signals_and_release_full_width_handles() {
        unsafe extern "win64" fn run(instance: HANDLE, context: HANDLE, work: HANDLE) {
            let [done, second, semaphore, mutex, cs, expected] =
                context.cast::<[HANDLE; 6]>().read_unaligned();
            if work != expected || WaitForSingleObject(mutex, 1000) != WAIT_OBJECT_0 {
                SetEvent(second);
                return;
            }
            EnterCriticalSection(cs.cast());
            TpCallbackLeaveCriticalSectionOnCompletion(instance, cs.cast());
            TpCallbackReleaseMutexOnCompletion(instance, mutex);
            TpCallbackReleaseSemaphoreOnCompletion(instance, semaphore, 2);
            TpCallbackReleaseSemaphoreOnCompletion(instance, semaphore, 1);
            TpCallbackSetEventOnCompletion(instance, done);
            TpCallbackSetEventOnCompletion(instance, second);
            if WaitForSingleObject(done, 0) != WAIT_TIMEOUT {
                SetEvent(second);
            }
        }
        unsafe {
            let done = CreateEventW(null_mut(), TRUE, FALSE, null());
            let second = CreateEventW(null_mut(), TRUE, FALSE, null());
            let semaphore = CreateSemaphoreW(null_mut(), 0, 3, null());
            let mutex = CreateMutexW(null_mut(), FALSE, null());
            let mut raw = [0u8; 42];
            let cs = raw.as_mut_ptr().add(1).cast::<CriticalSection>();
            InitializeCriticalSection(cs);
            let mut context = [done, second, semaphore, mutex, cs.cast(), null_mut()];
            let mut output = [0xa5u8; 10];
            let out = output.as_mut_ptr().add(1).cast::<*mut TpWork>();
            assert_eq!(
                TpAllocWork(out, Some(run), context.as_mut_ptr().cast(), null()),
                STATUS_SUCCESS
            );
            let w = out.read_unaligned();
            assert_eq!((output[0], output[9]), (0xa5, 0xa5));
            assert!(tp::pin_work(w).is_some() && tp::pin_timer(w.cast()).is_none());
            context.as_mut_ptr().add(5).write_unaligned(w.cast());
            TpPostWork(w);
            TpWaitForWork(w, FALSE);
            assert_eq!(WaitForSingleObject(done, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(second, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(semaphore, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(semaphore, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(semaphore, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(mutex, 0), WAIT_OBJECT_0);
            assert_eq!(ReleaseMutex(mutex), TRUE);
            assert_eq!(TryEnterCriticalSection(cs), TRUE);
            LeaveCriticalSection(cs);
            DeleteCriticalSection(cs);
            // The public reference can be consumed by either DLL.
            tp::CloseThreadpoolWork(w);
            assert!(tp::pin_work(w).is_none());
            TpReleaseWork(w);
            assert_eq!(ResetEvent(done), TRUE);
            assert_eq!(TpSimpleTryPost(Some(simple), done, null()), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(done, 5000), WAIT_OBJECT_0);
            for handle in [done, second, semaphore, mutex] {
                assert_eq!(CloseHandle(handle), TRUE);
            }
        }
    }

    #[test]
    fn timer_prior_state_disarm_and_unaligned_relative_deadlines() {
        unsafe {
            let done = CreateEventW(null_mut(), TRUE, FALSE, null());
            let mut timer = null_mut();
            assert_eq!(
                TpAllocTimer(&mut timer, Some(signal), done, null()),
                STATUS_SUCCESS
            );
            let mut raw = [0u8; 9];
            let due = raw.as_mut_ptr().add(1).cast::<i64>();
            due.write_unaligned(-600_000_000);
            assert_eq!(TpIsTimerSet(timer), FALSE);
            assert_eq!(TpSetTimerEx(timer, due, 0, 0), FALSE);
            assert_eq!(tp::IsThreadpoolTimerSet(timer), TRUE);
            TpWaitForTimer(timer, TRUE);
            assert_eq!(TpSetTimerEx(timer, null(), 0, 0), TRUE);
            assert_eq!(TpIsTimerSet(timer), FALSE);
            assert_eq!(WaitForSingleObject(done, 0), WAIT_TIMEOUT);
            due.write_unaligned(-100_000);
            TpSetTimer(timer, due, 0, 0);
            assert_eq!(WaitForSingleObject(done, 5000), WAIT_OBJECT_0);
            TpWaitForTimer(timer, FALSE);
            assert_eq!(TpIsTimerSet(timer), TRUE);
            assert_eq!(TpSetTimerEx(timer, null(), 0, 0), TRUE);
            TpReleaseTimer(timer);
            assert!(tp::pin_timer(timer).is_none());
            assert_eq!(TpIsTimerSet(timer), FALSE);
            assert_eq!(CloseHandle(done), TRUE);
        }
    }

    struct WaitResult {
        done: usize,
        seen: AtomicUsize,
        result: AtomicU32,
    }

    unsafe extern "win64" fn waited(inst: HANDLE, ctx: HANDLE, wait: HANDLE, result: u32) {
        // The test passes a live, aligned host WaitResult until the drain returns.
        let record = &*ctx.cast::<WaitResult>();
        record.seen.store(wait as usize, Ordering::Release);
        record.result.store(result, Ordering::Release);
        TpCallbackSetEventOnCompletion(inst, record.done as HANDLE);
    }

    #[test]
    fn wait_passes_the_object_and_fourth_callback_argument() {
        unsafe {
            let done = CreateEventW(null_mut(), TRUE, FALSE, null());
            let trigger = CreateEventW(null_mut(), FALSE, FALSE, null());
            let mut record = WaitResult {
                done: done as usize,
                seen: AtomicUsize::new(0),
                result: AtomicU32::new(u32::MAX),
            };
            let wait = tp::CreateThreadpoolWait(
                waited,
                std::ptr::from_mut(&mut record).cast(),
                null_mut(),
            );
            TpSetWait(wait, trigger, null());
            TpWaitForWait(wait, TRUE);
            assert_eq!(SetEvent(trigger), TRUE);
            assert_eq!(WaitForSingleObject(done, 5000), WAIT_OBJECT_0);
            TpWaitForWait(wait, FALSE);
            assert_eq!(record.seen.load(Ordering::Acquire), wait as usize);
            assert_eq!(record.result.load(Ordering::Acquire), WAIT_OBJECT_0);
            assert_eq!(ResetEvent(done), TRUE);
            TpSetWait(wait, trigger, &-100_000);
            assert_eq!(WaitForSingleObject(done, 5000), WAIT_OBJECT_0);
            TpWaitForWait(wait, FALSE);
            assert_eq!(record.result.load(Ordering::Acquire), WAIT_TIMEOUT);
            TpSetWait(wait, null_mut(), null());
            TpReleaseWait(wait);
            assert!(tp::pin_wait(wait).is_none());
            assert_eq!(CloseHandle(trigger), TRUE);
            assert_eq!(CloseHandle(done), TRUE);
        }
    }

    #[test]
    fn cleanup_group_drain_consumes_members_once_and_allows_reuse() {
        unsafe extern "win64" fn unexpected(_: HANDLE, ctx: HANDLE, _: HANDLE) {
            (*ctx.cast::<AtomicU32>()).fetch_add(100, Ordering::Release);
        }
        unsafe extern "win64" fn unexpected_wait(inst: HANDLE, ctx: HANDLE, obj: HANDLE, _: u32) {
            unexpected(inst, ctx, obj);
        }
        unsafe extern "win64" fn canceled(ctx: HANDLE, cleanup: HANDLE) {
            if ctx == cleanup {
                (*ctx.cast::<AtomicU32>()).fetch_add(1, Ordering::Release);
            }
        }
        unsafe {
            let mut raw = [0u8; 73];
            let env = raw.as_mut_ptr().add(1);
            env.cast::<u32>().write_unaligned(3);
            env.add(60).cast::<u32>().write_unaligned(1);
            env.add(64).cast::<u32>().write_unaligned(72);
            let out = env.add(16).cast::<HANDLE>();
            assert_eq!(TpAllocCleanupGroup(out), STATUS_SUCCESS);
            let group = out.read_unaligned();
            env.add(24)
                .cast::<usize>()
                .write_unaligned(canceled as *const () as usize);
            let mut count = AtomicU32::new(0);
            let ctx = std::ptr::from_mut(&mut count).cast();
            let mut w = null_mut();
            let mut t = null_mut();
            let mut wait = null_mut();
            assert_eq!(
                TpAllocWork(&mut w, Some(unexpected), ctx, env.cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                TpAllocTimer(&mut t, Some(unexpected), ctx, env.cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                TpAllocWait(&mut wait, Some(unexpected_wait), ctx, env.cast()),
                STATUS_SUCCESS
            );
            TpSetTimer(t, &-600_000_000, 0, 0);
            TpReleaseCleanupGroupMembers(group, TRUE, ctx);
            assert_eq!(count.load(Ordering::Acquire), 3);
            assert!(tp::pin_work(w).is_none());
            assert!(tp::pin_timer(t).is_none());
            assert!(tp::pin_wait(wait).is_none());
            TpReleaseCleanupGroupMembers(group, TRUE, ctx);
            assert_eq!(count.load(Ordering::Acquire), 3);
            env.add(24).cast::<usize>().write_unaligned(0);
            let done = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert_eq!(
                TpSimpleTryPost(Some(simple), done, env.cast()),
                STATUS_SUCCESS
            );
            TpReleaseCleanupGroupMembers(group, FALSE, ctx);
            assert_eq!(WaitForSingleObject(done, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(done), TRUE);
            TpReleaseCleanupGroup(group);
            assert!(tp::pin_cleanup_group(group).is_none());
            assert_eq!(
                TpAllocWork(&mut w, Some(unexpected), ctx, env.cast()),
                STATUS_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn private_pool_orders_priorities_and_cancels_queued_work() {
        use std::sync::Arc;

        struct Gate {
            started: usize,
            release: usize,
            returned: usize,
            first: AtomicU32,
            second: AtomicU32,
            waited: AtomicU32,
        }
        struct Step {
            order: Arc<AtomicU32>,
            digit: u32,
        }
        unsafe extern "win64" fn block(instance: HANDLE, ctx: HANDLE, _: HANDLE) {
            let gate = &*ctx.cast::<Gate>();
            gate.first
                .store(TpCallbackMayRunLong(instance) as u32, Ordering::Release);
            gate.second
                .store(TpCallbackMayRunLong(instance) as u32, Ordering::Release);
            TpCallbackSetEventOnCompletion(instance, gate.returned as HANDLE);
            TpDisassociateCallback(instance);
            TpDisassociateCallback(instance);
            SetEvent(gate.started as HANDLE);
            gate.waited.store(
                WaitForSingleObject(gate.release as HANDLE, 5000),
                Ordering::Release,
            );
        }
        unsafe extern "win64" fn record(_: HANDLE, ctx: HANDLE, _: HANDLE) {
            let step = &*ctx.cast::<Step>();
            let _ = step
                .order
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                    Some(old * 10 + step.digit)
                });
        }
        unsafe {
            let mut pool = null_mut();
            assert_eq!(TpAllocPool(&mut pool, null_mut()), STATUS_SUCCESS);
            assert!(tp::pin_pool(pool).is_some());
            assert_eq!(TpCallbackMayRunLong(null_mut()), STATUS_UNSUCCESSFUL);
            assert_eq!(
                TpSetPoolStackInformation(pool, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                TpQueryPoolStackInformation(pool, null_mut()),
                STATUS_INVALID_PARAMETER
            );

            // The two SIZE_T fields retain the exact supplied bytes, even
            // when they are too small for a real worker stack.
            let mut raw = [0xa5u8; 18];
            let info = raw.as_mut_ptr().add(1).cast::<usize>();
            for pair in [[1, 1], [1024 * 1024, 64 * 1024]] {
                info.cast::<[usize; 2]>().write_unaligned(pair);
                assert_eq!(TpSetPoolStackInformation(pool, info), STATUS_SUCCESS);
                info.cast::<[usize; 2]>().write_unaligned([0, 0]);
                assert_eq!(TpQueryPoolStackInformation(pool, info), STATUS_SUCCESS);
                assert_eq!(info.cast::<[usize; 2]>().read_unaligned(), pair);
            }
            assert_eq!((raw[0], raw[17]), (0xa5, 0xa5));
            TpSetPoolMaxThreads(pool, 1);
            assert_eq!(TpSetPoolMinThreads(pool, 1), TRUE);

            let mut bytes = [0u8; 73];
            let env = bytes.as_mut_ptr().add(1);
            env.cast::<u32>().write_unaligned(3);
            env.add(8).cast::<HANDLE>().write_unaligned(pool);
            env.add(60).cast::<u32>().write_unaligned(1);
            env.add(64).cast::<u32>().write_unaligned(72);

            let started = CreateEventW(null_mut(), TRUE, FALSE, null());
            let release = CreateEventW(null_mut(), TRUE, FALSE, null());
            let returned = CreateEventW(null_mut(), TRUE, FALSE, null());
            let mut gate = Gate {
                started: started as usize,
                release: release as usize,
                returned: returned as usize,
                first: AtomicU32::new(u32::MAX),
                second: AtomicU32::new(u32::MAX),
                waited: AtomicU32::new(u32::MAX),
            };
            let mut blocker = null_mut();
            assert_eq!(
                TpAllocWork(
                    &mut blocker,
                    Some(block),
                    std::ptr::from_mut(&mut gate).cast(),
                    env.cast()
                ),
                STATUS_SUCCESS
            );
            let order = Arc::new(AtomicU32::new(0));
            let mut steps = [1, 2, 3, 4].map(|digit| Step {
                order: order.clone(),
                digit,
            });
            let mut work = [null_mut(); 4];
            // Low first, normal (V1 ignores padding), high, canceled high.
            for (i, (version, priority)) in
                [(3, 2), (1, 0xff), (3, 0), (3, 0)].into_iter().enumerate()
            {
                env.cast::<u32>().write_unaligned(version);
                env.add(60).cast::<u32>().write_unaligned(priority);
                assert_eq!(
                    TpAllocWork(
                        &mut work[i],
                        Some(record),
                        std::ptr::from_mut(&mut steps[i]).cast(),
                        env.cast()
                    ),
                    STATUS_SUCCESS
                );
            }

            // A zero deadline queues a callback synchronously. Disarming
            // stops future expirations. Only explicit cancellation removes
            // work that is already queued behind the blocked worker.
            let fired = CreateEventW(null_mut(), TRUE, FALSE, null());
            let mut timer = null_mut();
            assert_eq!(
                TpAllocTimer(&mut timer, Some(signal), fired, env.cast()),
                STATUS_SUCCESS
            );
            TpPostWork(blocker);
            assert_eq!(WaitForSingleObject(started, 5000), WAIT_OBJECT_0);
            // A disassociated callback stops blocking ordinary waits but
            // still owns its worker and all its deferred return actions.
            TpWaitForWork(blocker, FALSE);
            let before_return = WaitForSingleObject(returned, 0);
            for item in work {
                TpPostWork(item);
            }
            TpWaitForWork(work[3], TRUE);
            TpSetTimer(timer, &0, 0, 0);
            let armed = TpSetTimerEx(timer, null(), 0, 0);
            let early = WaitForSingleObject(fired, 0);
            let before = order.load(Ordering::Acquire);
            // Existing objects retain their scheduler while the public
            // reference can no longer admit new objects.
            TpReleasePool(pool);
            assert_eq!(SetEvent(release), TRUE);
            assert_eq!(WaitForSingleObject(returned, 5000), WAIT_OBJECT_0);
            TpReleaseWork(blocker);
            TpWaitForTimer(timer, FALSE);
            TpReleaseTimer(timer);
            for item in work {
                TpWaitForWork(item, FALSE);
                TpReleaseWork(item);
            }
            assert_eq!(CloseHandle(started), TRUE);
            assert_eq!(CloseHandle(release), TRUE);
            assert_eq!(CloseHandle(returned), TRUE);
            assert_eq!(armed, TRUE);
            assert_eq!(early, WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(fired, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(fired), TRUE);
            assert_eq!(before_return, WAIT_TIMEOUT);
            assert_eq!(before, 0);
            assert_eq!(order.load(Ordering::Acquire), 321);
            assert_eq!(gate.waited.load(Ordering::Acquire), WAIT_OBJECT_0);
            assert_eq!(gate.first.load(Ordering::Acquire), 0xc000_0129); // STATUS_TOO_MANY_THREADS
            assert_eq!(gate.second.load(Ordering::Acquire), STATUS_SUCCESS as u32);
            assert!(tp::pin_pool(pool).is_none());
            let saved = teb::last_error();
            teb::set_last_error(0x1975);
            assert_eq!(TpSetPoolMinThreads(pool, 1), FALSE);
            assert_eq!(
                TpQueryPoolStackInformation(pool, info),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                TpAllocWork(&mut blocker, Some(signal), null_mut(), env.cast()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(teb::last_error(), 0x1975);
            teb::set_last_error(saved);
        }
    }
}
