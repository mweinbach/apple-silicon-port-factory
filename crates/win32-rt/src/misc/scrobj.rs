// Ported from Wine 11.23 dlls/scrobj/ (LGPL-2.1-or-later)
//! `scrobj.dll`: Windows Script Component Runtime (`Scriptlet.TypeLib` /
//! `IGenScriptletTLib`, `DllGetClassObject`, `DllInstall`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IDispatch,
};
use crate::misc::oleaut32::{SysAllocString, SysFreeString};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 dlls/scrobj/scrobj.idl
pub const CLSID_TypeLib: Guid = guid("06290bd5-48aa-11d2-8432-006008c3fbfc");
pub const IID_IGenScriptletTLib: Guid = guid("2de0a190-a1a4-11d1-b382-00a0c911e8b2");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

unsafe fn write_bstr_out(out: *mut *mut u16, s: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let w = to_wide_z(s);
    let b = SysAllocString(w.as_ptr());
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out, b);
    S_OK
}

unsafe fn read_bstr_opt(p: *const u16) -> String {
    if p.is_null() { String::new() } else { from_wide(p) }
}

// ---------------------------------------------------------------------------
// IGenScriptletTLib (21 slots: 0..7 IDispatch + 7..20 IGenScriptletTLib)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ScriptletTLibState {
    urls: Vec<String>,
    path: String,
    doc: String,
    name: String,
    guid_str: String,
    major_version: u16,
    minor_version: u16,
}

struct ScriptletTLibInner {
    state: Mutex<ScriptletTLibState>,
}

impl Drop for ScriptletTLibInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PTLib = *mut ComObj<ScriptletTLibInner>;

unsafe extern "win64" fn tl_qi(this: PTLib, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IGenScriptletTLib])
}
unsafe extern "win64" fn tl_get_type_info_count(_this: PTLib, pctinfo: *mut u32) -> HRESULT {
    if pctinfo.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}
unsafe extern "win64" fn tl_get_type_info(
    _this: PTLib,
    _i: u32,
    _lcid: u32,
    ppt: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppt);
    E_NOTIMPL
}
unsafe extern "win64" fn tl_get_ids_of_names(
    _this: PTLib,
    _riid: *const Guid,
    _names: *mut *mut u16,
    cnames: u32,
    _lcid: u32,
    rgdispid: *mut i32,
) -> HRESULT {
    if !rgdispid.is_null() {
        for i in 0..cnames as usize {
            std::ptr::write_unaligned(rgdispid.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}
unsafe extern "win64" fn tl_invoke(
    _this: PTLib,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut u8,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

unsafe extern "win64" fn tl_add_url(this: PTLib, url: *const u16) -> HRESULT {
    if this.is_null() || url.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).urls.push(from_wide(url));
    S_OK
}
unsafe extern "win64" fn tl_put_path(this: PTLib, v: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).path = read_bstr_opt(v);
    S_OK
}
unsafe extern "win64" fn tl_get_path(this: PTLib, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).path.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn tl_put_doc(this: PTLib, v: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).doc = read_bstr_opt(v);
    S_OK
}
unsafe extern "win64" fn tl_get_doc(this: PTLib, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).doc.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn tl_put_name(this: PTLib, v: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).name = read_bstr_opt(v);
    S_OK
}
unsafe extern "win64" fn tl_get_name(this: PTLib, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).name.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn tl_put_major(this: PTLib, v: u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).major_version = v;
    S_OK
}
unsafe extern "win64" fn tl_get_major(this: PTLib, out: *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).major_version;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn tl_put_minor(this: PTLib, v: u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).minor_version = v;
    S_OK
}
unsafe extern "win64" fn tl_get_minor(this: PTLib, out: *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).minor_version;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn tl_write(_this: PTLib) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn tl_reset(this: PTLib) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    *ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()) = ScriptletTLibState::default();
    S_OK
}
unsafe extern "win64" fn tl_put_guid(this: PTLib, v: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).guid_str = read_bstr_opt(v);
    S_OK
}
unsafe extern "win64" fn tl_get_guid(this: PTLib, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).guid_str.clone();
    write_bstr_out(out, &s)
}

