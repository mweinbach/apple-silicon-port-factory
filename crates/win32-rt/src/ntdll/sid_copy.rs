//! Copies SID arrays and derives named SIDs in caller-owned buffers.
//! No account, service or token operations. Wine 12.0-rc2
//! dlls/ntdll/ntdll.spec lists RtlCopySidAndAttributesArray as a stub. Its
//! seven-argument ABI is documented in phnt ntrtl.h and ntapi ntrtl.rs. Win64 record layout
//! follows include/winnt.h. The short-buffer contract was cross-checked
//! against the public ReactOS RTL reference for RtlCopySidAndAttributesArray.
//!
//! Named SID transforms adapted from Wine 12.0-rc2 dlls/ntdll/sec.c.
//! Copyright 1996-1998 Marcus Meissner, 2003 CodeWeavers Inc. (Ulrich Czekalla).
//! Test vectors from dlls/ntdll/tests/rtl.c, Copyright 2003 Thomas Mertes,
//! 2025 Zhiyi Zhang for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    upcase_unit, RtlCopySid, RtlLengthRequiredSid, STATUS_ACCESS_VIOLATION,
    STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS,
    UNICODE_STRING,
};
use crate::{crash, kernel32::memory::inaccessible, misc::bcrypt::Digest, types::NTSTATUS};

const STATUS_INVALID_SID: NTSTATUS = 0xc000_0078u32 as i32;
const STRIDE: usize = 16;
const FIELDS: usize = 12;
const MAX_SID_BYTES: usize = 68;

fn readable_copy(address: *const u8, buffer: &mut [u8]) -> bool {
    !address.is_null()
        && inaccessible(address as usize, buffer.len(), false).is_none()
        && crash::safe_read(address as u64, buffer)
}

fn writable(address: *mut u8, len: usize) -> bool {
    !address.is_null() && inaccessible(address as usize, len, true).is_none()
}

pub unsafe extern "win64" fn RtlCopySidAndAttributesArray(
    count: u32,
    source: *const u8,
    area_size: u32,
    destination: *mut u8,
    area: *mut u8,
    remaining_area: *mut *mut u8,
    remaining_size: *mut u32,
) -> NTSTATUS {
    if remaining_area.is_null()
        || remaining_size.is_null()
        || (count != 0 && (source.is_null() || destination.is_null()))
    {
        return STATUS_INVALID_PARAMETER;
    }
    if !writable(remaining_area.cast(), 8) || !writable(remaining_size.cast(), 4) {
        return STATUS_ACCESS_VIOLATION;
    }

    // The array has 16-byte stride, but only the pointer and DWORD are
    // defined. Stage one entry at a time so in-place array updates work
    // without reading padding or allocating based on an untrusted count.
    let mut used = 0u32;
    for index in 0..count as usize {
        let offset = index * STRIDE;
        let mut entry = [0; FIELDS];
        if !readable_copy(source.wrapping_add(offset), &mut entry) {
            return STATUS_ACCESS_VIOLATION;
        }
        let sid = usize::from_le_bytes(entry[..8].try_into().unwrap()) as *const u8;
        let mut copy = [0u8; MAX_SID_BYTES];
        if !readable_copy(sid, &mut copy[..2]) || copy[0] != 1 || copy[1] > 15 {
            return STATUS_INVALID_SID;
        }
        let length = RtlLengthRequiredSid(copy[1].into());
        // Completed records survive an undersized later SID. Neither
        // remaining-space output is published until every SID fits.
        if length > area_size - used {
            return STATUS_BUFFER_TOO_SMALL;
        }
        if !readable_copy(sid.wrapping_add(2), &mut copy[2..length as usize]) {
            return STATUS_INVALID_SID;
        }
        let target = area.wrapping_add(used as usize);
        let slot = destination.wrapping_add(offset);
        if !writable(target, length as usize) || !writable(slot, FIELDS) {
            return STATUS_ACCESS_VIOLATION;
        }
        let status = RtlCopySid(length, target, copy.as_ptr());
        if status != STATUS_SUCCESS {
            return status;
        }
        entry[..8].copy_from_slice(&(target as usize).to_le_bytes());
        std::ptr::copy_nonoverlapping(entry.as_ptr(), slot, FIELDS);
        // SID lengths are multiples of four. Do not round them up to the
        // pointer alignment of the separate SID_AND_ATTRIBUTES array.
        used += length;
    }
    remaining_area.write_unaligned(area.wrapping_add(used as usize));
    remaining_size.write_unaligned(area_size - used);
    STATUS_SUCCESS
}

