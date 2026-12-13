//! File access and sharing for Media Foundation byte streams.
//! Adapted from Wine 12.0-rc2 dlls/mfplat/main.c (Copyright 2014 Austin
//! English, LGPL-2.1-or-later). All file access goes through the runtime VFS.

use super::{create, Source, CAN_READ, CAN_SEEK, CAN_WRITE, LOCAL};
use crate::kernel32::{file, threads::CloseHandle};
use crate::strings::to_wide_z;
use crate::types::{
    err, errno_to_win32, last_errno, E_FAIL, E_INVALIDARG, E_POINTER, FILETIME, HANDLE, HRESULT,
};
use std::ffi::c_void;
use std::ptr::null_mut;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const DELETE_ON_CLOSE: u32 = 0x0400_0000;
const FILEFLAGS_NOBUFFERING: u32 = 1;
const FILEFLAGS_ALLOW_WRITE_SHARING: u32 = 2;
const SHARE_WRITE: u32 = 0x400;

fn win32_error(code: u32) -> HRESULT {
    if code == 0 {
        E_FAIL
    } else if (code as i32) < 0 {
        code as i32
    } else {
        (0x8007_0000 | (code & 0xffff)) as HRESULT
    }
}

fn checked(ok: i32) -> Result<(), HRESULT> {
    if ok == 0 {
        Err(win32_error(crate::teb::last_error()))
    } else {
        Ok(())
    }
}

pub(super) fn snapshot_name(name: *const u16) -> Result<String, HRESULT> {
    if name.is_null() {
        return Err(E_POINTER);
    }
    crate::kernel32::memory::read_terminated_text(name as usize, true, 32_768).map_err(win32_error)
}

pub(super) struct File {
    handle: usize,
    pub(super) capabilities: u32,
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle as HANDLE);
        }
    }
}

