//! A producer or recovery can be followed by another admission while the
//! GPU is still busy. The private queue event waits for *both* all physical
//! results and the ordered reports. Neither callback ever waits on the other.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

type Finish = Box<dyn FnOnce(bool) + Send>;

pub(super) struct Join(Mutex<State>);
struct State {
    remaining: usize,
    success: bool,
    finish: Option<Finish>,
}

impl Join {
    pub(super) fn new(count: usize) -> Arc<Self> {
        Arc::new(Self(Mutex::new(State {
            remaining: count,
            success: true,
            finish: None,
        })))
    }
    pub(super) fn vote(self: &Arc<Self>) -> Arc<Vote> {
        Arc::new(Vote {
            join: self.clone(),
            done: AtomicBool::new(false),
        })
    }
    pub(super) fn ordered(self: &Arc<Self>, finish: Finish) {
        use dispatch2::{DispatchQoS, DispatchQueue, DispatchTime, GlobalQueueIdentifier};
        self.update(|s| s.finish = Some(finish));
        if self.0.lock().unwrap().finish.is_none() {
            return;
        }
        // The GPU-done event has already passed. There is no outstanding
        // guest wait to time out. Fail closed on missing driver diagnostics
        // instead of letting a stalled acknowledgement reach the GPU wait
        // timeout (observed around four seconds with validation enabled).
        let when = DispatchTime::try_from(std::time::Duration::from_secs(1)).unwrap();
        let q = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInteractive,
        ));
        let pending = self.clone();
        if q.after(when, move || {
            pending.missing();
        })
        .is_err()
        {
            self.missing();
        }
    }

    fn missing(&self) {
        let finish = self.0.lock().unwrap().finish.take();
        if let Some(f) = finish {
            f(false);
        }
    }
    fn update(&self, f: impl FnOnce(&mut State)) {
        let (finish, ok) = {
            let mut s = self.0.lock().unwrap();
            f(&mut s);
            if s.remaining != 0 {
                return;
            }
            (s.finish.take(), s.success)
        };
        if let Some(f) = finish {
            f(ok);
        }
    }
}

// One vote per logical recording, including each private bookend.
// Partial split success never makes a vote. Lost delivery fails the vote.
pub(super) struct Vote {
    join: Arc<Join>,
    done: AtomicBool,
}
impl Vote {
    pub(super) fn finish(&self, ok: bool) {
        if !self.done.swap(true, Ordering::AcqRel) {
            self.join.update(|s| {
                s.remaining -= 1;
                s.success &= ok;
            });
        }
    }
    pub(super) fn delivery(self: &Arc<Self>) -> Arc<Delivery> {
        Arc::new(Delivery {
            vote: self.clone(),
            received: AtomicBool::new(false),
        })
    }
}
pub(super) struct Delivery {
    vote: Arc<Vote>,
    received: AtomicBool,
}
impl Delivery {
    pub(super) fn received(&self, result: Option<bool>) {
        self.received.store(true, Ordering::Release);
        if let Some(ok) = result {
            self.vote.finish(ok);
        }
    }
}
impl Drop for Delivery {
    fn drop(&mut self) {
        if !self.received.load(Ordering::Acquire) {
            self.vote.finish(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    fn observe(j: &Arc<Join>) -> mpsc::Receiver<bool> {
        let (tx, rx) = mpsc::channel();
        j.ordered(Box::new(move |ok| tx.send(ok).unwrap()));
        rx
    }

    #[test]
    fn join_requires_every_recording_and_the_ordered_result() {
        // The middle recording is split. A partial delivery is never
        // evidence of the success of the whole recording.
        for ordered_first in [false, true] {
            for failed in [None, Some(0), Some(1), Some(2)] {
                let j = Join::new(3);
                let votes = [j.vote(), j.vote(), j.vote()];
                let early = ordered_first.then(|| observe(&j));
                votes[0].delivery().received(Some(failed != Some(0)));
                votes[1].delivery().received(None);
                votes[2].delivery().received(Some(failed != Some(2)));
                votes[2].finish(true);
                if let Some(rx) = &early {
                    assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
                }
                votes[1].delivery().received(Some(failed != Some(1)));
                let rx = early.unwrap_or_else(|| observe(&j));
                assert_eq!(rx.try_recv(), Ok(failed.is_none()));
                j.missing();
                assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
            }
        }
    }

    #[test]
    fn abandoned_feedback_and_expiry_fail_once() {
        let j = Join::new(1);
        let v = j.vote();
        let dropped = v.delivery();
        let second_owner = dropped.clone();
        let rx = observe(&j);
        drop(dropped);
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        drop(second_owner);
        assert_eq!(rx.try_recv(), Ok(false));
        v.finish(true);
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));

        // Exercise the actual deadline with a retained callback. It starts
        // only on the GPU-done report and cannot manufacture success.
        let j = Join::new(1);
        let late = j.vote().delivery();
        let rx = observe(&j);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(false));
        late.received(Some(true));
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn final_delivery_can_race_the_ordered_callback() {
        for ok in [true, false] {
            for _ in 0..32 {
                let j = Join::new(1);
                let last = j.vote().delivery();
                let rx = std::thread::scope(|scope| {
                    scope.spawn(move || last.received(Some(ok)));
                    observe(&j)
                });
                assert_eq!(rx.try_recv(), Ok(ok));
                assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
            }
        }
    }
}
