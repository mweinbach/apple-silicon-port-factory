// Ported from Wine 11.23 dlls/mshtml/ (LGPL-2.1-or-later)
//! `mshtml.dll`: Microsoft HTML (Trident) Document, Window, Location, Element,
//! HTMLLoadOptions, and dialog/plugin entrypoints.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IClassFactory,
    IID_IDispatch, IID_IPersist, IID_IUnknown,
};
use crate::misc::oleaut32::{
    SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound, SysAllocString, SysFreeString,
    VariantClear, VariantInit,
};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (Wine 11.23 dlls/mshtml/mshtml_classes.idl & include/mshtml.idl)
// ---------------------------------------------------------------------------

pub const CLSID_HTMLDocument: Guid = guid("25336920-03f9-11cf-8fd0-00aa00686f13");
pub const CLSID_HTMLPluginDocument: Guid = guid("25336921-03f9-11cf-8fd0-00aa00686f13");
pub const CLSID_MHTMLDocument: Guid = guid("3050f3d9-98b5-11cf-bb82-00aa00bdce0b");
pub const CLSID_HTADocument: Guid = guid("3050f5c8-98b5-11cf-bb82-00aa00bdce0b");
pub const CLSID_HTMLLoadOptions: Guid = guid("18845040-0fa5-11d1-ba19-00c04fd912d0");
pub const CLSID_AboutProtocol: Guid = guid("3050f406-98b5-11cf-bb82-00aa00bdce0b");
pub const CLSID_JSProtocol: Guid = guid("3050f3b2-98b5-11cf-bb82-00aa00bdce0b");
pub const CLSID_MailtoProtocol: Guid = guid("3050f3da-98b5-11cf-bb82-00aa00bdce0b");
pub const CLSID_ResProtocol: Guid = guid("3050f3bc-98b5-11cf-bb82-00aa00bdce0b");
pub const CLSID_SysimageProtocol: Guid = guid("76e67a63-06e9-11d2-a840-006008059382");

pub const IID_IHTMLDocument: Guid = guid("626fc520-a41e-11cf-a731-00a0c9082637");
pub const IID_IHTMLDocument2: Guid = guid("332c4425-26cb-11d0-b483-00c04fd90119");
pub const IID_IHTMLFramesCollection2: Guid = guid("332c4426-26cb-11d0-b483-00c04fd90119");
pub const IID_IHTMLWindow2: Guid = guid("332c4427-26cb-11d0-b483-00c04fd90119");
pub const IID_IHTMLLocation: Guid = guid("163bb1e0-6e00-11cf-837a-48dc04c10000");
pub const IID_IHTMLElement: Guid = guid("3050f1ff-98b5-11cf-bb82-00aa00bdce0b");
pub const IID_IHTMLElementCollection: Guid = guid("3050f21f-98b5-11cf-bb82-00aa00bdce0b");
pub const IID_IHtmlLoadOptions: Guid = guid("a71a0808-0f88-11d1-ba19-00c04fd912d0");
pub const IID_IOptionArray: Guid = guid("22b6d492-0f88-11d1-ba19-00c04fd912d0");
pub const IID_IPersistStreamInit: Guid = guid("7fd52380-4e07-101b-ae2d-08002b2ec713");
pub const IID_IObjectSafety: Guid = guid("cb5bdc81-93c1-11cf-8f20-00805f2cd064");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

const NPERR_NO_ERROR: i16 = 0;
const NPERR_INVALID_FUNCTABLE_ERROR: i16 = 2;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static NEXT_TIMER_ID: AtomicU32 = AtomicU32::new(1);

// ---------------------------------------------------------------------------
// Helpers (unaligned-safe BSTR / VARIANT / URL parsing)
// ---------------------------------------------------------------------------

unsafe fn alloc_bstr(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

unsafe fn write_bstr_out(out: *mut *mut u16, s: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let b = alloc_bstr(s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out, b);
    S_OK
}

unsafe fn read_bstr_opt(p: *const u16) -> String {
    if p.is_null() {
        String::new()
    } else {
        from_wide(p)
    }
}

#[derive(Clone, Debug, Default)]
enum SimpleVariant {
    #[default]
    Empty,
    Bstr(String),
    I4(i32),
    Bool(bool),
}

impl SimpleVariant {
    unsafe fn from_raw(v: *const u8) -> Self {
        if v.is_null() {
            return Self::Empty;
        }
        let vt = std::ptr::read_unaligned(v as *const u16);
        match vt {
            VT_EMPTY => Self::Empty,
            VT_BSTR => {
                let p = std::ptr::read_unaligned(v.add(8) as *const *const u16);
                Self::Bstr(read_bstr_opt(p))
            }
            VT_I4 => Self::I4(std::ptr::read_unaligned(v.add(8) as *const i32)),
            VT_BOOL => Self::Bool(std::ptr::read_unaligned(v.add(8) as *const i16) != 0),
            _ => Self::Empty,
        }
    }

    unsafe fn write_to_raw(&self, dst: *mut u8) -> HRESULT {
        if dst.is_null() {
            return E_POINTER;
        }
        VariantInit(dst);
        match self {
            Self::Empty => S_OK,
            Self::Bstr(s) => {
                let b = alloc_bstr(s);
                if b.is_null() {
                    return E_OUTOFMEMORY;
                }
                std::ptr::write_unaligned(dst as *mut u16, VT_BSTR);
                std::ptr::write_unaligned(dst.add(8) as *mut *mut u16, b);
                S_OK
            }
            Self::I4(n) => {
                std::ptr::write_unaligned(dst as *mut u16, VT_I4);
                std::ptr::write_unaligned(dst.add(8) as *mut i32, *n);
                S_OK
            }
            Self::Bool(b) => {
                std::ptr::write_unaligned(dst as *mut u16, VT_BOOL);
                std::ptr::write_unaligned(
                    dst.add(8) as *mut i16,
                    if *b { VARIANT_TRUE } else { VARIANT_FALSE },
                );
                S_OK
            }
        }
    }
}

fn parse_url_parts(href: &str) -> (String, String, String, String, String, String, String) {
    // Returns (protocol, host, hostname, port, pathname, search, hash)
    let mut rest = href;
    let (rest_no_hash, hash) = match rest.find('#') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, String::new()),
    };
    rest = rest_no_hash;
    let (rest_no_query, search) = match rest.find('?') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, String::new()),
    };
    rest = rest_no_query;
    let (protocol, after_scheme) = match rest.find(':') {
        Some(idx) => (rest[..=idx].to_string(), &rest[idx + 1..]),
        None => (String::new(), rest),
    };
    if let Some(after_slashes) = after_scheme.strip_prefix("//") {
        let (authority, pathname) = match after_slashes.find('/') {
            Some(idx) => (&after_slashes[..idx], after_slashes[idx..].to_string()),
            None => (after_slashes, "/".to_string()),
        };
        let host = authority.to_string();
        let (hostname, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                (h.to_string(), p.to_string())
            }
            _ => (authority.to_string(), String::new()),
        };
        (protocol, host, hostname, port, pathname, search, hash)
    } else {
        (
            protocol,
            String::new(),
            String::new(),
            String::new(),
            after_scheme.to_string(),
            search,
            hash,
        )
    }
}

fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start_tag = lower.find("<title")?;
    let after_open = lower.get(start_tag..)?;
    let close_bracket = after_open.find('>')?;
    let content_start = start_tag + close_bracket + 1;
    let after_content = lower.get(content_start..)?;
    let end_rel = after_content.find("</title>")?;
    let content_end = content_start + end_rel;
    html.get(content_start..content_end).map(|s| s.trim().to_string())
}

// Generic IDispatch defaults.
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
    _itinfo: u32,
    _lcid: u32,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pptinfo);
    E_NOTIMPL
}

unsafe extern "win64" fn disp_get_ids_of_names_none<T>(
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

unsafe extern "win64" fn disp_invoke_none<T>(
    _this: *mut ComObj<T>,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _result: *mut u8,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// Shared HTML Document / Window State
// ---------------------------------------------------------------------------

struct HtmlDocState {
    title: String,
    url: String,
    domain: String,
    cookie: String,
    referrer: String,
    design_mode: String,
    charset: String,
    default_charset: String,
    ready_state: String,
    expando: bool,
    html_content: String,
    body_inner_html: String,
    body_inner_text: String,
    colors: HashMap<&'static str, SimpleVariant>,
    doc_events: HashMap<&'static str, SimpleVariant>,
    // Window properties
    window_name: String,
    status: String,
    default_status: String,
    closed: bool,
    scroll_x: i32,
    scroll_y: i32,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    offscreen_buffering: SimpleVariant,
    opener: SimpleVariant,
    win_events: HashMap<&'static str, SimpleVariant>,
}

impl Default for HtmlDocState {
    fn default() -> Self {
        Self {
            title: String::new(),
            url: "about:blank".to_string(),
            domain: String::new(),
            cookie: String::new(),
            referrer: String::new(),
            design_mode: "Inherit".to_string(),
            charset: "utf-8".to_string(),
            default_charset: "utf-8".to_string(),
            ready_state: "complete".to_string(),
            expando: true,
            html_content: String::new(),
            body_inner_html: String::new(),
            body_inner_text: String::new(),
            colors: HashMap::new(),
            doc_events: HashMap::new(),
            window_name: String::new(),
            status: String::new(),
            default_status: String::new(),
            closed: false,
            scroll_x: 0,
            scroll_y: 0,
            win_x: 0,
            win_y: 0,
            win_w: 800,
            win_h: 600,
            offscreen_buffering: SimpleVariant::Bstr("auto".to_string()),
            opener: SimpleVariant::Empty,
            win_events: HashMap::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// IHTMLLocation (24 slots: 0..7 IDispatch + 17 methods)
// ---------------------------------------------------------------------------

struct HtmlLocationInner {
    state: Arc<Mutex<HtmlDocState>>,
}

impl Drop for HtmlLocationInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PLoc = *mut ComObj<HtmlLocationInner>;

unsafe extern "win64" fn loc_qi(this: PLoc, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IHTMLLocation])
}

unsafe extern "win64" fn loc_put_href(this: PLoc, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let href = read_bstr_opt(v);
    let (_, _, hostname, _, _, _, _) = parse_url_parts(&href);
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.url = href;
    if !hostname.is_empty() {
        g.domain = hostname;
    }
    S_OK
}

unsafe extern "win64" fn loc_get_href(this: PLoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).url.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn loc_put_noop(_this: PLoc, _v: *const u16) -> HRESULT {
    S_OK
}

macro_rules! loc_part_getter {
    ($fn_name:ident, $idx:tt) => {
        unsafe extern "win64" fn $fn_name(this: PLoc, p: *mut *mut u16) -> HRESULT {
            if this.is_null() || p.is_null() {
                return E_POINTER;
            }
            let href = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).url.clone();
            let parts = parse_url_parts(&href);
            write_bstr_out(p, &parts.$idx)
        }
    };
}

loc_part_getter!(loc_get_protocol, 0);
loc_part_getter!(loc_get_host, 1);
loc_part_getter!(loc_get_hostname, 2);
loc_part_getter!(loc_get_port, 3);
loc_part_getter!(loc_get_pathname, 4);
loc_part_getter!(loc_get_search, 5);
loc_part_getter!(loc_get_hash, 6);

unsafe extern "win64" fn loc_reload(_this: PLoc, _flag: i16) -> HRESULT {
    S_OK
}

fn location_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 27]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            loc_qi as *const () as usize,
            com_add_ref::<HtmlLocationInner> as *const () as usize,
            com_release::<HtmlLocationInner> as *const () as usize,
            disp_get_type_info_count::<HtmlLocationInner> as *const () as usize,
            disp_get_type_info::<HtmlLocationInner> as *const () as usize,
            disp_get_ids_of_names_none::<HtmlLocationInner> as *const () as usize,
            disp_invoke_none::<HtmlLocationInner> as *const () as usize,
            loc_put_href as *const () as usize,       // 7: put_href
            loc_get_href as *const () as usize,       // 8: get_href
            loc_put_noop as *const () as usize,       // 9: put_protocol
            loc_get_protocol as *const () as usize,   // 10: get_protocol
            loc_put_noop as *const () as usize,       // 11: put_host
            loc_get_host as *const () as usize,       // 12: get_host
            loc_put_noop as *const () as usize,       // 13: put_hostname
            loc_get_hostname as *const () as usize,   // 14: get_hostname
            loc_put_noop as *const () as usize,       // 15: put_port
            loc_get_port as *const () as usize,       // 16: get_port
            loc_put_noop as *const () as usize,       // 17: put_pathname
            loc_get_pathname as *const () as usize,   // 18: get_pathname
            loc_put_noop as *const () as usize,       // 19: put_search
            loc_get_search as *const () as usize,     // 20: get_search
            loc_put_noop as *const () as usize,       // 21: put_hash
            loc_get_hash as *const () as usize,       // 22: get_hash
            loc_reload as *const () as usize,         // 23: reload
            loc_put_href as *const () as usize,       // 24: replace
            loc_put_href as *const () as usize,       // 25: assign
            loc_get_href as *const () as usize,       // 26: toString
        ]
    })
}

