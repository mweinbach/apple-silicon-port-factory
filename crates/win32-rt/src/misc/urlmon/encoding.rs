// IUri property flags adapted from Wine 12.0-rc2 dlls/iertutil/uri.c,
// Copyright 2010 Jacek Caban, 2010 Thomas Mullaly, 2026 Zhiyi Zhang.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
// Multibyte component selection follows include/urlmon.idl and Microsoft's
// CreateUriFromMultiByteString contract (ms775099).

use super::*;
use crate::kernel32::string::{decode_cp_to_utf16, resolve_cp, valid_cp};
use crate::misc::normaliz::{IdnToAscii, IdnToUnicode};
use std::borrow::Cow;
use std::ptr::null_mut;

const DISPLAY_NO_FRAGMENT: u32 = 1;
const PUNYCODE_IDN_HOST: u32 = 2;
const DISPLAY_IDN_HOST: u32 = 4;

const USER_AND_PATH_CP: u32 = 2;
const HOST_PERCENT_UTF8: u32 = 8;
const HOST_PERCENT_CP: u32 = 0x10;
const QUERY_AND_FRAGMENT_CP: u32 = 0x40;
const CP_UTF8: u32 = 65001;
const INET_E_SECURITY_PROBLEM: HRESULT = 0x800c_000eu32 as i32;

fn idn(host: &str, ascii: bool) -> Result<String, HRESULT> {
    let convert = if ascii { IdnToAscii } else { IdnToUnicode };
    let input = strings::to_wide(host);
    let len = i32::try_from(input.len()).map_err(|_| INET_E_INVALID_URL)?;
    unsafe {
        let count = convert(0, input.as_ptr(), len, null_mut(), 0);
        if count <= 0 {
            return Err(INET_E_INVALID_URL);
        }
        let mut result = vec![0; count as usize];
        if convert(0, input.as_ptr(), len, result.as_mut_ptr(), count) != count {
            return Err(INET_E_INVALID_URL);
        }
        String::from_utf16(&result).map_err(|_| INET_E_INVALID_URL)
    }
}

pub(super) fn property(
    parsed: &ParsedUri,
    prop: u32,
    flags: u32,
    length_only: bool,
) -> Result<Option<Cow<'_, str>>, HRESULT> {
    // GetPropertyLength validates the flag itself. GetPropertyBSTR also
    // restricts the properties to which it may be applied.
    match flags {
        0 => {}
        DISPLAY_NO_FRAGMENT if length_only || prop == URI_PROPERTY_DISPLAY_URI => {}
        PUNYCODE_IDN_HOST | DISPLAY_IDN_HOST
            if length_only
                || matches!(
                    prop,
                    URI_PROPERTY_HOST | URI_PROPERTY_DOMAIN | URI_PROPERTY_ABSOLUTE_URI
                ) => {}
        _ => return Err(E_INVALIDARG),
    }
    let Some(value) = parsed.string_prop(prop) else {
        return Ok(None);
    };
    if flags == DISPLAY_NO_FRAGMENT && prop == URI_PROPERTY_DISPLAY_URI {
        if let Some(fragment) = parsed.fragment.as_deref() {
            return Ok(Some(Cow::Borrowed(
                value.strip_suffix(fragment).unwrap_or(value),
            )));
        }
    }
    if flags == PUNYCODE_IDN_HOST && parsed.host_type == Some(URI_HOST_IDN) {
        match prop {
            URI_PROPERTY_HOST | URI_PROPERTY_DOMAIN => {
                return Ok(Some(Cow::Owned(idn(value, true)?)))
            }
            URI_PROPERTY_ABSOLUTE_URI => {
                // Replace only the authority host. An identical substring
                // may also occur in user info, the path or the fragment.
                let host = parsed.host.as_deref().ok_or(INET_E_INVALID_URL)?;
                let encoded = idn(host, true)?;
                let components = UriComponents {
                    scheme_name: parsed.scheme_name.clone(),
                    user_name: parsed.user_name.clone(),
                    password: parsed.password.clone(),
                    host: Some(encoded),
                    explicit_port: parsed.port,
                    path: parsed.path.clone().unwrap_or_default(),
                    query: parsed.query.clone(),
                    fragment: parsed.fragment.clone(),
                    has_authority: parsed.has_authority,
                };
                return Ok(Some(Cow::Owned(components.serialize(false))));
            }
            _ => {}
        }
    }
    Ok(Some(Cow::Borrowed(value)))
}

