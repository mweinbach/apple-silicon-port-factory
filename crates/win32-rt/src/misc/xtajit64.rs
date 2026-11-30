// Ported from Wine 11.23 dlls/xtajit64/ (LGPL-2.1-or-later)
//! `xtajit64.dll`: Windows x86-64-on-ARM64 binary translation CPU runtime interface.
//!
//! Implements the `BTCpu64*` and `xtajit64.spec` process/thread lifecycle hooks,
//! per-thread x64 `Context` get/set, instruction-cache flushing and dirty/free/protect
//! notifications, processor feature queries (`BTCpu64IsProcessorFeaturePresent`), and
//! `UpdateProcessorInformation`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (winnt.h / winternl.h)
// ---------------------------------------------------------------------------

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as NTSTATUS;

const PROCESSOR_ARCHITECTURE_AMD64: u16 = 9;

const PAGE_EXECUTE: u32 = 0x10;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;
const PAGE_EXECUTE_MASK: u32 =
    PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY;

// Wine 11.23 dlls/xtajit64/cpu.c canonical x86-64 processor feature bitmask
const X86_64_FEATURES: u64 = (1u64 << 2)   // PF_COMPARE_EXCHANGE_DOUBLE
    | (1u64 << 3)                           // PF_MMX_INSTRUCTIONS_AVAILABLE
    | (1u64 << 6)                           // PF_XMMI_INSTRUCTIONS_AVAILABLE (SSE)
    | (1u64 << 8)                           // PF_RDTSC_INSTRUCTION_AVAILABLE
    | (1u64 << 10)                          // PF_XMMI64_INSTRUCTIONS_AVAILABLE (SSE2)
    | (1u64 << 12)                          // PF_NX_ENABLED
    | (1u64 << 13)                          // PF_SSE3_INSTRUCTIONS_AVAILABLE
    | (1u64 << 14)                          // PF_COMPARE_EXCHANGE128
    | (1u64 << 23)                          // PF_FASTFAIL_AVAILABLE
    | (1u64 << 32)                          // PF_RDTSCP_INSTRUCTION_AVAILABLE
    | (1u64 << 36)                          // PF_SSSE3_INSTRUCTIONS_AVAILABLE
    | (1u64 << 37)                          // PF_SSE4_1_INSTRUCTIONS_AVAILABLE
    | (1u64 << 38);                         // PF_SSE4_2_INSTRUCTIONS_AVAILABLE

/// Windows `SYSTEM_CPU_INFORMATION` (12 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SYSTEM_CPU_INFORMATION {
    pub ProcessorArchitecture: u16,
    pub ProcessorLevel: u16,
    pub ProcessorRevision: u16,
    pub MaximumProcessors: u16,
    pub ProcessorFeatureBits: u32,
}
const _: () = assert!(std::mem::size_of::<SYSTEM_CPU_INFORMATION>() == 12);

// ---------------------------------------------------------------------------
// State tracking
// ---------------------------------------------------------------------------

static PROCESS_INITIALIZED: AtomicBool = AtomicBool::new(false);
static DIRTY_NOTIFY_COUNT: AtomicU64 = AtomicU64::new(0);

fn x64_contexts() -> &'static Mutex<HashMap<u32, crate::unwind::Context>> {
    static MAP: OnceLock<Mutex<HashMap<u32, crate::unwind::Context>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn resolve_tid(thread: HANDLE) -> Option<u32> {
    if thread.is_null() || thread == crate::handles::CURRENT_THREAD {
        return Some(crate::teb::thread_id());
    }
    crate::handles::get_as::<crate::thread::ThreadObj>(thread)
        .map(|t| t.tid.load(Ordering::Relaxed) as u32)
}

fn copy_masked_x64_context(
    dst: &mut crate::unwind::Context,
    src: &crate::unwind::Context,
    flags: u32,
) {
    let mask = flags & !crate::unwind::CONTEXT_AMD64;
    if (mask & 0x01) != 0 {
        dst.seg_cs = src.seg_cs;
        dst.seg_ss = src.seg_ss;
        dst.eflags = src.eflags;
        dst.gpr[crate::unwind::RSP] = src.gpr[crate::unwind::RSP];
        dst.rip = src.rip;
    }
    if (mask & 0x02) != 0 {
        let rsp = dst.gpr[crate::unwind::RSP];
        dst.gpr = src.gpr;
        if (mask & 0x01) == 0 {
            dst.gpr[crate::unwind::RSP] = rsp;
        }
    }
    if (mask & 0x04) != 0 {
        dst.seg_ds = src.seg_ds;
        dst.seg_es = src.seg_es;
        dst.seg_fs = src.seg_fs;
        dst.seg_gs = src.seg_gs;
    }
    if (mask & 0x08) != 0 {
        dst.mx_csr = src.mx_csr;
        dst.flt_save = src.flt_save;
    }
    if (mask & 0x10) != 0 {
        dst.dr = src.dr;
    }
}

