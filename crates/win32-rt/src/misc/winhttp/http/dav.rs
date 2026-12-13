//! Private WinINet #104 and #105. WinSDK Winineti.h gives the wide
//! and narrow prototypes. WebDAV discovery uses the DAV response header
//! of OPTIONS for the resource, per https://www.rfc-editor.org/rfc/rfc4918#section-10.1.
//! Never follow Location or reuse a cached GET as an OPTIONS result.

use super::{
    is_offline_mode, map_io_error, open_http_stream, parse_response_headers, parse_url_parts,
    read_response_header_block, BufReader, Timeouts, Write, ERROR_WINHTTP_CANNOT_CONNECT,
    ERROR_WINHTTP_INVALID_SERVER_RESPONSE, ERROR_WINHTTP_INVALID_URL,
};
use crate::misc::winhttp::proxy;
use crate::misc::wininet::{guest_text, loopback_address};
use crate::types::{err, BOOL, FALSE, HWND, LPCSTR, LPCWSTR, TRUE};
use std::ffi::c_void;

fn class_token(value: &str) -> bool {
    if let Some(uri) = value.strip_prefix('<').and_then(|v| v.strip_suffix('>')) {
        let Some((scheme, rest)) = uri.split_once(':') else {
            return false;
        };
        return scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
            && !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b"<>\"#\\^\x60{|}".contains(&b));
    }
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_\x60|~".contains(&b))
}

// A comma inside a Coded-URL is part of its absolute URI. Validate the
// entire field before accepting a match, including later classes.
fn contains_class(mut values: &str, token: &str) -> Result<bool, u32> {
    let mut found = false;
    while !values.is_empty() {
        values = values.trim_start_matches([' ', '\t']);
        let end = if values.starts_with('<') {
            values
                .find('>')
                .ok_or(ERROR_WINHTTP_INVALID_SERVER_RESPONSE)?
                + 1
        } else {
            values.find(',').unwrap_or(values.len())
        };
        let class = values[..end].trim_end_matches([' ', '\t']);
        if !class.is_empty() {
            if !class_token(class) {
                return Err(ERROR_WINHTTP_INVALID_SERVER_RESPONSE);
            }
            found |= class == token;
        }
        values = values[end..].trim_start_matches([' ', '\t']);
        if !values.is_empty() {
            values = values
                .strip_prefix(',')
                .ok_or(ERROR_WINHTTP_INVALID_SERVER_RESPONSE)?;
        }
    }
    Ok(found)
}

fn query(url: &str, token: &str) -> Result<bool, u32> {
    if !class_token(token) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\') {
        return Err(ERROR_WINHTTP_INVALID_URL);
    }
    let parts = parse_url_parts(url)?;
    if parts.host_start != parts.scheme_end + 3 || parts.port == 0 {
        return Err(ERROR_WINHTTP_INVALID_URL);
    }
    let host = &url[parts.host_start..parts.host_end];
    let address = loopback_address(host).ok_or(err::ERROR_NOT_SUPPORTED)?;
    if parts.is_https && host.eq_ignore_ascii_case("localhost") {
        // open_http_stream uses one host for both the connection and TLS
        // identity. Never substitute an IP for a TLS hostname.
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if is_offline_mode() {
        return Err(ERROR_WINHTTP_CANNOT_CONNECT);
    }
    proxy::require_direct_wininet()?;
    let tail = url[parts.path_start..]
        .split('#')
        .next()
        .unwrap_or_default();
    let slash = if tail.starts_with('/') { "" } else { "/" };
    let authority = &url[parts.host_start..parts.path_start];
    let timeouts = Timeouts {
        connect_ms: 5000,
        send_ms: 5000,
        receive_ms: 5000,
        ..Timeouts::default()
    };
    let mut stream = open_http_stream(
        &address.to_string(),
        parts.port,
        parts.is_https,
        timeouts,
        0,
    )?;
    write!(
        stream,
        "OPTIONS {slash}{tail} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
    )
    .and_then(|()| stream.flush())
    .map_err(|e| map_io_error(&e))?;
    let mut reader = BufReader::new(stream);
    // Ignore interim informational replies. OPTIONS response payloads
    // have no bearing on the DAV header and the connection will close.
    for _ in 0..16 {
        let block = read_response_header_block(&mut reader)?;
        let (_, status, _, headers) = parse_response_headers(&block)?;
        if (100..200).contains(&status) && status != 101 {
            continue;
        }
        match status {
            200..=299 => {}
            401 | 403 | 407 => return Err(err::ERROR_ACCESS_DENIED),
            404 | 410 => return Err(12028), // ERROR_INTERNET_ITEM_NOT_FOUND
            405 | 501 => return Err(err::ERROR_NOT_SUPPORTED),
            _ => return Err(ERROR_WINHTTP_INVALID_SERVER_RESPONSE),
        }
        let mut found = false;
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("DAV") {
                found |= contains_class(&value, token)?;
            }
        }
        return Ok(found);
    }
    Err(ERROR_WINHTTP_INVALID_SERVER_RESPONSE)
}

unsafe fn check(
    url: LPCSTR,
    token: LPCSTR,
    found: *mut BOOL,
    reserved: *mut c_void,
    wide: bool,
) -> BOOL {
    let result = (|| {
        if found.is_null() || !reserved.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        query(&guest_text(url, wide)?, &guest_text(token, wide)?)
    })();
    match result {
        Ok(value) => {
            found.write_unaligned(BOOL::from(value));
            TRUE
        }
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

#[inline(never)]
pub(in crate::misc) unsafe extern "win64" fn check_dav_a(
    url: LPCSTR,
    token: LPCSTR,
    found: *mut BOOL,
    _owner: HWND,
    reserved: *mut c_void,
) -> BOOL {
    check(url, token, found, reserved, false)
}

#[inline(never)]
pub(in crate::misc) unsafe extern "win64" fn check_dav_w(
    url: LPCWSTR,
    token: LPCWSTR,
    found: *mut BOOL,
    _owner: HWND,
    reserved: *mut c_void,
) -> BOOL {
    check(url.cast(), token.cast(), found, reserved, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compliance_matches_whole_tokens_and_coded_urls_only() {
        let value = " 1, 2, <https://dav.invalid/a,b>, calendars";
        assert_eq!(contains_class(value, "1"), Ok(true));
        assert_eq!(contains_class(value, "<https://dav.invalid/a,b>"), Ok(true));
        assert_eq!(contains_class(value, "calendar"), Ok(false));
        assert_eq!(contains_class("12, 3", "2"), Ok(false));
        assert_eq!(
            contains_class("1, <broken", "1"),
            Err(ERROR_WINHTTP_INVALID_SERVER_RESPONSE)
        );
        assert!(!class_token("<a>"));
        assert!(!class_token("1,2"));
        assert!(!class_token(" "));
    }
}
