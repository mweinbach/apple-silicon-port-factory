// Ported from Wine 11.23 dlls/oleacc/ (LGPL-2.1-or-later)
//! `oleacc.dll`: Microsoft Active Accessibility (MSAA) runtime.
//!
//! Implements:
//! - Standard window & client `IAccessible` / `IOleWindow` COM objects
//!   (`CreateStdAccessibleObject`, `AccessibleObjectFromWindow`,
//!   `AccessibleObjectFromPoint`, `AccessibleObjectFromEvent`,
//!   `WindowFromAccessibleObject`, `AccessibleChildren`)
//! - In-process `LresultFromObject` / `ObjectFromLresult` marshaling tokens
//! - Complete MSAA role & state text tables (`GetRoleTextA/W`, `GetStateTextA/W`)
//! - `GetOleaccVersionInfo`, `GetProcessHandleFromHwnd`, `DllGetClassObject`,
//!   and exported GUID data (`IID_IAccessible`, `IID_IAccessibleHandler`,
//!   `LIBID_Accessibility`).

use crate::com::{
    ComObj, Guid, IID_IClassFactory, IID_IDispatch, IID_IUnknown, com_add_ref, com_call_add_ref,
    com_call_qi, com_call_release, com_call_slot, guid, qi_helper, read_guid, register_vtbl_struct,
    write_null_out,
};
use crate::misc::oleaut32::{SysAllocString, VariantClear, VariantInit};
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE,
    HANDLE, HRESULT, HWND, LONG, LPSTR, LPWSTR, S_FALSE, S_OK, TRUE, UINT,
};
use crate::user32::window::{
    GetAncestor, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
    IsWindowEnabled, IsWindowVisible, WindowFromPoint,
};
use crate::user32::{POINT, RECT};
use crate::{Export, Ptr};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// 1. MSAA GUIDs & constants
// ---------------------------------------------------------------------------

pub const IID_IACCESSIBLE: Guid = guid("618736e0-3c3d-11cf-810c-00aa00389b71");
pub const IID_IACCESSIBLE_HANDLER: Guid = guid("03022430-abc4-11d0-bde2-00aa001a1953");
pub const LIBID_ACCESSIBILITY: Guid = guid("1ea4dbf0-3c3b-11cf-810c-00aa00389b71");
pub const IID_IOLE_WINDOW: Guid = guid("00000114-0000-0000-c000-000000000046");
pub const IID_IENUM_VARIANT: Guid = guid("00020404-0000-0000-c000-000000000046");
pub const IID_IACC_PROP_SERVICES: Guid = guid("6e26e776-04f0-495d-80e4-3330352e3169");
pub const CLSID_CACC_PROP_SERVICES: Guid = guid("b5f8350b-0548-48b1-a6ee-88bd00b4a5e7");

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

const WM_GETOBJECT: u32 = 0x003D;
const OBJID_WINDOW: i32 = 0;
const OBJID_CLIENT: i32 = -4;
const CHILDID_SELF: i32 = 0;
const GA_ROOT: u32 = 2;

const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_DISPATCH: u16 = 9;

const ROLE_SYSTEM_WINDOW: i32 = 9;
const ROLE_SYSTEM_CLIENT: i32 = 10;

const STATE_SYSTEM_UNAVAILABLE: u32 = 0x0000_0001;
const STATE_SYSTEM_INVISIBLE: u32 = 0x0000_8000;
const STATE_SYSTEM_FOCUSABLE: u32 = 0x0010_0000;
const STATE_SYSTEM_VALID: u32 = 0x3FFF_FFFF;
const STATE_SYSTEM_HASPOPUP: u32 = 0x4000_0000;

/// Win64 `VARIANT` layout (24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Variant {
    pub vt: u16,
    pub r1: u16,
    pub r2: u16,
    pub r3: u16,
    pub val1: u64,
    pub val2: u64,
}
const _: () = assert!(std::mem::size_of::<Variant>() == 24);

impl Variant {
    const fn empty() -> Self {
        Self { vt: VT_EMPTY, r1: 0, r2: 0, r3: 0, val1: 0, val2: 0 }
    }
    const fn i4(v: i32) -> Self {
        Self { vt: VT_I4, r1: 0, r2: 0, r3: 0, val1: v as u32 as u64, val2: 0 }
    }
    fn dispatch(p: *mut c_void) -> Self {
        Self { vt: VT_DISPATCH, r1: 0, r2: 0, r3: 0, val1: p as usize as u64, val2: 0 }
    }
    fn as_i4(self) -> Option<i32> {
        if self.vt == VT_I4 { Some(self.val1 as u32 as i32) } else { None }
    }
}

// ---------------------------------------------------------------------------
// 2. Role & State text tables (from Wine 11.23 oleacc.rc)
// ---------------------------------------------------------------------------

const ROLE_TEXTS: &[&str] = &[
    "unknown object",         // 0
    "title bar",              // 1  ROLE_SYSTEM_TITLEBAR
    "menu bar",               // 2  ROLE_SYSTEM_MENUBAR
    "scroll bar",             // 3  ROLE_SYSTEM_SCROLLBAR
    "grip",                   // 4  ROLE_SYSTEM_GRIP
    "sound",                  // 5  ROLE_SYSTEM_SOUND
    "cursor",                 // 6  ROLE_SYSTEM_CURSOR
    "caret",                  // 7  ROLE_SYSTEM_CARET
    "alert",                  // 8  ROLE_SYSTEM_ALERT
    "window",                 // 9  ROLE_SYSTEM_WINDOW
    "client",                 // 10 ROLE_SYSTEM_CLIENT
    "popup menu",             // 11 ROLE_SYSTEM_MENUPOPUP
    "menu item",              // 12 ROLE_SYSTEM_MENUITEM
    "tool tip",               // 13 ROLE_SYSTEM_TOOLTIP
    "application",            // 14 ROLE_SYSTEM_APPLICATION
    "document",               // 15 ROLE_SYSTEM_DOCUMENT
    "pane",                   // 16 ROLE_SYSTEM_PANE
    "chart",                  // 17 ROLE_SYSTEM_CHART
    "dialog",                 // 18 ROLE_SYSTEM_DIALOG
    "border",                 // 19 ROLE_SYSTEM_BORDER
    "grouping",               // 20 ROLE_SYSTEM_GROUPING
    "separator",              // 21 ROLE_SYSTEM_SEPARATOR
    "tool bar",               // 22 ROLE_SYSTEM_TOOLBAR
    "status bar",             // 23 ROLE_SYSTEM_STATUSBAR
    "table",                  // 24 ROLE_SYSTEM_TABLE
    "column header",          // 25 ROLE_SYSTEM_COLUMNHEADER
    "row header",             // 26 ROLE_SYSTEM_ROWHEADER
    "column",                 // 27 ROLE_SYSTEM_COLUMN
    "row",                    // 28 ROLE_SYSTEM_ROW
    "cell",                   // 29 ROLE_SYSTEM_CELL
    "link",                   // 30 ROLE_SYSTEM_LINK
    "help balloon",           // 31 ROLE_SYSTEM_HELPBALLOON
    "character",              // 32 ROLE_SYSTEM_CHARACTER
    "list",                   // 33 ROLE_SYSTEM_LIST
    "list item",              // 34 ROLE_SYSTEM_LISTITEM
    "outline",                // 35 ROLE_SYSTEM_OUTLINE
    "outline item",           // 36 ROLE_SYSTEM_OUTLINEITEM
    "page tab",               // 37 ROLE_SYSTEM_PAGETAB
    "property page",          // 38 ROLE_SYSTEM_PROPERTYPAGE
    "indicator",              // 39 ROLE_SYSTEM_INDICATOR
    "graphic",                // 40 ROLE_SYSTEM_GRAPHIC
    "static text",            // 41 ROLE_SYSTEM_STATICTEXT
    "text",                   // 42 ROLE_SYSTEM_TEXT
    "push button",            // 43 ROLE_SYSTEM_PUSHBUTTON
    "check button",           // 44 ROLE_SYSTEM_CHECKBUTTON
    "radio button",           // 45 ROLE_SYSTEM_RADIOBUTTON
    "combo box",              // 46 ROLE_SYSTEM_COMBOBOX
    "drop down",              // 47 ROLE_SYSTEM_DROPLIST
    "progress bar",           // 48 ROLE_SYSTEM_PROGRESSBAR
    "dial",                   // 49 ROLE_SYSTEM_DIAL
    "hot key field",          // 50 ROLE_SYSTEM_HOTKEYFIELD
    "slider",                 // 51 ROLE_SYSTEM_SLIDER
    "spin box",               // 52 ROLE_SYSTEM_SPINBUTTON
    "diagram",                // 53 ROLE_SYSTEM_DIAGRAM
    "animation",              // 54 ROLE_SYSTEM_ANIMATION
    "equation",               // 55 ROLE_SYSTEM_EQUATION
    "drop down button",       // 56 ROLE_SYSTEM_BUTTONDROPDOWN
    "menu button",            // 57 ROLE_SYSTEM_BUTTONMENU
    "grid drop down button",  // 58 ROLE_SYSTEM_BUTTONDROPDOWNGRID
    "white space",            // 59 ROLE_SYSTEM_WHITESPACE
    "page tab list",          // 60 ROLE_SYSTEM_PAGETABLIST
    "clock",                  // 61 ROLE_SYSTEM_CLOCK
    "split button",           // 62 ROLE_SYSTEM_SPLITBUTTON
    "IP address",             // 63 ROLE_SYSTEM_IPADDRESS
    "outline button",         // 64 ROLE_SYSTEM_OUTLINEBUTTON
];

