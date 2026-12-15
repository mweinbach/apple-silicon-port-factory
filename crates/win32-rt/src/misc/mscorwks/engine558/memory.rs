//! `IEEMemoryManager` slots 3..13 for CLR 2.0 `mscorwks.dll` `CExecutionEngine`.
//!
//! Corroborated against retail AMD64 `mscorwks.dll` (ImageBase `0x6427f330000`)
//! and `mscorwks.pdb`:
//! - Primary `IExecutionEngine` vtable: VA `0x6427f38ca70` (RVA `0x5ca70`).
//! - Secondary `IEEMemoryManager` vtable: VA `0x6427f38cb70` (RVA `0x5cb70`),
//!   `IID_IEEMemoryManager` = `{17713b61-b59f-4e13-baaf-91623dc8adc0}` (RVA `0x2da60`).
//! - Slots 0..2 (`QueryInterface` RVA `0x444ee8` -> `0x221e70`, `AddRef`/`Release`
//!   RVA `0x4447bc` -> `0x503b90`) are provided by `super`.
//! - Slots 3..13 (all Win64 member calls with `this` in `RCX`, delegating directly
//!   to `KERNEL32` when no CLR host memory manager / host malloc is installed):
//!   - slot  3: `ClrVirtualAlloc` (`0x199590` -> `EEVirtualAlloc` `0x54fc50`)
//!     `(this, lpAddress, dwSize, flAllocationType, flProtect) -> LPVOID`
//!   - slot  4: `ClrVirtualFree` (`0x22b5d0` -> `EEVirtualFree` `0x561e90`)
//!     `(this, lpAddress, dwSize, dwFreeType) -> BOOL`
//!   - slot  5: `ClrVirtualQuery` (`0x158d28` -> `EEVirtualQuery` `0x52d8a0`)
//!     `(this, lpAddress, lpBuffer, dwLength) -> SIZE_T`
//!   - slot  6: `ClrVirtualProtect` (`0x1dc9a0` -> `EEVirtualProtect` `0x52d7b0`)
//!     `(this, lpAddress, dwSize, flNewProtect, lpflOldProtect) -> BOOL`
//!   - slot  7: `ClrGetProcessHeap` (`0x518bd0` -> `EEGetProcessHeap` `0xda990`)
//!     `(this) -> HANDLE`
//!   - slot  8: `ClrHeapCreate` (`0x26650c` -> `KERNEL32!HeapCreate`)
//!     `(this, flOptions, dwInitialSize, dwMaximumSize) -> HANDLE`
//!   - slot  9: `ClrHeapDestroy` (`0x501a60` -> `EEHeapDestroy` `0x500950`)
//!     `(this, hHeap) -> BOOL`
//!   - slot 10: `ClrHeapAlloc` (`0x14bf90` -> `EEHeapAlloc` `0x6c8b60`)
//!     `(this, hHeap, dwFlags, dwBytes) -> LPVOID`
//!   - slot 11: `ClrHeapFree` (`0x1424a0` -> `EEHeapFree` `0x7571e0`)
//!     `(this, hHeap, dwFlags, lpMem) -> BOOL`
//!   - slot 12: `ClrHeapValidate` (`0x501a50` -> `EEHeapValidate` `0x500930`)
//!     `(this, hHeap, dwFlags, lpMem) -> BOOL`
//!   - slot 13: `ClrGetProcessExecutableHeap` (`0x1443d8`)
//!     `(this) -> HANDLE` — loads `g_ExecutableHeapHandle` (`.bss` RVA `0x8e20e0`),
//!     which `DllPreInit::DllPreInit` (`0x2b030c`) only populates from
//!     `mscoree.dll!GetProcessExecutableHeap`.
//!
//! Security & containment boundaries:
//! - Every method validates `super::valid_memory(this)` before touching OS state.
//! - Virtual memory operations delegate to `crate::kernel32::memory`, preserving
//!   tracked guest protections, checked/staged guest output writes, and ARM64 host
//!   W^X enforcement (never mapping host RWX pages).
//! - Only the shared process code heap supports translated code. Creating
//!   additional executable heaps remains unsupported.
//! - Unsupported heap semantics (`HEAP_GENERATE_EXCEPTIONS`, unknown flags, fixed
//!   heap `dwInitialSize > dwMaximumSize`) fail explicitly instead of silently
//!   being ignored, and private heap identities are validated before freeing or
//!   validating null/block pointers.

