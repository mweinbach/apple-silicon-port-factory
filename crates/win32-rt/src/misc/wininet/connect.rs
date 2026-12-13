//! WinINet reachability and dial-up entry points. The guest RAS phonebook
//! supports entry enumeration but no modem dialer. The PORT_OFFLINE setting
//! remain authoritative. A forced reachability check is limited to local
//! loopback TCP. No DNS, system ping, WPAD or user interface is launched.
//!
//! ABI and error slots follow Wine 12.0-rc2 dlls/wininet/internet.c,
//! include/{wininet,winineti,raserror}.h. Copyright 1999 Corel Corporation,
//! 2002 CodeWeavers Inc., Jaco Greeff and TransGaming Technologies Inc.,
//! 2004 Mike McCormack for CodeWeavers. LGPL-2.1-or-later.
//! https://learn.microsoft.com/windows/win32/api/wininet/nf-wininet-internetdialw
//! https://learn.microsoft.com/windows/win32/api/wininet/nf-wininet-internetautodialhangup
//! https://learn.microsoft.com/windows/win32/api/wininet/nf-wininet-internetcheckconnectionw

use super::{fail, guest_text, response_failure, InternetGetConnectedState};
use crate::misc::winhttp::{wininet_offline, wininet_origin, wininet_request_status};
use crate::types::{err, BOOL, HWND, LPCSTR, LPCWSTR, LPSTR, SYSTEMTIME, TRUE};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::ptr::null_mut;
use std::time::Duration;

const ERROR_NO_CONNECTION: u32 = 668;
const ERROR_NOT_CONNECTED: u32 = 2250;
const ERROR_INTERNET_INCORRECT_HANDLE_TYPE: u32 = 12018;
const ERROR_INTERNET_INCORRECT_HANDLE_STATE: u32 = 12019;

pub(in crate::misc) fn loopback(host: &str) -> Option<IpAddr> {
    if host.eq_ignore_ascii_case("localhost") {
        return Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    host.parse::<IpAddr>().ok().filter(IpAddr::is_loopback)
}

pub unsafe extern "win64" fn InternetAttemptConnect(reserved: u32) -> u32 {
    if reserved != 0 {
        return err::ERROR_INVALID_PARAMETER;
    }
    if InternetGetConnectedState(null_mut(), 0) == TRUE {
        0
    } else {
        ERROR_NOT_CONNECTED
    }
}

unsafe fn check(url: *const u8, flags: u32, reserved: u32, wide: bool) -> BOOL {
    if flags & !1 != 0 || reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if wininet_offline() {
        return response_failure(ERROR_NOT_CONNECTED);
    }
    if url.is_null() {
        // There is no history of remote servers to select a forced destination.
        if flags == 0 && InternetAttemptConnect(0) == 0 {
            return TRUE;
        }
        return response_failure(ERROR_NOT_CONNECTED);
    }
    let Ok(url) = guest_text(url, wide) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    let Ok((_, host, port)) = wininet_origin(&url) else {
        return response_failure(ERROR_NOT_CONNECTED);
    };
    let Some(ip) = loopback(host) else {
        return response_failure(ERROR_NOT_CONNECTED);
    };
    if flags != 0
        && TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_secs(1)).is_err()
    {
        return response_failure(ERROR_NOT_CONNECTED);
    }
    TRUE
}

pub unsafe extern "win64" fn InternetCheckConnectionA(
    url: LPCSTR,
    flags: u32,
    reserved: u32,
) -> BOOL {
    check(url, flags, reserved, false)
}

pub unsafe extern "win64" fn InternetCheckConnectionW(
    url: LPCWSTR,
    flags: u32,
    reserved: u32,
) -> BOOL {
    check(url.cast(), flags, reserved, true)
}

pub unsafe extern "win64" fn InternetAutodial(flags: u32, _parent: HWND) -> BOOL {
    if flags & !0x0f != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // INTERNET_AUTODIAL_OVERRIDE_NET_PRESENT requires an actual modem.
    if flags & 8 == 0 && InternetAttemptConnect(0) == 0 {
        return TRUE;
    }
    fail(ERROR_NO_CONNECTION)
}

