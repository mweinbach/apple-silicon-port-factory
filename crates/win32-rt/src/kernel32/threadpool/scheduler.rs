//! Dynamic pool workers for both native Tp* and Win32 callbacks.
//!
//! Pool ownership, callback priorities, stack defaults and worker bounds
//! follow Wine 12.0-rc2 dlls/ntdll/threadpool.c and its threadpool tests,
//! Copyright 2006 Robert Shearman, 2014-2016 Sebastian Lackner.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{objects::Objects, Job, Pending, MAX_POOL_WORKERS, OVERFLOW_IDLE_TIMEOUT};
use crate::kernel32::{memory, process};
use crate::types::{err, BOOL, FALSE, NTSTATUS, TRUE};
use crate::{ntdll, teb, thread};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

static POOLS: Objects<Pool> = Objects::new();

struct State {
    queues: [VecDeque<(usize, Job)>; 3],
    total: usize,
    running: usize,
    minimum: usize,
    maximum: usize,
    objects: usize,
    closing: bool,
    stack: Option<(usize, usize)>,
}

impl State {
    fn queued(&self) -> usize {
        self.queues.iter().map(VecDeque::len).sum()
    }

    fn floor(&self) -> usize {
        self.minimum.max(usize::from(self.objects != 0))
    }
}

struct Pool {
    state: Mutex<State>,
    cv: Condvar,
}

impl Pool {
    fn new(minimum: usize, stack: Option<(usize, usize)>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                queues: Default::default(),
                total: 0,
                running: 0,
                minimum,
                maximum: MAX_POOL_WORKERS,
                objects: 0,
                closing: false,
                stack,
            }),
            cv: Condvar::new(),
        })
    }

    fn worker(&self) {
        let mut st = self.state.lock().unwrap();
        loop {
            if st.total > st.maximum || (st.closing && st.total > st.floor() && st.queued() == 0) {
                break;
            }
            if let Some((_, job)) = st.queues.iter_mut().find_map(VecDeque::pop_front) {
                st.running += 1;
                drop(st);
                job();
                st = self.state.lock().unwrap();
                st.running -= 1;
                continue;
            }
            if st.total > st.floor() {
                let (locked, timeout) = self.cv.wait_timeout(st, OVERFLOW_IDLE_TIMEOUT).unwrap();
                st = locked;
                if timeout.timed_out() && st.queued() == 0 && st.total > st.floor() {
                    break;
                }
            } else {
                st = self.cv.wait(st).unwrap();
            }
        }
        st.total -= 1;
        self.cv.notify_all();
    }

    fn spawn(self: &Arc<Self>, st: &mut State) -> bool {
        // Darwin maps a demand-paged stack. Satisfy both requested limits
        // subject to the runtime's existing per-thread minimum and guard.
        let (reserve, commit) = st.stack.unwrap_or_default();
        let size = reserve.max(commit);
        if size > isize::MAX as usize - 0x8000 {
            return false;
        }
        let pool = self.clone();
        let result = thread::spawn(
            Box::new(move || {
                pool.worker();
                0
            }),
            size,
            false,
            false,
        );
        match result {
            Ok(_) => {
                st.total += 1;
                true
            }
            Err(error) => {
                log::error!("thread pool: cannot spawn worker: {error}");
                false
            }
        }
    }
}

fn default_pool() -> &'static Arc<Pool> {
    static DEFAULT: OnceLock<Arc<Pool>> = OnceLock::new();
    DEFAULT.get_or_init(|| {
        let minimum = crate::process::num_cpus().clamp(2, 8) as usize;
        let pool = Pool::new(minimum, None);
        let mut st = pool.state.lock().unwrap();
        for _ in 0..minimum {
            if !pool.spawn(&mut st) {
                break;
            }
        }
        drop(st);
        pool
    })
}

// A binding keeps a worker available while callbacks can still be posted.
// Closing the public pool token rejects new bindings. Attached objects keep
// their scheduler until both their public and callback references are gone.
struct Binding(Arc<Pool>);

impl Drop for Binding {
    fn drop(&mut self) {
        let mut st = self.0.state.lock().unwrap();
        st.objects -= 1;
        if st.objects == 0 {
            self.0.cv.notify_all();
        }
    }
}

#[derive(Clone)]
pub(super) struct Route {
    binding: Option<Arc<Binding>>,
    priority: usize,
}

impl Default for Route {
    fn default() -> Self {
        Self {
            binding: None,
            priority: 1,
        }
    }
}

