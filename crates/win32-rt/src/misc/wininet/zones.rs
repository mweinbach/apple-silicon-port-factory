//! WinINet HTTP and HTTPS transition checks. Wine 12.0-rc2
//! dlls/wininet/wininet.spec and include/wininet.h provide the ABI.
//! Microsoft documents a scheme-level comparison, with bPost unused.
//! https://learn.microsoft.com/windows/win32/api/wininet/nf-wininet-internetconfirmzonecrossingw
//!
//! An unchanged level needs no prompt. This layer has no confirmation
//! UI, so a change in either direction is always cancelled. It also
//! declines unsupported schemes and ambiguous URLs. No URL is logged.

use super::{cookies::canonical_host, guest_text};
use crate::types::{err, BOOL, HWND, LPSTR, LPWSTR};

#[path = "zone_cache356.rs"]
pub(super) mod cache;
pub use cache::UrlZonesDetach;

const ERROR_CANCELLED: u32 = 1223;
const ERROR_INTERNET_INVALID_URL: u32 = 12005;

fn valid_port(port: &str) -> bool {
    port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p != 0)
}

fn valid_authority(authority: &str) -> bool {
    if authority.is_empty() || authority.contains(['@', '%']) {
        return false;
    }
    if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((address, tail)) = bracketed.split_once(']') else {
            return false;
        };
        return address.parse::<std::net::Ipv6Addr>().is_ok()
            && (tail.is_empty() || tail.strip_prefix(':').is_some_and(valid_port));
    }
    let host = match authority.split_once(':') {
        Some((host, port)) if valid_port(port) => host,
        Some(_) => return false,
        None => authority,
    };
    // Use the same STD3 and international hostname rules as explicit
    // cookies. An IPv6 literal must use the bracketed form handled above.
    if host.contains(['[', ']']) {
        return false;
    }
    let Ok(host) = canonical_host(host) else {
        return false;
    };
    !host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || host.parse::<std::net::Ipv4Addr>().is_ok()
}

// Both confirmation and cache-only reads need unambiguous HTTP keys. An
// optional port is validated separately and never determines the scheme.
pub(super) fn is_https(url: &str) -> Result<bool, u32> {
    let (scheme, rest) = url.split_once("://").ok_or(ERROR_INTERNET_INVALID_URL)?;
    let secure = scheme.eq_ignore_ascii_case("https");
    if !secure && !scheme.eq_ignore_ascii_case("http") {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if !valid_authority(authority)
        || rest
            .chars()
            .any(|c| c == '\\' || c.is_control() || c.is_whitespace())
        || rest.split('%').skip(1).any(|s| {
            !s.as_bytes()
                .get(..2)
                .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return Err(ERROR_INTERNET_INVALID_URL);
    }
    Ok(secure)
}

unsafe fn confirm(previous: *const u8, next: *const u8, wide: bool) -> u32 {
    let level = |p| is_https(&guest_text(p, wide)?);
    match (level(previous), level(next)) {
        (Ok(before), Ok(after)) if before == after => err::ERROR_SUCCESS,
        (Ok(_), Ok(_)) => {
            log::warn!("InternetConfirmZoneCrossing cancelled a security change without interactive confirmation");
            ERROR_CANCELLED
        }
        (Err(err::ERROR_NOT_ENOUGH_MEMORY), _) | (_, Err(err::ERROR_NOT_ENOUGH_MEMORY)) => {
            err::ERROR_NOT_ENOUGH_MEMORY
        }
        _ => ERROR_CANCELLED,
    }
}

pub unsafe extern "win64" fn InternetConfirmZoneCrossingA(
    _parent: HWND,
    previous: LPSTR,
    next: LPSTR,
    _post: BOOL,
) -> u32 {
    confirm(previous, next, false)
}

pub unsafe extern "win64" fn InternetConfirmZoneCrossingW(
    _parent: HWND,
    previous: LPWSTR,
    next: LPWSTR,
    _post: BOOL,
) -> u32 {
    confirm(previous.cast(), next.cast(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings;
    use crate::types::{FALSE, TRUE};
    use std::ptr::null_mut;

    #[test]
    fn confirmation_compares_schemes_and_cancels_both_transitions() {
        unsafe {
            let a = |s: &std::ffi::CStr| s.as_ptr().cast::<u8>().cast_mut();
            let http = a(c"hTtp://one.invalid:443/a#https://test");
            let https = a(c"HTTPs://two.invalid:80/a%20b");
            let next = a(c"http://127.0.0.1?x=1");
            crate::teb::set_last_error(477);
            assert_eq!(
                InternetConfirmZoneCrossingA(null_mut(), http, next, TRUE),
                0
            );
            assert_eq!(crate::teb::last_error(), 477);
            for (from, to) in [(http, https), (https, http)] {
                for post in [FALSE, TRUE] {
                    assert_eq!(
                        InternetConfirmZoneCrossingA(null_mut(), from, to, post),
                        ERROR_CANCELLED
                    );
                }
            }
            let mut bytes = [0x55u8; 100];
            let wide = bytes.as_mut_ptr().add(1).cast::<u16>();
            strings::write_wide_z(wide, 49, "HTTPS://münchen.invalid/file");
            let mut other = strings::to_wide_z("https://[::1]:443?test");
            assert_eq!(
                InternetConfirmZoneCrossingW(null_mut(), wide, other.as_mut_ptr(), FALSE),
                0
            );
            let mut plain = strings::to_wide_z("http://two.invalid");
            assert_eq!(
                InternetConfirmZoneCrossingW(null_mut(), wide, plain.as_mut_ptr(), TRUE),
                ERROR_CANCELLED
            );
            assert_eq!((bytes[0], bytes[99]), (0x55, 0x55));
        }
    }

    #[test]
    fn confirmation_never_treats_two_invalid_urls_as_an_unchanged_level() {
        for invalid in [
            "",
            "file:///dir",
            "ftp://server",
            "https://",
            "http:///path",
            "http://host:",
            "https://host:0",
            "https://host:65536",
            "https://host:+1",
            "https://x@host",
            "http://one..invalid/",
            "https://%40host",
            "http://:123",
            "http://::1",
            "http://[::1]extra",
            "https://[bad]",
            "http://999.0.0.1",
            "http://x.invalid\\foo",
            "https://host/a\r",
            "http://host/%zz",
            "http://a b",
        ] {
            let mut text = strings::to_wide_z(invalid);
            let p = text.as_mut_ptr();
            assert_eq!(
                unsafe { InternetConfirmZoneCrossingW(null_mut(), p, p, FALSE) },
                ERROR_CANCELLED,
                "{invalid:?}"
            );
        }
        let mut broken = [0xd800u16, 0];
        let invalid = broken.as_mut_ptr();
        assert_eq!(
            unsafe { InternetConfirmZoneCrossingW(null_mut(), invalid, invalid, TRUE) },
            ERROR_CANCELLED
        );
        assert_eq!(
            unsafe { InternetConfirmZoneCrossingA(null_mut(), null_mut(), null_mut(), FALSE) },
            ERROR_CANCELLED
        );
    }
}
