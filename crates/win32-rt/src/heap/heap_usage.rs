//! Win32 `kernel32!HeapUsage` backed by real guest heap accounting and
//! generation-checked `MEM_PRIVATE` entry buffers.
//!
//! Corroborated Win64 ABI and semantics:
//! - Exported by `kernel32.dll` on Windows NT 3.51–5.2 (including XP x64 /
//!   Server 2003 x64; Geoff Chappell `names351.htm`, mingw-w64 `kernel32.def.in`,
//!   ReactOS `dll/win32/kernel32/kernel32.spec`: `HeapUsage(long long long long ptr)`).
//! - Prototype & wrapper logic from OpenNT `public/internal/base/inc/winbasep.h`
//!   and `base/win32/client/lmem.c` (`HeapUsage(HANDLE, DWORD, BOOL, BOOL, PHEAP_USAGE)`
//!   with `ASSERT(sizeof(RTL_HEAP_USAGE) == sizeof(HEAP_USAGE))`) plus ReactOS
//!   `dll/win32/kernel32/client/heapmem.c` (`STATUS_MORE_ENTRIES` -> `TRUE`,
//!   `STATUS_SUCCESS` -> `SetLastError(NO_ERROR); FALSE`).
//! - Win64 64-bit `HEAP_USAGE` (128 bytes) and `HEAP_USAGE_ENTRY` (32 bytes)
//!   layouts match `RTL_HEAP_USAGE` / `RTL_HEAP_USAGE_ENTRY` in PHNT `ntrtl.h`
//!   and ReactOS `sdk/include/ndk/rtltypes.h`, and delta-tracking / VM buffer
//!   lifecycle matches OpenNT `base/ntos/rtl/heapdll.c` (`RtlUsageHeap`).

use super::segment;
use super::{checked_header_with_meta, process_heap_usage, with_heap, HEAP_NO_SERIALIZE};
use crate::kernel32::guest;
use crate::kernel32::memory::{self, GuestReservation};
use crate::ntdll::{
    RtlSetLastWin32ErrorAndNtStatusFromNtStatus, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_UNSUCCESSFUL,
};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, NTSTATUS, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock, Weak};

const ENTRY_SIZE: usize = 32;
const USAGE_SIZE: usize = 128;

#[repr(C)]
#[derive(Clone, Copy)]
struct HeapUsageEntry {
    lp_next: *mut HeapUsageEntry,
    lp_address: *mut c_void,
    dw_bytes: usize,
    allocator_back_trace_index: u16,
    tag_index: u16,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HeapUsageBuf {
    cb: u32,
    _pad: u32,
    cb_allocated: usize,
    cb_committed: usize,
    cb_reserved: usize,
    cb_max_reserve: usize,
    lp_entries: *mut HeapUsageEntry,
    lp_added_entries: *mut HeapUsageEntry,
    lp_removed_entries: *mut HeapUsageEntry,
    reserved: [usize; 8],
}

const _: () = {
    assert!(size_of::<HeapUsageEntry>() == ENTRY_SIZE);
    assert!(offset_of!(HeapUsageEntry, lp_next) == 0);
    assert!(offset_of!(HeapUsageEntry, lp_address) == 8);
    assert!(offset_of!(HeapUsageEntry, dw_bytes) == 16);
    assert!(offset_of!(HeapUsageEntry, allocator_back_trace_index) == 24);
    assert!(offset_of!(HeapUsageEntry, tag_index) == 26);
    assert!(size_of::<HeapUsageBuf>() == USAGE_SIZE);
    assert!(offset_of!(HeapUsageBuf, cb) == 0);
    assert!(offset_of!(HeapUsageBuf, cb_allocated) == 8);
    assert!(offset_of!(HeapUsageBuf, cb_committed) == 16);
    assert!(offset_of!(HeapUsageBuf, cb_reserved) == 24);
    assert!(offset_of!(HeapUsageBuf, cb_max_reserve) == 32);
    assert!(offset_of!(HeapUsageBuf, lp_entries) == 40);
    assert!(offset_of!(HeapUsageBuf, lp_added_entries) == 48);
    assert!(offset_of!(HeapUsageBuf, lp_removed_entries) == 56);
    assert!(offset_of!(HeapUsageBuf, reserved) == 64);
};

impl HeapUsageEntry {
    fn to_bytes(self) -> [u8; ENTRY_SIZE] {
        let mut out = [0u8; ENTRY_SIZE];
        out[0..8].copy_from_slice(&(self.lp_next as usize).to_le_bytes());
        out[8..16].copy_from_slice(&(self.lp_address as usize).to_le_bytes());
        out[16..24].copy_from_slice(&self.dw_bytes.to_le_bytes());
        out[24..26].copy_from_slice(&self.allocator_back_trace_index.to_le_bytes());
        out[26..28].copy_from_slice(&self.tag_index.to_le_bytes());
        out[28..32].copy_from_slice(&self._pad.to_le_bytes());
        out
    }
}

impl HeapUsageBuf {
    fn from_bytes(raw: &[u8; USAGE_SIZE]) -> Self {
        let word = |off: usize| usize::from_le_bytes(raw[off..off + 8].try_into().unwrap());
        Self {
            cb: u32::from_le_bytes(raw[0..4].try_into().unwrap()),
            _pad: 0,
            cb_allocated: word(8),
            cb_committed: word(16),
            cb_reserved: word(24),
            cb_max_reserve: word(32),
            lp_entries: word(40) as *mut HeapUsageEntry,
            lp_added_entries: word(48) as *mut HeapUsageEntry,
            lp_removed_entries: word(56) as *mut HeapUsageEntry,
            reserved: [
                word(64),
                word(72),
                word(80),
                word(88),
                word(96),
                word(104),
                word(112),
                word(120),
            ],
        }
    }