use crate::heap;
use crate::kernel32::memory::{self, MemoryBasicInformation};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE};
use std::ffi::c_void;
use std::ptr::null_mut;

const _: () = assert!(std::mem::size_of::<MemoryBasicInformation>() == 48);

const HEAP_GROWABLE: u32 = 0x0000_0002;
const HEAP_CREATE_ALIGN_16: u32 = 0x0001_0000;
const HEAP_CREATE_ENABLE_EXECUTE: u32 = 0x0004_0000;

const SUPPORTED_HEAP_CREATE_FLAGS: u32 =
    heap::HEAP_NO_SERIALIZE | HEAP_GROWABLE | heap::HEAP_ZERO_MEMORY | HEAP_CREATE_ALIGN_16;
const SUPPORTED_HEAP_ALLOC_FLAGS: u32 = heap::HEAP_NO_SERIALIZE | heap::HEAP_ZERO_MEMORY;
const SUPPORTED_HEAP_ACCESS_FLAGS: u32 = heap::HEAP_NO_SERIALIZE;

#[inline]
fn live_heap(h_heap: HANDLE) -> bool {
    heap::compatibility(h_heap).is_some()
}

/// Slot 3 (`?ClrVirtualAlloc@CExecutionEngine@@EEAAPEAXPEAX_KKK@Z`, RVA `0x199590`).
unsafe extern "win64" fn clr_virtual_alloc(
    this: *mut c_void,
    lp_address: *mut c_void,
    dw_size: usize,
    fl_allocation_type: u32,
    fl_protect: u32,
) -> *mut c_void {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    memory::VirtualAllocFromApp(lp_address, dw_size, fl_allocation_type, fl_protect)
}

/// Slot 4 (`?ClrVirtualFree@CExecutionEngine@@EEAAHPEAX_KK@Z`, RVA `0x22b5d0`).
unsafe extern "win64" fn clr_virtual_free(
    this: *mut c_void,
    lp_address: *mut c_void,
    dw_size: usize,
    dw_free_type: u32,
) -> BOOL {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    memory::VirtualFree(lp_address, dw_size, dw_free_type)
}

/// Slot 5 (`?ClrVirtualQuery@CExecutionEngine@@EEAA_KPEBXPEAU_MEMORY_BASIC_INFORMATION@@_K@Z`, RVA `0x158d28`).
unsafe extern "win64" fn clr_virtual_query(
    this: *mut c_void,
    lp_address: *const c_void,
    lp_buffer: *mut MemoryBasicInformation,
    dw_length: usize,
) -> usize {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    memory::VirtualQuery(lp_address, lp_buffer, dw_length)
}

