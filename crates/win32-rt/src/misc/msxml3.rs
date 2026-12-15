// Ported from Wine 11.23 dlls/msxml3/ (LGPL-2.1-or-later)
//! `msxml3.dll`: Core MSXML COM engine (`IXMLDOMDocument`/`2`/`3`, `IXMLDOMNode`,
//! `IXMLDOMElement`, `IXMLDOMAttribute`, `IXMLDOMCharacterData`, `IXMLDOMText`,
//! `IXMLDOMComment`, `IXMLDOMCDATASection`, `IXMLDOMProcessingInstruction`,
//! `IXMLDOMDocumentFragment`, `IXMLDOMDocumentType`, `IXMLDOMNodeList`,
//! `IXMLDOMNamedNodeMap`, `IXMLDOMParseError`/`2`, `IXMLDOMImplementation`,
//! `ISAXXMLReader`, `ISAXAttributes`, `IXMLHTTPRequest`, `IServerXMLHTTPRequest`/`2`)
//! shared by `msxml.dll`, `msxml2.dll`, `msxml3.dll`, `msxml4.dll`, and `msxml6.dll`.

mod budget;
mod dom;
mod handles661;
mod rowset662;
mod sax_http;

pub(crate) use handles661::{
    msxml3_get_dom_node_from_handle, msxml3_get_dom_node_handle,
    msxml3_release_dom_node_handle, msxml3_set_dom_flags,
};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
    guid, qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid,
    IID_IClassFactory, IID_IDispatch, IID_ISequentialStream, IID_IStream,
};
use crate::misc::oleaut32::{SysAllocString, VariantClear, VariantInit};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use dom::{
    decode_xml_bytes, DomMutateError, NodeId, ParseErrorInfo, XmlDocument, NODE_ATTRIBUTE,
    NODE_CDATA_SECTION, NODE_COMMENT, NODE_DOCUMENT, NODE_DOCUMENT_FRAGMENT, NODE_DOCUMENT_TYPE,
    NODE_ELEMENT, NODE_ENTITY_REFERENCE, NODE_PROCESSING_INSTRUCTION, NODE_TEXT,
    XML_E_INVALIDATROOTLEVEL,
};
use sax_http::{create_sax_attributes, create_sax_reader, create_xml_http_request};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#6", ptr: crate::Ptr(msxml3_get_dom_node_from_handle as *const ()) },
    crate::Export { name: "#7", ptr: crate::Ptr(msxml3_get_dom_node_handle as *const ()) },
    crate::Export { name: "#8", ptr: crate::Ptr(budget::used as *const ()) },
    crate::Export { name: "#9", ptr: crate::Ptr(msxml3_release_dom_node_handle as *const ()) },
    crate::Export { name: "#10", ptr: crate::Ptr(msxml3_set_dom_flags as *const ()) },
    crate::Export { name: "#11", ptr: crate::Ptr(set_document_rowset as *const ()) },
    crate::Export { name: "#12", ptr: crate::Ptr(budget::set_limit as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (6, "#6"), (7, "#7"), (8, "#8"), (9, "#9"), (10, "#10"), (11, "#11"), (12, "#12"),
];

pub(crate) static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (msxml.idl / xmldom.idl / msxml2.idl / msxml6.idl)
// ---------------------------------------------------------------------------

pub const CLSID_XMLDocument: Guid = guid("cfc399af-d876-11d0-9c10-00c04fc99c8e");
pub const CLSID_DOMDocument_V1: Guid = guid("2933bf90-7b36-11d2-b20e-00c04f983e60");
pub const CLSID_DOMFreeThreadedDocument_V1: Guid = guid("2933bf91-7b36-11d2-b20e-00c04f983e60");
pub const CLSID_DOMDocument: Guid = guid("f6d90f11-9c73-11d3-b32e-00c04f990bb4");
pub const CLSID_DOMDocument26: Guid = guid("f5078f1b-c551-11d3-89b9-0000f81fe221");
pub const CLSID_DOMDocument30: Guid = guid("f5078f32-c551-11d3-89b9-0000f81fe221");
pub const CLSID_DOMDocument40: Guid = guid("88d969c0-f192-11d4-a65f-0040963251e5");
pub const CLSID_DOMDocument60: Guid = guid("88d96a05-f192-11d4-a65f-0040963251e5");

pub const CLSID_FreeThreadedDOMDocument: Guid = guid("f6d90f12-9c73-11d3-b32e-00c04f990bb4");
pub const CLSID_FreeThreadedDOMDocument26: Guid = guid("f5078f1c-c551-11d3-89b9-0000f81fe221");
pub const CLSID_FreeThreadedDOMDocument30: Guid = guid("f5078f33-c551-11d3-89b9-0000f81fe221");
pub const CLSID_FreeThreadedDOMDocument40: Guid = guid("88d969c1-f192-11d4-a65f-0040963251e5");
pub const CLSID_FreeThreadedDOMDocument60: Guid = guid("88d96a06-f192-11d4-a65f-0040963251e5");

pub const CLSID_SAXXMLReader: Guid = guid("079aa557-4a18-424a-8eee-e39f0a8d41b9");
pub const CLSID_SAXXMLReader30: Guid = guid("3124c396-fb13-4836-a6ad-1317f1713688");
pub const CLSID_SAXXMLReader40: Guid = guid("7c6e29bc-8b8b-4c3d-859e-af6cd158be0f");
pub const CLSID_SAXXMLReader60: Guid = guid("88d96a0c-f192-11d4-a65f-0040963251e5");

pub const CLSID_SAXAttributes: Guid = guid("4dd441ad-526d-4a77-9f1b-9841ed802fb0");
pub const CLSID_SAXAttributes30: Guid = guid("3e784a01-f3ae-4dc0-9354-9526b9370eba");
pub const CLSID_SAXAttributes40: Guid = guid("88d969ca-f192-11d4-a65f-0040963251e5");
pub const CLSID_SAXAttributes60: Guid = guid("88d96a0e-f192-11d4-a65f-0040963251e5");

pub const CLSID_XMLHTTPRequest: Guid = guid("ed8c108e-4349-11d2-91a4-00c04f7969e8");
pub const CLSID_XMLHTTP: Guid = guid("f6d90f16-9c73-11d3-b32e-00c04f990bb4");
pub const CLSID_XMLHTTP26: Guid = guid("f5078f1e-c551-11d3-89b9-0000f81fe221");
pub const CLSID_XMLHTTP30: Guid = guid("f5078f35-c551-11d3-89b9-0000f81fe221");
pub const CLSID_XMLHTTP40: Guid = guid("88d969c5-f192-11d4-a65f-0040963251e5");
pub const CLSID_XMLHTTP60: Guid = guid("88d96a0a-f192-11d4-a65f-0040963251e5");
pub const CLSID_FreeThreadedXMLHTTP60: Guid = guid("88d96a09-f192-11d4-a65f-0040963251e5");

pub const CLSID_ServerXMLHTTP: Guid = guid("afba6b42-5692-48ea-8141-dc517dcf0ef1");
pub const CLSID_ServerXMLHTTP30: Guid = guid("afb40ffd-b609-40a3-9828-f88bbe11e4e3");
pub const CLSID_ServerXMLHTTP40: Guid = guid("88d969c6-f192-11d4-a65f-0040963251e5");
pub const CLSID_ServerXMLHTTP60: Guid = guid("88d96a0b-f192-11d4-a65f-0040963251e5");

pub const IID_IXMLDOMNode: Guid = guid("2933bf80-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMDocument: Guid = guid("2933bf81-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMDocument2: Guid = guid("2933bf95-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMDocument3: Guid = guid("2933bf96-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMNodeList: Guid = guid("2933bf82-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMSelection: Guid = guid("aa634fc7-5888-44a7-a257-3a47150d3a0e");
pub const IID_IXMLDOMNamedNodeMap: Guid = guid("2933bf83-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMDocumentFragment: Guid = guid("3efaa413-272f-11d2-836f-0000f87a7782");
pub const IID_IXMLDOMCharacterData: Guid = guid("2933bf84-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMAttribute: Guid = guid("2933bf85-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMElement: Guid = guid("2933bf86-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMText: Guid = guid("2933bf87-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMComment: Guid = guid("2933bf88-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMProcessingInstruction: Guid = guid("2933bf89-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMCDATASection: Guid = guid("2933bf8a-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMDocumentType: Guid = guid("2933bf8b-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMEntityReference: Guid = guid("2933bf8e-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMImplementation: Guid = guid("2933bf8f-7b36-11d2-b20e-00c04f983e60");
pub const IID_IXMLDOMParseError: Guid = guid("3efaa426-272f-11d2-836f-0000f87a7782");
pub const IID_IXMLDOMParseError2: Guid = guid("3efaa428-272f-11d2-836f-0000f87a7782");
pub const IID_IEnumVARIANT: Guid = guid("00020404-0000-0000-c000-000000000046");

pub use sax_http::{
    IID_ISAXAttributes, IID_ISAXXMLReader, IID_IServerXMLHTTPRequest, IID_IServerXMLHTTPRequest2,
    IID_IXMLHTTPRequest,
};

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_BOOL: u16 = 11;
const VT_UNKNOWN: u16 = 13;
const VT_UI4: u16 = 19;

const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

unsafe fn alloc_bstr_str(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

unsafe fn variant_to_string(v: *const u8) -> Option<String> {
    if v.is_null() {
        return None;
    }
    let vt = std::ptr::read_unaligned(v as *const u16);
    match vt {
        VT_EMPTY | VT_NULL => None,
        VT_BSTR => {
            let b = std::ptr::read_unaligned(v.add(8) as *const *const u16);
            Some(if b.is_null() { String::new() } else { from_wide(b) })
        }
        VT_I2 => Some(std::ptr::read_unaligned(v.add(8) as *const i16).to_string()),
        VT_I4 => Some(std::ptr::read_unaligned(v.add(8) as *const i32).to_string()),
        VT_UI4 => Some(std::ptr::read_unaligned(v.add(8) as *const u32).to_string()),
        VT_R4 => Some(std::ptr::read_unaligned(v.add(8) as *const f32).to_string()),
        VT_R8 => Some(std::ptr::read_unaligned(v.add(8) as *const f64).to_string()),
        VT_BOOL => Some(
            if std::ptr::read_unaligned(v.add(8) as *const i16) != 0 {
                "true"
            } else {
                "false"
            }
            .to_string(),
        ),
        _ => None,
    }
}

unsafe fn write_variant_bstr(v: *mut u8, s: &str) -> HRESULT {
    if v.is_null() {
        return E_POINTER;
    }
    VariantInit(v);
    let b = alloc_bstr_str(s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(v as *mut u16, VT_BSTR);
    std::ptr::write_unaligned(v.add(8) as *mut *mut u16, b);
    S_OK
}

unsafe fn write_variant_null(v: *mut u8) {
    if !v.is_null() {
        VariantInit(v);
        std::ptr::write_unaligned(v as *mut u16, VT_NULL);
    }
}

unsafe fn read_istream_all(stream: *mut c_void) -> Option<Vec<u8>> {
    let mut seq: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(stream, &IID_ISequentialStream, &mut seq);
    let target = if hr == S_OK && !seq.is_null() {
        seq
    } else {
        com_call_add_ref(stream);
        stream
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut got = 0u32;
        // ISequentialStream::Read (slot 3)
        let rhr = com_call_slot_raw(
            target,
            3,
            &[
                buf.as_mut_ptr() as u64,
                buf.len() as u64,
                &mut got as *mut u32 as u64,
            ],
        )
        .map(|r| r as HRESULT)
        .unwrap_or(E_FAIL);
        if rhr < 0 {
            com_call_release(target);
            return None;
        }
        if got == 0 {
            break;
        }
        out.extend_from_slice(&buf[..(got as usize).min(buf.len())]);
        if out.len() > 64 * 1024 * 1024 {
            break;
        }
    }
    com_call_release(target);
    Some(out)
}

// Generic IDispatch methods
unsafe extern "win64" fn disp_get_type_info_count<T>(
    _this: *mut ComObj<T>,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn disp_get_type_info<T>(
    _this: *mut ComObj<T>,
    _it: u32,
    _lcid: u32,
    ppt: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppt);
    E_NOTIMPL
}

unsafe extern "win64" fn disp_get_ids_of_names<T>(
    _this: *mut ComObj<T>,
    _riid: *const Guid,
    _names: *mut *mut u16,
    cnames: u32,
    _lcid: u32,
    rgdispid: *mut i32,
) -> HRESULT {
    if !rgdispid.is_null() {
        for i in 0..cnames as usize {
            std::ptr::write_unaligned(rgdispid.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}

unsafe extern "win64" fn disp_invoke<T>(
    _this: *mut ComObj<T>,
    _id: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut u8,
    _exc: *mut c_void,
    _err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// Shared DOM Handle & Node COM Object (uniform representation across node kinds)
// ---------------------------------------------------------------------------

type SharedDoc = Arc<Mutex<XmlDocument>>;

struct DomNodeInner {
    doc: SharedDoc,
    doc_epoch: u64,
    node_id: NodeId,
    kind: i32,
    reg_addr: AtomicUsize,
    reg_gen: u64,
}

impl Drop for DomNodeInner {
    fn drop(&mut self) {
        let addr = self.reg_addr.load(Ordering::Acquire);
        if addr != 0 {
            handles661::unregister_live_dom(addr, self.reg_gen);
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn extract_node_inner(ptr: *mut c_void) -> Option<(SharedDoc, u64, NodeId, i32)> {
    let cap = handles661::capture_live_dom(ptr)?;
    Some((cap.doc, cap.doc_epoch, cap.node_id, cap.kind))
}

fn create_node_wrapper_for_snapshot(
    doc: SharedDoc,
    doc_epoch: u64,
    node_id: NodeId,
    kind: i32,
) -> *mut c_void {
    let vtbl = match kind {
        NODE_DOCUMENT => dom_doc_vtbl(),
        NODE_ELEMENT => dom_elem_vtbl(),
        NODE_ATTRIBUTE => dom_attr_vtbl(),
        NODE_TEXT | NODE_CDATA_SECTION | NODE_COMMENT => dom_text_vtbl(),
        NODE_PROCESSING_INSTRUCTION => dom_pi_vtbl(),
        NODE_DOCUMENT_TYPE => dom_doctype_vtbl(),
        _ => dom_node_vtbl(),
    };
    let reg_gen = handles661::next_wrapper_gen();
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let raw = ComObj::new(
        vtbl,
        DomNodeInner {
            doc: Arc::clone(&doc),
            doc_epoch,
            node_id,
            kind,
            reg_addr: AtomicUsize::new(0),
            reg_gen,
        },
    );
    let addr = raw as usize;
    unsafe {
        (*raw).inner.reg_addr.store(addr, Ordering::Release);
    }
    handles661::register_live_dom(addr, reg_gen, &doc, doc_epoch, node_id, kind);
    raw as *mut c_void
}

fn create_node_wrapper(doc: SharedDoc, node_id: NodeId) -> *mut c_void {
    let (kind, doc_epoch) = {
        let d = doc.lock().unwrap_or_else(|e| e.into_inner());
        let kind = d.get(node_id).map(|n| n.kind).unwrap_or(NODE_ELEMENT);
        (kind, d.doc_epoch)
    };
    create_node_wrapper_for_snapshot(doc, doc_epoch, node_id, kind)
}

fn create_live_node_wrapper(
    doc: SharedDoc,
    doc_epoch: u64,
    node_id: NodeId,
) -> Option<*mut c_void> {
    let (kind, epoch) = {
        let d = doc.lock().unwrap_or_else(|e| e.into_inner());
        let n = d.get_live(doc_epoch, node_id)?;
        (n.kind, d.doc_epoch)
    };
    Some(create_node_wrapper_for_snapshot(doc, epoch, node_id, kind))
}

pub(crate) fn create_dom_document_from_xml(xml: &str) -> *mut c_void {
    let Ok(mut doc) = XmlDocument::new() else {
        return std::ptr::null_mut();
    };
    if !xml.is_empty() && doc.load_xml(xml).is_err() {
        return std::ptr::null_mut();
    }
    let shared = Arc::new(Mutex::new(doc));
    create_node_wrapper(shared, 0)
}

// SP7 Document::SetExternalRowset (84250). Acquire and validate OLE DB before
// allocating the replacement root, and drop rowsets outside locks. Reentrant
// load/attach must not be overwritten on return.
unsafe extern "win64" fn set_document_rowset(
    document: *mut c_void,
    rowset: *mut c_void,
    bindings: *mut c_void,
) -> HRESULT {
    let Some(owner) = handles661::capture_live_dom(document) else {
        return E_INVALIDARG;
    };
    if owner.kind != NODE_DOCUMENT || owner.node_id != 0 {
        return E_INVALIDARG;
    }
    let epoch = crate::thread::defer_lock(&owner.doc).doc_epoch;
    let Some(next) = epoch.checked_add(1) else { return E_FAIL };
    let rowset = match rowset662::ExternalRowset::acquire(rowset, bindings) {
        Ok(rowset) => rowset,
        Err(hr) => return hr,
    };
    let stale = !owner.still_registered(document)
        || crate::thread::defer_lock(&owner.doc).doc_epoch != epoch;
    if stale {
        drop(rowset);
        return E_FAIL;
    }
    let Ok(mut fresh) = XmlDocument::new() else {
        drop(rowset);
        return E_OUTOFMEMORY;
    };
    let replaced = {
        let mut d = crate::thread::defer_lock(&owner.doc);
        if d.doc_epoch != epoch || !owner.still_registered(document) {
            Err((fresh, rowset))
        } else {
            fresh.doc_epoch = next;
            fresh.dom_flags = d.dom_flags;
            fresh.async_mode = d.async_mode;
            fresh.validate_on_parse = d.validate_on_parse;
            fresh.resolve_externals = d.resolve_externals;
            fresh.preserve_whitespace = d.preserve_whitespace;
            fresh.properties = std::mem::take(&mut d.properties);
            fresh.selection_namespaces = std::mem::take(&mut d.selection_namespaces);
            fresh.rowset = Some(rowset);
            Ok(std::mem::replace(&mut *d, fresh))
        }
    };
    match replaced {
        Ok(prior) => {
            drop(prior);
            S_OK
        }
        Err((fresh, rowset)) => {
            drop(fresh);
            drop(rowset);
            E_FAIL
        }
    }
}

// ---------------------------------------------------------------------------
// IXMLDOMParseError / IXMLDOMParseError2
// ---------------------------------------------------------------------------

struct ParseErrorInner {
    info: ParseErrorInfo,
}

impl Drop for ParseErrorInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn pe_qi(
    this: *mut ComObj<ParseErrorInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IDispatch, IID_IXMLDOMParseError, IID_IXMLDOMParseError2],
    )
}

unsafe extern "win64" fn pe_error_code(
    this: *mut ComObj<ParseErrorInner>,
    out: *mut i32,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).info.error_code);
    S_OK
}

unsafe extern "win64" fn pe_url(
    this: *mut ComObj<ParseErrorInner>,
    out: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let u = &ComObj::inner(this).info.url;
    std::ptr::write_unaligned(out, alloc_bstr_str(u));
    if u.is_empty() { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn pe_reason(
    this: *mut ComObj<ParseErrorInner>,
    out: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let r = &ComObj::inner(this).info.reason;
    std::ptr::write_unaligned(out, alloc_bstr_str(r));
    if r.is_empty() { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn pe_src_text(
    this: *mut ComObj<ParseErrorInner>,
    out: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let s = &ComObj::inner(this).info.src_text;
    std::ptr::write_unaligned(out, alloc_bstr_str(s));
    if s.is_empty() { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn pe_line(this: *mut ComObj<ParseErrorInner>, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).info.line);
    S_OK
}

unsafe extern "win64" fn pe_linepos(this: *mut ComObj<ParseErrorInner>, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).info.linepos);
    S_OK
}

unsafe extern "win64" fn pe_filepos(this: *mut ComObj<ParseErrorInner>, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).info.filepos);
    S_OK
}

unsafe extern "win64" fn pe_error_xpath(
    _this: *mut ComObj<ParseErrorInner>,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, alloc_bstr_str(""));
    S_FALSE
}

unsafe extern "win64" fn pe_all_errors(
    _this: *mut ComObj<ParseErrorInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn pe_error_params(
    _this: *mut ComObj<ParseErrorInner>,
    _idx: i32,
    out: *mut *mut u16,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    E_INVALIDARG
}

unsafe extern "win64" fn pe_error_params_count(
    _this: *mut ComObj<ParseErrorInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

fn parse_error_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pe_qi as *const () as usize,
            com_add_ref::<ParseErrorInner> as *const () as usize,
            com_release::<ParseErrorInner> as *const () as usize,
            disp_get_type_info_count::<ParseErrorInner> as *const () as usize,
            disp_get_type_info::<ParseErrorInner> as *const () as usize,
            disp_get_ids_of_names::<ParseErrorInner> as *const () as usize,
            disp_invoke::<ParseErrorInner> as *const () as usize,
            pe_error_code as *const () as usize,
            pe_url as *const () as usize,
            pe_reason as *const () as usize,
            pe_src_text as *const () as usize,
            pe_line as *const () as usize,
            pe_linepos as *const () as usize,
            pe_filepos as *const () as usize,
            pe_error_xpath as *const () as usize,
            pe_all_errors as *const () as usize,
            pe_error_params as *const () as usize,
            pe_error_params_count as *const () as usize,
        ]
    })
}

fn create_parse_error(info: ParseErrorInfo) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(parse_error_vtbl(), ParseErrorInner { info }) as *mut c_void
}

// ---------------------------------------------------------------------------
// IXMLDOMImplementation
// ---------------------------------------------------------------------------

struct DomImplInner;

impl Drop for DomImplInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn impl_qi(
    this: *mut ComObj<DomImplInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IXMLDOMImplementation])
}

unsafe extern "win64" fn impl_has_feature(
    _this: *mut ComObj<DomImplInner>,
    feature: *const u16,
    version: *const u16,
    pbool: *mut i16,
) -> HRESULT {
    if feature.is_null() || pbool.is_null() {
        return E_INVALIDARG;
    }
    let f = from_wide(feature);
    let v = if version.is_null() {
        String::new()
    } else {
        from_wide(version)
    };
    let ok = (f.eq_ignore_ascii_case("XML")
        || f.eq_ignore_ascii_case("DOM")
        || f.eq_ignore_ascii_case("MS-DOM"))
        && (v.is_empty() || v == "1.0" || v == "2.0");
    std::ptr::write_unaligned(pbool, if ok { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

fn dom_impl_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            impl_qi as *const () as usize,
            com_add_ref::<DomImplInner> as *const () as usize,
            com_release::<DomImplInner> as *const () as usize,
            disp_get_type_info_count::<DomImplInner> as *const () as usize,
            disp_get_type_info::<DomImplInner> as *const () as usize,
            disp_get_ids_of_names::<DomImplInner> as *const () as usize,
            disp_invoke::<DomImplInner> as *const () as usize,
            impl_has_feature as *const () as usize,
        ]
    })
}

fn create_dom_impl() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(dom_impl_vtbl(), DomImplInner) as *mut c_void
}

// ---------------------------------------------------------------------------
// IEnumVARIANT over Vec<NodeId>
// ---------------------------------------------------------------------------

struct NodeEnumInner {
    doc: SharedDoc,
    doc_epoch: u64,
    nodes: Vec<NodeId>,
    pos: Mutex<usize>,
}

impl Drop for NodeEnumInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn nev_qi(
    this: *mut ComObj<NodeEnumInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumVARIANT])
}

unsafe extern "win64" fn nev_next(
    this: *mut ComObj<NodeEnumInner>,
    celt: u32,
    rgvar: *mut u8,
    pfetched: *mut u32,
) -> HRESULT {
    if this.is_null() || (celt > 0 && rgvar.is_null()) {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let ids: Vec<NodeId> = {
        let mut p = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.nodes.len().saturating_sub(*p);
        let take = (celt as usize).min(avail);
        let slice = inner.nodes[*p..*p + take].to_vec();
        *p += take;
        slice
    };
    let mut written = 0u32;
    for nid in ids.iter() {
        let Some(obj) = create_live_node_wrapper(Arc::clone(&inner.doc), inner.doc_epoch, *nid)
        else {
            break;
        };
        let dst = rgvar.add((written as usize) * 24);
        VariantInit(dst);
        std::ptr::write_unaligned(dst as *mut u16, VT_DISPATCH);
        std::ptr::write_unaligned(dst.add(8) as *mut *mut c_void, obj);
        written += 1;
    }
    if !pfetched.is_null() {
        std::ptr::write_unaligned(pfetched, written);
    }
    if written < celt {
        S_FALSE
    } else {
        S_OK
    }
}

unsafe extern "win64" fn nev_skip(this: *mut ComObj<NodeEnumInner>, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut p = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let avail = inner.nodes.len().saturating_sub(*p);
    if (celt as usize) > avail {
        *p = inner.nodes.len();
        S_FALSE
    } else {
        *p += celt as usize;
        S_OK
    }
}

unsafe extern "win64" fn nev_reset(this: *mut ComObj<NodeEnumInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this)
        .pos
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn nev_clone(
    this: *mut ComObj<NodeEnumInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    if this.is_null() || pp.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        node_enum_vtbl(),
        NodeEnumInner {
            doc: Arc::clone(&inner.doc),
            doc_epoch: inner.doc_epoch,
            nodes: inner.nodes.clone(),
            pos: Mutex::new(pos),
        },
    ) as *mut c_void;
    std::ptr::write_unaligned(pp, obj);
    S_OK
}

fn node_enum_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            nev_qi as *const () as usize,
            com_add_ref::<NodeEnumInner> as *const () as usize,
            com_release::<NodeEnumInner> as *const () as usize,
            nev_next as *const () as usize,
            nev_skip as *const () as usize,
            nev_reset as *const () as usize,
            nev_clone as *const () as usize,
        ]
    })
}

fn create_node_enum(doc: SharedDoc, doc_epoch: u64, nodes: Vec<NodeId>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        node_enum_vtbl(),
        NodeEnumInner {
            doc,
            doc_epoch,
            nodes,
            pos: Mutex::new(0),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IXMLDOMNodeList / IXMLDOMSelection
// ---------------------------------------------------------------------------

struct NodeListInner {
    doc: SharedDoc,
    doc_epoch: u64,
    nodes: Vec<NodeId>,
    pos: Mutex<usize>,
}

impl Drop for NodeListInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn nl_qi(
    this: *mut ComObj<NodeListInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IDispatch, IID_IXMLDOMNodeList, IID_IXMLDOMSelection],
    )
}

unsafe extern "win64" fn nl_item(
    this: *mut ComObj<NodeListInner>,
    idx: i32,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_node);
    if this.is_null() || pp_node.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if idx < 0 || (idx as usize) >= inner.nodes.len() {
        return S_FALSE;
    }
    let Some(obj) = create_live_node_wrapper(
        Arc::clone(&inner.doc),
        inner.doc_epoch,
        inner.nodes[idx as usize],
    ) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_node, obj);
    S_OK
}