    fn to_bytes(self) -> [u8; USAGE_SIZE] {
        let mut out = [0u8; USAGE_SIZE];
        out[0..4].copy_from_slice(&self.cb.to_le_bytes());
        out[4..8].copy_from_slice(&self._pad.to_le_bytes());
        let mut put = |off: usize, val: usize| {
            out[off..off + 8].copy_from_slice(&val.to_le_bytes());
        };
        put(8, self.cb_allocated);
        put(16, self.cb_committed);
        put(24, self.cb_reserved);
        put(32, self.cb_max_reserve);
        put(40, self.lp_entries as usize);
        put(48, self.lp_added_entries as usize);
        put(56, self.lp_removed_entries as usize);
        for (i, &v) in self.reserved.iter().enumerate() {
            put(64 + i * 8, v);
        }
        out
    }
}

struct UsageSession {
    cookie: usize,
    heap_identity: Weak<()>,
    reservation: GuestReservation,
    committed_size: usize,
    blocks: Vec<(usize, usize)>,
}

impl UsageSession {
    fn matches(
        &self,
        identity: &Arc<()>,
        reserved_size: usize,
        committed_size: usize,
        cookie: usize,
    ) -> bool {
        self.cookie == cookie
            && Weak::ptr_eq(&self.heap_identity, &Arc::downgrade(identity))
            && self.reservation.size() == reserved_size
            && self.committed_size == committed_size
    }
}

/// Leaf lock tracking active `HeapUsage` VM entry buffers keyed by `Base`.
/// Never acquired while holding `heap::custom_heaps` or the VM lock.
static SESSIONS: OnceLock<Mutex<HashMap<usize, UsageSession>>> = OnceLock::new();

fn usage_sessions() -> &'static Mutex<HashMap<usize, UsageSession>> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) unsafe fn retire_sessions(identity: &Arc<()>) {
    let Some(sessions) = SESSIONS.get() else {
        return;
    };
    let owner = Arc::downgrade(identity);
    let mut buffers = Vec::new();
    crate::thread::defer_lock(sessions).retain(|_, session| {
        if Weak::ptr_eq(&session.heap_identity, &owner) {
            buffers.push(session.reservation);
            false
        } else {
            true
        }
    });
    for buffer in buffers {
        let _ = memory::release_guest_owned(buffer);
    }
}

enum HeapSnapshot {
    Process {
        allocated: usize,
        committed: usize,
    },
    Private {
        // Pin across the unlocked output publication and session registration.
        identity: Arc<()>,
        allocated: usize,
        committed: usize,
        reserved: usize,
        max_reserve: usize,
        blocks: Vec<(usize, usize)>,
    },
}

