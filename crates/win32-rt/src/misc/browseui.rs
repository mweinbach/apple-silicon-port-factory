// Ported from Wine 11.23 dlls/browseui/ (LGPL-2.1-or-later)
//! `browseui.dll`: Shell Browser UI COM components.
//!
//! Implements:
//! - `CLSID_AutoComplete`: `IAutoComplete`, `IAutoComplete2`, `IAutoCompleteDropDown`.
//! - `CLSID_ProgressDialog`: `IProgressDialog`, `IOleWindow` with full progress/line/timer/cancel state.
//! - `CLSID_ACLMulti`: `IEnumString`, `IACList`, `IObjMgr` multi-source autocomplete enumerator.
//! - `CLSID_ACListISF`: `IEnumString`, `IACList`, `IACList2` filesystem autocomplete list.
//! - `CLSID_CompCatCacheDaemon`: `IRunnableTask` component category cache daemon.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
    guid, qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid,
    IID_IClassFactory, IID_IUnknown,
};
use crate::kernel32::time::GetTickCount64;
use crate::misc::ole32::CoTaskMemAlloc;
use crate::strings;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

struct RetainedCom(usize);

impl Drop for RetainedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                com_call_release(self.0 as *mut c_void);
            }
        }
    }
}

impl RetainedCom {
    fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants, CLSIDs, IIDs
// ---------------------------------------------------------------------------

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

pub const CLSID_AutoComplete: Guid = guid("00bb2763-6a77-11d0-a535-00c04fd7d062");
pub const CLSID_ACLMulti: Guid = guid("00bb2765-6a77-11d0-a535-00c04fd7d062");
pub const CLSID_ACListISF: Guid = guid("03c036f1-a186-11d0-824a-00aa005b4383");
pub const CLSID_ProgressDialog: Guid = guid("f8383852-fcd3-11d1-a6b9-006097df5bd4");
pub const CLSID_CompCatCacheDaemon: Guid = guid("8c7461ef-2b13-11d2-be35-3078302c2030");

pub const IID_IAutoComplete: Guid = guid("00bb2762-6a77-11d0-a535-00c04fd7d062");
pub const IID_IAutoComplete2: Guid = guid("eac04bc0-3791-11d2-bb95-0060977b464c");
pub const IID_IAutoCompleteDropDown: Guid = guid("3cd141f4-3c6a-11d2-bcaa-00c04fd929db");
pub const IID_IProgressDialog: Guid = guid("ebbc7c04-315e-11d2-b62f-006097df5bd4");
pub const IID_IACList: Guid = guid("77a130b0-94fd-11d0-a544-00c04fd7d062");
pub const IID_IACList2: Guid = guid("470141a0-5186-11d2-bbb6-0060977b464c");
pub const IID_IObjMgr: Guid = guid("00bb2761-6a77-11d0-a535-00c04fd7d062");
pub const IID_IRunnableTask: Guid = guid("85788d00-6807-11d0-b810-00c04fd706ec");

const IID_IEnumString: Guid = guid("00000101-0000-0000-c000-000000000046");
const IID_IOleWindow: Guid = guid("00000114-0000-0000-c000-000000000046");

// IAutoComplete2 options
const ACO_AUTOSUGGEST: u32 = 0x01;

// IProgressDialog flags / timer actions
const PROGDLG_AUTOTIME: u32 = 0x0000_0002;
const PDTIMER_RESET: u32 = 0x0000_0001;
const PDTIMER_PAUSE: u32 = 0x0000_0002;
const PDTIMER_RESUME: u32 = 0x0000_0003;

// IRunnableTask states
const IRTIR_TASK_NOT_RUNNING: u32 = 0;
const IRTIR_TASK_RUNNING: u32 = 1;
const IRTIR_TASK_SUSPENDED: u32 = 2;
const IRTIR_TASK_FINISHED: u32 = 4;

static MODULE_REFS: AtomicU32 = AtomicU32::new(0);

fn lock_module() {
    MODULE_REFS.fetch_add(1, Ordering::AcqRel);
}

fn unlock_module() {
    let _ = MODULE_REFS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
        Some(v.saturating_sub(1))
    });
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DLLVERSIONINFO {
    cb_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
}

const _: () = assert!(std::mem::size_of::<DLLVERSIONINFO>() == 20);

unsafe fn alloc_co_wide(s: &str) -> LPWSTR {
    let wide = strings::to_wide_z(s);
    let byte_len = wide.len() * 2;
    let mem = CoTaskMemAlloc(byte_len) as *mut u8;
    if mem.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, mem, byte_len);
    mem as LPWSTR
}

// ---------------------------------------------------------------------------
// IAutoComplete / IAutoComplete2 / IAutoCompleteDropDown (CLSID_AutoComplete)
// ---------------------------------------------------------------------------

struct AutoCompleteState {
    hwnd_edit: usize,
    enum_string: Option<Arc<RetainedCom>>,
    ac_list: Option<Arc<RetainedCom>>,
    reg_key_path: Option<String>,
    quick_complete: Option<String>,
    enabled: bool,
    options: u32,
    dropdown_visible: bool,
    selected_text: Option<String>,
}

#[repr(C)]
struct AutoCompleteObj {
    vtbl_ac2: *const usize,
    vtbl_dropdown: *const usize,
    refs: AtomicU32,
    state: Mutex<AutoCompleteState>,
}

static AC2_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static ACDD_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

impl AutoCompleteObj {
    unsafe fn from_dd(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_dropdown);
        (iface as *mut u8).sub(off) as *mut Self
    }

    unsafe fn dd_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_dropdown);
        (this as *mut u8).add(off) as *mut c_void
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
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
        if iid == IID_IUnknown || iid == IID_IAutoComplete || iid == IID_IAutoComplete2 {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IAutoCompleteDropDown {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::dd_iface(this));
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            let released = {
                let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
                (st.enum_string.take(), st.ac_list.take())
            };
            drop(released);
            drop(Box::from_raw(this));
            unlock_module();
            0
        } else {
            prev - 1
        }
    }
}