unsafe extern "win64" fn nl_length(
    this: *mut ComObj<NodeListInner>,
    plen: *mut i32,
) -> HRESULT {
    if this.is_null() || plen.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(plen, ComObj::inner(this).nodes.len() as i32);
    S_OK
}

unsafe extern "win64" fn nl_next_node(
    this: *mut ComObj<NodeListInner>,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_node);
    if this.is_null() || pp_node.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let nid = {
        let mut p = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        if *p >= inner.nodes.len() {
            None
        } else {
            let id = inner.nodes[*p];
            *p += 1;
            Some(id)
        }
    };
    let Some(id) = nid else {
        return S_FALSE;
    };
    let Some(obj) = create_live_node_wrapper(Arc::clone(&inner.doc), inner.doc_epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_node, obj);
    S_OK
}

unsafe extern "win64" fn nl_reset(this: *mut ComObj<NodeListInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this)
        .pos
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn nl_new_enum(
    this: *mut ComObj<NodeListInner>,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    if this.is_null() || pp_unk.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    std::ptr::write_unaligned(
        pp_unk,
        create_node_enum(Arc::clone(&inner.doc), inner.doc_epoch, inner.nodes.clone()),
    );
    S_OK
}

unsafe extern "win64" fn nl_peek_node(
    this: *mut ComObj<NodeListInner>,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_node);
    if this.is_null() || pp_node.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&id) = inner.nodes.get(pos) else {
        return S_FALSE;
    };
    let Some(obj) = create_live_node_wrapper(Arc::clone(&inner.doc), inner.doc_epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_node, obj);
    S_OK
}

