//! Guest-local WDDM 2.x GPU virtual address space, allocation property,
//! commitment trimming, heap-transition flush, and virtual-addressing command
//! submission syscalls for `win32u.dll`.
//!
//! # Primary references
//! - Microsoft WDK `shared/d3dukmdt.h` and `km/d3dkmthk.h` (WDDM 2.0–2.3):
//!   - `D3DDDI_RESERVEGPUVIRTUALADDRESS` (`NtGdiDdDDIReserveGpuVirtualAddress`)
//!   - `D3DDDI_MAPGPUVIRTUALADDRESS` (`NtGdiDdDDIMapGpuVirtualAddress`)
//!   - `D3DKMT_FREEGPUVIRTUALADDRESS` (`NtGdiDdDDIFreeGpuVirtualAddress`)
//!   - `D3DKMT_UPDATEGPUVIRTUALADDRESS`, `D3DDDI_UPDATEGPUVIRTUALADDRESS_OPERATION`
//!     (`NtGdiDdDDIUpdateGpuVirtualAddress`)
//!   - `D3DDDI_UPDATEALLOCPROPERTY`, `D3DDDI_UPDATEALLOCPROPERTY_FLAGS`,
//!     `D3DDDI_SEGMENTPREFERENCE` (`NtGdiDdDDIUpdateAllocationProperty`)
//!   - `D3DKMT_FLUSHHEAPTRANSITIONS` (`NtGdiDdDDIFlushHeapTransitions`)
//!   - `D3DKMT_TRIMPROCESSCOMMITMENT`, `D3DKMT_TRIMPROCESSCOMMITMENT_FLAGS`
//!     (`NtGdiDdDDITrimProcessCommitment`)
//!   - `D3DKMT_SUBMITCOMMAND`, `D3DKMT_SUBMITCOMMANDFLAGS` (`NtGdiDdDDISubmitCommand`)
//!   - `D3DKMT_SUBMITCOMMANDTOHWQUEUE` (`NtGdiDdDDISubmitCommandToHwQueue`)
//! - Microsoft Learn WDK DDI remarks (`MicrosoftDocs/windows-driver-docs-ddi`).
//!
//! # Documented limits
//! - GPU virtual addresses belong to a process-local 40-bit guest VA table
//!   (`[0x1_0000, 0x100_0000_0000)`) backed exclusively by guest `EXISTINGHEAP`
//!   allocations in `super::kmt`. No host Metal buffers, page tables, or kernel
//!   drivers are touched.
//! - `NtGdiDdDDIUpdateAllocationProperty` operates on the single guest UMA
//!   segment (segment 1) and rejects `AccessedPhysically = 1` with
//!   `STATUS_NOT_SUPPORTED`.
//! - `NtGdiDdDDITrimProcessCommitment` marks offered guest allocations as
//!   discarded so `NtGdiDdDDIQueryProcessOfferInfo` and subsequent
//!   `NtGdiDdDDIReclaimAllocations`/`ReclaimAllocations2` observe the trim;
//!   it never unmaps guest-owned memory.
//! - `NtGdiDdDDISubmitCommand` and `NtGdiDdDDISubmitCommandToHwQueue` validate
//!   virtual contexts, hardware queues, primaries, and mapped GPU VA ranges;
//!   empty and `NullRendering` submissions complete (advancing hardware-queue
//!   progress fences in FIFO order), while non-empty GPU DMA execution,
//!   `PresentRedirected`, and private driver data return `STATUS_NOT_SUPPORTED`.

use super::adapter;
use super::kmt::{
    self, context, hwqueue, packet, read, registry, status, sync, unsupported, va, write, Result,
    ACCESS_DENIED, INVALID, NO_MEMORY, REMOVED,
};
use crate::types::{HANDLE, NTSTATUS};
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const UPDATE_OP_MAP: u32 = 0;
const UPDATE_OP_UNMAP: u32 = 1;
const UPDATE_OP_COPY: u32 = 2;
const UPDATE_OP_MAP_PROTECT: u32 = 3;

const SUBMIT_NULL_RENDERING: u32 = 1 << 0;
const SUBMIT_PRESENT_REDIRECTED: u32 = 1 << 1;

const MAX_BROADCAST_CONTEXT: usize = 64;
const MAX_WRITTEN_PRIMARIES: usize = 16;

fn validate_protection(prot: u64) -> Result<Option<va::UnmappedState>> {
    if prot & !va::PROT_KNOWN_UMD != 0 {
        return Err(INVALID);
    }
    let zero = prot & va::PROT_ZERO != 0;
    let no_access = prot & va::PROT_NO_ACCESS != 0;
    if zero && no_access {
        return Err(INVALID);
    }
    if zero || no_access {
        if prot & (va::PROT_WRITE | va::PROT_EXECUTE) != 0 {
            return Err(INVALID);
        }
        return Ok(Some(if zero {
            va::UnmappedState::Zero
        } else {
            va::UnmappedState::NoAccess
        }));
    }
    Ok(None)
}

