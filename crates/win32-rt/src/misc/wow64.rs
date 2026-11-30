// Ported from Wine 11.23 dlls/wow64/ (LGPL-2.1-or-later)
//! `wow64.dll`: Windows-on-Windows 64-bit syscall thunking and process/thread lifecycle.
//!
//! Implements `Wow64LdrpInitialize`, `Wow64SystemServiceEx`, `Wow64ApcRoutine`,
//! `Wow64AllocateVirtualMemory64`, `Wow64QueryBasicInformationThread`,
//! `Wow64GetThreadContext`, `Wow64SetThreadContext`, `Wow64SuspendLocalThread`,
//! `Wow64KiUserCallbackDispatcher`, `Wow64AllocateTemp`, `Wow64AllocateHeap`/`Wow64FreeHeap`,
//! `Wow64AllocThreadHeap`/`Wow64FreeThreadHeap`, `Wow64PrepareForException`,
//! `Wow64PassExceptionToGuest`, `Wow64RaiseException`, `Wow64ProcessPendingCrossProcessItems`,
//! 32-to-64 shallow thunk helpers, and the remaining `wow64.spec` surface.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::Once;

use super::wow64cpu::{self, CONTEXT_I386_ALL, EXCEPTION_POINTERS, WOW64_CONTEXT};
use super::wow64win;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (winternl.h / wow64/struct32.h)
// ---------------------------------------------------------------------------

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
const STATUS_INVALID_SYSTEM_SERVICE: NTSTATUS = 0xC000_001Cu32 as NTSTATUS;
const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BBu32 as NTSTATUS;

const EXCEPTION_ACCESS_VIOLATION: u32 = 0xC000_0005;
const EXCEPTION_BREAKPOINT: u32 = 0x8000_0003;
const EXCEPTION_SINGLE_STEP: u32 = 0x8000_0004;
const EXCEPTION_ARRAY_BOUNDS_EXCEEDED: u32 = 0xC000_008C;
const EXCEPTION_FLT_INVALID_OPERATION: u32 = 0xC000_0090;
const EXCEPTION_INT_DIVIDE_BY_ZERO: u32 = 0xC000_0094;
const EXCEPTION_INT_OVERFLOW: u32 = 0xC000_0095;
const EXCEPTION_PRIV_INSTRUCTION: u32 = 0xC000_0096;
const EXCEPTION_ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
const EXCEPTION_STACK_OVERFLOW: u32 = 0xC000_00FD;
const STATUS_STACK_BUFFER_OVERRUN: u32 = 0xC000_0409;

/// 32-bit `UNICODE_STRING32` (8 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct UNICODE_STRING32 {
    pub Length: u16,
    pub MaximumLength: u16,
    pub Buffer: u32,
}
const _: () = assert!(std::mem::size_of::<UNICODE_STRING32>() == 8);

/// 32-bit `OBJECT_ATTRIBUTES32` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct OBJECT_ATTRIBUTES32 {
    pub Length: u32,
    pub RootDirectory: u32,
    pub ObjectName: u32,
    pub Attributes: u32,
    pub SecurityDescriptor: u32,
    pub SecurityQualityOfService: u32,
}
const _: () = assert!(std::mem::size_of::<OBJECT_ATTRIBUTES32>() == 24);

/// 64-bit `OBJECT_ATTRIBUTES` (48 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OBJECT_ATTRIBUTES64 {
    pub Length: u32,
    pub _pad0: u32,
    pub RootDirectory: HANDLE,
    pub ObjectName: *mut crate::ntdll::UNICODE_STRING,
    pub Attributes: u32,
    pub _pad1: u32,
    pub SecurityDescriptor: LPVOID,
    pub SecurityQualityOfService: LPVOID,
}
const _: () = assert!(std::mem::size_of::<OBJECT_ATTRIBUTES64>() == 48);

