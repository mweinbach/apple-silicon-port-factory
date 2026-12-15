//! Process-local WinINet privacy preferences for explicit cookie calls.
//!
//! ABI and round-trip tests: Wine 12.0-rc2 include/wininet.h and
//! dlls/wininet/{internet.c,tests/internet.c}. The policy here handles
//! first-party and third-party settings and explicit P3P compact policies
//! with custom rules. There is no interactive prompt or policy reference I/O.
//! Microsoft Learn, PrivacySetZonePreferenceW, PrivacyGetZonePreferenceW,
//! and the IE6 Administration Kit SP1 Deployment Guide, pp. 414–415.
//! https://learn.microsoft.com/windows/win32/api/wininet/nf-wininet-privacysetzonepreferencew

use super::super::zones::cache::{
    self as zone_cache, ZoneCookiePolicy, URLZONE_INTERNET, URLZONE_INTRANET,
    URLZONE_LOCAL_MACHINE, URLZONE_TRUSTED, URLZONE_UNTRUSTED,
};
use super::{
    guest_text, site_key, Profile, COOKIE_STATE_ACCEPT, COOKIE_STATE_DOWNGRADE, COOKIE_STATE_LEASH,
    COOKIE_STATE_REJECT, INTERNET_COOKIE_THIRD_PARTY, PROFILE,
};
use crate::strings;
use crate::thread::defer_lock;
use crate::types::{err, LPCSTR, LPCWSTR, LPWSTR};

const PRIVACY_TEMPLATE_NO_COOKIES: u32 = 0;
const PRIVACY_TEMPLATE_HIGH: u32 = 1;
const PRIVACY_TEMPLATE_MEDIUM_HIGH: u32 = 2;
const PRIVACY_TEMPLATE_MEDIUM: u32 = 3;
const PRIVACY_TEMPLATE_MEDIUM_LOW: u32 = 4;
const PRIVACY_TEMPLATE_LOW: u32 = 5;
const PRIVACY_TEMPLATE_CUSTOM: u32 = 100;
const PRIVACY_TEMPLATE_ADVANCED: u32 = 101;
const PRIVACY_TYPE_THIRD_PARTY: u32 = 1;

