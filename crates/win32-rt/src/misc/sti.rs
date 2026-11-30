// Ported from Wine 11.23 dlls/sti/ and include/sti.h (LGPL-2.1-or-later)
//! `sti.dll`: Windows Still Image (STI) COM interface (`IStillImageW`).
//!
//! Exports `StiCreateInstance`, `StiCreateInstanceW`, `StiCreateInstanceA`,
//! `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, and
//! `DllUnregisterServer`. Implements `CLSID_Sti` class factory and full COM
//! aggregation semantics for `IStillImageW`, including registry-backed
//! `RegisterLaunchApplication` / `UnregisterLaunchApplication`.

#![allow(non_snake_case)]

use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::strings;
use crate::types::err::*;
use crate::types::*;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// GUIDs from include/sti.h.
pub const CLSID_Sti: Guid = guid("b323f8e0-2e68-11d0-90ea-00aa0060f86c");
pub const IID_IStillImageW: Guid = guid("641bd880-2dc8-11d0-90ea-00aa0060f86c");
pub const IID_IStillImageA: Guid = guid("a7b1f740-1d7f-11d1-aca9-00a02438ad48");

pub const STI_VERSION_REAL: DWORD = 0x0000_0002;
pub const STI_VERSION_FLAG_UNICODE: DWORD = 0x0100_0000;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const STG_E_UNIMPLEMENTEDFUNCTION: HRESULT = 0x8003_00FCu32 as HRESULT;
const STIERR_OBJECTNOTFOUND: HRESULT = 0x8007_0002u32 as HRESULT;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_WRITE: u32 = 0x0002_0006;
const REG_SZ: u32 = 1;

const REGISTERED_APPS_PATH: &str =
    "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\StillImage\\Registered Applications";
const LAUNCH_CMD_SUFFIX: &str = "/StiDevice:%1 /StiEvent:%2";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

// ---------------------------------------------------------------------------
// IStillImageW COM object with COM aggregation support
// ---------------------------------------------------------------------------

#[repr(C)]
struct StillImageObj {
    /// Primary `IStillImageW` interface pointer (delegates `IUnknown` when aggregated).
    sti_vtbl: *const usize,
    /// Non-delegating inner `IUnknown` interface pointer (returned on aggregation).
    unk_vtbl: *const usize,
    /// Outer `IUnknown*` if aggregated, or NULL if standalone.
    outer_unk: *mut c_void,
    refs: AtomicU32,
}

impl StillImageObj {
    #[inline]
    unsafe fn from_sti(iface: *mut c_void) -> *mut Self {
        iface as *mut Self
    }

    #[inline]
    unsafe fn from_inner_unk(iface: *mut c_void) -> *mut Self {
        (iface as *mut u8).sub(offset_of!(Self, unk_vtbl)) as *mut Self
    }

    #[inline]
    unsafe fn inner_unk_ptr(this: *mut Self) -> *mut c_void {
        (this as *mut u8).add(offset_of!(Self, unk_vtbl)) as *mut c_void
    }

    #[inline]
    unsafe fn sti_ptr(this: *mut Self) -> *mut c_void {
        this as *mut c_void
    }
}

// --- Non-delegating inner IUnknown ---

unsafe extern "win64" fn inner_unk_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let this = StillImageObj::from_inner_unk(iface);
    if iid == IID_IUnknown {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        let unk_out = if (*this).outer_unk.is_null() {
            StillImageObj::sti_ptr(this)
        } else {
            StillImageObj::inner_unk_ptr(this)
        };
        ptr::write_unaligned(ppv, unk_out);
        S_OK
    } else if iid == IID_IStillImageW {
        let sti = StillImageObj::sti_ptr(this);
        ptr::write_unaligned(ppv, sti);
        // AddRef via the returned IStillImageW interface (delegates to outer_unk if aggregated).
        sti_add_ref(sti);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn inner_unk_add_ref(iface: *mut c_void) -> ULONG {
    if iface.is_null() {
        return 0;
    }
    let this = StillImageObj::from_inner_unk(iface);
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn inner_unk_release(iface: *mut c_void) -> ULONG {
    if iface.is_null() {
        return 0;
    }
    let this = StillImageObj::from_inner_unk(iface);
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

fn inner_unk_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            inner_unk_qi as *const () as usize,
            inner_unk_add_ref as *const () as usize,
            inner_unk_release as *const () as usize,
        ]
    })
}

