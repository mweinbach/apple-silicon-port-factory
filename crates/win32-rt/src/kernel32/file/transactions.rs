//! Filesystem APIs with an optional transaction, adapted from Wine
//! 12.0-rc2 dlls/kernel32/path.c and include/winerror.h.
//! Copyright 1993 Erik Bos, 1996, 2004 Alexandre Julliard, 2003 Eric Pouech.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Only the non-enlisted form is supported. Never silently perform an
//! ordinary write when the caller requests an atomic transaction.

use super::*;

const ERROR_INVALID_TRANSACTION: u32 = 6700;

fn non_enlisted(tx: HANDLE) -> bool {
    if !tx.is_null() {
        // No handle table object currently represents a KTM transaction.
        log::debug!("Transacted filesystem request rejected a non-KTM handle");
        set_err(ERROR_INVALID_TRANSACTION);
        return false;
    }
    true
}

unsafe fn operand<T: Copy + Default + PartialEq>(name: *const T) -> bool {
    // The virtual filesystem resolves "" to the current directory.
    if name.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return false;
    }
    if name.read_unaligned() == T::default() {
        set_err(err::ERROR_PATH_NOT_FOUND);
        return false;
    }
    true
}

fn create_parameters(disposition: u32, version: *mut u16, extended: LPVOID) -> bool {
    if !(CREATE_NEW..=TRUNCATE_EXISTING).contains(&disposition) || !extended.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return false;
    }
    if !version.is_null() {
        // No miniversion support. Do not open or truncate the current
        // version of the file for a miniversion request.
        log::warn!("CreateFileTransacted does not support miniversion requests");
        set_err(err::ERROR_NOT_SUPPORTED);
        return false;
    }
    true
}

pub unsafe extern "win64" fn CreateFileTransactedW(
    name: LPCWSTR,
    access: u32,
    share: u32,
    sec: LPVOID,
    disposition: u32,
    flags: u32,
    template: HANDLE,
    tx: HANDLE,
    version: *mut u16,
    extended: LPVOID,
) -> HANDLE {
    if !non_enlisted(tx) || !create_parameters(disposition, version, extended) || !operand(name) {
        return INVALID_HANDLE_VALUE;
    }
    CreateFileW(name, access, share, sec, disposition, flags, template)
}

pub unsafe extern "win64" fn CreateFileTransactedA(
    name: LPCSTR,
    access: u32,
    share: u32,
    sec: LPVOID,
    disposition: u32,
    flags: u32,
    template: HANDLE,
    tx: HANDLE,
    version: *mut u16,
    extended: LPVOID,
) -> HANDLE {
    if !non_enlisted(tx) || !create_parameters(disposition, version, extended) || !operand(name) {
        return INVALID_HANDLE_VALUE;
    }
    CreateFileA(name, access, share, sec, disposition, flags, template)
}

fn no_template<T>(template: *const T) -> bool {
    if !template.is_null() {
        // CreateDirectoryEx currently has no template metadata support.
        log::warn!("CreateDirectoryTransacted cannot copy template security or streams");
        set_err(err::ERROR_NOT_SUPPORTED);
        return false;
    }
    true
}

pub unsafe extern "win64" fn CreateDirectoryTransactedW(
    template: LPCWSTR,
    name: LPCWSTR,
    sec: LPVOID,
    tx: HANDLE,
) -> BOOL {
    if !non_enlisted(tx) || !no_template(template) || !operand(name) {
        return FALSE;
    }
    CreateDirectoryW(name, sec)
}

pub unsafe extern "win64" fn CreateDirectoryTransactedA(
    template: LPCSTR,
    name: LPCSTR,
    sec: LPVOID,
    tx: HANDLE,
) -> BOOL {
    if !non_enlisted(tx) || !no_template(template) || !operand(name) {
        return FALSE;
    }
    CreateDirectoryA(name, sec)
}

pub unsafe extern "win64" fn RemoveDirectoryTransactedW(name: LPCWSTR, tx: HANDLE) -> BOOL {
    if !non_enlisted(tx) || !operand(name) {
        return FALSE;
    }
    RemoveDirectoryW(name)
}

pub unsafe extern "win64" fn RemoveDirectoryTransactedA(name: LPCSTR, tx: HANDLE) -> BOOL {
    if !non_enlisted(tx) || !operand(name) {
        return FALSE;
    }
    RemoveDirectoryA(name)
}

pub unsafe extern "win64" fn DeleteFileTransactedW(name: LPCWSTR, tx: HANDLE) -> BOOL {
    if !non_enlisted(tx) || !operand(name) {
        return FALSE;
    }
    DeleteFileW(name)
}

pub unsafe extern "win64" fn DeleteFileTransactedA(name: LPCSTR, tx: HANDLE) -> BOOL {
    if !non_enlisted(tx) || !operand(name) {
        return FALSE;
    }
    DeleteFileA(name)
}

