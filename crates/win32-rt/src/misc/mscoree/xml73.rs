//! Verified `mscoree.dll` XML streaming parser factory export (`GetXMLObject`).
//!
//! Static Win64 ABI and COM vtable layout verified against Microsoft retail
//! `mscoree.dll` (Win11 26100.863, `GetXMLObject` ord 93 RVA `0x1e8a0` -> local
//! implementation `0x180032410` / `0x180032460`, `XMLParser` vtable `0x180041690`
//! slots `0..=30`, `QueryInterface` `0x1800312a0` / `0x180031240`, `Run`
//! `0x180031530`, `ReportError` `0x180031d40`) and corroborated by SSCLI 2.0
//! `clr/src/xmlparser/xmlparser.idl`:
//! - `STDAPI GetXMLObject(IXMLParser **ppv)`
//! - `IXMLParser` / `IXMLNodeSource` / `IXMLParser2` 31-slot COM vtable
//! - 48-byte Win64 `XML_NODE_INFO` layout and `IXMLNodeFactory` callbacks
//!
//! `GetXMLElement`, `GetXMLElementAttribute`, `InitErrors`, and `UpdateError`
//! are intentionally excluded because Win11 `mscoree.dll` only exposes shim
//! forwarders (`E_FAIL` in fallback mode or absent `mscorwks!#17/#20` ordinals)
//! without verified positive-path reference binaries in this checkout.

use crate::com::{
    com_add_ref, com_release, guid, register_vtable_once, ComObj, Guid, IID_IStream, IID_IUnknown,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface::method;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, FALSE, HRESULT, S_FALSE,
    S_OK, TRUE,
};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

const IID_IXML_NODE_SOURCE: Guid = guid("d242361d-51a0-11d2-9caf-0060b0ec3d39");
const IID_IXML_PARSER: Guid = guid("d242361e-51a0-11d2-9caf-0060b0ec3d39");
const IID_IXML_PARSER2: Guid = guid("a79b04fe-8b3c-11d2-9cd3-0060b0ec3d30");

const E_PENDING: HRESULT = 0x8000_000Au32 as i32;

const XML_E_BADSTARTNAMECHAR: HRESULT = 0xC00C_E501u32 as i32;
const XML_E_BADNAMECHAR: HRESULT = 0xC00C_E502u32 as i32;
const XML_E_DUPLICATEATTRIBUTE: HRESULT = 0xC00C_E504u32 as i32;
const XML_E_MISSINGNAME: HRESULT = 0xC00C_E507u32 as i32;
const XML_E_MISSINGEQUALS: HRESULT = 0xC00C_E508u32 as i32;
const XML_E_MISSINGQUOTE: HRESULT = 0xC00C_E509u32 as i32;
const XML_E_INVALID_DECIMAL: HRESULT = 0xC00C_E50Bu32 as i32;
const XML_E_INVALID_HEXIDECIMAL: HRESULT = 0xC00C_E50Cu32 as i32;
const XML_E_INVALID_UNICODE: HRESULT = 0xC00C_E50Du32 as i32;
const XML_E_MISSINGSEMICOLON: HRESULT = 0xC00C_E50Fu32 as i32;
const XML_E_UNCLOSEDCOMMENT: HRESULT = 0xC00C_E511u32 as i32;
const XML_E_UNCLOSEDCDATA: HRESULT = 0xC00C_E514u32 as i32;
const XML_E_UNCLOSEDSTARTTAG: HRESULT = 0xC00C_E515u32 as i32;
const XML_E_UNCLOSEDENDTAG: HRESULT = 0xC00C_E516u32 as i32;
const XML_E_UNCLOSEDPI: HRESULT = 0xC00C_E517u32 as i32;
const XML_E_STOPPED: HRESULT = 0xC00C_E551u32 as i32;
const XML_E_UNEXPECTEDEOF: HRESULT = 0xC00C_E552u32 as i32;
const XML_E_UNCLOSEDTAG: HRESULT = 0xC00C_E553u32 as i32;
const XML_E_MULTIPLEROOTS: HRESULT = 0xC00C_E555u32 as i32;
const XML_E_INVALIDATROOTLEVEL: HRESULT = 0xC00C_E556u32 as i32;
const XML_E_INVALIDXMLDECL: HRESULT = 0xC00C_E557u32 as i32;
const XML_E_MISSINGROOT: HRESULT = 0xC00C_E558u32 as i32;
const XML_E_MISMATCHEDTAG: HRESULT = 0xC00C_E56Du32 as i32;

const XML_ELEMENT: u32 = 1;
const XML_ATTRIBUTE: u32 = 2;
const XML_PI: u32 = 3;
const XML_XMLDECL: u32 = 4;
const XML_PCDATA: u32 = 13;
const XML_CDATA: u32 = 14;
const XML_COMMENT: u32 = 16;
const XML_WHITESPACE: u32 = 18;

const XMLNF_STARTDOCUMENT: u32 = 0;
const XMLNF_ENDPROLOG: u32 = 5;
const XMLNF_ENDDOCUMENT: u32 = 8;

const XMLPARSER_IDLE: HRESULT = 0;
const XMLPARSER_WAITING: HRESULT = 1;
const XMLPARSER_BUSY: HRESULT = 2;
const XMLPARSER_ERROR: HRESULT = 3;
const XMLPARSER_STOPPED: HRESULT = 4;
const XMLPARSER_SUSPENDED: HRESULT = 5;

const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_NESTING_DEPTH: usize = 512;
const STREAM_READ_CHUNK: usize = 4096;

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct XmlNodeInfo {
    dw_size: u32,
    dw_type: u32,
    dw_sub_type: u32,
    f_terminal: BOOL,
    pwc_text: *const u16,
    ul_len: u32,
    ul_ns_prefix_len: u32,
    p_node: *mut c_void,
    p_reserved: *mut c_void,
}

const _: () = assert!(size_of::<XmlNodeInfo>() == 48);

