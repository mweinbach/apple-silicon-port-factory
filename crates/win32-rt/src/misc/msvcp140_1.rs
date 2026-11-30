// Ported from Wine 11.23 dlls/msvcp140_1/ (LGPL-2.1-or-later)
//! `msvcp140_1.dll`: MSVC C++17 `<memory_resource>` polymorphic memory resources (PMR).
//!
//! Provides `_Aligned_new_delete_resource`, `_Unaligned_new_delete_resource`,
//! `null_memory_resource`, and the process-wide default PMR getter/setter pair
//! (`_Aligned_{get,set}_default_resource`, `_Unaligned_{get,set}_default_resource`)
//! with real MSVC x64 `std::pmr::memory_resource` vtables (`~memory_resource`,
//! `do_allocate`, `do_deallocate`, `do_is_equal`).

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

/// MSVC x64 `__STDCPP_DEFAULT_NEW_ALIGNMENT__` (`2 * sizeof(void*)` = 16).
const NEW_ALIGNMENT: usize = 2 * std::mem::size_of::<*mut c_void>();

/// MSVC x64 `std::pmr::memory_resource` vtable layout.
///
/// Matches Wine 11.23 `dlls/msvcp140_1/msvcp140_1.c`:
/// - slot 0: scalar deleting destructor
/// - slot 1: `void* do_allocate(size_t bytes, size_t alignment)`
/// - slot 2: `void do_deallocate(void* p, size_t bytes, size_t alignment)`
/// - slot 3: `bool do_is_equal(const memory_resource& other) const noexcept`
#[repr(C)]
pub struct MemoryResourceVtbl {
    pub dtor: unsafe extern "win64" fn(this: *mut MemoryResource, flags: u32) -> *mut MemoryResource,
    pub do_allocate:
        unsafe extern "win64" fn(this: *mut MemoryResource, bytes: usize, alignment: usize) -> *mut c_void,
    pub do_deallocate: unsafe extern "win64" fn(
        this: *mut MemoryResource,
        p: *mut c_void,
        bytes: usize,
        alignment: usize,
    ),
    pub do_is_equal:
        unsafe extern "win64" fn(this: *const MemoryResource, other: *const MemoryResource) -> u8,
}

#[repr(C)]
pub struct MemoryResource {
    pub vtbl: *const MemoryResourceVtbl,
}

unsafe impl Send for MemoryResource {}
unsafe impl Sync for MemoryResource {}

/// Shared global default memory resource pointer (NULL means use the built-in
/// aligned or unaligned new/delete resource depending on the caller).
static DEFAULT_RESOURCE: AtomicPtr<MemoryResource> = AtomicPtr::new(std::ptr::null_mut());

unsafe fn throw_bad_alloc() {
    log::error!("msvcp140_1: std::bad_alloc");
    super::vcruntime140::_CxxThrowException(std::ptr::null_mut(), std::ptr::null());
}

unsafe fn operator_new(size: usize) -> *mut c_void {
    loop {
        let p = crate::ucrt::heap::malloc(size);
        if !p.is_null() {
            return p;
        }
        if crate::ucrt::runtime::_callnewh(size) == 0 {
            break;
        }
    }
    throw_bad_alloc();
    std::ptr::null_mut()
}

unsafe fn operator_delete(mem: *mut c_void) {
    crate::ucrt::heap::free(mem);
}

unsafe fn operator_new_aligned(size: usize, alignment: usize) -> *mut c_void {
    if !alignment.is_power_of_two() {
        throw_bad_alloc();
        return std::ptr::null_mut();
    }
    loop {
        let p = crate::ucrt::heap::_aligned_malloc(size, alignment);
        if !p.is_null() {
            return p;
        }
        if crate::ucrt::runtime::_callnewh(size) == 0 {
            break;
        }
    }
    throw_bad_alloc();
    std::ptr::null_mut()
}

unsafe fn operator_delete_aligned(mem: *mut c_void, _alignment: usize) {
    crate::ucrt::heap::_aligned_free(mem);
}

unsafe extern "win64" fn nop_dtor(this: *mut MemoryResource, _flags: u32) -> *mut MemoryResource {
    this
}

unsafe extern "win64" fn identity_do_is_equal(
    this: *const MemoryResource,
    other: *const MemoryResource,
) -> u8 {
    u8::from(this == other)
}

unsafe extern "win64" fn aligned_do_allocate(
    _this: *mut MemoryResource,
    bytes: usize,
    alignment: usize,
) -> *mut c_void {
    if alignment > NEW_ALIGNMENT {
        operator_new_aligned(bytes, alignment)
    } else {
        operator_new(bytes)
    }
}