pub unsafe extern "win64" fn CreateHardLinkTransactedW(
    new: LPCWSTR,
    existing: LPCWSTR,
    sec: LPVOID,
    tx: HANDLE,
) -> BOOL {
    if !non_enlisted(tx) || !operand(new) || !operand(existing) {
        return FALSE;
    }
    CreateHardLinkW(new, existing, sec)
}

pub unsafe extern "win64" fn CreateHardLinkTransactedA(
    new: LPCSTR,
    existing: LPCSTR,
    sec: LPVOID,
    tx: HANDLE,
) -> BOOL {
    if !non_enlisted(tx) || !operand(new) || !operand(existing) {
        return FALSE;
    }
    CreateHardLinkA(new, existing, sec)
}

fn move_parameters(flags: u32) -> bool {
    if flags & !(MOVEFILE_REPLACE_EXISTING | MOVEFILE_COPY_ALLOWED | MOVEFILE_WRITE_THROUGH) != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return false;
    }
    true
}

pub unsafe extern "win64" fn MoveFileTransactedW(
    src: LPCWSTR,
    dst: LPCWSTR,
    progress: LPCVOID,
    data: LPVOID,
    flags: u32,
    tx: HANDLE,
) -> BOOL {
    if !non_enlisted(tx) || !move_parameters(flags) || !operand(src) || !operand(dst) {
        return FALSE;
    }
    MoveFileWithProgressW(src, dst, progress, data, flags)
}

pub unsafe extern "win64" fn MoveFileTransactedA(
    src: LPCSTR,
    dst: LPCSTR,
    progress: LPCVOID,
    data: LPVOID,
    flags: u32,
    tx: HANDLE,
) -> BOOL {
    if !non_enlisted(tx) || !move_parameters(flags) || !operand(src) || !operand(dst) {
        return FALSE;
    }
    MoveFileWithProgressA(src, dst, progress, data, flags)
}

pub unsafe extern "win64" fn FindFirstFileTransactedW(
    name: LPCWSTR,
    level: u32,
    out: LPVOID,
    op: u32,
    filter: LPVOID,
    flags: u32,
    tx: HANDLE,
) -> HANDLE {
    if !non_enlisted(tx) || !operand(name) {
        return INVALID_HANDLE_VALUE;
    }
    FindFirstFileExW(name, level, out.cast(), op, filter, flags)
}

pub unsafe extern "win64" fn FindFirstFileTransactedA(
    name: LPCSTR,
    level: u32,
    out: LPVOID,
    op: u32,
    filter: LPVOID,
    flags: u32,
    tx: HANDLE,
) -> HANDLE {
    if !non_enlisted(tx) || !operand(name) {
        return INVALID_HANDLE_VALUE;
    }
    FindFirstFileExA(name, level, out.cast(), op, filter, flags)
}

fn attributes_parameters(level: u32, out: LPVOID) -> bool {
    if level != 0 || out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return false;
    }
    true
}

pub unsafe extern "win64" fn GetFileAttributesTransactedW(
    name: LPCWSTR,
    level: u32,
    out: LPVOID,
    tx: HANDLE,
) -> BOOL {
    if !non_enlisted(tx) || !attributes_parameters(level, out) || !operand(name) {
        return FALSE;
    }
    GetFileAttributesExW(name, level, out.cast())
}

