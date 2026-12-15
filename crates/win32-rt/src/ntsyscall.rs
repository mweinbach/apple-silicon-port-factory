//! Windows 10 22H2 (Build 19045) x64 System Service Descriptor Table (`SSDT`)
//! direct `syscall` (`0F 05`) dispatcher and authentic `ntdll.dll` stub generator.
//!
//! Why this exists:
//! User-mode anti-cheat and anti-tamper systems (Overwatch/Byfron, EAC, BattlEye,
//! Denuvo, Arxan) frequently bypass imported Win32 APIs and either:
//! 1. Execute raw `x86-64` `syscall` (`0F 05`) instructions directly with the
//!    Windows NT System Service Number (`SSN`) in `EAX`, 1st arg in `R10`
//!    (per `mov r10, rcx`), 2nd in `RDX`, 3rd in `R8`, 4th in `R9`, and 5th+
//!    arguments at `[RSP + 0x28 + 8*i]`.
//! 2. Scan `ntdll.dll` exports in memory to verify they start with the canonical
//!    unhooked byte sequence `4C 8B D1 B8 <ssn:u32> 0F 05 C3` (`mov r10, rcx;
//!    mov eax, <SSN>; syscall; ret`) and dynamically read the 32-bit SSN at `+4`.

use crate::ntdll::{self, UNICODE_STRING};
use crate::types::{HANDLE, NTSTATUS};
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::Mutex;

/// Canonical Windows 10 22H2 (Build 19045) x64 System Service Numbers (SSNs).
///
/// Entries `0x0000..=0x0062` are the fixed low-index x64 NT services; entries
/// `>= 0x0063` follow the Windows 10 22H2 (19045) alphabetical SSDT order.
pub mod ssn {
    pub const NT_ACCESS_CHECK: u32 = 0x0000;
    pub const NT_WORKER_FACTORY_WORKER_READY: u32 = 0x0001;
    pub const NT_WAIT_FOR_SINGLE_OBJECT: u32 = 0x0004;
    pub const NT_CALLBACK_RETURN: u32 = 0x0005;
    pub const NT_READ_FILE: u32 = 0x0006;
    pub const NT_DEVICE_IO_CONTROL_FILE: u32 = 0x0007;
    pub const NT_WRITE_FILE: u32 = 0x0008;
    pub const NT_REMOVE_IO_COMPLETION: u32 = 0x0009;
    pub const NT_RELEASE_SEMAPHORE: u32 = 0x000A;
    pub const NT_REPLY_WAIT_RECEIVE_PORT: u32 = 0x000B;
    pub const NT_SET_INFORMATION_THREAD: u32 = 0x000D;
    pub const NT_SET_EVENT: u32 = 0x000E;
    pub const NT_CLOSE: u32 = 0x000F;
    pub const NT_QUERY_OBJECT: u32 = 0x0010;
    #[doc(hidden)]
    pub const NT_DUPLICATE_OBJECT_ALT: u32 = NT_QUERY_OBJECT;
    pub const NT_QUERY_INFORMATION_FILE: u32 = 0x0011;
    pub const NT_OPEN_KEY: u32 = 0x0012;
    pub const NT_ALLOCATE_VIRTUAL_MEMORY: u32 = 0x0018;
    pub const NT_QUERY_INFORMATION_PROCESS: u32 = 0x0019;
    pub const NT_WAIT_FOR_MULTIPLE_OBJECTS32: u32 = 0x001A;
    pub const NT_SET_INFORMATION_PROCESS: u32 = 0x001C;
    pub const NT_FREE_VIRTUAL_MEMORY: u32 = 0x001E;
    pub const NT_QUERY_VIRTUAL_MEMORY: u32 = 0x0023;
    pub const NT_QUERY_INFORMATION_THREAD: u32 = 0x0025;
    pub const NT_OPEN_PROCESS: u32 = 0x0026;
    pub const NT_SET_INFORMATION_FILE: u32 = 0x0027;
    pub const NT_MAP_VIEW_OF_SECTION: u32 = 0x0028;
    pub const NT_UNMAP_VIEW_OF_SECTION: u32 = 0x002A;
    pub const NT_TERMINATE_PROCESS: u32 = 0x002C;
    pub const NT_QUERY_PERFORMANCE_COUNTER: u32 = 0x0031;
    pub const NT_OPEN_FILE: u32 = 0x0033;
    pub const NT_DELAY_EXECUTION: u32 = 0x0034;
    pub const NT_QUERY_DIRECTORY_FILE: u32 = 0x0035;
    pub const NT_QUERY_SYSTEM_INFORMATION: u32 = 0x0036;
    pub const NT_OPEN_SECTION: u32 = 0x0037;
    pub const NT_WRITE_VIRTUAL_MEMORY: u32 = 0x003A;
    pub const NT_DUPLICATE_OBJECT: u32 = 0x003C;
    pub const NT_QUERY_ATTRIBUTES_FILE: u32 = 0x003D;
    pub const NT_CLEAR_EVENT: u32 = 0x003E;
    pub const NT_READ_VIRTUAL_MEMORY: u32 = 0x003F;
    pub const NT_CONTINUE: u32 = 0x0043;
    pub const NT_YIELD_EXECUTION: u32 = 0x0046;
    pub const NT_CREATE_EVENT: u32 = 0x0048;
    pub const NT_CREATE_SECTION: u32 = 0x004A;
    pub const NT_PROTECT_VIRTUAL_MEMORY: u32 = 0x0050;
    pub const NT_QUERY_SECTION: u32 = 0x0051;
    pub const NT_CREATE_FILE: u32 = 0x0055;
    pub const NT_WAIT_FOR_MULTIPLE_OBJECTS: u32 = 0x005B;
    pub const NT_ALLOCATE_VIRTUAL_MEMORY_EX: u32 = 0x0076;
    pub const NT_COMMIT_TRANSACTION: u32 = 0x0099;
    pub const NT_CREATE_THREAD_EX: u32 = 0x00C2;
    pub const NT_CREATE_TIMER: u32 = 0x00C3;
    pub const NT_CREATE_TRANSACTION: u32 = 0x00C7;
    pub const NT_FLUSH_INSTRUCTION_CACHE: u32 = 0x00E9;
    pub const NT_GET_CONTEXT_THREAD: u32 = 0x00F3;
    pub const NT_GET_NEXT_THREAD: u32 = 0x00F9;
    pub const NT_IMPERSONATE_ANONYMOUS_TOKEN: u32 = 0x00FD;
    pub const NT_OPEN_THREAD: u32 = 0x012F;
    pub const NT_QUERY_FULL_ATTRIBUTES_FILE: u32 = 0x0147;
    pub const NT_QUERY_TIMER_RESOLUTION: u32 = 0x0163;
    pub const NT_RAISE_EXCEPTION: u32 = 0x0168;
    pub const NT_SET_CONTEXT_THREAD: u32 = 0x018D;
    pub const NT_SET_TIMER_RESOLUTION: u32 = 0x01B2;
}

/// Metadata entry for a Windows 10 22H2 x64 syscall.
#[derive(Debug, Clone, Copy)]
pub struct SyscallDesc {
    pub ssn: u32,
    pub name: &'static str,
    pub arg_count: u8,
}

/// All syscalls wired into [`dispatch_nt_syscall`] (sorted by Windows 10 22H2 SSN).
pub static SYSCALL_TABLE: &[SyscallDesc] = &[
    SyscallDesc { ssn: ssn::NT_ACCESS_CHECK, name: "NtAccessCheck", arg_count: 8 },
    SyscallDesc { ssn: ssn::NT_WAIT_FOR_SINGLE_OBJECT, name: "NtWaitForSingleObject", arg_count: 3 },
    SyscallDesc { ssn: ssn::NT_CALLBACK_RETURN, name: "NtCallbackReturn", arg_count: 3 },
    SyscallDesc { ssn: ssn::NT_READ_FILE, name: "NtReadFile", arg_count: 9 },
    SyscallDesc { ssn: ssn::NT_DEVICE_IO_CONTROL_FILE, name: "NtDeviceIoControlFile", arg_count: 10 },
    SyscallDesc { ssn: ssn::NT_WRITE_FILE, name: "NtWriteFile", arg_count: 9 },
    SyscallDesc { ssn: ssn::NT_REMOVE_IO_COMPLETION, name: "NtRemoveIoCompletion", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_RELEASE_SEMAPHORE, name: "NtReleaseSemaphore", arg_count: 3 },
    SyscallDesc { ssn: ssn::NT_REPLY_WAIT_RECEIVE_PORT, name: "NtReplyWaitReceivePort", arg_count: 4 },
    SyscallDesc { ssn: ssn::NT_SET_INFORMATION_THREAD, name: "NtSetInformationThread", arg_count: 4 },
    SyscallDesc { ssn: ssn::NT_SET_EVENT, name: "NtSetEvent", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_CLOSE, name: "NtClose", arg_count: 1 },
    SyscallDesc { ssn: ssn::NT_QUERY_OBJECT, name: "NtQueryObject", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_QUERY_INFORMATION_FILE, name: "NtQueryInformationFile", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_OPEN_KEY, name: "NtOpenKey", arg_count: 3 },
    SyscallDesc { ssn: ssn::NT_ALLOCATE_VIRTUAL_MEMORY, name: "NtAllocateVirtualMemory", arg_count: 6 },
    SyscallDesc { ssn: ssn::NT_QUERY_INFORMATION_PROCESS, name: "NtQueryInformationProcess", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS32, name: "NtWaitForMultipleObjects32", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_SET_INFORMATION_PROCESS, name: "NtSetInformationProcess", arg_count: 4 },
    SyscallDesc { ssn: ssn::NT_FREE_VIRTUAL_MEMORY, name: "NtFreeVirtualMemory", arg_count: 4 },
    SyscallDesc { ssn: ssn::NT_QUERY_VIRTUAL_MEMORY, name: "NtQueryVirtualMemory", arg_count: 6 },
    SyscallDesc { ssn: ssn::NT_QUERY_INFORMATION_THREAD, name: "NtQueryInformationThread", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_OPEN_PROCESS, name: "NtOpenProcess", arg_count: 4 },
    SyscallDesc { ssn: ssn::NT_SET_INFORMATION_FILE, name: "NtSetInformationFile", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_MAP_VIEW_OF_SECTION, name: "NtMapViewOfSection", arg_count: 10 },
    SyscallDesc { ssn: ssn::NT_UNMAP_VIEW_OF_SECTION, name: "NtUnmapViewOfSection", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_TERMINATE_PROCESS, name: "NtTerminateProcess", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_QUERY_PERFORMANCE_COUNTER, name: "NtQueryPerformanceCounter", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_OPEN_FILE, name: "NtOpenFile", arg_count: 6 },
    SyscallDesc { ssn: ssn::NT_DELAY_EXECUTION, name: "NtDelayExecution", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_QUERY_DIRECTORY_FILE, name: "NtQueryDirectoryFile", arg_count: 11 },
    SyscallDesc { ssn: ssn::NT_QUERY_SYSTEM_INFORMATION, name: "NtQuerySystemInformation", arg_count: 4 },
    SyscallDesc { ssn: ssn::NT_OPEN_SECTION, name: "NtOpenSection", arg_count: 3 },
    SyscallDesc { ssn: ssn::NT_WRITE_VIRTUAL_MEMORY, name: "NtWriteVirtualMemory", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_DUPLICATE_OBJECT, name: "NtDuplicateObject", arg_count: 7 },
    SyscallDesc { ssn: ssn::NT_QUERY_ATTRIBUTES_FILE, name: "NtQueryAttributesFile", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_CLEAR_EVENT, name: "NtClearEvent", arg_count: 1 },
    SyscallDesc { ssn: ssn::NT_READ_VIRTUAL_MEMORY, name: "NtReadVirtualMemory", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_CONTINUE, name: "NtContinue", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_YIELD_EXECUTION, name: "NtYieldExecution", arg_count: 0 },
    SyscallDesc { ssn: ssn::NT_CREATE_EVENT, name: "NtCreateEvent", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_CREATE_SECTION, name: "NtCreateSection", arg_count: 7 },
    SyscallDesc { ssn: ssn::NT_PROTECT_VIRTUAL_MEMORY, name: "NtProtectVirtualMemory", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_QUERY_SECTION, name: "NtQuerySection", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_CREATE_FILE, name: "NtCreateFile", arg_count: 11 },
    SyscallDesc { ssn: ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS, name: "NtWaitForMultipleObjects", arg_count: 5 },
    SyscallDesc { ssn: ssn::NT_ALLOCATE_VIRTUAL_MEMORY_EX, name: "NtAllocateVirtualMemoryEx", arg_count: 7 },
    SyscallDesc { ssn: ssn::NT_COMMIT_TRANSACTION, name: "NtCommitTransaction", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_CREATE_THREAD_EX, name: "NtCreateThreadEx", arg_count: 11 },
    SyscallDesc { ssn: ssn::NT_CREATE_TIMER, name: "NtCreateTimer", arg_count: 4 },
    SyscallDesc { ssn: ssn::NT_CREATE_TRANSACTION, name: "NtCreateTransaction", arg_count: 10 },
    SyscallDesc { ssn: ssn::NT_FLUSH_INSTRUCTION_CACHE, name: "NtFlushInstructionCache", arg_count: 3 },
    SyscallDesc { ssn: ssn::NT_GET_CONTEXT_THREAD, name: "NtGetContextThread", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_GET_NEXT_THREAD, name: "NtGetNextThread", arg_count: 6 },
    SyscallDesc { ssn: ssn::NT_OPEN_THREAD, name: "NtOpenThread", arg_count: 4 },
    SyscallDesc { ssn: ssn::NT_QUERY_FULL_ATTRIBUTES_FILE, name: "NtQueryFullAttributesFile", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_QUERY_TIMER_RESOLUTION, name: "NtQueryTimerResolution", arg_count: 3 },
    SyscallDesc { ssn: ssn::NT_RAISE_EXCEPTION, name: "NtRaiseException", arg_count: 3 },
    SyscallDesc { ssn: ssn::NT_SET_CONTEXT_THREAD, name: "NtSetContextThread", arg_count: 2 },
    SyscallDesc { ssn: ssn::NT_SET_TIMER_RESOLUTION, name: "NtSetTimerResolution", arg_count: 3 },
];

