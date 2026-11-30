// Ported from Wine 11.23 dlls/msident/ and include/msident.idl (LGPL-2.1-or-later)
//! `msident.dll`: Microsoft User Identity Manager COM server
//! (`CLSID_UserIdentityManager` exposing `IUserIdentityManager` and
//! `IEnumUserIdentity`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::types::{BOOL, E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, HWND, S_FALSE, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 include/msident.idl & dlls/msident/msident_classes.idl
pub const CLSID_UserIdentityManager: Guid = guid("a9ae6c91-1d1b-11d2-b21a-00c04fa357fa");
pub const IID_IUserIdentity: Guid = guid("a9ae6c8e-1d1b-11d2-b21a-00c04fa357fa");
pub const IID_IEnumUserIdentity: Guid = guid("a9ae6c8f-1d1b-11d2-b21a-00c04fa357fa");
pub const IID_IUserIdentityManager: Guid = guid("a9ae6c90-1d1b-11d2-b21a-00c04fa357fa");

// Identity Manager HRESULT constants (include/msident.idl)
pub const E_IDENTITIES_DISABLED: HRESULT = 0x8000_7110u32 as i32;
pub const S_IDENTITIES_DISABLED: HRESULT = 0x0000_7110u32 as i32;
pub const E_NO_CURRENT_IDENTITY: HRESULT = 0x8000_7111u32 as i32;
pub const E_USER_CANCELLED: HRESULT = 0x8000_7112u32 as i32;
pub const E_PROCESS_CANCELLED_SWITCH: HRESULT = 0x8000_7113u32 as i32;
pub const E_IDENTITY_NOT_FOUND: HRESULT = 0x8000_7114u32 as i32;
pub const E_IDENTITY_EXISTS: HRESULT = 0x8000_7115u32 as i32;
pub const E_IDENTITY_CHANGING: HRESULT = 0x8000_7116u32 as i32;

pub const GIF_ROAMING_FOLDER: u32 = 0x0001;
pub const GIF_NON_ROAMING_FOLDER: u32 = 0x0002;
pub const UIMI_CREATE_NEW_IDENTITY: u32 = 0x0001;
pub const UIL_FORCE_UI: u32 = 0x8000_0001;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// IEnumUserIdentity (8 slots: IUnknown + Next, Skip, Reset, Clone, GetCount)
// ---------------------------------------------------------------------------

struct EnumUserIdentityInner;

impl Drop for EnumUserIdentityInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PEnumIdentity = *mut ComObj<EnumUserIdentityInner>;

unsafe extern "win64" fn enum_qi(
    this: PEnumIdentity,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumUserIdentity])
}

unsafe extern "win64" fn enum_next(
    _this: PEnumIdentity,
    celt: u32,
    rgelt: *mut *mut c_void,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    if celt > 0 && rgelt.is_null() {
        return E_POINTER;
    }
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, 0);
    }
    if celt == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_skip(_this: PEnumIdentity, celt: u32) -> HRESULT {
    if celt == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_reset(_this: PEnumIdentity) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn enum_clone(_this: PEnumIdentity, ppenum: *mut *mut c_void) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(enum_user_identity_vtbl(), EnumUserIdentityInner);
    std::ptr::write_unaligned(ppenum, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn enum_get_count(_this: PEnumIdentity, pn_count: *mut u32) -> HRESULT {
    if pn_count.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pn_count, 0);
    S_OK
}

fn enum_user_identity_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            enum_qi as *const () as usize,
            com_add_ref::<EnumUserIdentityInner> as *const () as usize,
            com_release::<EnumUserIdentityInner> as *const () as usize,
            enum_next as *const () as usize,
            enum_skip as *const () as usize,
            enum_reset as *const () as usize,
            enum_clone as *const () as usize,
            enum_get_count as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IUserIdentityManager (8 slots: IUnknown + EnumIdentities, ManageIdentities,
// Logon, Logoff, GetIdentityByCookie)
// ---------------------------------------------------------------------------

struct UserIdentityManagerInner;

impl Drop for UserIdentityManagerInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PIdentityMgr = *mut ComObj<UserIdentityManagerInner>;

unsafe extern "win64" fn mgr_qi(
    this: PIdentityMgr,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUserIdentityManager])
}

