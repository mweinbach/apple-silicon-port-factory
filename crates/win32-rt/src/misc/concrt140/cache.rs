//! The internal cache-aligned allocator for the concurrent containers.
//! MSVC 14.16 crt/src/concrt/cds_cache_aligned_allocator.h declares the
//! count, width and ignored allocation hint. Its x64 runtime uses 64-byte
//! lines (cds_cache_aligned_allocator.cpp). concurrent_vector.cpp specifies
//! bad_alloc on failure. The cache line is part of the guest ABI and does
//! not depend on the cache geometry of the ARM host.

use std::ffi::c_void;

const CACHE_LINE: usize = 64;

pub(in crate::misc) unsafe extern "win64" fn line_size() -> usize {
    CACHE_LINE
}

pub(in crate::misc) unsafe extern "win64" fn allocate(
    count: usize,
    width: usize,
    _hint: *mut c_void,
) -> *mut c_void {
    try_allocate(count, width).unwrap_or_else(|| crate::ucrt::cxx::throw_bad_alloc())
}

// Containers can defer the throw until their metadata lock has been released.
pub(super) unsafe fn try_allocate(count: usize, width: usize) -> Option<*mut c_void> {
    let bytes = count.checked_mul(width)?;
    // The C++ allocator accepts zero elements. Make that a distinct, freeable
    // allocation instead of invoking _aligned_malloc's invalid parameter path.
    let block = crate::ucrt::heap::_aligned_malloc(bytes.max(1), CACHE_LINE);
    (!block.is_null()).then_some(block)
}

pub(in crate::misc) unsafe extern "win64" fn free(block: *mut c_void) {
    crate::ucrt::heap::_aligned_free(block);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_allocator_exports_return_separate_aligned_blocks() {
        let _: unsafe extern "win64" fn(usize, usize, *mut c_void) -> *mut c_void = allocate;
        let _: unsafe extern "win64" fn() -> usize = line_size;
        let _: unsafe extern "win64" fn(*mut c_void) = free;
        for dll in [
            "concrt140.dll",
            "msvcp100.dll",
            "msvcp110.dll",
            "msvcp120.dll",
        ] {
            // Codegen units can contain distinct copies of the same function.
            // Call the resolved exports to check their ABI and effects.
            let resolve = |name| crate::lookup(dll, name).unwrap_or_else(|| panic!("{dll}!{name}"));
            unsafe {
                let allocate: unsafe extern "win64" fn(usize, usize, *mut c_void) -> *mut c_void =
                    std::mem::transmute(resolve(
                        "?NFS_Allocate@details@Concurrency@@YAPEAX_K0PEAX@Z",
                    ));
                let free: unsafe extern "win64" fn(*mut c_void) =
                    std::mem::transmute(resolve("?NFS_Free@details@Concurrency@@YAXPEAX@Z"));
                let line_size: unsafe extern "win64" fn() -> usize =
                    std::mem::transmute(resolve("?NFS_GetLineSize@details@Concurrency@@YA_KXZ"));
                assert_eq!(line_size(), 64);
                assert!(try_allocate(usize::MAX, 2).is_none());
                free(std::ptr::null_mut());
                let empty = allocate(0, usize::MAX, std::ptr::null_mut());
                assert!(!empty.is_null());
                assert_eq!(empty as usize % line_size(), 0);
                let a = allocate(17, 13, empty);
                let b = allocate(1, 1, a);
                assert!(!a.is_null() && !b.is_null());
                assert_ne!(a, empty);
                assert_ne!(a, b);
                assert_eq!(a as usize % line_size(), 0);
                assert_eq!(b as usize % line_size(), 0);
                a.cast::<u8>().write_bytes(0xac, 17 * 13);
                b.cast::<u8>().write(0x44);
                assert_eq!(a.cast::<u8>().add(17 * 13 - 1).read(), 0xac);
                assert_eq!(b.cast::<u8>().read(), 0x44);
                free(b);
                free(a);
                free(empty);
            }
        }
    }
}
