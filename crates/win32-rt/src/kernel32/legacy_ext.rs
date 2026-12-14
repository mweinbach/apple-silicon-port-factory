//! Additional verified local `kernel32.dll` helpers (`ValidateLocale`,
//! `QueryNumberOfEventLogRecords`, `QueryOldestEventLogRecord`,
//! `CloseSystemHandle`, `PrivMoveFileIdentityW`).
//!
//! Prototypes follow Windows NT `kernel32`, ReactOS `kernel32.spec`,
//! `dll/win32/kernel32/client/file/move.c` & `dll/win32/kernel32/include/kernel32.h`,
//! and Wine 12.0-rc2 `dlls/advapi32/eventlog.c`.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::file::move_identity;

use crate::advapi32::{GetNumberOfEventLogRecords, GetOldestEventLogRecord};
use crate::kernel32::{string, threads};
use crate::types::{BOOL, HANDLE, LPCWSTR};

const LCID_INSTALLED: u32 = 0x0000_0001;

pub unsafe extern "win64" fn ValidateLocale(lcid: u32) -> BOOL {
    string::IsValidLocale(lcid, LCID_INSTALLED)
}

pub unsafe extern "win64" fn QueryNumberOfEventLogRecords(
    handle: HANDLE,
    number_of_records: *mut u32,
) -> BOOL {
    GetNumberOfEventLogRecords(handle, number_of_records)
}

pub unsafe extern "win64" fn QueryOldestEventLogRecord(
    handle: HANDLE,
    oldest_record: *mut u32,
) -> BOOL {
    GetOldestEventLogRecord(handle, oldest_record)
}

pub unsafe extern "win64" fn CloseSystemHandle(handle: HANDLE) -> BOOL {
    threads::CloseHandle(handle)
}

/// Transfer file creation-time identity metadata between two distinct existing
/// regular guest VFS files without replacing destination contents, for the
/// non-trackable subset (`PRIV_ALLOW_NON_TRACKABLE` = `0x2`, optional
/// `PRIV_DELETE_ON_SUCCESS` = `0x1`). Rejects tracking-required flags (`0`/`1`),
/// unknown flags, and unsafe/non-regular targets without mutation.
pub unsafe extern "win64" fn PrivMoveFileIdentityW(
    old_file_name: LPCWSTR,
    new_file_name: LPCWSTR,
    flags: u32,
) -> BOOL {
    move_identity::move_file_identity(old_file_name, new_file_name, flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::teb;
    use crate::types::{err, FALSE, TRUE};
    use std::ptr::{null, null_mut};

    #[test]
    fn legacy_kernel32_helpers_validate_locales_handles_and_file_moves() {
        unsafe {
            let _: unsafe extern "win64" fn(u32) -> BOOL = ValidateLocale;
            let _: unsafe extern "win64" fn(HANDLE, *mut u32) -> BOOL =
                QueryNumberOfEventLogRecords;
            let _: unsafe extern "win64" fn(HANDLE, *mut u32) -> BOOL = QueryOldestEventLogRecord;
            let _: unsafe extern "win64" fn(HANDLE) -> BOOL = CloseSystemHandle;
            let _: unsafe extern "win64" fn(LPCWSTR, LPCWSTR, u32) -> BOOL = PrivMoveFileIdentityW;

            assert_eq!(ValidateLocale(0x0409), TRUE);
            assert_eq!(ValidateLocale(0xFFFF_FFFF), FALSE);

            let mut out = 0u32;
            assert_eq!(QueryNumberOfEventLogRecords(null_mut(), &mut out), FALSE);
            assert_eq!(QueryOldestEventLogRecord(null_mut(), &mut out), FALSE);

            let ev = crate::kernel32::threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!ev.is_null());
            assert_eq!(CloseSystemHandle(ev), TRUE);
            assert_eq!(CloseSystemHandle(ev), FALSE);

            let mount = crate::path::tests::temp_mount(r"Q:\priv-move-smoke");
            let p1 = mount.root.join("src.bin");
            let p2 = mount.root.join("dst.bin");
            std::fs::write(&p1, b"alpha").unwrap();
            std::fs::write(&p2, b"bravo-kept").unwrap();
            let w1 = to_wide_z(r"Q:\priv-move-smoke\src.bin");
            let w2 = to_wide_z(r"Q:\priv-move-smoke\dst.bin");

            // Unknown and tracking-required flags fail without mutating files.
            assert_eq!(PrivMoveFileIdentityW(w1.as_ptr(), w2.as_ptr(), 0x100), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(PrivMoveFileIdentityW(w1.as_ptr(), w2.as_ptr(), 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(PrivMoveFileIdentityW(w1.as_ptr(), w2.as_ptr(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);

            #[cfg(target_vendor = "apple")]
            {
                assert_eq!(PrivMoveFileIdentityW(w1.as_ptr(), w2.as_ptr(), 2), TRUE);
                assert_eq!(std::fs::read(&p1).unwrap(), b"alpha");
                assert_eq!(std::fs::read(&p2).unwrap(), b"bravo-kept");
            }
        }
    }
}
