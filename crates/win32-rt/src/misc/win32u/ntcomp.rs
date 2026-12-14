//! Local DirectComposition MMCSS scheduling syscall (`win32u.dll`).
//!
//! References:
//! - Wine 12.0-rc2 `dlls/win32u/win32u.spec` (`@ stub -syscall NtDCompositionEnableMMCSS`)
//! - System Informer `phnt/include/ntuser.h` (`NTSTATUS NTAPI NtDCompositionEnableMMCSS(_In_ LONG Enable)`)
//! - DynamoRIO Dr. Memory `drsyscall/table_windows_ntuser.c` (1-argument `NtDCompositionEnableMMCSS`)
//! - Microsoft Learn `DwmEnableMMCSS` (`dwmapi.h` / `dcomp.dll` user-mode opt-in contract)

use crate::misc::dwmapi;
use crate::ntdll::{STATUS_NOT_SUPPORTED, STATUS_SUCCESS, STATUS_UNSUCCESSFUL};
use crate::types::{NTSTATUS, S_OK};

const HRESULT_ERROR_NOT_SUPPORTED: i32 = 0x8007_0032u32 as i32;

/// Native syscall backing `dwmapi!DwmEnableMMCSS` and `dcomp!DwmEnableMMCSS`.
///
/// Shares the process-local guest DWM/DirectComposition MMCSS scheduling opt-in
/// backed by AVRT's `"Window Manager"` priority class and scoped Darwin QoS
/// overrides during guest composition and compositor-clock waits.
pub unsafe extern "win64" fn NtDCompositionEnableMMCSS(enable: i32) -> NTSTATUS {
    match dwmapi::DwmEnableMMCSS(enable) {
        S_OK => STATUS_SUCCESS,
        HRESULT_ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
        _ => STATUS_UNSUCCESSFUL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dcomp;
    use crate::teb;
    use crate::types::{FALSE, TRUE};

    #[test]
    fn enable_mmcss_toggles_shared_guest_schedule_and_preserves_last_error() {
        unsafe {
            let previous = dwmapi::mmcss_enabled();
            teb::set_last_error(0x2468_1357);

            assert_eq!(NtDCompositionEnableMMCSS(FALSE), STATUS_SUCCESS);
            assert!(!dwmapi::mmcss_enabled());
            assert!(dwmapi::enter_mmcss_override().is_none());

            #[cfg(target_vendor = "apple")]
            {
                let current_qos = || {
                    crate::thread::sched::current_qos()
                        .map(|(class, priority)| (class as u32, priority))
                };
                let original_qos = current_qos();

                assert_eq!(NtDCompositionEnableMMCSS(TRUE), STATUS_SUCCESS);
                assert!(dwmapi::mmcss_enabled());
                assert!(dwmapi::enter_mmcss_override().is_some());
                assert!(std::thread::spawn(|| dwmapi::enter_mmcss_override().is_some())
                    .join()
                    .unwrap());
                // Caller's persistent thread QoS must not be mutated.
                assert_eq!(current_qos(), original_qos);

                // Non-1 nonzero values (including negative) behave as TRUE.
                assert_eq!(NtDCompositionEnableMMCSS(2), STATUS_SUCCESS);
                assert!(dwmapi::mmcss_enabled());
                assert_eq!(NtDCompositionEnableMMCSS(-1), STATUS_SUCCESS);
                assert!(dwmapi::mmcss_enabled());

                // Shared state interoperates with dwmapi!DwmEnableMMCSS and dcomp!DwmEnableMMCSS.
                assert_eq!(dwmapi::DwmEnableMMCSS(FALSE), S_OK);
                assert!(!dwmapi::mmcss_enabled());
                assert!(dwmapi::enter_mmcss_override().is_none());

                assert_eq!(dcomp::DwmEnableMMCSS(TRUE), S_OK);
                assert!(dwmapi::mmcss_enabled());
                assert_eq!(NtDCompositionEnableMMCSS(FALSE), STATUS_SUCCESS);
                assert!(!dwmapi::mmcss_enabled());
                assert_eq!(current_qos(), original_qos);
            }

            #[cfg(not(target_vendor = "apple"))]
            {
                assert_eq!(NtDCompositionEnableMMCSS(TRUE), STATUS_NOT_SUPPORTED);
                assert!(!dwmapi::mmcss_enabled());
            }

            assert_eq!(teb::last_error(), 0x2468_1357);

            let _ = dwmapi::DwmEnableMMCSS(if previous { TRUE } else { FALSE });
        }
    }
}