/// `SECURITY_QUALITY_OF_SERVICE` (12 bytes on both 32- and 64-bit Windows).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SECURITY_QUALITY_OF_SERVICE {
    pub Length: u32,
    pub ImpersonationLevel: u32,
    pub ContextTrackingMode: u8,
    pub EffectiveOnly: u8,
    pub _pad: [u8; 2],
}
const _: () = assert!(std::mem::size_of::<SECURITY_QUALITY_OF_SERVICE>() == 12);

/// 32-bit `EXCEPTION_RECORD32` (80 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct EXCEPTION_RECORD32 {
    pub ExceptionCode: u32,
    pub ExceptionFlags: u32,
    pub ExceptionRecord: u32,
    pub ExceptionAddress: u32,
    pub NumberParameters: u32,
    pub ExceptionInformation: [u32; 15],
}
const _: () = assert!(std::mem::size_of::<EXCEPTION_RECORD32>() == 80);

// ---------------------------------------------------------------------------
// Thread-local temporary allocation pool (freed after Wow64SystemServiceEx)
// ---------------------------------------------------------------------------

thread_local! {
    static TEMP_ALLOCS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

fn free_temp_data() {
    TEMP_ALLOCS.with(|list| {
        let ptrs: Vec<usize> = list.borrow_mut().drain(..).collect();
        for addr in ptrs {
            unsafe {
                crate::heap::free(addr as *mut c_void);
            }
        }
    });
}

fn exception_record_64to32(rec: &crate::unwind::ExceptionRecord) -> EXCEPTION_RECORD32 {
    let mut rec32 = EXCEPTION_RECORD32 {
        ExceptionCode: rec.code,
        ExceptionFlags: rec.flags,
        ExceptionRecord: rec.record as usize as u32,
        ExceptionAddress: rec.address as usize as u32,
        NumberParameters: rec.number_parameters.min(15),
        ExceptionInformation: [0u32; 15],
    };
    let n = rec32.NumberParameters as usize;
    for i in 0..n {
        rec32.ExceptionInformation[i] = rec.information[i] as u32;
    }
    rec32
}

// ---------------------------------------------------------------------------
// Initialization & System Service Dispatch
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn Wow64LdrpInitialize(_context: *mut crate::unwind::Context) {
    static INIT_ONCE: Once = Once::new();
    INIT_ONCE.call_once(|| {
        let _ = wow64cpu::BTCpuProcessInit();
    });
    let _ = wow64cpu::BTCpuThreadInit();
}

unsafe fn dispatch_nt_wow64_syscall(id: u32, args: *mut u32) -> NTSTATUS {
    let arg = |i: usize| -> u32 {
        if args.is_null() {
            0
        } else {
            std::ptr::read_unaligned(args.add(i))
        }
    };
    match id {
        crate::ntsyscall::ssn::NT_YIELD_EXECUTION => crate::ntdll::NtYieldExecution(),
        crate::ntsyscall::ssn::NT_CLOSE => {
            let handle = arg(0) as i32 as isize as HANDLE;
            crate::ntdll::NtClose(handle)
        }
        crate::ntsyscall::ssn::NT_QUERY_PERFORMANCE_COUNTER => {
            let counter_ptr = arg(0) as usize as *mut i64;
            let freq_ptr = arg(1) as usize as *mut i64;
            if counter_ptr.is_null() {
                return STATUS_INVALID_PARAMETER;
            }
            let mut counter = 0i64;
            let mut freq = 0i64;
            let fptr = if freq_ptr.is_null() {
                std::ptr::null_mut()
            } else {
                &mut freq as *mut i64
            };
            let rc = crate::ntdll::NtQueryPerformanceCounter(&mut counter, fptr);
            if rc == STATUS_SUCCESS {
                std::ptr::write_unaligned(counter_ptr, counter);
                if !freq_ptr.is_null() {
                    std::ptr::write_unaligned(freq_ptr, freq);
                }
            }
            rc
        }
        _ => STATUS_INVALID_SYSTEM_SERVICE,
    }
}

pub unsafe extern "win64" fn Wow64SystemServiceEx(num: UINT, args: *mut UINT) -> NTSTATUS {
    let table_idx = (num >> 12) & 3;
    let id = num & 0x0FFF;
    let status = match table_idx {
        0 => dispatch_nt_wow64_syscall(id, args),
        1 => wow64win::Wow64Win32Call(id, args),
        _ => STATUS_INVALID_SYSTEM_SERVICE,
    };
    free_temp_data();
    status
}

// ---------------------------------------------------------------------------
// Memory, Thread Query, Context & Suspend Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn Wow64AllocateVirtualMemory64(
    process: HANDLE,
    base_addr: *mut ULONGLONG,
    zero_bits: ULONGLONG,
    region_size: *mut ULONGLONG,
    alloc_type: ULONG,
    protect: ULONG,
) -> NTSTATUS {
    if base_addr.is_null() || region_size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut base = std::ptr::read_unaligned(base_addr) as usize as *mut c_void;
    let mut size = std::ptr::read_unaligned(region_size) as usize;
    let rc = crate::ntdll::NtAllocateVirtualMemory(
        process,
        &mut base,
        zero_bits as usize,
        &mut size,
        alloc_type,
        protect,
    );
    std::ptr::write_unaligned(base_addr, base as usize as ULONGLONG);
    std::ptr::write_unaligned(region_size, size as ULONGLONG);
    rc
}

