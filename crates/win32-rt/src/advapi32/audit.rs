//! Audit operations require the calling process's SeAuditPrivilege even when
//! a thread impersonates a client. See securitybaseapi.h, ntsecapi.h and Wine
//! 12.0-rc2 dlls/kernelbase/security.c, dlls/advapi32/{security.c,lsa.c}.
//! A rejected audit operation never publishes unaudited access decisions.

use super::{descriptor, guest_io as io, trustee, TokenObj};
use crate::types::{err::*, BOOL, HANDLE, LPCSTR, LPCWSTR, LPVOID};

const SE_AUDIT_PRIVILEGE: u64 = 21;

fn audit_right() -> Result<(), u32> {
    let process = TokenObj::resolve(-4isize as HANDLE, 8)?;
    if !process
        .snapshot()
        .privileges
        .iter()
        .any(|&(id, flags)| id == SE_AUDIT_PRIVILEGE && flags & super::SE_PRIVILEGE_ENABLED != 0)
    {
        return Err(ERROR_PRIVILEGE_NOT_HELD);
    }
    log::warn!(
        "advapi32!audit: security audit alarm rejected; standalone guest has no Security Event Log audit service"
    );
    Err(ERROR_NOT_SUPPORTED)
}

unsafe fn audit_names(names: &[*const u8], wide: bool) -> Result<(), u32> {
    for &ptr in names {
        io::name(ptr, wide, 32768)?;
    }
    Ok(())
}

unsafe fn validate_privileges(ptr: *const u8) -> Result<(), u32> {
    let count = u32::from_le_bytes(io::read(ptr)?);
    let size = count
        .checked_mul(12)
        .and_then(|n| n.checked_add(8))
        .ok_or(ERROR_INVALID_PARAMETER)?;
    io::check(ptr as usize, size as usize, false)
}

fn validate_descriptor(ptr: *const u8) -> Result<(), u32> {
    let (_, parts) = descriptor::read_parts(ptr).ok_or(super::ERROR_INVALID_SECURITY_DESCR)?;
    if parts[0].is_empty() || parts[1].is_empty() {
        return Err(super::ERROR_INVALID_SECURITY_DESCR);
    }
    Ok(())
}

unsafe fn check(
    names: [*const u8; 3],
    wide: bool,
    descriptor: *const u8,
    desired: u32,
    mapping: *const u8,
    granted: *mut u32,
    access: *mut BOOL,
    on_close: *mut BOOL,
) -> Result<(), u32> {
    if granted.is_null() || access.is_null() || on_close.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !trustee::valid_outputs(&[
        (granted as usize, 4),
        (access as usize, 4),
        (on_close as usize, 4),
    ]) {
        return Err(ERROR_NOACCESS);
    }
    audit_names(&names, wide)?;
    validate_descriptor(descriptor)?;
    io::check(mapping as usize, 16, false)?;
    if desired & 0xf0000000 != 0 {
        return Err(1360);
    } // ERROR_GENERIC_NOT_MAPPED
    let client = super::current_thread_impersonation_token().ok_or(1309u32)?;
    if client.anonymous || client.imp_level == 0 {
        return Err(1346);
    }
    audit_right()
}

pub unsafe extern "win64" fn AccessCheckAndAuditAlarmA(
    subsystem: LPCSTR,
    _id: LPVOID,
    kind: LPCSTR,
    name: LPCSTR,
    descriptor: *const u8,
    desired: u32,
    mapping: *const u8,
    _creating: BOOL,
    granted: *mut u32,
    access: *mut BOOL,
    on_close: *mut BOOL,
) -> BOOL {
    io::boolean(check(
        [subsystem, kind, name],
        false,
        descriptor,
        desired,
        mapping,
        granted,
        access,
        on_close,
    ))
}

pub unsafe extern "win64" fn ObjectCloseAuditAlarmA(
    subsystem: LPCSTR,
    _id: LPVOID,
    _generate: BOOL,
) -> BOOL {
    io::boolean(audit_names(&[subsystem], false).and_then(|_| audit_right()))
}

pub unsafe extern "win64" fn ObjectOpenAuditAlarmA(
    subsystem: LPCSTR,
    _id: LPVOID,
    kind: LPCSTR,
    name: LPCSTR,
    descriptor: *const u8,
    token: HANDLE,
    _desired: u32,
    _granted: u32,
    privileges: *const u8,
    // Win64 stack arguments 10 and 11 occupy separate eight-byte slots.
    // Darwin arm64 would pack consecutive i32 arguments into one slot.
    creating_slot: usize,
    access_slot: usize,
    on_close: *mut BOOL,
) -> BOOL {
    io::boolean(open(
        [subsystem, kind, name],
        false,
        descriptor,
        token,
        privileges,
        OpenFlags::decode(creating_slot, access_slot),
        on_close,
    ))
}