unsafe extern "win64" fn aligned_do_deallocate(
    _this: *mut MemoryResource,
    p: *mut c_void,
    _bytes: usize,
    alignment: usize,
) {
    if alignment > NEW_ALIGNMENT {
        operator_delete_aligned(p, alignment);
    } else {
        operator_delete(p);
    }
}

unsafe extern "win64" fn unaligned_do_allocate(
    _this: *mut MemoryResource,
    bytes: usize,
    alignment: usize,
) -> *mut c_void {
    if alignment > NEW_ALIGNMENT {
        throw_bad_alloc();
        return std::ptr::null_mut();
    }
    operator_new(bytes)
}

unsafe extern "win64" fn unaligned_do_deallocate(
    _this: *mut MemoryResource,
    p: *mut c_void,
    _bytes: usize,
    _alignment: usize,
) {
    operator_delete(p);
}

unsafe extern "win64" fn null_do_allocate(
    _this: *mut MemoryResource,
    _bytes: usize,
    _alignment: usize,
) -> *mut c_void {
    throw_bad_alloc();
    std::ptr::null_mut()
}

unsafe extern "win64" fn null_do_deallocate(
    _this: *mut MemoryResource,
    _p: *mut c_void,
    _bytes: usize,
    _alignment: usize,
) {
    // Intentional no-op per C++17 [mem.res.global].
}

static ALIGNED_VTBL: MemoryResourceVtbl = MemoryResourceVtbl {
    dtor: nop_dtor,
    do_allocate: aligned_do_allocate,
    do_deallocate: aligned_do_deallocate,
    do_is_equal: identity_do_is_equal,
};

static UNALIGNED_VTBL: MemoryResourceVtbl = MemoryResourceVtbl {
    dtor: nop_dtor,
    do_allocate: unaligned_do_allocate,
    do_deallocate: unaligned_do_deallocate,
    do_is_equal: identity_do_is_equal,
};

static NULL_VTBL: MemoryResourceVtbl = MemoryResourceVtbl {
    dtor: nop_dtor,
    do_allocate: null_do_allocate,
    do_deallocate: null_do_deallocate,
    do_is_equal: identity_do_is_equal,
};

fn aligned_singleton() -> *mut MemoryResource {
    static RES: OnceLock<Box<MemoryResource>> = OnceLock::new();
    let r = RES.get_or_init(|| {
        crate::com::register_vtbl_struct(&ALIGNED_VTBL);
        Box::new(MemoryResource { vtbl: &ALIGNED_VTBL })
    });
    (&**r as *const MemoryResource).cast_mut()
}

fn unaligned_singleton() -> *mut MemoryResource {
    static RES: OnceLock<Box<MemoryResource>> = OnceLock::new();
    let r = RES.get_or_init(|| {
        crate::com::register_vtbl_struct(&UNALIGNED_VTBL);
        Box::new(MemoryResource { vtbl: &UNALIGNED_VTBL })
    });
    (&**r as *const MemoryResource).cast_mut()
}

fn null_singleton() -> *mut MemoryResource {
    static RES: OnceLock<Box<MemoryResource>> = OnceLock::new();
    let r = RES.get_or_init(|| {
        crate::com::register_vtbl_struct(&NULL_VTBL);
        Box::new(MemoryResource { vtbl: &NULL_VTBL })
    });
    (&**r as *const MemoryResource).cast_mut()
}

pub unsafe extern "win64" fn _Aligned_new_delete_resource() -> *mut MemoryResource {
    aligned_singleton()
}

pub unsafe extern "win64" fn _Unaligned_new_delete_resource() -> *mut MemoryResource {
    unaligned_singleton()
}

pub unsafe extern "win64" fn _Aligned_get_default_resource() -> *mut MemoryResource {
    let cur = DEFAULT_RESOURCE.load(Ordering::Acquire);
    if !cur.is_null() { cur } else { aligned_singleton() }
}

pub unsafe extern "win64" fn _Aligned_set_default_resource(
    res: *mut MemoryResource,
) -> *mut MemoryResource {
    let prev = DEFAULT_RESOURCE.swap(res, Ordering::AcqRel);
    if !prev.is_null() { prev } else { aligned_singleton() }
}

pub unsafe extern "win64" fn _Unaligned_get_default_resource() -> *mut MemoryResource {
    let cur = DEFAULT_RESOURCE.load(Ordering::Acquire);
    if !cur.is_null() { cur } else { unaligned_singleton() }
}

pub unsafe extern "win64" fn _Unaligned_set_default_resource(
    res: *mut MemoryResource,
) -> *mut MemoryResource {
    let prev = DEFAULT_RESOURCE.swap(res, Ordering::AcqRel);
    if !prev.is_null() { prev } else { unaligned_singleton() }
}