// ---------------------------------------------------------------------------
// Process / Thread Lifecycle & Simulation Entry Points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ProcessInit() -> NTSTATUS {
    PROCESS_INITIALIZED.store(true, Ordering::Release);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn BTCpu64ProcessInit() -> NTSTATUS {
    ProcessInit()
}

pub unsafe extern "win64" fn ThreadInit() -> NTSTATUS {
    let tid = crate::teb::thread_id();
    x64_contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(tid)
        .or_insert_with(crate::unwind::Context::zeroed);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn BTCpu64ThreadInit() -> NTSTATUS {
    ThreadInit()
}

pub unsafe extern "win64" fn ProcessTerm(_handle: HANDLE, _is_post: BOOL, _status: NTSTATUS) {
    PROCESS_INITIALIZED.store(false, Ordering::Release);
}

pub unsafe extern "win64" fn ThreadTerm(handle: HANDLE, _exit_code: LONG) {
    if let Some(tid) = resolve_tid(handle) {
        x64_contexts()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&tid);
    }
}

pub unsafe extern "win64" fn BTCpu64Simulate() {
    crate::teb::set_last_status(STATUS_NOT_IMPLEMENTED as u32);
}

pub unsafe extern "win64" fn DispatchJump() {
    crate::teb::set_last_status(STATUS_NOT_IMPLEMENTED as u32);
}

pub unsafe extern "win64" fn RetToEntryThunk() {
    crate::teb::set_last_status(STATUS_NOT_IMPLEMENTED as u32);
}

pub unsafe extern "win64" fn ExitToX64() {
    crate::teb::set_last_status(STATUS_NOT_IMPLEMENTED as u32);
}

pub unsafe extern "win64" fn BeginSimulation() {
    crate::teb::set_last_status(STATUS_NOT_IMPLEMENTED as u32);
}

// ---------------------------------------------------------------------------
// Context Get / Set & Exception Consistency
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BTCpu64GetContext(
    thread: HANDLE,
    _process: HANDLE,
    _unknown: LPVOID,
    ctx: *mut crate::unwind::Context,
) -> NTSTATUS {
    if ctx.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(tid) = resolve_tid(thread) else {
        return STATUS_INVALID_HANDLE;
    };
    let mut out = std::ptr::read_unaligned(ctx);
    let flags = out.context_flags;
    let map = x64_contexts().lock().unwrap_or_else(|e| e.into_inner());
    let stored = map.get(&tid).copied();
    drop(map);
    if let Some(saved) = stored {
        copy_masked_x64_context(&mut out, &saved, flags);
        out.context_flags = flags;
        std::ptr::write_unaligned(ctx, out);
        STATUS_SUCCESS
    } else {
        let mut captured = crate::unwind::Context::zeroed();
        captured.context_flags = flags;
        let rc = crate::ntdll::NtGetContextThread(thread, &mut captured);
        if rc == STATUS_SUCCESS {
            copy_masked_x64_context(&mut out, &captured, flags);
            out.context_flags = flags;
            std::ptr::write_unaligned(ctx, out);
        }
        rc
    }
}

