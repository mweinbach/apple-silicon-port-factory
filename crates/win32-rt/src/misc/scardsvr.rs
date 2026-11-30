// Ported from Wine 11.23 dlls/scardsvr/ (LGPL-2.1-or-later)
//! `scardsvr.dll`: Smart Card Resource Manager Service host entry points
//! (`CalaisMain`, `InitSmartCardService`, `SvchostPushServiceGlobals`).

use crate::types::{DWORD, LPVOID, LPWSTR};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

static SERVICE_INITIALIZED: AtomicBool = AtomicBool::new(false);
static SVCHOST_GLOBALS: AtomicUsize = AtomicUsize::new(0);

pub unsafe extern "win64" fn CalaisMain(_argc: DWORD, _argv: *mut LPWSTR) {
    SERVICE_INITIALIZED.store(true, Ordering::Release);
}

pub unsafe extern "win64" fn InitSmartCardService() -> DWORD {
    SERVICE_INITIALIZED.store(true, Ordering::Release);
    0 // ERROR_SUCCESS
}

pub unsafe extern "win64" fn SvchostPushServiceGlobals(lp_global_data: LPVOID) {
    SVCHOST_GLOBALS.store(lp_global_data as usize, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_scardsvr_table() {
        for sym in ["CalaisMain", "InitSmartCardService", "SvchostPushServiceGlobals"] {
            assert!(
                crate::lookup("scardsvr.dll", sym).is_some(),
                "missing scardsvr.dll!{sym}"
            );
        }
        unsafe {
            assert_eq!(InitSmartCardService(), 0);
            CalaisMain(0, std::ptr::null_mut());
            SvchostPushServiceGlobals(std::ptr::null_mut());
            assert!(SERVICE_INITIALIZED.load(Ordering::Acquire));
        }
    }
}