unsafe extern "win64" fn ac_qi(
    this: *mut AutoCompleteObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AutoCompleteObj::qi_impl(this, riid, ppv)
}
unsafe extern "win64" fn ac_add_ref(this: *mut AutoCompleteObj) -> u32 {
    AutoCompleteObj::add_ref_impl(this)
}
unsafe extern "win64" fn ac_release(this: *mut AutoCompleteObj) -> u32 {
    AutoCompleteObj::release_impl(this)
}

unsafe extern "win64" fn ac_init(
    this: *mut AutoCompleteObj,
    hwnd_edit: HWND,
    punk_acl: *mut c_void,
    pwsz_reg_key_path: LPCWSTR,
    pwsz_quick_complete: LPCWSTR,
) -> HRESULT {
    if this.is_null() || hwnd_edit.is_null() || punk_acl.is_null() {
        return E_INVALIDARG;
    }
    let mut new_enum: *mut c_void = std::ptr::null_mut();
    let qi_hr = com_call_qi(punk_acl, &IID_IEnumString, &mut new_enum);
    if qi_hr < 0 || new_enum.is_null() {
        return E_NOINTERFACE;
    }
    let mut new_acl: *mut c_void = std::ptr::null_mut();
    let _ = com_call_qi(punk_acl, &IID_IACList, &mut new_acl);
    let new_enum_arc = Some(Arc::new(RetainedCom(new_enum as usize)));
    let new_acl_arc = (!new_acl.is_null()).then(|| Arc::new(RetainedCom(new_acl as usize)));

    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.hwnd_edit = hwnd_edit as usize;
        st.reg_key_path = strings::from_wide_opt(pwsz_reg_key_path);
        st.quick_complete = strings::from_wide_opt(pwsz_quick_complete);
        let oe = std::mem::replace(&mut st.enum_string, new_enum_arc);
        let oa = std::mem::replace(&mut st.ac_list, new_acl_arc);
        (oe, oa)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn ac_enable(this: *mut AutoCompleteObj, f_enable: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).enabled = f_enable != FALSE;
    S_OK
}

unsafe extern "win64" fn ac_set_options(this: *mut AutoCompleteObj, dw_flag: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).options = dw_flag;
    S_OK
}

unsafe extern "win64" fn ac_get_options(this: *mut AutoCompleteObj, pdw_flag: *mut u32) -> HRESULT {
    if pdw_flag.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let opts = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).options;
    std::ptr::write_unaligned(pdw_flag, opts);
    S_OK
}

unsafe extern "win64" fn acdd_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AutoCompleteObj::qi_impl(AutoCompleteObj::from_dd(iface), riid, ppv)
}
unsafe extern "win64" fn acdd_add_ref(iface: *mut c_void) -> u32 {
    AutoCompleteObj::add_ref_impl(AutoCompleteObj::from_dd(iface))
}
unsafe extern "win64" fn acdd_release(iface: *mut c_void) -> u32 {
    AutoCompleteObj::release_impl(AutoCompleteObj::from_dd(iface))
}
unsafe extern "win64" fn acdd_get_status(
    iface: *mut c_void,
    pdw_flags: *mut u32,
    ppwsz_string: *mut LPWSTR,
) -> HRESULT {
    let this = AutoCompleteObj::from_dd(iface);
    let (visible, selected) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.dropdown_visible, st.selected_text.clone())
    };
    if !pdw_flags.is_null() {
        std::ptr::write_unaligned(pdw_flags, if visible { 1 } else { 0 });
    }
    if !ppwsz_string.is_null() {
        let ptr = match selected {
            Some(ref s) => alloc_co_wide(s),
            None => std::ptr::null_mut(),
        };
        std::ptr::write_unaligned(ppwsz_string, ptr);
    }
    S_OK
}
unsafe extern "win64" fn acdd_reset_enumerator(iface: *mut c_void) -> HRESULT {
    let this = AutoCompleteObj::from_dd(iface);
    let en = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).enum_string.clone();
    if let Some(arc) = en {
        return com_call_slot_raw(arc.ptr(), 5, &[]).unwrap_or(S_OK as u64) as HRESULT;
    }
    S_OK
}

fn ac2_vtbl() -> *const usize {
    register_vtable_once(&AC2_VTBL, || {
        [
            ac_qi as *const () as usize,
            ac_add_ref as *const () as usize,
            ac_release as *const () as usize,
            ac_init as *const () as usize,
            ac_enable as *const () as usize,
            ac_set_options as *const () as usize,
            ac_get_options as *const () as usize,
        ]
    })
}

fn acdd_vtbl() -> *const usize {
    register_vtable_once(&ACDD_VTBL, || {
        [
            acdd_qi as *const () as usize,
            acdd_add_ref as *const () as usize,
            acdd_release as *const () as usize,
            acdd_get_status as *const () as usize,
            acdd_reset_enumerator as *const () as usize,
        ]
    })
}

unsafe fn create_autocomplete(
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
    lock_module();
    let obj = Box::into_raw(Box::new(AutoCompleteObj {
        vtbl_ac2: ac2_vtbl(),
        vtbl_dropdown: acdd_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AutoCompleteState {
            hwnd_edit: 0,
            enum_string: None,
            ac_list: None,
            reg_key_path: None,
            quick_complete: None,
            enabled: true,
            options: ACO_AUTOSUGGEST,
            dropdown_visible: false,
            selected_text: None,
        }),
    }));
    let hr = AutoCompleteObj::qi_impl(obj, riid, ppv);
    AutoCompleteObj::release_impl(obj);
    hr
}