/// Look up a syscall descriptor by its Windows 10 22H2 SSN.
pub fn lookup_by_ssn(ssn: u32) -> Option<&'static SyscallDesc> {
    SYSCALL_TABLE.iter().find(|d| d.ssn == ssn)
}

/// Look up the Windows 10 22H2 SSN for an `Nt*` or `Zw*` export name.
pub fn lookup_ssn_by_name(name: &str) -> Option<u32> {
    let suffix = name.strip_prefix("Nt").or_else(|| name.strip_prefix("Zw"))?;
    SYSCALL_TABLE
        .iter()
        .find(|d| d.name.strip_prefix("Nt") == Some(suffix))
        .map(|d| d.ssn)
}

/// Encode the canonical 16-byte Windows x64 `ntdll.dll` syscall stub:
/// ```text
/// 4C 8B D1          mov r10, rcx
/// B8 <ssn:u32>      mov eax, <ssn>
/// 0F 05             syscall
/// C3                ret
/// 0F 1F 44 00 00    nop dword ptr [rax + rax*1 + 0x00]
/// ```
/// Anti-cheats inspect `ntdll.dll` export addresses for this exact byte pattern
/// both to verify `ntdll.dll` is unhooked and to extract the 32-bit SSN at `+4`.
pub const fn encode_ntdll_syscall_stub(ssn: u32) -> [u8; 16] {
    let b = ssn.to_le_bytes();
    [
        0x4C, 0x8B, 0xD1, // mov r10, rcx
        0xB8, b[0], b[1], b[2], b[3], // mov eax, imm32
        0x0F, 0x05, // syscall
        0xC3, // ret
        0x0F, 0x1F, 0x44, 0x00, 0x00, // 5-byte nop padding
    ]
}

#[inline(always)]
unsafe fn stack_arg(rsp: u64, index_from_5th: usize) -> u64 {
    if rsp < 0x1000 {
        return 0;
    }
    let Some(offset) = (index_from_5th as u64)
        .checked_mul(8)
        .and_then(|v| v.checked_add(0x28))
    else {
        return 0;
    };
    let Some(addr) = rsp.checked_add(offset) else {
        return 0;
    };
    std::ptr::read_unaligned(addr as *const u64)
}

fn known_unimplemented_name(ssn: u32) -> Option<&'static str> {
    match ssn {
        ssn::NT_WORKER_FACTORY_WORKER_READY => Some("NtWorkerFactoryWorkerReady"),
        ssn::NT_IMPERSONATE_ANONYMOUS_TOKEN => Some("NtImpersonateAnonymousToken"),
        _ => None,
    }
}

/// Dispatch a direct `x86-64` `syscall` (`0F 05`) instruction using the
/// Windows x64 syscall ABI:
/// - `ssn`: `EAX` (System Service Number)
/// - `r10`: 1st argument (`R10`, copied from `RCX` by `mov r10, rcx`)
/// - `rdx`: 2nd argument
/// - `r8`:  3rd argument
/// - `r9`:  4th argument
/// - `rsp`: Guest stack pointer (`[rsp + 0x28]` = 5th arg, `[rsp + 0x30]` = 6th arg, ...)
pub unsafe extern "win64" fn dispatch_nt_syscall(
    ssn: u32,
    r10: u64,
    rdx: u64,
    r8: u64,
    r9: u64,
    rsp: u64,
) -> NTSTATUS {
    let sym_name = lookup_by_ssn(ssn)
        .map(|d| d.name)
        .or_else(|| known_unimplemented_name(ssn))
        .unwrap_or("unknown");
    log::debug!(
        "ntsyscall: {sym_name} (SSN=0x{ssn:04x}, r10=0x{r10:x}, rdx=0x{rdx:x}, r8=0x{r8:x}, r9=0x{r9:x}, rsp=0x{rsp:x})"
    );

    match ssn {
        ssn::NT_ACCESS_CHECK => ntdll::NtAccessCheck(
            r10 as *const u8,
            rdx as HANDLE,
            r8 as u32,
            r9 as *const u8,
            stack_arg(rsp, 0) as *mut u8,
            stack_arg(rsp, 1) as *mut u32,
            stack_arg(rsp, 2) as *mut u32,
            stack_arg(rsp, 3) as *mut NTSTATUS,
        ),
        ssn::NT_CALLBACK_RETURN => {
            ntdll::NtCallbackReturn(r10 as *mut c_void, rdx as u32, r8 as NTSTATUS)
        }
        ssn::NT_WAIT_FOR_SINGLE_OBJECT => {
            ntdll::NtWaitForSingleObject(r10 as HANDLE, rdx as u8, r8 as *const i64)
        }
        ssn::NT_READ_FILE => ntdll::NtReadFile(
            r10 as HANDLE,
            rdx as HANDLE,
            r8 as *const c_void,
            r9 as *mut c_void,
            stack_arg(rsp, 0) as *mut u8,
            stack_arg(rsp, 1) as *mut c_void,
            stack_arg(rsp, 2) as u32,
            stack_arg(rsp, 3) as *const i64,
            stack_arg(rsp, 4) as *const u32,
        ),
        ssn::NT_DEVICE_IO_CONTROL_FILE => ntdll::nt_device_io_control_file(
            r10 as HANDLE,
            rdx as HANDLE,
            r8 as *const c_void,
            r9 as *mut c_void,
            stack_arg(rsp, 0) as *mut u8,
            stack_arg(rsp, 1) as u32,
            stack_arg(rsp, 2) as *const c_void,
            stack_arg(rsp, 3) as u32,
            stack_arg(rsp, 4) as *mut c_void,
            stack_arg(rsp, 5) as u32,
        ),
        ssn::NT_WRITE_FILE => ntdll::NtWriteFile(
            r10 as HANDLE,
            rdx as HANDLE,
            r8 as *const c_void,
            r9 as *mut c_void,
            stack_arg(rsp, 0) as *mut u8,
            stack_arg(rsp, 1) as *const c_void,
            stack_arg(rsp, 2) as u32,
            stack_arg(rsp, 3) as *const i64,
            stack_arg(rsp, 4) as *const u32,
        ),
        ssn::NT_REMOVE_IO_COMPLETION => ntdll::NtRemoveIoCompletion(
            r10 as HANDLE,
            rdx as *mut usize,
            r8 as *mut *mut c_void,
            r9 as *mut u8,
            stack_arg(rsp, 0) as *const i64,
        ),
        ssn::NT_REPLY_WAIT_RECEIVE_PORT => ntdll::NtReplyWaitReceivePort(
            r10 as HANDLE, rdx as *mut usize, r8 as *const u8, r9 as *mut u8,
        ),
        ssn::NT_RELEASE_SEMAPHORE => {
            ntdll::NtReleaseSemaphore(r10 as HANDLE, rdx as i32, r8 as *mut i32)
        }
        ssn::NT_SET_INFORMATION_THREAD => ntdll::NtSetInformationThread(
            r10 as HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as u32,
        ),
        ssn::NT_SET_EVENT => ntdll::NtSetEvent(r10 as HANDLE, rdx as *mut i32),
        ssn::NT_CLOSE => ntdll::NtClose(r10 as HANDLE),
        ssn::NT_QUERY_OBJECT => ntdll::nt_query_object(
            r10 as HANDLE,
            rdx as u32,
            r8 as *mut u8,
            r9 as u32,
            stack_arg(rsp, 0) as *mut u32,
        ),
        ssn::NT_QUERY_INFORMATION_FILE => ntdll::nt_query_information_file(
            r10 as HANDLE,
            rdx as *mut u8,
            r8 as *mut u8,
            r9 as u32,
            stack_arg(rsp, 0) as u32,
        ),
        ssn::NT_OPEN_KEY => ntdll::nt_open_key(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
        ),
        ssn::NT_ALLOCATE_VIRTUAL_MEMORY => ntdll::NtAllocateVirtualMemory(
            r10 as HANDLE,
            rdx as *mut *mut c_void,
            r8 as usize,
            r9 as *mut usize,
            stack_arg(rsp, 0) as u32,
            stack_arg(rsp, 1) as u32,
        ),
        ssn::NT_QUERY_INFORMATION_PROCESS => ntdll::NtQueryInformationProcess(
            r10 as HANDLE,
            rdx as u32,
            r8 as *mut u8,
            r9 as u32,
            stack_arg(rsp, 0) as *mut u32,
        ),
        ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS32 => ntdll::nt_wait_for_multiple_objects32(
            r10 as u32,
            rdx as *const i32,
            r8 as u32,
            r9 as u8,
            stack_arg(rsp, 0) as *const i64,
        ),
        ssn::NT_SET_INFORMATION_PROCESS => ntdll::NtSetInformationProcess(
            r10 as HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as u32,
        ),
        ssn::NT_FREE_VIRTUAL_MEMORY => ntdll::NtFreeVirtualMemory(
            r10 as HANDLE,
            rdx as *mut *mut c_void,
            r8 as *mut usize,
            r9 as u32,
        ),
        ssn::NT_QUERY_VIRTUAL_MEMORY => ntdll::NtQueryVirtualMemory(
            r10 as HANDLE,
            rdx as *const c_void,
            r8 as u32,
            r9 as *mut c_void,
            stack_arg(rsp, 0) as usize,
            stack_arg(rsp, 1) as *mut usize,
        ),
        ssn::NT_QUERY_INFORMATION_THREAD => ntdll::NtQueryInformationThread(
            r10 as HANDLE,
            rdx as u32,
            r8 as *mut u8,
            r9 as u32,
            stack_arg(rsp, 0) as *mut u32,
        ),
        ssn::NT_OPEN_PROCESS => ntdll::NtOpenProcess(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as *const c_void,
        ),
        ssn::NT_SET_INFORMATION_FILE => ntdll::nt_set_information_file(
            r10 as HANDLE,
            rdx as *mut u8,
            r8 as *const u8,
            r9 as u32,
            stack_arg(rsp, 0) as u32,
        ),
        ssn::NT_MAP_VIEW_OF_SECTION => ntdll::NtMapViewOfSection(
            r10 as HANDLE,
            rdx as HANDLE,
            r8 as *mut *mut c_void,
            r9 as usize,
            stack_arg(rsp, 0) as usize,
            stack_arg(rsp, 1) as *mut i64,
            stack_arg(rsp, 2) as *mut usize,
            stack_arg(rsp, 3) as u32,
            stack_arg(rsp, 4) as u32,
            stack_arg(rsp, 5) as u32,
        ),
        ssn::NT_UNMAP_VIEW_OF_SECTION => {
            ntdll::NtUnmapViewOfSection(r10 as HANDLE, rdx as *mut c_void)
        }
        ssn::NT_TERMINATE_PROCESS => ntdll::NtTerminateProcess(r10 as HANDLE, rdx as NTSTATUS),
        ssn::NT_QUERY_PERFORMANCE_COUNTER => {
            ntdll::NtQueryPerformanceCounter(r10 as *mut i64, rdx as *mut i64)
        }
        ssn::NT_OPEN_FILE => ntdll::NtOpenFile(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as *mut u8,
            stack_arg(rsp, 0) as u32,
            stack_arg(rsp, 1) as u32,
        ),
        ssn::NT_DELAY_EXECUTION => ntdll::NtDelayExecution(r10 as u8, rdx as *const i64),
        ssn::NT_QUERY_DIRECTORY_FILE => ntdll::nt_query_directory_file(
            r10 as HANDLE,
            rdx as HANDLE,
            r8 as *const c_void,
            r9 as *mut c_void,
            stack_arg(rsp, 0) as *mut u8,
            stack_arg(rsp, 1) as *mut u8,
            stack_arg(rsp, 2) as u32,
            stack_arg(rsp, 3) as u32,
            stack_arg(rsp, 4) as u8,
            stack_arg(rsp, 5) as *const UNICODE_STRING,
            stack_arg(rsp, 6) as u8,
        ),
        ssn::NT_QUERY_SYSTEM_INFORMATION => ntdll::NtQuerySystemInformation(
            r10 as u32,
            rdx as *mut u8,
            r8 as u32,
            r9 as *mut u32,
        ),
        ssn::NT_OPEN_SECTION => ntdll::nt_open_section(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
        ),
        ssn::NT_WRITE_VIRTUAL_MEMORY => ntdll::NtWriteVirtualMemory(
            r10 as HANDLE,
            rdx as *mut c_void,
            r8 as *const c_void,
            r9 as usize,
            stack_arg(rsp, 0) as *mut usize,
        ),
        ssn::NT_DUPLICATE_OBJECT => ntdll::NtDuplicateObject(
            r10 as HANDLE,
            rdx as HANDLE,
            r8 as HANDLE,
            r9 as *mut HANDLE,
            stack_arg(rsp, 0) as u32,
            stack_arg(rsp, 1) as u32,
            stack_arg(rsp, 2) as u32,
        ),
        ssn::NT_QUERY_ATTRIBUTES_FILE => {
            ntdll::NtQueryAttributesFile(r10 as *const c_void, rdx as *mut u8)
        }
        ssn::NT_CLEAR_EVENT => ntdll::NtClearEvent(r10 as HANDLE),
        ssn::NT_READ_VIRTUAL_MEMORY => ntdll::NtReadVirtualMemory(
            r10 as HANDLE,
            rdx as *const c_void,
            r8 as *mut c_void,
            r9 as usize,
            stack_arg(rsp, 0) as *mut usize,
        ),
        ssn::NT_CONTINUE => ntdll::nt_continue_with_callers(
            r10 as *const crate::unwind::Context,
            rdx as u8,
            &[
                dispatch_nt_syscall as *const () as usize,
                ntdll::NtContinue as *const () as usize,
                ntdll::ZwContinue as *const () as usize,
            ],
        ),
        ssn::NT_YIELD_EXECUTION => ntdll::NtYieldExecution(),
        ssn::NT_CREATE_EVENT => ntdll::NtCreateEvent(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as u32,
            stack_arg(rsp, 0) as u8,
        ),
        ssn::NT_CREATE_SECTION => ntdll::NtCreateSection(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as *const i64,
            stack_arg(rsp, 0) as u32,
            stack_arg(rsp, 1) as u32,
            stack_arg(rsp, 2) as HANDLE,
        ),
        ssn::NT_PROTECT_VIRTUAL_MEMORY => ntdll::NtProtectVirtualMemory(
            r10 as HANDLE,
            rdx as *mut *mut c_void,
            r8 as *mut usize,
            r9 as u32,
            stack_arg(rsp, 0) as *mut u32,
        ),
        ssn::NT_QUERY_SECTION => ntdll::nt_query_section(
            r10 as HANDLE,
            rdx as u32,
            r8 as *mut u8,
            r9 as usize,
            stack_arg(rsp, 0) as *mut usize,
        ),
        ssn::NT_CREATE_FILE => ntdll::NtCreateFile(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as *mut u8,
            stack_arg(rsp, 0) as *const i64,
            stack_arg(rsp, 1) as u32,
            stack_arg(rsp, 2) as u32,
            stack_arg(rsp, 3) as u32,
            stack_arg(rsp, 4) as u32,
            stack_arg(rsp, 5) as *mut c_void,
            stack_arg(rsp, 6) as u32,
        ),
        ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS => ntdll::NtWaitForMultipleObjects(
            r10 as u32,
            rdx as *const HANDLE,
            r8 as u32,
            r9 as u8,
            stack_arg(rsp, 0) as *const i64,
        ),
        ssn::NT_ALLOCATE_VIRTUAL_MEMORY_EX => ntdll::NtAllocateVirtualMemoryEx(
            r10 as HANDLE,
            rdx as *mut *mut c_void,
            r8 as *mut usize,
            r9 as u32,
            stack_arg(rsp, 0) as u32,
            stack_arg(rsp, 1) as *mut c_void,
            stack_arg(rsp, 2) as u32,
        ),
        ssn::NT_COMMIT_TRANSACTION => ntdll::NtCommitTransaction(r10 as HANDLE, rdx as u8),
        ssn::NT_CREATE_THREAD_EX => ntdll::NtCreateThreadEx(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as HANDLE,
            stack_arg(rsp, 0) as *const c_void,
            stack_arg(rsp, 1) as *mut c_void,
            stack_arg(rsp, 2) as u32,
            stack_arg(rsp, 3) as usize,
            stack_arg(rsp, 4) as usize,
            stack_arg(rsp, 5) as usize,
            stack_arg(rsp, 6) as *mut c_void,
        ),
        ssn::NT_CREATE_TIMER => ntdll::nt_create_timer(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as u32,
        ),
        ssn::NT_CREATE_TRANSACTION => ntdll::NtCreateTransaction(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as *const u8,
            stack_arg(rsp, 0) as HANDLE,
            stack_arg(rsp, 1) as u32,
            stack_arg(rsp, 2) as u32,
            stack_arg(rsp, 3) as u32,
            stack_arg(rsp, 4) as *const i64,
            stack_arg(rsp, 5) as *const UNICODE_STRING,
        ),
        ssn::NT_FLUSH_INSTRUCTION_CACHE => ntdll::NtFlushInstructionCache(
            r10 as HANDLE,
            rdx as *const c_void,
            r8 as usize,
        ),
        ssn::NT_GET_CONTEXT_THREAD => {
            ntdll::NtGetContextThread(r10 as HANDLE, rdx as *mut crate::unwind::Context)
        }
        ssn::NT_GET_NEXT_THREAD => ntdll::NtGetNextThread(
            r10 as HANDLE,
            rdx as HANDLE,
            r8 as u32,
            r9 as u32,
            stack_arg(rsp, 0) as u32,
            stack_arg(rsp, 1) as *mut HANDLE,
        ),
        ssn::NT_OPEN_THREAD => ntdll::NtOpenThread(
            r10 as *mut HANDLE,
            rdx as u32,
            r8 as *const c_void,
            r9 as *const c_void,
        ),
        ssn::NT_QUERY_FULL_ATTRIBUTES_FILE => {
            ntdll::NtQueryFullAttributesFile(r10 as *const c_void, rdx as *mut u8)
        }
        ssn::NT_QUERY_TIMER_RESOLUTION => {
            ntdll::NtQueryTimerResolution(r10 as *mut u32, rdx as *mut u32, r8 as *mut u32)
        }
        ssn::NT_RAISE_EXCEPTION => ntdll::nt_raise_exception_with_callers(
            r10 as *mut crate::unwind::ExceptionRecord,
            rdx as *mut crate::unwind::Context,
            r8 as u8,
            &[
                dispatch_nt_syscall as *const () as usize,
                ntdll::NtRaiseException as *const () as usize,
                ntdll::ZwRaiseException as *const () as usize,
            ],
        ),
        ssn::NT_SET_CONTEXT_THREAD => {
            ntdll::NtSetContextThread(r10 as HANDLE, rdx as *const crate::unwind::Context)
        }
        ssn::NT_SET_TIMER_RESOLUTION => {
            ntdll::NtSetTimerResolution(r10 as u32, rdx as u8, r8 as *mut u32)
        }
        _ => {
            warn_unhandled_ssn_once(ssn, sym_name, r10, rdx, r8, r9);
            ntdll::STATUS_NOT_IMPLEMENTED
        }
    }
}