unsafe extern "win64" fn nl_not_impl(_this: *mut ComObj<NodeListInner>) -> HRESULT {
    E_NOTIMPL
}

fn node_list_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 23]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let ni = nl_not_impl as *const () as usize;
        [
            nl_qi as *const () as usize,                                     // 0
            com_add_ref::<NodeListInner> as *const () as usize,              // 1
            com_release::<NodeListInner> as *const () as usize,              // 2
            disp_get_type_info_count::<NodeListInner> as *const () as usize, // 3
            disp_get_type_info::<NodeListInner> as *const () as usize,       // 4
            disp_get_ids_of_names::<NodeListInner> as *const () as usize,    // 5
            disp_invoke::<NodeListInner> as *const () as usize,              // 6
            nl_item as *const () as usize,                                   // 7
            nl_length as *const () as usize,                                 // 8
            nl_next_node as *const () as usize,                              // 9
            nl_reset as *const () as usize,                                  // 10
            nl_new_enum as *const () as usize,                               // 11
            // IXMLDOMSelection extension:
            ni,                             // 12 get_expr
            ni,                             // 13 put_expr
            ni,                             // 14 get_context
            ni,                             // 15 putref_context
            nl_peek_node as *const () as usize, // 16 peekNode
            ni,                             // 17 matches
            ni,                             // 18 removeNext
            ni,                             // 19 removeAll
            ni,                             // 20 clone
            ni,                             // 21 getProperty
            ni,                             // 22 setProperty
        ]
    })
}

fn create_node_list(doc: SharedDoc, doc_epoch: u64, nodes: Vec<NodeId>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        node_list_vtbl(),
        NodeListInner {
            doc,
            doc_epoch,
            nodes,
            pos: Mutex::new(0),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IXMLDOMNamedNodeMap (attributes map for an element)
// ---------------------------------------------------------------------------

struct NamedMapInner {
    doc: SharedDoc,
    doc_epoch: u64,
    elem_id: NodeId,
    pos: Mutex<usize>,
}

impl Drop for NamedMapInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn nm_qi(
    this: *mut ComObj<NamedMapInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IXMLDOMNamedNodeMap])
}

unsafe extern "win64" fn nm_get_named_item(
    this: *mut ComObj<NamedMapInner>,
    name: *const u16,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_node);
    if this.is_null() || name.is_null() || pp_node.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(name);
    let inner = ComObj::inner(this);
    let aid = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.elem_id) {
            return S_FALSE;
        }
        d.get_attribute_node(inner.elem_id, &key)
    };
    let Some(id) = aid else {
        return S_FALSE;
    };
    let Some(obj) = create_live_node_wrapper(Arc::clone(&inner.doc), inner.doc_epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_node, obj);
    S_OK
}

unsafe extern "win64" fn nm_set_named_item(
    this: *mut ComObj<NamedMapInner>,
    new_node: *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || new_node.is_null() {
        return E_INVALIDARG;
    }
    let Some((src_doc, src_epoch, aid, kind)) = extract_node_inner(new_node) else {
        return E_INVALIDARG;
    };
    if kind != NODE_ATTRIBUTE {
        return E_FAIL;
    }
    let inner = ComObj::inner(this);
    if !Arc::ptr_eq(&inner.doc, &src_doc) {
        return E_INVALIDARG;
    }
    {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.elem_id) || !d.is_live_node(src_epoch, aid) {
            return E_INVALIDARG;
        }
        if d.set_attribute_node(inner.elem_id, aid).is_none() {
            return E_FAIL;
        }
    }
    if !pp_out.is_null() {
        if let Some(obj) = create_live_node_wrapper(Arc::clone(&inner.doc), inner.doc_epoch, aid) {
            std::ptr::write_unaligned(pp_out, obj);
        }
    }
    S_OK
}

unsafe extern "win64" fn nm_remove_named_item(
    this: *mut ComObj<NamedMapInner>,
    name: *const u16,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(name);
    let inner = ComObj::inner(this);
    let removed = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.elem_id) {
            return S_FALSE;
        }
        d.remove_attribute(inner.elem_id, &key)
    };
    let Some(id) = removed else {
        return S_FALSE;
    };
    if !pp_out.is_null() {
        if let Some(obj) = create_live_node_wrapper(Arc::clone(&inner.doc), inner.doc_epoch, id) {
            std::ptr::write_unaligned(pp_out, obj);
        }
    }
    S_OK
}

unsafe extern "win64" fn nm_item(
    this: *mut ComObj<NamedMapInner>,
    idx: i32,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    if idx < 0 {
        return S_FALSE;
    }
    let inner = ComObj::inner(this);
    let aid = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.get_live(inner.doc_epoch, inner.elem_id)
            .and_then(|n| n.attrs.get(idx as usize).copied())
    };
    let Some(id) = aid else {
        return S_FALSE;
    };
    let Some(obj) = create_live_node_wrapper(Arc::clone(&inner.doc), inner.doc_epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_out, obj);
    S_OK
}

unsafe extern "win64" fn nm_length(
    this: *mut ComObj<NamedMapInner>,
    plen: *mut i32,
) -> HRESULT {
    if this.is_null() || plen.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let len = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.get_live(inner.doc_epoch, inner.elem_id)
            .map(|n| n.attrs.len())
            .unwrap_or(0)
    };
    std::ptr::write_unaligned(plen, len as i32);
    S_OK
}

unsafe extern "win64" fn nm_get_qualified_item(
    this: *mut ComObj<NamedMapInner>,
    base_name: *const u16,
    ns_uri: *const u16,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || base_name.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    let local = from_wide(base_name);
    let uri = if ns_uri.is_null() {
        String::new()
    } else {
        from_wide(ns_uri)
    };
    let inner = ComObj::inner(this);
    let aid = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.get_live(inner.doc_epoch, inner.elem_id).and_then(|n| {
            n.attrs.iter().copied().find(|&a| {
                let an = &d.nodes[a];
                an.base_name() == local && an.namespace_uri == uri
            })
        })
    };
    let Some(id) = aid else {
        return S_FALSE;
    };
    let Some(obj) = create_live_node_wrapper(Arc::clone(&inner.doc), inner.doc_epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_out, obj);
    S_OK
}

unsafe extern "win64" fn nm_remove_qualified_item(
    this: *mut ComObj<NamedMapInner>,
    base_name: *const u16,
    ns_uri: *const u16,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || base_name.is_null() {
        return E_INVALIDARG;
    }
    let local = from_wide(base_name);
    let uri = if ns_uri.is_null() {
        String::new()
    } else {
        from_wide(ns_uri)
    };
    let inner = ComObj::inner(this);
    let removed = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let found = d.get_live(inner.doc_epoch, inner.elem_id).and_then(|n| {
            n.attrs.iter().copied().find(|&a| {
                let an = &d.nodes[a];
                an.base_name() == local && an.namespace_uri == uri
            })
        });
        if let Some(id) = found {
            d.nodes[inner.elem_id].attrs.retain(|&x| x != id);
            d.nodes[id].parent = None;
        }
        found
    };
    let Some(id) = removed else {
        return S_FALSE;
    };
    if !pp_out.is_null() {
        if let Some(obj) = create_live_node_wrapper(Arc::clone(&inner.doc), inner.doc_epoch, id) {
            std::ptr::write_unaligned(pp_out, obj);
        }
    }
    S_OK
}

unsafe extern "win64" fn nm_next_node(
    this: *mut ComObj<NamedMapInner>,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let aid = {
        let mut p = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let res = d
            .get_live(inner.doc_epoch, inner.elem_id)
            .and_then(|n| n.attrs.get(*p).copied());
        if res.is_some() {
            *p += 1;
        }
        res
    };
    let Some(id) = aid else {
        return S_FALSE;
    };
    let Some(obj) = create_live_node_wrapper(Arc::clone(&inner.doc), inner.doc_epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_out, obj);
    S_OK
}

unsafe extern "win64" fn nm_reset(this: *mut ComObj<NamedMapInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this)
        .pos
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn nm_new_enum(
    this: *mut ComObj<NamedMapInner>,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    if this.is_null() || pp_unk.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let attrs = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.get_live(inner.doc_epoch, inner.elem_id)
            .map(|n| n.attrs.clone())
            .unwrap_or_default()
    };
    std::ptr::write_unaligned(
        pp_unk,
        create_node_enum(Arc::clone(&inner.doc), inner.doc_epoch, attrs),
    );
    S_OK
}

fn named_map_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            nm_qi as *const () as usize,
            com_add_ref::<NamedMapInner> as *const () as usize,
            com_release::<NamedMapInner> as *const () as usize,
            disp_get_type_info_count::<NamedMapInner> as *const () as usize,
            disp_get_type_info::<NamedMapInner> as *const () as usize,
            disp_get_ids_of_names::<NamedMapInner> as *const () as usize,
            disp_invoke::<NamedMapInner> as *const () as usize,
            nm_get_named_item as *const () as usize,
            nm_set_named_item as *const () as usize,
            nm_remove_named_item as *const () as usize,
            nm_item as *const () as usize,
            nm_length as *const () as usize,
            nm_get_qualified_item as *const () as usize,
            nm_remove_qualified_item as *const () as usize,
            nm_next_node as *const () as usize,
            nm_reset as *const () as usize,
            nm_new_enum as *const () as usize,
        ]
    })
}

fn create_named_map(doc: SharedDoc, doc_epoch: u64, elem_id: NodeId) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        named_map_vtbl(),
        NamedMapInner {
            doc,
            doc_epoch,
            elem_id,
            pos: Mutex::new(0),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IXMLDOMNode methods (slots 0..43 shared by all DOM node types)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn node_qi(
    this: *mut ComObj<DomNodeInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    let kind = ComObj::inner(this).kind;
    match kind {
        NODE_DOCUMENT => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_IDispatch,
                IID_IXMLDOMNode,
                IID_IXMLDOMDocument,
                IID_IXMLDOMDocument2,
                IID_IXMLDOMDocument3,
            ],
        ),
        NODE_ELEMENT => qi_helper(
            this,
            riid,
            ppv,
            &[IID_IDispatch, IID_IXMLDOMNode, IID_IXMLDOMElement],
        ),
        NODE_ATTRIBUTE => qi_helper(
            this,
            riid,
            ppv,
            &[IID_IDispatch, IID_IXMLDOMNode, IID_IXMLDOMAttribute],
        ),
        NODE_TEXT => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_IDispatch,
                IID_IXMLDOMNode,
                IID_IXMLDOMCharacterData,
                IID_IXMLDOMText,
            ],
        ),
        NODE_CDATA_SECTION => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_IDispatch,
                IID_IXMLDOMNode,
                IID_IXMLDOMCharacterData,
                IID_IXMLDOMText,
                IID_IXMLDOMCDATASection,
            ],
        ),
        NODE_COMMENT => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_IDispatch,
                IID_IXMLDOMNode,
                IID_IXMLDOMCharacterData,
                IID_IXMLDOMComment,
            ],
        ),
        NODE_PROCESSING_INSTRUCTION => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_IDispatch,
                IID_IXMLDOMNode,
                IID_IXMLDOMProcessingInstruction,
            ],
        ),
        NODE_DOCUMENT_FRAGMENT => qi_helper(
            this,
            riid,
            ppv,
            &[IID_IDispatch, IID_IXMLDOMNode, IID_IXMLDOMDocumentFragment],
        ),
        NODE_DOCUMENT_TYPE => qi_helper(
            this,
            riid,
            ppv,
            &[IID_IDispatch, IID_IXMLDOMNode, IID_IXMLDOMDocumentType],
        ),
        NODE_ENTITY_REFERENCE => qi_helper(
            this,
            riid,
            ppv,
            &[IID_IDispatch, IID_IXMLDOMNode, IID_IXMLDOMEntityReference],
        ),
        _ => qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IXMLDOMNode]),
    }
}

unsafe extern "win64" fn node_get_name(
    this: *mut ComObj<DomNodeInner>,
    pout: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let name = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.get_live(inner.doc_epoch, inner.node_id) else {
            write_null_out(pout);
            return E_FAIL;
        };
        n.name.clone()
    };
    std::ptr::write_unaligned(pout, alloc_bstr_str(&name));
    S_OK
}

unsafe extern "win64" fn node_get_value(
    this: *mut ComObj<DomNodeInner>,
    pvar: *mut u8,
) -> HRESULT {
    if this.is_null() || pvar.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let val = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.get_live(inner.doc_epoch, inner.node_id) else {
            write_variant_null(pvar);
            return E_FAIL;
        };
        match n.kind {
            NODE_TEXT | NODE_CDATA_SECTION | NODE_ATTRIBUTE | NODE_COMMENT
            | NODE_PROCESSING_INSTRUCTION => Some(n.value.clone()),
            _ => None,
        }
    };
    match val {
        Some(s) => write_variant_bstr(pvar, &s),
        None => {
            write_variant_null(pvar);
            S_FALSE
        }
    }
}

