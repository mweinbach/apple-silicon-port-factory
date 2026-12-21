//! Serialize the iOS scene transition with the actual driver calls, including
//! async commit workers. Never hold the gate while waiting for GPU completion.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Condvar, Mutex, MutexGuard,
};

static ACTIVE: Mutex<bool> = Mutex::new(false);
static RESUME: Condvar = Condvar::new();
static PRESENTED: AtomicBool = AtomicBool::new(false);

pub fn set_active(active: bool) {
    *ACTIVE.lock().unwrap() = active;
    if active {
        RESUME.notify_all();
    }
}

pub fn enter() -> MutexGuard<'static, bool> {
    RESUME
        .wait_while(ACTIVE.lock().unwrap(), |active| !*active)
        .unwrap()
}

pub fn presented() {
    PRESENTED.store(true, Ordering::Release);
}

pub fn has_frame() -> bool {
    PRESENTED.load(Ordering::Acquire)
}

// Metal 4 has commit feedback instead of MTLCommandBuffer.waitUntilScheduled.
// Track completions independently of the submission lock so a callback can
// finish even if the driver invokes it synchronously.
static IN_FLIGHT: Mutex<usize> = Mutex::new(0);
static DRAINED: Condvar = Condvar::new();

#[cfg(target_os = "ios")]
pub fn track(options: &objc2_metal::MTL4CommitOptions) {
    use objc2::runtime::ProtocolObject;
    use objc2_metal::MTL4CommitFeedback;
    *IN_FLIGHT.lock().unwrap() += 1;
    let done = block2::RcBlock::new(
        |_: std::ptr::NonNull<ProtocolObject<dyn MTL4CommitFeedback>>| {
            completed();
        },
    );
    unsafe { options.addFeedbackHandler(&*done as *const _ as *mut _) };
}

#[cfg(any(target_os = "ios", test))]
fn completed() {
    let mut count = IN_FLIGHT.lock().unwrap();
    *count -= 1;
    if *count == 0 {
        DRAINED.notify_all();
    }
}

pub fn drain() -> bool {
    let (count, _) = DRAINED
        .wait_timeout_while(
            IN_FLIGHT.lock().unwrap(),
            std::time::Duration::from_millis(500),
            |n| *n != 0,
        )
        .unwrap();
    *count == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_submission_until_foreground() {
        set_active(false);
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _guard = enter();
            presented();
            tx.send(()).unwrap();
        });
        assert!(rx
            .recv_timeout(std::time::Duration::from_millis(20))
            .is_err());
        set_active(true);
        worker.join().unwrap();
        assert!(has_frame());
        *IN_FLIGHT.lock().unwrap() += 1;
        let completion = std::thread::spawn(completed);
        assert!(drain());
        completion.join().unwrap();
    }
}