const STATE_TEXTS: &[&str] = &[
    "normal",              // 0
    "unavailable",         // bit 0  (0x00000001)
    "selected",            // bit 1  (0x00000002)
    "focused",             // bit 2  (0x00000004)
    "pressed",             // bit 3  (0x00000008)
    "checked",             // bit 4  (0x00000010)
    "mixed",               // bit 5  (0x00000020)
    "read only",           // bit 6  (0x00000040)
    "hot tracked",         // bit 7  (0x00000080)
    "default",             // bit 8  (0x00000100)
    "expanded",            // bit 9  (0x00000200)
    "collapsed",           // bit 10 (0x00000400)
    "busy",                // bit 11 (0x00000800)
    "floating",            // bit 12 (0x00001000)
    "marqueed",            // bit 13 (0x00002000)
    "animated",            // bit 14 (0x00004000)
    "invisible",           // bit 15 (0x00008000)
    "offscreen",           // bit 16 (0x00010000)
    "sizable",             // bit 17 (0x00020000)
    "movable",             // bit 18 (0x00040000)
    "self voicing",        // bit 19 (0x00080000)
    "focusable",           // bit 20 (0x00100000)
    "selectable",          // bit 21 (0x00200000)
    "linked",              // bit 22 (0x00400000)
    "traversed",           // bit 23 (0x00800000)
    "multi selectable",    // bit 24 (0x01000000)
    "extended selectable", // bit 25 (0x02000000)
    "alert low",           // bit 26 (0x04000000)
    "alert medium",        // bit 27 (0x08000000)
    "alert high",          // bit 28 (0x10000000)
    "protected",           // bit 29 (0x20000000)
    "has popup",           // bit 30 (0x40000000)
];

unsafe fn write_text_w(s: &str, buf: LPWSTR, cap: UINT) -> UINT {
    let w: Vec<u16> = s.encode_utf16().collect();
    if buf.is_null() {
        return w.len() as UINT;
    }
    if cap == 0 {
        return 0;
    }
    let n = w.len().min((cap as usize).saturating_sub(1));
    for (i, &ch) in w.iter().take(n).enumerate() {
        std::ptr::write_unaligned(buf.add(i), ch);
    }
    std::ptr::write_unaligned(buf.add(n), 0);
    n as UINT
}

unsafe fn write_text_a(s: &str, buf: LPSTR, cap: UINT) -> UINT {
    let b = s.as_bytes();
    if buf.is_null() {
        return b.len() as UINT;
    }
    if cap == 0 {
        return 0;
    }
    if (cap as usize) < b.len() + 1 {
        std::ptr::write_unaligned(buf, 0);
        return 0;
    }
    std::ptr::copy_nonoverlapping(b.as_ptr(), buf, b.len());
    std::ptr::write_unaligned(buf.add(b.len()), 0);
    b.len() as UINT
}

pub unsafe extern "win64" fn GetRoleTextW(role: DWORD, lp_role: LPWSTR, role_max: UINT) -> UINT {
    let Some(&text) = ROLE_TEXTS.get(role as usize) else {
        if !lp_role.is_null() && role_max > 0 {
            std::ptr::write_unaligned(lp_role, 0);
        }
        return 0;
    };
    write_text_w(text, lp_role, role_max)
}

pub unsafe extern "win64" fn GetRoleTextA(role: DWORD, lp_role: LPSTR, role_max: UINT) -> UINT {
    let Some(&text) = ROLE_TEXTS.get(role as usize) else {
        if !lp_role.is_null() && role_max > 0 {
            std::ptr::write_unaligned(lp_role, 0);
        }
        return 0;
    };
    write_text_a(text, lp_role, role_max)
}

fn state_bit_to_text(mut state_bit: DWORD) -> Option<&'static str> {
    if (state_bit & !(STATE_SYSTEM_VALID | STATE_SYSTEM_HASPOPUP)) != 0 {
        return None;
    }
    let mut idx = 0usize;
    while state_bit != 0 {
        idx += 1;
        state_bit >>= 1;
    }
    STATE_TEXTS.get(idx).copied()
}

pub unsafe extern "win64" fn GetStateTextW(
    state_bit: DWORD,
    state_str: LPWSTR,
    state_str_len: UINT,
) -> UINT {
    let Some(text) = state_bit_to_text(state_bit) else {
        if !state_str.is_null() && state_str_len > 0 {
            std::ptr::write_unaligned(state_str, 0);
        }
        return 0;
    };
    write_text_w(text, state_str, state_str_len)
}

pub unsafe extern "win64" fn GetStateTextA(
    state_bit: DWORD,
    state_str: LPSTR,
    state_str_len: UINT,
) -> UINT {
    let Some(text) = state_bit_to_text(state_bit) else {
        if !state_str.is_null() && state_str_len > 0 {
            std::ptr::write_unaligned(state_str, 0);
        }
        return 0;
    };
    write_text_a(text, state_str, state_str_len)
}

// ---------------------------------------------------------------------------
// 3. Standard IAccessible + IOleWindow COM object
// ---------------------------------------------------------------------------

#[repr(C)]
struct IAccessibleVtbl {
    query_interface: unsafe extern "win64" fn(*mut StdAccessible, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut StdAccessible) -> u32,
    release: unsafe extern "win64" fn(*mut StdAccessible) -> u32,
    // IDispatch (slots 3..6)
    get_type_info_count: unsafe extern "win64" fn(*mut StdAccessible, *mut u32) -> HRESULT,
    get_type_info: unsafe extern "win64" fn(*mut StdAccessible, u32, u32, *mut *mut c_void) -> HRESULT,
    get_ids_of_names: unsafe extern "win64" fn(*mut StdAccessible, *const Guid, *mut LPWSTR, u32, u32, *mut i32) -> HRESULT,
    invoke: unsafe extern "win64" fn(*mut StdAccessible, i32, *const Guid, u32, u16, *mut c_void, *mut Variant, *mut c_void, *mut u32) -> HRESULT,
    // IAccessible (slots 7..27)
    get_acc_parent: unsafe extern "win64" fn(*mut StdAccessible, *mut *mut c_void) -> HRESULT,
    get_acc_child_count: unsafe extern "win64" fn(*mut StdAccessible, *mut LONG) -> HRESULT,
    get_acc_child: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut *mut c_void) -> HRESULT,
    get_acc_name: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut *mut u16) -> HRESULT,
    get_acc_value: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut *mut u16) -> HRESULT,
    get_acc_description: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut *mut u16) -> HRESULT,
    get_acc_role: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut Variant) -> HRESULT,
    get_acc_state: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut Variant) -> HRESULT,
    get_acc_help: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut *mut u16) -> HRESULT,
    get_acc_help_topic: unsafe extern "win64" fn(*mut StdAccessible, *mut *mut u16, *const Variant, *mut LONG) -> HRESULT,
    get_acc_keyboard_shortcut: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut *mut u16) -> HRESULT,
    get_acc_focus: unsafe extern "win64" fn(*mut StdAccessible, *mut Variant) -> HRESULT,
    get_acc_selection: unsafe extern "win64" fn(*mut StdAccessible, *mut Variant) -> HRESULT,
    get_acc_default_action: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut *mut u16) -> HRESULT,
    acc_select: unsafe extern "win64" fn(*mut StdAccessible, LONG, *const Variant) -> HRESULT,
    acc_location: unsafe extern "win64" fn(*mut StdAccessible, *mut LONG, *mut LONG, *mut LONG, *mut LONG, *const Variant) -> HRESULT,
    acc_navigate: unsafe extern "win64" fn(*mut StdAccessible, LONG, *const Variant, *mut Variant) -> HRESULT,
    acc_hit_test: unsafe extern "win64" fn(*mut StdAccessible, LONG, LONG, *mut Variant) -> HRESULT,
    acc_do_default_action: unsafe extern "win64" fn(*mut StdAccessible, *const Variant) -> HRESULT,
    put_acc_name: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut u16) -> HRESULT,
    put_acc_value: unsafe extern "win64" fn(*mut StdAccessible, *const Variant, *mut u16) -> HRESULT,
}

