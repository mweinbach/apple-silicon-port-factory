//! Explicit WinINet cookie APIs for the process-local guest profile.
//!
//! The store is private to this process. Expiry dates are honored in memory,
//! with no persistence to disk or automatic transport to/from HTTP requests.
//! Site policies apply to these explicit calls and are kept in memory.
//! https://learn.microsoft.com/windows/win32/api/wininet/nf-wininet-internetsetcookieexw
//! https://learn.microsoft.com/windows/win32/api/wininet/nf-wininet-internetgetcookieexw
//! See Microsoft Learn, InternetCookieState and InternetSetPerSiteCookieDecision.
//! https://learn.microsoft.com/windows/win32/api/wininet/ne-wininet-internetcookiestate
//! Based on Wine 12.0-rc2 dlls/wininet/{cookie.c,tests/internet.c}, include/wininet.h.
//! Copyright 2002 TransGaming Technologies Inc. (David Hammerton),
//! 2005 Vijay Kiran Kamuju, 2000 Ulrich Czekalla.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{fail, guest_text, InternetCrackUrlW, URL_COMPONENTSW};
use crate::strings;
use crate::types::{err, now_filetime, BOOL, FALSE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, TRUE};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Mutex;

#[path = "privacy.rs"]
mod privacy;
pub use privacy::{PrivacyGetZonePreferenceW, PrivacySetZonePreferenceW};
pub(super) use privacy::find_p3p_policy_symbol;

#[path = "cookies_file.rs"]
mod file;
pub(super) use file::{
    export_cookie_file_a, export_cookie_file_w, import_cookie_file_a, import_cookie_file_w,
};

const INTERNET_COOKIE_THIRD_PARTY: u32 = 0x10;
const INTERNET_COOKIE_EVALUATE_P3P: u32 = 0x40;
const INTERNET_COOKIE_HTTPONLY: u32 = 0x2000;
// The public Ex flag is INTERNET_FLAG_RESTRICTED_ZONE, not the internal
// INTERNET_COOKIE_IS_RESTRICTED attribute (0x200).
const INTERNET_FLAG_RESTRICTED_ZONE: u32 = 0x0002_0000;
const READ_FLAGS: u32 =
    INTERNET_COOKIE_HTTPONLY | INTERNET_COOKIE_THIRD_PARTY | INTERNET_FLAG_RESTRICTED_ZONE;
const COOKIE_STATE_UNKNOWN: u32 = 0;
const COOKIE_STATE_ACCEPT: u32 = 1;
const COOKIE_STATE_PROMPT: u32 = 2;
const COOKIE_STATE_LEASH: u32 = 3;
const COOKIE_STATE_DOWNGRADE: u32 = 4;
const COOKIE_STATE_REJECT: u32 = 5;
const ERROR_INVALID_OPERATION: u32 = 4317;
const INTERNET_SCHEME_HTTP: i32 = 3;
const INTERNET_SCHEME_HTTPS: i32 = 4;

// A runtime memory limit, independent of the guest's host and site policies.
// It also bounds the largest possible UTF-16 response well below DWORD_MAX.
const STORE_BYTES: usize = 16 * 1024 * 1024;

struct Cookie {
    domain: String,
    host_only: bool,
    path: String,
    name: String,
    value: String,
    secure: bool,
    http_only: bool,
    third_party: bool,
    restricted: bool,
    policy: Option<privacy::Compact>,
    expires: Option<u64>,
}

struct Profile {
    preferences: BTreeMap<(u32, u32), privacy::Preference>,
    cookies: Vec<Cookie>,
    decisions: BTreeMap<String, u32>,
    decision_bytes: usize,
}

static PROFILE: Mutex<Profile> = Mutex::new(Profile {
    preferences: BTreeMap::new(),
    cookies: Vec::new(),
    decisions: BTreeMap::new(),
    decision_bytes: 0,
});

pub(in crate::misc) fn end_browser_session() {
    let now = now_filetime();
    crate::thread::defer_lock(&PROFILE)
        .cookies
        .retain(|c| c.expires.is_some_and(|date| date > now));
}

// Store hosts and site decisions in the same canonical form. Bound the
// input before invoking the label converter. A DNS name has at most 253
// non-root ASCII bytes and one optional trailing dot.
pub(super) fn canonical_host(input: &str) -> Result<String, u32> {
    let host = input.strip_suffix('.').unwrap_or(input);
    if host.is_empty() || host.ends_with('.') || host.len() > 4 * 254 {
        return Err(err::ERROR_INVALID_NAME);
    }
    if let Some(bracketed) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return bracketed
            .parse::<std::net::Ipv6Addr>()
            .map(|ip| ip.to_string())
            .map_err(|_| err::ERROR_INVALID_NAME);
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(ip.to_string());
    }
    let wide = strings::to_wide_z(host);
    let mut encoded = [0u16; 254];
    let saved = crate::teb::last_error();
    const IDN_USE_STD3_ASCII_RULES: u32 = 2;
    let count = unsafe {
        crate::misc::normaliz::IdnToAscii(
            IDN_USE_STD3_ASCII_RULES,
            wide.as_ptr(),
            -1,
            encoded.as_mut_ptr(),
            encoded.len() as i32,
        )
    };
    crate::teb::set_last_error(saved);
    if count <= 1 {
        return Err(err::ERROR_INVALID_NAME);
    }
    let host =
        String::from_utf16(&encoded[..count as usize - 1]).map_err(|_| err::ERROR_INVALID_NAME)?;
    if host.starts_with('.') || host.ends_with('.') {
        return Err(err::ERROR_INVALID_NAME);
    }
    Ok(host.to_ascii_lowercase())
}

// Use the runtime's Wine URLMON domain rule, including two-level suffixes
// such as co.uk. This is a legacy heuristic, not a public suffix database.
// IP addresses and names without a recognized parent remain host-specific.
fn site_key(host: &str) -> String {
    crate::misc::urlmon::extract_domain_name(host).unwrap_or_else(|| host.to_owned())
}

unsafe fn decision_key(name: *const u8, wide: bool) -> Result<String, u32> {
    canonical_host(&guest_text(name, wide)?).map(|host| site_key(&host))
}

