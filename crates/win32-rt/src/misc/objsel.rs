// Ported from Wine 11.23 dlls/objsel/ and include/objsel.h (LGPL-2.1-or-later)
//! `objsel.dll`: Directory Service Object Picker Dialog COM server
//! (`CLSID_DsObjectPicker` exposing `IDsObjectPicker`, 5 vtable slots).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::strings::{read_wide_z_opt, DEFAULT_MAX_STR_LEN};
use crate::types::{BOOL, E_INVALIDARG, E_POINTER, HRESULT, HWND, S_FALSE, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 include/objsel.h & dlls/objsel/objsel_classes.idl
pub const CLSID_DsObjectPicker: Guid = guid("17d6ccd8-3b7b-11d2-b9e0-00c04fd8dbf7");
pub const IID_IDsObjectPicker: Guid = guid("0c87e64e-3b7a-11d2-b9e0-00c04fd8dbf7");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;

// DSOP_INIT_INFO options
pub const DSOP_FLAG_MULTISELECT: u32 = 0x0000_0001;
pub const DSOP_FLAG_SKIP_TARGET_COMPUTER_DC_CHECK: u32 = 0x0000_0002;

// DSOP_SCOPE_TYPE_* flags
pub const DSOP_SCOPE_TYPE_TARGET_COMPUTER: u32 = 0x0000_0001;
pub const DSOP_SCOPE_TYPE_UPLEVEL_JOINED_DOMAIN: u32 = 0x0000_0002;
pub const DSOP_SCOPE_TYPE_DOWNLEVEL_JOINED_DOMAIN: u32 = 0x0000_0004;
pub const DSOP_SCOPE_TYPE_ENTERPRISE_DOMAIN: u32 = 0x0000_0008;
pub const DSOP_SCOPE_TYPE_GLOBAL_CATALOG: u32 = 0x0000_0010;
pub const DSOP_SCOPE_TYPE_EXTERNAL_UPLEVEL_DOMAIN: u32 = 0x0000_0020;
pub const DSOP_SCOPE_TYPE_EXTERNAL_DOWNLEVEL_DOMAIN: u32 = 0x0000_0040;
pub const DSOP_SCOPE_TYPE_WORKGROUP: u32 = 0x0000_0080;
pub const DSOP_SCOPE_TYPE_USER_ENTERED_UPLEVEL_SCOPE: u32 = 0x0000_0100;
pub const DSOP_SCOPE_TYPE_USER_ENTERED_DOWNLEVEL_SCOPE: u32 = 0x0000_0200;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DSOP_UPLEVEL_FILTER_FLAGS {
    pub flBothModes: u32,
    pub flMixedModeOnly: u32,
    pub flNativeModeOnly: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DSOP_FILTER_FLAGS {
    pub Uplevel: DSOP_UPLEVEL_FILTER_FLAGS,
    pub flDownlevel: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSOP_SCOPE_INIT_INFO {
    pub cbSize: u32,
    pub flType: u32,
    pub flScope: u32,
    pub FilterFlags: DSOP_FILTER_FLAGS,
    pub _pad0: u32,
    pub pwzDcName: *const u16,
    pub pwzADsPath: *const u16,
    pub hr: HRESULT,
    pub _pad1: u32,
}

const _: () = assert!(std::mem::size_of::<DSOP_SCOPE_INIT_INFO>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSOP_INIT_INFO {
    pub cbSize: u32,
    pub _pad0: u32,
    pub pwzTargetComputer: *const u16,
    pub cDsScopeInfos: u32,
    pub _pad1: u32,
    pub aDsScopeInfos: *mut DSOP_SCOPE_INIT_INFO,
    pub flOptions: u32,
    pub cAttributesToFetch: u32,
    pub apwzAttributeNames: *const *const u16,
}

const _: () = assert!(std::mem::size_of::<DSOP_INIT_INFO>() == 48);

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// IDsObjectPicker (5 slots: IUnknown + Initialize + InvokeDialog)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct StoredScope {
    _fl_type: u32,
    _fl_scope: u32,
    _dc_name: Option<String>,
    _ads_path: Option<String>,
}

#[derive(Default)]
struct PickerState {
    initialized: bool,
    target_computer: Option<String>,
    options: u32,
    scopes: Vec<StoredScope>,
    attributes: Vec<String>,
}

struct DsObjectPickerInner {
    state: Mutex<PickerState>,
}

impl Drop for DsObjectPickerInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PPicker = *mut ComObj<DsObjectPickerInner>;

unsafe extern "win64" fn picker_qi(
    this: PPicker,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDsObjectPicker])
}

unsafe extern "win64" fn picker_initialize(
    this: PPicker,
    p_init_info: *const DSOP_INIT_INFO,
) -> HRESULT {
    if this.is_null() || p_init_info.is_null() {
        return E_INVALIDARG;
    }
    let info = std::ptr::read_unaligned(p_init_info);
    if info.cbSize != std::mem::size_of::<DSOP_INIT_INFO>() as u32 {
        return E_INVALIDARG;
    }
    if info.cDsScopeInfos == 0 || info.cDsScopeInfos > 1024 || info.aDsScopeInfos.is_null() {
        return E_INVALIDARG;
    }
    if info.cAttributesToFetch > 1024
        || (info.cAttributesToFetch > 0 && info.apwzAttributeNames.is_null())
    {
        return E_INVALIDARG;
    }

    // Validate every scope struct before mutating caller memory (`scope.hr`).
    let mut parsed_scopes = Vec::with_capacity(info.cDsScopeInfos as usize);
    for i in 0..info.cDsScopeInfos as usize {
        let scope_ptr = info.aDsScopeInfos.add(i);
        let scope = std::ptr::read_unaligned(scope_ptr);
        if scope.cbSize != std::mem::size_of::<DSOP_SCOPE_INIT_INFO>() as u32 {
            return E_INVALIDARG;
        }
        parsed_scopes.push((scope_ptr, scope));
    }

    let target_computer = read_wide_z_opt(info.pwzTargetComputer, DEFAULT_MAX_STR_LEN);
    let mut scopes = Vec::with_capacity(parsed_scopes.len());
    for (scope_ptr, mut scope) in parsed_scopes {
        let dc_name = read_wide_z_opt(scope.pwzDcName, DEFAULT_MAX_STR_LEN);
        let ads_path = read_wide_z_opt(scope.pwzADsPath, DEFAULT_MAX_STR_LEN);
        scope.hr = S_OK;
        std::ptr::write_unaligned(scope_ptr, scope);
        scopes.push(StoredScope {
            _fl_type: scope.flType,
            _fl_scope: scope.flScope,
            _dc_name: dc_name,
            _ads_path: ads_path,
        });
    }

    let mut attributes = Vec::with_capacity(info.cAttributesToFetch as usize);
    for i in 0..info.cAttributesToFetch as usize {
        let attr_ptr = std::ptr::read_unaligned(info.apwzAttributeNames.add(i));
        if let Some(attr) = read_wide_z_opt(attr_ptr, DEFAULT_MAX_STR_LEN) {
            attributes.push(attr);
        }
    }

    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.initialized = true;
    st.target_computer = target_computer;
    st.options = info.flOptions;
    st.scopes = scopes;
    st.attributes = attributes;
    S_OK
}

unsafe extern "win64" fn picker_invoke_dialog(
    this: PPicker,
    _hwnd_parent: HWND,
    ppdo_selections: *mut *mut c_void,
) -> HRESULT {
    if ppdo_selections.is_null() {
        return E_POINTER;
    }
    write_null_out(ppdo_selections);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let initialized = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !initialized {
        return E_UNEXPECTED;
    }
    // S_FALSE signals user cancellation when no interactive Active Directory UI is displayed.
    S_FALSE
}

fn object_picker_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            picker_qi as *const () as usize,
            com_add_ref::<DsObjectPickerInner> as *const () as usize,
            com_release::<DsObjectPickerInner> as *const () as usize,
            picker_initialize as *const () as usize,
            picker_invoke_dialog as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory (5 slots)
// ---------------------------------------------------------------------------

struct ObjSelClassFactory;

impl Drop for ObjSelClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFac = *mut ComObj<ObjSelClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: PClassFac,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PClassFac,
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
    if riid.is_null() {
        return E_INVALIDARG;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let picker = ComObj::new(
        object_picker_vtbl(),
        DsObjectPickerInner {
            state: Mutex::new(PickerState::default()),
        },
    );
    let hr = picker_qi(picker, riid, ppv);
    ComObj::release(picker);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PClassFac, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn class_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ObjSelClassFactory> as *const () as usize,
            com_release::<ObjSelClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (Wine 11.23 objsel.spec)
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
    if clsid != CLSID_DsObjectPicker {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if riid.is_null() {
        return E_INVALIDARG;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(class_factory_vtbl(), ObjSelClassFactory);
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

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw, IID_IUnknown};
    use crate::strings::to_wide_z;
    use crate::types::E_NOINTERFACE;

    #[test]
    fn exports_present_in_objsel_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "objsel.dll")
            .expect("objsel.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == sym),
                "missing export {sym}"
            );
        }
    }

    #[test]
    fn object_picker_initialize_and_invoke_dialog() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_DsObjectPicker, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut picker: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[
                        0,
                        &IID_IDsObjectPicker as *const Guid as u64,
                        &mut picker as *mut _ as u64,
                    ]
                ),
                Some(S_OK as u32 as u64)
            );
            assert!(!picker.is_null());

            // InvokeDialog before Initialize returns E_UNEXPECTED.
            let mut sel = 0x1234usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(picker, 4, &[0, &mut sel as *mut _ as u64]),
                Some(E_UNEXPECTED as u32 as u64)
            );
            assert!(sel.is_null());

            // Null init info fails with E_INVALIDARG.
            assert_eq!(
                com_call_slot_raw(picker, 3, &[0]),
                Some(E_INVALIDARG as u32 as u64)
            );

            // Unaligned DSOP_SCOPE_INIT_INFO & DSOP_INIT_INFO succeed and stamp scope.hr = S_OK.
            let computer = to_wide_z("WORKSTATION");
            let attr = to_wide_z("objectSid");
            let attr_ptrs = [attr.as_ptr()];

            let mut scope_buf = [0u8; std::mem::size_of::<DSOP_SCOPE_INIT_INFO>() + 4];
            let scope_ptr = scope_buf.as_mut_ptr().add(1) as *mut DSOP_SCOPE_INIT_INFO;
            std::ptr::write_unaligned(
                scope_ptr,
                DSOP_SCOPE_INIT_INFO {
                    cbSize: std::mem::size_of::<DSOP_SCOPE_INIT_INFO>() as u32,
                    flType: DSOP_SCOPE_TYPE_TARGET_COMPUTER,
                    flScope: 1,
                    FilterFlags: DSOP_FILTER_FLAGS::default(),
                    _pad0: 0,
                    pwzDcName: std::ptr::null(),
                    pwzADsPath: std::ptr::null(),
                    hr: E_INVALIDARG,
                    _pad1: 0,
                },
            );

            let mut init_buf = [0u8; std::mem::size_of::<DSOP_INIT_INFO>() + 4];
            let init_ptr = init_buf.as_mut_ptr().add(3) as *mut DSOP_INIT_INFO;
            std::ptr::write_unaligned(
                init_ptr,
                DSOP_INIT_INFO {
                    cbSize: std::mem::size_of::<DSOP_INIT_INFO>() as u32,
                    _pad0: 0,
                    pwzTargetComputer: computer.as_ptr(),
                    cDsScopeInfos: 1,
                    _pad1: 0,
                    aDsScopeInfos: scope_ptr,
                    flOptions: DSOP_FLAG_MULTISELECT,
                    cAttributesToFetch: 1,
                    apwzAttributeNames: attr_ptrs.as_ptr(),
                },
            );

            assert_eq!(
                com_call_slot_raw(picker, 3, &[init_ptr as u64]),
                Some(S_OK as u32 as u64)
            );
            let updated_scope = std::ptr::read_unaligned(scope_ptr);
            assert_eq!(updated_scope.hr, S_OK);

            // InvokeDialog after Initialize returns S_FALSE (user cancelled) and NULL selection.
            let mut sel2 = 0x5678usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(picker, 4, &[0, &mut sel2 as *mut _ as u64]),
                Some(S_FALSE as u32 as u64)
            );
            assert!(sel2.is_null());

            // QI for IID_IUnknown succeeds; unknown IID fails.
            let mut unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    picker,
                    0,
                    &[
                        &IID_IUnknown as *const Guid as u64,
                        &mut unk as *mut _ as u64,
                    ]
                ),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(unk, picker);
            com_call_release(unk);

            let mut bad: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    picker,
                    0,
                    &[&Guid::ZERO as *const Guid as u64, &mut bad as *mut _ as u64]
                ),
                Some(E_NOINTERFACE as u32 as u64)
            );
            assert!(bad.is_null());

            com_call_release(picker);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