// --- IStillImageW methods (18 slots, include/sti.h) ---

unsafe extern "win64" fn sti_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = StillImageObj::from_sti(iface);
    let outer = (*this).outer_unk;
    if !outer.is_null() {
        return com_call_qi(outer, riid, ppv);
    }
    inner_unk_qi(StillImageObj::inner_unk_ptr(this), riid, ppv)
}

unsafe extern "win64" fn sti_add_ref(iface: *mut c_void) -> ULONG {
    if iface.is_null() {
        return 0;
    }
    let this = StillImageObj::from_sti(iface);
    let outer = (*this).outer_unk;
    if !outer.is_null() {
        return com_call_add_ref(outer);
    }
    inner_unk_add_ref(StillImageObj::inner_unk_ptr(this))
}

unsafe extern "win64" fn sti_release(iface: *mut c_void) -> ULONG {
    if iface.is_null() {
        return 0;
    }
    let this = StillImageObj::from_sti(iface);
    let outer = (*this).outer_unk;
    if !outer.is_null() {
        return com_call_release(outer);
    }
    inner_unk_release(StillImageObj::inner_unk_ptr(this))
}

unsafe extern "win64" fn sti_initialize(
    _iface: *mut c_void,
    _hinst: HINSTANCE,
    _dw_version: DWORD,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn sti_get_device_list(
    _iface: *mut c_void,
    _dw_type: DWORD,
    _dw_flags: DWORD,
    pdw_items_returned: *mut DWORD,
    pp_buffer: *mut LPVOID,
) -> HRESULT {
    if !pdw_items_returned.is_null() {
        ptr::write_unaligned(pdw_items_returned, 0);
    }
    if !pp_buffer.is_null() {
        write_null_out(pp_buffer);
    }
    if pdw_items_returned.is_null() || pp_buffer.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn sti_get_device_info(
    _iface: *mut c_void,
    pwsz_device_name: LPWSTR,
    pp_buffer: *mut LPVOID,
) -> HRESULT {
    if !pp_buffer.is_null() {
        write_null_out(pp_buffer);
    }
    if pwsz_device_name.is_null() || pp_buffer.is_null() {
        return E_INVALIDARG;
    }
    STIERR_OBJECTNOTFOUND
}

unsafe extern "win64" fn sti_create_device(
    _iface: *mut c_void,
    pwsz_device_name: LPWSTR,
    _dw_mode: DWORD,
    p_device: *mut *mut c_void,
    _p_unk_outer: *mut c_void,
) -> HRESULT {
    if !p_device.is_null() {
        write_null_out(p_device);
    }
    if pwsz_device_name.is_null() || p_device.is_null() {
        return E_INVALIDARG;
    }
    STIERR_OBJECTNOTFOUND
}

unsafe extern "win64" fn sti_get_device_value(
    _iface: *mut c_void,
    _pwsz_device_name: LPWSTR,
    _p_value_name: LPWSTR,
    _p_type: *mut DWORD,
    _p_data: *mut BYTE,
    _cb_data: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sti_set_device_value(
    _iface: *mut c_void,
    _pwsz_device_name: LPWSTR,
    _p_value_name: LPWSTR,
    _ty: DWORD,
    _p_data: *mut BYTE,
    _cb_data: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sti_get_launch_information(
    _iface: *mut c_void,
    _pwsz_device_name: LPWSTR,
    _pdw_event_code: *mut DWORD,
    _pwsz_event_name: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sti_register_launch_application(
    _iface: *mut c_void,
    pwsz_app_name: LPWSTR,
    pwsz_command_line: LPWSTR,
) -> HRESULT {
    if pwsz_app_name.is_null() || pwsz_command_line.is_null() {
        return E_INVALIDARG;
    }
    let app_name = strings::from_wide(pwsz_app_name);
    let cmd_line = strings::from_wide(pwsz_command_line);
    let full_cmd = format!("{cmd_line} {LAUNCH_CMD_SUFFIX}");
    let value_w = strings::to_wide_z(&full_cmd);
    let subkey_w = strings::to_wide_z(REGISTERED_APPS_PATH);
    let app_name_w = strings::to_wide_z(&app_name);

    let mut hkey: HANDLE = ptr::null_mut();
    let r = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey_w.as_ptr(),
        0,
        ptr::null_mut(),
        0,
        KEY_WRITE,
        ptr::null_mut(),
        &mut hkey,
        ptr::null_mut(),
    );
    if r != ERROR_SUCCESS {
        return hresult_from_win32(r);
    }
    let wr = RegSetValueExW(
        hkey,
        app_name_w.as_ptr(),
        0,
        REG_SZ,
        value_w.as_ptr() as *const u8,
        (value_w.len() * 2) as u32,
    );
    RegCloseKey(hkey);
    hresult_from_win32(wr)
}

unsafe extern "win64" fn sti_unregister_launch_application(
    _iface: *mut c_void,
    pwsz_app_name: LPWSTR,
) -> HRESULT {
    if pwsz_app_name.is_null() {
        return E_INVALIDARG;
    }
    let app_name = strings::from_wide(pwsz_app_name);
    let subkey_w = strings::to_wide_z(REGISTERED_APPS_PATH);
    let app_name_w = strings::to_wide_z(&app_name);

    let mut hkey: HANDLE = ptr::null_mut();
    let r = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey_w.as_ptr(),
        0,
        ptr::null_mut(),
        0,
        KEY_WRITE,
        ptr::null_mut(),
        &mut hkey,
        ptr::null_mut(),
    );
    if r != ERROR_SUCCESS {
        return hresult_from_win32(r);
    }
    let dr = RegDeleteValueW(hkey, app_name_w.as_ptr());
    RegCloseKey(hkey);
    hresult_from_win32(dr)
}

unsafe extern "win64" fn sti_enable_hw_notifications(
    _iface: *mut c_void,
    _pwsz_device_name: LPCWSTR,
    _b_new_state: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sti_get_hw_notification_state(
    _iface: *mut c_void,
    _pwsz_device_name: LPCWSTR,
    _pb_current_state: *mut BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sti_refresh_device_bus(
    _iface: *mut c_void,
    _pwsz_device_name: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sti_launch_application_for_device(
    _iface: *mut c_void,
    _pwsz_device_name: LPWSTR,
    _pwsz_app_name: LPWSTR,
    _p_sti_notify: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sti_setup_device_parameters(
    _iface: *mut c_void,
    _p_dev_info: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sti_write_to_error_log(
    _iface: *mut c_void,
    dw_message_type: DWORD,
    psz_message: LPCWSTR,
) -> HRESULT {
    if psz_message.is_null() {
        return E_INVALIDARG;
    }
    let msg = strings::from_wide(psz_message);
    log::debug!(target: "sti", "IStillImageW::WriteToErrorLog({dw_message_type}): {msg}");
    S_OK
}

fn sti_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sti_qi as *const () as usize,
            sti_add_ref as *const () as usize,
            sti_release as *const () as usize,
            sti_initialize as *const () as usize,
            sti_get_device_list as *const () as usize,
            sti_get_device_info as *const () as usize,
            sti_create_device as *const () as usize,
            sti_get_device_value as *const () as usize,
            sti_set_device_value as *const () as usize,
            sti_get_launch_information as *const () as usize,
            sti_register_launch_application as *const () as usize,
            sti_unregister_launch_application as *const () as usize,
            sti_enable_hw_notifications as *const () as usize,
            sti_get_hw_notification_state as *const () as usize,
            sti_refresh_device_bus as *const () as usize,
            sti_launch_application_for_device as *const () as usize,
            sti_setup_device_parameters as *const () as usize,
            sti_write_to_error_log as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory for CLSID_Sti
// ---------------------------------------------------------------------------

struct StiClassFactory;

unsafe extern "win64" fn sti_cf_qi(
    this: *mut ComObj<StiClassFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn sti_cf_create_instance(
    _this: *mut ComObj<StiClassFactory>,
    p_unk_outer: *mut c_void,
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
    if !p_unk_outer.is_null() && iid != IID_IUnknown {
        return CLASS_E_NOAGGREGATION;
    }
    if iid == IID_IUnknown {
        StiCreateInstanceW(
            ptr::null_mut(),
            STI_VERSION_REAL | STI_VERSION_FLAG_UNICODE,
            ppv,
            p_unk_outer,
        )
    } else if iid == IID_IStillImageW {
        StiCreateInstanceW(
            ptr::null_mut(),
            STI_VERSION_REAL | STI_VERSION_FLAG_UNICODE,
            ppv,
            ptr::null_mut(),
        )
    } else if iid == IID_IStillImageA {
        StiCreateInstanceA(ptr::null_mut(), STI_VERSION_REAL, ppv, ptr::null_mut())
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn sti_cf_lock_server(
    _this: *mut ComObj<StiClassFactory>,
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

fn sti_cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sti_cf_qi as *const () as usize,
            com_add_ref::<StiClassFactory> as *const () as usize,
            com_release::<StiClassFactory> as *const () as usize,
            sti_cf_create_instance as *const () as usize,
            sti_cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn StiCreateInstanceW(
    hinst: HINSTANCE,
    dw_ver: DWORD,
    pp_sti: *mut *mut c_void,
    p_unk_outer: *mut c_void,
) -> HRESULT {
    if pp_sti.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sti);

    let obj = Box::into_raw(Box::new(StillImageObj {
        sti_vtbl: sti_vtable(),
        unk_vtbl: inner_unk_vtable(),
        outer_unk: p_unk_outer,
        refs: AtomicU32::new(1),
    }));
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);

    let sti_iface = StillImageObj::sti_ptr(obj);
    let hr = sti_initialize(sti_iface, hinst, dw_ver);
    if hr < 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(obj));
        return hr;
    }

    if !p_unk_outer.is_null() {
        ptr::write_unaligned(pp_sti, StillImageObj::inner_unk_ptr(obj));
    } else {
        ptr::write_unaligned(pp_sti, sti_iface);
    }
    S_OK
}

pub unsafe extern "win64" fn StiCreateInstance(
    hinst: HINSTANCE,
    dw_ver: DWORD,
    pp_sti: *mut *mut c_void,
    p_unk_outer: *mut c_void,
) -> HRESULT {
    StiCreateInstanceW(hinst, dw_ver, pp_sti, p_unk_outer)
}

pub unsafe extern "win64" fn StiCreateInstanceA(
    _hinst: HINSTANCE,
    _dw_ver: DWORD,
    pp_sti: *mut *mut c_void,
    _p_unk_outer: *mut c_void,
) -> HRESULT {
    if !pp_sti.is_null() {
        write_null_out(pp_sti);
    }
    STG_E_UNIMPLEMENTEDFUNCTION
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
    if clsid != CLSID_Sti {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(sti_cf_vtable(), StiClassFactory);
    let hr = sti_cf_qi(cf, riid, ppv);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use std::sync::atomic::AtomicBool;

    static AGG_ADDREF_CALLED: AtomicBool = AtomicBool::new(false);

    #[repr(C)]
    struct TestAggregator {
        vtbl: *const usize,
    }

    unsafe extern "win64" fn agg_qi(
        _this: *mut c_void,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !ppv.is_null() {
            write_null_out(ppv);
        }
        E_NOTIMPL
    }

    unsafe extern "win64" fn agg_add_ref(_this: *mut c_void) -> ULONG {
        AGG_ADDREF_CALLED.store(true, Ordering::SeqCst);
        2
    }

    unsafe extern "win64" fn agg_release(_this: *mut c_void) -> ULONG {
        1
    }

    fn agg_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                agg_qi as *const () as usize,
                agg_add_ref as *const () as usize,
                agg_release as *const () as usize,
            ]
        })
    }

    #[test]
    fn exports_present_in_sti_table() {
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "StiCreateInstance",
            "StiCreateInstanceA",
            "StiCreateInstanceW",
        ] {
            assert!(
                crate::lookup("sti.dll", sym).is_some(),
                "missing sti.dll!{sym}"
            );
        }
    }

    #[test]
    fn sti_create_instance_device_list_and_launch_app_registry() {
        unsafe {
            let mut sti_ptr: *mut c_void = ptr::null_mut();
            assert_eq!(
                StiCreateInstanceA(ptr::null_mut(), STI_VERSION_REAL, &mut sti_ptr, ptr::null_mut()),
                STG_E_UNIMPLEMENTEDFUNCTION
            );
            assert!(sti_ptr.is_null());

            assert_eq!(
                StiCreateInstance(
                    ptr::null_mut(),
                    STI_VERSION_REAL | STI_VERSION_FLAG_UNICODE,
                    &mut sti_ptr,
                    ptr::null_mut(),
                ),
                S_OK
            );
            assert!(!sti_ptr.is_null());

            // QI for IID_IStillImageW returns the same interface pointer
            let mut queried: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(sti_ptr, &IID_IStillImageW, &mut queried), S_OK);
            assert_eq!(queried, sti_ptr);
            com_call_release(queried);

            // GetDeviceList returns 0 devices cleanly
            let mut count: DWORD = 99;
            let mut buf: LPVOID = 0x1234usize as LPVOID;
            assert_eq!(
                sti_get_device_list(sti_ptr, 0, 0, &mut count, &mut buf),
                S_OK
            );
            assert_eq!(count, 0);
            assert!(buf.is_null());

            // RegisterLaunchApplication / UnregisterLaunchApplication registry roundtrip
            let mut app = strings::to_wide_z("portfactory_sti_test_app");
            let mut cmd = strings::to_wide_z("C:\\test\\scan.exe");
            assert_eq!(
                sti_register_launch_application(sti_ptr, app.as_mut_ptr(), cmd.as_mut_ptr()),
                S_OK
            );
            assert_eq!(sti_unregister_launch_application(sti_ptr, app.as_mut_ptr()), S_OK);

            // WriteToErrorLog succeeds
            let msg = strings::to_wide_z("scanner test log");
            assert_eq!(sti_write_to_error_log(sti_ptr, 1, msg.as_ptr()), S_OK);

            assert_eq!(com_call_release(sti_ptr), 0);
        }
    }

    #[test]
    fn sti_class_factory_and_com_aggregation() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut cf),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert_eq!(DllGetClassObject(&CLSID_Sti, &IID_IClassFactory, &mut cf), S_OK);
            assert!(!cf.is_null());

            // CreateInstance with aggregation + non-IUnknown IID fails with CLASS_E_NOAGGREGATION
            let mut agg = TestAggregator { vtbl: agg_vtable() };
            let agg_ptr = &mut agg as *mut TestAggregator as *mut c_void;
            let mut obj: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    agg_ptr as u64,
                    &IID_IStillImageW as *const Guid as u64,
                    &mut obj as *mut *mut c_void as u64,
                ),
                CLASS_E_NOAGGREGATION
            );

            // CreateInstance with aggregation + IID_IUnknown succeeds
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    agg_ptr as u64,
                    &IID_IUnknown as *const Guid as u64,
                    &mut obj as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert!(!obj.is_null());

            // Non-delegating inner IUnknown does NOT delegate AddRef to aggregator
            AGG_ADDREF_CALLED.store(false, Ordering::SeqCst);
            com_call_add_ref(obj);
            assert!(!AGG_ADDREF_CALLED.load(Ordering::SeqCst));
            com_call_release(obj);

            // Querying IID_IStillImageW from inner IUnknown returns a distinct delegating iface
            let mut sti_w: *mut c_void = ptr::null_mut();
            AGG_ADDREF_CALLED.store(false, Ordering::SeqCst);
            assert_eq!(com_call_qi(obj, &IID_IStillImageW, &mut sti_w), S_OK);
            assert_ne!(sti_w, obj);
            assert!(AGG_ADDREF_CALLED.load(Ordering::SeqCst));

            // Delegating IStillImageW AddRef calls aggregator
            AGG_ADDREF_CALLED.store(false, Ordering::SeqCst);
            com_call_add_ref(sti_w);
            assert!(AGG_ADDREF_CALLED.load(Ordering::SeqCst));
            com_call_release(sti_w);
            com_call_release(sti_w);

            // Standalone (non-aggregated) COM identity: CreateInstance(NULL, IID_IUnknown)
            // must return the same IUnknown pointer as subsequent QI(IID_IUnknown).
            let mut unk1: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IUnknown as *const Guid as u64,
                    &mut unk1 as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert!(!unk1.is_null());
            let mut unk2: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(unk1, &IID_IUnknown, &mut unk2), S_OK);
            assert_eq!(unk1, unk2);
            let mut sti1: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(unk1, &IID_IStillImageW, &mut sti1), S_OK);
            let mut unk3: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(sti1, &IID_IUnknown, &mut unk3), S_OK);
            assert_eq!(unk1, unk3);
            assert_eq!(com_call_release(unk3), 3);
            assert_eq!(com_call_release(sti1), 2);
            assert_eq!(com_call_release(unk2), 1);
            assert_eq!(com_call_release(unk1), 0);

            // Release inner IUnknown destroys StillImageObj
            assert_eq!(com_call_release(obj), 0);
            assert_eq!(com_call_release(cf), 0);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
        }
    }
}
