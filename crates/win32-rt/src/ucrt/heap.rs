//! CRT heap: malloc & co. share the allocator behind HeapAlloc
//! ([`crate::heap`]), so memory can cross the CRT/Win32 boundary like on
//! Windows (ucrt's malloc is HeapAlloc on the process heap).

use super::errno::{self, EINVAL, ENOMEM};
use super::runtime::invalid_parameter;
use crate::heap;
use std::ffi::c_void;

// malloc.h, _HEAP_MAXREQ on Win64. Reject requests beyond the CRT limit
// without invoking the new handler for an impossible allocation.
const HEAP_MAXREQ: usize = usize::MAX - 31;

unsafe fn retry(size: usize, mut allocate: impl FnMut() -> *mut c_void) -> *mut c_void {
    if size > HEAP_MAXREQ {
        errno::set(ENOMEM);
        return std::ptr::null_mut();
    }
    loop {
        let p = allocate();
        if !p.is_null() {
            return p;
        }
        if super::runtime::_query_new_mode() == 0 || super::runtime::_callnewh(size) == 0 {
            errno::set(ENOMEM);
            return std::ptr::null_mut();
        }
    }
}

unsafe fn alloc_retry(size: usize, zero: bool) -> *mut c_void {
    retry(size, || heap::alloc(size.max(1), zero))
}

#[inline(never)]
pub unsafe extern "win64" fn malloc(size: usize) -> *mut c_void {
    alloc_retry(size, false)
}
#[inline(never)]
pub unsafe extern "win64" fn _malloc_base(size: usize) -> *mut c_void {
    alloc_retry(size, false)
}
#[inline(never)]
pub unsafe extern "win64" fn calloc(n: usize, size: usize) -> *mut c_void {
    match n.checked_mul(size) {
        Some(t) => alloc_retry(t, true),
        None => {
            errno::set(ENOMEM);
            std::ptr::null_mut()
        }
    }
}
#[inline(never)]
pub unsafe extern "win64" fn _calloc_base(n: usize, size: usize) -> *mut c_void {
    calloc(n, size)
}
#[inline(never)]
pub unsafe extern "win64" fn free(p: *mut c_void) {
    if !p.is_null() && !heap::free(p) {
        log::error!("free({p:p}): not a heap block (double free or foreign pointer)");
    }
}
#[inline(never)]
pub unsafe extern "win64" fn _free_base(p: *mut c_void) {
    free(p)
}
pub unsafe extern "win64" fn realloc(p: *mut c_void, size: usize) -> *mut c_void {
    if p.is_null() {
        return malloc(size);
    }
    if size == 0 {
        free(p);
        return std::ptr::null_mut();
    }
    retry(size, || heap::realloc(p, size, false, false))
}
pub unsafe extern "win64" fn _realloc_base(p: *mut c_void, size: usize) -> *mut c_void {
    realloc(p, size)
}
pub unsafe extern "win64" fn _recalloc(p: *mut c_void, n: usize, size: usize) -> *mut c_void {
    let Some(t) = n.checked_mul(size) else {
        errno::set(ENOMEM);
        return std::ptr::null_mut();
    };
    if p.is_null() {
        return calloc(n, size);
    }
    if t == 0 {
        free(p);
        return std::ptr::null_mut();
    }
    retry(t, || heap::realloc(p, t, true, false))
}
pub unsafe extern "win64" fn _recalloc_base(p: *mut c_void, n: usize, size: usize) -> *mut c_void {
    _recalloc(p, n, size)
}
pub unsafe extern "win64" fn _msize(p: *mut c_void) -> usize {
    msize_impl(p, invalid_parameter)
}

pub(crate) unsafe fn msize_impl(p: *mut c_void, invalid: fn(&str)) -> usize {
    match heap::size(p) {
        Some(s) => s,
        None => {
            errno::set(EINVAL);
            invalid("_msize");
            usize::MAX
        }
    }
}
pub unsafe extern "win64" fn _msize_base(p: *mut c_void) -> usize {
    _msize(p)
}
pub unsafe extern "win64" fn _expand(p: *mut c_void, size: usize) -> *mut c_void {
    expand_impl(p, size, invalid_parameter)
}

pub(crate) unsafe fn expand_impl(p: *mut c_void, size: usize, invalid: fn(&str)) -> *mut c_void {
    if p.is_null() {
        errno::set(EINVAL);
        invalid("_expand");
        return std::ptr::null_mut();
    }
    let r = heap::realloc(p, size.max(1), false, true);
    if r.is_null() {
        errno::set(ENOMEM);
    }
    r
}

