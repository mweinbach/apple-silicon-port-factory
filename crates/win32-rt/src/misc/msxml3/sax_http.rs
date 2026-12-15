// Ported from Wine 11.23 dlls/msxml3/ (LGPL-2.1-or-later)
//! MSXML SAX2 reader (`ISAXXMLReader`, `ISAXAttributes`, `ISAXLocator`) and
//! `IXMLHTTPRequest` / `IServerXMLHTTPRequest` / `IServerXMLHTTPRequest2`.

use super::dom::{
    decode_xml_bytes, NodeId, XmlDocument, NODE_CDATA_SECTION, NODE_COMMENT, NODE_ELEMENT,
    NODE_PROCESSING_INSTRUCTION, NODE_TEXT,
};
use super::{create_dom_document_from_xml, ACTIVE_OBJECTS};
use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_call_slot_raw, com_release, guid,
    qi_helper, register_vtable_once, write_null_out, ComObj, Guid, IID_IDispatch,
};
use crate::misc::oleaut32::{
    SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement, SysAllocString, VariantInit,
};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

pub const IID_ISAXXMLReader: Guid = guid("a4f96ed0-f829-476e-81c0-cdc7bd2a0802");
pub const IID_ISAXAttributes: Guid = guid("f078abe1-45d2-4832-91ea-4466ce2f25c9");
pub const IID_IXMLHTTPRequest: Guid = guid("ed8c108d-4349-11d2-91a4-00c04f7969e8");
pub const IID_IServerXMLHTTPRequest: Guid = guid("2e9196bf-13ba-4dd4-91ca-6c571f281495");
pub const IID_IServerXMLHTTPRequest2: Guid = guid("2e01311b-c322-4b0a-bd77-b90cfdc8dce7");

const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;
const INET_E_RESOURCE_NOT_FOUND: HRESULT = 0x800C_0005u32 as i32;

const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_UI1: u16 = 17;
const VT_ARRAY: u16 = 0x2000;

struct OwnedCom(*mut c_void);
unsafe impl Send for OwnedCom {}
unsafe impl Sync for OwnedCom {}
impl OwnedCom {
    unsafe fn from_borrowed(p: *mut c_void) -> Option<Self> {
        if p.is_null() {
            None
        } else {
            com_call_add_ref(p);
            Some(Self(p))
        }
    }
    fn raw(&self) -> *mut c_void {
        self.0
    }
}
impl Drop for OwnedCom {
    fn drop(&mut self) {
        let p = self.0;
        self.0 = std::ptr::null_mut();
        if !p.is_null() {
            unsafe {
                com_call_release(p);
            }
        }
    }
}

unsafe fn alloc_bstr_str(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

// ---------------------------------------------------------------------------
// ISAXAttributes
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct SaxAttrEntry {
    pub uri: Vec<u16>,
    pub local: Vec<u16>,
    pub qname: Vec<u16>,
    pub value: Vec<u16>,
    pub kind: Vec<u16>,
}

struct SaxAttrsInner {
    attrs: Mutex<Vec<SaxAttrEntry>>,
}

impl Drop for SaxAttrsInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe fn write_sax_str(src: &[u16], pp: *mut *const u16, plen: *mut i32) -> HRESULT {
    if pp.is_null() || plen.is_null() {
        return E_POINTER;
    }
    let char_len = src.len().saturating_sub(1); // excluding NUL
    std::ptr::write_unaligned(pp, src.as_ptr());
    std::ptr::write_unaligned(plen, char_len as i32);
    S_OK
}

unsafe extern "win64" fn sax_attr_qi(
    this: *mut ComObj<SaxAttrsInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISAXAttributes])
}

unsafe extern "win64" fn sax_attr_get_length(
    this: *mut ComObj<SaxAttrsInner>,
    plen: *mut i32,
) -> HRESULT {
    if this.is_null() || plen.is_null() {
        return E_POINTER;
    }
    let len = ComObj::inner(this)
        .attrs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len();
    std::ptr::write_unaligned(plen, len as i32);
    S_OK
}

unsafe extern "win64" fn sax_attr_get_uri(
    this: *mut ComObj<SaxAttrsInner>,
    idx: i32,
    pp: *mut *const u16,
    plen: *mut i32,
) -> HRESULT {
    if this.is_null() || idx < 0 {
        return E_INVALIDARG;
    }
    let g = ComObj::inner(this)
        .attrs
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(a) = g.get(idx as usize) else {
        return E_INVALIDARG;
    };
    write_sax_str(&a.uri, pp, plen)
}

unsafe extern "win64" fn sax_attr_get_local_name(
    this: *mut ComObj<SaxAttrsInner>,
    idx: i32,
    pp: *mut *const u16,
    plen: *mut i32,
) -> HRESULT {
    if this.is_null() || idx < 0 {
        return E_INVALIDARG;
    }
    let g = ComObj::inner(this)
        .attrs
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(a) = g.get(idx as usize) else {
        return E_INVALIDARG;
    };
    write_sax_str(&a.local, pp, plen)
}