unsafe fn snapshot_heap(handle: HANDLE, flags: u32) -> Result<HeapSnapshot, NTSTATUS> {
    if crate::shadow::heap_on() {
        return Err(STATUS_NOT_SUPPORTED);
    }
    with_heap(handle, flags, |heap| match heap {
        None => {
            let (allocated, committed) = process_heap_usage();
            Ok(HeapSnapshot::Process {
                allocated,
                committed,
            })
        }
        Some(heap) => {
            let handle_id = handle as usize as u32;
            let mut allocated = 0usize;
            let mut slot_committed = 0usize;
            let mut used = 0usize;
            let mut blocks = Vec::new();
            if blocks.try_reserve_exact(heap.blocks.len()).is_err() {
                return Err(STATUS_NO_MEMORY);
            }
            for (&addr, &meta) in &heap.blocks {
                let h = checked_header_with_meta(
                    addr as *mut c_void,
                    true,
                    meta.map(|m| (handle_id, m)),
                )
                .filter(|h| h.owner == handle)
                .ok_or(STATUS_UNSUCCESSFUL)?;
                allocated = allocated.checked_add(h.size).ok_or(STATUS_UNSUCCESSFUL)?;
                let extent = meta.map_or_else(|| libc::malloc_size(h.ptr.cast()), |m| m.slot_len);
                slot_committed = slot_committed
                    .checked_add(extent)
                    .ok_or(STATUS_UNSUCCESSFUL)?;
                used = used.checked_add(h.total).ok_or(STATUS_UNSUCCESSFUL)?;
                blocks.push((addr, h.size));
            }
            if used != heap.used || used > heap.limit {
                return Err(STATUS_UNSUCCESSFUL);
            }
            let mut seg_committed = 0usize;
            let mut seg_reserved = 0usize;
            for seg in &heap.segments {
                seg_committed = seg_committed
                    .checked_add(seg.committed_size())
                    .ok_or(STATUS_UNSUCCESSFUL)?;
                seg_reserved = seg_reserved
                    .checked_add(seg.reserved_size())
                    .ok_or(STATUS_UNSUCCESSFUL)?;
            }
            let committed = seg_committed.max(slot_committed);
            let reserved = seg_reserved.max(committed);
            let max_reserve = if heap.limit != usize::MAX {
                heap.limit.max(reserved)
            } else {
                reserved
            };
            Ok(HeapSnapshot::Private {
                identity: Arc::clone(&heap.identity),
                allocated,
                committed,
                reserved,
                max_reserve,
                blocks,
            })
        }
    })
}

fn diff_sorted_blocks(
    prev: &[(usize, usize)],
    curr: &[(usize, usize)],
) -> (Vec<(usize, usize)>, Vec<(usize, usize)>) {
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < prev.len() && j < curr.len() {
        let (pa, ps) = prev[i];
        let (ca, cs) = curr[j];
        if pa == ca && ps == cs {
            i += 1;
            j += 1;
        } else if pa < ca {
            removed.push((pa, ps));
            i += 1;
        } else if ca < pa {
            added.push((ca, cs));
            j += 1;
        } else {
            removed.push((pa, ps));
            added.push((ca, cs));
            i += 1;
            j += 1;
        }
    }
    while i < prev.len() {
        removed.push(prev[i]);
        i += 1;
    }
    while j < curr.len() {
        added.push(curr[j]);
        j += 1;
    }
    (added, removed)
}

struct EntryBuffer {
    reservation: GuestReservation,
    committed_size: usize,
    entries_head: *mut HeapUsageEntry,
    added_head: *mut HeapUsageEntry,
    removed_head: *mut HeapUsageEntry,
}

unsafe fn alloc_entry_buffer(
    entries: &[(usize, usize)],
    added: &[(usize, usize)],
    removed: &[(usize, usize)],
) -> Result<EntryBuffer, NTSTATUS> {
    let total_count = entries
        .len()
        .checked_add(added.len())
        .and_then(|n| n.checked_add(removed.len()))
        .ok_or(STATUS_NO_MEMORY)?;
    let needed = total_count
        .checked_mul(ENTRY_SIZE)
        .ok_or(STATUS_NO_MEMORY)?;
    let committed_size = segment::align_up(needed, segment::HOST_PAGE).ok_or(STATUS_NO_MEMORY)?;
    let reserved_size = segment::align_up(
        committed_size.max(segment::GRANULARITY),
        segment::GRANULARITY,
    )
    .ok_or(STATUS_NO_MEMORY)?;
    let reservation = memory::reserve_guest_owned(reserved_size).map_err(|_| STATUS_NO_MEMORY)?;
    if reservation.commit(0, committed_size).is_err() {
        let _ = memory::release_guest_owned(reservation);
        return Err(STATUS_NO_MEMORY);
    }
    let base = reservation.base();
    let written = memory::with_heap_spans(&[(reservation, base, committed_size, true)], || {
        let mut idx = 0usize;
        let mut write_chain = |items: &[(usize, usize)]| -> *mut HeapUsageEntry {
            if items.is_empty() {
                return null_mut();
            }
            let head = (base + idx * ENTRY_SIZE) as *mut HeapUsageEntry;
            for (pos, &(addr, size)) in items.iter().enumerate() {
                let next = if pos + 1 < items.len() {
                    (base + (idx + 1) * ENTRY_SIZE) as *mut HeapUsageEntry
                } else {
                    null_mut()
                };
                let raw = HeapUsageEntry {
                    lp_next: next,
                    lp_address: addr as *mut c_void,
                    dw_bytes: size,
                    allocator_back_trace_index: 0,
                    tag_index: 0,
                    _pad: 0,
                }
                .to_bytes();
                let dst = (base + idx * ENTRY_SIZE) as *mut u8;
                std::ptr::copy_nonoverlapping(raw.as_ptr(), dst, ENTRY_SIZE);
                idx += 1;
            }
            head
        };
        let entries_head = write_chain(entries);
        let added_head = write_chain(added);
        let removed_head = write_chain(removed);
        (entries_head, added_head, removed_head)
    });
    let Some((entries_head, added_head, removed_head)) = written else {
        let _ = memory::release_guest_owned(reservation);
        return Err(STATUS_NO_MEMORY);
    };
    Ok(EntryBuffer {
        reservation,
        committed_size,
        entries_head,
        added_head,
        removed_head,
    })
}

