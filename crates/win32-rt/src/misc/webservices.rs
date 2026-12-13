// Ported from Wine 11.23 dlls/webservices/ and include/webservices.h (LGPL-2.1-or-later)
// Binary XML dictionary adapted from Wine 12.0-rc2 dlls/webservices/string.c.
// Copyright 2015-2017 Hans Leidekker for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later
//! `webservices.dll`: Windows Web Services API (WWSAPI).
//!
//! Provides real implementations of:
//! - Quota-enforced `WS_HEAP` arena (`WsCreateHeap`, `WsFreeHeap`, `WsResetHeap`, `WsAlloc`, `WsGetHeapProperty`)
//! - `WS_ERROR` diagnostic & fault store (`WsCreateError`, `WsFreeError`, `WsResetError`, `WsGetErrorProperty`, `WsSetErrorProperty`, `WsAddErrorString`, `WsGetErrorString`, `WsCopyError`)
//! - `WS_XML_BUFFER`, `WS_XML_READER`, and `WS_XML_WRITER` (real UTF-8/UTF-16 XML parsing & serialization, attributes, namespaces, CDATA, typed values, Base64 bytes, positions, and node copying)
//! - URL codec (`WsEncodeUrl`, `WsDecodeUrl`, `WsCombineUrl`)
//! - DateTime <-> FileTime conversion (`WsDateTimeToFileTime`, `WsFileTimeToDateTime`)
//! - `WS_MESSAGE`, `WS_CHANNEL`, `WS_LISTENER`, `WS_SERVICE_PROXY` lifecycles & properties, plus all 193 `webservices.spec` exports.

mod dictionary;
pub(super) mod xml;

