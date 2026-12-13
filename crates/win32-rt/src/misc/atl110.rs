// Ported from Wine 11.23 dlls/atl110/ & dlls/atl/ (LGPL-2.1-or-later)
//! `atl110.dll` — Active Template Library (ATL 11.0) runtime.
//!
//! Shares core COM/ActiveX/Registrar/GDI helpers with [`super::atl`] and
//! implements ATL 7.0–11.0 module primitives (`AtlComModule*`, `AtlWinModule*`,
//! `AtlModuleAddTermFunc`/`AtlCallTermFunc`, `AtlCreateRegistrar`,
//! `AtlUpdateRegistryFromResourceD`, `AtlLoadTypeLib`, `AtlRegisterTypeLib`,
//! `AtlAxCreateControlLic*`, `AtlSetPerUserRegistration`/`AtlGetPerUserRegistration`).

use super::atl::persist;
use super::atl::{
    ATL_VER_110, AtlCatMapEntry, AtlComModule70, AtlCreateWndData, AtlModule70, AtlRegMapEntry,
    AtlTermFuncElem, AtlWinModule70, AtlWndClassInfoA, AtlWndClassInfoW, CS_DBLCLKS,
    CS_GLOBALCLASS, atl_ax_create_control_lic_ex_impl, atl_ax_win_init_with_names,
    atl_create_registrar_impl, atl_load_typelib_impl, atl_register_typelib_impl,
    atl_register_wnd_class_info_a_impl, atl_register_wnd_class_info_w_impl,
    atl_update_registry_from_resource_d_impl,
};
use crate::com::{Guid, IID_IUnknown, com_call_qi, com_call_release, read_guid, write_null_out};
use crate::kernel32::module::GetModuleHandleW;
use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
use crate::sync::{
    DeleteCriticalSection, EnterCriticalSection, InitializeCriticalSection, LeaveCriticalSection,
};
use crate::types::*;
use crate::user32::ATOM;
use crate::user32::class::{
    RegisterClassExA, RegisterClassExW, UnregisterClassW, WNDCLASSEX,
};
use crate::{Export, Ptr};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

static PER_USER_REGISTRATION: AtomicBool = AtomicBool::new(false);

