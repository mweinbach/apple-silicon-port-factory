// Ported from Wine 11.23 dlls/windows.system.profile.systemid/ (LGPL-2.1-or-later)
//! windows.system.profile.systemid.dll: WinRT
//! `Windows.System.Profile.SystemIdentification` (`ISystemIdentificationStatics`,
//! `ISystemIdentificationInfo`) with deterministic machine ID buffer.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IActivationFactory, IID_IAgileObject,
    IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::windows_storage::create_buffer;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const RC_SYSTEM_ID: &str = "Windows.System.Profile.SystemIdentification";
const RC_SYSTEM_ID_INFO: &str = "Windows.System.Profile.SystemIdentificationInfo";

const IID_ISystemIdentificationStatics: Guid = guid("5581f42a-d3df-4d93-a37d-c41a616c6d01");
const IID_ISystemIdentificationInfo: Guid = guid("0c659e7d-c3c2-4d33-a2df-21bc41916eb3");

// SystemIdentificationSource enum
const SYSTEM_ID_SOURCE_REGISTRY: i32 = 3;

/// Deterministic 16-byte publisher/machine ID (identical across calls, zero PII).
fn deterministic_machine_id(salt: &[u8]) -> [u8; 16] {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0xaf63_dc4c_8601_ec8c;
    for &b in b"apple-silicon-port-factory-system-id".iter().chain(salt.iter()) {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 ^= (b as u64).wrapping_add(0x9e);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&h1.to_le_bytes());
    out[8..16].copy_from_slice(&h2.to_le_bytes());
    out
}

struct SystemIdInfoInner {
    buffer: usize,
    source: i32,
}

impl Drop for SystemIdInfoInner {
    fn drop(&mut self) {
        if self.buffer != 0 {
            unsafe { com_call_release(self.buffer as *mut c_void) };
        }
    }
}

static INFO_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

unsafe extern "win64" fn info_qi(
    this: *mut ComObj<SystemIdInfoInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IInspectable, IID_IAgileObject, IID_ISystemIdentificationInfo],
    )
}
unsafe extern "win64" fn info_get_iids(
    _this: *mut ComObj<SystemIdInfoInner>,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let mem = CoTaskMemAlloc(std::mem::size_of::<Guid>()) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(mem, IID_ISystemIdentificationInfo);
    std::ptr::write_unaligned(c, 1);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn info_get_rcn(
    _this: *mut ComObj<SystemIdInfoInner>,
    o: *mut usize,
) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_SYSTEM_ID_INFO) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn info_get_trust(
    _this: *mut ComObj<SystemIdInfoInner>,
    o: *mut i32,
) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn info_get_id(
    this: *mut ComObj<SystemIdInfoInner>,
    value: *mut *mut c_void,
) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    let buf = ComObj::inner(this).buffer as *mut c_void;
    if !buf.is_null() {
        com_call_add_ref(buf);
    }
    std::ptr::write_unaligned(value, buf);
    S_OK
}
unsafe extern "win64" fn info_get_source(
    this: *mut ComObj<SystemIdInfoInner>,
    value: *mut i32,
) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, ComObj::inner(this).source);
    S_OK
}

fn info_vtbl() -> *const usize {
    register_vtable_once(&INFO_VTBL, || {
        [
            info_qi as *const () as usize,
            com_add_ref::<SystemIdInfoInner> as *const () as usize,
            com_release::<SystemIdInfoInner> as *const () as usize,
            info_get_iids as *const () as usize,
            info_get_rcn as *const () as usize,
            info_get_trust as *const () as usize,
            info_get_id as *const () as usize,
            info_get_source as *const () as usize,
        ]
    })
}

#[repr(C)]
struct SystemIdFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static STATICS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

unsafe fn from_statics(p: *mut c_void) -> *mut SystemIdFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(SystemIdFactoryObj, vtbl_statics))
        as *mut SystemIdFactoryObj
}

