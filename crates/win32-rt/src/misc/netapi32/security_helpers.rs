//! Guest-local, rights-enforcing NetAPI security and privilege helpers.
//!
//! Factual Win64 ABI corroborated against historical OpenNT internal headers
//! (`secobj.h`, `netlib.h`, `netlibnt.h`), MinGW-w64 `lib32/netapi32.def`
//! (`NetpGetFileSecurity@16`, `NetpSetFileSecurity@12`, `NetpAccessCheck@12`,
//! `NetpCreateSecurityObject@24`, `NetpGetPrivilege@8`, `NetpReleasePrivilege@0`),
//! `lib-common/netapi32.def`, and Wine 12 `dlls/netapi32/netapi32.spec`.
//!
//! Security limits:
//! - File security queries/updates operate only on guest-local metadata in
//!   `advapi32::GetFileSecurityW` / `SetFileSecurityW`; host permissions, ACLs,
//!   and ownership are never modified.
//! - `NetpCreateSecurityObject` delegates to `RtlNewSecurityObject` with the
//!   current process token so owner validation, SACL privilege checks, and
//!   generic mask mapping are enforced without bypass; descriptors are freed
//!   with `NetpDeleteSecurityObject` (`RtlDeleteSecurityObject`).
//! - `NetpAccessCheck` requires an active thread impersonation token (never
//!   falls back to the process token) and evaluates the DACL via `NtAccessCheck`.
//! - `NetpGetPrivilege` / `NetpReleasePrivilege` only enable privileges already
//!   present on the effective guest token and roll back atomically on failure;
//!   they never synthesize privileges or bypass restricted/anonymous tokens.

use super::*;
use crate::handles::{CURRENT_PROCESS, CURRENT_THREAD};
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use crate::ntdll::{
    self, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};
use std::cell::RefCell;
use std::ptr::{null, null_mut};

const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;
const SYSTEM_AUDIT_ACE_TYPE: u8 = 2;
const SUCCESSFUL_ACCESS_ACE_FLAG: u8 = 0x40;
const FAILED_ACCESS_ACE_FLAG: u8 = 0x80;
const ACL_REVISION: u32 = 2;
const SID_REVISION: u8 = 1;
const SID_MAX_SUB_AUTHORITIES: u8 = 15;
const MAX_ACE_DATA_ENTRIES: usize = 4096;
const MAX_PRIVILEGE_REQUESTS: usize = 64;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
const SECURITY_IMPERSONATION: u32 = 2;
const STATUS_INVALID_SID: NTSTATUS = 0xC000_0078u32 as i32;
const STATUS_NO_TOKEN: NTSTATUS = 0xC000_007Cu32 as i32;
const STATUS_ALLOTTED_SPACE_EXCEEDED: NTSTATUS = 0xC000_0099u32 as i32;

/// OpenNT `secobj.h` `ACE_DATA` Win64 layout (`PSID *Sid` at offset 8).
#[repr(C)]
#[derive(Clone, Copy)]
struct AceData {
    ace_type: u8,
    inherit_flags: u8,
    ace_flags: u8,
    _pad: u8,
    mask: u32,
    sid: *const *const u8,
}

const _: () = {
    assert!(std::mem::size_of::<AceData>() == 16);
    assert!(std::mem::offset_of!(AceData, ace_type) == 0);
    assert!(std::mem::offset_of!(AceData, inherit_flags) == 1);
    assert!(std::mem::offset_of!(AceData, ace_flags) == 2);
    assert!(std::mem::offset_of!(AceData, mask) == 4);
    assert!(std::mem::offset_of!(AceData, sid) == 8);
};

struct PrivilegeFrame {
    privileges: crate::advapi32::TemporaryPrivileges,
    installed_self: bool,
}

thread_local! {
    static PRIVILEGE_FRAMES: RefCell<Vec<PrivilegeFrame>> = const { RefCell::new(Vec::new()) };
}