fn new_html_location(state: Arc<Mutex<HtmlDocState>>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(location_vtbl(), HtmlLocationInner { state }) as *mut c_void
}

// ---------------------------------------------------------------------------
// IHTMLElement (94 slots: 0..7 IDispatch + 7..93 IHTMLElement)
// ---------------------------------------------------------------------------

struct HtmlElementInner {
    tag_name: String,
    state: Mutex<HtmlElementState>,
    doc_state: Arc<Mutex<HtmlDocState>>,
    is_body: bool,
}

#[derive(Default)]
struct HtmlElementState {
    id: String,
    class_name: String,
    title: String,
    language: String,
    lang: String,
    inner_html: String,
    inner_text: String,
    attrs: HashMap<String, SimpleVariant>,
}

impl Drop for HtmlElementInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PElem = *mut ComObj<HtmlElementInner>;

unsafe extern "win64" fn elem_qi(this: PElem, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IHTMLElement])
}

unsafe extern "win64" fn elem_set_attribute(
    this: PElem,
    name: *const u16,
    val: *const u8,
    _flags: i32,
) -> HRESULT {
    if this.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    let key = read_bstr_opt(name).to_ascii_lowercase();
    let sv = SimpleVariant::from_raw(val);
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).attrs.insert(key, sv);
    S_OK
}

unsafe extern "win64" fn elem_get_attribute(
    this: PElem,
    name: *const u16,
    _flags: i32,
    out: *mut u8,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let key = read_bstr_opt(name).to_ascii_lowercase();
    let val = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attrs
        .get(&key)
        .cloned()
        .unwrap_or(SimpleVariant::Empty);
    val.write_to_raw(out)
}

unsafe extern "win64" fn elem_remove_attribute(
    this: PElem,
    name: *const u16,
    _flags: i32,
    pf_success: *mut i16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let key = read_bstr_opt(name).to_ascii_lowercase();
    let removed = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attrs
        .remove(&key)
        .is_some();
    if !pf_success.is_null() {
        std::ptr::write_unaligned(pf_success, if removed { VARIANT_TRUE } else { VARIANT_FALSE });
    }
    S_OK
}

unsafe extern "win64" fn elem_put_class_name(this: PElem, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).class_name = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn elem_get_class_name(this: PElem, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).class_name.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn elem_put_id(this: PElem, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).id = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn elem_get_id(this: PElem, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).id.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn elem_get_tag_name(this: PElem, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    write_bstr_out(p, &ComObj::inner(this).tag_name)
}

unsafe extern "win64" fn elem_get_null_obj(_this: PElem, p: *mut *mut c_void) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    write_null_out(p);
    S_OK
}

unsafe extern "win64" fn elem_put_var_noop(_this: PElem, _v: *const u8) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn elem_get_var_empty(_this: PElem, p: *mut u8) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    VariantInit(p);
    S_OK
}

unsafe extern "win64" fn elem_get_document(this: PElem, p: *mut *mut c_void) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let doc = new_html_document_with_state(Arc::clone(&ComObj::inner(this).doc_state));
    std::ptr::write_unaligned(p, doc);
    S_OK
}

unsafe extern "win64" fn elem_put_title(this: PElem, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).title = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn elem_get_title(this: PElem, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).title.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn elem_put_language(this: PElem, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).language = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn elem_get_language(this: PElem, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).language.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn elem_put_lang(this: PElem, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).lang = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn elem_get_lang(this: PElem, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).lang.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn elem_contains(
    this: PElem,
    child: *mut c_void,
    pf_result: *mut i16,
) -> HRESULT {
    if this.is_null() || pf_result.is_null() {
        return E_POINTER;
    }
    let same = (this as *mut c_void) == child;
    std::ptr::write_unaligned(pf_result, if same { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn elem_get_zero_i32(_this: PElem, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p, 0);
    S_OK
}

unsafe extern "win64" fn elem_put_inner_html(this: PElem, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = read_bstr_opt(v);
    let inner = ComObj::inner(this);
    if inner.is_body {
        inner.doc_state.lock().unwrap_or_else(|e| e.into_inner()).body_inner_html = s.clone();
    }
    inner.state.lock().unwrap_or_else(|e| e.into_inner()).inner_html = s;
    S_OK
}

unsafe extern "win64" fn elem_get_inner_html(this: PElem, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let s = if inner.is_body {
        inner.doc_state.lock().unwrap_or_else(|e| e.into_inner()).body_inner_html.clone()
    } else {
        inner.state.lock().unwrap_or_else(|e| e.into_inner()).inner_html.clone()
    };
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn elem_put_inner_text(this: PElem, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = read_bstr_opt(v);
    let inner = ComObj::inner(this);
    if inner.is_body {
        inner.doc_state.lock().unwrap_or_else(|e| e.into_inner()).body_inner_text = s.clone();
    }
    inner.state.lock().unwrap_or_else(|e| e.into_inner()).inner_text = s;
    S_OK
}

unsafe extern "win64" fn elem_get_inner_text(this: PElem, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let s = if inner.is_body {
        inner.doc_state.lock().unwrap_or_else(|e| e.into_inner()).body_inner_text.clone()
    } else {
        inner.state.lock().unwrap_or_else(|e| e.into_inner()).inner_text.clone()
    };
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn elem_get_outer_html(this: PElem, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let tag = &inner.tag_name;
    let body = if inner.is_body {
        inner.doc_state.lock().unwrap_or_else(|e| e.into_inner()).body_inner_html.clone()
    } else {
        inner.state.lock().unwrap_or_else(|e| e.into_inner()).inner_html.clone()
    };
    write_bstr_out(p, &format!("<{tag}>{body}</{tag}>"))
}

unsafe extern "win64" fn elem_insert_adjacent(
    this: PElem,
    _where_: *const u16,
    text: *const u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = read_bstr_opt(text);
    let inner = ComObj::inner(this);
    if inner.is_body {
        inner.doc_state.lock().unwrap_or_else(|e| e.into_inner()).body_inner_html.push_str(&s);
    }
    inner.state.lock().unwrap_or_else(|e| e.into_inner()).inner_html.push_str(&s);
    S_OK
}

unsafe extern "win64" fn elem_get_is_text_edit(_this: PElem, p: *mut i16) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p, VARIANT_FALSE);
    S_OK
}

unsafe extern "win64" fn elem_click(_this: PElem) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn elem_to_string(this: PElem, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    write_bstr_out(p, "[object HTMLElement]")
}

unsafe extern "win64" fn elem_get_collection(_this: PElem, p: *mut *mut c_void) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p, new_element_collection());
    S_OK
}

