// Ported from Wine 11.23 dlls/schedsvc/ (LGPL-2.1-or-later)
//! `schedsvc.dll`: Windows Task Scheduler Service (`ServiceMain`).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::strings::read_wide_z_opt;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

static SERVICE_RUNNING: AtomicBool = AtomicBool::new(false);
static SERVICE_START_COUNT: AtomicU32 = AtomicU32::new(0);

/// `VOID WINAPI ServiceMain(DWORD argc, LPWSTR *argv)`
///
/// Entry point invoked by the Service Control Manager (`svchost.exe`) for the
/// `Schedule` (Task Scheduler) service. Records service activation, ensures the
/// virtual `C:\Windows\Tasks` directory exists when mounted, and returns cleanly
/// when invoked outside a blocking SCM host loop.
pub unsafe extern "win64" fn ServiceMain(argc: u32, argv: *mut LPWSTR) {
    let service_name = if argc > 0 && !argv.is_null() {
        let first = std::ptr::read_unaligned(argv);
        read_wide_z_opt(first, 256).unwrap_or_else(|| "Schedule".to_string())
    } else {
        "Schedule".to_string()
    };

    SERVICE_RUNNING.store(true, Ordering::Release);
    SERVICE_START_COUNT.fetch_add(1, Ordering::Relaxed);

    if let Some(tasks_dir) = crate::path::to_host("C:\\Windows\\Tasks") {
        let _ = std::fs::create_dir_all(&tasks_dir);
    }

    log::debug!(target: "schedsvc", "ServiceMain({service_name:?}) initialized");
    SERVICE_RUNNING.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn service_main_runs_with_and_without_args() {
        unsafe {
            let before = SERVICE_START_COUNT.load(Ordering::Relaxed);
            ServiceMain(0, std::ptr::null_mut());
            assert_eq!(SERVICE_START_COUNT.load(Ordering::Relaxed), before + 1);

            let name = to_wide_z("Schedule");
            let mut argv = [name.as_ptr() as *mut u16];
            ServiceMain(1, argv.as_mut_ptr());
            assert_eq!(SERVICE_START_COUNT.load(Ordering::Relaxed), before + 2);
            assert!(!SERVICE_RUNNING.load(Ordering::Relaxed));
        }
    }
}