unsafe extern "win64" fn sax_attr_get_qname(
    this: *mut ComObj<SaxAttrsInner>,
    idx: i32,
    pp: *mut *const u16,
    plen: *mut i32,
) -> HRESULT {
    if this.is_null() || idx < 0 {
        return E_INVALIDARG;
    }
    let g = ComObj::inner(this)
        .attrs
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(a) = g.get(idx as usize) else {
        return E_INVALIDARG;
    };
    write_sax_str(&a.qname, pp, plen)
}

unsafe extern "win64" fn sax_attr_get_name(
    this: *mut ComObj<SaxAttrsInner>,
    idx: i32,
    puri: *mut *const u16,
    puri_len: *mut i32,
    plocal: *mut *const u16,
    plocal_len: *mut i32,
    pqname: *mut *const u16,
    pqname_len: *mut i32,
) -> HRESULT {
    if this.is_null() || idx < 0 {
        return E_INVALIDARG;
    }
    let g = ComObj::inner(this)
        .attrs
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(a) = g.get(idx as usize) else {
        return E_INVALIDARG;
    };
    if !puri.is_null() && !puri_len.is_null() {
        let _ = write_sax_str(&a.uri, puri, puri_len);
    }
    if !plocal.is_null() && !plocal_len.is_null() {
        let _ = write_sax_str(&a.local, plocal, plocal_len);
    }
    if !pqname.is_null() && !pqname_len.is_null() {
        let _ = write_sax_str(&a.qname, pqname, pqname_len);
    }
    S_OK
}

unsafe fn read_counted_wide(ptr: *const u16, len: i32) -> String {
    if ptr.is_null() || len == 0 {
        return String::new();
    }
    if len < 0 {
        return from_wide(ptr);
    }
    let mut u = Vec::with_capacity(len as usize);
    for i in 0..len as usize {
        u.push(std::ptr::read_unaligned(ptr.add(i)));
    }
    String::from_utf16_lossy(&u)
}

unsafe extern "win64" fn sax_attr_get_index_from_name(
    this: *mut ComObj<SaxAttrsInner>,
    uri: *const u16,
    uri_len: i32,
    local: *const u16,
    local_len: i32,
    pidx: *mut i32,
) -> HRESULT {
    if this.is_null() || pidx.is_null() {
        return E_POINTER;
    }
    let u = read_counted_wide(uri, uri_len);
    let l = read_counted_wide(local, local_len);
    let g = ComObj::inner(this)
        .attrs
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for (i, a) in g.iter().enumerate() {
        let au = String::from_utf16_lossy(&a.uri[..a.uri.len().saturating_sub(1)]);
        let al = String::from_utf16_lossy(&a.local[..a.local.len().saturating_sub(1)]);
        if au == u && al == l {
            std::ptr::write_unaligned(pidx, i as i32);
            return S_OK;
        }
    }
    E_INVALIDARG
}

unsafe extern "win64" fn sax_attr_get_index_from_qname(
    this: *mut ComObj<SaxAttrsInner>,
    qname: *const u16,
    qname_len: i32,
    pidx: *mut i32,
) -> HRESULT {
    if this.is_null() || pidx.is_null() {
        return E_POINTER;
    }
    let q = read_counted_wide(qname, qname_len);
    let g = ComObj::inner(this)
        .attrs
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for (i, a) in g.iter().enumerate() {
        let aq = String::from_utf16_lossy(&a.qname[..a.qname.len().saturating_sub(1)]);
        if aq == q {
            std::ptr::write_unaligned(pidx, i as i32);
            return S_OK;
        }
    }
    E_INVALIDARG
}

unsafe extern "win64" fn sax_attr_get_type(
    this: *mut ComObj<SaxAttrsInner>,
    idx: i32,
    pp: *mut *const u16,
    plen: *mut i32,
) -> HRESULT {
    if this.is_null() || idx < 0 {
        return E_INVALIDARG;
    }
    let g = ComObj::inner(this)
        .attrs
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(a) = g.get(idx as usize) else {
        return E_INVALIDARG;
    };
    write_sax_str(&a.kind, pp, plen)
}

unsafe extern "win64" fn sax_attr_get_type_from_name(
    this: *mut ComObj<SaxAttrsInner>,
    uri: *const u16,
    uri_len: i32,
    local: *const u16,
    local_len: i32,
    pp: *mut *const u16,
    plen: *mut i32,
) -> HRESULT {
    let mut idx = 0i32;
    let hr = sax_attr_get_index_from_name(this, uri, uri_len, local, local_len, &mut idx);
    if hr != S_OK {
        return hr;
    }
    sax_attr_get_type(this, idx, pp, plen)
}

