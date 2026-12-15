//! Read-only, kernel-published DWM batch views (`MEM_MAPPED`, `PAGE_READONLY`,
//! `SEC_NO_CHANGE`).
//!
//! Each view owns one 4 KiB guest page inside a 64 KiB-aligned anonymous host
//! mapping that starts `PROT_NONE`, is populated once through an ephemeral
//! `mach_vm_remap` alias (destroyed before returning), and is sealed to
//! `PROT_READ` with `max_protection = VM_PROT_READ`. The guest address is never
//! writable, has no persistent writable alias, and is owned strictly by a
//! private odd VM generation.
//!
//! Lock ordering: callers may hold `SESSION` across `new` and `Drop`, which
//! acquire only `VM` (`SESSION -> VM`). The `build` callback always runs with
//! no VM lock held.

use super::{
    copy_into_restricted_hpage_via_alias, host_mprotect, next_generation, reserve_aligned, vm_lock,
    Alloc, Placeholder, GRANULARITY, HOST_PAGE, MAX_USER, MEM_COMMIT, MEM_MAPPED, PAGE,
    PAGE_READONLY,
};
use std::ffi::c_void;

struct RawBatchMapping(usize);

impl Drop for RawBatchMapping {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = libc::munmap(self.0 as *mut c_void, HOST_PAGE);
            }
        }
    }
}

#[cfg(target_vendor = "apple")]
unsafe fn seal_readonly_host_page(base: usize) -> bool {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_vm_protect(
            target_task: libc::mach_port_t,
            address: u64,
            size: u64,
            set_maximum: i32,
            new_protection: i32,
        ) -> i32;
    }
    const VM_PROT_READ: i32 = 1;
    // Set cur_protection = PROT_READ (and HAS_IO_RESTRICTED_PAGES via
    // host_mprotect) first, then cap max_protection to VM_PROT_READ so neither
    // mprotect nor a later mach_vm_remap can ever gain write or execute rights.
    host_mprotect(base, HOST_PAGE, libc::PROT_READ) == 0
        && mach_vm_protect(
            mach_task_self_,
            base as u64,
            HOST_PAGE as u64,
            1,
            VM_PROT_READ,
        ) == 0
}

#[cfg(not(target_vendor = "apple"))]
unsafe fn seal_readonly_host_page(base: usize) -> bool {
    host_mprotect(base, HOST_PAGE, libc::PROT_READ) == 0
}

/// Owned, read-only kernel-published batch page visible to the guest as a
/// `MEM_MAPPED`, `PAGE_READONLY`, `SEC_NO_CHANGE` 4 KiB view.
#[derive(Debug)]
pub(crate) struct ReadOnlyBatchView {
    base: usize,
    generation: u64,
}

impl ReadOnlyBatchView {
    /// Reserve a 64 KiB-aligned guest page, invoke `build(base)` with no VM
    /// lock held so the caller can encode self-linked guest addresses, copy up
    /// to 4096 bytes through an ephemeral writable alias, and publish the
    /// sealed read-only view.
    pub(crate) fn new(build: impl FnOnce(usize) -> Vec<u8>) -> Option<Self> {
        let base = unsafe { reserve_aligned(0, PAGE, GRANULARITY)? };
        let mut raw = RawBatchMapping(base);
        if base == 0 || base.checked_add(HOST_PAGE).is_none_or(|end| end > MAX_USER) {
            return None;
        }

        // Run the builder outside VM so callers holding SESSION preserve
        // SESSION -> VM lock ordering and no callback runs under VM.
        let bytes = build(base);
        if bytes.len() > PAGE {
            return None;
        }

        if !bytes.is_empty() {
            unsafe {
                copy_into_restricted_hpage_via_alias(base, 0, &bytes).ok()?;
            }
        }
        if !unsafe { seal_readonly_host_page(base) } {
            return None;
        }

        let generation = next_generation().ok()?;
        {
            let mut vm = vm_lock();
            if vm.alloc_containing(base).is_some()
                || vm.allocs.range(base..base + HOST_PAGE).next().is_some()
            {
                return None;
            }
            vm.allocs.insert(
                base,
                Alloc {
                    size: PAGE,
                    prot: PAGE_READONLY,
                    kind: MEM_MAPPED,
                    pagefile: false,
                    builtin_image: false,
                    write_watch: false,
                    placeholder: Placeholder::Ordinary,
                    generation,
                },
            );
            vm.set_range(base, base + PAGE, MEM_COMMIT, PAGE_READONLY);
        }

        raw.0 = 0;
        Some(Self { base, generation })
    }