impl Route {
    pub(super) fn from_env(pool: *mut c_void, priority: u32) -> Result<Self, u32> {
        if priority > 2 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let binding = if pool.is_null() {
            None
        } else {
            let p = POOLS.pin(pool.cast()).ok_or(err::ERROR_INVALID_HANDLE)?;
            let mut st = p.state.lock().unwrap();
            if st.closing {
                return Err(err::ERROR_INVALID_HANDLE);
            }
            if st.total == 0 && !p.spawn(&mut st) {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            st.objects += 1;
            drop(st);
            Some(Arc::new(Binding(p)))
        };
        Ok(Self {
            binding,
            priority: priority as usize,
        })
    }

    fn pool(&self) -> &Arc<Pool> {
        match &self.binding {
            Some(binding) => &binding.0,
            None => default_pool(),
        }
    }

    pub(super) fn enqueue(&self, owner: usize, job: Job, admit: impl FnOnce() -> bool) -> bool {
        let pool = self.pool();
        let mut st = pool.state.lock().unwrap();
        if st.total == 0 && !pool.spawn(&mut st) {
            return false;
        }
        // Publish automatic cleanup membership atomically with admission.
        if !admit() {
            return false;
        }
        st.queues[self.priority].push_back((owner, job));
        if st.queued() > st.total - st.running && st.total < st.maximum {
            pool.spawn(&mut st);
        }
        pool.cv.notify_one();
        true
    }

    pub(super) fn remove_queued(&self, owner: usize, cancel_reservations: impl FnOnce()) -> usize {
        let mut st = self.pool().state.lock().unwrap();
        // Serialized with admission. Also cancel timer/wait callbacks that
        // were marked ready before this lock but have yet to enter a queue.
        cancel_reservations();
        let queue = &mut st.queues[self.priority];
        let before = queue.len();
        queue.retain(|(key, _)| *key != owner);
        before - queue.len()
    }

    pub(super) fn cancel(&self, owner: usize, pending: &Pending) -> usize {
        let removed = self.remove_queued(owner, || pending.cancel_reservations());
        if removed != 0 {
            pending.sub(removed);
        }
        removed
    }

    pub(super) fn may_run_long(&self) -> NTSTATUS {
        let pool = self.pool();
        let mut st = pool.state.lock().unwrap();
        if st.running < st.total {
            ntdll::STATUS_SUCCESS
        } else if st.total >= st.maximum {
            0xc000_0129u32 as NTSTATUS // STATUS_TOO_MANY_THREADS
        } else if pool.spawn(&mut st) {
            ntdll::STATUS_SUCCESS
        } else {
            ntdll::STATUS_NO_MEMORY
        }
    }
}

pub(super) fn create_pool() -> *mut c_void {
    POOLS
        .publish(&Pool::new(0, process::process_stack_sizes()))
        .cast()
}

pub(super) fn close_pool(ptr: *mut c_void) {
    if let Some(pool) = POOLS.retire(ptr as usize) {
        let mut st = pool.state.lock().unwrap();
        st.closing = true;
        st.minimum = 0;
        pool.cv.notify_all();
    }
}

pub(crate) fn pin_pool(ptr: *mut c_void) -> Option<impl Sized> {
    POOLS.pin(ptr.cast())
}

pub(super) fn set_maximum(ptr: *mut c_void, n: u32) {
    if let Some(pool) = POOLS.pin(ptr.cast()) {
        let mut st = pool.state.lock().unwrap();
        // Retain the runtime worker ceiling used by the default pool.
        st.maximum = (n as usize).clamp(1, MAX_POOL_WORKERS);
        st.minimum = st.minimum.min(st.maximum);
        pool.cv.notify_all();
    }
}

pub(super) fn set_minimum(ptr: *mut c_void, n: u32) -> BOOL {
    let Some(pool) = POOLS.pin(ptr.cast()) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let mut st = pool.state.lock().unwrap();
    if st.closing {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let minimum = n as usize;
    if minimum > MAX_POOL_WORKERS {
        teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    while st.total < minimum {
        if !pool.spawn(&mut st) {
            teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
    }
    st.minimum = minimum;
    st.maximum = st.maximum.max(minimum);
    pool.cv.notify_all();
    TRUE
}

pub(crate) unsafe fn pool_stack_info(ptr: *mut c_void, info: *mut usize, set: bool) -> NTSTATUS {
    let mut raw = [0u8; 16];
    if info.is_null() || !memory::guest_io_accessible(info as usize, raw.len(), !set) {
        return ntdll::STATUS_INVALID_PARAMETER;
    }
    let Some(pool) = POOLS.pin(ptr.cast()) else {
        return ntdll::STATUS_INVALID_HANDLE;
    };
    if set {
        // The API records unrounded bytes. Limits apply at thread creation.
        if memory::read_guest_io_bytes(info.cast(), &mut raw).is_err() {
            return ntdll::STATUS_INVALID_PARAMETER;
        }
        let reserve = usize::from_le_bytes(raw[..8].try_into().unwrap());
        let commit = usize::from_le_bytes(raw[8..].try_into().unwrap());
        pool.state.lock().unwrap().stack = Some((reserve, commit));
        return ntdll::STATUS_SUCCESS;
    }
    let stack = pool.state.lock().unwrap().stack;
    let Some((reserve, commit)) = stack else {
        // An embedding without a guest PE cannot supply linker defaults.
        log::warn!("QueryThreadpoolStackInformation has no guest image stack defaults");
        return ntdll::STATUS_NOT_SUPPORTED;
    };
    raw[..8].copy_from_slice(&reserve.to_le_bytes());
    raw[8..].copy_from_slice(&commit.to_le_bytes());
    if memory::write_guest_io_bytes(info.cast(), &raw).is_err() {
        return ntdll::STATUS_INVALID_PARAMETER;
    }
    ntdll::STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn custom_stack_is_stored_exactly_and_checked_when_spawning() {
        let pool = create_pool();
        let mut raw = [0xabu8; 18];
        unsafe {
            let data = raw.as_mut_ptr().add(1).cast::<usize>();
            data.write_unaligned(usize::MAX);
            data.add(1).write_unaligned(1);
            assert_eq!(pool_stack_info(pool, data, true), ntdll::STATUS_SUCCESS);
            assert_eq!(set_minimum(pool, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            data.write_unaligned(0);
            data.add(1).write_unaligned(0);
            assert_eq!(pool_stack_info(pool, data, false), ntdll::STATUS_SUCCESS);
            assert_eq!(data.read_unaligned(), usize::MAX);
            assert_eq!(data.add(1).read_unaligned(), 1);
            assert_eq!((raw[0], raw[17]), (0xab, 0xab));
            assert_eq!(
                pool_stack_info(pool, std::ptr::null_mut(), false),
                ntdll::STATUS_INVALID_PARAMETER
            );
            close_pool(pool);
            assert_eq!(
                pool_stack_info(pool, data, false),
                ntdll::STATUS_INVALID_HANDLE
            );
            assert_eq!(set_minimum(pool, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn priority_and_shutdown_respect_a_single_worker_and_live_owners() {
        let ptr = create_pool();
        let pool = POOLS.pin(ptr.cast()).unwrap();
        set_maximum(ptr, 0);
        assert_eq!(set_minimum(ptr, 1), TRUE);
        assert_eq!(set_minimum(ptr, u32::MAX), FALSE);
        assert!(Route::from_env(ptr, 3).is_err());
        let high = Route::from_env(ptr, 0).unwrap();
        let medium = Route::from_env(ptr, 1).unwrap();
        let low = Route::from_env(ptr, 2).unwrap();
        let (started, entered) = mpsc::channel();
        let (unblock, blocked) = mpsc::channel();
        let (done, events) = mpsc::channel();
        let timeout = Duration::from_secs(5);
        assert!(medium.enqueue(
            1,
            Box::new(move || {
                let _ = started.send(());
                let _ = blocked.recv_timeout(timeout);
            }),
            || true
        ));
        entered.recv_timeout(timeout).unwrap();
        for (owner, route) in [(2, &low), (3, &high), (4, &medium), (5, &high)] {
            let notify = done.clone();
            assert!(route.enqueue(
                owner,
                Box::new(move || {
                    let _ = notify.send(owner);
                }),
                || true
            ));
        }
        close_pool(ptr);
        assert!(pin_pool(ptr).is_none());
        assert!(Route::from_env(ptr, 0).is_err());
        assert_eq!(pool.state.lock().unwrap().total, 1);
        unblock.send(()).unwrap();
        for expected in [3, 5, 4, 2] {
            assert_eq!(events.recv_timeout(timeout).unwrap(), expected);
        }
        drop((low, medium, high));
        let state = pool.state.lock().unwrap();
        let (state, _) = pool
            .cv
            .wait_timeout_while(state, timeout, |s| s.total != 0)
            .unwrap();
        assert_eq!((state.objects, state.total, state.queued()), (0, 0, 0));
    }
}