pub unsafe extern "win64" fn _aligned_malloc(size: usize, align: usize) -> *mut c_void {
    aligned_malloc_impl(size, align, 0, true, invalid_parameter)
}
pub unsafe extern "win64" fn _aligned_offset_malloc(size: usize, align: usize, off: usize) -> *mut c_void {
    aligned_malloc_impl(size, align, off, false, invalid_parameter)
}

pub(crate) unsafe fn aligned_malloc_impl(
    size: usize, align: usize, off: usize, reject_zero: bool, invalid: fn(&str),
) -> *mut c_void {
    // Microsoft documents size == 0 as a parameter error for _aligned_malloc.
    // The offset form permits a zero-sized allocation when offset is also zero.
    if !align.is_power_of_two() || (off != 0 && off >= size) || (reject_zero && size == 0) {
        errno::set(EINVAL);
        invalid(if reject_zero { "_aligned_malloc" } else { "_aligned_offset_malloc" });
        return std::ptr::null_mut();
    }
    let p = heap::aligned_alloc(size, align, off);
    if p.is_null() {
        errno::set(ENOMEM);
    }
    p
}

pub unsafe extern "win64" fn _aligned_free(p: *mut c_void) {
    if !p.is_null() {
        heap::aligned_free(p)
    }
}
pub unsafe extern "win64" fn _aligned_realloc(p: *mut c_void, size: usize, align: usize) -> *mut c_void {
    _aligned_offset_realloc(p, size, align, 0)
}
pub unsafe extern "win64" fn _aligned_offset_realloc(p: *mut c_void, size: usize, align: usize, off: usize) -> *mut c_void {
    aligned_realloc_impl(p, size, align, off, invalid_parameter)
}

pub(crate) unsafe fn aligned_realloc_impl(
    p: *mut c_void, size: usize, align: usize, off: usize, invalid: fn(&str),
) -> *mut c_void {
    if !align.is_power_of_two() || (off != 0 && off >= size) {
        errno::set(EINVAL);
        invalid("_aligned_offset_realloc");
        return std::ptr::null_mut();
    }
    let r = heap::aligned_realloc(p, size, align, off);
    if r.is_null() && size != 0 {
        errno::set(ENOMEM);
    }
    r
}

pub unsafe extern "win64" fn _aligned_recalloc(p: *mut c_void, n: usize, size: usize, align: usize) -> *mut c_void {
    _aligned_offset_recalloc(p, n, size, align, 0)
}

// Adapted from Wine 12.0-rc2 dlls/msvcrt/heap.c, Copyright 2000 Jon Griffiths.
// LGPL-2.1-or-later. Only the newly allocated bytes are zero-initialized.
pub unsafe extern "win64" fn _aligned_offset_recalloc(
    p: *mut c_void,
    n: usize,
    size: usize,
    align: usize,
    offset: usize,
) -> *mut c_void {
    aligned_recalloc_impl(p, n, size, align, offset, invalid_parameter)
}

pub(crate) unsafe fn aligned_recalloc_impl(
    p: *mut c_void, n: usize, size: usize, align: usize, offset: usize, invalid: fn(&str),
) -> *mut c_void {
    let Some(t) = n.checked_mul(size) else {
        errno::set(ENOMEM);
        return std::ptr::null_mut();
    };
    if !align.is_power_of_two() || (offset != 0 && offset >= t) {
        errno::set(EINVAL);
        invalid("_aligned_offset_recalloc");
        return std::ptr::null_mut();
    }
    let old = if p.is_null() { 0 } else { heap::aligned_size(p) };
    let r = aligned_realloc_impl(p, t, align, offset, invalid);
    if !r.is_null() && t > old {
        std::ptr::write_bytes((r as *mut u8).add(old), 0, t - old);
    }
    r
}
pub unsafe extern "win64" fn _aligned_msize(p: *mut c_void, align: usize, off: usize) -> usize {
    aligned_msize_impl(p, align, off, invalid_parameter)
}

pub(crate) unsafe fn aligned_msize_impl(
    p: *mut c_void, align: usize, _off: usize, invalid: fn(&str),
) -> usize {
    if p.is_null() || !align.is_power_of_two() {
        errno::set(EINVAL);
        invalid("_aligned_msize");
        return usize::MAX;
    }
    heap::aligned_size(p)
}

