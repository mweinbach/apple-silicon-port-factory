//! Local name translation for well-known Windows SIDs and privilege LUIDs.
//! These functions never query a directory or change a privilege.
//!
//! Adapted from Wine 12.0-rc2 dlls/{advapi32,kernelbase}/security.c
//! (Copyright 1999-2000 Juergen Schmied, 2003 CodeWeavers Inc.,
//! Ulrich Czekalla, 2006 Robert Reif), dlls/advapi32/lsa.c (Copyright
//! 1999 Juergen Schmied, 2002 Andriy Palamarchuk, 2004 Mike McCormack,
//! 2005 Hans Leidekker), and include/{winnt,winternl}.h.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::{strings, teb};
use std::ptr;

const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;

pub unsafe extern "win64" fn LsaNtStatusToWinError(status: NTSTATUS) -> u32 {
    crate::ntdll::RtlNtStatusToDosError(status)
}

pub unsafe extern "win64" fn IsTokenRestricted(token: HANDLE) -> BOOL {
    // The query must still check token access for an empty restricted list.
    let mut header = [0u8; 8];
    let mut size = 0;
    if GetTokenInformation(token, 11, header.as_mut_ptr(), 8, &mut size) != 0 {
        return (u32::from_le_bytes(header[..4].try_into().unwrap()) != 0) as BOOL;
    }
    if teb::last_error() != ERROR_INSUFFICIENT_BUFFER || size < 8 {
        return FALSE;
    }
    let mut groups = vec![0u8; size as usize];
    if GetTokenInformation(token, 11, groups.as_mut_ptr(), size, &mut size) == 0 {
        return FALSE;
    }
    (u32::from_le_bytes(groups[..4].try_into().unwrap()) != 0) as BOOL
}

unsafe fn privilege_value(system: Option<String>, name: Option<String>, luid: *mut u64) -> BOOL {
    if !is_local_machine(system.as_deref()) {
        return err(RPC_S_SERVER_UNAVAILABLE, FALSE);
    }
    if luid.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(name) = name else {
        return err(ERROR_NO_SUCH_PRIVILEGE, FALSE);
    };
    let Some(&(_, value)) = PRIVILEGES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(&name))
    else {
        return err(ERROR_NO_SUCH_PRIVILEGE, FALSE);
    };
    luid.write_unaligned(u64::from(value));
    TRUE
}

pub unsafe extern "win64" fn LookupPrivilegeValueA(
    system: LPCSTR,
    name: LPCSTR,
    luid: *mut u64,
) -> BOOL {
    privilege_value(
        strings::from_ansi_opt(system),
        strings::from_ansi_opt(name),
        luid,
    )
}

pub unsafe extern "win64" fn LookupPrivilegeValueW(
    system: LPCWSTR,
    name: LPCWSTR,
    luid: *mut u64,
) -> BOOL {
    privilege_value(
        strings::from_wide_opt(system),
        strings::from_wide_opt(name),
        luid,
    )
}

unsafe fn privilege_name(
    system: Option<String>,
    luid: *const u64,
    name: *mut u8,
    size: *mut u32,
    wide: bool,
) -> BOOL {
    if !is_local_machine(system.as_deref()) {
        return err(RPC_S_SERVER_UNAVAILABLE, FALSE);
    }
    if luid.is_null() || size.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let id = luid.read_unaligned();
    let Some(&(privilege, _)) = PRIVILEGES.iter().find(|(_, value)| u64::from(*value) == id) else {
        return err(ERROR_NO_SUCH_PRIVILEGE, FALSE);
    };
    let cap = size.read_unaligned() as usize;
    let (ok, len) = if wide {
        strings::write_wide_buf(privilege, name.cast(), cap)
    } else {
        strings::write_ansi_buf(privilege, name, cap)
    };
    size.write_unaligned(len as u32);
    if ok {
        TRUE
    } else {
        err(ERROR_INSUFFICIENT_BUFFER, FALSE)
    }
}

