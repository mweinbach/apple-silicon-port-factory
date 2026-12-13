//! Noninteractive queue error policy. Adapted from Wine 12.0-rc2
//! dlls/setupapi/queue.c, copyright 2002 Alexandre Julliard for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::inf::media::architecture;
use super::*;

const DPROMPT_CANCEL: u32 = 1;
const DPROMPT_SKIPFILE: u32 = 2;
const IDF_NOSKIP: u32 = 2;
const IDF_WARNIFSKIP: u32 = 0x800;

// The runtime cannot ask a user to browse to a different source or confirm
// a risky skip. A simple notification takes Wine's noninteractive skip path.
// No replacement directory or required size is reported on skip/cancel.
fn report<T: Unit>(operation: &str, names: &[*const T], error: u32, style: u32) -> u32 {
    if names
        .iter()
        .any(|&ptr| T::input(ptr).is_none_or(|s| s.is_empty()))
    {
        set_err(ERROR_INVALID_PARAMETER);
        return DPROMPT_CANCEL;
    }
    if style & !0x8000_3f0f != 0 {
        set_err(err::ERROR_INVALID_FLAGS);
        return DPROMPT_CANCEL;
    }
    log::warn!("SetupAPI {operation} notification, Win32 error {error}, style {style:#x}");
    set_err(error);
    if style & (IDF_NOSKIP | IDF_WARNIFSKIP) != 0 {
        DPROMPT_CANCEL
    } else {
        DPROMPT_SKIPFILE
    }
}
unsafe fn alternate<T: Unit>(q: HANDLE, platform: *const u8, catalog: *const T) -> Result<(), u32> {
    check_building(q)?;
    let arch = architecture(platform)?;
    if !catalog.is_null() {
        let _ = required(catalog)?;
        // Queue signing policy cannot be substituted by merely adding a CTL.
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    update_queue(q, |queue| queue.architecture = arch)
}

macro_rules! notifications {
    ($copy:ident,$delete:ident,$rename:ident,$alternate:ident,$unit:ty) => {
        pub unsafe extern "win64" fn $copy(
            _parent: HWND,
            _title: *const $unit,
            _disk: *const $unit,
            directory: *const $unit,
            source: *const $unit,
            _target: *const $unit,
            error: u32,
            style: u32,
            _out: *mut $unit,
            _size: u32,
            _needed: *mut u32,
        ) -> u32 {
            report("copy", &[directory, source], error, style)
        }
        pub unsafe extern "win64" fn $delete(
            _parent: HWND,
            _title: *const $unit,
            target: *const $unit,
            error: u32,
            style: u32,
        ) -> u32 {
            report("delete", &[target], error, style)
        }
        pub unsafe extern "win64" fn $rename(
            _parent: HWND,
            _title: *const $unit,
            source: *const $unit,
            target: *const $unit,
            error: u32,
            style: u32,
        ) -> u32 {
            report("rename", &[source, target], error, style)
        }
        pub unsafe extern "win64" fn $alternate(
            q: HANDLE,
            platform: *const u8,
            catalog: *const $unit,
        ) -> BOOL {
            result(alternate(q, platform, catalog))
        }
    };
}
notifications!(
    SetupCopyErrorA,
    SetupDeleteErrorA,
    SetupRenameErrorA,
    SetupSetFileQueueAlternatePlatformA,
    u8
);
notifications!(
    SetupCopyErrorW,
    SetupDeleteErrorW,
    SetupRenameErrorW,
    SetupSetFileQueueAlternatePlatformW,
    u16
);

pub unsafe extern "win64" fn SetupPromptReboot(q: HANDLE, _owner: HWND, scan: BOOL) -> i32 {
    let status = if q.is_null() {
        // Without a queue, the caller asks for an unconditional reboot dialog.
        Err(if scan != FALSE {
            ERROR_INVALID_PARAMETER
        } else {
            err::ERROR_NOT_SUPPORTED
        })
    } else {
        with_queue(q, |queue| match queue.state {
            QueueState::Processing => Err(ERROR_FILEQUEUE_LOCKED),
            QueueState::Building => Err(ERROR_INVALID_PARAMETER),
            // At present a committed queue contains only operations completed
            // synchronously or explicitly skipped. No delayed moves are queued.
            QueueState::Finished => Ok(0),
        })
        .and_then(|state| state)
    };
    status.unwrap_or_else(|e| {
        set_err(e);
        -1
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::setupapi::{
        file_sections::tests::TestMount, SetupCloseInfFile, SetupOpenInfFileW,
    };
    use crate::strings::to_wide_z;
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};

    #[test]
    fn alternate_queue_snapshots_architecture_and_reports_uncommitted_scans() {
        let mut mount = TestMount::new();
        let ini=b"[Version]\nSignature=\"$Windows NT$\"\n[DestinationDirs]\nDefaultDestDir=10\n[SourceDisksFiles.x86]\nfile=1,alt\n[SourceDisksFiles]\nfile=1,base\n";
        let file = to_wide_z(&mount.write("arch.inf", ini));
        unsafe {
            let inf = SetupOpenInfFileW(file.as_ptr(), null(), 2, null_mut());
            assert_ne!(inf, INVALID_HANDLE_VALUE);
            let q = SetupOpenFileQueue();
            let mut data = [0u8; 29];
            data[1] = 28;
            data[5] = 2;
            data[9] = 10;
            assert_eq!(
                SetupSetFileQueueAlternatePlatformW(q, data.as_ptr().add(1), null()),
                TRUE
            );
            let enqueue = || {
                SetupQueueDefaultCopyA(
                    q,
                    inf,
                    b"R:\\\0".as_ptr(),
                    b"file\0".as_ptr(),
                    b"copy\0".as_ptr(),
                    0,
                )
            };
            assert_eq!(enqueue(), TRUE);
            data[1] = 24;
            assert_eq!(
                SetupSetFileQueueAlternatePlatformW(q, data.as_ptr().add(1), null()),
                FALSE
            );
            assert_eq!(SetupSetFileQueueAlternatePlatformA(q, null(), null()), TRUE);
            assert_eq!(enqueue(), TRUE);
            let snapshot = with_queue(q, |q| q.clone()).unwrap();
            assert_eq!(snapshot.copies[0].source, r"R:\alt\file");
            assert_eq!(snapshot.copies[1].source, r"R:\base\file");
            assert_eq!(SetupPromptReboot(q, NULL, TRUE), -1);
            assert_eq!(SetupCloseFileQueue(q), TRUE);
            assert_eq!(SetupPromptReboot(q, NULL, TRUE), -1);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            let q = SetupOpenFileQueue();
            assert_eq!(SetupCommitFileQueueW(NULL, q, 0, NULL), TRUE);
            assert_eq!(SetupPromptReboot(q, NULL, TRUE), 0);
            assert_eq!(SetupCloseFileQueue(q), TRUE);
            SetupCloseInfFile(inf);
        }
    }
}
