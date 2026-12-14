//! Verified historical SHLWAPI ordinal-only threadpool wait registration and
//! termination exports:
//! - `#258` `SHRegisterWaitForSingleObject`
//! - `#259` `SHUnregisterWait`
//! - `#273` `SHTerminateThreadPool`
//!
//! # Retail ABI & behavior verification
//! Verified via read-only disassembly and exact CodeView RSDS / PDB MSF
//! GUID+Age matching against retail Microsoft binaries from MSDL:
//! - Windows XP SP3 `shlwapi.dll` 6.0.2900.5512 (`4802A11676000`,
//!   SHA256 `b31589b029d52f8a1e493507cedb58331d1651c2e76d4c7ac3db69c67a366329`;
//!   `shlwapi.pdb` `8519E3403447478884CFFE7F1A91BAE02`,
//!   SHA256 `dbea2bad71bf5acc4b269624b83285629659e5e7e3f0691184322a4d9a21808a`)
//! - Windows Server 2003 SP2 `shlwapi.dll` 6.0.3790.3959 (`45D70AC052000`,
//!   SHA256 `f42f5dead8b4fc144f08e2c64ffe8c35e42043d7f825eb88e3c8a1a0d436a4b8`;
//!   `shlwapi.pdb` `8FA57A6E412A4F048D0BCFC235C7D8A42`,
//!   SHA256 `127ea0c19ce07e456106731d09c0e026fce38a3e4d3f5b3ed9ef2a23ef2cf292`)
//! - Windows Vista SP2 `shlwapi.dll` 6.0.6002.18005 (`49E037F159000`,
//!   SHA256 `7e9d96f64b19097f8346251fc4085b36a5a8730b7549d48fe473904462c095cf`),
//!   where all five ordinals (`#258`, `#259`, `#272`, `#273`, `#293`) forward to
//!   `SHUNIMPL` (`#158`, `#159`, `#163`, `#164`, `#165`).
//!
//! ## Implemented ordinals (ordinal-only `-noname`)
//! - `#258` `SHRegisterWaitForSingleObject`
//!   (XP `_SHRegisterWaitForSingleObject@24` RVA `0x65459`;
//!   WS2003 RVA `0x45e31`):
//!   `HANDLE WINAPI SHRegisterWaitForSingleObject(HANDLE hObject, WAITORTIMERCALLBACK pfnCallback, LPVOID pvContext, DWORD dwMilliseconds, LPCSTR pszLibrary, DWORD dwFlags)`.
//!   - Rejects calls while terminating with `ERROR_SHUTDOWN_IN_PROGRESS` (`0x45b`).
//!   - Only `TPS_KEEPALIVE` (`0x00000100`) is valid in `dwFlags`; any other bit
//!     fails with `ERROR_INVALID_PARAMETER` (`0x57`).
//!   - `pszLibrary` (5th argument) is ignored, matching retail `CWaitAddRequest`.
//!   - Validates `pfnCallback` (`ERROR_INVALID_PARAMETER`) and waitable `hObject`
//!     (`ERROR_INVALID_HANDLE`).
//!   - When `TPS_KEEPALIVE` is clear, the wait is one-shot and auto-removed on
//!     completion (`TimerOrWaitFired = FALSE`). When `TPS_KEEPALIVE` is set, the
//!     wait remains registered after completion until unregistered or timed out.
//!   - On timeout (`ProcessTimeouts`, XP RVA `0x64ebb`), invokes
//!     `pfnCallback(pvContext, TRUE)` and unconditionally removes the wait.
//! - `#259` `SHUnregisterWait`
//!   (XP `_SHUnregisterWait@4` RVA `0x6521f`; WS2003 RVA `0x45be8`):
//!   `BOOL WINAPI SHUnregisterWait(HANDLE hWait)`.
//!   - `NULL` fails with `ERROR_INVALID_PARAMETER` (`0x57`).
//!   - Calls while terminating fail with `ERROR_SHUTDOWN_IN_PROGRESS` (`0x45b`).
//!   - Unknown, already-unregistered, or auto-removed wait handles fail with
//!     `ERROR_OBJECT_NOT_FOUND` (`0x10d8` = 4312).
//!   - Synchronously waits for any in-flight callback (unless self-unregistering
//!     from inside that callback) and preserves `LastError` on success.
//! - `#273` `SHTerminateThreadPool`
//!   (XP `_SHTerminateThreadPool@0` RVA `0x620f5`; WS2003 RVA `0x28d8e`):
//!   `BOOL WINAPI SHTerminateThreadPool(void)`.
//!   - Sets terminating state, cancels all registered waits, shuts down the wait
//!     dispatcher thread, drains in-flight callbacks (deferring final flag reset
//!     if called from inside a wait callback, matching `g_bDeferredWaiterTermination`),
//!     and resets state so later registrations lazily reinitialize. Always returns `TRUE`.
//!
//! ## Withheld / unwired ordinals (failure-only in retail Windows)
//! - `#272` `SHSetThreadPoolLimits` (XP `_SHSetThreadPoolLimits@4` RVA `0x61af1`,
//!   WS2003 RVA `0x43161`): 11-byte failure-only stub
//!   (`SetLastError(ERROR_CALL_NOT_IMPLEMENTED); return FALSE;`); retired to
//!   `SHUNIMPL.#163` in Vista+. Left unwired.
//! - `#293` `SHCancelUserWorkItems` (XP `_SHCancelUserWorkItems@8` RVA `0x61b03`,
//!   WS2003 RVA `0x43173`): 11-byte failure-only stub
//!   (`SetLastError(ERROR_ACCESS_DENIED); return 0xFFFFFFFF;`); retired to
//!   `SHUNIMPL.#165` in Vista+. Left unwired.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::handles::{self, Event, KObject, WaitResult};
use crate::kernel32::threadpool;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, INFINITE, LPCSTR, LPVOID, TRUE};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ptr::null_mut;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Keep wait registered after object signal completion (retail XP/WS2003 bit 8).
const TPS_KEEPALIVE: u32 = 0x0000_0100;

