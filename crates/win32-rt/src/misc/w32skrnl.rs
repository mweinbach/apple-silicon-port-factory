// Ported from Wine 11.23 dlls/w32skrnl/ (LGPL-2.1-or-later)
//! `w32skrnl.dll`: Win32s kernel compatibility library.
//!
//! Implements `GetCurrentTask32`, `_kGetWin32sDirectory@0` (`GetWin32sDirectory`),
//! `_RtlNtStatusToDosError`, `W32S_BackTo32`, kernel/process heap wrappers,
//! error/perf/sysinfo forwarders, and the full ordinal-mapped `w32skrnl.spec` surface.

use std::ffi::c_void;
use std::sync::atomic::AtomicUsize;

use crate::teb::{last_error, set_last_error};
use crate::types::err::*;
use crate::types::*;

static WIN32SYS_DLL_MARKER: AtomicUsize = AtomicUsize::new(0);
static LMA_USER_BASE_MARKER: AtomicUsize = AtomicUsize::new(0x0001_0000);

// ---------------------------------------------------------------------------
// Core implemented Win32s exports (undecorated names scanned by build.rs)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetCurrentTask32() -> WORD {
    let tid = crate::teb::thread_id() as WORD;
    if tid == 0 { 1 } else { tid }
}

pub unsafe extern "win64" fn GetWin32sDirectory() -> LPSTR {
    const SUFFIX: &[u8] = b"\\win32s\0";
    let sys_len = crate::kernel32::sysinfo::GetSystemDirectoryA(std::ptr::null_mut(), 0) as usize;
    let total = sys_len.saturating_add(SUFFIX.len());
    let buf = crate::heap::alloc(total.max(SUFFIX.len()), true) as *mut u8;
    if buf.is_null() {
        return std::ptr::null_mut();
    }
    let written =
        crate::kernel32::sysinfo::GetSystemDirectoryA(buf, sys_len as u32) as usize;
    let base_len = written.min(total.saturating_sub(SUFFIX.len()));
    std::ptr::copy_nonoverlapping(SUFFIX.as_ptr(), buf.add(base_len), SUFFIX.len());
    buf
}

pub unsafe extern "win64" fn _RtlNtStatusToDosError(status: NTSTATUS) -> DWORD {
    crate::ntdll::RtlNtStatusToDosError(status)
}

pub unsafe extern "win64" fn W32S_BackTo32() {}

pub unsafe extern "win64" fn _W32S_BackTo32() {}

pub unsafe extern "win64" fn _DebugPrintf() -> INT {
    0
}

pub unsafe extern "win64" fn DebugPrintf() -> INT {
    0
}

pub unsafe extern "win64" fn _SelToFlat(sel: DWORD) -> DWORD {
    sel
}

pub unsafe extern "win64" fn SelToFlat(sel: DWORD) -> DWORD {
    sel
}

pub unsafe extern "win64" fn SelOffsetToLinear(sel_off: DWORD) -> DWORD {
    sel_off
}

pub unsafe extern "win64" fn _DbgBackTo32() {}

pub unsafe extern "win64" fn _sprintf() -> INT {
    -1
}

pub unsafe extern "win64" fn _snprintf() -> INT {
    -1
}

pub unsafe extern "win64" fn _KGetDbgFlags32() -> DWORD {
    0
}