pub unsafe extern "win64" fn BTCpu64SetContext(
    thread: HANDLE,
    _process: HANDLE,
    _unknown: LPVOID,
    ctx: *const crate::unwind::Context,
) -> NTSTATUS {
    if ctx.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(tid) = resolve_tid(thread) else {
        return STATUS_INVALID_HANDLE;
    };
    let src = std::ptr::read_unaligned(ctx);
    let flags = src.context_flags;
    let mut map = x64_contexts().lock().unwrap_or_else(|e| e.into_inner());
    let entry = map
        .entry(tid)
        .or_insert_with(crate::unwind::Context::zeroed);
    copy_masked_x64_context(entry, &src, flags);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ResetToConsistentState(
    _rec: *mut crate::unwind::ExceptionRecord,
    context: *mut crate::unwind::Context,
    _arm_ctx: LPVOID,
) {
    if !context.is_null() {
        let mut ctx = std::ptr::read_unaligned(context);
        ctx.eflags &= !(0x100 | 0x4_0000);
        std::ptr::write_unaligned(context, ctx);
    }
}

// ---------------------------------------------------------------------------
// Cache Flush, Memory Notifications & Processor Info
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BTCpu64FlushInstructionCache(addr: LPCVOID, size: SIZE_T) {
    let _ = crate::kernel32::memory::FlushInstructionCache(
        crate::handles::CURRENT_PROCESS,
        addr,
        size,
    );
}

pub unsafe extern "win64" fn BTCpu64FlushInstructionCache2(addr: LPCVOID, size: SIZE_T) {
    BTCpu64FlushInstructionCache(addr, size);
}

pub unsafe extern "win64" fn FlushInstructionCacheHeavy(addr: LPCVOID, size: SIZE_T) {
    BTCpu64FlushInstructionCache(addr, size);
}

pub unsafe extern "win64" fn BTCpu64NotifyMemoryDirty(addr: LPCVOID, size: SIZE_T) {
    DIRTY_NOTIFY_COUNT.fetch_add(1, Ordering::Relaxed);
    if !addr.is_null() && size > 0 {
        BTCpu64FlushInstructionCache(addr, size);
    }
}

pub unsafe extern "win64" fn BTCpu64NotifyReadFile(
    _handle: HANDLE,
    addr: LPVOID,
    size: SIZE_T,
    is_post: BOOL,
    status: NTSTATUS,
) {
    if is_post != 0 && status >= 0 && !addr.is_null() && size > 0 {
        BTCpu64FlushInstructionCache(addr, size);
    }
}

pub unsafe extern "win64" fn NotifyMapViewOfSection(
    _unk1: LPVOID,
    addr: LPVOID,
    _unk2: LPVOID,
    size: SIZE_T,
    _alloc_type: ULONG,
    protect: ULONG,
) -> NTSTATUS {
    if (protect & PAGE_EXECUTE_MASK) != 0 && !addr.is_null() && size > 0 {
        BTCpu64FlushInstructionCache(addr, size);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NotifyMemoryAlloc(
    addr: LPVOID,
    size: SIZE_T,
    _alloc_type: ULONG,
    prot: ULONG,
    is_post: BOOL,
    status: NTSTATUS,
) {
    if is_post != 0 && status >= 0 && (prot & PAGE_EXECUTE_MASK) != 0 && !addr.is_null() && size > 0
    {
        BTCpu64FlushInstructionCache(addr, size);
    }
}

pub unsafe extern "win64" fn NotifyMemoryFree(
    addr: LPVOID,
    size: SIZE_T,
    _free_type: ULONG,
    is_post: BOOL,
    status: NTSTATUS,
) {
    if is_post != 0 && status >= 0 && !addr.is_null() && size > 0 {
        BTCpu64FlushInstructionCache(addr, size);
    }
}

pub unsafe extern "win64" fn BTCpu64NotifyMemoryFree(
    addr: LPVOID,
    size: SIZE_T,
    free_type: ULONG,
    is_post: BOOL,
    status: NTSTATUS,
) {
    NotifyMemoryFree(addr, size, free_type, is_post, status);
}

pub unsafe extern "win64" fn NotifyMemoryProtect(
    addr: LPVOID,
    size: SIZE_T,
    prot: ULONG,
    is_post: BOOL,
    status: NTSTATUS,
) {
    if is_post != 0 && status >= 0 && (prot & PAGE_EXECUTE_MASK) != 0 && !addr.is_null() && size > 0
    {
        BTCpu64FlushInstructionCache(addr, size);
    }
}

pub unsafe extern "win64" fn BTCpu64NotifyMemoryProtect(
    addr: LPVOID,
    size: SIZE_T,
    prot: ULONG,
    is_post: BOOL,
    status: NTSTATUS,
) {
    NotifyMemoryProtect(addr, size, prot, is_post, status);
}

pub unsafe extern "win64" fn NotifyUnmapViewOfSection(
    _addr: LPVOID,
    _is_post: BOOL,
    _status: NTSTATUS,
) {
}

pub unsafe extern "win64" fn BTCpu64IsProcessorFeaturePresent(feature: UINT) -> BOOLEAN {
    if feature < 64 && (X86_64_FEATURES & (1u64 << feature)) != 0 {
        1
    } else {
        0
    }
}

pub unsafe extern "win64" fn UpdateProcessorInformation(info: *mut SYSTEM_CPU_INFORMATION) {
    if info.is_null() {
        return;
    }
    let mut cur = std::ptr::read_unaligned(info);
    cur.ProcessorArchitecture = PROCESSOR_ARCHITECTURE_AMD64;
    cur.ProcessorLevel = 21;
    cur.ProcessorRevision = 1;
    std::ptr::write_unaligned(info, cur);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xtajit64_lifecycle_context_and_features() {
        unsafe {
            assert_eq!(BTCpu64ProcessInit(), STATUS_SUCCESS);
            assert_eq!(BTCpu64ThreadInit(), STATUS_SUCCESS);

            // Feature checks matching Wine xtajit64/cpu.c
            assert_eq!(BTCpu64IsProcessorFeaturePresent(10), 1); // SSE2
            assert_eq!(BTCpu64IsProcessorFeaturePresent(12), 1); // NX
            assert_eq!(BTCpu64IsProcessorFeaturePresent(38), 1); // SSE4.2
            assert_eq!(BTCpu64IsProcessorFeaturePresent(0), 0);
            assert_eq!(BTCpu64IsProcessorFeaturePresent(99), 0);

            // Processor info update
            let mut info = SYSTEM_CPU_INFORMATION::default();
            UpdateProcessorInformation(&mut info);
            assert_eq!(info.ProcessorArchitecture, PROCESSOR_ARCHITECTURE_AMD64);
            assert_eq!(info.ProcessorLevel, 21);
            assert_eq!(info.ProcessorRevision, 1);

            // Context roundtrip
            let mut src = crate::unwind::Context::zeroed();
            src.context_flags = crate::unwind::CONTEXT_CONTROL | crate::unwind::CONTEXT_INTEGER;
            src.gpr[crate::unwind::RAX] = 0x1122_3344_5566_7788;
            src.rip = 0x0000_0001_4000_1234;
            src.eflags = 0x0004_0302;
            assert_eq!(
                BTCpu64SetContext(
                    crate::handles::CURRENT_THREAD,
                    crate::handles::CURRENT_PROCESS,
                    std::ptr::null_mut(),
                    &src,
                ),
                STATUS_SUCCESS
            );

            let mut dst = crate::unwind::Context::zeroed();
            dst.context_flags = crate::unwind::CONTEXT_CONTROL | crate::unwind::CONTEXT_INTEGER;
            assert_eq!(
                BTCpu64GetContext(
                    crate::handles::CURRENT_THREAD,
                    crate::handles::CURRENT_PROCESS,
                    std::ptr::null_mut(),
                    &mut dst,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(dst.gpr[crate::unwind::RAX], 0x1122_3344_5566_7788);
            assert_eq!(dst.rip, 0x0000_0001_4000_1234);

            ResetToConsistentState(std::ptr::null_mut(), &mut dst, std::ptr::null_mut());
            assert_eq!(dst.eflags & (0x100 | 0x4_0000), 0);

            let before = DIRTY_NOTIFY_COUNT.load(Ordering::Relaxed);
            BTCpu64NotifyMemoryDirty(std::ptr::null(), 0);
            assert!(DIRTY_NOTIFY_COUNT.load(Ordering::Relaxed) > before);
            BTCpu64FlushInstructionCache2(std::ptr::null(), 0);
            BTCpu64NotifyMemoryFree(std::ptr::null_mut(), 0, 0, TRUE, STATUS_SUCCESS);
            BTCpu64NotifyMemoryProtect(
                std::ptr::null_mut(),
                0,
                PAGE_EXECUTE_READ,
                TRUE,
                STATUS_SUCCESS,
            );
            assert_eq!(
                NotifyMapViewOfSection(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                    0,
                    PAGE_EXECUTE_READ,
                ),
                STATUS_SUCCESS
            );
            ThreadTerm(crate::handles::CURRENT_THREAD, 0);
            ProcessTerm(crate::handles::CURRENT_PROCESS, TRUE, STATUS_SUCCESS);
        }
    }

    #[test]
    fn xtajit64_exports_present() {
        for sym in [
            "BTCpu64ProcessInit",
            "BTCpu64ThreadInit",
            "BTCpu64Simulate",
            "BTCpu64FlushInstructionCache",
            "BTCpu64FlushInstructionCache2",
            "BTCpu64GetContext",
            "BTCpu64SetContext",
            "BTCpu64NotifyMemoryDirty",
            "BTCpu64NotifyMemoryFree",
            "BTCpu64NotifyMemoryProtect",
            "BTCpu64NotifyReadFile",
            "BTCpu64IsProcessorFeaturePresent",
            "ProcessInit",
            "ThreadInit",
            "UpdateProcessorInformation",
            "ResetToConsistentState",
            "FlushInstructionCacheHeavy",
            "DispatchJump",
            "RetToEntryThunk",
            "ExitToX64",
            "BeginSimulation",
        ] {
            assert!(
                crate::lookup("xtajit64.dll", sym).is_some(),
                "missing export xtajit64.dll!{sym}"
            );
        }
    }
}
