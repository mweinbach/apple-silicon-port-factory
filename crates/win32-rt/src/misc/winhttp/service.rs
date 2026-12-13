//! WinINet's non-HTTP handles use the HTTP provider's hierarchy, context
//! and close notifications. All protocol I/O happens outside the hierarchy
//! and global handle table. Only direct synchronous loopback sessions qualify.
//!
//! Handle layout, error codes and notifications follow Wine 12.0-rc2
//! include/wininet.h and dlls/wininet/{internet,ftp,gopher}.c. Copyright
//! 1999 Corel Corporation, 2000 Andreas Mohr, 2002 CodeWeavers Inc.,
//! Jaco Greeff and TransGaming Technologies Inc., 2003 Kirill Smelkov,
//! 2004 Mike McCormack for CodeWeavers and Kevin Koltzau, 2007 Hans
//! Leidekker, Ulrich Czekalla, Noureddine Jemmali. LGPL-2.1-or-later.

mod ftp;
mod gopher;
pub use ftp::{
    FtpCommandA, FtpCommandW, FtpCreateDirectoryA, FtpCreateDirectoryW, FtpDeleteFileA,
    FtpDeleteFileW, FtpFindFirstFileA, FtpFindFirstFileW, FtpGetCurrentDirectoryA,
    FtpGetCurrentDirectoryW, FtpGetFileA, FtpGetFileEx, FtpGetFileSize, FtpGetFileW, FtpOpenFileA,
    FtpOpenFileW, FtpPutFileA, FtpPutFileEx, FtpPutFileW, FtpRemoveDirectoryA, FtpRemoveDirectoryW,
    FtpRenameFileA, FtpRenameFileW, FtpSetCurrentDirectoryA, FtpSetCurrentDirectoryW,
};
pub use gopher::{
    GopherFindFirstFileA, GopherFindFirstFileW, GopherGetAttributeA, GopherGetAttributeW,
    GopherOpenFileA, GopherOpenFileW,
};

use super::callbacks::{self, Registration};
use super::state::{is_offline_mode, Timeouts, WinHttpHandle, HANDLES};
use crate::misc::wininet::{guest_text, loopback_address, set_response_error};
use crate::types::{err, BOOL, FALSE, TRUE};
use std::collections::VecDeque;
use std::io::{self, BufRead, Read};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const INCORRECT_TYPE: u32 = 12018;
const INCORRECT_STATE: u32 = 12019;
const CONNECTION_ERROR: u32 = 12030;
const EXTENDED_ERROR: u32 = 12003;
const MAX_DATA: usize = 32 * 1024 * 1024;
const MAX_ITEMS: usize = 32_768;
const MAX_LINE: usize = 8192;

pub(super) struct Handle {
    pub(super) parent: usize,
    pub(super) context: usize,
    pub(super) callback: Registration,
    object: Object,
}

#[derive(Clone, Copy)]
enum Protocol {
    Ftp,
    Gopher,
}

#[derive(Clone)]
enum Object {
    Ftp(Arc<ftp::Session>),
    Gopher(Endpoint),
    Listing(Protocol, Arc<Mutex<VecDeque<Item>>>),
    File(Protocol, Arc<Mutex<Body>>),
}

enum Body {
    Bytes {
        data: Vec<u8>,
        position: usize,
        _lease: Option<ftp::Lease>,
    },
    Upload(ftp::Upload),
}

enum Item {
    Ftp(ftp::Entry),
    Gopher(gopher::Entry),
}

impl Item {
    unsafe fn copy(&self, output: *mut u8, wide: bool) -> Result<(), u32> {
        match self {
            Self::Ftp(record) => record.copy(output, wide),
            Self::Gopher(record) => record.copy(output, wide),
        }
    }
}

impl Handle {
    pub(super) fn kind(&self) -> u32 {
        match &self.object {
            Object::Ftp(_) => 2,
            Object::Gopher(_) => 3,
            Object::Listing(Protocol::Ftp, _) => 5,
            Object::File(Protocol::Ftp, _) => 7,
            Object::Listing(Protocol::Gopher, _) => 9,
            Object::File(Protocol::Gopher, _) => 11,
        }
    }

