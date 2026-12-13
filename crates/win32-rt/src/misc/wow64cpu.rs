// Ported from Wine 11.23 dlls/wow64cpu/ (LGPL-2.1-or-later)
//! `wow64cpu.dll`: WoW64 x86-on-x64 CPU context & transition interface.
//!
//! Provides process/thread WoW64 CPU initialization (`CpuProcessInit`, `CpuThreadInit`,
//! `BTCpuProcessInit`, `BTCpuThreadInit`), per-thread 32-bit `WOW64_CONTEXT` management
//! (`CpuGetContext`, `CpuSetContext`, `BTCpuGetContext`, `BTCpuSetContext`), exception
//! 64-to-32 context translation (`CpuResetToConsistentState`, `BTCpuResetToConsistentState`),
//! instruction-cache flushing (`CpuFlushInstructionCache`, `BTCpuFlushInstructionCache2`),
//! local thread suspension (`CpuSuspendLocalThread`, `BTCpuSuspendLocalThread`), processor
//! feature queries (`BTCpuIsProcessorFeaturePresent`), and turbo-thunk controls.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::types::*;

static TURBO_DISPATCH_JUMP_MARKER: [u8; 16] = [0x90; 16];
static BOP_THUNK_TEMPLATE: [u8; 16] = [
    0xFF, 0x2D, 0x00, 0x00, 0x00, 0x00, // jmp far indirect placeholder
    0x00, 0x00, 0x00, 0x00, 0x33, 0x00, // target addr + cs64=0x33
    0xC3, 0x90, 0x90, 0x90,
];

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "TurboDispatchJumpAddressStart",
        ptr: crate::Ptr(TURBO_DISPATCH_JUMP_MARKER.as_ptr() as *const ()),
    },
    crate::Export {
        name: "TurboDispatchJumpAddressEnd",
        ptr: crate::Ptr(
            unsafe { TURBO_DISPATCH_JUMP_MARKER.as_ptr().add(TURBO_DISPATCH_JUMP_MARKER.len()) }
                as *const (),
        ),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (winnt.h, Win64)
// ---------------------------------------------------------------------------

pub const STATUS_SUCCESS: NTSTATUS = 0;
pub const STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008u32 as NTSTATUS;
pub const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
pub const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BBu32 as NTSTATUS;

pub const CONTEXT_I386: u32 = 0x0001_0000;
pub const CONTEXT_I386_CONTROL: u32 = CONTEXT_I386 | 0x0001;
pub const CONTEXT_I386_INTEGER: u32 = CONTEXT_I386 | 0x0002;
pub const CONTEXT_I386_SEGMENTS: u32 = CONTEXT_I386 | 0x0004;
pub const CONTEXT_I386_FLOATING_POINT: u32 = CONTEXT_I386 | 0x0008;
pub const CONTEXT_I386_DEBUG_REGISTERS: u32 = CONTEXT_I386 | 0x0010;
pub const CONTEXT_I386_EXTENDED_REGISTERS: u32 = CONTEXT_I386 | 0x0020;
pub const CONTEXT_I386_FULL: u32 =
    CONTEXT_I386_CONTROL | CONTEXT_I386_INTEGER | CONTEXT_I386_SEGMENTS;
pub const CONTEXT_I386_ALL: u32 = CONTEXT_I386_FULL
    | CONTEXT_I386_FLOATING_POINT
    | CONTEXT_I386_DEBUG_REGISTERS
    | CONTEXT_I386_EXTENDED_REGISTERS;

pub const CS32_DEFAULT: u32 = 0x0023;
pub const DS32_DEFAULT: u32 = 0x002B;
pub const FS32_DEFAULT: u32 = 0x0053;
pub const CS64_DEFAULT: u16 = 0x0033;
pub const DS64_DEFAULT: u16 = 0x002B;

/// Windows `WOW64_FLOATING_SAVE_AREA` / `I386_FLOATING_SAVE_AREA` (112 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WOW64_FLOATING_SAVE_AREA {
    pub ControlWord: DWORD,
    pub StatusWord: DWORD,
    pub TagWord: DWORD,
    pub ErrorOffset: DWORD,
    pub ErrorSelector: DWORD,
    pub DataOffset: DWORD,
    pub DataSelector: DWORD,
    pub RegisterArea: [BYTE; 80],
    pub Cr0NpxState: DWORD,
}
const _: () = assert!(std::mem::size_of::<WOW64_FLOATING_SAVE_AREA>() == 112);

