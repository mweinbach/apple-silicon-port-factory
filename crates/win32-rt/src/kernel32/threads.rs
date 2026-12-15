//! Thread, TLS/FLS, synchronization-object and wait APIs.
//!
//! Stack limits, stack guarantee and thread API behavior adapted from Wine
//! 12.0-rc2, dlls/kernelbase/thread.c (Copyright 1996, 2002, 2019 Alexandre
//! Julliard), dlls/kernel32/kernel32.spec and dlls/kernel32/tests/thread.c.
//! Adapted portions are licensed under LGPL-2.1-or-later.

use crate::handles::{self, Event, KObject, MutexObj, Semaphore, WaitResult};
use crate::strings::*;
use crate::teb;
use crate::thread::{self, ThreadObj};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::Arc;

mod extended;
// @exports CreateRemoteThreadEx QueueUserAPC2 GetThreadSelectorEntry Wow64GetThreadSelectorEntry
pub use extended::{
    CreateRemoteThreadEx, QueueUserAPC2, GetThreadSelectorEntry, Wow64GetThreadSelectorEntry,
};

mod ums;
// @exports CreateUmsThreadContext DeleteUmsThreadContext QueryUmsThreadInformation
// @exports SetUmsThreadInformation CreateUmsCompletionList DeleteUmsCompletionList
// @exports GetUmsCompletionListEvent DequeueUmsCompletionListItems GetNextUmsListItem
// @exports GetCurrentUmsThread EnterUmsSchedulingMode ExecuteUmsThread UmsThreadYield
pub use ums::{
    CreateUmsThreadContext, DeleteUmsThreadContext, QueryUmsThreadInformation,
    SetUmsThreadInformation, CreateUmsCompletionList, DeleteUmsCompletionList,
    GetUmsCompletionListEvent, DequeueUmsCompletionListItems, GetNextUmsListItem,
    GetCurrentUmsThread, EnterUmsSchedulingMode, ExecuteUmsThread, UmsThreadYield,
};

mod native_machine;
// @exports Wow64SetThreadContext Wow64DisableWow64FsRedirection Wow64EnableWow64FsRedirection
// @exports Wow64RevertWow64FsRedirection
pub use native_machine::{
    Wow64SetThreadContext, Wow64DisableWow64FsRedirection, Wow64EnableWow64FsRedirection,
    Wow64RevertWow64FsRedirection,
};

fn set_err(e: u32) {
    teb::set_last_error(e);
}

pub const STILL_ACTIVE: u32 = 259;
const CREATE_SUSPENDED: u32 = 0x4;
const STACK_SIZE_PARAM_IS_A_RESERVATION: u32 = 0x10000;

