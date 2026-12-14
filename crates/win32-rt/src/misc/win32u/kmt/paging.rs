//! Guest paging queues for EXISTINGHEAP allocations. Packet layouts from
//! Microsoft WDK shared/d3dukmdt.h and shared/d3dkmthk.h. Residency is a
//! per-device reference count. Eviction does not unmap guest-owned memory,
//! and successful synchronous operations advance a read-only paging fence.

use super::*;
use std::sync::atomic::Ordering;

pub(super) struct Queue {
    pub(super) device: u32,
    pub(super) fence: u32,
}

unsafe fn create_queue(p: *mut u8) -> Result {
    packet(p, 32, true)?;
    let device = read::<u32>(p, 0);
    if !(-1..=1).contains(&read::<i32>(p, 4)) || read::<u32>(p, 24) != 0 {
        return Err(INVALID);
    }
    let mut table = registry();
    table.device(device)?;
    table.paging.try_reserve(1).map_err(|_| NO_MEMORY)?;
    let token = table.token()?;
    let (fence, address) = sync::create_paging_fence(&mut table, device)?;
    table.paging.insert(token, Queue { device, fence });
    write(p, 8, [token, fence]);
    write(p, 16, address);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICreatePagingQueue(p: *mut u8) -> NTSTATUS {
    status(create_queue(p))
}

pub unsafe extern "win64" fn NtGdiDdDDIDestroyPagingQueue(p: *const u8) -> NTSTATUS {
    if packet(p, 4, false).is_err() {
        return INVALID;
    }
    let mut table = registry();
    let Some(queue) = table.paging.remove(&read::<u32>(p, 0)) else {
        return INVALID;
    };
    status(table.sync.close(queue.fence))
}

impl Registry {
    pub(in crate::misc::win32u) fn paging_device(&self, token: u32) -> Result<(u32, u32)> {
        let q = self.paging.get(&token).ok_or(INVALID)?;
        self.device(q.device)?;
        Ok((q.device, q.fence))
    }

    pub(in crate::misc::win32u) fn complete_paging(&mut self, fence: u32) -> u64 {
        // The fence is retired alongside the queue, under this same lock.
        let done = &self.sync.local[&fence].object.value;
        let next = done.load(Ordering::Acquire).saturating_add(1);
        done.store(next, Ordering::Release);
        self.advance();
        next
    }
}

unsafe fn residency(p: *mut u8, add: bool) -> Result {
    packet(p, if add { 48 } else { 32 }, true)?;
    let [handle, count] = read::<[u32; 2]>(p, 0);
    let list = read::<*const u32>(p, 8);
    let flags = read::<u32>(p, if add { 24 } else { 16 });
    if count == 0 || flags & !3 != 0 {
        return Err(INVALID);
    }
    let mut table = registry();
    let (device, fence) = if add {
        table.paging_device(handle)?
    } else {
        table.device(handle)?;
        (handle, 0)
    };
    let tokens = allocation::select(&table, device, 0, list, count as usize)?;
    if add {
        // WDK specifies this optional list is currently ignored.
        let priorities = read::<*const u8>(p, 16);
        if !priorities.is_null() {
            packet(priorities, count as usize * 4, false)?;
        }
    }
    for token in &tokens {
        let allocation = &table.allocations[token];
        allocation.can_page()?;
        if allocation.offered
            || (add && allocation.resident == u32::MAX)
            || (!add && allocation.resident == 0)
        {
            return Err(INVALID);
        }
    }
    for token in tokens {
        let local = table.allocations.get_mut(&token).ok_or(INVALID)?;
        if add {
            local.resident += 1;
        } else {
            local.resident -= 1;
        }
    }
    // Shared CPU mappings require no additional VRAM commitment or trim.
    if add {
        write(p, 32, table.complete_paging(fence));
        write(p, 40, 0u64);
    } else {
        write(p, 24, 0u64);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIMakeResident(p: *mut u8) -> NTSTATUS {
    status(residency(p, true))
}

pub unsafe extern "win64" fn NtGdiDdDDIEvict(p: *mut u8) -> NTSTATUS {
    status(residency(p, false))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Offer,
    Reclaim,
    Reclaim2,
}

unsafe fn offer(p: *mut u8, op: Operation) -> Result {
    packet(p, 40, op == Operation::Reclaim2)?;
    let handle = read::<u32>(p, 0);
    let resources = read::<*const u32>(p, 8);
    let list = read::<*const u32>(p, 16);
    let count = read::<u32>(
        p,
        match op {
            Operation::Offer => 24,
            Operation::Reclaim => 32,
            Operation::Reclaim2 => 4,
        },
    ) as usize;
    if count == 0 || resources.is_null() == list.is_null() {
        return Err(INVALID);
    }
    let mut table = registry();
    let (device, fence) = if op == Operation::Reclaim2 {
        table.paging_device(handle)?
    } else {
        table.device(handle)?;
        (handle, 0)
    };
    if count > table.allocations.len() {
        return Err(INVALID);
    }
    let tokens = if resources.is_null() {
        allocation::select(&table, device, 0, list, count)?
    } else {
        packet(resources.cast(), count * 4, false)?;
        let mut tokens = Vec::new();
        let mut seen = std::collections::HashSet::new();
        tokens.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
        seen.try_reserve(count).map_err(|_| NO_MEMORY)?;
        for i in 0..count {
            let id = resources.add(i).read_unaligned();
            let entries = allocation::select(&table, device, id, std::ptr::null(), 0)?;
            if entries.len() != 1 || !seen.insert(entries[0]) {
                return Err(INVALID);
            }
            tokens.push(entries[0]);
        }
        tokens
    };
    let offering = op == Operation::Offer;
    let discarded = if offering {
        let [priority, flags] = read::<[u32; 2]>(p, 28);
        if !(1..=4).contains(&priority) || flags & !3 != 0 {
            return Err(INVALID);
        }
        std::ptr::null_mut()
    } else {
        let out = read::<*mut u32>(p, 24);
        if !out.is_null()
            && (!guest::valid(out as usize, count * 4, true)
                || overlaps(p, 40, out.cast(), count * 4))
        {
            return Err(INVALID);
        }
        out
    };
    for token in &tokens {
        let allocation = &table.allocations[token];
        allocation.can_page()?;
        if allocation.offered == offering {
            return Err(INVALID);
        }
    }
    for (i, token) in tokens.into_iter().enumerate() {
        let local = table.allocations.get_mut(&token).ok_or(INVALID)?;
        let was_discarded = if offering {
            local.discarded = false;
            false
        } else {
            let d = local.discarded;
            local.discarded = false;
            d
        };
        local.offered = offering;
        if !discarded.is_null() {
            // D3DDDI_RECLAIM_RESULT_OK (0) / BOOL FALSE (0), or
            // D3DDDI_RECLAIM_RESULT_DISCARDED (1) / BOOL TRUE (1) when
            // NtGdiDdDDITrimProcessCommitment trimmed the offered allocation.
            discarded.add(i).write_unaligned(u32::from(was_discarded));
        }
    }
    table.offer_uniqueness = table.offer_uniqueness.wrapping_add(1);
    if op == Operation::Reclaim2 {
        write(p, 32, table.complete_paging(fence));
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIOfferAllocations(p: *const u8) -> NTSTATUS {
    status(offer(p.cast_mut(), Operation::Offer))
}
pub unsafe extern "win64" fn NtGdiDdDDIReclaimAllocations(p: *const u8) -> NTSTATUS {
    status(offer(p.cast_mut(), Operation::Reclaim))
}
pub unsafe extern "win64" fn NtGdiDdDDIReclaimAllocations2(p: *mut u8) -> NTSTATUS {
    status(offer(p, Operation::Reclaim2))
}

unsafe fn query_process_offer_info(p: *mut u8) -> Result {
    // D3DKMT_QUERYPROCESSOFFERINFO (x64): cbSize(0), pad(4), hProcess(8),
    // DecommitUniqueness(16), DecommittableBytes(24).
    packet(p, 32, true)?;
    if read::<u32>(p, 0) != 32 {
        return Err(INVALID);
    }
    current_process(read(p, 8))?;
    let table = registry();
    let decommittable = table
        .allocations
        .values()
        .filter(|a| a.offered && !a.discarded)
        .fold(0u64, |acc, a| acc.saturating_add(a.byte_len() as u64));
    write(p, 16, table.offer_uniqueness);
    write(p, 24, decommittable);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIQueryProcessOfferInfo(p: *mut u8) -> NTSTATUS {
    status(query_process_offer_info(p))
}
