//! Synchronous anonymous loopback FTP, limited to passive data sockets on
//! the control peer. WinINet validation and reply mapping adapted from Wine
//! 12.0-rc2 dlls/wininet/ftp.c. Copyright 1999 Corel Corporation, 2000
//! Andreas Mohr, 2002 Jaco Greeff, 2004 Mike McCormack for CodeWeavers and
//! Kevin Koltzau, 2007 Hans Leidekker, Ulrich Czekalla, Noureddine Jemmali.
//! LGPL-2.1-or-later. Wire formats follow RFC 959, RFC 2428 and RFC 3659.

mod directory;
mod local;

use super::*;
use crate::misc::wininet::set_server_response;
use crate::types::{LPCSTR, LPCWSTR, LPSTR, LPWSTR};
pub(super) use directory::Entry;
use std::io::{BufReader, Write};
use std::net::Shutdown;
use std::sync::atomic::{AtomicBool, Ordering};

const TRANSFER_IN_PROGRESS: u32 = 12110;
const NO_PASSIVE_MODE: u32 = 12112;
const BAD_REPLY: u32 = 12152;
const READ: u32 = 0x8000_0000;
const WRITE: u32 = 0x4000_0000;

fn transfer_type(flags: u32) -> Result<&'static str, u32> {
    // Automatic cache reads/writes are disabled for FTP.
    if flags & !0x8400_0003 != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    match flags & 3 {
        0 | 2 => Ok("TYPE I"),
        1 => Ok("TYPE A"),
        _ => Err(err::ERROR_INVALID_PARAMETER),
    }
}

unsafe fn argument(input: *const u8, wide: bool) -> Result<String, u32> {
    let value = guest_text(input, wide)?;
    if value.is_empty() || value.len() > 2048 || value.chars().any(char::is_control) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !value.is_ascii() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(value)
}

struct Reply {
    code: u16,
    text: String,
}

impl Reply {
    fn read(input: &mut impl BufRead) -> Result<Self, u32> {
        let mut text = line(input, BAD_REPLY)?;
        let tag = text.get(..3).ok_or(BAD_REPLY)?.to_string();
        let code = tag.parse::<u16>().map_err(|_| BAD_REPLY)?;
        if !(100..=599).contains(&code) {
            return Err(BAD_REPLY);
        }
        match text.as_bytes().get(3) {
            Some(b' ') | None => (),
            Some(b'-') => {
                let end = format!("{tag} ");
                loop {
                    let part = line(input, BAD_REPLY)?;
                    if text.len() + part.len() + 2 > 65536 {
                        return Err(BAD_REPLY);
                    }
                    text.push_str("\r\n");
                    text.push_str(&part);
                    if part.starts_with(&end) {
                        break;
                    }
                }
            }
            _ => return Err(BAD_REPLY),
        }
        Ok(Self { code, text })
    }

    fn expect(self, codes: &[u16]) -> Result<String, u32> {
        if codes.contains(&self.code) {
            return Ok(self.text);
        }
        let code = match self.code {
            425 => 12029,
            426 => 12030,
            530 => 12015,
            _ => EXTENDED_ERROR,
        };
        if code == EXTENDED_ERROR {
            set_server_response(code, self.text);
        }
        Err(code)
    }
}

pub(super) struct Session {
    peer: Endpoint,
    control: Mutex<BufReader<TcpStream>>,
    busy: AtomicBool,
}

impl Session {
    pub(super) fn connect(peer: Endpoint) -> Result<Arc<Self>, u32> {
        let mut control = BufReader::new(peer.open()?);
        let greeting = Reply::read(&mut control)?;
        if greeting.code == 120 {
            Reply::read(&mut control)?.expect(&[220])?;
        } else {
            greeting.expect(&[220])?;
        }
        let session = Arc::new(Self {
            peer,
            control: Mutex::new(control),
            busy: AtomicBool::new(false),
        });
        // Fixed anonymous protocol exchange. No supplied credentials, host
        // account data or machine identifiers are sent to the loopback peer.
        let login = session.command("USER anonymous")?;
        if login.code == 331 {
            session.command("PASS anonymous@")?.expect(&[230])?;
        } else {
            login.expect(&[230])?;
        }
        Ok(session)
    }

