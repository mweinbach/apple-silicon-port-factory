//! Rtl query buffers for the current guest's module, backtrace, heap and lock lists.
//!
//! Wine 12.0-rc2 dlls/ntdll/debugbuffer.c (Copyright 2004 Raphael Junqueira),
//! dlls/ntdll/tests/rtl.c and include/winternl.h describe PDI_MODULES,
//! matched buffer ownership and STATUS_INVALID_CID. Wine's query is a stub.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The Win64 ABI and descriptor are from PHNT ntrtl.h, RTL_DEBUG_INFORMATION.
//! The public RtlDebugInformation API tests also check page-rounded view
//! sizes and byte-for-byte agreement with LdrQueryProcessModuleInformation.
//! This implementation uses a single current-process RW reservation. There
//! is no remote view, process access, target thread or event pair.

use super::loader_info::{capture_modules, copy_module_rows, module_bytes, ProcessModule};
use super::{
    STATUS_ACCESS_VIOLATION, STATUS_INVALID_CID, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED,
    STATUS_NO_MEMORY, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::kernel32::{memory, process::GetCurrentProcessId};
use crate::types::{err, HANDLE, NTSTATUS};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::{Mutex, MutexGuard};

const PDI_MODULES: u32 = 0x01;
pub(super) const PDI_BACKTRACES: u32 = 0x02;
const PDI_HEAPS: u32 = 0x04;
const PDI_LOCKS: u32 = 0x20;
const PAGE: usize = 0x1000;
const DEFAULT_VIEW: usize = 0x400000;

// All unused handles and optional output pointers stay null. The public
// Win64 layout places Modules at 0x60, BackTraces at 0x68, Heaps at 0x70,
// and Locks at 0x78.
#[repr(C)]
#[derive(Default)]
struct DebugInfo {
    section: usize,
    client: usize,
    target: usize,
    delta: usize,
    event_pair: [usize; 2],
    pid: usize,
    thread: usize,
    flags: u32,
    padding: u32,
    free: usize,
    committed: usize,
    reserved: usize,
    modules: usize,
    backtraces: usize,
    heaps: usize,
    locks: usize,
    other: [usize; 10],
}

const HEADER: usize = size_of::<DebugInfo>();
const _: () = {
    assert!(offset_of!(DebugInfo, backtraces) == 0x68);
    assert!(offset_of!(DebugInfo, heaps) == 0x70);
    assert!(offset_of!(DebugInfo, locks) == 0x78);
    assert!(HEADER == 0xd0 && offset_of!(DebugInfo, flags) == 0x40);
    assert!(offset_of!(DebugInfo, free) == 0x48 && offset_of!(DebugInfo, modules) == 0x60);
};

// Never use guest-provided sizes, base addresses or module pointers for
// committing, writing, or releasing a reservation. A guest can free the
// mapping via VirtualFree and allocate unrelated data at its old address.
// The host-only generation must still match under the VM lock.
struct View {
    reservation: memory::GuestReservation,
    committed: usize,
}

fn views() -> MutexGuard<'static, BTreeMap<usize, View>> {
    static VIEWS: Mutex<BTreeMap<usize, View>> = Mutex::new(BTreeMap::new());
    VIEWS.lock().unwrap_or_else(|e| e.into_inner())
}

impl View {
    fn descriptor(&self) -> DebugInfo {
        DebugInfo {
            client: self.reservation.base(),
            free: HEADER,
            committed: self.committed,
            reserved: self.reservation.size(),
            ..DebugInfo::default()
        }
    }

    unsafe fn publish(&mut self, pid: usize, modules: &[ProcessModule]) -> NTSTATUS {
        let Some(bytes) = module_bytes(modules) else {
            return STATUS_NO_MEMORY;
        };
        self.publish_view(pid, PDI_MODULES, bytes as usize, |out| {
            copy_module_rows(modules, out.cast());
        })
    }