#[repr(C)]
struct IOleWindowVtbl {
    query_interface: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
    release: unsafe extern "win64" fn(*mut c_void) -> u32,
    get_window: unsafe extern "win64" fn(*mut c_void, *mut HWND) -> HRESULT,
    context_sensitive_help: unsafe extern "win64" fn(*mut c_void, BOOL) -> HRESULT,
}

#[repr(C)]
struct StdAccessible {
    acc_vtbl: *const IAccessibleVtbl,
    ole_win_vtbl: *const IOleWindowVtbl,
    refs: AtomicU32,
    hwnd: HWND,
    obj_id: LONG,
}

unsafe fn std_acc_from_ole_win(iface: *mut c_void) -> *mut StdAccessible {
    (iface as *mut u8).sub(std::mem::offset_of!(StdAccessible, ole_win_vtbl)) as *mut StdAccessible
}

unsafe extern "win64" fn std_acc_qi(
    this: *mut StdAccessible,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IACCESSIBLE {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this.cast());
        S_OK
    } else if iid == IID_IOLE_WINDOW {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        let ow = std::ptr::addr_of_mut!((*this).ole_win_vtbl).cast::<c_void>();
        std::ptr::write_unaligned(ppv, ow);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn std_acc_add_ref(this: *mut StdAccessible) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn std_acc_release(this: *mut StdAccessible) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn std_acc_get_type_info_count(
    _this: *mut StdAccessible,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn std_acc_get_type_info(
    _this: *mut StdAccessible,
    _idx: u32,
    _lcid: u32,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    E_NOTIMPL
}

unsafe extern "win64" fn std_acc_get_ids_of_names(
    _this: *mut StdAccessible,
    _riid: *const Guid,
    _names: *mut LPWSTR,
    _count: u32,
    _lcid: u32,
    _dispids: *mut i32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

unsafe extern "win64" fn std_acc_invoke(
    _this: *mut StdAccessible,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut Variant,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn std_acc_get_parent(
    _this: *mut StdAccessible,
    ppdisp: *mut *mut c_void,
) -> HRESULT {
    if ppdisp.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppdisp);
    S_FALSE
}

unsafe extern "win64" fn std_acc_get_child_count(
    _this: *mut StdAccessible,
    pcount: *mut LONG,
) -> HRESULT {
    if pcount.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pcount, 0);
    S_OK
}

unsafe extern "win64" fn std_acc_get_child(
    this: *mut StdAccessible,
    var_child: *const Variant,
    ppdisp: *mut *mut c_void,
) -> HRESULT {
    if ppdisp.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppdisp);
    let cid = if var_child.is_null() { 0 } else { std::ptr::read_unaligned(var_child).as_i4().unwrap_or(-1) };
    if cid == CHILDID_SELF {
        std_acc_add_ref(this);
        std::ptr::write_unaligned(ppdisp, this.cast());
        return S_OK;
    }
    S_FALSE
}

unsafe extern "win64" fn std_acc_get_name(
    this: *mut StdAccessible,
    var_id: *const Variant,
    psz_name: *mut *mut u16,
) -> HRESULT {
    if psz_name.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(psz_name, std::ptr::null_mut());
    let cid = if var_id.is_null() { 0 } else { std::ptr::read_unaligned(var_id).as_i4().unwrap_or(-1) };
    if cid != CHILDID_SELF {
        return E_INVALIDARG;
    }
    let mut buf = [0u16; 256];
    let n = GetWindowTextW((*this).hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        return S_FALSE;
    }
    let bstr = SysAllocString(buf.as_ptr());
    std::ptr::write_unaligned(psz_name, bstr);
    S_OK
}

unsafe extern "win64" fn std_acc_get_empty_bstr(
    _this: *mut StdAccessible,
    _var_id: *const Variant,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    S_FALSE
}

unsafe extern "win64" fn std_acc_get_role(
    this: *mut StdAccessible,
    var_id: *const Variant,
    pvar_role: *mut Variant,
) -> HRESULT {
    if pvar_role.is_null() {
        return E_INVALIDARG;
    }
    let cid = if var_id.is_null() { 0 } else { std::ptr::read_unaligned(var_id).as_i4().unwrap_or(-1) };
    if cid != CHILDID_SELF {
        std::ptr::write_unaligned(pvar_role, Variant::empty());
        return E_INVALIDARG;
    }
    let role = if (*this).obj_id == OBJID_CLIENT { ROLE_SYSTEM_CLIENT } else { ROLE_SYSTEM_WINDOW };
    std::ptr::write_unaligned(pvar_role, Variant::i4(role));
    S_OK
}

unsafe extern "win64" fn std_acc_get_state(
    this: *mut StdAccessible,
    var_id: *const Variant,
    pvar_state: *mut Variant,
) -> HRESULT {
    if pvar_state.is_null() {
        return E_INVALIDARG;
    }
    let cid = if var_id.is_null() { 0 } else { std::ptr::read_unaligned(var_id).as_i4().unwrap_or(-1) };
    if cid != CHILDID_SELF {
        std::ptr::write_unaligned(pvar_state, Variant::empty());
        return E_INVALIDARG;
    }
    let mut state = STATE_SYSTEM_FOCUSABLE;
    if IsWindow((*this).hwnd) != FALSE {
        if IsWindowVisible((*this).hwnd) == FALSE {
            state |= STATE_SYSTEM_INVISIBLE;
        }
        if IsWindowEnabled((*this).hwnd) == FALSE {
            state |= STATE_SYSTEM_UNAVAILABLE;
        }
    } else {
        state |= STATE_SYSTEM_INVISIBLE;
    }
    std::ptr::write_unaligned(pvar_state, Variant::i4(state as i32));
    S_OK
}

unsafe extern "win64" fn std_acc_get_help_topic(
    _this: *mut StdAccessible,
    helpfile: *mut *mut u16,
    _var_id: *const Variant,
    pid_topic: *mut LONG,
) -> HRESULT {
    if !helpfile.is_null() {
        std::ptr::write_unaligned(helpfile, std::ptr::null_mut());
    }
    if !pid_topic.is_null() {
        std::ptr::write_unaligned(pid_topic, 0);
    }
    S_FALSE
}

unsafe extern "win64" fn std_acc_get_empty_var(
    _this: *mut StdAccessible,
    out: *mut Variant,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, Variant::empty());
    S_FALSE
}

unsafe extern "win64" fn std_acc_select(
    _this: *mut StdAccessible,
    _flags: LONG,
    _var_id: *const Variant,
) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn std_acc_location(
    this: *mut StdAccessible,
    px_left: *mut LONG,
    py_top: *mut LONG,
    pcx_width: *mut LONG,
    pcy_height: *mut LONG,
    var_id: *const Variant,
) -> HRESULT {
    if px_left.is_null() || py_top.is_null() || pcx_width.is_null() || pcy_height.is_null() {
        return E_INVALIDARG;
    }
    let cid = if var_id.is_null() { 0 } else { std::ptr::read_unaligned(var_id).as_i4().unwrap_or(-1) };
    if cid != CHILDID_SELF {
        return E_INVALIDARG;
    }
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if GetWindowRect((*this).hwnd, &mut rc) == FALSE {
        std::ptr::write_unaligned(px_left, 0);
        std::ptr::write_unaligned(py_top, 0);
        std::ptr::write_unaligned(pcx_width, 0);
        std::ptr::write_unaligned(pcy_height, 0);
        return S_FALSE;
    }
    std::ptr::write_unaligned(px_left, rc.left);
    std::ptr::write_unaligned(py_top, rc.top);
    std::ptr::write_unaligned(pcx_width, rc.right - rc.left);
    std::ptr::write_unaligned(pcy_height, rc.bottom - rc.top);
    S_OK
}

