//! Caller-owned ACL and ACE buffers. These operations do not grant access,
//! change host permissions or attach a descriptor to any kernel object.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/sec.c, dlls/ntdll/tests/rtl.c,
//! dlls/advapi32/tests/security.c and include/{winnt,winternl}.h.
//! Copyright 1996-1998 Marcus Meissner, 2003 CodeWeavers Inc. (Ulrich
//! Czekalla), 2004 Mike McCormack, 2011 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Windows buffer contracts supplement Wine's stubs for object ACEs and
//! revision changes. See Microsoft Learn AddAccessAllowedObjectAce,
//! ACCESS_ALLOWED_OBJECT_ACE, AddAce, SetAclInformation and the prototypes
//! in System Informer's phnt/include/ntrtl.h. Windows NT uses BOOLEAN for
//! both audit selectors and UCHAR for the process trust label type. Wine
//! declares these as 32-bit values. The Win32 wrappers normalize their BOOLs
//! before invoking the NT handlers. RtlAddMandatoryAce follows the argument
//! order in Wine's include/winternl.h and dlls/kernelbase/security.c.

use super::{
    STATUS_ALLOTTED_SPACE_EXCEEDED, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_ACL,
    STATUS_INVALID_PARAMETER, STATUS_REVISION_MISMATCH, STATUS_SUCCESS,
};
use crate::{crash, kernel32::memory::inaccessible, types::NTSTATUS};
use std::ptr;

const STATUS_INVALID_SID: NTSTATUS = 0xc000_0078u32 as i32;
const ACL_HEADER: usize = 8;
const ACE_HEADER: usize = 4;
const ACL_REVISION_DS: u32 = 4;

fn read(addr: *const u8, bytes: &mut [u8]) -> bool {
    !addr.is_null()
        && inaccessible(addr as usize, bytes.len(), false).is_none()
        && crash::safe_read(addr as u64, bytes)
}

fn writable(addr: *mut u8, len: usize) -> bool {
    !addr.is_null() && inaccessible(addr as usize, len, true).is_none()
}

struct Header {
    revision: u8,
    size: usize,
    count: u16,
}

impl Header {
    fn read(acl: *const u8) -> Option<Self> {
        let mut h = [0; ACL_HEADER];
        read(acl, &mut h).then(|| Self {
            revision: h[0],
            size: u16::from_le_bytes([h[2], h[3]]) as usize,
            count: u16::from_le_bytes([h[4], h[5]]),
        })
    }
}

// Keep offsets into the original guest allocation. Do not read the unused
// tail, as the caller may have initialized only the header and live records.
struct Acl {
    header: Header,
    offsets: Vec<usize>,
    used: usize,
}

fn ace_size(bytes: &[u8]) -> Option<usize> {
    let len = u16::from_le_bytes([*bytes.get(2)?, *bytes.get(3)?]) as usize;
    (len >= ACE_HEADER && len % 4 == 0).then_some(len)
}

impl Acl {
    fn parse(acl: *const u8) -> Option<Self> {
        let header = Header::read(acl)?;
        if !(2..=4).contains(&header.revision)
            || ACL_HEADER + header.count as usize * ACE_HEADER > header.size
        {
            return None;
        }
        let mut offsets = Vec::with_capacity(header.count as usize);
        let mut used = ACL_HEADER;
        for _ in 0..header.count {
            let mut h = [0; ACE_HEADER];
            if used + ACE_HEADER > header.size || !read(acl.wrapping_add(used), &mut h) {
                return None;
            }
            offsets.push(used);
            used += ace_size(&h)?;
            if used > header.size {
                return None;
            }
        }
        Some(Self {
            header,
            offsets,
            used,
        })
    }

