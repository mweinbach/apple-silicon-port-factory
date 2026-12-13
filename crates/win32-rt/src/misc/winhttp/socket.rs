//! Synchronous, direct, loopback-only WinHTTP WebSockets.
//! The WinHTTP ABI, handle transition, and close-status conventions follow
//! Wine 12.0-rc2 dlls/winhttp/{socket,request}.c (Copyright 2004 Mike
//! McCormack, 2006 Rob Shearman, 2008 and 2011 Hans Leidekker for CodeWeavers,
//! 2009 Juan Lang). LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and
//! THIRD_PARTY_NOTICES.md. Framing and handshake use RFC 6455 §§4–7.

mod frames;

use super::callbacks::{self, Registration};
use super::http::{self, RequestSnapshot};
use super::state::*;
use crate::misc::websocket::compute_ws_accept;
use crate::net_tls::{base64_encode, HttpStream};
use crate::types::err;
use std::io::BufReader;
use std::net::{IpAddr, Shutdown, TcpStream};
use std::ptr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) const OPTION_UPGRADE: u32 = 114;
const ERROR_INVALID_OPERATION: u32 = 4317;
const INVALID_RESPONSE: u32 = ERROR_WINHTTP_INVALID_SERVER_RESPONSE;
type Reader = Box<BufReader<HttpStream>>;

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    unsafe { libc::arc4random_buf(bytes.as_mut_ptr().cast(), bytes.len()) };
    bytes
}

pub(super) enum Upgrade {
    Off,
    Requested,
    Sent(String),
    Exchanging,
    Ready(Reader),
    Done,
}

impl Upgrade {
    pub(super) fn enabled(&self) -> bool {
        !matches!(self, Self::Off)
    }

    pub(super) fn busy(&self) -> bool {
        matches!(self, Self::Sent(_) | Self::Exchanging | Self::Ready(_))
    }

    pub(super) fn begin_receive(&mut self) -> Result<Option<String>, u32> {
        match self {
            Self::Off => Ok(None),
            Self::Sent(key) => {
                let key = std::mem::take(key);
                *self = Self::Exchanging;
                Ok(Some(key))
            }
            _ => Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE),
        }
    }
}

fn local_host(host: &str) -> Result<String, u32> {
    if host.eq_ignore_ascii_case("localhost") {
        return Ok("127.0.0.1".into());
    }
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    match host.parse::<IpAddr>() {
        Ok(ip) if ip.is_loopback() => Ok(ip.to_string()),
        _ => Err(err::ERROR_NOT_SUPPORTED),
    }
}