unsafe extern "win64" fn std_acc_navigate(
    _this: *mut StdAccessible,
    _nav_dir: LONG,
    _var_start: *const Variant,
    pvar_end: *mut Variant,
) -> HRESULT {
    if pvar_end.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pvar_end, Variant::empty());
    S_FALSE
}

unsafe extern "win64" fn std_acc_hit_test(
    this: *mut StdAccessible,
    x_left: LONG,
    y_top: LONG,
    pvar_child: *mut Variant,
) -> HRESULT {
    if pvar_child.is_null() {
        return E_INVALIDARG;
    }
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if GetWindowRect((*this).hwnd, &mut rc) != FALSE
        && x_left >= rc.left
        && x_left < rc.right
        && y_top >= rc.top
        && y_top < rc.bottom
    {
        std::ptr::write_unaligned(pvar_child, Variant::i4(CHILDID_SELF));
        S_OK
    } else {
        std::ptr::write_unaligned(pvar_child, Variant::empty());
        S_FALSE
    }
}

unsafe extern "win64" fn std_acc_do_default_action(
    _this: *mut StdAccessible,
    _var_id: *const Variant,
) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn std_acc_put_prop(
    _this: *mut StdAccessible,
    _var_id: *const Variant,
    _val: *mut u16,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ole_win_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    std_acc_qi(std_acc_from_ole_win(iface), riid, ppv)
}

unsafe extern "win64" fn ole_win_add_ref(iface: *mut c_void) -> u32 {
    std_acc_add_ref(std_acc_from_ole_win(iface))
}

unsafe extern "win64" fn ole_win_release(iface: *mut c_void) -> u32 {
    std_acc_release(std_acc_from_ole_win(iface))
}

unsafe extern "win64" fn ole_win_get_window(iface: *mut c_void, phwnd: *mut HWND) -> HRESULT {
    if phwnd.is_null() {
        return E_INVALIDARG;
    }
    let this = std_acc_from_ole_win(iface);
    std::ptr::write_unaligned(phwnd, (*this).hwnd);
    S_OK
}

unsafe extern "win64" fn ole_win_context_sensitive_help(_iface: *mut c_void, _enter: BOOL) -> HRESULT {
    E_NOTIMPL
}

static STD_ACCESSIBLE_VTBL: IAccessibleVtbl = IAccessibleVtbl {
    query_interface: std_acc_qi,
    add_ref: std_acc_add_ref,
    release: std_acc_release,
    get_type_info_count: std_acc_get_type_info_count,
    get_type_info: std_acc_get_type_info,
    get_ids_of_names: std_acc_get_ids_of_names,
    invoke: std_acc_invoke,
    get_acc_parent: std_acc_get_parent,
    get_acc_child_count: std_acc_get_child_count,
    get_acc_child: std_acc_get_child,
    get_acc_name: std_acc_get_name,
    get_acc_value: std_acc_get_empty_bstr,
    get_acc_description: std_acc_get_empty_bstr,
    get_acc_role: std_acc_get_role,
    get_acc_state: std_acc_get_state,
    get_acc_help: std_acc_get_empty_bstr,
    get_acc_help_topic: std_acc_get_help_topic,
    get_acc_keyboard_shortcut: std_acc_get_empty_bstr,
    get_acc_focus: std_acc_get_empty_var,
    get_acc_selection: std_acc_get_empty_var,
    get_acc_default_action: std_acc_get_empty_bstr,
    acc_select: std_acc_select,
    acc_location: std_acc_location,
    acc_navigate: std_acc_navigate,
    acc_hit_test: std_acc_hit_test,
    acc_do_default_action: std_acc_do_default_action,
    put_acc_name: std_acc_put_prop,
    put_acc_value: std_acc_put_prop,
};

static OLE_WINDOW_VTBL: IOleWindowVtbl = IOleWindowVtbl {
    query_interface: ole_win_qi,
    add_ref: ole_win_add_ref,
    release: ole_win_release,
    get_window: ole_win_get_window,
    context_sensitive_help: ole_win_context_sensitive_help,
};

unsafe fn create_std_accessible(
    hwnd: HWND,
    obj_id: LONG,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    register_vtbl_struct(&STD_ACCESSIBLE_VTBL);
    register_vtbl_struct(&OLE_WINDOW_VTBL);
    let obj = Box::into_raw(Box::new(StdAccessible {
        acc_vtbl: &STD_ACCESSIBLE_VTBL,
        ole_win_vtbl: &OLE_WINDOW_VTBL,
        refs: AtomicU32::new(1),
        hwnd,
        obj_id,
    }));
    let hr = std_acc_qi(obj, riid, ppv);
    std_acc_release(obj);
    hr
}

// ---------------------------------------------------------------------------
// 4. LresultFromObject / ObjectFromLresult in-process token marshaling
// ---------------------------------------------------------------------------

static NEXT_LRESULT_TOKEN: AtomicIsize = AtomicIsize::new(0x0001_0001);

fn lresult_table() -> &'static Mutex<HashMap<isize, usize>> {
    static MAP: OnceLock<Mutex<HashMap<isize, usize>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub unsafe extern "win64" fn LresultFromObject(
    riid: *const Guid,
    _wparam: usize,
    punk: *mut c_void,
) -> isize {
    if punk.is_null() || riid.is_null() {
        return E_INVALIDARG as isize;
    }
    let mut iface: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(punk, riid, &mut iface);
    if hr < 0 || iface.is_null() {
        return hr as isize;
    }
    let tok = NEXT_LRESULT_TOKEN.fetch_add(1, Ordering::Relaxed);
    lresult_table().lock().unwrap_or_else(|e| e.into_inner()).insert(tok, iface as usize);
    tok
}

pub unsafe extern "win64" fn ObjectFromLresult(
    lresult: isize,
    riid: *const Guid,
    _wparam: usize,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    if riid.is_null() || lresult <= 0 {
        return E_FAIL;
    }
    let Some(raw) = lresult_table().lock().unwrap_or_else(|e| e.into_inner()).remove(&lresult) else {
        return E_FAIL;
    };
    let obj = raw as *mut c_void;
    let hr = com_call_qi(obj, riid, ppv);
    com_call_release(obj);
    hr
}

// ---------------------------------------------------------------------------
// 5. Core MSAA API exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateStdAccessibleObject(
    hwnd: HWND,
    id_object: LONG,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    match id_object {
        OBJID_WINDOW | OBJID_CLIENT => create_std_accessible(hwnd, id_object, riid, ppv),
        _ => E_NOTIMPL,
    }
}

pub unsafe extern "win64" fn CreateStdAccessibleProxyW(
    hwnd: HWND,
    _class_name: *const u16,
    id_object: LONG,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CreateStdAccessibleObject(hwnd, id_object, riid, ppv)
}

pub unsafe extern "win64" fn CreateStdAccessibleProxyA(
    hwnd: HWND,
    _class_name: *const u8,
    id_object: LONG,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CreateStdAccessibleObject(hwnd, id_object, riid, ppv)
}

pub unsafe extern "win64" fn AccessibleObjectFromWindow(
    hwnd: HWND,
    dw_object_id: DWORD,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    if IsWindow(hwnd) != FALSE {
        let lres = crate::user32::message::SendMessageW(
            hwnd,
            WM_GETOBJECT,
            usize::MAX,
            dw_object_id as i32 as isize,
        );
        if lres < 0 {
            return lres as HRESULT;
        }
        if lres > 0 {
            return ObjectFromLresult(lres, riid, 0, ppv);
        }
    }
    CreateStdAccessibleObject(hwnd, dw_object_id as i32, riid, ppv)
}

