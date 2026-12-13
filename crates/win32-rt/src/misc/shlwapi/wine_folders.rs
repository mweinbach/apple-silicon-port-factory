//! System folder attributes adapted from Wine 12.0-rc2 dlls/shlwapi/path.c.
//! Copyright 1999, 2000 Juergen Schmied and 2001, 2002 Jon Griffiths.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::file;
use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
use crate::misc::shell32::{checked_host, checked_units};
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::types::*;
use std::ptr::null_mut;

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const MAX_PATH: usize = 260;
const ERROR_FILENAME_EXCED_RANGE: DWORD = 206;
const ERROR_DIRECTORY: DWORD = 267;
const SYSTEM: DWORD = file::FILE_ATTRIBUTE_SYSTEM;
const CLEAR: DWORD = SYSTEM | file::FILE_ATTRIBUTE_HIDDEN;

unsafe fn system_marker(root: HANDLE) -> DWORD {
    // Wine tests the status of a value-existence query. A nonzero status
    // selects FILE_ATTRIBUTE_SYSTEM. A successful query selects READONLY.
    let status = crate::misc::shcore::SHGetValueA(
        root,
        b"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\0".as_ptr(),
        b"UseSystemForSystemFolders\0".as_ptr(),
        null_mut(),
        null_mut(),
        null_mut(),
    );
    if status == 0 {
        file::FILE_ATTRIBUTE_READONLY
    } else {
        SYSTEM
    }
}