pub unsafe extern "win64" fn null_memory_resource() -> *mut MemoryResource {
    null_singleton()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_and_unaligned_new_delete_resources_work() {
        unsafe {
            let aligned = _Aligned_new_delete_resource();
            let unaligned = _Unaligned_new_delete_resource();
            let null_res = null_memory_resource();
            assert!(!aligned.is_null());
            assert!(!unaligned.is_null());
            assert!(!null_res.is_null());
            assert_ne!(aligned, unaligned);
            assert_ne!(aligned, null_res);
            assert_ne!(unaligned, null_res);

            let av = &*(*aligned).vtbl;
            let uv = &*(*unaligned).vtbl;
            let nv = &*(*null_res).vtbl;

            // Default alignment (<= 16) uses normal malloc/free interoperably.
            let p1 = (av.do_allocate)(aligned, 140, NEW_ALIGNMENT);
            assert!(!p1.is_null());
            std::ptr::write_bytes(p1, 0xA5, 140);
            crate::ucrt::heap::free(p1);

            let p2 = crate::ucrt::heap::malloc(140);
            assert!(!p2.is_null());
            (av.do_deallocate)(aligned, p2, 140, NEW_ALIGNMENT);

            // Over-aligned (> 16) uses _aligned_malloc/_aligned_free interoperably.
            let p3 = (av.do_allocate)(aligned, 140, 64);
            assert!(!p3.is_null());
            assert_eq!(p3 as usize % 64, 0);
            crate::ucrt::heap::_aligned_free(p3);

            let p4 = crate::ucrt::heap::_aligned_malloc(140, 128);
            assert!(!p4.is_null());
            (av.do_deallocate)(aligned, p4, 140, 128);

            // Non-power-of-two alignment <= NEW_ALIGNMENT succeeds via standard new/delete.
            let p5 = (av.do_allocate)(aligned, 64, NEW_ALIGNMENT - 1);
            assert!(!p5.is_null());
            (av.do_deallocate)(aligned, p5, 64, NEW_ALIGNMENT - 1);

            // Unaligned resource allocates/deallocates up to NEW_ALIGNMENT.
            let u1 = (uv.do_allocate)(unaligned, 96, NEW_ALIGNMENT);
            assert!(!u1.is_null());
            (uv.do_deallocate)(unaligned, u1, 96, NEW_ALIGNMENT);

            // null_memory_resource deallocate is a safe no-op even on arbitrary pointers.
            (nv.do_deallocate)(null_res, usize::MAX as *mut c_void, 140, 2);

            // Identity equality checks.
            assert_eq!((av.do_is_equal)(aligned, aligned), 1);
            assert_eq!((av.do_is_equal)(aligned, unaligned), 0);
            assert_eq!((av.do_is_equal)(aligned, std::ptr::null()), 0);
            assert_eq!((nv.do_is_equal)(null_res, null_res), 1);
            assert_eq!((nv.do_is_equal)(null_res, aligned), 0);

            // Destructor is a no-op returning `this`.
            assert_eq!((av.dtor)(aligned, 0), aligned);
            assert_eq!((uv.dtor)(unaligned, 1), unaligned);
            assert_eq!((nv.dtor)(null_res, 0), null_res);
        }
    }

    #[test]
    fn default_resource_get_set_shared_state() {
        unsafe {
            // Reset to default first.
            let _ = _Aligned_set_default_resource(std::ptr::null_mut());
            assert_eq!(_Aligned_get_default_resource(), _Aligned_new_delete_resource());
            assert_eq!(_Unaligned_get_default_resource(), _Unaligned_new_delete_resource());

            let custom = 0xDEAD_BEEFusize as *mut MemoryResource;
            let prev = _Aligned_set_default_resource(custom);
            assert_eq!(prev, _Aligned_new_delete_resource());
            assert_eq!(_Aligned_get_default_resource(), custom);
            assert_eq!(_Unaligned_get_default_resource(), custom);

            let prev2 = _Unaligned_set_default_resource(std::ptr::null_mut());
            assert_eq!(prev2, custom);
            assert_eq!(_Aligned_get_default_resource(), _Aligned_new_delete_resource());
            assert_eq!(_Unaligned_get_default_resource(), _Unaligned_new_delete_resource());

            // Exports are discoverable through the DLL registry.
            assert!(crate::lookup("msvcp140_1.dll", "_Aligned_get_default_resource").is_some());
            assert!(crate::lookup("msvcp140_1.dll", "null_memory_resource").is_some());
        }
    }
}
