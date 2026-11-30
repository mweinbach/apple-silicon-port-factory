// Ported from Wine 11.23 dlls/ieframe/ (LGPL-2.1-or-later)
//! `ieframe.dll`: Internet Explorer Frame (`IWebBrowser` / `IWebBrowserApp` / `IWebBrowser2`,
//! `CUrlHistory`, `InternetShortcut`, Protected Mode cookie/elevation APIs, `SetQueryNetSessionCount`,
//! `IEWinMain`, `OpenURL`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, ComPtr, Guid, IID_IClassFactory, IID_IDispatch,
};
use crate::misc::oleaut32::{SysAllocString, SysFreeString, VariantInit};
use crate::strings::{from_ansi, from_wide, to_wide, to_wide_z};
use crate::types::err::{ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_ITEMS};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(101, "IEWinMain")];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (Wine 11.23 include/exdisp.idl & dlls/ieframe/ieframe_v1.idl)
// ---------------------------------------------------------------------------

pub const CLSID_WebBrowser: Guid = guid("8856f961-340a-11d0-a96b-00c04fd705a2");
pub const CLSID_WebBrowser_V1: Guid = guid("eab22ac3-30c1-11cf-a7eb-0000c05bae0b");
pub const CLSID_InternetExplorer: Guid = guid("0002df01-0000-0000-c000-000000000046");
pub const CLSID_InternetExplorerMedium: Guid = guid("d5e8041d-920f-45e9-b8fb-b1deb82c6e5e");
pub const CLSID_CUrlHistory: Guid = guid("3c374a40-bae4-11cf-bf7d-00aa006946ee");
pub const CLSID_InternetShortcut: Guid = guid("fbf23b40-e3f0-101b-8488-00aa003e56f8");

pub const IID_IWebBrowser: Guid = guid("eab22ac1-30c1-11cf-a7eb-0000c05bae0b");
pub const IID_IWebBrowserApp: Guid = guid("0002df05-0000-0000-c000-000000000046");
pub const IID_IWebBrowser2: Guid = guid("d30c1661-cdaf-11d0-8a3e-00c04fc9e26e");
pub const IID_IUrlHistoryStg: Guid = guid("3c374a41-bae4-11cf-bf7d-00aa006946ee");
pub const IID_IUrlHistoryStg2: Guid = guid("afa0dc11-c313-11d0-831a-00c04fd5ae38");
pub const IID_IUniformResourceLocatorW: Guid = guid("cabb0da0-da57-11cf-9974-0020afd79762");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;
const OLECMDERR_E_NOTSUPPORTED: HRESULT = 0x8004_0100u32 as i32;

const READYSTATE_UNINITIALIZED: i32 = 0;
const READYSTATE_COMPLETE: i32 = 4;

const SESSION_QUERY: u32 = 0;
const SESSION_INCREMENT: u32 = 1;
const SESSION_DECREMENT: u32 = 2;

const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static NET_SESSION_COUNT: AtomicI32 = AtomicI32::new(0);

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        ((code & 0x0000_FFFF) | 0x8007_0000) as HRESULT
    }
}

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

unsafe fn write_wide_bytes_unaligned(dst: *mut u16, units: &[u16]) {
    if dst.is_null() {
        return;
    }
    let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, bytes.len());
    }
}

#[derive(Clone, Debug, Default)]
enum PropVal {
    #[default]
    Empty,
    I4(i32),
    Bool(bool),
    Bstr(String),
}

impl PropVal {
    unsafe fn from_variant(v: *const u8) -> Self {
        if v.is_null() {
            return Self::Empty;
        }
        let vt = std::ptr::read_unaligned(v as *const u16);
        match vt {
            VT_I4 => Self::I4(std::ptr::read_unaligned(v.add(8) as *const i32)),
            VT_BOOL => Self::Bool(std::ptr::read_unaligned(v.add(8) as *const i16) != 0),
            VT_BSTR => {
                let p = std::ptr::read_unaligned(v.add(8) as *const *const u16);
                Self::Bstr(if p.is_null() { String::new() } else { from_wide(p) })
            }
            _ => Self::Empty,
        }
    }

    unsafe fn write_variant(&self, dst: *mut u8) -> HRESULT {
        if dst.is_null() {
            return E_POINTER;
        }
        VariantInit(dst);
        match self {
            Self::Empty => S_OK,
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
            Self::Bstr(s) => {
                let b = alloc_bstr(s);
                if b.is_null() {
                    return E_OUTOFMEMORY;
                }
                std::ptr::write_unaligned(dst as *mut u16, VT_BSTR);
                std::ptr::write_unaligned(dst.add(8) as *mut *mut u16, b);
                S_OK
            }
        }
    }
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
    _i: u32,
    _lcid: u32,
    ppt: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppt);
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
    _res: *mut u8,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// Protected Mode Cookie Store
// ---------------------------------------------------------------------------

static PROTECTED_COOKIES: OnceLock<Mutex<HashMap<String, Vec<(String, String)>>>> = OnceLock::new();

fn cookie_jar() -> &'static Mutex<HashMap<String, Vec<(String, String)>>> {
    PROTECTED_COOKIES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cookie_origin_key(url: &str) -> String {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.find("://") {
        let after = &lower[pos + 3..];
        let host_end = after.find('/').unwrap_or(after.len());
        let host = &after[..host_end];
        let host_no_port = host.split(':').next().unwrap_or(host);
        host_no_port.to_string()
    } else {
        lower
    }
}