pub static ORDINALS: &[(u16, &str)] = &[
    (10, "AtlAdvise"),
    (11, "AtlUnadvise"),
    (12, "AtlFreeMarshalStream"),
    (13, "AtlMarshalPtrInProc"),
    (14, "AtlUnmarshalPtr"),
    (15, "AtlComModuleGetClassObject"),
    (17, "AtlComModuleRegisterClassObjects"),
    (19, "AtlRegisterTypeLib"),
    (20, "AtlComModuleRevokeClassObjects"),
    (22, "AtlComModuleUnregisterServer"),
    (23, "AtlUpdateRegistryFromResourceD"),
    (24, "AtlWaitWithMessageLoop"),
    (25, "AtlSetErrorInfo"),
    (26, "AtlCreateTargetDC"),
    (27, "AtlHiMetricToPixel"),
    (28, "AtlPixelToHiMetric"),
    (29, "AtlDevModeW2A"),
    (30, "AtlComPtrAssign"),
    (31, "AtlComQIPtrAssign"),
    (32, "AtlInternalQueryInterface"),
    (34, "AtlGetVersion"),
    (35, "AtlAxDialogBoxW"),
    (36, "AtlAxDialogBoxA"),
    (37, "AtlAxCreateDialogW"),
    (38, "AtlAxCreateDialogA"),
    (39, "AtlAxCreateControl"),
    (40, "AtlAxCreateControlEx"),
    (41, "AtlAxAttachControl"),
    (42, "AtlAxWinInit"),
    (43, "AtlWinModuleAddCreateWndData"),
    (44, "AtlWinModuleExtractCreateWndData"),
    (45, "AtlWinModuleRegisterWndClassInfoW"),
    (46, "AtlWinModuleRegisterWndClassInfoA"),
    (47, "AtlAxGetControl"),
    (48, "AtlAxGetHost"),
    (49, "AtlRegisterClassCategoriesHelper"),
    (50, "AtlIPersistStreamInit_Load"),
    (51, "AtlIPersistStreamInit_Save"),
    (52, "AtlIPersistPropertyBag_Load"),
    (53, "AtlIPersistPropertyBag_Save"),
    (54, "AtlGetObjectSourceInterface"),
    (56, "AtlLoadTypeLib"),
    (58, "AtlModuleAddTermFunc"),
    (59, "AtlAxCreateControlLic"),
    (60, "AtlAxCreateControlLicEx"),
    (61, "AtlCreateRegistrar"),
    (62, "AtlWinModuleRegisterClassExW"),
    (63, "AtlWinModuleRegisterClassExA"),
    (64, "AtlCallTermFunc"),
    (65, "AtlWinModuleInit"),
    (66, "AtlWinModuleTerm"),
    (67, "AtlSetPerUserRegistration"),
    (68, "AtlGetPerUserRegistration"),
];

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "AtlAdvise", ptr: Ptr(super::atl::AtlAdvise as *const ()) },
    Export { name: "AtlUnadvise", ptr: Ptr(super::atl::AtlUnadvise as *const ()) },
    Export { name: "AtlFreeMarshalStream", ptr: Ptr(super::atl::AtlFreeMarshalStream as *const ()) },
    Export { name: "AtlMarshalPtrInProc", ptr: Ptr(super::atl::AtlMarshalPtrInProc as *const ()) },
    Export { name: "AtlUnmarshalPtr", ptr: Ptr(super::atl::AtlUnmarshalPtr as *const ()) },
    Export { name: "AtlWaitWithMessageLoop", ptr: Ptr(super::atl::AtlWaitWithMessageLoop as *const ()) },
    Export { name: "AtlSetErrorInfo", ptr: Ptr(super::atl::AtlSetErrorInfo as *const ()) },
    Export { name: "AtlCreateTargetDC", ptr: Ptr(super::atl::AtlCreateTargetDC as *const ()) },
    Export { name: "AtlHiMetricToPixel", ptr: Ptr(super::atl::AtlHiMetricToPixel as *const ()) },
    Export { name: "AtlPixelToHiMetric", ptr: Ptr(super::atl::AtlPixelToHiMetric as *const ()) },
    Export { name: "AtlDevModeW2A", ptr: Ptr(super::atl::AtlDevModeW2A as *const ()) },
    Export { name: "AtlComPtrAssign", ptr: Ptr(super::atl::AtlComPtrAssign as *const ()) },
    Export { name: "AtlComQIPtrAssign", ptr: Ptr(super::atl::AtlComQIPtrAssign as *const ()) },
    Export { name: "AtlInternalQueryInterface", ptr: Ptr(super::atl::AtlInternalQueryInterface as *const ()) },
    Export { name: "AtlAxDialogBoxW", ptr: Ptr(super::atl::AtlAxDialogBoxW as *const ()) },
    Export { name: "AtlAxDialogBoxA", ptr: Ptr(super::atl::AtlAxDialogBoxA as *const ()) },
    Export { name: "AtlAxCreateDialogW", ptr: Ptr(super::atl::AtlAxCreateDialogW as *const ()) },
    Export { name: "AtlAxCreateDialogA", ptr: Ptr(super::atl::AtlAxCreateDialogA as *const ()) },
    Export { name: "AtlAxCreateControl", ptr: Ptr(super::atl::AtlAxCreateControl as *const ()) },
    Export { name: "AtlAxCreateControlEx", ptr: Ptr(super::atl::AtlAxCreateControlEx as *const ()) },
    Export { name: "AtlAxAttachControl", ptr: Ptr(super::atl::AtlAxAttachControl as *const ()) },
    Export { name: "AtlAxGetControl", ptr: Ptr(super::atl::AtlAxGetControl as *const ()) },
    Export { name: "AtlAxGetHost", ptr: Ptr(super::atl::AtlAxGetHost as *const ()) },
    Export { name: "AtlRegisterClassCategoriesHelper", ptr: Ptr(super::atl::AtlRegisterClassCategoriesHelper as *const ()) },
    Export { name: "AtlGetObjectSourceInterface", ptr: Ptr(super::atl::AtlGetObjectSourceInterface as *const ()) },
];

// ---------------------------------------------------------------------------
// ATL 11.0 Version, AxWin, Registrar & TypeLib Exports
// ---------------------------------------------------------------------------