pub unsafe extern "win64" fn _get_heap_handle() -> isize {
    heap::process_heap() as isize
}
// Status and entry layout follow Wine 12.0-rc2 dlls/msvcrt/heap.c and
// include/msvcrt/malloc.h, copyright 2000 Jon Griffiths, LGPL-2.1-or-later.
const HEAP_OK: i32 = -2;
const HEAP_BAD_BEGIN: i32 = -3;
const HEAP_BAD_NODE: i32 = -4;
const HEAP_END: i32 = -5;
const HEAP_BAD_PTR: i32 = -6;

#[cfg(target_vendor = "apple")]
unsafe extern "C" {
    fn malloc_default_zone() -> *mut c_void;
    fn malloc_zone_check(zone: *mut c_void) -> i32;
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
}

pub unsafe extern "win64" fn _heapchk() -> i32 {
    #[cfg(target_vendor = "apple")]
    if !crate::shadow::heap_on() {
        let zone = malloc_default_zone();
        if !zone.is_null() && !heap::with_process_heap_gate(|| malloc_zone_check(zone) != 0) {
            return HEAP_BAD_NODE;
        }
    }
    // Apple's xzone allocator can report success without validating its
    // blocks. This heap has no independent CRT index, so expose the CRT's
    // documented unsupported result even after a successful zone check.
    errno::set(errno::ENOSYS);
    HEAP_OK
}

pub unsafe extern "win64" fn _heapmin() -> i32 {
    #[cfg(target_vendor = "apple")]
    if !crate::shadow::heap_on() {
        let zone = malloc_default_zone();
        if !zone.is_null() {
            // The result is bytes released, not an error code. An already
            // compact zone has no unused pages and can return zero.
            heap::with_process_heap_gate(|| malloc_zone_pressure_relief(zone, 0));
            return 0;
        }
    }
    errno::set(errno::ENOSYS);
    -1
}

unsafe fn walk_heap(handle: *mut c_void, entry: *mut c_void) -> i32 {
    use crate::kernel32::memory::inaccessible;
    use crate::ntdll::{STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MORE_ENTRIES};
    // Only 20 bytes of the 24-byte _HEAPINFO record contain fields. Preserve
    // the trailing padding and leave all fields unchanged on failure.
    if entry.is_null() || inaccessible(entry as usize, 8, false).is_some()
        || inaccessible(entry as usize, 20, true).is_some()
    {
        errno::set(errno::ENOSYS);
        return HEAP_BAD_PTR;
    }
    let cursor = entry.cast::<*mut c_void>();
    let prev = cursor.read_unaligned();
    match heap::walk_checked(handle, prev) {
        Ok((ptr, size, _)) => {
            cursor.write_unaligned(ptr);
            entry.cast::<u8>().add(8).cast::<usize>().write_unaligned(size);
            entry.cast::<u8>().add(16).cast::<i32>().write_unaligned(1); // _USEDENTRY
            HEAP_OK
        }
        Err(STATUS_NO_MORE_ENTRIES) => HEAP_END,
        // The CRT's _heapwalk Remarks specify _HEAPEND plus ENOSYS
        // on unsupported platforms. The process heap is deliberately
        // unindexed so we never expose unrelated Darwin allocations.
        Err(STATUS_NOT_SUPPORTED) => {
            errno::set(errno::ENOSYS);
            HEAP_END
        }
        Err(status) => {
            errno::set(errno::ENOSYS);
            if prev.is_null() {
                HEAP_BAD_BEGIN
            } else if status == STATUS_INVALID_PARAMETER || heap::size_in(handle, 0, prev).is_none() {
                HEAP_BAD_PTR
            } else {
                HEAP_BAD_NODE
            }
        }
    }
}

pub(crate) unsafe fn heapwalk_impl(entry: *mut c_void, invalid: fn(&str)) -> i32 {
    if entry.is_null() {
        errno::set(EINVAL);
        invalid("_heapwalk");
        return HEAP_BAD_PTR;
    }
    walk_heap(heap::process_heap(), entry)
}

pub unsafe extern "win64" fn _heapwalk(entry: *mut c_void) -> i32 {
    heapwalk_impl(entry, invalid_parameter)
}

