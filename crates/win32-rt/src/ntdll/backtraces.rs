//! Process stack backtrace snapshots for `RtlQueryProcessBackTraceInformation`.
//!
//! Wine 12.0-rc2 `dlls/ntdll/ntdll.spec` (`@ stub RtlQueryProcessBackTraceInformation`)
//! and `include/winternl.h` (`PDI_BACKTRACE`, `DEBUG_BUFFER.BackTraceInformation`)
//! identify the export and debug-buffer slot. The Win64 ABI and structure
//! layouts (`RTL_DEBUG_INFORMATION.BackTraces` at offset `0x68`,
//! `RTL_QUERY_PROCESS_BACKTRACES = 0x02`, `RTL_PROCESS_BACKTRACES` header
//! `0x18` bytes, and `RTL_PROCESS_BACKTRACE_INFORMATION` `0x110` bytes with
//! `PVOID BackTrace[32]`) follow System Informer PHNT (`ntrtl.h`, `ntexapi.h`)
//! and Windows x64 PDB type layouts.
//!
//! Only verified guest Win64 code frames (loaded guest PE images or registered
//! dynamic function tables, without invoking callbacks) are recorded. Host
//! addresses are never stored or published. Backtraces are collected from live
//! RTL stack tracing (`RtlWalkFrameChain` and `RtlGetCallersAddress`).

use super::module_snapshot::{lookup_view, publish_backtraces};
use super::{STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY};
use crate::kernel32::process::GetCurrentProcessId;
use crate::types::NTSTATUS;
use crate::unwind::{in_pe_image, lookup_function_entry_no_callbacks};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::{Mutex, MutexGuard, OnceLock};

const PAGE: usize = 0x1000;
const MAX_STACK_DEPTH: usize = 32;
const MAX_STORED_TRACES: usize = 4096;

/// `RTL_PROCESS_BACKTRACE_INFORMATION` (Win64: `0x110` = 272 bytes, zero padding).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcessBackTraceInfo {
    symbolic_back_trace: usize,
    trace_count: u32,
    index: u16,
    depth: u16,
    back_trace: [usize; MAX_STACK_DEPTH],
}

/// `RTL_PROCESS_BACKTRACES` header preceding `BackTraces[]`
/// (Win64: `0x18` = 24 bytes; header + 1 entry = `0x128` bytes, zero padding).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcessBackTracesHeader {
    committed_memory: usize,
    reserved_memory: usize,
    number_of_back_trace_lookups: u32,
    number_of_back_traces: u32,
}

const HEADER_BYTES: usize = size_of::<ProcessBackTracesHeader>();
const ENTRY_BYTES: usize = size_of::<ProcessBackTraceInfo>();
const RESERVED_MEMORY: usize =
    ((HEADER_BYTES + MAX_STORED_TRACES * ENTRY_BYTES) + (PAGE - 1)) & !(PAGE - 1);