// ---------------------------------------------------------------------------
// IProgressDialog + IOleWindow (CLSID_ProgressDialog)
// ---------------------------------------------------------------------------

struct ProgressDialogState {
    running: bool,
    hwnd: usize,
    hwnd_parent: usize,
    flags: u32,
    title: String,
    lines: [String; 3],
    cancel_msg: String,
    cancelled: bool,
    completed: u64,
    total: u64,
    start_time_ms: u64,
    paused_at_ms: Option<u64>,
    paused_accum_ms: u64,
}

#[repr(C)]
struct ProgressDialogObj {
    vtbl_pd: *const usize,
    vtbl_ow: *const usize,
    refs: AtomicU32,
    state: Mutex<ProgressDialogState>,
}

static PD_VTBL: OnceLock<[usize; 13]> = OnceLock::new();
static PD_OW_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

impl ProgressDialogObj {
    unsafe fn from_ow(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_ow);
        (iface as *mut u8).sub(off) as *mut Self
    }

    unsafe fn ow_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_ow);
        (this as *mut u8).add(off) as *mut c_void
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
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
        if iid == IID_IUnknown || iid == IID_IProgressDialog {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IOleWindow {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::ow_iface(this));
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            unlock_module();
            0
        } else {
            prev - 1
        }
    }
}

unsafe extern "win64" fn pd_qi(
    this: *mut ProgressDialogObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ProgressDialogObj::qi_impl(this, riid, ppv)
}
unsafe extern "win64" fn pd_add_ref(this: *mut ProgressDialogObj) -> u32 {
    ProgressDialogObj::add_ref_impl(this)
}
unsafe extern "win64" fn pd_release(this: *mut ProgressDialogObj) -> u32 {
    ProgressDialogObj::release_impl(this)
}

unsafe extern "win64" fn pd_start(
    this: *mut ProgressDialogObj,
    hwnd_parent: HWND,
    _punk_enable_modeless: *mut c_void,
    dw_flags: u32,
    _reserved: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let now = GetTickCount64();
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.running {
        return S_OK;
    }
    st.running = true;
    st.hwnd_parent = hwnd_parent as usize;
    st.hwnd = this as usize;
    st.flags = dw_flags;
    st.cancelled = false;
    st.start_time_ms = now;
    st.paused_at_ms = None;
    st.paused_accum_ms = 0;
    S_OK
}

unsafe extern "win64" fn pd_stop(this: *mut ProgressDialogObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.running = false;
    st.hwnd = 0;
    S_OK
}

unsafe extern "win64" fn pd_set_title(this: *mut ProgressDialogObj, pwz_title: LPCWSTR) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).title =
        strings::from_wide_opt(pwz_title).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn pd_set_animation(
    _this: *mut ProgressDialogObj,
    _h_instance: HINSTANCE,
    _id_animation: u32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn pd_has_user_cancelled(this: *mut ProgressDialogObj) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if (*this).state.lock().unwrap_or_else(|e| e.into_inner()).cancelled {
        TRUE
    } else {
        FALSE
    }
}

unsafe extern "win64" fn pd_set_progress64(
    this: *mut ProgressDialogObj,
    completed: u64,
    total: u64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let now = GetTickCount64();
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.completed = completed;
    st.total = total;
    if (st.flags & PROGDLG_AUTOTIME) != 0 && st.start_time_ms != 0 && completed > 0 && total >= completed {
        let elapsed = now.saturating_sub(st.start_time_ms).saturating_sub(st.paused_accum_ms);
        let rem_ms = (elapsed as u128 * (total - completed) as u128) / (completed as u128);
        let rem_secs = (rem_ms / 1000) as u64;
        st.lines[2] = if rem_secs >= 60 {
            format!("About {} minutes remaining", rem_secs / 60)
        } else {
            format!("About {rem_secs} seconds remaining")
        };
    }
    S_OK
}

unsafe extern "win64" fn pd_set_progress(
    this: *mut ProgressDialogObj,
    completed: u32,
    total: u32,
) -> HRESULT {
    pd_set_progress64(this, completed as u64, total as u64)
}

unsafe extern "win64" fn pd_set_line(
    this: *mut ProgressDialogObj,
    dw_line_num: u32,
    pwz_string: LPCWSTR,
    _f_compact_path: BOOL,
    _reserved: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    // Windows / Wine behavior: 1-based line number; out-of-range maps to line 0.
    let idx = dw_line_num.wrapping_sub(1);
    let slot = if idx < 3 { idx as usize } else { 0 };
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).lines[slot] =
        strings::from_wide_opt(pwz_string).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn pd_set_cancel_msg(
    this: *mut ProgressDialogObj,
    pwz_cancel_msg: LPCWSTR,
    _reserved: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).cancel_msg =
        strings::from_wide_opt(pwz_cancel_msg).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn pd_timer(
    this: *mut ProgressDialogObj,
    dw_timer_action: u32,
    _reserved: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let now = GetTickCount64();
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    match dw_timer_action {
        PDTIMER_RESET => {
            st.start_time_ms = now;
            st.paused_at_ms = None;
            st.paused_accum_ms = 0;
        }
        PDTIMER_PAUSE => {
            if st.paused_at_ms.is_none() {
                st.paused_at_ms = Some(now);
            }
        }
        PDTIMER_RESUME => {
            if let Some(p) = st.paused_at_ms.take() {
                st.paused_accum_ms = st.paused_accum_ms.saturating_add(now.saturating_sub(p));
            }
        }
        _ => {}
    }
    S_OK
}

