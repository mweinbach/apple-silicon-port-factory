// Ported from Wine 11.23 dlls/wpc/ (LGPL-2.1-or-later)
//! `wpc.dll`: Windows Parental Controls COM server (`CLSID_WindowsParentalControls`,
//! `IWindowsParentalControlsCore`, `IWindowsParentalControls`, `IWPCSettings`,
//! `IWPCGamesSettings`, `IWPCWebSettings`).

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid, IID_IClassFactory,
    IID_IUnknown,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants, CLSIDs, and IIDs (<wpcapi.idl>)
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;

// WPCFLAG_VISIBILITY
pub const WPCFLAG_WPC_VISIBLE: i32 = 0;
pub const WPCFLAG_WPC_HIDDEN: i32 = 1;

// WPCFLAG_RESTRICTION
pub const WPCFLAG_NO_RESTRICTION: u32 = 0;

// WPCFLAG_WEB_SETTING
pub const WPCFLAG_WEB_SETTING_NOTBLOCKED: u32 = 0;

pub const CLSID_WindowsParentalControls: Guid = guid("e77cc89b-7401-4c04-8ced-149db35add04");
pub const IID_IWindowsParentalControlsCore: Guid = guid("4ff40a0f-3f3b-4d7c-a41b-4f39d7b44d05");
pub const IID_IWindowsParentalControls: Guid = guid("28b4d88b-e072-49e6-804d-26edbe21a7b9");
pub const IID_IWPCSettings: Guid = guid("8fdf6ca1-0189-47e4-b670-1a8a4636e340");
pub const IID_IWPCGamesSettings: Guid = guid("95e87780-e158-489e-b452-bbb850790715");
pub const IID_IWPCWebSettings: Guid = guid("ffccbdb8-0992-4c30-b0f1-1cbb09c240aa");

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(CLSID_WindowsParentalControls, "CLSID_WindowsParentalControls");
        name_iid(IID_IWindowsParentalControlsCore, "IWindowsParentalControlsCore");
        name_iid(IID_IWindowsParentalControls, "IWindowsParentalControls");
        name_iid(IID_IWPCSettings, "IWPCSettings");
        name_iid(IID_IWPCGamesSettings, "IWPCGamesSettings");
        name_iid(IID_IWPCWebSettings, "IWPCWebSettings");
    });
}

// ---------------------------------------------------------------------------
// IWPCSettings / IWPCGamesSettings / IWPCWebSettings (unrestricted defaults)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsKind {
    User,
    Games,
    Web,
}

#[repr(C)]
struct WpcSettingsObj {
    vtbl: *const usize,
    refs: AtomicU32,
    kind: SettingsKind,
}

unsafe fn create_wpc_settings(kind: SettingsKind) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let vtbl = match kind {
        SettingsKind::User => wpc_settings_vtbl(),
        SettingsKind::Games => wpc_games_settings_vtbl(),
        SettingsKind::Web => wpc_web_settings_vtbl(),
    };
    Box::into_raw(Box::new(WpcSettingsObj {
        vtbl,
        refs: AtomicU32::new(1),
        kind,
    })) as *mut c_void
}

unsafe extern "win64" fn settings_qi(
    this: *mut WpcSettingsObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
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
    let ok = iid == IID_IUnknown
        || iid == IID_IWPCSettings
        || (iid == IID_IWPCGamesSettings && (*this).kind == SettingsKind::Games)
        || (iid == IID_IWPCWebSettings && (*this).kind == SettingsKind::Web);
    if ok {
        settings_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn settings_add_ref(this: *mut WpcSettingsObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "win64" fn settings_release(this: *mut WpcSettingsObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn settings_is_logging_required(
    this: *mut WpcSettingsObj,
    pf_required: *mut BOOL,
) -> HRESULT {
    if pf_required.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pf_required, FALSE);
    S_OK
}

unsafe extern "win64" fn settings_get_last_change_time(
    this: *mut WpcSettingsObj,
    p_time: *mut SYSTEMTIME,
) -> HRESULT {
    if p_time.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        p_time,
        SYSTEMTIME {
            wYear: 2020,
            wMonth: 1,
            wDayOfWeek: 3,
            wDay: 1,
            wHour: 0,
            wMinute: 0,
            wSecond: 0,
            wMilliseconds: 0,
        },
    );
    S_OK
}

unsafe extern "win64" fn settings_get_restrictions(
    this: *mut WpcSettingsObj,
    pdw_restrictions: *mut u32,
) -> HRESULT {
    if pdw_restrictions.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw_restrictions, WPCFLAG_NO_RESTRICTION);
    S_OK
}

// Note: `GUID` is 16 bytes -> passed by hidden pointer in Win64 x64 ABI.
unsafe extern "win64" fn games_settings_is_blocked(
    this: *mut WpcSettingsObj,
    _guid_app_id: *const Guid,
    pdw_reasons: *mut u32,
) -> HRESULT {
    if pdw_reasons.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw_reasons, 0);
    S_OK
}

