// Ported from Wine 11.23 dlls/windows.security.credentials.ui.userconsentverifier/ (LGPL-2.1-or-later)
//! `windows.security.credentials.ui.userconsentverifier.dll`: WinRT
//! `Windows.Security.Credentials.UI.UserConsentVerifier` runtime.
//!
//! Exposes `DllCanUnloadNow`, `DllGetActivationFactory`, and `DllGetClassObject` for
//! `Windows.Security.Credentials.UI.UserConsentVerifier` (`IUserConsentVerifierStatics`),
//! returning completed async operations reporting `DeviceNotPresent` (1).

use crate::com::{
    com_call_release, guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid,
    IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    create_completed_async_u32, write_hstring_out, write_iids_out, write_trust_level,
    CLASS_E_CLASSNOTAVAILABLE,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.security.credentials.ui.idl)
// ---------------------------------------------------------------------------

pub const IID_IUserConsentVerifierStatics: Guid = guid("af4f3f91-564c-4ddc-b8b5-973447627c65");
pub const IID_IAsyncOperation_UserConsentVerifierAvailability: Guid =
    guid("ddd384f3-d818-5d83-ab4b-32119c28587c");
pub const IID_IAsyncOperation_UserConsentVerificationResult: Guid =
    guid("fd596ffd-2318-558f-9dbe-d21df43764a5");

const CLASS_USER_CONSENT_VERIFIER: &str = "Windows.Security.Credentials.UI.UserConsentVerifier";

/// `UserConsentVerifierAvailability::DeviceNotPresent = 1`
const AVAILABILITY_DEVICE_NOT_PRESENT: u32 = 1;
/// `UserConsentVerificationResult::DeviceNotPresent = 1`
const VERIFICATION_DEVICE_NOT_PRESENT: u32 = 1;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IUserConsentVerifierStatics, "IUserConsentVerifierStatics");
        name_iid(
            IID_IAsyncOperation_UserConsentVerifierAvailability,
            "IAsyncOperation<UserConsentVerifierAvailability>",
        );
        name_iid(
            IID_IAsyncOperation_UserConsentVerificationResult,
            "IAsyncOperation<UserConsentVerificationResult>",
        );
    });
}

// ---------------------------------------------------------------------------
// Activation Factory + IUserConsentVerifierStatics
// ---------------------------------------------------------------------------

#[repr(C)]
struct VerifierFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    ref_count: AtomicU32,
}

impl VerifierFactoryObj {
    #[inline]
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
}

