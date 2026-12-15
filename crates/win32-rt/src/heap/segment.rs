//! VM-backed checked guest segments for private heaps.
//!
//! Private heaps allocate from dedicated `MEM_PRIVATE` guest virtual memory
//! segments rather than the host `libc::malloc` allocator so page-level
//! protection (`RtlProtectHeap`) and caller-supplied segments (`RtlExtendHeap`
//! / `HeapExtend`) work with genuine `VirtualQuery`-observable VM state,
//! never touching host allocator pages or executable pages.

use super::{
    Header, HDR, HEAP_ADD_USER_INFO, HEAP_USER_FLAGS, HEAP_ZERO_MEMORY, INFO_BYTES, MAGIC,
};
use crate::kernel32::memory;
use crate::ntdll::{
    STATUS_ACCESS_VIOLATION, STATUS_CONFLICTING_ADDRESSES, STATUS_INVALID_PARAMETER,
    STATUS_NO_MEMORY,
};
use crate::types::NTSTATUS;

const STATUS_INSUFFICIENT_RESOURCES: NTSTATUS = 0xC000_009Au32 as NTSTATUS;
use std::collections::BTreeMap;
use std::ptr::addr_of_mut;
use std::sync::{Mutex, OnceLock};

pub(super) const PAGE: usize = 0x1000;
#[cfg(target_arch = "x86_64")]
pub(super) const HOST_PAGE: usize = 0x1000;
#[cfg(not(target_arch = "x86_64"))]
pub(super) const HOST_PAGE: usize = 0x4000;
pub(super) const GRANULARITY: usize = 0x10000;
pub(super) const DEFAULT_SEGMENT_RESERVE: usize = 0x10_0000; // 1 MiB virtual reservation
pub(super) const MAX_SEGMENTS: usize = 64;
const LARGE_OVERFLOW_RELEASE_THRESHOLD: usize = DEFAULT_SEGMENT_RESERVE;

#[inline]
pub(super) fn align_up(value: usize, align: usize) -> Option<usize> {
    let mask = align - 1;
    value.checked_add(mask).map(|v| v & !mask)
}

#[inline]
pub(super) fn slot_bytes(total: usize) -> Option<usize> {
    align_up(total.max(HDR), 16)
}

/// Leaf lock mapping private-heap user pointers to the owner and VM identity for
/// handle-less probes (`heap::is_ours`, `heap::size`, `heap::free`, `heap::realloc`).
/// Lock order is strictly `heap::custom_heaps` -> `PRIVATE_BLOCKS`.
fn private_blocks() -> &'static Mutex<BTreeMap<usize, (u32, BlockMeta)>> {
    static MAP: OnceLock<Mutex<BTreeMap<usize, (u32, BlockMeta)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Leaf lock tracking live user-attached segment ranges `[base, end)` across
/// all private heaps to prevent overlapping or duplicate attachment.
/// Lock order is strictly `heap::custom_heaps` -> `ATTACHED_USER_SEGMENTS`.
fn attached_user_segments() -> &'static Mutex<BTreeMap<usize, usize>> {
    static MAP: OnceLock<Mutex<BTreeMap<usize, usize>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub(super) fn register_private_block(user_addr: usize, heap_id: u32, meta: BlockMeta) {
    crate::thread::defer_lock(private_blocks()).insert(user_addr, (heap_id, meta));
}

pub(super) fn unregister_private_block(user_addr: usize) {
    crate::thread::defer_lock(private_blocks()).remove(&user_addr);
}

pub(super) fn unregister_private_blocks(heap_id: u32, addrs: impl IntoIterator<Item = usize>) {
    let mut map = crate::thread::defer_lock(private_blocks());
    for addr in addrs {
        if map.get(&addr).is_some_and(|&(id, _)| id == heap_id) {
            map.remove(&addr);
        }
    }
}

