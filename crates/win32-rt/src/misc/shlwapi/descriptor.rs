//! SHLWAPI ordinal 475. Adapted from Wine 12.0-rc2
//! dlls/shlwapi/{ordinal.c,tests/ordinal.c}, Copyright 1997 Marcus Meissner,
//! 1998 Jürgen Schmied, 2001–2004 Jon Griffiths.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! This operation constructs an in-memory absolute security descriptor.
//! It never applies permissions to an object or changes a process token.

use crate::advapi32 as security;
use crate::kernel32::memory::{LocalAlloc, LocalFree};
use crate::misc::shell32::accessible;
use crate::types::*;
use std::ptr::null_mut;

// On Win64 the revision/control word is padded to the alignment of the
// owner, group, SACL and DACL pointers. All ACLs use an eight-byte header.
const ABSOLUTE_SIZE: usize = 40;
const ACL_HEADER: usize = 8;
const ACL_REVISION: u32 = 2;
const MIN_ACE_SIZE: usize = 8 + 12; // header and mask followed by a one-RID SID
const MAX_PAYLOAD: usize = u16::MAX as usize - ACL_HEADER;

#[derive(Clone, Copy)]
#[repr(C)]
struct Permission {
    authority: [u8; 6],
    group: u32,
    user: u32,
    kind: u32,
    inherit: BOOL,
    access: u32,
    inherit_flags: u32,
    inherit_access: u32,
}

const _: () = {
    assert!(std::mem::size_of::<Permission>() == 36);
    assert!(std::mem::offset_of!(Permission, group) == 8);
    assert!(std::mem::offset_of!(Permission, kind) == 16);
};

impl Permission {
    fn sid(self) -> Vec<u8> {
        if self.authority == [0; 6] && self.group == 0 && self.user == 0 {
            return security::token_user_sid();
        }
        let mut id = Vec::with_capacity(16);
        id.extend_from_slice(&[1, if self.user == 0 { 1 } else { 2 }]);
        id.extend_from_slice(&self.authority);
        id.extend_from_slice(&self.group.to_le_bytes());
        if self.user != 0 {
            id.extend_from_slice(&self.user.to_le_bytes());
        }
        id
    }

    fn append(self, entries: &mut Vec<u8>) -> Result<(), DWORD> {
        if self.kind > 1 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let sid = self.sid();
        let len = 8 + sid.len();
        let needed = len * if self.inherit == FALSE { 1 } else { 2 };
        if needed > MAX_PAYLOAD - entries.len() {
            return Err(err::ERROR_BAD_LENGTH);
        }
        // The shell preserves the complete low byte of the inheritance
        // mask, even for flags excluded by AddAccessDeniedAceEx. Build an
        // ordered ACE list for AddAce, as verified by Wine's 0xbe test.
        let mut push = |flags: u8, mask: u32| {
            entries.extend_from_slice(&[self.kind as u8, flags]);
            entries.extend_from_slice(&(len as u16).to_le_bytes());
            entries.extend_from_slice(&mask.to_le_bytes());
            entries.extend_from_slice(&sid);
        };
        push(0, self.access);
        if self.inherit != FALSE {
            push(self.inherit_flags as u8, self.inherit_access);
        }
        Ok(())
    }
}