// ATL 10 and later use the expanded ATL_PROPMAP_ENTRY layout.
pub unsafe extern "win64" fn AtlIPersistStreamInit_Load(
    p_stm: *mut c_void,
    p_map: *const c_void,
    p_this: *mut c_void,
    p_unk: *mut c_void,
) -> HRESULT {
    persist::stream_load(ATL_VER_110, p_stm, p_map, p_this, p_unk)
}

pub unsafe extern "win64" fn AtlIPersistStreamInit_Save(
    p_stm: *mut c_void,
    f_clear_dirty: BOOL,
    p_map: *const c_void,
    p_this: *mut c_void,
    p_unk: *mut c_void,
) -> HRESULT {
    persist::stream_save(ATL_VER_110, p_stm, f_clear_dirty, p_map, p_this, p_unk)
}

pub unsafe extern "win64" fn AtlIPersistPropertyBag_Load(
    p_prop_bag: *mut c_void,
    p_error_log: *mut c_void,
    p_map: *const c_void,
    p_this: *mut c_void,
    p_unk: *mut c_void,
) -> HRESULT {
    persist::bag_load(ATL_VER_110, p_prop_bag, p_error_log, p_map, p_this, p_unk)
}

pub unsafe extern "win64" fn AtlIPersistPropertyBag_Save(
    p_prop_bag: *mut c_void,
    f_clear_dirty: BOOL,
    f_save_all: BOOL,
    p_map: *const c_void,
    p_this: *mut c_void,
    p_unk: *mut c_void,
) -> HRESULT {
    persist::bag_save(ATL_VER_110, p_prop_bag, f_clear_dirty, f_save_all, p_map, p_this, p_unk)
}

pub unsafe extern "win64" fn AtlGetVersion(_reserved: *mut c_void) -> DWORD {
    ATL_VER_110
}

pub unsafe extern "win64" fn AtlAxWinInit() -> BOOL {
    atl_ax_win_init_with_names(
        &["AtlAxWin110", "AtlAxWinLic110"],
        CS_GLOBALCLASS | CS_DBLCLKS,
    )
}

pub unsafe extern "win64" fn AtlAxCreateControlLic(
    lp_trics_data: LPCWSTR,
    hwnd: HWND,
    stream: *mut c_void,
    container: *mut *mut c_void,
    lic: LPCWSTR,
) -> HRESULT {
    atl_ax_create_control_lic_ex_impl(
        lp_trics_data,
        hwnd,
        stream,
        container,
        std::ptr::null_mut(),
        std::ptr::null(),
        std::ptr::null_mut(),
        lic,
    )
}

pub unsafe extern "win64" fn AtlAxCreateControlLicEx(
    lp_trics_data: LPCWSTR,
    hwnd: HWND,
    stream: *mut c_void,
    container: *mut *mut c_void,
    control: *mut *mut c_void,
    iid_sink: *const Guid,
    punk_sink: *mut c_void,
    lic: LPCWSTR,
) -> HRESULT {
    atl_ax_create_control_lic_ex_impl(
        lp_trics_data,
        hwnd,
        stream,
        container,
        control,
        iid_sink,
        punk_sink,
        lic,
    )
}

pub unsafe extern "win64" fn AtlCreateRegistrar(ret: *mut *mut c_void) -> HRESULT {
    atl_create_registrar_impl(ret)
}

pub unsafe extern "win64" fn AtlUpdateRegistryFromResourceD(
    inst: HINSTANCE,
    res: LPCWSTR,
    b_register: BOOL,
    p_map_entries: *const AtlRegMapEntry,
    p_reg: *mut c_void,
) -> HRESULT {
    atl_update_registry_from_resource_d_impl(inst, res, b_register, p_map_entries, p_reg)
}

pub unsafe extern "win64" fn AtlLoadTypeLib(
    inst: HINSTANCE,
    lpsz_index: LPCWSTR,
    pbstr_path: *mut *mut u16,
    pp_typelib: *mut *mut c_void,
) -> HRESULT {
    atl_load_typelib_impl(inst, lpsz_index, pbstr_path, pp_typelib)
}

pub unsafe extern "win64" fn AtlRegisterTypeLib(inst: HINSTANCE, index: LPCWSTR) -> HRESULT {
    atl_register_typelib_impl(inst, index)
}