unsafe extern "win64" fn mgr_enum_identities(
    _this: PIdentityMgr,
    pp_enum_user: *mut *mut c_void,
) -> HRESULT {
    if pp_enum_user.is_null() {
        return E_POINTER;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(enum_user_identity_vtbl(), EnumUserIdentityInner);
    std::ptr::write_unaligned(pp_enum_user, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn mgr_manage_identities(
    _this: PIdentityMgr,
    _hwnd_parent: HWND,
    _flags: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mgr_logon(
    _this: PIdentityMgr,
    _hwnd_parent: HWND,
    _flags: u32,
    pp_identity: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_identity);
    E_USER_CANCELLED
}

unsafe extern "win64" fn mgr_logoff(_this: PIdentityMgr, _hwnd_parent: HWND) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mgr_get_identity_by_cookie(
    _this: PIdentityMgr,
    uid_cookie: *const Guid,
    pp_identity: *mut *mut c_void,
) -> HRESULT {
    if pp_identity.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_identity);
    if uid_cookie.is_null() {
        return E_INVALIDARG;
    }
    E_IDENTITY_NOT_FOUND
}

fn identity_manager_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mgr_qi as *const () as usize,
            com_add_ref::<UserIdentityManagerInner> as *const () as usize,
            com_release::<UserIdentityManagerInner> as *const () as usize,
            mgr_enum_identities as *const () as usize,
            mgr_manage_identities as *const () as usize,
            mgr_logon as *const () as usize,
            mgr_logoff as *const () as usize,
            mgr_get_identity_by_cookie as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory (5 slots)
// ---------------------------------------------------------------------------

struct MsIdentClassFactory;

impl Drop for MsIdentClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFac = *mut ComObj<MsIdentClassFactory>;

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
    let mgr = ComObj::new(identity_manager_vtbl(), UserIdentityManagerInner);
    let hr = mgr_qi(mgr, riid, ppv);
    ComObj::release(mgr);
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
            com_add_ref::<MsIdentClassFactory> as *const () as usize,
            com_release::<MsIdentClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (Wine 11.23 msident.spec)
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
    if clsid != CLSID_UserIdentityManager {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if riid.is_null() {
        return E_INVALIDARG;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(class_factory_vtbl(), MsIdentClassFactory);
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
    use crate::com::{com_call_release, com_call_slot_raw};

    #[test]
    fn exports_present_in_msident_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "msident.dll")
            .expect("msident.dll registered");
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
    fn user_identity_manager_and_enumerator_lifecycle() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_UserIdentityManager, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[
                        0,
                        &IID_IUserIdentityManager as *const Guid as u64,
                        &mut mgr as *mut _ as u64,
                    ]
                ),
                Some(S_OK as u32 as u64)
            );
            assert!(!mgr.is_null());

            // EnumIdentities -> empty IEnumUserIdentity with count 0.
            let mut en: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(mgr, 3, &[&mut en as *mut _ as u64]),
                Some(S_OK as u32 as u64)
            );
            assert!(!en.is_null());

            let mut count: u32 = 42;
            assert_eq!(
                com_call_slot_raw(en, 7, &[&mut count as *mut u32 as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(count, 0);

            let mut item: *mut c_void = std::ptr::null_mut();
            let mut fetched: u32 = 9;
            assert_eq!(
                com_call_slot_raw(
                    en,
                    3,
                    &[
                        1,
                        &mut item as *mut _ as u64,
                        &mut fetched as *mut u32 as u64,
                    ]
                ),
                Some(S_FALSE as u32 as u64)
            );
            assert_eq!(fetched, 0);
            assert_eq!(com_call_slot_raw(en, 4, &[1]), Some(S_FALSE as u32 as u64));
            assert_eq!(com_call_slot_raw(en, 5, &[]), Some(S_OK as u32 as u64));

            // Clone enumerator.
            let mut cloned: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(en, 6, &[&mut cloned as *mut _ as u64]),
                Some(S_OK as u32 as u64)
            );
            assert!(!cloned.is_null());
            com_call_release(cloned);
            com_call_release(en);

            // ManageIdentities / Logon / Logoff / GetIdentityByCookie.
            assert_eq!(
                com_call_slot_raw(mgr, 4, &[0, 0]),
                Some(E_NOTIMPL as u32 as u64)
            );
            let mut id_out = 0x1usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(mgr, 5, &[0, 0, &mut id_out as *mut _ as u64]),
                Some(E_USER_CANCELLED as u32 as u64)
            );
            assert!(id_out.is_null());
            assert_eq!(
                com_call_slot_raw(mgr, 6, &[0]),
                Some(E_NOTIMPL as u32 as u64)
            );

            let mut id_out2 = 0x1usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    mgr,
                    7,
                    &[
                        &Guid::ZERO as *const Guid as u64,
                        &mut id_out2 as *mut _ as u64,
                    ]
                ),
                Some(E_IDENTITY_NOT_FOUND as u32 as u64)
            );
            assert!(id_out2.is_null());

            com_call_release(mgr);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