pub unsafe extern "win64" fn GetFileAttributesTransactedA(
    name: LPCSTR,
    level: u32,
    out: LPVOID,
    tx: HANDLE,
) -> BOOL {
    if !non_enlisted(tx) || !attributes_parameters(level, out) || !operand(name) {
        return FALSE;
    }
    GetFileAttributesExA(name, level, out.cast())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn transaction_and_miniversion_requests_never_mutate_the_live_file() {
        let dir = std::env::temp_dir().join(format!("port-tx-file-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\port-tx", &dir);
        let _guard = path::tests::snapshot_protected_native_for_test();
        let folder = b"Q:\\port-tx\\folder\0";
        let path = b"Q:\\port-tx\\folder\\source\0";
        let wide = to_wide_z(r"Q:\port-tx\folder\source");
        let dst = to_wide_z(r"Q:\port-tx\folder\moved");
        let other = to_wide_z(r"Q:\port-tx\folder\other");
        let host = dir.join("folder").join("source");
        let bad = INVALID_HANDLE_VALUE;
        let create: unsafe extern "win64" fn(
            LPCSTR,
            u32,
            u32,
            LPVOID,
            u32,
            u32,
            HANDLE,
            HANDLE,
            *mut u16,
            LPVOID,
        ) -> HANDLE = CreateFileTransactedA;
        assert_eq!(
            crate::lookup("kernel32.dll", "CreateFileTransactedA"),
            Some(create as *const ())
        );
        unsafe {
            assert_eq!(
                CreateDirectoryTransactedA(null(), folder.as_ptr(), null_mut(), bad),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_TRANSACTION);
            assert!(!dir.join("folder").exists());
            assert_eq!(
                CreateDirectoryTransactedA(
                    folder.as_ptr(),
                    folder.as_ptr(),
                    null_mut(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(!dir.join("folder").exists());
            assert_eq!(
                CreateDirectoryTransactedA(null(), folder.as_ptr(), null_mut(), null_mut()),
                TRUE
            );
            let file = create(
                path.as_ptr(),
                GENERIC_WRITE,
                7,
                null_mut(),
                CREATE_NEW,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            assert_ne!(file, INVALID_HANDLE_VALUE);
            assert!(handles::close(file));
            std::fs::write(&host, b"untouched").unwrap();
            assert_eq!(
                CreateFileTransactedW(
                    wide.as_ptr(),
                    GENERIC_WRITE,
                    7,
                    null_mut(),
                    CREATE_ALWAYS,
                    0,
                    null_mut(),
                    bad,
                    null_mut(),
                    null_mut()
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_TRANSACTION);
            assert_eq!(
                create(
                    path.as_ptr(),
                    GENERIC_WRITE,
                    7,
                    null_mut(),
                    CREATE_ALWAYS,
                    0,
                    null_mut(),
                    null_mut(),
                    &mut 1,
                    null_mut()
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                create(
                    path.as_ptr(),
                    GENERIC_WRITE,
                    7,
                    null_mut(),
                    CREATE_ALWAYS,
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    bad
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(DeleteFileTransactedA(path.as_ptr(), bad), FALSE);
            assert_eq!(
                MoveFileTransactedW(wide.as_ptr(), dst.as_ptr(), null(), null_mut(), 0, bad),
                FALSE
            );
            assert_eq!(
                CreateHardLinkTransactedW(other.as_ptr(), wide.as_ptr(), null_mut(), bad),
                FALSE
            );
            assert_eq!(std::fs::read(&host).unwrap(), b"untouched");
            assert!(!dir.join("folder").join("other").exists());
            let mut buf = [0xccu8; 594];
            let out = buf.as_mut_ptr().add(1);
            assert_eq!(
                GetFileAttributesTransactedA(path.as_ptr(), 0, out.cast(), bad),
                FALSE
            );
            assert_eq!(
                FindFirstFileTransactedW(wide.as_ptr(), 0, out.cast(), 0, null_mut(), 0, bad),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(buf, [0xcc; 594]);
            assert_eq!(
                GetFileAttributesTransactedA(path.as_ptr(), 1, out.cast(), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                GetFileAttributesTransactedW(wide.as_ptr(), 0, out.cast(), null_mut()),
                TRUE
            );
            assert_eq!(out.add(32).cast::<u32>().read_unaligned(), 9);
            let different_case = to_wide_z(r"Q:\port-tx\folder\SourCE");
            assert_eq!(
                FindFirstFileTransactedW(
                    different_case.as_ptr(),
                    0,
                    out.cast(),
                    0,
                    null_mut(),
                    1,
                    null_mut()
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(out.add(32).cast::<u32>().read_unaligned(), 9);
            let result = FindFirstFileTransactedW(
                wide.as_ptr(),
                1,
                out.cast(),
                0,
                null_mut(),
                3,
                null_mut(),
            );
            assert_ne!(result, INVALID_HANDLE_VALUE);
            assert_eq!(from_wide(out.add(44).cast()), "source");
            assert_eq!(FindClose(result), TRUE);
            assert_eq!((buf[0], buf[593]), (0xcc, 0xcc));
            assert_eq!(
                CreateHardLinkTransactedW(other.as_ptr(), wide.as_ptr(), null_mut(), null_mut()),
                TRUE
            );
            assert_eq!(
                MoveFileTransactedW(
                    wide.as_ptr(),
                    dst.as_ptr(),
                    null(),
                    null_mut(),
                    0,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(DeleteFileTransactedW(dst.as_ptr(), null_mut()), TRUE);
            assert_eq!(DeleteFileTransactedW(other.as_ptr(), null_mut()), TRUE);
            assert_eq!(RemoveDirectoryTransactedA(folder.as_ptr(), bad), FALSE);
            assert!(dir.join("folder").is_dir());
            assert_eq!(
                RemoveDirectoryTransactedA(folder.as_ptr(), null_mut()),
                TRUE
            );
            assert_eq!(
                RemoveDirectoryTransactedA(folder.as_ptr(), null_mut()),
                FALSE
            );
            assert_eq!(
                RemoveDirectoryTransactedA(b"\0".as_ptr(), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_PATH_NOT_FOUND);
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
