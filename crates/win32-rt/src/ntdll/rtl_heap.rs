//! NT heap entry points over the same handles and allocations used by kernel32.
//! Adapted from Wine 12.0-rc2 dlls/ntdll/heap.c and include/winternl.h.
//! Copyright 1996 Alexandre Julliard, 1998 Ulrich Weigand and the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    RtlSetLastWin32ErrorAndNtStatusFromNtStatus, STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL,
    STATUS_INVALID_HANDLE, STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER,
    STATUS_NOT_SUPPORTED, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::heap;
use crate::kernel32::memory::inaccessible;
use crate::types::{err, HANDLE, NTSTATUS};
use std::ffi::c_void;
use std::ptr::{addr_of, addr_of_mut, null_mut};

const HEAP_GROWABLE: u32 = 0x2;
const HEAP_CREATE_ALIGN_16: u32 = 0x10000;
const HEAP_COMPATIBILITY_INFORMATION: u32 = 0;

// RTL_HEAP_PARAMETERS starts with a ULONG Length, followed by eight SIZE_T
// settings, a commit routine and two reserved words. A mismatched Length
// selects default parameters. Never silently accept a caller's commit hook.
unsafe fn default_parameters(params: *const c_void) -> bool {
    if params.is_null() {
        return true;
    }
    if inaccessible(params as usize, 4, false).is_some() {
        return false;
    }
    if params.cast::<u32>().read_unaligned() != 96 {
        return true;
    }
    inaccessible(params as usize, 96, false).is_none()
        && (1..=9).all(|index| params.cast::<usize>().add(index).read_unaligned() == 0)
}

pub unsafe extern "win64" fn RtlCompactHeap(handle: HANDLE, flags: u32) -> u32 {
    // The Wine 12.0-rc2 public ABI returns ULONG. Keep the full size in
    // the Win32 entry point, which returns SIZE_T.
    heap::compact_capacity(handle, flags)
        .unwrap_or(0)
        .min(u32::MAX as usize) as u32
}

pub unsafe extern "win64" fn RtlCreateHeap(
    flags: u32,
    base: *mut c_void,
    reserve: usize,
    commit: usize,
    lock: *mut c_void,
    params: *const c_void,
) -> HANDLE {
    // Storage comes from aligned host allocations, never from guest-owned
    // memory or executable pages. Fixed-size heaps enforce a byte budget
    // instead of precommitting a contiguous Windows virtual memory arena.
    let supported =
        HEAP_GROWABLE | HEAP_CREATE_ALIGN_16 | heap::HEAP_NO_SERIALIZE | heap::HEAP_ZERO_MEMORY;
    if !base.is_null()
        || !lock.is_null()
        || flags & !supported != 0
        || reserve.max(commit) > 0xffff_0000
        || !default_parameters(params)
    {
        return null_mut();
    }
    let limit = if reserve == 0 || flags & HEAP_GROWABLE != 0 {
        usize::MAX
    } else {
        (reserve.max(commit) + 0xffff) & !0xffff
    };
    heap::create_with_options(flags, limit)
}

pub unsafe extern "win64" fn RtlDestroyHeap(handle: HANDLE) -> HANDLE {
    if heap::destroy_heap(handle) {
        null_mut()
    } else {
        handle
    }
}

pub(super) fn valid_enumerator(callback: usize) -> bool {
    use crate::kernel32::memory as mem;
    if crate::is_unregistered_host_text(callback) || inaccessible(callback, 1, false).is_some() {
        return false;
    }
    if mem::is_guest_exec_vm_addr(callback) {
        return true;
    }
    // PE sections may still be mapped after FreeLibrary. Check both the
    // loader reference and the current guest protection of the code page.
    let Some(loader) = crate::try_loader().filter(|l| l.is_guest_pe_code(callback)) else {
        return false;
    };
    let execute = mem::PAGE_EXECUTE
        | mem::PAGE_EXECUTE_READ
        | mem::PAGE_EXECUTE_READWRITE
        | mem::PAGE_EXECUTE_WRITECOPY;
    mem::query(callback).is_some_and(|region| {
        region.ty == mem::MEM_IMAGE
            && region.state == mem::MEM_COMMIT
            && region.protect & execute != 0
            && loader.is_module_live(region.allocation_base)
    })
}

