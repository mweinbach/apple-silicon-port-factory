//! File validity and signature metadata. Win32 prototypes from Wine
//! 12.0-rc2 dlls/kernelbase/{file,security}.c and the Windows SDK. A
//! regular file write is never a substitute for a valid-data operation.
//! No signing level is cached without a code-integrity provider.
use super::{get_file, FileKind, FILE_WRITE_DATA, GENERIC_ALL, GENERIC_WRITE};
use crate::kernel32::guest;
use crate::types::{err, BOOL, HANDLE};

pub unsafe extern "win64" fn SetFileValidData(handle: HANDLE, length: i64) -> BOOL {
    let Some(file) = get_file(handle) else {
        return guest::fail(err::ERROR_INVALID_HANDLE);
    };
    if file.kind != FileKind::Disk || length <= 0 {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if file.access & (GENERIC_WRITE | FILE_WRITE_DATA | GENERIC_ALL) == 0
        || file.is_protected_native()
    {
        return guest::fail(err::ERROR_ACCESS_DENIED);
    }
    if let Err(e) = guest::require_privilege(28) {
        return guest::fail(e);
    }
    let current = match file.file().metadata() {
        Ok(m) => m.len(),
        Err(e) => return guest::fail(super::io_err(&e)),
    };
    if length as u64 > current {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    // F_PREALLOCATE can reserve storage but cannot advance a separate
    // NTFS valid-data length. Do not expose uninitialized host bytes.
    guest::fail(err::ERROR_NOT_SUPPORTED)
}

fn disk_file(handle: HANDLE) -> bool {
    get_file(handle).is_some_and(|file| file.kind == FileKind::Disk)
}

pub unsafe extern "win64" fn SetCachedSigningLevel(
    sources: *const HANDLE,
    count: u32,
    flags: u32,
    target: HANDLE,
) -> BOOL {
    if count == 0 || sources.is_null() || flags & !5 != 0 {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if !target.is_null() && !disk_file(target) {
        return guest::fail(err::ERROR_INVALID_HANDLE);
    }
    for i in 0..count as usize {
        let bytes = match guest::read::<8>(sources.wrapping_add(i).cast()) {
            Ok(b) => b,
            Err(e) => return guest::fail(e),
        };
        if !disk_file(usize::from_le_bytes(bytes) as HANDLE) {
            return guest::fail(err::ERROR_INVALID_HANDLE);
        }
    }
    guest::fail(err::ERROR_NOT_SUPPORTED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn signing_does_not_accept_invalid_sources_and_invalid_data_handles() {
        unsafe {
            let h = null_mut();
            assert_eq!(SetCachedSigningLevel(&h, 1, 0x80, h), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetCachedSigningLevel(&h, 1, 5, h), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SetFileValidData(h, 1), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }
}
