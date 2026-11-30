// Ported from Wine 11.23 dlls/capabilityaccessmanagerclient/ (LGPL-2.1-or-later)
//! `capabilityaccessmanagerclient.dll`: WinRT
//! `Windows.Security.Authorization.AppCapabilityAccess.AppCapability` activation factory.

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, ComPtr, Guid,
    IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{
    hstring_to_rust, rust_to_hstring, WindowsDeleteString, WindowsDuplicateString,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants and IIDs (<windows.security.authorization.appcapabilityaccess.idl>)
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// AppCapabilityAccessStatus
pub const APP_CAPABILITY_ACCESS_DENIED_BY_SYSTEM: i32 = 0;
pub const APP_CAPABILITY_ACCESS_NOT_DECLARED_BY_APP: i32 = 1;
pub const APP_CAPABILITY_ACCESS_DENIED_BY_USER: i32 = 2;
pub const APP_CAPABILITY_ACCESS_USER_PROMPT_REQUIRED: i32 = 3;
pub const APP_CAPABILITY_ACCESS_ALLOWED: i32 = 4;

pub const IID_IAppCapability: Guid = guid("4c49d915-8a2a-4295-9437-2df7c396aff4");
pub const IID_IAppCapability2: Guid = guid("11c7ccb6-c74f-50a3-b960-88008767d939");
pub const IID_IAppCapabilityStatics: Guid = guid("7c353e2a-46ee-44e5-af3d-6ad3fc49bd22");

const CLASS_APP_CAPABILITY: &str =
    "Windows.Security.Authorization.AppCapabilityAccess.AppCapability";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static NEXT_TOKEN: AtomicI64 = AtomicI64::new(1);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IAppCapability, "IAppCapability");
        name_iid(IID_IAppCapability2, "IAppCapability2");
        name_iid(IID_IAppCapabilityStatics, "IAppCapabilityStatics");
    });
}

