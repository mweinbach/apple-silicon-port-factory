//! Guest user paths and read-only access checks. ABI and result conventions
//! adapted from Wine 12.0-rc2 dlls/ntdll/{reg,unix/security}.c, error.h and
//! include/winternl.h. Copyright 1999 Juergen Schmied, 2000 Alexandre Julliard,
//! 2005 Ivan Leo Puoti and Laurent Pinchart, 1996-1998 Marcus Meissner,
//! 2003 CodeWeavers Inc. (Ulrich Czekalla).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    RtlConvertSidToUnicodeString, RtlCreateUnicodeString, STATUS_ACCESS_DENIED,
    STATUS_ACCESS_VIOLATION, STATUS_ALLOTTED_SPACE_EXCEEDED, STATUS_BAD_DESCRIPTOR_FORMAT,
    STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_ACL, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_INVALID_SECURITY_DESCR, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_PRIVILEGE_NOT_HELD, STATUS_REVISION_MISMATCH,
    STATUS_SUCCESS, STATUS_UNKNOWN_REVISION, STATUS_UNSUCCESSFUL, UNICODE_STRING,
};
use crate::kernel32::memory::inaccessible;
use crate::types::{HANDLE, NTSTATUS};
use crate::{advapi32, teb};

/// Translate the guest descriptor and registry helpers' Win32 results.
/// Errors outside this domain must never be returned as NT success codes.
pub(super) fn ntstatus(code: u32) -> NTSTATUS {
    match code {
        0 => STATUS_SUCCESS,
        2 => STATUS_OBJECT_NAME_NOT_FOUND,
        5 => STATUS_ACCESS_DENIED,
        6 => STATUS_INVALID_HANDLE,
        8 | 14 => STATUS_NO_MEMORY,
        50 => STATUS_NOT_SUPPORTED,
        87 => STATUS_INVALID_PARAMETER,
        122 => STATUS_BUFFER_TOO_SMALL,
        998 => STATUS_ACCESS_VIOLATION,
        1008 => 0xc000_007cu32 as i32, // STATUS_NO_TOKEN
        1305 => STATUS_UNKNOWN_REVISION,
        1306 => STATUS_REVISION_MISMATCH,
        1307 => 0xc000_005au32 as i32, // STATUS_INVALID_OWNER
        1308 => 0xc000_005bu32 as i32, // STATUS_INVALID_PRIMARY_GROUP
        1309 => 0xc000_005cu32 as i32, // STATUS_NO_IMPERSONATION_TOKEN
        1314 => STATUS_PRIVILEGE_NOT_HELD,
        1336 => STATUS_INVALID_ACL,
        1337 => 0xc000_0078u32 as i32, // STATUS_INVALID_SID
        1338 => STATUS_INVALID_SECURITY_DESCR,
        1344 => STATUS_ALLOTTED_SPACE_EXCEEDED,
        1346 => 0xc000_00a5u32 as i32, // STATUS_BAD_IMPERSONATION_LEVEL
        1360 => 0xc000_00e6u32 as i32, // STATUS_GENERIC_NOT_MAPPED
        1361 => STATUS_BAD_DESCRIPTOR_FORMAT,
        _ => STATUS_UNSUCCESSFUL,
    }
}

