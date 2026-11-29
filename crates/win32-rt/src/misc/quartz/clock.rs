// Ported from Wine 11.23 dlls/quartz/systemclock.c (LGPL-2.1-or-later)
//! `CLSID_SystemClock`: monotonic 100ns `IReferenceClock` with real one-shot
//! (`AdviseTime`) and periodic (`AdvisePeriodic`) Win32 event/semaphore wakeups.

use super::abi::IID_IReferenceClock;
use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, Guid};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

static CLOCK_EPOCH: OnceLock<Instant> = OnceLock::new();
static NEXT_COOKIE: AtomicUsize = AtomicUsize::new(1);

/// Current monotonic reference time in 100-nanosecond ticks.
pub fn current_ref_time_100ns() -> i64 {
    let epoch = CLOCK_EPOCH.get_or_init(Instant::now);
    let nanos = epoch.elapsed().as_nanos();
    // Anchor slightly above zero (10ms) like Win32 timeGetTime()*10000 so time is strictly > 0.
    100_000i64.saturating_add((nanos / 100) as i64)
}

#[derive(Clone, Copy)]
struct AdviseEntry {
    cookie: usize,
    handle: usize,
    due_time: i64,
    period: i64, // 0 => one-shot event, >0 => periodic semaphore
}

struct AdviseQueue {
    stopped: bool,
    entries: Vec<AdviseEntry>,
}

struct SystemClockInner {
    last_time: Mutex<i64>,
    shared: Arc<(Mutex<AdviseQueue>, Condvar)>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for SystemClockInner {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.shared;
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            q.stopped = true;
            q.entries.clear();
            cv.notify_all();
        }
        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

impl SystemClockInner {
    fn now(&self) -> i64 {
        let cur = current_ref_time_100ns();
        let mut last = self.last_time.lock().unwrap_or_else(|e| e.into_inner());
        let mono = cur.max(*last);
        *last = mono;
        mono
    }

    fn ensure_thread(&self) {
        let mut th = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        if th.is_some() {
            return;
        }
        let shared = Arc::clone(&self.shared);
        let builder = std::thread::Builder::new().name("quartz-sysclock".to_string());
        if let Ok(handle) = builder.spawn(move || advise_thread_loop(shared)) {
            *th = Some(handle);
        }
    }
}

fn advise_thread_loop(shared: Arc<(Mutex<AdviseQueue>, Condvar)>) {
    let (lock, cv) = &*shared;
    loop {
        let mut to_fire_events: Vec<usize> = Vec::new();
        let mut to_fire_sems: Vec<usize> = Vec::new();
        let wait_dur: Option<Duration>;

        {
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            if q.stopped {
                return;
            }
            let now = current_ref_time_100ns();
            let mut min_due: Option<i64> = None;
            let mut i = 0;
            while i < q.entries.len() {
                if q.entries[i].due_time <= now {
                    let e = q.entries[i];
                    if e.period > 0 {
                        to_fire_sems.push(e.handle);
                        let steps = ((now - e.due_time) / e.period) + 1;
                        q.entries[i].due_time = e.due_time.saturating_add(steps * e.period);
                        let next_due = q.entries[i].due_time;
                        min_due = Some(min_due.map_or(next_due, |m| m.min(next_due)));
                        i += 1;
                    } else {
                        to_fire_events.push(e.handle);
                        q.entries.remove(i);
                    }
                } else {
                    let due = q.entries[i].due_time;
                    min_due = Some(min_due.map_or(due, |m| m.min(due)));
                    i += 1;
                }
            }
            wait_dur = min_due.map(|d| {
                let rem_100ns = (d - now).max(1) as u64;
                Duration::from_nanos(rem_100ns.saturating_mul(100))
            });
            // If we have handles to signal, drop lock first before calling Win32 sync APIs.
            if to_fire_events.is_empty() && to_fire_sems.is_empty() {
                if let Some(dur) = wait_dur {
                    let _ = cv.wait_timeout(q, dur).unwrap_or_else(|e| e.into_inner());
                } else {
                    drop(cv.wait(q).unwrap_or_else(|e| e.into_inner()));
                }
                continue;
            }
        }

        // Fire Win32 event/semaphore handles outside the lock.
        unsafe {
            for h in to_fire_events {
                if h != 0 {
                    crate::kernel32::threads::SetEvent(h as HANDLE);
                }
            }
            for h in to_fire_sems {
                if h != 0 {
                    crate::kernel32::threads::ReleaseSemaphore(h as HANDLE, 1, std::ptr::null_mut());
                }
            }
        }
    }
}

unsafe extern "win64" fn clock_qi(
    this: *mut ComObj<SystemClockInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IReferenceClock])
}

