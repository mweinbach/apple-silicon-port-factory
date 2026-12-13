//! WinINet Gopher transport over a caller-selected loopback endpoint.
//! RFC 1436 sections 2 and 3, RFC 4266 and the University of Minnesota
//! Gopher+ protocol (1993), sections 2 and 7. Locators share the same
//! parser as GopherCreateLocator and GopherGetLocatorType.

mod attributes;
use super::*;
use crate::misc::wininet::gopher_kind;
use crate::types::{LPCSTR, LPCWSTR};
use std::io::{BufReader, Write};

const PROTOCOL_ERROR: u32 = 12130;
const NOT_FILE: u32 = 12131;
const DATA_ERROR: u32 = 12132;
const INVALID_LOCATOR: u32 = 12134;
const WRONG_LOCATOR: u32 = 12135;
const NOT_PLUS: u32 = 12136;
const ATTRIBUTE_NOT_FOUND: u32 = 12137;
const PLUS: u32 = 0x8000_0000;
const ASK: u32 = 0x4000_0000;
const DIRECTORY: u32 = 0x02;
const INDEX: u32 = 0x80;
const PLUS_MASK: u32 = PLUS | ASK;

pub(super) struct Entry {
    record: String,
    kind: u32,
}

impl Entry {
    fn new(record: String) -> Result<Self, u32> {
        if !record.is_ascii() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let kind = gopher_kind(&record)?;
        if record.len() > 653 {
            return Err(INVALID_LOCATOR);
        }
        Ok(Self { record, kind })
    }

    fn selector(&self, peer: Endpoint) -> Result<&str, u32> {
        let mut fields = self.record.trim_end_matches("\r\n").split('\t').skip(1);
        let selector = fields.next().ok_or(INVALID_LOCATOR)?;
        let host = fields.next().ok_or(INVALID_LOCATOR)?;
        let port = fields
            .next()
            .and_then(|t| t.parse::<u16>().ok())
            .ok_or(INVALID_LOCATOR)?;
        if selector.chars().any(char::is_control) {
            return Err(INVALID_LOCATOR);
        }
        if loopback_address(host) != Some(peer.addr.ip()) || port != peer.addr.port() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        Ok(selector)
    }

    pub(super) unsafe fn copy(&self, output: *mut u8, wide: bool) -> Result<(), u32> {
        let display = self.record[1..].split_once('\t').ok_or(INVALID_LOCATOR)?.0;
        let mut result = [0u8; 1588];
        let (kind, locator, size) = if wide {
            (260, 280, 1588)
        } else {
            (132, 152, 808)
        };
        result[kind..kind + 4].copy_from_slice(&self.kind.to_le_bytes());
        // RFC 1436 menu records contain no size or timestamp.
        if wide {
            crate::strings::write_wide_z(result.as_mut_ptr().cast(), 129, display);
            crate::strings::write_wide_z(
                result.as_mut_ptr().add(locator).cast(),
                654,
                &self.record,
            );
        } else {
            result[..display.len()].copy_from_slice(display.as_bytes());
            result[locator..locator + self.record.len()].copy_from_slice(self.record.as_bytes());
        }
        std::ptr::copy_nonoverlapping(result.as_ptr(), output, size);
        Ok(())
    }
}

fn gopher_session(id: usize, flags: u32) -> Result<Endpoint, u32> {
    let Object::Gopher(peer) = object(id)? else {
        return Err(INCORRECT_TYPE);
    };
    // RELOAD, NO_CACHE_WRITE, HYPERLINK and RESYNCHRONIZE may all
    // bypass the cache. NEED_FILE and implicit caches are unavailable.
    if flags & !0x8400_0c00 != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(peer)
}

unsafe fn field(input: *const u8, wide: bool) -> Result<String, u32> {
    let value = guest_text(input, wide)?;
    if !value.is_ascii() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if value.len() > 2048 || value.chars().any(char::is_control) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(value)
}

