//! msctf.dll: Windows Text Services Framework (TSF).
//!
//! Provides ref-counted Win64 COM implementations of:
//! - `CLSID_TF_ThreadMgr`: `ITfThreadMgr` (14 slots), `ITfThreadMgrEx` (16 slots),
//!   `ITfThreadMgr2` (17 slots), `ITfSource`, `ITfSourceSingle`, `ITfUIElementMgr`,
//!   `ITfCompartmentMgr`, `ITfKeystrokeMgr`, with per-thread synchronization.
//! - `ITfDocumentMgr` (9 slots) + `ITfCompartmentMgr` + `ITfSource`, and
//!   `ITfContext` (18 slots) + `ITfSource` + `ITfSourceSingle` + `ITfCompartmentMgr`,
//!   `ITfProperty` / `ITfReadOnlyProperty`, `ITfRange`.
//! - `CLSID_TF_InputProcessorProfiles`: `ITfInputProcessorProfiles` (21 slots),
//!   `ITfInputProcessorProfileMgr` (11 slots), `ITfSource` (reporting active `en-US`
//!   keyboard profile).
//! - `CLSID_TF_CategoryMgr`: `ITfCategoryMgr` (17 slots) with GUID-atom table,
//!   category sets, GUID descriptions, and GUID DWORDs.
//! - `CLSID_TF_DisplayAttributeMgr`: `ITfDisplayAttributeMgr` (6 slots),
//!   `ITfDisplayAttributeInfo` (8 slots), `IEnumTfDisplayAttributeInfo`.
//! - `CLSID_TF_LangBarMgr`: `ITfLangBarMgr` (12 slots) and per-thread
//!   `ITfLangBarItemMgr` (15 slots) with `IEnumTfLangBarItems`.
//! - Standard `msctf.dll` entry points: `TF_CreateThreadMgr`, `TF_GetThreadMgr`,
//!   `TF_CreateInputProcessorProfiles`, `TF_CreateDisplayAttributeMgr`,
//!   `TF_CreateCategoryMgr`, `TF_CreateLangBarMgr`, `TF_CreateLangBarItemMgr`,
//!   `TF_InvalidAssemblyListCacheIfExist`, `SetInputScope`, `SetInputScopes`,
//!   `SetInputScopeXML` and `ITfInputScope` through `GUID_PROP_INPUTSCOPE`.

mod abi;
mod context;
mod input_scope;
mod profiles;
mod mlng;
// @exports TF_InitMlngInfo TF_MlngInfoCount TF_GetMlngHKL TF_GetMlngIconIndex TF_InatExtractIcon
pub use mlng::{
    TF_GetMlngHKL, TF_GetMlngIconIndex, TF_InatExtractIcon, TF_InitMlngInfo, TF_MlngInfoCount,
};
mod retail;
mod idle439;
// @exports TF_CheckThreadInputIdle
pub use idle439::TF_CheckThreadInputIdle;
pub(crate) unsafe fn retire_thread_state(tid: u32) {
    idle439::retire_thread_marshal_state(tid);
}
mod lang447;
// @exports TF_GetLangIcon
pub use lang447::TF_GetLangIcon;
mod cuas376;
// @exports TF_CUASAppFix
pub use cuas376::TF_CUASAppFix;
pub use retail::TF_GetThreadFlags;
// @exports TF_GetThreadFlags
mod system;
// @exports TF_GetGlobalCompartment TF_GetInputScope TF_InvalidAssemblyListCache
// @exports TF_CreateCicLoadMutex TF_InitSystem TF_IsCtfmonRunning TF_RunInputCPL
pub use system::{
    TF_CreateCicLoadMutex, TF_GetGlobalCompartment, TF_GetInputScope,
    TF_InitSystem, TF_InvalidAssemblyListCache, TF_IsCtfmonRunning, TF_RunInputCPL,
};
pub(crate) use profiles::{active_keyboard_tip, hide_language_bar, restore_language_bar};
pub(crate) use thread_mgr::{activate_text_services, text_services_started, TimLease};
mod range;
mod thread_mgr;
pub(crate) use thread_mgr::apply_tsf_focus_event;

use abi::{
    read_guid_from_bytes, write_null_out, CLASS_E_NOAGGREGATION, CLSID_TF_CATEGORYMGR,
    CLSID_TF_DISPLAYATTRIBUTEMGR, CLSID_TF_INPUTPROCESSORPROFILES, CLSID_TF_LANGBARMGR,
    CLSID_TF_LANGBARITEMMGR, CLSID_TF_THREADMGR, IID_ITFCATEGORYMGR, IID_ITFDISPLAYATTRIBUTEMGR,
    IID_ITFLANGBARITEMMGR, IID_ITFLANGBARMGR,
    IID_IUNKNOWN,
};
use profiles::{
    ipp_qi_common, ipp_release_common, ipp_supports_iid, new_category_mgr_obj,
    new_display_attr_mgr_obj, new_input_processor_profiles_obj, new_lang_bar_mgr_obj,
};
use thread_mgr::{
    get_existing_thread_mgr, get_or_create_thread_mgr, tm_qi_common, tm_release_common,
    tm_supports_iid,
};
use crate::types::*;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// COM class factory entry point (wired into ole32.rs)
// ---------------------------------------------------------------------------