unsafe fn write_iids_out(iids: &[Guid], count_out: *mut u32, iids_out: *mut *mut Guid) -> HRESULT {
    if count_out.is_null() || iids_out.is_null() {
        return E_POINTER;
    }
    let bytes = iids.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(bytes) as *mut Guid;
    if mem.is_null() {
        std::ptr::write_unaligned(count_out, 0);
        std::ptr::write_unaligned(iids_out, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    for (i, g) in iids.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count_out, iids.len() as u32);
    std::ptr::write_unaligned(iids_out, mem);
    S_OK
}

unsafe fn write_hstring_out(s: &str, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(s) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// AppCapability instance (IAppCapability + IAppCapability2)
// ---------------------------------------------------------------------------

struct CapabilityState {
    display_message: usize,
    handlers: Vec<(i64, ComPtr)>,
}

#[repr(C)]
struct CapabilityObj {
    cap1_vtbl: *const usize,
    cap2_vtbl: *const usize,
    refs: AtomicU32,
    name: usize,
    state: Mutex<CapabilityState>,
}

impl CapabilityObj {
    unsafe fn from_cap2(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, cap2_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe fn create_capability(cap_name: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut dup: usize = 0;
    let hr = WindowsDuplicateString(cap_name, &mut dup);
    if hr < 0 {
        return hr;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(CapabilityObj {
        cap1_vtbl: cap1_vtbl(),
        cap2_vtbl: cap2_vtbl(),
        refs: AtomicU32::new(1),
        name: dup,
        state: Mutex::new(CapabilityState {
            display_message: 0,
            handlers: Vec::new(),
        }),
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn cap1_qi(
    this: *mut CapabilityObj,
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
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IAppCapability
    {
        cap1_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IAppCapability2 {
        cap1_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).cap2_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn cap1_add_ref(this: *mut CapabilityObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn cap1_release(this: *mut CapabilityObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (msg, handlers) = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            let m = std::mem::take(&mut st.display_message);
            let h = std::mem::take(&mut st.handlers);
            (m, h)
        };
        drop(handlers);
        let _ = WindowsDeleteString(msg);
        let _ = WindowsDeleteString((*this).name);
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cap1_get_iids(
    this: *mut CapabilityObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IAppCapability, IID_IAppCapability2], count_out, iids_out)
}

unsafe extern "win64" fn cap1_get_runtime_class_name(
    this: *mut CapabilityObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_APP_CAPABILITY, class_name)
}

unsafe extern "win64" fn cap1_get_trust_level(
    this: *mut CapabilityObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn cap1_get_capability_name(
    this: *mut CapabilityObj,
    out_name: *mut usize,
) -> HRESULT {
    if out_name.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    WindowsDuplicateString((*this).name, out_name)
}

unsafe extern "win64" fn cap1_get_user(
    _this: *mut CapabilityObj,
    out_user: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_user);
    E_NOTIMPL
}

unsafe extern "win64" fn cap1_request_access_async(
    _this: *mut CapabilityObj,
    operation: *mut *mut c_void,
) -> HRESULT {
    write_null_out(operation);
    E_NOTIMPL
}

unsafe extern "win64" fn cap1_check_access(
    this: *mut CapabilityObj,
    result: *mut i32,
) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(result, APP_CAPABILITY_ACCESS_ALLOWED);
    S_OK
}

unsafe extern "win64" fn cap1_add_access_changed(
    this: *mut CapabilityObj,
    handler: *mut c_void,
    token_out: *mut i64,
) -> HRESULT {
    if token_out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(handler);
    let tok = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    if let Some(cp) = retained {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.handlers.push((tok, cp));
    }
    std::ptr::write_unaligned(token_out, tok);
    S_OK
}

unsafe extern "win64" fn cap1_remove_access_changed(
    this: *mut CapabilityObj,
    token: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.handlers
            .iter()
            .position(|(t, _)| *t == token)
            .map(|idx| st.handlers.remove(idx).1)
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn cap2_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    cap1_qi(CapabilityObj::from_cap2(iface), riid, ppv)
}

unsafe extern "win64" fn cap2_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    cap1_add_ref(CapabilityObj::from_cap2(iface))
}

unsafe extern "win64" fn cap2_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    cap1_release(CapabilityObj::from_cap2(iface))
}

unsafe extern "win64" fn cap2_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    cap1_get_iids(CapabilityObj::from_cap2(iface), count_out, iids_out)
}

unsafe extern "win64" fn cap2_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    cap1_get_runtime_class_name(CapabilityObj::from_cap2(iface), class_name)
}

unsafe extern "win64" fn cap2_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    cap1_get_trust_level(CapabilityObj::from_cap2(iface), trust_level)
}

unsafe extern "win64" fn cap2_get_display_message(
    iface: *mut c_void,
    out_msg: *mut usize,
) -> HRESULT {
    if out_msg.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = CapabilityObj::from_cap2(iface);
    let mut dup: usize = 0;
    let hr = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        WindowsDuplicateString(st.display_message, &mut dup)
    };
    if hr >= 0 {
        std::ptr::write_unaligned(out_msg, dup);
    } else {
        std::ptr::write_unaligned(out_msg, 0);
    }
    hr
}

unsafe extern "win64" fn cap2_put_display_message(iface: *mut c_void, msg: usize) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let mut dup: usize = 0;
    let hr = WindowsDuplicateString(msg, &mut dup);
    if hr < 0 {
        return hr;
    }
    let this = CapabilityObj::from_cap2(iface);
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.display_message, dup)
    };
    let _ = WindowsDeleteString(old);
    S_OK
}

