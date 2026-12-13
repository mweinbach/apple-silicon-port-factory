// Percent decoding and transform order adapted from Wine 12.0-rc2
// dlls/winhttp/url.c (Copyright 2008 Hans Leidekker for CodeWeavers).
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! URL parsing, cracking, and formatting (`WinHttpCrackUrl`, `WinHttpCreateUrl`,
//! `InternetCrackUrlW`, `InternetCrackUrlA`).

use super::state::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_WINHTTP_INVALID_URL,
    ERROR_WINHTTP_UNRECOGNIZED_SCHEME, ICU_DECODE, ICU_ESCAPE, INTERNET_DEFAULT_HTTPS_PORT,
    INTERNET_DEFAULT_HTTP_PORT, URL_COMPONENTSA, URL_COMPONENTSW, WINHTTP_SCHEME_HTTP,
    WINHTTP_SCHEME_HTTPS, WININET_SCHEME_HTTP, WININET_SCHEME_HTTPS,
};
use crate::strings;
use crate::types::*;

// winhttp.h. This is a WinHTTP-only flag, independent of ICU_DECODE.
const ICU_REJECT_USERPWD: u32 = 0x0000_4000;

pub(super) struct ParsedUrl {
    pub scheme_start: usize,
    pub scheme_end: usize,
    pub is_https: bool,
    pub user_start: usize,
    pub user_end: usize,
    pub pass_start: usize,
    pub pass_end: usize,
    pub host_start: usize,
    pub host_end: usize,
    pub port: u16,
    pub path_start: usize,
    pub path_end: usize,
    pub extra_start: usize,
    pub extra_end: usize,
}

pub(super) fn parse_url_parts(url: &str) -> Result<ParsedUrl, u32> {
    let Some(colon_pos) = url.find(':') else {
        return Err(ERROR_WINHTTP_UNRECOGNIZED_SCHEME);
    };
    let scheme = &url[..colon_pos];
    let is_https = if scheme.eq_ignore_ascii_case("http") {
        false
    } else if scheme.eq_ignore_ascii_case("https") {
        true
    } else {
        return Err(ERROR_WINHTTP_UNRECOGNIZED_SCHEME);
    };
    if !url[colon_pos..].starts_with("://") {
        return Err(ERROR_WINHTTP_INVALID_URL);
    }
    let scheme_sep = colon_pos;

    let after_scheme = scheme_sep + 3;
    let rest = &url[after_scheme..];

    // Authority ends at first '/', '?', or '#'
    let auth_rel_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let auth_start = after_scheme;
    let auth_end = after_scheme + auth_rel_end;
    let authority = &url[auth_start..auth_end];

    let (user_start, user_end, pass_start, pass_end, hostport_start) =
        if let Some(at_rel) = authority.rfind('@') {
            let userinfo = &authority[..at_rel];
            if let Some(colon_rel) = userinfo.find(':') {
                (
                    auth_start,
                    auth_start + colon_rel,
                    auth_start + colon_rel + 1,
                    auth_start + at_rel,
                    auth_start + at_rel + 1,
                )
            } else {
                (
                    auth_start,
                    auth_start + at_rel,
                    auth_start + at_rel,
                    auth_start + at_rel,
                    auth_start + at_rel + 1,
                )
            }
        } else {
            (auth_start, auth_start, auth_start, auth_start, auth_start)
        };

    let hostport = &url[hostport_start..auth_end];
    if hostport.is_empty() {
        return Err(ERROR_WINHTTP_INVALID_URL);
    }

    let (host_start, host_end, port) = if hostport.starts_with('[') {
        let Some(close_rel) = hostport.find(']') else {
            return Err(ERROR_WINHTTP_INVALID_URL);
        };
        let h_start = hostport_start;
        let h_end = hostport_start + close_rel + 1;
        let after_bracket = &hostport[close_rel + 1..];
        let port = if after_bracket.is_empty() {
            if is_https {
                INTERNET_DEFAULT_HTTPS_PORT
            } else {
                INTERNET_DEFAULT_HTTP_PORT
            }
        } else if let Some(port_str) = after_bracket.strip_prefix(':') {
            port_str
                .parse::<u16>()
                .map_err(|_| ERROR_WINHTTP_INVALID_URL)?
        } else {
            return Err(ERROR_WINHTTP_INVALID_URL);
        };
        (h_start, h_end, port)
    } else if let Some(colon_rel) = hostport.rfind(':') {
        let h_start = hostport_start;
        let h_end = hostport_start + colon_rel;
        if h_start == h_end {
            return Err(ERROR_WINHTTP_INVALID_URL);
        }
        let port_str = &hostport[colon_rel + 1..];
        let port = if port_str.is_empty() {
            if is_https {
                INTERNET_DEFAULT_HTTPS_PORT
            } else {
                INTERNET_DEFAULT_HTTP_PORT
            }
        } else {
            port_str
                .parse::<u16>()
                .map_err(|_| ERROR_WINHTTP_INVALID_URL)?
        };
        (h_start, h_end, port)
    } else {
        let port = if is_https {
            INTERNET_DEFAULT_HTTPS_PORT
        } else {
            INTERNET_DEFAULT_HTTP_PORT
        };
        (hostport_start, auth_end, port)
    };

    let path_and_extra = &url[auth_end..];
    let (path_start, path_end, extra_start, extra_end) =
        if let Some(q_rel) = path_and_extra.find(['?', '#']) {
            (auth_end, auth_end + q_rel, auth_end + q_rel, url.len())
        } else {
            (auth_end, url.len(), url.len(), url.len())
        };

    Ok(ParsedUrl {
        scheme_start: 0,
        scheme_end: scheme_sep,
        is_https,
        user_start,
        user_end,
        pass_start,
        pass_end,
        host_start,
        host_end,
        port,
        path_start,
        path_end,
        extra_start,
        extra_end,
    })
}

