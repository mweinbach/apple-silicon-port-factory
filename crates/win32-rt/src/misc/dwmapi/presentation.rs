//! DWM composition pacing, scoped multimedia scheduling and OS retirement
//! contracts. Our guest reports Windows 10. The version notes on Microsoft
//! Learn take precedence over the legacy "Return value" descriptions.
//!
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmenablemmcss
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmattachmilcontent
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmdetachmilcontent
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmgetgraphicsstreamclient
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmgetgraphicsstreamtransformhint
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmsetpresentparameters
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmsetdxframeduration
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmmodifypreviousdxframeduration

use super::DWM_E_COMPOSITIONDISABLED;
use crate::types::*;
use std::sync::atomic::{AtomicBool, Ordering};

// Win7+ retired client-side MIL and graphics stream access. The disabled
// result does not describe the state returned by DwmIsCompositionEnabled.
// In particular, never touch the two output buffers on these calls.
// Keep these tiny exports out-of-line so separate Rust codegen units
// agree on the same entry address for each registered export.
#[inline(never)]
pub unsafe extern "win64" fn DwmAttachMilContent(_hwnd: HWND) -> HRESULT {
    DWM_E_COMPOSITIONDISABLED
}

#[inline(never)]
pub unsafe extern "win64" fn DwmDetachMilContent(_hwnd: HWND) -> HRESULT {
    DWM_E_COMPOSITIONDISABLED
}

#[inline(never)]
pub unsafe extern "win64" fn DwmGetGraphicsStreamClient(
    _index: UINT,
    _uuid: *mut [u8; 16],
) -> HRESULT {
    DWM_E_COMPOSITIONDISABLED
}

#[inline(never)]
pub unsafe extern "win64" fn DwmGetGraphicsStreamTransformHint(
    _index: UINT,
    _matrix: *mut [f64; 6],
) -> HRESULT {
    DWM_E_COMPOSITIONDISABLED
}

// Since Win8.1 these three calls always return E_NOTIMPL, including on
// missing or malformed inputs. A DWM_PRESENT_PARAMETERS is 40 bytes.
#[inline(never)]
pub unsafe extern "win64" fn DwmSetPresentParameters(
    _hwnd: HWND,
    _parameters: *mut [u8; 40],
) -> HRESULT {
    E_NOTIMPL
}

#[inline(never)]
pub unsafe extern "win64" fn DwmSetDxFrameDuration(_hwnd: HWND, _refreshes: i32) -> HRESULT {
    E_NOTIMPL
}