unsafe extern "win64" fn pd_ow_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ProgressDialogObj::qi_impl(ProgressDialogObj::from_ow(iface), riid, ppv)
}
unsafe extern "win64" fn pd_ow_add_ref(iface: *mut c_void) -> u32 {
    ProgressDialogObj::add_ref_impl(ProgressDialogObj::from_ow(iface))
}
unsafe extern "win64" fn pd_ow_release(iface: *mut c_void) -> u32 {
    ProgressDialogObj::release_impl(ProgressDialogObj::from_ow(iface))
}
unsafe extern "win64" fn pd_ow_get_window(iface: *mut c_void, phwnd: *mut HWND) -> HRESULT {
    if phwnd.is_null() {
        return E_POINTER;
    }
    let this = ProgressDialogObj::from_ow(iface);
    let hwnd = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).hwnd;
    std::ptr::write_unaligned(phwnd, hwnd as HWND);
    S_OK
}
unsafe extern "win64" fn pd_ow_context_help(_iface: *mut c_void, _enter: BOOL) -> HRESULT {
    E_NOTIMPL
}

fn pd_vtbl() -> *const usize {
    register_vtable_once(&PD_VTBL, || {
        [
            pd_qi as *const () as usize,
            pd_add_ref as *const () as usize,
            pd_release as *const () as usize,
            pd_start as *const () as usize,
            pd_stop as *const () as usize,
            pd_set_title as *const () as usize,
            pd_set_animation as *const () as usize,
            pd_has_user_cancelled as *const () as usize,
            pd_set_progress as *const () as usize,
            pd_set_progress64 as *const () as usize,
            pd_set_line as *const () as usize,
            pd_set_cancel_msg as *const () as usize,
            pd_timer as *const () as usize,
        ]
    })
}

fn pd_ow_vtbl() -> *const usize {
    register_vtable_once(&PD_OW_VTBL, || {
        [
            pd_ow_qi as *const () as usize,
            pd_ow_add_ref as *const () as usize,
            pd_ow_release as *const () as usize,
            pd_ow_get_window as *const () as usize,
            pd_ow_context_help as *const () as usize,
        ]
    })
}

unsafe fn create_progress_dialog(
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
    lock_module();
    let obj = Box::into_raw(Box::new(ProgressDialogObj {
        vtbl_pd: pd_vtbl(),
        vtbl_ow: pd_ow_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(ProgressDialogState {
            running: false,
            hwnd: 0,
            hwnd_parent: 0,
            flags: 0,
            title: String::new(),
            lines: [String::new(), String::new(), String::new()],
            cancel_msg: String::new(),
            cancelled: false,
            completed: 0,
            total: 0,
            start_time_ms: 0,
            paused_at_ms: None,
            paused_accum_ms: 0,
        }),
    }));
    let hr = ProgressDialogObj::qi_impl(obj, riid, ppv);
    ProgressDialogObj::release_impl(obj);
    hr
}

// ---------------------------------------------------------------------------
// ACLMulti (IEnumString + IACList + IObjMgr)
// ---------------------------------------------------------------------------

struct AclSublist {
    punk: Arc<RetainedCom>,
    p_enum: Option<Arc<RetainedCom>>,
    p_acl: Option<Arc<RetainedCom>>,
}

struct AclMultiState {
    objs: Vec<AclSublist>,
    curr: usize,
}

#[repr(C)]
struct AclMultiObj {
    vtbl_enum: *const usize,
    vtbl_acl: *const usize,
    vtbl_mgr: *const usize,
    refs: AtomicU32,
    state: Mutex<AclMultiState>,
}

static ACLM_ENUM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static ACLM_ACL_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static ACLM_MGR_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

impl AclMultiObj {
    unsafe fn from_acl(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_acl);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn from_mgr(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_mgr);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn acl_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_acl);
        (this as *mut u8).add(off) as *mut c_void
    }
    unsafe fn mgr_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_mgr);
        (this as *mut u8).add(off) as *mut c_void
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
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
        if iid == IID_IUnknown || iid == IID_IEnumString {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IACList {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::acl_iface(this));
            S_OK
        } else if iid == IID_IObjMgr {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::mgr_iface(this));
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            let subs = {
                let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::take(&mut st.objs)
            };
            drop(subs);
            drop(Box::from_raw(this));
            unlock_module();
            0
        } else {
            prev - 1
        }
    }
}

unsafe extern "win64" fn aclm_enum_qi(
    this: *mut AclMultiObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AclMultiObj::qi_impl(this, riid, ppv)
}
unsafe extern "win64" fn aclm_enum_add_ref(this: *mut AclMultiObj) -> u32 {
    AclMultiObj::add_ref_impl(this)
}
unsafe extern "win64" fn aclm_enum_release(this: *mut AclMultiObj) -> u32 {
    AclMultiObj::release_impl(this)
}

unsafe extern "win64" fn aclm_enum_next(
    this: *mut AclMultiObj,
    _celt: u32,
    rgelt: *mut LPWSTR,
    fetched: *mut u32,
) -> HRESULT {
    if this.is_null() || rgelt.is_null() {
        return E_INVALIDARG;
    }
    loop {
        let p_enum = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            while st.curr < st.objs.len() && st.objs[st.curr].p_enum.is_none() {
                st.curr += 1;
            }
            if st.curr >= st.objs.len() {
                None
            } else {
                st.objs[st.curr].p_enum.clone()
            }
        };
        let Some(p_enum) = p_enum else {
            if !fetched.is_null() {
                std::ptr::write_unaligned(fetched, 0);
            }
            std::ptr::write_unaligned(rgelt, std::ptr::null_mut());
            return S_FALSE;
        };
        let ret = com_call_slot_raw(
            p_enum.ptr(),
            3,
            &[1, rgelt as u64, fetched as u64],
        )
        .unwrap_or(S_FALSE as u64) as HRESULT;
        drop(p_enum);
        if ret != S_FALSE {
            return ret;
        }
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.curr < st.objs.len() {
            st.curr += 1;
        }
    }
}

