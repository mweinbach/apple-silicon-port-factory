// Wine 12.0-rc2 dlls/iertutil/uri.c and dlls/urlmon/uri.c, adapted for
// native IUri objects, guest COM dispatch and unaligned UTF-16 buffers.
// Copyright 2010 Jacek Caban, 2010 Thomas Mullaly, 2026 Zhiyi Zhang.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use std::ptr::{null_mut, write_unaligned};

const STRSAFE_E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007au32 as i32;
const URL_ESCAPE_UNSAFE: u32 = 0x2000_0000;
const URL_ESCAPE_SPACES_ONLY: u32 = 0x0400_0000;
const URL_ESCAPE_PERCENT: u32 = 0x1000;
const URL_FILE_USE_PATHURL: u32 = 0x0001_0000;
const COMBINE_URI_FORCE_FLAG_USE: usize = 1;

// PrivateCoInternet* only accepts URI objects created by the same library.
pub(super) unsafe fn native<'a>(ptr: *mut c_void) -> Option<&'a ParsedUri> {
    if !ptr.cast::<ComObj<UriInner>>().is_aligned() {
        return None;
    }
    ComObj::<UriInner>::from_iface(ptr, uri_vtbl()).map(|obj| &obj.inner.parsed)
}

fn canonical(uri: &ParsedUri) -> &str {
    uri.absolute_uri.as_deref().unwrap_or(&uri.raw_uri)
}

// The result borrows immutable storage on this IUri until its final Release.
// In particular this is neither a temporary BSTR nor a new reference.
pub unsafe extern "win64" fn wine_get_canonicalized_uri(ptr: *mut c_void) -> LPCWSTR {
    if !ptr.cast::<ComObj<UriInner>>().is_aligned() {
        return std::ptr::null();
    }
    let Some(obj) = ComObj::<UriInner>::from_iface(ptr, uri_vtbl()) else {
        return std::ptr::null();
    };
    obj.inner
        .canonical_wide
        .get_or_init(|| {
            let uri = &obj.inner.parsed;
            // A relative URI has no AbsoluteUri. Its normalized path, query
            // and fragment are available in DisplayUri, not in the raw input.
            let text = uri
                .absolute_uri
                .as_ref()
                .or(uri.display_uri.as_ref())
                .unwrap_or(&uri.raw_uri);
            strings::to_wide_z(text)
        })
        .as_ptr()
}