pub unsafe extern "win64" fn AccessibleObjectFromPoint(
    pt_packed: u64,
    ppacc: *mut *mut c_void,
    pvar_child: *mut Variant,
) -> HRESULT {
    if ppacc.is_null() || pvar_child.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppacc);
    std::ptr::write_unaligned(pvar_child, Variant::empty());

    let pt = POINT { x: pt_packed as u32 as i32, y: (pt_packed >> 32) as u32 as i32 };
    let hwnd = WindowFromPoint(pt);
    if hwnd.is_null() {
        return E_FAIL;
    }
    let root = GetAncestor(hwnd, GA_ROOT);
    let target = if root.is_null() { hwnd } else { root };
    let mut cur: *mut c_void = std::ptr::null_mut();
    let hr = AccessibleObjectFromWindow(target, OBJID_WINDOW as DWORD, &IID_IACCESSIBLE, &mut cur);
    if hr < 0 || cur.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    // Call IAccessible::accHitTest (slot 24)
    let mut hit = Variant::empty();
    let hr = com_call_slot(
        cur,
        24,
        pt.x as u64,
        pt.y as u64,
        (&mut hit as *mut Variant) as u64,
    );
    if hr < 0 {
        com_call_release(cur);
        return hr;
    }
    if hit.vt == VT_I4 {
        std::ptr::write_unaligned(ppacc, cur);
        std::ptr::write_unaligned(pvar_child, hit);
        return S_OK;
    }
    if hit.vt == VT_DISPATCH && hit.val1 != 0 {
        let disp = hit.val1 as usize as *mut c_void;
        let mut next: *mut c_void = std::ptr::null_mut();
        let qi_hr = com_call_qi(disp, &IID_IACCESSIBLE, &mut next);
        let _ = VariantClear((&mut hit as *mut Variant).cast());
        com_call_release(cur);
        if qi_hr < 0 || next.is_null() {
            return if qi_hr < 0 { qi_hr } else { E_FAIL };
        }
        std::ptr::write_unaligned(ppacc, next);
        std::ptr::write_unaligned(pvar_child, Variant::i4(CHILDID_SELF));
        return S_OK;
    }
    let _ = VariantClear((&mut hit as *mut Variant).cast());
    std::ptr::write_unaligned(ppacc, cur);
    std::ptr::write_unaligned(pvar_child, Variant::i4(CHILDID_SELF));
    S_OK
}

pub unsafe extern "win64" fn AccessibleObjectFromEvent(
    hwnd: HWND,
    object_id: DWORD,
    child_id: DWORD,
    ppacc: *mut *mut c_void,
    pvar_child: *mut Variant,
) -> HRESULT {
    if ppacc.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppacc);
    if !pvar_child.is_null() {
        VariantInit(pvar_child.cast());
    }
    let mut acc: *mut c_void = std::ptr::null_mut();
    let hr = AccessibleObjectFromWindow(hwnd, object_id, &IID_IACCESSIBLE, &mut acc);
    if hr < 0 || acc.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let mut cid_var = Variant::i4(child_id as i32);
    let mut child_disp: *mut c_void = std::ptr::null_mut();
    // IAccessible::get_accChild (slot 9)
    let child_hr = com_call_slot(
        acc,
        9,
        (&cid_var as *const Variant) as u64,
        (&mut child_disp as *mut *mut c_void) as u64,
        0,
    );
    if child_hr >= 0 && !child_disp.is_null() {
        com_call_release(acc);
        let mut child_acc: *mut c_void = std::ptr::null_mut();
        let qi_hr = com_call_qi(child_disp, &IID_IACCESSIBLE, &mut child_acc);
        com_call_release(child_disp);
        if qi_hr < 0 {
            return qi_hr;
        }
        acc = child_acc;
        cid_var = Variant::i4(CHILDID_SELF);
    }
    std::ptr::write_unaligned(ppacc, acc);
    if !pvar_child.is_null() {
        std::ptr::write_unaligned(pvar_child, cid_var);
    }
    S_OK
}

pub unsafe extern "win64" fn WindowFromAccessibleObject(
    pacc: *mut c_void,
    phwnd: *mut HWND,
) -> HRESULT {
    if phwnd.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(phwnd, std::ptr::null_mut());
    if pacc.is_null() {
        return E_INVALIDARG;
    }
    let mut ow: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(pacc, &IID_IOLE_WINDOW, &mut ow);
    if hr >= 0 && !ow.is_null() {
        let ghr = com_call_slot(ow, 3, phwnd as u64, 0, 0);
        com_call_release(ow);
        if ghr >= 0 && !std::ptr::read_unaligned(phwnd).is_null() {
            return S_OK;
        }
    }
    // Walk up accParent chain looking for IOleWindow.
    let mut cur = pacc;
    com_call_add_ref(cur);
    for _ in 0..32 {
        let mut parent: *mut c_void = std::ptr::null_mut();
        let phr = com_call_slot(
            cur,
            7, // get_accParent
            (&mut parent as *mut *mut c_void) as u64,
            0,
            0,
        );
        com_call_release(cur);
        if phr < 0 || parent.is_null() {
            return if phr < 0 { phr } else { S_OK };
        }
        let mut ow2: *mut c_void = std::ptr::null_mut();
        let ohr = com_call_qi(parent, &IID_IOLE_WINDOW, &mut ow2);
        if ohr >= 0 && !ow2.is_null() {
            let ghr = com_call_slot(ow2, 3, phwnd as u64, 0, 0);
            com_call_release(ow2);
            com_call_release(parent);
            return ghr;
        }
        let mut next_acc: *mut c_void = std::ptr::null_mut();
        let qhr = com_call_qi(parent, &IID_IACCESSIBLE, &mut next_acc);
        com_call_release(parent);
        if qhr < 0 || next_acc.is_null() {
            return if qhr < 0 { qhr } else { S_OK };
        }
        cur = next_acc;
    }
    com_call_release(cur);
    S_OK
}

pub unsafe extern "win64" fn AccessibleChildren(
    pacc_container: *mut c_void,
    i_child_start: LONG,
    c_children: LONG,
    rgvar_children: *mut Variant,
    pc_obtained: *mut LONG,
) -> HRESULT {
    if pacc_container.is_null() || rgvar_children.is_null() || pc_obtained.is_null() || c_children < 0 || i_child_start < 0 {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pc_obtained, 0);
    for i in 0..(c_children as usize) {
        std::ptr::write_unaligned(rgvar_children.add(i), Variant::empty());
    }
    // Check IEnumVARIANT first.
    let mut ev: *mut c_void = std::ptr::null_mut();
    if com_call_qi(pacc_container, &IID_IENUM_VARIANT, &mut ev) >= 0 && !ev.is_null() {
        let mut hr = com_call_slot(ev, 5, 0, 0, 0); // Reset
        if hr >= 0 && i_child_start > 0 {
            hr = com_call_slot(ev, 4, i_child_start as u64, 0, 0); // Skip
        }
        if hr >= 0 {
            let mut fetched = 0u32;
            hr = com_call_slot(
                ev,
                3, // Next
                c_children as u64,
                rgvar_children as u64,
                (&mut fetched as *mut u32) as u64,
            );
            std::ptr::write_unaligned(pc_obtained, fetched as LONG);
        }
        com_call_release(ev);
        return hr;
    }
    let mut total: LONG = 0;
    let hr = com_call_slot(
        pacc_container,
        8, // get_accChildCount
        (&mut total as *mut LONG) as u64,
        0,
        0,
    );
    if hr < 0 {
        return hr;
    }
    let mut i = 0i32;
    while i < c_children && i_child_start + i + 1 <= total {
        let child_id = Variant::i4(i_child_start + i + 1);
        let mut disp: *mut c_void = std::ptr::null_mut();
        let chr = com_call_slot(
            pacc_container,
            9, // get_accChild
            (&child_id as *const Variant) as u64,
            (&mut disp as *mut *mut c_void) as u64,
            0,
        );
        let out_var = if chr >= 0 && !disp.is_null() {
            Variant::dispatch(disp)
        } else {
            child_id
        };
        std::ptr::write_unaligned(rgvar_children.add(i as usize), out_var);
        i += 1;
    }
    std::ptr::write_unaligned(pc_obtained, i);
    if i == c_children { S_OK } else { S_FALSE }
}

