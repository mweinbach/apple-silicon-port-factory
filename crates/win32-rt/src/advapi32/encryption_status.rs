//! Read-only EFS status for guest drive paths. No key, policy or file changes.
//!
//! Status and flag values come from Wine 12.0-rc2 include/{winbase,winnt}.h
//! and Microsoft Learn, FileEncryptionStatusW and GetVolumeInformationW.
//! Existing Win32 attribute and volume queries provide the guest facts.

use super::{acl, err};
use crate::kernel32::file::{
    GetFileAttributesW, GetVolumeInformationW, GetVolumePathNameW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
    INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
use crate::types::err::{
    ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND,
};
use crate::types::{BOOL, FALSE, LPCSTR, LPCWSTR, TRUE};
use crate::{path, strings, teb};
use std::ptr::null_mut;

const FILE_SUPPORTS_ENCRYPTION: u32 = 0x0002_0000;
const FILE_ATTRIBUTE_ENCRYPTED: u32 = 0x4000;
const FILE_IS_ENCRYPTED: u32 = 1;
const FILE_SYSTEM_ATTR: u32 = 2;
const FILE_ROOT_DIR: u32 = 3;
const FILE_SYSTEM_DIR: u32 = 4;
const FILE_UNKNOWN: u32 = 5;
const FILE_SYSTEM_NOT_SUPPORT: u32 = 6;
const FILE_READ_ONLY: u32 = 8;

fn classify(name: &str, root: &str, attrs: u32, volume: u32) -> u32 {
    let dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
    if attrs & FILE_ATTRIBUTE_ENCRYPTED != 0 {
        FILE_IS_ENCRYPTED
    } else if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        // GetFileAttributes queries the link, not the target.
        FILE_UNKNOWN
    } else if dir && name.eq_ignore_ascii_case(root) {
        FILE_ROOT_DIR
    } else if dir
        && (attrs & FILE_ATTRIBUTE_SYSTEM != 0
            || name.eq_ignore_ascii_case(WINDOWS_DIR)
            || name.eq_ignore_ascii_case(SYSTEM_DIR))
    {
        FILE_SYSTEM_DIR
    } else if attrs & FILE_ATTRIBUTE_SYSTEM != 0 {
        FILE_SYSTEM_ATTR
    } else if !dir && attrs & FILE_ATTRIBUTE_READONLY != 0 {
        FILE_READ_ONLY
    } else if volume & FILE_SUPPORTS_ENCRYPTION == 0 {
        FILE_SYSTEM_NOT_SUPPORT
    } else {
        // The runtime has no EFS policy backend. Even on a future volume
        // advertising support we cannot assert eligibility for this file.
        FILE_UNKNOWN
    }
}