fn validate(zone: u32, kind: u32) -> Result<(), u32> {
    if zone > URLZONE_UNTRUSTED || kind > PRIVACY_TYPE_THIRD_PARTY {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn default_template(zone: u32) -> u32 {
    match zone {
        URLZONE_INTERNET => PRIVACY_TEMPLATE_MEDIUM,
        URLZONE_LOCAL_MACHINE | URLZONE_INTRANET | URLZONE_TRUSTED => PRIVACY_TEMPLATE_LOW,
        _ => PRIVACY_TEMPLATE_NO_COOKIES,
    }
}

fn host_zone(host: &str) -> u32 {
    let intranet = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => !host.contains('.'),
    };
    if intranet {
        URLZONE_INTRANET
    } else {
        URLZONE_INTERNET
    }
}

// Token vocabulary and field syntax follow W3C P3P 1.0 sections 4.1–4.2.
// https://www.w3.org/TR/P3P/#compact_policies
// Preserve just membership. Duplicate tokens are insignificant, raw policy
// text never needs to be stored with cookies, and evaluation cannot recurse.
const BASIC: &[&str] = &[
    "NOI", "ALL", "CAO", "IDC", "OTI", "NON", "DSP", "COR", "MON", "LAW", "NID", "CUR", "OUR",
    "NOR", "STP", "LEG", "BUS", "IND", "PHY", "ONL", "UNI", "PUR", "FIN", "COM", "NAV", "INT",
    "DEM", "CNT", "STA", "POL", "HEA", "PRE", "LOC", "GOV", "OTC", "TST",
];
const QUALIFIED: &[&str] = &[
    "ADM", "DEV", "TAI", "PSA", "PSD", "IVA", "IVD", "CON", "HIS", "TEL", "OTP", "DEL", "SAM",
    "UNR", "PUB", "OTR",
];
const _: () = assert!(BASIC.len() + QUALIFIED.len() * 4 <= 128);

fn token_index(token: &str) -> Option<usize> {
    if let Some(index) = BASIC.iter().position(|&s| s == token) {
        return Some(index);
    }
    let base = token.get(..3)?;
    let index = QUALIFIED.iter().position(|&s| s == base)?;
    let qualifier = match &token[3..] {
        "" => 0,
        "a" => 1,
        "i" => 2,
        "o" => 3,
        _ => return None,
    };
    Some(BASIC.len() + index * 4 + qualifier)
}

fn token_bit(token: &str) -> Option<u128> {
    token_index(token).map(|index| 1u128 << index)
}

/// Maps a W3C P3P 1.0 compact-policy token to a unique non-negative index
/// (`0..100`), or `-1` for null, malformed, or unrecognized input.
///
/// WinSDK `Winineti.h`: `INTERNETAPI_(int) FindP3PPolicySymbol(_In_ const char *pszSymbol);`
/// Wine 12 `dlls/wininet/wininet.spec`: `118 stub -noname FindP3PPolicySymbol`.
/// Exported strictly by ordinal `#118` (`-noname`).
#[inline(never)]
pub(in crate::misc::wininet) unsafe extern "win64" fn find_p3p_policy_symbol(
    symbol: LPCSTR,
) -> i32 {
    if symbol.is_null() {
        return -1;
    }
    // W3C P3P 1.0 compact-policy tokens are 3 or 4 ASCII bytes. Reading at
    // most 8 bytes up to NUL avoids scanning unbounded guest memory and stays
    // safe at unaligned addresses and page boundaries.
    let mut bytes = [0u8; 8];
    let mut len = 0usize;
    while len < bytes.len() {
        let ptr = symbol.add(len);
        if crate::kernel32::memory::inaccessible(ptr as usize, 1, false).is_some() {
            return -1;
        }
        let b = ptr.read_unaligned();
        if b == 0 {
            break;
        }
        bytes[len] = b;
        len += 1;
    }
    if len == bytes.len() {
        return -1;
    }
    let Ok(text) = std::str::from_utf8(&bytes[..len]) else {
        return -1;
    };
    token_index(text).map_or(-1, |index| index as i32)
}

#[derive(Clone, Copy)]
pub(super) struct Compact(u128);

impl Compact {
    // InternetSetCookieEx takes a pointer-sized reserved parameter holding
    // an optional P3P header only with INTERNET_COOKIE_EVALUATE_P3P.
    // This supports a single inline CP field with no policy-ref fetches.
    pub(super) fn parse(text: &str) -> Result<Self, u32> {
        if text.contains(['\r', '\n']) {
            return Err(err::ERROR_INVALID_DATA);
        }
        let text = text.trim_matches([' ', '\t']);
        let field = if text
            .get(..4)
            .is_some_and(|s| s.eq_ignore_ascii_case("P3P:"))
        {
            text[4..].trim_start_matches([' ', '\t'])
        } else {
            text
        };
        let value = field
            .strip_prefix("CP=\"")
            .ok_or(err::ERROR_NOT_SUPPORTED)?
            .strip_suffix('"')
            .ok_or(err::ERROR_INVALID_DATA)?;
        let mut bits = 0;
        for token in value.split(' ') {
            if token.is_empty() || !token.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err(err::ERROR_INVALID_DATA);
            }
            // P3P 4.2 excludes unrecognized tokens from the compact policy.
            if let Some(bit) = token_bit(token) {
                bits |= bit;
            }
        }
        if bits == 0 {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(Self(bits))
    }
}

struct Clause {
    required: u128,
    excluded: u128,
    action: u32,
}

impl Clause {
    fn parse(expression: &str, decision: &str) -> Result<Self, u32> {
        let mut clause = Self {
            required: 0,
            excluded: 0,
            action: action(decision)?,
        };
        if expression.is_empty() {
            return Ok(clause);
        }
        for term in expression.split('&') {
            if let Some(token) = term.strip_prefix('!') {
                clause.excluded |= token_bit(token).ok_or(err::ERROR_INVALID_DATA)?;
            } else {
                clause.required |= token_bit(term).ok_or(err::ERROR_INVALID_DATA)?;
            }
        }
        Ok(clause)
    }

    fn matches(&self, policy: Compact) -> bool {
        policy.0 & self.required == self.required && policy.0 & self.excluded == 0
    }
}

#[derive(Default)]
pub(super) struct Custom {
    clauses: Vec<Clause>,
    no_policy: Option<u32>,
    accept_session: bool,
}

impl Custom {
    // PrivacySetZonePreferenceW evaluates logical clauses in source order.
    // The session and nopolicy rules have priority in their special cases.
    fn parse(text: &str) -> Result<Self, u32> {
        if text.len() > 64 * 1024 {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut words = text.split_ascii_whitespace();
        if words.next() != Some("IE6-P3PSettings/V1:") {
            return Err(err::ERROR_INVALID_DATA);
        }
        let mut rules = Self::default();
        for word in words {
            if word == "session=a" && !rules.accept_session {
                rules.accept_session = true;
            } else if let Some(code) = word.strip_prefix("nopolicy=") {
                if rules.no_policy.replace(action(code)?).is_some() {
                    return Err(err::ERROR_INVALID_DATA);
                }
            } else {
                let (expr, code) = if let Some(code) = word.strip_prefix("always=") {
                    ("", code)
                } else {
                    word.strip_prefix('/')
                        .and_then(|s| s.strip_suffix('/'))
                        .and_then(|s| s.split_once('='))
                        .ok_or(err::ERROR_INVALID_DATA)?
                };
                if rules.clauses.len() >= 256 {
                    return Err(err::ERROR_NOT_ENOUGH_MEMORY);
                }
                rules.clauses.push(Clause::parse(expr, code)?);
            }
        }
        if !rules.accept_session && rules.clauses.is_empty() && rules.no_policy.is_none() {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(rules)
    }

    fn evaluate(&self, session: bool, policy: Option<Compact>) -> Result<u32, u32> {
        if self.accept_session && session {
            return Ok(COOKIE_STATE_ACCEPT);
        }
        let selected = if let Some(policy) = policy {
            self.clauses
                .iter()
                .find(|c| c.matches(policy))
                .map(|c| c.action)
        } else {
            self.no_policy.or_else(|| {
                self.clauses
                    .iter()
                    .find(|c| c.required == 0 && c.excluded == 0)
                    .map(|c| c.action)
            })
        };
        // No implied acceptance for custom rules without a matching clause.
        selected.ok_or(err::ERROR_NOT_SUPPORTED)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Rule<'a> {
    All(u32),
    WithoutPolicy(u32),
    Custom(&'a Custom),
}

impl Rule<'_> {
    pub(super) fn state(self, session: bool, policy: Option<Compact>) -> Result<u32, u32> {
        match self {
            Self::All(state) => Ok(state),
            Self::Custom(custom) => custom.evaluate(session, policy),
            // Intermediate built-in templates have additional browser-specific
            // compact-policy criteria. Only handle their no-policy case here.
            Self::WithoutPolicy(state) if policy.is_none() => Ok(state),
            Self::WithoutPolicy(_) => Err(err::ERROR_NOT_SUPPORTED),
        }
    }
}

pub(super) struct Preference {
    template: u32,
    text: String,
    custom: Option<Custom>,
}

fn action(text: &str) -> Result<u32, u32> {
    match text {
        "a" => Ok(COOKIE_STATE_ACCEPT),
        "d" => Ok(COOKIE_STATE_DOWNGRADE),
        "l" => Ok(COOKIE_STATE_LEASH),
        "r" => Ok(COOKIE_STATE_REJECT),
        "p" => Err(err::ERROR_NOT_SUPPORTED), // requires interactive UI
        _ => Err(err::ERROR_INVALID_DATA),
    }
}

#[derive(Clone, Copy)]
pub(super) struct ZonePolicy {
    zone: u32,
    policy: ZoneCookiePolicy,
}

impl ZonePolicy {
    pub(super) fn is_untrusted(self) -> bool {
        self.zone == URLZONE_UNTRUSTED
    }
}

/// Resolve the live URLMON zone and `URLACTION_COOKIES_ENABLED` (`0x1a10`)
/// policy outside any `PROFILE` lock.
pub(super) unsafe fn resolve_zone_policy(url: &str, host: &str, restricted: bool) -> ZonePolicy {
    let zone = if restricted {
        URLZONE_UNTRUSTED
    } else {
        match zone_cache::map_url_to_zone(url) {
            Ok(URLZONE_INTERNET) if host_zone(host) == URLZONE_INTRANET => URLZONE_INTRANET,
            Ok(zone) => zone,
            Err(_) => return ZonePolicy { zone: URLZONE_UNTRUSTED, policy: ZoneCookiePolicy::Disallow },
        }
    };
    let policy = zone_cache::zone_cookie_policy(zone);
    ZonePolicy { zone, policy }
}

impl Profile {
    pub(super) fn rule(
        &self,
        host: &str,
        flags: u32,
        resolved: ZonePolicy,
        legacy_set: bool,
    ) -> Rule<'_> {
        match resolved.policy {
            ZoneCookiePolicy::Allow => return Rule::All(COOKIE_STATE_ACCEPT),
            ZoneCookiePolicy::Disallow => return Rule::All(COOKIE_STATE_REJECT),
            ZoneCookiePolicy::Query => {}
        }
        let third = flags & INTERNET_COOKIE_THIRD_PARTY != 0;
        let zone = resolved.zone;
        let pref = self.preferences.get(&(zone, u32::from(third)));
        let template = pref.map_or_else(|| default_template(zone), |p| p.template);
        // Explicit site choices override intermediate templates only.
        if template == PRIVACY_TEMPLATE_NO_COOKIES {
            // InternetSetCookie can create cookies even while blocked. They
            // remain unreadable until the guest changes this preference.
            return Rule::All(if legacy_set {
                COOKIE_STATE_ACCEPT
            } else {
                COOKIE_STATE_REJECT
            });
        }
        if template == PRIVACY_TEMPLATE_LOW {
            return Rule::All(COOKIE_STATE_ACCEPT);
        }
        if let Some(&state) = self.decisions.get(&site_key(host)) {
            return Rule::All(state);
        }
        if let Some(custom) = pref.and_then(|p| p.custom.as_ref()) {
            return Rule::Custom(custom);
        }
        let state = match template {
            PRIVACY_TEMPLATE_HIGH => COOKIE_STATE_REJECT,
            PRIVACY_TEMPLATE_MEDIUM_HIGH | PRIVACY_TEMPLATE_MEDIUM if third => COOKIE_STATE_REJECT,
            PRIVACY_TEMPLATE_MEDIUM_LOW if third => COOKIE_STATE_DOWNGRADE,
            // A first-party cookie without a compact policy remains local
            // to first-party reads. Third-party queries filter it out.
            _ => COOKIE_STATE_ACCEPT,
        };
        Rule::WithoutPolicy(state)
    }
}

unsafe fn set(zone: u32, kind: u32, template: u32, preference: LPCWSTR) -> Result<(), u32> {
    validate(zone, kind)?;
    let value = match template {
        PRIVACY_TEMPLATE_NO_COOKIES..=PRIVACY_TEMPLATE_LOW if preference.is_null() => Preference {
            template,
            text: template.to_string(),
            custom: None,
        },
        PRIVACY_TEMPLATE_CUSTOM => {
            let text = guest_text(preference.cast(), true)?;
            let custom = Some(Custom::parse(&text)?);
            Preference {
                template,
                text,
                custom,
            }
        }
        PRIVACY_TEMPLATE_ADVANCED => return Err(err::ERROR_NOT_SUPPORTED),
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    };
    // The guest URLMON manager is read-only. Store only the profile
    // preference; a live zone override takes precedence on subsequent reads.
    defer_lock(&PROFILE).preferences.insert((zone, kind), value);
    Ok(())
}

pub unsafe extern "win64" fn PrivacySetZonePreferenceW(
    zone: u32,
    kind: u32,
    template: u32,
    preference: LPCWSTR,
) -> u32 {
    let code = set(zone, kind, template, preference).err().unwrap_or(0);
    if code == err::ERROR_NOT_SUPPORTED {
        log::warn!("PrivacySetZonePreferenceW cannot apply template {template} with the requested behavior");
    }
    code
}

pub unsafe extern "win64" fn PrivacyGetZonePreferenceW(
    zone: u32,
    kind: u32,
    template: *mut u32,
    out: LPWSTR,
    length: *mut u32,
) -> u32 {
    if let Err(code) = validate(zone, kind) {
        return code;
    }
    if !out.is_null() && length.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    // Retail PrivacyGetZonePreferenceW (0x97080 -> 0xe130) checks whether
    // URLACTION_COOKIES_ENABLED is URLPOLICY_DISALLOW on the cached zone manager.
    let blocked_by_zone = zone_cache::is_zone_cookies_blocked(zone);
    let profile = defer_lock(&PROFILE);
    let preference = profile.preferences.get(&(zone, kind)).filter(|_| !blocked_by_zone);
    let current = if blocked_by_zone {
        PRIVACY_TEMPLATE_NO_COOKIES
    } else {
        preference.map_or_else(|| default_template(zone), |p| p.template)
    };
    if !template.is_null() {
        template.write_unaligned(current);
    }
    if length.is_null() {
        return 0;
    }
    let fallback = current.to_string();
    let text = preference.map_or(fallback.as_str(), |p| p.text.as_str());
    let count = text.encode_utf16().count() as u32;
    if out.is_null() || length.read_unaligned() <= count {
        length.write_unaligned(count + 1);
        return err::ERROR_MORE_DATA;
    }
    strings::write_wide_z(out, count as usize + 1, text);
    length.write_unaligned(count);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::ptr::null;

    #[test]
    fn p3p_policy_symbol_maps_all_w3c_compact_tokens_uniquely() {
        unsafe {
            crate::teb::set_last_error(413);
            let mut seen = HashSet::new();
            for &tok in BASIC {
                let raw = std::ffi::CString::new(tok).unwrap();
                let idx = find_p3p_policy_symbol(raw.as_ptr().cast());
                assert!(idx >= 0, "expected non-negative index for {tok}");
                assert!(seen.insert(idx), "duplicate index {idx} for {tok}");
                assert_eq!(find_p3p_policy_symbol(raw.as_ptr().cast()), idx);
                assert_eq!(token_bit(tok), Some(1u128 << (idx as u32)));
            }
            for &base in QUALIFIED {
                for suffix in ["", "a", "i", "o"] {
                    let tok = format!("{base}{suffix}");
                    let mut buf = [0x5au8; 8];
                    buf[1..1 + tok.len()].copy_from_slice(tok.as_bytes());
                    buf[1 + tok.len()] = 0;
                    let idx = find_p3p_policy_symbol(buf.as_ptr().add(1));
                    assert!(idx >= 0, "expected non-negative index for {tok}");
                    assert!(seen.insert(idx), "duplicate index {idx} for {tok}");
                    assert_eq!(token_bit(&tok), Some(1u128 << (idx as u32)));
                }
            }
            assert_eq!(seen.len(), BASIC.len() + QUALIFIED.len() * 4);
            assert_eq!(crate::teb::last_error(), 413);
        }
    }

    #[test]
    fn p3p_policy_symbol_rejects_null_invalid_and_case_mismatched_tokens() {
        unsafe {
            crate::teb::set_last_error(419);
            assert_eq!(find_p3p_policy_symbol(null()), -1);
            assert_eq!(find_p3p_policy_symbol(usize::MAX as LPCSTR), -1);
            for bad in [
                b"\0".as_slice(),
                b"noi\0",
                b"NOI \0",
                b" NOI\0",
                b"CURa\0",
                b"OURi\0",
                b"ADMx\0",
                b"ADMaX\0",
                b"XYZ\0",
                b"LONGTOKEN\0",
                &[0xff, 0xfe, 0x00],
            ] {
                assert_eq!(
                    find_p3p_policy_symbol(bad.as_ptr()),
                    -1,
                    "unexpected match for {bad:?}"
                );
            }
            assert_eq!(crate::teb::last_error(), 419);
        }
    }
}