pub unsafe extern "win64" fn _set_sbh_threshold(_t: usize) -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static INVALID: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn reject(
        _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
    ) -> u64 {
        INVALID.fetch_add(1, Ordering::Relaxed);
        0
    }

    #[test]
    fn heap_diagnostics_preserve_live_allocations_and_report_unindexed_walks() {
        unsafe {
            let saved = errno::get();
            let p = malloc(37);
            assert!(!p.is_null());
            p.cast::<u8>().write_bytes(0xab, 37);
            errno::set(0);
            assert_eq!(_heapchk(), HEAP_OK);
            assert_eq!(errno::get(), errno::ENOSYS);
            #[cfg(target_vendor = "apple")]
            assert_eq!(_heapmin(), 0);
            assert_eq!(_msize(p), 37);
            assert_eq!(std::slice::from_raw_parts(p.cast::<u8>(), 37), &[0xab; 37]);
            INVALID.store(0, Ordering::Relaxed);
            let old = super::super::runtime::_set_thread_local_invalid_parameter_handler(reject as *const () as usize);
            let null_result = _heapwalk(std::ptr::null_mut());
            super::super::runtime::_set_thread_local_invalid_parameter_handler(old);
            assert_eq!(null_result, HEAP_BAD_PTR);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(INVALID.load(Ordering::Relaxed), 1);
            let mut storage = [0x5au8; 26];
            let info = storage.as_mut_ptr().add(1);
            info.cast::<usize>().write_unaligned(0);
            let before = storage;
            errno::set(0);
            assert_eq!(_heapwalk(info.cast()), HEAP_END);
            assert_eq!(errno::get(), errno::ENOSYS);
            assert_eq!(storage, before);
            free(p);
            errno::set(saved);
        }
    }

    #[test]
    fn indexed_heap_walk_writes_only_three_win64_fields() {
        unsafe {
            let saved = errno::get();
            let h = heap::create_heap();
            let p = heap::alloc_in(h, 39, false);
            assert!(!p.is_null());
            let mut storage = [0x5au8; 26];
            let info = storage.as_mut_ptr().add(1);
            info.cast::<usize>().write_unaligned(0);
            assert_eq!(walk_heap(h, info.cast()), HEAP_OK);
            assert_eq!(info.cast::<*mut c_void>().read_unaligned(), p);
            assert_eq!(info.add(8).cast::<usize>().read_unaligned(), 39);
            assert_eq!(info.add(16).cast::<i32>().read_unaligned(), 1);
            assert_eq!(storage[0], 0x5a);
            assert_eq!(storage[21..], [0x5a; 5]);
            let before = storage;
            assert_eq!(walk_heap(h, info.cast()), HEAP_END);
            assert_eq!(storage, before);
            info.cast::<usize>().write_unaligned(p as usize + 1);
            assert_eq!(walk_heap(h, info.cast()), HEAP_BAD_PTR);
            assert!(heap::destroy_heap(h));
            errno::set(saved);
        }
    }

    #[test]
    fn aligned_and_in_place_requests_validate_before_touching_a_block() {
        use super::super::runtime::_set_thread_local_invalid_parameter_handler;
        unsafe {
            type Alloc = unsafe extern "win64" fn(usize, usize) -> *mut c_void;
            let alloc: Alloc = std::mem::transmute(crate::lookup("ucrtbase.dll", "_aligned_malloc").unwrap());
            let p = alloc(9, 32);
            assert!(!p.is_null());
            p.cast::<u8>().write_bytes(0x77, 9);
            let saved = errno::get();
            let old = _set_thread_local_invalid_parameter_handler(reject as *const () as usize);
            INVALID.store(0, Ordering::Relaxed);
            assert!(alloc(0, 8).is_null());
            assert!(alloc(8, 3).is_null());
            assert!(_aligned_msize(std::ptr::null_mut(), 32, 0) == usize::MAX);
            assert!(_aligned_msize(p, 17, 0) == usize::MAX);
            assert!(_aligned_realloc(p, 18, 17).is_null());
            assert!(_aligned_offset_realloc(p, 12, 32, 12).is_null());
            assert!(_aligned_recalloc(p, 3, 6, 17).is_null());
            assert!(_expand(std::ptr::null_mut(), 10).is_null());
            assert_eq!(_msize(std::ptr::null_mut()), usize::MAX);
            let error = errno::get();
            _set_thread_local_invalid_parameter_handler(old);
            errno::set(saved);
            assert_eq!(error, EINVAL);
            assert_eq!(INVALID.load(Ordering::Relaxed), 9);
            assert_eq!(_aligned_msize(p, 32, 0), 9);
            assert_eq!(std::slice::from_raw_parts(p.cast::<u8>(), 9), &[0x77; 9]);
            assert!(_aligned_realloc(p, 0, 32).is_null());
            let zero = _aligned_offset_malloc(0, 8, 0);
            assert!(!zero.is_null());
            _aligned_free(zero);
        }
    }

    #[test]
    fn recalloc_zero_releases_live_block_and_resize_honors_new_handler_mode() {
        use super::super::runtime::{_set_new_handler, _set_new_mode};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn try_again(
            size: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            if size == isize::MAX as u64 {
                CALLS.fetch_add(1, Ordering::Relaxed);
            }
            // A nonzero high word must not force a retry on Win64.
            1 << 32
        }
        unsafe {
            let ptr = malloc(9);
            ptr.cast::<u8>().write_bytes(0x3c, 9);
            CALLS.store(0, Ordering::Relaxed);
            let saved = errno::get();
            let handler = _set_new_handler(try_again as *const () as usize);
            let mode = _set_new_mode(1);
            // Header space cannot fit: no host allocation or memory pressure.
            let failed = realloc(ptr, isize::MAX as usize);
            let failed2 = _recalloc(ptr, isize::MAX as usize, 1);
            assert_eq!(_set_new_mode(0), 1);
            let failed3 = realloc(ptr, isize::MAX as usize);
            let error = errno::get();
            _set_new_handler(handler);
            _set_new_mode(mode);
            errno::set(saved);
            assert!(failed.is_null() && failed2.is_null() && failed3.is_null());
            assert_eq!(error, ENOMEM);
            assert_eq!(CALLS.load(Ordering::Relaxed), 2);
            assert_eq!(_msize(ptr), 9);
            assert_eq!(_expand(ptr, 4), ptr);
            let ptr = _recalloc(ptr, 2, 4);
            assert!(!ptr.is_null());
            assert_eq!(std::slice::from_raw_parts(ptr.cast::<u8>(), 8), &[0x3c, 0x3c, 0x3c, 0x3c, 0, 0, 0, 0]);
            assert!(_recalloc(ptr, 0, 5).is_null());
            let ptr = _recalloc(std::ptr::null_mut(), 0, 3);
            assert!(!ptr.is_null());
            free(ptr);
        }
    }

    #[test]
    fn odd_offset_recalloc_preserves_bytes_and_obeys_failure_atomicity() {
        unsafe {
            let p = _aligned_offset_recalloc(std::ptr::null_mut(), 4, 5, 64, 3);
            assert!(!p.is_null());
            assert_eq!((p as usize + 3) % 64, 0);
            assert_eq!(_aligned_msize(p, 64, 3), 20);
            assert_eq!(std::slice::from_raw_parts(p.cast::<u8>(), 20), &[0; 20]);
            p.cast::<u8>().write_bytes(0xa5, 20);
            for (n, size) in [(usize::MAX, 2), (1, usize::MAX)] {
                assert!(_aligned_offset_recalloc(p, n, size, 64, 3).is_null());
                assert_eq!(errno::get(), ENOMEM);
                assert_eq!(_aligned_msize(p, 64, 3), 20);
            }
            let old = super::super::runtime::_set_thread_local_invalid_parameter_handler(reject as *const () as usize);
            assert!(_aligned_offset_realloc(p, 2, 64, 3).is_null());
            super::super::runtime::_set_thread_local_invalid_parameter_handler(old);
            assert_eq!(errno::get(), EINVAL);
            let p = _aligned_offset_recalloc(p, 3, 11, 64, 3);
            assert!(!p.is_null());
            assert_eq!((p as usize + 3) % 64, 0);
            let data = std::slice::from_raw_parts(p.cast::<u8>(), 33);
            assert_eq!(&data[..20], &[0xa5; 20]);
            assert_eq!(&data[20..], &[0; 13]);
            let p = _aligned_offset_recalloc(p, 1, 8, 64, 3);
            assert!(!p.is_null());
            assert_eq!(_aligned_msize(p, 64, 3), 8);
            assert_eq!(std::slice::from_raw_parts(p.cast::<u8>(), 8), &[0xa5; 8]);
            _aligned_free(p);
        }
    }

    #[test]
    fn realloc_header_overflow_leaves_original_block_live() {
        unsafe {
            let p = malloc(7);
            assert!(!p.is_null());
            p.cast::<u8>().write(0x5a);
            assert!(realloc(p, usize::MAX).is_null());
            assert_eq!(errno::get(), ENOMEM);
            assert_eq!(_msize(p), 7);
            assert_eq!(p.cast::<u8>().read(), 0x5a);
            free(p);
        }
    }
}
