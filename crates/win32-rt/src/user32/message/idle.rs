//! The first GUI thread waiting for input satisfies a process-wide,
//! manual-reset idle event. See Wine 12 server/process.c init_process_done
//! and dlls/win32u/message.c NtUserWaitForInputIdle.

use super::*;
use crate::kernel32::process::{ChildProcessObj, ProcessObj};

const ERROR_NOT_GUI_PROCESS: u32 = 1471;
static IDLE: OnceLock<Arc<handles::Event>> = OnceLock::new();
static IDLE_REACHED: AtomicBool = AtomicBool::new(false);

fn event() -> &'static Arc<handles::Event> {
    IDLE.get_or_init(|| Arc::new(handles::Event::new(true, false, None)))
}

pub(super) fn before_wait(q: &Queue, timeout: u32) {
    if timeout == 0 || IDLE_REACHED.load(Ordering::Acquire) {
        return;
    }
    {
        let guard = handles::wait_lock();
        let st = q.st.get(&guard);
        if !st.input.is_empty() || !st.sent.is_empty() || !st.posted.is_empty() || st.quit.is_some()
        {
            return;
        }
    }
    event().set();
    IDLE_REACHED.store(true, Ordering::Release);
}

fn wait(event: Arc<handles::Event>, timeout: u32, wow: BOOL) -> u32 {
    let mut objects: Vec<Arc<dyn KObject>> = vec![event];
    let mine = (wow == FALSE).then(current_queue);
    if let Some(q) = mine.as_ref() {
        objects.push(Arc::new(QueueWaiter {
            q: q.clone(),
            mask: QS_SENDMESSAGE,
            any_available: true,
            wait_for_attach: false,
        }));
    }
    let deadline = (timeout != INFINITE).then(|| now_ms().saturating_add(timeout as u64));
    loop {
        let left = deadline.map_or(INFINITE, |d| d.saturating_sub(now_ms()) as u32);
        match handles::wait_for(&objects, false, left, false) {
            // WINOLDAP waits on [process, idle_event] without message dispatch.
            WaitResult::Object(0) => return if wow == FALSE { 0 } else { 1 },
            WaitResult::Object(1) => {
                if let Some(q) = &mine {
                    process_sent(q);
                }
                if deadline.is_some_and(|end| now_ms() >= end) {
                    return if handles::Waitable::is_signaled(
                        objects[0].waitable().unwrap(),
                        &handles::wait_lock(),
                        crate::teb::thread_id(),
                    ) {
                        0
                    } else {
                        WAIT_TIMEOUT
                    };
                }
            }
            WaitResult::Timeout => return WAIT_TIMEOUT,
            WaitResult::Failed(code) => {
                set_error(code);
                return WAIT_FAILED;
            }
            _ => return WAIT_FAILED,
        }
    }
}

pub(crate) unsafe fn wait_for_input_idle(process: HANDLE, timeout: u32, wow: BOOL) -> u32 {
    if process == handles::CURRENT_PROCESS || handles::get_as::<ProcessObj>(process).is_some() {
        let console =
            crate::teb::field::<u32>(crate::teb::peb(), crate::teb::peb_off::IMAGE_SUBSYSTEM) == 3;
        let gui = queues()
            .lock()
            .unwrap()
            .values()
            .any(|q| q.owner_attached.load(Ordering::Acquire));
        if console || (!gui && !IDLE_REACHED.load(Ordering::Acquire)) {
            set_error(ERROR_NOT_GUI_PROCESS);
            return WAIT_FAILED;
        }
        return wait(event().clone(), timeout, wow);
    }
    if let Some(child) = handles::get_as::<ChildProcessObj>(process) {
        if child.current_exit_code().is_some() {
            // Wine 12 server/process.c releases process->idle_event on process
            // exit and tests/msg.c verifies WaitForInputIdle returns WAIT_FAILED
            // once the child has already terminated.
            set_error(ERROR_NOT_GUI_PROCESS);
            return WAIT_FAILED;
        }
        log::warn!(
            "WaitForInputIdle: child process {} does not share its USER idle event",
            child.pid
        );
        set_error(e::NOT_SUPPORTED);
    } else {
        set_error(err::ERROR_INVALID_HANDLE);
    }
    WAIT_FAILED
}

pub unsafe extern "win64" fn WaitForInputIdle(process: HANDLE, timeout: u32) -> u32 {
    wait_for_input_idle(process, timeout, FALSE)
}

/// The obsolete 16-bit size hint has no effect on a dynamically grown queue.
pub unsafe extern "win64" fn SetMessageQueue(_size: i32) -> BOOL {
    current_queue();
    TRUE
}

// user32.spec #2541 (NONAME), NtUserGetQueueStatusReadonly.
// Same status bitmask as GetQueueStatus without clearing the wake flags.
pub(crate) unsafe extern "win64" fn get_queue_status_readonly(flags: u32) -> u32 {
    queue_status(flags, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_handle_and_manual_reset_idle_event() {
        unsafe {
            assert_eq!(WaitForInputIdle(std::ptr::null_mut(), 0), WAIT_FAILED);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(wait_for_input_idle(0xdeadusize as HANDLE, 0, TRUE), WAIT_FAILED);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SetMessageQueue(0), TRUE);
        }
        let event = Arc::new(handles::Event::new(true, false, None));
        assert_eq!(wait(event.clone(), 0, FALSE), WAIT_TIMEOUT);
        let signal = event.clone();
        current_queue().call(move || signal.set());
        assert_eq!(wait(event.clone(), 500, FALSE), 0);
        assert_eq!(wait(event.clone(), 0, FALSE), 0);
        assert_eq!(wait(event, 0, TRUE), 1);
    }

    #[test]
    fn get_queue_status_readonly_preserves_wake_bits() {
        std::thread::spawn(|| unsafe {
            assert_eq!(get_queue_status_readonly(0xFFFF_FFFF), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_FLAGS);
            let tid = crate::teb::thread_id();
            let _queue = current_queue();
            assert_eq!(PostThreadMessageW(tid, wm::USER + 7, 1, 2), TRUE);
            let expected = (QS_POSTMESSAGE << 16) | QS_POSTMESSAGE;
            assert_eq!(get_queue_status_readonly(QS_POSTMESSAGE), expected);
            assert_eq!(get_queue_status_readonly(QS_POSTMESSAGE), expected);
            assert_eq!(GetQueueStatus(QS_POSTMESSAGE), expected);
            assert_eq!(get_queue_status_readonly(QS_POSTMESSAGE), QS_POSTMESSAGE << 16);
            let mut m = MSG::default();
            assert_eq!(PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE), TRUE);
            assert_eq!(get_queue_status_readonly(QS_POSTMESSAGE), 0);
        })
        .join()
        .unwrap();
    }
}
