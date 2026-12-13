// Ported from Wine 11.23 dlls/xmllite/ (LGPL-2.1-or-later)
// Stream decoding, reader state and value chunks adapted from Wine 12.0-rc2
// dlls/xmllite/reader.c and dlls/xmllite/tests/reader.c (LGPL-2.1-or-later).
// Copyright 2010, 2012-2013, 2016-2017 Nikolay Sivov
//! xmllite.dll: Streaming XML 1.0 pull parser (`IXmlReader`, `IXmlReaderInput`)
//! and writer (`IXmlWriter`, `IXmlWriterOutput`) supporting UTF-8, UTF-16LE/BE,
//! US-ASCII, ISO-8859-1, namespaces, attributes, CDATA, comments, processing
//! instructions, DOCTYPE, and character/named entities.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_ISequentialStream,
    IID_IStream,
};
use crate::strings;
use crate::types::*;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

/// Ref-counted wrapper around an owned COM interface pointer so readers/writers
/// can clone the `Arc`, release their state `Mutex`, and invoke `AddRef` /
/// `Release` / stream I/O strictly outside the lock without reentrancy deadlocks
/// or concurrent use-after-free.
struct OwnedComPtr(*mut c_void);

unsafe impl Send for OwnedComPtr {}
unsafe impl Sync for OwnedComPtr {}

impl Drop for OwnedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                com_call_release(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

unsafe fn com_call_slot(obj: *mut c_void, slot: usize, args: &[u64]) -> Option<u64> {
    if obj.is_null() {
        return None;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return None;
    }
    let method = std::ptr::read_unaligned(vtbl.add(slot));
    if method == 0 {
        return None;
    }
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    Some(crate::call_guest8(
        method,
        obj as u64,
        a(0),
        a(1),
        a(2),
        a(3),
        a(4),
        a(5),
        a(6),
    ))
}

// ---------------------------------------------------------------------------
// Constants, IIDs, Enums, and Error Codes (xmllite.idl)
// ---------------------------------------------------------------------------

const IID_IXmlReader: Guid = guid("7279fc81-709d-4095-b63d-69fe4b0d9030");
const IID_IXmlReaderInput: Guid = guid("0b3ccc9b-9214-428b-a2ae-ef3aa871afda");
const IID_IXmlWriter: Guid = guid("7279fc88-709d-4095-b63d-69fe4b0d9030");
const IID_IXmlWriterOutput: Guid = guid("c1131708-0f59-477f-9359-7d332451bc1a");

// XmlNodeType
const XML_NODE_NONE: u32 = 0;
const XML_NODE_ELEMENT: u32 = 1;
const XML_NODE_ATTRIBUTE: u32 = 2;
const XML_NODE_TEXT: u32 = 3;
const XML_NODE_CDATA: u32 = 4;
const XML_NODE_PI: u32 = 7;
const XML_NODE_COMMENT: u32 = 8;
const XML_NODE_DOCTYPE: u32 = 10;
const XML_NODE_WHITESPACE: u32 = 13;
const XML_NODE_END_ELEMENT: u32 = 15;
const XML_NODE_XML_DECLARATION: u32 = 17;

// XmlReadState
const XML_READ_STATE_INITIAL: isize = 0;
const XML_READ_STATE_INTERACTIVE: isize = 1;
const XML_READ_STATE_ERROR: isize = 2;
const XML_READ_STATE_EOF: isize = 3;
const XML_READ_STATE_CLOSED: isize = 4;

// XmlConformanceLevel
const XML_CONFORMANCE_AUTO: isize = 0;
const XML_CONFORMANCE_FRAGMENT: isize = 1;
const XML_CONFORMANCE_DOCUMENT: isize = 2;

// DtdProcessing
const DTD_PROHIBIT: isize = 0;
const DTD_PARSE: isize = 1;

// XmlReaderProperty
const PROP_READER_MULTI_LANGUAGE: u32 = 0;
const PROP_READER_CONFORMANCE_LEVEL: u32 = 1;
const PROP_READER_RANDOM_ACCESS: u32 = 2;
const PROP_READER_XML_RESOLVER: u32 = 3;
const PROP_READER_DTD_PROCESSING: u32 = 4;
const PROP_READER_READ_STATE: u32 = 5;
const PROP_READER_MAX_ELEMENT_DEPTH: u32 = 6;
const PROP_READER_MAX_ENTITY_EXPANSION: u32 = 7;

// XmlWriterProperty
const PROP_WRITER_MULTI_LANGUAGE: u32 = 0;
const PROP_WRITER_INDENT: u32 = 1;
const PROP_WRITER_BYTE_ORDER_MARK: u32 = 2;
const PROP_WRITER_OMIT_XML_DECL: u32 = 3;
const PROP_WRITER_CONFORMANCE_LEVEL: u32 = 4;

// XmlStandalone
const XML_STANDALONE_OMIT: u32 = 0;
const XML_STANDALONE_YES: u32 = 1;
const XML_STANDALONE_NO: u32 = 2;

// XmlError HRESULTs
const E_PENDING: HRESULT = 0x8000_000Au32 as i32;
const E_ABORT: HRESULT = 0x8000_4004u32 as i32;
const MX_E_INPUTEND: HRESULT = 0xC00C_EE01u32 as i32;
const MX_E_ENCODING: HRESULT = 0xC00C_EE02u32 as i32;
const WC_E_WHITESPACE: HRESULT = 0xC00C_EE21u32 as i32;
const WC_E_SEMICOLON: HRESULT = 0xC00C_EE22u32 as i32;
const WC_E_GREATERTHAN: HRESULT = 0xC00C_EE23u32 as i32;
const WC_E_QUOTE: HRESULT = 0xC00C_EE24u32 as i32;
const WC_E_EQUAL: HRESULT = 0xC00C_EE25u32 as i32;
const WC_E_NAMECHARACTER: HRESULT = 0xC00C_EE2Cu32 as i32;
const WC_E_SYNTAX: HRESULT = 0xC00C_EE2Du32 as i32;
const WC_E_CDSECT: HRESULT = 0xC00C_EE2Eu32 as i32;
const WC_E_COMMENT: HRESULT = 0xC00C_EE2Fu32 as i32;
const WC_E_NAME: HRESULT = 0xC00C_EE39u32 as i32;
const WC_E_ROOTELEMENT: HRESULT = 0xC00C_EE3Au32 as i32;
const WC_E_ELEMENTMATCH: HRESULT = 0xC00C_EE3Bu32 as i32;
const WC_E_UNIQUEATTRIBUTE: HRESULT = 0xC00C_EE3Cu32 as i32;
const WC_E_UNDECLAREDENTITY: HRESULT = 0xC00C_EE47u32 as i32;
const WC_E_PI: HRESULT = 0xC00C_EE4Au32 as i32;
const WC_E_DTDPROHIBITED: HRESULT = 0xC00C_EE4Fu32 as i32;
const NC_E_UNDECLAREDPREFIX: HRESULT = 0xC00C_EE64u32 as i32;
const SC_E_MAXELEMENTDEPTH: HRESULT = 0xC00C_EE81u32 as i32;
const WR_E_NONWHITESPACE: HRESULT = 0xC00C_EF01u32 as i32;
const WR_E_DUPLICATEATTRIBUTE: HRESULT = 0xC00C_EF04u32 as i32;
const WR_E_INVALIDACTION: HRESULT = 0xC00C_EF0Bu32 as i32;
const XML_E_INVALID_DECIMAL: HRESULT = 0xC00C_E01Du32 as i32;
const XML_E_INVALID_HEXIDECIMAL: HRESULT = 0xC00C_E01Eu32 as i32;
const XML_E_INVALID_UNICODE: HRESULT = 0xC00C_E01Fu32 as i32;

const XML_NS_URI: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS_URI: &str = "http://www.w3.org/2000/xmlns/";

// ---------------------------------------------------------------------------
// Encoding Helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum XmlEncoding {
    Auto,
    Utf8,
    Utf16Le,
    Utf16Be,
    UsAscii,
    Latin1,
    Unknown,
}

impl XmlEncoding {
    fn from_codepage(cp: u32) -> Self {
        match cp {
            0 | 65001 => Self::Utf8,
            1200 => Self::Utf16Le,
            1201 => Self::Utf16Be,
            20127 => Self::UsAscii,
            28591 | 1252 => Self::Latin1,
            _ => Self::Unknown,
        }
    }

    fn from_name(name: &str) -> Self {
        let lower = name.trim().to_ascii_lowercase();
        match lower.as_str() {
            "" | "utf-8" | "utf8" => Self::Utf8,
            "utf-16" | "utf-16le" | "utf16" | "utf16le" | "unicode" => Self::Utf16Le,
            "utf-16be" | "utf16be" => Self::Utf16Be,
            "us-ascii" | "ascii" => Self::UsAscii,
            "iso-8859-1" | "latin1" | "windows-1252" => Self::Latin1,
            _ => Self::Unknown,
        }
    }

    fn canonical_name(self) -> &'static str {
        match self {
            Self::Auto | Self::Utf8 | Self::Unknown => "UTF-8",
            Self::Utf16Le => "UTF-16",
            Self::Utf16Be => "UTF-16BE",
            Self::UsAscii => "US-ASCII",
            Self::Latin1 => "ISO-8859-1",
        }
    }
}

/// Only an incomplete BOM or code point survives a successful feed. In
/// particular, don't convert the same UTF-16 block again after a refill.
struct XmlDecoder {
    encoding: XmlEncoding,
    hint: bool,
    start: bool,
    raw: Vec<u8>,
    prev_cr: bool,
}

impl XmlDecoder {
    fn new(encoding: XmlEncoding, hint: bool) -> Self {
        Self { encoding, hint, start: true, raw: Vec::new(), prev_cr: false }
    }

