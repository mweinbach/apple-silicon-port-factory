//! WinINet explicit FROM_CACHE reads. No path in this module starts transport.
//! Cache metadata is caller-supplied. Validate a complete final HTTP/1.x
//! response and its framing before exposing it or recording a cache hit.
//!
//! File option contracts follow Wine 12.0-rc2 dlls/wininet/http.c
//! (HTTPREQ_QueryOption), dlls/wininet/tests/http.c and include/wininet.h.
//! Copyright 1999 Corel Corporation, 2002 CodeWeavers Inc., Jaco Greeff and
//! TransGaming Technologies Inc., 2004 Mike McCormack, 2005 Aric Stewart,
//! 2006 Robert Shearman and 2011 Jacek Caban. LGPL-2.1-or-later.

use super::http::{parse_response_headers, MAX_HEADER_BYTES};
use super::state::{
    HttpResponse, WinHttpHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_WINHTTP_INCORRECT_HANDLE_TYPE,
    ERROR_WINHTTP_INVALID_SERVER_RESPONSE as BAD_RESPONSE, HANDLES,
};
use crate::kernel32::guest::OutputBatch;
use crate::misc::wininet;
use crate::types::{err, BOOL, FALSE, TRUE};
use std::sync::Arc;

pub(super) const FROM_CACHE: u32 = 0x0100_0000;
const RELOAD: u32 = 0x8000_0000;
const RESYNCHRONIZE: u32 = 0x0800;
const NO_AUTO_REDIRECT: u32 = 0x0020_0000;
const ERROR_INTERNET_ITEM_NOT_FOUND: u32 = 12028;

fn field_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_\x60|~".contains(&b))
}

fn valid_value(value: &str) -> bool {
    !value.chars().any(|c| c.is_control() && c != '\t')
}

fn parse(header: &[u8], body: Vec<u8>, flags: u32) -> Result<HttpResponse, u32> {
    if header.len() > MAX_HEADER_BYTES {
        return Err(BAD_RESPONSE);
    }
    let text = std::str::from_utf8(header).map_err(|_| BAD_RESPONSE)?;
    let mut lines = text
        .strip_suffix("\r\n\r\n")
        .ok_or(BAD_RESPONSE)?
        .split("\r\n");
    let status = lines.next().ok_or(BAD_RESPONSE)?;
    let mut parts = status.splitn(3, ' ');
    let version = parts.next();
    let code = parts.next().ok_or(BAD_RESPONSE)?;
    if !matches!(version, Some("HTTP/1.0" | "HTTP/1.1"))
        || code.len() != 3
        || !code.bytes().all(|b| b.is_ascii_digit())
        || !valid_value(status)
    {
        return Err(BAD_RESPONSE);
    }
    // The live parser accommodates folded/legacy HTTP header blocks. A
    // cache entry has no transport to disambiguate incomplete framing.
    let mut seen_length = false;
    for line in lines {
        let (name, raw) = line.split_once(':').ok_or(BAD_RESPONSE)?;
        if !field_name(name) || !valid_value(raw) {
            return Err(BAD_RESPONSE);
        }
        let value = raw.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("Content-Length") {
            if seen_length
                || !value.bytes().all(|b| b.is_ascii_digit())
                || value.parse::<usize>().ok() != Some(body.len())
            {
                return Err(BAD_RESPONSE);
            }
            seen_length = true;
        } else if name.eq_ignore_ascii_case("Transfer-Encoding")
            || name.eq_ignore_ascii_case("Trailer")
            || name.eq_ignore_ascii_case("Content-Range")
            || (name.eq_ignore_ascii_case("Content-Encoding")
                && !value.eq_ignore_ascii_case("identity"))
            || (name.eq_ignore_ascii_case("Vary") && !value.is_empty())
        {
            return Err(BAD_RESPONSE);
        }
    }
    let (version, status_code, status_text, headers) = parse_response_headers(header)?;
    // Interim, partial and validator responses cannot stand alone. Do not
    // attempt a redirect unless the caller explicitly wants the raw response.
    if status_code < 200
        || matches!(status_code, 206 | 304)
        || (matches!(status_code, 204 | 205) && !body.is_empty())
    {
        return Err(BAD_RESPONSE);
    }
    if matches!(status_code, 301 | 302 | 303 | 307 | 308) && flags & NO_AUTO_REDIRECT == 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(HttpResponse {
        peer_certificates: None,
        version,
        status_code,
        status_text,
        headers,
        body,
        read_pos: 0,
    })
}

