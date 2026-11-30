// Ported from Wine 11.23 dlls/wofutil/ (LGPL-2.1-or-later)
//! `wofutil.dll`: Windows Overlay Filter (WOF) WIMBoot / CompactOS utility APIs.
//!
//! On Apple Silicon host filesystems (APFS) files are never externally backed by the
//! Windows Overlay Filter driver (`wof.sys`). Query functions (`WofIsExternalFile`,
//! `WofShouldCompressBinaries`, `WofEnumEntries`, `WofFileEnumFiles`) honestly report
//! that files are not externally backed and binary compression is not requested;
//! mutating/driver-specific functions (`WofSetFileDataLocation`, `WofGetDriverVersion`,
//! `WofWim*`) validate inputs and return `HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED)`.

use std::ffi::c_void;

use crate::strings::from_wide;
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants (wofapi.h)
// ---------------------------------------------------------------------------

pub const WOF_CURRENT_VERSION: ULONG = 0x0000_0001;
pub const WOF_PROVIDER_WIM: ULONG = 0x0000_0001;
pub const WOF_PROVIDER_FILE: ULONG = 0x0000_0002;

pub const FILE_PROVIDER_COMPRESSION_XPRESS4K: ULONG = 0;
pub const FILE_PROVIDER_COMPRESSION_LZX: ULONG = 1;
pub const FILE_PROVIDER_COMPRESSION_XPRESS8K: ULONG = 2;
pub const FILE_PROVIDER_COMPRESSION_XPRESS16K: ULONG = 3;

#[inline]
const fn hr_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

#[inline]
fn is_valid_provider(provider: ULONG) -> bool {
    provider == WOF_PROVIDER_WIM || provider == WOF_PROVIDER_FILE
}