impl File {
    fn open(
        name: &str,
        access: u32,
        mode: u32,
        flags: u32,
        temporary: bool,
    ) -> Result<Self, HRESULT> {
        let desired = match access {
            1 => GENERIC_READ,
            2 => GENERIC_WRITE,
            3 => GENERIC_READ | GENERIC_WRITE,
            _ => return Err(E_INVALIDARG),
        };
        let mut disposition = match mode {
            0 => 3, // OPEN_EXISTING
            1 => 1, // CREATE_NEW
            2 => 5, // TRUNCATE_EXISTING
            3 => 4, // OPEN_ALWAYS
            4 => 2, // CREATE_ALWAYS
            _ => return Err(E_INVALIDARG),
        };
        if flags & !(FILEFLAGS_NOBUFFERING | FILEFLAGS_ALLOW_WRITE_SHARING) != 0 {
            return Err(E_INVALIDARG);
        }
        if name.is_empty()
            || name
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("file:"))
            || crate::path::device_name(name).is_some()
            || name.starts_with(r"\\.\")
            || name.starts_with(r"\??\")
        {
            return Err(win32_error(err::ERROR_INVALID_NAME));
        }
        if temporary {
            // A generated name cannot satisfy OPEN_EXISTING or TRUNCATE_EXISTING.
            // Only create a fresh leaf, even if a racing opener chooses our name.
            if matches!(mode, 0 | 2) {
                return Err(win32_error(err::ERROR_FILE_NOT_FOUND));
            }
            disposition = 1;
        }
        let writer = access & CAN_WRITE != 0;
        if !writer && matches!(mode, 2 | 4) {
            return Err(win32_error(err::ERROR_ACCESS_DENIED));
        }
        // A write handle still excludes another writer, including when the
        // flag is supplied to both opens (Wine test_file_stream).
        let share_write = !writer && flags & FILEFLAGS_ALLOW_WRITE_SHARING != 0;
        // Kernel32 reserves the underlying file identity before truncation.
        // This coordinates ordinary CreateFile callers and hard-link aliases
        // with MF handles for the lifetime of the open descriptor.
        let share = 1 | 4 | if share_write { 2 } else { 0 }; // READ, DELETE, optional WRITE
        let attr = if temporary { DELETE_ON_CLOSE } else { 0 };
        let name_w = to_wide_z(name);
        let h = unsafe {
            file::CreateFileW(
                name_w.as_ptr(),
                desired,
                share,
                null_mut(),
                disposition,
                attr,
                null_mut(),
            )
        };
        if h == crate::types::INVALID_HANDLE_VALUE {
            return Err(win32_error(crate::teb::last_error()));
        }
        let result = Self {
            handle: h as usize,
            capabilities: access | CAN_SEEK | LOCAL | if share_write { SHARE_WRITE } else { 0 },
        };
        let obj = file::get_file(h).ok_or(win32_error(err::ERROR_INVALID_HANDLE))?;
        if obj.kind != file::FileKind::Disk {
            return Err(win32_error(err::ERROR_INVALID_NAME));
        }
        if flags & FILEFLAGS_NOBUFFERING != 0 {
            #[cfg(target_vendor = "apple")]
            if unsafe { libc::fcntl(obj.fd(), libc::F_NOCACHE, 1) } == -1 {
                return Err(win32_error(errno_to_win32(last_errno())));
            }
            #[cfg(not(target_vendor = "apple"))]
            return Err(win32_error(err::ERROR_NOT_SUPPORTED));
        }
        Ok(result)
    }

    pub(super) fn len(&self) -> Result<u64, HRESULT> {
        let mut size = 0i64;
        checked(unsafe { file::GetFileSizeEx(self.handle as HANDLE, &mut size) })?;
        u64::try_from(size).map_err(|_| E_FAIL)
    }

    fn position(&self, pos: u64) -> Result<(), HRESULT> {
        let offset = i64::try_from(pos).map_err(|_| E_INVALIDARG)?;
        checked(unsafe { file::SetFilePointerEx(self.handle as HANDLE, offset, null_mut(), 0) })
    }

    pub(super) fn set_len(&self, len: u64) -> Result<(), HRESULT> {
        if self.capabilities & CAN_WRITE == 0 {
            return Err(win32_error(err::ERROR_ACCESS_DENIED));
        }
        self.position(len)?;
        checked(unsafe { file::SetEndOfFile(self.handle as HANDLE) })
    }

    pub(super) unsafe fn transfer(
        &self,
        pos: u64,
        write: bool,
        data: *mut u8,
        size: u32,
    ) -> Result<u32, HRESULT> {
        let needed = if write { CAN_WRITE } else { CAN_READ };
        if self.capabilities & needed == 0 {
            return Err(win32_error(err::ERROR_ACCESS_DENIED));
        }
        self.position(pos)?;
        if size == 0 {
            return Ok(0);
        }
        let mut done = 0u32;
        let h = self.handle as HANDLE;
        checked(if write {
            file::WriteFile(h, data.cast(), size, &mut done, null_mut())
        } else {
            file::ReadFile(h, data.cast(), size, &mut done, null_mut())
        })?;
        Ok(done)
    }

    pub(super) fn flush(&self) -> Result<(), HRESULT> {
        let obj =
            file::get_file(self.handle as HANDLE).ok_or(win32_error(err::ERROR_INVALID_HANDLE))?;
        obj.file().sync_data().map_err(|e| {
            win32_error(
                e.raw_os_error()
                    .map(errno_to_win32)
                    .unwrap_or(err::ERROR_GEN_FAILURE),
            )
        })
    }
}

pub(super) unsafe fn open(
    access: u32,
    mode: u32,
    flags: u32,
    name: &str,
    temporary: bool,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let file = match File::open(name, access, mode, flags, temporary) {
        Ok(file) => file,
        Err(hr) => return hr,
    };
    let mut modified = FILETIME::from_u64(0);
    let timestamp = if !temporary
        && file::GetFileTime(file.handle as HANDLE, null_mut(), null_mut(), &mut modified) != 0
    {
        Some(modified)
    } else {
        None
    };
    let origin = to_wide_z(name);
    create(Source::File(file), origin.as_ptr(), timestamp, out)
}

pub unsafe extern "win64" fn MFCreateFile(
    access: u32,
    mode: u32,
    flags: u32,
    path: *const u16,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    match snapshot_name(path) {
        Ok(name) => open(access, mode, flags, &name, false, out),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn MFCreateTempFile(
    access: u32,
    mode: u32,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let dir = file::temp_dir();
    for _ in 0..8 {
        let mut nonce = 0u64;
        libc::arc4random_buf((&mut nonce as *mut u64).cast(), 8);
        let name = format!("{dir}MFP{nonce:X}.TMP");
        let hr = open(access, mode, flags, &name, true, out);
        if hr != win32_error(err::ERROR_FILE_EXISTS) {
            return hr;
        }
    }
    win32_error(err::ERROR_FILE_EXISTS)
}
