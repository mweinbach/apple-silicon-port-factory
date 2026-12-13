//! Buffered animation. Wine 12.0-rc2 include/uxtheme.h and
//! dlls/uxtheme/uxtheme.spec provide the ABI but dlls/uxtheme/buffer.c
//! stubs these calls. The two endpoint DCs, zero-duration case, first
//! frame, WM_PAINT timer and cancellation follow Microsoft Learn's
//! BeginBufferedAnimation and EndBufferedAnimation contracts.

use super::*;
use crate::kernel32::time::GetTickCount64;
use crate::types::{HWND, TRUE};
use crate::user32::{message, window};

const BPAS_NONE: u32 = 0;
const BPAS_LINEAR: u32 = 1;
const WM_TIMER: u32 = 0x0113;
const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;

#[repr(C)]
#[derive(Clone, Copy)]
struct AnimationParams {
    size: u32,
    flags: u32,
    style: u32,
    duration: u32,
}
const _: () = assert!(std::mem::size_of::<AnimationParams>() == 16);

struct Pending {
    window: usize,
    duration: u32,
    from: Option<Buffer>,
    to: Buffer,
}

struct Fade {
    window: usize,
    timer: usize,
    started: u64,
    duration: u32,
    from: Vec<u8>,
    to: Vec<u8>,
    frame: Buffer,
}

#[derive(Default)]
struct Animations {
    drawing: HashMap<usize, Pending>,
    running: Vec<Fade>,
}

thread_local! {
    static ANIMATIONS: RefCell<Animations> = RefCell::new(Animations::default());
}

fn check_window(hwnd: HWND) -> Result<(), u32> {
    let window = window::get(hwnd as usize).ok_or(err::ERROR_INVALID_WINDOW_HANDLE)?;
    if window.tid != crate::teb::thread_id() {
        return Err(ERROR_WINDOW_OF_OTHER_THREAD);
    }
    Ok(())
}

fn stop_matching(state: &mut Animations, matches: impl Fn(&Fade) -> bool) {
    state.running.retain_mut(|fade| {
        if matches(fade) {
            fade.cancel_timer();
            false
        } else {
            true
        }
    });
}

pub(crate) fn forget_window(hwnd: usize) {
    let _ = ANIMATIONS.try_with(|local| {
        let mut state = local.borrow_mut();
        state.drawing.retain(|_, pending| pending.window != hwnd);
        stop_matching(&mut state, |fade| fade.window == hwnd);
    });
}

pub(super) fn uninitialize() {
    ANIMATIONS.with(|local| {
        let mut state = local.borrow_mut();
        stop_matching(&mut state, |_| true);
        state.running = Vec::new();
        if state.drawing.is_empty() {
            state.drawing = HashMap::new();
        }
    });
}

impl Fade {
    fn cancel_timer(&mut self) {
        let timer = std::mem::take(&mut self.timer);
        if timer != 0 {
            unsafe { message::KillTimer(null_mut(), timer) };
        }
    }

    // Freeze the two completed drawings and release the application-facing
    // DCs at EndBufferedAnimation. Use a top-down BGRA frame also for mono
    // input, expanding its packed rows with the normal GDI transfer.
    unsafe fn capture(frame: &Buffer, source: &Buffer) -> Result<Vec<u8>, HRESULT> {
        if !source.selected() {
            return Err(super::super::E_HANDLE);
        }
        let r = frame.rect;
        let size = r.width() as usize * r.height() as usize * 4;
        let mut result = Vec::new();
        result.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
        result.resize(size, 0);
        let bitmap = if source.format == BPBF_TOPDOWNMONODIB {
            if gdi::BitBlt(
                frame.dc,
                r.left,
                r.top,
                r.width(),
                r.height(),
                source.dc,
                r.left,
                r.top,
                SRCCOPY,
            ) == FALSE
            {
                return Err(E_FAIL);
            }
            frame.bitmap
        } else {
            source.bitmap
        };
        if gdi::GetBitmapBits(bitmap, size as i32, result.as_mut_ptr()) != size as i32 {
            return Err(E_FAIL);
        }
        Ok(result)
    }