pub unsafe extern "win64" fn LookupPrivilegeNameA(
    system: LPCSTR,
    luid: *const u64,
    name: LPSTR,
    size: *mut u32,
) -> BOOL {
    privilege_name(strings::from_ansi_opt(system), luid, name, size, false)
}

pub unsafe extern "win64" fn LookupPrivilegeNameW(
    system: LPCWSTR,
    luid: *const u64,
    name: LPWSTR,
    size: *mut u32,
) -> BOOL {
    privilege_name(
        strings::from_wide_opt(system),
        luid,
        name.cast(),
        size,
        true,
    )
}

// The guest account catalog is in English. Use its real language identifier
// for the system-language fallback described by MS-LSAD 3.1.4.8.4.
// Labels follow the Microsoft Windows user rights assignment policy names.
pub(super) const DISPLAY_LANGID: u16 = 0x0409;

pub(super) fn privilege_display_name(name: &str) -> Option<&'static str> {
    let &(_, luid) = PRIVILEGES
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))?;
    Some(match luid {
        2 => "Create a token object",
        3 => "Replace a process level token",
        4 => "Lock pages in memory",
        5 => "Adjust memory quotas for a process",
        6 => "Add workstations to domain",
        7 => "Act as part of the operating system",
        8 => "Manage auditing and security log",
        9 => "Take ownership of files or other objects",
        10 => "Load and unload device drivers",
        11 => "Profile system performance",
        12 => "Change the system time",
        13 => "Profile single process",
        14 => "Increase scheduling priority",
        15 => "Create a pagefile",
        16 => "Create permanent shared objects",
        17 => "Back up files and directories",
        18 => "Restore files and directories",
        19 => "Shut down the system",
        20 => "Debug programs",
        21 => "Generate security audits",
        22 => "Modify firmware environment values",
        23 => "Bypass traverse checking",
        24 => "Force shutdown from a remote system",
        25 => "Remove computer from docking station",
        26 => "Synchronize directory service data",
        27 => "Enable computer and user accounts to be trusted for delegation",
        28 => "Perform volume maintenance tasks",
        29 => "Impersonate a client after authentication",
        30 => "Create global objects",
        31 => "Access Credential Manager as a trusted caller",
        32 => "Modify an object label",
        33 => "Increase a process working set",
        34 => "Change the time zone",
        35 => "Create symbolic links",
        36 => "Obtain an impersonation token for another user in the same session",
        _ => return None,
    })
}

