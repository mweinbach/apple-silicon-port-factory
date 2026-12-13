//! Win64 Toolhelp records. Wine 12.0-rc2 include/tlhelp32.h describes the
//! layouts, but its Heap32* exports are stubs. Implement the documented
//! HEAPLIST32 and HEAPENTRY32 walks directly from our private heap registry.

use super::{set_err, SnapshotObj};
use crate::handles;
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::ntdll::{STATUS_INVALID_HANDLE, STATUS_NOT_SUPPORTED, STATUS_NO_MORE_ENTRIES};
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};

const HEAPLIST_BYTES: usize = 32;
const HEAPENTRY_BYTES: usize = 56;
const HF32_DEFAULT: u32 = 1;
const LF32_FIXED: u32 = 1;

fn fail(error: u32) -> BOOL {
    set_err(error);
    FALSE
}

pub(super) unsafe fn write(out: *mut u8, record: &[u8]) -> BOOL {
    if write_guest_io_bytes(out, record).is_err() {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

/// Validate the length prefix before probing the remaining output bytes or
/// advancing a shared cursor. The two heap records start with SIZE_T, the
/// older thread/process/module records with DWORD.
pub(super) unsafe fn output(out: *mut u8, bytes: usize, heap: bool) -> bool {
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return false;
    }
    let len = if heap { 8 } else { 4 };
    let mut prefix = [0u8; 8];
    if !guest_io_accessible(out as usize, len, false)
        || read_guest_io_bytes(out, &mut prefix[..len]).is_err()
    {
        set_err(err::ERROR_NOACCESS);
        return false;
    }
    let size = usize::from_le_bytes(prefix);
    if size < bytes {
        set_err(err::ERROR_BAD_LENGTH);
        return false;
    }
    if !guest_io_accessible(out as usize, bytes, true) {
        set_err(err::ERROR_NOACCESS);
        return false;
    }
    true
}

pub(super) unsafe fn heap_list(h: HANDLE, out: *mut u8, first: bool) -> BOOL {
    let Some(snapshot) = handles::get_as::<SnapshotObj>(h) else {
        return fail(err::ERROR_INVALID_HANDLE);
    };
    if !output(out, HEAPLIST_BYTES, true) {
        return FALSE;
    }
    let id = {
        let mut pos = crate::thread::defer_lock(&snapshot.heap_pos);
        if first {
            *pos = 0;
        }
        let Some(&id) = snapshot.heaps.get(*pos) else {
            return fail(err::ERROR_NO_MORE_FILES);
        };
        *pos += 1;
        id
    };
    let flags = if id == crate::heap::process_heap() as usize {
        HF32_DEFAULT
    } else {
        0
    };
    // Leave both padding slots untouched.
    let mut prefix = [0u8; 12];
    prefix[..8].copy_from_slice(&HEAPLIST_BYTES.to_le_bytes());
    prefix[8..].copy_from_slice(&std::process::id().to_le_bytes());
    let mut suffix = [0u8; 12];
    suffix[..8].copy_from_slice(&id.to_le_bytes());
    suffix[8..].copy_from_slice(&flags.to_le_bytes());
    if write(out, &prefix) == FALSE {
        return FALSE;
    }
    write(out.wrapping_add(16), &suffix)
}

/// Heap32Next uses the caller's previous HEAPENTRY32 as the cursor. Validate
/// the address against the heap's live block set under its lock. Never read a
/// block header from an unchecked guest-provided pointer.
pub(super) unsafe fn heap_entry(out: *mut u8, first: Option<(u32, usize)>) -> BOOL {
    if !output(out, HEAPENTRY_BYTES, true) {
        return FALSE;
    }
    if crate::shadow::heap_on() {
        log::warn!("Heap32First/Next cannot enumerate shadow heap allocations");
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    let (pid, id, previous) = if let Some((pid, id)) = first {
        (pid, id, 0)
    } else {
        let mut raw = [0u8; HEAPENTRY_BYTES];
        if !guest_io_accessible(out as usize, HEAPENTRY_BYTES, false)
            || read_guest_io_bytes(out, &mut raw).is_err()
        {
            return fail(err::ERROR_NOACCESS);
        }
        let out = raw.as_ptr();
        let previous = out.add(16).cast::<usize>().read_unaligned();
        if previous == 0 {
            return fail(err::ERROR_INVALID_DATA);
        }
        (
            out.add(44).cast::<u32>().read_unaligned(),
            out.add(48).cast::<usize>().read_unaligned(),
            previous,
        )
    };
    if pid != std::process::id() {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    let (address, size, _) = match crate::heap::walk_checked(id as HANDLE, previous as *const _) {
        Ok(block) => block,
        Err(STATUS_NO_MORE_ENTRIES) => return fail(err::ERROR_NO_MORE_FILES),
        Err(STATUS_INVALID_HANDLE) if first.is_some() => return fail(err::ERROR_NO_MORE_FILES),
        Err(STATUS_NOT_SUPPORTED) => {
            log::warn!("Heap32First/Next requires a heap with a live allocation index");
            return fail(err::ERROR_NOT_SUPPORTED);
        }
        Err(_) => return fail(err::ERROR_INVALID_DATA),
    };
    // Private HeapAlloc blocks are fixed, with the user address as their
    // block handle. No moveable handles or free extents are synthesized.
    let mut record = [0u8; HEAPENTRY_BYTES];
    let destination = out;
    let out = record.as_mut_ptr();
    out.cast::<usize>().write_unaligned(HEAPENTRY_BYTES);
    out.add(8).cast::<HANDLE>().write_unaligned(address);
    out.add(16)
        .cast::<usize>()
        .write_unaligned(address as usize);
    out.add(24).cast::<usize>().write_unaligned(size);
    out.add(32).cast::<u32>().write_unaligned(LF32_FIXED);
    out.add(36).cast::<u32>().write_unaligned(0);
    out.add(40).cast::<u32>().write_unaligned(0);
    out.add(44).cast::<u32>().write_unaligned(pid);
    out.add(48).cast::<usize>().write_unaligned(id);
    write(destination, &record)
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::kernel32::memory::{GetProcessHeap, HeapAlloc, HeapCreate, HeapDestroy, HeapFree};

    #[test]
    fn process_snapshot_uses_captured_priority_and_writes_only_permitted_bytes() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };
        for (class, relative, expected) in [
            (0x40, 0, 4),
            (0x80, 1, 14),
            (0x100, -15, 16),
            (0x100, 0, 24),
            (0x100, 15, 31),
            (0x20, -15, 1),
        ] {
            assert_eq!(thread_priority_for_class(class, relative), expected);
        }
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            assert_ne!(snapshot, INVALID_HANDLE_VALUE);
            let page = VirtualAlloc(
                std::ptr::null_mut(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!page.is_null());
            std::ptr::write_bytes(page, 0xab, 4096);
            let record = page.add(1);
            record.cast::<u32>().write_unaligned(568);
            let bad = page.add(4091);
            bad.cast::<u32>().write_unaligned(568);
            let mut old = 0;
            let guard = page.add(4096).cast();
            assert_eq!(VirtualProtect(guard, 4096, PAGE_NOACCESS, &mut old), TRUE);
            assert_eq!(Process32FirstW(snapshot, bad), FALSE);
            assert_eq!(GetLastError(), err::ERROR_NOACCESS);
            assert_eq!(Process32NextW(snapshot, record), TRUE);
            assert_eq!(VirtualProtect(guard, 4096, PAGE_READWRITE, &mut old), TRUE);
            assert_eq!(old, PAGE_NOACCESS);
            assert_eq!(
                record.add(36).cast::<i32>().read_unaligned(),
                current_process_base_priority()
            );
            for offset in [0, 569, 4095] {
                assert_eq!(page.add(offset).read(), 0xab);
            }
            assert_eq!(VirtualFree(page.cast(), 0, MEM_RELEASE), TRUE);
            assert!(handles::close(snapshot));
        }
    }

    #[test]
    fn heap_snapshot_is_stable_and_duplicate_handles_share_only_their_category_cursors() {
        unsafe {
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());
            let flags = TH32CS_SNAPHEAPLIST | TH32CS_SNAPPROCESS | TH32CS_INHERIT;
            let snapshot = CreateToolhelp32Snapshot(flags, 0);
            assert_ne!(snapshot, INVALID_HANDLE_VALUE);
            assert_eq!(
                handles::get_flags(snapshot),
                Some(handles::HANDLE_FLAG_INHERIT)
            );
            let copy = handles::duplicate(snapshot).unwrap();
            let later = HeapCreate(0, 0, 0);
            assert!(!later.is_null());

            let mut record = [0xa5; 34];
            let list = record.as_mut_ptr().add(1);
            list.cast::<usize>().write_unaligned(32);
            assert_eq!(Heap32ListFirst(snapshot, list), TRUE);
            assert_eq!(
                list.add(8).cast::<u32>().read_unaligned(),
                std::process::id()
            );
            assert_eq!(
                list.add(16).cast::<HANDLE>().read_unaligned(),
                GetProcessHeap()
            );
            assert_eq!(list.add(24).cast::<u32>().read_unaligned(), 1);

            let mut proc = [0xff; 570];
            let process = proc.as_mut_ptr().add(1);
            process.cast::<u32>().write_unaligned(4);
            assert_eq!(Process32FirstW(copy, process), FALSE);
            assert_eq!(GetLastError(), err::ERROR_BAD_LENGTH);
            assert_eq!(&proc[5..], &[0xff; 565]);
            process.cast::<u32>().write_unaligned(568);
            assert_eq!(Process32NextW(copy, process), TRUE);
            assert_eq!(
                process.add(8).cast::<u32>().read_unaligned(),
                std::process::id()
            );
            assert_eq!((proc[0], proc[569]), (0xff, 0xff));
            assert_eq!(Process32NextW(snapshot, process), FALSE);
            assert_eq!(GetLastError(), err::ERROR_NO_MORE_FILES);

            list.cast::<usize>().write_unaligned(31);
            let before = record;
            assert_eq!(Heap32ListNext(copy, list), FALSE);
            assert_eq!(GetLastError(), err::ERROR_BAD_LENGTH);
            assert_eq!(before, record);
            list.cast::<usize>().write_unaligned(32);
            let mut found = 0;
            while Heap32ListNext(copy, list) != FALSE {
                let id = list.add(16).cast::<HANDLE>().read_unaligned();
                assert_ne!(id, GetProcessHeap());
                assert_ne!(id, later);
                assert_eq!(list.add(24).cast::<u32>().read_unaligned(), 0);
                found += usize::from(id == heap);
            }
            assert_eq!(found, 1);
            assert_eq!(GetLastError(), err::ERROR_NO_MORE_FILES);
            assert_eq!(Heap32ListNext(snapshot, list), FALSE);
            assert_eq!(Heap32ListFirst(snapshot, list), TRUE);
            assert_eq!((record[0], record[33]), (0xa5, 0xa5));
            assert!(handles::close(snapshot));
            assert!(handles::close(copy));
            assert_eq!(Heap32ListFirst(snapshot, list), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_HANDLE);
            assert_eq!(HeapDestroy(later), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }

    #[test]
    fn heap_walk_returns_live_fixed_blocks_and_rejects_a_freed_cursor() {
        unsafe {
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());
            let pid = std::process::id();
            let mut raw = [0xfc; 58];
            let entry = raw.as_mut_ptr().add(1);
            entry.cast::<usize>().write_unaligned(56);
            let empty = raw;
            assert_eq!(Heap32First(entry, pid, heap as usize), FALSE);
            assert_eq!(GetLastError(), err::ERROR_NO_MORE_FILES);
            assert_eq!(Heap32First(entry, pid, GetProcessHeap() as usize), FALSE);
            assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                Heap32First(entry, pid.wrapping_add(1), heap as usize),
                FALSE
            );
            assert_eq!(GetLastError(), err::ERROR_ACCESS_DENIED);
            assert_eq!(raw, empty);

            let mut blocks = [
                (HeapAlloc(heap, 0, 17), 17usize),
                (HeapAlloc(heap, 0, 79), 79),
            ];
            assert!(blocks.iter().all(|(p, _)| !p.is_null()));
            blocks.sort_unstable_by_key(|&(p, _)| p as usize);
            for (n, (p, bytes)) in blocks.iter().copied().enumerate() {
                let got = if n == 0 {
                    Heap32First(entry, pid, heap as usize)
                } else {
                    Heap32Next(entry)
                };
                assert_eq!(got, TRUE);
                assert_eq!(entry.add(8).cast::<HANDLE>().read_unaligned(), p);
                assert_eq!(entry.add(16).cast::<usize>().read_unaligned(), p as usize);
                assert_eq!(entry.add(24).cast::<usize>().read_unaligned(), bytes);
                assert_eq!(entry.add(32).cast::<u32>().read_unaligned(), 1);
                assert_eq!(entry.add(36).cast::<u32>().read_unaligned(), 0);
                assert_eq!(entry.add(44).cast::<u32>().read_unaligned(), pid);
                assert_eq!(entry.add(48).cast::<HANDLE>().read_unaligned(), heap);
            }
            let last = raw;
            assert_eq!(Heap32Next(entry), FALSE);
            assert_eq!(GetLastError(), err::ERROR_NO_MORE_FILES);
            assert_eq!(HeapFree(heap, 0, blocks[1].0), TRUE);
            assert_eq!(Heap32Next(entry), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_DATA);
            assert_eq!(raw, last);
            assert_eq!((raw[0], raw[57]), (0xfc, 0xfc));
            assert_eq!(HeapFree(heap, 0, blocks[0].0), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
            assert_eq!(Heap32First(entry, pid, heap as usize), FALSE);
            assert_eq!(GetLastError(), err::ERROR_NO_MORE_FILES);
        }
    }

    #[test]
    fn toolhelp_rejects_invalid_flags_and_unrequested_lists() {
        unsafe {
            for name in [
                "Heap32ListFirst",
                "Heap32ListNext",
                "Heap32First",
                "Heap32Next",
            ] {
                assert!(crate::lookup("kernel32.dll", name).is_some(), "{}", name);
            }
            assert_eq!(
                CreateToolhelp32Snapshot(TH32CS_INHERIT, 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(GetLastError(), err::ERROR_CALL_NOT_IMPLEMENTED);
            let pid = std::process::id().wrapping_add(1);
            assert_eq!(
                CreateToolhelp32Snapshot(TH32CS_SNAPHEAPLIST, pid),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(GetLastError(), err::ERROR_ACCESS_DENIED);
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE32, 0);
            assert_ne!(snapshot, INVALID_HANDLE_VALUE);
            let mut packed = [0x5a; 1081];
            let out = packed.as_mut_ptr().add(1);
            out.cast::<usize>().write_unaligned(1080);
            assert_eq!(Heap32ListFirst(snapshot, out), FALSE);
            assert_eq!(GetLastError(), err::ERROR_NO_MORE_FILES);
            assert_eq!(Module32FirstW(snapshot, out), FALSE);
            assert_eq!(GetLastError(), err::ERROR_NO_MORE_FILES);
            assert_eq!(Heap32Next(usize::MAX as *mut u8), FALSE);
            assert_eq!(GetLastError(), err::ERROR_NOACCESS);
            assert_eq!(Process32First(snapshot, std::ptr::null_mut()), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            assert!(handles::close(snapshot));
        }
    }
}