unsafe extern "win64" fn sax_attr_get_type_from_qname(
    this: *mut ComObj<SaxAttrsInner>,
    qname: *const u16,
    qname_len: i32,
    pp: *mut *const u16,
    plen: *mut i32,
) -> HRESULT {
    let mut idx = 0i32;
    let hr = sax_attr_get_index_from_qname(this, qname, qname_len, &mut idx);
    if hr != S_OK {
        return hr;
    }
    sax_attr_get_type(this, idx, pp, plen)
}

unsafe extern "win64" fn sax_attr_get_value(
    this: *mut ComObj<SaxAttrsInner>,
    idx: i32,
    pp: *mut *const u16,
    plen: *mut i32,
) -> HRESULT {
    if this.is_null() || idx < 0 {
        return E_INVALIDARG;
    }
    let g = ComObj::inner(this)
        .attrs
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(a) = g.get(idx as usize) else {
        return E_INVALIDARG;
    };
    write_sax_str(&a.value, pp, plen)
}

unsafe extern "win64" fn sax_attr_get_value_from_name(
    this: *mut ComObj<SaxAttrsInner>,
    uri: *const u16,
    uri_len: i32,
    local: *const u16,
    local_len: i32,
    pp: *mut *const u16,
    plen: *mut i32,
) -> HRESULT {
    let mut idx = 0i32;
    let hr = sax_attr_get_index_from_name(this, uri, uri_len, local, local_len, &mut idx);
    if hr != S_OK {
        return hr;
    }
    sax_attr_get_value(this, idx, pp, plen)
}

unsafe extern "win64" fn sax_attr_get_value_from_qname(
    this: *mut ComObj<SaxAttrsInner>,
    qname: *const u16,
    qname_len: i32,
    pp: *mut *const u16,
    plen: *mut i32,
) -> HRESULT {
    let mut idx = 0i32;
    let hr = sax_attr_get_index_from_qname(this, qname, qname_len, &mut idx);
    if hr != S_OK {
        return hr;
    }
    sax_attr_get_value(this, idx, pp, plen)
}

fn sax_attrs_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sax_attr_qi as *const () as usize,
            com_add_ref::<SaxAttrsInner> as *const () as usize,
            com_release::<SaxAttrsInner> as *const () as usize,
            sax_attr_get_length as *const () as usize,
            sax_attr_get_uri as *const () as usize,
            sax_attr_get_local_name as *const () as usize,
            sax_attr_get_qname as *const () as usize,
            sax_attr_get_name as *const () as usize,
            sax_attr_get_index_from_name as *const () as usize,
            sax_attr_get_index_from_qname as *const () as usize,
            sax_attr_get_type as *const () as usize,
            sax_attr_get_type_from_name as *const () as usize,
            sax_attr_get_type_from_qname as *const () as usize,
            sax_attr_get_value as *const () as usize,
            sax_attr_get_value_from_name as *const () as usize,
            sax_attr_get_value_from_qname as *const () as usize,
        ]
    })
}