pub unsafe extern "win64" fn ObjectPrivilegeAuditAlarmA(
    subsystem: LPCSTR,
    _id: LPVOID,
    token: HANDLE,
    _desired: u32,
    privileges: *const u8,
    _granted: BOOL,
) -> BOOL {
    io::boolean(privilege(&[subsystem], false, token, privileges))
}

pub unsafe extern "win64" fn PrivilegedServiceAuditAlarmA(
    subsystem: LPCSTR,
    service: LPCSTR,
    token: HANDLE,
    privileges: *const u8,
    _granted: BOOL,
) -> BOOL {
    io::boolean(privilege(&[subsystem, service], false, token, privileges))
}

pub unsafe extern "win64" fn AccessCheckAndAuditAlarmW(
    subsystem: LPCWSTR,
    _id: LPVOID,
    kind: LPCWSTR,
    name: LPCWSTR,
    descriptor: *const u8,
    desired: u32,
    mapping: *const u8,
    _creating: BOOL,
    granted: *mut u32,
    access: *mut BOOL,
    on_close: *mut BOOL,
) -> BOOL {
    io::boolean(check(
        [subsystem.cast(), kind.cast(), name.cast()],
        true,
        descriptor,
        desired,
        mapping,
        granted,
        access,
        on_close,
    ))
}

pub unsafe extern "win64" fn ObjectCloseAuditAlarmW(
    subsystem: LPCWSTR,
    _id: LPVOID,
    _generate: BOOL,
) -> BOOL {
    io::boolean(audit_names(&[subsystem.cast()], true).and_then(|_| audit_right()))
}

pub unsafe extern "win64" fn ObjectOpenAuditAlarmW(
    subsystem: LPCWSTR,
    _id: LPVOID,
    kind: LPCWSTR,
    name: LPCWSTR,
    descriptor: *const u8,
    token: HANDLE,
    _desired: u32,
    _granted: u32,
    privileges: *const u8,
    // Win64 stack arguments 10 and 11 occupy separate eight-byte slots.
    // Darwin arm64 would pack consecutive i32 arguments into one slot.
    creating_slot: usize,
    access_slot: usize,
    on_close: *mut BOOL,
) -> BOOL {
    io::boolean(open(
        [subsystem.cast(), kind.cast(), name.cast()],
        true,
        descriptor,
        token,
        privileges,
        OpenFlags::decode(creating_slot, access_slot),
        on_close,
    ))
}

pub unsafe extern "win64" fn ObjectPrivilegeAuditAlarmW(
    subsystem: LPCWSTR,
    _id: LPVOID,
    token: HANDLE,
    _desired: u32,
    privileges: *const u8,
    _granted: BOOL,
) -> BOOL {
    io::boolean(privilege(&[subsystem.cast()], true, token, privileges))
}

pub unsafe extern "win64" fn PrivilegedServiceAuditAlarmW(
    subsystem: LPCWSTR,
    service: LPCWSTR,
    token: HANDLE,
    privileges: *const u8,
    _granted: BOOL,
) -> BOOL {
    io::boolean(privilege(
        &[subsystem.cast(), service.cast()],
        true,
        token,
        privileges,
    ))
}

pub unsafe extern "win64" fn ObjectDeleteAuditAlarmW(
    subsystem: LPCWSTR,
    id: LPVOID,
    generate: BOOL,
) -> BOOL {
    // Both use the same caller and privilege checks. Neither can publish
    // a record in the current non-administrative guest policy.
    ObjectCloseAuditAlarmW(subsystem, id, generate)
}

#[derive(Debug, PartialEq, Eq)]
struct OpenFlags {
    creating: bool,
    granted: bool,
}

impl OpenFlags {
    fn decode(creating: usize, access: usize) -> Self {
        Self {
            creating: creating as u32 != 0,
            granted: access as u32 != 0,
        }
    }
}

unsafe fn open(
    names: [*const u8; 3],
    wide: bool,
    descriptor: *const u8,
    token: HANDLE,
    privileges: *const u8,
    _flags: OpenFlags,
    on_close: *mut BOOL,
) -> Result<(), u32> {
    TokenObj::resolve(token, 8)?;
    io::output(on_close)?;
    audit_names(&names, wide)?;
    if !descriptor.is_null() {
        validate_descriptor(descriptor)?;
    }
    if !privileges.is_null() {
        validate_privileges(privileges)?;
    }
    audit_right()
}

