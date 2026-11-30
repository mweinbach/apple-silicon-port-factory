// Ported from Wine 11.23 dlls/ksuser/ (LGPL-2.1-or-later)

//! `ksuser.dll`: Windows User-Mode Kernel Streaming (WDM KS) helper library.
//!
//! Exports both the original Win32-error-returning `KsCreate*` helpers and the Windows 8+
//! `HRESULT`-returning `KsCreate*2` device-broker helpers. Because macOS and iOS do not expose
//! Windows kernel-mode WDM Kernel Streaming filter devices, all functions validate caller
//! parameters and out-pointers cleanly and return honest documented Windows failure codes
//! (`ERROR_NOT_SUPPORTED` / `E_NOTIMPL`, or parameter/handle validation errors).

use crate::strings::wr;
use crate::types::err::{ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
use crate::types::{DWORD, E_INVALIDARG, E_NOTIMPL, E_POINTER, HANDLE, HRESULT, INVALID_HANDLE_VALUE};
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "KsCreateAllocator"),
    (2, "KsCreateAllocator2"),
    (3, "KsCreateClock"),
    (4, "KsCreateClock2"),
    (5, "KsCreatePin"),
    (6, "KsCreatePin2"),
    (7, "KsCreateTopologyNode"),
    (8, "KsCreateTopologyNode2"),
];

const E_HANDLE: HRESULT = 0x8007_0006u32 as HRESULT;

#[inline]
fn is_invalid_handle(h: HANDLE) -> bool {
    h.is_null() || h == INVALID_HANDLE_VALUE
}

unsafe fn ks_create_v1(
    api: &str,
    parent: HANDLE,
    params: *const c_void,
    out_handle: *mut HANDLE,
) -> DWORD {
    if out_handle.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return ERROR_INVALID_PARAMETER;
    }
    wr(out_handle, std::ptr::null_mut());
    if params.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return ERROR_INVALID_PARAMETER;
    }
    if is_invalid_handle(parent) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return ERROR_INVALID_HANDLE;
    }
    log::debug!(
        target: "audio",
        "ksuser!{api}(parent={parent:?}, params={params:?}) -> ERROR_NOT_SUPPORTED (no WDM KS kernel driver)"
    );
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    ERROR_NOT_SUPPORTED
}

unsafe fn ks_create_v2(
    api: &str,
    parent: HANDLE,
    params: *const c_void,
    out_handle: *mut HANDLE,
) -> HRESULT {
    if out_handle.is_null() {
        return E_POINTER;
    }
    wr(out_handle, std::ptr::null_mut());
    if params.is_null() {
        return E_INVALIDARG;
    }
    if is_invalid_handle(parent) {
        return E_HANDLE;
    }
    log::debug!(
        target: "audio",
        "ksuser!{api}(parent={parent:?}, params={params:?}) -> E_NOTIMPL (no WDM KS kernel driver)"
    );
    E_NOTIMPL
}

pub unsafe extern "win64" fn KsCreateAllocator(
    connection_handle: HANDLE,
    allocator_framing: *const c_void,
    allocator_handle: *mut HANDLE,
) -> DWORD {
    ks_create_v1(
        "KsCreateAllocator",
        connection_handle,
        allocator_framing,
        allocator_handle,
    )
}

pub unsafe extern "win64" fn KsCreateAllocator2(
    connection_handle: HANDLE,
    allocator_framing: *const c_void,
    allocator_handle: *mut HANDLE,
) -> HRESULT {
    ks_create_v2(
        "KsCreateAllocator2",
        connection_handle,
        allocator_framing,
        allocator_handle,
    )
}

pub unsafe extern "win64" fn KsCreateClock(
    connection_handle: HANDLE,
    clock_create: *const c_void,
    clock_handle: *mut HANDLE,
) -> DWORD {
    ks_create_v1("KsCreateClock", connection_handle, clock_create, clock_handle)
}

pub unsafe extern "win64" fn KsCreateClock2(
    connection_handle: HANDLE,
    clock_create: *const c_void,
    clock_handle: *mut HANDLE,
) -> HRESULT {
    ks_create_v2("KsCreateClock2", connection_handle, clock_create, clock_handle)
}

pub unsafe extern "win64" fn KsCreatePin(
    filter_handle: HANDLE,
    connect: *const c_void,
    _desired_access: DWORD,
    connection_handle: *mut HANDLE,
) -> DWORD {
    ks_create_v1("KsCreatePin", filter_handle, connect, connection_handle)
}