fn decode_bytes(bytes: &[u8], cp: u32) -> Result<String, HRESULT> {
    if cp == CP_UTF8 {
        return String::from_utf8(bytes.to_vec()).map_err(|_| INET_E_INVALID_URL);
    }
    let units = decode_cp_to_utf16(cp, bytes).map_err(|_| INET_E_INVALID_URL)?;
    let text = String::from_utf16(&units).map_err(|_| INET_E_INVALID_URL)?;
    // A code page must not create a new URI component boundary after
    // splitting. This also blocks encoded NULs and hidden user info.
    let delimiters = |b: &u8| b":/?#@\\\0".contains(b);
    if !text
        .bytes()
        .filter(delimiters)
        .eq(bytes.iter().copied().filter(delimiters))
    {
        return Err(INET_E_SECURITY_PROBLEM);
    }
    Ok(text)
}

fn percent_bytes(input: &[u8], host: bool) -> Result<Vec<u8>, HRESULT> {
    let mut out = Vec::with_capacity(input.len());
    let mut bytes = input;
    while let Some((&next, mut rest)) = bytes.split_first() {
        if next == b'%' && rest.len() >= 2 {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hex(rest[0]), hex(rest[1])) {
                let value = ((hi << 4) | lo) as u8;
                // Keep escaped path, query and user-info punctuation
                // escaped through parsing. Host escapes cannot introduce
                // another authority, separator or port.
                if host || !value.is_ascii() {
                    if host
                        && value.is_ascii()
                        && !value.is_ascii_alphanumeric()
                        && !b"-_".contains(&value)
                    {
                        return Err(INET_E_SECURITY_PROBLEM);
                    }
                    rest = &rest[2..];
                    out.push(value);
                    bytes = rest;
                    continue;
                }
            } else if host {
                return Err(INET_E_INVALID_URL);
            }
        }
        out.push(next);
        bytes = rest;
    }
    Ok(out)
}

fn text_component(bytes: &[u8], cp: Option<u32>) -> Result<String, HRESULT> {
    if let Some(cp) = cp {
        decode_bytes(bytes, cp)
    } else {
        decode_bytes(&percent_bytes(bytes, false)?, CP_UTF8)
    }
}

fn host_component(input: &[u8], encoding: u32, cp: u32) -> Result<String, HRESULT> {
    if input.starts_with(b"[") {
        return decode_bytes(input, CP_UTF8);
    }
    let host = match encoding & (HOST_PERCENT_UTF8 | HOST_PERCENT_CP) {
        HOST_PERCENT_UTF8 => decode_bytes(&percent_bytes(input, true)?, CP_UTF8)?,
        HOST_PERCENT_CP => decode_bytes(&percent_bytes(input, true)?, cp)?,
        _ => {
            let name = decode_bytes(input, CP_UTF8)?;
            if name.split('.').any(|label| {
                label
                    .get(..4)
                    .is_some_and(|s| s.eq_ignore_ascii_case("xn--"))
            }) {
                let unicode = idn(&name, false)?;
                if !idn(&unicode, true)?.eq_ignore_ascii_case(&name) {
                    return Err(INET_E_SECURITY_PROBLEM);
                }
                unicode
            } else {
                name
            }
        }
    };
    if host.contains(['%', '@', ':', '/', '\\', '#', '?', '[', ']'])
        || host.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(INET_E_SECURITY_PROBLEM);
    }
    Ok(host)
}

