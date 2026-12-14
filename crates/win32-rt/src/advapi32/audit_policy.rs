//! Advapi32 Audit Policy API exports (`ntsecapi.h`), sharing the guest-local
//! audit catalog, policy, security descriptor, and global SACL state in
//! `crate::misc::sechost`.
//!
//! All state stays process-local in memory inside the guest runtime; no host
//! LSA database, kernel audit subsystem, or Security Event Log is queried or
//! modified.

use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::sechost::audit_catalog::{
    alloc_audit_bytes, category_guid_from_id, category_id_from_guid, category_name, read_guid,
    subcategory_name,
};
use crate::misc::sechost::audit_policy::{
    compute_effective_policy_for_sid, query_global_sacl_by_name, set_global_sacl_by_name,
};
use crate::types::err::*;
use crate::types::{HANDLE, LPCSTR};
use std::ptr;

pub use crate::misc::sechost::{
    AuditComputeEffectivePolicyBySid, AuditEnumerateCategories, AuditEnumeratePerUserPolicy,
    AuditEnumerateSubCategories, AuditFree, AuditLookupCategoryNameW, AuditLookupSubCategoryNameW,
    AuditQueryGlobalSaclW, AuditQueryPerUserPolicy, AuditQuerySecurity, AuditQuerySystemPolicy,
    AuditSetGlobalSaclW, AuditSetPerUserPolicy, AuditSetSecurity, AuditSetSystemPolicy,
};

const TOKEN_QUERY: u32 = 0x0008;

fn finish_bool(res: Result<(), u32>) -> u8 {
    match res {
        Ok(()) => 1,
        Err(err) => {
            crate::teb::set_last_error(err);
            0
        }
    }
}

pub unsafe extern "win64" fn AuditComputeEffectivePolicyByToken(
    token_handle: HANDLE,
    sub_category_guids: *const u8,
    policy_count: u32,
    out_policy: *mut *mut u8,
) -> u8 {
    finish_bool((|| {
        if out_policy.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if inaccessible(out_policy as usize, 8, true).is_some() {
            return Err(ERROR_NOACCESS);
        }
        let tok = super::TokenObj::resolve(token_handle, TOKEN_QUERY)?;
        let sid = if tok.anonymous {
            super::build_well_known_sid(5, &[7]) // NT AUTHORITY\ANONYMOUS LOGON
        } else {
            super::token_user_sid()
        };
        compute_effective_policy_for_sid(&sid, sub_category_guids, policy_count, out_policy)
    })())
}

pub unsafe extern "win64" fn AuditQueryGlobalSaclA(
    object_type_name: LPCSTR,
    out_acl: *mut *mut u8,
) -> u8 {
    finish_bool((|| {
        if out_acl.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if inaccessible(out_acl as usize, 8, true).is_some() {
            return Err(ERROR_NOACCESS);
        }
        if object_type_name.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let name = read_terminated_text(object_type_name as usize, false, 256)?;
        query_global_sacl_by_name(&name, out_acl)
    })())
}

pub unsafe extern "win64" fn AuditSetGlobalSaclA(object_type_name: LPCSTR, acl: *const u8) -> u8 {
    finish_bool((|| {
        if object_type_name.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let name = read_terminated_text(object_type_name as usize, false, 256)?;
        set_global_sacl_by_name(&name, acl)
    })())
}

unsafe fn lookup_name_ansi(
    target_guid: *const u8,
    out_name: *mut *mut u8,
    find: impl FnOnce(&[u8; 16]) -> Option<&'static str>,
) -> u8 {
    finish_bool((|| {
        if out_name.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if inaccessible(out_name as usize, 8, true).is_some() {
            return Err(ERROR_NOACCESS);
        }
        let id = read_guid(target_guid)?;
        let name = find(&id).ok_or(ERROR_FILE_NOT_FOUND)?;
        let mut bytes = Vec::with_capacity(name.len() + 1);
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
        let ptr = alloc_audit_bytes(&bytes)?;
        out_name.write_unaligned(ptr);
        Ok(())
    })())
}