pub fn create_sax_attributes(entries: Vec<SaxAttrEntry>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        sax_attrs_vtbl(),
        SaxAttrsInner {
            attrs: Mutex::new(entries),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// ISAXXMLReader
// ---------------------------------------------------------------------------

struct SaxReaderState {
    features: HashMap<String, bool>,
    content_handler: Option<Arc<OwnedCom>>,
    dtd_handler: Option<Arc<OwnedCom>>,
    error_handler: Option<Arc<OwnedCom>>,
    entity_resolver: Option<Arc<OwnedCom>>,
    base_url: Vec<u16>,
    secure_base_url: Vec<u16>,
}

struct SaxReaderInner {
    state: Mutex<SaxReaderState>,
}

impl Drop for SaxReaderInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe fn sax_emit_node(
    doc: &XmlDocument,
    node_id: NodeId,
    content_handler: *mut c_void,
) -> HRESULT {
    let Some(node) = doc.get(node_id) else {
        return S_OK;
    };
    match node.kind {
        NODE_ELEMENT => {
            let uri_w = to_wide_z(&node.namespace_uri);
            let local_w = to_wide_z(node.base_name());
            let qname_w = to_wide_z(&node.name);
            let mut attr_entries = Vec::new();
            for &aid in &node.attrs {
                let a = &doc.nodes[aid];
                if a.name == "xmlns" || a.name.starts_with("xmlns:") {
                    continue;
                }
                attr_entries.push(SaxAttrEntry {
                    uri: to_wide_z(&a.namespace_uri),
                    local: to_wide_z(a.base_name()),
                    qname: to_wide_z(&a.name),
                    value: to_wide_z(&a.value),
                    kind: to_wide_z("CDATA"),
                });
            }
            let attrs_obj = create_sax_attributes(attr_entries);
            // ISAXContentHandler::startElement (slot 8)
            let hr = com_call_slot_raw(
                content_handler,
                8,
                &[
                    uri_w.as_ptr() as u64,
                    (uri_w.len() - 1) as u64,
                    local_w.as_ptr() as u64,
                    (local_w.len() - 1) as u64,
                    qname_w.as_ptr() as u64,
                    (qname_w.len() - 1) as u64,
                    attrs_obj as u64,
                ],
            )
            .map(|r| r as HRESULT)
            .unwrap_or(S_OK);
            com_call_release(attrs_obj);
            if hr < 0 {
                return hr;
            }
            for &cid in &node.children {
                let hr2 = sax_emit_node(doc, cid, content_handler);
                if hr2 < 0 {
                    return hr2;
                }
            }
            // ISAXContentHandler::endElement (slot 9)
            com_call_slot_raw(
                content_handler,
                9,
                &[
                    uri_w.as_ptr() as u64,
                    (uri_w.len() - 1) as u64,
                    local_w.as_ptr() as u64,
                    (local_w.len() - 1) as u64,
                    qname_w.as_ptr() as u64,
                    (qname_w.len() - 1) as u64,
                ],
            )
            .map(|r| r as HRESULT)
            .unwrap_or(S_OK)
        }
        NODE_TEXT | NODE_CDATA_SECTION => {
            let txt_w = to_wide_z(&node.value);
            // ISAXContentHandler::characters (slot 10)
            com_call_slot_raw(
                content_handler,
                10,
                &[txt_w.as_ptr() as u64, (txt_w.len() - 1) as u64],
            )
            .map(|r| r as HRESULT)
            .unwrap_or(S_OK)
        }
        NODE_PROCESSING_INSTRUCTION => {
            let tgt_w = to_wide_z(&node.name);
            let dat_w = to_wide_z(&node.value);
            // ISAXContentHandler::processingInstruction (slot 12)
            com_call_slot_raw(
                content_handler,
                12,
                &[
                    tgt_w.as_ptr() as u64,
                    (tgt_w.len() - 1) as u64,
                    dat_w.as_ptr() as u64,
                    (dat_w.len() - 1) as u64,
                ],
            )
            .map(|r| r as HRESULT)
            .unwrap_or(S_OK)
        }
        NODE_COMMENT => S_OK,
        _ => {
            for &cid in &node.children {
                let hr = sax_emit_node(doc, cid, content_handler);
                if hr < 0 {
                    return hr;
                }
            }
            S_OK
        }
    }
}

unsafe fn sax_parse_string(this: *mut ComObj<SaxReaderInner>, xml_str: &str) -> HRESULT {
    let Ok(mut doc) = XmlDocument::new() else { return E_OUTOFMEMORY };
    let ok = match doc.load_xml(xml_str) {
        Ok(ok) => ok,
        Err(hr) => return hr,
    };
    // Clone Arc<OwnedCom> under lock (pure atomic increment, zero guest COM calls),
    // release the lock, and keep the Arcs alive across callback dispatch.
    let (ch, eh) = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (g.content_handler.clone(), g.error_handler.clone())
    };
    if !ok {
        let code = doc.parse_error.error_code;
        if let Some(err_h) = eh {
            let msg_w = to_wide_z(&doc.parse_error.reason);
            // ISAXErrorHandler::fatalError (slot 4)
            let _ = com_call_slot_raw(
                err_h.raw(),
                4,
                &[0, msg_w.as_ptr() as u64, code as u32 as u64],
            );
        }
        return code;
    }
    if let Some(handler) = ch {
        // startDocument (slot 4)
        let hr = com_call_slot_raw(handler.raw(), 4, &[])
            .map(|r| r as HRESULT)
            .unwrap_or(S_OK);
        if hr < 0 {
            return hr;
        }
        let hr2 = sax_emit_node(&doc, doc.root_id, handler.raw());
        if hr2 < 0 {
            return hr2;
        }
        // endDocument (slot 5)
        let hr3 = com_call_slot_raw(handler.raw(), 5, &[])
            .map(|r| r as HRESULT)
            .unwrap_or(S_OK);
        if hr3 < 0 {
            return hr3;
        }
    }
    S_OK
}

unsafe extern "win64" fn sax_qi(
    this: *mut ComObj<SaxReaderInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISAXXMLReader])
}

unsafe extern "win64" fn sax_get_feature(
    this: *mut ComObj<SaxReaderInner>,
    feat: *const u16,
    pval: *mut i16,
) -> HRESULT {
    if this.is_null() || feat.is_null() || pval.is_null() {
        return E_POINTER;
    }
    let name = from_wide(feat);
    let val = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .features
        .get(&name)
        .copied()
        .unwrap_or(false);
    std::ptr::write_unaligned(pval, if val { -1i16 } else { 0i16 });
    S_OK
}

