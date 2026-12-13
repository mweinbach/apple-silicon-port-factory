//! Guest queue flash timers. The synchronous phase follows Wine
//! 12.0-rc2 dlls/win32u/window.c (copyright 1993, 1994, 2001
//! Alexandre Julliard, LGPL-2.1-or-later). Repetitions, default timing
//! and foreground cancellation follow the Microsoft FLASHWINFO contract.

use super::*;
use std::cell::RefCell;

const FLASHW_TIMER: u32 = 4;
const FLASHW_TIMERNOFG: u32 = 12;

#[derive(Clone, Copy)]
struct Timer {
    serial: u64,
    flags: u32,
    period: u32,
    due: u64,
    remaining: Option<u64>,
    on: bool,
}

thread_local! {
    static TIMERS: RefCell<HashMap<usize, Timer>> = RefCell::new(HashMap::new());
}

fn now_ms() -> u64 {
    crate::kernel32::time::interrupt_time_100ns() / 10_000
}

pub(super) fn forget(hwnd: usize) {
    TIMERS.with_borrow_mut(|timers| {
        timers.remove(&hwnd);
    });
}

fn install(hwnd: usize, serial: u64, timer: Option<Timer>) {
    if get(hwnd).is_some_and(|w| w.data().flash_serial == serial) {
        TIMERS.with_borrow_mut(|timers| {
            if let Some(t) = timer {
                timers.insert(hwnd, t);
            } else {
                timers.remove(&hwnd);
            }
        });
    }
}

fn foreground(hwnd: usize) -> bool {
    unsafe { input::GetForegroundWindow() as usize == hwnd }
}

fn stop_on_foreground(flags: u32, hwnd: usize) -> bool {
    flags & FLASHW_TIMERNOFG == FLASHW_TIMERNOFG && foreground(hwnd)
}

pub(super) fn start(w: &Window, flags: u32, count: u32, timeout: u32) -> BOOL {
    if flags & !(FLASHW_ALL | FLASHW_TIMERNOFG) != 0
        || flags != FLASHW_STOP && flags & FLASHW_ALL == 0
        || flags & FLASHW_TIMERNOFG == 8
    {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let serial = {
        let mut d = w.data();
        d.flash_serial = d.flash_serial.wrapping_add(1);
        d.flash_serial
    };
    let h = w.hwnd;
    let flags = if stop_on_foreground(flags, h) {
        FLASHW_STOP
    } else {
        flags
    };
    let timer = if flags != FLASHW_STOP && (flags & FLASHW_TIMER != 0 || count > 1) {
        let period = if timeout == 0 {
            unsafe { controls::GetCaretBlinkTime() }
        } else {
            timeout
        };
        let period = period.clamp(1, INFINITE - 1);
        Some(Timer {
            serial,
            flags,
            period,
            due: now_ms().saturating_add(u64::from(period)),
            remaining: (flags & FLASHW_TIMER == 0).then(|| u64::from(count) * 2 - 1),
            on: true,
        })
    } else {
        None
    };
    if w.tid == crate::teb::thread_id() {
        install(h, serial, timer);
    } else if let Some(q) = message::queue_of(w.tid) {
        q.call(move || install(h, serial, timer));
    } else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    // Install before notifying. A reentrant FLASHW_STOP from the guest
    // must win over this request.
    apply(w, flags, true)
}

fn apply(w: &Window, flags: u32, on: bool) -> BOOL {
    let caption = flags == FLASHW_STOP || flags & FLASHW_CAPTION != 0;
    let iconic = w.data().minimized;
    let current = foreground(w.hwnd);
    if iconic {
        unsafe { RedrawWindow(w.hwnd as HWND, std::ptr::null(), 0, 0x0405) };
    }
    let next = {
        let mut d = w.data();
        let next = if flags == FLASHW_STOP {
            !iconic && current
        } else if iconic {
            on
        } else {
            !d.nc_activated
        };
        if caption {
            d.nc_activated = next;
        }
        next
    };
    if flags & FLASHW_TRAY != 0 || flags == FLASHW_STOP {
        desktop::flash(w, if on { flags } else { FLASHW_STOP });
    }
    if caption && !iconic {
        message::send_notify(w.hwnd, wm::NCACTIVATE, next as WPARAM, 0);
    }
    (iconic || next) as BOOL
}

fn tick(hwnd: usize, mut timer: Timer) {
    let Some(w) = get(hwnd) else { return };
    if w.data().flash_serial != timer.serial {
        return;
    }
    let stop = stop_on_foreground(timer.flags, hwnd) || timer.remaining == Some(1);
    timer.on = !timer.on;
    if !stop {
        if let Some(left) = &mut timer.remaining {
            *left = left.saturating_sub(1);
        }
        timer.due = now_ms().saturating_add(u64::from(timer.period));
        install(hwnd, timer.serial, Some(timer));
    }
    apply(&w, if stop { FLASHW_STOP } else { timer.flags }, timer.on);
}

// Polling is also used by GetQueueStatus. Only enqueue work here, so a
// status query cannot call back into the guest. A due timer is rearmed
// only when its owner consumes the call, preventing a backlog of ticks.
pub(super) fn poll_at(now: u64) -> u32 {
    let mut due = Vec::new();
    let mut next = INFINITE;
    TIMERS.with_borrow_mut(|timers| {
        timers.retain(|&hwnd, timer| {
            if timer.due <= now || stop_on_foreground(timer.flags, hwnd) {
                due.push((hwnd, *timer));
                return false;
            }
            next = next.min((timer.due - now).min(u64::from(INFINITE - 1)) as u32);
            true
        });
    });
    if !due.is_empty() {
        let queue = message::current_queue();
        for (hwnd, timer) in due {
            queue.call(move || tick(hwnd, timer));
        }
    }
    next
}

pub(super) fn poll() -> u32 {
    if TIMERS.with_borrow(HashMap::is_empty) {
        return INFINITE;
    }
    poll_at(now_ms())
}