// PRTL_ENUM_HEAPS_ROUTINE in System Informer's phnt/ntrtl.h takes the
// heap in RCX and the opaque parameter in RDX. Both statuses are signed
// 32-bit values even when a callback leaves the upper half of RAX dirty.
pub unsafe extern "win64" fn RtlEnumProcessHeaps(
    callback: usize,
    parameter: *mut c_void,
) -> NTSTATUS {
    if callback == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    heap::enumerate_heaps(|handle| {
        // The previous callback can have unloaded its module or changed
        // page protection. Never hand an arbitrary VA to the native fallback.
        if !crate::has_guest_dispatcher() {
            return STATUS_NOT_SUPPORTED;
        }
        if !valid_enumerator(callback) {
            return STATUS_INVALID_PARAMETER;
        }
        crate::call_guest8(callback, handle as u64, parameter as u64, 0, 0, 0, 0, 0, 0) as NTSTATUS
    })
}

pub unsafe extern "win64" fn RtlLockHeap(handle: HANDLE) -> u8 {
    heap::lock_heap(handle) as u8
}

pub unsafe extern "win64" fn RtlUnlockHeap(handle: HANDLE) -> u8 {
    heap::unlock_heap(handle) as u8
}

pub unsafe extern "win64" fn RtlValidateHeap(handle: HANDLE, flags: u32, ptr: *const c_void) -> u8 {
    if !ptr.is_null() {
        return heap::size_in(handle, flags, ptr).is_some() as u8;
    }
    // The process heap has no global allocation index. For indexed heaps,
    // check every header, owner, extent and the aggregate byte accounting.
    (handle == heap::process_heap() || heap::summary_with_flags(handle, flags).is_ok()) as u8
}

// Unlike PROCESS_HEAP_ENTRY, the NT entry has a pointer-sized byte count.
// The trailing union and padding are untouched for ordinary busy blocks.
#[repr(C)]
struct WalkEntry {
    data: *mut c_void,
    size: usize,
    overhead: u8,
    region: u8,
    flags: u16,
    details: [usize; 3],
}
const _: () = assert!(std::mem::size_of::<WalkEntry>() == 48);
const _: () = assert!(std::mem::offset_of!(WalkEntry, flags) == 18);
const RTL_HEAP_ENTRY_BUSY: u16 = 0x0001;
const RTL_HEAP_ENTRY_BLOCK: u16 = 0x0010;
const RTL_HEAP_ENTRY_COMMITTED: u16 = 0x4000;

