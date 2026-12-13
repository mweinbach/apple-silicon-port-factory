//! Standard window scrollbars and the SCROLLBAR control.
//!
//! State transitions, geometry and messages adapted from Wine 12.0-rc2
//! dlls/user32/scroll.c and dlls/win32u/scroll.c.
//! Copyright 1993 Martin Ayotte, 1994, 1996 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! All guest callbacks go through the window's message queue. In particular
//! no state or window lock may survive a style change, capture or notification.

use super::*;
use crate::misc::gdi32;
use crate::user32::misc::{GetSystemMetrics, NotifyWinEvent};

const SB_HORZ: i32 = 0;
const SB_VERT: i32 = 1;
const SB_CTL: i32 = 2;
const SB_BOTH: i32 = 3;
const SBS_VERT: u32 = 1;
const SBS_TOPLEFTALIGN: u32 = 2;
const SBS_BOTTOMRIGHTALIGN: u32 = 4;
const SBS_SIZEBOX: u32 = 8;
const SBS_SIZEGRIP: u32 = 16;
const ESB_DISABLE_BOTH: u32 = 3;
const OBJID_CLIENT: i32 = -4;
const OBJID_VSCROLL: i32 = -5;
const OBJID_HSCROLL: i32 = -6;

const SBM_SETPOS: u32 = 0xe0;
const SBM_GETPOS: u32 = 0xe1;
const SBM_SETRANGE: u32 = 0xe2;
const SBM_GETRANGE: u32 = 0xe3;
const SBM_ENABLE_ARROWS: u32 = 0xe4;
const SBM_SETRANGEREDRAW: u32 = 0xe6;
const SBM_SETSCROLLINFO: u32 = 0xe9;
const SBM_GETSCROLLINFO: u32 = 0xea;
const SBM_GETSCROLLBARINFO: u32 = 0xeb;

const SIF_RANGE: u32 = 1;
const SIF_PAGE: u32 = 2;
const SIF_POS: u32 = 4;
const SIF_DISABLENOSCROLL: u32 = 8;
const SIF_TRACKPOS: u32 = 0x10;
const SIF_ALL: u32 = SIF_RANGE | SIF_PAGE | SIF_POS | SIF_TRACKPOS;
const SIF_RETURNPREV: u32 = 0x1000;
const SI_SIZE: u32 = 28;
const OLD_SI_SIZE: u32 = 24;
const SBI_SIZE: u32 = 60;

#[derive(Clone, Copy, Default)]
struct Bar {
    min: i32,
    max: i32,
    page: i32,
    pos: i32,
    arrows: u32,
    tracking: Option<Tracking>,
}

impl Bar {
    fn last(self) -> i32 {
        self.max - (self.page - 1).max(0)
    }

    fn tracking_pos(self) -> i32 {
        self.tracking.filter(|t| t.part == THUMB).map_or(self.pos, |t| t.pos)
    }
}

#[derive(Clone, Copy)]
struct Tracking {
    part: usize,
    grab_offset: i32,
    pos: i32,
    pressed: bool,
}

#[derive(Default)]
struct Bars {
    // An ordinary HWND allocates *both* standard bars on the first write
    // or on creation with either WS_*SCROLL bit. A control starts at 0..0
    // and can also have its own pair of standard non-client scrollbars.
    standard: Option<[Bar; 2]>,
    control: Option<Bar>,
}

fn states() -> &'static Mutex<HashMap<usize, Bars>> {
    static STATES: OnceLock<Mutex<HashMap<usize, Bars>>> = OnceLock::new();
    STATES.get_or_init(Default::default)
}

pub(super) fn forget(h: usize) {
    states().lock().unwrap_or_else(|e| e.into_inner()).remove(&h);
}

fn valid(hwnd: HWND, bar: i32, both: bool) -> bool {
    if !window::exists(hwnd as usize) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return false;
    }
    if !matches!(bar, SB_HORZ | SB_VERT | SB_CTL) && !(both && bar == SB_BOTH) {
        set_error(e::INVALID_PARAMETER);
        return false;
    }
    true
}

// The callback only touches the selected state. Do not send messages here.
fn with_bar<R>(hwnd: HWND, bar: i32, allocate: bool, f: impl FnOnce(&mut Bar) -> R) -> Option<R> {
    let h = hwnd as usize;
    let w = window::get(h)?;
    let styled = w.data().style & (ws::HSCROLL | ws::VSCROLL) != 0;
    let mut all = states().lock().unwrap_or_else(|e| e.into_inner());
    if !window::exists(h) {
        return None;
    }
    let scroll = match bar {
        SB_CTL => all.get_mut(&h)?.control.as_mut()?,
        SB_HORZ | SB_VERT => {
            let pair = if allocate || styled {
                all.entry(h).or_default().standard.get_or_insert(
                    [Bar {
                        max: 100,
                        ..Bar::default()
                    }; 2],
                )
            } else {
                all.get_mut(&h)?.standard.as_mut()?
            };
            &mut pair[bar as usize]
        }
        _ => return None,
    };
    Some(f(scroll))
}

pub(super) unsafe fn show(hwnd: HWND, bar: i32, show: BOOL) -> BOOL {
    if !valid(hwnd, bar, true) {
        return FALSE;
    }
    if bar == SB_CTL {
        window::ShowWindow(
            hwnd,
            if show != FALSE {
                window::SW_SHOW
            } else {
                window::SW_HIDE
            },
        );
        return TRUE;
    }
    let Some(w) = window::get(hwnd as usize) else {
        return FALSE;
    };
    let bits = match bar {
        SB_HORZ => ws::HSCROLL,
        SB_VERT => ws::VSCROLL,
        _ => ws::HSCROLL | ws::VSCROLL,
    };
    // Preserve lazily allocated standard state when hiding the last bar.
    if show != FALSE || w.data().style & bits != 0 {
        with_bar(hwnd, if bar == SB_BOTH { SB_HORZ } else { bar }, true, |_| ());
    }
    {
        let mut d = w.data();
        let style = if show != FALSE { d.style | bits } else { d.style & !bits };
        if style == d.style {
            return TRUE;
        }
        d.style = style;
        d.style_dirty = true;
    }
    window::SetWindowPos(
        hwnd,
        std::ptr::null_mut(),
        0,
        0,
        0,
        0,
        window::SWP_NOSIZE
            | window::SWP_NOMOVE
            | window::SWP_NOACTIVATE
            | window::SWP_NOZORDER
            | window::SWP_FRAMECHANGED,
    )
}

unsafe fn invalidate(hwnd: HWND, bar: i32) {
    if bar == SB_CTL {
        window::InvalidateRect(hwnd, std::ptr::null(), FALSE);
    } else {
        window::invalidate_frame(hwnd as usize);
    }
}

/// Update a control's own standard bars without issuing a second
/// application-level scroll notification. Only changes to the geometry
/// or position need to schedule an additional frame paint.
pub(super) fn sync_standard(h: usize, bar: i32, count: i32, page: i32, pos: i32, disable_no_scroll: bool) {
    let hwnd = h as HWND;
    let snapshot = || with_bar(hwnd, bar, false, |b| (b.min, b.max, b.page, b.pos));
    let old = snapshot();
    let mask = if disable_no_scroll { 0x0f } else { 0x07 };
    let info = [28, mask, 0, (count - 1).max(0), page, pos, 0];
    unsafe {
        set_info(hwnd, bar, info.as_ptr().cast(), FALSE);
    }
    if old != snapshot() {
        window::invalidate_frame(h);
    }
}

pub(super) unsafe fn enable(hwnd: HWND, bar: i32, flags: u32) -> BOOL {
    if !valid(hwnd, bar, true) {
        return FALSE;
    }
    let flags = flags & ESB_DISABLE_BOTH;
    let update = |b: &mut Bar| std::mem::replace(&mut b.arrows, flags) != flags;
    let changed = if bar == SB_BOTH {
        let v = with_bar(hwnd, SB_VERT, true, update).unwrap_or(false);
        with_bar(hwnd, SB_HORZ, true, update).unwrap_or(false) || v
    } else {
        let Some(changed) = with_bar(hwnd, bar, true, update) else {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        };
        changed
    };
    if bar == SB_CTL && matches!(flags, 0 | ESB_DISABLE_BOTH) {
        window::EnableWindow(hwnd, (flags == 0) as BOOL);
    }
    if changed || bar == SB_CTL {
        invalidate(hwnd, bar);
        TRUE
    } else {
        FALSE
    }
}

// SCROLLINFO consists of seven 32-bit words. The legacy six-word layout
// omits nTrackPos. Read and write *only* the fields named by the mask.
unsafe fn header(info: *const u8) -> Option<(u32, u32)> {
    if !info.is_null() {
        if !guest::valid(info as usize, 4, false) {
            set_error(e::NOACCESS);
            return None;
        }
        let size = info.cast::<u32>().read_unaligned();
        if matches!(size, SI_SIZE | OLD_SI_SIZE) {
            if !guest::valid(info as usize, size as usize, false) {
                set_error(e::NOACCESS);
                return None;
            }
            let mask = info.add(4).cast::<u32>().read_unaligned();
            if mask & !(SIF_ALL | SIF_DISABLENOSCROLL | SIF_RETURNPREV) == 0 {
                return Some((size, mask));
            }
        }
    }
    set_error(e::INVALID_PARAMETER);
    None
}