const _: () = {
    assert!(size_of::<usize>() == 8);
    assert!(HEADER_BYTES == 0x18);
    assert!(offset_of!(ProcessBackTracesHeader, committed_memory) == 0x00);
    assert!(offset_of!(ProcessBackTracesHeader, reserved_memory) == 0x08);
    assert!(offset_of!(ProcessBackTracesHeader, number_of_back_trace_lookups) == 0x10);
    assert!(offset_of!(ProcessBackTracesHeader, number_of_back_traces) == 0x14);
    assert!(ENTRY_BYTES == 0x110);
    assert!(offset_of!(ProcessBackTraceInfo, symbolic_back_trace) == 0x00);
    assert!(offset_of!(ProcessBackTraceInfo, trace_count) == 0x08);
    assert!(offset_of!(ProcessBackTraceInfo, index) == 0x0c);
    assert!(offset_of!(ProcessBackTraceInfo, depth) == 0x0e);
    assert!(offset_of!(ProcessBackTraceInfo, back_trace) == 0x10);
    assert!(HEADER_BYTES + ENTRY_BYTES == 0x128);
    assert!(MAX_STORED_TRACES <= u16::MAX as usize);
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TraceKey {
    depth: u16,
    frames: [usize; MAX_STACK_DEPTH],
}

struct BackTraceDatabase {
    entries: Vec<ProcessBackTraceInfo>,
    index_by_key: HashMap<TraceKey, usize>,
    lookups: u32,
}

impl BackTraceDatabase {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            index_by_key: HashMap::new(),
            lookups: 0,
        }
    }

    fn committed_memory(&self) -> usize {
        if self.entries.is_empty() {
            0
        } else {
            let raw = HEADER_BYTES + self.entries.len() * ENTRY_BYTES;
            (raw + (PAGE - 1)) & !(PAGE - 1)
        }
    }

    fn record_key(&mut self, key: TraceKey) -> u16 {
        self.lookups = self.lookups.saturating_add(1);
        if let Some(&slot) = self.index_by_key.get(&key) {
            let entry = &mut self.entries[slot];
            entry.trace_count = entry.trace_count.saturating_add(1);
            return entry.index;
        }
        if self.entries.len() >= MAX_STORED_TRACES {
            return 0;
        }
        let slot = self.entries.len();
        let index = (slot + 1) as u16;
        self.entries.push(ProcessBackTraceInfo {
            symbolic_back_trace: 0,
            trace_count: 1,
            index,
            depth: key.depth,
            back_trace: key.frames,
        });
        self.index_by_key.insert(key, slot);
        index
    }

    fn snapshot(&self) -> Result<(ProcessBackTracesHeader, Vec<ProcessBackTraceInfo>), NTSTATUS> {
        let mut rows = Vec::new();
        if rows.try_reserve_exact(self.entries.len()).is_err() {
            return Err(STATUS_NO_MEMORY);
        }
        rows.extend_from_slice(&self.entries);
        let Ok(count) = u32::try_from(rows.len()) else {
            return Err(STATUS_NO_MEMORY);
        };
        let header = ProcessBackTracesHeader {
            committed_memory: self.committed_memory(),
            reserved_memory: RESERVED_MEMORY,
            number_of_back_trace_lookups: self.lookups,
            number_of_back_traces: count,
        };
        Ok((header, rows))
    }
}