pub unsafe extern "win64" fn AuditLookupCategoryNameA(
    category_guid: *const u8,
    category_name_out: *mut *mut u8,
) -> u8 {
    lookup_name_ansi(category_guid, category_name_out, category_name)
}

pub unsafe extern "win64" fn AuditLookupSubCategoryNameA(
    subcategory_guid: *const u8,
    subcategory_name_out: *mut *mut u8,
) -> u8 {
    lookup_name_ansi(subcategory_guid, subcategory_name_out, subcategory_name)
}

pub unsafe extern "win64" fn AuditLookupCategoryGuidFromCategoryId(
    category_id: u32,
    out_category_guid: *mut u8,
) -> u8 {
    finish_bool((|| {
        if out_category_guid.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if inaccessible(out_category_guid as usize, 16, true).is_some() {
            return Err(ERROR_NOACCESS);
        }
        let guid = category_guid_from_id(category_id).ok_or(ERROR_INVALID_PARAMETER)?;
        ptr::copy_nonoverlapping(guid.as_ptr(), out_category_guid, 16);
        Ok(())
    })())
}

pub unsafe extern "win64" fn AuditLookupCategoryIdFromCategoryGuid(
    category_guid: *const u8,
    out_category_id: *mut u32,
) -> u8 {
    finish_bool((|| {
        if out_category_id.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if inaccessible(out_category_id as usize, 4, true).is_some() {
            return Err(ERROR_NOACCESS);
        }
        let guid = read_guid(category_guid)?;
        let id = category_id_from_guid(&guid).ok_or(ERROR_INVALID_PARAMETER)?;
        out_category_id.write_unaligned(id);
        Ok(())
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{AddAuditAccessAce, InitializeAcl, IsValidAcl};
    use crate::kernel32::memory::LocalFree;
    use crate::types::TRUE;
    use std::ffi::{c_void, CStr};
    use std::ptr::{null, null_mut};

    fn pack_policy(sub: [u8; 16], flags: u32) -> [u8; 36] {
        let mut out = [0u8; 36];
        out[0..16].copy_from_slice(&sub);
        out[16..20].copy_from_slice(&flags.to_le_bytes());
        out
    }

    #[test]
    fn advapi32_category_id_guid_and_ansi_name_round_trip() {
        unsafe {
            let mut guid_raw = [0xCCu8; 17];
            assert_eq!(
                AuditLookupCategoryGuidFromCategoryId(1, guid_raw.as_mut_ptr().add(1)),
                1
            );
            assert_eq!(guid_raw[0], 0xCC);
            let mut id_raw = [0xAAu8; 5];
            let id_ptr = id_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                AuditLookupCategoryIdFromCategoryGuid(guid_raw.as_ptr().add(1), id_ptr),
                1
            );
            assert_eq!(id_ptr.read_unaligned(), 1);

            let mut name: *mut u8 = null_mut();
            assert_eq!(
                AuditLookupCategoryNameA(guid_raw.as_ptr().add(1), &mut name),
                1
            );
            assert!(!name.is_null());
            assert_eq!(
                CStr::from_ptr(name.cast()).to_str().unwrap(),
                "Logon/Logoff"
            );
            AuditFree(name.cast());

            let mut subs: *mut u8 = null_mut();
            let mut count = 0u32;
            assert_eq!(
                AuditEnumerateSubCategories(guid_raw.as_ptr().add(1), 0, &mut subs, &mut count),
                1
            );
            assert!(count > 0);
            let mut sub_name: *mut u8 = null_mut();
            assert_eq!(AuditLookupSubCategoryNameA(subs, &mut sub_name), 1);
            assert_eq!(CStr::from_ptr(sub_name.cast()).to_str().unwrap(), "Logon");
            AuditFree(sub_name.cast());
            AuditFree(subs.cast());

            // Negative checks
            assert_eq!(
                AuditLookupCategoryGuidFromCategoryId(9, guid_raw.as_mut_ptr().add(1)),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            let unknown = [0xEEu8; 16];
            assert_eq!(
                AuditLookupCategoryIdFromCategoryGuid(unknown.as_ptr(), id_ptr),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(AuditLookupCategoryNameA(unknown.as_ptr(), &mut name), 0);
            assert_eq!(crate::teb::last_error(), ERROR_FILE_NOT_FOUND);
        }
    }

    #[test]
    fn advapi32_effective_policy_by_token_and_global_sacl_ansi() {
        let user_sid = super::super::token_user_sid();
        let everyone = super::super::build_well_known_sid(1, &[0]);
        unsafe {
            let mut subs: *mut u8 = null_mut();
            let mut count = 0u32;
            assert_eq!(
                AuditEnumerateSubCategories(null(), 1, &mut subs, &mut count),
                1
            );
            assert!(count >= 2);
            let mut sub0 = [0u8; 16];
            ptr::copy_nonoverlapping(subs, sub0.as_mut_ptr(), 16);
            AuditFree(subs.cast());

            // Set system = SUCCESS (1), per-user for process user = FAILURE_INCLUDE (4).
            let sys_entry = pack_policy(sub0, 1);
            assert_eq!(AuditSetSystemPolicy(sys_entry.as_ptr(), 1), 1);
            let usr_entry = pack_policy(sub0, 4);
            assert_eq!(
                AuditSetPerUserPolicy(user_sid.as_ptr(), usr_entry.as_ptr(), 1),
                1
            );

            // Process pseudo-token (-4) yields effective = SUCCESS | FAILURE (3).
            let mut eff: *mut u8 = null_mut();
            assert_eq!(
                AuditComputeEffectivePolicyByToken(-4isize as HANDLE, sub0.as_ptr(), 1, &mut eff),
                1
            );
            assert_eq!(eff.add(16).cast::<u32>().read_unaligned(), 3);
            AuditFree(eff.cast());

            // Invalid token handle rejected cleanly.
            let mut bad_eff: *mut u8 = 0x4444usize as *mut u8;
            assert_eq!(
                AuditComputeEffectivePolicyByToken(null_mut(), sub0.as_ptr(), 1, &mut bad_eff),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(bad_eff as usize, 0x4444);

            // Clean up policy state.
            let clear_sys = pack_policy(sub0, 4); // POLICY_AUDIT_EVENT_NONE
            let clear_usr = pack_policy(sub0, 0x10); // PER_USER_AUDIT_NONE
            assert_eq!(AuditSetSystemPolicy(clear_sys.as_ptr(), 1), 1);
            assert_eq!(
                AuditSetPerUserPolicy(user_sid.as_ptr(), clear_usr.as_ptr(), 1),
                1
            );

            // ANSI Global SACL round-trip ("Key").
            let mut sacl = [0u8; 64];
            assert_eq!(InitializeAcl(sacl.as_mut_ptr(), 64, 2), TRUE);
            assert_eq!(
                AddAuditAccessAce(sacl.as_mut_ptr(), 2, 0x0002, everyone.as_ptr(), TRUE, TRUE),
                TRUE
            );
            assert_eq!(AuditSetGlobalSaclA(b"Key\0".as_ptr(), sacl.as_ptr()), 1);
            let mut out_acl: *mut u8 = null_mut();
            assert_eq!(AuditQueryGlobalSaclA(b"key\0".as_ptr(), &mut out_acl), 1);
            assert!(!out_acl.is_null());
            assert_eq!(IsValidAcl(out_acl), TRUE);
            assert!(LocalFree(out_acl.cast::<c_void>()).is_null());
            assert_eq!(AuditSetGlobalSaclA(b"Key\0".as_ptr(), null()), 1);
            assert_eq!(AuditQueryGlobalSaclA(b"Key\0".as_ptr(), &mut out_acl), 1);
            assert!(out_acl.is_null());
            assert_eq!(
                AuditQueryGlobalSaclA(b"Section\0".as_ptr(), &mut out_acl),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }
}