use crate::com::Guid;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, FALSE, FILETIME, HRESULT, LPVOID,
    SIZE_T, S_FALSE, S_OK, TRUE, ULONG,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use xml::{
    base64_decode, base64_encode, decode_xml_bytes, is_valid_ncname, parse_xml_events,
    xml_escape_attr, xml_escape_text, ParsedAttr, XmlEvent, WS_XML_NODE_TYPE_BOF,
    WS_XML_NODE_TYPE_CDATA, WS_XML_NODE_TYPE_COMMENT, WS_XML_NODE_TYPE_ELEMENT,
    WS_XML_NODE_TYPE_END_CDATA, WS_XML_NODE_TYPE_END_ELEMENT, WS_XML_NODE_TYPE_EOF,
    WS_XML_NODE_TYPE_TEXT,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & WWSAPI HRESULTs (webservices.h)
// ---------------------------------------------------------------------------

pub const WS_S_END: HRESULT = 0x003D_0001;
pub const WS_E_INVALID_FORMAT: HRESULT = 0x803D_0000u32 as HRESULT;
pub const WS_E_NUMERIC_OVERFLOW: HRESULT = 0x803D_0002u32 as HRESULT;
pub const WS_E_INVALID_OPERATION: HRESULT = 0x803D_0003u32 as HRESULT;
pub const WS_E_QUOTA_EXCEEDED: HRESULT = 0x803D_0008u32 as HRESULT;
pub const WS_E_NOT_SUPPORTED: HRESULT = 0x803D_0017u32 as HRESULT;

const TICKS_1601_01_01: u64 = 0x0701_CE17_2277_0000;
const TICKS_MAX: u64 = 0x2BCA_2875_F437_3FFF;

// Heap property IDs
pub const WS_HEAP_PROPERTY_MAX_SIZE: u32 = 0;
pub const WS_HEAP_PROPERTY_TRIM_SIZE: u32 = 1;
pub const WS_HEAP_PROPERTY_REQUESTED_SIZE: u32 = 2;
pub const WS_HEAP_PROPERTY_ACTUAL_SIZE: u32 = 3;

// Error property IDs
pub const WS_ERROR_PROPERTY_STRING_COUNT: u32 = 0;
pub const WS_ERROR_PROPERTY_ORIGINAL_ERROR_CODE: u32 = 1;
pub const WS_ERROR_PROPERTY_LANGID: u32 = 2;

// Reader / Writer property IDs
pub const WS_XML_READER_PROPERTY_MAX_DEPTH: u32 = 0;
pub const WS_XML_READER_PROPERTY_ALLOW_FRAGMENT: u32 = 1;
pub const WS_XML_READER_PROPERTY_MAX_ATTRIBUTES: u32 = 2;
pub const WS_XML_READER_PROPERTY_CHARSET: u32 = 4;
pub const WS_XML_READER_PROPERTY_IN_ATTRIBUTE: u32 = 9;

pub const WS_XML_WRITER_PROPERTY_MAX_DEPTH: u32 = 0;
pub const WS_XML_WRITER_PROPERTY_ALLOW_FRAGMENT: u32 = 1;
pub const WS_XML_WRITER_PROPERTY_WRITE_DECLARATION: u32 = 3;
pub const WS_XML_WRITER_PROPERTY_CHARSET: u32 = 6;
pub const WS_XML_WRITER_PROPERTY_BUFFERS: u32 = 7;
pub const WS_XML_WRITER_PROPERTY_BYTES: u32 = 9;
pub const WS_XML_WRITER_PROPERTY_IN_ATTRIBUTE: u32 = 10;
pub const WS_XML_WRITER_PROPERTY_BYTES_WRITTEN: u32 = 15;

// URL scheme types & flags
pub const WS_URL_HTTP_SCHEME_TYPE: u32 = 0;
pub const WS_URL_HTTPS_SCHEME_TYPE: u32 = 1;
pub const WS_URL_NETTCP_SCHEME_TYPE: u32 = 2;
pub const WS_URL_SOAPUDP_SCHEME_TYPE: u32 = 3;
pub const WS_URL_NETPIPE_SCHEME_TYPE: u32 = 4;

pub const WS_URL_FLAGS_ZERO_TERMINATE: u32 = 0x4;

// DateTime formats
pub const WS_DATETIME_FORMAT_UTC: u32 = 0;

// Move targets
pub const WS_MOVE_TO_ROOT_ELEMENT: u32 = 0;
pub const WS_MOVE_TO_NEXT_ELEMENT: u32 = 1;
pub const WS_MOVE_TO_PREVIOUS_ELEMENT: u32 = 2;
pub const WS_MOVE_TO_CHILD_ELEMENT: u32 = 3;
pub const WS_MOVE_TO_END_ELEMENT: u32 = 4;
pub const WS_MOVE_TO_PARENT_ELEMENT: u32 = 5;
pub const WS_MOVE_TO_NEXT_NODE: u32 = 6;
pub const WS_MOVE_TO_PREVIOUS_NODE: u32 = 7;
pub const WS_MOVE_TO_FIRST_NODE: u32 = 8;
pub const WS_MOVE_TO_BOF: u32 = 9;
pub const WS_MOVE_TO_EOF: u32 = 10;
pub const WS_MOVE_TO_CHILD_NODE: u32 = 11;

// Text types
pub const WS_XML_TEXT_TYPE_UTF8: u32 = 1;
pub const WS_XML_TEXT_TYPE_UTF16: u32 = 2;
pub const WS_XML_TEXT_TYPE_BASE64: u32 = 3;
pub const WS_XML_TEXT_TYPE_BOOL: u32 = 4;
pub const WS_XML_TEXT_TYPE_INT32: u32 = 5;
pub const WS_XML_TEXT_TYPE_INT64: u32 = 6;
pub const WS_XML_TEXT_TYPE_UINT64: u32 = 7;
pub const WS_XML_TEXT_TYPE_FLOAT: u32 = 8;
pub const WS_XML_TEXT_TYPE_DOUBLE: u32 = 9;
pub const WS_XML_TEXT_TYPE_GUID: u32 = 11;

// Value types
pub const WS_BOOL_VALUE_TYPE: u32 = 0;
pub const WS_INT8_VALUE_TYPE: u32 = 1;
pub const WS_INT16_VALUE_TYPE: u32 = 2;
pub const WS_INT32_VALUE_TYPE: u32 = 3;
pub const WS_INT64_VALUE_TYPE: u32 = 4;
pub const WS_UINT8_VALUE_TYPE: u32 = 5;
pub const WS_UINT16_VALUE_TYPE: u32 = 6;
pub const WS_UINT32_VALUE_TYPE: u32 = 7;
pub const WS_UINT64_VALUE_TYPE: u32 = 8;
pub const WS_FLOAT_VALUE_TYPE: u32 = 9;
pub const WS_DOUBLE_VALUE_TYPE: u32 = 10;
pub const WS_GUID_VALUE_TYPE: u32 = 14;

// Channel / Listener / Proxy / Message states
const WS_CHANNEL_STATE_CREATED: u32 = 0;
const WS_CHANNEL_STATE_OPEN: u32 = 3;
const WS_CHANNEL_STATE_FAULTED: u32 = 4;
const WS_CHANNEL_STATE_CLOSED: u32 = 6;
const WS_MESSAGE_STATE_EMPTY: u32 = 1;
const WS_MESSAGE_STATE_INITIALIZED: u32 = 2;

// ---------------------------------------------------------------------------
// ABI structures (webservices.h, x64 layout)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WsProperty {
    pub id: u32,
    pub _pad0: u32,
    pub value: LPVOID,
    pub value_size: ULONG,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<WsProperty>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsString {
    pub length: ULONG,
    pub _pad: u32,
    pub chars: *mut u16,
}
const _: () = assert!(std::mem::size_of::<WsString>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsBytes {
    pub length: ULONG,
    pub _pad: u32,
    pub bytes: *mut u8,
}
const _: () = assert!(std::mem::size_of::<WsBytes>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsBuffers {
    pub buffer_count: ULONG,
    pub _pad: u32,
    pub buffers: *mut WsBytes,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlString {
    pub length: ULONG,
    pub _pad0: u32,
    pub bytes: *mut u8,
    pub dictionary: LPVOID,
    pub id: ULONG,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<WsXmlString>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WsDateTime {
    pub ticks: u64,
    pub format: u32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<WsDateTime>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsHttpUrl {
    pub scheme: u32,
    pub _pad0: u32,
    pub host: WsString,
    pub port: u16,
    pub _pad1: [u16; 3],
    pub port_as_string: WsString,
    pub path: WsString,
    pub query: WsString,
    pub fragment: WsString,
}
const _: () = assert!(std::mem::size_of::<WsHttpUrl>() == 96);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlNode {
    pub node_type: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlUtf8Text {
    pub text_type: u32,
    pub _pad: u32,
    pub value: WsXmlString,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlAttribute {
    pub single_quote: u8,
    pub is_xmlns: u8,
    pub _pad: [u8; 6],
    pub prefix: *mut WsXmlString,
    pub local_name: *mut WsXmlString,
    pub ns: *mut WsXmlString,
    pub value: *mut WsXmlUtf8Text,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlElementNode {
    pub node_type: u32,
    pub _pad0: u32,
    pub prefix: *mut WsXmlString,
    pub local_name: *mut WsXmlString,
    pub ns: *mut WsXmlString,
    pub attribute_count: ULONG,
    pub _pad1: u32,
    pub attributes: *mut *mut WsXmlAttribute,
    pub is_empty: BOOL,
    pub _pad2: u32,
}
const _: () = assert!(std::mem::size_of::<WsXmlElementNode>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlTextNode {
    pub node_type: u32,
    pub _pad: u32,
    pub text: *mut WsXmlUtf8Text,
}
const _: () = assert!(std::mem::size_of::<WsXmlTextNode>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlCommentNode {
    pub node_type: u32,
    pub _pad: u32,
    pub value: WsXmlString,
}
const _: () = assert!(std::mem::size_of::<WsXmlCommentNode>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlNodePosition {
    pub buffer: LPVOID,
    pub node: LPVOID,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlReaderTextEncoding {
    pub encoding_type: u32,
    pub char_set: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlReaderBufferInput {
    pub input_type: u32,
    pub _pad0: u32,
    pub encoded_data: LPVOID,
    pub encoded_data_size: ULONG,
    pub _pad1: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsXmlDictionary {
    pub guid: Guid,
    pub strings: *mut WsXmlString,
    pub string_count: ULONG,
    pub is_const: BOOL,
}

// ---------------------------------------------------------------------------
// Object registry (Heap, Error, XmlBuffer, Reader, Writer, Message, Channel, Listener, Proxy)
// ---------------------------------------------------------------------------

static NEXT_OBJ_HANDLE: AtomicUsize = AtomicUsize::new(0x5758_0001);

fn alloc_handle() -> usize {
    NEXT_OBJ_HANDLE.fetch_add(8, Ordering::Relaxed)
}

struct WsHeapObj {
    max_size: usize,
    trim_size: usize,
    requested_size: usize,
    blocks: Vec<*mut c_void>,
}
unsafe impl Send for WsHeapObj {}

impl WsHeapObj {
    fn alloc_mem(&mut self, size: usize) -> Option<*mut c_void> {
        if size > self.max_size.saturating_sub(self.requested_size) {
            return None;
        }
        let p = unsafe { crate::heap::alloc(size.max(1), true) };
        if p.is_null() {
            return None;
        }
        self.requested_size += size;
        self.blocks.push(p);
        Some(p)
    }

    fn reset(&mut self) {
        for p in self.blocks.drain(..) {
            unsafe {
                crate::heap::free(p);
            }
        }
        self.requested_size = 0;
    }
}

impl Drop for WsHeapObj {
    fn drop(&mut self) {
        self.reset();
    }
}

struct WsErrorObj {
    original_error_code: u32,
    lang_id: u16,
    strings: Vec<Vec<u16>>,
    fault_action: Vec<u8>,
}

struct WsXmlBufferObj {
    heap_handle: usize,
    bytes: Vec<u8>,
}

/// Stable heap-backed memory for the node returned by `WsGetReaderNode`.
///
/// All allocations are converted via `Box::into_raw` before handing out pointers
/// and reclaimed via `Box::from_raw` in `Drop` so no `Box<T>` is ever moved after
/// deriving a raw pointer (avoiding Stacked Borrows / `noalias` UB).
struct MaterializedNode {
    bufs: Vec<*mut [u8]>,
    xml_strings: Vec<*mut WsXmlString>,
    utf8_texts: Vec<*mut WsXmlUtf8Text>,
    attrs: Vec<*mut WsXmlAttribute>,
    attr_ptrs: Option<*mut [*mut WsXmlAttribute]>,
    elem_node: *mut WsXmlElementNode,
    text_node: *mut WsXmlTextNode,
    comment_node: *mut WsXmlCommentNode,
    simple_node: *mut WsXmlNode,
    raw_ptr: *const WsXmlNode,
}
unsafe impl Send for MaterializedNode {}

impl Drop for MaterializedNode {
    fn drop(&mut self) {
        unsafe {
            if !self.elem_node.is_null() {
                drop(Box::from_raw(self.elem_node));
            }
            if !self.text_node.is_null() {
                drop(Box::from_raw(self.text_node));
            }
            if !self.comment_node.is_null() {
                drop(Box::from_raw(self.comment_node));
            }
            if !self.simple_node.is_null() {
                drop(Box::from_raw(self.simple_node));
            }
            if let Some(p) = self.attr_ptrs.take() {
                drop(Box::from_raw(p));
            }
            for p in self.attrs.drain(..) {
                drop(Box::from_raw(p));
            }
            for p in self.utf8_texts.drain(..) {
                drop(Box::from_raw(p));
            }
            for p in self.xml_strings.drain(..) {
                drop(Box::from_raw(p));
            }
            for p in self.bufs.drain(..) {
                drop(Box::from_raw(p));
            }
        }
    }
}

impl MaterializedNode {
    fn alloc_bytes(bufs: &mut Vec<*mut [u8]>, s: &str) -> (*mut u8, ULONG) {
        if s.is_empty() {
            return (std::ptr::null_mut(), 0);
        }
        let raw = Box::into_raw(s.as_bytes().to_vec().into_boxed_slice());
        bufs.push(raw);
        (raw as *mut u8, s.len() as ULONG)
    }

    fn push_xml_str(
        bufs: &mut Vec<*mut [u8]>,
        strs: &mut Vec<*mut WsXmlString>,
        s: &str,
    ) -> *mut WsXmlString {
        let (ptr, len) = Self::alloc_bytes(bufs, s);
        let p = Box::into_raw(Box::new(WsXmlString {
            length: len,
            _pad0: 0,
            bytes: ptr,
            dictionary: std::ptr::null_mut(),
            id: 0,
            _pad1: 0,
        }));
        strs.push(p);
        p
    }

    fn from_event(ev: &XmlEvent) -> Self {
        let mut mat = Self {
            bufs: Vec::new(),
            xml_strings: Vec::new(),
            utf8_texts: Vec::new(),
            attrs: Vec::new(),
            attr_ptrs: None,
            elem_node: std::ptr::null_mut(),
            text_node: std::ptr::null_mut(),
            comment_node: std::ptr::null_mut(),
            simple_node: std::ptr::null_mut(),
            raw_ptr: std::ptr::null(),
        };

        match ev {
            XmlEvent::Bof
            | XmlEvent::Eof
            | XmlEvent::EndElement
            | XmlEvent::CDataStart
            | XmlEvent::CDataEnd => {
                let node_type = match ev {
                    XmlEvent::Bof => WS_XML_NODE_TYPE_BOF,
                    XmlEvent::Eof => WS_XML_NODE_TYPE_EOF,
                    XmlEvent::EndElement => WS_XML_NODE_TYPE_END_ELEMENT,
                    XmlEvent::CDataStart => WS_XML_NODE_TYPE_CDATA,
                    XmlEvent::CDataEnd => WS_XML_NODE_TYPE_END_CDATA,
                    _ => unreachable!(),
                };
                let p = Box::into_raw(Box::new(WsXmlNode { node_type }));
                mat.simple_node = p;
                mat.raw_ptr = p as *const WsXmlNode;
            }
            XmlEvent::Text(t) => {
                let (ptr, len) = Self::alloc_bytes(&mut mat.bufs, t);
                let ut_ptr = Box::into_raw(Box::new(WsXmlUtf8Text {
                    text_type: WS_XML_TEXT_TYPE_UTF8,
                    _pad: 0,
                    value: WsXmlString {
                        length: len,
                        _pad0: 0,
                        bytes: ptr,
                        dictionary: std::ptr::null_mut(),
                        id: 0,
                        _pad1: 0,
                    },
                }));
                mat.utf8_texts.push(ut_ptr);
                let tn = Box::into_raw(Box::new(WsXmlTextNode {
                    node_type: WS_XML_NODE_TYPE_TEXT,
                    _pad: 0,
                    text: ut_ptr,
                }));
                mat.text_node = tn;
                mat.raw_ptr = tn as *const WsXmlNode;
            }
            XmlEvent::Comment(c) => {
                let (ptr, len) = Self::alloc_bytes(&mut mat.bufs, c);
                let cn = Box::into_raw(Box::new(WsXmlCommentNode {
                    node_type: WS_XML_NODE_TYPE_COMMENT,
                    _pad: 0,
                    value: WsXmlString {
                        length: len,
                        _pad0: 0,
                        bytes: ptr,
                        dictionary: std::ptr::null_mut(),
                        id: 0,
                        _pad1: 0,
                    },
                }));
                mat.comment_node = cn;
                mat.raw_ptr = cn as *const WsXmlNode;
            }
            XmlEvent::StartElement {
                prefix,
                local_name,
                ns,
                attrs,
                is_empty,
            } => {
                let pfx_p = Self::push_xml_str(&mut mat.bufs, &mut mat.xml_strings, prefix);
                let loc_p = Self::push_xml_str(&mut mat.bufs, &mut mat.xml_strings, local_name);
                let ns_p = Self::push_xml_str(&mut mat.bufs, &mut mat.xml_strings, ns);

                let mut attr_ptr_vec = Vec::with_capacity(attrs.len());
                for a in attrs {
                    let apfx = Self::push_xml_str(&mut mat.bufs, &mut mat.xml_strings, &a.prefix);
                    let aloc = Self::push_xml_str(&mut mat.bufs, &mut mat.xml_strings, &a.local_name);
                    let ans = Self::push_xml_str(&mut mat.bufs, &mut mat.xml_strings, &a.ns);
                    let (vptr, vlen) = Self::alloc_bytes(&mut mat.bufs, &a.value);
                    let ut_ptr = Box::into_raw(Box::new(WsXmlUtf8Text {
                        text_type: WS_XML_TEXT_TYPE_UTF8,
                        _pad: 0,
                        value: WsXmlString {
                            length: vlen,
                            _pad0: 0,
                            bytes: vptr,
                            dictionary: std::ptr::null_mut(),
                            id: 0,
                            _pad1: 0,
                        },
                    }));
                    mat.utf8_texts.push(ut_ptr);
                    let aptr = Box::into_raw(Box::new(WsXmlAttribute {
                        single_quote: if a.single_quote { 1 } else { 0 },
                        is_xmlns: if a.is_xmlns { 1 } else { 0 },
                        _pad: [0; 6],
                        prefix: apfx,
                        local_name: aloc,
                        ns: ans,
                        value: ut_ptr,
                    }));
                    mat.attrs.push(aptr);
                    attr_ptr_vec.push(aptr);
                }

                let attr_count = attr_ptr_vec.len() as ULONG;
                let attrs_ptr = if attr_ptr_vec.is_empty() {
                    std::ptr::null_mut()
                } else {
                    let raw_slice = Box::into_raw(attr_ptr_vec.into_boxed_slice());
                    mat.attr_ptrs = Some(raw_slice);
                    raw_slice as *mut *mut WsXmlAttribute
                };
                let en = Box::into_raw(Box::new(WsXmlElementNode {
                    node_type: WS_XML_NODE_TYPE_ELEMENT,
                    _pad0: 0,
                    prefix: pfx_p,
                    local_name: loc_p,
                    ns: ns_p,
                    attribute_count: attr_count,
                    _pad1: 0,
                    attributes: attrs_ptr,
                    is_empty: if *is_empty { TRUE } else { FALSE },
                    _pad2: 0,
                }));
                mat.elem_node = en;
                mat.raw_ptr = en as *const WsXmlNode;
            }
        }
        mat
    }
}

struct WsReaderObj {
    charset: u32,
    max_depth: u32,
    allow_fragment: BOOL,
    events: Vec<XmlEvent>,
    cursor: usize,
    in_attribute: Option<usize>,
    read_char_offset: usize,
    bound_buffer: Option<usize>,
    materialized: Option<MaterializedNode>,
}

impl WsReaderObj {
    fn new() -> Self {
        Self {
            charset: 1,
            max_depth: 32,
            allow_fragment: FALSE,
            events: vec![XmlEvent::Bof, XmlEvent::Eof],
            cursor: 0,
            in_attribute: None,
            read_char_offset: 0,
            bound_buffer: None,
            materialized: None,
        }
    }

    fn current_event(&self) -> &XmlEvent {
        self.events.get(self.cursor).unwrap_or(&XmlEvent::Eof)
    }

    fn current_text(&self) -> Option<&str> {
        if let Some(aidx) = self.in_attribute {
            if let XmlEvent::StartElement { attrs, .. } = self.current_event() {
                return attrs.get(aidx).map(|a| a.value.as_str());
            }
            return None;
        }
        match self.current_event() {
            XmlEvent::Text(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn get_or_materialize(&mut self) -> *const WsXmlNode {
        if let Some(ref mat) = self.materialized {
            return mat.raw_ptr;
        }
        let ev = self.current_event().clone();
        let mat = MaterializedNode::from_event(&ev);
        let ptr = mat.raw_ptr;
        self.materialized = Some(mat);
        ptr
    }
}

struct OpenElemState {
    tag_name: String,
    start_open: bool,
    ns_map: HashMap<String, String>,
}

struct WsWriterObj {
    charset: u32,
    max_depth: u32,
    allow_fragment: BOOL,
    write_declaration: BOOL,
    output: Vec<u8>,
    out_bytes_view: *mut WsBytes,
    bound_buffer: Option<usize>,
    elem_stack: Vec<OpenElemState>,
    in_attribute: Option<(String, bool, String)>, // (name, single_quote, accumulated_value)
    in_cdata: bool,
}
unsafe impl Send for WsWriterObj {}

impl Drop for WsWriterObj {
    fn drop(&mut self) {
        if !self.out_bytes_view.is_null() {
            unsafe { drop(Box::from_raw(self.out_bytes_view)) };
        }
    }
}

impl WsWriterObj {
    fn new() -> Self {
        Self {
            charset: 1,
            max_depth: 32,
            allow_fragment: FALSE,
            write_declaration: FALSE,
            output: Vec::new(),
            out_bytes_view: Box::into_raw(Box::new(WsBytes {
                length: 0,
                _pad: 0,
                bytes: std::ptr::null_mut(),
            })),
            bound_buffer: None,
            elem_stack: Vec::new(),
            in_attribute: None,
            in_cdata: false,
        }
    }

    fn close_open_start_tag(&mut self) {
        if let Some(top) = self.elem_stack.last_mut() {
            if top.start_open {
                self.output.push(b'>');
                top.start_open = false;
            }
        }
    }

    fn append_text(&mut self, text: &str) {
        if let Some((_, _, ref mut val)) = self.in_attribute {
            val.push_str(text);
        } else {
            self.close_open_start_tag();
            if self.in_cdata {
                self.output.extend_from_slice(text.as_bytes());
            } else {
                self.output.extend_from_slice(xml_escape_text(text).as_bytes());
            }
        }
    }
}

struct WsMessageObj {
    state: u32,
    envelope_version: u32,
    addressing_version: u32,
    props: HashMap<u32, Vec<u8>>,
    headers: HashMap<u32, Vec<u8>>,
    mapped_headers: HashMap<String, Vec<u8>>,
}

struct WsChannelObj {
    state: u32,
    channel_type: u32,
    #[allow(dead_code)]
    binding: u32,
    props: HashMap<u32, Vec<u8>>,
}

struct WsListenerObj {
    state: u32,
    channel_type: u32,
    binding: u32,
    props: HashMap<u32, Vec<u8>>,
}

struct WsProxyObj {
    state: u32,
    props: HashMap<u32, Vec<u8>>,
}

#[derive(Default)]
struct WsRegistry {
    heaps: HashMap<usize, WsHeapObj>,
    errors: HashMap<usize, WsErrorObj>,
    xml_buffers: HashMap<usize, WsXmlBufferObj>,
    readers: HashMap<usize, WsReaderObj>,
    writers: HashMap<usize, WsWriterObj>,
    messages: HashMap<usize, WsMessageObj>,
    channels: HashMap<usize, WsChannelObj>,
    listeners: HashMap<usize, WsListenerObj>,
    proxies: HashMap<usize, WsProxyObj>,
}

fn reg() -> &'static Mutex<WsRegistry> {
    static REG: OnceLock<Mutex<WsRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(WsRegistry::default()))
}

unsafe fn read_ws_string(p: *const WsString) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let s = std::ptr::read_unaligned(p);
    if s.length == 0 {
        return Some(String::new());
    }
    if s.chars.is_null() {
        return None;
    }
    let units = crate::strings::read_wide_slice(s.chars, s.length as usize);
    Some(String::from_utf16_lossy(&units))
}

unsafe fn read_ws_xml_string(p: *const WsXmlString) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let s = std::ptr::read_unaligned(p);
    if s.length == 0 {
        return Some(String::new());
    }
    if s.bytes.is_null() {
        return None;
    }
    let mut b = vec![0u8; s.length as usize];
    std::ptr::copy_nonoverlapping(s.bytes, b.as_mut_ptr(), b.len());
    Some(String::from_utf8_lossy(&b).into_owned())
}

// ---------------------------------------------------------------------------
// Heap API
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WsCreateHeap(
    max_size: SIZE_T,
    trim_size: SIZE_T,
    properties: *const WsProperty,
    property_count: ULONG,
    heap: *mut LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if heap.is_null() || (property_count > 0 && properties.is_null()) {
        return E_INVALIDARG;
    }
    if property_count > 0 {
        return E_INVALIDARG;
    }
    let h = alloc_handle();
    reg().lock().unwrap_or_else(|e| e.into_inner()).heaps.insert(
        h,
        WsHeapObj {
            max_size,
            trim_size,
            requested_size: 0,
            blocks: Vec::new(),
        },
    );
    std::ptr::write_unaligned(heap, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsFreeHeap(heap: LPVOID) {
    if heap.is_null() {
        return;
    }
    let heap_id = heap as usize;
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    r.heaps.remove(&heap_id);
    r.xml_buffers.retain(|_, b| b.heap_handle != heap_id);
}

pub unsafe extern "win64" fn WsResetHeap(heap: LPVOID, _error: LPVOID) -> HRESULT {
    if heap.is_null() {
        return E_INVALIDARG;
    }
    let heap_id = heap as usize;
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = r.heaps.get_mut(&heap_id) else {
        return E_INVALIDARG;
    };
    h.reset();
    r.xml_buffers.retain(|_, b| b.heap_handle != heap_id);
    S_OK
}

pub unsafe extern "win64" fn WsAlloc(
    heap: LPVOID,
    size: SIZE_T,
    ptr: *mut LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if heap.is_null() || ptr.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = r.heaps.get_mut(&(heap as usize)) else {
        return E_INVALIDARG;
    };
    let Some(mem) = h.alloc_mem(size) else {
        return WS_E_QUOTA_EXCEEDED;
    };
    std::ptr::write_unaligned(ptr, mem);
    S_OK
}

pub unsafe extern "win64" fn WsGetHeapProperty(
    heap: LPVOID,
    id: u32,
    value: LPVOID,
    value_size: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if heap.is_null() || value.is_null() || (value_size as usize) != std::mem::size_of::<SIZE_T>() {
        return E_INVALIDARG;
    }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = r.heaps.get(&(heap as usize)) else {
        return E_INVALIDARG;
    };
    let v = match id {
        WS_HEAP_PROPERTY_MAX_SIZE => h.max_size,
        WS_HEAP_PROPERTY_TRIM_SIZE => h.trim_size,
        WS_HEAP_PROPERTY_REQUESTED_SIZE | WS_HEAP_PROPERTY_ACTUAL_SIZE => h.requested_size,
        _ => return E_INVALIDARG,
    };
    std::ptr::write_unaligned(value as *mut SIZE_T, v);
    S_OK
}

// ---------------------------------------------------------------------------
// Error API
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WsCreateError(
    properties: *const WsProperty,
    property_count: ULONG,
    error: *mut LPVOID,
) -> HRESULT {
    if error.is_null() || (property_count > 0 && properties.is_null()) {
        return E_INVALIDARG;
    }
    let mut obj = WsErrorObj {
        original_error_code: 0,
        lang_id: 0x0409,
        strings: Vec::new(),
        fault_action: Vec::new(),
    };
    for i in 0..property_count as usize {
        let p = std::ptr::read_unaligned(properties.add(i));
        if p.value.is_null() {
            return E_INVALIDARG;
        }
        match p.id {
            WS_ERROR_PROPERTY_LANGID if p.value_size == 2 => {
                obj.lang_id = std::ptr::read_unaligned(p.value as *const u16);
            }
            _ => return E_INVALIDARG,
        }
    }
    let h = alloc_handle();
    reg().lock().unwrap_or_else(|e| e.into_inner()).errors.insert(h, obj);
    std::ptr::write_unaligned(error, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsFreeError(error: LPVOID) {
    if error.is_null() {
        return;
    }
    reg()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .errors
        .remove(&(error as usize));
}

pub unsafe extern "win64" fn WsResetError(error: LPVOID) -> HRESULT {
    if error.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = r.errors.get_mut(&(error as usize)) else {
        return E_INVALIDARG;
    };
    e.original_error_code = 0;
    e.strings.clear();
    e.fault_action.clear();
    S_OK
}

pub unsafe extern "win64" fn WsAddErrorString(error: LPVOID, string: *const WsString) -> HRESULT {
    if error.is_null() || string.is_null() {
        return E_INVALIDARG;
    }
    let Some(text) = read_ws_string(string) else {
        return E_INVALIDARG;
    };
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = r.errors.get_mut(&(error as usize)) else {
        return E_INVALIDARG;
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    e.strings.push(units);
    S_OK
}

pub unsafe extern "win64" fn WsGetErrorString(
    error: LPVOID,
    index: ULONG,
    string: *mut WsString,
) -> HRESULT {
    if error.is_null() || string.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = r.errors.get_mut(&(error as usize)) else {
        return E_INVALIDARG;
    };
    let Some(units) = e.strings.get_mut(index as usize) else {
        return E_INVALIDARG;
    };
    let out = WsString {
        length: units.len() as ULONG,
        _pad: 0,
        chars: if units.is_empty() {
            std::ptr::null_mut()
        } else {
            units.as_mut_ptr()
        },
    };
    std::ptr::write_unaligned(string, out);
    S_OK
}

pub unsafe extern "win64" fn WsGetErrorProperty(
    error: LPVOID,
    id: u32,
    buffer: LPVOID,
    buffer_size: ULONG,
) -> HRESULT {
    if error.is_null() || buffer.is_null() {
        return E_INVALIDARG;
    }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = r.errors.get(&(error as usize)) else {
        return E_INVALIDARG;
    };
    match id {
        WS_ERROR_PROPERTY_STRING_COUNT if buffer_size == 4 => {
            std::ptr::write_unaligned(buffer as *mut u32, e.strings.len() as u32);
            S_OK
        }
        WS_ERROR_PROPERTY_ORIGINAL_ERROR_CODE if buffer_size == 4 => {
            std::ptr::write_unaligned(buffer as *mut u32, e.original_error_code);
            S_OK
        }
        WS_ERROR_PROPERTY_LANGID if buffer_size == 2 => {
            std::ptr::write_unaligned(buffer as *mut u16, e.lang_id);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn WsSetErrorProperty(
    error: LPVOID,
    id: u32,
    value: LPVOID,
    value_size: ULONG,
) -> HRESULT {
    if error.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = r.errors.get_mut(&(error as usize)) else {
        return E_INVALIDARG;
    };
    match id {
        WS_ERROR_PROPERTY_ORIGINAL_ERROR_CODE if value_size == 4 => {
            e.original_error_code = std::ptr::read_unaligned(value as *const u32);
            S_OK
        }
        WS_ERROR_PROPERTY_LANGID if value_size == 2 => {
            e.lang_id = std::ptr::read_unaligned(value as *const u16);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn WsCopyError(source: LPVOID, target: LPVOID) -> HRESULT {
    if source.is_null() || target.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(src) = r.errors.get(&(source as usize)) else {
        return E_INVALIDARG;
    };
    let cloned_code = src.original_error_code;
    let cloned_lang = src.lang_id;
    let cloned_strs = src.strings.clone();
    let cloned_action = src.fault_action.clone();
    let Some(dst) = r.errors.get_mut(&(target as usize)) else {
        return E_INVALIDARG;
    };
    dst.original_error_code = cloned_code;
    dst.lang_id = cloned_lang;
    dst.strings = cloned_strs;
    dst.fault_action = cloned_action;
    S_OK
}

pub unsafe extern "win64" fn WsGetFaultErrorProperty(
    error: LPVOID,
    id: u32,
    buffer: LPVOID,
    buffer_size: ULONG,
) -> HRESULT {
    if error.is_null() || buffer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = r.errors.get_mut(&(error as usize)) else {
        return E_INVALIDARG;
    };
    if id == 1 && (buffer_size as usize) == std::mem::size_of::<WsXmlString>() {
        let out = WsXmlString {
            length: e.fault_action.len() as ULONG,
            _pad0: 0,
            bytes: if e.fault_action.is_empty() {
                std::ptr::null_mut()
            } else {
                e.fault_action.as_mut_ptr()
            },
            dictionary: std::ptr::null_mut(),
            id: 0,
            _pad1: 0,
        };
        std::ptr::write_unaligned(buffer as *mut WsXmlString, out);
        return S_OK;
    }
    E_INVALIDARG
}

pub unsafe extern "win64" fn WsSetFaultErrorProperty(
    error: LPVOID,
    id: u32,
    value: LPVOID,
    value_size: ULONG,
) -> HRESULT {
    if error.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    if id == 1 && (value_size as usize) == std::mem::size_of::<WsXmlString>() {
        let Some(s) = read_ws_xml_string(value as *const WsXmlString) else {
            return E_INVALIDARG;
        };
        let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = r.errors.get_mut(&(error as usize)) else {
            return E_INVALIDARG;
        };
        e.fault_action = s.into_bytes();
        return S_OK;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn WsGetFaultErrorDetail(
    _error: LPVOID, _desc: LPVOID, _opt: u32, _heap: LPVOID, _val: LPVOID, _sz: ULONG,
) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsSetFaultErrorDetail(
    _error: LPVOID, _desc: LPVOID, _opt: u32, _val: LPVOID, _sz: ULONG,
) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsCreateFaultFromError(
    _error: LPVOID, _hr: HRESULT, _env: u32, _heap: LPVOID, _fault: LPVOID,
) -> HRESULT { E_NOTIMPL }

// ---------------------------------------------------------------------------
// DateTime <-> FileTime conversion
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WsDateTimeToFileTime(
    date_time: *const WsDateTime,
    file_time: *mut FILETIME,
    _error: LPVOID,
) -> HRESULT {
    if date_time.is_null() || file_time.is_null() {
        return E_INVALIDARG;
    }
    let dt = std::ptr::read_unaligned(date_time);
    if dt.ticks < TICKS_1601_01_01 {
        return WS_E_INVALID_FORMAT;
    }
    let ticks = dt.ticks - TICKS_1601_01_01;
    std::ptr::write_unaligned(file_time, FILETIME::from_u64(ticks));
    S_OK
}

pub unsafe extern "win64" fn WsFileTimeToDateTime(
    file_time: *const FILETIME,
    date_time: *mut WsDateTime,
    _error: LPVOID,
) -> HRESULT {
    if file_time.is_null() || date_time.is_null() {
        return E_INVALIDARG;
    }
    let ft = std::ptr::read_unaligned(file_time);
    let ticks = ft.to_u64();
    if ticks > u64::MAX - TICKS_1601_01_01 {
        return WS_E_NUMERIC_OVERFLOW;
    }
    let sum = ticks + TICKS_1601_01_01;
    if sum > TICKS_MAX {
        return WS_E_INVALID_FORMAT;
    }
    std::ptr::write_unaligned(
        date_time,
        WsDateTime {
            ticks: sum,
            format: WS_DATETIME_FORMAT_UTC,
            _pad: 0,
        },
    );
    S_OK
}

// ---------------------------------------------------------------------------
// URL Encoding / Decoding / Combining
// ---------------------------------------------------------------------------

fn scheme_from_str(s: &str) -> Option<u32> {
    if s.eq_ignore_ascii_case("http") {
        Some(WS_URL_HTTP_SCHEME_TYPE)
    } else if s.eq_ignore_ascii_case("https") {
        Some(WS_URL_HTTPS_SCHEME_TYPE)
    } else if s.eq_ignore_ascii_case("net.tcp") {
        Some(WS_URL_NETTCP_SCHEME_TYPE)
    } else if s.eq_ignore_ascii_case("soap.udp") {
        Some(WS_URL_SOAPUDP_SCHEME_TYPE)
    } else if s.eq_ignore_ascii_case("net.pipe") {
        Some(WS_URL_NETPIPE_SCHEME_TYPE)
    } else {
        None
    }
}

fn scheme_to_str(scheme: u32) -> Option<&'static str> {
    match scheme {
        WS_URL_HTTP_SCHEME_TYPE => Some("http"),
        WS_URL_HTTPS_SCHEME_TYPE => Some("https"),
        WS_URL_NETTCP_SCHEME_TYPE => Some("net.tcp"),
        WS_URL_SOAPUDP_SCHEME_TYPE => Some("soap.udp"),
        WS_URL_NETPIPE_SCHEME_TYPE => Some("net.pipe"),
        _ => None,
    }
}

fn default_port_for_scheme(scheme: u32) -> u16 {
    match scheme {
        WS_URL_HTTP_SCHEME_TYPE => 80,
        WS_URL_HTTPS_SCHEME_TYPE => 443,
        WS_URL_NETTCP_SCHEME_TYPE => 808,
        WS_URL_SOAPUDP_SCHEME_TYPE | WS_URL_NETPIPE_SCHEME_TYPE => 65535,
        _ => 0,
    }
}

fn percent_decode_str(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn percent_encode_str(s: &str, keep: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let is_keep = keep.as_bytes().contains(&b);
        let unescaped = is_keep
            || b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~' | b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':' | b'@');
        if unescaped {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

unsafe fn alloc_ws_string_on_heap(
    heap: &mut WsHeapObj,
    s: &str,
    zero_term: bool,
) -> Option<WsString> {
    let mut units: Vec<u16> = s.encode_utf16().collect();
    let len = units.len() as ULONG;
    if zero_term {
        units.push(0);
    }
    if units.is_empty() {
        return Some(WsString {
            length: 0,
            _pad: 0,
            chars: std::ptr::null_mut(),
        });
    }
    let ptr = heap.alloc_mem(units.len() * 2)? as *mut u16;
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(ptr.add(i), u);
    }
    Some(WsString {
        length: len,
        _pad: 0,
        chars: ptr,
    })
}

pub unsafe extern "win64" fn WsDecodeUrl(
    url_string: *const WsString,
    flags: ULONG,
    heap: LPVOID,
    out_url: *mut *mut WsHttpUrl,
    _error: LPVOID,
) -> HRESULT {
    if url_string.is_null() || heap.is_null() || out_url.is_null() {
        return E_INVALIDARG;
    }
    let Some(raw) = read_ws_string(url_string) else {
        return E_INVALIDARG;
    };
    if raw.is_empty() {
        return WS_E_INVALID_FORMAT;
    }
    let Some(decoded) = percent_decode_str(&raw) else {
        return WS_E_INVALID_FORMAT;
    };
    let Some((scheme_s, rest)) = decoded.split_once("://") else {
        return WS_E_INVALID_FORMAT;
    };
    let Some(scheme) = scheme_from_str(scheme_s) else {
        return WS_E_INVALID_FORMAT;
    };
    let (host_s, after_host) = if let Some(r) = rest.strip_prefix('[') {
        let Some(end_b) = r.find(']') else {
            return WS_E_INVALID_FORMAT;
        };
        (&rest[..end_b + 2], &r[end_b + 1..])
    } else {
        let end = rest.find(['/', ':', '?', '#']).unwrap_or(rest.len());
        (&rest[..end], &rest[end..])
    };
    if host_s.is_empty() {
        return WS_E_INVALID_FORMAT;
    }
    let (port_val, port_str, after_port) = if let Some(r) = after_host.strip_prefix(':') {
        let end = r.find(['/', '?', '#']).unwrap_or(r.len());
        let ps = &r[..end];
        let p = match ps.parse::<u16>() {
            Ok(v) => v,
            Err(_) => return WS_E_INVALID_FORMAT,
        };
        (p, ps, &r[end..])
    } else {
        (default_port_for_scheme(scheme), "", after_host)
    };
    let (path_s, after_path) = if after_port.starts_with('/') {
        let end = after_port.find(['?', '#']).unwrap_or(after_port.len());
        (&after_port[..end], &after_port[end..])
    } else {
        ("", after_port)
    };
    let (query_s, after_query) = if let Some(r) = after_path.strip_prefix('?') {
        let end = r.find('#').unwrap_or(r.len());
        (&r[..end], &r[end..])
    } else {
        ("", after_path)
    };
    let frag_s = after_query.strip_prefix('#').unwrap_or("");

    let zt = (flags & WS_URL_FLAGS_ZERO_TERMINATE) != 0;
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = r.heaps.get_mut(&(heap as usize)) else {
        return E_INVALIDARG;
    };
    let Some(url_mem) = h.alloc_mem(std::mem::size_of::<WsHttpUrl>()) else {
        return WS_E_QUOTA_EXCEEDED;
    };
    let Some(host) = alloc_ws_string_on_heap(h, host_s, zt) else {
        return WS_E_QUOTA_EXCEEDED;
    };
    let Some(port_as_string) = alloc_ws_string_on_heap(h, port_str, zt) else {
        return WS_E_QUOTA_EXCEEDED;
    };
    let Some(path) = alloc_ws_string_on_heap(h, path_s, zt) else {
        return WS_E_QUOTA_EXCEEDED;
    };
    let Some(query) = alloc_ws_string_on_heap(h, query_s, zt) else {
        return WS_E_QUOTA_EXCEEDED;
    };
    let Some(fragment) = alloc_ws_string_on_heap(h, frag_s, zt) else {
        return WS_E_QUOTA_EXCEEDED;
    };
    let out = WsHttpUrl {
        scheme,
        _pad0: 0,
        host,
        port: port_val,
        _pad1: [0; 3],
        port_as_string,
        path,
        query,
        fragment,
    };
    let dst = url_mem as *mut WsHttpUrl;
    std::ptr::write_unaligned(dst, out);
    std::ptr::write_unaligned(out_url, dst);
    S_OK
}

pub unsafe extern "win64" fn WsEncodeUrl(
    url: *const WsHttpUrl,
    flags: ULONG,
    heap: LPVOID,
    out_string: *mut WsString,
    _error: LPVOID,
) -> HRESULT {
    if url.is_null() || heap.is_null() || out_string.is_null() {
        return E_INVALIDARG;
    }
    let u = std::ptr::read_unaligned(url);
    let Some(scheme_s) = scheme_to_str(u.scheme) else {
        return WS_E_INVALID_FORMAT;
    };
    let host = read_ws_string(&u.host).unwrap_or_default();
    let port_str = read_ws_string(&u.port_as_string).unwrap_or_default();
    let path = read_ws_string(&u.path).unwrap_or_default();
    let query = read_ws_string(&u.query).unwrap_or_default();
    let frag = read_ws_string(&u.fragment).unwrap_or_default();

    let port = if !port_str.is_empty() {
        let Ok(p) = port_str.parse::<u16>() else {
            return WS_E_INVALID_FORMAT;
        };
        if u.port != 0 && u.port != p {
            return E_INVALIDARG;
        }
        p
    } else {
        u.port
    };

    let mut encoded = format!("{scheme_s}://");
    if host.starts_with('[') && host.ends_with(']') {
        encoded.push_str(&host);
    } else {
        encoded.push_str(&percent_encode_str(&host, ""));
    }
    if port != 0 && port != default_port_for_scheme(u.scheme) {
        encoded.push_str(&format!(":{port}"));
    }
    encoded.push_str(&percent_encode_str(&path, "/"));
    if !query.is_empty() {
        encoded.push('?');
        encoded.push_str(&percent_encode_str(&query, "/?"));
    }
    if !frag.is_empty() {
        encoded.push('#');
        encoded.push_str(&percent_encode_str(&frag, "/?"));
    }

    let zt = (flags & WS_URL_FLAGS_ZERO_TERMINATE) != 0;
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = r.heaps.get_mut(&(heap as usize)) else {
        return E_INVALIDARG;
    };
    let Some(ws_str) = alloc_ws_string_on_heap(h, &encoded, zt) else {
        return WS_E_QUOTA_EXCEEDED;
    };
    std::ptr::write_unaligned(out_string, ws_str);
    S_OK
}

pub unsafe extern "win64" fn WsCombineUrl(
    base_url: *const WsString,
    reference_url: *const WsString,
    flags: ULONG,
    heap: LPVOID,
    result_url: *mut WsString,
    _error: LPVOID,
) -> HRESULT {
    if base_url.is_null() || reference_url.is_null() || heap.is_null() || result_url.is_null() {
        return E_INVALIDARG;
    }
    let Some(base) = read_ws_string(base_url) else {
        return E_INVALIDARG;
    };
    let Some(ref_s) = read_ws_string(reference_url) else {
        return E_INVALIDARG;
    };
    let combined = if ref_s.contains("://") {
        ref_s
    } else if ref_s.starts_with('/') {
        let origin_end = base
            .find("://")
            .and_then(|s| base[s + 3..].find('/').map(|p| s + 3 + p))
            .unwrap_or(base.len());
        format!("{}{}", &base[..origin_end], ref_s)
    } else {
        let dir_end = base.rfind('/').map(|p| p + 1).unwrap_or(base.len());
        format!("{}{}", &base[..dir_end], ref_s)
    };
    let zt = (flags & WS_URL_FLAGS_ZERO_TERMINATE) != 0;
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = r.heaps.get_mut(&(heap as usize)) else {
        return E_INVALIDARG;
    };
    let Some(ws_str) = alloc_ws_string_on_heap(h, &combined, zt) else {
        return WS_E_QUOTA_EXCEEDED;
    };
    std::ptr::write_unaligned(result_url, ws_str);
    S_OK
}

// ---------------------------------------------------------------------------
// XML Buffer, Reader, and Writer API
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WsCreateXmlBuffer(
    heap: LPVOID,
    _properties: *const WsProperty,
    _property_count: ULONG,
    buffer: *mut LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if heap.is_null() || buffer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    if !r.heaps.contains_key(&(heap as usize)) {
        return E_INVALIDARG;
    }
    let h = alloc_handle();
    r.xml_buffers.insert(
        h,
        WsXmlBufferObj {
            heap_handle: heap as usize,
            bytes: Vec::new(),
        },
    );
    std::ptr::write_unaligned(buffer, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsCreateReader(
    properties: *const WsProperty,
    property_count: ULONG,
    reader: *mut LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || (property_count > 0 && properties.is_null()) {
        return E_INVALIDARG;
    }
    let mut obj = WsReaderObj::new();
    for i in 0..property_count as usize {
        let p = std::ptr::read_unaligned(properties.add(i));
        if p.value.is_null() {
            return E_INVALIDARG;
        }
        match p.id {
            WS_XML_READER_PROPERTY_MAX_DEPTH if p.value_size == 4 => {
                obj.max_depth = std::ptr::read_unaligned(p.value as *const u32);
            }
            WS_XML_READER_PROPERTY_ALLOW_FRAGMENT if p.value_size == 4 => {
                obj.allow_fragment = std::ptr::read_unaligned(p.value as *const BOOL);
            }
            _ => {}
        }
    }
    let h = alloc_handle();
    reg().lock().unwrap_or_else(|e| e.into_inner()).readers.insert(h, obj);
    std::ptr::write_unaligned(reader, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsFreeReader(reader: LPVOID) {
    if reader.is_null() {
        return;
    }
    reg()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .readers
        .remove(&(reader as usize));
}

pub unsafe extern "win64" fn WsSetInput(
    reader: LPVOID,
    encoding: *const WsXmlReaderTextEncoding,
    input: *const WsXmlReaderBufferInput,
    _properties: *const WsProperty,
    _property_count: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || encoding.is_null() || input.is_null() {
        return E_INVALIDARG;
    }
    let enc = std::ptr::read_unaligned(encoding);
    let inp = std::ptr::read_unaligned(input);
    if inp.input_type != 1 {
        return E_NOTIMPL;
    }
    let mut raw = Vec::new();
    if inp.encoded_data_size > 0 {
        if inp.encoded_data.is_null() {
            return E_INVALIDARG;
        }
        raw.resize(inp.encoded_data_size as usize, 0);
        std::ptr::copy_nonoverlapping(inp.encoded_data as *const u8, raw.as_mut_ptr(), raw.len());
    }
    let charset = if enc.encoding_type == 1 { enc.char_set } else { 1 };
    let Ok(text) = decode_xml_bytes(&raw, charset) else {
        return WS_E_INVALID_FORMAT;
    };
    let Ok(events) = parse_xml_events(&text) else {
        return WS_E_INVALID_FORMAT;
    };

    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    rdr.charset = if charset == 0 { 1 } else { charset };
    rdr.events = events;
    rdr.cursor = 0;
    rdr.in_attribute = None;
    rdr.read_char_offset = 0;
    rdr.bound_buffer = None;
    rdr.materialized = None;
    S_OK
}

pub unsafe extern "win64" fn WsSetInputToBuffer(
    reader: LPVOID,
    buffer: LPVOID,
    _properties: *const WsProperty,
    _property_count: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || buffer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(buf_bytes) = r.xml_buffers.get(&(buffer as usize)).map(|b| b.bytes.clone()) else {
        return E_INVALIDARG;
    };
    let Ok(text) = decode_xml_bytes(&buf_bytes, 0) else {
        return WS_E_INVALID_FORMAT;
    };
    let Ok(events) = parse_xml_events(&text) else {
        return WS_E_INVALID_FORMAT;
    };
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    rdr.events = events;
    rdr.cursor = 0;
    rdr.in_attribute = None;
    rdr.read_char_offset = 0;
    rdr.bound_buffer = Some(buffer as usize);
    rdr.materialized = None;
    S_OK
}

pub unsafe extern "win64" fn WsGetReaderProperty(
    reader: LPVOID,
    id: u32,
    value: LPVOID,
    value_size: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    match id {
        WS_XML_READER_PROPERTY_MAX_DEPTH if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut u32, rdr.max_depth);
            S_OK
        }
        WS_XML_READER_PROPERTY_ALLOW_FRAGMENT if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut BOOL, rdr.allow_fragment);
            S_OK
        }
        WS_XML_READER_PROPERTY_MAX_ATTRIBUTES if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut u32, 128u32);
            S_OK
        }
        WS_XML_READER_PROPERTY_CHARSET if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut u32, rdr.charset);
            S_OK
        }
        WS_XML_READER_PROPERTY_IN_ATTRIBUTE if value_size == 4 => {
            std::ptr::write_unaligned(
                value as *mut BOOL,
                if rdr.in_attribute.is_some() { TRUE } else { FALSE },
            );
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn WsGetReaderNode(
    reader: LPVOID,
    node: *mut *const WsXmlNode,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || node.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    let ptr = rdr.get_or_materialize();
    std::ptr::write_unaligned(node, ptr);
    S_OK
}

pub unsafe extern "win64" fn WsReadNode(reader: LPVOID, _error: LPVOID) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    rdr.in_attribute = None;
    rdr.read_char_offset = 0;
    if rdr.cursor + 1 < rdr.events.len() {
        rdr.cursor += 1;
        rdr.materialized = None;
    }
    S_OK
}

pub unsafe extern "win64" fn WsReadStartElement(reader: LPVOID, _error: LPVOID) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    if matches!(rdr.current_event(), XmlEvent::Bof) && rdr.cursor + 1 < rdr.events.len() {
        rdr.cursor += 1;
        rdr.materialized = None;
    }
    if !matches!(rdr.current_event(), XmlEvent::StartElement { .. }) {
        return WS_E_INVALID_FORMAT;
    }
    if rdr.cursor + 1 < rdr.events.len() {
        rdr.cursor += 1;
    }
    rdr.in_attribute = None;
    rdr.read_char_offset = 0;
    rdr.materialized = None;
    S_OK
}

pub unsafe extern "win64" fn WsReadEndElement(reader: LPVOID, _error: LPVOID) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    // Skip pure whitespace text nodes before checking EndElement
    while let XmlEvent::Text(s) = rdr.current_event() {
        if s.trim().is_empty() && rdr.cursor + 1 < rdr.events.len() {
            rdr.cursor += 1;
            rdr.materialized = None;
        } else {
            break;
        }
    }
    if !matches!(rdr.current_event(), XmlEvent::EndElement) {
        return WS_E_INVALID_FORMAT;
    }
    if rdr.cursor + 1 < rdr.events.len() {
        rdr.cursor += 1;
    }
    rdr.in_attribute = None;
    rdr.read_char_offset = 0;
    rdr.materialized = None;
    S_OK
}

pub unsafe extern "win64" fn WsReadToStartElement(
    reader: LPVOID,
    local_name: *const WsXmlString,
    ns: *const WsXmlString,
    found: *mut BOOL,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let want_name = read_ws_xml_string(local_name);
    let want_ns = read_ws_xml_string(ns);
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    if matches!(rdr.current_event(), XmlEvent::Bof) && rdr.cursor + 1 < rdr.events.len() {
        rdr.cursor += 1;
        rdr.materialized = None;
    }
    while let XmlEvent::Text(s) = rdr.current_event() {
        if s.trim().is_empty() && rdr.cursor + 1 < rdr.events.len() {
            rdr.cursor += 1;
            rdr.materialized = None;
        } else {
            break;
        }
    }
    let matched = match rdr.current_event() {
        XmlEvent::StartElement {
            local_name: el,
            ns: ens,
            ..
        } => {
            let ok_n = want_name.as_deref().is_none_or(|w| w == el);
            let ok_ns = want_ns.as_deref().is_none_or(|w| w == ens);
            ok_n && ok_ns
        }
        _ => false,
    };
    if !found.is_null() {
        std::ptr::write_unaligned(found, if matched { TRUE } else { FALSE });
        S_OK
    } else if matched {
        S_OK
    } else {
        WS_E_INVALID_FORMAT
    }
}

pub unsafe extern "win64" fn WsSkipNode(reader: LPVOID, _error: LPVOID) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    if matches!(rdr.current_event(), XmlEvent::StartElement { .. }) {
        let mut depth = 1usize;
        while depth > 0 && rdr.cursor + 1 < rdr.events.len() {
            rdr.cursor += 1;
            match rdr.current_event() {
                XmlEvent::StartElement { .. } => depth += 1,
                XmlEvent::EndElement => depth -= 1,
                _ => {}
            }
        }
    }
    if rdr.cursor + 1 < rdr.events.len() {
        rdr.cursor += 1;
    }
    rdr.in_attribute = None;
    rdr.read_char_offset = 0;
    rdr.materialized = None;
    S_OK
}

pub unsafe extern "win64" fn WsMoveReader(
    reader: LPVOID,
    move_to: u32,
    found: *mut BOOL,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    let mut ok = true;
    match move_to {
        WS_MOVE_TO_BOF => rdr.cursor = 0,
        WS_MOVE_TO_EOF => rdr.cursor = rdr.events.len().saturating_sub(1),
        WS_MOVE_TO_FIRST_NODE => rdr.cursor = 1.min(rdr.events.len().saturating_sub(1)),
        WS_MOVE_TO_ROOT_ELEMENT => {
            if let Some(pos) = rdr
                .events
                .iter()
                .position(|e| matches!(e, XmlEvent::StartElement { .. }))
            {
                rdr.cursor = pos;
            } else {
                ok = false;
            }
        }
        WS_MOVE_TO_NEXT_NODE | WS_MOVE_TO_CHILD_NODE => {
            if rdr.cursor + 1 < rdr.events.len() {
                rdr.cursor += 1;
            } else {
                ok = false;
            }
        }
        WS_MOVE_TO_PREVIOUS_NODE => {
            if rdr.cursor > 0 {
                rdr.cursor -= 1;
            } else {
                ok = false;
            }
        }
        WS_MOVE_TO_CHILD_ELEMENT | WS_MOVE_TO_NEXT_ELEMENT => {
            let mut idx = rdr.cursor + 1;
            ok = false;
            while idx < rdr.events.len() {
                if matches!(rdr.events[idx], XmlEvent::StartElement { .. }) {
                    rdr.cursor = idx;
                    ok = true;
                    break;
                }
                idx += 1;
            }
        }
        WS_MOVE_TO_END_ELEMENT => {
            let mut idx = rdr.cursor;
            ok = false;
            while idx < rdr.events.len() {
                if matches!(rdr.events[idx], XmlEvent::EndElement) {
                    rdr.cursor = idx;
                    ok = true;
                    break;
                }
                idx += 1;
            }
        }
        WS_MOVE_TO_PREVIOUS_ELEMENT | WS_MOVE_TO_PARENT_ELEMENT => {
            let mut idx = rdr.cursor;
            ok = false;
            while idx > 0 {
                idx -= 1;
                if matches!(rdr.events[idx], XmlEvent::StartElement { .. }) {
                    rdr.cursor = idx;
                    ok = true;
                    break;
                }
            }
        }
        _ => return E_INVALIDARG,
    }
    rdr.in_attribute = None;
    rdr.read_char_offset = 0;
    rdr.materialized = None;
    if !found.is_null() {
        std::ptr::write_unaligned(found, if ok { TRUE } else { FALSE });
        S_OK
    } else if ok {
        S_OK
    } else {
        WS_E_INVALID_FORMAT
    }
}

pub unsafe extern "win64" fn WsFindAttribute(
    reader: LPVOID,
    local_name: *const WsXmlString,
    ns: *const WsXmlString,
    required: BOOL,
    attribute_index: *mut ULONG,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || attribute_index.is_null() {
        return E_INVALIDARG;
    }
    let want_name = read_ws_xml_string(local_name);
    let want_ns = read_ws_xml_string(ns);
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    if let XmlEvent::StartElement { attrs, .. } = rdr.current_event() {
        for (i, a) in attrs.iter().enumerate() {
            if a.is_xmlns {
                continue;
            }
            let ok_n = want_name.as_deref().is_none_or(|w| w == a.local_name);
            let ok_ns = want_ns.as_deref().is_none_or(|w| w == a.ns);
            if ok_n && ok_ns {
                std::ptr::write_unaligned(attribute_index, i as ULONG);
                return S_OK;
            }
        }
    }
    if required != 0 {
        WS_E_INVALID_FORMAT
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn WsReadStartAttribute(
    reader: LPVOID,
    attribute_index: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    if let XmlEvent::StartElement { attrs, .. } = rdr.current_event() {
        if (attribute_index as usize) < attrs.len() {
            rdr.in_attribute = Some(attribute_index as usize);
            rdr.read_char_offset = 0;
            return S_OK;
        }
    }
    E_INVALIDARG
}

pub unsafe extern "win64" fn WsReadEndAttribute(reader: LPVOID, _error: LPVOID) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    rdr.in_attribute = None;
    rdr.read_char_offset = 0;
    S_OK
}

pub unsafe extern "win64" fn WsReadCharsUtf8(
    reader: LPVOID,
    bytes: *mut u8,
    max_byte_count: ULONG,
    actual_byte_count: *mut ULONG,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || actual_byte_count.is_null() || (max_byte_count > 0 && bytes.is_null()) {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    let Some(text) = rdr.current_text().map(|s| s.to_string()) else {
        std::ptr::write_unaligned(actual_byte_count, 0);
        return S_OK;
    };
    let rem = text.as_bytes().get(rdr.read_char_offset..).unwrap_or(&[]);
    let take = rem.len().min(max_byte_count as usize);
    if take > 0 {
        std::ptr::copy_nonoverlapping(rem.as_ptr(), bytes, take);
    }
    rdr.read_char_offset += take;
    if rdr.read_char_offset >= text.len() && rdr.in_attribute.is_none() && rdr.cursor + 1 < rdr.events.len() {
        rdr.cursor += 1;
        rdr.read_char_offset = 0;
        rdr.materialized = None;
    }
    std::ptr::write_unaligned(actual_byte_count, take as ULONG);
    S_OK
}

pub unsafe extern "win64" fn WsReadChars(
    reader: LPVOID,
    chars: *mut u16,
    max_char_count: ULONG,
    actual_char_count: *mut ULONG,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || actual_char_count.is_null() || (max_char_count > 0 && chars.is_null()) {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    let Some(text) = rdr.current_text().map(|s| s.to_string()) else {
        std::ptr::write_unaligned(actual_char_count, 0);
        return S_OK;
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let rem = units.get(rdr.read_char_offset..).unwrap_or(&[]);
    let take = rem.len().min(max_char_count as usize);
    for (i, &u) in rem[..take].iter().enumerate() {
        std::ptr::write_unaligned(chars.add(i), u);
    }
    rdr.read_char_offset += take;
    if rdr.read_char_offset >= units.len() && rdr.in_attribute.is_none() && rdr.cursor + 1 < rdr.events.len() {
        rdr.cursor += 1;
        rdr.read_char_offset = 0;
        rdr.materialized = None;
    }
    std::ptr::write_unaligned(actual_char_count, take as ULONG);
    S_OK
}

pub unsafe extern "win64" fn WsReadBytes(
    reader: LPVOID,
    bytes: *mut u8,
    max_byte_count: ULONG,
    actual_byte_count: *mut ULONG,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || actual_byte_count.is_null() || (max_byte_count > 0 && bytes.is_null()) {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    let Some(text) = rdr.current_text().map(|s| s.to_string()) else {
        std::ptr::write_unaligned(actual_byte_count, 0);
        return S_OK;
    };
    let Ok(decoded) = base64_decode(&text) else {
        return WS_E_INVALID_FORMAT;
    };
    let rem = decoded.get(rdr.read_char_offset..).unwrap_or(&[]);
    let take = rem.len().min(max_byte_count as usize);
    if take > 0 {
        std::ptr::copy_nonoverlapping(rem.as_ptr(), bytes, take);
    }
    rdr.read_char_offset += take;
    if rdr.read_char_offset >= decoded.len() && rdr.in_attribute.is_none() && rdr.cursor + 1 < rdr.events.len() {
        rdr.cursor += 1;
        rdr.read_char_offset = 0;
        rdr.materialized = None;
    }
    std::ptr::write_unaligned(actual_byte_count, take as ULONG);
    S_OK
}

pub unsafe extern "win64" fn WsReadValue(
    reader: LPVOID,
    value_type: u32,
    value: LPVOID,
    value_size: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    let Some(text) = rdr.current_text().map(|s| s.trim().to_string()) else {
        return WS_E_INVALID_FORMAT;
    };
    let res = match value_type {
        WS_BOOL_VALUE_TYPE if value_size == 4 => {
            let b = match text.as_str() {
                "true" | "1" => TRUE,
                "false" | "0" => FALSE,
                _ => return WS_E_INVALID_FORMAT,
            };
            std::ptr::write_unaligned(value as *mut BOOL, b);
            S_OK
        }
        WS_INT8_VALUE_TYPE if value_size == 1 => {
            let Ok(v) = text.parse::<i8>() else { return WS_E_INVALID_FORMAT };
            std::ptr::write_unaligned(value as *mut i8, v);
            S_OK
        }
        WS_INT16_VALUE_TYPE if value_size == 2 => {
            let Ok(v) = text.parse::<i16>() else { return WS_E_INVALID_FORMAT };
            std::ptr::write_unaligned(value as *mut i16, v);
            S_OK
        }
        WS_INT32_VALUE_TYPE if value_size == 4 => {
            let Ok(v) = text.parse::<i32>() else { return WS_E_INVALID_FORMAT };
            std::ptr::write_unaligned(value as *mut i32, v);
            S_OK
        }
        WS_INT64_VALUE_TYPE if value_size == 8 => {
            let Ok(v) = text.parse::<i64>() else { return WS_E_INVALID_FORMAT };
            std::ptr::write_unaligned(value as *mut i64, v);
            S_OK
        }
        WS_UINT8_VALUE_TYPE if value_size == 1 => {
            let Ok(v) = text.parse::<u8>() else { return WS_E_INVALID_FORMAT };
            std::ptr::write_unaligned(value as *mut u8, v);
            S_OK
        }
        WS_UINT16_VALUE_TYPE if value_size == 2 => {
            let Ok(v) = text.parse::<u16>() else { return WS_E_INVALID_FORMAT };
            std::ptr::write_unaligned(value as *mut u16, v);
            S_OK
        }
        WS_UINT32_VALUE_TYPE if value_size == 4 => {
            let Ok(v) = text.parse::<u32>() else { return WS_E_INVALID_FORMAT };
            std::ptr::write_unaligned(value as *mut u32, v);
            S_OK
        }
        WS_UINT64_VALUE_TYPE if value_size == 8 => {
            let Ok(v) = text.parse::<u64>() else { return WS_E_INVALID_FORMAT };
            std::ptr::write_unaligned(value as *mut u64, v);
            S_OK
        }
        WS_FLOAT_VALUE_TYPE if value_size == 4 => {
            let Ok(v) = text.parse::<f32>() else { return WS_E_INVALID_FORMAT };
            std::ptr::write_unaligned(value as *mut f32, v);
            S_OK
        }
        WS_DOUBLE_VALUE_TYPE if value_size == 8 => {
            let Ok(v) = text.parse::<f64>() else { return WS_E_INVALID_FORMAT };
            std::ptr::write_unaligned(value as *mut f64, v);
            S_OK
        }
        _ => E_INVALIDARG,
    };
    if res == S_OK && rdr.in_attribute.is_none() && rdr.cursor + 1 < rdr.events.len() {
        rdr.cursor += 1;
        rdr.materialized = None;
    }
    res
}

pub unsafe extern "win64" fn WsGetReaderPosition(
    reader: LPVOID,
    node_position: *mut WsXmlNodePosition,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || node_position.is_null() {
        return E_INVALIDARG;
    }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        node_position,
        WsXmlNodePosition {
            buffer: rdr.bound_buffer.unwrap_or(0) as LPVOID,
            node: rdr.cursor as LPVOID,
        },
    );
    S_OK
}

pub unsafe extern "win64" fn WsSetReaderPosition(
    reader: LPVOID,
    node_position: *const WsXmlNodePosition,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || node_position.is_null() {
        return E_INVALIDARG;
    }
    let pos = std::ptr::read_unaligned(node_position);
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    let idx = pos.node as usize;
    if idx >= rdr.events.len() {
        return E_INVALIDARG;
    }
    rdr.cursor = idx;
    rdr.in_attribute = None;
    rdr.read_char_offset = 0;
    rdr.materialized = None;
    S_OK
}

pub unsafe extern "win64" fn WsCreateWriter(
    properties: *const WsProperty,
    property_count: ULONG,
    writer: *mut LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || (property_count > 0 && properties.is_null()) {
        return E_INVALIDARG;
    }
    let mut obj = WsWriterObj::new();
    for i in 0..property_count as usize {
        let p = std::ptr::read_unaligned(properties.add(i));
        if p.value.is_null() {
            return E_INVALIDARG;
        }
        match p.id {
            WS_XML_WRITER_PROPERTY_MAX_DEPTH if p.value_size == 4 => {
                obj.max_depth = std::ptr::read_unaligned(p.value as *const u32);
            }
            WS_XML_WRITER_PROPERTY_ALLOW_FRAGMENT if p.value_size == 4 => {
                obj.allow_fragment = std::ptr::read_unaligned(p.value as *const BOOL);
            }
            WS_XML_WRITER_PROPERTY_WRITE_DECLARATION if p.value_size == 4 => {
                obj.write_declaration = std::ptr::read_unaligned(p.value as *const BOOL);
            }
            _ => {}
        }
    }
    let h = alloc_handle();
    reg().lock().unwrap_or_else(|e| e.into_inner()).writers.insert(h, obj);
    std::ptr::write_unaligned(writer, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsFreeWriter(writer: LPVOID) {
    if writer.is_null() {
        return;
    }
    reg()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .writers
        .remove(&(writer as usize));
}

pub unsafe extern "win64" fn WsSetOutput(
    writer: LPVOID,
    encoding: *const WsXmlReaderTextEncoding,
    output: *const u32,
    _properties: *const WsProperty,
    _property_count: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || encoding.is_null() || output.is_null() {
        return E_INVALIDARG;
    }
    let enc = std::ptr::read_unaligned(encoding);
    let out_type = std::ptr::read_unaligned(output);
    if out_type != 1 {
        return E_NOTIMPL;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.charset = if enc.encoding_type == 1 && enc.char_set != 0 {
        enc.char_set
    } else {
        1
    };
    w.output.clear();
    w.elem_stack.clear();
    w.in_attribute = None;
    w.in_cdata = false;
    w.bound_buffer = None;
    if w.write_declaration != 0 {
        w.output
            .extend_from_slice(b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    }
    S_OK
}

pub unsafe extern "win64" fn WsSetOutputToBuffer(
    writer: LPVOID,
    buffer: LPVOID,
    _properties: *const WsProperty,
    _property_count: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || buffer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    if !r.xml_buffers.contains_key(&(buffer as usize)) {
        return E_INVALIDARG;
    }
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.output.clear();
    w.elem_stack.clear();
    w.in_attribute = None;
    w.in_cdata = false;
    w.bound_buffer = Some(buffer as usize);
    S_OK
}

pub unsafe extern "win64" fn WsGetWriterProperty(
    writer: LPVOID,
    id: u32,
    value: LPVOID,
    value_size: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    match id {
        WS_XML_WRITER_PROPERTY_MAX_DEPTH if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut u32, w.max_depth);
            S_OK
        }
        WS_XML_WRITER_PROPERTY_ALLOW_FRAGMENT if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut BOOL, w.allow_fragment);
            S_OK
        }
        WS_XML_WRITER_PROPERTY_CHARSET if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut u32, w.charset);
            S_OK
        }
        WS_XML_WRITER_PROPERTY_IN_ATTRIBUTE if value_size == 4 => {
            std::ptr::write_unaligned(
                value as *mut BOOL,
                if w.in_attribute.is_some() { TRUE } else { FALSE },
            );
            S_OK
        }
        WS_XML_WRITER_PROPERTY_BYTES_WRITTEN if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut u32, w.output.len() as u32);
            S_OK
        }
        WS_XML_WRITER_PROPERTY_BYTES if (value_size as usize) == std::mem::size_of::<WsBytes>() => {
            let out = WsBytes {
                length: w.output.len() as ULONG,
                _pad: 0,
                bytes: if w.output.is_empty() {
                    std::ptr::null_mut()
                } else {
                    w.output.as_mut_ptr()
                },
            };
            std::ptr::write_unaligned(value as *mut WsBytes, out);
            S_OK
        }
        WS_XML_WRITER_PROPERTY_BUFFERS if (value_size as usize) == std::mem::size_of::<WsBuffers>() => {
            std::ptr::write_unaligned(
                w.out_bytes_view,
                WsBytes {
                    length: w.output.len() as ULONG,
                    _pad: 0,
                    bytes: if w.output.is_empty() {
                        std::ptr::null_mut()
                    } else {
                        w.output.as_mut_ptr()
                    },
                },
            );
            let out = WsBuffers {
                buffer_count: if w.output.is_empty() { 0 } else { 1 },
                _pad: 0,
                buffers: if w.output.is_empty() {
                    std::ptr::null_mut()
                } else {
                    w.out_bytes_view
                },
            };
            std::ptr::write_unaligned(value as *mut WsBuffers, out);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn WsWriteStartElement(
    writer: LPVOID,
    prefix: *const WsXmlString,
    local_name: *const WsXmlString,
    ns: *const WsXmlString,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || local_name.is_null() {
        return E_INVALIDARG;
    }
    let pfx = read_ws_xml_string(prefix).unwrap_or_default();
    let Some(loc) = read_ws_xml_string(local_name) else {
        return E_INVALIDARG;
    };
    let ns_s = read_ws_xml_string(ns).unwrap_or_default();
    if loc.is_empty() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.close_open_start_tag();
    let mut ns_map = w
        .elem_stack
        .last()
        .map(|e| e.ns_map.clone())
        .unwrap_or_default();
    let tag_name = if pfx.is_empty() {
        loc.clone()
    } else {
        format!("{pfx}:{loc}")
    };
    w.output.push(b'<');
    w.output.extend_from_slice(tag_name.as_bytes());
    if !ns_s.is_empty() && ns_map.get(&pfx).map(|v| v.as_str()) != Some(ns_s.as_str()) {
        if pfx.is_empty() {
            w.output.extend_from_slice(b" xmlns=\"");
        } else {
            w.output.extend_from_slice(b" xmlns:");
            w.output.extend_from_slice(pfx.as_bytes());
            w.output.extend_from_slice(b"=\"");
        }
        w.output
            .extend_from_slice(xml_escape_attr(&ns_s, '"').as_bytes());
        w.output.push(b'"');
        ns_map.insert(pfx, ns_s);
    }
    w.elem_stack.push(OpenElemState {
        tag_name,
        start_open: true,
        ns_map,
    });
    S_OK
}

pub unsafe extern "win64" fn WsWriteEndStartElement(writer: LPVOID, _error: LPVOID) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.close_open_start_tag();
    S_OK
}

pub unsafe extern "win64" fn WsWriteEndElement(writer: LPVOID, _error: LPVOID) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    let Some(top) = w.elem_stack.pop() else {
        return WS_E_INVALID_OPERATION;
    };
    if top.start_open {
        w.output.extend_from_slice(b"/>");
    } else {
        w.output.extend_from_slice(b"</");
        w.output.extend_from_slice(top.tag_name.as_bytes());
        w.output.push(b'>');
    }
    if w.elem_stack.is_empty() {
        if let Some(buf_h) = w.bound_buffer {
            let data = w.output.clone();
            if let Some(b) = r.xml_buffers.get_mut(&buf_h) {
                b.bytes = data;
            }
        }
    }
    S_OK
}

pub unsafe extern "win64" fn WsWriteStartAttribute(
    writer: LPVOID,
    prefix: *const WsXmlString,
    local_name: *const WsXmlString,
    _ns: *const WsXmlString,
    single_quote: BOOL,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || local_name.is_null() {
        return E_INVALIDARG;
    }
    let pfx = read_ws_xml_string(prefix).unwrap_or_default();
    let Some(loc) = read_ws_xml_string(local_name) else {
        return E_INVALIDARG;
    };
    let name = if pfx.is_empty() {
        loc
    } else {
        format!("{pfx}:{loc}")
    };
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    if w.elem_stack.last().is_none_or(|e| !e.start_open) {
        return WS_E_INVALID_OPERATION;
    }
    w.in_attribute = Some((name, single_quote != 0, String::new()));
    S_OK
}

pub unsafe extern "win64" fn WsWriteEndAttribute(writer: LPVOID, _error: LPVOID) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    let Some((name, single_quote, val)) = w.in_attribute.take() else {
        return WS_E_INVALID_OPERATION;
    };
    let q = if single_quote { '\'' } else { '"' };
    w.output.push(b' ');
    w.output.extend_from_slice(name.as_bytes());
    w.output.push(b'=');
    w.output.push(q as u8);
    w.output.extend_from_slice(xml_escape_attr(&val, q).as_bytes());
    w.output.push(q as u8);
    S_OK
}

pub unsafe extern "win64" fn WsWriteXmlnsAttribute(
    writer: LPVOID,
    prefix: *const WsXmlString,
    ns: *const WsXmlString,
    single_quote: BOOL,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || ns.is_null() {
        return E_INVALIDARG;
    }
    let pfx = read_ws_xml_string(prefix).unwrap_or_default();
    let Some(ns_s) = read_ws_xml_string(ns) else {
        return E_INVALIDARG;
    };
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    let Some(top) = w.elem_stack.last_mut() else {
        return WS_E_INVALID_OPERATION;
    };
    if !top.start_open {
        return WS_E_INVALID_OPERATION;
    }
    top.ns_map.insert(pfx.clone(), ns_s.clone());
    let q = if single_quote != 0 { '\'' } else { '"' };
    if pfx.is_empty() {
        w.output.extend_from_slice(b" xmlns=");
    } else {
        w.output.extend_from_slice(b" xmlns:");
        w.output.extend_from_slice(pfx.as_bytes());
        w.output.push(b'=');
    }
    w.output.push(q as u8);
    w.output.extend_from_slice(xml_escape_attr(&ns_s, q).as_bytes());
    w.output.push(q as u8);
    S_OK
}

pub unsafe extern "win64" fn WsWriteCharsUtf8(
    writer: LPVOID,
    bytes: *const u8,
    byte_count: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || (byte_count > 0 && bytes.is_null()) {
        return E_INVALIDARG;
    }
    let mut raw = vec![0u8; byte_count as usize];
    if !raw.is_empty() {
        std::ptr::copy_nonoverlapping(bytes, raw.as_mut_ptr(), raw.len());
    }
    let Ok(s) = std::str::from_utf8(&raw) else {
        return WS_E_INVALID_FORMAT;
    };
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.append_text(s);
    S_OK
}

pub unsafe extern "win64" fn WsWriteChars(
    writer: LPVOID,
    chars: *const u16,
    char_count: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || (char_count > 0 && chars.is_null()) {
        return E_INVALIDARG;
    }
    let units = crate::strings::read_wide_slice(chars, char_count as usize);
    let Ok(s) = String::from_utf16(&units) else {
        return WS_E_INVALID_FORMAT;
    };
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.append_text(&s);
    S_OK
}

pub unsafe extern "win64" fn WsWriteBytes(
    writer: LPVOID,
    bytes: *const u8,
    byte_count: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || (byte_count > 0 && bytes.is_null()) {
        return E_INVALIDARG;
    }
    let mut raw = vec![0u8; byte_count as usize];
    if !raw.is_empty() {
        std::ptr::copy_nonoverlapping(bytes, raw.as_mut_ptr(), raw.len());
    }
    let b64 = base64_encode(&raw);
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.append_text(&b64);
    S_OK
}

pub unsafe extern "win64" fn WsWriteStartCData(writer: LPVOID, _error: LPVOID) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.close_open_start_tag();
    w.output.extend_from_slice(b"<![CDATA[");
    w.in_cdata = true;
    S_OK
}

pub unsafe extern "win64" fn WsWriteEndCData(writer: LPVOID, _error: LPVOID) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.output.extend_from_slice(b"]]>");
    w.in_cdata = false;
    S_OK
}

pub unsafe extern "win64" fn WsWriteText(
    writer: LPVOID,
    text: *const u32,
    error: LPVOID,
) -> HRESULT {
    if writer.is_null() || text.is_null() {
        return E_INVALIDARG;
    }
    let ty = std::ptr::read_unaligned(text);
    let s = match ty {
        WS_XML_TEXT_TYPE_UTF8 => {
            let ut = std::ptr::read_unaligned(text as *const WsXmlUtf8Text);
            read_ws_xml_string(&ut.value).unwrap_or_default()
        }
        WS_XML_TEXT_TYPE_UTF16 => {
            let ptr = std::ptr::read_unaligned((text as *const u8).add(8) as *const *const u16);
            let byte_cnt = std::ptr::read_unaligned((text as *const u8).add(16) as *const u32) as usize;
            let units = crate::strings::read_wide_slice(ptr, byte_cnt / 2);
            String::from_utf16_lossy(&units)
        }
        WS_XML_TEXT_TYPE_BASE64 => {
            let ptr = std::ptr::read_unaligned((text as *const u8).add(8) as *const *const u8);
            let len = std::ptr::read_unaligned((text as *const u8).add(16) as *const u32) as usize;
            return WsWriteBytes(writer, ptr, len as ULONG, error);
        }
        WS_XML_TEXT_TYPE_BOOL => {
            let v = std::ptr::read_unaligned((text as *const u8).add(4) as *const BOOL);
            if v != 0 { "true".to_string() } else { "false".to_string() }
        }
        WS_XML_TEXT_TYPE_INT32 => {
            let v = std::ptr::read_unaligned((text as *const u8).add(4) as *const i32);
            v.to_string()
        }
        WS_XML_TEXT_TYPE_INT64 => {
            let v = std::ptr::read_unaligned((text as *const u8).add(8) as *const i64);
            v.to_string()
        }
        WS_XML_TEXT_TYPE_UINT64 => {
            let v = std::ptr::read_unaligned((text as *const u8).add(8) as *const u64);
            v.to_string()
        }
        WS_XML_TEXT_TYPE_FLOAT => {
            let v = std::ptr::read_unaligned((text as *const u8).add(4) as *const f32);
            v.to_string()
        }
        WS_XML_TEXT_TYPE_DOUBLE => {
            let v = std::ptr::read_unaligned((text as *const u8).add(8) as *const f64);
            v.to_string()
        }
        WS_XML_TEXT_TYPE_GUID => {
            let g = std::ptr::read_unaligned((text as *const u8).add(4) as *const Guid);
            format!(
                "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
            )
        }
        _ => return E_INVALIDARG,
    };
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.append_text(&s);
    S_OK
}

pub unsafe extern "win64" fn WsWriteValue(
    writer: LPVOID,
    value_type: u32,
    value: LPVOID,
    value_size: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let s = match value_type {
        WS_BOOL_VALUE_TYPE if value_size == 4 => {
            if std::ptr::read_unaligned(value as *const BOOL) != 0 {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        WS_INT8_VALUE_TYPE if value_size == 1 => std::ptr::read_unaligned(value as *const i8).to_string(),
        WS_INT16_VALUE_TYPE if value_size == 2 => std::ptr::read_unaligned(value as *const i16).to_string(),
        WS_INT32_VALUE_TYPE if value_size == 4 => std::ptr::read_unaligned(value as *const i32).to_string(),
        WS_INT64_VALUE_TYPE if value_size == 8 => std::ptr::read_unaligned(value as *const i64).to_string(),
        WS_UINT8_VALUE_TYPE if value_size == 1 => std::ptr::read_unaligned(value as *const u8).to_string(),
        WS_UINT16_VALUE_TYPE if value_size == 2 => std::ptr::read_unaligned(value as *const u16).to_string(),
        WS_UINT32_VALUE_TYPE if value_size == 4 => std::ptr::read_unaligned(value as *const u32).to_string(),
        WS_UINT64_VALUE_TYPE if value_size == 8 => std::ptr::read_unaligned(value as *const u64).to_string(),
        WS_FLOAT_VALUE_TYPE if value_size == 4 => std::ptr::read_unaligned(value as *const f32).to_string(),
        WS_DOUBLE_VALUE_TYPE if value_size == 8 => std::ptr::read_unaligned(value as *const f64).to_string(),
        WS_GUID_VALUE_TYPE if value_size == 16 => {
            let g = std::ptr::read_unaligned(value as *const Guid);
            format!(
                "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
            )
        }
        _ => return E_INVALIDARG,
    };
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.append_text(&s);
    S_OK
}

pub unsafe extern "win64" fn WsFlushWriter(
    writer: LPVOID,
    _min_size: ULONG,
    _async_context: LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.close_open_start_tag();
    if let Some(buf_h) = w.bound_buffer {
        let data = w.output.clone();
        if let Some(b) = r.xml_buffers.get_mut(&buf_h) {
            b.bytes = data;
        }
    }
    S_OK
}

pub unsafe extern "win64" fn WsWriteXmlBufferToBytes(
    _writer: LPVOID,
    xml_buffer: LPVOID,
    _encoding: LPVOID,
    _properties: LPVOID,
    _property_count: ULONG,
    heap: LPVOID,
    bytes: *mut LPVOID,
    byte_count: *mut ULONG,
    _error: LPVOID,
) -> HRESULT {
    if xml_buffer.is_null() || heap.is_null() || bytes.is_null() || byte_count.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(data) = r.xml_buffers.get(&(xml_buffer as usize)).map(|b| b.bytes.clone()) else {
        return E_INVALIDARG;
    };
    let Some(h) = r.heaps.get_mut(&(heap as usize)) else {
        return E_INVALIDARG;
    };
    let Some(mem) = h.alloc_mem(data.len()) else {
        return WS_E_QUOTA_EXCEEDED;
    };
    if !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), mem as *mut u8, data.len());
    }
    std::ptr::write_unaligned(bytes, mem);
    std::ptr::write_unaligned(byte_count, data.len() as ULONG);
    S_OK
}

pub unsafe extern "win64" fn WsReadXmlBufferFromBytes(
    _reader: LPVOID,
    _encoding: LPVOID,
    _properties: LPVOID,
    _property_count: ULONG,
    bytes: *const u8,
    byte_count: ULONG,
    heap: LPVOID,
    xml_buffer: *mut LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if heap.is_null() || xml_buffer.is_null() || (byte_count > 0 && bytes.is_null()) {
        return E_INVALIDARG;
    }
    let mut raw = vec![0u8; byte_count as usize];
    if !raw.is_empty() {
        std::ptr::copy_nonoverlapping(bytes, raw.as_mut_ptr(), raw.len());
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    if !r.heaps.contains_key(&(heap as usize)) {
        return E_INVALIDARG;
    }
    let h = alloc_handle();
    r.xml_buffers.insert(
        h,
        WsXmlBufferObj {
            heap_handle: heap as usize,
            bytes: raw,
        },
    );
    std::ptr::write_unaligned(xml_buffer, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsWriteXmlBuffer(
    writer: LPVOID,
    xml_buffer: LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || xml_buffer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(data) = r.xml_buffers.get(&(xml_buffer as usize)).map(|b| b.bytes.clone()) else {
        return E_INVALIDARG;
    };
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    w.close_open_start_tag();
    w.output.extend_from_slice(&data);
    S_OK
}

pub unsafe extern "win64" fn WsReadXmlBuffer(
    reader: LPVOID,
    heap: LPVOID,
    xml_buffer: *mut LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if reader.is_null() || heap.is_null() || xml_buffer.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    if !r.heaps.contains_key(&(heap as usize)) {
        return E_INVALIDARG;
    }
    let Some(rdr) = r.readers.get(&(reader as usize)) else {
        return E_INVALIDARG;
    };
    let serialized = serialize_events(&rdr.events);
    let h = alloc_handle();
    r.xml_buffers.insert(
        h,
        WsXmlBufferObj {
            heap_handle: heap as usize,
            bytes: serialized,
        },
    );
    std::ptr::write_unaligned(xml_buffer, h as LPVOID);
    S_OK
}

fn serialize_events(events: &[XmlEvent]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    for ev in events {
        match ev {
            XmlEvent::StartElement {
                prefix,
                local_name,
                attrs,
                ..
            } => {
                let tag = if prefix.is_empty() {
                    local_name.clone()
                } else {
                    format!("{prefix}:{local_name}")
                };
                out.push(b'<');
                out.extend_from_slice(tag.as_bytes());
                for a in attrs {
                    let q = if a.single_quote { '\'' } else { '"' };
                    if a.is_xmlns {
                        if a.prefix.is_empty() {
                            out.extend_from_slice(b" xmlns=");
                        } else {
                            out.extend_from_slice(b" xmlns:");
                            out.extend_from_slice(a.prefix.as_bytes());
                            out.push(b'=');
                        }
                    } else {
                        out.push(b' ');
                        if !a.prefix.is_empty() {
                            out.extend_from_slice(a.prefix.as_bytes());
                            out.push(b':');
                        }
                        out.extend_from_slice(a.local_name.as_bytes());
                        out.push(b'=');
                    }
                    out.push(q as u8);
                    out.extend_from_slice(xml_escape_attr(&a.value, q).as_bytes());
                    out.push(q as u8);
                }
                out.push(b'>');
                stack.push(tag);
            }
            XmlEvent::EndElement => {
                if let Some(tag) = stack.pop() {
                    out.extend_from_slice(b"</");
                    out.extend_from_slice(tag.as_bytes());
                    out.push(b'>');
                }
            }
            XmlEvent::Text(t) => out.extend_from_slice(xml_escape_text(t).as_bytes()),
            XmlEvent::Comment(c) => {
                out.extend_from_slice(b"<!--");
                out.extend_from_slice(c.as_bytes());
                out.extend_from_slice(b"-->");
            }
            _ => {}
        }
    }
    out
}

pub unsafe extern "win64" fn WsCopyNode(
    writer: LPVOID,
    reader: LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if writer.is_null() || reader.is_null() {
        return E_INVALIDARG;
    }
    let ev = {
        let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
        let Some(rdr) = r.readers.get_mut(&(reader as usize)) else {
            return E_INVALIDARG;
        };
        let e = rdr.current_event().clone();
        if rdr.cursor + 1 < rdr.events.len() {
            rdr.cursor += 1;
            rdr.materialized = None;
        }
        e
    };
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else {
        return E_INVALIDARG;
    };
    match ev {
        XmlEvent::StartElement {
            prefix,
            local_name,
            attrs,
            ..
        } => {
            w.close_open_start_tag();
            let tag = if prefix.is_empty() {
                local_name
            } else {
                format!("{prefix}:{local_name}")
            };
            w.output.push(b'<');
            w.output.extend_from_slice(tag.as_bytes());
            for a in &attrs {
                write_parsed_attr(&mut w.output, a);
            }
            w.elem_stack.push(OpenElemState {
                tag_name: tag,
                start_open: true,
                ns_map: HashMap::new(),
            });
        }
        XmlEvent::EndElement => {
            if let Some(top) = w.elem_stack.pop() {
                if top.start_open {
                    w.output.extend_from_slice(b"/>");
                } else {
                    w.output.extend_from_slice(b"</");
                    w.output.extend_from_slice(top.tag_name.as_bytes());
                    w.output.push(b'>');
                }
            }
        }
        XmlEvent::Text(t) => w.append_text(&t),
        XmlEvent::Comment(c) => {
            w.close_open_start_tag();
            w.output.extend_from_slice(b"<!--");
            w.output.extend_from_slice(c.as_bytes());
            w.output.extend_from_slice(b"-->");
        }
        _ => {}
    }
    S_OK
}

fn write_parsed_attr(out: &mut Vec<u8>, a: &ParsedAttr) {
    let q = if a.single_quote { '\'' } else { '"' };
    if a.is_xmlns {
        if a.prefix.is_empty() {
            out.extend_from_slice(b" xmlns=");
        } else {
            out.extend_from_slice(b" xmlns:");
            out.extend_from_slice(a.prefix.as_bytes());
            out.push(b'=');
        }
    } else {
        out.push(b' ');
        if !a.prefix.is_empty() {
            out.extend_from_slice(a.prefix.as_bytes());
            out.push(b':');
        }
        out.extend_from_slice(a.local_name.as_bytes());
        out.push(b'=');
    }
    out.push(q as u8);
    out.extend_from_slice(xml_escape_attr(&a.value, q).as_bytes());
    out.push(q as u8);
}

// ---------------------------------------------------------------------------
// XML String / Dictionary / Utility functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WsXmlStringEquals(
    s1: *const WsXmlString,
    s2: *const WsXmlString,
    _error: LPVOID,
) -> HRESULT {
    if s1.is_null() || s2.is_null() {
        return E_INVALIDARG;
    }
    let a = std::ptr::read_unaligned(s1);
    let b = std::ptr::read_unaligned(s2);
    if a.length != b.length {
        return S_FALSE;
    }
    if a.length == 0 {
        return S_OK;
    }
    if a.bytes.is_null() || b.bytes.is_null() {
        return E_INVALIDARG;
    }
    for i in 0..a.length as usize {
        if std::ptr::read_unaligned(a.bytes.add(i)) != std::ptr::read_unaligned(b.bytes.add(i)) {
            return S_FALSE;
        }
    }
    S_OK
}

pub unsafe extern "win64" fn WsGetDictionary(
    encoding: u32,
    dictionary: *mut *mut WsXmlDictionary,
    _error: LPVOID,
) -> HRESULT {
    if dictionary.is_null() {
        return E_INVALIDARG;
    }
    const WS_ENCODING_XML_BINARY_1: u32 = 0;
    const WS_ENCODING_XML_BINARY_SESSION_1: u32 = 1;
    if !matches!(encoding, WS_ENCODING_XML_BINARY_1 | WS_ENCODING_XML_BINARY_SESSION_1) {
        dictionary.write_unaligned(std::ptr::null_mut());
        return S_OK;
    }

    // WWS owns a single process-lifetime, immutable dictionary. Each WS_XML_STRING
    // must refer back to this exact dictionary, including the empty entry.
    static BINARY_DICTIONARY: OnceLock<usize> = OnceLock::new();
    let ptr = *BINARY_DICTIONARY.get_or_init(|| {
        let dict = Box::into_raw(Box::new(WsXmlDictionary {
            guid: crate::com::guid("f93578f8-5852-4eb7-a6fc-e72bb71db622"),
            strings: std::ptr::null_mut(),
            string_count: dictionary::STRINGS.len() as ULONG,
            is_const: TRUE,
        }));
        let entries: Box<[_]> = dictionary::STRINGS.iter().enumerate().map(|(id, s)| WsXmlString {
            length: s.len() as ULONG,
            _pad0: 0,
            bytes: s.as_ptr().cast_mut(),
            dictionary: dict.cast(),
            id: id as ULONG,
            _pad1: 0,
        }).collect();
        (*dict).strings = Box::leak(entries).as_mut_ptr();
        dict as usize
    });
    dictionary.write_unaligned(ptr as *mut WsXmlDictionary);
    S_OK
}

pub unsafe extern "win64" fn WsVerifyXmlNCName(
    ncname: *const WsXmlString,
    _error: LPVOID,
) -> HRESULT {
    let Some(s) = read_ws_xml_string(ncname) else {
        return E_INVALIDARG;
    };
    if is_valid_ncname(&s) {
        S_OK
    } else {
        WS_E_INVALID_FORMAT
    }
}

pub unsafe extern "win64" fn WsTrimXmlWhitespace(
    chars: *const u16,
    char_count: ULONG,
    trimmed_chars: *mut *const u16,
    trimmed_count: *mut ULONG,
    _error: LPVOID,
) -> HRESULT {
    if trimmed_chars.is_null() || trimmed_count.is_null() || (char_count > 0 && chars.is_null()) {
        return E_INVALIDARG;
    }
    let is_ws = |u: u16| matches!(u, 0x20 | 0x09 | 0x0A | 0x0D);
    let mut start = 0usize;
    let mut end = char_count as usize;
    while start < end && is_ws(std::ptr::read_unaligned(chars.add(start))) {
        start += 1;
    }
    while end > start && is_ws(std::ptr::read_unaligned(chars.add(end - 1))) {
        end -= 1;
    }
    std::ptr::write_unaligned(trimmed_chars, if chars.is_null() { std::ptr::null() } else { chars.add(start) });
    std::ptr::write_unaligned(trimmed_count, (end - start) as ULONG);
    S_OK
}

// ---------------------------------------------------------------------------
// Message / Channel / Listener / ServiceProxy lifecycle & properties
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WsCreateMessage(
    envelope_version: u32,
    addressing_version: u32,
    _properties: *const WsProperty,
    _property_count: ULONG,
    message: *mut LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if message.is_null() {
        return E_INVALIDARG;
    }
    let h = alloc_handle();
    reg().lock().unwrap_or_else(|e| e.into_inner()).messages.insert(
        h,
        WsMessageObj {
            state: WS_MESSAGE_STATE_EMPTY,
            envelope_version,
            addressing_version,
            props: HashMap::new(),
            headers: HashMap::new(),
            mapped_headers: HashMap::new(),
        },
    );
    std::ptr::write_unaligned(message, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsCreateMessageForChannel(
    channel: LPVOID,
    properties: *const WsProperty,
    property_count: ULONG,
    message: *mut LPVOID,
    error: LPVOID,
) -> HRESULT {
    if channel.is_null() {
        return E_INVALIDARG;
    }
    WsCreateMessage(2, 2, properties, property_count, message, error)
}

pub unsafe extern "win64" fn WsFreeMessage(message: LPVOID) {
    if !message.is_null() {
        reg().lock().unwrap_or_else(|e| e.into_inner()).messages.remove(&(message as usize));
    }
}

pub unsafe extern "win64" fn WsResetMessage(message: LPVOID, _error: LPVOID) -> HRESULT {
    if message.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = r.messages.get_mut(&(message as usize)) else {
        return E_INVALIDARG;
    };
    m.state = WS_MESSAGE_STATE_EMPTY;
    m.headers.clear();
    m.mapped_headers.clear();
    S_OK
}

pub unsafe extern "win64" fn WsInitializeMessage(
    message: LPVOID,
    _initialization: u32,
    _source_message: LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if message.is_null() {
        return E_INVALIDARG;
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = r.messages.get_mut(&(message as usize)) else {
        return E_INVALIDARG;
    };
    m.state = WS_MESSAGE_STATE_INITIALIZED;
    S_OK
}

pub unsafe extern "win64" fn WsGetMessageProperty(
    message: LPVOID,
    id: u32,
    value: LPVOID,
    value_size: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if message.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = r.messages.get(&(message as usize)) else {
        return E_INVALIDARG;
    };
    match id {
        0 if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut u32, m.state);
            S_OK
        }
        2 if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut u32, m.envelope_version);
            S_OK
        }
        3 if value_size == 4 => {
            std::ptr::write_unaligned(value as *mut u32, m.addressing_version);
            S_OK
        }
        _ => {
            if let Some(b) = m.props.get(&id) {
                if b.len() == value_size as usize {
                    std::ptr::copy_nonoverlapping(b.as_ptr(), value as *mut u8, b.len());
                    return S_OK;
                }
            }
            E_INVALIDARG
        }
    }
}

pub unsafe extern "win64" fn WsSetMessageProperty(
    message: LPVOID,
    id: u32,
    value: LPVOID,
    value_size: ULONG,
    _error: LPVOID,
) -> HRESULT {
    if message.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let mut b = vec![0u8; (value_size as usize).min(4096)];
    if !b.is_empty() {
        std::ptr::copy_nonoverlapping(value as *const u8, b.as_mut_ptr(), b.len());
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = r.messages.get_mut(&(message as usize)) else {
        return E_INVALIDARG;
    };
    m.props.insert(id, b);
    S_OK
}

pub unsafe extern "win64" fn WsCreateChannel(
    channel_type: u32,
    channel_binding: u32,
    _properties: *const WsProperty,
    _property_count: ULONG,
    _security_desc: LPVOID,
    channel: *mut LPVOID,
    _error: LPVOID,
) -> HRESULT {
    if channel.is_null() {
        return E_INVALIDARG;
    }
    let h = alloc_handle();
    reg().lock().unwrap_or_else(|e| e.into_inner()).channels.insert(
        h,
        WsChannelObj {
            state: WS_CHANNEL_STATE_CREATED,
            channel_type,
            binding: channel_binding,
            props: HashMap::new(),
        },
    );
    std::ptr::write_unaligned(channel, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsCreateChannelForListener(
    listener: LPVOID,
    properties: *const WsProperty,
    property_count: ULONG,
    channel: *mut LPVOID,
    error: LPVOID,
) -> HRESULT {
    if listener.is_null() {
        return E_INVALIDARG;
    }
    let (ct, b) = {
        let r = reg().lock().unwrap_or_else(|e| e.into_inner());
        let Some(l) = r.listeners.get(&(listener as usize)) else {
            return E_INVALIDARG;
        };
        (l.channel_type, l.binding)
    };
    WsCreateChannel(ct, b, properties, property_count, std::ptr::null_mut(), channel, error)
}

pub unsafe extern "win64" fn WsFreeChannel(channel: LPVOID) {
    if !channel.is_null() {
        reg().lock().unwrap_or_else(|e| e.into_inner()).channels.remove(&(channel as usize));
    }
}

pub unsafe extern "win64" fn WsResetChannel(channel: LPVOID, _error: LPVOID) -> HRESULT {
    if channel.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = r.channels.get_mut(&(channel as usize)) else { return E_INVALIDARG };
    c.state = WS_CHANNEL_STATE_CREATED;
    S_OK
}

pub unsafe extern "win64" fn WsOpenChannel(
    channel: LPVOID, endpoint: LPVOID, _async_ctx: LPVOID, _error: LPVOID,
) -> HRESULT {
    if channel.is_null() || endpoint.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = r.channels.get_mut(&(channel as usize)) else { return E_INVALIDARG };
    c.state = WS_CHANNEL_STATE_OPEN;
    S_OK
}

pub unsafe extern "win64" fn WsCloseChannel(channel: LPVOID, _async_ctx: LPVOID, _error: LPVOID) -> HRESULT {
    if channel.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = r.channels.get_mut(&(channel as usize)) else { return E_INVALIDARG };
    c.state = WS_CHANNEL_STATE_CLOSED;
    S_OK
}

pub unsafe extern "win64" fn WsAbortChannel(channel: LPVOID, _error: LPVOID) -> HRESULT {
    if channel.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = r.channels.get_mut(&(channel as usize)) else { return E_INVALIDARG };
    c.state = WS_CHANNEL_STATE_FAULTED;
    S_OK
}

pub unsafe extern "win64" fn WsGetChannelProperty(
    channel: LPVOID, id: u32, value: LPVOID, value_size: ULONG, _error: LPVOID,
) -> HRESULT {
    if channel.is_null() || value.is_null() { return E_INVALIDARG; }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = r.channels.get(&(channel as usize)) else { return E_INVALIDARG };
    match id {
        8 if value_size == 4 => { std::ptr::write_unaligned(value as *mut u32, c.state); S_OK }
        34 if value_size == 4 => { std::ptr::write_unaligned(value as *mut u32, c.channel_type); S_OK }
        _ => {
            if let Some(b) = c.props.get(&id) {
                if b.len() == value_size as usize {
                    std::ptr::copy_nonoverlapping(b.as_ptr(), value as *mut u8, b.len());
                    return S_OK;
                }
            }
            E_INVALIDARG
        }
    }
}

pub unsafe extern "win64" fn WsSetChannelProperty(
    channel: LPVOID, id: u32, value: LPVOID, value_size: ULONG, _error: LPVOID,
) -> HRESULT {
    if channel.is_null() || value.is_null() { return E_INVALIDARG; }
    let mut b = vec![0u8; (value_size as usize).min(4096)];
    if !b.is_empty() {
        std::ptr::copy_nonoverlapping(value as *const u8, b.as_mut_ptr(), b.len());
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = r.channels.get_mut(&(channel as usize)) else { return E_INVALIDARG };
    c.props.insert(id, b);
    S_OK
}

pub unsafe extern "win64" fn WsCreateListener(
    channel_type: u32, channel_binding: u32, _props: LPVOID, _cnt: ULONG, _sec: LPVOID,
    listener: *mut LPVOID, _error: LPVOID,
) -> HRESULT {
    if listener.is_null() { return E_INVALIDARG; }
    let h = alloc_handle();
    reg().lock().unwrap_or_else(|e| e.into_inner()).listeners.insert(
        h,
        WsListenerObj {
            state: 0,
            channel_type,
            binding: channel_binding,
            props: HashMap::new(),
        },
    );
    std::ptr::write_unaligned(listener, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsFreeListener(listener: LPVOID) {
    if !listener.is_null() {
        reg().lock().unwrap_or_else(|e| e.into_inner()).listeners.remove(&(listener as usize));
    }
}

pub unsafe extern "win64" fn WsResetListener(listener: LPVOID, _error: LPVOID) -> HRESULT {
    if listener.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(l) = r.listeners.get_mut(&(listener as usize)) else { return E_INVALIDARG };
    l.state = 0;
    S_OK
}

pub unsafe extern "win64" fn WsOpenListener(
    listener: LPVOID, url: *const WsString, _async_ctx: LPVOID, _error: LPVOID,
) -> HRESULT {
    if listener.is_null() || url.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(l) = r.listeners.get_mut(&(listener as usize)) else { return E_INVALIDARG };
    l.state = 2; // OPEN
    S_OK
}

pub unsafe extern "win64" fn WsCloseListener(listener: LPVOID, _async_ctx: LPVOID, _error: LPVOID) -> HRESULT {
    if listener.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(l) = r.listeners.get_mut(&(listener as usize)) else { return E_INVALIDARG };
    l.state = 5; // CLOSED
    S_OK
}

pub unsafe extern "win64" fn WsAbortListener(listener: LPVOID, _error: LPVOID) -> HRESULT {
    if listener.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(l) = r.listeners.get_mut(&(listener as usize)) else { return E_INVALIDARG };
    l.state = 3; // FAULTED
    S_OK
}

pub unsafe extern "win64" fn WsGetListenerProperty(
    listener: LPVOID, id: u32, value: LPVOID, value_size: ULONG, _error: LPVOID,
) -> HRESULT {
    if listener.is_null() || value.is_null() { return E_INVALIDARG; }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(l) = r.listeners.get(&(listener as usize)) else { return E_INVALIDARG };
    match id {
        2 if value_size == 4 => { std::ptr::write_unaligned(value as *mut u32, l.state); S_OK }
        4 if value_size == 4 => { std::ptr::write_unaligned(value as *mut u32, l.channel_type); S_OK }
        5 if value_size == 4 => { std::ptr::write_unaligned(value as *mut u32, l.binding); S_OK }
        _ => {
            if let Some(b) = l.props.get(&id) {
                if b.len() == value_size as usize {
                    std::ptr::copy_nonoverlapping(b.as_ptr(), value as *mut u8, b.len());
                    return S_OK;
                }
            }
            E_INVALIDARG
        }
    }
}

pub unsafe extern "win64" fn WsSetListenerProperty(
    listener: LPVOID, id: u32, value: LPVOID, value_size: ULONG, _error: LPVOID,
) -> HRESULT {
    if listener.is_null() || value.is_null() { return E_INVALIDARG; }
    let mut b = vec![0u8; (value_size as usize).min(4096)];
    if !b.is_empty() {
        std::ptr::copy_nonoverlapping(value as *const u8, b.as_mut_ptr(), b.len());
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(l) = r.listeners.get_mut(&(listener as usize)) else { return E_INVALIDARG };
    l.props.insert(id, b);
    S_OK
}

pub unsafe extern "win64" fn WsCreateServiceProxy(
    _ct: u32, _cb: u32, _sec: LPVOID, _pp: LPVOID, _pc: ULONG, _cp: LPVOID, _cc: ULONG,
    proxy: *mut LPVOID, _error: LPVOID,
) -> HRESULT {
    if proxy.is_null() { return E_INVALIDARG; }
    let h = alloc_handle();
    reg().lock().unwrap_or_else(|e| e.into_inner()).proxies.insert(
        h,
        WsProxyObj { state: 0, props: HashMap::new() },
    );
    std::ptr::write_unaligned(proxy, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsCreateServiceProxyFromTemplate(
    _ct: u32, _pp: LPVOID, _pc: ULONG, _bt: u32, _tv: LPVOID, _ts: ULONG, _td: LPVOID, _tds: ULONG,
    proxy: *mut LPVOID, _error: LPVOID,
) -> HRESULT {
    if proxy.is_null() { return E_INVALIDARG; }
    let h = alloc_handle();
    reg().lock().unwrap_or_else(|e| e.into_inner()).proxies.insert(
        h,
        WsProxyObj { state: 0, props: HashMap::new() },
    );
    std::ptr::write_unaligned(proxy, h as LPVOID);
    S_OK
}

pub unsafe extern "win64" fn WsFreeServiceProxy(proxy: LPVOID) {
    if !proxy.is_null() {
        reg().lock().unwrap_or_else(|e| e.into_inner()).proxies.remove(&(proxy as usize));
    }
}

pub unsafe extern "win64" fn WsResetServiceProxy(proxy: LPVOID, _error: LPVOID) -> HRESULT {
    if proxy.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = r.proxies.get_mut(&(proxy as usize)) else { return E_INVALIDARG };
    p.state = 0;
    S_OK
}

pub unsafe extern "win64" fn WsOpenServiceProxy(
    proxy: LPVOID, _endpoint: LPVOID, _async_ctx: LPVOID, _error: LPVOID,
) -> HRESULT {
    if proxy.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = r.proxies.get_mut(&(proxy as usize)) else { return E_INVALIDARG };
    p.state = 2; // OPEN
    S_OK
}

pub unsafe extern "win64" fn WsCloseServiceProxy(proxy: LPVOID, _async_ctx: LPVOID, _error: LPVOID) -> HRESULT {
    if proxy.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = r.proxies.get_mut(&(proxy as usize)) else { return E_INVALIDARG };
    p.state = 4; // CLOSED
    S_OK
}

pub unsafe extern "win64" fn WsAbortServiceProxy(proxy: LPVOID, _error: LPVOID) -> HRESULT {
    if proxy.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = r.proxies.get_mut(&(proxy as usize)) else { return E_INVALIDARG };
    p.state = 5; // FAULTED
    S_OK
}

pub unsafe extern "win64" fn WsGetServiceProxyProperty(
    proxy: LPVOID, id: u32, value: LPVOID, value_size: ULONG, _error: LPVOID,
) -> HRESULT {
    if proxy.is_null() || value.is_null() { return E_INVALIDARG; }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = r.proxies.get(&(proxy as usize)) else { return E_INVALIDARG };
    if id == 3 && value_size == 4 {
        std::ptr::write_unaligned(value as *mut u32, p.state);
        return S_OK;
    }
    if let Some(b) = p.props.get(&id) {
        if b.len() == value_size as usize {
            std::ptr::copy_nonoverlapping(b.as_ptr(), value as *mut u8, b.len());
            return S_OK;
        }
    }
    E_INVALIDARG
}

// ---------------------------------------------------------------------------
// Remaining webservices.spec exports (complete 193-symbol surface)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WsAbandonCall(_a: LPVOID, _b: ULONG, _c: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsAbandonMessage(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsAbortServiceHost(_a: LPVOID, _b: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsAcceptChannel(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsAddCustomHeader(_a: LPVOID, _b: LPVOID, _c: u32, _d: LPVOID, _e: ULONG, _f: ULONG, _g: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsAddMappedHeader(msg: LPVOID, name: *const WsXmlString, _ty: u32, _opt: u32, val: LPVOID, val_sz: ULONG, _err: LPVOID) -> HRESULT {
    if msg.is_null() || name.is_null() { return E_INVALIDARG; }
    let Some(nm) = read_ws_xml_string(name) else { return E_INVALIDARG };
    let mut b = vec![0u8; (val_sz as usize).min(65536)];
    if !b.is_empty() && !val.is_null() {
        std::ptr::copy_nonoverlapping(val as *const u8, b.as_mut_ptr(), b.len());
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = r.messages.get_mut(&(msg as usize)) else { return E_INVALIDARG };
    m.mapped_headers.insert(nm, b);
    S_OK
}
pub unsafe extern "win64" fn WsAddressMessage(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsAsyncExecute(_a: LPVOID, _b: LPVOID, _c: u32, _d: LPVOID, _e: LPVOID, _f: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsCall(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID, _e: LPVOID, _f: ULONG, _g: LPVOID, _h: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsCheckMustUnderstandHeaders(_a: LPVOID, _b: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsCloseServiceHost(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsCreateMetadata(_a: LPVOID, _b: ULONG, _c: *mut LPVOID, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsCreateServiceEndpointFromTemplate(_a: u32, _b: LPVOID, _c: ULONG, _d: LPVOID, _e: LPVOID, _f: LPVOID, _g: ULONG, _h: LPVOID, _i: ULONG, _j: LPVOID, _k: LPVOID, _l: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsCreateServiceHost(_a: LPVOID, _b: u16, _c: LPVOID, _d: ULONG, _e: *mut LPVOID, _f: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsCreateXmlSecurityToken(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: ULONG, _e: *mut LPVOID, _f: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsEndReaderCanonicalization(_a: LPVOID, _b: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsEndWriterCanonicalization(_a: LPVOID, _b: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsFillBody(_a: LPVOID, _b: ULONG, _c: LPVOID, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsFillReader(reader: LPVOID, _min_size: ULONG, _async_ctx: LPVOID, _error: LPVOID) -> HRESULT {
    if reader.is_null() {
        return E_INVALIDARG;
    }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    if !r.readers.contains_key(&(reader as usize)) {
        return E_INVALIDARG;
    }
    // Buffer-backed readers already hold the entire document in memory.
    S_OK
}
pub unsafe extern "win64" fn WsFlushBody(_a: LPVOID, _b: ULONG, _c: LPVOID, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsFreeMetadata(_a: LPVOID) {}
pub unsafe extern "win64" fn WsFreeSecurityToken(_a: LPVOID) {}
pub unsafe extern "win64" fn WsFreeServiceHost(_a: LPVOID) {}
pub unsafe extern "win64" fn WsGetCustomHeader(_a: LPVOID, _b: LPVOID, _c: u32, _d: ULONG, _e: u32, _f: LPVOID, _g: LPVOID, _h: ULONG, _i: *mut ULONG, _j: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsGetHeader(msg: LPVOID, hdr_type: u32, _ty: u32, _opt: u32, _heap: LPVOID, val: LPVOID, val_sz: ULONG, _err: LPVOID) -> HRESULT {
    if msg.is_null() || val.is_null() { return E_INVALIDARG; }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = r.messages.get(&(msg as usize)) else { return E_INVALIDARG };
    let Some(b) = m.headers.get(&hdr_type) else { return WS_E_INVALID_FORMAT };
    if b.len() > val_sz as usize { return E_OUTOFMEMORY; }
    if !b.is_empty() {
        std::ptr::copy_nonoverlapping(b.as_ptr(), val as *mut u8, b.len());
    }
    S_OK
}
pub unsafe extern "win64" fn WsGetHeaderAttributes(_a: LPVOID, _b: LPVOID, _c: *mut ULONG, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetMappedHeader(msg: LPVOID, name: *const WsXmlString, _rep: u32, _idx: ULONG, _ty: u32, _opt: u32, _heap: LPVOID, val: LPVOID, val_sz: ULONG, _err: LPVOID) -> HRESULT {
    if msg.is_null() || name.is_null() || val.is_null() { return E_INVALIDARG; }
    let Some(nm) = read_ws_xml_string(name) else { return E_INVALIDARG };
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = r.messages.get(&(msg as usize)) else { return E_INVALIDARG };
    let Some(b) = m.mapped_headers.get(&nm) else { return WS_E_INVALID_FORMAT };
    if b.len() > val_sz as usize { return E_OUTOFMEMORY; }
    if !b.is_empty() {
        std::ptr::copy_nonoverlapping(b.as_ptr(), val as *mut u8, b.len());
    }
    S_OK
}
pub unsafe extern "win64" fn WsGetMetadataEndpoints(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetMetadataProperty(_a: LPVOID, _b: u32, _c: LPVOID, _d: ULONG, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetMissingMetadataDocumentAddress(_a: LPVOID, _b: *mut LPVOID, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetNamespaceFromPrefix(_a: LPVOID, _b: LPVOID, _c: BOOL, _d: *mut LPVOID, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetOperationContextProperty(_a: LPVOID, _b: u32, _c: LPVOID, _d: ULONG, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetPolicyAlternativeCount(_a: LPVOID, _b: *mut ULONG, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetPolicyProperty(_a: LPVOID, _b: u32, _c: LPVOID, _d: ULONG, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetPrefixFromNamespace(_a: LPVOID, _b: LPVOID, _c: BOOL, _d: *mut LPVOID, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetSecurityContextProperty(_a: LPVOID, _b: u32, _c: LPVOID, _d: ULONG, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetSecurityTokenProperty(_a: LPVOID, _b: u32, _c: LPVOID, _d: ULONG, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetServiceHostProperty(_a: LPVOID, _b: u32, _c: LPVOID, _d: ULONG, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsGetWriterPosition(writer: LPVOID, pos: *mut WsXmlNodePosition, _err: LPVOID) -> HRESULT {
    if writer.is_null() || pos.is_null() { return E_INVALIDARG; }
    let r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get(&(writer as usize)) else { return E_INVALIDARG };
    std::ptr::write_unaligned(pos, WsXmlNodePosition { buffer: w.bound_buffer.unwrap_or(0) as LPVOID, node: w.output.len() as LPVOID });
    S_OK
}
pub unsafe extern "win64" fn WsSetWriterPosition(writer: LPVOID, pos: *const WsXmlNodePosition, _err: LPVOID) -> HRESULT {
    if writer.is_null() || pos.is_null() { return E_INVALIDARG; }
    let p = std::ptr::read_unaligned(pos);
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else { return E_INVALIDARG };
    if (p.node as usize) <= w.output.len() {
        w.output.truncate(p.node as usize);
        return S_OK;
    }
    E_INVALIDARG
}
pub unsafe extern "win64" fn WsGetXmlAttribute(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: *mut LPVOID, _e: *mut ULONG, _f: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsMarkHeaderAsUnderstood(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsMatchPolicyAlternative(_a: LPVOID, _b: ULONG, _c: LPVOID, _d: BOOL, _e: LPVOID, _f: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsMoveWriter(_a: LPVOID, _b: u32, found: *mut BOOL, _d: LPVOID) -> HRESULT {
    if !found.is_null() { std::ptr::write_unaligned(found, FALSE); }
    E_NOTIMPL
}
pub unsafe extern "win64" fn WsOpenServiceHost(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsPullBytes(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsPushBytes(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReadArray(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: u32, _e: LPVOID, _f: ULONG, _g: ULONG, _h: ULONG, _i: *mut ULONG, _j: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReadAttribute(_a: LPVOID, _b: LPVOID, _c: u32, _d: LPVOID, _e: LPVOID, _f: ULONG, _g: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReadBody(_a: LPVOID, _b: LPVOID, _c: u32, _d: LPVOID, _e: LPVOID, _f: ULONG, _g: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReadElement(_a: LPVOID, _b: LPVOID, _c: u32, _d: LPVOID, _e: LPVOID, _f: ULONG, _g: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReadEndpointAddressExtension(_a: LPVOID, _b: LPVOID, _c: u32, _d: u32, _e: LPVOID, _f: LPVOID, _g: ULONG, _h: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReadEnvelopeEnd(_a: LPVOID, _b: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReadEnvelopeStart(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReadMessageEnd(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsReadMessageStart(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsReadMetadata(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReadQualifiedName(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID, _e: LPVOID, _f: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReadType(_a: LPVOID, _b: u32, _c: u32, _d: LPVOID, _e: u32, _f: LPVOID, _g: LPVOID, _h: ULONG, _i: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsReceiveMessage(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: ULONG, _e: u32, _f: u32, _g: LPVOID, _h: LPVOID, _i: ULONG, _j: *mut ULONG, _k: LPVOID, _l: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsRegisterOperationForCancel(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsRemoveCustomHeader(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsRemoveHeader(msg: LPVOID, hdr_type: u32, _err: LPVOID) -> HRESULT {
    if msg.is_null() { return E_INVALIDARG; }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = r.messages.get_mut(&(msg as usize)) else { return E_INVALIDARG };
    m.headers.remove(&hdr_type);
    S_OK
}
pub unsafe extern "win64" fn WsRemoveMappedHeader(msg: LPVOID, name: *const WsXmlString, _err: LPVOID) -> HRESULT {
    if msg.is_null() || name.is_null() { return E_INVALIDARG; }
    let Some(nm) = read_ws_xml_string(name) else { return E_INVALIDARG };
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = r.messages.get_mut(&(msg as usize)) else { return E_INVALIDARG };
    m.mapped_headers.remove(&nm);
    S_OK
}
pub unsafe extern "win64" fn WsRemoveNode(_a: LPVOID, _b: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsRequestReply(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: u32, _e: LPVOID, _f: ULONG, _g: LPVOID, _h: LPVOID, _i: u32, _j: LPVOID, _k: LPVOID, _l: ULONG, _m: LPVOID, _n: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsRequestSecurityToken(_a: LPVOID, _b: LPVOID, _c: ULONG, _d: *mut LPVOID, _e: LPVOID, _f: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsResetMetadata(_a: LPVOID, _b: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsResetServiceHost(_a: LPVOID, _b: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsRevokeSecurityContext(_a: LPVOID, _b: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsSendFaultMessageForError(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: HRESULT, _e: u32, _f: LPVOID, _g: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsSendMessage(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: u32, _e: LPVOID, _f: ULONG, _g: LPVOID, _h: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsSendReplyMessage(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: u32, _e: LPVOID, _f: ULONG, _g: LPVOID, _h: LPVOID, _i: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsSetHeader(msg: LPVOID, hdr_type: u32, _ty: u32, _opt: u32, val: LPVOID, val_sz: ULONG, _err: LPVOID) -> HRESULT {
    if msg.is_null() { return E_INVALIDARG; }
    let mut b = vec![0u8; (val_sz as usize).min(65536)];
    if !b.is_empty() && !val.is_null() {
        std::ptr::copy_nonoverlapping(val as *const u8, b.as_mut_ptr(), b.len());
    }
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = r.messages.get_mut(&(msg as usize)) else { return E_INVALIDARG };
    m.headers.insert(hdr_type, b);
    S_OK
}
pub unsafe extern "win64" fn WsShutdownSessionChannel(channel: LPVOID, _async_ctx: LPVOID, _err: LPVOID) -> HRESULT {
    WsCloseChannel(channel, std::ptr::null_mut(), std::ptr::null_mut())
}
pub unsafe extern "win64" fn WsStartReaderCanonicalization(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID, _e: ULONG, _f: LPVOID, _g: ULONG, _h: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsStartWriterCanonicalization(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID, _e: ULONG, _f: LPVOID, _g: ULONG, _h: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsWriteArray(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: u32, _e: LPVOID, _f: ULONG, _g: ULONG, _h: ULONG, _i: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsWriteAttribute(_a: LPVOID, _b: LPVOID, _c: u32, _d: LPVOID, _e: ULONG, _f: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsWriteBody(_a: LPVOID, _b: LPVOID, _c: u32, _d: LPVOID, _e: ULONG, _f: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsWriteElement(_a: LPVOID, _b: LPVOID, _c: u32, _d: LPVOID, _e: ULONG, _f: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsWriteEnvelopeEnd(_a: LPVOID, _b: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsWriteEnvelopeStart(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID, _e: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn WsWriteMessageEnd(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsWriteMessageStart(_a: LPVOID, _b: LPVOID, _c: LPVOID, _d: LPVOID) -> HRESULT { WS_E_NOT_SUPPORTED }
pub unsafe extern "win64" fn WsWriteNode(writer: LPVOID, node: *const WsXmlNode, error: LPVOID) -> HRESULT {
    if writer.is_null() || node.is_null() { return E_INVALIDARG; }
    let ty = std::ptr::read_unaligned(node).node_type;
    match ty {
        WS_XML_NODE_TYPE_ELEMENT => {
            let en = std::ptr::read_unaligned(node as *const WsXmlElementNode);
            WsWriteStartElement(writer, en.prefix, en.local_name, en.ns, error)
        }
        WS_XML_NODE_TYPE_END_ELEMENT => WsWriteEndElement(writer, error),
        WS_XML_NODE_TYPE_TEXT => {
            let tn = std::ptr::read_unaligned(node as *const WsXmlTextNode);
            WsWriteText(writer, tn.text as *const u32, error)
        }
        WS_XML_NODE_TYPE_CDATA => WsWriteStartCData(writer, error),
        WS_XML_NODE_TYPE_END_CDATA => WsWriteEndCData(writer, error),
        _ => S_OK,
    }
}
pub unsafe extern "win64" fn WsWriteQualifiedName(
    writer: LPVOID, prefix: *const WsXmlString, local_name: *const WsXmlString, _ns: *const WsXmlString, _err: LPVOID,
) -> HRESULT {
    if writer.is_null() || local_name.is_null() { return E_INVALIDARG; }
    let pfx = read_ws_xml_string(prefix).unwrap_or_default();
    let Some(loc) = read_ws_xml_string(local_name) else { return E_INVALIDARG };
    let qn = if pfx.is_empty() { loc } else { format!("{pfx}:{loc}") };
    let mut r = reg().lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = r.writers.get_mut(&(writer as usize)) else { return E_INVALIDARG };
    w.append_text(&qn);
    S_OK
}
pub unsafe extern "win64" fn WsWriteType(_a: LPVOID, _b: u32, _c: u32, _d: LPVOID, _e: u32, _f: LPVOID, _g: ULONG, _h: LPVOID) -> HRESULT { E_NOTIMPL }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_dictionary_has_stable_wire_ids_and_back_pointers() {
        unsafe {
            let mut slot = [0xa5u8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut WsXmlDictionary>();
            let null = std::ptr::null_mut();
            assert_eq!(WsGetDictionary(0, std::ptr::null_mut(), null), E_INVALIDARG);
            assert_eq!(WsGetDictionary(0, out, null), S_OK);
            let address = out.read_unaligned();
            assert!(!address.is_null());
            let dict = address.read_unaligned();
            assert_eq!(dict.guid, crate::com::guid("f93578f8-5852-4eb7-a6fc-e72bb71db622"));
            assert_eq!((dict.is_const, dict.string_count), (TRUE, 488));
            for (id, text) in dictionary::STRINGS.iter().enumerate() {
                let ptr = dict.strings.add(id);
                let entry = ptr.read_unaligned();
                assert_eq!(entry.id, id as u32);
                assert_eq!(entry.dictionary, address.cast());
                assert_eq!(read_ws_xml_string(ptr).as_deref(), Some(*text));
            }
            assert_eq!(read_ws_xml_string(dict.strings).as_deref(), Some("mustUnderstand"));
            assert_eq!(read_ws_xml_string(dict.strings.add(487)).as_deref(), Some("urn:oasis:names:tc:SAML:1.0:cm:bearer"));
            assert_eq!(WsGetDictionary(1, out, null), S_OK);
            assert_eq!(out.read_unaligned(), address);
            assert_eq!(WsGetDictionary(2, out, null), S_OK);
            assert!(out.read_unaligned().is_null());
            assert_eq!((slot[0], slot[9]), (0xa5, 0xa5));
        }
    }

    fn mk_xml_str(b: &mut Vec<u8>) -> WsXmlString {
        WsXmlString {
            length: b.len() as ULONG,
            _pad0: 0,
            bytes: b.as_mut_ptr(),
            dictionary: std::ptr::null_mut(),
            id: 0,
            _pad1: 0,
        }
    }

    #[test]
    fn heap_quota_and_error_lifecycle() {
        unsafe {
            let mut heap: LPVOID = std::ptr::null_mut();
            assert_eq!(WsCreateHeap(128, 64, std::ptr::null(), 0, &mut heap, std::ptr::null_mut()), S_OK);
            let mut p1: LPVOID = std::ptr::null_mut();
            assert_eq!(WsAlloc(heap, 80, &mut p1, std::ptr::null_mut()), S_OK);
            assert!(!p1.is_null());
            let mut p2: LPVOID = std::ptr::null_mut();
            assert_eq!(WsAlloc(heap, 80, &mut p2, std::ptr::null_mut()), WS_E_QUOTA_EXCEEDED);
            assert_eq!(WsResetHeap(heap, std::ptr::null_mut()), S_OK);
            assert_eq!(WsAlloc(heap, 80, &mut p2, std::ptr::null_mut()), S_OK);
            let mut used: SIZE_T = 0;
            assert_eq!(
                WsGetHeapProperty(heap, WS_HEAP_PROPERTY_REQUESTED_SIZE, &mut used as *mut SIZE_T as LPVOID, std::mem::size_of::<SIZE_T>() as ULONG, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(used, 80);
            WsFreeHeap(heap);

            // Error strings & properties
            let mut err: LPVOID = std::ptr::null_mut();
            assert_eq!(WsCreateError(std::ptr::null(), 0, &mut err), S_OK);
            let mut msg_u16: Vec<u16> = "Connection failed".encode_utf16().collect();
            let ws_msg = WsString { length: msg_u16.len() as ULONG, _pad: 0, chars: msg_u16.as_mut_ptr() };
            assert_eq!(WsAddErrorString(err, &ws_msg), S_OK);
            let mut cnt = 0u32;
            assert_eq!(WsGetErrorProperty(err, WS_ERROR_PROPERTY_STRING_COUNT, &mut cnt as *mut u32 as LPVOID, 4), S_OK);
            assert_eq!(cnt, 1);
            let mut got = WsString { length: 0, _pad: 0, chars: std::ptr::null_mut() };
            assert_eq!(WsGetErrorString(err, 0, &mut got), S_OK);
            assert_eq!(read_ws_string(&got).as_deref(), Some("Connection failed"));
            assert_eq!(WsResetError(err), S_OK);
            WsFreeError(err);
        }
    }

    #[test]
    fn url_encode_decode_and_datetime_filetime() {
        unsafe {
            let mut heap: LPVOID = std::ptr::null_mut();
            assert_eq!(WsCreateHeap(65536, 0, std::ptr::null(), 0, &mut heap, std::ptr::null_mut()), S_OK);

            let mut raw_u16: Vec<u16> = "https://example.com:8443/v1/api?a=1#frag".encode_utf16().collect();
            let src = WsString { length: raw_u16.len() as ULONG, _pad: 0, chars: raw_u16.as_mut_ptr() };
            let mut decoded: *mut WsHttpUrl = std::ptr::null_mut();
            assert_eq!(WsDecodeUrl(&src, 0, heap, &mut decoded, std::ptr::null_mut()), S_OK);
            assert_eq!((*decoded).scheme, WS_URL_HTTPS_SCHEME_TYPE);
            assert_eq!((*decoded).port, 8443);
            assert_eq!(read_ws_string(&(*decoded).host).as_deref(), Some("example.com"));
            assert_eq!(read_ws_string(&(*decoded).path).as_deref(), Some("/v1/api"));
            assert_eq!(read_ws_string(&(*decoded).query).as_deref(), Some("a=1"));
            assert_eq!(read_ws_string(&(*decoded).fragment).as_deref(), Some("frag"));

            let mut reencoded = WsString { length: 0, _pad: 0, chars: std::ptr::null_mut() };
            assert_eq!(WsEncodeUrl(decoded, 0, heap, &mut reencoded, std::ptr::null_mut()), S_OK);
            assert_eq!(read_ws_string(&reencoded).as_deref(), Some("https://example.com:8443/v1/api?a=1#frag"));
            WsFreeHeap(heap);

            // Wine canonical DateTime <-> FileTime test vectors
            let dt_epoch = WsDateTime { ticks: TICKS_1601_01_01, format: WS_DATETIME_FORMAT_UTC, _pad: 0 };
            let mut ft = FILETIME::default();
            assert_eq!(WsDateTimeToFileTime(&dt_epoch, &mut ft, std::ptr::null_mut()), S_OK);
            assert_eq!(ft.to_u64(), 0);
            let mut dt_back = WsDateTime::default();
            assert_eq!(WsFileTimeToDateTime(&ft, &mut dt_back, std::ptr::null_mut()), S_OK);
            assert_eq!(dt_back.ticks, TICKS_1601_01_01);

            let dt_bad = WsDateTime { ticks: TICKS_1601_01_01 - 1, format: WS_DATETIME_FORMAT_UTC, _pad: 0 };
            assert_eq!(WsDateTimeToFileTime(&dt_bad, &mut ft, std::ptr::null_mut()), WS_E_INVALID_FORMAT);
        }
    }

    #[test]
    fn xml_writer_and_reader_roundtrip() {
        unsafe {
            let mut writer: LPVOID = std::ptr::null_mut();
            assert_eq!(WsCreateWriter(std::ptr::null(), 0, &mut writer, std::ptr::null_mut()), S_OK);
            let enc = WsXmlReaderTextEncoding { encoding_type: 1, char_set: 1 };
            let out_type: u32 = 1;
            assert_eq!(WsSetOutput(writer, &enc, &out_type, std::ptr::null(), 0, std::ptr::null_mut()), S_OK);

            let mut root_b = b"Root".to_vec();
            let mut ns_b = b"urn:test".to_vec();
            let mut id_b = b"id".to_vec();
            let mut val_b = b"Count".to_vec();
            let root_s = mk_xml_str(&mut root_b);
            let ns_s = mk_xml_str(&mut ns_b);
            let id_s = mk_xml_str(&mut id_b);
            let val_s = mk_xml_str(&mut val_b);

            assert_eq!(WsWriteStartElement(writer, std::ptr::null(), &root_s, &ns_s, std::ptr::null_mut()), S_OK);
            assert_eq!(WsWriteStartAttribute(writer, std::ptr::null(), &id_s, std::ptr::null(), FALSE, std::ptr::null_mut()), S_OK);
            assert_eq!(WsWriteCharsUtf8(writer, b"42".as_ptr(), 2, std::ptr::null_mut()), S_OK);
            assert_eq!(WsWriteEndAttribute(writer, std::ptr::null_mut()), S_OK);

            assert_eq!(WsWriteStartElement(writer, std::ptr::null(), &val_s, &ns_s, std::ptr::null_mut()), S_OK);
            let n: i32 = 1337;
            assert_eq!(WsWriteValue(writer, WS_INT32_VALUE_TYPE, &n as *const i32 as LPVOID, 4, std::ptr::null_mut()), S_OK);
            assert_eq!(WsWriteEndElement(writer, std::ptr::null_mut()), S_OK);
            assert_eq!(WsWriteEndElement(writer, std::ptr::null_mut()), S_OK);

            let mut out_bytes = WsBytes { length: 0, _pad: 0, bytes: std::ptr::null_mut() };
            assert_eq!(
                WsGetWriterProperty(writer, WS_XML_WRITER_PROPERTY_BYTES, &mut out_bytes as *mut WsBytes as LPVOID, std::mem::size_of::<WsBytes>() as ULONG, std::ptr::null_mut()),
                S_OK
            );
            let xml_slice = std::slice::from_raw_parts(out_bytes.bytes, out_bytes.length as usize).to_vec();
            let xml_str = std::str::from_utf8(&xml_slice).unwrap();
            assert_eq!(xml_str, "<Root xmlns=\"urn:test\" id=\"42\"><Count>1337</Count></Root>");

            // Now parse back with WsCreateReader!
            let mut reader: LPVOID = std::ptr::null_mut();
            assert_eq!(WsCreateReader(std::ptr::null(), 0, &mut reader, std::ptr::null_mut()), S_OK);
            let buf_in = WsXmlReaderBufferInput {
                input_type: 1,
                _pad0: 0,
                encoded_data: xml_slice.as_ptr() as LPVOID,
                encoded_data_size: xml_slice.len() as ULONG,
                _pad1: 0,
            };
            assert_eq!(WsSetInput(reader, &enc, &buf_in, std::ptr::null(), 0, std::ptr::null_mut()), S_OK);
            assert_eq!(WsReadToStartElement(reader, &root_s, &ns_s, std::ptr::null_mut(), std::ptr::null_mut()), S_OK);

            let mut attr_idx = 0u32;
            assert_eq!(WsFindAttribute(reader, &id_s, std::ptr::null(), TRUE, &mut attr_idx, std::ptr::null_mut()), S_OK);
            assert_eq!(WsReadStartAttribute(reader, attr_idx, std::ptr::null_mut()), S_OK);
            let mut id_val = 0i32;
            assert_eq!(WsReadValue(reader, WS_INT32_VALUE_TYPE, &mut id_val as *mut i32 as LPVOID, 4, std::ptr::null_mut()), S_OK);
            assert_eq!(id_val, 42);
            assert_eq!(WsReadEndAttribute(reader, std::ptr::null_mut()), S_OK);

            assert_eq!(WsReadStartElement(reader, std::ptr::null_mut()), S_OK);
            assert_eq!(WsReadToStartElement(reader, &val_s, &ns_s, std::ptr::null_mut(), std::ptr::null_mut()), S_OK);
            assert_eq!(WsReadStartElement(reader, std::ptr::null_mut()), S_OK);
            let mut count_val = 0i32;
            assert_eq!(WsReadValue(reader, WS_INT32_VALUE_TYPE, &mut count_val as *mut i32 as LPVOID, 4, std::ptr::null_mut()), S_OK);
            assert_eq!(count_val, 1337);
            assert_eq!(WsReadEndElement(reader, std::ptr::null_mut()), S_OK);
            assert_eq!(WsReadEndElement(reader, std::ptr::null_mut()), S_OK);

            WsFreeReader(reader);
            WsFreeWriter(writer);
        }
    }

    #[test]
    fn malformed_xml_stable_node_and_heap_buffer_cleanup() {
        unsafe {
            // Malformed short comments/PIs must never panic.
            assert!(parse_xml_events("<!-->").is_err());
            assert!(parse_xml_events("<!--->").is_err());
            assert!(parse_xml_events("<?>").is_err());

            // Repeated WsGetReaderNode on the same node returns the same stable pointer.
            let xml = b"<A/>".to_vec();
            let mut reader: LPVOID = std::ptr::null_mut();
            assert_eq!(WsCreateReader(std::ptr::null(), 0, &mut reader, std::ptr::null_mut()), S_OK);
            let enc = WsXmlReaderTextEncoding { encoding_type: 1, char_set: 1 };
            let buf_in = WsXmlReaderBufferInput {
                input_type: 1,
                _pad0: 0,
                encoded_data: xml.as_ptr() as LPVOID,
                encoded_data_size: xml.len() as ULONG,
                _pad1: 0,
            };
            assert_eq!(WsSetInput(reader, &enc, &buf_in, std::ptr::null(), 0, std::ptr::null_mut()), S_OK);
            assert_eq!(WsReadToStartElement(reader, std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut()), S_OK);
            let mut p1: *const WsXmlNode = std::ptr::null();
            let mut p2: *const WsXmlNode = std::ptr::null();
            assert_eq!(WsGetReaderNode(reader, &mut p1, std::ptr::null_mut()), S_OK);
            assert_eq!(WsGetReaderNode(reader, &mut p2, std::ptr::null_mut()), S_OK);
            assert_eq!(p1, p2);
            assert_eq!(WsFillReader(reader, 1, std::ptr::null_mut(), std::ptr::null_mut()), S_OK);
            assert_eq!(WsFillReader(std::ptr::null_mut(), 1, std::ptr::null_mut(), std::ptr::null_mut()), E_INVALIDARG);
            WsFreeReader(reader);

            // WsResetHeap / WsFreeHeap must purge xml_buffers owned by that heap.
            let mut heap: LPVOID = std::ptr::null_mut();
            assert_eq!(WsCreateHeap(4096, 0, std::ptr::null(), 0, &mut heap, std::ptr::null_mut()), S_OK);
            let mut xbuf: LPVOID = std::ptr::null_mut();
            assert_eq!(WsCreateXmlBuffer(heap, std::ptr::null(), 0, &mut xbuf, std::ptr::null_mut()), S_OK);
            assert_eq!(WsResetHeap(heap, std::ptr::null_mut()), S_OK);
            let mut rdr2: LPVOID = std::ptr::null_mut();
            assert_eq!(WsCreateReader(std::ptr::null(), 0, &mut rdr2, std::ptr::null_mut()), S_OK);
            assert_eq!(WsSetInputToBuffer(rdr2, xbuf, std::ptr::null(), 0, std::ptr::null_mut()), E_INVALIDARG);
            WsFreeReader(rdr2);
            WsFreeHeap(heap);

            // Unimplemented SOAP/envelope exports must return E_NOTIMPL, not fake S_OK.
            assert_eq!(WsAddressMessage(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()), E_NOTIMPL);
            assert_eq!(WsReadEnvelopeStart(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()), E_NOTIMPL);
            assert_eq!(WsWriteEnvelopeEnd(std::ptr::null_mut(), std::ptr::null_mut()), E_NOTIMPL);
        }
    }
}
