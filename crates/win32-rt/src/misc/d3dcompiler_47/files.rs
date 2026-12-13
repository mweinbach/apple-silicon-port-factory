//! Guest file I/O for shader blobs, adapted from Wine 12.0-rc2,
//! dlls/d3dcompiler_43/blob.c, Copyright 2010 Rico Schüller (LGPL-2.1-or-later).

use crate::com::com_call_slot_raw;
use crate::kernel32::{file, threads::CloseHandle};
use crate::types::*;
use std::ffi::c_void;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 1;
const CREATE_NEW: u32 = 1;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const HR_FILE_TOO_LARGE: HRESULT = 0x8007_00dfu32 as HRESULT;

fn file_error() -> HRESULT {
    match crate::teb::last_error() {
        0 => E_FAIL,
        code if code as i32 <= 0 => code as HRESULT,
        code => (0x8007_0000 | (code & 0xffff)) as HRESULT,
    }
}

pub(super) struct ShaderFile(HANDLE);

impl Drop for ShaderFile {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

impl ShaderFile {
    unsafe fn open(filename: LPCWSTR, access: u32, disposition: u32) -> Result<Self, HRESULT> {
        if !matches!(super::z_length(filename, 32_768), Some(1..)) {
            return Err(E_INVALIDARG);
        }
        let handle = file::CreateFileW(
            filename,
            access,
            FILE_SHARE_READ,
            NULL,
            disposition,
            file::FILE_ATTRIBUTE_NORMAL,
            NULL,
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(file_error());
        }
        let opened = Self(handle);
        // A synthetic volume/physical-drive handle supports DeviceIoControl
        // only. Its backing descriptor is not storage for a shader file.
        if file::get_file(handle).is_some_and(|obj| obj.kind == file::FileKind::Device) {
            return Err(0x8007_0001u32 as HRESULT); // ERROR_INVALID_FUNCTION
        }
        Ok(opened)
    }

    pub(super) unsafe fn open_read(filename: LPCWSTR) -> Result<Self, HRESULT> {
        Self::open(filename, GENERIC_READ, OPEN_EXISTING)
    }

    pub(super) fn read(self) -> Result<Vec<u8>, HRESULT> {
        let mut size = 0i64;
        if unsafe { file::GetFileSizeEx(self.0, &mut size) } == FALSE {
            return Err(file_error());
        }
        // Wine uses a DWORD-sized single transfer. Do not silently truncate a
        // larger file or return a successful prefix after a concurrent resize.
        let size = u32::try_from(size).map_err(|_| HR_FILE_TOO_LARGE)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        bytes.resize(size as usize, 0);
        if size != 0 {
            let mut read = 0;
            let ok = unsafe {
                file::ReadFile(
                    self.0,
                    bytes.as_mut_ptr().cast(),
                    size,
                    &mut read,
                    NULL.cast(),
                )
            };
            if ok == FALSE || read != size {
                return Err(E_FAIL);
            }
        }
        Ok(bytes)
    }
}

pub(super) unsafe fn write_blob(
    contents: *mut c_void,
    filename: LPCWSTR,
    overwrite: BOOL,
) -> HRESULT {
    if filename.is_null()
        || contents.is_null()
        || crate::kernel32::memory::IsBadReadPtr(contents, std::mem::size_of::<usize>()) != FALSE
    {
        return E_INVALIDARG;
    }
    let vtbl = contents.cast::<*const usize>().read_unaligned();
    if vtbl.is_null()
        || crate::kernel32::memory::IsBadReadPtr(
            vtbl.wrapping_add(3).cast(),
            2 * std::mem::size_of::<usize>(),
        ) != FALSE
    {
        return E_INVALIDARG;
    }
    // The blob may be a guest COM implementation. Validate its SIZE_T and
    // pointer before opening the destination with a truncating disposition.
    let Some(size) = com_call_slot_raw(contents, 4, &[]) else {
        return E_INVALIDARG;
    };
    let Ok(size) = u32::try_from(size) else {
        return HR_FILE_TOO_LARGE;
    };
    let Some(data) = com_call_slot_raw(contents, 3, &[]) else {
        return E_INVALIDARG;
    };
    if size != 0
        && (data == 0
            || crate::kernel32::memory::IsBadReadPtr(data as *const c_void, size as usize) != FALSE)
    {
        return E_INVALIDARG;
    }
    let disposition = if overwrite == FALSE {
        CREATE_NEW
    } else {
        CREATE_ALWAYS
    };
    let file = match ShaderFile::open(filename, GENERIC_WRITE, disposition) {
        Ok(file) => file,
        Err(hr) => return hr,
    };
    if size != 0 {
        let mut written = 0;
        let ok = file::WriteFile(
            file.0,
            data as *const c_void,
            size,
            &mut written,
            NULL.cast(),
        );
        if ok == FALSE || written != size {
            return E_FAIL;
        }
    }
    S_OK
}