pub unsafe extern "win64" fn CreateThread(
    sec: *mut c_void,
    stack: usize,
    start: Option<thread::ThreadProc>,
    param: *mut c_void,
    flags: u32,
    tid_out: *mut u32,
) -> HANDLE {
    let Some(start) = start else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    let _ = STACK_SIZE_PARAM_IS_A_RESERVATION;
    let handle_flags = sec_attr_inherit_flags(sec);
    let size = if stack == 0 { thread::DEFAULT_STACK_SIZE.load(Ordering::Relaxed) } else { stack };
    let start_addr = start as usize;
    let param_u = param as usize;
    let body = Box::new(move || unsafe {
        crate::call_guest8(start_addr, param_u as u64, 0, 0, 0, 0, 0, 0, 0) as u32
    });
    match thread::spawn_with_start_address(body, size, flags & CREATE_SUSPENDED != 0, false, start_addr) {
        Ok(t) => {
            let tid = t.tid.load(Ordering::Relaxed) as u32;
            log::debug!("CreateThread start={} param={param:p} -> tid 0x{tid:x}", crate::symbolize(start as usize));
            if !tid_out.is_null() {
                std::ptr::write_unaligned(tid_out, tid);
            }
            handles::insert_with_flags(t, handle_flags)
        }
        Err(e) => {
            if !thread::NO_SPAWN.load(Ordering::Relaxed) {
                log::error!("CreateThread failed: {e}");
            }
            set_err(err::ERROR_NOT_ENOUGH_MEMORY);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn CreateRemoteThread(p: HANDLE, sec: *mut c_void, stack: usize, start: Option<thread::ThreadProc>, param: *mut c_void, flags: u32, tid: *mut u32) -> HANDLE {
    if crate::kernel32::process::is_self(p) {
        return CreateThread(sec, stack, start, param, flags, tid);
    }
    if handles::get_as::<crate::kernel32::process::ChildProcessObj>(p).is_some() {
        // Cross-process thread injection requires Mach `task_for_pid` / `thread_create_running`
        // (blocked by macOS SIP/sandbox without debugger entitlements). Matches Windows when
        // the process handle lacks PROCESS_CREATE_THREAD / PROCESS_VM_OPERATION.
        set_err(err::ERROR_ACCESS_DENIED);
        return std::ptr::null_mut();
    }
    set_err(err::ERROR_INVALID_HANDLE);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn ExitThread(code: u32) {
    thread::exit_current_thread(code);
}

pub unsafe extern "win64" fn GetCurrentThread() -> HANDLE {
    handles::CURRENT_THREAD
}

#[inline(never)]
pub unsafe extern "win64" fn GetCurrentThreadId() -> u32 {
    teb::thread_id()
}

pub unsafe extern "win64" fn GetCurrentProcessorNumber() -> u32 {
    // Report the stable virtual processor in the guest's allowed set.
    // Explicit worker masks can be sparse. Enumerate set bits, never host
    // CPU identifiers or the bit positions between selected processors.
    let seed = teb::thread_id() / 4;
    let process = super::process::current_process_affinity_mask();
    let explicit = thread::current_thread_object()
        .map_or(0, |t| t.affinity_mask.load(Ordering::Acquire) & process);
    let mut allowed = if explicit == 0 { process } else { explicit };
    if allowed == 0 {
        return 0;
    }
    for _ in 0..seed % allowed.count_ones() {
        allowed &= allowed - 1;
    }
    allowed.trailing_zeros()
}

pub unsafe extern "win64" fn GetCurrentProcessorNumberEx(out: *mut u8) {
    if !out.is_null() {
        out.cast::<u16>().write_unaligned(0);
        *out.add(2) = GetCurrentProcessorNumber() as u8;
        *out.add(3) = 0;
    }
}

pub(crate) fn thread_obj(h: HANDLE) -> Option<Arc<ThreadObj>> {
    if h == handles::CURRENT_THREAD {
        return Some(thread::ensure_current_thread_object());
    }
    handles::get_as::<ThreadObj>(h)
}

pub unsafe extern "win64" fn GetThreadId(h: HANDLE) -> u32 {
    if h == handles::CURRENT_THREAD {
        return teb::thread_id();
    }
    if let Some(t) = thread_obj(h) {
        return t.tid.load(Ordering::Relaxed) as u32;
    }
    if let Some(child) = handles::get_as::<crate::kernel32::process::ChildThreadObj>(h) {
        return child.tid;
    }
    set_err(err::ERROR_INVALID_HANDLE);
    0
}

pub(crate) fn thread_io_pending(tid: u32) -> bool {
    crate::kernel32::file::thread_io_pending(tid) || crate::misc::ws2_32::thread_io_pending(tid)
}

pub unsafe extern "win64" fn GetThreadIOPendingFlag(h: HANDLE, pending: *mut BOOL) -> BOOL {
    const THREAD_IS_IO_PENDING: u32 = 16;
    let status = crate::ntdll::NtQueryInformationThread(
        h, THREAD_IS_IO_PENDING, pending.cast(), std::mem::size_of::<BOOL>() as u32,
        std::ptr::null_mut(),
    );
    if status < 0 {
        set_err(crate::ntdll::RtlNtStatusToDosError(status));
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn GetProcessIdOfThread(h: HANDLE) -> u32 {
    // THREAD_BASIC_INFORMATION.ClientId.UniqueProcess is at offset 16 on x64.
    // NtQueryInformationThread also knows about ChildThreadObj handles.
    let mut info = [0u8; 48];
    let status = crate::ntdll::NtQueryInformationThread(
        h, 0, info.as_mut_ptr(), info.len() as u32, std::ptr::null_mut(),
    );
    if status < 0 {
        set_err(crate::ntdll::RtlNtStatusToDosError(status));
        return 0;
    }
    info.as_ptr().add(16).cast::<usize>().read_unaligned() as u32
}

pub unsafe extern "win64" fn OpenThread(_access: u32, inherit: BOOL, tid: u32) -> HANDLE {
    let found = if tid == 0 {
        None
    } else if tid == teb::thread_id() {
        Some(thread::ensure_current_thread_object())
    } else {
        thread::find_by_tid(tid)
    };
    match found {
        Some(t) => {
            let flags = if inherit != 0 { handles::HANDLE_FLAG_INHERIT } else { 0 };
            handles::insert_with_flags(t, flags)
        }
        None => {
            set_err(err::ERROR_INVALID_PARAMETER);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn GetExitCodeThread(h: HANDLE, code: *mut u32) -> BOOL {
    let _defer = thread::TerminateDeferGuard::enter();
    if code.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Some(t) = thread_obj(h) {
        std::ptr::write_unaligned(code, t.exit_code().unwrap_or(STILL_ACTIVE));
        return TRUE;
    }
    if let Some(child) = handles::get_as::<crate::kernel32::process::ChildThreadObj>(h) {
        std::ptr::write_unaligned(code, child.process.current_exit_code().unwrap_or(STILL_ACTIVE));
        return TRUE;
    }
    set_err(err::ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn ResumeThread(h: HANDLE) -> u32 {
    match thread_obj(h) {
        Some(t) => match t.resume_checked() {
            Ok(prev) => prev,
            Err(e) => {
                set_err(e);
                u32::MAX
            }
        },
        None => {
            set_err(err::ERROR_INVALID_HANDLE);
            u32::MAX
        }
    }
}

pub unsafe extern "win64" fn SuspendThread(h: HANDLE) -> u32 {
    match thread_obj(h) {
        Some(t) => match t.suspend() {
            Ok(prev) => prev,
            Err(e) => {
                set_err(e);
                u32::MAX
            }
        },
        None => {
            set_err(err::ERROR_INVALID_HANDLE);
            u32::MAX
        }
    }
}

pub unsafe extern "win64" fn TerminateThread(h: HANDLE, code: u32) -> BOOL {
    if let Some(t) = thread_obj(h) {
        if thread::terminate_thread(&t, code) {
            return TRUE;
        }
        set_err(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    if handles::get_as::<crate::kernel32::process::ChildThreadObj>(h).is_some() {
        set_err(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    set_err(err::ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn GetThreadContext(h: HANDLE, ctx: *mut c_void) -> BOOL {
    if ctx.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if h != handles::CURRENT_THREAD && thread_obj(h).is_none() {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let st = crate::ntdll::NtGetContextThread(h, ctx as *mut crate::unwind::Context);
    if st == 0 {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_PARAMETER);
        FALSE
    }
}

pub unsafe extern "win64" fn SetThreadContext(h: HANDLE, ctx: *const c_void) -> BOOL {
    if ctx.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if h != handles::CURRENT_THREAD && thread_obj(h).is_none() {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let st = crate::ntdll::NtSetContextThread(h, ctx as *const crate::unwind::Context);
    if st == 0 {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_PARAMETER);
        FALSE
    }
}

/// `kernel32.dll!Wow64GetThreadContext` (and `kernelbase.dll!Wow64GetThreadContext`).
///
/// Mirrors 64-bit Windows and Wine 11.23 `dlls/kernelbase/thread.c`: delegates to
/// `ntdll!RtlWow64GetThreadContext` -> `NtQueryInformationThread(ThreadWow64Context)`
/// and translates `NTSTATUS` via `RtlNtStatusToDosError` into `SetLastError` (and TEB
/// `LastStatusValue`). On native 64-bit processes without WOW64 threads, valid handles
/// honestly return `FALSE` with `ERROR_INVALID_PARAMETER` without fabricating a context,
/// while invalid handles fail with `ERROR_INVALID_HANDLE`.
pub unsafe extern "win64" fn Wow64GetThreadContext(
    h: HANDLE,
    ctx: *mut crate::misc::wow64cpu::WOW64_CONTEXT,
) -> BOOL {
    let st = crate::ntdll::RtlWow64GetThreadContext(h, ctx);
    if st >= 0 {
        TRUE
    } else {
        let dos = crate::ntdll::RtlNtStatusToDosError(st);
        set_err(dos);
        FALSE
    }
}

pub unsafe extern "win64" fn SetThreadPriority(h: HANDLE, prio: i32) -> BOOL {
    match thread_obj(h) {
        Some(t) => {
            t.priority.store(prio, Ordering::Release);
            // Mach precedence importance (thread::sched::importance_for) plus Darwin QoS
            // (immediate self-QoS, or cross-thread QoS override + pending_qos handoff).
            // The Wwise render thread additionally gets a time-constraint policy from the
            // WASAPI render client (audio::audioclient), where its period is known.
            match thread::sched::apply_win_priority(&t, prio) {
                Ok(()) => log::debug!("SetThreadPriority(tid 0x{:x}, {prio}) -> importance {}", t.tid.load(Ordering::Relaxed), thread::sched::importance_for(prio)),
                Err(kr) => log::debug!("SetThreadPriority(tid 0x{:x}, {prio}): recorded, host policy not applied ({kr})", t.tid.load(Ordering::Relaxed)),
            }
            TRUE
        }
        None => {
            set_err(err::ERROR_INVALID_HANDLE);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn GetThreadPriority(h: HANDLE) -> i32 {
    match thread_obj(h) {
        Some(t) => t.priority.load(Ordering::Relaxed),
        None => {
            set_err(err::ERROR_INVALID_HANDLE);
            0x7FFF_FFFF // THREAD_PRIORITY_ERROR_RETURN
        }
    }
}

// A process-wide change supersedes existing thread overrides, including
// overrides held by adopted threads outside the spawned-thread list. Bit 0 is
// the guest's DisableBoost value and the remaining bits identify the policy
// revision. This is Win32 scheduling policy, distinct from Darwin QoS.
static PROCESS_BOOST_POLICY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(2);

pub(super) fn reset_thread_priority_boosts(disable: bool) {
    let _ = PROCESS_BOOST_POLICY.fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
        Some((old & !1).wrapping_add(2) | u64::from(disable))
    });
}

pub(super) fn process_priority_boost_disabled() -> bool {
    PROCESS_BOOST_POLICY.load(Ordering::Acquire) & 1 != 0
}

pub unsafe extern "win64" fn SetThreadPriorityBoost(h: HANDLE, disable: BOOL) -> BOOL {
    let Some(t) = thread_obj(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let revision = PROCESS_BOOST_POLICY.load(Ordering::Acquire) & !1;
    t.boost_policy.store(revision | u64::from(disable != 0), Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn GetThreadPriorityBoost(h: HANDLE, disabled: *mut BOOL) -> BOOL {
    if disabled.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(t) = thread_obj(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let local = t.boost_policy.load(Ordering::Acquire);
    let global = PROCESS_BOOST_POLICY.load(Ordering::Acquire);
    let policy = if (local ^ global) & !1 == 0 { local } else { global };
    disabled.write_unaligned((policy & 1) as BOOL);
    TRUE
}

fn thread_obj_or_ensure(h: HANDLE) -> Option<Arc<ThreadObj>> {
    if h == handles::CURRENT_THREAD {
        return Some(thread::ensure_current_thread_object());
    }
    handles::get_as::<ThreadObj>(h)
}

pub unsafe extern "win64" fn SetThreadAffinityMask(h: HANDLE, mask: usize) -> usize {
    let Some(t) = thread_obj_or_ensure(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    crate::kernel32::process::with_affinity_lock(|| {
        let proc_mask = crate::kernel32::process::current_process_affinity_mask();
        if mask == 0 || (mask & !proc_mask) != 0 {
            set_err(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
        let old = t.affinity_mask.swap(mask, Ordering::AcqRel);
        let prev = if old == 0 { proc_mask } else { old };
        thread::sched::apply_affinity_mask(&t, mask, proc_mask);
        prev
    })
}

pub unsafe extern "win64" fn SetThreadGroupAffinity(h: HANDLE, group_affinity: *const c_void, prev: *mut u8) -> BOOL {
    if group_affinity.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(t) = thread_obj_or_ensure(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let ga = group_affinity as *const u8;
    let mask = std::ptr::read_unaligned(ga as *const usize);
    let group = std::ptr::read_unaligned(ga.add(8) as *const u16);
    let reserved = [
        std::ptr::read_unaligned(ga.add(10) as *const u16),
        std::ptr::read_unaligned(ga.add(12) as *const u16),
        std::ptr::read_unaligned(ga.add(14) as *const u16),
    ];
    let prev_vals = crate::kernel32::process::with_affinity_lock(|| {
        let proc_mask = crate::kernel32::process::current_process_affinity_mask();
        if group != 0 || reserved != [0; 3] || mask == 0 || (mask & !proc_mask) != 0 {
            set_err(err::ERROR_INVALID_PARAMETER);
            return None;
        }
        let old_mask = t.affinity_mask.swap(mask, Ordering::AcqRel);
        let old_group = t.affinity_group.swap(group, Ordering::AcqRel);
        let prev_mask = if old_mask == 0 { proc_mask } else { old_mask };
        thread::sched::apply_affinity_mask(&t, mask, proc_mask);
        Some((prev_mask, old_group))
    });
    let Some((prev_mask, old_group)) = prev_vals else {
        return FALSE;
    };
    if !prev.is_null() {
        std::ptr::write_bytes(prev, 0, 16);
        std::ptr::write_unaligned(prev as *mut usize, prev_mask);
        std::ptr::write_unaligned(prev.add(8) as *mut u16, old_group);
    }
    TRUE
}

pub unsafe extern "win64" fn GetThreadGroupAffinity(h: HANDLE, out: *mut u8) -> BOOL {
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(t) = thread_obj_or_ensure(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let proc_mask = crate::kernel32::process::current_process_affinity_mask();
    let cur = t.affinity_mask.load(Ordering::Acquire);
    let mask = if cur == 0 { proc_mask } else { cur };
    let group = t.affinity_group.load(Ordering::Acquire);
    std::ptr::write_bytes(out, 0, 16);
    std::ptr::write_unaligned(out as *mut usize, mask);
    std::ptr::write_unaligned(out.add(8) as *mut u16, group);
    TRUE
}

// MAXIMUM_PROCESSORS clears the hint on Win64 (Wine 12.0-rc2
// dlls/kernel32/tests/thread.c). A hint never changes the allowed CPU mask.
const NO_IDEAL_PROCESSOR: u32 = 64;

pub unsafe extern "win64" fn SetThreadIdealProcessor(h: HANDLE, processor: u32) -> u32 {
    if processor != NO_IDEAL_PROCESSOR && processor >= crate::process::num_cpus().min(64) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return u32::MAX;
    }
    let Some(t) = thread_obj(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return u32::MAX;
    };
    super::process::with_affinity_lock(|| {
        let old = t.ideal_processor.swap(processor as u8, Ordering::AcqRel);
        let inherited = super::process::current_process_affinity_mask();
        let mask = t.affinity_mask.load(Ordering::Acquire);
        thread::sched::apply_affinity_mask(&t, mask, inherited);
        u32::from(old)
    })
}

pub unsafe extern "win64" fn SetThreadIdealProcessorEx(h: HANDLE, p: *const c_void, prev: *mut u8) -> BOOL {
    if p.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // PROCESSOR_NUMBER is { WORD Group, BYTE Number, BYTE Reserved }.
    // Copy the entire input first in case the previous result aliases it.
    let number = p.cast::<u32>().read_unaligned();
    if number & !0x00ff_0000 != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let old = SetThreadIdealProcessor(h, number >> 16);
    if old == u32::MAX {
        return FALSE;
    }
    if !prev.is_null() {
        prev.cast::<u32>().write_unaligned(old << 16);
    }
    TRUE
}

pub unsafe extern "win64" fn GetThreadIdealProcessorEx(h: HANDLE, out: *mut u8) -> BOOL {
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(t) = thread_obj(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    out.cast::<u32>().write_unaligned(u32::from(t.ideal_processor.load(Ordering::Acquire)) << 16);
    TRUE
}

// x64 TEB.GuaranteedStackBytes (Wine include/winternl.h). Guest stacks are
// backed by a fixed mapping, so this tracks the Windows reservation within
// that mapping. It does not move the host pthread guard page.
const GUARANTEED_STACK_BYTES: usize = 0x1748;

pub unsafe extern "win64" fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize) {
    let t = teb::current();
    let base = teb::field::<usize>(t, teb::off::STACK_BASE);
    let allocation = teb::field::<usize>(t, teb::off::DEALLOCATION_STACK);
    if !low.is_null() {
        low.write_unaligned(allocation);
    }
    if !high.is_null() {
        high.write_unaligned(base);
    }
}

pub unsafe extern "win64" fn SetThreadStackGuarantee(size: *mut u32) -> BOOL {
    if size.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let t = teb::current();
    let prev = teb::field::<u32>(t, GUARANTEED_STACK_BYTES);
    let requested = size.read_unaligned() as usize;
    size.write_unaligned(prev);
    // Win64 rounds nonzero requests to 4 KiB guest pages, minimum two.
    // Widen before rounding so a DWORD close to UINT_MAX cannot wrap to 0.
    let rounded = if requested == 0 { 0 } else { ((requested + 4095) & !4095).max(8192) };
    let base = teb::field::<usize>(t, teb::off::STACK_BASE);
    let allocation = teb::field::<usize>(t, teb::off::DEALLOCATION_STACK);
    if rounded >= base.saturating_sub(allocation) || rounded > u32::MAX as usize {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if rounded > prev as usize {
        teb::set_field(t, GUARANTEED_STACK_BYTES, rounded as u32);
    }
    TRUE
}

pub unsafe extern "win64" fn SetThreadDescription(h: HANDLE, name: LPCWSTR) -> HRESULT {
    let Some(t) = thread_obj(h) else {
        return (0x8007_0000u32 | err::ERROR_INVALID_HANDLE) as HRESULT;
    };
    let n = from_wide(name);
    log::debug!("thread 0x{:x} description {:?}", t.tid.load(Ordering::Relaxed), n);
    if t.tid.load(Ordering::Relaxed) as u32 == teb::thread_id() {
        if let Ok(c) = std::ffi::CString::new(n.chars().take(63).collect::<String>()) {
            libc::pthread_setname_np(c.as_ptr());
        }
        crate::wait_trace::refresh_current_thread_identity(&n);
    }
    *thread::defer_lock(&t.name) = n;
    S_OK
}

pub unsafe extern "win64" fn GetThreadDescription(h: HANDLE, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(t) = thread_obj(h) else {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
        return (0x8007_0000u32 | err::ERROR_INVALID_HANDLE) as HRESULT;
    };
    let n = thread::defer_lock(&t.name).clone();
    let w = to_wide_z(&n);
    let p = crate::heap::alloc(w.len() * 2, false) as *mut u16;
    if p.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
    std::ptr::write_unaligned(out, p);
    S_OK
}

pub unsafe extern "win64" fn QueueUserAPC(f: Option<thread::ApcProc>, h: HANDLE, data: usize) -> u32 {
    let Some(f) = f else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(t) = thread_obj(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    thread::queue_apc(&t, f, data);
    1
}

pub unsafe extern "win64" fn BaseThreadInitThunk(
    _reserved: u32,
    start: *const c_void,
    param: *mut c_void,
) -> u32 {
    if start.is_null() {
        return 0;
    }
    let code = crate::call_guest8(start as usize, param as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
    thread::exit_current_thread(code)
}

// ---------------------------------------------------------------------------
// TLS / FLS
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn TlsAlloc() -> u32 {
    let i = thread::tls_alloc();
    if i == thread::TLS_OUT_OF_INDEXES {
        set_err(err::ERROR_NO_MORE_ITEMS);
    }
    i
}

// Wine's kernel32.spec forwards both internal entry points to the public
// TLS operations. They share a bitmap, slot storage and last-error contract.
pub unsafe extern "win64" fn TlsAllocInternal() -> u32 {
    TlsAlloc()
}

pub unsafe extern "win64" fn TlsFreeInternal(i: u32) -> BOOL {
    TlsFree(i)
}

pub unsafe extern "win64" fn TlsFree(i: u32) -> BOOL {
    if thread::tls_free(i) {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_PARAMETER);
        FALSE
    }
}

#[inline(never)]
pub unsafe extern "win64" fn TlsGetValue(i: u32) -> *mut c_void {
    match thread::tls_slot_ptr(teb::current(), i, false) {
        Some(p) => {
            set_err(0);
            p.read_unaligned() as *mut c_void
        }
        None if (i as usize) < teb::TLS_MINIMUM_AVAILABLE + teb::TLS_EXPANSION_SLOTS => {
            set_err(0);
            std::ptr::null_mut()
        }
        None => {
            set_err(err::ERROR_INVALID_PARAMETER);
            std::ptr::null_mut()
        }
    }
}

#[inline(never)]
pub unsafe extern "win64" fn TlsSetValue(i: u32, v: *mut c_void) -> BOOL {
    match thread::tls_slot_ptr(teb::current(), i, true) {
        Some(p) => {
            p.write_unaligned(v as usize);
            TRUE
        }
        None => {
            set_err(err::ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn FlsAlloc(cb: Option<thread::FlsCallback>) -> u32 {
    let i = thread::fls_alloc(cb);
    if i == thread::FLS_OUT_OF_INDEXES {
        set_err(err::ERROR_NO_MORE_ITEMS);
    }
    i
}

pub unsafe extern "win64" fn FlsFree(i: u32) -> BOOL {
    if thread::fls_free(i) {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_PARAMETER);
        FALSE
    }
}

pub unsafe extern "win64" fn FlsGetValue(i: u32) -> *mut c_void {
    if !thread::fls_valid(i) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    set_err(0);
    thread::fls_get(i) as *mut c_void
}

/// Windows 11 24H2 / MSVC CRT fast FLS getter (`api-ms-win-core-fibers-l1-1-2`).
/// Identical to `FlsGetValue` except it does not modify the thread's last-error code.
pub unsafe extern "win64" fn FlsGetValue2(i: u32) -> *mut c_void {
    if !thread::fls_valid(i) {
        return std::ptr::null_mut();
    }
    thread::fls_get(i) as *mut c_void
}

pub unsafe extern "win64" fn FlsSetValue(i: u32, v: *mut c_void) -> BOOL {
    if !thread::fls_valid(i) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    thread::fls_set(i, v as usize);
    TRUE
}

// ---------------------------------------------------------------------------
// Fibers (cooperative user-mode context switching)
// ---------------------------------------------------------------------------
//
// Each created fiber runs on a dedicated coroutine pthread synchronized via a
// (Mutex, Condvar) handoff so only one fiber of a Windows thread executes at a
// time. Using a dedicated OS thread per fiber isolates both the host stack AND
// `x86-runtime`'s per-thread emulated guest stack (`TLS_EMU`), while handing
// off the owning Windows thread's TEB (`gs:0x30/0x58/0x60/0x20`) on every
// `SwitchToFiber` so `GetCurrentThreadId`, `TlsGetValue`, `GetLastError`, and
// inline `gs:[0x20]` (`GetFiberData`) stay identical across all fibers.

enum FiberCmd {
    Idle,
    Resume {
        teb: *mut u8,
        thread_obj: Option<Arc<ThreadObj>>,
        caller: Option<(Arc<FiberSync>, usize)>,
    },
    Exit {
        teb: *mut u8,
        thread_obj: Option<Arc<ThreadObj>>,
    },
}

unsafe impl Send for FiberCmd {}

struct FiberSync {
    mu: std::sync::Mutex<FiberCmd>,
    cv: std::sync::Condvar,
}

impl FiberSync {
    fn new() -> Self {
        Self { mu: std::sync::Mutex::new(FiberCmd::Idle), cv: std::sync::Condvar::new() }
    }

    fn send(&self, cmd: FiberCmd) {
        let mut g = self.mu.lock().unwrap();
        *g = cmd;
        self.cv.notify_one();
    }

    fn wait(&self) -> FiberCmd {
        let mut g = self.mu.lock().unwrap();
        loop {
            match std::mem::replace(&mut *g, FiberCmd::Idle) {
                FiberCmd::Idle => g = self.cv.wait(g).unwrap(),
                cmd => return cmd,
            }
        }
    }
}

/// Windows fiber control block.
///
/// Field 0 MUST be `data: usize` so inline `GetFiberData()` (`mov rax, gs:[0x20]; mov rax, [rax]`)
/// reads the fiber parameter directly.
#[repr(C)]
struct Fiber {
    data: usize,
    sync: Arc<FiberSync>,
    pthread: Option<libc::pthread_t>,
    stack_base: usize,
    stack_limit: usize,
    stack_allocation: usize,
    stack_guarantee: u32,
    /// Most recent fiber that switched into this one, so returning from a fiber
    /// start routine cleanly resumes the caller instead of deadlocking.
    last_caller: Option<(Arc<FiberSync>, usize)>,
}

impl Fiber {
    unsafe fn save_stack(&mut self, t: *mut u8) {
        self.stack_base = teb::field(t, teb::off::STACK_BASE);
        self.stack_limit = teb::field(t, teb::off::STACK_LIMIT);
        self.stack_allocation = teb::field(t, teb::off::DEALLOCATION_STACK);
        self.stack_guarantee = teb::field(t, GUARANTEED_STACK_BYTES);
    }

    unsafe fn restore_stack(&self, t: *mut u8) {
        if self.stack_base != 0 {
            teb::set_field(t, teb::off::STACK_BASE, self.stack_base);
            teb::set_field(t, teb::off::STACK_LIMIT, self.stack_limit);
            teb::set_field(t, teb::off::DEALLOCATION_STACK, self.stack_allocation);
            teb::set_field(t, GUARANTEED_STACK_BYTES, self.stack_guarantee);
        }
    }
}

struct FiberStart {
    sync: Arc<FiberSync>,
    start: usize,
    param: usize,
}

extern "C" fn fiber_thread_main(arg: *mut c_void) -> *mut c_void {
    let start_info = unsafe { Box::from_raw(arg as *mut FiberStart) };
    match start_info.sync.wait() {
        FiberCmd::Exit { .. } | FiberCmd::Idle => return std::ptr::null_mut(),
        FiberCmd::Resume { teb, thread_obj, caller } => unsafe {
            let me = libc::pthread_self();
            let hi = libc::pthread_get_stackaddr_np(me) as usize;
            let lo = hi.saturating_sub(libc::pthread_get_stacksize_np(me));
            if !teb.is_null() {
                teb::set_field(teb, teb::off::STACK_BASE, hi);
                teb::set_field(teb, teb::off::STACK_LIMIT, lo);
                teb::set_field(teb, teb::off::DEALLOCATION_STACK, lo);
                teb::set_field(teb, GUARANTEED_STACK_BYTES, 0u32);
                let my_fiber = teb::field::<usize>(teb, teb::off::FIBER_DATA) as *mut Fiber;
                if !my_fiber.is_null() {
                    (*my_fiber).save_stack(teb);
                    (*my_fiber).last_caller = caller;
                }
                teb::install(teb);
            }
            thread::install_current_thread_context(thread_obj);
            let _ = crate::call_guest8(start_info.start, start_info.param as u64, 0, 0, 0, 0, 0, 0, 0);
            thread::run_fls_callbacks();
            // Fiber start routine returned without calling `SwitchToFiber`:
            // hand TEB + ThreadObj back to the most recent caller fiber so it
            // resumes cleanly instead of deadlocking.
            let cur_teb = teb::current_raw();
            let cur_obj = thread::take_current_thread_context();
            let cur_fiber = if cur_teb.is_null() {
                std::ptr::null_mut()
            } else {
                teb::field::<usize>(cur_teb, teb::off::FIBER_DATA) as *mut Fiber
            };
            let resume_caller = if !cur_fiber.is_null() {
                (*cur_fiber).last_caller.take()
            } else {
                None
            };
            if let Some((caller_sync, caller_ptr)) = resume_caller {
                if !cur_teb.is_null() {
                    let cp = caller_ptr as *mut Fiber;
                    (*cp).restore_stack(cur_teb);
                    teb::set_fiber_data(cur_teb, caller_ptr);
                }
                teb::uninstall();
                caller_sync.send(FiberCmd::Resume {
                    teb: cur_teb,
                    thread_obj: cur_obj,
                    caller: None,
                });
            } else {
                teb::uninstall();
            }
        },
    }
    std::ptr::null_mut()
}

fn current_fiber_raw() -> usize {
    let t = teb::current();
    if t.is_null() {
        0
    } else {
        unsafe { teb::field::<usize>(t, teb::off::FIBER_DATA) }
    }
}

pub unsafe extern "win64" fn IsThreadAFiber() -> BOOL {
    (current_fiber_raw() != 0) as BOOL
}

pub unsafe extern "win64" fn ConvertThreadToFiberEx(param: *mut c_void, _flags: u32) -> *mut c_void {
    let t = teb::current();
    if !t.is_null() && teb::field::<usize>(t, teb::off::FIBER_DATA) != 0 {
        set_err(err::ERROR_ALREADY_EXISTS);
        return std::ptr::null_mut();
    }
    let mut fiber = Box::new(Fiber {
        data: param as usize,
        sync: Arc::new(FiberSync::new()),
        pthread: None,
        stack_base: 0,
        stack_limit: 0,
        stack_allocation: 0,
        stack_guarantee: 0,
        last_caller: None,
    });
    fiber.save_stack(t);
    let fiber = Box::into_raw(fiber);
    teb::set_fiber_data(t, fiber as usize);
    fiber.cast()
}

pub unsafe extern "win64" fn ConvertThreadToFiber(param: *mut c_void) -> *mut c_void {
    ConvertThreadToFiberEx(param, 0)
}

pub unsafe extern "win64" fn ConvertFiberToThread() -> BOOL {
    let t = teb::current();
    let f = if t.is_null() { 0 } else { teb::field::<usize>(t, teb::off::FIBER_DATA) };
    if f == 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    teb::set_fiber_data(t, 0);
    drop(Box::from_raw(f as *mut Fiber));
    TRUE
}

pub unsafe extern "win64" fn CreateFiberEx(
    commit: usize,
    reserve: usize,
    _flags: u32,
    start: Option<unsafe extern "win64" fn(*mut c_void)>,
    param: *mut c_void,
) -> *mut c_void {
    let Some(start_fn) = start else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    let page = 0x4000usize;
    let want = reserve.max(commit).max(4 * 1024 * 1024);
    let stack_size = (want + page - 1) & !(page - 1);

    let sync = Arc::new(FiberSync::new());
    let arg = Box::into_raw(Box::new(FiberStart {
        sync: Arc::clone(&sync),
        start: start_fn as usize,
        param: param as usize,
    }));

    let mut attr: libc::pthread_attr_t = std::mem::zeroed();
    libc::pthread_attr_init(&mut attr);
    let _ = libc::pthread_attr_setstacksize(&mut attr, stack_size);
    let mut tid: libc::pthread_t = std::mem::zeroed();
    let rc = libc::pthread_create(&mut tid, &attr, fiber_thread_main, arg as *mut c_void);
    libc::pthread_attr_destroy(&mut attr);
    if rc != 0 {
        drop(Box::from_raw(arg));
        set_err(err::ERROR_NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    }

    Box::into_raw(Box::new(Fiber {
        data: param as usize,
        sync,
        pthread: Some(tid),
        stack_base: 0,
        stack_limit: 0,
        stack_allocation: 0,
        stack_guarantee: 0,
        last_caller: None,
    })) as *mut c_void
}

pub unsafe extern "win64" fn CreateFiber(
    stack: usize,
    start: Option<unsafe extern "win64" fn(*mut c_void)>,
    param: *mut c_void,
) -> *mut c_void {
    CreateFiberEx(stack, stack, 0, start, param)
}

pub unsafe extern "win64" fn DeleteFiber(fiber: *mut c_void) {
    if !fiber.is_null() {
        let cur = current_fiber_raw();
        if fiber as usize == cur {
            thread::run_fls_callbacks();
            ExitThread(0);
        } else {
            let boxed = Box::from_raw(fiber as *mut Fiber);
            if let Some(tid) = boxed.pthread {
                let caller_teb = teb::current_raw();
                let (saved_base, saved_limit, saved_allocation, saved_guarantee, saved_fiber) = if !caller_teb.is_null() {
                    (
                        teb::field::<usize>(caller_teb, teb::off::STACK_BASE),
                        teb::field::<usize>(caller_teb, teb::off::STACK_LIMIT),
                        teb::field::<usize>(caller_teb, teb::off::DEALLOCATION_STACK),
                        teb::field::<u32>(caller_teb, GUARANTEED_STACK_BYTES),
                        teb::field::<usize>(caller_teb, teb::off::FIBER_DATA),
                    )
                } else {
                    (0, 0, 0, 0, 0)
                };
                let caller_obj = thread::take_current_thread_context();
                if !caller_teb.is_null() {
                    teb::uninstall();
                }
                boxed.sync.send(FiberCmd::Exit {
                    teb: caller_teb,
                    thread_obj: caller_obj.clone(),
                });
                let _ = libc::pthread_join(tid, std::ptr::null_mut());
                if !caller_teb.is_null() {
                    teb::set_field(caller_teb, teb::off::STACK_BASE, saved_base);
                    teb::set_field(caller_teb, teb::off::STACK_LIMIT, saved_limit);
                    teb::set_field(caller_teb, teb::off::DEALLOCATION_STACK, saved_allocation);
                    teb::set_field(caller_teb, GUARANTEED_STACK_BYTES, saved_guarantee);
                    teb::set_fiber_data(caller_teb, saved_fiber);
                    teb::install(caller_teb);
                }
                thread::install_current_thread_context(caller_obj);
            } else {
                boxed.sync.send(FiberCmd::Exit {
                    teb: std::ptr::null_mut(),
                    thread_obj: None,
                });
            }
        }
    }
}

pub unsafe extern "win64" fn SwitchToFiber(fiber: *mut c_void) {
    if fiber.is_null() {
        return;
    }
    let t = teb::current();
    let cur = if t.is_null() { 0 } else { teb::field::<usize>(t, teb::off::FIBER_DATA) };
    if cur == fiber as usize {
        return;
    }
    let old_ptr = if cur != 0 {
        cur as *mut Fiber
    } else {
        ConvertThreadToFiberEx(std::ptr::null_mut(), 0) as *mut Fiber
    };
    let new_ptr = fiber as *mut Fiber;
    if !t.is_null() {
        (*old_ptr).save_stack(t);
        (*new_ptr).restore_stack(t);
        teb::set_fiber_data(t, fiber as usize);
    }
    let old_sync = Arc::clone(&(*old_ptr).sync);
    let new_sync = Arc::clone(&(*new_ptr).sync);
    let thr_obj = thread::take_current_thread_context();
    teb::uninstall();
    new_sync.send(FiberCmd::Resume {
        teb: t,
        thread_obj: thr_obj,
        caller: Some((Arc::clone(&old_sync), old_ptr as usize)),
    });
    match old_sync.wait() {
        FiberCmd::Resume { teb: resumed_teb, thread_obj: resumed_obj, caller } => {
            if caller.is_some() {
                (*old_ptr).last_caller = caller;
            }
            if !resumed_teb.is_null() {
                teb::install(resumed_teb);
            }
            thread::install_current_thread_context(resumed_obj);
            thread::sched::flush_pending_qos();
        }
        FiberCmd::Exit { teb: exit_teb, thread_obj: exit_obj } => {
            if !exit_teb.is_null() {
                (*old_ptr).restore_stack(exit_teb);
                teb::set_fiber_data(exit_teb, old_ptr as usize);
                teb::install(exit_teb);
            }
            thread::install_current_thread_context(exit_obj);
            thread::run_fls_callbacks();
            let _ = thread::take_current_thread_context();
            if !exit_teb.is_null() {
                teb::uninstall();
            }
            libc::pthread_exit(std::ptr::null_mut());
        }
        FiberCmd::Idle => {
            libc::pthread_exit(std::ptr::null_mut());
        }
    }
}

// ---------------------------------------------------------------------------
// Events, mutexes, semaphores, waitable timers
// ---------------------------------------------------------------------------

pub(crate) unsafe fn sec_attr_inherit_flags(sec: *mut c_void) -> u32 {
    if sec.is_null() {
        return 0;
    }
    // SECURITY_ATTRIBUTES on x64: { nLength: u32, pad: u32, lpSecurityDescriptor: *mut c_void, bInheritHandle: BOOL }
    let inherit = std::ptr::read_unaligned((sec as *const u8).add(16) as *const BOOL);
    if inherit != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    }
}

fn named_create_with_flags<T: KObject>(
    name: Option<String>,
    handle_flags: u32,
    make: impl FnOnce(Option<String>) -> Arc<T>,
) -> HANDLE {
    // On Windows, a non-NULL pointer to an empty string (`""` / `L""`) creates an
    // unnamed kernel object (identical to passing NULL) rather than sharing a
    // single global `""` entry across callers.
    let Some(n) = name.filter(|s| !s.is_empty()) else {
        set_err(0);
        return handles::insert_with_flags(make(None), handle_flags);
    };
    let mut names = thread::defer_lock(handles::named_objects());
    if let Some(existing) = names.get(&n) {
        if existing.has_open_handles() {
            if existing.as_any().is::<T>() {
                let h = handles::insert_with_flags(existing.clone(), handle_flags);
                drop(names);
                set_err(err::ERROR_ALREADY_EXISTS);
                return h;
            }
            drop(names);
            set_err(err::ERROR_INVALID_HANDLE);
            return std::ptr::null_mut();
        }
        names.remove(&n);
    }
    let o = make(Some(n.clone()));
    let h = handles::insert_with_flags(o.clone(), handle_flags);
    names.insert(n, o);
    drop(names);
    set_err(0);
    h
}

fn named_open_with_flags<T: KObject>(name: Option<String>, inherit: BOOL) -> HANDLE {
    named_open_grant::<T>(name, inherit, 0)
}

fn named_open_grant<T: KObject>(name: Option<String>, inherit: BOOL, grant: u32) -> HANDLE {
    let Some(n) = name.filter(|s| !s.is_empty()) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    let handle_flags = if inherit != 0 { handles::HANDLE_FLAG_INHERIT } else { 0 };
    let mut names = thread::defer_lock(handles::named_objects());
    if let Some(o) = names.get(&n) {
        if o.has_open_handles() {
            if o.as_any().is::<T>() {
                return handles::insert_with_flags(o.clone(), handle_flags | grant);
            }
            drop(names);
            set_err(err::ERROR_INVALID_HANDLE);
            return std::ptr::null_mut();
        }
        names.remove(&n);
    }
    drop(names);
    set_err(err::ERROR_FILE_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn CreateEventW(sec: *mut c_void, manual: BOOL, initial: BOOL, name: LPCWSTR) -> HANDLE {
    named_create_with_flags(from_wide_opt(name), sec_attr_inherit_flags(sec), |n| {
        Arc::new(Event::new(manual != 0, initial != 0, n))
    })
}
pub unsafe extern "win64" fn CreateEventA(sec: *mut c_void, manual: BOOL, initial: BOOL, name: LPCSTR) -> HANDLE {
    named_create_with_flags(from_ansi_opt(name), sec_attr_inherit_flags(sec), |n| {
        Arc::new(Event::new(manual != 0, initial != 0, n))
    })
}
const CREATE_EVENT_MANUAL_RESET: u32 = 1;
const CREATE_EVENT_INITIAL_SET: u32 = 2;
pub unsafe extern "win64" fn CreateEventExW(sec: *mut c_void, name: LPCWSTR, flags: u32, access: u32) -> HANDLE {
    if (flags & !(CREATE_EVENT_MANUAL_RESET | CREATE_EVENT_INITIAL_SET)) != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    named_create_with_flags(from_wide_opt(name), sec_attr_inherit_flags(sec) | handles::event_flags(access), |n| {
        Arc::new(Event::new(flags & CREATE_EVENT_MANUAL_RESET != 0, flags & CREATE_EVENT_INITIAL_SET != 0, n))
    })
}
pub unsafe extern "win64" fn CreateEventExA(sec: *mut c_void, name: LPCSTR, flags: u32, access: u32) -> HANDLE {
    if (flags & !(CREATE_EVENT_MANUAL_RESET | CREATE_EVENT_INITIAL_SET)) != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    named_create_with_flags(from_ansi_opt(name), sec_attr_inherit_flags(sec) | handles::event_flags(access), |n| {
        Arc::new(Event::new(flags & CREATE_EVENT_MANUAL_RESET != 0, flags & CREATE_EVENT_INITIAL_SET != 0, n))
    })
}
pub unsafe extern "win64" fn OpenEventW(access: u32, inherit: BOOL, name: LPCWSTR) -> HANDLE {
    named_open_grant::<Event>(from_wide_opt(name), inherit, handles::event_flags(access))
}
pub unsafe extern "win64" fn OpenEventA(access: u32, inherit: BOOL, name: LPCSTR) -> HANDLE {
    named_open_grant::<Event>(from_ansi_opt(name), inherit, handles::event_flags(access))
}

fn with_event(h: HANDLE, f: impl FnOnce(&Event)) -> BOOL {
    match handles::with_event(h, |event| {
        handles::event_access(h, handles::EVENT_MODIFY_STATE).map(|_| f(event))
    }).unwrap_or(Err(err::ERROR_INVALID_HANDLE)) {
        Ok(()) => TRUE,
        Err(code) => {
            set_err(code);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn SetEvent(h: HANDLE) -> BOOL {
    with_event(h, |e| e.set())
}
pub unsafe extern "win64" fn ResetEvent(h: HANDLE) -> BOOL {
    with_event(h, |e| e.reset())
}
pub unsafe extern "win64" fn PulseEvent(h: HANDLE) -> BOOL {
    with_event(h, |e| e.pulse())
}

fn new_mutex(owned: bool, name: Option<String>) -> Arc<MutexObj> {
    let tid = teb::thread_id();
    Arc::new(if owned { MutexObj::new(tid, 1, name) } else { MutexObj::new(0, 0, name) })
}

const CREATE_MUTEX_INITIAL_OWNER: u32 = 1;
pub unsafe extern "win64" fn CreateMutexW(sec: *mut c_void, owned: BOOL, name: LPCWSTR) -> HANDLE {
    named_create_with_flags(from_wide_opt(name), sec_attr_inherit_flags(sec), |n| new_mutex(owned != 0, n))
}
pub unsafe extern "win64" fn CreateMutexA(sec: *mut c_void, owned: BOOL, name: LPCSTR) -> HANDLE {
    named_create_with_flags(from_ansi_opt(name), sec_attr_inherit_flags(sec), |n| new_mutex(owned != 0, n))
}
pub unsafe extern "win64" fn CreateMutexExW(sec: *mut c_void, name: LPCWSTR, flags: u32, _a: u32) -> HANDLE {
    if (flags & !CREATE_MUTEX_INITIAL_OWNER) != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    named_create_with_flags(from_wide_opt(name), sec_attr_inherit_flags(sec), |n| {
        new_mutex(flags & CREATE_MUTEX_INITIAL_OWNER != 0, n)
    })
}
// Wine 12.0-rc2 dlls/kernelbase/sync.c and dlls/kernel32/sync.c.
// ANSI variants share the same named object registry and flag validation.
pub unsafe extern "win64" fn CreateMutexExA(sec: LPVOID, name: LPCSTR, flags: u32, access: u32) -> HANDLE {
    let w = from_ansi_opt(name).map(|n| to_wide_z(&n));
    CreateMutexExW(sec, w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), flags, access)
}
pub unsafe extern "win64" fn OpenMutexW(_a: u32, inherit: BOOL, name: LPCWSTR) -> HANDLE {
    named_open_with_flags::<MutexObj>(from_wide_opt(name), inherit)
}
pub unsafe extern "win64" fn OpenMutexA(_a: u32, inherit: BOOL, name: LPCSTR) -> HANDLE {
    named_open_with_flags::<MutexObj>(from_ansi_opt(name), inherit)
}
pub unsafe extern "win64" fn ReleaseMutex(h: HANDLE) -> BOOL {
    match handles::get_as::<MutexObj>(h) {
        Some(m) if m.release(teb::thread_id()) => TRUE,
        Some(_) => {
            set_err(err::ERROR_NOT_OWNER);
            FALSE
        }
        None => {
            set_err(err::ERROR_INVALID_HANDLE);
            FALSE
        }
    }
}

fn new_sem(initial: i32, max: i32, name: Option<String>) -> Arc<Semaphore> {
    Arc::new(Semaphore::new(initial, max, name))
}

pub unsafe extern "win64" fn CreateSemaphoreW(sec: *mut c_void, initial: i32, max: i32, name: LPCWSTR) -> HANDLE {
    if max <= 0 || initial < 0 || initial > max {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    named_create_with_flags(from_wide_opt(name), sec_attr_inherit_flags(sec), |n| new_sem(initial, max, n))
}
pub unsafe extern "win64" fn CreateSemaphoreA(s: *mut c_void, initial: i32, max: i32, name: LPCSTR) -> HANDLE {
    let w = from_ansi_opt(name).map(|n| to_wide_z(&n));
    CreateSemaphoreW(s, initial, max, w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()))
}
pub unsafe extern "win64" fn CreateSemaphoreExW(s: *mut c_void, initial: i32, max: i32, name: LPCWSTR, flags: u32, _a: u32) -> HANDLE {
    if flags != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    CreateSemaphoreW(s, initial, max, name)
}
pub unsafe extern "win64" fn CreateSemaphoreExA(
    sec: LPVOID, initial: i32, max: i32, name: LPCSTR, flags: u32, access: u32,
) -> HANDLE {
    let w = from_ansi_opt(name).map(|n| to_wide_z(&n));
    CreateSemaphoreExW(sec, initial, max, w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), flags, access)
}
pub unsafe extern "win64" fn OpenSemaphoreW(_a: u32, inherit: BOOL, name: LPCWSTR) -> HANDLE {
    named_open_with_flags::<Semaphore>(from_wide_opt(name), inherit)
}
pub unsafe extern "win64" fn OpenSemaphoreA(_a: u32, inherit: BOOL, name: LPCSTR) -> HANDLE {
    named_open_with_flags::<Semaphore>(from_ansi_opt(name), inherit)
}
pub unsafe extern "win64" fn ReleaseSemaphore(h: HANDLE, n: i32, prev: *mut i32) -> BOOL {
    match handles::with_semaphore(h, |s| {
        if n <= 0 {
            Err(err::ERROR_INVALID_PARAMETER)
        } else {
            s.release(n).ok_or(err::ERROR_TOO_MANY_POSTS)
        }
    }) {
        Some(Ok(p)) => {
            if !prev.is_null() {
                std::ptr::write_unaligned(prev, p);
            }
            TRUE
        }
        Some(Err(e)) => {
            set_err(e);
            FALSE
        }
        None => {
            set_err(err::ERROR_INVALID_HANDLE);
            FALSE
        }
    }
}

const CREATE_WAITABLE_TIMER_MANUAL_RESET: u32 = 1;
const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 2;

pub unsafe extern "win64" fn CreateWaitableTimerExW(sec: *mut c_void, name: LPCWSTR, flags: u32, _access: u32) -> HANDLE {
    if (flags & !(CREATE_WAITABLE_TIMER_MANUAL_RESET | CREATE_WAITABLE_TIMER_HIGH_RESOLUTION)) != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    named_create_with_flags(from_wide_opt(name), sec_attr_inherit_flags(sec), |n| {
        Arc::new(handles::WaitableTimer::new(flags & CREATE_WAITABLE_TIMER_MANUAL_RESET != 0, n))
    })
}

pub unsafe extern "win64" fn CreateWaitableTimerExA(sec: *mut c_void, name: LPCSTR, flags: u32, _access: u32) -> HANDLE {
    if (flags & !(CREATE_WAITABLE_TIMER_MANUAL_RESET | CREATE_WAITABLE_TIMER_HIGH_RESOLUTION)) != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    named_create_with_flags(from_ansi_opt(name), sec_attr_inherit_flags(sec), |n| {
        Arc::new(handles::WaitableTimer::new(flags & CREATE_WAITABLE_TIMER_MANUAL_RESET != 0, n))
    })
}

pub unsafe extern "win64" fn CreateWaitableTimerW(s: *mut c_void, manual: BOOL, name: LPCWSTR) -> HANDLE {
    CreateWaitableTimerExW(s, name, if manual != 0 { CREATE_WAITABLE_TIMER_MANUAL_RESET } else { 0 }, 0)
}

pub unsafe extern "win64" fn CreateWaitableTimerA(s: *mut c_void, manual: BOOL, name: LPCSTR) -> HANDLE {
    CreateWaitableTimerExA(s, name, if manual != 0 { CREATE_WAITABLE_TIMER_MANUAL_RESET } else { 0 }, 0)
}

pub unsafe extern "win64" fn OpenWaitableTimerW(_access: u32, inherit: BOOL, name: LPCWSTR) -> HANDLE {
    named_open_with_flags::<handles::WaitableTimer>(from_wide_opt(name), inherit)
}
pub unsafe extern "win64" fn OpenWaitableTimerA(_access: u32, inherit: BOOL, name: LPCSTR) -> HANDLE {
    named_open_with_flags::<handles::WaitableTimer>(from_ansi_opt(name), inherit)
}

struct TimerApcData {
    routine: usize,
    user_arg: usize,
}

unsafe extern "win64" fn timer_apc_adapter(arg: usize) {
    let data = Arc::from_raw(arg as *const TimerApcData);
    let ft = now_filetime();
    crate::call_guest8(
        data.routine,
        data.user_arg as u64,
        ft as u32 as u64,
        (ft >> 32) as u32 as u64,
        0,
        0,
        0,
        0,
        0,
    );
}

struct ScheduledWaitableTimer {
    due: std::time::Instant,
    timer: std::sync::Weak<handles::WaitableTimer>,
    timer_ptr: usize,
    generation: u64,
    period: Option<std::time::Duration>,
    apc: Option<TimerApc>,
}

impl PartialEq for ScheduledWaitableTimer {
    fn eq(&self, other: &Self) -> bool {
        self.due == other.due && self.timer_ptr == other.timer_ptr && self.generation == other.generation
    }
}
impl Eq for ScheduledWaitableTimer {}
impl PartialOrd for ScheduledWaitableTimer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for ScheduledWaitableTimer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.due.cmp(&self.due) // min-heap by due time
    }
}

// Shared Win32/NT timer state. Wine 12.0-rc2 dlls/ntdll/unix/sync.c
// NtQueryTimer reports the remaining interval in 100 ns units and a
// non-consuming snapshot of the signaled state. Take the scheduler lock
// before the wait lock whenever both are needed. Do not hold either when
// waking waiters or delivering a previously requested Win32 completion.
type TimerApc = (Arc<TimerApcData>, Arc<ThreadObj>);

static TIMER_HEAP: std::sync::Mutex<std::collections::BinaryHeap<ScheduledWaitableTimer>> =
    std::sync::Mutex::new(std::collections::BinaryHeap::new());
static TIMER_CHANGED: std::sync::Condvar = std::sync::Condvar::new();

fn queue_timer_apc(apc: Option<TimerApc>) {
    if let Some((data, target)) = apc {
        let raw = Arc::into_raw(data) as usize;
        thread::queue_apc(&target, timer_apc_adapter, raw);
    }
}

fn waitable_timer_worker() {
    loop {
        let (timer, apc) = {
            let mut heap = TIMER_HEAP.lock().unwrap();
            loop {
                let now = std::time::Instant::now();
                match heap.peek() {
                    None => {
                        heap = TIMER_CHANGED.wait(heap).unwrap();
                    }
                    Some(e) if e.due > now => {
                        let delay = e.due - now;
                        heap = TIMER_CHANGED.wait_timeout(heap, delay).unwrap().0;
                    }
                    Some(_) => {
                        let mut entry = heap.pop().unwrap();
                        let Some(timer) = entry.timer.upgrade() else {
                            continue;
                        };
                        {
                            let wait = handles::wait_lock();
                            if *timer.generation.get(&wait) != entry.generation {
                                continue;
                            }
                            *timer.signaled.get(&wait) = true;
                        }
                        let apc = entry.apc.clone();
                        if let Some(period) = entry.period {
                            entry.due = (entry.due + period).max(std::time::Instant::now());
                            heap.push(entry);
                        }
                        break (timer, apc);
                    }
                }
            }
        };
        timer.notify();
        queue_timer_apc(apc);
    }
}

fn start_waitable_timer_worker() -> Result<(), u32> {
    static STARTED: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
    let mut started = thread::defer_lock(&STARTED);
    if !*started {
        std::thread::Builder::new()
            .name("win32-waitable-timer".into())
            .spawn(waitable_timer_worker)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        *started = true;
    }
    Ok(())
}

fn schedule_waitable_timer(
    timer: Arc<handles::WaitableTimer>,
    due: i64,
    period: i32,
    apc: Option<TimerApc>,
) -> Result<bool, u32> {
    if period < 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let ticks = if due < 0 {
        due.unsigned_abs()
    } else {
        (due as u64).saturating_sub(now_filetime())
    };
    let delay = std::time::Duration::new(ticks / 10_000_000, (ticks % 10_000_000) as u32 * 100);
    let period = (period > 0).then(|| std::time::Duration::from_millis(period as u64));
    let deadline = if delay.is_zero() { period } else { Some(delay) };
    let first = if let Some(interval) = deadline {
        let when = std::time::Instant::now()
            .checked_add(interval)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        start_waitable_timer_worker()?;
        Some(when)
    } else {
        None
    };
    let timer_ptr = Arc::as_ptr(&timer) as usize;
    let previous = {
        let mut heap = thread::defer_lock(&TIMER_HEAP);
        if first.is_some() {
            heap.try_reserve(1).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        }
        let (previous, generation) = {
            let wait = handles::wait_lock();
            let previous = std::mem::replace(timer.signaled.get(&wait), delay.is_zero());
            let generation = timer.generation.get(&wait);
            *generation = generation.wrapping_add(1);
            (previous, *generation)
        };
        heap.retain(|e| e.timer_ptr != timer_ptr);
        if let Some(due) = first {
            heap.push(ScheduledWaitableTimer {
                due,
                timer: Arc::downgrade(&timer),
                timer_ptr,
                generation,
                period,
                apc: apc.clone(),
            });
        }
        previous
    };
    TIMER_CHANGED.notify_one();
    if delay.is_zero() {
        queue_timer_apc(apc);
        timer.notify();
    }
    Ok(previous)
}

pub(crate) fn set_waitable_timer(
    timer: Arc<handles::WaitableTimer>,
    due: i64,
    period: i32,
) -> Result<bool, u32> {
    schedule_waitable_timer(timer, due, period, None)
}

pub(crate) fn cancel_waitable_timer(timer: Arc<handles::WaitableTimer>) -> bool {
    let timer_ptr = Arc::as_ptr(&timer) as usize;
    let mut heap = thread::defer_lock(&TIMER_HEAP);
    let signaled = {
        let wait = handles::wait_lock();
        let generation = timer.generation.get(&wait);
        *generation = generation.wrapping_add(1);
        *timer.signaled.get(&wait)
    };
    heap.retain(|e| e.timer_ptr != timer_ptr);
    drop(heap);
    TIMER_CHANGED.notify_one();
    signaled
}

pub(crate) fn waitable_timer_info(timer: Arc<handles::WaitableTimer>) -> (i64, bool) {
    let timer_ptr = Arc::as_ptr(&timer) as usize;
    let heap = thread::defer_lock(&TIMER_HEAP);
    let wait = handles::wait_lock();
    let generation = *timer.generation.get(&wait);
    let ticks = heap.iter()
        .find(|e| e.timer_ptr == timer_ptr && e.generation == generation)
        .map_or(0, |e| e.due.saturating_duration_since(std::time::Instant::now()).as_nanos() / 100);
    (ticks.min(i64::MAX as u128) as i64, *timer.signaled.get(&wait))
}

pub unsafe extern "win64" fn SetWaitableTimer(
    h: HANDLE,
    due_time: *const i64,
    period: i32,
    completion_routine: Option<handles::TimerApcRoutine>,
    arg_to_completion: *mut c_void,
    _resume: BOOL,
) -> BOOL {
    if due_time.is_null() || period < 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(timer) = handles::get_as::<handles::WaitableTimer>(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let mut bytes = [0u8; 8];
    if !super::memory::guest_io_accessible(due_time as usize, 8, false)
        || super::memory::read_guest_io_bytes(due_time.cast(), &mut bytes).is_err()
    {
        set_err(err::ERROR_NOACCESS);
        return FALSE;
    }
    let due = i64::from_le_bytes(bytes);
    let result = if let Some(cb) = completion_routine {
        let Some(target) = thread::current_thread_object() else {
            set_err(err::ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let data = Arc::new(TimerApcData {
            routine: cb as usize,
            user_arg: arg_to_completion as usize,
        });
        schedule_waitable_timer(timer, due, period, Some((data, target)))
    } else {
        set_waitable_timer(timer, due, period)
    };
    match result {
        Ok(_) => TRUE,
        Err(error) => {
            set_err(error);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn SetWaitableTimerEx(
    h: HANDLE,
    due_time: *const i64,
    period: i32,
    completion_routine: Option<handles::TimerApcRoutine>,
    arg_to_completion: *mut c_void,
    _wake_context: *mut c_void,
    _tolerable_delay: u32,
) -> BOOL {
    SetWaitableTimer(h, due_time, period, completion_routine, arg_to_completion, FALSE)
}

pub unsafe extern "win64" fn CancelWaitableTimer(h: HANDLE) -> BOOL {
    let Some(timer) = handles::get_as::<handles::WaitableTimer>(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    cancel_waitable_timer(timer);
    TRUE
}

pub unsafe extern "win64" fn CloseHandle(h: HANDLE) -> BOOL {
    if handles::is_protected_from_close(h) {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if crate::kernel32::file::close_handle_hook(h) || handles::close(h) {
        TRUE
    } else {
        log::debug!("CloseHandle({h:p}): invalid handle");
        set_err(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum DuplicateError {
    InvalidHandle,
    AccessDenied,
    InvalidParameter,
    NoAccess,
}

// Wine 12.0-rc2 server/handle.c duplicate_handle and dup_handle
// (Copyright 1998 Alexandre Julliard, LGPL-2.1-or-later). Section, console
// and keyed-event grants participate in native and Win32 duplication alike.
pub(crate) unsafe fn duplicate_object_inner(
    sp: HANDLE,
    src: HANDLE,
    tp: HANDLE,
    out: *mut HANDLE,
    handle_flags: u32,
    options: u32,
    access: u32,
) -> Result<(), DuplicateError> {
    duplicate_object_with(sp, src, tp, out, handle_flags, options, access, |output, handle| {
        output.publish([&(handle as usize).to_le_bytes()])
    })
}

// A broker can recheck the destination at publication without holding its
// lock across object open or rollback (both may reenter the broker).
pub(crate) unsafe fn duplicate_object_with(
    sp: HANDLE,
    src: HANDLE,
    tp: HANDLE,
    out: *mut HANDLE,
    handle_flags: u32,
    options: u32,
    access: u32,
    publish: impl FnOnce(&super::guest::OutputBatch<1>, HANDLE) -> bool,
) -> Result<(), DuplicateError> {
    use super::guest::OutputBatch;
    const DUPLICATE_CLOSE_SOURCE: u32 = 1;
    const DUPLICATE_SAME_ACCESS: u32 = 2;
    const DUPLICATE_SAME_ATTRIBUTES: u32 = 4;
    if (options & !(DUPLICATE_CLOSE_SOURCE | DUPLICATE_SAME_ACCESS | DUPLICATE_SAME_ATTRIBUTES)) != 0 {
        return Err(DuplicateError::InvalidParameter);
    }
    if !crate::kernel32::process::is_self(sp) {
        if handles::get_as::<crate::kernel32::process::ChildProcessObj>(sp).is_some() {
            return Err(DuplicateError::AccessDenied);
        }
        return Err(DuplicateError::InvalidHandle);
    }
    // Special Windows idiom: target process NULL + target handle NULL + DUPLICATE_CLOSE_SOURCE
    // closes the source handle without creating a duplicate.
    let close_only = tp.is_null() && out.is_null() && (options & DUPLICATE_CLOSE_SOURCE) != 0;
    if !close_only && !crate::kernel32::process::is_self(tp) {
        if handles::get_as::<crate::kernel32::process::ChildProcessObj>(tp).is_some() {
            return Err(DuplicateError::AccessDenied);
        }
        return Err(DuplicateError::InvalidHandle);
    }
    let (obj, is_pseudo): (Arc<dyn KObject>, bool) = if src == handles::CURRENT_THREAD {
        (thread::ensure_current_thread_object() as Arc<dyn KObject>, true)
    } else if src == handles::CURRENT_PROCESS {
        (crate::kernel32::process::current_process_object() as Arc<dyn KObject>, true)
    } else if let Some(o) = handles::get(src) {
        (o, false)
    } else {
        return Err(DuplicateError::InvalidHandle);
    };
    let result = (|| {
        if close_only || out.is_null() {
            return Ok(());
        }
        let output = OutputBatch::capture([(out as usize, std::mem::size_of::<HANDLE>())])
            .ok_or(DuplicateError::NoAccess)?;
        let _defer = crate::thread::TerminateDeferGuard::enter();
        let _opening = crate::ntdll::passive582::reserve_duplicate(&*obj)?;
        let obj = if options & DUPLICATE_SAME_ACCESS == 0 {
            let obj = super::file::duplicate_mapping_grant(obj, access)?;
            let obj = crate::ntdll::passive582::duplicate_grant(obj, access)?;
            let obj = crate::ntdll::lpc::duplicate_grant(obj, access)?;
            let obj = crate::misc::win32u::kmt::dispmgr496::duplicate_grant(obj, access)?;
            let obj = crate::misc::win32u::kmt::duplicate_resource_grant(obj, access)?;
            let obj = crate::misc::win32u::sink68::duplicate_sink_grant(obj, access)?;
            let obj = crate::misc::win32u::share286::duplicate_grant(obj, access)?;
            crate::ntdll::duplicate_keyed_grant(obj, access)?
        } else {
            obj
        };
        let flags = if (options & DUPLICATE_SAME_ATTRIBUTES) == 0 {
            handle_flags
        } else if is_pseudo {
            0
        } else {
            handles::get_flags(src).ok_or(DuplicateError::InvalidHandle)?
        };
        let grant = crate::ntdll::user_process::duplicate_grant(
            src, &*obj, access, options & DUPLICATE_SAME_ACCESS != 0,
        )?;
        let mut flags = flags;
        if obj.as_any().is::<Event>() {
            let old = handles::event_grant(src).ok_or(DuplicateError::InvalidHandle)?;
            let previous = handles::event_flags(old);
            let denied = if options & DUPLICATE_SAME_ACCESS != 0 || access == 0x0200_0000 {
                previous
            } else {
                handles::event_flags(access)
            };
            if previous & !denied != 0 {
                return Err(DuplicateError::AccessDenied);
            }
            flags |= denied;
        }
        let duplicate = handles::insert_with_flags(obj.clone(), flags);
        if let Some(mask) = grant {
            crate::ntdll::user_process::record_handle_access(duplicate, mask);
        }
        if !publish(&output, duplicate) {
            handles::close_owned(duplicate, &*obj);
            return Err(DuplicateError::NoAccess);
        }
        Ok(())
    })();
    // DUPLICATE_CLOSE_SOURCE also applies when the duplication attempt fails.
    if (options & DUPLICATE_CLOSE_SOURCE) != 0 && !is_pseudo && !handles::is_protected_from_close(src) {
        handles::close(src);
    }
    result
}

pub unsafe extern "win64" fn DuplicateHandle(
    sp: HANDLE,
    src: HANDLE,
    tp: HANDLE,
    out: *mut HANDLE,
    access: u32,
    inherit: BOOL,
    options: u32,
) -> BOOL {
    let flags = if inherit != 0 { handles::HANDLE_FLAG_INHERIT } else { 0 };
    match duplicate_object_inner(sp, src, tp, out, flags, options, access) {
        Ok(()) => TRUE,
        Err(e) => {
            set_err(match e {
                DuplicateError::InvalidHandle => err::ERROR_INVALID_HANDLE,
                DuplicateError::AccessDenied => err::ERROR_ACCESS_DENIED,
                DuplicateError::InvalidParameter => err::ERROR_INVALID_PARAMETER,
                DuplicateError::NoAccess => err::ERROR_NOACCESS,
            });
            FALSE
        }
    }
}

pub unsafe extern "win64" fn SetHandleInformation(h: HANDLE, mask: u32, flags: u32) -> BOOL {
    let valid_mask = handles::HANDLE_FLAG_INHERIT | handles::HANDLE_FLAG_PROTECT_FROM_CLOSE;
    if (mask & !valid_mask) != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if handles::set_flags(h, mask, flags)
        || crate::misc::ws2_32::set_socket_handle_flags(h, mask, flags)
    {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn GetHandleInformation(h: HANDLE, f: *mut u32) -> BOOL {
    if f.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    match handles::get_flags(h).or_else(|| crate::misc::ws2_32::get_socket_handle_flags(h)) {
        Some(v) => {
            if !super::memory::guest_io_accessible(f as usize, 4, true)
                || super::memory::write_guest_io_bytes(f.cast(), &v.to_le_bytes()).is_err()
            {
                set_err(err::ERROR_NOACCESS);
                return FALSE;
            }
            TRUE
        }
        None => {
            set_err(err::ERROR_INVALID_HANDLE);
            FALSE
        }
    }
}

// ---------------------------------------------------------------------------
// Waiting
// ---------------------------------------------------------------------------

pub(crate) unsafe fn resolve_waitables(
    hs: *const HANDLE,
    count: usize,
    all: bool,
) -> Result<handles::WaitableList, u32> {
    use super::{memory, module};
    if !(1..=64).contains(&count) || hs.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut raw = [0u8; 64 * 8];
    let bytes = &mut raw[..count * 8];
    if !memory::guest_io_accessible(hs as usize, bytes.len(), false)
        || memory::read_guest_io_bytes(hs.cast(), bytes).is_err()
    {
        return Err(err::ERROR_NOACCESS);
    }
    let mut out = handles::WaitableList::with_capacity(count);
    let mut identities = [0usize; 64];
    for (index, slot) in bytes.chunks_exact(8).enumerate() {
        let h = usize::from_le_bytes(slot.try_into().unwrap()) as HANDLE;
        let obj = module::kernel_object(h).ok_or(err::ERROR_INVALID_HANDLE)?;
        if obj.as_any().is::<Event>() {
            handles::event_access(h, handles::EVENT_SYNCHRONIZE)?;
        }
        if obj.waitable().is_none() {
            return Err(obj.wait_error());
        }
        if all {
            // Two grants over the same object must not consume its signal
            // twice. Keep the original grant for access and wait checks.
            let id = module::object_identity(&obj);
            if identities[..index].contains(&id) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            identities[index] = id;
        }
        out.push(obj);
    }
    Ok(out)
}

fn wait_result_code(r: WaitResult) -> u32 {
    match r {
        WaitResult::Object(i) => WAIT_OBJECT_0 + i as u32,
        WaitResult::Abandoned(i) => WAIT_ABANDONED_0 + i as u32,
        WaitResult::Timeout => WAIT_TIMEOUT,
        WaitResult::IoCompletion => WAIT_IO_COMPLETION,
        WaitResult::Failed(e) => {
            set_err(e);
            WAIT_FAILED
        }
    }
}

pub unsafe extern "win64" fn WaitForSingleObjectEx(h: HANDLE, ms: u32, alertable: BOOL) -> u32 {
    thread::sched::flush_pending_qos();
    if h == handles::CURRENT_PROCESS {
        // Waiting on our own process never completes, except via APC interruption or timeout.
        let timeout = (ms != INFINITE).then(|| std::time::Duration::from_millis(ms as u64));
        if alertable != 0 {
            if handles::alertable_sleep_duration(timeout) {
                return WAIT_IO_COMPLETION;
            }
            return WAIT_TIMEOUT;
        }
        if ms == INFINITE {
            loop {
                std::thread::park();
            }
        }
        crate::kernel32::time::sleep_ms(ms);
        return WAIT_TIMEOUT;
    }
    let timeout = (ms != INFINITE).then(|| std::time::Duration::from_millis(ms as u64));
    let t0 = if ms != 0 { crate::hitch::span_begin() } else { 0 };
    let res = handles::wait_single_handle(h, timeout, alertable != 0);
    crate::hitch::span_end(t0, crate::hitch::SPAN_OBJ_WAIT);
    thread::sched::flush_pending_qos();
    if matches!(res, WaitResult::Failed(err::ERROR_INVALID_HANDLE)) {
        log::debug!("WaitForSingleObject on invalid handle {h:p}");
    }
    wait_result_code(res)
}

pub unsafe extern "win64" fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32 {
    WaitForSingleObjectEx(h, ms, FALSE)
}

pub unsafe extern "win64" fn WaitForMultipleObjectsEx(n: u32, hs: *const HANDLE, all: BOOL, ms: u32, alertable: BOOL) -> u32 {
    thread::sched::flush_pending_qos();
    match resolve_waitables(hs, n as usize, all != 0) {
        Ok(objs) => {
            let slice = objs.as_slice();
            let t0 = if ms != 0 { crate::hitch::span_begin() } else { 0 };
            let r = wait_result_code(handles::wait_for(slice, all != 0, ms, alertable != 0));
            crate::hitch::span_end(t0, crate::hitch::SPAN_OBJ_WAIT);
            thread::sched::flush_pending_qos();
            r
        }
        Err(e) => {
            set_err(e);
            WAIT_FAILED
        }
    }
}

pub unsafe extern "win64" fn WaitForMultipleObjects(n: u32, hs: *const HANDLE, all: BOOL, ms: u32) -> u32 {
    WaitForMultipleObjectsEx(n, hs, all, ms, FALSE)
}

pub unsafe extern "win64" fn SignalObjectAndWait(sig: HANDLE, wait: HANDLE, ms: u32, alertable: BOOL) -> u32 {
    // Validate the wait target BEFORE mutating `sig`, so an invalid wait handle never
    // leaves `sig` signaled or released as a side effect.
    if wait != handles::CURRENT_PROCESS {
        let Some(target) = handles::get(wait) else {
            set_err(err::ERROR_INVALID_HANDLE);
            return WAIT_FAILED;
        };
        if target.waitable().is_none() {
            set_err(target.wait_error());
            return WAIT_FAILED;
        }
        if target.as_any().is::<Event>() {
            if let Err(code) = handles::event_access(wait, handles::EVENT_SYNCHRONIZE) {
                set_err(code);
                return WAIT_FAILED;
            }
        }
    }
    if let Some(e) = handles::get_as::<Event>(sig) {
        if let Err(code) = handles::event_access(sig, handles::EVENT_MODIFY_STATE) {
            set_err(code);
            return WAIT_FAILED;
        }
        e.set();
    } else if let Some(m) = handles::get_as::<MutexObj>(sig) {
        if !m.release(teb::thread_id()) {
            set_err(err::ERROR_NOT_OWNER);
            return WAIT_FAILED;
        }
    } else if let Some(s) = handles::get_as::<Semaphore>(sig) {
        if s.release(1).is_none() {
            set_err(err::ERROR_TOO_MANY_POSTS);
            return WAIT_FAILED;
        }
    } else {
        set_err(err::ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    }
    WaitForSingleObjectEx(wait, ms, alertable)
}

#[cfg(test)]
mod tests {
    use super::*;
    mod duplicate_tests;

    #[test]
    fn ideal_processor_is_a_hint_and_accepts_unaligned_aliases() {
        unsafe {
            let h = GetCurrentThread();
            let mut storage = [0x5au8; 6];
            let p = storage.as_mut_ptr().add(1);
            let old = SetThreadIdealProcessor(h, NO_IDEAL_PROCESSOR);
            assert_ne!(old, u32::MAX);
            p.cast::<u32>().write_unaligned(0);
            assert_eq!(SetThreadIdealProcessorEx(h, p.cast(), p), TRUE);
            assert_eq!(p.cast::<u32>().read_unaligned(), NO_IDEAL_PROCESSOR << 16);
            assert_eq!(SetThreadIdealProcessor(h, 65), u32::MAX);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            p.cast::<u32>().write_unaligned(1);
            assert_eq!(SetThreadIdealProcessorEx(h, p.cast(), p), FALSE);
            assert_eq!(p.cast::<u32>().read_unaligned(), 1);
            assert_eq!(GetThreadIdealProcessorEx(h, p), TRUE);
            assert_eq!(p.cast::<u32>().read_unaligned(), 0);
            assert_eq!(SetThreadIdealProcessor(h, old), 0);
            assert_eq!(GetThreadIdealProcessorEx(std::ptr::null_mut(), p), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!((storage[0], storage[5]), (0x5a, 0x5a));
        }
    }

    #[test]
    fn process_boost_policy_supersedes_thread_override() {
        use crate::kernel32::process::{GetCurrentProcess, GetProcessPriorityBoost, SetProcessPriorityBoost};
        unsafe {
            let h = GetCurrentThread();
            let process = GetCurrentProcess();
            let mut old = 0;
            let mut local = 0;
            assert_eq!(GetProcessPriorityBoost(process, &mut old), TRUE);
            assert_eq!(GetThreadPriorityBoost(h, &mut local), TRUE);
            let mut buf = [0x55u8; 6];
            let value = buf.as_mut_ptr().add(1).cast::<BOOL>();
            assert_eq!(SetThreadPriorityBoost(h, 1 - old), TRUE);
            assert_eq!(GetThreadPriorityBoost(h, value), TRUE);
            assert_eq!(value.read_unaligned(), 1 - old);
            assert_eq!(SetProcessPriorityBoost(process, old), TRUE);
            assert_eq!(GetThreadPriorityBoost(h, value), TRUE);
            assert_eq!(value.read_unaligned(), old);
            assert_eq!(SetThreadPriorityBoost(h, local), TRUE);
            assert_eq!((buf[0], buf[5]), (0x55, 0x55));
        }
    }

    #[test]
    fn stack_guarantee_tls_and_thread_owner() {
        unsafe {
            let mut bytes = [0u8; 18];
            let low = bytes.as_mut_ptr().add(1).cast::<usize>();
            let high = low.add(1);
            GetCurrentThreadStackLimits(low, high);
            assert!(high.read_unaligned() > low.read_unaligned() + 8192);
            let size = low.cast::<u32>();
            size.write_unaligned(1);
            assert_eq!(SetThreadStackGuarantee(size), TRUE);
            let previous = size.read_unaligned();
            size.write_unaligned(0);
            assert_eq!(SetThreadStackGuarantee(size), TRUE);
            assert_eq!(size.read_unaligned(), previous.max(8192));
            size.write_unaligned(u32::MAX);
            assert_eq!(SetThreadStackGuarantee(size), FALSE);
            assert_eq!(size.read_unaligned(), previous.max(8192));
            teb::set_field(teb::current(), GUARANTEED_STACK_BYTES, previous);

            let i = TlsAllocInternal();
            assert_ne!(i, u32::MAX);
            assert_eq!(TlsSetValue(i, size.cast()), TRUE);
            assert_eq!(TlsGetValue(i), size.cast());
            assert_eq!(TlsFreeInternal(i), TRUE);
            assert_eq!(GetProcessIdOfThread(GetCurrentThread()), crate::kernel32::process::GetCurrentProcessId());
            assert_eq!(GetProcessIdOfThread(std::ptr::null_mut()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    struct PingPong {
        main_fiber: *mut c_void,
        expected_tid: u32,
        steps: Vec<u32>,
    }

    unsafe extern "win64" fn worker_fiber(param: *mut c_void) {
        let st = &mut *(param as *mut PingPong);
        assert_eq!(GetCurrentThreadId(), st.expected_tid);
        assert_eq!(IsThreadAFiber(), TRUE);
        st.steps.push(2);
        SwitchToFiber(st.main_fiber);
        assert_eq!(GetCurrentThreadId(), st.expected_tid);
        st.steps.push(4);
        SwitchToFiber(st.main_fiber);
    }

    #[test]
    fn cooperative_fiber_ping_pong_preserves_teb() {
        std::thread::spawn(|| unsafe {
            let teb_buf = [0u8; 0x2000];
            let tid = teb::alloc_tid();
            let _ = teb::init_thread(
                teb_buf.as_ptr() as usize + teb_buf.len(),
                teb_buf.as_ptr() as usize,
                tid,
            );
            assert_eq!(IsThreadAFiber(), FALSE);
            let main_f = ConvertThreadToFiber(0xCAFE as *mut c_void);
            assert!(!main_f.is_null());
            assert_eq!(IsThreadAFiber(), TRUE);
            assert_eq!(*(main_f as *const usize), 0xCAFE);

            let mut state = PingPong { main_fiber: main_f, expected_tid: tid, steps: Vec::new() };
            let child = CreateFiber(0, Some(worker_fiber), &mut state as *mut PingPong as *mut c_void);
            assert!(!child.is_null());

            state.steps.push(1);
            SwitchToFiber(child);
            assert_eq!(GetCurrentThreadId(), tid);
            state.steps.push(3);
            SwitchToFiber(child);
            assert_eq!(GetCurrentThreadId(), tid);
            state.steps.push(5);

            assert_eq!(state.steps, vec![1, 2, 3, 4, 5]);
            DeleteFiber(child);
            assert_eq!(ConvertFiberToThread(), TRUE);
            assert_eq!(IsThreadAFiber(), FALSE);
            teb::uninstall();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn get_and_set_thread_context_report_clean_debug_regs() {
        unsafe {
            let mut ctx = crate::unwind::Context::zeroed();
            ctx.context_flags = 0x0010_0010; // CONTEXT_AMD64 | CONTEXT_DEBUG_REGISTERS
            ctx.dr = [0xDEAD; 6];
            let cur = GetCurrentThread();
            assert_eq!(GetThreadContext(cur, &mut ctx as *mut _ as *mut c_void), TRUE);
            assert_eq!(ctx.context_flags, 0x0010_0010);
            assert_eq!(ctx.dr, [0; 6]);
            assert_eq!(SetThreadContext(cur, &ctx as *const _ as *const c_void), TRUE);
            assert_eq!(GetThreadContext(cur, std::ptr::null_mut()), FALSE);
            assert_eq!(GetThreadContext(0x1234_5678usize as HANDLE, &mut ctx as *mut _ as *mut c_void), FALSE);
        }
    }

    #[test]
    fn suspend_and_resume_live_thread_with_nested_counts() {
        use std::sync::atomic::{AtomicBool, AtomicU64};
        use std::time::{Duration, Instant};

        let counter = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let c_worker = Arc::clone(&counter);
        let s_worker = Arc::clone(&stop);

        let obj = thread::spawn(
            Box::new(move || {
                while !s_worker.load(Ordering::Relaxed) {
                    c_worker.fetch_add(1, Ordering::Relaxed);
                    std::hint::spin_loop();
                }
                42
            }),
            64 * 1024,
            false,
            false,
        )
        .expect("spawn spinning worker");
        let h = handles::insert(obj);

        unsafe {
            // Wait until the worker has cleared its start gate and is actively spinning.
            let deadline = Instant::now() + Duration::from_secs(2);
            while counter.load(Ordering::Acquire) == 0 {
                assert!(Instant::now() < deadline, "worker did not start spinning");
                std::thread::sleep(Duration::from_millis(1));
            }

            // First suspend transitions 0 -> 1 (Mach thread_suspend).
            assert_eq!(SuspendThread(h), 0);
            // Nested suspend transitions 1 -> 2 (must not double-suspend Mach port).
            assert_eq!(SuspendThread(h), 1);

            let paused_at = counter.load(Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(30));
            assert_eq!(
                counter.load(Ordering::SeqCst),
                paused_at,
                "live thread kept running while suspended (count = 2)"
            );

            // First resume transitions 2 -> 1; thread must remain suspended.
            assert_eq!(ResumeThread(h), 2);
            std::thread::sleep(Duration::from_millis(20));
            assert_eq!(
                counter.load(Ordering::SeqCst),
                paused_at,
                "live thread resumed early while suspend count was still 1"
            );

            // Second resume transitions 1 -> 0 (Mach thread_resume).
            assert_eq!(ResumeThread(h), 1);
            // Extra resume on a running thread returns 0 without underflowing Mach.
            assert_eq!(ResumeThread(h), 0);

            let deadline = Instant::now() + Duration::from_secs(2);
            while counter.load(Ordering::Acquire) == paused_at {
                assert!(Instant::now() < deadline, "worker did not resume after ResumeThread");
                std::thread::sleep(Duration::from_millis(1));
            }

            stop.store(true, Ordering::Release);
            assert_eq!(WaitForSingleObject(h, 5_000), WAIT_OBJECT_0);
            let mut exit_code = 0u32;
            assert_eq!(GetExitCodeThread(h, &mut exit_code), TRUE);
            assert_eq!(exit_code, 42);

            // Exited thread cannot be suspended, and ResumeThread safely returns 0.
            assert_eq!(SuspendThread(h), u32::MAX);
            assert_eq!(ResumeThread(h), 0);
            assert_eq!(CloseHandle(h), TRUE);
        }
    }

    #[test]
    fn create_suspended_gate_and_self_suspend_do_not_deadlock() {
        use std::sync::atomic::{AtomicBool, AtomicU32};
        use std::time::{Duration, Instant};

        let stage = Arc::new(AtomicU32::new(0));
        let resumed_self = Arc::new(AtomicBool::new(false));
        let st_worker = Arc::clone(&stage);
        let rs_worker = Arc::clone(&resumed_self);

        let obj = thread::spawn(
            Box::new(move || unsafe {
                st_worker.store(1, Ordering::Release);
                // Self-suspend via CURRENT_THREAD pseudo-handle must not deadlock on mutex.
                let prev = SuspendThread(GetCurrentThread());
                assert_eq!(prev, 0);
                rs_worker.store(true, Ordering::Release);
                7
            }),
            64 * 1024,
            true,
            false,
        )
        .expect("spawn CREATE_SUSPENDED worker");
        let h = handles::insert(obj);

        unsafe {
            // Thread created suspended must stay blocked at start gate.
            std::thread::sleep(Duration::from_millis(20));
            assert_eq!(stage.load(Ordering::Acquire), 0);

            // Nested suspend before start: 1 -> 2.
            assert_eq!(SuspendThread(h), 1);
            assert_eq!(ResumeThread(h), 2);
            std::thread::sleep(Duration::from_millis(15));
            assert_eq!(stage.load(Ordering::Acquire), 0);

            // Final pre-start resume: 1 -> 0 releases start gate.
            assert_eq!(ResumeThread(h), 1);
            let deadline = Instant::now() + Duration::from_secs(2);
            while stage.load(Ordering::Acquire) == 0 {
                assert!(Instant::now() < deadline, "CREATE_SUSPENDED worker did not start");
                std::thread::sleep(Duration::from_millis(1));
            }

            // Wait briefly for worker to enter self-suspend, then resume it.
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if ResumeThread(h) == 1 {
                    break;
                }
                assert!(Instant::now() < deadline, "worker did not enter self-suspend");
                std::thread::sleep(Duration::from_millis(1));
            }

            assert_eq!(WaitForSingleObject(h, 5_000), WAIT_OBJECT_0);
            assert!(resumed_self.load(Ordering::Acquire));
            assert_eq!(CloseHandle(h), TRUE);
        }
    }

    #[test]
    fn fiber_return_resumes_caller_and_preserves_thread_context() {
        use std::sync::atomic::AtomicBool;

        struct ReturnState {
            expected_tid: u32,
            ran: AtomicBool,
            saw_thread_obj: AtomicBool,
        }
        unsafe extern "win64" fn returning_fiber(param: *mut c_void) {
            let st = &*(param as *const ReturnState);
            assert_eq!(GetCurrentThreadId(), st.expected_tid);
            assert_eq!(IsThreadAFiber(), TRUE);
            st.saw_thread_obj.store(thread::current_thread_object().is_some(), Ordering::Release);
            st.ran.store(true, Ordering::Release);
            // Return directly without calling SwitchToFiber: caller must resume cleanly.
        }

        let obj = thread::spawn(
            Box::new(|| unsafe {
                let tid = GetCurrentThreadId();
                assert!(thread::current_thread_object().is_some());
                let main_f = ConvertThreadToFiber(0xBEEF as *mut c_void);
                assert!(!main_f.is_null());

                let state = ReturnState {
                    expected_tid: tid,
                    ran: AtomicBool::new(false),
                    saw_thread_obj: AtomicBool::new(false),
                };
                let child = CreateFiber(0, Some(returning_fiber), &state as *const ReturnState as *mut c_void);
                assert!(!child.is_null());

                SwitchToFiber(child);

                assert!(state.ran.load(Ordering::Acquire));
                assert!(state.saw_thread_obj.load(Ordering::Acquire));
                assert_eq!(GetCurrentThreadId(), tid);
                assert!(thread::current_thread_object().is_some());
                assert_eq!(IsThreadAFiber(), TRUE);

                DeleteFiber(child);
                assert_eq!(ConvertFiberToThread(), TRUE);
                assert_eq!(IsThreadAFiber(), FALSE);
                123
            }),
            64 * 1024,
            false,
            false,
        )
        .expect("spawn fiber test thread");
        let h = handles::insert(obj);
        unsafe {
            assert_eq!(WaitForSingleObject(h, 5_000), WAIT_OBJECT_0);
            let mut code = 0u32;
            assert_eq!(GetExitCodeThread(h, &mut code), TRUE);
            assert_eq!(code, 123);
            assert_eq!(CloseHandle(h), TRUE);
        }
    }

    #[test]
    fn waitable_timer_shared_scheduler_and_apc() {
        use std::sync::atomic::AtomicUsize;

        unsafe extern "win64" fn on_timer_apc(arg: *mut c_void, _lo: u32, _hi: u32) {
            let slot = &*(arg as *const AtomicUsize);
            slot.fetch_add(1, Ordering::AcqRel);
        }

        let obj = thread::spawn(
            Box::new(|| unsafe {
                let h = CreateWaitableTimerW(std::ptr::null_mut(), TRUE, std::ptr::null());
                assert!(!h.is_null());

                // Arm then cancel before expiration -> must time out.
                let due_cancel = -500_000i64; // 50 ms
                assert_eq!(SetWaitableTimer(h, &due_cancel, 0, None, std::ptr::null_mut(), FALSE), TRUE);
                assert_eq!(CancelWaitableTimer(h), TRUE);
                assert_eq!(WaitForSingleObject(h, 15), WAIT_TIMEOUT);

                // Re-arm with APC routine (15 ms relative) and enter alertable sleep.
                let hits = AtomicUsize::new(0);
                let due_fire = -150_000i64; // 15 ms
                assert_eq!(
                    SetWaitableTimer(
                        h,
                        &due_fire,
                        0,
                        Some(on_timer_apc),
                        &hits as *const AtomicUsize as *mut c_void,
                        FALSE,
                    ),
                    TRUE
                );
                assert!(handles::alertable_sleep(5_000), "alertable sleep should wake for timer APC");
                assert_eq!(hits.load(Ordering::Acquire), 1);
                assert_eq!(WaitForSingleObject(h, 0), WAIT_OBJECT_0);
                assert_eq!(CloseHandle(h), TRUE);
                0
            }),
            64 * 1024,
            false,
            false,
        )
        .expect("spawn waitable timer test thread");
        let h = handles::insert(obj);
        unsafe {
            assert_eq!(WaitForSingleObject(h, 5_000), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(h), TRUE);
        }
    }

    #[test]
    fn fls_lockfree_alloc_get_set_free() {
        use std::sync::atomic::AtomicUsize;

        unsafe extern "win64" fn fls_dtor(val: *mut c_void) {
            let slot = &*(val as *const AtomicUsize);
            slot.fetch_add(1, Ordering::AcqRel);
        }

        unsafe {
            let called = AtomicUsize::new(0);
            let idx = FlsAlloc(Some(fls_dtor));
            assert_ne!(idx, thread::FLS_OUT_OF_INDEXES);
            assert_ne!(idx, 0);
            assert_eq!(FlsSetValue(0, std::ptr::null_mut()), FALSE);
            assert_eq!(FlsFree(0), FALSE);
            assert_eq!(FlsSetValue(idx, &called as *const AtomicUsize as *mut c_void), TRUE);
            assert_eq!(FlsGetValue(idx), &called as *const AtomicUsize as *mut c_void);
            assert_eq!(FlsFree(idx), TRUE);
            assert_eq!(called.load(Ordering::Acquire), 1);
            assert!(FlsGetValue(idx).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn fls_get_value2_preserves_last_error() {
        unsafe {
            let idx = FlsAlloc(None);
            assert_ne!(idx, thread::FLS_OUT_OF_INDEXES);

            const SENTINEL_ERR: u32 = 0x1357_2468;
            teb::set_last_error(SENTINEL_ERR);
            assert!(FlsGetValue2(idx).is_null());
            assert_eq!(teb::last_error(), SENTINEL_ERR);

            let val = 0xDEAD_BEEFusize as *mut c_void;
            assert_eq!(FlsSetValue(idx, val), TRUE);
            teb::set_last_error(SENTINEL_ERR);
            assert_eq!(FlsGetValue2(idx), val);
            assert_eq!(teb::last_error(), SENTINEL_ERR);

            assert_eq!(FlsFree(idx), TRUE);
            teb::set_last_error(SENTINEL_ERR);
            assert!(FlsGetValue2(idx).is_null());
            assert_eq!(teb::last_error(), SENTINEL_ERR);
            assert!(FlsGetValue2(u32::MAX).is_null());
            assert_eq!(teb::last_error(), SENTINEL_ERR);
        }
    }

    #[test]
    fn get_thread_id_and_exit_code_validate_null_unaligned_and_unrelated_handles() {
        #[repr(align(8))]
        struct Aligned([u8; 8]);
        const GUARD: u8 = 0xA5;

        let obj = thread::spawn(Box::new(|| 0xCAFE_BABEu32), 64 * 1024, false, false)
            .expect("spawn thread");
        let expected_tid = obj.tid.load(Ordering::Relaxed) as u32;
        let h = handles::insert(obj);

        unsafe {
            assert_eq!(WaitForSingleObject(h, 5_000), WAIT_OBJECT_0);
            assert_eq!(GetThreadId(h), expected_tid);

            assert_eq!(GetExitCodeThread(h, std::ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let mut cell = Aligned([GUARD; 8]);
            let ptr = cell.0.as_mut_ptr().add(1) as *mut u32;
            assert_eq!((ptr as usize) % 4, 1);
            assert_eq!(GetExitCodeThread(h, ptr), TRUE);
            assert_eq!(ptr.read_unaligned(), 0xCAFE_BABEu32);
            assert_eq!(cell.0[0], GUARD);
            assert_eq!(&cell.0[5..], &[GUARD; 3]);

            // Unrelated handle (event) preserves ERROR_INVALID_HANDLE semantics.
            let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            assert_eq!(GetThreadId(ev), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(GetExitCodeThread(ev, ptr), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(ptr.read_unaligned(), 0xCAFE_BABEu32);

            assert_eq!(CloseHandle(ev), TRUE);
            assert_eq!(CloseHandle(h), TRUE);
        }
    }

    #[test]
    fn thread_affinity_and_group_affinity_track_previous_masks() {
        unsafe {
            let mut proc_mask = 0usize;
            let mut sys_mask = 0usize;
            assert_eq!(
                crate::kernel32::process::GetProcessAffinityMask(handles::CURRENT_PROCESS, &mut proc_mask, &mut sys_mask),
                TRUE
            );
            assert_ne!(proc_mask, 0);

            // Spawn a dedicated test thread so we don't mutate the test runner's affinity mask.
            let ready = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let done = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let r_u = ready as usize;
            let d_u = done as usize;
            let obj = thread::spawn(
                Box::new(move || {
                    SetEvent(r_u as HANDLE);
                    WaitForSingleObject(d_u as HANDLE, 5_000);
                    0
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn affinity thread");
            let h = handles::insert(obj);
            assert_eq!(WaitForSingleObject(ready, 5_000), WAIT_OBJECT_0);

            // First call returns previous (default = proc_mask), sets to 0x1.
            let prev1 = SetThreadAffinityMask(h, 0x1);
            assert_eq!(prev1, proc_mask);

            // Second call returns 0x1.
            let prev2 = SetThreadAffinityMask(h, proc_mask);
            assert_eq!(prev2, 0x1);

            // Invalid mask (0 or outside proc_mask) fails with ERROR_INVALID_PARAMETER.
            assert_eq!(SetThreadAffinityMask(h, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // SetThreadGroupAffinity + GetThreadGroupAffinity round-trip.
            let mut req = [0u8; 16];
            std::ptr::write_unaligned(req.as_mut_ptr() as *mut usize, 0x1);
            std::ptr::write_unaligned(req.as_mut_ptr().add(8) as *mut u16, 0);
            let mut prev_ga = [0xFFu8; 16];
            assert_eq!(SetThreadGroupAffinity(h, req.as_ptr() as *const c_void, prev_ga.as_mut_ptr()), TRUE);
            assert_eq!(std::ptr::read_unaligned(prev_ga.as_ptr() as *const usize), proc_mask);
            assert_eq!(std::ptr::read_unaligned(prev_ga.as_ptr().add(8) as *const u16), 0);

            let mut cur_ga = [0u8; 16];
            assert_eq!(GetThreadGroupAffinity(h, cur_ga.as_mut_ptr()), TRUE);
            assert_eq!(std::ptr::read_unaligned(cur_ga.as_ptr() as *const usize), 0x1);
            assert_eq!(std::ptr::read_unaligned(cur_ga.as_ptr().add(8) as *const u16), 0);

            // Non-zero group rejected with ERROR_INVALID_PARAMETER.
            std::ptr::write_unaligned(req.as_mut_ptr().add(8) as *mut u16, 1);
            assert_eq!(SetThreadGroupAffinity(h, req.as_ptr() as *const c_void, std::ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            SetEvent(done);
            assert_eq!(WaitForSingleObject(h, 5_000), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(h), TRUE);
            assert_eq!(CloseHandle(ready), TRUE);
            assert_eq!(CloseHandle(done), TRUE);
        }
    }

    #[test]
    fn terminate_thread_and_create_remote_thread_semantics() {
        unsafe {
            // 1. TerminateThread on a CREATE_SUSPENDED thread aborts before running body.
            let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let ran_c = Arc::clone(&ran);
            let obj_susp = thread::spawn(
                Box::new(move || {
                    ran_c.store(true, Ordering::Release);
                    0
                }),
                64 * 1024,
                true,
                false,
            )
            .expect("spawn suspended thread");
            let h_susp = handles::insert(obj_susp);
            assert_eq!(TerminateThread(h_susp, 0xDEAD_0001), TRUE);
            assert_eq!(WaitForSingleObject(h_susp, 5_000), WAIT_OBJECT_0);
            let mut code = 0u32;
            assert_eq!(GetExitCodeThread(h_susp, &mut code), TRUE);
            assert_eq!(code, 0xDEAD_0001);
            assert!(!ran.load(Ordering::Acquire), "suspended terminated thread must not run");
            assert_eq!(CloseHandle(h_susp), TRUE);

            // 2. TerminateThread on a live sleeping thread signals it with exit code.
            let ready = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let r_u = ready as usize;
            let obj_live = thread::spawn(
                Box::new(move || {
                    SetEvent(r_u as HANDLE);
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn live thread");
            let h_live = handles::insert(obj_live);
            assert_eq!(WaitForSingleObject(ready, 5_000), WAIT_OBJECT_0);
            assert_eq!(TerminateThread(h_live, 0xBEEF_0042), TRUE);
            assert_eq!(WaitForSingleObject(h_live, 5_000), WAIT_OBJECT_0);
            let mut code2 = 0u32;
            assert_eq!(GetExitCodeThread(h_live, &mut code2), TRUE);
            assert_eq!(code2, 0xBEEF_0042);
            // Terminating an already-exited thread succeeds without altering exit code.
            assert_eq!(TerminateThread(h_live, 999), TRUE);
            assert_eq!(GetExitCodeThread(h_live, &mut code2), TRUE);
            assert_eq!(code2, 0xBEEF_0042);
            assert_eq!(CloseHandle(h_live), TRUE);
            assert_eq!(CloseHandle(ready), TRUE);

            // 3. Live thread with SIGUSR1 explicitly blocked must NOT be reported terminated.
            let ready_blk = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let release_blk = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let rb_u = ready_blk as usize;
            let rel_u = release_blk as usize;
            let obj_blk = thread::spawn(
                Box::new(move || {
                    let mut set: libc::sigset_t = std::mem::zeroed();
                    libc::sigemptyset(&mut set);
                    libc::sigaddset(&mut set, libc::SIGUSR1);
                    libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
                    SetEvent(rb_u as HANDLE);
                    WaitForSingleObject(rel_u as HANDLE, 5_000);
                    0x77u32
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn sigusr1-blocked thread");
            let h_blk = handles::insert(obj_blk);
            assert_eq!(WaitForSingleObject(ready_blk, 5_000), WAIT_OBJECT_0);
            assert_eq!(TerminateThread(h_blk, 0xBAD0_0001), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            // Thread handle must remain unsignaled and STILL_ACTIVE while the thread runs.
            assert_eq!(WaitForSingleObject(h_blk, 0), WAIT_TIMEOUT);
            let mut blk_code = 0u32;
            assert_eq!(GetExitCodeThread(h_blk, &mut blk_code), TRUE);
            assert_eq!(blk_code, STILL_ACTIVE);
            // Release it cleanly and confirm normal exit code is observed.
            SetEvent(release_blk);
            assert_eq!(WaitForSingleObject(h_blk, 5_000), WAIT_OBJECT_0);
            assert_eq!(GetExitCodeThread(h_blk, &mut blk_code), TRUE);
            assert_eq!(blk_code, 0x77);
            assert_eq!(CloseHandle(h_blk), TRUE);
            assert_eq!(CloseHandle(ready_blk), TRUE);
            assert_eq!(CloseHandle(release_blk), TRUE);

            // 4. Invalid handle -> ERROR_INVALID_HANDLE.
            assert_eq!(TerminateThread(0x1234usize as HANDLE, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // 4. CreateRemoteThread: invalid/NULL process handle -> ERROR_INVALID_HANDLE; self handle succeeds.
            unsafe extern "win64" fn remote_entry(param: *mut c_void) -> u32 {
                (param as usize) as u32 + 7
            }
            assert!(CreateRemoteThread(std::ptr::null_mut(), std::ptr::null_mut(), 0, Some(remote_entry), std::ptr::null_mut(), 0, std::ptr::null_mut()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            let self_h = crate::kernel32::process::OpenProcess(0x1FFFFF, FALSE, std::process::id());
            assert!(!self_h.is_null());
            let rt = CreateRemoteThread(self_h, std::ptr::null_mut(), 0, Some(remote_entry), 35usize as *mut c_void, 0, std::ptr::null_mut());
            assert!(!rt.is_null());
            assert_eq!(WaitForSingleObject(rt, 5_000), WAIT_OBJECT_0);
            let mut rcode = 0u32;
            assert_eq!(GetExitCodeThread(rt, &mut rcode), TRUE);
            assert_eq!(rcode, 42);
            assert_eq!(CloseHandle(rt), TRUE);
            assert_eq!(CloseHandle(self_h), TRUE);

            // 5. CreateThread (non-suspended) publishes start_address BEFORE pthread_create so the
            //    new thread immediately observes its own Win32StartAddress on entry.
            unsafe extern "win64" fn query_own_start(out_slot: *mut c_void) -> u32 {
                let mut got: usize = 0;
                let mut ret: u32 = 0;
                let st = crate::ntdll::NtQueryInformationThread(
                    handles::CURRENT_THREAD,
                    9,
                    &mut got as *mut usize as *mut u8,
                    8,
                    &mut ret,
                );
                if st == 0 && !out_slot.is_null() {
                    (*(out_slot as *const std::sync::atomic::AtomicUsize))
                        .store(got, Ordering::Release);
                }
                0
            }
            let observed = std::sync::atomic::AtomicUsize::new(0);
            let h_start = CreateThread(
                std::ptr::null_mut(),
                0,
                Some(query_own_start),
                &observed as *const std::sync::atomic::AtomicUsize as *mut c_void,
                0,
                std::ptr::null_mut(),
            );
            assert!(!h_start.is_null());
            assert_eq!(WaitForSingleObject(h_start, 5_000), WAIT_OBJECT_0);
            assert_eq!(observed.load(Ordering::Acquire), query_own_start as *const () as usize);
            assert_eq!(CloseHandle(h_start), TRUE);
        }
    }

    #[test]
    fn terminate_thread_defers_across_runtime_locks_and_waits() {
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;

        unsafe {
            // 1. Deterministic deferral: hold TerminateDeferGuard + an internal lock while
            //    TerminateThread delivers SIGUSR1. Wait inside the critical section until
            //    `is_current_terminate_requested()` flips true (proving SIGUSR1 fired and was
            //    deferred), acquire & release `WAIT_LOCK`, mark completion, then drop `_defer`.
            //    The thread must exit on guard drop without deadlocking or running past it.
            let in_cs = Arc::new(AtomicBool::new(false));
            let released_before_exit = Arc::new(AtomicBool::new(false));
            let ran_past_defer = Arc::new(AtomicBool::new(false));
            let in_cs_w = Arc::clone(&in_cs);
            let rel_w = Arc::clone(&released_before_exit);
            let past_w = Arc::clone(&ran_past_defer);
            let obj_cs = thread::spawn(
                Box::new(move || {
                    {
                        let _defer = thread::TerminateDeferGuard::enter();
                        in_cs_w.store(true, Ordering::Release);
                        let dl = std::time::Instant::now() + Duration::from_secs(2);
                        while !thread::is_current_terminate_requested()
                            && std::time::Instant::now() < dl
                        {
                            std::thread::sleep(Duration::from_micros(100));
                        }
                        // Exercise WAIT_LOCK while deferred, then release it cleanly before
                        // dropping `_defer`.
                        let _wg = handles::wait_lock();
                        std::thread::sleep(Duration::from_millis(5));
                        rel_w.store(true, Ordering::Release);
                        // `_wg` drops first (unlocking WAIT_LOCK), then `_defer` drops and exits.
                    }
                    past_w.store(true, Ordering::Release);
                    0x9999_9999u32
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn critical-section thread");
            let h_cs = handles::insert(obj_cs);
            let wait_deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !in_cs.load(Ordering::Acquire) {
                assert!(std::time::Instant::now() < wait_deadline, "worker did not enter critical section");
                std::thread::sleep(Duration::from_micros(100));
            }
            assert_eq!(TerminateThread(h_cs, 0x1122_3344), TRUE);
            assert!(
                released_before_exit.load(Ordering::Acquire),
                "SIGUSR1 must defer pthread_exit until critical section releases internal locks"
            );
            assert!(
                !ran_past_defer.load(Ordering::Acquire),
                "thread must exit immediately when outermost TerminateDeferGuard drops"
            );
            assert_eq!(WaitForSingleObject(h_cs, 5_000), WAIT_OBJECT_0);
            let mut code_cs = 0u32;
            assert_eq!(GetExitCodeThread(h_cs, &mut code_cs), TRUE);
            assert_eq!(code_cs, 0x1122_3344);
            assert_eq!(CloseHandle(h_cs), TRUE);

            // 2. Tight-loop GetExitCodeThread + handle lookup stress: terminating a worker that
            //    hammered WAIT_LOCK & handle table must never deadlock TerminateThread.
            for i in 0u32..20 {
                let started = Arc::new(AtomicBool::new(false));
                let started_w = Arc::clone(&started);
                let obj = thread::spawn(
                    Box::new(move || {
                        started_w.store(true, Ordering::Release);
                        let mut c = 0u32;
                        loop {
                            let _ = GetExitCodeThread(handles::CURRENT_THREAD, &mut c);
                        }
                    }),
                    64 * 1024,
                    false,
                    false,
                )
                .expect("spawn GetExitCodeThread stress worker");
                let h = handles::insert(obj);
                let dl = std::time::Instant::now() + Duration::from_secs(2);
                while !started.load(Ordering::Acquire) {
                    assert!(std::time::Instant::now() < dl, "stress worker {i} did not start");
                    std::thread::yield_now();
                }
                std::thread::sleep(Duration::from_micros(200));
                let want = 0xCAFE_0000 + i;
                assert_eq!(TerminateThread(h, want), TRUE, "stress iteration {i}");
                assert_eq!(WaitForSingleObject(h, 5_000), WAIT_OBJECT_0);
                let mut got = 0u32;
                assert_eq!(GetExitCodeThread(h, &mut got), TRUE);
                assert_eq!(got, want);
                assert_eq!(CloseHandle(h), TRUE);
            }

            // 3. Terminating a thread blocked indefinitely in WaitForSingleObject(INFINITE)
            //    unregisters its Waiter cleanly so subsequent auto-reset event wakes are not stolen.
            let ev = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            let ready = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null() && !ready.is_null());
            let ev_u = ev as usize;
            let ready_u = ready as usize;
            let obj_wait = thread::spawn(
                Box::new(move || {
                    SetEvent(ready_u as HANDLE);
                    WaitForSingleObject(ev_u as HANDLE, INFINITE);
                    0
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn waiting worker");
            let h_wait = handles::insert(obj_wait);
            assert_eq!(WaitForSingleObject(ready, 5_000), WAIT_OBJECT_0);
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!(TerminateThread(h_wait, 0x5566_7788), TRUE);
            assert_eq!(WaitForSingleObject(h_wait, 5_000), WAIT_OBJECT_0);
            let mut wait_code = 0u32;
            assert_eq!(GetExitCodeThread(h_wait, &mut wait_code), TRUE);
            assert_eq!(wait_code, 0x5566_7788);
            assert_eq!(CloseHandle(h_wait), TRUE);

            // Second waiter on the same auto-reset event must receive a single SetEvent wake.
            let ready2 = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let ready2_u = ready2 as usize;
            let obj_wait2 = thread::spawn(
                Box::new(move || {
                    SetEvent(ready2_u as HANDLE);
                    WaitForSingleObject(ev_u as HANDLE, 5_000)
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn second waiter");
            let h_wait2 = handles::insert(obj_wait2);
            assert_eq!(WaitForSingleObject(ready2, 5_000), WAIT_OBJECT_0);
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!(SetEvent(ev), TRUE);
            assert_eq!(WaitForSingleObject(h_wait2, 5_000), WAIT_OBJECT_0);
            let mut w2_code = u32::MAX;
            assert_eq!(GetExitCodeThread(h_wait2, &mut w2_code), TRUE);
            assert_eq!(w2_code, WAIT_OBJECT_0);
            assert_eq!(CloseHandle(h_wait2), TRUE);
            assert_eq!(CloseHandle(ready2), TRUE);
            assert_eq!(CloseHandle(ready), TRUE);
            assert_eq!(CloseHandle(ev), TRUE);
        }
    }

    #[test]
    fn wait_for_multiple_objects_accepts_unaligned_handle_array() {
        unsafe {
            let e0 = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let e1 = CreateEventW(std::ptr::null_mut(), TRUE, TRUE, std::ptr::null());
            assert!(!e0.is_null() && !e1.is_null());
            let mut raw = [0u8; 32];
            let unaligned = raw.as_mut_ptr().add(4) as *mut HANDLE;
            assert!(!unaligned.is_aligned());
            std::ptr::write_unaligned(unaligned, e0);
            std::ptr::write_unaligned(unaligned.add(1), e1);
            assert_eq!(WaitForMultipleObjectsEx(2, unaligned, FALSE, 0, FALSE), WAIT_OBJECT_0 + 1);
            assert_eq!(CloseHandle(e0), TRUE);
            assert_eq!(CloseHandle(e1), TRUE);
        }
    }

    #[test]
    fn empty_name_sync_objects_are_distinct_unnamed_objects() {
        unsafe {
            let empty_w: [u16; 1] = [0];
            let empty_a: [u8; 1] = [0];

            // Pre-poison LastError to verify unnamed creation clears it to 0.
            set_err(err::ERROR_ALREADY_EXISTS);
            let e1 = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, empty_w.as_ptr());
            assert!(!e1.is_null());
            assert_eq!(teb::last_error(), 0);

            let e2 = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, empty_w.as_ptr());
            assert!(!e2.is_null());
            assert_eq!(teb::last_error(), 0);
            let e3 = CreateEventA(std::ptr::null_mut(), TRUE, FALSE, empty_a.as_ptr());
            assert!(!e3.is_null());
            assert_eq!(teb::last_error(), 0);
            let e4 = CreateEventExW(std::ptr::null_mut(), empty_w.as_ptr(), CREATE_EVENT_MANUAL_RESET, 0);
            assert!(!e4.is_null());
            assert_eq!(teb::last_error(), 0);
            let e5 = CreateEventExA(std::ptr::null_mut(), empty_a.as_ptr(), CREATE_EVENT_MANUAL_RESET, 0);
            assert!(!e5.is_null());
            assert_eq!(teb::last_error(), 0);

            // Every empty-name event must be an independent unnamed Event object.
            let o1 = handles::get(e1).unwrap();
            let o2 = handles::get(e2).unwrap();
            let o3 = handles::get(e3).unwrap();
            let o4 = handles::get(e4).unwrap();
            let o5 = handles::get(e5).unwrap();
            let evs = [&o1, &o2, &o3, &o4, &o5];
            for i in 0..evs.len() {
                for j in (i + 1)..evs.len() {
                    assert!(!Arc::ptr_eq(evs[i], evs[j]), "empty-name events {i} and {j} aliased!");
                }
            }

            // Signaling e1 and resetting e2 must be completely independent.
            assert_eq!(SetEvent(e1), TRUE);
            assert_eq!(ResetEvent(e2), TRUE);
            assert_eq!(WaitForSingleObject(e1, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(e2, 0), WAIT_TIMEOUT);

            // Creating other sync object types with L"" / "" must succeed (no collision on "").
            let m1 = CreateMutexW(std::ptr::null_mut(), FALSE, empty_w.as_ptr());
            let m2 = CreateMutexA(std::ptr::null_mut(), FALSE, empty_a.as_ptr());
            let m3 = CreateMutexExW(std::ptr::null_mut(), empty_w.as_ptr(), 0, 0);
            assert!(!m1.is_null() && !m2.is_null() && !m3.is_null());
            assert!(!Arc::ptr_eq(&handles::get(m1).unwrap(), &handles::get(m2).unwrap()));
            assert!(!Arc::ptr_eq(&handles::get(m1).unwrap(), &handles::get(m3).unwrap()));

            let s1 = CreateSemaphoreW(std::ptr::null_mut(), 0, 4, empty_w.as_ptr());
            let s2 = CreateSemaphoreA(std::ptr::null_mut(), 0, 4, empty_a.as_ptr());
            let s3 = CreateSemaphoreExW(std::ptr::null_mut(), 0, 4, empty_w.as_ptr(), 0, 0);
            assert!(!s1.is_null() && !s2.is_null() && !s3.is_null());
            assert!(!Arc::ptr_eq(&handles::get(s1).unwrap(), &handles::get(s2).unwrap()));
            assert!(!Arc::ptr_eq(&handles::get(s1).unwrap(), &handles::get(s3).unwrap()));

            let t1 = CreateWaitableTimerW(std::ptr::null_mut(), TRUE, empty_w.as_ptr());
            let t2 = CreateWaitableTimerA(std::ptr::null_mut(), TRUE, empty_a.as_ptr());
            let t3 = CreateWaitableTimerExW(std::ptr::null_mut(), empty_w.as_ptr(), CREATE_WAITABLE_TIMER_MANUAL_RESET, 0);
            let t4 = CreateWaitableTimerExA(std::ptr::null_mut(), empty_a.as_ptr(), CREATE_WAITABLE_TIMER_MANUAL_RESET, 0);
            assert!(!t1.is_null() && !t2.is_null() && !t3.is_null() && !t4.is_null());
            assert!(!Arc::ptr_eq(&handles::get(t1).unwrap(), &handles::get(t2).unwrap()));
            assert!(!Arc::ptr_eq(&handles::get(t1).unwrap(), &handles::get(t3).unwrap()));
            assert!(!Arc::ptr_eq(&handles::get(t1).unwrap(), &handles::get(t4).unwrap()));

            // Open* with L"" or "" must fail with ERROR_INVALID_PARAMETER.
            assert!(OpenEventW(0, FALSE, empty_w.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(OpenEventA(0, FALSE, empty_a.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(OpenMutexW(0, FALSE, empty_w.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(OpenSemaphoreW(0, FALSE, empty_w.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(OpenWaitableTimerW(0, FALSE, empty_w.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            for h in [e1, e2, e3, e4, e5, m1, m2, m3, s1, s2, s3, t1, t2, t3, t4] {
                assert_eq!(CloseHandle(h), TRUE);
            }
        }
    }

    #[test]
    fn empty_name_event_multithreaded_job_wait_stress() {
        use std::sync::atomic::{AtomicBool, AtomicU32};

        // Multi-threaded regression stress reproducing job-completion waits when a
        // wrapper passes L"" to CreateEventW: concurrent background threads resetting
        // their own L"" events must never clear a completed job's event signal.
        let empty_w: [u16; 1] = [0];
        let stop = Arc::new(AtomicBool::new(false));
        let mut noise_threads = Vec::new();
        for _ in 0..4 {
            let stop_c = Arc::clone(&stop);
            noise_threads.push(std::thread::spawn(move || unsafe {
                let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, empty_w.as_ptr());
                assert!(!ev.is_null());
                while !stop_c.load(Ordering::Relaxed) {
                    ResetEvent(ev);
                    std::hint::spin_loop();
                    SetEvent(ev);
                    ResetEvent(ev);
                }
                CloseHandle(ev);
            }));
        }

        const JOBS: usize = 16;
        const ROUNDS: usize = 250;
        let job_events: Vec<usize> = (0..JOBS)
            .map(|_| unsafe {
                let h = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, empty_w.as_ptr());
                assert!(!h.is_null());
                h as usize
            })
            .collect();

        for round in 0..ROUNDS {
            let ev_u = job_events[round % JOBS];
            let active = Arc::new(AtomicU32::new(0));
            unsafe {
                assert_eq!(ResetEvent(ev_u as HANDLE), TRUE);
            }
            active.fetch_add(1, Ordering::SeqCst);
            let act_w = Arc::clone(&active);
            let worker = std::thread::spawn(move || unsafe {
                if act_w.fetch_sub(1, Ordering::SeqCst) == 1 {
                    assert_eq!(SetEvent(ev_u as HANDLE), TRUE);
                }
            });
            while active.load(Ordering::Acquire) > 0 {
                let r = unsafe { WaitForSingleObject(ev_u as HANDLE, 5_000) };
                assert_eq!(r, WAIT_OBJECT_0, "lost job-completion wakeup at round {round}");
            }
            worker.join().unwrap();
        }

        stop.store(true, Ordering::Release);
        for t in noise_threads {
            t.join().unwrap();
        }
        for ev_u in job_events {
            unsafe {
                assert_eq!(CloseHandle(ev_u as HANDLE), TRUE);
            }
        }
    }

    #[test]
    fn ansi_named_sync_opens_share_wide_objects_and_honor_inheritance() {
        let a = b"Local\\PortAnsiNamedSync\0".as_ptr();
        let w = to_wide_z(r"Local\PortAnsiNamedSync");
        let null = std::ptr::null_mut();
        unsafe {
            assert!(CreateMutexExA(null, a, 2, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mutex = CreateMutexExA(null, a, CREATE_MUTEX_INITIAL_OWNER, 0);
            let wide = OpenMutexW(0, FALSE, w.as_ptr());
            let other = OpenMutexA(0, TRUE, a);
            assert!(!mutex.is_null() && !wide.is_null() && !other.is_null());
            assert_eq!(handles::get_flags(other), Some(handles::HANDLE_FLAG_INHERIT));
            assert_eq!(ReleaseMutex(wide), TRUE);
            assert!(OpenSemaphoreA(0, FALSE, a).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            for h in [mutex, wide, other] { assert_eq!(CloseHandle(h), TRUE); }

            assert!(CreateSemaphoreExA(null, 1, 2, a, 1, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let sem = CreateSemaphoreExA(null, 0, 2, a, 0, 0);
            let opened = OpenSemaphoreA(0, FALSE, a);
            assert_eq!(ReleaseSemaphore(sem, 1, std::ptr::null_mut()), TRUE);
            assert_eq!(WaitForSingleObject(opened, 0), 0);
            assert_eq!(WaitForSingleObject(sem, 0), 258);
            for h in [sem, opened] { assert_eq!(CloseHandle(h), TRUE); }

            let timer = CreateWaitableTimerW(null, FALSE, w.as_ptr());
            let reopened = OpenWaitableTimerA(0, TRUE, a);
            assert!(!timer.is_null() && !reopened.is_null());
            assert!(Arc::ptr_eq(&handles::get(timer).unwrap(), &handles::get(reopened).unwrap()));
            assert_eq!(handles::get_flags(reopened), Some(handles::HANDLE_FLAG_INHERIT));
            for h in [timer, reopened] { assert_eq!(CloseHandle(h), TRUE); }
            assert!(OpenWaitableTimerA(0, FALSE, a).is_null());
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
    }

    #[test]
    fn named_sync_objects_release_name_when_last_handle_closes() {
        unsafe {
            let name = to_wide_z("Local\\PortFactory_NamedSyncLifecycleTest");

            // Create signaled manual-reset event, open a second handle, verify sharing & collision.
            let h1 = CreateEventW(std::ptr::null_mut(), TRUE, TRUE, name.as_ptr());
            assert!(!h1.is_null());
            assert_eq!(teb::last_error(), 0);
            let h2 = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, name.as_ptr());
            assert!(!h2.is_null());
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert!(Arc::ptr_eq(&handles::get(h1).unwrap(), &handles::get(h2).unwrap()));
            assert_eq!(WaitForSingleObject(h2, 0), WAIT_OBJECT_0);

            let h3 = OpenEventW(0, FALSE, name.as_ptr());
            assert!(!h3.is_null());
            assert!(Arc::ptr_eq(&handles::get(h1).unwrap(), &handles::get(h3).unwrap()));

            // Cross-type Create/Open with the same live name fails with ERROR_INVALID_HANDLE.
            assert!(CreateMutexW(std::ptr::null_mut(), FALSE, name.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert!(OpenMutexW(0, FALSE, name.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Closing 2 of 3 handles keeps the named object alive.
            assert_eq!(CloseHandle(h1), TRUE);
            assert_eq!(CloseHandle(h2), TRUE);
            let h4 = OpenEventW(0, FALSE, name.as_ptr());
            assert!(!h4.is_null());
            assert_eq!(CloseHandle(h3), TRUE);
            assert_eq!(CloseHandle(h4), TRUE);

            // Once all handles are closed, OpenEventW fails with ERROR_FILE_NOT_FOUND,
            // and recreating with the same name creates a fresh unsignaled object.
            assert!(OpenEventW(0, FALSE, name.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            let h_fresh = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, name.as_ptr());
            assert!(!h_fresh.is_null());
            assert_eq!(teb::last_error(), 0);
            assert_eq!(WaitForSingleObject(h_fresh, 0), WAIT_TIMEOUT);
            assert_eq!(CloseHandle(h_fresh), TRUE);

            // Name can now be reused for a different kernel object type (Mutex).
            let m = CreateMutexW(std::ptr::null_mut(), FALSE, name.as_ptr());
            assert!(!m.is_null());
            assert_eq!(teb::last_error(), 0);
            assert_eq!(CloseHandle(m), TRUE);
        }
    }

    #[test]
    fn wait_for_multiple_wait_all_rejects_duplicate_handles() {
        unsafe {
            let ev = CreateEventW(std::ptr::null_mut(), FALSE, TRUE, std::ptr::null());
            assert!(!ev.is_null());
            let mut dup: HANDLE = std::ptr::null_mut();
            assert_eq!(
                DuplicateHandle(handles::CURRENT_PROCESS, ev, handles::CURRENT_PROCESS, &mut dup, 0, FALSE, 2 /* DUPLICATE_SAME_ACCESS */),
                TRUE
            );
            assert!(!dup.is_null());

            // Identical handle repeated with bWaitAll = TRUE -> WAIT_FAILED + ERROR_INVALID_PARAMETER.
            let same = [ev, ev];
            assert_eq!(WaitForMultipleObjects(2, same.as_ptr(), TRUE, 50), WAIT_FAILED);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Two distinct handles to the same kernel object with bWaitAll = TRUE -> WAIT_FAILED.
            let aliased = [ev, dup];
            assert_eq!(WaitForMultipleObjects(2, aliased.as_ptr(), TRUE, 50), WAIT_FAILED);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Signal must remain untouched.
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(dup), TRUE);
            assert_eq!(CloseHandle(ev), TRUE);
        }
    }

    #[test]
    fn release_semaphore_and_signal_object_and_wait_error_semantics() {
        unsafe {
            let sem = CreateSemaphoreW(std::ptr::null_mut(), 0, 1, std::ptr::null());
            let ev_ready = CreateEventW(std::ptr::null_mut(), TRUE, TRUE, std::ptr::null());
            let ev_clear = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            let mtx = CreateMutexW(std::ptr::null_mut(), FALSE, std::ptr::null());
            assert!(!sem.is_null() && !ev_ready.is_null() && !ev_clear.is_null() && !mtx.is_null());

            // ReleaseSemaphore with count <= 0 fails with ERROR_INVALID_PARAMETER without touching prev.
            let mut prev = 777i32;
            assert_eq!(ReleaseSemaphore(sem, 0, &mut prev), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(prev, 777);
            assert_eq!(ReleaseSemaphore(sem, -3, &mut prev), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(prev, 777);

            // SignalObjectAndWait validates wait handle BEFORE signaling sig.
            assert_eq!(SignalObjectAndWait(ev_clear, std::ptr::null_mut(), 0, FALSE), WAIT_FAILED);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(WaitForSingleObject(ev_clear, 0), WAIT_TIMEOUT);

            // SignalObjectAndWait on unowned mutex fails with ERROR_NOT_OWNER (does not wait).
            assert_eq!(SignalObjectAndWait(mtx, ev_ready, 0, FALSE), WAIT_FAILED);
            assert_eq!(teb::last_error(), err::ERROR_NOT_OWNER);

            // SignalObjectAndWait on semaphore succeeds once (0 -> 1), then fails with ERROR_TOO_MANY_POSTS.
            assert_eq!(SignalObjectAndWait(sem, ev_ready, 0, FALSE), WAIT_OBJECT_0);
            assert_eq!(SignalObjectAndWait(sem, ev_ready, 0, FALSE), WAIT_FAILED);
            assert_eq!(teb::last_error(), err::ERROR_TOO_MANY_POSTS);

            // ReleaseSemaphore above max returns ERROR_TOO_MANY_POSTS without modifying prev.
            prev = 555;
            assert_eq!(ReleaseSemaphore(sem, 1, &mut prev), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_TOO_MANY_POSTS);
            assert_eq!(prev, 555);

            // Create*Ex rejects unknown flag bits.
            assert!(CreateEventExW(std::ptr::null_mut(), std::ptr::null(), 0x8000, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(CreateMutexExW(std::ptr::null_mut(), std::ptr::null(), 0x8000, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(CreateSemaphoreExW(std::ptr::null_mut(), 0, 1, std::ptr::null(), 1, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(CreateWaitableTimerExW(std::ptr::null_mut(), std::ptr::null(), 0x8000, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // WaitForSingleObjectEx(CURRENT_PROCESS, ..., TRUE) delivers queued APC and returns WAIT_IO_COMPLETION.
            use std::sync::atomic::AtomicBool;
            unsafe extern "win64" fn self_proc_apc(param: usize) {
                (*(param as *const AtomicBool)).store(true, Ordering::Release);
            }
            let apc_hit = Arc::new(AtomicBool::new(false));
            let apc_flag = Arc::clone(&apc_hit);
            let thr = thread::spawn(
                Box::new(move || {
                    let cur = thread::current_thread_object().unwrap();
                    thread::queue_apc(&cur, self_proc_apc, Arc::as_ptr(&apc_flag) as usize);
                    WaitForSingleObjectEx(handles::CURRENT_PROCESS, 50, TRUE)
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn alertable CURRENT_PROCESS wait test thread");
            let th = handles::insert(thr);
            assert_eq!(WaitForSingleObject(th, 5_000), WAIT_OBJECT_0);
            let mut exit_code = 0u32;
            assert_eq!(GetExitCodeThread(th, &mut exit_code), TRUE);
            assert_eq!(exit_code, WAIT_IO_COMPLETION);
            assert!(apc_hit.load(Ordering::Acquire));

            // WaitForMultipleObjects with CURRENT_PROCESS + signaled event succeeds with WAIT_OBJECT_0 + 1.
            let mix = [handles::CURRENT_PROCESS, ev_ready];
            assert_eq!(WaitForMultipleObjects(2, mix.as_ptr(), FALSE, 0), WAIT_OBJECT_0 + 1);

            // Zero-due periodic waitable timer fires once immediately (not twice at t=0) and then after period.
            let tmr = CreateWaitableTimerW(std::ptr::null_mut(), FALSE, std::ptr::null());
            assert!(!tmr.is_null());
            let zero_due: i64 = 0;
            assert_eq!(SetWaitableTimer(tmr, &zero_due, 80, None, std::ptr::null_mut(), FALSE), TRUE);
            assert_eq!(WaitForSingleObject(tmr, 50), WAIT_OBJECT_0);
            // Second immediate poll must time out rather than observing a duplicate t=0 firing.
            assert_eq!(WaitForSingleObject(tmr, 15), WAIT_TIMEOUT);
            assert_eq!(CancelWaitableTimer(tmr), TRUE);

            assert_eq!(CloseHandle(tmr), TRUE);
            assert_eq!(CloseHandle(th), TRUE);
            assert_eq!(CloseHandle(mtx), TRUE);
            assert_eq!(CloseHandle(ev_clear), TRUE);
            assert_eq!(CloseHandle(ev_ready), TRUE);
            assert_eq!(CloseHandle(sem), TRUE);
        }
    }

    #[test]
    fn duplicate_handle_and_thread_api_error_semantics() {
        unsafe {
            // DuplicateHandle of CURRENT_PROCESS produces a real closable handle honoring inherit flag.
            let mut proc_dup: HANDLE = std::ptr::null_mut();
            assert_eq!(
                DuplicateHandle(
                    handles::CURRENT_PROCESS,
                    handles::CURRENT_PROCESS,
                    handles::CURRENT_PROCESS,
                    &mut proc_dup,
                    0,
                    TRUE,
                    2, // DUPLICATE_SAME_ACCESS
                ),
                TRUE
            );
            assert!(!proc_dup.is_null());
            assert_ne!(proc_dup, handles::CURRENT_PROCESS);
            let mut info = 0u32;
            assert_eq!(GetHandleInformation(proc_dup, &mut info), TRUE);
            assert_eq!(info, handles::HANDLE_FLAG_INHERIT);
            assert_eq!(crate::kernel32::process::GetProcessId(proc_dup), std::process::id());
            assert_eq!(CloseHandle(proc_dup), TRUE);

            // DuplicateHandle of CURRENT_THREAD produces a real closable handle even on main/test thread.
            let mut thr_dup: HANDLE = std::ptr::null_mut();
            assert_eq!(
                DuplicateHandle(
                    handles::CURRENT_PROCESS,
                    handles::CURRENT_THREAD,
                    handles::CURRENT_PROCESS,
                    &mut thr_dup,
                    0,
                    FALSE,
                    2,
                ),
                TRUE
            );
            assert!(!thr_dup.is_null());
            assert_ne!(thr_dup, handles::CURRENT_THREAD);
            assert_eq!(GetThreadId(thr_dup), GetCurrentThreadId());
            assert_eq!(CloseHandle(thr_dup), TRUE);

            // Invalid source/target process handles and unknown options fail with documented errors.
            let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            let mut out: HANDLE = std::ptr::null_mut();
            assert_eq!(
                DuplicateHandle(std::ptr::null_mut(), ev, handles::CURRENT_PROCESS, &mut out, 0, FALSE, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                DuplicateHandle(handles::CURRENT_PROCESS, ev, std::ptr::null_mut(), &mut out, 0, FALSE, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                DuplicateHandle(handles::CURRENT_PROCESS, ev, handles::CURRENT_PROCESS, &mut out, 0, FALSE, 0x80),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // DuplicateHandle with DUPLICATE_CLOSE_SOURCE and NULL target closes source.
            assert_eq!(
                DuplicateHandle(handles::CURRENT_PROCESS, ev, std::ptr::null_mut(), std::ptr::null_mut(), 0, FALSE, 1),
                TRUE
            );
            assert_eq!(CloseHandle(ev), FALSE);

            // OpenThread on current TID honors inherit flag.
            let ot = OpenThread(0x001F_FFFF, TRUE, GetCurrentThreadId());
            assert!(!ot.is_null());
            assert_eq!(GetHandleInformation(ot, &mut info), TRUE);
            assert_eq!(info, handles::HANDLE_FLAG_INHERIT);
            assert_eq!(GetThreadId(ot), GetCurrentThreadId());
            assert_eq!(CloseHandle(ot), TRUE);

            // GetThreadPriority sets ERROR_INVALID_HANDLE on bad handle.
            teb::set_last_error(0);
            assert_eq!(GetThreadPriority(0x1234_5678usize as HANDLE), 0x7FFF_FFFF);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // SetThreadDescription / GetThreadDescription validate handles and out pointer.
            let bad = 0x1234_5678usize as HANDLE;
            let expected_hresult = (0x8007_0000u32 | err::ERROR_INVALID_HANDLE) as HRESULT;
            assert_eq!(SetThreadDescription(bad, std::ptr::null()), expected_hresult);
            assert_eq!(GetThreadDescription(handles::CURRENT_THREAD, std::ptr::null_mut()), E_INVALIDARG);
            let mut desc: *mut u16 = 0xBEEFusize as *mut u16;
            assert_eq!(GetThreadDescription(bad, &mut desc), expected_hresult);
            assert!(desc.is_null());

            let label = to_wide_z("CoreOSWorker");
            assert_eq!(SetThreadDescription(handles::CURRENT_THREAD, label.as_ptr()), S_OK);
            assert_eq!(GetThreadDescription(handles::CURRENT_THREAD, &mut desc), S_OK);
            assert!(!desc.is_null());
            assert_eq!(from_wide(desc), "CoreOSWorker");
            crate::heap::free(desc as *mut c_void);

            // QueueUserAPC with NULL callback fails with ERROR_INVALID_PARAMETER.
            assert_eq!(QueueUserAPC(None, handles::CURRENT_THREAD, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn wow64_get_thread_context_honest_native_x64_semantics() {
        use crate::misc::wow64cpu::{
            CONTEXT_I386, CONTEXT_I386_ALL, CONTEXT_I386_FULL, WOW64_CONTEXT,
        };

        assert_eq!(std::mem::size_of::<WOW64_CONTEXT>(), 0x2CC);

        // Export resolution: kernel32 / kernelbase / api-ms-win-core-wow64 all point to the
        // kernel32 BOOL-returning export, strictly distinct from wow64.dll's NTSTATUS helper.
        let k32_ptr = crate::lookup("kernel32.dll", "Wow64GetThreadContext")
            .expect("kernel32.dll!Wow64GetThreadContext export missing");
        assert_eq!(k32_ptr, Wow64GetThreadContext as *const ());
        assert_eq!(
            crate::lookup("kernelbase.dll", "Wow64GetThreadContext"),
            Some(k32_ptr)
        );
        assert_eq!(
            crate::lookup("api-ms-win-core-wow64-l1-1-0.dll", "Wow64GetThreadContext"),
            Some(k32_ptr)
        );
        let wow64_ptr = crate::lookup("wow64.dll", "Wow64GetThreadContext")
            .expect("wow64.dll!Wow64GetThreadContext export missing");
        assert_ne!(k32_ptr, wow64_ptr);
        assert_eq!(
            crate::lookup("ntdll.dll", "RtlWow64GetThreadContext"),
            Some(crate::ntdll::RtlWow64GetThreadContext as *const ())
        );

        unsafe {
            // 1. NULL lpContext on valid CURRENT_THREAD -> FALSE + ERROR_INVALID_PARAMETER.
            teb::set_last_error(0);
            assert_eq!(Wow64GetThreadContext(handles::CURRENT_THREAD, std::ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(teb::last_status(), crate::ntdll::STATUS_INVALID_PARAMETER as u32);

            // 2. Invalid / non-thread handles -> FALSE + ERROR_INVALID_HANDLE, buffer untouched.
            const SENTINEL_BYTE: u8 = 0xA5;
            const CANARY: [u8; 8] = [0xDE, 0xAD, 0xBE, 0xEF, 0xCA, 0xFE, 0xBA, 0xBE];
            let mut buf = [SENTINEL_BYTE; 1 + 0x2CC + 8];
            buf[1 + 0x2CC..].copy_from_slice(&CANARY);
            // Write valid ContextFlags at unaligned (+1) offset.
            buf[1..5].copy_from_slice(&CONTEXT_I386_FULL.to_le_bytes());
            let expected_buf = buf;
            let unaligned_ctx = buf.as_mut_ptr().add(1) as *mut WOW64_CONTEXT;

            let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            for bad_h in [std::ptr::null_mut(), 0x1234_5678usize as HANDLE, ev] {
                teb::set_last_error(0);
                assert_eq!(Wow64GetThreadContext(bad_h, unaligned_ctx), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(buf, expected_buf, "failed call must not mutate caller WOW64_CONTEXT");
            }
            assert_eq!(CloseHandle(ev), TRUE);

            // 3. Valid native x64 threads (CURRENT_THREAD and real OpenThread handle) with
            //    i386 ContextFlags (FULL, ALL, bare CONTEXT_I386) or invalid flags (0, AMD64):
            //    honestly return FALSE + ERROR_INVALID_PARAMETER without fabricating registers.
            let opened = OpenThread(0x001F_FFFF, FALSE, GetCurrentThreadId());
            assert!(!opened.is_null());
            for flags in [CONTEXT_I386_FULL, CONTEXT_I386_ALL, CONTEXT_I386, 0, 0x0010_0007] {
                buf[1..5].copy_from_slice(&flags.to_le_bytes());
                let snap = buf;
                for h in [handles::CURRENT_THREAD, opened] {
                    teb::set_last_error(0);
                    assert_eq!(Wow64GetThreadContext(h, unaligned_ctx), FALSE);
                    assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                    assert_eq!(buf, snap, "must not fabricate WOW64_CONTEXT for native x64 thread");
                }
            }
            assert_eq!(CloseHandle(opened), TRUE);

            // Closed thread handle now fails with ERROR_INVALID_HANDLE.
            teb::set_last_error(0);
            assert_eq!(Wow64GetThreadContext(opened, unaligned_ctx), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // 4. Direct NtQueryInformationThread(ThreadWow64Context = 0x1D) length check.
            let mut ret_len = 0u32;
            assert_eq!(
                crate::ntdll::NtQueryInformationThread(
                    handles::CURRENT_THREAD,
                    0x1D,
                    buf.as_mut_ptr().add(1),
                    0x2CC - 4,
                    &mut ret_len,
                ),
                crate::ntdll::STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(ret_len, 0x2CC);

            ret_len = 999;
            buf[1..5].copy_from_slice(&CONTEXT_I386_ALL.to_le_bytes());
            assert_eq!(
                crate::ntdll::NtQueryInformationThread(
                    handles::CURRENT_THREAD,
                    0x1D,
                    buf.as_mut_ptr().add(1),
                    0x2CC,
                    &mut ret_len,
                ),
                crate::ntdll::STATUS_INVALID_PARAMETER
            );
            assert_eq!(ret_len, 0);
            assert_eq!(&buf[1 + 0x2CC..], &CANARY);
        }
    }
}