fn element_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 94]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            elem_qi as *const () as usize,                                     // 0
            com_add_ref::<HtmlElementInner> as *const () as usize,             // 1
            com_release::<HtmlElementInner> as *const () as usize,             // 2
            disp_get_type_info_count::<HtmlElementInner> as *const () as usize,// 3
            disp_get_type_info::<HtmlElementInner> as *const () as usize,      // 4
            disp_get_ids_of_names_none::<HtmlElementInner> as *const () as usize, // 5
            disp_invoke_none::<HtmlElementInner> as *const () as usize,        // 6
            elem_set_attribute as *const () as usize,                          // 7
            elem_get_attribute as *const () as usize,                          // 8
            elem_remove_attribute as *const () as usize,                       // 9
            elem_put_class_name as *const () as usize,                         // 10
            elem_get_class_name as *const () as usize,                         // 11
            elem_put_id as *const () as usize,                                 // 12
            elem_get_id as *const () as usize,                                 // 13
            elem_get_tag_name as *const () as usize,                           // 14
            elem_get_null_obj as *const () as usize,                           // 15: parentElement
            elem_get_null_obj as *const () as usize,                           // 16: style
            elem_put_var_noop as *const () as usize,                           // 17: put_onhelp
            elem_get_var_empty as *const () as usize,                          // 18: get_onhelp
            elem_put_var_noop as *const () as usize,                           // 19: put_onclick
            elem_get_var_empty as *const () as usize,                          // 20: get_onclick
            elem_put_var_noop as *const () as usize,                           // 21: put_ondblclick
            elem_get_var_empty as *const () as usize,                          // 22: get_ondblclick
            elem_put_var_noop as *const () as usize,                           // 23: put_onkeydown
            elem_get_var_empty as *const () as usize,                          // 24: get_onkeydown
            elem_put_var_noop as *const () as usize,                           // 25: put_onkeyup
            elem_get_var_empty as *const () as usize,                          // 26: get_onkeyup
            elem_put_var_noop as *const () as usize,                           // 27: put_onkeypress
            elem_get_var_empty as *const () as usize,                          // 28: get_onkeypress
            elem_put_var_noop as *const () as usize,                           // 29: put_onmouseout
            elem_get_var_empty as *const () as usize,                          // 30: get_onmouseout
            elem_put_var_noop as *const () as usize,                           // 31: put_onmouseover
            elem_get_var_empty as *const () as usize,                          // 32: get_onmouseover
            elem_put_var_noop as *const () as usize,                           // 33: put_onmousemove
            elem_get_var_empty as *const () as usize,                          // 34: get_onmousemove
            elem_put_var_noop as *const () as usize,                           // 35: put_onmousedown
            elem_get_var_empty as *const () as usize,                          // 36: get_onmousedown
            elem_put_var_noop as *const () as usize,                           // 37: put_onmouseup
            elem_get_var_empty as *const () as usize,                          // 38: get_onmouseup
            elem_get_document as *const () as usize,                           // 39: document
            elem_put_title as *const () as usize,                              // 40: put_title
            elem_get_title as *const () as usize,                              // 41: get_title
            elem_put_language as *const () as usize,                           // 42: put_language
            elem_get_language as *const () as usize,                           // 43: get_language
            elem_put_var_noop as *const () as usize,                           // 44: put_onselectstart
            elem_get_var_empty as *const () as usize,                          // 45: get_onselectstart
            elem_put_var_noop as *const () as usize,                           // 46: scrollIntoView
            elem_contains as *const () as usize,                               // 47: contains
            elem_get_zero_i32 as *const () as usize,                           // 48: sourceIndex
            elem_get_var_empty as *const () as usize,                          // 49: recordNumber
            elem_put_lang as *const () as usize,                               // 50: put_lang
            elem_get_lang as *const () as usize,                               // 51: get_lang
            elem_get_zero_i32 as *const () as usize,                           // 52: offsetLeft
            elem_get_zero_i32 as *const () as usize,                           // 53: offsetTop
            elem_get_zero_i32 as *const () as usize,                           // 54: offsetWidth
            elem_get_zero_i32 as *const () as usize,                           // 55: offsetHeight
            elem_get_null_obj as *const () as usize,                           // 56: offsetParent
            elem_put_inner_html as *const () as usize,                         // 57: put_innerHTML
            elem_get_inner_html as *const () as usize,                         // 58: get_innerHTML
            elem_put_inner_text as *const () as usize,                         // 59: put_innerText
            elem_get_inner_text as *const () as usize,                         // 60: get_innerText
            elem_put_inner_html as *const () as usize,                         // 61: put_outerHTML
            elem_get_outer_html as *const () as usize,                         // 62: get_outerHTML
            elem_put_inner_text as *const () as usize,                         // 63: put_outerText
            elem_get_inner_text as *const () as usize,                         // 64: get_outerText
            elem_insert_adjacent as *const () as usize,                        // 65: insertAdjacentHTML
            elem_insert_adjacent as *const () as usize,                        // 66: insertAdjacentText
            elem_get_null_obj as *const () as usize,                           // 67: parentTextEdit
            elem_get_is_text_edit as *const () as usize,                       // 68: isTextEdit
            elem_click as *const () as usize,                                  // 69: click
            elem_get_null_obj as *const () as usize,                           // 70: filters
            elem_put_var_noop as *const () as usize,                           // 71: put_ondragstart
            elem_get_var_empty as *const () as usize,                          // 72: get_ondragstart
            elem_to_string as *const () as usize,                              // 73: toString
            elem_put_var_noop as *const () as usize,                           // 74: put_onbeforeupdate
            elem_get_var_empty as *const () as usize,                          // 75: get_onbeforeupdate
            elem_put_var_noop as *const () as usize,                           // 76: put_onafterupdate
            elem_get_var_empty as *const () as usize,                          // 77: get_onafterupdate
            elem_put_var_noop as *const () as usize,                           // 78: put_onerrorupdate
            elem_get_var_empty as *const () as usize,                          // 79: get_onerrorupdate
            elem_put_var_noop as *const () as usize,                           // 80: put_onrowexit
            elem_get_var_empty as *const () as usize,                          // 81: get_onrowexit
            elem_put_var_noop as *const () as usize,                           // 82: put_onrowenter
            elem_get_var_empty as *const () as usize,                          // 83: get_onrowenter
            elem_put_var_noop as *const () as usize,                           // 84: put_ondatasetchanged
            elem_get_var_empty as *const () as usize,                          // 85: get_ondatasetchanged
            elem_put_var_noop as *const () as usize,                           // 86: put_ondataavailable
            elem_get_var_empty as *const () as usize,                          // 87: get_ondataavailable
            elem_put_var_noop as *const () as usize,                           // 88: put_ondatasetcomplete
            elem_get_var_empty as *const () as usize,                          // 89: get_ondatasetcomplete
            elem_put_var_noop as *const () as usize,                           // 90: put_onfilterchange
            elem_get_var_empty as *const () as usize,                          // 91: get_onfilterchange
            elem_get_collection as *const () as usize,                         // 92: children
            elem_get_collection as *const () as usize,                         // 93: all
        ]
    })
}

fn new_html_element(tag: &str, doc_state: Arc<Mutex<HtmlDocState>>, is_body: bool) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        element_vtbl(),
        HtmlElementInner {
            tag_name: tag.to_ascii_uppercase(),
            state: Mutex::new(HtmlElementState::default()),
            doc_state,
            is_body,
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IHTMLElementCollection (13 slots: 0..7 IDispatch + 7..12)
// ---------------------------------------------------------------------------

struct HtmlElementCollectionInner;

impl Drop for HtmlElementCollectionInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PCol = *mut ComObj<HtmlElementCollectionInner>;

unsafe extern "win64" fn col_qi(this: PCol, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IHTMLElementCollection])
}

unsafe extern "win64" fn col_to_string(_this: PCol, p: *mut *mut u16) -> HRESULT {
    write_bstr_out(p, "[object HTMLCollection]")
}

unsafe extern "win64" fn col_put_length(_this: PCol, _v: i32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn col_get_length(_this: PCol, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p, 0);
    S_OK
}

unsafe extern "win64" fn col_new_enum(_this: PCol, p: *mut *mut c_void) -> HRESULT {
    write_null_out(p);
    E_NOTIMPL
}

unsafe extern "win64" fn col_item(
    _this: PCol,
    _name: *const u8,
    _index: *const u8,
    pdisp: *mut *mut c_void,
) -> HRESULT {
    if pdisp.is_null() {
        return E_POINTER;
    }
    write_null_out(pdisp);
    S_OK
}

unsafe extern "win64" fn col_tags(
    _this: PCol,
    _tag_name: *const u8,
    pdisp: *mut *mut c_void,
) -> HRESULT {
    if pdisp.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdisp, new_element_collection());
    S_OK
}

fn element_collection_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            col_qi as *const () as usize,
            com_add_ref::<HtmlElementCollectionInner> as *const () as usize,
            com_release::<HtmlElementCollectionInner> as *const () as usize,
            disp_get_type_info_count::<HtmlElementCollectionInner> as *const () as usize,
            disp_get_type_info::<HtmlElementCollectionInner> as *const () as usize,
            disp_get_ids_of_names_none::<HtmlElementCollectionInner> as *const () as usize,
            disp_invoke_none::<HtmlElementCollectionInner> as *const () as usize,
            col_to_string as *const () as usize,
            col_put_length as *const () as usize,
            col_get_length as *const () as usize,
            col_new_enum as *const () as usize,
            col_item as *const () as usize,
            col_tags as *const () as usize,
        ]
    })
}

fn new_element_collection() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(element_collection_vtbl(), HtmlElementCollectionInner) as *mut c_void
}

// ---------------------------------------------------------------------------
// IHTMLWindow2 (77 slots: 0..7 IDispatch + 7..8 IHTMLFramesCollection2 + 9..76 IHTMLWindow2)
// ---------------------------------------------------------------------------

struct HtmlWindowInner {
    state: Arc<Mutex<HtmlDocState>>,
}

impl Drop for HtmlWindowInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PWin = *mut ComObj<HtmlWindowInner>;

unsafe extern "win64" fn win_qi(this: PWin, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IDispatch, IID_IHTMLFramesCollection2, IID_IHTMLWindow2],
    )
}

unsafe extern "win64" fn win_frames_item(
    _this: PWin,
    _idx: *const u8,
    pvar_res: *mut u8,
) -> HRESULT {
    if pvar_res.is_null() {
        return E_POINTER;
    }
    VariantInit(pvar_res);
    DISP_E_MEMBERNOTFOUND
}

unsafe extern "win64" fn win_frames_length(_this: PWin, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p, 0);
    S_OK
}

unsafe extern "win64" fn win_get_self_win(this: PWin, p: *mut *mut c_void) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    ComObj::add_ref(this);
    std::ptr::write_unaligned(p, this as *mut c_void);
    S_OK
}

unsafe extern "win64" fn win_put_default_status(this: PWin, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).default_status =
        read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn win_get_default_status(this: PWin, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).default_status.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn win_put_status(this: PWin, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).status = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn win_get_status(this: PWin, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).status.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn win_set_timer(
    _this: PWin,
    _expr: *const u16,
    _msec: i32,
    _lang: *const u8,
    ptimer: *mut i32,
) -> HRESULT {
    if ptimer.is_null() {
        return E_POINTER;
    }
    let id = NEXT_TIMER_ID.fetch_add(1, Ordering::Relaxed) as i32;
    std::ptr::write_unaligned(ptimer, id);
    S_OK
}

unsafe extern "win64" fn win_clear_timer(_this: PWin, _timer_id: i32) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn win_alert(_this: PWin, _msg: *const u16) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn win_confirm(_this: PWin, _msg: *const u16, confirmed: *mut i16) -> HRESULT {
    if confirmed.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(confirmed, VARIANT_FALSE);
    S_OK
}

unsafe extern "win64" fn win_prompt(
    _this: PWin,
    _msg: *const u16,
    defstr: *const u16,
    textdata: *mut u8,
) -> HRESULT {
    if textdata.is_null() {
        return E_POINTER;
    }
    SimpleVariant::Bstr(read_bstr_opt(defstr)).write_to_raw(textdata)
}

unsafe extern "win64" fn win_get_null_obj(_this: PWin, p: *mut *mut c_void) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    write_null_out(p);
    S_OK
}

unsafe extern "win64" fn win_get_location(this: PWin, p: *mut *mut c_void) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let loc = new_html_location(Arc::clone(&ComObj::inner(this).state));
    std::ptr::write_unaligned(p, loc);
    S_OK
}

unsafe extern "win64" fn win_close(this: PWin) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
    S_OK
}

unsafe extern "win64" fn win_put_opener(this: PWin, v: *const u8) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).opener =
        SimpleVariant::from_raw(v);
    S_OK
}

unsafe extern "win64" fn win_get_opener(this: PWin, p: *mut u8) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let sv = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).opener.clone();
    sv.write_to_raw(p)
}

unsafe extern "win64" fn win_put_name(this: PWin, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).window_name = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn win_get_name(this: PWin, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).window_name.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn win_open(
    this: PWin,
    url: *const u16,
    name: *const u16,
    _features: *const u16,
    _replace: i16,
    out_win: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = HtmlDocState::default();
    let u = read_bstr_opt(url);
    if !u.is_empty() {
        st.url = u;
    }
    st.window_name = read_bstr_opt(name);
    let child = new_html_window(Arc::new(Mutex::new(st)));
    if !out_win.is_null() {
        std::ptr::write_unaligned(out_win, child);
    } else {
        com_call_release(child);
    }
    S_OK
}