/// `CoCreateInstance` / `CoGetClassObject` hook for TSF coclasses.
/// Returns `None` if `clsid` is not a TSF class.
pub unsafe fn create_instance(
    clsid: *const u8,
    iid: *const u8,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    let cls = read_guid_from_bytes(clsid)?;
    let is_tsf = cls == CLSID_TF_THREADMGR
        || cls == CLSID_TF_INPUTPROCESSORPROFILES
        || cls == CLSID_TF_CATEGORYMGR
        || cls == CLSID_TF_DISPLAYATTRIBUTEMGR
        || cls == CLSID_TF_LANGBARMGR
        || cls == CLSID_TF_LANGBARITEMMGR;
    if !is_tsf {
        return None;
    }
    if !abi::valid_output(out) {
        return Some(E_POINTER);
    }
    write_null_out(out);
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    let Some(want) = read_guid_from_bytes(iid) else {
        return Some(E_INVALIDARG);
    };

    if cls == CLSID_TF_THREADMGR || cls == CLSID_TF_LANGBARITEMMGR {
        if cls == CLSID_TF_LANGBARITEMMGR && want != IID_ITFLANGBARITEMMGR && want != IID_IUNKNOWN {
            return Some(E_NOINTERFACE);
        }
        if !tm_supports_iid(&want) {
            return Some(E_NOINTERFACE);
        }
        let base = get_or_create_thread_mgr();
        let hr = tm_qi_common(base, iid, out);
        tm_release_common(base);
        return Some(hr);
    }

    if cls == CLSID_TF_INPUTPROCESSORPROFILES {
        if !ipp_supports_iid(&want) {
            return Some(E_NOINTERFACE);
        }
        let base = new_input_processor_profiles_obj();
        let hr = ipp_qi_common(base, iid, out);
        ipp_release_common(base);
        return Some(hr);
    }

    if cls == CLSID_TF_CATEGORYMGR {
        if want != IID_IUNKNOWN && want != IID_ITFCATEGORYMGR {
            return Some(E_NOINTERFACE);
        }
        let obj = new_category_mgr_obj();
        std::ptr::write_unaligned(out, obj as *mut c_void);
        return Some(S_OK);
    }

    if cls == CLSID_TF_DISPLAYATTRIBUTEMGR {
        if want != IID_IUNKNOWN && want != IID_ITFDISPLAYATTRIBUTEMGR {
            return Some(E_NOINTERFACE);
        }
        let obj = new_display_attr_mgr_obj();
        std::ptr::write_unaligned(out, obj as *mut c_void);
        return Some(S_OK);
    }

    if cls == CLSID_TF_LANGBARMGR {
        if want != IID_IUNKNOWN && want != IID_ITFLANGBARMGR {
            return Some(E_NOINTERFACE);
        }
        let obj = new_lang_bar_mgr_obj();
        std::ptr::write_unaligned(out, obj as *mut c_void);
        return Some(S_OK);
    }

    None
}

// ---------------------------------------------------------------------------
// Exported `msctf.dll` Win64 entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn TF_CreateThreadMgr(pptim: *mut *mut c_void) -> HRESULT {
    if pptim.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pptim);
    let tm = get_or_create_thread_mgr();
    std::ptr::write_unaligned(pptim, tm as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn TF_GetThreadMgr(pptim: *mut *mut c_void) -> HRESULT {
    if pptim.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pptim);
    if let Some(tm) = get_existing_thread_mgr() {
        std::ptr::write_unaligned(pptim, tm as *mut c_void);
    }
    S_OK
}

pub unsafe extern "win64" fn TF_CreateInputProcessorProfiles(ppipr: *mut *mut c_void) -> HRESULT {
    if ppipr.is_null() {
        return E_INVALIDARG;
    }
    let obj = new_input_processor_profiles_obj();
    std::ptr::write_unaligned(ppipr, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn TF_CreateDisplayAttributeMgr(ppdam: *mut *mut c_void) -> HRESULT {
    if ppdam.is_null() {
        return E_INVALIDARG;
    }
    let obj = new_display_attr_mgr_obj();
    std::ptr::write_unaligned(ppdam, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn TF_CreateCategoryMgr(ppcat: *mut *mut c_void) -> HRESULT {
    if ppcat.is_null() {
        return E_INVALIDARG;
    }
    let obj = new_category_mgr_obj();
    std::ptr::write_unaligned(ppcat, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn TF_CreateLangBarMgr(pppbm: *mut *mut c_void) -> HRESULT {
    if pppbm.is_null() {
        return E_INVALIDARG;
    }
    let obj = new_lang_bar_mgr_obj();
    std::ptr::write_unaligned(pppbm, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn TF_CreateLangBarItemMgr(out: *mut *mut c_void) -> HRESULT {
    if !abi::valid_output(out) {
        return E_INVALIDARG;
    }
    let base = get_or_create_thread_mgr();
    let hr = tm_qi_common(base, abi::guid_as_ptr(&IID_ITFLANGBARITEMMGR), out);
    tm_release_common(base);
    hr
}

pub unsafe extern "win64" fn TF_InvalidAssemblyListCacheIfExist() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn SetInputScope(hwnd: HWND, inputscope: i32) -> HRESULT {
    input_scope::set(hwnd, inputscope)
}

pub unsafe extern "win64" fn SetInputScopes(
    hwnd: HWND,
    p_input_scopes: *const i32,
    c_input_scopes: u32,
    ppsz_phrase_list: *const LPCWSTR,
    c_phrases: u32,
    psz_reg_exp: LPCWSTR,
    psz_srgs: LPCWSTR,
) -> HRESULT {
    input_scope::set_many(
        hwnd,
        p_input_scopes,
        c_input_scopes,
        ppsz_phrase_list,
        c_phrases,
        psz_reg_exp,
        psz_srgs,
    )
}

pub unsafe extern "win64" fn SetInputScopeXML(hwnd: HWND, xml: LPCWSTR) -> HRESULT {
    input_scope::set_xml(hwnd, xml)
}

#[cfg(test)]
mod tests;