// ---------------------------------------------------------------------------
// IWebBrowser / IWebBrowserApp / IWebBrowser2 (71 slots: 0..=70)
// ---------------------------------------------------------------------------

struct WebBrowserState {
    history: Vec<String>,
    history_idx: Option<usize>,
    location_name: String,
    ready_state: i32,
    busy: bool,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    visible: bool,
    status_bar: bool,
    status_text: String,
    tool_bar: i32,
    menu_bar: bool,
    full_screen: bool,
    offline: bool,
    silent: bool,
    register_as_browser: bool,
    register_as_drop_target: bool,
    theater_mode: bool,
    address_bar: bool,
    resizable: bool,
    props: HashMap<String, PropVal>,
    document: Option<Arc<ComPtr>>,
}

impl Default for WebBrowserState {
    fn default() -> Self {
        Self {
            history: Vec::new(),
            history_idx: None,
            location_name: String::new(),
            ready_state: READYSTATE_UNINITIALIZED,
            busy: false,
            left: 0,
            top: 0,
            width: 800,
            height: 600,
            visible: false,
            status_bar: true,
            status_text: String::new(),
            tool_bar: 1,
            menu_bar: true,
            full_screen: false,
            offline: false,
            silent: false,
            register_as_browser: false,
            register_as_drop_target: true,
            theater_mode: false,
            address_bar: true,
            resizable: true,
            props: HashMap::new(),
            document: None,
        }
    }
}

struct WebBrowserInner {
    state: Mutex<WebBrowserState>,
    is_v1: bool,
}

impl Drop for WebBrowserInner {
    fn drop(&mut self) {
        let doc = self.state.lock().unwrap_or_else(|e| e.into_inner()).document.take();
        drop(doc);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PWB = *mut ComObj<WebBrowserInner>;

fn wb_current_url(st: &WebBrowserState) -> String {
    st.history_idx
        .and_then(|i| st.history.get(i))
        .cloned()
        .unwrap_or_default()
}

unsafe fn wb_navigate_to(this: PWB, url: String) -> HRESULT {
    let new_doc_raw = crate::misc::mshtml::create_html_document(Some(&url));
    let new_doc = ComPtr::from_raw(new_doc_raw).map(Arc::new);
    let old_doc = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = g.history_idx {
            g.history.truncate(idx + 1);
        }
        g.history.push(url.clone());
        g.history_idx = Some(g.history.len() - 1);
        g.location_name = url;
        g.ready_state = READYSTATE_COMPLETE;
        g.busy = false;
        std::mem::replace(&mut g.document, new_doc)
    };
    drop(old_doc);
    S_OK
}

unsafe extern "win64" fn wb_qi(this: PWB, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    if ComObj::inner(this).is_v1 {
        qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IWebBrowser, IID_IWebBrowserApp, IID_IWebBrowser2])
    } else {
        qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IWebBrowser, IID_IWebBrowserApp, IID_IWebBrowser2])
    }
}

unsafe extern "win64" fn wb_go_back(this: PWB) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let url = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        match g.history_idx {
            Some(idx) if idx > 0 => {
                g.history_idx = Some(idx - 1);
                let u = g.history[idx - 1].clone();
                g.location_name = u.clone();
                Some(u)
            }
            _ => None,
        }
    };
    let Some(u) = url else {
        return E_FAIL;
    };
    let new_doc = ComPtr::from_raw(crate::misc::mshtml::create_html_document(Some(&u))).map(Arc::new);
    let old = std::mem::replace(
        &mut ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).document,
        new_doc,
    );
    drop(old);
    S_OK
}

unsafe extern "win64" fn wb_go_forward(this: PWB) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let url = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        match g.history_idx {
            Some(idx) if idx + 1 < g.history.len() => {
                g.history_idx = Some(idx + 1);
                let u = g.history[idx + 1].clone();
                g.location_name = u.clone();
                Some(u)
            }
            _ => None,
        }
    };
    let Some(u) = url else {
        return E_FAIL;
    };
    let new_doc = ComPtr::from_raw(crate::misc::mshtml::create_html_document(Some(&u))).map(Arc::new);
    let old = std::mem::replace(
        &mut ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).document,
        new_doc,
    );
    drop(old);
    S_OK
}

unsafe extern "win64" fn wb_go_home(this: PWB) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    wb_navigate_to(this, "about:blank".to_string())
}

unsafe extern "win64" fn wb_go_search(this: PWB) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    wb_navigate_to(this, "about:blank".to_string())
}

unsafe extern "win64" fn wb_navigate(
    this: PWB,
    url: *const u16,
    _flags: *const u8,
    _target: *const u8,
    _post_data: *const u8,
    _headers: *const u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let u = if url.is_null() {
        "about:blank".to_string()
    } else {
        from_wide(url)
    };
    wb_navigate_to(this, u)
}

unsafe extern "win64" fn wb_refresh(_this: PWB) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn wb_refresh2(_this: PWB, _level: *const u8) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn wb_stop(this: PWB) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).busy = false;
    S_OK
}