    fn feed(&mut self, bytes: &[u8], end: bool, out: &mut Vec<char>) -> Result<(), HRESULT> {
        self.raw.try_reserve(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;
        self.raw.extend_from_slice(bytes);
        let mut data = self.raw.as_slice();
        if self.start {
            // A sequential stream may split even the BOM over several Read calls.
            if !end && (data.len() < 2 || data == [0xef, 0xbb]) {
                return Ok(());
            }
            self.start = false;
            let (enc, skip) = match data {
                [0xef, 0xbb, 0xbf, ..] => (XmlEncoding::Utf8, 3),
                [0xff, 0xfe, ..] => (XmlEncoding::Utf16Le, 2),
                [0xfe, 0xff, ..] => (XmlEncoding::Utf16Be, 2),
                _ if self.encoding != XmlEncoding::Auto && !self.hint => (self.encoding, 0),
                [b'<', 0, ..] => (XmlEncoding::Utf16Le, 0),
                [0, b'<', ..] => (XmlEncoding::Utf16Be, 0),
                _ if self.encoding == XmlEncoding::Auto => (XmlEncoding::Utf8, 0),
                _ => (self.encoding, 0),
            };
            self.encoding = enc;
            data = &data[skip..];
        }

        out.try_reserve(data.len()).map_err(|_| E_OUTOFMEMORY)?;
        let prev_cr = &mut self.prev_cr;
        let mut push = |c| {
            // XML 1.0 §2.11 also applies across input buffer boundaries.
            if !(*prev_cr && c == '\n') {
                out.push(if c == '\r' { '\n' } else { c });
            }
            *prev_cr = c == '\r';
        };
        let consumed = match self.encoding {
            XmlEncoding::Utf8 => {
                let text = match std::str::from_utf8(data) {
                    Ok(text) => text,
                    Err(e) if !end && e.error_len().is_none() => {
                        std::str::from_utf8(&data[..e.valid_up_to()]).map_err(|_| MX_E_ENCODING)?
                    }
                    Err(_) => return Err(MX_E_ENCODING),
                };
                text.chars().for_each(push);
                text.len()
            }
            XmlEncoding::Latin1 | XmlEncoding::UsAscii => {
                if self.encoding == XmlEncoding::UsAscii && !data.is_ascii() {
                    return Err(MX_E_ENCODING);
                }
                data.iter().copied().map(char::from).for_each(push);
                data.len()
            }
            XmlEncoding::Utf16Le | XmlEncoding::Utf16Be => {
                let le = self.encoding == XmlEncoding::Utf16Le;
                let unit = |pair: &[u8]| {
                    if le {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        u16::from_be_bytes([pair[0], pair[1]])
                    }
                };
                let mut count = data.len() & !1;
                if end && count != data.len() {
                    return Err(MX_E_ENCODING);
                }
                if !end && count >= 2 && (0xd800..=0xdbff).contains(&unit(&data[count - 2..])) {
                    count -= 2;
                }
                for c in char::decode_utf16(data[..count].chunks_exact(2).map(unit)) {
                    push(c.map_err(|_| MX_E_ENCODING)?);
                }
                count
            }
            XmlEncoding::Auto | XmlEncoding::Unknown => return Err(MX_E_ENCODING),
        };
        let remaining = data.len() - consumed;
        self.raw.drain(..self.raw.len() - remaining);
        Ok(())
    }
}

fn encode_u16_to_bytes(units: &[u16], enc: XmlEncoding) -> Result<Vec<u8>, HRESULT> {
    match enc {
        XmlEncoding::Utf16Le => {
            let mut out = Vec::with_capacity(units.len() * 2);
            for &u in units {
                out.extend_from_slice(&u.to_le_bytes());
            }
            Ok(out)
        }
        XmlEncoding::Utf16Be => {
            let mut out = Vec::with_capacity(units.len() * 2);
            for &u in units {
                out.extend_from_slice(&u.to_be_bytes());
            }
            Ok(out)
        }
        XmlEncoding::Utf8 | XmlEncoding::Auto => Ok(String::from_utf16_lossy(units).into_bytes()),
        XmlEncoding::UsAscii => {
            let s = String::from_utf16_lossy(units);
            Ok(s.chars().map(|c| if (c as u32) < 0x80 { c as u8 } else { b'?' }).collect())
        }
        XmlEncoding::Latin1 => {
            let s = String::from_utf16_lossy(units);
            Ok(s.chars().map(|c| if (c as u32) <= 0xFF { c as u8 } else { b'?' }).collect())
        }
        XmlEncoding::Unknown => Err(MX_E_ENCODING),
    }
}

fn wide_boxed(s: &str) -> Box<[u16]> {
    s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>().into_boxed_slice()
}

fn empty_wide_box() -> Box<[u16]> {
    Box::new([0u16])
}

unsafe fn write_str_out(
    boxed: &[u16],
    out_ptr: *mut LPCWSTR,
    out_len: *mut u32,
) -> HRESULT {
    let len = boxed.len().saturating_sub(1) as u32;
    if !out_ptr.is_null() {
        std::ptr::write_unaligned(out_ptr, boxed.as_ptr());
    }
    if !out_len.is_null() {
        std::ptr::write_unaligned(out_len, len);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IXmlReaderInput
// ---------------------------------------------------------------------------

struct XmlReaderInputInner {
    stream_unk: *mut c_void,
    encoding: XmlEncoding,
    hint: bool,
    base_uri: Box<[u16]>,
}

impl Drop for XmlReaderInputInner {
    fn drop(&mut self) {
        if !self.stream_unk.is_null() {
            unsafe {
                com_call_release(self.stream_unk);
            }
            self.stream_unk = std::ptr::null_mut();
        }
    }
}

static READER_INPUT_VTBL: OnceLock<[usize; 3]> = OnceLock::new();

unsafe extern "win64" fn reader_input_qi(
    this: *mut ComObj<XmlReaderInputInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IXmlReaderInput])
}

fn reader_input_vtbl() -> *const usize {
    register_vtable_once(&READER_INPUT_VTBL, || {
        [
            reader_input_qi as *const () as usize,
            com_add_ref::<XmlReaderInputInner> as *const () as usize,
            com_release::<XmlReaderInputInner> as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IXmlReader (streaming pull parser)
// ---------------------------------------------------------------------------

struct ParsedAttr {
    qname: Box<[u16]>,
    local: Box<[u16]>,
    prefix: Box<[u16]>,
    ns_uri: Box<[u16]>,
    value: Box<[u16]>,
    local_str: String,
    ns_str: String,
    line: u32,
    col: u32,
}

struct OpenElem {
    qname: String,
    ns_mark: usize,
}

// Keep both references alive while Read runs or re-enters SetInput.
struct ReaderInput {
    stream: OwnedComPtr,
    _owner: OwnedComPtr,
}

// Look ahead for a complete node before committing changes to the namespace
// and element stacks. Offsets are relative to the start of the unfinished
// node so an E_PENDING retry can continue without scanning its prefix again.
#[derive(Default)]
struct NodeScan {
    checked: usize,
    quote: Option<char>,
    in_subset: bool,
}

impl NodeScan {
    fn ready(&mut self, chars: &[char]) -> bool {
        let Some(first) = chars.first() else { return false };
        if *first != '<' {
            let found = chars[self.checked..].contains(&'<');
            self.checked = chars.len();
            return found;
        }

        // A terminator can straddle successive reads.
        let (prefix_len, end): (usize, &[char]) = match chars {
            ['<', '?', ..] => (2, &['?', '>']),
            ['<', '!', '-', '-', ..] => (4, &['-', '-', '>']),
            ['<', '!', '[', 'C', 'D', 'A', 'T', 'A', '[', ..] => (9, &[']', ']', '>']),
            _ => (0, &[]),
        };
        if !end.is_empty() {
            let start = self.checked.saturating_sub(end.len() - 1).max(prefix_len);
            self.checked = chars.len();
            return chars[start..].windows(end.len()).any(|w| w == end);
        }

        let doctype = chars.starts_with(&['<', '!', 'D', 'O', 'C', 'T', 'Y', 'P', 'E']);
        for &c in &chars[self.checked..] {
            if let Some(q) = self.quote {
                if c == q {
                    self.quote = None;
                }
            } else {
                match c {
                    '"' | '\'' => self.quote = Some(c),
                    '[' if doctype => self.in_subset = true,
                    ']' if doctype => self.in_subset = false,
                    '>' if !self.in_subset => return true,
                    _ => (),
                }
            }
        }
        self.checked = chars.len();
        false
    }
}

struct XmlReaderState {
    read_state: isize,
    error_hr: HRESULT,
    conformance: isize,
    dtd_processing: isize,
    max_element_depth: u32,
    max_entity_expansion: u32,
    random_access: isize,
    mlang: Option<Arc<OwnedComPtr>>,
    resolver: Option<Arc<OwnedComPtr>>,

    // Input buffer
    input: Option<Arc<ReaderInput>>,
    generation: u64,
    decoder: XmlDecoder,
    scan: NodeScan,
    reading: bool,
    stream_end: bool,
    base_uri: Box<[u16]>,
    chars: Vec<char>,
    pos: usize,
    line: u32,
    col: u32,

    // Current node state
    node_type: u32,
    is_empty_element: bool,
    depth: u32,
    node_line: u32,
    node_col: u32,
    qname: Box<[u16]>,
    local: Box<[u16]>,
    prefix: Box<[u16]>,
    ns_uri: Box<[u16]>,
    value: Box<[u16]>,
    chunk_offset: isize, // negative after GetValue returns an unread suffix

    // Attributes on current element / xmldecl / doctype
    attrs: Vec<ParsedAttr>,
    cur_attr: Option<usize>,

    // Stacks
    elem_stack: Vec<OpenElem>,
    ns_stack: Vec<(String, String)>, // (prefix, uri); prefix "" = default ns
    pending_pop_empty_ns: Option<usize>,
    seen_root: bool,
}

fn is_xml_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

fn is_name_start(c: char) -> bool {
    c == '_'
        || c == ':'
        || c.is_ascii_alphabetic()
        || ('\u{00C0}'..='\u{00D6}').contains(&c)
        || ('\u{00D8}'..='\u{00F6}').contains(&c)
        || ('\u{00F8}'..='\u{02FF}').contains(&c)
        || ('\u{0370}'..='\u{037D}').contains(&c)
        || ('\u{037F}'..='\u{1FFF}').contains(&c)
        || ('\u{200C}'..='\u{200D}').contains(&c)
        || ('\u{2070}'..='\u{218F}').contains(&c)
        || ('\u{2C00}'..='\u{2FEF}').contains(&c)
        || ('\u{3001}'..='\u{D7FF}').contains(&c)
        || ('\u{F900}'..='\u{FDCF}').contains(&c)
        || ('\u{FDF0}'..='\u{FFFD}').contains(&c)
        || (c as u32) >= 0x10000
}

fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || c == '-'
        || c == '.'
        || c.is_ascii_digit()
        || c == '\u{00B7}'
        || ('\u{0300}'..='\u{036F}').contains(&c)
        || ('\u{203F}'..='\u{2040}').contains(&c)
}

fn split_qname(qname: &str) -> (&str, &str) {
    if let Some((pfx, loc)) = qname.split_once(':') {
        (pfx, loc)
    } else {
        ("", qname)
    }
}

impl XmlReaderState {
    fn new() -> Self {
        Self {
            read_state: XML_READ_STATE_CLOSED,
            error_hr: S_OK,
            conformance: XML_CONFORMANCE_DOCUMENT,
            dtd_processing: DTD_PROHIBIT,
            max_element_depth: 256,
            max_entity_expansion: 0,
            random_access: 0,
            mlang: None,
            resolver: None,
            input: None,
            generation: 0,
            decoder: XmlDecoder::new(XmlEncoding::Auto, false),
            scan: NodeScan::default(),
            reading: false,
            stream_end: false,
            base_uri: empty_wide_box(),
            chars: Vec::new(),
            pos: 0,
            line: 1,
            col: 1,
            node_type: XML_NODE_NONE,
            is_empty_element: false,
            depth: 0,
            node_line: 1,
            node_col: 1,
            qname: empty_wide_box(),
            local: empty_wide_box(),
            prefix: empty_wide_box(),
            ns_uri: empty_wide_box(),
            value: empty_wide_box(),
            chunk_offset: 0,
            attrs: Vec::new(),
            cur_attr: None,
            elem_stack: Vec::new(),
            ns_stack: Vec::new(),
            pending_pop_empty_ns: None,
            seen_root: false,
        }
    }

    fn reset_parse_state(&mut self) {
        self.read_state = XML_READ_STATE_INITIAL;
        self.error_hr = S_OK;
        self.generation = self.generation.wrapping_add(1);
        self.decoder = XmlDecoder::new(XmlEncoding::Auto, false);
        self.scan = NodeScan::default();
        self.reading = false;
        self.stream_end = false;
        self.base_uri = empty_wide_box();
        self.chars.clear();
        self.pos = 0;
        self.line = 1;
        self.col = 1;
        self.node_type = XML_NODE_NONE;
        self.is_empty_element = false;
        self.depth = 0;
        self.node_line = 1;
        self.node_col = 1;
        self.qname = empty_wide_box();
        self.local = empty_wide_box();
        self.prefix = empty_wide_box();
        self.ns_uri = empty_wide_box();
        self.value = empty_wide_box();
        self.chunk_offset = 0;
        self.attrs.clear();
        self.cur_attr = None;
        self.elem_stack.clear();
        self.ns_stack.clear();
        self.pending_pop_empty_ns = None;
        self.seen_root = false;
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn starts_with(&self, s: &str) -> bool {
        let mut idx = self.pos;
        for ch in s.chars() {
            if self.chars.get(idx) != Some(&ch) {
                return false;
            }
            idx += 1;
        }
        true
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    fn skip_spaces(&mut self) -> bool {
        let mut skipped = false;
        while let Some(c) = self.peek() {
            if is_xml_space(c) {
                self.bump();
                skipped = true;
            } else {
                break;
            }
        }
        skipped
    }

    fn read_name(&mut self) -> Result<String, HRESULT> {
        let Some(first) = self.peek() else {
            return Err(MX_E_INPUTEND);
        };
        if !is_name_start(first) {
            return Err(WC_E_NAMECHARACTER);
        }
        let mut s = String::new();
        s.push(self.bump().unwrap());
        while let Some(c) = self.peek() {
            if is_name_char(c) {
                s.push(self.bump().unwrap());
            } else {
                break;
            }
        }
        Ok(s)
    }

    fn decode_entity(&mut self) -> Result<char, HRESULT> {
        // Assumes '&' has already been consumed.
        if self.peek() == Some('#') {
            self.bump();
            let is_hex = if self.peek() == Some('x') {
                self.bump();
                true
            } else {
                false
            };
            let mut digits = String::new();
            let mut closed = false;
            while let Some(c) = self.peek() {
                if c == ';' {
                    self.bump();
                    closed = true;
                    break;
                }
                let valid = if is_hex {
                    c.is_ascii_hexdigit()
                } else {
                    c.is_ascii_digit()
                };
                if !valid {
                    return Err(if digits.is_empty() {
                        if is_hex {
                            XML_E_INVALID_HEXIDECIMAL
                        } else {
                            XML_E_INVALID_DECIMAL
                        }
                    } else {
                        WC_E_SEMICOLON
                    });
                }
                digits.push(self.bump().unwrap());
            }
            if digits.is_empty() {
                return Err(if is_hex {
                    XML_E_INVALID_HEXIDECIMAL
                } else {
                    XML_E_INVALID_DECIMAL
                });
            }
            if !closed {
                return Err(WC_E_SEMICOLON);
            }
            let code = if is_hex {
                u32::from_str_radix(&digits, 16).map_err(|_| XML_E_INVALID_HEXIDECIMAL)?
            } else {
                digits.parse::<u32>().map_err(|_| XML_E_INVALID_DECIMAL)?
            };
            if code == 0 {
                return Err(XML_E_INVALID_UNICODE);
            }
            char::from_u32(code).ok_or(XML_E_INVALID_UNICODE)
        } else {
            let mut name = String::new();
            let mut closed = false;
            while let Some(c) = self.peek() {
                if c == ';' {
                    self.bump();
                    closed = true;
                    break;
                }
                if is_name_char(c) {
                    name.push(self.bump().unwrap());
                } else {
                    return Err(WC_E_SEMICOLON);
                }
            }
            if !closed {
                return Err(WC_E_SEMICOLON);
            }
            match name.as_str() {
                "amp" => Ok('&'),
                "lt" => Ok('<'),
                "gt" => Ok('>'),
                "quot" => Ok('"'),
                "apos" => Ok('\''),
                _ => Err(WC_E_UNDECLAREDENTITY),
            }
        }
    }

    fn read_attr_value(&mut self) -> Result<String, HRESULT> {
        let quote = match self.bump() {
            Some('"') => '"',
            Some('\'') => '\'',
            Some(_) => return Err(WC_E_QUOTE),
            None => return Err(MX_E_INPUTEND),
        };
        let mut val = String::new();
        while let Some(c) = self.bump() {
            if c == quote {
                return Ok(val);
            }
            if c == '<' {
                return Err(WC_E_SYNTAX);
            }
            if c == '&' {
                val.push(self.decode_entity()?);
            } else if c == '\t' || c == '\n' {
                val.push(' ');
            } else {
                val.push(c);
            }
        }
        Err(MX_E_INPUTEND)
    }

    fn lookup_ns(&self, prefix: &str) -> Option<String> {
        if prefix == "xml" {
            return Some(XML_NS_URI.to_string());
        }
        if prefix == "xmlns" {
            return Some(XMLNS_NS_URI.to_string());
        }
        for (p, u) in self.ns_stack.iter().rev() {
            if p == prefix {
                return Some(u.clone());
            }
        }
        None
    }

    fn set_node_strings(&mut self, qname: &str, local: &str, prefix: &str, ns: &str, val: &str) {
        self.qname = wide_boxed(qname);
        self.local = wide_boxed(local);
        self.prefix = wide_boxed(prefix);
        self.ns_uri = wide_boxed(ns);
        self.value = wide_boxed(val);
        self.chunk_offset = 0;
    }

    fn fail(&mut self, hr: HRESULT) -> HRESULT {
        self.read_state = XML_READ_STATE_ERROR;
        self.error_hr = hr;
        self.node_type = XML_NODE_NONE;
        self.depth = 0;
        self.cur_attr = None;
        self.attrs.clear();
        self.set_node_strings("", "", "", "", "");
        hr
    }

    fn parse_next(&mut self) -> HRESULT {
        if let Some(mark) = self.pending_pop_empty_ns.take() {
            self.ns_stack.truncate(mark);
        }
        self.attrs.clear();
        self.cur_attr = None;
        self.is_empty_element = false;

        if self.pos >= self.chars.len() {
            if !self.elem_stack.is_empty() {
                return self.fail(MX_E_INPUTEND);
            }
            if self.conformance == XML_CONFORMANCE_DOCUMENT && !self.seen_root {
                return self.fail(WC_E_ROOTELEMENT);
            }
            self.read_state = XML_READ_STATE_EOF;
            self.node_type = XML_NODE_NONE;
            self.depth = 0;
            self.set_node_strings("", "", "", "", "");
            return S_FALSE;
        }

        self.read_state = XML_READ_STATE_INTERACTIVE;
        self.node_line = self.line;
        self.node_col = self.col;

        if self.peek() == Some('<') {
            if self.starts_with("<?") {
                self.parse_pi_or_xmldecl()
            } else if self.starts_with("<!--") {
                self.parse_comment()
            } else if self.starts_with("<![CDATA[") {
                self.parse_cdata()
            } else if self.starts_with("<!DOCTYPE") {
                self.parse_doctype()
            } else if self.starts_with("</") {
                self.parse_end_element()
            } else {
                self.parse_start_element()
            }
        } else {
            self.parse_text_or_whitespace()
        }
    }

    fn parse_pi_or_xmldecl(&mut self) -> HRESULT {
        // Consume "<?"
        self.bump();
        self.bump();
        let target = match self.read_name() {
            Ok(n) => n,
            Err(hr) => return self.fail(hr),
        };
        if target.eq_ignore_ascii_case("xml") {
            // XML declaration: parse pseudo-attributes version, encoding, standalone
            let mut attrs = Vec::new();
            loop {
                let had_ws = self.skip_spaces();
                if self.starts_with("?>") {
                    self.bump();
                    self.bump();
                    break;
                }
                if !had_ws {
                    return self.fail(WC_E_WHITESPACE);
                }
                let al = self.line;
                let ac = self.col;
                let aname = match self.read_name() {
                    Ok(n) => n,
                    Err(hr) => return self.fail(hr),
                };
                self.skip_spaces();
                if self.bump() != Some('=') {
                    return self.fail(WC_E_EQUAL);
                }
                self.skip_spaces();
                let aval = match self.read_attr_value() {
                    Ok(v) => v,
                    Err(hr) => return self.fail(hr),
                };
                attrs.push(ParsedAttr {
                    qname: wide_boxed(&aname),
                    local: wide_boxed(&aname),
                    prefix: empty_wide_box(),
                    ns_uri: empty_wide_box(),
                    value: wide_boxed(&aval),
                    local_str: aname,
                    ns_str: String::new(),
                    line: al,
                    col: ac,
                });
            }
            self.node_type = XML_NODE_XML_DECLARATION;
            self.depth = 0;
            self.attrs = attrs;
            self.set_node_strings("xml", "xml", "", "", "");
            S_OK
        } else {
            let had_ws = self.skip_spaces();
            let mut body = String::new();
            if self.starts_with("?>") {
                self.bump();
                self.bump();
            } else {
                if !had_ws {
                    return self.fail(WC_E_PI);
                }
                let mut closed = false;
                while self.pos < self.chars.len() {
                    if self.starts_with("?>") {
                        self.bump();
                        self.bump();
                        closed = true;
                        break;
                    }
                    body.push(self.bump().unwrap());
                }
                if !closed {
                    return self.fail(MX_E_INPUTEND);
                }
            }
            self.node_type = XML_NODE_PI;
            self.depth = self.elem_stack.len() as u32;
            self.set_node_strings(&target, &target, "", "", &body);
            S_OK
        }
    }

    fn parse_comment(&mut self) -> HRESULT {
        for _ in 0..4 {
            self.bump();
        }
        let mut text = String::new();
        while self.pos < self.chars.len() {
            if self.starts_with("-->") {
                self.bump();
                self.bump();
                self.bump();
                self.node_type = XML_NODE_COMMENT;
                self.depth = self.elem_stack.len() as u32;
                self.set_node_strings("", "", "", "", &text);
                return S_OK;
            }
            if self.starts_with("--") {
                return self.fail(WC_E_COMMENT);
            }
            text.push(self.bump().unwrap());
        }
        self.fail(MX_E_INPUTEND)
    }

    fn parse_cdata(&mut self) -> HRESULT {
        if self.elem_stack.is_empty() && self.conformance == XML_CONFORMANCE_DOCUMENT {
            return self.fail(WC_E_SYNTAX);
        }
        for _ in 0..9 {
            self.bump();
        }
        let mut text = String::new();
        while self.pos < self.chars.len() {
            if self.starts_with("]]>") {
                self.bump();
                self.bump();
                self.bump();
                self.node_type = XML_NODE_CDATA;
                self.depth = self.elem_stack.len() as u32;
                self.set_node_strings("", "", "", "", &text);
                return S_OK;
            }
            text.push(self.bump().unwrap());
        }
        self.fail(WC_E_CDSECT)
    }

    fn parse_doctype(&mut self) -> HRESULT {
        if self.dtd_processing == DTD_PROHIBIT {
            return self.fail(WC_E_DTDPROHIBITED);
        }
        for _ in 0..9 {
            self.bump();
        }
        if !self.skip_spaces() {
            return self.fail(WC_E_WHITESPACE);
        }
        let name = match self.read_name() {
            Ok(n) => n,
            Err(hr) => return self.fail(hr),
        };
        let mut subset = String::new();
        let mut in_bracket = false;
        let mut quote: Option<char> = None;
        let mut closed = false;
        while let Some(c) = self.bump() {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
                if in_bracket {
                    subset.push(c);
                }
            } else if c == '"' || c == '\'' {
                quote = Some(c);
                if in_bracket {
                    subset.push(c);
                }
            } else if c == '[' && !in_bracket {
                in_bracket = true;
            } else if c == ']' && in_bracket {
                in_bracket = false;
            } else if c == '>' && !in_bracket {
                closed = true;
                break;
            } else if in_bracket {
                subset.push(c);
            }
        }
        if !closed {
            return self.fail(MX_E_INPUTEND);
        }
        self.node_type = XML_NODE_DOCTYPE;
        self.depth = 0;
        self.set_node_strings(&name, &name, "", "", &subset);
        S_OK
    }

    fn parse_start_element(&mut self) -> HRESULT {
        self.bump(); // consume '<'
        let qname = match self.read_name() {
            Ok(n) => n,
            Err(hr) => return self.fail(hr),
        };
        if self.max_element_depth != 0 && self.elem_stack.len() as u32 >= self.max_element_depth {
            return self.fail(SC_E_MAXELEMENTDEPTH);
        }

        let ns_mark = self.ns_stack.len();
        let mut raw_attrs: Vec<(String, String, u32, u32)> = Vec::new();
        let mut is_empty = false;

        loop {
            let had_ws = self.skip_spaces();
            if self.starts_with("/>") {
                self.bump();
                self.bump();
                is_empty = true;
                break;
            }
            if self.peek() == Some('>') {
                self.bump();
                break;
            }
            if self.peek().is_none() {
                return self.fail(MX_E_INPUTEND);
            }
            if !had_ws {
                return self.fail(WC_E_WHITESPACE);
            }
            let al = self.line;
            let ac = self.col;
            let aname = match self.read_name() {
                Ok(n) => n,
                Err(hr) => return self.fail(hr),
            };
            self.skip_spaces();
            if self.bump() != Some('=') {
                return self.fail(WC_E_EQUAL);
            }
            self.skip_spaces();
            let aval = match self.read_attr_value() {
                Ok(v) => v,
                Err(hr) => return self.fail(hr),
            };
            // Check duplicate raw attribute name
            if raw_attrs.iter().any(|(n, _, _, _)| n == &aname) {
                return self.fail(WC_E_UNIQUEATTRIBUTE);
            }
            // Register namespace declarations immediately so they apply to this element & attributes
            if aname == "xmlns" {
                self.ns_stack.push((String::new(), aval.clone()));
            } else if let Some(pfx) = aname.strip_prefix("xmlns:") {
                if pfx.is_empty() {
                    return self.fail(WC_E_NAME);
                }
                self.ns_stack.push((pfx.to_string(), aval.clone()));
            }
            raw_attrs.push((aname, aval, al, ac));
        }

        // Resolve element namespace
        let (epfx, eloc) = split_qname(&qname);
        let ens = if epfx.is_empty() {
            self.lookup_ns("").unwrap_or_default()
        } else {
            match self.lookup_ns(epfx) {
                Some(u) => u,
                None => return self.fail(NC_E_UNDECLAREDPREFIX),
            }
        };

        // Resolve attribute namespaces
        let mut parsed_attrs = Vec::with_capacity(raw_attrs.len());
        for (aname, aval, al, ac) in raw_attrs {
            let (apfx, aloc) = split_qname(&aname);
            let ans = if aname == "xmlns" || apfx == "xmlns" {
                XMLNS_NS_URI.to_string()
            } else if apfx.is_empty() {
                String::new() // unprefixed attributes do not inherit default namespace
            } else {
                match self.lookup_ns(apfx) {
                    Some(u) => u,
                    None => return self.fail(NC_E_UNDECLAREDPREFIX),
                }
            };
            // Check duplicate expanded (ns, local)
            if parsed_attrs
                .iter()
                .any(|a: &ParsedAttr| a.ns_str == ans && a.local_str == aloc)
            {
                return self.fail(WC_E_UNIQUEATTRIBUTE);
            }
            parsed_attrs.push(ParsedAttr {
                qname: wide_boxed(&aname),
                local: wide_boxed(aloc),
                prefix: wide_boxed(apfx),
                ns_uri: wide_boxed(&ans),
                value: wide_boxed(&aval),
                local_str: aloc.to_string(),
                ns_str: ans,
                line: al,
                col: ac,
            });
        }

        self.seen_root = true;
        self.depth = self.elem_stack.len() as u32;
        self.node_type = XML_NODE_ELEMENT;
        self.is_empty_element = is_empty;
        self.attrs = parsed_attrs;
        self.set_node_strings(&qname, eloc, epfx, &ens, "");

        if is_empty {
            self.pending_pop_empty_ns = Some(ns_mark);
        } else {
            self.elem_stack.push(OpenElem { qname, ns_mark });
        }
        S_OK
    }

    fn parse_end_element(&mut self) -> HRESULT {
        self.bump(); // '<'
        self.bump(); // '/'
        let qname = match self.read_name() {
            Ok(n) => n,
            Err(hr) => return self.fail(hr),
        };
        self.skip_spaces();
        if self.bump() != Some('>') {
            return self.fail(WC_E_GREATERTHAN);
        }
        let Some(open) = self.elem_stack.pop() else {
            return self.fail(WC_E_ELEMENTMATCH);
        };
        if open.qname != qname {
            return self.fail(WC_E_ELEMENTMATCH);
        }
        let (epfx, eloc) = split_qname(&qname);
        let ens = if epfx.is_empty() {
            self.lookup_ns("").unwrap_or_default()
        } else {
            self.lookup_ns(epfx).unwrap_or_default()
        };
        self.depth = self.elem_stack.len() as u32;
        self.node_type = XML_NODE_END_ELEMENT;
        self.set_node_strings(&qname, eloc, epfx, &ens, "");
        self.ns_stack.truncate(open.ns_mark);
        S_OK
    }

    fn parse_text_or_whitespace(&mut self) -> HRESULT {
        let mut text = String::new();
        let mut all_ws = true;
        while let Some(c) = self.peek() {
            if c == '<' {
                break;
            }
            if c == '&' {
                self.bump();
                let ch = match self.decode_entity() {
                    Ok(ch) => ch,
                    Err(hr) => return self.fail(hr),
                };
                if !is_xml_space(ch) {
                    all_ws = false;
                }
                text.push(ch);
            } else {
                if c == ']' && self.peek_at(1) == Some(']') && self.peek_at(2) == Some('>') {
                    return self.fail(WC_E_SYNTAX);
                }
                let ch = self.bump().unwrap();
                if !is_xml_space(ch) {
                    all_ws = false;
                }
                text.push(ch);
            }
        }
        if !all_ws && self.elem_stack.is_empty() && self.conformance == XML_CONFORMANCE_DOCUMENT {
            return self.fail(WC_E_SYNTAX);
        }
        self.node_type = if all_ws {
            XML_NODE_WHITESPACE
        } else {
            XML_NODE_TEXT
        };
        self.depth = self.elem_stack.len() as u32;
        self.set_node_strings("", "", "", "", &text);
        S_OK
    }
}

struct XmlReaderInner {
    state: Mutex<XmlReaderState>,
}

static XML_READER_VTBL: OnceLock<[usize; 26]> = OnceLock::new();

unsafe extern "win64" fn reader_qi(
    this: *mut ComObj<XmlReaderInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IXmlReader])
}

unsafe fn read_seq_chunk(stream: *mut c_void, buf: &mut [u8]) -> Result<(usize, bool), HRESULT> {
    let mut count = 0u32;
    let hr = com_call_slot(
        stream,
        3, // ISequentialStream::Read
        &[buf.as_mut_ptr() as u64, buf.len() as u64, (&mut count as *mut u32) as u64],
    )
    .unwrap_or(E_FAIL as u64) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if count as usize > buf.len() {
        return Err(E_FAIL);
    }
    Ok((count as usize, hr == S_FALSE || count == 0))
}

unsafe extern "win64" fn reader_set_input(
    this: *mut ComObj<XmlReaderInner>,
    input: *mut c_void,
) -> HRESULT {
    let state = &ComObj::inner(this).state;
    let (old, generation) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.reset_parse_state();
        (st.input.take(), st.generation)
    };
    drop(old); // Release can re-enter this reader.
    if input.is_null() {
        return S_OK;
    }

    // The provided IXmlReaderInput owns the underlying IUnknown. For raw
    // streams keep the same two references Wine's internal wrapper would.
    let mut ri = std::ptr::null_mut();
    let (owner, target, enc, hint, base_uri) =
        if com_call_qi(input, &IID_IXmlReaderInput, &mut ri) == S_OK && !ri.is_null() {
            let owner = OwnedComPtr(ri);
            let Some(obj) = ComObj::<XmlReaderInputInner>::from_iface(ri, reader_input_vtbl()) else {
                return E_FAIL;
            };
            let inner = &obj.inner;
            (owner, inner.stream_unk, inner.encoding, inner.hint, inner.base_uri.clone())
        } else {
            com_call_add_ref(input);
            (OwnedComPtr(input), input, XmlEncoding::Auto, false, empty_wide_box())
        };

    let mut stream = std::ptr::null_mut();
    if com_call_qi(target, &IID_IStream, &mut stream) != S_OK || stream.is_null() {
        let hr = com_call_qi(target, &IID_ISequentialStream, &mut stream);
        if hr != S_OK || stream.is_null() {
            return if hr < 0 { hr } else { E_NOINTERFACE };
        }
    }
    let new_input = Arc::new(ReaderInput { stream: OwnedComPtr(stream), _owner: owner });
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    if st.generation != generation {
        return E_ABORT; // A callback already installed a new input.
    }
    st.input = Some(new_input);
    st.decoder = XmlDecoder::new(enc, hint);
    st.base_uri = base_uri;
    S_OK
}

unsafe extern "win64" fn reader_get_property(
    this: *mut ComObj<XmlReaderInner>,
    property: u32,
    value: *mut isize,
) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    let (v, add_ref_obj) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        match property {
            PROP_READER_MULTI_LANGUAGE => {
                let obj = st.mlang.clone();
                let ptr = obj.as_ref().map_or(0, |a| a.0 as isize);
                (ptr, obj)
            }
            PROP_READER_CONFORMANCE_LEVEL => (st.conformance, None),
            PROP_READER_RANDOM_ACCESS => (st.random_access, None),
            PROP_READER_XML_RESOLVER => {
                let obj = st.resolver.clone();
                let ptr = obj.as_ref().map_or(0, |a| a.0 as isize);
                (ptr, obj)
            }
            PROP_READER_DTD_PROCESSING => (st.dtd_processing, None),
            PROP_READER_READ_STATE => (st.read_state, None),
            PROP_READER_MAX_ELEMENT_DEPTH => (st.max_element_depth as isize, None),
            PROP_READER_MAX_ENTITY_EXPANSION => (st.max_entity_expansion as isize, None),
            _ => return E_INVALIDARG,
        }
    };
    if let Some(obj) = add_ref_obj {
        com_call_add_ref(obj.0);
    }
    std::ptr::write_unaligned(value, v);
    S_OK
}