    pub(crate) fn base(&self) -> usize {
        self.base
    }
}

impl Drop for ReadOnlyBatchView {
    fn drop(&mut self) {
        let mut vm = vm_lock();
        let Some(&alloc) = vm.allocs.get(&self.base) else {
            return;
        };
        if !alloc.is_readonly_batch_view()
            || alloc.generation != self.generation
            || alloc.size != PAGE
        {
            return;
        }
        let end = self.base + alloc.size;
        if unsafe { libc::munmap(self.base as *mut c_void, HOST_PAGE) } != 0 {
            log::error!("ReadOnlyBatchView: munmap failed at {:#x}", self.base);
            return;
        }
        vm.allocs.remove(&self.base);
        vm.remove_range(self.base, end);
        vm.clear_tracking_in(self.base, end);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        allocation_generation, borrow_heap_range, guest_io_accessible, is_guest_exec_vm_addr,
        is_guest_vm_addr, nt_flush_virtual_memory, query, query_virtual_memory_details,
        read_guest_io_bytes, read_guest_io_generation, registered_view_pair,
        unregister_mapped_view, virtual_alloc, virtual_free, write_guest_io_bytes,
        write_guest_io_generation, DiscardVirtualMemory, IsBadReadPtr, IsBadWritePtr, ReadProcessMemory, ResetWriteWatch, VirtualAlloc, VirtualAlloc2,
        VirtualFree, VirtualLock, VirtualProtect, VirtualUnlock, MEM_DECOMMIT, MEM_FREE,
        MEM_PRESERVE_PLACEHOLDER, MEM_PRIVATE, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE,
        MEM_RESET, MEM_RESET_UNDO, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_GUARD,
        PAGE_NOACCESS, PAGE_READWRITE, PAGE_WRITECOPY,
    };
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use crate::kernel32::file::{
        FlushViewOfFile, UnmapViewOfFile, UnmapViewOfFile2, UnmapViewOfFileEx,
    };
    use crate::ntdll::{
        NtFreeVirtualMemory, NtProtectVirtualMemory, NtUnmapViewOfSectionEx,
        STATUS_INVALID_PAGE_PROTECTION, STATUS_INVALID_PARAMETER, STATUS_NOT_MAPPED_VIEW,
        STATUS_UNABLE_TO_FREE_VM,
    };
    use crate::types::{err, FALSE, LPCVOID, LPVOID, NULL, TRUE};

    #[cfg(target_vendor = "apple")]
    unsafe fn query_host_prot_pair(addr: usize) -> (i32, i32) {
        const VM_REGION_BASIC_INFO_64: i32 = 9;
        const VM_REGION_BASIC_INFO_COUNT_64: u32 = 9;
        extern "C" {
            static mach_task_self_: libc::mach_port_t;
            fn mach_vm_region(
                target_task: libc::mach_port_t,
                address: *mut u64,
                size: *mut u64,
                flavor: i32,
                info: *mut i32,
                info_cnt: *mut u32,
                object_name: *mut libc::mach_port_t,
            ) -> i32;
            fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> i32;
        }
        let task = mach_task_self_;
        let mut query_addr = addr as u64;
        let mut query_size = 0u64;
        let mut info = [0i32; 9];
        let mut count = VM_REGION_BASIC_INFO_COUNT_64;
        let mut obj: libc::mach_port_t = 0;
        let kr = mach_vm_region(
            task,
            &mut query_addr,
            &mut query_size,
            VM_REGION_BASIC_INFO_64,
            info.as_mut_ptr(),
            &mut count,
            &mut obj,
        );
        assert_eq!(kr, 0, "mach_vm_region failed: {kr}");
        if obj != 0 && obj != u32::MAX {
            let _ = mach_port_deallocate(task, obj);
        }
        assert!(query_addr <= addr as u64, "address {addr:#x} is unmapped");
        (info[0], info[1])
    }