unsafe extern "win64" fn wb_get_self_disp(this: PWB, pp: *mut *mut c_void) -> HRESULT {
    if this.is_null() || pp.is_null() {
        return E_POINTER;
    }
    ComObj::add_ref(this);
    std::ptr::write_unaligned(pp, this as *mut c_void);
    S_OK
}

unsafe extern "win64" fn wb_get_container(_this: PWB, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    E_NOINTERFACE
}

unsafe extern "win64" fn wb_get_document(this: PWB, pp: *mut *mut c_void) -> HRESULT {
    if this.is_null() || pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    let doc = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).document.clone();
    if let Some(d) = doc {
        let raw = d.as_ptr();
        com_call_add_ref(raw);
        std::ptr::write_unaligned(pp, raw);
        S_OK
    } else {
        S_OK
    }
}

unsafe extern "win64" fn wb_get_top_level_container(_this: PWB, pb: *mut i16) -> HRESULT {
    if pb.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pb, VARIANT_TRUE);
    S_OK
}

unsafe extern "win64" fn wb_get_type(_this: PWB, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "HTML Document")
}

macro_rules! wb_i32_prop {
    ($get_fn:ident, $put_fn:ident, $field:ident) => {
        unsafe extern "win64" fn $get_fn(this: PWB, p: *mut i32) -> HRESULT {
            if this.is_null() || p.is_null() {
                return E_POINTER;
            }
            let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).$field;
            std::ptr::write_unaligned(p, v);
            S_OK
        }
        unsafe extern "win64" fn $put_fn(this: PWB, v: i32) -> HRESULT {
            if this.is_null() {
                return E_INVALIDARG;
            }
            ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).$field = v;
            S_OK
        }
    };
}

macro_rules! wb_bool_prop {
    ($get_fn:ident, $put_fn:ident, $field:ident) => {
        unsafe extern "win64" fn $get_fn(this: PWB, p: *mut i16) -> HRESULT {
            if this.is_null() || p.is_null() {
                return E_POINTER;
            }
            let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).$field;
            std::ptr::write_unaligned(p, if v { VARIANT_TRUE } else { VARIANT_FALSE });
            S_OK
        }
        unsafe extern "win64" fn $put_fn(this: PWB, v: i16) -> HRESULT {
            if this.is_null() {
                return E_INVALIDARG;
            }
            ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).$field = v != 0;
            S_OK
        }
    };
}

wb_i32_prop!(wb_get_left, wb_put_left, left);
wb_i32_prop!(wb_get_top, wb_put_top, top);
wb_i32_prop!(wb_get_width, wb_put_width, width);
wb_i32_prop!(wb_get_height, wb_put_height, height);
wb_i32_prop!(wb_get_tool_bar, wb_put_tool_bar, tool_bar);

wb_bool_prop!(wb_get_visible, wb_put_visible, visible);
wb_bool_prop!(wb_get_status_bar, wb_put_status_bar, status_bar);
wb_bool_prop!(wb_get_menu_bar, wb_put_menu_bar, menu_bar);
wb_bool_prop!(wb_get_full_screen, wb_put_full_screen, full_screen);
wb_bool_prop!(wb_get_offline, wb_put_offline, offline);
wb_bool_prop!(wb_get_silent, wb_put_silent, silent);
wb_bool_prop!(wb_get_reg_browser, wb_put_reg_browser, register_as_browser);
wb_bool_prop!(wb_get_reg_drop, wb_put_reg_drop, register_as_drop_target);
wb_bool_prop!(wb_get_theater_mode, wb_put_theater_mode, theater_mode);
wb_bool_prop!(wb_get_address_bar, wb_put_address_bar, address_bar);
wb_bool_prop!(wb_get_resizable, wb_put_resizable, resizable);

unsafe extern "win64" fn wb_get_location_name(this: PWB, out: *mut *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).location_name.clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn wb_get_location_url(this: PWB, out: *mut *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let s = wb_current_url(&ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()));
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn wb_get_busy(this: PWB, pb: *mut i16) -> HRESULT {
    if this.is_null() || pb.is_null() {
        return E_POINTER;
    }
    let b = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).busy;
    std::ptr::write_unaligned(pb, if b { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn wb_quit(this: PWB) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).visible = false;
    S_OK
}

unsafe extern "win64" fn wb_client_to_window(_this: PWB, pcx: *mut i32, pcy: *mut i32) -> HRESULT {
    if pcx.is_null() || pcy.is_null() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn wb_put_property(this: PWB, prop: *const u16, vt_value: *const u8) -> HRESULT {
    if this.is_null() || prop.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(prop);
    let val = PropVal::from_variant(vt_value);
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).props.insert(key, val);
    S_OK
}

unsafe extern "win64" fn wb_get_property(this: PWB, prop: *const u16, out: *mut u8) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let key = if prop.is_null() { String::new() } else { from_wide(prop) };
    let val = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .props
        .get(&key)
        .cloned()
        .unwrap_or(PropVal::Empty);
    val.write_variant(out)
}

unsafe extern "win64" fn wb_get_name(_this: PWB, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "Windows Internet Explorer")
}

unsafe extern "win64" fn wb_get_hwnd(_this: PWB, phwnd: *mut isize) -> HRESULT {
    if phwnd.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(phwnd, 0);
    S_OK
}