pub unsafe extern "win64" fn RtlWalkHeap(handle: HANDLE, entry: *mut c_void) -> NTSTATUS {
    if entry.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if inaccessible(entry as usize, 8, false).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    let entry = entry.cast::<WalkEntry>();
    let previous = addr_of!((*entry).data).read_unaligned();
    let (block, size, overhead) = match heap::walk_checked(handle, previous) {
        Ok(block) => block,
        Err(status) => return status,
    };
    if inaccessible(entry as usize, 20, true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    addr_of_mut!((*entry).data).write_unaligned(block);
    addr_of_mut!((*entry).size).write_unaligned(size);
    addr_of_mut!((*entry).overhead).write_unaligned(overhead);
    addr_of_mut!((*entry).region).write_unaligned(0);
    addr_of_mut!((*entry).flags)
        .write_unaligned(RTL_HEAP_ENTRY_COMMITTED | RTL_HEAP_ENTRY_BLOCK | RTL_HEAP_ENTRY_BUSY);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlQueryHeapInformation(
    handle: HANDLE,
    class: u32,
    info: *mut c_void,
    length: usize,
    returned: *mut usize,
) -> NTSTATUS {
    if class != HEAP_COMPATIBILITY_INFORMATION {
        return STATUS_INVALID_INFO_CLASS;
    }
    let Some((_, mode)) = heap::compatibility(handle) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if !returned.is_null() {
        if inaccessible(returned as usize, 8, true).is_some() {
            return STATUS_ACCESS_VIOLATION;
        }
        returned.write_unaligned(4);
    }
    if length < 4 {
        return STATUS_BUFFER_TOO_SMALL;
    }
    if info.is_null() || inaccessible(info as usize, 4, true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    info.cast::<u32>().write_unaligned(mode);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlSetHeapInformation(
    handle: HANDLE,
    class: u32,
    info: *const c_void,
    length: usize,
) -> NTSTATUS {
    if class != HEAP_COMPATIBILITY_INFORMATION {
        return STATUS_INVALID_INFO_CLASS;
    }
    if length < 4 {
        return STATUS_BUFFER_TOO_SMALL;
    }
    let Some((flags, current)) = heap::compatibility(handle) else {
        return STATUS_INVALID_HANDLE;
    };
    if flags & heap::HEAP_NO_SERIALIZE != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if info.is_null() || inaccessible(info as usize, 4, false).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    // Windows does not allow an existing LFH to be turned off. A private
    // heap already in standard mode can retain it. Decline a change to LFH
    // until the allocator can actually supply that frontend.
    match (current, info.cast::<u32>().read_unaligned()) {
        (0, 0) => STATUS_SUCCESS,
        (0, 2) => STATUS_NOT_SUPPORTED,
        _ => STATUS_UNSUCCESSFUL,
    }
}

pub unsafe extern "win64" fn RtlGetUserInfoHeap(
    handle: HANDLE,
    flags: u32,
    ptr: *mut c_void,
    value: *mut *mut c_void,
    user_flags: *mut u32,
) -> u8 {
    if (value.is_null() && user_flags.is_null())
        || (!value.is_null() && inaccessible(value as usize, 8, true).is_some())
        || (!user_flags.is_null() && inaccessible(user_flags as usize, 4, true).is_some())
    {
        RtlSetLastWin32ErrorAndNtStatusFromNtStatus(STATUS_INVALID_PARAMETER);
        return 0;
    }
    let (user_value, bits, success) = match heap::user_info(handle, flags, ptr, None, None) {
        Ok((user_value, bits)) => (user_value, bits, 1),
        Err(_) => {
            RtlSetLastWin32ErrorAndNtStatusFromNtStatus(STATUS_INVALID_PARAMETER);
            (Some(null_mut()), 0, 0)
        }
    };
    if !user_flags.is_null() {
        user_flags.write_unaligned(bits);
    }
    // With no user info on an otherwise valid block, the output value is
    // left unchanged. An invalid block instead clears both outputs.
    if let Some(user_value) = user_value {
        if !value.is_null() {
            value.write_unaligned(user_value);
        }
    }
    success
}

pub unsafe extern "win64" fn RtlSetUserValueHeap(
    handle: HANDLE,
    flags: u32,
    ptr: *mut c_void,
    value: *mut c_void,
) -> u8 {
    heap::user_info(handle, flags, ptr, Some(value), None).is_ok() as u8
}

pub unsafe extern "win64" fn RtlSetUserFlagsHeap(
    handle: HANDLE,
    flags: u32,
    ptr: *mut c_void,
    clear: u32,
    set: u32,
) -> u8 {
    if (clear | set) & !heap::HEAP_USER_FLAGS != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    heap::user_info(handle, flags, ptr, None, Some((clear, set))).is_ok() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory;
    use crate::ntdll::{
        RtlAllocateHeap, RtlFreeHeap, RtlReAllocateHeap, RtlSizeHeap, STATUS_NO_MEMORY,
        STATUS_NO_MORE_ENTRIES,
    };
    use crate::teb;
    use std::ptr::null;

    struct LastError(u32, u32);

    impl LastError {
        fn save() -> Self {
            Self(teb::last_error(), teb::last_status())
        }
    }

    impl Drop for LastError {
        fn drop(&mut self) {
            teb::set_last_error(self.0);
            teb::set_last_status(self.1);
        }
    }

    unsafe fn private(flags: u32) -> HANDLE {
        let handle = RtlCreateHeap(flags, null_mut(), 0, 0, null_mut(), null());
        assert!(!handle.is_null());
        handle
    }

    #[test]
    fn native_heap_exports_use_win64_signatures() {
        type P = *mut c_void;
        type C = *const c_void;
        macro_rules! check {
            ($name:ident, ($($ty:ty),*) -> $ret:ty) => {{
                let expected: unsafe extern "win64" fn($($ty),*) -> $ret = $name;
                assert_eq!(crate::lookup("ntdll.dll", stringify!($name)), Some(expected as *const ()));
            }};
        }
        check!(RtlCreateHeap, (u32, P, usize, usize, P, C) -> HANDLE);
        check!(RtlDestroyHeap, (HANDLE) -> HANDLE);
        check!(RtlEnumProcessHeaps, (usize, P) -> NTSTATUS);
        check!(RtlLockHeap, (HANDLE) -> u8);
        check!(RtlUnlockHeap, (HANDLE) -> u8);
        check!(RtlValidateHeap, (HANDLE, u32, C) -> u8);
        check!(RtlWalkHeap, (HANDLE, P) -> NTSTATUS);
        check!(RtlQueryHeapInformation, (HANDLE, u32, P, usize, *mut usize) -> NTSTATUS);
        check!(RtlSetHeapInformation, (HANDLE, u32, C, usize) -> NTSTATUS);
        check!(RtlGetUserInfoHeap, (HANDLE, u32, P, *mut P, *mut u32) -> u8);
        check!(RtlSetUserFlagsHeap, (HANDLE, u32, P, u32, u32) -> u8);
        check!(RtlSetUserValueHeap, (HANDLE, u32, P, P) -> u8);
    }

    #[test]
    fn enumeration_checks_guest_code_and_propagates_signed_status() {
        use memory::{
            VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ,
        };
        #[derive(Clone, Copy)]
        struct Probe {
            target: u64,
            wanted: u64,
            calls: usize,
            hits: usize,
            status: u32,
            unmap: bool,
        }
        unsafe fn dispatch(
            target: u64,
            handle: u64,
            context: u64,
            r8: u64,
            r9: u64,
            a5: u64,
            a6: u64,
            a7: u64,
            a8: u64,
        ) -> u64 {
            let state = context as *mut Probe;
            let mut p = state.read_unaligned();
            if target != p.target
                || [r8, r9, a5, a6, a7, a8] != [0; 6]
                || (p.calls == 0 && handle != heap::process_heap() as u64)
            {
                return STATUS_UNSUCCESSFUL as u64;
            }
            p.calls += 1;
            p.hits += usize::from(handle == p.wanted);
            if p.unmap && VirtualFree(target as HANDLE, 0, MEM_RELEASE) == 0 {
                return STATUS_UNSUCCESSFUL as u64;
            }
            state.write_unaligned(p);
            0xdead_beef_0000_0000 | u64::from(p.status)
        }

        let _saved = LastError::save();
        let _no_dispatch = crate::tests::install_test_guest_dispatcher(None);
        unsafe {
            let page = VirtualAlloc(
                null_mut(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READ,
            );
            assert!(!page.is_null());
            let wanted = private(0);
            let mut bytes = [0u8; std::mem::size_of::<Probe>() + 1];
            let state = bytes.as_mut_ptr().add(1).cast::<Probe>();
            let mut p = Probe {
                target: page as u64,
                wanted: wanted as u64,
                calls: 0,
                hits: 0,
                status: 0x4000_0001, // Informational NTSTATUS continues enumeration.
                unmap: false,
            };
            state.write_unaligned(p);
            let invoke = |callback| RtlEnumProcessHeaps(callback, state.cast());
            assert_eq!(invoke(0), STATUS_INVALID_PARAMETER);
            assert_eq!(invoke(page as usize), STATUS_NOT_SUPPORTED);
            let _dispatcher = crate::tests::install_test_guest_dispatcher(Some(dispatch));
            assert_eq!(invoke(state as usize), STATUS_INVALID_PARAMETER);
            assert_eq!(
                invoke(dispatch as *const () as usize),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(invoke(page as usize), p.status as NTSTATUS);
            let after = state.read_unaligned();
            assert_eq!((after.calls, after.hits), (heap::all_heaps().len(), 1));

            p.status = STATUS_NO_MORE_ENTRIES as u32;
            state.write_unaligned(p);
            assert_eq!(invoke(page as usize), STATUS_NO_MORE_ENTRIES);
            assert_eq!(state.read_unaligned().calls, 1);

            // No instructions are stored on the synthetic guest page. The
            // test dispatcher releases it before the second invocation.
            p.status = 0;
            p.unmap = true;
            state.write_unaligned(p);
            assert_eq!(invoke(page as usize), STATUS_INVALID_PARAMETER);
            assert_eq!(state.read_unaligned().calls, 1);
            assert!(RtlDestroyHeap(wanted).is_null());
        }
    }

    #[test]
    fn private_heap_creation_ownership_and_destruction_are_shared() {
        let _saved = LastError::save();
        unsafe {
            let n = null_mut();
            let mut params = [0u8; 97];
            let params = params.as_mut_ptr().add(1);
            params.cast::<u32>().write_unaligned(96);
            params.add(72).cast::<usize>().write_unaligned(1);
            assert!(RtlCreateHeap(0, n, 0, 0, n, params.cast()).is_null());
            assert!(RtlCreateHeap(0, params.cast(), 0, 0, n, null()).is_null());
            assert!(RtlCreateHeap(0, n, 0, 0, params.cast(), null()).is_null());
            assert!(RtlCreateHeap(0x40000, n, 0, 0, n, null()).is_null());
            assert!(RtlCreateHeap(0, n, usize::MAX, 0, n, null()).is_null());
            params.cast::<u32>().write_unaligned(1);
            let h = RtlCreateHeap(0, n, 0, 0, n, params.cast());
            assert!(!h.is_null());
            assert!(heap::all_heaps().contains(&h));
            let process = memory::GetProcessHeap();
            let other = memory::HeapCreate(0, 0, 0);
            let forged = ((h as usize) | (1usize << 32)) as HANDLE;
            let block = memory::HeapAlloc(h, heap::HEAP_ZERO_MEMORY, 31);
            assert!(!block.is_null());
            assert_eq!(RtlSizeHeap(h, 0, block), 31);
            assert_eq!(RtlValidateHeap(h, 0, null()), 1);
            assert_eq!(RtlValidateHeap(h, 0, block), 1);
            assert_eq!(RtlValidateHeap(h, 0, block.cast::<u8>().add(1).cast()), 0);
            for invalid in [n, other, process, forged] {
                assert_eq!(RtlValidateHeap(invalid, 0, block), 0);
                assert_eq!(RtlSizeHeap(invalid, 0, block), usize::MAX);
                assert_eq!(RtlFreeHeap(invalid, 0, block), 0);
                assert!(RtlReAllocateHeap(invalid, 0, block, 39).is_null());
                assert_eq!(RtlSizeHeap(h, 0, block), 31);
            }
            assert_eq!(RtlDestroyHeap(process), process);
            assert_eq!(RtlDestroyHeap(forged), forged);
            assert!(RtlDestroyHeap(n).is_null());
            assert!(RtlDestroyHeap(other).is_null());
            assert_ne!(memory::HeapDestroy(h), 0);
            assert_eq!(RtlDestroyHeap(h), h);
            assert_eq!(RtlValidateHeap(h, 0, null()), 0);
            assert!(RtlAllocateHeap(h, 0, 4).is_null());
            assert!(!heap::all_heaps().contains(&h));
        }
    }

    #[test]
    fn native_walk_uses_pointer_sized_length_and_validates_the_cursor() {
        let _saved = LastError::save();
        unsafe {
            let h = private(0);
            let mut data = [0xcdu8; 50];
            let entry = data.as_mut_ptr().add(1);
            entry.cast::<usize>().write_unaligned(0);
            assert_eq!(RtlWalkHeap(h, null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(RtlWalkHeap(null_mut(), entry.cast()), STATUS_INVALID_HANDLE);
            assert_eq!(
                RtlWalkHeap(heap::process_heap(), entry.cast()),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(RtlWalkHeap(h, entry.cast()), STATUS_NO_MORE_ENTRIES);
            let a = RtlAllocateHeap(h, 0, 37);
            let b = memory::HeapAlloc(h, heap::HEAP_ADD_USER_INFO, 0);
            assert!(!a.is_null() && !b.is_null());
            let mut expected = [(a, 37usize, 16u8), (b, 0, 32)];
            expected.sort_by_key(|e| e.0 as usize);
            for (block, size, overhead) in expected {
                assert_eq!(RtlWalkHeap(h, entry.cast()), STATUS_SUCCESS);
                assert_eq!(entry.cast::<*mut c_void>().read_unaligned(), block);
                assert_eq!(entry.add(8).cast::<usize>().read_unaligned(), size);
                assert_eq!(entry.add(16).read_unaligned(), overhead);
                assert_eq!(entry.add(17).read_unaligned(), 0);
                assert_eq!(entry.add(18).cast::<u16>().read_unaligned(), 0x4011);
                assert_eq!(data[0], 0xcd);
                assert!(data[21..].iter().all(|&byte| byte == 0xcd));
            }
            let snapshot = data;
            assert_eq!(RtlWalkHeap(h, entry.cast()), STATUS_NO_MORE_ENTRIES);
            assert_eq!(data, snapshot);
            entry.cast::<usize>().write_unaligned(a as usize + 1);
            assert_eq!(RtlWalkHeap(h, entry.cast()), STATUS_INVALID_PARAMETER);
            entry.cast::<usize>().write_unaligned(a as usize);
            assert_eq!(RtlFreeHeap(h, 0, a), 1);
            assert_eq!(RtlWalkHeap(h, entry.cast()), STATUS_INVALID_PARAMETER);
            assert!(RtlDestroyHeap(h).is_null());
        }
    }

    #[test]
    fn compatibility_state_is_per_heap_and_buffers_may_be_unaligned() {
        let _saved = LastError::save();
        unsafe {
            let h = memory::HeapCreate(0, 0, 0);
            let other = private(heap::HEAP_NO_SERIALIZE);
            let mut raw = [0xcdu8; 14];
            let info = raw.as_mut_ptr().add(1).cast::<u32>();
            let returned = raw.as_mut_ptr().add(5).cast::<usize>();
            assert_eq!(
                RtlQueryHeapInformation(h, 1, info.cast(), 4, returned),
                STATUS_INVALID_INFO_CLASS
            );
            assert_eq!(
                RtlQueryHeapInformation(null_mut(), 0, info.cast(), 4, returned),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(raw, [0xcd; 14]);
            assert_eq!(
                RtlQueryHeapInformation(h, 0, null_mut(), 0, returned),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(returned.read_unaligned(), 4);
            assert_eq!(
                RtlQueryHeapInformation(h, 0, null_mut(), 4, returned),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                RtlQueryHeapInformation(h, 0, info.cast(), 4, returned),
                STATUS_SUCCESS
            );
            assert_eq!(info.read_unaligned(), 0);
            assert_eq!(
                RtlSetHeapInformation(h, 0, info.cast(), 3),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(
                RtlSetHeapInformation(null_mut(), 0, info.cast(), 4),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                RtlSetHeapInformation(h, 0, null(), 4),
                STATUS_ACCESS_VIOLATION
            );
            info.write_unaligned(1);
            assert_eq!(
                RtlSetHeapInformation(h, 0, info.cast(), 4),
                STATUS_UNSUCCESSFUL
            );
            info.write_unaligned(2);
            assert_eq!(
                RtlSetHeapInformation(other, 0, info.cast(), 4),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlSetHeapInformation(h, 0, info.cast(), 4),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(memory::HeapSetInformation(h, 0, info.cast(), 4), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            info.write_unaligned(0);
            assert_eq!(memory::HeapSetInformation(h, 0, info.cast(), 4), 1);
            assert_eq!(
                RtlSetHeapInformation(heap::process_heap(), 0, info.cast(), 4),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(
                RtlQueryHeapInformation(h, 0, info.cast(), 4, returned),
                STATUS_SUCCESS
            );
            assert_eq!(info.read_unaligned(), 0);
            assert_eq!(
                memory::HeapQueryInformation(other, 0, info.cast(), 4, returned),
                1
            );
            assert_eq!(info.read_unaligned(), 0);
            assert_eq!((raw[0], raw[13]), (0xcd, 0xcd));
            assert!(RtlDestroyHeap(h).is_null());
            assert!(RtlDestroyHeap(other).is_null());
        }
    }

    #[test]
    fn user_value_and_mask_roundtrip_across_both_heap_interfaces() {
        let _saved = LastError::save();
        unsafe {
            let private = private(0);
            for h in [heap::process_heap(), private] {
                let mut raw = [0xcdu8; 14];
                let value = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
                let flags = raw.as_mut_ptr().add(9).cast::<u32>();
                let marker = 0x1234_5678_cafe_babeusize as *mut c_void;
                let plain = RtlAllocateHeap(h, heap::HEAP_ZERO_MEMORY, 27);
                assert!(!plain.is_null());
                value.write_unaligned(marker);
                assert_eq!(RtlGetUserInfoHeap(h, 0, plain, value, flags), 1);
                assert_eq!(value.read_unaligned(), marker);
                assert_eq!(flags.read_unaligned(), 0);
                assert_eq!(RtlSetUserValueHeap(h, 0, plain, marker), 0);
                assert_eq!(RtlSetUserFlagsHeap(h, 0, plain, 0, 0x400), 0);
                assert_eq!(memory::HeapFree(h, 0, plain), 1);

                let p = memory::HeapAlloc(h, heap::HEAP_ADD_USER_INFO | 0xc00, 27);
                assert!(!p.is_null());
                let tail = p.cast::<u8>().add(27);
                assert_eq!(tail.cast::<[u8; 16]>().read_unaligned(), [0; 16]);
                assert_eq!(RtlSizeHeap(h, 0, p), 27);
                assert_eq!(RtlGetUserInfoHeap(h, 0, p, value, flags), 1);
                assert!(value.read_unaligned().is_null());
                assert_eq!(flags.read_unaligned(), 0xc00);
                assert_eq!(RtlSetUserValueHeap(h, 0, p, marker), 1);
                assert_eq!(tail.add(8).cast::<*mut c_void>().read_unaligned(), marker);
                assert_eq!(RtlSetUserFlagsHeap(h, 0, p, 0x400, 0x200), 1);
                assert_eq!(RtlSetUserFlagsHeap(h, 0, p, 0x100, 0), 0);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(RtlSetUserFlagsHeap(h, 0, p, 0, 0x1000), 0);
                assert_eq!(RtlGetUserInfoHeap(h, 0, p, value, flags), 1);
                assert_eq!(value.read_unaligned(), marker);
                assert_eq!(flags.read_unaligned(), 0xa00);
                tail.add(8).cast::<*mut c_void>().write_unaligned(p);
                assert_eq!(RtlGetUserInfoHeap(h, 0, p, value, null_mut()), 1);
                assert_eq!(value.read_unaligned(), p);
                let interior = p.cast::<u8>().add(1).cast();
                assert_eq!(RtlGetUserInfoHeap(h, 0, interior, value, flags), 0);
                assert!(value.read_unaligned().is_null());
                assert_eq!(flags.read_unaligned(), 0);
                assert_eq!((raw[0], raw[13]), (0xcd, 0xcd));
                assert_eq!(RtlFreeHeap(h, 0, p), 1);
            }
            assert!(RtlDestroyHeap(private).is_null());
        }
    }

    #[test]
    fn failed_resize_preserves_metadata_then_success_updates_accounting() {
        let _saved = LastError::save();
        unsafe {
            let h = RtlCreateHeap(0, null_mut(), 0x10000, 0, null_mut(), null());
            assert!(!h.is_null());
            let p = RtlAllocateHeap(h, heap::HEAP_ADD_USER_INFO | 0x600, 29);
            assert!(!p.is_null());
            p.cast::<u8>().write_bytes(0x39, 29);
            assert_eq!(RtlSetUserValueHeap(h, 0, p, p), 1);
            assert!(RtlReAllocateHeap(h, 0, p, 0x10000).is_null());
            assert_eq!(teb::last_status() as i32, STATUS_NO_MEMORY);
            assert!(RtlReAllocateHeap(h, 0, p, usize::MAX).is_null());
            let mut value = null_mut();
            let mut flags = 0;
            assert_eq!(RtlGetUserInfoHeap(h, 0, p, &mut value, &mut flags), 1);
            assert_eq!((value, flags), (p, 0x600));
            let q = memory::HeapReAlloc(h, heap::HEAP_ZERO_MEMORY, p, 75);
            assert!(!q.is_null());
            assert_eq!(RtlSizeHeap(h, 0, q), 75);
            assert_eq!(q.cast::<[u8; 29]>().read_unaligned(), [0x39; 29]);
            assert_eq!(
                q.cast::<u8>().add(29).cast::<[u8; 46]>().read_unaligned(),
                [0; 46]
            );
            assert_eq!(RtlSetUserValueHeap(h, 0, q, p), 0);
            assert_eq!(heap::summary(h).unwrap().0, 75);
            let flags = heap::HEAP_REALLOC_IN_PLACE_ONLY | heap::HEAP_ADD_USER_INFO;
            assert_eq!(RtlReAllocateHeap(h, flags, q, 31), q);
            assert_eq!(heap::summary(h).unwrap().0, 31);
            assert_eq!(RtlSetUserValueHeap(h, 0, q, null_mut()), 1);
            assert!(heap::free(q));
            assert_eq!(heap::summary(h), Ok((0, 0)));
            assert!(RtlDestroyHeap(h).is_null());
        }
    }

    #[test]
    fn recursive_heap_locks_block_other_threads_and_allow_explicit_nonserialized_access() {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        use std::time::Duration;

        let _saved = LastError::save();
        unsafe {
            let custom = private(0);
            assert_eq!(RtlLockHeap(null_mut()), 0);
            assert_eq!(RtlUnlockHeap(null_mut()), 0);
            for handle in [custom, heap::process_heap()] {
                assert_eq!(RtlLockHeap(handle), 1);
                assert_eq!(memory::HeapLock(handle), 1);
                let p = RtlAllocateHeap(handle, 0, 17);
                assert!(!p.is_null());
                assert_eq!(RtlFreeHeap(handle, 0, p), 1);
                let (ready_tx, ready_rx) = channel();
                let (done_tx, done_rx) = channel();
                let id = handle as usize;
                let worker = std::thread::spawn(move || {
                    let h = id as HANDLE;
                    let wrong_unlock = RtlUnlockHeap(h);
                    let bypass = memory::HeapAlloc(h, heap::HEAP_NO_SERIALIZE, 10);
                    let freed = memory::HeapFree(h, heap::HEAP_NO_SERIALIZE, bypass);
                    ready_tx
                        .send((wrong_unlock, !bypass.is_null(), freed))
                        .unwrap();
                    let p = memory::HeapAlloc(h, 0, 10);
                    done_tx
                        .send(!p.is_null() && RtlFreeHeap(h, 0, p) != 0)
                        .unwrap();
                });
                let ready = ready_rx.recv_timeout(Duration::from_secs(5));
                let first = memory::HeapUnlock(handle);
                let blocked = done_rx.recv_timeout(Duration::from_millis(30));
                let last = RtlUnlockHeap(handle);
                assert_eq!(ready.unwrap(), (0, true, 1));
                assert_eq!((first, last), (1, 1));
                assert_eq!(blocked, Err(RecvTimeoutError::Timeout));
                assert!(done_rx.recv_timeout(Duration::from_secs(5)).unwrap());
                worker.join().unwrap();
                assert_eq!(RtlUnlockHeap(handle), 0);
            }
            assert!(RtlDestroyHeap(custom).is_null());

            let h = private(heap::HEAP_NO_SERIALIZE);
            assert_eq!(RtlLockHeap(h), 1);
            let id = h as usize;
            let (tx, rx) = channel();
            let worker = std::thread::spawn(move || {
                let h = id as HANDLE;
                let locked = RtlLockHeap(h);
                let ptr = RtlAllocateHeap(h, 0, 3);
                let freed = RtlFreeHeap(h, 0, ptr);
                tx.send((locked, !ptr.is_null(), freed, RtlUnlockHeap(h)))
                    .unwrap();
            });
            let result = rx.recv_timeout(Duration::from_secs(5));
            assert_eq!(RtlUnlockHeap(h), 1);
            assert_eq!(result.unwrap(), (1, true, 1, 1));
            worker.join().unwrap();
            assert!(RtlDestroyHeap(h).is_null());
        }
    }
}
