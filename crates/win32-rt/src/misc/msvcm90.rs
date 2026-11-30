// Ported from Wine 11.23 dlls/msvcm90/ & dlls/msvcm80/ (LGPL-2.1-or-later)
//! `msvcm90.dll` — Visual C++ 2008 Mixed-Mode (C++/CLI) CRT support library.
//!
//! Shares core `<CrtImplementationDetails>` and CRT support primitives with
//! [`super::msvcm80`] matching Wine 11.23 `msvcm90.spec`.

use super::msvcm80::{
    __setusermatherr_m as msvcm80_setusermatherr_m, crt_do_callback_in_default_domain,
    crt_do_dll_language_support_validation, crt_register_module_uninitializer,
    crt_throw_module_load_exception, crt_throw_module_load_exception_inner,
    crt_throw_nested_module_load_exception, msvcm_atexit, msvcm_badoff_func, msvcm_cerr_func,
    msvcm_cout_func, msvcm_fiopen_a, msvcm_fiopen_w, msvcm_fpz_func, msvcm_get_default_appdomain,
    msvcm_id_cnt_func, msvcm_index_func, msvcm_init_cnt_func, msvcm_init_locks_nop,
    msvcm_lockit_ctor_default, msvcm_lockit_ctor_kind, msvcm_lockit_ctor_static, msvcm_lockit_dtor,
    msvcm_lockit_dtor_static, msvcm_mbrtowc, msvcm_mtxdst, msvcm_mtxinit, msvcm_mtxlock,
    msvcm_mtxunlock, msvcm_mutex_ctor, msvcm_mutex_dtor, msvcm_mutex_lock, msvcm_mutex_unlock,
    msvcm_once, msvcm_query_new_handler_m, msvcm_release_appdomain, msvcm_set_invalid_param_handler,
    msvcm_set_invalid_param_handler_int, msvcm_set_new_handler, msvcm_set_purecall_handler_int,
    msvcm_set_terminate, msvcm_set_unexpected, msvcm_sync_func, msvcm_throw_nomemory,
    msvcm_wcrtomb, towctrans as msvcm80_towctrans, wctrans as msvcm80_wctrans,
    wctype as msvcm80_wctype,
};
use crate::misc::vcruntime140::{__uncaught_exception, _set_purecall_handler};
use crate::{Export, Ptr};
use std::ffi::c_void;

pub static ORDINALS: &[(u16, &str)] = &[];

pub unsafe extern "win64" fn __setusermatherr_m(handler: *mut c_void) {
    msvcm80_setusermatherr_m(handler)
}

pub unsafe extern "win64" fn wctype(property: *const u8) -> u16 {
    msvcm80_wctype(property)
}

pub unsafe extern "win64" fn wctrans(property: *const u8) -> u16 {
    msvcm80_wctrans(property)
}

