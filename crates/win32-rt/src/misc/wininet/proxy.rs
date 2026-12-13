//! Read-only query against the guest's WinINet connection settings.
//! No PAC execution, DNS lookup, connection or transport changes.
//!
//! Based on Wine 12.0-rc2 dlls/wininet/http.c (HTTP_DomainMatches,
//! HTTP_ShouldBypassProxy) and include/winineti.h, with the wildcard and
//! loopback rules from Microsoft Learn, Enabling Internet Functionality.
//! https://learn.microsoft.com/windows/win32/wininet/enabling-internet-functionality
//! Copyright 1999 Corel Corporation, 2002 CodeWeavers Inc. and TransGaming,
//! 2004 Mike McCormack, 2005 Aric Stewart, 2006 Robert Shearman,
//! 2011 Jacek Caban for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later

use super::fail;
use crate::misc::winhttp::wininet_proxy_bypass;
use crate::types::{err, BOOL, LPCSTR};

const INTERNET_MAX_HOST_NAME_LENGTH: u32 = 256;

// Host names are short and the rule list is bounded by the settings decoder.
// Match '*' without backtracking recursively or treating punctuation as regex.
fn matches_host(host: &[u8], pattern: &[u8]) -> bool {
    let (mut h, mut p) = (0, 0);
    let mut last_star = None;
    while h < host.len() {
        if pattern.get(p) == Some(&b'*') {
            p += 1;
            last_star = Some((p, h));
        } else if pattern
            .get(p)
            .is_some_and(|c| c.eq_ignore_ascii_case(&host[h]))
        {
            h += 1;
            p += 1;
        } else if let Some((resume, offset)) = last_star {
            h = offset + 1;
            p = resume;
            last_star = Some((p, h));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

fn listed(host: &[u8], rules: &[u8]) -> bool {
    let mut implicit = host.eq_ignore_ascii_case(b"localhost")
        || host.eq_ignore_ascii_case(b"loopback")
        || host == b"127.0.0.1"
        || host == b"[::1]";
    for rule in rules
        .split(|&b| b == b';' || b.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
    {
        if rule.eq_ignore_ascii_case(b"<-loopback>") {
            implicit = false;
        } else if rule.eq_ignore_ascii_case(b"<local>") {
            if !host.contains(&b'.') {
                return true;
            }
        } else if matches_host(host, rule) {
            return true;
        }
    }
    implicit
}

pub unsafe extern "win64" fn IsHostInProxyBypassList(
    scheme: i32,
    host: LPCSTR,
    length: u32,
) -> BOOL {
    if host.is_null() || !(1..=INTERNET_MAX_HOST_NAME_LENGTH).contains(&length) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // INTERNET_SCHEME_DEFAULT, FTP, GOPHER, HTTP, HTTPS and SOCKS. The
    // WinINet bypass list applies to hosts, independently of the protocol.
    if !matches!(scheme, 0..=4 | 8) {
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    let host = std::slice::from_raw_parts(host, length as usize);
    let host = host.strip_suffix(&[0]).unwrap_or(host);
    if host.is_empty()
        || host.iter().any(|&b| {
            b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b'/' | b'\\' | b'?' | b'#' | b'@' | b'*' | b';')
        })
    {
        return fail(err::ERROR_INVALID_NAME);
    }
    if !host.is_ascii() {
        // Non-ASCII hosts must be supplied as ASCII IDNA labels.
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    let previous = crate::teb::last_error();
    let settings = match wininet_proxy_bypass() {
        Ok(s) => s,
        Err(code) => return fail(code),
    };
    crate::teb::set_last_error(previous);
    listed(host, settings.as_deref().unwrap_or_default()) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::FALSE;
    use std::ptr::null;

    #[test]
    fn list_matches_hosts_at_the_correct_label_boundaries() {
        let rules = b"domain.invalid; *.site.invalid;10.0.*; host-*-local; <LOCAL>";
        for host in [
            "domain.invalid",
            "a.B.SITE.invalid",
            "10.0.3.4",
            "printer",
            "host-v-local",
        ] {
            assert!(listed(host.as_bytes(), rules), "{host}");
        }
        for host in [
            "a.domain.invalid",
            "site.invalid",
            "a.othersite.invalid",
            "10.10.0.1",
            "host-name-local.invalid",
        ] {
            assert!(!listed(host.as_bytes(), rules), "{host}");
        }
        assert!(matches_host(b"abaxbc", b"a*b*c"));
        assert!(!matches_host(b"abab", b"*ab*c"));
        for host in ["localhost", "LOOPBACK", "127.0.0.1", "[::1]"] {
            assert!(listed(host.as_bytes(), b""));
            assert!(!listed(host.as_bytes(), b"<-loopback>;*.invalid"));
        }
        assert!(!listed(b"localhost.invalid", b""));
    }

    #[test]
    fn counted_host_rejects_invalid_parameters_before_reading_settings() {
        unsafe {
            assert_eq!(IsHostInProxyBypassList(3, null(), 9), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(IsHostInProxyBypassList(4, b"x".as_ptr(), u32::MAX), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(IsHostInProxyBypassList(4, b"a\0b".as_ptr(), 3), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_NAME);
            assert_eq!(IsHostInProxyBypassList(-1, b"x".as_ptr(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }
}