/// Windows `WOW64_CONTEXT` / `I386_CONTEXT` (716 bytes = `0x2CC`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WOW64_CONTEXT {
    pub ContextFlags: DWORD,
    pub Dr0: DWORD,
    pub Dr1: DWORD,
    pub Dr2: DWORD,
    pub Dr3: DWORD,
    pub Dr6: DWORD,
    pub Dr7: DWORD,
    pub FloatSave: WOW64_FLOATING_SAVE_AREA,
    pub SegGs: DWORD,
    pub SegFs: DWORD,
    pub SegEs: DWORD,
    pub SegDs: DWORD,
    pub Edi: DWORD,
    pub Esi: DWORD,
    pub Ebx: DWORD,
    pub Edx: DWORD,
    pub Ecx: DWORD,
    pub Eax: DWORD,
    pub Ebp: DWORD,
    pub Eip: DWORD,
    pub SegCs: DWORD,
    pub EFlags: DWORD,
    pub Esp: DWORD,
    pub SegSs: DWORD,
    pub ExtendedRegisters: [BYTE; 512],
}
const _: () = assert!(std::mem::size_of::<WOW64_CONTEXT>() == 0x2CC);
const _: () = assert!(std::mem::offset_of!(WOW64_CONTEXT, FloatSave) == 0x01C);
const _: () = assert!(std::mem::offset_of!(WOW64_CONTEXT, Edi) == 0x09C);
const _: () = assert!(std::mem::offset_of!(WOW64_CONTEXT, Ebp) == 0x0B4);
const _: () = assert!(std::mem::offset_of!(WOW64_CONTEXT, ExtendedRegisters) == 0x0CC);

/// Windows `EXCEPTION_POINTERS` (16 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EXCEPTION_POINTERS {
    pub ExceptionRecord: *mut crate::unwind::ExceptionRecord,
    pub ContextRecord: *mut crate::unwind::Context,
}
const _: () = assert!(std::mem::size_of::<EXCEPTION_POINTERS>() == 16);

impl WOW64_CONTEXT {
    pub fn default_wow64() -> Self {
        Self {
            ContextFlags: CONTEXT_I386_ALL,
            Dr0: 0,
            Dr1: 0,
            Dr2: 0,
            Dr3: 0,
            Dr6: 0,
            Dr7: 0,
            FloatSave: WOW64_FLOATING_SAVE_AREA {
                ControlWord: 0x027F,
                StatusWord: 0,
                TagWord: 0xFFFF,
                ErrorOffset: 0,
                ErrorSelector: 0,
                DataOffset: 0,
                DataSelector: 0,
                RegisterArea: [0u8; 80],
                Cr0NpxState: 0,
            },
            SegGs: DS32_DEFAULT,
            SegFs: FS32_DEFAULT,
            SegEs: DS32_DEFAULT,
            SegDs: DS32_DEFAULT,
            Edi: 0,
            Esi: 0,
            Ebx: 0,
            Edx: 0,
            Ecx: 0,
            Eax: 0,
            Ebp: 0,
            Eip: 0,
            SegCs: CS32_DEFAULT,
            EFlags: 0x0202,
            Esp: 0,
            SegSs: DS32_DEFAULT,
            ExtendedRegisters: [0u8; 512],
        }
    }
}

// ---------------------------------------------------------------------------
// Per-thread WoW64 context storage
// ---------------------------------------------------------------------------

static PROCESS_INITIALIZED: AtomicBool = AtomicBool::new(false);