unsafe extern "win64" fn reader_set_property(
    this: *mut ComObj<XmlReaderInner>,
    property: u32,
    value: isize,
) -> HRESULT {
    let new_com = if property == PROP_READER_MULTI_LANGUAGE || property == PROP_READER_XML_RESOLVER
    {
        let p = value as *mut c_void;
        if !p.is_null() {
            com_call_add_ref(p);
            Some(Arc::new(OwnedComPtr(p)))
        } else {
            None
        }
    } else {
        None
    };

    let (hr, old_release) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        match property {
            PROP_READER_MULTI_LANGUAGE => {
                let old = std::mem::replace(&mut st.mlang, new_com);
                (S_OK, old)
            }
            PROP_READER_CONFORMANCE_LEVEL => {
                if matches!(
                    value,
                    XML_CONFORMANCE_AUTO | XML_CONFORMANCE_FRAGMENT | XML_CONFORMANCE_DOCUMENT
                ) {
                    st.conformance = value;
                    (S_OK, None)
                } else {
                    (E_INVALIDARG, None)
                }
            }
            PROP_READER_RANDOM_ACCESS => {
                st.random_access = if value != 0 { 1 } else { 0 };
                (S_OK, None)
            }
            PROP_READER_XML_RESOLVER => {
                let old = std::mem::replace(&mut st.resolver, new_com);
                (S_OK, old)
            }
            PROP_READER_DTD_PROCESSING => {
                if value == DTD_PROHIBIT || value == DTD_PARSE {
                    st.dtd_processing = value;
                    (S_OK, None)
                } else {
                    (E_INVALIDARG, None)
                }
            }
            PROP_READER_READ_STATE => (E_INVALIDARG, None),
            PROP_READER_MAX_ELEMENT_DEPTH => {
                if value < 0 {
                    (E_INVALIDARG, None)
                } else {
                    st.max_element_depth = value as u32;
                    (S_OK, None)
                }
            }
            PROP_READER_MAX_ENTITY_EXPANSION => {
                if value < 0 {
                    (E_INVALIDARG, None)
                } else {
                    st.max_entity_expansion = value as u32;
                    (S_OK, None)
                }
            }
            _ => (E_INVALIDARG, None),
        }
    };
    drop(old_release);
    hr
}

