// Ported from Wine 11.23 dlls/olethk32/ (LGPL-2.1-or-later)
//! `olethk32.dll`: Legacy 16-bit/32-bit OLE Interoperability Thunk Library.
//! Implements 16↔32 HRESULT transformation and appcompat flag tracking, and
//! returns honest documented error codes (`E_NOTIMPL`) for unsupported Win16
//! WOW thunking entry points on 64-bit Windows.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (3, "InvokeOn32"),
    (4, "IntOpInitialize"),
    (5, "CallbackProcessing_3216"),
    (6, "IUnknownObj32"),
    (8, "CSm16ReleaseHandler_Release32"),
    (9, "ThkMgrInitialize"),
    (10, "ThkMgrUninitialize"),
    (11, "TransformHRESULT_1632"),
    (12, "TransformHRESULT_3216"),
    (13, "ConvertObjDescriptor"),
    (14, "ConvertHr1632Thunk"),
    (15, "ConvertHr3216Thunk"),
    (16, "IntOpUninitialize"),
    (18, "ThkAddAppCompatFlag"),
];

static APPCOMPAT_FLAGS: AtomicU32 = AtomicU32::new(0);

// Win16 OLE 2.0 HRESULT mapping constants (OLE 16-bit used 0x8000_0001..0x8000_000A)
const E_NOTIMPL_16: u32 = 0x8000_0001;
const E_OUTOFMEMORY_16: u32 = 0x8000_0002;
const E_INVALIDARG_16: u32 = 0x8000_0003;
const E_NOINTERFACE_16: u32 = 0x8000_0004;
const E_POINTER_16: u32 = 0x8000_0005;
const E_HANDLE_16: u32 = 0x8000_0006;
const E_ABORT_16: u32 = 0x8000_0007;
const E_FAIL_16: u32 = 0x8000_0008;
const E_ACCESSDENIED_16: u32 = 0x8000_0009;

const E_HANDLE_32: HRESULT = 0x8007_0006u32 as i32;
const E_ABORT_32: HRESULT = 0x8000_4004u32 as i32;
const E_ACCESSDENIED_32: HRESULT = 0x8007_0005u32 as i32;

fn hr_16_to_32(hr: HRESULT) -> HRESULT {
    match hr as u32 {
        E_NOTIMPL_16 => E_NOTIMPL,
        E_OUTOFMEMORY_16 => E_OUTOFMEMORY,
        E_INVALIDARG_16 => E_INVALIDARG,
        E_NOINTERFACE_16 => E_NOINTERFACE,
        E_POINTER_16 => E_POINTER,
        E_HANDLE_16 => E_HANDLE_32,
        E_ABORT_16 => E_ABORT_32,
        E_FAIL_16 => E_FAIL,
        E_ACCESSDENIED_16 => E_ACCESSDENIED_32,
        _ => hr,
    }
}

fn hr_32_to_16(hr: HRESULT) -> HRESULT {
    match hr {
        E_NOTIMPL => E_NOTIMPL_16 as i32,
        E_OUTOFMEMORY => E_OUTOFMEMORY_16 as i32,
        E_INVALIDARG => E_INVALIDARG_16 as i32,
        E_NOINTERFACE => E_NOINTERFACE_16 as i32,
        E_POINTER => E_POINTER_16 as i32,
        E_HANDLE_32 => E_HANDLE_16 as i32,
        E_ABORT_32 => E_ABORT_16 as i32,
        E_FAIL => E_FAIL_16 as i32,
        E_ACCESSDENIED_32 => E_ACCESSDENIED_16 as i32,
        _ => hr,
    }
}

pub unsafe extern "win64" fn InvokeOn32(
    _dw1: u32,
    _dw2: u32,
    _dw3: u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn IntOpInitialize(_p_data: *mut c_void, _dw_flags: u32) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn IntOpUninitialize() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn CallbackProcessing_3216(
    _p_data: *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn IUnknownObj32(_p_unk: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CSm16ReleaseHandler_Release32(_p_this: *mut c_void) -> u32 {
    0
}

pub unsafe extern "win64" fn ThkMgrInitialize() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn ThkMgrUninitialize() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn TransformHRESULT_1632(hr: HRESULT) -> HRESULT {
    hr_16_to_32(hr)
}

pub unsafe extern "win64" fn TransformHRESULT_3216(hr: HRESULT) -> HRESULT {
    hr_32_to_16(hr)
}

pub unsafe extern "win64" fn ConvertObjDescriptor(
    _p_src: *const c_void,
    _p_dst: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn ConvertHr1632Thunk(hr: HRESULT) -> HRESULT {
    hr_16_to_32(hr)
}

pub unsafe extern "win64" fn ConvertHr3216Thunk(hr: HRESULT) -> HRESULT {
    hr_32_to_16(hr)
}

pub unsafe extern "win64" fn ThkAddAppCompatFlag(dw_flag: u32) -> HRESULT {
    APPCOMPAT_FLAGS.fetch_or(dw_flag, Ordering::AcqRel);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hresult_16_32_roundtrip_and_exports() {
        unsafe {
            for &hr32 in &[
                S_OK,
                S_FALSE,
                E_NOTIMPL,
                E_OUTOFMEMORY,
                E_INVALIDARG,
                E_NOINTERFACE,
                E_POINTER,
                E_FAIL,
                E_HANDLE_32,
                E_ABORT_32,
                E_ACCESSDENIED_32,
            ] {
                let hr16 = TransformHRESULT_3216(hr32);
                assert_eq!(TransformHRESULT_1632(hr16), hr32);
                assert_eq!(ConvertHr1632Thunk(ConvertHr3216Thunk(hr32)), hr32);
            }

            assert_eq!(ThkAddAppCompatFlag(0x10), S_OK);
            assert_ne!(APPCOMPAT_FLAGS.load(Ordering::Acquire) & 0x10, 0);
            assert_eq!(ThkMgrInitialize(), E_NOTIMPL);
            assert_eq!(ThkMgrUninitialize(), S_OK);
            assert_eq!(IntOpInitialize(std::ptr::null_mut(), 0), E_NOTIMPL);
            assert_eq!(IntOpUninitialize(), S_OK);
            assert_eq!(InvokeOn32(0, 0, 0), E_NOTIMPL);
            assert_eq!(ORDINALS.len(), 14);
        }
    }
}
