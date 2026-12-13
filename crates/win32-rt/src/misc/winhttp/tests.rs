mod dav;
mod service;
mod socket;

use super::state::{
    find_header, ERROR_INSUFFICIENT_BUFFER, ERROR_WINHTTP_AUTODETECTION_FAILED,
    ERROR_WINHTTP_CANNOT_CONNECT, ERROR_WINHTTP_HEADER_NOT_FOUND,
    ERROR_WINHTTP_UNRECOGNIZED_SCHEME, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_ADDREQ_FLAG_COALESCE_WITH_COMMA, WINHTTP_ADDREQ_FLAG_REPLACE,
    WINHTTP_HANDLE_TYPE_REQUEST, WINHTTP_OPTION_HANDLE_TYPE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_OPTION_URL, WINHTTP_QUERY_CUSTOM,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_RAW_HEADERS, WINHTTP_QUERY_RAW_HEADERS_CRLF,
    WINHTTP_QUERY_STATUS_CODE, WINHTTP_QUERY_STATUS_TEXT, WINHTTP_SCHEME_HTTP,
    WINHTTP_SCHEME_HTTPS,
};
use super::*;
use crate::net_tls::{find_header_end, parse_content_length};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{LazyLock, RwLock};
use std::time::Duration;

/// Coordinates tests that read vs temporarily mutate `PORT_OFFLINE`.
static OFFLINE_ENV_LOCK: LazyLock<RwLock<()>> = LazyLock::new(|| RwLock::new(()));

struct OfflineGuard {
    prev: Option<String>,
}

impl OfflineGuard {
    fn set(val: &str) -> Self {
        let prev = std::env::var("PORT_OFFLINE").ok();
        std::env::set_var("PORT_OFFLINE", val);
        Self { prev }
    }
}

impl Drop for OfflineGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("PORT_OFFLINE", v),
            None => std::env::remove_var("PORT_OFFLINE"),
        }
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_http_request(stream: &mut TcpStream) -> (String, Vec<(String, String)>, Vec<u8>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut data = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        if let Some((end, sep)) = find_header_end(&data) {
            break (end, sep);
        }
        let n = stream.read(&mut tmp).expect("read request headers");
        assert!(n > 0, "unexpected EOF before HTTP request headers");
        data.extend_from_slice(&tmp[..n]);
    };
    let header_text = String::from_utf8_lossy(&data[..header_end.0]).into_owned();
    let mut lines = header_text.split('\n');
    let req_line = lines.next().unwrap_or("").trim_end_matches('\r').to_string();
    let mut headers = Vec::new();
    for l in lines {
        let l = l.trim_end_matches('\r');
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let content_len = parse_content_length(&headers).unwrap_or(0);
    let mut body = data[header_end.0 + header_end.1..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp).expect("read request body");
        assert!(n > 0, "unexpected EOF reading request body");
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);
    (req_line, headers, body)
}

unsafe fn query_header_wide(req: usize, info_level: u32, custom: Option<&str>) -> String {
    let custom_w = custom.map(wide_z);
    let name_ptr = custom_w
        .as_ref()
        .map_or(std::ptr::null(), |v| v.as_ptr());
    let mut needed: u32 = 0;
    let ok = WinHttpQueryHeaders(
        req,
        info_level,
        name_ptr,
        std::ptr::null_mut(),
        &mut needed,
        std::ptr::null_mut(),
    );
    assert_eq!(ok, FALSE);
    assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
    assert!(needed >= 2);
    let mut buf = vec![0u8; needed as usize];
    let mut len = needed;
    let ok2 = WinHttpQueryHeaders(
        req,
        info_level,
        name_ptr,
        buf.as_mut_ptr(),
        &mut len,
        std::ptr::null_mut(),
    );
    assert_eq!(ok2, TRUE);
    let units: Vec<u16> = buf[..len as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

unsafe fn read_all_body(req: usize, chunk_size: u32) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut avail: u32 = 0;
        assert_eq!(WinHttpQueryDataAvailable(req, &mut avail), TRUE);
        if avail == 0 {
            let mut tmp = [0u8; 16];
            let mut got: u32 = 99;
            assert_eq!(WinHttpReadData(req, tmp.as_mut_ptr(), 16, &mut got), TRUE);
            assert_eq!(got, 0);
            break;
        }
        let to_read = avail.min(chunk_size);
        let mut buf = vec![0u8; to_read as usize];
        let mut got: u32 = 0;
        assert_eq!(WinHttpReadData(req, buf.as_mut_ptr(), to_read, &mut got), TRUE);
        assert!(got > 0);
        out.extend_from_slice(&buf[..got as usize]);
    }
    out
}