fn database() -> MutexGuard<'static, BackTraceDatabase> {
    static DB: OnceLock<Mutex<BackTraceDatabase>> = OnceLock::new();
    DB.get_or_init(|| Mutex::new(BackTraceDatabase::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn is_guest_frame(pc: u64) -> bool {
    pc >= 0x10000
        && (in_pe_image(pc)
            || lookup_function_entry_no_callbacks(pc).is_some()
            || lookup_function_entry_no_callbacks(pc - 1).is_some())
}

/// Record a verified guest-only stack backtrace in the current process stack
/// trace database. Non-guest/host addresses terminate the prefix before
/// insertion so host pointers can never enter the database. Returns the
/// 1-based `USHORT` trace index, or `0` if empty or full.
pub(crate) fn record_guest_backtrace(frames: &[u64]) -> u16 {
    let mut stored = [0usize; MAX_STACK_DEPTH];
    let mut depth = 0usize;
    for &pc in frames.iter().take(MAX_STACK_DEPTH) {
        if !is_guest_frame(pc) {
            break;
        }
        stored[depth] = pc as usize;
        depth += 1;
    }
    if depth == 0 {
        return 0;
    }
    let key = TraceKey {
        depth: depth as u16,
        frames: stored,
    };
    database().record_key(key)
}

/// Publish an `RTL_PROCESS_BACKTRACES` snapshot of captured guest stack
/// backtraces into an `RtlCreateQueryDebugBuffer` view
/// (`RTL_DEBUG_INFORMATION.BackTraces` at offset `0x68`).
pub unsafe extern "win64" fn RtlQueryProcessBackTraceInformation(buffer: *mut c_void) -> NTSTATUS {
    if buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let base = buffer as usize;
    let Some(owner) = lookup_view(base) else {
        return STATUS_INVALID_PARAMETER;
    };
    // Do not hold the debug buffer registry lock while snapshotting traces.
    let (header, rows) = match database().snapshot() {
        Ok(snap) => snap,
        Err(status) => return status,
    };
    let Some(array_bytes) = rows.len().checked_mul(ENTRY_BYTES) else {
        return STATUS_NO_MEMORY;
    };
    let Some(bytes) = HEADER_BYTES.checked_add(array_bytes) else {
        return STATUS_NO_MEMORY;
    };
    let pid = GetCurrentProcessId() as usize;
    publish_backtraces(base, owner, pid, bytes, |out| {
        out.cast::<ProcessBackTracesHeader>()
            .write_unaligned(header);
        if array_bytes > 0 {
            ptr::copy_nonoverlapping(
                rows.as_ptr().cast::<u8>(),
                out.add(HEADER_BYTES),
                array_bytes,
            );
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory;
    use crate::ntdll::frames::guest_backtrace;
    use crate::ntdll::module_snapshot::{
        RtlCreateQueryDebugBuffer, RtlDestroyQueryDebugBuffer, RtlQueryProcessDebugInformation,
        PDI_BACKTRACES,
    };
    use crate::ntdll::{
        STATUS_ACCESS_VIOLATION, STATUS_INVALID_CID, STATUS_NOT_SUPPORTED, STATUS_SUCCESS,
    };
    use crate::types::HANDLE;
    use crate::unwind::{Context, RtlAddFunctionTable, RtlDeleteFunctionTable, RSP};
    use pe_image::RuntimeFunction;
    use std::ptr::null_mut;

    const DEBUG_INFO_SIZE: usize = 0xd0;
    const OFF_CLIENT: usize = 0x08;
    const OFF_PID: usize = 0x30;
    const OFF_FLAGS: usize = 0x40;
    const OFF_FREE: usize = 0x48;
    const OFF_COMMITTED: usize = 0x50;
    const OFF_RESERVED: usize = 0x58;
    const OFF_MODULES: usize = 0x60;
    const OFF_BACKTRACES: usize = 0x68;
    const OFF_HEAPS: usize = 0x70;
    const OFF_LOCKS: usize = 0x78;

    fn test_guard() -> MutexGuard<'static, ()> {
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn reset_db() {
        let mut db = database();
        db.entries.clear();
        db.index_by_key.clear();
        db.lookups = 0;
    }

    struct FunctionTableGuard(*const RuntimeFunction);
    impl Drop for FunctionTableGuard {
        fn drop(&mut self) {
            assert_eq!(unsafe { RtlDeleteFunctionTable(self.0) }, 1);
        }
    }

    unsafe fn rd_usize(base: *mut c_void, off: usize) -> usize {
        (base as *const u8)
            .add(off)
            .cast::<usize>()
            .read_unaligned()
    }

    unsafe fn rd_u32(base: *mut c_void, off: usize) -> u32 {
        (base as *const u8).add(off).cast::<u32>().read_unaligned()
    }

    unsafe fn wr_usize(base: *mut c_void, off: usize, val: usize) {
        (base as *mut u8)
            .add(off)
            .cast::<usize>()
            .write_unaligned(val);
    }

    unsafe fn read_backtraces_header(view: *mut c_void) -> ProcessBackTracesHeader {
        let ptr = rd_usize(view, OFF_BACKTRACES) as *const ProcessBackTracesHeader;
        assert_eq!(ptr as usize, view as usize + DEBUG_INFO_SIZE);
        ptr.read_unaligned()
    }

    unsafe fn read_backtrace_row(view: *mut c_void, index: usize) -> ProcessBackTraceInfo {
        let base = rd_usize(view, OFF_BACKTRACES) + HEADER_BYTES;
        (base as *const ProcessBackTraceInfo)
            .add(index)
            .read_unaligned()
    }

    #[test]
    fn backtrace_export_has_win64_signature_and_address() {
        let query: unsafe extern "win64" fn(*mut c_void) -> NTSTATUS =
            RtlQueryProcessBackTraceInformation;
        assert_eq!(
            crate::lookup("ntdll.dll", "RtlQueryProcessBackTraceInformation"),
            Some(query as *const ())
        );
    }

    #[test]
    fn empty_and_invalid_buffer_paths_preserve_last_error_and_memory() {
        let _guard = test_guard();
        reset_db();
        unsafe {
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0x3141_5926);

            assert_eq!(
                RtlQueryProcessBackTraceInformation(null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let mut canary = [0x5au8; 512];
            assert_eq!(
                RtlQueryProcessBackTraceInformation(canary.as_mut_ptr().cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(canary, [0x5a; 512]);

            let view = RtlCreateQueryDebugBuffer(0, 0);
            assert!(!view.is_null());
            let pid = GetCurrentProcessId() as usize;

            assert_eq!(
                RtlQueryProcessBackTraceInformation(view.byte_add(1)),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(rd_usize(view, OFF_BACKTRACES), 0);

            assert_eq!(RtlQueryProcessBackTraceInformation(view), STATUS_SUCCESS);
            assert_eq!(rd_usize(view, OFF_PID), pid);
            assert_eq!(rd_u32(view, OFF_FLAGS), PDI_BACKTRACES);
            assert_eq!(rd_usize(view, OFF_FREE), DEBUG_INFO_SIZE + HEADER_BYTES);
            assert_eq!(rd_usize(view, OFF_MODULES), 0);
            assert_eq!(
                rd_usize(view, OFF_BACKTRACES),
                view as usize + DEBUG_INFO_SIZE
            );
            assert_eq!(rd_usize(view, OFF_HEAPS), 0);
            assert_eq!(rd_usize(view, OFF_LOCKS), 0);

            let hdr = read_backtraces_header(view);
            assert_eq!(
                hdr,
                ProcessBackTracesHeader {
                    committed_memory: 0,
                    reserved_memory: RESERVED_MEMORY,
                    number_of_back_trace_lookups: 0,
                    number_of_back_traces: 0,
                }
            );

            for bad_pid in [pid ^ 1, pid | (1usize << 32), usize::MAX] {
                assert_eq!(
                    RtlQueryProcessDebugInformation(bad_pid as HANDLE, PDI_BACKTRACES, view),
                    STATUS_INVALID_CID
                );
            }
            assert_eq!(
                RtlQueryProcessDebugInformation(pid as HANDLE, PDI_BACKTRACES | 0x01, view),
                STATUS_NOT_SUPPORTED
            );

            assert_eq!(RtlDestroyQueryDebugBuffer(view), STATUS_SUCCESS);
            assert_eq!(
                RtlQueryProcessBackTraceInformation(view),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlQueryProcessDebugInformation(pid as HANDLE, PDI_BACKTRACES, view),
                STATUS_INVALID_PARAMETER
            );

            let observed = crate::teb::last_error();
            crate::teb::set_last_error(saved);
            assert_eq!(observed, 0x3141_5926);
        }
    }

    #[test]
    fn guest_frame_filtering_dedup_clamping_and_pdi_dispatch() {
        let _guard = test_guard();
        reset_db();

        // Synthetic guest code region with valid Win64 unwind metadata
        // (4-byte prologue allocating 32 bytes at each level).
        let mut image = [0x90u8; 256];
        image[192..198].copy_from_slice(&[1, 4, 1, 0, 4, 0x32]);
        let base = image.as_ptr() as u64;
        let function = RuntimeFunction {
            begin_rva: 0,
            end_rva: 160,
            unwind_rva: 192,
        };
        let mut stack = [0u8; 160];
        stack[33..41].copy_from_slice(&(base + 21).to_le_bytes());
        stack[73..81].copy_from_slice(&(base + 31).to_le_bytes());
        let mut ctx = Context::zeroed();
        ctx.rip = base + 11;
        ctx.gpr[RSP] = stack.as_ptr() as u64 + 1;

        unsafe {
            assert_eq!(RtlAddFunctionTable(&function, 1, base), 1);
            let _reg = FunctionTableGuard(&function);

            // Host pointers and invalid addresses must never enter the database.
            let host_pc = RtlQueryProcessBackTraceInformation as *const () as u64;
            assert_eq!(record_guest_backtrace(&[]), 0);
            assert_eq!(record_guest_backtrace(&[0, 0x1000, host_pc]), 0);
            assert_eq!(record_guest_backtrace(&[host_pc, base + 11]), 0);

            // Walk real checked guest frames and record them twice (dedup).
            let walked = guest_backtrace(&ctx, 16);
            assert_eq!(walked, [base + 11, base + 21, base + 31]);
            assert_eq!(record_guest_backtrace(&walked), 1);
            assert_eq!(record_guest_backtrace(&walked), 1);

            // Mixed prefix stops at the first non-guest/host frame.
            assert_eq!(
                record_guest_backtrace(&[base + 15, base + 25, host_pc, base + 35]),
                2
            );

            // Depth is clamped at MAX_STACK_DEPTH (32).
            let deep: Vec<u64> = (0..40).map(|i| base + 1 + i * 2).collect();
            assert_eq!(record_guest_backtrace(&deep), 3);

            let view = RtlCreateQueryDebugBuffer(0, 0);
            assert!(!view.is_null());
            let pid = GetCurrentProcessId() as usize;
            assert_eq!(
                RtlQueryProcessDebugInformation(pid as HANDLE, PDI_BACKTRACES, view),
                STATUS_SUCCESS
            );
            assert_eq!(
                rd_usize(view, OFF_FREE),
                DEBUG_INFO_SIZE + HEADER_BYTES + 3 * ENTRY_BYTES
            );

            let hdr = read_backtraces_header(view);
            assert_eq!(hdr.committed_memory, PAGE);
            assert_eq!(hdr.reserved_memory, RESERVED_MEMORY);
            assert_eq!(hdr.number_of_back_trace_lookups, 4);
            assert_eq!(hdr.number_of_back_traces, 3);

            let row0 = read_backtrace_row(view, 0);
            assert_eq!(row0.symbolic_back_trace, 0);
            assert_eq!((row0.trace_count, row0.index, row0.depth), (2, 1, 3));
            assert_eq!(
                row0.back_trace[..3],
                [
                    (base + 11) as usize,
                    (base + 21) as usize,
                    (base + 31) as usize
                ]
            );
            assert_eq!(row0.back_trace[3..], [0usize; MAX_STACK_DEPTH - 3]);

            let row1 = read_backtrace_row(view, 1);
            assert_eq!((row1.trace_count, row1.index, row1.depth), (1, 2, 2));
            assert_eq!(
                row1.back_trace[..2],
                [(base + 15) as usize, (base + 25) as usize]
            );
            assert_eq!(row1.back_trace[2..], [0usize; MAX_STACK_DEPTH - 2]);

            let row2 = read_backtrace_row(view, 2);
            assert_eq!((row2.trace_count, row2.index, row2.depth), (1, 3, 32));
            for (i, &pc) in row2.back_trace.iter().enumerate() {
                assert_eq!(pc, (base + 1 + (i as u64) * 2) as usize);
            }

            assert_eq!(RtlDestroyQueryDebugBuffer(view), STATUS_SUCCESS);
        }
        reset_db();
    }

    #[test]
    fn small_buffer_forged_header_protection_and_stale_mapping_safety() {
        let _guard = test_guard();
        reset_db();

        let mut image = [0x90u8; 256];
        image[192..196].copy_from_slice(&[1, 0, 0, 0]);
        let base = image.as_ptr() as u64;
        let function = RuntimeFunction {
            begin_rva: 0,
            end_rva: 160,
            unwind_rva: 192,
        };

        unsafe {
            assert_eq!(RtlAddFunctionTable(&function, 1, base), 1);
            let _reg = FunctionTableGuard(&function);

            let small = RtlCreateQueryDebugBuffer(1, 0);
            let big = RtlCreateQueryDebugBuffer(0, 0);
            assert!(!small.is_null() && !big.is_null());

            // 1 trace fits inside a 4096-byte buffer.
            assert_eq!(record_guest_backtrace(&[base + 1]), 1);
            assert_eq!(RtlQueryProcessBackTraceInformation(small), STATUS_SUCCESS);
            let saved_small_free = rd_usize(small, OFF_FREE);
            assert_eq!(read_backtraces_header(small).number_of_back_traces, 1);

            // 16 traces need 0xd0 + 0x18 + 16 * 0x110 = 4584 bytes > 4096.
            for i in 2..=16u64 {
                assert_eq!(record_guest_backtrace(&[base + i]), i as u16);
            }
            assert_eq!(RtlQueryProcessBackTraceInformation(small), STATUS_NO_MEMORY);
            assert_eq!(rd_usize(small, OFF_FREE), saved_small_free);
            assert_eq!(read_backtraces_header(small).number_of_back_traces, 1);

            // Forged descriptor fields on `big` are ignored and overwritten cleanly.
            let mut canary = [0xabu8; 64];
            wr_usize(big, OFF_CLIENT, small as usize);
            wr_usize(big, OFF_BACKTRACES, canary.as_mut_ptr() as usize);
            wr_usize(big, OFF_RESERVED, usize::MAX);
            assert_eq!(RtlQueryProcessBackTraceInformation(big), STATUS_SUCCESS);
            assert_eq!(canary, [0xab; 64]);
            assert_eq!(rd_usize(big, OFF_CLIENT), big as usize);
            assert_eq!(rd_usize(big, OFF_COMMITTED), 2 * PAGE);
            assert_eq!(
                rd_usize(big, OFF_FREE),
                DEBUG_INFO_SIZE + HEADER_BYTES + 16 * ENTRY_BYTES
            );
            let hdr = read_backtraces_header(big);
            assert_eq!(hdr.committed_memory, 2 * PAGE);
            assert_eq!(hdr.number_of_back_traces, 16);
            assert_eq!(hdr.number_of_back_trace_lookups, 16);
            for i in 0..16usize {
                let row = read_backtrace_row(big, i);
                assert_eq!(
                    (row.index, row.depth, row.trace_count),
                    ((i + 1) as u16, 1, 1)
                );
                assert_eq!(row.back_trace[0], (base + (i as u64) + 1) as usize);
            }

            // Read-only descriptor denies writes cleanly.
            memory::virtual_alloc(
                big as usize,
                PAGE,
                memory::MEM_COMMIT,
                memory::PAGE_READONLY,
            )
            .unwrap();
            assert_eq!(
                RtlQueryProcessBackTraceInformation(big),
                STATUS_ACCESS_VIOLATION
            );
            memory::virtual_alloc(
                big as usize,
                PAGE,
                memory::MEM_COMMIT,
                memory::PAGE_READWRITE,
            )
            .unwrap();
            assert_eq!(RtlQueryProcessBackTraceInformation(big), STATUS_SUCCESS);

            // Stale reservation reused at the same address cannot be overwritten.
            let stale_base = big as usize;
            let stale_size = rd_usize(big, OFF_RESERVED);
            memory::virtual_free(stale_base, 0, memory::MEM_RELEASE).unwrap();
            assert_eq!(
                memory::virtual_alloc(
                    stale_base,
                    stale_size,
                    memory::MEM_RESERVE,
                    memory::PAGE_READWRITE
                ),
                Ok(stale_base)
            );
            memory::virtual_alloc(stale_base, PAGE, memory::MEM_COMMIT, memory::PAGE_READWRITE)
                .unwrap();
            let marker = [0x6du8; 512];
            big.cast::<[u8; 512]>().write_unaligned(marker);
            assert_eq!(
                RtlQueryProcessBackTraceInformation(big),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(big.cast::<[u8; 512]>().read_unaligned(), marker);
            assert_eq!(RtlDestroyQueryDebugBuffer(big), STATUS_INVALID_PARAMETER);
            assert_eq!(
                RtlQueryProcessBackTraceInformation(big),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(memory::query(stale_base).unwrap().state, memory::MEM_COMMIT);
            memory::virtual_free(stale_base, 0, memory::MEM_RELEASE).unwrap();

            assert_eq!(RtlDestroyQueryDebugBuffer(small), STATUS_SUCCESS);
        }
        reset_db();
    }

    #[test]
    fn database_capacity_limit_is_bounded_and_deduplicates_when_full() {
        let mut db = BackTraceDatabase::new();
        for i in 1..=MAX_STORED_TRACES {
            let mut frames = [0usize; MAX_STACK_DEPTH];
            frames[0] = 0x1000_0000 + i * 16;
            let key = TraceKey { depth: 1, frames };
            assert_eq!(db.record_key(key), i as u16);
        }
        assert_eq!(db.committed_memory(), RESERVED_MEMORY);

        // Existing entry still deduplicates when the database is full.
        let mut first = [0usize; MAX_STACK_DEPTH];
        first[0] = 0x1000_0010;
        assert_eq!(
            db.record_key(TraceKey {
                depth: 1,
                frames: first
            }),
            1
        );

        // New distinct entry beyond MAX_STORED_TRACES returns 0 cleanly.
        let mut overflow = [0usize; MAX_STACK_DEPTH];
        overflow[0] = 0x2000_0000;
        assert_eq!(
            db.record_key(TraceKey {
                depth: 1,
                frames: overflow,
            }),
            0
        );

        let (hdr, rows) = db.snapshot().unwrap();
        assert_eq!(hdr.committed_memory, RESERVED_MEMORY);
        assert_eq!(hdr.reserved_memory, RESERVED_MEMORY);
        assert_eq!(hdr.number_of_back_traces, MAX_STORED_TRACES as u32);
        assert_eq!(
            hdr.number_of_back_trace_lookups,
            (MAX_STORED_TRACES + 2) as u32
        );
        assert_eq!(rows.len(), MAX_STORED_TRACES);
        assert_eq!(rows[0].trace_count, 2);
        assert_eq!(rows[MAX_STORED_TRACES - 1].index, MAX_STORED_TRACES as u16);
    }
}