pub unsafe extern "win64" fn InternetAutodialHangup(reserved: u32) -> BOOL {
    if reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // Documented success when autodial is disabled or has no configured entry.
    TRUE
}

unsafe fn dial(
    name: *const u8,
    flags: u32,
    connection: *mut usize,
    reserved: u32,
    wide: bool,
) -> u32 {
    if connection.is_null()
        || reserved != 0
        || flags & !0xe003 != 0
        || flags & 0x2000 != 0 && flags & (0x8000 | 2) != 0
    {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !name.is_null() && guest_text(name, wide).is_err() {
        return err::ERROR_INVALID_PARAMETER;
    }
    // A LAN interface has no RAS connection number. Do not synthesize one.
    ERROR_NO_CONNECTION
}

pub unsafe extern "win64" fn InternetDialA(
    _parent: HWND,
    name: LPCSTR,
    flags: u32,
    connection: *mut usize,
    reserved: u32,
) -> u32 {
    dial(name, flags, connection, reserved, false)
}

pub unsafe extern "win64" fn InternetDialW(
    _parent: HWND,
    name: LPCWSTR,
    flags: u32,
    connection: *mut usize,
    reserved: u32,
) -> u32 {
    dial(name.cast(), flags, connection, reserved, true)
}

pub unsafe extern "win64" fn InternetHangUp(connection: usize, reserved: u32) -> u32 {
    if connection == 0 || reserved != 0 {
        return err::ERROR_INVALID_PARAMETER;
    }
    ERROR_NO_CONNECTION
}

unsafe fn online(url: *const u8, flags: u32, wide: bool) -> BOOL {
    if flags & !1 != 0 || url.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let Ok(url) = guest_text(url, wide) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    let Ok((_, host, _)) = wininet_origin(&url) else {
        return fail(12005);
    };
    if !wininet_offline() && (loopback(host).is_some() || InternetAttemptConnect(0) == 0) {
        return TRUE;
    }
    fail(ERROR_NOT_CONNECTED)
}

pub unsafe extern "win64" fn InternetGoOnlineA(url: LPCSTR, _parent: HWND, flags: u32) -> BOOL {
    online(url, flags, false)
}

pub unsafe extern "win64" fn InternetGoOnlineW(url: LPCWSTR, _parent: HWND, flags: u32) -> BOOL {
    online(url.cast(), flags, true)
}

unsafe fn set_dial_state(name: *const u8, state: u32, reserved: u32, wide: bool) -> BOOL {
    if state != 1 || reserved != 0 || (!name.is_null() && guest_text(name, wide).is_err()) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // INTERNET_DIALSTATE_DISCONNECTED is the sole defined state. The
    // obsolete custom dial handler is absent on this platform.
    fail(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn InternetSetDialStateA(
    name: LPCSTR,
    state: u32,
    reserved: u32,
) -> BOOL {
    set_dial_state(name, state, reserved, false)
}

pub unsafe extern "win64" fn InternetSetDialStateW(
    name: LPCWSTR,
    state: u32,
    reserved: u32,
) -> BOOL {
    set_dial_state(name.cast(), state, reserved, true)
}

#[inline(never)]
pub(super) unsafe extern "win64" fn do_connectoids_exist() -> BOOL {
    // Winineti.h DoConnectoidsExist asks about configured entries, not
    // active connections. Size-only enumeration reads the guest default
    // phone book without touching host services or retrieving entry data.
    let saved = crate::teb::last_error();
    let (mut bytes, mut entries) = (0, 0);
    let status = crate::misc::rasapi32::RasEnumEntriesW(
        std::ptr::null(),
        std::ptr::null(),
        null_mut(),
        &mut bytes,
        &mut entries,
    );
    crate::teb::set_last_error(saved);
    // ERROR_BUFFER_TOO_SMALL is the defined nonempty probe result.
    BOOL::from(matches!(status, 0 | 603) && entries != 0)
}

// Winineti.h IsProfilesEnabled (#112). A local profile has type zero, so
// test the outcome of the guest profile query, never its flag bits.
#[inline(never)]
pub(super) unsafe extern "win64" fn profiles_enabled() -> BOOL {
    let saved = crate::teb::last_error();
    let mut kind = 0;
    let enabled = crate::misc::userenv::GetProfileType(&mut kind);
    crate::teb::set_last_error(saved);
    enabled
}

pub unsafe extern "win64" fn InternetInitializeAutoProxyDll(reserved: u32) -> BOOL {
    if reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    match crate::misc::winhttp::refresh_wininet_settings() {
        Ok(()) => TRUE,
        Err(error) => fail(error),
    }
}

pub unsafe extern "win64" fn DetectAutoProxyUrl(out: LPSTR, capacity: u32, flags: u32) -> BOOL {
    if out.is_null() || capacity == 0 || flags == 0 || flags & !3 != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    match crate::misc::winhttp::discover_proxy(flags) {
        Err(error) => fail(error),
        Ok(url) if capacity as usize <= url.len() => fail(err::ERROR_INSUFFICIENT_BUFFER),
        Ok(url) => {
            crate::strings::write_ansi_z(out, capacity as usize, url);
            TRUE
        }
    }
}

pub unsafe extern "win64" fn ResumeSuspendedDownload(handle: usize, _error: u32) -> BOOL {
    match wininet_request_status(handle) {
        Err(error) => fail(error),
        Ok(None) => fail(ERROR_INTERNET_INCORRECT_HANDLE_TYPE),
        // The synchronous provider has no pending suspension to release.
        Ok(Some(_)) => fail(ERROR_INTERNET_INCORRECT_HANDLE_STATE),
    }
}

pub unsafe extern "win64" fn InternetDebugGetLocalTime(
    local: *mut SYSTEMTIME,
    reserved: *mut u32,
) -> BOOL {
    if local.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    crate::kernel32::time::GetLocalTime(local);
    if !reserved.is_null() {
        reserved.write_unaligned(0);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::FALSE;
    use std::ptr::null;

    #[test]
    fn dial_attempts_preserve_unallocated_numbers_and_wpad_buffer() {
        unsafe {
            let mut number = usize::MAX;
            assert_eq!(
                InternetDialA(null_mut(), null(), 0, &mut number, 1),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                InternetDialW(null_mut(), null(), 0x8000, &mut number, 0),
                ERROR_NO_CONNECTION
            );
            assert_eq!(number, usize::MAX);
            assert_eq!(InternetHangUp(number, 0), ERROR_NO_CONNECTION);
            assert_eq!(InternetAutodialHangup(0), TRUE);
            assert_eq!(InternetAutodial(8, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_CONNECTION);
            let mut buffer = [0xaa; 16];
            assert_eq!(DetectAutoProxyUrl(buffer.as_mut_ptr(), 16, 4), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(InternetInitializeAutoProxyDll(1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(DetectAutoProxyUrl(buffer.as_mut_ptr(), 16, 1), FALSE);
            assert_eq!(crate::teb::last_error(), 12180);
            assert_eq!(buffer, [0xaa; 16]);
        }
    }

    #[test]
    fn connection_check_uses_only_literal_loopback_and_propagates_failure_code() {
        unsafe {
            let external = b"https://offline.invalid/\0".as_ptr();
            assert_eq!(InternetCheckConnectionA(external, 1, 0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_CONNECTED);
            assert!(loopback("localhost.invalid").is_none());
            assert!(loopback("[::1]").is_some());
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let url =
                crate::strings::to_wide_z(&format!("http://{}/", listener.local_addr().unwrap()));
            assert_eq!(
                InternetCheckConnectionW(url.as_ptr(), 1, 0),
                BOOL::from(!wininet_offline())
            );
            drop(listener);
            assert_eq!(InternetCheckConnectionW(url.as_ptr(), 1, 0), FALSE);
        }
    }
}
