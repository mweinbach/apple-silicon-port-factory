//! Process-local GPU virtual address space and batched page-table update state.
//!
//! Tracks guest-local GPU VA reservations (`VaOrigin::Reserved`), direct
//! allocation mappings (`VaOrigin::DirectMap`), per-interval page mappings
//! (`VaMapping`), and monitored-fence-gated `UpdateGpuVirtualAddress` queues.
//! No host GPU page tables or kernel driver interfaces are touched; every
//! allocation mapping points only to a validated guest `EXISTINGHEAP` token.

use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub(in crate::misc::win32u) const PAGE_SIZE: u64 = 4096;
pub(in crate::misc::win32u) const RESERVE_GRANULARITY: u64 = 64 * 1024;
pub(in crate::misc::win32u) const GPU_VA_MIN: u64 = 0x0000_0000_0001_0000;
pub(in crate::misc::win32u) const GPU_VA_MAX: u64 = 0x0000_0100_0000_0000; // 1 TiB (40-bit WDDM 2.0 VA space)

pub(in crate::misc::win32u) const PROT_WRITE: u64 = 1 << 0;
pub(in crate::misc::win32u) const PROT_EXECUTE: u64 = 1 << 1;
pub(in crate::misc::win32u) const PROT_ZERO: u64 = 1 << 2;
pub(in crate::misc::win32u) const PROT_NO_ACCESS: u64 = 1 << 3;
pub(in crate::misc::win32u) const PROT_KNOWN_UMD: u64 =
    PROT_WRITE | PROT_EXECUTE | PROT_ZERO | PROT_NO_ACCESS;

const MAX_PENDING_UPDATES: usize = 1024;
pub(in crate::misc::win32u) const MAX_BATCH_SEGMENTS: usize = 65_536;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::misc::win32u) enum UnmappedState {
    NoAccess,
    Zero,
}

impl UnmappedState {
    pub(in crate::misc::win32u) fn target(self) -> MappingTarget {
        match self {
            Self::NoAccess => MappingTarget::NoAccess,
            Self::Zero => MappingTarget::Zero,
        }
    }