pub unsafe extern "win64" fn GetOleaccVersionInfo(p_version: *mut DWORD, p_build: *mut DWORD) {
    if !p_version.is_null() {
        std::ptr::write_unaligned(p_version, 7u32 << 16); // 7.0
    }
    if !p_build.is_null() {
        std::ptr::write_unaligned(p_build, 0);
    }
}

pub unsafe extern "win64" fn GetProcessHandleFromHwnd(hwnd: HWND) -> HANDLE {
    let mut pid: u32 = 0;
    if GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid == 0 {
        return std::ptr::null_mut();
    }
    const ACCESS: u32 = 0x0040 | 0x0008 | 0x0010 | 0x0020 | 0x0010_0000;
    crate::kernel32::process::OpenProcess(ACCESS, TRUE, pid)
}

// ---------------------------------------------------------------------------
// 6. CAccPropServices & COM DllGetClassObject
// ---------------------------------------------------------------------------

struct AccPropServices {
    props: Mutex<HashMap<(Vec<u8>, Guid), Variant>>,
}

#[repr(C)]
struct AccPropServicesVtbl {
    query_interface: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut ComObj<AccPropServices>) -> u32,
    release: unsafe extern "win64" fn(*mut ComObj<AccPropServices>) -> u32,
    set_prop_value: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, *const u8, u32, *const Guid, *const Variant) -> HRESULT,
    set_prop_server: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, *const u8, u32, *const Guid, i32, *mut c_void, i32) -> HRESULT,
    clear_props: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, *const u8, u32, *const Guid, i32) -> HRESULT,
    set_hwnd_prop: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, HWND, u32, u32, *const Guid, *const Variant) -> HRESULT,
    set_hwnd_prop_str: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, HWND, u32, u32, *const Guid, *const u16) -> HRESULT,
    set_hwnd_prop_server: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, HWND, u32, u32, *const Guid, i32, *mut c_void, i32) -> HRESULT,
    clear_hwnd_props: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, HWND, u32, u32, *const Guid, i32) -> HRESULT,
    compose_hwnd_identity_string: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, HWND, u32, u32, *mut *mut u8, *mut u32) -> HRESULT,
    decompose_hwnd_identity_string: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, *const u8, u32, *mut HWND, *mut u32, *mut u32) -> HRESULT,
    set_hmenu_prop: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, HANDLE, u32, *const Guid, *const Variant) -> HRESULT,
    set_hmenu_prop_str: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, HANDLE, u32, *const Guid, *const u16) -> HRESULT,
    set_hmenu_prop_server: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, HANDLE, u32, *const Guid, i32, *mut c_void, i32) -> HRESULT,
    clear_hmenu_props: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, HANDLE, u32, *const Guid, i32) -> HRESULT,
    compose_hmenu_identity_string: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, HANDLE, u32, *mut *mut u8, *mut u32) -> HRESULT,
    decompose_hmenu_identity_string: unsafe extern "win64" fn(*mut ComObj<AccPropServices>, *const u8, u32, *mut HANDLE, *mut u32) -> HRESULT,
}

unsafe extern "win64" fn aps_qi(
    this: *mut ComObj<AccPropServices>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IACC_PROP_SERVICES])
}

unsafe extern "win64" fn aps_release(this: *mut ComObj<AccPropServices>) -> u32 {
    ComObj::release(this)
}

unsafe extern "win64" fn aps_set_prop_value(
    this: *mut ComObj<AccPropServices>,
    id_str: *const u8,
    id_len: u32,
    prop: *const Guid,
    var: *const Variant,
) -> HRESULT {
    if id_str.is_null() || id_len == 0 || prop.is_null() || var.is_null() {
        return E_INVALIDARG;
    }
    let key = std::slice::from_raw_parts(id_str, id_len as usize).to_vec();
    let g = std::ptr::read_unaligned(prop);
    let v = std::ptr::read_unaligned(var);
    (*this).inner.props.lock().unwrap_or_else(|e| e.into_inner()).insert((key, g), v);
    S_OK
}

