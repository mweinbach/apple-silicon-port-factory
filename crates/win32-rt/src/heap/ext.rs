//! Extended NT/Win32 heap exports (`RtlExtendHeap`, `HeapExtend`, `RtlProtectHeap`)
//! backed by checked `MEM_PRIVATE` guest virtual memory segments.
//!
//! Corroborated Win64 signatures:
//! - `ntdll!RtlExtendHeap(PVOID HeapHandle, ULONG Flags, PVOID Base, SIZE_T Size) -> NTSTATUS`
//!   (Windows NT 3.51–5.2 / Server 2003 x64 `ntrtl.h`; ReactOS `ntdll.spec`: `RtlExtendHeap(ptr long ptr ptr)`).
//! - `kernel32!HeapExtend(HANDLE hHeap, DWORD dwFlags, LPVOID lpBase, SIZE_T dwBytes) -> BOOL`
//!   (Windows NT 3.51–5.2 / Server 2003 x64 wrapper over `RtlExtendHeap` + `BaseSetLastNTError`).
//! - `ntdll!RtlProtectHeap(PVOID HeapHandle, BOOLEAN MakeReadOnly) -> VOID`
//!   (Windows NT 4.0–Windows 11 x64 `ntrtl.h`; ReactOS `ntdll.spec`: `RtlProtectHeap(ptr long)`).

use super::segment::{self, HeapSegment};
use super::{process_heap, with_heap, HEAP_NO_SERIALIZE};
use crate::ntdll::{
    RtlSetLastWin32ErrorAndNtStatusFromNtStatus, STATUS_CONFLICTING_ADDRESSES,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_SUCCESS,
};
use crate::types::{BOOL, FALSE, HANDLE, NTSTATUS, TRUE};
use std::ffi::c_void;

