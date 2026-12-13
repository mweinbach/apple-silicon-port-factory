//! Verified local Kernel32 helpers without Wine spec implementations.
//!
//! Prototype and flag split follow ReactOS `dll/win32/kernel32/client/file/copy.c`
//! (`PrivCopyFileExW`, `BASEP_COPY_*`) and `winbase.h` (`COPY_FILE_*`).

use super::{file, guest};
use crate::types::{err, BOOL, LPCWSTR, LPVOID};
use std::ffi::c_void;

// Public COPY_FILE_* flags handled by `CopyFileExW` (including the two public
// flags that `CopyFileExW` itself rejects with ERROR_NOT_SUPPORTED).
const PUBLIC_COPY_FLAGS: u32 = 0x0000_0001 // COPY_FILE_FAIL_IF_EXISTS
    | 0x0000_0002 // COPY_FILE_RESTARTABLE
    | 0x0000_0004 // COPY_FILE_OPEN_SOURCE_FOR_WRITE
    | 0x0000_0008 // COPY_FILE_ALLOW_DECRYPTED_DESTINATION
    | 0x0000_0800 // COPY_FILE_COPY_SYMLINK
    | 0x0000_1000; // COPY_FILE_NO_BUFFERING

// Private BASEP_COPY_* flags recognized by Windows/ReactOS PrivCopyFileExW
// (`METADATA`, `SACL`, `OWNER_AND_GROUP`, `DIRECTORY`, `BACKUP_SEMANTICS`,
// `REPLACE`, `SKIP_DACL`). None of these NTFS/privilege extensions are
// emulated silently; reject them explicitly with ERROR_NOT_SUPPORTED.
const UNSUPPORTED_BASEP_COPY_FLAGS: u32 = 0x0000_07f0;

pub unsafe extern "win64" fn PrivCopyFileExW(
    src: LPCWSTR,
    dst: LPCWSTR,
    progress_routine: *const c_void,
    data: LPVOID,
    cancel: *mut BOOL,
    copy_flags: u32,
) -> BOOL {
    if copy_flags & !(PUBLIC_COPY_FLAGS | UNSUPPORTED_BASEP_COPY_FLAGS) != 0 {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if copy_flags & UNSUPPORTED_BASEP_COPY_FLAGS != 0 {
        log::warn!("PrivCopyFileExW: unsupported private copy flags ({copy_flags:#x})");
        return guest::fail(err::ERROR_NOT_SUPPORTED);
    }
    if src.is_null() || dst.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut src_units = match guest::wide(src, 32768) {
        Ok(units) => units,
        Err(code) => return guest::fail(code),
    };
    let mut dst_units = match guest::wide(dst, 32768) {
        Ok(units) => units,
        Err(code) => return guest::fail(code),
    };
    src_units.push(0);
    dst_units.push(0);
    file::CopyFileExW(
        src_units.as_ptr(),
        dst_units.as_ptr(),
        progress_routine,
        data,
        cancel,
        copy_flags,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::teb;
    use crate::types::{FALSE, TRUE};
    use std::ptr::{null, null_mut};

    fn write_unaligned_wide(buf: &mut [u8], offset: usize, text: &str) -> LPCWSTR {
        let units = to_wide_z(text);
        for (i, unit) in units.into_iter().enumerate() {
            let pos = offset + i * 2;
            buf[pos..pos + 2].copy_from_slice(&unit.to_le_bytes());
        }
        buf.as_ptr().wrapping_add(offset).cast()
    }

    #[test]
    fn priv_copy_file_copies_unaligned_paths_and_rejects_unsupported_flags() {
        let dir = std::env::temp_dir().join(format!(
            "port-priv-copy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\priv-copy", &dir);
        let source = dir.join("src.bin");
        let target = dir.join("dst.bin");
        std::fs::write(&source, b"verified local payload").unwrap();

        let mut raw_src = [0xccu8; 128];
        let mut raw_dst = [0xddu8; 128];
        let src = write_unaligned_wide(&mut raw_src, 1, r"Q:\priv-copy\src.bin");
        let dst = write_unaligned_wide(&mut raw_dst, 1, r"Q:\priv-copy\dst.bin");

        unsafe {
            assert_eq!(
                PrivCopyFileExW(null(), dst, null(), null_mut(), null_mut(), 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                PrivCopyFileExW(usize::MAX as LPCWSTR, dst, null(), null_mut(), null_mut(), 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(
                PrivCopyFileExW(src, dst, null(), null_mut(), null_mut(), 0x0000_0020),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(!target.exists());

            assert_eq!(
                PrivCopyFileExW(src, dst, null(), null_mut(), null_mut(), 0x0010_0000),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(!target.exists());

            let mut cancel = TRUE;
            assert_eq!(
                PrivCopyFileExW(src, dst, null(), null_mut(), &mut cancel, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), 1235); // ERROR_REQUEST_ABORTED
            assert!(!target.exists());

            cancel = FALSE;
            assert_eq!(
                PrivCopyFileExW(src, dst, null(), null_mut(), &mut cancel, 1),
                TRUE
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"verified local payload");

            assert_eq!(
                PrivCopyFileExW(src, dst, null(), null_mut(), &mut cancel, 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_EXISTS);
        }

        std::fs::remove_dir_all(dir).unwrap();
    }
}
