//! Darwin-specific advisory working-set trimming. XNU maps MADV_DONTNEED
//! to VM_SYNC_DEACTIVATE in vm_map_behavior_set. Unlike MADV_FREE and the
//! MEM_RESET path, this must retain private data and leave protections,
//! write-watch bits, guard pages and VirtualLock coverage unchanged.

#[cfg(target_vendor = "apple")]
pub(in crate::kernel32) fn trim_guest_private_pages(keep: usize) -> Result<(), u32> {
    use super::{
        vm_lock, HOST_PAGE, MEM_COMMIT, MEM_PRIVATE, MINCORE_INCORE, PAGE_GUARD, PAGE_READONLY,
        PAGE_READWRITE,
    };
    use crate::types::{err, LPVOID};

    let vm = vm_lock();
    let mut budget = keep.div_ceil(HOST_PAGE);
    let mut residency = [0 as libc::c_char; 256];
    for (&start, segment) in &vm.segs {
        if segment.state != MEM_COMMIT
            || segment.prot & PAGE_GUARD != 0
            || !matches!(segment.prot & 0xff, PAGE_READONLY | PAGE_READWRITE)
        {
            continue;
        }
        let Some((base, allocation)) = vm.alloc_containing(start) else {
            continue;
        };
        if allocation.kind != MEM_PRIVATE {
            continue;
        }
        let first = start.next_multiple_of(HOST_PAGE);
        let last = segment.end.min(base.saturating_add(allocation.size)) & !(HOST_PAGE - 1);
        if first >= last {
            continue;
        }
        for (mut lo, hi) in vm.unlocked_hosts(first, last) {
            while lo < hi && budget > 0 {
                let pages = ((hi - lo) / HOST_PAGE).min(residency.len());
                if unsafe {
                    libc::mincore(lo as *const _, pages * HOST_PAGE, residency.as_mut_ptr())
                } != 0
                {
                    return Err(err::ERROR_GEN_FAILURE);
                }
                for &state in &residency[..pages] {
                    lo += HOST_PAGE;
                    if state as u8 & MINCORE_INCORE != 0 {
                        budget -= 1;
                        if budget == 0 {
                            break;
                        }
                    }
                }
            }
            if lo < hi && unsafe { libc::madvise(lo as LPVOID, hi - lo, libc::MADV_DONTNEED) } != 0
            {
                return Err(crate::types::errno_to_win32(crate::types::last_errno()));
            }
        }
    }
    Ok(())
}

// MADV_DONTNEED may discard anonymous data on other operating systems.
#[cfg(not(target_vendor = "apple"))]
pub(in crate::kernel32) fn trim_guest_private_pages(_keep: usize) -> Result<(), u32> {
    Err(crate::types::err::ERROR_NOT_SUPPORTED)
}
