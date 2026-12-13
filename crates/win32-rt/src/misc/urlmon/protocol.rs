// Adapted for native Rust and unaligned Win64 buffers from Wine 12.0-rc2,
// dlls/urlmon/internet.c (Copyright 2005 Jacek Caban, 2011 Thomas Mullaly),
// dlls/urlmon/sec_mgr.c (Copyright 2004 Huw D M Davies, 2004 Jacek Caban,
// 2009 Detlef Riekenberg, 2011 Thomas Mullaly), dlls/urlmon/session.c
// (Copyright 2005-2006 Jacek Caban) and dlls/urlmon/umon.c (Copyright 1999
// Ulrich Czekalla, 2002 Huw D M Davies, 2005 Jacek Caban).
// The about: / res: string parsers follow dlls/mshtml/protocol.c
// (Copyright 2005 Jacek Caban).
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use std::ptr::{null_mut, read_unaligned, write_unaligned};

const IID_IInternetProtocolInfo: Guid = guid("79eac9ec-baf9-11ce-8c82-00aa004ba90b");
const QUERY_USES_NETWORK: u32 = 8;
const PSU_DEFAULT: u32 = 1;
pub(super) const PSU_SECURITY_URL_ONLY: u32 = 2;

fn scheme(url: &str) -> Option<&str> {
    let (name, _) = url.split_once(':')?;
    (name.len() < 64 && is_valid_scheme_str(name)).then_some(name)
}

// Keep the factory alive through QueryInterface and CreateInstance even if a
// guest unregisters it reentrantly. Never call a guest with the session locked.
pub(super) fn registered_factory(name: &str) -> Option<Arc<OwnedComPtr>> {
    INTERNET_SESSION_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .namespaces
        .iter()
        .rev()
        .find(|entry| entry.key.eq_ignore_ascii_case(name))
        .map(|entry| entry.cf.clone())
}

pub(super) unsafe fn protocol_info(url: &str) -> Option<OwnedComPtr> {
    let factory = registered_factory(scheme(url)?)?;
    let mut info = null_mut();
    if com_call_qi(factory.0, &IID_IInternetProtocolInfo, &mut info) < 0 {
        info = null_mut();
        let hr = com_call_slot(
            factory.0,
            3,
            &[
                0,
                &IID_IInternetProtocolInfo as *const Guid as u64,
                std::ptr::addr_of_mut!(info) as u64,
            ],
        )? as HRESULT;
        if hr < 0 {
            return None;
        }
    }
    (!info.is_null()).then(|| OwnedComPtr(info))
}

// Following Wine's URLMON string entry points, dispatch through the
// registered protocol before falling back to SHLWAPI. S_FALSE can be a
// successful sizing response. It must not invoke a second implementation.
pub(super) unsafe fn parse_registered_url(
    text: &str,
    url: LPCWSTR,
    action: u32,
    flags: u32,
    out: LPWSTR,
    capacity: u32,
    written: *mut u32,
) -> Option<HRESULT> {
    let info = protocol_info(text)?;
    let hr = binding::invoke(
        info.0,
        3,
        &[
            url as u64,
            action as u64,
            flags as u64,
            out as u64,
            capacity as u64,
            written as u64,
            0,
        ],
    );
    Some(hr)
}

fn resource_security_text(url: &str) -> Result<String, HRESULT> {
    let Some((module, _resource)) = url.strip_prefix("res://").and_then(|s| s.split_once('/'))
    else {
        return Err(E_INVALIDARG);
    };
    // Only resolve exact synthetic PE names. Looking up a resource URL
    // must not search the host, load a DLL or activate a class.
    if module.len() >= 260
        || !module
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !module
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || module.contains("..")
    {
        return Err(MK_E_SYNTAX);
    }
    let Some(record) = crate::find_builtin(module)
        .filter(|dll| dll.name.ends_with(".dll") && dll.name.eq_ignore_ascii_case(module))
    else {
        return Err(MK_E_SYNTAX);
    };
    Ok(format!(
        r"file://{}\{}",
        crate::kernel32::sysinfo::SYSTEM_DIR,
        record.name
    ))
}

// MSHTML's about: and res: parsers count the terminating NUL on both
// success and retry. This is only the string parser. Security policy
// and zone mapping never grant local trust based on this translation.
unsafe fn builtin_security_text(
    url: &str,
    out: LPWSTR,
    capacity: u32,
    written: *mut u32,
) -> HRESULT {
    let Some(name) = scheme(url) else {
        return E_FAIL;
    };
    if registered_factory(name).is_some() {
        // A registered provider that cannot supply IInternetProtocolInfo
        // still owns its scheme. Do not mask that failure with the built-in.
        return E_FAIL;
    }
    let resolved;
    let result = if name.eq_ignore_ascii_case("about") {
        url
    } else if name.eq_ignore_ascii_case("res") {
        resolved = match resource_security_text(url) {
            Ok(value) => value,
            Err(hr) => return hr,
        };
        &resolved
    } else {
        return E_FAIL;
    };
    let wide = strings::to_wide_z(result);
    if !written.is_null() {
        write_unaligned(written, wide.len() as u32);
    }
    if out.is_null() || (capacity as usize) < wide.len() {
        return S_FALSE;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), out.cast::<u8>(), wide.len() * 2);
    S_OK
}