unsafe fn wide_name(path: LPCWSTR) -> Result<String, u32> {
    let name = checked_units(path, MAX_PATH)?;
    if name.len() == MAX_PATH {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    String::from_utf16(&name).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
}

unsafe fn ansi_name(path: LPCSTR) -> Result<String, u32> {
    let name = checked_units(path, MAX_PATH)?;
    if name.len() == MAX_PATH {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    String::from_utf8(name).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
}

fn failed(error: DWORD) -> BOOL {
    set_last_error(error);
    FALSE
}

unsafe fn change_folder(name: Result<String, DWORD>, make: bool) -> BOOL {
    let name = match name {
        Ok(name) if !name.is_empty() => name,
        Ok(_) => return failed(err::ERROR_INVALID_PARAMETER),
        Err(code) => return failed(code),
    };
    let absolute = crate::path::absolute(&name);
    // A request can already have the desired marker. Validate the directory
    // chain even in that case, before probing an entry beyond a symlink.
    if let Err(code) = checked_host(&absolute, false) {
        return failed(code);
    }
    let path = to_wide_z(&absolute);
    let attributes = file::GetFileAttributesW(path.as_ptr());
    if attributes == file::INVALID_FILE_ATTRIBUTES {
        return FALSE;
    }
    // Kernel32 reads the reparse entry itself, but its attribute setter
    // operates on the resolved file. Refuse to mark the target by accident.
    if attributes & file::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return failed(err::ERROR_ACCESS_DENIED);
    }
    if attributes & file::FILE_ATTRIBUTE_DIRECTORY == 0 {
        return failed(ERROR_DIRECTORY);
    }
    // The shell treats the Windows and system directories as intrinsic
    // system folders and leaves their attributes alone on a make request.
    if make
        && (absolute.eq_ignore_ascii_case(SYSTEM_DIR) || absolute.eq_ignore_ascii_case(WINDOWS_DIR))
    {
        return TRUE;
    }
    let wanted = if make {
        (attributes & !(CLEAR | file::FILE_ATTRIBUTE_READONLY)) | system_marker(HKLM)
    } else {
        // Wine only clears HIDDEN and SYSTEM here. Do not grant write access
        // to an otherwise read-only directory.
        attributes & !CLEAR
    };
    if wanted == attributes {
        return TRUE;
    }
    if let Err(code) = checked_host(&absolute, true) {
        return failed(code);
    }
    if file::SetFileAttributesW(path.as_ptr(), wanted) == FALSE {
        return FALSE;
    }
    // A provider may only implement a subset of Win32 attributes.
    let actual = file::GetFileAttributesW(path.as_ptr());
    if actual == file::INVALID_FILE_ATTRIBUTES {
        return FALSE;
    }
    if (actual ^ wanted) & (CLEAR | file::FILE_ATTRIBUTE_READONLY | file::FILE_ATTRIBUTE_DIRECTORY)
        != 0
    {
        return failed(err::ERROR_NOT_SUPPORTED);
    }
    TRUE
}

pub unsafe extern "win64" fn PathMakeSystemFolderA(path: LPCSTR) -> BOOL {
    change_folder(ansi_name(path), true)
}

pub unsafe extern "win64" fn PathMakeSystemFolderW(path: LPCWSTR) -> BOOL {
    change_folder(wide_name(path), true)
}

pub unsafe extern "win64" fn PathUnmakeSystemFolderA(path: LPCSTR) -> BOOL {
    change_folder(ansi_name(path), false)
}

pub unsafe extern "win64" fn PathUnmakeSystemFolderW(path: LPCWSTR) -> BOOL {
    change_folder(wide_name(path), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shlwapi::PathIsSystemFolderW;
    use crate::teb::last_error;
    use std::fs;
    use std::ptr::null;

    #[test]
    fn folder_attribute_exports_and_bounds() {
        let make: unsafe extern "win64" fn(LPCWSTR) -> BOOL = PathMakeSystemFolderW;
        for (name, ptr) in [
            ("PathMakeSystemFolderA", PathMakeSystemFolderA as *const ()),
            ("PathMakeSystemFolderW", make as *const ()),
            (
                "PathUnmakeSystemFolderA",
                PathUnmakeSystemFolderA as *const (),
            ),
            (
                "PathUnmakeSystemFolderW",
                PathUnmakeSystemFolderW as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("shlwapi.dll", name), Some(ptr), "{name}");
        }
        unsafe {
            assert_eq!(PathMakeSystemFolderA(null()), FALSE);
            assert_eq!(PathUnmakeSystemFolderW(null()), FALSE);
            assert_eq!(PathMakeSystemFolderW([0u16].as_ptr()), FALSE);
            assert_eq!(PathUnmakeSystemFolderA([b'x'; MAX_PATH].as_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_FILENAME_EXCED_RANGE);
            assert_eq!(PathUnmakeSystemFolderA(usize::MAX as LPCSTR), FALSE);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(PathMakeSystemFolderW([0xd800, 0].as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
        }
    }

    #[test]
    fn system_folder_marker_follows_value_presence_in_the_guest_registry() {
        use crate::advapi32 as reg;
        const HKU: HANDLE = 0x8000_0003usize as HANDLE;
        // A private subtree lets both lookup branches run without replacing
        // HKLM or modifying an existing guest setting.
        struct Key(HANDLE, Vec<u16>);
        impl Drop for Key {
            fn drop(&mut self) {
                unsafe {
                    reg::RegCloseKey(self.0);
                    reg::RegDeleteTreeW(HKU, self.1.as_ptr());
                }
            }
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = to_wide_z(&format!("SystemFolderMarker_{nonce}"));
        unsafe {
            let mut handle = null_mut();
            let mut disposition = 0;
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKU,
                    name.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xf003f,
                    null_mut(),
                    &mut handle,
                    &mut disposition
                ),
                0
            );
            assert_eq!(disposition, 1);
            let key = Key(handle, name);
            let explorer = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion\Explorer");
            let setting = to_wide_z("UseSystemForSystemFolders");
            assert_eq!(system_marker(key.0), SYSTEM);
            for data in [0u32, 1] {
                assert_eq!(
                    reg::RegSetKeyValueW(
                        key.0,
                        explorer.as_ptr(),
                        setting.as_ptr(),
                        4,
                        (&data as *const u32).cast(),
                        4
                    ),
                    0
                );
                assert_eq!(system_marker(key.0), file::FILE_ATTRIBUTE_READONLY);
            }
        }
    }

    #[test]
    fn virtual_folder_flags_round_trip_through_kernel32_and_shlwapi() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("pf_system_folders_{}_{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\SystemFolders", &root);
        fs::create_dir(root.join("folder")).unwrap();
        fs::create_dir(root.join("folder/child")).unwrap();
        std::os::unix::fs::symlink(root.join("folder"), root.join("alias")).unwrap();
        fs::write(root.join("file"), b"").unwrap();
        let mut raw = [0xabu8; MAX_PATH * 2 + 2];
        let ansi = b"Q:\\SystemFolders\\folder\0";
        let file_path = to_wide_z(r"Q:\SystemFolders\file");
        unsafe {
            let path = raw.as_mut_ptr().add(1).cast::<u16>();
            crate::strings::write_wide_buf(r"Q:\SystemFolders\folder", path, MAX_PATH);
            assert_eq!(PathMakeSystemFolderW(file_path.as_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_DIRECTORY);
            assert_eq!(PathUnmakeSystemFolderW(file_path.as_ptr()), FALSE);
            assert_eq!(
                PathMakeSystemFolderA(b"Q:\\SystemFolders\\missing\0".as_ptr()),
                FALSE
            );
            let before = file::GetFileAttributesW(path);
            let child = to_wide_z(r"Q:\SystemFolders\folder\child");
            let child_before = file::GetFileAttributesW(child.as_ptr());
            for name in [r"Q:\SystemFolders\alias", r"Q:\SystemFolders\alias\child"] {
                let alias = to_wide_z(name);
                assert_eq!(PathMakeSystemFolderW(alias.as_ptr()), FALSE);
                assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
                assert_eq!(PathUnmakeSystemFolderW(alias.as_ptr()), FALSE);
                assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
            }
            assert_eq!(file::GetFileAttributesW(path), before);
            assert_eq!(file::GetFileAttributesW(child.as_ptr()), child_before);
            assert_eq!(file::SetFileAttributesW(path, before | CLEAR), TRUE);
            assert_eq!(file::GetFileAttributesW(path) & CLEAR, CLEAR);
            assert_eq!(PathUnmakeSystemFolderA(ansi.as_ptr()), TRUE);
            assert_eq!(file::GetFileAttributesW(path), before);
            assert_eq!(PathIsSystemFolderW(path, 0), FALSE);
            let marker = system_marker(HKLM);
            assert_eq!(PathMakeSystemFolderW(path), TRUE);
            assert_eq!(PathMakeSystemFolderA(ansi.as_ptr()), TRUE);
            assert_eq!(file::GetFileAttributesW(path), before | marker);
            assert_eq!(PathIsSystemFolderW(path, 0), TRUE);
            assert_eq!(PathUnmakeSystemFolderW(path), TRUE);
            assert_eq!(file::GetFileAttributesW(path), before | (marker & !CLEAR));
            if marker == file::FILE_ATTRIBUTE_READONLY {
                assert_eq!(file::SetFileAttributesW(path, before), TRUE);
            }
            let _protect = crate::path::tests::snapshot_protected_native_for_test();
            crate::path::protect_native_subtree(&root);
            assert_eq!(PathMakeSystemFolderW(path), FALSE);
            assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(file::GetFileAttributesW(path), before);
            assert_eq!((raw[0], raw[raw.len() - 1]), (0xab, 0xab));
        }
        fs::remove_dir_all(root).unwrap();
    }
}