unsafe extern "win64" fn reader_read(
    this: *mut ComObj<XmlReaderInner>,
    node_type: *mut u32,
) -> HRESULT {
    if !node_type.is_null() {
        node_type.write_unaligned(XML_NODE_NONE);
    }
    let state = &ComObj::inner(this).state;
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let mut buf = [0u8; 4096];
    loop {
        match st.read_state {
            XML_READ_STATE_CLOSED | XML_READ_STATE_EOF => return S_FALSE,
            XML_READ_STATE_ERROR => return st.error_hr,
            _ => (),
        }
        if st.reading {
            return E_PENDING;
        }
        let s = &mut *st;
        if s.stream_end
            || (s.dtd_processing == DTD_PROHIBIT && s.starts_with("<!DOCTYPE"))
            || s.scan.ready(&s.chars[s.pos..])
        {
            s.scan = NodeScan::default();
            let hr = s.parse_next();
            if !node_type.is_null() {
                node_type.write_unaligned(s.node_type);
            }
            return hr;
        }
        let Some(input) = s.input.clone() else { return S_FALSE };
        // Compact only at refill boundaries, so many small elements in the
        // same buffer do not cause a quadratic number of moves.
        if s.pos != 0 {
            s.chars.drain(..s.pos);
            s.pos = 0;
        }
        s.reading = true;
        drop(st);
        let result = read_seq_chunk(input.stream.0, &mut buf);
        st = state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.input.as_ref().is_some_and(|current| Arc::ptr_eq(current, &input)) {
            drop(st);
            return E_ABORT; // SetInput ran while the guest stream was reading.
        }
        // The reader retains another Arc, so this drop cannot call Release.
        drop(input);
        st.reading = false;
        let (n, end) = match result {
            Ok(result) => result,
            Err(E_PENDING) => return E_PENDING,
            Err(hr) => return st.fail(hr),
        };
        let s = &mut *st;
        if let Err(hr) = s.decoder.feed(&buf[..n], end, &mut s.chars) {
            return s.fail(hr);
        }
        s.stream_end = end;
    }
}

unsafe extern "win64" fn reader_get_node_type(
    this: *mut ComObj<XmlReaderInner>,
    node_type: *mut u32,
) -> HRESULT {
    if node_type.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let nt = if st.cur_attr.is_some() {
        XML_NODE_ATTRIBUTE
    } else {
        st.node_type
    };
    std::ptr::write_unaligned(node_type, nt);
    if st.read_state == XML_READ_STATE_CLOSED { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn reader_move_to_first_attribute(
    this: *mut ComObj<XmlReaderInner>,
) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.attrs.is_empty() {
        S_FALSE
    } else {
        st.cur_attr = Some(0);
        st.chunk_offset = 0;
        S_OK
    }
}

unsafe extern "win64" fn reader_move_to_next_attribute(
    this: *mut ComObj<XmlReaderInner>,
) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    match st.cur_attr {
        None => {
            if st.attrs.is_empty() {
                S_FALSE
            } else {
                st.cur_attr = Some(0);
                st.chunk_offset = 0;
                S_OK
            }
        }
        Some(idx) if idx + 1 < st.attrs.len() => {
            st.cur_attr = Some(idx + 1);
            st.chunk_offset = 0;
            S_OK
        }
        _ => S_FALSE,
    }
}

unsafe extern "win64" fn reader_move_to_attribute_by_name(
    this: *mut ComObj<XmlReaderInner>,
    local_name: LPCWSTR,
    namespace_uri: LPCWSTR,
) -> HRESULT {
    if local_name.is_null() {
        return E_INVALIDARG;
    }
    let want_local = strings::from_wide(local_name);
    let want_ns = if namespace_uri.is_null() {
        String::new()
    } else {
        strings::from_wide(namespace_uri)
    };
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(idx) = st
        .attrs
        .iter()
        .position(|a| a.local_str == want_local && a.ns_str == want_ns)
    {
        st.cur_attr = Some(idx);
        st.chunk_offset = 0;
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn reader_move_to_element(this: *mut ComObj<XmlReaderInner>) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.cur_attr.is_some() {
        st.cur_attr = None;
        st.chunk_offset = 0;
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn reader_get_qualified_name(
    this: *mut ComObj<XmlReaderInner>,
    qname: *mut LPCWSTR,
    len: *mut u32,
) -> HRESULT {
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let slice: &[u16] = match st.cur_attr {
        Some(i) => &st.attrs[i].qname,
        None => &st.qname,
    };
    write_str_out(slice, qname, len)
}

unsafe extern "win64" fn reader_get_namespace_uri(
    this: *mut ComObj<XmlReaderInner>,
    ns_uri: *mut LPCWSTR,
    len: *mut u32,
) -> HRESULT {
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let slice: &[u16] = match st.cur_attr {
        Some(i) => &st.attrs[i].ns_uri,
        None => &st.ns_uri,
    };
    write_str_out(slice, ns_uri, len)
}

unsafe extern "win64" fn reader_get_local_name(
    this: *mut ComObj<XmlReaderInner>,
    local_name: *mut LPCWSTR,
    len: *mut u32,
) -> HRESULT {
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let slice: &[u16] = match st.cur_attr {
        Some(i) => &st.attrs[i].local,
        None => &st.local,
    };
    write_str_out(slice, local_name, len)
}

unsafe extern "win64" fn reader_get_prefix(
    this: *mut ComObj<XmlReaderInner>,
    prefix: *mut LPCWSTR,
    len: *mut u32,
) -> HRESULT {
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let slice: &[u16] = match st.cur_attr {
        Some(i) => &st.attrs[i].prefix,
        None => &st.prefix,
    };
    write_str_out(slice, prefix, len)
}

unsafe extern "win64" fn reader_get_value(
    this: *mut ComObj<XmlReaderInner>,
    value: *mut LPCWSTR,
    len: *mut u32,
) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    // Once GetValue exposes a partially read suffix, further chunk reads are
    // disabled until the cursor moves, but repeated GetValue calls agree.
    let offset = st.chunk_offset.unsigned_abs();
    st.chunk_offset = -(offset as isize);
    let slice = match st.cur_attr {
        Some(i) => &st.attrs[i].value,
        None => &st.value,
    };
    write_str_out(&slice[offset..], value, len)
}

unsafe extern "win64" fn reader_read_value_chunk(
    this: *mut ComObj<XmlReaderInner>,
    buffer: *mut u16,
    chunk_size: u32,
    read_out: *mut u32,
) -> HRESULT {
    if !read_out.is_null() {
        read_out.write_unaligned(0);
    }
    if chunk_size == 0 {
        return S_OK;
    }
    if buffer.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(offset) = usize::try_from(st.chunk_offset) else { return S_FALSE };
    let src = match st.cur_attr {
        Some(i) => &st.attrs[i].value,
        None => &st.value,
    };
    let n = (src.len() - 1 - offset).min(chunk_size as usize);
    if n == 0 {
        return S_FALSE;
    }
    std::ptr::copy(src.as_ptr().add(offset).cast::<u8>(), buffer.cast::<u8>(), n * 2);
    st.chunk_offset += n as isize;
    if !read_out.is_null() {
        read_out.write_unaligned(n as u32);
    }
    S_OK
}

unsafe extern "win64" fn reader_get_base_uri(
    this: *mut ComObj<XmlReaderInner>,
    base_uri: *mut LPCWSTR,
    len: *mut u32,
) -> HRESULT {
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    write_str_out(&st.base_uri, base_uri, len)
}

unsafe extern "win64" fn reader_is_default(_this: *mut ComObj<XmlReaderInner>) -> BOOL {
    FALSE
}

unsafe extern "win64" fn reader_is_empty_element(this: *mut ComObj<XmlReaderInner>) -> BOOL {
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    (st.cur_attr.is_none() && st.node_type == XML_NODE_ELEMENT && st.is_empty_element) as BOOL
}

unsafe extern "win64" fn reader_get_line_number(
    this: *mut ComObj<XmlReaderInner>,
    line_num: *mut u32,
) -> HRESULT {
    if line_num.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let l = match st.cur_attr {
        Some(i) => st.attrs[i].line,
        None => st.node_line,
    };
    std::ptr::write_unaligned(line_num, l);
    S_OK
}

unsafe extern "win64" fn reader_get_line_position(
    this: *mut ComObj<XmlReaderInner>,
    line_pos: *mut u32,
) -> HRESULT {
    if line_pos.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let c = match st.cur_attr {
        Some(i) => st.attrs[i].col,
        None => st.node_col,
    };
    std::ptr::write_unaligned(line_pos, c);
    S_OK
}

unsafe extern "win64" fn reader_get_attribute_count(
    this: *mut ComObj<XmlReaderInner>,
    count: *mut u32,
) -> HRESULT {
    if count.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(count, st.attrs.len() as u32);
    S_OK
}

unsafe extern "win64" fn reader_get_depth(
    this: *mut ComObj<XmlReaderInner>,
    depth: *mut u32,
) -> HRESULT {
    if depth.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let d = if st.cur_attr.is_some() {
        st.depth + 1
    } else {
        st.depth
    };
    std::ptr::write_unaligned(depth, d);
    S_OK
}

unsafe extern "win64" fn reader_is_eof(this: *mut ComObj<XmlReaderInner>) -> BOOL {
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    (st.read_state == XML_READ_STATE_EOF) as BOOL
}

fn xml_reader_vtbl() -> *const usize {
    register_vtable_once(&XML_READER_VTBL, || {
        [
            reader_qi as *const () as usize,
            com_add_ref::<XmlReaderInner> as *const () as usize,
            com_release::<XmlReaderInner> as *const () as usize,
            reader_set_input as *const () as usize,
            reader_get_property as *const () as usize,
            reader_set_property as *const () as usize,
            reader_read as *const () as usize,
            reader_get_node_type as *const () as usize,
            reader_move_to_first_attribute as *const () as usize,
            reader_move_to_next_attribute as *const () as usize,
            reader_move_to_attribute_by_name as *const () as usize,
            reader_move_to_element as *const () as usize,
            reader_get_qualified_name as *const () as usize,
            reader_get_namespace_uri as *const () as usize,
            reader_get_local_name as *const () as usize,
            reader_get_prefix as *const () as usize,
            reader_get_value as *const () as usize,
            reader_read_value_chunk as *const () as usize,
            reader_get_base_uri as *const () as usize,
            reader_is_default as *const () as usize,
            reader_is_empty_element as *const () as usize,
            reader_get_line_number as *const () as usize,
            reader_get_line_position as *const () as usize,
            reader_get_attribute_count as *const () as usize,
            reader_get_depth as *const () as usize,
            reader_is_eof as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IXmlWriterOutput & IXmlWriter
// ---------------------------------------------------------------------------

struct XmlWriterOutputInner {
    stream_unk: *mut c_void,
    encoding: XmlEncoding,
    encoding_name: Option<String>,
}

impl Drop for XmlWriterOutputInner {
    fn drop(&mut self) {
        if !self.stream_unk.is_null() {
            unsafe {
                com_call_release(self.stream_unk);
            }
            self.stream_unk = std::ptr::null_mut();
        }
    }
}

static WRITER_OUTPUT_VTBL: OnceLock<[usize; 3]> = OnceLock::new();

unsafe extern "win64" fn writer_output_qi(
    this: *mut ComObj<XmlWriterOutputInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IXmlWriterOutput])
}

fn writer_output_vtbl() -> *const usize {
    register_vtable_once(&WRITER_OUTPUT_VTBL, || {
        [
            writer_output_qi as *const () as usize,
            com_add_ref::<XmlWriterOutputInner> as *const () as usize,
            com_release::<XmlWriterOutputInner> as *const () as usize,
        ]
    })
}

struct WriterElem {
    qname: String,
    pending_ns: Vec<(String, String)>, // (prefix, uri)
    emitted_attrs: Vec<String>,
}

struct XmlWriterState {
    stream_obj: Option<Arc<OwnedComPtr>>,
    encoding: XmlEncoding,
    encoding_name: Option<String>,
    indent: bool,
    bom: bool,
    omit_xml_decl: bool,
    conformance: isize,
    mlang: Option<Arc<OwnedComPtr>>,

    bom_written: bool,
    any_written: bool,
    start_tag_open: bool,
    text_node: bool,
    doc_started: bool,
    elements: Vec<WriterElem>,
    ns_scopes: Vec<(usize, String, String)>, // (depth, prefix, uri)
    buf: Vec<u16>,
    raw_prefix_bytes: Vec<u8>,
}

impl XmlWriterState {
    fn new() -> Self {
        Self {
            stream_obj: None,
            encoding: XmlEncoding::Utf8,
            encoding_name: None,
            indent: false,
            bom: true,
            omit_xml_decl: false,
            conformance: XML_CONFORMANCE_DOCUMENT,
            mlang: None,
            bom_written: false,
            any_written: false,
            start_tag_open: false,
            text_node: false,
            doc_started: false,
            elements: Vec::new(),
            ns_scopes: Vec::new(),
            buf: Vec::new(),
            raw_prefix_bytes: Vec::new(),
        }
    }

    fn reset_output(&mut self) {
        self.bom_written = false;
        self.any_written = false;
        self.start_tag_open = false;
        self.text_node = false;
        self.doc_started = false;
        self.elements.clear();
        self.ns_scopes.clear();
        self.buf.clear();
        self.raw_prefix_bytes.clear();
    }

    fn ensure_bom(&mut self) {
        if self.bom_written {
            return;
        }
        self.bom_written = true;
        if self.bom {
            match self.encoding {
                XmlEncoding::Utf16Le => self.raw_prefix_bytes.extend_from_slice(&[0xFF, 0xFE]),
                XmlEncoding::Utf16Be => self.raw_prefix_bytes.extend_from_slice(&[0xFE, 0xFF]),
                _ => {}
            }
        }
    }

    fn push_str(&mut self, s: &str) {
        self.ensure_bom();
        self.buf.extend(s.encode_utf16());
        self.any_written = true;
    }

    fn push_escaped_text(&mut self, s: &str) {
        self.ensure_bom();
        for ch in s.chars() {
            match ch {
                '&' => self.buf.extend("&amp;".encode_utf16()),
                '<' => self.buf.extend("&lt;".encode_utf16()),
                '>' => self.buf.extend("&gt;".encode_utf16()),
                _ => {
                    let mut tmp = [0u16; 2];
                    self.buf.extend_from_slice(ch.encode_utf16(&mut tmp));
                }
            }
        }
        self.any_written = true;
    }

    fn push_escaped_attr(&mut self, s: &str) {
        self.ensure_bom();
        for ch in s.chars() {
            match ch {
                '&' => self.buf.extend("&amp;".encode_utf16()),
                '<' => self.buf.extend("&lt;".encode_utf16()),
                '>' => self.buf.extend("&gt;".encode_utf16()),
                '"' => self.buf.extend("&quot;".encode_utf16()),
                '\r' => self.buf.extend("&#xD;".encode_utf16()),
                '\n' => self.buf.extend("&#xA;".encode_utf16()),
                '\t' => self.buf.extend("&#x9;".encode_utf16()),
                _ => {
                    let mut tmp = [0u16; 2];
                    self.buf.extend_from_slice(ch.encode_utf16(&mut tmp));
                }
            }
        }
        self.any_written = true;
    }

    fn emit_pending_ns(&mut self) {
        let pending = if let Some(elem) = self.elements.last_mut() {
            std::mem::take(&mut elem.pending_ns)
        } else {
            return;
        };
        for (pfx, uri) in pending {
            if pfx.is_empty() {
                self.push_str(" xmlns=\"");
            } else {
                self.push_str(" xmlns:");
                self.push_str(&pfx);
                self.push_str("=\"");
            }
            self.push_escaped_attr(&uri);
            self.push_str("\"");
        }
    }

    fn close_start_tag(&mut self) {
        if self.start_tag_open {
            self.start_tag_open = false;
            self.emit_pending_ns();
            self.push_str(">");
        }
    }

    fn write_indent(&mut self, depth: usize) {
        if self.indent && !self.text_node {
            if self.any_written {
                self.push_str("\r\n");
            }
            for _ in 0..depth {
                self.push_str("  ");
            }
        }
        self.text_node = false;
    }

    fn ns_already_bound(&self, prefix: &str, uri: &str) -> bool {
        for (_, p, u) in self.ns_scopes.iter().rev() {
            if p == prefix {
                return u == uri;
            }
        }
        false
    }

    fn find_prefix_for_uri(&self, uri: &str) -> Option<String> {
        for (_, p, u) in self.ns_scopes.iter().rev() {
            if u == uri {
                return Some(p.clone());
            }
        }
        None
    }

    fn close_one_element(&mut self, full: bool) -> HRESULT {
        let Some(elem) = self.elements.pop() else {
            return WR_E_INVALIDACTION;
        };
        let depth = self.elements.len();
        if self.start_tag_open {
            self.start_tag_open = false;
            for (pfx, uri) in &elem.pending_ns {
                if pfx.is_empty() {
                    self.push_str(" xmlns=\"");
                } else {
                    self.push_str(" xmlns:");
                    self.push_str(pfx);
                    self.push_str("=\"");
                }
                self.push_escaped_attr(uri);
                self.push_str("\"");
            }
            if full {
                self.push_str("></");
                self.push_str(&elem.qname);
                self.push_str(">");
            } else {
                self.push_str(" />");
            }
            self.text_node = false;
        } else {
            self.write_indent(depth);
            self.push_str("</");
            self.push_str(&elem.qname);
            self.push_str(">");
        }
        self.ns_scopes.retain(|(d, _, _)| *d < depth + 1);
        S_OK
    }
}

struct XmlWriterInner {
    state: Mutex<XmlWriterState>,
}

static XML_WRITER_VTBL: OnceLock<[usize; 32]> = OnceLock::new();

unsafe extern "win64" fn writer_qi(
    this: *mut ComObj<XmlWriterInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IXmlWriter])
}

unsafe extern "win64" fn writer_set_output(
    this: *mut ComObj<XmlWriterInner>,
    output: *mut c_void,
) -> HRESULT {
    if output.is_null() {
        let old_stream = {
            let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
            let old = st.stream_obj.take();
            st.reset_output();
            old
        };
        drop(old_stream);
        return S_OK;
    }

    let mut target_unk = output;
    let mut enc = XmlEncoding::Utf8;
    let mut enc_name: Option<String> = None;

    let mut wo_iface: *mut c_void = std::ptr::null_mut();
    if com_call_qi(output, &IID_IXmlWriterOutput, &mut wo_iface) >= 0 && !wo_iface.is_null() {
        if let Some(wo_obj) =
            ComObj::<XmlWriterOutputInner>::from_iface(wo_iface, writer_output_vtbl())
        {
            target_unk = wo_obj.inner.stream_unk;
            enc = wo_obj.inner.encoding;
            enc_name = wo_obj.inner.encoding_name.clone();
        }
        com_call_release(wo_iface);
    }

    let mut seq_stream: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(target_unk, &IID_ISequentialStream, &mut seq_stream);
    if hr < 0 || seq_stream.is_null() {
        let hr2 = com_call_qi(target_unk, &IID_IStream, &mut seq_stream);
        if hr2 < 0 || seq_stream.is_null() {
            return E_NOINTERFACE;
        }
    }

    let new_stream = Arc::new(OwnedComPtr(seq_stream));
    let old_stream = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let old = st.stream_obj.replace(new_stream);
        st.encoding = enc;
        st.encoding_name = enc_name;
        st.reset_output();
        old
    };
    drop(old_stream);
    S_OK
}

unsafe extern "win64" fn writer_get_property(
    this: *mut ComObj<XmlWriterInner>,
    prop: u32,
    value: *mut isize,
) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    let (v, add_ref_obj) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        match prop {
            PROP_WRITER_MULTI_LANGUAGE => {
                let obj = st.mlang.clone();
                let ptr = obj.as_ref().map_or(0, |a| a.0 as isize);
                (ptr, obj)
            }
            PROP_WRITER_INDENT => (st.indent as isize, None),
            PROP_WRITER_BYTE_ORDER_MARK => (st.bom as isize, None),
            PROP_WRITER_OMIT_XML_DECL => (st.omit_xml_decl as isize, None),
            PROP_WRITER_CONFORMANCE_LEVEL => (st.conformance, None),
            _ => return E_INVALIDARG,
        }
    };
    if let Some(obj) = add_ref_obj {
        com_call_add_ref(obj.0);
    }
    std::ptr::write_unaligned(value, v);
    S_OK
}

