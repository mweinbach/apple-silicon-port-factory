//! Virtual child window transitions. Win64 declarations and flag values
//! follow Wine 12.0-rc2 include/winuser.h. Visibility validation follows
//! dlls/user32/win.c, copyright 1993, 1994, 2001 Alexandre Julliard,
//! LGPL-2.1-or-later. The GDI renderer implements the Microsoft Learn
//! AnimateWindow and DrawAnimatedRects contracts for a backed parent.

use super::*;
use crate::misc::gdi32 as gdi;
use std::time::{Duration, Instant};

const IDANI_CAPTION: i32 = 3;
const AW_HOR_POSITIVE: u32 = 0x0001;
const AW_HOR_NEGATIVE: u32 = 0x0002;
const AW_VER_POSITIVE: u32 = 0x0004;
const AW_VER_NEGATIVE: u32 = 0x0008;
const AW_CENTER: u32 = 0x0010;
const AW_HIDE: u32 = 0x0001_0000;
const AW_ACTIVATE: u32 = 0x0002_0000;
const AW_SLIDE: u32 = 0x0004_0000;
const AW_BLEND: u32 = 0x0008_0000;
const HORIZONTAL: u32 = AW_HOR_POSITIVE | AW_HOR_NEGATIVE;
const VERTICAL: u32 = AW_VER_POSITIVE | AW_VER_NEGATIVE;
const DIRECTIONS: u32 = HORIZONTAL | VERTICAL;
const SRCCOPY: u32 = 0x00cc_0020;
const ERROR_BUSY: u32 = 170;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_CANCELLED: u32 = 1223;
const COMPLETE: i32 = 65_536;

fn result(r: Result<(), u32>) -> BOOL {
    if let Err(code) = r {
        set_error(code);
        FALSE
    } else {
        TRUE
    }
}

fn virtual_child(w: &Window, operation: &str) -> Result<Arc<Window>, u32> {
    if w.tid != crate::teb::thread_id() {
        // AnimateWindow explicitly leaves ERROR_SUCCESS on wrong-thread use.
        return Err(0);
    }
    let (parent, supported) = {
        let d = w.data();
        (
            d.parent,
            d.style & ws::CHILD != 0
                && !d.native
                && !d.native_control
                && !d.message_only
                && d.exstyle & 0x0008_0000 == 0
                && !d.minimized,
        )
    };
    let parent = get(parent).filter(|parent| {
        let d = parent.data();
        !d.native
            && !d.native_control
            && !d.message_only
            && d.visible
            && !d.minimized
            && !d.destroying
            && parent.tid == w.tid
    });
    if !supported || parent.is_none() || crate::macos::is_main_thread() {
        log::warn!("{operation} needs a virtual child and a visible GDI-backed parent on the guest owner thread");
        return Err(e::NOT_SUPPORTED);
    }
    parent.ok_or(e::INVALID_WINDOW_HANDLE)
}

struct Animation<'a>(&'a Window);

impl<'a> Animation<'a> {
    fn start(w: &'a Window) -> Result<Self, u32> {
        let mut d = w.data();
        if d.animating || d.destroying {
            return Err(ERROR_BUSY);
        }
        d.animating = true;
        Ok(Self(w))
    }
}

impl Drop for Animation<'_> {
    fn drop(&mut self) {
        self.0.data().animating = false;
    }
}

struct Bitmap {
    dc: usize,
    bitmap: usize,
    previous: usize,
}