unsafe extern "win64" fn win_navigate(this: PWin, url: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let u = read_bstr_opt(url);
    let (_, _, hostname, _, _, _, _) = parse_url_parts(&u);
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.url = u;
    if !hostname.is_empty() {
        g.domain = hostname;
    }
    S_OK
}

macro_rules! win_event_pair {
    ($put_fn:ident, $get_fn:ident, $key:literal) => {
        unsafe extern "win64" fn $put_fn(this: PWin, v: *const u8) -> HRESULT {
            if this.is_null() {
                return E_INVALIDARG;
            }
            let sv = SimpleVariant::from_raw(v);
            ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).win_events.insert($key, sv);
            S_OK
        }
        unsafe extern "win64" fn $get_fn(this: PWin, p: *mut u8) -> HRESULT {
            if this.is_null() || p.is_null() {
                return E_POINTER;
            }
            let sv = ComObj::inner(this)
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .win_events
                .get($key)
                .cloned()
                .unwrap_or(SimpleVariant::Empty);
            sv.write_to_raw(p)
        }
    };
}

win_event_pair!(win_put_onfocus, win_get_onfocus, "onfocus");
win_event_pair!(win_put_onblur, win_get_onblur, "onblur");
win_event_pair!(win_put_onload, win_get_onload, "onload");
win_event_pair!(win_put_onbeforeunload, win_get_onbeforeunload, "onbeforeunload");
win_event_pair!(win_put_onunload, win_get_onunload, "onunload");
win_event_pair!(win_put_onhelp, win_get_onhelp, "onhelp");
win_event_pair!(win_put_onerror, win_get_onerror, "onerror");
win_event_pair!(win_put_onresize, win_get_onresize, "onresize");
win_event_pair!(win_put_onscroll, win_get_onscroll, "onscroll");

unsafe extern "win64" fn win_get_document(this: PWin, p: *mut *mut c_void) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let doc = new_html_document_with_state(Arc::clone(&ComObj::inner(this).state));
    std::ptr::write_unaligned(p, doc);
    S_OK
}

unsafe extern "win64" fn win_show_modal_dialog(
    _this: PWin,
    _dialog: *const u16,
    _arg_in: *const u8,
    _options: *const u8,
    arg_out: *mut u8,
) -> HRESULT {
    if !arg_out.is_null() {
        VariantInit(arg_out);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn win_show_help(
    _this: PWin,
    _url: *const u16,
    _arg: *const u8,
    _features: *const u16,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn win_noop(_this: PWin) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn win_get_closed(this: PWin, p: *mut i16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let c = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).closed;
    std::ptr::write_unaligned(p, if c { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn win_scroll_to(this: PWin, x: i32, y: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.scroll_x = x;
    g.scroll_y = y;
    S_OK
}

unsafe extern "win64" fn win_scroll_by(this: PWin, dx: i32, dy: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.scroll_x = g.scroll_x.saturating_add(dx);
    g.scroll_y = g.scroll_y.saturating_add(dy);
    S_OK
}

unsafe extern "win64" fn win_move_to(this: PWin, x: i32, y: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.win_x = x;
    g.win_y = y;
    S_OK
}

unsafe extern "win64" fn win_move_by(this: PWin, dx: i32, dy: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.win_x = g.win_x.saturating_add(dx);
    g.win_y = g.win_y.saturating_add(dy);
    S_OK
}

unsafe extern "win64" fn win_resize_to(this: PWin, w: i32, h: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.win_w = w.max(0);
    g.win_h = h.max(0);
    S_OK
}

unsafe extern "win64" fn win_resize_by(this: PWin, dw: i32, dh: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.win_w = g.win_w.saturating_add(dw).max(0);
    g.win_h = g.win_h.saturating_add(dh).max(0);
    S_OK
}

unsafe extern "win64" fn win_put_offscreen_buffering(this: PWin, v: *const u8) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).offscreen_buffering =
        SimpleVariant::from_raw(v);
    S_OK
}

unsafe extern "win64" fn win_get_offscreen_buffering(this: PWin, p: *mut u8) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let sv = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .offscreen_buffering
        .clone();
    sv.write_to_raw(p)
}

unsafe extern "win64" fn win_exec_script(
    _this: PWin,
    _scode: *const u16,
    _lang: *const u16,
    pvar_ret: *mut u8,
) -> HRESULT {
    if !pvar_ret.is_null() {
        VariantInit(pvar_ret);
    }
    S_OK
}

unsafe extern "win64" fn win_to_string(_this: PWin, p: *mut *mut u16) -> HRESULT {
    write_bstr_out(p, "[object Window]")
}

fn window2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 77]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            win_qi as *const () as usize,                                      // 0
            com_add_ref::<HtmlWindowInner> as *const () as usize,              // 1
            com_release::<HtmlWindowInner> as *const () as usize,              // 2
            disp_get_type_info_count::<HtmlWindowInner> as *const () as usize, // 3
            disp_get_type_info::<HtmlWindowInner> as *const () as usize,       // 4
            disp_get_ids_of_names_none::<HtmlWindowInner> as *const () as usize, // 5
            disp_invoke_none::<HtmlWindowInner> as *const () as usize,         // 6
            win_frames_item as *const () as usize,                             // 7: item
            win_frames_length as *const () as usize,                           // 8: length
            win_get_self_win as *const () as usize,                            // 9: frames
            win_put_default_status as *const () as usize,                      // 10: put_defaultStatus
            win_get_default_status as *const () as usize,                      // 11: get_defaultStatus
            win_put_status as *const () as usize,                              // 12: put_status
            win_get_status as *const () as usize,                              // 13: get_status
            win_set_timer as *const () as usize,                               // 14: setTimeout
            win_clear_timer as *const () as usize,                             // 15: clearTimeout
            win_alert as *const () as usize,                                   // 16: alert
            win_confirm as *const () as usize,                                 // 17: confirm
            win_prompt as *const () as usize,                                  // 18: prompt
            win_get_null_obj as *const () as usize,                            // 19: Image
            win_get_location as *const () as usize,                            // 20: location
            win_get_null_obj as *const () as usize,                            // 21: history
            win_close as *const () as usize,                                   // 22: close
            win_put_opener as *const () as usize,                              // 23: put_opener
            win_get_opener as *const () as usize,                              // 24: get_opener
            win_get_null_obj as *const () as usize,                            // 25: navigator
            win_put_name as *const () as usize,                                // 26: put_name
            win_get_name as *const () as usize,                                // 27: get_name
            win_get_self_win as *const () as usize,                            // 28: parent
            win_open as *const () as usize,                                    // 29: open
            win_get_self_win as *const () as usize,                            // 30: self
            win_get_self_win as *const () as usize,                            // 31: top
            win_get_self_win as *const () as usize,                            // 32: window
            win_navigate as *const () as usize,                                // 33: navigate
            win_put_onfocus as *const () as usize,                             // 34
            win_get_onfocus as *const () as usize,                             // 35
            win_put_onblur as *const () as usize,                              // 36
            win_get_onblur as *const () as usize,                              // 37
            win_put_onload as *const () as usize,                              // 38
            win_get_onload as *const () as usize,                              // 39
            win_put_onbeforeunload as *const () as usize,                      // 40
            win_get_onbeforeunload as *const () as usize,                      // 41
            win_put_onunload as *const () as usize,                            // 42
            win_get_onunload as *const () as usize,                            // 43
            win_put_onhelp as *const () as usize,                              // 44
            win_get_onhelp as *const () as usize,                              // 45
            win_put_onerror as *const () as usize,                             // 46
            win_get_onerror as *const () as usize,                             // 47
            win_put_onresize as *const () as usize,                            // 48
            win_get_onresize as *const () as usize,                            // 49
            win_put_onscroll as *const () as usize,                            // 50
            win_get_onscroll as *const () as usize,                            // 51
            win_get_document as *const () as usize,                            // 52: document
            win_get_null_obj as *const () as usize,                            // 53: event
            win_get_null_obj as *const () as usize,                            // 54: _newEnum
            win_show_modal_dialog as *const () as usize,                       // 55: showModalDialog
            win_show_help as *const () as usize,                               // 56: showHelp
            win_get_null_obj as *const () as usize,                            // 57: screen
            win_get_null_obj as *const () as usize,                            // 58: Option
            win_noop as *const () as usize,                                    // 59: focus
            win_get_closed as *const () as usize,                              // 60: closed
            win_noop as *const () as usize,                                    // 61: blur
            win_scroll_to as *const () as usize,                               // 62: scroll
            win_get_null_obj as *const () as usize,                            // 63: clientInformation
            win_set_timer as *const () as usize,                               // 64: setInterval
            win_clear_timer as *const () as usize,                             // 65: clearInterval
            win_put_offscreen_buffering as *const () as usize,                 // 66: put_offscreenBuffering
            win_get_offscreen_buffering as *const () as usize,                 // 67: get_offscreenBuffering
            win_exec_script as *const () as usize,                             // 68: execScript
            win_to_string as *const () as usize,                               // 69: toString
            win_scroll_by as *const () as usize,                               // 70: scrollBy
            win_scroll_to as *const () as usize,                               // 71: scrollTo
            win_move_to as *const () as usize,                                 // 72: moveTo
            win_move_by as *const () as usize,                                 // 73: moveBy
            win_resize_to as *const () as usize,                               // 74: resizeTo
            win_resize_by as *const () as usize,                               // 75: resizeBy
            win_get_null_obj as *const () as usize,                            // 76: external
        ]
    })
}

fn new_html_window(state: Arc<Mutex<HtmlDocState>>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(window2_vtbl(), HtmlWindowInner { state }) as *mut c_void
}

// ---------------------------------------------------------------------------
// IHTMLDocument2 (116 slots: 0..7 IDispatch + 7 IHTMLDocument + 8..115 IHTMLDocument2)
// ---------------------------------------------------------------------------

struct HtmlDocInner {
    state: Arc<Mutex<HtmlDocState>>,
    clsid: Guid,
}

impl Drop for HtmlDocInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

#[repr(C)]
struct HtmlDocComObj {
    doc_vtbl: *const usize,
    persist_vtbl: *const usize,
    safety_vtbl: *const usize,
    refs: AtomicU32,
    inner: HtmlDocInner,
}

