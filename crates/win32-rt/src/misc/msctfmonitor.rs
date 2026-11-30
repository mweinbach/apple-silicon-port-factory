// Ported from Wine 11.23 dlls/msctfmonitor/ (LGPL-2.1-or-later)
//! `msctfmonitor.dll`: Text Services Framework (TSF) Monitor lifecycle exports
//! (`DoMsCtfMonitor`, `InitLocalMsCtfMonitor`, `UninitLocalMsCtfMonitor` /
//! `UnInitLocalMsCtfMonitor`, and standard COM server entry points).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::com::{write_null_out, Guid};
use crate::types::{BOOL, E_INVALIDARG, E_POINTER, FALSE, HANDLE, HRESULT, S_FALSE, S_OK, TRUE};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

/// `DoMsCtfMonitor` task flags.
pub const DCM_FLAGS_TASKENG: u32 = 0x0000_0001;
pub const DCM_FLAGS_CTFMON: u32 = 0x0000_0002;
pub const DCM_FLAGS_LOCALTHREADTSF: u32 = 0x0000_0004;

/// `InitLocalMsCtfMonitor` flags.
pub const ILMCM_CHECKLAYOUTANDTIPENABLED: u32 = 0x0000_0001;
pub const ILMCM_LANGUAGEBAROFF: u32 = 0x0000_0002;

static MONITOR_INIT_COUNT: AtomicU32 = AtomicU32::new(0);
static MONITOR_FLAGS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// Win64 DLL Exports (Wine 11.23 msctfmonitor.spec + Windows casing alias)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn InitLocalMsCtfMonitor(flags: u32) -> HRESULT {
    MONITOR_FLAGS.store(flags, Ordering::Release);
    MONITOR_INIT_COUNT.fetch_add(1, Ordering::AcqRel);
    S_OK
}

pub unsafe extern "win64" fn UninitLocalMsCtfMonitor() -> HRESULT {
    let _ = MONITOR_INIT_COUNT.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
        Some(c.saturating_sub(1))
    });
    if MONITOR_INIT_COUNT.load(Ordering::Acquire) == 0 {
        MONITOR_FLAGS.store(0, Ordering::Release);
    }
    S_OK
}

pub unsafe extern "win64" fn UnInitLocalMsCtfMonitor() -> HRESULT {
    UninitLocalMsCtfMonitor()
}

pub unsafe extern "win64" fn DoMsCtfMonitor(flags: u32, _event_for_service_stop: HANDLE) -> BOOL {
    if flags == 0 {
        crate::teb::set_last_error(crate::types::err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    MONITOR_FLAGS.store(flags, Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if MONITOR_INIT_COUNT.load(Ordering::Acquire) == 0 {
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
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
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
    use crate::com::IID_IClassFactory;

    #[test]
    fn exports_present_in_msctfmonitor_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "msctfmonitor.dll")
            .expect("msctfmonitor.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "DoMsCtfMonitor",
            "InitLocalMsCtfMonitor",
            "UninitLocalMsCtfMonitor",
            "UnInitLocalMsCtfMonitor",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == sym),
                "missing export {sym}"
            );
        }
    }

    #[test]
    fn local_monitor_lifecycle_and_com_exports() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(InitLocalMsCtfMonitor(ILMCM_CHECKLAYOUTANDTIPENABLED), S_OK);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            assert_eq!(
                MONITOR_FLAGS.load(Ordering::Acquire),
                ILMCM_CHECKLAYOUTANDTIPENABLED
            );

            assert_eq!(InitLocalMsCtfMonitor(ILMCM_LANGUAGEBAROFF), S_OK);
            assert_eq!(UninitLocalMsCtfMonitor(), S_OK);
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            assert_eq!(UnInitLocalMsCtfMonitor(), S_OK);
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(MONITOR_FLAGS.load(Ordering::Acquire), 0);

            // Extra uninit saturates cleanly at 0.
            assert_eq!(UninitLocalMsCtfMonitor(), S_OK);
            assert_eq!(DllCanUnloadNow(), S_OK);

            // DoMsCtfMonitor validates flags and succeeds for valid masks.
            assert_eq!(DoMsCtfMonitor(0, std::ptr::null_mut()), FALSE);
            assert_eq!(DoMsCtfMonitor(DCM_FLAGS_CTFMON, std::ptr::null_mut()), TRUE);
            MONITOR_FLAGS.store(0, Ordering::Release);

            // DllGetClassObject pointer & class checks.
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, std::ptr::null_mut()),
                E_POINTER
            );
            let mut out = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(std::ptr::null(), &IID_IClassFactory, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());

            let mut out2 = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut out2),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out2.is_null());

            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
        }
    }
}
