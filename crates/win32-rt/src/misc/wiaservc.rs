// Ported from Wine 11.23 dlls/wiaservc/ and include/wia_lh.idl (LGPL-2.1-or-later)
//! `wiaservc.dll`: Windows Image Acquisition (WIA) Service & Minidriver Helper Library.
//!
//! Exports `DllGetClassObject` (`CLSID_WiaDevMgr` / `CLSID_WiaDevMgr2`),
//! `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`, `ServiceMain`,
//! functional `IWiaDevMgr`, `IWiaDevMgr2`, and `IEnumWIA_DEV_INFO` COM objects,
//! plus all 54 `wias*` WIA minidriver helper exports (routing float-taking
//! exports via `crate::win64_bridge!` + `EXTRA_EXPORTS` for exact Win64 XMM ABI).

#![allow(non_snake_case)]

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::types::*;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

// Float-taking `wias*` exports use `crate::win64_bridge!` + `EXTRA_EXPORTS`
// so `f32` arguments are marshaled from Win64 XMM/stack slots accurately on ARM64.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "wiasWritePropFloat",
        ptr: crate::Ptr(crate::bridge_entry!(wias_write_prop_float_impl)),
    },
    crate::Export {
        name: "wiasSetValidListFloat",
        ptr: crate::Ptr(crate::bridge_entry!(wias_set_valid_list_float_impl)),
    },
    crate::Export {
        name: "wiasSetValidRangeFloat",
        ptr: crate::Ptr(crate::bridge_entry!(wias_set_valid_range_float_impl)),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// GUIDs & constants from include/wia_lh.idl and include/wiadef.h.
pub const CLSID_WiaDevMgr: Guid = guid("a1f4e726-8cf1-11d1-bf92-0060081ed811");
pub const CLSID_WiaDevMgr2: Guid = guid("b6c292bc-7c88-41ee-8b54-8ec92617e599");
pub const IID_IWiaDevMgr: Guid = guid("5eb2502a-8cf1-11d1-bf92-0060081ed811");
pub const IID_IWiaDevMgr2: Guid = guid("79c07cf1-cbdd-41ee-8ec3-f00080cada7a");
pub const IID_IEnumWIA_DEV_INFO: Guid = guid("5e38b83c-8cf1-11d1-bf92-0060081ed811");

pub const WIA_DEVINFO_ENUM_ALL: LONG = 0x0000_000F;
pub const WIA_DEVINFO_ENUM_LOCAL: LONG = 0x0000_0010;

/// `MAKE_HRESULT(SEVERITY_ERROR, FACILITY_WIA (33), 21)` = `0x80210015`.
pub const WIA_S_NO_DEVICE_AVAILABLE: HRESULT = 0x8021_0015u32 as HRESULT;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static SERVICE_STARTED: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
// IEnumWIA_DEV_INFO COM object (8-slot vtable, empty device enumerator)
// ---------------------------------------------------------------------------

struct EnumWiaDevInfo;

impl Drop for EnumWiaDevInfo {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn new_enum_wia_dev_info() -> *mut ComObj<EnumWiaDevInfo> {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(enum_wia_dev_info_vtable(), EnumWiaDevInfo)
}

unsafe extern "win64" fn enum_dev_info_qi(
    this: *mut ComObj<EnumWiaDevInfo>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumWIA_DEV_INFO])
}