    pub(super) fn finish(&self) -> Result<(), u32> {
        if let Object::File(_, file) = &self.object {
            let mut body = file.lock().map_err(|_| INCORRECT_STATE)?;
            if let Body::Upload(writer) = &mut *body {
                writer.finish()?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Endpoint {
    addr: SocketAddr,
    timeouts: Timeouts,
}

impl Endpoint {
    fn open(&self) -> Result<TcpStream, u32> {
        if is_offline_mode() {
            return Err(12163);
        }
        if !self.addr.ip().is_loopback() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let timeout =
            |n: i32| Duration::from_millis(if n > 0 { n.min(30_000) as u64 } else { 30_000 });
        let stream = TcpStream::connect_timeout(&self.addr, timeout(self.timeouts.connect_ms))
            .map_err(|e| match e.kind() {
                io::ErrorKind::TimedOut => 12002u32,
                _ => 12029u32,
            })?;
        stream
            .set_read_timeout(Some(timeout(self.timeouts.receive_ms)))
            .map_err(io_error)?;
        stream
            .set_write_timeout(Some(timeout(self.timeouts.send_ms)))
            .map_err(io_error)?;
        Ok(stream)
    }
}

fn io_error(error: io::Error) -> u32 {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => 12002,
        _ => CONNECTION_ERROR,
    }
}

// Enforce the limit before allocating. Protocol lines end at CRLF, and
// embedded control terminators are rejected rather than joined.
fn line(reader: &mut impl BufRead, invalid: u32) -> Result<String, u32> {
    let mut bytes = Vec::new();
    let n = reader
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut bytes)
        .map_err(io_error)?;
    if n == 0 {
        return Err(CONNECTION_ERROR);
    }
    if n > MAX_LINE || !bytes.ends_with(b"\r\n") {
        return Err(invalid);
    }
    bytes.truncate(n - 2);
    if bytes.iter().any(|&b| matches!(b, b'\r' | 0)) {
        return Err(invalid);
    }
    String::from_utf8(bytes).map_err(|_| invalid)
}

fn read_body(input: impl Read) -> Result<Vec<u8>, u32> {
    let mut data = Vec::new();
    input
        .take(MAX_DATA as u64 + 1)
        .read_to_end(&mut data)
        .map_err(io_error)?;
    if data.len() > MAX_DATA {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    Ok(data)
}

fn fail(code: u32) -> BOOL {
    if code == EXTENDED_ERROR {
        // The FTP response producer already saved the multiline server text.
        crate::teb::set_last_error(code);
    } else {
        set_response_error(code);
    }
    FALSE
}

fn boolean(result: Result<(), u32>) -> BOOL {
    match result {
        Ok(()) => {
            crate::teb::set_last_error(0);
            TRUE
        }
        Err(code) => fail(code),
    }
}

fn handle(result: Result<usize, u32>) -> usize {
    match result {
        Ok(id) => {
            crate::teb::set_last_error(0);
            id
        }
        Err(code) => {
            fail(code);
            0
        }
    }
}

fn object(id: usize) -> Result<Object, u32> {
    HANDLES
        .with(id, |h| match h {
            WinHttpHandle::Service(handle) => Ok(handle.object.clone()),
            _ => Err(INCORRECT_TYPE),
        })
        .unwrap_or(Err(err::ERROR_INVALID_HANDLE))
}

fn insert(parent: usize, context: usize, object: Object) -> Result<usize, u32> {
    let callback = HANDLES
        .with(parent, |h| h.callback().inherit())
        .ok_or(err::ERROR_INVALID_HANDLE)?;
    let id = callbacks::insert_child(WinHttpHandle::Service(Handle {
        parent,
        context,
        callback,
        object,
    }));
    if id == 0 || !HANDLES.contains(id) {
        return Err(12017);
    }
    Ok(id)
}

pub(super) unsafe fn connect(
    session: usize,
    host: *const u8,
    port: u16,
    named: bool,
    service: u32,
    flags: u32,
    context: usize,
    wide: bool,
) -> usize {
    let start = || -> Result<usize, u32> {
        if !matches!(service, 1 | 2) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let host = guest_text(host, wide)?;
        if host.is_empty() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let ip = loopback_address(&host).ok_or(err::ERROR_NOT_SUPPORTED)?;
        if named || (service == 1 && flags != 0x0800_0000) || (service == 2 && flags != 0) {
            // FTP must explicitly request passive mode. Active connections,
            // proxy transports and credential-bearing sessions are unavailable.
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let timeouts = HANDLES
            .with(session, |obj| match obj {
                WinHttpHandle::Session(s) if s.callback.wininet() => {
                    if !s.direct || s.callback.asynchronous {
                        return Err(err::ERROR_NOT_SUPPORTED);
                    }
                    obj.timeouts().ok_or(INCORRECT_TYPE)
                }
                _ => Err(INCORRECT_TYPE),
            })
            .unwrap_or(Err(err::ERROR_INVALID_HANDLE))?;
        if is_offline_mode() {
            return Err(12163);
        }
        let port = match (port, service) {
            (0, 1) => 21,
            (0, 2) => 70,
            _ => port,
        };
        let peer = Endpoint {
            addr: SocketAddr::new(ip, port),
            timeouts,
        };
        let object = if service == 1 {
            Object::Ftp(ftp::Session::connect(peer)?)
        } else {
            // Gopher connects once per selector, not at session creation.
            Object::Gopher(peer)
        };
        insert(session, context, object)
    };
    handle(start())
}

unsafe fn listing(
    parent: usize,
    context: usize,
    protocol: Protocol,
    mut items: VecDeque<Item>,
    output: *mut u8,
    wide: bool,
) -> Result<usize, u32> {
    let first = items.pop_front().ok_or(err::ERROR_NO_MORE_FILES)?;
    if !output.is_null() {
        first.copy(output, wide)?;
    }
    insert(
        parent,
        context,
        Object::Listing(protocol, Arc::new(Mutex::new(items))),
    )
}

unsafe fn next(id: usize, output: *mut u8, wide: bool) -> Result<(), u32> {
    let Object::Listing(_, cursor) = object(id)? else {
        return Err(INCORRECT_TYPE);
    };
    if output.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut items = cursor.lock().map_err(|_| INCORRECT_STATE)?;
    let entry = items.front().ok_or(err::ERROR_NO_MORE_FILES)?;
    entry.copy(output, wide)?;
    items.pop_front();
    Ok(())
}

pub unsafe extern "win64" fn InternetFindNextFileA(id: usize, out: *mut u8) -> BOOL {
    boolean(next(id, out, false))
}

pub unsafe extern "win64" fn InternetFindNextFileW(id: usize, out: *mut u8) -> BOOL {
    boolean(next(id, out, true))
}

fn file(parent: usize, context: usize, protocol: Protocol, body: Body) -> Result<usize, u32> {
    insert(
        parent,
        context,
        Object::File(protocol, Arc::new(Mutex::new(body))),
    )
}

fn on_file(id: usize, op: impl FnOnce(&mut Body) -> Result<(), u32>) -> Option<BOOL> {
    let object = object(id).ok()?;
    let Object::File(_, file) = object else {
        return Some(fail(INCORRECT_TYPE));
    };
    let result = match file.lock() {
        Ok(mut data) => op(&mut data),
        Err(_) => Err(INCORRECT_STATE),
    };
    Some(boolean(result))
}

pub(super) unsafe fn read(id: usize, out: *mut u8, len: u32, count: *mut u32) -> Option<BOOL> {
    on_file(id, |body| {
        let Body::Bytes { data, position, .. } = body else {
            return Err(INCORRECT_STATE);
        };
        let take = data.len().saturating_sub(*position).min(len as usize);
        if out.is_null() || count.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        std::ptr::copy_nonoverlapping(data.as_ptr().add(*position), out, take);
        *position += take;
        count.write_unaligned(take as u32);
        Ok(())
    })
}

pub(super) unsafe fn write(id: usize, data: *const u8, len: u32, count: *mut u32) -> Option<BOOL> {
    on_file(id, |body| {
        let Body::Upload(writer) = body else {
            return Err(INCORRECT_STATE);
        };
        if (len != 0 && data.is_null()) || count.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if len as usize > MAX_DATA {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let bytes = if len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(data, len as usize)
        };
        writer.write(bytes)?;
        count.write_unaligned(len);
        Ok(())
    })
}

pub(super) unsafe fn available(
    id: usize,
    out: *mut u32,
    flags: u32,
    context: usize,
) -> Option<BOOL> {
    on_file(id, |body| {
        if out.is_null() || flags != 0 || context != 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let Body::Bytes { data, position, .. } = body else {
            return Err(INCORRECT_STATE);
        };
        out.write_unaligned(data.len().saturating_sub(*position) as u32);
        Ok(())
    })
}