pub unsafe extern "win64" fn AtlSetPerUserRegistration(b_enable: u8) -> HRESULT {
    PER_USER_REGISTRATION.store(b_enable != 0, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn AtlGetPerUserRegistration(pb_enabled: *mut u8) -> HRESULT {
    if pb_enabled.is_null() {
        return E_POINTER;
    }
    let v = u8::from(PER_USER_REGISTRATION.load(Ordering::Acquire));
    std::ptr::write_unaligned(pb_enabled, v);
    S_OK
}

// ---------------------------------------------------------------------------
// ATL 7.0–11.0 Termination Callbacks
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn AtlModuleAddTermFunc(
    p_m: *mut AtlModule70,
    p_func: usize,
    dw: usize,
) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let node = crate::ucrt::heap::malloc(std::mem::size_of::<AtlTermFuncElem>())
        as *mut AtlTermFuncElem;
    if node.is_null() {
        return E_OUTOFMEMORY;
    }
    let head = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).p_term_funcs));
    std::ptr::write_unaligned(
        node,
        AtlTermFuncElem {
            p_func,
            dw,
            p_next: head,
        },
    );
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).p_term_funcs), node);
    S_OK
}

pub unsafe extern "win64" fn AtlCallTermFunc(p_m: *mut AtlModule70) {
    if p_m.is_null() {
        return;
    }
    let mut iter = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).p_term_funcs));
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).p_term_funcs), std::ptr::null_mut());
    while !iter.is_null() {
        let elem = std::ptr::read_unaligned(iter);
        if elem.p_func != 0 {
            let _ = crate::call_guest8(elem.p_func, elem.dw as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        let next = elem.p_next;
        crate::ucrt::heap::free(iter as *mut c_void);
        iter = next;
    }
}

// ---------------------------------------------------------------------------
// ATL 7.0–11.0 WinModule Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn AtlWinModuleInit(winmod: *mut AtlWinModule70) -> HRESULT {
    if winmod.is_null() {
        return E_INVALIDARG;
    }
    let cb = std::ptr::read_unaligned(std::ptr::addr_of!((*winmod).cb_size)) as usize;
    if cb != std::mem::size_of::<AtlWinModule70>() {
        return E_INVALIDARG;
    }
    InitializeCriticalSection(std::ptr::addr_of_mut!((*winmod).cs_window_create));
    std::ptr::write_unaligned(
        std::ptr::addr_of_mut!((*winmod).p_create_wnd_list),
        std::ptr::null_mut(),
    );
    S_OK
}

pub unsafe extern "win64" fn AtlWinModuleTerm(
    winmod: *mut AtlWinModule70,
    h_inst: HINSTANCE,
) -> HRESULT {
    if winmod.is_null() {
        return E_INVALIDARG;
    }
    let atoms_ptr = std::ptr::read_unaligned(std::ptr::addr_of!((*winmod).atoms_ptr));
    let atoms_size = std::ptr::read_unaligned(std::ptr::addr_of!((*winmod).atoms_size));
    if !atoms_ptr.is_null() && atoms_size > 0 {
        for i in 0..(atoms_size as usize) {
            let atom = std::ptr::read_unaligned(atoms_ptr.add(i));
            if atom != 0 {
                let _ = UnregisterClassW((atom as usize) as LPCWSTR, h_inst);
            }
        }
        crate::ucrt::heap::free(atoms_ptr as *mut c_void);
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*winmod).atoms_ptr), std::ptr::null_mut());
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*winmod).atoms_size), 0);
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*winmod).atoms_alloc), 0);
    }
    DeleteCriticalSection(std::ptr::addr_of_mut!((*winmod).cs_window_create));
    S_OK
}

pub unsafe extern "win64" fn AtlWinModuleAddCreateWndData(
    p_m: *mut AtlWinModule70,
    p_data: *mut AtlCreateWndData,
    pv_object: *mut c_void,
) {
    if p_m.is_null() || p_data.is_null() {
        return;
    }
    let tid = crate::kernel32::threads::GetCurrentThreadId();
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_data).p_this), pv_object);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_data).thread_id), tid);

    let cs = std::ptr::addr_of_mut!((*p_m).cs_window_create);
    EnterCriticalSection(cs);
    let head = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).p_create_wnd_list));
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_data).p_next), head);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).p_create_wnd_list), p_data);
    LeaveCriticalSection(cs);
}