fn canonicalize(uri: &ParsedUri, flags: u32) -> String {
    let mut source = canonical(uri).to_owned();
    if uri.has_authority && flags & URL_DONT_SIMPLIFY == 0 {
        if let Some(path) = &uri.path {
            let suffix_len = uri.query.as_ref().map_or(0, String::len)
                + uri.fragment.as_ref().map_or(0, String::len);
            let end = source.len().saturating_sub(suffix_len);
            let start = end.saturating_sub(path.len());
            if source.get(start..end) == Some(path) {
                source.replace_range(start..end, &normalize_uri_path(uri.scheme, path));
            }
        }
    }
    let unescape = flags & URL_UNESCAPE_FLAG != 0
        && flags & (URL_ESCAPE_UNSAFE | URL_ESCAPE_SPACES_ONLY | URL_ESCAPE_PERCENT) == 0;
    let mut out = String::with_capacity(source.len());
    let mut input = source.chars();
    while let Some(ch) = input.next() {
        if ch == '%' && unescape {
            let mut lookahead = input.clone();
            if let (Some(a), Some(b)) = (lookahead.next(), lookahead.next()) {
                if let (Some(hi), Some(lo)) = (a.to_digit(16), b.to_digit(16)) {
                    let value = (hi * 16 + lo) as u8;
                    if value != 0 {
                        out.push(char::from(value));
                        input = lookahead;
                        continue;
                    }
                }
            }
        }
        let escape = match ch {
            '%' => flags & URL_ESCAPE_PERCENT != 0,
            ' ' => flags & URL_ESCAPE_SPACES_ONLY != 0 && flags & URL_ESCAPE_UNSAFE == 0,
            _ => {
                flags & URL_ESCAPE_UNSAFE != 0
                    && ch.is_ascii()
                    && !ch.is_ascii_alphanumeric()
                    && !"-._~!$&'()*+,;=:/?#[]@".contains(ch)
            }
        };
        if escape {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[ch as usize >> 4] as char);
            out.push(HEX[ch as usize & 15] as char);
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_component(uri: &ParsedUri, action: u32, flags: u32) -> Result<String, HRESULT> {
    let known_authority =
        uri.has_authority && !matches!(uri.scheme, URL_SCHEME_FILE | URL_SCHEME_UNKNOWN);
    let prop = match action {
        PARSE_CANONICALIZE => return Ok(canonicalize(uri, flags)),
        PARSE_FRIENDLY => URI_PROPERTY_DISPLAY_URI,
        PARSE_ROOTDOCUMENT if known_authority => {
            return Ok(format!(
                "{}://{}/",
                uri.scheme_name.as_deref().unwrap_or_default(),
                uri.authority.as_deref().unwrap_or_default()
            ));
        }
        PARSE_DOCUMENT if known_authority => {
            let document = canonical(uri).split('#').next().unwrap_or_default();
            return Ok(document.to_owned());
        }
        PARSE_DOCUMENT | PARSE_ROOTDOCUMENT => return Ok(String::new()),
        PARSE_PATH_FROM_URL => {
            if uri.scheme != URL_SCHEME_FILE {
                return Err(E_INVALIDARG);
            }
            let path = uri.path.as_deref().unwrap_or_default();
            let mut result = if let Some(host) = &uri.host {
                format!("\\\\{host}")
            } else {
                String::new()
            };
            let path = path
                .strip_prefix('/')
                .filter(|s| is_dos_drive_path(s))
                .unwrap_or(path);
            result.push_str(&percent_decode(&path.replace('/', "\\")).replace('\0', "%00"));
            return Ok(result);
        }
        PARSE_URL_FROM_PATH => return Ok(canonical(uri).to_owned()),
        PARSE_SCHEMA => URI_PROPERTY_SCHEME_NAME,
        PARSE_SITE => URI_PROPERTY_HOST,
        PARSE_DOMAIN => URI_PROPERTY_DOMAIN,
        PARSE_ANCHOR | PARSE_LOCATION => URI_PROPERTY_FRAGMENT,
        PARSE_SECURITY_URL | PARSE_MIME | PARSE_SERVER | PARSE_SECURITY_DOMAIN => {
            return Err(E_FAIL)
        }
        _ => {
            log::warn!("PrivateCoInternetParseIUri does not support action {action:#x}");
            return Err(E_NOTIMPL);
        }
    };
    Ok(uri.string_prop(prop).unwrap_or_default().to_owned())
}

pub unsafe extern "win64" fn PrivateCoInternetParseIUri(
    uri: *mut c_void,
    action: u32,
    flags: u32,
    out: LPWSTR,
    capacity: u32,
    written: *mut u32,
    _reserved: usize,
) -> HRESULT {
    if written.is_null() {
        return E_POINTER;
    }
    if uri.is_null() || out.is_null() {
        write_unaligned(written, 0);
        return E_INVALIDARG;
    }
    let Some(parsed) = native(uri) else {
        write_unaligned(written, 0);
        log::warn!("PrivateCoInternetParseIUri requires native URLMON URI objects");
        return E_NOTIMPL;
    };
    let component = match parse_component(parsed, action, flags) {
        Ok(text) => text,
        Err(hr) => {
            write_unaligned(written, 0);
            if action == PARSE_PATH_FROM_URL && capacity != 0 {
                write_unaligned(out, 0);
            }
            return hr;
        }
    };
    let units = strings::to_wide(&component);
    let Ok(count) = u32::try_from(units.len()) else {
        write_unaligned(written, 0);
        return E_OUTOFMEMORY;
    };
    // IUri parsing reports the length without the terminator, even on a
    // short buffer. Only canonicalization writes a truncated prefix.
    write_unaligned(written, count);
    if count >= capacity && (capacity == 0 || action != PARSE_CANONICALIZE) {
        return STRSAFE_E_INSUFFICIENT_BUFFER;
    }
    let copy = count.min(capacity - 1) as usize;
    std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), out.cast(), copy * 2);
    write_unaligned(out.add(copy), 0);
    if count >= capacity {
        STRSAFE_E_INSUFFICIENT_BUFFER
    } else {
        S_OK
    }
}

pub(super) unsafe fn parse_registered(
    uri: *mut c_void,
    action: u32,
    flags: u32,
    out: LPWSTR,
    capacity: u32,
    written: *mut u32,
) -> Option<HRESULT> {
    let text = canonical(native(uri)?);
    let wide = strings::to_wide_z(text);
    let hr =
        protocol::parse_registered_url(text, wide.as_ptr(), action, flags, out, capacity, written)?;
    (hr >= 0).then_some(hr)
}

