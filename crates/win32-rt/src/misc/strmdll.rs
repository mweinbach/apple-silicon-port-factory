// Ported from Wine 11.23 dlls/strmdll/ (LGPL-2.1-or-later)

//! `strmdll.dll`: Legacy Windows Media / NetShow Streaming Client helper library.
//!
//! Exports `CreateAsfFormatSet`, `NSSecurityLibraryInit`, `SelectCrabis`,
//! `SelectHelper`, and `SelectMediaStream`. Validates caller parameters cleanly
//! and returns honest Windows `HRESULT` status codes.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::com::write_null_out;
use crate::types::{E_NOTIMPL, E_POINTER, HRESULT, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

static SECURITY_LIB_INITIALIZED: AtomicBool = AtomicBool::new(false);

/// Create a NetShow ASF format set object (legacy WMP 6.4 streaming helper).
pub unsafe extern "win64" fn CreateAsfFormatSet(pp_format_set: *mut *mut c_void) -> HRESULT {
    if pp_format_set.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_format_set);
    log::debug!(target: "media", "strmdll!CreateAsfFormatSet -> E_NOTIMPL");
    E_NOTIMPL
}

/// One-time initialization of the legacy NetShow security helper state.
pub unsafe extern "win64" fn NSSecurityLibraryInit() -> HRESULT {
    SECURITY_LIB_INITIALIZED.store(true, Ordering::Release);
    S_OK
}

/// Legacy NetShow stream selector entry point (`SelectCrabis`).
pub unsafe extern "win64" fn SelectCrabis(
    _p_arg1: *mut c_void,
    _p_arg2: *mut c_void,
) -> HRESULT {
    log::debug!(target: "media", "strmdll!SelectCrabis -> E_NOTIMPL");
    E_NOTIMPL
}

/// Legacy NetShow helper selector entry point (`SelectHelper`).
pub unsafe extern "win64" fn SelectHelper(
    _p_arg1: *mut c_void,
    _p_arg2: *mut c_void,
) -> HRESULT {
    log::debug!(target: "media", "strmdll!SelectHelper -> E_NOTIMPL");
    E_NOTIMPL
}

/// Legacy NetShow media stream selector entry point (`SelectMediaStream`).
pub unsafe extern "win64" fn SelectMediaStream(
    _p_arg1: *mut c_void,
    _p_arg2: *mut c_void,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if !pp_stream.is_null() {
        write_null_out(pp_stream);
    }
    log::debug!(target: "media", "strmdll!SelectMediaStream -> E_NOTIMPL");
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[test]
    fn strmdll_exports_behave_honestly() {
        unsafe {
            assert_eq!(NSSecurityLibraryInit(), S_OK);
            assert!(SECURITY_LIB_INITIALIZED.load(Ordering::Acquire));

            assert_eq!(CreateAsfFormatSet(ptr::null_mut()), E_POINTER);
            let mut out: *mut c_void = 0xDEADusize as *mut c_void;
            assert_eq!(CreateAsfFormatSet(&mut out), E_NOTIMPL);
            assert!(out.is_null());

            assert_eq!(SelectCrabis(ptr::null_mut(), ptr::null_mut()), E_NOTIMPL);
            assert_eq!(SelectHelper(ptr::null_mut(), ptr::null_mut()), E_NOTIMPL);

            let mut raw = [0xAAu8; 16];
            let unaligned = raw.as_mut_ptr().add(1) as *mut *mut c_void;
            assert_eq!(
                SelectMediaStream(ptr::null_mut(), ptr::null_mut(), unaligned),
                E_NOTIMPL
            );
            assert!(ptr::read_unaligned(unaligned).is_null());
        }
    }
}