pub(super) fn lookup_private_block(user_addr: usize) -> Option<(u32, BlockMeta)> {
    crate::thread::defer_lock(private_blocks())
        .get(&user_addr)
        .copied()
}

pub(super) fn containing_private_block(addr: usize) -> Option<(usize, u32, BlockMeta)> {
    let blocks = crate::thread::defer_lock(private_blocks());
    let (&base, &(id, meta)) = blocks.range(..=addr).next_back()?;
    (addr - base < meta.slot_len.checked_sub(super::HDR)?).then_some((base, id, meta))
}

fn ranges_overlap(map: &BTreeMap<usize, usize>, start: usize, end: usize) -> bool {
    if let Some((&_prev_start, &prev_end)) = map.range(..=start).next_back() {
        if prev_end > start {
            return true;
        }
    }
    if let Some((&next_start, _)) = map.range(start..).next() {
        if next_start < end {
            return true;
        }
    }
    false
}

pub(super) fn claim_user_segment_range(start: usize, end: usize) -> Result<(), NTSTATUS> {
    let mut map = crate::thread::defer_lock(attached_user_segments());
    if ranges_overlap(&map, start, end) {
        return Err(STATUS_CONFLICTING_ADDRESSES);
    }
    map.insert(start, end);
    Ok(())
}