unsafe extern "win64" fn web_settings_get_settings(
    this: *mut WpcSettingsObj,
    pdw_settings: *mut u32,
) -> HRESULT {
    if pdw_settings.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw_settings, WPCFLAG_WEB_SETTING_NOTBLOCKED);
    S_OK
}

unsafe extern "win64" fn web_settings_request_url_override(
    _this: *mut WpcSettingsObj,
    _hwnd: HWND,
    _url: LPCWSTR,
    _count: u32,
    _sub_urls: *const LPCWSTR,
    pf_changed: *mut BOOL,
) -> HRESULT {
    if !pf_changed.is_null() {
        std::ptr::write_unaligned(pf_changed, FALSE);
    }
    E_NOTIMPL
}

fn wpc_settings_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            settings_qi as *const () as usize,
            settings_add_ref as *const () as usize,
            settings_release as *const () as usize,
            settings_is_logging_required as *const () as usize,
            settings_get_last_change_time as *const () as usize,
            settings_get_restrictions as *const () as usize,
        ]
    })
}

fn wpc_games_settings_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            settings_qi as *const () as usize,
            settings_add_ref as *const () as usize,
            settings_release as *const () as usize,
            settings_is_logging_required as *const () as usize,
            settings_get_last_change_time as *const () as usize,
            settings_get_restrictions as *const () as usize,
            games_settings_is_blocked as *const () as usize,
        ]
    })
}

fn wpc_web_settings_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            settings_qi as *const () as usize,
            settings_add_ref as *const () as usize,
            settings_release as *const () as usize,
            settings_is_logging_required as *const () as usize,
            settings_get_last_change_time as *const () as usize,
            settings_get_restrictions as *const () as usize,
            web_settings_get_settings as *const () as usize,
            web_settings_request_url_override as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IWindowsParentalControls (inherits IWindowsParentalControlsCore)
// ---------------------------------------------------------------------------

#[repr(C)]
struct WindowsParentalControlsObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe fn create_wpc() -> *mut WindowsParentalControlsObj {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(WindowsParentalControlsObj {
        vtbl: wpc_vtbl(),
        refs: AtomicU32::new(1),
    }))
}