unsafe extern "win64" fn aclm_enum_skip(_this: *mut AclMultiObj, _celt: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn aclm_enum_reset(this: *mut AclMultiObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let enums: Vec<Arc<RetainedCom>> = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.curr = 0;
        st.objs.iter().filter_map(|s| s.p_enum.clone()).collect()
    };
    for p in enums {
        let _ = com_call_slot_raw(p.ptr(), 5, &[]);
    }
    S_OK
}

unsafe extern "win64" fn aclm_enum_clone(
    _this: *mut AclMultiObj,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    E_OUTOFMEMORY
}

unsafe extern "win64" fn aclm_acl_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AclMultiObj::qi_impl(AclMultiObj::from_acl(iface), riid, ppv)
}
unsafe extern "win64" fn aclm_acl_add_ref(iface: *mut c_void) -> u32 {
    AclMultiObj::add_ref_impl(AclMultiObj::from_acl(iface))
}
unsafe extern "win64" fn aclm_acl_release(iface: *mut c_void) -> u32 {
    AclMultiObj::release_impl(AclMultiObj::from_acl(iface))
}
unsafe extern "win64" fn aclm_acl_expand(iface: *mut c_void, wstr: LPCWSTR) -> HRESULT {
    let this = AclMultiObj::from_acl(iface);
    let acls: Vec<Arc<RetainedCom>> = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.objs.iter().filter_map(|s| s.p_acl.clone()).collect()
    };
    let mut res = S_OK;
    for p in acls {
        res = com_call_slot_raw(p.ptr(), 3, &[wstr as u64]).unwrap_or(S_OK as u64) as HRESULT;
    }
    res
}

unsafe extern "win64" fn aclm_mgr_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AclMultiObj::qi_impl(AclMultiObj::from_mgr(iface), riid, ppv)
}
unsafe extern "win64" fn aclm_mgr_add_ref(iface: *mut c_void) -> u32 {
    AclMultiObj::add_ref_impl(AclMultiObj::from_mgr(iface))
}
unsafe extern "win64" fn aclm_mgr_release(iface: *mut c_void) -> u32 {
    AclMultiObj::release_impl(AclMultiObj::from_mgr(iface))
}
unsafe extern "win64" fn aclm_mgr_append(iface: *mut c_void, obj: *mut c_void) -> HRESULT {
    if obj.is_null() {
        return E_FAIL;
    }
    let this = AclMultiObj::from_mgr(iface);
    com_call_add_ref(obj);
    let mut p_enum: *mut c_void = std::ptr::null_mut();
    let _ = com_call_qi(obj, &IID_IEnumString, &mut p_enum);
    let mut p_acl: *mut c_void = std::ptr::null_mut();
    let _ = com_call_qi(obj, &IID_IACList, &mut p_acl);
    let sub = AclSublist {
        punk: Arc::new(RetainedCom(obj as usize)),
        p_enum: (!p_enum.is_null()).then(|| Arc::new(RetainedCom(p_enum as usize))),
        p_acl: (!p_acl.is_null()).then(|| Arc::new(RetainedCom(p_acl as usize))),
    };
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).objs.push(sub);
    S_OK
}
unsafe extern "win64" fn aclm_mgr_remove(iface: *mut c_void, obj: *mut c_void) -> HRESULT {
    let this = AclMultiObj::from_mgr(iface);
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.objs.iter().position(|s| s.punk.0 == obj as usize) {
            let sub = st.objs.remove(idx);
            if st.curr > idx {
                st.curr -= 1;
            }
            Some(sub)
        } else {
            None
        }
    };
    if let Some(sub) = removed {
        drop(sub);
        S_OK
    } else {
        E_FAIL
    }
}

fn aclm_enum_vtbl() -> *const usize {
    register_vtable_once(&ACLM_ENUM_VTBL, || {
        [
            aclm_enum_qi as *const () as usize,
            aclm_enum_add_ref as *const () as usize,
            aclm_enum_release as *const () as usize,
            aclm_enum_next as *const () as usize,
            aclm_enum_skip as *const () as usize,
            aclm_enum_reset as *const () as usize,
            aclm_enum_clone as *const () as usize,
        ]
    })
}

fn aclm_acl_vtbl() -> *const usize {
    register_vtable_once(&ACLM_ACL_VTBL, || {
        [
            aclm_acl_qi as *const () as usize,
            aclm_acl_add_ref as *const () as usize,
            aclm_acl_release as *const () as usize,
            aclm_acl_expand as *const () as usize,
        ]
    })
}

fn aclm_mgr_vtbl() -> *const usize {
    register_vtable_once(&ACLM_MGR_VTBL, || {
        [
            aclm_mgr_qi as *const () as usize,
            aclm_mgr_add_ref as *const () as usize,
            aclm_mgr_release as *const () as usize,
            aclm_mgr_append as *const () as usize,
            aclm_mgr_remove as *const () as usize,
        ]
    })
}

unsafe fn create_acl_multi(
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
    lock_module();
    let obj = Box::into_raw(Box::new(AclMultiObj {
        vtbl_enum: aclm_enum_vtbl(),
        vtbl_acl: aclm_acl_vtbl(),
        vtbl_mgr: aclm_mgr_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AclMultiState { objs: Vec::new(), curr: 0 }),
    }));
    let hr = AclMultiObj::qi_impl(obj, riid, ppv);
    AclMultiObj::release_impl(obj);
    hr
}

// ---------------------------------------------------------------------------
// ACListISF (IEnumString + IACList + IACList2)
// ---------------------------------------------------------------------------

struct AclIsfState {
    options: u32,
    entries: Vec<String>,
    pos: usize,
}

#[repr(C)]
struct AclIsfObj {
    vtbl_enum: *const usize,
    vtbl_acl2: *const usize,
    refs: AtomicU32,
    state: Mutex<AclIsfState>,
}

