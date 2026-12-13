//! File-cache limits and address windowing extension requests.
//! Win64 declarations from Wine 12.0-rc2 dlls/kernelbase/memory.c and
//! Windows SDK memoryapi.h. A page frame number is not a guest pointer.
//! Never expose a Darwin physical page or acknowledge a fictitious map.

use super::guest_io_accessible;
use crate::kernel32::{guest, process, sysinfo};
use crate::types::{err, BOOL, HANDLE, TRUE};
use std::ffi::c_void;

pub(crate) fn guest_file_cache_limits() -> (usize, usize, u32) {
    // No memory is reserved for this guest's file cache and there is no
    // hard limit. Its resident data cannot exceed guest physical memory.
    (0, sysinfo::reported_physical_memory().0 as usize, 0)
}

pub unsafe extern "win64" fn GetSystemFileCacheSize(
    min: *mut usize,
    max: *mut usize,
    flags: *mut u32,
) -> BOOL {
    if min.is_null() || max.is_null() || flags.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::writable(min, 8) || !guest::writable(max, 8) || !guest::writable(flags, 4) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let (low, high, bits) = super::guest_file_cache_limits();
    let result = guest::write(min, &low.to_le_bytes())
        .and_then(|_| guest::write(max, &high.to_le_bytes()))
        .and_then(|_| guest::write(flags, &bits.to_le_bytes()));
    match result {
        Ok(()) => TRUE,
        Err(e) => guest::fail(e),
    }
}

pub unsafe extern "win64" fn SetSystemFileCacheSize(min: usize, max: usize, flags: u32) -> BOOL {
    if flags & !15 != 0
        || flags & 3 == 3
        || flags & 12 == 12
        || min > max
        || (min == usize::MAX) != (max == usize::MAX)
    {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if let Err(e) = guest::require_privilege(5) {
        // SeIncreaseQuotaPrivilege
        return guest::fail(e);
    }
    // Even a privileged guest may not alter or purge the host-wide cache.
    guest::fail(err::ERROR_NOT_SUPPORTED)
}

unsafe fn page_count(process: HANDLE, count: *mut usize) -> Result<usize, u32> {
    if !process::is_self(process) {
        return Err(
            if crate::handles::get_as::<process::ChildProcessObj>(process).is_some() {
                err::ERROR_ACCESS_DENIED
            } else {
                err::ERROR_INVALID_HANDLE
            },
        );
    }
    if count.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let n = usize::from_le_bytes(guest::read(count.cast())?);
    if n == 0 || n > isize::MAX as usize / 4096 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::writable(count, 8) {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(n)
}

pub unsafe extern "win64" fn AllocateUserPhysicalPages(
    process: HANDLE,
    count: *mut usize,
    pages: *mut usize,
) -> BOOL {
    AllocateUserPhysicalPagesNuma(process, count, pages, u32::MAX)
}

pub unsafe extern "win64" fn AllocateUserPhysicalPagesNuma(
    process: HANDLE,
    count: *mut usize,
    pages: *mut usize,
    node: u32,
) -> BOOL {
    let n = match page_count(process, count) {
        Ok(n) => n,
        Err(e) => return guest::fail(e),
    };
    if pages.is_null() || (node != 0 && node != u32::MAX) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if let Err(e) = guest::require_privilege(4) {
        // SeLockMemoryPrivilege
        return guest::fail(e);
    }
    if !guest::writable(pages, n * 8) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    guest::fail(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn FreeUserPhysicalPages(
    process: HANDLE,
    count: *mut usize,
    pages: *const usize,
) -> BOOL {
    let n = match page_count(process, count) {
        Ok(n) => n,
        Err(e) => return guest::fail(e),
    };
    if !guest_io_accessible(pages as usize, n * 8, false) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    // Allocation above cannot have returned any guest-owned PFNs.
    // A user-provided list therefore cannot be released.
    guest::fail(err::ERROR_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn MapUserPhysicalPages(
    address: *mut c_void,
    count: usize,
    pages: *const usize,
) -> BOOL {
    let base = address as usize;
    if base == 0
        || base % 4096 != 0
        || count == 0
        || count > isize::MAX as usize / 4096
        || base.checked_add(count * 4096).is_none()
    {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if !pages.is_null() && !guest_io_accessible(pages as usize, count * 8, false) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    // Null PFNs request unmap. Either operation needs a MEM_PHYSICAL
    // reservation, which VirtualAlloc rejects in this address space.
    guest::fail(err::ERROR_INVALID_ADDRESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_physical_frames_are_exposed_on_denial() {
        let mut n = 1;
        let mut page = 0x1234;
        let p = crate::handles::CURRENT_PROCESS;
        unsafe {
            assert_eq!(AllocateUserPhysicalPages(p, &mut n, &mut page), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(AllocateUserPhysicalPagesNuma(p, &mut n, &mut page, 2), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(FreeUserPhysicalPages(p, &mut n, &page), 0);
            assert_eq!(MapUserPhysicalPages(65536usize as *mut c_void, 1, &page), 0);
            assert_eq!((n, page), (1, 0x1234));
        }
    }

    #[test]
    fn cache_limits_are_disabled_and_rejections_do_not_change_them() {
        unsafe {
            let mut data = [0xccu8; 22];
            let p = data.as_mut_ptr().add(1);
            let lo = p.cast::<usize>();
            let hi = p.add(8).cast::<usize>();
            let flags = p.add(16).cast::<u32>();
            assert_eq!(GetSystemFileCacheSize(lo, hi, flags), TRUE);
            let original = data;
            assert!(hi.read_unaligned() > 0);
            assert_eq!(flags.read_unaligned(), 0);
            assert_eq!(SetSystemFileCacheSize(4096, 8192, 3), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetSystemFileCacheSize(4096, 8192, 0), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(GetSystemFileCacheSize(lo, hi, flags), TRUE);
            assert_eq!(original, data);
        }
    }
}
