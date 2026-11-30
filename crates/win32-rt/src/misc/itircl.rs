// Ported from Wine 11.23 dlls/itircl/ (LGPL-2.1-or-later)
//! `itircl.dll`: Microsoft InfoTech Information Retrieval Compression Library
//! COM server entry points (`DllCanUnloadNow`, `DllGetClassObject`,
//! `DllRegisterServer`, `DllUnregisterServer`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{write_null_out, Guid};
use crate::types::*;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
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
    use crate::com::{guid, IID_IClassFactory};

    #[test]
    fn itircl_dll_exports() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
            let dummy = guid("4662daae-d393-11d0-9a56-00c04fb68bf7");
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&dummy, &IID_IClassFactory, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
        }
    }
}
