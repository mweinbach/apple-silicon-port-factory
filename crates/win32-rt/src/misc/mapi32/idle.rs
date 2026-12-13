//! MAPI idle routines. Wine 12.0-rc2 dlls/{mapi32,mapistub}/*.spec supply
//! the decorated names and ordinals (LGPL-2.1-or-later). Types and flags
//! follow mapiutil.h. Scheduling follows Microsoft Learn, FNIDLE,
//! MAPIInitIdle, FtgRegisterIdleRoutine and ChangeIdleRoutine.
//!
//! A single alarm thread wakes the initiating Win32 message queue. Only
//! that queue runs guest callbacks. The alarm has no guest code or data
//! pointers in flight, and shutdown invalidates already queued wakeups.

use super::*;
use crate::kernel32::time::interrupt_time_100ns;
use crate::misc::combase::interface::validate_function;
use crate::types::WAIT_TIMEOUT;
use crate::user32::{input::GetLastInputInfo, message};
use std::sync::{Arc, Condvar, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

const FIROWAIT: WORD = 0x0001;
const FIROINTERVAL: WORD = 0x0002;
const FIRODISABLED: WORD = 0x0020;
const FIRCPFN: WORD = 0x0001;
const FIRCPV: WORD = 0x0002;
const FIRCPRI: WORD = 0x0004;
const FIRCCSEC: WORD = 0x0008;
const FIRCIRO: WORD = 0x0010;
const TICKS_PER_CSEC: u64 = 100_000;

#[derive(Clone, Copy)]
struct Routine {
    tag: usize,
    callback: usize,
    context: usize,
    priority: i16,
    period: u64,
    options: WORD,
    started: u64,
    called: bool,
}

impl Routine {
    fn valid(&self) -> bool {
        if self.options & !(FIROWAIT | FIROINTERVAL | FIRODISABLED) != 0 {
            log::warn!(
                "MAPI idle routine: unsupported option bits {:#x}",
                self.options
            );
            return false;
        }
        self.priority != 0
            && matches!(
                self.options & (FIROWAIT | FIROINTERVAL),
                FIROWAIT | FIROINTERVAL
            )
            && validate_function(self.callback).is_ok()
    }

    fn deadline(&self, input: u64) -> u64 {
        if self.options & FIROWAIT != 0 {
            if self.called {
                return self.started.saturating_add(TICKS_PER_CSEC);
            }
            return self.started.max(input).saturating_add(self.period);
        }
        self.started.saturating_add(self.period)
    }

    fn enabled(&self) -> bool {
        self.options & FIRODISABLED == 0
    }
}

fn last_input(now: u64) -> u64 {
    // LASTINPUTINFO returns a wrapping millisecond timestamp. Both clocks
    // use the runtime's monotonic, sleep-excluding interrupt time.
    let mut input = [8u32, 0];
    if unsafe { GetLastInputInfo(input.as_mut_ptr().cast()) } == FALSE {
        return now;
    }
    let millis = now / 10_000;
    let age = (millis as u32).wrapping_sub(input[1]);
    millis.saturating_sub(u64::from(age)) * 10_000
}

#[derive(Default)]
struct State {
    stopped: bool,
    posted: bool,
    running: Option<usize>,
    retry: u64,
    jobs: Vec<Routine>,
}

impl State {
    fn highest(&self, now: u64, input: u64, busy: bool) -> Option<usize> {
        self.jobs
            .iter()
            .enumerate()
            .filter(|(_, job)| {
                job.enabled() && (!busy || job.priority > 0) && job.deadline(input) <= now
            })
            .max_by_key(|(_, job)| job.priority)
            .map(|(i, _)| i)
    }

    fn next(&self, input: u64) -> Option<u64> {
        if self.posted {
            return None;
        }
        self.jobs
            .iter()
            .filter(|job| job.enabled())
            .map(|job| job.deadline(input).max(self.retry))
            .min()
    }
}

struct Scheduler {
    owner: Weak<message::Queue>,
    tid: u32,
    state: Mutex<State>,
    changed: Condvar,
}

impl Scheduler {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // A foreign task can remove a routine, then free its context. Allow
    // self-removal but don't return to a foreign owner mid-callback.
    fn wait_for_callback(&self, tag: Option<usize>) -> MutexGuard<'_, State> {
        let mut state = self.lock();
        if self.tid != crate::teb::thread_id() {
            while state.running.is_some() && (tag.is_none() || state.running == tag) {
                state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        }
        state
    }

    fn alarm(self: Arc<Self>) {
        let mut state = self.lock();
        while !state.stopped {
            let now = interrupt_time_100ns();
            let Some(due) = state.next(last_input(now)) else {
                state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            if due > now {
                let remaining = Duration::from_nanos((due - now).saturating_mul(100));
                state = self
                    .changed
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
                continue;
            }
            let Some(owner) = self.owner.upgrade() else {
                state.stopped = true;
                break;
            };
            state.posted = true;
            let weak = Arc::downgrade(&self);
            drop(state);
            owner.call(move || {
                if let Some(engine) = weak.upgrade() {
                    engine.dispatch();
                }
            });
            drop(owner);
            state = self.lock();
        }
    }

    fn dispatch(&self) {
        if crate::teb::thread_id() != self.tid {
            return;
        }
        // Check already-seen input without consuming it or resetting the
        // caller's queue status. Exclude our own sent-message wakeup.
        const MWMO_WAITALL: u32 = 1;
        const MWMO_INPUTAVAILABLE: u32 = 4;
        let busy = unsafe {
            message::MsgWaitForMultipleObjectsEx(
                0,
                ptr::null(),
                0,
                message::QS_ALLINPUT & !message::QS_SENDMESSAGE,
                MWMO_WAITALL | MWMO_INPUTAVAILABLE,
            ) != WAIT_TIMEOUT
        };
        let quit = message::has_pending_quit();
        let now = interrupt_time_100ns();
        let mut state = self.lock();
        if state.stopped {
            return;
        }
        let ready = state.highest(now, last_input(now), busy).filter(|_| !quit);
        if let Some(index) = ready {
            let job = &mut state.jobs[index];
            job.started = now;
            job.called = true;
            let job = *job;
            state.running = Some(job.tag);
            drop(state);
            let valid = validate_function(job.callback).is_ok();
            if valid {
                // FNIDLE returns FALSE. Dispatch is controlled by the
                // registration, including self-disable or self-removal.
                unsafe {
                    crate::call_guest8(job.callback, job.context as u64, 0, 0, 0, 0, 0, 0, 0)
                };
            } else {
                log::warn!("MAPI idle routine: callback is no longer available");
            }
            state = self.lock();
            state.running = None;
            if !valid {
                state
                    .jobs
                    .retain(|r| r.tag != job.tag || r.callback != job.callback);
            }
        }
        state.posted = false;
        // Never spin inside process_sent when a task has a zero period or
        // pending user input prevented a negative-priority task from running.
        state.retry = interrupt_time_100ns().saturating_add(TICKS_PER_CSEC);
        self.changed.notify_all();
    }
}

struct Engine {
    refs: u32,
    scheduler: Arc<Scheduler>,
    thread: JoinHandle<()>,
}

static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
static NEXT_TAG: AtomicUsize = AtomicUsize::new(1);

fn engine() -> MutexGuard<'static, Option<Engine>> {
    ENGINE.lock().unwrap_or_else(|e| e.into_inner())
}

fn scheduler() -> Option<Arc<Scheduler>> {
    engine().as_ref().map(|e| Arc::clone(&e.scheduler))
}

pub(crate) unsafe extern "win64" fn MAPIInitIdle(reserved: LPVOID) -> LONG {
    if !reserved.is_null() {
        return 1;
    }
    let queue = message::current_queue();
    let mut slot = engine();
    if let Some(active) = slot.as_mut() {
        let Some(n) = active.refs.checked_add(1) else {
            return 1;
        };
        if active.scheduler.owner.upgrade().is_none() {
            return 1;
        }
        active.refs = n;
        return 0;
    }
    let scheduler = Arc::new(Scheduler {
        owner: Arc::downgrade(&queue),
        tid: queue.tid,
        state: Mutex::default(),
        changed: Condvar::new(),
    });
    let alarm = Arc::clone(&scheduler);
    let Ok(thread) = std::thread::Builder::new()
        .name("mapi-idle".into())
        .spawn(move || alarm.alarm())
    else {
        return 1;
    };
    *slot = Some(Engine {
        refs: 1,
        scheduler,
        thread,
    });
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Release);
    0
}

