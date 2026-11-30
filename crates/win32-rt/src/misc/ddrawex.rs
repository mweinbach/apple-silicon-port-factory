// Ported from Wine 11.23 dlls/ddrawex/ (LGPL-2.1-or-later)
//! ddrawex.dll: DirectDrawEx COM server (`DllGetClassObject`,
//! `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`) exposing
//! `CLSID_DirectDrawFactory` / `IDirectDrawFactory` backed by
//! `crate::misc::ddraw`.

use crate::com::{
    com_add_ref, com_call_release, com_call_slot, com_release, guid, name_iid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory,
};
use crate::misc::ddraw::{self, DDERR_INVALIDPARAMS, DD_OK};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (<ddrawex.h>)
// ---------------------------------------------------------------------------

pub const CLSID_DirectDrawFactory: Guid = guid("4fd2a832-86c8-11d0-8fca-00c04fd9189d");
pub const IID_IDirectDrawFactory: Guid = guid("4fd2a833-86c8-11d0-8fca-00c04fd9189d");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

static ACTIVE_LOCKS: AtomicU32 = AtomicU32::new(0);

fn register_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        ddraw::register_names();
        name_iid(CLSID_DirectDrawFactory, "CLSID_DirectDrawFactory");
        name_iid(IID_IDirectDrawFactory, "IDirectDrawFactory");
    });
}

// ---------------------------------------------------------------------------
// IDirectDrawFactory (5 vtable slots)
// ---------------------------------------------------------------------------

struct DirectDrawFactoryObj;

impl Drop for DirectDrawFactoryObj {
    fn drop(&mut self) {
        ACTIVE_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PFactory = *mut ComObj<DirectDrawFactoryObj>;

unsafe extern "win64" fn factory_qi(
    this: PFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectDrawFactory])
}

unsafe extern "win64" fn factory_create_direct_draw(
    this: PFactory,
    guid: *const Guid,
    hwnd: HWND,
    coop_level: u32,
    reserved: u32,
    outer: *mut c_void,
    out_dd: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_dd);
    if this.is_null() || out_dd.is_null() || reserved != 0 {
        return DDERR_INVALIDPARAMS;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }

    let mut dd: *mut c_void = std::ptr::null_mut();
    let hr = ddraw::DirectDrawCreate(guid, &mut dd, std::ptr::null_mut());
    if hr < 0 || dd.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }

    // IDirectDraw::SetCooperativeLevel is vtable slot 20.
    let hr_coop = com_call_slot(dd, 20, hwnd as usize as u64, coop_level as u64, 0);
    if hr_coop < 0 {
        com_call_release(dd);
        return hr_coop;
    }

    std::ptr::write_unaligned(out_dd, dd);
    DD_OK
}

unsafe extern "win64" fn factory_direct_draw_enumerate(
    this: PFactory,
    cb: *mut c_void,
    ctx: *mut c_void,
) -> HRESULT {
    if this.is_null() || cb.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    ddraw::DirectDrawEnumerateW(cb, ctx)
}

fn factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            factory_qi as *const () as usize,
            com_add_ref::<DirectDrawFactoryObj> as *const () as usize,
            com_release::<DirectDrawFactoryObj> as *const () as usize,
            factory_create_direct_draw as *const () as usize,
            factory_direct_draw_enumerate as *const () as usize,
        ]
    })
}

fn new_factory() -> PFactory {
    ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(factory_vtbl(), DirectDrawFactoryObj)
}

// ---------------------------------------------------------------------------
// IClassFactory (5 vtable slots)
// ---------------------------------------------------------------------------

struct DDrawExClassFactory;

impl Drop for DDrawExClassFactory {
    fn drop(&mut self) {
        ACTIVE_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFactory = *mut ComObj<DDrawExClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: PClassFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: PClassFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if this.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let obj = new_factory();
    let hr = factory_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(this: PClassFactory, lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if lock != 0 {
        ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = ACTIVE_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<DDrawExClassFactory> as *const () as usize,
            com_release::<DDrawExClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`ddrawex.dll` — NO `#[no_mangle]`!)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(ppv);
    if ppv.is_null() {
        return E_POINTER;
    }
    let Some(clsid) = read_guid(rclsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    if clsid != CLSID_DirectDrawFactory {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(cf_vtbl(), DDrawExClassFactory);
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_LOCKS.load(Ordering::Acquire) == 0 {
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
    use crate::com::com_call_qi;
    use crate::misc::ddraw::{IID_IDirectDraw, IID_IDirectDraw4, IID_IDirectDraw7};

    unsafe extern "win64" fn test_enum_cb_w(
        _guid: *mut Guid,
        desc: LPCWSTR,
        _name: LPCWSTR,
        ctx: *mut c_void,
    ) -> BOOL {
        if !desc.is_null() && !ctx.is_null() {
            let count = ctx as *mut u32;
            *count += 1;
        }
        TRUE
    }

    #[test]
    fn ddrawex_exports_registered() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("ddrawex.dll"))
            .expect("ddrawex.dll missing from misc::dlls()");
        for name in [
            "DllGetClassObject",
            "DllCanUnloadNow",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == name),
                "ddrawex.dll missing export {name}"
            );
        }
    }

    #[test]
    fn ddrawex_factory_lifecycle_and_create_direct_draw() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            // Reject unknown CLSID
            let mut cf: *mut c_void = std::ptr::null_mut();
            let bogus = guid("00000000-0000-0000-0000-000000000001");
            assert_eq!(
                DllGetClassObject(&bogus, &IID_IClassFactory, &mut cf),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(cf.is_null());

            // Obtain IClassFactory for CLSID_DirectDrawFactory
            assert_eq!(
                DllGetClassObject(&CLSID_DirectDrawFactory, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // CreateInstance -> IDirectDrawFactory
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IDirectDrawFactory as *const Guid as u64,
                    &mut factory as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert!(!factory.is_null());

            // CreateDirectDraw (slot 3)
            let fvt = *(factory as *const *const usize);
            let create_dd: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                HWND,
                u32,
                u32,
                *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*fvt.add(3));
            let mut dd: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_dd(
                    factory,
                    std::ptr::null(),
                    0x2000 as HWND,
                    0x0000_0008, // DDSCL_NORMAL
                    0,
                    std::ptr::null_mut(),
                    &mut dd,
                ),
                DD_OK
            );
            assert!(!dd.is_null());

            // Verify QI to IDirectDraw / IDirectDraw4 / IDirectDraw7
            let mut dd1: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dd, &IID_IDirectDraw, &mut dd1), S_OK);
            assert_eq!(com_call_release(dd1), 1);

            let mut dd4: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dd, &IID_IDirectDraw4, &mut dd4), S_OK);
            assert_eq!(com_call_release(dd4), 1);

            let mut dd7: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dd, &IID_IDirectDraw7, &mut dd7), S_OK);
            assert_eq!(com_call_release(dd7), 1);

            // DirectDrawEnumerate (slot 4)
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(
                    factory,
                    4,
                    test_enum_cb_w as *const () as u64,
                    &mut count as *mut u32 as u64,
                    0,
                ),
                DD_OK
            );
            assert_eq!(count, 1);

            // Release all objects and confirm DllCanUnloadNow returns S_OK
            assert_eq!(com_call_release(dd), 0);
            assert_eq!(com_call_release(factory), 0);
            assert_eq!(com_call_release(cf), 0);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