impl HtmlDocComObj {
    unsafe fn from_persist(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn from_safety(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(2 * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn add_ref(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe fn release(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
    unsafe fn query_interface(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if this.is_null() {
            return E_INVALIDARG;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown
            || iid == IID_IDispatch
            || iid == IID_IHTMLDocument
            || iid == IID_IHTMLDocument2
        {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IPersist || iid == IID_IPersistStreamInit {
            Self::add_ref(this);
            let p = std::ptr::addr_of_mut!((*this).persist_vtbl) as *mut c_void;
            std::ptr::write_unaligned(ppv, p);
            S_OK
        } else if iid == IID_IObjectSafety {
            Self::add_ref(this);
            let p = std::ptr::addr_of_mut!((*this).safety_vtbl) as *mut c_void;
            std::ptr::write_unaligned(ppv, p);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
}

type PDoc = *mut HtmlDocComObj;

unsafe extern "win64" fn doc_qi(this: PDoc, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    HtmlDocComObj::query_interface(this, riid, ppv)
}
unsafe extern "win64" fn doc_add_ref(this: PDoc) -> u32 {
    HtmlDocComObj::add_ref(this)
}
unsafe extern "win64" fn doc_release(this: PDoc) -> u32 {
    HtmlDocComObj::release(this)
}
unsafe extern "win64" fn doc_get_type_info_count(_this: PDoc, pctinfo: *mut u32) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}
unsafe extern "win64" fn doc_get_type_info(
    _this: PDoc,
    _i: u32,
    _lcid: u32,
    ppt: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppt);
    E_NOTIMPL
}
unsafe extern "win64" fn doc_get_ids_of_names(
    _this: PDoc,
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
unsafe extern "win64" fn doc_invoke(
    _this: PDoc,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut u8,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

unsafe extern "win64" fn doc_get_script(this: PDoc, p: *mut *mut c_void) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let w = new_html_window(Arc::clone(&(*this).inner.state));
    std::ptr::write_unaligned(p, w);
    S_OK
}

unsafe extern "win64" fn doc_get_collection(_this: PDoc, p: *mut *mut c_void) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p, new_element_collection());
    S_OK
}

unsafe extern "win64" fn doc_get_body(this: PDoc, p: *mut *mut c_void) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let body = new_html_element("BODY", Arc::clone(&(*this).inner.state), true);
    std::ptr::write_unaligned(p, body);
    S_OK
}

unsafe extern "win64" fn doc_get_null_obj(_this: PDoc, p: *mut *mut c_void) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    write_null_out(p);
    S_OK
}

unsafe extern "win64" fn doc_put_title(this: PDoc, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).title = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn doc_get_title(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).title.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_put_design_mode(this: PDoc, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = read_bstr_opt(v);
    let norm = if s.eq_ignore_ascii_case("on") {
        "On"
    } else if s.eq_ignore_ascii_case("off") {
        "Off"
    } else {
        "Inherit"
    };
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).design_mode = norm.to_string();
    S_OK
}

unsafe extern "win64" fn doc_get_design_mode(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).design_mode.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_get_ready_state(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).ready_state.clone();
    write_bstr_out(p, &s)
}

macro_rules! doc_color_pair {
    ($put_fn:ident, $get_fn:ident, $key:literal) => {
        unsafe extern "win64" fn $put_fn(this: PDoc, v: *const u8) -> HRESULT {
            if this.is_null() {
                return E_INVALIDARG;
            }
            let sv = SimpleVariant::from_raw(v);
            (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).colors.insert($key, sv);
            S_OK
        }
        unsafe extern "win64" fn $get_fn(this: PDoc, p: *mut u8) -> HRESULT {
            if this.is_null() || p.is_null() {
                return E_POINTER;
            }
            let sv = (*this)
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .colors
                .get($key)
                .cloned()
                .unwrap_or_else(|| SimpleVariant::Bstr(String::new()));
            sv.write_to_raw(p)
        }
    };
}

doc_color_pair!(doc_put_alink_color, doc_get_alink_color, "alinkColor");
doc_color_pair!(doc_put_bg_color, doc_get_bg_color, "bgColor");
doc_color_pair!(doc_put_fg_color, doc_get_fg_color, "fgColor");
doc_color_pair!(doc_put_link_color, doc_get_link_color, "linkColor");
doc_color_pair!(doc_put_vlink_color, doc_get_vlink_color, "vlinkColor");

macro_rules! doc_event_pair {
    ($put_fn:ident, $get_fn:ident, $key:literal) => {
        unsafe extern "win64" fn $put_fn(this: PDoc, v: *const u8) -> HRESULT {
            if this.is_null() {
                return E_INVALIDARG;
            }
            let sv = SimpleVariant::from_raw(v);
            (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).doc_events.insert($key, sv);
            S_OK
        }
        unsafe extern "win64" fn $get_fn(this: PDoc, p: *mut u8) -> HRESULT {
            if this.is_null() || p.is_null() {
                return E_POINTER;
            }
            let sv = (*this)
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .doc_events
                .get($key)
                .cloned()
                .unwrap_or(SimpleVariant::Empty);
            sv.write_to_raw(p)
        }
    };
}

doc_event_pair!(doc_put_onhelp, doc_get_onhelp, "onhelp");
doc_event_pair!(doc_put_onclick, doc_get_onclick, "onclick");
doc_event_pair!(doc_put_ondblclick, doc_get_ondblclick, "ondblclick");
doc_event_pair!(doc_put_onkeyup, doc_get_onkeyup, "onkeyup");
doc_event_pair!(doc_put_onkeydown, doc_get_onkeydown, "onkeydown");
doc_event_pair!(doc_put_onkeypress, doc_get_onkeypress, "onkeypress");
doc_event_pair!(doc_put_onmouseup, doc_get_onmouseup, "onmouseup");
doc_event_pair!(doc_put_onmousedown, doc_get_onmousedown, "onmousedown");
doc_event_pair!(doc_put_onmousemove, doc_get_onmousemove, "onmousemove");
doc_event_pair!(doc_put_onmouseout, doc_get_onmouseout, "onmouseout");
doc_event_pair!(doc_put_onmouseover, doc_get_onmouseover, "onmouseover");
doc_event_pair!(doc_put_onreadystatechange, doc_get_onreadystatechange, "onreadystatechange");
doc_event_pair!(doc_put_onafterupdate, doc_get_onafterupdate, "onafterupdate");
doc_event_pair!(doc_put_onrowexit, doc_get_onrowexit, "onrowexit");
doc_event_pair!(doc_put_onrowenter, doc_get_onrowenter, "onrowenter");
doc_event_pair!(doc_put_ondragstart, doc_get_ondragstart, "ondragstart");
doc_event_pair!(doc_put_onselectstart, doc_get_onselectstart, "onselectstart");
doc_event_pair!(doc_put_onbeforeupdate, doc_get_onbeforeupdate, "onbeforeupdate");
doc_event_pair!(doc_put_onerrorupdate, doc_get_onerrorupdate, "onerrorupdate");

unsafe extern "win64" fn doc_get_referrer(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).referrer.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_get_location(this: PDoc, p: *mut *mut c_void) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p, new_html_location(Arc::clone(&(*this).inner.state)));
    S_OK
}

unsafe extern "win64" fn doc_get_empty_bstr(_this: PDoc, p: *mut *mut u16) -> HRESULT {
    write_bstr_out(p, "")
}

unsafe extern "win64" fn doc_put_url(this: PDoc, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let u = read_bstr_opt(v);
    let (_, _, hostname, _, _, _, _) = parse_url_parts(&u);
    let mut g = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    g.url = u;
    if !hostname.is_empty() {
        g.domain = hostname;
    }
    S_OK
}

unsafe extern "win64" fn doc_get_url(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).url.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_put_domain(this: PDoc, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).domain = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn doc_get_domain(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).domain.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_put_cookie(this: PDoc, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).cookie = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn doc_get_cookie(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).cookie.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_put_expando(this: PDoc, v: i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).expando = v != 0;
    S_OK
}

unsafe extern "win64" fn doc_get_expando(this: PDoc, p: *mut i16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let e = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).expando;
    std::ptr::write_unaligned(p, if e { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn doc_put_charset(this: PDoc, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).charset = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn doc_get_charset(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).charset.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_put_default_charset(this: PDoc, v: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).default_charset = read_bstr_opt(v);
    S_OK
}

unsafe extern "win64" fn doc_get_default_charset(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let s = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).default_charset.clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_get_mime_type(_this: PDoc, p: *mut *mut u16) -> HRESULT {
    write_bstr_out(p, "HTML Document")
}

unsafe extern "win64" fn doc_get_file_size(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let len = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).html_content.len();
    write_bstr_out(p, &len.to_string())
}

unsafe extern "win64" fn doc_get_protocol(this: PDoc, p: *mut *mut u16) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let url = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).url.clone();
    let proto = if url.starts_with("https:") {
        "HyperText Transfer Protocol with Privacy"
    } else if url.starts_with("http:") {
        "HyperText Transfer Protocol"
    } else if url.starts_with("file:") {
        "File Protocol"
    } else {
        "Unknown Protocol"
    };
    write_bstr_out(p, proto)
}

unsafe fn doc_write_impl(this: PDoc, psa: *mut u8, newline: bool) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut appended = String::new();
    if !psa.is_null() {
        let mut lb = 0i32;
        let mut ub = -1i32;
        if SafeArrayGetLBound(psa, 1, &mut lb) == S_OK && SafeArrayGetUBound(psa, 1, &mut ub) == S_OK {
            for idx in lb..=ub {
                let mut var = [0u8; 24];
                VariantInit(var.as_mut_ptr());
                if SafeArrayGetElement(psa, &idx, var.as_mut_ptr() as *mut c_void) == S_OK {
                    let vt = std::ptr::read_unaligned(var.as_ptr() as *const u16);
                    if vt == VT_BSTR {
                        let b = std::ptr::read_unaligned(var.as_ptr().add(8) as *const *const u16);
                        appended.push_str(&read_bstr_opt(b));
                    } else if vt == VT_I4 {
                        let n = std::ptr::read_unaligned(var.as_ptr().add(8) as *const i32);
                        appended.push_str(&n.to_string());
                    }
                    let _ = VariantClear(var.as_mut_ptr());
                }
            }
        }
    }
    if newline {
        appended.push('\n');
    }
    let mut g = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    g.html_content.push_str(&appended);
    if let Some(t) = extract_html_title(&g.html_content) {
        g.title = t;
    }
    S_OK
}

unsafe extern "win64" fn doc_write(this: PDoc, psa: *mut u8) -> HRESULT {
    doc_write_impl(this, psa, false)
}

unsafe extern "win64" fn doc_writeln(this: PDoc, psa: *mut u8) -> HRESULT {
    doc_write_impl(this, psa, true)
}

unsafe extern "win64" fn doc_open(
    this: PDoc,
    _url: *const u16,
    _name: *const u8,
    _features: *const u8,
    _replace: *const u8,
    out_win: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    {
        let mut g = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        g.html_content.clear();
        g.ready_state = "loading".to_string();
    }
    if !out_win.is_null() {
        std::ptr::write_unaligned(out_win, new_html_window(Arc::clone(&(*this).inner.state)));
    }
    S_OK
}

unsafe extern "win64" fn doc_close(this: PDoc) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).ready_state =
        "complete".to_string();
    S_OK
}

unsafe extern "win64" fn doc_clear(this: PDoc) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).html_content.clear();
    S_OK
}