unsafe extern "win64" fn node_put_value(
    this: *mut ComObj<DomNodeInner>,
    var: *const u8,
) -> HRESULT {
    if this.is_null() || var.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let s = variant_to_string(var).unwrap_or_default();
    let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(n) = d.get_live_mut(inner.doc_epoch, inner.node_id) else {
        return E_FAIL;
    };
    match n.kind {
        NODE_TEXT | NODE_CDATA_SECTION | NODE_ATTRIBUTE | NODE_COMMENT
        | NODE_PROCESSING_INSTRUCTION => {
            n.value = s;
            S_OK
        }
        _ => E_FAIL,
    }
}

unsafe extern "win64" fn node_get_type(
    this: *mut ComObj<DomNodeInner>,
    pout: *mut i32,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pout, ComObj::inner(this).kind);
    S_OK
}

unsafe extern "win64" fn node_get_parent(
    this: *mut ComObj<DomNodeInner>,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let found = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.get_live(inner.doc_epoch, inner.node_id)
            .and_then(|n| {
                if n.kind == NODE_ATTRIBUTE {
                    None
                } else {
                    n.parent
                }
            })
            .map(|p| (p, d.doc_epoch))
    };
    let Some((p, epoch)) = found else {
        return S_FALSE;
    };
    let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, p) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_out, w);
    S_OK
}

unsafe extern "win64" fn node_get_child_nodes(
    this: *mut ComObj<DomNodeInner>,
    pp_list: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_list);
    if this.is_null() || pp_list.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let (epoch, children) = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.get_live(inner.doc_epoch, inner.node_id) else {
            return E_FAIL;
        };
        (d.doc_epoch, n.children.clone())
    };
    std::ptr::write_unaligned(
        pp_list,
        create_node_list(Arc::clone(&inner.doc), epoch, children),
    );
    S_OK
}

unsafe extern "win64" fn node_get_first_child(
    this: *mut ComObj<DomNodeInner>,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let first = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.get_live(inner.doc_epoch, inner.node_id)
            .and_then(|n| n.children.first().copied())
            .map(|id| (id, d.doc_epoch))
    };
    let Some((id, epoch)) = first else {
        return S_FALSE;
    };
    let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_out, w);
    S_OK
}

unsafe extern "win64" fn node_get_last_child(
    this: *mut ComObj<DomNodeInner>,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let last = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.get_live(inner.doc_epoch, inner.node_id)
            .and_then(|n| n.children.last().copied())
            .map(|id| (id, d.doc_epoch))
    };
    let Some((id, epoch)) = last else {
        return S_FALSE;
    };
    let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_out, w);
    S_OK
}

unsafe extern "win64" fn node_get_prev_sibling(
    this: *mut ComObj<DomNodeInner>,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let prev = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            return S_FALSE;
        }
        d.sibling_prev(inner.node_id).map(|id| (id, d.doc_epoch))
    };
    let Some((id, epoch)) = prev else {
        return S_FALSE;
    };
    let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_out, w);
    S_OK
}

unsafe extern "win64" fn node_get_next_sibling(
    this: *mut ComObj<DomNodeInner>,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let next = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            return S_FALSE;
        }
        d.sibling_next(inner.node_id).map(|id| (id, d.doc_epoch))
    };
    let Some((id, epoch)) = next else {
        return S_FALSE;
    };
    let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_out, w);
    S_OK
}

unsafe extern "win64" fn node_get_attributes(
    this: *mut ComObj<DomNodeInner>,
    pp_map: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_map);
    if this.is_null() || pp_map.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if inner.kind != NODE_ELEMENT {
        return S_FALSE;
    }
    let epoch = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            return S_FALSE;
        }
        d.doc_epoch
    };
    std::ptr::write_unaligned(
        pp_map,
        create_named_map(Arc::clone(&inner.doc), epoch, inner.node_id),
    );
    S_OK
}

unsafe extern "win64" fn node_insert_before(
    this: *mut ComObj<DomNodeInner>,
    new_node: *mut c_void,
    ref_var: *const u8,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || new_node.is_null() {
        return E_INVALIDARG;
    }
    let Some((src_doc, src_epoch, child_id, _)) = extract_node_inner(new_node) else {
        return E_INVALIDARG;
    };
    let inner = ComObj::inner(this);
    if !Arc::ptr_eq(&inner.doc, &src_doc) {
        return E_INVALIDARG;
    }
    let ref_target = if !ref_var.is_null() {
        let vt = std::ptr::read_unaligned(ref_var as *const u16);
        if vt == VT_DISPATCH || vt == VT_UNKNOWN {
            let p = std::ptr::read_unaligned(ref_var.add(8) as *const *mut c_void);
            if p.is_null() {
                None
            } else {
                let Some((ref_doc, ref_epoch, ref_id, _)) = extract_node_inner(p) else {
                    return E_INVALIDARG;
                };
                if !Arc::ptr_eq(&inner.doc, &ref_doc) {
                    return E_INVALIDARG;
                }
                Some((ref_epoch, ref_id))
            }
        } else {
            None
        }
    } else {
        None
    };
    let epoch = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) || !d.is_live_node(src_epoch, child_id) {
            return E_INVALIDARG;
        }
        let ref_id = if let Some((ref_epoch, rid)) = ref_target {
            if !d.is_live_node(ref_epoch, rid) {
                return E_INVALIDARG;
            }
            Some(rid)
        } else {
            None
        };
        match d.try_insert_before(inner.node_id, child_id, ref_id) {
            Ok(()) => d.doc_epoch,
            Err(DomMutateError::InvalidAtRootLevel) => return XML_E_INVALIDATROOTLEVEL,
            Err(DomMutateError::Invalid) => return E_FAIL,
        }
    };
    if !pp_out.is_null() {
        if let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, child_id) {
            std::ptr::write_unaligned(pp_out, w);
        }
    }
    S_OK
}

unsafe extern "win64" fn node_replace_child(
    this: *mut ComObj<DomNodeInner>,
    new_node: *mut c_void,
    old_node: *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || new_node.is_null() || old_node.is_null() {
        return E_INVALIDARG;
    }
    let Some((d1, e1, new_id, _)) = extract_node_inner(new_node) else {
        return E_INVALIDARG;
    };
    let Some((d2, e2, old_id, _)) = extract_node_inner(old_node) else {
        return E_INVALIDARG;
    };
    let inner = ComObj::inner(this);
    if !Arc::ptr_eq(&inner.doc, &d1) || !Arc::ptr_eq(&inner.doc, &d2) {
        return E_INVALIDARG;
    }
    let epoch = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id)
            || !d.is_live_node(e1, new_id)
            || !d.is_live_node(e2, old_id)
        {
            return E_INVALIDARG;
        }
        match d.try_replace_child(inner.node_id, new_id, old_id) {
            Ok(()) => d.doc_epoch,
            Err(DomMutateError::InvalidAtRootLevel) => return XML_E_INVALIDATROOTLEVEL,
            Err(DomMutateError::Invalid) => return E_INVALIDARG,
        }
    };
    if !pp_out.is_null() {
        if let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, old_id) {
            std::ptr::write_unaligned(pp_out, w);
        }
    }
    S_OK
}

unsafe extern "win64" fn node_remove_child(
    this: *mut ComObj<DomNodeInner>,
    child: *mut c_void,
    pp_old: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_old);
    if this.is_null() || child.is_null() {
        return E_INVALIDARG;
    }
    let Some((src_doc, src_epoch, cid, _)) = extract_node_inner(child) else {
        return E_INVALIDARG;
    };
    let inner = ComObj::inner(this);
    if !Arc::ptr_eq(&inner.doc, &src_doc) {
        return E_INVALIDARG;
    }
    let (ok, epoch) = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) || !d.is_live_node(src_epoch, cid) {
            return E_INVALIDARG;
        }
        (d.remove_child(inner.node_id, cid), d.doc_epoch)
    };
    if !ok {
        return E_INVALIDARG;
    }
    if !pp_old.is_null() {
        if let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, cid) {
            std::ptr::write_unaligned(pp_old, w);
        }
    }
    S_OK
}

unsafe extern "win64" fn node_append_child(
    this: *mut ComObj<DomNodeInner>,
    new_node: *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || new_node.is_null() {
        return E_INVALIDARG;
    }
    let Some((src_doc, src_epoch, cid, _)) = extract_node_inner(new_node) else {
        return E_INVALIDARG;
    };
    let inner = ComObj::inner(this);
    if !Arc::ptr_eq(&inner.doc, &src_doc) {
        return E_INVALIDARG;
    }
    let epoch = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) || !d.is_live_node(src_epoch, cid) {
            return E_INVALIDARG;
        }
        match d.try_append_child(inner.node_id, cid) {
            Ok(()) => d.doc_epoch,
            Err(DomMutateError::InvalidAtRootLevel) => return XML_E_INVALIDATROOTLEVEL,
            Err(DomMutateError::Invalid) => return E_FAIL,
        }
    };
    if !pp_out.is_null() {
        if let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, cid) {
            std::ptr::write_unaligned(pp_out, w);
        }
    }
    S_OK
}

unsafe extern "win64" fn node_has_child_nodes(
    this: *mut ComObj<DomNodeInner>,
    pbool: *mut i16,
) -> HRESULT {
    if this.is_null() || pbool.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let has = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.get_live(inner.doc_epoch, inner.node_id)
            .is_some_and(|n| !n.children.is_empty())
    };
    std::ptr::write_unaligned(pbool, if has { VARIANT_TRUE } else { VARIANT_FALSE });
    if has { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn node_get_owner_doc(
    this: *mut ComObj<DomNodeInner>,
    pp_doc: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_doc);
    if this.is_null() || pp_doc.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if inner.kind == NODE_DOCUMENT {
        return S_FALSE;
    }
    std::ptr::write_unaligned(pp_doc, create_node_wrapper(Arc::clone(&inner.doc), 0));
    S_OK
}

unsafe extern "win64" fn node_clone_node(
    this: *mut ComObj<DomNodeInner>,
    deep: i16,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let copied = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            return E_FAIL;
        }
        d.clone_node(inner.node_id, deep != 0)
            .map(|id| (id, d.doc_epoch))
    };
    let (id, epoch) = match copied {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, id) else {
        return E_FAIL;
    };
    std::ptr::write_unaligned(pp_out, w);
    S_OK
}

unsafe extern "win64" fn node_get_type_string(
    this: *mut ComObj<DomNodeInner>,
    pout: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let ts = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.get_live(inner.doc_epoch, inner.node_id) else {
            write_null_out(pout);
            return E_FAIL;
        };
        n.node_type_string()
    };
    std::ptr::write_unaligned(pout, alloc_bstr_str(ts));
    S_OK
}

unsafe extern "win64" fn node_get_text(
    this: *mut ComObj<DomNodeInner>,
    pout: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let txt = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            write_null_out(pout);
            return E_FAIL;
        }
        d.text_content(inner.node_id)
    };
    std::ptr::write_unaligned(pout, alloc_bstr_str(&txt));
    S_OK
}

unsafe extern "win64" fn node_put_text(
    this: *mut ComObj<DomNodeInner>,
    text: *const u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = if text.is_null() {
        String::new()
    } else {
        from_wide(text)
    };
    let inner = ComObj::inner(this);
    let ok = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            return E_FAIL;
        }
        d.set_text_content(inner.node_id, &s)
    };
    ok.map_or_else(|hr| hr, |()| S_OK)
}

unsafe extern "win64" fn node_get_specified(
    _this: *mut ComObj<DomNodeInner>,
    pbool: *mut i16,
) -> HRESULT {
    if pbool.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pbool, VARIANT_TRUE);
    S_OK
}

unsafe extern "win64" fn node_get_definition(
    _this: *mut ComObj<DomNodeInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    S_FALSE
}

unsafe extern "win64" fn node_get_typed_value(
    this: *mut ComObj<DomNodeInner>,
    pvar: *mut u8,
) -> HRESULT {
    if this.is_null() || pvar.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let txt = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            write_variant_null(pvar);
            return E_FAIL;
        }
        d.text_content(inner.node_id)
    };
    write_variant_bstr(pvar, &txt)
}

unsafe extern "win64" fn node_put_typed_value(
    this: *mut ComObj<DomNodeInner>,
    var: *const u8,
) -> HRESULT {
    if this.is_null() || var.is_null() {
        return E_INVALIDARG;
    }
    let s = variant_to_string(var).unwrap_or_default();
    let inner = ComObj::inner(this);
    let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    if !d.is_live_node(inner.doc_epoch, inner.node_id) {
        return E_FAIL;
    }
    d.set_text_content(inner.node_id, &s).map_or_else(|hr| hr, |()| S_OK)
}

unsafe extern "win64" fn node_get_data_type(
    _this: *mut ComObj<DomNodeInner>,
    pvar: *mut u8,
) -> HRESULT {
    write_variant_null(pvar);
    S_FALSE
}

unsafe extern "win64" fn node_put_data_type(
    _this: *mut ComObj<DomNodeInner>,
    _dt: *const u16,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn node_get_xml(
    this: *mut ComObj<DomNodeInner>,
    pout: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let xml = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            write_null_out(pout);
            return E_FAIL;
        }
        d.serialize_node(inner.node_id)
    };
    std::ptr::write_unaligned(pout, alloc_bstr_str(&xml));
    S_OK
}

unsafe extern "win64" fn node_transform_node(
    _this: *mut ComObj<DomNodeInner>,
    _stylesheet: *mut c_void,
    pout: *mut *mut u16,
) -> HRESULT {
    if !pout.is_null() {
        std::ptr::write_unaligned(pout, std::ptr::null_mut());
    }
    E_NOTIMPL
}

