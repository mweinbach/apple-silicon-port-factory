// Ported from Wine 11.23 dlls/fltlib/ (LGPL-2.1-or-later)
//! `fltlib.dll`: Windows File System Filter Manager user-mode library.
//!
//! Implements `FilterConnectCommunicationPort`, `FilterSendMessage`, `FilterGetMessage`,
//! `FilterReplyMessage`, `FilterLoad`, `FilterUnload`, `FilterFindFirst`/`Next`/`Close`,
//! `FilterGetDosName`, and filter/instance/volume enumeration APIs.

use std::ffi::c_void;

use crate::strings::{read_wide_z_opt, write_wide_z};
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

#[inline]
const fn hresult_from_win32(err: u32) -> HRESULT {
    if err == 0 {
        0
    } else {
        (0x8007_0000u32 | (err & 0xFFFF)) as i32
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FILTER_MESSAGE_HEADER {
    pub ReplyLength: u32,
    pub _pad: u32,
    pub MessageId: u64,
}
const _: () = assert!(std::mem::size_of::<FILTER_MESSAGE_HEADER>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FILTER_REPLY_HEADER {
    pub Status: NTSTATUS,
    pub _pad: u32,
    pub MessageId: u64,
}
const _: () = assert!(std::mem::size_of::<FILTER_REPLY_HEADER>() == 16);

// ---------------------------------------------------------------------------
// Communication Port APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FilterConnectCommunicationPort(
    lp_port_name: LPCWSTR,
    _dw_options: u32,
    _lp_context: *const c_void,
    _dw_size_of_context: u32,
    _lp_security_attributes: *const c_void,
    h_port: *mut HANDLE,
) -> HRESULT {
    if h_port.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(h_port, INVALID_HANDLE_VALUE);
    if lp_port_name.is_null() {
        return E_INVALIDARG;
    }
    let Some(name) = read_wide_z_opt(lp_port_name, 1024) else {
        return E_INVALIDARG;
    };
    if name.is_empty() {
        return E_INVALIDARG;
    }
    // No kernel minifilter driver communication ports exist in user-mode translation.
    hresult_from_win32(ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn FilterSendMessage(
    h_port: HANDLE,
    _lp_in_buffer: *const c_void,
    _dw_in_buffer_size: u32,
    _lp_out_buffer: *mut c_void,
    _dw_out_buffer_size: u32,
    lp_bytes_returned: *mut u32,
) -> HRESULT {
    if !lp_bytes_returned.is_null() {
        std::ptr::write_unaligned(lp_bytes_returned, 0);
    }
    if h_port.is_null() || h_port == INVALID_HANDLE_VALUE {
        return hresult_from_win32(ERROR_INVALID_HANDLE);
    }
    hresult_from_win32(ERROR_INVALID_HANDLE)
}

pub unsafe extern "win64" fn FilterGetMessage(
    h_port: HANDLE,
    _lp_message_buffer: *mut FILTER_MESSAGE_HEADER,
    _dw_message_buffer_size: u32,
    _lp_overlapped: *mut c_void,
) -> HRESULT {
    if h_port.is_null() || h_port == INVALID_HANDLE_VALUE {
        return hresult_from_win32(ERROR_INVALID_HANDLE);
    }
    hresult_from_win32(ERROR_INVALID_HANDLE)
}

pub unsafe extern "win64" fn FilterReplyMessage(
    h_port: HANDLE,
    _lp_reply_buffer: *const FILTER_REPLY_HEADER,
    _dw_reply_buffer_size: u32,
) -> HRESULT {
    if h_port.is_null() || h_port == INVALID_HANDLE_VALUE {
        return hresult_from_win32(ERROR_INVALID_HANDLE);
    }
    hresult_from_win32(ERROR_INVALID_HANDLE)
}

// ---------------------------------------------------------------------------
// Load / Unload & Enumeration APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FilterLoad(filter_name: LPCWSTR) -> HRESULT {
    if filter_name.is_null() {
        return hresult_from_win32(ERROR_INVALID_PARAMETER);
    }
    hresult_from_win32(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn FilterUnload(filter_name: LPCWSTR) -> HRESULT {
    if filter_name.is_null() {
        return hresult_from_win32(ERROR_INVALID_PARAMETER);
    }
    S_OK
}

pub unsafe extern "win64" fn FilterFindFirst(
    _info_class: u32,
    _buffer: *mut c_void,
    _buffer_size: u32,
    bytes_returned: *mut u32,
    filter_find: *mut HANDLE,
) -> HRESULT {
    if !bytes_returned.is_null() {
        std::ptr::write_unaligned(bytes_returned, 0);
    }
    if !filter_find.is_null() {
        std::ptr::write_unaligned(filter_find, INVALID_HANDLE_VALUE);
    }
    hresult_from_win32(ERROR_NO_MORE_ITEMS)
}

pub unsafe extern "win64" fn FilterFindNext(
    _filter_find: HANDLE,
    _info_class: u32,
    _buffer: *mut c_void,
    _buffer_size: u32,
    bytes_returned: *mut u32,
) -> HRESULT {
    if !bytes_returned.is_null() {
        std::ptr::write_unaligned(bytes_returned, 0);
    }
    hresult_from_win32(ERROR_NO_MORE_ITEMS)
}

pub unsafe extern "win64" fn FilterFindClose(_filter_find: HANDLE) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn FilterGetDosName(
    volume_name: LPCWSTR,
    dos_name: LPWSTR,
    dos_name_buffer_size: u32,
) -> HRESULT {
    let Some(vol) = read_wide_z_opt(volume_name, 1024) else {
        return E_INVALIDARG;
    };
    if dos_name.is_null() || dos_name_buffer_size == 0 {
        return E_INVALIDARG;
    }
    let resolved = crate::path::nt_device_path_to_win32(&vol).unwrap_or_else(|| {
        if vol.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && vol.as_bytes().get(1) == Some(&b':')
        {
            vol.get(..2).unwrap_or("C:").to_string()
        } else {
            "C:".to_string()
        }
    });
    let trimmed = resolved.trim_end_matches('\\');
    let needed = (trimmed.encode_utf16().count() + 1) as u32;
    if dos_name_buffer_size < needed {
        return hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
    }
    write_wide_z(dos_name, dos_name_buffer_size as usize, trimmed);
    S_OK
}

// ---------------------------------------------------------------------------
// Remaining Filter / Instance / Volume Management Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FilterCreate(
    filter_name: LPCWSTR,
    h_filter: *mut HANDLE,
) -> HRESULT {
    if !h_filter.is_null() {
        std::ptr::write_unaligned(h_filter, INVALID_HANDLE_VALUE);
    }
    if filter_name.is_null() || h_filter.is_null() {
        return E_INVALIDARG;
    }
    hresult_from_win32(ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn FilterClose(_h_filter: HANDLE) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn FilterAttach(
    _filter_name: LPCWSTR,
    _volume_name: LPCWSTR,
    _instance_name: LPCWSTR,
    _created_instance_name_length: u32,
    _created_instance_name: LPWSTR,
) -> HRESULT {
    hresult_from_win32(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn FilterAttachAtAltitude(
    _filter_name: LPCWSTR,
    _volume_name: LPCWSTR,
    _altitude: LPCWSTR,
    _instance_name: LPCWSTR,
    _created_instance_name_length: u32,
    _created_instance_name: LPWSTR,
) -> HRESULT {
    hresult_from_win32(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn FilterDetach(
    _filter_name: LPCWSTR,
    _volume_name: LPCWSTR,
    _instance_name: LPCWSTR,
) -> HRESULT {
    hresult_from_win32(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn FilterGetInformation(
    _h_filter: HANDLE,
    _info_class: u32,
    _buffer: *mut c_void,
    _buffer_size: u32,
    bytes_returned: *mut u32,
) -> HRESULT {
    if !bytes_returned.is_null() {
        std::ptr::write_unaligned(bytes_returned, 0);
    }
    hresult_from_win32(ERROR_INVALID_HANDLE)
}

pub unsafe extern "win64" fn FilterInstanceCreate(
    _filter_name: LPCWSTR,
    _volume_name: LPCWSTR,
    _instance_name: LPCWSTR,
    h_instance: *mut HANDLE,
) -> HRESULT {
    if !h_instance.is_null() {
        std::ptr::write_unaligned(h_instance, INVALID_HANDLE_VALUE);
    }
    hresult_from_win32(ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn FilterInstanceClose(_h_instance: HANDLE) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn FilterInstanceFindFirst(
    _filter_name: LPCWSTR,
    _info_class: u32,
    _buffer: *mut c_void,
    _buffer_size: u32,
    bytes_returned: *mut u32,
    find_handle: *mut HANDLE,
) -> HRESULT {
    if !bytes_returned.is_null() {
        std::ptr::write_unaligned(bytes_returned, 0);
    }
    if !find_handle.is_null() {
        std::ptr::write_unaligned(find_handle, INVALID_HANDLE_VALUE);
    }
    hresult_from_win32(ERROR_NO_MORE_ITEMS)
}

pub unsafe extern "win64" fn FilterInstanceFindNext(
    _find_handle: HANDLE,
    _info_class: u32,
    _buffer: *mut c_void,
    _buffer_size: u32,
    bytes_returned: *mut u32,
) -> HRESULT {
    if !bytes_returned.is_null() {
        std::ptr::write_unaligned(bytes_returned, 0);
    }
    hresult_from_win32(ERROR_NO_MORE_ITEMS)
}

pub unsafe extern "win64" fn FilterInstanceFindClose(_find_handle: HANDLE) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn FilterInstanceGetInformation(
    _h_instance: HANDLE,
    _info_class: u32,
    _buffer: *mut c_void,
    _buffer_size: u32,
    bytes_returned: *mut u32,
) -> HRESULT {
    if !bytes_returned.is_null() {
        std::ptr::write_unaligned(bytes_returned, 0);
    }
    hresult_from_win32(ERROR_INVALID_HANDLE)
}

pub unsafe extern "win64" fn FilterVolumeClose(_h_volume: HANDLE) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn FilterVolumeFindFirst(
    _info_class: u32,
    _buffer: *mut c_void,
    _buffer_size: u32,
    bytes_returned: *mut u32,
    find_handle: *mut HANDLE,
) -> HRESULT {
    if !bytes_returned.is_null() {
        std::ptr::write_unaligned(bytes_returned, 0);
    }
    if !find_handle.is_null() {
        std::ptr::write_unaligned(find_handle, INVALID_HANDLE_VALUE);
    }
    hresult_from_win32(ERROR_NO_MORE_ITEMS)
}

pub unsafe extern "win64" fn FilterVolumeFindNext(
    _find_handle: HANDLE,
    _info_class: u32,
    _buffer: *mut c_void,
    _buffer_size: u32,
    bytes_returned: *mut u32,
) -> HRESULT {
    if !bytes_returned.is_null() {
        std::ptr::write_unaligned(bytes_returned, 0);
    }
    hresult_from_win32(ERROR_NO_MORE_ITEMS)
}

pub unsafe extern "win64" fn FilterVolumeFindClose(_find_handle: HANDLE) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn FilterVolumeInstanceFindFirst(
    _volume_name: LPCWSTR,
    _info_class: u32,
    _buffer: *mut c_void,
    _buffer_size: u32,
    bytes_returned: *mut u32,
    find_handle: *mut HANDLE,
) -> HRESULT {
    if !bytes_returned.is_null() {
        std::ptr::write_unaligned(bytes_returned, 0);
    }
    if !find_handle.is_null() {
        std::ptr::write_unaligned(find_handle, INVALID_HANDLE_VALUE);
    }
    hresult_from_win32(ERROR_NO_MORE_ITEMS)
}

pub unsafe extern "win64" fn FilterVolumeInstanceFindNext(
    _find_handle: HANDLE,
    _info_class: u32,
    _buffer: *mut c_void,
    _buffer_size: u32,
    bytes_returned: *mut u32,
) -> HRESULT {
    if !bytes_returned.is_null() {
        std::ptr::write_unaligned(bytes_returned, 0);
    }
    hresult_from_win32(ERROR_NO_MORE_ITEMS)
}

pub unsafe extern "win64" fn FilterVolumeInstanceFindClose(_find_handle: HANDLE) -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{read_wide_z, to_wide_z};

    #[test]
    fn filter_port_load_find_and_dos_name() {
        unsafe {
            let port_name = to_wide_z("\\TestFilterPort");
            let mut h: HANDLE = std::ptr::null_mut();
            assert_eq!(
                FilterConnectCommunicationPort(
                    port_name.as_ptr(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    &mut h
                ),
                hresult_from_win32(ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(h, INVALID_HANDLE_VALUE);

            let mut ret_bytes = 99u32;
            assert_eq!(
                FilterSendMessage(h, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut ret_bytes),
                hresult_from_win32(ERROR_INVALID_HANDLE)
            );
            assert_eq!(ret_bytes, 0);
            assert_eq!(
                FilterGetMessage(h, std::ptr::null_mut(), 0, std::ptr::null_mut()),
                hresult_from_win32(ERROR_INVALID_HANDLE)
            );
            assert_eq!(
                FilterReplyMessage(h, std::ptr::null(), 0),
                hresult_from_win32(ERROR_INVALID_HANDLE)
            );

            let fname = to_wide_z("MiniFlt");
            assert_eq!(FilterLoad(fname.as_ptr()), hresult_from_win32(ERROR_NOT_SUPPORTED));
            assert_eq!(FilterUnload(std::ptr::null()), hresult_from_win32(ERROR_INVALID_PARAMETER));
            assert_eq!(FilterUnload(fname.as_ptr()), S_OK);

            let mut fhandle: HANDLE = std::ptr::null_mut();
            assert_eq!(
                FilterFindFirst(0, std::ptr::null_mut(), 0, &mut ret_bytes, &mut fhandle),
                hresult_from_win32(ERROR_NO_MORE_ITEMS)
            );
            assert_eq!(FilterFindClose(fhandle), S_OK);

            let nt_vol = to_wide_z("\\Device\\HarddiskVolume1");
            let mut dos_buf = [0u16; 32];
            assert_eq!(FilterGetDosName(nt_vol.as_ptr(), dos_buf.as_mut_ptr(), 32), S_OK);
            assert_eq!(read_wide_z(dos_buf.as_ptr(), 32), "C:");
        }
    }
}