pub unsafe extern "win64" fn AtlWinModuleExtractCreateWndData(
    winmod: *mut AtlWinModule70,
) -> *mut c_void {
    if winmod.is_null() {
        return std::ptr::null_mut();
    }
    let tid = crate::kernel32::threads::GetCurrentThreadId();
    let cs = std::ptr::addr_of_mut!((*winmod).cs_window_create);
    EnterCriticalSection(cs);
    let mut prev: *mut AtlCreateWndData = std::ptr::null_mut();
    let mut iter = std::ptr::read_unaligned(std::ptr::addr_of!((*winmod).p_create_wnd_list));
    let mut ret = std::ptr::null_mut();
    while !iter.is_null() {
        let cur = std::ptr::read_unaligned(iter);
        if cur.thread_id == tid {
            if prev.is_null() {
                std::ptr::write_unaligned(
                    std::ptr::addr_of_mut!((*winmod).p_create_wnd_list),
                    cur.p_next,
                );
            } else {
                std::ptr::write_unaligned(std::ptr::addr_of_mut!((*prev).p_next), cur.p_next);
            }
            ret = cur.p_this;
            break;
        }
        prev = iter;
        iter = cur.p_next;
    }
    LeaveCriticalSection(cs);
    ret
}

unsafe fn win_module_record_atom(winmod: *mut AtlWinModule70, atom: ATOM) {
    if winmod.is_null() || atom == 0 {
        return;
    }
    let cs = std::ptr::addr_of_mut!((*winmod).cs_window_create);
    EnterCriticalSection(cs);
    let mut ptr = std::ptr::read_unaligned(std::ptr::addr_of!((*winmod).atoms_ptr));
    let size = std::ptr::read_unaligned(std::ptr::addr_of!((*winmod).atoms_size));
    let mut alloc = std::ptr::read_unaligned(std::ptr::addr_of!((*winmod).atoms_alloc));
    if size >= alloc {
        let new_alloc = if alloc <= 0 { 8 } else { alloc * 2 };
        let new_ptr = crate::ucrt::heap::realloc(
            ptr as *mut c_void,
            (new_alloc as usize) * std::mem::size_of::<ATOM>(),
        ) as *mut ATOM;
        if !new_ptr.is_null() {
            ptr = new_ptr;
            alloc = new_alloc;
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*winmod).atoms_ptr), ptr);
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*winmod).atoms_alloc), alloc);
        }
    }
    if !ptr.is_null() && size < alloc {
        std::ptr::write_unaligned(ptr.add(size as usize), atom);
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*winmod).atoms_size), size + 1);
    }
    LeaveCriticalSection(cs);
}

pub unsafe extern "win64" fn AtlWinModuleRegisterClassExW(
    winmod: *mut AtlWinModule70,
    wc: *const WNDCLASSEX,
) -> ATOM {
    if wc.is_null() {
        return 0;
    }
    let atom = RegisterClassExW(wc);
    if atom != 0 {
        win_module_record_atom(winmod, atom);
    }
    atom
}

pub unsafe extern "win64" fn AtlWinModuleRegisterClassExA(
    winmod: *mut AtlWinModule70,
    wc: *const WNDCLASSEX,
) -> ATOM {
    if wc.is_null() {
        return 0;
    }
    let atom = RegisterClassExA(wc);
    if atom != 0 {
        win_module_record_atom(winmod, atom);
    }
    atom
}

pub unsafe extern "win64" fn AtlWinModuleRegisterWndClassInfoW(
    winmod: *mut AtlWinModule70,
    _base_mod: *mut c_void,
    wci: *mut AtlWndClassInfoW,
    p_proc: *mut usize,
) -> ATOM {
    let h_inst = GetModuleHandleW(std::ptr::null());
    let atom = atl_register_wnd_class_info_w_impl(h_inst, wci, p_proc);
    if atom != 0 {
        win_module_record_atom(winmod, atom);
    }
    atom
}

pub unsafe extern "win64" fn AtlWinModuleRegisterWndClassInfoA(
    winmod: *mut AtlWinModule70,
    _base_mod: *mut c_void,
    wci: *mut AtlWndClassInfoA,
    p_proc: *mut usize,
) -> ATOM {
    let h_inst = GetModuleHandleW(std::ptr::null());
    let atom = atl_register_wnd_class_info_a_impl(h_inst, wci, p_proc);
    if atom != 0 {
        win_module_record_atom(winmod, atom);
    }
    atom
}