pub(super) fn enable(req: &mut RequestState, buffer: *const u8, size: u32) -> Result<(), u32> {
    if req.callback.wininet() {
        return Err(ERROR_WINHTTP_INVALID_OPTION);
    }
    if !buffer.is_null() || size != 0 || req.verb != "GET" || req.version != "HTTP/1.1" {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if req.sent {
        return Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
    }
    if req.callback.asynchronous || req.is_secure {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    local_host(&req.host)?;
    req.upgrade = Upgrade::Requested;
    Ok(())
}

pub(super) fn prepare(
    req: &RequestState,
    extra: &mut Vec<(String, String)>,
    has_body: bool,
) -> Result<Upgrade, u32> {
    if !req.upgrade.enabled() {
        return Ok(Upgrade::Off);
    }
    if req.upgrade.busy() {
        return Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
    }
    if has_body
        || req
            .path
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let reserved = [
        "Host",
        "Connection",
        "Upgrade",
        "Transfer-Encoding",
        "Content-Length",
        "Authorization",
        "Cookie",
        "Cookie2",
        "Proxy-Authorization",
        "Sec-WebSocket-Key",
        "Sec-WebSocket-Version",
        "Sec-WebSocket-Extensions",
        "Sec-WebSocket-Accept",
    ];
    for (name, value) in req.headers.iter().chain(extra.iter()) {
        if name.bytes().any(|b| b <= b' ' || b >= 127 || b == b':')
            || value.contains(['\r', '\n'])
            || reserved
                .iter()
                .any(|field| name.eq_ignore_ascii_case(field))
        {
            return Err(ERROR_WINHTTP_INVALID_HEADER);
        }
    }
    let key = base64_encode(&random::<16>());
    extra.extend([
        ("Connection".into(), "Upgrade".into()),
        ("Upgrade".into(), "websocket".into()),
        ("Sec-WebSocket-Key".into(), key.clone()),
        ("Sec-WebSocket-Version".into(), "13".into()),
    ]);
    Ok(Upgrade::Sent(key))
}

fn fields<'a>(headers: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> {
    headers
        .iter()
        .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
}

fn handshake(req: &[(String, String)], response: &HttpResponse, key: &str) -> Result<(), u32> {
    let headers = &response.headers;
    let token = |name: &str, expected: &str| {
        fields(headers, name)
            .flat_map(|s| s.split(','))
            .any(|s| s.trim().eq_ignore_ascii_case(expected))
    };
    let mut accept = fields(headers, "Sec-WebSocket-Accept");
    if response.version != "HTTP/1.1"
        || !token("Upgrade", "websocket")
        || !token("Connection", "Upgrade")
        || token("Connection", "close")
        || accept.next() != Some(compute_ws_accept(key).as_str())
        || accept.next().is_some()
        || fields(headers, "Sec-WebSocket-Extensions").next().is_some()
    {
        return Err(INVALID_RESPONSE);
    }
    let mut protocols = fields(headers, "Sec-WebSocket-Protocol");
    if let Some(selected) = protocols.next() {
        if selected.is_empty()
            || protocols.next().is_some()
            || !fields(req, "Sec-WebSocket-Protocol")
                .flat_map(|s| s.split(','))
                .any(|s| s.trim() == selected)
        {
            return Err(INVALID_RESPONSE);
        }
    }
    Ok(())
}

pub(super) fn exchange(
    snap: RequestSnapshot,
    key: &str,
) -> Result<(HttpResponse, String, Option<Reader>), u32> {
    if is_offline_mode() {
        return Err(ERROR_WINHTTP_CANNOT_CONNECT);
    }
    let host = local_host(&snap.host)?;
    let mut stream = None;
    let response = http::send_single_http_request(
        &host,
        snap.port,
        false,
        &snap.verb,
        &snap.path,
        &snap.version,
        &snap.user_agent,
        &snap.headers,
        &[],
        snap.timeouts,
        0,
        0,
        false,
        Some(&mut stream),
    )?;
    if response.status_code == 101 {
        handshake(&snap.headers, &response, key)?;
    }
    // Never follow an HTTP redirect during an upgrade.
    let url = format_url(false, &snap.host, snap.port, &snap.path);
    Ok((response, url, stream.map(Box::new)))
}

pub(super) struct Socket {
    pub(super) parent: usize,
    pub(super) context: usize,
    pub(super) callback: Registration,
    link: Arc<Link>,
}

// Operations hold an Arc to the I/O state. Closing the handle still cancels
// blocked reads, without holding the global handle table across any I/O.
impl Drop for Socket {
    fn drop(&mut self) {
        self.link.abort();
    }
}

struct Link {
    input: Mutex<(Reader, frames::Decoder)>,
    output: Mutex<(TcpStream, frames::Encoder)>,
    cancel: TcpStream,
}

impl Link {
    fn new(reader: Reader) -> Result<Self, u32> {
        let clone = || {
            reader
                .get_ref()
                .tcp()
                .try_clone()
                .map_err(|e| http::map_io_error(&e))
        };
        let cancel = clone()?;
        let writer = clone()?;
        Ok(Self {
            input: Mutex::new((reader, frames::Decoder::default())),
            output: Mutex::new((writer, frames::Encoder::default())),
            cancel,
        })
    }

    fn abort(&self) {
        let _ = self.cancel.shutdown(Shutdown::Both);
    }

    fn receive(&self, len: u32, closing: bool) -> Result<(u32, Vec<u8>), u32> {
        let mut input = self.input.try_lock().map_err(|_| ERROR_INVALID_OPERATION)?;
        let (reader, decoder) = &mut *input;
        if decoder.close.is_some() {
            return if closing {
                Ok((4, Vec::new()))
            } else {
                Err(ERROR_INVALID_OPERATION)
            };
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if closing {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    self.abort();
                    return Err(ERROR_WINHTTP_TIMEOUT);
                }
                reader
                    .get_ref()
                    .set_read_timeout(Some(remaining))
                    .map_err(|e| http::map_io_error(&e))?;
            }
            let read = decoder.read(reader, len, |pong| {
                let mut output = self.output.lock().map_err(|_| ERROR_INVALID_OPERATION)?;
                let (writer, _) = &mut *output;
                frames::write(writer, 0x8a, pong)
            });
            match read {
                Err(code) => {
                    self.abort();
                    return Err(code);
                }
                Ok(Some(value)) if !closing || value.0 == 4 => return Ok(value),
                _ => {}
            }
        }
    }
}

fn lookup(id: usize) -> Result<Arc<Link>, u32> {
    HANDLES
        .with(id, |obj| match obj {
            WinHttpHandle::Socket(socket) => Ok(socket.link.clone()),
            _ => Err(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE),
        })
        .unwrap_or(Err(ERROR_INVALID_HANDLE))
}

pub unsafe extern "win64" fn WinHttpWebSocketCompleteUpgrade(
    request: usize,
    context: usize,
) -> usize {
    let result = HANDLES.with_mut(request, |obj| {
        let WinHttpHandle::Request(req) = obj else {
            return Err(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE);
        };
        if !matches!(req.upgrade, Upgrade::Ready(_)) {
            return Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
        }
        let Upgrade::Ready(reader) = std::mem::replace(&mut req.upgrade, Upgrade::Done) else {
            unreachable!()
        };
        Ok((reader, req.callback.inherit()))
    });
    let opened = result
        .unwrap_or(Err(ERROR_INVALID_HANDLE))
        .and_then(|(reader, callback)| {
            let id = callbacks::insert_child(WinHttpHandle::Socket(Socket {
                parent: request,
                context,
                callback,
                link: Arc::new(Link::new(reader)?),
            }));
            if id != 0 && HANDLES.contains(id) {
                Ok(id)
            } else {
                Err(ERROR_WINHTTP_OPERATION_CANCELLED)
            }
        });
    match opened {
        Ok(id) => {
            crate::teb::set_last_error(0);
            id
        }
        Err(code) => {
            crate::teb::set_last_error(code);
            0
        }
    }
}