unsafe extern "win64" fn sax_put_feature(
    this: *mut ComObj<SaxReaderInner>,
    feat: *const u16,
    val: i16,
) -> HRESULT {
    if this.is_null() || feat.is_null() {
        return E_POINTER;
    }
    let name = from_wide(feat);
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .features
        .insert(name, val != 0);
    S_OK
}

unsafe extern "win64" fn sax_get_property(
    _this: *mut ComObj<SaxReaderInner>,
    _prop: *const u16,
    pval: *mut u8,
) -> HRESULT {
    if !pval.is_null() {
        VariantInit(pval);
    }
    E_INVALIDARG
}

unsafe extern "win64" fn sax_put_property(
    _this: *mut ComObj<SaxReaderInner>,
    _prop: *const u16,
    _val: *const u8,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn sax_get_entity_resolver(
    this: *mut ComObj<SaxReaderInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    if this.is_null() || pp.is_null() {
        return E_POINTER;
    }
    let holder = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entity_resolver
        .clone();
    if let Some(h) = holder {
        let p = h.raw();
        com_call_add_ref(p);
        std::ptr::write_unaligned(pp, p);
        drop(h);
    }
    S_OK
}

unsafe extern "win64" fn sax_put_entity_resolver(
    this: *mut ComObj<SaxReaderInner>,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let new_h = OwnedCom::from_borrowed(p).map(Arc::new);
    let old = {
        let mut g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.entity_resolver, new_h)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn sax_get_content_handler(
    this: *mut ComObj<SaxReaderInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    if this.is_null() || pp.is_null() {
        return E_POINTER;
    }
    let holder = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .content_handler
        .clone();
    if let Some(h) = holder {
        let p = h.raw();
        com_call_add_ref(p);
        std::ptr::write_unaligned(pp, p);
        drop(h);
    }
    S_OK
}

unsafe extern "win64" fn sax_put_content_handler(
    this: *mut ComObj<SaxReaderInner>,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let new_h = OwnedCom::from_borrowed(p).map(Arc::new);
    let old = {
        let mut g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.content_handler, new_h)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn sax_get_dtd_handler(
    this: *mut ComObj<SaxReaderInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    if this.is_null() || pp.is_null() {
        return E_POINTER;
    }
    let holder = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dtd_handler
        .clone();
    if let Some(h) = holder {
        let p = h.raw();
        com_call_add_ref(p);
        std::ptr::write_unaligned(pp, p);
        drop(h);
    }
    S_OK
}

unsafe extern "win64" fn sax_put_dtd_handler(
    this: *mut ComObj<SaxReaderInner>,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let new_h = OwnedCom::from_borrowed(p).map(Arc::new);
    let old = {
        let mut g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.dtd_handler, new_h)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn sax_get_error_handler(
    this: *mut ComObj<SaxReaderInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    if this.is_null() || pp.is_null() {
        return E_POINTER;
    }
    let holder = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .error_handler
        .clone();
    if let Some(h) = holder {
        let p = h.raw();
        com_call_add_ref(p);
        std::ptr::write_unaligned(pp, p);
        drop(h);
    }
    S_OK
}

unsafe extern "win64" fn sax_put_error_handler(
    this: *mut ComObj<SaxReaderInner>,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let new_h = OwnedCom::from_borrowed(p).map(Arc::new);
    let old = {
        let mut g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.error_handler, new_h)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn sax_get_base_url(
    this: *mut ComObj<SaxReaderInner>,
    pp: *mut *const u16,
) -> HRESULT {
    if this.is_null() || pp.is_null() {
        return E_POINTER;
    }
    let g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pp, g.base_url.as_ptr());
    S_OK
}

unsafe extern "win64" fn sax_put_base_url(
    this: *mut ComObj<SaxReaderInner>,
    url: *const u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = if url.is_null() {
        String::new()
    } else {
        from_wide(url)
    };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .base_url = to_wide_z(&s);
    S_OK
}

unsafe extern "win64" fn sax_get_secure_base_url(
    this: *mut ComObj<SaxReaderInner>,
    pp: *mut *const u16,
) -> HRESULT {
    if this.is_null() || pp.is_null() {
        return E_POINTER;
    }
    let g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pp, g.secure_base_url.as_ptr());
    S_OK
}

unsafe extern "win64" fn sax_put_secure_base_url(
    this: *mut ComObj<SaxReaderInner>,
    url: *const u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = if url.is_null() {
        String::new()
    } else {
        from_wide(url)
    };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .secure_base_url = to_wide_z(&s);
    S_OK
}

unsafe extern "win64" fn sax_parse(
    this: *mut ComObj<SaxReaderInner>,
    var_input: *const u8,
) -> HRESULT {
    if this.is_null() || var_input.is_null() {
        return E_INVALIDARG;
    }
    let vt = std::ptr::read_unaligned(var_input as *const u16);
    if vt == VT_BSTR {
        let b = std::ptr::read_unaligned(var_input.add(8) as *const *const u16);
        let xml = if b.is_null() { String::new() } else { from_wide(b) };
        return sax_parse_string(this, &xml);
    }
    E_INVALIDARG
}

unsafe extern "win64" fn sax_parse_url(
    this: *mut ComObj<SaxReaderInner>,
    url: *const u16,
) -> HRESULT {
    if this.is_null() || url.is_null() {
        return E_INVALIDARG;
    }
    let u = from_wide(url);
    let host_path = crate::path::to_host(&u).unwrap_or_else(|| std::path::PathBuf::from(&u));
    let Ok(raw) = std::fs::read(&host_path) else {
        return INET_E_RESOURCE_NOT_FOUND;
    };
    let xml = decode_xml_bytes(&raw);
    sax_parse_string(this, &xml)
}

fn sax_reader_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sax_qi as *const () as usize,
            com_add_ref::<SaxReaderInner> as *const () as usize,
            com_release::<SaxReaderInner> as *const () as usize,
            sax_get_feature as *const () as usize,
            sax_put_feature as *const () as usize,
            sax_get_property as *const () as usize,
            sax_put_property as *const () as usize,
            sax_get_entity_resolver as *const () as usize,
            sax_put_entity_resolver as *const () as usize,
            sax_get_content_handler as *const () as usize,
            sax_put_content_handler as *const () as usize,
            sax_get_dtd_handler as *const () as usize,
            sax_put_dtd_handler as *const () as usize,
            sax_get_error_handler as *const () as usize,
            sax_put_error_handler as *const () as usize,
            sax_get_base_url as *const () as usize,
            sax_put_base_url as *const () as usize,
            sax_get_secure_base_url as *const () as usize,
            sax_put_secure_base_url as *const () as usize,
            sax_parse as *const () as usize,
            sax_parse_url as *const () as usize,
        ]
    })
}