pub(crate) unsafe extern "win64" fn MAPIDeinitIdle() {
    let retired = {
        let mut slot = engine();
        let Some(active) = slot.as_mut() else {
            return;
        };
        active.refs -= 1;
        if active.refs != 0 {
            return;
        }
        slot.take()
    };
    if let Some(retired) = retired {
        {
            let mut state = retired.scheduler.lock();
            state.stopped = true;
            state.jobs.clear();
        }
        retired.scheduler.changed.notify_all();
        drop(retired.scheduler.wait_for_callback(None));
        if retired.thread.join().is_err() {
            log::warn!("MAPI idle routine: alarm worker failed");
        }
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Release);
    }
}

pub(crate) unsafe extern "win64" fn FtgRegisterIdleRoutine(
    callback: LPVOID,
    context: LPVOID,
    priority: i16,
    centiseconds: ULONG,
    options: WORD,
) -> LPVOID {
    let Some(engine) = scheduler() else {
        return ptr::null_mut();
    };
    let mut job = Routine {
        tag: 0,
        callback: callback as usize,
        context: context as usize,
        priority,
        period: u64::from(centiseconds) * TICKS_PER_CSEC,
        options,
        started: interrupt_time_100ns(),
        called: false,
    };
    if !job.valid() {
        return ptr::null_mut();
    }
    let mut state = engine.lock();
    if state.stopped || state.jobs.try_reserve(1).is_err() {
        return ptr::null_mut();
    }
    let Ok(id) = NEXT_TAG.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
    else {
        return ptr::null_mut();
    };
    job.tag = id;
    state.jobs.push(job);
    engine.changed.notify_one();
    id as LPVOID
}