/// The guest token model gives the effective user one SID. Derive the NT
/// path from the same bytes as TokenUser. Return an independently owned
/// process-heap string releasable with RtlFreeUnicodeString.
pub unsafe extern "win64" fn RtlFormatCurrentUserKeyPath(path: *mut UNICODE_STRING) -> NTSTATUS {
    if path.is_null() || inaccessible(path as usize, size_of::<UNICODE_STRING>(), true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    let user = advapi32::token_user_sid();
    // Covers the prefix, a SID with 15 decimal DWORD subauthorities,
    // its identifier authority and the terminator.
    let mut data = [0u16; 224];
    let mut first = 0;
    for unit in "\\Registry\\User\\".encode_utf16() {
        data[first] = unit;
        first += 1;
    }
    let mut suffix = UNICODE_STRING {
        len: 0,
        max: ((data.len() - first) * 2) as u16,
        buf: data.as_mut_ptr().add(first),
    };
    let status = RtlConvertSidToUnicodeString(&mut suffix, user.as_ptr(), 0);
    if status != 0 {
        return status;
    }
    if RtlCreateUnicodeString(path, data.as_ptr()) == 0 {
        return STATUS_NO_MEMORY;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlOpenCurrentUser(access: u32, out: *mut HANDLE) -> NTSTATUS {
    if out.is_null() || inaccessible(out as usize, size_of::<HANDLE>(), true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    // Open the actual guest user's hive and bypass pre-defined key overrides.
    let last = teb::last_error();
    let result = advapi32::RegOpenCurrentUser(access, out);
    teb::set_last_error(last);
    ntstatus(result)
}

/// Match the caller's privilege set against the existing guest token.
/// NtPrivilegeCheck writes a one-byte BOOLEAN, even on Win64.
pub unsafe extern "win64" fn NtPrivilegeCheck(
    token: HANDLE,
    required: *mut u8,
    result: *mut u8,
) -> NTSTATUS {
    if required.is_null() || result.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    match advapi32::privilege_check(token, required, result, false) {
        Ok(()) => STATUS_SUCCESS,
        Err(code) => ntstatus(code),
    }
}

/// The function's NTSTATUS describes the check. The last out parameter
/// independently reports whether the requested access was granted. Nothing
/// is installed on the thread and the caller's token is read only.
pub unsafe extern "win64" fn NtAccessCheck(
    descriptor: *const u8,
    token: HANDLE,
    desired: u32,
    mapping: *const u8,
    privileges: *mut u8,
    length: *mut u32,
    granted: *mut u32,
    decision: *mut NTSTATUS,
) -> NTSTATUS {
    if privileges.is_null() || length.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    match advapi32::access_check(
        descriptor, token, desired, mapping, privileges, length, granted, decision,
    ) {
        Ok(result) => {
            // This guest evaluator consumes no privileges. The native
            // interface returns the size of a minimum PRIVILEGE_SET.
            length.write_unaligned(20);
            decision.write_unaligned(ntstatus(result));
            STATUS_SUCCESS
        }
        Err(code) => ntstatus(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use crate::ntdll::{
        ntstatus_to_win32, NtClose, RtlAddAccessAllowedAce, RtlCreateAcl,
        RtlCreateSecurityDescriptor, RtlFreeUnicodeString, RtlSetDaclSecurityDescriptor,
        RtlSetGroupSecurityDescriptor, RtlSetOwnerSecurityDescriptor,
    };
    use std::ptr::{null_mut, read_unaligned};

    #[test]
    fn guest_user_path_and_root_are_owned_and_releasable() {
        unsafe {
            let _: unsafe extern "win64" fn(*mut UNICODE_STRING) -> NTSTATUS =
                RtlFormatCurrentUserKeyPath;
            let _: unsafe extern "win64" fn(u32, *mut HANDLE) -> NTSTATUS = RtlOpenCurrentUser;
            for name in ["RtlFormatCurrentUserKeyPath", "RtlOpenCurrentUser"] {
                let e = crate::ntdll::EXPORTS
                    .iter()
                    .find(|e| e.name == name)
                    .unwrap();
                assert_eq!(crate::lookup("ntdll.dll", name), Some(e.ptr.0));
            }
            let mut bytes = [0xadu8; 18];
            let path = bytes.as_mut_ptr().add(1).cast::<UNICODE_STRING>();
            assert_eq!(RtlFormatCurrentUserKeyPath(path), 0);
            let p = path.read_unaligned();
            assert_eq!(p.max, p.len + 2);
            let name = std::slice::from_raw_parts(p.buf, p.len as usize / 2);
            let expected = format!(
                "\\Registry\\User\\S-1-5-{}",
                read_unaligned(advapi32::token_user_sid().as_ptr().add(8).cast::<u32>())
            );
            assert_eq!(String::from_utf16(name).unwrap(), expected);
            assert_eq!(p.buf.add(name.len()).read_unaligned(), 0);
            RtlFreeUnicodeString(path);
            assert!(path.read_unaligned().buf.is_null());
            assert_eq!([bytes[0], bytes[17]], [0xad; 2]);
            assert_eq!(
                RtlFormatCurrentUserKeyPath(null_mut()),
                STATUS_ACCESS_VIOLATION
            );

            let out = bytes.as_mut_ptr().add(1).cast::<HANDLE>();
            let last = teb::last_error();
            assert_eq!(RtlOpenCurrentUser(0x20019, out), 0);
            assert_eq!(teb::last_error(), last);
            let key = out.read_unaligned();
            assert!(!key.is_null() && key as usize != 0x80000001);
            assert_eq!(advapi32::RegCloseKey(key), 0);
            assert_eq!(
                RtlOpenCurrentUser(0x20019, 1usize as _),
                STATUS_ACCESS_VIOLATION
            );
        }
    }

    #[test]
    fn privilege_checks_report_one_byte_and_use_only_matching_luids() {
        let mut data = [0xadu8; 34];
        let mut result = [0xacu8; 3];
        unsafe {
            let mut primary = null_mut();
            assert_ne!(
                advapi32::OpenProcessToken(CURRENT_PROCESS, 8, &mut primary),
                0
            );
            let required = data.as_mut_ptr().add(1);
            let decision = result.as_mut_ptr().add(1);
            required.cast::<u32>().write_unaligned(2);
            required.add(8).cast::<u64>().write_unaligned(23);
            required.add(16).cast::<u32>().write_unaligned(2);
            required
                .add(20)
                .cast::<u64>()
                .write_unaligned(23 | (1u64 << 32));
            required.add(28).cast::<u32>().write_unaligned(3);
            let last = teb::last_error();
            assert_eq!(
                NtPrivilegeCheck(primary, required, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            for (all, expected) in [(0, 1), (1, 0)] {
                required.add(4).cast::<u32>().write_unaligned(all);
                assert_eq!(NtPrivilegeCheck(primary, required, decision), 0);
                assert_eq!(result, [0xac, expected, 0xac]);
                assert_eq!(required.add(16).cast::<u32>().read_unaligned(), 0x8000_0002);
                assert_eq!(required.add(28).cast::<u32>().read_unaligned(), 3);
            }
            assert_eq!([data[0], data[33]], [0xad; 2]);
            assert_eq!(teb::last_error(), last);
            assert_eq!(NtClose(primary), 0);
        }
    }

    #[test]
    fn access_check_returns_an_nt_decision_independent_of_call_status() {
        unsafe {
            let mut primary = null_mut();
            let mut token = null_mut();
            assert_ne!(
                advapi32::OpenProcessToken(CURRENT_PROCESS, 0x0a, &mut primary),
                0
            );
            // This duplicate is used only as the input to read-only checks.
            assert_ne!(advapi32::DuplicateToken(primary, 1, &mut token), 0);
            let mut raw = [0u8; 42];
            let mut acl = [0u8; 66];
            let sd = raw.as_mut_ptr().add(1);
            let dacl = acl.as_mut_ptr().add(1);
            let user = advapi32::token_user_sid();
            assert_eq!(RtlCreateSecurityDescriptor(sd, 1), 0);
            assert_eq!(RtlSetOwnerSecurityDescriptor(sd, user.as_ptr(), 0), 0);
            assert_eq!(RtlSetGroupSecurityDescriptor(sd, user.as_ptr(), 0), 0);
            assert_eq!(RtlCreateAcl(dacl, 64, 2), 0);
            assert_eq!(RtlAddAccessAllowedAce(dacl, 2, 1, user.as_ptr()), 0);
            assert_eq!(RtlSetDaclSecurityDescriptor(sd, 1, dacl, 0), 0);
            let map = [1u32, 2, 4, 7];
            let mut buffer = [0xacu8; 48];
            let privs = buffer.as_mut_ptr().add(1);
            let len = privs.add(32).cast::<u32>();
            let granted = privs.add(36).cast::<u32>();
            let decision = privs.add(40).cast::<NTSTATUS>();
            let check = |h, bits, out| {
                NtAccessCheck(
                    sd,
                    h,
                    bits,
                    map.as_ptr().cast(),
                    out,
                    len,
                    granted,
                    decision,
                )
            };
            let last = teb::last_error();
            len.write_unaligned(32);
            assert_eq!(check(token, 1, null_mut()), STATUS_ACCESS_VIOLATION);
            assert_eq!(check(primary, 1, privs), ntstatus(1309));
            assert_eq!(check(token, 0x8000_0000, privs), ntstatus(1360));
            len.write_unaligned(19);
            assert_eq!(check(token, 1, privs), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(len.read_unaligned(), 20);
            assert_eq!(granted.read_unaligned(), 0xacac_acac);
            assert_eq!(decision.read_unaligned() as u32, 0xacac_acac);
            for (bits, access, result) in [(1, 1, 0), (2, 0, STATUS_ACCESS_DENIED)] {
                len.write_unaligned(32);
                assert_eq!(check(token, bits, privs), 0);
                assert_eq!(len.read_unaligned(), 20);
                assert_eq!(granted.read_unaligned(), access);
                assert_eq!(decision.read_unaligned(), result);
                assert_eq!(privs.cast::<u32>().read_unaligned(), 0);
                assert_eq!(buffer[0], 0xac);
                assert_eq!(buffer[5..33], [0xac; 28]);
                assert_eq!(buffer[45..], [0xac; 3]);
            }
            assert_eq!(teb::last_error(), last);
            assert_eq!(NtClose(token), 0);
            assert_eq!(NtClose(primary), 0);
        }
        for error in [1008, 1307, 1308, 1309, 1314, 1337, 1338, 1346, 1360] {
            assert_eq!(ntstatus_to_win32(ntstatus(error) as u32), error);
        }
    }
}