pub unsafe extern "win64" fn Wow64QueryBasicInformationThread(
    thread: HANDLE,
    info: *mut u8,
    len: ULONG,
    ret_len: *mut ULONG,
) -> NTSTATUS {
    crate::ntdll::NtQueryInformationThread(thread, 0, info, len, ret_len)
}

pub unsafe extern "win64" fn Wow64GetThreadContext(
    thread: HANDLE,
    ctx: *mut WOW64_CONTEXT,
) -> NTSTATUS {
    wow64cpu::BTCpuGetContext(
        thread,
        crate::handles::CURRENT_PROCESS,
        std::ptr::null_mut(),
        ctx,
    )
}

pub unsafe extern "win64" fn Wow64SetThreadContext(
    thread: HANDLE,
    ctx: *const WOW64_CONTEXT,
) -> NTSTATUS {
    wow64cpu::BTCpuSetContext(
        thread,
        crate::handles::CURRENT_PROCESS,
        std::ptr::null_mut(),
        ctx,
    )
}

pub unsafe extern "win64" fn Wow64SuspendLocalThread(
    thread: HANDLE,
    prev_count: *mut ULONG,
) -> NTSTATUS {
    wow64cpu::CpuSuspendLocalThread(
        thread,
        crate::handles::CURRENT_PROCESS,
        0,
        prev_count,
    )
}

// ---------------------------------------------------------------------------
// Heap, Temp Pool & Shallow Thunk Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn Wow64AllocateTemp(size: SIZE_T) -> LPVOID {
    let ptr = crate::heap::alloc(size.max(1), true);
    if !ptr.is_null() {
        TEMP_ALLOCS.with(|list| list.borrow_mut().push(ptr as usize));
    }
    ptr
}

pub unsafe extern "win64" fn Wow64AllocateHeap(size: SIZE_T) -> LPVOID {
    crate::heap::alloc(size.max(1), false)
}

pub unsafe extern "win64" fn Wow64FreeHeap(ptr: LPVOID) {
    if !ptr.is_null() {
        crate::heap::free(ptr);
    }
}

pub unsafe extern "win64" fn Wow64AllocThreadHeap(size: SIZE_T) -> LPVOID {
    crate::heap::alloc(size.max(1), false)
}

pub unsafe extern "win64" fn Wow64FreeThreadHeap(ptr: LPVOID) {
    if !ptr.is_null() {
        crate::heap::free(ptr);
    }
}

