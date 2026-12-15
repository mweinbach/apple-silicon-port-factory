//! Redirection-start synchronization for the local interactive desktop.
//! win32kfull 26100.863: 25ae40, 29e2b0, 1b78a7, 2788a5, 27f4b0,
//! 2a9860. No external DWM port, kernel sprites or SFM notifications.
use super::{Session, SESSION};
use crate::handles::{self, Event, WaitResult};
use crate::teb;
use crate::thread::defer_lock;
use crate::types::{err, BOOL, FALSE, TRUE};
use crate::user32::misc::station;
use std::sync::Arc;

impl Session {
    pub(super) fn stop_redirection(&mut self) {
        if self.software_cursor_count != 0 {
            super::super::kmt::dupl384::set_software_cursor(false);
        }
        self.cursor_request = FALSE;
        self.software_cursor_count = 0;
        // GreDwmShutdown signals before closing. An existing waiter keeps
        // its own reference, independent of a later startup.
        if let Some(event) = self.redirection.take() {
            event.set();
        }
    }
}

// win32kfull 26100.863: 25e580 compares the raw BOOL, then 253598
// adjusts the composable cursor reference count. The guest desktop has
// only the screen capture requester. Redirection teardown resets it.
pub unsafe extern "win64" fn NtUserEnableSoftwareCursorForScreenCapture(enable: BOOL) -> BOOL {
    let mut session = defer_lock(&SESSION);
    if !session.connected() {
        return FALSE;
    }
    if session.cursor_request != enable {
        let was_enabled = session.software_cursor_count != 0;
        session.software_cursor_count = if enable != 0 {
            session.software_cursor_count.saturating_add(1)
        } else {
            session.software_cursor_count.saturating_sub(1)
        };
        session.cursor_request = enable;
        if was_enabled != (session.software_cursor_count != 0) {
            super::super::kmt::dupl384::set_software_cursor(!was_enabled);
        }
    }
    TRUE
}

pub(in crate::misc::win32u) fn software_cursor_enabled() -> bool {
    let session = defer_lock(&SESSION);
    session.connected() && session.software_cursor_count != 0
}

unsafe fn transition(start: bool) -> BOOL {
    let interactive = station::on_input_desktop();
    let mut session = defer_lock(&SESSION);
    if !session.connected() {
        teb::set_last_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    if !interactive {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if start {
        session.redirection.get_or_insert_with(|| Arc::new(Event::new(true, false, None)));
    } else {
        session.stop_redirection();
    }
    TRUE
}

pub unsafe extern "win64" fn NtUserDwmKernelStartup() -> BOOL {
    transition(true)
}

pub unsafe extern "win64" fn NtUserDwmKernelShutdown() -> BOOL {
    transition(false)
}

pub unsafe extern "win64" fn NtUserSignalRedirectionStartComplete() -> BOOL {
    let session = defer_lock(&SESSION);
    if !session.connected() {
        return FALSE;
    }
    let Some(event) = &session.redirection else {
        return FALSE;
    };
    event.set();
    TRUE
}

pub unsafe extern "win64" fn NtUserWaitForRedirectionStartComplete() -> BOOL {
    let event = defer_lock(&SESSION).redirection.clone();
    let Some(event) = event else {
        return TRUE;
    };
    // Retail uses a kernel-mode wait. User APCs do not complete this call.
    matches!(
        handles::wait_for_duration(&[event], false, None, false),
        WaitResult::Object(0)
    ) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::Waitable;

    #[test]
    fn software_cursor_requires_peer_and_is_reset_on_stop_and_final_close() {
        unsafe {
            let enable = NtUserEnableSoftwareCursorForScreenCapture;
            let mut peer = std::ptr::null_mut();
            teb::set_last_error(0x674);
            assert_eq!(enable(TRUE), FALSE);
            assert_eq!(teb::last_error(), 0x674);
            assert_eq!(super::super::NtDCompositionCreateConnection(1, peer, &mut peer), 0);
            assert_eq!(enable(TRUE), TRUE);
            assert_eq!(enable(TRUE), TRUE);
            assert!(software_cursor_enabled());
            assert_eq!(enable(FALSE), TRUE);
            assert!(!software_cursor_enabled());
            assert_eq!(enable(2), TRUE);
            assert_eq!(enable(3), TRUE);
            assert_eq!(enable(FALSE), TRUE);
            assert!(software_cursor_enabled());
            assert_eq!(NtUserDwmKernelShutdown(), TRUE);
            assert!(!software_cursor_enabled());
            assert_eq!(enable(TRUE), TRUE);
            assert!(handles::close(peer));
            assert!(!software_cursor_enabled());
        }
    }

    #[test]
    fn start_is_manual_reset_and_retirement_wakes_the_original_generation() {
        unsafe {
            let mut peer = std::ptr::null_mut();
            assert_eq!(NtUserWaitForRedirectionStartComplete(), TRUE);
            assert_eq!(NtUserSignalRedirectionStartComplete(), FALSE);
            assert_eq!(super::super::NtDCompositionCreateConnection(0, peer, &mut peer), 0);
            assert_eq!(NtUserSignalRedirectionStartComplete(), FALSE);
            let current = || defer_lock(&SESSION).redirection.clone().unwrap();
            let signaled = |ev: &Event| ev.is_signaled(&handles::wait_lock(), teb::thread_id());
            assert_eq!(NtUserDwmKernelStartup(), TRUE);
            let first = current();
            assert!(!signaled(&first));
            assert_eq!(NtUserSignalRedirectionStartComplete(), TRUE);
            assert_eq!(NtUserDwmKernelStartup(), TRUE);
            assert!(Arc::ptr_eq(&first, &current()));
            assert!(signaled(&first));
            assert_eq!(NtUserWaitForRedirectionStartComplete(), TRUE);
            assert!(signaled(&first));
            assert_eq!(NtUserDwmKernelShutdown(), TRUE);
            assert_eq!(NtUserDwmKernelStartup(), TRUE);
            let second = current();
            assert!(!signaled(&second));
            assert_eq!(NtUserDwmKernelShutdown(), TRUE);
            assert!(signaled(&second));
            assert_eq!(NtUserDwmKernelStartup(), TRUE);
            let third = current();
            assert!(!signaled(&third));
            assert!(handles::close(peer));
            assert!(signaled(&third));
            assert_eq!(NtUserSignalRedirectionStartComplete(), FALSE);
        }
    }
}