pub unsafe extern "win64" fn KsCreatePin2(
    filter_handle: HANDLE,
    connect: *const c_void,
    _desired_access: DWORD,
    connection_handle: *mut HANDLE,
) -> HRESULT {
    ks_create_v2("KsCreatePin2", filter_handle, connect, connection_handle)
}

pub unsafe extern "win64" fn KsCreateTopologyNode(
    parent_handle: HANDLE,
    node_create: *const c_void,
    _desired_access: DWORD,
    node_handle: *mut HANDLE,
) -> DWORD {
    ks_create_v1("KsCreateTopologyNode", parent_handle, node_create, node_handle)
}

pub unsafe extern "win64" fn KsCreateTopologyNode2(
    parent_handle: HANDLE,
    node_create: *const c_void,
    _desired_access: DWORD,
    node_handle: *mut HANDLE,
) -> HRESULT {
    ks_create_v2("KsCreateTopologyNode2", parent_handle, node_create, node_handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ks_v1_validation_and_not_supported() {
        unsafe {
            let dummy_param = 0u64;
            let param_ptr = &dummy_param as *const u64 as *const c_void;
            let valid_h = 0x1000usize as HANDLE;
            let mut out: HANDLE = 0xDEADusize as HANDLE;

            // Null out pointer -> ERROR_INVALID_PARAMETER.
            assert_eq!(KsCreateAllocator(valid_h, param_ptr, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(KsCreateClock(valid_h, param_ptr, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(KsCreatePin(valid_h, param_ptr, 0, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(KsCreateTopologyNode(valid_h, param_ptr, 0, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);

            // Null param pointer -> ERROR_INVALID_PARAMETER and zeroes out handle.
            assert_eq!(KsCreatePin(valid_h, std::ptr::null(), 0, &mut out), ERROR_INVALID_PARAMETER);
            assert!(out.is_null());

            // Invalid parent handle -> ERROR_INVALID_HANDLE.
            out = 0xBEEFusize as HANDLE;
            assert_eq!(KsCreateAllocator(std::ptr::null_mut(), param_ptr, &mut out), ERROR_INVALID_HANDLE);
            assert!(out.is_null());
            assert_eq!(KsCreateClock(INVALID_HANDLE_VALUE, param_ptr, &mut out), ERROR_INVALID_HANDLE);

            // Valid arguments -> honest ERROR_NOT_SUPPORTED.
            out = 0xCAFEusize as HANDLE;
            assert_eq!(KsCreateAllocator(valid_h, param_ptr, &mut out), ERROR_NOT_SUPPORTED);
            assert!(out.is_null());
            assert_eq!(KsCreateClock(valid_h, param_ptr, &mut out), ERROR_NOT_SUPPORTED);
            assert_eq!(KsCreatePin(valid_h, param_ptr, 0x8000_0000, &mut out), ERROR_NOT_SUPPORTED);
            assert_eq!(KsCreateTopologyNode(valid_h, param_ptr, 0, &mut out), ERROR_NOT_SUPPORTED);
        }
    }

    #[test]
    fn ks_v2_validation_and_not_impl() {
        unsafe {
            let dummy_param = 0u64;
            let param_ptr = &dummy_param as *const u64 as *const c_void;
            let valid_h = 0x2000usize as HANDLE;
            let mut raw = [0xAAu8; 16];
            // Test unaligned out-pointer at +1 byte offset.
            let unaligned_out = raw.as_mut_ptr().add(1) as *mut HANDLE;

            assert_eq!(KsCreateAllocator2(valid_h, param_ptr, std::ptr::null_mut()), E_POINTER);
            assert_eq!(KsCreateClock2(valid_h, std::ptr::null(), unaligned_out), E_INVALIDARG);
            assert_eq!(std::ptr::read_unaligned(unaligned_out), std::ptr::null_mut());

            assert_eq!(KsCreatePin2(INVALID_HANDLE_VALUE, param_ptr, 0, unaligned_out), E_HANDLE);
            assert_eq!(KsCreateTopologyNode2(std::ptr::null_mut(), param_ptr, 0, unaligned_out), E_HANDLE);

            assert_eq!(KsCreateAllocator2(valid_h, param_ptr, unaligned_out), E_NOTIMPL);
            assert_eq!(KsCreateClock2(valid_h, param_ptr, unaligned_out), E_NOTIMPL);
            assert_eq!(KsCreatePin2(valid_h, param_ptr, 0, unaligned_out), E_NOTIMPL);
            assert_eq!(KsCreateTopologyNode2(valid_h, param_ptr, 0, unaligned_out), E_NOTIMPL);
        }
    }
}