unsafe extern "win64" fn enum_dev_info_next(
    _this: *mut ComObj<EnumWiaDevInfo>,
    celt: ULONG,
    rgelt: *mut *mut c_void,
    pcelt_fetched: *mut ULONG,
) -> HRESULT {
    if !pcelt_fetched.is_null() {
        ptr::write_unaligned(pcelt_fetched, 0);
    }
    if celt > 0 && rgelt.is_null() {
        return E_POINTER;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    if celt == 0 { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn enum_dev_info_skip(
    _this: *mut ComObj<EnumWiaDevInfo>,
    celt: ULONG,
) -> HRESULT {
    if celt == 0 { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn enum_dev_info_reset(_this: *mut ComObj<EnumWiaDevInfo>) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn enum_dev_info_clone(
    _this: *mut ComObj<EnumWiaDevInfo>,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    let cloned = new_enum_wia_dev_info();
    ptr::write_unaligned(pp_enum, cloned as *mut c_void);
    S_OK
}

unsafe extern "win64" fn enum_dev_info_get_count(
    _this: *mut ComObj<EnumWiaDevInfo>,
    count: *mut ULONG,
) -> HRESULT {
    if count.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(count, 0);
    S_OK
}

fn enum_wia_dev_info_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            enum_dev_info_qi as *const () as usize,
            com_add_ref::<EnumWiaDevInfo> as *const () as usize,
            com_release::<EnumWiaDevInfo> as *const () as usize,
            enum_dev_info_next as *const () as usize,
            enum_dev_info_skip as *const () as usize,
            enum_dev_info_reset as *const () as usize,
            enum_dev_info_clone as *const () as usize,
            enum_dev_info_get_count as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IWiaDevMgr COM object (12-slot vtable, include/wia_lh.idl)
// ---------------------------------------------------------------------------

struct WiaDevMgr;

impl Drop for WiaDevMgr {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn wiadevmgr_qi(
    this: *mut ComObj<WiaDevMgr>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWiaDevMgr])
}

unsafe extern "win64" fn wiadevmgr_enum_device_info(
    _this: *mut ComObj<WiaDevMgr>,
    _flag: LONG,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    let e = new_enum_wia_dev_info();
    ptr::write_unaligned(pp_enum, e as *mut c_void);
    S_OK
}

unsafe extern "win64" fn wiadevmgr_create_device(
    _this: *mut ComObj<WiaDevMgr>,
    bstr_device_id: LPWSTR,
    pp_wia_item_root: *mut *mut c_void,
) -> HRESULT {
    if !pp_wia_item_root.is_null() {
        write_null_out(pp_wia_item_root);
    }
    if pp_wia_item_root.is_null() {
        return E_POINTER;
    }
    if bstr_device_id.is_null() {
        return E_INVALIDARG;
    }
    WIA_S_NO_DEVICE_AVAILABLE
}

unsafe extern "win64" fn wiadevmgr_select_device_dlg(
    _this: *mut ComObj<WiaDevMgr>,
    _hwnd_parent: HWND,
    _device_type: LONG,
    _flags: LONG,
    pbstr_device_id: *mut LPWSTR,
    pp_item_root: *mut *mut c_void,
) -> HRESULT {
    if pbstr_device_id.is_null() && pp_item_root.is_null() {
        return E_POINTER;
    }
    if !pbstr_device_id.is_null() {
        ptr::write_unaligned(pbstr_device_id, ptr::null_mut());
    }
    if !pp_item_root.is_null() {
        write_null_out(pp_item_root);
    }
    WIA_S_NO_DEVICE_AVAILABLE
}

unsafe extern "win64" fn wiadevmgr_select_device_dlg_id(
    _this: *mut ComObj<WiaDevMgr>,
    _hwnd_parent: HWND,
    _device_type: LONG,
    _flags: LONG,
    pbstr_device_id: *mut LPWSTR,
) -> HRESULT {
    if pbstr_device_id.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(pbstr_device_id, ptr::null_mut());
    WIA_S_NO_DEVICE_AVAILABLE
}

unsafe extern "win64" fn wiadevmgr_get_image_dlg(
    _this: *mut ComObj<WiaDevMgr>,
    _hwnd_parent: HWND,
    _device_type: LONG,
    _flags: LONG,
    _intent: LONG,
    _item_root: *mut c_void,
    _bstr_filename: LPWSTR,
    _pguid_format: *mut Guid,
) -> HRESULT {
    WIA_S_NO_DEVICE_AVAILABLE
}

unsafe extern "win64" fn wiadevmgr_register_event_callback_program(
    _this: *mut ComObj<WiaDevMgr>,
    _flags: LONG,
    _bstr_device_id: LPWSTR,
    _p_event_guid: *const Guid,
    _bstr_commandline: LPWSTR,
    _bstr_name: LPWSTR,
    _bstr_description: LPWSTR,
    _bstr_icon: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn wiadevmgr_register_event_callback_interface(
    _this: *mut ComObj<WiaDevMgr>,
    _flags: LONG,
    _bstr_device_id: LPWSTR,
    _p_event_guid: *const Guid,
    _p_callback: *mut c_void,
    p_event_object: *mut *mut c_void,
) -> HRESULT {
    if !p_event_object.is_null() {
        write_null_out(p_event_object);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn wiadevmgr_register_event_callback_clsid(
    _this: *mut ComObj<WiaDevMgr>,
    _flags: LONG,
    _bstr_device_id: LPWSTR,
    _p_event_guid: *const Guid,
    _p_clsid: *const Guid,
    _bstr_name: LPWSTR,
    _bstr_description: LPWSTR,
    _bstr_icon: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn wiadevmgr_add_device_dlg(
    _this: *mut ComObj<WiaDevMgr>,
    _hwnd_parent: HWND,
    _flags: LONG,
) -> HRESULT {
    E_NOTIMPL
}

fn wiadevmgr_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            wiadevmgr_qi as *const () as usize,
            com_add_ref::<WiaDevMgr> as *const () as usize,
            com_release::<WiaDevMgr> as *const () as usize,
            wiadevmgr_enum_device_info as *const () as usize,
            wiadevmgr_create_device as *const () as usize,
            wiadevmgr_select_device_dlg as *const () as usize,
            wiadevmgr_select_device_dlg_id as *const () as usize,
            wiadevmgr_get_image_dlg as *const () as usize,
            wiadevmgr_register_event_callback_program as *const () as usize,
            wiadevmgr_register_event_callback_interface as *const () as usize,
            wiadevmgr_register_event_callback_clsid as *const () as usize,
            wiadevmgr_add_device_dlg as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IWiaDevMgr2 COM object (11-slot vtable, include/wia_lh.idl)
// ---------------------------------------------------------------------------

struct WiaDevMgr2;

impl Drop for WiaDevMgr2 {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn wiadevmgr2_qi(
    this: *mut ComObj<WiaDevMgr2>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWiaDevMgr2])
}

unsafe extern "win64" fn wiadevmgr2_enum_device_info(
    _this: *mut ComObj<WiaDevMgr2>,
    _flags: LONG,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    let e = new_enum_wia_dev_info();
    ptr::write_unaligned(pp_enum, e as *mut c_void);
    S_OK
}

unsafe extern "win64" fn wiadevmgr2_create_device(
    _this: *mut ComObj<WiaDevMgr2>,
    _flags: LONG,
    bstr_device_id: LPWSTR,
    pp_wia_item2_root: *mut *mut c_void,
) -> HRESULT {
    if !pp_wia_item2_root.is_null() {
        write_null_out(pp_wia_item2_root);
    }
    if pp_wia_item2_root.is_null() {
        return E_POINTER;
    }
    if bstr_device_id.is_null() {
        return E_INVALIDARG;
    }
    WIA_S_NO_DEVICE_AVAILABLE
}

unsafe extern "win64" fn wiadevmgr2_select_device_dlg(
    _this: *mut ComObj<WiaDevMgr2>,
    _hwnd_parent: HWND,
    _device_type: LONG,
    _flags: LONG,
    pbstr_device_id: *mut LPWSTR,
    pp_item_root: *mut *mut c_void,
) -> HRESULT {
    if pbstr_device_id.is_null() && pp_item_root.is_null() {
        return E_POINTER;
    }
    if !pbstr_device_id.is_null() {
        ptr::write_unaligned(pbstr_device_id, ptr::null_mut());
    }
    if !pp_item_root.is_null() {
        write_null_out(pp_item_root);
    }
    WIA_S_NO_DEVICE_AVAILABLE
}

unsafe extern "win64" fn wiadevmgr2_select_device_dlg_id(
    _this: *mut ComObj<WiaDevMgr2>,
    _hwnd_parent: HWND,
    _device_type: LONG,
    _flags: LONG,
    pbstr_device_id: *mut LPWSTR,
) -> HRESULT {
    if pbstr_device_id.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(pbstr_device_id, ptr::null_mut());
    WIA_S_NO_DEVICE_AVAILABLE
}

unsafe extern "win64" fn wiadevmgr2_register_event_callback_interface(
    _this: *mut ComObj<WiaDevMgr2>,
    _flags: LONG,
    _bstr_device_id: LPWSTR,
    _p_event_guid: *const Guid,
    _p_callback: *mut c_void,
    p_event_object: *mut *mut c_void,
) -> HRESULT {
    if !p_event_object.is_null() {
        write_null_out(p_event_object);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn wiadevmgr2_register_event_callback_program(
    _this: *mut ComObj<WiaDevMgr2>,
    _flags: LONG,
    _bstr_device_id: LPWSTR,
    _p_event_guid: *const Guid,
    _bstr_full_app_name: LPWSTR,
    _bstr_cmd_arg: LPWSTR,
    _bstr_name: LPWSTR,
    _bstr_description: LPWSTR,
    _bstr_icon: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn wiadevmgr2_register_event_callback_clsid(
    _this: *mut ComObj<WiaDevMgr2>,
    _flags: LONG,
    _bstr_device_id: LPWSTR,
    _p_event_guid: *const Guid,
    _p_clsid: *const Guid,
    _bstr_name: LPWSTR,
    _bstr_description: LPWSTR,
    _bstr_icon: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn wiadevmgr2_get_image_dlg(
    _this: *mut ComObj<WiaDevMgr2>,
    _flags: LONG,
    _bstr_device_id: LPWSTR,
    _hwnd_parent: HWND,
    _bstr_folder_name: LPWSTR,
    _bstr_filename: LPWSTR,
    pl_num_files: *mut LONG,
    ppbstr_file_paths: *mut *mut LPWSTR,
    pp_item: *mut *mut c_void,
) -> HRESULT {
    if !pl_num_files.is_null() {
        ptr::write_unaligned(pl_num_files, 0);
    }
    if !ppbstr_file_paths.is_null() {
        write_null_out(ppbstr_file_paths);
    }
    if !pp_item.is_null() {
        write_null_out(pp_item);
    }
    WIA_S_NO_DEVICE_AVAILABLE
}

fn wiadevmgr2_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            wiadevmgr2_qi as *const () as usize,
            com_add_ref::<WiaDevMgr2> as *const () as usize,
            com_release::<WiaDevMgr2> as *const () as usize,
            wiadevmgr2_enum_device_info as *const () as usize,
            wiadevmgr2_create_device as *const () as usize,
            wiadevmgr2_select_device_dlg as *const () as usize,
            wiadevmgr2_select_device_dlg_id as *const () as usize,
            wiadevmgr2_register_event_callback_interface as *const () as usize,
            wiadevmgr2_register_event_callback_program as *const () as usize,
            wiadevmgr2_register_event_callback_clsid as *const () as usize,
            wiadevmgr2_get_image_dlg as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory for CLSID_WiaDevMgr & CLSID_WiaDevMgr2
// ---------------------------------------------------------------------------

struct WiaClassFactory {
    is_v2: bool,
}

unsafe extern "win64" fn wia_cf_qi(
    this: *mut ComObj<WiaClassFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn wia_cf_create_instance(
    this: *mut ComObj<WiaClassFactory>,
    p_unk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if riid.is_null() {
        return E_POINTER;
    }
    let is_v2 = ComObj::inner(this).is_v2;
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    if is_v2 {
        let obj = ComObj::new(wiadevmgr2_vtable(), WiaDevMgr2);
        let hr = wiadevmgr2_qi(obj, riid, ppv);
        ComObj::release(obj);
        hr
    } else {
        let obj = ComObj::new(wiadevmgr_vtable(), WiaDevMgr);
        let hr = wiadevmgr_qi(obj, riid, ppv);
        ComObj::release(obj);
        hr
    }
}

unsafe extern "win64" fn wia_cf_lock_server(
    _this: *mut ComObj<WiaClassFactory>,
    f_lock: BOOL,
) -> HRESULT {
    if f_lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
            Some(c.saturating_sub(1))
        });
    }
    S_OK
}

fn wia_cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            wia_cf_qi as *const () as usize,
            com_add_ref::<WiaClassFactory> as *const () as usize,
            com_release::<WiaClassFactory> as *const () as usize,
            wia_cf_create_instance as *const () as usize,
            wia_cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// COM & Service DLL Exports
// ---------------------------------------------------------------------------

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
    let is_v2 = if clsid == CLSID_WiaDevMgr {
        false
    } else if clsid == CLSID_WiaDevMgr2 {
        true
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(wia_cf_vtable(), WiaClassFactory { is_v2 });
    let hr = wia_cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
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

pub unsafe extern "win64" fn ServiceMain(_dw_argc: DWORD, _lpsz_argv: *mut LPWSTR) {
    SERVICE_STARTED.store(true, Ordering::Release);
}

// ---------------------------------------------------------------------------
// Float-taking WIA minidriver helpers (via win64_bridge! + EXTRA_EXPORTS)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn wias_write_prop_float_impl(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _f_val: f32,
) -> HRESULT {
    E_NOTIMPL
}
crate::win64_bridge!(fn wias_write_prop_float_impl(*mut BYTE, DWORD, f32) -> HRESULT);

unsafe extern "win64" fn wias_set_valid_list_float_impl(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _ul_count: ULONG,
    _f_nom: f32,
    _pf_values: *const f32,
) -> HRESULT {
    E_NOTIMPL
}
crate::win64_bridge!(fn wias_set_valid_list_float_impl(*mut BYTE, DWORD, ULONG, f32, *const f32) -> HRESULT);

unsafe extern "win64" fn wias_set_valid_range_float_impl(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _f_min: f32,
    _f_nom: f32,
    _f_max: f32,
    _f_step: f32,
) -> HRESULT {
    E_NOTIMPL
}
crate::win64_bridge!(fn wias_set_valid_range_float_impl(*mut BYTE, DWORD, f32, f32, f32, f32) -> HRESULT);

// ---------------------------------------------------------------------------
// WIA Minidriver Helper Exports (wiaservc.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn wiasCreateChildAppItem(
    _p_parent_wias_context: *mut BYTE,
    _l_flags: LONG,
    _bstr_item_name: LPWSTR,
    _bstr_full_item_name: LPWSTR,
    pp_wias_context: *mut *mut BYTE,
) -> HRESULT {
    if !pp_wias_context.is_null() {
        write_null_out(pp_wias_context);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasCreateDrvItem(
    _l_object_flags: LONG,
    _bstr_item_name: LPWSTR,
    _bstr_full_item_name: LPWSTR,
    _p_mini_drv: *mut c_void,
    _cb_dev_spec_context: LONG,
    pp_dev_spec_context: *mut *mut BYTE,
    pp_iwia_drv_item: *mut *mut c_void,
) -> HRESULT {
    if !pp_dev_spec_context.is_null() {
        write_null_out(pp_dev_spec_context);
    }
    if !pp_iwia_drv_item.is_null() {
        write_null_out(pp_iwia_drv_item);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasCreateLogInstance(
    _p_wias_context: *mut BYTE,
    pp_wia_log: *mut *mut c_void,
) -> HRESULT {
    if !pp_wia_log.is_null() {
        write_null_out(pp_wia_log);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasCreatePropContext(
    _c_prop_spec: ULONG,
    _p_prop_spec: *const c_void,
    _c_props: ULONG,
    _p_prop_id: *const DWORD,
    _p_context: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasDebugError(_h_inst: HINSTANCE, _psz_format: LPCSTR) {}

pub unsafe extern "win64" fn wiasDebugTrace(_h_inst: HINSTANCE, _psz_format: LPCSTR) {}

pub unsafe extern "win64" fn wiasDownSampleBuffer(
    _l_flags: LONG,
    _p_info: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasFormatArgs(_lpsz_format: LPCSTR) -> LPSTR {
    ptr::null_mut()
}

pub unsafe extern "win64" fn wiasFreePropContext(_p_context: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetChangedValueFloat(
    _p_wias_context: *mut BYTE,
    _p_context: *mut c_void,
    _b_no_validation: BOOL,
    _prop_id: DWORD,
    _p_info: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetChangedValueGuid(
    _p_wias_context: *mut BYTE,
    _p_context: *mut c_void,
    _b_no_validation: BOOL,
    _prop_id: DWORD,
    _p_info: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetChangedValueLong(
    _p_wias_context: *mut BYTE,
    _p_context: *mut c_void,
    _b_no_validation: BOOL,
    _prop_id: DWORD,
    _p_info: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetChangedValueStr(
    _p_wias_context: *mut BYTE,
    _p_context: *mut c_void,
    _b_no_validation: BOOL,
    _prop_id: DWORD,
    _p_info: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetChildrenContexts(
    _p_parent_context: *mut BYTE,
    pul_num_children: *mut ULONG,
    ppp_children: *mut *mut *mut BYTE,
) -> HRESULT {
    if !pul_num_children.is_null() {
        ptr::write_unaligned(pul_num_children, 0);
    }
    if !ppp_children.is_null() {
        write_null_out(ppp_children);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetContextFromName(
    _p_wias_context: *mut BYTE,
    _l_flags: LONG,
    _bstr_name: LPWSTR,
    pp_wias_context: *mut *mut BYTE,
) -> HRESULT {
    if !pp_wias_context.is_null() {
        write_null_out(pp_wias_context);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetDrvItem(
    _p_wias_context: *mut BYTE,
    pp_iwia_drv_item: *mut *mut c_void,
) -> HRESULT {
    if !pp_iwia_drv_item.is_null() {
        write_null_out(pp_iwia_drv_item);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetImageInformation(
    _p_wias_context: *mut BYTE,
    _l_flags: LONG,
    _p_mdtc: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetItemType(
    _p_wias_context: *mut BYTE,
    pl_type: *mut LONG,
) -> HRESULT {
    if !pl_type.is_null() {
        ptr::write_unaligned(pl_type, 0);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetPropertyAttributes(
    _p_wias_context: *mut BYTE,
    _c_prop_spec: ULONG,
    _p_prop_spec: *const c_void,
    _pul_access_flags: *mut ULONG,
    _p_prop_var: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasGetRootItem(
    _p_wias_context: *mut BYTE,
    pp_wias_context: *mut *mut BYTE,
) -> HRESULT {
    if !pp_wias_context.is_null() {
        write_null_out(pp_wias_context);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasIsPropChanged(
    _prop_id: DWORD,
    _p_context: *mut c_void,
    pb_changed: *mut BOOL,
) -> HRESULT {
    if !pb_changed.is_null() {
        ptr::write_unaligned(pb_changed, FALSE);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasParseEndorserString(
    _p_wias_context: *mut BYTE,
    _l_flags: LONG,
    _p_info: *mut c_void,
    _p_out_string: *mut LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasPrintDebugHResult(_h_inst: HINSTANCE, _hr: HRESULT) {}

pub unsafe extern "win64" fn wiasQueueEvent(
    _bstr_device_id: LPWSTR,
    _p_event_guid: *const Guid,
    _bstr_full_item_name: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasReadMultiple(
    _p_wias_context: *mut BYTE,
    _ul_count: ULONG,
    _ps: *const c_void,
    _pv: *mut c_void,
    _pv_old: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasReadPropBin(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    ppb_val: *mut *mut BYTE,
    ppb_val_old: *mut *mut BYTE,
    _b_must_exist: BOOL,
) -> HRESULT {
    if !ppb_val.is_null() {
        write_null_out(ppb_val);
    }
    if !ppb_val_old.is_null() {
        write_null_out(ppb_val_old);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasReadPropFloat(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    pf_val: *mut f32,
    pf_val_old: *mut f32,
    _b_must_exist: BOOL,
) -> HRESULT {
    if !pf_val.is_null() {
        ptr::write_unaligned(pf_val, 0.0);
    }
    if !pf_val_old.is_null() {
        ptr::write_unaligned(pf_val_old, 0.0);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasReadPropGuid(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _pguid_val: *mut Guid,
    _pguid_val_old: *mut Guid,
    _b_must_exist: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasReadPropLong(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    pl_val: *mut LONG,
    pl_val_old: *mut LONG,
    _b_must_exist: BOOL,
) -> HRESULT {
    if !pl_val.is_null() {
        ptr::write_unaligned(pl_val, 0);
    }
    if !pl_val_old.is_null() {
        ptr::write_unaligned(pl_val_old, 0);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasReadPropStr(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    pbstr: *mut LPWSTR,
    pbstr_old: *mut LPWSTR,
    _b_must_exist: BOOL,
) -> HRESULT {
    if !pbstr.is_null() {
        ptr::write_unaligned(pbstr, ptr::null_mut());
    }
    if !pbstr_old.is_null() {
        ptr::write_unaligned(pbstr_old, ptr::null_mut());
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasSendEndOfPage(
    _p_wias_context: *mut BYTE,
    _l_page_count: LONG,
    _p_mdtc: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasSetItemPropAttribs(
    _p_wias_context: *mut BYTE,
    _c_prop_spec: ULONG,
    _p_prop_spec: *const c_void,
    _p_prop_info: *const c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasSetItemPropNames(
    _p_wias_context: *mut BYTE,
    _c_item_props: LONG,
    _p_prop_id: *const DWORD,
    _p_psz_names: *const LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasSetPropChanged(
    _prop_id: DWORD,
    _p_context: *mut c_void,
    _b_changed: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasSetPropertyAttributes(
    _p_wias_context: *mut BYTE,
    _c_prop_spec: ULONG,
    _p_prop_spec: *const c_void,
    _pul_access_flags: *const ULONG,
    _p_prop_var: *const c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasSetValidFlag(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _ul_nom: ULONG,
    _ul_valid_bits: ULONG,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasSetValidListGuid(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _ul_count: ULONG,
    _guid_nom: *const Guid,
    _pguid_values: *const Guid,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasSetValidListLong(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _ul_count: ULONG,
    _l_nom: LONG,
    _pl_values: *const LONG,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasSetValidListStr(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _ul_count: ULONG,
    _bstr_nom: LPWSTR,
    _pbstr_values: *const LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasSetValidRangeLong(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _l_min: LONG,
    _l_nom: LONG,
    _l_max: LONG,
    _l_step: LONG,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasUpdateScanRect(
    _p_wias_context: *mut BYTE,
    _p_context: *mut c_void,
    _l_width: LONG,
    _l_height: LONG,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasUpdateValidFormat(
    _p_wias_context: *mut BYTE,
    _p_context: *mut c_void,
    _p_mini_drv: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasValidateItemProperties(
    _p_wias_context: *mut BYTE,
    _n_prop_spec: ULONG,
    _p_prop_spec: *const c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasWriteBufToFile(
    _l_flags: LONG,
    _p_mdtc: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasWriteMultiple(
    _p_wias_context: *mut BYTE,
    _ul_count: ULONG,
    _ps: *const c_void,
    _pv: *const c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasWritePageBufToFile(_p_mdtc: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasWritePageBufToStream(
    _p_mdtc: *mut c_void,
    _p_stream: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasWritePropBin(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _cb_val: LONG,
    _pb_val: *const BYTE,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasWritePropGuid(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _guid_val: *const Guid,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasWritePropLong(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _l_val: LONG,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn wiasWritePropStr(
    _p_wias_context: *mut BYTE,
    _prop_id: DWORD,
    _bstr: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, IID_IUnknown};

    #[test]
    fn exports_present_in_wiaservc_table() {
        for sym in [
            "DllGetClassObject",
            "DllCanUnloadNow",
            "DllRegisterServer",
            "DllUnregisterServer",
            "ServiceMain",
            "wiasCreateChildAppItem",
            "wiasCreateDrvItem",
            "wiasCreateLogInstance",
            "wiasCreatePropContext",
            "wiasDebugError",
            "wiasDebugTrace",
            "wiasDownSampleBuffer",
            "wiasFormatArgs",
            "wiasFreePropContext",
            "wiasGetChangedValueFloat",
            "wiasGetChangedValueGuid",
            "wiasGetChangedValueLong",
            "wiasGetChangedValueStr",
            "wiasGetChildrenContexts",
            "wiasGetContextFromName",
            "wiasGetDrvItem",
            "wiasGetImageInformation",
            "wiasGetItemType",
            "wiasGetPropertyAttributes",
            "wiasGetRootItem",
            "wiasIsPropChanged",
            "wiasParseEndorserString",
            "wiasPrintDebugHResult",
            "wiasQueueEvent",
            "wiasReadMultiple",
            "wiasReadPropBin",
            "wiasReadPropFloat",
            "wiasReadPropGuid",
            "wiasReadPropLong",
            "wiasReadPropStr",
            "wiasSendEndOfPage",
            "wiasSetItemPropAttribs",
            "wiasSetItemPropNames",
            "wiasSetPropChanged",
            "wiasSetPropertyAttributes",
            "wiasSetValidFlag",
            "wiasSetValidListFloat",
            "wiasSetValidListGuid",
            "wiasSetValidListLong",
            "wiasSetValidListStr",
            "wiasSetValidRangeFloat",
            "wiasSetValidRangeLong",
            "wiasUpdateScanRect",
            "wiasUpdateValidFormat",
            "wiasValidateItemProperties",
            "wiasWriteBufToFile",
            "wiasWriteMultiple",
            "wiasWritePageBufToFile",
            "wiasWritePageBufToStream",
            "wiasWritePropBin",
            "wiasWritePropFloat",
            "wiasWritePropGuid",
            "wiasWritePropLong",
            "wiasWritePropStr",
        ] {
            assert!(
                crate::lookup("wiaservc.dll", sym).is_some(),
                "missing wiaservc.dll!{sym}"
            );
        }
    }

    #[test]
    fn wiadevmgr_and_enum_dev_info_match_wine_tests() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut cf),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert_eq!(
                DllGetClassObject(&CLSID_WiaDevMgr, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());

            let mut devmgr: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IWiaDevMgr as *const Guid as u64,
                    &mut devmgr as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert!(!devmgr.is_null());

            // EnumDeviceInfo(NULL) -> E_POINTER
            assert_eq!(
                com_call_slot(devmgr, 3, WIA_DEVINFO_ENUM_LOCAL as u64, 0, 0),
                E_POINTER
            );

            // EnumDeviceInfo returns working empty IEnumWIA_DEV_INFO
            let mut devenum: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    devmgr,
                    3,
                    WIA_DEVINFO_ENUM_LOCAL as u64,
                    &mut devenum as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            assert!(!devenum.is_null());

            // GetCount(NULL) -> E_POINTER; GetCount(&count) -> S_OK, count == 0
            assert_eq!(com_call_slot(devenum, 7, 0, 0, 0), E_POINTER);
            let mut count: ULONG = 1000;
            assert_eq!(
                com_call_slot(devenum, 7, &mut count as *mut ULONG as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 0);

            // Next / Skip / Reset / Clone
            let mut item: *mut c_void = ptr::null_mut();
            let mut fetched: ULONG = 77;
            assert_eq!(
                com_call_slot(
                    devenum,
                    3,
                    1,
                    &mut item as *mut *mut c_void as u64,
                    &mut fetched as *mut ULONG as u64,
                ),
                S_FALSE
            );
            assert_eq!(fetched, 0);
            assert_eq!(com_call_slot(devenum, 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(devenum, 4, 1, 0, 0), S_FALSE);
            assert_eq!(com_call_slot(devenum, 5, 0, 0, 0), S_OK);

            let mut cloned: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(devenum, 6, &mut cloned as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!cloned.is_null());
            assert_eq!(com_call_release(cloned), 0);
            assert_eq!(com_call_release(devenum), 0);

            // SelectDeviceDlg(NULL, 0, 0, NULL, NULL) -> E_POINTER
            assert_eq!(
                wiadevmgr_select_device_dlg(
                    devmgr as *mut ComObj<WiaDevMgr>,
                    ptr::null_mut(),
                    0,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                E_POINTER
            );
            // SelectDeviceDlg(..., &root) -> WIA_S_NO_DEVICE_AVAILABLE
            let mut root: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                wiadevmgr_select_device_dlg(
                    devmgr as *mut ComObj<WiaDevMgr>,
                    ptr::null_mut(),
                    0,
                    0,
                    ptr::null_mut(),
                    &mut root,
                ),
                WIA_S_NO_DEVICE_AVAILABLE
            );
            assert!(root.is_null());

            // QI check + release
            let mut unk: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(devmgr, &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(com_call_release(unk), 1);
            assert_eq!(com_call_release(devmgr), 0);
            assert_eq!(com_call_release(cf), 0);

            // CLSID_WiaDevMgr2 also activates cleanly
            assert_eq!(
                DllGetClassObject(&CLSID_WiaDevMgr2, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mgr2: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IWiaDevMgr2 as *const Guid as u64,
                    &mut mgr2 as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert_eq!(com_call_release(mgr2), 0);
            assert_eq!(com_call_release(cf), 0);

            // ServiceMain & float bridged impls
            ServiceMain(0, ptr::null_mut());
            assert!(SERVICE_STARTED.load(Ordering::Acquire));
            assert_eq!(wias_write_prop_float_impl(ptr::null_mut(), 1, 1.5), E_NOTIMPL);
            assert_eq!(
                wias_set_valid_list_float_impl(ptr::null_mut(), 1, 0, 1.0, ptr::null()),
                E_NOTIMPL
            );
            assert_eq!(
                wias_set_valid_range_float_impl(ptr::null_mut(), 1, 0.0, 1.0, 10.0, 0.5),
                E_NOTIMPL
            );
        }
    }
}