pub(super) unsafe fn parse_string(
    url: LPCWSTR,
    action: u32,
    flags: u32,
    out: LPWSTR,
    capacity: u32,
    written: *mut u32,
) -> HRESULT {
    use crate::misc::shlwapi;
    const URL_PART_HOSTNAME: u32 = 2;
    let text = strings::from_wide(url);
    if action == PARSE_SCHEMA {
        // This action returns the length excluding the NUL, even on a probe.
        let prefix = text.split_once(':').map_or("", |(scheme, _)| scheme);
        let length = prefix.encode_utf16().count() as u32;
        if !written.is_null() {
            write_unaligned(written, length);
        }
        if out.is_null() || length >= capacity {
            return E_POINTER;
        }
        return write_parse_result(prefix, out, capacity, written, E_POINTER);
    }
    if matches!(
        action,
        PARSE_CANONICALIZE
            | PARSE_SECURITY_URL
            | PARSE_SECURITY_DOMAIN
            | PARSE_ENCODE
            | PARSE_UNESCAPE
            | PARSE_PATH_FROM_URL
            | PARSE_DOMAIN
            | PARSE_ROOTDOCUMENT
    ) {
        if let Some(hr) = parse_registered_url(&text, url, action, flags, out, capacity, written) {
            if hr >= 0 || action == PARSE_SECURITY_URL {
                return hr;
            }
        }
    }
    let mut length = capacity;
    let hr = match action {
        PARSE_SECURITY_URL => return builtin_security_text(&text, out, capacity, written),
        PARSE_SECURITY_DOMAIN => return E_FAIL,
        PARSE_CANONICALIZE => shlwapi::UrlCanonicalizeW(url, out, &mut length, flags),
        PARSE_ENCODE | PARSE_UNESCAPE => {
            shlwapi::UrlUnescapeW(url.cast_mut(), out, &mut length, flags)
        }
        PARSE_PATH_FROM_URL => shlwapi::PathCreateFromUrlW(url, out, &mut length, 0),
        PARSE_DOMAIN => match shlwapi::UrlGetPartW(url, out, &mut length, URL_PART_HOSTNAME, flags)
        {
            E_POINTER => S_FALSE,
            error if error < 0 => E_FAIL,
            _ => S_OK,
        },
        PARSE_ROOTDOCUMENT => {
            let Some((prefix, suffix)) = text.split_once("://") else {
                return E_FAIL;
            };
            if suffix.is_empty()
                || !matches!(
                    scheme_from_name(prefix),
                    URL_SCHEME_HTTP | URL_SCHEME_HTTPS | URL_SCHEME_FTP
                )
            {
                return E_FAIL;
            }
            // Stage the hostname separately so an in-place call can never
            // corrupt the scheme or write beyond a short output buffer.
            let mut host = vec![0u16; text.encode_utf16().count() + 1];
            let mut size = host.len() as u32;
            let result =
                shlwapi::UrlGetPartW(url, host.as_mut_ptr(), &mut size, URL_PART_HOSTNAME, flags);
            if result < 0 || size as usize >= host.len() {
                return E_FAIL;
            }
            let host = String::from_utf16_lossy(&host[..size as usize]);
            return write_parse_result(
                &format!("{prefix}://{host}"),
                out,
                capacity,
                written,
                S_FALSE,
            );
        }
        _ => {
            return match parse_url_action(&text, action, flags) {
                Ok(result) => write_parse_result(&result, out, capacity, written, S_FALSE),
                Err(hr) => hr,
            }
        }
    };
    if !written.is_null() {
        write_unaligned(written, length);
    }
    hr
}

pub(super) unsafe fn combine_strings(
    base: LPCWSTR,
    relative: LPCWSTR,
    flags: u32,
    out: LPWSTR,
    capacity: u32,
    written: *mut u32,
    reserved: u32,
) -> HRESULT {
    if let Some(info) = protocol_info(&strings::from_wide(base)) {
        let hr = binding::invoke(
            info.0,
            4,
            &[
                base as u64,
                relative as u64,
                flags as u64,
                out as u64,
                capacity as u64,
                written as u64,
                reserved as u64,
            ],
        );
        if hr >= 0 {
            return hr;
        }
    }
    let mut length = capacity;
    let hr = crate::misc::shlwapi::UrlCombineW(base, relative, out, &mut length, flags);
    if !written.is_null() {
        write_unaligned(written, length);
    }
    hr
}

