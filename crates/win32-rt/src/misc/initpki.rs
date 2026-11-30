// Ported from Wine 11.23 dlls/initpki/ (LGPL-2.1-or-later)

//! `initpki.dll`: Windows PKI Setup / Certificate Store Initialization.
//!
//! Exports `DllInstall`, `DllRegisterServer`, `DllUnregisterServer`, and
//! `InitializePKI`.

use crate::types::{BOOL, HRESULT, LPCWSTR, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub unsafe extern "win64" fn DllInstall(_b_install: BOOL, _psz_cmdline: LPCWSTR) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn InitializePKI() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initpki_exports_succeed() {
        unsafe {
            assert_eq!(DllInstall(1, std::ptr::null()), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
            assert_eq!(InitializePKI(), S_OK);
        }
    }
}