pub fn create_sax_reader() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let mut features = HashMap::new();
    features.insert("http://xml.org/sax/features/namespaces".to_string(), true);
    ComObj::new(
        sax_reader_vtbl(),
        SaxReaderInner {
            state: Mutex::new(SaxReaderState {
                features,
                content_handler: None,
                dtd_handler: None,
                error_handler: None,
                entity_resolver: None,
                base_url: vec![0u16],
                secure_base_url: vec![0u16],
            }),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IXMLHTTPRequest / IServerXMLHTTPRequest / IServerXMLHTTPRequest2
// ---------------------------------------------------------------------------

struct HttpState {
    method: String,
    url: String,
    req_headers: Vec<(String, String)>,
    resp_headers: Vec<(String, String)>,
    status: i32,
    status_text: String,
    response_bytes: Vec<u8>,
    ready_state: i32,
    sink: Option<OwnedCom>,
    options: HashMap<i32, i32>,
}

struct HttpReqInner {
    state: Mutex<HttpState>,
}

impl Drop for HttpReqInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn http_qi(
    this: *mut ComObj<HttpReqInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[
            IID_IDispatch,
            IID_IXMLHTTPRequest,
            IID_IServerXMLHTTPRequest,
            IID_IServerXMLHTTPRequest2,
        ],
    )
}

unsafe extern "win64" fn http_get_type_info_count(
    _this: *mut ComObj<HttpReqInner>,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn http_get_type_info(
    _this: *mut ComObj<HttpReqInner>,
    _it: u32,
    _lcid: u32,
    ppt: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppt);
    E_NOTIMPL
}

unsafe extern "win64" fn http_get_ids_of_names(
    _this: *mut ComObj<HttpReqInner>,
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

unsafe extern "win64" fn http_invoke(
    _this: *mut ComObj<HttpReqInner>,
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

unsafe extern "win64" fn http_open(
    this: *mut ComObj<HttpReqInner>,
    method: *const u16,
    url: *const u16,
    _var_async: *const u8,
    _user: *const u8,
    _pass: *const u8,
) -> HRESULT {
    if this.is_null() || method.is_null() || url.is_null() {
        return E_INVALIDARG;
    }
    let m = from_wide(method);
    let u = from_wide(url);
    if m.trim().is_empty() || u.trim().is_empty() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.method = m.to_ascii_uppercase();
    g.url = u;
    g.req_headers.clear();
    g.resp_headers.clear();
    g.response_bytes.clear();
    g.status = 0;
    g.status_text.clear();
    g.ready_state = 1; // OPENED
    S_OK
}

unsafe extern "win64" fn http_set_request_header(
    this: *mut ComObj<HttpReqInner>,
    header: *const u16,
    value: *const u16,
) -> HRESULT {
    if this.is_null() || header.is_null() {
        return E_INVALIDARG;
    }
    let k = from_wide(header);
    let v = if value.is_null() {
        String::new()
    } else {
        from_wide(value)
    };
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if g.ready_state < 1 {
        return E_FAIL;
    }
    if let Some((_, existing)) = g
        .req_headers
        .iter_mut()
        .find(|(ek, _)| ek.eq_ignore_ascii_case(&k))
    {
        *existing = v;
    } else {
        g.req_headers.push((k, v));
    }
    S_OK
}

unsafe extern "win64" fn http_get_response_header(
    this: *mut ComObj<HttpReqInner>,
    header: *const u16,
    pval: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || header.is_null() || pval.is_null() {
        return E_INVALIDARG;
    }
    let k = from_wide(header);
    let found = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.resp_headers
            .iter()
            .find(|(ek, _)| ek.eq_ignore_ascii_case(&k))
            .map(|(_, v)| v.clone())
    };
    let b = alloc_bstr_str(found.as_deref().unwrap_or(""));
    std::ptr::write_unaligned(pval, b);
    S_OK
}

unsafe extern "win64" fn http_get_all_response_headers(
    this: *mut ComObj<HttpReqInner>,
    pval: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pval.is_null() {
        return E_POINTER;
    }
    let joined: String = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.resp_headers
            .iter()
            .map(|(k, v)| format!("{k}: {v}\r\n"))
            .collect()
    };
    std::ptr::write_unaligned(pval, alloc_bstr_str(&joined));
    S_OK
}

unsafe extern "win64" fn http_send(
    this: *mut ComObj<HttpReqInner>,
    _body: *const u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let url = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if g.ready_state < 1 {
            return E_FAIL;
        }
        g.url.clone()
    };

    // Local `file://` URLs are served directly from the mapped filesystem; remote HTTP
    // requests fail honestly without fabricating responses.
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("file://") {
        let trimmed = url.get(7..).unwrap_or("").trim_start_matches('/');
        let host = crate::path::to_host(trimmed)
            .unwrap_or_else(|| std::path::PathBuf::from(format!("/{trimmed}")));
        match std::fs::read(&host) {
            Ok(bytes) => {
                let mut g = ComObj::inner(this)
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                g.resp_headers = vec![
                    ("Content-Length".to_string(), bytes.len().to_string()),
                    ("Content-Type".to_string(), "application/xml".to_string()),
                ];
                g.response_bytes = bytes;
                g.status = 200;
                g.status_text = "OK".to_string();
                g.ready_state = 4; // DONE
                return S_OK;
            }
            Err(_) => {
                let mut g = ComObj::inner(this)
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                g.status = 404;
                g.status_text = "Not Found".to_string();
                g.ready_state = 4;
                return INET_E_RESOURCE_NOT_FOUND;
            }
        }
    }

    INET_E_RESOURCE_NOT_FOUND
}

