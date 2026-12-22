//! Serialize the iOS scene transition with the actual driver calls, including
//! async commit workers. Never hold the gate while waiting for GPU completion.
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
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
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static DRAIN_WAITERS: AtomicUsize = AtomicUsize::new(0);
static DRAIN_LOCK: Mutex<()> = Mutex::new(());
static DRAINED: Condvar = Condvar::new();

#[cfg(target_os = "ios")]
pub fn begin_flight() {
    IN_FLIGHT.fetch_add(1, Ordering::AcqRel);
}

#[cfg(target_os = "ios")]
pub fn track(options: &objc2_metal::MTL4CommitOptions) {
    use objc2::runtime::ProtocolObject;
    use objc2_metal::MTL4CommitFeedback;
    begin_flight();
    let done = block2::RcBlock::new(
        |_: std::ptr::NonNull<ProtocolObject<dyn MTL4CommitFeedback>>| {
            end_flight();
        },
    );
    unsafe { options.addFeedbackHandler(&*done as *const _ as *mut _) };
}

#[cfg(any(target_os = "ios", test))]
pub fn end_flight() {
    if IN_FLIGHT.fetch_sub(1, Ordering::SeqCst) == 1 && DRAIN_WAITERS.load(Ordering::SeqCst) != 0 {
        let _g = DRAIN_LOCK.lock().unwrap();
        DRAINED.notify_all();
    }
}

pub fn drain() -> bool {
    if IN_FLIGHT.load(Ordering::Acquire) == 0 {
        return true;
    }
    DRAIN_WAITERS.fetch_add(1, Ordering::SeqCst);
    let guard = DRAIN_LOCK.lock().unwrap();
    let (_guard, _) = DRAINED
        .wait_timeout_while(guard, std::time::Duration::from_millis(500), |_| {
            IN_FLIGHT.load(Ordering::SeqCst) != 0
        })
        .unwrap();
    DRAIN_WAITERS.fetch_sub(1, Ordering::Relaxed);
    IN_FLIGHT.load(Ordering::Acquire) == 0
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
        IN_FLIGHT.fetch_add(1, Ordering::AcqRel);
        let completion = std::thread::spawn(end_flight);
        assert!(drain());
        completion.join().unwrap();
    }
}