    #[test]
    fn batch_view_publishes_linked_readonly_mapped_page_and_retires_on_drop() {
        fn assert_send<T: Send>() {}
        assert_send::<ReadOnlyBatchView>();

        let mut callback_base = 0usize;
        let view = ReadOnlyBatchView::new(|base| {
            callback_base = base;
            assert_eq!(base % GRANULARITY, 0);
            // Calling into VM queries here verifies the builder runs with VM unlocked.
            assert!(!is_guest_vm_addr(base));
            #[cfg(target_vendor = "apple")]
            assert_eq!(unsafe { query_host_prot_pair(base).0 }, 0);

            let mut buf = vec![0u8; 96];
            let second_node = (base + 64) as u64;
            buf[0..8].copy_from_slice(&second_node.to_le_bytes());
            buf[8..16].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
            buf[64..72].copy_from_slice(&0u64.to_le_bytes());
            buf[72..80].copy_from_slice(&0x99aa_bbcc_ddee_ff00u64.to_le_bytes());
            buf
        })
        .expect("ReadOnlyBatchView::new must succeed");

        let base = view.base();
        assert_eq!(base, callback_base);

        unsafe {
            let mut page_bytes = [0u8; PAGE];
            assert!(read_guest_io_bytes(base as *const u8, &mut page_bytes).is_ok());
            assert_eq!(
                u64::from_le_bytes(page_bytes[0..8].try_into().unwrap()),
                (base + 64) as u64
            );
            assert_eq!(
                u64::from_le_bytes(page_bytes[8..16].try_into().unwrap()),
                0x1122_3344_5566_7788
            );
            assert_eq!(u64::from_le_bytes(page_bytes[64..72].try_into().unwrap()), 0);
            assert_eq!(
                u64::from_le_bytes(page_bytes[72..80].try_into().unwrap()),
                0x99aa_bbcc_ddee_ff00
            );
            assert!(page_bytes[96..].iter().all(|&b| b == 0));

            let mut rpm = [0u8; 16];
            let mut got = 0usize;
            assert_eq!(
                ReadProcessMemory(
                    CURRENT_PROCESS,
                    base as LPCVOID,
                    rpm.as_mut_ptr().cast(),
                    rpm.len(),
                    &mut got,
                ),
                TRUE
            );
            assert_eq!(got, 16);
            assert_eq!(rpm, page_bytes[..16]);

            let info = query(base).expect("live batch view must query");
            assert_eq!(info.base_address, base);
            assert_eq!(info.allocation_base, base);
            assert_eq!(info.allocation_protect, PAGE_READONLY);
            assert_eq!(info.region_size, PAGE);
            assert_eq!(info.state, MEM_COMMIT);
            assert_eq!(info.protect, PAGE_READONLY);
            assert_eq!(info.ty, MEM_MAPPED);

            let mut region = [0usize; 4];
            assert_eq!(
                query_virtual_memory_details(
                    base as LPCVOID,
                    3,
                    region.as_mut_ptr().cast(),
                    std::mem::size_of_val(&region),
                    std::ptr::null_mut(),
                ),
                0
            );
            assert_eq!(region[0], base);
            assert_eq!(region[1] as u32, PAGE_READONLY);
            assert_eq!(region[2], PAGE);
            assert_eq!(region[3], 0);

            assert_eq!(
                registered_view_pair(base, base + PAGE - 1),
                [Some((base, MEM_MAPPED)); 2]
            );
            assert!(is_guest_vm_addr(base));
            assert!(!is_guest_exec_vm_addr(base));
            assert!(guest_io_accessible(base, PAGE, false));
            assert!(!guest_io_accessible(base, 1, true));
            assert_eq!(IsBadReadPtr(base as LPCVOID, PAGE), FALSE);
            assert_eq!(IsBadReadPtr(base as LPCVOID, PAGE + 1), TRUE);
            assert_eq!(IsBadWritePtr(base as LPVOID, 1), TRUE);
            assert!(write_guest_io_bytes(base as *mut u8, b"mut").is_err());

            #[cfg(target_vendor = "apple")]
            {
                assert_eq!(query_host_prot_pair(base), (1, 1));
                assert!(super::super::writable_hpage_alias(base).is_err());
                assert_ne!(
                    libc::mprotect(base as *mut c_void, HOST_PAGE, libc::PROT_READ | libc::PROT_WRITE),
                    0
                );
            }

            if HOST_PAGE > PAGE {
                let tail = base + PAGE;
                let tail_info = query(tail).expect("host-page tail must report MEM_FREE");
                assert_eq!(tail_info.state, MEM_FREE);
                assert_eq!(tail_info.protect, PAGE_NOACCESS);
                assert_eq!(tail_info.region_size, HOST_PAGE - PAGE);
                assert!(!guest_io_accessible(tail, 1, false));
                assert_eq!(IsBadReadPtr(tail as LPCVOID, 1), TRUE);
                assert!(read_guest_io_bytes(tail as *const u8, &mut [0u8; 1]).is_err());
            }

            let generation =
                allocation_generation(base).expect("live batch view must have generation");
            assert_eq!(generation & 1, 1);
            let mut gen_buf = [0u8; 8];
            assert!(read_guest_io_generation(base as *const u8, &mut gen_buf, generation).is_ok());
            assert_eq!(u64::from_le_bytes(gen_buf), (base + 64) as u64);
            assert!(write_guest_io_generation(base as *mut u8, b"x", generation).is_err());

            // Exercise Send + RAII retirement from another thread.
            std::thread::spawn(move || {
                assert_eq!(view.base(), base);
                drop(view);
            })
            .join()
            .unwrap();

            assert!(!is_guest_vm_addr(base));
            assert_eq!(allocation_generation(base), None);
            assert_eq!(registered_view_pair(base, base + PAGE - 1), [None, None]);
            assert!(!guest_io_accessible(base, 1, false));
            assert!(read_guest_io_generation(base as *const u8, &mut gen_buf, generation).is_err());
            assert!(query(base).is_none_or(|mbi| mbi.state == MEM_FREE));

            // Subsequent batch view must receive a strictly distinct odd generation.
            let next = ReadOnlyBatchView::new(|_| vec![1, 2, 3, 4]).unwrap();
            let next_gen = allocation_generation(next.base()).unwrap();
            assert_eq!(next_gen & 1, 1);
            assert_ne!(next_gen, generation);
        }
    }

