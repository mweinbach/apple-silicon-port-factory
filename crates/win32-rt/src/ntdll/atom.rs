//! Private RTL atom tables with guest-visible Win64 layouts. Adapted from
//! Wine 12.0-rc2 dlls/ntdll/atom.c and include/winternl.h.
//! Copyright 1993, 1994, 1995, 2021 Alexandre Julliard, 2004-2005 Eric Pouech.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::handle_table::*;
use super::{
    RtlCompareUnicodeStrings, RtlDeleteCriticalSection, RtlEnterCriticalSection,
    RtlHashUnicodeString, RtlInitializeCriticalSection, RtlLeaveCriticalSection,
    STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SUCCESS, UNICODE_STRING,
};
use crate::{heap, strings, sync::CriticalSection, types::NTSTATUS};
use std::ptr::{self, null_mut};

const SIGNATURE: u32 = 0x6d6f_7441;
const FIRST_STRING: u16 = 0xc000;
const STATUS_WAS_LOCKED: NTSTATUS = 0x4000_0019;

// x64 RTL_ATOM_TABLE starts with a ULONG signature, padded to align the
// critical section, handle table and trailing array of hash bucket pointers.
const LOCK: usize = 8;
const HANDLES: usize = LOCK + std::mem::size_of::<CriticalSection>();
const COUNT: usize = HANDLES + TABLE_BYTES;
const BUCKETS: usize = COUNT + 8;
const _: () = assert!(HANDLES == 48 && BUCKETS == 104);

#[repr(C)]
#[derive(Clone, Copy)]
struct Entry {
    next: *mut Entry,
    index: u16,
    atom: u16,
    refs: u16,
    pinned: u8,
    len: u8,
}
const _: () = assert!(std::mem::size_of::<Entry>() == 16);

unsafe fn valid(table: *mut u8) -> bool {
    let mut signature = [0; 4];
    crate::crash::safe_read(table as u64, &mut signature)
        && u32::from_le_bytes(signature) == SIGNATURE
}

unsafe fn locked(table: *mut u8, operation: impl FnOnce() -> NTSTATUS) -> NTSTATUS {
    if !valid(table) {
        return STATUS_INVALID_PARAMETER;
    }
    let cs = table.add(LOCK).cast::<CriticalSection>();
    RtlEnterCriticalSection(cs);
    let status = operation();
    RtlLeaveCriticalSection(cs);
    status
}

unsafe fn bucket(table: *mut u8, name: *const u16, len: usize) -> *mut *mut Entry {
    let bytes = (len * 2) as u16;
    let s = UNICODE_STRING {
        len: bytes,
        max: bytes,
        buf: name.cast_mut(),
    };
    let mut hash = 0;
    RtlHashUnicodeString(&s, 1, 1, &mut hash);
    let count = table.add(COUNT).cast::<u32>().read_unaligned();
    table
        .add(BUCKETS)
        .cast::<*mut Entry>()
        .add((hash % count) as usize)
}

unsafe fn find_handle(table: *mut u8, atom: u16) -> Option<(*mut u8, *mut Entry)> {
    let mut handle = null_mut();
    let index = atom.checked_sub(FIRST_STRING)?;
    if RtlIsValidIndexHandle(table.add(HANDLES), index.into(), &mut handle) == 0 {
        return None;
    }
    let entry = handle.add(8).cast::<*mut Entry>().read_unaligned();
    (!entry.is_null()).then_some((handle, entry))
}

