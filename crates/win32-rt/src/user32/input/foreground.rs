//! LockSetForegroundWindow operates inside the virtual desktop. Native
//! activation and ALT are user gestures and must release the lock.
use super::*;

static LOCKED: AtomicBool = AtomicBool::new(false);

pub(crate) fn foreground_locked() -> bool {
    LOCKED.load(Ordering::Acquire)
}
static ALLOWED_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const ASFW_ANY: u32 = u32::MAX;

pub(super) fn user_action() {
    LOCKED.store(false, Ordering::Release);
}

pub(super) fn permits(target: usize) -> bool {
    if !LOCKED.load(Ordering::Acquire) || ACTIVE.load(Ordering::Acquire) == target {
        return true;
    }
    let allowed = ALLOWED_PID.load(Ordering::Acquire);
    allowed == ASFW_ANY || allowed == std::process::id()
}

pub(crate) unsafe fn allow_set_foreground_window(pid: u32) -> BOOL {
    let self_pid = std::process::id();
    if pid != ASFW_ANY && pid != self_pid {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if LOCKED.load(Ordering::Acquire) && GetForegroundWindow().is_null() {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    ALLOWED_PID.store(pid, Ordering::Release);
    if pid == ASFW_ANY {
        LOCKED.store(false, Ordering::Release);
    }
    TRUE
}

/// Clears foreground activation lock for the calling guest session (`NtUserAllowForegroundActivation`).
pub(crate) fn allow_foreground_activation() -> BOOL {
    ALLOWED_PID.store(ASFW_ANY, Ordering::Release);
    LOCKED.store(false, Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn LockSetForegroundWindow(code: u32) -> BOOL {
    match code {
        1 => {
            if GetForegroundWindow().is_null() {
                set_error(err::ERROR_ACCESS_DENIED);
                return FALSE;
            }
            LOCKED.store(true, Ordering::Release);
            ALLOWED_PID.store(0, Ordering::Release);
        }
        2 => {
            if !LOCKED.swap(false, Ordering::AcqRel) {
                set_error(err::ERROR_ACCESS_DENIED);
                return FALSE;
            }
        }
        _ => {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn SetProcessLaunchForegroundPolicy(pid: u32, flags: u32) -> BOOL {
    // Wine 12 dlls/user32/win.c and tests/win.c test_SetProcessLaunchForegroundPolicy:
    // desktop applications lack the shell foreground-policy privilege and always
    // fail with ERROR_ACCESS_DENIED on Windows.
    log::warn!(
        "user32!SetProcessLaunchForegroundPolicy({pid}, {flags:#x}): denied for non-shell guest process"
    );
    set_error(err::ERROR_ACCESS_DENIED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn user_activation_unlocks_foreground() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(LockSetForegroundWindow(3), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            let was_active = APP_ACTIVE.swap(true, Ordering::AcqRel);
            let old = ACTIVE.swap(0x7101, Ordering::AcqRel);
            assert_eq!(LockSetForegroundWindow(1), TRUE);
            assert!(permits(0x7101));
            assert!(!permits(0x7102));
            user_action();
            assert!(permits(0x7102));
            assert_eq!(LockSetForegroundWindow(1), TRUE);
            assert_eq!(LockSetForegroundWindow(2), TRUE);
            ACTIVE.store(old, Ordering::Release);
            APP_ACTIVE.store(was_active, Ordering::Release);
            crate::teb::set_last_error(0xcafe_cafe);
            let pid = std::process::id();
            assert_eq!(SetProcessLaunchForegroundPolicy(pid, 4), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
        }
    }
}
