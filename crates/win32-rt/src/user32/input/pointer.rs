//! Mouse history and mouse pointer frames. Adapted from Wine 12.0-rc2
//! server/queue.c, dlls/win32u/{input,message}.c, dlls/user32/misc.c,
//! include/winuser.h and dlls/user32/tests/input.c. Copyright 1993 Bob
//! Amstadt, David Metcalfe, 1995 Thomas Sandford, 1996 Albrecht Kleine,
//! Frans van Dorsselaer, 1997 David Faure, Marcus Meissner, 1998 Morten
//! Welinder, Ulrich Weigand, Turchanov Sergey, 2000-2002 Alexandre Julliard,
//! 2001 Eric Pouech, 2008 Maarten Lankhorst, 2019 Micah N Gorrell for
//! CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use crate::types::{err, BOOL, FALSE, HANDLE, HWND, INVALID_HANDLE_VALUE, TRUE};
use crate::user32::{guest, make_long, message, misc, window, wm, MSG, POINT, RECT};
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;

const MOUSEMOVEPOINT_SIZE: usize = 24;
const MAX_POINTS: usize = 64;
const ERROR_POINT_NOT_FOUND: u32 = 1171;
const ERROR_NO_DATA: u32 = 232;
const GMMP_USE_DISPLAY_POINTS: u32 = 1;
const GMMP_USE_HIGH_RESOLUTION_POINTS: u32 = 2;
const PT_MOUSE: u32 = 4;
const MOUSE_ID: u32 = 1;

#[derive(Clone, Copy)]
struct Sample {
    pixel: POINT,
    time: u32,
    extra: usize,
    absolute: Option<POINT>,
}

#[derive(Clone, Copy)]
struct History {
    points: [Sample; MAX_POINTS],
    newest: usize,
    len: usize,
}

impl History {
    const fn new() -> Self {
        Self {
            points: [Sample {
                pixel: POINT { x: 0, y: 0 },
                time: 0,
                extra: 0,
                absolute: None,
            }; MAX_POINTS],
            newest: 0,
            len: 0,
        }
    }

    fn push(&mut self, sample: Sample) {
        self.newest = (self.newest + MAX_POINTS - 1) % MAX_POINTS;
        self.points[self.newest] = sample;
        self.len = (self.len + 1).min(MAX_POINTS);
    }

    fn at(&self, pos: usize) -> Sample {
        self.points[(self.newest + pos) % MAX_POINTS]
    }

    fn index(&self, x: i32, y: i32, time: u32) -> Option<usize> {
        // The Win32 display-coordinate form also accepts negative desktop
        // coordinates masked to LOWORDs (Microsoft Learn, GetMouseMovePointsEx).
        let matches = |query: i32, coord: i32| query == coord || query == (coord & 0xffff);
        (0..self.len).find(|&i| {
            let p = self.at(i);
            matches(x, p.pixel.x) && matches(y, p.pixel.y) && (time == 0 || time == p.time)
        })
    }
}

static HISTORY: Mutex<History> = Mutex::new(History::new());

/// The producer may be AppKit. Only capture values in a fixed-size ring
/// here. A repeated position still represents an independent mouse sample.
pub(crate) fn record_mouse_move(pixel: POINT, time: u32, extra: usize) {
    record_move(pixel, time, extra, None);
}

pub(super) fn record_move(pixel: POINT, time: u32, extra: usize, absolute: Option<POINT>) {
    let mut history = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    history.push(Sample {
        pixel,
        time,
        extra,
        absolute,
    });
}

fn absolute_location(pt: POINT, screen: RECT) -> POINT {
    // Choose the first 16-bit absolute value that maps back to the source
    // pixel via SendInput. Preserve the raw value when it was available.
    let scale = |pixel: i32, start: i32, end: i32| {
        let width = (end as i64 - start as i64).max(1);
        let delta = (pixel as i64 - start as i64).max(0);
        ((delta * 65536 + width - 1) / width).min(65535) as i32
    };
    POINT {
        x: scale(pt.x, screen.left, screen.right),
        y: scale(pt.y, screen.top, screen.bottom),
    }
}

