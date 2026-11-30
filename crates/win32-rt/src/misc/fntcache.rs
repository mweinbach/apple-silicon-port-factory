// Ported from Wine 11.23 dlls/fntcache/ (LGPL-2.1-or-later)
//
// Windows Font Cache Service (`fntcache.dll`): registers the `FontCache`
// service control handler, reports `SERVICE_RUNNING` until stopped via
// `SERVICE_CONTROL_STOP` / `SERVICE_CONTROL_SHUTDOWN`, and transitions cleanly
// to `SERVICE_STOPPED`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Once;

use crate::advapi32::{self, SERVICE_STATUS};
use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
use crate::types::{DWORD, FALSE, HANDLE, HRESULT, LPWSTR, S_OK, TRUE};
use crate::{strings, Export};

pub static EXTRA_EXPORTS: &[Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const SERVICE_WIN32: u32 = 0x0000_0030;
const SERVICE_STOPPED: u32 = 0x0000_0001;
const SERVICE_STOP_PENDING: u32 = 0x0000_0003;
const SERVICE_RUNNING: u32 = 0x0000_0004;
const SERVICE_ACCEPT_STOP: u32 = 0x0000_0001;
const SERVICE_ACCEPT_SHUTDOWN: u32 = 0x0000_0004;
const SERVICE_CONTROL_STOP: u32 = 0x0000_0001;
const SERVICE_CONTROL_SHUTDOWN: u32 = 0x0000_0005;
const INFINITE: u32 = 0xFFFF_FFFF;
const NO_ERROR: u32 = 0;

static SERVICE_HANDLE: AtomicUsize = AtomicUsize::new(0);
static STOP_EVENT: AtomicUsize = AtomicUsize::new(0);
static HANDLER_REGISTERED: Once = Once::new();

unsafe extern "win64" fn service_handler(
    ctrl: DWORD,
    _event_type: DWORD,
    _event_data: *mut c_void,
    _context: *mut c_void,
) -> DWORD {
    let sh = SERVICE_HANDLE.load(Ordering::Acquire) as HANDLE;
    let ev = STOP_EVENT.load(Ordering::Acquire) as HANDLE;
    let mut status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32,
        dwCurrentState: SERVICE_RUNNING,
        dwControlsAccepted: SERVICE_ACCEPT_STOP,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };

    match ctrl {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            status.dwCurrentState = SERVICE_STOP_PENDING;
            status.dwControlsAccepted = 0;
            if !sh.is_null() {
                let _ = advapi32::SetServiceStatus(sh, &status);
            }
            if !ev.is_null() {
                let _ = SetEvent(ev);
            }
            NO_ERROR
        }
        _ => {
            if !sh.is_null() {
                let _ = advapi32::SetServiceStatus(sh, &status);
            }
            NO_ERROR
        }
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn ServiceMain(_argc: DWORD, _argv: *mut LPWSTR) {
    HANDLER_REGISTERED.call_once(|| {
        let va = service_handler as *const () as usize;
        crate::register_native_va(va as u64, va);
    });

    let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
    if ev.is_null() {
        return;
    }
    STOP_EVENT.store(ev as usize, Ordering::Release);

    let name = strings::to_wide_z("FontCache");
    let sh = advapi32::RegisterServiceCtrlHandlerExW(
        name.as_ptr(),
        service_handler as *const c_void,
        std::ptr::null_mut(),
    );
    if sh.is_null() {
        STOP_EVENT.store(0, Ordering::Release);
        let _ = CloseHandle(ev);
        return;
    }
    SERVICE_HANDLE.store(sh as usize, Ordering::Release);

    let mut status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32,
        dwCurrentState: SERVICE_RUNNING,
        dwControlsAccepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 10_000,
    };
    let _ = advapi32::SetServiceStatus(sh, &status);

    let _ = WaitForSingleObject(ev, INFINITE);

    status.dwCurrentState = SERVICE_STOPPED;
    status.dwControlsAccepted = 0;
    status.dwWaitHint = 0;
    let _ = advapi32::SetServiceStatus(sh, &status);

    SERVICE_HANDLE.store(0, Ordering::Release);
    STOP_EVENT.store(0, Ordering::Release);
    let _ = CloseHandle(ev);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fontcache_service_runs_and_stops_cleanly() {
        unsafe {
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let worker = std::thread::spawn(|| {
                ServiceMain(0, std::ptr::null_mut());
            });

            // Wait briefly for ServiceMain to register and enter RUNNING state.
            for _ in 0..200 {
                if SERVICE_HANDLE.load(Ordering::Acquire) != 0
                    && STOP_EVENT.load(Ordering::Acquire) != 0
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert_ne!(SERVICE_HANDLE.load(Ordering::Acquire), 0);

            // Dispatch a non-stop control first, then STOP.
            assert_eq!(
                service_handler(0x0000_0004, 0, std::ptr::null_mut(), std::ptr::null_mut()),
                NO_ERROR
            );
            assert_eq!(
                service_handler(
                    SERVICE_CONTROL_STOP,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                NO_ERROR
            );

            worker.join().expect("ServiceMain should exit cleanly after STOP");
            assert_eq!(SERVICE_HANDLE.load(Ordering::Acquire), 0);
            assert_eq!(STOP_EVENT.load(Ordering::Acquire), 0);
        }
    }
}