unsafe extern "win64" fn node_select_nodes(
    this: *mut ComObj<DomNodeInner>,
    expr: *const u16,
    pp_list: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_list);
    if this.is_null() || expr.is_null() || pp_list.is_null() {
        return E_INVALIDARG;
    }
    let query = from_wide(expr);
    let inner = ComObj::inner(this);
    let result = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            return E_FAIL;
        }
        d.select_nodes(inner.node_id, &query)
            .map(|ids| (d.doc_epoch, ids))
    };
    match result {
        Ok((epoch, ids)) => {
            std::ptr::write_unaligned(
                pp_list,
                create_node_list(Arc::clone(&inner.doc), epoch, ids),
            );
            S_OK
        }
        Err(_) => E_FAIL,
    }
}

unsafe extern "win64" fn node_select_single_node(
    this: *mut ComObj<DomNodeInner>,
    expr: *const u16,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_node);
    if this.is_null() || expr.is_null() || pp_node.is_null() {
        return E_INVALIDARG;
    }
    let query = from_wide(expr);
    let inner = ComObj::inner(this);
    let result = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            return E_FAIL;
        }
        d.select_single_node(inner.node_id, &query)
            .map(|opt| opt.map(|id| (d.doc_epoch, id)))
    };
    match result {
        Ok(Some((epoch, id))) => {
            let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, id) else {
                return S_FALSE;
            };
            std::ptr::write_unaligned(pp_node, w);
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(_) => E_FAIL,
    }
}

unsafe extern "win64" fn node_get_parsed(
    _this: *mut ComObj<DomNodeInner>,
    pbool: *mut i16,
) -> HRESULT {
    if pbool.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pbool, VARIANT_TRUE);
    S_OK
}

unsafe extern "win64" fn node_get_namespace_uri(
    this: *mut ComObj<DomNodeInner>,
    pout: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let uri = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.get_live(inner.doc_epoch, inner.node_id) else {
            write_null_out(pout);
            return E_FAIL;
        };
        n.namespace_uri.clone()
    };
    std::ptr::write_unaligned(pout, alloc_bstr_str(&uri));
    if uri.is_empty() { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn node_get_prefix(
    this: *mut ComObj<DomNodeInner>,
    pout: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let pfx = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.get_live(inner.doc_epoch, inner.node_id) else {
            write_null_out(pout);
            return E_FAIL;
        };
        n.prefix().to_string()
    };
    std::ptr::write_unaligned(pout, alloc_bstr_str(&pfx));
    if pfx.is_empty() { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn node_get_base_name(
    this: *mut ComObj<DomNodeInner>,
    pout: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let base = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.get_live(inner.doc_epoch, inner.node_id) else {
            write_null_out(pout);
            return E_FAIL;
        };
        n.base_name().to_string()
    };
    std::ptr::write_unaligned(pout, alloc_bstr_str(&base));
    if base.is_empty() { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn node_transform_to_object(
    _this: *mut ComObj<DomNodeInner>,
    _stylesheet: *mut c_void,
    _out_obj: *const u8,
) -> HRESULT {
    E_NOTIMPL
}

macro_rules! node_vtbl_prefix {
    () => {
        [
            node_qi as *const () as usize,                                  // 0
            com_add_ref::<DomNodeInner> as *const () as usize,              // 1
            com_release::<DomNodeInner> as *const () as usize,              // 2
            disp_get_type_info_count::<DomNodeInner> as *const () as usize, // 3
            disp_get_type_info::<DomNodeInner> as *const () as usize,       // 4
            disp_get_ids_of_names::<DomNodeInner> as *const () as usize,    // 5
            disp_invoke::<DomNodeInner> as *const () as usize,              // 6
            node_get_name as *const () as usize,                            // 7
            node_get_value as *const () as usize,                           // 8
            node_put_value as *const () as usize,                           // 9
            node_get_type as *const () as usize,                            // 10
            node_get_parent as *const () as usize,                          // 11
            node_get_child_nodes as *const () as usize,                     // 12
            node_get_first_child as *const () as usize,                     // 13
            node_get_last_child as *const () as usize,                      // 14
            node_get_prev_sibling as *const () as usize,                    // 15
            node_get_next_sibling as *const () as usize,                    // 16
            node_get_attributes as *const () as usize,                      // 17
            node_insert_before as *const () as usize,                       // 18
            node_replace_child as *const () as usize,                       // 19
            node_remove_child as *const () as usize,                        // 20
            node_append_child as *const () as usize,                        // 21
            node_has_child_nodes as *const () as usize,                     // 22
            node_get_owner_doc as *const () as usize,                       // 23
            node_clone_node as *const () as usize,                          // 24
            node_get_type_string as *const () as usize,                     // 25
            node_get_text as *const () as usize,                            // 26
            node_put_text as *const () as usize,                            // 27
            node_get_specified as *const () as usize,                       // 28
            node_get_definition as *const () as usize,                      // 29
            node_get_typed_value as *const () as usize,                     // 30
            node_put_typed_value as *const () as usize,                     // 31
            node_get_data_type as *const () as usize,                       // 32
            node_put_data_type as *const () as usize,                       // 33
            node_get_xml as *const () as usize,                             // 34
            node_transform_node as *const () as usize,                      // 35
            node_select_nodes as *const () as usize,                        // 36
            node_select_single_node as *const () as usize,                  // 37
            node_get_parsed as *const () as usize,                          // 38
            node_get_namespace_uri as *const () as usize,                   // 39
            node_get_prefix as *const () as usize,                          // 40
            node_get_base_name as *const () as usize,                       // 41
            node_transform_to_object as *const () as usize,                 // 42
        ]
    };
}

fn dom_node_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 43]> = OnceLock::new();
    register_vtable_once(&VTBL, || node_vtbl_prefix!())
}

// ---------------------------------------------------------------------------
// IXMLDOMElement (slots 43..52)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn elem_get_attribute(
    this: *mut ComObj<DomNodeInner>,
    name: *const u16,
    pvar: *mut u8,
) -> HRESULT {
    if this.is_null() || name.is_null() || pvar.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(name);
    let inner = ComObj::inner(this);
    let val = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            write_variant_null(pvar);
            return E_FAIL;
        }
        d.get_attribute(inner.node_id, &key).map(|s| s.to_string())
    };
    match val {
        Some(s) => write_variant_bstr(pvar, &s),
        None => {
            write_variant_null(pvar);
            S_FALSE
        }
    }
}

unsafe extern "win64" fn elem_set_attribute(
    this: *mut ComObj<DomNodeInner>,
    name: *const u16,
    var: *const u8,
) -> HRESULT {
    if this.is_null() || name.is_null() || var.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(name);
    let val = variant_to_string(var).unwrap_or_default();
    let inner = ComObj::inner(this);
    let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    if !d.is_live_node(inner.doc_epoch, inner.node_id) {
        return E_FAIL;
    }
    d.set_attribute(inner.node_id, &key, &val).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn elem_remove_attribute(
    this: *mut ComObj<DomNodeInner>,
    name: *const u16,
) -> HRESULT {
    if this.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(name);
    let inner = ComObj::inner(this);
    let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    if !d.is_live_node(inner.doc_epoch, inner.node_id) {
        return E_FAIL;
    }
    let _ = d.remove_attribute(inner.node_id, &key);
    S_OK
}

unsafe extern "win64" fn elem_get_attribute_node(
    this: *mut ComObj<DomNodeInner>,
    name: *const u16,
    pp_attr: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_attr);
    if this.is_null() || name.is_null() || pp_attr.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(name);
    let inner = ComObj::inner(this);
    let found = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            return E_FAIL;
        }
        d.get_attribute_node(inner.node_id, &key)
            .map(|id| (id, d.doc_epoch))
    };
    let Some((id, epoch)) = found else {
        return S_FALSE;
    };
    let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, id) else {
        return S_FALSE;
    };
    std::ptr::write_unaligned(pp_attr, w);
    S_OK
}

unsafe extern "win64" fn elem_set_attribute_node(
    this: *mut ComObj<DomNodeInner>,
    attr: *mut c_void,
    pp_old: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_old);
    if this.is_null() || attr.is_null() {
        return E_INVALIDARG;
    }
    let Some((src_doc, src_epoch, aid, kind)) = extract_node_inner(attr) else {
        return E_INVALIDARG;
    };
    if kind != NODE_ATTRIBUTE {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if !Arc::ptr_eq(&inner.doc, &src_doc) {
        return E_INVALIDARG;
    }
    let (old, epoch) = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) || !d.is_live_node(src_epoch, aid) {
            return E_INVALIDARG;
        }
        match d.set_attribute_node(inner.node_id, aid) {
            Some(prev) => (prev, d.doc_epoch),
            None => return E_FAIL,
        }
    };
    if let Some(old_id) = old {
        if !pp_old.is_null() {
            if let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, old_id) {
                std::ptr::write_unaligned(pp_old, w);
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn elem_remove_attribute_node(
    this: *mut ComObj<DomNodeInner>,
    attr: *mut c_void,
    pp_old: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_old);
    if this.is_null() || attr.is_null() {
        return E_INVALIDARG;
    }
    let Some((src_doc, src_epoch, aid, _)) = extract_node_inner(attr) else {
        return E_INVALIDARG;
    };
    let inner = ComObj::inner(this);
    if !Arc::ptr_eq(&inner.doc, &src_doc) {
        return E_INVALIDARG;
    }
    let (ok, epoch) = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) || !d.is_live_node(src_epoch, aid) {
            return E_INVALIDARG;
        }
        let before = d.nodes[inner.node_id].attrs.len();
        d.nodes[inner.node_id].attrs.retain(|&x| x != aid);
        let removed = if d.nodes[inner.node_id].attrs.len() < before {
            d.nodes[aid].parent = None;
            true
        } else {
            false
        };
        (removed, d.doc_epoch)
    };
    if !ok {
        return E_INVALIDARG;
    }
    if !pp_old.is_null() {
        if let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, aid) {
            std::ptr::write_unaligned(pp_old, w);
        }
    }
    S_OK
}

unsafe extern "win64" fn elem_get_elements_by_tag_name(
    this: *mut ComObj<DomNodeInner>,
    tag: *const u16,
    pp_list: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_list);
    if this.is_null() || tag.is_null() || pp_list.is_null() {
        return E_INVALIDARG;
    }
    let t = from_wide(tag);
    let inner = ComObj::inner(this);
    let (epoch, ids) = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            return E_FAIL;
        }
        (d.doc_epoch, d.get_elements_by_tag_name(inner.node_id, &t))
    };
    std::ptr::write_unaligned(
        pp_list,
        create_node_list(Arc::clone(&inner.doc), epoch, ids),
    );
    S_OK
}

unsafe extern "win64" fn elem_normalize(this: *mut ComObj<DomNodeInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    if !d.is_live_node(inner.doc_epoch, inner.node_id) {
        return E_FAIL;
    }
    d.normalize_element(inner.node_id);
    S_OK
}

fn dom_elem_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 52]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let p = node_vtbl_prefix!();
        let mut t = [0usize; 52];
        t[..43].copy_from_slice(&p);
        t[43] = node_get_name as *const () as usize;               // get_tagName
        t[44] = elem_get_attribute as *const () as usize;          // getAttribute
        t[45] = elem_set_attribute as *const () as usize;          // setAttribute
        t[46] = elem_remove_attribute as *const () as usize;       // removeAttribute
        t[47] = elem_get_attribute_node as *const () as usize;     // getAttributeNode
        t[48] = elem_set_attribute_node as *const () as usize;     // setAttributeNode
        t[49] = elem_remove_attribute_node as *const () as usize;  // removeAttributeNode
        t[50] = elem_get_elements_by_tag_name as *const () as usize; // getElementsByTagName
        t[51] = elem_normalize as *const () as usize;              // normalize
        t
    })
}

// ---------------------------------------------------------------------------
// IXMLDOMAttribute (slots 43..46) & IXMLDOMProcessingInstruction (slots 43..46)
// ---------------------------------------------------------------------------

fn dom_attr_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 46]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let p = node_vtbl_prefix!();
        let mut t = [0usize; 46];
        t[..43].copy_from_slice(&p);
        t[43] = node_get_name as *const () as usize;  // get_name
        t[44] = node_get_value as *const () as usize; // get_value
        t[45] = node_put_value as *const () as usize; // put_value
        t
    })
}

fn dom_pi_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 46]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let p = node_vtbl_prefix!();
        let mut t = [0usize; 46];
        t[..43].copy_from_slice(&p);
        t[43] = node_get_name as *const () as usize; // get_target
        t[44] = node_get_text as *const () as usize; // get_data
        t[45] = node_put_text as *const () as usize; // put_data
        t
    })
}

// ---------------------------------------------------------------------------
// IXMLDOMDocumentType (slots 43..46: get_name, get_entities, get_notations)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn doctype_get_empty_map(
    this: *mut ComObj<DomNodeInner>,
    pp_map: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_map);
    if this.is_null() || pp_map.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let epoch = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        if !d.is_live_node(inner.doc_epoch, inner.node_id) {
            return E_FAIL;
        }
        d.doc_epoch
    };
    std::ptr::write_unaligned(
        pp_map,
        create_named_map(Arc::clone(&inner.doc), epoch, inner.node_id),
    );
    S_OK
}

fn dom_doctype_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 46]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let p = node_vtbl_prefix!();
        let mut t = [0usize; 46];
        t[..43].copy_from_slice(&p);
        t[43] = node_get_name as *const () as usize;         // get_name
        t[44] = doctype_get_empty_map as *const () as usize; // get_entities
        t[45] = doctype_get_empty_map as *const () as usize; // get_notations
        t
    })
}

// ---------------------------------------------------------------------------
// IXMLDOMCharacterData / Text / Comment / CDATASection (slots 43..52)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn char_get_length(
    this: *mut ComObj<DomNodeInner>,
    plen: *mut i32,
) -> HRESULT {
    if this.is_null() || plen.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let len = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.get_live(inner.doc_epoch, inner.node_id) else {
            return E_FAIL;
        };
        n.value.encode_utf16().count()
    };
    std::ptr::write_unaligned(plen, len as i32);
    S_OK
}