fn fail(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn points_error(code: u32) -> i32 {
    crate::teb::set_last_error(code);
    -1
}

pub unsafe extern "win64" fn GetMouseMovePointsEx(
    size: u32,
    input: *const u8,
    output: *mut u8,
    count: i32,
    resolution: u32,
) -> i32 {
    if size as usize != MOUSEMOVEPOINT_SIZE || !(0..=MAX_POINTS as i32).contains(&count) {
        return points_error(err::ERROR_INVALID_PARAMETER);
    }
    let count = count as usize;
    if !guest::valid(input as usize, MOUSEMOVEPOINT_SIZE, false)
        || (count != 0 && !guest::valid(output as usize, count * MOUSEMOVEPOINT_SIZE, true))
    {
        return points_error(err::ERROR_NOACCESS);
    }
    if !misc::station::on_interactive_station() {
        return points_error(err::ERROR_ACCESS_DENIED);
    }
    let screen = match resolution {
        GMMP_USE_DISPLAY_POINTS => None,
        GMMP_USE_HIGH_RESOLUTION_POINTS => Some(misc::virtual_screen()),
        _ => return points_error(ERROR_POINT_NOT_FOUND),
    };
    let [x, y, time] = input.cast::<[u32; 3]>().read_unaligned();
    // Snapshot before touching caller memory. Producer threads can keep
    // recording while we copy, and input may alias the first output entry.
    let history = *HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    let Some(start) = history.index(x as i32, y as i32, time) else {
        return points_error(ERROR_POINT_NOT_FOUND);
    };
    let copied = count.min(history.len - start);
    for index in 0..copied {
        let p = history.at(start + index);
        let loc = if let Some(rect) = screen {
            p.absolute
                .unwrap_or_else(|| absolute_location(p.pixel, rect))
        } else {
            POINT {
                x: p.pixel.x & 0xffff,
                y: p.pixel.y & 0xffff,
            }
        };
        let dst = output.add(index * MOUSEMOVEPOINT_SIZE);
        dst.cast::<[u32; 3]>()
            .write_unaligned([loc.x as u32, loc.y as u32, p.time]);
        dst.add(16).cast::<usize>().write_unaligned(p.extra);
    }
    copied as i32
}

pub unsafe extern "win64" fn GetPointerType(id: u32, out: *mut u32) -> BOOL {
    if id != MOUSE_ID {
        return super::touch::pointer_type(id, out);
    }
    if out.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(out as usize, 4, true) {
        return fail(err::ERROR_NOACCESS);
    }
    out.write_unaligned(PT_MOUSE);
    TRUE
}

pub(super) fn himetric(px: i64, dpi: u32) -> i32 {
    (px * 2540 / dpi.max(1) as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

pub unsafe extern "win64" fn GetPointerDeviceRects(
    device: HANDLE,
    device_rect: *mut RECT,
    display_rect: *mut RECT,
) -> BOOL {
    if device != INVALID_HANDLE_VALUE && !super::touch::is_pointer_source(device as usize) {
        return fail(ERROR_NO_DATA);
    }
    if device_rect.is_null() || display_rect.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(device_rect as usize, 16, true)
        || !guest::valid(display_rect as usize, 16, true)
    {
        return fail(err::ERROR_NOACCESS);
    }
    let screen = misc::virtual_screen();
    let dpi = window::dpi();
    let w = himetric(screen.right as i64 - screen.left as i64, dpi);
    let h = himetric(screen.bottom as i64 - screen.top as i64, dpi);
    device_rect.write_unaligned(RECT::new(0, 0, w, h));
    display_rect.write_unaligned(screen);
    TRUE
}

const PT_POINTER: u32 = 1;
const WM_POINTERUPDATE: u32 = 0x245;
const WM_POINTERDOWN: u32 = 0x246;
const WM_POINTERUP: u32 = 0x247;
const WM_POINTERWHEEL: u32 = 0x24e;
const WM_POINTERHWHEEL: u32 = 0x24f;
const IN_RANGE: u32 = 2;
const IN_CONTACT: u32 = 4;
const PRIMARY: u32 = 0x2000;
const BUTTONS: u32 = 0x01f0;
const POINTER_INFO_SIZE: usize = 96;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct PointerInfo {
    pub(super) kind: u32,
    pub(super) id: u32,
    pub(super) frame: u32,
    pub(super) flags: u32,
    pub(super) source: usize,
    pub(super) target: usize,
    pub(super) pixel: POINT,
    pub(super) metric: POINT,
    pub(super) raw_pixel: POINT,
    pub(super) raw_metric: POINT,
    pub(super) time: u32,
    pub(super) history: u32,
    pub(super) input: i32,
    pub(super) keys: u32,
    pub(super) performance: u64,
    pub(super) change: u32,
    pub(super) padding: u32,
}
const _: () = assert!(std::mem::size_of::<PointerInfo>() == POINTER_INFO_SIZE);

// Exactly one process-wide opt-in decision. A repeated call may only
// repeat the selected mode. Normal mouse input is unchanged by default.
const UNSET: u8 = 0;
const DISABLED: u8 = 1;
const ENABLED: u8 = 2;
static POLICY: AtomicU8 = AtomicU8::new(UNSET);
static NEXT_FRAME: AtomicU32 = AtomicU32::new(1);

thread_local! {
    // The message is delivered on the owning thread and can be queried
    // reentrantly by its window procedure.
    static CURRENT: Cell<Option<PointerInfo>> = const { Cell::new(None) };
    static THREAD_ENABLED: Cell<bool> = const { Cell::new(false) };
    static AUTO_PROMOTE: Cell<bool> = const { Cell::new(false) };
}

pub unsafe extern "win64" fn EnableMouseInPointer(enable: BOOL) -> BOOL {
    let requested = if enable == FALSE { DISABLED } else { ENABLED };
    match POLICY.compare_exchange(UNSET, requested, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => TRUE,
        Err(current) if current == requested => TRUE,
        Err(_) => fail(err::ERROR_ACCESS_DENIED),
    }
}

// The Windows SDK WinUser.h declares a one-way thread opt-in, with no
// enable argument. It must not consume the once-per-process preference.
pub(crate) fn enable_mouse_in_pointer_for_thread() -> BOOL {
    THREAD_ENABLED.with(|v| v.set(true));
    TRUE
}

pub(crate) fn auto_promote_mouse_in_pointer(promote: u32) -> BOOL {
    AUTO_PROMOTE.with(|v| v.set(promote != 0));
    TRUE
}

pub(crate) fn promote_mouse_in_pointer() -> BOOL {
    if !enabled() {
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    AUTO_PROMOTE.with(|v| v.set(true));
    TRUE
}

fn enabled() -> bool {
    POLICY.load(Ordering::Acquire) == ENABLED
        || THREAD_ENABLED.with(Cell::get)
        || AUTO_PROMOTE.with(Cell::get)
}

pub unsafe extern "win64" fn IsMouseInPointerEnabled() -> BOOL {
    enabled() as BOOL
}

// user32.spec #2656 (NONAME), NtUserEnableMouseInPointerForWindow.
// Per-window opt-in so mouse packets routed to `hwnd` promote to WM_POINTER*
// without enabling process-wide mouse-in-pointer.
pub(crate) unsafe extern "win64" fn enable_mouse_in_pointer_for_window(
    hwnd: HWND,
    enable: BOOL,
) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.tid != crate::teb::thread_id() {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    w.data().mouse_in_pointer = enable != FALSE;
    TRUE
}

pub(super) fn next_frame() -> u32 {
    loop {
        let frame = NEXT_FRAME.fetch_add(1, Ordering::Relaxed);
        if frame != 0 {
            return frame;
        }
    }
}

fn button_flags(keys: usize) -> u32 {
    // MK_LBUTTON/RBUTTON map to bits 4/5. MK_MBUTTON and both X buttons
    // start at bit 4 because bits 2/3 carry Shift and Ctrl.
    ((keys as u32 & 0x03) << 4) | ((keys as u32 & 0x70) << 2)
}

fn mouse_frame(m: &MSG, previous: u32) -> Option<(u32, usize, PointerInfo)> {
    let buttons = button_flags(m.wparam);
    let mut flags = IN_RANGE | buttons;
    if buttons != 0 {
        flags |= IN_CONTACT;
    }
    let (msg, frame_flags) = match m.message {
        wm::MOUSEMOVE => {
            if buttons == 0 {
                flags |= PRIMARY;
            }
            (WM_POINTERUPDATE, 0x20000)
        }
        wm::LBUTTONDOWN
        | wm::MBUTTONDOWN
        | wm::RBUTTONDOWN
        | wm::XBUTTONDOWN
        | wm::LBUTTONDBLCLK
        | wm::MBUTTONDBLCLK
        | wm::RBUTTONDBLCLK
        | wm::XBUTTONDBLCLK => {
            if buttons.count_ones() > 1 {
                (WM_POINTERUPDATE, 0x20000)
            } else {
                flags |= PRIMARY;
                (WM_POINTERDOWN, 0x10000)
            }
        }
        wm::LBUTTONUP | wm::MBUTTONUP | wm::RBUTTONUP | wm::XBUTTONUP => {
            if buttons == 0 {
                (WM_POINTERUP, 0x40000)
            } else {
                (WM_POINTERUPDATE, 0x20000)
            }
        }
        wm::MOUSEWHEEL => (WM_POINTERWHEEL, 0x80000),
        wm::MOUSEHWHEEL => (WM_POINTERHWHEEL, 0x100000),
        _ => return None,
    };
    let wheel = matches!(msg, WM_POINTERWHEEL | WM_POINTERHWHEEL);
    let delta = if wheel {
        (m.wparam >> 16) as i16 as i32
    } else {
        0
    };
    let high = if wheel { delta as u16 as u32 } else { flags };
    let wparam = (MOUSE_ID | (high << 16)) as usize;
    let changed = (previous ^ buttons) & BUTTONS;
    let change = if changed == 0 || wheel {
        0
    } else {
        let bit = changed.trailing_zeros();
        (bit - 4) * 2 + if buttons & (1 << bit) != 0 { 1 } else { 2 }
    };
    let dpi = window::dpi();
    let metric = POINT {
        x: himetric(m.pt.x as i64, dpi),
        y: himetric(m.pt.y as i64, dpi),
    };
    let frame = PointerInfo {
        kind: PT_MOUSE,
        id: MOUSE_ID,
        frame: next_frame(),
        flags: flags | frame_flags,
        source: usize::MAX,
        target: m.hwnd,
        pixel: m.pt,
        metric,
        raw_pixel: m.pt,
        raw_metric: metric,
        time: m.time,
        history: 1,
        input: delta,
        keys: m.wparam as u32 & 0x7f,
        performance: crate::kernel32::time::interrupt_time_100ns(),
        change,
        padding: 0,
    };
    Some((msg, wparam, frame))
}

/// Called once for an accepted mouse packet removed by the owning thread,
/// outside the wait lock and before returning the legacy mouse message.
pub(super) fn promote(m: &MSG) {
    if m.hwnd == 0 {
        return;
    }
    if !enabled() && !window::get(m.hwnd).is_some_and(|w| w.data().mouse_in_pointer) {
        return;
    }
    // Do not turn a compatibility mouse message generated for existing
    // pen/touch input back into a second mouse pointer.
    let extra = unsafe { message::GetMessageExtraInfo() as usize };
    if extra & 0xffff_ff00 == 0xff51_5700 {
        return;
    }
    let old = CURRENT.with(|s| s.get().map_or(0, |v| v.flags));
    if let Some((msg, wparam, frame)) = mouse_frame(m, old) {
        CURRENT.with(|s| s.set(Some(frame)));
        message::send_message(m.hwnd, msg, wparam, make_long(m.pt.x, m.pt.y));
    }
}

unsafe fn read_capacity(ptr: *mut u32) -> Result<u32, u32> {
    if ptr.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(ptr as usize, 4, false) || !guest::valid(ptr as usize, 4, true) {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(ptr.read_unaligned())
}

/// One pointer and one frame per delivered mouse packet. Mouse sample
/// history before WM_MOUSEMOVE coalescing is exposed separately by
/// GetMouseMovePointsEx. Unused capacity must not touch subsequent records.
unsafe fn info(
    id: u32,
    entries: Option<*mut u32>,
    pointers: Option<*mut u32>,
    out: *mut u8,
) -> Result<(), u32> {
    if id != MOUSE_ID {
        return super::touch::info(id, PT_POINTER, entries, pointers, out);
    }
    let rows = match entries {
        Some(p) => read_capacity(p)?,
        None => 1,
    };
    let cols = match pointers {
        Some(p) => read_capacity(p)?,
        None => 1,
    };
    if out.is_null() {
        let probe = match (entries, pointers) {
            (Some(_), Some(_)) => rows == 0 && cols == 0,
            (Some(_), None) => rows == 0,
            (None, Some(_)) => cols == 0,
            (None, None) => false,
        };
        if !probe {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
    } else if rows != 0 && cols != 0 && !guest::valid(out as usize, POINTER_INFO_SIZE, true) {
        return Err(err::ERROR_NOACCESS);
    }
    let sample = CURRENT
        .with(Cell::get)
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    let target = window::get(sample.target).ok_or(ERROR_NO_DATA)?;
    if target.tid != crate::teb::thread_id() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if rows != 0 && cols != 0 {
        out.cast::<PointerInfo>().write_unaligned(sample);
    }
    if let Some(p) = entries {
        p.write_unaligned(1);
    }
    if let Some(p) = pointers {
        p.write_unaligned(1);
    }
    Ok(())
}

pub(crate) unsafe fn pointer_info_list(
    id: u32,
    kind: u32,
    first: usize,
    second: usize,
    size: usize,
    entries: *mut u32,
    pointers: *mut u32,
    out: *mut u8,
) -> BOOL {
    // Wine 12.0-rc2 dlls/user32/{misc,input}.c supplies two zero
    // selectors and the Win64 structure size matching each input type.
    if first != 0 || second != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // GetPointer[Touch/Pen]Info uses a single counter initialized to
    // one for BOTH dimensions. Select its requested ID, even when this
    // contact is not the first one in the delivered frame.
    let columns = if id != MOUSE_ID && entries == pointers && read_capacity(entries) == Ok(1) {
        None
    } else {
        Some(pointers)
    };
    match (kind, size) {
        (PT_POINTER, POINTER_INFO_SIZE) => info(id, Some(entries), columns, out),
        (2 | 5, 144) | (3, 120) if id != MOUSE_ID => {
            super::touch::info(id, kind, Some(entries), columns, out)
        }
        _ => Err(err::ERROR_INVALID_PARAMETER),
    }
    .map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerInfo(id: u32, out: *mut u8) -> BOOL {
    info(id, None, None, out).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerInfoHistory(id: u32, count: *mut u32, out: *mut u8) -> BOOL {
    info(id, Some(count), None, out).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerFrameInfo(id: u32, count: *mut u32, out: *mut u8) -> BOOL {
    info(id, None, Some(count), out).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn GetPointerFrameInfoHistory(
    id: u32,
    entries: *mut u32,
    pointers: *mut u32,
    out: *mut u8,
) -> BOOL {
    info(id, Some(entries), Some(pointers), out).map_or_else(fail, |_| TRUE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{cursor, input, ws, LPARAM, LRESULT, WPARAM};
    use std::ptr::{null, null_mut};

    macro_rules! bound {
        ($name:ident($($arg:ty),* $(,)?) -> $ret:ty) => {{
            let api: unsafe extern "win64" fn($($arg),*) -> $ret = $name;
            assert_eq!(crate::lookup("user32.dll", stringify!($name)), Some(api as *const ()));
        }};
    }

    struct Reset {
        history: Option<History>,
        policy: u8,
        pos: POINT,
    }

    impl Reset {
        fn new() -> Self {
            Self {
                history: Some(std::mem::replace(
                    &mut *HISTORY.lock().unwrap(),
                    History::new(),
                )),
                policy: POLICY.swap(UNSET, Ordering::AcqRel),
                pos: cursor::cursor_pos(),
            }
        }
    }

    impl Drop for Reset {
        fn drop(&mut self) {
            POLICY.store(self.policy, Ordering::Release);
            cursor::set_cached_pos(self.pos);
            *HISTORY.lock().unwrap() = self.history.take().unwrap();
        }
    }

    #[test]
    fn history_validates_size_wraps_and_finds_duplicate_coordinates_by_time() {
        bound!(GetMouseMovePointsEx(u32, *const u8, *mut u8, i32, u32) -> i32);
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _reset = Reset::new();
            let mut query = [0u8; 26];
            let input = query.as_mut_ptr().add(1);
            let mut bytes = [0xcdu8; 64 * 24 + 2];
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(GetMouseMovePointsEx(23, null(), null_mut(), 65, 1), -1);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetMouseMovePointsEx(24, null(), out, -1, 1), -1);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetMouseMovePointsEx(24, input, null_mut(), 1, 1), -1);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(GetMouseMovePointsEx(24, input, out, 1, 1), -1);
            assert_eq!(crate::teb::last_error(), ERROR_POINT_NOT_FOUND);
            for i in 0..67 {
                record_mouse_move(
                    POINT { x: i, y: 2 * i },
                    900 + i as u32,
                    0x0abc_9876_0000 + i as usize,
                );
            }
            input.cast::<[u32; 3]>().write_unaligned([66, 132, 0]);
            crate::teb::set_last_error(0x1234);
            assert_eq!(GetMouseMovePointsEx(24, input, out, 64, 1), 64);
            assert_eq!(crate::teb::last_error(), 0x1234);
            for i in 0..64 {
                let pt = out.add(i * 24);
                let n = 66 - i as u32;
                assert_eq!(pt.cast::<[u32; 3]>().read_unaligned(), [n, n * 2, 900 + n]);
                assert_eq!(pt.add(12).cast::<u32>().read_unaligned(), 0xcdcdcdcd);
                assert_eq!(
                    pt.add(16).cast::<usize>().read_unaligned(),
                    0x0abc_9876_0000 + n as usize
                );
            }
            assert_eq!((bytes[0], bytes[1537]), (0xcd, 0xcd));
            input.cast::<[u32; 3]>().write_unaligned([2, 4, 0]);
            assert_eq!(GetMouseMovePointsEx(24, input, out, 1, 1), -1);
            let negative = POINT { x: -3, y: 32 };
            record_mouse_move(negative, 98, 111);
            record_mouse_move(negative, 99, 222);
            input.cast::<[u32; 3]>().write_unaligned([65533, 32, 98]);
            assert_eq!(GetMouseMovePointsEx(24, input, null_mut(), 0, 1), 0);
            assert_eq!(GetMouseMovePointsEx(24, input, out, 64, 1), 63);
            assert_eq!(out.add(16).cast::<usize>().read_unaligned(), 111);
            input.add(8).cast::<u32>().write_unaligned(0);
            assert_eq!(GetMouseMovePointsEx(24, input, input, 1, 1), 1);
            assert_eq!(input.add(16).cast::<usize>().read_unaligned(), 222);
            assert_eq!(
                absolute_location(POINT { x: -128, y: 256 }, RECT::new(-256, 0, 0, 512)),
                POINT { x: 32768, y: 32768 }
            );
        }
    }

    #[test]
    fn set_cursor_pos_and_send_input_share_history_before_queue_coalescing() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let _reset = Reset::new();
            let hwnd = window::create_virtual_dialog_hwnd(
                "PointerHistoryTest",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            input::SetCapture(hwnd);
            assert_eq!(cursor::SetCursorPos(14, 17), TRUE);
            assert_eq!(cursor::SetCursorPos(14, 17), TRUE);
            assert!(input::inject::mouse(1, 1, 0, 1, 102, 0x1234_5678_0001));
            assert!(input::inject::mouse(1, 1, 0, 1, 103, 0x1234_5678_0002));
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(
                    &mut msg,
                    hwnd,
                    wm::MOUSEMOVE,
                    wm::MOUSEMOVE,
                    message::PM_REMOVE
                ),
                TRUE
            );
            assert_eq!(msg.time, 103);
            let query = [16u32, 19, 103, 0, 0, 0];
            let mut out = [0u8; 24 * 4];
            assert_eq!(
                GetMouseMovePointsEx(24, query.as_ptr().cast(), out.as_mut_ptr(), 4, 1),
                4
            );
            for (idx, (x, y)) in [(16, 19), (15, 18), (14, 17), (14, 17)]
                .into_iter()
                .enumerate()
            {
                let p = out.as_ptr().add(idx * 24);
                assert_eq!(p.cast::<[i32; 2]>().read_unaligned(), [x, y]);
                let extra = if idx < 2 { 0x1234_5678_0002 - idx } else { 0 };
                assert_eq!(p.add(16).cast::<usize>().read_unaligned(), extra);
            }
            assert!(input::inject::mouse(12289, 45061, 0, 0xc001, 104, 0x42));
            let pt = cursor::cursor_pos();
            let query = [pt.x as u32, pt.y as u32, 104, 0, 0, 0];
            assert_eq!(
                GetMouseMovePointsEx(24, query.as_ptr().cast(), out.as_mut_ptr(), 1, 2),
                1
            );
            assert_eq!(
                out.as_ptr().cast::<[u32; 3]>().read_unaligned(),
                [12289, 45061, 104]
            );
            assert_eq!(input::ReleaseCapture(), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn thread_only_opt_in_delivers_frames_without_consuming_process_policy() {
        use crate::misc::win32u::NtUserEnableMouseInPointerForThread;
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = Reset::new();
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            assert_eq!(IsMouseInPointerEnabled(), FALSE);
            let hwnd = window::create_virtual_dialog_hwnd(
                "ThreadOnlyMousePointer",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let msg = MSG {
                hwnd,
                message: wm::MOUSEMOVE,
                pt: POINT { x: 6, y: 9 },
                ..MSG::default()
            };
            promote(&msg);
            let mut info = [0; 96];
            assert_eq!(GetPointerInfo(1, info.as_mut_ptr()), FALSE);
            assert_eq!(NtUserEnableMouseInPointerForThread(), TRUE);
            assert_eq!(NtUserEnableMouseInPointerForThread(), TRUE);
            assert_eq!(IsMouseInPointerEnabled(), TRUE);
            promote(&msg);
            assert_eq!(GetPointerInfo(1, info.as_mut_ptr()), TRUE);
            let read = info.as_ptr().cast::<PointerInfo>().read_unaligned();
            assert_eq!((read.target, read.pixel), (hwnd, msg.pt));
            assert_eq!(window::DestroyWindow(hwnd as HWND), TRUE);
        })
        .join()
        .unwrap();
        unsafe {
            assert_eq!(POLICY.load(Ordering::Acquire), UNSET);
            assert_eq!(IsMouseInPointerEnabled(), FALSE);
            assert_eq!(EnableMouseInPointer(FALSE), TRUE);
        }
    }

    #[test]
    fn mouse_pointer_frames_are_reentrant_thread_local_and_bounded() {
        bound!(EnableMouseInPointer(BOOL) -> BOOL);
        bound!(IsMouseInPointerEnabled() -> BOOL);
        bound!(GetPointerType(u32, *mut u32) -> BOOL);
        bound!(GetPointerInfo(u32, *mut u8) -> BOOL);
        bound!(GetPointerFrameInfo(u32, *mut u32, *mut u8) -> BOOL);
        bound!(GetPointerInfoHistory(u32, *mut u32, *mut u8) -> BOOL);
        bound!(GetPointerFrameInfoHistory(u32, *mut u32, *mut u32, *mut u8) -> BOOL);
        bound!(GetPointerDeviceRects(HANDLE, *mut RECT, *mut RECT) -> BOOL);

        static EVENTS: Mutex<Vec<(u32, WPARAM, LPARAM, u32)>> = Mutex::new(Vec::new());
        unsafe extern "win64" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if matches!(
                msg,
                WM_POINTERUPDATE | WM_POINTERDOWN | WM_POINTERUP | WM_POINTERWHEEL
            ) {
                let mut buf = [0u8; 96];
                let mut frame = 0;
                if GetPointerInfo(1, buf.as_mut_ptr()) != FALSE {
                    frame = buf.as_ptr().add(8).cast::<u32>().read_unaligned();
                }
                EVENTS.lock().unwrap().push((msg, wp, lp, frame));
                return 0;
            }
            crate::user32::defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let _reset = Reset::new();
            EVENTS.lock().unwrap().clear();
            let hwnd = window::create_virtual_dialog_hwnd(
                "MousePointerEventTest",
                "",
                0,
                crate::user32::register_typed_host_wndproc(proc),
            ) as HWND;
            cursor::set_cached_pos(POINT { x: 40, y: 60 });
            input::SetCapture(hwnd);
            let mut raw = [0x71u8; 194];
            let out = raw.as_mut_ptr().add(1);
            assert_eq!(GetPointerInfo(1, out), FALSE);
            assert_eq!(IsMouseInPointerEnabled(), FALSE);
            assert_eq!(EnableMouseInPointer(TRUE), TRUE);
            assert_eq!(EnableMouseInPointer(TRUE), TRUE);
            assert_eq!(EnableMouseInPointer(FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(IsMouseInPointerEnabled(), TRUE);
            let mut msg = MSG::default();
            for (i, (flag, code)) in [(2, wm::LBUTTONDOWN), (1, wm::MOUSEMOVE), (4, wm::LBUTTONUP)]
                .into_iter()
                .enumerate()
            {
                assert!(input::inject::mouse(0, 0, 0, flag, 100 + i as u32, 0x31));
                assert_eq!(message::PeekMessageW(&mut msg, hwnd, code, code, 0), TRUE);
                assert_eq!(EVENTS.lock().unwrap().len(), i);
                assert_eq!(
                    message::PeekMessageW(&mut msg, hwnd, code, code, message::PM_REMOVE),
                    TRUE
                );
            }
            let events = EVENTS.lock().unwrap().clone();
            assert_eq!(events.len(), 3);
            assert_eq!((events[0].0, events[0].1), (WM_POINTERDOWN, 0x2016_0001));
            assert_eq!((events[1].0, events[1].1), (WM_POINTERUPDATE, 0x0016_0001));
            assert_eq!((events[2].0, events[2].1), (WM_POINTERUP, 0x0002_0001));
            assert!(events.iter().all(|e| e.2 == make_long(40, 60) && e.3 != 0));
            let (mut rows, mut cols) = (0, 0);
            assert_eq!(
                GetPointerFrameInfoHistory(1, &mut rows, &mut cols, null_mut()),
                TRUE
            );
            assert_eq!((rows, cols), (1, 1));
            assert_eq!(GetPointerFrameInfo(1, &mut cols, out), TRUE);
            let frame = out.cast::<PointerInfo>().read_unaligned();
            assert_eq!(
                (frame.kind, frame.id, frame.frame),
                (PT_MOUSE, 1, events[2].3)
            );
            assert_eq!((frame.target, frame.source), (hwnd as usize, usize::MAX));
            assert_eq!((frame.flags, frame.change, frame.time), (0x40002, 2, 102));
            assert_eq!((frame.pixel.x, frame.pixel.y), (40, 60));
            assert_eq!((raw[0], raw[97], raw[193]), (0x71, 0x71, 0x71));
            assert_eq!(GetPointerInfoHistory(1, &mut rows, out.add(96)), TRUE);
            assert_eq!(&raw[1..97], &raw[97..193]);
            assert_eq!(
                pointer_info_list(1, PT_MOUSE, 0, 0, 96, &mut rows, &mut cols, out),
                FALSE
            );
            assert_eq!(
                pointer_info_list(1, PT_POINTER, 0, 0, 96, &mut rows, &mut cols, out),
                TRUE
            );
            std::thread::spawn(|| {
                let mut buf = [0u8; 96];
                assert_eq!(GetPointerInfo(1, buf.as_mut_ptr()), FALSE);
            })
            .join()
            .unwrap();
            assert!(input::inject::mouse(0, 0, 0, 1, 104, 0xff51_5701));
            assert_eq!(
                message::PeekMessageW(
                    &mut msg,
                    hwnd,
                    wm::MOUSEMOVE,
                    wm::MOUSEMOVE,
                    message::PM_REMOVE
                ),
                TRUE
            );
            assert_eq!(EVENTS.lock().unwrap().len(), 3);
            assert_eq!(input::ReleaseCapture(), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(GetPointerInfo(1, out), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_DATA);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn per_window_mouse_in_pointer_validates_owner_and_promotes_only_target() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(enable_mouse_in_pointer_for_window(std::ptr::null_mut(), TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            let class = [83u16, 84, 65, 84, 73, 67, 0];
            let hwnd = window::CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                0,
                0,
                80,
                40,
                window::HWND_MESSAGE as HWND,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            let raw_hwnd = hwnd as usize;
            let cross = std::thread::spawn(move || {
                (
                    enable_mouse_in_pointer_for_window(raw_hwnd as HWND, TRUE),
                    crate::teb::last_error(),
                )
            })
            .join()
            .unwrap();
            assert_eq!(cross, (FALSE, err::ERROR_ACCESS_DENIED));
            assert_eq!(enable_mouse_in_pointer_for_window(hwnd, TRUE), TRUE);
            assert!(window::get(raw_hwnd).unwrap().data().mouse_in_pointer);
            assert_eq!(enable_mouse_in_pointer_for_window(hwnd, FALSE), TRUE);
            assert!(!window::get(raw_hwnd).unwrap().data().mouse_in_pointer);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }
}