/// Win32 `ERROR_SHUTDOWN_IN_PROGRESS` (1115 / `0x45b`).
const ERROR_SHUTDOWN_IN_PROGRESS: u32 = 0x045b;

/// Win32 `ERROR_OBJECT_NOT_FOUND` (4312 / `0x10d8`).
const ERROR_OBJECT_NOT_FOUND: u32 = 0x10d8;

/// Starting opaque handle value for SHLWAPI wait registrations (4-byte aligned,
/// distinct from kernel handle slots and small integer sentinels).
const FIRST_WAIT_HANDLE: usize = 0x5450_0001;

type WaitCallback = unsafe extern "win64" fn(LPVOID, u8);

thread_local! {
    /// Opaque handle ID of the SHLWAPI wait callback currently executing on this
    /// worker thread (`0` when not inside an SHLWAPI wait callback).
    static CURRENT_WAIT_ID: Cell<usize> = const { Cell::new(0) };
}

struct WaitEntry {
    obj: Arc<dyn KObject>,
    callback: usize,
    context: usize,
    milliseconds: u32,
    keep_alive: bool,
    deadline: Option<Instant>,
    in_flight: usize,
}

struct RetiringWait {
    in_flight: usize,
    cancelled: bool,
}

struct PoolState {
    next_id: usize,
    terminating: bool,
    deferred_clear_terminating: bool,
    dispatcher_stop: bool,
    dispatcher: Option<JoinHandle<()>>,
    waits: BTreeMap<usize, WaitEntry>,
    retiring: BTreeMap<usize, RetiringWait>,
    in_flight_total: usize,
}

impl PoolState {
    const fn new() -> Self {
        Self {
            next_id: FIRST_WAIT_HANDLE,
            terminating: false,
            deferred_clear_terminating: false,
            dispatcher_stop: false,
            dispatcher: None,
            waits: BTreeMap::new(),
            retiring: BTreeMap::new(),
            in_flight_total: 0,
        }
    }

    fn alloc_id(&mut self) -> usize {
        loop {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(4);
            if id != 0
                && id != usize::MAX
                && !self.waits.contains_key(&id)
                && !self.retiring.contains_key(&id)
            {
                return id;
            }
        }
    }
}

struct ShWaitPool {
    wake: Arc<Event>,
    state: Mutex<PoolState>,
    cv: Condvar,
}

fn wait_pool() -> &'static ShWaitPool {
    static POOL: OnceLock<&'static ShWaitPool> = OnceLock::new();
    POOL.get_or_init(|| {
        Box::leak(Box::new(ShWaitPool {
            wake: Arc::new(Event::new(false, false, None)),
            state: Mutex::new(PoolState::new()),
            cv: Condvar::new(),
        }))
    })
}

fn deadline_for(milliseconds: u32) -> Option<Instant> {
    (milliseconds != INFINITE).then(|| Instant::now() + Duration::from_millis(milliseconds.into()))
}

fn wait_source(handle: HANDLE) -> Option<Arc<dyn KObject>> {
    if handle.is_null() {
        return None;
    }
    if handle == handles::CURRENT_PROCESS {
        Some(crate::kernel32::process::current_process_object())
    } else if handle == handles::CURRENT_THREAD {
        Some(crate::thread::ensure_current_thread_object())
    } else {
        handles::get(handle).filter(|obj| obj.waitable().is_some())
    }
}

struct CallbackGuard {
    pool: &'static ShWaitPool,
    id: usize,
    prev_wait_id: usize,
}

impl CallbackGuard {
    fn enter(pool: &'static ShWaitPool, id: usize) -> Self {
        let prev_wait_id = CURRENT_WAIT_ID.with(|cell| cell.replace(id));
        Self {
            pool,
            id,
            prev_wait_id,
        }
    }
}