    unsafe fn prepare(pending: Pending, from: Buffer) -> Result<Self, HRESULT> {
        let p = PaintParams {
            size: 24,
            flags: BPPF_NOCLIP,
            exclude: std::ptr::null(),
            blend: std::ptr::null(),
        };
        let mut frame = Buffer::new(
            pending.to.target,
            &pending.to.rect,
            BPBF_TOPDOWNDIB,
            std::ptr::addr_of!(p).cast(),
        )
        .map_err(hresult)?;
        frame.options = pending.to.options;
        let from = Self::capture(&frame, &from)?;
        let to = Self::capture(&frame, &pending.to)?;
        Ok(Self {
            window: pending.window,
            timer: 0,
            started: 0,
            duration: pending.duration,
            from,
            to,
            frame,
        })
    }

    unsafe fn draw(&self, target: usize, now: u64) -> HRESULT {
        let d = u64::from(self.duration);
        let elapsed = now.saturating_sub(self.started).min(d);
        // Interpolate premultiplied BGRA channels independently. Both endpoints
        // are exact; intermediate weights use 16 fractional bits.
        let weight = ((elapsed * 65536 + d / 2) / d) as u32;
        let done = gdi::with_bitmap_bits(self.frame.bitmap, |bits, stride, len| {
            if len != self.from.len() || stride != self.frame.rect.width() as usize * 4 {
                return false;
            }
            for (i, (&first, &last)) in self.from.iter().zip(&self.to).enumerate() {
                let value = (first as u32 * (65536 - weight) + last as u32 * weight + 32768) >> 16;
                bits.add(i).write(value as u8);
            }
            true
        });
        if done != Some(true) {
            return E_FAIL;
        }
        self.frame.update(target)
    }

    unsafe fn start(mut self) -> HRESULT {
        if crate::has_guest_dispatcher() && !crate::has_native_va_registrar() {
            return hresult(err::ERROR_NOT_SUPPORTED);
        }
        let timer_proc = animation_tick as *const () as usize;
        crate::register_native_va(timer_proc as u64, timer_proc);
        crate::debug_assert_guest_callable(timer_proc, "UxTheme buffered animation timer");
        ANIMATIONS.with(|local| {
            let mut state = local.borrow_mut();
            if state.running.try_reserve(1).is_err() {
                return E_OUTOFMEMORY;
            }
            // A thread timer lets USER allocate the identifier instead of
            // replacing a possibly unrelated timer owned by the application.
            self.timer = message::SetTimer(null_mut(), 0, 16, timer_proc);
            if self.timer == 0 {
                return E_FAIL;
            }
            self.started = GetTickCount64();
            let hr = self.draw(self.frame.target, self.started);
            if hr < 0 {
                self.cancel_timer();
                return hr;
            }
            stop_matching(&mut state, |old| {
                old.window == self.window && old.frame.rect == self.frame.rect
            });
            state.running.push(self);
            S_OK
        })
    }
}

fn hresult(code: u32) -> HRESULT {
    (0x8007_0000 | (code & 0xffff)) as HRESULT
}

unsafe extern "win64" fn animation_tick(_hwnd: HWND, msg: u32, id: usize, _time: u32) {
    if msg != WM_TIMER || id == 0 {
        return;
    }
    let next = ANIMATIONS.with(|local| {
        let mut state = local.borrow_mut();
        let fade = state.running.iter_mut().find(|f| f.timer == id)?;
        if GetTickCount64().saturating_sub(fade.started) >= u64::from(fade.duration) {
            // Retain the final drawing until the next WM_PAINT, but stop
            // periodic wakeups even if this window is occluded.
            fade.cancel_timer();
        }
        Some((fade.window, fade.frame.rect))
    });
    if let Some((hwnd, rect)) = next {
        if window::InvalidateRect(hwnd as HWND, &rect, FALSE) == FALSE {
            forget_window(hwnd);
        }
    }
}