// ---------------------------------------------------------------------------
// ATL 11.0 ComModule Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn AtlComModuleGetClassObject(
    pm: *mut AtlComModule70,
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if pm.is_null() || rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let target = std::ptr::read_unaligned(rclsid);
    let mut iter = std::ptr::read_unaligned(std::ptr::addr_of!((*pm).pp_auto_obj_map_first));
    let last = std::ptr::read_unaligned(std::ptr::addr_of!((*pm).pp_auto_obj_map_last));
    while !iter.is_null() && iter < last {
        let entry_ptr = std::ptr::read_unaligned(iter);
        if !entry_ptr.is_null() {
            let entry = std::ptr::read_unaligned(entry_ptr);
            if !entry.pclsid.is_null()
                && std::ptr::read_unaligned(entry.pclsid) == target
                && entry.pfn_get_class_object != 0
                && !entry.p_cache.is_null()
            {
                let mut p_cf =
                    std::ptr::read_unaligned(std::ptr::addr_of!((*entry.p_cache).p_cf));
                let mut hres = S_OK;
                if p_cf.is_null() {
                    hres = crate::call_guest8(
                        entry.pfn_get_class_object,
                        entry.pfn_create_instance as u64,
                        (&IID_IUnknown as *const Guid) as u64,
                        (&mut p_cf as *mut *mut c_void) as u64,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ) as HRESULT;
                    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*entry.p_cache).p_cf), p_cf);
                }
                if !p_cf.is_null() {
                    hres = com_call_qi(p_cf, riid, ppv);
                }
                return hres;
            }
        }
        iter = iter.add(1);
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn AtlComModuleRegisterClassObjects(
    module: *mut AtlComModule70,
    context: DWORD,
    flags: DWORD,
) -> HRESULT {
    if module.is_null() {
        return E_INVALIDARG;
    }
    let mut iter = std::ptr::read_unaligned(std::ptr::addr_of!((*module).pp_auto_obj_map_first));
    let last = std::ptr::read_unaligned(std::ptr::addr_of!((*module).pp_auto_obj_map_last));
    while !iter.is_null() && iter < last {
        let entry_ptr = std::ptr::read_unaligned(iter);
        if !entry_ptr.is_null() {
            let entry = std::ptr::read_unaligned(entry_ptr);
            if entry.pfn_get_class_object != 0 && !entry.pclsid.is_null() && !entry.p_cache.is_null() {
                let mut unk: *mut c_void = std::ptr::null_mut();
                let hr = crate::call_guest8(
                    entry.pfn_get_class_object,
                    entry.pfn_create_instance as u64,
                    (&IID_IUnknown as *const Guid) as u64,
                    (&mut unk as *mut *mut c_void) as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                if hr < 0 {
                    return hr;
                }
                let mut reg_id: DWORD = 0;
                let clsid_bytes = std::ptr::read_unaligned(entry.pclsid).to_bytes();
                let hr = CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    unk,
                    context,
                    flags,
                    &mut reg_id,
                );
                if !unk.is_null() {
                    com_call_release(unk);
                }
                if hr < 0 {
                    return hr;
                }
                std::ptr::write_unaligned(
                    std::ptr::addr_of_mut!((*entry.p_cache).dw_register),
                    reg_id,
                );
            }
        }
        iter = iter.add(1);
    }
    S_OK
}

pub unsafe extern "win64" fn AtlComModuleRevokeClassObjects(
    module: *mut AtlComModule70,
) -> HRESULT {
    if module.is_null() {
        return E_INVALIDARG;
    }
    let mut iter = std::ptr::read_unaligned(std::ptr::addr_of!((*module).pp_auto_obj_map_first));
    let last = std::ptr::read_unaligned(std::ptr::addr_of!((*module).pp_auto_obj_map_last));
    while !iter.is_null() && iter < last {
        let entry_ptr = std::ptr::read_unaligned(iter);
        if !entry_ptr.is_null() {
            let entry = std::ptr::read_unaligned(entry_ptr);
            if !entry.p_cache.is_null() {
                let reg_id =
                    std::ptr::read_unaligned(std::ptr::addr_of!((*entry.p_cache).dw_register));
                if reg_id != 0 {
                    let hr = CoRevokeClassObject(reg_id);
                    if hr < 0 {
                        return hr;
                    }
                    std::ptr::write_unaligned(
                        std::ptr::addr_of_mut!((*entry.p_cache).dw_register),
                        0,
                    );
                }
            }
        }
        iter = iter.add(1);
    }
    S_OK
}