unsafe extern "win64" fn wb_get_full_name(_this: PWB, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "C:\\Program Files\\Internet Explorer\\iexplore.exe")
}

unsafe extern "win64" fn wb_get_path(_this: PWB, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "C:\\Program Files\\Internet Explorer\\")
}

unsafe extern "win64" fn wb_get_status_text(this: PWB, out: *mut *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).status_text.clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn wb_put_status_text(this: PWB, text: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).status_text =
        if text.is_null() { String::new() } else { from_wide(text) };
    S_OK
}

unsafe extern "win64" fn wb_navigate2(
    this: PWB,
    url_var: *const u8,
    _flags: *const u8,
    _target: *const u8,
    _post_data: *const u8,
    _headers: *const u8,
) -> HRESULT {
    if this.is_null() || url_var.is_null() {
        return E_INVALIDARG;
    }
    let vt = std::ptr::read_unaligned(url_var as *const u16);
    if vt != VT_BSTR {
        return E_INVALIDARG;
    }
    let bstr = std::ptr::read_unaligned(url_var.add(8) as *const *const u16);
    let url = if bstr.is_null() {
        "about:blank".to_string()
    } else {
        from_wide(bstr)
    };
    wb_navigate_to(this, url)
}

unsafe extern "win64" fn wb_query_status_wb(
    _this: PWB,
    _cmd_id: i32,
    pcmdf: *mut u32,
) -> HRESULT {
    if pcmdf.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pcmdf, 0);
    S_OK
}

unsafe extern "win64" fn wb_exec_wb(
    _this: PWB,
    _cmd_id: i32,
    _exec_opt: i32,
    _pva_in: *const u8,
    pva_out: *mut u8,
) -> HRESULT {
    if !pva_out.is_null() {
        VariantInit(pva_out);
    }
    OLECMDERR_E_NOTSUPPORTED
}

unsafe extern "win64" fn wb_show_browser_bar(
    _this: PWB,
    _clsid: *const u8,
    _show: *const u8,
    _size: *const u8,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn wb_get_ready_state(this: PWB, p: *mut i32) -> HRESULT {
    if this.is_null() || p.is_null() {
        return E_POINTER;
    }
    let rs = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).ready_state;
    std::ptr::write_unaligned(p, rs);
    S_OK
}

fn web_browser2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 71]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            wb_qi as *const () as usize,                                      // 0: QueryInterface
            com_add_ref::<WebBrowserInner> as *const () as usize,             // 1: AddRef
            com_release::<WebBrowserInner> as *const () as usize,             // 2: Release
            disp_get_type_info_count::<WebBrowserInner> as *const () as usize,// 3
            disp_get_type_info::<WebBrowserInner> as *const () as usize,      // 4
            disp_get_ids_of_names_none::<WebBrowserInner> as *const () as usize, // 5
            disp_invoke_none::<WebBrowserInner> as *const () as usize,        // 6
            wb_go_back as *const () as usize,                                 // 7: GoBack
            wb_go_forward as *const () as usize,                              // 8: GoForward
            wb_go_home as *const () as usize,                                 // 9: GoHome
            wb_go_search as *const () as usize,                               // 10: GoSearch
            wb_navigate as *const () as usize,                                // 11: Navigate
            wb_refresh as *const () as usize,                                 // 12: Refresh
            wb_refresh2 as *const () as usize,                                // 13: Refresh2
            wb_stop as *const () as usize,                                    // 14: Stop
            wb_get_self_disp as *const () as usize,                           // 15: Application
            wb_get_self_disp as *const () as usize,                           // 16: Parent
            wb_get_container as *const () as usize,                           // 17: Container
            wb_get_document as *const () as usize,                            // 18: Document
            wb_get_top_level_container as *const () as usize,                 // 19: TopLevelContainer
            wb_get_type as *const () as usize,                                // 20: Type
            wb_get_left as *const () as usize,                                // 21: get_Left
            wb_put_left as *const () as usize,                                // 22: put_Left
            wb_get_top as *const () as usize,                                 // 23: get_Top
            wb_put_top as *const () as usize,                                 // 24: put_Top
            wb_get_width as *const () as usize,                               // 25: get_Width
            wb_put_width as *const () as usize,                               // 26: put_Width
            wb_get_height as *const () as usize,                              // 27: get_Height
            wb_put_height as *const () as usize,                              // 28: put_Height
            wb_get_location_name as *const () as usize,                       // 29: LocationName
            wb_get_location_url as *const () as usize,                        // 30: LocationURL
            wb_get_busy as *const () as usize,                                // 31: Busy
            wb_quit as *const () as usize,                                    // 32: Quit
            wb_client_to_window as *const () as usize,                        // 33: ClientToWindow
            wb_put_property as *const () as usize,                            // 34: PutProperty
            wb_get_property as *const () as usize,                            // 35: GetProperty
            wb_get_name as *const () as usize,                                // 36: Name
            wb_get_hwnd as *const () as usize,                                // 37: HWND
            wb_get_full_name as *const () as usize,                           // 38: FullName
            wb_get_path as *const () as usize,                                // 39: Path
            wb_get_visible as *const () as usize,                             // 40: get_Visible
            wb_put_visible as *const () as usize,                             // 41: put_Visible
            wb_get_status_bar as *const () as usize,                          // 42: get_StatusBar
            wb_put_status_bar as *const () as usize,                          // 43: put_StatusBar
            wb_get_status_text as *const () as usize,                         // 44: get_StatusText
            wb_put_status_text as *const () as usize,                         // 45: put_StatusText
            wb_get_tool_bar as *const () as usize,                            // 46: get_ToolBar
            wb_put_tool_bar as *const () as usize,                            // 47: put_ToolBar
            wb_get_menu_bar as *const () as usize,                            // 48: get_MenuBar
            wb_put_menu_bar as *const () as usize,                            // 49: put_MenuBar
            wb_get_full_screen as *const () as usize,                         // 50: get_FullScreen
            wb_put_full_screen as *const () as usize,                         // 51: put_FullScreen
            wb_navigate2 as *const () as usize,                               // 52: Navigate2
            wb_query_status_wb as *const () as usize,                         // 53: QueryStatusWB
            wb_exec_wb as *const () as usize,                                 // 54: ExecWB
            wb_show_browser_bar as *const () as usize,                        // 55: ShowBrowserBar
            wb_get_ready_state as *const () as usize,                         // 56: ReadyState
            wb_get_offline as *const () as usize,                             // 57: get_Offline
            wb_put_offline as *const () as usize,                             // 58: put_Offline
            wb_get_silent as *const () as usize,                              // 59: get_Silent
            wb_put_silent as *const () as usize,                              // 60: put_Silent
            wb_get_reg_browser as *const () as usize,                         // 61: get_RegisterAsBrowser
            wb_put_reg_browser as *const () as usize,                         // 62: put_RegisterAsBrowser
            wb_get_reg_drop as *const () as usize,                            // 63: get_RegisterAsDropTarget
            wb_put_reg_drop as *const () as usize,                            // 64: put_RegisterAsDropTarget
            wb_get_theater_mode as *const () as usize,                        // 65: get_TheaterMode
            wb_put_theater_mode as *const () as usize,                        // 66: put_TheaterMode
            wb_get_address_bar as *const () as usize,                         // 67: get_AddressBar
            wb_put_address_bar as *const () as usize,                         // 68: put_AddressBar
            wb_get_resizable as *const () as usize,                           // 69: get_Resizable
            wb_put_resizable as *const () as usize,                           // 70: put_Resizable
        ]
    })
}