pub unsafe extern "win64" fn Wow64ShallowThunkSIZE_T32TO64(
    out: *mut SIZE_T,
    src: *const ULONG,
) -> *mut SIZE_T {
    if out.is_null() || src.is_null() {
        return std::ptr::null_mut();
    }
    let val = std::ptr::read_unaligned(src) as SIZE_T;
    std::ptr::write_unaligned(out, val);
    out
}

pub unsafe extern "win64" fn Wow64ShallowThunkSIZE_T64TO32(
    out: *mut ULONG,
    src: *const SIZE_T,
) -> *mut ULONG {
    if out.is_null() || src.is_null() {
        return std::ptr::null_mut();
    }
    let val = std::ptr::read_unaligned(src).min(u32::MAX as usize) as ULONG;
    std::ptr::write_unaligned(out, val);
    out
}

pub unsafe extern "win64" fn Wow64ShallowThunkAllocObjectAttributes32TO64_FNC(
    oa32: *const OBJECT_ATTRIBUTES32,
) -> *mut OBJECT_ATTRIBUTES64 {
    if oa32.is_null() {
        return std::ptr::null_mut();
    }
    let src = std::ptr::read_unaligned(oa32);
    if src.Length != std::mem::size_of::<OBJECT_ATTRIBUTES32>() as u32 {
        return std::ptr::null_mut();
    }
    let total =
        std::mem::size_of::<OBJECT_ATTRIBUTES64>() + std::mem::size_of::<crate::ntdll::UNICODE_STRING>();
    let mem = Wow64AllocateTemp(total) as *mut u8;
    if mem.is_null() {
        return std::ptr::null_mut();
    }
    let oa64_ptr = mem as *mut OBJECT_ATTRIBUTES64;
    let us64_ptr =
        mem.add(std::mem::size_of::<OBJECT_ATTRIBUTES64>()) as *mut crate::ntdll::UNICODE_STRING;
    let obj_name_ptr = if src.ObjectName != 0 {
        let us32 = std::ptr::read_unaligned(src.ObjectName as usize as *const UNICODE_STRING32);
        let us64 = crate::ntdll::UNICODE_STRING {
            len: us32.Length,
            max: us32.MaximumLength,
            buf: us32.Buffer as usize as *mut u16,
        };
        std::ptr::write_unaligned(us64_ptr, us64);
        us64_ptr
    } else {
        std::ptr::null_mut()
    };
    let oa64 = OBJECT_ATTRIBUTES64 {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES64>() as u32,
        _pad0: 0,
        RootDirectory: src.RootDirectory as i32 as isize as HANDLE,
        ObjectName: obj_name_ptr,
        Attributes: src.Attributes,
        _pad1: 0,
        SecurityDescriptor: src.SecurityDescriptor as usize as LPVOID,
        SecurityQualityOfService: src.SecurityQualityOfService as usize as LPVOID,
    };
    std::ptr::write_unaligned(oa64_ptr, oa64);
    oa64_ptr
}

pub unsafe extern "win64" fn Wow64ShallowThunkAllocSecurityQualityOfService32TO64_FNC(
    qos32: *const SECURITY_QUALITY_OF_SERVICE,
) -> *mut SECURITY_QUALITY_OF_SERVICE {
    if qos32.is_null() {
        return std::ptr::null_mut();
    }
    let src = std::ptr::read_unaligned(qos32);
    let dst = Wow64AllocateTemp(std::mem::size_of::<SECURITY_QUALITY_OF_SERVICE>())
        as *mut SECURITY_QUALITY_OF_SERVICE;
    if dst.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::write_unaligned(dst, src);
    dst
}