    #[test]
    fn batch_view_blocks_guest_protect_free_unmap_reset_and_tampering() {
        let payload = [0x5au8, 0xa5, 0x3c, 0xc3, 0x12, 0x34, 0x56, 0x78];
        let view = ReadOnlyBatchView::new(|_| payload.to_vec()).unwrap();
        let base = view.base();
        let ptr = base as LPVOID;
        let cptr = base as LPCVOID;
        let generation = allocation_generation(base).unwrap();

        unsafe {
            let mut old = 0xdead_beefu32;
            for prot in [
                PAGE_READWRITE,
                PAGE_NOACCESS,
                PAGE_READONLY,
                PAGE_READONLY | PAGE_GUARD,
                PAGE_WRITECOPY,
                PAGE_EXECUTE_READ,
                PAGE_EXECUTE_READWRITE,
            ] {
                assert_eq!(VirtualProtect(ptr, PAGE, prot, &mut old), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(old, 0xdead_beef);

                let mut nt_base = ptr;
                let mut nt_size = PAGE;
                assert_eq!(
                    NtProtectVirtualMemory(CURRENT_PROCESS, &mut nt_base, &mut nt_size, prot, &mut old),
                    STATUS_INVALID_PAGE_PROTECTION
                );
                assert_eq!(old, 0xdead_beef);
            }

            if HOST_PAGE > PAGE {
                assert_eq!(
                    VirtualProtect((base + PAGE) as LPVOID, PAGE, PAGE_NOACCESS, &mut old),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
                assert_eq!(VirtualProtect(ptr, HOST_PAGE, PAGE_READONLY, &mut old), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            }

            assert_eq!(VirtualFree(ptr, 0, MEM_RELEASE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(ptr, PAGE, MEM_RELEASE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(ptr, PAGE, MEM_DECOMMIT), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(VirtualFree(ptr, 0, MEM_DECOMMIT), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(
                VirtualFree(ptr, PAGE, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER),
                FALSE
            );

            let mut free_base = ptr;
            let mut free_size = 0usize;
            assert_eq!(
                NtFreeVirtualMemory(CURRENT_PROCESS, &mut free_base, &mut free_size, MEM_RELEASE),
                STATUS_INVALID_PARAMETER
            );
            free_base = ptr;
            free_size = PAGE;
            assert_eq!(
                NtFreeVirtualMemory(CURRENT_PROCESS, &mut free_base, &mut free_size, MEM_DECOMMIT),
                STATUS_UNABLE_TO_FREE_VM
            );

            assert_eq!(UnmapViewOfFile(cptr), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(UnmapViewOfFile((base + 16) as LPCVOID), FALSE);
            assert_eq!(UnmapViewOfFileEx(cptr, 0), FALSE);
            assert_eq!(UnmapViewOfFile2(CURRENT_PROCESS, cptr, 0), FALSE);
            assert_eq!(
                NtUnmapViewOfSectionEx(CURRENT_PROCESS, cptr, 0),
                STATUS_NOT_MAPPED_VIEW
            );
            assert_eq!(
                NtUnmapViewOfSectionEx(CURRENT_PROCESS, (base + 32) as LPCVOID, 0),
                STATUS_NOT_MAPPED_VIEW
            );
            unregister_mapped_view(base, PAGE);

            assert!(VirtualAlloc(ptr, PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(VirtualAlloc(ptr, PAGE, MEM_COMMIT, PAGE_NOACCESS).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(VirtualAlloc(ptr, PAGE, MEM_COMMIT, PAGE_READONLY).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(VirtualAlloc(ptr, PAGE, MEM_RESERVE, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert!(VirtualAlloc(ptr, PAGE, MEM_RESET, PAGE_READONLY).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert!(VirtualAlloc(ptr, PAGE, MEM_RESET, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert!(VirtualAlloc(ptr, PAGE, MEM_RESET_UNDO, PAGE_READONLY).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert!(VirtualAlloc2(
                NULL,
                ptr,
                PAGE,
                MEM_RESERVE | MEM_REPLACE_PLACEHOLDER,
                PAGE_READWRITE,
                NULL,
                0,
            )
            .is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(DiscardVirtualMemory(ptr, PAGE), err::ERROR_INVALID_ADDRESS);
            assert_eq!(VirtualLock(ptr, PAGE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(VirtualUnlock(ptr, PAGE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(ResetWriteWatch(ptr, PAGE), u32::MAX);
            assert!(borrow_heap_range(base, PAGE).is_none());

            let mut flush_addr = cptr;
            let mut flush_len = PAGE;
            assert_eq!(
                nt_flush_virtual_memory(&mut flush_addr, &mut flush_len) as u32,
                0xc000_0088
            );
            assert_eq!(FlushViewOfFile(cptr, PAGE), TRUE);

            // All data, metadata, generation, and host protections remain intact.
            let mut check = [0u8; 8];
            assert!(read_guest_io_bytes(base as *const u8, &mut check).is_ok());
            assert_eq!(check, payload);
            let info = query(base).unwrap();
            assert_eq!(info.state, MEM_COMMIT);
            assert_eq!(info.protect, PAGE_READONLY);
            assert_eq!(info.ty, MEM_MAPPED);
            assert_eq!(info.region_size, PAGE);
            assert_eq!(allocation_generation(base), Some(generation));
            #[cfg(target_vendor = "apple")]
            assert_eq!(query_host_prot_pair(base), (1, 1));
        }

        drop(view);
        assert!(!is_guest_vm_addr(base));
        assert_eq!(allocation_generation(base), None);
    }

    #[test]
    fn batch_view_enforces_page_limit_and_cleans_up_on_oversized_or_panic() {
        // Empty payload (0 <= 4096) produces a zero-filled 4 KiB read-only page.
        let empty = ReadOnlyBatchView::new(|_| Vec::new()).expect("empty payload must succeed");
        let mut buf = [0xffu8; PAGE];
        unsafe {
            assert!(read_guest_io_bytes(empty.base() as *const u8, &mut buf).is_ok());
        }
        assert!(buf.iter().all(|&b| b == 0));
        drop(empty);

        // Exact 4096-byte payload succeeds and preserves every byte.
        let full_src: Vec<u8> = (0..PAGE).map(|i| (i.wrapping_mul(31) ^ 0x5a) as u8).collect();
        let full = ReadOnlyBatchView::new(|_| full_src.clone()).expect("4096-byte payload must succeed");
        unsafe {
            assert!(read_guest_io_bytes(full.base() as *const u8, &mut buf).is_ok());
        }
        assert_eq!(&buf[..], &full_src[..]);
        drop(full);

        // Oversized payload (> 4096) returns None and unmaps its reservation.
        let mut oversized_base = 0usize;
        let oversized = ReadOnlyBatchView::new(|base| {
            oversized_base = base;
            vec![0xabu8; PAGE + 1]
        });
        assert!(oversized.is_none());
        assert_ne!(oversized_base, 0);
        assert!(!is_guest_vm_addr(oversized_base));
        assert!(query(oversized_base).is_none_or(|mbi| mbi.state == MEM_FREE));

        // A panicking builder unwinds cleanly and releases the reservation.
        let panic_base = std::sync::atomic::AtomicUsize::new(0);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = ReadOnlyBatchView::new(|base| {
                panic_base.store(base, std::sync::atomic::Ordering::Relaxed);
                panic!("builder abort");
            });
        }));
        assert!(outcome.is_err());
        let leaked = panic_base.load(std::sync::atomic::Ordering::Relaxed);
        assert_ne!(leaked, 0);
        assert!(!is_guest_vm_addr(leaked));
        assert!(query(leaked).is_none_or(|mbi| mbi.state == MEM_FREE));
    }

    #[test]
    fn batch_view_drop_checks_exact_generation_ownership() {
        let live = ReadOnlyBatchView::new(|_| vec![0x77; 16]).unwrap();
        let base = live.base();
        let live_gen = live.generation;

        // Dropping a mismatched generation for the same address must not retire live.
        let stale = ReadOnlyBatchView {
            base,
            generation: live_gen.wrapping_add(2),
        };
        drop(stale);
        assert!(is_guest_vm_addr(base));
        assert_eq!(allocation_generation(base), Some(live_gen));
        let mut got = [0u8; 16];
        unsafe {
            assert!(read_guest_io_bytes(base as *const u8, &mut got).is_ok());
        }
        assert_eq!(got, [0x77; 16]);
        drop(live);
        assert!(!is_guest_vm_addr(base));

        // Dropping a bogus handle targeting a guest VirtualAlloc must leave it intact.
        unsafe {
            let va = virtual_alloc(0, HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            let va_gen = allocation_generation(va).unwrap();
            let foreign = ReadOnlyBatchView {
                base: va,
                generation: va_gen,
            };
            drop(foreign);
            let info = query(va).unwrap();
            assert_eq!(info.state, MEM_COMMIT);
            assert_eq!(info.ty, MEM_PRIVATE);
            assert_eq!(info.protect, PAGE_READWRITE);
            virtual_free(va, 0, MEM_RELEASE).unwrap();
        }
    }
}