fn request(peer: Endpoint, selector: &str) -> Result<BufReader<TcpStream>, u32> {
    if selector.len() > MAX_LINE - 2 || selector.contains(['\r', '\n', '\0']) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut socket = peer.open()?;
    socket.write_all(selector.as_bytes()).map_err(io_error)?;
    socket.write_all(b"\r\n").map_err(io_error)?;
    Ok(BufReader::new(socket))
}

fn dot_block(mut input: impl BufRead) -> Result<Vec<u8>, u32> {
    let mut data = Vec::new();
    loop {
        let mut bytes = Vec::new();
        let count = (&mut input)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut bytes)
            .map_err(io_error)?;
        if count > MAX_LINE || !bytes.ends_with(b"\r\n") {
            return Err(DATA_ERROR);
        }
        if bytes == b".\r\n" {
            break;
        }
        if data.len() + count > MAX_DATA {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        if bytes.starts_with(b"..") {
            data.extend_from_slice(&bytes[1..]);
        } else {
            data.extend_from_slice(&bytes);
        }
    }
    Ok(data)
}

fn plus_block(mut input: impl BufRead) -> Result<Vec<u8>, u32> {
    let status = line(&mut input, PROTOCOL_ERROR)?;
    match status.as_str() {
        "+-1" => dot_block(input),
        "+-2" => read_body(input),
        token => {
            let text = token.strip_prefix('+').ok_or(PROTOCOL_ERROR)?;
            if !text.bytes().all(|b| b.is_ascii_digit()) {
                return Err(PROTOCOL_ERROR);
            }
            let len: usize = text.parse().map_err(|_| PROTOCOL_ERROR)?;
            if len > MAX_DATA {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            let mut data = vec![0u8; len];
            input.read_exact(&mut data).map_err(|_| DATA_ERROR)?;
            Ok(data)
        }
    }
}

fn menu(mut input: impl BufRead) -> Result<VecDeque<Item>, u32> {
    let mut items = VecDeque::new();
    let mut size = 0usize;
    for _ in 0..=MAX_ITEMS {
        let mut record = line(&mut input, DATA_ERROR)?;
        if record == "." {
            return Ok(items);
        }
        size += record.len() + 2;
        if size > MAX_DATA {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        // Common informational lines (i) have no WinINet item class.
        if record.starts_with('i') {
            continue;
        }
        record.push_str("\r\n");
        let entry = Entry::new(record)?;
        items.push_back(Item::Gopher(entry));
    }
    Err(err::ERROR_NOT_ENOUGH_MEMORY)
}

unsafe fn find(
    id: usize,
    locator: *const u8,
    search: *const u8,
    out: *mut u8,
    flags: u32,
    context: usize,
    wide: bool,
) -> Result<usize, u32> {
    let peer = gopher_session(id, flags)?;
    let record = if locator.is_null() {
        String::new()
    } else {
        guest_text(locator, wide)?
    };
    let mut selector = String::new();
    if record.is_empty() {
        if !search.is_null() {
            return Err(WRONG_LOCATOR);
        }
    } else {
        let entry = Entry::new(record)?;
        selector.push_str(entry.selector(peer)?);
        if entry.kind & ASK != 0 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        match entry.kind & !PLUS_MASK {
            DIRECTORY if search.is_null() => (),
            INDEX if !search.is_null() => {
                let words = field(search, wide)?;
                if words.is_empty() {
                    return Err(err::ERROR_INVALID_PARAMETER);
                }
                selector.push('\t');
                selector.push_str(&words);
            }
            _ => return Err(WRONG_LOCATOR),
        }
    }
    let items = menu(request(peer, &selector)?)?;
    listing(id, context, Protocol::Gopher, items, out, wide)
}

pub unsafe extern "win64" fn GopherFindFirstFileA(
    h: usize,
    locator: LPCSTR,
    search: LPCSTR,
    out: *mut u8,
    flags: u32,
    context: usize,
) -> usize {
    handle(find(h, locator, search, out, flags, context, false))
}

pub unsafe extern "win64" fn GopherFindFirstFileW(
    h: usize,
    locator: LPCWSTR,
    search: LPCWSTR,
    out: *mut u8,
    flags: u32,
    context: usize,
) -> usize {
    handle(find(
        h,
        locator.cast(),
        search.cast(),
        out,
        flags,
        context,
        true,
    ))
}

unsafe fn open(
    h: usize,
    locator: *const u8,
    view: *const u8,
    flags: u32,
    context: usize,
    wide: bool,
) -> Result<usize, u32> {
    let peer = gopher_session(h, flags)?;
    let entry = Entry::new(guest_text(locator, wide)?)?;
    let selector = entry.selector(peer)?;
    if entry.kind & ASK != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let text = match entry.record.as_bytes()[0] {
        b'0' | b'4' | b'6' => true,
        b'5' | b'9' | b'g' | b'I' | b':' | b';' | b'<' => false,
        _ => return Err(NOT_FILE),
    };
    let data = if view.is_null() {
        let stream = request(peer, selector)?;
        if text {
            dot_block(stream)?
        } else {
            read_body(stream)?
        }
    } else {
        if entry.kind & PLUS == 0 {
            return Err(NOT_PLUS);
        }
        let view = field(view, wide)?;
        plus_block(request(peer, &format!("{selector}\t+{view}"))?)?
    };
    file(
        h,
        context,
        Protocol::Gopher,
        Body::Bytes {
            data,
            position: 0,
            _lease: None,
        },
    )
}

pub unsafe extern "win64" fn GopherOpenFileA(
    h: usize,
    locator: LPCSTR,
    view: LPCSTR,
    flags: u32,
    context: usize,
) -> usize {
    handle(open(h, locator, view, flags, context, false))
}

pub unsafe extern "win64" fn GopherOpenFileW(
    h: usize,
    locator: LPCWSTR,
    view: LPCWSTR,
    flags: u32,
    context: usize,
) -> usize {
    handle(open(h, locator.cast(), view.cast(), flags, context, true))
}

pub unsafe extern "win64" fn GopherGetAttributeA(
    h: usize,
    locator: LPCSTR,
    name: LPCSTR,
    out: *mut u8,
    size: u32,
    count: *mut u32,
    enumerator: usize,
    _context: usize,
) -> BOOL {
    boolean(attributes::get(
        h, locator, name, out, size, count, enumerator, false,
    ))
}

pub unsafe extern "win64" fn GopherGetAttributeW(
    h: usize,
    locator: LPCWSTR,
    name: LPCWSTR,
    out: *mut u8,
    size: u32,
    count: *mut u32,
    enumerator: usize,
    _context: usize,
) -> BOOL {
    boolean(attributes::get(
        h,
        locator.cast(),
        name.cast(),
        out,
        size,
        count,
        enumerator,
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gopher_text_and_plus_blocks_check_protocol_terminators_and_lengths() {
        assert_eq!(
            dot_block(&b"one\r\n..two\r\n.\r\n"[..]).unwrap(),
            b"one\r\n.two\r\n"
        );
        assert_eq!(dot_block(&b"one\r\n"[..]), Err(DATA_ERROR));
        assert_eq!(plus_block(&b"+3\r\nabc\r\n"[..]).unwrap(), b"abc");
        assert_eq!(plus_block(&b"+-1\r\nabc\r\n.\r\n"[..]).unwrap(), b"abc\r\n");
        assert_eq!(plus_block(&b"+-2\r\nabc"[..]).unwrap(), b"abc");
        assert_eq!(plus_block(&b"+4\r\nabc"[..]), Err(DATA_ERROR));
        assert_eq!(plus_block(&b"-1\r\nabc"[..]), Err(PROTOCOL_ERROR));
        assert_eq!(
            plus_block(&b"+33554433\r\n"[..]),
            Err(err::ERROR_NOT_ENOUGH_MEMORY)
        );
        assert!(menu(&b"1not a locator\r\n.\r\n"[..]).is_err());
    }
}
