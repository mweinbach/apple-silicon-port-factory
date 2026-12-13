//! USER32 and POWRPROF share notification handles and their lifetime.
//! Device notifications have different valid recipients for power
//! settings (window or service) and sleep events (window or callback).

use super::*;
use crate::misc::powrprof;
use std::ptr::null_mut;

fn notification(status: u32, value: HANDLE) -> HANDLE {
    if status != 0 {
        set_error(status);
        return null_mut();
    }
    value
}

fn unregister(status: u32) -> BOOL {
    if status != 0 {
        set_error(status);
        return FALSE;
    }
    TRUE
}

fn window_status(recipient: HANDLE) -> u32 {
    if recipient.is_null() {
        e::INVALID_PARAMETER
    } else if !window::exists(recipient as usize) {
        e::INVALID_WINDOW_HANDLE
    } else {
        0
    }
}

pub unsafe extern "win64" fn RegisterPowerSettingNotification(
    recipient: HANDLE,
    setting: *const std::ffi::c_void,
    flags: u32,
) -> HANDLE {
    let mut handle = null_mut();
    let mut status = match flags {
        0 => window_status(recipient),
        1 => 0,
        _ => e::INVALID_PARAMETER,
    };
    if status == 0 {
        status = powrprof::PowerSettingRegisterNotification(setting, flags, recipient, &mut handle);
    }
    notification(status, handle)
}

pub unsafe extern "win64" fn UnregisterPowerSettingNotification(handle: HANDLE) -> BOOL {
    unregister(powrprof::PowerSettingUnregisterNotification(handle))
}

pub unsafe extern "win64" fn RegisterSuspendResumeNotification(
    recipient: HANDLE,
    flags: u32,
) -> HANDLE {
    let mut handle = null_mut();
    let status = match flags {
        0 => match window_status(recipient) {
            0 => powrprof::PowerRegisterSuspendResumeNotification(flags, recipient, &mut handle),
            code => code,
        },
        2 if !recipient.is_null() => {
            // Capture once before checking the callback so the exact
            // admitted address reaches the power monitor.
            if !guest::valid(recipient as usize, 16, false) {
                return notification(e::NOACCESS, null_mut());
            }
            let mut pair = recipient.cast::<[usize; 2]>().read_unaligned();
            if !crate::has_guest_dispatcher() || !is_validated_guest_wndproc_target(pair[0]) {
                return notification(e::INVALID_PARAMETER, null_mut());
            }
            powrprof::PowerRegisterSuspendResumeNotification(
                flags,
                pair.as_mut_ptr().cast(),
                &mut handle,
            )
        }
        _ => e::INVALID_PARAMETER,
    };
    notification(status, handle)
}

pub unsafe extern "win64" fn UnregisterSuspendResumeNotification(handle: HANDLE) -> BOOL {
    unregister(powrprof::PowerUnregisterSuspendResumeNotification(handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_rejects_incompatible_recipient_and_handle_types() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let h = window::CreateWindowExW(
                0,
                crate::strings::to_wide_z("STATIC").as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                1,
                1,
                64,
                64,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!h.is_null());
            let id = [0x41u8; 17];
            let guid = id.as_ptr().add(1).cast();
            assert!(RegisterPowerSettingNotification(h, guid, 2).is_null());
            assert!(RegisterPowerSettingNotification(h, std::ptr::null(), 0).is_null());
            assert!(RegisterSuspendResumeNotification(h, 1).is_null());
            let subscribed = RegisterPowerSettingNotification(h, guid, 0);
            let sleep = RegisterSuspendResumeNotification(h, 0);
            assert!(!sleep.is_null() && !subscribed.is_null());
            assert_eq!(UnregisterSuspendResumeNotification(subscribed), FALSE);
            assert_eq!(UnregisterPowerSettingNotification(sleep), FALSE);
            assert_eq!(UnregisterSuspendResumeNotification(sleep), TRUE);
            assert_eq!(UnregisterPowerSettingNotification(subscribed), TRUE);
            assert_eq!(UnregisterPowerSettingNotification(subscribed), FALSE);
            assert_eq!(window::DestroyWindow(h), TRUE);
            assert!(RegisterSuspendResumeNotification(h, 0).is_null());
        }
    }
}