const SBDATA_SIZE: usize = 16;

unsafe fn write_scroll_info(
    info: *mut u8,
    size: u32,
    mask: u32,
    min: i32,
    max: i32,
    page: i32,
    pos: i32,
    track_pos: i32,
) -> BOOL {
    let p = info.cast::<i32>();
    if mask & SIF_RANGE != 0 {
        p.add(2).write_unaligned(min);
        p.add(3).write_unaligned(max);
    }
    if mask & SIF_PAGE != 0 {
        p.add(4).write_unaligned(page);
    }
    if mask & SIF_POS != 0 {
        p.add(5).write_unaligned(pos);
    }
    if mask & SIF_TRACKPOS != 0 && size == SI_SIZE {
        p.add(6).write_unaligned(track_pos);
    }
    (mask & SIF_ALL != 0) as BOOL
}

unsafe fn read_info(hwnd: HWND, bar: i32, info: *mut u8) -> BOOL {
    let Some((size, mask)) = header(info) else {
        return FALSE;
    };
    if !guest::valid(info as usize, size as usize, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let Some(b) = with_bar(hwnd, bar, false, |b| *b) else {
        return FALSE;
    };
    write_scroll_info(info, size, mask, b.min, b.max, b.page, b.pos, b.tracking_pos())
}

/// ReactOS `win32ss/user/ntuser/scrollbar.c` `NtUserSBGetParms`:
/// - `SB_CTL` with null `sb_data` sends `SBM_GETSCROLLINFO`.
/// - `SB_CTL` with non-null `sb_data` consumes the caller's 16-byte `SBDATA`
///   (`posMin`, `posMax`, `page`, `pos`) to populate `info` (using live thumb
///   tracking when active).
/// - `SB_HORZ`/`SB_VERT` reads the window's standard scrollbar state, populates
///   `info`, and writes `SBDATA` into `sb_data` when non-null.
pub(super) unsafe fn sb_get_parms(
    hwnd: HWND,
    bar: i32,
    sb_data: *mut u8,
    info: *mut u8,
) -> BOOL {
    if !valid(hwnd, bar, false) {
        return FALSE;
    }
    if bar == SB_CTL && sb_data.is_null() {
        return send_message(hwnd as usize, SBM_GETSCROLLINFO, 0, info as LPARAM) as BOOL;
    }
    let Some((size, mask)) = header(info) else {
        return FALSE;
    };
    if !guest::valid(info as usize, size as usize, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    if bar == SB_CTL {
        if !guest::valid(sb_data as usize, SBDATA_SIZE, false) {
            set_error(e::NOACCESS);
            return FALSE;
        }
        let s = sb_data.cast::<i32>();
        let min = s.add(0).read_unaligned();
        let max = s.add(1).read_unaligned();
        let page = s.add(2).read_unaligned();
        let pos = s.add(3).read_unaligned();
        let track_pos = with_bar(hwnd, SB_CTL, false, |b| {
            b.tracking
                .filter(|t| t.part == THUMB)
                .map_or(pos, |t| t.pos)
        })
        .unwrap_or(pos);
        return write_scroll_info(info, size, mask, min, max, page, pos, track_pos);
    }
    let Some(b) = with_bar(hwnd, bar, false, |b| *b) else {
        return FALSE;
    };
    if !sb_data.is_null() {
        if !guest::valid(sb_data as usize, SBDATA_SIZE, true) {
            set_error(e::NOACCESS);
            return FALSE;
        }
        let s = sb_data.cast::<i32>();
        s.add(0).write_unaligned(b.min);
        s.add(1).write_unaligned(b.max);
        s.add(2).write_unaligned(b.page);
        s.add(3).write_unaligned(b.pos);
    }
    write_scroll_info(info, size, mask, b.min, b.max, b.page, b.pos, b.tracking_pos())
}

/// The win32u query targets stored scrollbar state directly, even for
/// SB_CTL. Only USER32's public wrapper sends SBM_GETSCROLLINFO.
pub(super) unsafe fn nt_get_info(hwnd: HWND, bar: i32, info: *mut u8) -> BOOL {
    if !valid(hwnd, bar, false) {
        return FALSE;
    }
    read_info(hwnd, bar, info)
}

pub(super) unsafe fn get_info(hwnd: HWND, bar: i32, info: *mut u8) -> BOOL {
    if !valid(hwnd, bar, false) {
        return FALSE;
    }
    if bar == SB_CTL {
        return send_message(hwnd as usize, SBM_GETSCROLLINFO, 0, info as LPARAM) as BOOL;
    }
    read_info(hwnd, bar, info)
}

unsafe fn update(hwnd: HWND, bar: i32, info: *const u8, redraw: BOOL) -> Option<i32> {
    let (_, mask) = header(info)?;
    let p = info.cast::<i32>();
    let mut visibility = None;
    let mut enable_control = None;
    let mut repaint = redraw != FALSE;
    let result = with_bar(hwnd, bar, true, |b| {
        let old_pos = b.pos;
        let mut changed = false;
        if mask & SIF_PAGE != 0 {
            let page = p.add(4).read_unaligned();
            changed |= page != b.page;
            b.page = page.max(0);
        }
        if mask & SIF_POS != 0 {
            b.pos = p.add(5).read_unaligned();
            changed |= old_pos != b.pos;
        }
        if mask & SIF_RANGE != 0 {
            let min = p.add(2).read_unaligned();
            let max = p.add(3).read_unaligned();
            // A range spanning more than INT_MAX is invalid, even when
            // both endpoints are individually representable.
            let invalid = min > max || max.checked_sub(min).is_none();
            changed |= invalid || b.min != min || b.max != max;
            (b.min, b.max) = if invalid { (0, 0) } else { (min, max) };
        }
        b.page = b.page.min((b.max - b.min).saturating_add(1));
        b.pos = b.pos.clamp(b.min, b.last());
        if mask & SIF_ALL != 0 && mask & (SIF_RANGE | SIF_PAGE | SIF_DISABLENOSCROLL) != 0 {
            let old_arrows = b.arrows;
            if b.min == b.last() {
                if mask & SIF_DISABLENOSCROLL != 0 {
                    b.arrows = ESB_DISABLE_BOTH;
                } else if bar != SB_CTL && changed {
                    visibility = Some(FALSE);
                }
            } else if mask != SIF_PAGE {
                b.arrows = 0;
                if bar != SB_CTL && changed {
                    visibility = Some(TRUE);
                }
            }
            repaint |= old_arrows != b.arrows;
            if bar == SB_CTL && redraw != FALSE && matches!(b.arrows, 0 | ESB_DISABLE_BOTH) {
                enable_control = Some((b.arrows == 0) as BOOL);
            }
        }
        if mask & SIF_RETURNPREV != 0 {
            old_pos
        } else {
            b.pos
        }
    })?;
    if let Some(visible) = visibility {
        show(hwnd, bar, visible);
    }
    if let Some(enabled) = enable_control {
        if window::IsWindowVisible(hwnd) != FALSE {
            window::EnableWindow(hwnd, enabled);
        }
    }
    if bar == SB_CTL && input::focus_window() == hwnd as usize {
        update_focus_caret(hwnd, false);
    }
    if repaint && window::exists(hwnd as usize) {
        invalidate(hwnd, bar);
        if redraw != FALSE {
            let style = window::get(hwnd as usize).map(|w| w.data().style).unwrap_or(0);
            let object = match bar {
                SB_CTL => Some(OBJID_CLIENT),
                SB_HORZ if style & ws::HSCROLL != 0 => Some(OBJID_HSCROLL),
                SB_VERT if style & ws::VSCROLL != 0 => Some(OBJID_VSCROLL),
                _ => None,
            };
            if let Some(id) = object {
                NotifyWinEvent(0x800e /* EVENT_OBJECT_VALUECHANGE */, hwnd, id, 0);
            }
        }
    }
    Some(result)
}

pub(super) unsafe fn set_info(hwnd: HWND, bar: i32, info: *const u8, redraw: BOOL) -> i32 {
    if !valid(hwnd, bar, false) {
        return 0;
    }
    if bar == SB_CTL {
        return send_message(hwnd as usize, SBM_SETSCROLLINFO, redraw as WPARAM, info as LPARAM) as i32;
    }
    update(hwnd, bar, info, redraw).unwrap_or(0)
}

pub(super) unsafe fn get_pos(hwnd: HWND, bar: i32) -> i32 {
    if !valid(hwnd, bar, false) {
        return 0;
    }
    if bar == SB_CTL {
        return send_message(hwnd as usize, SBM_GETPOS, 0, 0) as i32;
    }
    with_bar(hwnd, bar, false, |b| b.pos).unwrap_or(0)
}

pub(super) unsafe fn set_pos(hwnd: HWND, bar: i32, pos: i32, redraw: BOOL) -> i32 {
    let words = [SI_SIZE, SIF_POS | SIF_RETURNPREV, 0, 0, 0, pos as u32, 0];
    set_info(hwnd, bar, words.as_ptr().cast(), redraw)
}

unsafe fn read_range(hwnd: HWND, bar: i32, min: *mut i32, max: *mut i32) -> BOOL {
    if (!min.is_null() && !guest::valid(min as usize, 4, true))
        || (!max.is_null() && !guest::valid(max as usize, 4, true))
    {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let bounds = with_bar(hwnd, bar, false, |b| (b.min, b.max));
    if bounds.is_none() && bar == SB_CTL {
        return FALSE;
    }
    // GetScrollRange succeeds with a zero range for a window that has not
    // allocated either standard bar. GetScrollInfo fails in that case.
    let (low, high) = bounds.unwrap_or_default();
    if !min.is_null() {
        min.write_unaligned(low);
    }
    if !max.is_null() {
        max.write_unaligned(high);
    }
    TRUE
}

pub(super) unsafe fn get_range(hwnd: HWND, bar: i32, min: *mut i32, max: *mut i32) -> BOOL {
    if !valid(hwnd, bar, false) {
        return FALSE;
    }
    if bar == SB_CTL {
        return send_message(hwnd as usize, SBM_GETRANGE, min as WPARAM, max as LPARAM) as BOOL;
    }
    read_range(hwnd, bar, min, max)
}

pub(super) unsafe fn set_range(hwnd: HWND, bar: i32, min: i32, max: i32, redraw: BOOL) -> BOOL {
    if !valid(hwnd, bar, false) {
        return FALSE;
    }
    let words = [SI_SIZE, SIF_RANGE, min as u32, max as u32, 0, 0, 0];
    if bar == SB_CTL {
        // A zero SBM_SETSCROLLINFO result is a valid position. Distinguish
        // inability to deliver the message from that valid return value.
        return message::send_message_timeout(
            hwnd as usize,
            SBM_SETSCROLLINFO,
            redraw as WPARAM,
            words.as_ptr() as LPARAM,
            INFINITE,
        )
        .is_some() as BOOL;
    }
    update(hwnd, bar, words.as_ptr().cast(), redraw).is_some() as BOOL
}

const TOP_ARROW: usize = 1;
const TOP_TRACK: usize = 2;
const THUMB: usize = 3;
const BOTTOM_TRACK: usize = 4;
const BOTTOM_ARROW: usize = 5;

#[derive(Clone, Copy)]
struct Layout {
    length: i32,
    arrow: i32,
    thumb: i32,
    size: i32,
}

fn scale(value: i32, extent: i32, range: i64) -> i32 {
    ((i64::from(value) * i64::from(extent) + range / 2) / range) as i32
}

impl Layout {
    unsafe fn new(hwnd: HWND, length: i32, b: Bar) -> Self {
        let metric = GetSystemMetrics(2);
        let mut layout = Self {
            length,
            arrow: metric,
            thumb: 0,
            size: 0,
        };
        if length <= metric * 2 + 4 {
            layout.arrow = length.saturating_sub(4).max(0) / 2;
            return layout;
        }
        let track = length - 2 * metric;
        let size = if b.page == 0 {
            metric
        } else {
            let min_thumb = scale(17, window::GetDpiForWindow(hwnd) as i32, 96);
            scale(track, b.page, i64::from(b.max - b.min) + 1).max(min_thumb)
        };
        if size > track || b.arrows == ESB_DISABLE_BOTH {
            return layout;
        }
        let span = b.last() - b.min;
        let offset = if span == 0 {
            0
        } else {
            scale(
                b.tracking_pos().clamp(b.min, b.last()) - b.min,
                track - size,
                i64::from(span),
            )
        };
        layout.thumb = metric + offset;
        layout.size = size;
        layout
    }

    fn hit(&self, point: i32) -> usize {
        if point < self.arrow {
            TOP_ARROW
        } else if point >= self.length - self.arrow {
            BOTTOM_ARROW
        } else if point < self.thumb {
            TOP_TRACK
        } else if point < self.thumb + self.size {
            THUMB
        } else {
            BOTTOM_TRACK
        }
    }

    fn position(self, point: i32, b: Bar) -> i32 {
        let pixels = self.length - self.arrow * 2 - self.size;
        if pixels <= 0 {
            return b.min;
        }
        let offset = point.saturating_sub(self.arrow).clamp(0, pixels);
        b.min + scale(offset, b.last() - b.min, i64::from(pixels))
    }
}

#[repr(C)]
struct ScrollBarInfo {
    size: u32,
    rect: RECT,
    line: i32,
    thumb_top: i32,
    thumb_bottom: i32,
    reserved: i32,
    state: [u32; 6],
}
const _: () = assert!(std::mem::size_of::<ScrollBarInfo>() == SBI_SIZE as usize);

unsafe fn geometry(hwnd: HWND, bar: i32) -> Option<ScrollBarInfo> {
    const UNAVAILABLE: u32 = 1;
    const PRESSED: u32 = 8;
    const INVISIBLE: u32 = 0x8000;
    const OFFSCREEN: u32 = 0x10000;
    const WS_EX_LEFTSCROLLBAR: u32 = 0x4000;
    const WS_EX_LAYOUTRTL: u32 = 0x0040_0000;
    let h = hwnd as usize;
    let w = window::get(h)?;
    let b = with_bar(hwnd, bar, true, |b| *b)?;
    let (style, exstyle, enabled) = {
        let d = w.data();
        (d.style, d.exstyle, d.enabled)
    };
    let origin = window::client_origin_screen(h)?;
    let (width, height) = window::client_size(h)?;
    let mut rect = RECT::new(
        origin.x,
        origin.y,
        origin.x.saturating_add(width),
        origin.y.saturating_add(height),
    );
    let mut state = [0u32; 6];
    let vertical = match bar {
        SB_HORZ => {
            if style & ws::HSCROLL == 0 {
                state[0] = INVISIBLE;
            }
            rect.top = rect.bottom;
            rect.bottom = rect.top.saturating_add(GetSystemMetrics(3));
            false
        }
        SB_VERT => {
            if style & ws::VSCROLL == 0 {
                state[0] = INVISIBLE;
            }
            if (exstyle & WS_EX_LEFTSCROLLBAR != 0) ^ (exstyle & WS_EX_LAYOUTRTL != 0) {
                rect.right = rect.left;
                rect.left = rect.right.saturating_sub(GetSystemMetrics(2));
            } else {
                rect.left = rect.right;
                rect.right = rect.left.saturating_add(GetSystemMetrics(2));
            }
            true
        }
        _ => {
            if !enabled {
                state[0] = UNAVAILABLE;
            }
            style & 1 != 0 // SBS_VERT
        }
    };
    let layout = Layout::new(hwnd, if vertical { height } else { width }, b);
    if b.min == b.last() {
        state[0] |= if state[0] & INVISIBLE != 0 {
            OFFSCREEN
        } else {
            UNAVAILABLE
        };
    }
    if b.arrows & 1 != 0 {
        state[TOP_ARROW] = UNAVAILABLE;
    }
    if b.arrows & 2 != 0 {
        state[BOTTOM_ARROW] = UNAVAILABLE;
    }
    if b.pos == b.min {
        state[TOP_TRACK] = INVISIBLE;
    }
    if b.pos == b.last() {
        state[BOTTOM_TRACK] = INVISIBLE;
    }
    if let Some(t) = b.tracking {
        if t.pressed && input::GetCapture() == hwnd {
            state[t.part] |= PRESSED;
        }
    }
    Some(ScrollBarInfo {
        size: SBI_SIZE,
        rect,
        line: layout.arrow,
        thumb_top: layout.thumb,
        thumb_bottom: layout.thumb + layout.size,
        reserved: 0,
        state,
    })
}

unsafe fn bar_info(hwnd: HWND, bar: i32, out: *mut u8) -> BOOL {
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(out as usize, 4, false) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    if out.cast::<u32>().read_unaligned() != SBI_SIZE {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(out as usize, SBI_SIZE as usize, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let Some(info) = geometry(hwnd, bar) else {
        return FALSE;
    };
    out.cast::<ScrollBarInfo>().write_unaligned(info);
    TRUE
}

pub(super) unsafe fn get_bar_info(hwnd: HWND, id: i32, out: *mut u8) -> BOOL {
    let bar = match id {
        OBJID_CLIENT => SB_CTL,
        OBJID_HSCROLL => SB_HORZ,
        OBJID_VSCROLL => SB_VERT,
        _ => {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
    };
    if !valid(hwnd, bar, false) {
        return FALSE;
    }
    if bar == SB_CTL {
        return send_message(hwnd as usize, SBM_GETSCROLLBARINFO, 0, out as LPARAM) as BOOL;
    }
    bar_info(hwnd, bar, out)
}

const WM_CANCELMODE: u32 = 0x1f;
const WM_NCLBUTTONDOWN: u32 = 0xa1;
const WM_NCLBUTTONDBLCLK: u32 = 0xa3;
const WM_SYSTIMER: u32 = 0x118;
const SCROLL_TIMER: usize = 0;
const HTHSCROLL: usize = 6;
const HTVSCROLL: usize = 7;

/// Recover the full nTrackPos during a synchronous standard-bar notification.
/// Synthetic messages and separate scrollbar controls keep their packed value.
pub(super) fn tracked_position(hwnd: usize, bar: i32, wp: WPARAM) -> Option<i32> {
    if !matches!(wp as u16, 4 | 5) {
        return None;
    }
    let states = states().lock().unwrap_or_else(|e| e.into_inner());
    let track = states.get(&hwnd)?.standard.as_ref()?.get(bar as usize)?.tracking?;
    (track.part == THUMB && track.pos as u16 == (wp >> 16) as u16).then_some(track.pos)
}

fn notify(hwnd: HWND, bar: i32, code: u32, pos: i32) {
    let Some(w) = window::get(hwnd as usize) else { return };
    let (owner, vertical, control) = if bar == SB_CTL {
        let d = w.data();
        (d.parent, d.style & 1 != 0, hwnd as LPARAM)
    } else {
        (hwnd as usize, bar == SB_VERT, 0)
    };
    if owner == 0 {
        return;
    }
    let msg = if vertical {
        0x115 /* WM_VSCROLL */
    } else {
        0x114 /* WM_HSCROLL */
    };
    let wparam = code | (pos as u32) << 16;
    send_message(owner, msg, wparam as WPARAM, control);
}

unsafe fn repeat(hwnd: HWND, bar: i32, part: usize, first: bool) {
    let code = match part {
        TOP_ARROW => 0,
        BOTTOM_ARROW => 1,
        TOP_TRACK => 2,
        BOTTOM_TRACK => 3,
        _ => return,
    };
    notify(hwnd, bar, code, 0);
    if input::GetCapture() == hwnd
        && with_bar(hwnd, bar, false, |b| {
            b.tracking.is_some_and(|t| t.part == part && t.pressed)
        }) == Some(true)
    {
        message::SetSystemTimer(hwnd, SCROLL_TIMER, if first { 200 } else { 50 }, 0);
    }
}

unsafe fn stop(hwnd: HWND, bar: i32) {
    if with_bar(hwnd, bar, false, |b| b.tracking.take())
        .flatten()
        .is_some_and(|t| t.part != THUMB)
    {
        message::KillSystemTimer(hwnd, SCROLL_TIMER);
    }
}

unsafe fn mouse(hwnd: HWND, bar: i32, msg: u32, lp: LPARAM) {
    let h = hwnd as usize;
    let Some(w) = window::get(h) else { return };
    let (style, enabled) = {
        let d = w.data();
        (d.style, d.enabled)
    };
    let Some(b) = with_bar(hwnd, bar, false, |b| *b) else {
        return;
    };
    if matches!(msg, wm::CAPTURECHANGED | WM_CANCELMODE) {
        stop(hwnd, bar);
        if msg == WM_CANCELMODE && input::GetCapture() == hwnd {
            input::ReleaseCapture();
        }
        return;
    }
    if msg == WM_SYSTIMER {
        if let Some(t) = b.tracking.filter(|t| t.pressed && input::GetCapture() == hwnd) {
            repeat(hwnd, bar, t.part, false);
        } else {
            stop(hwnd, bar);
        }
        return;
    }
    let mut x = lp as i16 as i32;
    let mut y = (lp >> 16) as i16 as i32;
    let Some((width, height)) = (if bar == SB_CTL {
        window::client_size(h)
    } else {
        let Some(g) = geometry(hwnd, bar) else { return };
        // Standard scrollbar down events use screen coordinates. Subsequent
        // captured messages are relative to the window's client origin.
        if msg != wm::LBUTTONDOWN {
            let Some(origin) = window::client_origin_screen(h) else {
                return;
            };
            x = x.saturating_add(origin.x);
            y = y.saturating_add(origin.y);
        }
        x = x.saturating_sub(g.rect.left);
        y = y.saturating_sub(g.rect.top);
        Some((g.rect.width(), g.rect.height()))
    }) else {
        return;
    };
    let vertical = bar == SB_VERT || (bar == SB_CTL && style & 1 != 0);
    let point = if vertical { y } else { x };
    let layout = Layout::new(hwnd, if vertical { height } else { width }, b);
    let inside = x >= 0 && y >= 0 && x < width && y < height;
    match msg {
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK => {
            if !enabled || !inside || b.arrows == ESB_DISABLE_BOTH {
                return;
            }
            let part = layout.hit(point);
            if (part == TOP_ARROW && b.arrows & 1 != 0) || (part == BOTTOM_ARROW && b.arrows & 2 != 0) {
                return;
            }
            if bar == SB_CTL && style & ws::TABSTOP != 0 {
                input::SetFocus(hwnd);
            }
            if !window::exists(h) {
                return;
            }
            input::SetCapture(hwnd);
            if input::GetCapture() != hwnd {
                return;
            }
            with_bar(hwnd, bar, false, |st| {
                st.tracking = Some(Tracking {
                    part,
                    grab_offset: point.saturating_sub(layout.thumb),
                    pos: st.pos,
                    pressed: true,
                });
            });
            repeat(hwnd, bar, part, true);
        }
        wm::MOUSEMOVE if input::GetCapture() == hwnd => {
            let Some(mut t) = b.tracking else { return };
            if t.part == THUMB {
                let pos = layout.position(point.saturating_sub(t.grab_offset), b);
                if pos == t.pos {
                    return;
                }
                t.pos = pos;
                with_bar(hwnd, bar, false, |st| st.tracking = Some(t));
                notify(hwnd, bar, 5 /* SB_THUMBTRACK */, pos);
            } else {
                let pressed = inside && layout.hit(point) == t.part;
                if t.pressed == pressed {
                    return;
                }
                t.pressed = pressed;
                with_bar(hwnd, bar, false, |st| st.tracking = Some(t));
                if pressed {
                    repeat(hwnd, bar, t.part, false);
                } else {
                    message::KillSystemTimer(hwnd, SCROLL_TIMER);
                }
            }
        }
        wm::LBUTTONUP if input::GetCapture() == hwnd => {
            let Some(t) = b.tracking else { return };
            if t.part == THUMB {
                // Leave nTrackPos available throughout the synchronous notification.
                notify(hwnd, bar, 4 /* SB_THUMBPOSITION */, t.pos);
            }
            stop(hwnd, bar);
            if input::GetCapture() == hwnd {
                input::ReleaseCapture();
            }
            notify(hwnd, bar, 8 /* SB_ENDSCROLL */, 0);
        }
        _ => return,
    }
    if window::exists(h) {
        invalidate(hwnd, bar);
    }
}

pub(super) unsafe fn window_message(h: usize, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let hwnd = h as HWND;
    match msg {
        wm::NCHITTEST => {
            let style = window::get(h)?.data().style;
            if style & (ws::HSCROLL | ws::VSCROLL) == 0 {
                return None;
            }
            let x = lp as i16 as i32;
            let y = (lp >> 16) as i16 as i32;
            if !window::window_rect_screen(h)?.contains(x, y) {
                return None;
            }
            for (bit, bar, hit) in [(ws::HSCROLL, SB_HORZ, HTHSCROLL), (ws::VSCROLL, SB_VERT, HTVSCROLL)] {
                if style & bit != 0 && geometry(hwnd, bar)?.rect.contains(x, y) {
                    return Some(hit as LRESULT);
                }
            }
            None
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if matches!(wp, HTHSCROLL | HTVSCROLL) => {
            let command = if wp == HTHSCROLL {
                defproc::SC_HSCROLL
            } else {
                defproc::SC_VSCROLL
            };
            Some(send_message(h, wm::SYSCOMMAND, command | wp, lp))
        }
        wm::SYSCOMMAND => {
            let (bar, style) = match wp & 0xfff0 {
                defproc::SC_HSCROLL => (SB_HORZ, ws::HSCROLL),
                defproc::SC_VSCROLL => (SB_VERT, ws::VSCROLL),
                _ => return None,
            };
            if window::get(h)?.data().style & style == 0 {
                return None;
            }
            with_bar(hwnd, bar, true, |_| ())?;
            mouse(hwnd, bar, wm::LBUTTONDOWN, lp);
            Some(0)
        }
        wm::MOUSEMOVE | wm::LBUTTONUP | WM_CANCELMODE | wm::CAPTURECHANGED | WM_SYSTIMER => {
            if msg == WM_SYSTIMER && wp != SCROLL_TIMER {
                return None;
            }
            let bar = {
                let locked = states().lock().unwrap_or_else(|e| e.into_inner());
                locked
                    .get(&h)?
                    .standard
                    .as_ref()?
                    .iter()
                    .position(|b| b.tracking.is_some())? as i32
            };
            mouse(hwnd, bar, msg, lp);
            Some(0)
        }
        _ => None,
    }
}

unsafe fn align(hwnd: HWND, lp: LPARAM) {
    if !guest::valid(lp as usize, std::mem::size_of::<window::CREATESTRUCT>(), false) {
        return;
    }
    let cs = (lp as *const window::CREATESTRUCT).read_unaligned();
    let style = cs.style as u32;
    if style & (SBS_TOPLEFTALIGN | SBS_BOTTOMRIGHTALIGN) == 0 {
        return;
    }
    let box_style = style & (SBS_SIZEBOX | SBS_SIZEGRIP) != 0;
    let width = if box_style || style & SBS_VERT != 0 {
        GetSystemMetrics(2) + 1
    } else {
        cs.cx
    };
    let height = if box_style || style & SBS_VERT == 0 {
        GetSystemMetrics(3) + 1
    } else {
        cs.cy
    };
    let (x, y) = if style & SBS_TOPLEFTALIGN != 0 {
        (cs.x, cs.y)
    } else {
        (
            cs.x.saturating_add(cs.cx.saturating_sub(width)),
            cs.y.saturating_add(cs.cy.saturating_sub(height)),
        )
    };
    window::MoveWindow(hwnd, x, y, width, height, FALSE);
}

unsafe fn update_focus_caret(hwnd: HWND, entering: bool) {
    let h = hwnd as usize;
    let Some(w) = window::get(h) else { return };
    let style = w.data().style;
    if style & (SBS_SIZEBOX | SBS_SIZEGRIP) != 0 {
        return;
    }
    let Some(b) = with_bar(hwnd, SB_CTL, false, |b| *b) else {
        return;
    };
    let (width, height) = window::client_size(h).unwrap_or_default();
    let vertical = style & SBS_VERT != 0;
    let layout = Layout::new(hwnd, if vertical { height } else { width }, b);
    let (x, y, cx, cy) = if vertical {
        (1, layout.thumb + 1, width - 2, layout.size - 2)
    } else {
        (layout.thumb + 1, 1, layout.size - 2, height - 2)
    };
    let old = caret::info(crate::teb::thread_id()).filter(|c| c.0 == h);
    if cx <= 0 || cy <= 0 {
        if old.is_some() {
            caret::destroy(Some(h));
        }
        return;
    }
    let create = entering || old.is_none_or(|(_, rect, _)| rect.width() != cx || rect.height() != cy);
    if create && CreateCaret(hwnd, 1, cx, cy) == FALSE {
        return;
    }
    SetCaretPos(x, y);
    if create {
        ShowCaret(hwnd);
    }
}

// Wine include/winuser.h SCROLL_TRACKING_INFO and user_main.c
// User32DrawScrollBar. The callback receives a snapshot of the drag
// and a private, mutable copy of the area. It can reenter or unregister.
#[repr(C)]
#[derive(Default)]
struct TrackInfo {
    window: usize,
    bar: i32,
    thumb_offset: i32,
    position: i32,
    vertical: BOOL,
    hit: u32,
    reserved: u32,
}

const _: () = assert!(std::mem::size_of::<TrackInfo>() == 32);

unsafe fn hook_draw(
    hwnd: HWND,
    dc: usize,
    bar: i32,
    mut area: RECT,
    vertical: bool,
    info: &ScrollBarInfo,
) -> bool {
    let Some(target) = misc::scroll_draw_target() else {
        return false;
    };
    let Some(b) = with_bar(hwnd, bar, false, |b| *b) else {
        return false;
    };
    let mut track = TrackInfo::default();
    if let Some(t) = b.tracking {
        track = TrackInfo {
            window: hwnd as usize,
            bar,
            thumb_offset: info.thumb_top,
            position: t.pos,
            vertical: vertical as BOOL,
            hit: t.part as u32,
            reserved: 0,
        };
    }
    crate::call_guest13(
        target,
        [
            hwnd as u64,
            dc as u64,
            bar as u64,
            track.hit as u64,
            std::ptr::addr_of_mut!(track) as u64,
            1, // both arrows
            1, // interior
            std::ptr::addr_of_mut!(area) as u64,
            b.arrows as u64,
            info.line as u64,
            info.thumb_top as u64,
            (info.thumb_bottom - info.thumb_top) as u64,
            vertical as u64,
        ],
    )
    .is_some()
}

unsafe fn draw(hwnd: HWND, canvas: paint::Canvas) {
    let h = hwnd as usize;
    let Some(w) = window::get(h) else { return };
    let style = w.data().style;
    let dc = canvas.dc;
    let mut client = canvas.client;
    if misc::scroll_draw_target().is_some() {
        if let Some(info) = geometry(hwnd, SB_CTL) {
            if hook_draw(hwnd, dc, SB_CTL, client, style & SBS_VERT != 0, &info) {
                if window::exists(h) {
                    caret::draw(h, dc);
                }
                return;
            }
        }
    }
    if style & SBS_SIZEGRIP != 0 {
        misc::DrawFrameControl(dc, &mut client, 3, 8);
        return;
    }
    if style & SBS_SIZEBOX != 0 {
        misc::FillRect(dc, &client, misc::GetSysColorBrush(15));
        return;
    }
    let brush = canvas.background(h, paint::CTLCOLORSCROLLBAR, 0);
    let Some(info) = geometry(hwnd, SB_CTL) else { return };
    draw_parts(dc, client, canvas.clip, style & SBS_VERT != 0, &info, brush);
    caret::draw(h, dc);
}

/// Standard bars live outside the client area. The caller supplies a window
/// DC with its origin at the upper-left of the outer rectangle, including
/// any viewport translation while recursively processing WM_PRINT.
pub(super) unsafe fn draw_nonclient(h: usize, dc: usize, outer: RECT) -> bool {
    let Some(w) = window::get(h) else { return false };
    let style = w.data().style;
    if style & (ws::VSCROLL | ws::HSCROLL) == 0 {
        return true;
    }
    let mut bounds = gdi32::GdiRect::default();
    match gdi32::GetClipBox(dc, &mut bounds) {
        0 => return false,
        1 => return true,
        _ => (),
    }
    let clip = RECT::new(bounds.left, bounds.top, bounds.right, bounds.bottom);
    let mut ok = true;
    for (bar, flag) in [(SB_HORZ, ws::HSCROLL), (SB_VERT, ws::VSCROLL)] {
        if style & flag == 0 {
            continue;
        }
        let Some(info) = geometry(h as HWND, bar) else {
            return false;
        };
        let r = info.rect;
        let area = RECT::new(
            r.left.saturating_sub(outer.left),
            r.top.saturating_sub(outer.top),
            r.right.saturating_sub(outer.left),
            r.bottom.saturating_sub(outer.top),
        );
        if area.intersect(&clip).is_some()
            && !hook_draw(h as HWND, dc, bar, area, bar == SB_VERT, &info)
        {
            ok &= draw_parts(dc, area, clip, bar == SB_VERT, &info, misc::GetSysColorBrush(0));
        }
    }
    ok
}

unsafe fn draw_parts(dc: usize, area: RECT, clip: RECT, vertical: bool, info: &ScrollBarInfo, brush: usize) -> bool {
    let length = if vertical { area.height() } else { area.width() };
    let segment = |start: i32, end: i32| {
        if vertical {
            RECT::new(
                area.left,
                area.top.saturating_add(start),
                area.right,
                area.top.saturating_add(end),
            )
        } else {
            RECT::new(
                area.left.saturating_add(start),
                area.top,
                area.left.saturating_add(end),
                area.bottom,
            )
        }
    };
    let mut ok = true;
    let track = segment(info.line, length - info.line);
    if track.intersect(&clip).is_some() {
        ok &= misc::FillRect(dc, &track, brush) != 0;
    }
    if info.thumb_top != 0 {
        for (part, rect) in [
            (TOP_TRACK, segment(info.line, info.thumb_top)),
            (BOTTOM_TRACK, segment(info.thumb_bottom, length - info.line)),
        ] {
            if info.state[part] & 8 != 0 && rect.intersect(&clip).is_some() {
                ok &= misc::InvertRect(dc, &rect) != FALSE;
            }
        }
        let mut thumb = segment(info.thumb_top, info.thumb_bottom);
        if thumb.intersect(&clip).is_some() {
            ok &= misc::FillRect(dc, &thumb, misc::GetSysColorBrush(15)) != 0;
            ok &= misc::DrawEdge(dc, &mut thumb, 5 /* EDGE_RAISED */, 15 /* BF_RECT */) != FALSE;
        }
    }
    for (part, mut rect, direction) in [
        (TOP_ARROW, segment(0, info.line), if vertical { 0 } else { 2 }),
        (
            BOTTOM_ARROW,
            segment(length - info.line, length),
            if vertical { 1 } else { 3 },
        ),
    ] {
        if rect.intersect(&clip).is_none() {
            continue;
        }
        let mut flags = direction;
        if info.state[part] & 1 != 0 {
            flags |= 0x100;
        }
        if info.state[part] & 8 != 0 {
            flags |= 0x200;
        }
        ok &= misc::DrawFrameControl(dc, &mut rect, 3 /* DFC_SCROLL */, flags) != FALSE;
    }
    ok
}

// The guest-facing function takes five additional 32-bit arguments
// on the stack. Each occupies a full Win64 slot, unlike Darwin ARM64.
crate::win64_bridge!(fn original_draw(
    HWND, usize, i32, u32, *const u8, BOOL, BOOL, *const RECT,
    u32, i32, i32, i32, BOOL,
) -> ());

pub(in crate::user32) fn original_draw_entry() -> usize {
    crate::bridge_entry!(original_draw) as usize
}

/// The original slot returned by Wine's RegisterUserApiHook. Coordinates
/// are provided by the caller, unlike GetScrollBarInfo's screen coordinates.
unsafe extern "win64" fn original_draw(
    hwnd: HWND,
    dc: usize,
    bar: i32,
    hit: u32,
    tracking: *const u8,
    arrows: BOOL,
    interior: BOOL,
    rect: *const RECT,
    flags: u32,
    line: i32,
    thumb_top: i32,
    thumb_size: i32,
    vertical: BOOL,
) {
    let Some(w) = window::get(hwnd as usize) else {
        return;
    };
    if !matches!(bar, SB_HORZ | SB_VERT | SB_CTL) || !guest::valid(rect as usize, 16, false) {
        set_error(e::INVALID_PARAMETER);
        return;
    }
    let area = rect.read_unaligned();
    let Some(width) = area.right.checked_sub(area.left) else {
        return;
    };
    let Some(height) = area.bottom.checked_sub(area.top) else {
        return;
    };
    let length = if vertical != FALSE { height } else { width };
    let Some(thumb_bottom) = thumb_top.checked_add(thumb_size) else {
        return;
    };
    if width <= 0
        || height <= 0
        || !(0..=length / 2).contains(&line)
        || thumb_top < 0
        || thumb_size < 0
        || thumb_bottom > length
    {
        return;
    }
    let style = w.data().style;
    if bar == SB_CTL && style & (SBS_SIZEBOX | SBS_SIZEGRIP) != 0 {
        misc::FillRect(dc, &area, misc::GetSysColorBrush(15));
        if style & SBS_SIZEGRIP != 0 {
            let mut grip = area;
            grip.left = grip
                .left
                .max(grip.right.saturating_sub(GetSystemMetrics(2) + 1));
            grip.top = grip
                .top
                .max(grip.bottom.saturating_sub(GetSystemMetrics(3) + 1));
            misc::DrawFrameControl(dc, &mut grip, 3, 8);
        }
        return;
    }
    let mut state = [0; 6];
    state[TOP_ARROW] = flags & 1;
    state[BOTTOM_ARROW] = (flags >> 1) & 1;
    if !tracking.is_null()
        && guest::valid(tracking as usize, 28, false)
        && (1..=5).contains(&hit)
        && input::GetCapture() == hwnd
        && tracking.add(20).cast::<BOOL>().read_unaligned() == vertical
        && tracking.add(24).cast::<u32>().read_unaligned() == hit
    {
        state[hit as usize] |= 8;
    }
    let info = ScrollBarInfo {
        size: SBI_SIZE,
        rect: area,
        line,
        thumb_top,
        thumb_bottom,
        reserved: 0,
        state,
    };
    let vertical = vertical != FALSE;
    let brush = misc::GetSysColorBrush(0);
    let segment = |start: i32, end: i32| {
        if vertical {
            RECT::new(area.left, area.top + start, area.right, area.top + end)
        } else {
            RECT::new(area.left + start, area.top, area.left + end, area.bottom)
        }
    };
    if arrows != FALSE && line != 0 {
        draw_parts(dc, area, segment(0, line), vertical, &info, brush);
        draw_parts(
            dc,
            area,
            segment(length - line, length),
            vertical,
            &info,
            brush,
        );
    }
    if interior != FALSE {
        draw_parts(
            dc,
            area,
            segment(line, length - line),
            vertical,
            &info,
            brush,
        );
    }
    if bar == SB_CTL && input::GetFocus() == hwnd {
        update_focus_caret(hwnd, false);
    }
}

pub(in crate::user32) unsafe fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        wm::CREATE => {
            let Some(w) = window::get(hwnd as usize) else {
                return -1;
            };
            let arrows = if w.data().enabled { 0 } else { ESB_DISABLE_BOTH };
            states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(hwnd as usize)
                .or_default()
                .control = Some(Bar {
                arrows,
                ..Bar::default()
            });
            align(hwnd, lp);
            0
        }
        wm::PAINT | paint::PRINTCLIENT if wp != 0 || msg == wm::PAINT => {
            paint::dispatch(hwnd as usize, wp, |canvas| draw(hwnd, canvas))
        }
        wm::ERASEBKGND => 1, // The scrollbar draws its entire client area in WM_PAINT.
        wm::SETFOCUS => {
            update_focus_caret(hwnd, true);
            0
        }
        wm::KILLFOCUS => {
            caret::destroy(Some(hwnd as usize));
            0
        }
        wm::SIZE => {
            if input::focus_window() == hwnd as usize {
                update_focus_caret(hwnd, false);
            }
            window::InvalidateRect(hwnd, std::ptr::null(), FALSE);
            0
        }
        wm::ENABLE => {
            with_bar(hwnd, SB_CTL, false, |b| {
                b.arrows = if wp != 0 { 0 } else { ESB_DISABLE_BOTH }
            });
            0
        }
        wm::GETDLGCODE => DLGC_WANTARROWS,
        wm::KEYDOWN => {
            let code = match wp {
                0x25 | 0x26 => 0, // VK_LEFT / VK_UP
                0x27 | 0x28 => 1, // VK_RIGHT / VK_DOWN
                0x21 => 2,
                0x22 => 3,
                0x24 => 6,
                0x23 => 7,
                _ => return 0,
            };
            if lp & 0x40000000 == 0 && input::focus_window() == hwnd as usize {
                HideCaret(hwnd);
            }
            notify(hwnd, SB_CTL, code, 0);
            0
        }
        wm::KEYUP => {
            if input::focus_window() == hwnd as usize {
                ShowCaret(hwnd);
            }
            0
        }
        WM_SYSTIMER if wp == SCROLL_TIMER && with_bar(hwnd, SB_CTL, false, |b| b.tracking.is_some()) == Some(true) => {
            mouse(hwnd, SB_CTL, msg, lp);
            0
        }
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK | wm::MOUSEMOVE | wm::LBUTTONUP | wm::CAPTURECHANGED | WM_CANCELMODE => {
            if matches!(msg, wm::LBUTTONDOWN | wm::LBUTTONDBLCLK) {
                if let Some(w) = window::get(hwnd as usize) {
                    let (style, exstyle, parent) = {
                        let d = w.data();
                        (d.style, d.exstyle, d.parent)
                    };
                    if style & SBS_SIZEGRIP != 0 {
                        let corner = if exstyle & 0x400000 != 0 { 7 } else { 8 };
                        if parent != 0 {
                            send_message(parent, wm::SYSCOMMAND, defproc::SC_SIZE + corner, lp);
                        }
                        return 0;
                    }
                    if style & SBS_SIZEBOX != 0 {
                        return 0;
                    }
                }
            }
            mouse(hwnd, SB_CTL, msg, lp);
            0
        }
        SBM_GETSCROLLINFO => read_info(hwnd, SB_CTL, lp as *mut u8) as LRESULT,
        SBM_SETSCROLLINFO => update(hwnd, SB_CTL, lp as *const u8, wp as BOOL).unwrap_or(0) as LRESULT,
        SBM_GETSCROLLBARINFO => bar_info(hwnd, SB_CTL, lp as *mut u8) as LRESULT,
        SBM_GETPOS => with_bar(hwnd, SB_CTL, false, |b| b.pos).unwrap_or(0) as LRESULT,
        SBM_SETPOS => {
            let words = [SI_SIZE, SIF_POS | SIF_RETURNPREV, 0, 0, 0, wp as u32, 0];
            update(hwnd, SB_CTL, words.as_ptr().cast(), lp as BOOL).unwrap_or(0) as LRESULT
        }
        SBM_GETRANGE => read_range(hwnd, SB_CTL, wp as *mut i32, lp as *mut i32) as LRESULT,
        SBM_SETRANGE | SBM_SETRANGEREDRAW => {
            let words = [SI_SIZE, SIF_RANGE | SIF_RETURNPREV, wp as u32, lp as u32, 0, 0, 0];
            let old = update(hwnd, SB_CTL, words.as_ptr().cast(), (msg == SBM_SETRANGEREDRAW) as BOOL);
            if old != with_bar(hwnd, SB_CTL, false, |b| b.pos) {
                old.unwrap_or(0) as LRESULT
            } else {
                0
            }
        }
        SBM_ENABLE_ARROWS => enable(hwnd, SB_CTL, wp as u32) as LRESULT,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{EXPORTS, TEST_SERIAL};
    use std::ptr::{null, null_mut};

    unsafe fn make_window(parent: HWND, class: &str, style: u32) -> HWND {
        let class = crate::strings::to_wide_z(class);
        let hwnd = window::CreateWindowExW(
            0,
            class.as_ptr(),
            null(),
            style,
            24,
            32,
            300,
            200,
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    #[test]
    fn standard_scroll_bars_share_allocation_and_keep_independent_ranges() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let h = make_window(null_mut(), "Static", ws::POPUP);
            let _h_guard = super::super::tests::WindowGuard(h);
            let mut buf = [0xadu8; 30];
            let info = buf.as_mut_ptr().add(1);
            let words = info.cast::<[i32; 7]>();
            let (mut min, mut max) = (-10, -10);
            assert_eq!(GetScrollRange(h, SB_VERT, &mut min, &mut max), TRUE);
            assert_eq!((min, max), (0, 0));
            words.write_unaligned([28, SIF_ALL as i32, -30, 36, 7, 300, 86]);
            assert_eq!(GetScrollInfo(h, SB_HORZ, info), FALSE);
            assert_eq!(SetScrollInfo(h, SB_VERT, info, FALSE), 30);
            assert_eq!(GetScrollPos(h, SB_VERT), 30);
            assert_eq!(GetScrollRange(h, SB_HORZ, &mut min, &mut max), TRUE);
            assert_eq!((min, max), (0, 100));
            assert_eq!(SetScrollPos(h, SB_VERT, -70, FALSE), 30);
            assert_eq!(GetScrollInfo(h, SB_VERT, info), TRUE);
            assert_eq!(words.read_unaligned(), [28, 23, -30, 36, 7, -30, -30]);
            words.write_unaligned([24, (SIF_TRACKPOS | SIF_PAGE) as i32, 1, 2, 3, 4, 5]);
            assert_eq!(GetScrollInfo(h, SB_VERT, info), TRUE);
            assert_eq!(words.read_unaligned(), [24, 18, 1, 2, 7, 4, 5]);
            assert_eq!((buf[0], buf[29]), (0xad, 0xad));
            words.write_unaligned([23, SIF_POS as i32, 0, 0, 0, 77, 0]);
            assert_eq!(SetScrollInfo(h, SB_VERT, info, TRUE), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            words.write_unaligned([28, 0x8000, 0, 0, 0, 77, 0]);
            assert_eq!(GetScrollInfo(h, SB_VERT, info), FALSE);
            assert_eq!(GetScrollPos(h, SB_VERT), -30);
            assert_eq!(GetScrollInfo(h, SB_HORZ, null_mut()), FALSE);
            assert_eq!(SetScrollRange(h, SB_BOTH, 0, 100, FALSE), FALSE);
            assert_eq!(SetScrollRange(h, SB_HORZ, i32::MIN, i32::MAX, FALSE), TRUE);
            assert_eq!(GetScrollRange(h, SB_HORZ, &mut min, &mut max), TRUE);
            assert_eq!((min, max), (0, 0));
            assert_eq!(SetScrollRange(h, SB_HORZ, i32::MIN, -1, FALSE), TRUE);
            assert_eq!(GetScrollRange(h, SB_HORZ, &mut min, &mut max), TRUE);
            assert_eq!((min, max), (i32::MIN, -1));
            assert_eq!(ShowScrollBar(h, SB_BOTH, TRUE), TRUE);
            assert_eq!(
                window::get(h as usize).unwrap().data().style & (ws::HSCROLL | ws::VSCROLL),
                ws::HSCROLL | ws::VSCROLL
            );
            assert_eq!(EnableScrollBar(h, SB_BOTH as u32, 1), TRUE);
            assert_eq!(EnableScrollBar(h, SB_BOTH as u32, 1), FALSE);
            let mut raw = [0xabu8; 62];
            let p = raw.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(SBI_SIZE);
            assert_eq!(GetScrollBarInfo(h, OBJID_HSCROLL, p), TRUE);
            let bar = p.cast::<ScrollBarInfo>().read_unaligned();
            assert_eq!(bar.state[TOP_ARROW] & 1, 1);
            assert_eq!(bar.rect.width(), window::client_size(h as usize).unwrap().0);
            assert_eq!((raw[0], raw[61]), (0xab, 0xab));
            assert_eq!(ShowScrollBar(h, SB_VERT, FALSE), TRUE);
            assert_eq!(GetScrollBarInfo(h, OBJID_VSCROLL, p), TRUE);
            assert_ne!(p.cast::<ScrollBarInfo>().read_unaligned().state[0] & 0x8000, 0);
            assert_eq!(GetScrollPos(h, SB_VERT), -30);
            assert_eq!(GetScrollBarInfo(h, 0, p), FALSE);
            assert_eq!(GetScrollBarInfo(h, OBJID_HSCROLL, null_mut()), FALSE);
            assert_eq!(EnableScrollBar(h, SB_CTL as u32, 3), FALSE);
            assert_eq!(window::DestroyWindow(h), TRUE);
            assert!(!states().lock().unwrap().contains_key(&(h as usize)));
            assert_eq!(ShowScrollBar(h, SB_VERT, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn scrollbar_messages_share_state_and_report_tracking_without_committing_it() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let owner = make_window(null_mut(), "Static", ws::POPUP);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            let h = make_window(owner, "ScrollBar", ws::CHILD | ws::VISIBLE);
            assert_eq!(EnableScrollBar(h, SB_CTL as u32, 3), TRUE);
            assert_eq!(window::IsWindowEnabled(h), FALSE);
            assert_eq!(EnableScrollBar(h, SB_CTL as u32, 0), TRUE);
            assert_eq!(window::IsWindowEnabled(h), TRUE);
            assert_eq!(SetScrollRange(h, SB_CTL, 0, 100, FALSE), TRUE);
            assert_eq!(SetScrollPos(h, SB_CTL, 20, FALSE), 0);
            assert_eq!(send_message(h as usize, SBM_SETPOS, 40, 0), 20);
            assert_eq!(GetScrollPos(h, SB_CTL), 40);
            let mut raw = [0u8; 10];
            let min = raw.as_mut_ptr().add(1).cast::<i32>();
            let max = raw.as_mut_ptr().add(5).cast::<i32>();
            assert_eq!(GetScrollRange(h, SB_CTL, min, max), TRUE);
            assert_eq!((min.read_unaligned(), max.read_unaligned()), (0, 100));
            let mut data = [0u32; 15];
            let p = data.as_mut_ptr().cast::<u8>();
            assert_eq!(GetScrollBarInfo(h, OBJID_CLIENT, p), FALSE);
            p.cast::<u32>().write_unaligned(SBI_SIZE);
            assert_eq!(GetScrollBarInfo(h, OBJID_CLIENT, p), TRUE);
            let info = p.cast::<ScrollBarInfo>().read_unaligned();
            assert_eq!(Some(info.rect), window::window_rect_screen(h as usize));
            let down = make_long(info.thumb_top + 1, 5);
            send_message(h as usize, wm::LBUTTONDOWN, 1, down);
            assert_eq!(input::GetCapture(), h);
            send_message(h as usize, wm::MOUSEMOVE, 1, make_long(299, 5));
            let mut words = [28u32, SIF_ALL, 0, 0, 0, 0, 0];
            assert_eq!(GetScrollInfo(h, SB_CTL, words.as_mut_ptr().cast()), TRUE);
            assert_eq!((words[5], words[6]), (40, 100));
            send_message(h as usize, wm::LBUTTONUP, 0, make_long(299, 5));
            assert!(input::GetCapture().is_null());
            assert_eq!(GetScrollInfo(h, SB_CTL, words.as_mut_ptr().cast()), TRUE);
            assert_eq!((words[5], words[6]), (40, 40));
            assert_eq!(window::DestroyWindow(owner), TRUE);
            assert!(!states().lock().unwrap().contains_key(&(h as usize)));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn nonclient_print_paints_both_standard_tracks_without_touching_client_pixels() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = make_window(null_mut(), "Static", ws::POPUP | ws::VSCROLL | ws::HSCROLL);
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let h = hwnd as usize;
            let outer = window::window_rect_screen(h).unwrap();
            let out = gdi32::CreateCompatibleDC(0);
            let bitmap = gdi32::CreateCompatibleBitmap(out, outer.width(), outer.height());
            let old = gdi32::SelectObject(out, bitmap);
            let sentinel = 0x00123456;
            let brush = gdi32::CreateSolidBrush(sentinel);
            assert_ne!(
                misc::FillRect(out, &RECT::new(0, 0, outer.width(), outer.height()), brush),
                0
            );
            gdi32::DeleteObject(brush);
            for bar in [SB_VERT, SB_HORZ] {
                assert_eq!(SetScrollRange(hwnd, bar, 0, 100, FALSE), TRUE);
                SetScrollPos(hwnd, bar, 50, TRUE);
            }
            assert_eq!(send_message(h, 0x317 /* WM_PRINT */, out, 2 /* PRF_NONCLIENT */), 1);
            let v = geometry(hwnd, SB_VERT).unwrap();
            let b = geometry(hwnd, SB_HORZ).unwrap();
            assert_eq!(gdi32::GetPixel(out, 12, 12), sentinel);
            let track = misc::GetSysColor(0);
            assert_ne!(track, sentinel);
            assert_eq!(
                gdi32::GetPixel(out, v.rect.left - outer.left + 4, v.rect.top - outer.top + v.line + 2),
                track
            );
            assert_eq!(
                gdi32::GetPixel(out, b.rect.left - outer.left + b.line + 2, b.rect.top - outer.top + 4),
                track
            );
            gdi32::SelectObject(out, old);
            gdi32::DeleteObject(bitmap);
            gdi32::DeleteDC(out);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn print_children_translates_and_clips_scrollbar_arrows_in_the_destination_dc() {
        use crate::misc::gdi32;
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let parent = make_window(null_mut(), "Static", ws::POPUP);
            let _parent_guard = super::super::tests::WindowGuard(parent);
            let bar = make_window(parent, "ScrollBar", ws::CHILD | ws::VISIBLE | SBS_VERT);
            assert_eq!(window::MoveWindow(bar, 24, 32, 18, 120, FALSE), TRUE);
            SetScrollRange(bar, SB_CTL, 0, 100, FALSE);
            SetScrollPos(bar, SB_CTL, 50, FALSE);
            window::ShowWindow(parent, window::SW_SHOWNOACTIVATE);
            let reference = window::GetDC(bar);
            send_message(bar as usize, paint::PRINTCLIENT, reference, 4);

            let out = gdi32::CreateCompatibleDC(0);
            let bitmap = gdi32::CreateCompatibleBitmap(out, 96, 96);
            let old = gdi32::SelectObject(out, bitmap);
            let sentinel = 0x00123456;
            let brush = gdi32::CreateSolidBrush(sentinel);
            assert_ne!(misc::FillRect(out, &RECT::new(0, 0, 96, 96), brush), 0);
            gdi32::DeleteObject(brush);
            let level = gdi32::SaveDC(out);
            assert!(gdi32::IntersectClipRect(out, 26, 34, 40, 76) > 1);
            // WM_PRINT, PRF_CLIENT | PRF_CHILDREN
            assert_eq!(send_message(parent as usize, 0x317, out, 4 | 16), 1);
            assert_eq!(gdi32::RestoreDC(out, level), TRUE);
            let mut arrow = std::collections::HashSet::new();
            for y in 0..46 {
                for x in 0..18 {
                    let pixel = gdi32::GetPixel(out, 24 + x, 32 + y);
                    if (2..16).contains(&x) && (2..44).contains(&y) {
                        let expected = gdi32::GetPixel(reference, x, y);
                        assert_eq!(pixel, expected, "child pixel ({x}, {y})");
                        if y < 16 {
                            arrow.insert(pixel);
                        }
                    } else {
                        assert_eq!(pixel, sentinel, "outside destination clip ({x}, {y})");
                    }
                }
            }
            assert!(arrow.len() > 1, "arrow glyph must contrast with its background");
            assert_eq!(gdi32::GetPixel(out, 8, 8), sentinel);
            window::ReleaseDC(bar, reference);
            gdi32::SelectObject(out, old);
            gdi32::DeleteObject(bitmap);
            gdi32::DeleteDC(out);
            assert_eq!(window::DestroyWindow(parent), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn scrollbar_control_alignment_pressed_track_pixels_and_focused_thumb() {
        use crate::misc::gdi32;
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let parent = make_window(null_mut(), "Static", ws::POPUP);
            let _parent_guard = super::super::tests::WindowGuard(parent);
            let hwnd = make_window(parent, "ScrollBar", ws::CHILD | SBS_VERT | SBS_BOTTOMRIGHTALIGN);
            let h = hwnd as usize;
            assert_eq!(window::client_size(h), Some((GetSystemMetrics(2) + 1, 200)));
            let origin = window::client_origin_screen(parent as usize).unwrap();
            let bar = geometry(hwnd, SB_CTL).unwrap();
            assert_eq!(bar.rect.right, origin.x + 24 + 300);
            assert_eq!(SetScrollRange(hwnd, SB_CTL, 0, 100, FALSE), TRUE);
            assert_eq!(SetScrollPos(hwnd, SB_CTL, 50, FALSE), 0);
            // The right-aligned test control extends past the parent.
            // Use an independent print bitmap, without the parent DC clip.
            let dc = gdi32::CreateCompatibleDC(0);
            let bitmap = gdi32::CreateCompatibleBitmap(dc, GetSystemMetrics(2) + 1, 200);
            let old = gdi32::SelectObject(dc, bitmap);
            send_message(h, paint::PRINTCLIENT, dc, 4);
            let bg = misc::GetSysColor(0);
            assert_eq!(gdi32::GetPixel(dc, 6, 35), bg);
            send_message(h, wm::LBUTTONDOWN, 1, make_long(6, 35));
            send_message(h, paint::PRINTCLIENT, dc, 4);
            assert_eq!(gdi32::GetPixel(dc, 6, 35), bg ^ 0x00ffffff);
            send_message(h, wm::LBUTTONUP, 0, make_long(6, 35));
            send_message(h, paint::PRINTCLIENT, dc, 4);
            assert_eq!(gdi32::GetPixel(dc, 6, 35), bg);
            gdi32::SelectObject(dc, old);
            gdi32::DeleteObject(bitmap);
            gdi32::DeleteDC(dc);
            input::SetFocus(hwnd);
            let tid = crate::teb::thread_id();
            let info = geometry(hwnd, SB_CTL).unwrap();
            let (owner, rect, visible) = caret::info(tid).unwrap();
            assert_eq!((owner, visible), (h, true));
            assert_eq!((rect.top, rect.bottom), (info.thumb_top + 1, info.thumb_bottom - 1));
            assert_eq!(SetScrollPos(hwnd, SB_CTL, 80, TRUE), 50);
            assert!(caret::info(tid).unwrap().1.top > rect.top);
            input::SetFocus(null_mut());
            assert!(caret::info(tid).is_none());
            assert_eq!(window::DestroyWindow(parent), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn standard_scrollbar_hit_test_capture_repeat_and_synchronous_track_info() {
        use crate::user32::{class, register_typed_host_wndproc};
        static NOTICES: Mutex<Vec<(usize, isize, i32)>> = Mutex::new(Vec::new());

        unsafe extern "win64" fn observe(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if msg == 0x115 {
                let mut info = [28u32, SIF_TRACKPOS, 0, 0, 0, 0, 0];
                GetScrollInfo(hwnd, SB_VERT, info.as_mut_ptr().cast());
                NOTICES.lock().unwrap().push((wp, lp, info[6] as i32));
                return 0;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }

        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let name = "ScrollMessagesTest";
            let cls = crate::strings::to_wide_z(name);
            let mut wc: class::WNDCLASSEX = std::mem::zeroed();
            wc.cb_size = std::mem::size_of_val(&wc) as u32;
            wc.class_name = cls.as_ptr() as usize;
            wc.wndproc = register_typed_host_wndproc(observe);
            assert_ne!(class::RegisterClassExW(&wc), 0);
            let hwnd = make_window(null_mut(), name, ws::POPUP | ws::VSCROLL);
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let h = hwnd as usize;
            assert_eq!(SetScrollRange(hwnd, SB_VERT, 0, 100, FALSE), TRUE);
            assert_eq!(SetScrollPos(hwnd, SB_VERT, 30, FALSE), 0);
            let bar = geometry(hwnd, SB_VERT).unwrap();
            let x = bar.rect.left + 2;
            let y = bar.rect.top + 2;
            let arrow = make_long(x, y);
            let thumb = make_long(x, y + bar.thumb_top);
            let origin = window::client_origin_screen(h).unwrap();
            let end = make_long(x - origin.x, bar.rect.bottom - origin.y - 1);
            assert_eq!(send_message(h, wm::NCHITTEST, 0, arrow), HTVSCROLL as LRESULT);
            send_message(h, WM_NCLBUTTONDOWN, HTVSCROLL, arrow);
            assert_eq!(input::GetCapture(), hwnd);
            assert_ne!(geometry(hwnd, SB_VERT).unwrap().state[TOP_ARROW] & 8, 0);
            send_message(h, WM_SYSTIMER, SCROLL_TIMER, 0);
            send_message(h, WM_CANCELMODE, 0, 0);
            assert!(input::GetCapture().is_null());
            assert_eq!(message::KillSystemTimer(hwnd, SCROLL_TIMER), FALSE);
            send_message(h, WM_NCLBUTTONDOWN, HTVSCROLL, thumb);
            send_message(h, wm::MOUSEMOVE, 1, end);
            send_message(h, wm::LBUTTONUP, 0, end);
            assert!(input::GetCapture().is_null());
            assert_eq!(GetScrollPos(hwnd, SB_VERT), 30);
            let notices = std::mem::take(&mut *NOTICES.lock().unwrap());
            assert_eq!(
                notices,
                [
                    (0, 0, 30),
                    (0, 0, 30),
                    (5 | 100 << 16, 0, 100),
                    (4 | 100 << 16, 0, 100),
                    (8, 0, 30)
                ]
            );
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn scroll_exports_match_the_declared_win64_functions() {
        let _: unsafe extern "win64" fn(HWND, i32, *const u8, BOOL) -> i32 = SetScrollInfo;
        let _: unsafe extern "win64" fn(HWND, i32, i32, i32, BOOL) -> BOOL = SetScrollRange;
        for (name, ptr) in [
            ("EnableScrollBar", EnableScrollBar as *const ()),
            ("GetScrollBarInfo", GetScrollBarInfo as *const ()),
            ("GetScrollInfo", GetScrollInfo as *const ()),
            ("SetScrollInfo", SetScrollInfo as *const ()),
            ("GetScrollPos", GetScrollPos as *const ()),
            ("SetScrollPos", SetScrollPos as *const ()),
            ("GetScrollRange", GetScrollRange as *const ()),
            ("SetScrollRange", SetScrollRange as *const ()),
            ("ShowScrollBar", ShowScrollBar as *const ()),
        ] {
            assert!(EXPORTS.iter().any(|e| e.name == name && e.ptr.0 == ptr), "{name}");
        }
    }
}