pub unsafe extern "win64" fn SetVirtMemProcess(_pid: DWORD) -> BOOL {
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn _RtlRaiseException(_rec: LPVOID) {}

pub unsafe extern "win64" fn _RtlUnwind() {}

pub unsafe extern "win64" fn _RtlUnwind4() {}

pub unsafe extern "win64" fn _ExitPEApp(code: UINT) {
    set_last_error(code);
}

// ---------------------------------------------------------------------------
// Decorated (`@N`) Win32s helpers exposed via EXTRA_EXPORTS + ORDINALS
// ---------------------------------------------------------------------------

unsafe extern "win64" fn k_alloc_kernel_heap(size: DWORD, flags: DWORD) -> LPVOID {
    crate::heap::alloc((size as usize).max(1), (flags & 0x08) != 0)
}

unsafe extern "win64" fn k_resize_kernel_heap(ptr: LPVOID, size: DWORD, flags: DWORD) -> LPVOID {
    crate::heap::realloc(ptr, (size as usize).max(1), (flags & 0x08) != 0, false)
}

unsafe extern "win64" fn k_free_kernel_heap(ptr: LPVOID) -> BOOL {
    if crate::heap::free(ptr) { TRUE } else { FALSE }
}

unsafe extern "win64" fn k_heap_create(opts: DWORD, init: DWORD, max: DWORD) -> HANDLE {
    crate::kernel32::memory::HeapCreate(opts, init as usize, max as usize)
}

unsafe extern "win64" fn k_heap_destroy(h: HANDLE) -> BOOL {
    crate::kernel32::memory::HeapDestroy(h)
}

unsafe extern "win64" fn k_heap_alloc(h: HANDLE, flags: DWORD, size: DWORD) -> LPVOID {
    crate::kernel32::memory::HeapAlloc(h, flags, size as usize)
}

unsafe extern "win64" fn k_heap_realloc(h: HANDLE, flags: DWORD, ptr: LPVOID, size: DWORD) -> LPVOID {
    crate::kernel32::memory::HeapReAlloc(h, flags, ptr, size as usize)
}

unsafe extern "win64" fn k_heap_free(h: HANDLE, flags: DWORD, ptr: LPVOID) -> BOOL {
    crate::kernel32::memory::HeapFree(h, flags, ptr)
}

unsafe extern "win64" fn k_get_error() -> DWORD {
    last_error()
}

unsafe extern "win64" fn k_set_error(err: DWORD) {
    set_last_error(err);
}

unsafe extern "win64" fn k_output_debug_string(s: LPCSTR) {
    if !s.is_null() {
        let msg = crate::strings::from_ansi(s);
        log::debug!("w32skrnl: {msg}");
    }
}

unsafe extern "win64" fn k_query_perf_counter(counter: *mut i64, freq: *mut i64) -> BOOL {
    if counter.is_null() {
        return FALSE;
    }
    let mut c = 0i64;
    let mut f = 0i64;
    let fptr = if freq.is_null() {
        std::ptr::null_mut()
    } else {
        &mut f as *mut i64
    };
    let rc = crate::ntdll::NtQueryPerformanceCounter(&mut c, fptr);
    if rc == 0 {
        std::ptr::write_unaligned(counter, c);
        if !freq.is_null() {
            std::ptr::write_unaligned(freq, f);
        }
        TRUE
    } else {
        FALSE
    }
}

unsafe extern "win64" fn k_get_system_info(si: *mut crate::kernel32::sysinfo::SYSTEM_INFO) {
    if !si.is_null() {
        let mut local: crate::kernel32::sysinfo::SYSTEM_INFO = std::mem::zeroed();
        crate::kernel32::sysinfo::fill_system_info(&mut local);
        std::ptr::write_unaligned(si, local);
    }
}

unsafe extern "win64" fn k_global_mem_stat(ms: *mut c_void) {
    if !ms.is_null() {
        crate::kernel32::sysinfo::GlobalMemoryStatus(ms as *mut _);
    }
}

unsafe extern "win64" fn k_create_process_heap(_size: DWORD) -> HANDLE {
    crate::kernel32::memory::GetProcessHeap()
}

unsafe extern "win64" fn k_unsupported_zero() -> usize {
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    0
}

unsafe extern "win64" fn k_unsupported_ntstatus() -> NTSTATUS {
    0xC000_0002u32 as NTSTATUS // STATUS_NOT_IMPLEMENTED
}

unsafe extern "win64" fn k_unsupported_void() {
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
}

// ---------------------------------------------------------------------------
// EXTRA_EXPORTS (all @N-decorated and data symbols from w32skrnl.spec)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "_kSetEnvironmentVariable@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_SzFromImte@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_NtCloseSection@8", ptr: crate::Ptr(k_unsupported_ntstatus as *const ()) },
    crate::Export { name: "_AllocKernelHeap@8", ptr: crate::Ptr(k_alloc_kernel_heap as *const ()) },
    crate::Export { name: "_kGetExeVersion@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_ResizeKernelHeap@12", ptr: crate::Ptr(k_resize_kernel_heap as *const ()) },
    crate::Export { name: "_kGethInstance@0", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_kGetWin32sDirectory@0", ptr: crate::Ptr(GetWin32sDirectory as *const ()) },
    crate::Export { name: "_KIsDBCSLeadByte@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_FreeKernelHeap@4", ptr: crate::Ptr(k_free_kernel_heap as *const ()) },
    crate::Export { name: "WIN32SYSDLL", ptr: crate::Ptr(&WIN32SYS_DLL_MARKER as *const AtomicUsize as *const ()) },
    crate::Export { name: "_KSilentException@4", ptr: crate::Ptr(k_unsupported_void as *const ()) },
    crate::Export { name: "_NtCreateSection@28", ptr: crate::Ptr(k_unsupported_ntstatus as *const ()) },
    crate::Export { name: "_NtOpenSection@12", ptr: crate::Ptr(k_unsupported_ntstatus as *const ()) },
    crate::Export { name: "_NtDupSection@4", ptr: crate::Ptr(k_unsupported_ntstatus as *const ()) },
    crate::Export { name: "_GetSelModName@20", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_FGetDscr@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_NtFlushVirtualMemory@16", ptr: crate::Ptr(k_unsupported_ntstatus as *const ()) },
    crate::Export { name: "_NtUnmapViewOfSection@8", ptr: crate::Ptr(k_unsupported_ntstatus as *const ()) },
    crate::Export { name: "_PvAllocVirtMem@16", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_FFreeVirtMem@12", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_FSetVirtProtect@16", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_QueryVirtMem@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_FLockVirtMem@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_FUnlockVirtMem@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_HHeapCreateHeap@12", ptr: crate::Ptr(k_heap_create as *const ()) },
    crate::Export { name: "_FHeapDestroy@4", ptr: crate::Ptr(k_heap_destroy as *const ()) },
    crate::Export { name: "_PvAllocHeapMem@12", ptr: crate::Ptr(k_heap_alloc as *const ()) },
    crate::Export { name: "_PvResizeHeapMem@16", ptr: crate::Ptr(k_heap_realloc as *const ()) },
    crate::Export { name: "_FFreeHeapMem@8", ptr: crate::Ptr(k_heap_free as *const ()) },
    crate::Export { name: "_PpdbGetProcess@0", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_ErcGetError@0", ptr: crate::Ptr(k_get_error as *const ()) },
    crate::Export { name: "_SetError@4", ptr: crate::Ptr(k_set_error as *const ()) },
    crate::Export { name: "_CbSearchPath@24", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_CbSearchBinPath@16", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_FFindEnvVar@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_SzFileFromImte@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_ImteFromFileSz@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_ImteFromSz@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_FGetProcAddr@12", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KLoadLibrary@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KFreeLibrary@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_lmaUserBase", ptr: crate::Ptr(&LMA_USER_BASE_MARKER as *const AtomicUsize as *const ()) },
    crate::Export { name: "_KrnOutputDebugString@4", ptr: crate::Ptr(k_output_debug_string as *const ()) },
    crate::Export { name: "_DfhCreateFile@12", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_FCloseFile@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_CbWriteFile@12", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_LfoSetFilePos@12", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_CbReadFile@12", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_SelOffsetToLinear@4", ptr: crate::Ptr(SelOffsetToLinear as *const ()) },
    crate::Export { name: "_ImteFromHModule@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_HModuleFromImte@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_Dos3Call@0", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_GetPEInstanceData@0", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_GetThreadTask@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_BaseAddrFromImte@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_GetTaskId@12", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KGetProcessDebugPort@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KReadProcessMemory32@20", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KWriteProcessMemory32@20", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KGetThreadContext32@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KSetThreadContext32@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KQueryPerformanceCounter@8", ptr: crate::Ptr(k_query_perf_counter as *const ()) },
    crate::Export { name: "_KGetExitCodeThread32@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KGetExitCodeProcess32@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KGetTaskPpdb32@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KGetThreadPtdb32@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_GetCurProcFIOData@0", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KUseObject32@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KUnuseObject32@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_KErcGetError32@0", ptr: crate::Ptr(k_get_error as *const ()) },
    crate::Export { name: "_KCreateProcessHeap@4", ptr: crate::Ptr(k_create_process_heap as *const ()) },
    crate::Export { name: "_KGetSystemInfo@8", ptr: crate::Ptr(k_get_system_info as *const ()) },
    crate::Export { name: "_KGlobalMemStat@4", ptr: crate::Ptr(k_global_mem_stat as *const ()) },
    crate::Export { name: "_GetHandleFromAddr@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_TlsNullSlot@4", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
    crate::Export { name: "_FWorkingSetSize@8", ptr: crate::Ptr(k_unsupported_zero as *const ()) },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "_kSetEnvironmentVariable@8"),
    (2, "_SzFromImte@4"),
    (3, "GetCurrentTask32"),
    (4, "_DebugPrintf"),
    (5, "_NtCloseSection@8"),
    (6, "_AllocKernelHeap@8"),
    (7, "_SelToFlat"),
    (8, "_kGetExeVersion@4"),
    (9, "_ResizeKernelHeap@12"),
    (10, "_DbgBackTo32"),
    (11, "_kGethInstance@0"),
    (12, "SelOffsetToLinear"),
    (13, "DebugPrintf"),
    (14, "_kGetWin32sDirectory@0"),
    (15, "_sprintf"),
    (16, "_KIsDBCSLeadByte@4"),
    (17, "W32S_BackTo32"),
    (18, "_KGetDbgFlags32"),
    (19, "SelToFlat"),
    (20, "_FreeKernelHeap@4"),
    (21, "WIN32SYSDLL"),
    (23, "_KSilentException@4"),
    (24, "_NtCreateSection@28"),
    (26, "_NtOpenSection@12"),
    (27, "_NtDupSection@4"),
    (28, "_GetSelModName@20"),
    (29, "_FGetDscr@8"),
    (30, "_RtlNtStatusToDosError"),
    (31, "_NtFlushVirtualMemory@16"),
    (32, "_snprintf"),
    (33, "_NtUnmapViewOfSection@8"),
    (153, "_PvAllocVirtMem@16"),
    (154, "SetVirtMemProcess"),
    (155, "_FFreeVirtMem@12"),
    (156, "_FSetVirtProtect@16"),
    (157, "_QueryVirtMem@8"),
    (158, "_FLockVirtMem@8"),
    (159, "_FUnlockVirtMem@8"),
    (171, "_HHeapCreateHeap@12"),
    (173, "_FHeapDestroy@4"),
    (174, "_PvAllocHeapMem@12"),
    (175, "_PvResizeHeapMem@16"),
    (176, "_FFreeHeapMem@8"),
    (197, "_PpdbGetProcess@0"),
    (198, "_ErcGetError@0"),
    (199, "_SetError@4"),
    (224, "_CbSearchPath@24"),
    (225, "_CbSearchBinPath@16"),
    (231, "_FFindEnvVar@8"),
    (252, "_SzFileFromImte@4"),
    (253, "_ImteFromFileSz@4"),
    (254, "_ImteFromSz@4"),
    (255, "_FGetProcAddr@12"),
    (256, "_KLoadLibrary@8"),
    (257, "_KFreeLibrary@4"),
    (272, "_lmaUserBase"),
    (326, "_KrnOutputDebugString@4"),
    (360, "_RtlRaiseException"),
    (361, "_RtlUnwind"),
    (362, "_RtlUnwind4"),
    (402, "_DfhCreateFile@12"),
    (403, "_FCloseFile@4"),
    (404, "_CbWriteFile@12"),
    (405, "_LfoSetFilePos@12"),
    (406, "_CbReadFile@12"),
    (500, "_SelOffsetToLinear@4"),
    (501, "_ImteFromHModule@4"),
    (502, "_HModuleFromImte@4"),
    (503, "_ExitPEApp"),
    (505, "_Dos3Call@0"),
    (506, "_GetPEInstanceData@0"),
    (507, "_GetThreadTask@4"),
    (508, "_BaseAddrFromImte@4"),
    (509, "_GetTaskId@12"),
    (510, "_KGetProcessDebugPort@4"),
    (511, "_W32S_BackTo32"),
    (512, "_KReadProcessMemory32@20"),
    (513, "_KWriteProcessMemory32@20"),
    (514, "_KGetThreadContext32@8"),
    (515, "_KSetThreadContext32@8"),
    (516, "_KQueryPerformanceCounter@8"),
    (518, "_KGetExitCodeThread32@8"),
    (519, "_KGetExitCodeProcess32@8"),
    (520, "_KGetTaskPpdb32@4"),
    (521, "_KGetThreadPtdb32@4"),
    (600, "_GetCurProcFIOData@0"),
    (601, "_KUseObject32@4"),
    (602, "_KUnuseObject32@4"),
    (603, "_KErcGetError32@0"),
    (604, "_KCreateProcessHeap@4"),
    (605, "_KGetSystemInfo@8"),
    (606, "_KGlobalMemStat@4"),
    (607, "_GetHandleFromAddr@4"),
    (608, "_TlsNullSlot@4"),
    (609, "_FWorkingSetSize@8"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn w32skrnl_core_functions_and_ordinals() {
        unsafe {
            assert_ne!(GetCurrentTask32(), 0);
            let dir_ptr = GetWin32sDirectory();
            assert!(!dir_ptr.is_null());
            let dir = crate::strings::from_ansi(dir_ptr);
            assert!(
                dir.to_ascii_lowercase().ends_with("\\win32s"),
                "unexpected win32s dir: {dir}"
            );
            crate::heap::free(dir_ptr as LPVOID);

            assert_eq!(_RtlNtStatusToDosError(0), ERROR_SUCCESS);
            assert_ne!(_RtlNtStatusToDosError(0xC000_000Du32 as NTSTATUS), 0);

            // Kernel heap roundtrip
            let p = k_alloc_kernel_heap(64, 0x08);
            assert!(!p.is_null());
            let p2 = k_resize_kernel_heap(p, 128, 0x08);
            assert!(!p2.is_null());
            assert_eq!(k_free_kernel_heap(p2), TRUE);

            // Error and perf counter helpers
            k_set_error(ERROR_INVALID_PARAMETER);
            assert_eq!(k_get_error(), ERROR_INVALID_PARAMETER);
            let mut cnt = 0i64;
            let mut freq = 0i64;
            assert_eq!(k_query_perf_counter(&mut cnt, &mut freq), TRUE);
            assert!(freq > 0);
        }

        for &(_, sym) in ORDINALS {
            assert!(
                crate::lookup("w32skrnl.dll", sym).is_some(),
                "missing ordinal export w32skrnl.dll!{sym}"
            );
        }
    }
}