    fn command(&self, text: &str) -> Result<Reply, u32> {
        if is_offline_mode() {
            return Err(12163);
        }
        if text.len() > MAX_LINE - 2 || text.chars().any(char::is_control) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let mut stream = self.control.lock().map_err(|_| CONNECTION_ERROR)?;
        let result = (|| {
            stream
                .get_mut()
                .write_all(text.as_bytes())
                .map_err(io_error)?;
            stream.get_mut().write_all(b"\r\n").map_err(io_error)?;
            Reply::read(&mut *stream)
        })();
        if result.is_err() {
            let _ = stream.get_ref().shutdown(Shutdown::Both);
        }
        result
    }

    fn finish(&self) -> Result<(), u32> {
        let mut stream = self.control.lock().map_err(|_| CONNECTION_ERROR)?;
        let result = Reply::read(&mut *stream).and_then(|reply| reply.expect(&[226, 250]));
        if result.is_err() {
            let _ = stream.get_ref().shutdown(Shutdown::Both);
        }
        result.map(|_| ())
    }

    fn abort(&self) {
        if let Ok(stream) = self.control.lock() {
            let _ = stream.get_ref().shutdown(Shutdown::Both);
        }
    }

    fn passive(&self) -> Result<TcpStream, u32> {
        let mut data = self.peer;
        let reply = self.command("EPSV")?;
        let port = if reply.code == 229 {
            epsv_port(&reply.text)?
        } else if matches!(reply.code, 500..=502 | 504 | 522) && self.peer.addr.is_ipv4() {
            let answer = self.command("PASV")?;
            if answer.code != 227 {
                return Err(NO_PASSIVE_MODE);
            }
            pasv_port(&answer.text, self.peer.addr)?
        } else {
            return Err(NO_PASSIVE_MODE);
        };
        data.addr.set_port(port);
        data.open()
    }

    fn start(&self, verb: &str, flags: u32) -> Result<TcpStream, u32> {
        self.command(transfer_type(flags)?)?.expect(&[200])?;
        let data = self.passive()?;
        self.command(verb)?.expect(&[125, 150])?;
        Ok(data)
    }

    fn download(&self, verb: &str, flags: u32) -> Result<Vec<u8>, u32> {
        let stream = self.start(verb, flags)?;
        let body = read_body(stream).inspect_err(|_| self.abort())?;
        self.finish()?;
        Ok(body)
    }
}

fn tuple(reply: &str) -> Result<&str, u32> {
    reply
        .rsplit_once('(')
        .and_then(|(_, v)| v.split_once(')'))
        .map(|(v, _)| v)
        .ok_or(NO_PASSIVE_MODE)
}

fn epsv_port(reply: &str) -> Result<u16, u32> {
    let target = tuple(reply)?;
    let sep = target
        .chars()
        .next()
        .filter(|c| c.is_ascii_graphic())
        .ok_or(NO_PASSIVE_MODE)?;
    let mut tokens = target.split(sep);
    if tokens.next() != Some("") || tokens.next() != Some("") || tokens.next() != Some("") {
        return Err(NO_PASSIVE_MODE);
    }
    let port = tokens
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .ok_or(NO_PASSIVE_MODE)?;
    if tokens.next() != Some("") || tokens.next().is_some() {
        return Err(NO_PASSIVE_MODE);
    }
    Ok(port)
}

fn pasv_port(reply: &str, control: SocketAddr) -> Result<u16, u32> {
    let mut data = [0u8; 6];
    let mut values = tuple(reply)?.split(',');
    for byte in data.iter_mut() {
        *byte = values
            .next()
            .and_then(|s| s.trim().parse().ok())
            .ok_or(NO_PASSIVE_MODE)?;
    }
    let host = std::net::Ipv4Addr::new(data[0], data[1], data[2], data[3]);
    let port = u16::from_be_bytes([data[4], data[5]]);
    if values.next().is_some() || port == 0 || !host.is_loopback() || control.ip() != host {
        return Err(NO_PASSIVE_MODE);
    }
    Ok(port)
}

// A published FTP stream holds the transfer slot until InternetCloseHandle,
// including when the incoming body is already buffered.
pub(super) struct Lease(Arc<Session>);