fn thread_contexts() -> &'static Mutex<HashMap<u32, WOW64_CONTEXT>> {
    static MAP: OnceLock<Mutex<HashMap<u32, WOW64_CONTEXT>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn resolve_thread_tid(thread: HANDLE) -> Option<u32> {
    if thread.is_null() || thread == crate::handles::CURRENT_THREAD {
        return Some(crate::teb::thread_id());
    }
    crate::handles::get_as::<crate::thread::ThreadObj>(thread)
        .map(|t| t.tid.load(Ordering::Relaxed) as u32)
}

/// Convert an x64 `XMM_SAVE_AREA32` (512 bytes) into a legacy x87 `WOW64_FLOATING_SAVE_AREA`.
/// Ported from Wine `dlls/wow64cpu/cpu.c:fpux_to_fpu`.
pub(crate) fn fpux_to_fpu(fpu: &mut WOW64_FLOATING_SAVE_AREA, fpux: &[u8; 512]) {
    let rd16 = |off: usize| u16::from_le_bytes([fpux[off], fpux[off + 1]]);
    let rd32 = |off: usize| {
        u32::from_le_bytes([fpux[off], fpux[off + 1], fpux[off + 2], fpux[off + 3]])
    };
    let rd64 = |off: usize| {
        u64::from_le_bytes([
            fpux[off],
            fpux[off + 1],
            fpux[off + 2],
            fpux[off + 3],
            fpux[off + 4],
            fpux[off + 5],
            fpux[off + 6],
            fpux[off + 7],
        ])
    };

    let ctrl_word = rd16(0x00) as u32;
    let status_word = rd16(0x02) as u32;
    let tag_byte = fpux[0x04];
    let error_opcode = rd16(0x06) as u32;
    let error_offset = rd32(0x08);
    let error_selector = rd16(0x0C) as u32;
    let data_offset = rd32(0x10);
    let data_selector = rd16(0x14) as u32;

    fpu.ControlWord = ctrl_word;
    fpu.StatusWord = status_word;
    fpu.ErrorOffset = error_offset;
    fpu.ErrorSelector = error_selector | (error_opcode << 16);
    fpu.DataOffset = data_offset;
    fpu.DataSelector = data_selector;
    fpu.Cr0NpxState = status_word | 0xFFFF_0000;

    let stack_top = ((status_word >> 11) & 7) as usize;
    let mut tag_word = 0xFFFF_0000u32;
    for i in 0..8usize {
        let reg_off = 0x20 + i * 16;
        fpu.RegisterArea[10 * i..10 * i + 10].copy_from_slice(&fpux[reg_off..reg_off + 10]);
        let tag: u32 = if (tag_byte & (1 << i)) == 0 {
            3 // empty
        } else {
            let idx = i.wrapping_sub(stack_top) & 7;
            let phys_off = 0x20 + idx * 16;
            let low = rd64(phys_off);
            let high = rd64(phys_off + 8);
            let exp = high & 0x7FFF;
            if exp == 0x7FFF {
                2 // special (Inf/NaN)
            } else if exp == 0 {
                if low != 0 { 2 } else { 1 } // denormal vs zero
            } else if (low >> 63) != 0 {
                0 // valid
            } else {
                2 // unnormal
            }
        };
        tag_word |= tag << (2 * i);
    }
    fpu.TagWord = tag_word;
}