unsafe fn read_guest_array<const N: usize>(ptr: *const u8) -> Result<[u8; N], NTSTATUS> {
    if ptr.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !guest_io_accessible(ptr as usize, N, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut buf = [0u8; N];
    read_guest_io_bytes(ptr, &mut buf).map_err(|_| STATUS_ACCESS_VIOLATION)?;
    Ok(buf)
}

unsafe fn read_guest_sid(ptr: *const u8) -> Result<Vec<u8>, NTSTATUS> {
    if ptr.is_null() {
        return Err(STATUS_INVALID_SID);
    }
    let header = read_guest_array::<8>(ptr)?;
    let revision = header[0];
    let sub_count = header[1];
    if revision != SID_REVISION || sub_count > SID_MAX_SUB_AUTHORITIES {
        return Err(STATUS_INVALID_SID);
    }
    let len = 8 + (sub_count as usize) * 4;
    if !guest_io_accessible(ptr as usize, len, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut sid = vec![0u8; len];
    read_guest_io_bytes(ptr, &mut sid).map_err(|_| STATUS_ACCESS_VIOLATION)?;
    Ok(sid)
}

unsafe fn read_generic_mapping(ptr: *const u8) -> Result<[u32; 4], NTSTATUS> {
    let raw = read_guest_array::<16>(ptr)?;
    Ok([
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
        u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
        u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
        u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
    ])
}

fn acl_byte_len<'a>(sids: impl Iterator<Item = &'a [u8]>) -> Result<usize, NTSTATUS> {
    let mut total: usize = 8;
    for sid in sids {
        total = total
            .checked_add(8)
            .and_then(|n| n.checked_add(sid.len()))
            .ok_or(STATUS_ALLOTTED_SPACE_EXCEEDED)?;
        if total > u16::MAX as usize {
            return Err(STATUS_ALLOTTED_SPACE_EXCEEDED);
        }
    }
    Ok(total)
}

// ---------------------------------------------------------------------------
// File security helpers (OpenNT netlib.h / filesec.c)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetpGetFileSecurity(
    lp_file_name: LPCWSTR,
    requested_information: DWORD,
    p_security_descriptor: *mut LPVOID,
    pn_length: *mut DWORD,
) -> DWORD {
    if p_security_descriptor.is_null() || pn_length.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !guest_io_accessible(p_security_descriptor as usize, 8, true)
        || !guest_io_accessible(pn_length as usize, 4, true)
    {
        return ERROR_NOACCESS;
    }
    p_security_descriptor.write_unaligned(null_mut());
    pn_length.write_unaligned(0);
    if lp_file_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let saved_err = crate::teb::last_error();
    let mut needed: DWORD = 0;
    let ok = crate::advapi32::GetFileSecurityW(
        lp_file_name,
        requested_information,
        null_mut(),
        0,
        &mut needed,
    );
    if ok == 0 {
        let err = crate::teb::last_error();
        if err != ERROR_INSUFFICIENT_BUFFER {
            crate::teb::set_last_error(saved_err);
            return err;
        }
    }
    if needed == 0 {
        crate::teb::set_last_error(saved_err);
        return ERROR_GEN_FAILURE;
    }

    let mut buf: LPVOID = null_mut();
    let alloc_rc = NetApiBufferAllocate(needed, &mut buf);
    if alloc_rc != NERR_SUCCESS {
        crate::teb::set_last_error(saved_err);
        return alloc_rc;
    }

    let mut written: DWORD = 0;
    let ok = crate::advapi32::GetFileSecurityW(
        lp_file_name,
        requested_information,
        buf.cast(),
        needed,
        &mut written,
    );
    if ok == 0 {
        let err = crate::teb::last_error();
        let _ = NetApiBufferFree(buf);
        crate::teb::set_last_error(saved_err);
        return err;
    }

    crate::teb::set_last_error(saved_err);
    p_security_descriptor.write_unaligned(buf);
    pn_length.write_unaligned(written);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetpSetFileSecurity(
    lp_file_name: LPCWSTR,
    security_information: DWORD,
    p_security_descriptor: LPVOID,
) -> DWORD {
    if lp_file_name.is_null() || p_security_descriptor.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let saved_err = crate::teb::last_error();
    let ok = crate::advapi32::SetFileSecurityW(
        lp_file_name,
        security_information,
        p_security_descriptor.cast(),
    );
    let rc = if ok != 0 {
        NERR_SUCCESS
    } else {
        crate::teb::last_error()
    };
    crate::teb::set_last_error(saved_err);
    rc
}

// ---------------------------------------------------------------------------
// Private security object creation & access check (OpenNT secobj.h / secobj.c)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetpCreateSecurityObject(
    ace_data: *const u8,
    ace_count: DWORD,
    owner_sid: *const u8,
    group_sid: *const u8,
    generic_mapping: *const u8,
    new_descriptor: *mut *mut u8,
) -> NTSTATUS {
    if new_descriptor.is_null() || generic_mapping.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !guest_io_accessible(new_descriptor as usize, 8, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let map = match read_generic_mapping(generic_mapping) {
        Ok(m) => m,
        Err(st) => return st,
    };

    let count = ace_count as usize;
    if count > MAX_ACE_DATA_ENTRIES || (count > 0 && ace_data.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    if count > 0 && !guest_io_accessible(ace_data as usize, count * 16, false) {
        return STATUS_ACCESS_VIOLATION;
    }

    let owner = if owner_sid.is_null() {
        None
    } else {
        match read_guest_sid(owner_sid) {
            Ok(s) => Some(s),
            Err(st) => return st,
        }
    };
    let group = if group_sid.is_null() {
        None
    } else {
        match read_guest_sid(group_sid) {
            Ok(s) => Some(s),
            Err(st) => return st,
        }
    };

    let mut dacl_aces: Vec<(u8, u8, u32, Vec<u8>)> = Vec::new();
    let mut sacl_aces: Vec<(u8, u8, u32, Vec<u8>)> = Vec::new();

    for i in 0..count {
        let raw = match read_guest_array::<16>(ace_data.wrapping_add(i * 16)) {
            Ok(b) => b,
            Err(st) => return st,
        };
        let entry = (raw.as_ptr() as *const AceData).read_unaligned();
        let ace_type = entry.ace_type;
        let inherit_flags = entry.inherit_flags;
        let ace_flags = entry.ace_flags;
        let mask = entry.mask;
        let sid_slot = entry.sid.cast::<u8>();

        if !matches!(
            ace_type,
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_DENIED_ACE_TYPE | SYSTEM_AUDIT_ACE_TYPE
        ) {
            return STATUS_INVALID_PARAMETER;
        }
        let sid_ptr_bytes = match read_guest_array::<8>(sid_slot) {
            Ok(b) => b,
            Err(st) => return st,
        };
        let sid_ptr = usize::from_le_bytes(sid_ptr_bytes) as *const u8;
        let sid = match read_guest_sid(sid_ptr) {
            Ok(s) => s,
            Err(st) => return st,
        };

        if ace_type == SYSTEM_AUDIT_ACE_TYPE {
            sacl_aces.push((inherit_flags, ace_flags, mask, sid));
        } else {
            dacl_aces.push((ace_type, inherit_flags | ace_flags, mask, sid));
        }
    }

    let mut creator_sd = [0u8; 40];
    let st = ntdll::RtlCreateSecurityDescriptor(creator_sd.as_mut_ptr(), 1);
    if st != STATUS_SUCCESS {
        return st;
    }
    if let Some(ref sid) = owner {
        let st = ntdll::RtlSetOwnerSecurityDescriptor(creator_sd.as_mut_ptr(), sid.as_ptr(), 0);
        if st != STATUS_SUCCESS {
            return st;
        }
    }
    if let Some(ref sid) = group {
        let st = ntdll::RtlSetGroupSecurityDescriptor(creator_sd.as_mut_ptr(), sid.as_ptr(), 0);
        if st != STATUS_SUCCESS {
            return st;
        }
    }

    let mut dacl_buf = Vec::new();
    if !dacl_aces.is_empty() {
        let dacl_size = match acl_byte_len(dacl_aces.iter().map(|(_, _, _, s)| s.as_slice())) {
            Ok(n) => n,
            Err(st) => return st,
        };
        dacl_buf.resize(dacl_size, 0);
        let st = ntdll::RtlCreateAcl(dacl_buf.as_mut_ptr(), dacl_size as u32, ACL_REVISION);
        if st != STATUS_SUCCESS {
            return st;
        }
        for (ace_type, flags, mask, sid) in &dacl_aces {
            let st = if *ace_type == ACCESS_ALLOWED_ACE_TYPE {
                ntdll::RtlAddAccessAllowedAceEx(
                    dacl_buf.as_mut_ptr(),
                    ACL_REVISION,
                    *flags as u32,
                    *mask,
                    sid.as_ptr(),
                )
            } else {
                ntdll::RtlAddAccessDeniedAceEx(
                    dacl_buf.as_mut_ptr(),
                    ACL_REVISION,
                    *flags as u32,
                    *mask,
                    sid.as_ptr(),
                )
            };
            if st != STATUS_SUCCESS {
                return st;
            }
        }
        let st = ntdll::RtlSetDaclSecurityDescriptor(
            creator_sd.as_mut_ptr(),
            1,
            dacl_buf.as_ptr(),
            0,
        );
        if st != STATUS_SUCCESS {
            return st;
        }
    }

    let mut sacl_buf = Vec::new();
    if !sacl_aces.is_empty() {
        let sacl_size = match acl_byte_len(sacl_aces.iter().map(|(_, _, _, s)| s.as_slice())) {
            Ok(n) => n,
            Err(st) => return st,
        };
        sacl_buf.resize(sacl_size, 0);
        let st = ntdll::RtlCreateAcl(sacl_buf.as_mut_ptr(), sacl_size as u32, ACL_REVISION);
        if st != STATUS_SUCCESS {
            return st;
        }
        for (inherit_flags, ace_flags, mask, sid) in &sacl_aces {
            let success = u8::from(ace_flags & SUCCESSFUL_ACCESS_ACE_FLAG != 0);
            let failure = u8::from(ace_flags & FAILED_ACCESS_ACE_FLAG != 0);
            let extra = (inherit_flags
                | (ace_flags & !(SUCCESSFUL_ACCESS_ACE_FLAG | FAILED_ACCESS_ACE_FLAG)))
                as u32;
            let st = ntdll::RtlAddAuditAccessAceEx(
                sacl_buf.as_mut_ptr(),
                ACL_REVISION,
                extra,
                *mask,
                sid.as_ptr(),
                success,
                failure,
            );
            if st != STATUS_SUCCESS {
                return st;
            }
        }
        let st = ntdll::RtlSetSaclSecurityDescriptor(
            creator_sd.as_mut_ptr(),
            1,
            sacl_buf.as_ptr(),
            0,
        );
        if st != STATUS_SUCCESS {
            return st;
        }
    }

    let mut token: HANDLE = null_mut();
    let st = ntdll::NtOpenProcessToken(CURRENT_PROCESS, TOKEN_QUERY, &mut token);
    if st != STATUS_SUCCESS {
        return st;
    }
    let st = ntdll::RtlNewSecurityObject(
        null(),
        creator_sd.as_ptr(),
        new_descriptor,
        0,
        token,
        map.as_ptr().cast(),
    );
    let _ = ntdll::NtClose(token);
    st
}

pub unsafe extern "win64" fn NetpAccessCheck(
    security_descriptor: *const u8,
    desired_access: DWORD,
    generic_mapping: *const u8,
) -> DWORD {
    if security_descriptor.is_null() || generic_mapping.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let map = match read_generic_mapping(generic_mapping) {
        Ok(m) => m,
        Err(st) => return NetpNtStatusToApiStatus(st),
    };

    let mut token: HANDLE = null_mut();
    let st = ntdll::NtOpenThreadToken(CURRENT_THREAD, TOKEN_QUERY, 1, &mut token);
    if st != STATUS_SUCCESS {
        return NetpNtStatusToApiStatus(st);
    }

    let mut mapped_access = desired_access;
    ntdll::RtlMapGenericMask(&mut mapped_access, map.as_ptr());

    let mut privileges = [0u8; 20];
    let mut priv_len = privileges.len() as u32;
    let mut granted: u32 = 0;
    let mut access_status: NTSTATUS = STATUS_ACCESS_DENIED;
    let st = ntdll::NtAccessCheck(
        security_descriptor,
        token,
        mapped_access,
        map.as_ptr().cast(),
        privileges.as_mut_ptr(),
        &mut priv_len,
        &mut granted,
        &mut access_status,
    );
    let _ = ntdll::NtClose(token);
    if st != STATUS_SUCCESS {
        return NetpNtStatusToApiStatus(st);
    }
    if access_status != STATUS_SUCCESS {
        return NetpNtStatusToApiStatus(access_status);
    }
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Thread privilege acquisition / release (OpenNT netlibnt.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetpGetPrivilege(
    num_privileges: DWORD,
    pul_privileges: *const DWORD,
) -> DWORD {
    let count = num_privileges as usize;
    if count == 0 || count > MAX_PRIVILEGE_REQUESTS || pul_privileges.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let byte_len = count * 4;
    if !guest_io_accessible(pul_privileges as usize, byte_len, false) {
        return ERROR_NOACCESS;
    }
    let mut raw = vec![0u8; byte_len];
    if read_guest_io_bytes(pul_privileges.cast(), &mut raw).is_err() {
        return ERROR_NOACCESS;
    }

    let mut token: HANDLE = null_mut();
    let mut installed_self = false;
    let open_st = ntdll::NtOpenThreadToken(
        CURRENT_THREAD,
        TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
        0,
        &mut token,
    );
    match open_st {
        STATUS_SUCCESS => {}
        STATUS_NO_TOKEN => {
            let imp_st = ntdll::RtlImpersonateSelf(SECURITY_IMPERSONATION);
            if imp_st != STATUS_SUCCESS {
                return NetpNtStatusToApiStatus(imp_st);
            }
            let reopen_st = ntdll::NtOpenThreadToken(
                CURRENT_THREAD,
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                0,
                &mut token,
            );
            if reopen_st != STATUS_SUCCESS {
                let _ = crate::advapi32::RevertToSelf();
                return NetpNtStatusToApiStatus(reopen_st);
            }
            installed_self = true;
        }
        other => return NetpNtStatusToApiStatus(other),
    }

    let requests: Vec<_> = raw.chunks_exact(4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    let result = crate::advapi32::TemporaryPrivileges::enable(token, &requests);
    let _ = ntdll::NtClose(token);
    let privileges = match result {
        Ok(grant) => grant,
        Err(error) => {
            if installed_self {
                crate::advapi32::RevertToSelf();
            }
            return error;
        }
    };
    let frame = PrivilegeFrame { privileges, installed_self };
    PRIVILEGE_FRAMES.with(|frames| frames.borrow_mut().push(frame));
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetpReleasePrivilege() -> DWORD {
    let frame = PRIVILEGE_FRAMES.with(|frames| frames.borrow_mut().pop());
    if let Some(frame) = frame {
        if frame.installed_self {
            frame.privileges.revert_if_current();
        }
    }
    NERR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32;
    use crate::strings::to_wide_z;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const SE_CHANGE_NOTIFY_PRIVILEGE: u32 = 23;
    const SE_BACKUP_PRIVILEGE: u32 = 17;
    const SE_SECURITY_PRIVILEGE: u32 = 8;
    const ERROR_NO_TOKEN: u32 = 1008;
    const ERROR_NOT_ALL_ASSIGNED: u32 = 1300;
    const ERROR_INVALID_OWNER: u32 = 1307;
    const ERROR_CANT_OPEN_ANONYMOUS: u32 = 1347;
    const STATUS_INVALID_OWNER: NTSTATUS = 0xC000_005Au32 as i32;
    const STATUS_PRIVILEGE_NOT_HELD: NTSTATUS = 0xC000_0061u32 as i32;

    const WORLD_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    const ADMIN_SID: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0];
    const USERS_SID: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 2, 0, 0];
    const MAPPING: [u32; 4] = [0x0002_0001, 0x0002_0002, 0x0002_0004, 0x000f_0007];

    fn make_ace_bytes(ace_type: u8, inherit: u8, flags: u8, mask: u32, sid_slot: *const *const u8) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0] = ace_type;
        out[1] = inherit;
        out[2] = flags;
        out[4..8].copy_from_slice(&mask.to_le_bytes());
        out[8..16].copy_from_slice(&(sid_slot as usize).to_le_bytes());
        out
    }

    #[test]
    fn file_security_helpers_roundtrip_guest_local_and_enforce_rights() {
        let dir = std::env::temp_dir().join(format!("netp-file-sec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\NetFileSec", &dir);
        let target = dir.join("sample.dat");
        std::fs::write(&target, b"guest-data").unwrap();
        let host_before = target.metadata().unwrap().permissions();
        let path = to_wide_z(r"Q:\NetFileSec\sample.dat");
        let missing = to_wide_z(r"Q:\NetFileSec\missing.dat");

        unsafe {
            crate::teb::set_last_error(0x4142);

            // Negative: null pointers, missing file, SACL without privilege.
            let mut sd_raw = [0x55u8; 10];
            let mut len_raw = [0x66u8; 6];
            let sd_out = sd_raw.as_mut_ptr().add(1).cast::<LPVOID>();
            let len_out = len_raw.as_mut_ptr().add(1).cast::<DWORD>();
            assert_eq!(
                NetpGetFileSecurity(path.as_ptr(), 7, null_mut(), len_out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpGetFileSecurity(path.as_ptr(), 7, sd_out, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpGetFileSecurity(null(), 7, sd_out, len_out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpGetFileSecurity(missing.as_ptr(), 7, sd_out, len_out),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                NetpGetFileSecurity(path.as_ptr(), 8, sd_out, len_out),
                ERROR_PRIVILEGE_NOT_HELD
            );
            assert_eq!(sd_raw[0], 0x55);
            assert_eq!(sd_raw[9], 0x55);
            assert_eq!(len_raw[0], 0x66);
            assert_eq!(len_raw[5], 0x66);

            // Positive: unaligned output slots return a valid self-relative SD.
            assert_eq!(
                NetpGetFileSecurity(path.as_ptr(), 7, sd_out, len_out),
                NERR_SUCCESS
            );
            let sd_ptr = sd_out.read_unaligned();
            let sd_len = len_out.read_unaligned();
            assert!(!sd_ptr.is_null() && sd_len >= 20);
            assert_eq!(sd_raw[0], 0x55);
            assert_eq!(sd_raw[9], 0x55);
            assert_eq!(len_raw[0], 0x66);
            assert_eq!(len_raw[5], 0x66);
            assert_eq!(crate::teb::last_error(), 0x4142);

            // Build a custom DACL-only SD and apply via NetpSetFileSecurity at an odd address.
            let mut abs = [0u8; 40];
            let acl = [2u8, 0, 8, 0, 0, 0, 0, 0];
            assert_eq!(ntdll::RtlCreateSecurityDescriptor(abs.as_mut_ptr(), 1), 0);
            assert_eq!(
                ntdll::RtlSetDaclSecurityDescriptor(abs.as_mut_ptr(), 1, acl.as_ptr(), 0),
                0
            );
            let mut rel_len = 0u32;
            let _ = ntdll::RtlAbsoluteToSelfRelativeSD(abs.as_ptr(), null_mut(), &mut rel_len);
            let mut rel = vec![0x77u8; rel_len as usize + 2];
            assert_eq!(
                ntdll::RtlAbsoluteToSelfRelativeSD(
                    abs.as_ptr(),
                    rel.as_mut_ptr().add(1),
                    &mut rel_len
                ),
                0
            );
            assert_eq!(
                NetpSetFileSecurity(path.as_ptr(), 4, rel.as_mut_ptr().add(1).cast()),
                NERR_SUCCESS
            );
            assert_eq!(NetApiBufferFree(sd_ptr), NERR_SUCCESS);

            // Read back DACL and verify the empty ACL stuck without modifying host file mode.
            assert_eq!(
                NetpGetFileSecurity(path.as_ptr(), 4, sd_out, len_out),
                NERR_SUCCESS
            );
            let updated_sd = sd_out.read_unaligned();
            let updated_len = len_out.read_unaligned();
            assert!(!updated_sd.is_null() && updated_len == 28);
            assert_eq!(NetApiBufferFree(updated_sd), NERR_SUCCESS);
            assert_eq!(target.metadata().unwrap().permissions(), host_before);

            // Negative NetpSetFileSecurity: foreign owner, SACL, null SD, missing file.
            let mut foreign_sd = [0u8; 40];
            assert_eq!(
                ntdll::RtlCreateSecurityDescriptor(foreign_sd.as_mut_ptr(), 1),
                0
            );
            assert_eq!(
                ntdll::RtlSetOwnerSecurityDescriptor(
                    foreign_sd.as_mut_ptr(),
                    ADMIN_SID.as_ptr(),
                    0
                ),
                0
            );
            assert_eq!(
                NetpSetFileSecurity(path.as_ptr(), 1, foreign_sd.as_mut_ptr().cast()),
                ERROR_INVALID_OWNER
            );
            assert_eq!(
                NetpSetFileSecurity(path.as_ptr(), 8, foreign_sd.as_mut_ptr().cast()),
                ERROR_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                NetpSetFileSecurity(path.as_ptr(), 4, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpSetFileSecurity(missing.as_ptr(), 4, rel.as_mut_ptr().add(1).cast()),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(crate::teb::last_error(), 0x4142);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn security_object_creation_and_access_check_enforce_dacl_and_impersonation() {
        unsafe {
            let _ = advapi32::RevertToSelf();
            let user_sid = advapi32::token_user_sid();
            let user_ptr: *const u8 = user_sid.as_ptr();
            let world_ptr: *const u8 = WORLD_SID.as_ptr();

            // Pack two ACE_DATA entries at an unaligned offset: deny WRITE to World, allow READ to User.
            let mut ace_buf = [0xabu8; 1 + 32 + 1];
            let deny = make_ace_bytes(ACCESS_DENIED_ACE_TYPE, 0, 0, GENERIC_WRITE, &world_ptr);
            let allow = make_ace_bytes(ACCESS_ALLOWED_ACE_TYPE, 0, 0, GENERIC_READ, &user_ptr);
            ace_buf[1..17].copy_from_slice(&deny);
            ace_buf[17..33].copy_from_slice(&allow);

            let mut map_raw = [0xccu8; 18];
            for (i, w) in MAPPING.iter().enumerate() {
                map_raw[1 + i * 4..1 + (i + 1) * 4].copy_from_slice(&w.to_le_bytes());
            }
            let mut out_raw = [0xeeu8; 10];
            let out_slot = out_raw.as_mut_ptr().add(1).cast::<*mut u8>();

            // Negative: foreign owner rejected, SACL audit ACE rejected without SeSecurityPrivilege.
            assert_eq!(
                NetpCreateSecurityObject(
                    ace_buf.as_ptr().add(1),
                    2,
                    ADMIN_SID.as_ptr(),
                    USERS_SID.as_ptr(),
                    map_raw.as_ptr().add(1),
                    out_slot,
                ),
                STATUS_INVALID_OWNER
            );
            assert_eq!(out_raw, [0xee; 10]);

            let audit = make_ace_bytes(
                SYSTEM_AUDIT_ACE_TYPE,
                0,
                SUCCESSFUL_ACCESS_ACE_FLAG,
                GENERIC_READ,
                &world_ptr,
            );
            assert_eq!(
                NetpCreateSecurityObject(
                    audit.as_ptr(),
                    1,
                    user_sid.as_ptr(),
                    USERS_SID.as_ptr(),
                    map_raw.as_ptr().add(1),
                    out_slot,
                ),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(out_raw, [0xee; 10]);

            // Positive: create object with valid owner/group and unaligned ACE_DATA + mapping + output.
            assert_eq!(
                NetpCreateSecurityObject(
                    ace_buf.as_ptr().add(1),
                    2,
                    user_sid.as_ptr(),
                    USERS_SID.as_ptr(),
                    map_raw.as_ptr().add(1),
                    out_slot,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(out_raw[0], 0xee);
            assert_eq!(out_raw[9], 0xee);
            let sd = out_slot.read_unaligned();
            assert!(!sd.is_null());

            // Without a thread impersonation token, NetpAccessCheck must fail with ERROR_NO_TOKEN.
            assert_eq!(
                NetpAccessCheck(sd, GENERIC_READ, map_raw.as_ptr().add(1)),
                ERROR_NO_TOKEN
            );

            // With self-impersonation: READ is granted, WRITE and ALL are denied.
            assert_ne!(advapi32::ImpersonateSelf(SECURITY_IMPERSONATION), 0);
            assert_eq!(
                NetpAccessCheck(sd, GENERIC_READ, map_raw.as_ptr().add(1)),
                NERR_SUCCESS
            );
            assert_eq!(
                NetpAccessCheck(sd, GENERIC_WRITE, map_raw.as_ptr().add(1)),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                NetpAccessCheck(sd, GENERIC_ALL, map_raw.as_ptr().add(1)),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                NetpAccessCheck(null(), GENERIC_READ, map_raw.as_ptr().add(1)),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpAccessCheck(sd, GENERIC_READ, null()),
                ERROR_INVALID_PARAMETER
            );

            // Anonymous impersonation cannot be opened for access checks.
            assert_ne!(advapi32::ImpersonateAnonymousToken(CURRENT_THREAD), 0);
            assert_eq!(
                NetpAccessCheck(sd, GENERIC_READ, map_raw.as_ptr().add(1)),
                ERROR_CANT_OPEN_ANONYMOUS
            );
            assert_ne!(advapi32::RevertToSelf(), 0);

            // Free via NetpDeleteSecurityObject (RtlDeleteSecurityObject).
            assert_eq!(NetpDeleteSecurityObject(out_slot), STATUS_SUCCESS);
        }
    }

    #[test]
    fn privilege_helpers_enforce_token_rights_and_restore_state() {
        unsafe {
            let _ = advapi32::RevertToSelf();
            PRIVILEGE_FRAMES.with(|f| f.borrow_mut().clear());

            // Invalid arguments.
            assert_eq!(NetpGetPrivilege(0, null()), ERROR_INVALID_PARAMETER);
            assert_eq!(NetpGetPrivilege(1, null()), ERROR_INVALID_PARAMETER);

            // Unheld privilege is denied and leaves no stray impersonation token.
            let mut raw = [0x33u8; 6];
            raw[1..5].copy_from_slice(&SE_BACKUP_PRIVILEGE.to_le_bytes());
            assert_eq!(
                NetpGetPrivilege(1, raw.as_ptr().add(1).cast()),
                ERROR_NOT_ALL_ASSIGNED
            );
            let mut tok: HANDLE = null_mut();
            assert_eq!(
                ntdll::NtOpenThreadToken(CURRENT_THREAD, TOKEN_QUERY, 1, &mut tok),
                STATUS_NO_TOKEN
            );

            // Held privilege (SeChangeNotifyPrivilege = 23) succeeds and installs impersonation.
            raw[1..5].copy_from_slice(&SE_CHANGE_NOTIFY_PRIVILEGE.to_le_bytes());
            assert_eq!(
                NetpGetPrivilege(1, raw.as_ptr().add(1).cast()),
                NERR_SUCCESS
            );
            assert_eq!(
                ntdll::NtOpenThreadToken(CURRENT_THREAD, TOKEN_QUERY, 1, &mut tok),
                STATUS_SUCCESS
            );
            let _ = ntdll::NtClose(tok);

            // Release reverts self-impersonation cleanly; a second release is a no-op.
            assert_eq!(NetpReleasePrivilege(), NERR_SUCCESS);
            assert_eq!(
                ntdll::NtOpenThreadToken(CURRENT_THREAD, TOKEN_QUERY, 1, &mut tok),
                STATUS_NO_TOKEN
            );
            assert_eq!(NetpReleasePrivilege(), NERR_SUCCESS);

            // Existing impersonation token with privilege 23 disabled: NetpGetPrivilege enables it
            // only for that token, atomic failure on mixed [23, 8] leaves it disabled, and release
            // disables it again without dropping the caller's impersonation token.
            assert_ne!(advapi32::ImpersonateSelf(SECURITY_IMPERSONATION), 0);
            assert_eq!(
                ntdll::NtOpenThreadToken(
                    CURRENT_THREAD,
                    TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                    0,
                    &mut tok
                ),
                STATUS_SUCCESS
            );
            let disable_req: [u32; 4] = [1, SE_CHANGE_NOTIFY_PRIVILEGE, 0, 0];
            assert_eq!(
                ntdll::NtAdjustPrivilegesToken(
                    tok,
                    0,
                    disable_req.as_ptr().cast(),
                    0,
                    null_mut(),
                    null_mut()
                ),
                STATUS_SUCCESS
            );

            let mixed = [SE_CHANGE_NOTIFY_PRIVILEGE, SE_SECURITY_PRIVILEGE];
            assert_eq!(
                NetpGetPrivilege(2, mixed.as_ptr()),
                ERROR_NOT_ALL_ASSIGNED
            );
            let mut priv_set = [1u32, 1, SE_CHANGE_NOTIFY_PRIVILEGE, 0, 0];
            let mut held: u8 = 1;
            assert_eq!(
                ntdll::NtPrivilegeCheck(tok, priv_set.as_mut_ptr().cast(), &mut held),
                STATUS_SUCCESS
            );
            assert_eq!(held, 0);

            assert_eq!(
                NetpGetPrivilege(1, raw.as_ptr().add(1).cast()),
                NERR_SUCCESS
            );
            priv_set[4] = 0;
            assert_eq!(
                ntdll::NtPrivilegeCheck(tok, priv_set.as_mut_ptr().cast(), &mut held),
                STATUS_SUCCESS
            );
            assert_eq!(held, 1);

            // Switching impersonation must not redirect the restore to the new token.
            assert_ne!(advapi32::ImpersonateSelf(SECURITY_IMPERSONATION), 0);
            assert_eq!(NetpReleasePrivilege(), NERR_SUCCESS);
            priv_set[4] = 0;
            assert_eq!(
                ntdll::NtPrivilegeCheck(tok, priv_set.as_mut_ptr().cast(), &mut held),
                STATUS_SUCCESS
            );
            assert_eq!(held, 0);
            let _ = ntdll::NtClose(tok);
            assert_eq!(ntdll::NtOpenThreadToken(CURRENT_THREAD, TOKEN_QUERY, 1, &mut tok), STATUS_SUCCESS);
            assert_eq!(ntdll::NtPrivilegeCheck(tok, priv_set.as_mut_ptr().cast(), &mut held), STATUS_SUCCESS);
            assert_eq!(held, 1);
            let _ = ntdll::NtClose(tok);

            // Restricted token without privileges cannot be bypassed by NetpGetPrivilege.
            let mut proc_tok: HANDLE = null_mut();
            let mut restricted: HANDLE = null_mut();
            // DISABLE_MAX_PRIVILEGE preserves SeChangeNotifyPrivilege.
            // Delete it explicitly to exercise a missing privilege.
            let delete = [SE_CHANGE_NOTIFY_PRIVILEGE, 0, 0];
            assert_eq!(
                ntdll::NtOpenProcessToken(CURRENT_PROCESS, 0x000f_01ff, &mut proc_tok),
                STATUS_SUCCESS
            );
            assert_ne!(
                advapi32::CreateRestrictedToken(
                    proc_tok,
                    0,
                    0,
                    null(),
                    1,
                    delete.as_ptr().cast(),
                    0,
                    null(),
                    &mut restricted,
                ),
                0
            );
            let mut imp_restricted: HANDLE = null_mut();
            assert_ne!(
                advapi32::DuplicateTokenEx(
                    restricted,
                    0x000f_01ff,
                    null_mut(),
                    SECURITY_IMPERSONATION,
                    2, // TokenImpersonation
                    &mut imp_restricted,
                ),
                0
            );
            assert_ne!(advapi32::SetThreadToken(null(), imp_restricted), 0);
            assert_eq!(
                NetpGetPrivilege(1, raw.as_ptr().add(1).cast()),
                ERROR_NOT_ALL_ASSIGNED
            );

            let _ = ntdll::NtClose(imp_restricted);
            let _ = ntdll::NtClose(restricted);
            let _ = ntdll::NtClose(proc_tok);
            let _ = advapi32::RevertToSelf();
        }
    }
}
