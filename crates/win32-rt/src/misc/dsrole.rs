// Ported from Wine 11.23 dlls/dsrole/ (LGPL-2.1-or-later)
//! `dsrole.dll`: Directory Services Role query API reporting standalone
//! workstation domain membership, upgrade status, and operation state.

use crate::strings::{read_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{err::*, DWORD, GUID, LPCWSTR, LPVOID, LPWSTR};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & exact Windows x64 (LLP64) struct layouts (dsrole.h)
// ---------------------------------------------------------------------------

pub const DSROLE_PRIMARY_DOMAIN_INFO_BASIC: u32 = 1;
pub const DSROLE_UPGRADE_STATUS: u32 = 2;
pub const DSROLE_OPERATION_STATE: u32 = 3;

pub const DSROLE_ROLE_STANDALONE_WORKSTATION: u32 = 0;
pub const DSROLE_ROLE_MEMBER_WORKSTATION: u32 = 1;
pub const DSROLE_ROLE_STANDALONE_SERVER: u32 = 2;
pub const DSROLE_ROLE_MEMBER_SERVER: u32 = 3;
pub const DSROLE_ROLE_BACKUP_DOMAIN_CONTROLLER: u32 = 4;
pub const DSROLE_ROLE_PRIMARY_DOMAIN_CONTROLLER: u32 = 5;

pub const DSROLE_SERVER_UNKNOWN: u32 = 0;
pub const DSROLE_OPERATION_IDLE: u32 = 0;

const ERROR_BAD_NETPATH: DWORD = 53;
const DEFAULT_WORKGROUP: &str = "WORKGROUP";

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DsRolePrimaryDomainInfoBasic {
    pub machine_role: u32,
    pub flags: u32,
    pub domain_name_flat: LPWSTR,
    pub domain_name_dns: LPWSTR,
    pub domain_forest_name: LPWSTR,
    pub domain_guid: GUID,
}
const _: () = assert!(std::mem::size_of::<DsRolePrimaryDomainInfoBasic>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DsRoleUpgradeStatusInfo {
    pub operation_state: u32,
    pub previous_server_state: u32,
}
const _: () = assert!(std::mem::size_of::<DsRoleUpgradeStatusInfo>() == 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DsRoleOperationStateInfo {
    pub operation_state: u32,
}
const _: () = assert!(std::mem::size_of::<DsRoleOperationStateInfo>() == 4);

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn local_computer_name() -> String {
    let cfg = crate::config::app_config().computer_name;
    if !cfg.is_empty() {
        return cfg;
    }
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) };
    if rc == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let raw = String::from_utf8_lossy(&buf[..end]);
        let short = raw.split('.').next().unwrap_or(&raw);
        if !short.is_empty() {
            return short.to_ascii_uppercase();
        }
    }
    "WORKSTATION".to_string()
}

unsafe fn is_local_server(server: LPCWSTR) -> bool {
    if server.is_null() {
        return true;
    }
    let raw = read_wide_z(server, DEFAULT_MAX_STR_LEN);
    let trimmed = raw.trim_start_matches('\\');
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("localhost")
        || trimmed == "."
        || trimmed == "127.0.0.1"
    {
        return true;
    }
    trimmed.eq_ignore_ascii_case(&local_computer_name())
}

// ---------------------------------------------------------------------------
// Exported dsrole.dll functions
// ---------------------------------------------------------------------------

/// `DsRoleFreeMemory`: frees a buffer allocated by `DsRoleGetPrimaryDomainInformation`.
pub unsafe extern "win64" fn DsRoleFreeMemory(buffer: LPVOID) {
    if !buffer.is_null() {
        crate::heap::free(buffer);
    }
}