static ACLISF_ENUM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static ACLISF_ACL2_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

impl AclIsfObj {
    unsafe fn from_acl2(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_acl2);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn acl2_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_acl2);
        (this as *mut u8).add(off) as *mut c_void
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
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
        if iid == IID_IUnknown || iid == IID_IEnumString {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IACList || iid == IID_IACList2 {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::acl2_iface(this));
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            unlock_module();
            0
        } else {
            prev - 1
        }
    }
}

unsafe extern "win64" fn isf_enum_qi(
    this: *mut AclIsfObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AclIsfObj::qi_impl(this, riid, ppv)
}
unsafe extern "win64" fn isf_enum_add_ref(this: *mut AclIsfObj) -> u32 {
    AclIsfObj::add_ref_impl(this)
}
unsafe extern "win64" fn isf_enum_release(this: *mut AclIsfObj) -> u32 {
    AclIsfObj::release_impl(this)
}
unsafe extern "win64" fn isf_enum_next(
    this: *mut AclIsfObj,
    celt: u32,
    rgelt: *mut LPWSTR,
    fetched: *mut u32,
) -> HRESULT {
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, 0);
    }
    if this.is_null() || rgelt.is_null() {
        return E_INVALIDARG;
    }
    let slice: Vec<String> = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let avail = st.entries.len().saturating_sub(st.pos);
        let take = (celt as usize).min(avail);
        let out = st.entries[st.pos..st.pos + take].to_vec();
        st.pos += take;
        out
    };
    for (i, s) in slice.iter().enumerate() {
        std::ptr::write_unaligned(rgelt.add(i), alloc_co_wide(s));
    }
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, slice.len() as u32);
    }
    if slice.len() == celt as usize {
        S_OK
    } else {
        S_FALSE
    }
}
unsafe extern "win64" fn isf_enum_skip(this: *mut AclIsfObj, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let new_pos = st.pos.saturating_add(celt as usize);
    if new_pos > st.entries.len() {
        st.pos = st.entries.len();
        S_FALSE
    } else {
        st.pos = new_pos;
        S_OK
    }
}
unsafe extern "win64" fn isf_enum_reset(this: *mut AclIsfObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).pos = 0;
    S_OK
}
unsafe extern "win64" fn isf_enum_clone(
    this: *mut AclIsfObj,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    if pp_out.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (opts, entries, pos) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.options, st.entries.clone(), st.pos)
    };
    lock_module();
    let cloned = Box::into_raw(Box::new(AclIsfObj {
        vtbl_enum: aclisf_enum_vtbl(),
        vtbl_acl2: aclisf_acl2_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AclIsfState { options: opts, entries, pos }),
    }));
    std::ptr::write_unaligned(pp_out, cloned as *mut c_void);
    S_OK
}

unsafe extern "win64" fn isf_acl_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AclIsfObj::qi_impl(AclIsfObj::from_acl2(iface), riid, ppv)
}
unsafe extern "win64" fn isf_acl_add_ref(iface: *mut c_void) -> u32 {
    AclIsfObj::add_ref_impl(AclIsfObj::from_acl2(iface))
}
unsafe extern "win64" fn isf_acl_release(iface: *mut c_void) -> u32 {
    AclIsfObj::release_impl(AclIsfObj::from_acl2(iface))
}
unsafe extern "win64" fn isf_acl_expand(iface: *mut c_void, wstr: LPCWSTR) -> HRESULT {
    let this = AclIsfObj::from_acl2(iface);
    let Some(win_dir) = strings::from_wide_opt(wstr) else {
        return E_INVALIDARG;
    };
    let mut entries = Vec::new();
    if let Some(host_path) = crate::path::to_host(&win_dir) {
        if let Ok(rd) = std::fs::read_dir(&host_path) {
            let prefix = win_dir.trim_end_matches(['\\', '/']);
            for ent in rd.flatten() {
                if let Some(name) = ent.file_name().to_str() {
                    entries.push(format!("{prefix}\\{name}"));
                }
            }
            entries.sort();
        }
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.entries = entries;
    st.pos = 0;
    S_OK
}
unsafe extern "win64" fn isf_acl_set_options(iface: *mut c_void, dw_flag: u32) -> HRESULT {
    let this = AclIsfObj::from_acl2(iface);
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).options = dw_flag;
    S_OK
}
unsafe extern "win64" fn isf_acl_get_options(iface: *mut c_void, pdw_flag: *mut u32) -> HRESULT {
    if pdw_flag.is_null() {
        return E_POINTER;
    }
    let this = AclIsfObj::from_acl2(iface);
    let opts = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).options;
    std::ptr::write_unaligned(pdw_flag, opts);
    S_OK
}

fn aclisf_enum_vtbl() -> *const usize {
    register_vtable_once(&ACLISF_ENUM_VTBL, || {
        [
            isf_enum_qi as *const () as usize,
            isf_enum_add_ref as *const () as usize,
            isf_enum_release as *const () as usize,
            isf_enum_next as *const () as usize,
            isf_enum_skip as *const () as usize,
            isf_enum_reset as *const () as usize,
            isf_enum_clone as *const () as usize,
        ]
    })
}

fn aclisf_acl2_vtbl() -> *const usize {
    register_vtable_once(&ACLISF_ACL2_VTBL, || {
        [
            isf_acl_qi as *const () as usize,
            isf_acl_add_ref as *const () as usize,
            isf_acl_release as *const () as usize,
            isf_acl_expand as *const () as usize,
            isf_acl_set_options as *const () as usize,
            isf_acl_get_options as *const () as usize,
        ]
    })
}

unsafe fn create_acl_isf(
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
    lock_module();
    let obj = Box::into_raw(Box::new(AclIsfObj {
        vtbl_enum: aclisf_enum_vtbl(),
        vtbl_acl2: aclisf_acl2_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AclIsfState { options: 0, entries: Vec::new(), pos: 0 }),
    }));
    let hr = AclIsfObj::qi_impl(obj, riid, ppv);
    AclIsfObj::release_impl(obj);
    hr
}