unsafe extern "win64" fn factory_qi(
    this: *mut SystemIdFactoryObj,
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
    } else if iid == IID_ISystemIdentificationStatics {
        factory_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn factory_add_ref(this: *mut SystemIdFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn factory_release(this: *mut SystemIdFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn factory_get_iids(
    _this: *mut SystemIdFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let list = [IID_IActivationFactory, IID_ISystemIdentificationStatics];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn factory_get_rcn(_this: *mut SystemIdFactoryObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_SYSTEM_ID) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn factory_get_trust(_this: *mut SystemIdFactoryObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn factory_activate(
    _this: *mut SystemIdFactoryObj,
    o: *mut *mut c_void,
) -> HRESULT {
    write_null_out(o);
    E_NOTIMPL
}

unsafe extern "win64" fn statics_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    factory_qi(from_statics(p), r, o)
}
unsafe extern "win64" fn statics_add_ref(p: *mut c_void) -> u32 {
    factory_add_ref(from_statics(p))
}
unsafe extern "win64" fn statics_release(p: *mut c_void) -> u32 {
    factory_release(from_statics(p))
}
unsafe extern "win64" fn statics_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    factory_get_iids(from_statics(p), c, i)
}
unsafe extern "win64" fn statics_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    factory_get_rcn(from_statics(p), o)
}
unsafe extern "win64" fn statics_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    factory_get_trust(from_statics(p), o)
}
unsafe extern "win64" fn statics_get_for_publisher(
    _p: *mut c_void,
    result: *mut *mut c_void,
) -> HRESULT {
    if result.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(result);
    let id_bytes = deterministic_machine_id(b":publisher");
    let buf = match create_buffer(id_bytes.len() as u32, &id_bytes) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let info = ComObj::new(
        info_vtbl(),
        SystemIdInfoInner {
            buffer: buf as usize,
            source: SYSTEM_ID_SOURCE_REGISTRY,
        },
    );
    std::ptr::write_unaligned(result, info as *mut c_void);
    S_OK
}
unsafe extern "win64" fn statics_get_for_user(
    _p: *mut c_void,
    _user: *mut c_void,
    result: *mut *mut c_void,
) -> HRESULT {
    if result.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(result);
    let id_bytes = deterministic_machine_id(b":user");
    let buf = match create_buffer(id_bytes.len() as u32, &id_bytes) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let info = ComObj::new(
        info_vtbl(),
        SystemIdInfoInner {
            buffer: buf as usize,
            source: SYSTEM_ID_SOURCE_REGISTRY,
        },
    );
    std::ptr::write_unaligned(result, info as *mut c_void);
    S_OK
}

fn factory_vtbl() -> *const usize {
    register_vtable_once(&FACTORY_VTBL, || {
        [
            factory_qi as *const () as usize,
            factory_add_ref as *const () as usize,
            factory_release as *const () as usize,
            factory_get_iids as *const () as usize,
            factory_get_rcn as *const () as usize,
            factory_get_trust as *const () as usize,
            factory_activate as *const () as usize,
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
            statics_get_for_publisher as *const () as usize,
            statics_get_for_user as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if class_name == RC_SYSTEM_ID {
        let obj = Box::into_raw(Box::new(SystemIdFactoryObj {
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
    use crate::com::{com_call_qi, com_call_slot};
    use crate::misc::combase::WindowsDeleteString;
    use crate::misc::windows_storage::IID_IBufferByteAccess;

    #[test]
    fn system_identification_returns_deterministic_buffer() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let cls = rust_to_hstring(RC_SYSTEM_ID).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            let _ = WindowsDeleteString(cls);

            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(factory, &IID_ISystemIdentificationStatics, &mut statics),
                S_OK
            );

            let mut info1: *mut c_void = std::ptr::null_mut();
            let mut info2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(statics, 6, &mut info1 as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(statics, 6, &mut info2 as *mut *mut c_void as u64, 0, 0),
                S_OK
            );

            let mut src: i32 = 0;
            assert_eq!(com_call_slot(info1, 7, &mut src as *mut i32 as u64, 0, 0), S_OK);
            assert_eq!(src, SYSTEM_ID_SOURCE_REGISTRY);

            let read_bytes = |info: *mut c_void| -> Vec<u8> {
                let mut buf: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_slot(info, 6, &mut buf as *mut *mut c_void as u64, 0, 0), S_OK);
                let mut len: u32 = 0;
                assert_eq!(com_call_slot(buf, 7, &mut len as *mut u32 as u64, 0, 0), S_OK);
                let mut bba: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_qi(buf, &IID_IBufferByteAccess, &mut bba), S_OK);
                let mut raw: *mut u8 = std::ptr::null_mut();
                assert_eq!(com_call_slot(bba, 3, &mut raw as *mut *mut u8 as u64, 0, 0), S_OK);
                let v = std::slice::from_raw_parts(raw, len as usize).to_vec();
                com_call_release(bba);
                com_call_release(buf);
                v
            };

            let b1 = read_bytes(info1);
            let b2 = read_bytes(info2);
            assert_eq!(b1.len(), 16);
            assert_eq!(b1, b2);

            com_call_release(info2);
            com_call_release(info1);
            com_call_release(statics);
            com_call_release(factory);
        }
    }

    #[test]
    fn exports_present_in_systemid_table() {
        for sym in ["DllCanUnloadNow", "DllGetActivationFactory", "DllGetClassObject"] {
            assert!(crate::lookup("windows_system_profile_systemid.dll", sym).is_some());
        }
    }
}