unsafe extern "win64" fn http_abort(this: *mut ComObj<HttpReqInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.ready_state = 0;
    g.response_bytes.clear();
    S_OK
}

unsafe extern "win64" fn http_get_status(
    this: *mut ComObj<HttpReqInner>,
    pstatus: *mut i32,
) -> HRESULT {
    if this.is_null() || pstatus.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status;
    std::ptr::write_unaligned(pstatus, st);
    S_OK
}

unsafe extern "win64" fn http_get_status_text(
    this: *mut ComObj<HttpReqInner>,
    ptext: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || ptext.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status_text
        .clone();
    std::ptr::write_unaligned(ptext, alloc_bstr_str(&s));
    S_OK
}

unsafe extern "win64" fn http_get_response_xml(
    this: *mut ComObj<HttpReqInner>,
    pp_doc: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_doc);
    if this.is_null() || pp_doc.is_null() {
        return E_POINTER;
    }
    let xml = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        decode_xml_bytes(&g.response_bytes)
    };
    let doc = create_dom_document_from_xml(&xml);
    std::ptr::write_unaligned(pp_doc, doc);
    if doc.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "win64" fn http_get_response_text(
    this: *mut ComObj<HttpReqInner>,
    ptext: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || ptext.is_null() {
        return E_POINTER;
    }
    let s = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        decode_xml_bytes(&g.response_bytes)
    };
    std::ptr::write_unaligned(ptext, alloc_bstr_str(&s));
    S_OK
}