/// Convert a 64-bit `Context` to a 32-bit `WOW64_CONTEXT` for the requested flags.
/// Ported from Wine `dlls/wow64cpu/cpu.c:copy_context_64to32`.
pub(crate) fn copy_context_64to32(
    ctx32: &mut WOW64_CONTEXT,
    flags: u32,
    ctx64: &crate::unwind::Context,
) {
    ctx32.ContextFlags = flags;
    let mask = flags & !CONTEXT_I386;
    if (mask & (CONTEXT_I386_INTEGER & !CONTEXT_I386)) != 0 {
        ctx32.Eax = ctx64.gpr[crate::unwind::RAX] as u32;
        ctx32.Ebx = ctx64.gpr[crate::unwind::RBX] as u32;
        ctx32.Ecx = ctx64.gpr[crate::unwind::RCX] as u32;
        ctx32.Edx = ctx64.gpr[crate::unwind::RDX] as u32;
        ctx32.Esi = ctx64.gpr[crate::unwind::RSI] as u32;
        ctx32.Edi = ctx64.gpr[crate::unwind::RDI] as u32;
    }
    if (mask & (CONTEXT_I386_CONTROL & !CONTEXT_I386)) != 0 {
        ctx32.Esp = ctx64.gpr[crate::unwind::RSP] as u32;
        ctx32.Ebp = ctx64.gpr[crate::unwind::RBP] as u32;
        ctx32.Eip = ctx64.rip as u32;
        ctx32.EFlags = ctx64.eflags;
        ctx32.SegCs = ctx64.seg_cs as u32;
        ctx32.SegSs = ctx64.seg_ss as u32;
    }
    if (mask & (CONTEXT_I386_SEGMENTS & !CONTEXT_I386)) != 0 {
        ctx32.SegDs = ctx64.seg_ds as u32;
        ctx32.SegEs = ctx64.seg_es as u32;
        ctx32.SegFs = FS32_DEFAULT;
        ctx32.SegGs = DS64_DEFAULT as u32;
    }
    if (mask & (CONTEXT_I386_DEBUG_REGISTERS & !CONTEXT_I386)) != 0 {
        ctx32.Dr0 = ctx64.dr[0] as u32;
        ctx32.Dr1 = ctx64.dr[1] as u32;
        ctx32.Dr2 = ctx64.dr[2] as u32;
        ctx32.Dr3 = ctx64.dr[3] as u32;
        ctx32.Dr6 = ctx64.dr[4] as u32;
        ctx32.Dr7 = ctx64.dr[5] as u32;
    }
    if (mask & (CONTEXT_I386_FLOATING_POINT & !CONTEXT_I386)) != 0 {
        fpux_to_fpu(&mut ctx32.FloatSave, &ctx64.flt_save);
    }
    if (mask & (CONTEXT_I386_EXTENDED_REGISTERS & !CONTEXT_I386)) != 0 {
        ctx32.ExtendedRegisters.copy_from_slice(&ctx64.flt_save);
    }
}

fn copy_masked_wow64_context(dst: &mut WOW64_CONTEXT, src: &WOW64_CONTEXT, flags: u32) {
    let mask = flags & !CONTEXT_I386;
    if (mask & 0x0001) != 0 {
        dst.Ebp = src.Ebp;
        dst.Eip = src.Eip;
        dst.SegCs = src.SegCs;
        dst.EFlags = src.EFlags;
        dst.Esp = src.Esp;
        dst.SegSs = src.SegSs;
    }
    if (mask & 0x0002) != 0 {
        dst.Edi = src.Edi;
        dst.Esi = src.Esi;
        dst.Ebx = src.Ebx;
        dst.Edx = src.Edx;
        dst.Ecx = src.Ecx;
        dst.Eax = src.Eax;
    }
    if (mask & 0x0004) != 0 {
        dst.SegGs = src.SegGs;
        dst.SegFs = src.SegFs;
        dst.SegEs = src.SegEs;
        dst.SegDs = src.SegDs;
    }
    if (mask & 0x0008) != 0 {
        dst.FloatSave = src.FloatSave;
    }
    if (mask & 0x0010) != 0 {
        dst.Dr0 = src.Dr0;
        dst.Dr1 = src.Dr1;
        dst.Dr2 = src.Dr2;
        dst.Dr3 = src.Dr3;
        dst.Dr6 = src.Dr6;
        dst.Dr7 = src.Dr7;
    }
    if (mask & 0x0020) != 0 {
        dst.ExtendedRegisters = src.ExtendedRegisters;
    }
}

// ---------------------------------------------------------------------------
// Win64 Exports (BTCpu* and legacy Cpu* aliases)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BTCpuProcessInit() -> NTSTATUS {
    PROCESS_INITIALIZED.store(true, Ordering::Release);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn CpuProcessInit() -> NTSTATUS {
    BTCpuProcessInit()
}

