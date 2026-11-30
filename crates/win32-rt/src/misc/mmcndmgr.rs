// Ported from Wine 11.23 dlls/mmcndmgr/ and include/mmc.idl (LGPL-2.1-or-later)
//! `mmcndmgr.dll`: Microsoft Management Console (MMC) Node Manager COM server
//! (`CLSID_MMCVersionInfo` exposing `IMMCVersionInfo`, reporting MMC 3.0, plus
//! `CreateExecutivePlatform` and `GetAllocCounters`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::types::{BOOL, E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, S_FALSE, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 include/mmc.idl
pub const CLSID_MMCVersionInfo: Guid = guid("d6fedb1d-cf21-4bd9-af3b-c5468e9c6684");
pub const IID_IMMCVersionInfo: Guid = guid("a8d2c5fe-cdcb-4b9d-bde5-a27343ff54bc");
pub const LIBID_MMCVersionLib: Guid = guid("9eecdd85-b715-4188-8a72-61159abdb8c4");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// IMMCVersionInfo (4 slots: IUnknown + GetMMCVersion)
// ---------------------------------------------------------------------------

struct MmcVersionInfoInner;

impl Drop for MmcVersionInfoInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PVersionInfo = *mut ComObj<MmcVersionInfoInner>;

unsafe extern "win64" fn ver_qi(
    this: PVersionInfo,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMMCVersionInfo])
}

unsafe extern "win64" fn ver_get_mmc_version(
    _this: PVersionInfo,
    p_version_major: *mut i32,
    p_version_minor: *mut i32,
) -> HRESULT {
    if !p_version_major.is_null() {
        std::ptr::write_unaligned(p_version_major, 3);
    }
    if !p_version_minor.is_null() {
        std::ptr::write_unaligned(p_version_minor, 0);
    }
    S_OK
}

fn mmc_version_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ver_qi as *const () as usize,
            com_add_ref::<MmcVersionInfoInner> as *const () as usize,
            com_release::<MmcVersionInfoInner> as *const () as usize,
            ver_get_mmc_version as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory (5 slots)
// ---------------------------------------------------------------------------

struct MmcClassFactory;

impl Drop for MmcClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFac = *mut ComObj<MmcClassFactory>;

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
    let obj = ComObj::new(mmc_version_info_vtbl(), MmcVersionInfoInner);
    let hr = ver_qi(obj, riid, ppv);
    ComObj::release(obj);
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
            com_add_ref::<MmcClassFactory> as *const () as usize,
            com_release::<MmcClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (Wine 11.23 mmcndmgr.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateExecutivePlatform(pp_unk: *mut *mut c_void) -> HRESULT {
    if pp_unk.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_unk);
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetAllocCounters() -> *mut c_void {
    std::ptr::null_mut()
}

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
    if clsid != CLSID_MMCVersionInfo {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if riid.is_null() {
        return E_INVALIDARG;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(class_factory_vtbl(), MmcClassFactory);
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
    use crate::types::E_NOINTERFACE;

    #[test]
    fn exports_present_in_mmcndmgr_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "mmcndmgr.dll")
            .expect("mmcndmgr.dll registered");
        for sym in [
            "CreateExecutivePlatform",
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "GetAllocCounters",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == sym),
                "missing export {sym}"
            );
        }
    }

    #[test]
    fn mmc_version_info_reports_3_0_and_lifecycle() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MMCVersionInfo, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut ver: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[
                        0,
                        &IID_IMMCVersionInfo as *const Guid as u64,
                        &mut ver as *mut _ as u64,
                    ]
                ),
                Some(S_OK as u32 as u64)
            );
            assert!(!ver.is_null());

            // Unaligned major/minor output buffers.
            let mut buf = [0xFFu8; 16];
            let p_major = buf.as_mut_ptr().add(1) as *mut i32;
            let p_minor = buf.as_mut_ptr().add(7) as *mut i32;
            assert_eq!(
                com_call_slot_raw(ver, 3, &[p_major as u64, p_minor as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(std::ptr::read_unaligned(p_major), 3);
            assert_eq!(std::ptr::read_unaligned(p_minor), 0);

            // Null major/minor pointers also succeed gracefully.
            assert_eq!(com_call_slot_raw(ver, 3, &[0, 0]), Some(S_OK as u32 as u64));

            // Unknown IID fails cleanly.
            let mut bad = 0x1usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    ver,
                    0,
                    &[&Guid::ZERO as *const Guid as u64, &mut bad as *mut _ as u64]
                ),
                Some(E_NOINTERFACE as u32 as u64)
            );
            assert!(bad.is_null());

            com_call_release(ver);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);

            // Helper exports.
            let mut out = 0x1usize as *mut c_void;
            assert_eq!(CreateExecutivePlatform(&mut out), E_NOTIMPL);
            assert!(out.is_null());
            assert_eq!(CreateExecutivePlatform(std::ptr::null_mut()), E_POINTER);
            assert!(GetAllocCounters().is_null());
        }
    }
}