impl XmlNodeInfo {
    fn new(dw_type: u32, f_terminal: bool, buf: &[u16], logical_len: u32, ns_prefix_len: u32) -> Self {
        Self {
            dw_size: size_of::<Self>() as u32,
            dw_type,
            dw_sub_type: 0,
            f_terminal: if f_terminal { TRUE } else { FALSE },
            pwc_text: buf.as_ptr(),
            ul_len: logical_len,
            ul_ns_prefix_len: ns_prefix_len,
            p_node: null_mut(),
            p_reserved: null_mut(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Unknown,
    Utf8,
    Utf16Le,
    Utf16Be,
}

struct OpenElement {
    name: Vec<u16>,
    wide_buf: Vec<u16>,
    info: XmlNodeInfo,
    prev_parent: *mut c_void,
}

struct ParserState {
    // Pin the owning reference under the lock. Guest AddRef and Release may
    // re-enter Reset or replace either interface before the call returns.
    factory: Option<Arc<TempCom>>,
    stream: Option<Arc<TempCom>>,
    raw_bytes: Vec<u8>,
    total_raw_bytes: usize,
    encoding: Encoding,
    chars: Vec<u16>,
    pos: usize,
    eof: bool,
    has_input: bool,
    started: bool,
    running: bool,
    waiting: bool,
    suspended: bool,
    stopped: bool,
    found_non_ws: bool,
    found_root: bool,
    root_closed: bool,
    end_prolog_sent: bool,
    last_error: HRESULT,
    line: u32,
    col: u32,
    abs_pos: u32,
    line_start_pos: u32,
    line_buf: Vec<u16>,
    current_parent: *mut c_void,
    stack: Vec<OpenElement>,
    pending_begin: Option<(Vec<u16>, XmlNodeInfo)>,
    pending_end_empty: Option<(Vec<u16>, XmlNodeInfo, bool)>,
    reset_epoch: u64,
}

impl ParserState {
    fn new() -> Self {
        Self {
            factory: None,
            stream: None,
            raw_bytes: Vec::new(),
            total_raw_bytes: 0,
            encoding: Encoding::Unknown,
            chars: Vec::new(),
            pos: 0,
            eof: false,
            has_input: false,
            started: false,
            running: false,
            waiting: false,
            suspended: false,
            stopped: false,
            found_non_ws: false,
            found_root: false,
            root_closed: false,
            end_prolog_sent: false,
            last_error: S_OK,
            line: 0,
            col: 0,
            abs_pos: 0,
            line_start_pos: 0,
            line_buf: Vec::new(),
            current_parent: null_mut(),
            stack: Vec::new(),
            pending_begin: None,
            pending_end_empty: None,
            reset_epoch: 0,
        }
    }

    fn reset_parse_data(&mut self) {
        self.raw_bytes.clear();
        self.total_raw_bytes = 0;
        self.encoding = Encoding::Unknown;
        self.chars.clear();
        self.pos = 0;
        self.eof = false;
        self.has_input = false;
        self.started = false;
        self.waiting = false;
        self.suspended = false;
        self.stopped = false;
        self.found_non_ws = false;
        self.found_root = false;
        self.root_closed = false;
        self.end_prolog_sent = false;
        self.last_error = S_OK;
        self.line = 0;
        self.col = 0;
        self.abs_pos = 0;
        self.line_start_pos = 0;
        self.line_buf.clear();
        self.current_parent = null_mut();
        self.stack.clear();
        self.pending_begin = None;
        self.pending_end_empty = None;
        self.reset_epoch = self.reset_epoch.wrapping_add(1);
    }

    fn update_line_state(&mut self, token_start: usize) {
        let mut line = 1u32;
        let mut col = 1u32;
        let mut line_start = 0usize;
        let mut i = 0usize;
        let limit = token_start.min(self.chars.len());
        while i < limit {
            let c = self.chars[i];
            if c == b'\r' as u16 {
                line = line.saturating_add(1);
                col = 1;
                if i + 1 < limit && self.chars[i + 1] == b'\n' as u16 {
                    i += 2;
                } else {
                    i += 1;
                }
                line_start = i;
            } else if c == b'\n' as u16 {
                line = line.saturating_add(1);
                col = 1;
                i += 1;
                line_start = i;
            } else {
                col = col.saturating_add(1);
                i += 1;
            }
        }
        let mut line_end = line_start;
        while line_end < self.chars.len()
            && self.chars[line_end] != b'\r' as u16
            && self.chars[line_end] != b'\n' as u16
        {
            line_end += 1;
        }
        self.line = line;
        self.col = col;
        self.abs_pos = limit as u32;
        self.line_start_pos = limit.saturating_sub(line_start) as u32;
        self.line_buf.clear();
        self.line_buf.extend_from_slice(&self.chars[line_start..line_end]);
        self.line_buf.push(0);
    }

    fn decode_pending_bytes(&mut self) -> Result<(), HRESULT> {
        if self.encoding == Encoding::Unknown {
            if self.raw_bytes.len() < 3 && !self.eof {
                if self.raw_bytes.len() == 2 {
                    if self.raw_bytes[0] == 0xFF && self.raw_bytes[1] == 0xFE {
                        self.encoding = Encoding::Utf16Le;
                        self.raw_bytes.drain(..2);
                    } else if self.raw_bytes[0] == 0xFE && self.raw_bytes[1] == 0xFF {
                        self.encoding = Encoding::Utf16Be;
                        self.raw_bytes.drain(..2);
                    } else if self.raw_bytes[0] == 0xEF && self.raw_bytes[1] == 0xBB {
                        return Ok(());
                    } else {
                        self.encoding = Encoding::Utf8;
                    }
                } else {
                    return Ok(());
                }
            } else if self.raw_bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
                self.encoding = Encoding::Utf8;
                self.raw_bytes.drain(..3);
            } else if self.raw_bytes.starts_with(&[0xFF, 0xFE]) {
                self.encoding = Encoding::Utf16Le;
                self.raw_bytes.drain(..2);
            } else if self.raw_bytes.starts_with(&[0xFE, 0xFF]) {
                self.encoding = Encoding::Utf16Be;
                self.raw_bytes.drain(..2);
            } else {
                self.encoding = Encoding::Utf8;
            }
        }

        match self.encoding {
            Encoding::Unknown => Ok(()),
            Encoding::Utf16Le | Encoding::Utf16Be => {
                let pairs = self.raw_bytes.len() / 2;
                let le = self.encoding == Encoding::Utf16Le;
                self.chars.reserve(pairs);
                for chunk in self.raw_bytes[..pairs * 2].chunks_exact(2) {
                    let unit = if le {
                        u16::from_le_bytes([chunk[0], chunk[1]])
                    } else {
                        u16::from_be_bytes([chunk[0], chunk[1]])
                    };
                    self.chars.push(unit);
                }
                self.raw_bytes.drain(..pairs * 2);
                if self.eof && !self.raw_bytes.is_empty() {
                    return Err(XML_E_UNEXPECTEDEOF);
                }
                Ok(())
            }
            Encoding::Utf8 => {
                if self.raw_bytes.is_empty() {
                    return Ok(());
                }
                match std::str::from_utf8(&self.raw_bytes) {
                    Ok(s) => {
                        self.chars.extend(s.encode_utf16());
                        self.raw_bytes.clear();
                        Ok(())
                    }
                    Err(e) => {
                        let valid = e.valid_up_to();
                        if valid > 0 {
                            if let Ok(s) = std::str::from_utf8(&self.raw_bytes[..valid]) {
                                self.chars.extend(s.encode_utf16());
                            }
                            self.raw_bytes.drain(..valid);
                        }
                        if e.error_len().is_none() && !self.eof {
                            Ok(())
                        } else {
                            Err(XML_E_INVALID_UNICODE)
                        }
                    }
                }
            }
        }
    }
}

struct XmlParser {
    state: Mutex<ParserState>,
}

type ParserObj = ComObj<XmlParser>;

struct SelfRefGuard(*mut ParserObj);

impl Drop for SelfRefGuard {
    fn drop(&mut self) {
        unsafe {
            ComObj::release(self.0);
        }
    }
}

struct TempCom(*mut c_void);

impl TempCom {
    unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        let add_ref = method(ptr, 1)?;
        crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Self(ptr))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for TempCom {
    fn drop(&mut self) {
        unsafe {
            release_com(self.0);
        }
    }
}

unsafe fn release_com(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    if let Ok(release) = method(ptr, 2) {
        crate::call_guest8(release, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn validate_factory_slots(factory: *mut c_void) -> Result<(), HRESULT> {
    for slot in 0..=7 {
        method(factory, slot)?;
    }
    Ok(())
}

unsafe fn factory_notify_event(
    factory: *mut c_void,
    source: *mut ParserObj,
    event: u32,
) -> HRESULT {
    let cb = match method(factory, 3) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    crate::call_guest8(cb, factory as u64, source as u64, event as u64, 0, 0, 0, 0, 0) as HRESULT
}

unsafe fn factory_begin_children(
    factory: *mut c_void,
    source: *mut ParserObj,
    info: *mut XmlNodeInfo,
) -> HRESULT {
    let cb = match method(factory, 4) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    crate::call_guest8(cb, factory as u64, source as u64, info as u64, 0, 0, 0, 0, 0) as HRESULT
}

unsafe fn factory_end_children(
    factory: *mut c_void,
    source: *mut ParserObj,
    empty: BOOL,
    info: *mut XmlNodeInfo,
) -> HRESULT {
    let cb = match method(factory, 5) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    crate::call_guest8(
        cb,
        factory as u64,
        source as u64,
        empty as u64,
        info as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT
}

unsafe fn factory_error(
    factory: *mut c_void,
    source: *mut ParserObj,
    hr_error: HRESULT,
    c_num_recs: u16,
    ap_node_info: *mut *mut XmlNodeInfo,
) -> HRESULT {
    let cb = match method(factory, 6) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    crate::call_guest8(
        cb,
        factory as u64,
        source as u64,
        hr_error as u32 as u64,
        c_num_recs as u64,
        ap_node_info as u64,
        0,
        0,
        0,
    ) as HRESULT
}

unsafe fn factory_create_node(
    factory: *mut c_void,
    source: *mut ParserObj,
    parent: *mut c_void,
    c_num_recs: u16,
    ap_node_info: *mut *mut XmlNodeInfo,
) -> HRESULT {
    let cb = match method(factory, 7) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    crate::call_guest8(
        cb,
        factory as u64,
        source as u64,
        parent as u64,
        c_num_recs as u64,
        ap_node_info as u64,
        0,
        0,
        0,
    ) as HRESULT
}

unsafe fn stream_read_chunk(stream: *mut c_void, buf: &mut [u8]) -> Result<(usize, bool), HRESULT> {
    let read_fn = method(stream, 3)?;
    let mut read_count = 0u32;
    let hr = crate::call_guest8(
        read_fn,
        stream as u64,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
        (&raw mut read_count) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let n = (read_count as usize).min(buf.len());
    let eof = n == 0 || hr == S_FALSE;
    Ok((n, eof))
}

fn is_xml_ws(c: u16) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0A | 0x0D)
}

fn is_name_start(c: u16) -> bool {
    matches!(c, 0x41..=0x5A | 0x61..=0x7A | 0x5F | 0x3A)
        || (c >= 0xC0 && c != 0xD7 && c != 0xF7 && c != 0xFFFE && c != 0xFFFF)
}

fn is_name_char(c: u16) -> bool {
    is_name_start(c) || matches!(c, 0x30..=0x39 | 0x2D | 0x2E | 0xB7)
}

fn ns_prefix_len(name: &[u16]) -> u32 {
    match name.iter().position(|&c| c == b':' as u16) {
        Some(idx) if idx > 0 => idx as u32,
        _ => 0,
    }
}

fn make_wide_buf(units: &[u16]) -> (Vec<u16>, u32) {
    let mut buf = Vec::with_capacity(units.len() + 1);
    buf.extend_from_slice(units);
    buf.push(0);
    (buf, units.len() as u32)
}

fn decode_entities(units: &[u16]) -> Result<Vec<u16>, HRESULT> {
    if !units.contains(&(b'&' as u16)) {
        return Ok(units.to_vec());
    }
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0usize;
    while i < units.len() {
        if units[i] != b'&' as u16 {
            out.push(units[i]);
            i += 1;
            continue;
        }
        let Some(rel_semi) = units[i + 1..].iter().position(|&c| c == b';' as u16) else {
            return Err(XML_E_MISSINGSEMICOLON);
        };
        let entity = &units[i + 1..i + 1 + rel_semi];
        if entity.is_empty() {
            return Err(XML_E_MISSINGNAME);
        }
        if entity[0] == b'#' as u16 {
            let code = if entity.len() >= 2 && (entity[1] == b'x' as u16 || entity[1] == b'X' as u16) {
                if entity.len() == 2 {
                    return Err(XML_E_INVALID_HEXIDECIMAL);
                }
                let mut val = 0u32;
                for &d in &entity[2..] {
                    let digit = match d {
                        0x30..=0x39 => (d - 0x30) as u32,
                        0x41..=0x46 => (d - 0x41 + 10) as u32,
                        0x61..=0x66 => (d - 0x61 + 10) as u32,
                        _ => return Err(XML_E_INVALID_HEXIDECIMAL),
                    };
                    val = val
                        .checked_mul(16)
                        .and_then(|v| v.checked_add(digit))
                        .ok_or(XML_E_INVALID_UNICODE)?;
                }
                val
            } else {
                if entity.len() == 1 {
                    return Err(XML_E_INVALID_DECIMAL);
                }
                let mut val = 0u32;
                for &d in &entity[1..] {
                    if !(0x30..=0x39).contains(&d) {
                        return Err(XML_E_INVALID_DECIMAL);
                    }
                    val = val
                        .checked_mul(10)
                        .and_then(|v| v.checked_add((d - 0x30) as u32))
                        .ok_or(XML_E_INVALID_UNICODE)?;
                }
                val
            };
            if code == 0 {
                return Err(XML_E_INVALID_UNICODE);
            }
            let ch = char::from_u32(code).ok_or(XML_E_INVALID_UNICODE)?;
            let mut enc = [0u16; 2];
            out.extend_from_slice(ch.encode_utf16(&mut enc));
        } else if matches_ascii(entity, b"amp") {
            out.push(b'&' as u16);
        } else if matches_ascii(entity, b"lt") {
            out.push(b'<' as u16);
        } else if matches_ascii(entity, b"gt") {
            out.push(b'>' as u16);
        } else if matches_ascii(entity, b"quot") {
            out.push(b'"' as u16);
        } else if matches_ascii(entity, b"apos") {
            out.push(b'\'' as u16);
        } else {
            return Err(XML_E_BADNAMECHAR);
        }
        i += 2 + rel_semi;
    }
    Ok(out)
}

fn matches_ascii(units: &[u16], ascii: &[u8]) -> bool {
    units.len() == ascii.len()
        && units
            .iter()
            .zip(ascii.iter())
            .all(|(&u, &b)| u == b as u16)
}

fn matches_ascii_icase(units: &[u16], ascii: &[u8]) -> bool {
    units.len() == ascii.len()
        && units
            .iter()
            .zip(ascii.iter())
            .all(|(&u, &b)| u <= 0x7F && (u as u8).eq_ignore_ascii_case(&b))
}

fn find_subslice(haystack: &[u16], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    for i in 0..=haystack.len() - needle.len() {
        if matches_ascii(&haystack[i..i + needle.len()], needle) {
            return Some(i);
        }
    }
    None
}

enum Token {
    XmlDecl {
        target: Vec<u16>,
        attrs: Vec<(Vec<u16>, Vec<u16>)>,
    },
    Pi {
        target: Vec<u16>,
        data: Vec<u16>,
    },
    Comment(Vec<u16>),
    Cdata(Vec<u16>),
    StartElem {
        name: Vec<u16>,
        attrs: Vec<(Vec<u16>, Vec<u16>)>,
        empty: bool,
    },
    EndElem(Vec<u16>),
    Text {
        text: Vec<u16>,
        is_ws: bool,
    },
}

enum ScanResult {
    Token {
        token: Token,
        start: usize,
        next_pos: usize,
    },
    NeedMore,
    Eof,
    Err(HRESULT),
}

fn parse_attributes(
    slice: &[u16],
    mut i: usize,
    eof: bool,
    terminator: u8,
) -> Result<Option<(Vec<(Vec<u16>, Vec<u16>)>, bool, usize)>, HRESULT> {
    let mut attrs: Vec<(Vec<u16>, Vec<u16>)> = Vec::new();
    loop {
        while i < slice.len() && is_xml_ws(slice[i]) {
            i += 1;
        }
        if i >= slice.len() {
            return if eof {
                Err(if terminator == b'?' {
                    XML_E_UNCLOSEDPI
                } else {
                    XML_E_UNCLOSEDSTARTTAG
                })
            } else {
                Ok(None)
            };
        }
        if terminator == b'?' {
            if slice[i] == b'?' as u16 {
                if i + 1 >= slice.len() {
                    return if eof {
                        Err(XML_E_UNCLOSEDPI)
                    } else {
                        Ok(None)
                    };
                }
                if slice[i + 1] == b'>' as u16 {
                    return Ok(Some((attrs, true, i + 2)));
                }
                return Err(XML_E_BADSTARTNAMECHAR);
            }
        } else {
            if slice[i] == b'>' as u16 {
                return Ok(Some((attrs, false, i + 1)));
            }
            if slice[i] == b'/' as u16 {
                if i + 1 >= slice.len() {
                    return if eof {
                        Err(XML_E_UNCLOSEDSTARTTAG)
                    } else {
                        Ok(None)
                    };
                }
                if slice[i + 1] == b'>' as u16 {
                    return Ok(Some((attrs, true, i + 2)));
                }
                return Err(XML_E_BADNAMECHAR);
            }
        }

        if !is_name_start(slice[i]) {
            return Err(XML_E_BADSTARTNAMECHAR);
        }
        let name_start = i;
        i += 1;
        while i < slice.len() && is_name_char(slice[i]) {
            i += 1;
        }
        if i >= slice.len() && !eof {
            return Ok(None);
        }
        let attr_name = slice[name_start..i].to_vec();
        if attrs.iter().any(|(existing, _)| *existing == attr_name) {
            return Err(XML_E_DUPLICATEATTRIBUTE);
        }

        while i < slice.len() && is_xml_ws(slice[i]) {
            i += 1;
        }
        if i >= slice.len() {
            return if eof {
                Err(XML_E_MISSINGEQUALS)
            } else {
                Ok(None)
            };
        }
        if slice[i] != b'=' as u16 {
            return Err(XML_E_MISSINGEQUALS);
        }
        i += 1;

        while i < slice.len() && is_xml_ws(slice[i]) {
            i += 1;
        }
        if i >= slice.len() {
            return if eof {
                Err(XML_E_MISSINGQUOTE)
            } else {
                Ok(None)
            };
        }
        let quote = slice[i];
        if quote != b'"' as u16 && quote != b'\'' as u16 {
            return Err(XML_E_MISSINGQUOTE);
        }
        i += 1;
        let val_start = i;
        while i < slice.len() && slice[i] != quote {
            if slice[i] == b'<' as u16 {
                return Err(XML_E_BADNAMECHAR);
            }
            i += 1;
        }
        if i >= slice.len() {
            return if eof {
                Err(XML_E_MISSINGQUOTE)
            } else {
                Ok(None)
            };
        }
        let decoded_val = decode_entities(&slice[val_start..i])?;
        i += 1;
        attrs.push((attr_name, decoded_val));
    }
}

fn scan_next_token(chars: &[u16], pos: usize, eof: bool) -> ScanResult {
    if pos >= chars.len() {
        return if eof { ScanResult::Eof } else { ScanResult::NeedMore };
    }
    let slice = &chars[pos..];
    if slice[0] != b'<' as u16 {
        let mut end = 0usize;
        while end < slice.len() && slice[end] != b'<' as u16 {
            end += 1;
        }
        if end == slice.len() && !eof {
            if let Some(last_amp) = slice.iter().rposition(|&c| c == b'&' as u16) {
                if !slice[last_amp..].contains(&(b';' as u16)) {
                    if last_amp == 0 {
                        return ScanResult::NeedMore;
                    }
                    end = last_amp;
                }
            }
        }
        let raw = &slice[..end];
        let is_ws = raw.iter().all(|&c| is_xml_ws(c));
        let text = if is_ws {
            raw.to_vec()
        } else {
            match decode_entities(raw) {
                Ok(t) => t,
                Err(hr) => return ScanResult::Err(hr),
            }
        };
        return ScanResult::Token {
            token: Token::Text { text, is_ws },
            start: pos,
            next_pos: pos + end,
        };
    }

    // Starts with '<'
    if slice.len() < 2 {
        return if eof {
            ScanResult::Err(XML_E_UNEXPECTEDEOF)
        } else {
            ScanResult::NeedMore
        };
    }

    match slice[1] {
        x if x == b'!' as u16 => {
            if slice.len() < 4 {
                return if eof {
                    ScanResult::Err(XML_E_UNEXPECTEDEOF)
                } else {
                    ScanResult::NeedMore
                };
            }
            if matches_ascii(&slice[..4], b"<!--") {
                match find_subslice(&slice[4..], b"-->") {
                    Some(rel) => ScanResult::Token {
                        token: Token::Comment(slice[4..4 + rel].to_vec()),
                        start: pos,
                        next_pos: pos + 4 + rel + 3,
                    },
                    None => {
                        if eof {
                            ScanResult::Err(XML_E_UNCLOSEDCOMMENT)
                        } else {
                            ScanResult::NeedMore
                        }
                    }
                }
            } else if slice.len() < 9 && !eof && matches_ascii(&slice[..slice.len()], &b"<![CDATA["[..slice.len()]) {
                ScanResult::NeedMore
            } else if slice.len() >= 9 && matches_ascii(&slice[..9], b"<![CDATA[") {
                match find_subslice(&slice[9..], b"]]>") {
                    Some(rel) => ScanResult::Token {
                        token: Token::Cdata(slice[9..9 + rel].to_vec()),
                        start: pos,
                        next_pos: pos + 9 + rel + 3,
                    },
                    None => {
                        if eof {
                            ScanResult::Err(XML_E_UNCLOSEDCDATA)
                        } else {
                            ScanResult::NeedMore
                        }
                    }
                }
            } else {
                ScanResult::Err(XML_E_BADSTARTNAMECHAR)
            }
        }
        x if x == b'?' as u16 => {
            let mut i = 2usize;
            if i >= slice.len() {
                return if eof {
                    ScanResult::Err(XML_E_UNCLOSEDPI)
                } else {
                    ScanResult::NeedMore
                };
            }
            if !is_name_start(slice[i]) {
                return ScanResult::Err(XML_E_BADSTARTNAMECHAR);
            }
            let name_start = i;
            i += 1;
            while i < slice.len() && is_name_char(slice[i]) {
                i += 1;
            }
            if i >= slice.len() && !eof {
                return ScanResult::NeedMore;
            }
            let target = slice[name_start..i].to_vec();
            if matches_ascii_icase(&target, b"xml") {
                if !matches_ascii(&target, b"xml") {
                    return ScanResult::Err(XML_E_INVALIDXMLDECL);
                }
                match parse_attributes(slice, i, eof, b'?') {
                    Ok(Some((attrs, _, next))) => ScanResult::Token {
                        token: Token::XmlDecl { target, attrs },
                        start: pos,
                        next_pos: pos + next,
                    },
                    Ok(None) => ScanResult::NeedMore,
                    Err(hr) => ScanResult::Err(hr),
                }
            } else {
                while i < slice.len() && is_xml_ws(slice[i]) {
                    i += 1;
                }
                match find_subslice(&slice[i..], b"?>") {
                    Some(rel) => ScanResult::Token {
                        token: Token::Pi {
                            target,
                            data: slice[i..i + rel].to_vec(),
                        },
                        start: pos,
                        next_pos: pos + i + rel + 2,
                    },
                    None => {
                        if eof {
                            ScanResult::Err(XML_E_UNCLOSEDPI)
                        } else {
                            ScanResult::NeedMore
                        }
                    }
                }
            }
        }
        x if x == b'/' as u16 => {
            let mut i = 2usize;
            if i >= slice.len() {
                return if eof {
                    ScanResult::Err(XML_E_UNCLOSEDENDTAG)
                } else {
                    ScanResult::NeedMore
                };
            }
            if !is_name_start(slice[i]) {
                return ScanResult::Err(XML_E_BADSTARTNAMECHAR);
            }
            let name_start = i;
            i += 1;
            while i < slice.len() && is_name_char(slice[i]) {
                i += 1;
            }
            if i >= slice.len() && !eof {
                return ScanResult::NeedMore;
            }
            let name = slice[name_start..i].to_vec();
            while i < slice.len() && is_xml_ws(slice[i]) {
                i += 1;
            }
            if i >= slice.len() {
                return if eof {
                    ScanResult::Err(XML_E_UNCLOSEDENDTAG)
                } else {
                    ScanResult::NeedMore
                };
            }
            if slice[i] != b'>' as u16 {
                return ScanResult::Err(XML_E_UNCLOSEDENDTAG);
            }
            ScanResult::Token {
                token: Token::EndElem(name),
                start: pos,
                next_pos: pos + i + 1,
            }
        }
        c => {
            if !is_name_start(c) {
                return ScanResult::Err(XML_E_BADSTARTNAMECHAR);
            }
            let mut i = 2usize;
            while i < slice.len() && is_name_char(slice[i]) {
                i += 1;
            }
            if i >= slice.len() && !eof {
                return ScanResult::NeedMore;
            }
            let name = slice[1..i].to_vec();
            match parse_attributes(slice, i, eof, b'>') {
                Ok(Some((attrs, empty, next))) => ScanResult::Token {
                    token: Token::StartElem { name, attrs, empty },
                    start: pos,
                    next_pos: pos + next,
                },
                Ok(None) => ScanResult::NeedMore,
                Err(hr) => ScanResult::Err(hr),
            }
        }
    }
}

unsafe fn report_parser_error(
    this: *mut ParserObj,
    factory: *mut c_void,
    hr: HRESULT,
) -> HRESULT {
    let mut final_hr = hr;
    let err_ret = factory_error(factory, this, final_hr, 0, null_mut());
    if err_ret != 0 {
        final_hr = err_ret;
    }
    let need_end_doc = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.last_error = final_hr;
        if !st.stopped {
            st.stopped = true;
            st.started = false;
            true
        } else {
            false
        }
    };
    if need_end_doc {
        let end_ret = factory_notify_event(factory, this, XMLNF_ENDDOCUMENT);
        if end_ret != 0 {
            final_hr = end_ret;
            let mut st = ComObj::inner(this)
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.last_error = final_hr;
        }
    }
    final_hr
}

// ---------------------------------------------------------------------------
// IXMLParser COM vtable methods (31 slots: IUnknown + IXMLNodeSource + IXMLParser)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn query_interface(
    this: *mut ParserObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || inaccessible(ppv as usize, size_of::<*mut c_void>(), true).is_some() {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    if riid.is_null() || inaccessible(riid as usize, size_of::<Guid>(), false).is_some() {
        return E_POINTER;
    }
    let iid = riid.read_unaligned();
    if iid == IID_IUnknown
        || iid == IID_IXML_NODE_SOURCE
        || iid == IID_IXML_PARSER
        || iid == IID_IXML_PARSER2
    {
        ComObj::add_ref(this);
        ppv.write_unaligned(this.cast());
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn set_factory(this: *mut ParserObj, factory: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::add_ref(this);
    let _self_guard = SelfRefGuard(this);
    let new_factory = if factory.is_null() {
        None
    } else {
        if let Err(hr) = validate_factory_slots(factory) {
            return hr;
        }
        match TempCom::retain(factory) {
            Ok(object) => Some(Arc::new(object)),
            Err(hr) => return hr,
        }
    };
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.factory, new_factory)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn get_factory(
    this: *mut ParserObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    if inaccessible(out as usize, size_of::<*mut c_void>(), true).is_some() {
        return E_POINTER;
    }
    let current = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.factory.clone()
    };
    if let Some(factory) = current {
        let retained = match TempCom::retain(factory.as_ptr()) {
            Ok(object) => object,
            Err(hr) => return hr,
        };
        if inaccessible(out as usize, size_of::<*mut c_void>(), true).is_some() {
            return E_POINTER;
        }
        out.write_unaligned(retained.as_ptr());
        std::mem::forget(retained);
    } else {
        out.write_unaligned(null_mut());
    }
    S_OK
}

unsafe extern "win64" fn abort(this: *mut ParserObj, _reason: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.stopped = true;
    st.suspended = true;
    st.started = false;
    S_OK
}

unsafe extern "win64" fn get_line_number(this: *mut ParserObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .line
}

unsafe extern "win64" fn get_line_position(this: *mut ParserObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .col
}

unsafe extern "win64" fn get_absolute_position(this: *mut ParserObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .abs_pos
}

unsafe extern "win64" fn get_line_buffer(
    this: *mut ParserObj,
    ppwc_buf: *mut *const u16,
    pul_len: *mut u32,
    pul_start_pos: *mut u32,
) -> HRESULT {
    if this.is_null() || pul_len.is_null() || pul_start_pos.is_null() {
        return E_INVALIDARG;
    }
    if (!ppwc_buf.is_null() && inaccessible(ppwc_buf as usize, size_of::<*const u16>(), true).is_some())
        || inaccessible(pul_len as usize, size_of::<u32>(), true).is_some()
        || inaccessible(pul_start_pos as usize, size_of::<u32>(), true).is_some()
    {
        return E_POINTER;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if st.line_buf.len() <= 1 {
        if !ppwc_buf.is_null() {
            ppwc_buf.write_unaligned(null());
        }
        pul_len.write_unaligned(0);
        pul_start_pos.write_unaligned(0);
    } else {
        if !ppwc_buf.is_null() {
            ppwc_buf.write_unaligned(st.line_buf.as_ptr());
        }
        pul_len.write_unaligned((st.line_buf.len() - 1) as u32);
        pul_start_pos.write_unaligned(st.line_start_pos);
    }
    S_OK
}

unsafe extern "win64" fn get_last_error(this: *mut ParserObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_error
}

unsafe extern "win64" fn get_flags(_this: *mut ParserObj) -> u32 {
    0
}

unsafe extern "win64" fn set_input(this: *mut ParserObj, unk: *mut c_void) -> HRESULT {
    if this.is_null() || unk.is_null() {
        return E_INVALIDARG;
    }
    ComObj::add_ref(this);
    let _self_guard = SelfRefGuard(this);
    let qi = match method(unk, 0) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    let mut stream_ptr: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        qi,
        unk as u64,
        (&IID_IStream as *const Guid) as u64,
        (&raw mut stream_ptr) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    if stream_ptr.is_null() {
        return E_NOINTERFACE;
    }
    if let Err(err_hr) = method(stream_ptr, 2).and_then(|_| method(stream_ptr, 3)) {
        release_com(stream_ptr);
        return err_hr;
    }
    let old_stream = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = st.stream.take();
        st.reset_parse_data();
        st.stream = Some(Arc::new(TempCom(stream_ptr)));
        st.has_input = true;
        prev
    };
    drop(old_stream);
    S_OK
}

unsafe extern "win64" fn push_data(
    this: *mut ParserObj,
    data: *const u8,
    len: u32,
    last_buf: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let count = len as usize;
    if data.is_null() && count != 0 {
        return E_INVALIDARG;
    }
    if count > 0 && inaccessible(data as usize, count, false).is_some() {
        return E_POINTER;
    }
    let mut chunk = vec![0u8; count];
    if count > 0 {
        copy_nonoverlapping(data, chunk.as_mut_ptr(), count);
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(new_total) = st.total_raw_bytes.checked_add(count) else {
        return E_INVALIDARG;
    };
    if new_total > MAX_INPUT_BYTES {
        return E_INVALIDARG;
    }
    st.total_raw_bytes = new_total;
    st.raw_bytes.extend_from_slice(&chunk);
    st.has_input = true;
    if last_buf != FALSE {
        st.eof = true;
    }
    st.waiting = false;
    S_OK
}

unsafe extern "win64" fn run(this: *mut ParserObj, chars_limit: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::add_ref(this);
    let _self_guard = SelfRefGuard(this);

    let (factory_ref, epoch, need_start_doc) = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(factory) = st.factory.clone() else {
            return E_FAIL;
        };
        if st.stopped {
            return XML_E_STOPPED;
        }
        if !st.has_input {
            return st.last_error;
        }
        if st.running || chars_limit == 0 {
            return E_PENDING;
        }
        if st.last_error != S_OK && st.last_error != E_PENDING {
            return st.last_error;
        }
        st.suspended = false;
        st.running = true;
        st.waiting = false;
        let need_start = !st.started;
        if need_start {
            st.started = true;
        }
        (factory, st.reset_epoch, need_start)
    };

    struct RunGuard(*mut ParserObj);
    impl Drop for RunGuard {
        fn drop(&mut self) {
            unsafe {
                let mut st = ComObj::inner(self.0)
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                st.running = false;
            }
        }
    }
    let _run_guard = RunGuard(this);

    if need_start_doc {
        let hr = factory_notify_event(factory_ref.as_ptr(), this, XMLNF_STARTDOCUMENT);
        if hr != S_OK {
            if hr == E_PENDING {
                let mut st = ComObj::inner(this)
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                st.waiting = true;
                return E_PENDING;
            }
            return report_parser_error(this, factory_ref.as_ptr(), hr);
        }
    }

    let budget = if chars_limit > 0 {
        Some(chars_limit as usize)
    } else {
        None
    };
    let mut consumed = 0usize;

    loop {
        enum Step {
            ReadStream(Arc<TempCom>),
            FlushBegin(Vec<u16>, XmlNodeInfo),
            FlushEndEmpty(Vec<u16>, XmlNodeInfo, bool),
            EmitToken {
                token: Token,
                parent: *mut c_void,
                send_end_prolog: bool,
                depth: usize,
                found_non_ws: bool,
                found_root: bool,
                root_closed: bool,
            },
            Done,
            Pending,
            Stopped,
            Error(HRESULT),
        }

        let step = {
            let mut st = ComObj::inner(this)
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if st.reset_epoch != epoch {
                return S_OK;
            }
            if st.stopped {
                Step::Stopped
            } else if st.suspended {
                Step::Pending
            } else if let Some((buf, info)) = st.pending_begin.take() {
                Step::FlushBegin(buf, info)
            } else if let Some((buf, info, is_root)) = st.pending_end_empty.take() {
                Step::FlushEndEmpty(buf, info, is_root)
            } else if budget.is_some_and(|limit| consumed >= limit) {
                st.waiting = true;
                Step::Pending
            } else {
                match st.decode_pending_bytes() {
                    Err(hr) => Step::Error(hr),
                    Ok(()) => match scan_next_token(&st.chars, st.pos, st.eof) {
                        ScanResult::Token {
                            token,
                            start,
                            next_pos,
                        } => {
                            st.update_line_state(start);
                            consumed = consumed.saturating_add(next_pos - st.pos);
                            st.pos = next_pos;
                            let is_root_elem =
                                matches!(token, Token::StartElem { .. }) && st.stack.is_empty();
                            let send_end_prolog = is_root_elem && !st.end_prolog_sent;
                            if send_end_prolog {
                                st.end_prolog_sent = true;
                            }
                            Step::EmitToken {
                                token,
                                parent: st.current_parent,
                                send_end_prolog,
                                depth: st.stack.len(),
                                found_non_ws: st.found_non_ws,
                                found_root: st.found_root,
                                root_closed: st.root_closed,
                            }
                        }
                        ScanResult::NeedMore => {
                            if let Some(stream) = st.stream.clone() {
                                if !st.eof {
                                    Step::ReadStream(stream)
                                } else {
                                    Step::Pending
                                }
                            } else {
                                st.waiting = true;
                                Step::Pending
                            }
                        }
                        ScanResult::Eof => {
                            if !st.stack.is_empty() {
                                Step::Error(XML_E_UNCLOSEDTAG)
                            } else if !st.found_root {
                                Step::Error(XML_E_MISSINGROOT)
                            } else {
                                st.has_input = false;
                                st.waiting = false;
                                st.last_error = S_OK;
                                Step::Done
                            }
                        }
                        ScanResult::Err(hr) => Step::Error(hr),
                    },
                }
            }
        };

        match step {
            Step::Done => return S_OK,
            Step::Stopped => return S_OK,
            Step::Pending => return E_PENDING,
            Step::Error(hr) => return report_parser_error(this, factory_ref.as_ptr(), hr),
            Step::FlushBegin(buf, mut info) => {
                info.pwc_text = buf.as_ptr();
                let hr = factory_begin_children(factory_ref.as_ptr(), this, &mut info);
                drop(buf);
                if hr != S_OK {
                    return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                }
            }
            Step::FlushEndEmpty(buf, mut info, is_root) => {
                info.pwc_text = buf.as_ptr();
                let hr = factory_end_children(factory_ref.as_ptr(), this, TRUE, &mut info);
                drop(buf);
                if hr != S_OK {
                    return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                }
                if is_root {
                    let mut st = ComObj::inner(this)
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if st.reset_epoch == epoch {
                        st.root_closed = true;
                    }
                }
            }
            Step::ReadStream(stream_ref) => {
                let mut buf = [0u8; STREAM_READ_CHUNK];
                match stream_read_chunk(stream_ref.as_ptr(), &mut buf) {
                    Ok((n, is_eof)) => {
                        let mut st = ComObj::inner(this)
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if st.reset_epoch != epoch {
                            return S_OK;
                        }
                        if let Some(new_total) = st.total_raw_bytes.checked_add(n) {
                            if new_total > MAX_INPUT_BYTES {
                                drop(st);
                                return report_parser_error(
                                    this,
                                    factory_ref.as_ptr(),
                                    E_INVALIDARG,
                                );
                            }
                            st.total_raw_bytes = new_total;
                        } else {
                            drop(st);
                            return report_parser_error(this, factory_ref.as_ptr(), E_INVALIDARG);
                        }
                        if n > 0 {
                            st.raw_bytes.extend_from_slice(&buf[..n]);
                        }
                        if is_eof {
                            st.eof = true;
                        }
                    }
                    Err(E_PENDING) => {
                        let mut st = ComObj::inner(this)
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        st.waiting = true;
                        return E_PENDING;
                    }
                    Err(hr) => return report_parser_error(this, factory_ref.as_ptr(), hr),
                }
            }
            Step::EmitToken {
                token,
                parent,
                send_end_prolog,
                depth,
                found_non_ws,
                found_root,
                root_closed,
            } => {
                if send_end_prolog {
                    let hr = factory_notify_event(factory_ref.as_ptr(), this, XMLNF_ENDPROLOG);
                    if hr != S_OK {
                        if hr == E_PENDING {
                            let mut st = ComObj::inner(this)
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            st.waiting = true;
                            return E_PENDING;
                        }
                        return report_parser_error(this, factory_ref.as_ptr(), hr);
                    }
                }

                match token {
                    Token::XmlDecl { target, attrs } => {
                        if found_non_ws {
                            return report_parser_error(
                                this,
                                factory_ref.as_ptr(),
                                XML_E_INVALIDXMLDECL,
                            );
                        }
                        let hr = dispatch_node_with_attrs(
                            this,
                            factory_ref.as_ptr(),
                            parent,
                            XML_XMLDECL,
                            &target,
                            &attrs,
                            true,
                        );
                        if hr != S_OK {
                            return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                        }
                    }
                    Token::Pi { target, data } => {
                        {
                            let mut st = ComObj::inner(this)
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            st.found_non_ws = true;
                        }
                        let mut bufs = Vec::with_capacity(2);
                        let (t_buf, t_len) = make_wide_buf(&target);
                        bufs.push(t_buf);
                        let mut infos = vec![XmlNodeInfo::new(XML_PI, false, &bufs[0], t_len, 0)];
                        if !data.is_empty() {
                            let (d_buf, d_len) = make_wide_buf(&data);
                            bufs.push(d_buf);
                            infos.push(XmlNodeInfo::new(XML_PCDATA, true, &bufs[1], d_len, 0));
                        }
                        let mut ptrs: Vec<*mut XmlNodeInfo> =
                            infos.iter_mut().map(|n| n as *mut XmlNodeInfo).collect();
                        let hr = factory_create_node(
                            factory_ref.as_ptr(),
                            this,
                            parent,
                            ptrs.len() as u16,
                            ptrs.as_mut_ptr(),
                        );
                        if hr != S_OK {
                            return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                        }
                        let hr = factory_end_children(
                            factory_ref.as_ptr(),
                            this,
                            TRUE,
                            &mut infos[0],
                        );
                        if hr != S_OK {
                            return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                        }
                    }
                    Token::Comment(text) => {
                        {
                            let mut st = ComObj::inner(this)
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            st.found_non_ws = true;
                        }
                        let hr = dispatch_leaf_node(
                            this,
                            factory_ref.as_ptr(),
                            parent,
                            XML_COMMENT,
                            &text,
                        );
                        if hr != S_OK {
                            return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                        }
                    }
                    Token::Cdata(text) => {
                        if depth == 0 {
                            return report_parser_error(
                                this,
                                factory_ref.as_ptr(),
                                XML_E_INVALIDATROOTLEVEL,
                            );
                        }
                        let hr = dispatch_leaf_node(
                            this,
                            factory_ref.as_ptr(),
                            parent,
                            XML_CDATA,
                            &text,
                        );
                        if hr != S_OK {
                            return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                        }
                    }
                    Token::Text { text, is_ws } => {
                        if !is_ws {
                            if depth == 0 {
                                return report_parser_error(
                                    this,
                                    factory_ref.as_ptr(),
                                    XML_E_INVALIDATROOTLEVEL,
                                );
                            }
                            let hr = dispatch_leaf_node(
                                this,
                                factory_ref.as_ptr(),
                                parent,
                                XML_PCDATA,
                                &text,
                            );
                            if hr != S_OK {
                                return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                            }
                        } else {
                            let hr = dispatch_leaf_node(
                                this,
                                factory_ref.as_ptr(),
                                parent,
                                XML_WHITESPACE,
                                &text,
                            );
                            if hr != S_OK {
                                return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                            }
                        }
                    }
                    Token::StartElem { name, attrs, empty } => {
                        if depth == 0 && (found_root || root_closed) {
                            return report_parser_error(
                                this,
                                factory_ref.as_ptr(),
                                XML_E_MULTIPLEROOTS,
                            );
                        }
                        if depth >= MAX_NESTING_DEPTH {
                            return report_parser_error(
                                this,
                                factory_ref.as_ptr(),
                                XML_E_UNCLOSEDTAG,
                            );
                        }
                        {
                            let mut st = ComObj::inner(this)
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            st.found_non_ws = true;
                            if depth == 0 {
                                st.found_root = true;
                            }
                        }

                        let (elem_buf, elem_len) = make_wide_buf(&name);
                        let elem_ns = ns_prefix_len(&name);
                        let mut attr_bufs: Vec<(Vec<u16>, u32, u32, Vec<u16>, u32)> =
                            Vec::with_capacity(attrs.len());
                        for (k, v) in &attrs {
                            let (kb, kl) = make_wide_buf(k);
                            let (vb, vl) = make_wide_buf(v);
                            attr_bufs.push((kb, kl, ns_prefix_len(k), vb, vl));
                        }

                        let mut infos = Vec::with_capacity(1 + attr_bufs.len() * 2);
                        infos.push(XmlNodeInfo::new(
                            XML_ELEMENT,
                            false,
                            &elem_buf,
                            elem_len,
                            elem_ns,
                        ));
                        for (kb, kl, kns, vb, vl) in &attr_bufs {
                            infos.push(XmlNodeInfo::new(XML_ATTRIBUTE, false, kb, *kl, *kns));
                            infos.push(XmlNodeInfo::new(XML_PCDATA, true, vb, *vl, 0));
                        }
                        let mut ptrs: Vec<*mut XmlNodeInfo> =
                            infos.iter_mut().map(|n| n as *mut XmlNodeInfo).collect();

                        let hr = factory_create_node(
                            factory_ref.as_ptr(),
                            this,
                            parent,
                            ptrs.len() as u16,
                            ptrs.as_mut_ptr(),
                        );
                        if hr != S_OK {
                            return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                        }
                        let mut elem_info = infos[0];
                        let (cb_stopped, cb_suspended, cb_reset) = {
                            let st = ComObj::inner(this)
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            (st.stopped, st.suspended, st.reset_epoch != epoch)
                        };
                        if cb_reset || cb_stopped {
                            return S_OK;
                        }

                        if empty {
                            if cb_suspended {
                                let mut st = ComObj::inner(this)
                                    .state
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if st.reset_epoch == epoch {
                                    st.pending_end_empty =
                                        Some((elem_buf, elem_info, depth == 0));
                                }
                                return E_PENDING;
                            }
                            elem_info.pwc_text = elem_buf.as_ptr();
                            let hr = factory_end_children(
                                factory_ref.as_ptr(),
                                this,
                                TRUE,
                                &mut elem_info,
                            );
                            drop(elem_buf);
                            if hr != S_OK {
                                return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                            }
                            if depth == 0 {
                                let mut st = ComObj::inner(this)
                                    .state
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if st.reset_epoch == epoch {
                                    st.root_closed = true;
                                }
                            }
                        } else {
                            let new_parent = elem_info.p_node;
                            let bc_buf = elem_buf.clone();
                            {
                                let mut st = ComObj::inner(this)
                                    .state
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if st.reset_epoch != epoch {
                                    return S_OK;
                                }
                                let prev_parent = st.current_parent;
                                st.current_parent = new_parent;
                                st.stack.push(OpenElement {
                                    name,
                                    wide_buf: elem_buf,
                                    info: elem_info,
                                    prev_parent,
                                });
                                if cb_suspended {
                                    st.pending_begin = Some((bc_buf, elem_info));
                                    return E_PENDING;
                                }
                            }
                            elem_info.pwc_text = bc_buf.as_ptr();
                            let hr = factory_begin_children(
                                factory_ref.as_ptr(),
                                this,
                                &mut elem_info,
                            );
                            drop(bc_buf);
                            if hr != S_OK {
                                return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                            }
                        }
                    }
                    Token::EndElem(name) => {
                        let popped = {
                            let mut st = ComObj::inner(this)
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let Some(top) = st.stack.pop() else {
                                drop(st);
                                return report_parser_error(
                                    this,
                                    factory_ref.as_ptr(),
                                    XML_E_UNEXPECTEDEOF,
                                );
                            };
                            if top.name != name {
                                st.stack.push(top);
                                drop(st);
                                return report_parser_error(
                                    this,
                                    factory_ref.as_ptr(),
                                    XML_E_MISMATCHEDTAG,
                                );
                            }
                            st.current_parent = top.prev_parent;
                            if st.stack.is_empty() {
                                st.root_closed = true;
                            }
                            top
                        };
                        let mut end_info = popped.info;
                        end_info.pwc_text = popped.wide_buf.as_ptr();
                        let hr = factory_end_children(
                            factory_ref.as_ptr(),
                            this,
                            FALSE,
                            &mut end_info,
                        );
                        drop(popped.wide_buf);
                        if hr != S_OK {
                            return handle_callback_hr(this, factory_ref.as_ptr(), hr);
                        }
                    }
                }
            }
        }
    }
}

unsafe fn handle_callback_hr(
    this: *mut ParserObj,
    factory: *mut c_void,
    hr: HRESULT,
) -> HRESULT {
    if hr == E_PENDING {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.waiting = true;
        E_PENDING
    } else {
        report_parser_error(this, factory, hr)
    }
}

unsafe fn dispatch_leaf_node(
    this: *mut ParserObj,
    factory: *mut c_void,
    parent: *mut c_void,
    node_type: u32,
    text: &[u16],
) -> HRESULT {
    let (buf, len) = make_wide_buf(text);
    let mut info = XmlNodeInfo::new(node_type, true, &buf, len, 0);
    let mut ptr: *mut XmlNodeInfo = &mut info;
    factory_create_node(factory, this, parent, 1, &mut ptr)
}

unsafe fn dispatch_node_with_attrs(
    this: *mut ParserObj,
    factory: *mut c_void,
    parent: *mut c_void,
    node_type: u32,
    name: &[u16],
    attrs: &[(Vec<u16>, Vec<u16>)],
    empty: bool,
) -> HRESULT {
    let (name_buf, name_len) = make_wide_buf(name);
    let mut attr_bufs: Vec<(Vec<u16>, u32, u32, Vec<u16>, u32)> = Vec::with_capacity(attrs.len());
    for (k, v) in attrs {
        let (kb, kl) = make_wide_buf(k);
        let (vb, vl) = make_wide_buf(v);
        attr_bufs.push((kb, kl, ns_prefix_len(k), vb, vl));
    }
    let mut infos = Vec::with_capacity(1 + attr_bufs.len() * 2);
    infos.push(XmlNodeInfo::new(
        node_type,
        false,
        &name_buf,
        name_len,
        ns_prefix_len(name),
    ));
    for (kb, kl, kns, vb, vl) in &attr_bufs {
        infos.push(XmlNodeInfo::new(XML_ATTRIBUTE, false, kb, *kl, *kns));
        infos.push(XmlNodeInfo::new(XML_PCDATA, true, vb, *vl, 0));
    }
    let mut ptrs: Vec<*mut XmlNodeInfo> = infos.iter_mut().map(|n| n as *mut XmlNodeInfo).collect();
    let hr = factory_create_node(factory, this, parent, ptrs.len() as u16, ptrs.as_mut_ptr());
    if hr != S_OK {
        return hr;
    }
    if empty {
        factory_end_children(factory, this, TRUE, &mut infos[0])
    } else {
        S_OK
    }
}

unsafe extern "win64" fn get_parser_state(this: *mut ParserObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if st.last_error != S_OK {
        XMLPARSER_ERROR
    } else if st.stopped {
        XMLPARSER_STOPPED
    } else if st.suspended {
        XMLPARSER_SUSPENDED
    } else if !st.started {
        XMLPARSER_IDLE
    } else if st.waiting {
        XMLPARSER_WAITING
    } else {
        XMLPARSER_BUSY
    }
}

unsafe extern "win64" fn suspend(this: *mut ParserObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.suspended = true;
    S_OK
}

unsafe extern "win64" fn reset(this: *mut ParserObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (old_factory, old_stream) = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let f = st.factory.take();
        let s = st.stream.take();
        st.reset_parse_data();
        (f, s)
    };
    drop((old_factory, old_stream));
    S_OK
}

unsafe extern "win64" fn not_impl_1(_this: *mut ParserObj, _a1: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn not_impl_u32(_this: *mut ParserObj, _a1: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn not_impl_2(
    _this: *mut ParserObj,
    _a1: *const c_void,
    _a2: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn not_impl_3(
    _this: *mut ParserObj,
    _a1: *const c_void,
    _a2: *const c_void,
    _a3: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn not_impl_4(
    _this: *mut ParserObj,
    _a1: BOOL,
    _a2: *mut c_void,
    _a3: *mut c_void,
    _a4: u32,
) -> HRESULT {
    E_NOTIMPL
}

fn xml_parser_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 31]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query_interface as *const () as usize,       // 0: IUnknown::QueryInterface
            com_add_ref::<XmlParser> as *const () as usize, // 1: IUnknown::AddRef
            com_release::<XmlParser> as *const () as usize, // 2: IUnknown::Release
            set_factory as *const () as usize,           // 3: IXMLNodeSource::SetFactory
            get_factory as *const () as usize,           // 4: IXMLNodeSource::GetFactory
            abort as *const () as usize,                 // 5: IXMLNodeSource::Abort
            get_line_number as *const () as usize,       // 6: IXMLNodeSource::GetLineNumber
            get_line_position as *const () as usize,     // 7: IXMLNodeSource::GetLinePosition
            get_absolute_position as *const () as usize, // 8: IXMLNodeSource::GetAbsolutePosition
            get_line_buffer as *const () as usize,       // 9: IXMLNodeSource::GetLineBuffer
            get_last_error as *const () as usize,        // 10: IXMLNodeSource::GetLastError
            not_impl_1 as *const () as usize,            // 11: IXMLNodeSource::GetErrorInfo
            get_flags as *const () as usize,             // 12: IXMLNodeSource::GetFlags
            not_impl_1 as *const () as usize,            // 13: IXMLNodeSource::GetURL
            not_impl_3 as *const () as usize,            // 14: IXMLParser::SetURL
            not_impl_4 as *const () as usize,            // 15: IXMLParser::Load
            set_input as *const () as usize,             // 16: IXMLParser::SetInput
            push_data as *const () as usize,             // 17: IXMLParser::PushData
            not_impl_3 as *const () as usize,            // 18: IXMLParser::LoadDTD
            not_impl_2 as *const () as usize,            // 19: IXMLParser::LoadEntity
            not_impl_2 as *const () as usize,            // 20: IXMLParser::ParseEntity
            not_impl_2 as *const () as usize,            // 21: IXMLParser::ExpandEntity
            not_impl_1 as *const () as usize,            // 22: IXMLParser::SetRoot
            not_impl_1 as *const () as usize,            // 23: IXMLParser::GetRoot
            run as *const () as usize,                   // 24: IXMLParser::Run
            get_parser_state as *const () as usize,      // 25: IXMLParser::GetParserState
            suspend as *const () as usize,               // 26: IXMLParser::Suspend
            reset as *const () as usize,                 // 27: IXMLParser::Reset
            not_impl_u32 as *const () as usize,          // 28: IXMLParser::SetFlags
            not_impl_1 as *const () as usize,            // 29: IXMLParser::SetSecureBaseURL
            not_impl_1 as *const () as usize,            // 30: IXMLParser::GetSecureBaseURL
        ]
    })
}

/// `STDAPI GetXMLObject(IXMLParser **ppv)`
pub unsafe extern "win64" fn GetXMLObject(ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() || inaccessible(ppv as usize, size_of::<*mut c_void>(), true).is_some() {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    let parser = ComObj::new(
        xml_parser_vtable(),
        XmlParser {
            state: Mutex::new(ParserState::new()),
        },
    );
    ppv.write_unaligned(parser.cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::strings::to_wide_z;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Default)]
    struct FactoryLog {
        events: Vec<String>,
        errors: Vec<HRESULT>,
        last_line: u32,
        last_col: u32,
        last_abs: u32,
        last_line_buf: String,
        suspend_on_elem: Option<String>,
        abort_on_elem: Option<String>,
        suspended_once: bool,
    }

    #[allow(dead_code)]
    #[repr(C)]
    struct TestFactory {
        vtbl: *const usize,
        refs: AtomicU32,
        log: Mutex<FactoryLog>,
    }

    unsafe fn read_node_text(info: &XmlNodeInfo) -> String {
        if info.pwc_text.is_null() || info.ul_len == 0 {
            return String::new();
        }
        let slice = std::slice::from_raw_parts(info.pwc_text, info.ul_len as usize);
        String::from_utf16_lossy(slice)
    }

    unsafe extern "win64" fn tf_qi(
        this: *mut TestFactory,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if riid.is_null() {
            return E_POINTER;
        }
        if riid.read_unaligned() == IID_IUnknown {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn tf_add_ref(this: *mut TestFactory) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn tf_release(this: *mut TestFactory) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        prev.saturating_sub(1)
    }

    unsafe extern "win64" fn tf_notify(
        this: *mut TestFactory,
        _source: *mut c_void,
        event: u32,
    ) -> HRESULT {
        (*this)
            .log
            .lock()
            .unwrap()
            .events
            .push(format!("event:{event}"));
        S_OK
    }

    unsafe extern "win64" fn tf_begin_children(
        this: *mut TestFactory,
        _source: *mut c_void,
        info: *mut XmlNodeInfo,
    ) -> HRESULT {
        let n = info.read_unaligned();
        let name = read_node_text(&n);
        (*this)
            .log
            .lock()
            .unwrap()
            .events
            .push(format!("begin:{name}:node={:p}", n.p_node));
        S_OK
    }

    unsafe extern "win64" fn tf_end_children(
        this: *mut TestFactory,
        _source: *mut c_void,
        empty: BOOL,
        info: *mut XmlNodeInfo,
    ) -> HRESULT {
        let n = info.read_unaligned();
        let name = read_node_text(&n);
        (*this)
            .log
            .lock()
            .unwrap()
            .events
            .push(format!("end:{name}:empty={}:node={:p}", empty != FALSE, n.p_node));
        S_OK
    }

    unsafe extern "win64" fn tf_error(
        this: *mut TestFactory,
        _source: *mut c_void,
        hr: HRESULT,
        _count: u16,
        _recs: *mut *mut XmlNodeInfo,
    ) -> HRESULT {
        (*this).log.lock().unwrap().errors.push(hr);
        S_OK
    }

    unsafe extern "win64" fn tf_create_node(
        this: *mut TestFactory,
        source: *mut c_void,
        parent: *mut c_void,
        count: u16,
        recs: *mut *mut XmlNodeInfo,
    ) -> HRESULT {
        let mut parts = Vec::new();
        let mut first_elem_name: Option<String> = None;
        for idx in 0..count as usize {
            let p = recs.add(idx).read_unaligned();
            let mut n = p.read_unaligned();
            let txt = read_node_text(&n);
            if idx == 0 && n.dw_type == XML_ELEMENT {
                n.p_node = (0x1000usize + txt.len()) as *mut c_void;
                p.write_unaligned(n);
                first_elem_name = Some(txt.clone());
            }
            parts.push(format!(
                "t={}:ns={}:'{}'",
                n.dw_type, n.ul_ns_prefix_len, txt
            ));
        }

        let line = com_call_slot(source, 6, 0, 0, 0) as u32;
        let col = com_call_slot(source, 7, 0, 0, 0) as u32;
        let abs = com_call_slot(source, 8, 0, 0, 0) as u32;
        let mut lbuf: *const u16 = null();
        let mut llen = 0u32;
        let mut lstart = 0u32;
        assert_eq!(
            com_call_slot(
                source,
                9,
                (&raw mut lbuf) as u64,
                (&raw mut llen) as u64,
                (&raw mut lstart) as u64
            ),
            S_OK
        );
        let line_str = if !lbuf.is_null() && llen > 0 {
            String::from_utf16_lossy(std::slice::from_raw_parts(lbuf, llen as usize))
        } else {
            String::new()
        };

        let (do_suspend, do_abort) = {
            let mut log = (*this).log.lock().unwrap();
            log.events
                .push(format!("create:p={parent:p}:{}", parts.join("|")));
            if first_elem_name.is_some() {
                log.last_line = line;
                log.last_col = col;
                log.last_abs = abs;
                log.last_line_buf = line_str;
            }
            let s = first_elem_name
                .as_ref()
                .is_some_and(|n| log.suspend_on_elem.as_deref() == Some(n.as_str()) && !log.suspended_once);
            if s {
                log.suspended_once = true;
            }
            let a = first_elem_name
                .as_ref()
                .is_some_and(|n| log.abort_on_elem.as_deref() == Some(n.as_str()));
            (s, a)
        };
        if do_suspend {
            assert_eq!(com_call_slot(source, 26, 0, 0, 0), S_OK);
        }
        if do_abort {
            assert_eq!(com_call_slot(source, 5, 0, 0, 0), S_OK);
        }
        S_OK
    }

    fn test_factory_vtable() -> *const usize {
        static VT: OnceLock<[usize; 8]> = OnceLock::new();
        register_vtable_once(&VT, || {
            [
                tf_qi as *const () as usize,
                tf_add_ref as *const () as usize,
                tf_release as *const () as usize,
                tf_notify as *const () as usize,
                tf_begin_children as *const () as usize,
                tf_end_children as *const () as usize,
                tf_error as *const () as usize,
                tf_create_node as *const () as usize,
            ]
        })
    }

    fn make_factory() -> TestFactory {
        TestFactory {
            vtbl: test_factory_vtable(),
            refs: AtomicU32::new(1),
            log: Mutex::new(FactoryLog::default()),
        }
    }

    #[test]
    fn get_xml_object_abi_qi_unaligned_and_initial_state() {
        assert_eq!(
            crate::lookup("mscoree.dll", "GetXMLObject"),
            Some(GetXMLObject as *const ())
        );
        unsafe {
            assert_eq!(GetXMLObject(null_mut()), E_POINTER);

            let mut raw = [0x5au8; 16];
            let unaligned_out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(GetXMLObject(unaligned_out), S_OK);
            assert_eq!((raw[0], raw[9]), (0x5a, 0x5a));
            let parser = unaligned_out.read_unaligned();
            assert!(!parser.is_null());

            for iid in [
                IID_IUnknown,
                IID_IXML_NODE_SOURCE,
                IID_IXML_PARSER,
                IID_IXML_PARSER2,
            ] {
                let mut alias = null_mut();
                assert_eq!(com_call_qi(parser, &iid, &mut alias), S_OK);
                assert_eq!(alias, parser);
                assert_eq!(com_call_release(alias), 1);
            }
            let mut bogus = 0x1234usize as *mut c_void;
            assert_eq!(com_call_qi(parser, &IID_IStream, &mut bogus), E_NOINTERFACE);
            assert!(bogus.is_null());

            assert_eq!(com_call_slot(parser, 10, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(parser, 12, 0, 0, 0), 0);
            assert_eq!(com_call_slot(parser, 25, 0, 0, 0), XMLPARSER_IDLE);
            assert_eq!(com_call_slot(parser, 11, 0, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(parser, 24, (-1i32) as u32 as u64, 0, 0), E_FAIL);
            assert_eq!(com_call_release(parser), 0);
        }
    }

    #[test]
    fn push_data_streaming_and_config_stream_parse_xml() {
        unsafe {
            let mut parser = null_mut();
            assert_eq!(GetXMLObject(&mut parser), S_OK);
            let mut factory = make_factory();
            let factory_ptr = (&raw mut factory).cast::<c_void>();

            assert_eq!(com_call_slot(parser, 4, 0, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(parser, 3, factory_ptr as u64, 0, 0), S_OK);
            assert_eq!(factory.refs.load(Ordering::Acquire), 2);

            let mut got_raw = [0xaau8; 16];
            let got_out = got_raw.as_mut_ptr().add(3).cast::<*mut c_void>();
            assert_eq!(com_call_slot(parser, 4, got_out as u64, 0, 0), S_OK);
            assert_eq!(got_out.read_unaligned(), factory_ptr);
            assert_eq!((got_raw[2], got_raw[11]), (0xaa, 0xaa));
            assert_eq!(com_call_release(factory_ptr), 2);

            assert_eq!(com_call_slot(parser, 17, 0, 4, FALSE as u64), E_INVALIDARG);
            assert_eq!(com_call_slot(parser, 16, 0, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(parser, 16, factory_ptr as u64, 0, 0), E_NOINTERFACE);

            let xml = b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- note -->\n<cfg xmlns:ns=\"urn:t\">\n  <ns:item k=\"a&amp;b\">hi &lt;x&gt;<![CDATA[<raw>]]></ns:item>\n  <empty f=\"1\"/>\n</cfg>";
            let split = 86;
            assert_eq!(
                com_call_slot(parser, 17, xml.as_ptr() as u64, split as u64, FALSE as u64),
                S_OK
            );
            assert_eq!(
                com_call_slot(parser, 24, (-1i32) as u32 as u64, 0, 0),
                E_PENDING
            );
            assert_eq!(com_call_slot(parser, 25, 0, 0, 0), XMLPARSER_WAITING);

            assert_eq!(
                com_call_slot(
                    parser,
                    17,
                    xml[split..].as_ptr() as u64,
                    (xml.len() - split) as u64,
                    TRUE as u64
                ),
                S_OK
            );
            assert_eq!(com_call_slot(parser, 24, (-1i32) as u32 as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(parser, 10, 0, 0, 0), S_OK);

            {
                let log = factory.log.lock().unwrap();
                assert!(log.errors.is_empty());
                assert!(log.events.iter().any(|e| e == "event:0"));
                assert!(log.events.iter().any(|e| e == "event:5"));
                assert!(log.events.iter().any(|e| e.contains("t=4:ns=0:'xml'") && e.contains("'utf-8'")));
                assert!(log.events.iter().any(|e| e.contains("t=16:ns=0:' note '")));
                assert!(log.events.iter().any(|e| e.contains("t=1:ns=2:'ns:item'") && e.contains("'a&b'")));
                assert!(log.events.iter().any(|e| e.contains("t=13:ns=0:'hi <x>'")));
                assert!(log.events.iter().any(|e| e.contains("t=14:ns=0:'<raw>'")));
                assert!(log.events.iter().any(|e| e == "end:empty:empty=true:node=0x1005"));
                assert!(log.events.iter().any(|e| e == "end:cfg:empty=false:node=0x1003"));
                assert_eq!(log.last_line, 5);
                assert_eq!(log.last_col, 3);
                assert!(log.last_abs > 100);
                assert!(log.last_line_buf.contains("<empty f=\"1\"/>"));
            }

            // Reset releases held factory cleanly; then parse via CreateConfigStream.
            assert_eq!(com_call_slot(parser, 27, 0, 0, 0), S_OK);
            assert_eq!(factory.refs.load(Ordering::Acquire), 1);
            assert_eq!(com_call_slot(parser, 25, 0, 0, 0), XMLPARSER_IDLE);

            let root = std::env::temp_dir().join(format!("clr_xml73_{}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            let prefix = format!(r"C:\test_clr_xml73_{}", std::process::id());
            crate::path::add_mount(&prefix, &root);
            let cfg_bytes = b"\xEF\xBB\xBF<configuration><startup version=\"v4.0\"/></configuration>";
            std::fs::write(root.join("app.config"), cfg_bytes).unwrap();
            let path_w = to_wide_z(&format!(r"{prefix}\app.config"));
            let mut stream = null_mut();
            assert_eq!(super::super::CreateConfigStream(path_w.as_ptr(), &mut stream), S_OK);

            factory.log.lock().unwrap().events.clear();
            assert_eq!(com_call_slot(parser, 3, factory_ptr as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(parser, 16, stream as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(parser, 24, (-1i32) as u32 as u64, 0, 0), S_OK);
            {
                let log = factory.log.lock().unwrap();
                assert!(log.events.iter().any(|e| e.contains("t=1:ns=0:'startup'") && e.contains("'v4.0'")));
            }

            assert_eq!(com_call_release(parser), 0);
            assert_eq!(factory.refs.load(Ordering::Acquire), 1);
            assert_eq!(com_call_release(stream), 0);
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn errors_suspend_and_abort_follow_parser_state_machine() {
        unsafe {
            let mut parser = null_mut();
            assert_eq!(GetXMLObject(&mut parser), S_OK);
            let mut factory = make_factory();
            let factory_ptr = (&raw mut factory).cast::<c_void>();

            // 1. Mismatched end tag triggers Error + XMLNF_ENDDOCUMENT + XMLPARSER_ERROR.
            assert_eq!(com_call_slot(parser, 3, factory_ptr as u64, 0, 0), S_OK);
            let bad = b"<root><child></root>";
            assert_eq!(
                com_call_slot(parser, 17, bad.as_ptr() as u64, bad.len() as u64, TRUE as u64),
                S_OK
            );
            assert_eq!(
                com_call_slot(parser, 24, (-1i32) as u32 as u64, 0, 0),
                XML_E_MISMATCHEDTAG
            );
            assert_eq!(com_call_slot(parser, 10, 0, 0, 0), XML_E_MISMATCHEDTAG);
            assert_eq!(com_call_slot(parser, 25, 0, 0, 0), XMLPARSER_ERROR);
            {
                let log = factory.log.lock().unwrap();
                assert_eq!(log.errors, vec![XML_E_MISMATCHEDTAG]);
                assert!(log.events.iter().any(|e| e == "event:8"));
            }

            // 2. Suspend inside callback pauses with E_PENDING / XMLPARSER_SUSPENDED and resumes.
            assert_eq!(com_call_slot(parser, 27, 0, 0, 0), S_OK);
            {
                let mut log = factory.log.lock().unwrap();
                log.events.clear();
                log.errors.clear();
                log.suspend_on_elem = Some("pause".to_string());
            }
            assert_eq!(com_call_slot(parser, 3, factory_ptr as u64, 0, 0), S_OK);
            let doc = b"<root><pause/><after/></root>";
            assert_eq!(
                com_call_slot(parser, 17, doc.as_ptr() as u64, doc.len() as u64, TRUE as u64),
                S_OK
            );
            assert_eq!(
                com_call_slot(parser, 24, (-1i32) as u32 as u64, 0, 0),
                E_PENDING
            );
            assert_eq!(com_call_slot(parser, 25, 0, 0, 0), XMLPARSER_SUSPENDED);
            assert_eq!(com_call_slot(parser, 24, (-1i32) as u32 as u64, 0, 0), S_OK);
            assert!(factory
                .log
                .lock()
                .unwrap()
                .events
                .iter()
                .any(|e| e.contains("t=1:ns=0:'after'")));

            // 3. Abort inside callback transitions to XMLPARSER_STOPPED and subsequent Run -> XML_E_STOPPED.
            assert_eq!(com_call_slot(parser, 27, 0, 0, 0), S_OK);
            {
                let mut log = factory.log.lock().unwrap();
                log.events.clear();
                log.suspend_on_elem = None;
                log.abort_on_elem = Some("stop".to_string());
            }
            assert_eq!(com_call_slot(parser, 3, factory_ptr as u64, 0, 0), S_OK);
            let doc2 = b"<root><stop/><never/></root>";
            assert_eq!(
                com_call_slot(parser, 17, doc2.as_ptr() as u64, doc2.len() as u64, TRUE as u64),
                S_OK
            );
            assert_eq!(com_call_slot(parser, 24, (-1i32) as u32 as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(parser, 25, 0, 0, 0), XMLPARSER_STOPPED);
            assert_eq!(
                com_call_slot(parser, 24, (-1i32) as u32 as u64, 0, 0),
                XML_E_STOPPED
            );
            assert!(!factory
                .log
                .lock()
                .unwrap()
                .events
                .iter()
                .any(|e| e.contains("'never'")));

            // 4. Missing root, multiple roots, and unclosed tag error paths.
            for (xml_bytes, expected_hr) in [
                (&b"<!-- only comment -->"[..], XML_E_MISSINGROOT),
                (&b"<a/><b/>"[..], XML_E_MULTIPLEROOTS),
                (&b"<open>"[..], XML_E_UNCLOSEDTAG),
                (&b"bare text"[..], XML_E_INVALIDATROOTLEVEL),
            ] {
                assert_eq!(com_call_slot(parser, 27, 0, 0, 0), S_OK);
                {
                    let mut log = factory.log.lock().unwrap();
                    log.events.clear();
                    log.errors.clear();
                    log.abort_on_elem = None;
                }
                assert_eq!(com_call_slot(parser, 3, factory_ptr as u64, 0, 0), S_OK);
                assert_eq!(
                    com_call_slot(
                        parser,
                        17,
                        xml_bytes.as_ptr() as u64,
                        xml_bytes.len() as u64,
                        TRUE as u64
                    ),
                    S_OK
                );
                assert_eq!(
                    com_call_slot(parser, 24, (-1i32) as u32 as u64, 0, 0),
                    expected_hr
                );
                assert_eq!(com_call_slot(parser, 10, 0, 0, 0), expected_hr);
                assert_eq!(com_call_slot(parser, 25, 0, 0, 0), XMLPARSER_ERROR);
                assert_eq!(factory.log.lock().unwrap().errors, vec![expected_hr]);
            }

            assert_eq!(com_call_release(parser), 0);
            assert_eq!(factory.refs.load(Ordering::Acquire), 1);
        }
    }
}