    // All bounds and source data are checked before changing a single byte.
    unsafe fn insert(
        &self,
        acl: *mut u8,
        revision: u32,
        index: u32,
        bytes: &[u8],
        count: u16,
    ) -> NTSTATUS {
        let Some(new_count) = self.header.count.checked_add(count) else {
            return STATUS_INVALID_PARAMETER;
        };
        if self.used + bytes.len() > self.header.size {
            return STATUS_ALLOTTED_SPACE_EXCEEDED;
        }
        if !writable(acl, self.used + bytes.len()) {
            return STATUS_INVALID_PARAMETER;
        }
        let at = self
            .offsets
            .get(index as usize)
            .copied()
            .unwrap_or(self.used);
        ptr::copy(acl.add(at), acl.add(at + bytes.len()), self.used - at);
        ptr::copy_nonoverlapping(bytes.as_ptr(), acl.add(at), bytes.len());
        acl.write(revision.max(self.header.revision as u32) as u8);
        acl.add(4).cast::<u16>().write_unaligned(new_count);
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn RtlCreateAcl(acl: *mut u8, size: u32, revision: u32) -> NTSTATUS {
    if !(2..=4).contains(&revision) || size > u16::MAX.into() {
        return STATUS_INVALID_PARAMETER;
    }
    if size < ACL_HEADER as u32 {
        return STATUS_BUFFER_TOO_SMALL;
    }
    if !writable(acl, ACL_HEADER) {
        return STATUS_INVALID_PARAMETER;
    }
    let [lo, hi] = (size as u16).to_le_bytes();
    acl.cast::<[u8; ACL_HEADER]>()
        .write_unaligned([revision as u8, 0, lo, hi, 0, 0, 0, 0]);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlValidAcl(acl: *const u8) -> u8 {
    Acl::parse(acl).is_some() as u8
}

// Wine's RtlFirstFreeAce tests distinguish a full ACL (one-past pointer),
// an overrun on the last step (success, null), and a missing header (false).
// A zero-size entry does not advance the cursor. Count bounds the walk.
pub unsafe extern "win64" fn RtlFirstFreeAce(acl: *const u8, out: *mut *mut u8) -> u8 {
    if !writable(out.cast(), size_of::<*mut u8>()) {
        return 0;
    }
    out.write_unaligned(ptr::null_mut());
    let Some(h) = Header::read(acl) else { return 0 };
    let mut used = ACL_HEADER;
    for _ in 0..h.count {
        let mut entry = [0; ACE_HEADER];
        if used + ACE_HEADER > h.size || !read(acl.wrapping_add(used), &mut entry) {
            return 0;
        }
        let n = u16::from_le_bytes([entry[2], entry[3]]) as usize;
        if n == 0 {
            break;
        }
        used += n;
    }
    if used <= h.size {
        out.write_unaligned(acl.wrapping_add(used).cast_mut());
    }
    1
}

pub unsafe extern "win64" fn RtlGetAce(acl: *const u8, index: u32, out: *mut *mut u8) -> NTSTATUS {
    let Some(data) = Acl::parse(acl) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(&at) = data.offsets.get(index as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !writable(out.cast(), size_of::<*mut u8>()) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(acl.wrapping_add(at).cast_mut());
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlDeleteAce(acl: *mut u8, index: u32) -> NTSTATUS {
    let Some(data) = Acl::parse(acl) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(&at) = data.offsets.get(index as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !writable(acl, data.used) {
        return STATUS_INVALID_PARAMETER;
    }
    let next = data
        .offsets
        .get(index as usize + 1)
        .copied()
        .unwrap_or(data.used);
    ptr::copy(acl.add(next), acl.add(at), data.used - next);
    acl.add(4)
        .cast::<u16>()
        .write_unaligned(data.header.count - 1);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlAddAce(
    acl: *mut u8,
    revision: u32,
    index: u32,
    list: *const u8,
    len: u32,
) -> NTSTATUS {
    let Some(data) = Acl::parse(acl) else {
        return STATUS_INVALID_PARAMETER;
    };
    if len == 0 || list.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if len as usize > data.header.size - data.used {
        return STATUS_BUFFER_TOO_SMALL;
    }
    // The incoming list can overlap the suffix moved by an insertion.
    let mut bytes = vec![0; len as usize];
    if !read(list, &mut bytes) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut rest = &bytes[..];
    let mut count = 0;
    while !rest.is_empty() {
        // Object and callback-object ACEs require a directory-service ACL.
        if matches!(rest[0], 5..=8 | 11 | 12 | 15 | 16) && revision != ACL_REVISION_DS {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(next) = ace_size(rest).and_then(|size| rest.get(size..)) else {
            return STATUS_INVALID_PARAMETER;
        };
        count += 1;
        rest = next;
    }
    // Windows accepts a larger raw revision here, including values that
    // make future validation fail (dlls/advapi32/tests/security.c).
    data.insert(acl, revision, index, &bytes, count)
}

pub unsafe extern "win64" fn RtlQueryInformationAcl(
    acl: *const u8,
    info: *mut u8,
    len: u32,
    class: u32,
) -> NTSTATUS {
    let Some(data) = Acl::parse(acl) else {
        return STATUS_INVALID_PARAMETER;
    };
    match class {
        1 if len >= 4 && writable(info, 4) => {
            info.cast::<u32>()
                .write_unaligned(data.header.revision.into());
        }
        2 if len >= 12 && writable(info, 12) => {
            info.cast::<[u32; 3]>().write_unaligned([
                data.header.count.into(),
                data.used as u32,
                (data.header.size - data.used) as u32,
            ]);
        }
        _ => return STATUS_INVALID_PARAMETER,
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlSetInformationAcl(
    acl: *mut u8,
    info: *const u8,
    len: u32,
    class: u32,
) -> NTSTATUS {
    let mut revision = [0; 4];
    if class != 1 || len < 4 || !read(info, &mut revision) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(data) = Acl::parse(acl) else {
        return STATUS_INVALID_ACL;
    };
    let revision = u32::from_le_bytes(revision);
    if revision < data.header.revision as u32 || revision > ACL_REVISION_DS || !writable(acl, 1) {
        return STATUS_INVALID_PARAMETER;
    }
    acl.write(revision as u8);
    STATUS_SUCCESS
}

// Optional GUIDs physically occupy space only when their presence bit is set.
// Snapshot all variable-sized inputs before an append, including aliased SIDs.
unsafe fn append(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    sid: *const u8,
    kind: u8,
    guids: Option<[*const u8; 2]>,
) -> NTSTATUS {
    let mut prefix = [0; 2];
    if !read(sid, &mut prefix) || prefix[0] != 1 || prefix[1] > 15 {
        return STATUS_INVALID_SID;
    }
    let sid_len = 8 + prefix[1] as usize * 4;
    if revision > ACL_REVISION_DS
        || (guids.is_some() && revision != ACL_REVISION_DS)
        || Header::read(acl).is_some_and(|h| h.revision > 4)
    {
        return STATUS_REVISION_MISMATCH;
    }
    let allowed = if matches!(kind, 2 | 7) { 0xdf } else { 0x1f };
    if flags & !allowed != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(data) = Acl::parse(acl) else {
        return STATUS_INVALID_ACL;
    };
    let mut bytes = [0; 12 + 32 + 68];
    bytes[0] = kind;
    bytes[1] = flags as u8;
    bytes[4..8].copy_from_slice(&mask.to_le_bytes());
    let mut used = 8;
    if let Some(ids) = guids {
        used += 4;
        for (i, guid) in ids.into_iter().enumerate() {
            if !guid.is_null() {
                if !read(guid, &mut bytes[used..used + 16]) {
                    return STATUS_INVALID_PARAMETER;
                }
                bytes[8] |= 1 << i;
                used += 16;
            }
        }
    }
    if !read(sid, &mut bytes[used..used + sid_len]) || bytes[used..used + 2] != prefix {
        return STATUS_INVALID_SID;
    }
    used += sid_len;
    bytes[2..4].copy_from_slice(&(used as u16).to_le_bytes());
    data.insert(acl, revision, u32::MAX, &bytes[..used], 1)
}

pub unsafe extern "win64" fn RtlAddAccessAllowedAce(
    acl: *mut u8,
    revision: u32,
    mask: u32,
    sid: *const u8,
) -> NTSTATUS {
    RtlAddAccessAllowedAceEx(acl, revision, 0, mask, sid)
}

pub unsafe extern "win64" fn RtlAddAccessAllowedAceEx(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    sid: *const u8,
) -> NTSTATUS {
    append(acl, revision, flags, mask, sid, 0, None)
}

pub unsafe extern "win64" fn RtlAddAccessDeniedAce(
    acl: *mut u8,
    revision: u32,
    mask: u32,
    sid: *const u8,
) -> NTSTATUS {
    RtlAddAccessDeniedAceEx(acl, revision, 0, mask, sid)
}

pub unsafe extern "win64" fn RtlAddAccessDeniedAceEx(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    sid: *const u8,
) -> NTSTATUS {
    append(acl, revision, flags, mask, sid, 1, None)
}

pub unsafe extern "win64" fn RtlAddAccessAllowedObjectAce(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    object: *const u8,
    inherited: *const u8,
    sid: *const u8,
) -> NTSTATUS {
    append(
        acl,
        revision,
        flags,
        mask,
        sid,
        5,
        Some([object, inherited]),
    )
}

pub unsafe extern "win64" fn RtlAddAccessDeniedObjectAce(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    object: *const u8,
    inherited: *const u8,
    sid: *const u8,
) -> NTSTATUS {
    append(
        acl,
        revision,
        flags,
        mask,
        sid,
        6,
        Some([object, inherited]),
    )
}

fn audit_flags(flags: u32, success: u8, failure: u8) -> u32 {
    flags | if success != 0 { 0x40 } else { 0 } | if failure != 0 { 0x80 } else { 0 }
}

pub unsafe extern "win64" fn RtlAddAuditAccessAce(
    acl: *mut u8,
    revision: u32,
    mask: u32,
    sid: *const u8,
    success: u8,
    failure: u8,
) -> NTSTATUS {
    RtlAddAuditAccessAceEx(acl, revision, 0, mask, sid, success, failure)
}

pub unsafe extern "win64" fn RtlAddAuditAccessAceEx(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    sid: *const u8,
    success: u8,
    failure: u8,
) -> NTSTATUS {
    append(
        acl,
        revision,
        audit_flags(flags, success, failure),
        mask,
        sid,
        2,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RtlAddAuditAccessObjectAce(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    object: *const u8,
    inherited: *const u8,
    sid: *const u8,
    success: u8,
    failure: u8,
) -> NTSTATUS {
    append(
        acl,
        revision,
        audit_flags(flags, success, failure),
        mask,
        sid,
        7,
        Some([object, inherited]),
    )
}

pub unsafe extern "win64" fn RtlAddMandatoryAce(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    policy: u32,
    kind: u32,
    sid: *const u8,
) -> NTSTATUS {
    if kind != 0x11 || policy & !7 != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    append(acl, revision, flags, policy, sid, kind as u8, None)
}

pub unsafe extern "win64" fn RtlAddProcessTrustLabelAce(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    sid: *const u8,
    kind: u8,
    mask: u32,
) -> NTSTATUS {
    if kind != 0x14 || mask & !0x00ff_ffff != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    append(acl, revision, flags, mask, sid, kind, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    const WORLD: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];

    #[test]
    fn acl_exports_have_the_nt_signatures() {
        type P = *mut u8;
        type R = *const u8;
        type O = *mut *mut u8;
        macro_rules! check {
            ($name:ident, ($($ty:ty),*) -> $result:ty) => {{
                let _: unsafe extern "win64" fn($($ty),*) -> $result = $name;
                let name = stringify!($name);
                let export = crate::ntdll::EXPORTS.iter().find(|e| e.name == name).unwrap();
                assert_eq!(crate::lookup("ntdll.dll", name), Some(export.ptr.0));
            }};
        }
        check!(RtlCreateAcl, (P, u32, u32) -> NTSTATUS);
        check!(RtlValidAcl, (R) -> u8);
        check!(RtlFirstFreeAce, (R, O) -> u8);
        check!(RtlGetAce, (R, u32, O) -> NTSTATUS);
        check!(RtlDeleteAce, (P, u32) -> NTSTATUS);
        check!(RtlAddAce, (P, u32, u32, R, u32) -> NTSTATUS);
        check!(RtlQueryInformationAcl, (R, P, u32, u32) -> NTSTATUS);
        check!(RtlSetInformationAcl, (P, R, u32, u32) -> NTSTATUS);
        check!(RtlAddAccessAllowedAce, (P, u32, u32, R) -> NTSTATUS);
        check!(RtlAddAccessDeniedAce, (P, u32, u32, R) -> NTSTATUS);
        check!(RtlAddAccessAllowedAceEx, (P, u32, u32, u32, R) -> NTSTATUS);
        check!(RtlAddAccessDeniedAceEx, (P, u32, u32, u32, R) -> NTSTATUS);
        check!(RtlAddAccessAllowedObjectAce, (P, u32, u32, u32, R, R, R) -> NTSTATUS);
        check!(RtlAddAccessDeniedObjectAce, (P, u32, u32, u32, R, R, R) -> NTSTATUS);
        check!(RtlAddAuditAccessAce, (P, u32, u32, R, u8, u8) -> NTSTATUS);
        check!(RtlAddAuditAccessAceEx, (P, u32, u32, u32, R, u8, u8) -> NTSTATUS);
        check!(RtlAddAuditAccessObjectAce, (P, u32, u32, u32, R, R, R, u8, u8) -> NTSTATUS);
        check!(RtlAddMandatoryAce, (P, u32, u32, u32, u32, R) -> NTSTATUS);
        check!(RtlAddProcessTrustLabelAce, (P, u32, u32, R, u8, u32) -> NTSTATUS);
    }

    #[test]
    fn free_cursor_distinguishes_full_short_and_zero_ace() {
        unsafe {
            let mut bytes = [0u8; 22];
            let acl = bytes.as_mut_ptr().add(1);
            let mut output = [0x66u8; 10];
            let slot = output.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(RtlCreateAcl(acl, 8, 2), STATUS_SUCCESS);
            assert_eq!(RtlFirstFreeAce(acl, slot), 1);
            assert_eq!(slot.read_unaligned(), acl.add(8));
            acl.add(2).cast::<u16>().write_unaligned(7);
            assert_eq!(RtlFirstFreeAce(acl, slot), 1);
            assert!(slot.read_unaligned().is_null());
            acl.add(4).cast::<u16>().write_unaligned(1);
            assert_eq!(RtlFirstFreeAce(acl, slot), 0);
            assert!(slot.read_unaligned().is_null());
            acl.add(2).cast::<u16>().write_unaligned(20);
            assert_eq!(RtlFirstFreeAce(acl, slot), 1);
            assert_eq!(slot.read_unaligned(), acl.add(8));
            // A cursor can visit this record. It cannot safely be inserted or deleted.
            assert_eq!(RtlValidAcl(acl), 0);
            assert_eq!(RtlDeleteAce(acl, 0), STATUS_INVALID_PARAMETER);
            assert_eq!(RtlValidAcl(null()), 0);
            assert_eq!(RtlValidAcl(1usize as *const u8), 0);
            assert_eq!(RtlFirstFreeAce(acl, null_mut()), 0);
            assert_eq!([output[0], output[9]], [0x66; 2]);
        }
    }

    #[test]
    fn raw_lists_are_checked_before_overlapping_insert_or_delete() {
        unsafe {
            let mut bytes = [0xa5; 90];
            let acl = bytes.as_mut_ptr().add(1);
            assert_eq!(RtlCreateAcl(acl, 88, 2), STATUS_SUCCESS);
            assert_eq!(
                RtlAddAccessAllowedAce(acl, 2, 1, WORLD.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlAddAccessDeniedAce(acl, 2, 2, WORLD.as_ptr()),
                STATUS_SUCCESS
            );
            let original = bytes;
            for invalid in [0, 3, 19, 21, 39] {
                assert_eq!(
                    RtlAddAce(acl, 3, 0, acl.add(8), invalid),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(bytes, original);
            }
            let zero_length = [0; 4];
            assert_eq!(
                RtlAddAce(acl, 3, 0, zero_length.as_ptr(), 4),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(bytes, original);
            assert_eq!(RtlAddAce(acl, 3, 1, acl.add(8), 40), STATUS_SUCCESS);
            assert_eq!(&bytes[9..29], &original[9..29]);
            assert_eq!(&bytes[29..69], &original[9..49]);
            assert_eq!(&bytes[69..89], &original[29..49]);
            assert_eq!([bytes[1], bytes[5]], [3, 4]);
            let full = bytes;
            assert_eq!(
                RtlAddAce(acl, 3, 0, acl.add(8), 20),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(
                RtlAddAuditAccessAce(acl, 3, 2, WORLD.as_ptr(), 1, 0),
                STATUS_ALLOTTED_SPACE_EXCEEDED
            );
            assert_eq!(bytes, full);
            let mut addr = null_mut();
            assert_eq!(RtlGetAce(acl, 3, &mut addr), STATUS_SUCCESS);
            assert_eq!(addr, acl.add(68));
            assert_eq!(RtlDeleteAce(acl, 1), STATUS_SUCCESS);
            assert_eq!(&bytes[29..69], &full[49..89]);
            let mut info = [0x77u8; 14];
            assert_eq!(
                RtlQueryInformationAcl(acl, info.as_mut_ptr().add(1), 12, 2),
                0
            );
            assert_eq!(
                info.as_ptr().add(1).cast::<[u32; 3]>().read_unaligned(),
                [3, 68, 20]
            );
            assert_eq!([info[0], info[13]], [0x77; 2]);
            assert_eq!([bytes[0], bytes[89]], [0xa5; 2]);
        }
    }

    #[test]
    fn object_presence_bits_determine_guid_and_sid_offsets() {
        unsafe {
            let a = [0x22u8; 17];
            let b = [0x44u8; 17];
            for present in 0..4u8 {
                let mut bytes = [0xf0u8; 80];
                let acl = bytes.as_mut_ptr().add(1);
                assert_eq!(RtlCreateAcl(acl, 78, 2), STATUS_SUCCESS);
                let object = if present & 1 != 0 {
                    a.as_ptr().add(1)
                } else {
                    null()
                };
                let inherited = if present & 2 != 0 {
                    b.as_ptr().add(1)
                } else {
                    null()
                };
                assert_eq!(
                    RtlAddAuditAccessObjectAce(
                        acl,
                        3,
                        1,
                        5,
                        object,
                        inherited,
                        WORLD.as_ptr(),
                        0,
                        1
                    ),
                    STATUS_REVISION_MISMATCH
                );
                assert_eq!(
                    RtlAddAuditAccessObjectAce(
                        acl,
                        4,
                        1,
                        5,
                        object,
                        inherited,
                        WORLD.as_ptr(),
                        0,
                        1
                    ),
                    STATUS_SUCCESS
                );
                let size = 24 + 16 * present.count_ones() as usize;
                assert_eq!(bytes[1], 4);
                assert_eq!(
                    &bytes[9..21],
                    &[7, 0x81, size as u8, 0, 5, 0, 0, 0, present, 0, 0, 0]
                );
                if present & 1 != 0 {
                    assert_eq!(&bytes[21..37], &a[1..]);
                }
                if present & 2 != 0 {
                    assert_eq!(&bytes[size - 19..size - 3], &b[1..]);
                }
                assert_eq!(&bytes[size - 3..size + 9], &WORLD);
                assert_eq!(bytes[size + 9], 0xf0);
                let mut copy = [0u8; 80];
                assert_eq!(RtlCreateAcl(copy.as_mut_ptr(), 80, 2), 0);
                assert_eq!(
                    RtlAddAce(copy.as_mut_ptr(), 2, 0, acl.add(8), size as u32),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(copy[4], 0);
            }
        }
    }

    #[test]
    fn trust_and_label_masks_and_raw_revision_validation() {
        unsafe {
            let mut bytes = [0xcdu8; 72];
            let acl = bytes.as_mut_ptr().add(1);
            let sid = WORLD.as_ptr();
            assert_eq!(RtlCreateAcl(acl, 70, 2), STATUS_SUCCESS);
            let before = bytes;
            assert_eq!(
                RtlAddAccessAllowedAce(acl, 2, 0, null()),
                STATUS_INVALID_SID
            );
            assert_eq!(
                RtlAddAccessDeniedAceEx(acl, 2, 0x40, 0, sid),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlAddMandatoryAce(acl, 2, 0, 8, 0x11, sid),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlAddProcessTrustLabelAce(acl, 2, 0, sid, 0x14, 1 << 24),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlAddProcessTrustLabelAce(acl, 2, 0, sid, 0x11, 7),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(bytes, before);
            assert_eq!(
                RtlAddProcessTrustLabelAce(acl, 2, 0, sid, 0x14, 0x321),
                STATUS_SUCCESS
            );
            assert_eq!(&bytes[9..17], &[0x14, 0, 20, 0, 0x21, 3, 0, 0]);
            assert_eq!(RtlAddMandatoryAce(acl, 2, 0, 1, 0x11, sid), STATUS_SUCCESS);
            assert_eq!(&bytes[29..37], &[0x11, 0, 20, 0, 1, 0, 0, 0]);
            assert_eq!(
                RtlSetInformationAcl(acl, 4u32.to_le_bytes().as_ptr(), 4, 1),
                0
            );
            assert_eq!(
                RtlSetInformationAcl(acl, 2u32.to_le_bytes().as_ptr(), 4, 1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlAddAce(acl, 5, u32::MAX, acl.add(8), 20), 0);
            assert_eq!(bytes[1], 5);
            assert_eq!(RtlValidAcl(acl), 0);
            assert_eq!(
                RtlAddAce(acl, 2, 0, acl.add(8), 20),
                STATUS_INVALID_PARAMETER
            );
        }
    }
}