pub(super) unsafe fn compare_strings(a: LPCWSTR, b: LPCWSTR, flags: u32) -> HRESULT {
    if let Some(info) = protocol_info(&strings::from_wide(a)) {
        let hr = binding::invoke(info.0, 5, &[a as u64, b as u64, flags as u64]);
        if hr >= 0 {
            return hr;
        }
    }
    if crate::misc::shlwapi::UrlCompareW(a, b, flags as BOOL) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn CoInternetQueryInfo(
    url: LPCWSTR,
    option: u32,
    flags: u32,
    buffer: *mut c_void,
    capacity: u32,
    written: *mut u32,
    reserved: u32,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    if let Some(info) = protocol_info(&strings::from_wide(url)) {
        let hr = com_call_slot(
            info.0,
            6,
            &[
                url as u64,
                option as u64,
                flags as u64,
                buffer as u64,
                capacity as u64,
                written as u64,
                reserved as u64,
            ],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT;
        return if hr < 0 { E_FAIL } else { hr };
    }
    // URLMON's fallback for protocols without IInternetProtocolInfo. This is
    // the default protocol response, not a connectivity probe.
    if option != QUERY_USES_NETWORK {
        log::warn!("CoInternetQueryInfo requires a registered protocol for query {option:#x}");
        return E_NOTIMPL;
    }
    if buffer.is_null() || capacity < 4 {
        return E_FAIL;
    }
    write_unaligned(buffer.cast::<u32>(), 0);
    if !written.is_null() {
        write_unaligned(written, 4);
    }
    S_OK
}

unsafe fn parse_security_part(
    info: &OwnedComPtr,
    url: &str,
    action: u32,
) -> Result<Option<String>, HRESULT> {
    let input = strings::to_wide_z(url);
    let mut capacity = input.len();
    for attempt in 0..2 {
        if capacity > strings::DEFAULT_MAX_STR_LEN {
            return Err(E_OUTOFMEMORY);
        }
        let mut out = vec![0u16; capacity];
        let mut size = 0u32;
        let hr = com_call_slot(
            info.0,
            3,
            &[
                input.as_ptr() as u64,
                action as u64,
                0,
                out.as_mut_ptr() as u64,
                capacity as u64,
                std::ptr::addr_of_mut!(size) as u64,
                0,
            ],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT;
        match hr {
            S_OK => {
                let end = out.iter().position(|&u| u == 0).ok_or(E_FAIL)?;
                return String::from_utf16(&out[..end])
                    .map(Some)
                    .map_err(|_| E_FAIL);
            }
            S_FALSE if attempt != 0 => return Err(E_FAIL),
            S_FALSE if size == 0 => return Err(E_UNEXPECTED),
            S_FALSE => capacity = size as usize,
            // Handlers may decline parsing, leaving the original URL valid.
            _ => return Ok(None),
        }
    }
    Err(E_FAIL)
}

pub(super) unsafe fn security_url(mut url: String, action: u32) -> Result<String, HRESULT> {
    // A protocol can rewrite to another protocol (or back to itself). Bound
    // hostile rewrite cycles without retaining every intermediate URL.
    for _ in 0..32 {
        let Some(info) = protocol_info(&url) else {
            return Ok(url);
        };
        if let Some(next) = parse_security_part(&info, &url, PARSE_SECURITY_URL)? {
            if next != url {
                url = next;
                continue;
            }
        }
        drop(info);
        if action == PSU_DEFAULT {
            if let Some(info) = protocol_info(&url) {
                if let Some(domain) = parse_security_part(&info, &url, PARSE_SECURITY_DOMAIN)? {
                    return Ok(domain);
                }
            }
        }
        return Ok(url);
    }
    Err(E_FAIL)
}

pub unsafe extern "win64" fn CoInternetGetSecurityUrl(
    url: LPCWSTR,
    out: *mut LPWSTR,
    action: u32,
    _reserved: u32,
) -> HRESULT {
    if url.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let mut result = match security_url(strings::from_wide(url), action) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    // Only the public string query performs this final resource rewrite.
    // A custom res: handler takes precedence. A missing resource provider
    // leaves the last valid URL intact, as in sec_mgr.c. In particular,
    // never feed this display path back into security_url or zone mapping.
    if action == PSU_SECURITY_URL_ONLY
        && result.starts_with("res://")
        && registered_factory("res").is_none()
    {
        if let Ok(path) = resource_security_text(&result) {
            result = path;
        }
    }
    // UrlGetPartW(URL_PART_HOSTNAME, URL_PARTFLAG_KEEPSCHEME) discards
    // userinfo, port, path and suffix while retaining the original spelling.
    if action != PSU_SECURITY_URL_ONLY {
        if let Some(name) = scheme(&result) {
            if matches!(
                scheme_from_name(name),
                URL_SCHEME_HTTP | URL_SCHEME_HTTPS | URL_SCHEME_FTP
            ) {
                let host = match ParsedUri::parse(&result, URI_CREATE_NO_CANONICALIZE) {
                    Ok(uri) if uri.has_authority => uri.host,
                    _ => return E_FAIL,
                };
                let Some(host) = host else {
                    return E_FAIL;
                };
                result = format!("{name}:{host}");
            }
        }
    }
    match copy_task_string(strings::to_wide_z(&result).as_ptr()) {
        Ok(p) => {
            write_unaligned(out, p);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn CoInternetGetSecurityUrlEx(
    uri: *mut c_void,
    out: *mut *mut c_void,
    action: u32,
    _reserved: usize,
) -> HRESULT {
    if uri.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let mut display: LPWSTR = null_mut();
    let hr = com_call_slot(uri, 9, &[std::ptr::addr_of_mut!(display) as u64])
        .unwrap_or(E_NOINTERFACE as u64) as HRESULT;
    if hr < 0 || display.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let text = strings::from_wide(display);
    SysFreeString(display);
    let result = match security_url(text, action) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut scheme_id = URL_SCHEME_UNKNOWN;
    let hr = com_call_slot(uri, 24, &[std::ptr::addr_of_mut!(scheme_id) as u64])
        .unwrap_or(E_NOINTERFACE as u64) as HRESULT;
    if hr < 0 {
        return hr;
    }
    if scheme_id == URL_SCHEME_FILE && !result.get(5..).is_some_and(|s| s.starts_with("//")) {
        return E_INVALIDARG;
    }
    // Unlike the string API, this keeps the path and returns a fresh IUri.
    let wide = strings::to_wide_z(&result);
    CreateUri(
        wide.as_ptr(),
        URI_CREATE_ALLOW_IMPLICIT_WILDCARD_SCHEME,
        0,
        out,
    )
}

pub unsafe extern "win64" fn MkParseDisplayNameEx(
    context: *mut c_void,
    display_name: LPCWSTR,
    eaten: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if context.is_null()
        || display_name.is_null()
        || read_unaligned(display_name) == 0
        || eaten.is_null()
        || out.is_null()
    {
        return E_INVALIDARG;
    }
    let url = strings::from_wide(display_name);
    // Built-in URL protocol names come from dlls/urlmon/urlmon.rgs.
    if scheme(&url).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "cdl" | "file" | "local" | "ftp" | "gopher" | "http" | "https" | "mk"
        ) || registered_factory(s).is_some()
    }) {
        let hr = CreateURLMoniker(null_mut(), display_name, out);
        if hr >= 0 {
            write_unaligned(eaten, url.encode_utf16().count() as u32);
            return hr;
        }
    }
    // Class, ProgID and file monikers use OLE's general display-name parser.
    crate::misc::ole32::MkParseDisplayName(context, display_name, eaten, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CoTaskMemFree;
    use std::ptr::null;

    fn odd_wide(s: &str) -> Vec<u8> {
        let mut bytes = vec![0x5a];
        bytes.extend(strings::to_wide_z(s).into_iter().flat_map(u16::to_le_bytes));
        bytes
    }

    #[test]
    fn security_text_counts_the_terminator_without_loading_resources() {
        unsafe {
            let mut bytes = [0x5au8; 131];
            let out = bytes.as_mut_ptr().add(1).cast::<u16>();
            let mut count = [0xabu8; 6];
            let written = count.as_mut_ptr().add(1).cast::<u32>();
            let parse = |input: &str, capacity| {
                let url = odd_wide(input);
                CoInternetParseUrl(
                    url.as_ptr().add(1).cast(),
                    PARSE_SECURITY_URL,
                    0,
                    out,
                    capacity,
                    written,
                    0,
                )
            };
            for (input, expected) in [
                ("about:blank", "about:blank"),
                (
                    "res://MSHTML.dll/blank.htm",
                    r"file://C:\Windows\system32\mshtml.dll",
                ),
            ] {
                let size = expected.encode_utf16().count() as u32 + 1;
                std::ptr::write_bytes(out.cast::<u8>(), 0x5a, bytes.len() - 1);
                assert_eq!(parse(input, size - 1), S_FALSE);
                assert_eq!(read_unaligned(written), size);
                assert_eq!(bytes, [0x5a; 131]);
                assert_eq!(parse(input, size), S_OK);
                assert_eq!(read_unaligned(written), size);
                assert_eq!(strings::from_wide(out), expected);
                assert_eq!(bytes[0], 0x5a);
                assert_eq!(bytes[1 + 2 * size as usize], 0x5a);
                assert_eq!((count[0], count[5]), (0xab, 0xab));
            }
            for (input, hr) in [
                ("res://mshtml.dll", E_INVALIDARG),
                ("res://missing-guest-urlmon.dll/1", MK_E_SYNTAX),
                (r"res://..\mshtml.dll/x", MK_E_SYNTAX),
                ("res://mshtml/1", MK_E_SYNTAX),
                ("https://example.invalid/", E_FAIL),
            ] {
                std::ptr::write_bytes(out.cast::<u8>(), 0x5a, bytes.len() - 1);
                assert_eq!(parse(input, 64), hr);
                assert_eq!(bytes, [0x5a; 131]);
            }
        }
    }

    #[test]
    fn resource_string_lookup_never_rewrites_the_policy_input() {
        unsafe {
            for (input, expected) in [
                (
                    "res://mshtml.dll/blank.htm",
                    r"file://C:\Windows\system32\mshtml.dll",
                ),
                (
                    "res://missing-guest-urlmon.dll/1",
                    "res://missing-guest-urlmon.dll/1",
                ),
                (r"res://..\mshtml.dll/1", r"res://..\mshtml.dll/1"),
            ] {
                let url = strings::to_wide_z(input);
                let mut out = null_mut();
                assert_eq!(
                    CoInternetGetSecurityUrl(url.as_ptr(), &mut out, PSU_SECURITY_URL_ONLY, 0),
                    S_OK
                );
                assert_eq!(strings::from_wide(out), expected);
                CoTaskMemFree(out.cast());
                assert_eq!(
                    security_url(input.to_string(), PSU_SECURITY_URL_ONLY).as_deref(),
                    Ok(input)
                );
            }
        }
    }

    #[test]
    fn query_uses_network_validates_size_and_preserves_sentinels() {
        unsafe {
            let url = odd_wide("http://test.invalid/");
            let input = url.as_ptr().add(1).cast();
            let mut buffer = [0xa5u8; 12];
            let value = buffer.as_mut_ptr().add(1).cast();
            let written = buffer.as_mut_ptr().add(7).cast();
            assert_eq!(
                CoInternetQueryInfo(input, QUERY_USES_NETWORK, 0, value, 3, written, 0),
                E_FAIL
            );
            assert_eq!(
                CoInternetQueryInfo(input, QUERY_USES_NETWORK, 0, null_mut(), 4, written, 0),
                E_FAIL
            );
            assert_eq!(
                CoInternetQueryInfo(input, 99, 0, value, 4, written, 0),
                E_NOTIMPL
            );
            assert_eq!(
                CoInternetQueryInfo(null(), QUERY_USES_NETWORK, 0, value, 4, written, 0),
                E_INVALIDARG
            );
            assert_eq!(buffer, [0xa5; 12]);
            assert_eq!(
                CoInternetQueryInfo(input, QUERY_USES_NETWORK, 0, value, 4, written, 0),
                S_OK
            );
            assert_eq!(buffer, [0xa5, 0, 0, 0, 0, 0xa5, 0xa5, 4, 0, 0, 0, 0xa5]);
        }
    }

    #[test]
    fn security_url_distinguishes_string_host_from_full_iuri() {
        unsafe {
            let mut output = [0xe1u8; 10];
            let out = output.as_mut_ptr().add(1).cast::<LPWSTR>();
            for (text, expected) in [
                (
                    "https://guest@MiXeD.invalid:8443/a/b?q#x",
                    "https:MiXeD.invalid",
                ),
                ("ftp://ftp.invalid/folder", "ftp:ftp.invalid"),
                ("file:///c:/folder/index.htm", "file:///c:/folder/index.htm"),
                ("about:blank", "about:blank"),
                ("index.htm", "index.htm"),
            ] {
                let input = odd_wide(text);
                let url = input.as_ptr().add(1).cast();
                for (action, result) in [(PSU_DEFAULT, expected), (PSU_SECURITY_URL_ONLY, text)] {
                    assert_eq!(CoInternetGetSecurityUrl(url, out, action, 0), S_OK);
                    let ptr = read_unaligned(out);
                    assert!(!ptr.is_null());
                    assert_eq!(strings::from_wide(ptr), result);
                    CoTaskMemFree(ptr.cast());
                }
            }
            assert_eq!((output[0], output[9]), (0xe1, 0xe1));
            assert_eq!(
                CoInternetGetSecurityUrl(null(), out, PSU_DEFAULT, 0),
                E_INVALIDARG
            );
            let out = out.cast::<*mut c_void>();
            write_unaligned(out, usize::MAX as *mut c_void);
            assert_eq!(
                CoInternetGetSecurityUrlEx(null_mut(), out, PSU_DEFAULT, 0),
                E_INVALIDARG
            );
            assert_eq!(read_unaligned(out) as usize, usize::MAX);
            for (text, flags, expected) in [
                (
                    "ftp://user@ftp.invalid/a?q#f",
                    0,
                    Some("ftp://ftp.invalid/a?q#f"),
                ),
                ("index.htm", URI_CREATE_ALLOW_RELATIVE, Some("*:index.htm")),
                (
                    r"file://c:\Index.htm",
                    URI_CREATE_FILE_USE_DOS_PATH,
                    Some("file:///c:/Index.htm"),
                ),
                ("file:opaque.jpg", 0, None),
            ] {
                let mut uri = null_mut();
                assert_eq!(
                    CreateUri(strings::to_wide_z(text).as_ptr(), flags, 0, &mut uri),
                    S_OK
                );
                let hr = CoInternetGetSecurityUrlEx(uri, out, PSU_DEFAULT, 0);
                if let Some(expected) = expected {
                    assert_eq!(hr, S_OK, "{text}");
                    let result = read_unaligned(out);
                    assert_ne!(result, uri);
                    assert_eq!(iuri_get_canonical_string(result).as_deref(), Some(expected));
                    com_call_release(result);
                } else {
                    assert_eq!(hr, E_INVALIDARG);
                }
                com_call_release(uri);
            }
        }
    }

    #[test]
    fn parse_display_name_preserves_invalid_outputs_and_counts_utf16() {
        unsafe {
            let mut context = null_mut();
            assert_eq!(create_bind_context(0, &mut context), S_OK);
            let owner = OwnedComPtr(context);
            let context = owner.0;
            let mut storage = [0xccu8; 16];
            let eaten = storage.as_mut_ptr().add(1).cast();
            let moniker = storage.as_mut_ptr().add(7).cast();
            let url = "https://display.invalid/日/🙂";
            let raw = odd_wide(url);
            let input = raw.as_ptr().add(1).cast();
            assert_eq!(
                MkParseDisplayNameEx(null_mut(), input, eaten, moniker),
                E_INVALIDARG
            );
            assert_eq!(
                MkParseDisplayNameEx(context, [0u16].as_ptr(), eaten, moniker),
                E_INVALIDARG
            );
            assert_eq!(storage, [0xcc; 16]);
            assert_eq!(MkParseDisplayNameEx(context, input, eaten, moniker), S_OK);
            assert_eq!(read_unaligned(eaten) as usize, url.encode_utf16().count());
            let object = read_unaligned(moniker);
            let mut display: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(object, 20, &[0, 0, std::ptr::addr_of_mut!(display) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(strings::from_wide(display), url);
            CoTaskMemFree(display.cast());
            com_call_release(object);
            assert_eq!(
                MkParseDisplayNameEx(
                    context,
                    strings::to_wide_z("unregistered:abc").as_ptr(),
                    eaten,
                    moniker
                ),
                MK_E_SYNTAX
            );
            assert!(read_unaligned(moniker).is_null());
            assert_eq!(read_unaligned(eaten), 0);
            assert_eq!((storage[0], storage[15]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn string_fallbacks_follow_shell_flags_and_wine_short_buffer_rules() {
        unsafe {
            let mut storage = [0xacu8; 261];
            let out = storage.as_mut_ptr().add(1).cast::<u16>();
            let count = storage.as_mut_ptr().add(255).cast::<u32>();
            let canonical = strings::to_wide_z("http://a/b/../c");
            assert_eq!(
                CoInternetParseUrl(canonical.as_ptr(), PARSE_CANONICALIZE, 0, out, 3, count, 0),
                E_POINTER
            );
            assert_eq!(read_unaligned(count), 11);
            assert_eq!(
                CoInternetParseUrl(canonical.as_ptr(), PARSE_SCHEMA, 0, out, 4, count, 0),
                E_POINTER
            );
            assert_eq!(read_unaligned(count), 4);
            assert_eq!(storage[1], 0xac);
            for (input, action, flags, expected) in [
                ("http://a/b/../c", PARSE_CANONICALIZE, 0, "http://a/c"),
                (
                    "HTTP://A/b/../c",
                    PARSE_CANONICALIZE,
                    URL_DONT_SIMPLIFY,
                    "http://a/b/../c",
                ),
                (
                    "http://user@host.invalid:8000/p",
                    PARSE_DOMAIN,
                    1,
                    "http:host.invalid",
                ),
                ("file:///C:/a", PARSE_DOMAIN, 0, ""),
                (
                    "https://user@host.invalid:80/page",
                    PARSE_ROOTDOCUMENT,
                    0,
                    "https://host.invalid",
                ),
                (
                    "http://a/a%20b?q=%20",
                    PARSE_UNESCAPE,
                    0x0200_0000,
                    "http://a/a b?q=%20",
                ),
                ("http://a/%C3%A9", PARSE_ENCODE, 0x0004_0000, "http://a/é"),
                (
                    "file:///C:/dir/file%20name",
                    PARSE_PATH_FROM_URL,
                    0,
                    r"C:\dir\file name",
                ),
            ] {
                let source = odd_wide(input);
                let hr = CoInternetParseUrl(
                    source.as_ptr().add(1).cast(),
                    action,
                    flags,
                    out,
                    120,
                    count,
                    0,
                );
                assert_eq!(hr, S_OK, "{input}");
                assert_eq!(strings::from_wide(out), expected, "{input}");
                assert_eq!(
                    read_unaligned(count) as usize,
                    expected.encode_utf16().count()
                );
            }
            assert_eq!(
                CoInternetParseUrl(
                    canonical.as_ptr(),
                    PARSE_SECURITY_URL,
                    0,
                    out,
                    120,
                    count,
                    0
                ),
                E_FAIL
            );
            assert_eq!(
                CoInternetParseUrl(
                    canonical.as_ptr(),
                    PARSE_SECURITY_DOMAIN,
                    0,
                    out,
                    120,
                    count,
                    0
                ),
                E_FAIL
            );
            let base = strings::to_wide_z("https://example.com/dir/page.html");
            let rel = strings::to_wide_z("../img/logo.png?v=2");
            assert_eq!(
                CoInternetCombineUrl(base.as_ptr(), rel.as_ptr(), 0, out, 1, count, 0),
                E_POINTER
            );
            let needed = read_unaligned(count);
            assert_eq!(
                CoInternetCombineUrl(base.as_ptr(), rel.as_ptr(), 0, out, needed, count, 0),
                S_OK
            );
            assert_eq!(
                strings::from_wide(out),
                "https://example.com/img/logo.png?v=2"
            );
            assert_eq!(read_unaligned(count), needed - 1);
            let only_slash = strings::to_wide_z("https://example.com/dir/page.html/");
            assert_eq!(
                CoInternetCompareUrl(base.as_ptr(), only_slash.as_ptr(), 0),
                S_FALSE
            );
            assert_eq!(
                CoInternetCompareUrl(base.as_ptr(), only_slash.as_ptr(), 1),
                S_OK
            );
            assert_eq!((storage[0], storage[254], storage[259]), (0xac, 0xac, 0xac));
        }
    }

    struct TestProtocol;

    #[test]
    fn a_registered_resource_provider_cannot_fall_through_to_builtin_metadata() {
        unsafe extern "win64" fn factory_qi(
            this: *mut ComObj<TestProtocol>,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_IClassFactory])
        }
        unsafe extern "win64" fn no_handler(
            _this: *mut ComObj<TestProtocol>,
            _outer: *mut c_void,
            _iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            write_null_out(out);
            E_NOINTERFACE
        }
        unsafe extern "win64" fn lock_server(
            _this: *mut ComObj<TestProtocol>,
            _lock: i32,
        ) -> HRESULT {
            E_NOTIMPL
        }
        static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                factory_qi as *const () as usize,
                com_add_ref::<TestProtocol> as *const () as usize,
                com_release::<TestProtocol> as *const () as usize,
                no_handler as *const () as usize,
                lock_server as *const () as usize,
            ]
        });
        unsafe {
            let factory = ComObj::new(table, TestProtocol).cast();
            let key = strings::to_wide_z("res");
            let input = "res://mshtml.dll/blank.htm";
            let url = strings::to_wide_z(input);
            let mut out = [0x7070; 64];
            let mut assigned = null_mut();
            let registration =
                session_register_ns(null_mut(), factory, &Guid::ZERO, key.as_ptr(), 0, null(), 0);
            let parse = CoInternetParseUrl(
                url.as_ptr(),
                PARSE_SECURITY_URL,
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                null_mut(),
                0,
            );
            let query =
                CoInternetGetSecurityUrl(url.as_ptr(), &mut assigned, PSU_SECURITY_URL_ONLY, 0);
            let unregister = session_unregister_ns(null_mut(), factory, key.as_ptr());
            let refs = com_call_release(factory);
            let result = strings::from_wide_opt(assigned);
            CoTaskMemFree(assigned.cast());
            assert_eq!((registration, unregister, refs), (S_OK, S_OK, 0));
            assert_eq!(parse, E_FAIL);
            assert_eq!(out, [0x7070; 64]);
            assert_eq!(query, S_OK);
            assert_eq!(result.as_deref(), Some(input));
        }
    }

    unsafe extern "win64" fn query_interface(
        this: *mut ComObj<TestProtocol>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if INTERNET_SESSION_STATE.try_lock().is_err() {
            return E_FAIL;
        }
        qi_helper(this, iid, out, &[IID_IInternetProtocolInfo])
    }

    unsafe extern "win64" fn parse(
        _this: *mut ComObj<TestProtocol>,
        url: LPCWSTR,
        action: u32,
        flags: u32,
        out: LPWSTR,
        capacity: u32,
        size: *mut u32,
        reserved: u32,
    ) -> HRESULT {
        let url = strings::from_wide(url);
        let result = match (url.as_str(), action) {
            ("pfquery:start", PARSE_DOMAIN) if flags == 71 && reserved == 0 => "local.invalid",
            ("pfquery:start", PARSE_SECURITY_URL) => "pfquery:an-expanded-replacement",
            ("pfquery:resource", PARSE_SECURITY_URL) => "res://mshtml.dll/blank.htm",
            ("pfquery:an-expanded-replacement", PARSE_SECURITY_DOMAIN) => {
                "https://domain.invalid/path"
            }
            _ => return E_NOTIMPL,
        };
        write_parse_result(result, out, capacity, size, S_FALSE)
    }

    unsafe extern "win64" fn combine(
        _this: *mut ComObj<TestProtocol>,
        base: LPCWSTR,
        relative: LPCWSTR,
        flags: u32,
        out: LPWSTR,
        capacity: u32,
        written: *mut u32,
        reserved: u32,
    ) -> HRESULT {
        if INTERNET_SESSION_STATE.try_lock().is_err()
            || strings::from_wide(base) != "pfquery:start"
            || strings::from_wide(relative) != "item"
            || flags != 39
            || reserved != 14
        {
            return E_NOTIMPL;
        }
        write_parse_result("pfquery:joined", out, capacity, written, S_FALSE)
    }

    unsafe extern "win64" fn compare(
        _this: *mut ComObj<TestProtocol>,
        a: LPCWSTR,
        b: LPCWSTR,
        flags: u32,
    ) -> HRESULT {
        if strings::from_wide(a) == "pfquery:start"
            && strings::from_wide(b) == "item"
            && flags == 78
        {
            S_OK
        } else if flags == 67 {
            S_FALSE
        } else {
            E_NOTIMPL
        }
    }

    unsafe extern "win64" fn query(
        _this: *mut ComObj<TestProtocol>,
        _url: LPCWSTR,
        option: u32,
        flags: u32,
        out: *mut c_void,
        capacity: u32,
        size: *mut u32,
        reserved: u32,
    ) -> HRESULT {
        if option == 81 && flags == 7 && capacity == 4 && reserved == 34 {
            write_unaligned(out.cast::<u32>(), 123);
            write_unaligned(size, 4);
            return S_OK;
        }
        E_NOTIMPL
    }

    #[test]
    fn protocol_registration_drives_security_rewrites_and_all_query_arguments() {
        static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                query_interface as *const () as usize,
                com_add_ref::<TestProtocol> as *const () as usize,
                com_release::<TestProtocol> as *const () as usize,
                parse as *const () as usize,
                combine as *const () as usize,
                compare as *const () as usize,
                query as *const () as usize,
            ]
        });
        unsafe {
            let object = ComObj::new(table, TestProtocol);
            let factory = object.cast();
            let name = strings::to_wide_z("PfQuery");
            let url = strings::to_wide_z("pfquery:start");
            assert_eq!(
                session_register_ns(
                    null_mut(),
                    factory,
                    &Guid::ZERO,
                    name.as_ptr(),
                    0,
                    null(),
                    0
                ),
                S_OK
            );
            let mut text = [0u16; 40];
            let mut written = 0;
            let relative = strings::to_wide_z("item");
            assert_eq!(
                CoInternetParseUrl(
                    url.as_ptr(),
                    PARSE_DOMAIN,
                    71,
                    text.as_mut_ptr(),
                    2,
                    &mut written,
                    99
                ),
                S_FALSE
            );
            assert_eq!(written, 14);
            assert_eq!(
                CoInternetParseUrl(
                    url.as_ptr(),
                    PARSE_DOMAIN,
                    71,
                    text.as_mut_ptr(),
                    40,
                    &mut written,
                    99
                ),
                S_OK
            );
            assert_eq!(strings::from_wide(text.as_ptr()), "local.invalid");
            assert_eq!(
                CoInternetCombineUrl(
                    url.as_ptr(),
                    relative.as_ptr(),
                    39,
                    text.as_mut_ptr(),
                    2,
                    &mut written,
                    14
                ),
                S_FALSE
            );
            assert_eq!(written, 15);
            assert_eq!(
                CoInternetCombineUrl(
                    url.as_ptr(),
                    relative.as_ptr(),
                    39,
                    text.as_mut_ptr(),
                    40,
                    &mut written,
                    14
                ),
                S_OK
            );
            assert_eq!(strings::from_wide(text.as_ptr()), "pfquery:joined");
            assert_eq!(
                CoInternetCompareUrl(url.as_ptr(), relative.as_ptr(), 78),
                S_OK
            );
            assert_eq!(
                CoInternetCompareUrl(url.as_ptr(), url.as_ptr(), 67),
                S_FALSE
            );
            assert_eq!(CoInternetCompareUrl(url.as_ptr(), url.as_ptr(), 0), S_OK);
            let mut value = 0u32;
            let mut size = 0;
            let buffer = std::ptr::addr_of_mut!(value).cast();
            assert_eq!(
                CoInternetQueryInfo(url.as_ptr(), 81, 7, buffer, 4, &mut size, 34),
                S_OK
            );
            assert_eq!((value, size), (123, 4));
            assert_eq!(
                CoInternetQueryInfo(url.as_ptr(), 77, 7, buffer, 4, &mut size, 34),
                E_FAIL
            );
            for (action, expected) in [
                (PSU_DEFAULT, "https:domain.invalid"),
                (PSU_SECURITY_URL_ONLY, "pfquery:an-expanded-replacement"),
            ] {
                let mut result = null_mut();
                assert_eq!(
                    CoInternetGetSecurityUrl(url.as_ptr(), &mut result, action, 0),
                    S_OK
                );
                assert_eq!(strings::from_wide(result), expected);
                CoTaskMemFree(result.cast());
            }
            let resource = strings::to_wide_z("pfquery:resource");
            let mut path = null_mut();
            assert_eq!(
                CoInternetGetSecurityUrl(resource.as_ptr(), &mut path, PSU_SECURITY_URL_ONLY, 0),
                S_OK
            );
            assert_eq!(
                strings::from_wide(path),
                r"file://C:\Windows\system32\mshtml.dll"
            );
            CoTaskMemFree(path.cast());
            assert_eq!(
                security_url("pfquery:resource".into(), PSU_SECURITY_URL_ONLY).as_deref(),
                Ok("res://mshtml.dll/blank.htm")
            );
            assert_eq!(ComObj::ref_count(object), 2);
            assert_eq!(
                session_unregister_ns(null_mut(), factory, name.as_ptr()),
                S_OK
            );
            assert_eq!(ComObj::ref_count(object), 1);
            assert_eq!(
                CoInternetQueryInfo(url.as_ptr(), 81, 7, buffer, 4, &mut size, 34),
                E_NOTIMPL
            );
            assert_eq!(com_call_release(factory), 0);
        }
    }
}
