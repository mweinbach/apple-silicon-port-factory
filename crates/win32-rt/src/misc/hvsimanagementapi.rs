// Ported from Wine 11.23 dlls/hvsimanagementapi/ (LGPL-2.1-or-later)
//! `hvsimanagementapi.dll`: WinRT
//! `Windows.Security.Isolation.IsolatedWindowsEnvironmentHost` activation factory.

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants and IIDs (<windows.security.isolation.idl>)
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub const IID_IIsolatedWindowsEnvironmentHostStatics: Guid =
    guid("2c0e22c7-05a0-517a-b81c-6ee8790c381f");

const CLASS_ISOLATED_HOST: &str = "Windows.Security.Isolation.IsolatedWindowsEnvironmentHost";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(
            IID_IIsolatedWindowsEnvironmentHostStatics,
            "IIsolatedWindowsEnvironmentHostStatics",
        );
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
// IsolatedWindowsEnvironmentHost Activation Factory (dual-vtable)
// ---------------------------------------------------------------------------

#[repr(C)]
struct IsolatedHostFactory {
    factory_vtbl: *const usize,
    statics_vtbl: *const usize,
    refs: AtomicU32,
}

impl IsolatedHostFactory {
    unsafe fn from_statics(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn fac_qi(
    this: *mut IsolatedHostFactory,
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
    if iid == IID_IIsolatedWindowsEnvironmentHostStatics {
        fac_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn fac_add_ref(this: *mut IsolatedHostFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn fac_release(this: *mut IsolatedHostFactory) -> u32 {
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
    this: *mut IsolatedHostFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[
            IID_IActivationFactory,
            IID_IIsolatedWindowsEnvironmentHostStatics,
        ],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn fac_get_runtime_class_name(
    this: *mut IsolatedHostFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_ISOLATED_HOST, class_name)
}

unsafe extern "win64" fn fac_get_trust_level(
    this: *mut IsolatedHostFactory,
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
    _this: *mut IsolatedHostFactory,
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
    fac_qi(IsolatedHostFactory::from_statics(iface), riid, ppv)
}

unsafe extern "win64" fn statics_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    fac_add_ref(IsolatedHostFactory::from_statics(iface))
}

unsafe extern "win64" fn statics_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    fac_release(IsolatedHostFactory::from_statics(iface))
}

unsafe extern "win64" fn statics_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    fac_get_iids(IsolatedHostFactory::from_statics(iface), count_out, iids_out)
}

unsafe extern "win64" fn statics_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    fac_get_runtime_class_name(IsolatedHostFactory::from_statics(iface), class_name)
}

unsafe extern "win64" fn statics_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    fac_get_trust_level(IsolatedHostFactory::from_statics(iface), trust_level)
}

unsafe extern "win64" fn statics_get_is_ready(iface: *mut c_void, value: *mut u8) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    // Honest: Hyper-V Isolated Windows Environment (HVSI) is not present on Apple platforms.
    std::ptr::write_unaligned(value, 0);
    S_OK
}

unsafe extern "win64" fn statics_get_host_errors(
    _iface: *mut c_void,
    value: *mut *mut c_void,
) -> HRESULT {
    write_null_out(value);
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
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            statics_qi as *const () as usize,
            statics_add_ref as *const () as usize,
            statics_release as *const () as usize,
            statics_get_iids as *const () as usize,
            statics_get_runtime_class_name as *const () as usize,
            statics_get_trust_level as *const () as usize,
            statics_get_is_ready as *const () as usize,
            statics_get_host_errors as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported hvsimanagementapi.dll entry points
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
    if hstring_to_rust(class_id) == CLASS_ISOLATED_HOST {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(IsolatedHostFactory {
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
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn isolated_host_is_ready_false() {
        unsafe {
            let cname = rust_to_hstring(CLASS_ISOLATED_HOST).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cname, &mut factory), S_OK);
            WindowsDeleteString(cname);

            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(
                    factory,
                    &IID_IIsolatedWindowsEnvironmentHostStatics,
                    &mut statics
                ),
                S_OK
            );

            let mut ready: u8 = 1;
            assert_eq!(
                com_call_slot(statics, 6, &mut ready as *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(ready, 0);

            let mut errs: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(statics, 7, &mut errs as *mut *mut c_void as u64, 0, 0),
                E_NOTIMPL
            );

            com_call_release(statics);
            com_call_release(factory);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_hvsimanagementapi_table() {
        for name in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
        ] {
            assert!(
                crate::lookup("hvsimanagementapi.dll", name).is_some(),
                "missing hvsimanagementapi.dll export {name}"
            );
        }
    }
}