/// Attach a caller-supplied committed `MEM_PRIVATE` `PAGE_READWRITE` virtual
/// memory region to an existing private heap as a `HEAP_SEGMENT_USER_ALLOCATED`
/// segment. The caller retains VM ownership (`HeapDestroy` does not unmap it).
pub unsafe extern "win64" fn RtlExtendHeap(
    handle: HANDLE,
    flags: u32,
    base: *mut c_void,
    size: usize,
) -> NTSTATUS {
    if crate::shadow::heap_on() {
        return STATUS_NOT_SUPPORTED;
    }
    if flags & !HEAP_NO_SERIALIZE != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if handle == process_heap() {
        return STATUS_NOT_SUPPORTED;
    }
    let start = base as usize;
    let reservation = match segment::validate_user_segment(start, size) {
        Ok(ab) => ab,
        Err(status) => return status,
    };
    let end = start + size;

    match with_heap(handle, flags, |heap| {
        let heap = heap.ok_or(STATUS_NOT_SUPPORTED)?;
        if heap.code_heap {
            return Err(STATUS_NOT_SUPPORTED);
        }
        segment::check_writable_heap(heap.protected)?;
        segment::check_segment_capacity(heap.segments.len())?;

        // Reject any overlap with this heap's owned or attached segments.
        if heap
            .segments
            .iter()
            .any(|seg| seg.contains_range(start, end))
        {
            return Err(STATUS_CONFLICTING_ADDRESSES);
        }

        // Re-validate VM provenance right before claiming the range so a
        // concurrent `VirtualFree`/`VirtualProtect` cannot sneak past.
        if segment::validate_user_segment(start, size)? != reservation {
            return Err(STATUS_INVALID_PARAMETER);
        }

        // Atomically claim against all live private heaps.
        segment::claim_user_segment_range(start, end)?;

        let seg_id = heap.next_seg_id;
        heap.next_seg_id = heap.next_seg_id.wrapping_add(1);
        heap.segments
            .push(HeapSegment::new_user(seg_id, start, size, reservation));
        if heap.limit != usize::MAX {
            heap.limit = heap.limit.saturating_add(size);
        }
        Ok(())
    }) {
        Ok(()) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

/// Win32 wrapper over `ntdll!RtlExtendHeap` that translates failing `NTSTATUS`
/// codes into the thread's last Win32 error and returns `BOOL`.
pub unsafe extern "win64" fn HeapExtend(
    handle: HANDLE,
    flags: u32,
    base: *mut c_void,
    size: usize,
) -> BOOL {
    let status = RtlExtendHeap(handle, flags, base, size);
    if status < 0 {
        RtlSetLastWin32ErrorAndNtStatusFromNtStatus(status);
        FALSE
    } else {
        TRUE
    }
}

/// Toggle page protection of a private heap's checked `MEM_PRIVATE` segments
/// between `PAGE_READONLY` (`make_read_only != 0`) and `PAGE_READWRITE` (`0`).
///
/// Never protects host allocator (`libc::malloc`) pages (including the process
/// heap), never modifies executable pages, and ignores invalid/destroyed or
/// shadow-mode handles safely.
pub unsafe extern "win64" fn RtlProtectHeap(handle: HANDLE, make_read_only: u8) {
    if crate::shadow::heap_on() || handle == process_heap() {
        return;
    }
    let read_only = make_read_only != 0;
    let _ = with_heap(handle, 0, |heap| {
        let Some(heap) = heap else {
            return Ok(());
        };
        if heap.code_heap || heap.protected == read_only {
            return Ok(());
        }
        let spans: Vec<_> = heap
            .segments
            .iter()
            .filter(|seg| seg.committed_size() != 0)
            .map(|seg| (seg.reservation(), seg.base(), seg.committed_size()))
            .collect();
        if !crate::kernel32::memory::protect_heap_ranges(&spans, read_only) {
            return Ok(());
        }
        for seg in &mut heap.segments {
            seg.protected_by_us = read_only;
        }
        heap.protected = read_only;
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapCompact, HeapCreate, HeapDestroy, HeapFree, HeapReAlloc,
        HeapSize, HeapSummary, HeapValidate, IsBadReadPtr, IsBadWritePtr, MemoryBasicInformation,
        VirtualAlloc, VirtualFree, VirtualProtect, VirtualQuery, MEM_COMMIT, MEM_FREE, MEM_PRIVATE,
        MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_NOACCESS,
        PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::ntdll::{
        RtlAllocateHeap, RtlCreateHeap, RtlDestroyHeap, RtlGetUserInfoHeap, RtlSetUserValueHeap,
        STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE,
    };
    use crate::teb;
    use crate::types::err;
    use std::mem::size_of;
    use std::ptr::{null, null_mut};

    unsafe fn query_mbi(ptr: *const c_void) -> MemoryBasicInformation {
        // Test unaligned output buffer for VirtualQuery as well.
        let mut raw = [0u8; size_of::<MemoryBasicInformation>() + 2];
        let out = raw.as_mut_ptr().add(1).cast::<MemoryBasicInformation>();
        let written = VirtualQuery(ptr, out, size_of::<MemoryBasicInformation>());
        assert_eq!(written, size_of::<MemoryBasicInformation>());
        out.read_unaligned()
    }

    #[test]
    fn heap_ext_exports_match_win64_signatures() {
        let _: unsafe extern "win64" fn(HANDLE, u32, *mut c_void, usize) -> NTSTATUS =
            RtlExtendHeap;
        let _: unsafe extern "win64" fn(HANDLE, u32, *mut c_void, usize) -> BOOL = HeapExtend;
        let _: unsafe extern "win64" fn(HANDLE, u8) = RtlProtectHeap;
    }

    #[test]
    fn private_heap_is_vm_backed_and_rtl_protect_heap_toggles_readonly() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            assert!(!h.is_null());

            let p = HeapAlloc(h, heap::HEAP_ADD_USER_INFO | heap::HEAP_ZERO_MEMORY, 128);
            assert!(!p.is_null());
            p.cast::<u8>().write_bytes(0xA5, 128);
            let marker = 0x1234_5678usize as *mut c_void;
            assert_eq!(RtlSetUserValueHeap(h, 0, p, marker), 1);

            // Private heap block lives in MEM_PRIVATE MEM_COMMIT PAGE_READWRITE VM.
            let mbi = query_mbi(p);
            assert_eq!(mbi.ty, MEM_PRIVATE);
            assert_eq!(mbi.state, MEM_COMMIT);
            assert_eq!(mbi.protect, PAGE_READWRITE);
            assert_eq!(IsBadReadPtr(p, 128), FALSE);
            assert_eq!(IsBadWritePtr(p, 128), FALSE);

            // Protect the heap: observable via VirtualQuery and IsBadWritePtr.
            RtlProtectHeap(h, 1);
            let mbi_ro = query_mbi(p);
            assert_eq!(mbi_ro.state, MEM_COMMIT);
            assert_eq!(mbi_ro.protect, PAGE_READONLY);
            assert_eq!(IsBadReadPtr(p, 128), FALSE);
            assert_eq!(IsBadWritePtr(p, 128), TRUE);
            assert_eq!(p.cast::<[u8; 16]>().read_unaligned(), [0xA5; 16]);

            // Idempotent second protect keeps PAGE_READONLY.
            RtlProtectHeap(h, 1);
            assert_eq!(query_mbi(p).protect, PAGE_READONLY);

            // Read-only queries succeed while protected.
            assert_eq!(HeapSize(h, 0, p), 128);
            assert_eq!(HeapValidate(h, 0, p), TRUE);
            assert_eq!(HeapValidate(h, 0, null()), TRUE);
            let mut uv = null_mut();
            let mut uf = 0u32;
            assert_eq!(RtlGetUserInfoHeap(h, 0, p, &mut uv, &mut uf), 1);
            assert_eq!(uv, marker);
            let mut sum = [0u8; 40];
            sum.as_mut_ptr().cast::<u32>().write_unaligned(40);
            assert_eq!(HeapSummary(h, 0, sum.as_mut_ptr().cast()), TRUE);

            // Mutations fail cleanly without faulting while protected.
            assert!(HeapAlloc(h, 0, 32).is_null());
            assert_eq!(teb::last_status() as i32, STATUS_ACCESS_VIOLATION);
            assert!(HeapReAlloc(h, 0, p, 256).is_null());
            assert_eq!(HeapFree(h, 0, p), FALSE);
            assert_eq!(RtlSetUserValueHeap(h, 0, p, null_mut()), 0);
            assert_eq!(HeapSize(h, 0, p), 128);

            // Unprotect restores PAGE_READWRITE and mutations succeed.
            RtlProtectHeap(h, 0);
            let mbi_rw = query_mbi(p);
            assert_eq!(mbi_rw.state, MEM_COMMIT);
            assert_eq!(mbi_rw.protect, PAGE_READWRITE);
            assert_eq!(IsBadWritePtr(p, 128), FALSE);
            p.cast::<u8>().write_unaligned(0x5A);
            assert_eq!(p.cast::<u8>().read_unaligned(), 0x5A);
            let q = HeapReAlloc(h, heap::HEAP_ZERO_MEMORY, p, 256);
            assert!(!q.is_null());
            assert_eq!(q.cast::<u8>().read_unaligned(), 0x5A);
            assert_eq!(q.cast::<u8>().add(200).read_unaligned(), 0);
            assert!(heap::is_ours(q));
            assert_eq!(heap::size(q), Some(256));
            assert!(heap::free(q));

            // Re-protect and verify HeapDestroy cleanly unmaps even while read-only.
            let r = HeapAlloc(h, 0, 64);
            assert!(!r.is_null());
            let r_addr = r;
            RtlProtectHeap(h, 1);
            assert_eq!(query_mbi(r_addr).protect, PAGE_READONLY);
            assert_eq!(HeapDestroy(h), TRUE);
            assert_eq!(query_mbi(r_addr).state, MEM_FREE);
        }
    }

    #[test]
    fn rtl_protect_heap_never_touches_process_heap_invalid_handles_or_executable_pages() {
        unsafe {
            // Process heap uses host allocator: RtlProtectHeap must be a safe no-op.
            let proc_heap = GetProcessHeap();
            let pb = HeapAlloc(proc_heap, heap::HEAP_ZERO_MEMORY, 64);
            assert!(!pb.is_null());
            RtlProtectHeap(proc_heap, 1);
            assert_eq!(IsBadWritePtr(pb, 64), FALSE);
            pb.cast::<u8>().write_unaligned(0x33);
            let pb2 = HeapAlloc(proc_heap, 0, 32);
            assert!(!pb2.is_null());
            assert_eq!(HeapFree(proc_heap, 0, pb2), TRUE);
            assert_eq!(HeapFree(proc_heap, 0, pb), TRUE);
            RtlProtectHeap(proc_heap, 0);

            // Invalid / null / destroyed handles are safe no-ops.
            RtlProtectHeap(null_mut(), 1);
            RtlProtectHeap(0xdead_0000usize as HANDLE, 1);
            let dead = HeapCreate(0, 0, 0);
            assert_eq!(HeapDestroy(dead), TRUE);
            RtlProtectHeap(dead, 1);
            RtlProtectHeap(dead, 0);

            // Executable pages inside a private heap segment must NEVER be changed.
            let h = HeapCreate(0, 0, 0);
            let p = HeapAlloc(h, 0, 64);
            assert!(!p.is_null());
            let mut old = 0u32;
            assert_eq!(VirtualProtect(p, 4096, PAGE_EXECUTE_READ, &mut old), TRUE);
            assert_eq!(query_mbi(p).protect, PAGE_EXECUTE_READ);
            RtlProtectHeap(h, 1);
            assert_eq!(query_mbi(p).protect, PAGE_EXECUTE_READ);
            RtlProtectHeap(h, 0);
            assert_eq!(query_mbi(p).protect, PAGE_EXECUTE_READ);
            // Restore RW before destroy.
            assert_eq!(VirtualProtect(p, 4096, PAGE_READWRITE, &mut old), TRUE);
            assert_eq!(HeapDestroy(h), TRUE);
        }
    }

    #[test]
    fn rtl_extend_heap_and_heap_extend_add_checked_user_segments_and_preserve_ownership() {
        unsafe {
            // Fixed 64 KiB private heap.
            let h = RtlCreateHeap(0, null_mut(), 0x10000, 0, null_mut(), null());
            assert!(!h.is_null());
            let cap_before = HeapCompact(h, 0);
            assert_eq!(cap_before, 0x10000 - 16);

            // Fill most of the initial fixed limit (56 KiB).
            let a = RtlAllocateHeap(h, heap::HEAP_ZERO_MEMORY, 0xE000);
            assert!(!a.is_null());
            // Exceeding the fixed limit fails before extending.
            assert!(RtlAllocateHeap(h, 0, 0x8000).is_null());

            // Allocate a genuine committed MEM_PRIVATE PAGE_READWRITE guest segment.
            let ext_size = 0x20000usize;
            let ext_buf = VirtualAlloc(
                null_mut(),
                ext_size,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!ext_buf.is_null());

            // Extending via HeapExtend succeeds and raises capacity by ext_size.
            assert_eq!(HeapExtend(h, 0, ext_buf, ext_size), TRUE);
            assert_eq!(HeapCompact(h, 0), cap_before - (0xE000 + 16) + ext_size);

            // Duplicate / overlapping extend on same or other heap is rejected.
            assert_eq!(
                RtlExtendHeap(h, 0, ext_buf, ext_size),
                STATUS_CONFLICTING_ADDRESSES
            );
            assert_eq!(
                RtlExtendHeap(h, 0, ext_buf.cast::<u8>().add(0x1000).cast(), 0x1000),
                STATUS_CONFLICTING_ADDRESSES
            );
            let other = HeapCreate(0, 0, 0);
            assert_eq!(HeapExtend(other, 0, ext_buf, ext_size), FALSE);
            assert!(RtlDestroyHeap(other).is_null());

            // Previously-failing 32 KiB allocation now succeeds inside [ext_buf, ext_buf + ext_size)!
            let b = RtlAllocateHeap(h, heap::HEAP_ZERO_MEMORY, 0x8000);
            assert!(!b.is_null());
            let b_addr = b as usize;
            let ext_start = ext_buf as usize;
            assert!(
                b_addr >= ext_start && b_addr + 0x8000 <= ext_start + ext_size,
                "extended block {b_addr:#x} not inside user segment [{ext_start:#x}, {:#x})",
                ext_start + ext_size
            );
            b.cast::<u8>().write_bytes(0x7C, 0x8000);
            assert_eq!(HeapSize(h, 0, b), 0x8000);
            assert_eq!(HeapValidate(h, 0, b), TRUE);
            assert_eq!(heap::size(b), Some(0x8000));

            // RtlProtectHeap protects BOTH heap-owned and user-attached segments.
            RtlProtectHeap(h, 1);
            assert_eq!(query_mbi(a).protect, PAGE_READONLY);
            assert_eq!(query_mbi(b).protect, PAGE_READONLY);
            assert_eq!(IsBadWritePtr(b, 0x8000), TRUE);
            assert_eq!(b.cast::<u8>().read_unaligned(), 0x7C);

            // Extending while protected fails with STATUS_ACCESS_VIOLATION.
            let ext2 = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!ext2.is_null());
            assert_eq!(RtlExtendHeap(h, 0, ext2, 0x10000), STATUS_ACCESS_VIOLATION);

            // Unprotect restores both segments to PAGE_READWRITE.
            RtlProtectHeap(h, 0);
            assert_eq!(query_mbi(a).protect, PAGE_READWRITE);
            assert_eq!(query_mbi(b).protect, PAGE_READWRITE);
            assert_eq!(IsBadWritePtr(b, 0x8000), FALSE);
            assert_eq!(RtlExtendHeap(h, 0, ext2, 0x10000), STATUS_SUCCESS);

            // Destroying the heap unmaps owned segment `a` but preserves caller-owned `ext_buf`/`ext2`.
            let a_addr = a;
            assert!(RtlDestroyHeap(h).is_null());
            assert_eq!(query_mbi(a_addr).state, MEM_FREE);
            assert_eq!(query_mbi(ext_buf).state, MEM_COMMIT);
            assert_eq!(query_mbi(ext_buf).protect, PAGE_READWRITE);
            assert_eq!(query_mbi(ext2).state, MEM_COMMIT);

            // After destroy, the caller-owned range can be re-attached to a new heap.
            let h2 = HeapCreate(0, 0, 0);
            assert_eq!(RtlExtendHeap(h2, 0, ext_buf, ext_size), STATUS_SUCCESS);
            let c = HeapAlloc(h2, 0, 256);
            assert!(!c.is_null());
            assert!((c as usize) >= ext_start && (c as usize) + 256 <= ext_start + ext_size);
            assert_eq!(HeapDestroy(h2), TRUE);

            // Caller cleans up its own VirtualAlloc buffers.
            assert_eq!(VirtualFree(ext_buf, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(ext2, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn protect_preflights_later_segments_and_executable_host_page_siblings() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            let p = HeapAlloc(h, 0, 100);
            let ext = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!p.is_null() && !ext.is_null());
            assert_eq!(RtlExtendHeap(h, 0, ext, 0x1000), STATUS_SUCCESS);
            let mut old = 0;
            assert_eq!(VirtualProtect(ext, 0x1000, PAGE_NOACCESS, &mut old), TRUE);
            RtlProtectHeap(h, 1);
            assert_eq!(query_mbi(p).protect, PAGE_READWRITE);
            assert_eq!(query_mbi(ext).protect, PAGE_NOACCESS);
            assert_eq!(VirtualProtect(ext, 0x1000, PAGE_READWRITE, &mut old), TRUE);
            if segment::HOST_PAGE > 0x1000 {
                let sibling = ext.cast::<u8>().add(0x1000).cast();
                assert_eq!(
                    VirtualProtect(sibling, 0x1000, PAGE_EXECUTE_READ, &mut old),
                    TRUE
                );
                RtlProtectHeap(h, 1);
                assert_eq!(query_mbi(p).protect, PAGE_READWRITE);
                assert_eq!(query_mbi(ext).protect, PAGE_READWRITE);
                assert_eq!(query_mbi(sibling).protect, PAGE_EXECUTE_READ);
                assert_eq!(
                    VirtualProtect(sibling, 0x1000, PAGE_READWRITE, &mut old),
                    TRUE
                );
            }
            RtlProtectHeap(h, 1);
            assert_eq!(query_mbi(p).protect, PAGE_READONLY);
            assert_eq!(query_mbi(ext).protect, PAGE_READONLY);
            RtlProtectHeap(h, 0);
            assert_eq!(HeapDestroy(h), TRUE);
            assert_eq!(VirtualFree(ext, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn extend_heap_rejects_invalid_handles_flags_alignment_and_non_private_or_exec_regions() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            let vm = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!h.is_null() && !vm.is_null());

            // Bad handles and flags.
            assert_eq!(
                RtlExtendHeap(null_mut(), 0, vm, 0x10000),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                RtlExtendHeap(0xdead_0000usize as HANDLE, 0, vm, 0x10000),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                RtlExtendHeap(GetProcessHeap(), 0, vm, 0x10000),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(HeapExtend(GetProcessHeap(), 0, vm, 0x10000), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                RtlExtendHeap(h, 0x8000, vm, 0x10000),
                STATUS_INVALID_PARAMETER
            );

            // Bad base / size / alignment / overflow.
            assert_eq!(
                RtlExtendHeap(h, 0, null_mut(), 0x10000),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlExtendHeap(h, 0, vm, 0), STATUS_INVALID_PARAMETER);
            assert_eq!(RtlExtendHeap(h, 0, vm, 0x800), STATUS_INVALID_PARAMETER);
            assert_eq!(
                RtlExtendHeap(h, 0, vm.cast::<u8>().add(16).cast(), 0x1000),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlExtendHeap(h, 0, vm, usize::MAX),
                STATUS_INVALID_PARAMETER
            );

            // Stack and host-allocator buffers are rejected.
            let mut stack_buf = [0u8; 8192];
            let aligned_stack = ((stack_buf.as_mut_ptr() as usize + 0xfff) & !0xfff) as *mut c_void;
            assert_eq!(
                RtlExtendHeap(h, 0, aligned_stack, 0x1000),
                STATUS_INVALID_PARAMETER
            );
            let proc_buf = HeapAlloc(GetProcessHeap(), 0, 0x10000);
            let aligned_proc = ((proc_buf as usize + 0xfff) & !0xfff) as *mut c_void;
            assert_eq!(
                RtlExtendHeap(h, 0, aligned_proc, 0x1000),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(HeapFree(GetProcessHeap(), 0, proc_buf), TRUE);

            // Uncommitted, RO, NOACCESS, and executable VM regions are rejected.
            let reserved = VirtualAlloc(null_mut(), 0x10000, MEM_RESERVE, PAGE_READWRITE);
            assert_eq!(
                RtlExtendHeap(h, 0, reserved, 0x10000),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(VirtualFree(reserved, 0, MEM_RELEASE), TRUE);

            let exec_rw = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            );
            assert_eq!(
                RtlExtendHeap(h, 0, exec_rw, 0x10000),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(VirtualFree(exec_rw, 0, MEM_RELEASE), TRUE);

            let mut old = 0u32;
            assert_eq!(VirtualProtect(vm, 0x10000, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(RtlExtendHeap(h, 0, vm, 0x10000), STATUS_INVALID_PARAMETER);
            assert_eq!(VirtualProtect(vm, 0x10000, PAGE_NOACCESS, &mut old), TRUE);
            assert_eq!(RtlExtendHeap(h, 0, vm, 0x10000), STATUS_INVALID_PARAMETER);
            assert_eq!(VirtualProtect(vm, 0x10000, PAGE_READWRITE, &mut old), TRUE);

            // Cleanup.
            assert_eq!(HeapDestroy(h), TRUE);
            assert_eq!(HeapExtend(h, 0, vm, 0x10000), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(VirtualFree(vm, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn remapped_extension_is_not_reprotected_or_poisoned() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            let buf = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert_eq!(RtlExtendHeap(h, 0, buf, 0x10000), STATUS_SUCCESS);
            let block = HeapAlloc(h, 0, 64);
            assert!((buf as usize..buf as usize + 0x10000).contains(&(block as usize)));
            let saved = block
                .cast::<u8>()
                .sub(16)
                .cast::<[u8; 16]>()
                .read_unaligned();
            assert_eq!(VirtualFree(buf, 0, MEM_RELEASE), TRUE);
            let replacement = VirtualAlloc(buf, 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert_eq!(replacement, buf);
            replacement.cast::<u8>().write_bytes(0x5a, 0x10000);
            // Even a byte-for-byte copy of the old header cannot restore its identity.
            let header = block.cast::<u8>().sub(16);
            header.cast::<[u8; 16]>().write_unaligned(saved);
            assert!(!heap::is_ours(block));
            assert_eq!(heap::size(block), None);
            assert!(heap::summary(h).is_err());
            assert!(heap::walk_checked(h, null()).is_err());
            assert!(!heap::free(block));
            assert!(HeapReAlloc(h, 0, block, 0x20000).is_null());
            assert_eq!(header.cast::<[u8; 16]>().read_unaligned(), saved);
            header.write_bytes(0x5a, 16);
            RtlProtectHeap(h, 1);
            assert_eq!(query_mbi(buf).protect, PAGE_READWRITE);
            RtlProtectHeap(h, 0);
            assert_eq!(HeapDestroy(h), TRUE);
            assert!(
                std::slice::from_raw_parts(replacement.cast::<u8>(), 0x10000)
                    .iter()
                    .all(|&b| b == 0x5a)
            );
            assert_eq!(VirtualFree(buf, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn moving_realloc_and_user_value_honor_protected_tail() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            let buf = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert_eq!(RtlExtendHeap(h, 0, buf, 0x10000), STATUS_SUCCESS);
            let p = HeapAlloc(h, heap::HEAP_ADD_USER_INFO, 0x8000);
            assert!(!p.is_null());
            p.cast::<u8>().write_bytes(0x57, 0x8000);
            let tail = buf.cast::<u8>().add(0x8000).cast();
            let mut old = 0;
            assert_eq!(VirtualProtect(tail, 4096, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(RtlSetUserValueHeap(h, 0, p, p), 0);
            assert!(HeapReAlloc(h, 0, p, 0x20000).is_null());
            assert_eq!(heap::summary(h).unwrap().0, 0x8000);
            assert_eq!(VirtualProtect(tail, 4096, PAGE_READWRITE, &mut old), TRUE);
            let q = HeapReAlloc(h, heap::HEAP_ZERO_MEMORY, p, 0x20000);
            assert!(!q.is_null() && q != p);
            assert!(std::slice::from_raw_parts(q.cast::<u8>(), 0x8000)
                .iter()
                .all(|&b| b == 0x57));
            assert_eq!(q.cast::<u8>().add(0x8000).read(), 0);
            assert_eq!(HeapDestroy(h), TRUE);
            assert_eq!(VirtualFree(buf, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn guest_virtual_free_of_owned_segment_does_not_corrupt_subsequent_occupant() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            let p = HeapAlloc(h, 0, 64);
            assert!(!p.is_null());
            let mbi = query_mbi(p);
            let base = mbi.allocation_base as *mut c_void;

            // Malicious guest frees the heap's owned reservation behind its back.
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
            // Guest allocates a new unrelated mapping at that exact address if available.
            let replacement = VirtualAlloc(base, 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            // HeapDestroy must check host-only generation and NEVER unmap `replacement`!
            assert_eq!(HeapDestroy(h), TRUE);
            if !replacement.is_null() {
                assert_eq!(query_mbi(replacement).state, MEM_COMMIT);
                assert_eq!(VirtualFree(replacement, 0, MEM_RELEASE), TRUE);
            }
        }
    }
}