// ---------------------------------------------------------------------------
// CompCatCacheDaemon (IRunnableTask)
// ---------------------------------------------------------------------------

struct CompCatInner {
    state: AtomicU32,
}

impl Drop for CompCatInner {
    fn drop(&mut self) {
        unlock_module();
    }
}

type CompCatObj = ComObj<CompCatInner>;
static COMPCAT_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

unsafe extern "win64" fn cc_qi(
    this: *mut CompCatObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IRunnableTask])
}
unsafe extern "win64" fn cc_run(this: *mut CompCatObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.store(IRTIR_TASK_FINISHED, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn cc_kill(this: *mut CompCatObj, _f_wait: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.store(IRTIR_TASK_FINISHED, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn cc_suspend(this: *mut CompCatObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.store(IRTIR_TASK_SUSPENDED, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn cc_resume(this: *mut CompCatObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.state.store(IRTIR_TASK_RUNNING, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn cc_is_running(this: *mut CompCatObj) -> u32 {
    if this.is_null() {
        return IRTIR_TASK_NOT_RUNNING;
    }
    (*this).inner.state.load(Ordering::Acquire)
}

fn compcat_vtbl() -> *const usize {
    register_vtable_once(&COMPCAT_VTBL, || {
        [
            cc_qi as *const () as usize,
            com_add_ref::<CompCatInner> as *const () as usize,
            com_release::<CompCatInner> as *const () as usize,
            cc_run as *const () as usize,
            cc_kill as *const () as usize,
            cc_suspend as *const () as usize,
            cc_resume as *const () as usize,
            cc_is_running as *const () as usize,
        ]
    })
}

unsafe fn create_compcat(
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
    lock_module();
    let obj = ComObj::new(compcat_vtbl(), CompCatInner { state: AtomicU32::new(IRTIR_TASK_NOT_RUNNING) });
    let hr = com_call_qi(obj as *mut c_void, riid, ppv);
    com_call_release(obj as *mut c_void);
    hr
}

// ---------------------------------------------------------------------------
// Class Factory
// ---------------------------------------------------------------------------

enum BrowseUiClass {
    AutoComplete,
    AclMulti,
    AclIsf,
    ProgressDialog,
    CompCatCacheDaemon,
}

type BrowseUiFactoryObj = ComObj<BrowseUiClass>;
static BROWSEUI_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe extern "win64" fn bui_cf_qi(
    this: *mut BrowseUiFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn bui_cf_create(
    this: *mut BrowseUiFactoryObj,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    match (*this).inner {
        BrowseUiClass::AutoComplete => create_autocomplete(outer, riid, ppv),
        BrowseUiClass::AclMulti => create_acl_multi(outer, riid, ppv),
        BrowseUiClass::AclIsf => create_acl_isf(outer, riid, ppv),
        BrowseUiClass::ProgressDialog => create_progress_dialog(outer, riid, ppv),
        BrowseUiClass::CompCatCacheDaemon => create_compcat(outer, riid, ppv),
    }
}

unsafe extern "win64" fn bui_cf_lock(_this: *mut BrowseUiFactoryObj, f_lock: BOOL) -> HRESULT {
    if f_lock != FALSE {
        lock_module();
    } else {
        unlock_module();
    }
    S_OK
}

fn browseui_cf_vtbl() -> *const usize {
    register_vtable_once(&BROWSEUI_CF_VTBL, || {
        [
            bui_cf_qi as *const () as usize,
            com_add_ref::<BrowseUiClass> as *const () as usize,
            com_release::<BrowseUiClass> as *const () as usize,
            bui_cf_create as *const () as usize,
            bui_cf_lock as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if MODULE_REFS.load(Ordering::Acquire) == 0 {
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
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let kind = if clsid == CLSID_AutoComplete {
        BrowseUiClass::AutoComplete
    } else if clsid == CLSID_ACLMulti {
        BrowseUiClass::AclMulti
    } else if clsid == CLSID_ACListISF {
        BrowseUiClass::AclIsf
    } else if clsid == CLSID_ProgressDialog {
        BrowseUiClass::ProgressDialog
    } else if clsid == CLSID_CompCatCacheDaemon {
        BrowseUiClass::CompCatCacheDaemon
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(browseui_cf_vtbl(), kind);
    let hr = com_call_qi(cf as *mut c_void, riid, ppv);
    com_call_release(cf as *mut c_void);
    hr
}

pub unsafe extern "win64" fn DllGetVersion(pdvi: *mut u8) -> HRESULT {
    if pdvi.is_null() {
        return E_INVALIDARG;
    }
    let cb = std::ptr::read_unaligned(pdvi as *const u32);
    if cb < std::mem::size_of::<DLLVERSIONINFO>() as u32 {
        return E_INVALIDARG;
    }
    let info = DLLVERSIONINFO {
        cb_size: cb,
        dw_major_version: 6,
        dw_minor_version: 0,
        dw_build_number: 2900,
        dw_platform_id: 2,
    };
    std::ptr::write_unaligned(pdvi as *mut DLLVERSIONINFO, info);
    S_OK
}

pub unsafe extern "win64" fn DllInstall(_b_install: BOOL, _cmdline: LPCWSTR) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CoTaskMemFree;

    #[test]
    fn browseui_autocomplete2_and_progress_dialog() {
        unsafe {
            // CLSID_AutoComplete -> IAutoComplete2 + IAutoCompleteDropDown
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_AutoComplete, &IID_IClassFactory, &mut cf), S_OK);
            let mut ac2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[0, &IID_IAutoComplete2 as *const Guid as u64, &mut ac2 as *mut *mut c_void as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            com_call_release(cf);

            // Create ACListISF as the source enumerator
            let mut isf_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_ACListISF, &IID_IClassFactory, &mut isf_cf), S_OK);
            let mut isf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    isf_cf,
                    3,
                    &[0, &IID_IACList2 as *const Guid as u64, &mut isf as *mut *mut c_void as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            com_call_release(isf_cf);

            // IACList2 SetOptions/GetOptions
            assert_eq!(com_call_slot_raw(isf, 4, &[0x25]).unwrap() as HRESULT, S_OK);
            let mut isf_opts: u32 = 0;
            assert_eq!(
                com_call_slot_raw(isf, 5, &[&mut isf_opts as *mut u32 as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(isf_opts, 0x25);

            // Init IAutoComplete2
            let hwnd_edit = 0x4242usize as HWND;
            assert_eq!(
                com_call_slot_raw(ac2, 3, &[hwnd_edit as u64, isf as u64, 0, 0]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(com_call_slot_raw(ac2, 4, &[TRUE as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(ac2, 5, &[0x03]).unwrap() as HRESULT, S_OK);
            let mut ac_opts: u32 = 0;
            assert_eq!(
                com_call_slot_raw(ac2, 6, &[&mut ac_opts as *mut u32 as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(ac_opts, 0x03);

            // QI IAutoCompleteDropDown
            let mut dd: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ac2, &IID_IAutoCompleteDropDown, &mut dd), S_OK);
            let mut dd_flags: u32 = 99;
            let mut dd_str: LPWSTR = 0x1usize as LPWSTR;
            assert_eq!(
                com_call_slot_raw(
                    dd,
                    3,
                    &[&mut dd_flags as *mut u32 as u64, &mut dd_str as *mut LPWSTR as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(dd_flags, 0);
            assert!(dd_str.is_null());
            assert_eq!(com_call_slot_raw(dd, 4, &[]).unwrap() as HRESULT, S_OK);

            com_call_release(dd);
            com_call_release(isf);
            com_call_release(ac2);

            // CLSID_ProgressDialog -> IProgressDialog + IOleWindow
            let mut pd_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_ProgressDialog, &IID_IClassFactory, &mut pd_cf),
                S_OK
            );
            let mut pd: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    pd_cf,
                    3,
                    &[0, &IID_IProgressDialog as *const Guid as u64, &mut pd as *mut *mut c_void as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            com_call_release(pd_cf);

            let title = strings::to_wide_z("Copying files");
            let line1 = strings::to_wide_z("Item 1");
            let cancel = strings::to_wide_z("Cancelling...");
            assert_eq!(
                com_call_slot_raw(pd, 5, &[title.as_ptr() as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(pd, 3, &[0, 0, PROGDLG_AUTOTIME as u64, 0]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(com_call_slot_raw(pd, 7, &[]).unwrap() as BOOL, FALSE); // HasUserCancelled
            assert_eq!(com_call_slot_raw(pd, 8, &[25, 100]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(pd, 9, &[50, 100]).unwrap() as HRESULT, S_OK);
            assert_eq!(
                com_call_slot_raw(pd, 10, &[1, line1.as_ptr() as u64, FALSE as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(pd, 11, &[cancel.as_ptr() as u64, 0]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(pd, 12, &[PDTIMER_PAUSE as u64, 0]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(pd, 12, &[PDTIMER_RESUME as u64, 0]).unwrap() as HRESULT,
                S_OK
            );

            let mut ow: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(pd, &IID_IOleWindow, &mut ow), S_OK);
            let mut hwnd: HWND = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(ow, 3, &[&mut hwnd as *mut HWND as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert!(!hwnd.is_null());
            com_call_release(ow);

            assert_eq!(com_call_slot_raw(pd, 4, &[]).unwrap() as HRESULT, S_OK); // Stop
            com_call_release(pd);

            // ACLMulti + CompCatCacheDaemon
            let mut m_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_ACLMulti, &IID_IClassFactory, &mut m_cf), S_OK);
            let mut multi: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    m_cf,
                    3,
                    &[0, &IID_IEnumString as *const Guid as u64, &mut multi as *mut *mut c_void as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            com_call_release(m_cf);

            let mut mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(multi, &IID_IObjMgr, &mut mgr), S_OK);
            assert_eq!(com_call_slot_raw(mgr, 3, &[0]).unwrap() as HRESULT, E_FAIL); // Append(NULL)
            assert_eq!(com_call_slot_raw(multi, 4, &[1]).unwrap() as HRESULT, E_NOTIMPL); // Skip
            let mut out_s: LPWSTR = 0x1usize as LPWSTR;
            let mut got: u32 = 99;
            assert_eq!(
                com_call_slot_raw(
                    multi,
                    3,
                    &[1, &mut out_s as *mut LPWSTR as u64, &mut got as *mut u32 as u64]
                )
                .unwrap() as HRESULT,
                S_FALSE
            );
            assert_eq!(got, 0);
            assert!(out_s.is_null());
            if !out_s.is_null() {
                CoTaskMemFree(out_s as *mut c_void);
            }
            com_call_release(mgr);
            com_call_release(multi);

            let mut cc_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CompCatCacheDaemon, &IID_IClassFactory, &mut cc_cf),
                S_OK
            );
            let mut cc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cc_cf,
                    3,
                    &[0, &IID_IRunnableTask as *const Guid as u64, &mut cc as *mut *mut c_void as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            com_call_release(cc_cf);
            assert_eq!(com_call_slot_raw(cc, 7, &[]).unwrap() as u32, IRTIR_TASK_NOT_RUNNING);
            assert_eq!(com_call_slot_raw(cc, 3, &[]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(cc, 7, &[]).unwrap() as u32, IRTIR_TASK_FINISHED);
            com_call_release(cc);

            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