// ---------------------------------------------------------------------------
// CUrlHistory (IUrlHistoryStg2: 12 slots)
// ---------------------------------------------------------------------------

struct UrlHistoryInner {
    entries: Mutex<HashMap<String, String>>,
}

impl Drop for UrlHistoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PHist = *mut ComObj<UrlHistoryInner>;

unsafe extern "win64" fn hist_qi(this: PHist, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUrlHistoryStg, IID_IUrlHistoryStg2])
}

unsafe extern "win64" fn hist_add_url(
    this: PHist,
    url: LPCWSTR,
    title: LPCWSTR,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || url.is_null() {
        return E_INVALIDARG;
    }
    let u = from_wide(url);
    let t = if title.is_null() { String::new() } else { from_wide(title) };
    ComObj::inner(this).entries.lock().unwrap_or_else(|e| e.into_inner()).insert(u, t);
    S_OK
}

unsafe extern "win64" fn hist_delete_url(this: PHist, url: LPCWSTR, _flags: u32) -> HRESULT {
    if this.is_null() || url.is_null() {
        return E_INVALIDARG;
    }
    let u = from_wide(url);
    if ComObj::inner(this).entries.lock().unwrap_or_else(|e| e.into_inner()).remove(&u).is_some() {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn hist_query_url(
    this: PHist,
    url: LPCWSTR,
    _flags: u32,
    _lp_stat: *mut c_void,
) -> HRESULT {
    if this.is_null() || url.is_null() {
        return E_INVALIDARG;
    }
    let u = from_wide(url);
    if ComObj::inner(this).entries.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&u) {
        S_OK
    } else {
        hresult_from_win32(crate::types::err::ERROR_FILE_NOT_FOUND)
    }
}

unsafe extern "win64" fn hist_bind_to_object(
    _this: PHist,
    _url: LPCWSTR,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    E_NOTIMPL
}

unsafe extern "win64" fn hist_enum_urls(_this: PHist, pp_enum: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_enum);
    E_NOTIMPL
}

unsafe extern "win64" fn hist_add_url_and_notify(
    this: PHist,
    url: LPCWSTR,
    title: LPCWSTR,
    flags: u32,
    _write_history: BOOL,
    _cmd_target: *mut c_void,
    _reserved: *mut c_void,
) -> HRESULT {
    hist_add_url(this, url, title, flags)
}

unsafe extern "win64" fn hist_clear_history(this: PHist) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).entries.lock().unwrap_or_else(|e| e.into_inner()).clear();
    S_OK
}

fn url_history_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            hist_qi as *const () as usize,
            com_add_ref::<UrlHistoryInner> as *const () as usize,
            com_release::<UrlHistoryInner> as *const () as usize,
            hist_add_url as *const () as usize,
            hist_delete_url as *const () as usize,
            hist_query_url as *const () as usize,
            hist_bind_to_object as *const () as usize,
            hist_enum_urls as *const () as usize,
            hist_add_url_and_notify as *const () as usize,
            hist_clear_history as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// InternetShortcut (IUniformResourceLocatorW: 6 slots)