unsafe extern "win64" fn char_substring(
    this: *mut ComObj<DomNodeInner>,
    offset: i32,
    count: i32,
    pout: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pout.is_null() || offset < 0 || count < 0 {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let sub: String = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.get_live(inner.doc_epoch, inner.node_id) else {
            write_null_out(pout);
            return E_FAIL;
        };
        let units: Vec<u16> = n.value.encode_utf16().collect();
        let start = (offset as usize).min(units.len());
        let end = start.saturating_add(count as usize).min(units.len());
        String::from_utf16_lossy(&units[start..end])
    };
    std::ptr::write_unaligned(pout, alloc_bstr_str(&sub));
    S_OK
}

unsafe extern "win64" fn char_append(
    this: *mut ComObj<DomNodeInner>,
    data: *const u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if data.is_null() {
        return S_OK;
    }
    let extra = from_wide(data);
    let inner = ComObj::inner(this);
    let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(n) = d.get_live_mut(inner.doc_epoch, inner.node_id) else {
        return E_FAIL;
    };
    n.value.push_str(&extra);
    S_OK
}

unsafe extern "win64" fn char_insert(
    this: *mut ComObj<DomNodeInner>,
    offset: i32,
    data: *const u16,
) -> HRESULT {
    if this.is_null() || offset < 0 {
        return E_INVALIDARG;
    }
    let ins = if data.is_null() {
        String::new()
    } else {
        from_wide(data)
    };
    let inner = ComObj::inner(this);
    let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(n) = d.get_live_mut(inner.doc_epoch, inner.node_id) else {
        return E_FAIL;
    };
    let mut units: Vec<u16> = n.value.encode_utf16().collect();
    let off = (offset as usize).min(units.len());
    let ins_u: Vec<u16> = ins.encode_utf16().collect();
    units.splice(off..off, ins_u);
    n.value = String::from_utf16_lossy(&units);
    S_OK
}

unsafe extern "win64" fn char_delete(
    this: *mut ComObj<DomNodeInner>,
    offset: i32,
    count: i32,
) -> HRESULT {
    if this.is_null() || offset < 0 || count < 0 {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(n) = d.get_live_mut(inner.doc_epoch, inner.node_id) else {
        return E_FAIL;
    };
    let mut units: Vec<u16> = n.value.encode_utf16().collect();
    let start = (offset as usize).min(units.len());
    let end = start.saturating_add(count as usize).min(units.len());
    units.drain(start..end);
    n.value = String::from_utf16_lossy(&units);
    S_OK
}

unsafe extern "win64" fn char_replace(
    this: *mut ComObj<DomNodeInner>,
    offset: i32,
    count: i32,
    data: *const u16,
) -> HRESULT {
    if this.is_null() || offset < 0 || count < 0 {
        return E_INVALIDARG;
    }
    let rep = if data.is_null() {
        String::new()
    } else {
        from_wide(data)
    };
    let inner = ComObj::inner(this);
    let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(n) = d.get_live_mut(inner.doc_epoch, inner.node_id) else {
        return E_FAIL;
    };
    let mut units: Vec<u16> = n.value.encode_utf16().collect();
    let start = (offset as usize).min(units.len());
    let end = start.saturating_add(count as usize).min(units.len());
    let rep_u: Vec<u16> = rep.encode_utf16().collect();
    units.splice(start..end, rep_u);
    n.value = String::from_utf16_lossy(&units);
    S_OK
}

unsafe extern "win64" fn text_split_text(
    this: *mut ComObj<DomNodeInner>,
    offset: i32,
    pp_new: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_new);
    if this.is_null() || pp_new.is_null() || offset < 0 {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let (new_id, epoch) = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        let (units, parent, kind, name) = {
            let Some(n) = d.get_live(inner.doc_epoch, inner.node_id) else {
                return E_FAIL;
            };
            (
                n.value.encode_utf16().collect::<Vec<u16>>(),
                n.parent,
                n.kind,
                n.name.clone(),
            )
        };
        if (offset as usize) > units.len() {
            return E_INVALIDARG;
        }
        let left = String::from_utf16_lossy(&units[..offset as usize]);
        let right = String::from_utf16_lossy(&units[offset as usize..]);
        let nid = match d.alloc_node(kind, name, right, String::new()) {
            Ok(id) => id,
            Err(hr) => return hr,
        };
        d.nodes[inner.node_id].value = left;
        if let Some(pid) = parent {
            let next_sib = d.sibling_next(inner.node_id);
            d.insert_before(pid, nid, next_sib);
        }
        (nid, d.doc_epoch)
    };
    let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, new_id) else {
        return E_FAIL;
    };
    std::ptr::write_unaligned(pp_new, w);
    S_OK
}

fn dom_text_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 52]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let p = node_vtbl_prefix!();
        let mut t = [0usize; 52];
        t[..43].copy_from_slice(&p);
        t[43] = node_get_text as *const () as usize;   // get_data
        t[44] = node_put_text as *const () as usize;   // put_data
        t[45] = char_get_length as *const () as usize; // get_length
        t[46] = char_substring as *const () as usize;  // substringData
        t[47] = char_append as *const () as usize;     // appendData
        t[48] = char_insert as *const () as usize;     // insertData
        t[49] = char_delete as *const () as usize;     // deleteData
        t[50] = char_replace as *const () as usize;    // replaceData
        t[51] = text_split_text as *const () as usize; // splitText
        t
    })
}

// ---------------------------------------------------------------------------
// IXMLDOMDocument / IXMLDOMDocument2 / IXMLDOMDocument3 (slots 43..84)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn doc_get_doctype(
    this: *mut ComObj<DomNodeInner>,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let dt = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.nodes[0]
            .children
            .iter()
            .copied()
            .find(|&cid| d.nodes[cid].kind == NODE_DOCUMENT_TYPE)
            .map(|id| (id, d.doc_epoch))
    };
    let Some((id, epoch)) = dt else {
        return S_FALSE;
    };
    pp_out.write_unaligned(create_node_wrapper_for_snapshot(inner.doc.clone(), epoch, id, NODE_DOCUMENT_TYPE));
    S_OK
}

unsafe extern "win64" fn doc_get_impl(
    _this: *mut ComObj<DomNodeInner>,
    pp_impl: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_impl);
    if pp_impl.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_impl, create_dom_impl());
    S_OK
}

unsafe extern "win64" fn doc_get_doc_element(
    this: *mut ComObj<DomNodeInner>,
    pp_elem: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_elem);
    if this.is_null() || pp_elem.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let el = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.document_element().map(|id| (id, d.doc_epoch))
    };
    let Some((id, epoch)) = el else {
        return S_FALSE;
    };
    pp_elem.write_unaligned(create_node_wrapper_for_snapshot(inner.doc.clone(), epoch, id, NODE_ELEMENT));
    S_OK
}

unsafe extern "win64" fn doc_putref_doc_element(
    this: *mut ComObj<DomNodeInner>,
    elem: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if elem.is_null() {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        return d.set_document_element(None).map_or_else(|_| E_FAIL, |()| S_OK);
    }
    let Some((src_doc, src_epoch, eid, kind)) = extract_node_inner(elem) else {
        return E_INVALIDARG;
    };
    if kind != NODE_ELEMENT || !Arc::ptr_eq(&inner.doc, &src_doc) {
        return E_INVALIDARG;
    }
    let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    if !d.is_live_node(src_epoch, eid) {
        return E_INVALIDARG;
    }
    match d.set_document_element(Some(eid)) {
        Ok(()) => S_OK,
        Err(DomMutateError::InvalidAtRootLevel) => XML_E_INVALIDATROOTLEVEL,
        Err(DomMutateError::Invalid) => E_FAIL,
    }
}

unsafe fn new_dom_node(
    inner: &DomNodeInner,
    kind: i32,
    name: String,
    value: String,
    uri: String,
    output: *mut *mut c_void,
) -> HRESULT {
    let (id, epoch) = {
        let mut d = crate::thread::defer_lock(&inner.doc);
        match d.alloc_node(kind, name, value, uri) {
            Ok(id) => (id, d.doc_epoch),
            Err(hr) => return hr,
        }
    };
    let node = create_node_wrapper_for_snapshot(inner.doc.clone(), epoch, id, kind);
    output.write_unaligned(node);
    S_OK
}

unsafe extern "win64" fn doc_create_element(
    this: *mut ComObj<DomNodeInner>,
    tag: *const u16,
    pp_elem: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_elem);
    if this.is_null() || tag.is_null() || pp_elem.is_null() {
        return E_INVALIDARG;
    }
    let name = from_wide(tag);
    if name.is_empty() {
        return E_FAIL;
    }
    let inner = ComObj::inner(this);
    new_dom_node(inner, NODE_ELEMENT, name, String::new(), String::new(), pp_elem)
}

unsafe extern "win64" fn doc_create_fragment(
    this: *mut ComObj<DomNodeInner>,
    pp_frag: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_frag);
    if this.is_null() || pp_frag.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    new_dom_node(inner, NODE_DOCUMENT_FRAGMENT, "#document-fragment".into(), String::new(), String::new(), pp_frag)
}

unsafe extern "win64" fn doc_create_text(
    this: *mut ComObj<DomNodeInner>,
    data: *const u16,
    pp_text: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_text);
    if this.is_null() || pp_text.is_null() {
        return E_INVALIDARG;
    }
    let s = if data.is_null() { String::new() } else { from_wide(data) };
    let inner = ComObj::inner(this);
    new_dom_node(inner, NODE_TEXT, "#text".into(), s, String::new(), pp_text)
}

unsafe extern "win64" fn doc_create_comment(
    this: *mut ComObj<DomNodeInner>,
    data: *const u16,
    pp_cm: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_cm);
    if this.is_null() || pp_cm.is_null() {
        return E_INVALIDARG;
    }
    let s = if data.is_null() { String::new() } else { from_wide(data) };
    let inner = ComObj::inner(this);
    new_dom_node(inner, NODE_COMMENT, "#comment".into(), s, String::new(), pp_cm)
}

unsafe extern "win64" fn doc_create_cdata(
    this: *mut ComObj<DomNodeInner>,
    data: *const u16,
    pp_cd: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_cd);
    if this.is_null() || pp_cd.is_null() {
        return E_INVALIDARG;
    }
    let s = if data.is_null() { String::new() } else { from_wide(data) };
    let inner = ComObj::inner(this);
    new_dom_node(inner, NODE_CDATA_SECTION, "#cdata-section".into(), s, String::new(), pp_cd)
}

unsafe extern "win64" fn doc_create_pi(
    this: *mut ComObj<DomNodeInner>,
    target: *const u16,
    data: *const u16,
    pp_pi: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_pi);
    if this.is_null() || target.is_null() || pp_pi.is_null() {
        return E_INVALIDARG;
    }
    let t = from_wide(target);
    let s = if data.is_null() { String::new() } else { from_wide(data) };
    let inner = ComObj::inner(this);
    new_dom_node(inner, NODE_PROCESSING_INSTRUCTION, t, s, String::new(), pp_pi)
}

unsafe extern "win64" fn doc_create_attribute(
    this: *mut ComObj<DomNodeInner>,
    name: *const u16,
    pp_attr: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_attr);
    if this.is_null() || name.is_null() || pp_attr.is_null() {
        return E_INVALIDARG;
    }
    let n = from_wide(name);
    let inner = ComObj::inner(this);
    new_dom_node(inner, NODE_ATTRIBUTE, n, String::new(), String::new(), pp_attr)
}

unsafe extern "win64" fn doc_create_entity_ref(
    this: *mut ComObj<DomNodeInner>,
    name: *const u16,
    pp_er: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_er);
    if this.is_null() || name.is_null() || pp_er.is_null() {
        return E_INVALIDARG;
    }
    let n = from_wide(name);
    let inner = ComObj::inner(this);
    new_dom_node(inner, NODE_ENTITY_REFERENCE, n, String::new(), String::new(), pp_er)
}

unsafe extern "win64" fn doc_create_node(
    this: *mut ComObj<DomNodeInner>,
    type_var: *const u8,
    name: *const u16,
    ns_uri: *const u16,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_node);
    if this.is_null() || type_var.is_null() || pp_node.is_null() {
        return E_INVALIDARG;
    }
    let vt = std::ptr::read_unaligned(type_var as *const u16);
    let kind = match vt {
        VT_I2 => std::ptr::read_unaligned(type_var.add(8) as *const i16) as i32,
        VT_I4 => std::ptr::read_unaligned(type_var.add(8) as *const i32),
        VT_BSTR => {
            let s = variant_to_string(type_var).unwrap_or_default();
            match s.to_ascii_lowercase().as_str() {
                "element" => NODE_ELEMENT,
                "attribute" => NODE_ATTRIBUTE,
                "text" => NODE_TEXT,
                "cdatasection" => NODE_CDATA_SECTION,
                "comment" => NODE_COMMENT,
                "processinginstruction" => NODE_PROCESSING_INSTRUCTION,
                "documentfragment" => NODE_DOCUMENT_FRAGMENT,
                _ => return E_INVALIDARG,
            }
        }
        _ => return E_INVALIDARG,
    };
    let n = if name.is_null() {
        match kind {
            NODE_TEXT => "#text".to_string(),
            NODE_COMMENT => "#comment".to_string(),
            NODE_CDATA_SECTION => "#cdata-section".to_string(),
            NODE_DOCUMENT_FRAGMENT => "#document-fragment".to_string(),
            _ => String::new(),
        }
    } else {
        from_wide(name)
    };
    let uri = if ns_uri.is_null() {
        String::new()
    } else {
        from_wide(ns_uri)
    };
    let inner = ComObj::inner(this);
    new_dom_node(inner, kind, n, String::new(), uri, pp_node)
}