unsafe extern "win64" fn doc_query_cmd_bool(
    _this: PDoc,
    _cmd_id: *const u16,
    pf_ret: *mut i16,
) -> HRESULT {
    if pf_ret.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pf_ret, VARIANT_FALSE);
    S_OK
}

unsafe extern "win64" fn doc_query_cmd_text(
    _this: PDoc,
    _cmd_id: *const u16,
    out: *mut *mut u16,
) -> HRESULT {
    write_bstr_out(out, "")
}

unsafe extern "win64" fn doc_query_cmd_value(
    _this: PDoc,
    _cmd_id: *const u16,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    VariantInit(out);
    S_OK
}

unsafe extern "win64" fn doc_exec_command(
    _this: PDoc,
    _cmd_id: *const u16,
    _show_ui: i16,
    _val: *const u8,
    pf_ret: *mut i16,
) -> HRESULT {
    if !pf_ret.is_null() {
        std::ptr::write_unaligned(pf_ret, VARIANT_FALSE);
    }
    S_OK
}

unsafe extern "win64" fn doc_create_element(
    this: PDoc,
    tag: *const u16,
    new_elem: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || new_elem.is_null() {
        return E_POINTER;
    }
    let tag_s = read_bstr_opt(tag);
    if tag_s.is_empty() {
        write_null_out(new_elem);
        return E_INVALIDARG;
    }
    let elem = new_html_element(&tag_s, Arc::clone(&(*this).inner.state), false);
    std::ptr::write_unaligned(new_elem, elem);
    S_OK
}

unsafe extern "win64" fn doc_element_from_point(
    _this: PDoc,
    _x: i32,
    _y: i32,
    elem_hit: *mut *mut c_void,
) -> HRESULT {
    if elem_hit.is_null() {
        return E_POINTER;
    }
    write_null_out(elem_hit);
    S_OK
}

unsafe extern "win64" fn doc_to_string(_this: PDoc, p: *mut *mut u16) -> HRESULT {
    write_bstr_out(p, "[object HTMLDocument]")
}

unsafe extern "win64" fn doc_create_style_sheet(
    _this: PDoc,
    _href: *const u16,
    _index: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

fn html_doc2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 116]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            doc_qi as *const () as usize,                      // 0: QueryInterface
            doc_add_ref as *const () as usize,                 // 1: AddRef
            doc_release as *const () as usize,                 // 2: Release
            doc_get_type_info_count as *const () as usize,     // 3: GetTypeInfoCount
            doc_get_type_info as *const () as usize,           // 4: GetTypeInfo
            doc_get_ids_of_names as *const () as usize,        // 5: GetIDsOfNames
            doc_invoke as *const () as usize,                  // 6: Invoke
            doc_get_script as *const () as usize,              // 7: Script
            doc_get_collection as *const () as usize,          // 8: all
            doc_get_body as *const () as usize,                // 9: body
            doc_get_null_obj as *const () as usize,            // 10: activeElement
            doc_get_collection as *const () as usize,          // 11: images
            doc_get_collection as *const () as usize,          // 12: applets
            doc_get_collection as *const () as usize,          // 13: links
            doc_get_collection as *const () as usize,          // 14: forms
            doc_get_collection as *const () as usize,          // 15: anchors
            doc_put_title as *const () as usize,               // 16: put_title
            doc_get_title as *const () as usize,               // 17: get_title
            doc_get_collection as *const () as usize,          // 18: scripts
            doc_put_design_mode as *const () as usize,         // 19: put_designMode
            doc_get_design_mode as *const () as usize,         // 20: get_designMode
            doc_get_null_obj as *const () as usize,            // 21: selection
            doc_get_ready_state as *const () as usize,         // 22: readyState
            doc_get_script as *const () as usize,              // 23: frames (IHTMLWindow2 implements IHTMLFramesCollection2)
            doc_get_collection as *const () as usize,          // 24: embeds
            doc_get_collection as *const () as usize,          // 25: plugins
            doc_put_alink_color as *const () as usize,         // 26
            doc_get_alink_color as *const () as usize,         // 27
            doc_put_bg_color as *const () as usize,            // 28
            doc_get_bg_color as *const () as usize,            // 29
            doc_put_fg_color as *const () as usize,            // 30
            doc_get_fg_color as *const () as usize,            // 31
            doc_put_link_color as *const () as usize,          // 32
            doc_get_link_color as *const () as usize,          // 33
            doc_put_vlink_color as *const () as usize,         // 34
            doc_get_vlink_color as *const () as usize,         // 35
            doc_get_referrer as *const () as usize,            // 36
            doc_get_location as *const () as usize,            // 37
            doc_get_empty_bstr as *const () as usize,          // 38: lastModified
            doc_put_url as *const () as usize,                 // 39: put_URL
            doc_get_url as *const () as usize,                 // 40: get_URL
            doc_put_domain as *const () as usize,              // 41: put_domain
            doc_get_domain as *const () as usize,              // 42: get_domain
            doc_put_cookie as *const () as usize,              // 43: put_cookie
            doc_get_cookie as *const () as usize,              // 44: get_cookie
            doc_put_expando as *const () as usize,             // 45: put_expando
            doc_get_expando as *const () as usize,             // 46: get_expando
            doc_put_charset as *const () as usize,             // 47: put_charset
            doc_get_charset as *const () as usize,             // 48: get_charset
            doc_put_default_charset as *const () as usize,     // 49: put_defaultCharset
            doc_get_default_charset as *const () as usize,     // 50: get_defaultCharset
            doc_get_mime_type as *const () as usize,           // 51: mimeType
            doc_get_file_size as *const () as usize,           // 52: fileSize
            doc_get_empty_bstr as *const () as usize,          // 53: fileCreatedDate
            doc_get_empty_bstr as *const () as usize,          // 54: fileModifiedDate
            doc_get_empty_bstr as *const () as usize,          // 55: fileUpdatedDate
            doc_get_empty_bstr as *const () as usize,          // 56: security
            doc_get_protocol as *const () as usize,            // 57: protocol
            doc_get_title as *const () as usize,               // 58: nameProp
            doc_write as *const () as usize,                   // 59: write
            doc_writeln as *const () as usize,                 // 60: writeln
            doc_open as *const () as usize,                    // 61: open
            doc_close as *const () as usize,                   // 62: close
            doc_clear as *const () as usize,                   // 63: clear
            doc_query_cmd_bool as *const () as usize,          // 64: queryCommandSupported
            doc_query_cmd_bool as *const () as usize,          // 65: queryCommandEnabled
            doc_query_cmd_bool as *const () as usize,          // 66: queryCommandState
            doc_query_cmd_bool as *const () as usize,          // 67: queryCommandIndeterm
            doc_query_cmd_text as *const () as usize,          // 68: queryCommandText
            doc_query_cmd_value as *const () as usize,         // 69: queryCommandValue
            doc_exec_command as *const () as usize,            // 70: execCommand
            doc_query_cmd_bool as *const () as usize,          // 71: execCommandShowHelp
            doc_create_element as *const () as usize,          // 72: createElement
            doc_put_onhelp as *const () as usize,              // 73
            doc_get_onhelp as *const () as usize,              // 74
            doc_put_onclick as *const () as usize,             // 75
            doc_get_onclick as *const () as usize,             // 76
            doc_put_ondblclick as *const () as usize,          // 77
            doc_get_ondblclick as *const () as usize,          // 78
            doc_put_onkeyup as *const () as usize,             // 79
            doc_get_onkeyup as *const () as usize,             // 80
            doc_put_onkeydown as *const () as usize,           // 81
            doc_get_onkeydown as *const () as usize,           // 82
            doc_put_onkeypress as *const () as usize,          // 83
            doc_get_onkeypress as *const () as usize,          // 84
            doc_put_onmouseup as *const () as usize,           // 85
            doc_get_onmouseup as *const () as usize,           // 86
            doc_put_onmousedown as *const () as usize,         // 87
            doc_get_onmousedown as *const () as usize,         // 88
            doc_put_onmousemove as *const () as usize,         // 89
            doc_get_onmousemove as *const () as usize,         // 90
            doc_put_onmouseout as *const () as usize,          // 91
            doc_get_onmouseout as *const () as usize,          // 92
            doc_put_onmouseover as *const () as usize,         // 93
            doc_get_onmouseover as *const () as usize,         // 94
            doc_put_onreadystatechange as *const () as usize,  // 95
            doc_get_onreadystatechange as *const () as usize,  // 96
            doc_put_onafterupdate as *const () as usize,       // 97
            doc_get_onafterupdate as *const () as usize,       // 98
            doc_put_onrowexit as *const () as usize,           // 99
            doc_get_onrowexit as *const () as usize,           // 100
            doc_put_onrowenter as *const () as usize,          // 101
            doc_get_onrowenter as *const () as usize,          // 102
            doc_put_ondragstart as *const () as usize,         // 103
            doc_get_ondragstart as *const () as usize,         // 104
            doc_put_onselectstart as *const () as usize,       // 105
            doc_get_onselectstart as *const () as usize,       // 106
            doc_element_from_point as *const () as usize,      // 107: elementFromPoint
            doc_get_script as *const () as usize,              // 108: parentWindow
            doc_get_null_obj as *const () as usize,            // 109: styleSheets
            doc_put_onbeforeupdate as *const () as usize,      // 110
            doc_get_onbeforeupdate as *const () as usize,      // 111
            doc_put_onerrorupdate as *const () as usize,       // 112
            doc_get_onerrorupdate as *const () as usize,       // 113
            doc_to_string as *const () as usize,               // 114: toString
            doc_create_style_sheet as *const () as usize,      // 115: createStyleSheet
        ]
    })
}

// Secondary IPersistStreamInit vtable (9 slots)
unsafe extern "win64" fn doc_ps_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    HtmlDocComObj::query_interface(HtmlDocComObj::from_persist(p), riid, ppv)
}
unsafe extern "win64" fn doc_ps_add_ref(p: *mut c_void) -> u32 {
    HtmlDocComObj::add_ref(HtmlDocComObj::from_persist(p))
}
unsafe extern "win64" fn doc_ps_release(p: *mut c_void) -> u32 {
    HtmlDocComObj::release(HtmlDocComObj::from_persist(p))
}
unsafe extern "win64" fn doc_ps_get_class_id(p: *mut c_void, pclsid: *mut Guid) -> HRESULT {
    let this = HtmlDocComObj::from_persist(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pclsid.is_null() {
        return E_POINTER;
    }
    write_guid(pclsid, (*this).inner.clsid);
    S_OK
}
unsafe extern "win64" fn doc_ps_is_dirty(p: *mut c_void) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    S_FALSE
}
unsafe extern "win64" fn doc_ps_load(p: *mut c_void, _pstm: *mut c_void) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn doc_ps_save(
    p: *mut c_void,
    _pstm: *mut c_void,
    _clear_dirty: BOOL,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn doc_ps_get_size_max(p: *mut c_void, pcb: *mut u64) -> HRESULT {
    let this = HtmlDocComObj::from_persist(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pcb.is_null() {
        return E_POINTER;
    }
    let len = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).html_content.len() as u64;
    std::ptr::write_unaligned(pcb, len);
    S_OK
}
unsafe extern "win64" fn doc_ps_init_new(p: *mut c_void) -> HRESULT {
    let this = HtmlDocComObj::from_persist(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    g.html_content.clear();
    g.ready_state = "complete".to_string();
    S_OK
}

fn persist_stream_init_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            doc_ps_qi as *const () as usize,
            doc_ps_add_ref as *const () as usize,
            doc_ps_release as *const () as usize,
            doc_ps_get_class_id as *const () as usize,
            doc_ps_is_dirty as *const () as usize,
            doc_ps_load as *const () as usize,
            doc_ps_save as *const () as usize,
            doc_ps_get_size_max as *const () as usize,
            doc_ps_init_new as *const () as usize,
        ]
    })
}