#[inline(never)]
pub unsafe extern "win64" fn DwmModifyPreviousDxFrameDuration(
    _hwnd: HWND,
    _refreshes: i32,
    _relative: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

pub(super) static SCHEDULE: AtomicBool = AtomicBool::new(false);

/// Guest DWM work runs synchronously. Give *only* that work the same
/// priority as AVRT's Window Manager class, even if another guest thread
/// requested it. A scoped override avoids changing the caller's requested
/// QoS or undoing its independent AVRT registrations.
pub unsafe extern "win64" fn DwmEnableMMCSS(enable: BOOL) -> HRESULT {
    if enable != FALSE && Override::start().is_none() {
        return 0x8007_0032u32 as HRESULT; // HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED)
    }
    SCHEDULE.store(enable != FALSE, Ordering::Release);
    S_OK
}

#[cfg(target_vendor = "apple")]
extern "C" {
    fn pthread_override_qos_class_start_np(
        pthread: libc::pthread_t,
        qos_class: libc::qos_class_t,
        relative_priority: libc::c_int,
    ) -> *mut std::ffi::c_void;
    fn pthread_override_qos_class_end_np(override_obj: *mut std::ffi::c_void) -> libc::c_int;
}

pub(crate) struct Override {
    #[cfg(target_vendor = "apple")]
    handle: std::ptr::NonNull<std::ffi::c_void>,
}

impl Override {
    #[cfg(target_vendor = "apple")]
    fn start() -> Option<Self> {
        use crate::misc::avrt::{task_class, Class};
        let Class::Boost(priority) = task_class("Window Manager")? else {
            return None;
        };
        let (class, relative) = crate::thread::sched::qos_for_thread_priority(priority, false);
        let raw =
            unsafe { pthread_override_qos_class_start_np(libc::pthread_self(), class, relative) };
        Some(Self {
            handle: std::ptr::NonNull::new(raw)?,
        })
    }

    #[cfg(not(target_vendor = "apple"))]
    fn start() -> Option<Self> {
        log::warn!("DwmEnableMMCSS: no Darwin QoS override on this target");
        None
    }

    pub(super) fn enter() -> Option<Self> {
        if !super::mmcss_enabled() {
            return None;
        }
        let guard = Self::start();
        if guard.is_none() {
            log::warn!("DWM could not acquire a Window Manager priority override");
        }
        guard
    }
}

#[cfg(target_vendor = "apple")]
impl Drop for Override {
    fn drop(&mut self) {
        let status = unsafe { pthread_override_qos_class_end_np(self.handle.as_ptr()) };
        if status != 0 {
            log::warn!("DWM could not release its priority override ({status})");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn retired_apis_return_guest_version_results_without_touching_inputs_or_outputs() {
        assert!((crate::teb::OS_MAJOR, crate::teb::OS_MINOR) >= (6, 3));
        let mut odd = [0x5au8; 50];
        let ptr = odd.as_mut_ptr().wrapping_add(1);
        unsafe {
            crate::teb::set_last_error(0x65551234);
            assert_eq!(DwmAttachMilContent(null_mut()), DWM_E_COMPOSITIONDISABLED);
            assert_eq!(DwmDetachMilContent(null_mut()), DWM_E_COMPOSITIONDISABLED);
            assert_eq!(
                DwmGetGraphicsStreamClient(1, ptr.cast()),
                DWM_E_COMPOSITIONDISABLED
            );
            assert_eq!(
                DwmGetGraphicsStreamTransformHint(1, ptr.cast()),
                DWM_E_COMPOSITIONDISABLED
            );
            assert_eq!(
                DwmGetGraphicsStreamClient(u32::MAX, null_mut()),
                DWM_E_COMPOSITIONDISABLED
            );
            assert_eq!(DwmSetPresentParameters(null_mut(), ptr.cast()), E_NOTIMPL);
            assert_eq!(DwmSetPresentParameters(null_mut(), null_mut()), E_NOTIMPL);
            assert_eq!(DwmSetDxFrameDuration(null_mut(), -1), E_NOTIMPL);
            assert_eq!(
                DwmModifyPreviousDxFrameDuration(null_mut(), i32::MIN, TRUE),
                E_NOTIMPL
            );
            assert_eq!(crate::teb::last_error(), 0x65551234);
            assert_eq!(odd, [0x5a; 50]);
        }
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn mmcss_opt_in_spans_guest_providers_but_not_unrelated_work() {
        use crate::misc::dcomp;
        unsafe {
            let previous = SCHEDULE.load(Ordering::Acquire);
            assert_eq!(DwmEnableMMCSS(FALSE), S_OK);
            assert!(Override::enter().is_none());
            let current = || {
                crate::thread::sched::current_qos()
                    .map(|(class, priority)| (class as u32, priority))
            };
            let original = current();
            assert_eq!(dcomp::DwmEnableMMCSS(TRUE), S_OK);
            assert!(std::thread::spawn(|| Override::enter().is_some())
                .join()
                .unwrap());
            assert!(Override::enter().is_some());
            assert_eq!(DwmEnableMMCSS(FALSE), S_OK);
            assert!(Override::enter().is_none());
            assert_eq!(current(), original);
            SCHEDULE.store(previous, Ordering::Release);
        }
    }
}
