//! Owner-thread rendezvous for DDEML transactions. Reuse the sent-message
//! wait primitive so two owner queues can synchronously dispatch to each
//! other. An in-flight delivery owns every byte of its request and reply.

use super::*;

#[derive(Clone)]
pub(in crate::user32) struct OwnerSignal(Arc<Reply>);

impl OwnerSignal {
    pub(in crate::user32) fn new() -> Self {
        Self(Arc::new(Reply {
            callback: None,
            result: Guarded::new(None),
            obj_id: crate::wait_trace::next_object_id(),
            last_signal: crate::wait_trace::LastSignalStamp::new(),
        }))
    }

    pub(in crate::user32) fn notify(self) {
        complete_reply(self.0, 1, None);
    }

    pub(in crate::user32) fn wait(&self, tid: u32, timeout_ms: u32) -> bool {
        let mine = current_queue();
        let objects: [Arc<dyn KObject>; 2] = [
            self.0.clone(),
            Arc::new(QueueWaiter {
                q: mine.clone(),
                mask: QS_SENDMESSAGE,
                any_available: true,
                wait_for_attach: false,
            }),
        ];
        let deadline = now_ms().saturating_add(timeout_ms as u64);
        loop {
            if self.0.result.get(&handles::wait_lock()).is_some() {
                return true;
            }
            if !thread_alive(tid) {
                return false;
            }
            let left = deadline.saturating_sub(now_ms());
            if left == 0 {
                return false;
            }
            if !process_sent(&mine) {
                let _ = handles::wait_for(&objects, false, left.min(250) as u32, false);
            }
        }
    }

    /// Cancel unstarted work on expiry. The queue may still contain the
    /// lightweight envelope but no longer holds any captured arguments.
    pub(in crate::user32) fn call<T: Send + 'static>(
        tid: u32,
        timeout_ms: u32,
        run: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        if tid == crate::teb::thread_id() {
            return Some(run());
        }
        let queue = queue_of(tid)?;
        let request = Arc::new(Mutex::new(Some(run)));
        let result = Arc::new(Mutex::new(None));
        let signal = Self::new();
        let (work, reply, done) = (request.clone(), result.clone(), signal.clone());
        queue.call(move || {
            let Some(run) = work.lock().unwrap().take() else {
                return;
            };
            let _source = SourceScope::enter([0, 0]);
            let value = run();
            *reply.lock().unwrap() = Some(value);
            done.notify();
        });
        if !signal.wait(tid, timeout_ms) {
            let abandoned = request.lock().unwrap().take();
            drop(abandoned);
            return None;
        }
        let value = result.lock().unwrap().take();
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn owner_rendezvous_pumps_nested_calls_and_cancels_before_start() {
        let own_tid = current_queue().tid;
        let (tx, rx) = mpsc::channel();
        let (go, wait) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let queue = current_queue();
            tx.send(queue.tid).unwrap();
            wait.recv().unwrap();
            let deadline = now_ms() + 4000;
            while now_ms() < deadline {
                if process_sent(&queue) && wait.try_recv().is_ok() {
                    return;
                }
                if wait.try_recv().is_ok() {
                    return;
                }
                std::thread::yield_now();
            }
        });
        let tid = rx.recv().unwrap();
        let (out, abandoned) = mpsc::channel::<()>();
        let expired = OwnerSignal::call(tid, 1, move || out.send(()).unwrap());
        assert_eq!(expired, None);
        assert!(matches!(
            abandoned.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        go.send(()).unwrap();
        let answer = OwnerSignal::call(tid, 3000, move || {
            (
                crate::teb::thread_id(),
                OwnerSignal::call(own_tid, 2000, crate::teb::thread_id),
            )
        });
        assert_eq!(answer, Some((tid, Some(own_tid))));
        go.send(()).unwrap();
        worker.join().unwrap();
    }
}