unsafe extern "win64" fn clock_get_time(
    this: *mut ComObj<SystemClockInner>,
    p_time: *mut i64,
) -> HRESULT {
    if p_time.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let t = ComObj::inner(this).now();
    std::ptr::write_unaligned(p_time, t);
    S_OK
}

unsafe extern "win64" fn clock_advise_time(
    this: *mut ComObj<SystemClockInner>,
    base_time: i64,
    stream_time: i64,
    h_event: HANDLE,
    pdw_cookie: *mut usize,
) -> HRESULT {
    if pdw_cookie.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_cookie, 0);
    if this.is_null() || h_event.is_null() {
        return E_INVALIDARG;
    }
    let Some(due_time) = base_time.checked_add(stream_time) else {
        return E_INVALIDARG;
    };
    if due_time < 0 {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let now = inner.now();
    let cookie = NEXT_COOKIE.fetch_add(1, Ordering::Relaxed);
    std::ptr::write_unaligned(pdw_cookie, cookie);

    if due_time <= now {
        crate::kernel32::threads::SetEvent(h_event);
        return S_OK;
    }

    {
        let (lock, cv) = &*inner.shared;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        q.entries.push(AdviseEntry {
            cookie,
            handle: h_event as usize,
            due_time,
            period: 0,
        });
        cv.notify_all();
    }
    inner.ensure_thread();
    S_OK
}

unsafe extern "win64" fn clock_advise_periodic(
    this: *mut ComObj<SystemClockInner>,
    start_time: i64,
    period_time: i64,
    h_semaphore: HANDLE,
    pdw_cookie: *mut usize,
) -> HRESULT {
    if pdw_cookie.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_cookie, 0);
    if this.is_null() || h_semaphore.is_null() || start_time < 0 || period_time <= 0 {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let cookie = NEXT_COOKIE.fetch_add(1, Ordering::Relaxed);
    std::ptr::write_unaligned(pdw_cookie, cookie);

    {
        let (lock, cv) = &*inner.shared;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        q.entries.push(AdviseEntry {
            cookie,
            handle: h_semaphore as usize,
            due_time: start_time,
            period: period_time,
        });
        cv.notify_all();
    }
    inner.ensure_thread();
    S_OK
}

unsafe extern "win64" fn clock_unadvise(
    this: *mut ComObj<SystemClockInner>,
    dw_cookie: usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let (lock, cv) = &*inner.shared;
    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
    let before = q.entries.len();
    q.entries.retain(|e| e.cookie != dw_cookie);
    if q.entries.len() != before {
        cv.notify_all();
        S_OK
    } else {
        S_FALSE
    }
}

fn system_clock_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            clock_qi as *const () as usize,
            com_add_ref::<SystemClockInner> as *const () as usize,
            com_release::<SystemClockInner> as *const () as usize,
            clock_get_time as *const () as usize,
            clock_advise_time as *const () as usize,
            clock_advise_periodic as *const () as usize,
            clock_unadvise as *const () as usize,
        ]
    })
}

pub unsafe fn create_system_clock(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        system_clock_vtable(),
        SystemClockInner {
            last_time: Mutex::new(current_ref_time_100ns()),
            shared: Arc::new((
                Mutex::new(AdviseQueue {
                    stopped: false,
                    entries: Vec::new(),
                }),
                Condvar::new(),
            )),
            thread: Mutex::new(None),
        },
    );
    let hr = clock_qi(obj, iid, out);
    ComObj::release(obj);
    hr
}