impl Lease {
    fn acquire(handle: usize) -> Result<Self, u32> {
        let Object::Ftp(session) = object(handle)? else {
            return Err(INCORRECT_TYPE);
        };
        if session.busy.swap(true, Ordering::AcqRel) {
            return Err(TRANSFER_IN_PROGRESS);
        }
        Ok(Self(session))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

pub(super) struct Upload {
    lease: Lease,
    data: Option<TcpStream>,
    count: u64,
}

impl Upload {
    fn start(lease: Lease, name: &str, flags: u32) -> Result<Self, u32> {
        let data = lease.0.start(&format!("STOR {name}"), flags)?;
        Ok(Self {
            lease,
            data: Some(data),
            count: 0,
        })
    }

    pub(super) fn write(&mut self, bytes: &[u8]) -> Result<(), u32> {
        if is_offline_mode() {
            return Err(12163);
        }
        let stream = self.data.as_mut().ok_or(INCORRECT_STATE)?;
        if let Err(error) = stream.write_all(bytes) {
            self.lease.0.abort();
            self.data = None;
            return Err(io_error(error));
        }
        self.count += bytes.len() as u64;
        Ok(())
    }

    pub(super) fn finish(&mut self) -> Result<(), u32> {
        if let Some(stream) = self.data.take() {
            let _ = stream.shutdown(Shutdown::Write);
            drop(stream);
            self.lease.0.finish()?;
        }
        Ok(())
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        if self.data.is_some() {
            self.lease.0.abort();
        }
    }
}

unsafe fn simple(
    handle: usize,
    input: *const u8,
    wide: bool,
    verb: &str,
    expected: &[u16],
) -> BOOL {
    let run = || {
        let session = Lease::acquire(handle)?;
        let path = argument(input, wide)?;
        session
            .0
            .command(&format!("{verb} {path}"))?
            .expect(expected)?;
        Ok(())
    };
    boolean(run())
}

pub unsafe extern "win64" fn FtpSetCurrentDirectoryA(h: usize, path: LPCSTR) -> BOOL {
    simple(h, path, false, "CWD", &[250])
}

pub unsafe extern "win64" fn FtpSetCurrentDirectoryW(h: usize, path: LPCWSTR) -> BOOL {
    simple(h, path.cast(), true, "CWD", &[250])
}

pub unsafe extern "win64" fn FtpCreateDirectoryA(h: usize, path: LPCSTR) -> BOOL {
    simple(h, path, false, "MKD", &[257, 250])
}

pub unsafe extern "win64" fn FtpCreateDirectoryW(h: usize, path: LPCWSTR) -> BOOL {
    simple(h, path.cast(), true, "MKD", &[257, 250])
}

pub unsafe extern "win64" fn FtpRemoveDirectoryA(h: usize, path: LPCSTR) -> BOOL {
    simple(h, path, false, "RMD", &[250])
}

pub unsafe extern "win64" fn FtpRemoveDirectoryW(h: usize, path: LPCWSTR) -> BOOL {
    simple(h, path.cast(), true, "RMD", &[250])
}

pub unsafe extern "win64" fn FtpDeleteFileA(h: usize, path: LPCSTR) -> BOOL {
    simple(h, path, false, "DELE", &[250])
}

pub unsafe extern "win64" fn FtpDeleteFileW(h: usize, path: LPCWSTR) -> BOOL {
    simple(h, path.cast(), true, "DELE", &[250])
}

unsafe fn rename(h: usize, old: *const u8, new: *const u8, wide: bool) -> Result<(), u32> {
    let session = Lease::acquire(h)?;
    let from = argument(old, wide)?;
    let to = argument(new, wide)?;
    session.0.command(&format!("RNFR {from}"))?.expect(&[350])?;
    session.0.command(&format!("RNTO {to}"))?.expect(&[250])?;
    Ok(())
}

pub unsafe extern "win64" fn FtpRenameFileA(h: usize, old: LPCSTR, new: LPCSTR) -> BOOL {
    boolean(rename(h, old, new, false))
}

pub unsafe extern "win64" fn FtpRenameFileW(h: usize, old: LPCWSTR, new: LPCWSTR) -> BOOL {
    boolean(rename(h, old.cast(), new.cast(), true))
}

fn current_path(response: &str) -> Result<String, u32> {
    let (_, tail) = response.split_once('"').ok_or(BAD_REPLY)?;
    let mut path = String::new();
    let mut chars = tail.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            if chars.peek() != Some(&'"') {
                return Ok(path);
            }
            chars.next();
        }
        if c.is_control() {
            return Err(BAD_REPLY);
        }
        path.push(c);
    }
    Err(BAD_REPLY)
}