// ---------------------------------------------------------------------------

struct ShortcutInner {
    url: Mutex<String>,
}

impl Drop for ShortcutInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PShortcut = *mut ComObj<ShortcutInner>;

unsafe extern "win64" fn sc_qi(this: PShortcut, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUniformResourceLocatorW])
}

unsafe extern "win64" fn sc_set_url(this: PShortcut, url: LPCWSTR, _flags: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).url.lock().unwrap_or_else(|e| e.into_inner()) =
        if url.is_null() { String::new() } else { from_wide(url) };
    S_OK
}

unsafe extern "win64" fn sc_get_url(this: PShortcut, pp_url: *mut LPWSTR) -> HRESULT {
    if this.is_null() || pp_url.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this).url.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let units = to_wide_z(&s);
    let mem = crate::misc::ole32::CoTaskMemAlloc(units.len() * 2) as *mut u16;
    if mem.is_null() {
        std::ptr::write_unaligned(pp_url, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    write_wide_bytes_unaligned(mem, &units);
    std::ptr::write_unaligned(pp_url, mem);
    S_OK
}

unsafe extern "win64" fn sc_invoke_command(_this: PShortcut, _info: *mut c_void) -> HRESULT {
    S_OK
}

fn shortcut_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sc_qi as *const () as usize,
            com_add_ref::<ShortcutInner> as *const () as usize,
            com_release::<ShortcutInner> as *const () as usize,
            sc_set_url as *const () as usize,
            sc_get_url as *const () as usize,
            sc_invoke_command as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum IeframeClass {
    WebBrowser { is_v1: bool },
    UrlHistory,
    InternetShortcut,
}

struct IeframeFactoryInner {
    kind: IeframeClass,
}

impl Drop for IeframeFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PFactory = *mut ComObj<IeframeFactoryInner>;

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
        IeframeClass::WebBrowser { is_v1 } => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                web_browser2_vtbl(),
                WebBrowserInner {
                    state: Mutex::new(WebBrowserState::default()),
                    is_v1,
                },
            );
            let hr = wb_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        IeframeClass::UrlHistory => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                url_history_vtbl(),
                UrlHistoryInner {
                    entries: Mutex::new(HashMap::new()),
                },
            );
            let hr = hist_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        IeframeClass::InternetShortcut => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                shortcut_vtbl(),
                ShortcutInner {
                    url: Mutex::new(String::new()),
                },
            );
            let hr = sc_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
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
            com_add_ref::<IeframeFactoryInner> as *const () as usize,
            com_release::<IeframeFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DLL Exports (Wine 11.23 ieframe.spec + Protected Mode Cookie/Process APIs)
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
    let kind = if clsid == CLSID_WebBrowser
        || clsid == CLSID_InternetExplorer
        || clsid == CLSID_InternetExplorerMedium
    {
        IeframeClass::WebBrowser { is_v1: false }
    } else if clsid == CLSID_WebBrowser_V1 {
        IeframeClass::WebBrowser { is_v1: true }
    } else if clsid == CLSID_CUrlHistory {
        IeframeClass::UrlHistory
    } else if clsid == CLSID_InternetShortcut {
        IeframeClass::InternetShortcut
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(factory_vtbl(), IeframeFactoryInner { kind });
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn IEWinMain(_cmdline: LPCWSTR, _ncmdshow: INT) -> DWORD {
    0
}

pub unsafe extern "win64" fn IEGetWriteableHKCU(pkey: *mut HANDLE) -> HRESULT {
    if pkey.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pkey, std::ptr::null_mut());
    let hkcu = 0x8000_0001usize as HANDLE;
    let sub = to_wide_z("Software\\Microsoft\\Internet Explorer\\LowRegistry");
    let mut hkey: HANDLE = std::ptr::null_mut();
    let mut disp: u32 = 0;
    let rc = crate::advapi32::RegCreateKeyExW(
        hkcu,
        sub.as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        0x000F_003F, // KEY_ALL_ACCESS
        std::ptr::null_mut(),
        &mut hkey,
        &mut disp,
    );
    if rc == 0 {
        std::ptr::write_unaligned(pkey, hkey);
        S_OK
    } else {
        hresult_from_win32(rc)
    }
}

pub unsafe extern "win64" fn IERefreshElevationPolicy() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn OpenURL(
    _hwnd: HWND,
    _hinst: HINSTANCE,
    url_a: LPCSTR,
    _ncmdshow: INT,
) {
    if !url_a.is_null() {
        let s = from_ansi(url_a);
        log::debug!(target: "ieframe", "OpenURL({s:?})");
    }
}

pub unsafe extern "win64" fn SetQueryNetSessionCount(session_op: DWORD) -> LONG {
    match session_op {
        SESSION_QUERY => NET_SESSION_COUNT.load(Ordering::Acquire),
        SESSION_INCREMENT => NET_SESSION_COUNT.fetch_add(1, Ordering::AcqRel) + 1,
        SESSION_DECREMENT => NET_SESSION_COUNT.fetch_sub(1, Ordering::AcqRel) - 1,
        _ => 0,
    }
}

