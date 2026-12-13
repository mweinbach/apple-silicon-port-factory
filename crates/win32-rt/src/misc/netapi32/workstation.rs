//! Workstation join and computer-name operations (lmjoin.h, MS-WKST
//! 3.2.4.13 through 3.2.4.21 and Appendix B). The guest is a standalone
//! workstation. Only its in-process workgroup name can change. Domain
//! credentials are never read or passed to any directory or host service.

use super::*;
use crate::misc::iphlpapi::admin::can_write;
use crate::misc::mswsock::storage::{string, writable};

const NERR_SETUP_NOT_JOINED: DWORD = NERR_BASE + 592;
const NERR_INVALID_WORKGROUP_NAME: DWORD = NERR_BASE + 595;
const NETSETUP_JOIN_DOMAIN: DWORD = 1;
const NETSETUP_IGNORE_UNSUPPORTED_FLAGS: DWORD = 0x1000_0000;
const NET_IGNORE_UNSUPPORTED_FLAGS: DWORD = 1;
const INVALID_FLAGS: DWORD = 1004;

unsafe fn authorized(server: LPCWSTR) -> Result<(), DWORD> {
    local_request(server)?;
    if can_write() {
        Ok(())
    } else {
        Err(ERROR_ACCESS_DENIED)
    }
}

