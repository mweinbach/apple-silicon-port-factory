use super::super::*;
use crate::handles::CURRENT_PROCESS as SELF;
use crate::kernel32::{file, memory, module};
use crate::ntdll;
use std::ptr::{null, null_mut};

#[test]
fn native_and_win32_duplicates_preserve_identity_and_reduced_section_access() {
    const QUERY: u32 = 1;
    const READ: u32 = 4;
    const WRITE: u32 = 2;
    unsafe {
        let full = file::CreateFileMappingW(
            file::INVALID_HANDLE_VALUE,
            null_mut(),
            memory::PAGE_READWRITE,
            0,
            4090,
            null(),
        );
        assert!(!full.is_null());
        let mut packed = [0x91u8; 10];
        let out = packed.as_mut_ptr().add(1).cast::<HANDLE>();
        assert_eq!(
            ntdll::NtDuplicateObject(SELF, full, SELF, out, READ | QUERY, 2, 0),
            ntdll::STATUS_SUCCESS,
        );
        let read_query = out.read_unaligned();
        assert_eq!(
            handles::get_flags(read_query),
            Some(handles::HANDLE_FLAG_INHERIT)
        );
        assert_eq!(
            file::mapping_info(read_query),
            Some((4096, READ | QUERY, 0x0800_0000)),
        );
        assert_eq!(file::mapping_size(read_query), Some(4090));
        assert_eq!(
            module::compare_objects(read_query, full),
            ntdll::STATUS_SUCCESS
        );
        assert_eq!(
            DuplicateHandle(SELF, read_query, SELF, out, QUERY, FALSE, 0),
            TRUE
        );
        let query = out.read_unaligned();
        assert_eq!(file::mapping_info(query).unwrap().1, QUERY);
        assert_eq!(
            module::compare_objects(read_query, query),
            ntdll::STATUS_SUCCESS
        );
        assert_eq!(
            ntdll::NtDuplicateObject(SELF, query, SELF, out, READ, 0, 0),
            ntdll::STATUS_ACCESS_DENIED,
        );
        assert!(out.read_unaligned().is_null());
        assert_eq!(
            DuplicateHandle(SELF, query, SELF, out, WRITE, FALSE, 0),
            FALSE
        );
        assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
        assert_eq!(
            DuplicateHandle(SELF, query, SELF, out, WRITE, FALSE, 2),
            TRUE
        );
        let same = out.read_unaligned();
        assert_eq!(file::mapping_info(same).unwrap().1, QUERY);
        assert_eq!(
            DuplicateHandle(SELF, same, SELF, out, WRITE, FALSE, 1),
            FALSE
        );
        assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
        assert!(handles::get(same).is_none());
        assert_eq!((packed[0], packed[9]), (0x91, 0x91));
        for h in [full, read_query, query] {
            assert_eq!(CloseHandle(h), TRUE);
        }
    }
}

#[test]
fn duplicate_targets_use_aliases_and_reject_protected_boundaries() {
    use memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    unsafe {
        let base =
            VirtualAlloc(null_mut(), 16384, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast::<u8>();
        assert!(!base.is_null());
        std::ptr::write_bytes(base, 0xe6, 16384);
        let guard = base.add(4096);
        let mut old = 0;
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_NOACCESS, &mut old),
            TRUE
        );
        let event = CreateEventW(null_mut(), TRUE, FALSE, null());
        let nt = base.add(1).cast::<HANDLE>();
        let win = base.add(11).cast::<HANDLE>();
        let denied = guard.sub(5).cast::<HANDLE>();
        let flags = base.add(31).cast::<u32>();
        assert_eq!(SetHandleInformation(event, 1, 1), TRUE);
        assert_eq!(GetHandleInformation(event, flags), TRUE);
        assert_eq!(GetHandleInformation(event, guard.sub(3).cast()), FALSE);
        assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
        assert_eq!(DuplicateHandle(SELF, event, SELF, win, 0, TRUE, 2), TRUE);
        assert_eq!(ntdll::NtDuplicateObject(SELF, event, SELF, nt, 0, 0, 2), 0);
        assert_eq!(
            DuplicateHandle(SELF, event, SELF, denied, 0, FALSE, 2),
            FALSE
        );
        assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
        assert_eq!(
            ntdll::NtDuplicateObject(SELF, event, SELF, denied, 0, 0, 2),
            ntdll::STATUS_ACCESS_VIOLATION,
        );
        assert_eq!(
            ntdll::NtDuplicateObject(SELF, null_mut(), SELF, base.add(21).cast(), 0, 0, 0),
            ntdll::STATUS_INVALID_HANDLE
        );
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_READWRITE, &mut old),
            TRUE
        );
        let nt = nt.read_unaligned();
        let win = win.read_unaligned();
        assert_eq!(flags.read_unaligned(), handles::HANDLE_FLAG_INHERIT);
        assert_eq!(handles::get_flags(nt), Some(0));
        assert_eq!(handles::get_flags(win), Some(handles::HANDLE_FLAG_INHERIT));
        assert_eq!(module::compare_objects(nt, win), ntdll::STATUS_SUCCESS);
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(SetEvent(nt), TRUE);
        assert_eq!(WaitForSingleObject(win, 0), WAIT_OBJECT_0);
        assert_eq!(CloseHandle(nt), TRUE);
        assert_eq!(CloseHandle(win), TRUE);
        assert!(base.add(21).cast::<HANDLE>().read_unaligned().is_null());
        for offset in [0, 9, 10, 19, 20, 29, 30, 35, 4091, 4095, 4096, 4098] {
            assert_eq!(base.add(offset).read(), 0xe6);
        }
        assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);
    }
}

#[test]
fn duplicate_wait_all_does_not_consume_signals_and_can_include_pseudo_handles() {
    use memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    unsafe {
        let base =
            VirtualAlloc(null_mut(), 16384, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast::<u8>();
        assert!(!base.is_null());
        let event = CreateEventW(null_mut(), FALSE, TRUE, null());
        let mut alias = null_mut();
        assert_eq!(
            DuplicateHandle(SELF, event, SELF, &mut alias, 0, FALSE, 2),
            TRUE
        );
        let pair = base.add(1).cast::<HANDLE>();
        let mixed = base.add(33).cast::<HANDLE>();
        pair.cast::<[HANDLE; 2]>().write_unaligned([event, alias]);
        mixed
            .cast::<[HANDLE; 3]>()
            .write_unaligned([SELF, handles::CURRENT_THREAD, alias]);
        let guard = base.add(4096);
        let mut old = 0;
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_NOACCESS, &mut old),
            TRUE
        );
        assert_eq!(WaitForMultipleObjects(2, pair, TRUE, 0), WAIT_FAILED);
        assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(
            WaitForMultipleObjectsEx(2, guard.sub(15).cast(), FALSE, 0, FALSE),
            WAIT_FAILED
        );
        assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
        assert_eq!(
            WaitForMultipleObjects(3, mixed, FALSE, 0),
            WAIT_OBJECT_0 + 2
        );
        assert_eq!(WaitForMultipleObjects(2, pair, FALSE, 0), WAIT_TIMEOUT);
        assert_eq!(SetEvent(alias), TRUE);
        assert_eq!(WaitForMultipleObjects(2, pair, FALSE, 0), WAIT_OBJECT_0);
        assert_eq!(WaitForSingleObject(alias, 0), WAIT_TIMEOUT);
        assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(CloseHandle(alias), TRUE);
    }
}