pub unsafe extern "win64" fn AtlComModuleUnregisterServer(
    module: *mut AtlComModule70,
    b_reg_typelib: BOOL,
    clsid: *const Guid,
) -> HRESULT {
    if module.is_null() {
        return E_INVALIDARG;
    }
    let filter = read_guid(clsid);
    let mut iter = std::ptr::read_unaligned(std::ptr::addr_of!((*module).pp_auto_obj_map_first));
    let last = std::ptr::read_unaligned(std::ptr::addr_of!((*module).pp_auto_obj_map_last));
    while !iter.is_null() && iter < last {
        let entry_ptr = std::ptr::read_unaligned(iter);
        if !entry_ptr.is_null() {
            let entry = std::ptr::read_unaligned(entry_ptr);
            if entry.pclsid.is_null() {
                iter = iter.add(1);
                continue;
            }
            let entry_clsid = std::ptr::read_unaligned(entry.pclsid);
            if filter.is_some() && filter != Some(entry_clsid) {
                iter = iter.add(1);
                continue;
            }
            if entry.pfn_get_category_map != 0 {
                let catmap = crate::call_guest8(
                    entry.pfn_get_category_map,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as *const AtlCatMapEntry;
                if !catmap.is_null() {
                    let hr = super::atl::AtlRegisterClassCategoriesHelper(
                        entry.pclsid,
                        catmap,
                        FALSE,
                    );
                    if hr < 0 {
                        return hr;
                    }
                }
            }
            if entry.pfn_update_registry != 0 {
                let hr = crate::call_guest8(
                    entry.pfn_update_registry,
                    FALSE as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                if hr < 0 {
                    return hr;
                }
            }
        }
        iter = iter.add(1);
    }
    if b_reg_typelib != 0 {
        let hinst_tlb = std::ptr::read_unaligned(std::ptr::addr_of!((*module).h_inst_typelib));
        return super::atl::atl_unregister_typelib_impl(hinst_tlb, std::ptr::null());
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static TERM_ARG: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn test_term_cb(dw: usize) {
        TERM_ARG.store(dw, Ordering::SeqCst);
    }

    #[test]
    fn atl110_version_per_user_and_win_module() {
        unsafe {
            assert_eq!(AtlGetVersion(std::ptr::null_mut()), ATL_VER_110);

            let mut enabled = 99u8;
            assert_eq!(AtlSetPerUserRegistration(1), S_OK);
            assert_eq!(AtlGetPerUserRegistration(&mut enabled), S_OK);
            assert_eq!(enabled, 1);
            assert_eq!(AtlSetPerUserRegistration(0), S_OK);
            assert_eq!(AtlGetPerUserRegistration(&mut enabled), S_OK);
            assert_eq!(enabled, 0);

            let mut wm: AtlWinModule70 = std::mem::zeroed();
            wm.cb_size = std::mem::size_of::<AtlWinModule70>() as u32;
            assert_eq!(AtlWinModuleInit(&mut wm), S_OK);

            let mut data: AtlCreateWndData = std::mem::zeroed();
            let obj = 0x1234_5678usize as *mut c_void;
            AtlWinModuleAddCreateWndData(&mut wm, &mut data, obj);
            assert_eq!(AtlWinModuleExtractCreateWndData(&mut wm), obj);
            assert!(AtlWinModuleExtractCreateWndData(&mut wm).is_null());
            assert_eq!(AtlWinModuleTerm(&mut wm, std::ptr::null_mut()), S_OK);
        }
    }

    #[test]
    fn atl110_term_func_and_registrar() {
        unsafe {
            let mut m: AtlModule70 = std::mem::zeroed();
            m.cb_size = std::mem::size_of::<AtlModule70>() as u32;
            TERM_ARG.store(0, Ordering::SeqCst);
            assert_eq!(
                AtlModuleAddTermFunc(&mut m, test_term_cb as *const () as usize, 0xBEEF),
                S_OK
            );
            AtlCallTermFunc(&mut m);
            assert_eq!(TERM_ARG.load(Ordering::SeqCst), 0xBEEF);

            let mut reg: *mut c_void = std::ptr::null_mut();
            assert_eq!(AtlCreateRegistrar(&mut reg), S_OK);
            assert!(!reg.is_null());
            com_call_release(reg);
        }
    }
}