unsafe extern "win64" fn writer_set_property(
    this: *mut ComObj<XmlWriterInner>,
    prop: u32,
    value: isize,
) -> HRESULT {
    let new_mlang = if prop == PROP_WRITER_MULTI_LANGUAGE {
        let p = value as *mut c_void;
        if !p.is_null() {
            com_call_add_ref(p);
            Some(Arc::new(OwnedComPtr(p)))
        } else {
            None
        }
    } else {
        None
    };

    let (hr, old_mlang) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        match prop {
            PROP_WRITER_MULTI_LANGUAGE => {
                let old = std::mem::replace(&mut st.mlang, new_mlang);
                (S_OK, old)
            }
            PROP_WRITER_INDENT => {
                st.indent = value != 0;
                (S_OK, None)
            }
            PROP_WRITER_BYTE_ORDER_MARK => {
                st.bom = value != 0;
                (S_OK, None)
            }
            PROP_WRITER_OMIT_XML_DECL => {
                st.omit_xml_decl = value != 0;
                (S_OK, None)
            }
            PROP_WRITER_CONFORMANCE_LEVEL => {
                if matches!(
                    value,
                    XML_CONFORMANCE_AUTO | XML_CONFORMANCE_FRAGMENT | XML_CONFORMANCE_DOCUMENT
                ) {
                    st.conformance = value;
                    (S_OK, None)
                } else {
                    (E_INVALIDARG, None)
                }
            }
            _ => (E_INVALIDARG, None),
        }
    };
    drop(old_mlang);
    hr
}

unsafe extern "win64" fn writer_write_start_document(
    this: *mut ComObj<XmlWriterInner>,
    standalone: u32,
) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() || st.doc_started {
        return WR_E_INVALIDACTION;
    }
    if standalone > XML_STANDALONE_NO {
        return E_INVALIDARG;
    }
    st.doc_started = true;
    st.ensure_bom();
    if st.omit_xml_decl {
        return S_OK;
    }
    let enc_str = st
        .encoding_name
        .clone()
        .unwrap_or_else(|| st.encoding.canonical_name().to_string());
    st.push_str("<?xml version=\"1.0\" encoding=\"");
    st.push_str(&enc_str);
    st.push_str("\"");
    match standalone {
        XML_STANDALONE_YES => st.push_str(" standalone=\"yes\"?>"),
        XML_STANDALONE_NO => st.push_str(" standalone=\"no\"?>"),
        _ => st.push_str("?>"),
    }
    S_OK
}

unsafe extern "win64" fn writer_write_start_element(
    this: *mut ComObj<XmlWriterInner>,
    prefix: LPCWSTR,
    local_name: LPCWSTR,
    namespace_uri: LPCWSTR,
) -> HRESULT {
    if local_name.is_null() {
        return E_INVALIDARG;
    }
    let loc = strings::from_wide(local_name);
    if loc.is_empty() {
        return E_INVALIDARG;
    }
    let mut pfx = strings::from_wide_opt(prefix).unwrap_or_default();
    let ns = strings::from_wide_opt(namespace_uri).unwrap_or_default();

    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    let depth = st.elements.len();
    st.write_indent(depth);

    let mut pending_ns = Vec::new();
    if !ns.is_empty() {
        if pfx.is_empty() {
            if !st.ns_already_bound("", &ns) {
                st.ns_scopes.push((depth + 1, String::new(), ns.clone()));
                pending_ns.push((String::new(), ns));
            }
        } else if !st.ns_already_bound(&pfx, &ns) {
            st.ns_scopes.push((depth + 1, pfx.clone(), ns.clone()));
            pending_ns.push((pfx.clone(), ns));
        }
    } else if pfx.is_empty() && !st.ns_already_bound("", "") && st.ns_scopes.iter().any(|(_, p, u)| p.is_empty() && !u.is_empty()) {
        // Undeclare inherited default namespace if caller explicitly wrote unnamespaced element.
        st.ns_scopes.push((depth + 1, String::new(), String::new()));
        pending_ns.push((String::new(), String::new()));
    } else if !pfx.is_empty() {
        // Keep caller prefix if bound
        let _ = &mut pfx;
    }

    let qname = if pfx.is_empty() {
        loc
    } else {
        format!("{pfx}:{loc}")
    };
    st.push_str("<");
    st.push_str(&qname);
    st.elements.push(WriterElem {
        qname,
        pending_ns,
        emitted_attrs: Vec::new(),
    });
    st.start_tag_open = true;
    S_OK
}

unsafe extern "win64" fn writer_write_attribute_string(
    this: *mut ComObj<XmlWriterInner>,
    prefix: LPCWSTR,
    local_name: LPCWSTR,
    namespace_uri: LPCWSTR,
    value: LPCWSTR,
) -> HRESULT {
    let pfx = strings::from_wide_opt(prefix).unwrap_or_default();
    let loc = strings::from_wide_opt(local_name).unwrap_or_default();
    let ns = strings::from_wide_opt(namespace_uri).unwrap_or_default();
    let val = strings::from_wide_opt(value).unwrap_or_default();

    if loc.is_empty() && pfx != "xmlns" {
        return E_INVALIDARG;
    }

    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.start_tag_open {
        return WR_E_INVALIDACTION;
    }

    let depth = st.elements.len();
    let qname = if pfx == "xmlns" && loc.is_empty() {
        // Default xmlns declaration
        if let Some(el) = st.elements.last_mut() {
            el.pending_ns.retain(|(p, _)| !p.is_empty());
        }
        st.ns_scopes.push((depth, String::new(), val.clone()));
        "xmlns".to_string()
    } else if pfx == "xmlns" {
        if let Some(el) = st.elements.last_mut() {
            el.pending_ns.retain(|(p, _)| p != &loc);
        }
        st.ns_scopes.push((depth, loc.clone(), val.clone()));
        format!("xmlns:{loc}")
    } else if loc == "xmlns" && pfx.is_empty() {
        if let Some(el) = st.elements.last_mut() {
            el.pending_ns.retain(|(p, _)| !p.is_empty());
        }
        st.ns_scopes.push((depth, String::new(), val.clone()));
        "xmlns".to_string()
    } else if !ns.is_empty() && ns != XMLNS_NS_URI {
        let use_pfx = if !pfx.is_empty() {
            if !st.ns_already_bound(&pfx, &ns) {
                st.ns_scopes.push((depth, pfx.clone(), ns.clone()));
                if let Some(el) = st.elements.last_mut() {
                    el.pending_ns.push((pfx.clone(), ns));
                }
            }
            pfx
        } else if let Some(existing) = st.find_prefix_for_uri(&ns).filter(|p| !p.is_empty()) {
            existing
        } else {
            let gen = format!("p{}", st.ns_scopes.len() + 1);
            st.ns_scopes.push((depth, gen.clone(), ns.clone()));
            if let Some(el) = st.elements.last_mut() {
                el.pending_ns.push((gen.clone(), ns));
            }
            gen
        };
        format!("{use_pfx}:{loc}")
    } else if pfx.is_empty() {
        loc
    } else {
        format!("{pfx}:{loc}")
    };

    if let Some(el) = st.elements.last_mut() {
        if el.emitted_attrs.contains(&qname) {
            return WR_E_DUPLICATEATTRIBUTE;
        }
        el.emitted_attrs.push(qname.clone());
    }

    st.push_str(" ");
    st.push_str(&qname);
    st.push_str("=\"");
    st.push_escaped_attr(&val);
    st.push_str("\"");
    S_OK
}

unsafe extern "win64" fn writer_write_element_string(
    this: *mut ComObj<XmlWriterInner>,
    prefix: LPCWSTR,
    local_name: LPCWSTR,
    namespace_uri: LPCWSTR,
    value: LPCWSTR,
) -> HRESULT {
    let hr = writer_write_start_element(this, prefix, local_name, namespace_uri);
    if hr < 0 {
        return hr;
    }
    if !value.is_null() {
        let hr = writer_write_string(this, value);
        if hr < 0 {
            return hr;
        }
    }
    writer_write_end_element(this)
}

unsafe extern "win64" fn writer_write_string(
    this: *mut ComObj<XmlWriterInner>,
    text: LPCWSTR,
) -> HRESULT {
    if text.is_null() {
        return S_OK;
    }
    let s = strings::from_wide(text);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    st.push_escaped_text(&s);
    st.text_node = true;
    S_OK
}

unsafe extern "win64" fn writer_write_chars(
    this: *mut ComObj<XmlWriterInner>,
    pwch: *const u16,
    cwch: u32,
) -> HRESULT {
    if pwch.is_null() && cwch > 0 {
        return E_INVALIDARG;
    }
    let mut units = Vec::with_capacity(cwch as usize);
    for i in 0..cwch as usize {
        units.push(std::ptr::read_unaligned(pwch.add(i)));
    }
    let s = String::from_utf16_lossy(&units);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    st.push_escaped_text(&s);
    st.text_node = true;
    S_OK
}