unsafe extern "win64" fn vfac_qi(
    this: *mut VerifierFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IUserConsentVerifierStatics {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, &mut (*this).vtbl_statics as *mut _ as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn vfac_add_ref(this: *mut VerifierFactoryObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn vfac_release(this: *mut VerifierFactoryObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    prev - 1
}

unsafe extern "win64" fn vfac_get_iids(
    _this: *mut VerifierFactoryObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(
        &[IID_IActivationFactory, IID_IUserConsentVerifierStatics],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn vfac_get_rcn(_this: *mut VerifierFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_USER_CONSENT_VERIFIER, out)
}

unsafe extern "win64" fn vfac_get_trust(_this: *mut VerifierFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn vfac_activate(
    _this: *mut VerifierFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn vstat_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    vfac_qi(VerifierFactoryObj::from_statics(p), riid, ppv)
}

unsafe extern "win64" fn vstat_add_ref(p: *mut c_void) -> u32 {
    vfac_add_ref(VerifierFactoryObj::from_statics(p))
}

unsafe extern "win64" fn vstat_release(p: *mut c_void) -> u32 {
    vfac_release(VerifierFactoryObj::from_statics(p))
}

unsafe extern "win64" fn vstat_get_iids(
    p: *mut c_void,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    vfac_get_iids(VerifierFactoryObj::from_statics(p), c, i)
}

unsafe extern "win64" fn vstat_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    vfac_get_rcn(VerifierFactoryObj::from_statics(p), out)
}

unsafe extern "win64" fn vstat_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    vfac_get_trust(VerifierFactoryObj::from_statics(p), out)
}

unsafe extern "win64" fn vstat_check_availability_async(
    _p: *mut c_void,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    let op = create_completed_async_u32(
        IID_IAsyncOperation_UserConsentVerifierAvailability,
        "Windows.Foundation.IAsyncOperation`1<Windows.Security.Credentials.UI.UserConsentVerifierAvailability>",
        AVAILABILITY_DEVICE_NOT_PRESENT,
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}

unsafe extern "win64" fn vstat_request_verification_async(
    _p: *mut c_void,
    _message: usize,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    let op = create_completed_async_u32(
        IID_IAsyncOperation_UserConsentVerificationResult,
        "Windows.Foundation.IAsyncOperation`1<Windows.Security.Credentials.UI.UserConsentVerificationResult>",
        VERIFICATION_DEVICE_NOT_PRESENT,
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}

fn verifier_factory_vtbls() -> (*const usize, *const usize) {
    static VTBL_F: OnceLock<[usize; 7]> = OnceLock::new();
    static VTBL_S: OnceLock<[usize; 8]> = OnceLock::new();
    let f = register_vtable_once(&VTBL_F, || {
        [
            vfac_qi as *const () as usize,
            vfac_add_ref as *const () as usize,
            vfac_release as *const () as usize,
            vfac_get_iids as *const () as usize,
            vfac_get_rcn as *const () as usize,
            vfac_get_trust as *const () as usize,
            vfac_activate as *const () as usize,
        ]
    });
    let s = register_vtable_once(&VTBL_S, || {
        [
            vstat_qi as *const () as usize,
            vstat_add_ref as *const () as usize,
            vstat_release as *const () as usize,
            vstat_get_iids as *const () as usize,
            vstat_get_rcn as *const () as usize,
            vstat_get_trust as *const () as usize,
            vstat_check_availability_async as *const () as usize,
            vstat_request_verification_async as *const () as usize,
        ]
    });
    (f, s)
}

fn create_verifier_factory() -> *mut c_void {
    let (vf, vs) = verifier_factory_vtbls();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(VerifierFactoryObj {
        vtbl_factory: vf,
        vtbl_statics: vs,
        ref_count: AtomicU32::new(1),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Internal lookup + DLL Exports
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    if class_name != CLASS_USER_CONSENT_VERIFIER {
        return None;
    }
    let factory = create_verifier_factory();
    let qi_fn: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(std::ptr::read_unaligned(
            std::ptr::read_unaligned(factory as *const *const usize),
        ));
    let hr = qi_fn(factory, iid, out);
    com_call_release(factory);
    Some(hr)
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory_out: *mut *mut c_void,
) -> HRESULT {
    if factory_out.is_null() {
        return E_POINTER;
    }
    write_null_out(factory_out);
    if activatable_class_id == 0 {
        return E_INVALIDARG;
    }
    let class_name = hstring_to_rust(activatable_class_id);
    match try_get_activation_factory(&class_name, &IID_IActivationFactory, factory_out) {
        Some(hr) => hr,
        None => CLASS_E_CLASSNOTAVAILABLE,
    }
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

// ---------------------------------------------------------------------------
// Tests (kept at bottom of file for build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};
    use crate::misc::windows_devices_enumeration::rt::{
        ASYNC_STATUS_COMPLETED, E_ILLEGAL_DELEGATE_ASSIGNMENT, IID_IAsyncInfo,
    };

    unsafe fn vtbl_slot(obj: *mut c_void, idx: usize) -> usize {
        let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
        std::ptr::read_unaligned(vtbl.add(idx))
    }

    #[test]
    fn check_availability_and_request_verification() {
        unsafe {
            let cls = rust_to_hstring(CLASS_USER_CONSENT_VERIFIER).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            assert!(!factory.is_null());
            WindowsDeleteString(cls);

            let qi: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(factory, 0));
            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                qi(factory, &IID_IUserConsentVerifierStatics, &mut statics),
                S_OK
            );
            com_call_release(factory);

            // CheckAvailabilityAsync -> DeviceNotPresent (1)
            let check_async: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(statics, 6));
            let mut op1: *mut c_void = std::ptr::null_mut();
            assert_eq!(check_async(statics, &mut op1), S_OK);
            assert!(!op1.is_null());

            let op1_qi: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(op1, 0));
            let mut info: *mut c_void = std::ptr::null_mut();
            assert_eq!(op1_qi(op1, &IID_IAsyncInfo, &mut info), S_OK);
            let get_status: unsafe extern "win64" fn(*mut c_void, *mut i32) -> HRESULT =
                std::mem::transmute(vtbl_slot(info, 7));
            let mut st = -1i32;
            assert_eq!(get_status(info, &mut st), S_OK);
            assert_eq!(st, ASYNC_STATUS_COMPLETED);
            com_call_release(info);

            let get_results1: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(vtbl_slot(op1, 8));
            let mut avail = 99u32;
            assert_eq!(get_results1(op1, &mut avail), S_OK);
            assert_eq!(avail, AVAILABILITY_DEVICE_NOT_PRESENT);

            // Second put_Completed(null) after first -> E_ILLEGAL_DELEGATE_ASSIGNMENT
            let put_completed: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(op1, 6));
            assert_eq!(put_completed(op1, std::ptr::null_mut()), S_OK);
            assert_eq!(
                put_completed(op1, std::ptr::null_mut()),
                E_ILLEGAL_DELEGATE_ASSIGNMENT
            );
            com_call_release(op1);

            // RequestVerificationAsync -> DeviceNotPresent (1)
            let req_async: unsafe extern "win64" fn(
                *mut c_void,
                usize,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(statics, 7));
            let msg = rust_to_hstring("Confirm action").unwrap();
            let mut op2: *mut c_void = std::ptr::null_mut();
            assert_eq!(req_async(statics, msg, &mut op2), S_OK);
            WindowsDeleteString(msg);
            assert!(!op2.is_null());

            let get_results2: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(vtbl_slot(op2, 8));
            let mut res = 99u32;
            assert_eq!(get_results2(op2, &mut res), S_OK);
            assert_eq!(res, VERIFICATION_DEVICE_NOT_PRESENT);
            com_call_release(op2);
            com_call_release(statics);
        }
    }

    #[test]
    fn unknown_class_and_dll_exports() {
        unsafe {
            let bad = rust_to_hstring("Windows.Security.Credentials.UI.Unknown").unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetActivationFactory(bad, &mut fac),
                CLASS_E_CLASSNOTAVAILABLE
            );
            WindowsDeleteString(bad);

            let mut cls_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&IID_IUnknown, &IID_IUnknown, &mut cls_obj),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(DllCanUnloadNow() == S_OK || DllCanUnloadNow() == S_FALSE);
        }
    }
}
