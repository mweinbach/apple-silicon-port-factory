// Ported from Wine 11.23 dlls/wuaueng/ (LGPL-2.1-or-later)
//! `wuaueng.dll`: Windows Update Automatic Updates Engine service module.
//!
//! Exports the complete `wuaueng.spec` surface (including ordinals 1..=5) with
//! honest documented error/status responses for Windows Update service calls
//! on non-Windows hosts.

use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "GetAUOptionsEx"),
    (2, "DSRunStoreAsComServer"),
    (3, "UHRunRemoteHandlerServer"),
    (4, "WUCheckForUpdatesAtShutdown"),
    (5, "WUAutoUpdateAtShutdown"),
];

pub unsafe extern "win64" fn GetAUOptionsEx() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn DSRunStoreAsComServer() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn UHRunRemoteHandlerServer() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WUCheckForUpdatesAtShutdown() -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn WUAutoUpdateAtShutdown() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn GeneralizeForImaging() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetEngineStatusInfo() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn RegisterServiceVersion() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn ServiceHandler(
    _ctrl: DWORD,
    _event_type: DWORD,
    _event_data: LPVOID,
    _context: LPVOID,
) -> DWORD {
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn ServiceMain(_argc: DWORD, _argv: *mut LPWSTR) {}

pub unsafe extern "win64" fn WUServiceMain(argc: DWORD, argv: *mut LPWSTR) {
    ServiceMain(argc, argv);
}

pub unsafe extern "win64" fn DllInstall(_bInstall: BOOL, _cmdline: LPCWSTR) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllMain(
    _hinst: HINSTANCE,
    _reason: DWORD,
    _reserved: LPVOID,
) -> BOOL {
    TRUE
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

    #[test]
    fn wuaueng_entry_points_and_ordinals() {
        unsafe {
            assert_eq!(GetAUOptionsEx(), E_NOTIMPL);
            assert_eq!(DSRunStoreAsComServer(), E_NOTIMPL);
            assert_eq!(UHRunRemoteHandlerServer(), E_NOTIMPL);
            assert_eq!(WUCheckForUpdatesAtShutdown(), FALSE);
            assert_eq!(WUAutoUpdateAtShutdown(), E_NOTIMPL);
            assert_eq!(GeneralizeForImaging(), E_NOTIMPL);
            assert_eq!(GetEngineStatusInfo(), E_NOTIMPL);
            assert_eq!(RegisterServiceVersion(), E_NOTIMPL);
            assert_eq!(
                ServiceHandler(0, 0, std::ptr::null_mut(), std::ptr::null_mut()),
                ERROR_CALL_NOT_IMPLEMENTED
            );
            ServiceMain(0, std::ptr::null_mut());
            WUServiceMain(0, std::ptr::null_mut());
            assert_eq!(DllInstall(TRUE, std::ptr::null()), S_OK);
            assert_eq!(DllMain(std::ptr::null_mut(), 1, std::ptr::null_mut()), TRUE);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_wuaueng_table() {
        for sym in [
            "GetAUOptionsEx",
            "DSRunStoreAsComServer",
            "UHRunRemoteHandlerServer",
            "WUCheckForUpdatesAtShutdown",
            "WUAutoUpdateAtShutdown",
            "GeneralizeForImaging",
            "GetEngineStatusInfo",
            "RegisterServiceVersion",
            "ServiceHandler",
            "ServiceMain",
            "WUServiceMain",
            "DllInstall",
            "DllMain",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                crate::lookup("wuaueng.dll", sym).is_some(),
                "missing export wuaueng.dll!{sym}"
            );
        }
        for (ord, name) in ORDINALS {
            assert!(
                crate::lookup_ordinal("wuaueng.dll", *ord).is_some(),
                "missing ordinal {ord} ({name}) in wuaueng.dll"
            );
        }
    }
}