pub unsafe extern "win64" fn BeginBufferedAnimation(
    hwnd: HWND,
    target: usize,
    area: *const RECT,
    format: u32,
    paint: *const u8,
    animation: *const u8,
    from_dc: *mut usize,
    to_dc: *mut usize,
) -> usize {
    let valid_from = output(from_dc, 0);
    let valid_to = output(to_dc, 0);
    let result = (|| {
        if !valid_from || !valid_to || from_dc == to_dc {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        check_window(hwnd)?;
        if input(animation.cast::<u32>())? != std::mem::size_of::<AnimationParams>() as u32 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let p = input(animation.cast::<AnimationParams>())?;
        if p.flags != 0 || p.style > 3 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let duration = match p.style {
            BPAS_NONE => 0,
            BPAS_LINEAR => p.duration,
            _ if p.duration == 0 => 0,
            // Do not silently substitute a linear fade for cubic or sinusoidal easing.
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        };
        let to = Buffer::new(target, area, format, paint)?;
        let from = if duration == 0 {
            None
        } else {
            Some(Buffer::new(target, area, format, paint)?)
        };
        ANIMATIONS.with(|local| {
            let mut state = local.borrow_mut();
            state
                .drawing
                .try_reserve(1)
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            let h = next_handle();
            if !output(from_dc, from.as_ref().map_or(0, |f| f.dc)) || !output(to_dc, to.dc) {
                output(from_dc, 0);
                output(to_dc, 0);
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            state.drawing.insert(
                h,
                Pending {
                    window: hwnd as usize,
                    duration,
                    from,
                    to,
                },
            );
            Ok(h)
        })
    })();
    result.unwrap_or_else(|code| {
        crate::teb::set_last_error(code);
        0
    })
}

pub unsafe extern "win64" fn EndBufferedAnimation(handle: usize, update: BOOL) -> HRESULT {
    let pending = ANIMATIONS.with(|local| local.borrow_mut().drawing.remove(&handle));
    let Some(mut pending) = pending else {
        return E_INVALIDARG;
    };
    if update == FALSE {
        return S_OK;
    }
    if let Err(code) = check_window(pending.window as HWND) {
        return hresult(code);
    }
    if let Some(from) = pending.from.take() {
        match Fade::prepare(pending, from) {
            Ok(fade) => fade.start(),
            Err(hr) => hr,
        }
    } else {
        let hr = pending.to.update(pending.to.target);
        if hr >= 0 {
            ANIMATIONS.with(|local| {
                stop_matching(&mut local.borrow_mut(), |old| {
                    old.window == pending.window && old.frame.rect == pending.to.rect
                });
            });
        }
        hr
    }
}

unsafe fn render_at(hwnd: usize, target: usize, now: u64) -> BOOL {
    ANIMATIONS.with(|local| {
        let mut state = local.borrow_mut();
        let mut painted = false;
        state.running.retain_mut(|fade| {
            if fade.window != hwnd {
                return true;
            }
            let hr = fade.draw(target, now);
            if hr < 0 {
                return true;
            }
            painted = true;
            if now.saturating_sub(fade.started) < u64::from(fade.duration) {
                return true;
            }
            fade.cancel_timer();
            false
        });
        if painted {
            TRUE
        } else {
            FALSE
        }
    })
}

pub unsafe extern "win64" fn BufferedPaintRenderAnimation(hwnd: HWND, target: usize) -> BOOL {
    if check_window(hwnd).is_err() {
        return FALSE;
    }
    render_at(hwnd as usize, target, GetTickCount64())
}

pub unsafe extern "win64" fn BufferedPaintStopAllAnimations(hwnd: HWND) -> HRESULT {
    if let Err(code) = check_window(hwnd) {
        return hresult(code);
    }
    ANIMATIONS.with(|local| {
        stop_matching(&mut local.borrow_mut(), |f| f.window == hwnd as usize);
    });
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Target, BLUE, RED};
    use super::*;
    use crate::user32::MSG;
    use std::ptr::null;

    struct Window(HWND);

    impl Window {
        unsafe fn new() -> Self {
            let class = crate::strings::to_wide_z("Static");
            let hwnd = window::CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                0,
                0,
                0,
                2,
                2,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            Self(hwnd)
        }

        unsafe fn prepare(&self, dc: usize, rect: &RECT, duration: u32) -> (usize, usize, usize) {
            let mut bytes = [0xfbu8; 38];
            let base = bytes.as_mut_ptr();
            let params = base.add(1).cast::<AnimationParams>();
            let from = base.add(19).cast::<usize>();
            let to = base.add(29).cast::<usize>();
            params.write_unaligned(AnimationParams {
                size: 16,
                flags: 0,
                style: BPAS_LINEAR,
                duration,
            });
            let h =
                BeginBufferedAnimation(self.0, dc, rect, BPBF_DIB, null(), params.cast(), from, to);
            assert_ne!(h, 0);
            for i in [0, 17, 18, 27, 28, 37] {
                assert_eq!(bytes[i], 0xfb);
            }
            let (from, to) = (from.read_unaligned(), to.read_unaligned());
            assert_ne!(to, 0);
            assert_ne!(from, to);
            assert_eq!(from == 0, duration == 0);
            if from != 0 {
                assert_eq!(
                    gdi::SetPixel(from, rect.left, rect.top, 0x0000_ff),
                    0x0000_ff
                );
            }
            assert_eq!(gdi::SetPixel(to, rect.left, rect.top, 0x00ff_00), 0x00ff_00);
            (h, from, to)
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            unsafe { window::DestroyWindow(self.0) };
        }
    }

    #[test]
    fn animation_validates_params_and_handles_single_frame_and_discard() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w = Window::new();
            let target = Target::new();
            let rect = RECT::new(2, 3, 6, 6);
            let (mut from, mut to) = (usize::MAX, usize::MAX);
            assert_eq!(
                BeginBufferedAnimation(
                    w.0,
                    target.dc,
                    &rect,
                    0,
                    null(),
                    null(),
                    &mut from,
                    &mut to
                ),
                0
            );
            assert_eq!((from, to), (0, 0));
            for (size, flags, style, expected) in [
                (0, 0, 0, err::ERROR_INVALID_PARAMETER),
                (16, 1, 0, err::ERROR_INVALID_PARAMETER),
                (16, 0, 4, err::ERROR_INVALID_PARAMETER),
                (16, 0, 2, err::ERROR_NOT_SUPPORTED),
                (16, 0, 3, err::ERROR_NOT_SUPPORTED),
            ] {
                let p = AnimationParams {
                    size,
                    flags,
                    style,
                    duration: 150,
                };
                assert_eq!(
                    BeginBufferedAnimation(
                        w.0,
                        target.dc,
                        &rect,
                        2,
                        null(),
                        std::ptr::addr_of!(p).cast(),
                        &mut from,
                        &mut to
                    ),
                    0
                );
                assert_eq!(crate::teb::last_error(), expected);
                assert_eq!((from, to), (0, 0));
            }
            assert_eq!(EndBufferedAnimation(0, TRUE), E_INVALIDARG);
            for duration in [0, 100000] {
                let (h, from, to) = w.prepare(target.dc, &rect, duration);
                assert_eq!(GetBufferedPaintDC(h), 0);
                assert_eq!(EndBufferedAnimation(h, FALSE), S_OK);
                assert_eq!(EndBufferedAnimation(h, TRUE), E_INVALIDARG);
                assert_eq!(gdi::GetObjectType(to), 0);
                assert_eq!(gdi::GetObjectType(from), 0);
                assert_eq!(target.pixel(2, 3), BLUE);
            }
            let (h, _, _) = w.prepare(target.dc, &rect, 0);
            assert_eq!(EndBufferedAnimation(h, TRUE), S_OK);
            assert_eq!(target.pixel(2, 3), 0xff00_ff00);
            assert_eq!(BufferedPaintRenderAnimation(w.0, target.dc), FALSE);
            assert_eq!(
                BufferedPaintStopAllAnimations(null_mut()),
                hresult(err::ERROR_INVALID_WINDOW_HANDLE)
            );
        }
    }

    #[test]
    fn linear_animation_commits_endpoints_and_retires_timer_after_final_frame() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w = Window::new();
            let target = Target::new();
            let repaint = Target::new();
            let rect = RECT::new(2, 3, 6, 6);
            let (h, from, to) = w.prepare(target.dc, &rect, 100000);
            assert_eq!(EndBufferedAnimation(h, TRUE), S_OK);
            assert_eq!(gdi::GetObjectType(from), 0);
            assert_eq!(gdi::GetObjectType(to), 0);
            assert_eq!(target.pixel(2, 3), RED);
            let (start, timer, frame) = ANIMATIONS.with(|local| {
                let state = local.borrow();
                let fade = state
                    .running
                    .iter()
                    .find(|f| f.window == w.0 as usize)
                    .unwrap();
                (fade.started, fade.timer, fade.frame.dc)
            });
            assert_ne!(timer, 0);
            // Exercise the registered native callback using USER's WM_TIMER path.
            let msg = MSG {
                message: WM_TIMER,
                wparam: timer,
                lparam: animation_tick as *const () as isize,
                ..MSG::default()
            };
            assert_eq!(message::DispatchMessageW(&msg), 0);
            assert_eq!(BufferedPaintRenderAnimation(w.0, 0), FALSE);
            assert_eq!(BufferedPaintRenderAnimation(w.0, repaint.dc), TRUE);
            assert_eq!(render_at(w.0 as usize, repaint.dc, start + 50000), TRUE);
            assert_eq!(repaint.pixel(2, 3), 0xff80_8000);
            assert_eq!(repaint.pixel(1, 3), BLUE);
            assert_eq!(render_at(w.0 as usize, repaint.dc, start + 100000), TRUE);
            assert_eq!(repaint.pixel(2, 3), 0xff00_ff00);
            assert_eq!(target.pixel(2, 3), RED);
            assert_eq!(gdi::GetObjectType(frame), 0);
            assert_eq!(message::KillTimer(null_mut(), timer), FALSE);
            assert_eq!(BufferedPaintRenderAnimation(w.0, repaint.dc), FALSE);
        }
    }

    #[test]
    fn stop_animation_preserves_other_windows_and_destruction_releases_pending_dcs() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let (a, b) = (Window::new(), Window::new());
            let target = Target::new();
            let r = RECT::new(1, 1, 4, 4);
            let other = RECT::new(5, 2, 8, 6);
            for (win, area) in [(&a, &r), (&a, &other), (&b, &r), (&b, &r)] {
                let (h, _, _) = win.prepare(target.dc, area, 100000);
                assert_eq!(EndBufferedAnimation(h, TRUE), S_OK);
            }
            ANIMATIONS.with(|s| assert_eq!(s.borrow().running.len(), 3));
            assert_eq!(BufferedPaintStopAllAnimations(a.0), S_OK);
            assert_eq!(BufferedPaintRenderAnimation(a.0, target.dc), FALSE);
            assert_eq!(BufferedPaintRenderAnimation(b.0, target.dc), TRUE);
            let (pending, from, to) = b.prepare(target.dc, &other, 100000);
            forget_window(b.0 as usize);
            assert_eq!(gdi::GetObjectType(from), 0);
            assert_eq!(gdi::GetObjectType(to), 0);
            assert_eq!(EndBufferedAnimation(pending, TRUE), E_INVALIDARG);
            assert_eq!(BufferedPaintRenderAnimation(b.0, target.dc), FALSE);
            ANIMATIONS.with(|s| assert!(s.borrow().running.is_empty()));
        }
    }
}