static UNHANDLED_SSNS_SEEN: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

fn warn_unhandled_ssn_once(ssn: u32, sym_name: &str, r10: u64, rdx: u64, r8: u64, r9: u64) {
    let first = {
        let mut g = UNHANDLED_SSNS_SEEN.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(HashSet::new).insert(ssn)
    };
    if first {
        log::warn!(
            "ntsyscall: unhandled direct syscall {sym_name} (SSN=0x{ssn:04x}, r10=0x{r10:x}, rdx=0x{rdx:x}, r8=0x{r8:x}, r9=0x{r9:x}) -> STATUS_NOT_IMPLEMENTED"
        );
    } else {
        log::debug!(
            "ntsyscall: unhandled direct syscall {sym_name} (SSN=0x{ssn:04x}, r10=0x{r10:x}, rdx=0x{rdx:x}) -> STATUS_NOT_IMPLEMENTED"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::*;
    use crate::strings::to_wide_z;
    use crate::types::{FALSE, TRUE, WAIT_OBJECT_0};
    use std::collections::HashSet;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct TestObjAttr {
        length: u32,
        _pad0: u32,
        root_dir: HANDLE,
        object_name: *const UNICODE_STRING,
        attributes: u32,
        _pad1: u32,
        sec_desc: *mut c_void,
        sec_qos: *mut c_void,
    }

    fn make_unicode(wide_z: &[u16]) -> UNICODE_STRING {
        let chars = wide_z.len().saturating_sub(1);
        UNICODE_STRING {
            len: (chars * 2) as u16,
            max: (wide_z.len() * 2) as u16,
            buf: wide_z.as_ptr() as *mut u16,
        }
    }

    fn make_oa(root_dir: HANDLE, us: *const UNICODE_STRING, attributes: u32) -> TestObjAttr {
        TestObjAttr {
            length: std::mem::size_of::<TestObjAttr>() as u32,
            _pad0: 0,
            root_dir,
            object_name: us,
            attributes,
            _pad1: 0,
            sec_desc: std::ptr::null_mut(),
            sec_qos: std::ptr::null_mut(),
        }
    }

    /// Build a synthetic Win64 guest stack frame where `extra[0]` sits at `[rsp + 0x28]`,
    /// `extra[1]` at `[rsp + 0x30]`, etc. When `misalign` is true, shifts the frame by
    /// +1 byte to verify unaligned guest stack reads.
    fn with_guest_stack<R>(extra: &[u64], misalign: bool, f: impl FnOnce(u64) -> R) -> R {
        let shift = usize::from(misalign);
        let mut buf = vec![0xAAu8; 0x28 + extra.len() * 8 + shift + 8];
        let base = unsafe { buf.as_mut_ptr().add(shift) };
        for (i, &val) in extra.iter().enumerate() {
            unsafe {
                std::ptr::write_unaligned(base.add(0x28 + i * 8) as *mut u64, val);
            }
        }
        f(base as u64)
    }

    #[test]
    fn syscall_table_unique_ssns_names_zw_parity_and_ntdll_coverage() {
        let mut seen_ssns = HashSet::new();
        let mut seen_names = HashSet::new();
        let mut prev_ssn: Option<u32> = None;

        for desc in SYSCALL_TABLE {
            assert!(
                seen_ssns.insert(desc.ssn),
                "duplicate SSN 0x{:04x} in SYSCALL_TABLE ({})",
                desc.ssn,
                desc.name
            );
            assert!(
                seen_names.insert(desc.name),
                "duplicate syscall name {} in SYSCALL_TABLE",
                desc.name
            );
            if let Some(prev) = prev_ssn {
                assert!(
                    desc.ssn > prev,
                    "SYSCALL_TABLE must be sorted by SSN: {} (0x{:04x}) <= 0x{:04x}",
                    desc.name,
                    desc.ssn,
                    prev
                );
            }
            prev_ssn = Some(desc.ssn);

            assert!(
                desc.name.starts_with("Nt"),
                "SYSCALL_TABLE name must start with Nt: {}",
                desc.name
            );
            assert_eq!(lookup_by_ssn(desc.ssn).map(|d| d.name), Some(desc.name));
            assert_eq!(lookup_ssn_by_name(desc.name), Some(desc.ssn));
            let zw_name = format!("Zw{}", &desc.name[2..]);
            assert_eq!(
                lookup_ssn_by_name(&zw_name),
                Some(desc.ssn),
                "Zw* parity broken for {}",
                desc.name
            );

            let stub = encode_ntdll_syscall_stub(desc.ssn);
            assert_eq!(&stub[0..4], &[0x4C, 0x8B, 0xD1, 0xB8]);
            assert_eq!(u32::from_le_bytes(stub[4..8].try_into().unwrap()), desc.ssn);
            assert_eq!(&stub[8..11], &[0x0F, 0x05, 0xC3]);
        }

        // Wine 12.0-rc2 dlls/ntdll/ntdll.spec declares NtGetTickCount without
        // -syscall. time.c reads user_shared_data directly and tests/virtual.c
        // excludes both of these user-mode helpers from syscall enumeration.
        // Ntdll* window procedures also match the spelling prefix. They
        // are ordinary user-mode callbacks and have no service numbers.
        const USER_MODE_NT_EXPORTS: &[&str] = &[
            "NtCurrentTeb", "NtGetTickCount", "NtdllDefWindowProc_A", "NtdllDefWindowProc_W",
            "NtdllDialogWndProc_A", "NtdllDialogWndProc_W",
        ];
        for non_syscall in ["", "Nt", "Zw", "ZwGetTickCount", "RtlGetVersion", "CreateFileW"]
            .into_iter()
            .chain(USER_MODE_NT_EXPORTS.iter().copied())
        {
            assert_eq!(lookup_ssn_by_name(non_syscall), None);
        }

        // A Wine 12 named import and a Windows 19045 numbered service are
        // separate interfaces. These handlers are available by name only.
        // Check the native signature, direct registration and public lookup
        // for every one. Adding numbered dispatch requires moving the entry
        // into the table above, never silently assigning a guessed index.
        let mut named_imports = HashSet::new();
        type P = *mut c_void;
        type R = *const c_void;
        macro_rules! named {
            ($entry:ident, ($($arg:ty),*) -> $ret:ty) => {{
                let _: unsafe extern "win64" fn($($arg),*) -> $ret = ntdll::$entry;
                let name = stringify!($entry);
                assert!(named_imports.insert(name), "duplicate named NT import {name}");
                let mut entries = ntdll::EXPORTS.iter().filter(|e| e.name == name);
                let export = entries.next().unwrap_or_else(|| panic!("missing NT export {name}"));
                assert!(entries.next().is_none(), "duplicate NT export {name}");
                assert_eq!(crate::lookup("ntdll.dll", name), Some(export.ptr.0), "{name}");
                assert_eq!(lookup_ssn_by_name(name), None, "{name}");
                assert_eq!(lookup_ssn_by_name(&format!("Zw{}", &name[2..])), None, "{name}");
            }};
        }
        named!(NtAddAtom, (*const u16, u32, *mut u16) -> NTSTATUS);
        named!(NtApphelpCacheControl, (u32, P) -> NTSTATUS);
        named!(NtDeleteAtom, (u32) -> NTSTATUS);
        named!(NtFindAtom, (*const u16, u32, *mut u16) -> NTSTATUS);
        named!(NtQueryInformationAtom, (u32, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtAreMappedFilesTheSame, (R, R) -> NTSTATUS);
        named!(NtCompareObjects, (HANDLE, HANDLE) -> NTSTATUS);
        named!(NtCreateSectionEx, (*mut HANDLE, u32, R, *const i64, u32, u32, HANDLE, R, u32) -> NTSTATUS);
        named!(NtEnumerateValueKey, (HANDLE, u32, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtQueryValueKey, (HANDLE, *const ntdll::UNICODE_STRING, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtQueryMultipleValueKey, (HANDLE, *mut u8, u32, *mut u8, *mut u32, *mut u32) -> NTSTATUS);
        named!(NtEnumerateKey, (HANDLE, u32, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtQueryKey, (HANDLE, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtOpenKeyEx, (*mut HANDLE, u32, R, u32) -> NTSTATUS);
        named!(NtIsProcessInJob, (HANDLE, HANDLE) -> NTSTATUS);
        named!(NtQueryInformationJobObject, (HANDLE, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtLockVirtualMemory, (HANDLE, *mut P, *mut usize, u32) -> NTSTATUS);
        named!(NtUnlockVirtualMemory, (HANDLE, *mut P, *mut usize, u32) -> NTSTATUS);
        named!(NtMapViewOfSectionEx, (HANDLE, HANDLE, *mut P, *const i64, *mut usize, u32, u32, R, u32) -> NTSTATUS);
        named!(NtUnmapViewOfSectionEx, (HANDLE, R, u32) -> NTSTATUS);
        named!(NtCancelIoFile, (HANDLE, *mut u8) -> NTSTATUS);
        named!(NtCancelIoFileEx, (HANDLE, R, *mut u8) -> NTSTATUS);
        named!(NtCancelSynchronousIoFile, (HANDLE, R, *mut u8) -> NTSTATUS);
        named!(NtCreateMailslotFile, (*mut HANDLE, u32, R, *mut u8, u32, u32, u32, *const i64) -> NTSTATUS);
        named!(NtCreateNamedPipeFile, (*mut HANDLE, u32, R, *mut u8, u32, u32, u32, u32, usize, usize, usize, usize, usize, *const i64) -> NTSTATUS);
        named!(NtCreateThread, (*mut HANDLE, u32, R, HANDLE, P, R, R, u8) -> NTSTATUS);
        named!(NtCreateUserProcess, (*mut HANDLE, *mut HANDLE, u32, u32, R, R, u32, u32, *mut u8, *mut u8, *const u8) -> NTSTATUS);
        named!(NtDeleteFile, (R) -> NTSTATUS);
        named!(NtFsControlFile, (HANDLE, HANDLE, R, P, *mut u8, u32, R, u32, P, usize) -> NTSTATUS);
        named!(NtGetNextProcess, (HANDLE, u32, u32, u32, *mut HANDLE) -> NTSTATUS);
        named!(NtLockFile, (HANDLE, HANDLE, R, P, *mut u8, *const i64, *const i64, *const u32, usize, usize) -> NTSTATUS);
        named!(NtNotifyChangeDirectoryFile, (HANDLE, HANDLE, R, P, *mut u8, P, u32, u32, u8) -> NTSTATUS);
        named!(NtQueryEaFile, (HANDLE, *mut u8, *mut u8, u32, u8, *const u8, u32, *const u32, usize) -> NTSTATUS);
        named!(NtResumeProcess, (HANDLE) -> NTSTATUS);
        named!(NtSetEaFile, (HANDLE, *mut u8, *const u8, u32) -> NTSTATUS);
        named!(NtSetVolumeInformationFile, (HANDLE, *mut u8, *const u8, u32, u32) -> NTSTATUS);
        named!(NtSuspendProcess, (HANDLE) -> NTSTATUS);
        named!(NtUnlockFile, (HANDLE, *mut u8, *const i64, *const i64, *const u32) -> NTSTATUS);
        named!(NtCancelTimer, (HANDLE, *mut u8) -> NTSTATUS);
        named!(NtOpenTimer, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtSetTimer, (HANDLE, *const i64, R, P, u8, i32, *mut u8) -> NTSTATUS);
        named!(NtQueryTimer, (HANDLE, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtCreateMutant, (*mut HANDLE, u32, R, u8) -> NTSTATUS);
        named!(NtCreateSemaphore, (*mut HANDLE, u32, R, i32, i32) -> NTSTATUS);
        named!(NtCreateKeyedEvent, (*mut HANDLE, u32, R, u32) -> NTSTATUS);
        named!(NtOpenKeyedEvent, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtWaitForKeyedEvent, (HANDLE, R, u8, *const i64) -> NTSTATUS);
        named!(NtReleaseKeyedEvent, (HANDLE, R, u8, *const i64) -> NTSTATUS);
        named!(NtOpenEvent, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtOpenMutant, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtOpenSemaphore, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtPrivilegeCheck, (HANDLE, *mut u8, *mut u8) -> NTSTATUS);
        named!(NtPulseEvent, (HANDLE, *mut i32) -> NTSTATUS);
        named!(NtQueryEvent, (HANDLE, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtQueryIoCompletion, (HANDLE, u32, *mut u32, u32, *mut u32) -> NTSTATUS);
        named!(NtQueryMutant, (HANDLE, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtQuerySemaphore, (HANDLE, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtReleaseMutant, (HANDLE, *mut i32) -> NTSTATUS);
        named!(NtResetEvent, (HANDLE, *mut i32) -> NTSTATUS);
        named!(NtFlushBuffersFile, (HANDLE, *mut u8) -> NTSTATUS);
        named!(NtFlushBuffersFileEx, (HANDLE, u32, R, u32, *mut u8) -> NTSTATUS);
        named!(NtFlushProcessWriteBuffers, () -> NTSTATUS);
        named!(NtFlushVirtualMemory, (HANDLE, *mut R, *mut usize, *mut u8) -> NTSTATUS);
        named!(NtGetCurrentProcessorNumber, () -> u32);
        named!(NtQueryVolumeInformationFile, (HANDLE, *mut u8, *mut u8, u32, u32) -> NTSTATUS);
        named!(NtGetWriteWatch, (HANDLE, u32, P, usize, *mut P, *mut usize, *mut u32) -> NTSTATUS);
        named!(NtQueryDefaultLocale, (u8, *mut u32) -> NTSTATUS);
        named!(NtQueryDefaultUILanguage, (*mut u16) -> NTSTATUS);
        named!(NtQueryInstallUILanguage, (*mut u16) -> NTSTATUS);
        named!(NtQuerySystemInformationEx, (u32, *const u8, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtReadFileScatter, (HANDLE, HANDLE, R, P, *mut u8, *const u64, u32, *const i64, *const u32) -> NTSTATUS);
        named!(NtResetWriteWatch, (HANDLE, P, usize) -> NTSTATUS);
        named!(NtSetEventBoostPriority, (HANDLE) -> NTSTATUS);
        named!(NtSetInformationObject, (HANDLE, u32, *const u8, u32) -> NTSTATUS);
        named!(NtSetInformationVirtualMemory, (HANDLE, u32, usize, R, R, u32) -> NTSTATUS);
        named!(NtWriteFileGather, (HANDLE, HANDLE, R, P, *mut u8, *const u64, u32, *const i64, *const u32) -> NTSTATUS);

        // Additional Wine imports use the Win64 named ABI only. Keep
        // exact prototypes here and reject unassigned Nt and Zw numbers.
        named!(NtContinueEx, (*const crate::unwind::Context, *const u8) -> NTSTATUS);
        named!(NtConvertBetweenAuxiliaryCounterAndPerformanceCounter, (u32, *const u64, *mut u64, *mut u64) -> NTSTATUS);
        named!(NtResumeThread, (HANDLE, *mut u32) -> NTSTATUS);
        named!(NtSuspendThread, (HANDLE, *mut u32) -> NTSTATUS);
        named!(NtTestAlert, () -> NTSTATUS);
        named!(NtAllocateLocallyUniqueId, (*mut u64) -> NTSTATUS);
        named!(NtAllocateUuids, (*mut u64, *mut u32, *mut u32, *mut u8) -> NTSTATUS);
        named!(NtQuerySystemTime, (*mut i64) -> NTSTATUS);
        named!(NtCreateDebugObject, (*mut HANDLE, u32, R, u32) -> NTSTATUS);
        named!(NtDebugActiveProcess, (HANDLE, HANDLE) -> NTSTATUS);
        named!(NtDebugContinue, (HANDLE, R, NTSTATUS) -> NTSTATUS);
        named!(NtRemoveProcessDebug, (HANDLE, HANDLE) -> NTSTATUS);
        named!(NtSetDebugFilterState, (u32, u32, u8) -> NTSTATUS);
        named!(NtSetInformationDebugObject, (HANDLE, u32, R, u32, *mut u32) -> NTSTATUS);
        named!(NtSystemDebugControl, (u32, R, u32, P, u32, *mut u32) -> NTSTATUS);
        named!(NtWaitForDebugEvent, (HANDLE, u8, *const i64, P) -> NTSTATUS);
        named!(NtCreateDirectoryObject, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtCreateSymbolicLinkObject, (*mut HANDLE, u32, R, *const ntdll::UNICODE_STRING) -> NTSTATUS);
        named!(NtMakePermanentObject, (HANDLE) -> NTSTATUS);
        named!(NtMakeTemporaryObject, (HANDLE) -> NTSTATUS);
        named!(NtOpenDirectoryObject, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtOpenPrivateNamespace, (*mut HANDLE, u32, R, R) -> NTSTATUS);
        named!(NtOpenSymbolicLinkObject, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtQueryDirectoryObject, (HANDLE, P, u32, u8, u8, *mut u32, *mut u32) -> NTSTATUS);
        named!(NtQuerySymbolicLinkObject, (HANDLE, *mut ntdll::UNICODE_STRING, *mut u32) -> NTSTATUS);
        named!(NtAllocateReserveObject, (*mut HANDLE, R, u32) -> NTSTATUS);
        named!(NtCreateIoCompletion, (*mut HANDLE, u32, R, u32) -> NTSTATUS);
        named!(NtOpenIoCompletion, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtRemoveIoCompletionEx, (HANDLE, P, u32, *mut u32, *const i64, u8) -> NTSTATUS);
        named!(NtSetIoCompletion, (HANDLE, usize, usize, NTSTATUS, usize) -> NTSTATUS);
        named!(NtSetIoCompletionEx, (HANDLE, HANDLE, usize, usize, NTSTATUS, usize) -> NTSTATUS);
        named!(NtAssignProcessToJobObject, (HANDLE, HANDLE) -> NTSTATUS);
        named!(NtCreateProcessEx, (*mut HANDLE, u32, R, HANDLE, u32, HANDLE, HANDLE, HANDLE, u32) -> NTSTATUS);
        named!(NtQueryWnfStateData, (*const u64, *const u8, *const u8, *mut u32, *mut u8, *mut u32) -> NTSTATUS);
        named!(NtCreateJobObject, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtOpenJobObject, (*mut HANDLE, u32, R) -> NTSTATUS);
        named!(NtSetInformationJobObject, (HANDLE, u32, R, u32) -> NTSTATUS);
        named!(NtTerminateJobObject, (HANDLE, NTSTATUS) -> NTSTATUS);
        named!(NtAlertMultipleThreadByThreadId, (*const HANDLE, u32, R, R) -> NTSTATUS);
        named!(NtAlertResumeThread, (HANDLE, *mut u32) -> NTSTATUS);
        named!(NtAlertThread, (HANDLE) -> NTSTATUS);
        named!(NtAlertThreadByThreadId, (HANDLE) -> NTSTATUS);
        named!(NtQueueApcThread, (HANDLE, R, usize, usize, usize) -> NTSTATUS);
        named!(NtQueueApcThreadEx, (HANDLE, HANDLE, R, usize, usize, usize) -> NTSTATUS);
        named!(NtQueueApcThreadEx2, (HANDLE, HANDLE, u32, R, usize, usize, usize) -> NTSTATUS);
        named!(NtSignalAndWaitForSingleObject, (HANDLE, HANDLE, u8, *const i64) -> NTSTATUS);
        named!(NtWaitForAlertByThreadId, (R, *const i64) -> NTSTATUS);
        named!(NtAdjustGroupsToken, (HANDLE, u8, *const u8, u32, *mut u8, *mut u32) -> NTSTATUS);
        named!(NtAdjustPrivilegesToken, (HANDLE, u8, *const u8, u32, *mut u8, *mut u32) -> NTSTATUS);
        named!(NtFilterToken, (HANDLE, u32, *const u8, *const u8, *const u8, *mut HANDLE) -> NTSTATUS);
        named!(NtImpersonateAnonymousToken, (HANDLE) -> NTSTATUS);
        named!(NtOpenProcessToken, (HANDLE, u32, *mut HANDLE) -> NTSTATUS);
        named!(NtOpenProcessTokenEx, (HANDLE, u32, u32, *mut HANDLE) -> NTSTATUS);
        named!(NtOpenThreadToken, (HANDLE, u32, u8, *mut HANDLE) -> NTSTATUS);
        named!(NtOpenThreadTokenEx, (HANDLE, u32, u8, u32, *mut HANDLE) -> NTSTATUS);
        named!(NtQueryInformationToken, (HANDLE, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtSetInformationToken, (HANDLE, u32, *const u8, u32) -> NTSTATUS);
        named!(NtTerminateThread, (HANDLE, NTSTATUS) -> NTSTATUS);
        named!(NtDeleteKey, (HANDLE) -> NTSTATUS);
        named!(NtDeleteValueKey, (HANDLE, *const ntdll::UNICODE_STRING) -> NTSTATUS);
        named!(NtFlushKey, (HANDLE) -> NTSTATUS);
        named!(NtQueryLicenseValue, (*const ntdll::UNICODE_STRING, *mut u32, P, u32, *mut u32) -> NTSTATUS);
        named!(NtRenameKey, (HANDLE, *mut ntdll::UNICODE_STRING) -> NTSTATUS);
        named!(NtSetValueKey, (HANDLE, *const ntdll::UNICODE_STRING, u32, u32, R, u32) -> NTSTATUS);
        named!(NtCompareTokens, (HANDLE, HANDLE, *mut u8) -> NTSTATUS);
        named!(NtDuplicateToken, (HANDLE, u32, *const u8, u8, u32, *mut HANDLE) -> NTSTATUS);
        named!(NtQuerySecurityObject, (HANDLE, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
        named!(NtSetSecurityObject, (HANDLE, u32, *const u8) -> NTSTATUS);
        named!(NtAccessCheckAndAuditAlarm, (*const ntdll::UNICODE_STRING, HANDLE, *const ntdll::UNICODE_STRING, *const ntdll::UNICODE_STRING, *const u8, u32, *const u8, u8, *mut u32, *mut NTSTATUS, *mut u8) -> NTSTATUS);
        named!(NtAccessCheckByTypeAndAuditAlarm, (*const ntdll::UNICODE_STRING, HANDLE, *const ntdll::UNICODE_STRING, *const ntdll::UNICODE_STRING, *const u8, *const u8, u32, u32, u32, *const u8, u32, *const u8, u8, *mut u32, *mut NTSTATUS, *mut u8) -> NTSTATUS);
        named!(NtCloseObjectAuditAlarm, (*const ntdll::UNICODE_STRING, HANDLE, u8) -> NTSTATUS);
        named!(NtCreateLowBoxToken, (*mut HANDLE, HANDLE, u32, *const u8, *const u8, u32, *const u8, u32, *const HANDLE) -> NTSTATUS);
        named!(NtCreateToken, (*mut HANDLE, u32, *const u8, u32, *const u64, *const i64, *const u8, *const u8, *const u8, *const u8, *const u8, *const u8, *const u8) -> NTSTATUS);
        named!(NtAcceptConnectPort, (*mut HANDLE, usize, *const u8, u8, P, P) -> NTSTATUS);
        named!(NtAlpcAcceptConnectPort, (*mut HANDLE, HANDLE, u32, R, *const u8, usize, *const u8, *const u8, u8) -> NTSTATUS);
        named!(NtAlpcConnectPort, (*mut HANDLE, *const u8, R, *const u8, u32, R, *mut u8, *mut usize, *const u8, *mut u8, *const i64) -> NTSTATUS);
        named!(NtAlpcCreatePort, (*mut HANDLE, R, *const u8) -> NTSTATUS);
        named!(NtAlpcDisconnectPort, (HANDLE, u32) -> NTSTATUS);
        named!(NtAlpcImpersonateClientOfPort, (HANDLE, *const u8, usize) -> NTSTATUS);
        named!(NtAlpcSendWaitReceivePort, (HANDLE, u32, *const u8, *const u8, *mut u8, *mut usize, *mut u8, *const i64) -> NTSTATUS);
        named!(NtCompleteConnectPort, (HANDLE) -> NTSTATUS);
        named!(NtConnectPort, (*mut HANDLE, *const u8, *const u8, P, P, *mut u32, *mut u8, *mut u32) -> NTSTATUS);
        named!(NtCreatePort, (*mut HANDLE, R, u32, u32, u32) -> NTSTATUS);
        named!(NtImpersonateClientOfPort, (HANDLE, *const u8) -> NTSTATUS);
        named!(NtListenPort, (HANDLE, *mut u8) -> NTSTATUS);
        named!(NtReadRequestData, (HANDLE, *const u8, u32, *mut u8, usize, *mut usize) -> NTSTATUS);
        named!(NtRegisterThreadTerminatePort, (HANDLE) -> NTSTATUS);
        named!(NtReplyPort, (HANDLE, *const u8) -> NTSTATUS);
        named!(NtReplyWaitReceivePortEx, (HANDLE, *mut usize, *const u8, *mut u8, *const i64) -> NTSTATUS);
        named!(NtRequestWaitReplyPort, (HANDLE, *const u8, *mut u8) -> NTSTATUS);
        named!(NtSecureConnectPort, (*mut HANDLE, *const u8, *const u8, P, R, P, *mut u32, *mut u8, *mut u32) -> NTSTATUS);
        named!(NtWriteRequestData, (HANDLE, *const u8, u32, *const u8, usize, *mut usize) -> NTSTATUS);
        named!(NtCreateKey, (*mut HANDLE, u32, R, u32, *const ntdll::UNICODE_STRING, u32, *mut u32) -> NTSTATUS);
        named!(NtSetInformationKey, (HANDLE, i32, P, u32) -> NTSTATUS);
        named!(NtCreateKeyTransacted, (*mut HANDLE, u32, R, u32, *const ntdll::UNICODE_STRING, u32, HANDLE, *mut u32) -> NTSTATUS);
        named!(NtNotifyChangeKey, (HANDLE, HANDLE, R, P, P, u32, u8, P, usize, u8) -> NTSTATUS);
        named!(NtNotifyChangeMultipleKeys, (HANDLE, u32, P, HANDLE, R, P, P, u32, u8, P, usize, u8) -> NTSTATUS);
        named!(NtOpenKeyTransacted, (*mut HANDLE, u32, R, HANDLE) -> NTSTATUS);
        named!(NtOpenKeyTransactedEx, (*mut HANDLE, u32, R, u32, HANDLE) -> NTSTATUS);
        named!(NtRollbackTransaction, (HANDLE, u8) -> NTSTATUS);
        named!(NtLoadKey, (R, P) -> NTSTATUS);
        named!(NtLoadKey2, (R, P, u32) -> NTSTATUS);
        named!(NtLoadKeyEx, (R, P, u32, HANDLE, HANDLE, u32, *mut HANDLE, P) -> NTSTATUS);
        named!(NtReplaceKey, (P, HANDLE, P) -> NTSTATUS);
        named!(NtRestoreKey, (HANDLE, HANDLE, u32) -> NTSTATUS);
        named!(NtSaveKey, (HANDLE, HANDLE) -> NTSTATUS);
        named!(NtUnloadKey, (P) -> NTSTATUS);
        named!(NtGetNlsSectionPtr, (u32, u32, P, *mut P, *mut usize) -> NTSTATUS);
        named!(NtInitializeNlsFiles, (*mut P, *mut u32, *mut i64) -> NTSTATUS);
        named!(NtSetDefaultLocale, (u8, u32) -> NTSTATUS);
        named!(NtSetDefaultUILanguage, (u16) -> NTSTATUS);
        named!(NtCreatePagingFile, (*const ntdll::UNICODE_STRING, *const i64, *const i64, *mut i64) -> NTSTATUS);
        named!(NtDisplayString, (*const ntdll::UNICODE_STRING) -> NTSTATUS);
        named!(NtInitiatePowerAction, (u32, u32, u32, u8) -> NTSTATUS);
        named!(NtLoadDriver, (*const ntdll::UNICODE_STRING) -> NTSTATUS);
        named!(NtPowerInformation, (u32, R, u32, P, u32) -> NTSTATUS);
        named!(NtQuerySystemEnvironmentValue, (*const ntdll::UNICODE_STRING, *mut u16, u32, *mut u32) -> NTSTATUS);
        named!(NtQuerySystemEnvironmentValueEx, (*const ntdll::UNICODE_STRING, *const u8, P, *mut u32, *mut u32) -> NTSTATUS);
        named!(NtRaiseHardError, (NTSTATUS, u32, u32, *const usize, u32, *mut u32) -> NTSTATUS);
        named!(NtSetIntervalProfile, (u32, u32) -> NTSTATUS);
        named!(NtSetLdtEntries, (u32, u32, u32, u32, u32, u32) -> NTSTATUS);
        named!(NtSetSystemInformation, (u32, R, u32) -> NTSTATUS);
        named!(NtSetSystemTime, (*const i64, *mut i64) -> NTSTATUS);
        named!(NtSetThreadExecutionState, (u32, *mut u32) -> NTSTATUS);
        named!(NtShutdownSystem, (u32) -> NTSTATUS);
        named!(NtTraceControl, (u32, R, u32, P, u32, *mut u32) -> NTSTATUS);
        named!(NtTraceEvent, (HANDLE, u32, u32, *const u8) -> NTSTATUS);
        named!(NtUnloadDriver, (*const ntdll::UNICODE_STRING) -> NTSTATUS);
        named!(NtWorkerFactoryWorkerReady, (HANDLE) -> NTSTATUS);

        // No unclassified Nt*/Zw* export can slip through this inventory.
        for exp in crate::ntdll::EXPORTS {
            if (exp.name.starts_with("Nt") || exp.name.starts_with("Zw"))
                && !USER_MODE_NT_EXPORTS.contains(&exp.name)
                && !named_imports.contains(exp.name)
            {
                assert!(
                    lookup_ssn_by_name(exp.name).is_some(),
                    "ntdll export {} missing from SYSCALL_TABLE",
                    exp.name
                );
            }
        }

        // All 62 distinct Win10 22H2 constants in `mod ssn` (60 wired + 2 reserved unimplemented)
        // must have strictly distinct SSN values.
        let unimplemented_ssns = [
            ssn::NT_WORKER_FACTORY_WORKER_READY,
            ssn::NT_IMPERSONATE_ANONYMOUS_TOKEN,
        ];
        for s in unimplemented_ssns {
            assert!(
                seen_ssns.insert(s),
                "unimplemented ssn 0x{s:04x} collides with SYSCALL_TABLE or another constant"
            );
            assert!(lookup_by_ssn(s).is_none());
        }
    }

    // Explicitly numbered in Wine 12.0-rc2 dlls/ntdll/ntdll.spec.
    #[test]
    fn callback_requires_a_frame_and_access_check_requires_privilege_output() {
        unsafe {
            assert_eq!(
                dispatch_nt_syscall(ssn::NT_CALLBACK_RETURN, 0, 1, 1, 0, 0),
                0xc000_0258u32 as NTSTATUS
            );
            assert_eq!(
                dispatch_nt_syscall(ssn::NT_REPLY_WAIT_RECEIVE_PORT, 0, 0, 0, 0, 0),
                0xc000_0008u32 as NTSTATUS
            );
            with_guest_stack(&[0, 0, 0, 0], true, |rsp| {
                assert_eq!(
                    dispatch_nt_syscall(ssn::NT_ACCESS_CHECK, 0, 0, 0, 0, rsp),
                    0xc000_0005u32 as NTSTATUS
                );
            });
        }
    }

    #[test]
    fn every_syscall_table_entry_dispatches_without_unhandled_fallback() {
        unsafe {
            for desc in SYSCALL_TABLE {
                // Avoid exiting the test runner when probing NtTerminateProcess.
                let safe_r10 = if desc.ssn == ssn::NT_TERMINATE_PROCESS { 0x1234 } else { 0 };
                let _ = dispatch_nt_syscall(desc.ssn, safe_r10, 0, 0, 0, 0);
            }

            let seen = UNHANDLED_SSNS_SEEN
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_default();
            for desc in SYSCALL_TABLE {
                assert!(
                    !seen.contains(&desc.ssn),
                    "SYSCALL_TABLE entry {} (0x{:04x}) fell through to unknown-SSN fallback",
                    desc.name,
                    desc.ssn
                );
            }

            // Reserved unimplemented SSNs must honestly return STATUS_NOT_IMPLEMENTED and
            // record in UNHANDLED_SSNS_SEEN.
            for unimpl_ssn in [
                ssn::NT_WORKER_FACTORY_WORKER_READY,
                ssn::NT_IMPERSONATE_ANONYMOUS_TOKEN,
            ] {
                assert_eq!(
                    dispatch_nt_syscall(unimpl_ssn, 0, 0, 0, 0, 0),
                    STATUS_NOT_IMPLEMENTED
                );
            }
            let seen_after = UNHANDLED_SSNS_SEEN
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_default();
            assert!(seen_after.contains(&ssn::NT_WORKER_FACTORY_WORKER_READY));
            assert!(seen_after.contains(&ssn::NT_IMPERSONATE_ANONYMOUS_TOKEN));
        }
    }

    #[test]
    fn dispatch_query_and_set_information_file_and_full_attributes() {
        crate::path::add_mount("U:\\", std::path::Path::new("/"));
        let dir = std::env::temp_dir().join(format!("win32_rt_ntsyscall_file_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_host = dir.join("sample.dat");
        let file_nt = format!("\\??\\U:{}", file_host.to_string_lossy().replace('/', "\\"));
        let file_w = to_wide_z(&file_nt);
        let file_us = make_unicode(&file_w);
        let oa = make_oa(std::ptr::null_mut(), &file_us, 0);

        unsafe {
            let mut hfile: HANDLE = std::ptr::null_mut();
            let mut iosb = [0u8; 16];
            // Create file via direct 11-arg NtCreateFile syscall on an intentionally unaligned stack.
            let create_st = with_guest_stack(
                &[
                    0,    // AllocationSize
                    0x80, // FileAttributes = NORMAL
                    7,    // ShareAccess = R|W|D
                    5,    // FILE_OVERWRITE_IF
                    0x40, // FILE_NON_DIRECTORY_FILE
                    0,    // EaBuffer
                    0,    // EaLength
                ],
                true,
                |rsp| {
                    dispatch_nt_syscall(
                        ssn::NT_CREATE_FILE,
                        &mut hfile as *mut HANDLE as u64,
                        0xC010_0000, // GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE
                        &oa as *const _ as u64,
                        iosb.as_mut_ptr() as u64,
                        rsp,
                    )
                },
            );
            assert_eq!(create_st, STATUS_SUCCESS);
            assert!(!hfile.is_null());

            let payload = b"ntsyscall-payload";
            let off0: i64 = 0;
            let wr_st = with_guest_stack(
                &[
                    iosb.as_mut_ptr() as u64,
                    payload.as_ptr() as u64,
                    payload.len() as u64,
                    &off0 as *const i64 as u64,
                    0,
                ],
                true,
                |rsp| {
                    dispatch_nt_syscall(ssn::NT_WRITE_FILE, hfile as u64, 0, 0, 0, rsp)
                },
            );
            assert_eq!(wr_st, STATUS_SUCCESS);

            // NtQueryFullAttributesFile (2 args)
            let mut net_info = [0u8; 56];
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_QUERY_FULL_ATTRIBUTES_FILE,
                    &oa as *const _ as u64,
                    net_info.as_mut_ptr() as u64,
                    0,
                    0,
                    0,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                std::ptr::read_unaligned(net_info.as_ptr().add(40) as *const u64),
                payload.len() as u64
            );

            // NtQueryInformationFile(FileStandardInformation = 5) — 5th arg on unaligned stack.
            let mut std_buf = [0u8; 24];
            let q_std = with_guest_stack(&[5], true, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    std_buf.as_mut_ptr() as u64,
                    std_buf.len() as u64,
                    rsp,
                )
            });
            assert_eq!(q_std, STATUS_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(iosb.as_ptr().add(8) as *const usize), 24);
            assert_eq!(
                std::ptr::read_unaligned(std_buf.as_ptr().add(8) as *const i64),
                payload.len() as i64
            );
            assert_eq!(std_buf[21], 0); // not a directory

            // NtQueryInformationFile(FileBasicInformation = 4)
            let mut basic_buf = [0u8; 40];
            let q_basic = with_guest_stack(&[4], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    basic_buf.as_mut_ptr() as u64,
                    basic_buf.len() as u64,
                    rsp,
                )
            });
            assert_eq!(q_basic, STATUS_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(iosb.as_ptr().add(8) as *const usize), 40);
            assert_ne!(std::ptr::read_unaligned(basic_buf.as_ptr().add(16) as *const u64), 0);

            // NtQueryInformationFile(FileNameInformation = 9) — overflow on tiny buffer, success on full.
            let mut tiny_name = [0u8; 8];
            let q_name_ovf = with_guest_stack(&[9], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    tiny_name.as_mut_ptr() as u64,
                    tiny_name.len() as u64,
                    rsp,
                )
            });
            assert_eq!(q_name_ovf, STATUS_BUFFER_OVERFLOW);
            let needed_name_bytes = std::ptr::read_unaligned(tiny_name.as_ptr() as *const u32) as usize;
            assert!(needed_name_bytes > 4);

            let mut full_name = vec![0u8; 4 + needed_name_bytes];
            let q_name_ok = with_guest_stack(&[9], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    full_name.as_mut_ptr() as u64,
                    full_name.len() as u64,
                    rsp,
                )
            });
            assert_eq!(q_name_ok, STATUS_SUCCESS);
            assert_eq!(
                std::ptr::read_unaligned(iosb.as_ptr().add(8) as *const usize),
                4 + needed_name_bytes
            );

            // NtQueryInformationFile(FileAllInformation = 18)
            let mut all_buf = vec![0u8; 100 + needed_name_bytes];
            let q_all = with_guest_stack(&[18], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    all_buf.as_mut_ptr() as u64,
                    all_buf.len() as u64,
                    rsp,
                )
            });
            assert_eq!(q_all, STATUS_SUCCESS);
            assert_eq!(
                std::ptr::read_unaligned(all_buf.as_ptr().add(48) as *const i64),
                payload.len() as i64
            );
            assert_eq!(
                std::ptr::read_unaligned(all_buf.as_ptr().add(96) as *const u32) as usize,
                needed_name_bytes
            );

            // NtSetInformationFile(FilePositionInformation = 14) -> NtQueryInformationFile(14)
            let new_pos: i64 = 6;
            let s_pos = with_guest_stack(&[14], true, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_SET_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    &new_pos as *const i64 as u64,
                    8,
                    rsp,
                )
            });
            assert_eq!(s_pos, STATUS_SUCCESS);
            let mut got_pos: i64 = -1;
            let q_pos = with_guest_stack(&[14], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    &mut got_pos as *mut i64 as u64,
                    8,
                    rsp,
                )
            });
            assert_eq!(q_pos, STATUS_SUCCESS);
            assert_eq!(got_pos, 6);

            // NtSetInformationFile(FileEndOfFileInformation = 20) truncates file to 9 bytes.
            let new_eof: i64 = 9;
            let s_eof = with_guest_stack(&[20], true, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_SET_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    &new_eof as *const i64 as u64,
                    8,
                    rsp,
                )
            });
            assert_eq!(s_eof, STATUS_SUCCESS);
            let q_std2 = with_guest_stack(&[5], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    std_buf.as_mut_ptr() as u64,
                    std_buf.len() as u64,
                    rsp,
                )
            });
            assert_eq!(q_std2, STATUS_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(std_buf.as_ptr().add(8) as *const i64), 9);

            // NtSetInformationFile(FileDispositionInformation = 13) deletes file on close.
            let del_flag: u8 = 1;
            let s_disp = with_guest_stack(&[13], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_SET_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    &del_flag as *const u8 as u64,
                    1,
                    rsp,
                )
            });
            assert_eq!(s_disp, STATUS_SUCCESS);
            let q_std3 = with_guest_stack(&[5], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    std_buf.as_mut_ptr() as u64,
                    std_buf.len() as u64,
                    rsp,
                )
            });
            assert_eq!(q_std3, STATUS_SUCCESS);
            assert_eq!(std_buf[20], 1); // DeletePending

            // Invalid class -> STATUS_INVALID_INFO_CLASS
            let bad_cls = with_guest_stack(&[999], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_INFORMATION_FILE,
                    hfile as u64,
                    iosb.as_mut_ptr() as u64,
                    std_buf.as_mut_ptr() as u64,
                    std_buf.len() as u64,
                    rsp,
                )
            });
            assert_eq!(bad_cls, STATUS_INVALID_INFO_CLASS);

            assert_eq!(dispatch_nt_syscall(ssn::NT_CLOSE, hfile as u64, 0, 0, 0, 0), STATUS_SUCCESS);
            assert!(!file_host.exists(), "delete-on-close via NtSetInformationFile must unlink file");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_query_directory_file_11_args_and_wildcards() {
        crate::path::add_mount("U:\\", std::path::Path::new("/"));
        let dir = std::env::temp_dir().join(format!("win32_rt_ntsyscall_dir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("alpha.txt"), b"aaaa").unwrap();
        std::fs::write(dir.join("beta.log"), b"bbbbbb").unwrap();
        std::fs::write(dir.join("gamma.txt"), b"gggggggg").unwrap();

        let dir_nt = format!("\\??\\U:{}", dir.to_string_lossy().replace('/', "\\"));
        let dir_w = to_wide_z(&dir_nt);
        let dir_us = make_unicode(&dir_w);
        let oa_dir = make_oa(std::ptr::null_mut(), &dir_us, 0);

        unsafe {
            let mut hdir: HANDLE = std::ptr::null_mut();
            let mut iosb = [0u8; 16];
            assert_eq!(
                NtCreateFile(
                    &mut hdir,
                    0x8010_0001, // FILE_LIST_DIRECTORY | SYNCHRONIZE
                    &oa_dir as *const _ as *const c_void,
                    iosb.as_mut_ptr(),
                    std::ptr::null(),
                    0,
                    7,
                    1,    // FILE_OPEN
                    0x01, // FILE_DIRECTORY_FILE
                    std::ptr::null_mut(),
                    0,
                ),
                STATUS_SUCCESS
            );
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());

            // 11-arg NtQueryDirectoryFile with mask "*.txt", FileBothDirectoryInformation (3).
            let mask_w = to_wide_z("*.txt");
            let mask_us = make_unicode(&mask_w);
            let mut buf = vec![0u8; 1024];
            let st1 = with_guest_stack(
                &[
                    iosb.as_mut_ptr() as u64,
                    buf.as_mut_ptr() as u64,
                    buf.len() as u64,
                    3, // FileBothDirectoryInformation (header 94B)
                    0, // ReturnSingleEntry = FALSE
                    &mask_us as *const UNICODE_STRING as u64,
                    0, // RestartScan = FALSE
                ],
                true,
                |rsp| {
                    dispatch_nt_syscall(
                        ssn::NT_QUERY_DIRECTORY_FILE,
                        hdir as u64,
                        ev as u64,
                        0,
                        0,
                        rsp,
                    )
                },
            );
            assert_eq!(st1, STATUS_SUCCESS);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let written = std::ptr::read_unaligned(iosb.as_ptr().add(8) as *const usize);
            assert!(written > 94);

            // Walk NextEntryOffset chain and verify exact matches & sizes.
            let mut names = Vec::new();
            let mut sizes = Vec::new();
            let mut off = 0usize;
            loop {
                let next = std::ptr::read_unaligned(buf.as_ptr().add(off) as *const u32) as usize;
                let eof = std::ptr::read_unaligned(buf.as_ptr().add(off + 40) as *const u64);
                let name_bytes = std::ptr::read_unaligned(buf.as_ptr().add(off + 60) as *const u32) as usize;
                let units = crate::strings::read_wide_slice(
                    buf.as_ptr().add(off + 94) as *const u16,
                    name_bytes / 2,
                );
                names.push(String::from_utf16_lossy(&units));
                sizes.push(eof);
                if next == 0 {
                    break;
                }
                off += next;
            }
            assert_eq!(names, vec!["alpha.txt", "gamma.txt"]);
            assert_eq!(sizes, vec![4, 8]);

            // Subsequent call reaches end -> STATUS_NO_MORE_FILES.
            let st2 = with_guest_stack(
                &[
                    iosb.as_mut_ptr() as u64,
                    buf.as_mut_ptr() as u64,
                    buf.len() as u64,
                    3,
                    0,
                    0,
                    0,
                ],
                false,
                |rsp| {
                    dispatch_nt_syscall(ssn::NT_QUERY_DIRECTORY_FILE, hdir as u64, 0, 0, 0, rsp)
                },
            );
            assert_eq!(st2, STATUS_NO_MORE_FILES);

            // RestartScan = 1 with ReturnSingleEntry = 1 and FileNamesInformation (12).
            let mut single_names = Vec::new();
            for step in 0..3 {
                let restart = u64::from(step == 0);
                let st = with_guest_stack(
                    &[
                        iosb.as_mut_ptr() as u64,
                        buf.as_mut_ptr() as u64,
                        buf.len() as u64,
                        12, // FileNamesInformation (header 12B)
                        1,  // ReturnSingleEntry = TRUE
                        0,
                        restart,
                    ],
                    false,
                    |rsp| {
                        dispatch_nt_syscall(ssn::NT_QUERY_DIRECTORY_FILE, hdir as u64, 0, 0, 0, rsp)
                    },
                );
                if step < 2 {
                    assert_eq!(st, STATUS_SUCCESS);
                    assert_eq!(std::ptr::read_unaligned(buf.as_ptr() as *const u32), 0);
                    let nbytes = std::ptr::read_unaligned(buf.as_ptr().add(8) as *const u32) as usize;
                    let units = crate::strings::read_wide_slice(
                        buf.as_ptr().add(12) as *const u16,
                        nbytes / 2,
                    );
                    single_names.push(String::from_utf16_lossy(&units));
                } else {
                    assert_eq!(st, STATUS_NO_MORE_FILES);
                }
            }
            assert_eq!(single_names, vec!["alpha.txt", "gamma.txt"]);

            // Fresh handle with unmatched mask returns STATUS_NO_SUCH_FILE.
            let mut hdir2: HANDLE = std::ptr::null_mut();
            assert_eq!(
                NtCreateFile(
                    &mut hdir2,
                    0x8010_0001,
                    &oa_dir as *const _ as *const c_void,
                    iosb.as_mut_ptr(),
                    std::ptr::null(),
                    0,
                    7,
                    1,
                    0x01,
                    std::ptr::null_mut(),
                    0,
                ),
                STATUS_SUCCESS
            );
            let nomatch_w = to_wide_z("*.nomatch");
            let nomatch_us = make_unicode(&nomatch_w);
            let st_none = with_guest_stack(
                &[
                    iosb.as_mut_ptr() as u64,
                    buf.as_mut_ptr() as u64,
                    buf.len() as u64,
                    12,
                    0,
                    &nomatch_us as *const UNICODE_STRING as u64,
                    0,
                ],
                false,
                |rsp| {
                    dispatch_nt_syscall(ssn::NT_QUERY_DIRECTORY_FILE, hdir2 as u64, 0, 0, 0, rsp)
                },
            );
            assert_eq!(st_none, STATUS_NO_SUCH_FILE);

            assert_eq!(NtClose(ev), STATUS_SUCCESS);
            assert_eq!(NtClose(hdir), STATUS_SUCCESS);
            assert_eq!(NtClose(hdir2), STATUS_SUCCESS);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_open_key_absolute_relative_and_missing() {
        unsafe {
            // 1. Absolute \Registry\Machine\... open -> verify CurrentBuild == "19045".
            let path_w = to_wide_z("\\Registry\\Machine\\Software\\Microsoft\\Windows NT\\CurrentVersion");
            let path_us = make_unicode(&path_w);
            let oa = make_oa(std::ptr::null_mut(), &path_us, 0);
            let mut hkey: HANDLE = std::ptr::null_mut();
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_OPEN_KEY,
                    &mut hkey as *mut HANDLE as u64,
                    0x20019, // KEY_READ
                    &oa as *const _ as u64,
                    0,
                    0,
                ),
                STATUS_SUCCESS
            );
            assert!(!hkey.is_null());

            let val_name = to_wide_z("CurrentBuild");
            let mut val_ty: u32 = 0;
            let mut val_buf = [0u16; 32];
            let mut val_len: u32 = (val_buf.len() * 2) as u32;
            assert_eq!(
                crate::advapi32::RegQueryValueExW(
                    hkey,
                    val_name.as_ptr(),
                    std::ptr::null_mut(),
                    &mut val_ty,
                    val_buf.as_mut_ptr() as *mut u8,
                    &mut val_len,
                ),
                crate::types::err::ERROR_SUCCESS
            );
            let build_str = crate::strings::from_wide_opt(val_buf.as_ptr()).unwrap_or_default();
            assert_eq!(build_str, "19045");
            assert_eq!(NtClose(hkey), STATUS_SUCCESS);

            // 2. Relative open via \Registry\Machine root handle.
            let root_w = to_wide_z("\\Registry\\Machine");
            let root_us = make_unicode(&root_w);
            let oa_root = make_oa(std::ptr::null_mut(), &root_us, 0);
            let mut hroot: HANDLE = std::ptr::null_mut();
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_OPEN_KEY,
                    &mut hroot as *mut HANDLE as u64,
                    0x20019,
                    &oa_root as *const _ as u64,
                    0,
                    0,
                ),
                STATUS_SUCCESS
            );
            let sub_w = to_wide_z("Software\\Microsoft\\Cryptography");
            let sub_us = make_unicode(&sub_w);
            let oa_sub = make_oa(hroot, &sub_us, 0x2 /* OBJ_INHERIT */);
            let mut hsub: HANDLE = std::ptr::null_mut();
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_OPEN_KEY,
                    &mut hsub as *mut HANDLE as u64,
                    0x20019,
                    &oa_sub as *const _ as u64,
                    0,
                    0,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                crate::handles::get_flags(hsub),
                Some(crate::handles::HANDLE_FLAG_INHERIT)
            );
            assert_eq!(NtClose(hsub), STATUS_SUCCESS);

            // 3. \Registry\User\<SID>\... maps to HKCU keys.
            // Create a dedicated temporary key so this test does not rely on a pre-seeded
            // HKCU\Software subtree (which earlier registry tests may wipe via RegDeleteTreeW).
            let hkcu = 0xFFFF_FFFF_8000_0001usize as HANDLE;
            let tmp_sub = format!("Software\\NtSyscallOpenKeyTest_{}", std::process::id());
            let tmp_sub_w = to_wide_z(&tmp_sub);
            let mut hcreated: HANDLE = std::ptr::null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                crate::advapi32::RegCreateKeyExW(
                    hkcu,
                    tmp_sub_w.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0x20006,
                    std::ptr::null_mut(),
                    &mut hcreated,
                    &mut disp,
                ),
                crate::types::err::ERROR_SUCCESS
            );
            assert_eq!(
                crate::advapi32::RegCloseKey(hcreated),
                crate::types::err::ERROR_SUCCESS
            );

            let user_w = to_wide_z(&format!("\\Registry\\User\\S-1-5-21-1000\\{tmp_sub}"));
            let user_us = make_unicode(&user_w);
            let oa_user = make_oa(std::ptr::null_mut(), &user_us, 0);
            let mut huser: HANDLE = std::ptr::null_mut();
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_OPEN_KEY,
                    &mut huser as *mut HANDLE as u64,
                    0x20019,
                    &oa_user as *const _ as u64,
                    0,
                    0,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(NtClose(huser), STATUS_SUCCESS);
            assert_eq!(
                crate::advapi32::RegDeleteTreeW(hkcu, tmp_sub_w.as_ptr()),
                crate::types::err::ERROR_SUCCESS
            );

            // 4. Nonexistent key -> STATUS_OBJECT_NAME_NOT_FOUND.
            let miss_w = to_wide_z("\\Registry\\Machine\\Software\\NoSuchKey_987654");
            let miss_us = make_unicode(&miss_w);
            let oa_miss = make_oa(std::ptr::null_mut(), &miss_us, 0);
            let mut hmiss: HANDLE = 0xDEADusize as HANDLE;
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_OPEN_KEY,
                    &mut hmiss as *mut HANDLE as u64,
                    0x20019,
                    &oa_miss as *const _ as u64,
                    0,
                    0,
                ),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert!(hmiss.is_null());
        }
    }

    #[test]
    fn dispatch_open_query_section_and_query_object() {
        unsafe {
            let sec_name = format!("\\BaseNamedObjects\\NtSyscallSecTest_{}", std::process::id());
            let sec_w = to_wide_z(&sec_name);
            let sec_us = make_unicode(&sec_w);
            let oa_sec = make_oa(std::ptr::null_mut(), &sec_us, 0x2 /* OBJ_INHERIT */);

            let mut hsec: HANDLE = std::ptr::null_mut();
            let max_size: i64 = 0x10000;
            let st_create = with_guest_stack(
                &[
                    crate::kernel32::memory::PAGE_READWRITE as u64,
                    0x0800_0000, // SEC_COMMIT
                    0,           // FileHandle = NULL (pagefile-backed)
                ],
                true,
                |rsp| {
                    dispatch_nt_syscall(
                        ssn::NT_CREATE_SECTION,
                        &mut hsec as *mut HANDLE as u64,
                        0xF001F,
                        &oa_sec as *const _ as u64,
                        &max_size as *const i64 as u64,
                        rsp,
                    )
                },
            );
            assert_eq!(st_create, STATUS_SUCCESS);
            assert!(!hsec.is_null());

            // NtOpenSection opens the named section.
            let mut hsec2: HANDLE = std::ptr::null_mut();
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_OPEN_SECTION,
                    &mut hsec2 as *mut HANDLE as u64,
                    0x000F_001F,
                    &oa_sec as *const _ as u64,
                    0,
                    0,
                ),
                STATUS_SUCCESS
            );
            assert!(!hsec2.is_null());
            assert_eq!(
                crate::handles::get_flags(hsec2),
                Some(crate::handles::HANDLE_FLAG_INHERIT)
            );

            // NtQuerySection(SectionBasicInformation = 0) — 5th arg ReturnLength on unaligned stack.
            let mut sbi = [0u8; 24];
            let mut ret_len: usize = 0;
            let st_q = with_guest_stack(&[&mut ret_len as *mut usize as u64], true, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_SECTION,
                    hsec2 as u64,
                    0, // SectionBasicInformation
                    sbi.as_mut_ptr() as u64,
                    sbi.len() as u64,
                    rsp,
                )
            });
            assert_eq!(st_q, STATUS_SUCCESS);
            assert_eq!(ret_len, 24);
            assert_eq!(std::ptr::read_unaligned(sbi.as_ptr().add(8) as *const u32), 0x0800_0000);
            assert_eq!(std::ptr::read_unaligned(sbi.as_ptr().add(16) as *const i64), 0x10000);

            // NtQuerySection(SectionImageInformation = 1) -> STATUS_SECTION_NOT_IMAGE.
            let mut sii = [0u8; 64];
            let st_img = with_guest_stack(&[&mut ret_len as *mut usize as u64], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_SECTION,
                    hsec2 as u64,
                    1,
                    sii.as_mut_ptr() as u64,
                    sii.len() as u64,
                    rsp,
                )
            });
            assert_eq!(st_img, STATUS_SECTION_NOT_IMAGE);

            // NtQueryObject(ObjectTypeInformation = 2) on section -> "Section".
            let mut obj_buf = [0u8; 256];
            let mut obj_ret: u32 = 0;
            let st_otype = with_guest_stack(&[&mut obj_ret as *mut u32 as u64], true, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_OBJECT,
                    hsec2 as u64,
                    2, // ObjectTypeInformation
                    obj_buf.as_mut_ptr() as u64,
                    obj_buf.len() as u64,
                    rsp,
                )
            });
            assert_eq!(st_otype, STATUS_SUCCESS);
            let us = std::ptr::read_unaligned(obj_buf.as_ptr() as *const UNICODE_STRING);
            let tname = String::from_utf16_lossy(&crate::strings::read_wide_slice(
                us.buf,
                (us.len as usize) / 2,
            ));
            assert_eq!(tname, "Section");

            // NtQueryObject(ObjectHandleFlagInformation = 4) reflects OBJ_INHERIT.
            let mut hflags = [0u8; 2];
            let st_hfl = with_guest_stack(&[&mut obj_ret as *mut u32 as u64], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_OBJECT,
                    hsec2 as u64,
                    4,
                    hflags.as_mut_ptr() as u64,
                    2,
                    rsp,
                )
            });
            assert_eq!(st_hfl, STATUS_SUCCESS);
            assert_eq!(hflags, [1, 0]);

            // NtOpenSection on a named Event -> STATUS_OBJECT_TYPE_MISMATCH.
            let ev_name = format!("\\BaseNamedObjects\\NtSyscallEvMismatch_{}", std::process::id());
            let ev_w = to_wide_z(&ev_name);
            let ev_us = make_unicode(&ev_w);
            let oa_ev = make_oa(std::ptr::null_mut(), &ev_us, 0);
            let mut hev: HANDLE = std::ptr::null_mut();
            assert_eq!(NtCreateEvent(&mut hev, 0x1F0003, &oa_ev as *const _ as *const c_void, 0, 0), STATUS_SUCCESS);
            let mut bad_sec: HANDLE = std::ptr::null_mut();
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_OPEN_SECTION,
                    &mut bad_sec as *mut HANDLE as u64,
                    0xF001F,
                    &oa_ev as *const _ as u64,
                    0,
                    0,
                ),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            // NtQueryObject(ObjectNameInformation = 1) on named Event returns \BaseNamedObjects\...
            let st_oname = with_guest_stack(&[&mut obj_ret as *mut u32 as u64], false, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_QUERY_OBJECT,
                    hev as u64,
                    1,
                    obj_buf.as_mut_ptr() as u64,
                    obj_buf.len() as u64,
                    rsp,
                )
            });
            assert_eq!(st_oname, STATUS_SUCCESS);
            let name_us = std::ptr::read_unaligned(obj_buf.as_ptr() as *const UNICODE_STRING);
            let oname = String::from_utf16_lossy(&crate::strings::read_wide_slice(
                name_us.buf,
                (name_us.len as usize) / 2,
            ));
            assert_eq!(oname, ev_name);

            assert_eq!(NtClose(hev), STATUS_SUCCESS);
            assert_eq!(NtClose(hsec2), STATUS_SUCCESS);
            assert_eq!(NtClose(hsec), STATUS_SUCCESS);

            // After all handles closed, NtOpenSection returns STATUS_OBJECT_NAME_NOT_FOUND.
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_OPEN_SECTION,
                    &mut bad_sec as *mut HANDLE as u64,
                    0xF001F,
                    &oa_sec as *const _ as u64,
                    0,
                    0,
                ),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
        }
    }

    #[test]
    fn dispatch_allocate_virtual_memory_ex_and_transactions() {
        unsafe {
            let mut base: *mut c_void = std::ptr::null_mut();
            let mut size: usize = 0x10000;
            // 7-arg NtAllocateVirtualMemoryEx on unaligned guest stack.
            let st = with_guest_stack(
                &[
                    crate::kernel32::memory::PAGE_READWRITE as u64, // PageProtection (arg 5)
                    0,                                               // ExtendedParameters (arg 6)
                    0,                                               // ExtendedParameterCount (arg 7)
                ],
                true,
                |rsp| {
                    dispatch_nt_syscall(
                        ssn::NT_ALLOCATE_VIRTUAL_MEMORY_EX,
                        crate::handles::CURRENT_PROCESS as u64,
                        &mut base as *mut *mut c_void as u64,
                        &mut size as *mut usize as u64,
                        0x3000, // MEM_COMMIT | MEM_RESERVE
                        rsp,
                    )
                },
            );
            assert_eq!(st, STATUS_SUCCESS);
            assert!(!base.is_null());
            assert!(size >= 0x10000);
            std::ptr::write_unaligned(base as *mut u64, 0xCAFE_BABE_1234_5678);
            assert_eq!(std::ptr::read_unaligned(base as *const u64), 0xCAFE_BABE_1234_5678);

            let mut free_size: usize = 0;
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_FREE_VIRTUAL_MEMORY,
                    crate::handles::CURRENT_PROCESS as u64,
                    &mut base as *mut *mut c_void as u64,
                    &mut free_size as *mut usize as u64,
                    0x8000, // MEM_RELEASE
                    0,
                ),
                STATUS_SUCCESS
            );

            // 10-arg NtCreateTransaction zeros out handle and honestly reports STATUS_NOT_IMPLEMENTED.
            let mut htxn: HANDLE = 0xBEEFusize as HANDLE;
            let st_tx = with_guest_stack(&[0, 0, 0, 0, 0, 0], true, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_CREATE_TRANSACTION,
                    &mut htxn as *mut HANDLE as u64,
                    0,
                    0,
                    0,
                    rsp,
                )
            });
            assert_eq!(st_tx, STATUS_NOT_IMPLEMENTED);
            assert!(htxn.is_null());

            // 2-arg NtCommitTransaction: NULL -> STATUS_INVALID_HANDLE, non-NULL -> STATUS_NOT_IMPLEMENTED.
            assert_eq!(
                dispatch_nt_syscall(ssn::NT_COMMIT_TRANSACTION, 0, 1, 0, 0, 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                dispatch_nt_syscall(ssn::NT_COMMIT_TRANSACTION, 0x1234, 1, 0, 0, 0),
                STATUS_NOT_IMPLEMENTED
            );
        }
    }

    #[test]
    fn dispatch_device_io_control_file_10_args() {
        crate::path::add_mount("U:\\", std::path::Path::new("/"));
        let dir = std::env::temp_dir().join(format!("win32_rt_ntsyscall_ioctl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_host = dir.join("disk_probe.bin");
        std::fs::write(&file_host, b"probe").unwrap();

        let file_nt = format!("\\??\\U:{}", file_host.to_string_lossy().replace('/', "\\"));
        let file_w = to_wide_z(&file_nt);
        let file_us = make_unicode(&file_w);
        let oa = make_oa(std::ptr::null_mut(), &file_us, 0);

        unsafe {
            let mut hfile: HANDLE = std::ptr::null_mut();
            let mut iosb = [0u8; 16];
            assert_eq!(
                NtOpenFile(
                    &mut hfile,
                    0x8010_0000,
                    &oa as *const _ as *const c_void,
                    iosb.as_mut_ptr(),
                    7,
                    0x40,
                ),
                STATUS_SUCCESS
            );
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());

            // 10-arg NtDeviceIoControlFile with IOCTL_STORAGE_QUERY_PROPERTY (0x002D_1400).
            const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
            let in_buf: [u32; 3] = [0 /* StorageDeviceProperty */, 0 /* PropertyStandardQuery */, 0];
            let mut out_buf = [0u8; 256];
            let st_ok = with_guest_stack(
                &[
                    iosb.as_mut_ptr() as u64,
                    IOCTL_STORAGE_QUERY_PROPERTY as u64,
                    in_buf.as_ptr() as u64,
                    std::mem::size_of_val(&in_buf) as u64,
                    out_buf.as_mut_ptr() as u64,
                    out_buf.len() as u64,
                ],
                true,
                |rsp| {
                    dispatch_nt_syscall(
                        ssn::NT_DEVICE_IO_CONTROL_FILE,
                        hfile as u64,
                        ev as u64,
                        0,
                        0,
                        rsp,
                    )
                },
            );
            assert_eq!(st_ok, STATUS_SUCCESS);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let info_len = std::ptr::read_unaligned(iosb.as_ptr().add(8) as *const usize);
            assert!(info_len >= 40);
            assert_eq!(std::ptr::read_unaligned(out_buf.as_ptr() as *const u32), 40);

            // Unsupported IOCTL must fail honestly (never fake success).
            let st_bad = with_guest_stack(
                &[
                    iosb.as_mut_ptr() as u64,
                    0x0009_FFFF,
                    0,
                    0,
                    out_buf.as_mut_ptr() as u64,
                    out_buf.len() as u64,
                ],
                false,
                |rsp| {
                    dispatch_nt_syscall(
                        ssn::NT_DEVICE_IO_CONTROL_FILE,
                        hfile as u64,
                        0,
                        0,
                        0,
                        rsp,
                    )
                },
            );
            assert_ne!(st_bad, STATUS_SUCCESS);

            assert_eq!(NtClose(ev), STATUS_SUCCESS);
            assert_eq!(NtClose(hfile), STATUS_SUCCESS);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_create_timer_and_wait_for_multiple_objects32() {
        unsafe {
            let tname = format!("\\BaseNamedObjects\\NtSyscallTimer_{}", std::process::id());
            let tw = to_wide_z(&tname);
            let tus = make_unicode(&tw);
            let oa_openif = make_oa(std::ptr::null_mut(), &tus, 0x80 /* OBJ_OPENIF */);
            let oa_excl = make_oa(std::ptr::null_mut(), &tus, 0);

            let mut htmr: HANDLE = std::ptr::null_mut();
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_CREATE_TIMER,
                    &mut htmr as *mut HANDLE as u64,
                    0x001F_0003,
                    &oa_openif as *const _ as u64,
                    0, // NotificationTimer
                    0,
                ),
                STATUS_SUCCESS
            );
            assert!(!htmr.is_null());

            // Duplicate with OBJ_OPENIF returns STATUS_OBJECT_NAME_EXISTS.
            let mut htmr2: HANDLE = std::ptr::null_mut();
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_CREATE_TIMER,
                    &mut htmr2 as *mut HANDLE as u64,
                    0x001F_0003,
                    &oa_openif as *const _ as u64,
                    0,
                    0,
                ),
                STATUS_OBJECT_NAME_EXISTS
            );
            // Duplicate without OBJ_OPENIF returns STATUS_OBJECT_NAME_COLLISION.
            let mut htmr3: HANDLE = std::ptr::null_mut();
            assert_eq!(
                dispatch_nt_syscall(
                    ssn::NT_CREATE_TIMER,
                    &mut htmr3 as *mut HANDLE as u64,
                    0x001F_0003,
                    &oa_excl as *const _ as u64,
                    0,
                    0,
                ),
                STATUS_OBJECT_NAME_COLLISION
            );

            // Signal timer immediately and wait via 5-arg NtWaitForMultipleObjects32.
            let due: i64 = -1; // 100ns relative
            assert_eq!(
                crate::kernel32::threads::SetWaitableTimer(
                    htmr,
                    &due,
                    0,
                    None,
                    std::ptr::null_mut(),
                    FALSE,
                ),
                TRUE
            );
            let unsignaled_ev =
                crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let handles32: [i32; 2] = [unsignaled_ev as usize as i32, htmr as usize as i32];
            let timeout_1s: i64 = -10_000_000; // 1 second relative
            let st_wait = with_guest_stack(&[&timeout_1s as *const i64 as u64], true, |rsp| {
                dispatch_nt_syscall(
                    ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS32,
                    2,
                    handles32.as_ptr() as u64,
                    1, // WaitAny
                    0, // alertable = FALSE
                    rsp,
                )
            });
            assert_eq!(st_wait, STATUS_WAIT_0 + 1);

            assert_eq!(NtClose(unsignaled_ev), STATUS_SUCCESS);
            assert_eq!(NtClose(htmr2), STATUS_SUCCESS);
            assert_eq!(NtClose(htmr), STATUS_SUCCESS);
        }
    }
}