fn gen_scriptlet_tlib_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tl_qi as *const () as usize,                         // 0
            com_add_ref::<ScriptletTLibInner> as *const () as usize, // 1
            com_release::<ScriptletTLibInner> as *const () as usize, // 2
            tl_get_type_info_count as *const () as usize,        // 3
            tl_get_type_info as *const () as usize,              // 4
            tl_get_ids_of_names as *const () as usize,           // 5
            tl_invoke as *const () as usize,                     // 6
            tl_add_url as *const () as usize,                    // 7: AddURL
            tl_put_path as *const () as usize,                   // 8: put_Path
            tl_get_path as *const () as usize,                   // 9: get_Path
            tl_put_doc as *const () as usize,                    // 10: put_Doc
            tl_get_doc as *const () as usize,                    // 11: get_Doc
            tl_put_name as *const () as usize,                   // 12: put_Name
            tl_get_name as *const () as usize,                   // 13: get_Name
            tl_put_major as *const () as usize,                  // 14: put_MajorVersion
            tl_get_major as *const () as usize,                  // 15: get_MajorVersion
            tl_put_minor as *const () as usize,                  // 16: put_MinorVersion
            tl_get_minor as *const () as usize,                  // 17: get_MinorVersion
            tl_write as *const () as usize,                      // 18: Write
            tl_reset as *const () as usize,                      // 19: Reset
            tl_put_guid as *const () as usize,                   // 20: put_GUID
            tl_get_guid as *const () as usize,                   // 21: get_GUID
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory
// ---------------------------------------------------------------------------

struct ScrobjFactoryInner;
impl Drop for ScrobjFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PFactory = *mut ComObj<ScrobjFactoryInner>;

unsafe extern "win64" fn cf_qi(this: PFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn cf_create_instance(
    _this: PFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if !outer.is_null() { return CLASS_E_NOAGGREGATION; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        gen_scriptlet_tlib_vtbl(),
        ScriptletTLibInner {
            state: Mutex::new(ScriptletTLibState::default()),
        },
    );
    let hr = tl_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}
unsafe extern "win64" fn cf_lock_server(_this: PFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ScrobjFactoryInner> as *const () as usize,
            com_release::<ScrobjFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DLL Exports (Wine 11.23 scrobj.spec)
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
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else { return E_INVALIDARG; };
    if clsid != CLSID_TypeLib {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(factory_vtbl(), ScrobjFactoryInner);
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllInstall(_install: BOOL, _cmdline: LPCWSTR) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = SysFreeString;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};

    #[test]
    fn exports_present_in_scrobj_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "scrobj.dll").expect("scrobj.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllInstall",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }

    #[test]
    fn scriptlet_typelib_properties_and_reset() {
        unsafe {
            assert_eq!(DllInstall(TRUE, std::ptr::null()), S_OK);
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_TypeLib, &IID_IClassFactory, &mut cf), S_OK);
            let mut tl: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IGenScriptletTLib as *const Guid as u64, &mut tl as *mut _ as u64),
                S_OK
            );
            assert!(!tl.is_null());

            let name_w = to_wide_z("MyScriptlet");
            let name_b = SysAllocString(name_w.as_ptr());
            assert_eq!(com_call_slot(tl, 12, name_b as u64, 0, 0), S_OK);
            SysFreeString(name_b);
            assert_eq!(com_call_slot(tl, 14, 2, 0, 0), S_OK); // MajorVersion = 2
            assert_eq!(com_call_slot(tl, 16, 5, 0, 0), S_OK); // MinorVersion = 5

            let mut out_name: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(tl, 13, &mut out_name as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(out_name), "MyScriptlet");
            SysFreeString(out_name);

            let mut maj = 0u16;
            let mut min = 0u16;
            assert_eq!(com_call_slot(tl, 15, &mut maj as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(tl, 17, &mut min as *mut _ as u64, 0, 0), S_OK);
            assert_eq!((maj, min), (2, 5));

            // Reset clears properties
            assert_eq!(com_call_slot(tl, 19, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(tl, 15, &mut maj as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(maj, 0);

            com_call_release(tl);
            com_call_release(cf);
        }
    }
}