pub(super) fn release_user_segment_ranges(bases: impl IntoIterator<Item = usize>) {
    let mut map = crate::thread::defer_lock(attached_user_segments());
    for base in bases {
        map.remove(&base);
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct BlockMeta {
    pub(super) reservation: memory::GuestReservation,
    pub(super) seg_id: u64,
    pub(super) offset: usize,
    pub(super) slot_len: usize,
}

pub(super) enum SegmentBacking {
    /// Owned by the private heap via `memory::reserve_guest_owned`.
    /// Unmapped on `HeapDestroy` through `memory::release_guest_owned`.
    Owned {
        reservation: memory::GuestReservation,
        committed: usize,
    },
    /// Supplied by guest via `RtlExtendHeap` / `HeapExtend` (`HEAP_SEGMENT_USER_ALLOCATED`).
    /// Never unmapped by `HeapDestroy`; provenance is re-checked before every use.
    User {
        base: usize,
        size: usize,
        reservation: memory::GuestReservation,
    },
}

pub(super) struct HeapSegment {
    pub(super) id: u64,
    pub(super) backing: SegmentBacking,
    /// Coalesced free spans inside `[0, committed_size())`: `offset -> len`.
    free_by_offset: BTreeMap<usize, usize>,
    pub(super) live_count: usize,
    pub(super) protected_by_us: bool,
}

impl HeapSegment {
    pub(super) unsafe fn new_code_block(id: u64, len: usize) -> Result<Self, NTSTATUS> {
        let reservation = memory::allocate_code_heap_block(len).map_err(|_| STATUS_NO_MEMORY)?;
        let committed = reservation.size();
        Ok(Self {
            id,
            backing: SegmentBacking::Owned { reservation, committed },
            free_by_offset: BTreeMap::from([(0, committed)]),
            live_count: 0,
            protected_by_us: false,
        })
    }

    pub(super) unsafe fn new_owned(
        id: u64,
        reserve_hint: usize,
        initial_commit: usize,
    ) -> Result<Self, NTSTATUS> {
        let reserve = align_up(
            reserve_hint.max(initial_commit).max(GRANULARITY),
            GRANULARITY,
        )
        .ok_or(STATUS_NO_MEMORY)?;
        let reservation = memory::reserve_guest_owned(reserve).map_err(|_| STATUS_NO_MEMORY)?;
        let mut seg = Self {
            id,
            backing: SegmentBacking::Owned {
                reservation,
                committed: 0,
            },
            free_by_offset: BTreeMap::new(),
            live_count: 0,
            protected_by_us: false,
        };
        if initial_commit > 0 {
            let commit = align_up(initial_commit, HOST_PAGE)
                .ok_or(STATUS_NO_MEMORY)?
                .min(reservation.size());
            if reservation.commit(0, commit).is_err() {
                let _ = memory::release_guest_owned(reservation);
                return Err(STATUS_NO_MEMORY);
            }
            if let SegmentBacking::Owned { committed, .. } = &mut seg.backing {
                *committed = commit;
            }
            seg.free_by_offset.insert(0, commit);
        }
        Ok(seg)
    }

    pub(super) fn new_user(
        id: u64,
        base: usize,
        size: usize,
        reservation: memory::GuestReservation,
    ) -> Self {
        let mut free_by_offset = BTreeMap::new();
        free_by_offset.insert(0, size);
        Self {
            id,
            backing: SegmentBacking::User {
                base,
                size,
                reservation,
            },
            free_by_offset,
            live_count: 0,
            protected_by_us: false,
        }
    }

    #[inline]
    pub(super) fn base(&self) -> usize {
        match &self.backing {
            SegmentBacking::Owned { reservation, .. } => reservation.base(),
            SegmentBacking::User { base, .. } => *base,
        }
    }

    #[inline]
    pub(super) fn reserved_size(&self) -> usize {
        match &self.backing {
            SegmentBacking::Owned { reservation, .. } => reservation.size(),
            SegmentBacking::User { size, .. } => *size,
        }
    }

    #[inline]
    pub(super) fn committed_size(&self) -> usize {
        match &self.backing {
            SegmentBacking::Owned { committed, .. } => *committed,
            SegmentBacking::User { size, .. } => *size,
        }
    }

    #[inline]
    pub(super) fn is_user(&self) -> bool {
        matches!(self.backing, SegmentBacking::User { .. })
    }

    #[inline]
    pub(super) fn contains_range(&self, start: usize, end: usize) -> bool {
        let seg_start = self.base();
        let seg_end = seg_start.saturating_add(self.reserved_size());
        start < seg_end && seg_start < end
    }

    pub(super) fn insert_free(&mut self, mut offset: usize, mut len: usize) {
        if len == 0 {
            return;
        }
        if let Some((&prev_off, &prev_len)) = self.free_by_offset.range(..=offset).next_back() {
            if prev_off + prev_len == offset {
                self.free_by_offset.remove(&prev_off);
                offset = prev_off;
                len += prev_len;
            }
        }
        if let Some(&next_len) = self.free_by_offset.get(&(offset + len)) {
            self.free_by_offset.remove(&(offset + len));
            len += next_len;
        }
        self.free_by_offset.insert(offset, len);
    }

    fn find_free_offset(&self, slot_len: usize) -> Option<(usize, usize)> {
        self.free_by_offset
            .iter()
            .find(|(_, &len)| len >= slot_len)
            .map(|(&off, &len)| (off, len))
    }

    fn take_free_at(&mut self, offset: usize, free_len: usize, slot_len: usize) {
        self.free_by_offset.remove(&offset);
        if free_len > slot_len {
            self.free_by_offset
                .insert(offset + slot_len, free_len - slot_len);
        }
    }

    pub(super) fn shrink_live_in_place(
        &mut self,
        offset: usize,
        old_slot_len: usize,
        new_slot_len: usize,
    ) {
        if old_slot_len > new_slot_len {
            self.insert_free(offset + new_slot_len, old_slot_len - new_slot_len);
        }
    }

    /// Run a short host-side write inside `[base + offset, base + offset + len)`
    /// while holding VM provenance verification so a concurrent guest `VirtualFree`
    /// or `VirtualProtect` cannot race with our access.
    pub(super) fn with_rw<R>(
        &self,
        offset: usize,
        len: usize,
        action: impl FnOnce() -> R,
    ) -> Option<R> {
        let end_off = offset.checked_add(len)?;
        if len == 0 || end_off > self.committed_size() {
            return None;
        }
        memory::with_heap_spans(
            &[(self.reservation(), self.base() + offset, len, true)],
            action,
        )
    }

    pub(super) fn reservation(&self) -> memory::GuestReservation {
        match self.backing {
            SegmentBacking::Owned { reservation, .. }
            | SegmentBacking::User { reservation, .. } => reservation,
        }
    }

    pub(super) unsafe fn try_alloc(
        &mut self,
        heap_short_id: u16,
        size: usize,
        flags: u32,
        slot_len: usize,
    ) -> Option<(usize, BlockMeta)> {
        if let Some((offset, free_len)) = self.find_free_offset(slot_len) {
            if self.initialize_slot(offset, slot_len, heap_short_id, size, flags) {
                self.take_free_at(offset, free_len, slot_len);
                self.live_count += 1;
                let user_addr = self.base() + offset + HDR;
                return Some((
                    user_addr,
                    BlockMeta {
                        reservation: self.reservation(),
                        seg_id: self.id,
                        offset,
                        slot_len,
                    },
                ));
            }
            return None;
        }
        if !self.try_commit_for(slot_len) {
            return None;
        }
        let (offset, free_len) = self.find_free_offset(slot_len)?;
        if self.initialize_slot(offset, slot_len, heap_short_id, size, flags) {
            self.take_free_at(offset, free_len, slot_len);
            self.live_count += 1;
            let user_addr = self.base() + offset + HDR;
            Some((
                user_addr,
                BlockMeta {
                    reservation: self.reservation(),
                    seg_id: self.id,
                    offset,
                    slot_len,
                },
            ))
        } else {
            None
        }
    }

    unsafe fn initialize_slot(
        &self,
        offset: usize,
        slot_len: usize,
        heap_short_id: u16,
        size: usize,
        flags: u32,
    ) -> bool {
        let base_ptr = (self.base() + offset) as *mut u8;
        let zero = flags & HEAP_ZERO_MEMORY != 0;
        let user_info = flags & HEAP_ADD_USER_INFO != 0;
        let user_flags = ((flags & HEAP_USER_FLAGS) >> 8) as u8;
        self.with_rw(offset, slot_len, || {
            let h = base_ptr.cast::<Header>();
            h.write_unaligned(Header {
                size,
                magic: MAGIC,
                user_info: user_info as u8,
                user_flags,
                heap: heap_short_id,
            });
            if zero && size > 0 {
                base_ptr.add(HDR).write_bytes(0, size);
            }
            if user_info {
                base_ptr.add(HDR + size).write_bytes(0, INFO_BYTES);
            }
        })
        .is_some()
    }

    unsafe fn try_commit_for(&mut self, slot_len: usize) -> bool {
        let SegmentBacking::Owned {
            reservation,
            committed,
        } = &mut self.backing
        else {
            return false;
        };
        let remaining = reservation.size().saturating_sub(*committed);
        if remaining == 0 {
            return false;
        }
        let tail_free = self
            .free_by_offset
            .range(..=*committed)
            .next_back()
            .filter(|(&off, &len)| off + len == *committed)
            .map_or(0, |(_, &len)| len);
        let need = slot_len.saturating_sub(tail_free);
        if need == 0 || need > remaining {
            return false;
        }
        let Some(grow) = align_up(need, HOST_PAGE).map(|g| g.min(remaining)) else {
            return false;
        };
        if tail_free.saturating_add(grow) < slot_len {
            return false;
        }
        if reservation.commit(*committed, grow).is_err() {
            return false;
        }
        let old = *committed;
        *committed += grow;
        self.insert_free(old, grow);
        true
    }
}

/// Keep the original VirtualAlloc identity even if the caller releases and
/// remaps the same address while the heap is live.
pub(super) fn validate_user_segment(
    base: usize,
    size: usize,
) -> Result<memory::GuestReservation, NTSTATUS> {
    if base == 0 || size < PAGE || (base | size) & (PAGE - 1) != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    memory::borrow_heap_range(base, size).ok_or(STATUS_INVALID_PARAMETER)
}

/// Choose reservation size for a new heap-owned VM segment.
pub(super) fn choose_owned_reserve(
    heap_limit: usize,
    existing_owned: usize,
    slot_len: usize,
) -> Option<usize> {
    let min_reserve = align_up(slot_len.max(GRANULARITY), GRANULARITY)?;
    if heap_limit != usize::MAX {
        // Fixed heap: size initial owned segment to the rounded limit so an
        // exhausted fixed heap fills it and directs post-extend allocs into
        // the newly attached segment.
        let target = align_up(heap_limit.max(GRANULARITY), GRANULARITY)?.max(min_reserve);
        return Some(target);
    }
    let base_scale = DEFAULT_SEGMENT_RESERVE
        .checked_shl((existing_owned.min(4)) as u32)
        .unwrap_or(DEFAULT_SEGMENT_RESERVE * 16);
    Some(base_scale.max(min_reserve))
}

/// Code blocks always retire their VM generation, even for the last block.
pub(super) fn take_releasable_overflow(
    segments: &mut Vec<HeapSegment>,
    seg_id: u64,
    code_heap: bool,
) -> Option<memory::GuestReservation> {
    let owned_count = segments.iter().filter(|s| !s.is_user()).count();
    if !code_heap && owned_count <= 1 {
        return None;
    }
    let pos = segments.iter().position(|s| {
        s.id == seg_id
            && !s.is_user()
            && s.live_count == 0
            && !s.protected_by_us
            && (code_heap || s.reserved_size() > LARGE_OVERFLOW_RELEASE_THRESHOLD)
    })?;
    let removed = segments.remove(pos);
    match removed.backing {
        SegmentBacking::Owned { reservation, .. } => Some(reservation),
        SegmentBacking::User { .. } => None,
    }
}

/// Release all owned segments of a destroyed private heap without touching
/// user-attached segment mappings (`HEAP_SEGMENT_USER_ALLOCATED`).
pub(super) unsafe fn release_destroyed_segments(
    segments: Vec<HeapSegment>,
    was_protected: bool,
    live_blocks: &BTreeMap<usize, Option<BlockMeta>>,
) {
    for seg in segments {
        match seg.backing {
            SegmentBacking::Owned { reservation, .. } => {
                // `release_guest_owned` validates host-only generation under VM lock
                // and safely unmaps even if the segment is currently PAGE_READONLY.
                let _ = memory::release_guest_owned(reservation);
            }
            SegmentBacking::User { .. } => {
                // Caller owns this VM reservation; never unmap it. If writable and
                // still intact, poison live block headers so stale probes reject them.
                if !was_protected && !seg.protected_by_us {
                    for (&user_addr, &meta) in live_blocks {
                        let Some(meta) = meta else { continue };
                        if meta.seg_id != seg.id {
                            continue;
                        }
                        let h = (user_addr - HDR) as *mut Header;
                        let _ = seg.with_rw(meta.offset, HDR, || {
                            addr_of_mut!((*h).magic).write_unaligned(0xDEAD_BEEF);
                        });
                    }
                }
            }
        }
    }
}

/// Ensure attaching a segment respects the per-heap segment limit.
pub(super) fn check_segment_capacity(current: usize) -> Result<(), NTSTATUS> {
    if current >= MAX_SEGMENTS {
        Err(STATUS_INSUFFICIENT_RESOURCES)
    } else {
        Ok(())
    }
}

/// Helper to fail clearly on read-only heap mutations.
#[inline]
pub(super) fn check_writable_heap(protected: bool) -> Result<(), NTSTATUS> {
    if protected {
        Err(STATUS_ACCESS_VIOLATION)
    } else {
        Ok(())
    }
}