unsafe extern "win64" fn writer_write_cdata(
    this: *mut ComObj<XmlWriterInner>,
    text: LPCWSTR,
) -> HRESULT {
    let s = strings::from_wide_opt(text).unwrap_or_default();
    if s.contains("]]>") {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    let depth = st.elements.len();
    st.write_indent(depth);
    st.push_str("<![CDATA[");
    st.push_str(&s);
    st.push_str("]]>");
    S_OK
}

unsafe extern "win64" fn writer_write_comment(
    this: *mut ComObj<XmlWriterInner>,
    comment: LPCWSTR,
) -> HRESULT {
    let s = strings::from_wide_opt(comment).unwrap_or_default();
    if s.contains("--") || s.ends_with('-') {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    let depth = st.elements.len();
    st.write_indent(depth);
    st.push_str("<!--");
    st.push_str(&s);
    st.push_str("-->");
    S_OK
}

unsafe extern "win64" fn writer_write_char_entity(
    this: *mut ComObj<XmlWriterInner>,
    wch: u16,
) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    let ent = format!("&#x{:X};", wch);
    st.push_str(&ent);
    st.text_node = true;
    S_OK
}

unsafe extern "win64" fn writer_write_surrogate_char_entity(
    this: *mut ComObj<XmlWriterInner>,
    wch_low: u16,
    wch_high: u16,
) -> HRESULT {
    if !(0xD800..=0xDBFF).contains(&wch_high) || !(0xDC00..=0xDFFF).contains(&wch_low) {
        return E_INVALIDARG;
    }
    let cp = 0x10000u32 + (((wch_high as u32 - 0xD800) << 10) | (wch_low as u32 - 0xDC00));
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    let ent = format!("&#x{:X};", cp);
    st.push_str(&ent);
    st.text_node = true;
    S_OK
}

unsafe extern "win64" fn writer_write_entity_ref(
    this: *mut ComObj<XmlWriterInner>,
    name: LPCWSTR,
) -> HRESULT {
    let s = strings::from_wide_opt(name).unwrap_or_default();
    if s.is_empty() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    st.push_str("&");
    st.push_str(&s);
    st.push_str(";");
    st.text_node = true;
    S_OK
}

unsafe extern "win64" fn writer_write_doctype(
    this: *mut ComObj<XmlWriterInner>,
    name: LPCWSTR,
    pubid: LPCWSTR,
    sysid: LPCWSTR,
    subset: LPCWSTR,
) -> HRESULT {
    let n = strings::from_wide_opt(name).unwrap_or_default();
    if n.is_empty() {
        return E_INVALIDARG;
    }
    let p = strings::from_wide_opt(pubid).unwrap_or_default();
    let s = strings::from_wide_opt(sysid).unwrap_or_default();
    let sub = strings::from_wide_opt(subset).unwrap_or_default();

    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.write_indent(0);
    st.push_str("<!DOCTYPE ");
    st.push_str(&n);
    if !p.is_empty() {
        st.push_str(" PUBLIC \"");
        st.push_str(&p);
        st.push_str("\" \"");
        st.push_str(&s);
        st.push_str("\"");
    } else if !s.is_empty() {
        st.push_str(" SYSTEM \"");
        st.push_str(&s);
        st.push_str("\"");
    }
    if !sub.is_empty() {
        st.push_str("[");
        st.push_str(&sub);
        st.push_str("]");
    }
    st.push_str(">");
    S_OK
}

unsafe extern "win64" fn writer_write_end_element(this: *mut ComObj<XmlWriterInner>) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.close_one_element(false)
}

unsafe extern "win64" fn writer_write_full_end_element(
    this: *mut ComObj<XmlWriterInner>,
) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.close_one_element(true)
}

unsafe extern "win64" fn writer_write_end_document(this: *mut ComObj<XmlWriterInner>) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    while !st.elements.is_empty() {
        let hr = st.close_one_element(false);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn writer_write_pi(
    this: *mut ComObj<XmlWriterInner>,
    name: LPCWSTR,
    text: LPCWSTR,
) -> HRESULT {
    let n = strings::from_wide_opt(name).unwrap_or_default();
    if n.is_empty() {
        return E_INVALIDARG;
    }
    let t = strings::from_wide_opt(text).unwrap_or_default();
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    let depth = st.elements.len();
    st.write_indent(depth);
    st.push_str("<?");
    st.push_str(&n);
    if !t.is_empty() {
        st.push_str(" ");
        st.push_str(&t);
    }
    st.push_str("?>");
    S_OK
}

unsafe extern "win64" fn writer_write_name(
    this: *mut ComObj<XmlWriterInner>,
    name: LPCWSTR,
) -> HRESULT {
    let s = strings::from_wide_opt(name).unwrap_or_default();
    if s.is_empty() || !s.chars().next().is_some_and(is_name_start) || !s.chars().all(is_name_char) {
        return WC_E_NAMECHARACTER;
    }
    writer_write_string(this, name)
}

unsafe extern "win64" fn writer_write_nmtoken(
    this: *mut ComObj<XmlWriterInner>,
    nmtoken: LPCWSTR,
) -> HRESULT {
    let s = strings::from_wide_opt(nmtoken).unwrap_or_default();
    if s.is_empty() || !s.chars().all(is_name_char) {
        return WC_E_NAMECHARACTER;
    }
    writer_write_string(this, nmtoken)
}

unsafe extern "win64" fn writer_write_qualified_name(
    this: *mut ComObj<XmlWriterInner>,
    local_name: LPCWSTR,
    namespace_uri: LPCWSTR,
) -> HRESULT {
    let loc = strings::from_wide_opt(local_name).unwrap_or_default();
    if loc.is_empty() {
        return E_INVALIDARG;
    }
    let ns = strings::from_wide_opt(namespace_uri).unwrap_or_default();
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    if !ns.is_empty() {
        if let Some(pfx) = st.find_prefix_for_uri(&ns).filter(|p| !p.is_empty()) {
            st.push_str(&pfx);
            st.push_str(":");
        }
    }
    st.push_str(&loc);
    st.text_node = true;
    S_OK
}

unsafe extern "win64" fn writer_write_raw(
    this: *mut ComObj<XmlWriterInner>,
    data: LPCWSTR,
) -> HRESULT {
    if data.is_null() {
        return S_OK;
    }
    let units = strings::wide_vec_unaligned(data);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    st.ensure_bom();
    st.buf.extend_from_slice(&units);
    st.any_written = true;
    st.text_node = true;
    S_OK
}

unsafe extern "win64" fn writer_write_raw_chars(
    this: *mut ComObj<XmlWriterInner>,
    pwch: *const u16,
    cwch: u32,
) -> HRESULT {
    if pwch.is_null() && cwch > 0 {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    st.ensure_bom();
    for i in 0..cwch as usize {
        st.buf.push(std::ptr::read_unaligned(pwch.add(i)));
    }
    st.any_written = true;
    st.text_node = true;
    S_OK
}

unsafe extern "win64" fn writer_write_whitespace(
    this: *mut ComObj<XmlWriterInner>,
    ws: LPCWSTR,
) -> HRESULT {
    let s = strings::from_wide_opt(ws).unwrap_or_default();
    if !s.chars().all(is_xml_space) {
        return WR_E_NONWHITESPACE;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.stream_obj.is_none() {
        return WR_E_INVALIDACTION;
    }
    st.close_start_tag();
    st.push_str(&s);
    st.text_node = true;
    S_OK
}

unsafe extern "win64" fn writer_write_attributes(
    this: *mut ComObj<XmlWriterInner>,
    reader: *mut c_void,
    _write_defaults: BOOL,
) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let hr = com_call_slot(reader, 8, &[]).unwrap_or(E_FAIL as u64) as HRESULT; // MoveToFirstAttribute
    if hr != S_OK {
        return S_OK;
    }
    loop {
        let mut pfx: LPCWSTR = std::ptr::null();
        let mut loc: LPCWSTR = std::ptr::null();
        let mut ns: LPCWSTR = std::ptr::null();
        let mut val: LPCWSTR = std::ptr::null();
        let _ = com_call_slot(reader, 15, &[(&mut pfx as *mut LPCWSTR) as u64, 0]);
        let _ = com_call_slot(reader, 14, &[(&mut loc as *mut LPCWSTR) as u64, 0]);
        let _ = com_call_slot(reader, 13, &[(&mut ns as *mut LPCWSTR) as u64, 0]);
        let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
        let whr = writer_write_attribute_string(this, pfx, loc, ns, val);
        if whr < 0 {
            let _ = com_call_slot(reader, 11, &[]);
            return whr;
        }
        let next = com_call_slot(reader, 9, &[]).unwrap_or(S_FALSE as u64) as HRESULT; // MoveToNextAttribute
        if next != S_OK {
            break;
        }
    }
    let _ = com_call_slot(reader, 11, &[]); // MoveToElement
    S_OK
}

unsafe extern "win64" fn writer_write_node_shallow(
    this: *mut ComObj<XmlWriterInner>,
    reader: *mut c_void,
    write_defaults: BOOL,
) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let mut nt: u32 = 0;
    let hr = com_call_slot(reader, 7, &[(&mut nt as *mut u32) as u64]).unwrap_or(E_FAIL as u64)
        as HRESULT;
    if hr < 0 {
        return hr;
    }
    match nt {
        XML_NODE_ELEMENT => {
            let mut pfx: LPCWSTR = std::ptr::null();
            let mut loc: LPCWSTR = std::ptr::null();
            let mut ns: LPCWSTR = std::ptr::null();
            let _ = com_call_slot(reader, 15, &[(&mut pfx as *mut LPCWSTR) as u64, 0]);
            let _ = com_call_slot(reader, 14, &[(&mut loc as *mut LPCWSTR) as u64, 0]);
            let _ = com_call_slot(reader, 13, &[(&mut ns as *mut LPCWSTR) as u64, 0]);
            let empty = com_call_slot(reader, 20, &[]).unwrap_or(0) as BOOL;
            let hr = writer_write_start_element(this, pfx, loc, ns);
            if hr < 0 {
                return hr;
            }
            let hr = writer_write_attributes(this, reader, write_defaults);
            if hr < 0 {
                return hr;
            }
            if empty != FALSE {
                writer_write_end_element(this)
            } else {
                S_OK
            }
        }
        XML_NODE_END_ELEMENT => writer_write_end_element(this),
        XML_NODE_TEXT => {
            let mut val: LPCWSTR = std::ptr::null();
            let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
            writer_write_string(this, val)
        }
        XML_NODE_WHITESPACE => {
            let mut val: LPCWSTR = std::ptr::null();
            let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
            writer_write_whitespace(this, val)
        }
        XML_NODE_CDATA => {
            let mut val: LPCWSTR = std::ptr::null();
            let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
            writer_write_cdata(this, val)
        }
        XML_NODE_COMMENT => {
            let mut val: LPCWSTR = std::ptr::null();
            let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
            writer_write_comment(this, val)
        }
        XML_NODE_PI => {
            let mut loc: LPCWSTR = std::ptr::null();
            let mut val: LPCWSTR = std::ptr::null();
            let _ = com_call_slot(reader, 14, &[(&mut loc as *mut LPCWSTR) as u64, 0]);
            let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
            writer_write_pi(this, loc, val)
        }
        XML_NODE_XML_DECLARATION => writer_write_start_document(this, XML_STANDALONE_OMIT),
        _ => S_OK,
    }
}

unsafe extern "win64" fn writer_write_node(
    this: *mut ComObj<XmlWriterInner>,
    reader: *mut c_void,
    write_defaults: BOOL,
) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let mut start_depth: u32 = 0;
    let _ = com_call_slot(reader, 24, &[(&mut start_depth as *mut u32) as u64]);
    let mut nt: u32 = 0;
    let _ = com_call_slot(reader, 7, &[(&mut nt as *mut u32) as u64]);
    let empty = com_call_slot(reader, 20, &[]).unwrap_or(0) as BOOL;

    let hr = writer_write_node_shallow(this, reader, write_defaults);
    if hr < 0 {
        return hr;
    }
    if nt != XML_NODE_ELEMENT || empty != FALSE {
        return S_OK;
    }
    loop {
        let mut next_nt: u32 = 0;
        let rhr = com_call_slot(reader, 6, &[(&mut next_nt as *mut u32) as u64])
            .unwrap_or(S_FALSE as u64) as HRESULT;
        if rhr != S_OK {
            return rhr;
        }
        let whr = writer_write_node_shallow(this, reader, write_defaults);
        if whr < 0 {
            return whr;
        }
        let mut d: u32 = 0;
        let _ = com_call_slot(reader, 24, &[(&mut d as *mut u32) as u64]);
        if next_nt == XML_NODE_END_ELEMENT && d == start_depth {
            return S_OK;
        }
    }
}

unsafe extern "win64" fn writer_flush(this: *mut ComObj<XmlWriterInner>) -> HRESULT {
    let (stream_arc, bytes) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(stream_arc) = st.stream_obj.clone() else {
            return S_OK;
        };
        let mut out = std::mem::take(&mut st.raw_prefix_bytes);
        if !st.buf.is_empty() {
            let units = std::mem::take(&mut st.buf);
            match encode_u16_to_bytes(&units, st.encoding) {
                Ok(b) => out.extend_from_slice(&b),
                Err(hr) => return hr,
            }
        }
        if out.is_empty() {
            return S_OK;
        }
        (stream_arc, out)
    };

    // Write to COM stream strictly outside the lock!
    let mut offset = 0usize;
    let mut res = S_OK;
    while offset < bytes.len() {
        let mut written: u32 = 0;
        let rem = &bytes[offset..];
        let hr = com_call_slot(
            stream_arc.0,
            4, // ISequentialStream::Write
            &[
                rem.as_ptr() as u64,
                rem.len() as u64,
                (&mut written as *mut u32) as u64,
            ],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT;
        if hr < 0 {
            res = hr;
            break;
        }
        if written == 0 {
            res = E_FAIL;
            break;
        }
        offset += written as usize;
    }
    drop(stream_arc);
    res
}