unsafe fn current(h: usize, out: *mut u8, len: *mut u32, wide: bool) -> Result<(), u32> {
    let lease = Lease::acquire(h)?;
    if len.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let path = current_path(&lease.0.command("PWD")?.expect(&[257])?)?;
    let count = if wide {
        path.encode_utf16().count()
    } else {
        path.len()
    };
    let cap = len.read_unaligned() as usize;
    if out.is_null() || cap <= count {
        len.write_unaligned(count as u32 + 1);
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if wide {
        crate::strings::write_wide_z(out.cast(), cap, &path);
    } else {
        crate::strings::write_ansi_z(out, cap, &path);
    }
    len.write_unaligned(count as u32);
    Ok(())
}

pub unsafe extern "win64" fn FtpGetCurrentDirectoryA(h: usize, out: LPSTR, len: *mut u32) -> BOOL {
    boolean(current(h, out, len, false))
}

pub unsafe extern "win64" fn FtpGetCurrentDirectoryW(h: usize, out: LPWSTR, len: *mut u32) -> BOOL {
    boolean(current(h, out.cast(), len, true))
}

unsafe fn open(
    h: usize,
    name: *const u8,
    access: u32,
    flags: u32,
    context: usize,
    wide: bool,
) -> Result<usize, u32> {
    let lease = Lease::acquire(h)?;
    let path = argument(name, wide)?;
    let body = match access {
        READ => {
            let data = lease.0.download(&format!("RETR {path}"), flags)?;
            Body::Bytes {
                data,
                position: 0,
                _lease: Some(lease),
            }
        }
        WRITE => Body::Upload(Upload::start(lease, &path, flags)?),
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    };
    file(h, context, Protocol::Ftp, body)
}

pub unsafe extern "win64" fn FtpOpenFileA(
    h: usize,
    name: LPCSTR,
    access: u32,
    flags: u32,
    context: usize,
) -> usize {
    handle(open(h, name, access, flags, context, false))
}

pub unsafe extern "win64" fn FtpOpenFileW(
    h: usize,
    name: LPCWSTR,
    access: u32,
    flags: u32,
    context: usize,
) -> usize {
    handle(open(h, name.cast(), access, flags, context, true))
}

pub unsafe extern "win64" fn FtpGetFileSize(id: usize, high: *mut u32) -> u32 {
    let size = || -> Result<u64, u32> {
        let Object::File(Protocol::Ftp, file) = object(id)? else {
            return Err(INCORRECT_TYPE);
        };
        let body = file.lock().map_err(|_| INCORRECT_STATE)?;
        Ok(match &*body {
            Body::Bytes { data, .. } => data.len() as u64,
            Body::Upload(writer) => writer.count,
        })
    };
    match size() {
        Ok(n) => {
            if !high.is_null() {
                high.write_unaligned((n >> 32) as u32);
            }
            crate::teb::set_last_error(0);
            n as u32
        }
        Err(status) => {
            fail(status);
            u32::MAX
        }
    }
}

// Do not pass arbitrary command strings through to a user-selected port.
// Only a small set of FTP metadata commands is allowed here. Dedicated
// transfer APIs own all file transfers and control/data-channel transitions.
unsafe fn command(
    h: usize,
    expect_data: BOOL,
    flags: u32,
    text: *const u8,
    context: usize,
    output: *mut usize,
    wide: bool,
) -> Result<(), u32> {
    let command = argument(text, wide)?;
    if output.is_null() && expect_data != FALSE {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let lease = Lease::acquire(h)?;
    transfer_type(flags)?;
    let (name, arg) = command.split_once(' ').unwrap_or((&command, ""));
    let verb = name.to_ascii_uppercase();
    let data = matches!(verb.as_str(), "LIST" | "NLST" | "MLSD");
    if data != (expect_data != FALSE) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if data {
        let bytes = lease.0.download(&command, flags)?;
        let body = Body::Bytes {
            data: bytes,
            position: 0,
            _lease: Some(lease),
        };
        let id = file(h, context, Protocol::Ftp, body)?;
        output.write_unaligned(id);
    } else {
        let accepted: &[u16] = match verb.as_str() {
            "NOOP" if arg.is_empty() => &[200],
            "SYST" if arg.is_empty() => &[215],
            "PWD" if arg.is_empty() => &[257],
            "FEAT" if arg.is_empty() => &[211],
            "SIZE" | "MDTM" if !arg.is_empty() => &[213],
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        };
        let reply = lease.0.command(&command)?.expect(accepted)?;
        set_server_response(0, reply);
    }
    Ok(())
}

pub unsafe extern "win64" fn FtpCommandA(
    h: usize,
    expect: BOOL,
    flags: u32,
    text: LPCSTR,
    context: usize,
    out: *mut usize,
) -> BOOL {
    boolean(command(h, expect, flags, text, context, out, false))
}

pub unsafe extern "win64" fn FtpCommandW(
    h: usize,
    expect: BOOL,
    flags: u32,
    text: LPCWSTR,
    context: usize,
    out: *mut usize,
) -> BOOL {
    boolean(command(h, expect, flags, text.cast(), context, out, true))
}

pub unsafe extern "win64" fn FtpGetFileA(
    h: usize,
    remote: LPCSTR,
    local: LPCSTR,
    fail_if_exists: BOOL,
    attrs: u32,
    flags: u32,
    _context: usize,
) -> BOOL {
    boolean(local::get(
        h,
        remote,
        local,
        fail_if_exists,
        attrs,
        flags,
        local::Encoding::Ansi,
    ))
}

pub unsafe extern "win64" fn FtpGetFileW(
    h: usize,
    remote: LPCWSTR,
    local: LPCWSTR,
    fail_if_exists: BOOL,
    attrs: u32,
    flags: u32,
    _context: usize,
) -> BOOL {
    boolean(local::get(
        h,
        remote.cast(),
        local.cast(),
        fail_if_exists,
        attrs,
        flags,
        local::Encoding::Wide,
    ))
}

pub unsafe extern "win64" fn FtpGetFileEx(
    h: usize,
    remote: LPCSTR,
    local: LPCWSTR,
    fail_if_exists: BOOL,
    attrs: u32,
    flags: u32,
    _context: usize,
) -> BOOL {
    boolean(local::get(
        h,
        remote,
        local.cast(),
        fail_if_exists,
        attrs,
        flags,
        local::Encoding::WideLocal,
    ))
}

pub unsafe extern "win64" fn FtpPutFileA(
    h: usize,
    local: LPCSTR,
    remote: LPCSTR,
    flags: u32,
    _context: usize,
) -> BOOL {
    boolean(local::put(h, local, remote, flags, local::Encoding::Ansi))
}

pub unsafe extern "win64" fn FtpPutFileW(
    h: usize,
    local: LPCWSTR,
    remote: LPCWSTR,
    flags: u32,
    _context: usize,
) -> BOOL {
    boolean(local::put(
        h,
        local.cast(),
        remote.cast(),
        flags,
        local::Encoding::Wide,
    ))
}

pub unsafe extern "win64" fn FtpPutFileEx(
    h: usize,
    local: LPCWSTR,
    remote: LPCSTR,
    flags: u32,
    _context: usize,
) -> BOOL {
    boolean(local::put(
        h,
        local.cast(),
        remote,
        flags,
        local::Encoding::WideLocal,
    ))
}

pub unsafe extern "win64" fn FtpFindFirstFileA(
    h: usize,
    pattern: LPCSTR,
    out: *mut u8,
    flags: u32,
    context: usize,
) -> usize {
    handle(directory::find(h, pattern, out, flags, context, false))
}

pub unsafe extern "win64" fn FtpFindFirstFileW(
    h: usize,
    pattern: LPCWSTR,
    out: *mut u8,
    flags: u32,
    context: usize,
) -> usize {
    handle(directory::find(
        h,
        pattern.cast(),
        out,
        flags,
        context,
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ftp_replies_and_passive_ports_are_bounded_by_the_control_peer() {
        let mut data = io::Cursor::new(b"220-message\r\nmore\r\n220 ready\r\n230 done\r\n");
        assert_eq!(
            Reply::read(&mut data).unwrap().text,
            "220-message\r\nmore\r\n220 ready"
        );
        assert_eq!(Reply::read(&mut data).unwrap().code, 230);
        for bad in [
            "220+bad\r\n",
            "220 a\n",
            "220 missing",
            "0 invalid\r\n",
            "220-a\r\n221 done\r\n",
        ] {
            assert!(Reply::read(&mut io::Cursor::new(bad.as_bytes())).is_err());
        }
        assert_eq!(current_path("257 \"a\"\"b\" location").unwrap(), "a\"b");
        assert!(current_path("257 \"unterminated").is_err());
        assert_eq!(epsv_port("229 passive (|||1234|)"), Ok(1234));
        assert!(epsv_port("229 passive (|||65536|)").is_err());
        assert!(epsv_port("229 passive (|||0|)").is_err());
        let peer = "127.0.0.1:21".parse().unwrap();
        assert_eq!(pasv_port("227 (127,0,0,1,4,210)", peer), Ok(1234));
        for wrong in [
            "227 (127,0,0,2,4,210)",
            "227 (192,0,2,1,4,210)",
            "227 (127,0,0,1,0,0)",
            "227 (127,0,0,1,4,210,5)",
        ] {
            assert!(pasv_port(wrong, peer).is_err());
        }
    }
}