unsafe extern "win64" fn doc_node_from_id(
    this: *mut ComObj<DomNodeInner>,
    id_str: *const u16,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_node);
    if this.is_null() || id_str.is_null() || pp_node.is_null() {
        return E_INVALIDARG;
    }
    let target = from_wide(id_str);
    let inner = ComObj::inner(this);
    let found = {
        let d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.nodes.iter().find_map(|n| {
            if n.kind == NODE_ELEMENT
                && (d.get_attribute(n.id, "id") == Some(target.as_str())
                    || d.get_attribute(n.id, "xml:id") == Some(target.as_str()))
            {
                Some((n.id, d.doc_epoch))
            } else {
                None
            }
        })
    };
    let Some((id, epoch)) = found else {
        return S_FALSE;
    };
    pp_node.write_unaligned(create_node_wrapper_for_snapshot(inner.doc.clone(), epoch, id, NODE_ELEMENT));
    S_OK
}

unsafe extern "win64" fn doc_load(
    this: *mut ComObj<DomNodeInner>,
    source_var: *const u8,
    pbool: *mut i16,
) -> HRESULT {
    if this.is_null() || source_var.is_null() || pbool.is_null() {
        return E_INVALIDARG;
    }
    let Some(out) = crate::kernel32::guest::OutputBatch::capture([(
        pbool as usize,
        std::mem::size_of::<i16>(),
    )]) else {
        return E_POINTER;
    };
    if !out.publish([&VARIANT_FALSE.to_le_bytes()]) {
        return E_POINTER;
    }
    let this_ptr = this as *mut c_void;
    let Some(owner) = handles661::capture_live_dom(this_ptr) else {
        return E_INVALIDARG;
    };
    if owner.kind != NODE_DOCUMENT || owner.node_id != 0 {
        return E_INVALIDARG;
    }
    let doc = Arc::clone(&owner.doc);
    let epoch = crate::thread::defer_lock(&doc).doc_epoch;
    let vt = std::ptr::read_unaligned(source_var as *const u16);

    let (xml_opt, url_str) = if vt == VT_BSTR {
        let b = std::ptr::read_unaligned(source_var.add(8) as *const *const u16);
        let path_str = if b.is_null() { String::new() } else { from_wide(b) };
        let stripped = path_str
            .strip_prefix("file:///")
            .or_else(|| path_str.strip_prefix("file://"))
            .unwrap_or(&path_str);
        let host_path = crate::path::to_host(stripped)
            .unwrap_or_else(|| std::path::PathBuf::from(stripped));
        match std::fs::read(&host_path) {
            Ok(bytes) => (Some(decode_xml_bytes(&bytes)), path_str),
            Err(_) => (None, path_str),
        }
    } else if vt == VT_UNKNOWN || vt == VT_DISPATCH {
        let obj = std::ptr::read_unaligned(source_var.add(8) as *const *mut c_void);
        if obj.is_null() {
            (None, String::new())
        } else if let Some((other_doc, other_epoch, nid, _)) = extract_node_inner(obj) {
            let xml = {
                let d = crate::thread::defer_lock(&other_doc);
                if d.is_live_node(other_epoch, nid) {
                    Some(d.serialize_node(nid))
                } else {
                    None
                }
            };
            (xml, String::new())
        } else {
            // Try IStream / ISequentialStream
            let mut strm: *mut c_void = std::ptr::null_mut();
            let hr = com_call_qi(obj, &IID_IStream, &mut strm);
            let bytes = if hr == S_OK && !strm.is_null() {
                let b = read_istream_all(strm);
                com_call_release(strm);
                b
            } else {
                read_istream_all(obj)
            };
            (bytes.map(|b| decode_xml_bytes(&b)), String::new())
        }
    } else {
        return E_INVALIDARG;
    };

    if !out.publish([&VARIANT_FALSE.to_le_bytes()]) {
        return E_POINTER;
    }

    let Some(xml) = xml_opt else {
        let mut d = crate::thread::defer_lock(&doc);
        if d.doc_epoch != epoch || !owner.still_registered(this_ptr) {
            return E_FAIL;
        }
        d.parse_error = ParseErrorInfo {
            error_code: 0x800C_0006u32 as i32, // INET_E_OBJECT_NOT_FOUND
            url: url_str,
            reason: "The system cannot locate the resource specified.".to_string(),
            src_text: String::new(),
            line: 0,
            linepos: 0,
            filepos: 0,
        };
        return S_FALSE;
    };

    let ok = {
        let mut d = crate::thread::defer_lock(&doc);
        if d.doc_epoch != epoch || !owner.still_registered(this_ptr) {
            return E_FAIL;
        }
        match d.load_xml(&xml) {
            Ok(ok) => {
                d.url = url_str;
                ok
            }
            Err(hr) => return hr,
        }
    };
    let val = if ok { VARIANT_TRUE } else { VARIANT_FALSE };
    if !out.publish([&val.to_le_bytes()]) {
        return E_POINTER;
    }
    if ok { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn doc_get_ready_state(
    _this: *mut ComObj<DomNodeInner>,
    pval: *mut i32,
) -> HRESULT {
    if pval.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pval, 4); // COMPLETED
    S_OK
}

unsafe extern "win64" fn doc_get_parse_error(
    this: *mut ComObj<DomNodeInner>,
    pp_err: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_err);
    if this.is_null() || pp_err.is_null() {
        return E_INVALIDARG;
    }
    let info = ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .parse_error
        .clone();
    std::ptr::write_unaligned(pp_err, create_parse_error(info));
    S_OK
}