    unsafe fn publish_view(
        &mut self,
        pid: usize,
        flags: u32,
        bytes: usize,
        fill: impl FnOnce(*mut u8),
    ) -> NTSTATUS {
        let Some(used) = HEADER.checked_add(bytes) else {
            return STATUS_NO_MEMORY;
        };
        if used > self.reservation.size() {
            return STATUS_NO_MEMORY;
        }
        if used > self.committed {
            // Do not grow a buffer whose existing prefix is protected or
            // gone. Publication revalidates the entire result under lock.
            if self
                .reservation
                .with_writable(0, self.committed, || ())
                .is_none()
            {
                return STATUS_ACCESS_VIOLATION;
            }
            let end = used.next_multiple_of(PAGE);
            if let Err(error) = self
                .reservation
                .commit(self.committed, end - self.committed)
            {
                return match error {
                    err::ERROR_INVALID_ADDRESS => STATUS_ACCESS_VIOLATION,
                    _ => STATUS_NO_MEMORY,
                };
            }
            self.committed = end;
        }
        let base = self.reservation.base();
        let list = base + HEADER;
        let header = DebugInfo {
            target: base,
            pid,
            flags,
            free: used,
            modules: if flags == PDI_MODULES { list } else { 0 },
            backtraces: if flags == PDI_BACKTRACES { list } else { 0 },
            heaps: if flags == PDI_HEAPS { list } else { 0 },
            locks: if flags == PDI_LOCKS { list } else { 0 },
            ..self.descriptor()
        };
        // Hold the VM reservation while publishing both the result array and
        // its descriptor. A protected or released view must not be written.
        if self
            .reservation
            .with_writable(0, used, || {
                fill(list as *mut u8);
                (base as *mut DebugInfo).write_unaligned(header);
            })
            .is_some()
        {
            STATUS_SUCCESS
        } else {
            STATUS_ACCESS_VIOLATION
        }
    }
}

pub unsafe extern "win64" fn RtlCreateQueryDebugBuffer(
    maximum_commit: u32,
    use_event_pair: u8,
) -> *mut c_void {
    let reserved = match maximum_commit {
        0 => DEFAULT_VIEW,
        n => (n as usize).next_multiple_of(PAGE),
    };
    // Reject a request whose page rounding overflows a positive LONG.
    if use_event_pair != 0 || reserved > i32::MAX as usize {
        return null_mut();
    }
    // Serialize creation with publication and destruction at a reused
    // address. A previous occupant may already have been freed externally.
    let mut live = views();
    let Ok(reservation) = memory::reserve_guest_owned(reserved) else {
        return null_mut();
    };
    let base = reservation.base();
    let view = View {
        reservation,
        committed: PAGE,
    };
    let header = view.descriptor();
    if reservation.commit(0, PAGE).is_err()
        || reservation
            .with_writable(0, HEADER, || {
                (base as *mut DebugInfo).write_unaligned(header);
            })
            .is_none()
    {
        let _ = memory::release_guest_owned(reservation);
        return null_mut();
    }
    live.insert(base, view);
    base as *mut c_void
}

pub unsafe extern "win64" fn RtlDestroyQueryDebugBuffer(buffer: *mut c_void) -> NTSTATUS {
    if buffer.is_null() {
        return STATUS_SUCCESS;
    }
    let base = buffer as usize;
    let mut live = views();
    let Some(view) = live.get(&base) else {
        return STATUS_INVALID_PARAMETER;
    };
    let status = match memory::release_guest_owned(view.reservation) {
        Ok(()) => STATUS_SUCCESS,
        Err(err::ERROR_INVALID_ADDRESS) => STATUS_INVALID_PARAMETER,
        Err(_) => return STATUS_UNSUCCESSFUL,
    };
    live.remove(&base);
    status
}

pub(super) fn lookup_view(base: usize) -> Option<memory::GuestReservation> {
    views().get(&base).map(|view| view.reservation)
}