pub unsafe extern "win64" fn towctrans(wc: u16, desc: u16) -> u16 {
    msvcm80_towctrans(wc, desc)
}

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "?DoCallBackInDefaultDomain@<CrtImplementationDetails>@@YAXP6AJPEAX@Z0@Z", ptr: Ptr(crt_do_callback_in_default_domain as *const ()) },
    Export { name: "?DoDllLanguageSupportValidation@<CrtImplementationDetails>@@YAXXZ", ptr: Ptr(crt_do_dll_language_support_validation as *const ()) },
    Export { name: "?RegisterModuleUninitializer@<CrtImplementationDetails>@@YAXPE$AAVEventHandler@System@@@Z", ptr: Ptr(crt_register_module_uninitializer as *const ()) },
    Export { name: "?ThrowModuleLoadException@<CrtImplementationDetails>@@YAXPE$AAVString@System@@@Z", ptr: Ptr(crt_throw_module_load_exception as *const ()) },
    Export { name: "?ThrowModuleLoadException@<CrtImplementationDetails>@@YAXPE$AAVString@System@@PE$AAVException@3@@Z", ptr: Ptr(crt_throw_module_load_exception_inner as *const ()) },
    Export { name: "?ThrowNestedModuleLoadException@<CrtImplementationDetails>@@YAXPE$AAVException@System@@0@Z", ptr: Ptr(crt_throw_nested_module_load_exception as *const ()) },
    Export { name: "?_Atexit@@YAXP6AXXZ@Z", ptr: Ptr(msvcm_atexit as *const ()) },
    Export { name: "?_BADOFF_func@std@@YAAEB_JXZ", ptr: Ptr(msvcm_badoff_func as *const ()) },
    Export { name: "?_Cerr_func@std@@YAAEAV?$basic_ostream@DU?$char_traits@D@std@@@1@XZ", ptr: Ptr(msvcm_cerr_func as *const ()) },
    Export { name: "?_Clog_func@std@@YAAEAV?$basic_ostream@DU?$char_traits@D@std@@@1@XZ", ptr: Ptr(msvcm_cerr_func as *const ()) },
    Export { name: "?_Cout_func@std@@YAAEAV?$basic_ostream@DU?$char_traits@D@std@@@1@XZ", ptr: Ptr(msvcm_cout_func as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEBDHH@Z", ptr: Ptr(msvcm_fiopen_a as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEBGHH@Z", ptr: Ptr(msvcm_fiopen_w as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEB_WHH@Z", ptr: Ptr(msvcm_fiopen_w as *const ()) },
    Export { name: "?_Fpz_func@std@@YAAEA_JXZ", ptr: Ptr(msvcm_fpz_func as *const ()) },
    Export { name: "?_Id_cnt_func@id@locale@std@@CAAEAHXZ", ptr: Ptr(msvcm_id_cnt_func as *const ()) },
    Export { name: "?_Index_func@ios_base@std@@CAAEAHXZ", ptr: Ptr(msvcm_index_func as *const ()) },
    Export { name: "?_Init_cnt_func@Init@ios_base@std@@CAAEAHXZ", ptr: Ptr(msvcm_init_cnt_func as *const ()) },
    Export { name: "?_Init_locks_ctor@_Init_locks@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_init_locks_nop as *const ()) },
    Export { name: "?_Init_locks_dtor@_Init_locks@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_init_locks_nop as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_lockit_ctor_default as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@CAXPEAV12@H@Z", ptr: Ptr(msvcm_lockit_ctor_kind as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@SAXH@Z", ptr: Ptr(msvcm_lockit_ctor_static as *const ()) },
    Export { name: "?_Lockit_dtor@_Lockit@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_lockit_dtor as *const ()) },
    Export { name: "?_Lockit_dtor@_Lockit@std@@SAXH@Z", ptr: Ptr(msvcm_lockit_dtor_static as *const ()) },
    Export { name: "?_Mbrtowc@@YAHPEAGPEBD_KPEAHPEBU_Cvtvec@@@Z", ptr: Ptr(msvcm_mbrtowc as *const ()) },
    Export { name: "?_Mbrtowc@@YAHPEA_WPEBD_KPEAHPEBU_Cvtvec@@@Z", ptr: Ptr(msvcm_mbrtowc as *const ()) },
    Export { name: "?_Mtxdst@@YAXPEAU_RTL_CRITICAL_SECTION@@@Z", ptr: Ptr(msvcm_mtxdst as *const ()) },
    Export { name: "?_Mtxinit@@YAXPEAU_RTL_CRITICAL_SECTION@@@Z", ptr: Ptr(msvcm_mtxinit as *const ()) },
    Export { name: "?_Mtxlock@@YAXPEAU_RTL_CRITICAL_SECTION@@@Z", ptr: Ptr(msvcm_mtxlock as *const ()) },
    Export { name: "?_Mtxunlock@@YAXPEAU_RTL_CRITICAL_SECTION@@@Z", ptr: Ptr(msvcm_mtxunlock as *const ()) },
    Export { name: "?_Mutex_Lock@_Mutex@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_mutex_lock as *const ()) },
    Export { name: "?_Mutex_Unlock@_Mutex@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_mutex_unlock as *const ()) },
    Export { name: "?_Mutex_ctor@_Mutex@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_mutex_ctor as *const ()) },
    Export { name: "?_Mutex_dtor@_Mutex@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_mutex_dtor as *const ()) },
    Export { name: "?_Nomemory@std@@YAXXZ", ptr: Ptr(msvcm_throw_nomemory as *const ()) },
    Export { name: "?_Once@@YAXPEAJP6AXXZ@Z", ptr: Ptr(msvcm_once as *const ()) },
    Export { name: "?_Sync_func@ios_base@std@@CAAEA_NXZ", ptr: Ptr(msvcm_sync_func as *const ()) },
    Export { name: "?_Wcrtomb@@YAHPEADGPEAHPEBU_Cvtvec@@@Z", ptr: Ptr(msvcm_wcrtomb as *const ()) },
    Export { name: "?_Wcrtomb@@YAHPEAD_WPEAHPEBU_Cvtvec@@@Z", ptr: Ptr(msvcm_wcrtomb as *const ()) },
    Export { name: "?__Wcrtomb_lk@@YAHPEAD_WPEAHPEBU_Cvtvec@@@Z", ptr: Ptr(msvcm_wcrtomb as *const ()) },
    Export { name: "?_Xinvarg@_String_base@std@@SAXXZ", ptr: Ptr(msvcm_throw_nomemory as *const ()) },
    Export { name: "?_Xlen@_String_base@std@@SAXXZ", ptr: Ptr(msvcm_throw_nomemory as *const ()) },
    Export { name: "?_Xran@_String_base@std@@SAXXZ", ptr: Ptr(msvcm_throw_nomemory as *const ()) },
    Export { name: "?__get_default_appdomain@@YAJPEAPEAUIUnknown@@@Z", ptr: Ptr(msvcm_get_default_appdomain as *const ()) },
    Export { name: "?__query_new_handler_m@@YAP6MH_K@ZXZ", ptr: Ptr(msvcm_query_new_handler_m as *const ()) },
    Export { name: "?__release_appdomain@@YAXPEAUIUnknown@@@Z", ptr: Ptr(msvcm_release_appdomain as *const ()) },
    Export { name: "?_beginthread@@YA_KP6MXPEAX@ZI0@Z", ptr: Ptr(crate::ucrt::runtime::_beginthread as *const ()) },
    Export { name: "?_beginthreadex@@YA_KPEAXIP6MI0@Z0IPEAI@Z", ptr: Ptr(crate::ucrt::runtime::_beginthreadex as *const ()) },
    Export { name: "?_set_invalid_parameter_handler@@YAP6AXPEB_W00I_K@ZH@Z", ptr: Ptr(msvcm_set_invalid_param_handler_int as *const ()) },
    Export { name: "?_set_invalid_parameter_handler@@YAP6MXPEB_W00I_K@ZP6MX000I1@Z@Z", ptr: Ptr(msvcm_set_invalid_param_handler as *const ()) },
    Export { name: "?_set_new_handler@@YAP6MH_K@ZP6MH0@Z@Z", ptr: Ptr(msvcm_set_new_handler as *const ()) },
    Export { name: "?_set_purecall_handler@@YAP6AXXZH@Z", ptr: Ptr(msvcm_set_purecall_handler_int as *const ()) },
    Export { name: "?_set_purecall_handler@@YAP6MXXZP6MXXZ@Z", ptr: Ptr(_set_purecall_handler as *const ()) },
    Export { name: "?_uncaught_exception_m@std@@YA_NXZ", ptr: Ptr(__uncaught_exception as *const ()) },
    Export { name: "?set_new_handler@std@@YAP6MXXZP6MXXZ@Z", ptr: Ptr(msvcm_set_new_handler as *const ()) },
    Export { name: "?set_terminate@@YAP6MXXZP6MXXZ@Z", ptr: Ptr(msvcm_set_terminate as *const ()) },
    Export { name: "?set_unexpected@@YAP6MXXZP6MXXZ@Z", ptr: Ptr(msvcm_set_unexpected as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msvcm90_exports_and_forwarding() {
        unsafe {
            assert_ne!(wctype(b"alpha\0".as_ptr()), 0);
            let tl = wctrans(b"tolower\0".as_ptr());
            assert_eq!(towctrans(b'Z' as u16, tl), b'z' as u16);
            __setusermatherr_m(std::ptr::null_mut());
            assert!(EXTRA_EXPORTS.iter().any(|e| e.name.contains("DoDllLanguageSupportValidation")));
            assert!(EXTRA_EXPORTS.iter().any(|e| e.name.contains("RegisterModuleUninitializer")));
        }
    }
}