/// `DsRoleGetPrimaryDomainInformation`: queries domain/workgroup membership,
/// upgrade status, or operation state for the local standalone workstation.
pub unsafe extern "win64" fn DsRoleGetPrimaryDomainInformation(
    lp_server: LPCWSTR,
    info_level: u32,
    buffer: *mut *mut u8,
) -> DWORD {
    if buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(buffer, std::ptr::null_mut());

    if !(DSROLE_PRIMARY_DOMAIN_INFO_BASIC..=DSROLE_OPERATION_STATE).contains(&info_level) {
        return ERROR_INVALID_PARAMETER;
    }

    if !is_local_server(lp_server) {
        return ERROR_BAD_NETPATH;
    }

    match info_level {
        DSROLE_PRIMARY_DOMAIN_INFO_BASIC => {
            let hdr = std::mem::size_of::<DsRolePrimaryDomainInfoBasic>();
            let wg_units: Vec<u16> = DEFAULT_WORKGROUP
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let total = hdr + wg_units.len() * 2;
            let raw = crate::heap::alloc(total, true) as *mut u8;
            if raw.is_null() {
                return ERROR_OUTOFMEMORY;
            }
            let flat_ptr = raw.add(hdr) as LPWSTR;
            for (i, &u) in wg_units.iter().enumerate() {
                std::ptr::write_unaligned(flat_ptr.add(i), u);
            }
            let info = DsRolePrimaryDomainInfoBasic {
                machine_role: DSROLE_ROLE_STANDALONE_WORKSTATION,
                flags: 0,
                domain_name_flat: flat_ptr,
                domain_name_dns: std::ptr::null_mut(),
                domain_forest_name: std::ptr::null_mut(),
                domain_guid: GUID {
                    data1: 0,
                    data2: 0,
                    data3: 0,
                    data4: [0; 8],
                },
            };
            std::ptr::write_unaligned(raw as *mut DsRolePrimaryDomainInfoBasic, info);
            std::ptr::write_unaligned(buffer, raw);
            ERROR_SUCCESS
        }
        DSROLE_UPGRADE_STATUS => {
            let sz = std::mem::size_of::<DsRoleUpgradeStatusInfo>();
            let raw = crate::heap::alloc(sz, true) as *mut u8;
            if raw.is_null() {
                return ERROR_OUTOFMEMORY;
            }
            let info = DsRoleUpgradeStatusInfo {
                operation_state: 0,
                previous_server_state: DSROLE_SERVER_UNKNOWN,
            };
            std::ptr::write_unaligned(raw as *mut DsRoleUpgradeStatusInfo, info);
            std::ptr::write_unaligned(buffer, raw);
            ERROR_SUCCESS
        }
        DSROLE_OPERATION_STATE => {
            let sz = std::mem::size_of::<DsRoleOperationStateInfo>();
            let raw = crate::heap::alloc(sz, true) as *mut u8;
            if raw.is_null() {
                return ERROR_OUTOFMEMORY;
            }
            let info = DsRoleOperationStateInfo {
                operation_state: DSROLE_OPERATION_IDLE,
            };
            std::ptr::write_unaligned(raw as *mut DsRoleOperationStateInfo, info);
            std::ptr::write_unaligned(buffer, raw);
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_PARAMETER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn primary_domain_info_and_levels() {
        unsafe {
            assert_eq!(
                DsRoleGetPrimaryDomainInformation(
                    std::ptr::null(),
                    DSROLE_PRIMARY_DOMAIN_INFO_BASIC,
                    std::ptr::null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );

            let mut out: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                DsRoleGetPrimaryDomainInformation(std::ptr::null(), 0, &mut out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DsRoleGetPrimaryDomainInformation(std::ptr::null(), 99, &mut out),
                ERROR_INVALID_PARAMETER
            );

            // Unaligned output slot for DsRolePrimaryDomainInfoBasic.
            let mut raw_slot = [0u8; 16];
            let unaligned_out = raw_slot.as_mut_ptr().add(1) as *mut *mut u8;
            assert_eq!(
                DsRoleGetPrimaryDomainInformation(
                    std::ptr::null(),
                    DSROLE_PRIMARY_DOMAIN_INFO_BASIC,
                    unaligned_out,
                ),
                ERROR_SUCCESS
            );
            let p = std::ptr::read_unaligned(unaligned_out);
            assert!(!p.is_null());
            let basic = std::ptr::read_unaligned(p as *const DsRolePrimaryDomainInfoBasic);
            assert_eq!(basic.machine_role, DSROLE_ROLE_STANDALONE_WORKSTATION);
            assert_eq!(basic.flags, 0);
            assert_eq!(read_wide_z(basic.domain_name_flat, 64), "WORKGROUP");
            assert!(basic.domain_name_dns.is_null());
            assert!(basic.domain_forest_name.is_null());
            DsRoleFreeMemory(p as LPVOID);

            // Upgrade status and operation state levels.
            assert_eq!(
                DsRoleGetPrimaryDomainInformation(std::ptr::null(), DSROLE_UPGRADE_STATUS, &mut out),
                ERROR_SUCCESS
            );
            let upg = std::ptr::read_unaligned(out as *const DsRoleUpgradeStatusInfo);
            assert_eq!(upg.operation_state, 0);
            assert_eq!(upg.previous_server_state, DSROLE_SERVER_UNKNOWN);
            DsRoleFreeMemory(out as LPVOID);

            assert_eq!(
                DsRoleGetPrimaryDomainInformation(
                    std::ptr::null(),
                    DSROLE_OPERATION_STATE,
                    &mut out,
                ),
                ERROR_SUCCESS
            );
            let op = std::ptr::read_unaligned(out as *const DsRoleOperationStateInfo);
            assert_eq!(op.operation_state, DSROLE_OPERATION_IDLE);
            DsRoleFreeMemory(out as LPVOID);

            // Remote non-existent server -> ERROR_BAD_NETPATH.
            let remote = to_wide_z("\\\\REMOTE-NONEXISTENT-HOST");
            assert_eq!(
                DsRoleGetPrimaryDomainInformation(
                    remote.as_ptr(),
                    DSROLE_PRIMARY_DOMAIN_INFO_BASIC,
                    &mut out,
                ),
                ERROR_BAD_NETPATH
            );
            assert!(out.is_null());

            // Freeing NULL is a safe no-op.
            DsRoleFreeMemory(std::ptr::null_mut());
        }
    }
}
