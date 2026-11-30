// Ported from Wine 11.23 dlls/wevtsvc/ (LGPL-2.1-or-later)
//! `wevtsvc.dll`: Windows Event Log Service (`EventLog` svchost service DLL).
//!
//! Implements `ServiceMain` backed by `advapi32`'s real Service Control Manager state
//! (`RegisterServiceCtrlHandlerW`, `SetServiceStatus`) and kernel32 synchronization
//! events (`CreateEventW`, `WaitForSingleObject`, `SetEvent`, `CloseHandle`), plus
//! `SvchostPushServiceGlobals` for svchost initialization.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, Once, OnceLock};

use crate::advapi32::SERVICE_STATUS;
use crate::strings::to_wide_z;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants (winsvc.h)
// ---------------------------------------------------------------------------

const SERVICE_WIN32: DWORD = 0x0000_0030;
const SERVICE_STOPPED: DWORD = 0x0000_0001;
const SERVICE_STOP_PENDING: DWORD = 0x0000_0003;
const SERVICE_RUNNING: DWORD = 0x0000_0004;

const SERVICE_ACCEPT_STOP: DWORD = 0x0000_0001;
const SERVICE_ACCEPT_SHUTDOWN: DWORD = 0x0000_0004;

const SERVICE_CONTROL_STOP: DWORD = 0x0000_0001;
const SERVICE_CONTROL_SHUTDOWN: DWORD = 0x0000_0005;

// ---------------------------------------------------------------------------
// Internal service state
// ---------------------------------------------------------------------------

#[derive(Default)]
struct EventLogSvcState {
    svc_handle: usize,
    done_event: usize,
}

static SVCHOST_GLOBALS: AtomicUsize = AtomicUsize::new(0);

fn svc_state() -> &'static Mutex<EventLogSvcState> {
    static STATE: OnceLock<Mutex<EventLogSvcState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(EventLogSvcState::default()))
}

unsafe fn update_status(svc_handle: HANDLE, state: DWORD) {
    if svc_handle.is_null() {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_STOPPED {
            0
        } else {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        },
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };
    crate::advapi32::SetServiceStatus(svc_handle, &status);
}

unsafe extern "win64" fn eventlog_handler(control: DWORD) {
    log::debug!("wevtsvc!eventlog_handler({control:#x})");
    // Snapshot handles and drop lock before calling into advapi32/kernel32.
    let (svc_handle, done_event) = {
        let st = svc_state().lock().unwrap_or_else(|e| e.into_inner());
        (st.svc_handle as HANDLE, st.done_event as HANDLE)
    };
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            update_status(svc_handle, SERVICE_STOP_PENDING);
            if !done_event.is_null() {
                crate::kernel32::threads::SetEvent(done_event);
            }
        }
        _ => {
            update_status(svc_handle, SERVICE_RUNNING);
        }
    }
}

fn ensure_handler_registered() {
    static REG: Once = Once::new();
    REG.call_once(|| {
        let addr = eventlog_handler as *const () as usize;
        crate::register_native_va(addr as u64, addr);
        crate::debug_assert_guest_callable(addr, "wevtsvc::eventlog_handler");
    });
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ServiceMain(_argc: DWORD, _argv: *mut LPWSTR) {
    log::debug!("wevtsvc!ServiceMain: starting EventLog service");
    ensure_handler_registered();

    let done_event = crate::kernel32::threads::CreateEventW(
        std::ptr::null_mut(),
        TRUE,
        FALSE,
        std::ptr::null(),
    );
    if done_event.is_null() {
        log::warn!("wevtsvc!ServiceMain: CreateEventW failed");
        return;
    }

    let svc_name = to_wide_z("EventLog");
    let svc_handle = crate::advapi32::RegisterServiceCtrlHandlerW(
        svc_name.as_ptr(),
        eventlog_handler as *const c_void,
    );
    if svc_handle.is_null() {
        log::warn!(
            "wevtsvc!ServiceMain: RegisterServiceCtrlHandlerW failed (err={})",
            crate::teb::last_error()
        );
        crate::kernel32::threads::CloseHandle(done_event);
        return;
    }

    {
        let mut st = svc_state().lock().unwrap_or_else(|e| e.into_inner());
        st.svc_handle = svc_handle as usize;
        st.done_event = done_event as usize;
    }

    update_status(svc_handle, SERVICE_RUNNING);
    crate::kernel32::threads::WaitForSingleObject(done_event, INFINITE);

    {
        let mut st = svc_state().lock().unwrap_or_else(|e| e.into_inner());
        if st.done_event == done_event as usize {
            st.done_event = 0;
        }
        if st.svc_handle == svc_handle as usize {
            st.svc_handle = 0;
        }
    }

    crate::kernel32::threads::CloseHandle(done_event);
    update_status(svc_handle, SERVICE_STOPPED);
    log::debug!("wevtsvc!ServiceMain: EventLog service stopped");
}

pub unsafe extern "win64" fn SvchostPushServiceGlobals(lp_global_data: *mut c_void) {
    SVCHOST_GLOBALS.store(lp_global_data as usize, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_wevtsvc_table() {
        for sym in ["ServiceMain", "SvchostPushServiceGlobals"] {
            assert!(crate::lookup("wevtsvc.dll", sym).is_some(), "missing wevtsvc.dll!{sym}");
        }
    }

    #[test]
    fn service_main_lifecycle_start_and_stop() {
        unsafe {
            let handle = std::thread::spawn(|| {
                ServiceMain(0, std::ptr::null_mut());
            });

            let scm = crate::advapi32::OpenSCManagerW(std::ptr::null(), std::ptr::null(), 0xF003F);
            assert!(!scm.is_null());
            let name = to_wide_z("EventLog");

            // Wait up to 2s for ServiceMain to register and reach SERVICE_RUNNING.
            let mut running = false;
            let mut svc: HANDLE = std::ptr::null_mut();
            for _ in 0..200 {
                if svc.is_null() {
                    svc = crate::advapi32::OpenServiceW(scm, name.as_ptr(), 0xF01FF);
                }
                if !svc.is_null() {
                    let mut st: SERVICE_STATUS = std::mem::zeroed();
                    if crate::advapi32::QueryServiceStatus(svc, &mut st) != FALSE
                        && st.dwCurrentState == SERVICE_RUNNING
                    {
                        running = true;
                        break;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(running, "wevtsvc ServiceMain did not reach SERVICE_RUNNING");

            let mut ctrl_st: SERVICE_STATUS = std::mem::zeroed();
            assert_eq!(
                crate::advapi32::ControlService(svc, SERVICE_CONTROL_STOP, &mut ctrl_st),
                TRUE
            );

            handle.join().expect("ServiceMain thread exited cleanly");

            let mut final_st: SERVICE_STATUS = std::mem::zeroed();
            assert_eq!(crate::advapi32::QueryServiceStatus(svc, &mut final_st), TRUE);
            assert_eq!(final_st.dwCurrentState, SERVICE_STOPPED);

            crate::advapi32::CloseServiceHandle(svc);
            crate::advapi32::CloseServiceHandle(scm);
        }
    }

    #[test]
    fn svchost_push_service_globals_stores_pointer() {
        unsafe {
            let dummy = 0xDEAD_BEEFusize as *mut c_void;
            SvchostPushServiceGlobals(dummy);
            assert_eq!(SVCHOST_GLOBALS.load(Ordering::Acquire), dummy as usize);
            SvchostPushServiceGlobals(std::ptr::null_mut());
        }
    }
}