pub unsafe extern "win64" fn IEIsProtectedModeProcess(pb_result: *mut BOOL) -> HRESULT {
    if pb_result.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pb_result, FALSE);
    S_OK
}

pub unsafe extern "win64" fn IEIsProtectedModeURL(psz_url: LPCWSTR) -> HRESULT {
    if psz_url.is_null() {
        return E_INVALIDARG;
    }
    S_FALSE
}

pub unsafe extern "win64" fn IESetProtectedModeCookie(
    lpsz_url: LPCWSTR,
    lpsz_cookie_name: LPCWSTR,
    lpsz_cookie_data: LPCWSTR,
    _dw_flags: DWORD,
) -> HRESULT {
    if lpsz_url.is_null() || lpsz_cookie_data.is_null() {
        return hresult_from_win32(ERROR_INVALID_PARAMETER);
    }
    let url = from_wide(lpsz_url);
    if url.is_empty() {
        return hresult_from_win32(ERROR_INVALID_PARAMETER);
    }
    let raw_data = from_wide(lpsz_cookie_data);
    // Strip optional cookie attributes (after ';')
    let main_part = raw_data.split(';').next().unwrap_or("").trim();
    let (name, value) = if !lpsz_cookie_name.is_null() {
        let n = from_wide(lpsz_cookie_name);
        if n.is_empty() {
            match main_part.split_once('=') {
                Some((k, v)) => (k.trim().to_string(), v.trim().to_string()),
                None => (main_part.to_string(), String::new()),
            }
        } else {
            (n, main_part.to_string())
        }
    } else {
        match main_part.split_once('=') {
            Some((k, v)) => (k.trim().to_string(), v.trim().to_string()),
            None => (main_part.to_string(), String::new()),
        }
    };
    if name.is_empty() {
        return hresult_from_win32(ERROR_INVALID_PARAMETER);
    }
    let key = cookie_origin_key(&url);
    let mut jar = cookie_jar().lock().unwrap_or_else(|e| e.into_inner());
    let list = jar.entry(key).or_default();
    if let Some(existing) = list.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(&name)) {
        existing.1 = value;
    } else {
        list.push((name, value));
    }
    S_OK
}