unsafe extern "win64" fn wpc_qi(
    this: *mut WindowsParentalControlsObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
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
        || iid == IID_IWindowsParentalControlsCore
        || iid == IID_IWindowsParentalControls
    {
        wpc_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn wpc_add_ref(this: *mut WindowsParentalControlsObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "win64" fn wpc_release(this: *mut WindowsParentalControlsObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn wpc_get_visibility(
    this: *mut WindowsParentalControlsObj,
    visibility: *mut i32,
) -> HRESULT {
    if visibility.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(visibility, WPCFLAG_WPC_HIDDEN);
    S_OK
}

unsafe extern "win64" fn wpc_get_user_settings(
    this: *mut WindowsParentalControlsObj,
    _sid: LPCWSTR,
    settings: *mut *mut c_void,
) -> HRESULT {
    if settings.is_null() {
        return E_POINTER;
    }
    write_null_out(settings);
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(settings, create_wpc_settings(SettingsKind::User));
    S_OK
}

unsafe extern "win64" fn wpc_get_web_settings(
    this: *mut WindowsParentalControlsObj,
    _sid: LPCWSTR,
    settings: *mut *mut c_void,
) -> HRESULT {
    if settings.is_null() {
        return E_POINTER;
    }
    write_null_out(settings);
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(settings, create_wpc_settings(SettingsKind::Web));
    S_OK
}

unsafe extern "win64" fn wpc_get_web_filter_info(
    _this: *mut WindowsParentalControlsObj,
    id: *mut Guid,
    name: *mut LPWSTR,
) -> HRESULT {
    if !id.is_null() {
        std::ptr::write_unaligned(id, Guid::ZERO);
    }
    if !name.is_null() {
        write_null_out(name);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn wpc_get_games_settings(
    this: *mut WindowsParentalControlsObj,
    _sid: LPCWSTR,
    settings: *mut *mut c_void,
) -> HRESULT {
    if settings.is_null() {
        return E_POINTER;
    }
    write_null_out(settings);
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(settings, create_wpc_settings(SettingsKind::Games));
    S_OK
}

fn wpc_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            wpc_qi as *const () as usize,
            wpc_add_ref as *const () as usize,
            wpc_release as *const () as usize,
            wpc_get_visibility as *const () as usize,
            wpc_get_user_settings as *const () as usize,
            wpc_get_web_settings as *const () as usize,
            wpc_get_web_filter_info as *const () as usize,
            wpc_get_games_settings as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory for CLSID_WindowsParentalControls
// ---------------------------------------------------------------------------

#[repr(C)]
struct WpcClassFactory {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe extern "win64" fn cf_qi(
    this: *mut WpcClassFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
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
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        cf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn cf_add_ref(this: *mut WpcClassFactory) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "win64" fn cf_release(this: *mut WpcClassFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut WpcClassFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let obj = create_wpc();
    let hr = wpc_qi(obj, riid, ppv);
    wpc_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: *mut WpcClassFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            cf_add_ref as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported wpc.dll entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_WindowsParentalControls {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = Box::into_raw(Box::new(WpcClassFactory {
        vtbl: cf_vtbl(),
        refs: AtomicU32::new(1),
    }));
    let hr = cf_qi(cf, riid, ppv);
    cf_release(cf);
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

pub unsafe extern "win64" fn ApplyParentalControlsW() -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};

    #[test]
    fn windows_parental_controls_and_games_settings() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_WindowsParentalControls, &IID_IClassFactory, &mut cf),
                S_OK
            );

            let mut wpc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IWindowsParentalControls as *const Guid as u64,
                    &mut wpc as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert!(!wpc.is_null());

            // QI base IWindowsParentalControlsCore
            let mut core: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(wpc, &IID_IWindowsParentalControlsCore, &mut core),
                S_OK
            );
            let mut vis: i32 = -1;
            assert_eq!(
                com_call_slot(core, 3, &mut vis as *mut i32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(vis, WPCFLAG_WPC_HIDDEN);
            com_call_release(core);

            // GetGamesSettings (slot 7) -> IWPCGamesSettings::IsBlocked (slot 6) == 0
            let mut gset: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(wpc, 7, 0, &mut gset as *mut *mut c_void as u64, 0),
                S_OK
            );
            let mut reasons: u32 = 0xFF;
            let app_id = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                com_call_slot(
                    gset,
                    6,
                    &app_id as *const Guid as u64,
                    &mut reasons as *mut u32 as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(reasons, 0);

            // IWPCSettings::GetRestrictions (slot 5) == WPCFLAG_NO_RESTRICTION
            let mut restr: u32 = 0xFF;
            assert_eq!(
                com_call_slot(gset, 5, &mut restr as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(restr, WPCFLAG_NO_RESTRICTION);

            // IWindowsParentalControls::GetUserSettings (slot 4) & GetWebSettings (slot 5)
            let mut uset: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(wpc, 4, 0, &mut uset as *mut *mut c_void as u64, 0),
                S_OK
            );
            assert!(!uset.is_null());
            let mut logging: BOOL = TRUE;
            assert_eq!(
                com_call_slot(uset, 3, &mut logging as *mut BOOL as u64, 0, 0),
                S_OK
            );
            assert_eq!(logging, FALSE);
            com_call_release(uset);

            let mut wset: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(wpc, 5, 0, &mut wset as *mut *mut c_void as u64, 0),
                S_OK
            );
            assert!(!wset.is_null());
            let mut web_set: u32 = 99;
            assert_eq!(
                com_call_slot(wset, 6, &mut web_set as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(web_set, 0);
            com_call_release(wset);

            assert_eq!(ApplyParentalControlsW(), E_NOTIMPL);

            com_call_release(gset);
            com_call_release(wpc);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_wpc_table() {
        for name in [
            "ApplyParentalControlsW",
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                crate::lookup("wpc.dll", name).is_some(),
                "missing wpc.dll export {name}"
            );
        }
    }
}