unsafe fn privilege(
    names: &[*const u8],
    wide: bool,
    token: HANDLE,
    privileges: *const u8,
) -> Result<(), u32> {
    TokenObj::resolve(token, 8)?;
    audit_names(names, wide)?;
    validate_privileges(privileges)?;
    audit_right()
}

pub unsafe extern "win64" fn AuditQuerySystemPolicy(
    guids: *const u8,
    count: u32,
    policy: *mut *mut u8,
) -> u8 {
    let result = (|| {
        if count == 0 || count > u32::MAX / 36 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        io::output(policy)?;
        io::check(guids as usize, count as usize * 16, false)?;
        // Querying the audit-policy security object requires either an
        // AUDIT_QUERY_SYSTEM_POLICY grant or SeSecurityPrivilege. The
        // standalone guest has neither and must not invent audit settings.
        Err(ERROR_ACCESS_DENIED)
    })();
    io::boolean(result) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{ImpersonateSelf, RevertToSelf};
    use std::ptr::{null, null_mut};

    #[test]
    fn audit_bools_consume_distinct_slots_and_ignore_upper_padding() {
        for (creating, access) in [(true, false), (false, true), (true, true), (false, false)] {
            let a = (usize::MAX << 32) | creating as usize;
            let b = (0xfeedusize << 32) | access as usize;
            assert_eq!(
                OpenFlags::decode(a, b),
                OpenFlags {
                    creating,
                    granted: access
                }
            );
            let name = b"test\0".as_ptr();
            let mut close = 0x1234;
            unsafe {
                assert_eq!(
                    ObjectOpenAuditAlarmA(
                        name,
                        null_mut(),
                        name,
                        name,
                        null(),
                        -4isize as HANDLE,
                        1,
                        1,
                        null(),
                        a,
                        b,
                        &mut close
                    ),
                    0
                );
                assert_eq!(crate::teb::last_error(), ERROR_PRIVILEGE_NOT_HELD);
                assert_eq!(close, 0x1234);
            }
        }
    }

    #[test]
    fn audit_denials_never_publish_unaudited_grants() {
        unsafe {
            let desc = crate::advapi32::sddl::parse_sddl("O:SYG:BAD:(A;;GR;;;WD)").unwrap();
            let mapping = [1u32, 2, 4, 7];
            let name = b"local\0".as_ptr();
            let mut granted = 0xa5a5u32;
            let mut allowed = 2;
            let mut close = 3;
            let mut check = || {
                AccessCheckAndAuditAlarmA(
                    name,
                    null_mut(),
                    name,
                    name,
                    desc.as_ptr(),
                    1,
                    mapping.as_ptr().cast(),
                    0,
                    &mut granted,
                    &mut allowed,
                    &mut close,
                )
            };
            RevertToSelf();
            assert_eq!(check(), 0);
            assert_eq!(crate::teb::last_error(), 1309);
            assert_eq!(ImpersonateSelf(2), 1);
            assert_eq!(check(), 0);
            assert_eq!(crate::teb::last_error(), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(RevertToSelf(), 1);
            assert_eq!((granted, allowed, close), (0xa5a5, 2, 3));
            let mut policy = 0x1234usize as *mut u8;
            assert_eq!(AuditQuerySystemPolicy(null(), 0, &mut policy), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(AuditQuerySystemPolicy([0; 16].as_ptr(), 1, &mut policy), 0);
            assert_eq!(crate::teb::last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(policy as usize, 0x1234);

            // Close, delete, object-privilege and privileged-service alarms all require
            // SeAuditPrivilege on the calling process token.
            let wide = crate::strings::to_wide_z("local");
            let priv_set = [1u32, 0, 23, 0, 2]; // 1 privilege (SeChangeNotifyPrivilege)
            assert_eq!(ObjectCloseAuditAlarmA(name, null_mut(), 1), 0);
            assert_eq!(crate::teb::last_error(), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(ObjectCloseAuditAlarmW(wide.as_ptr(), null_mut(), 0), 0);
            assert_eq!(crate::teb::last_error(), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(ObjectDeleteAuditAlarmW(wide.as_ptr(), null_mut(), 1), 0);
            assert_eq!(crate::teb::last_error(), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(
                ObjectPrivilegeAuditAlarmA(
                    name,
                    null_mut(),
                    -4isize as HANDLE,
                    1,
                    priv_set.as_ptr().cast(),
                    1
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(
                PrivilegedServiceAuditAlarmW(
                    wide.as_ptr(),
                    wide.as_ptr(),
                    -4isize as HANDLE,
                    priv_set.as_ptr().cast(),
                    1
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_PRIVILEGE_NOT_HELD);
        }
    }
}