fn valid_group(value: &str, local: &str) -> Result<(), DWORD> {
    // MS-WKST 3.2.4.16. Check conflicts in the guest namespace only.
    if !(1..=15).contains(&value.encode_utf16().count())
        || value.chars().all(|ch| matches!(ch, ' ' | '.'))
        || value
            .chars()
            .any(|ch| ch < ' ' || "\"/\\[]:|<>+=;,?".contains(ch))
        || accounts::compare(value, local).is_eq()
    {
        return Err(NERR_INVALID_WORKGROUP_NAME);
    }
    if value.contains('*') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn join_group(value: String) -> DWORD {
    if let Err(e) = valid_group(&value, &host_computer_name()) {
        return e;
    }
    *WORKGROUP.lock().unwrap() = Some(value);
    NERR_SUCCESS
}

unsafe fn controller(server: LPCWSTR, domain: LPCWSTR) -> DWORD {
    // Never manufacture a directory result from the local workgroup.
    let mut result = std::ptr::null_mut();
    let status = DsGetDcNameW(
        server,
        domain,
        std::ptr::null(),
        std::ptr::null(),
        0x1000,
        &mut result,
    );
    if status == NERR_SUCCESS {
        NetApiBufferFree(result.cast());
        return ERROR_NOT_SUPPORTED;
    }
    status
}

pub unsafe extern "win64" fn NetJoinDomain(
    server: LPCWSTR,
    domain: LPCWSTR,
    organizational_unit: LPCWSTR,
    account: LPCWSTR,
    password: LPCWSTR,
    options: DWORD,
) -> DWORD {
    if domain.is_null() || (account.is_null() && !password.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = authorized(server) {
        return e;
    }
    let Ok(name) = string(domain.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if options & NETSETUP_JOIN_DOMAIN != 0 {
        if name.is_empty() {
            return ERROR_INVALID_PARAMETER;
        }
        return controller(server, domain);
    }
    if !organizational_unit.is_null() || !account.is_null() || !password.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if options != 0 && options & NETSETUP_IGNORE_UNSUPPORTED_FLAGS == 0 {
        return ERROR_NOT_SUPPORTED;
    }
    join_group(name)
}

pub unsafe extern "win64" fn NetUnjoinDomain(
    server: LPCWSTR,
    account: LPCWSTR,
    password: LPCWSTR,
    _options: DWORD,
) -> DWORD {
    if account.is_null() && !password.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = authorized(server) {
        return e;
    }
    // MS-WKST 3.2.4.14 checks DomainSid before checking option flags.
    NERR_SETUP_NOT_JOINED
}

pub unsafe extern "win64" fn NetRenameMachineInDomain(
    server: LPCWSTR,
    name: LPCWSTR,
    account: LPCWSTR,
    password: LPCWSTR,
    _options: DWORD,
) -> DWORD {
    if name.is_null() || (account.is_null() && !password.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = authorized(server) {
        return e;
    }
    NERR_SETUP_NOT_JOINED
}

pub unsafe extern "win64" fn NetGetJoinableOUs(
    server: LPCWSTR,
    domain: LPCWSTR,
    account: LPCWSTR,
    password: LPCWSTR,
    count: *mut DWORD,
    output: *mut *mut LPWSTR,
) -> DWORD {
    if account.is_null() != password.is_null()
        || writable(count, 1).is_err()
        || writable(output, 1).is_err()
        || !matches!(string(domain.cast(),true),Ok(s) if !s.is_empty())
    {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = local_request(server) {
        return e;
    }
    controller(server, domain)
}

// The MS-WKST product notes 104, 111, 118 and 123 specify the client SKU
// restriction on alternate computer names. The admin check precedes it.
// No DNS aliases or machine accounts are created by Windows Professional.
unsafe fn alternate(server: LPCWSTR, reserved: DWORD) -> DWORD {
    if reserved != 0 && reserved & NET_IGNORE_UNSUPPORTED_FLAGS == 0 {
        return INVALID_FLAGS;
    }
    if let Err(e) = authorized(server) {
        return e;
    }
    let mut product = 0;
    if crate::ntdll::RtlGetNtProductType(&mut product) != 0 && product == 1 {
        return ERROR_NOT_SUPPORTED;
    }
    // A server SKU requires a running Workstation service.
    NERR_WKSTA_NOT_STARTED
}

pub unsafe extern "win64" fn NetAddAlternateComputerName(
    server: LPCWSTR,
    name: LPCWSTR,
    _account: LPCWSTR,
    _password: LPCWSTR,
    reserved: DWORD,
) -> DWORD {
    if name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    alternate(server, reserved)
}

pub unsafe extern "win64" fn NetRemoveAlternateComputerName(
    server: LPCWSTR,
    name: LPCWSTR,
    _account: LPCWSTR,
    _password: LPCWSTR,
    reserved: DWORD,
) -> DWORD {
    if name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    alternate(server, reserved)
}

pub unsafe extern "win64" fn NetSetPrimaryComputerName(
    server: LPCWSTR,
    name: LPCWSTR,
    _account: LPCWSTR,
    _password: LPCWSTR,
    reserved: DWORD,
) -> DWORD {
    if name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    alternate(server, reserved)
}

pub unsafe extern "win64" fn NetEnumerateComputerNames(
    server: LPCWSTR,
    kind: DWORD,
    reserved: DWORD,
    count: *mut DWORD,
    output: *mut *mut LPWSTR,
) -> DWORD {
    if kind >= 3 || writable(count, 1).is_err() || writable(output, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    alternate(server, reserved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    #[test]
    fn workgroup_changes_are_visible_to_netapi_and_dsrole_but_never_join_a_domain() {
        struct Restore(Option<String>);
        impl Drop for Restore {
            fn drop(&mut self) {
                *WORKGROUP.lock().unwrap() = self.0.take();
            }
        }
        unsafe {
            let _restore = Restore(WORKGROUP.lock().unwrap().clone());
            assert_eq!(
                join_group(host_computer_name()),
                NERR_INVALID_WORKGROUP_NAME
            );
            assert_eq!(join_group("bad/name".into()), NERR_INVALID_WORKGROUP_NAME);
            assert_eq!(join_group("TESTGROUP".into()), 0);
            let mut name = null_mut();
            let mut status = 0;
            assert_eq!(NetGetJoinInformation(null(), &mut name, &mut status), 0);
            assert_eq!(status, NET_SETUP_WORKGROUP_NAME);
            assert_eq!(read_wide_z(name, 16), "TESTGROUP");
            assert_eq!(NetApiBufferFree(name.cast()), 0);
            let mut buf = null_mut();
            assert_eq!(NetWkstaGetInfo(null(), 100, &mut buf), 0);
            let wk = buf.cast::<WkstaInfo100>().read_unaligned();
            assert_eq!(read_wide_z(wk.wki100_langroup, 16), "TESTGROUP");
            assert_eq!(NetApiBufferFree(buf.cast()), 0);
            let mut raw = null_mut();
            use crate::misc::dsrole::*;
            assert_eq!(DsRoleGetPrimaryDomainInformation(null(), 1, &mut raw), 0);
            let role = raw.cast::<DsRolePrimaryDomainInfoBasic>().read_unaligned();
            assert_eq!(read_wide_z(role.domain_name_flat, 16), "TESTGROUP");
            assert!(role.domain_name_dns.is_null() && role.domain_forest_name.is_null());
            DsRoleFreeMemory(raw.cast());
            let other = to_wide_z("ANOTHER");
            if !can_write() {
                assert_eq!(
                    NetJoinDomain(null(), other.as_ptr(), null(), null(), null(), 0),
                    ERROR_ACCESS_DENIED
                );
                assert_eq!(workgroup(), "TESTGROUP");
            }
        }
    }

    #[test]
    fn directory_failures_do_not_publish_outputs_or_require_credentials() {
        unsafe {
            let mut count = 77;
            let mut out = 1usize as *mut LPWSTR;
            let domain = to_wide_z("test.invalid");
            assert_eq!(
                NetGetJoinableOUs(
                    null(),
                    domain.as_ptr(),
                    null(),
                    null(),
                    &mut count,
                    &mut out
                ),
                ERROR_NO_SUCH_DOMAIN
            );
            assert_eq!(
                NetEnumerateComputerNames(null(), 3, 0, &mut count, &mut out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetEnumerateComputerNames(null(), 0, 2, &mut count, &mut out),
                INVALID_FLAGS
            );
            assert_eq!((count, out as usize), (77, 1));
            let expected = if can_write() {
                ERROR_NOT_SUPPORTED
            } else {
                ERROR_ACCESS_DENIED
            };
            assert_eq!(
                NetAddAlternateComputerName(null(), domain.as_ptr(), null(), null(), 0),
                expected
            );
        }
    }
}