fn cap1_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cap1_qi as *const () as usize,
            cap1_add_ref as *const () as usize,
            cap1_release as *const () as usize,
            cap1_get_iids as *const () as usize,
            cap1_get_runtime_class_name as *const () as usize,
            cap1_get_trust_level as *const () as usize,
            cap1_get_capability_name as *const () as usize,
            cap1_get_user as *const () as usize,
            cap1_request_access_async as *const () as usize,
            cap1_check_access as *const () as usize,
            cap1_add_access_changed as *const () as usize,
            cap1_remove_access_changed as *const () as usize,
        ]
    })
}

fn cap2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cap2_qi as *const () as usize,
            cap2_add_ref as *const () as usize,
            cap2_release as *const () as usize,
            cap2_get_iids as *const () as usize,
            cap2_get_runtime_class_name as *const () as usize,
            cap2_get_trust_level as *const () as usize,
            cap2_get_display_message as *const () as usize,
            cap2_put_display_message as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// AppCapability Activation Factory + IAppCapabilityStatics
// ---------------------------------------------------------------------------

#[repr(C)]
struct CapabilityFactory {
    factory_vtbl: *const usize,
    statics_vtbl: *const usize,
    refs: AtomicU32,
}

impl CapabilityFactory {
    unsafe fn from_statics(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn fac_qi(
    this: *mut CapabilityFactory,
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
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        fac_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IAppCapabilityStatics {
        fac_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn fac_add_ref(this: *mut CapabilityFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn fac_release(this: *mut CapabilityFactory) -> u32 {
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

unsafe extern "win64" fn fac_get_iids(
    this: *mut CapabilityFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[IID_IActivationFactory, IID_IAppCapabilityStatics],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn fac_get_runtime_class_name(
    this: *mut CapabilityFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_APP_CAPABILITY, class_name)
}

unsafe extern "win64" fn fac_get_trust_level(
    this: *mut CapabilityFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn fac_activate_instance(
    _this: *mut CapabilityFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn statics_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    fac_qi(CapabilityFactory::from_statics(iface), riid, ppv)
}

unsafe extern "win64" fn statics_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    fac_add_ref(CapabilityFactory::from_statics(iface))
}

unsafe extern "win64" fn statics_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    fac_release(CapabilityFactory::from_statics(iface))
}

unsafe extern "win64" fn statics_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    fac_get_iids(CapabilityFactory::from_statics(iface), count_out, iids_out)
}

unsafe extern "win64" fn statics_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    fac_get_runtime_class_name(CapabilityFactory::from_statics(iface), class_name)
}

unsafe extern "win64" fn statics_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    fac_get_trust_level(CapabilityFactory::from_statics(iface), trust_level)
}

unsafe extern "win64" fn statics_request_access_for_caps_async(
    _iface: *mut c_void,
    _cap_names: *mut c_void,
    operations: *mut *mut c_void,
) -> HRESULT {
    write_null_out(operations);
    E_NOTIMPL
}

unsafe extern "win64" fn statics_request_access_for_caps_for_user_async(
    _iface: *mut c_void,
    _user: *mut c_void,
    _cap_names: *mut c_void,
    operations: *mut *mut c_void,
) -> HRESULT {
    write_null_out(operations);
    E_NOTIMPL
}

unsafe extern "win64" fn statics_create(
    iface: *mut c_void,
    cap_name: usize,
    result: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(result);
        return E_INVALIDARG;
    }
    create_capability(cap_name, result)
}

unsafe extern "win64" fn statics_create_with_pid_for_user(
    _iface: *mut c_void,
    _user: *mut c_void,
    _cap_name: usize,
    _pid: u32,
    result: *mut *mut c_void,
) -> HRESULT {
    write_null_out(result);
    E_NOTIMPL
}

fn fac_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fac_qi as *const () as usize,
            fac_add_ref as *const () as usize,
            fac_release as *const () as usize,
            fac_get_iids as *const () as usize,
            fac_get_runtime_class_name as *const () as usize,
            fac_get_trust_level as *const () as usize,
            fac_activate_instance as *const () as usize,
        ]
    })
}