/// A bodyless GET without explicit FROM_CACHE may use a fresh response.
/// Decline validation, variants and cache directives we cannot evaluate.
pub(in crate::misc) fn fresh_header(
    cached: wininet::CachedResponse,
    field: &str,
) -> Result<(String, Arc<wininet::RequestFile>, Arc<[u8]>), u32> {
    let wininet::CachedResponse {
        header,
        body,
        lease,
    } = cached;
    if !header.is_ascii() {
        return Err(BAD_RESPONSE);
    }
    let response = parse(&header, body, 0)?;
    if response.status_code != 200 {
        return Err(BAD_RESPONSE);
    }
    let mut result = None;
    for (name, value) in response.headers {
        if name.eq_ignore_ascii_case(field) {
            if result.replace(value).is_some() {
                return Err(BAD_RESPONSE);
            }
        } else if [
            "Cache-Control",
            "Pragma",
            "Age",
            "Warning",
            "Expires",
            "ETag",
            "Last-Modified",
            "Vary",
        ]
        .iter()
        .any(|h| name.eq_ignore_ascii_case(h))
        {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    }
    let result = result.ok_or(BAD_RESPONSE)?;
    // The caller commits the lease only after validating the field and
    // successfully publishing its results.
    Ok((result, lease, header))
}

pub(super) fn open(
    url: &str,
    flags: u32,
    headers: &[(String, String)],
) -> Result<(HttpResponse, Arc<wininet::RequestFile>), u32> {
    // No conditional requests, variant selection, credential forwarding or
    // range support. Never turn a required revalidation into a cache hit.
    if flags & (RELOAD | RESYNCHRONIZE) != 0 || !headers.is_empty() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let wininet::CachedResponse {
        header,
        body,
        lease,
    } = wininet::cached_response(url)?;
    let response = parse(&header, body, flags)?;
    lease.accept()?;
    Ok((response, lease))
}

// A lease never changes after the request is published. Clone under the
// handle table lock so file/index validation and final release run outside it.
pub(super) fn verify(handle: usize) -> Result<(), u32> {
    let lease = HANDLES.with(handle, |object| match object {
        WinHttpHandle::Request(req) => req.lease.clone(),
        _ => None,
    });
    if let Some(Some(lease)) = lease {
        lease.verify()?;
    }
    Ok(())
}

pub(super) fn valid(handle: usize) -> bool {
    if let Err(error) = verify(handle) {
        crate::teb::set_last_error(error);
        false
    } else {
        true
    }
}

unsafe fn option_result(
    buffer: *mut u8,
    count: *mut u32,
    bytes: &[u8],
    report_short: bool,
) -> Result<(), u32> {
    let first = (count as usize, 4);
    let size = OutputBatch::capture([first]).ok_or(err::ERROR_NOACCESS)?;
    let required = (bytes.len() as u32).to_le_bytes();
    if buffer.is_null() || (size.read_count(0).ok_or(err::ERROR_NOACCESS)? as usize) < bytes.len() {
        if report_short && !size.publish([&required]) {
            return Err(err::ERROR_NOACCESS);
        }
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let result = OutputBatch::capture_after(Some(size), [first, (buffer as usize, bytes.len())])
        .ok_or(err::ERROR_NOACCESS)?;
    result
        .publish([&required, bytes])
        .then_some(())
        .ok_or(err::ERROR_NOACCESS)
}

unsafe fn file_name(
    handle: usize,
    buffer: *mut u8,
    count: *mut u32,
    ansi: bool,
) -> Result<(), u32> {
    let lease = HANDLES
        .with(handle, |object| match object {
            WinHttpHandle::Request(req) => Ok(req.lease.clone()),
            _ => Err(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE),
        })
        .ok_or(ERROR_INVALID_HANDLE)??;
    let Some(lease) = lease else {
        crate::kernel32::guest::write(count, &[0; 4])?;
        return Err(ERROR_INTERNET_ITEM_NOT_FOUND);
    };
    lease.verify()?;
    let name = lease.path();
    let bytes: Vec<u8> = if ansi {
        name.bytes().chain([0]).collect()
    } else {
        name.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    };
    // This option, unlike INTERNET_OPTION_URL, includes the NUL on
    // success and leaves the input size alone on a short buffer.
    option_result(buffer, count, &bytes, false)
}

unsafe fn request_flags(handle: usize, buffer: *mut u8, count: *mut u32) -> Result<(), u32> {
    verify(handle)?;
    let flags = HANDLES
        .with(handle, |object| match object {
            WinHttpHandle::Request(req) => {
                // INTERNET_REQFLAG_FROM_CACHE and CACHE_WRITE_DISABLED.
                Ok(u32::from(req.lease.is_some()) | if req.no_cache_write { 0x40 } else { 0 })
            }
            _ => Err(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE),
        })
        .ok_or(ERROR_INVALID_HANDLE)??;
    option_result(buffer, count, &flags.to_le_bytes(), true)
}

pub(super) unsafe fn query_option(
    handle: usize,
    option: u32,
    buffer: *mut u8,
    count: *mut u32,
    ansi: bool,
) -> BOOL {
    if count.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let result = match option {
        33 => file_name(handle, buffer, count, ansi),
        23 => request_flags(handle, buffer, count),
        _ => {
            return super::state::query_option_impl(
                handle,
                super::state::map_wininet_option(option),
                buffer,
                count,
                ansi,
            )
        }
    };
    match result {
        Ok(()) => TRUE,
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn cache_requires_real_http_framing_and_preserves_response() {
        let bytes = b"HTTP/1.1 203 Non-Authoritative Information\r\nContent-Length: 4\r\nX-Item: one\r\nX-Item: two\r\n\r\n";
        let resp = parse(bytes, b"abcd".to_vec(), FROM_CACHE).unwrap();
        assert_eq!(resp.version, "HTTP/1.1");
        assert_eq!(resp.status_code, 203);
        assert_eq!(resp.status_text, "Non-Authoritative Information");
        assert_eq!(resp.headers.len(), 3);
        assert_eq!(resp.headers[2], ("X-Item".into(), "two".into()));
        assert_eq!(resp.body, b"abcd");
        assert_eq!(resp.read_pos, 0);
        assert_eq!(parse(bytes, vec![], FROM_CACHE).err(), Some(BAD_RESPONSE));
        assert!(parse(b"HTTP/1.0 404 Not Found\r\n\r\n", vec![], FROM_CACHE).is_ok());
        let redirect = b"HTTP/1.1 302 Found\r\nLocation: https://cache.invalid/\r\n\r\n";
        assert_eq!(
            parse(redirect, vec![], FROM_CACHE).err(),
            Some(err::ERROR_NOT_SUPPORTED)
        );
        assert_eq!(
            parse(redirect, vec![], FROM_CACHE | NO_AUTO_REDIRECT)
                .unwrap()
                .status_code,
            302
        );
    }

    #[test]
    fn cache_rejects_invalid_status_headers_and_incomplete_entities() {
        for bad in [
            "",
            "Content-Length: 1",
            "HTTP/2 200 OK",
            "HTTP/1.1 20 OK",
            "HTTP/1.0 101 Switching Protocols",
            "HTTP/1.1 206 Partial",
            "HTTP/1.1 304",
            "HTTP/1.1 204 No Content",
            "HTTP/1.1 600 Invalid",
            "HTTP/1.1 200\nX: y",
            "HTTP/1.1 200 OK\r\nBad Field: value",
            "HTTP/1.1 200 OK\r\nBad",
            "HTTP/1.1 200 OK\r\nX: one\r\n two",
            "HTTP/1.1 200 OK\r\nX: a\0b",
            "HTTP/1.1 200 OK\r\n\r\nX: extra",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked",
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip",
            "HTTP/1.1 200 OK\r\nContent-Length: +1",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 1",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2",
            "HTTP/1.1 200 OK\r\nVary: *",
        ] {
            let text = format!("{bad}\r\n\r\n");
            assert_eq!(
                parse(text.as_bytes(), vec![1], FROM_CACHE).err(),
                Some(BAD_RESPONSE),
                "{bad:?}"
            );
        }
        assert!(parse(b"HTTP/1.1 200 OK\r\n", vec![], FROM_CACHE).is_err());
        assert!(parse(b"HTTP/1.1 200 OK\n\n", vec![], FROM_CACHE).is_err());
    }

    #[test]
    fn cache_miss_never_sends_and_no_file_is_reported_distinctly() {
        use super::super::{
            HttpOpenRequestA, InternetCloseHandle, InternetConnectA, InternetOpenA,
            InternetOpenUrlA, InternetQueryOptionA,
        };
        unsafe {
            let session = InternetOpenA(null(), 1, null(), null(), 0);
            assert_ne!(session, 0);
            let url = b"https://cache-test.invalid/uncommitted\0".as_ptr();
            assert_eq!(InternetOpenUrlA(session, url, null(), 0, FROM_CACHE, 0), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(
                InternetOpenUrlA(session, url, null(), 0, FROM_CACHE | RELOAD, 0),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let conn = InternetConnectA(
                session,
                b"cache-test.invalid\0".as_ptr(),
                80,
                null(),
                null(),
                3,
                0,
                0,
            );
            let request = HttpOpenRequestA(conn, null(), null(), null(), null(), null(), 0, 0);
            assert_ne!(request, 0);
            let mut bytes = [0xa5u8; 8];
            let count = bytes.as_mut_ptr().add(1).cast::<u32>();
            count.write_unaligned(4);
            let original = bytes;
            assert_eq!(
                InternetQueryOptionA(request, 23, bytes.as_mut_ptr(), count),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(bytes, original);
            let mut name = [0x5au8; 16];
            assert_eq!(
                InternetQueryOptionA(request, 33, name.as_mut_ptr(), count),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INTERNET_ITEM_NOT_FOUND);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(name, [0x5a; 16]);
            count.write_unaligned(4);
            assert_eq!(
                InternetQueryOptionA(request, 23, name.as_mut_ptr().add(1), count),
                TRUE
            );
            assert_eq!(
                std::ptr::read_unaligned(name.as_ptr().add(1).cast::<u32>()),
                0
            );
            assert_eq!(count.read_unaligned(), 4);
            assert_eq!(
                (bytes[0], bytes[5], name[0], name[5]),
                (0xa5, 0xa5, 0x5a, 0x5a)
            );
            assert_eq!(
                super::super::request_cache_file(request).err(),
                Some(err::ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(
                super::super::request_cache_file(conn).err(),
                Some(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE)
            );
            assert_eq!(InternetCloseHandle(session), TRUE);
            assert_eq!(
                super::super::request_cache_file(request).err(),
                Some(ERROR_INVALID_HANDLE)
            );
        }
    }
}