pub(crate) unsafe extern "win64" fn EnableIdleRoutine(tag: LPVOID, enabled: BOOL) {
    let Some(engine) = scheduler() else {
        return;
    };
    let mut state = engine.lock();
    if let Some(job) = state.jobs.iter_mut().find(|r| r.tag == tag as usize) {
        if enabled == 0 {
            job.options |= FIRODISABLED;
        } else if !job.enabled() {
            job.options &= !FIRODISABLED;
            job.started = interrupt_time_100ns();
            job.called = false;
        }
        engine.changed.notify_all();
    }
}

pub(crate) unsafe extern "win64" fn DeregisterIdleRoutine(tag: LPVOID) {
    let Some(engine) = scheduler() else {
        return;
    };
    {
        let mut state = engine.lock();
        state.jobs.retain(|job| job.tag != tag as usize);
    }
    engine.changed.notify_all();
    drop(engine.wait_for_callback(Some(tag as usize)));
}

pub(crate) unsafe extern "win64" fn ChangeIdleRoutine(
    tag: LPVOID,
    callback: LPVOID,
    context: LPVOID,
    priority: i16,
    centiseconds: ULONG,
    options: WORD,
    changes: WORD,
) {
    if changes == 0 || changes & !(FIRCPFN | FIRCPV | FIRCPRI | FIRCCSEC | FIRCIRO) != 0 {
        return;
    }
    let Some(engine) = scheduler() else {
        return;
    };
    let mut state = engine.wait_for_callback(Some(tag as usize));
    let Some(job) = state.jobs.iter_mut().find(|job| job.tag == tag as usize) else {
        return;
    };
    let mut next = *job;
    if changes & FIRCPFN != 0 {
        next.callback = callback as usize;
    }
    if changes & FIRCPV != 0 {
        next.context = context as usize;
    }
    if changes & FIRCPRI != 0 {
        next.priority = priority;
    }
    if changes & FIRCCSEC != 0 {
        next.period = u64::from(centiseconds) * TICKS_PER_CSEC;
    }
    if changes & FIRCIRO != 0 {
        next.options = options;
    }
    if changes & (FIRCCSEC | FIRCIRO) != 0 {
        next.started = interrupt_time_100ns();
        next.called = false;
    }
    if next.valid() {
        *job = next;
        engine.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn deadlines_use_centiseconds_and_low_priority_requires_an_idle_queue() {
        let mut job = Routine {
            tag: 1,
            callback: 0,
            context: 0,
            priority: -3,
            period: 5 * TICKS_PER_CSEC,
            options: FIROWAIT,
            started: 300,
            called: false,
        };
        assert_eq!(job.deadline(500), 500_500);
        job.called = true;
        assert_eq!(job.deadline(500), 100_300);
        job.options = FIROINTERVAL;
        assert_eq!(job.deadline(500), 500_300);
        let mut state = State::default();
        state.jobs.push(job);
        assert_eq!(state.highest(500_299, 500, false), None);
        assert_eq!(state.highest(500_300, 500, true), None);
        assert_eq!(state.highest(500_300, 500, false), Some(0));
        state.jobs.push(Routine {
            tag: 2,
            priority: 1,
            ..job
        });
        state.jobs.push(Routine {
            tag: 3,
            priority: 4,
            ..job
        });
        assert_eq!(state.highest(500_300, 500, true), Some(2));
        state.jobs[2].options |= FIRODISABLED;
        assert_eq!(state.highest(500_300, 500, true), Some(1));
        state.posted = true;
        assert_eq!(state.next(500), None);
    }

    struct Call {
        tag: LPVOID,
        thread: u32,
        count: u32,
    }

    unsafe extern "win64" fn self_remove(ctx: LPVOID) -> BOOL {
        let context = ctx.cast::<Call>();
        ptr::addr_of_mut!((*context).thread).write_unaligned(crate::teb::thread_id());
        let count = ptr::addr_of_mut!((*context).count);
        count.write_unaligned(count.read_unaligned() + 1);
        DeregisterIdleRoutine(ptr::addr_of!((*context).tag).read_unaligned());
        FALSE
    }

    unsafe extern "win64" fn different(ctx: LPVOID) -> BOOL {
        ptr::addr_of_mut!((*ctx.cast::<Call>()).count).write_unaligned(100);
        FALSE
    }

    #[test]
    fn idle_exports_share_one_engine_and_change_only_requested_fields() {
        type Init = unsafe extern "win64" fn(LPVOID) -> LONG;
        type Stop = unsafe extern "win64" fn();
        type Register = unsafe extern "win64" fn(LPVOID, LPVOID, i16, ULONG, WORD) -> LPVOID;
        type Enable = unsafe extern "win64" fn(LPVOID, BOOL);
        type Remove = unsafe extern "win64" fn(LPVOID);
        type Change = unsafe extern "win64" fn(LPVOID, LPVOID, LPVOID, i16, ULONG, WORD, WORD);
        for dll in ["mapi32.dll", "mapistub.dll"] {
            for (name, ordinal, target) in [
                ("MAPIInitIdle@4", 49, MAPIInitIdle as Init as *const ()),
                ("MAPIDeinitIdle@0", 50, MAPIDeinitIdle as Stop as *const ()),
                (
                    "FtgRegisterIdleRoutine@20",
                    52,
                    FtgRegisterIdleRoutine as Register as *const (),
                ),
                (
                    "EnableIdleRoutine@8",
                    53,
                    EnableIdleRoutine as Enable as *const (),
                ),
                (
                    "DeregisterIdleRoutine@4",
                    54,
                    DeregisterIdleRoutine as Remove as *const (),
                ),
                (
                    "ChangeIdleRoutine@28",
                    55,
                    ChangeIdleRoutine as Change as *const (),
                ),
            ] {
                assert_eq!(crate::lookup(dll, name), Some(target));
                assert_eq!(crate::lookup_ordinal(dll, ordinal), Some(target));
            }
        }
        unsafe {
            let cb = self_remove as *const () as LPVOID;
            let alt = different as *const () as LPVOID;
            for address in [cb, alt] {
                crate::register_native_va(address as u64, address as usize);
            }
            let mut context = Call {
                tag: ptr::null_mut(),
                thread: 0,
                count: 0,
            };
            let raw = ptr::addr_of_mut!(context).cast();
            let queue = message::current_queue();
            assert_eq!(MAPIInitIdle(raw), 1);
            assert!(FtgRegisterIdleRoutine(cb, raw, 1, 1, FIROINTERVAL).is_null());
            assert_eq!(MAPIInitIdle(ptr::null_mut()), 0);
            assert_eq!(MAPIInitIdle(ptr::null_mut()), 0);
            MAPIDeinitIdle();
            assert!(FtgRegisterIdleRoutine(cb, raw, 0, 1, FIROINTERVAL).is_null());
            assert!(FtgRegisterIdleRoutine(raw, raw, 1, 1, FIROINTERVAL).is_null());
            for flags in [0, FIROINTERVAL | FIROWAIT, FIROINTERVAL | 0x8000] {
                assert!(FtgRegisterIdleRoutine(cb, raw, 1, 1, flags).is_null());
            }
            let tag =
                FtgRegisterIdleRoutine(alt, ptr::null_mut(), -1, 1000, FIROINTERVAL | FIRODISABLED);
            assert!(!tag.is_null());
            context.tag = tag;
            ChangeIdleRoutine(tag, cb, raw, 3, 0, 0, FIRCPFN | FIRCPV | FIRCPRI | FIRCCSEC);
            let retained = scheduler().unwrap();
            {
                let state = retained.lock();
                let r = state.jobs[0];
                assert!(!r.enabled());
                assert_eq!(r.priority, 3);
                assert_eq!(r.callback, cb as usize);
                assert_eq!(r.context, raw as usize);
                assert_eq!(r.period, 0);
            }
            EnableIdleRoutine(tag, TRUE);
            let deadline = Instant::now() + Duration::from_secs(2);
            while context.count == 0 && Instant::now() < deadline {
                message::process_sent(&queue);
                std::thread::park_timeout(Duration::from_millis(1));
            }
            MAPIDeinitIdle();
            assert_eq!(context.thread, queue.tid);
            assert_eq!(context.count, 1);
            assert!(retained.lock().jobs.is_empty());
            assert!(scheduler().is_none());
            assert!(FtgRegisterIdleRoutine(cb, raw, 1, 0, FIROWAIT).is_null());
        }
    }
}