fn fail_ntstatus(status: NTSTATUS) -> BOOL {
    unsafe { RtlSetLastWin32ErrorAndNtStatusFromNtStatus(status) };
    FALSE
}

/// Query guest heap byte totals and enumerate live blocks plus added/removed
/// block deltas across calls.
///
/// Returns `TRUE` when `lp_added_entries` or `lp_removed_entries` is non-empty
/// (`STATUS_MORE_ENTRIES`), or `FALSE` with `ERROR_SUCCESS` (`NO_ERROR`) when
/// unchanged or on `b_last_call != FALSE` cleanup.
pub unsafe extern "win64" fn HeapUsage(
    h_heap: HANDLE,
    dw_flags: u32,
    b_first_call: BOOL,
    b_last_call: BOOL,
    lp_usage: *mut c_void,
) -> BOOL {
    if lp_usage.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let cb_bytes = match guest::read::<4>(lp_usage.cast()) {
        Ok(b) => b,
        Err(e) => return guest::fail(e),
    };
    let cb = u32::from_le_bytes(cb_bytes);
    let first = b_first_call != FALSE;
    let last = b_last_call != FALSE;
    if cb as usize != USAGE_SIZE || (first && last) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::writable(lp_usage, USAGE_SIZE) {
        return guest::fail(err::ERROR_NOACCESS);
    }

    // On `bFirstCall != FALSE`, fields after `cb` may be uninitialized stack
    // bytes and are zeroed rather than inspected as a prior session.
    let prior_reserved = if first {
        [0usize; 8]
    } else {
        match guest::read::<USAGE_SIZE>(lp_usage.cast()) {
            Ok(raw) => HeapUsageBuf::from_bytes(&raw).reserved,
            Err(e) => return guest::fail(e),
        }
    };

    // Mask `HEAP_USAGE_ALLOCATED_BLOCKS` (0x10) and `HEAP_USAGE_FREE_BUFFER`
    // (0x08); `bFirstCall` / `bLastCall` control entry allocation and cleanup.
    let lock_flags = dw_flags & HEAP_NO_SERIALIZE;

    let snapshot = match snapshot_heap(h_heap, lock_flags) {
        Ok(snap) => snap,
        Err(status) => return fail_ntstatus(status),
    };

    match snapshot {
        HeapSnapshot::Process {
            allocated,
            committed,
        } => {
            let out = HeapUsageBuf {
                cb: USAGE_SIZE as u32,
                _pad: 0,
                cb_allocated: allocated,
                cb_committed: committed,
                cb_reserved: committed,
                cb_max_reserve: committed,
                lp_entries: null_mut(),
                lp_added_entries: null_mut(),
                lp_removed_entries: null_mut(),
                reserved: [0; 8],
            };
            if let Err(e) = guest::write(lp_usage, &out.to_bytes()) {
                return guest::fail(e);
            }
            teb::set_last_error(err::ERROR_SUCCESS);
            FALSE
        }
        HeapSnapshot::Private {
            identity,
            allocated,
            committed,
            reserved,
            max_reserve,
            blocks,
        } => {
            let old_base = prior_reserved[0];
            let old_res_size = prior_reserved[1];
            let old_commit_size = prior_reserved[2];

            if last {
                let out = HeapUsageBuf {
                    cb: USAGE_SIZE as u32,
                    _pad: 0,
                    cb_allocated: allocated,
                    cb_committed: committed,
                    cb_reserved: reserved,
                    cb_max_reserve: max_reserve,
                    lp_entries: null_mut(),
                    lp_added_entries: null_mut(),
                    lp_removed_entries: null_mut(),
                    reserved: [0; 8],
                };
                if let Err(e) = guest::write(lp_usage, &out.to_bytes()) {
                    return guest::fail(e);
                }
                let old_res = if old_base != 0 {
                    let mut sessions = crate::thread::defer_lock(usage_sessions());
                    if sessions.get(&old_base).is_some_and(|s| {
                        s.matches(&identity, old_res_size, old_commit_size, prior_reserved[3])
                    }) {
                        sessions.remove(&old_base).map(|s| s.reservation)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(res) = old_res {
                    let _ = memory::release_guest_owned(res);
                }
                teb::set_last_error(err::ERROR_SUCCESS);
                return FALSE;
            }

            let (prev_blocks, had_old_session) = if !first && old_base != 0 {
                let sessions = crate::thread::defer_lock(usage_sessions());
                if let Some(s) = sessions.get(&old_base).filter(|s| {
                    s.matches(&identity, old_res_size, old_commit_size, prior_reserved[3])
                }) {
                    (s.blocks.clone(), true)
                } else {
                    (Vec::new(), false)
                }
            } else {
                (Vec::new(), false)
            };

            let (added, removed) = diff_sorted_blocks(&prev_blocks, &blocks);
            let changed = !added.is_empty() || !removed.is_empty();
            let has_entries = !blocks.is_empty() || !added.is_empty() || !removed.is_empty();

            let new_buf = if has_entries {
                match alloc_entry_buffer(&blocks, &added, &removed) {
                    Ok(buf) => Some(buf),
                    Err(status) => return fail_ntstatus(status),
                }
            } else {
                None
            };

            // A stale copy of HEAP_USAGE must not retire a newer session
            // that reused the same address and capacity.
            static NEXT_COOKIE: std::sync::atomic::AtomicUsize =
                std::sync::atomic::AtomicUsize::new(1);
            let cookie = NEXT_COOKIE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let out = match &new_buf {
                Some(buf) => HeapUsageBuf {
                    cb: USAGE_SIZE as u32,
                    _pad: 0,
                    cb_allocated: allocated,
                    cb_committed: committed,
                    cb_reserved: reserved,
                    cb_max_reserve: max_reserve,
                    lp_entries: buf.entries_head,
                    lp_added_entries: buf.added_head,
                    lp_removed_entries: buf.removed_head,
                    reserved: [
                        buf.reservation.base(),
                        buf.reservation.size(),
                        buf.committed_size,
                        cookie,
                        0,
                        0,
                        0,
                        0,
                    ],
                },
                None => HeapUsageBuf {
                    cb: USAGE_SIZE as u32,
                    _pad: 0,
                    cb_allocated: allocated,
                    cb_committed: committed,
                    cb_reserved: reserved,
                    cb_max_reserve: max_reserve,
                    lp_entries: null_mut(),
                    lp_added_entries: null_mut(),
                    lp_removed_entries: null_mut(),
                    reserved: [0; 8],
                },
            };

            if let Err(e) = guest::write(lp_usage, &out.to_bytes()) {
                if let Some(buf) = new_buf {
                    let _ = memory::release_guest_owned(buf.reservation);
                }
                return guest::fail(e);
            }

            let old_res = {
                let mut sessions = crate::thread::defer_lock(usage_sessions());
                let removed_old = if had_old_session
                    && sessions.get(&old_base).is_some_and(|s| {
                        s.matches(&identity, old_res_size, old_commit_size, prior_reserved[3])
                    }) {
                    sessions.remove(&old_base).map(|s| s.reservation)
                } else {
                    None
                };
                if let Some(buf) = new_buf {
                    sessions.insert(
                        buf.reservation.base(),
                        UsageSession {
                            cookie,
                            heap_identity: Arc::downgrade(&identity),
                            reservation: buf.reservation,
                            committed_size: buf.committed_size,
                            blocks,
                        },
                    );
                }
                removed_old
            };
            if let Some(res) = old_res {
                let _ = memory::release_guest_owned(res);
            }

            if changed {
                TRUE
            } else {
                teb::set_last_error(err::ERROR_SUCCESS);
                FALSE
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::{HeapExtend, RtlProtectHeap, HEAP_REALLOC_IN_PLACE_ONLY, HEAP_ZERO_MEMORY};
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapCreate, HeapDestroy, HeapFree, HeapReAlloc,
        MemoryBasicInformation, VirtualAlloc, VirtualFree, VirtualProtect, VirtualQuery,
        MEM_COMMIT, MEM_FREE, MEM_PRIVATE, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY,
        PAGE_READWRITE,
    };

    unsafe fn query_mbi(ptr: *const c_void) -> MemoryBasicInformation {
        let mut raw = [0u8; size_of::<MemoryBasicInformation>() + 2];
        let out = raw.as_mut_ptr().add(1).cast::<MemoryBasicInformation>();
        let written = VirtualQuery(ptr, out, size_of::<MemoryBasicInformation>());
        assert_eq!(written, size_of::<MemoryBasicInformation>());
        out.read_unaligned()
    }

    unsafe fn collect_chain(mut head: *mut HeapUsageEntry) -> Vec<(*mut c_void, usize)> {
        let mut out = Vec::new();
        while !head.is_null() {
            let e = head.read_unaligned();
            assert_eq!(e.allocator_back_trace_index, 0);
            assert_eq!(e.tag_index, 0);
            out.push((e.lp_address, e.dw_bytes));
            head = e.lp_next;
        }
        out
    }

    unsafe fn read_usage(ptr: *const u8) -> HeapUsageBuf {
        let mut buf = [0u8; USAGE_SIZE];
        std::ptr::copy_nonoverlapping(ptr, buf.as_mut_ptr(), USAGE_SIZE);
        HeapUsageBuf::from_bytes(&buf)
    }

    #[test]
    fn heap_usage_export_matches_win64_signature() {
        let _: unsafe extern "win64" fn(HANDLE, u32, BOOL, BOOL, *mut c_void) -> BOOL = HeapUsage;
    }

    #[test]
    fn heap_usage_private_heap_deltas_realloc_protect_extend_and_process_heap() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            assert!(!h.is_null());

            // Unaligned HEAP_USAGE with canary bytes and uninitialized body before bFirstCall.
            let mut raw = [0xAAu8; USAGE_SIZE + 2];
            raw[0] = 0xCC;
            raw[USAGE_SIZE + 1] = 0xCC;
            let odd = raw.as_mut_ptr().add(1);
            odd.cast::<u32>().write_unaligned(USAGE_SIZE as u32);

            // Empty private heap: bFirstCall returns FALSE with ERROR_SUCCESS and zeroed fields.
            teb::set_last_error(err::ERROR_INVALID_DATA);
            assert_eq!(HeapUsage(h, 0, TRUE, FALSE, odd.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            let u0 = read_usage(odd);
            assert_eq!(u0.cb, USAGE_SIZE as u32);
            assert_eq!(u0.cb_allocated, 0);
            assert_eq!(u0.cb_committed, 0);
            assert!(u0.lp_entries.is_null());
            assert!(u0.lp_added_entries.is_null());
            assert!(u0.lp_removed_entries.is_null());
            assert_eq!(u0.reserved, [0; 8]);

            // Allocate two blocks; continuation call detects both as added and returns TRUE.
            let a = HeapAlloc(h, HEAP_ZERO_MEMORY, 64);
            let b = HeapAlloc(h, HEAP_ZERO_MEMORY, 128);
            assert!(!a.is_null() && !b.is_null());

            assert_eq!(HeapUsage(h, 0, FALSE, FALSE, odd.cast()), TRUE);
            let u1 = read_usage(odd);
            assert_eq!(u1.cb_allocated, 192);
            assert!(u1.cb_committed >= 192);
            assert!(u1.cb_reserved >= u1.cb_committed);
            assert!(u1.cb_max_reserve >= u1.cb_reserved);
            assert!(!u1.lp_entries.is_null());
            assert!(!u1.lp_added_entries.is_null());
            assert!(u1.lp_removed_entries.is_null());
            assert_ne!(u1.reserved[0], 0);
            assert!(u1.reserved[1] >= u1.reserved[2] && u1.reserved[2] > 0);
            let mbi = query_mbi(u1.lp_entries.cast());
            assert_eq!(mbi.ty, MEM_PRIVATE);
            assert_eq!(mbi.state, MEM_COMMIT);
            assert_eq!(mbi.protect, PAGE_READWRITE);

            let entries1 = collect_chain(u1.lp_entries);
            let added1 = collect_chain(u1.lp_added_entries);
            assert_eq!(entries1.len(), 2);
            assert!(entries1.contains(&(a, 64)) && entries1.contains(&(b, 128)));
            assert_eq!(added1, entries1);

            // Second poll with no heap changes returns FALSE + ERROR_SUCCESS; entries still live.
            teb::set_last_error(err::ERROR_INVALID_DATA);
            assert_eq!(HeapUsage(h, 0, FALSE, FALSE, odd.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            let u2 = read_usage(odd);
            assert_eq!(u2.cb_allocated, 192);
            assert_eq!(collect_chain(u2.lp_entries), entries1);
            assert!(u2.lp_added_entries.is_null());
            assert!(u2.lp_removed_entries.is_null());

            // Free `a`, shrink `b` in-place to 48, allocate `c` (256 bytes).
            assert_eq!(HeapFree(h, 0, a), TRUE);
            let b2 = HeapReAlloc(h, HEAP_REALLOC_IN_PLACE_ONLY, b, 48);
            assert_eq!(b2, b);
            let c = HeapAlloc(h, 0, 256);
            assert!(!c.is_null());

            assert_eq!(HeapUsage(h, 0, FALSE, FALSE, odd.cast()), TRUE);
            let u3 = read_usage(odd);
            assert_eq!(u3.cb_allocated, 304);
            let entries3 = collect_chain(u3.lp_entries);
            let added3 = collect_chain(u3.lp_added_entries);
            let removed3 = collect_chain(u3.lp_removed_entries);
            assert_eq!(entries3.len(), 2);
            assert!(entries3.contains(&(b, 48)) && entries3.contains(&(c, 256)));
            assert_eq!(added3.len(), 2);
            assert!(added3.contains(&(b, 48)) && added3.contains(&(c, 256)));
            assert_eq!(removed3.len(), 2);
            assert!(removed3.contains(&(a, 64)) && removed3.contains(&(b, 128)));

            // Protected (read-only) private heap remains queryable with HEAP_NO_SERIALIZE.
            RtlProtectHeap(h, 1);
            assert_eq!(
                HeapUsage(h, HEAP_NO_SERIALIZE, FALSE, FALSE, odd.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            assert_eq!(read_usage(odd).cb_allocated, 304);
            RtlProtectHeap(h, 0);

            // HeapExtend segment contributes to reserved/committed totals.
            let reserved_before = read_usage(odd).cb_reserved;
            let ext = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!ext.is_null());
            assert_eq!(HeapExtend(h, 0, ext, 0x10000), TRUE);
            assert_eq!(HeapUsage(h, 0, FALSE, FALSE, odd.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            assert!(read_usage(odd).cb_reserved >= reserved_before + 0x10000);

            // Free all live blocks: next poll reports removals (TRUE), then settles (FALSE + freed).
            assert_eq!(HeapFree(h, 0, b), TRUE);
            assert_eq!(HeapFree(h, 0, c), TRUE);
            assert_eq!(HeapUsage(h, 0, FALSE, FALSE, odd.cast()), TRUE);
            let u4 = read_usage(odd);
            assert_eq!(u4.cb_allocated, 0);
            assert!(u4.lp_entries.is_null());
            assert!(u4.lp_added_entries.is_null());
            let removed4 = collect_chain(u4.lp_removed_entries);
            assert_eq!(removed4.len(), 2);
            assert!(removed4.contains(&(b, 48)) && removed4.contains(&(c, 256)));
            let removed_buf = u4.lp_removed_entries.cast::<c_void>();

            assert_eq!(HeapUsage(h, 0, FALSE, FALSE, odd.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            let u5 = read_usage(odd);
            assert!(u5.lp_entries.is_null());
            assert!(u5.lp_added_entries.is_null());
            assert!(u5.lp_removed_entries.is_null());
            assert_eq!(u5.reserved, [0; 8]);
            assert_eq!(query_mbi(removed_buf).state, MEM_FREE);

            // HEAP_USAGE_FREE_BUFFER (0x08) in dwFlags is masked off when bLastCall == FALSE.
            let d = HeapAlloc(h, 0, 32);
            assert!(!d.is_null());
            assert_eq!(
                HeapUsage(h, HEAP_ZERO_MEMORY, TRUE, FALSE, odd.cast()),
                TRUE
            );
            let u6 = read_usage(odd);
            assert_eq!(u6.cb_allocated, 32);
            let entries_buf = u6.lp_entries.cast::<c_void>();
            assert_eq!(collect_chain(u6.lp_entries), vec![(d, 32)]);

            // bLastCall = TRUE frees the VM entry buffer and clears pointers/Reserved.
            assert_eq!(HeapUsage(h, 0, FALSE, TRUE, odd.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            let u7 = read_usage(odd);
            assert_eq!(u7.cb_allocated, 32);
            assert!(u7.lp_entries.is_null());
            assert!(u7.lp_added_entries.is_null());
            assert!(u7.lp_removed_entries.is_null());
            assert_eq!(u7.reserved, [0; 8]);
            assert_eq!(query_mbi(entries_buf).state, MEM_FREE);

            // Process heap reports aggregate byte totals with null entry chains.
            let pb = HeapAlloc(GetProcessHeap(), 0, 4096);
            assert!(!pb.is_null());
            assert_eq!(
                HeapUsage(GetProcessHeap(), 0, TRUE, FALSE, odd.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            let up = read_usage(odd);
            assert!(up.cb_allocated >= 4096);
            assert!(up.cb_committed >= up.cb_allocated);
            assert!(up.lp_entries.is_null());
            assert!(up.lp_added_entries.is_null());
            assert!(up.lp_removed_entries.is_null());
            assert_eq!(HeapFree(GetProcessHeap(), 0, pb), TRUE);

            assert_eq!(raw[0], 0xCC);
            assert_eq!(raw[USAGE_SIZE + 1], 0xCC);
            assert_eq!(HeapDestroy(h), TRUE);
            assert_eq!(VirtualFree(ext, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn heap_usage_rejects_invalid_args_bad_buffers_and_forged_or_remapped_sessions() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            assert!(!h.is_null());
            let p = HeapAlloc(h, 0, 64);
            assert!(!p.is_null());

            // Null usage pointer.
            assert_eq!(HeapUsage(h, 0, TRUE, FALSE, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Bad `cb` sizes.
            let mut raw = [0u8; USAGE_SIZE];
            for bad_cb in [0u32, 40, 127, 129] {
                raw[0..4].copy_from_slice(&bad_cb.to_le_bytes());
                assert_eq!(HeapUsage(h, 0, TRUE, FALSE, raw.as_mut_ptr().cast()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // Both bFirstCall and bLastCall truthy (including non-1 truthy values).
            raw[0..4].copy_from_slice(&(USAGE_SIZE as u32).to_le_bytes());
            assert_eq!(HeapUsage(h, 0, TRUE, TRUE, raw.as_mut_ptr().cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(HeapUsage(h, 0, 2, 1, raw.as_mut_ptr().cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Invalid handles.
            assert_eq!(
                HeapUsage(null_mut(), 0, TRUE, FALSE, raw.as_mut_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                HeapUsage(
                    0xdead_0000usize as HANDLE,
                    0,
                    TRUE,
                    FALSE,
                    raw.as_mut_ptr().cast()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Read-only / PAGE_NOACCESS output buffer returns ERROR_NOACCESS.
            let page = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!page.is_null());
            page.cast::<u32>().write_unaligned(USAGE_SIZE as u32);
            let mut old = 0u32;
            assert_eq!(VirtualProtect(page, 4096, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(HeapUsage(h, 0, TRUE, FALSE, page), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(VirtualProtect(page, 4096, PAGE_NOACCESS, &mut old), TRUE);
            assert_eq!(HeapUsage(h, 0, TRUE, FALSE, page), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(VirtualProtect(page, 4096, PAGE_READWRITE, &mut old), TRUE);

            // Forged Reserved[0..3] pointing to caller's own VirtualAlloc must NEVER unmap it.
            let mut forged = HeapUsageBuf {
                cb: USAGE_SIZE as u32,
                _pad: 0,
                cb_allocated: 0,
                cb_committed: 0,
                cb_reserved: 0,
                cb_max_reserve: 0,
                lp_entries: null_mut(),
                lp_added_entries: null_mut(),
                lp_removed_entries: null_mut(),
                reserved: [page as usize, 0x10000, 0x10000, 0, 0, 0, 0, 0],
            }
            .to_bytes();
            assert_eq!(
                HeapUsage(h, 0, FALSE, TRUE, forged.as_mut_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            assert_eq!(query_mbi(page).state, MEM_COMMIT);
            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);

            // If a guest VirtualFrees our entry buffer behind our back and maps a replacement,
            // bLastCall = TRUE must check generation and never unmap the replacement.
            assert_eq!(HeapUsage(h, 0, TRUE, FALSE, raw.as_mut_ptr().cast()), TRUE);
            let live = read_usage(raw.as_ptr());
            let base = live.reserved[0] as *mut c_void;
            assert!(!base.is_null());
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
            let replacement = VirtualAlloc(base, 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert_eq!(HeapUsage(h, 0, FALSE, TRUE, raw.as_mut_ptr().cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            if !replacement.is_null() {
                assert_eq!(query_mbi(replacement).state, MEM_COMMIT);
                assert_eq!(VirtualFree(replacement, 0, MEM_RELEASE), TRUE);
            }

            // A stale copy must not free a live buffer of matching dimensions.
            assert_eq!(HeapUsage(h, 0, TRUE, FALSE, raw.as_mut_ptr().cast()), TRUE);
            let mut stale = read_usage(raw.as_ptr());
            let entries = stale.reserved[0] as *mut c_void;
            stale.reserved[3] ^= 1;
            let mut wrong = stale.to_bytes();
            assert_eq!(
                HeapUsage(h, 0, FALSE, TRUE, wrong.as_mut_ptr().cast()),
                FALSE
            );
            assert_eq!(query_mbi(entries).state, MEM_COMMIT);
            assert_eq!(HeapDestroy(h), TRUE);
            assert_eq!(query_mbi(entries).state, MEM_FREE);
            assert_eq!(HeapUsage(h, 0, TRUE, FALSE, raw.as_mut_ptr().cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }
}