    pub(in crate::misc::win32u) fn protection(self) -> u64 {
        match self {
            Self::NoAccess => PROT_NO_ACCESS,
            Self::Zero => PROT_ZERO,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::misc::win32u) enum VaOrigin {
    Reserved {
        id: u64,
        default_state: UnmappedState,
    },
    DirectMap {
        owner_allocation: Option<u32>,
    },
}

#[derive(Clone, Copy, Debug)]
pub(in crate::misc::win32u) struct VaRange {
    pub(in crate::misc::win32u) luid: u64,
    pub(in crate::misc::win32u) end: u64,
    pub(in crate::misc::win32u) origin: VaOrigin,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::misc::win32u) enum MappingTarget {
    NoAccess,
    Zero,
    Allocation {
        device: u32,
        token: u32,
        alloc_offset: u64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::misc::win32u) struct VaMapping {
    pub(in crate::misc::win32u) luid: u64,
    pub(in crate::misc::win32u) end: u64,
    pub(in crate::misc::win32u) target: MappingTarget,
    pub(in crate::misc::win32u) protection: u64,
    pub(in crate::misc::win32u) driver_protection: u64,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::misc::win32u) enum ParsedVaOp {
    Map {
        base: u64,
        size: u64,
        device: u32,
        allocation: u32,
        alloc_offset: u64,
        alloc_size: u64,
        protection: u64,
        driver_protection: u64,
    },
    SetSpecial {
        base: u64,
        size: u64,
        state: UnmappedState,
        protection: u64,
        driver_protection: u64,
    },
    Copy {
        src: u64,
        dst: u64,
        size: u64,
    },
}

pub(in crate::misc::win32u) struct PendingVaUpdate {
    pub(in crate::misc::win32u) device: u32,
    pub(in crate::misc::win32u) context: u32,
    pub(in crate::misc::win32u) luid: u64,
    pub(in crate::misc::win32u) fence: Arc<sync::Object>,
    pub(in crate::misc::win32u) wait_value: u64,
    pub(in crate::misc::win32u) ops: Vec<ParsedVaOp>,
}

#[derive(Default)]
pub(in crate::misc::win32u) struct Space {
    next_reservation_id: u64,
    pub(in crate::misc::win32u) ranges: BTreeMap<u64, VaRange>,
    pub(in crate::misc::win32u) mappings: BTreeMap<u64, VaMapping>,
    pub(in crate::misc::win32u) pending_updates: Vec<PendingVaUpdate>,
}

fn align_up(value: u64, align: u64) -> Option<u64> {
    let rem = value % align;
    if rem == 0 {
        Some(value)
    } else {
        value.checked_add(align - rem)
    }
}

impl Space {
    pub(in crate::misc::win32u) fn alloc_reservation_id(&mut self) -> u64 {
        self.next_reservation_id = self.next_reservation_id.wrapping_add(1).max(1);
        self.next_reservation_id
    }

    pub(in crate::misc::win32u) fn intersects_any(&self, luid: u64, start: u64, end: u64) -> bool {
        if let Some((_, prev)) = self.ranges.range(..start).next_back() {
            if prev.luid == luid && prev.end > start {
                return true;
            }
        }
        self.ranges
            .range(start..end)
            .any(|(_, r)| r.luid == luid)
    }

    /// Returns `(range_base, VaRange)` if `[start, end)` is wholly contained
    /// within a single existing range on `luid`.
    pub(in crate::misc::win32u) fn containing_range(
        &self,
        luid: u64,
        start: u64,
        end: u64,
    ) -> Option<(u64, VaRange)> {
        let (&base, &range) = self.ranges.range(..=start).next_back()?;
        if range.luid == luid && base <= start && end <= range.end {
            Some((base, range))
        } else {
            None
        }
    }

    pub(in crate::misc::win32u) fn containing_reserved_id(
        &self,
        luid: u64,
        start: u64,
        end: u64,
    ) -> Option<u64> {
        let (_, range) = self.containing_range(luid, start, end)?;
        match range.origin {
            VaOrigin::Reserved { id, .. } => Some(id),
            VaOrigin::DirectMap { .. } => None,
        }
    }

    pub(in crate::misc::win32u) fn find_free_va(
        &self,
        luid: u64,
        min_addr: u64,
        max_addr: u64,
        size: u64,
        align: u64,
    ) -> Result<u64> {
        let eff_min = align_up(min_addr.max(GPU_VA_MIN), align).ok_or(NO_MEMORY)?;
        let eff_max = if max_addr == 0 {
            GPU_VA_MAX
        } else {
            max_addr.min(GPU_VA_MAX)
        };
        if eff_min >= eff_max || size > eff_max - eff_min {
            return Err(NO_MEMORY);
        }
        let mut cursor = eff_min;
        for (&r_start, r) in &self.ranges {
            if r.luid != luid || r.end <= cursor {
                continue;
            }
            if r_start >= cursor {
                let gap = r_start - cursor;
                if gap >= size && cursor.checked_add(size).is_some_and(|e| e <= eff_max) {
                    return Ok(cursor);
                }
            }
            let Some(next) = align_up(r.end.max(cursor), align) else {
                return Err(NO_MEMORY);
            };
            cursor = next;
            if cursor >= eff_max || size > eff_max - cursor {
                return Err(NO_MEMORY);
            }
        }
        if cursor.checked_add(size).is_some_and(|e| e <= eff_max) {
            Ok(cursor)
        } else {
            Err(NO_MEMORY)
        }
    }

    pub(in crate::misc::win32u) fn set_mapping(
        &mut self,
        luid: u64,
        start: u64,
        end: u64,
        target: MappingTarget,
        protection: u64,
        driver_protection: u64,
    ) {
        self.clear_mappings(luid, start, end);
        self.mappings.insert(
            start,
            VaMapping {
                luid,
                end,
                target,
                protection,
                driver_protection,
            },
        );
    }

    pub(in crate::misc::win32u) fn clear_mappings(&mut self, luid: u64, start: u64, end: u64) {
        let mut to_remove = Vec::new();
        let mut to_insert = Vec::new();

        if let Some((&m_start, &m)) = self.mappings.range(..start).next_back() {
            if m.luid == luid && m.end > start {
                to_remove.push(m_start);
                to_insert.push((
                    m_start,
                    VaMapping {
                        end: start,
                        ..m
                    },
                ));
                if m.end > end {
                    let right_target = advance_target(m.target, end - m_start);
                    to_insert.push((
                        end,
                        VaMapping {
                            target: right_target,
                            ..m
                        },
                    ));
                }
            }
        }

        for (&m_start, &m) in self.mappings.range(start..end) {
            if m.luid != luid {
                continue;
            }
            to_remove.push(m_start);
            if m.end > end {
                let right_target = advance_target(m.target, end - m_start);
                to_insert.push((
                    end,
                    VaMapping {
                        target: right_target,
                        ..m
                    },
                ));
            }
        }

        for key in to_remove {
            self.mappings.remove(&key);
        }
        for (key, value) in to_insert {
            self.mappings.insert(key, value);
        }
    }

    pub(in crate::misc::win32u) fn copy_mappings(
        &mut self,
        luid: u64,
        src: u64,
        dst: u64,
        size: u64,
    ) {
        if src == dst || size == 0 {
            return;
        }
        let src_end = src + size;
        let mut snapshot = Vec::new();

        if let Some((&m_start, &m)) = self.mappings.range(..src).next_back() {
            if m.luid == luid && m.end > src {
                let slice_end = m.end.min(src_end);
                snapshot.push((
                    0u64,
                    slice_end - src,
                    advance_target(m.target, src - m_start),
                    m.protection,
                    m.driver_protection,
                ));
            }
        }
        for (&m_start, &m) in self.mappings.range(src..src_end) {
            if m.luid != luid {
                continue;
            }
            let slice_end = m.end.min(src_end);
            snapshot.push((
                m_start - src,
                slice_end - src,
                m.target,
                m.protection,
                m.driver_protection,
            ));
        }

        self.clear_mappings(luid, dst, dst + size);
        for (rel_start, rel_end, target, protection, driver_protection) in snapshot {
            self.mappings.insert(
                dst + rel_start,
                VaMapping {
                    luid,
                    end: dst + rel_end,
                    target,
                    protection,
                    driver_protection,
                },
            );
        }
    }

    /// Frees `[start, end)` from `ranges` and `mappings`. Every byte in
    /// `[start, end)` must already be covered by ranges on `luid`.
    pub(in crate::misc::win32u) fn free_range(&mut self, luid: u64, start: u64, end: u64) -> Result {
        // First verify full coverage before mutating anything.
        let mut cursor = start;
        if let Some((&_r_start, &r)) = self.ranges.range(..start).next_back() {
            if r.luid == luid && r.end > cursor {
                cursor = r.end.min(end);
            }
        }
        for (&r_start, &r) in self.ranges.range(start..end) {
            if r.luid != luid {
                continue;
            }
            if r_start > cursor {
                return Err(INVALID);
            }
            if r.end > cursor {
                cursor = r.end.min(end);
            }
        }
        if cursor < end {
            return Err(INVALID);
        }

        // Now split/remove covered ranges.
        let mut to_remove = Vec::new();
        let mut to_insert = Vec::new();
        if let Some((&r_start, &r)) = self.ranges.range(..start).next_back() {
            if r.luid == luid && r.end > start {
                to_remove.push(r_start);
                to_insert.push((r_start, VaRange { end: start, ..r }));
                if r.end > end {
                    to_insert.push((end, r));
                }
            }
        }
        for (&r_start, &r) in self.ranges.range(start..end) {
            if r.luid != luid {
                continue;
            }
            to_remove.push(r_start);
            if r.end > end {
                to_insert.push((end, r));
            }
        }
        for key in to_remove {
            self.ranges.remove(&key);
        }
        for (key, value) in to_insert {
            self.ranges.insert(key, value);
        }
        self.clear_mappings(luid, start, end);
        Ok(())
    }

    pub(in crate::misc::win32u) fn unmap_allocation(&mut self, token: u32) {
        // 1. Auto-free DirectMap ranges owned by this allocation (WDK contract).
        let owned_direct: Vec<(u64, u64, u64)> = self
            .ranges
            .iter()
            .filter_map(|(&base, &r)| match r.origin {
                VaOrigin::DirectMap {
                    owner_allocation: Some(t),
                } if t == token => Some((r.luid, base, r.end)),
                _ => None,
            })
            .collect();
        for (luid, base, end) in owned_direct {
            self.ranges.remove(&base);
            self.clear_mappings(luid, base, end);
        }

        // 2. Revert any remaining mappings referencing this allocation (e.g.
        //    inside Reserved ranges or remapped DirectMaps) to the range's
        //    unmapped state.
        let stale: Vec<(u64, u64, u64)> = self
            .mappings
            .iter()
            .filter_map(|(&base, &m)| match m.target {
                MappingTarget::Allocation { token: t, .. } if t == token => {
                    Some((m.luid, base, m.end))
                }
                _ => None,
            })
            .collect();
        for (luid, base, end) in stale {
            let state = self
                .containing_range(luid, base, end)
                .map(|(_, r)| match r.origin {
                    VaOrigin::Reserved { default_state, .. } => default_state,
                    VaOrigin::DirectMap { .. } => UnmappedState::NoAccess,
                })
                .unwrap_or(UnmappedState::NoAccess);
            self.set_mapping(luid, base, end, state.target(), state.protection(), 0);
        }
    }

    pub(in crate::misc::win32u) fn remove_context(&mut self, context: u32) {
        self.pending_updates.retain(|u| u.context != context);
    }

    pub(in crate::misc::win32u) fn remove_device(&mut self, device: u32) {
        self.pending_updates.retain(|u| u.device != device);
    }

    pub(in crate::misc::win32u) fn push_pending_update(
        &mut self,
        update: PendingVaUpdate,
    ) -> Result {
        if self.pending_updates.len() >= MAX_PENDING_UPDATES {
            return Err(NO_MEMORY);
        }
        self.pending_updates
            .try_reserve(1)
            .map_err(|_| NO_MEMORY)?;
        self.pending_updates.push(update);
        Ok(())
    }

    pub(in crate::misc::win32u) fn apply_ops(
        &mut self,
        luid: u64,
        ops: &[ParsedVaOp],
        allocations: &HashMap<u32, allocation::Allocation>,
    ) {
        for &op in ops {
            match op {
                ParsedVaOp::Map {
                    base,
                    size,
                    device,
                    allocation,
                    alloc_offset,
                    alloc_size,
                    protection,
                    driver_protection,
                } => {
                    // Per WDK FreeGpuVirtualAddress remarks, pending updates to
                    // freed virtual address ranges are ignored.
                    if self.containing_reserved_id(luid, base, base + size).is_none() {
                        continue;
                    }
                    let Some(alloc) = allocations.get(&allocation) else {
                        continue;
                    };
                    if alloc.device != device
                        || alloc_offset
                            .checked_add(alloc_size)
                            .is_none_or(|e| e > alloc.byte_len() as u64)
                    {
                        continue;
                    }
                    let mut offset = 0u64;
                    while offset < size {
                        let seg_base = base + offset;
                        let seg_end = seg_base + alloc_size;
                        self.set_mapping(
                            luid,
                            seg_base,
                            seg_end,
                            MappingTarget::Allocation {
                                device,
                                token: allocation,
                                alloc_offset,
                            },
                            protection,
                            driver_protection,
                        );
                        offset += alloc_size;
                    }
                }
                ParsedVaOp::SetSpecial {
                    base,
                    size,
                    state,
                    protection,
                    driver_protection,
                } => {
                    if self.containing_reserved_id(luid, base, base + size).is_none() {
                        continue;
                    }
                    self.set_mapping(
                        luid,
                        base,
                        base + size,
                        state.target(),
                        protection,
                        driver_protection,
                    );
                }
                ParsedVaOp::Copy { src, dst, size } => {
                    if self.containing_reserved_id(luid, src, src + size).is_none()
                        || self.containing_reserved_id(luid, dst, dst + size).is_none()
                    {
                        continue;
                    }
                    self.copy_mappings(luid, src, dst, size);
                }
            }
        }
    }

    /// Checks whether every byte in `[addr, addr + len)` is mapped in `luid`'s
    /// GPU VA space to live, non-offered, guest-mapped allocation backing.
    pub(in crate::misc::win32u) fn is_mapped_backed(
        &self,
        luid: u64,
        addr: u64,
        len: u64,
        allocations: &HashMap<u32, allocation::Allocation>,
    ) -> bool {
        let Some(end) = addr.checked_add(len) else {
            return false;
        };
        if addr == 0 || len == 0 {
            return false;
        }
        let mut cursor = addr;
        while cursor < end {
            let Some((&m_base, &m)) = self.mappings.range(..=cursor).next_back() else {
                return false;
            };
            if m.luid != luid || m.end <= cursor {
                return false;
            }
            if m.protection & (PROT_ZERO | PROT_NO_ACCESS) != 0 {
                return false;
            }
            let MappingTarget::Allocation {
                token,
                alloc_offset,
                ..
            } = m.target
            else {
                return false;
            };
            let Some(alloc) = allocations.get(&token) else {
                return false;
            };
            if alloc.offered || !alloc.is_mapped() {
                return false;
            }
            let slice_end = m.end.min(end);
            let rel_end = slice_end - m_base;
            if alloc_offset
                .checked_add(rel_end)
                .is_none_or(|e| e > alloc.byte_len() as u64)
            {
                return false;
            }
            cursor = slice_end;
        }
        true
    }
}

fn advance_target(target: MappingTarget, delta: u64) -> MappingTarget {
    match target {
        MappingTarget::Allocation {
            device,
            token,
            alloc_offset,
        } => MappingTarget::Allocation {
            device,
            token,
            alloc_offset: alloc_offset.saturating_add(delta),
        },
        other => other,
    }
}

impl Registry {
    pub(super) fn drain_ready_va_updates(&mut self) -> bool {
        let Some(pos) = self
            .va
            .pending_updates
            .iter()
            .position(|u| u.fence.value.load(Ordering::Acquire) >= u.wait_value)
        else {
            return false;
        };
        let update = self.va.pending_updates.remove(pos);
        self.va.apply_ops(update.luid, &update.ops, &self.allocations);
        let next_value = update.wait_value.saturating_add(1);
        update.fence.value.fetch_max(next_value, Ordering::AcqRel);
        true
    }
}
