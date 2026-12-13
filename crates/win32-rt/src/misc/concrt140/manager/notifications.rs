//! Fixed-concurrency IScheduler notifications (MSVC concrtrm.h).
//! The external level excludes subscriptions owned by the scheduler
//! receiving the callback. Only the transition through zero matters.
//! Pin each reported root until the callback returns, even if the
//! scheduler synchronously returns an interface to the manager.

use super::{state, Kind, State, CHANGED};

struct Change {
    proxy: usize,
    scheduler: usize,
    method: usize,
    roots: Vec<usize>,
}

impl State {
    fn next_change(&mut self) -> Option<Change> {
        for (&address, proxy) in &mut self.proxies {
            let Some(methods) = proxy.observers else {
                continue;
            };
            if proxy.delivering.is_some() || !proxy.requested {
                continue;
            }
            let mut external = 0usize;
            for r in self.resources.values() {
                if r.proxy != address
                    && r.subscribed
                    && self
                        .managers
                        .get(&proxy.manager)
                        .is_some_and(|manager| manager.proxies.contains(&r.proxy))
                {
                    external |= 1usize << r.processor;
                }
            }
            let mut changed = Vec::new();
            let mut batch = None;
            for (&id, r) in &mut self.resources {
                if r.proxy != address || r.retiring || !matches!(r.kind, Kind::Root(_)) {
                    continue;
                }
                let busy = external & (1usize << r.processor) != 0;
                if r.observed == Some(busy) || batch.is_some_and(|state| state != busy) {
                    continue;
                }
                batch = Some(busy);
                r.observed = Some(busy);
                changed.push(id);
            }
            if let Some(busy) = batch {
                proxy.delivering = Some(std::thread::current().id());
                return Some(Change {
                    proxy: address,
                    scheduler: proxy.scheduler,
                    method: methods[usize::from(busy)],
                    roots: changed,
                });
            }
        }
        None
    }

    pub(super) fn finish_delivery(&mut self, proxy: usize) {
        if let Some(owner) = self.proxies.get_mut(&proxy) {
            owner.delivering = None;
        }
        self.resources
            .retain(|_, r| r.proxy != proxy || !r.retiring || r.worker.is_some());
        CHANGED.notify_all();
    }
}

pub(super) fn publish() {
    loop {
        let next = state().next_change();
        let Some(mut change) = next else { break };
        unsafe {
            crate::call_guest8(
                change.method,
                change.scheduler as u64,
                change.roots.as_mut_ptr() as u64,
                change.roots.len() as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
        state().finish_delivery(change.proxy);
    }
}
