//! UserHandleGrantAccess, per Microsoft Learn's user object and
//! JOBOBJECT_BASIC_UI_RESTRICTIONS contracts. The session desktop HWND is
//! shared. Lookup and grants only affect the guest's object namespace.

use super::*;
use crate::kernel32::process;

unsafe fn valid_user_handle(h: usize) -> bool {
    if h == 0 {
        return false;
    }
    if h == window::DESKTOP_HWND
        || window::exists(h)
        || IsMenu(h) != FALSE
        || CopyAcceleratorTableW(h, std::ptr::null_mut(), 0) > 0
        || cursor::icon_dimensions(h).is_some()
        || station::is_station_or_desktop(h)
    {
        return true;
    }
    if HOOKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|v| v.handle == h)
    {
        return true;
    }
    WIN_EVENT_HOOKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|v| v.handle == h)
}

pub unsafe extern "win64" fn UserHandleGrantAccess(
    handle: HANDLE,
    job: HANDLE,
    grant: BOOL,
) -> BOOL {
    let saved = crate::teb::last_error();
    let result = if !valid_user_handle(handle as usize) {
        Err(err::ERROR_INVALID_HANDLE)
    } else {
        process::grant_user_handle(job, handle as usize, grant != FALSE)
    };
    match result {
        Ok(()) => {
            set_error(saved);
            TRUE
        }
        Err(error) => {
            set_error(error);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_grants_require_restricted_job_and_live_user_object() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let job = process::CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            assert!(!job.is_null());
            let menu = CreateMenu();
            assert_ne!(menu, 0);
            assert_eq!(UserHandleGrantAccess(menu as HANDLE, job, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mask = [0xa5u8, 1, 0, 0, 0];
            assert_eq!(
                process::SetInformationJobObject(job, 4, mask.as_ptr().add(1).cast(), 4),
                TRUE
            );
            let mut bytes = [0xfeu8; 6];
            assert_eq!(
                process::QueryInformationJobObject(
                    job,
                    4,
                    bytes.as_mut_ptr().add(1).cast(),
                    4,
                    std::ptr::null_mut()
                ),
                TRUE
            );
            assert_eq!(bytes, [0xfe, 1, 0, 0, 0, 0xfe]);
            for value in [TRUE, TRUE, FALSE] {
                assert_eq!(UserHandleGrantAccess(menu as HANDLE, job, value), TRUE);
            }
            assert_eq!(DestroyMenu(menu), TRUE);
            assert_eq!(UserHandleGrantAccess(menu as HANDLE, job, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                UserHandleGrantAccess(window::GetDesktopWindow(), job, TRUE),
                TRUE
            );
            assert!(crate::handles::close(job));
            assert_eq!(
                UserHandleGrantAccess(window::GetDesktopWindow(), job, FALSE),
                FALSE
            );
        }
    }
}
