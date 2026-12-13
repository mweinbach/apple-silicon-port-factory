//! Local application recovery for explicitly submitted, approved WER
//! crash and hang reports. Microsoft Learn, RegisterApplicationRecoveryCallback,
//! ApplicationRecoveryInProgress, ApplicationRecoveryFinished, WerReportSubmit.
//! No operating-system crash interception or external WER service.

use crate::kernel32::{guest, threadpool};
use crate::thread::defer_lock;
use crate::types::{err, BOOL, E_FAIL, E_INVALIDARG, FALSE, HRESULT, LPVOID, S_OK};
use std::cell::Cell;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
struct Registration {
    callback: usize,
    parameter: usize,
    interval: Duration,
}

static REGISTRATION: Mutex<Option<Registration>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
struct Progress {
    interval: Duration,
    deadline: Instant,
    exception: Option<u32>,
    result: Option<bool>,
}

thread_local! {
    static PROGRESS:Cell<Option<Progress>>=const{Cell::new(None)};
}

pub unsafe extern "win64" fn RegisterApplicationRecoveryCallback(
    callback: usize,
    parameter: LPVOID,
    interval: u32,
    flags: u32,
) -> HRESULT {
    if interval > 300_000 || flags != 0 || !threadpool::valid_callback(callback) {
        return E_INVALIDARG;
    }
    let ms = if interval == 0 { 5000 } else { interval };
    *defer_lock(&REGISTRATION) = Some(Registration {
        callback,
        parameter: parameter as usize,
        interval: Duration::from_millis(ms.into()),
    });
    S_OK
}

pub unsafe extern "win64" fn ApplicationRecoveryInProgress(cancelled: *mut BOOL) -> HRESULT {
    if !guest::writable(cancelled, 4) {
        return E_INVALIDARG;
    }
    let Some(mut state) = PROGRESS.get() else {
        return E_FAIL;
    };
    let now = Instant::now();
    if state.result.is_some() || now >= state.deadline {
        return E_FAIL;
    }
    // The local reporter has no cancel UI.
    if guest::write(cancelled, &FALSE.to_le_bytes()).is_err() {
        return E_INVALIDARG;
    }
    state.deadline = now + state.interval;
    PROGRESS.set(Some(state));
    S_OK
}

pub unsafe extern "win64" fn ApplicationRecoveryFinished(success: BOOL) {
    let Some(mut state) = PROGRESS.get() else {
        // No recovery was dispatched. Never terminate an unrelated thread.
        crate::teb::set_last_error(err::ERROR_INVALID_FUNCTION);
        return;
    };
    if state.result.is_some() {
        return;
    }
    state.result = Some(success != FALSE && Instant::now() < state.deadline);
    PROGRESS.set(Some(state));
    // A supplied fatal exception determines the guest's exit status. An
    // ordinary diagnostic submission has no process termination status.
    if let Some(status) = state.exception {
        crate::process::exit_process(status);
    }
}

struct Active;
impl Drop for Active {
    fn drop(&mut self) {
        PROGRESS.set(None);
        ACTIVE.store(false, Ordering::Release);
    }
}

fn during_recovery(
    interval: Duration,
    exception: Option<u32>,
    invoke: impl FnOnce(),
) -> Option<bool> {
    if ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return None;
    }
    let _active = Active;
    PROGRESS.set(Some(Progress {
        deadline: Instant::now() + interval,
        interval,
        exception,
        result: None,
    }));
    invoke();
    PROGRESS.get()?.result
}

pub(crate) unsafe fn recover_submitted_application(exception: Option<u32>) {
    let Some(reg) = *defer_lock(&REGISTRATION) else {
        return;
    };
    if !threadpool::valid_callback(reg.callback) {
        return;
    }
    // Do not retain the registration mutex or the WER report lock while
    // executing arbitrary application code. Nested reports cannot recurse.
    let recovered = during_recovery(reg.interval, exception, || {
        crate::call_guest8(reg.callback, reg.parameter as u64, 0, 0, 0, 0, 0, 0, 0);
    });
    log::debug!("WER local application recovery completed with result {recovered:?}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    #[test]
    fn reject_invalid_registration_expired_and_outside_calls() {
        unsafe {
            assert_eq!(
                RegisterApplicationRecoveryCallback(0, null_mut(), 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                RegisterApplicationRecoveryCallback(1, null_mut(), 300_001, 0),
                E_INVALIDARG
            );

            let mut cancelled = 257;
            assert_eq!(ApplicationRecoveryInProgress(null_mut()), E_INVALIDARG);
            assert_eq!(ApplicationRecoveryInProgress(&mut cancelled), E_FAIL);
            ApplicationRecoveryFinished(1);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FUNCTION);
            assert_eq!(
                during_recovery(Duration::ZERO, None, || {
                    assert_eq!(ApplicationRecoveryInProgress(&mut cancelled), E_FAIL);
                    ApplicationRecoveryFinished(1);
                }),
                Some(false)
            );
            assert_eq!(cancelled, 257);
        }
    }

    #[test]
    fn only_the_running_callback_can_ping_and_nested_reports_cannot_recurse() {
        let mut data = [0xabu8; 6];
        let cancelled = data.as_mut_ptr().wrapping_add(1).cast::<BOOL>();
        unsafe {
            let result = during_recovery(Duration::from_secs(5), None, || {
                assert_eq!(ApplicationRecoveryInProgress(cancelled), S_OK);
                assert_eq!(data, [0xab, 0, 0, 0, 0, 0xab]);
                assert_eq!(during_recovery(Duration::ZERO, None, || panic!()), None);
                ApplicationRecoveryFinished(1);
                assert_eq!(ApplicationRecoveryInProgress(cancelled), E_FAIL);
            });
            assert_eq!(result, Some(true));
            assert_eq!(ApplicationRecoveryInProgress(cancelled), E_FAIL);
        }
    }
}