pub(super) unsafe fn publish_backtraces(
    base: usize,
    owner: memory::GuestReservation,
    pid: usize,
    bytes: usize,
    fill: impl FnOnce(*mut u8),
) -> NTSTATUS {
    let mut live = views();
    match live.get_mut(&base) {
        Some(view) if view.reservation == owner => {
            view.publish_view(pid, PDI_BACKTRACES, bytes, fill)
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

// Windows 10 RTL_PROCESS_HEAPS_V1 / RTL_HEAP_INFORMATION_V1 fields,
// from PHNT ntrtl.h. The three optional detail arrays are absent from
// this summary-only query. No loader lock or VM view lock is held during
// enumeration, which may have to wait for a private heap's owner.
#[repr(C)]
struct HeapInfo {
    base: usize,
    flags: u32,
    overhead: u16,
    creator: u16,
    allocated: usize,
    committed: usize,
    details: [u8; 56],
}

const _: () = {
    assert!(size_of::<HeapInfo>() == 88);
    assert!(offset_of!(HeapInfo, allocated) == 16);
};

pub unsafe extern "win64" fn RtlQueryProcessHeapInformation(buffer: *mut c_void) -> NTSTATUS {
    use crate::heap;

    let base = buffer as usize;
    let Some(owner) = views().get(&base).map(|view| view.reservation) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut rows = Vec::new();
    let status = heap::enumerate_heaps(|h| {
        let Some((flags, _)) = heap::compatibility(h) else {
            return STATUS_INVALID_PARAMETER;
        };
        let (allocated, committed) = if h == heap::process_heap() {
            heap::process_heap_usage()
        } else {
            match heap::summary(h) {
                Ok(usage) => usage,
                Err(status) => return status,
            }
        };
        if rows.try_reserve(1).is_err() {
            return STATUS_NO_MEMORY;
        }
        rows.push(HeapInfo {
            base: h as usize,
            flags,
            overhead: heap::ENTRY_OVERHEAD as u16,
            creator: 0,
            allocated,
            committed,
            details: [0; 56],
        });
        STATUS_SUCCESS
    });
    if status != STATUS_SUCCESS {
        return status;
    }
    // The 16-bit heap ID bounds this list to 65535 entries.
    let bytes = 8 + rows.len() * size_of::<HeapInfo>();
    let pid = GetCurrentProcessId() as usize;
    let mut live = views();
    match live.get_mut(&base) {
        Some(view) if view.reservation == owner => {
            view.publish_view(pid, PDI_HEAPS, bytes, |out| {
                out.cast::<u32>().write_unaligned(rows.len() as u32);
                out.add(4).cast::<u32>().write_unaligned(0);
                std::ptr::copy_nonoverlapping(rows.as_ptr().cast::<u8>(), out.add(8), bytes - 8);
            })
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

// Windows RTL_PROCESS_LOCKS / RTL_PROCESS_LOCK_INFORMATION (Win64, 48 bytes),
// from PHNT ntrtl.h.
#[repr(C)]
struct LockInfo {
    address: usize,
    lock_type: u16,
    creator_backtrace_index: u16,
    padding: u32,
    owning_thread: usize,
    lock_count: i32,
    contention_count: u32,
    entry_count: u32,
    recursion_count: i32,
    waiting_shared: u32,
    waiting_exclusive: u32,
}

const _: () = {
    assert!(size_of::<LockInfo>() == 0x30);
    assert!(offset_of!(LockInfo, address) == 0x00);
    assert!(offset_of!(LockInfo, lock_type) == 0x08);
    assert!(offset_of!(LockInfo, creator_backtrace_index) == 0x0a);
    assert!(offset_of!(LockInfo, owning_thread) == 0x10);
    assert!(offset_of!(LockInfo, lock_count) == 0x18);
    assert!(offset_of!(LockInfo, contention_count) == 0x1c);
    assert!(offset_of!(LockInfo, entry_count) == 0x20);
    assert!(offset_of!(LockInfo, recursion_count) == 0x24);
    assert!(offset_of!(LockInfo, waiting_shared) == 0x28);
    assert!(offset_of!(LockInfo, waiting_exclusive) == 0x2c);
};

/// Publish an `RTL_PROCESS_LOCKS` snapshot of live managed guest critical
/// sections into an `RtlCreateQueryDebugBuffer` view (`DebugInfo.Locks` at
/// offset `0x78`).
pub unsafe extern "win64" fn RtlQueryProcessLockInformation(buffer: *mut c_void) -> NTSTATUS {
    let base = buffer as usize;
    let Some(owner) = views().get(&base).map(|view| view.reservation) else {
        return STATUS_INVALID_PARAMETER;
    };
    // Do not hold the debug buffer registry lock while snapshotting locks.
    let snaps = crate::sync::snapshot_critical_sections();
    let mut rows = Vec::new();
    if rows.try_reserve_exact(snaps.len()).is_err() {
        return STATUS_NO_MEMORY;
    }
    for snap in snaps {
        rows.push(LockInfo {
            address: snap.address,
            lock_type: snap.lock_type,
            creator_backtrace_index: snap.creator_backtrace_index,
            padding: 0,
            owning_thread: snap.owning_thread,
            lock_count: snap.lock_count,
            contention_count: snap.contention_count,
            entry_count: snap.entry_count,
            recursion_count: snap.recursion_count,
            waiting_shared: snap.waiting_shared,
            waiting_exclusive: snap.waiting_exclusive,
        });
    }
    let Ok(count) = u32::try_from(rows.len()) else {
        return STATUS_NO_MEMORY;
    };
    let Some(array_bytes) = rows.len().checked_mul(size_of::<LockInfo>()) else {
        return STATUS_NO_MEMORY;
    };
    let Some(bytes) = 8usize.checked_add(array_bytes) else {
        return STATUS_NO_MEMORY;
    };
    let pid = GetCurrentProcessId() as usize;
    let mut live = views();
    match live.get_mut(&base) {
        Some(view) if view.reservation == owner => {
            view.publish_view(pid, PDI_LOCKS, bytes, |out| {
                out.cast::<u32>().write_unaligned(count);
                out.add(4).cast::<u32>().write_unaligned(0);
                if array_bytes > 0 {
                    std::ptr::copy_nonoverlapping(
                        rows.as_ptr().cast::<u8>(),
                        out.add(8),
                        array_bytes,
                    );
                }
            })
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

pub unsafe extern "win64" fn RtlQueryProcessDebugInformation(
    process_id: HANDLE,
    flags: u32,
    buffer: *mut c_void,
) -> NTSTATUS {
    // PHNT specifies a HANDLE-sized process ID on Win64. This is an ID, not
    // a process handle, and it must identify this guest exactly.
    if process_id as usize != GetCurrentProcessId() as usize {
        return STATUS_INVALID_CID;
    }
    if flags == PDI_BACKTRACES {
        return super::backtraces::RtlQueryProcessBackTraceInformation(buffer);
    }
    if flags == PDI_HEAPS {
        return RtlQueryProcessHeapInformation(buffer);
    }
    if flags == PDI_LOCKS {
        return RtlQueryProcessLockInformation(buffer);
    }
    if flags != PDI_MODULES {
        return STATUS_NOT_SUPPORTED;
    }
    // Do not hold the buffer registry across loader operations. A new
    // buffer at the same guest address must not receive an old request.
    let base = buffer as usize;
    let Some(owner) = views().get(&base).map(|view| view.reservation) else {
        return STATUS_INVALID_PARAMETER;
    };
    let modules = match capture_modules() {
        Ok(modules) => modules,
        Err(status) => return status,
    };
    let mut live = views();
    match live.get_mut(&base) {
        Some(view) if view.reservation == owner => view.publish(process_id as usize, &modules),
        _ => STATUS_INVALID_PARAMETER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_exports_have_win64_signatures_and_addresses() {
        type P = *mut c_void;
        let create: unsafe extern "win64" fn(u32, u8) -> P = RtlCreateQueryDebugBuffer;
        let destroy: unsafe extern "win64" fn(P) -> NTSTATUS = RtlDestroyQueryDebugBuffer;
        let query: unsafe extern "win64" fn(HANDLE, u32, P) -> NTSTATUS =
            RtlQueryProcessDebugInformation;
        let locks: unsafe extern "win64" fn(P) -> NTSTATUS = RtlQueryProcessLockInformation;
        for (name, addr) in [
            ("RtlCreateQueryDebugBuffer", create as *const ()),
            ("RtlDestroyQueryDebugBuffer", destroy as *const ()),
            ("RtlQueryProcessDebugInformation", query as *const ()),
            ("RtlQueryProcessLockInformation", locks as *const ()),
        ] {
            assert_eq!(crate::lookup("ntdll.dll", name), Some(addr));
        }
    }

    unsafe fn header(p: *mut c_void) -> DebugInfo {
        p.cast::<DebugInfo>().read_unaligned()
    }

    #[test]
    fn page_rounding_pid_flags_and_matched_release() {
        unsafe {
            let saved = crate::teb::last_error();
            let pid = GetCurrentProcessId() as usize;
            crate::teb::set_last_error(0x10203040);
            assert!(RtlCreateQueryDebugBuffer(0, 1).is_null());
            assert!(RtlCreateQueryDebugBuffer(0x7fff_ffff, 0).is_null());
            assert!(RtlCreateQueryDebugBuffer(u32::MAX, 0).is_null());
            for (request, size) in [(0, DEFAULT_VIEW), (1, PAGE), (4096, PAGE), (4097, 2 * PAGE)] {
                let p = RtlCreateQueryDebugBuffer(request, 0);
                assert!(!p.is_null());
                let info = header(p);
                assert_eq!(info.client, p as usize);
                assert_eq!((info.flags, info.free, info.modules), (0, HEADER, 0));
                assert_eq!((info.committed, info.reserved), (PAGE, size));
                for other in [pid ^ 1, pid | 1usize << 32, usize::MAX] {
                    assert_eq!(
                        RtlQueryProcessDebugInformation(other as HANDLE, PDI_MODULES, p),
                        STATUS_INVALID_CID
                    );
                }
                for mask in [
                    0,
                    8,
                    0x10,
                    0x40,
                    PDI_MODULES | 4,
                    PDI_MODULES | PDI_BACKTRACES,
                    PDI_MODULES | PDI_LOCKS,
                ] {
                    assert_eq!(
                        RtlQueryProcessDebugInformation(pid as HANDLE, mask, p),
                        STATUS_NOT_SUPPORTED
                    );
                }
                let interior = p.byte_add(1);
                assert_eq!(
                    RtlQueryProcessDebugInformation(pid as HANDLE, PDI_MODULES, interior),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(header(p).modules, 0);
                assert_eq!(
                    RtlDestroyQueryDebugBuffer(interior),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(RtlDestroyQueryDebugBuffer(p), STATUS_SUCCESS);
                assert_eq!(RtlDestroyQueryDebugBuffer(p), STATUS_INVALID_PARAMETER);
                assert_eq!(
                    RtlQueryProcessDebugInformation(pid as HANDLE, PDI_MODULES, p),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(RtlDestroyQueryDebugBuffer(null_mut()), STATUS_SUCCESS);
            let observed = crate::teb::last_error();
            crate::teb::set_last_error(saved);
            assert_eq!(observed, 0x10203040);
        }
    }

    #[test]
    fn module_lists_grow_reuse_pages_and_ignore_forged_descriptor_fields() {
        let modules: Vec<_> = (0..32)
            .map(|n| {
                ProcessModule::new(
                    0x10000 + n * 0x10000,
                    8192,
                    4,
                    n as u16,
                    2,
                    &format!(r"C:\bin\module{n}.dll"),
                )
            })
            .collect();
        unsafe {
            let small = RtlCreateQueryDebugBuffer(1, 0);
            let p = RtlCreateQueryDebugBuffer(0, 0);
            assert!(!small.is_null() && !p.is_null());
            let pid = GetCurrentProcessId() as usize;
            let mut canary = [0xabu8; 512];
            assert_eq!(
                RtlQueryProcessDebugInformation(
                    pid as HANDLE,
                    PDI_MODULES,
                    canary.as_mut_ptr().cast()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(canary, [0xab; 512]);
            {
                let mut live = views();
                let view = live.get_mut(&(small as usize)).unwrap();
                assert_eq!(view.publish(pid, &modules[..1]), STATUS_SUCCESS);
                let old = header(small);
                assert_eq!(view.publish(pid, &modules), STATUS_NO_MEMORY);
                assert_eq!(header(small).free, old.free);
                assert_eq!((old.modules as *const u32).read_unaligned(), 1);

                let mut forged = old;
                forged.client = small as usize;
                forged.modules = canary.as_mut_ptr() as usize;
                forged.reserved = usize::MAX;
                p.cast::<DebugInfo>().write_unaligned(forged);
                let view = live.get_mut(&(p as usize)).unwrap();
                assert_eq!(view.publish(pid, &modules), STATUS_SUCCESS);
                let big = header(p);
                assert_eq!((big.pid, big.flags), (pid, PDI_MODULES));
                assert_eq!(big.modules, p as usize + HEADER);
                assert_eq!(big.free, HEADER + 8 + 32 * 0x128);
                assert_eq!(big.committed, PAGE * 3);
                assert_eq!((big.modules as *const u32).read_unaligned(), 32);
                assert_eq!(
                    ((big.modules + 8 + 16) as *const usize).read_unaligned(),
                    0x10000
                );

                assert_eq!(view.publish(pid, &modules[31..]), STATUS_SUCCESS);
                let short = header(p);
                assert_eq!(short.free, HEADER + 8 + 0x128);
                assert_eq!(short.committed, big.committed);
                assert_eq!(short.modules, big.modules);
                assert_eq!((short.modules as *const u32).read_unaligned(), 1);
                assert_eq!(
                    ((short.modules + 8 + 16) as *const usize).read_unaligned(),
                    0x200000
                );
            }
            assert_eq!(canary, [0xab; 512]);
            assert_eq!(RtlDestroyQueryDebugBuffer(p), STATUS_SUCCESS);
            assert_eq!(RtlDestroyQueryDebugBuffer(small), STATUS_SUCCESS);
        }
    }

    #[test]
    fn protected_descriptor_denies_growth_and_preserves_the_old_view() {
        unsafe {
            let p = RtlCreateQueryDebugBuffer(2 * PAGE as u32, 0);
            assert!(!p.is_null());
            let base = p as usize;
            let modules: Vec<_> = (0..16)
                .map(|n| ProcessModule::new(0x10000, PAGE as u32, 4, n, 1, r"C:\bin\test.dll"))
                .collect();
            let pid = GetCurrentProcessId() as usize;
            let change = |prot| {
                memory::virtual_alloc(base, PAGE, memory::MEM_COMMIT, prot).unwrap();
            };
            {
                let mut live = views();
                let view = live.get_mut(&base).unwrap();
                change(memory::PAGE_READONLY);
                assert_eq!(view.publish(pid, &modules), STATUS_ACCESS_VIOLATION);
                assert_eq!(view.committed, PAGE);
                assert_eq!(header(p).free, HEADER);
                assert_eq!(
                    memory::query(base + PAGE).unwrap().state,
                    memory::MEM_RESERVE
                );
                change(memory::PAGE_READWRITE);
                assert_eq!(view.publish(pid, &modules), STATUS_SUCCESS);
                assert_eq!(header(p).committed, 2 * PAGE);
                assert_eq!(header(p).free, HEADER + 8 + 16 * 0x128);
            }
            assert_eq!(RtlDestroyQueryDebugBuffer(p), STATUS_SUCCESS);
        }
    }

    #[test]
    fn replacement_mapping_cannot_receive_snapshot_growth_writes_or_release() {
        unsafe {
            let p = RtlCreateQueryDebugBuffer(0, 0);
            assert!(!p.is_null());
            let base = p as usize;
            let modules: Vec<_> = (0..32)
                .map(|n| ProcessModule::new(0x10000, PAGE as u32, 4, n, 1, r"C:\bin\example.dll"))
                .collect();
            let pid = GetCurrentProcessId() as usize;
            memory::virtual_free(base, 0, memory::MEM_RELEASE).unwrap();
            assert_eq!(
                memory::virtual_alloc(
                    base,
                    DEFAULT_VIEW,
                    memory::MEM_RESERVE,
                    memory::PAGE_READWRITE
                ),
                Ok(base)
            );
            memory::virtual_alloc(base, PAGE, memory::MEM_COMMIT, memory::PAGE_READWRITE).unwrap();
            let marker = [0x6du8; 512];
            p.cast::<[u8; 512]>().write_unaligned(marker);
            {
                let mut live = views();
                let view = live.get_mut(&base).unwrap();
                assert_eq!(view.publish(pid, &modules[..1]), STATUS_ACCESS_VIOLATION);
                assert_eq!(view.publish(pid, &modules), STATUS_ACCESS_VIOLATION);
            }
            assert_eq!(RtlDestroyQueryDebugBuffer(p), STATUS_INVALID_PARAMETER);
            assert!(!views().contains_key(&base));
            assert_eq!(memory::query(base).unwrap().state, memory::MEM_COMMIT);
            assert_eq!(
                memory::query(base + PAGE).unwrap().state,
                memory::MEM_RESERVE
            );
            assert_eq!(p.cast::<[u8; 512]>().read_unaligned(), marker);
            memory::virtual_free(base, 0, memory::MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn heap_query_tracks_capacity_live_allocations_and_view_ownership() {
        use crate::{heap, kernel32::memory::HeapCompact, ntdll::RtlCompactHeap};
        unsafe {
            let view = RtlCreateQueryDebugBuffer(0, 0);
            assert!(!view.is_null());
            assert_eq!(
                RtlQueryProcessHeapInformation(view.byte_add(1)),
                STATUS_INVALID_PARAMETER
            );
            let private = heap::create_with_options(0, 1024);
            assert_eq!(HeapCompact(private, 0), 1008);
            let block = heap::alloc_in(private, 100, false);
            assert!(!block.is_null());
            assert_eq!(RtlCompactHeap(private, 0), 892);
            let before = heap::process_heap_usage();
            let p = heap::alloc(233, false);
            assert!(!p.is_null());
            assert_eq!(heap::process_heap_usage(), (before.0 + 233, before.1 + 249));
            let p = heap::realloc(p, 82, false, true);
            assert!(!p.is_null());
            assert_eq!(RtlQueryProcessHeapInformation(view), STATUS_SUCCESS);
            let desc = header(view);
            assert_eq!(
                (desc.flags, desc.modules, desc.heaps),
                (PDI_HEAPS, 0, view as usize + HEADER)
            );
            let count = (desc.heaps as *const u32).read_unaligned() as usize;
            assert!(count >= 2);
            let first = (desc.heaps + 8) as *const HeapInfo;
            let process = first.read_unaligned();
            assert_eq!(process.base, heap::process_heap() as usize);
            assert_eq!(
                (process.allocated, process.committed),
                (before.0 + 82, before.1 + 98)
            );
            let row = (1..count)
                .map(|i| first.add(i).read_unaligned())
                .find(|row| row.base == private as usize)
                .unwrap();
            assert_eq!((row.overhead, row.allocated), (16, 100));
            assert!(row.committed >= 116);
            assert!(heap::free(p));
            assert_eq!(heap::process_heap_usage(), before);
            assert!(heap::free(block));
            assert_eq!(RtlCompactHeap(private, 0), 1008);
            assert!(heap::destroy_heap(private));
            assert_eq!(RtlCompactHeap(private, 0), 0);
            assert_eq!(RtlDestroyQueryDebugBuffer(view), 0);
            assert_eq!(
                RtlQueryProcessHeapInformation(view),
                STATUS_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn lock_query_tracks_live_critical_sections_pdi_dispatch_and_lifecycle() {
        use crate::ntdll::{
            RtlDeleteCriticalSection, RtlEnterCriticalSection, RtlInitializeCriticalSection,
            RtlInitializeCriticalSectionEx, RtlLeaveCriticalSection,
        };
        use crate::sync::CriticalSection;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        unsafe fn find_lock(view: *mut c_void, target: usize) -> Option<LockInfo> {
            let desc = header(view);
            assert_eq!(desc.flags, PDI_LOCKS);
            assert_eq!(desc.locks, view as usize + HEADER);
            assert_eq!((desc.modules, desc.backtraces, desc.heaps), (0, 0, 0));
            let count = (desc.locks as *const u32).read_unaligned() as usize;
            assert_eq!(desc.free, HEADER + 8 + count * size_of::<LockInfo>());
            let first = (desc.locks + 8) as *const LockInfo;
            (0..count)
                .map(|i| first.add(i).read_unaligned())
                .find(|row| row.address == target)
        }

        unsafe {
            assert_eq!(
                RtlQueryProcessLockInformation(null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let view = RtlCreateQueryDebugBuffer(0, 0);
            assert!(!view.is_null());
            assert_eq!(
                RtlQueryProcessLockInformation(view.byte_add(1)),
                STATUS_INVALID_PARAMETER
            );

            let pid = GetCurrentProcessId() as usize;
            assert_eq!(
                RtlQueryProcessDebugInformation((pid ^ 1) as HANDLE, PDI_LOCKS, view),
                STATUS_INVALID_CID
            );
            assert_eq!(
                RtlQueryProcessDebugInformation(pid as HANDLE, 0x10, view),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                RtlQueryProcessDebugInformation(pid as HANDLE, 0x08, view),
                STATUS_NOT_SUPPORTED
            );

            let mut raw = [0u8; size_of::<CriticalSection>() + 16];
            let p = raw.as_mut_ptr();
            let aligned = p.add((8 - ((p as usize) & 7)) & 7);
            let cs = aligned.cast::<CriticalSection>();
            let cs_addr = cs as usize;

            let mut raw_unaligned = [0u8; size_of::<CriticalSection>() + 16];
            let up = raw_unaligned.as_mut_ptr();
            let ucs = up.add(((8 - ((up as usize) & 7)) & 7) + 1).cast::<CriticalSection>();
            let ucs_addr = ucs as usize;

            let mut raw_nodbg = [0u8; size_of::<CriticalSection>() + 16];
            let np = raw_nodbg.as_mut_ptr();
            let ncs = np.add((8 - ((np as usize) & 7)) & 7).cast::<CriticalSection>();
            let ncs_addr = ncs as usize;

            let saved_err = crate::teb::last_error();
            crate::teb::set_last_error(0x20304050);

            assert_eq!(RtlInitializeCriticalSection(cs), STATUS_SUCCESS);
            assert_eq!(RtlInitializeCriticalSection(ucs), STATUS_SUCCESS);
            assert_eq!(RtlInitializeCriticalSectionEx(ncs, 0, 0x0100_0000), STATUS_SUCCESS);

            assert_eq!(
                RtlQueryProcessDebugInformation(pid as HANDLE, PDI_LOCKS, view),
                STATUS_SUCCESS
            );
            let row = find_lock(view, cs_addr).expect("initialized CS appears in PDI_LOCKS");
            assert_eq!(
                (
                    row.lock_type,
                    row.creator_backtrace_index,
                    row.owning_thread,
                    row.lock_count,
                    row.recursion_count,
                    row.entry_count,
                    row.contention_count,
                    row.waiting_shared,
                    row.waiting_exclusive,
                ),
                (0, 0, 0, 0, 0, 0, 0, 0, 0)
            );
            assert!(find_lock(view, ucs_addr).is_some());
            assert!(find_lock(view, ncs_addr).is_none());

            let tid = crate::teb::thread_id() as usize;
            assert_eq!(RtlEnterCriticalSection(cs), STATUS_SUCCESS);
            assert_eq!(RtlEnterCriticalSection(cs), STATUS_SUCCESS);
            assert_eq!(RtlEnterCriticalSection(ucs), STATUS_SUCCESS);

            assert_eq!(RtlQueryProcessLockInformation(view), STATUS_SUCCESS);
            let held = find_lock(view, cs_addr).unwrap();
            assert_eq!(
                (held.owning_thread, held.lock_count, held.recursion_count),
                (tid, 1, 2)
            );
            let uheld = find_lock(view, ucs_addr).unwrap();
            assert_eq!(
                (uheld.owning_thread, uheld.lock_count, uheld.recursion_count),
                (tid, 1, 1)
            );
            assert_eq!(RtlLeaveCriticalSection(ucs), STATUS_SUCCESS);

            let started = Arc::new(AtomicBool::new(false));
            let s2 = Arc::clone(&started);
            let worker = std::thread::spawn(move || {
                s2.store(true, Ordering::Release);
                assert_eq!(
                    RtlEnterCriticalSection(cs_addr as *mut CriticalSection),
                    STATUS_SUCCESS
                );
                assert_eq!(
                    RtlLeaveCriticalSection(cs_addr as *mut CriticalSection),
                    STATUS_SUCCESS
                );
                crate::teb::uninstall();
            });
            while !started.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut saw_waiter = false;
            while Instant::now() < deadline {
                assert_eq!(
                    RtlQueryProcessDebugInformation(pid as HANDLE, PDI_LOCKS, view),
                    STATUS_SUCCESS
                );
                if let Some(c) = find_lock(view, cs_addr) {
                    if c.lock_count >= 2 && c.entry_count >= 1 && c.contention_count >= 1 {
                        assert_eq!((c.owning_thread, c.recursion_count), (tid, 2));
                        saw_waiter = true;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(RtlLeaveCriticalSection(cs), STATUS_SUCCESS);
            assert_eq!(RtlLeaveCriticalSection(cs), STATUS_SUCCESS);
            worker.join().unwrap();
            assert!(saw_waiter, "expected live waiter and contention counters");

            assert_eq!(RtlQueryProcessLockInformation(view), STATUS_SUCCESS);
            let after = find_lock(view, cs_addr).unwrap();
            assert_eq!(
                (after.owning_thread, after.lock_count, after.recursion_count),
                (0, 0, 0)
            );
            assert!(after.entry_count >= 1 && after.contention_count >= 1);

            assert_eq!(RtlDeleteCriticalSection(cs), STATUS_SUCCESS);
            assert_eq!(RtlDeleteCriticalSection(ucs), STATUS_SUCCESS);
            assert_eq!(RtlDeleteCriticalSection(ncs), STATUS_SUCCESS);
            assert_eq!(
                RtlQueryProcessDebugInformation(pid as HANDLE, PDI_LOCKS, view),
                STATUS_SUCCESS
            );
            assert!(find_lock(view, cs_addr).is_none());
            assert!(find_lock(view, ucs_addr).is_none());

            // Protected buffer rejects lock publication cleanly.
            memory::virtual_alloc(view as usize, PAGE, memory::MEM_COMMIT, memory::PAGE_READONLY)
                .unwrap();
            assert_eq!(
                RtlQueryProcessLockInformation(view),
                STATUS_ACCESS_VIOLATION
            );
            memory::virtual_alloc(
                view as usize,
                PAGE,
                memory::MEM_COMMIT,
                memory::PAGE_READWRITE,
            )
            .unwrap();

            assert_eq!(RtlDestroyQueryDebugBuffer(view), STATUS_SUCCESS);
            assert_eq!(
                RtlQueryProcessLockInformation(view),
                STATUS_INVALID_PARAMETER
            );
            let observed = crate::teb::last_error();
            crate::teb::set_last_error(saved_err);
            assert_eq!(observed, 0x20304050);
        }
    }
}
