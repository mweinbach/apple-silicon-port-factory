//! SetupAPI file queue backup metadata query (`SetupGetBackupInformationA/W`).
//! ABI structures (`SP_BACKUP_QUEUE_PARAMS_V1/V2_A/W`), `SPQ_FLAG_BACKUP_AWARE`,
//! and `ERROR_NO_BACKUP` from Wine 12.0-rc2 include/setupapi.h and Microsoft Learn.
//! Header copyright 2000 James Hatheway and 2007 Juan Lang.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::cfgmgr::accessible;
use super::*;

const MAX_PATH: usize = 260;
const SPQ_FLAG_BACKUP_AWARE: u32 = 0x0000_0001;
const ERROR_NO_BACKUP: u32 = 0xe000_0103;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INVALID_USER_BUFFER: u32 = 1784;

#[repr(C)]
struct BackupParamsV1<T> {
    cb_size: u32,
    full_inf_path: [T; MAX_PATH],
    filename_offset: i32,
}

#[repr(C)]
struct BackupParamsV2<T> {
    cb_size: u32,
    full_inf_path: [T; MAX_PATH],
    filename_offset: i32,
    reinstall_instance: [T; MAX_PATH],
}

const _: () = assert!(std::mem::size_of::<BackupParamsV1<u8>>() == 268);
const _: () = assert!(std::mem::size_of::<BackupParamsV2<u8>>() == 528);
const _: () = assert!(std::mem::size_of::<BackupParamsV1<u16>>() == 528);
const _: () = assert!(std::mem::size_of::<BackupParamsV2<u16>>() == 1048);

unsafe fn get_backup_info<T: Unit>(handle: HANDLE, out: *mut u8) -> Result<(), u32> {
    let v1_size = std::mem::size_of::<BackupParamsV1<T>>();
    let v2_size = std::mem::size_of::<BackupParamsV2<T>>();
    if out.is_null() || !accessible(out as usize, 4, false) {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    let cb_size = out.cast::<u32>().read_unaligned() as usize;
    if cb_size != v1_size && cb_size != v2_size {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    if !accessible(out as usize, cb_size, true) {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    let inf_path = with_queue(handle, |q| {
        if q.flags & SPQ_FLAG_BACKUP_AWARE == 0 {
            return Err(ERROR_NO_BACKUP);
        }
        q.backup_inf.clone().ok_or(ERROR_NO_BACKUP)
    })??;

    let units = T::encode(&inf_path);
    if units.len() >= MAX_PATH {
        return Err(ERROR_BUFFER_OVERFLOW);
    }
    let filename_offset = inf_path
        .rfind(['\\', '/'])
        .map(|byte_idx| T::encode(&inf_path[..=byte_idx]).len())
        .unwrap_or(0) as i32;

    let mut path_buf = [T::default(); MAX_PATH];
    path_buf[..units.len()].copy_from_slice(&units);

    if cb_size == v1_size {
        out.cast::<BackupParamsV1<T>>().write_unaligned(BackupParamsV1 {
            cb_size: v1_size as u32,
            full_inf_path: path_buf,
            filename_offset,
        });
    } else {
        out.cast::<BackupParamsV2<T>>().write_unaligned(BackupParamsV2 {
            cb_size: v2_size as u32,
            full_inf_path: path_buf,
            filename_offset,
            reinstall_instance: [T::default(); MAX_PATH],
        });
    }
    Ok(())
}

pub unsafe extern "win64" fn SetupGetBackupInformationA(handle: HANDLE, params: *mut u8) -> BOOL {
    result(get_backup_info::<u8>(handle, params))
}

pub unsafe extern "win64" fn SetupGetBackupInformationW(handle: HANDLE, params: *mut u8) -> BOOL {
    result(get_backup_info::<u16>(handle, params))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide};
    use crate::teb::last_error;

    #[test]
    fn backup_information_validates_flags_sizes_and_unaligned_buffers() {
        unsafe {
            let q = SetupOpenFileQueue();
            assert_ne!(q, INVALID_HANDLE_VALUE);

            // Null or wrong cbSize fails with ERROR_INVALID_USER_BUFFER.
            assert_eq!(SetupGetBackupInformationA(q, std::ptr::null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_USER_BUFFER);

            let mut bad = [0u8; 64];
            bad.as_mut_ptr().cast::<u32>().write_unaligned(16);
            assert_eq!(SetupGetBackupInformationA(q, bad.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_USER_BUFFER);

            // Without SPQ_FLAG_BACKUP_AWARE -> ERROR_NO_BACKUP.
            let mut raw_a = vec![0u8; 532];
            let p_a = raw_a.as_mut_ptr().add(1);
            p_a.cast::<u32>().write_unaligned(268);
            assert_eq!(SetupGetBackupInformationA(q, p_a), FALSE);
            assert_eq!(last_error(), ERROR_NO_BACKUP);

            // Associate an INF path and enable SPQ_FLAG_BACKUP_AWARE.
            let _ = with_queue(q, |entry| {
                entry.backup_inf = Some(r"C:\Windows\INF\synthetic.inf".to_owned());
            });
            assert_eq!(SetupGetBackupInformationA(q, p_a), FALSE);
            assert_eq!(last_error(), ERROR_NO_BACKUP);

            assert_eq!(
                SetupSetFileQueueFlags(q, SPQ_FLAG_BACKUP_AWARE, SPQ_FLAG_BACKUP_AWARE),
                TRUE
            );
            assert_eq!(SetupGetBackupInformationA(q, p_a), TRUE);
            let got_a = p_a.cast::<BackupParamsV1<u8>>().read_unaligned();
            assert_eq!(got_a.cb_size, 268);
            assert_eq!(from_ansi(got_a.full_inf_path.as_ptr()), r"C:\Windows\INF\synthetic.inf");
            assert_eq!(got_a.filename_offset, 15);

            // V2 wide variant with unaligned buffer.
            let mut raw_w = vec![0xCCu8; 1052];
            let p_w = raw_w.as_mut_ptr().add(1);
            p_w.cast::<u32>().write_unaligned(1048);
            assert_eq!(SetupGetBackupInformationW(q, p_w), TRUE);
            let got_w = p_w.cast::<BackupParamsV2<u16>>().read_unaligned();
            assert_eq!(got_w.cb_size, 1048);
            assert_eq!(from_wide(got_w.full_inf_path.as_ptr()), r"C:\Windows\INF\synthetic.inf");
            assert_eq!(got_w.filename_offset, 15);
            assert_eq!(got_w.reinstall_instance[0], 0);

            assert_eq!(SetupCloseFileQueue(q), TRUE);
            assert_eq!(SetupGetBackupInformationW(q, p_w), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }
}