unsafe fn ace_list(input: *const *const u8, count: i32) -> Result<Vec<u8>, DWORD> {
    if count <= 0 || count as usize > MAX_PAYLOAD / MIN_ACE_SIZE {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !accessible(input, count as usize, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let mut entries = Vec::with_capacity(count as usize * MIN_ACE_SIZE);
    for i in 0..count as usize {
        let ptr = input.add(i).read_unaligned().cast::<Permission>();
        if !accessible(ptr, 1, false) {
            return Err(err::ERROR_NOACCESS);
        }
        ptr.read_unaligned().append(&mut entries)?;
    }
    Ok(entries)
}

pub(super) unsafe extern "win64" fn GetShellSecurityDescriptor(
    input: *const *const u8,
    count: i32,
) -> *mut u8 {
    let entries = match ace_list(input, count) {
        Ok(entries) => entries,
        Err(code) => {
            crate::teb::set_last_error(code);
            return null_mut();
        }
    };
    let acl_bytes = ACL_HEADER + entries.len();
    let block = LocalAlloc(0, ABSOLUTE_SIZE + acl_bytes);
    if block.is_null() {
        return null_mut();
    }
    let sd = block.cast::<u8>();
    let acl = sd.add(ABSOLUTE_SIZE);
    if security::InitializeSecurityDescriptor(sd, 1) == FALSE
        || security::InitializeAcl(acl, acl_bytes as u32, ACL_REVISION) == FALSE
        || security::AddAce(
            acl,
            ACL_REVISION,
            u32::MAX,
            entries.as_ptr(),
            entries.len() as u32,
        ) == FALSE
        || security::SetSecurityDescriptorDacl(sd, TRUE, acl, FALSE) == FALSE
    {
        let saved = crate::teb::last_error();
        LocalFree(block);
        crate::teb::set_last_error(saved);
        return null_mut();
    }
    sd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_owns_acl_and_preserves_packed_ace_order_flags_and_sid_shapes() {
        let target: unsafe extern "win64" fn(*const *const u8, i32) -> *mut u8 =
            GetShellSecurityDescriptor;
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 475),
            Some(target as *const ())
        );
        assert_eq!(crate::lookup("shlwapi.dll", "#475"), None);
        assert_eq!(
            crate::lookup("shlwapi.dll", "GetShellSecurityDescriptor"),
            None
        );
        unsafe {
            let mut first = [0u8; 37];
            let mut second = [0u8; 37];
            let mut third = [0u8; 37];
            first[25..29].copy_from_slice(&0x1000_0000u32.to_le_bytes());
            second[6] = 1;
            second[17] = 1;
            second[21] = 1;
            second[25..29].copy_from_slice(&0x4000_0000u32.to_le_bytes());
            second[29..33].copy_from_slice(&0xdead_babeu32.to_le_bytes());
            second[33..37].copy_from_slice(&0x8000_0000u32.to_le_bytes());
            third[6] = 5;
            third[9] = 32;
            third[13..17].copy_from_slice(&545u32.to_le_bytes());
            third[25] = 1;
            let mut table = [0xadu8; 26];
            let entries = table.as_mut_ptr().add(1).cast::<*const u8>();
            for (i, row) in [&first, &second, &third].into_iter().enumerate() {
                entries.add(i).write_unaligned(row.as_ptr().add(1));
            }
            let sd = target(entries, 3);
            assert!(!sd.is_null());
            assert_eq!(security::IsValidSecurityDescriptor(sd), TRUE);
            let (mut control, mut revision) = (0, 0);
            assert_eq!(
                security::GetSecurityDescriptorControl(sd, &mut control, &mut revision),
                TRUE
            );
            assert_eq!((revision, control), (1, 4));
            let mut acl = null_mut();
            let (mut present, mut defaulted) = (FALSE, TRUE);
            assert_eq!(
                security::GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted),
                TRUE
            );
            assert_eq!((present, defaulted), (TRUE, FALSE));
            assert_eq!(acl, sd.add(ABSOLUTE_SIZE));
            assert_eq!(security::IsValidAcl(acl), TRUE);
            let mut info = [0u32; 3];
            assert_eq!(
                security::GetAclInformation(acl, info.as_mut_ptr().cast(), 12, 2),
                TRUE
            );
            assert_eq!((info[0], info[2]), (4, 0));
            let user = security::token_user_sid();
            let world = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
            let group = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0];
            for (i, (kind, flags, mask, sid)) in [
                (0, 0, 0x1000_0000u32, user.as_slice()),
                (1, 0, 0x4000_0000, &world),
                (1, 0xbe, 0x8000_0000, &world),
                (0, 0, 1, &group),
            ]
            .into_iter()
            .enumerate()
            {
                let mut ace = null_mut();
                assert_eq!(security::GetAce(acl, i as u32, &mut ace), TRUE);
                assert_eq!((ace.read(), ace.add(1).read()), (kind, flags));
                assert_eq!(ace.add(4).cast::<u32>().read_unaligned(), mask);
                assert_eq!(std::slice::from_raw_parts(ace.add(8), sid.len()), sid);
            }
            assert_eq!((table[0], table[25]), (0xad, 0xad));
            assert!(LocalFree(sd.cast()).is_null());
        }
    }

    #[test]
    fn descriptor_rejects_malformed_counts_addresses_and_unknown_ace_types() {
        unsafe {
            let call = GetShellSecurityDescriptor;
            let row = [0xff; 36];
            let invalid = 1usize as *const u8;
            for count in [-1, 0, 1, i32::MAX] {
                assert!(call(std::ptr::null(), count).is_null());
            }
            assert!(call(&invalid, 1).is_null());
            assert!(call(&row.as_ptr(), 1).is_null());
            assert!(call(&row.as_ptr(), i32::MAX).is_null());
            let mut inherited = [0u8; 36];
            inherited[20] = 1;
            let duplicate = vec![inherited.as_ptr(); 2000];
            assert!(call(duplicate.as_ptr(), duplicate.len() as i32).is_null());
        }
    }
}