#[test]
fn http_get_content_length_headers_and_options() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let body_payload = b"Hello from WinHTTP HTTP/1.1!";
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (req_line, headers, body) = read_http_request(&mut stream);
        assert_eq!(req_line, "GET /api/status?v=2 HTTP/1.1");
        assert!(body.is_empty());
        assert_eq!(find_header(&headers, "User-Agent"), Some("WinHttpTest/1.0"));
        assert_eq!(find_header(&headers, "X-Test"), Some("updated"));
        assert_eq!(find_header(&headers, "X-List"), Some("alpha, beta"));
        assert_eq!(find_header(&headers, "X-Extra"), Some("send-hdr"));
        let resp = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             Content-Length: {}\r\n\
             X-Server-Tag: native-rust\r\n\
             Connection: close\r\n\r\n",
            body_payload.len()
        );
        stream.write_all(resp.as_bytes()).unwrap();
        stream.write_all(body_payload).unwrap();
    });

    unsafe {
        let ua = wide_z("WinHttpTest/1.0");
        let session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        assert_ne!(session, 0);
        assert_eq!(WinHttpSetTimeouts(session, 2000, 5000, 5000, 5000), TRUE);

        let host = wide_z("127.0.0.1");
        let conn = WinHttpConnect(session, host.as_ptr(), port, 0);
        assert_ne!(conn, 0);

        let verb = wide_z("GET");
        let path = wide_z("/api/status?v=2");
        let req = WinHttpOpenRequest(
            conn,
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        assert_ne!(req, 0);

        let h1 = wide_z("X-Test: initial\r\nX-List: alpha");
        assert_eq!(
            WinHttpAddRequestHeaders(req, h1.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD),
            TRUE
        );
        let h2 = wide_z("X-Test: updated");
        assert_eq!(
            WinHttpAddRequestHeaders(req, h2.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_REPLACE),
            TRUE
        );
        let h3 = wide_z("X-List: beta");
        assert_eq!(
            WinHttpAddRequestHeaders(
                req,
                h3.as_ptr(),
                u32::MAX,
                WINHTTP_ADDREQ_FLAG_COALESCE_WITH_COMMA,
            ),
            TRUE
        );

        let extra = wide_z("X-Extra: send-hdr");
        assert_eq!(
            WinHttpSendRequest(req, extra.as_ptr(), u32::MAX, std::ptr::null(), 0, 0, 0x1234),
            TRUE
        );
        assert_eq!(WinHttpReceiveResponse(req, std::ptr::null_mut()), TRUE);

        // Status code as DWORD
        let mut status_num: u32 = 0;
        let mut status_len: u32 = 4;
        assert_eq!(
            WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut status_num as *mut u32 as *mut u8,
                &mut status_len,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(status_num, 200);

        // Content-Length as DWORD
        let mut cl_num: u32 = 0;
        let mut cl_len: u32 = 4;
        assert_eq!(
            WinHttpQueryHeaders(
                req,
                5 | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut cl_num as *mut u32 as *mut u8,
                &mut cl_len,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(cl_num as usize, body_payload.len());

        // String queries (all exercise ERROR_INSUFFICIENT_BUFFER probe first)
        assert_eq!(query_header_wide(req, WINHTTP_QUERY_STATUS_CODE, None), "200");
        assert_eq!(query_header_wide(req, WINHTTP_QUERY_STATUS_TEXT, None), "OK");
        assert_eq!(
            query_header_wide(req, 1, None),
            "text/plain; charset=utf-8"
        );
        assert_eq!(
            query_header_wide(req, WINHTTP_QUERY_CUSTOM, Some("X-Server-Tag")),
            "native-rust"
        );
        let raw_crlf = query_header_wide(req, WINHTTP_QUERY_RAW_HEADERS_CRLF, None);
        assert!(raw_crlf.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(raw_crlf.contains("X-Server-Tag: native-rust\r\n"));
        assert!(raw_crlf.ends_with("\r\n\r\n"));

        let raw_nul = query_header_wide(req, WINHTTP_QUERY_RAW_HEADERS, None);
        assert!(raw_nul.starts_with("HTTP/1.1 200 OK\0"));
        assert!(raw_nul.contains("X-Server-Tag: native-rust\0"));

        // Query options
        let mut handle_ty: u32 = 0;
        let mut opt_len: u32 = 4;
        assert_eq!(
            WinHttpQueryOption(
                req,
                WINHTTP_OPTION_HANDLE_TYPE,
                &mut handle_ty as *mut u32 as *mut u8,
                &mut opt_len,
            ),
            TRUE
        );
        assert_eq!(handle_ty, WINHTTP_HANDLE_TYPE_REQUEST);

        let mut url_bytes: u32 = 0;
        assert_eq!(
            WinHttpQueryOption(req, WINHTTP_OPTION_URL, std::ptr::null_mut(), &mut url_bytes),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
        let mut url_buf = vec![0u8; url_bytes as usize];
        assert_eq!(
            WinHttpQueryOption(req, WINHTTP_OPTION_URL, url_buf.as_mut_ptr(), &mut url_bytes),
            TRUE
        );
        let url_units: Vec<u16> = url_buf[..url_bytes as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(
            String::from_utf16_lossy(&url_units),
            format!("http://127.0.0.1:{port}/api/status?v=2")
        );

        // Stream body in small 7-byte slices
        let received = read_all_body(req, 7);
        assert_eq!(received, body_payload);

        assert_eq!(WinHttpCloseHandle(req), TRUE);
        assert_eq!(WinHttpCloseHandle(conn), TRUE);
        assert_eq!(WinHttpCloseHandle(session), TRUE);
        assert_eq!(WinHttpCloseHandle(session), FALSE);
    }

    server.join().unwrap();
}

#[test]
fn http_chunked_transfer_decoding() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_http_request(&mut stream);
        let resp = concat!(
            "HTTP/1.1 200 OK\r\n",
            "Transfer-Encoding: chunked\r\n",
            "Content-Type: text/plain\r\n",
            "\r\n",
            "5;ext=1\r\nHello\r\n",
            "2\r\n, \r\n",
            "6\r\nWorld!\r\n",
            "0\r\n",
            "X-Trailer: ignored\r\n",
            "\r\n",
        );
        stream.write_all(resp.as_bytes()).unwrap();
    });

    unsafe {
        let session = WinHttpOpen(std::ptr::null(), WINHTTP_ACCESS_TYPE_NO_PROXY, std::ptr::null(), std::ptr::null(), 0);
        let host = wide_z("127.0.0.1");
        let conn = WinHttpConnect(session, host.as_ptr(), port, 0);
        let path = wide_z("/chunked");
        let req = WinHttpOpenRequest(conn, std::ptr::null(), path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0);
        assert_eq!(WinHttpSendRequest(req, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0), TRUE);
        assert_eq!(WinHttpReceiveResponse(req, std::ptr::null_mut()), TRUE);

        // Content-Length header was not sent on chunked response.
        let mut cl: u32 = 0;
        let mut cl_len: u32 = 4;
        assert_eq!(
            WinHttpQueryHeaders(req, 5 | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(), &mut cl as *mut u32 as *mut u8, &mut cl_len, std::ptr::null_mut()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_HEADER_NOT_FOUND);

        let body = read_all_body(req, 64);
        assert_eq!(body, b"Hello, World!");

        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);
    }

    server.join().unwrap();
}

#[test]
fn http_redirect_302_follow_and_disable() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = std::thread::spawn(move || {
        // Serve 3 connections: 1st redirects -> 2nd final; 3rd redirects (client disables redirects).
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let (req_line, _, _) = read_http_request(&mut stream);
            if req_line.starts_with("GET /start ") {
                let resp = "HTTP/1.1 302 Found\r\nLocation: /final?done=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                stream.write_all(resp.as_bytes()).unwrap();
            } else if req_line.starts_with("GET /final?done=1 ") {
                let body = b"redirected-ok";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
                stream.write_all(body).unwrap();
            } else {
                panic!("unexpected request line: {req_line}");
            }
        }
    });

    unsafe {
        let session = WinHttpOpen(std::ptr::null(), WINHTTP_ACCESS_TYPE_NO_PROXY, std::ptr::null(), std::ptr::null(), 0);
        let host = wide_z("127.0.0.1");
        let conn = WinHttpConnect(session, host.as_ptr(), port, 0);
        let start_path = wide_z("/start");

        // Case 1: automatic redirect enabled (default)
        let req1 = WinHttpOpenRequest(conn, std::ptr::null(), start_path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0);
        assert_eq!(WinHttpSendRequest(req1, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0), TRUE);
        assert_eq!(WinHttpReceiveResponse(req1, std::ptr::null_mut()), TRUE);
        assert_eq!(query_header_wide(req1, WINHTTP_QUERY_STATUS_CODE, None), "200");
        assert_eq!(read_all_body(req1, 64), b"redirected-ok");
        let mut ulen = 0u32;
        WinHttpQueryOption(req1, WINHTTP_OPTION_URL, std::ptr::null_mut(), &mut ulen);
        let mut ubuf = vec![0u8; ulen as usize];
        assert_eq!(WinHttpQueryOption(req1, WINHTTP_OPTION_URL, ubuf.as_mut_ptr(), &mut ulen), TRUE);
        let u16s: Vec<u16> = ubuf[..ulen as usize].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert!(String::from_utf16_lossy(&u16s).ends_with("/final?done=1"));
        WinHttpCloseHandle(req1);

        // Case 2: redirects disabled via WINHTTP_OPTION_REDIRECT_POLICY_NEVER
        let req2 = WinHttpOpenRequest(conn, std::ptr::null(), start_path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0);
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        assert_eq!(
            WinHttpSetOption(req2, WINHTTP_OPTION_REDIRECT_POLICY, &policy as *const u32 as *const u8, 4),
            TRUE
        );
        assert_eq!(WinHttpSendRequest(req2, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0), TRUE);
        assert_eq!(WinHttpReceiveResponse(req2, std::ptr::null_mut()), TRUE);
        assert_eq!(query_header_wide(req2, WINHTTP_QUERY_STATUS_CODE, None), "302");
        assert_eq!(query_header_wide(req2, 33, None), "/final?done=1");
        WinHttpCloseHandle(req2);

        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);
    }

    server.join().unwrap();
}

#[test]
fn http_post_body_echo_with_write_data() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (req_line, headers, body) = read_http_request(&mut stream);
        assert_eq!(req_line, "POST /echo HTTP/1.1");
        assert_eq!(find_header(&headers, "Content-Type"), Some("application/octet-stream"));
        let resp = format!(
            "HTTP/1.1 200 OK\r\nX-Method: POST\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(resp.as_bytes()).unwrap();
        stream.write_all(&body).unwrap();
    });

    unsafe {
        let session = WinHttpOpen(std::ptr::null(), WINHTTP_ACCESS_TYPE_NO_PROXY, std::ptr::null(), std::ptr::null(), 0);
        let host = wide_z("127.0.0.1");
        let conn = WinHttpConnect(session, host.as_ptr(), port, 0);
        let verb = wide_z("POST");
        let path = wide_z("/echo");
        let req = WinHttpOpenRequest(conn, verb.as_ptr(), path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0);

        let ct = wide_z("Content-Type: application/octet-stream");
        let part1 = b"first-part:";
        let part2 = b"second-streamed-part";
        let total = (part1.len() + part2.len()) as u32;
        assert_eq!(
            WinHttpSendRequest(
                req,
                ct.as_ptr(),
                u32::MAX,
                part1.as_ptr(),
                part1.len() as u32,
                total,
                0,
            ),
            TRUE
        );
        let mut written: u32 = 0;
        assert_eq!(
            WinHttpWriteData(req, part2.as_ptr(), part2.len() as u32, &mut written),
            TRUE
        );
        assert_eq!(written as usize, part2.len());

        assert_eq!(WinHttpReceiveResponse(req, std::ptr::null_mut()), TRUE);
        assert_eq!(query_header_wide(req, WINHTTP_QUERY_CUSTOM, Some("X-Method")), "POST");
        let echoed = read_all_body(req, 128);
        assert_eq!(echoed, b"first-part:second-streamed-part");

        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);
    }

    server.join().unwrap();
}