#[inline]
fn is_invalid_handle(h: HANDLE) -> bool {
    h.is_null() || h == INVALID_HANDLE_VALUE
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WofIsExternalFile(
    file_path: LPCWSTR,
    is_external_file: *mut BOOL,
    provider: *mut ULONG,
    external_file_info: *mut c_void,
    buffer_length: *mut ULONG,
) -> HRESULT {
    let _ = external_file_info;
    if file_path.is_null() {
        return E_INVALIDARG;
    }
    let path_str = from_wide(file_path);
    log::trace!("wofutil!WofIsExternalFile({path_str:?}) -> not external");
    if !is_external_file.is_null() {
        std::ptr::write_unaligned(is_external_file, FALSE);
    }
    if !provider.is_null() {
        std::ptr::write_unaligned(provider, 0);
    }
    if !buffer_length.is_null() {
        std::ptr::write_unaligned(buffer_length, 0);
    }
    S_OK
}

pub unsafe extern "win64" fn WofShouldCompressBinaries(
    volume: LPCWSTR,
    algorithm: *mut ULONG,
) -> BOOL {
    if volume.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let vol_str = from_wide(volume);
    log::trace!("wofutil!WofShouldCompressBinaries({vol_str:?}) -> FALSE");
    if !algorithm.is_null() {
        std::ptr::write_unaligned(algorithm, FILE_PROVIDER_COMPRESSION_XPRESS4K);
    }
    set_last_error(ERROR_SUCCESS);
    FALSE
}

pub unsafe extern "win64" fn WofGetDriverVersion(
    file_or_volume_handle: HANDLE,
    provider: ULONG,
    wof_version: *mut ULONG,
) -> HRESULT {
    if is_invalid_handle(file_or_volume_handle) {
        return hr_from_win32(ERROR_INVALID_HANDLE);
    }
    if !is_valid_provider(provider) || wof_version.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(wof_version, 0);
    log::debug!("wofutil!WofGetDriverVersion(provider={provider}) -> ERROR_NOT_SUPPORTED");
    hr_from_win32(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn WofSetFileDataLocation(
    file_handle: HANDLE,
    provider: ULONG,
    external_file_info: *const c_void,
    length: ULONG,
) -> HRESULT {
    if is_invalid_handle(file_handle) {
        return hr_from_win32(ERROR_INVALID_HANDLE);
    }
    if !is_valid_provider(provider) || external_file_info.is_null() || length == 0 {
        return E_INVALIDARG;
    }
    log::debug!("wofutil!WofSetFileDataLocation(provider={provider}, len={length}) -> ERROR_NOT_SUPPORTED");
    hr_from_win32(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn WofEnumEntries(
    volume_name: LPCWSTR,
    provider: ULONG,
    enum_proc: *const c_void,
    _user_data: *mut c_void,
) -> HRESULT {
    if volume_name.is_null() || enum_proc.is_null() || !is_valid_provider(provider) {
        return E_INVALIDARG;
    }
    let vol = from_wide(volume_name);
    log::trace!("wofutil!WofEnumEntries({vol:?}, provider={provider}) -> 0 entries");
    S_OK
}

pub unsafe extern "win64" fn WofFileEnumFiles(
    volume_name: LPCWSTR,
    enum_proc: *const c_void,
    _user_data: *mut c_void,
) -> HRESULT {
    if volume_name.is_null() || enum_proc.is_null() {
        return E_INVALIDARG;
    }
    let vol = from_wide(volume_name);
    log::trace!("wofutil!WofFileEnumFiles({vol:?}) -> 0 files");
    S_OK
}

pub unsafe extern "win64" fn WofWimAddEntry(
    volume_name: LPCWSTR,
    wim_path: LPCWSTR,
    _wim_type: DWORD,
    _wim_index: DWORD,
    data_source_id: *mut i64,
) -> HRESULT {
    if volume_name.is_null() || wim_path.is_null() || data_source_id.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(data_source_id, 0);
    hr_from_win32(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn WofWimEnumFiles(
    volume_name: LPCWSTR,
    _data_source_id: i64,
    enum_proc: *const c_void,
    _user_data: *mut c_void,
) -> HRESULT {
    if volume_name.is_null() || enum_proc.is_null() {
        return E_INVALIDARG;
    }
    hr_from_win32(ERROR_NOT_FOUND)
}

pub unsafe extern "win64" fn WofWimRemoveEntry(
    volume_name: LPCWSTR,
    _data_source_id: i64,
) -> HRESULT {
    if volume_name.is_null() {
        return E_INVALIDARG;
    }
    hr_from_win32(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn WofWimSuspendEntry(
    volume_name: LPCWSTR,
    _data_source_id: i64,
) -> HRESULT {
    if volume_name.is_null() {
        return E_INVALIDARG;
    }
    hr_from_win32(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn WofWimUpdateEntry(
    volume_name: LPCWSTR,
    _data_source_id: i64,
    new_wim_path: LPCWSTR,
) -> HRESULT {
    if volume_name.is_null() || new_wim_path.is_null() {
        return E_INVALIDARG;
    }
    hr_from_win32(ERROR_NOT_SUPPORTED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::teb::last_error as get_last_error;

    #[test]
    fn exports_present_in_wofutil_table() {
        for sym in [
            "WofIsExternalFile",
            "WofShouldCompressBinaries",
            "WofSetFileDataLocation",
            "WofGetDriverVersion",
            "WofEnumEntries",
            "WofFileEnumFiles",
            "WofWimAddEntry",
            "WofWimEnumFiles",
            "WofWimRemoveEntry",
            "WofWimSuspendEntry",
            "WofWimUpdateEntry",
        ] {
            assert!(crate::lookup("wofutil.dll", sym).is_some(), "missing wofutil.dll!{sym}");
        }
    }

    #[test]
    fn is_external_file_reports_false_and_validates_null() {
        unsafe {
            assert_eq!(
                WofIsExternalFile(
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                E_INVALIDARG
            );

            let p = to_wide_z("C:\\Windows\\notepad.exe");
            let mut is_ext: BOOL = TRUE;
            let mut prov: ULONG = 99;
            let mut len: ULONG = 123;
            let hr = WofIsExternalFile(p.as_ptr(), &mut is_ext, &mut prov, std::ptr::null_mut(), &mut len);
            assert_eq!(hr, S_OK);
            assert_eq!(is_ext, FALSE);
            assert_eq!(prov, 0);
            assert_eq!(len, 0);
        }
    }

    #[test]
    fn is_external_file_handles_unaligned_outputs() {
        unsafe {
            let p = to_wide_z("C:\\test.bin");
            let mut buf = [0xFFu8; 32];
            let ext_ptr = buf.as_mut_ptr().add(1) as *mut BOOL;
            let prov_ptr = buf.as_mut_ptr().add(7) as *mut ULONG;
            let len_ptr = buf.as_mut_ptr().add(13) as *mut ULONG;
            let hr = WofIsExternalFile(p.as_ptr(), ext_ptr, prov_ptr, std::ptr::null_mut(), len_ptr);
            assert_eq!(hr, S_OK);
            assert_eq!(std::ptr::read_unaligned(ext_ptr), FALSE);
            assert_eq!(std::ptr::read_unaligned(prov_ptr), 0);
            assert_eq!(std::ptr::read_unaligned(len_ptr), 0);
        }
    }

    #[test]
    fn should_compress_binaries_behavior() {
        unsafe {
            let mut alg = 99u32;
            assert_eq!(WofShouldCompressBinaries(std::ptr::null(), &mut alg), FALSE);
            assert_eq!(get_last_error(), ERROR_INVALID_PARAMETER);

            let vol = to_wide_z("C:\\");
            assert_eq!(WofShouldCompressBinaries(vol.as_ptr(), &mut alg), FALSE);
            assert_eq!(alg, FILE_PROVIDER_COMPRESSION_XPRESS4K);
            assert_eq!(get_last_error(), ERROR_SUCCESS);
        }
    }

    #[test]
    fn driver_version_and_set_location_validate_and_report_not_supported() {
        unsafe {
            let fake_handle = 0x100usize as HANDLE;
            let mut ver = 77u32;
            assert_eq!(
                WofGetDriverVersion(std::ptr::null_mut(), WOF_PROVIDER_FILE, &mut ver),
                hr_from_win32(ERROR_INVALID_HANDLE)
            );
            assert_eq!(
                WofGetDriverVersion(INVALID_HANDLE_VALUE, WOF_PROVIDER_FILE, &mut ver),
                hr_from_win32(ERROR_INVALID_HANDLE)
            );
            assert_eq!(WofGetDriverVersion(fake_handle, 99, &mut ver), E_INVALIDARG);
            assert_eq!(
                WofGetDriverVersion(fake_handle, WOF_PROVIDER_FILE, std::ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                WofGetDriverVersion(fake_handle, WOF_PROVIDER_FILE, &mut ver),
                hr_from_win32(ERROR_NOT_SUPPORTED)
            );
            assert_eq!(ver, 0);

            let info = [0u8; 16];
            assert_eq!(
                WofSetFileDataLocation(std::ptr::null_mut(), WOF_PROVIDER_FILE, info.as_ptr() as _, 16),
                hr_from_win32(ERROR_INVALID_HANDLE)
            );
            assert_eq!(
                WofSetFileDataLocation(fake_handle, WOF_PROVIDER_FILE, std::ptr::null(), 16),
                E_INVALIDARG
            );
            assert_eq!(
                WofSetFileDataLocation(fake_handle, WOF_PROVIDER_FILE, info.as_ptr() as _, 0),
                E_INVALIDARG
            );
            assert_eq!(
                WofSetFileDataLocation(fake_handle, WOF_PROVIDER_WIM, info.as_ptr() as _, 16),
                hr_from_win32(ERROR_NOT_SUPPORTED)
            );
        }
    }

    #[test]
    fn enum_and_wim_apis_validate_args() {
        unsafe {
            let vol = to_wide_z("C:\\");
            let wim = to_wide_z("C:\\install.wim");
            let dummy_cb = 0x1000usize as *const c_void;

            assert_eq!(WofEnumEntries(vol.as_ptr(), WOF_PROVIDER_WIM, dummy_cb, std::ptr::null_mut()), S_OK);
            assert_eq!(WofEnumEntries(vol.as_ptr(), 42, dummy_cb, std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(WofFileEnumFiles(vol.as_ptr(), dummy_cb, std::ptr::null_mut()), S_OK);
            assert_eq!(WofFileEnumFiles(std::ptr::null(), dummy_cb, std::ptr::null_mut()), E_INVALIDARG);

            let mut dsid = 5i64;
            assert_eq!(
                WofWimAddEntry(vol.as_ptr(), wim.as_ptr(), 0, 1, &mut dsid),
                hr_from_win32(ERROR_NOT_SUPPORTED)
            );
            assert_eq!(dsid, 0);
            assert_eq!(
                WofWimEnumFiles(vol.as_ptr(), 1, dummy_cb, std::ptr::null_mut()),
                hr_from_win32(ERROR_NOT_FOUND)
            );
            assert_eq!(WofWimRemoveEntry(vol.as_ptr(), 1), hr_from_win32(ERROR_NOT_SUPPORTED));
            assert_eq!(WofWimSuspendEntry(vol.as_ptr(), 1), hr_from_win32(ERROR_NOT_SUPPORTED));
            assert_eq!(
                WofWimUpdateEntry(vol.as_ptr(), 1, wim.as_ptr()),
                hr_from_win32(ERROR_NOT_SUPPORTED)
            );
        }
    }
}
