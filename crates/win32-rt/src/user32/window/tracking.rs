//! Mouse hover and leave tracking, adapted from Wine 12.0-rc2
//! dlls/win32u/input.c. Copyright 1993 Bob Amstadt and David Metcalfe,
//! 1996 Albrecht Kleine and Frans van Dorsselaer, 1997 David Faure,
//! 1998 Morten Welinder and Ulrich Weigand, 2001 Eric Pouech,
//! 2002 Alexandre Julliard. LGPL-2.1-or-later.

use super::*;
use std::cell::Cell;

const TME_HOVER: u32 = 1;
const TME_LEAVE: u32 = 2;
const TME_NONCLIENT: u32 = 0x10;
const TME_QUERY: u32 = 0x4000_0000;
const TME_CANCEL: u32 = 0x8000_0000;
const WM_NCMOUSEMOVE: u32 = 0xa0;
const WM_NCMOUSEHOVER: u32 = 0x2a0;
const WM_MOUSEHOVER: u32 = 0x2a1;
const WM_NCMOUSELEAVE: u32 = 0x2a2;
const WM_MOUSELEAVE: u32 = 0x2a3;

#[repr(C)]
struct TrackMouseEventInfo {
    size: u32,
    flags: u32,
    hwnd: usize,
    time: u32,
}

const SIZE: u32 = std::mem::size_of::<TrackMouseEventInfo>() as u32;
const _: () = assert!(SIZE == 24);

#[derive(Clone, Copy)]
struct Sample {
    hwnd: usize,
    point: POINT,
    hit: LRESULT,
}

#[derive(Clone, Copy)]
struct Request {
    hwnd: usize,
    flags: u32,
    time: u32,
    center: POINT,
    last: POINT,
    due: u64,
    half_width: u32,
    half_height: u32,
}

thread_local! {
    static ACTIVE: Cell<Option<Request>> = const { Cell::new(None) };
    static LAST_MOVE: Cell<Option<Sample>> = const { Cell::new(None) };
}

fn now_ms() -> u64 {
    crate::kernel32::time::interrupt_time_100ns() / 10_000
}

fn metric(action: u32) -> u32 {
    let mut value = 0u32;
    // The three hover settings are all provided by SystemParametersInfo.
    unsafe { misc::SystemParametersInfoW(action, 0, (&mut value as *mut u32).cast(), 0) };
    value
}

fn sample(point: POINT) -> Option<Sample> {
    let hwnd = hit::tracking_target(point)?;
    if let Some(m) = LAST_MOVE
        .get()
        .filter(|s| s.hwnd == hwnd && s.point == point)
    {
        return Some(m);
    }
    LAST_MOVE.set(None);
    let hit = unsafe { hit::default_hit_test(hwnd, point) };
    Some(Sample { hwnd, point, hit })
}

fn matches(hwnd: usize, flags: u32, current: Option<Sample>) -> bool {
    current.is_some_and(|s| {
        s.hwnd == hwnd && (s.hit != defproc::HTCLIENT) == (flags & TME_NONCLIENT != 0)
    })
}

fn post_leave(hwnd: usize, flags: u32) {
    let msg = if flags & TME_NONCLIENT != 0 {
        WM_NCMOUSELEAVE
    } else {
        WM_MOUSELEAVE
    };
    message::post_message(hwnd, msg, 0, 0);
}

fn post_hover(s: Sample) {
    let mut pt = s.point;
    if s.hit == defproc::HTCLIENT {
        if unsafe { ScreenToClient(s.hwnd as HWND, &mut pt) } != FALSE {
            message::post_message(
                s.hwnd,
                WM_MOUSEHOVER,
                input::mk_state(),
                make_long(pt.x, pt.y),
            );
        }
    } else {
        message::post_message(
            s.hwnd,
            WM_NCMOUSEHOVER,
            s.hit as WPARAM,
            make_long(pt.x, pt.y),
        );
    }
}

pub(super) fn forget(hwnd: usize) {
    if ACTIVE.get().is_some_and(|r| r.hwnd == hwnd) {
        ACTIVE.set(None);
    }
    if LAST_MOVE.get().is_some_and(|s| s.hwnd == hwnd) {
        LAST_MOVE.set(None);
    }
}

// One registration per queue owner, with a one-shot hover and optional
// independent leave notification. All posted messages are generated without
// a borrow of the TLS state or any queue, table or window lock.
fn start(hwnd: usize, flags: u32, hover_time: u32) {
    if !exists(hwnd) {
        return;
    }
    if flags & TME_CANCEL != 0 {
        if let Some(mut r) = ACTIVE.get().filter(|r| r.hwnd == hwnd) {
            r.flags &= !flags;
            ACTIVE.set((r.flags & (TME_HOVER | TME_LEAVE) != 0).then_some(r));
        }
        return;
    }
    let point = cursor::cursor_pos();
    let current = sample(point);
    let inside = matches(hwnd, flags, current);
    if !inside && flags & TME_LEAVE != 0 {
        // A leave request for a different, already-uncovered window must
        // leave the original registration intact.
        post_leave(hwnd, flags);
        return;
    }
    if let Some(old) = ACTIVE.take() {
        if old.flags & TME_LEAVE != 0 && !matches(old.hwnd, old.flags, current) {
            post_leave(old.hwnd, old.flags);
        }
    }
    if !inside || flags & (TME_HOVER | TME_LEAVE) == 0 {
        return;
    }
    let time = if flags & TME_HOVER == 0 || hover_time == 0 || hover_time == u32::MAX {
        metric(0x66)
    } else {
        hover_time
    }
    .max(1);
    ACTIVE.set(Some(Request {
        hwnd,
        flags,
        time,
        center: point,
        last: point,
        due: now_ms().saturating_add(time.into()),
        half_width: metric(0x62) / 2,
        half_height: metric(0x64) / 2,
    }));
}

