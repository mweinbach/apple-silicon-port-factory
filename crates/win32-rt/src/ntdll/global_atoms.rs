//! Native atoms adapted from Wine 12.0-rc2 dlls/ntdll/unix/sync.c,
//! server/atom.c, include/winternl.h and dlls/ntdll/tests/atom.c.
//! Copyright 1996-1998 Marcus Meissner, 1997, 1999, 2000 Alexandre Julliard,
//! 1999, 2000 Juergen Schmied, 2000 Turchanov Sergei, 2003 Eric Pouech,
//! 2003 Gyorgy 'Nog' Jeney. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Use the process-scoped Global*Atom table. RTL private atom tables and
//! the Win32 local table have separate lifetimes and reference counts.

use super::{
    STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_HANDLE,
    STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SUCCESS,
};
use crate::kernel32::{
    memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes},
    process::{global_atom_info, global_lookup_units, GlobalDeleteAtom},
};
use crate::types::{err, NTSTATUS};

const FIRST_STRING: u16 = 0xc000;
const NAME_UNITS: usize = 255;

unsafe fn lookup(name: *const u16, length: u32, atom: *mut u16, add: bool) -> NTSTATUS {
    if !guest_io_accessible(atom as usize, 2, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let (value, status) = if name as usize <= u16::MAX as usize {
        let value = name as usize as u16;
        if value == 0 || value >= FIRST_STRING {
            return STATUS_INVALID_PARAMETER;
        }
        (value, STATUS_SUCCESS)
    } else {
        // Counted WCHARs need no terminator and preserve embedded NULs.
        let units = length as usize / 2;
        if units == 0 {
            return STATUS_OBJECT_NAME_INVALID;
        }
        if units > NAME_UNITS {
            return STATUS_INVALID_PARAMETER;
        }
        let mut storage = [0u16; NAME_UNITS];
        let bytes = std::slice::from_raw_parts_mut(storage.as_mut_ptr().cast::<u8>(), units * 2);
        if !guest_io_accessible(name as usize, bytes.len(), false)
            || read_guest_io_bytes(name.cast(), bytes).is_err()
        {
            return STATUS_ACCESS_VIOLATION;
        }
        match global_lookup_units(&storage[..units], add) {
            Ok(value) => (value, STATUS_SUCCESS),
            Err(err::ERROR_FILE_NOT_FOUND) => (0, STATUS_OBJECT_NAME_NOT_FOUND),
            Err(err::ERROR_NOT_ENOUGH_MEMORY) => (0, STATUS_NO_MEMORY),
            Err(_) => (0, STATUS_INVALID_PARAMETER),
        }
    };
    if write_guest_io_bytes(atom.cast(), &value.to_le_bytes()).is_err() {
        if add && value >= FIRST_STRING {
            NtDeleteAtom(u32::from(value));
        }
        return STATUS_ACCESS_VIOLATION;
    }
    status
}

pub unsafe extern "win64" fn NtAddAtom(name: *const u16, length: u32, atom: *mut u16) -> NTSTATUS {
    lookup(name, length, atom, true)
}

pub unsafe extern "win64" fn NtFindAtom(name: *const u16, length: u32, atom: *mut u16) -> NTSTATUS {
    lookup(name, length, atom, false)
}

// Like RtlDeleteAtomFromAtomTable, narrow the .spec 'long' argument to the
// RTL_ATOM in winternl.h. High register bits do not belong to the atom.
pub unsafe extern "win64" fn NtDeleteAtom(raw_atom: u32) -> NTSTATUS {
    match raw_atom as u16 {
        0 => STATUS_INVALID_HANDLE,
        value if value < FIRST_STRING => STATUS_SUCCESS,
        value => {
            let saved = crate::teb::last_error();
            let failed = GlobalDeleteAtom(value) != 0;
            crate::teb::set_last_error(saved);
            if failed {
                STATUS_INVALID_HANDLE
            } else {
                STATUS_SUCCESS
            }
        }
    }
}

pub unsafe extern "win64" fn NtQueryInformationAtom(
    raw_atom: u32,
    class: u32,
    info: *mut u8,
    size: u32,
    returned: *mut u32,
) -> NTSTATUS {
    const BASIC: usize = 8; // USHORT count, pinned, name bytes, WCHAR Name[1]
    if class != 0 {
        return STATUS_INVALID_INFO_CLASS;
    }
    if size < BASIC as u32 {
        return STATUS_INVALID_PARAMETER;
    }
    if !guest_io_accessible(info as usize, BASIC, true)
        || (!returned.is_null() && !guest_io_accessible(returned as usize, 4, true))
    {
        return STATUS_ACCESS_VIOLATION;
    }

    let atom = raw_atom as u16;
    let capacity = size as usize - BASIC;
    let integral = atom < FIRST_STRING;
    let (name, refs) = if atom == 0 {
        return STATUS_INVALID_PARAMETER;
    } else if integral {
        (format!("#{atom}").encode_utf16().collect::<Vec<_>>(), 1)
    } else if let Some(entry) = global_atom_info(atom) {
        entry
    } else {
        if !returned.is_null()
            && write_guest_io_bytes(returned.cast(), &(BASIC as u32).to_le_bytes()).is_err()
        {
            return STATUS_ACCESS_VIOLATION;
        }
        return STATUS_INVALID_HANDLE;
    };

    // A zero-capacity query reports the complete name length, but writes
    // no WCHARs. Integral names use the caller's capacity for their NUL.
    // The string path reserves Name[0] itself for the terminating WCHAR.
    let chars = if capacity == 0 {
        name.len()
    } else if integral {
        name.len().min((capacity / 2).saturating_sub(1))
    } else {
        name.len().min(capacity / 2)
    };
    let name_bytes = chars * 2;
    let mut record = [0u8; BASIC + NAME_UNITS * 2];
    record[..2].copy_from_slice(&(refs as u16).to_le_bytes());
    record[2..4].copy_from_slice(&u16::from(integral).to_le_bytes());
    record[4..6].copy_from_slice(&(name_bytes as u16).to_le_bytes());
    let write_len = if capacity < 2 {
        6
    } else {
        for (pair, &unit) in record[6..6 + name_bytes].chunks_exact_mut(2).zip(&name) {
            pair.copy_from_slice(&unit.to_le_bytes());
        }
        BASIC + name_bytes
    };
    if !guest_io_accessible(info as usize, write_len, true)
        || write_guest_io_bytes(info, &record[..write_len]).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let needed = BASIC + if integral { capacity } else { name_bytes };
    if !returned.is_null()
        && write_guest_io_bytes(returned.cast(), &(needed as u32).to_le_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    if capacity == 0 {
        STATUS_BUFFER_TOO_SMALL
    } else {
        STATUS_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::process::{GlobalAddAtomW, GlobalFindAtomW};
    use std::ptr::{null, null_mut};

    #[test]
    fn counted_atoms_share_global_identity_spelling_and_reference_counts() {
        unsafe {
            let name = "NtCaseAtomRaw";
            let raw: Vec<u16> = name.encode_utf16().collect();
            let alternate: Vec<u16> = name.to_uppercase().encode_utf16().chain([0]).collect();
            let bytes = (raw.len() * 2) as u32;
            let mut slot = [0xacu8; 4];
            let address = slot.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(NtAddAtom(raw.as_ptr(), bytes, address), 0);
            let atom = address.read_unaligned();
            assert!(atom >= FIRST_STRING);
            assert_eq!([slot[0], slot[3]], [0xac; 2]);
            assert_eq!(GlobalAddAtomW(alternate.as_ptr()), atom);
            assert_eq!(NtFindAtom(alternate.as_ptr(), bytes, address), 0);
            assert_eq!(address.read_unaligned(), atom);
            let mut buf = [0xccu8; 64];
            let info = buf.as_mut_ptr().add(1);
            let len = buf.as_mut_ptr().add(53).cast::<u32>();
            let query = |n| NtQueryInformationAtom(0xfeed0000 | u32::from(atom), 0, info, n, len);
            assert_eq!(query(7), STATUS_INVALID_PARAMETER);
            assert_eq!(buf, [0xcc; 64]);
            assert_eq!(query(8), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(len.read_unaligned(), 8 + bytes);
            assert_eq!(buf[1..9], [2, 0, 0, 0, bytes as u8, 0, 0xcc, 0xcc]);
            for n in [4usize, raw.len()] {
                buf.fill(0xcc);
                assert_eq!(query(8 + 2 * n as u32), 0);
                assert_eq!(len.read_unaligned(), 8 + 2 * n as u32);
                assert_eq!(buf[1..7], [2, 0, 0, 0, 2 * n as u8, 0]);
                for (i, unit) in raw[..n].iter().enumerate() {
                    assert_eq!(info.add(6 + i * 2).cast::<u16>().read_unaligned(), *unit);
                }
                assert_eq!(buf[7 + 2 * n..10 + 2 * n], [0, 0, 0xcc]);
            }
            assert_eq!(NtDeleteAtom(0xf0010000 | u32::from(atom)), 0);
            assert_eq!(GlobalFindAtomW(alternate.as_ptr()), atom);
            assert_eq!(query(8 + bytes), 0);
            assert_eq!(buf[1], 1);
            assert_eq!(GlobalDeleteAtom(atom), 0);
            assert_eq!(query(8 + bytes), STATUS_INVALID_HANDLE);
            assert_eq!(len.read_unaligned(), 8);
            assert_eq!(
                NtFindAtom(raw.as_ptr(), bytes, address),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(address.read_unaligned(), 0);
            let saved = crate::teb::last_error();
            assert_eq!(NtDeleteAtom(u32::from(atom)), STATUS_INVALID_HANDLE);
            assert_eq!(crate::teb::last_error(), saved);
        }
    }

    #[test]
    fn integral_atoms_and_counted_boundaries() {
        unsafe {
            let mut atom = 0u16;
            let raw = [b'#' as u16, b'4' as u16, b'2' as u16, 0xdead];
            assert_eq!(NtFindAtom(raw.as_ptr(), 6, &mut atom), 0);
            assert_eq!(atom, 42);
            assert_eq!(NtAddAtom(42usize as _, 1234, &mut atom), 0);
            assert_eq!(NtDeleteAtom(42), 0);
            assert_eq!(NtDeleteAtom(0), STATUS_INVALID_HANDLE);
            assert_eq!(NtAddAtom(null(), 2, &mut atom), STATUS_INVALID_PARAMETER);
            assert_eq!(
                NtAddAtom(raw.as_ptr(), 0, &mut atom),
                STATUS_OBJECT_NAME_INVALID
            );
            assert_eq!(
                NtAddAtom(raw.as_ptr(), 512, &mut atom),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtAddAtom(raw.as_ptr(), 6, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            let mut buffer = [0xff; 24];
            let mut n = 0;
            assert_eq!(
                NtQueryInformationAtom(42, 1, buffer.as_mut_ptr(), 24, &mut n),
                STATUS_INVALID_INFO_CLASS
            );
            assert_eq!(
                NtQueryInformationAtom(42, 0, buffer.as_mut_ptr(), 24, &mut n),
                0
            );
            assert_eq!(n, 24);
            assert_eq!(
                buffer[..15],
                [1, 0, 1, 0, 6, 0, b'#', 0, b'4', 0, b'2', 0, 0, 0, 0xff]
            );
            assert_eq!(
                NtQueryInformationAtom(42, 0, 1usize as _, 8, &mut n),
                STATUS_ACCESS_VIOLATION
            );
            let embedded = [0xd800u16, 0, 67];
            assert_eq!(NtAddAtom(embedded.as_ptr(), 6, &mut atom), 0);
            let id = atom;
            assert_eq!(
                NtFindAtom(embedded.as_ptr(), 2, &mut atom),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(
                NtQueryInformationAtom(id as u32, 0, buffer.as_mut_ptr(), 24, &mut n),
                0
            );
            assert_eq!(buffer[6..14], [0, 0xd8, 0, 0, 67, 0, 0, 0]);
            assert_eq!(NtDeleteAtom(id as u32), 0);
        }
    }
}
