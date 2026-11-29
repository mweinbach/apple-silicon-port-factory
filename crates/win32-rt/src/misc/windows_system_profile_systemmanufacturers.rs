// Ported from Wine 11.23 dlls/windows.system.profile.systemmanufacturers/ (LGPL-2.1-or-later)
//! windows.system.profile.systemmanufacturers.dll: WinRT
//! `Windows.System.Profile.SystemManufacturers.SmbiosInformation` (`ISmbiosInformationStatics`).

use crate::com::{
    guid, read_guid, register_vtable_once, write_null_out, Guid, IID_IActivationFactory,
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

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const RUNTIME_CLASS_SMBIOS_INFORMATION: &str =
    "Windows.System.Profile.SystemManufacturers.SmbiosInformation";
const SYNTHETIC_SMBIOS_SERIAL: &str = "APPLESILICON0001";

const IID_ISmbiosInformationStatics: Guid = guid("080cca7c-637c-48c4-b728-f9273812db8e");

#[repr(C)]
struct SmbiosFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static STATICS_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe fn from_statics(p: *mut c_void) -> *mut SmbiosFactoryObj {
    let off = std::mem::offset_of!(SmbiosFactoryObj, vtbl_statics);
    (p as *mut u8).sub(off) as *mut SmbiosFactoryObj
}

unsafe extern "win64" fn factory_qi(
    this: *mut SmbiosFactoryObj,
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
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ISmbiosInformationStatics {
        factory_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn factory_add_ref(this: *mut SmbiosFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn factory_release(this: *mut SmbiosFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn factory_get_iids(
    _this: *mut SmbiosFactoryObj,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if count.is_null() || iids.is_null() {
        return E_POINTER;
    }
    let list = [IID_IActivationFactory, IID_ISmbiosInformationStatics];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count, list.len() as u32);
    std::ptr::write_unaligned(iids, mem);
    S_OK
}

unsafe extern "win64" fn factory_get_runtime_class_name(
    _this: *mut SmbiosFactoryObj,
    class_name: *mut usize,
) -> HRESULT {
    if class_name.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RUNTIME_CLASS_SMBIOS_INFORMATION) {
        Ok(h) => {
            std::ptr::write_unaligned(class_name, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn factory_get_trust_level(
    _this: *mut SmbiosFactoryObj,
    trust: *mut i32,
) -> HRESULT {
    if trust.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust, 0);
    S_OK
}

unsafe extern "win64" fn factory_activate_instance(
    _this: *mut SmbiosFactoryObj,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn statics_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    factory_qi(from_statics(p), riid, ppv)
}

unsafe extern "win64" fn statics_add_ref(p: *mut c_void) -> u32 {
    factory_add_ref(from_statics(p))
}

unsafe extern "win64" fn statics_release(p: *mut c_void) -> u32 {
    factory_release(from_statics(p))
}

unsafe extern "win64" fn statics_get_iids(
    p: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    factory_get_iids(from_statics(p), count, iids)
}

unsafe extern "win64" fn statics_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    factory_get_runtime_class_name(from_statics(p), out)
}

unsafe extern "win64" fn statics_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    factory_get_trust_level(from_statics(p), out)
}

unsafe extern "win64" fn statics_get_serial_number(
    _p: *mut c_void,
    value: *mut usize,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(SYNTHETIC_SMBIOS_SERIAL) {
        Ok(h) => {
            std::ptr::write_unaligned(value, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn factory_vtbl() -> *const usize {
    register_vtable_once(&FACTORY_VTBL, || {
        [
            factory_qi as *const () as usize,
            factory_add_ref as *const () as usize,
            factory_release as *const () as usize,
            factory_get_iids as *const () as usize,
            factory_get_runtime_class_name as *const () as usize,
            factory_get_trust_level as *const () as usize,
            factory_activate_instance as *const () as usize,
        ]
    })
}

fn statics_vtbl() -> *const usize {
    register_vtable_once(&STATICS_VTBL, || {
        [
            statics_qi as *const () as usize,
            statics_add_ref as *const () as usize,
            statics_release as *const () as usize,
            statics_get_iids as *const () as usize,
            statics_get_rcn as *const () as usize,
            statics_get_trust as *const () as usize,
            statics_get_serial_number as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if class_name == RUNTIME_CLASS_SMBIOS_INFORMATION {
        let obj = Box::into_raw(Box::new(SmbiosFactoryObj {
            vtbl_factory: factory_vtbl(),
            vtbl_statics: statics_vtbl(),
            refs: AtomicU32::new(1),
        }));
        let hr = factory_qi(obj, iid, out);
        factory_release(obj);
        return Some(hr);
    }
    None
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    try_get_activation_factory(&name, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::combase::WindowsDeleteString;

    #[test]
    fn smbios_serial_number_is_deterministic() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let cls = rust_to_hstring(RUNTIME_CLASS_SMBIOS_INFORMATION).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            let _ = WindowsDeleteString(cls);

            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_ISmbiosInformationStatics, &mut statics), S_OK);

            let mut serial: usize = 0;
            assert_eq!(com_call_slot(statics, 6, &mut serial as *mut usize as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(serial), SYNTHETIC_SMBIOS_SERIAL);
            let _ = WindowsDeleteString(serial);

            assert_eq!(com_call_slot(statics, 6, 0, 0, 0), E_POINTER);

            com_call_release(statics);
            com_call_release(factory);
        }
    }

    #[test]
    fn exports_present_in_systemmanufacturers_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_system_profile_systemmanufacturers.dll")
            .expect("windows_system_profile_systemmanufacturers.dll missing");
        for sym in ["DllCanUnloadNow", "DllGetActivationFactory", "DllGetClassObject"] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