fn update(mut r: Request, current: Option<Sample>, now: u64) -> u32 {
    if !matches(r.hwnd, r.flags, current) {
        ACTIVE.set(None);
        if r.flags & TME_LEAVE != 0 && exists(r.hwnd) {
            post_leave(r.hwnd, r.flags);
        }
        return INFINITE;
    }
    let Some(s) = current else { return INFINITE };
    r.last = s.point;
    let moved = s.point.x.abs_diff(r.center.x) > r.half_width
        || s.point.y.abs_diff(r.center.y) > r.half_height;
    if moved && r.flags & TME_HOVER != 0 {
        r.center = s.point;
        r.due = now.saturating_add(r.time.into());
    } else if now >= r.due {
        if r.flags & TME_HOVER != 0 {
            r.flags &= !TME_HOVER;
            post_hover(s);
            if r.flags & TME_LEAVE == 0 {
                ACTIVE.set(None);
                return INFINITE;
            }
        }
        // Also notice exposure changes under a stationary pointer.
        r.due = now.saturating_add(u64::from(metric(0x66).max(1)));
    }
    ACTIVE.set(Some(r));
    r.due.saturating_sub(now).min((INFINITE - 1) as u64) as u32
}

pub(super) fn poll_at(now: u64) -> u32 {
    let Some(r) = ACTIVE.get() else {
        return INFINITE;
    };
    let point = cursor::cursor_pos();
    if point == r.last && now < r.due {
        return (r.due - now).min((INFINITE - 1) as u64) as u32;
    }
    let error = crate::teb::last_error();
    let delay = update(r, sample(point), now);
    set_error(error);
    delay
}

pub(in crate::user32) fn poll_mouse_tracking() -> u32 {
    if ACTIVE.get().is_none() {
        return INFINITE;
    }
    poll_at(now_ms())
}

pub(in crate::user32) fn track_mouse_move(m: &MSG) {
    let hit = match m.message {
        wm::MOUSEMOVE => defproc::HTCLIENT,
        WM_NCMOUSEMOVE => m.wparam as LRESULT,
        _ => return,
    };
    let s = Sample {
        hwnd: m.hwnd,
        point: m.pt,
        hit,
    };
    LAST_MOVE.set(Some(s));
    if let Some(r) = ACTIVE.get() {
        let error = crate::teb::last_error();
        // A captured move can target a window outside the pointer's bounds.
        update(r, sample(s.point), now_ms());
        set_error(error);
    }
}

pub(super) unsafe fn track(tme: *mut u8) -> BOOL {
    if tme.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest_buffer(tme.cast::<u32>(), 1, false) {
        return FALSE;
    }
    if tme.cast::<u32>().read_unaligned() != SIZE {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest_buffer(tme, SIZE as usize, false) {
        return FALSE;
    }
    let flags = tme.add(4).cast::<u32>().read_unaligned();
    if flags & TME_QUERY != 0 {
        if !guest_buffer(tme, SIZE as usize, true) {
            return FALSE;
        }
        let r = ACTIVE.get();
        // Do not assume that the caller initialized the other input fields.
        tme.add(4)
            .cast::<u32>()
            .write_unaligned(r.map_or(0, |r| r.flags));
        tme.add(8)
            .cast::<usize>()
            .write_unaligned(r.map_or(0, |r| r.hwnd));
        tme.add(16)
            .cast::<u32>()
            .write_unaligned(r.map_or(0, |r| r.time));
        return TRUE;
    }
    let hwnd = tme.add(8).cast::<usize>().read_unaligned();
    let Some(w) = require(hwnd) else { return FALSE };
    let time = if flags & (TME_HOVER | TME_CANCEL) == TME_HOVER {
        tme.add(16).cast::<u32>().read_unaligned()
    } else {
        0
    };
    let flags = flags & (TME_HOVER | TME_LEAVE | TME_NONCLIENT | TME_CANCEL);
    if w.tid == crate::teb::thread_id() {
        start(hwnd, flags, time);
    } else if let Some(q) = message::queue_of(w.tid) {
        // TME_QUERY always reads the calling thread. Mutations are forwarded
        // to the window owner using values only, never the guest pointer.
        q.call(move || start(hwnd, flags, time));
    } else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    TRUE
}