unsafe extern "win64" fn aps_set_prop_server(
    _this: *mut ComObj<AccPropServices>,
    _id: *const u8,
    _len: u32,
    _props: *const Guid,
    _cprops: i32,
    _srv: *mut c_void,
    _scope: i32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn aps_clear_props(
    this: *mut ComObj<AccPropServices>,
    id_str: *const u8,
    id_len: u32,
    props: *const Guid,
    cprops: i32,
) -> HRESULT {
    if id_str.is_null() || id_len == 0 || props.is_null() || cprops < 0 {
        return E_INVALIDARG;
    }
    let key = std::slice::from_raw_parts(id_str, id_len as usize).to_vec();
    let mut map = (*this).inner.props.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..(cprops as usize) {
        let g = std::ptr::read_unaligned(props.add(i));
        map.remove(&(key.clone(), g));
    }
    S_OK
}

/// Consistent 16-byte HWND identity encoding `[0u32, hwnd as u32, obj_id, child_id]`.
fn encode_hwnd_identity(hwnd: HWND, obj_id: u32, child_id: u32) -> [u8; 16] {
    let mut id = [0u8; 16];
    id[0..4].copy_from_slice(&0u32.to_le_bytes()); // marker 0 = HWND
    id[4..8].copy_from_slice(&(hwnd as usize as u32).to_le_bytes());
    id[8..12].copy_from_slice(&obj_id.to_le_bytes());
    id[12..16].copy_from_slice(&child_id.to_le_bytes());
    id
}

fn decode_hwnd_identity(bytes: &[u8]) -> Option<(HWND, u32, u32)> {
    if bytes.len() != 16 {
        return None;
    }
    if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != 0 {
        return None;
    }
    let hwnd = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize as HWND;
    let obj_id = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let child_id = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
    Some((hwnd, obj_id, child_id))
}

unsafe extern "win64" fn aps_set_hwnd_prop(
    this: *mut ComObj<AccPropServices>,
    hwnd: HWND,
    obj_id: u32,
    child_id: u32,
    prop: *const Guid,
    var: *const Variant,
) -> HRESULT {
    let id = encode_hwnd_identity(hwnd, obj_id, child_id);
    aps_set_prop_value(this, id.as_ptr(), id.len() as u32, prop, var)
}

unsafe extern "win64" fn aps_set_hwnd_prop_str(
    _this: *mut ComObj<AccPropServices>,
    _hwnd: HWND,
    _obj_id: u32,
    _child_id: u32,
    _prop: *const Guid,
    _s: *const u16,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn aps_set_hwnd_prop_server(
    _this: *mut ComObj<AccPropServices>,
    _hwnd: HWND,
    _obj_id: u32,
    _child_id: u32,
    _props: *const Guid,
    _cprops: i32,
    _srv: *mut c_void,
    _scope: i32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn aps_clear_hwnd_props(
    this: *mut ComObj<AccPropServices>,
    hwnd: HWND,
    obj_id: u32,
    child_id: u32,
    props: *const Guid,
    cprops: i32,
) -> HRESULT {
    let id = encode_hwnd_identity(hwnd, obj_id, child_id);
    aps_clear_props(this, id.as_ptr(), id.len() as u32, props, cprops)
}

unsafe extern "win64" fn aps_compose_hwnd_id(
    _this: *mut ComObj<AccPropServices>,
    hwnd: HWND,
    obj_id: u32,
    child_id: u32,
    pp_id: *mut *mut u8,
    p_len: *mut u32,
) -> HRESULT {
    if pp_id.is_null() || p_len.is_null() {
        return E_INVALIDARG;
    }
    let buf = crate::misc::ole32::CoTaskMemAlloc(16) as *mut u8;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    let id = encode_hwnd_identity(hwnd, obj_id, child_id);
    std::ptr::copy_nonoverlapping(id.as_ptr(), buf, id.len());
    std::ptr::write_unaligned(pp_id, buf);
    std::ptr::write_unaligned(p_len, id.len() as u32);
    S_OK
}

unsafe extern "win64" fn aps_decompose_hwnd_id(
    _this: *mut ComObj<AccPropServices>,
    id_str: *const u8,
    id_len: u32,
    phwnd: *mut HWND,
    pobj: *mut u32,
    pchild: *mut u32,
) -> HRESULT {
    if id_str.is_null() || id_len != 16 || phwnd.is_null() || pobj.is_null() || pchild.is_null() {
        return E_INVALIDARG;
    }
    let s = std::slice::from_raw_parts(id_str, 16);
    let Some((h, o, c)) = decode_hwnd_identity(s) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(phwnd, h);
    std::ptr::write_unaligned(pobj, o);
    std::ptr::write_unaligned(pchild, c);
    S_OK
}

unsafe extern "win64" fn aps_set_hmenu_prop(
    _this: *mut ComObj<AccPropServices>,
    _hmenu: HANDLE,
    _child: u32,
    _prop: *const Guid,
    _var: *const Variant,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn aps_set_hmenu_prop_str(
    _this: *mut ComObj<AccPropServices>,
    _hmenu: HANDLE,
    _child: u32,
    _prop: *const Guid,
    _s: *const u16,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn aps_set_hmenu_prop_server(
    _this: *mut ComObj<AccPropServices>,
    _hmenu: HANDLE,
    _child: u32,
    _props: *const Guid,
    _cprops: i32,
    _srv: *mut c_void,
    _scope: i32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn aps_clear_hmenu_props(
    _this: *mut ComObj<AccPropServices>,
    _hmenu: HANDLE,
    _child: u32,
    _props: *const Guid,
    _cprops: i32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn aps_compose_hmenu_id(
    _this: *mut ComObj<AccPropServices>,
    hmenu: HANDLE,
    child_id: u32,
    pp_id: *mut *mut u8,
    p_len: *mut u32,
) -> HRESULT {
    if pp_id.is_null() || p_len.is_null() {
        return E_INVALIDARG;
    }
    let buf = crate::misc::ole32::CoTaskMemAlloc(12) as *mut u8;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut id = [0u8; 12];
    id[0..4].copy_from_slice(&1u32.to_le_bytes()); // marker 1 = HMENU
    id[4..8].copy_from_slice(&(hmenu as usize as u32).to_le_bytes());
    id[8..12].copy_from_slice(&child_id.to_le_bytes());
    std::ptr::copy_nonoverlapping(id.as_ptr(), buf, 12);
    std::ptr::write_unaligned(pp_id, buf);
    std::ptr::write_unaligned(p_len, 12);
    S_OK
}

unsafe extern "win64" fn aps_decompose_hmenu_id(
    _this: *mut ComObj<AccPropServices>,
    id_str: *const u8,
    id_len: u32,
    phmenu: *mut HANDLE,
    pchild: *mut u32,
) -> HRESULT {
    if id_str.is_null() || id_len != 12 || phmenu.is_null() || pchild.is_null() {
        return E_INVALIDARG;
    }
    let s = std::slice::from_raw_parts(id_str, 12);
    if u32::from_le_bytes(s[0..4].try_into().unwrap()) != 1 {
        return E_INVALIDARG;
    }
    let h = u32::from_le_bytes(s[4..8].try_into().unwrap()) as usize as HANDLE;
    let c = u32::from_le_bytes(s[8..12].try_into().unwrap());
    std::ptr::write_unaligned(phmenu, h);
    std::ptr::write_unaligned(pchild, c);
    S_OK
}

static APS_VTBL: AccPropServicesVtbl = AccPropServicesVtbl {
    query_interface: aps_qi,
    add_ref: com_add_ref::<AccPropServices>,
    release: aps_release,
    set_prop_value: aps_set_prop_value,
    set_prop_server: aps_set_prop_server,
    clear_props: aps_clear_props,
    set_hwnd_prop: aps_set_hwnd_prop,
    set_hwnd_prop_str: aps_set_hwnd_prop_str,
    set_hwnd_prop_server: aps_set_hwnd_prop_server,
    clear_hwnd_props: aps_clear_hwnd_props,
    compose_hwnd_identity_string: aps_compose_hwnd_id,
    decompose_hwnd_identity_string: aps_decompose_hwnd_id,
    set_hmenu_prop: aps_set_hmenu_prop,
    set_hmenu_prop_str: aps_set_hmenu_prop_str,
    set_hmenu_prop_server: aps_set_hmenu_prop_server,
    clear_hmenu_props: aps_clear_hmenu_props,
    compose_hmenu_identity_string: aps_compose_hmenu_id,
    decompose_hmenu_identity_string: aps_decompose_hmenu_id,
};

/// `pub(crate)` factory for `CLSID_CAccPropServices` (`{b5f8350b-0548-48b1-a6ee-88bd00b4a5e7}`).
pub(crate) unsafe fn create_acc_prop_services(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    register_vtbl_struct(&APS_VTBL);
    let obj = ComObj::new(&APS_VTBL as *const AccPropServicesVtbl as *const usize, AccPropServices {
        props: Mutex::new(HashMap::new()),
    });
    let hr = aps_qi(obj, riid, ppv);
    aps_release(obj);
    hr
}

#[repr(C)]
struct ClassFactoryVtbl {
    qi: unsafe extern "win64" fn(*mut ComObj<()>, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut ComObj<()>) -> u32,
    release: unsafe extern "win64" fn(*mut ComObj<()>) -> u32,
    create_instance: unsafe extern "win64" fn(*mut ComObj<()>, *mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    lock_server: unsafe extern "win64" fn(*mut ComObj<()>, BOOL) -> HRESULT,
}

unsafe extern "win64" fn cf_qi(this: *mut ComObj<()>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn cf_release(this: *mut ComObj<()>) -> u32 {
    ComObj::release(this)
}
unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<()>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !outer.is_null() {
        write_null_out(ppv);
        return CLASS_E_NOAGGREGATION;
    }
    create_acc_prop_services(riid, ppv)
}
unsafe extern "win64" fn cf_lock_server(_this: *mut ComObj<()>, _lock: BOOL) -> HRESULT {
    S_OK
}

static APS_CF_VTBL: ClassFactoryVtbl = ClassFactoryVtbl {
    qi: cf_qi,
    add_ref: com_add_ref::<()>,
    release: cf_release,
    create_instance: cf_create_instance,
    lock_server: cf_lock_server,
};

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
    if clsid == CLSID_CACC_PROP_SERVICES {
        register_vtbl_struct(&APS_CF_VTBL);
        let cf = ComObj::new(&APS_CF_VTBL as *const ClassFactoryVtbl as *const usize, ());
        let hr = cf_qi(cf, riid, ppv);
        cf_release(cf);
        hr
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

static IID_IACCESSIBLE_DATA: Guid = IID_IACCESSIBLE;
static IID_IACCESSIBLE_HANDLER_DATA: Guid = IID_IACCESSIBLE_HANDLER;
static LIBID_ACCESSIBILITY_DATA: Guid = LIBID_ACCESSIBILITY;

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "IID_IAccessible", ptr: Ptr(&IID_IACCESSIBLE_DATA as *const Guid as *const ()) },
    Export { name: "IID_IAccessibleHandler", ptr: Ptr(&IID_IACCESSIBLE_HANDLER_DATA as *const Guid as *const ()) },
    Export { name: "LIBID_Accessibility", ptr: Ptr(&LIBID_ACCESSIBILITY_DATA as *const Guid as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_and_state_text_tables() {
        unsafe {
            assert_eq!(GetRoleTextA(ROLE_SYSTEM_WINDOW as u32, std::ptr::null_mut(), 0), 6);
            let mut buf_a = [0u8; 32];
            assert_eq!(GetRoleTextA(ROLE_SYSTEM_WINDOW as u32, buf_a.as_mut_ptr(), 32), 6);
            assert_eq!(&buf_a[..6], b"window");
            assert_eq!(GetRoleTextA(999, buf_a.as_mut_ptr(), 32), 0);

            let mut buf_w = [0u16; 32];
            assert_eq!(GetRoleTextW(43, buf_w.as_mut_ptr(), 32), 11);
            assert_eq!(String::from_utf16_lossy(&buf_w[..11]), "push button");

            assert_eq!(GetStateTextA(0, buf_a.as_mut_ptr(), 32), 6);
            assert_eq!(&buf_a[..6], b"normal");
            assert_eq!(GetStateTextW(STATE_SYSTEM_UNAVAILABLE, buf_w.as_mut_ptr(), 32), 11);
            assert_eq!(String::from_utf16_lossy(&buf_w[..11]), "unavailable");
            assert_eq!(GetStateTextW(0x8000_0000, buf_w.as_mut_ptr(), 32), 0);

            let (mut ver, mut bld) = (0u32, 99u32);
            GetOleaccVersionInfo(&mut ver, &mut bld);
            assert_eq!(ver, 7u32 << 16);
            assert_eq!(bld, 0);
        }
    }

    #[test]
    fn std_accessible_lresult_window_and_acc_prop_services() {
        unsafe {
            let fake_hwnd = 0x1234usize as HWND;
            let mut acc: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStdAccessibleObject(fake_hwnd, OBJID_CLIENT, &IID_IACCESSIBLE, &mut acc), S_OK);
            assert!(!acc.is_null());

            // WindowFromAccessibleObject recovers the HWND via IOleWindow::GetWindow.
            let mut got_hwnd: HWND = std::ptr::null_mut();
            assert_eq!(WindowFromAccessibleObject(acc, &mut got_hwnd), S_OK);
            assert_eq!(got_hwnd, fake_hwnd);

            // Role is ROLE_SYSTEM_CLIENT (10).
            let self_var = Variant::i4(CHILDID_SELF);
            let mut role_var = Variant::empty();
            let hr = com_call_slot(
                acc,
                13, // get_accRole
                (&self_var as *const Variant) as u64,
                (&mut role_var as *mut Variant) as u64,
                0,
            );
            assert_eq!(hr, S_OK);
            assert_eq!(role_var.as_i4(), Some(ROLE_SYSTEM_CLIENT));

            // AccessibleChildren returns 0 children cleanly.
            let mut children = [Variant::empty(); 2];
            let mut obtained = -1i32;
            assert_eq!(AccessibleChildren(acc, 0, 2, children.as_mut_ptr(), &mut obtained), S_FALSE);
            assert_eq!(obtained, 0);

            // LresultFromObject -> ObjectFromLresult round-trip (one-shot).
            let tok = LresultFromObject(&IID_IACCESSIBLE, 0, acc);
            assert!(tok > 0);
            let mut acc2: *mut c_void = std::ptr::null_mut();
            assert_eq!(ObjectFromLresult(tok, &IID_IACCESSIBLE, 0, &mut acc2), S_OK);
            assert_eq!(acc2, acc);
            assert_eq!(ObjectFromLresult(tok, &IID_IACCESSIBLE, 0, &mut acc2), E_FAIL);
            com_call_release(acc2);
            com_call_release(acc);

            // DllGetClassObject for CLSID_CAccPropServices + compose/decompose HWND identity string.
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_CACC_PROP_SERVICES, &IID_IClassFactory, &mut cf), S_OK);
            let mut aps: *mut c_void = std::ptr::null_mut();
            let chr = com_call_slot(
                cf,
                3,
                0,
                (&IID_IACC_PROP_SERVICES as *const Guid) as u64,
                (&mut aps as *mut *mut c_void) as u64,
            );
            assert_eq!(chr, S_OK);
            let mut id_ptr: *mut u8 = std::ptr::null_mut();
            let mut id_len = 0u32;
            let vtbl = std::ptr::read_unaligned(aps as *const *const usize);
            let cmphr = crate::call_guest8(
                std::ptr::read_unaligned(vtbl.add(10)), // ComposeHwndIdentityString
                aps as u64,
                0x2222u64,
                OBJID_CLIENT as u32 as u64,
                0,
                (&mut id_ptr as *mut *mut u8) as u64,
                (&mut id_len as *mut u32) as u64,
                0,
                0,
            ) as HRESULT;
            assert_eq!(cmphr, S_OK);
            assert_eq!(id_len, 16);
            let (mut dh, mut dobj, mut dchild) = (std::ptr::null_mut(), 0u32, 0u32);
            let dhr = crate::call_guest8(
                std::ptr::read_unaligned(vtbl.add(11)), // DecomposeHwndIdentityString
                aps as u64,
                id_ptr as u64,
                id_len as u64,
                (&mut dh as *mut HWND) as u64,
                (&mut dobj as *mut u32) as u64,
                (&mut dchild as *mut u32) as u64,
                0,
                0,
            ) as HRESULT;
            assert_eq!(dhr, S_OK);
            assert_eq!(dh as usize, 0x2222);
            assert_eq!(dobj, OBJID_CLIENT as u32);
            crate::misc::ole32::CoTaskMemFree(id_ptr.cast());
            com_call_release(aps);
            com_call_release(cf);

            assert!(crate::lookup("oleacc.dll", "AccessibleObjectFromWindow").is_some());
            assert!(crate::lookup("oleacc.dll", "IID_IAccessible").is_some());
        }
    }

    #[test]
    fn acc_prop_services_hwnd_identity_round_trip_and_prop_consistency() {
        unsafe {
            let mut aps_raw: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_acc_prop_services(&IID_IACC_PROP_SERVICES, &mut aps_raw), S_OK);
            let aps = aps_raw as *mut ComObj<AccPropServices>;

            let hwnd = 0x1234_5678usize as HWND;
            let obj_id = OBJID_CLIENT as u32;
            let child_id = 7u32;
            let prop_guid = guid("c3c13d6c-34a0-4f7c-8e89-1f2e3a4b5c6d");
            let val = Variant::i4(42);

            // ComposeHwndIdentityString produces `[0u32, hwnd as u32, obj_id, child_id]`.
            let mut id_ptr: *mut u8 = std::ptr::null_mut();
            let mut id_len = 0u32;
            assert_eq!(aps_compose_hwnd_id(aps, hwnd, obj_id, child_id, &mut id_ptr, &mut id_len), S_OK);
            assert_eq!(id_len, 16);
            let composed = std::slice::from_raw_parts(id_ptr, 16).to_vec();
            assert_eq!(&composed[0..4], &0u32.to_le_bytes());
            assert_eq!(&composed[4..8], &0x1234_5678u32.to_le_bytes());
            assert_eq!(&composed[8..12], &obj_id.to_le_bytes());
            assert_eq!(&composed[12..16], &child_id.to_le_bytes());
            assert_eq!(composed.as_slice(), &encode_hwnd_identity(hwnd, obj_id, child_id));

            // DecomposeHwndIdentityString round-trips the composed identity string.
            let (mut out_hwnd, mut out_obj, mut out_child) = (std::ptr::null_mut(), 0u32, 0u32);
            assert_eq!(
                aps_decompose_hwnd_id(aps, id_ptr, id_len, &mut out_hwnd, &mut out_obj, &mut out_child),
                S_OK
            );
            assert_eq!(out_hwnd, hwnd);
            assert_eq!(out_obj, obj_id);
            assert_eq!(out_child, child_id);

            // SetHwndProp stores under the exact composed key, so ClearProps removes it.
            assert_eq!(aps_set_hwnd_prop(aps, hwnd, obj_id, child_id, &prop_guid, &val), S_OK);
            {
                let map = (*aps).inner.props.lock().unwrap();
                assert_eq!(map.get(&(composed.clone(), prop_guid)).and_then(|v| v.as_i4()), Some(42));
            }
            assert_eq!(aps_clear_props(aps, id_ptr, id_len, &prop_guid, 1), S_OK);
            assert!((*aps).inner.props.lock().unwrap().is_empty());

            // Conversely, SetPropValue with composed identity is cleared by ClearHwndProps.
            assert_eq!(aps_set_prop_value(aps, id_ptr, id_len, &prop_guid, &val), S_OK);
            assert_eq!((*aps).inner.props.lock().unwrap().len(), 1);
            assert_eq!(aps_clear_hwnd_props(aps, hwnd, obj_id, child_id, &prop_guid, 1), S_OK);
            assert!((*aps).inner.props.lock().unwrap().is_empty());

            // Non-HWND marker or bad length fails decomposition with E_INVALIDARG.
            let mut bad_marker = encode_hwnd_identity(hwnd, obj_id, child_id);
            bad_marker[0] = 1;
            assert_eq!(
                aps_decompose_hwnd_id(aps, bad_marker.as_ptr(), 16, &mut out_hwnd, &mut out_obj, &mut out_child),
                E_INVALIDARG
            );
            assert_eq!(
                aps_decompose_hwnd_id(aps, id_ptr, 12, &mut out_hwnd, &mut out_obj, &mut out_child),
                E_INVALIDARG
            );

            crate::misc::ole32::CoTaskMemFree(id_ptr.cast());
            aps_release(aps);
        }
    }
}