pub(super) fn multibyte(
    input: &[u8],
    flags: u32,
    code_page: u32,
    create: u32,
) -> Result<String, HRESULT> {
    if flags & !0x7f != 0
        || [0x03, 0x1c, 0x60]
            .into_iter()
            .any(|bits| (flags & bits).count_ones() > 1)
    {
        return Err(E_INVALIDARG);
    }
    let cp = resolve_cp(code_page);
    if flags & (USER_AND_PATH_CP | HOST_PERCENT_CP | QUERY_AND_FRAGMENT_CP) != 0 && !valid_cp(cp) {
        return Err(E_INVALIDARG);
    }
    let path_cp = (flags & USER_AND_PATH_CP != 0).then_some(cp);
    let extra_cp = (flags & QUERY_AND_FRAGMENT_CP != 0).then_some(cp);
    let extra = input
        .iter()
        .position(|&b| b == b'?' || b == b'#')
        .unwrap_or(input.len());
    let (body, suffix) = input.split_at(extra);
    let scheme = body.iter().position(|&b| b == b':').and_then(|pos| {
        let candidate = std::str::from_utf8(&body[..pos]).ok()?;
        is_valid_scheme_str(candidate).then_some(candidate)
    });
    let prefix = scheme.map_or(0, |s| s.len() + 1);
    let mut output = String::with_capacity(input.len());
    let mut rest = &body[prefix..];
    if let Some(scheme) = scheme {
        output.push_str(scheme);
        output.push(':');
    }
    let opaque = create & URI_CREATE_NO_CRACK_UNKNOWN_SCHEMES != 0
        && scheme.is_some_and(|s| scheme_from_name(s) == URL_SCHEME_UNKNOWN);
    if !opaque && rest.starts_with(b"//") {
        output.push_str("//");
        let authority = &rest[2..];
        let end = authority
            .iter()
            .position(|&b| b == b'/')
            .unwrap_or(authority.len());
        let (mut host_port, path) = authority.split_at(end);
        rest = path;
        if let Some(at) = host_port.iter().rposition(|&b| b == b'@') {
            output.push_str(&text_component(&host_port[..at], path_cp)?);
            output.push('@');
            host_port = &host_port[at + 1..];
        }
        let index = if host_port.starts_with(b"[") {
            host_port
                .iter()
                .position(|&b| b == b']')
                .map(|i| i + 1)
                .ok_or(INET_E_INVALID_URL)?
        } else {
            host_port
                .iter()
                .rposition(|&b| b == b':')
                .unwrap_or(host_port.len())
        };
        let (host, port) = host_port.split_at(index);
        output.push_str(&host_component(host, flags, cp)?);
        if !port.is_empty() && (port[0] != b':' || !port[1..].iter().all(u8::is_ascii_digit)) {
            return Err(INET_E_INVALID_URL);
        }
        output.push_str(std::str::from_utf8(port).map_err(|_| INET_E_INVALID_URL)?);
    }
    output.push_str(&text_component(rest, path_cp)?);
    output.push_str(&text_component(suffix, extra_cp)?);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn create(input: &[u8], flags: u32, cp: u32, mode: u32) -> OwnedComPtr {
        let mut storage = [0xa5u8; 10];
        let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
        let input = std::ffi::CString::new(input).unwrap();
        assert_eq!(
            CreateUriFromMultiByteString(input.as_ptr().cast(), flags, cp, mode, 0, out),
            S_OK
        );
        assert_eq!([storage[0], storage[9]], [0xa5; 2]);
        let uri = out.read_unaligned();
        assert!(!uri.is_null());
        OwnedComPtr(uri)
    }

    unsafe fn property_text(uri: &OwnedComPtr, prop: u32, flags: u32, text: &str) {
        let mut store = [0xa5u8; 15];
        let value = store.as_mut_ptr().add(1).cast::<*mut u16>();
        let length = store.as_mut_ptr().add(10).cast::<u32>();
        assert_eq!(
            binding::invoke(uri.0, 3, &[prop as u64, value as u64, flags as u64]),
            S_OK
        );
        assert_eq!(
            binding::invoke(uri.0, 4, &[prop as u64, length as u64, flags as u64]),
            S_OK
        );
        let bstr = value.read_unaligned();
        assert_eq!(strings::from_wide(bstr), text);
        assert_eq!(SysStringLen(bstr), length.read_unaligned());
        assert_eq!(
            length.read_unaligned() as usize,
            text.encode_utf16().count()
        );
        assert_eq!([store[0], store[9], store[14]], [0xa5; 3]);
        SysFreeString(bstr);
    }

    #[test]
    fn multibyte_components_choose_codepage_independently() {
        unsafe {
            let uri = create(
                b"https://us\xe9r:pw@caf%E9.invalid:8040/\xe9%2F?q=%E2%82%AC#one",
                USER_AND_PATH_CP | HOST_PERCENT_CP,
                1252,
                0,
            );
            property_text(&uri, URI_PROPERTY_USER_NAME, 0, "usér");
            property_text(&uri, URI_PROPERTY_HOST, 0, "café.invalid");
            property_text(&uri, URI_PROPERTY_PATH, 0, "/é%2F");
            property_text(&uri, URI_PROPERTY_QUERY, 0, "?q=€");
            property_text(
                &uri,
                URI_PROPERTY_DISPLAY_URI,
                DISPLAY_NO_FRAGMENT,
                "https://café.invalid:8040/é%2F?q=€",
            );
            let uri = create(
                b"http://%62%C3%BCcher.invalid/%C3%A9?price=\x80#r\xe9sum\xe9",
                HOST_PERCENT_UTF8 | QUERY_AND_FRAGMENT_CP,
                1252,
                0,
            );
            property_text(&uri, URI_PROPERTY_HOST, 0, "bücher.invalid");
            property_text(&uri, URI_PROPERTY_PATH, 0, "/é");
            property_text(&uri, URI_PROPERTY_QUERY, 0, "?price=€");
            property_text(&uri, URI_PROPERTY_FRAGMENT, 0, "#résumé");
        }
    }

    #[test]
    fn idna_property_flags_change_only_the_host_and_report_utf16_lengths() {
        unsafe {
            let uri = create(
                b"https://b%C3%BCcher.invalid@xn--bcher-kva.invalid:8443/b%C3%BCcher.invalid#part",
                0x25,
                0,
                0,
            );
            property_text(&uri, URI_PROPERTY_HOST, DISPLAY_IDN_HOST, "bücher.invalid");
            property_text(
                &uri,
                URI_PROPERTY_HOST,
                PUNYCODE_IDN_HOST,
                "xn--bcher-kva.invalid",
            );
            property_text(
                &uri,
                URI_PROPERTY_DOMAIN,
                PUNYCODE_IDN_HOST,
                "xn--bcher-kva.invalid",
            );
            property_text(
                &uri,
                URI_PROPERTY_ABSOLUTE_URI,
                PUNYCODE_IDN_HOST,
                "https://bücher.invalid@xn--bcher-kva.invalid:8443/bücher.invalid#part",
            );
            property_text(
                &uri,
                URI_PROPERTY_DISPLAY_URI,
                DISPLAY_NO_FRAGMENT,
                "https://bücher.invalid:8443/bücher.invalid",
            );
            let mut invalid = std::ptr::dangling_mut::<u16>();
            let ptr = std::ptr::addr_of_mut!(invalid) as u64;
            assert_eq!(
                binding::invoke(
                    uri.0,
                    3,
                    &[URI_PROPERTY_HOST as u64, ptr, DISPLAY_NO_FRAGMENT as u64]
                ),
                E_INVALIDARG
            );
            assert_eq!(invalid, std::ptr::dangling_mut::<u16>());
            let mut len = u32::MAX;
            assert_eq!(
                binding::invoke(
                    uri.0,
                    4,
                    &[
                        URI_PROPERTY_HOST as u64,
                        std::ptr::addr_of_mut!(len) as u64,
                        6
                    ]
                ),
                E_INVALIDARG
            );
            assert_eq!(len, 0);
        }
    }

    #[test]
    fn invalid_encoding_groups_and_structural_host_escapes_clear_the_output() {
        unsafe {
            for (input, flags, cp, expected) in [
                (b"http://host.invalid/".as_slice(), 3, 0, E_INVALIDARG),
                (b"http://host.invalid/", 0x14, 0, E_INVALIDARG),
                (b"http://host.invalid/", 0x18, 0, E_INVALIDARG),
                (b"http://host.invalid/", 0x60, 0, E_INVALIDARG),
                (b"http://host.invalid/", 0x80, 0, E_INVALIDARG),
                (
                    b"http://host.invalid/",
                    USER_AND_PATH_CP,
                    u32::MAX,
                    E_INVALIDARG,
                ),
                (b"http://host.invalid/%C3", 0, 0, INET_E_INVALID_URL),
                (
                    b"http://host.invalid%40other.invalid/",
                    HOST_PERCENT_UTF8,
                    0,
                    INET_E_SECURITY_PROBLEM,
                ),
                (
                    b"http://host.invalid%2Fguest/",
                    HOST_PERCENT_CP,
                    1252,
                    INET_E_SECURITY_PROBLEM,
                ),
            ] {
                let text = std::ffi::CString::new(input).unwrap();
                let mut uri = std::ptr::dangling_mut::<c_void>();
                assert_eq!(
                    CreateUriFromMultiByteString(text.as_ptr().cast(), flags, cp, 0, 0, &mut uri),
                    expected
                );
                assert!(uri.is_null());
            }
            let uri = create(
                b"zip://host.invalid",
                0,
                0,
                URI_CREATE_NO_CRACK_UNKNOWN_SCHEMES,
            );
            property_text(&uri, URI_PROPERTY_PATH, 0, "/.//host.invalid");
            property_text(&uri, URI_PROPERTY_RAW_URI, 0, "zip://host.invalid");
            assert!(uri_ops::native(uri.0).unwrap().host.is_none());
        }
    }
}
