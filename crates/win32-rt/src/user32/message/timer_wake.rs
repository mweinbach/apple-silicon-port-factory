//! USER timers are synthesized by the owner's pump, but their deadlines
//! must also wake a caller waiting directly on the queue's input event.
use super::{handles, now_ms, queues, Ordering, QState, Queue, QS_TIMER};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

static WORKER: OnceLock<thread::Thread> = OnceLock::new();

pub(super) fn start() -> bool {
    static START: Mutex<()> = Mutex::new(());
    if WORKER.get().is_some() {
        return true;
    }
    let _guard = crate::thread::defer_lock(&START);
    if WORKER.get().is_none() {
        let Ok(worker) = thread::Builder::new().name("USER timers".into()).spawn(run) else {
            return false;
        };
        let _ = WORKER.set(worker.thread().clone());
    }
    true
}

pub(super) fn changed() {
    if let Some(worker) = WORKER.get() {
        worker.unpark();
    }
}

// Each deadline generates a single change bit, even if the application
// observes it without removing WM_TIMER. Removal arms the next interval.
pub(super) fn expire(q: &Queue, st: &mut QState, now: u64) -> bool {
    let mut fired = false;
    for t in &mut st.timers {
        if !t.notified && t.due <= now {
            t.notified = true;
            t.change_pending = true;
            fired = true;
        }
    }
    if fired {
        q.set_wake_bits(st, QS_TIMER);
    }
    fired
}

fn run() {
    loop {
        // Never retain the registry while acquiring the kernel wait lock.
        // The worker owns no window, timer, or handle between scans.
        let snapshot: Vec<_> = crate::thread::defer_lock(queues())
            .values()
            .cloned()
            .collect();
        let mut due = None;
        for q in snapshot {
            let guard = handles::wait_lock();
            if !q.owner_attached.load(Ordering::Acquire) {
                continue;
            }
            let st = q.st.get(&guard);
            if st.timers.is_empty() {
                continue;
            }
            let fired = expire(&q, st, now_ms());
            for t in st.timers.iter().filter(|t| !t.notified) {
                due = Some(due.map_or(t.due, |d: u64| d.min(t.due)));
            }
            drop(guard);
            if fired {
                q.notify_dispatch();
            }
        }
        match due {
            Some(d) => thread::park_timeout(Duration::from_millis(d.saturating_sub(now_ms()))),
            None => thread::park(),
        }
    }
}