unsafe fn combine_registered(
    base: &str,
    relative: &str,
    flags: u32,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    let protocol = protocol::protocol_info(base)?;
    let a = strings::to_wide_z(base);
    let b = strings::to_wide_z(relative);
    let mut result = [0u16; 2085]; // INTERNET_MAX_URL_LENGTH + 1
    let mut length = 0u32;
    let hr = com_call_slot(
        protocol.0,
        4,
        &[
            a.as_ptr() as u64,
            b.as_ptr() as u64,
            flags as u64,
            result.as_mut_ptr() as u64,
            result.len() as u64,
            std::ptr::addr_of_mut!(length) as u64,
            0,
        ],
    )? as HRESULT;
    if hr < 0 || !result.contains(&0) {
        return None;
    }
    let hr = CreateUri(result.as_ptr(), URI_CREATE_ALLOW_RELATIVE, 0, out);
    (hr >= 0).then_some(hr)
}

pub(super) unsafe fn combine(
    base: *mut c_void,
    relative: *mut c_void,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    let (Some(a), Some(b)) = (native(base), native(relative)) else {
        log::warn!("CoInternetCombineIUri requires native URLMON URI objects");
        return E_NOTIMPL;
    };
    if let Some(hr) = combine_registered(canonical(a), canonical(b), flags, out) {
        return hr;
    }
    PrivateCoInternetCombineIUri(base, relative, flags, out, 0)
}

pub(super) unsafe fn combine_url(
    base: *mut c_void,
    relative: LPCWSTR,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(parsed) = native(base) else {
        log::warn!("CoInternetCombineUrlEx requires native URLMON URI objects");
        return E_NOTIMPL;
    };
    if let Some(hr) =
        combine_registered(canonical(parsed), &strings::from_wide(relative), flags, out)
    {
        return hr;
    }
    let mut temp = null_mut();
    let hr = CreateUri(
        relative,
        URI_CREATE_ALLOW_RELATIVE | URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME,
        0,
        &mut temp,
    );
    if hr < 0 {
        return hr;
    }
    let hr = PrivateCoInternetCombineIUri(base, temp, flags, out, COMBINE_URI_FORCE_FLAG_USE);
    com_call_release(temp);
    hr
}

