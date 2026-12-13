//! Strip legacy packed CodeView streams using the NB09/NB11 OMF layout in
//! Microsoft's Symbol and Type Information specification and Wine 12.0-rc2
//! include/wine/mscvpdb.h (1996 Eric Youngdale, 1999-2000 Ulrich Weigand,
//! 2004 Eric Pouech, LGPL-2.1-or-later). Wine's modify.c does not implement
//! the filter. The bounded Ex declaration also appears in the ReactOS PSDK.

use super::disk::{buffer, dword, finish, set_dword, word, Result, TOO_LARGE};
use crate::kernel32::memory::LocalAlloc;
use crate::types::*;

const MAX_CV: usize = 32 * 1024 * 1024;
const INVALID: u32 = err::ERROR_INVALID_DATA;
const DIRECTORY: usize = 16;
const ENTRY: usize = 12;
const GLOBAL_PUBLICS: u16 = 0x12a;
const SEGMENT_MAP: u16 = 0x12d;
const SEGMENT_NAMES: u16 = 0x12e;

fn offset(header: &[u8]) -> Result<usize> {
    if !header.starts_with(b"NB09") && !header.starts_with(b"NB11") {
        // RSDS and NB10 are links to a PDB, not in-image symbol tables.
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let directory = dword(header, 4)? as usize;
    if !(8..=MAX_CV - DIRECTORY).contains(&directory) {
        return Err(INVALID);
    }
    Ok(directory)
}

fn size(header: &[u8], base: usize) -> Result<usize> {
    if word(header, 0)? as usize != DIRECTORY
        || word(header, 2)? as usize != ENTRY
        || dword(header, 8)? != 0
        || dword(header, 12)? != 0
    {
        // Multiple incremental directories would require merging generations.
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let count = dword(header, 4)? as usize;
    let length = base + DIRECTORY + count * ENTRY;
    if count > 65536 || length > MAX_CV {
        return Err(TOO_LARGE);
    }
    Ok(length)
}

fn validate_publics(data: &[u8]) -> Result<()> {
    if data.len() < 16 {
        return Err(INVALID);
    }
    let end = 16 + dword(data, 4)? as usize;
    if end + dword(data, 8)? as usize + dword(data, 12)? as usize != data.len() {
        return Err(INVALID);
    }
    let mut at = 16;
    while at < end {
        let next = at + 2 + word(data, at)? as usize;
        if next < at + 4 || next > end {
            return Err(INVALID);
        }
        let record = &data[at..next];
        match word(record, 2)? {
            // Counted strings in S_PUB32_16t and S_PUB32_ST, null-terminated
            // names in S_PUB32. Reject non-public records in this subsection.
            id @ (0x0203 | 0x1009) => {
                let name = if id == 0x0203 { 12 } else { 14 };
                let len = *record.get(name).ok_or(INVALID)? as usize;
                if name + 1 + len > record.len() {
                    return Err(INVALID);
                }
            }
            0x110e if record.get(14..).is_some_and(|name| name.contains(&0)) => (),
            0x0402 if record[4..].iter().all(|&b| b == 0 || b == 255) => (),
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        }
        at = next;
    }
    Ok(())
}

/// Build a fresh stream so discarded names, source lines and type records
/// cannot survive in gaps between the retained subsections. Offsets inside
/// the public hash table remain relative to that table's symbol stream.
pub(super) fn strip(data: &[u8]) -> Result<Vec<u8>> {
    let base = offset(data)?;
    let header = data.get(base..base + DIRECTORY).ok_or(INVALID)?;
    let end = size(header, base)?;
    let entries = data.get(base + DIRECTORY..end).ok_or(INVALID)?;
    let mut parts = Vec::new();
    let mut ranges = Vec::new();
    for entry in entries.chunks_exact(ENTRY) {
        let start = dword(entry, 4)? as usize;
        let len = dword(entry, 8)? as usize;
        if start < 8 || start + len > base {
            return Err(INVALID);
        }
        let payload = &data[start..start + len];
        if len > 0 {
            ranges.push(start..start + len);
        }
        match word(entry, 0)? {
            GLOBAL_PUBLICS => validate_publics(payload)?,
            SEGMENT_MAP => {
                if len < 4
                    || len != 4 + word(payload, 0)? as usize * 20
                    || word(payload, 2)? > word(payload, 0)?
                {
                    return Err(INVALID);
                }
            }
            SEGMENT_NAMES if payload.last() == Some(&0) => (),
            // Known private metadata and private symbols.
            0x120..=0x129 | 0x12b..=0x12c | 0x12f | 0x133 | 0x134 => continue,
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        }
        parts.push((entry, payload));
    }
    ranges.sort_unstable_by_key(|r| r.start);
    if ranges.windows(2).any(|w| w[0].end > w[1].start) {
        return Err(INVALID);
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(end + parts.len() * 3 + 8)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    output.extend_from_slice(&data[..8]);
    let mut rows = Vec::with_capacity(parts.len() * ENTRY);
    for (entry, payload) in parts {
        rows.extend_from_slice(&entry[..4]);
        rows.extend_from_slice(&(output.len() as u32).to_le_bytes());
        rows.extend_from_slice(&entry[8..]);
        output.extend_from_slice(payload);
        output.resize(output.len().next_multiple_of(4), 0);
    }
    let directory = output.len();
    output.extend_from_slice(header);
    output.extend_from_slice(&rows);
    set_dword(&mut output, 4, directory as u32)?;
    set_dword(&mut output, directory + 4, (rows.len() / ENTRY) as u32)?;
    output.extend_from_slice(&data[..4]);
    let length = output.len() as u32 + 4;
    output.extend_from_slice(&length.to_le_bytes());
    Ok(output)
}

unsafe fn remove(
    input: LPSTR,
    bound: Option<usize>,
    result: *mut LPSTR,
    length: *mut u32,
) -> Result<()> {
    buffer(result, 8, true)?;
    buffer(length, 4, true)?;
    if (result as usize) < length as usize + 4 && (length as usize) < result as usize + 8 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // The older API has no length argument. Probe the fixed-size records
    // first and only then snapshot through the end of the packed directory.
    let check = |size| {
        if bound.is_some_and(|max| size > max) {
            return Err(INVALID);
        }
        buffer(input, size, false)
    };
    check(8)?;
    let base = offset(&input.cast::<[u8; 8]>().read_unaligned())?;
    check(base + DIRECTORY)?;
    let header = input.add(base).cast::<[u8; DIRECTORY]>().read_unaligned();
    let total = size(&header, base)?;
    check(total)?;
    let mut snapshot = Vec::new();
    snapshot
        .try_reserve_exact(total)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    snapshot.resize(total, 0);
    if !crate::crash::safe_read(input as u64, &mut snapshot) {
        return Err(err::ERROR_NOACCESS);
    }
    let output = strip(&snapshot)?;
    // A fixed local allocation belongs to the process heap. The caller
    // can release it with LocalFree, leaving the original stream intact.
    let memory = LocalAlloc(0, output.len()).cast::<u8>();
    if memory.is_null() {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    std::ptr::copy_nonoverlapping(output.as_ptr(), memory, output.len());
    result.write_unaligned(memory);
    length.write_unaligned(output.len() as u32);
    Ok(())
}

pub unsafe extern "win64" fn RemovePrivateCvSymbolic(
    input: LPSTR,
    result: *mut LPSTR,
    length: *mut u32,
) -> BOOL {
    finish(remove(input, None, result, length))
}

pub unsafe extern "win64" fn RemovePrivateCvSymbolicEx(
    input: LPSTR,
    size: u32,
    result: *mut LPSTR,
    length: *mut u32,
) -> BOOL {
    finish(remove(input, Some(size as usize), result, length))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::LocalFree;
    use crate::misc::imagehlp::disk::tests::put;
    use std::ptr::null_mut;

    fn packed() -> Vec<u8> {
        let mut stream = vec![0u8; 104];
        stream[..4].copy_from_slice(b"NB11");
        put(&mut stream, 4, 56);
        stream[8..20].copy_from_slice(b"hidden-data\0");
        put(&mut stream, 24, 20); // OMFSymHash.cbSymbol
        put(&mut stream, 36, 0x110e_0012); // S_PUB32
        put(&mut stream, 44, 0x12);
        put(&mut stream, 48, 1);
        stream[50..55].copy_from_slice(b"Open\0");
        put(&mut stream, 56, 0x000c_0010);
        put(&mut stream, 60, 2);
        put(&mut stream, 72, 0x0001_0127);
        put(&mut stream, 76, 8);
        put(&mut stream, 80, 12);
        put(&mut stream, 84, 0xffff_012a);
        put(&mut stream, 88, 20);
        put(&mut stream, 92, 36);
        stream[96..100].copy_from_slice(b"NB11");
        put(&mut stream, 100, 104);
        stream
    }

    #[test]
    fn public_records_rebased_in_a_new_guest_allocation_both_signatures() {
        for marker in [b"NB09", b"NB11"] {
            let mut data = packed();
            data[..4].copy_from_slice(marker);
            data[96..100].copy_from_slice(marker);
            let mut unaligned = vec![0x5a];
            unaligned.extend_from_slice(&data);
            let mut out = [0xa5u8; 10];
            let mut n = 0xbb;
            unsafe {
                let input = unaligned.as_mut_ptr().add(1);
                let result = out.as_mut_ptr().add(1).cast::<LPSTR>();
                assert_eq!(RemovePrivateCvSymbolicEx(input, 95, result, &mut n), FALSE);
                assert_eq!(n, 0xbb);
                assert_eq!(out, [0xa5; 10]);
                for bounded in [false, true] {
                    let success = if bounded {
                        RemovePrivateCvSymbolicEx(input, 104, result, &mut n)
                    } else {
                        RemovePrivateCvSymbolic(input, result, &mut n)
                    };
                    assert_eq!(success, TRUE);
                    assert_eq!(n, 80);
                    let memory = result.read_unaligned();
                    let filtered = std::slice::from_raw_parts(memory, n as usize);
                    assert_eq!(&filtered[..4], marker);
                    assert_eq!(&filtered[8..44], &data[20..56]);
                    assert_eq!(dword(filtered, 4), Ok(44));
                    assert_eq!(dword(filtered, 48), Ok(1));
                    assert_eq!(word(filtered, 60), Ok(GLOBAL_PUBLICS));
                    assert_eq!(dword(filtered, 64), Ok(8));
                    assert_eq!(dword(filtered, 76), Ok(80));
                    assert_eq!(strip(filtered).unwrap(), filtered);
                    assert_eq!(LocalFree(memory.cast()), null_mut());
                    assert_eq!((out[0], out[9]), (0xa5, 0xa5));
                }
                assert_eq!(&unaligned[1..], data);
            }
        }
    }

    #[test]
    fn reject_external_private_malformed_and_overlapping_records() {
        assert_eq!(strip(b"RSDS"), Err(err::ERROR_NOT_SUPPORTED));
        for (at, value) in [
            (4, u32::MAX),
            (64, 8),
            (88, 8),
            (92, 450),
            (36, 0x1110_0012),
        ] {
            let mut data = packed();
            put(&mut data, at, value);
            assert!(strip(&data).is_err());
        }
    }
}