unsafe fn lookup_display(
    system: Option<String>,
    name: Option<String>,
    output: *mut u8,
    length: *mut u32,
    language: *mut u32,
    wide: bool,
) -> BOOL {
    if !is_local_machine(system.as_deref()) {
        return err(RPC_S_SERVER_UNAVAILABLE, FALSE);
    }
    if length.is_null()
        || language.is_null()
        || !trustee::valid_outputs(&[(length as usize, 4), (language as usize, 4)])
    {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(label) = name.as_deref().and_then(privilege_display_name) else {
        return err(ERROR_NO_SUCH_PRIVILEGE, FALSE);
    };
    let capacity = length.read_unaligned() as usize;
    if output.is_null() || capacity <= label.len() {
        length.write_unaligned((label.len() + 1) as u32);
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    let bytes = (label.len() + 1) * if wide { 2 } else { 1 };
    if !trustee::valid_outputs(&[
        (output as usize, bytes),
        (length as usize, 4),
        (language as usize, 4),
    ]) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    put_account_text(label, output, wide);
    length.write_unaligned(label.len() as u32);
    language.write_unaligned(u32::from(DISPLAY_LANGID));
    TRUE
}

pub unsafe extern "win64" fn LookupPrivilegeDisplayNameA(
    system: LPCSTR,
    name: LPCSTR,
    output: LPSTR,
    length: *mut u32,
    language: *mut u32,
) -> BOOL {
    lookup_display(
        strings::from_ansi_opt(system),
        strings::from_ansi_opt(name),
        output,
        length,
        language,
        false,
    )
}

pub unsafe extern "win64" fn LookupPrivilegeDisplayNameW(
    system: LPCWSTR,
    name: LPCWSTR,
    output: LPWSTR,
    length: *mut u32,
    language: *mut u32,
) -> BOOL {
    lookup_display(
        strings::from_wide_opt(system),
        strings::from_wide_opt(name),
        output.cast(),
        length,
        language,
        true,
    )
}

const ALIAS: u32 = 4;
const DOMAIN: u32 = 3;
const WELL_KNOWN_GROUP: u32 = 5;
const NT: &str = "NT AUTHORITY";
const BUILTIN: &str = "BUILTIN";

// WELL_KNOWN_SID_TYPE, account, domain, SID_NAME_USE. The runtime already
// uses S-1-5-1000 as its guest user SID, so do not label it Other Organization.
pub(super) const ACCOUNTS: &[(u32, &str, &str, u32)] = &[
    (0, "NULL SID", "", WELL_KNOWN_GROUP),
    (1, "Everyone", "", WELL_KNOWN_GROUP),
    (2, "LOCAL", "", WELL_KNOWN_GROUP),
    (3, "CREATOR OWNER", "", WELL_KNOWN_GROUP),
    (4, "CREATOR GROUP", "", WELL_KNOWN_GROUP),
    (5, "CREATOR OWNER SERVER", "", WELL_KNOWN_GROUP),
    (6, "CREATOR GROUP SERVER", "", WELL_KNOWN_GROUP),
    (7, "NT Pseudo Domain", "NT Pseudo Domain", DOMAIN),
    (8, "DIALUP", NT, WELL_KNOWN_GROUP),
    (9, "NETWORK", NT, WELL_KNOWN_GROUP),
    (10, "BATCH", NT, WELL_KNOWN_GROUP),
    (11, "INTERACTIVE", NT, WELL_KNOWN_GROUP),
    (12, "SERVICE", NT, WELL_KNOWN_GROUP),
    (13, "ANONYMOUS LOGON", NT, WELL_KNOWN_GROUP),
    (14, "PROXY", NT, WELL_KNOWN_GROUP),
    (15, "ENTERPRISE DOMAIN CONTROLLERS", NT, WELL_KNOWN_GROUP),
    (16, "SELF", NT, WELL_KNOWN_GROUP),
    (17, "Authenticated Users", NT, WELL_KNOWN_GROUP),
    (18, "RESTRICTED", NT, WELL_KNOWN_GROUP),
    (19, "TERMINAL SERVER USER", NT, WELL_KNOWN_GROUP),
    (20, "REMOTE INTERACTIVE LOGON", NT, WELL_KNOWN_GROUP),
    (22, "SYSTEM", NT, WELL_KNOWN_GROUP),
    (23, "LOCAL SERVICE", NT, WELL_KNOWN_GROUP),
    (24, "NETWORK SERVICE", NT, WELL_KNOWN_GROUP),
    (25, BUILTIN, BUILTIN, DOMAIN),
    (26, "Administrators", BUILTIN, ALIAS),
    (27, "Users", BUILTIN, ALIAS),
    (28, "Guests", BUILTIN, ALIAS),
    (29, "Power Users", BUILTIN, ALIAS),
    (30, "Account Operators", BUILTIN, ALIAS),
    (31, "Server Operators", BUILTIN, ALIAS),
    (32, "Print Operators", BUILTIN, ALIAS),
    (33, "Backup Operators", BUILTIN, ALIAS),
    (34, "Replicators", BUILTIN, ALIAS),
    (35, "Pre-Windows 2000 Compatible Access", BUILTIN, ALIAS),
    (36, "Remote Desktop Users", BUILTIN, ALIAS),
    (37, "Network Configuration Operators", BUILTIN, ALIAS),
    (51, "NTLM Authentication", NT, WELL_KNOWN_GROUP),
    (52, "Digest Authentication", NT, WELL_KNOWN_GROUP),
    (53, "SChannel Authentication", NT, WELL_KNOWN_GROUP),
    (54, "This Organization", NT, WELL_KNOWN_GROUP),
    (57, "Performance Monitor Users", BUILTIN, ALIAS),
    (58, "Performance Log Users", BUILTIN, ALIAS),
    (
        84,
        "ALL APPLICATION PACKAGES",
        "APPLICATION PACKAGE AUTHORITY",
        WELL_KNOWN_GROUP,
    ),
];

pub(super) fn known_sid(data: &[u8]) -> Option<(String, String, u32)> {
    type Entry = (&'static str, &'static str, u32);
    static INDEX: std::sync::LazyLock<std::collections::HashMap<Vec<u8>, Entry>> =
        std::sync::LazyLock::new(|| {
            ACCOUNTS
                .iter()
                .filter_map(|&(kind, name, domain, usage)| {
                    Some((sid::fixed_sid(kind)?, (name, domain, usage)))
                })
                .collect()
        });
    INDEX.get(data)
        .map(|&(name, domain, usage)| (name.to_owned(), domain.to_owned(), usage))
        .or_else(|| super::policy::sidmap::lookup_sid(data))
}

pub(super) fn known_account(value: &str) -> Option<(Vec<u8>, String, u32)> {
    let (qualifier, name) = match value.split_once('\\') {
        Some((domain, account)) => (Some(domain), account),
        None => (None, value),
    };
    let Some(&(kind, _, domain, usage)) = ACCOUNTS.iter().find(|&&(kind, account, domain, _)| {
        qualifier.is_none_or(|q| q.eq_ignore_ascii_case(domain))
            && (account.eq_ignore_ascii_case(name)
                || (kind == 23 && name.eq_ignore_ascii_case("LOCALSERVICE"))
                || (kind == 24 && name.eq_ignore_ascii_case("NETWORKSERVICE")))
    }) else {
        return super::policy::sidmap::lookup_account(value);
    };
    Some((sid::fixed_sid(kind)?, domain.to_owned(), usage))
}

fn account_units(text: &str, wide: bool) -> usize {
    if wide { text.encode_utf16().count() } else { text.len() }
}

unsafe fn put_account_text(text: &str, out: *mut u8, wide: bool) {
    if !out.is_null() {
        if wide {
            strings::write_wide_buf(text, out.cast(), account_units(text, true) + 1);
        } else {
            strings::write_ansi_buf(text, out, text.len() + 1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn lookup_name(
    system: Option<String>,
    name: Option<String>,
    sid_out: *mut u8,
    sid_size: *mut u32,
    domain_out: *mut u8,
    domain_size: *mut u32,
    usage: *mut u32,
    wide: bool,
) -> BOOL {
    if !is_local_machine(system.as_deref()) {
        return err(RPC_S_SERVER_UNAVAILABLE, FALSE);
    }
    if sid_size.is_null() || domain_size.is_null() || usage.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let text = name.as_deref().filter(|s| !s.is_empty()).unwrap_or(BUILTIN);
    let Some((data, domain, kind)) = known_account(text) else {
        return err(ERROR_NONE_MAPPED, FALSE);
    };
    let sid_cap = sid_size.read_unaligned() as usize;
    let domain_cap = domain_size.read_unaligned() as usize;
    sid_size.write_unaligned(data.len() as u32);
    let units = account_units(&domain, wide);
    if sid_cap < data.len() || domain_cap <= units {
        domain_size.write_unaligned(units as u32 + 1);
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    if !sid_out.is_null() {
        ptr::copy_nonoverlapping(data.as_ptr(), sid_out, data.len());
    }
    put_account_text(&domain, domain_out, wide);
    domain_size.write_unaligned(units as u32);
    usage.write_unaligned(kind);
    TRUE
}

pub unsafe extern "win64" fn LookupAccountNameA(
    system: LPCSTR,
    name: LPCSTR,
    sid: *mut u8,
    bytes: *mut u32,
    domain: LPSTR,
    chars: *mut u32,
    usage: *mut u32,
) -> BOOL {
    lookup_name(
        strings::from_ansi_opt(system),
        strings::from_ansi_opt(name),
        sid,
        bytes,
        domain,
        chars,
        usage,
        false,
    )
}

pub unsafe extern "win64" fn LookupAccountNameW(
    system: LPCWSTR,
    name: LPCWSTR,
    sid: *mut u8,
    bytes: *mut u32,
    domain: LPWSTR,
    chars: *mut u32,
    usage: *mut u32,
) -> BOOL {
    lookup_name(
        strings::from_wide_opt(system),
        strings::from_wide_opt(name),
        sid,
        bytes,
        domain.cast(),
        chars,
        usage,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
unsafe fn lookup_sid(
    system: Option<String>,
    sid: *const u8,
    account: *mut u8,
    account_size: *mut u32,
    domain: *mut u8,
    domain_size: *mut u32,
    usage: *mut u32,
    wide: bool,
) -> BOOL {
    if !is_local_machine(system.as_deref()) {
        return err(RPC_S_SERVER_UNAVAILABLE, FALSE);
    }
    if account_size.is_null() || domain_size.is_null() || usage.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if IsValidSid(sid) == 0 {
        return err(ERROR_INVALID_SID, FALSE);
    }
    let Ok(bytes) = read_sid_bytes(sid) else {
        return err(ERROR_INVALID_SID, FALSE);
    };
    let Some((name, group, kind)) = known_sid(&bytes) else {
        return err(ERROR_NONE_MAPPED, FALSE);
    };
    let ac = account_size.read_unaligned() as usize;
    let dc = domain_size.read_unaligned() as usize;
    let n = account_units(&name, wide);
    let d = account_units(&group, wide);
    if ac <= n || (dc <= d && !group.is_empty()) {
        account_size.write_unaligned(n as u32 + 1);
        domain_size.write_unaligned(d as u32 + 1);
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    put_account_text(&name, account, wide);
    if dc != 0 {
        put_account_text(&group, domain, wide);
    }
    account_size.write_unaligned(n as u32);
    domain_size.write_unaligned(d as u32 + u32::from(dc == 0));
    usage.write_unaligned(kind);
    TRUE
}

pub unsafe extern "win64" fn LookupAccountSidA(
    system: LPCSTR,
    sid: *const u8,
    name: LPSTR,
    name_size: *mut u32,
    domain: LPSTR,
    domain_size: *mut u32,
    usage: *mut u32,
) -> BOOL {
    lookup_sid(
        strings::from_ansi_opt(system),
        sid,
        name,
        name_size,
        domain,
        domain_size,
        usage,
        false,
    )
}

pub unsafe extern "win64" fn LookupAccountSidW(
    system: LPCWSTR,
    sid: *const u8,
    name: LPWSTR,
    name_size: *mut u32,
    domain: LPWSTR,
    domain_size: *mut u32,
    usage: *mut u32,
) -> BOOL {
    lookup_sid(
        strings::from_wide_opt(system),
        sid,
        name.cast(),
        name_size,
        domain.cast(),
        domain_size,
        usage,
        true,
    )
}

pub unsafe extern "win64" fn LookupAccountSidLocalA(
    sid: *const u8,
    name: LPSTR,
    name_size: *mut u32,
    domain: LPSTR,
    domain_size: *mut u32,
    usage: *mut u32,
) -> BOOL {
    LookupAccountSidA(
        ptr::null(),
        sid,
        name,
        name_size,
        domain,
        domain_size,
        usage,
    )
}

pub unsafe extern "win64" fn LookupAccountSidLocalW(
    sid: *const u8,
    name: LPWSTR,
    name_size: *mut u32,
    domain: LPWSTR,
    domain_size: *mut u32,
    usage: *mut u32,
) -> BOOL {
    LookupAccountSidW(
        ptr::null(),
        sid,
        name,
        name_size,
        domain,
        domain_size,
        usage,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn display_labels_size_and_write_language_only_on_success() {
        unsafe {
            let ansi: unsafe extern "win64" fn(LPCSTR, LPCSTR, LPSTR, *mut u32, *mut u32) -> BOOL =
                LookupPrivilegeDisplayNameA;
            let wide: unsafe extern "win64" fn(
                LPCWSTR,
                LPCWSTR,
                LPWSTR,
                *mut u32,
                *mut u32,
            ) -> BOOL = LookupPrivilegeDisplayNameW;
            assert_eq!(
                crate::lookup("advapi32.dll", "LookupPrivilegeDisplayNameA"),
                Some(ansi as *const ())
            );
            assert_eq!(
                crate::lookup("advapi32.dll", "LookupPrivilegeDisplayNameW"),
                Some(wide as *const ())
            );
            let mut slots = [0xffu8; 10];
            let length = slots.as_mut_ptr().add(1).cast::<u32>();
            let language = slots.as_mut_ptr().add(5).cast::<u32>();
            let label = "Force shutdown from a remote system";
            let input = b"seremoteshutdownprivilege\0";
            length.write_unaligned(label.len() as u32);
            let mut out = [0xccu8; 96];
            assert_eq!(
                ansi(null(), input.as_ptr(), out.as_mut_ptr(), length, language),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(length.read_unaligned() as usize, label.len() + 1);
            assert_eq!(language.read_unaligned(), u32::MAX);
            assert_eq!(out, [0xcc; 96]);
            assert_eq!(
                ansi(null(), input.as_ptr(), out.as_mut_ptr(), length, language),
                TRUE
            );
            assert_eq!(language.read_unaligned(), 0x409);
            assert_eq!(length.read_unaligned() as usize, label.len());
            assert_eq!(strings::from_ansi(out.as_ptr()), label);
            assert_eq!(out[label.len() + 1], 0xcc);
            let name = strings::to_wide_z("SeTimeZonePrivilege");
            let dest = out.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(wide(null(), name.as_ptr(), dest, length, language), TRUE);
            assert_eq!(strings::from_wide(dest), "Change the time zone");
            assert_eq!(language.read_unaligned(), 0x409);
            assert_eq!(slots[9], 0xff);
            let no_name = b"madeup\0";
            assert_eq!(
                ansi(null(), no_name.as_ptr(), null_mut(), length, language),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NO_SUCH_PRIVILEGE);
        }
    }

    #[test]
    fn restricted_sid_query_requires_a_live_queryable_token() {
        unsafe {
            assert_eq!(
                crate::lookup("advapi32.dll", "IsTokenRestricted"),
                Some(IsTokenRestricted as *const ())
            );
            let mut token = null_mut();
            assert_eq!(
                OpenProcessToken(handles::CURRENT_PROCESS, 0x8, &mut token),
                TRUE
            );
            teb::set_last_error(0x5eed);
            assert_eq!(IsTokenRestricted(token), FALSE);
            assert_eq!(teb::last_error(), 0x5eed);
            assert!(handles::close(token));
            assert_eq!(IsTokenRestricted(token), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                OpenProcessToken(handles::CURRENT_PROCESS, 0x10, &mut token),
                TRUE
            );
            assert_eq!(IsTokenRestricted(token), FALSE);
            assert_eq!(teb::last_error(), ERROR_ACCESS_DENIED);
            assert!(handles::close(token));
        }
    }

    #[test]
    fn privilege_name_roundtrip_checks_both_halves_and_byte_alignment() {
        unsafe {
            assert_eq!(
                crate::lookup("advapi32.dll", "LookupPrivilegeNameW"),
                Some(LookupPrivilegeNameW as *const ())
            );
            let mut bytes = [0u8; 16];
            let id = bytes.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(AllocateLocallyUniqueId(id), TRUE);
            let first = id.read_unaligned();
            assert_eq!(AllocateLocallyUniqueId(id), TRUE);
            assert_ne!(id.read_unaligned(), first);
            let size = bytes.as_mut_ptr().add(9).cast::<u32>();
            assert_eq!(
                LookupPrivilegeValueA(null(), b"setimezoneprivilege\0".as_ptr(), id),
                TRUE
            );
            assert_eq!(id.read_unaligned(), 34);
            assert_eq!(LookupPrivilegeNameW(null(), id, null_mut(), size), FALSE);
            assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(
                size.read_unaligned() as usize,
                "SeTimeZonePrivilege".len() + 1
            );
            let mut out = [0xffu8; 80];
            let name = out.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(LookupPrivilegeNameW(null(), id, name, size), TRUE);
            assert_eq!(strings::from_wide(name), "SeTimeZonePrivilege");
            assert_eq!(size.read_unaligned() as usize, "SeTimeZonePrivilege".len());
            id.write_unaligned(34 | (1 << 32));
            assert_eq!(LookupPrivilegeNameA(null(), id, null_mut(), size), FALSE);
            assert_eq!(teb::last_error(), ERROR_NO_SUCH_PRIVILEGE);
            assert_eq!(
                LsaNtStatusToWinError(0xc000000du32 as NTSTATUS),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(LsaNtStatusToWinError(0xc0ff1111u32 as NTSTATUS), 317);
        }
    }

    #[test]
    fn known_account_ansi_to_wide_uses_exact_capacities_and_domain() {
        unsafe {
            assert_eq!(
                crate::lookup("advapi32.dll", "LookupAccountSidLocalW"),
                Some(LookupAccountSidLocalW as *const ())
            );
            let who = b"builtin\\users\0";
            let (mut bytes, mut chars, mut usage) = (0, 0, !0);
            assert_eq!(
                LookupAccountNameA(
                    null(),
                    who.as_ptr(),
                    null_mut(),
                    &mut bytes,
                    null_mut(),
                    &mut chars,
                    &mut usage
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!((bytes, chars, usage), (16, 8, !0));
            let mut sid = [0u8; 17];
            let mut domain = [0u8; 8];
            let ptr = sid.as_mut_ptr().add(1);
            assert_eq!(
                LookupAccountNameA(
                    null(),
                    who.as_ptr(),
                    ptr,
                    &mut bytes,
                    domain.as_mut_ptr(),
                    &mut chars,
                    &mut usage
                ),
                TRUE
            );
            assert_eq!(domain, *b"BUILTIN\0");
            assert_eq!(usage, ALIAS);
            assert_eq!(&sid[1..], build_sid(5, &[32, 545]));
            let mut name_size = 0;
            chars = 0;
            assert_eq!(
                LookupAccountSidLocalW(
                    ptr,
                    null_mut(),
                    &mut name_size,
                    null_mut(),
                    &mut chars,
                    &mut usage
                ),
                FALSE
            );
            assert_eq!((name_size, chars), (6, 8));
            let mut wide = [0u8; 32];
            let name = wide.as_mut_ptr().add(1).cast::<u16>();
            let group = wide.as_mut_ptr().add(13).cast::<u16>();
            assert_eq!(
                LookupAccountSidLocalW(ptr, name, &mut name_size, group, &mut chars, &mut usage),
                TRUE
            );
            assert_eq!(
                (strings::from_wide(name), strings::from_wide(group)),
                ("Users".to_owned(), "BUILTIN".to_owned())
            );
            assert_eq!((name_size, chars), (5, 7));
            assert_eq!(
                LookupAccountSidA(
                    b"remote-invalid\0".as_ptr(),
                    ptr,
                    null_mut(),
                    &mut name_size,
                    null_mut(),
                    &mut chars,
                    &mut usage
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), RPC_S_SERVER_UNAVAILABLE);
            assert_eq!(
                LookupAccountNameA(
                    null(),
                    b"NT AUTHORITY\\Users\0".as_ptr(),
                    ptr,
                    &mut bytes,
                    domain.as_mut_ptr(),
                    &mut chars,
                    &mut usage
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NONE_MAPPED);
        }
    }
}