unsafe fn set_decision(name: *const u8, value: u32, wide: bool) -> BOOL {
    // An explicit site decision can be evaluated offline except for a prompt.
    if value == COOKIE_STATE_PROMPT {
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    if !matches!(
        value,
        COOKIE_STATE_ACCEPT | COOKIE_STATE_LEASH | COOKIE_STATE_DOWNGRADE | COOKIE_STATE_REJECT
    ) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let key = match decision_key(name, wide) {
        Ok(key) => key,
        Err(code) => return fail(code),
    };
    let mut profile = crate::thread::defer_lock(&PROFILE);
    if !profile.decisions.contains_key(&key) {
        let cost = size_of::<(String, u32)>() + key.capacity();
        let used: usize = profile.cookies.iter().map(Cookie::storage).sum();
        if profile.decision_bytes + cost + used > STORE_BYTES {
            return fail(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        profile.decision_bytes += cost;
    }
    profile.decisions.insert(key, value);
    TRUE
}

pub unsafe extern "win64" fn InternetSetPerSiteCookieDecisionA(
    host: LPCSTR,
    decision: u32,
) -> BOOL {
    set_decision(host, decision, false)
}

pub unsafe extern "win64" fn InternetSetPerSiteCookieDecisionW(
    host: LPCWSTR,
    decision: u32,
) -> BOOL {
    set_decision(host.cast(), decision, true)
}

unsafe fn get_decision(name: *const u8, decision: *mut u32, wide: bool) -> BOOL {
    if decision.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let key = match decision_key(name, wide) {
        Ok(key) => key,
        Err(code) => return fail(code),
    };
    let profile = crate::thread::defer_lock(&PROFILE);
    if let Some(&value) = profile.decisions.get(&key) {
        decision.write_unaligned(value);
        TRUE
    } else {
        fail(err::ERROR_FILE_NOT_FOUND)
    }
}

pub unsafe extern "win64" fn InternetGetPerSiteCookieDecisionA(
    host: LPCSTR,
    decision: *mut u32,
) -> BOOL {
    get_decision(host, decision, false)
}

pub unsafe extern "win64" fn InternetGetPerSiteCookieDecisionW(
    host: LPCWSTR,
    decision: *mut u32,
) -> BOOL {
    get_decision(host.cast(), decision, true)
}

unsafe fn enum_decision(
    out: *mut u8,
    size: *mut u32,
    decision: *mut u32,
    index: u32,
    wide: bool,
) -> BOOL {
    if size.is_null() || decision.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let profile = crate::thread::defer_lock(&PROFILE);
    let Some((key, &value)) = profile.decisions.iter().nth(index as usize) else {
        return fail(err::ERROR_NO_MORE_ITEMS);
    };
    // The normalized domain uses ASCII labels. Its length in TCHARs is
    // the same for the narrow and wide entry points.
    let length = key.len() as u32;
    if out.is_null() || size.read_unaligned() <= length {
        size.write_unaligned(length + 1);
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if wide {
        strings::write_wide_z(out.cast(), length as usize + 1, key);
    } else {
        strings::write_ansi_z(out, length as usize + 1, key);
    }
    decision.write_unaligned(value);
    size.write_unaligned(length);
    TRUE
}

pub unsafe extern "win64" fn InternetEnumPerSiteCookieDecisionA(
    out: LPSTR,
    size: *mut u32,
    decision: *mut u32,
    index: u32,
) -> BOOL {
    enum_decision(out, size, decision, index, false)
}

pub unsafe extern "win64" fn InternetEnumPerSiteCookieDecisionW(
    out: LPWSTR,
    size: *mut u32,
    decision: *mut u32,
    index: u32,
) -> BOOL {
    enum_decision(out.cast(), size, decision, index, true)
}

pub unsafe extern "win64" fn InternetClearAllPerSiteCookieDecisions() -> BOOL {
    let mut profile = crate::thread::defer_lock(&PROFILE);
    profile.decisions.clear();
    profile.decision_bytes = 0;
    TRUE
}

struct Site {
    url: String,
    host: String,
    directory: String,
    https: bool,
}

unsafe fn parse_site(url: *const u8, wide: bool) -> Result<Site, u32> {
    let raw = guest_text(url, wide)?;
    let text = strings::to_wide_z(&raw);
    let mut parts: URL_COMPONENTSW = std::mem::zeroed();
    parts.dw_struct_size = size_of::<URL_COMPONENTSW>() as u32;
    parts.dw_host_name_length = 1;
    parts.dw_url_path_length = 1;
    parts.dw_extra_info_length = 1; // keep query and fragment out of the directory
    let previous = crate::teb::last_error();
    if InternetCrackUrlW(text.as_ptr(), 0, 0, &mut parts) == FALSE {
        return Err(crate::teb::last_error());
    }
    crate::teb::set_last_error(previous);
    if !matches!(parts.n_scheme, INTERNET_SCHEME_HTTP | INTERNET_SCHEME_HTTPS) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let host = canonical_host(&strings::read_wide_len(
        parts.lpsz_host_name,
        parts.dw_host_name_length as usize,
    ))
    .map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    let path = strings::read_wide_len(parts.lpsz_url_path, parts.dw_url_path_length as usize);
    let directory = path.rfind('/').map_or("/", |n| &path[..=n]).to_lowercase();
    Ok(Site {
        url: raw,
        host,
        directory,
        https: parts.n_scheme == INTERNET_SCHEME_HTTPS,
    })
}

fn subdomain(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .is_some_and(|prefix| prefix.ends_with('.'))
        && host.parse::<std::net::IpAddr>().is_err()
}

fn legal_domain(domain: &str, host: &str) -> bool {
    domain.contains('.')
        && host.contains('.')
        && (host == domain || subdomain(host, domain))
        && site_key(domain) == site_key(host)
}

// Wine wininet.spec #116/#117, cookie.c:is_domain_legal_for_cookie and
// Microsoft's Winineti.h IsDomainLegalCookieDomainA/W. Unlike the
// Domain= attribute parser the ordinal rejects an initial dot. The shared
// site boundary also rejects the co.uk parent case marked todo_wine in
// tests/internet.c:test_IsDomainLegalCookieDomainW.
pub(super) unsafe extern "win64" fn is_domain_legal_cookie_domain_w(
    domain: LPCWSTR,
    full: LPCWSTR,
) -> BOOL {
    check_cookie_domain(domain.cast(), full.cast(), true)
}

pub(super) unsafe extern "win64" fn is_domain_legal_cookie_domain_a(
    domain: LPCSTR,
    full: LPCSTR,
) -> BOOL {
    check_cookie_domain(domain, full, false)
}

unsafe fn check_cookie_domain(domain: *const u8, full: *const u8, wide: bool) -> BOOL {
    if domain.is_null() || full.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let read = |p| canonical_host(&guest_text(p, wide)?);
    let (domain, full) = match (read(domain), read(full)) {
        (Ok(domain), Ok(full)) => (domain, full),
        (Err(code), _) | (_, Err(code)) => return fail(code),
    };
    if domain.len() > full.len() || !domain.contains('.') || !full.contains('.') {
        return FALSE;
    }
    if legal_domain(&domain, &full) {
        TRUE
    } else {
        fail(err::ERROR_INVALID_PARAMETER)
    }
}

fn expiry(date: &str) -> Option<u64> {
    // The public InternetTimeToSystemTime function fills incomplete
    // fields with the current UTC time. Require the underlying parser to
    // consume all date fields here so a missing field cannot decide
    // whether a cookie is deleted or survives a session boundary.
    if date.matches(':').count() < 2 || date.encode_utf16().count() >= 127 {
        return None;
    }
    let time = crate::misc::winhttp::parse_wininet_date(date)?;
    crate::kernel32::time::systemtime_to_filetime(&time)
}

impl Cookie {
    fn parse(site: &Site, name: Option<&str>, data: &str, flags: u32) -> Result<Self, u32> {
        let (name, data) = match name {
            Some(name) => (name, data),
            None => data.split_once('=').unwrap_or((data, "")),
        };
        let mut fields = data.split(';');
        let mut cookie = Cookie {
            domain: site.host.clone(),
            host_only: true,
            path: site.directory.clone(),
            name: name.to_owned(),
            value: fields.next().unwrap_or_default().to_owned(),
            http_only: false,
            third_party: flags & INTERNET_COOKIE_THIRD_PARTY != 0,
            restricted: flags & INTERNET_FLAG_RESTRICTED_ZONE != 0,
            policy: None,
            secure: false,
            expires: None,
        };
        for field in fields {
            let field = field.trim_start();
            let (attr, value) = field.split_once('=').unwrap_or((field, ""));
            if attr.eq_ignore_ascii_case("domain") {
                let domain = canonical_host(value.strip_prefix('.').unwrap_or(value))?;
                if !legal_domain(&domain, &cookie.domain) {
                    return Err(err::ERROR_INVALID_PARAMETER);
                }
                cookie.domain = domain;
                cookie.host_only = cookie.domain.parse::<std::net::IpAddr>().is_ok();
            } else if attr.eq_ignore_ascii_case("path") {
                cookie.path = value.to_lowercase();
            } else if attr.eq_ignore_ascii_case("expires") {
                cookie.expires = expiry(value);
            } else if attr.trim_end().eq_ignore_ascii_case("secure") {
                cookie.secure = true;
            } else if attr.trim_end().eq_ignore_ascii_case("httponly") {
                if flags & INTERNET_COOKIE_HTTPONLY == 0 {
                    return Err(ERROR_INVALID_OPERATION);
                }
                cookie.http_only = true;
            }
            // Native WinINet ignores Max-Age and unknown extensions.
        }
        Ok(cookie)
    }

    fn storage(&self) -> usize {
        size_of::<Self>()
            + self.domain.capacity()
            + self.path.capacity()
            + self.name.capacity()
            + self.value.capacity()
    }

    fn store(mut self, flags: u32, resolved: privacy::ZonePolicy, legacy: bool) -> Result<u32, u32> {
        let mut profile = crate::thread::defer_lock(&PROFILE);
        let state = profile
            .rule(&self.domain, flags, resolved, legacy)
            .state(self.expires.is_none(), self.policy)?;
        if state == COOKIE_STATE_REJECT || (self.third_party && state == COOKIE_STATE_LEASH) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let decisions_size = profile.decision_bytes;
        let cookies = &mut profile.cookies;
        let now = now_filetime();
        cookies.retain(|c| c.expires.is_none_or(|date| date > now));
        let old = cookies.iter().position(|c| {
            c.domain == self.domain
                && c.path == self.path
                && c.name.eq_ignore_ascii_case(&self.name)
        });
        if let Some(i) = old {
            if cookies[i].http_only && flags & INTERNET_COOKIE_HTTPONLY == 0 {
                return Err(ERROR_INVALID_OPERATION);
            }
        }
        let delete = self.expires.is_some_and(|date| date <= now);
        if !delete {
            if state == COOKIE_STATE_DOWNGRADE {
                self.expires = None;
            }
            let used: usize = cookies.iter().map(Self::storage).sum::<usize>() + decisions_size;
            let replaced = old.map_or(0, |i| cookies[i].storage());
            if used - replaced + self.storage() > STORE_BYTES
                || (old.is_none() && cookies.try_reserve(1).is_err())
            {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
        }
        if let Some(i) = old {
            cookies.remove(i);
        }
        if !delete {
            cookies.push(self);
        }
        drop(profile);
        if old.is_some() || !delete {
            super::cache::containers::cookie_changed();
        }
        Ok(state)
    }

    fn visible(&self, site: &Site, flags: u32) -> bool {
        (!self.http_only || flags & INTERNET_COOKIE_HTTPONLY != 0)
            && (!self.secure || site.https)
            && (self.domain == site.host
                || (!self.host_only && subdomain(&site.host, &self.domain)))
            && site.directory.starts_with(&self.path)
    }
}

unsafe fn get_cookies(site: &Site, flags: u32) -> Result<String, u32> {
    let restricted = flags & INTERNET_FLAG_RESTRICTED_ZONE != 0;
    let normal_policy = privacy::resolve_zone_policy(&site.url, &site.host, restricted);
    let untrusted_policy = if restricted || normal_policy.is_untrusted() {
        normal_policy
    } else {
        privacy::resolve_zone_policy(&site.url, &site.host, true)
    };
    let mut profile = crate::thread::defer_lock(&PROFILE);
    let now = now_filetime();
    profile
        .cookies
        .retain(|c| c.expires.is_none_or(|date| date > now));
    // Check the requested zone for all candidates. A cookie explicitly
    // associated with an untrusted site also remains subject to its stored
    // restriction on subsequent ordinary reads, including after policy edits.
    let rules = [
        [0, INTERNET_COOKIE_THIRD_PARTY]
            .map(|kind| profile.rule(&site.host, kind, normal_policy, false)),
        [0, INTERNET_COOKIE_THIRD_PARTY].map(|kind| {
            profile.rule(
                &site.host,
                INTERNET_FLAG_RESTRICTED_ZONE | kind,
                untrusted_policy,
                false,
            )
        }),
    ];
    let third_party = flags & INTERNET_COOKIE_THIRD_PARTY != 0;
    let mut found: Vec<_> = profile
        .cookies
        .iter()
        .filter(|c| {
            if (third_party && !c.third_party) || !c.visible(site, flags) {
                return false;
            }
            let allowed = |untrusted: bool| {
                rules[usize::from(untrusted)][usize::from(c.third_party)]
                    .state(c.expires.is_none(), c.policy)
                    .is_ok_and(|state| {
                        state != COOKIE_STATE_REJECT
                            && (!c.third_party || state != COOKIE_STATE_LEASH)
                    })
            };
            allowed(restricted) && (restricted || !c.restricted || allowed(true))
        })
        .collect();
    if found.is_empty() {
        return Err(err::ERROR_NO_MORE_ITEMS);
    }
    // Wine walks domains from host to parent, longest path first, then
    // insertion order within the same container.
    found.sort_by_key(|c| std::cmp::Reverse((c.domain.len(), c.path.len())));
    let mut result = String::new();
    for (i, c) in found.into_iter().enumerate() {
        if i != 0 {
            result.push_str("; ");
        }
        result.push_str(&c.name);
        if !c.value.is_empty() {
            result.push('=');
            result.push_str(&c.value);
        }
    }
    Ok(result)
}

unsafe fn set_cookie(
    url: *const u8,
    name: *const u8,
    data: *const u8,
    flags: u32,
    reserved: usize,
    wide: bool,
    legacy: bool,
) -> u32 {
    let set = || -> Result<u32, u32> {
        if url.is_null()
            || data.is_null()
            || (reserved != 0 && flags & INTERNET_COOKIE_EVALUATE_P3P == 0)
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if flags & !(READ_FLAGS | INTERNET_COOKIE_EVALUATE_P3P) != 0 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let site = parse_site(url, wide)?;
        let name = (!name.is_null())
            .then(|| guest_text(name, wide))
            .transpose()?;
        let mut cookie = Cookie::parse(&site, name.as_deref(), &guest_text(data, wide)?, flags)?;
        if reserved != 0 {
            let policy = guest_text(reserved as *const u8, wide)?;
            cookie.policy = Some(privacy::Compact::parse(&policy)?);
        }
        let resolved = privacy::resolve_zone_policy(
            &site.url,
            &site.host,
            flags & INTERNET_FLAG_RESTRICTED_ZONE != 0,
        );
        cookie.store(flags, resolved, legacy)
    };
    match set() {
        Ok(state) => state,
        Err(code) => {
            if code == err::ERROR_NOT_SUPPORTED {
                log::warn!(
                    "InternetSetCookieEx cannot apply flags {flags:#x} or this privacy policy"
                );
            }
            crate::teb::set_last_error(code);
            if matches!(code, ERROR_INVALID_OPERATION | err::ERROR_ACCESS_DENIED) {
                COOKIE_STATE_REJECT
            } else {
                COOKIE_STATE_UNKNOWN
            }
        }
    }
}

unsafe fn get_cookie(
    url: *const u8,
    out: *mut u8,
    size: *mut u32,
    flags: u32,
    reserved: *mut c_void,
    wide: bool,
) -> BOOL {
    if size.is_null() || !reserved.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if flags & !READ_FLAGS != 0 {
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    let value = match parse_site(url, wide)
        .map_err(|_| err::ERROR_INVALID_PARAMETER)
        .and_then(|site| get_cookies(&site, flags))
    {
        Ok(s) => s,
        Err(code) => {
            // GetCookieExA converts through a separate wide buffer and
            // reports zero converted bytes when the wide query fails.
            if !wide {
                size.write_unaligned(0);
            }
            return fail(code);
        }
    };
    let units = if wide {
        value.encode_utf16().count()
    } else {
        value.len()
    } + 1;
    // W reports a byte count on probe or shortage but a WCHAR count on
    // copy. Both counts include the terminator. No partial cookie data.
    if out.is_null() || (size.read_unaligned() as usize) < units {
        size.write_unaligned((units * if wide { 2 } else { 1 }) as u32);
        return if out.is_null() {
            TRUE
        } else {
            fail(err::ERROR_INSUFFICIENT_BUFFER)
        };
    }
    if wide {
        strings::write_wide_z(out.cast(), units, &value);
    } else {
        strings::write_ansi_z(out, units, &value);
    }
    size.write_unaligned(units as u32);
    TRUE
}

pub unsafe extern "win64" fn InternetSetCookieExA(
    url: LPCSTR,
    name: LPCSTR,
    data: LPCSTR,
    flags: u32,
    reserved: usize,
) -> u32 {
    set_cookie(url, name, data, flags, reserved, false, false)
}

pub unsafe extern "win64" fn InternetSetCookieExW(
    url: LPCWSTR,
    name: LPCWSTR,
    data: LPCWSTR,
    flags: u32,
    reserved: usize,
) -> u32 {
    set_cookie(
        url.cast(),
        name.cast(),
        data.cast(),
        flags,
        reserved,
        true,
        false,
    )
}

pub unsafe extern "win64" fn InternetSetCookieA(url: LPCSTR, name: LPCSTR, data: LPCSTR) -> BOOL {
    matches!(
        set_cookie(url, name, data, 0, 0, false, true),
        COOKIE_STATE_ACCEPT | COOKIE_STATE_LEASH | COOKIE_STATE_DOWNGRADE
    ) as BOOL
}

pub unsafe extern "win64" fn InternetSetCookieW(
    url: LPCWSTR,
    name: LPCWSTR,
    data: LPCWSTR,
) -> BOOL {
    matches!(
        set_cookie(url.cast(), name.cast(), data.cast(), 0, 0, true, true),
        COOKIE_STATE_ACCEPT | COOKIE_STATE_LEASH | COOKIE_STATE_DOWNGRADE
    ) as BOOL
}

// WinINet ignores the name parameter on retrieval (see Wine test_complicated_cookie).
pub unsafe extern "win64" fn InternetGetCookieExA(
    url: LPCSTR,
    _name: LPCSTR,
    out: LPSTR,
    size: *mut u32,
    flags: u32,
    reserved: *mut c_void,
) -> BOOL {
    get_cookie(url, out, size, flags, reserved, false)
}

pub unsafe extern "win64" fn InternetGetCookieExW(
    url: LPCWSTR,
    _name: LPCWSTR,
    out: LPWSTR,
    size: *mut u32,
    flags: u32,
    reserved: *mut c_void,
) -> BOOL {
    get_cookie(url.cast(), out.cast(), size, flags, reserved, true)
}

pub unsafe extern "win64" fn InternetGetCookieA(
    url: LPCSTR,
    name: LPCSTR,
    out: LPSTR,
    size: *mut u32,
) -> BOOL {
    InternetGetCookieExA(url, name, out, size, 0, std::ptr::null_mut())
}

pub unsafe extern "win64" fn InternetGetCookieW(
    url: LPCWSTR,
    name: LPCWSTR,
    out: LPWSTR,
    size: *mut u32,
) -> BOOL {
    InternetGetCookieExW(url, name, out, size, 0, std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::wininet::{InternetSetOptionA, InternetSetOptionW};
    use std::ptr::{null, null_mut};

    // Ending a browser session affects every domain. Serialize these tests
    // even if the containing suite is accidentally run with several threads.
    static SESSION: Mutex<()> = Mutex::new(());

    unsafe fn read(url: LPCSTR, flags: u32) -> Result<String, u32> {
        let mut data = [0xabu8; 256];
        let mut len = data.len() as u32;
        if InternetGetCookieExA(url, null(), data.as_mut_ptr(), &mut len, flags, null_mut())
            == FALSE
        {
            assert_eq!(len, 0);
            assert_eq!(data, [0xab; 256]);
            return Err(crate::teb::last_error());
        }
        let value = strings::read_ansi_z(data.as_ptr(), data.len());
        assert_eq!(len as usize, value.len() + 1);
        Ok(value)
    }

    #[test]
    fn cookie_probe_sizes_and_unaligned_cross_width_output() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            let url = c"https://cross-width.invalid/".as_ptr().cast();
            let mut wide = [0xa5u8; 128];
            let url_w = wide.as_mut_ptr().add(1).cast::<u16>();
            strings::write_wide_z(url_w, 63, "https://cross-width.invalid/");
            let mut count = [0xa5u8; 6];
            let size = count.as_mut_ptr().add(1).cast::<u32>();
            let mut storage = [0x33u8; 64];
            let output = storage.as_mut_ptr().add(1).cast::<u16>();
            let value = "id=π🌏";
            let needed = value.encode_utf16().count() as u32 + 1;
            assert_eq!(
                InternetSetCookieA(url, null(), c"id=π🌏".as_ptr().cast()),
                TRUE
            );
            assert_eq!(InternetGetCookieW(url_w, null(), null_mut(), size), TRUE);
            assert_eq!(size.read_unaligned(), 2 * needed);
            size.write_unaligned(needed - 1);
            assert_eq!(InternetGetCookieW(url_w, null(), output, size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned(), 2 * needed);
            assert_eq!(storage, [0x33; 64]);
            size.write_unaligned(needed);
            assert_eq!(InternetGetCookieW(url_w, null(), output, size), TRUE);
            assert_eq!(size.read_unaligned(), needed);
            assert_eq!(strings::read_wide_z(output, 31), value);
            assert_eq!((storage[0], storage[1 + 2 * needed as usize]), (0x33, 0x33));

            let name = strings::to_wide_z("ID");
            let data = strings::to_wide_z("résumé");
            assert_eq!(
                InternetSetCookieW(url_w, name.as_ptr(), data.as_ptr()),
                TRUE
            );
            let expected = "ID=résumé";
            assert_eq!(InternetGetCookieA(url, null(), null_mut(), size), TRUE);
            assert_eq!(size.read_unaligned() as usize, expected.len() + 1);
            size.write_unaligned(expected.len() as u32);
            storage.fill(0x33);
            assert_eq!(InternetGetCookieA(url, null(), output.cast(), size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned() as usize, expected.len() + 1);
            assert_eq!(storage, [0x33; 64]);
            assert_eq!(InternetGetCookieA(url, null(), output.cast(), size), TRUE);
            assert_eq!(size.read_unaligned() as usize, expected.len() + 1);
            assert_eq!(strings::read_ansi_z(output.cast(), 63), expected);
            assert_eq!((count[0], count[5]), (0xa5, 0xa5));
            end_browser_session();
        }
    }

    #[test]
    fn cookie_domain_boundaries_directory_and_order() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            let source = c"https://a.store.invalid:8443/Foo/index?x=/discard/"
                .as_ptr()
                .cast();
            for field in [
                c"A=1; domain=.STORE.invalid; path=/",
                c"B=2; domain=store.invalid; ignored; path=/foo",
                c"C=3; domain=store.invalid",
                c"D=4",
            ] {
                assert_eq!(
                    InternetSetCookieA(source, null(), field.as_ptr().cast()),
                    TRUE
                );
            }
            assert_eq!(read(source, 0).unwrap(), "D=4; C=3; B=2; A=1");
            let sibling = c"http://b.store.invalid/foo/bar".as_ptr().cast();
            assert_eq!(read(sibling, 0).unwrap(), "C=3; B=2; A=1");
            assert_eq!(
                read(c"https://b.store.invalid/foobar".as_ptr().cast(), 0).unwrap(),
                "A=1"
            );
            assert_eq!(
                read(c"https://b.store.invalid/foobar/".as_ptr().cast(), 0).unwrap(),
                "B=2; A=1"
            );
            assert_eq!(
                read(c"https://nostore.invalid/foo/bar".as_ptr().cast(), 0),
                Err(err::ERROR_NO_MORE_ITEMS)
            );
            let mut out = [0x44u8; 32];
            let mut len = out.len() as u32;
            assert_eq!(
                InternetGetCookieA(sibling, c"A".as_ptr().cast(), out.as_mut_ptr(), &mut len),
                TRUE
            );
            assert_eq!(
                strings::read_ansi_z(out.as_ptr(), out.len()),
                "C=3; B=2; A=1"
            );

            // Neither a sibling domain nor an incomplete label may be set.
            for field in [
                c"X=1; domain=b.store.invalid",
                c"X=1; domain=tore.invalid",
                c"X=1; domain=invalid",
            ] {
                assert_eq!(
                    InternetSetCookieExA(source, null(), field.as_ptr().cast(), 0, 0),
                    COOKIE_STATE_UNKNOWN
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(read(source, 0).unwrap(), "D=4; C=3; B=2; A=1");
            end_browser_session();
        }
    }

    #[test]
    fn http_only_protects_creation_replacement_and_expiration() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            let url = c"https://hidden.invalid/".as_ptr().cast();
            let url_w = strings::to_wide_z("https://hidden.invalid/");
            let field = strings::to_wide_z("X=1; Secure; HttpOnly");
            let flag = INTERNET_COOKIE_HTTPONLY;
            assert_eq!(
                InternetSetCookieExW(url_w.as_ptr(), null(), field.as_ptr(), 0, 0),
                COOKIE_STATE_REJECT
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_OPERATION);
            assert_eq!(read(url, flag), Err(err::ERROR_NO_MORE_ITEMS));
            assert_eq!(
                InternetSetCookieExW(url_w.as_ptr(), null(), field.as_ptr(), flag, 0),
                COOKIE_STATE_ACCEPT
            );
            assert_eq!(read(url, 0), Err(err::ERROR_NO_MORE_ITEMS));
            assert_eq!(
                read(c"http://hidden.invalid/".as_ptr().cast(), flag),
                Err(err::ERROR_NO_MORE_ITEMS)
            );
            let mut out = [0u16; 4];
            let mut len = out.len() as u32;
            assert_eq!(
                InternetGetCookieExW(
                    url_w.as_ptr(),
                    null(),
                    out.as_mut_ptr(),
                    &mut len,
                    flag,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(out, [88, 61, 49, 0]);
            assert_eq!(len, 4);
            let delete = c"x=ignored; expires=Thu, 01-Jan-1970 00:00:00 GMT";
            for new in [c"x=changed", delete] {
                assert_eq!(InternetSetCookieA(url, null(), new.as_ptr().cast()), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_OPERATION);
                assert_eq!(read(url, flag).unwrap(), "X=1");
            }
            assert_eq!(
                InternetSetCookieExA(url, null(), delete.as_ptr().cast(), flag, 0),
                COOKIE_STATE_ACCEPT
            );
            assert_eq!(read(url, flag), Err(err::ERROR_NO_MORE_ITEMS));
        }
    }

    #[test]
    fn option_42_expires_only_session_cookies() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            let url = c"http://session-end.invalid/".as_ptr().cast();
            let dated = c"saved=yes; Expires=Fri, 01 Jan 2100 00:00:00 GMT";
            assert_eq!(InternetSetCookieA(url, null(), dated.as_ptr().cast()), TRUE);
            for set in [InternetSetOptionA, InternetSetOptionW] {
                for field in [c"session=1; expires=", c"empty"] {
                    assert_eq!(InternetSetCookieA(url, null(), field.as_ptr().cast()), TRUE);
                }
                assert_eq!(read(url, 0).unwrap(), "saved=yes; session=1; empty");
                assert_eq!(set(0, 42, null(), 0), TRUE);
                assert_eq!(read(url, 0).unwrap(), "saved=yes");
            }
            let delete = c"saved=; expires=Tue, 01 Jan 1980 00:00:00 GMT";
            assert_eq!(
                InternetSetCookieA(url, null(), delete.as_ptr().cast()),
                TRUE
            );
            assert_eq!(read(url, 0), Err(err::ERROR_NO_MORE_ITEMS));
        }
    }

    #[test]
    fn incomplete_expiry_dates_are_session_cookies_even_for_past_years() {
        let _session = SESSION.lock().unwrap();
        assert_eq!(
            expiry("Fri, 01-Jan-2100 00:00:00 GMT").unwrap() % 10_000_000,
            0
        );
        assert_eq!(expiry("Tue, 31-Feb-1980 00:00:00 GMT"), None);
        let url = c"https://incomplete-date.invalid/".as_ptr().cast();
        unsafe {
            for field in [
                c"past=1; Expires=Tue, 01-Jan-1980 00:00:",
                c"future=2; Expires=Fri, 01-Jan-2100 00:00:",
                c"invalid=3; Expires=not-a-day 00:00:00 GMT",
            ] {
                assert_eq!(InternetSetCookieA(url, null(), field.as_ptr().cast()), TRUE);
            }
            assert_eq!(read(url, 0).unwrap(), "past=1; future=2; invalid=3");
            assert_eq!(InternetSetOptionW(0, 42, null(), 0), TRUE);
            assert_eq!(read(url, 0), Err(err::ERROR_NO_MORE_ITEMS));
        }
    }

    #[test]
    fn cookie_bad_parameters_and_unsupported_flags_are_non_mutating() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            let url = c"https://bad-args.invalid/".as_ptr().cast();
            let field = c"key=value".as_ptr().cast();
            let mut size = 71;
            assert_eq!(InternetSetCookieA(null(), null(), field), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(InternetSetCookieA(url, null(), null()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternetSetCookieExA(url, null(), field, 0, 1usize << 40),
                COOKIE_STATE_UNKNOWN
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternetSetCookieExA(url, null(), field, 0x80, 0),
                COOKIE_STATE_UNKNOWN
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                InternetGetCookieExA(url, null(), null_mut(), &mut size, 0x40, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(size, 71);
            assert_eq!(
                InternetGetCookieA(url, null(), null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternetGetCookieA(
                    c"about:blank".as_ptr().cast(),
                    null(),
                    null_mut(),
                    &mut size
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(size, 0);
            size = 71;
            let invalid = strings::to_wide_z("about:blank");
            assert_eq!(
                InternetGetCookieW(invalid.as_ptr(), null(), null_mut(), &mut size),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(size, 71);
            assert_eq!(read(url, 0), Err(err::ERROR_NO_MORE_ITEMS));
        }
    }

    #[test]
    fn site_policy_minimizes_domains_and_enumerates_by_tchar() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            assert_eq!(InternetClearAllPerSiteCookieDecisions(), TRUE);
            let host = c"www.Example.co.uk.".as_ptr().cast();
            let sibling = strings::to_wide_z("mail.example.co.uk");
            let decision = COOKIE_STATE_DOWNGRADE;
            assert_eq!(InternetSetPerSiteCookieDecisionA(host, decision), TRUE);
            let mut set = [0x33u8; 6];
            let value = set.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                InternetGetPerSiteCookieDecisionW(sibling.as_ptr(), value),
                TRUE
            );
            assert_eq!(value.read_unaligned(), decision);
            assert_eq!(
                InternetGetPerSiteCookieDecisionA(c"other.co.uk".as_ptr().cast(), value),
                FALSE
            );
            assert_eq!(value.read_unaligned(), decision);
            let mut out = [0x42u8; 64];
            let mut count = [0x41u8; 6];
            let size = count.as_mut_ptr().add(1).cast::<u32>();
            let dest = out.as_mut_ptr().add(1).cast::<u16>();
            value.write_unaligned(0x11223344);
            size.write_unaligned(13);
            assert_eq!(
                InternetEnumPerSiteCookieDecisionW(dest, size, value, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned(), 14);
            assert_eq!(value.read_unaligned(), 0x11223344);
            assert_eq!(out, [0x42; 64]);
            assert_eq!(
                InternetEnumPerSiteCookieDecisionW(dest, size, value, 0),
                TRUE
            );
            assert_eq!(strings::read_wide_z(dest, 14), "example.co.uk");
            assert_eq!(size.read_unaligned(), 13);
            assert_eq!(value.read_unaligned(), decision);
            assert_eq!(
                (out[0], out[29], count[0], count[5], set[0], set[5]),
                (0x42, 0x42, 0x41, 0x41, 0x33, 0x33)
            );
            assert_eq!(
                InternetSetPerSiteCookieDecisionW(sibling.as_ptr(), COOKIE_STATE_ACCEPT),
                TRUE
            );
            assert_eq!(InternetGetPerSiteCookieDecisionA(host, value), TRUE);
            assert_eq!(value.read_unaligned(), COOKIE_STATE_ACCEPT);
            size.write_unaligned(63);
            assert_eq!(
                InternetEnumPerSiteCookieDecisionA(dest.cast(), size, value, 0),
                TRUE
            );
            assert_eq!(strings::read_ansi_z(dest.cast(), 14), "example.co.uk");
            assert_eq!(
                InternetEnumPerSiteCookieDecisionA(dest.cast(), size, value, 1),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_ITEMS);
            let idn = strings::to_wide_z("Shop.bücher.invalid");
            assert_eq!(
                InternetSetPerSiteCookieDecisionW(idn.as_ptr(), COOKIE_STATE_REJECT),
                TRUE
            );
            assert_eq!(
                InternetGetPerSiteCookieDecisionA(c"xn--bcher-kva.invalid".as_ptr().cast(), value),
                TRUE
            );
            assert_eq!(value.read_unaligned(), COOKIE_STATE_REJECT);
            for invalid in [c"https://host.invalid/", c"bad..host", c"host.invalid:80"] {
                assert_eq!(
                    InternetSetPerSiteCookieDecisionA(invalid.as_ptr().cast(), decision),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_NAME);
            }
            assert_eq!(
                InternetSetPerSiteCookieDecisionA(host, COOKIE_STATE_PROMPT),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                InternetSetPerSiteCookieDecisionA(host, COOKIE_STATE_UNKNOWN),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(InternetClearAllPerSiteCookieDecisions(), TRUE);
            assert_eq!(InternetGetPerSiteCookieDecisionA(host, value), FALSE);
            assert_eq!(
                InternetEnumPerSiteCookieDecisionA(dest.cast(), size, value, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_ITEMS);
        }
    }

    #[test]
    fn explicit_cookie_decisions_gate_writes_reads_and_ending_a_session() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            assert_eq!(InternetClearAllPerSiteCookieDecisions(), TRUE);
            let url = c"https://portal.site.invalid/account".as_ptr().cast();
            let host = c"site.invalid".as_ptr().cast();
            let set = |value| InternetSetPerSiteCookieDecisionA(host, value);
            let third = INTERNET_COOKIE_THIRD_PARTY;
            let save =
                |flags| InternetSetCookieExA(url, null(), c"session=1".as_ptr().cast(), flags, 0);
            assert_eq!(set(COOKIE_STATE_REJECT), TRUE);
            assert_eq!(save(0), COOKIE_STATE_REJECT);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(set(COOKIE_STATE_DOWNGRADE), TRUE);
            assert_eq!(
                InternetSetCookieExA(
                    url,
                    null(),
                    c"dated=1; expires=Fri, 01 Jan 2100 00:00:00 GMT"
                        .as_ptr()
                        .cast(),
                    0,
                    0
                ),
                COOKIE_STATE_DOWNGRADE
            );
            assert_eq!(read(url, 0).unwrap(), "dated=1");
            end_browser_session();
            assert_eq!(read(url, 0), Err(err::ERROR_NO_MORE_ITEMS));
            assert_eq!(set(COOKIE_STATE_LEASH), TRUE);
            assert_eq!(save(third), COOKIE_STATE_REJECT);
            assert_eq!(save(0), COOKIE_STATE_LEASH);
            assert_eq!(read(url, third), Err(err::ERROR_NO_MORE_ITEMS));
            assert_eq!(set(COOKIE_STATE_ACCEPT), TRUE);
            assert_eq!(
                InternetSetCookieExA(url, null(), c"third=2".as_ptr().cast(), third, 0),
                COOKIE_STATE_ACCEPT
            );
            assert_eq!(read(url, third).unwrap(), "third=2");
            assert_eq!(read(url, 0).unwrap(), "session=1; third=2");
            assert_eq!(set(COOKIE_STATE_REJECT), TRUE);
            assert_eq!(read(url, 0), Err(err::ERROR_NO_MORE_ITEMS));
            assert_eq!(InternetClearAllPerSiteCookieDecisions(), TRUE);
            assert_eq!(read(url, 0).unwrap(), "session=1");
            assert_eq!(read(url, third), Err(err::ERROR_NO_MORE_ITEMS));
            end_browser_session();

            // Do not accept a domain attribute scoped to the shared suffix.
            let pl = c"https://www.portal.example.com.pl/".as_ptr().cast();
            assert_eq!(
                InternetSetCookieA(pl, null(), c"key=value; domain=com.pl".as_ptr().cast()),
                FALSE
            );
            assert_eq!(
                InternetSetCookieA(
                    pl,
                    null(),
                    c"key=value; domain=example.com.pl".as_ptr().cast()
                ),
                TRUE
            );
            end_browser_session();
        }
    }

    #[test]
    fn restricted_zone_rechecks_untrusted_policy_and_preserves_http_only() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            let site = "https://restricted.invalid/";
            let url = c"https://restricted.invalid/".as_ptr().cast();
            let wide = strings::to_wide_z(site);
            let field = strings::to_wide_z("secret=value; HttpOnly");
            let restricted = INTERNET_FLAG_RESTRICTED_ZONE;
            let http = INTERNET_COOKIE_HTTPONLY;
            let attempted = || {
                InternetSetCookieExW(wide.as_ptr(), null(), field.as_ptr(), restricted | http, 0)
            };
            let set = |kind, template| PrivacySetZonePreferenceW(4, kind, template, null());
            assert_eq!(
                InternetSetCookieA(url, null(), c"ordinary=1".as_ptr().cast()),
                TRUE
            );
            assert_eq!(attempted(), COOKIE_STATE_REJECT);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(read(url, restricted), Err(err::ERROR_NO_MORE_ITEMS));
            assert_eq!(read(url, http).unwrap(), "ordinary=1");
            assert_eq!(set(0, 5), 0);
            assert_eq!(attempted(), COOKIE_STATE_ACCEPT);
            assert_eq!(read(url, restricted).unwrap(), "ordinary=1");
            assert_eq!(
                read(url, restricted | http).unwrap(),
                "ordinary=1; secret=value"
            );
            let third = INTERNET_COOKIE_THIRD_PARTY;
            assert_eq!(
                InternetSetCookieExA(
                    url,
                    null(),
                    c"third=ok".as_ptr().cast(),
                    restricted | third,
                    0
                ),
                COOKIE_STATE_REJECT
            );
            assert_eq!(set(1, 5), 0);
            assert_eq!(
                InternetSetCookieExA(
                    url,
                    null(),
                    c"third=ok".as_ptr().cast(),
                    restricted | third,
                    0
                ),
                COOKIE_STATE_ACCEPT
            );
            let mut data = [0xaaaau16; 32];
            let mut size = 32;
            assert_eq!(
                InternetGetCookieExW(
                    wide.as_ptr(),
                    null(),
                    data.as_mut_ptr(),
                    &mut size,
                    restricted | third,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(strings::read_wide_z(data.as_ptr(), 32), "third=ok");
            assert_eq!((size, data[size as usize]), (9, 0xaaaa));
            assert_eq!(set(0, 0), 0);
            assert_eq!(set(1, 0), 0);
            assert_eq!(read(url, restricted | http), Err(err::ERROR_NO_MORE_ITEMS));
            assert_eq!(read(url, http).unwrap(), "ordinary=1");
            assert_eq!(
                InternetSetCookieExA(url, null(), c"internal=1".as_ptr().cast(), 0x200, 0),
                COOKIE_STATE_UNKNOWN
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            end_browser_session();
            crate::thread::defer_lock(&PROFILE).preferences.clear();
        }
    }

    #[test]
    fn zone_preferences_are_independent_and_apply_to_explicit_cookie_apis() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            let get = |zone, kind| {
                let mut template = u32::MAX;
                assert_eq!(
                    PrivacyGetZonePreferenceW(zone, kind, &mut template, null_mut(), null_mut()),
                    0
                );
                template
            };
            let set = |kind, template| PrivacySetZonePreferenceW(3, kind, template, null());
            assert_eq!(
                PrivacyGetZonePreferenceW(3, 0, null_mut(), null_mut(), null_mut()),
                0
            );
            assert_eq!(
                (get(1, 0), get(2, 0), get(3, 0), get(3, 1), get(4, 1)),
                (5, 5, 3, 3, 0)
            );
            assert_eq!(set(0, 0), 0);
            assert_eq!(set(1, 5), 0);
            assert_eq!((get(3, 0), get(3, 1)), (0, 5));
            let url = c"https://preferences.invalid/path".as_ptr().cast();
            let set_ex = |data, flags| InternetSetCookieExA(url, null(), data, flags, 0);
            let field = c"hidden=1".as_ptr().cast();
            assert_eq!(set_ex(field, 0), COOKIE_STATE_REJECT);
            assert_eq!(InternetSetCookieA(url, null(), field), TRUE);
            assert_eq!(read(url, 0), Err(err::ERROR_NO_MORE_ITEMS));
            assert_eq!(
                set_ex(c"third=ok".as_ptr().cast(), INTERNET_COOKIE_THIRD_PARTY),
                COOKIE_STATE_ACCEPT
            );
            assert_eq!(read(url, INTERNET_COOKIE_THIRD_PARTY).unwrap(), "third=ok");
            assert_eq!(set(1, 3), 0);
            assert_eq!(set(0, 5), 0);
            assert_eq!(read(url, 0).unwrap(), "hidden=1");
            let localhost = c"http://localhost/path".as_ptr().cast();
            assert_eq!(set(0, 1), 0);
            assert_eq!(set_ex(field, 0), COOKIE_STATE_REJECT);
            assert_eq!(
                InternetSetCookieExA(localhost, null(), field, 0, 0),
                COOKIE_STATE_ACCEPT
            );
            assert_eq!(set(0, 3), 0);
            end_browser_session();
            crate::thread::defer_lock(&PROFILE).preferences.clear();
        }
    }

    #[test]
    fn custom_p3p_matches_ordered_case_sensitive_clauses_and_rechecks_reads() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            let url = c"https://compact.invalid/path".as_ptr().cast();
            let flags = INTERNET_COOKIE_EVALUATE_P3P;
            let configure = |rules: &str| {
                let wide = strings::to_wide_z(rules);
                PrivacySetZonePreferenceW(3, 0, 100, wide.as_ptr())
            };
            let save = |header: &std::ffi::CStr| {
                InternetSetCookieExA(
                    url,
                    null(),
                    c"x=original".as_ptr().cast(),
                    flags,
                    header.as_ptr() as usize,
                )
            };
            assert_eq!(
                configure("IE6-P3PSettings/V1: /FIN&CONi=a/ /FIN=r/ /CON&!TEL=a/ nopolicy=r /=r/"),
                0
            );
            assert_eq!(save(c"P3P: CP=\"FIN FIN CONi\""), COOKIE_STATE_ACCEPT);
            assert_eq!(save(c"CP=\"FIN CONo\""), COOKIE_STATE_REJECT);
            assert_eq!(save(c"CP=\"FIN coni\""), COOKIE_STATE_REJECT);
            assert_eq!(save(c"CP=\"CON TEL\""), COOKIE_STATE_REJECT);
            assert_eq!(read(url, 0).unwrap(), "x=original");
            assert_eq!(save(c"CP=\"CON\""), COOKIE_STATE_ACCEPT);
            assert_eq!(save(c"CP=\"CON\"\r\nX: value"), COOKIE_STATE_UNKNOWN);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(save(c"policyref=\"/policy.xml\""), COOKIE_STATE_UNKNOWN);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            for invalid in [
                "IE6-P3PSettings/V1: /fin=a/",
                "IE6-P3PSettings/V1: /FIN&=r/",
                "IE6-P3PSettings/V1: /FIN&a=a/",
                "IE6-P3PSettings/V1: /!!FIN=a/",
                "IE6-P3PSettings/V1: /CONi=r/ /=x/",
                "IE6-P3PSettings/V1: /=a/ /FIN=Z/",
                "IE6-P3PSettings/V1: /FIN&r =a/",
                "IE6-P3PSettings/V1: nopolicy=a nopolicy=r",
            ] {
                assert_eq!(configure(invalid), err::ERROR_INVALID_DATA);
            }
            assert_eq!(read(url, 0).unwrap(), "x=original");
            assert_eq!(configure("IE6-P3PSettings/V1: /CON=r/ /=a/"), 0);
            assert_eq!(read(url, 0), Err(err::ERROR_NO_MORE_ITEMS));
            assert_eq!(configure("IE6-P3PSettings/V1: /CON=a/ nopolicy=r /=r/"), 0);
            assert_eq!(read(url, 0).unwrap(), "x=original");
            assert_eq!(
                InternetSetCookieExA(url, null(), c"x=bad".as_ptr().cast(), flags, 0),
                COOKIE_STATE_REJECT
            );
            assert_eq!(read(url, 0).unwrap(), "x=original");
            end_browser_session();
            assert_eq!(PrivacySetZonePreferenceW(3, 0, 3, null()), 0);
            crate::thread::defer_lock(&PROFILE).preferences.clear();
        }
    }

    #[test]
    fn compact_policy_unaligned_wide_header_and_third_party_session_downgrade() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            let url = strings::to_wide_z("https://compact-third.invalid/");
            let a = c"https://compact-third.invalid/".as_ptr().cast();
            let flags = INTERNET_COOKIE_EVALUATE_P3P | INTERNET_COOKIE_THIRD_PARTY;
            let rules = strings::to_wide_z("IE6-P3PSettings/V1: /FIN=d/ session=a nopolicy=r /=r/");
            let mut buf = [0x33u8; 64];
            let header = buf.as_mut_ptr().add(1).cast::<u16>();
            strings::write_wide_z(header, 31, "p3p: CP=\"FIN\"");
            let data = strings::to_wide_z("sample=1; expires=Fri, 01 Jan 2100 00:00:00 GMT");
            let set = || {
                InternetSetCookieExW(url.as_ptr(), null(), data.as_ptr(), flags, header as usize)
            };
            assert_eq!(set(), COOKIE_STATE_UNKNOWN);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(PrivacySetZonePreferenceW(3, 1, 100, rules.as_ptr()), 0);
            assert_eq!(set(), COOKIE_STATE_DOWNGRADE);
            assert_eq!(read(a, INTERNET_COOKIE_THIRD_PARTY).unwrap(), "sample=1");
            assert_eq!((buf[0], buf[63]), (0x33, 0x33));
            end_browser_session();
            assert_eq!(
                read(a, INTERNET_COOKIE_THIRD_PARTY),
                Err(err::ERROR_NO_MORE_ITEMS)
            );
            assert_eq!(PrivacySetZonePreferenceW(3, 1, 3, null()), 0);
            crate::thread::defer_lock(&PROFILE).preferences.clear();
        }
    }

    #[test]
    fn custom_privacy_query_retries_without_touching_short_output() {
        let _session = SESSION.lock().unwrap();
        unsafe {
            let rules = "IE6-P3PSettings/V1: nopolicy=d session=a";
            let set = |text| {
                let wide = strings::to_wide_z(text);
                PrivacySetZonePreferenceW(3, 0, 100, wide.as_ptr())
            };
            assert_eq!(set(rules), 0);
            assert_eq!(set("IE6-P3PSettings/V1: /DEM=p/"), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                set("IE6-P3PSettings/V1: always=p"),
                err::ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                set("IE6-P3PSettings/V1: session=r"),
                err::ERROR_INVALID_DATA
            );
            assert_eq!(
                PrivacySetZonePreferenceW(3, 0, 101, null()),
                err::ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                PrivacySetZonePreferenceW(3, 2, 0, null()),
                err::ERROR_INVALID_PARAMETER
            );
            let mut ids = [0x11u8; 6];
            let template = ids.as_mut_ptr().add(1).cast::<u32>();
            let mut storage = [0x55u8; 130];
            let out = storage.as_mut_ptr().add(1).cast::<u16>();
            let mut count = [0x33u8; 6];
            let len = count.as_mut_ptr().add(1).cast::<u32>();
            len.write_unaligned(rules.len() as u32);
            assert_eq!(
                PrivacyGetZonePreferenceW(3, 0, template, out, len),
                err::ERROR_MORE_DATA
            );
            assert_eq!(len.read_unaligned(), rules.len() as u32 + 1);
            assert_eq!(template.read_unaligned(), 100);
            assert_eq!(storage, [0x55; 130]);
            assert_eq!(PrivacyGetZonePreferenceW(3, 0, template, out, len), 0);
            assert_eq!(len.read_unaligned(), rules.len() as u32);
            assert_eq!(strings::read_wide_z(out, 64), rules);
            assert_eq!(
                (count[0], count[5], ids[0], ids[5], storage[0], storage[129]),
                (0x33, 0x33, 0x11, 0x11, 0x55, 0x55)
            );
            let url = c"https://rules.invalid/".as_ptr().cast();
            let dated = c"saved=yes; expires=Fri, 01 Jan 2100 00:00:00 GMT"
                .as_ptr()
                .cast();
            let current = c"session=ok".as_ptr().cast();
            assert_eq!(
                InternetSetCookieExA(url, null(), dated, 0, 0),
                COOKIE_STATE_DOWNGRADE
            );
            assert_eq!(
                InternetSetCookieExA(url, null(), current, 0, 0),
                COOKIE_STATE_ACCEPT
            );
            assert_eq!(read(url, 0).unwrap(), "saved=yes; session=ok");
            end_browser_session();
            assert_eq!(read(url, 0), Err(err::ERROR_NO_MORE_ITEMS));
            assert_eq!(set("IE6-P3PSettings/V1: /=r/"), 0);
            assert_eq!(
                InternetSetCookieExA(url, null(), current, 0, 0),
                COOKIE_STATE_REJECT
            );
            assert_eq!(PrivacySetZonePreferenceW(3, 0, 3, null()), 0);
            crate::thread::defer_lock(&PROFILE).preferences.clear();
        }
    }
    #[test]
    fn domain_ordinal_requires_a_complete_label_and_rejects_public_parents() {
        unsafe {
            let mut storage = [0x71u8; 129];
            let d = storage.as_mut_ptr().add(1).cast::<u16>();
            for (domain, full, valid) in [
                ("test.invalid", "test.invalid", TRUE),
                ("Test.InValid", "www.mail.test.invalid", TRUE),
                ("test.invalid", "notatest.invalid", FALSE),
                ("test.invalid", "invalid", FALSE),
                ("invalid", "test.invalid", FALSE),
                ("mail.test.invalid", "test.invalid", FALSE),
                ("co.uk", "site.co.uk", FALSE),
                ("site.co.uk", "sub.site.co.uk", TRUE),
                ("bücher.invalid", "shop.xn--bcher-kva.invalid", TRUE),
            ] {
                strings::write_wide_z(d, 64, domain);
                let full = strings::to_wide_z(full);
                assert_eq!(
                    is_domain_legal_cookie_domain_w(d, full.as_ptr()),
                    valid,
                    "{domain}"
                );
                assert_eq!(storage[0], 0x71);
            }
            let valid = strings::to_wide_z("example.invalid");
            assert_eq!(
                is_domain_legal_cookie_domain_w(null(), valid.as_ptr()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for invalid in ["", ".", ".example.invalid"] {
                let invalid = strings::to_wide_z(invalid);
                assert_eq!(
                    is_domain_legal_cookie_domain_w(invalid.as_ptr(), valid.as_ptr()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_NAME);
                assert_eq!(
                    is_domain_legal_cookie_domain_w(valid.as_ptr(), invalid.as_ptr()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_NAME);
            }
        }
    }
}