pub unsafe extern "win64" fn RtlCreateAtomTable(size: u32, out: *mut *mut u8) -> NTSTATUS {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !out.read_unaligned().is_null() {
        return if size == 0 {
            STATUS_SUCCESS
        } else {
            STATUS_INVALID_PARAMETER
        };
    }
    let count = if (4..=512).contains(&size) { size } else { 37 };
    let table = heap::alloc(BUCKETS + count as usize * 8, true).cast::<u8>();
    if table.is_null() {
        return STATUS_NO_MEMORY;
    }
    table.cast::<u32>().write_unaligned(SIGNATURE);
    table.add(COUNT).cast::<u32>().write_unaligned(count);
    RtlInitializeCriticalSection(table.add(LOCK).cast());
    RtlInitializeHandleTable(0x4000, 16, table.add(HANDLES));
    out.write_unaligned(table);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlDestroyAtomTable(table: *mut u8) -> NTSTATUS {
    let status = RtlEmptyAtomTable(table, 1);
    if status != STATUS_SUCCESS {
        return status;
    }
    let status = RtlDestroyHandleTable(table.add(HANDLES));
    if status != STATUS_SUCCESS {
        return status;
    }
    RtlDeleteCriticalSection(table.add(LOCK).cast());
    table.cast::<u32>().write_unaligned(0);
    heap::free(table.cast());
    STATUS_SUCCESS
}

unsafe fn integer_atom(value: u16, result: *mut u16) -> NTSTATUS {
    let atom = if value < FIRST_STRING { value } else { 0 };
    result.write_unaligned(atom);
    if atom == 0 {
        STATUS_INVALID_PARAMETER
    } else {
        STATUS_SUCCESS
    }
}

unsafe fn lookup(table: *mut u8, name: *const u16, result: *mut u16, insert: bool) -> NTSTATUS {
    if result.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if (name as usize) <= 0xffff {
        if name as usize >= FIRST_STRING as usize {
            return STATUS_INVALID_PARAMETER;
        }
        return integer_atom(name as u16, result);
    }
    let units = strings::read_wide_units_z(name, 256);
    if units.is_empty() {
        return STATUS_OBJECT_NAME_INVALID;
    }
    if units.len() > 255 {
        return STATUS_INVALID_PARAMETER;
    }
    if units[0] == b'#' as u16
        && units.len() > 1
        && units[1..].iter().all(|v| (48..=57).contains(v))
    {
        let atom = units[1..]
            .iter()
            .fold(0u16, |n, &v| n.wrapping_mul(10).wrapping_add(v - 48));
        return integer_atom(atom, result);
    }
    let head = bucket(table, name, units.len());
    let mut current = head.read_unaligned();
    while !current.is_null() {
        let mut entry = current.read_unaligned();
        if RtlCompareUnicodeStrings(
            current.add(1).cast(),
            entry.len as usize,
            name,
            units.len(),
            1,
        ) == 0
        {
            if insert {
                entry.refs = entry.refs.wrapping_add(1);
                current.write_unaligned(entry);
            }
            result.write_unaligned(entry.atom);
            return STATUS_SUCCESS;
        }
        current = entry.next;
    }
    if !insert {
        return STATUS_OBJECT_NAME_NOT_FOUND;
    }

    let mut index = 0;
    let handle = RtlAllocateHandle(table.add(HANDLES), &mut index);
    if handle.is_null() {
        return STATUS_NO_MEMORY;
    }
    handle.cast::<usize>().write_unaligned(1);
    let entry = heap::alloc(16 + 2 * units.len(), false).cast::<Entry>();
    if entry.is_null() {
        RtlFreeHandle(table.add(HANDLES), handle);
        return STATUS_NO_MEMORY;
    }
    let atom = FIRST_STRING + index as u16;
    entry.write_unaligned(Entry {
        next: head.read_unaligned(),
        index: index as u16,
        atom,
        refs: 1,
        pinned: 0,
        len: units.len() as u8,
    });
    ptr::copy_nonoverlapping(
        units.as_ptr().cast::<u8>(),
        entry.add(1).cast(),
        units.len() * 2,
    );
    handle.add(8).cast::<*mut Entry>().write_unaligned(entry);
    head.write_unaligned(entry);
    result.write_unaligned(atom);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlAddAtomToAtomTable(
    table: *mut u8,
    name: *const u16,
    result: *mut u16,
) -> NTSTATUS {
    locked(table, || lookup(table, name, result, true))
}

pub unsafe extern "win64" fn RtlLookupAtomInAtomTable(
    table: *mut u8,
    name: *const u16,
    result: *mut u16,
) -> NTSTATUS {
    locked(table, || lookup(table, name, result, false))
}

pub unsafe extern "win64" fn RtlPinAtomInAtomTable(table: *mut u8, raw_atom: u32) -> NTSTATUS {
    locked(table, || {
        if let Some((_, entry)) = find_handle(table, raw_atom as u16) {
            ptr::addr_of_mut!((*entry).pinned).write(1);
        }
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn RtlDeleteAtomFromAtomTable(table: *mut u8, raw_atom: u32) -> NTSTATUS {
    let atom = raw_atom as u16;
    locked(table, || {
        if atom == 0 {
            return STATUS_INVALID_HANDLE;
        }
        if atom < FIRST_STRING {
            return STATUS_SUCCESS;
        }
        let Some((handle, entry)) = find_handle(table, atom) else {
            return STATUS_INVALID_HANDLE;
        };
        let item = entry.read_unaligned();
        if item.pinned != 0 {
            return STATUS_WAS_LOCKED;
        }
        if item.refs != 1 {
            ptr::addr_of_mut!((*entry).refs).write_unaligned(item.refs.wrapping_sub(1));
            return STATUS_SUCCESS;
        }
        let mut link = bucket(table, entry.add(1).cast(), item.len.into());
        loop {
            let current = link.read_unaligned();
            if current.is_null() {
                return STATUS_INVALID_HANDLE;
            }
            if current == entry {
                break;
            }
            link = ptr::addr_of_mut!((*current).next);
        }
        link.write_unaligned(item.next);
        RtlFreeHandle(table.add(HANDLES), handle);
        heap::free(entry.cast());
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn RtlEmptyAtomTable(table: *mut u8, delete_pinned: u8) -> NTSTATUS {
    locked(table, || {
        let count = table.add(COUNT).cast::<u32>().read_unaligned();
        for i in 0..count as usize {
            let mut link = table.add(BUCKETS).cast::<*mut Entry>().add(i);
            loop {
                let current = link.read_unaligned();
                if current.is_null() {
                    break;
                }
                let item = current.read_unaligned();
                if delete_pinned == 0 && item.pinned != 0 {
                    link = ptr::addr_of_mut!((*current).next);
                    continue;
                }
                link.write_unaligned(item.next);
                if let Some((handle, _)) = find_handle(table, item.atom) {
                    RtlFreeHandle(table.add(HANDLES), handle);
                }
                heap::free(current.cast());
            }
        }
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn RtlQueryAtomInAtomTable(
    table: *mut u8,
    raw_atom: u32,
    refs: *mut u32,
    pinned: *mut u32,
    name: *mut u16,
    bytes: *mut u32,
) -> NTSTATUS {
    let atom = raw_atom as u16;
    if atom == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    locked(table, || {
        let (name_units, count, pin) = if atom < FIRST_STRING {
            (format!("#{atom}").encode_utf16().collect::<Vec<_>>(), 1, 1)
        } else {
            let Some((_, entry)) = find_handle(table, atom) else {
                return STATUS_INVALID_HANDLE;
            };
            let item = entry.read_unaligned();
            (
                strings::read_wide_slice(entry.add(1).cast(), item.len.into()),
                u32::from(item.refs),
                u32::from(item.pinned),
            )
        };
        if !refs.is_null() {
            refs.write_unaligned(count);
        }
        if !pinned.is_null() {
            pinned.write_unaligned(pin);
        }
        if !bytes.is_null() {
            let capacity = bytes.read_unaligned() as usize / 2;
            if capacity == 0 {
                bytes.write_unaligned((name_units.len() * 2) as u32);
                return STATUS_BUFFER_TOO_SMALL;
            }
            let n = name_units.len().min(capacity - 1);
            if !name.is_null() {
                ptr::copy_nonoverlapping(name_units.as_ptr().cast::<u8>(), name.cast(), n * 2);
                name.add(n).write_unaligned(0);
            }
            bytes.write_unaligned((n * 2) as u32);
        }
        STATUS_SUCCESS
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z};

    #[test]
    fn case_insensitive_refcounts_pin_and_reuse_match_native_atoms() {
        unsafe {
            let mut table = null_mut();
            assert_eq!(RtlCreateAtomTable(0, &mut table), STATUS_SUCCESS);
            assert_eq!(table.cast::<u32>().read_unaligned(), SIGNATURE);
            assert_eq!(RtlCreateAtomTable(0, &mut table), STATUS_SUCCESS);
            assert_eq!(RtlCreateAtomTable(4, &mut table), STATUS_INVALID_PARAMETER);
            let mut a = 0;
            let mut b = 0;
            let first = to_wide_z("Abcd");
            let second = to_wide_z("abcd");
            assert_eq!(
                RtlAddAtomToAtomTable(table, first.as_ptr(), &mut a),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlAddAtomToAtomTable(table, second.as_ptr(), &mut b),
                STATUS_SUCCESS
            );
            assert_eq!((a, b), (FIRST_STRING, FIRST_STRING));
            let mut count = 0;
            let mut pin = 0;
            let mut bytes = 0;
            let mut raw = [0xcdu8; 12];
            let name = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                RtlQueryAtomInAtomTable(table, a.into(), &mut count, &mut pin, name, &mut bytes),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!((count, pin, bytes), (2, 0, 8));
            assert_eq!(
                RtlQueryAtomInAtomTable(table, a.into(), &mut count, &mut pin, name, &mut bytes),
                STATUS_SUCCESS
            );
            assert_eq!(from_wide(name), "Abc");
            assert_eq!((bytes, raw[0], raw[9]), (6, 0xcd, 0xcd));
            assert_eq!(RtlDeleteAtomFromAtomTable(table, a.into()), STATUS_SUCCESS);
            assert_eq!(
                RtlLookupAtomInAtomTable(table, second.as_ptr(), &mut b),
                STATUS_SUCCESS
            );
            assert_eq!(RtlDeleteAtomFromAtomTable(table, b.into()), STATUS_SUCCESS);
            assert_eq!(
                RtlLookupAtomInAtomTable(table, first.as_ptr(), &mut b),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(
                RtlAddAtomToAtomTable(table, second.as_ptr(), &mut b),
                STATUS_SUCCESS
            );
            assert_eq!(a, b);
            assert_eq!(RtlPinAtomInAtomTable(table, b.into()), STATUS_SUCCESS);
            assert_eq!(
                RtlDeleteAtomFromAtomTable(table, b.into()),
                STATUS_WAS_LOCKED
            );
            assert_eq!(RtlEmptyAtomTable(table, 0), STATUS_SUCCESS);
            let table_address = table as usize;
            std::thread::spawn(move || {
                let mut atom = 0;
                assert_eq!(
                    RtlLookupAtomInAtomTable(table_address as *mut u8, first.as_ptr(), &mut atom),
                    STATUS_SUCCESS
                );
                assert_eq!(atom, b);
            })
            .join()
            .unwrap();
            assert_eq!(RtlEmptyAtomTable(table, 1), STATUS_SUCCESS);
            assert_eq!(
                RtlDeleteAtomFromAtomTable(table, b.into()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(RtlDestroyAtomTable(table), STATUS_SUCCESS);
        }
    }

    #[test]
    fn integer_atoms_are_implicit_and_strings_have_a_255_wchar_limit() {
        unsafe {
            let mut table = null_mut();
            assert_eq!(RtlCreateAtomTable(4, &mut table), STATUS_SUCCESS);
            let mut atom = 7;
            assert_eq!(
                RtlLookupAtomInAtomTable(table, 123usize as *const u16, &mut atom),
                STATUS_SUCCESS
            );
            assert_eq!(atom, 123);
            assert_eq!(
                RtlAddAtomToAtomTable(table, to_wide_z("#123").as_ptr(), &mut atom),
                STATUS_SUCCESS
            );
            assert_eq!(atom, 123);
            let mut name = [0u16; 8];
            let mut bytes = 16;
            let mut refs = 0;
            let mut pin = 0;
            assert_eq!(
                RtlQueryAtomInAtomTable(
                    table,
                    123,
                    &mut refs,
                    &mut pin,
                    name.as_mut_ptr(),
                    &mut bytes
                ),
                STATUS_SUCCESS
            );
            assert_eq!((refs, pin, bytes), (1, 1, 8));
            assert_eq!(from_wide(name.as_ptr()), "#123");
            assert_eq!(RtlDeleteAtomFromAtomTable(table, 123), STATUS_SUCCESS);
            assert_eq!(
                RtlAddAtomToAtomTable(table, to_wide_z("#0").as_ptr(), &mut atom),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(atom, 0);
            assert_eq!(
                RtlAddAtomToAtomTable(table, [0u16].as_ptr(), &mut atom),
                STATUS_OBJECT_NAME_INVALID
            );
            assert_eq!(
                RtlAddAtomToAtomTable(table, to_wide_z(&"q".repeat(256)).as_ptr(), &mut atom),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlAddAtomToAtomTable(table, to_wide_z(&"q".repeat(255)).as_ptr(), &mut atom),
                STATUS_SUCCESS
            );
            assert_eq!(RtlDestroyAtomTable(table), STATUS_SUCCESS);
        }
    }
}