#[test]
fn crack_and_create_url_modes() {
    unsafe {
        let url = wide_z("https://user:pass@api.example.com:8443/v1/items?page=2&sort=asc");
        let mut scheme = vec![0u16; 16];
        let mut host = vec![0u16; 64];
        let mut user = vec![0u16; 32];
        let mut pass = vec![0u16; 32];
        let mut path = vec![0u16; 64];
        let mut extra = vec![0u16; 64];

        let mut comps = URL_COMPONENTSW {
            dw_struct_size: std::mem::size_of::<URL_COMPONENTSW>() as u32,
            lpsz_scheme: scheme.as_mut_ptr(),
            dw_scheme_length: scheme.len() as u32,
            n_scheme: 0,
            lpsz_host_name: host.as_mut_ptr(),
            dw_host_name_length: host.len() as u32,
            n_port: 0,
            lpsz_user_name: user.as_mut_ptr(),
            dw_user_name_length: user.len() as u32,
            lpsz_password: pass.as_mut_ptr(),
            dw_password_length: pass.len() as u32,
            lpsz_url_path: path.as_mut_ptr(),
            dw_url_path_length: path.len() as u32,
            lpsz_extra_info: extra.as_mut_ptr(),
            dw_extra_info_length: extra.len() as u32,
        };
        assert_eq!(WinHttpCrackUrl(url.as_ptr(), 0, 0, &mut comps), TRUE);
        assert_eq!(comps.n_scheme, WINHTTP_SCHEME_HTTPS);
        assert_eq!(comps.n_port, 8443);
        assert_eq!(String::from_utf16_lossy(&scheme[..comps.dw_scheme_length as usize]), "https");
        assert_eq!(String::from_utf16_lossy(&host[..comps.dw_host_name_length as usize]), "api.example.com");
        assert_eq!(String::from_utf16_lossy(&user[..comps.dw_user_name_length as usize]), "user");
        assert_eq!(String::from_utf16_lossy(&pass[..comps.dw_password_length as usize]), "pass");
        assert_eq!(String::from_utf16_lossy(&path[..comps.dw_url_path_length as usize]), "/v1/items");
        assert_eq!(String::from_utf16_lossy(&extra[..comps.dw_extra_info_length as usize]), "?page=2&sort=asc");

        // Roundtrip through WinHttpCreateUrl (buffer probe + write)
        let mut out_len: u32 = 0;
        assert_eq!(WinHttpCreateUrl(&comps, 0, std::ptr::null_mut(), &mut out_len), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
        let mut out_buf = vec![0u16; out_len as usize];
        assert_eq!(WinHttpCreateUrl(&comps, 0, out_buf.as_mut_ptr(), &mut out_len), TRUE);
        assert_eq!(
            String::from_utf16_lossy(&out_buf[..out_len as usize]),
            "https://user:pass@api.example.com:8443/v1/items?page=2&sort=asc"
        );

        // In-place pointer mode with ExtraInfo omitted -> UrlPath includes query string
        let url2 = wide_z("http://example.com/a/b?k=v");
        let mut ip = URL_COMPONENTSW {
            dw_struct_size: std::mem::size_of::<URL_COMPONENTSW>() as u32,
            lpsz_scheme: std::ptr::null_mut(),
            dw_scheme_length: 0,
            n_scheme: 0,
            lpsz_host_name: std::ptr::null_mut(),
            dw_host_name_length: u32::MAX,
            n_port: 0,
            lpsz_user_name: std::ptr::null_mut(),
            dw_user_name_length: 0,
            lpsz_password: std::ptr::null_mut(),
            dw_password_length: 0,
            lpsz_url_path: std::ptr::null_mut(),
            dw_url_path_length: u32::MAX,
            lpsz_extra_info: std::ptr::null_mut(),
            dw_extra_info_length: 0,
        };
        assert_eq!(WinHttpCrackUrl(url2.as_ptr(), 0, 0, &mut ip), TRUE);
        assert_eq!(ip.n_scheme, WINHTTP_SCHEME_HTTP);
        assert_eq!(ip.n_port, 80);
        let host_slice = std::slice::from_raw_parts(ip.lpsz_host_name, ip.dw_host_name_length as usize);
        let path_slice = std::slice::from_raw_parts(ip.lpsz_url_path, ip.dw_url_path_length as usize);
        assert_eq!(String::from_utf16_lossy(host_slice), "example.com");
        assert_eq!(String::from_utf16_lossy(path_slice), "/a/b?k=v");

        // Unrecognized scheme
        let bad = wide_z("ftp://example.com/file");
        assert_eq!(WinHttpCrackUrl(bad.as_ptr(), 0, 0, &mut ip), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_UNRECOGNIZED_SCHEME);
    }
}

#[test]
fn crack_and_create_url_conformance_edge_cases() {
    use super::state::{ERROR_INVALID_PARAMETER, ERROR_WINHTTP_INVALID_URL, ICU_DECODE, ICU_ESCAPE};

    let empty_comp = || URL_COMPONENTSW {
        dw_struct_size: std::mem::size_of::<URL_COMPONENTSW>() as u32,
        lpsz_scheme: std::ptr::null_mut(),
        dw_scheme_length: u32::MAX,
        n_scheme: 0,
        lpsz_host_name: std::ptr::null_mut(),
        dw_host_name_length: u32::MAX,
        n_port: 0,
        lpsz_user_name: std::ptr::null_mut(),
        dw_user_name_length: u32::MAX,
        lpsz_password: std::ptr::null_mut(),
        dw_password_length: u32::MAX,
        lpsz_url_path: std::ptr::null_mut(),
        dw_url_path_length: u32::MAX,
        lpsz_extra_info: std::ptr::null_mut(),
        dw_extra_info_length: u32::MAX,
    };

    unsafe {
        // 1. Missing ':' yields UNRECOGNIZED_SCHEME; recognized scheme with bad separator yields INVALID_URL.
        for bad in ["", "http", "example.com"] {
            let mut uc = empty_comp();
            let w = wide_z(bad);
            assert_eq!(WinHttpCrackUrl(w.as_ptr(), 0, 0, &mut uc), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_UNRECOGNIZED_SCHEME, "url={bad:?}");
        }
        for bad in ["http:example.com", "http:/example.com", "http://"] {
            let mut uc = empty_comp();
            let w = wide_z(bad);
            assert_eq!(WinHttpCrackUrl(w.as_ptr(), 0, 0, &mut uc), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_INVALID_URL, "url={bad:?}");
        }

        // 2. In-place mode keeps lpszUrlPath / lpszExtraInfo non-NULL (pointing at NUL) when empty,
        //    while user/password remain NULL when absent.
        let bare = wide_z("http://example.com");
        let mut uc = empty_comp();
        crate::teb::set_last_error(999);
        assert_eq!(WinHttpCrackUrl(bare.as_ptr(), 0, 0, &mut uc), TRUE);
        assert_eq!(crate::teb::last_error(), 0);
        assert!(uc.lpsz_user_name.is_null() && uc.dw_user_name_length == 0);
        assert!(uc.lpsz_password.is_null() && uc.dw_password_length == 0);
        assert_eq!(uc.lpsz_url_path, bare.as_ptr().add(18) as *mut u16);
        assert_eq!(uc.dw_url_path_length, 0);
        assert_eq!(*uc.lpsz_url_path, 0);
        assert_eq!(uc.lpsz_extra_info, bare.as_ptr().add(18) as *mut u16);
        assert_eq!(uc.dw_extra_info_length, 0);
        assert_eq!(*uc.lpsz_extra_info, 0);

        // 3. ICU_DECODE with in-place pointers fails with ERROR_INVALID_PARAMETER.
        let mut uc_dec = empty_comp();
        assert_eq!(WinHttpCrackUrl(bare.as_ptr(), 0, ICU_DECODE, &mut uc_dec), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

        // 4. Non-NULL buffer with 0 length fails with ERROR_INVALID_PARAMETER without mutating struct.
        let mut scheme_buf = [0u16; 16];
        let mut uc_zero = URL_COMPONENTSW {
            dw_struct_size: std::mem::size_of::<URL_COMPONENTSW>() as u32,
            lpsz_scheme: scheme_buf.as_mut_ptr(),
            dw_scheme_length: 0,
            n_scheme: 0,
            lpsz_host_name: std::ptr::null_mut(),
            dw_host_name_length: 0,
            n_port: 0,
            lpsz_user_name: std::ptr::null_mut(),
            dw_user_name_length: u32::MAX,
            lpsz_password: std::ptr::null_mut(),
            dw_password_length: u32::MAX,
            lpsz_url_path: std::ptr::null_mut(),
            dw_url_path_length: 0,
            lpsz_extra_info: std::ptr::null_mut(),
            dw_extra_info_length: 0,
        };
        assert_eq!(WinHttpCrackUrl(bare.as_ptr(), 0, 0, &mut uc_zero), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(uc_zero.n_scheme, 0);
        assert_eq!(uc_zero.dw_user_name_length, u32::MAX);

        // 5. ICU_ESCAPE|ICU_DECODE escapes spaces in path while leaving host untouched.
        let spaced = wide_z("http://my host/a path");
        let mut host_buf = [0u16; 32];
        let mut path_buf = [0u16; 64];
        let mut uc_esc = URL_COMPONENTSW {
            dw_struct_size: std::mem::size_of::<URL_COMPONENTSW>() as u32,
            lpsz_scheme: std::ptr::null_mut(),
            dw_scheme_length: 0,
            n_scheme: 0,
            lpsz_host_name: host_buf.as_mut_ptr(),
            dw_host_name_length: host_buf.len() as u32,
            n_port: 0,
            lpsz_user_name: std::ptr::null_mut(),
            dw_user_name_length: 0,
            lpsz_password: std::ptr::null_mut(),
            dw_password_length: 0,
            lpsz_url_path: path_buf.as_mut_ptr(),
            dw_url_path_length: path_buf.len() as u32,
            lpsz_extra_info: std::ptr::null_mut(),
            dw_extra_info_length: 0,
        };
        assert_eq!(WinHttpCrackUrl(spaced.as_ptr(), 0, ICU_DECODE | ICU_ESCAPE, &mut uc_esc), TRUE);
        assert_eq!(String::from_utf16_lossy(&host_buf[..uc_esc.dw_host_name_length as usize]), "my host");
        assert_eq!(String::from_utf16_lossy(&path_buf[..uc_esc.dw_url_path_length as usize]), "/a%20path");

        // 6. WinHttpCreateUrl edge cases:
        //    (a) NULL buffer with sufficient length -> ERROR_INVALID_PARAMETER, length unchanged.
        let mut host_w = wide_z("example.org");
        let mut path_w = wide_z("/items");
        let mut cr = URL_COMPONENTSW {
            dw_struct_size: std::mem::size_of::<URL_COMPONENTSW>() as u32,
            lpsz_scheme: std::ptr::null_mut(),
            dw_scheme_length: 0,
            n_scheme: WINHTTP_SCHEME_HTTP,
            lpsz_host_name: host_w.as_mut_ptr(),
            dw_host_name_length: 11,
            n_port: 80,
            lpsz_user_name: std::ptr::null_mut(),
            dw_user_name_length: 0,
            lpsz_password: std::ptr::null_mut(),
            dw_password_length: 0,
            lpsz_url_path: path_w.as_mut_ptr(),
            dw_url_path_length: 6,
            lpsz_extra_info: std::ptr::null_mut(),
            dw_extra_info_length: 0,
        };
        let mut len = 256u32;
        assert_eq!(WinHttpCreateUrl(&cr, 0, std::ptr::null_mut(), &mut len), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(len, 256);

        //    (b) Password without username -> ERROR_INVALID_PARAMETER.
        let mut pass_w = wide_z("secret");
        cr.lpsz_password = pass_w.as_mut_ptr();
        cr.dw_password_length = 6;
        let mut out = [0u16; 128];
        len = out.len() as u32;
        assert_eq!(WinHttpCreateUrl(&cr, 0, out.as_mut_ptr(), &mut len), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

        //    (c) Empty non-NULL user & password emit ":@".
        let mut empty_w = [0u16];
        cr.lpsz_user_name = empty_w.as_mut_ptr();
        cr.dw_user_name_length = 0;
        cr.lpsz_password = empty_w.as_mut_ptr();
        cr.dw_password_length = 0;
        len = out.len() as u32;
        assert_eq!(WinHttpCreateUrl(&cr, 0, out.as_mut_ptr(), &mut len), TRUE);
        assert_eq!(String::from_utf16_lossy(&out[..len as usize]), "http://:@example.org/items");

        //    (d) NULL scheme with nScheme == 0 defaults to http, and ICU_ESCAPE escapes #, %, [, ], ~.
        let mut extra_w = wide_z("?q=a#b%[1]~");
        let cr_esc = URL_COMPONENTSW {
            dw_struct_size: std::mem::size_of::<URL_COMPONENTSW>() as u32,
            lpsz_scheme: std::ptr::null_mut(),
            dw_scheme_length: 0,
            n_scheme: 0,
            lpsz_host_name: host_w.as_mut_ptr(),
            dw_host_name_length: 11,
            n_port: 80,
            lpsz_user_name: std::ptr::null_mut(),
            dw_user_name_length: 0,
            lpsz_password: std::ptr::null_mut(),
            dw_password_length: 0,
            lpsz_url_path: path_w.as_mut_ptr(),
            dw_url_path_length: 6,
            lpsz_extra_info: extra_w.as_mut_ptr(),
            dw_extra_info_length: 11,
        };
        len = out.len() as u32;
        assert_eq!(WinHttpCreateUrl(&cr_esc, ICU_ESCAPE, out.as_mut_ptr(), &mut len), TRUE);
        assert_eq!(
            String::from_utf16_lossy(&out[..len as usize]),
            "http://example.org/items?q=a%23b%25%5B1%5D%7E"
        );
    }
}

#[test]
fn offline_mode_and_connection_refused_errors() {
    // 1) Connection refused on closed loopback port
    {
        let _guard = OFFLINE_ENV_LOCK.read().unwrap();
        let temp_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = temp_listener.local_addr().unwrap().port();
        drop(temp_listener);

        unsafe {
            let session = WinHttpOpen(std::ptr::null(), WINHTTP_ACCESS_TYPE_NO_PROXY, std::ptr::null(), std::ptr::null(), 0);
            let host = wide_z("127.0.0.1");
            let conn = WinHttpConnect(session, host.as_ptr(), closed_port, 0);
            let req = WinHttpOpenRequest(conn, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0);
            assert_eq!(WinHttpSendRequest(req, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0), TRUE);
            assert_eq!(WinHttpReceiveResponse(req, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_CANNOT_CONNECT);
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
        }
    }

    // 2) PORT_OFFLINE=1 blocks requests honestly with ERROR_WINHTTP_CANNOT_CONNECT
    {
        let _write_guard = OFFLINE_ENV_LOCK.write().unwrap();
        let _offline = OfflineGuard::set("1");

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let live_port = listener.local_addr().unwrap().port();

        unsafe {
            let mut alive_flags: u32 = 0xDEAD;
            assert_eq!(IsNetworkAlive(&mut alive_flags), FALSE);
            assert_eq!(alive_flags, 0);

            let session = WinHttpOpen(std::ptr::null(), WINHTTP_ACCESS_TYPE_NO_PROXY, std::ptr::null(), std::ptr::null(), 0);
            let host = wide_z("127.0.0.1");
            let conn = WinHttpConnect(session, host.as_ptr(), live_port, 0);
            let req = WinHttpOpenRequest(conn, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0);
            assert_eq!(WinHttpSendRequest(req, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0), TRUE);
            assert_eq!(WinHttpReceiveResponse(req, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_CANNOT_CONNECT);
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
        }
        drop(listener);
    }
}

#[test]
fn proxy_queries_and_wininet_roundtrip() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    unsafe {
        let session = WinHttpOpen(std::ptr::null(), WINHTTP_ACCESS_TYPE_NO_PROXY, std::ptr::null(), std::ptr::null(), 0);
        let mut def_proxy = WINHTTP_PROXY_INFO {
            access_type: 99,
            proxy: std::ptr::null_mut(),
            bypass: std::ptr::null_mut(),
        };
        assert_eq!(WinHttpGetDefaultProxyConfiguration(&mut def_proxy), TRUE);
        assert_eq!(def_proxy.access_type, WINHTTP_ACCESS_TYPE_NO_PROXY);

        let mut ie_cfg = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG {
            auto_detect: TRUE,
            auto_config_url: std::ptr::null_mut(),
            proxy: std::ptr::null_mut(),
            bypass: std::ptr::null_mut(),
        };
        assert_eq!(WinHttpGetIEProxyConfigForCurrentUser(&mut ie_cfg), TRUE);
        assert_eq!(ie_cfg.auto_detect, FALSE);

        let url = wide_z("https://example.com/");
        let opts = WINHTTP_AUTOPROXY_OPTIONS {
            dw_flags: 1,
            dw_auto_detect_flags: 3,
            lpsz_auto_config_url: std::ptr::null(),
            lpv_reserved: std::ptr::null_mut(),
            dw_reserved: 0,
            f_auto_logon_if_challenged: FALSE,
        };
        assert_eq!(WinHttpGetProxyForUrl(session, url.as_ptr(), &opts, &mut def_proxy), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_AUTODETECTION_FAILED);
        WinHttpCloseHandle(session);
    }

    // WinINet InternetOpenUrlW roundtrip
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (req_line, _, _) = read_http_request(&mut stream);
        assert_eq!(req_line, "GET /inet HTTP/1.1");
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nwininet")
            .unwrap();
    });

    unsafe {
        let inet = InternetOpenA(b"WinINetTest\0".as_ptr(), 1, std::ptr::null(), std::ptr::null(), 0);
        assert_ne!(inet, 0);
        let url = wide_z(&format!("http://127.0.0.1:{port}/inet"));
        let h = InternetOpenUrlW(inet, url.as_ptr(), std::ptr::null(), 0, 0, 0);
        assert_ne!(h, 0);
        let mut status: u32 = 0;
        let mut slen: u32 = 4;
        assert_eq!(
            HttpQueryInfoA(
                h,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                &mut status as *mut u32 as *mut u8,
                &mut slen,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(status, 200);
        let mut buf = [0u8; 32];
        let mut got: u32 = 0;
        assert_eq!(InternetReadFile(h, buf.as_mut_ptr(), 32, &mut got), TRUE);
        assert_eq!(&buf[..got as usize], b"wininet");
        assert_eq!(InternetCloseHandle(h), TRUE);
        assert_eq!(InternetCloseHandle(inet), TRUE);
    }

    server.join().unwrap();
}

#[test]
fn query_headers_number_systemtime_multi_index_coalesce_raw_and_custom() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut stream);
            let resp = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Date: Sun, 06 Nov 1994 08:49:37 GMT\r\n",
                "Expires: Sunday, 06-Nov-94 08:49:37 GMT\r\n",
                "Last-Modified: Sun Nov  6 08:49:37 1994\r\n",
                "Set-Cookie: a=1\r\n",
                "Set-Cookie: b=2\r\n",
                "Set-Cookie: c=3\r\n",
                "X-Big: 5000000000\r\n",
                "Retry-After: 42 seconds\r\n",
                "Content-Length: 2\r\n",
                "Connection: close\r\n",
                "\r\n",
                "ok"
            );
            stream.write_all(resp.as_bytes()).unwrap();
        }
    });

    const FLAG_SYSTEMTIME: u32 = 0x4000_0000;
    const FLAG_COALESCE: u32 = 0x1000_0000;
    const FLAG_NUMBER64: u32 = 0x0800_0000;
    const FLAG_COALESCE_SEMI: u32 = 0x0100_0000;
    const QUERY_DATE: u32 = 9;
    const QUERY_EXPIRES: u32 = 10;
    const QUERY_LAST_MODIFIED: u32 = 11;
    const QUERY_RETRY_AFTER: u32 = 36;
    const QUERY_SET_COOKIE: u32 = 43;

    unsafe {
        // Part 1: WinHttpQueryHeaders comprehensive matrix.
        let session = WinHttpOpen(std::ptr::null(), WINHTTP_ACCESS_TYPE_NO_PROXY, std::ptr::null(), std::ptr::null(), 0);
        let host = wide_z("127.0.0.1");
        let conn = WinHttpConnect(session, host.as_ptr(), port, 0);
        let path = wide_z("/hdrs");
        let req = WinHttpOpenRequest(conn, std::ptr::null(), path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0);
        assert_eq!(WinHttpSendRequest(req, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0), TRUE);
        assert_eq!(WinHttpReceiveResponse(req, std::ptr::null_mut()), TRUE);

        // SYSTEMTIME parsing across RFC 1123, RFC 850 (2-digit year 94 -> 1994), and asctime().
        for qid in [QUERY_DATE, QUERY_EXPIRES, QUERY_LAST_MODIFIED] {
            let mut st: SYSTEMTIME = std::mem::zeroed();
            let mut blen = std::mem::size_of::<SYSTEMTIME>() as u32;
            assert_eq!(
                WinHttpQueryHeaders(req, qid | FLAG_SYSTEMTIME, std::ptr::null(), &mut st as *mut _ as *mut u8, &mut blen, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!((st.wYear, st.wMonth, st.wDayOfWeek, st.wDay, st.wHour, st.wMinute, st.wSecond), (1994, 11, 0, 6, 8, 49, 37));
        }

        // NUMBER (with trailing non-digits like "42 seconds") and NUMBER64 (> u32::MAX).
        let mut num32 = 0u32;
        let mut nlen = 4u32;
        assert_eq!(
            WinHttpQueryHeaders(req, QUERY_RETRY_AFTER | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(), &mut num32 as *mut u32 as *mut u8, &mut nlen, std::ptr::null_mut()),
            TRUE
        );
        assert_eq!(num32, 42);

        let x_big = wide_z("X-Big:");
        let mut num64 = 0u64;
        let mut nlen64 = 8u32;
        assert_eq!(
            WinHttpQueryHeaders(req, WINHTTP_QUERY_CUSTOM | FLAG_NUMBER64, x_big.as_ptr(), &mut num64 as *mut u64 as *mut u8, &mut nlen64, std::ptr::null_mut()),
            TRUE
        );
        assert_eq!(num64, 5_000_000_000);
        // NUMBER on RAW_HEADERS rejected with ERROR_INVALID_PARAMETER.
        let mut blen = 4u32;
        assert_eq!(
            WinHttpQueryHeaders(req, WINHTTP_QUERY_RAW_HEADERS | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(), &mut num32 as *mut u32 as *mut u8, &mut blen, std::ptr::null_mut()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), super::state::ERROR_INVALID_PARAMETER);

        // Multi-header lpdwIndex iteration: INSUFFICIENT_BUFFER must NOT advance index!
        let mut idx = 0u32;
        let mut small = [0u16; 2];
        let mut slen = 4u32;
        assert_eq!(
            WinHttpQueryHeaders(req, QUERY_SET_COOKIE, std::ptr::null(), small.as_mut_ptr() as *mut u8, &mut slen, &mut idx),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
        assert_eq!(idx, 0, "INSUFFICIENT_BUFFER must not advance lpdwIndex");

        let mut cookies = Vec::new();
        loop {
            let mut buf = [0u16; 32];
            let mut blen = (buf.len() * 2) as u32;
            if WinHttpQueryHeaders(req, QUERY_SET_COOKIE, std::ptr::null(), buf.as_mut_ptr() as *mut u8, &mut blen, &mut idx) == FALSE {
                assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_HEADER_NOT_FOUND);
                break;
            }
            cookies.push(String::from_utf16_lossy(&buf[..(blen as usize / 2)]));
        }
        assert_eq!(cookies, vec!["a=1", "b=2", "c=3"]);
        assert_eq!(idx, 3);

        // COALESCE (comma) vs COALESCE_WITH_SEMICOLON.
        let mut cbuf = [0u16; 64];
        let mut clen = (cbuf.len() * 2) as u32;
        assert_eq!(WinHttpQueryHeaders(req, QUERY_SET_COOKIE | FLAG_COALESCE, std::ptr::null(), cbuf.as_mut_ptr() as *mut u8, &mut clen, std::ptr::null_mut()), TRUE);
        assert_eq!(String::from_utf16_lossy(&cbuf[..(clen as usize / 2)]), "a=1, b=2, c=3");
        clen = (cbuf.len() * 2) as u32;
        assert_eq!(WinHttpQueryHeaders(req, QUERY_SET_COOKIE | FLAG_COALESCE_SEMI, std::ptr::null(), cbuf.as_mut_ptr() as *mut u8, &mut clen, std::ptr::null_mut()), TRUE);
        assert_eq!(String::from_utf16_lossy(&cbuf[..(clen as usize / 2)]), "a=1; b=2; c=3");

        // RAW_HEADERS (double-NUL) vs RAW_HEADERS_CRLF (\r\n\r\n).
        let mut raw_buf = [0u16; 512];
        let mut rlen = (raw_buf.len() * 2) as u32;
        assert_eq!(WinHttpQueryHeaders(req, WINHTTP_QUERY_RAW_HEADERS, std::ptr::null(), raw_buf.as_mut_ptr() as *mut u8, &mut rlen, std::ptr::null_mut()), TRUE);
        let units = &raw_buf[..(rlen as usize / 2) + 1];
        assert_eq!(units[units.len() - 2], 0);
        assert_eq!(units[units.len() - 1], 0);
        let mut crlf_buf = [0u16; 512];
        let mut crlf_len = (crlf_buf.len() * 2) as u32;
        assert_eq!(WinHttpQueryHeaders(req, WINHTTP_QUERY_RAW_HEADERS_CRLF, std::ptr::null(), crlf_buf.as_mut_ptr() as *mut u8, &mut crlf_len, std::ptr::null_mut()), TRUE);
        let crlf_s = String::from_utf16_lossy(&crlf_buf[..(crlf_len as usize / 2)]);
        assert!(crlf_s.starts_with("HTTP/1.1 200 OK\r\n") && crlf_s.ends_with("\r\n\r\n"));

        // STATUS_CODE with index > 0 returns HEADER_NOT_FOUND.
        let mut bad_idx = 1u32;
        let mut sc = 0u32;
        let mut sc_len = 4u32;
        assert_eq!(
            WinHttpQueryHeaders(req, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(), &mut sc as *mut u32 as *mut u8, &mut sc_len, &mut bad_idx),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_HEADER_NOT_FOUND);

        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);

        // Part 2: WinINet HttpQueryInfoA / HttpQueryInfoW custom header overwrite.
        let inet = InternetOpenA(b"WinINetQueryTest\0".as_ptr(), 1, std::ptr::null(), std::ptr::null(), 0);
        let url = wide_z(&format!("http://127.0.0.1:{port}/hdrs"));
        let h = InternetOpenUrlW(inet, url.as_ptr(), std::ptr::null(), 0, 0, 0);
        assert_ne!(h, 0);
        let mut a_buf = [0u8; 64];
        a_buf[..6].copy_from_slice(b"X-Big\0");
        let mut a_len = a_buf.len() as u32;
        assert_eq!(HttpQueryInfoA(h, WINHTTP_QUERY_CUSTOM, a_buf.as_mut_ptr(), &mut a_len, std::ptr::null_mut()), TRUE);
        assert_eq!(&a_buf[..a_len as usize], b"5000000000");

        let mut w_buf = [0u16; 64];
        for (i, u) in "Retry-After".encode_utf16().enumerate() {
            w_buf[i] = u;
        }
        let mut w_len = (w_buf.len() * 2) as u32;
        assert_eq!(HttpQueryInfoW(h, WINHTTP_QUERY_CUSTOM, w_buf.as_mut_ptr() as *mut u8, &mut w_len, std::ptr::null_mut()), TRUE);
        assert_eq!(String::from_utf16_lossy(&w_buf[..(w_len as usize / 2)]), "42 seconds");

        assert_eq!(InternetCloseHandle(h), TRUE);
        assert_eq!(InternetCloseHandle(inet), TRUE);
    }

    server.join().unwrap();
}

#[test]
fn internet_time_uses_byte_capacities_and_accepts_legacy_dates() {
    unsafe {
        let mut raw = [0xccu8; 18];
        let st = raw.as_mut_ptr().add(1).cast::<SYSTEMTIME>();
        let expected = "Fri, 07 Jan 2005 12:06:35 GMT";
        for input in [
            "Fri, 07 Jan 2005 12:06:35 GMT",
            "5, 07-01-2005 12:06:35 UTC",
            "Fri Jan 7 12:06:35 2005",
            " fri 7 Jan 05 12 06 35",
        ] {
            let a = std::ffi::CString::new(input).unwrap();
            assert_eq!(InternetTimeToSystemTime(a.as_ptr().cast(), st, 0), TRUE);
            let mut ansi = [0xa5u8; 31];
            assert_eq!(InternetTimeFromSystemTime(st, 0, ansi.as_mut_ptr(), 29), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(ansi, [0xa5u8; 31]);
            assert_eq!(InternetTimeFromSystemTimeA(st, 0, ansi.as_mut_ptr(), 30), TRUE);
            assert_eq!(strings::from_ansi(ansi.as_ptr()), expected);
            assert_eq!(ansi[30], 0xa5);
            assert_eq!(InternetTimeToSystemTimeW(wide_z(input).as_ptr(), st, 0), TRUE);
            let mut buf = [0xa5u8; 62];
            let dst = buf.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(InternetTimeFromSystemTimeW(st, 0, dst, 59), FALSE);
            assert_eq!(InternetTimeFromSystemTimeW(st, 0, dst, 60), TRUE);
            assert_eq!(strings::read_wide_z(dst, 30), expected);
            assert_eq!((buf[0], buf[61]), (0xa5, 0xa5));
        }
        for (year, expected) in [(79, 2079), (80, 1980), (100, 100)] {
            let text = wide_z(&format!("Fri Jan 7 12:06:35 {year}"));
            assert_eq!(InternetTimeToSystemTimeW(text.as_ptr(), st, 0), TRUE);
            assert_eq!(st.read_unaligned().wYear, expected);
        }
        assert_eq!((raw[0], raw[17]), (0xcc, 0xcc));
        assert_eq!(InternetTimeToSystemTimeW(std::ptr::null(), st, 0), FALSE);
    }
}

#[test]
fn winhttp_time_preserves_its_distinct_conversion_contract() {
    unsafe {
        let mut st = SYSTEMTIME::default();
        let mut result = [0u16; 31];
        assert_eq!(WinHttpTimeFromSystemTime(&st, result.as_mut_ptr()), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(WinHttpTimeToSystemTime(std::ptr::null(), &mut st), FALSE);
        assert_eq!(WinHttpTimeToSystemTime(wide_z(" mon 28 jul 2008 10 05 52").as_ptr(), &mut st), TRUE);
        assert_eq!(crate::teb::last_error(), 0);
        assert_eq!(st.wMilliseconds, 0);
        assert_eq!(WinHttpTimeFromSystemTime(&st, result.as_mut_ptr()), TRUE);
        assert_eq!(strings::read_wide_z(result.as_ptr(), 31), "Mon, 28 Jul 2008 10:05:52 GMT");
        assert_eq!(WinHttpTimeToSystemTime(wide_z("Sat, 14 Dec 2024").as_ptr(), &mut st), TRUE);
        assert_eq!((st.wYear, st.wMonth, st.wDayOfWeek, st.wDay), (2024, 12, 6, 14));
        assert_eq!(WinHttpTimeToSystemTime(wide_z("xyz").as_ptr(), &mut st), TRUE);
        assert_eq!(st.wDayOfWeek, 7);
    }
}

#[test]
fn wine12_options_inherit_at_connection_and_request_boundaries() {
    use super::state::{
        WINHTTP_OPTION_AUTOLOGON_POLICY as POLICY, WINHTTP_OPTION_CONTEXT_VALUE as CONTEXT,
        WINHTTP_OPTION_DECOMPRESSION as DECOMPRESSION, WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT as HEADERS,
        WINHTTP_OPTION_RECEIVE_TIMEOUT as BODY,
    };
    unsafe {
        let set = |h, option, val: u32| {
            let mut storage = [0u8; 5];
            let p = storage.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(val);
            WinHttpSetOption(h, option, p, 4)
        };
        let get = |h, option| {
            let mut storage = [0xa5u8; 10];
            let p = storage.as_mut_ptr().add(1);
            let len = p.add(4).cast::<u32>();
            len.write_unaligned(4);
            assert_eq!(WinHttpQueryOption(h, option, p, len), TRUE);
            assert_eq!(len.read_unaligned(), 4);
            assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
            p.cast::<u32>().read_unaligned()
        };
        let null = std::ptr::null();
        let session = WinHttpOpen(null, WINHTTP_ACCESS_TYPE_NO_PROXY, null, null, 0);
        assert_ne!(session, 0);
        assert_eq!(get(session, POLICY), 0);
        assert_eq!(get(session, HEADERS), u32::MAX);
        assert_eq!(set(session, POLICY, 2), TRUE);
        assert_eq!(set(session, DECOMPRESSION, 3), TRUE);
        let context = 0x1234_5678_9876_5432usize;
        assert_eq!(WinHttpSetOption(session, CONTEXT, context.to_ne_bytes().as_ptr(), 8), TRUE);
        let conn = WinHttpConnect(session, wide_z("example.invalid").as_ptr(), 80, 0);
        assert_ne!(conn, 0);
        assert_eq!(set(session, POLICY, 1), TRUE);
        assert_eq!(set(session, HEADERS, 4321), TRUE);
        assert_eq!(get(conn, HEADERS), 4321);
        assert_eq!(get(conn, POLICY), 2);
        assert_eq!(set(conn, POLICY, 0), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_INCORRECT_HANDLE_TYPE);
        assert_eq!(WinHttpSetTimeouts(session, 0, -1, 6000, 1234), TRUE);
        let req = WinHttpOpenRequest(conn, null, null, null, null, std::ptr::null(), 0);
        assert_ne!(req, 0);
        assert_eq!(get(req, BODY), 1234);
        assert_eq!(get(req, POLICY), 2);
        assert_eq!(set(session, HEADERS, 9876), TRUE);
        assert_eq!(get(req, HEADERS), 4321);
        assert_eq!(get(conn, HEADERS), 9876);
        let mut ctx = [0u8; 8];
        let mut size = 8;
        assert_eq!(WinHttpQueryOption(req, CONTEXT, ctx.as_mut_ptr(), &mut size), TRUE);
        assert_eq!(usize::from_ne_bytes(ctx), context);
        assert_eq!(set(req, POLICY, 0), TRUE);
        assert_eq!(get(req, POLICY), 0);
        assert_eq!(get(conn, POLICY), 2);
        assert_eq!(set(req, DECOMPRESSION, 4), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(set(req, 0xffff_ffff, 0), FALSE);
        assert_eq!(crate::teb::last_error(), state::ERROR_WINHTTP_INVALID_OPTION);
        // This implementation stages headers locally. No ReceiveResponse or
        // transport operation is performed in this test.
        let extra = wide_z("Accept-Encoding: custom");
        assert_eq!(WinHttpSendRequest(req, extra.as_ptr(), u32::MAX, std::ptr::null(), 0, 0, 0), TRUE);
        HANDLES.with(req, |h| {
            let WinHttpHandle::Request(r) = h else { panic!("request handle") };
            assert_eq!(find_header(&r.send_headers, "Accept-Encoding"), Some("gzip, deflate"));
            assert_eq!(r.send_headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("Accept-Encoding")).count(), 1);
            assert_eq!(r.context, context);
        }).unwrap();
        for h in [req, conn, session] {
            assert_eq!(WinHttpCloseHandle(h), TRUE);
        }
    }
}

#[test]
fn response_decoding_is_bounded_and_preserves_wire_data_on_failure() {
    use super::state::{HttpResponse, ERROR_WINHTTP_INVALID_SERVER_RESPONSE};
    const DEFLATE: &[u8] = &[120, 156, 75, 73, 77, 206, 79, 73, 77, 81, 72, 202, 79, 169, 4, 0, 29, 201, 4, 151];
    const GZIP: &[u8] = &[
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 75, 73, 77, 206, 79, 73, 77, 81, 72, 202, 79, 169,
        4, 0, 129, 33, 111, 237, 12, 0, 0, 0,
    ];
    for (encoding, flag, bytes) in [("GZip", 1, GZIP), ("deflate", 2, DEFLATE)] {
        let mut response = HttpResponse {
            peer_certificates: None,
            version: "HTTP/1.1".into(),
            status_code: 200,
            status_text: "OK".into(),
            headers: vec![
                ("Content-Encoding".into(), encoding.into()),
                ("content-length".into(), bytes.len().to_string()),
            ],
            body: bytes.to_vec(),
            read_pos: 0,
        };
        assert_eq!(http::decode_response(&mut response, flag ^ 3, 12), Ok(()));
        assert_eq!(response.body, bytes);
        assert_eq!(http::decode_response(&mut response, flag, 11), Err(14));
        assert_eq!(response.body, bytes);
        assert!(find_header(&response.headers, "Content-Length").is_some());
        response.body.pop();
        assert_eq!(http::decode_response(&mut response, flag, 12), Err(ERROR_WINHTTP_INVALID_SERVER_RESPONSE));
        assert_eq!(response.body, &bytes[..bytes.len() - 1]);
        response.body = bytes.to_vec();
        assert_eq!(http::decode_response(&mut response, flag, 12), Ok(()));
        assert_eq!(response.body, b"decoded body");
        assert_eq!(find_header(&response.headers, "Content-Length"), None);
        assert_eq!(find_header(&response.headers, "Content-Encoding"), Some(encoding));
    }
}

#[test]
fn wininet_extended_reads_and_seeks_share_the_buffered_http_cursor() {
    use crate::misc::wininet::{InternetReadFileExA, InternetReadFileExW, InternetSetFilePointer};
    use std::ptr::{null, null_mut};
    unsafe {
        let session = WinHttpOpen(null(), WINHTTP_ACCESS_TYPE_NO_PROXY, null(), null(), 0);
        let conn = WinHttpConnect(session, wide_z("example.invalid").as_ptr(), 80, 0);
        let open = |flags| {
            let req = HttpOpenRequestA(conn, null(), null(), null(), null(), null(), flags, 0);
            assert_ne!(req, 0);
            HANDLES.with_mut(req, |handle| {
                let WinHttpHandle::Request(request) = handle else { unreachable!() };
                request.response = Some(state::HttpResponse {
                    peer_certificates: None,
                    version: "HTTP/1.1".into(), status_code: 200, status_text: "OK".into(),
                    headers: vec![("Content-Length".into(), "6".into())], body: b"abcdef".to_vec(), read_pos: 0,
                });
            }).unwrap();
            req
        };
        let request = open(0);
        let no_cache = open(0x0400_0000);
        assert_eq!(InternetSetFilePointer(no_cache, 0, null_mut(), 0, 0), u32::MAX);
        assert_eq!(crate::teb::last_error(), 12016);
        let mut bytes = [0xa5u8; 58];
        let buffers = bytes.as_mut_ptr().add(1);
        let mut body = [0u8; 8];
        let length = buffers.add(40).cast::<u32>();
        assert_eq!(InternetReadFileExW(request, null_mut(), 0, 0), FALSE);
        assert_eq!(InternetReadFileExA(request, buffers, 0, 0), FALSE);
        buffers.cast::<u32>().write_unaligned(56);
        buffers.add(32).cast::<*mut u8>().write_unaligned(body.as_mut_ptr());
        length.write_unaligned(2);
        assert_eq!(InternetReadFileExA(request, buffers, 8, 0), TRUE);
        assert_eq!(&body[..2], b"ab");
        assert_eq!(InternetSetFilePointer(request, -1, null_mut(), 1, 0), 1);
        assert_eq!(InternetSetFilePointer(request, -2, null_mut(), 1, 0), u32::MAX);
        assert_eq!(crate::teb::last_error(), 131);
        assert_eq!(InternetReadFileExW(request, buffers, 4, 0), TRUE);
        assert_eq!(&body[..2], b"bc");
        assert_eq!(InternetSetFilePointer(request, -1, null_mut(), 2, 0), 5);
        assert_eq!(InternetReadFileExA(request, buffers, 0, 0), TRUE);
        assert_eq!(length.read_unaligned(), 1);
        assert_eq!(body[0], b'f');
        let mut high_buf = [0xa5u8; 6];
        let high = high_buf.as_mut_ptr().add(1).cast::<i32>();
        high.write_unaligned(1);
        assert_eq!(InternetSetFilePointer(request, -1, high, 0, 0), u32::MAX);
        assert_eq!(crate::teb::last_error(), 0);
        assert_eq!(high.read_unaligned(), 1);
        assert_eq!(InternetReadFileExW(request, buffers, 1, 0), TRUE);
        assert_eq!(length.read_unaligned(), 0);
        assert_eq!((bytes[0], bytes[57]), (0xa5, 0xa5));
        assert!(bytes[45..57].iter().all(|&ch| ch == 0xa5));
        assert_eq!((high_buf[0], high_buf[5]), (0xa5, 0xa5));
        for handle in [no_cache, request, conn, session] { assert_eq!(InternetCloseHandle(handle), TRUE); }
    }
}

#[test]
fn explicit_proxy_offline_and_non_http_modes_never_fall_back_to_direct_transport() {
    use std::ptr::null;
    unsafe {
        let proxy = c"proxy.invalid".as_ptr().cast::<u8>();
        assert_eq!(InternetOpenA(null(), 3, proxy, null(), 0), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(InternetOpenW(null(), 1, null(), null(), 0x0100_0000), 0);
        assert_eq!(crate::teb::last_error(), 12163);
        assert_eq!(WinHttpOpen(null(), 3, wide_z("proxy.invalid").as_ptr(), null(), 0), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        let session = InternetOpenA(null(), 1, null(), null(), 0);
        assert_ne!(session, 0);
        assert_eq!(InternetConnectA(session, proxy, 21, null(), null(), 1, 0, 0), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        let conn = InternetConnectA(session, proxy, 80, null(), null(), 3, 0, 0);
        assert_ne!(conn, 0);
        assert_eq!(HttpOpenRequestA(conn, null(), null(), null(), null(), null(), 0x0100_0000, 0), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        assert_eq!(InternetCloseHandle(conn), TRUE);
        assert_eq!(InternetCloseHandle(session), TRUE);
    }
    let mut headers: Vec<_> = ["aUThorization", "PROXY-authorization", "Cookie", "cookie2", "Host", "Accept"]
        .iter().map(|&name| (name.to_owned(), String::new())).collect();
    http::strip_origin_headers(&mut headers);
    assert_eq!(headers, vec![("Accept".to_owned(), String::new())]);
}

#[test]
fn static_proxy_configuration_export_has_winhttp_abi() {
    let setter: unsafe extern "win64" fn(*mut WINHTTP_PROXY_INFO) -> BOOL =
        WinHttpSetDefaultProxyConfiguration;
    assert_eq!(
        crate::lookup("winhttp.dll", "WinHttpSetDefaultProxyConfiguration"),
        Some(setter as *const ())
    );
    unsafe {
        assert_eq!(setter(std::ptr::null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
    }
}

#[test]
fn proxy_resolver_exports_have_win64_result_and_callback_signatures() {
    let create: unsafe extern "win64" fn(usize, *mut usize) -> u32 = WinHttpCreateProxyResolver;
    let start: unsafe extern "win64" fn(
        usize, LPCWSTR, *const WINHTTP_AUTOPROXY_OPTIONS, usize,
    ) -> u32 = WinHttpGetProxyForUrlEx;
    let start2: unsafe extern "win64" fn(
        usize, LPCWSTR, *const WINHTTP_AUTOPROXY_OPTIONS, u32, *mut u8, usize,
    ) -> u32 = WinHttpGetProxyForUrlEx2;
    let get: unsafe extern "win64" fn(usize, *mut WINHTTP_PROXY_RESULT) -> u32 = WinHttpGetProxyResult;
    let free: unsafe extern "win64" fn(*mut WINHTTP_PROXY_RESULT) = WinHttpFreeProxyResult;
    for (name, addr) in [
        ("WinHttpCreateProxyResolver", create as *const ()),
        ("WinHttpGetProxyForUrlEx", start as *const ()),
        ("WinHttpGetProxyForUrlEx2", start2 as *const ()),
        ("WinHttpGetProxyResult", get as *const ()),
        ("WinHttpFreeProxyResult", free as *const ()),
    ] {
        assert_eq!(crate::lookup("winhttp.dll", name), Some(addr), "{name}");
    }
    assert_eq!(std::mem::size_of::<WINHTTP_PROXY_RESULT>(), 16);
    assert_eq!(std::mem::size_of::<WINHTTP_PROXY_RESULT_ENTRY>(), 32);
}

#[test]
fn end_browser_session_checks_wininet_session_identity() {
    use std::ptr::null;
    unsafe {
        let session = InternetOpenA(null(), 1, null(), null(), 0);
        let http = WinHttpOpen(null(), 1, null(), null(), 0);
        assert_ne!(session, 0);
        assert_ne!(http, 0);
        let connection =
            InternetConnectA(session, b"offline.invalid\0".as_ptr(), 80, null(), null(), 3, 0, 0);
        assert_ne!(connection, 0);
        for set in [InternetSetOptionA, InternetSetOptionW] {
            assert_eq!(set(http, 42, null(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(set(connection, 42, null(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_INCORRECT_HANDLE_TYPE);
            assert_eq!(set(session, 42, null(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(set(session, 42, null(), 0), TRUE);
        }
        assert_eq!(InternetCloseHandle(connection), TRUE);
        assert_eq!(InternetCloseHandle(session), TRUE);
        assert_eq!(InternetSetOptionA(session, 42, null(), 0), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
        assert_eq!(WinHttpCloseHandle(http), TRUE);
    }
}

#[test]
fn wininet_security_lookup_requires_matching_live_https_response() {
    use crate::misc::crypt32::CertFreeCertificateChain;
    use crate::misc::secur32::tests::{TEST_CA_DER, TEST_LEAF_DER};
    use crate::misc::wininet::InternetGetSecurityInfoByURLA;
    use std::ptr::{null, null_mut};

    unsafe {
        let session = InternetOpenA(null(), 1, null(), null(), 0);
        let conn = InternetConnectA(
            session,
            b"local.invalid\0".as_ptr(),
            443,
            null(),
            null(),
            3,
            0,
            0,
        );
        let req = HttpOpenRequestA(
            conn,
            null(),
            b"/\0".as_ptr(),
            null(),
            null(),
            null(),
            0x0080_0000,
            0,
        );
        assert_ne!(req, 0);
        let host = b"https://LOCAL.invalid/test\0".as_ptr();
        let mut flags = 0xfe;
        let mut chain = null_mut();
        assert_eq!(
            InternetGetSecurityInfoByURLA(host, &mut chain, &mut flags),
            FALSE
        );
        assert_eq!(flags, 0xfe);
        assert_eq!(state::send_request_impl(req, None, null(), 0, 0, 0), TRUE);
        let ok = state::receive_with(req, false, |snap| {
            assert!(snap.wininet && snap.is_secure);
            Ok((
                state::HttpResponse {
                    version: "HTTP/1.1".into(),
                    status_code: 200,
                    status_text: "OK".into(),
                    headers: Vec::new(),
                    body: Vec::new(),
                    read_pos: 0,
                    peer_certificates: Some(
                        vec![TEST_LEAF_DER.to_vec(), TEST_CA_DER.to_vec()].into(),
                    ),
                },
                "https://local.invalid/".into(),
            ))
        });
        assert_eq!(ok, TRUE);
        for url in [
            "http://local.invalid/",
            "https://local.invalid:8443/",
            "https://other.invalid/",
        ] {
            let url = std::ffi::CString::new(url).unwrap();
            assert_eq!(
                InternetGetSecurityInfoByURLA(url.as_ptr().cast(), &mut chain, &mut flags),
                FALSE
            );
            assert!(chain.is_null());
            assert_eq!(flags, 0xfe);
        }
        assert_eq!(
            InternetGetSecurityInfoByURLA(host, &mut chain, &mut flags),
            TRUE
        );
        assert!(!chain.is_null());
        assert_eq!(flags, 0);
        assert_eq!(InternetCloseHandle(session), TRUE);
        assert_eq!(
            InternetGetSecurityInfoByURLA(host, null_mut(), &mut flags),
            FALSE
        );
        CertFreeCertificateChain(chain);
    }
}