pub unsafe extern "win64" fn IEGetProtectedModeCookie(
    lpsz_url: LPCWSTR,
    lpsz_cookie_name: LPCWSTR,
    psz_cookie_data: LPWSTR,
    pcch_cookie_data: *mut DWORD,
    _dw_flags: DWORD,
) -> HRESULT {
    if lpsz_url.is_null() || pcch_cookie_data.is_null() {
        return hresult_from_win32(ERROR_INVALID_PARAMETER);
    }
    let url = from_wide(lpsz_url);
    if url.is_empty() {
        return hresult_from_win32(ERROR_INVALID_PARAMETER);
    }
    let want_name = if lpsz_cookie_name.is_null() {
        None
    } else {
        let s = from_wide(lpsz_cookie_name);
        if s.is_empty() { None } else { Some(s) }
    };
    let key = cookie_origin_key(&url);
    let formatted = {
        let jar = cookie_jar().lock().unwrap_or_else(|e| e.into_inner());
        let Some(list) = jar.get(&key) else {
            return hresult_from_win32(ERROR_NO_MORE_ITEMS);
        };
        if let Some(target) = want_name {
            let Some((k, v)) = list.iter().find(|(k, _)| k.eq_ignore_ascii_case(&target)) else {
                return hresult_from_win32(ERROR_NO_MORE_ITEMS);
            };
            if v.is_empty() { k.clone() } else { format!("{k}={v}") }
        } else {
            if list.is_empty() {
                return hresult_from_win32(ERROR_NO_MORE_ITEMS);
            }
            list.iter()
                .map(|(k, v)| if v.is_empty() { k.clone() } else { format!("{k}={v}") })
                .collect::<Vec<_>>()
                .join("; ")
        }
    };
    let wide_units = to_wide_z(&formatted);
    let needed = wide_units.len() as DWORD;
    let cap = std::ptr::read_unaligned(pcch_cookie_data);
    std::ptr::write_unaligned(pcch_cookie_data, needed);
    if psz_cookie_data.is_null() || cap < needed {
        return hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
    }
    write_wide_bytes_unaligned(psz_cookie_data, &wide_units);
    S_OK
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = SysFreeString;
    let _ = to_wide;
    let _ = com_call_release;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};

    #[test]
    fn exports_and_ordinals_present_in_ieframe_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "ieframe.dll").expect("ieframe.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "IEWinMain",
            "IEGetWriteableHKCU",
            "IERefreshElevationPolicy",
            "OpenURL",
            "SetQueryNetSessionCount",
            "IEIsProtectedModeProcess",
            "IEIsProtectedModeURL",
            "IEGetProtectedModeCookie",
            "IESetProtectedModeCookie",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
        assert!(dll.ordinals.contains(&(101, "IEWinMain")));
    }

    #[test]
    fn webbrowser2_navigation_history_properties_and_document() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_WebBrowser, &IID_IClassFactory, &mut cf), S_OK);
            let mut wb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IWebBrowser2 as *const Guid as u64, &mut wb as *mut _ as u64),
                S_OK
            );
            assert!(!wb.is_null());

            // Navigate to first URL (slot 11)
            let u1 = alloc_bstr("https://first.example/page1");
            assert_eq!(com_call_slot(wb, 11, u1 as u64, 0, 0), S_OK);
            SysFreeString(u1);

            // Navigate2 to second URL (slot 52)
            let mut v_url = [0u8; 24];
            PropVal::Bstr("https://second.example/page2".to_string()).write_variant(v_url.as_mut_ptr());
            assert_eq!(com_call_slot(wb, 52, v_url.as_ptr() as u64, 0, 0), S_OK);
            let _ = crate::misc::oleaut32::VariantClear(v_url.as_mut_ptr());

            // LocationURL (slot 30)
            let mut cur_url: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(wb, 30, &mut cur_url as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(cur_url), "https://second.example/page2");
            SysFreeString(cur_url);

            // GoBack (slot 7) -> first URL
            assert_eq!(com_call_slot(wb, 7, 0, 0, 0), S_OK);
            let mut back_url: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(wb, 30, &mut back_url as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(back_url), "https://first.example/page1");
            SysFreeString(back_url);

            // GoForward (slot 8) -> second URL
            assert_eq!(com_call_slot(wb, 8, 0, 0, 0), S_OK);
            let mut fwd_url: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(wb, 30, &mut fwd_url as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(fwd_url), "https://second.example/page2");
            SysFreeString(fwd_url);

            // Document (slot 18) -> mshtml IHTMLDocument2
            let mut doc: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(wb, 18, &mut doc as *mut _ as u64, 0, 0), S_OK);
            assert!(!doc.is_null());
            let mut doc_url: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(doc, 40, &mut doc_url as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(doc_url), "https://second.example/page2");
            SysFreeString(doc_url);

            // PutProperty (slot 34) / GetProperty (slot 35)
            let pk = alloc_bstr("myKey");
            let mut pv = [0u8; 24];
            PropVal::I4(42).write_variant(pv.as_mut_ptr());
            assert_eq!(com_call_slot(wb, 34, pk as u64, pv.as_ptr() as u64, 0), S_OK);
            let mut out_v = [0u8; 24];
            assert_eq!(com_call_slot(wb, 35, pk as u64, out_v.as_mut_ptr() as u64, 0), S_OK);
            assert_eq!(std::ptr::read_unaligned(out_v.as_ptr() as *const u16), VT_I4);
            assert_eq!(std::ptr::read_unaligned(out_v.as_ptr().add(8) as *const i32), 42);
            SysFreeString(pk);

            // ReadyState (slot 56) == READYSTATE_COMPLETE (4)
            let mut rs = 0i32;
            assert_eq!(com_call_slot(wb, 56, &mut rs as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(rs, READYSTATE_COMPLETE);

            // Silent (slots 59/60)
            assert_eq!(com_call_slot(wb, 60, VARIANT_TRUE as u16 as u64, 0, 0), S_OK);
            let mut silent = 0i16;
            assert_eq!(com_call_slot(wb, 59, &mut silent as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(silent, VARIANT_TRUE);

            com_call_release(doc);
            com_call_release(wb);
            com_call_release(cf);
        }
    }

    #[test]
    fn protected_mode_cookies_and_session_count() {
        unsafe {
            let mut is_pm = TRUE;
            assert_eq!(IEIsProtectedModeProcess(&mut is_pm), S_OK);
            assert_eq!(is_pm, FALSE);
            assert_eq!(IEIsProtectedModeProcess(std::ptr::null_mut()), E_INVALIDARG);

            let url = to_wide_z("https://cookies.test/app");
            let cname = to_wide_z("session_id");
            let cval = to_wide_z("abc123; path=/");
            assert_eq!(IESetProtectedModeCookie(url.as_ptr(), cname.as_ptr(), cval.as_ptr(), 0), S_OK);

            // Query required size first
            let mut cch: DWORD = 0;
            let hr = IEGetProtectedModeCookie(
                url.as_ptr(),
                cname.as_ptr(),
                std::ptr::null_mut(),
                &mut cch,
                0,
            );
            assert_eq!(hr, hresult_from_win32(ERROR_INSUFFICIENT_BUFFER));
            assert!(cch > 0);

            let mut buf = vec![0u16; cch as usize];
            assert_eq!(
                IEGetProtectedModeCookie(url.as_ptr(), cname.as_ptr(), buf.as_mut_ptr(), &mut cch, 0),
                S_OK
            );
            assert_eq!(from_wide(buf.as_ptr()), "session_id=abc123");

            // Session count increment/query/decrement
            let base = SetQueryNetSessionCount(SESSION_QUERY);
            assert_eq!(SetQueryNetSessionCount(SESSION_INCREMENT), base + 1);
            assert_eq!(SetQueryNetSessionCount(SESSION_QUERY), base + 1);
            assert_eq!(SetQueryNetSessionCount(SESSION_DECREMENT), base);

            // Writeable HKCU
            let mut hkey: HANDLE = std::ptr::null_mut();
            assert_eq!(IEGetWriteableHKCU(&mut hkey), S_OK);
            assert!(!hkey.is_null());
            let _ = crate::advapi32::RegCloseKey(hkey);
        }
    }
}
