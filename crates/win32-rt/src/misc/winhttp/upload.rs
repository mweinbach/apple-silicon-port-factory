//! Synchronous WinINet request bodies. ABI and header-length behavior from
//! Wine 12.0-rc2 include/wininet.h, dlls/wininet/http.c and tests/http.c,
//! LGPL-2.1-or-later. Copyright 1999 Corel, 2002 CodeWeavers and TransGaming,
//! 2004 Mike McCormack, 2005 Aric Stewart, 2006 Robert Shearman, 2011 Jacek
//! Caban (CodeWeavers). See also the Microsoft WinINet documentation for
//! INTERNET_BUFFERS, HttpSendRequestEx and HttpEndRequest.
//!
//! As in WinHttpSendRequest, the synchronous client buffers the request and
//! dispatches through its normal HTTP transport only on completion. It cannot
//! promise an asynchronous operation or transfer-encoded streaming.

use super::http::MAX_HEADER_BYTES;
use super::state::{
    self, RequestState, ERROR_INVALID_PARAMETER, ERROR_WINHTTP_INCORRECT_HANDLE_STATE,
    ERROR_WINHTTP_INCORRECT_HANDLE_TYPE, ERROR_WINHTTP_INVALID_HEADER,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::types::{err, BOOL, FALSE};
use std::mem::{offset_of, size_of};
use std::ptr::null;

const MAX_UPLOAD_BYTES: u32 = 64 * 1024 * 1024;
const INTERNET_FLAG_FROM_CACHE: u32 = 0x0100_0000;
const INTERNET_FLAG_ASYNC: u32 = 0x1000_0000;

#[repr(C)]
#[derive(Clone, Copy)]
struct Buffers {
    size: u32,
    next: *const Buffers,
    headers: *const u8,
    header_len: u32,
    header_total: u32,
    body: *const u8,
    length: u32,
    total: u32,
    offset_low: u32,
    offset_high: u32,
}

const _: () = {
    assert!(size_of::<Buffers>() == 56);
    assert!(offset_of!(Buffers, headers) == 16);
    assert!(offset_of!(Buffers, body) == 32);
    assert!(offset_of!(Buffers, total) == 44);
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Idle,
    Writing(u32),
    Sending,
    Finished,
}

impl Phase {
    pub(super) fn busy(self) -> bool {
        matches!(self, Self::Writing(_) | Self::Sending)
    }
}

fn readable(p: *const u8, len: usize) -> Result<(), u32> {
    if len > 0 && (p.is_null() || inaccessible(p as usize, len, false).is_some()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn header_text(input: Buffers, wide: bool) -> Result<Option<String>, u32> {
    let p = input.headers;
    if p.is_null() {
        return if input.header_len == 0 {
            Ok(None)
        } else {
            Err(ERROR_INVALID_PARAMETER)
        };
    }

    // Wine's test_header_length distinguishes A (invalid nonempty header
    // with zero length) from W (zero requests a terminated string).
    let width = if wide { 2 } else { 1 };
    let n = input.header_len as usize;
    let raw = if input.header_len == u32::MAX || n == 0 {
        if wide {
            read_terminated_bytes::<2>(p as usize, MAX_HEADER_BYTES + 1)
        } else {
            read_terminated_bytes::<1>(p as usize, if n == 0 { 1 } else { MAX_HEADER_BYTES + 1 })
        }
        .map_err(|_| ERROR_INVALID_PARAMETER)?
    } else {
        if n > MAX_HEADER_BYTES {
            return Err(ERROR_WINHTTP_INVALID_HEADER);
        }
        readable(p, n * width)?;
        std::slice::from_raw_parts(p, n * width).to_vec()
    };
    // A headers are ISO-8859-1. The shared transport serializes UTF-8.
    // Restrict their intersection to ASCII to avoid changing octets.
    if !raw.is_ascii() || (wide && raw.chunks_exact(2).any(|pair| pair[1] != 0)) {
        log::warn!("wininet HttpSendRequestEx cannot serialize non-ASCII headers");
        return Err(err::ERROR_NO_UNICODE_TRANSLATION);
    }
    let mut text = raw
        .into_iter()
        .step_by(width)
        .map(char::from)
        .collect::<String>();
    if text.ends_with('\0') {
        text.pop();
    }
    if text.contains('\0') {
        return Err(ERROR_WINHTTP_INVALID_HEADER);
    }
    Ok(Some(text))
}

fn fail(status: u32) -> BOOL {
    crate::teb::set_last_error(status);
    FALSE
}

// Winineti.h declares LPINTERNET_BUFFERSA/W as input. A synchronous body
// write consumes a single buffer and leaves both it and its context intact.
unsafe fn write_ex(request: usize, input: *const u8, flags: u32) -> BOOL {
    if readable(input, size_of::<Buffers>()).is_err() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let b = input.cast::<Buffers>().read_unaligned();
    if b.size as usize != size_of::<Buffers>() || flags & !0x0d != 0 || flags & 5 == 5 {
        return fail(ERROR_INVALID_PARAMETER);
    }
    if flags & 1 != 0 || !b.next.is_null() || !b.headers.is_null()
        || b.header_len != 0 || b.header_total != 0 || b.offset_low != 0 || b.offset_high != 0
    {
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    if b.length > MAX_UPLOAD_BYTES || readable(b.body, b.length as usize).is_err() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let mut written = 0;
    super::InternetWriteFile(request, b.body, b.length, &mut written)
}

pub unsafe extern "win64" fn InternetWriteFileExA(
    request: usize, input: *const u8, flags: u32, _context: usize,
) -> BOOL {
    write_ex(request, input, flags)
}

pub unsafe extern "win64" fn InternetWriteFileExW(
    request: usize, input: *const u8, flags: u32, _context: usize,
) -> BOOL {
    write_ex(request, input, flags)
}

unsafe fn begin(
    request: usize,
    input: *const u8,
    output: *mut u8,
    flags: u32,
    context: usize,
    wide: bool,
) -> BOOL {
    if !output.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    if flags != 0 {
        log::warn!("wininet HttpSendRequestEx unsupported flags={flags:#x}");
        return fail(ERROR_INVALID_PARAMETER);
    }
    if input.is_null() {
        return state::stage_request(request, None, null(), 0, 0, context, true);
    }
    if readable(input, size_of::<Buffers>()).is_err() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let b = input.cast::<Buffers>().read_unaligned();
    if b.size as usize != size_of::<Buffers>()
        || b.length > b.total
        || b.offset_low != 0
        || b.offset_high != 0
    {
        return fail(ERROR_INVALID_PARAMETER);
    }
    if !b.next.is_null() || b.header_total > b.header_len {
        log::warn!("wininet HttpSendRequestEx does not support chained or partial headers");
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    if b.total > MAX_UPLOAD_BYTES {
        log::warn!("wininet buffered upload exceeds {MAX_UPLOAD_BYTES} bytes");
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    if let Err(status) = readable(b.body, b.length as usize) {
        return fail(status);
    }
    let headers = match header_text(b, wide) {
        Ok(value) => value,
        Err(status) => return fail(status),
    };
    state::stage_request(request, headers, b.body, b.length, b.total, context, true)
}

pub(super) fn validate(
    req: &RequestState,
    headers: &[(String, String)],
    total: u32,
) -> Result<(), u32> {
    if !req.callback.wininet() {
        return Err(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE);
    }
    if req.open_flags & (INTERNET_FLAG_FROM_CACHE | INTERNET_FLAG_ASYNC) != 0
        || req.security_flags != 0
    {
        log::warn!("wininet extended uploads require synchronous default transport policy");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let mut length = false;
    for (name, value) in req.headers.iter().chain(headers) {
        if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_\x60|~".contains(&b))
            || !value
                .bytes()
                .all(|b| b == b'\t' || (0x20..=0x7e).contains(&b))
        {
            return Err(ERROR_WINHTTP_INVALID_HEADER);
        }
        if name.eq_ignore_ascii_case("Transfer-Encoding") || name.eq_ignore_ascii_case("Trailer") {
            log::warn!("wininet extended uploads require a fixed body length");
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        if name.eq_ignore_ascii_case("Content-Length") {
            if length || !value.bytes().all(|b| b.is_ascii_digit()) || value.parse() != Ok(total) {
                return Err(ERROR_WINHTTP_INVALID_HEADER);
            }
            length = true;
        }
    }
    Ok(())
}

pub(super) fn check_write(
    req: &mut RequestState,
    data: *const u8,
    bytes: u32,
    written: *mut u32,
) -> Result<(), u32> {
    let Phase::Writing(total) = req.upload else {
        return Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
    };
    if bytes as usize > (total as usize).saturating_sub(req.request_body.len())
        || written.is_null()
        || inaccessible(written as usize, size_of::<u32>(), true).is_some()
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    readable(data, bytes as usize)?;
    req.request_body
        .try_reserve(bytes as usize)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)
}

pub(super) fn finish(req: &mut RequestState) -> Result<(), u32> {
    if !req.callback.wininet() {
        return Err(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE);
    }
    let Phase::Writing(total) = req.upload else {
        return Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
    };
    if req.request_body.len() != total as usize {
        return Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
    }
    // A policy or header option may have been set since the initial call.
    validate(req, &req.send_headers, total)?;
    req.upload = Phase::Sending;
    Ok(())
}

pub unsafe extern "win64" fn HttpSendRequestExA(
    request: usize,
    input: *const u8,
    output: *mut u8,
    flags: u32,
    context: usize,
) -> BOOL {
    begin(request, input, output, flags, context, false)
}

pub unsafe extern "win64" fn HttpSendRequestExW(
    request: usize,
    input: *const u8,
    output: *mut u8,
    flags: u32,
    context: usize,
) -> BOOL {
    begin(request, input, output, flags, context, true)
}

pub unsafe extern "win64" fn HttpEndRequestW(
    request: usize,
    output: *mut u8,
    flags: u32,
    context: usize,
) -> BOOL {
    if !output.is_null() || flags != 0 || context != 0 {
        return fail(ERROR_INVALID_PARAMETER);
    }
    state::receive_with(request, true, super::http::execute_http_request)
}

pub unsafe extern "win64" fn HttpEndRequestA(
    request: usize,
    output: *mut u8,
    flags: u32,
    context: usize,
) -> BOOL {
    HttpEndRequestW(request, output, flags, context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::winhttp::{
        HttpOpenRequestA, InternetCloseHandle, InternetConnectA, InternetOpenA, InternetReadFile,
        InternetWriteFile,
    };
    use crate::types::TRUE;
    use std::ptr::null_mut;

    fn request(flags: u32) -> (usize, usize) {
        unsafe {
            let session = InternetOpenA(null(), 1, null(), null(), 0);
            let connect = InternetConnectA(
                session,
                b"example.invalid\0".as_ptr(),
                80,
                null(),
                null(),
                3,
                0,
                0,
            );
            let request = HttpOpenRequestA(
                connect,
                b"POST\0".as_ptr(),
                b"/resource\0".as_ptr(),
                null(),
                null(),
                null(),
                flags,
                0,
            );
            assert_ne!(request, 0);
            (session, request)
        }
    }

    fn empty() -> Buffers {
        Buffers {
            size: size_of::<Buffers>() as u32,
            next: null(),
            headers: null(),
            header_len: 0,
            header_total: 0,
            body: null(),
            length: 0,
            total: 0,
            offset_low: 0,
            offset_high: 0,
        }
    }

    fn assert_error(result: BOOL, code: u32) {
        assert_eq!(result, FALSE);
        assert_eq!(crate::teb::last_error(), code);
    }

    fn no_dispatch(
        _: super::super::http::RequestSnapshot,
    ) -> Result<(state::HttpResponse, String), u32> {
        panic!("incomplete or duplicate upload dispatched")
    }

    #[test]
    fn staged_wininet_exports_are_typed_and_validate_reserved_arguments() {
        type Send = unsafe extern "win64" fn(usize, *const u8, *mut u8, u32, usize) -> BOOL;
        type End = unsafe extern "win64" fn(usize, *mut u8, u32, usize) -> BOOL;
        let send: [(&str, Send); 2] = [
            ("HttpSendRequestExA", HttpSendRequestExA),
            ("HttpSendRequestExW", HttpSendRequestExW),
        ];
        let end: [(&str, End); 2] = [
            ("HttpEndRequestA", HttpEndRequestA),
            ("HttpEndRequestW", HttpEndRequestW),
        ];
        unsafe {
            for (name, func) in send {
                assert_eq!(crate::lookup("wininet.dll", name), Some(func as *const ()));
                assert_error(
                    func(0, null(), null_mut(), 0, 0),
                    ERROR_WINHTTP_INCORRECT_HANDLE_TYPE,
                );
                assert_error(func(0, null(), null_mut(), 1, 0), ERROR_INVALID_PARAMETER);
                assert_error(
                    func(0, 1usize as *const u8, null_mut(), 0, 0),
                    ERROR_INVALID_PARAMETER,
                );
            }
            for (name, func) in end {
                assert_eq!(crate::lookup("wininet.dll", name), Some(func as *const ()));
                assert_error(func(0, 1usize as *mut u8, 0, 0), ERROR_INVALID_PARAMETER);
                assert_error(func(0, null_mut(), 0, 1), ERROR_INVALID_PARAMETER);
                assert_error(
                    func(0, null_mut(), 0, 0),
                    ERROR_WINHTTP_INCORRECT_HANDLE_TYPE,
                );
            }
        }
    }

    #[test]
    fn write_file_ex_checks_unaligned_input_and_upload_boundaries() {
        let (session, request) = request(0);
        let mut storage = [0u8; 57];
        unsafe {
            let p = storage.as_mut_ptr().add(1);
            p.cast::<Buffers>().write_unaligned(Buffers { total: 4, ..empty() });
            assert_eq!(HttpSendRequestExA(request, p, null_mut(), 0, 0), TRUE);
            p.cast::<Buffers>().write_unaligned(Buffers {
                body: b"ab".as_ptr(),
                length: 2,
                ..empty()
            });
            assert_error(InternetWriteFileExA(request, p, 1, 0), err::ERROR_NOT_SUPPORTED);
            assert_eq!(InternetWriteFileExA(request, p, 0, 0), TRUE);
            assert_eq!(InternetWriteFileExW(request, p, 4, 0), TRUE);
            assert_error(InternetWriteFileExA(request, p, 0, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(p.cast::<Buffers>().read_unaligned().length, 2);
            state::HANDLES.with(request, |h| {
                let state::WinHttpHandle::Request(req) = h else { panic!("request expected") };
                assert_eq!(req.request_body, b"abab");
            }).unwrap();
            assert_eq!(InternetCloseHandle(session), TRUE);
        }
    }

    #[test]
    fn fixed_upload_owns_inputs_waits_for_all_bytes_and_publishes_one_response() {
        let (session, request) = request(0);
        let mut storage = [0u8; 57];
        let mut header = *b"X-Upload: yes\r\nContent-Length: 6\r\n";
        let mut body = [0, 1, 2];
        unsafe {
            let p = storage.as_mut_ptr().add(1);
            p.cast::<Buffers>().write_unaligned(Buffers {
                headers: header.as_ptr(),
                header_len: header.len() as u32,
                body: body.as_ptr(),
                length: 3,
                total: 6,
                ..empty()
            });
            assert_eq!(HttpSendRequestExA(request, p, null_mut(), 0, 0x1234), TRUE);
            body.fill(9);
            header.fill(b'z');
            assert_error(
                HttpSendRequestExW(request, null(), null_mut(), 0, 0),
                ERROR_WINHTTP_INCORRECT_HANDLE_STATE,
            );
            assert_error(
                state::receive_with(request, true, no_dispatch),
                ERROR_WINHTTP_INCORRECT_HANDLE_STATE,
            );
            assert_error(
                state::receive_with(request, false, no_dispatch),
                ERROR_WINHTTP_INCORRECT_HANDLE_STATE,
            );

            let mut written = [0x5au8; 6];
            let count = written.as_mut_ptr().add(1).cast::<u32>();
            let tail = [3, 4, 5, 6];
            assert_error(
                InternetWriteFile(request, tail.as_ptr(), 4, count),
                ERROR_INVALID_PARAMETER,
            );
            assert_error(
                InternetWriteFile(request, 1usize as *const u8, 3, count),
                ERROR_INVALID_PARAMETER,
            );
            assert_eq!(written, [0x5a; 6]);
            assert_eq!(InternetWriteFile(request, tail.as_ptr(), 3, count), TRUE);
            assert_eq!(written, [0x5a, 3, 0, 0, 0, 0x5a]);

            let sent = state::receive_with(request, true, |snapshot| {
                assert_eq!(snapshot.verb, "POST");
                assert_eq!(snapshot.path, "/resource");
                assert_eq!(snapshot.body, [0, 1, 2, 3, 4, 5]);
                assert!(snapshot
                    .headers
                    .iter()
                    .any(|(k, v)| k == "X-Upload" && v == "yes"));
                // A dispatch callback can reenter. It must see a busy request.
                assert_error(
                    state::receive_with(request, true, no_dispatch),
                    ERROR_WINHTTP_INCORRECT_HANDLE_STATE,
                );
                assert_error(
                    InternetWriteFile(request, tail.as_ptr(), 1, count),
                    ERROR_WINHTTP_INCORRECT_HANDLE_STATE,
                );
                Ok((
                    state::HttpResponse {
                        peer_certificates: None,
                        version: "HTTP/1.1".into(),
                        status_code: 201,
                        status_text: "Created".into(),
                        headers: Vec::new(),
                        body: b"created".to_vec(),
                        read_pos: 0,
                    },
                    "http://example.invalid/resource".into(),
                ))
            });
            assert_eq!(sent, TRUE);
            assert_error(
                state::receive_with(request, true, no_dispatch),
                ERROR_WINHTTP_INCORRECT_HANDLE_STATE,
            );
            let mut received = [0u8; 7];
            assert_eq!(
                InternetReadFile(request, received.as_mut_ptr(), 7, count),
                TRUE
            );
            assert_eq!(received, *b"created");
            assert_eq!(count.read_unaligned(), 7);
            assert_eq!(InternetCloseHandle(session), TRUE);
        }
    }

    #[test]
    fn reject_partial_or_ambiguous_headers_and_keep_an_incomplete_upload_retryable() {
        let (session, handle) = request(0);
        let send = |b: Buffers| unsafe {
            HttpSendRequestExA(handle, std::ptr::addr_of!(b).cast(), null_mut(), 0, 0)
        };
        assert_error(
            send(Buffers {
                size: 55,
                ..empty()
            }),
            ERROR_INVALID_PARAMETER,
        );
        assert_error(
            send(Buffers {
                length: 3,
                total: 2,
                ..empty()
            }),
            ERROR_INVALID_PARAMETER,
        );
        assert_error(
            send(Buffers {
                length: 1,
                total: 1,
                ..empty()
            }),
            ERROR_INVALID_PARAMETER,
        );
        assert_error(
            send(Buffers {
                total: MAX_UPLOAD_BYTES + 1,
                ..empty()
            }),
            err::ERROR_NOT_ENOUGH_MEMORY,
        );
        assert_error(
            send(Buffers {
                next: &empty(),
                ..empty()
            }),
            err::ERROR_NOT_SUPPORTED,
        );
        assert_error(
            send(Buffers {
                headers: b"X-No-Length: a\0".as_ptr(),
                ..empty()
            }),
            ERROR_INVALID_PARAMETER,
        );
        for (text, code) in [
            ("Content-Length: 1", ERROR_WINHTTP_INVALID_HEADER),
            (
                "Content-Length: 0\r\nContent-Length: 0",
                ERROR_WINHTTP_INVALID_HEADER,
            ),
            ("Transfer-Encoding: chunked", err::ERROR_NOT_SUPPORTED),
            ("Bad Header: data", ERROR_WINHTTP_INVALID_HEADER),
            ("X-Name: Ü", err::ERROR_NO_UNICODE_TRANSLATION),
        ] {
            assert_error(
                send(Buffers {
                    headers: text.as_ptr(),
                    header_len: text.len() as u32,
                    ..empty()
                }),
                code,
            );
        }
        unsafe {
            let wide: Vec<_> = "X-Header: wide\0".encode_utf16().collect();
            let mut raw = vec![0u8; 1 + 2 * wide.len()];
            for (i, word) in wide.into_iter().enumerate() {
                raw.as_mut_ptr()
                    .add(1 + i * 2)
                    .cast::<u16>()
                    .write_unaligned(word);
            }
            let b = Buffers {
                headers: raw.as_ptr().add(1),
                ..empty()
            };
            assert_eq!(
                HttpSendRequestExW(handle, std::ptr::addr_of!(b).cast(), null_mut(), 0, 0),
                TRUE
            );
            assert_error(
                state::receive_with(handle, true, |snapshot| {
                    assert!(snapshot.body.is_empty());
                    assert!(snapshot
                        .headers
                        .iter()
                        .any(|(k, v)| k == "X-Header" && v == "wide"));
                    Err(state::ERROR_WINHTTP_CANNOT_CONNECT)
                }),
                state::ERROR_WINHTTP_CANNOT_CONNECT,
            );
            assert_error(
                state::receive_with(handle, true, no_dispatch),
                ERROR_WINHTTP_INCORRECT_HANDLE_STATE,
            );
            assert_eq!(send(empty()), TRUE);
            assert_eq!(InternetCloseHandle(session), TRUE);
            let (session, asynchronous) = request(INTERNET_FLAG_ASYNC);
            assert_error(
                HttpSendRequestExW(asynchronous, null(), null_mut(), 0, 0),
                err::ERROR_NOT_SUPPORTED,
            );
            assert_eq!(InternetCloseHandle(session), TRUE);
        }
    }
}