const SERVICE_BYTES: usize = 32;
const GROUP_BYTES: usize = 44;
const CAPABILITY_BYTES: usize = 48;

// Capture exactly UNICODE_STRING.Length bytes. Match RtlUpcaseUnicodeString's
// single-WCHAR mapping, including embedded NULs and unpaired surrogates.
fn uppercase_name(name: *const UNICODE_STRING) -> Result<Vec<u8>, NTSTATUS> {
    let mut sizes = [0u8; 4];
    let mut pointer = [0u8; 8];
    let base = name.cast::<u8>();
    if !readable_copy(base, &mut sizes) || !readable_copy(base.wrapping_add(8), &mut pointer) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let length = u16::from_le_bytes([sizes[0], sizes[1]]);
    let maximum = u16::from_le_bytes([sizes[2], sizes[3]]);
    let text = usize::from_le_bytes(pointer) as *const u8;
    if length & 1 != 0 || length > maximum || (length != 0 && text.is_null()) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if length == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length as usize)
        .map_err(|_| STATUS_NO_MEMORY)?;
    bytes.resize(length as usize, 0);
    if !readable_copy(text, &mut bytes) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    for word in bytes.chunks_exact_mut(2) {
        let unit = u16::from_le_bytes([word[0], word[1]]);
        word.copy_from_slice(&upcase_unit(unit).to_le_bytes());
    }
    Ok(bytes)
}

fn named_sid<const N: usize>(authority: u8, rids: &[u32], hash: &[u8]) -> [u8; N] {
    let mut sid = [0u8; N];
    sid[0] = 1;
    sid[1] = (rids.len() + hash.len() / 4) as u8;
    sid[7] = authority;
    let mut offset = 8;
    for rid in rids {
        sid[offset..offset + 4].copy_from_slice(&rid.to_le_bytes());
        offset += 4;
    }
    sid[offset..offset + hash.len()].copy_from_slice(hash);
    sid
}

pub unsafe extern "win64" fn RtlCreateServiceSid(
    name: *const UNICODE_STRING,
    sid: *mut u8,
    length: *mut u32,
) -> NTSTATUS {
    if name.is_null() || length.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut capacity = [0u8; 4];
    if !readable_copy(length.cast(), &mut capacity) || !writable(length.cast(), 4) {
        return STATUS_ACCESS_VIOLATION;
    }
    if u32::from_le_bytes(capacity) < SERVICE_BYTES as u32 {
        length.write_unaligned(SERVICE_BYTES as u32);
        return STATUS_BUFFER_TOO_SMALL;
    }
    if sid.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !writable(sid, SERVICE_BYTES) {
        return STATUS_ACCESS_VIOLATION;
    }
    let text = match uppercase_name(name) {
        Ok(text) => text,
        Err(status) => return status,
    };
    let hash = Digest::Sha1.hash(&text);
    sid.cast::<[u8; SERVICE_BYTES]>()
        .write_unaligned(named_sid(5, &[80], &hash));
    length.write_unaligned(SERVICE_BYTES as u32);
    STATUS_SUCCESS
}

// The Windows 10 guest ABI has twelve fixed capability RIDs. The group
// always uses the hash. The full 48-byte output must still be initialized
// for a 16-byte legacy SID (phnt ntrtl.h, RtlDeriveCapabilitySidsFromName).
fn legacy_capability_rid(text: &[u8]) -> Option<u32> {
    const NAMES: [&str; 12] = [
        "INTERNETCLIENT",
        "INTERNETCLIENTSERVER",
        "PRIVATENETWORKCLIENTSERVER",
        "PICTURESLIBRARY",
        "VIDEOSLIBRARY",
        "MUSICLIBRARY",
        "DOCUMENTSLIBRARY",
        "ENTERPRISEAUTHENTICATION",
        "SHAREDUSERCERTIFICATES",
        "REMOVABLESTORAGE",
        "APPOINTMENTS",
        "CONTACTS",
    ];
    NAMES
        .iter()
        .position(|name| {
            name.len() * 2 == text.len()
                && name
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .eq(text.iter().copied())
        })
        .map(|index| (index + 1) as u32)
}