pub unsafe extern "win64" fn WinHttpWebSocketSend(
    socket: usize,
    kind: u32,
    data: *const u8,
    size: u32,
) -> u32 {
    if (size != 0 && data.is_null()) || kind > 3 {
        return ERROR_INVALID_PARAMETER;
    }
    lookup(socket)
        .and_then(|link| {
            let mut output = link
                .output
                .try_lock()
                .map_err(|_| ERROR_INVALID_OPERATION)?;
            let (writer, encoder) = &mut *output;
            let bytes = if size == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(data, size as usize)
            };
            encoder.send(writer, kind, bytes)
        })
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn WinHttpWebSocketReceive(
    socket: usize,
    data: *mut u8,
    size: u32,
    count: *mut u32,
    kind: *mut u32,
) -> u32 {
    if data.is_null() || size == 0 || count.is_null() || kind.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match lookup(socket).and_then(|link| link.receive(size, false)) {
        Ok((buffer_type, bytes)) => {
            ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
            ptr::write_unaligned(count, bytes.len() as u32);
            ptr::write_unaligned(kind, buffer_type);
            0
        }
        Err(code) => code,
    }
}

unsafe fn close(socket: usize, status: u16, reason: *const u8, size: u32, wait: bool) -> u32 {
    if size > 123 || (size != 0 && reason.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    lookup(socket)
        .and_then(|link| {
            let mut output = link
                .output
                .try_lock()
                .map_err(|_| ERROR_INVALID_OPERATION)?;
            let (writer, encoder) = &mut *output;
            let bytes = if size == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(reason, size as usize)
            };
            encoder.close(writer, status, bytes, wait)?;
            drop(output);
            if wait {
                let result = link.receive(65536, true);
                link.abort();
                result?;
            }
            Ok(())
        })
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn WinHttpWebSocketShutdown(
    socket: usize,
    status: u16,
    reason: *const u8,
    size: u32,
) -> u32 {
    close(socket, status, reason, size, false)
}

pub unsafe extern "win64" fn WinHttpWebSocketClose(
    socket: usize,
    status: u16,
    reason: *const u8,
    size: u32,
) -> u32 {
    close(socket, status, reason, size, true)
}

pub unsafe extern "win64" fn WinHttpWebSocketQueryCloseStatus(
    socket: usize,
    status: *mut u16,
    reason: *mut u8,
    size: u32,
    consumed: *mut u32,
) -> u32 {
    if status.is_null() || consumed.is_null() || (size != 0 && reason.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    lookup(socket)
        .and_then(|link| {
            let input = link.input.try_lock().map_err(|_| ERROR_INVALID_OPERATION)?;
            let (code, bytes) = input.1.close.as_ref().ok_or(ERROR_INVALID_OPERATION)?;
            ptr::write_unaligned(status, *code);
            ptr::write_unaligned(consumed, bytes.len() as u32);
            if bytes.len() > size as usize {
                return Err(ERROR_INSUFFICIENT_BUFFER);
            }
            if !bytes.is_empty() {
                ptr::copy_nonoverlapping(bytes.as_ptr(), reason, bytes.len());
            }
            Ok(())
        })
        .err()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_checks_accept_and_protocol_selection_before_exposing_stream() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let mut response = HttpResponse {
            peer_certificates: None,
            version: "HTTP/1.1".to_string(),
            status_code: 101,
            status_text: "Switching Protocols".into(),
            headers: vec![
                ("Upgrade".into(), "WebSocket".into()),
                ("connection".into(), "keep-alive, Upgrade".into()),
                (
                    "Sec-WebSocket-Accept".into(),
                    "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".into(),
                ),
            ],
            body: Vec::new(),
            read_pos: 0,
        };
        assert_eq!(handshake(&[], &response, key), Ok(()));
        assert_eq!(handshake(&[], &response, "wrong"), Err(INVALID_RESPONSE));
        response.headers.push(response.headers[2].clone());
        assert_eq!(handshake(&[], &response, key), Err(INVALID_RESPONSE));
        response.headers.pop();
        let protocol = ("Sec-WebSocket-Protocol".to_owned(), "chat".to_owned());
        response.headers.push(protocol.clone());
        assert_eq!(handshake(&[], &response, key), Err(INVALID_RESPONSE));
        assert_eq!(handshake(&[protocol], &response, key), Ok(()));
        assert_eq!(local_host("example.invalid"), Err(err::ERROR_NOT_SUPPORTED));
        assert_eq!(local_host("[::1]").as_deref(), Ok("::1"));
    }
}