pub(super) unsafe fn status(win: &str) -> Result<u32, u32> {
    if win.is_empty() {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    if path::is_unc_path(win)
        || path::is_volume_guid_path(win)
        || win.replace('/', "\\").starts_with(r"\\.\")
    {
        log::warn!("FileEncryptionStatus: unsupported network, volume GUID or device path");
        return Err(ERROR_NOT_SUPPORTED);
    }
    let absolute = path::absolute(win);
    let name = strings::to_wide_z(&absolute);
    let attributes = GetFileAttributesW(name.as_ptr());
    if attributes == INVALID_FILE_ATTRIBUTES {
        return Err(teb::last_error());
    }
    let mut root = [0u16; 260];
    if GetVolumePathNameW(name.as_ptr(), root.as_mut_ptr(), root.len() as u32) == FALSE {
        return Err(teb::last_error());
    }
    let mut flags = 0;
    if GetVolumeInformationW(
        root.as_ptr(),
        null_mut(),
        0,
        null_mut(),
        null_mut(),
        &mut flags,
        null_mut(),
        0,
    ) == FALSE
    {
        return Err(teb::last_error());
    }
    Ok(classify(
        &absolute,
        &strings::from_wide(root.as_ptr()),
        attributes,
        flags,
    ))
}

unsafe fn publish(out: *mut u32, value: Result<u32, u32>) -> BOOL {
    match value {
        Ok(state) => {
            out.write_unaligned(state);
            TRUE
        }
        Err(e) => err(e, FALSE),
    }
}

unsafe fn query(name: *const u8, ansi: bool, out: *mut u32) -> BOOL {
    if name.is_null() || out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if inaccessible(out as usize, 4, true).is_some() || !acl::readable_name(name, ansi) {
        return err(ERROR_NOACCESS, FALSE);
    }
    let text = if ansi {
        strings::from_ansi(name)
    } else {
        strings::from_wide(name.cast())
    };
    publish(out, status(&text))
}

pub unsafe extern "win64" fn FileEncryptionStatusA(name: LPCSTR, out: *mut u32) -> BOOL {
    query(name, true, out)
}

pub unsafe extern "win64" fn FileEncryptionStatusW(name: LPCWSTR, out: *mut u32) -> BOOL {
    query(name.cast(), false, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND};
    use std::ptr::null;

    #[test]
    fn status_uses_file_metadata_and_never_assumes_efs_eligibility() {
        let a: unsafe extern "win64" fn(LPCSTR, *mut u32) -> BOOL = FileEncryptionStatusA;
        let w: unsafe extern "win64" fn(LPCWSTR, *mut u32) -> BOOL = FileEncryptionStatusW;
        assert_eq!(
            crate::lookup("advapi32.dll", "FileEncryptionStatusA"),
            Some(a as *const ())
        );
        assert_eq!(
            crate::lookup("advapi32.dll", "FileEncryptionStatusW"),
            Some(w as *const ())
        );
        let check = |attrs, volume| classify(r"Q:\file", r"Q:\", attrs, volume);
        assert_eq!(check(0, 0), FILE_SYSTEM_NOT_SUPPORT);
        assert_eq!(check(0, FILE_SUPPORTS_ENCRYPTION), FILE_UNKNOWN);
        assert_eq!(
            check(FILE_ATTRIBUTE_ENCRYPTED, FILE_SUPPORTS_ENCRYPTION),
            FILE_IS_ENCRYPTED
        );
        assert_eq!(check(FILE_ATTRIBUTE_READONLY, 0), FILE_READ_ONLY);
        assert_eq!(check(FILE_ATTRIBUTE_SYSTEM, 0), FILE_SYSTEM_ATTR);
        assert_eq!(check(FILE_ATTRIBUTE_REPARSE_POINT, 0), FILE_UNKNOWN);
        assert_eq!(
            check(FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_READONLY, 0),
            FILE_SYSTEM_NOT_SUPPORT
        );
        assert_eq!(
            classify(SYSTEM_DIR, r"C:\", FILE_ATTRIBUTE_DIRECTORY, 0),
            FILE_SYSTEM_DIR
        );
    }

    #[test]
    fn guest_drive_root_and_files_report_status_without_changing_a_file() {
        // Use the test executable's directory as a read-only metadata fixture.
        let executable = std::env::current_exe().unwrap();
        let _mount =
            crate::path::tests::scoped_mount_for_test(r"Q:\", executable.parent().unwrap());
        let mut red = [0xa7u8; 6];
        unsafe {
            let dst = red.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(FileEncryptionStatusA(c"Q:\\".as_ptr().cast(), dst), TRUE);
            assert_eq!(dst.read_unaligned(), FILE_ROOT_DIR);
            let leaf = executable.file_name().unwrap().to_string_lossy();
            let name = strings::to_wide_z(&format!(r"Q:\{leaf}"));
            let attrs = GetFileAttributesW(name.as_ptr());
            assert_ne!(attrs, INVALID_FILE_ATTRIBUTES);
            let mut odd = vec![0xf0];
            odd.extend(name.into_iter().flat_map(u16::to_le_bytes));
            assert_eq!(FileEncryptionStatusW(odd.as_ptr().add(1).cast(), dst), TRUE);
            assert_eq!(
                dst.read_unaligned(),
                if attrs & FILE_ATTRIBUTE_READONLY == 0 {
                    FILE_SYSTEM_NOT_SUPPORT
                } else {
                    FILE_READ_ONLY
                }
            );
            assert_eq!((red[0], red[5]), (0xa7, 0xa7));
            let original = red;
            let missing = strings::to_wide_z(r"Q:\missing-efs-status-test.invalid");
            assert_eq!(FileEncryptionStatusW(missing.as_ptr(), dst), FALSE);
            assert_eq!(teb::last_error(), ERROR_FILE_NOT_FOUND);
            assert_eq!(
                FileEncryptionStatusA(c"\\\\offline\\share\\name".as_ptr().cast(), dst),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(FileEncryptionStatusA(null(), dst), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(FileEncryptionStatusW(missing.as_ptr(), null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(publish(dst, Err(ERROR_ACCESS_DENIED)), FALSE);
            assert_eq!(teb::last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(red, original);
        }
    }
}