pub unsafe extern "win64" fn RtlDeriveCapabilitySidsFromName(
    name: *const UNICODE_STRING,
    group: *mut u8,
    capability: *mut u8,
) -> NTSTATUS {
    if name.is_null() || group.is_null() || capability.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !writable(group, GROUP_BYTES) || !writable(capability, CAPABILITY_BYTES) {
        return STATUS_ACCESS_VIOLATION;
    }
    let text = match uppercase_name(name) {
        Ok(text) => text,
        Err(status) => return status,
    };
    let hash = Digest::Sha256.hash(&text);
    let value = match legacy_capability_rid(&text) {
        Some(rid) => named_sid(15, &[3, rid], &[]),
        None => named_sid(15, &[3, 1024], &hash),
    };
    capability
        .cast::<[u8; CAPABILITY_BYTES]>()
        .write_unaligned(value);
    group
        .cast::<[u8; GROUP_BYTES]>()
        .write_unaligned(named_sid(5, &[32], &hash));
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe fn put_entry(slot: *mut u8, sid: *const u8, attributes: u32) {
        slot.cast::<*const u8>().write_unaligned(sid);
        slot.add(8).cast::<u32>().write_unaligned(attributes);
    }

    unsafe fn get_entry(slot: *const u8) -> (*mut u8, u32) {
        (
            slot.cast::<*mut u8>().read_unaligned(),
            slot.add(8).cast::<u32>().read_unaligned(),
        )
    }

    #[test]
    fn sid_exports_use_the_nt_buffer_signatures() {
        let function: unsafe extern "win64" fn(
            u32,
            *const u8,
            u32,
            *mut u8,
            *mut u8,
            *mut *mut u8,
            *mut u32,
        ) -> NTSTATUS = RtlCopySidAndAttributesArray;
        let service: unsafe extern "win64" fn(
            *const UNICODE_STRING,
            *mut u8,
            *mut u32,
        ) -> NTSTATUS = RtlCreateServiceSid;
        let capability: unsafe extern "win64" fn(
            *const UNICODE_STRING,
            *mut u8,
            *mut u8,
        ) -> NTSTATUS = RtlDeriveCapabilitySidsFromName;
        for (name, ptr) in [
            ("RtlCopySidAndAttributesArray", function as *const ()),
            ("RtlCreateServiceSid", service as *const ()),
            ("RtlDeriveCapabilitySidsFromName", capability as *const ()),
        ] {
            let direct = crate::ntdll::EXPORTS
                .iter()
                .find(|entry| entry.name == name)
                .unwrap();
            assert_eq!(direct.ptr.0, ptr);
            assert_eq!(crate::lookup("ntdll.dll", name), Some(ptr));
        }
    }

    #[test]
    fn unaligned_arrays_keep_exact_prefixes_and_only_commit_tail_on_success() {
        unsafe {
            let first = [1u8, 1, 0, 0, 0, 0, 0, 5, 3, 2, 1, 0];
            let second = [1u8, 2, 0, 0, 0, 0, 0, 5, 9, 0, 0, 0, 5, 6, 7, 8];
            let mut input = [0xc1u8; 34];
            let src = input.as_mut_ptr().add(1);
            put_entry(src, first.as_ptr(), 0x9c04_00a4);
            put_entry(src.add(16), second.as_ptr(), 0x0000_0010);
            for capacity in [0, 11, 12, 27, 28, 31] {
                let mut blob = [0x6au8; 33];
                let area = blob.as_mut_ptr().add(1);
                let mut output = [0xdeu8; 34];
                let dest = output.as_mut_ptr().add(1);
                let mut remainder = [0xbeu8; 14];
                let tail = remainder.as_mut_ptr().add(1).cast::<*mut u8>();
                let left = remainder.as_mut_ptr().add(9).cast::<u32>();
                let status = RtlCopySidAndAttributesArray(2, src, capacity, dest, area, tail, left);
                let copied = match capacity {
                    0..12 => 0,
                    12..28 => 12,
                    _ => 28,
                };
                if copied < 28 {
                    assert_eq!(status, STATUS_BUFFER_TOO_SMALL);
                    assert_eq!(remainder, [0xbe; 14]);
                    assert_eq!(&output[17..33], &[0xde; 16]);
                } else {
                    assert_eq!(status, STATUS_SUCCESS);
                    assert_eq!(tail.read_unaligned(), area.add(28));
                    assert_eq!(left.read_unaligned(), capacity - 28);
                    assert_eq!(get_entry(dest.add(16)), (area.add(12), 0x10));
                    assert_eq!(&blob[13..29], &second);
                }
                if copied == 0 {
                    assert_eq!(&output[1..17], &[0xde; 16]);
                } else {
                    assert_eq!(get_entry(dest), (area, 0x9c04_00a4));
                    assert_eq!(&blob[1..13], &first);
                }
                assert_eq!((remainder[0], remainder[13]), (0xbe, 0xbe));
                assert_eq!((output[0], output[33]), (0xde, 0xde));
                assert_eq!(&output[13..17], &[0xde; 4]);
                assert_eq!(&output[29..33], &[0xde; 4]);
                assert_eq!(blob[0], 0x6a);
                assert!(blob[copied + 1..].iter().all(|&b| b == 0x6a));
            }
        }
    }

    #[test]
    fn zero_count_and_in_place_array_support_maximum_length_sids() {
        unsafe {
            let mut area = [0x7au8; 69];
            let mut record = [0u8; 16];
            let mut input = [0x31u8; 69];
            input[1] = 1;
            input[2] = 15;
            let src = input.as_ptr().add(1);
            let target = area.as_mut_ptr().add(1);
            let slot = record.as_mut_ptr();
            let mut tail = null_mut();
            let mut left = 0;
            assert_eq!(
                RtlCopySidAndAttributesArray(
                    0,
                    null(),
                    68,
                    null_mut(),
                    target,
                    &mut tail,
                    &mut left
                ),
                STATUS_SUCCESS
            );
            assert_eq!((tail, left), (target, 68));
            put_entry(slot, src, u32::MAX);
            assert_eq!(
                RtlCopySidAndAttributesArray(1, slot, 68, slot, target, &mut tail, &mut left),
                STATUS_SUCCESS
            );
            assert_eq!((tail, left), (target.add(68), 0));
            assert_eq!(get_entry(slot), (target, u32::MAX));
            assert_eq!(&area[1..], &input[1..]);
        }
    }

    #[test]
    fn malformed_sid_and_inaccessible_output_are_rejected_without_publication() {
        unsafe {
            let mut sid = [1u8; 12];
            sid[1] = 16;
            let mut entry = [0u8; 16];
            let mut blob = [0xccu8; 68];
            let mut output = [0xa5u8; 16];
            let mut tail = null_mut();
            let mut size = 0x11;
            put_entry(entry.as_mut_ptr(), sid.as_ptr(), 11);
            let mut run = |src, dst, tail, left| {
                RtlCopySidAndAttributesArray(1, src, 68, dst, blob.as_mut_ptr(), tail, left)
            };
            assert_eq!(
                run(entry.as_ptr(), output.as_mut_ptr(), &mut tail, &mut size),
                STATUS_INVALID_SID
            );
            assert_eq!(
                run(null(), output.as_mut_ptr(), &mut tail, &mut size),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                run(entry.as_ptr(), output.as_mut_ptr(), null_mut(), &mut size),
                STATUS_INVALID_PARAMETER
            );
            let valid = [1u8; 12];
            put_entry(entry.as_mut_ptr(), valid.as_ptr(), 11);
            assert_eq!(
                run(
                    entry.as_ptr(),
                    std::ptr::dangling_mut(),
                    &mut tail,
                    &mut size
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(output, [0xa5; 16]);
            assert_eq!(blob, [0xcc; 68]);
            assert_eq!((tail, size), (null_mut(), 0x11));
        }
    }

    // Both the descriptor and its unterminated counted text are deliberately
    // misaligned. A suffix beyond Length must not participate in either hash.
    fn with_name(text: &str, check: impl FnOnce(*const UNICODE_STRING)) {
        let mut raw = vec![0xc1];
        raw.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let length = (raw.len() - 1) as u16;
        raw.extend_from_slice(&[b'X', 0]);
        let before = raw.clone();
        let mut header = [0xa5u8; 17];
        let us = header.as_mut_ptr().wrapping_add(1).cast::<UNICODE_STRING>();
        unsafe {
            us.write_unaligned(UNICODE_STRING {
                len: length,
                max: if length == 0 { 0 } else { length + 2 },
                buf: if length == 0 {
                    null_mut()
                } else {
                    raw.as_mut_ptr().add(1).cast()
                },
            });
        }
        check(us);
        assert_eq!(raw, before);
    }

    fn words(data: &[u8]) -> Vec<u32> {
        data.chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn service_name_size_probe_and_exact_case_folded_sid() {
        for (text, expected) in [
            (
                "TestService",
                [3892056402, 659729507, 4115993473, 1921682939, 1565901394],
            ),
            (
                "tESTsERVICE",
                [3892056402, 659729507, 4115993473, 1921682939, 1565901394],
            ),
            (
                "äBc\0y",
                [3147811461, 257173028, 440408324, 1934791902, 248210496],
            ),
            (
                "",
                [4003674586, 223046494, 4022293810, 2417516693, 151509167],
            ),
        ] {
            with_name(text, |name| unsafe {
                let mut length = [0xccu8; 6];
                let size = length.as_mut_ptr().add(1).cast::<u32>();
                let mut output = [0x91u8; 36];
                let sid = output.as_mut_ptr().add(1);
                size.write_unaligned(0);
                assert_eq!(
                    RtlCreateServiceSid(name, null_mut(), size),
                    STATUS_BUFFER_TOO_SMALL
                );
                assert_eq!(size.read_unaligned(), 32);
                size.write_unaligned(31);
                assert_eq!(
                    RtlCreateServiceSid(name, sid, size),
                    STATUS_BUFFER_TOO_SMALL
                );
                assert_eq!(size.read_unaligned(), 32);
                assert_eq!(output, [0x91; 36]);
                for cap in [32, 35] {
                    size.write_unaligned(cap);
                    assert_eq!(RtlCreateServiceSid(name, sid, size), STATUS_SUCCESS);
                    assert_eq!(length, [0xcc, 32, 0, 0, 0, 0xcc]);
                    assert_eq!(&output[..13], &[0x91, 1, 6, 0, 0, 0, 0, 0, 5, 80, 0, 0, 0]);
                    assert_eq!(words(&output[13..33]), expected);
                    assert_eq!(&output[33..], &[0x91; 3]);
                }
            });
        }
    }

    fn capability_pair(text: &str) -> ([u8; 44], [u8; 48]) {
        let mut group = [0x73u8; 46];
        let mut cap = [0x92u8; 50];
        with_name(text, |name| unsafe {
            assert_eq!(
                RtlDeriveCapabilitySidsFromName(
                    name,
                    group.as_mut_ptr().add(1),
                    cap.as_mut_ptr().add(1)
                ),
                STATUS_SUCCESS
            );
        });
        assert_eq!(
            (group[0], group[45], cap[0], cap[49]),
            (0x73, 0x73, 0x92, 0x92)
        );
        assert_eq!(&group[1..13], &[1, 9, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0]);
        (
            group[1..45].try_into().unwrap(),
            cap[1..49].try_into().unwrap(),
        )
    }

    #[test]
    fn capability_hashes_match_wine_counted_name_vectors() {
        let mixed = [
            0xddd798eb, 0x367bd9d0, 0x1c9e610a, 0x0c43dc7e, 0xe91d8625, 0x395e7cf8, 0xe6e7c3d2,
            0x2661e620,
        ];
        for (text, hash) in [
            (
                "",
                [
                    0x42c4b0e3, 0x141cfc98, 0xc8f4fb9a, 0x24b96f99, 0xe441ae27, 0x4c939b64,
                    0x1b9995a4, 0x55b85278,
                ],
            ),
            ("__AB", mixed),
            ("__ab", mixed),
            (
                "0123456789012345678901234567890123456789",
                [
                    0x3c45e3e6, 0xa598e751, 0x2eb11e4c, 0x04e073fd, 0xb7c331a3, 0x07b1214d,
                    0xd8dee260, 0xa0966ecf,
                ],
            ),
        ] {
            let (group, cap) = capability_pair(text);
            assert_eq!(
                &cap[..16],
                &[1, 10, 0, 0, 0, 0, 0, 15, 3, 0, 0, 0, 0, 4, 0, 0]
            );
            assert_eq!(words(&cap[16..]), hash);
            assert_eq!(&group[12..], &cap[16..]);
        }
    }

    #[test]
    fn all_twelve_legacy_names_keep_fixed_rids_and_hashed_groups() {
        let cases = [
            ("internetClient", 0xa5aeef55),
            ("internetClientServer", 0x126eec0c),
            ("privateNetworkClientServer", 0xcdbc8132),
            ("picturesLibrary", 0x53dcad47),
            ("videosLibrary", 0xeb82acc1),
            ("musicLibrary", 0xe6489cb9),
            ("documentsLibrary", 0xf3d1973b),
            ("enterpriseAuthentication", 0x4ac2468a),
            ("sharedUserCertificates", 0x7a793d8e),
            ("removableStorage", 0x66f00dfe),
            ("appointments", 0xbf204fc3),
            ("contacts", 0xeadc955c),
        ];
        for (i, (name, first_word)) in cases.into_iter().enumerate() {
            let (group, cap) = capability_pair(name);
            assert_eq!(words(&group[12..])[0], first_word);
            assert_eq!(
                &cap[..16],
                &[1, 2, 0, 0, 0, 0, 0, 15, 3, 0, 0, 0, i as u8 + 1, 0, 0, 0]
            );
            assert_eq!(&cap[16..], &[0; 32]);
            assert_eq!(capability_pair(&name.to_ascii_uppercase()), (group, cap));
        }
        // Only an exact legacy name selects the short SID. This guest
        // predates the separate Windows 11 isolatedWin32 prefix.
        for name in ["contacts\0", "contacts1", "isolatedWin32-contacts"] {
            let (group, cap) = capability_pair(name);
            assert_eq!(
                &cap[..16],
                &[1, 10, 0, 0, 0, 0, 0, 15, 3, 0, 0, 0, 0, 4, 0, 0]
            );
            assert_eq!(&group[12..], &cap[16..]);
        }
    }

    #[test]
    fn malformed_counted_names_and_inaccessible_destinations_do_not_publish() {
        unsafe {
            let mut group = [0x91; 44];
            let mut cap = [0x83; 48];
            let mut size = 40;
            let a = group.as_mut_ptr();
            let b = cap.as_mut_ptr();
            let mut bad = UNICODE_STRING {
                len: 2,
                max: 2,
                buf: null_mut(),
            };
            assert_eq!(
                RtlCreateServiceSid(null(), a, &mut size),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlCreateServiceSid(&bad, a, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlDeriveCapabilitySidsFromName(&bad, a, b),
                STATUS_INVALID_PARAMETER
            );
            bad.len = 1;
            bad.buf = std::ptr::dangling_mut();
            assert_eq!(
                RtlCreateServiceSid(&bad, a, &mut size),
                STATUS_INVALID_PARAMETER
            );
            bad.len = 4;
            assert_eq!(
                RtlDeriveCapabilitySidsFromName(&bad, a, b),
                STATUS_INVALID_PARAMETER
            );
            bad.len = 2;
            assert_eq!(
                RtlCreateServiceSid(&bad, a, &mut size),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                RtlDeriveCapabilitySidsFromName(&bad, a, b),
                STATUS_ACCESS_VIOLATION
            );
            bad.len = 0;
            assert_eq!(
                RtlDeriveCapabilitySidsFromName(&bad, null_mut(), b),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlDeriveCapabilitySidsFromName(&bad, a, std::ptr::dangling_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                RtlDeriveCapabilitySidsFromName(&bad, std::ptr::dangling_mut(), b),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(size, 40);
            assert_eq!(group, [0x91; 44]);
            assert_eq!(cap, [0x83; 48]);
        }
    }
}