pub unsafe extern "win64" fn PrivateCoInternetCombineIUri(
    base: *mut c_void,
    relative: *mut c_void,
    flags: u32,
    out: *mut *mut c_void,
    extras: usize,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if base.is_null() || relative.is_null() {
        return E_INVALIDARG;
    }
    let (Some(a), Some(b)) = (native(base), native(relative)) else {
        log::warn!("PrivateCoInternetCombineIUri requires native URLMON URI objects");
        return E_NOTIMPL;
    };
    let mut create_flags = URI_CREATE_ALLOW_RELATIVE | URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME;
    if flags & URL_DONT_SIMPLIFY != 0 && (b.is_relative || extras & COMBINE_URI_FORCE_FLAG_USE != 0)
    {
        create_flags |= URI_CREATE_NO_CANONICALIZE;
    }
    if b.is_relative && flags & URL_FILE_USE_PATHURL != 0 {
        create_flags |= URI_CREATE_FILE_USE_DOS_PATH;
    }
    let result = if !b.is_relative {
        b.raw_uri.clone()
    } else {
        let mut text = String::new();
        if let Some(name) = &a.scheme_name {
            text.push_str(name);
            text.push(':');
        }
        let authority = if b.has_authority { b } else { a };
        if authority.has_authority {
            text.push_str("//");
            if let Some(host) = &authority.authority {
                text.push_str(host);
            }
        }
        let base_path = a.path.as_deref().unwrap_or_default();
        let relative_path = b.path.as_deref().unwrap_or_default();
        let mut query = b.query.as_deref();
        if b.has_authority {
            text.push_str(relative_path);
        } else if relative_path.is_empty() {
            text.push_str(base_path);
            query = query.or(a.query.as_deref());
        } else if relative_path.starts_with('/') {
            if a.scheme == URL_SCHEME_FILE
                && base_path.strip_prefix('/').is_some_and(is_dos_drive_path)
            {
                text.push_str(&base_path[..3]);
            }
            text.push_str(relative_path);
        } else {
            if let Some(slash) = base_path.rfind('/') {
                text.push_str(&base_path[..=slash]);
            } else if a.has_authority {
                text.push('/');
            }
            text.push_str(relative_path);
        }
        if let Some(q) = query {
            text.push_str(q);
        }
        if let Some(f) = &b.fragment {
            text.push_str(f);
        }
        text
    };
    CreateUri(strings::to_wide_z(&result).as_ptr(), create_flags, 0, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn uri(text: &str, flags: u32) -> OwnedComPtr {
        let mut result = null_mut();
        assert_eq!(
            CreateUri(strings::to_wide_z(text).as_ptr(), flags, 0, &mut result),
            S_OK
        );
        OwnedComPtr(result)
    }

    #[test]
    fn private_canonical_storage_borrows_native_uri_lifetime() {
        unsafe {
            assert_eq!(
                crate::lookup("iertutil.dll", "wine_get_canonicalized_uri"),
                Some(wine_get_canonicalized_uri as *const ())
            );
            assert!(wine_get_canonicalized_uri(null_mut()).is_null());
            let mut foreign = [0usize; 2];
            assert!(wine_get_canonicalized_uri(foreign.as_mut_ptr().cast()).is_null());
            assert!(
                wine_get_canonicalized_uri(foreign.as_mut_ptr().cast::<u8>().add(1).cast())
                    .is_null()
            );
            let absolute = uri("HTTPS://Site.Invalid:443/one/../a b?x=42#f", 0);
            let relative = uri("one/../a b#f", URI_CREATE_ALLOW_RELATIVE);
            let borrowed = wine_get_canonicalized_uri(absolute.0);
            assert!(!borrowed.is_null());
            assert_eq!(
                strings::from_wide(borrowed),
                "https://site.invalid/a%20b?x=42#f"
            );
            assert_eq!(
                strings::from_wide(wine_get_canonicalized_uri(relative.0)),
                "a%20b#f"
            );
            assert_eq!(wine_get_canonicalized_uri(absolute.0), borrowed);
            assert_eq!(ComObj::<UriInner>::ref_count(absolute.0.cast()), 1);
        }
    }

    #[test]
    fn iuri_components_length_and_short_buffers() {
        unsafe {
            let source = uri("https://user@sub.example.com:9443/a/b?f=1#sec", 0);
            let mut buf = [0xaau8; 142];
            let out = buf.as_mut_ptr().add(1).cast();
            let count = buf.as_mut_ptr().add(137).cast();
            for (action, expected) in [
                (PARSE_SCHEMA, "https"),
                (PARSE_ROOTDOCUMENT, "https://user@sub.example.com:9443/"),
                (PARSE_DOCUMENT, "https://user@sub.example.com:9443/a/b?f=1"),
                (PARSE_FRIENDLY, "https://sub.example.com:9443/a/b?f=1#sec"),
                (PARSE_DOMAIN, "example.com"),
                (PARSE_SITE, "sub.example.com"),
                (PARSE_LOCATION, "#sec"),
            ] {
                assert_eq!(
                    CoInternetParseIUri(source.0, action, 0, out, 68, count, 0),
                    S_OK
                );
                assert_eq!(strings::from_wide(out), expected);
                assert_eq!(
                    count.read_unaligned() as usize,
                    expected.encode_utf16().count()
                );
            }
            assert_eq!(
                PrivateCoInternetParseIUri(source.0, PARSE_SCHEMA, 0, out, 5, count, 0),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );
            assert_eq!(count.read_unaligned(), 5);
            assert_eq!(strings::from_wide(out), "#sec");
            assert_eq!(
                PrivateCoInternetParseIUri(source.0, PARSE_CANONICALIZE, 0, out, 6, count, 0),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );
            assert_eq!(strings::from_wide(out), "https");
            assert_eq!(
                PrivateCoInternetParseIUri(source.0, PARSE_CANONICALIZE, 0, out, 0, count, 0),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );
            assert_eq!(
                PrivateCoInternetParseIUri(source.0, PARSE_SERVER, 0, out, 68, count, 0),
                E_FAIL
            );
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(
                PrivateCoInternetParseIUri(source.0, PARSE_PATH_FROM_URL, 0, out, 68, count, 0),
                E_INVALIDARG
            );
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(
                PrivateCoInternetParseIUri(source.0, PARSE_SITE, 0, out, 68, null_mut(), 0),
                E_POINTER
            );
            assert_eq!(
                PrivateCoInternetParseIUri(null_mut(), PARSE_SITE, 0, out, 68, count, 0),
                E_INVALIDARG
            );
            assert_eq!((buf[0], buf[141]), (0xaa, 0xaa));
        }
    }

    #[test]
    fn canonicalize_flags_and_drive_roots() {
        unsafe {
            let source = uri(
                "http://example.com/a/../b%20c%23",
                URI_CREATE_NO_CANONICALIZE,
            );
            let parsed = native(source.0).unwrap();
            assert_eq!(
                canonicalize(parsed, URL_DONT_SIMPLIFY),
                "http://example.com/a/../b%20c%23"
            );
            assert_eq!(
                canonicalize(parsed, URL_UNESCAPE_FLAG),
                "http://example.com/b c#"
            );
            assert_eq!(
                canonicalize(parsed, URL_UNESCAPE_FLAG | URL_ESCAPE_PERCENT),
                "http://example.com/b%2520c%2523"
            );
            let raw = uri("test <|>", URI_CREATE_ALLOW_RELATIVE);
            let parsed = native(raw.0).unwrap();
            assert_eq!(canonicalize(parsed, URL_ESCAPE_UNSAFE), "test %3C%7C%3E");
            assert_eq!(canonicalize(parsed, URL_ESCAPE_SPACES_ONLY), "test%20<|>");
            let file = uri("file:///c:/../../Music/a%20b.txt", 0);
            assert_eq!(
                parse_component(native(file.0).unwrap(), PARSE_PATH_FROM_URL, 0).unwrap(),
                r"c:\Music\a b.txt"
            );
            let network_file = uri("file://server/share/a?q", 0);
            assert_eq!(
                parse_component(native(network_file.0).unwrap(), PARSE_PATH_FROM_URL, 0).unwrap(),
                r"\\server\share\a"
            );
        }
    }

    #[test]
    fn private_combine_obeys_authority_query_and_file_semantics() {
        unsafe {
            let mut storage = [0xddu8; 10];
            let out = storage.as_mut_ptr().add(1).cast();
            for (base, rel, expected) in [
                (
                    "https://example.com/a/b/old?orig#f",
                    "../new#next",
                    "https://example.com/a/new#next",
                ),
                (
                    "https://example.com/old?orig#f",
                    "?next",
                    "https://example.com/old?next",
                ),
                (
                    "https://example.com/old?orig#f",
                    "#next",
                    "https://example.com/old?orig#next",
                ),
                (
                    "https://example.com/old?orig#f",
                    "",
                    "https://example.com/old?orig",
                ),
                (
                    "https://example.com/old",
                    "//sub.example.com/other",
                    "https://sub.example.com/other",
                ),
                ("file:///c:/base/index", "/music/a", "file:///c:/music/a"),
                ("file:///c:/base/index", "../../../a", "file:///c:/a"),
            ] {
                let a = uri(base, 0);
                let b = uri(rel, URI_CREATE_ALLOW_RELATIVE);
                assert_eq!(PrivateCoInternetCombineIUri(a.0, b.0, 0, out, 0), S_OK);
                let result = OwnedComPtr(out.read_unaligned());
                assert_eq!(
                    iuri_get_canonical_string(result.0).as_deref(),
                    Some(expected),
                    "{base}, {rel}"
                );
            }
            assert_eq!(
                PrivateCoInternetCombineIUri(null_mut(), null_mut(), 0, out, 0),
                E_INVALIDARG
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!((storage[0], storage[9]), (0xdd, 0xdd));
            for flags in [0x00c0, 0x0110, 0x0600, 0x1800, 0x6000] {
                out.write_unaligned(usize::MAX as *mut c_void);
                assert_eq!(
                    CreateUri(
                        strings::to_wide_z("http://test.invalid/").as_ptr(),
                        flags,
                        0,
                        out
                    ),
                    E_INVALIDARG
                );
                assert!(out.read_unaligned().is_null());
            }
        }
    }

    #[test]
    fn foreign_uri_layouts_do_not_publish_components_or_combination_results() {
        unsafe {
            let source = uri("https://offline.invalid/path", 0);
            let mut ctx = null_mut();
            assert_eq!(create_bind_context(0, &mut ctx), S_OK);
            let foreign = OwnedComPtr(ctx);
            let mut count = 99;
            let mut buf = [0xaaaa; 10];
            for (ptr, action) in [(foreign.0, PARSE_SCHEMA), (source.0, u32::MAX)] {
                assert_eq!(
                    PrivateCoInternetParseIUri(ptr, action, 0, buf.as_mut_ptr(), 10, &mut count, 0),
                    E_NOTIMPL
                );
                assert_eq!(count, 0);
                assert_eq!(buf, [0xaaaa; 10]);
            }
            let mut result = source.0;
            assert_eq!(
                PrivateCoInternetCombineIUri(foreign.0, source.0, 0, &mut result, 0),
                E_NOTIMPL
            );
            assert!(result.is_null());
            result = source.0;
            assert_eq!(
                CoInternetCombineIUri(source.0, foreign.0, 0, &mut result, 0),
                E_NOTIMPL
            );
            assert!(result.is_null());
            result = source.0;
            let relative = strings::to_wide_z("relative");
            assert_eq!(
                CoInternetCombineUrlEx(foreign.0, relative.as_ptr(), 0, &mut result, 0),
                E_NOTIMPL
            );
            assert!(result.is_null());
        }
    }
}