// Secondary IObjectSafety vtable (5 slots)
unsafe extern "win64" fn doc_os_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    HtmlDocComObj::query_interface(HtmlDocComObj::from_safety(p), riid, ppv)
}
unsafe extern "win64" fn doc_os_add_ref(p: *mut c_void) -> u32 {
    HtmlDocComObj::add_ref(HtmlDocComObj::from_safety(p))
}
unsafe extern "win64" fn doc_os_release(p: *mut c_void) -> u32 {
    HtmlDocComObj::release(HtmlDocComObj::from_safety(p))
}
unsafe extern "win64" fn doc_os_get_safety(
    p: *mut c_void,
    _riid: *const Guid,
    pdw_supported: *mut u32,
    pdw_enabled: *mut u32,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    if !pdw_supported.is_null() {
        std::ptr::write_unaligned(pdw_supported, 0x3);
    }
    if !pdw_enabled.is_null() {
        std::ptr::write_unaligned(pdw_enabled, 0x3);
    }
    S_OK
}
unsafe extern "win64" fn doc_os_set_safety(
    p: *mut c_void,
    _riid: *const Guid,
    _mask: u32,
    _enabled: u32,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn object_safety_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            doc_os_qi as *const () as usize,
            doc_os_add_ref as *const () as usize,
            doc_os_release as *const () as usize,
            doc_os_get_safety as *const () as usize,
            doc_os_set_safety as *const () as usize,
        ]
    })
}

fn new_html_document_with_state(state: Arc<Mutex<HtmlDocState>>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(HtmlDocComObj {
        doc_vtbl: html_doc2_vtbl(),
        persist_vtbl: persist_stream_init_vtbl(),
        safety_vtbl: object_safety_vtbl(),
        refs: AtomicU32::new(1),
        inner: HtmlDocInner {
            state,
            clsid: CLSID_HTMLDocument,
        },
    })) as *mut c_void
}

/// Create a fresh `IHTMLDocument2` instance (also used by `ieframe::IWebBrowser2::get_Document`).
pub(crate) fn create_html_document(initial_url: Option<&str>) -> *mut c_void {
    let mut st = HtmlDocState::default();
    if let Some(u) = initial_url {
        if !u.is_empty() {
            let (_, _, host, _, _, _, _) = parse_url_parts(u);
            st.url = u.to_string();
            st.domain = host;
        }
    }
    new_html_document_with_state(Arc::new(Mutex::new(st)))
}

// ---------------------------------------------------------------------------
// HTMLLoadOptions (IHtmlLoadOptions : IOptionArray, 6 slots)
// ---------------------------------------------------------------------------

struct LoadOptionsInner {
    opts: Mutex<HashMap<u32, Vec<u8>>>,
}

impl Drop for LoadOptionsInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PLoadOpts = *mut ComObj<LoadOptionsInner>;

unsafe extern "win64" fn load_opts_qi(
    this: PLoadOpts,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IOptionArray, IID_IHtmlLoadOptions])
}

unsafe extern "win64" fn load_opts_query(
    this: PLoadOpts,
    dw_option: u32,
    p_buf: *mut u8,
    pcb_buf: *mut u32,
) -> HRESULT {
    if this.is_null() || pcb_buf.is_null() {
        return E_INVALIDARG;
    }
    let cap = std::ptr::read_unaligned(pcb_buf) as usize;
    let g = ComObj::inner(this).opts.lock().unwrap_or_else(|e| e.into_inner());
    let Some(data) = g.get(&dw_option) else {
        std::ptr::write_unaligned(pcb_buf, 0);
        return S_OK;
    };
    std::ptr::write_unaligned(pcb_buf, data.len() as u32);
    if p_buf.is_null() || cap < data.len() {
        return E_FAIL;
    }
    if !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), p_buf, data.len());
    }
    S_OK
}

unsafe extern "win64" fn load_opts_set(
    this: PLoadOpts,
    dw_option: u32,
    p_buf: *const u8,
    cb_buf: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let data = if p_buf.is_null() || cb_buf == 0 {
        Vec::new()
    } else {
        let mut v = vec![0u8; cb_buf as usize];
        std::ptr::copy_nonoverlapping(p_buf, v.as_mut_ptr(), cb_buf as usize);
        v
    };
    ComObj::inner(this).opts.lock().unwrap_or_else(|e| e.into_inner()).insert(dw_option, data);
    S_OK
}

unsafe extern "win64" fn load_opts_set_codepage(this: PLoadOpts, codepage: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    // HTMLLOADOPTION_CODEPAGE = 0
    ComObj::inner(this)
        .opts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(0, codepage.to_le_bytes().to_vec());
    S_OK
}

fn load_options_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            load_opts_qi as *const () as usize,
            com_add_ref::<LoadOptionsInner> as *const () as usize,
            com_release::<LoadOptionsInner> as *const () as usize,
            load_opts_query as *const () as usize,
            load_opts_set as *const () as usize,
            load_opts_set_codepage as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum MshtmlClass {
    HtmlDocument(Guid),
    HtmlLoadOptions,
    Protocol,
}

static SUPPORTED_CLSIDS: &[(Guid, MshtmlClass)] = &[
    (CLSID_HTMLDocument, MshtmlClass::HtmlDocument(CLSID_HTMLDocument)),
    (CLSID_HTMLPluginDocument, MshtmlClass::HtmlDocument(CLSID_HTMLPluginDocument)),
    (CLSID_MHTMLDocument, MshtmlClass::HtmlDocument(CLSID_MHTMLDocument)),
    (CLSID_HTADocument, MshtmlClass::HtmlDocument(CLSID_HTADocument)),
    (CLSID_HTMLLoadOptions, MshtmlClass::HtmlLoadOptions),
    (CLSID_AboutProtocol, MshtmlClass::Protocol),
    (CLSID_JSProtocol, MshtmlClass::Protocol),
    (CLSID_MailtoProtocol, MshtmlClass::Protocol),
    (CLSID_ResProtocol, MshtmlClass::Protocol),
    (CLSID_SysimageProtocol, MshtmlClass::Protocol),
];

struct MshtmlFactoryInner {
    kind: MshtmlClass,
}

impl Drop for MshtmlFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PFactory = *mut ComObj<MshtmlFactoryInner>;

unsafe extern "win64" fn cf_qi(this: PFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: PFactory,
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
    match ComObj::inner(this).kind {
        MshtmlClass::HtmlDocument(clsid) => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(HtmlDocComObj {
                doc_vtbl: html_doc2_vtbl(),
                persist_vtbl: persist_stream_init_vtbl(),
                safety_vtbl: object_safety_vtbl(),
                refs: AtomicU32::new(1),
                inner: HtmlDocInner {
                    state: Arc::new(Mutex::new(HtmlDocState::default())),
                    clsid,
                },
            }));
            let hr = HtmlDocComObj::query_interface(obj, riid, ppv);
            HtmlDocComObj::release(obj);
            hr
        }
        MshtmlClass::HtmlLoadOptions => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                load_options_vtbl(),
                LoadOptionsInner {
                    opts: Mutex::new(HashMap::new()),
                },
            );
            let hr = load_opts_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        MshtmlClass::Protocol => E_NOINTERFACE,
    }
}

unsafe extern "win64" fn cf_lock_server(_this: PFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<MshtmlFactoryInner> as *const () as usize,
            com_release::<MshtmlFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

fn new_factory(kind: MshtmlClass) -> *mut ComObj<MshtmlFactoryInner> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(factory_vtbl(), MshtmlFactoryInner { kind })
}

// ---------------------------------------------------------------------------
// NPAPI Plugin Table (for NP_GetEntryPoints / npmshtml)
// ---------------------------------------------------------------------------

#[repr(C)]
struct NPPluginFuncs {
    size: u16,
    version: u16,
    newp: usize,
    destroy: usize,
    setwindow: usize,
    newstream: usize,
    destroystream: usize,
    asfile: usize,
    writeready: usize,
    write: usize,
    print: usize,
    event: usize,
    urlnotify: usize,
    java_class: *mut c_void,
    getvalue: usize,
    setvalue: usize,
    gotfocus: usize,
    lostfocus: usize,
}

unsafe extern "win64" fn npp_noop_err() -> i16 {
    NPERR_NO_ERROR
}

unsafe extern "win64" fn npp_write_ready() -> i32 {
    0
}

unsafe extern "win64" fn npp_write(_inst: *mut c_void, _stream: *mut c_void, _off: i32, len: i32) -> i32 {
    len.max(0)
}

unsafe extern "win64" fn npp_noop_void() {}