unsafe extern "win64" fn http_get_response_body(
    this: *mut ComObj<HttpReqInner>,
    pvar: *mut u8,
) -> HRESULT {
    if this.is_null() || pvar.is_null() {
        return E_POINTER;
    }
    VariantInit(pvar);
    let bytes = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .response_bytes
        .clone();
    let sa = SafeArrayCreateVector(VT_UI1, 0, bytes.len() as u32);
    if sa.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, b) in bytes.iter().enumerate() {
        let idx = i as i32;
        if SafeArrayPutElement(sa, &idx, b as *const u8 as *const c_void) != S_OK {
            SafeArrayDestroy(sa);
            return E_FAIL;
        }
    }
    std::ptr::write_unaligned(pvar as *mut u16, VT_UI1 | VT_ARRAY);
    std::ptr::write_unaligned(pvar.add(8) as *mut *mut u8, sa);
    S_OK
}

unsafe extern "win64" fn http_get_response_stream(
    _this: *mut ComObj<HttpReqInner>,
    pvar: *mut u8,
) -> HRESULT {
    if !pvar.is_null() {
        VariantInit(pvar);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn http_get_ready_state(
    this: *mut ComObj<HttpReqInner>,
    pstate: *mut i32,
) -> HRESULT {
    if this.is_null() || pstate.is_null() {
        return E_POINTER;
    }
    let rs = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ready_state;
    std::ptr::write_unaligned(pstate, rs);
    S_OK
}

unsafe extern "win64" fn http_put_onreadystatechange(
    this: *mut ComObj<HttpReqInner>,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let new_s = OwnedCom::from_borrowed(sink);
    let old = {
        let mut g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.sink, new_s)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn http_set_timeouts(
    _this: *mut ComObj<HttpReqInner>,
    _resolve: i32,
    _connect: i32,
    _send: i32,
    _recv: i32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn http_wait_for_response(
    this: *mut ComObj<HttpReqInner>,
    _timeout: *const u8,
    psucc: *mut i16,
) -> HRESULT {
    if this.is_null() || psucc.is_null() {
        return E_POINTER;
    }
    let done = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ready_state
        == 4;
    std::ptr::write_unaligned(psucc, if done { -1i16 } else { 0i16 });
    S_OK
}

unsafe extern "win64" fn http_get_option(
    this: *mut ComObj<HttpReqInner>,
    opt: i32,
    pval: *mut u8,
) -> HRESULT {
    if this.is_null() || pval.is_null() {
        return E_POINTER;
    }
    VariantInit(pval);
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .options
        .get(&opt)
        .copied()
        .unwrap_or(0);
    std::ptr::write_unaligned(pval as *mut u16, VT_I4);
    std::ptr::write_unaligned(pval.add(8) as *mut i32, v);
    S_OK
}

unsafe extern "win64" fn http_set_option(
    this: *mut ComObj<HttpReqInner>,
    opt: i32,
    val: *const u8,
) -> HRESULT {
    if this.is_null() || val.is_null() {
        return E_INVALIDARG;
    }
    let v = std::ptr::read_unaligned(val.add(8) as *const i32);
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .options
        .insert(opt, v);
    S_OK
}

unsafe extern "win64" fn http_set_proxy(
    _this: *mut ComObj<HttpReqInner>,
    _setting: i32,
    _server: *const u8,
    _bypass: *const u8,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn http_set_proxy_credentials(
    _this: *mut ComObj<HttpReqInner>,
    _user: *const u16,
    _pass: *const u16,
) -> HRESULT {
    S_OK
}

fn http_req_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 27]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            http_qi as *const () as usize,
            com_add_ref::<HttpReqInner> as *const () as usize,
            com_release::<HttpReqInner> as *const () as usize,
            http_get_type_info_count as *const () as usize,
            http_get_type_info as *const () as usize,
            http_get_ids_of_names as *const () as usize,
            http_invoke as *const () as usize,
            http_open as *const () as usize,
            http_set_request_header as *const () as usize,
            http_get_response_header as *const () as usize,
            http_get_all_response_headers as *const () as usize,
            http_send as *const () as usize,
            http_abort as *const () as usize,
            http_get_status as *const () as usize,
            http_get_status_text as *const () as usize,
            http_get_response_xml as *const () as usize,
            http_get_response_text as *const () as usize,
            http_get_response_body as *const () as usize,
            http_get_response_stream as *const () as usize,
            http_get_ready_state as *const () as usize,
            http_put_onreadystatechange as *const () as usize,
            http_set_timeouts as *const () as usize,
            http_wait_for_response as *const () as usize,
            http_get_option as *const () as usize,
            http_set_option as *const () as usize,
            http_set_proxy as *const () as usize,
            http_set_proxy_credentials as *const () as usize,
        ]
    })
}

pub fn create_xml_http_request() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        http_req_vtbl(),
        HttpReqInner {
            state: Mutex::new(HttpState {
                method: String::new(),
                url: String::new(),
                req_headers: Vec::new(),
                resp_headers: Vec::new(),
                status: 0,
                status_text: String::new(),
                response_bytes: Vec::new(),
                ready_state: 0,
                sink: None,
                options: HashMap::new(),
            }),
        },
    ) as *mut c_void
}