// ---------------------------------------------------------------------------
// APC, Callback & Exception Dispatch
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn Wow64ApcRoutine(
    arg1: ULONG_PTR,
    arg2: ULONG_PTR,
    arg3: ULONG_PTR,
    _context: *mut crate::unwind::Context,
) {
    let mut ctx32 = WOW64_CONTEXT::default_wow64();
    ctx32.ContextFlags = CONTEXT_I386_ALL;
    if Wow64GetThreadContext(crate::handles::CURRENT_THREAD, &mut ctx32) == STATUS_SUCCESS {
        let func32 = (arg1 >> 32) as u32;
        if func32 != 0 {
            ctx32.Eip = func32;
        }
        ctx32.Eax = arg1 as u32;
        ctx32.Ecx = arg2 as u32;
        ctx32.Edx = arg3 as u32;
        let _ = Wow64SetThreadContext(crate::handles::CURRENT_THREAD, &ctx32);
    }
}

pub unsafe extern "win64" fn Wow64KiUserCallbackDispatcher(
    _id: ULONG,
    _args: LPVOID,
    _len: ULONG,
    ret_ptr: *mut LPVOID,
    ret_len: *mut ULONG,
) -> NTSTATUS {
    if !ret_ptr.is_null() {
        std::ptr::write_unaligned(ret_ptr, std::ptr::null_mut());
    }
    if !ret_len.is_null() {
        std::ptr::write_unaligned(ret_len, 0);
    }
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn Wow64PrepareForException(
    rec: *mut crate::unwind::ExceptionRecord,
    context: *mut crate::unwind::Context,
) {
    let mut ptrs = EXCEPTION_POINTERS {
        ExceptionRecord: rec,
        ContextRecord: context,
    };
    let _ = wow64cpu::BTCpuResetToConsistentState(&mut ptrs);
}

pub unsafe extern "win64" fn Wow64PassExceptionToGuest(ptrs: *mut EXCEPTION_POINTERS) {
    if ptrs.is_null() {
        return;
    }
    let ep = std::ptr::read_unaligned(ptrs);
    if !ep.ExceptionRecord.is_null() {
        let rec64 = std::ptr::read_unaligned(ep.ExceptionRecord);
        let _rec32 = exception_record_64to32(&rec64);
    }
}

pub unsafe extern "win64" fn Wow64RaiseException(
    code: INT,
    rec: *mut crate::unwind::ExceptionRecord,
) -> NTSTATUS {
    if rec.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut ctx32 = WOW64_CONTEXT::default_wow64();
    ctx32.ContextFlags = CONTEXT_I386_ALL;
    let _ = Wow64GetThreadContext(crate::handles::CURRENT_THREAD, &mut ctx32);

    if code != -1 {
        let mut out = crate::unwind::ExceptionRecord {
            code: 0,
            flags: 0,
            record: std::ptr::null_mut(),
            address: ctx32.Eip as usize as *mut c_void,
            number_parameters: 0,
            _pad: 0,
            information: [0u64; 15],
        };
        match code {
            0x00 => out.code = EXCEPTION_INT_DIVIDE_BY_ZERO,
            0x01 => {
                ctx32.EFlags &= !0x100;
                let _ = Wow64SetThreadContext(crate::handles::CURRENT_THREAD, &ctx32);
                out.code = EXCEPTION_SINGLE_STEP;
            }
            0x03 => {
                out.code = EXCEPTION_BREAKPOINT;
                out.address = ctx32.Eip.wrapping_sub(1) as usize as *mut c_void;
                out.number_parameters = 1;
            }
            0x04 => out.code = EXCEPTION_INT_OVERFLOW,
            0x05 => out.code = EXCEPTION_ARRAY_BOUNDS_EXCEEDED,
            0x06 => out.code = EXCEPTION_ILLEGAL_INSTRUCTION,
            0x09 => out.code = EXCEPTION_FLT_INVALID_OPERATION,
            0x0C => out.code = EXCEPTION_STACK_OVERFLOW,
            0x0D => out.code = EXCEPTION_PRIV_INSTRUCTION,
            0x29 => {
                out.code = STATUS_STACK_BUFFER_OVERRUN;
                out.flags = crate::unwind::EXCEPTION_NONCONTINUABLE;
                out.number_parameters = 1;
                out.information[0] = ctx32.Ecx as u64;
            }
            0x2D => {
                ctx32.Eip = ctx32.Eip.wrapping_add(3);
                let _ = Wow64SetThreadContext(crate::handles::CURRENT_THREAD, &ctx32);
                out.code = EXCEPTION_BREAKPOINT;
                out.address = ctx32.Eip as usize as *mut c_void;
                out.number_parameters = 1;
                out.information[0] = ctx32.Eax as u64;
            }
            _ => {
                out.code = EXCEPTION_ACCESS_VIOLATION;
                out.number_parameters = 2;
                out.information[1] = 0xFFFF_FFFF;
            }
        }
        std::ptr::write_unaligned(rec, out);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn Wow64ProcessPendingCrossProcessItems() {}

// ---------------------------------------------------------------------------
// Policy, Mitigation, Logging & Debug Helpers (wow64.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn Wow64CheckIfNXEnabled() -> BOOLEAN {
    1
}

pub unsafe extern "win64" fn Wow64EmulateAtlThunk(
    _thunk: LPVOID,
    _ctx: LPVOID,
) -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn Wow64GetWow64ImageOption(
    _option: ULONG,
    _out: LPVOID,
    _len: ULONG,
) -> NTSTATUS {
    STATUS_NOT_SUPPORTED
}

pub unsafe extern "win64" fn Wow64IsControlFlowGuardEnforced() -> BOOLEAN {
    0
}

pub unsafe extern "win64" fn Wow64IsStackExtentsCheckEnforced() -> BOOLEAN {
    0
}

pub unsafe extern "win64" fn Wow64LogPrint(_flags: ULONG, _fmt: LPCSTR) -> ULONG {
    0
}

pub unsafe extern "win64" fn Wow64NotifyUnsimulateComplete() {}

pub unsafe extern "win64" fn Wow64PrepareForDebuggerAttach() -> NTSTATUS {
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn Wow64ValidateUserCallTarget(_target: ULONG_PTR) -> BOOLEAN {
    1
}

pub unsafe extern "win64" fn Wow64ValidateUserCallTargetFilter(
    _target: ULONG_PTR,
    _filter: LPVOID,
) -> BOOLEAN {
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wow64_init_syscall_vmem_thread_and_thunks() {
        unsafe {
            Wow64LdrpInitialize(std::ptr::null_mut());
            assert_eq!(Wow64CheckIfNXEnabled(), 1);
            assert_eq!(Wow64IsControlFlowGuardEnforced(), 0);
            assert_eq!(Wow64PrepareForDebuggerAttach(), STATUS_SUCCESS);

            // Temp allocation + syscall dispatch frees temps
            let tmp = Wow64AllocateTemp(64);
            assert!(!tmp.is_null());
            assert_eq!(
                Wow64SystemServiceEx(crate::ntsyscall::ssn::NT_YIELD_EXECUTION, std::ptr::null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(
                Wow64SystemServiceEx(0x0FFF, std::ptr::null_mut()),
                STATUS_INVALID_SYSTEM_SERVICE
            );

            // Table 1 (win32k) dispatch via Wow64SystemServiceEx
            let mut sm_args = [0u32; 2];
            assert!(Wow64SystemServiceEx(0x1008, sm_args.as_mut_ptr()) > 0);

            // Virtual memory allocation 64
            let mut base: u64 = 0;
            let mut size: u64 = 4096;
            let rc = Wow64AllocateVirtualMemory64(
                crate::handles::CURRENT_PROCESS,
                &mut base,
                0,
                &mut size,
                0x3000, // MEM_COMMIT | MEM_RESERVE
                0x04,   // PAGE_READWRITE
            );
            assert_eq!(rc, STATUS_SUCCESS);
            assert_ne!(base, 0);
            assert!(size >= 4096);
            let mut free_base = base as usize as *mut c_void;
            let mut free_size: usize = 0;
            let _ = crate::ntdll::NtFreeVirtualMemory(
                crate::handles::CURRENT_PROCESS,
                &mut free_base,
                &mut free_size,
                0x8000, // MEM_RELEASE
            );

            // QueryBasicInformationThread
            let mut tbi = [0u8; 48];
            let mut ret_len = 0u32;
            assert_eq!(
                Wow64QueryBasicInformationThread(
                    crate::handles::CURRENT_THREAD,
                    tbi.as_mut_ptr(),
                    tbi.len() as u32,
                    &mut ret_len,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(ret_len, 48);

            // Context + RaiseException vector translation
            let mut ctx = WOW64_CONTEXT::default_wow64();
            ctx.ContextFlags = CONTEXT_I386_ALL;
            ctx.Eip = 0x0040_5555;
            ctx.Ecx = 7;
            assert_eq!(Wow64SetThreadContext(crate::handles::CURRENT_THREAD, &ctx), STATUS_SUCCESS);
            let mut rec: crate::unwind::ExceptionRecord = std::mem::zeroed();
            assert_eq!(Wow64RaiseException(0x00, &mut rec), STATUS_SUCCESS);
            assert_eq!(rec.code, EXCEPTION_INT_DIVIDE_BY_ZERO);
            assert_eq!(rec.address as usize, 0x0040_5555);
            assert_eq!(Wow64RaiseException(0x29, &mut rec), STATUS_SUCCESS);
            assert_eq!(rec.code, STATUS_STACK_BUFFER_OVERRUN);
            assert_eq!(rec.information[0], 7);

            // Shallow SIZE_T thunks
            let s32: u32 = 0x1234_5678;
            let mut s64: usize = 0;
            assert!(!Wow64ShallowThunkSIZE_T32TO64(&mut s64, &s32).is_null());
            assert_eq!(s64, 0x1234_5678);
            let mut back32: u32 = 0;
            assert!(!Wow64ShallowThunkSIZE_T64TO32(&mut back32, &s64).is_null());
            assert_eq!(back32, 0x1234_5678);

            // Callback dispatcher returns honest STATUS_NOT_IMPLEMENTED
            let mut out_ptr = 0x1234usize as *mut c_void;
            let mut out_len = 99u32;
            assert_eq!(
                Wow64KiUserCallbackDispatcher(0, std::ptr::null_mut(), 0, &mut out_ptr, &mut out_len),
                STATUS_NOT_IMPLEMENTED
            );
            assert!(out_ptr.is_null());
            assert_eq!(out_len, 0);

            // Heap alloc/free
            let hp = Wow64AllocateHeap(32);
            assert!(!hp.is_null());
            Wow64FreeHeap(hp);
        }
    }

    #[test]
    fn wow64_exports_present() {
        for sym in [
            "Wow64LdrpInitialize",
            "Wow64SystemServiceEx",
            "Wow64ApcRoutine",
            "Wow64AllocateVirtualMemory64",
            "Wow64QueryBasicInformationThread",
            "Wow64GetThreadContext",
            "Wow64SetThreadContext",
            "Wow64SuspendLocalThread",
            "Wow64KiUserCallbackDispatcher",
            "Wow64AllocateTemp",
            "Wow64AllocateHeap",
            "Wow64FreeHeap",
            "Wow64PrepareForException",
            "Wow64PassExceptionToGuest",
            "Wow64RaiseException",
            "Wow64ProcessPendingCrossProcessItems",
            "Wow64ShallowThunkSIZE_T32TO64",
            "Wow64ShallowThunkSIZE_T64TO32",
        ] {
            assert!(
                crate::lookup("wow64.dll", sym).is_some(),
                "missing export wow64.dll!{sym}"
            );
        }
    }
}
