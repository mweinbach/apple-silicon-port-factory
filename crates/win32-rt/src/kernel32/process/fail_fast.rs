//! Fail-fast termination, based on Wine 12.0-rc2 dlls/kernelbase/debug.c,
//! Copyright 1999 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The guest runtime has no second-chance debugger or hard-error dialog.
//! A fail-fast record must never enter the ordinary VEH/SEH dispatch path.

use crate::kernel32::guest;
use crate::unwind::{self, Context, ExceptionRecord};

const STATUS_FAIL_FAST_EXCEPTION: u32 = 0xc000_0602;
const GENERATE_ADDRESS: u32 = 1;
const NO_DIALOG: u32 = 2;

unsafe fn reason(record: *mut ExceptionRecord, rip: u64, flags: u32) -> (u32, u64) {
    if flags & NO_DIALOG != 0 || record.is_null() {
        return (STATUS_FAIL_FAST_EXCEPTION, rip);
    }
    let Ok(code) = guest::read::<4>(record.cast()) else {
        return (STATUS_FAIL_FAST_EXCEPTION, rip);
    };
    let address = record
        .cast::<u8>()
        .wrapping_add(std::mem::offset_of!(ExceptionRecord, address));
    let pc = if flags & GENERATE_ADDRESS != 0 {
        if rip != 0 {
            let _ = guest::write(address, &rip.to_le_bytes());
        }
        rip
    } else {
        guest::read::<8>(address)
            .map(u64::from_le_bytes)
            .unwrap_or(rip)
    };
    (u32::from_le_bytes(code), pc)
}

pub unsafe extern "win64" fn RaiseFailFastException(
    record: *mut ExceptionRecord,
    context: *mut Context,
    flags: u32,
) -> ! {
    let mut caller = Context::zeroed();
    let mut rip = 0;
    if flags & NO_DIALOG == 0 {
        if unwind::guest_caller_context(RaiseFailFastException as *const () as usize, &mut caller)
            .is_some()
        {
            rip = caller.rip;
        } else if !context.is_null() {
            let address = context
                .cast::<u8>()
                .wrapping_add(std::mem::offset_of!(Context, rip));
            rip = guest::read::<8>(address)
                .map(u64::from_le_bytes)
                .unwrap_or(0);
        }
    }
    let (code, pc) = reason(record, rip, flags);
    log::error!("RaiseFailFastException: {code:#010x} at guest pc {pc:#x}");
    crate::process::fail_fast_exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_obeys_address_and_dialog_flags_without_accessing_unused_arguments() {
        let mut raw = [0xa5u8; 154];
        raw[1..5].copy_from_slice(&0x81234567u32.to_le_bytes());
        raw[17..25].copy_from_slice(&0x1234u64.to_le_bytes());
        let rec = raw.as_mut_ptr().wrapping_add(1).cast();
        unsafe {
            assert_eq!(reason(rec, 42, 0), (0x81234567, 0x1234));
            assert_eq!(
                reason(rec, 23, GENERATE_ADDRESS | NO_DIALOG),
                (STATUS_FAIL_FAST_EXCEPTION, 23)
            );
            assert_eq!(reason(rec, 24, 0), (0x81234567, 0x1234));
            assert_eq!(reason(rec, 42, GENERATE_ADDRESS), (0x81234567, 42));
            assert_eq!(reason(rec, 24, 0), (0x81234567, 42));
            assert_eq!(
                reason(std::ptr::null_mut(), 42, 0),
                (STATUS_FAIL_FAST_EXCEPTION, 42)
            );
        }
        assert_eq!(
            (raw[0], raw[16], raw[25], raw[153]),
            (0xa5, 0xa5, 0xa5, 0xa5)
        );
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn fail_fast_uses_full_guest_status_and_bypasses_exit_hooks() {
        const CHILD: &str = "WIN32_RT_TEST_FAIL_FAST_CHILD";
        const USER_CODE: u32 = 0x8123_4567;
        if let Ok(mode) = std::env::var(CHILD) {
            assert_eq!(std::env::var("PORT_EXIT_CODE_FD").unwrap(), "1");
            crate::process::init_exit_code_channel();
            crate::process::register_exit_hook(|| std::process::exit(97));
            let mut record = unwind::guest_exception_record(USER_CODE, 0x12340, &[]);
            unsafe {
                RaiseFailFastException(&mut record, std::ptr::null_mut(), mode.parse().unwrap())
            }
        }
        let exe = std::env::current_exe().unwrap();
        let test = format!(
            "{}::fail_fast_uses_full_guest_status_and_bypasses_exit_hooks",
            module_path!().split_once("::").unwrap().1
        );
        for (flags, expected) in [(0, USER_CODE), (NO_DIALOG, STATUS_FAIL_FAST_EXCEPTION)] {
            // Only the test child reaches the non-returning entry. Its own
            // private stdout pipe carries the same four bytes as the loader.
            let child = std::process::Command::new(&exe)
                .arg("--exact")
                .arg(&test)
                .env(CHILD, flags.to_string())
                .env("PORT_EXIT_CODE_FD", "1")
                .output()
                .unwrap();
            assert_eq!(
                child.status.code(),
                Some(crate::process::posix_exit_code(expected))
            );
            assert!(child.stdout.ends_with(&expected.to_le_bytes()));
        }
    }
}
