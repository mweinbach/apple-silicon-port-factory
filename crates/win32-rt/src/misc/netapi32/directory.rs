//! Guest workgroup directory state. The local workstation has no joined AD
//! site or directory service records. DC enumeration handles still have a
//! lifetime, optional site boundary and explicit end of enumeration.
//! References: Microsoft Learn dsgetdc.h DsGetDcOpen/Next/Close, MS-NRPC
//! DsrGetSiteName and Wine 12.0-rc2 include/lmbrowsr.h (Copyright 2002
//! Andriy Palamarchuk, LGPL-2.1-or-later).

use super::*;
use crate::misc::mswsock::storage::{readable, string, writable};
use crate::types::HANDLE;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::LazyLock;

const ERROR_NO_SITENAME: DWORD = 1919;
const ERROR_FILEMARK_DETECTED: DWORD = 1101;

unsafe fn site<T>(computer: *const T, output: *mut *mut T, wide: bool) -> DWORD {
    if writable(output, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    output.write_unaligned(null_mut());
    let Ok(name) = string(computer.cast(), wide) else {
        return ERROR_INVALID_NAME;
    };
    match local_server_name(&name, &host_computer_name()) {
        Ok(true) => ERROR_NO_SITENAME,
        Ok(false) => NERR_INVALID_COMPUTER,
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn DsGetSiteNameA(computer: LPCSTR, output: *mut LPSTR) -> DWORD {
    site(computer, output, false)
}
pub unsafe extern "win64" fn DsGetSiteNameW(computer: LPCWSTR, output: *mut LPWSTR) -> DWORD {
    site(computer, output, true)
}

#[derive(Default)]
struct Contexts {
    last: usize,
    boundary: HashMap<usize, bool>,
}

static SEARCHES: LazyLock<Mutex<Contexts>> = LazyLock::new(Default::default);

fn valid_domain(name: &str) -> bool {
    if name.is_empty() || name == "." {
        return false;
    }
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    unsafe {
        crate::misc::dnsapi::DnsValidateName_W(wide.as_ptr(), crate::misc::dnsapi::DNS_NAME_DOMAIN)
            == 0
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn open(
    domain: *const u8,
    options: DWORD,
    site: *const u8,
    guid: *const GUID,
    forest: *const u8,
    flags: DWORD,
    output: *mut HANDLE,
    wide: bool,
) -> DWORD {
    if writable(output, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    output.write_unaligned(null_mut());
    // DS_OPEN_VALID_OPTION_FLAGS and DS_OPEN_VALID_FLAGS in dsgetdc.h.
    if options & !3 != 0
        || flags & !0x94c1 != 0
        || (!guid.is_null() && readable(guid, 1).is_err())
        || (flags & 0x8000 == 0 && (flags & 0x4c0).count_ones() > 1)
    {
        return ERROR_INVALID_PARAMETER;
    }
    let (Ok(domain), Ok(site), Ok(forest)) = (
        string(domain, wide),
        string(site, wide),
        string(forest, wide),
    ) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !valid_domain(&domain)
        || site.encode_utf16().count() > 255
        || (!forest.is_empty() && !valid_domain(&forest))
    {
        return ERROR_INVALID_PARAMETER;
    }
    let mut state = SEARCHES.lock().unwrap();
    if state.boundary.try_reserve(1).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    loop {
        state.last = state.last.wrapping_add(1).max(0x4443_0001);
        let token = state.last;
        if let std::collections::hash_map::Entry::Vacant(slot) = state.boundary.entry(token) {
            slot.insert(options & 2 != 0);
            output.write_unaligned(token as HANDLE);
            return NERR_SUCCESS;
        }
    }
}

pub unsafe extern "win64" fn DsGetDcOpenA(
    domain: LPCSTR,
    options: DWORD,
    site: LPCSTR,
    guid: *const GUID,
    forest: LPCSTR,
    flags: DWORD,
    output: *mut HANDLE,
) -> DWORD {
    open(domain, options, site, guid, forest, flags, output, false)
}

pub unsafe extern "win64" fn DsGetDcOpenW(
    domain: LPCWSTR,
    options: DWORD,
    site: LPCWSTR,
    guid: *const GUID,
    forest: LPCWSTR,
    flags: DWORD,
    output: *mut HANDLE,
) -> DWORD {
    open(
        domain.cast(),
        options,
        site.cast(),
        guid,
        forest.cast(),
        flags,
        output,
        true,
    )
}

// Both character sets share the same context. DnsHostName and the
// SOCKET_ADDRESS array are optional outputs, never written on failure.
unsafe fn next(
    context: HANDLE,
    count: *mut DWORD,
    addresses: *mut LPVOID,
    host: *mut LPVOID,
) -> DWORD {
    if count.is_null() != addresses.is_null()
        || (!count.is_null() && (writable(count, 1).is_err() || writable(addresses, 1).is_err()))
        || (!host.is_null() && writable(host, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let mut state = SEARCHES.lock().unwrap();
    match state.boundary.get_mut(&(context as usize)) {
        None => ERROR_INVALID_HANDLE,
        Some(mark) if *mark => {
            *mark = false;
            ERROR_FILEMARK_DETECTED
        }
        Some(_) => ERROR_NO_MORE_ITEMS,
    }
}

pub unsafe extern "win64" fn DsGetDcNextA(
    context: HANDLE,
    count: *mut DWORD,
    addresses: *mut LPVOID,
    host: *mut LPSTR,
) -> DWORD {
    next(context, count, addresses, host.cast())
}
pub unsafe extern "win64" fn DsGetDcNextW(
    context: HANDLE,
    count: *mut DWORD,
    addresses: *mut LPVOID,
    host: *mut LPWSTR,
) -> DWORD {
    next(context, count, addresses, host.cast())
}

pub extern "win64" fn DsGetDcCloseW(context: HANDLE) {
    SEARCHES
        .lock()
        .unwrap()
        .boundary
        .remove(&(context as usize));
}

// Browser metadata is separate from the guest account domain. A browser
// role never changes domain membership or creates a Netlogon session.
#[derive(Clone)]
struct Domain {
    name: String,
    server: String,
    role: DWORD,
}
static DOMAINS: Mutex<Vec<Domain>> = Mutex::new(Vec::new());

pub unsafe extern "win64" fn I_BrowserSetNetlogonState(
    server: LPCWSTR,
    domain: LPCWSTR,
    emulated: LPCWSTR,
    role: DWORD,
) -> DWORD {
    if let Err(code) = local_request(server) {
        return code;
    }
    let (Ok(name), Ok(emulated)) = (string(domain.cast(), true), string(emulated.cast(), true))
    else {
        return ERROR_INVALID_PARAMETER;
    };
    if name.is_empty()
        || emulated.is_empty()
        || name.encode_utf16().count() > 255
        || emulated.encode_utf16().count() > 260
    {
        return ERROR_INVALID_PARAMETER;
    }
    let mut rows = DOMAINS.lock().unwrap();
    if let Some(existing) = rows
        .iter_mut()
        .find(|d| accounts::compare(&name, &d.name).is_eq())
    {
        existing.server = emulated;
        existing.role = role;
    } else {
        if rows.try_reserve(1).is_err() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        rows.push(Domain {
            name,
            server: emulated,
            role,
        });
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn I_BrowserResetNetlogonState(server: LPCWSTR) -> DWORD {
    if let Err(code) = local_request(server) {
        return code;
    }
    DOMAINS.lock().unwrap().clear();
    NERR_SUCCESS
}

pub unsafe extern "win64" fn I_BrowserQueryEmulatedDomains(
    server: LPCWSTR,
    output: *mut *mut u8,
    count: *mut DWORD,
) -> DWORD {
    if writable(output, 1).is_err() || writable(count, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    output.write_unaligned(null_mut());
    count.write_unaligned(0);
    if let Err(code) = local_request(server) {
        return code;
    }
    let rows = DOMAINS.lock().unwrap().clone();
    if rows.is_empty() {
        return NERR_SUCCESS;
    }
    let Some(total) = rows.iter().try_fold(0usize, |sum, d| {
        sum.checked_add(24 + wstr_bytes(&d.name) + wstr_bytes(&d.server))
    }) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut buf = match NetBufPacker::alloc(total, 24 * rows.len()) {
        Ok(buf) => buf,
        Err(code) => return code,
    };
    for (i, domain) in rows.iter().enumerate() {
        let dst = buf.base().add(i * 24);
        dst.cast::<LPWSTR>()
            .write_unaligned(buf.push_wstr(&domain.name));
        dst.add(8)
            .cast::<LPWSTR>()
            .write_unaligned(buf.push_wstr(&domain.server));
        dst.add(16).cast::<DWORD>().write_unaligned(domain.role);
    }
    let status = buf.publish(output);
    if status == NERR_SUCCESS {
        count.write_unaligned(rows.len() as DWORD);
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn directory_search_handles_are_independent_and_never_query_network() {
        unsafe {
            let mut first = null_mut();
            let mut second = null_mut();
            let name = c"guest.invalid".as_ptr().cast();
            let wide: Vec<u16> = "guest.invalid\0".encode_utf16().collect();
            assert_eq!(
                DsGetDcOpenA(null(), 0, null(), null(), null(), 0, &mut first),
                ERROR_INVALID_PARAMETER
            );
            assert!(first.is_null());
            assert_eq!(
                DsGetDcOpenW(wide.as_ptr(), 0, null(), null(), null(), 0xc0, &mut second),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DsGetDcOpenA(name, 2, null(), null(), null(), 0, &mut first),
                0
            );
            assert_eq!(
                DsGetDcOpenW(wide.as_ptr(), 0, null(), null(), null(), 0, &mut second),
                0
            );
            assert_ne!(first, second);
            let mut host = std::ptr::dangling_mut::<u8>();
            assert_eq!(
                DsGetDcNextA(first, null_mut(), null_mut(), &mut host),
                ERROR_FILEMARK_DETECTED
            );
            assert_eq!(
                DsGetDcNextA(first, null_mut(), null_mut(), &mut host),
                ERROR_NO_MORE_ITEMS
            );
            assert_eq!(host, std::ptr::dangling_mut::<u8>());
            DsGetDcCloseW(first);
            assert_eq!(
                DsGetDcNextW(first, null_mut(), null_mut(), null_mut()),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                DsGetDcNextW(second, null_mut(), null_mut(), null_mut()),
                ERROR_NO_MORE_ITEMS
            );
            DsGetDcCloseW(second);
            assert_eq!(DsGetSiteNameA(null(), &mut host), ERROR_NO_SITENAME);
            assert!(host.is_null());
        }
    }

    #[test]
    fn browser_names_and_roles_are_packed_in_one_owned_block() {
        unsafe {
            let domain: Vec<u16> = "GuestBrowser\0".encode_utf16().collect();
            let server: Vec<u16> = "GuestComputer\0".encode_utf16().collect();
            let mut output = null_mut();
            let mut count = 0;
            for role in [1, 2] {
                assert_eq!(
                    I_BrowserSetNetlogonState(null(), domain.as_ptr(), server.as_ptr(), role),
                    0
                );
            }
            assert_eq!(
                I_BrowserQueryEmulatedDomains(null(), &mut output, &mut count),
                0
            );
            assert_eq!(count, 1);
            assert_eq!(
                read_wide_z(output.cast::<LPWSTR>().read_unaligned(), 64),
                "GuestBrowser"
            );
            assert_eq!(
                read_wide_z(output.add(8).cast::<LPWSTR>().read_unaligned(), 64),
                "GuestComputer"
            );
            assert_eq!(output.add(16).cast::<DWORD>().read_unaligned(), 2);
            assert_eq!(NetApiBufferFree(output.cast()), 0);
            assert_eq!(I_BrowserResetNetlogonState(null()), 0);
            assert_eq!(
                I_BrowserQueryEmulatedDomains(null(), &mut output, &mut count),
                0
            );
            assert_eq!(count, 0);
            assert!(output.is_null());
        }
    }
}