pub unsafe extern "win64" fn BTCpuThreadInit() -> NTSTATUS {
    let tid = crate::teb::thread_id();
    thread_contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(tid)
        .or_insert_with(WOW64_CONTEXT::default_wow64);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn CpuThreadInit() -> NTSTATUS {
    BTCpuThreadInit()
}

pub unsafe extern "win64" fn BTCpuProcessTerm(_handle: HANDLE, _is_post: BOOL, _status: NTSTATUS) {
    PROCESS_INITIALIZED.store(false, Ordering::Release);
}

pub unsafe extern "win64" fn CpuProcessTerm(handle: HANDLE, is_post: BOOL, status: NTSTATUS) {
    BTCpuProcessTerm(handle, is_post, status);
}

pub unsafe extern "win64" fn BTCpuThreadTerm(handle: HANDLE, _exit_code: LONG) {
    if let Some(tid) = resolve_thread_tid(handle) {
        thread_contexts()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&tid);
    }
}

pub unsafe extern "win64" fn CpuThreadTerm(handle: HANDLE, exit_code: LONG) {
    BTCpuThreadTerm(handle, exit_code);
}

pub unsafe extern "win64" fn BTCpuSimulate() {
    // Native 64-bit host runtime does not perform a hardware 32-bit compatibility
    // mode transition (`ljmp`/`iretq`); ensure the current thread context exists.
    let _ = BTCpuThreadInit();
}

pub unsafe extern "win64" fn CpuSimulate() {
    BTCpuSimulate();
}

pub unsafe extern "win64" fn BTCpuGetBopCode() -> *const c_void {
    BOP_THUNK_TEMPLATE.as_ptr() as *const c_void
}

// Wine 12.0-rc2 dlls/wow64cpu/cpu.c exposes a distinct executable
// 32-to-64 Unix-call transition. There is no Unix-call engine or mapped
// 32-bit transition in this native AMD64 process. Never hand out a BOP
// template as executable code or point guests at a host function.
pub unsafe extern "win64" fn __wine_get_unix_opcode() -> *const c_void {
    if PROCESS_INITIALIZED.load(Ordering::Acquire) {
        log::debug!("WoW64 context storage is active without a Unix-call transition");
    } else {
        log::debug!("WoW64 CPU is not initialized");
    }
    std::ptr::null()
}

pub unsafe extern "win64" fn BTCpuIsProcessorFeaturePresent(feature: UINT) -> BOOLEAN {
    crate::ntdll::RtlIsProcessorFeaturePresent(feature)
}

