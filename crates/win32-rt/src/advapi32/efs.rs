//! EFS semantics on volumes without EFS. Query the existing guest file and
//! volume before deciding whether the operation is an identity, or would
//! require an EFS provider. Never interpret plaintext as an EFS backup stream.
//! Windows SDK winbase.h and Microsoft EncryptFileW, DecryptFileW,
//! OpenEncryptedFileRawW, ReadEncryptedFileRaw and WriteEncryptedFileRaw.

use super::{encryption_status, guest_io as io};
use crate::types::{err::*, BOOL, LPCSTR, LPCWSTR, LPVOID};

const ERROR_NO_EFS: u32 = 6004;
const ERROR_FILE_NOT_ENCRYPTED: u32 = 6007;
const ERROR_FILE_READ_ONLY: u32 = 6009;

fn transition(state: u32, encrypt: bool) -> Result<(), u32> {
    match state {
        1 if encrypt => Ok(()), // FILE_IS_ENCRYPTED
        1 => Err(ERROR_NO_EFS),
        5 => Err(ERROR_NOT_SUPPORTED), // unclassified, including links
        8 => Err(ERROR_FILE_READ_ONLY),
        _ if !encrypt => Ok(()), // confirmed plaintext
        2..=4 => Err(ERROR_ACCESS_DENIED),
        _ => Err(ERROR_NO_EFS),
    }
}

unsafe fn transform(name: *const u8, wide: bool, encrypt: bool, reserved: u32) -> Result<(), u32> {
    if reserved != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = io::name(name, wide, 32768)?;
    io::local_path(&name, false)?;
    let saved = crate::teb::last_error();
    let state = encryption_status::status(&name)?;
    transition(state, encrypt)?;
    crate::teb::set_last_error(saved);
    Ok(())
}

pub unsafe extern "win64" fn EncryptFileA(name: LPCSTR) -> BOOL {
    io::boolean(transform(name, false, true, 0))
}
pub unsafe extern "win64" fn EncryptFileW(name: LPCWSTR) -> BOOL {
    io::boolean(transform(name.cast(), true, true, 0))
}
pub unsafe extern "win64" fn DecryptFileA(name: LPCSTR, reserved: u32) -> BOOL {
    io::boolean(transform(name, false, false, reserved))
}
pub unsafe extern "win64" fn DecryptFileW(name: LPCWSTR, reserved: u32) -> BOOL {
    io::boolean(transform(name.cast(), true, false, reserved))
}

unsafe fn open(name: *const u8, wide: bool, flags: u32, context: *mut LPVOID) -> Result<(), u32> {
    // CREATE_FOR_DIR and OVERWRITE_HIDDEN require CREATE_FOR_IMPORT.
    if flags & !7 != 0 || (flags != 0 && flags & 1 == 0) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    io::output(context)?;
    let name = io::name(name, wide, 32768)?;
    let path = io::local_path(&name, flags & 1 != 0)?;
    if flags & 1 != 0 {
        if !path.parent().is_some_and(|dir| dir.is_dir()) {
            return Err(ERROR_PATH_NOT_FOUND);
        }
        return Err(ERROR_NO_EFS);
    }
    let state = encryption_status::status(&name)?;
    if state == 1 {
        return Err(ERROR_NO_EFS);
    }
    if state == 5 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    Err(ERROR_FILE_NOT_ENCRYPTED)
}
pub unsafe extern "win64" fn OpenEncryptedFileRawA(
    name: LPCSTR,
    flags: u32,
    context: *mut LPVOID,
) -> u32 {
    io::status(open(name, false, flags, context))
}
pub unsafe extern "win64" fn OpenEncryptedFileRawW(
    name: LPCWSTR,
    flags: u32,
    context: *mut LPVOID,
) -> u32 {
    io::status(open(name.cast(), true, flags, context))
}

// No mounted guest volume has an EFS provider, hence no raw contexts can
// be issued. In particular an ordinary file HANDLE is never such a context.
fn transfer(callback: usize, context: LPVOID) -> u32 {
    if callback == 0 || context.is_null() {
        ERROR_INVALID_PARAMETER
    } else {
        ERROR_INVALID_HANDLE
    }
}
pub unsafe extern "win64" fn ReadEncryptedFileRaw(
    callback: usize,
    _caller: LPVOID,
    context: LPVOID,
) -> u32 {
    transfer(callback, context)
}
pub unsafe extern "win64" fn WriteEncryptedFileRaw(
    callback: usize,
    _caller: LPVOID,
    context: LPVOID,
) -> u32 {
    transfer(callback, context)
}
pub unsafe extern "win64" fn CloseEncryptedFileRaw(context: LPVOID) {
    if !context.is_null() {
        // CloseEncryptedFileRaw is void. Never release a foreign heap
        // allocation or file handle passed as an EFS context.
        log::warn!("CloseEncryptedFileRaw: the guest has no such EFS context");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FALSE, TRUE};
    use std::ptr::null;
    #[test]
    fn plaintext_identity_and_rejected_raw_open_preserve_data() {
        let exe = std::env::current_exe().unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\", exe.parent().unwrap());
        let file = format!(r"Q:\{}", exe.file_name().unwrap().to_string_lossy());
        let wide = crate::strings::to_wide_z(&file);
        let attrs = unsafe { crate::kernel32::file::GetFileAttributesW(wide.as_ptr()) };
        let mut context = 1usize as LPVOID;
        unsafe {
            assert_eq!(DecryptFileW(wide.as_ptr(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            if attrs & 1 == 0 {
                crate::teb::set_last_error(0xfeed);
                assert_eq!(DecryptFileW(wide.as_ptr(), 0), TRUE);
                assert_eq!(crate::teb::last_error(), 0xfeed);
                assert_eq!(EncryptFileW(wide.as_ptr()), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_NO_EFS);
            }
            assert_eq!(
                OpenEncryptedFileRawW(wide.as_ptr(), 0, &mut context),
                ERROR_FILE_NOT_ENCRYPTED
            );
            assert_eq!(
                OpenEncryptedFileRawW(wide.as_ptr(), 2, &mut context),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                OpenEncryptedFileRawA(null(), 0, &mut context),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(context as usize, 1);
            assert_eq!(
                ReadEncryptedFileRaw(1, context, context),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                WriteEncryptedFileRaw(0, context, context),
                ERROR_INVALID_PARAMETER
            );
            CloseEncryptedFileRaw(context);
            assert_eq!(
                crate::kernel32::file::GetFileAttributesW(wide.as_ptr()),
                attrs
            );
        }
        assert_eq!(transition(1, true), Ok(()));
        assert_eq!(transition(8, false), Err(ERROR_FILE_READ_ONLY));
        assert_eq!(transition(8, true), Err(ERROR_FILE_READ_ONLY));
    }
}