fn xml_writer_vtbl() -> *const usize {
    register_vtable_once(&XML_WRITER_VTBL, || {
        [
            writer_qi as *const () as usize,
            com_add_ref::<XmlWriterInner> as *const () as usize,
            com_release::<XmlWriterInner> as *const () as usize,
            writer_set_output as *const () as usize,
            writer_get_property as *const () as usize,
            writer_set_property as *const () as usize,
            writer_write_attributes as *const () as usize,
            writer_write_attribute_string as *const () as usize,
            writer_write_cdata as *const () as usize,
            writer_write_char_entity as *const () as usize,
            writer_write_chars as *const () as usize,
            writer_write_comment as *const () as usize,
            writer_write_doctype as *const () as usize,
            writer_write_element_string as *const () as usize,
            writer_write_end_document as *const () as usize,
            writer_write_end_element as *const () as usize,
            writer_write_entity_ref as *const () as usize,
            writer_write_full_end_element as *const () as usize,
            writer_write_name as *const () as usize,
            writer_write_nmtoken as *const () as usize,
            writer_write_node as *const () as usize,
            writer_write_node_shallow as *const () as usize,
            writer_write_pi as *const () as usize,
            writer_write_qualified_name as *const () as usize,
            writer_write_raw as *const () as usize,
            writer_write_raw_chars as *const () as usize,
            writer_write_start_document as *const () as usize,
            writer_write_start_element as *const () as usize,
            writer_write_string as *const () as usize,
            writer_write_surrogate_char_entity as *const () as usize,
            writer_write_whitespace as *const () as usize,
            writer_flush as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported Factory Functions (xmllite.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateXmlReader(
    riid: *const u8,
    ppv_object: *mut *mut c_void,
    _p_malloc: *mut c_void,
) -> HRESULT {
    if ppv_object.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv_object);
    if read_guid(riid as *const Guid).is_none() {
        return E_INVALIDARG;
    }
    let obj = ComObj::new(
        xml_reader_vtbl(),
        XmlReaderInner {
            state: Mutex::new(XmlReaderState::new()),
        },
    );
    let hr = reader_qi(obj, riid as *const Guid, ppv_object);
    com_release(obj);
    hr
}

pub unsafe extern "win64" fn CreateXmlReaderInputWithEncodingCodePage(
    p_input_stream: *mut c_void,
    _p_malloc: *mut c_void,
    n_encoding_code_page: u32,
    f_encoding_hint: BOOL,
    pwsz_base_uri: LPCWSTR,
    pp_input: *mut *mut c_void,
) -> HRESULT {
    if p_input_stream.is_null() || pp_input.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_input);
    com_call_add_ref(p_input_stream);
    let base_uri = match strings::from_wide_opt(pwsz_base_uri) {
        Some(s) => wide_boxed(&s),
        None => empty_wide_box(),
    };
    let obj = ComObj::new(
        reader_input_vtbl(),
        XmlReaderInputInner {
            stream_unk: p_input_stream,
            encoding: XmlEncoding::from_codepage(n_encoding_code_page),
            hint: f_encoding_hint != FALSE,
            base_uri,
        },
    );
    std::ptr::write_unaligned(pp_input, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CreateXmlReaderInputWithEncodingName(
    p_input_stream: *mut c_void,
    _p_malloc: *mut c_void,
    pwsz_encoding_name: LPCWSTR,
    f_encoding_hint: BOOL,
    pwsz_base_uri: LPCWSTR,
    pp_input: *mut *mut c_void,
) -> HRESULT {
    if p_input_stream.is_null() || pp_input.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_input);
    com_call_add_ref(p_input_stream);
    let enc = match strings::from_wide_opt(pwsz_encoding_name) {
        Some(name) => XmlEncoding::from_name(&name),
        None => XmlEncoding::Auto,
    };
    let base_uri = match strings::from_wide_opt(pwsz_base_uri) {
        Some(s) => wide_boxed(&s),
        None => empty_wide_box(),
    };
    let obj = ComObj::new(
        reader_input_vtbl(),
        XmlReaderInputInner {
            stream_unk: p_input_stream,
            encoding: enc,
            hint: f_encoding_hint != FALSE,
            base_uri,
        },
    );
    std::ptr::write_unaligned(pp_input, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CreateXmlWriter(
    riid: *const u8,
    ppv_object: *mut *mut c_void,
    _p_malloc: *mut c_void,
) -> HRESULT {
    if ppv_object.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv_object);
    if read_guid(riid as *const Guid).is_none() {
        return E_INVALIDARG;
    }
    let obj = ComObj::new(
        xml_writer_vtbl(),
        XmlWriterInner {
            state: Mutex::new(XmlWriterState::new()),
        },
    );
    let hr = writer_qi(obj, riid as *const Guid, ppv_object);
    com_release(obj);
    hr
}

pub unsafe extern "win64" fn CreateXmlWriterOutputWithEncodingCodePage(
    p_output_stream: *mut c_void,
    _p_malloc: *mut c_void,
    n_encoding_code_page: u32,
    pp_output: *mut *mut c_void,
) -> HRESULT {
    if p_output_stream.is_null() || pp_output.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_output);
    com_call_add_ref(p_output_stream);
    let obj = ComObj::new(
        writer_output_vtbl(),
        XmlWriterOutputInner {
            stream_unk: p_output_stream,
            encoding: XmlEncoding::from_codepage(n_encoding_code_page),
            encoding_name: None,
        },
    );
    std::ptr::write_unaligned(pp_output, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CreateXmlWriterOutputWithEncodingName(
    p_output_stream: *mut c_void,
    _p_malloc: *mut c_void,
    pwsz_encoding_name: LPCWSTR,
    pp_output: *mut *mut c_void,
) -> HRESULT {
    if p_output_stream.is_null() || pp_output.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_output);
    com_call_add_ref(p_output_stream);
    let name_opt = strings::from_wide_opt(pwsz_encoding_name);
    let enc = match &name_opt {
        Some(n) => XmlEncoding::from_name(n),
        None => XmlEncoding::Utf8,
    };
    let obj = ComObj::new(
        writer_output_vtbl(),
        XmlWriterOutputInner {
            stream_unk: p_output_stream,
            encoding: enc,
            encoding_name: name_opt,
        },
    );
    std::ptr::write_unaligned(pp_output, obj as *mut c_void);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::{CreateStreamOnHGlobal, GetHGlobalFromStream};

    unsafe fn make_stream(bytes: &[u8]) -> *mut c_void {
        let mut stm: *mut c_void = std::ptr::null_mut();
        assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut stm), S_OK);
        if !bytes.is_empty() {
            let mut written: u32 = 0;
            let hr = com_call_slot(
                stm,
                4, // Write
                &[bytes.as_ptr() as u64, bytes.len() as u64, (&mut written as *mut u32) as u64],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            // Seek back to 0 (slot 5: Seek(dlibMove: i64, dwOrigin: u32, plibNewPos))
            let hr = com_call_slot(stm, 5, &[0, 0, 0]).unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
        }
        stm
    }

    unsafe fn read_stream_all(stm: *mut c_void) -> Vec<u8> {
        let mut hglob: *mut c_void = std::ptr::null_mut();
        assert_eq!(GetHGlobalFromStream(stm, &mut hglob), S_OK);
        let hr = com_call_slot(stm, 5, &[0, 0, 0]).unwrap() as HRESULT;
        assert_eq!(hr, S_OK);
        let mut bytes = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let (n, end) = read_seq_chunk(stm, &mut buffer).unwrap();
            bytes.extend_from_slice(&buffer[..n]);
            if end {
                return bytes;
            }
        }
    }

    #[test]
    fn xml_decoder_split_sequences() {
        let text = "<r>é€🦀\r\n𐐀\rX</r>";
        let expected = "<r>é€🦀\n𐐀\nX</r>";
        let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for bytes in [
            [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat(),
            [b"\xff\xfe".as_slice(), le.as_slice()].concat(),
            [b"\xfe\xff".as_slice(), be.as_slice()].concat(),
            le,
            be,
        ] {
            for stride in 1..=bytes.len() {
                let mut decoder = XmlDecoder::new(XmlEncoding::Auto, false);
                let mut out = Vec::new();
                for chunk in bytes.chunks(stride) {
                    decoder.feed(chunk, false, &mut out).unwrap();
                    assert!(decoder.raw.len() <= 3, "decoder retained a complete scalar");
                }
                decoder.feed(&[], true, &mut out).unwrap();
                assert_eq!(out.into_iter().collect::<String>(), expected, "stride {stride}");
                assert!(decoder.raw.is_empty());
            }
        }
        for bad in [
            b"<r>\xe2\x82".as_slice(),
            b"<r>\x80",
            b"<r>\xf0\x9f\x80",
            b"\xff\xfe\x00\xd8",
            b"\xfe\xff\xdc\x00",
            b"\xff\xfe<",
        ] {
            let mut decoder = XmlDecoder::new(XmlEncoding::Auto, false);
            assert_eq!(decoder.feed(bad, true, &mut Vec::new()), Err(MX_E_ENCODING));
        }
    }

    #[test]
    fn xml_reader_long_unicode_refills() {
        unsafe {
            let mut reader = std::ptr::null_mut();
            assert_eq!(CreateXmlReader(IID_IXmlReader.to_bytes().as_ptr(), &mut reader, std::ptr::null_mut()), S_OK);
            let r = reader.cast::<ComObj<XmlReaderInner>>();
            let mut state = -1;
            assert_eq!(reader_get_property(r, PROP_READER_READ_STATE, &mut state), S_OK);
            assert_eq!(state, XML_READ_STATE_CLOSED);
            let mut nt = 99;
            assert_eq!(reader_get_node_type(r, &mut nt), S_FALSE);
            assert_eq!(nt, XML_NODE_NONE);

            // Split UTF-8 just after the lead byte at the first 4096-byte
            // boundary, then stress many UTF-16 refills with surrogate pairs.
            let value = format!("{}🦀{}é", "a".repeat(4092), "À𐐀ᚠ".repeat(6701));
            let xml = format!("<r>{value}</r>");
            for bytes in [
                xml.as_bytes().to_vec(),
                [vec![0xff, 0xfe], xml.encode_utf16().flat_map(u16::to_le_bytes).collect()].concat(),
                [vec![0xfe, 0xff], xml.encode_utf16().flat_map(u16::to_be_bytes).collect()].concat(),
            ] {
                let stm = make_stream(&bytes);
                assert_eq!(reader_set_input(r, stm), S_OK);
                com_call_release(stm);
                assert_eq!(reader_read(r, &mut nt), S_OK);
                assert_eq!(nt, XML_NODE_ELEMENT);
                assert_eq!(reader_read(r, &mut nt), S_OK);
                assert_eq!(nt, XML_NODE_TEXT);
                let mut ptr = std::ptr::null();
                let mut len = 0;
                assert_eq!(reader_get_value(r, &mut ptr, &mut len), S_OK);
                assert_eq!(len as usize, value.encode_utf16().count());
                assert_eq!(String::from_utf16(std::slice::from_raw_parts(ptr, len as usize)).unwrap(), value);
                assert_eq!(reader_read(r, &mut nt), S_OK);
                assert_eq!(nt, XML_NODE_END_ELEMENT);
                assert_eq!(reader_read(r, &mut nt), S_FALSE);
                assert_eq!(nt, XML_NODE_NONE);
            }
            com_call_release(reader);
        }
    }

    enum ReadStep {
        Bytes(&'static [u8], HRESULT),
        Error(HRESULT),
        Overrun,
        Replace(usize, usize),
    }

    type FragmentStream = ComObj<Mutex<std::collections::VecDeque<ReadStep>>>;

    unsafe extern "win64" fn fragment_qi(
        this: *mut FragmentStream,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ISequentialStream])
    }

    unsafe extern "win64" fn fragment_read(
        this: *mut FragmentStream,
        buf: *mut u8,
        size: u32,
        read: *mut u32,
    ) -> HRESULT {
        let step = ComObj::inner(this).lock().unwrap().pop_front();
        read.write_unaligned(0);
        match step {
            Some(ReadStep::Bytes(bytes, hr)) if bytes.len() <= size as usize => {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
                read.write_unaligned(bytes.len() as u32);
                hr
            }
            Some(ReadStep::Error(hr)) => hr,
            Some(ReadStep::Overrun) => {
                read.write_unaligned(size + 1);
                S_OK
            }
            Some(ReadStep::Replace(reader, replacement)) => {
                reader_set_input(reader as *mut ComObj<XmlReaderInner>, replacement as *mut c_void)
            }
            _ => E_NOTIMPL,
        }
    }

    fn fragments(steps: Vec<ReadStep>) -> *mut FragmentStream {
        type Inner = Mutex<std::collections::VecDeque<ReadStep>>;
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || [
            fragment_qi as *const () as usize,
            com_add_ref::<Inner> as *const () as usize,
            com_release::<Inner> as *const () as usize,
            fragment_read as *const () as usize,
        ]);
        ComObj::new(vtbl, Mutex::new(steps.into()))
    }

    #[test]
    fn xml_reader_wrapper_and_value_chunks() {
        use ReadStep::{Bytes, Error};
        unsafe {
            let mut reader = std::ptr::null_mut();
            assert_eq!(CreateXmlReader(IID_IXmlReader.to_bytes().as_ptr(), &mut reader, std::ptr::null_mut()), S_OK);
            let r = reader.cast::<ComObj<XmlReaderInner>>();
            let source = fragments(vec![
                Bytes(b"<r a='>", S_OK), Bytes(b"q'>", S_OK), Error(E_PENDING),
                Bytes(b"<!-", S_OK), Bytes(b"-a\xe2", S_OK), Error(E_PENDING),
                Bytes(b"\x82\xac b--", S_OK), Bytes(b"><![CD", S_OK),
                Bytes(b"ATA[a > b]]", S_OK), Bytes(b"></r>", S_FALSE),
            ]);
            let uri = wide_boxed("test.xml");
            let mut input = std::ptr::null_mut();
            assert_eq!(CreateXmlReaderInputWithEncodingCodePage(
                source.cast(), std::ptr::null_mut(), 65001, FALSE, uri.as_ptr(), &mut input,
            ), S_OK);
            assert_eq!(reader_set_input(r, input), S_OK);
            assert_eq!(ComObj::ref_count(input.cast::<ComObj<XmlReaderInputInner>>()), 2);
            com_call_release(input);
            assert_eq!(ComObj::ref_count(source), 3);
            let mut nt = 0;
            assert_eq!(reader_read(r, &mut nt), S_OK);
            assert_eq!(nt, XML_NODE_ELEMENT);
            // The initial read must not consume a pending step after a full node.
            assert_eq!(reader_read(r, &mut nt), E_PENDING);
            assert_eq!(nt, XML_NODE_NONE);
            assert_eq!(reader_read(r, &mut nt), E_PENDING);
            assert_eq!(reader_read(r, &mut nt), S_OK);
            assert_eq!(nt, XML_NODE_COMMENT);
            let mut buf = [0xa5u8; 12];
            let dst = buf.as_mut_ptr().add(1).cast::<u16>();
            let count = buf.as_mut_ptr().add(7).cast::<u32>();
            assert_eq!(reader_read_value_chunk(r, dst, 2, count), S_OK);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(dst.read_unaligned(), 'a' as u16);
            assert_eq!(dst.add(1).read_unaligned(), '€' as u16);
            assert_eq!((buf[0], buf[5], buf[11]), (0xa5, 0xa5, 0xa5));
            let mut ptr = std::ptr::null();
            let mut len = 0;
            for _ in 0..2 {
                assert_eq!(reader_get_value(r, &mut ptr, &mut len), S_OK);
                assert_eq!(len, 2);
                assert_eq!(strings::from_wide(ptr), " b");
                assert_eq!(reader_read_value_chunk(r, dst, 1, count), S_FALSE);
                assert_eq!(count.read_unaligned(), 0);
                assert_eq!(reader_read_value_chunk(r, std::ptr::null_mut(), 0, count), S_OK);
            }
            assert_eq!(reader_read(r, &mut nt), S_OK);
            assert_eq!(nt, XML_NODE_CDATA);
            assert_eq!(reader_read_value_chunk(r, dst, 2, count), S_OK);
            assert_eq!(dst.read_unaligned(), 'a' as u16);
            assert_eq!(reader_read(r, &mut nt), S_OK);
            assert_eq!(nt, XML_NODE_END_ELEMENT);
            assert_eq!(reader_read(r, &mut nt), S_FALSE);
            assert_eq!(reader_set_input(r, std::ptr::null_mut()), S_OK);
            assert_eq!(ComObj::ref_count(source), 1);
            com_call_release(source.cast());
            com_call_release(reader);
        }
    }

    #[test]
    fn xml_reader_reentrant_replacement_and_failed_stream() {
        unsafe {
            let mut reader = std::ptr::null_mut();
            assert_eq!(CreateXmlReader(IID_IXmlReader.to_bytes().as_ptr(), &mut reader, std::ptr::null_mut()), S_OK);
            let r = reader.cast::<ComObj<XmlReaderInner>>();
            let replacement = make_stream(b"<fresh/>");
            let source = fragments(vec![ReadStep::Replace(reader as usize, replacement as usize)]);
            assert_eq!(reader_set_input(r, source.cast()), S_OK);
            let mut nt = 0;
            assert_eq!(reader_read(r, &mut nt), E_ABORT);
            assert_eq!(nt, XML_NODE_NONE);
            assert_eq!(ComObj::ref_count(source), 1);
            assert_eq!(reader_read(r, &mut nt), S_OK);
            assert_eq!(nt, XML_NODE_ELEMENT);
            let mut ptr = std::ptr::null();
            assert_eq!(reader_get_local_name(r, &mut ptr, std::ptr::null_mut()), S_OK);
            assert_eq!(strings::from_wide(ptr), "fresh");
            com_call_release(source.cast());
            com_call_release(replacement);

            for (step, hr) in [
                (ReadStep::Overrun, E_FAIL),
                (ReadStep::Error(E_INVALIDARG), E_INVALIDARG),
                (ReadStep::Bytes(b"<a>\xc2", S_FALSE), MX_E_ENCODING),
            ] {
                let broken = fragments(vec![step]);
                assert_eq!(reader_set_input(r, broken.cast()), S_OK);
                com_call_release(broken.cast());
                for _ in 0..2 {
                    assert_eq!(reader_read(r, &mut nt), hr);
                    assert_eq!(nt, XML_NODE_NONE);
                }
            }
            com_call_release(reader);
        }
    }

    #[test]
    fn xml_reader_parses_elements_namespaces_entities_cdata_and_comments() {
        let xml = concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
            "<!-- header -->",
            "<root xmlns=\"urn:default\" xmlns:p=\"urn:pref\" id=\"1&amp;2\" p:tag=\"ok\">",
            "<p:item>Hello &lt;&#x41;&gt;</p:item>",
            "<![CDATA[<raw & text>]]>",
            "<empty/>",
            "</root>"
        );

        unsafe {
            let stm = make_stream(xml.as_bytes());
            let mut reader: *mut c_void = std::ptr::null_mut();
            let iid = IID_IXmlReader.to_bytes();
            assert_eq!(CreateXmlReader(iid.as_ptr(), &mut reader, std::ptr::null_mut()), S_OK);
            assert_eq!(
                com_call_slot(reader, 3, &[stm as u64]).unwrap() as HRESULT,
                S_OK
            );

            let mut nt: u32 = 0;
            // 1. XmlDeclaration
            assert_eq!(
                com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(nt, XML_NODE_XML_DECLARATION);
            let mut ac: u32 = 0;
            assert_eq!(
                com_call_slot(reader, 23, &[(&mut ac as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(ac, 2);

            // 2. Comment
            assert_eq!(
                com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(nt, XML_NODE_COMMENT);
            let mut val: LPCWSTR = std::ptr::null();
            let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
            assert_eq!(strings::from_wide(val), " header ");

            // 3. <root ...>
            assert_eq!(
                com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(nt, XML_NODE_ELEMENT);
            let mut loc: LPCWSTR = std::ptr::null();
            let mut ns: LPCWSTR = std::ptr::null();
            let _ = com_call_slot(reader, 14, &[(&mut loc as *mut LPCWSTR) as u64, 0]);
            let _ = com_call_slot(reader, 13, &[(&mut ns as *mut LPCWSTR) as u64, 0]);
            assert_eq!(strings::from_wide(loc), "root");
            assert_eq!(strings::from_wide(ns), "urn:default");

            // MoveToAttributeByName("id", NULL)
            let id_w = strings::to_wide_z("id");
            assert_eq!(
                com_call_slot(reader, 10, &[id_w.as_ptr() as u64, 0]).unwrap() as HRESULT,
                S_OK
            );
            let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
            assert_eq!(strings::from_wide(val), "1&2");

            // MoveToAttributeByName("tag", "urn:pref")
            let tag_w = strings::to_wide_z("tag");
            let ns_w = strings::to_wide_z("urn:pref");
            assert_eq!(
                com_call_slot(reader, 10, &[tag_w.as_ptr() as u64, ns_w.as_ptr() as u64])
                    .unwrap() as HRESULT,
                S_OK
            );
            let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
            assert_eq!(strings::from_wide(val), "ok");
            assert_eq!(com_call_slot(reader, 11, &[]).unwrap() as HRESULT, S_OK); // MoveToElement

            // 4. <p:item>
            assert_eq!(
                com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(nt, XML_NODE_ELEMENT);
            let _ = com_call_slot(reader, 13, &[(&mut ns as *mut LPCWSTR) as u64, 0]);
            assert_eq!(strings::from_wide(ns), "urn:pref");

            // 5. Text "Hello <A>"
            assert_eq!(
                com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(nt, XML_NODE_TEXT);
            let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
            assert_eq!(strings::from_wide(val), "Hello <A>");

            // 6. </p:item>
            assert_eq!(
                com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(nt, XML_NODE_END_ELEMENT);

            // 7. CDATA
            assert_eq!(
                com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(nt, XML_NODE_CDATA);
            let _ = com_call_slot(reader, 16, &[(&mut val as *mut LPCWSTR) as u64, 0]);
            assert_eq!(strings::from_wide(val), "<raw & text>");

            // 8. <empty/>
            assert_eq!(
                com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(nt, XML_NODE_ELEMENT);
            assert_eq!(com_call_slot(reader, 20, &[]).unwrap() as BOOL, TRUE);

            // 9. </root>
            assert_eq!(
                com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(nt, XML_NODE_END_ELEMENT);

            // 10. EOF
            assert_eq!(
                com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                S_FALSE
            );
            assert_eq!(com_call_slot(reader, 25, &[]).unwrap() as BOOL, TRUE);

            com_call_release(reader);
            com_call_release(stm);
        }
    }

    #[test]
    fn xml_writer_and_utf16_roundtrip() {
        unsafe {
            let stm = make_stream(&[]);
            let mut output: *mut c_void = std::ptr::null_mut();
            let enc_name = strings::to_wide_z("UTF-16");
            assert_eq!(
                CreateXmlWriterOutputWithEncodingName(
                    stm,
                    std::ptr::null_mut(),
                    enc_name.as_ptr(),
                    &mut output,
                ),
                S_OK
            );

            let mut writer: *mut c_void = std::ptr::null_mut();
            let wiid = IID_IXmlWriter.to_bytes();
            assert_eq!(CreateXmlWriter(wiid.as_ptr(), &mut writer, std::ptr::null_mut()), S_OK);
            assert_eq!(com_call_slot(writer, 3, &[output as u64]).unwrap() as HRESULT, S_OK);

            // WriteStartDocument(XmlStandalone_Yes)
            assert_eq!(
                com_call_slot(writer, 26, &[XML_STANDALONE_YES as u64]).unwrap() as HRESULT,
                S_OK
            );
            let root = strings::to_wide_z("cfg");
            let ns = strings::to_wide_z("urn:cfg");
            let k = strings::to_wide_z("name");
            let v = strings::to_wide_z("a\"b&c");
            assert_eq!(
                com_call_slot(writer, 27, &[0, root.as_ptr() as u64, ns.as_ptr() as u64])
                    .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot(writer, 7, &[0, k.as_ptr() as u64, 0, v.as_ptr() as u64])
                    .unwrap() as HRESULT,
                S_OK
            );
            let child = strings::to_wide_z("val");
            let txt = strings::to_wide_z("1 < 2");
            assert_eq!(
                com_call_slot(
                    writer,
                    13, // WriteElementString
                    &[0, child.as_ptr() as u64, ns.as_ptr() as u64, txt.as_ptr() as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(com_call_slot(writer, 14, &[]).unwrap() as HRESULT, S_OK); // WriteEndDocument
            assert_eq!(com_call_slot(writer, 31, &[]).unwrap() as HRESULT, S_OK); // Flush

            com_call_release(writer);
            com_call_release(output);

            // Verify UTF-16LE BOM + parse back with IXmlReader + CreateXmlReaderInputWithEncodingCodePage!
            let bytes = read_stream_all(stm);
            assert!(bytes.starts_with(&[0xFF, 0xFE]));

            let stm2 = make_stream(&bytes);
            let mut rinput: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateXmlReaderInputWithEncodingCodePage(
                    stm2,
                    std::ptr::null_mut(),
                    1200,
                    TRUE,
                    std::ptr::null(),
                    &mut rinput,
                ),
                S_OK
            );
            let mut reader: *mut c_void = std::ptr::null_mut();
            let riid = IID_IXmlReader.to_bytes();
            assert_eq!(CreateXmlReader(riid.as_ptr(), &mut reader, std::ptr::null_mut()), S_OK);
            assert_eq!(com_call_slot(reader, 3, &[rinput as u64]).unwrap() as HRESULT, S_OK);

            let mut nt: u32 = 0;
            let mut saw_text = String::new();
            let mut saw_attr = String::new();
            while (com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT)
                == S_OK
            {
                if nt == XML_NODE_ELEMENT {
                    if (com_call_slot(reader, 10, &[k.as_ptr() as u64, 0]).unwrap() as HRESULT)
                        == S_OK
                    {
                        let mut vp: LPCWSTR = std::ptr::null();
                        let _ = com_call_slot(reader, 16, &[(&mut vp as *mut LPCWSTR) as u64, 0]);
                        saw_attr = strings::from_wide(vp);
                        let _ = com_call_slot(reader, 11, &[]);
                    }
                } else if nt == XML_NODE_TEXT {
                    let mut vp: LPCWSTR = std::ptr::null();
                    let _ = com_call_slot(reader, 16, &[(&mut vp as *mut LPCWSTR) as u64, 0]);
                    saw_text = strings::from_wide(vp);
                }
            }
            assert_eq!(saw_attr, "a\"b&c");
            assert_eq!(saw_text, "1 < 2");

            com_call_release(reader);
            com_call_release(rinput);
            com_call_release(stm2);
            com_call_release(stm);
        }
    }

    #[test]
    fn xmllite_exports_chunk_read_write_node_and_dtd_prohibit() {
        let dll = crate::misc::dlls()
            .into_iter()
            .find(|d| d.name == "xmllite.dll")
            .expect("xmllite.dll registered");
        assert_eq!(dll.exports.len(), 6);
        for req in [
            "CreateXmlReader",
            "CreateXmlReaderInputWithEncodingCodePage",
            "CreateXmlReaderInputWithEncodingName",
            "CreateXmlWriter",
            "CreateXmlWriterOutputWithEncodingCodePage",
            "CreateXmlWriterOutputWithEncodingName",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == req),
                "xmllite.dll missing export {req}"
            );
        }

        unsafe {
            // 1. Verify ReadValueChunk streams text in small pieces
            let xml = b"<t>abcdefghij</t>";
            let stm = make_stream(xml);
            let mut reader: *mut c_void = std::ptr::null_mut();
            let riid = IID_IXmlReader.to_bytes();
            assert_eq!(CreateXmlReader(riid.as_ptr(), &mut reader, std::ptr::null_mut()), S_OK);
            assert_eq!(com_call_slot(reader, 3, &[stm as u64]).unwrap() as HRESULT, S_OK);
            let mut nt: u32 = 0;
            assert_eq!(com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT, S_OK); // <t>
            assert_eq!(com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT, S_OK); // text
            assert_eq!(nt, XML_NODE_TEXT);
            let mut assembled = String::new();
            let mut chunk = [0u16; 4];
            loop {
                let mut got: u32 = 0;
                let hr = com_call_slot(
                    reader,
                    17, // ReadValueChunk
                    &[chunk.as_mut_ptr() as u64, 4, (&mut got as *mut u32) as u64],
                )
                .unwrap() as HRESULT;
                if got > 0 {
                    assembled.push_str(&String::from_utf16_lossy(&chunk[..got as usize]));
                }
                if hr == S_FALSE {
                    break;
                }
                assert_eq!(hr, S_OK);
            }
            assert_eq!(assembled, "abcdefghij");
            com_call_release(reader);
            com_call_release(stm);

            // 2. Verify DOCTYPE fails when DtdProcessing == Prohibit (default)
            let dtd_xml = b"<!DOCTYPE root><root/>";
            let stm_dtd = make_stream(dtd_xml);
            let mut r2: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateXmlReader(riid.as_ptr(), &mut r2, std::ptr::null_mut()), S_OK);
            assert_eq!(com_call_slot(r2, 3, &[stm_dtd as u64]).unwrap() as HRESULT, S_OK);
            let mut nt2: u32 = 0;
            assert_eq!(
                com_call_slot(r2, 6, &[(&mut nt2 as *mut u32) as u64]).unwrap() as HRESULT,
                WC_E_DTDPROHIBITED
            );
            com_call_release(r2);
            com_call_release(stm_dtd);
        }
    }

    #[test]
    fn truncated_numeric_entities_and_reentrant_set_property() {
        use std::sync::atomic::{AtomicU32, Ordering};

        unsafe {
            // 1. Truncated numeric character references (no ';') must return WC_E_SEMICOLON.
            let riid = IID_IXmlReader.to_bytes();
            for bad_xml in [&b"<a>&#65"[..], &b"<a>&#x41"[..], &b"<a>&#65</a>"[..]] {
                let stm = make_stream(bad_xml);
                let mut reader: *mut c_void = std::ptr::null_mut();
                assert_eq!(CreateXmlReader(riid.as_ptr(), &mut reader, std::ptr::null_mut()), S_OK);
                assert_eq!(com_call_slot(reader, 3, &[stm as u64]).unwrap() as HRESULT, S_OK);
                let mut nt: u32 = 0;
                assert_eq!(com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT, S_OK);
                assert_eq!(
                    com_call_slot(reader, 6, &[(&mut nt as *mut u32) as u64]).unwrap() as HRESULT,
                    WC_E_SEMICOLON
                );
                com_call_release(reader);
                com_call_release(stm);
            }

            // 2. Reentrant AddRef inside SetProperty on IXmlReader and IXmlWriter must not deadlock.
            #[repr(C)]
            struct ReentrantObj {
                _vtbl: *const usize,
                refs: AtomicU32,
                target: *mut c_void,
                reentered: AtomicU32,
            }
            static RE_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
            unsafe extern "win64" fn re_qi(
                this: *mut ReentrantObj,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                if ppv.is_null() {
                    return E_POINTER;
                }
                write_null_out(ppv);
                if read_guid(riid) == Some(crate::com::IID_IUnknown) {
                    re_add_ref(this);
                    std::ptr::write_unaligned(ppv, this as *mut c_void);
                    S_OK
                } else {
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn re_add_ref(this: *mut ReentrantObj) -> u32 {
                let target = (*this).target;
                if !target.is_null() {
                    let mut out_val: isize = 0;
                    // Slot 4 is GetProperty on both IXmlReader and IXmlWriter; property 1 is ConformanceLevel / Indent.
                    let hr = com_call_slot(target, 4, &[1, (&mut out_val as *mut isize) as u64])
                        .unwrap() as HRESULT;
                    assert_eq!(hr, S_OK);
                    (*this).reentered.fetch_add(1, Ordering::AcqRel);
                }
                (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
            }
            unsafe extern "win64" fn re_release(this: *mut ReentrantObj) -> u32 {
                let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
                if prev <= 1 {
                    drop(Box::from_raw(this));
                    0
                } else {
                    prev - 1
                }
            }
            let vtbl = register_vtable_once(&RE_VTBL, || {
                [
                    re_qi as *const () as usize,
                    re_add_ref as *const () as usize,
                    re_release as *const () as usize,
                ]
            });

            let mut reader: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateXmlReader(riid.as_ptr(), &mut reader, std::ptr::null_mut()), S_OK);
            let r_obj = Box::into_raw(Box::new(ReentrantObj {
                _vtbl: vtbl,
                refs: AtomicU32::new(1),
                target: reader,
                reentered: AtomicU32::new(0),
            }));
            // Slot 5 = SetProperty(PROP_READER_MULTI_LANGUAGE / PROP_READER_XML_RESOLVER)
            assert_eq!(
                com_call_slot(reader, 5, &[PROP_READER_MULTI_LANGUAGE as u64, r_obj as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot(reader, 5, &[PROP_READER_XML_RESOLVER as u64, r_obj as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!((*r_obj).reentered.load(Ordering::Acquire), 2);
            com_call_release(reader);
            re_release(r_obj);

            let mut writer: *mut c_void = std::ptr::null_mut();
            let wiid = IID_IXmlWriter.to_bytes();
            assert_eq!(CreateXmlWriter(wiid.as_ptr(), &mut writer, std::ptr::null_mut()), S_OK);
            let w_obj = Box::into_raw(Box::new(ReentrantObj {
                _vtbl: vtbl,
                refs: AtomicU32::new(1),
                target: writer,
                reentered: AtomicU32::new(0),
            }));
            assert_eq!(
                com_call_slot(writer, 5, &[PROP_WRITER_MULTI_LANGUAGE as u64, w_obj as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!((*w_obj).reentered.load(Ordering::Acquire), 1);
            com_call_release(writer);
            re_release(w_obj);
        }
    }
}