pub unsafe extern "win64" fn BTCpuGetContext(
    thread: HANDLE,
    _process: HANDLE,
    _unknown: LPVOID,
    ctx: *mut WOW64_CONTEXT,
) -> NTSTATUS {
    if ctx.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(tid) = resolve_thread_tid(thread) else {
        return STATUS_INVALID_HANDLE;
    };
    let mut out = std::ptr::read_unaligned(ctx);
    let flags = out.ContextFlags;
    let map = thread_contexts().lock().unwrap_or_else(|e| e.into_inner());
    let stored = map
        .get(&tid)
        .copied()
        .unwrap_or_else(WOW64_CONTEXT::default_wow64);
    drop(map);
    copy_masked_wow64_context(&mut out, &stored, flags);
    out.ContextFlags = flags;
    std::ptr::write_unaligned(ctx, out);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn CpuGetContext(
    thread: HANDLE,
    process: HANDLE,
    unknown: LPVOID,
    ctx: *mut WOW64_CONTEXT,
) -> NTSTATUS {
    BTCpuGetContext(thread, process, unknown, ctx)
}

pub unsafe extern "win64" fn BTCpuSetContext(
    thread: HANDLE,
    _process: HANDLE,
    _unknown: LPVOID,
    ctx: *const WOW64_CONTEXT,
) -> NTSTATUS {
    if ctx.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(tid) = resolve_thread_tid(thread) else {
        return STATUS_INVALID_HANDLE;
    };
    let src = std::ptr::read_unaligned(ctx);
    let flags = src.ContextFlags;
    let mut map = thread_contexts().lock().unwrap_or_else(|e| e.into_inner());
    let entry = map
        .entry(tid)
        .or_insert_with(WOW64_CONTEXT::default_wow64);
    copy_masked_wow64_context(entry, &src, flags);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn CpuSetContext(
    thread: HANDLE,
    process: HANDLE,
    unknown: LPVOID,
    ctx: *const WOW64_CONTEXT,
) -> NTSTATUS {
    BTCpuSetContext(thread, process, unknown, ctx)
}

pub unsafe extern "win64" fn BTCpuResetToConsistentState(
    ptrs: *mut EXCEPTION_POINTERS,
) -> NTSTATUS {
    if ptrs.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let ep = std::ptr::read_unaligned(ptrs);
    if ep.ContextRecord.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut ctx64 = std::ptr::read_unaligned(ep.ContextRecord);
    if ctx64.seg_cs == CS64_DEFAULT {
        return STATUS_SUCCESS;
    }
    let mut wow_ctx = WOW64_CONTEXT::default_wow64();
    copy_context_64to32(&mut wow_ctx, CONTEXT_I386_ALL, &ctx64);
    wow_ctx.EFlags &= !(0x100 | 0x4_0000);
    let _ = BTCpuSetContext(
        crate::handles::CURRENT_THREAD,
        crate::handles::CURRENT_PROCESS,
        std::ptr::null_mut(),
        &wow_ctx,
    );
    ctx64.seg_cs = CS64_DEFAULT;
    ctx64.seg_ss = DS64_DEFAULT;
    std::ptr::write_unaligned(ep.ContextRecord, ctx64);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn CpuResetToConsistentState(
    ptrs: *mut EXCEPTION_POINTERS,
) -> NTSTATUS {
    BTCpuResetToConsistentState(ptrs)
}

pub unsafe extern "win64" fn BTCpuFlushInstructionCache2(addr: LPCVOID, size: SIZE_T) {
    let _ = crate::kernel32::memory::FlushInstructionCache(
        crate::handles::CURRENT_PROCESS,
        addr,
        size,
    );
}

pub unsafe extern "win64" fn CpuFlushInstructionCache(addr: LPCVOID, size: SIZE_T) {
    BTCpuFlushInstructionCache2(addr, size);
}

pub unsafe extern "win64" fn BTCpuSuspendLocalThread(
    thread: HANDLE,
    _process: HANDLE,
    _unknown: ULONG,
    prev_count: *mut ULONG,
) -> NTSTATUS {
    let prev = crate::kernel32::threads::SuspendThread(thread);
    if prev == u32::MAX {
        return STATUS_INVALID_HANDLE;
    }
    if !prev_count.is_null() {
        std::ptr::write_unaligned(prev_count, prev);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn CpuSuspendLocalThread(
    thread: HANDLE,
    process: HANDLE,
    unknown: ULONG,
    prev_count: *mut ULONG,
) -> NTSTATUS {
    BTCpuSuspendLocalThread(thread, process, unknown, prev_count)
}

pub unsafe extern "win64" fn BTCpuTurboThunkControl(enable: ULONG) -> NTSTATUS {
    if enable != 0 {
        STATUS_NOT_SUPPORTED
    } else {
        STATUS_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wow64cpu_context_roundtrip_and_reset() {
        unsafe {
            assert_eq!(CpuProcessInit(), STATUS_SUCCESS);
            assert_eq!(CpuThreadInit(), STATUS_SUCCESS);
            assert_eq!(BTCpuTurboThunkControl(0), STATUS_SUCCESS);
            assert_eq!(BTCpuTurboThunkControl(1), STATUS_NOT_SUPPORTED);
            assert!(!BTCpuGetBopCode().is_null());
            assert!(__wine_get_unix_opcode().is_null());

            let mut set_ctx = WOW64_CONTEXT::default_wow64();
            set_ctx.ContextFlags = CONTEXT_I386_INTEGER | CONTEXT_I386_CONTROL;
            set_ctx.Eax = 0x1122_3344;
            set_ctx.Ebx = 0x5566_7788;
            set_ctx.Eip = 0x0040_1000;
            set_ctx.Esp = 0x0019_FF00;
            assert_eq!(
                BTCpuSetContext(
                    crate::handles::CURRENT_THREAD,
                    crate::handles::CURRENT_PROCESS,
                    std::ptr::null_mut(),
                    &set_ctx,
                ),
                STATUS_SUCCESS
            );

            let mut got_ctx: WOW64_CONTEXT = std::mem::zeroed();
            got_ctx.ContextFlags = CONTEXT_I386_INTEGER | CONTEXT_I386_CONTROL;
            assert_eq!(
                CpuGetContext(
                    crate::handles::CURRENT_THREAD,
                    crate::handles::CURRENT_PROCESS,
                    std::ptr::null_mut(),
                    &mut got_ctx,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(got_ctx.Eax, 0x1122_3344);
            assert_eq!(got_ctx.Ebx, 0x5566_7788);
            assert_eq!(got_ctx.Eip, 0x0040_1000);
            assert_eq!(got_ctx.Esp, 0x0019_FF00);

            // Reset from simulated 32-bit exception context
            let mut ctx64 = crate::unwind::Context::zeroed();
            ctx64.seg_cs = CS32_DEFAULT as u16;
            ctx64.gpr[crate::unwind::RAX] = 0xDEAD_BEEF;
            ctx64.rip = 0x0040_2222;
            ctx64.eflags = 0x0004_0302; // includes TF (0x100) and AC (0x40000)
            let mut ep = EXCEPTION_POINTERS {
                ExceptionRecord: std::ptr::null_mut(),
                ContextRecord: &mut ctx64,
            };
            assert_eq!(CpuResetToConsistentState(&mut ep), STATUS_SUCCESS);
            assert_eq!(ctx64.seg_cs, CS64_DEFAULT);

            let mut after_reset: WOW64_CONTEXT = std::mem::zeroed();
            after_reset.ContextFlags = CONTEXT_I386_ALL;
            assert_eq!(
                BTCpuGetContext(
                    crate::handles::CURRENT_THREAD,
                    crate::handles::CURRENT_PROCESS,
                    std::ptr::null_mut(),
                    &mut after_reset,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(after_reset.Eax, 0xDEAD_BEEF);
            assert_eq!(after_reset.Eip, 0x0040_2222);
            assert_eq!(after_reset.EFlags & (0x100 | 0x4_0000), 0);

            // Null checks
            assert_eq!(
                BTCpuGetContext(
                    crate::handles::CURRENT_THREAD,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                BTCpuResetToConsistentState(std::ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
            CpuFlushInstructionCache(std::ptr::null(), 0);
            CpuSimulate();
        }
    }

    #[test]
    fn wow64cpu_exports_present() {
        for sym in [
            "CpuProcessInit",
            "CpuThreadInit",
            "CpuSimulate",
            "CpuResetToConsistentState",
            "CpuGetContext",
            "CpuSetContext",
            "CpuFlushInstructionCache",
            "CpuSuspendLocalThread",
            "BTCpuProcessInit",
            "BTCpuThreadInit",
            "BTCpuSimulate",
            "BTCpuGetContext",
            "BTCpuSetContext",
            "BTCpuGetBopCode",
            "__wine_get_unix_opcode",
            "BTCpuIsProcessorFeaturePresent",
            "BTCpuResetToConsistentState",
            "BTCpuTurboThunkControl",
            "TurboDispatchJumpAddressStart",
            "TurboDispatchJumpAddressEnd",
        ] {
            assert!(
                crate::lookup("wow64cpu.dll", sym).is_some(),
                "missing export wow64cpu.dll!{sym}"
            );
        }
    }
}
