//! Native token operations on the same guest handles as Advapi32. No host
//! accounts, credentials, permission changes or privileged services.
//!
//! ABI and behavior adapted from Wine 12.0-rc2 include/{winternl,ntstatus}.h,
//! dlls/ntdll/{unix/security.c,sec.c,tests/om.c}. Copyright 1996-1998 Marcus
//! Meissner, 2003 CodeWeavers Inc. (Ulrich Czekalla) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    registry::{counted, read, writable, write},
    user_security::ntstatus,
    OBJ_INHERIT, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH,
    STATUS_INVALID_HANDLE, STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_PRIVILEGE_NOT_HELD, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
    UNICODE_STRING,
};
use crate::types::{BOOL, HANDLE, NTSTATUS};
use crate::{advapi32, handles, teb};
use std::ptr::{null, null_mut};

const STATUS_NOT_ALL_ASSIGNED: NTSTATUS = 0x106;
const STATUS_CANT_OPEN_ANONYMOUS: NTSTATUS = 0xc000_00a6u32 as i32;
const TOKEN_QUERY: u32 = 8;
const TOKEN_ADJUST_PRIVILEGES: u32 = 0x20;

// Native calls do not consume or replace the Win32 last-error slot. In
// particular AdjustToken* can report a partial assignment through that
// slot on a TRUE return.
fn native(call: impl FnOnce() -> Result<(), NTSTATUS>) -> NTSTATUS {
    let last = teb::last_error();
    let status = call().err().unwrap_or(STATUS_SUCCESS);
    teb::set_last_error(last);
    status
}

fn token_error(code: u32) -> NTSTATUS {
    match code {
        0 => STATUS_UNSUCCESSFUL,
        24 => STATUS_INFO_LENGTH_MISMATCH,
        629 => 0xc000_02b3u32 as i32, // STATUS_CANT_ENABLE_DENY_ONLY
        1300 => STATUS_NOT_ALL_ASSIGNED,
        1310 => 0xc000_005du32 as i32, // STATUS_CANT_DISABLE_MANDATORY
        1312 => 0xc000_005fu32 as i32, // STATUS_NO_SUCH_LOGON_SESSION
        1347 => STATUS_CANT_OPEN_ANONYMOUS,
        1349 => 0xc000_00a8u32 as i32, // STATUS_BAD_TOKEN_TYPE
        _ => ntstatus(code),
    }
}

fn checked(ok: BOOL) -> Result<(), NTSTATUS> {
    if ok == 0 {
        Err(token_error(teb::last_error()))
    } else {
        Ok(())
    }
}

fn adjusted(ok: BOOL) -> Result<(), NTSTATUS> {
    checked(ok)?;
    if teb::last_error() == 1300 {
        return Err(STATUS_NOT_ALL_ASSIGNED);
    }
    Ok(())
}