/// Slot 6 (`?ClrVirtualProtect@CExecutionEngine@@EEAAHPEAX_KKPEAK@Z`, RVA `0x1dc9a0`).
unsafe extern "win64" fn clr_virtual_protect(
    this: *mut c_void,
    lp_address: *mut c_void,
    dw_size: usize,
    fl_new_protect: u32,
    lpfl_old_protect: *mut u32,
) -> BOOL {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if fl_new_protect
        & (memory::PAGE_EXECUTE
            | memory::PAGE_EXECUTE_READ
            | memory::PAGE_EXECUTE_READWRITE
            | memory::PAGE_EXECUTE_WRITECOPY)
        != 0
    {
        teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    memory::VirtualProtect(lp_address, dw_size, fl_new_protect, lpfl_old_protect)
}

/// Slot 7 (`?ClrGetProcessHeap@CExecutionEngine@@EEAAPEAXXZ`, RVA `0x518bd0`).
unsafe extern "win64" fn clr_get_process_heap(this: *mut c_void) -> HANDLE {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    memory::GetProcessHeap()
}

/// Slot 8 (`?ClrHeapCreate@CExecutionEngine@@EEAAPEAXK_K0@Z`, RVA `0x26650c`).
unsafe extern "win64" fn clr_heap_create(
    this: *mut c_void,
    fl_options: u32,
    dw_initial_size: usize,
    dw_maximum_size: usize,
) -> HANDLE {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if fl_options & (HEAP_CREATE_ENABLE_EXECUTE | heap::HEAP_GENERATE_EXCEPTIONS) != 0 {
        teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return null_mut();
    }
    if fl_options & !SUPPORTED_HEAP_CREATE_FLAGS != 0
        || (dw_maximum_size != 0
            && fl_options & HEAP_GROWABLE == 0
            && dw_initial_size > dw_maximum_size)
    {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    memory::HeapCreate(fl_options, dw_initial_size, dw_maximum_size)
}

/// Slot 9 (`?ClrHeapDestroy@CExecutionEngine@@EEAAHPEAX@Z`, RVA `0x501a60`).
unsafe extern "win64" fn clr_heap_destroy(this: *mut c_void, h_heap: HANDLE) -> BOOL {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    memory::HeapDestroy(h_heap)
}

/// Slot 10 (`?ClrHeapAlloc@CExecutionEngine@@EEAAPEAXPEAXK_K@Z`, RVA `0x14bf90`).
unsafe extern "win64" fn clr_heap_alloc(
    this: *mut c_void,
    h_heap: HANDLE,
    dw_flags: u32,
    dw_bytes: usize,
) -> *mut c_void {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if dw_flags & heap::HEAP_GENERATE_EXCEPTIONS != 0 {
        teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return null_mut();
    }
    if dw_flags & !SUPPORTED_HEAP_ALLOC_FLAGS != 0 {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    memory::HeapAlloc(h_heap, dw_flags, dw_bytes)
}

/// Slot 11 (`?ClrHeapFree@CExecutionEngine@@EEAAHPEAXK0@Z`, RVA `0x1424a0`).
unsafe extern "win64" fn clr_heap_free(
    this: *mut c_void,
    h_heap: HANDLE,
    dw_flags: u32,
    lp_mem: *mut c_void,
) -> BOOL {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if dw_flags & !SUPPORTED_HEAP_ACCESS_FLAGS != 0 {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !live_heap(h_heap) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    memory::HeapFree(h_heap, dw_flags, lp_mem)
}

/// Slot 12 (`?ClrHeapValidate@CExecutionEngine@@EEAAHPEAXKPEBX@Z`, RVA `0x501a50`).
unsafe extern "win64" fn clr_heap_validate(
    this: *mut c_void,
    h_heap: HANDLE,
    dw_flags: u32,
    lp_mem: *const c_void,
) -> BOOL {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if dw_flags & !SUPPORTED_HEAP_ACCESS_FLAGS != 0 {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !live_heap(h_heap) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    memory::HeapValidate(h_heap, dw_flags, lp_mem)
}

/// Slot 13 (`?ClrGetProcessExecutableHeap@CExecutionEngine@@EEAAPEAXXZ`, RVA `0x1443d8`).
///
/// Retail reads `g_ExecutableHeapHandle` (`.bss` RVA `0x8e20e0`) and returns
/// directly without modifying `LastError`. Builtins share the shim's lazy
/// singleton rather than running a separate DLL initializer.
unsafe extern "win64" fn clr_get_process_executable_heap(this: *mut c_void) -> HANDLE {
    if !super::valid_memory(this) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    crate::misc::mscoree::GetProcessExecutableHeap()
}

pub(super) const METHODS: [crate::Ptr; 11] = [
    crate::Ptr(clr_virtual_alloc as *const ()),
    crate::Ptr(clr_virtual_free as *const ()),
    crate::Ptr(clr_virtual_query as *const ()),
    crate::Ptr(clr_virtual_protect as *const ()),
    crate::Ptr(clr_get_process_heap as *const ()),
    crate::Ptr(clr_heap_create as *const ()),
    crate::Ptr(clr_heap_destroy as *const ()),
    crate::Ptr(clr_heap_alloc as *const ()),
    crate::Ptr(clr_heap_free as *const ()),
    crate::Ptr(clr_heap_validate as *const ()),
    crate::Ptr(clr_get_process_executable_heap as *const ()),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_LARGE_PAGES, MEM_PRIVATE, MEM_RELEASE, MEM_RESERVE,
        MEM_RESERVE_PLACEHOLDER, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_NOACCESS,
        PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::types::{S_OK, TRUE};
    use std::ptr::null;

    struct SavedError(u32);
    impl SavedError {
        fn save() -> Self {
            Self(teb::last_error())
        }
    }
    impl Drop for SavedError {
        fn drop(&mut self) {
            teb::set_last_error(self.0);
        }
    }

    unsafe fn interfaces() -> (*mut c_void, *mut c_void) {
        let engine = super::super::IEE();
        assert!(!engine.is_null());
        let mut mem = null_mut();
        assert_eq!(
            super::super::query(engine, &super::super::MEMORY, &mut mem),
            S_OK
        );
        assert!(super::super::valid_memory(mem));
        (engine, mem)
    }

    #[test]
    fn vtable_slots_and_invalid_this_are_checked() {
        let _saved = SavedError::save();
        unsafe {
            let (engine, mem) = interfaces();
            let expected = METHODS.map(|p| p.0 as usize);
            let vtbl = mem.cast::<*const usize>().read_unaligned();
            let live = std::slice::from_raw_parts(vtbl.add(3), 11);
            assert_eq!(live, &expected);
            for (i, &slot) in expected.iter().enumerate() {
                assert_ne!(slot, 0);
                assert!(!expected[..i].contains(&slot));
            }

            let page = clr_virtual_alloc(
                mem,
                null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!page.is_null());
            let priv_heap = clr_heap_create(mem, 0, 0, 0);
            assert!(!priv_heap.is_null());
            let block = clr_heap_alloc(mem, priv_heap, 0, 32);
            assert!(!block.is_null());

            let mut forged_shell = [vtbl as usize];
            let forged: *mut c_void = forged_shell.as_mut_ptr().cast();
            for bad_this in [null_mut(), engine, forged] {
                teb::set_last_error(0);
                assert!(clr_virtual_alloc(
                    bad_this,
                    null_mut(),
                    0x1000,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_READWRITE
                )
                .is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                teb::set_last_error(0);
                assert_eq!(clr_virtual_free(bad_this, page, 0, MEM_RELEASE), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                let mut mbi = MemoryBasicInformation::default();
                teb::set_last_error(0);
                assert_eq!(clr_virtual_query(bad_this, page, &mut mbi, 48), 0);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                let mut old = 0x55aa_55aau32;
                teb::set_last_error(0);
                assert_eq!(
                    clr_virtual_protect(bad_this, page, 0x4000, PAGE_READONLY, &mut old),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(old, 0x55aa_55aa);

                teb::set_last_error(0);
                assert!(clr_get_process_heap(bad_this).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                teb::set_last_error(0);
                assert!(clr_heap_create(bad_this, 0, 0, 0).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                teb::set_last_error(0);
                assert_eq!(clr_heap_destroy(bad_this, priv_heap), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                teb::set_last_error(0);
                assert!(clr_heap_alloc(bad_this, priv_heap, 0, 16).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                teb::set_last_error(0);
                assert_eq!(clr_heap_free(bad_this, priv_heap, 0, block), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                teb::set_last_error(0);
                assert_eq!(clr_heap_validate(bad_this, priv_heap, 0, block), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                teb::set_last_error(0);
                assert!(clr_get_process_executable_heap(bad_this).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // None of the rejected calls mutated live allocations or heaps.
            let mut mbi = MemoryBasicInformation::default();
            assert_eq!(clr_virtual_query(mem, page, &mut mbi, 48), 48);
            assert_eq!(mbi.protect, PAGE_READWRITE);
            assert_eq!(clr_heap_validate(mem, priv_heap, 0, block), TRUE);

            assert_eq!(clr_heap_free(mem, priv_heap, 0, block), TRUE);
            assert_eq!(clr_heap_destroy(mem, priv_heap), TRUE);
            assert_eq!(clr_virtual_free(mem, page, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn virtual_memory_lifecycle_wx_and_checked_guest_outputs() {
        let _saved = SavedError::save();
        unsafe {
            let (_, mem) = interfaces();

            // Unsupported or invalid allocation flags fail explicitly.
            assert!(clr_virtual_alloc(
                mem,
                null_mut(),
                0,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE
            )
            .is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(clr_virtual_alloc(
                mem,
                null_mut(),
                0x1000,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS
            )
            .is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(clr_virtual_alloc(
                mem,
                null_mut(),
                2 * 1024 * 1024,
                MEM_RESERVE | MEM_COMMIT | MEM_LARGE_PAGES,
                PAGE_READWRITE,
            )
            .is_null());
            assert_eq!(teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);

            let page = clr_virtual_alloc(
                mem,
                null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!page.is_null());
            page.cast::<u32>().write_unaligned(0x1357_2468);
            assert_eq!(page.cast::<u32>().read_unaligned(), 0x1357_2468);

            // Unaligned guest MemoryBasicInformation output with guard sentinels.
            let mut mbi_raw = [0xa5u8; 50];
            let mbi_ptr = mbi_raw.as_mut_ptr().add(1).cast::<MemoryBasicInformation>();
            assert_eq!(clr_virtual_query(mem, page, mbi_ptr, 47), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(mbi_raw, [0xa5; 50]);
            assert_eq!(clr_virtual_query(mem, page, null_mut(), 48), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(clr_virtual_query(mem, page, mbi_ptr, 48), 48);
            assert_eq!((mbi_raw[0], mbi_raw[49]), (0xa5, 0xa5));
            let mbi = mbi_ptr.read_unaligned();
            assert_eq!(mbi.base_address, page as usize);
            assert_eq!(mbi.allocation_base, page as usize);
            assert_eq!(mbi.state, MEM_COMMIT);
            assert_eq!(mbi.protect, PAGE_READWRITE);
            assert_eq!(mbi.ty, MEM_PRIVATE);

            // Unaligned old-protection output + rejecting self-overlapping output.
            assert_eq!(
                clr_virtual_protect(mem, page, 0x4000, PAGE_READONLY, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                clr_virtual_protect(mem, page, 0x4000, PAGE_READONLY, page.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            let mut old_raw = [0x5au8; 6];
            let old_ptr = old_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                clr_virtual_protect(mem, page, 0x4000, PAGE_READONLY, old_ptr),
                TRUE
            );
            assert_eq!(old_ptr.read_unaligned(), PAGE_READWRITE);
            assert_eq!((old_raw[0], old_raw[5]), (0x5a, 0x5a));

            // Read-only guest outputs fail cleanly with ERROR_NOACCESS instead of faulting.
            assert_eq!(clr_virtual_query(mem, page, page.cast(), 48), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                clr_virtual_protect(mem, page, 0x4000, PAGE_READWRITE, page.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(clr_virtual_query(mem, page, mbi_ptr, 48), 48);
            assert_eq!(mbi_ptr.read_unaligned().protect, PAGE_READONLY);

            // The unmanaged provider cannot allocate or promote code pages.
            assert!(clr_virtual_alloc(
                mem,
                null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_EXECUTE_READWRITE
            )
            .is_null());
            assert_eq!(
                clr_virtual_protect(mem, page, 0x4000, PAGE_EXECUTE_READ, old_ptr),
                FALSE
            );
            assert_eq!(old_ptr.read_unaligned(), PAGE_READWRITE);
            assert_eq!(clr_virtual_query(mem, page, mbi_ptr, 48), 48);
            assert_eq!(mbi_ptr.read_unaligned().protect, PAGE_READONLY);

            // Invalid free flags leave the region intact; decommit then release succeeds.
            assert_eq!(
                clr_virtual_free(mem, page, 0, MEM_RELEASE | MEM_DECOMMIT),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(clr_virtual_free(mem, page, 0x4000, MEM_DECOMMIT), TRUE);
            assert_eq!(clr_virtual_query(mem, page, mbi_ptr, 48), 48);
            assert_eq!(mbi_ptr.read_unaligned().state, MEM_RESERVE);
            assert_eq!(clr_virtual_free(mem, page, 0, MEM_RELEASE), TRUE);
            assert_eq!(clr_virtual_free(mem, page, 0, MEM_RELEASE), FALSE);
        }
    }

    #[test]
    fn heap_identities_validation_and_unsupported_semantics() {
        let _saved = SavedError::save();
        unsafe {
            let (_, mem) = interfaces();

            let process = clr_get_process_heap(mem);
            assert_eq!(process, memory::GetProcessHeap());
            assert_eq!(clr_heap_destroy(mem, process), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Process heap allocation, zero-init, validation, and release.
            let pbuf = clr_heap_alloc(mem, process, heap::HEAP_ZERO_MEMORY, 40);
            assert!(!pbuf.is_null());
            assert!(std::slice::from_raw_parts(pbuf.cast::<u8>(), 40)
                .iter()
                .all(|&b| b == 0));
            assert_eq!(clr_heap_validate(mem, process, 0, null()), TRUE);
            assert_eq!(clr_heap_validate(mem, process, 0, pbuf), TRUE);
            assert_eq!(clr_heap_free(mem, process, 0, pbuf), TRUE);
            assert_eq!(clr_heap_validate(mem, process, 0, pbuf), FALSE);
            assert_eq!(clr_heap_free(mem, process, 0, pbuf), FALSE);

            // Executable heaps and unsupported flags/bounds fail explicitly.
            assert!(clr_heap_create(mem, HEAP_CREATE_ENABLE_EXECUTE, 0, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(clr_heap_create(mem, heap::HEAP_GENERATE_EXCEPTIONS, 0, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(clr_heap_create(mem, 0x8000_0000, 0, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(clr_heap_create(mem, 0, 0x20000, 0x10000).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(clr_heap_alloc(mem, process, heap::HEAP_GENERATE_EXCEPTIONS, 32).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(clr_heap_alloc(mem, process, 0x0010_0000, 32).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                clr_heap_free(mem, process, heap::HEAP_ZERO_MEMORY, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                clr_heap_validate(mem, process, heap::HEAP_ZERO_MEMORY, null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Private heap identity isolation, fixed budget, and forged/destroyed handle checks.
            let h1 = clr_heap_create(mem, 0, 0, 0);
            let h2 = clr_heap_create(mem, heap::HEAP_ZERO_MEMORY, 0x1000, 0x10000);
            assert!(!h1.is_null() && !h2.is_null());
            assert_ne!(h1, process);
            assert_ne!(h2, process);
            assert_ne!(h1, h2);
            let all = heap::all_heaps();
            assert!(all.contains(&h1) && all.contains(&h2));

            let b1 = clr_heap_alloc(mem, h1, 0, 48);
            let b2 = clr_heap_alloc(mem, h2, 0, 64);
            assert!(!b1.is_null() && !b2.is_null());
            assert!(std::slice::from_raw_parts(b2.cast::<u8>(), 64)
                .iter()
                .all(|&b| b == 0));
            // Fixed-size private heap enforces its 64 KiB budget.
            assert!(clr_heap_alloc(mem, h2, 0, 0x20000).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);

            assert_eq!(clr_heap_validate(mem, h1, 0, null()), TRUE);
            assert_eq!(clr_heap_validate(mem, h1, 0, b1), TRUE);
            assert_eq!(
                clr_heap_validate(mem, h1, 0, b1.cast::<u8>().add(1).cast()),
                FALSE
            );
            assert_eq!(
                clr_heap_validate(mem, h1, 0, 0x1000usize as *const c_void),
                FALSE
            );
            assert_eq!(clr_heap_validate(mem, h2, 0, b1), FALSE);
            assert_eq!(clr_heap_validate(mem, process, 0, b1), FALSE);

            let forged = ((h1 as usize) | (1usize << 32)) as HANDLE;
            for bad_heap in [null_mut(), forged] {
                assert!(clr_heap_alloc(mem, bad_heap, 0, 16).is_null());
                assert_eq!(clr_heap_free(mem, bad_heap, 0, null_mut()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(clr_heap_free(mem, bad_heap, 0, b1), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(clr_heap_validate(mem, bad_heap, 0, null()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(clr_heap_validate(mem, bad_heap, 0, b1), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(clr_heap_destroy(mem, bad_heap), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            }

            // Cross-heap free must fail and leave the owning block intact.
            assert_eq!(clr_heap_free(mem, h2, 0, b1), FALSE);
            assert_eq!(clr_heap_free(mem, process, 0, b1), FALSE);
            assert_eq!(clr_heap_validate(mem, h1, 0, b1), TRUE);
            assert_eq!(memory::HeapSize(h1, 0, b1), 48);

            // Null free on a live heap is a no-op returning TRUE.
            assert_eq!(clr_heap_free(mem, h1, 0, null_mut()), TRUE);
            assert_eq!(clr_heap_free(mem, h1, 0, b1), TRUE);
            assert_eq!(clr_heap_destroy(mem, h1), TRUE);
            assert_eq!(clr_heap_destroy(mem, h2), TRUE);

            // Destroyed heap handle is rejected by every heap operation, including null free.
            assert_eq!(clr_heap_destroy(mem, h1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert!(clr_heap_alloc(mem, h1, 0, 16).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(clr_heap_free(mem, h1, 0, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(clr_heap_validate(mem, h1, 0, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn process_executable_heap_matches_the_shim_and_preserves_last_error() {
        let _saved = SavedError::save();
        unsafe {
            let (_, mem) = interfaces();
            let shared = crate::misc::mscoree::GetProcessExecutableHeap();
            let before = heap::all_heaps();
            teb::set_last_error(0x1234);
            assert_eq!(clr_get_process_executable_heap(mem), shared);
            assert_eq!(!shared.is_null(), cfg!(target_arch = "aarch64"));
            assert_eq!(teb::last_error(), 0x1234);
            assert_eq!(heap::all_heaps(), before);
        }
    }
}