// ---------------------------------------------------------------------------
// DLL Exports (Wine 11.23 mshtml.spec + ShowHTMLDialogEx)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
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
        return E_INVALIDARG;
    };
    let Some((_, kind)) = SUPPORTED_CLSIDS.iter().find(|(g, _)| *g == clsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let fac = new_factory(*kind);
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllEnumClassObjects(
    idx: u32,
    pclsid: *mut Guid,
    ppunk: *mut *mut c_void,
) -> HRESULT {
    if pclsid.is_null() || ppunk.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppunk);
    let Some((clsid, kind)) = SUPPORTED_CLSIDS.get(idx as usize) else {
        return S_FALSE;
    };
    write_guid(pclsid, *clsid);
    let fac = new_factory(*kind);
    std::ptr::write_unaligned(ppunk, fac as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn DllInstall(_install: BOOL, _cmdline: LPCWSTR) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn RNIGetCompatibleVersion() -> DWORD {
    0x20000
}

pub unsafe extern "win64" fn RunHTMLApplication(
    _hinst: HINSTANCE,
    _hprev: HINSTANCE,
    _cmdline: LPCSTR,
    _ncmdshow: INT,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn ShowHTMLDialog(
    _hwnd_parent: HWND,
    _pmk: *mut c_void,
    _pvar_arg_in: *mut u8,
    _pch_options: LPCWSTR,
    pvar_arg_out: *mut u8,
) -> HRESULT {
    if !pvar_arg_out.is_null() {
        VariantInit(pvar_arg_out);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn ShowHTMLDialogEx(
    _hwnd_parent: HWND,
    _pmk: *mut c_void,
    _dw_dialog_flags: DWORD,
    _pvar_arg_in: *mut u8,
    _pch_options: LPCWSTR,
    pvar_arg_out: *mut u8,
) -> HRESULT {
    if !pvar_arg_out.is_null() {
        VariantInit(pvar_arg_out);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn ShowModalDialog(
    _hwnd_parent: HWND,
    _pmk: *mut c_void,
    _pvar_arg_in: *mut u8,
    _pch_options: LPCWSTR,
    pvar_arg_out: *mut u8,
) -> HRESULT {
    if !pvar_arg_out.is_null() {
        VariantInit(pvar_arg_out);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn ShowModelessHTMLDialog(
    _hwnd_parent: HWND,
    _pmk: *mut c_void,
    _pvar_arg_in: *mut u8,
    _pvar_options: *mut u8,
    pp_window: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_window);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateHTMLPropertyPage(
    _pmk: *mut c_void,
    pp_pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_pp);
    E_NOTIMPL
}

pub unsafe extern "win64" fn MatchExactGetIDsOfNames(
    _ptinfo: *mut c_void,
    _riid: *const Guid,
    _rgsz_names: *mut *mut u16,
    cnames: u32,
    _lcid: LCID,
    rgdispid: *mut i32,
    _case_sensitive: BOOL,
) -> HRESULT {
    if !rgdispid.is_null() {
        for i in 0..cnames as usize {
            std::ptr::write_unaligned(rgdispid.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}

pub unsafe extern "win64" fn PrintHTML(
    _hwnd: HWND,
    _hinst: HINSTANCE,
    _cmdline: LPCSTR,
    _ncmdshow: INT,
) {
    log::debug!(target: "mshtml", "PrintHTML invoked (no printer UI host)");
}

pub unsafe extern "win64" fn NP_GetEntryPoints(funcs: *mut c_void) -> i16 {
    if funcs.is_null() {
        return NPERR_INVALID_FUNCTABLE_ERROR;
    }
    let f = funcs as *mut NPPluginFuncs;
    let sz = std::ptr::read_unaligned(std::ptr::addr_of!((*f).size)) as usize;
    let needed = std::mem::size_of::<NPPluginFuncs>();
    if sz != 0 && sz < needed {
        return NPERR_INVALID_FUNCTABLE_ERROR;
    }
    let noop_err = npp_noop_err as *const () as usize;
    let noop_void = npp_noop_void as *const () as usize;
    let wready = npp_write_ready as *const () as usize;
    let write_fn = npp_write as *const () as usize;
    for addr in [noop_err, noop_void, wready, write_fn] {
        crate::register_native_va(addr as u64, addr);
    }
    let out = NPPluginFuncs {
        size: if sz == 0 { needed as u16 } else { sz as u16 },
        version: 22,
        newp: noop_err,
        destroy: noop_err,
        setwindow: noop_err,
        newstream: noop_err,
        destroystream: noop_err,
        asfile: noop_void,
        writeready: wready,
        write: write_fn,
        print: noop_void,
        event: noop_err,
        urlnotify: noop_void,
        java_class: std::ptr::null_mut(),
        getvalue: noop_err,
        setvalue: noop_err,
        gotfocus: noop_void,
        lostfocus: noop_void,
    };
    std::ptr::write_unaligned(f, out);
    NPERR_NO_ERROR
}

#[allow(dead_code)]
fn _keep_com_add_ref_imported() {
    let _ = com_call_add_ref;
    let _ = SysFreeString;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};
    use crate::misc::oleaut32::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement};

    #[test]
    fn exports_present_in_mshtml_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "mshtml.dll").expect("mshtml.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllEnumClassObjects",
            "DllInstall",
            "DllRegisterServer",
            "DllUnregisterServer",
            "RNIGetCompatibleVersion",
            "RunHTMLApplication",
            "ShowHTMLDialog",
            "ShowHTMLDialogEx",
            "ShowModalDialog",
            "ShowModelessHTMLDialog",
            "CreateHTMLPropertyPage",
            "MatchExactGetIDsOfNames",
            "PrintHTML",
            "NP_GetEntryPoints",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }

    #[test]
    fn html_document2_and_window2_roundtrip() {
        unsafe {
            assert_eq!(RNIGetCompatibleVersion(), 0x20000);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            // Create IClassFactory for CLSID_HTMLDocument
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_HTMLDocument, &IID_IClassFactory, &mut cf), S_OK);
            assert!(!cf.is_null());

            // CreateInstance -> IHTMLDocument2
            let mut doc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IHTMLDocument2 as *const Guid as u64, &mut doc as *mut _ as u64),
                S_OK
            );
            assert!(!doc.is_null());

            // put_title (slot 16) / get_title (slot 17)
            let t = alloc_bstr("Hello Trident");
            assert_eq!(com_call_slot(doc, 16, t as u64, 0, 0), S_OK);
            SysFreeString(t);
            let mut out_title: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(doc, 17, &mut out_title as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(out_title), "Hello Trident");
            SysFreeString(out_title);

            // put_URL (slot 39) & location (slot 37)
            let u = alloc_bstr("https://example.com:8443/index.html?q=1#top");
            assert_eq!(com_call_slot(doc, 39, u as u64, 0, 0), S_OK);
            SysFreeString(u);

            let mut loc: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(doc, 37, &mut loc as *mut _ as u64, 0, 0), S_OK);
            assert!(!loc.is_null());
            let mut host: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(loc, 14, &mut host as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(host), "example.com");
            SysFreeString(host);
            let mut port: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(loc, 16, &mut port as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(port), "8443");
            SysFreeString(port);
            com_call_release(loc);

            // document.write(SAFEARRAY) parses <title>
            let psa = SafeArrayCreateVector(12 /* VT_VARIANT */, 0, 1);
            assert!(!psa.is_null());
            let mut v = [0u8; 24];
            SimpleVariant::Bstr("<html><title>Parsed Title</title></html>".to_string())
                .write_to_raw(v.as_mut_ptr());
            let idx = 0i32;
            assert_eq!(SafeArrayPutElement(psa, &idx, v.as_ptr() as *const c_void), S_OK);
            let _ = VariantClear(v.as_mut_ptr());
            assert_eq!(com_call_slot(doc, 59, psa as u64, 0, 0), S_OK);
            let _ = SafeArrayDestroy(psa);

            let mut out_title2: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(doc, 17, &mut out_title2 as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(out_title2), "Parsed Title");
            SysFreeString(out_title2);

            // parentWindow (slot 108) -> IHTMLWindow2
            let mut win: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(doc, 108, &mut win as *mut _ as u64, 0, 0), S_OK);
            assert!(!win.is_null());
            let wname = alloc_bstr("mainFrame");
            assert_eq!(com_call_slot(win, 26, wname as u64, 0, 0), S_OK);
            SysFreeString(wname);
            let mut out_wname: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(win, 27, &mut out_wname as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(out_wname), "mainFrame");
            SysFreeString(out_wname);

            // window.document (slot 52) round-trips back to shared state
            let mut doc2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(win, 52, &mut doc2 as *mut _ as u64, 0, 0), S_OK);
            assert!(!doc2.is_null());
            let mut out_url: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(doc2, 40, &mut out_url as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(out_url), "https://example.com:8443/index.html?q=1#top");
            SysFreeString(out_url);

            // createElement (slot 72)
            let div_b = alloc_bstr("div");
            let mut elem: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(doc, 72, div_b as u64, &mut elem as *mut _ as u64, 0),
                S_OK
            );
            SysFreeString(div_b);
            let mut tag: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(elem, 14, &mut tag as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(tag), "DIV");
            SysFreeString(tag);

            // QI IPersistStreamInit on doc
            let mut ps: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(doc, &IID_IPersistStreamInit, &mut ps), S_OK);
            let mut got_clsid = Guid::ZERO;
            assert_eq!(com_call_slot(ps, 3, &mut got_clsid as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(got_clsid, CLSID_HTMLDocument);

            // NP_GetEntryPoints
            let mut np: NPPluginFuncs = std::mem::zeroed();
            np.size = std::mem::size_of::<NPPluginFuncs>() as u16;
            assert_eq!(NP_GetEntryPoints(&mut np as *mut _ as *mut c_void), NPERR_NO_ERROR);
            assert_eq!(np.version, 22);
            assert_ne!(np.newp, 0);
            assert_eq!(NP_GetEntryPoints(std::ptr::null_mut()), NPERR_INVALID_FUNCTABLE_ERROR);

            // Dialogs return E_NOTIMPL cleanly
            let mut out_var = [0xAAu8; 24];
            assert_eq!(
                ShowHTMLDialog(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    out_var.as_mut_ptr(),
                ),
                E_NOTIMPL
            );
            assert_eq!(std::ptr::read_unaligned(out_var.as_ptr() as *const u16), VT_EMPTY);
            assert_eq!(
                ShowHTMLDialogEx(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    out_var.as_mut_ptr(),
                ),
                E_NOTIMPL
            );

            // HTMLLoadOptions
            let mut lcf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_HTMLLoadOptions, &IID_IClassFactory, &mut lcf), S_OK);
            let mut opts: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(lcf, 3, 0, &IID_IHtmlLoadOptions as *const Guid as u64, &mut opts as *mut _ as u64),
                S_OK
            );
            assert_eq!(com_call_slot_raw(opts, 5, &[65001]), Some(S_OK as u64));
            let mut cp = 0u32;
            let mut cb = 4u32;
            assert_eq!(
                com_call_slot(opts, 3, 0, &mut cp as *mut u32 as u64, &mut cb as *mut u32 as u64),
                S_OK
            );
            assert_eq!(cp, 65001);

            com_call_release(opts);
            com_call_release(lcf);
            com_call_release(ps);
            com_call_release(elem);
            com_call_release(doc2);
            com_call_release(win);
            com_call_release(doc);
            com_call_release(cf);
        }
    }

    #[test]
    fn secondary_vtables_reject_null_this() {
        unsafe {
            let mut out: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(doc_ps_qi(std::ptr::null_mut(), &IID_IUnknown, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(doc_ps_add_ref(std::ptr::null_mut()), 0);
            assert_eq!(doc_ps_release(std::ptr::null_mut()), 0);
            let mut clsid = Guid::ZERO;
            assert_eq!(doc_ps_get_class_id(std::ptr::null_mut(), &mut clsid), E_INVALIDARG);
            let mut sz = 0u64;
            assert_eq!(doc_ps_get_size_max(std::ptr::null_mut(), &mut sz), E_INVALIDARG);
            assert_eq!(doc_ps_init_new(std::ptr::null_mut()), E_INVALIDARG);

            out = 0x1 as *mut c_void;
            assert_eq!(doc_os_qi(std::ptr::null_mut(), &IID_IUnknown, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(doc_os_add_ref(std::ptr::null_mut()), 0);
            assert_eq!(doc_os_release(std::ptr::null_mut()), 0);
            assert_eq!(
                doc_os_get_safety(std::ptr::null_mut(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut()),
                E_INVALIDARG
            );
        }
    }
}