fn statics_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            statics_qi as *const () as usize,
            statics_add_ref as *const () as usize,
            statics_release as *const () as usize,
            statics_get_iids as *const () as usize,
            statics_get_runtime_class_name as *const () as usize,
            statics_get_trust_level as *const () as usize,
            statics_request_access_for_caps_async as *const () as usize,
            statics_request_access_for_caps_for_user_async as *const () as usize,
            statics_create as *const () as usize,
            statics_create_with_pid_for_user as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported capabilityaccessmanagerclient.dll entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetActivationFactory(
    class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    if hstring_to_rust(class_id) == CLASS_APP_CAPABILITY {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(CapabilityFactory {
            factory_vtbl: fac_vtbl(),
            statics_vtbl: statics_vtbl(),
            refs: AtomicU32::new(1),
        }));
        std::ptr::write_unaligned(factory, obj as *mut c_void);
        return S_OK;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::combase::{hstring_to_rust, rust_to_hstring, WindowsDeleteString};

    #[test]
    fn app_capability_create_name_and_check_access() {
        unsafe {
            let cname = rust_to_hstring(CLASS_APP_CAPABILITY).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cname, &mut factory), S_OK);
            WindowsDeleteString(cname);

            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(factory, &IID_IAppCapabilityStatics, &mut statics),
                S_OK
            );

            let cap_name = rust_to_hstring("microphone").unwrap();
            let mut cap: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    statics,
                    8, // Create
                    cap_name as u64,
                    &mut cap as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            WindowsDeleteString(cap_name);
            assert!(!cap.is_null());

            let mut out_name: usize = 0;
            assert_eq!(
                com_call_slot(cap, 6, &mut out_name as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(hstring_to_rust(out_name), "microphone");
            WindowsDeleteString(out_name);

            let mut status: i32 = -1;
            assert_eq!(
                com_call_slot(cap, 9, &mut status as *mut i32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(status, APP_CAPABILITY_ACCESS_ALLOWED);

            // IAppCapability2 DisplayMessage round-trip
            let mut cap2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(cap, &IID_IAppCapability2, &mut cap2), S_OK);
            let msg = rust_to_hstring("Voice chat").unwrap();
            assert_eq!(com_call_slot(cap2, 7, msg as u64, 0, 0), S_OK);
            WindowsDeleteString(msg);
            let mut got_msg: usize = 0;
            assert_eq!(
                com_call_slot(cap2, 6, &mut got_msg as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(hstring_to_rust(got_msg), "Voice chat");
            WindowsDeleteString(got_msg);

            // Cross-thread stress test for concurrent get_DisplayMessage / put_DisplayMessage
            let cap2_addr = cap2 as usize;
            let writer = std::thread::spawn(move || {
                for i in 0..200u32 {
                    let s = if i % 2 == 0 { "MsgA" } else { "MsgB" };
                    let h = rust_to_hstring(s).unwrap();
                    assert_eq!(com_call_slot(cap2_addr as *mut c_void, 7, h as u64, 0, 0), S_OK);
                    WindowsDeleteString(h);
                }
            });
            for _ in 0..200u32 {
                let mut h: usize = 0;
                assert_eq!(
                    com_call_slot(cap2, 6, &mut h as *mut usize as u64, 0, 0),
                    S_OK
                );
                let val = hstring_to_rust(h);
                assert!(val == "Voice chat" || val == "MsgA" || val == "MsgB");
                WindowsDeleteString(h);
            }
            writer.join().unwrap();

            com_call_release(cap2);
            com_call_release(cap);
            com_call_release(statics);
            com_call_release(factory);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_capabilityaccessmanagerclient_table() {
        for name in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
        ] {
            assert!(
                crate::lookup("capabilityaccessmanagerclient.dll", name).is_some(),
                "missing capabilityaccessmanagerclient.dll export {name}"
            );
        }
    }
}