impl Drop for CallbackGuard {
    fn drop(&mut self) {
        CURRENT_WAIT_ID.with(|cell| cell.set(self.prev_wait_id));
        let mut should_wake = false;
        {
            let mut state = self
                .pool
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.in_flight_total = state.in_flight_total.saturating_sub(1);
            if let Some(entry) = state.waits.get_mut(&self.id) {
                entry.in_flight = entry.in_flight.saturating_sub(1);
                if entry.in_flight == 0 {
                    entry.deadline = deadline_for(entry.milliseconds);
                    should_wake = true;
                }
            } else if let Some(ret) = state.retiring.get_mut(&self.id) {
                ret.in_flight = ret.in_flight.saturating_sub(1);
                if ret.in_flight == 0 {
                    state.retiring.remove(&self.id);
                }
            }
            if state.in_flight_total == 0 && state.deferred_clear_terminating {
                state.terminating = false;
                state.dispatcher_stop = false;
                state.deferred_clear_terminating = false;
            }
            self.pool.cv.notify_all();
        }
        if should_wake {
            self.pool.wake.set();
        }
    }
}

fn dispatch_callback(pool: &'static ShWaitPool, id: usize, callback: usize, context: usize, timed_out: u8) {
    threadpool::submit(Box::new(move || {
        let _guard = CallbackGuard::enter(pool, id);
        let cancelled = {
            let state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
            state.retiring.get(&id).is_some_and(|r| r.cancelled)
        };
        if cancelled {
            return;
        }
        if threadpool::valid_callback(callback) {
            unsafe {
                crate::call_guest8(
                    callback,
                    context as u64,
                    u64::from(timed_out),
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
        }
    }));
}

fn spawn_dispatcher(pool: &'static ShWaitPool) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("shlwapi-tp-wait".into())
        .spawn(move || {
            let wake_obj: Arc<dyn KObject> = Arc::clone(&pool.wake) as Arc<dyn KObject>;
            let mut wait_objs: Vec<Arc<dyn KObject>> = Vec::new();
            let mut ready: Vec<(usize, usize, usize, u8)> = Vec::new();
            let mut to_retire: Vec<(usize, bool)> = Vec::new();
            loop {
                wait_objs.clear();
                wait_objs.push(Arc::clone(&wake_obj));
                ready.clear();
                to_retire.clear();
                let mut earliest: Option<Instant> = None;
                {
                    let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.dispatcher_stop {
                        return;
                    }
                    let now = Instant::now();
                    let mut fired_count = 0usize;
                    for (&id, entry) in state.waits.iter_mut() {
                        if entry.in_flight > 0 {
                            continue;
                        }
                        let result = handles::wait_for_duration(
                            std::slice::from_ref(&entry.obj),
                            false,
                            Some(Duration::ZERO),
                            false,
                        );
                        match result {
                            WaitResult::Object(_) | WaitResult::Abandoned(_) => {
                                entry.in_flight += 1;
                                fired_count += 1;
                                ready.push((id, entry.callback, entry.context, 0));
                                if !entry.keep_alive {
                                    to_retire.push((id, true));
                                }
                            }
                            WaitResult::Timeout => {
                                if entry.deadline.is_some_and(|d| d <= now) {
                                    entry.in_flight += 1;
                                    fired_count += 1;
                                    ready.push((id, entry.callback, entry.context, 1));
                                    // Retail ProcessTimeouts unconditionally removes
                                    // timed-out waits, even when TPS_KEEPALIVE is set.
                                    to_retire.push((id, true));
                                } else {
                                    wait_objs.push(Arc::clone(&entry.obj));
                                    if let Some(d) = entry.deadline {
                                        earliest = Some(earliest.map_or(d, |old| old.min(d)));
                                    }
                                }
                            }
                            WaitResult::Failed(_) | WaitResult::IoCompletion => {
                                to_retire.push((id, false));
                            }
                        }
                    }
                    state.in_flight_total += fired_count;
                    for &(id, has_callback) in &to_retire {
                        if let Some(entry) = state.waits.remove(&id) {
                            if has_callback && entry.in_flight > 0 {
                                state.retiring.insert(
                                    id,
                                    RetiringWait {
                                        in_flight: entry.in_flight,
                                        cancelled: false,
                                    },
                                );
                            }
                        }
                    }
                }
                if !ready.is_empty() {
                    for (id, callback, context, timed_out) in ready.drain(..) {
                        dispatch_callback(pool, id, callback, context, timed_out);
                    }
                    continue;
                }
                let timeout = earliest.map(|d| d.saturating_duration_since(Instant::now()));
                handles::wait_for_dispatch_change_timeout(&wait_objs, timeout);
            }
        })
}

/// `SHLWAPI` ordinal `#258` (`SHRegisterWaitForSingleObject`, ordinal-only).
pub(super) unsafe extern "win64" fn SHRegisterWaitForSingleObject(
    object: HANDLE,
    callback: Option<WaitCallback>,
    context: LPVOID,
    milliseconds: u32,
    _library: LPCSTR,
    flags: u32,
) -> HANDLE {
    let pool = wait_pool();
    {
        let state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.terminating {
            teb::set_last_error(ERROR_SHUTDOWN_IN_PROGRESS);
            return null_mut();
        }
    }
    if flags & !TPS_KEEPALIVE != 0 {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let Some(cb) = callback else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let cb_addr = cb as usize;
    if !threadpool::valid_callback(cb_addr) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let Some(obj) = wait_source(object) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    };
    let id = {
        let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.terminating {
            teb::set_last_error(ERROR_SHUTDOWN_IN_PROGRESS);
            return null_mut();
        }
        if state.dispatcher.is_none() {
            state.dispatcher_stop = false;
            match spawn_dispatcher(pool) {
                Ok(handle) => state.dispatcher = Some(handle),
                Err(_) => {
                    teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
                    return null_mut();
                }
            }
        }
        let id = state.alloc_id();
        state.waits.insert(
            id,
            WaitEntry {
                obj,
                callback: cb_addr,
                context: context as usize,
                milliseconds,
                keep_alive: flags & TPS_KEEPALIVE != 0,
                deadline: deadline_for(milliseconds),
                in_flight: 0,
            },
        );
        id
    };
    pool.wake.set();
    id as HANDLE
}

/// `SHLWAPI` ordinal `#259` (`SHUnregisterWait`, ordinal-only).
pub(super) unsafe extern "win64" fn SHUnregisterWait(wait_handle: HANDLE) -> BOOL {
    if wait_handle.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let pool = wait_pool();
    let id = wait_handle as usize;
    let is_self = CURRENT_WAIT_ID.with(|cell| cell.get() == id);

    let (found, wait_retiring) = {
        let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.terminating {
            teb::set_last_error(ERROR_SHUTDOWN_IN_PROGRESS);
            return FALSE;
        }
        if let Some(entry) = state.waits.remove(&id) {
            let needs_drain = entry.in_flight > 0;
            if needs_drain {
                state.retiring.insert(
                    id,
                    RetiringWait {
                        in_flight: entry.in_flight,
                        cancelled: true,
                    },
                );
            }
            (true, needs_drain)
        } else if state.retiring.contains_key(&id) {
            (false, true)
        } else {
            teb::set_last_error(ERROR_OBJECT_NOT_FOUND);
            return FALSE;
        }
    };

    if found {
        pool.wake.set();
    }
    if wait_retiring && !is_self {
        let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.retiring.contains_key(&id) {
            state = pool.cv.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
    if found {
        TRUE
    } else {
        teb::set_last_error(ERROR_OBJECT_NOT_FOUND);
        FALSE
    }
}

/// `SHLWAPI` ordinal `#273` (`SHTerminateThreadPool`, ordinal-only).
pub(super) unsafe extern "win64" fn SHTerminateThreadPool() -> BOOL {
    let pool = wait_pool();
    let in_callback = CURRENT_WAIT_ID.with(|cell| cell.get() != 0);

    let dispatcher = {
        let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.terminating {
            return TRUE;
        }
        state.terminating = true;
        state.dispatcher_stop = true;
        let drained = std::mem::take(&mut state.waits);
        for (id, entry) in drained {
            if entry.in_flight > 0 {
                state.retiring.insert(
                    id,
                    RetiringWait {
                        in_flight: entry.in_flight,
                        cancelled: true,
                    },
                );
            }
        }
        state.dispatcher.take()
    };

    pool.wake.set();
    if let Some(handle) = dispatcher {
        let _ = handle.join();
    }

    let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
    let target = usize::from(in_callback);
    while state.in_flight_total > target {
        state = pool.cv.wait(state).unwrap_or_else(|e| e.into_inner());
    }
    if in_callback {
        state.deferred_clear_terminating = true;
    } else {
        state.terminating = false;
        state.dispatcher_stop = false;
        state.deferred_clear_terminating = false;
    }
    pool.cv.notify_all();
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads;
    use crate::types::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::ptr::null;
    use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn pool75_ordinals_stay_ordinal_only_and_withheld_stay_unwired() {
        let wired: [(u16, &str, *const ()); 3] = [
            (
                258,
                "SHRegisterWaitForSingleObject",
                SHRegisterWaitForSingleObject as *const (),
            ),
            (259, "SHUnregisterWait", SHUnregisterWait as *const ()),
            (
                273,
                "SHTerminateThreadPool",
                SHTerminateThreadPool as *const (),
            ),
        ];
        for (ord, hidden, ptr) in wired {
            assert_eq!(crate::lookup_ordinal("shlwapi.dll", ord), Some(ptr));
            assert!(crate::lookup("shlwapi.dll", hidden).is_none());
            assert!(crate::lookup("shlwapi.dll", &format!("#{ord}")).is_none());
        }
        // Failure-only historical ordinals #272/#293 remain unwired.
        assert!(crate::lookup("shlwapi.dll", "SHSetThreadPoolLimits").is_none());
        assert!(crate::lookup("shlwapi.dll", "SHCancelUserWorkItems").is_none());
    }

    #[test]
    fn register_and_unregister_validate_flags_callbacks_and_handles() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe extern "win64" fn noop_cb(_ctx: LPVOID, _timed_out: u8) {}
        unsafe {
            assert_eq!(SHTerminateThreadPool(), TRUE);
            let ev = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());

            // Invalid flags rejected with ERROR_INVALID_PARAMETER.
            for bad_flags in [1u32, 8, 0x10, 0x101, u32::MAX] {
                teb::set_last_error(0);
                assert!(
                    SHRegisterWaitForSingleObject(
                        ev,
                        Some(noop_cb),
                        null_mut(),
                        INFINITE,
                        null(),
                        bad_flags,
                    )
                    .is_null()
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // Null and unmapped callbacks rejected with ERROR_INVALID_PARAMETER.
            teb::set_last_error(0);
            assert!(
                SHRegisterWaitForSingleObject(ev, None, null_mut(), INFINITE, null(), 0).is_null()
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let bad_cb: WaitCallback = std::mem::transmute(0x1000usize);
            teb::set_last_error(0);
            assert!(
                SHRegisterWaitForSingleObject(ev, Some(bad_cb), null_mut(), INFINITE, null(), 0)
                    .is_null()
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Null and bogus handles rejected with ERROR_INVALID_HANDLE.
            for bad_handle in [null_mut(), 0x1234usize as HANDLE] {
                teb::set_last_error(0);
                assert!(
                    SHRegisterWaitForSingleObject(
                        bad_handle,
                        Some(noop_cb),
                        null_mut(),
                        INFINITE,
                        null(),
                        0,
                    )
                    .is_null()
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            }

            // SHUnregisterWait negative paths: NULL -> ERROR_INVALID_PARAMETER;
            // bogus / unknown handles -> ERROR_OBJECT_NOT_FOUND (0x10d8).
            teb::set_last_error(0);
            assert_eq!(SHUnregisterWait(null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            for bogus in [0x1234usize as HANDLE, INVALID_HANDLE_VALUE] {
                teb::set_last_error(0);
                assert_eq!(SHUnregisterWait(bogus), FALSE);
                assert_eq!(teb::last_error(), ERROR_OBJECT_NOT_FOUND);
            }

            // Successful register & unregister preserve LastError and ignore pszLibrary.
            teb::set_last_error(0x4242);
            let wait = SHRegisterWaitForSingleObject(
                ev,
                Some(noop_cb),
                null_mut(),
                INFINITE,
                usize::MAX as LPCSTR,
                0,
            );
            assert!(!wait.is_null());
            assert_eq!(teb::last_error(), 0x4242);

            assert_eq!(SHUnregisterWait(wait), TRUE);
            assert_eq!(teb::last_error(), 0x4242);

            // Second unregister fails with ERROR_OBJECT_NOT_FOUND.
            assert_eq!(SHUnregisterWait(wait), FALSE);
            assert_eq!(teb::last_error(), ERROR_OBJECT_NOT_FOUND);

            assert_eq!(threads::CloseHandle(ev), TRUE);
            assert_eq!(SHTerminateThreadPool(), TRUE);
        }
    }

    #[test]
    fn oneshot_wait_delivers_unaligned_context_and_auto_removes() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        static CALLS: AtomicU32 = AtomicU32::new(0);
        static LAST_TIMED_OUT: AtomicI32 = AtomicI32::new(-1);
        static DONE_EV: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "win64" fn oneshot_cb(ctx: LPVOID, timed_out: u8) {
            let tag = ctx.cast::<u64>().read_unaligned();
            ctx.cast::<u64>().write_unaligned(tag ^ 0x1122_3344_5566_7788);
            LAST_TIMED_OUT.store(i32::from(timed_out), Ordering::SeqCst);
            CALLS.fetch_add(1, Ordering::SeqCst);
            let done = DONE_EV.load(Ordering::SeqCst) as HANDLE;
            if !done.is_null() {
                threads::SetEvent(done);
            }
        }

        unsafe {
            assert_eq!(SHTerminateThreadPool(), TRUE);
            CALLS.store(0, Ordering::SeqCst);
            LAST_TIMED_OUT.store(-1, Ordering::SeqCst);

            let ev = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            let done = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!ev.is_null() && !done.is_null());
            DONE_EV.store(done as usize, Ordering::SeqCst);

            let mut raw = [0xa5u8; 10];
            let unaligned = raw.as_mut_ptr().add(1);
            unaligned.cast::<u64>().write_unaligned(0x0102_0304_0506_0708);

            let wait = SHRegisterWaitForSingleObject(
                ev,
                Some(oneshot_cb),
                unaligned.cast(),
                INFINITE,
                null(),
                0,
            );
            assert!(!wait.is_null());
            assert_eq!(threads::WaitForSingleObject(done, 0), WAIT_TIMEOUT);

            assert_eq!(threads::SetEvent(ev), TRUE);
            assert_eq!(threads::WaitForSingleObject(done, 5_000), WAIT_OBJECT_0);
            assert_eq!(CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(LAST_TIMED_OUT.load(Ordering::SeqCst), 0);
            assert_eq!(
                unaligned.cast::<u64>().read_unaligned(),
                0x0102_0304_0506_0708 ^ 0x1122_3344_5566_7788
            );
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));

            // One-shot auto-removed: unregistering fails with ERROR_OBJECT_NOT_FOUND
            // and re-signaling does not fire again.
            teb::set_last_error(0);
            assert_eq!(SHUnregisterWait(wait), FALSE);
            assert_eq!(teb::last_error(), ERROR_OBJECT_NOT_FOUND);

            assert_eq!(threads::SetEvent(ev), TRUE);
            assert_eq!(threads::WaitForSingleObject(done, 40), WAIT_TIMEOUT);
            assert_eq!(CALLS.load(Ordering::SeqCst), 1);

            DONE_EV.store(0, Ordering::SeqCst);
            assert_eq!(threads::CloseHandle(ev), TRUE);
            assert_eq!(threads::CloseHandle(done), TRUE);
            assert_eq!(SHTerminateThreadPool(), TRUE);
        }
    }

    #[test]
    fn keepalive_wait_repeats_on_signal_and_auto_removes_on_timeout() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        static SIGNAL_COUNT: AtomicU32 = AtomicU32::new(0);
        static TIMEOUT_COUNT: AtomicU32 = AtomicU32::new(0);
        static TARGET_EV: AtomicUsize = AtomicUsize::new(0);
        static STEP_EV: AtomicUsize = AtomicUsize::new(0);
        static TIMEOUT_EV: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "win64" fn keepalive_cb(_ctx: LPVOID, timed_out: u8) {
            if timed_out == 0 {
                let target = TARGET_EV.load(Ordering::SeqCst) as HANDLE;
                if !target.is_null() {
                    threads::ResetEvent(target);
                }
                SIGNAL_COUNT.fetch_add(1, Ordering::SeqCst);
                let step = STEP_EV.load(Ordering::SeqCst) as HANDLE;
                if !step.is_null() {
                    threads::SetEvent(step);
                }
            } else {
                TIMEOUT_COUNT.fetch_add(1, Ordering::SeqCst);
                let timed = TIMEOUT_EV.load(Ordering::SeqCst) as HANDLE;
                if !timed.is_null() {
                    threads::SetEvent(timed);
                }
            }
        }

        unsafe {
            assert_eq!(SHTerminateThreadPool(), TRUE);
            SIGNAL_COUNT.store(0, Ordering::SeqCst);
            TIMEOUT_COUNT.store(0, Ordering::SeqCst);

            let target = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            let step = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            let timed = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!target.is_null() && !step.is_null() && !timed.is_null());
            TARGET_EV.store(target as usize, Ordering::SeqCst);
            STEP_EV.store(step as usize, Ordering::SeqCst);
            TIMEOUT_EV.store(timed as usize, Ordering::SeqCst);

            let wait = SHRegisterWaitForSingleObject(
                target,
                Some(keepalive_cb),
                null_mut(),
                120,
                null(),
                TPS_KEEPALIVE,
            );
            assert!(!wait.is_null());

            // Fire twice via manual-reset event.
            assert_eq!(threads::SetEvent(target), TRUE);
            assert_eq!(threads::WaitForSingleObject(step, 5_000), WAIT_OBJECT_0);
            assert_eq!(SIGNAL_COUNT.load(Ordering::SeqCst), 1);

            assert_eq!(threads::SetEvent(target), TRUE);
            assert_eq!(threads::WaitForSingleObject(step, 5_000), WAIT_OBJECT_0);
            assert_eq!(SIGNAL_COUNT.load(Ordering::SeqCst), 2);

            // Allow timeout to fire; ProcessTimeouts removes even TPS_KEEPALIVE waits.
            assert_eq!(threads::WaitForSingleObject(timed, 5_000), WAIT_OBJECT_0);
            assert_eq!(TIMEOUT_COUNT.load(Ordering::SeqCst), 1);

            teb::set_last_error(0);
            assert_eq!(SHUnregisterWait(wait), FALSE);
            assert_eq!(teb::last_error(), ERROR_OBJECT_NOT_FOUND);

            // Signaling after timeout removal does not fire callback again.
            assert_eq!(threads::SetEvent(target), TRUE);
            assert_eq!(threads::WaitForSingleObject(step, 40), WAIT_TIMEOUT);
            assert_eq!(SIGNAL_COUNT.load(Ordering::SeqCst), 2);

            TARGET_EV.store(0, Ordering::SeqCst);
            STEP_EV.store(0, Ordering::SeqCst);
            TIMEOUT_EV.store(0, Ordering::SeqCst);
            for h in [target, step, timed] {
                assert_eq!(threads::CloseHandle(h), TRUE);
            }
            assert_eq!(SHTerminateThreadPool(), TRUE);
        }
    }

    #[test]
    fn unregister_drains_inflight_and_supports_self_unregister() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        static ENTERED: AtomicUsize = AtomicUsize::new(0);
        static RELEASE: AtomicUsize = AtomicUsize::new(0);
        static FINISHED: AtomicU32 = AtomicU32::new(0);

        unsafe extern "win64" fn blocking_cb(_ctx: LPVOID, _timed_out: u8) {
            let entered = ENTERED.load(Ordering::SeqCst) as HANDLE;
            let release = RELEASE.load(Ordering::SeqCst) as HANDLE;
            threads::SetEvent(entered);
            threads::WaitForSingleObject(release, 5_000);
            FINISHED.fetch_add(1, Ordering::SeqCst);
        }

        static SELF_WAIT: AtomicUsize = AtomicUsize::new(0);
        static SELF_RESULT: AtomicI32 = AtomicI32::new(-1);
        static SELF_DONE: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "win64" fn self_unreg_cb(_ctx: LPVOID, _timed_out: u8) {
            let h = SELF_WAIT.load(Ordering::SeqCst) as HANDLE;
            let ok = SHUnregisterWait(h);
            SELF_RESULT.store(ok, Ordering::SeqCst);
            let done = SELF_DONE.load(Ordering::SeqCst) as HANDLE;
            threads::SetEvent(done);
        }

        unsafe {
            assert_eq!(SHTerminateThreadPool(), TRUE);
            FINISHED.store(0, Ordering::SeqCst);

            let trigger = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            let entered = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            let release = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!trigger.is_null() && !entered.is_null() && !release.is_null());
            ENTERED.store(entered as usize, Ordering::SeqCst);
            RELEASE.store(release as usize, Ordering::SeqCst);

            let wait = SHRegisterWaitForSingleObject(
                trigger,
                Some(blocking_cb),
                null_mut(),
                INFINITE,
                null(),
                TPS_KEEPALIVE,
            );
            assert!(!wait.is_null());
            assert_eq!(threads::SetEvent(trigger), TRUE);
            assert_eq!(threads::WaitForSingleObject(entered, 5_000), WAIT_OBJECT_0);

            let wait_raw = wait as usize;
            let unreg_done = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            let unreg_done_raw = unreg_done as usize;
            let unreg_thread = std::thread::spawn(move || {
                let ok = SHUnregisterWait(wait_raw as HANDLE);
                threads::SetEvent(unreg_done_raw as HANDLE);
                ok
            });
            // Must block while callback is still in-flight.
            assert_eq!(threads::WaitForSingleObject(unreg_done, 40), WAIT_TIMEOUT);
            assert_eq!(FINISHED.load(Ordering::SeqCst), 0);

            assert_eq!(threads::SetEvent(release), TRUE);
            assert_eq!(unreg_thread.join().unwrap(), TRUE);
            assert_eq!(FINISHED.load(Ordering::SeqCst), 1);

            // Self-unregister inside a TPS_KEEPALIVE callback must succeed without deadlock.
            let self_trigger = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            let self_done = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            SELF_RESULT.store(-1, Ordering::SeqCst);
            SELF_DONE.store(self_done as usize, Ordering::SeqCst);
            let self_wait = SHRegisterWaitForSingleObject(
                self_trigger,
                Some(self_unreg_cb),
                null_mut(),
                INFINITE,
                null(),
                TPS_KEEPALIVE,
            );
            assert!(!self_wait.is_null());
            SELF_WAIT.store(self_wait as usize, Ordering::SeqCst);
            assert_eq!(threads::SetEvent(self_trigger), TRUE);
            assert_eq!(threads::WaitForSingleObject(self_done, 5_000), WAIT_OBJECT_0);
            assert_eq!(SELF_RESULT.load(Ordering::SeqCst), TRUE);
            assert_eq!(SHUnregisterWait(self_wait), FALSE);
            assert_eq!(teb::last_error(), ERROR_OBJECT_NOT_FOUND);

            for h in [trigger, entered, release, unreg_done, self_trigger, self_done] {
                assert_eq!(threads::CloseHandle(h), TRUE);
            }
            assert_eq!(SHTerminateThreadPool(), TRUE);
        }
    }

    #[test]
    fn terminate_pool_drains_rejects_racing_calls_and_allows_reuse() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        static ENTERED: AtomicUsize = AtomicUsize::new(0);
        static RELEASE: AtomicUsize = AtomicUsize::new(0);
        static CANCELLED_CALLS: AtomicU32 = AtomicU32::new(0);
        static REUSE_DONE: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "win64" fn blocking_cb(_ctx: LPVOID, _timed_out: u8) {
            let entered = ENTERED.load(Ordering::SeqCst) as HANDLE;
            let release = RELEASE.load(Ordering::SeqCst) as HANDLE;
            threads::SetEvent(entered);
            threads::WaitForSingleObject(release, 5_000);
        }

        unsafe extern "win64" fn cancelled_cb(_ctx: LPVOID, _timed_out: u8) {
            CANCELLED_CALLS.fetch_add(1, Ordering::SeqCst);
        }

        unsafe extern "win64" fn reuse_cb(_ctx: LPVOID, timed_out: u8) {
            if timed_out == 0 {
                let done = REUSE_DONE.load(Ordering::SeqCst) as HANDLE;
                threads::SetEvent(done);
            }
        }

        unsafe {
            assert_eq!(SHTerminateThreadPool(), TRUE);
            CANCELLED_CALLS.store(0, Ordering::SeqCst);

            let ev_a = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            let ev_b = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            let probe_ev = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            let entered = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            let release = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            let reuse_ev = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            let reuse_done = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            ENTERED.store(entered as usize, Ordering::SeqCst);
            RELEASE.store(release as usize, Ordering::SeqCst);
            REUSE_DONE.store(reuse_done as usize, Ordering::SeqCst);

            let wait_a = SHRegisterWaitForSingleObject(
                ev_a,
                Some(blocking_cb),
                null_mut(),
                INFINITE,
                null(),
                0,
            );
            let wait_b = SHRegisterWaitForSingleObject(
                ev_b,
                Some(cancelled_cb),
                null_mut(),
                INFINITE,
                null(),
                TPS_KEEPALIVE,
            );
            assert!(!wait_a.is_null() && !wait_b.is_null());

            assert_eq!(threads::SetEvent(ev_a), TRUE);
            assert_eq!(threads::WaitForSingleObject(entered, 5_000), WAIT_OBJECT_0);

            let term_thread = std::thread::spawn(|| SHTerminateThreadPool());

            // Wait until termination flag is observed by a racing call.
            let mut saw_shutdown = false;
            for _ in 0..200 {
                teb::set_last_error(0);
                let r = SHRegisterWaitForSingleObject(
                    probe_ev,
                    Some(reuse_cb),
                    null_mut(),
                    INFINITE,
                    null(),
                    0,
                );
                if r.is_null() && teb::last_error() == ERROR_SHUTDOWN_IN_PROGRESS {
                    saw_shutdown = true;
                    break;
                }
                if !r.is_null() {
                    let _ = SHUnregisterWait(r);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(saw_shutdown);

            // Racing SHUnregisterWait fails with ERROR_SHUTDOWN_IN_PROGRESS;
            // racing SHTerminateThreadPool returns TRUE immediately.
            teb::set_last_error(0);
            assert_eq!(SHUnregisterWait(wait_b), FALSE);
            assert_eq!(teb::last_error(), ERROR_SHUTDOWN_IN_PROGRESS);
            assert_eq!(SHTerminateThreadPool(), TRUE);

            // Release callback A -> termination completes cleanly.
            assert_eq!(threads::SetEvent(release), TRUE);
            assert_eq!(term_thread.join().unwrap(), TRUE);

            // Wait B was removed by termination and signaling ev_b does not fire.
            teb::set_last_error(0);
            assert_eq!(SHUnregisterWait(wait_b), FALSE);
            assert_eq!(teb::last_error(), ERROR_OBJECT_NOT_FOUND);
            assert_eq!(threads::SetEvent(ev_b), TRUE);
            std::thread::sleep(Duration::from_millis(30));
            assert_eq!(CANCELLED_CALLS.load(Ordering::SeqCst), 0);

            // Pool lazily reinitializes after SHTerminateThreadPool.
            assert_eq!(threads::SetEvent(reuse_ev), TRUE);
            let reuse_wait = SHRegisterWaitForSingleObject(
                reuse_ev,
                Some(reuse_cb),
                null_mut(),
                0,
                null(),
                0,
            );
            assert!(!reuse_wait.is_null());
            assert_eq!(threads::WaitForSingleObject(reuse_done, 5_000), WAIT_OBJECT_0);

            // Zero-timeout on unsignaled process pseudo-handle fires with timed_out = 1.
            static PSEUDO_TIMED_OUT: AtomicI32 = AtomicI32::new(-1);
            static PSEUDO_DONE: AtomicUsize = AtomicUsize::new(0);
            unsafe extern "win64" fn pseudo_cb(_ctx: LPVOID, timed_out: u8) {
                PSEUDO_TIMED_OUT.store(i32::from(timed_out), Ordering::SeqCst);
                let done = PSEUDO_DONE.load(Ordering::SeqCst) as HANDLE;
                threads::SetEvent(done);
            }
            let pseudo_done = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            PSEUDO_TIMED_OUT.store(-1, Ordering::SeqCst);
            PSEUDO_DONE.store(pseudo_done as usize, Ordering::SeqCst);
            let pseudo_wait = SHRegisterWaitForSingleObject(
                handles::CURRENT_PROCESS,
                Some(pseudo_cb),
                null_mut(),
                0,
                null(),
                0,
            );
            assert!(!pseudo_wait.is_null());
            assert_eq!(threads::WaitForSingleObject(pseudo_done, 5_000), WAIT_OBJECT_0);
            assert_eq!(PSEUDO_TIMED_OUT.load(Ordering::SeqCst), 1);

            for h in [
                ev_a,
                ev_b,
                probe_ev,
                entered,
                release,
                reuse_ev,
                reuse_done,
                pseudo_done,
            ] {
                assert_eq!(threads::CloseHandle(h), TRUE);
            }
            assert_eq!(SHTerminateThreadPool(), TRUE);
        }
    }
}