// Wine WinHttpCrackUrl (dlls/winhttp/url.c) looks for '?' only after
// finding a path slash. In that path '#' is ordinary data, including a
// decoded %23. Keep this projection out of transport and proxy parsing.
fn winhttp_components(url: &str, parsed: &mut ParsedUrl) {
    let tail = &url[parsed.path_start..];
    if tail.starts_with('/') {
        let end = tail
            .find('?')
            .map_or(url.len(), |offset| parsed.path_start + offset);
        parsed.path_end = end;
        parsed.extra_start = end;
    } else if parsed.host_end == parsed.path_start && !tail.contains('/') {
        // Without a slash, WinHTTP includes a trailing query in the host
        // and returns two empty slices at the end of the URL.
        parsed.host_end = url.len();
        parsed.path_start = url.len();
        parsed.path_end = url.len();
        parsed.extra_start = url.len();
    }
}

fn percent_decode_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

// WinHttpCrackUrl's ICU_DECODE widens each escaped octet to one WCHAR.
// In particular %C3%A9 is two characters, not a UTF-8 sequence. Literal
// non-ASCII characters remain intact. Transform before finding delimiters.
fn decode_http_url(input: &str) -> String {
    let mut rest = input;
    let mut result = String::with_capacity(input.len());
    while let Some(start) = rest.find('%') {
        result.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        if let Some([first, second]) = rest.as_bytes().get(..2) {
            if let (Some(a), Some(b)) = (hex_val(*first), hex_val(*second)) {
                result.push(char::from((a << 4) | b));
                rest = &rest[2..];
                continue;
            }
        }
        result.push('%');
    }
    result.push_str(rest);
    result
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_escape_url(s: &str) -> String {
    percent_escape_bytes(s.as_bytes())
}

pub(in crate::misc) fn percent_escape_bytes(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input {
        if b <= 0x20
            || b >= 0x7F
            || matches!(
                b,
                b'<' | b'>'
                    | b'"'
                    | b'#'
                    | b'%'
                    | b'{'
                    | b'}'
                    | b'|'
                    | b'\\'
                    | b'^'
                    | b'`'
                    | b'['
                    | b']'
                    | b'~'
            )
        {
            out.push('%');
            let hi = b >> 4;
            let lo = b & 0x0F;
            out.push(char::from(if hi < 10 { b'0' + hi } else { b'A' + hi - 10 }));
            out.push(char::from(if lo < 10 { b'0' + lo } else { b'A' + lo - 10 }));
        } else {
            out.push(b as char);
        }
    }
    out
}

fn validate_crack_components_w(comp: &URL_COMPONENTSW, flags: u32) -> bool {
    let fields: [(*mut u16, u32); 6] = [
        (comp.lpsz_scheme, comp.dw_scheme_length),
        (comp.lpsz_host_name, comp.dw_host_name_length),
        (comp.lpsz_user_name, comp.dw_user_name_length),
        (comp.lpsz_password, comp.dw_password_length),
        (comp.lpsz_url_path, comp.dw_url_path_length),
        (comp.lpsz_extra_info, comp.dw_extra_info_length),
    ];
    let transforms = (flags & (ICU_DECODE | ICU_ESCAPE)) != 0;
    for &(ptr, len) in &fields {
        if !ptr.is_null() && len == 0 {
            return false;
        }
        if transforms && ptr.is_null() && len != 0 {
            return false;
        }
    }
    true
}

fn validate_crack_components_a(comp: &URL_COMPONENTSA, flags: u32) -> bool {
    let fields: [(*mut u8, u32); 6] = [
        (comp.lpsz_scheme, comp.dw_scheme_length),
        (comp.lpsz_host_name, comp.dw_host_name_length),
        (comp.lpsz_user_name, comp.dw_user_name_length),
        (comp.lpsz_password, comp.dw_password_length),
        (comp.lpsz_url_path, comp.dw_url_path_length),
        (comp.lpsz_extra_info, comp.dw_extra_info_length),
    ];
    let transforms = (flags & (ICU_DECODE | ICU_ESCAPE)) != 0;
    for &(ptr, len) in &fields {
        if !ptr.is_null() && len == 0 {
            return false;
        }
        if transforms && ptr.is_null() && len != 0 {
            return false;
        }
    }
    true
}

unsafe fn fill_url_component_w(
    url_ptr: LPCWSTR,
    url_str: &str,
    byte_start: usize,
    byte_end: usize,
    decode: bool,
    escape: bool,
    empty_in_place_ptr: bool,
    out_ptr: &mut LPWSTR,
    out_len: &mut u32,
) -> Result<(), u32> {
    if out_ptr.is_null() && *out_len == 0 {
        return Ok(());
    }
    let slice = &url_str[byte_start..byte_end];
    if out_ptr.is_null() {
        // In-place pointer mode into caller's UTF-16 URL buffer.
        let utf16_off = url_str[..byte_start].encode_utf16().count();
        let utf16_len = slice.encode_utf16().count();
        *out_ptr = if utf16_len == 0 && !empty_in_place_ptr {
            std::ptr::null_mut()
        } else {
            url_ptr.add(utf16_off) as LPWSTR
        };
        *out_len = utf16_len as u32;
        return Ok(());
    }
    let mut val = if decode {
        String::from_utf8_lossy(&percent_decode_bytes(slice.as_bytes())).into_owned()
    } else {
        slice.to_string()
    };
    if escape {
        val = percent_escape_url(&val);
    }
    let needed_units = val.encode_utf16().count();
    let cap = *out_len as usize;
    if cap <= needed_units {
        *out_len = (needed_units + 1) as u32;
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let written = strings::write_wide_z(*out_ptr, cap, &val);
    *out_len = written as u32;
    Ok(())
}

unsafe fn fill_url_component_a(
    url_ptr: LPCSTR,
    url_str: &[u8],
    byte_start: usize,
    byte_end: usize,
    decode: bool,
    escape: bool,
    empty_in_place_ptr: bool,
    out_ptr: &mut LPSTR,
    out_len: &mut u32,
) -> Result<(), u32> {
    if out_ptr.is_null() && *out_len == 0 {
        return Ok(());
    }
    let slice = &url_str[byte_start..byte_end];
    if out_ptr.is_null() {
        let len = byte_end - byte_start;
        *out_ptr = if len == 0 && !empty_in_place_ptr {
            std::ptr::null_mut()
        } else {
            url_ptr.add(byte_start) as LPSTR
        };
        *out_len = len as u32;
        return Ok(());
    }
    let decoded;
    let escaped;
    let mut value = slice;
    if decode {
        decoded = percent_decode_bytes(slice);
        value = &decoded;
    }
    if escape {
        escaped = percent_escape_bytes(value);
        value = escaped.as_bytes();
    }
    if *out_len as usize <= value.len() {
        *out_len = (value.len() + 1) as u32;
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    // The source is an owned snapshot, including when the caller reuses
    // the original URL storage as its destination.
    std::ptr::copy_nonoverlapping(value.as_ptr(), *out_ptr, value.len());
    (*out_ptr).add(value.len()).write(0);
    *out_len = value.len() as u32;
    Ok(())
}

// The same ceiling applies to explicit lengths and NUL-terminated input.
// A caller can supply a large upper bound with an earlier terminator, but
// never treat a truncated prefix as a complete URL.
fn url_limit(length: u32) -> usize {
    match length {
        0 => strings::DEFAULT_MAX_STR_LEN,
        n => (n as usize).min(strings::DEFAULT_MAX_STR_LEN),
    }
}

fn truncated(length: u32, actual: usize) -> bool {
    actual == strings::DEFAULT_MAX_STR_LEN && actual != length as usize
}

pub(super) unsafe fn crack_url_w_impl(
    url: LPCWSTR,
    url_len: u32,
    flags: u32,
    components: *mut URL_COMPONENTSW,
    wininet_schemes: bool,
) -> BOOL {
    if url.is_null() || components.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut comp = strings::rd(components);
    if (comp.dw_struct_size as usize) != std::mem::size_of::<URL_COMPONENTSW>() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !validate_crack_components_w(&comp, flags) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let units = strings::read_wide_units_z(url, url_limit(url_len));
    if truncated(url_len, units.len()) || (wininet_schemes && units.is_empty()) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let url_str = String::from_utf16_lossy(&units);
    let decode_http = !wininet_schemes && flags & (ICU_ESCAPE | ICU_DECODE) == ICU_DECODE;
    let url_str = if decode_http {
        decode_http_url(&url_str)
    } else {
        url_str
    };
    let mut parsed = match parse_url_parts(&url_str) {
        Ok(p) => p,
        Err(e) => {
            crate::teb::set_last_error(e);
            return FALSE;
        }
    };

    if !wininet_schemes {
        winhttp_components(&url_str, &mut parsed);
    }
    if !wininet_schemes
        && flags & ICU_REJECT_USERPWD != 0
        && parsed.host_start != parsed.scheme_end + 3
    {
        crate::teb::set_last_error(ERROR_WINHTTP_INVALID_URL);
        return FALSE;
    }
    // WinHTTP gives escaping precedence when both flags are present.
    // Decoding has already happened before parsing on that path.
    let decode = wininet_schemes && flags & ICU_DECODE != 0;
    let escape = flags & ICU_ESCAPE != 0;
    let extra_requested = !comp.lpsz_extra_info.is_null() || comp.dw_extra_info_length != 0;
    let path_end = if extra_requested {
        parsed.path_end
    } else {
        parsed.extra_end
    };

    comp.n_scheme = match (parsed.is_https, wininet_schemes) {
        (false, false) => WINHTTP_SCHEME_HTTP,
        (true, false) => WINHTTP_SCHEME_HTTPS,
        (false, true) => WININET_SCHEME_HTTP,
        (true, true) => WININET_SCHEME_HTTPS,
    };
    comp.n_port = parsed.port;

    let mut first_err: Option<u32> = None;
    let mut record = |res: Result<(), u32>| {
        if let Err(e) = res {
            if first_err.is_none() {
                first_err = Some(e);
            }
        }
    };

    record(fill_url_component_w(
        url,
        &url_str,
        parsed.scheme_start,
        parsed.scheme_end,
        false,
        false,
        false,
        &mut comp.lpsz_scheme,
        &mut comp.dw_scheme_length,
    ));
    record(fill_url_component_w(
        url,
        &url_str,
        parsed.host_start,
        parsed.host_end,
        false,
        false,
        false,
        &mut comp.lpsz_host_name,
        &mut comp.dw_host_name_length,
    ));
    record(fill_url_component_w(
        url,
        &url_str,
        parsed.user_start,
        parsed.user_end,
        decode,
        false,
        false,
        &mut comp.lpsz_user_name,
        &mut comp.dw_user_name_length,
    ));
    record(fill_url_component_w(
        url,
        &url_str,
        parsed.pass_start,
        parsed.pass_end,
        decode,
        false,
        false,
        &mut comp.lpsz_password,
        &mut comp.dw_password_length,
    ));
    record(fill_url_component_w(
        url,
        &url_str,
        parsed.path_start,
        path_end,
        decode,
        escape,
        true,
        &mut comp.lpsz_url_path,
        &mut comp.dw_url_path_length,
    ));
    record(fill_url_component_w(
        url,
        &url_str,
        parsed.extra_start,
        parsed.extra_end,
        decode,
        escape,
        // WinHTTP borrows the terminating NUL for absent extra info.
        // WinINet leaves that field NULL even when it borrows an empty path.
        !wininet_schemes,
        &mut comp.lpsz_extra_info,
        &mut comp.dw_extra_info_length,
    ));

    strings::wr(components, comp);
    if let Some(e) = first_err {
        crate::teb::set_last_error(e);
        return FALSE;
    }
    crate::teb::set_last_error(0);
    TRUE
}

pub(super) unsafe fn crack_url_a_impl(
    url: LPCSTR,
    url_len: u32,
    flags: u32,
    components: *mut URL_COMPONENTSA,
) -> BOOL {
    if url.is_null() || components.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut comp = strings::rd(components);
    if (comp.dw_struct_size as usize) != std::mem::size_of::<URL_COMPONENTSA>() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !validate_crack_components_a(&comp, flags) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let input = strings::read_ansi_bytes_z(url, url_limit(url_len));
    if truncated(url_len, input.len()) || input.is_empty() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // All separators are ASCII. Replacing a malformed UTF-8 byte with
    // U+FFFD before indexing would shift subsequent in-place pointers
    // beyond the caller's byte buffer. Locate components at byte offsets
    // and copy the original octets whether or not they form valid UTF-8.
    let ascii;
    let locator = match std::str::from_utf8(&input) {
        Ok(s) => s,
        Err(_) => {
            ascii = input
                .iter()
                .map(|&b| if b.is_ascii() { b as char } else { '~' })
                .collect::<String>();
            &ascii
        }
    };
    let parsed = match parse_url_parts(locator) {
        Ok(p) => p,
        Err(e) => {
            crate::teb::set_last_error(e);
            return FALSE;
        }
    };

    let decode = (flags & ICU_DECODE) != 0;
    let escape = (flags & ICU_ESCAPE) != 0;
    let extra_requested = !comp.lpsz_extra_info.is_null() || comp.dw_extra_info_length != 0;
    let path_end = if extra_requested {
        parsed.path_end
    } else {
        parsed.extra_end
    };

    comp.n_scheme = if parsed.is_https {
        WININET_SCHEME_HTTPS
    } else {
        WININET_SCHEME_HTTP
    };
    comp.n_port = parsed.port;

    let mut first_err: Option<u32> = None;
    let mut record = |res: Result<(), u32>| {
        if let Err(e) = res {
            if first_err.is_none() {
                first_err = Some(e);
            }
        }
    };

    record(fill_url_component_a(
        url,
        &input,
        parsed.scheme_start,
        parsed.scheme_end,
        false,
        false,
        false,
        &mut comp.lpsz_scheme,
        &mut comp.dw_scheme_length,
    ));
    record(fill_url_component_a(
        url,
        &input,
        parsed.host_start,
        parsed.host_end,
        false,
        false,
        false,
        &mut comp.lpsz_host_name,
        &mut comp.dw_host_name_length,
    ));
    record(fill_url_component_a(
        url,
        &input,
        parsed.user_start,
        parsed.user_end,
        decode,
        false,
        false,
        &mut comp.lpsz_user_name,
        &mut comp.dw_user_name_length,
    ));
    record(fill_url_component_a(
        url,
        &input,
        parsed.pass_start,
        parsed.pass_end,
        decode,
        false,
        false,
        &mut comp.lpsz_password,
        &mut comp.dw_password_length,
    ));
    record(fill_url_component_a(
        url,
        &input,
        parsed.path_start,
        path_end,
        decode,
        escape,
        true,
        &mut comp.lpsz_url_path,
        &mut comp.dw_url_path_length,
    ));
    record(fill_url_component_a(
        url,
        &input,
        parsed.extra_start,
        parsed.extra_end,
        decode,
        escape,
        false,
        &mut comp.lpsz_extra_info,
        &mut comp.dw_extra_info_length,
    ));

    strings::wr(components, comp);
    if let Some(e) = first_err {
        crate::teb::set_last_error(e);
        return FALSE;
    }
    crate::teb::set_last_error(0);
    TRUE
}

pub(super) unsafe fn create_url_w_impl(
    components: *const URL_COMPONENTSW,
    flags: u32,
    url: LPWSTR,
    url_len: *mut u32,
) -> BOOL {
    if components.is_null() || url_len.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let comp = strings::rd(components);
    if (comp.dw_struct_size as usize) != std::mem::size_of::<URL_COMPONENTSW>() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if flags & ICU_REJECT_USERPWD != 0
        && (!comp.lpsz_user_name.is_null() || !comp.lpsz_password.is_null())
    {
        crate::teb::set_last_error(ERROR_WINHTTP_INVALID_URL);
        return FALSE;
    }
    // Windows rejects a password without a username pointer.
    if !comp.lpsz_password.is_null() && comp.lpsz_user_name.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let scheme_from_str = !comp.lpsz_scheme.is_null();
    let scheme =
        match strings::read_wide_zero_term(comp.lpsz_scheme, comp.dw_scheme_length as usize)
            .filter(|s| !s.is_empty())
        {
            Some(s) => s,
            None => match comp.n_scheme {
                0 | WINHTTP_SCHEME_HTTP => "http".to_string(),
                WINHTTP_SCHEME_HTTPS => "https".to_string(),
                _ => {
                    crate::teb::set_last_error(ERROR_WINHTTP_UNRECOGNIZED_SCHEME);
                    return FALSE;
                }
            },
        };
    let user = strings::read_wide_zero_term(comp.lpsz_user_name, comp.dw_user_name_length as usize)
        .unwrap_or_default();
    let pass = strings::read_wide_zero_term(comp.lpsz_password, comp.dw_password_length as usize)
        .unwrap_or_default();
    let host = strings::read_wide_zero_term(comp.lpsz_host_name, comp.dw_host_name_length as usize)
        .unwrap_or_default();
    let mut path =
        strings::read_wide_zero_term(comp.lpsz_url_path, comp.dw_url_path_length as usize)
            .unwrap_or_default();
    let mut extra =
        strings::read_wide_zero_term(comp.lpsz_extra_info, comp.dw_extra_info_length as usize)
            .unwrap_or_default();
    if (flags & ICU_ESCAPE) != 0 {
        path = percent_escape_url(&path);
        extra = percent_escape_url(&extra);
    }

    let mut built = String::new();
    built.push_str(&scheme);
    built.push_str("://");
    if !comp.lpsz_user_name.is_null() {
        built.push_str(&user);
        if !comp.lpsz_password.is_null() {
            built.push(':');
            built.push_str(&pass);
        }
        built.push('@');
    }
    if host.contains(':') && !host.starts_with('[') {
        built.push('[');
        built.push_str(&host);
        built.push(']');
    } else {
        built.push_str(&host);
    }
    let default_port = if scheme.eq_ignore_ascii_case("http") {
        INTERNET_DEFAULT_HTTP_PORT
    } else if scheme.eq_ignore_ascii_case("https") {
        INTERNET_DEFAULT_HTTPS_PORT
    } else {
        0
    };
    let emit_zero_port =
        !scheme_from_str && comp.n_scheme == 0 && comp.n_port == 0 && !host.is_empty();
    if emit_zero_port || (comp.n_port != 0 && comp.n_port != default_port) {
        built.push(':');
        built.push_str(&comp.n_port.to_string());
    }
    if !path.is_empty() {
        if !host.is_empty() && !path.starts_with('/') {
            built.push('/');
        }
        built.push_str(&path);
    }
    if !extra.is_empty() {
        built.push_str(&extra);
    }

    let needed_units = built.encode_utf16().count();
    let needed = needed_units + 1;
    let cap = strings::rd(url_len) as usize;
    if url.is_null() {
        if cap < needed {
            strings::wr(url_len, needed as u32);
            crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        } else {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        }
        return FALSE;
    }
    if cap < needed {
        strings::wr(url_len, needed as u32);
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    let written = strings::write_wide_z(url, cap, &built);
    strings::wr(url_len, written as u32);
    crate::teb::set_last_error(0);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::super::{InternetCrackUrlA, InternetCrackUrlW, WinHttpCrackUrl, WinHttpCreateUrl};
    use super::*;
    use std::mem::size_of;

    unsafe fn empty_w() -> URL_COMPONENTSW {
        let mut parts: URL_COMPONENTSW = std::mem::zeroed();
        parts.dw_struct_size = size_of::<URL_COMPONENTSW>() as u32;
        parts
    }

    #[test]
    fn http_crack_honors_counted_and_terminated_bounds_without_silent_truncation() {
        unsafe {
            let limit = strings::DEFAULT_MAX_STR_LEN;
            let prefix = b"http://host.invalid/";
            let mut bytes = vec![b'a'; limit + 1];
            bytes[..prefix.len()].copy_from_slice(prefix);
            bytes[limit] = 0;
            let mut wide: Vec<u16> = bytes.iter().copied().map(u16::from).collect();
            let mut a: URL_COMPONENTSA = std::mem::zeroed();
            a.dw_struct_size = size_of::<URL_COMPONENTSA>() as u32;
            let mut w = empty_w();
            for len in [0, u32::MAX] {
                assert_eq!(InternetCrackUrlA(bytes.as_ptr(), len, 0, &mut a), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
                assert_eq!(InternetCrackUrlW(wide.as_ptr(), len, 0, &mut w), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
                assert_eq!(WinHttpCrackUrl(wide.as_ptr(), len, 0, &mut w), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            }
            assert_eq!((a.n_scheme, w.n_scheme), (0, 0));
            assert_eq!(
                InternetCrackUrlA(bytes.as_ptr(), limit as u32, 0, &mut a),
                TRUE
            );
            assert_eq!(
                WinHttpCrackUrl(wide.as_ptr(), limit as u32, 0, &mut w),
                TRUE
            );
            bytes[prefix.len()] = 0;
            wide[prefix.len()] = 0;
            assert_eq!(InternetCrackUrlA(bytes.as_ptr(), u32::MAX, 0, &mut a), TRUE);
            assert_eq!(InternetCrackUrlW(wide.as_ptr(), u32::MAX, 0, &mut w), TRUE);
            assert_eq!(WinHttpCrackUrl(wide.as_ptr(), u32::MAX, 0, &mut w), TRUE);
        }
    }

    #[test]
    fn winhttp_crack_rejects_embedded_userinfo_before_writing_components() {
        unsafe {
            let mut marker = [0xa5u8; 65];
            let mut parts = empty_w();
            parts.lpsz_host_name = marker.as_mut_ptr().add(1).cast();
            parts.dw_host_name_length = 32;
            let mut packed = [0xa5u8; size_of::<URL_COMPONENTSW>() + 2];
            let raw = packed.as_mut_ptr().add(1).cast::<URL_COMPONENTSW>();
            raw.write_unaligned(parts);
            for (url, flags) in [
                ("HTTP://name@host.invalid/path", 0),
                ("https://name:p@host.invalid/path", 0),
                ("https://:p@host.invalid/path", 0),
                ("https://name%40host.invalid/path", ICU_DECODE),
            ] {
                assert_eq!(
                    WinHttpCrackUrl(
                        strings::to_wide_z(url).as_ptr(),
                        0,
                        flags | ICU_REJECT_USERPWD,
                        raw
                    ),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_INVALID_URL);
                assert_eq!(marker, [0xa5; 65]);
                let current = raw.read_unaligned();
                assert_eq!(current.n_scheme, 0);
                assert_eq!(current.dw_host_name_length, 32);
            }

            let clean = strings::to_wide_z("hTTps://host.invalid/p?q=me@host.invalid");
            assert_eq!(
                WinHttpCrackUrl(clean.as_ptr(), 0, ICU_REJECT_USERPWD, raw),
                TRUE
            );
            assert_eq!(raw.read_unaligned().n_scheme, WINHTTP_SCHEME_HTTPS);
            assert_eq!(strings::from_wide(parts.lpsz_host_name), "host.invalid");
            assert_eq!(
                [marker[0], marker[64], packed[0], packed[packed.len() - 1]],
                [0xa5; 4]
            );

            let mut name = strings::to_wide_z("user");
            parts.lpsz_user_name = name.as_mut_ptr();
            parts.dw_user_name_length = 4;
            raw.write_unaligned(parts);
            let mut len = 32;
            let mut out = [0xa5a5u16; 32];
            assert_eq!(
                WinHttpCreateUrl(raw, ICU_REJECT_USERPWD, out.as_mut_ptr(), &mut len),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_INVALID_URL);
            assert_eq!(len, 32);
            assert_eq!(out, [0xa5a5; 32]);
        }
    }

    #[test]
    fn decode_octets_before_splitting_and_give_escape_precedence() {
        unsafe {
            let input = strings::to_wide_z("http://%68ost.invalid/é/%C3%A9%3Fq=1%2");
            let mut parts = empty_w();
            let mut host = [0u16; 32];
            let mut path = [0u16; 64];
            let mut extra = [0u16; 16];
            parts.lpsz_host_name = host.as_mut_ptr();
            parts.dw_host_name_length = 32;
            parts.lpsz_url_path = path.as_mut_ptr();
            parts.dw_url_path_length = 64;
            parts.lpsz_extra_info = extra.as_mut_ptr();
            parts.dw_extra_info_length = 16;
            assert_eq!(
                WinHttpCrackUrl(input.as_ptr(), 0, ICU_DECODE, &mut parts),
                TRUE
            );
            assert_eq!(strings::from_wide(host.as_ptr()), "host.invalid");
            assert_eq!(strings::from_wide(path.as_ptr()), "/é/\u{c3}\u{a9}");
            assert_eq!(parts.dw_url_path_length, 5);
            assert_eq!(strings::from_wide(extra.as_ptr()), "?q=1%2");
            let mut both = empty_w();
            both.lpsz_url_path = path.as_mut_ptr();
            both.dw_url_path_length = 64;
            let escaped = strings::to_wide_z("https://host.invalid/a%20b c");
            assert_eq!(
                WinHttpCrackUrl(escaped.as_ptr(), 0, ICU_DECODE | ICU_ESCAPE, &mut both),
                TRUE
            );
            assert_eq!(strings::from_wide(path.as_ptr()), "/a%2520b%20c");
        }
    }

    #[test]
    fn bounded_url_offsets_match_original_ansi_and_utf16_buffers() {
        unsafe {
            let input = b"http://host.invalid/\xe9\xff?q=skip";
            let mut parts: URL_COMPONENTSA = std::mem::zeroed();
            parts.dw_struct_size = size_of::<URL_COMPONENTSA>() as u32;
            parts.dw_url_path_length = 1;
            parts.dw_extra_info_length = 1;
            let bytes = (input.len() - 4) as u32;
            assert_eq!(
                InternetCrackUrlA(input.as_ptr(), bytes, 0, &mut parts),
                TRUE
            );
            assert_eq!(parts.lpsz_url_path, input.as_ptr().add(19).cast_mut());
            assert_eq!(parts.dw_url_path_length, 3);
            assert_eq!(parts.lpsz_extra_info, input.as_ptr().add(22).cast_mut());
            assert_eq!(parts.dw_extra_info_length, 3);
            let mut path = [0xa5u8; 5];
            let mut extra = [0xa5u8; 5];
            parts.lpsz_url_path = path.as_mut_ptr();
            parts.lpsz_extra_info = extra.as_mut_ptr();
            parts.dw_url_path_length = 4;
            parts.dw_extra_info_length = 4;
            assert_eq!(
                InternetCrackUrlA(input.as_ptr(), bytes, 0, &mut parts),
                TRUE
            );
            assert_eq!(&path, b"/\xe9\xff\0\xa5");
            assert_eq!(&extra, b"?q=\0\xa5");

            let mut text = vec![0xa5u8];
            text.extend(
                "https://host.invalid/🌐?y"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            );
            let input = text.as_ptr().add(1).cast::<u16>();
            let mut wide = empty_w();
            wide.dw_url_path_length = 1;
            wide.dw_extra_info_length = 1;
            assert_eq!(
                WinHttpCrackUrl(input, (text.len() / 2) as u32, 0, &mut wide),
                TRUE
            );
            assert_eq!(wide.lpsz_url_path, input.add(20).cast_mut());
            assert_eq!(wide.dw_url_path_length, 3);
            assert_eq!(wide.lpsz_extra_info, input.add(23).cast_mut());
            assert_eq!(wide.dw_extra_info_length, 2);
        }
    }

    #[test]
    fn absent_extra_info_differs_from_an_empty_borrowed_path() {
        unsafe {
            let text = b"https://example.invalid\0";
            let wide = strings::to_wide_z("https://example.invalid");
            let mut a: URL_COMPONENTSA = std::mem::zeroed();
            a.dw_struct_size = size_of::<URL_COMPONENTSA>() as u32;
            a.dw_url_path_length = 1;
            a.dw_extra_info_length = 1;
            assert_eq!(InternetCrackUrlA(text.as_ptr(), 0, 0, &mut a), TRUE);
            assert_eq!(
                a.lpsz_url_path,
                text.as_ptr().add(text.len() - 1).cast_mut()
            );
            assert_eq!(a.dw_url_path_length, 0);
            assert!(a.lpsz_extra_info.is_null());
            assert_eq!(a.dw_extra_info_length, 0);
            for wininet in [false, true] {
                let mut w = empty_w();
                w.dw_url_path_length = 1;
                w.dw_extra_info_length = 1;
                let crack = if wininet {
                    InternetCrackUrlW
                } else {
                    WinHttpCrackUrl
                };
                assert_eq!(crack(wide.as_ptr(), 0, 0, &mut w), TRUE);
                let end = wide.as_ptr().add(wide.len() - 1).cast_mut();
                assert_eq!(w.lpsz_url_path, end);
                assert_eq!(w.dw_url_path_length, 0);
                assert_eq!(
                    w.lpsz_extra_info,
                    if wininet { std::ptr::null_mut() } else { end }
                );
                assert_eq!(w.dw_extra_info_length, 0);
            }
        }
    }

    #[test]
    fn winhttp_uses_question_mark_only_after_a_path_slash() {
        unsafe {
            let text = "https://site.invalid?";
            let input = strings::to_wide_z(text);
            let end = input.as_ptr().add(input.len() - 1).cast_mut();
            let mut got = empty_w();
            got.dw_host_name_length = 1;
            got.dw_url_path_length = 1;
            got.dw_extra_info_length = 1;
            assert_eq!(WinHttpCrackUrl(input.as_ptr(), 0, 0, &mut got), TRUE);
            assert_eq!(got.dw_host_name_length, "site.invalid?".len() as u32);
            assert_eq!((got.lpsz_url_path, got.dw_url_path_length), (end, 0));
            assert_eq!((got.lpsz_extra_info, got.dw_extra_info_length), (end, 0));
            let normal = parse_url_parts(text).unwrap();
            assert_eq!(&text[normal.host_start..normal.host_end], "site.invalid");
            let mut path = [0xaaaau16; 24];
            let mut extra = [0xbbbbu16; 24];
            for source in [
                "http://site.invalid/a%23b?x=1",
                "http://site.invalid/a#b?x=1",
            ] {
                let url = strings::to_wide_z(source);
                let mut components = empty_w();
                components.lpsz_url_path = path.as_mut_ptr();
                components.dw_url_path_length = path.len() as u32;
                components.lpsz_extra_info = extra.as_mut_ptr();
                components.dw_extra_info_length = extra.len() as u32;
                assert_eq!(
                    WinHttpCrackUrl(url.as_ptr(), 0, ICU_DECODE, &mut components),
                    TRUE
                );
                assert_eq!(strings::from_wide(path.as_ptr()), "/a#b");
                assert_eq!(strings::from_wide(extra.as_ptr()), "?x=1");
            }
        }
    }
}
