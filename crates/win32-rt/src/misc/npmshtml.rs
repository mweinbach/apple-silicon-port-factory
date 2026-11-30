// Ported from Wine 11.23 dlls/npmshtml/ (LGPL-2.1-or-later)
//! `npmshtml.dll`: Mozilla NPAPI plugin wrapper forwarding to `mshtml.dll`.

#![allow(non_snake_case)]

use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "NP_GetEntryPoints"),
    (2, "NP_Initialize"),
    (3, "NP_Shutdown"),
];

pub unsafe extern "win64" fn NP_GetEntryPoints(funcs: *mut c_void) -> i16 {
    crate::misc::mshtml::NP_GetEntryPoints(funcs)
}

pub unsafe extern "win64" fn NP_Initialize(_arg: *mut c_void) -> i16 {
    0
}

pub unsafe extern "win64" fn NP_Shutdown() -> i16 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_and_ordinals_present_in_npmshtml_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "npmshtml.dll").expect("npmshtml.dll registered");
        for (ord, name) in [(1, "NP_GetEntryPoints"), (2, "NP_Initialize"), (3, "NP_Shutdown")] {
            assert!(dll.exports.iter().any(|e| e.name == name), "missing export {name}");
            assert!(dll.ordinals.contains(&(ord, name)), "missing ordinal {ord} -> {name}");
        }
    }

    #[test]
    fn npmshtml_lifecycle_and_forwarding() {
        unsafe {
            assert_eq!(NP_Initialize(std::ptr::null_mut()), 0);
            assert_eq!(NP_Shutdown(), 0);
            // Null table rejected via mshtml::NP_GetEntryPoints
            assert_eq!(NP_GetEntryPoints(std::ptr::null_mut()), 2);
            let mut buf = [0u8; 256];
            assert_eq!(NP_GetEntryPoints(buf.as_mut_ptr() as *mut c_void), 0);
        }
    }
}