fn typed(handle: HANDLE, expected: &str) -> Result<(), NTSTATUS> {
    let kind = match handle as isize {
        -1 => "Process",
        -2 => "Thread",
        -6..=-4 => "Token",
        _ => handles::get(handle)
            .ok_or(STATUS_INVALID_HANDLE)?
            .type_name(),
    };
    if kind != expected {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    Ok(())
}

fn handle_attributes(flags: u32) -> Result<(), NTSTATUS> {
    if flags & !OBJ_INHERIT != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(())
}

fn check_access(access: u32) -> Result<(), NTSTATUS> {
    // Standard guest tokens have neither SeSecurityPrivilege nor additional
    // object-specific rights beyond TOKEN_ALL_ACCESS.
    if access & 0x0100_0000 != 0 {
        return Err(STATUS_PRIVILEGE_NOT_HELD);
    }
    if access & !(0xf000_0000 | 0x0200_0000 | 0x000f_01ff) != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(())
}

// Keep freshly created handles private until inheritance and output have
// succeeded. Discarding a failed open must release the underlying token.
unsafe fn publish(handle: HANDLE, flags: u32, out: *mut HANDLE) -> Result<(), NTSTATUS> {
    if flags & OBJ_INHERIT != 0
        && !handles::set_flags(
            handle,
            handles::HANDLE_FLAG_INHERIT,
            handles::HANDLE_FLAG_INHERIT,
        )
    {
        handles::close(handle);
        return Err(STATUS_INVALID_HANDLE);
    }
    if let Err(error) = write(out.cast(), &(handle as usize).to_le_bytes()) {
        handles::close(handle);
        return Err(error);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtOpenProcessToken(
    process: HANDLE,
    access: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    NtOpenProcessTokenEx(process, access, 0, out)
}

pub unsafe extern "win64" fn NtOpenProcessTokenEx(
    process: HANDLE,
    access: u32,
    attributes: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    native(|| {
        // Wine tests/om.c test_token expects NULL even on invalid handles.
        write(out.cast(), &[0; 8])?;
        typed(process, "Process")?;
        handle_attributes(attributes)?;
        check_access(access)?;
        if access == 0 {
            return Err(STATUS_ACCESS_DENIED);
        }
        let mut token = null_mut();
        checked(advapi32::OpenProcessToken(process, access, &mut token))?;
        publish(token, attributes, out)
    })
}

pub unsafe extern "win64" fn NtOpenThreadToken(
    thread: HANDLE,
    access: u32,
    open_as_self: u8,
    out: *mut HANDLE,
) -> NTSTATUS {
    NtOpenThreadTokenEx(thread, access, open_as_self, 0, out)
}

pub unsafe extern "win64" fn NtOpenThreadTokenEx(
    thread: HANDLE,
    access: u32,
    open_as_self: u8,
    attributes: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    native(|| {
        write(out.cast(), &[0; 8])?;
        typed(thread, "Thread")?;
        handle_attributes(attributes)?;
        check_access(access)?;
        if access == 0 {
            return Err(STATUS_ACCESS_DENIED);
        }
        // SecurityIdentification permits identifying the guest client,
        // but an executive-object open must run as the server. A thread
        // impersonating at SecurityAnonymous cannot expose that token.
        let current = crate::kernel32::threads::GetThreadId(thread) == teb::thread_id();
        if current || open_as_self == 0 {
            let mut level = 0u32;
            let mut bytes = 0;
            let rc = NtQueryInformationToken(
                THREAD_TOKEN,
                9,
                (&mut level as *mut u32).cast(),
                4,
                &mut bytes,
            );
            if rc == STATUS_SUCCESS {
                if current && level == 0 {
                    return Err(STATUS_CANT_OPEN_ANONYMOUS);
                }
                if open_as_self == 0 && level < 2 {
                    return Err(ntstatus(1346));
                }
            } else if rc != ntstatus(1008) {
                return Err(rc);
            }
        }
        let mut token = null_mut();
        checked(advapi32::OpenThreadToken(
            thread,
            access,
            open_as_self as BOOL,
            &mut token,
        ))?;
        publish(token, attributes, out)
    })
}

pub unsafe extern "win64" fn NtQueryInformationToken(
    token: HANDLE,
    class: u32,
    out: *mut u8,
    size: u32,
    returned: *mut u32,
) -> NTSTATUS {
    native(|| {
        writable(returned.cast(), 4)?;
        if !(1..=48).contains(&class) {
            return Err(STATUS_INVALID_INFO_CLASS);
        }
        typed(token, "Token")?;
        writable(out, size as usize)?;
        // The provider checks TOKEN_QUERY_SOURCE separately and writes
        // embedded guest pointers relative to the caller's actual buffer.
        checked(advapi32::GetTokenInformation(
            token, class, out, size, returned,
        ))
    })
}

pub unsafe extern "win64" fn NtSetInformationToken(
    token: HANDLE,
    class: u32,
    data: *const u8,
    size: u32,
) -> NTSTATUS {
    native(|| {
        let required = match class {
            4..=6 | 17 => 8,
            12 | 24 | 26 | 27 => 4,
            25 => 16,
            _ => return Err(STATUS_INVALID_INFO_CLASS),
        };
        if size < required {
            return Err(STATUS_INFO_LENGTH_MISMATCH);
        }
        if data.is_null() {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        typed(token, "Token")?;
        checked(advapi32::SetTokenInformation(token, class, data, size))
    })
}

fn adjustment_params(
    token: HANDLE,
    reset: u8,
    new_state: *const u8,
    previous: *mut u8,
    returned: *mut u32,
) -> Result<(), NTSTATUS> {
    typed(token, "Token")?;
    if reset == 0 && new_state.is_null() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    if !previous.is_null() {
        writable(returned.cast(), 4)?;
    }
    Ok(())
}

pub unsafe extern "win64" fn NtAdjustPrivilegesToken(
    token: HANDLE,
    disable_all: u8,
    new_state: *const u8,
    size: u32,
    previous: *mut u8,
    returned: *mut u32,
) -> NTSTATUS {
    native(|| {
        adjustment_params(token, disable_all, new_state, previous, returned)?;
        adjusted(advapi32::AdjustTokenPrivileges(
            token,
            disable_all as BOOL,
            new_state.cast(),
            size,
            previous.cast(),
            returned,
        ))
    })
}

pub unsafe extern "win64" fn NtAdjustGroupsToken(
    token: HANDLE,
    reset: u8,
    new_state: *const u8,
    size: u32,
    previous: *mut u8,
    returned: *mut u32,
) -> NTSTATUS {
    native(|| {
        adjustment_params(token, reset, new_state, previous, returned)?;
        adjusted(advapi32::AdjustTokenGroups(
            token,
            reset as BOOL,
            new_state,
            size,
            previous,
            returned,
        ))
    })
}

// TOKEN_GROUPS and TOKEN_PRIVILEGES have different offsets to the first
// entry on Win64. The provider validates each SID and each list's extent.
unsafe fn entries(list: *const u8, offset: usize) -> Result<(u32, *const u8), NTSTATUS> {
    if list.is_null() {
        return Ok((0, null()));
    }
    Ok((u32::from_le_bytes(read(list)?), list.wrapping_add(offset)))
}

pub unsafe extern "win64" fn NtFilterToken(
    token: HANDLE,
    flags: u32,
    disable: *const u8,
    remove: *const u8,
    restrict: *const u8,
    out: *mut HANDLE,
) -> NTSTATUS {
    native(|| {
        writable(out.cast(), 8)?;
        typed(token, "Token")?;
        let (disabled, groups) = entries(disable, 8)?;
        // DISABLE_MAX_PRIVILEGE ignores PrivilegesToDelete.
        let (deleted, privileges) = entries(if flags & 1 == 0 { remove } else { null() }, 4)?;
        let (restricted, limits) = entries(restrict, 8)?;
        let mut filtered = null_mut();
        checked(advapi32::CreateRestrictedToken(
            token,
            flags,
            disabled,
            groups,
            deleted,
            privileges,
            restricted,
            limits,
            &mut filtered,
        ))?;
        publish(filtered, 0, out)
    })
}

pub unsafe extern "win64" fn NtImpersonateAnonymousToken(thread: HANDLE) -> NTSTATUS {
    native(|| {
        typed(thread, "Thread")?;
        checked(advapi32::ImpersonateAnonymousToken(thread))
    })
}

pub unsafe extern "win64" fn RtlImpersonateSelf(level: u32) -> NTSTATUS {
    native(|| checked(advapi32::ImpersonateSelf(level)))
}

pub unsafe extern "win64" fn RtlAdjustPrivilege(
    privilege: u32,
    enable: u8,
    current_thread: u8,
    was_enabled: *mut u8,
) -> NTSTATUS {
    native(|| {
        writable(was_enabled, 1)?;
        let access = TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY;
        let mut token = null_mut();
        let status = if current_thread != 0 {
            NtOpenThreadToken(handles::CURRENT_THREAD, access, 0, &mut token)
        } else {
            NtOpenProcessToken(handles::CURRENT_PROCESS, access, &mut token)
        };
        if status != STATUS_SUCCESS {
            return Err(status);
        }
        let request = [1u32, privilege, 0, if enable != 0 { 2 } else { 0 }];
        let mut previous = [0u32; 4];
        let mut length = 0;
        let status = NtAdjustPrivilegesToken(
            token,
            0,
            request.as_ptr().cast(),
            16,
            previous.as_mut_ptr().cast(),
            &mut length,
        );
        handles::close(token);
        if status == STATUS_NOT_ALL_ASSIGNED {
            return Err(STATUS_PRIVILEGE_NOT_HELD);
        }
        if status != STATUS_SUCCESS {
            return Err(status);
        }
        let old = if previous[0] == 0 {
            enable != 0
        } else {
            previous[3] & 2 != 0
        };
        write(was_enabled, &[old as u8])
    })
}

struct TokenAttributes {
    flags: u32,
    level: Option<u32>,
    security: Option<(u32, *const u8)>,
}

unsafe fn parse_security_descriptor(sd: *const u8) -> Result<u32, NTSTATUS> {
    let header = read::<20>(sd)?;
    let control = u16::from_le_bytes([header[2], header[3]]);
    let relative = control & 0x8000 != 0;
    let (has_owner, has_group, has_sacl_ptr) = if relative {
        (
            header[4..8] != [0; 4],
            header[8..12] != [0; 4],
            header[12..16] != [0; 4],
        )
    } else {
        let full = read::<40>(sd)?;
        (
            full[8..16] != [0; 8],
            full[16..24] != [0; 8],
            full[24..32] != [0; 8],
        )
    };
    if super::RtlValidSecurityDescriptor(sd) == 0 {
        return Err(super::STATUS_INVALID_SECURITY_DESCR);
    }
    if control & 0x0010 != 0 || has_sacl_ptr {
        if !holds_privilege(EFFECTIVE_TOKEN, 8)? {
            return Err(STATUS_PRIVILEGE_NOT_HELD);
        }
        log::warn!(
            "ntdll: explicit token SACL is unavailable without a guest SACL descriptor store"
        );
        return Err(super::STATUS_NOT_SUPPORTED);
    }
    let mut info = 0u32;
    if has_owner {
        info |= 1;
    }
    if has_group {
        info |= 2;
    }
    if control & 0x0004 != 0 {
        info |= 4;
    }
    if info != 0 {
        advapi32::Security::read(sd, info).map_err(token_error)?;
    }
    Ok(info)
}

/// Parse token OBJECT_ATTRIBUTES. Unnamed tokens (NULL or empty ObjectName)
/// and validated owner/group/DACL security descriptors are supported; named
/// token directory entries remain unsupported.
unsafe fn token_attributes(attributes: *const u8) -> Result<TokenAttributes, NTSTATUS> {
    if attributes.is_null() {
        return Ok(TokenAttributes {
            flags: 0,
            level: None,
            security: None,
        });
    }
    let attr = read::<48>(attributes)?;
    if u32::from_le_bytes(attr[..4].try_into().unwrap()) != 48 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // OBJ_CASE_INSENSITIVE makes no difference to an unnamed object.
    let flags = u32::from_le_bytes(attr[24..28].try_into().unwrap()) & !0x40;
    handle_attributes(flags)?;
    let root = usize::from_le_bytes(attr[8..16].try_into().unwrap()) as HANDLE;
    let name_ptr = usize::from_le_bytes(attr[16..24].try_into().unwrap()) as *const UNICODE_STRING;
    if !root.is_null() {
        if name_ptr.is_null() {
            return Err(super::STATUS_OBJECT_NAME_INVALID);
        }
        super::directory::base_root(root, true)?;
    }
    let name = if name_ptr.is_null() {
        String::new()
    } else {
        counted(name_ptr, false)?
    };
    if !root.is_null() && name.is_empty() {
        return Err(super::STATUS_OBJECT_NAME_INVALID);
    }
    if !name.is_empty() {
        log::warn!(
            "ntdll: named token object {name:?} is unsupported without a named-token directory table"
        );
        return Err(super::STATUS_NOT_SUPPORTED);
    }
    let sd = usize::from_le_bytes(attr[32..40].try_into().unwrap()) as *const u8;
    let security = if sd.is_null() {
        None
    } else {
        Some((parse_security_descriptor(sd)?, sd))
    };
    let qos = usize::from_le_bytes(attr[40..].try_into().unwrap()) as *const u8;
    let level = if qos.is_null() {
        None
    } else {
        let qos = read::<12>(qos)?;
        if u32::from_le_bytes(qos[..4].try_into().unwrap()) != 12 || qos[8] > 1 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let level = u32::from_le_bytes(qos[4..8].try_into().unwrap());
        if level > 3 {
            return Err(ntstatus(1346));
        }
        Some(level)
    };
    Ok(TokenAttributes {
        flags,
        level,
        security,
    })
}

pub unsafe extern "win64" fn NtDuplicateToken(
    token: HANDLE,
    access: u32,
    attributes: *const u8,
    effective_only: u8,
    token_type: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    native(|| {
        write(out.cast(), &[0; 8])?;
        typed(token, "Token")?;
        check_access(access)?;
        let attrs = token_attributes(attributes)?;
        let duplicate = advapi32::prepare_token_duplicate(
            token,
            access,
            attrs.level,
            effective_only != 0,
            token_type,
        )
        .map_err(token_error)?;
        let handle = duplicate();
        if let Some((info, sd)) = attrs.security {
            if info != 0 && advapi32::SetKernelObjectSecurity(handle, info, sd) == 0 {
                let err = teb::last_error();
                handles::close(handle);
                if err == crate::types::err::ERROR_ACCESS_DENIED {
                    log::warn!(
                        "ntdll!NtDuplicateToken: applying initial SecurityDescriptor (info={info:#x}) requires WRITE_DAC/WRITE_OWNER on the duplicated handle without creation-time security bypass"
                    );
                    return Err(super::STATUS_NOT_SUPPORTED);
                }
                return Err(token_error(err));
            }
        }
        publish(handle, attrs.flags, out)
    })
}

pub unsafe extern "win64" fn NtCompareTokens(
    first: HANDLE,
    second: HANDLE,
    equal: *mut u8,
) -> NTSTATUS {
    native(|| {
        writable(equal, 1)?;
        typed(first, "Token")?;
        typed(second, "Token")?;
        let same = advapi32::compare_guest_tokens(first, second).map_err(token_error)?;
        write(equal, &[same as u8])
    })
}

fn object_exists(handle: HANDLE) -> Result<(), NTSTATUS> {
    if matches!(handle as isize, -2 | -1) || handles::get(handle).is_some() {
        Ok(())
    } else {
        Err(STATUS_INVALID_HANDLE)
    }
}

// Only virtual objects with an existing descriptor store. File handles
// are deliberately outside this route, even for a requested metadata read.
fn security_object(handle: HANDLE, op: &'static str, info: u32) -> Result<bool, NTSTATUS> {
    if matches!(handle as isize, -2 | -1) {
        let kind = if handle as isize == -1 {
            "Process"
        } else {
            "Thread"
        };
        log::warn!(
            "ntdll!{op}: no guest security descriptor store for {kind} pseudo-handle {handle:p} (info={info:#x})"
        );
        return Err(super::STATUS_NOT_SUPPORTED);
    }
    match handles::get(handle)
        .ok_or(STATUS_INVALID_HANDLE)?
        .type_name()
    {
        "RegKey" => Ok(true),
        "Token" | "Event" | "Mutex" | "Semaphore" => Ok(false),
        other => {
            log::warn!(
                "ntdll!{op}: no guest security descriptor store for {other} handle {handle:p} (info={info:#x})"
            );
            Err(super::STATUS_NOT_SUPPORTED)
        }
    }
}

pub unsafe extern "win64" fn NtQuerySecurityObject(
    handle: HANDLE,
    info: u32,
    descriptor: *mut u8,
    capacity: u32,
    returned: *mut u32,
) -> NTSTATUS {
    native(|| {
        writable(returned.cast(), 4)?;
        if descriptor.is_null() && capacity != 0 {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        object_exists(handle)?;
        advapi32::user_object_access(info, false).map_err(token_error)?;
        let mut length = capacity;
        let result = if security_object(handle, "NtQuerySecurityObject", info)? {
            let rc = advapi32::RegGetKeySecurity(handle, info, descriptor, &mut length);
            if rc == 0 {
                Ok(())
            } else {
                Err(super::registry::registry_error(handle, rc))
            }
        } else {
            checked(advapi32::GetKernelObjectSecurity(
                handle,
                info,
                descriptor,
                capacity,
                &mut length,
            ))
        };
        if result.is_ok() || result == Err(super::STATUS_BUFFER_TOO_SMALL) {
            write(returned.cast(), &length.to_le_bytes())?;
        }
        result
    })
}

pub unsafe extern "win64" fn NtSetSecurityObject(
    handle: HANDLE,
    info: u32,
    descriptor: *const u8,
) -> NTSTATUS {
    native(|| {
        if descriptor.is_null() {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        object_exists(handle)?;
        advapi32::user_object_access(info, true).map_err(token_error)?;
        let header = read::<20>(descriptor)?;
        let relative = u16::from_le_bytes([header[2], header[3]]) & 0x8000 != 0;
        let missing = if relative {
            [header[4..8] == [0; 4], header[8..12] == [0; 4]]
        } else {
            let sd = read::<40>(descriptor)?;
            [sd[8..16] == [0; 8], sd[16..24] == [0; 8]]
        };
        if (info & 1 != 0 && missing[0]) || (info & 2 != 0 && missing[1]) {
            return Err(super::STATUS_INVALID_SECURITY_DESCR);
        }
        let key = security_object(handle, "NtSetSecurityObject", info)?;
        if key {
            let rc = advapi32::RegSetKeySecurity(handle, info, descriptor);
            if rc != 0 {
                return Err(super::registry::registry_error(handle, rc));
            }
            Ok(())
        } else {
            checked(advapi32::SetKernelObjectSecurity(handle, info, descriptor))
        }
    })
}

/// Produce the default named-pipe ACL as process-heap data. This creates
/// no pipe or endpoint. See Microsoft Learn, Named Pipe Security and
/// Access Rights, for the five principals and their access masks.
pub unsafe extern "win64" fn RtlDefaultNpAcl(out: *mut *mut u8) -> NTSTATUS {
    native(|| {
        writable(out.cast(), 8)?;
        const FILE_ALL_ACCESS: u32 = 0x001f_01ff;
        const FILE_GENERIC_READ: u32 = 0x0012_0089;
        let rules: [(u32, &[u8]); 5] = [
            (FILE_ALL_ACCESS, &[1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0]), // LocalSystem
            (
                FILE_ALL_ACCESS,
                &[1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0],
            ), // Administrators
            (FILE_ALL_ACCESS, &[1, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0]),  // Creator Owner
            (FILE_GENERIC_READ, &[1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]), // Everyone
            (FILE_GENERIC_READ, &[1, 1, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0]), // Anonymous
        ];
        let bytes = 8 + rules.iter().map(|(_, sid)| 8 + sid.len()).sum::<usize>();
        let heap = crate::heap::process_heap();
        let acl = super::RtlAllocateHeap(heap, 0, bytes).cast::<u8>();
        if acl.is_null() {
            return Err(super::STATUS_NO_MEMORY);
        }
        let mut status = super::RtlCreateAcl(acl, bytes as u32, 2);
        for (mask, sid) in rules {
            if status != STATUS_SUCCESS {
                break;
            }
            status = super::RtlAddAccessAllowedAce(acl, 2, mask, sid.as_ptr());
        }
        let result = if status == STATUS_SUCCESS {
            write(out.cast(), &(acl as usize).to_le_bytes())
        } else {
            Err(status)
        };
        if result.is_err() {
            super::RtlFreeHeap(heap, 0, acl.cast());
        }
        result
    })
}

const PROCESS_TOKEN: HANDLE = -4isize as HANDLE;
const THREAD_TOKEN: HANDLE = -5isize as HANDLE;
const EFFECTIVE_TOKEN: HANDLE = -6isize as HANDLE;

unsafe fn holds_privilege(token: HANDLE, privilege: u32) -> Result<bool, NTSTATUS> {
    // PRIVILEGE_SET with one LUID_AND_ATTRIBUTES, through the existing
    // guest evaluator. No lookup against the host's process or account.
    let mut required = [1u32, 1, privilege, 0, 0];
    let mut result = 0u8;
    advapi32::privilege_check(token, required.as_mut_ptr().cast(), &mut result, false)
        .map_err(token_error)?;
    Ok(result != 0)
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NtCreateToken(
    out: *mut HANDLE,
    access: u32,
    attributes: *const u8,
    token_type: u32,
    authentication: *const u64,
    expiration: *const i64,
    user: *const u8,
    groups: *const u8,
    privileges: *const u8,
    owner: *const u8,
    primary_group: *const u8,
    default_acl: *const u8,
    source: *const u8,
) -> NTSTATUS {
    native(|| {
        write(out.cast(), &[0; 8])?;
        if !matches!(token_type, 1 | 2) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        check_access(access)?;
        token_attributes(attributes)?;
        // SeCreateTokenPrivilege is never assigned to the standard guest.
        // Do not capture lists of requested principals until authorized.
        if !holds_privilege(EFFECTIVE_TOKEN, 2)? {
            return Err(STATUS_PRIVILEGE_NOT_HELD);
        }
        read::<8>(authentication.cast())?;
        read::<8>(expiration.cast())?;
        read::<16>(user)?;
        read::<4>(groups)?;
        read::<4>(privileges)?;
        if !owner.is_null() {
            read::<8>(owner)?;
        }
        read::<8>(primary_group)?;
        if !default_acl.is_null() {
            read::<8>(default_acl)?;
        }
        read::<16>(source)?;
        log::warn!(
            "ntdll!NtCreateToken: guest runtime cannot construct a new logon identity (token_type={token_type}, access={access:#x})"
        );
        Err(super::STATUS_NOT_SUPPORTED)
    })
}

unsafe fn app_sid(sid: *const u8, package: bool) -> Result<(), NTSTATUS> {
    let header = read::<8>(sid)?;
    let count = header[1];
    if header[0] != 1 || count > 15 || header[2..] != [0, 0, 0, 0, 0, 15] {
        return Err(ntstatus(1337));
    }
    if package && !matches!(count, 8 | 12) {
        return Err(0xc000_a202u32 as i32); // STATUS_INVALID_PACKAGE_SID_LENGTH
    }
    if count < 2 || u32::from_le_bytes(read(sid.wrapping_add(8))?) != if package { 2 } else { 3 } {
        return Err(ntstatus(1337));
    }
    if !crate::kernel32::memory::guest_io_accessible(sid as usize, 8 + 4 * count as usize, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NtCreateLowBoxToken(
    out: *mut HANDLE,
    token: HANDLE,
    access: u32,
    attributes: *const u8,
    package: *const u8,
    capability_count: u32,
    capabilities: *const u8,
    handle_count: u32,
    handles: *const HANDLE,
) -> NTSTATUS {
    native(|| {
        writable(out.cast(), 8)?;
        typed(token, "Token")?;
        check_access(access)?;
        token_attributes(attributes)?;
        // Validate TOKEN_DUPLICATE and level without creating a normal
        // token as a substitute for an AppContainer.
        let _template = advapi32::prepare_token_duplicate(token, access, None, false, 1)
            .map_err(token_error)?;
        app_sid(package, true)?;
        if capability_count > 4096 || handle_count > 4096 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        for i in 0..capability_count as usize {
            let entry = read::<16>(capabilities.wrapping_add(i * 16))?;
            app_sid(
                usize::from_le_bytes(entry[..8].try_into().unwrap()) as *const u8,
                false,
            )?;
        }
        for i in 0..handle_count as usize {
            let raw = usize::from_le_bytes(read(handles.wrapping_add(i).cast())?) as HANDLE;
            if handles::get(raw).is_none() {
                return Err(STATUS_INVALID_HANDLE);
            }
        }
        log::warn!(
            "ntdll!NtCreateLowBoxToken: guest has no AppContainer object namespace or LowBox token model (capabilities={capability_count}, handles={handle_count})"
        );
        Err(super::STATUS_NOT_SUPPORTED)
    })
}

unsafe fn audit_name(name: *const UNICODE_STRING) -> Result<Vec<u16>, NTSTATUS> {
    let text = counted(name, false)?;
    Ok(text.encode_utf16().chain([0]).collect())
}

fn audit_outputs(
    granted: *mut u32,
    decision: *mut NTSTATUS,
    on_close: *mut u8,
) -> Result<(), NTSTATUS> {
    writable(granted.cast(), 4)?;
    writable(decision.cast(), 4)?;
    writable(on_close, 1)?;
    let (a, b, c) = (granted as usize, decision as usize, on_close as usize);
    if a.abs_diff(b) < 4 || (a..a + 4).contains(&c) || (b..b + 4).contains(&c) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(())
}

unsafe fn report_decision(
    granted: *mut u32,
    decision: *mut NTSTATUS,
    on_close: *mut u8,
    mask: u32,
    allowed: BOOL,
    generate: BOOL,
) -> Result<(), NTSTATUS> {
    let status = if allowed != 0 {
        STATUS_SUCCESS
    } else {
        token_error(teb::last_error())
    };
    write(granted.cast(), &mask.to_le_bytes())?;
    write(decision.cast(), &status.to_le_bytes())?;
    write(on_close, &[(generate != 0) as u8])
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NtAccessCheckAndAuditAlarm(
    subsystem: *const UNICODE_STRING,
    id: HANDLE,
    kind: *const UNICODE_STRING,
    name: *const UNICODE_STRING,
    descriptor: *const u8,
    desired: u32,
    mapping: *const u8,
    creation: u8,
    granted: *mut u32,
    decision: *mut NTSTATUS,
    on_close: *mut u8,
) -> NTSTATUS {
    native(|| {
        audit_outputs(granted, decision, on_close)?;
        let (subsystem, kind, name) =
            (audit_name(subsystem)?, audit_name(kind)?, audit_name(name)?);
        let (mut mask, mut allowed, mut generate) = (0, 0, 0);
        checked(advapi32::AccessCheckAndAuditAlarmW(
            subsystem.as_ptr(),
            id,
            kind.as_ptr(),
            name.as_ptr(),
            descriptor,
            desired,
            mapping,
            creation as BOOL,
            &mut mask,
            &mut allowed,
            &mut generate,
        ))?;
        report_decision(granted, decision, on_close, mask, allowed, generate)
    })
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NtAccessCheckByTypeAndAuditAlarm(
    subsystem: *const UNICODE_STRING,
    _id: HANDLE,
    kind: *const UNICODE_STRING,
    name: *const UNICODE_STRING,
    descriptor: *const u8,
    principal: *const u8,
    desired: u32,
    audit_type: u32,
    flags: u32,
    objects: *const u8,
    count: u32,
    mapping: *const u8,
    _creation: u8,
    granted: *mut u32,
    decision: *mut NTSTATUS,
    on_close: *mut u8,
) -> NTSTATUS {
    native(|| {
        const AUDIT_ALLOW_NO_PRIVILEGE: u32 = 1;
        if audit_type > 1
            || flags & !AUDIT_ALLOW_NO_PRIVILEGE != 0
            || (objects.is_null() != (count == 0))
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        audit_outputs(granted, decision, on_close)?;
        for value in [subsystem, kind, name] {
            counted(value, false)?;
        }
        let (mut mask, mut allowed) = (0, 0);
        let mut privileges = [0u8; 20];
        let mut size = privileges.len() as u32;
        // Use the guest's current client, not a fallback process token.
        // Evaluate into private storage. Failure to audit must never leak
        // a decision through the caller's out parameters.
        if advapi32::AccessCheckByType(
            descriptor,
            principal,
            THREAD_TOKEN,
            desired,
            objects,
            count,
            mapping,
            privileges.as_mut_ptr(),
            &mut size,
            &mut mask,
            &mut allowed,
        ) == 0
        {
            return Err(match teb::last_error() {
                1008 => ntstatus(1309), // STATUS_NO_IMPERSONATION_TOKEN
                1347 => ntstatus(1346),
                code => token_error(code),
            });
        }
        if holds_privilege(PROCESS_TOKEN, 21)? {
            log::warn!(
                "ntdll!NtAccessCheckByTypeAndAuditAlarm: guest has no security audit service to emit audit alarm (audit_type={audit_type}, flags={flags:#x})"
            );
            return Err(super::STATUS_NOT_SUPPORTED);
        }
        if flags & AUDIT_ALLOW_NO_PRIVILEGE == 0 {
            return Err(STATUS_PRIVILEGE_NOT_HELD);
        }
        report_decision(granted, decision, on_close, mask, allowed, 0)
    })
}

pub unsafe extern "win64" fn NtCloseObjectAuditAlarm(
    subsystem: *const UNICODE_STRING,
    id: HANDLE,
    on_close: u8,
) -> NTSTATUS {
    native(|| {
        let name = audit_name(subsystem)?;
        checked(advapi32::ObjectCloseAuditAlarmW(
            name.as_ptr(),
            id,
            on_close as BOOL,
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::{CURRENT_PROCESS, CURRENT_THREAD};
    use crate::ntdll::{
        NtClose, RtlAddAccessAllowedAce, RtlCreateAcl, RtlCreateSecurityDescriptor, RtlFreeHeap,
        RtlGetAce, RtlSetDaclSecurityDescriptor, RtlSetGroupSecurityDescriptor,
        RtlSetOwnerSecurityDescriptor, RtlValidAcl, RtlValidRelativeSecurityDescriptor,
        STATUS_BUFFER_TOO_SMALL, STATUS_NOT_SUPPORTED,
    };
    const ALL: u32 = 0x000f_01ff;

    struct Token(HANDLE);

    impl Drop for Token {
        fn drop(&mut self) {
            handles::close(self.0);
        }
    }

    struct Revert;

    impl Drop for Revert {
        fn drop(&mut self) {
            unsafe {
                advapi32::RevertToSelf();
            }
        }
    }

    unsafe fn process(access: u32) -> Token {
        let mut handle = null_mut();
        assert_eq!(NtOpenProcessToken(CURRENT_PROCESS, access, &mut handle), 0);
        Token(handle)
    }

    unsafe fn copy(token: HANDLE, effective: u8) -> Token {
        let mut handle = null_mut();
        assert_eq!(
            NtDuplicateToken(token, 0, null(), effective, 1, &mut handle),
            0
        );
        Token(handle)
    }

    unsafe fn scalar(token: HANDLE, class: u32) -> u32 {
        let mut out = [0xceu8; 6];
        let mut length = 0;
        assert_eq!(
            NtQueryInformationToken(token, class, out.as_mut_ptr().add(1), 4, &mut length),
            0
        );
        assert_eq!((length, out[0], out[5]), (4, 0xce, 0xce));
        u32::from_le_bytes(out[1..5].try_into().unwrap())
    }

    #[test]
    fn token_open_checks_type_output_and_access_and_preserves_last_error() {
        unsafe {
            let mut out = [0xabu8; 10];
            let handle = out.as_mut_ptr().add(1).cast::<HANDLE>();
            let old = teb::last_error();
            teb::set_last_error(0x7744);
            assert_eq!(
                NtOpenProcessToken(CURRENT_PROCESS, ALL, 1usize as _),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtOpenProcessToken(1usize as _, ALL, handle),
                STATUS_INVALID_HANDLE
            );
            assert!(handle.read_unaligned().is_null());
            assert_eq!(
                NtOpenProcessToken(CURRENT_THREAD, ALL, handle),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtOpenProcessToken(CURRENT_PROCESS, 0, handle),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtOpenProcessToken(CURRENT_PROCESS, 0x0100_0000, handle),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                NtOpenProcessTokenEx(CURRENT_PROCESS, 8, 0x200, handle),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtOpenProcessTokenEx(CURRENT_PROCESS, 8, OBJ_INHERIT, handle),
                0
            );
            let token = handle.read_unaligned();
            assert_eq!(
                handles::get_flags(token),
                Some(handles::HANDLE_FLAG_INHERIT)
            );
            assert_eq!([out[0], out[9]], [0xab; 2]);
            assert_eq!(scalar(token, 8), 1);
            let mut length = 0;
            assert_eq!(
                NtQueryInformationToken(token, 7, null_mut(), 0, &mut length),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtQueryInformationToken(token, 1, null_mut(), 0, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQueryInformationToken(token, 0, null_mut(), 0, &mut length),
                STATUS_INVALID_INFO_CLASS
            );
            assert_eq!(
                NtDuplicateToken(token, 8, null(), 0, 1, handle),
                STATUS_ACCESS_DENIED
            );
            assert!(handle.read_unaligned().is_null());
            assert_eq!(NtClose(token), 0);
            assert_eq!(
                NtQueryInformationToken(token, 8, null_mut(), 0, &mut length),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(teb::last_error(), 0x7744);
            teb::set_last_error(old);
        }
    }

    #[test]
    fn token_query_reports_exact_lengths_and_embeds_guest_relative_pointers() {
        unsafe {
            let token = process(0x18);
            let mut len = [0xacu8; 6];
            let returned = len.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                NtQueryInformationToken(token.0, 1, null_mut(), 0, returned),
                STATUS_BUFFER_TOO_SMALL
            );
            let size = returned.read_unaligned();
            assert_eq!(size as usize, 16 + advapi32::token_user_sid().len());
            let mut record = vec![0xcdu8; size as usize + 2];
            let raw = record.as_mut_ptr().add(1);
            assert_eq!(
                NtQueryInformationToken(token.0, 1, raw, size - 1, returned),
                STATUS_BUFFER_TOO_SMALL
            );
            assert!(record.iter().all(|&b| b == 0xcd));
            assert_eq!(NtQueryInformationToken(token.0, 1, raw, size, returned), 0);
            assert_eq!(raw.cast::<*mut u8>().read_unaligned(), raw.add(16));
            assert_eq!(&record[17..record.len() - 1], &advapi32::token_user_sid());
            assert_eq!([record[0], *record.last().unwrap()], [0xcd; 2]);
            assert_eq!([len[0], len[5]], [0xac; 2]);
            assert_eq!(NtQueryInformationToken(token.0, 7, raw, 16, returned), 0);
            assert_eq!(returned.read_unaligned(), 16);
            assert_eq!(
                NtQueryInformationToken(token.0, 8, 1usize as _, 4, returned),
                STATUS_ACCESS_VIOLATION
            );
        }
    }

    #[test]
    fn duplicate_respects_source_rights_and_impersonation_level() {
        unsafe {
            let source = process(10);
            let mut result = null_mut();
            assert_eq!(
                NtDuplicateToken(source.0, ALL, null(), 0, 2, &mut result),
                STATUS_ACCESS_DENIED
            );
            let mut attr = [0u8; 49];
            let raw = attr.as_mut_ptr().add(1);
            let qos = [12u32, 1, 0];
            raw.cast::<u32>().write_unaligned(48);
            raw.add(24).cast::<u32>().write_unaligned(OBJ_INHERIT);
            raw.add(40)
                .cast::<*const u32>()
                .write_unaligned(qos.as_ptr());
            assert_eq!(NtDuplicateToken(source.0, 0, raw, 0, 2, &mut result), 0);
            let id = Token(result);
            assert_eq!(scalar(id.0, 8), 2);
            assert_eq!(scalar(id.0, 9), 1);
            assert_eq!(handles::get_flags(id.0), Some(handles::HANDLE_FLAG_INHERIT));
            assert_eq!(
                NtDuplicateToken(id.0, 0, null(), 0, 1, &mut result),
                ntstatus(1346)
            );
            let high = [12u32, 2, 0];
            raw.add(40)
                .cast::<*const u32>()
                .write_unaligned(high.as_ptr());
            assert_eq!(
                NtDuplicateToken(id.0, 0, raw, 0, 2, &mut result),
                ntstatus(1346)
            );
            raw.cast::<u32>().write_unaligned(47);
            assert_eq!(
                NtDuplicateToken(id.0, 0, raw, 0, 2, &mut result),
                STATUS_INVALID_PARAMETER
            );
            assert!(result.is_null());
            let no_query = process(2);
            let mut same = 0xcc;
            assert_eq!(
                NtCompareTokens(no_query.0, no_query.0, &mut same),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(same, 0xcc);
        }
    }

    #[test]
    fn privilege_changes_are_atomic_and_effective_copies_drop_disabled_entries() {
        unsafe {
            let process = process(ALL);
            let local = copy(process.0, 0);
            let mut same = [0xcdu8; 3];
            let result = same.as_mut_ptr().add(1);
            assert_eq!(NtCompareTokens(process.0, local.0, result), 0);
            assert_eq!(same, [0xcd, 1, 0xcd]);
            let request = [1u32, 23, 0, 0];
            let mut previous = [0xeeu8; 18];
            let prior = previous.as_mut_ptr().add(1);
            let mut len = 0;
            let adjust = |size, state: *const u32, out, bytes| {
                NtAdjustPrivilegesToken(local.0, 0, state.cast(), size, out, bytes)
            };
            assert_eq!(
                adjust(15, request.as_ptr(), prior, &mut len),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(len, 16);
            assert_eq!(previous, [0xee; 18]);
            assert_eq!(NtCompareTokens(process.0, local.0, result), 0);
            assert_eq!(same[1], 1);
            assert_eq!(adjust(16, request.as_ptr(), prior, &mut len), 0);
            assert_eq!(prior.cast::<u32>().read_unaligned(), 1);
            assert_eq!(prior.add(4).cast::<u64>().read_unaligned(), 23);
            assert_ne!(prior.add(12).cast::<u32>().read_unaligned() & 2, 0);
            assert_eq!([previous[0], previous[17]], [0xee; 2]);
            assert_eq!(NtCompareTokens(process.0, local.0, result), 0);
            assert_eq!(same, [0xcd, 0, 0xcd]);
            let effective = copy(local.0, 1);
            let mut count = [0xffu8; 4];
            assert_eq!(
                NtQueryInformationToken(effective.0, 3, count.as_mut_ptr(), 4, &mut len),
                0
            );
            assert_eq!(count, [0; 4]);
            let denied = [1u32, 0x1234, 0, 2];
            assert_eq!(
                adjust(0, denied.as_ptr(), null_mut(), null_mut()),
                STATUS_NOT_ALL_ASSIGNED
            );
            assert_eq!(adjust(0, prior.cast(), null_mut(), null_mut()), 0);
            assert_eq!(NtCompareTokens(process.0, local.0, result), 0);
            assert_eq!(same[1], 1);
        }
    }

    #[test]
    fn filters_retain_deny_only_groups_and_cannot_undo_restrictions() {
        unsafe {
            let source = process(ALL);
            let token = copy(source.0, 0);
            let world = [1u8, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
            let mut group = [0u8; 25];
            let raw = group.as_mut_ptr().add(1);
            raw.cast::<u32>().write_unaligned(1);
            raw.add(8)
                .cast::<*const u8>()
                .write_unaligned(world.as_ptr());
            let adjust = |t| NtAdjustGroupsToken(t, 0, raw, 0, null_mut(), null_mut());
            assert_eq!(adjust(token.0), token_error(1310));
            let mut restricted = null_mut();
            let remove = [1u32, 23, 0, 0];
            assert_eq!(
                NtFilterToken(
                    token.0,
                    0,
                    raw,
                    remove.as_ptr().cast(),
                    raw,
                    &mut restricted
                ),
                0
            );
            let target = Token(restricted);
            assert_eq!(scalar(token.0, 40), 0);
            assert_eq!(scalar(target.0, 40), 1);
            assert_eq!(scalar(target.0, 21), 1);
            let mut length = 0;
            let mut data = [0u8; 36];
            assert_eq!(
                NtQueryInformationToken(target.0, 11, data.as_mut_ptr(), 36, &mut length),
                0
            );
            assert_eq!(length, 36);
            assert_eq!(&data[24..], &world);
            assert_eq!(
                NtQueryInformationToken(target.0, 3, data.as_mut_ptr(), 4, &mut length),
                0
            );
            assert_eq!(&data[..4], &[0; 4]);
            raw.add(16).cast::<u32>().write_unaligned(4);
            assert_eq!(adjust(target.0), token_error(629));
            let clone = copy(target.0, 1);
            assert_eq!(adjust(clone.0), token_error(629));
            let mut same = 0;
            assert_eq!(NtCompareTokens(target.0, clone.0, &mut same), 0);
            assert_eq!(same, 1);
            let other = advapi32::token_user_sid();
            raw.add(16).cast::<u32>().write_unaligned(0);
            raw.add(8)
                .cast::<*const u8>()
                .write_unaligned(other.as_ptr());
            let mut result = 1usize as HANDLE;
            assert_eq!(
                NtFilterToken(target.0, 0, null(), null(), raw, &mut result),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(result as usize, 1);
            assert_eq!(
                NtAdjustGroupsToken(target.0, 1, null(), 0, null_mut(), null_mut()),
                0
            );
        }
    }

    #[test]
    fn thread_token_levels_and_one_byte_previous_state_are_guest_local() {
        unsafe {
            let _revert = Revert;
            let mut out = null_mut();
            assert_eq!(
                NtOpenThreadToken(CURRENT_THREAD, 8, 0, &mut out),
                ntstatus(1008)
            );
            assert_eq!(RtlImpersonateSelf(4), ntstatus(1346));
            assert_eq!(RtlImpersonateSelf(1), 0);
            assert_eq!(
                NtOpenThreadToken(CURRENT_THREAD, 8, 0, &mut out),
                ntstatus(1346)
            );
            assert_eq!(
                NtOpenThreadTokenEx(CURRENT_THREAD, 8, 1, OBJ_INHERIT, &mut out),
                0
            );
            let identity = Token(out);
            assert_eq!(scalar(identity.0, 9), 1);
            assert_eq!(RtlImpersonateSelf(2), 0);
            let mut bytes = [0xe1u8; 3];
            let before = bytes.as_mut_ptr().add(1);
            assert_eq!(RtlAdjustPrivilege(23, 0, 1, before), 0);
            assert_eq!(bytes, [0xe1, 1, 0xe1]);
            assert_eq!(RtlAdjustPrivilege(23, 0, 1, before), 0);
            assert_eq!(bytes[1], 0);
            assert_eq!(
                RtlAdjustPrivilege(0xffff, 1, 1, before),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(bytes[1], 0);
            assert_eq!(RtlAdjustPrivilege(23, 1, 1, before), 0);
            assert_eq!(bytes, [0xe1, 0, 0xe1]);
            assert_eq!(NtImpersonateAnonymousToken(CURRENT_THREAD), 0);
            assert_eq!(
                NtOpenThreadToken(CURRENT_THREAD, 8, 1, &mut out),
                STATUS_CANT_OPEN_ANONYMOUS
            );
            assert!(out.is_null());
        }
    }

    #[test]
    fn pipe_acl_and_object_dacl_roundtrip_on_a_private_copy() {
        unsafe {
            assert_eq!(RtlDefaultNpAcl(null_mut()), STATUS_ACCESS_VIOLATION);
            let mut pointer = [0xadu8; 10];
            let out = pointer.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(RtlDefaultNpAcl(out), 0);
            assert_eq!([pointer[0], pointer[9]], [0xad; 2]);
            let acl = out.read_unaligned();
            assert_eq!(RtlValidAcl(acl), 1);
            assert_eq!(acl.add(2).cast::<u16>().read_unaligned(), 112);
            assert_eq!(acl.add(4).cast::<u16>().read_unaligned(), 5);
            for (index, authority, rid) in [(0, 5, 18), (1, 5, 32), (2, 3, 0), (3, 1, 0), (4, 5, 7)]
            {
                let mut ace = null_mut();
                assert_eq!(RtlGetAce(acl, index, &mut ace), 0);
                assert_eq!(ace.read(), 0);
                let expected = if index < 3 { 0x001f_01ff } else { 0x0012_0089 };
                assert_eq!(ace.add(4).cast::<u32>().read_unaligned(), expected);
                assert_eq!(ace.add(15).read(), authority);
                assert_eq!(ace.add(16).cast::<u32>().read_unaligned(), rid);
                if index == 1 {
                    assert_eq!(ace.add(20).cast::<u32>().read_unaligned(), 544);
                }
            }

            let root = process(ALL);
            let token = copy(root.0, 0);
            let query = process(TOKEN_QUERY);
            let mut sd = [0u8; 40];
            assert_eq!(RtlCreateSecurityDescriptor(sd.as_mut_ptr(), 1), 0);
            assert_eq!(RtlSetDaclSecurityDescriptor(sd.as_mut_ptr(), 1, acl, 0), 0);
            assert_eq!(
                NtSetSecurityObject(query.0, 4, sd.as_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(NtSetSecurityObject(token.0, 4, sd.as_ptr()), 0);
            assert_eq!(
                NtSetInformationToken(token.0, 6, out.cast(), 7),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(NtSetInformationToken(token.0, 6, out.cast(), 8), 0);
            assert_eq!(
                NtSetInformationToken(query.0, 6, out.cast(), 8),
                STATUS_ACCESS_DENIED
            );
            let mut expected = [0; 112];
            std::ptr::copy_nonoverlapping(acl, expected.as_mut_ptr(), 112);
            assert_ne!(RtlFreeHeap(crate::heap::process_heap(), 0, acl.cast()), 0);

            let mut buf = [0xadu8; 134];
            let raw = buf.as_mut_ptr().add(1);
            let mut len = 0;
            assert_eq!(
                NtQuerySecurityObject(query.0, 4, null_mut(), 0, &mut len),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtQuerySecurityObject(token.0, 8, null_mut(), 0, &mut len),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                NtQuerySecurityObject(token.0, 4, raw, 131, &mut len),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(len, 132);
            assert_eq!(buf, [0xad; 134]);
            assert_eq!(NtQuerySecurityObject(token.0, 4, raw, 132, &mut len), 0);
            assert_eq!(RtlValidRelativeSecurityDescriptor(raw, len, 4), 1);
            assert_eq!(&buf[21..133], &expected);
            assert_eq!([buf[0], buf[133]], [0xad; 2]);
            assert_eq!(NtQueryInformationToken(token.0, 6, raw, 120, &mut len), 0);
            assert_eq!(len, 120);
            assert_eq!(raw.cast::<*mut u8>().read_unaligned(), raw.add(8));
            assert_eq!(&buf[9..121], &expected);
            let mut same = 0;
            assert_eq!(NtCompareTokens(token.0, root.0, &mut same), 0);
            assert_eq!(same, 1); // Default object ACLs are not access-check inputs.
        }
    }

    #[test]
    fn audit_requires_the_guest_privilege_unless_explicitly_optional() {
        unsafe {
            let _revert = Revert;
            let mut label = [b'T' as u16, b'X' as u16];
            let name = UNICODE_STRING {
                len: 2,
                max: 4,
                buf: label.as_mut_ptr(),
            };
            let mut sd = [0u8; 40];
            let sd = sd.as_mut_ptr();
            let mut acl = [0u8; 32];
            let acl = acl.as_mut_ptr();
            let user = advapi32::token_user_sid();
            assert_eq!(RtlCreateSecurityDescriptor(sd, 1), 0);
            assert_eq!(RtlSetOwnerSecurityDescriptor(sd, user.as_ptr(), 0), 0);
            assert_eq!(RtlSetGroupSecurityDescriptor(sd, user.as_ptr(), 0), 0);
            assert_eq!(RtlCreateAcl(acl, 32, 2), 0);
            assert_eq!(RtlAddAccessAllowedAce(acl, 2, 1, user.as_ptr()), 0);
            assert_eq!(RtlSetDaclSecurityDescriptor(sd, 1, acl, 0), 0);
            let guid = [0x9du8; 16];
            let object = [0usize, guid.as_ptr() as usize];
            let map = [1u32, 2, 4, 7];
            let mut outputs = [0xacu8; 11];
            let grant = outputs.as_mut_ptr().add(1).cast::<u32>();
            let decision = outputs.as_mut_ptr().add(5).cast::<NTSTATUS>();
            let close = outputs.as_mut_ptr().add(9);
            let strict = || {
                NtAccessCheckAndAuditAlarm(
                    &name,
                    null_mut(),
                    &name,
                    &name,
                    sd,
                    1,
                    map.as_ptr().cast(),
                    0,
                    grant,
                    decision,
                    close,
                )
            };
            let by_type = |desired, flags| {
                NtAccessCheckByTypeAndAuditAlarm(
                    &name,
                    null_mut(),
                    &name,
                    &name,
                    sd,
                    null(),
                    desired,
                    0,
                    flags,
                    object.as_ptr().cast(),
                    1,
                    map.as_ptr().cast(),
                    0,
                    grant,
                    decision,
                    close,
                )
            };
            let last = teb::last_error();
            assert_eq!(strict(), ntstatus(1309));
            assert_eq!(by_type(1, 1), ntstatus(1309));
            assert_eq!(RtlImpersonateSelf(2), 0);
            assert_eq!(strict(), STATUS_PRIVILEGE_NOT_HELD);
            assert_eq!(
                NtCloseObjectAuditAlarm(&name, null_mut(), 1),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(by_type(1, 0), STATUS_PRIVILEGE_NOT_HELD);
            assert_eq!(by_type(1, 2), STATUS_INVALID_PARAMETER);
            assert_eq!(by_type(0x8000_0000, 1), ntstatus(1360));
            assert_eq!(outputs, [0xac; 11]);
            for (desired, mask, status) in [(1, 1, 0), (2, 0, STATUS_ACCESS_DENIED)] {
                assert_eq!(by_type(desired, 1), 0);
                assert_eq!(grant.read_unaligned(), mask);
                assert_eq!(decision.read_unaligned(), status);
                assert_eq!(close.read(), 0);
                assert_eq!([outputs[0], outputs[10]], [0xac; 2]);
            }
            // Empty object-type list (NULL + 0) is valid; mismatched list/count is invalid.
            assert_eq!(
                NtAccessCheckByTypeAndAuditAlarm(
                    &name,
                    null_mut(),
                    &name,
                    &name,
                    sd,
                    null(),
                    1,
                    0,
                    1,
                    null(),
                    0,
                    map.as_ptr().cast(),
                    0,
                    grant,
                    decision,
                    close,
                ),
                0
            );
            assert_eq!(
                (
                    grant.read_unaligned(),
                    decision.read_unaligned(),
                    close.read()
                ),
                (1, 0, 0)
            );
            assert_eq!(
                NtAccessCheckByTypeAndAuditAlarm(
                    &name,
                    null_mut(),
                    &name,
                    &name,
                    sd,
                    null(),
                    1,
                    0,
                    1,
                    null(),
                    1,
                    map.as_ptr().cast(),
                    0,
                    grant,
                    decision,
                    close,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtAccessCheckByTypeAndAuditAlarm(
                    &name,
                    null_mut(),
                    &name,
                    &name,
                    sd,
                    null(),
                    1,
                    0,
                    1,
                    object.as_ptr().cast(),
                    0,
                    map.as_ptr().cast(),
                    0,
                    grant,
                    decision,
                    close,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(teb::last_error(), last);
        }
    }

    #[test]
    fn guest_cannot_create_an_identity_or_substitute_a_normal_token_for_a_lowbox() {
        unsafe {
            let mut output = 0x77usize as HANDLE;
            let create = |kind, out| {
                NtCreateToken(
                    out,
                    TOKEN_QUERY,
                    null(),
                    kind,
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                )
            };
            assert_eq!(create(1, null_mut()), STATUS_ACCESS_VIOLATION);
            assert_eq!(create(0, &mut output), STATUS_INVALID_PARAMETER);
            assert_eq!(create(1, &mut output), STATUS_PRIVILEGE_NOT_HELD);
            assert!(output.is_null());
            let root = process(ALL);
            let query = process(TOKEN_QUERY);
            let mut package = [0u8; 40];
            package[0] = 1;
            package[1] = 8;
            package[7] = 15;
            package[8] = 2;
            let raw = package.as_mut_ptr();
            let lowbox = |source, count, capabilities, out| {
                NtCreateLowBoxToken(
                    out,
                    source,
                    TOKEN_QUERY,
                    null(),
                    raw,
                    count,
                    capabilities,
                    0,
                    null(),
                )
            };
            output = 0x77usize as HANDLE;
            assert_eq!(
                lowbox(query.0, 0, null(), &mut output),
                STATUS_ACCESS_DENIED
            );
            raw.add(1).write(2);
            assert_eq!(
                lowbox(root.0, 0, null(), &mut output),
                0xc000_a202u32 as i32
            );
            raw.add(1).write(8);
            assert_eq!(
                lowbox(root.0, 1, null(), &mut output),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(lowbox(root.0, 0, null(), &mut output), STATUS_NOT_SUPPORTED);
            assert_eq!(output as usize, 0x77);
        }
    }

    #[test]
    fn duplicate_applies_validated_security_descriptor_and_rejects_named_tokens() {
        unsafe {
            let root = process(ALL);
            let mut attr = [0u8; 48];
            let raw = attr.as_mut_ptr();
            raw.cast::<u32>().write_unaligned(48);

            // Empty ObjectName with NULL RootDirectory is an unnamed token.
            let empty = UNICODE_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            };
            raw.add(16)
                .cast::<*const UNICODE_STRING>()
                .write_unaligned(&empty);
            let mut out = null_mut();
            assert_eq!(NtDuplicateToken(root.0, ALL, raw, 0, 1, &mut out), 0);
            let _unnamed = Token(out);

            // Isolate invalid names from invalid directory handles. A token
            // cannot stand in for the directory when testing an empty name.
            let mut base: Vec<_> = r"\BaseNamedObjects".encode_utf16().collect();
            let bytes = (base.len() * 2) as u16;
            let path = UNICODE_STRING {
                len: bytes,
                max: bytes,
                buf: base.as_mut_ptr(),
            };
            let directory_attr = [48usize, 0, &path as *const _ as usize, 0x40, 0, 0];
            let mut directory = null_mut();
            assert_eq!(
                super::super::NtOpenDirectoryObject(
                    &mut directory,
                    0xf000f,
                    directory_attr.as_ptr().cast()
                ),
                0
            );
            raw.add(8).cast::<HANDLE>().write_unaligned(directory);
            assert_eq!(
                NtDuplicateToken(root.0, ALL, raw, 0, 1, &mut out),
                super::super::STATUS_OBJECT_NAME_INVALID
            );
            assert!(out.is_null());
            assert_eq!(NtClose(directory), 0);
            raw.add(8).cast::<HANDLE>().write_unaligned(root.0);
            let mut label = [b'N' as u16, b'T' as u16];
            let named = UNICODE_STRING {
                len: 4,
                max: 4,
                buf: label.as_mut_ptr(),
            };
            raw.add(16)
                .cast::<*const UNICODE_STRING>()
                .write_unaligned(&named);
            assert_eq!(
                NtDuplicateToken(root.0, ALL, raw, 0, 1, &mut out),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            raw.add(8)
                .cast::<HANDLE>()
                .write_unaligned(0xdeadusize as HANDLE);
            assert_eq!(
                NtDuplicateToken(root.0, ALL, raw, 0, 1, &mut out),
                STATUS_INVALID_HANDLE
            );
            raw.add(8).cast::<HANDLE>().write_unaligned(null_mut());
            assert_eq!(
                NtDuplicateToken(root.0, ALL, raw, 0, 1, &mut out),
                STATUS_NOT_SUPPORTED
            );
            assert!(out.is_null());

            // Clear ObjectName and test SecurityDescriptor validation + application.
            raw.add(16)
                .cast::<*const UNICODE_STRING>()
                .write_unaligned(null());
            raw.add(32)
                .cast::<*const u8>()
                .write_unaligned(1usize as *const u8);
            assert_eq!(
                NtDuplicateToken(root.0, ALL, raw, 0, 1, &mut out),
                STATUS_ACCESS_VIOLATION
            );

            let mut sd = [0u8; 40];
            raw.add(32).cast::<*const u8>().write_unaligned(sd.as_ptr());
            assert_eq!(
                NtDuplicateToken(root.0, ALL, raw, 0, 1, &mut out),
                super::super::STATUS_INVALID_SECURITY_DESCR
            );

            assert_eq!(RtlCreateSecurityDescriptor(sd.as_mut_ptr(), 1), 0);
            // Empty valid SD leaves default security intact even for narrow handles.
            assert_eq!(
                NtDuplicateToken(root.0, TOKEN_QUERY, raw, 0, 1, &mut out),
                0
            );
            let _default_sd = Token(out);

            // SACL requires SeSecurityPrivilege.
            sd[2] |= 0x10; // SE_SACL_PRESENT
            assert_eq!(
                NtDuplicateToken(root.0, ALL, raw, 0, 1, &mut out),
                STATUS_PRIVILEGE_NOT_HELD
            );
            sd[2] &= !0x10;

            // Explicit DACL is applied when the duplicated handle permits WRITE_DAC,
            // and cleanly rejected (without silently dropping it) when it does not.
            let mut acl = null_mut();
            assert_eq!(RtlDefaultNpAcl(&mut acl), 0);
            assert_eq!(RtlSetDaclSecurityDescriptor(sd.as_mut_ptr(), 1, acl, 0), 0);
            assert_eq!(
                NtDuplicateToken(root.0, TOKEN_QUERY, raw, 0, 1, &mut out),
                STATUS_NOT_SUPPORTED
            );
            assert!(out.is_null());
            assert_eq!(NtDuplicateToken(root.0, ALL, raw, 0, 1, &mut out), 0);
            let secured = Token(out);
            let mut buf = [0u8; 132];
            let mut len = 0;
            assert_eq!(
                NtQuerySecurityObject(secured.0, 4, buf.as_mut_ptr(), 132, &mut len),
                0
            );
            assert_eq!(len, 132);
            let mut expected = [0u8; 112];
            std::ptr::copy_nonoverlapping(acl, expected.as_mut_ptr(), 112);
            assert_eq!(&buf[20..132], &expected);
            assert_ne!(RtlFreeHeap(crate::heap::process_heap(), 0, acl.cast()), 0);
        }
    }

    #[test]
    fn security_object_validates_handle_info_and_reports_absent_descriptor_stores() {
        unsafe {
            let mut len = 0x55;
            assert_eq!(
                NtQuerySecurityObject(null_mut(), 4, null_mut(), 0, &mut len),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtQuerySecurityObject(CURRENT_PROCESS, 0, null_mut(), 0, &mut len),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtQuerySecurityObject(CURRENT_PROCESS, 8, null_mut(), 0, &mut len),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                NtQuerySecurityObject(CURRENT_PROCESS, 4, null_mut(), 0, &mut len),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(len, 0x55);

            let mut sd = [0u8; 40];
            assert_eq!(RtlCreateSecurityDescriptor(sd.as_mut_ptr(), 1), 0);
            assert_eq!(
                RtlSetDaclSecurityDescriptor(sd.as_mut_ptr(), 1, null_mut(), 0),
                0
            );
            assert_eq!(
                NtSetSecurityObject(null_mut(), 4, sd.as_ptr()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtSetSecurityObject(CURRENT_THREAD, 8, sd.as_ptr()),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                NtSetSecurityObject(CURRENT_THREAD, 4, sd.as_ptr()),
                STATUS_NOT_SUPPORTED
            );

            let mut reserve = null_mut();
            assert_eq!(
                super::super::NtAllocateReserveObject(&mut reserve, null(), 0),
                0
            );
            assert_eq!(
                NtQuerySecurityObject(reserve, 8, null_mut(), 0, &mut len),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                NtQuerySecurityObject(reserve, 4, null_mut(), 0, &mut len),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtSetSecurityObject(reserve, 4, sd.as_ptr()),
                STATUS_NOT_SUPPORTED
            );
            assert!(handles::close(reserve));
        }
    }
}