unsafe fn reserve_gpu_va(p: *mut u8) -> Result {
    // D3DDDI_RESERVEGPUVIRTUALADDRESS (x64): 72 bytes.
    // hAdapter/hPagingQueue(0:u32), BaseAddress(8:u64), MinimumAddress(16:u64),
    // MaximumAddress(24:u64), Size(32:u64), ReservationType/Reserved0(40:u32),
    // DriverProtection/Reserved1(48:u64), VirtualAddress(56:u64),
    // PagingFenceValue/Reserved2(64:u64).
    packet(p, 72, true)?;
    let handle = read::<u32>(p, 0);
    let base = read::<u64>(p, 8);
    let min_addr = read::<u64>(p, 16);
    let max_addr = read::<u64>(p, 24);
    let size = read::<u64>(p, 32);
    let reservation_type = read::<u32>(p, 40);
    let driver_prot = read::<u64>(p, 48);

    if size == 0 || (size & (va::RESERVE_GRANULARITY - 1)) != 0 {
        return Err(INVALID);
    }
    let default_state = match reservation_type {
        0 => va::UnmappedState::NoAccess,
        1 => va::UnmappedState::Zero,
        _ => return Err(INVALID),
    };

    let adapter_check = adapter::current_luid(handle);
    let mut table = registry();
    let (luid, paging_fence) = match adapter_check {
        Ok(luid) => (luid, None),
        Err(err) if err == REMOVED => return Err(REMOVED),
        Err(_) => {
            let (device, fence) = table.paging_device(handle)?;
            (table.device(device)?.luid, Some(fence))
        }
    };

    let va_base = if base != 0 {
        if (base & (va::RESERVE_GRANULARITY - 1)) != 0 || base < va::GPU_VA_MIN {
            return Err(INVALID);
        }
        let end = base.checked_add(size).ok_or(INVALID)?;
        if end > va::GPU_VA_MAX || table.va.intersects_any(luid, base, end) {
            return Err(INVALID);
        }
        base
    } else {
        if (min_addr & (va::RESERVE_GRANULARITY - 1)) != 0
            || (max_addr & (va::RESERVE_GRANULARITY - 1)) != 0
        {
            return Err(INVALID);
        }
        if max_addr != 0 && (max_addr < min_addr || min_addr.saturating_add(size) > max_addr) {
            return Err(INVALID);
        }
        table
            .va
            .find_free_va(luid, min_addr, max_addr, size, va::RESERVE_GRANULARITY)?
    };

    let end = va_base.checked_add(size).ok_or(INVALID)?;
    let id = table.va.alloc_reservation_id();
    table.va.ranges.insert(
        va_base,
        va::VaRange {
            luid,
            end,
            origin: va::VaOrigin::Reserved { id, default_state },
        },
    );
    table.va.set_mapping(
        luid,
        va_base,
        end,
        default_state.target(),
        default_state.protection(),
        driver_prot,
    );

    let fence_val = match paging_fence {
        Some(fence) => table.complete_paging(fence),
        None => 0,
    };
    write(p, 56, va_base);
    write(p, 64, fence_val);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIReserveGpuVirtualAddress(p: *mut u8) -> NTSTATUS {
    status(reserve_gpu_va(p))
}

unsafe fn map_gpu_va(p: *mut u8) -> Result {
    // D3DDDI_MAPGPUVIRTUALADDRESS (x64): 104 bytes.
    // hPagingQueue(0:u32), BaseAddress(8:u64), MinimumAddress(16:u64),
    // MaximumAddress(24:u64), hAllocation(32:u32), OffsetInPages(40:u64),
    // SizeInPages(48:u64), Protection(56:u64), DriverProtection(64:u64),
    // Reserved0(72:u32), Reserved1(80:u64), VirtualAddress(88:u64),
    // PagingFenceValue(96:u64).
    packet(p, 104, true)?;
    let h_paging_queue = read::<u32>(p, 0);
    let base = read::<u64>(p, 8);
    let min_addr = read::<u64>(p, 16);
    let max_addr = read::<u64>(p, 24);
    let h_alloc = read::<u32>(p, 32);
    let offset_pages = read::<u64>(p, 40);
    let size_pages = read::<u64>(p, 48);
    let protection = read::<u64>(p, 56);
    let driver_prot = read::<u64>(p, 64);
    let reserved0 = read::<u32>(p, 72);
    let reserved1 = read::<u64>(p, 80);

    if reserved0 != 0 || reserved1 != 0 || size_pages == 0 {
        return Err(INVALID);
    }
    let special = validate_protection(protection)?;
    let size_bytes = size_pages.checked_mul(va::PAGE_SIZE).ok_or(INVALID)?;

    let mut table = registry();
    let (device, fence) = table.paging_device(h_paging_queue)?;
    let luid = table.device(device)?.luid;

    let target = if let Some(state) = special {
        if h_alloc != 0 || offset_pages != 0 {
            return Err(INVALID);
        }
        state.target()
    } else {
        if h_alloc == 0 {
            return Err(INVALID);
        }
        let alloc = table
            .allocations
            .get(&h_alloc)
            .filter(|a| a.device == device)
            .ok_or(INVALID)?;
        if protection & va::PROT_WRITE != 0 && alloc.is_read_only() {
            return Err(ACCESS_DENIED);
        }
        let alloc_pages = (alloc.byte_len() as u64) / va::PAGE_SIZE;
        let end_pages = offset_pages.checked_add(size_pages).ok_or(INVALID)?;
        if end_pages > alloc_pages {
            return Err(INVALID);
        }
        let alloc_offset = offset_pages.checked_mul(va::PAGE_SIZE).ok_or(INVALID)?;
        va::MappingTarget::Allocation {
            device,
            token: h_alloc,
            alloc_offset,
        }
    };

    let (va_base, insert_direct, update_direct_base) = if base != 0 {
        if (base & (va::PAGE_SIZE - 1)) != 0 || base < va::GPU_VA_MIN {
            return Err(INVALID);
        }
        let end = base.checked_add(size_bytes).ok_or(INVALID)?;
        if end > va::GPU_VA_MAX {
            return Err(INVALID);
        }
        if !table.va.intersects_any(luid, base, end) {
            (base, true, None)
        } else if let Some((range_base, range)) = table.va.containing_range(luid, base, end) {
            match range.origin {
                va::VaOrigin::Reserved { .. } => (base, false, None),
                va::VaOrigin::DirectMap { .. } => {
                    if special.is_some() {
                        // WDK: Zero/NoAccess cannot target a DirectMap range.
                        return Err(INVALID);
                    }
                    let full_remap = (range_base == base && range.end == end).then_some(range_base);
                    (base, false, full_remap)
                }
            }
        } else {
            return Err(INVALID);
        }
    } else {
        if (min_addr & (va::PAGE_SIZE - 1)) != 0 || (max_addr & (va::PAGE_SIZE - 1)) != 0 {
            return Err(INVALID);
        }
        if max_addr != 0
            && (max_addr < min_addr || min_addr.saturating_add(size_bytes) > max_addr)
        {
            return Err(INVALID);
        }
        let picked = table
            .va
            .find_free_va(luid, min_addr, max_addr, size_bytes, va::PAGE_SIZE)?;
        (picked, true, None)
    };

    let end = va_base.checked_add(size_bytes).ok_or(INVALID)?;
    let owner_allocation = if special.is_some() {
        None
    } else {
        Some(h_alloc)
    };
    if insert_direct {
        table.va.ranges.insert(
            va_base,
            va::VaRange {
                luid,
                end,
                origin: va::VaOrigin::DirectMap { owner_allocation },
            },
        );
    } else if let Some(direct_base) = update_direct_base {
        if let Some(range) = table.va.ranges.get_mut(&direct_base) {
            range.origin = va::VaOrigin::DirectMap { owner_allocation };
        }
    }
    table
        .va
        .set_mapping(luid, va_base, end, target, protection, driver_prot);

    let fence_val = table.complete_paging(fence);
    write(p, 88, va_base);
    write(p, 96, fence_val);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIMapGpuVirtualAddress(p: *mut u8) -> NTSTATUS {
    status(map_gpu_va(p))
}

unsafe fn free_gpu_va(p: *const u8) -> Result {
    // D3DKMT_FREEGPUVIRTUALADDRESS (x64): 24 bytes.
    // hAdapter(0:u32), BaseAddress(8:u64), Size(16:u64).
    packet(p, 24, false)?;
    let h_adapter = read::<u32>(p, 0);
    let base = read::<u64>(p, 8);
    let size = read::<u64>(p, 16);
    if base == 0
        || size == 0
        || (base & (va::PAGE_SIZE - 1)) != 0
        || (size & (va::PAGE_SIZE - 1)) != 0
        || base < va::GPU_VA_MIN
    {
        return Err(INVALID);
    }
    let end = base.checked_add(size).ok_or(INVALID)?;
    if end > va::GPU_VA_MAX {
        return Err(INVALID);
    }
    let luid = adapter::current_luid(h_adapter)?;
    registry().va.free_range(luid, base, end)
}

pub unsafe extern "win64" fn NtGdiDdDDIFreeGpuVirtualAddress(p: *const u8) -> NTSTATUS {
    status(free_gpu_va(p))
}

unsafe fn update_gpu_va(p: *const u8) -> Result {
    // D3DKMT_UPDATEGPUVIRTUALADDRESS (x64): 56 bytes.
    // hDevice(0:u32), hContext(4:u32), hFenceObject(8:u32), NumOperations(12:u32),
    // Operations(16:*const u8), Reserved0(24:u32), Reserved1(32:u64),
    // FenceValue(40:u64), Flags(48:u32).
    packet(p, 56, false)?;
    let [h_device, h_context, h_fence, num_ops] = read::<[u32; 4]>(p, 0);
    let ops_ptr = read::<*const u8>(p, 16);
    let reserved0 = read::<u32>(p, 24);
    let reserved1 = read::<u64>(p, 32);
    let fence_value = read::<u64>(p, 40);
    let flags = read::<u32>(p, 48);

    if reserved0 != 0 || reserved1 != 0 || (flags & !1) != 0 || num_ops == 0 {
        return Err(INVALID);
    }
    let do_not_wait = (flags & 1) != 0;
    if fence_value == u64::MAX {
        return Err(INVALID);
    }
    let count = num_ops as usize;
    if count > va::MAX_BATCH_SEGMENTS {
        return Err(NO_MEMORY);
    }
    let bytes = count.checked_mul(64).ok_or(INVALID)?;
    packet(ops_ptr, bytes, false)?;

    let mut table = registry();
    let luid = table.device(h_device)?.luid;
    if table
        .contexts
        .get(&h_context)
        .is_none_or(|c| c.device != h_device)
    {
        return Err(INVALID);
    }
    let fence_local = table.sync.local.get(&h_fence).ok_or(INVALID)?;
    fence_local.gpu_usable(h_device, luid, true)?;
    if !do_not_wait {
        fence_local.gpu_usable(h_device, luid, false)?;
    }
    if !matches!(fence_local.object.kind, sync::Kind::Monitored) {
        return Err(INVALID);
    }
    let fence_obj = Arc::clone(&fence_local.object);

    // Validate all operations upfront against WDK single-reservation, alignment,
    // protection, and allocation-bounds rules before mutating any state.
    let mut dst_res_id: Option<u64> = None;
    let mut copy_src_res_id: Option<u64> = None;
    let mut total_segments: usize = 0;
    let mut parsed = Vec::new();
    parsed.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;

    let check_reserved = |table: &kmt::Registry,
                          addr: u64,
                          size: u64,
                          slot: &mut Option<u64>|
     -> Result {
        if addr == 0
            || size == 0
            || (addr & (va::PAGE_SIZE - 1)) != 0
            || (size & (va::PAGE_SIZE - 1)) != 0
        {
            return Err(INVALID);
        }
        let end = addr.checked_add(size).ok_or(INVALID)?;
        let id = table
            .va
            .containing_reserved_id(luid, addr, end)
            .ok_or(INVALID)?;
        if let Some(prev) = *slot {
            if prev != id {
                return Err(INVALID);
            }
        } else {
            *slot = Some(id);
        }
        Ok(())
    };

    for i in 0..count {
        let op = ops_ptr.add(i * 64);
        let op_type = read::<u32>(op, 0);
        match op_type {
            UPDATE_OP_MAP | UPDATE_OP_MAP_PROTECT => {
                let base = read::<u64>(op, 8);
                let size = read::<u64>(op, 16);
                let h_alloc = read::<u32>(op, 24);
                let alloc_off = read::<u64>(op, 32);
                let alloc_size = read::<u64>(op, 40);
                let (prot, driver_prot) = if op_type == UPDATE_OP_MAP_PROTECT {
                    (read::<u64>(op, 48), read::<u64>(op, 56))
                } else {
                    (va::PROT_WRITE, 0)
                };
                check_reserved(&table, base, size, &mut dst_res_id)?;
                let special = validate_protection(prot)?;
                if let Some(state) = special {
                    if h_alloc != 0 || alloc_off != 0 || alloc_size != 0 {
                        return Err(INVALID);
                    }
                    total_segments = total_segments.checked_add(1).ok_or(NO_MEMORY)?;
                    if total_segments > va::MAX_BATCH_SEGMENTS {
                        return Err(NO_MEMORY);
                    }
                    parsed.push(va::ParsedVaOp::SetSpecial {
                        base,
                        size,
                        state,
                        protection: prot,
                        driver_protection: driver_prot,
                    });
                } else {
                    if h_alloc == 0
                        || (alloc_off & (va::PAGE_SIZE - 1)) != 0
                        || (alloc_size & (va::PAGE_SIZE - 1)) != 0
                    {
                        return Err(INVALID);
                    }
                    let eff_alloc_size = if alloc_size == 0 { size } else { alloc_size };
                    if eff_alloc_size > size || (size % eff_alloc_size) != 0 {
                        return Err(INVALID);
                    }
                    let repeats = usize::try_from(size / eff_alloc_size).map_err(|_| NO_MEMORY)?;
                    total_segments = total_segments.checked_add(repeats).ok_or(NO_MEMORY)?;
                    if total_segments > va::MAX_BATCH_SEGMENTS {
                        return Err(NO_MEMORY);
                    }
                    let alloc = table
                        .allocations
                        .get(&h_alloc)
                        .filter(|a| a.device == h_device)
                        .ok_or(INVALID)?;
                    if prot & va::PROT_WRITE != 0 && alloc.is_read_only() {
                        return Err(ACCESS_DENIED);
                    }
                    if alloc_off
                        .checked_add(eff_alloc_size)
                        .is_none_or(|e| e > alloc.byte_len() as u64)
                    {
                        return Err(INVALID);
                    }
                    parsed.push(va::ParsedVaOp::Map {
                        base,
                        size,
                        device: h_device,
                        allocation: h_alloc,
                        alloc_offset: alloc_off,
                        alloc_size: eff_alloc_size,
                        protection: prot,
                        driver_protection: driver_prot,
                    });
                }
            }
            UPDATE_OP_UNMAP => {
                let base = read::<u64>(op, 8);
                let size = read::<u64>(op, 16);
                let prot = read::<u64>(op, 24);
                check_reserved(&table, base, size, &mut dst_res_id)?;
                if prot & !va::PROT_KNOWN_UMD != 0
                    || prot & (va::PROT_WRITE | va::PROT_EXECUTE) != 0
                    || (prot & va::PROT_ZERO != 0 && prot & va::PROT_NO_ACCESS != 0)
                {
                    return Err(INVALID);
                }
                let state = if prot & va::PROT_ZERO != 0 {
                    va::UnmappedState::Zero
                } else {
                    va::UnmappedState::NoAccess
                };
                total_segments = total_segments.checked_add(1).ok_or(NO_MEMORY)?;
                if total_segments > va::MAX_BATCH_SEGMENTS {
                    return Err(NO_MEMORY);
                }
                parsed.push(va::ParsedVaOp::SetSpecial {
                    base,
                    size,
                    state,
                    protection: state.protection(),
                    driver_protection: 0,
                });
            }
            UPDATE_OP_COPY => {
                // WDK d3dukmdt.h: SourceAddress(8), SizeInBytes(16), DestAddress(24).
                let src = read::<u64>(op, 8);
                let size = read::<u64>(op, 16);
                let dst = read::<u64>(op, 24);
                check_reserved(&table, src, size, &mut copy_src_res_id)?;
                check_reserved(&table, dst, size, &mut dst_res_id)?;
                total_segments = total_segments.checked_add(1).ok_or(NO_MEMORY)?;
                if total_segments > va::MAX_BATCH_SEGMENTS {
                    return Err(NO_MEMORY);
                }
                parsed.push(va::ParsedVaOp::Copy { src, dst, size });
            }
            _ => return Err(INVALID),
        }
    }

    if do_not_wait || fence_obj.value.load(Ordering::Acquire) >= fence_value {
        let reg = &mut *table;
        reg.va.apply_ops(luid, &parsed, &reg.allocations);
        fence_obj
            .value
            .fetch_max(fence_value.saturating_add(1), Ordering::AcqRel);
        table.advance();
    } else {
        table.va.push_pending_update(va::PendingVaUpdate {
            device: h_device,
            context: h_context,
            luid,
            fence: fence_obj,
            wait_value: fence_value,
            ops: parsed,
        })?;
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIUpdateGpuVirtualAddress(p: *const u8) -> NTSTATUS {
    status(update_gpu_va(p))
}

unsafe fn update_alloc_property(p: *mut u8) -> Result {
    // D3DDDI_UPDATEALLOCPROPERTY (x64): 40 bytes.
    // hPagingQueue(0:u32), hAllocation(4:u32), SupportedSegmentSet(8:u32),
    // PreferredSegment(12:u32), Flags(16:u32), PagingFenceValue(24:u64),
    // PropertyMaskValue(32:u32).
    packet(p, 40, true)?;
    let [h_paging_queue, h_alloc, supported_seg, preferred_seg, flags] = read::<[u32; 5]>(p, 0);
    let mask = read::<u32>(p, 32);

    if (flags & !0x3) != 0 || (mask & !0xf) != 0 {
        return Err(INVALID);
    }
    let mut table = registry();
    let (device, fence) = table.paging_device(h_paging_queue)?;
    {
        let alloc = table
            .allocations
            .get(&h_alloc)
            .filter(|a| a.device == device)
            .ok_or(INVALID)?;
        alloc.can_page()?;
        if alloc.offered {
            return Err(INVALID);
        }
    }

    // Validate all requested properties before mutating the allocation.
    if mask & 1 != 0 && flags & 1 != 0 {
        return Err(unsupported(
            "physical address access for guest heap allocation",
        ));
    }
    if mask & 2 != 0 && supported_seg != 1 {
        return Err(INVALID);
    }
    if mask & 4 != 0 {
        if preferred_seg & 0xc000_0000 != 0 {
            return Err(INVALID);
        }
        for slot in 0..5 {
            let seg_id = (preferred_seg >> (slot * 6)) & 0x1f;
            if seg_id > 1 {
                return Err(INVALID);
            }
        }
    }

    let mut changed = false;
    if let Some(alloc) = table.allocations.get_mut(&h_alloc) {
        if mask & 4 != 0 && alloc.preferred_segment != preferred_seg {
            alloc.preferred_segment = preferred_seg;
            changed = true;
        }
        if mask & 8 != 0 {
            let unmoveable = flags & 2 != 0;
            if alloc.unmoveable != unmoveable {
                alloc.unmoveable = unmoveable;
                changed = true;
            }
        }
    }

    let fence_val = if changed {
        table.complete_paging(fence)
    } else {
        0
    };
    write(p, 24, fence_val);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIUpdateAllocationProperty(p: *mut u8) -> NTSTATUS {
    status(update_alloc_property(p))
}

unsafe fn flush_heap_transitions(p: *const u8) -> Result {
    // D3DKMT_FLUSHHEAPTRANSITIONS (x64): 4 bytes (hAdapter).
    packet(p, 4, false)?;
    let _luid = adapter::current_luid(read(p, 0))?;
    registry().advance();
    std::sync::atomic::fence(Ordering::SeqCst);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIFlushHeapTransitions(p: *const u8) -> NTSTATUS {
    status(flush_heap_transitions(p))
}

unsafe fn trim_process_commitment(p: *mut u8) -> Result {
    // D3DKMT_TRIMPROCESSCOMMITMENT (x64): 40 bytes.
    // cbSize(0:u32), hProcess(8:HANDLE), Flags(16:u32),
    // DecommitRequested(24:u64), NumBytesDecommitted(32:u64).
    packet(p, 40, true)?;
    if read::<u32>(p, 0) != 40 {
        return Err(INVALID);
    }
    kmt::current_process(read::<HANDLE>(p, 8))?;
    let flags = read::<u32>(p, 16);
    if flags & !3 != 0 {
        return Err(INVALID);
    }
    let requested = read::<u64>(p, 24);

    let mut decommitted = 0u64;
    if requested != 0 && flags & 2 == 0 {
        let mut table = registry();
        let mut candidates: Vec<u32> = table
            .allocations
            .iter()
            .filter_map(|(&token, a)| (a.offered && !a.discarded).then_some(token))
            .collect();
        candidates.sort_unstable();
        for token in candidates {
            if decommitted >= requested {
                break;
            }
            if let Some(alloc) = table.allocations.get_mut(&token) {
                alloc.discarded = true;
                decommitted = decommitted.saturating_add(alloc.byte_len() as u64);
            }
        }
        if decommitted > 0 {
            table.offer_uniqueness = table.offer_uniqueness.wrapping_add(1);
        }
    }
    write(p, 32, decommitted);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDITrimProcessCommitment(p: *mut u8) -> NTSTATUS {
    status(trim_process_commitment(p))
}

unsafe fn submit_command(p: *const u8) -> Result {
    // D3DKMT_SUBMITCOMMAND (x64): 384 bytes.
    // Commands(0:u64), CommandLength(8:u32), Flags(12:u32),
    // PresentHistoryToken(16:u64), BroadcastContextCount(24:u32),
    // BroadcastContext[64](28:[u32;64]), pPrivateDriverData(288:*mut u8),
    // PrivateDriverDataSize(296:u32), NumPrimaries(300:u32),
    // WrittenPrimaries[16](304:[u32;16]), NumHistoryBuffers(368:u32),
    // HistoryBufferArray(376:*mut u32).
    packet(p, 384, false)?;
    let commands = read::<u64>(p, 0);
    let [cmd_len, flags] = read::<[u32; 2]>(p, 8);
    let present_token = read::<u64>(p, 16);
    let ctx_count = read::<u32>(p, 24) as usize;
    let pdd = read::<*const u8>(p, 288);
    let [pdd_size, num_primaries] = read::<[u32; 2]>(p, 296);
    let num_history = read::<u32>(p, 368);
    let history_arr = read::<*const u32>(p, 376);

    if (flags & !(SUBMIT_NULL_RENDERING | SUBMIT_PRESENT_REDIRECTED)) != 0
        || !(1..=MAX_BROADCAST_CONTEXT).contains(&ctx_count)
        || (num_primaries as usize) > MAX_WRITTEN_PRIMARIES
        || num_history != 0
        || !history_arr.is_null()
    {
        return Err(INVALID);
    }
    if pdd_size != 0 {
        packet(pdd, pdd_size as usize, false)?;
    }

    let mut seen_ctx = HashSet::new();
    seen_ctx.try_reserve(ctx_count).map_err(|_| NO_MEMORY)?;
    let mut contexts = Vec::new();
    contexts.try_reserve_exact(ctx_count).map_err(|_| NO_MEMORY)?;
    for i in 0..ctx_count {
        let token = read::<u32>(p, 28 + i * 4);
        if !seen_ctx.insert(token) {
            return Err(INVALID);
        }
        contexts.push(token);
    }

    let mut table = registry();
    let first = table.contexts.get(&contexts[0]).ok_or(INVALID)?;
    if !first.virtual_addressing {
        return Err(INVALID);
    }
    let device = first.device;
    let luid = table.device(device)?.luid;
    if !contexts.iter().all(|handle| {
        table
            .contexts
            .get(handle)
            .is_some_and(|c| c.device == device && c.virtual_addressing)
    }) {
        return Err(INVALID);
    }

    for i in 0..(num_primaries as usize) {
        let prim = read::<u32>(p, 304 + i * 4);
        table.validate_primary(device, prim)?;
    }

    if cmd_len > 0 && !table.va.is_mapped_backed(luid, commands, u64::from(cmd_len), &table.allocations) {
        return Err(INVALID);
    }

    if (flags & SUBMIT_PRESENT_REDIRECTED) != 0
        || present_token != 0
        || pdd_size != 0
        || (cmd_len > 0 && (flags & SUBMIT_NULL_RENDERING) == 0)
    {
        return Err(unsupported(
            "GPU command buffer execution, redirected present, or private driver data",
        ));
    }

    table.enqueue_barrier(contexts)
}

pub unsafe extern "win64" fn NtGdiDdDDISubmitCommand(p: *const u8) -> NTSTATUS {
    status(submit_command(p))
}

unsafe fn submit_command_to_hw_queue(p: *const u8) -> Result {
    // D3DKMT_SUBMITCOMMANDTOHWQUEUE (x64): 56 bytes.
    // hHwQueue(0:u32), HwQueueProgressFenceId(8:u64), CommandBuffer(16:u64),
    // CommandLength(24:u32), PrivateDriverDataSize(28:u32),
    // pPrivateDriverData(32:*mut u8), NumPrimaries(40:u32),
    // WrittenPrimaries(48:*const u32).
    packet(p, 56, false)?;
    let h_hw_queue = read::<u32>(p, 0);
    let progress_id = read::<u64>(p, 8);
    let cmd_buf = read::<u64>(p, 16);
    let [cmd_len, pdd_size] = read::<[u32; 2]>(p, 24);
    let pdd = read::<*const u8>(p, 32);
    let num_primaries = read::<u32>(p, 40) as usize;
    let primaries = read::<*const u32>(p, 48);

    if num_primaries > MAX_WRITTEN_PRIMARIES {
        return Err(INVALID);
    }
    if num_primaries > 0 {
        packet(primaries.cast(), num_primaries * 4, false)?;
    }
    if pdd_size != 0 {
        packet(pdd, pdd_size as usize, false)?;
    }

    let mut table = registry();
    let (device, progress_fence) = {
        let q = table.hw_queues.get(&h_hw_queue).ok_or(INVALID)?;
        (q.device, q.progress_fence)
    };
    let luid = table.device(device)?.luid;

    for i in 0..num_primaries {
        let prim = primaries.add(i).read_unaligned();
        table.validate_primary(device, prim)?;
    }

    let pf_obj = Arc::clone(
        &table
            .sync
            .local
            .get(&progress_fence)
            .ok_or(INVALID)?
            .object,
    );
    if progress_id < pf_obj.value.load(Ordering::Acquire) {
        return Err(INVALID);
    }

    if cmd_len > 0 && !table.va.is_mapped_backed(luid, cmd_buf, u64::from(cmd_len), &table.allocations) {
        return Err(INVALID);
    }

    if pdd_size != 0 || cmd_len > 0 {
        return Err(unsupported(
            "hw queue command buffer execution or private driver data",
        ));
    }

    table.enqueue_hw(hwqueue::HwCommand {
        queues: vec![h_hw_queue],
        operation: context::Operation::Signal(
            vec![context::Operand {
                object: pf_obj,
                value: progress_id,
            }],
            false,
        ),
    })
}

pub unsafe extern "win64" fn NtGdiDdDDISubmitCommandToHwQueue(p: *const u8) -> NTSTATUS {
    status(submit_command_to_hw_queue(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxgi::adapter as dxgi;
    use crate::misc::win32u::STATUS_SUCCESS;
    use std::ptr::{null, null_mut};

    const UNSUPPORTED: NTSTATUS = 0xc000_00bbu32 as i32;
    const INVALID_HANDLE_ST: NTSTATUS = 0xc000_0008u32 as i32;
    const BUSY_ST: NTSTATUS = 0xc01e_0102u32 as i32;

    #[repr(align(4096))]
    struct Pages([u8; 4 * 4096]);

    unsafe fn open_adapter() -> Option<u32> {
        let luid = dxgi::adapter_luid();
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        let st = adapter::open_from_luid(pkt.as_mut_ptr().cast());
        if luid == 0 {
            assert_eq!(st, INVALID);
            return None;
        }
        assert_eq!(st, STATUS_SUCCESS);
        Some(pkt[2])
    }

    unsafe fn close_adapter(h: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter(std::ptr::addr_of!(h).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_device(adapter: u32) -> u32 {
        let mut buf = [0u8; 64];
        write(buf.as_mut_ptr(), 0, adapter);
        assert_eq!(kmt::NtGdiDdDDICreateDevice(buf.as_mut_ptr()), STATUS_SUCCESS);
        let dev = read::<u32>(buf.as_ptr(), 12);
        assert_ne!(dev, 0);
        dev
    }

    unsafe fn destroy_device(dev: u32) {
        assert_eq!(
            kmt::NtGdiDdDDIDestroyDevice(std::ptr::addr_of!(dev).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_paging_queue(dev: u32) -> (u32, u32, *const u64) {
        let mut buf = [0u8; 32];
        write(buf.as_mut_ptr(), 0, dev);
        assert_eq!(
            kmt::NtGdiDdDDICreatePagingQueue(buf.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let q = read::<u32>(buf.as_ptr(), 8);
        let f = read::<u32>(buf.as_ptr(), 12);
        let va_ptr = read::<*const u64>(buf.as_ptr(), 16);
        assert_ne!(q, 0);
        assert_ne!(f, 0);
        assert!(!va_ptr.is_null());
        (q, f, va_ptr)
    }

    unsafe fn make_heap(dev: u32, addr: *mut u8, len: usize, read_only: bool) -> (u32, u32) {
        let standard = [1u64, len as u64, 0u64];
        let mut info = [0u8; 96];
        write(info.as_mut_ptr(), 8, addr);
        let mut desc = [0u8; 72];
        write(desc.as_mut_ptr(), 0, dev);
        write(desc.as_mut_ptr(), 32, standard.as_ptr());
        write(desc.as_mut_ptr(), 44, 1u32);
        write(desc.as_mut_ptr(), 48, info.as_mut_ptr());
        let mut flags = 0x10021u32; // STANDARD | EXISTING_SYS_MEM | CREATE_RESOURCE
        if read_only {
            flags |= 0x80;
        }
        write(desc.as_mut_ptr(), 56, flags);
        assert_eq!(
            kmt::NtGdiDdDDICreateAllocation2(desc.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let res = read::<u32>(desc.as_ptr(), 4);
        let alloc = read::<u32>(info.as_ptr(), 0);
        assert_ne!(res, 0);
        assert_ne!(alloc, 0);
        (res, alloc)
    }

    unsafe fn destroy_resource(dev: u32, res: u32) {
        let mut pkt = [0u8; 24];
        write(pkt.as_mut_ptr(), 0, [dev, res]);
        assert_eq!(
            kmt::NtGdiDdDDIDestroyAllocation2(pkt.as_ptr()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_monitored_fence(dev: u32, initial: u64) -> (u32, *const u64) {
        let mut buf = [0u8; 96];
        write(buf.as_mut_ptr(), 0, dev);
        write(buf.as_mut_ptr(), 8, 5u32); // D3DDDI_MONITORED_FENCE
        write(buf.as_mut_ptr(), 16, initial);
        assert_eq!(
            kmt::NtGdiDdDDICreateSynchronizationObject2(buf.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let h = read::<u32>(buf.as_ptr(), 88);
        let cpu = read::<*const u64>(buf.as_ptr(), 24);
        assert_ne!(h, 0);
        assert!(!cpu.is_null());
        (h, cpu)
    }

    unsafe fn make_context(dev: u32, virtual_addr: bool) -> u32 {
        let mut buf = [0u8; 96];
        write(buf.as_mut_ptr(), 0, dev);
        let st = if virtual_addr {
            kmt::NtGdiDdDDICreateContextVirtual(buf.as_mut_ptr())
        } else {
            kmt::NtGdiDdDDICreateContext(buf.as_mut_ptr())
        };
        assert_eq!(st, STATUS_SUCCESS);
        let h = read::<u32>(buf.as_ptr(), 32);
        assert_ne!(h, 0);
        h
    }

    #[test]
    fn kmt_va_reserve_map_free_and_lifetime_cleanup() {
        unsafe {
            assert_eq!(NtGdiDdDDIReserveGpuVirtualAddress(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIFreeGpuVirtualAddress(null()), INVALID);
            assert_eq!(NtGdiDdDDIUpdateGpuVirtualAddress(null()), INVALID);
            assert_eq!(NtGdiDdDDIUpdateAllocationProperty(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIFlushHeapTransitions(null()), INVALID);
            assert_eq!(NtGdiDdDDITrimProcessCommitment(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDISubmitCommand(null()), INVALID);
            assert_eq!(NtGdiDdDDISubmitCommandToHwQueue(null()), INVALID);

            let Some(adapter) = open_adapter() else {
                return;
            };
            let dev = make_device(adapter);
            let other_dev = make_device(adapter);
            let (pq, _pf, pf_cpu) = make_paging_queue(dev);
            let mut mem = Pages([0x44; 4 * 4096]);
            let (res_rw, alloc_rw) = make_heap(dev, mem.0.as_mut_ptr(), 4 * 4096, false);
            let (res_ro, alloc_ro) = make_heap(dev, mem.0.as_mut_ptr(), 2 * 4096, true);
            let (res_other, alloc_other) = make_heap(other_dev, mem.0.as_mut_ptr(), 4096, false);

            // Unaligned D3DDDI_RESERVEGPUVIRTUALADDRESS validation & guard checks.
            let mut res_raw = [0xabu8; 74];
            let rp = res_raw.as_mut_ptr().add(1);
            write(rp, 0, adapter);
            write(rp, 8, 0u64);
            write(rp, 16, 0x0010_0000u64);
            write(rp, 24, 0x0040_0000u64);
            write(rp, 32, 4096u64); // not 64KB aligned
            write(rp, 40, 1u32); // ZERO
            write(rp, 48, 0u64);
            assert_eq!(NtGdiDdDDIReserveGpuVirtualAddress(rp), INVALID);

            write(rp, 32, 128 * 1024u64);
            write(rp, 40, 2u32); // NO_COMMIT reserved for system
            assert_eq!(NtGdiDdDDIReserveGpuVirtualAddress(rp), INVALID);

            write(rp, 40, 1u32); // ZERO
            write(rp, 4, 0x5555_5555u32);
            write(rp, 44, 0x6666_6666u32);
            assert_eq!(NtGdiDdDDIReserveGpuVirtualAddress(rp), STATUS_SUCCESS);
            let r_va = read::<u64>(rp, 56);
            assert!(r_va >= 0x0010_0000 && r_va + 128 * 1024 <= 0x0040_0000);
            assert_eq!(r_va & 0xffff, 0);
            assert_eq!(read::<u64>(rp, 64), 0);
            assert_eq!(read::<u32>(rp, 4), 0x5555_5555);
            assert_eq!(read::<u32>(rp, 44), 0x6666_6666);
            assert_eq!((res_raw[0], res_raw[73]), (0xab, 0xab));

            // Overlapping explicit BaseAddress fails.
            write(rp, 8, r_va + 64 * 1024);
            write(rp, 32, 64 * 1024u64);
            assert_eq!(NtGdiDdDDIReserveGpuVirtualAddress(rp), INVALID);

            // Unaligned D3DDDI_MAPGPUVIRTUALADDRESS inside reserved range.
            let mut map_raw = [0xcdu8; 106];
            let mp = map_raw.as_mut_ptr().add(1);
            write(mp, 0, pq);
            write(mp, 8, r_va);
            write(mp, 16, 0u64);
            write(mp, 24, 0u64);
            write(mp, 32, alloc_other); // wrong device
            write(mp, 40, 0u64);
            write(mp, 48, 1u64);
            write(mp, 56, va::PROT_WRITE);
            write(mp, 64, 0u64);
            write(mp, 72, 0u32);
            write(mp, 80, 0u64);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(mp), INVALID);

            // Read-only allocation rejects PROT_WRITE with ACCESS_DENIED.
            write(mp, 32, alloc_ro);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(mp), ACCESS_DENIED);
            // Read-only allocation succeeds with read-only (0) protection.
            write(mp, 56, 0u64);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(mp), STATUS_SUCCESS);
            let f1 = read::<u64>(mp, 96);
            assert_eq!(read::<u64>(mp, 88), r_va);
            assert_eq!(*pf_cpu, f1);
            assert!(f1 >= 1);

            // Out-of-bounds OffsetInPages + SizeInPages rejected.
            write(mp, 32, alloc_rw);
            write(mp, 40, 2u64);
            write(mp, 48, 3u64); // 2 + 3 > 4 pages
            write(mp, 56, va::PROT_WRITE);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(mp), INVALID);

            // SystemUseOnly / Zero+NoAccess / Zero+hAllocation rejected.
            write(mp, 40, 0u64);
            write(mp, 48, 2u64);
            write(mp, 56, 1u64 << 4);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(mp), INVALID);
            write(mp, 56, va::PROT_ZERO | va::PROT_NO_ACCESS);
            write(mp, 32, 0u32);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(mp), INVALID);
            write(mp, 56, va::PROT_ZERO);
            write(mp, 32, alloc_rw);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(mp), INVALID);

            // DirectMap auto-allocation (BaseAddress == 0).
            write(mp, 8, 0u64);
            write(mp, 32, alloc_rw);
            write(mp, 40, 1u64);
            write(mp, 48, 2u64);
            write(mp, 56, va::PROT_WRITE);
            write(mp, 64, 0x1234u64);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(mp), STATUS_SUCCESS);
            let direct_va = read::<u64>(mp, 88);
            assert_ne!(direct_va, 0);
            assert_eq!(direct_va & 0xfff, 0);
            assert_eq!((map_raw[0], map_raw[105]), (0xcd, 0xcd));

            // WDK: Zero/NoAccess cannot target a DirectMap range.
            write(mp, 8, direct_va);
            write(mp, 32, 0u32);
            write(mp, 40, 0u64);
            write(mp, 48, 1u64);
            write(mp, 56, va::PROT_ZERO);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(mp), INVALID);

            // Destroying alloc_rw automatically frees direct_va!
            destroy_resource(dev, res_rw);
            let mut free_pkt = [0u8; 24];
            write(free_pkt.as_mut_ptr(), 0, adapter);
            write(free_pkt.as_mut_ptr(), 8, direct_va);
            write(free_pkt.as_mut_ptr(), 16, 2 * 4096u64);
            // Already auto-freed when alloc_rw was destroyed.
            assert_eq!(NtGdiDdDDIFreeGpuVirtualAddress(free_pkt.as_ptr()), INVALID);

            // Destroying alloc_ro does NOT free reserved range r_va; it stays freeable.
            destroy_resource(dev, res_ro);
            let mut free_raw = [0xefu8; 26];
            let fp = free_raw.as_mut_ptr().add(1);
            write(fp, 0, adapter);
            write(fp, 8, r_va);
            write(fp, 16, 128 * 1024u64);
            assert_eq!(NtGdiDdDDIFreeGpuVirtualAddress(fp.cast_const()), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIFreeGpuVirtualAddress(fp.cast_const()), INVALID);
            assert_eq!((free_raw[0], free_raw[25]), (0xef, 0xef));

            // Immediate reuse of freed r_va succeeds (including via hPagingQueue union member).
            write(rp, 0, pq);
            write(rp, 8, r_va);
            write(rp, 32, 64 * 1024u64);
            let before_pq_res = *pf_cpu;
            assert_eq!(NtGdiDdDDIReserveGpuVirtualAddress(rp), STATUS_SUCCESS);
            assert_eq!(read::<u64>(rp, 56), r_va);
            assert_eq!(read::<u64>(rp, 64), before_pq_res + 1);
            assert_eq!(*pf_cpu, before_pq_res + 1);
            write(fp, 8, r_va);
            write(fp, 16, 64 * 1024u64);
            assert_eq!(NtGdiDdDDIFreeGpuVirtualAddress(fp.cast_const()), STATUS_SUCCESS);

            destroy_resource(other_dev, res_other);
            destroy_device(other_dev);
            destroy_device(dev);
            close_adapter(adapter);
        }
    }

    #[test]
    fn kmt_va_update_batches_copy_tiling_and_fence_interlock() {
        unsafe {
            let Some(adapter) = open_adapter() else {
                return;
            };
            let dev = make_device(adapter);
            let ctx = make_context(dev, true);
            let (fence, fence_cpu) = make_monitored_fence(dev, 5);
            let mut mem = Pages([0x77; 4 * 4096]);
            let (res_a, alloc_a) = make_heap(dev, mem.0.as_mut_ptr(), 4 * 4096, false);

            // Reserve two distinct 64KB ranges: r_dst and r_src.
            let mut r1 = [0u8; 72];
            write(r1.as_mut_ptr(), 0, adapter);
            write(r1.as_mut_ptr(), 32, 64 * 1024u64);
            write(r1.as_mut_ptr(), 40, 1u32); // ZERO
            assert_eq!(NtGdiDdDDIReserveGpuVirtualAddress(r1.as_mut_ptr()), STATUS_SUCCESS);
            let va_src = read::<u64>(r1.as_ptr(), 56);

            let mut r2 = [0u8; 72];
            write(r2.as_mut_ptr(), 0, adapter);
            write(r2.as_mut_ptr(), 32, 64 * 1024u64);
            write(r2.as_mut_ptr(), 40, 1u32); // ZERO
            assert_eq!(NtGdiDdDDIReserveGpuVirtualAddress(r2.as_mut_ptr()), STATUS_SUCCESS);
            let va_dst = read::<u64>(r2.as_ptr(), 56);
            assert_ne!(va_src, va_dst);

            // Batch 1 (DoNotWait = 1): tiled Map on va_src (16KB mapped from 4KB tile x 4),
            // then Unmap middle 4KB to ZERO.
            let mut ops1 = [0u8; 2 * 64];
            let op0 = ops1.as_mut_ptr();
            write(op0, 0, UPDATE_OP_MAP);
            write(op0, 8, va_src);
            write(op0, 16, 16 * 1024u64);
            write(op0, 24, alloc_a);
            write(op0, 32, 4096u64); // AllocationOffsetInBytes
            write(op0, 40, 4096u64); // AllocationSizeInBytes (repeats 4x)

            let op1 = ops1.as_mut_ptr().add(64);
            write(op1, 0, UPDATE_OP_UNMAP);
            write(op1, 8, va_src + 4096);
            write(op1, 16, 4096u64);
            write(op1, 24, va::PROT_ZERO);

            let mut upd = [0u8; 56];
            write(upd.as_mut_ptr(), 0, [dev, ctx, fence, 2u32]);
            write(upd.as_mut_ptr(), 16, ops1.as_ptr());
            write(upd.as_mut_ptr(), 40, 6u64); // FenceValue -> signals 7
            write(upd.as_mut_ptr(), 48, 1u32); // DoNotWait = 1
            assert_eq!(NtGdiDdDDIUpdateGpuVirtualAddress(upd.as_ptr()), STATUS_SUCCESS);
            assert_eq!(*fence_cpu, 7);

            // Verify va_src+0 is backed, va_src+4096 is ZERO (not backed), va_src+8192 is backed.
            {
                let table = registry();
                let luid = dxgi::adapter_luid();
                assert!(table.va.is_mapped_backed(luid, va_src, 4096, &table.allocations));
                assert!(!table.va.is_mapped_backed(luid, va_src + 4096, 4096, &table.allocations));
                assert!(table.va.is_mapped_backed(luid, va_src + 8192, 8192, &table.allocations));
            }

            // Batch 2 (deferred, DoNotWait = 0, FenceValue = 10 > current 7):
            // Cross-reservation Copy from va_src to va_dst, then overlapping Copy within va_dst.
            let mut ops2 = [0u8; 2 * 64];
            let c0 = ops2.as_mut_ptr();
            write(c0, 0, UPDATE_OP_COPY);
            write(c0, 8, va_src); // SourceAddress
            write(c0, 16, 16 * 1024u64); // SizeInBytes
            write(c0, 24, va_dst); // DestAddress

            let c1 = ops2.as_mut_ptr().add(64);
            write(c1, 0, UPDATE_OP_COPY);
            write(c1, 8, va_dst); // SourceAddress
            write(c1, 16, 8192u64);
            write(c1, 24, va_dst + 4096); // DestAddress (overlapping!)

            write(upd.as_mut_ptr(), 12, 2u32);
            write(upd.as_mut_ptr(), 16, ops2.as_ptr());
            write(upd.as_mut_ptr(), 40, 10u64);
            write(upd.as_mut_ptr(), 48, 0u32); // DoNotWait = 0 (must defer!)
            // The source reservation changes between these copies. Reject the
            // combined batch, then submit each operation separately.
            assert_eq!(NtGdiDdDDIUpdateGpuVirtualAddress(upd.as_ptr()), INVALID);
            write(upd.as_mut_ptr(), 12, 1u32);
            assert_eq!(NtGdiDdDDIUpdateGpuVirtualAddress(upd.as_ptr()), STATUS_SUCCESS);
            assert_eq!(*fence_cpu, 7); // Not executed yet!
            {
                let table = registry();
                let luid = dxgi::adapter_luid();
                assert!(!table.va.is_mapped_backed(luid, va_dst, 4096, &table.allocations));
            }

            // Signal monitored fence from CPU to 10 -> deferred batch executes and signals 11!
            let val10 = 10u64;
            let mut sig = [0u8; 32];
            write(sig.as_mut_ptr(), 0, [dev, 1u32]);
            write(sig.as_mut_ptr(), 8, std::ptr::addr_of!(fence));
            write(sig.as_mut_ptr(), 16, std::ptr::addr_of!(val10));
            assert_eq!(
                kmt::NtGdiDdDDISignalSynchronizationObjectFromCpu(sig.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(*fence_cpu, 11);
            write(upd.as_mut_ptr(), 16, c1);
            write(upd.as_mut_ptr(), 40, 11u64);
            assert_eq!(NtGdiDdDDIUpdateGpuVirtualAddress(upd.as_ptr()), STATUS_SUCCESS);
            assert_eq!(*fence_cpu, 12);

            // After c0 (va_dst = [backed, ZERO, backed, backed]) and c1 (copy [0..8K] to [4K..12K]):
            // va_dst pages are [backed, backed, ZERO, backed]!
            {
                let table = registry();
                let luid = dxgi::adapter_luid();
                assert!(table.va.is_mapped_backed(luid, va_dst, 8192, &table.allocations));
                assert!(!table.va.is_mapped_backed(luid, va_dst + 8192, 4096, &table.allocations));
                assert!(table.va.is_mapped_backed(luid, va_dst + 12288, 4096, &table.allocations));
            }

            // Negative: mixing two different destination reservations in one batch fails.
            let mut bad_ops = [0u8; 2 * 64];
            write(bad_ops.as_mut_ptr(), 0, UPDATE_OP_UNMAP);
            write(bad_ops.as_mut_ptr(), 8, va_src);
            write(bad_ops.as_mut_ptr(), 16, 4096u64);
            write(bad_ops.as_mut_ptr(), 24, va::PROT_NO_ACCESS);
            write(bad_ops.as_mut_ptr().add(64), 0, UPDATE_OP_UNMAP);
            write(bad_ops.as_mut_ptr().add(64), 8, va_dst);
            write(bad_ops.as_mut_ptr().add(64), 16, 4096u64);
            write(bad_ops.as_mut_ptr().add(64), 24, va::PROT_NO_ACCESS);
            write(upd.as_mut_ptr(), 12, 2u32);
            write(upd.as_mut_ptr(), 16, bad_ops.as_ptr());
            write(upd.as_mut_ptr(), 40, 12u64);
            write(upd.as_mut_ptr(), 48, 1u32);
            assert_eq!(NtGdiDdDDIUpdateGpuVirtualAddress(upd.as_ptr()), INVALID);
            assert_eq!(*fence_cpu, 12);

            for va_r in [va_src, va_dst] {
                let mut f = [0u8; 24];
                write(f.as_mut_ptr(), 0, adapter);
                write(f.as_mut_ptr(), 8, va_r);
                write(f.as_mut_ptr(), 16, 64 * 1024u64);
                assert_eq!(NtGdiDdDDIFreeGpuVirtualAddress(f.as_ptr()), STATUS_SUCCESS);
            }
            destroy_resource(dev, res_a);
            destroy_device(dev);
            close_adapter(adapter);
        }
    }

    #[test]
    fn kmt_va_update_alloc_property_flush_trim_and_submit_commands() {
        unsafe {
            let Some(adapter) = open_adapter() else {
                return;
            };
            let dev = make_device(adapter);
            let (pq, _pf, pf_cpu) = make_paging_queue(dev);
            let vctx = make_context(dev, true);
            let lctx = make_context(dev, false);
            let mut mem = Pages([0x99; 4 * 4096]);
            let (res, alloc) = make_heap(dev, mem.0.as_mut_ptr(), 2 * 4096, false);

            // 1. UpdateAllocationProperty: negative + positive + idempotent no-op.
            let mut uap_raw = [0x5au8; 42];
            let up = uap_raw.as_mut_ptr().add(1);
            write(up, 0, [pq, alloc, 2u32, 0u32, 0u32]); // bad segment set (only seg 1 exists)
            write(up, 32, 2u32); // SetSupportedSegmentSet
            assert_eq!(NtGdiDdDDIUpdateAllocationProperty(up), INVALID);

            write(up, 0, [pq, alloc, 1u32, 0u32, 1u32]); // AccessedPhysically = 1 unsupported
            write(up, 32, 1u32); // SetAccessedPhysically
            assert_eq!(NtGdiDdDDIUpdateAllocationProperty(up), UNSUPPORTED);

            write(up, 0, [pq, alloc, 1u32, 0x21u32, 2u32]); // seg 1 dir 1, Unmoveable = 1
            write(up, 20, 0x1122_3344u32);
            write(up, 32, 0x0eu32); // SupportedSegmentSet | PreferredSegment | Unmoveable
            write(up, 36, 0x7788_99aau32);
            let before_pf = *pf_cpu;
            assert_eq!(NtGdiDdDDIUpdateAllocationProperty(up), STATUS_SUCCESS);
            let after_pf = read::<u64>(up, 24);
            assert_eq!(after_pf, before_pf + 1);
            assert_eq!(*pf_cpu, after_pf);
            assert_eq!(read::<u32>(up, 20), 0x1122_3344);
            assert_eq!(read::<u32>(up, 36), 0x7788_99aa);
            assert_eq!((uap_raw[0], uap_raw[41]), (0x5a, 0x5a));

            // Repeating identical property update is ignored (PagingFenceValue == 0, fence unchanged).
            assert_eq!(NtGdiDdDDIUpdateAllocationProperty(up), STATUS_SUCCESS);
            assert_eq!(read::<u64>(up, 24), 0);
            assert_eq!(*pf_cpu, after_pf);

            // 2. FlushHeapTransitions.
            let bad_adapter = 0xdead_beefu32;
            assert_eq!(
                NtGdiDdDDIFlushHeapTransitions(std::ptr::addr_of!(bad_adapter).cast()),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDIFlushHeapTransitions(std::ptr::addr_of!(adapter).cast()),
                STATUS_SUCCESS
            );

            // 3. Offer + TrimProcessCommitment + QueryProcessOfferInfo + Reclaim (DISCARDED).
            let mut offer = [0u8; 40];
            write(offer.as_mut_ptr(), 0, dev);
            write(offer.as_mut_ptr(), 16, std::ptr::addr_of!(alloc));
            write(offer.as_mut_ptr(), 24, [1u32, 2, 0]);
            assert_eq!(kmt::NtGdiDdDDIOfferAllocations(offer.as_ptr()), STATUS_SUCCESS);

            // While offered, UpdateAllocationProperty fails.
            assert_eq!(NtGdiDdDDIUpdateAllocationProperty(up), INVALID);

            let mut trim_raw = [0x3cu8; 42];
            let tp = trim_raw.as_mut_ptr().add(1);
            write(tp, 0, 32u32); // wrong cbSize
            write(tp, 8, crate::handles::CURRENT_PROCESS);
            write(tp, 16, 0u32);
            write(tp, 24, 8192u64);
            assert_eq!(NtGdiDdDDITrimProcessCommitment(tp), INVALID);

            write(tp, 0, 40u32);
            write(tp, 8, 0xdead_beefusize);
            assert_eq!(NtGdiDdDDITrimProcessCommitment(tp), INVALID_HANDLE_ST);

            write(tp, 8, crate::handles::CURRENT_PROCESS);
            write(tp, 16, 4u32); // reserved flag bit
            assert_eq!(NtGdiDdDDITrimProcessCommitment(tp), INVALID);

            // OnlyRepurposed (bit 1) trims 0 bytes.
            write(tp, 16, 2u32);
            assert_eq!(NtGdiDdDDITrimProcessCommitment(tp), STATUS_SUCCESS);
            assert_eq!(read::<u64>(tp, 32), 0);

            // QueryProcessOfferInfo baseline before and after TrimProcessCommitment.
            let mut qoi = [0u8; 32];
            write(qoi.as_mut_ptr(), 0, 32u32);
            write(qoi.as_mut_ptr(), 8, crate::handles::CURRENT_PROCESS);
            assert_eq!(
                kmt::NtGdiDdDDIQueryProcessOfferInfo(qoi.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let offer_u0 = read::<u64>(qoi.as_ptr(), 16);
            let offer_b0 = read::<u64>(qoi.as_ptr(), 24);
            assert!(offer_b0 >= 8192);

            // Normal trim discards the offered 8192-byte allocation.
            write(tp, 16, 0u32);
            write(tp, 24, 4096u64);
            assert_eq!(NtGdiDdDDITrimProcessCommitment(tp), STATUS_SUCCESS);
            let trimmed = read::<u64>(tp, 32);
            assert!(trimmed >= 8192);
            assert_eq!((trim_raw[0], trim_raw[41]), (0x3c, 0x3c));
            assert_eq!(
                kmt::NtGdiDdDDIQueryProcessOfferInfo(qoi.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_ne!(read::<u64>(qoi.as_ptr(), 16), offer_u0);
            assert_eq!(read::<u64>(qoi.as_ptr(), 24), offer_b0 - trimmed);

            // Reclaim observes DISCARDED (1) because TrimProcessCommitment trimmed it.
            let mut discarded = 0u32;
            let mut reclaim = [0u8; 40];
            write(reclaim.as_mut_ptr(), 0, dev);
            write(reclaim.as_mut_ptr(), 16, std::ptr::addr_of!(alloc));
            write(reclaim.as_mut_ptr(), 24, std::ptr::addr_of_mut!(discarded));
            write(reclaim.as_mut_ptr(), 32, 1u32);
            assert_eq!(
                kmt::NtGdiDdDDIReclaimAllocations(reclaim.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(discarded, 1);

            // 4. SubmitCommand on virtual context vs legacy context, with mapped GPU VA.
            let mut map = [0u8; 104];
            write(map.as_mut_ptr(), 0, pq);
            write(map.as_mut_ptr(), 32, alloc);
            write(map.as_mut_ptr(), 48, 2u64);
            write(map.as_mut_ptr(), 56, va::PROT_WRITE);
            assert_eq!(NtGdiDdDDIMapGpuVirtualAddress(map.as_mut_ptr()), STATUS_SUCCESS);
            let cmd_va = read::<u64>(map.as_ptr(), 88);
            let unmapped_va = cmd_va + 0x0010_0000;

            let mut sub = [0u8; 384];
            // Legacy context rejected.
            write(sub.as_mut_ptr(), 24, 1u32);
            write(sub.as_mut_ptr(), 28, lctx);
            assert_eq!(NtGdiDdDDISubmitCommand(sub.as_ptr()), INVALID);
            // Virtual context empty submission succeeds.
            write(sub.as_mut_ptr(), 28, vctx);
            assert_eq!(NtGdiDdDDISubmitCommand(sub.as_ptr()), STATUS_SUCCESS);
            // Non-empty NullRendering with unmapped GPU VA rejected.
            write(sub.as_mut_ptr(), 0, unmapped_va);
            write(sub.as_mut_ptr(), 8, 256u32);
            write(sub.as_mut_ptr(), 12, SUBMIT_NULL_RENDERING);
            assert_eq!(NtGdiDdDDISubmitCommand(sub.as_ptr()), INVALID);
            // Non-empty NullRendering with mapped GPU VA succeeds.
            write(sub.as_mut_ptr(), 0, cmd_va + 64);
            assert_eq!(NtGdiDdDDISubmitCommand(sub.as_ptr()), STATUS_SUCCESS);
            // Non-empty real execution (NullRendering == 0) returns UNSUPPORTED.
            write(sub.as_mut_ptr(), 12, 0u32);
            assert_eq!(NtGdiDdDDISubmitCommand(sub.as_ptr()), UNSUPPORTED);

            // A broadcast behind a blocked context must also delay signals on
            // the second context, even when there are no DMA bytes.
            let other = make_context(dev, true);
            let (gate, _) = make_monitored_fence(dev, 0);
            let (done, done_cpu) = make_monitored_fence(dev, 0);
            let threshold = 1u64;
            let mut sync_packet = [0u8; 80];
            let sp = sync_packet.as_mut_ptr();
            write(sp, 0, [vctx, 1u32]);
            write(sp, 8, &raw const gate);
            write(sp, 16, &raw const threshold);
            assert_eq!(kmt::NtGdiDdDDIWaitForSynchronizationObjectFromGpu(sp), STATUS_SUCCESS);
            sub.fill(0);
            write(sub.as_mut_ptr(), 24, [2u32, vctx, other]);
            assert_eq!(NtGdiDdDDISubmitCommand(sub.as_ptr()), STATUS_SUCCESS);
            write(sp, 0, other);
            write(sp, 8, &raw const done);
            assert_eq!(kmt::NtGdiDdDDISignalSynchronizationObjectFromGpu(sp), STATUS_SUCCESS);
            assert_eq!(done_cpu.read_unaligned(), 0);
            write(sp, 0, dev);
            write(sp, 8, &raw const gate);
            assert_eq!(kmt::NtGdiDdDDISignalSynchronizationObjectFromCpu(sp), STATUS_SUCCESS);
            assert_eq!(done_cpu.read_unaligned(), 1);

            // 5. SubmitCommandToHwQueue: FIFO progress fence behind WaitForSyncObjectsToHwQueue.
            let mut hc = [0u8; 40];
            write(hc.as_mut_ptr(), 0, dev);
            assert_eq!(kmt::NtGdiDdDDICreateHwContext(hc.as_mut_ptr()), STATUS_SUCCESS);
            let hw_ctx = read::<u32>(hc.as_ptr(), 32);

            let mut hq = [0u8; 48];
            write(hq.as_mut_ptr(), 0, hw_ctx);
            assert_eq!(kmt::NtGdiDdDDICreateHwQueue(hq.as_mut_ptr()), STATUS_SUCCESS);
            let hw_q = read::<u32>(hq.as_ptr(), 24);
            let hq_pf_cpu = read::<*const u64>(hq.as_ptr(), 32);
            assert_eq!(*hq_pf_cpu, 0);

            let (gate_f, _gate_cpu) = make_monitored_fence(dev, 0);
            let wait_val = 3u64;
            let mut sw = [0u8; 24];
            write(sw.as_mut_ptr(), 0, [hw_q, 1u32]);
            write(sw.as_mut_ptr(), 8, std::ptr::addr_of!(gate_f));
            write(sw.as_mut_ptr(), 16, std::ptr::addr_of!(wait_val));
            assert_eq!(
                kmt::NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue(sw.as_ptr()),
                STATUS_SUCCESS
            );

            let mut sh = [0u8; 56];
            write(sh.as_mut_ptr(), 0, hw_q);
            write(sh.as_mut_ptr(), 8, 5u64); // HwQueueProgressFenceId
            // Non-empty command buffer on valid VA returns UNSUPPORTED; invalid VA returns INVALID.
            write(sh.as_mut_ptr(), 16, unmapped_va);
            write(sh.as_mut_ptr(), 24, 64u32);
            assert_eq!(NtGdiDdDDISubmitCommandToHwQueue(sh.as_ptr()), INVALID);
            write(sh.as_mut_ptr(), 16, cmd_va);
            assert_eq!(NtGdiDdDDISubmitCommandToHwQueue(sh.as_ptr()), UNSUPPORTED);

            // Empty command submission enqueues progress fence advancement to 5 behind gate_f>=3.
            write(sh.as_mut_ptr(), 16, 0u64);
            write(sh.as_mut_ptr(), 24, 0u32);
            assert_eq!(
                NtGdiDdDDISubmitCommandToHwQueue(sh.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(*hq_pf_cpu, 0); // Still blocked behind gate_f!

            // Signal gate_f to 3 -> hw_q drains and advances HwQueueProgressFence to 5!
            let mut sig = [0u8; 32];
            write(sig.as_mut_ptr(), 0, [dev, 1u32]);
            write(sig.as_mut_ptr(), 8, std::ptr::addr_of!(gate_f));
            write(sig.as_mut_ptr(), 16, std::ptr::addr_of!(wait_val));
            assert_eq!(
                kmt::NtGdiDdDDISignalSynchronizationObjectFromCpu(sig.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(*hq_pf_cpu, 5);

            // Regressing HwQueueProgressFenceId (< 5) fails with INVALID.
            write(sh.as_mut_ptr(), 8, 4u64);
            assert_eq!(NtGdiDdDDISubmitCommandToHwQueue(sh.as_ptr()), INVALID);

            // Locked allocation rejects UpdateAllocationProperty with BUSY.
            let mut lk = [0u8; 24];
            write(lk.as_mut_ptr(), 0, [dev, alloc]);
            assert_eq!(kmt::NtGdiDdDDILock2(lk.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIUpdateAllocationProperty(up), BUSY_ST);
            let mut ulk = [0u8; 8];
            write(ulk.as_mut_ptr(), 0, [dev, alloc]);
            assert_eq!(kmt::NtGdiDdDDIUnlock2(ulk.as_ptr()), STATUS_SUCCESS);

            destroy_resource(dev, res);
            destroy_device(dev);
            close_adapter(adapter);
        }
    }
}