impl Bitmap {
    unsafe fn new(width: i32, height: i32) -> Result<Self, u32> {
        // Match the 32-bit GDI window surface size limit.
        if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > 256 * 1024 * 1024 / 4
        {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let dc = gdi::CreateCompatibleDC(0);
        if dc == 0 {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut b = Self {
            dc,
            bitmap: gdi::CreateCompatibleBitmap(dc, width, height),
            previous: 0,
        };
        if b.bitmap == 0 {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        b.previous = gdi::SelectObject(dc, b.bitmap);
        if b.previous == 0 {
            return Err(ERROR_INVALID_HANDLE);
        }
        Ok(b)
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            if self.previous != 0 {
                gdi::SelectObject(self.dc, self.previous);
            }
            if self.bitmap != 0 {
                gdi::DeleteObject(self.bitmap);
            }
            gdi::DeleteDC(self.dc);
        }
    }
}

// Keep a private snapshot of the parent's affected pixels. A transition
// never destroys the parent's own drawing, including on early termination.
struct Canvas {
    parent: usize,
    dc: usize,
    clip: usize,
    area: RECT,
    background: Bitmap,
}

impl Canvas {
    unsafe fn new(parent: &Window, region: gdi::RegionData, bounds: RECT) -> Result<Self, u32> {
        let Some(area) = paint::bounds(&region).intersect(&bounds) else {
            return Err(e::INVALID_PARAMETER);
        };
        let dc = drawing::dc(parent, true);
        if dc == 0 {
            return Err(ERROR_INVALID_HANDLE);
        }
        let background = Bitmap::new(area.width(), area.height())?;
        let clip = gdi::alloc_region(region);
        if clip == 0 {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let captured = drawing::in_device_coordinates(dc, clip, || {
            let mut bounds = gdi::GdiRect::default();
            gdi::GetClipBox(dc, &mut bounds) > 1
                && gdi::BitBlt(
                    background.dc,
                    0,
                    0,
                    area.width(),
                    area.height(),
                    dc,
                    area.left,
                    area.top,
                    SRCCOPY,
                ) != FALSE
        });
        if !captured {
            gdi::DeleteObject(clip);
            return Err(ERROR_INVALID_HANDLE);
        }
        Ok(Self {
            parent: parent.hwnd,
            dc,
            clip,
            area,
            background,
        })
    }

    unsafe fn frame(&self, paint: impl FnOnce(usize) -> bool) -> bool {
        if !exists(self.parent) || gdi::dc_window_handle(self.dc) != self.parent {
            return false;
        }
        let r = self.area;
        drawing::in_device_coordinates(self.dc, self.clip, || {
            gdi::BitBlt(
                self.dc,
                r.left,
                r.top,
                r.width(),
                r.height(),
                self.background.dc,
                0,
                0,
                SRCCOPY,
            ) != FALSE
                && paint(self.dc)
        })
    }

    unsafe fn run(
        &self,
        hwnd: usize,
        time: u32,
        retain_last: bool,
        mut draw: impl FnMut(usize, i32) -> bool,
    ) -> Result<(), u32> {
        // The caller is a guest worker. Never sleep with a DC save frame,
        // a USER lock or a queue lock. A short frame interval keeps the
        // animation interruptible even for a long requested duration.
        let span = Duration::from_millis(u64::from(time));
        let start = Instant::now();
        let mut step = if time == 0 { COMPLETE } else { 0 };
        let ok = loop {
            if !exists(hwnd) || !self.frame(|dc| draw(dc, step)) {
                break false;
            }
            if step == COMPLETE {
                break true;
            }
            let left = span.saturating_sub(start.elapsed());
            std::thread::sleep(left.min(Duration::from_millis(16)));
            let elapsed = start.elapsed().min(span);
            step = (elapsed.as_nanos() * COMPLETE as u128 / span.as_nanos()) as i32;
        };
        if (!ok || !retain_last) && !self.frame(|_| true) {
            return Err(ERROR_CANCELLED);
        }
        if !ok {
            return Err(ERROR_CANCELLED);
        }
        Ok(())
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe { gdi::DeleteObject(self.clip) };
    }
}

// Smooth scrolling reads every subframe from the same initial pixels.
// Repeated in-place copies would smear partially clipped source pixels.
pub(super) unsafe fn scroll(
    w: &Window,
    region: gdi::RegionData,
    bounds: RECT,
    duration: u32,
    delta: POINT,
    mut frame: impl FnMut(usize, usize, RECT, POINT) -> bool,
) -> bool {
    let Ok(_active) = Animation::start(w) else {
        return false;
    };
    let Ok(canvas) = Canvas::new(w, region, bounds) else {
        return false;
    };
    canvas
        .run(w.hwnd, duration, true, |dc, step| {
            let offset = POINT {
                x: interpolate(0, delta.x, step),
                y: interpolate(0, delta.y, step),
            };
            frame(dc, canvas.background.dc, canvas.area, offset)
        })
        .is_ok()
}

fn interpolate(a: i32, b: i32, step: i32) -> i32 {
    let t = i64::from(step);
    ((i64::from(a) * (i64::from(COMPLETE) - t) + i64::from(b) * t) / i64::from(COMPLETE)) as i32
}

pub(super) fn frame_rect(width: i32, height: i32, flags: u32, step: i32) -> (RECT, POINT) {
    let hiding = flags & AW_HIDE != 0;
    let visible = if hiding { COMPLETE - step } else { step };
    let axis = |size: i32, mask: u32, positive: u32| {
        if flags & AW_CENTER == 0 && flags & mask == 0 {
            return (0, size, 0);
        }
        let len = interpolate(0, size, visible);
        let gap = size - len;
        if flags & AW_CENTER != 0 {
            return (gap / 2, gap / 2 + len, gap / 2);
        }
        let at_start = (flags & positive != 0) != hiding;
        let pos = if at_start { 0 } else { gap };
        let src = if flags & AW_SLIDE != 0 {
            gap - pos
        } else {
            pos
        };
        (pos, pos + len, src)
    };
    let (left, right, x) = axis(width, HORIZONTAL, AW_HOR_POSITIVE);
    let (top, bottom, y) = axis(height, VERTICAL, AW_VER_POSITIVE);
    (RECT::new(left, top, right, bottom), POINT { x, y })
}

pub(super) unsafe fn paint_step(
    dc: usize,
    source: usize,
    area: RECT,
    flags: u32,
    step: i32,
) -> bool {
    let (r, from) = frame_rect(area.width(), area.height(), flags, step);
    r.width() == 0
        || r.height() == 0
        || gdi::BitBlt(
            dc,
            area.left + r.left,
            area.top + r.top,
            r.width(),
            r.height(),
            source,
            from.x,
            from.y,
            SRCCOPY,
        ) != FALSE
}

unsafe fn capture(w: &Window, width: i32, height: i32) -> Result<Bitmap, u32> {
    let src = drawing::outer_dc(w);
    let image = Bitmap::new(width, height)?;
    if src == 0
        || !drawing::in_device_coordinates(src, 0, || {
            gdi::BitBlt(image.dc, 0, 0, width, height, src, 0, 0, SRCCOPY) != FALSE
        })
    {
        return Err(ERROR_INVALID_HANDLE);
    }
    // Seed from the current window surface for custom windows that do not
    // handle WM_PRINT. Controls can then supply their own hidden content.
    let level = gdi::SaveDC(image.dc);
    if level == 0 {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    send_message(w.hwnd, 0x0317, image.dc, 0x1e); // WM_PRINT: frame, client, erase, children
    if gdi::RestoreDC(image.dc, level) == FALSE
        || gdi::GetCurrentObject(image.dc, 7) != image.bitmap
    {
        return Err(ERROR_INVALID_HANDLE);
    }
    if !exists(w.hwnd) {
        return Err(e::INVALID_WINDOW_HANDLE);
    }
    Ok(image)
}

unsafe fn animate(hwnd: HWND, time: u32, flags: u32) -> Result<(), u32> {
    let Some(w) = get(hwnd as usize) else {
        return Err(e::INVALID_PARAMETER);
    };
    let hide = flags & AW_HIDE != 0;
    let (rect, style) = {
        let d = w.data();
        (d.rect, d.style)
    };
    if flags & !(DIRECTIONS | AW_CENTER | AW_HIDE | AW_ACTIVATE | AW_SLIDE | AW_BLEND) != 0
        || (IsWindowVisible(hwnd) != FALSE) != hide
        || (hide && flags & AW_ACTIVATE != 0)
        || (style & ws::CHILD != 0 && flags & AW_BLEND != 0)
        || (flags & (AW_BLEND | AW_CENTER) == 0
            && (flags & DIRECTIONS == 0
                || flags & HORIZONTAL == HORIZONTAL
                || flags & VERTICAL == VERTICAL))
    {
        return Err(e::INVALID_PARAMETER);
    }
    let parent = virtual_child(&w, "AnimateWindow")?;
    let _active = Animation::start(&w)?;
    let (area, _) = physical_child_rects(parent.hwnd, rect, rect).ok_or(e::INVALID_PARAMETER)?;
    let width = area
        .right
        .checked_sub(area.left)
        .ok_or(e::INVALID_PARAMETER)?;
    let height = area
        .bottom
        .checked_sub(area.top)
        .ok_or(e::INVALID_PARAMETER)?;
    let image = capture(&w, width, height)?;
    if w.data().rect != rect || !exists(parent.hwnd) {
        return Err(ERROR_CANCELLED);
    }
    let mut region = drawing::dc_region(&w, true, false, true).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    paint::translate(&mut region, area.left, area.top).ok_or(e::INVALID_PARAMETER)?;
    let canvas = Canvas::new(&parent, region, area)?;
    if hide {
        show_window_impl(&w, SW_HIDE, false);
        if !exists(w.hwnd) || w.data().visible {
            return Err(ERROR_CANCELLED);
        }
    }
    let done = canvas.run(w.hwnd, time, false, |dc, step| {
        paint_step(dc, image.dc, area, flags, step)
    });
    if !hide && done.is_ok() || hide && done.is_err() {
        if exists(w.hwnd) {
            let cmd = if flags & AW_ACTIVATE != 0 {
                SW_SHOW
            } else {
                SW_SHOWNA
            };
            show_window_impl(&w, cmd, false);
        }
    }
    done?;
    if !exists(w.hwnd) || (IsWindowVisible(hwnd) != FALSE) == hide {
        return Err(ERROR_CANCELLED);
    }
    Ok(())
}

pub unsafe extern "win64" fn AnimateWindow(hwnd: HWND, time: u32, flags: u32) -> BOOL {
    result(animate(hwnd, time, flags))
}

unsafe fn draw_rects(hwnd: HWND, id: i32, from: *const RECT, to: *const RECT) -> Result<(), u32> {
    if id != IDANI_CAPTION || from.is_null() || to.is_null() {
        return Err(e::INVALID_PARAMETER);
    }
    if !guest_buffer(from, 1, false) || !guest_buffer(to, 1, false) {
        return Err(e::NOACCESS);
    }
    let (from, to) = (from.read_unaligned(), to.read_unaligned());
    for r in [from, to] {
        if r.left >= r.right
            || r.top >= r.bottom
            || [r.left, r.top, r.right, r.bottom]
                .into_iter()
                .any(|p| p.unsigned_abs() > 0x3fff_ffff)
        {
            return Err(e::INVALID_PARAMETER);
        }
    }
    let w = get(hwnd as usize).ok_or(e::INVALID_WINDOW_HANDLE)?;
    let parent = virtual_child(&w, "DrawAnimatedRects")?;
    let _active = Animation::start(&w)?;
    let region = drawing::dc_region(&parent, false, false, true).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let bounds = RECT::new(
        from.left.min(to.left),
        from.top.min(to.top),
        from.right.max(to.right),
        from.bottom.max(to.bottom),
    );
    let canvas = Canvas::new(&parent, region, bounds)?;
    let (small, active) = {
        let d = w.data();
        (d.exstyle & ws::EX_TOOLWINDOW != 0, d.nc_activated)
    };
    let height = misc::GetSystemMetrics(if small { 51 } else { 4 }).max(1);
    let flags = 8 | active as u32 | if small { 2 } else { 0 };
    canvas.run(w.hwnd, 200, false, |dc, step| {
        let lerp = |x, y| interpolate(x, y, step);
        let top = lerp(from.top, to.top);
        let r = RECT::new(
            lerp(from.left, to.left),
            top,
            lerp(from.right, to.right),
            lerp(from.bottom, to.bottom).min(top + height),
        );
        misc::DrawCaption(hwnd, dc, &r, flags) != FALSE
    })
}

pub unsafe extern "win64" fn DrawAnimatedRects(
    hwnd: HWND,
    id: i32,
    from: *const RECT,
    to: *const RECT,
) -> BOOL {
    result(draw_rects(hwnd, id, from, to))
}