unsafe extern "win64" fn doc_get_url(
    this: *mut ComObj<DomNodeInner>,
    pout: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pout.is_null() {
        return E_INVALIDARG;
    }
    let u = ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .url
        .clone();
    std::ptr::write_unaligned(pout, alloc_bstr_str(&u));
    if u.is_empty() { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn doc_get_async(
    this: *mut ComObj<DomNodeInner>,
    pbool: *mut i16,
) -> HRESULT {
    if this.is_null() || pbool.is_null() {
        return E_INVALIDARG;
    }
    let a = ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .async_mode;
    std::ptr::write_unaligned(pbool, if a { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn doc_put_async(this: *mut ComObj<DomNodeInner>, val: i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .async_mode = val != 0;
    S_OK
}

unsafe extern "win64" fn doc_abort(_this: *mut ComObj<DomNodeInner>) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn doc_load_xml(
    this: *mut ComObj<DomNodeInner>,
    xml_bstr: *const u16,
    pbool: *mut i16,
) -> HRESULT {
    if this.is_null() || pbool.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pbool, VARIANT_FALSE);
    if xml_bstr.is_null() {
        return S_FALSE;
    }
    let xml = from_wide(xml_bstr);
    let inner = ComObj::inner(this);
    let ok = {
        let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        match d.load_xml(&xml) {
            Ok(ok) => ok,
            Err(hr) => return hr,
        }
    };
    std::ptr::write_unaligned(pbool, if ok { VARIANT_TRUE } else { VARIANT_FALSE });
    if ok { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn doc_save(
    this: *mut ComObj<DomNodeInner>,
    dest_var: *const u8,
) -> HRESULT {
    if this.is_null() || dest_var.is_null() {
        return E_INVALIDARG;
    }
    let vt = std::ptr::read_unaligned(dest_var as *const u16);
    if vt != VT_BSTR {
        return E_NOTIMPL;
    }
    let b = std::ptr::read_unaligned(dest_var.add(8) as *const *const u16);
    if b.is_null() {
        return E_INVALIDARG;
    }
    let dst_str = from_wide(b);
    let host_path = crate::path::to_host(&dst_str)
        .unwrap_or_else(|| std::path::PathBuf::from(&dst_str));
    let xml = {
        let d = ComObj::inner(this)
            .doc
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        d.serialize_node(0)
    };
    match std::fs::write(&host_path, xml.as_bytes()) {
        Ok(()) => S_OK,
        Err(_) => E_FAIL,
    }
}

unsafe extern "win64" fn doc_get_validate(
    this: *mut ComObj<DomNodeInner>,
    pbool: *mut i16,
) -> HRESULT {
    if this.is_null() || pbool.is_null() {
        return E_INVALIDARG;
    }
    let v = ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .validate_on_parse;
    std::ptr::write_unaligned(pbool, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn doc_put_validate(this: *mut ComObj<DomNodeInner>, val: i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .validate_on_parse = val != 0;
    S_OK
}

unsafe extern "win64" fn doc_get_resolve_ext(
    this: *mut ComObj<DomNodeInner>,
    pbool: *mut i16,
) -> HRESULT {
    if this.is_null() || pbool.is_null() {
        return E_INVALIDARG;
    }
    let v = ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .resolve_externals;
    std::ptr::write_unaligned(pbool, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn doc_put_resolve_ext(
    this: *mut ComObj<DomNodeInner>,
    val: i16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .resolve_externals = val != 0;
    S_OK
}

unsafe extern "win64" fn doc_get_preserve_ws(
    this: *mut ComObj<DomNodeInner>,
    pbool: *mut i16,
) -> HRESULT {
    if this.is_null() || pbool.is_null() {
        return E_INVALIDARG;
    }
    let v = ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .preserve_whitespace;
    std::ptr::write_unaligned(pbool, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn doc_put_preserve_ws(
    this: *mut ComObj<DomNodeInner>,
    val: i16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .preserve_whitespace = val != 0;
    S_OK
}

unsafe extern "win64" fn doc_put_event_noop(
    _this: *mut ComObj<DomNodeInner>,
    _var: *const u8,
) -> HRESULT {
    S_OK
}

// IXMLDOMDocument2 methods (slots 76..82)

unsafe extern "win64" fn doc_get_namespaces(
    _this: *mut ComObj<DomNodeInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    E_NOTIMPL
}

unsafe extern "win64" fn doc_get_schemas(
    _this: *mut ComObj<DomNodeInner>,
    pvar: *mut u8,
) -> HRESULT {
    if !pvar.is_null() {
        VariantInit(pvar);
    }
    S_OK
}

unsafe extern "win64" fn doc_putref_schemas(
    _this: *mut ComObj<DomNodeInner>,
    _var: *const u8,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn doc_validate(
    _this: *mut ComObj<DomNodeInner>,
    pp_err: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_err);
    if pp_err.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_err, create_parse_error(ParseErrorInfo::default()));
    S_OK
}

unsafe extern "win64" fn doc_set_property(
    this: *mut ComObj<DomNodeInner>,
    name: *const u16,
    var: *const u8,
) -> HRESULT {
    if this.is_null() || name.is_null() || var.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(name);
    let val = variant_to_string(var).unwrap_or_default();
    let mut d = ComObj::inner(this)
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if key.eq_ignore_ascii_case("SelectionNamespaces") {
        d.set_selection_namespaces(&val);
    }
    d.properties.insert(key, val);
    S_OK
}

unsafe extern "win64" fn doc_get_property(
    this: *mut ComObj<DomNodeInner>,
    name: *const u16,
    pvar: *mut u8,
) -> HRESULT {
    if this.is_null() || name.is_null() || pvar.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(name);
    let val = {
        let d = ComObj::inner(this)
            .doc
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        d.properties
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&key))
            .map(|(_, v)| v.clone())
    };
    match val {
        Some(s) => write_variant_bstr(pvar, &s),
        None => {
            VariantInit(pvar);
            E_INVALIDARG
        }
    }
}

// IXMLDOMDocument3 methods (slots 82..84)

unsafe extern "win64" fn doc_validate_node(
    _this: *mut ComObj<DomNodeInner>,
    _node: *mut c_void,
    pp_err: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_err);
    if pp_err.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_err, create_parse_error(ParseErrorInfo::default()));
    S_OK
}

unsafe extern "win64" fn doc_import_node(
    this: *mut ComObj<DomNodeInner>,
    node: *mut c_void,
    deep: i16,
    pp_clone: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_clone);
    if this.is_null() || node.is_null() || pp_clone.is_null() {
        return E_INVALIDARG;
    }
    let Some((src_doc, src_epoch, src_id, _)) = extract_node_inner(node) else {
        return E_INVALIDARG;
    };
    let inner = ComObj::inner(this);
    if Arc::ptr_eq(&inner.doc, &src_doc) {
        let (cid, epoch) = {
            let mut d = inner.doc.lock().unwrap_or_else(|e| e.into_inner());
            if !d.is_live_node(src_epoch, src_id) {
                return E_INVALIDARG;
            }
            let cid = match d.clone_node(src_id, deep != 0) {
                Ok(id) => id,
                Err(hr) => return hr,
            };
            (cid, d.doc_epoch)
        };
        let Some(w) = create_live_node_wrapper(Arc::clone(&inner.doc), epoch, cid) else {
            return E_FAIL;
        };
        std::ptr::write_unaligned(pp_clone, w);
        return S_OK;
    }
    // Cross-document import: serialize subtree from source doc and re-parse / clone
    let xml = {
        let sd = src_doc.lock().unwrap_or_else(|e| e.into_inner());
        if !sd.is_live_node(src_epoch, src_id) {
            return E_INVALIDARG;
        }
        sd.serialize_node(src_id)
    };
    let Ok(mut tmp) = XmlDocument::new() else { return E_OUTOFMEMORY };
    if let Err(hr) = tmp.load_xml(&xml) {
        return hr;
    }
    let Some(root_el) = tmp.document_element() else { return E_FAIL };
    let mut dst = crate::thread::defer_lock(&inner.doc);
    let checkpoint = dst.nodes.checkpoint();
    let new_id = match copy_across_docs(&tmp, root_el, &mut dst, deep != 0) {
        Ok(id) => id,
        Err(hr) => {
            dst.nodes.rollback(checkpoint);
            return hr;
        }
    };
    let epoch = dst.doc_epoch;
    drop(dst);
    pp_clone.write_unaligned(create_node_wrapper_for_snapshot(inner.doc.clone(), epoch, new_id, NODE_ELEMENT));
    S_OK
}

fn copy_across_docs(src: &XmlDocument, sid: NodeId, dst: &mut XmlDocument, deep: bool) -> Result<NodeId, HRESULT> {
    let n = &src.nodes[sid];
    let did = dst.alloc_node(n.kind, n.name.clone(), n.value.clone(), n.namespace_uri.clone())?;
    for &aid in &n.attrs {
        let a = &src.nodes[aid];
        let da = dst.alloc_node(a.kind, a.name.clone(), a.value.clone(), a.namespace_uri.clone())?;
        dst.nodes[da].parent = Some(did);
        dst.nodes[did].attrs.push(da);
    }
    if deep {
        for &cid in &n.children {
            let dc = copy_across_docs(src, cid, dst, true)?;
            dst.append_child(did, dc);
        }
    }
    Ok(did)
}

fn dom_doc_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 84]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let p = node_vtbl_prefix!();
        let mut t = [0usize; 84];
        t[..43].copy_from_slice(&p);
        t[43] = doc_get_doctype as *const () as usize;
        t[44] = doc_get_impl as *const () as usize;
        t[45] = doc_get_doc_element as *const () as usize;
        t[46] = doc_putref_doc_element as *const () as usize;
        t[47] = doc_create_element as *const () as usize;
        t[48] = doc_create_fragment as *const () as usize;
        t[49] = doc_create_text as *const () as usize;
        t[50] = doc_create_comment as *const () as usize;
        t[51] = doc_create_cdata as *const () as usize;
        t[52] = doc_create_pi as *const () as usize;
        t[53] = doc_create_attribute as *const () as usize;
        t[54] = doc_create_entity_ref as *const () as usize;
        t[55] = elem_get_elements_by_tag_name as *const () as usize;
        t[56] = doc_create_node as *const () as usize;
        t[57] = doc_node_from_id as *const () as usize;
        t[58] = doc_load as *const () as usize;
        t[59] = doc_get_ready_state as *const () as usize;
        t[60] = doc_get_parse_error as *const () as usize;
        t[61] = doc_get_url as *const () as usize;
        t[62] = doc_get_async as *const () as usize;
        t[63] = doc_put_async as *const () as usize;
        t[64] = doc_abort as *const () as usize;
        t[65] = doc_load_xml as *const () as usize;
        t[66] = doc_save as *const () as usize;
        t[67] = doc_get_validate as *const () as usize;
        t[68] = doc_put_validate as *const () as usize;
        t[69] = doc_get_resolve_ext as *const () as usize;
        t[70] = doc_put_resolve_ext as *const () as usize;
        t[71] = doc_get_preserve_ws as *const () as usize;
        t[72] = doc_put_preserve_ws as *const () as usize;
        t[73] = doc_put_event_noop as *const () as usize;
        t[74] = doc_put_event_noop as *const () as usize;
        t[75] = doc_put_event_noop as *const () as usize;
        t[76] = doc_get_namespaces as *const () as usize;
        t[77] = doc_get_schemas as *const () as usize;
        t[78] = doc_putref_schemas as *const () as usize;
        t[79] = doc_validate as *const () as usize;
        t[80] = doc_set_property as *const () as usize;
        t[81] = doc_get_property as *const () as usize;
        t[82] = doc_validate_node as *const () as usize;
        t[83] = doc_import_node as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports (shared across msxml, msxml2, msxml3, msxml4, msxml6)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum MsxmlFactoryKind {
    DomDocument,
    SaxReader,
    SaxAttributes,
    XmlHttp,
}

struct FactoryInner {
    kind: MsxmlFactoryKind,
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<FactoryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<FactoryInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = match ComObj::inner(this).kind {
        MsxmlFactoryKind::DomDocument => create_dom_document_from_xml(""),
        MsxmlFactoryKind::SaxReader => create_sax_reader(),
        MsxmlFactoryKind::SaxAttributes => create_sax_attributes(Vec::new()),
        MsxmlFactoryKind::XmlHttp => create_xml_http_request(),
    };
    if obj.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = com_call_qi(obj, riid, ppv);
    com_call_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<FactoryInner>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<FactoryInner> as *const () as usize,
            com_release::<FactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

fn classify_clsid(clsid: Guid) -> Option<MsxmlFactoryKind> {
    if clsid == CLSID_DOMDocument_V1
        || clsid == CLSID_DOMFreeThreadedDocument_V1
        || clsid == CLSID_DOMDocument
        || clsid == CLSID_DOMDocument26
        || clsid == CLSID_DOMDocument30
        || clsid == CLSID_DOMDocument40
        || clsid == CLSID_DOMDocument60
        || clsid == CLSID_FreeThreadedDOMDocument
        || clsid == CLSID_FreeThreadedDOMDocument26
        || clsid == CLSID_FreeThreadedDOMDocument30
        || clsid == CLSID_FreeThreadedDOMDocument40
        || clsid == CLSID_FreeThreadedDOMDocument60
        || clsid == CLSID_XMLDocument
    {
        Some(MsxmlFactoryKind::DomDocument)
    } else if clsid == CLSID_SAXXMLReader
        || clsid == CLSID_SAXXMLReader30
        || clsid == CLSID_SAXXMLReader40
        || clsid == CLSID_SAXXMLReader60
    {
        Some(MsxmlFactoryKind::SaxReader)
    } else if clsid == CLSID_SAXAttributes
        || clsid == CLSID_SAXAttributes30
        || clsid == CLSID_SAXAttributes40
        || clsid == CLSID_SAXAttributes60
    {
        Some(MsxmlFactoryKind::SaxAttributes)
    } else if clsid == CLSID_XMLHTTPRequest
        || clsid == CLSID_XMLHTTP
        || clsid == CLSID_XMLHTTP26
        || clsid == CLSID_XMLHTTP30
        || clsid == CLSID_XMLHTTP40
        || clsid == CLSID_XMLHTTP60
        || clsid == CLSID_FreeThreadedXMLHTTP60
        || clsid == CLSID_ServerXMLHTTP
        || clsid == CLSID_ServerXMLHTTP30
        || clsid == CLSID_ServerXMLHTTP40
        || clsid == CLSID_ServerXMLHTTP60
    {
        Some(MsxmlFactoryKind::XmlHttp)
    } else {
        None
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_POINTER;
    };
    let Some(kind) = classify_clsid(clsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(cf_vtbl(), FactoryInner { kind });
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[allow(dead_code)]
fn _touch() {
    let _ = VariantClear;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::SysFreeString;

    #[test]
    fn dom_parse_xpath_mutate_and_serialize() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_DOMDocument30, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut doc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut ComObj<FactoryInner>,
                    std::ptr::null_mut(),
                    &IID_IXMLDOMDocument3,
                    &mut doc
                ),
                S_OK
            );
            com_call_release(cf);

            let d = doc as *mut ComObj<DomNodeInner>;
            let xml = alloc_bstr_str(
                r#"<?xml version="1.0"?><config><video width="2560" height="1440">Metal4</video><audio enabled="true"><device id="1">Built-in</device><device id="2">USB</device></audio></config>"#,
            );
            let mut ok: i16 = 0;
            assert_eq!(doc_load_xml(d, xml, &mut ok), S_OK);
            assert_eq!(ok, VARIANT_TRUE);
            SysFreeString(xml);

            // selectSingleNode + getAttribute + get_text
            let xp = alloc_bstr_str("//video[@width='2560']");
            let mut vnode: *mut c_void = std::ptr::null_mut();
            assert_eq!(node_select_single_node(d, xp, &mut vnode), S_OK);
            SysFreeString(xp);
            assert!(!vnode.is_null());

            let mut txt: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                node_get_text(vnode as *mut ComObj<DomNodeInner>, &mut txt),
                S_OK
            );
            assert_eq!(from_wide(txt), "Metal4");
            SysFreeString(txt);

            let h_attr = alloc_bstr_str("height");
            let mut var = [0u8; 24];
            assert_eq!(
                elem_get_attribute(
                    vnode as *mut ComObj<DomNodeInner>,
                    h_attr,
                    var.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(variant_to_string(var.as_ptr()).as_deref(), Some("1440"));
            VariantClear(var.as_mut_ptr());
            SysFreeString(h_attr);

            // selectNodes with positional predicate
            let xp2 = alloc_bstr_str("/config/audio/device");
            let mut list: *mut c_void = std::ptr::null_mut();
            assert_eq!(node_select_nodes(d, xp2, &mut list), S_OK);
            SysFreeString(xp2);
            let mut len = 0i32;
            assert_eq!(nl_length(list as *mut ComObj<NodeListInner>, &mut len), S_OK);
            assert_eq!(len, 2);
            com_call_release(list);

            // createElement + setAttribute + appendChild + get_xml
            let tag = alloc_bstr_str("shader");
            let mut new_el: *mut c_void = std::ptr::null_mut();
            assert_eq!(doc_create_element(d, tag, &mut new_el), S_OK);
            SysFreeString(tag);

            let ak = alloc_bstr_str("model");
            let mut av = [0u8; 24];
            write_variant_bstr(av.as_mut_ptr(), "6.6");
            assert_eq!(
                elem_set_attribute(new_el as *mut ComObj<DomNodeInner>, ak, av.as_ptr()),
                S_OK
            );
            VariantClear(av.as_mut_ptr());
            SysFreeString(ak);

            let mut root_el: *mut c_void = std::ptr::null_mut();
            assert_eq!(doc_get_doc_element(d, &mut root_el), S_OK);
            assert_eq!(
                node_append_child(
                    root_el as *mut ComObj<DomNodeInner>,
                    new_el,
                    std::ptr::null_mut()
                ),
                S_OK
            );

            let mut out_xml: *mut u16 = std::ptr::null_mut();
            assert_eq!(node_get_xml(d, &mut out_xml), S_OK);
            let serialized = from_wide(out_xml);
            assert!(serialized.contains("<shader model=\"6.6\"/>"));
            SysFreeString(out_xml);

            com_call_release(new_el);
            com_call_release(root_el);
            com_call_release(vnode);

            // Malformed XML populates IXMLDOMParseError
            let bad = alloc_bstr_str("<root><unclosed></root>");
            let mut ok2: i16 = -1;
            assert_eq!(doc_load_xml(d, bad, &mut ok2), S_FALSE);
            assert_eq!(ok2, VARIANT_FALSE);
            SysFreeString(bad);

            let mut err_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(doc_get_parse_error(d, &mut err_obj), S_OK);
            let mut code = 0i32;
            assert_eq!(
                pe_error_code(err_obj as *mut ComObj<ParseErrorInner>, &mut code),
                S_OK
            );
            assert_ne!(code, 0);
            com_call_release(err_obj);
            com_call_release(doc);
        }
    }

    #[test]
    fn doctype_vtable_slots_work() {
        unsafe {
            let doc = create_dom_document_from_xml("<!DOCTYPE game><game><title>AW2</title></game>");
            let d = doc as *mut ComObj<DomNodeInner>;

            let mut dt: *mut c_void = std::ptr::null_mut();
            assert_eq!(doc_get_doctype(d, &mut dt), S_OK);
            assert!(!dt.is_null());

            // QI for IXMLDOMDocumentType succeeds
            let mut dt_qi: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    dt,
                    0,
                    &[
                        &IID_IXMLDOMDocumentType as *const Guid as u64,
                        &mut dt_qi as *mut *mut c_void as u64
                    ]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert!(!dt_qi.is_null());

            // Slot 43: IXMLDOMDocumentType::get_name
            let mut name_bstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(dt_qi, 43, &[&mut name_bstr as *mut *mut u16 as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(from_wide(name_bstr), "game");
            SysFreeString(name_bstr);

            // Slot 44: IXMLDOMDocumentType::get_entities (empty named node map)
            let mut entities: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(dt_qi, 44, &[&mut entities as *mut *mut c_void as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert!(!entities.is_null());
            let mut ent_len = -1i32;
            assert_eq!(
                nm_length(entities as *mut ComObj<NamedMapInner>, &mut ent_len),
                S_OK
            );
            assert_eq!(ent_len, 0);
            com_call_release(entities);

            // Slot 45: IXMLDOMDocumentType::get_notations (empty named node map)
            let mut notations: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(dt_qi, 45, &[&mut notations as *mut *mut c_void as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert!(!notations.is_null());
            let mut not_len = -1i32;
            assert_eq!(
                nm_length(notations as *mut ComObj<NamedMapInner>, &mut not_len),
                S_OK
            );
            assert_eq!(not_len, 0);
            com_call_release(notations);

            com_call_release(dt_qi);
            com_call_release(dt);
            com_call_release(doc);
        }
    }

    #[test]
    fn sax_reader_and_xmlhttp_instantiation() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_SAXXMLReader30, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut rdr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut ComObj<FactoryInner>,
                    std::ptr::null_mut(),
                    &IID_ISAXXMLReader,
                    &mut rdr
                ),
                S_OK
            );
            com_call_release(cf);

            // Exercise put/getEntityResolver, put/getContentHandler, put/getDTDHandler,
            // put/getErrorHandler using Arc<OwnedCom> storage without holding the lock
            // across COM AddRef/Release calls.
            let dummy = create_dom_document_from_xml("<dummy/>");
            for (put_slot, get_slot) in [(8usize, 7usize), (10, 9), (12, 11), (14, 13)] {
                assert_eq!(
                    com_call_slot_raw(rdr, put_slot, &[dummy as u64]).unwrap() as HRESULT,
                    S_OK
                );
                let mut got: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    com_call_slot_raw(rdr, get_slot, &[&mut got as *mut *mut c_void as u64])
                        .unwrap() as HRESULT,
                    S_OK
                );
                assert_eq!(got, dummy);
                com_call_release(got);
                assert_eq!(
                    com_call_slot_raw(rdr, put_slot, &[0u64]).unwrap() as HRESULT,
                    S_OK
                );
            }
            com_call_release(dummy);
            com_call_release(rdr);

            let mut hcf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_XMLHTTP30, &IID_IClassFactory, &mut hcf),
                S_OK
            );
            let mut req: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    hcf as *mut ComObj<FactoryInner>,
                    std::ptr::null_mut(),
                    &IID_IXMLHTTPRequest,
                    &mut req
                ),
                S_OK
            );
            com_call_release(hcf);
            com_call_release(req);
        }
    }
}
