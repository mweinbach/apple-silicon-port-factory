//! Guest-local `dwmapi.dll!DwmpRenderFlick` (named export `#135`) and desktop
//! compositor flick-feedback overlay (`dwmapi::flick422`).
//!
//! # Primary factual ABI & behavior evidence (static read-only PE inspection)
//! - Retail x64 `dwmapi.dll` (`DwmpRenderFlick`, named ordinal `#135`, RVA `0x12bf0`):
//!   - Signature: `(flick_action: u32, point: u64 /* packed POINT by value */) -> HRESULT`.
//!   - Queries `GetThreadDpiAwarenessContext()`, converts the packed `POINT` from
//!     the calling thread's DPI awareness context into `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE`
//!     (`-3`) via `user32!#2557` (`TransformPoint` -> `win32u!NtUserTransformPoint`
//!     with `hmonitor = 0`), then dispatches ALPC command `0x40000042` (`0x5d90`).
//!   - When desktop composition is disabled, `0x5d90` returns
//!     `DWM_E_COMPOSITIONDISABLED` (`0x80263001`) before server-side validation.
//! - Retail x64 `udwm.dll` (`10.0.26100.1000`):
//!   - Server handler (`0xaa0f4`): rejects unsigned `flick_action > 20` (`0x14`)
//!     with `E_INVALIDARG` (`0x80070057`) before touching any existing flick visual.
//!   - Replaces the single desktop-root `CFlickVisual` (`0xaa12f..0xaa19b`,
//!     `0x93bd8`, `0xb4503`):
//!     - Theme part table (`DWMPen`, `0x93cad..0x93db8`):
//!       `0..=14 => 6..=20`, `15 | 16 | 19 => 21`, `17 => 22`, `18 => 23`, `20 => 24`.
//!       (Public Windows SDK `UI/TabletPC` defines `FLICKACTION_COMMANDCODE` `0..=4`
//!       and `FLICKDIRECTION` `0..=7`, not this internal `uDWM` `0..=20` action
//!       index table; we preserve the exact verified `udwm.dll` part mapping
//!       including the `15`/`16`/`19` -> `21` shared mapping and render an original
//!       procedural glyph per verified theme part `6..=24`.)
//!     - Monitor DPI (`0x50604` -> `MonitorFromPoint(pt, MONITOR_DEFAULTTONULL)` ->
//!       physical monitor DPI, defaulting to `96` when off-monitor):
//!       glyph size is `32x32` when `dpi < 144` (`0x90`), otherwise `48x48`.
//!     - Placement (`0x93e44..0x93f05`): centered at `(pt.x - size/2, pt.y - size/2)`,
//!       then clamped into the containing monitor's `rcMonitor` when `MonitorFromPoint`
//!       returns a monitor (left unclamped if off-monitor).
//!     - Lifetime (`0xb4503`, `0x93f36`, `0x94030`): opaque (`opacity = 1.0`) for
//!       `0.75s` (`750 ms`), then removed.
//!
//! # Lock ordering & bounds
//! `FLICK_STATE` is a strict leaf lock: never held across `user32`, `win32u`, or
//! desktop-capture pixel writes. All geometry uses checked `i64` clipping.

use super::{composition_enabled, DWM_E_COMPOSITIONDISABLED};
use crate::kernel32::time::interrupt_time_100ns;
use crate::misc::win32u::NtUserTransformPoint;
use crate::teb;
use crate::types::{E_INVALIDARG, HRESULT, S_OK};
use crate::user32::{misc, monitor, POINT, RECT};
use std::sync::{Arc, Mutex};

/// Retail `CFlickVisual` lifetime (`0xb4503`: `0x3f400000` = `0.75f` = 750 ms).
const FLICK_DURATION_100NS: u64 = 750 * 10_000;
const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE: isize = -3;
const MONITOR_DEFAULTTONULL: u32 = 0;
const DEFAULT_DPI: u32 = 96;
const HIGH_DPI_THRESHOLD: u32 = 144;
const LOW_DPI_GLYPH_SIZE: u32 = 32;
const HIGH_DPI_GLYPH_SIZE: u32 = 48;

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

#[derive(Clone)]
struct ActiveFlick {
    left: i64,
    top: i64,
    size: u32,
    expires_100ns: u64,
    pixels: Arc<[u8]>,
}

static FLICK_STATE: Mutex<Option<ActiveFlick>> = Mutex::new(None);

#[inline]
fn unpack_point(packed: u64) -> POINT {
    POINT {
        x: packed as u32 as i32,
        y: (packed >> 32) as u32 as i32,
    }
}

#[inline]
fn pack_point(pt: POINT) -> u64 {
    (u64::from(pt.y as u32) << 32) | u64::from(pt.x as u32)
}

/// Verified `udwm.dll` (`0x93cad..0x93db8`) action-to-`DWMPen` theme-part table.
#[inline]
fn action_to_theme_part(action: u32) -> Option<u32> {
    match action {
        0..=14 => Some(action + 6),
        15 | 16 | 19 => Some(21),
        17 => Some(22),
        18 => Some(23),
        20 => Some(24),
        _ => None,
    }
}

/// Verified `udwm.dll` (`0x93e1f..0x93e35`) DPI sizing threshold (`< 144 => 32x32`).
#[inline]
fn glyph_size_for_dpi(dpi: u32) -> u32 {
    if dpi < HIGH_DPI_THRESHOLD {
        LOW_DPI_GLYPH_SIZE
    } else {
        HIGH_DPI_GLYPH_SIZE
    }
}

/// Centers a `size x size` glyph on `pt` and clamps it inside `monitor_rect`
/// when present (`udwm.dll` `0x93e44..0x93f05`), using overflow-safe `i64` math.
fn place_flick_rect(pt: POINT, size: u32, monitor_rect: Option<RECT>) -> (i64, i64) {
    let half = i64::from(size / 2);
    let side = i64::from(size);
    let mut left = i64::from(pt.x) - half;
    let mut top = i64::from(pt.y) - half;
    if let Some(rc) = monitor_rect {
        let ml = i64::from(rc.left);
        let mt = i64::from(rc.top);
        let mr = i64::from(rc.right);
        let mb = i64::from(rc.bottom);
        if ml < mr {
            if left < ml {
                left = ml;
            } else if left + side > mr {
                left = (mr - side).max(ml);
            }
        }
        if mt < mb {
            if top < mt {
                top = mt;
            } else if top + side > mb {
                top = (mb - side).max(mt);
            }
        }
    }
    (left, top)
}

#[inline]
fn premul(ch: u8, alpha: u8) -> u8 {
    ((u32::from(ch) * u32::from(alpha) + 127) / 255) as u8
}

/// Distinct, high-contrast BGR foreground accent per verified theme part (`6..=24`).
fn part_accent_bgr(theme_part: u32) -> [u8; 3] {
    match theme_part {
        6..=9 => [0xB8, 0x5A, 0x16],   // deep blue (cardinal arrows)
        10..=11 => [0x9C, 0x72, 0x12], // cobalt-teal (double chevrons)
        12..=15 => [0x88, 0x4C, 0x26], // slate-blue (diagonal arrows)
        16 => [0x2A, 0x2A, 0xB8],      // crimson (cross)
        17 => [0x38, 0x82, 0x24],      // forest green (plus)
        18..=20 => [0x34, 0x52, 0x86], // warm umber (edit symbols)
        21 => [0x1E, 0x62, 0xC4],      // amber-orange (shared parts 15/16/19)
        22 => [0x7E, 0x74, 0x18],      // teal (redo-like arc)
        23 => [0x6E, 0x36, 0x6A],      // plum (twin bars)
        24 => [0x24, 0x78, 0x9E],      // ochre-gold (diamond)
        _ => [0x40, 0x40, 0x40],
    }
}

/// Original procedural vector predicate in normalized `[-32, 32]` coordinates,
/// producing a distinct silhouette for each verified `DWMPen` theme part `6..=24`.
fn symbol_hit(theme_part: u32, u: i32, v: i32) -> bool {
    let au = u.abs();
    let av = v.abs();
    match theme_part {
        // Up arrow
        6 => (au <= 3 && (-10..=15).contains(&v)) || ((-16..=-2).contains(&v) && au <= v + 16),
        // Down arrow
        7 => (au <= 3 && (-15..=10).contains(&v)) || ((2..=16).contains(&v) && au <= 16 - v),
        // Left arrow
        8 => (av <= 3 && (-10..=15).contains(&u)) || ((-16..=-2).contains(&u) && av <= u + 16),
        // Right arrow
        9 => (av <= 3 && (-15..=10).contains(&u)) || ((2..=16).contains(&u) && av <= 16 - u),
        // Double up chevron
        10 => {
            let c1 = (-15..=-1).contains(&v) && (au - (v + 15)).abs() <= 3;
            let c2 = (-1..=13).contains(&v) && (au - (v + 1)).abs() <= 3;
            (c1 || c2) && au <= 14
        }
        // Double down chevron
        11 => {
            let c1 = (-13..=1).contains(&v) && (au - (1 - v)).abs() <= 3;
            let c2 = (1..=15).contains(&v) && (au - (15 - v)).abs() <= 3;
            (c1 || c2) && au <= 14
        }
        // Up-right diagonal arrow
        12 => {
            let shaft = (u + v).abs() <= 4 && (-12..=10).contains(&u) && (-10..=12).contains(&v);
            let head = (2..=14).contains(&u) && (-14..=-2).contains(&v) && (u - v >= 12);
            shaft || head
        }
        // Up-left diagonal arrow
        13 => {
            let shaft = (u - v).abs() <= 4 && (-10..=12).contains(&u) && (-10..=12).contains(&v);
            let head = (-14..=-2).contains(&u) && (-14..=-2).contains(&v) && (-u - v >= 12);
            shaft || head
        }
        // Down-right diagonal arrow
        14 => {
            let shaft = (u - v).abs() <= 4 && (-12..=10).contains(&u) && (-12..=10).contains(&v);
            let head = (2..=14).contains(&u) && (2..=14).contains(&v) && (u + v >= 12);
            shaft || head
        }
        // Down-left diagonal arrow
        15 => {
            let shaft = (u + v).abs() <= 4 && (-10..=12).contains(&u) && (-12..=10).contains(&v);
            let head = (-14..=-2).contains(&u) && (2..=14).contains(&v) && (v - u >= 12);
            shaft || head
        }
        // X cross
        16 => au <= 13 && av <= 13 && ((u - v).abs() <= 3 || (u + v).abs() <= 3),
        // Plus mark
        17 => (au <= 3 && av <= 14) || (av <= 3 && au <= 14),
        // Overlapping double squares
        18 => {
            let b1 = (-14..=3).contains(&u)
                && (-14..=3).contains(&v)
                && (u <= -10 || u >= 0 || v <= -10 || v >= 0);
            let b2 = (-3..=14).contains(&u)
                && (-3..=14).contains(&v)
                && (u <= 0 || u >= 10 || v <= 0 || v >= 10);
            b1 || b2
        }
        // Framed page with top clip
        19 => {
            let frame = (-12..=12).contains(&u)
                && (-10..=15).contains(&v)
                && (u <= -9 || u >= 9 || v <= -7 || v >= 12);
            let clip = (-6..=6).contains(&u) && (-15..=-8).contains(&v);
            let lines = (-6..=6).contains(&u) && (v.abs() <= 1 || (v - 6).abs() <= 1);
            frame || clip || lines
        }
        // Split blades with twin rings
        20 => {
            let blades = (-12..=4).contains(&v)
                && ((u * 2 - (v + 4)).abs() <= 3 || (u * 2 + (v + 4)).abs() <= 3);
            let dl = (u + 7) * (u + 7) + (v - 9) * (v - 9);
            let dr = (u - 7) * (u - 7) + (v - 9) * (v - 9);
            blades || (16..=42).contains(&dl) || (16..=42).contains(&dr)
        }
        // Shared part 21 (actions 15, 16, 19): curved left-return arc + left head
        21 => {
            let d2 = u * u + (v - 2) * (v - 2);
            let arc = (81..=196).contains(&d2) && (v <= 4 || u >= 0) && !(u < -2 && v > 4);
            let head = (-15..=-3).contains(&u) && (-10..=4).contains(&v) && (v + 3).abs() <= -3 - u;
            arc || head
        }
        // Curved right-forward arc + right head
        22 => {
            let d2 = u * u + (v - 2) * (v - 2);
            let arc = (81..=196).contains(&d2) && (v <= 4 || u <= 0) && !(u > 2 && v > 4);
            let head = (3..=15).contains(&u) && (-10..=4).contains(&v) && (v + 3).abs() <= u - 3;
            arc || head
        }
        // Twin vertical pillars over base bar
        23 => {
            let left_bar = (-11..=-4).contains(&u) && (-14..=6).contains(&v);
            let right_bar = (4..=11).contains(&u) && (-14..=6).contains(&v);
            let base = (-13..=13).contains(&u) && (10..=14).contains(&v);
            left_bar || right_bar || base
        }
        // Hollow diamond with center pip
        24 => {
            let m = au + av;
            let diamond = (8..=16).contains(&m);
            let pip = u * u + v * v <= 12;
            diamond || pip
        }
        _ => false,
    }
}

/// Renders an original top-down premultiplied 32-bpp BGRA flick badge for
/// `(theme_part, size)`.
fn rasterize_flick_glyph(theme_part: u32, size: u32) -> Vec<u8> {
    let side = size as usize;
    let size_i32 = size as i32;
    let mut out = vec![0u8; side * side * 4];
    let fg = part_accent_bgr(theme_part);
    const BORDER_BGR: [u8; 3] = [0x38, 0x2C, 0x22];
    const FILL_BGR: [u8; 3] = [0xF8, 0xF5, 0xF0];
    const HALO_ALPHA: u8 = 128;

    for py in 0..size_i32 {
        let v = ((2 * py + 1 - size_i32) * 32) / size_i32;
        let row_base = (py as usize) * side * 4;
        for px in 0..size_i32 {
            let u = ((2 * px + 1 - size_i32) * 32) / size_i32;
            let d2 = u * u + v * v;
            let pixel = if d2 <= 25 * 25 {
                if symbol_hit(theme_part, u, v) {
                    [fg[0], fg[1], fg[2], 0xFF]
                } else {
                    [FILL_BGR[0], FILL_BGR[1], FILL_BGR[2], 0xFF]
                }
            } else if d2 <= 29 * 29 {
                [BORDER_BGR[0], BORDER_BGR[1], BORDER_BGR[2], 0xFF]
            } else if d2 <= 31 * 31 {
                [
                    premul(BORDER_BGR[0], HALO_ALPHA),
                    premul(BORDER_BGR[1], HALO_ALPHA),
                    premul(BORDER_BGR[2], HALO_ALPHA),
                    HALO_ALPHA,
                ]
            } else {
                [0, 0, 0, 0]
            };
            let off = row_base + (px as usize) * 4;
            out[off..off + 4].copy_from_slice(&pixel);
        }
    }
    out
}

unsafe fn render_flick_at(
    flick_action: u32,
    point: u64,
    now_100ns: u64,
    composition_on: bool,
) -> HRESULT {
    let _err_guard = LastErrorGuard::save();
    if !composition_on {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let Some(theme_part) = action_to_theme_part(flick_action) else {
        return E_INVALIDARG;
    };

    let mut pt = unpack_point(point);
    let thread_ctx = misc::GetThreadDpiAwarenessContext();
    let _ = NtUserTransformPoint(
        &mut pt,
        thread_ctx,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE,
        0,
    );

    let hmon = monitor::MonitorFromPoint(pack_point(pt), MONITOR_DEFAULTTONULL);
    let (dpi, mon_rect) = if hmon != 0 {
        (
            monitor::dpi_for_monitor(hmon).unwrap_or(DEFAULT_DPI),
            monitor::monitor_bounds(hmon),
        )
    } else {
        (DEFAULT_DPI, None)
    };

    let size = glyph_size_for_dpi(dpi);
    let (left, top) = place_flick_rect(pt, size, mon_rect);
    let pixels: Arc<[u8]> = Arc::from(rasterize_flick_glyph(theme_part, size));

    let active = ActiveFlick {
        left,
        top,
        size,
        expires_100ns: now_100ns.saturating_add(FLICK_DURATION_100NS),
        pixels,
    };
    *FLICK_STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(active);
    S_OK
}

fn compose_desktop_at(
    cap_x: i32,
    cap_y: i32,
    width: u32,
    height: u32,
    dib_slice: &mut [u8],
    now_100ns: u64,
    composition_on: bool,
) {
    if !composition_on || width == 0 || height == 0 {
        return;
    }
    let w_usize = width as usize;
    let h_usize = height as usize;
    let Some(expected_len) = w_usize
        .checked_mul(h_usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return;
    };
    if dib_slice.len() < expected_len {
        return;
    }

    let active = {
        let mut state = FLICK_STATE.lock().unwrap_or_else(|e| e.into_inner());
        match state.as_ref() {
            Some(entry) if now_100ns < entry.expires_100ns => entry.clone(),
            Some(_) => {
                *state = None;
                return;
            }
            None => return,
        }
    };

    let size_usize = active.size as usize;
    let Some(src_expected) = size_usize
        .checked_mul(size_usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return;
    };
    if active.pixels.len() < src_expected {
        return;
    }

    let cap_x0 = i64::from(cap_x);
    let cap_y0 = i64::from(cap_y);
    let cap_x1 = cap_x0 + i64::from(width);
    let cap_y1 = cap_y0 + i64::from(height);

    let src_x0 = active.left;
    let src_y0 = active.top;
    let src_x1 = src_x0 + i64::from(active.size);
    let src_y1 = src_y0 + i64::from(active.size);

    let ix0 = cap_x0.max(src_x0);
    let iy0 = cap_y0.max(src_y0);
    let ix1 = cap_x1.min(src_x1);
    let iy1 = cap_y1.min(src_y1);
    if ix0 >= ix1 || iy0 >= iy1 {
        return;
    }

    let pixels = &active.pixels;
    for sy in iy0..iy1 {
        let src_y = (sy - src_y0) as usize;
        let dst_y = (sy - cap_y0) as usize;
        let src_row_off = src_y * size_usize * 4;
        let dst_row_off = dst_y * w_usize * 4;
        for sx in ix0..ix1 {
            let src_x = (sx - src_x0) as usize;
            let dst_x = (sx - cap_x0) as usize;
            let s = src_row_off + src_x * 4;
            let sa = pixels[s + 3];
            if sa == 0 {
                continue;
            }
            let d = dst_row_off + dst_x * 4;
            if sa == 0xFF {
                dib_slice[d] = pixels[s];
                dib_slice[d + 1] = pixels[s + 1];
                dib_slice[d + 2] = pixels[s + 2];
                dib_slice[d + 3] = 0xFF;
            } else {
                let inv_a = u32::from(255u8 - sa);
                dib_slice[d] = (u32::from(pixels[s])
                    + (u32::from(dib_slice[d]) * inv_a + 127) / 255)
                    .min(255) as u8;
                dib_slice[d + 1] = (u32::from(pixels[s + 1])
                    + (u32::from(dib_slice[d + 1]) * inv_a + 127) / 255)
                    .min(255) as u8;
                dib_slice[d + 2] = (u32::from(pixels[s + 2])
                    + (u32::from(dib_slice[d + 2]) * inv_a + 127) / 255)
                    .min(255) as u8;
                dib_slice[d + 3] = 0xFF;
            }
        }
    }
}

/// Retail `dwmapi.dll!DwmpRenderFlick` (named export `#135`, RVA `0x12bf0`).
///
/// Displays a single replaceable desktop-root pen flick feedback glyph for
/// 750 ms at `point` (packed `POINT` by value, converted from thread DPI
/// awareness context to per-monitor aware `-3`).
pub unsafe extern "win64" fn DwmpRenderFlick(flick_action: u32, point: u64) -> HRESULT {
    render_flick_at(
        flick_action,
        point,
        interrupt_time_100ns(),
        composition_enabled(),
    )
}

/// Composites the active desktop-root flick feedback glyph (if unexpired) into
/// a top-down 32-bpp BGRA guest desktop capture buffer `[cap_x, cap_x + width)
/// x [cap_y, cap_y + height)` (hooked by `win32u::cap171`).
pub(crate) fn compose_desktop(
    cap_x: i32,
    cap_y: i32,
    width: u32,
    height: u32,
    dib_slice: &mut [u8],
) {
    compose_desktop_at(
        cap_x,
        cap_y,
        width,
        height,
        dib_slice,
        interrupt_time_100ns(),
        composition_enabled(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::TEST_SERIAL;

    struct FlickResetGuard;

    impl FlickResetGuard {
        fn new() -> Self {
            *FLICK_STATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
            Self
        }
    }

    impl Drop for FlickResetGuard {
        fn drop(&mut self) {
            *FLICK_STATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    struct ThreadDpiGuard(isize);

    impl ThreadDpiGuard {
        unsafe fn set(ctx: isize) -> Self {
            let prev = misc::SetThreadDpiAwarenessContext(ctx);
            Self(prev)
        }
    }

    impl Drop for ThreadDpiGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    misc::SetThreadDpiAwarenessContext(self.0);
                }
            }
        }
    }

    struct MonitorDpiGuard;

    impl Drop for MonitorDpiGuard {
        fn drop(&mut self) {
            let _ = monitor::set_dpi_steps(Some(0), 0);
        }
    }

    fn make_canvas(w: usize, h: usize, fill: [u8; 4]) -> Vec<u8> {
        let mut buf = vec![0u8; w * h * 4];
        for px in buf.chunks_exact_mut(4) {
            px.copy_from_slice(&fill);
        }
        buf
    }

    fn count_changed_pixels(buf: &[u8], fill: [u8; 4]) -> usize {
        buf.chunks_exact(4).filter(|&px| px != fill).count()
    }

    #[test]
    fn rejects_invalid_actions_and_disabled_composition_without_clobbering() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = FlickResetGuard::new();
        let mon = monitor::primary_rect();
        let center = POINT {
            x: mon.left + (mon.right - mon.left) / 2,
            y: mon.top + (mon.bottom - mon.top) / 2,
        };
        let t0 = 50_000_000u64;
        let bg = [0x11, 0x22, 0x33, 0xFF];

        unsafe {
            let _dpi = ThreadDpiGuard::set(-4);
            teb::set_last_error(0x1234);

            // Composition disabled fails with DWM_E_COMPOSITIONDISABLED even for bad action.
            assert_eq!(
                render_flick_at(0, pack_point(center), t0, false),
                DWM_E_COMPOSITIONDISABLED
            );
            assert_eq!(
                render_flick_at(99, pack_point(center), t0, false),
                DWM_E_COMPOSITIONDISABLED
            );
            assert_eq!(teb::last_error(), 0x1234);
            assert!(FLICK_STATE.lock().unwrap().is_none());

            // Unsigned > 20 rejected with E_INVALIDARG.
            for bad in [21u32, 22, 100, 0x7FFF_FFFF, 0x8000_0000, u32::MAX] {
                assert_eq!(DwmpRenderFlick(bad, pack_point(center)), E_INVALIDARG);
                assert_eq!(teb::last_error(), 0x1234);
            }
            assert!(FLICK_STATE.lock().unwrap().is_none());

            // Establish a valid active flick, then ensure failed calls do not clobber it.
            assert_eq!(render_flick_at(3, pack_point(center), t0, true), S_OK);
            assert_eq!(
                render_flick_at(21, pack_point(center), t0 + 10_000, true),
                E_INVALIDARG
            );
            assert_eq!(
                render_flick_at(0, pack_point(center), t0 + 10_000, false),
                DWM_E_COMPOSITIONDISABLED
            );

            let mut canvas = make_canvas(64, 64, bg);
            compose_desktop_at(
                center.x - 32,
                center.y - 32,
                64,
                64,
                &mut canvas,
                t0 + 20_000,
                true,
            );
            assert!(count_changed_pixels(&canvas, bg) > 400);

            // Disabled composition skips desktop compositing.
            let mut disabled_canvas = make_canvas(64, 64, bg);
            compose_desktop_at(
                center.x - 32,
                center.y - 32,
                64,
                64,
                &mut disabled_canvas,
                t0 + 20_000,
                false,
            );
            assert_eq!(count_changed_pixels(&disabled_canvas, bg), 0);
        }
    }

    #[test]
    fn verified_theme_part_mapping_shared_parts_and_distinct_rasters() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = FlickResetGuard::new();

        for action in 0..=14u32 {
            assert_eq!(action_to_theme_part(action), Some(action + 6));
        }
        assert_eq!(action_to_theme_part(15), Some(21));
        assert_eq!(action_to_theme_part(16), Some(21));
        assert_eq!(action_to_theme_part(17), Some(22));
        assert_eq!(action_to_theme_part(18), Some(23));
        assert_eq!(action_to_theme_part(19), Some(21));
        assert_eq!(action_to_theme_part(20), Some(24));
        assert_eq!(action_to_theme_part(21), None);
        assert_eq!(action_to_theme_part(u32::MAX), None);

        for size in [LOW_DPI_GLYPH_SIZE, HIGH_DPI_GLYPH_SIZE] {
            let rasters: Vec<(u32, Vec<u8>)> = (6..=24u32)
                .map(|part| {
                    let buf = rasterize_flick_glyph(part, size);
                    assert_eq!(buf.len(), (size as usize) * (size as usize) * 4);
                    // Corners outside the circular badge are transparent; center is opaque.
                    assert_eq!(buf[3], 0);
                    let mid = ((size as usize / 2) * (size as usize) + (size as usize / 2)) * 4;
                    assert_eq!(buf[mid + 3], 0xFF);
                    (part, buf)
                })
                .collect();

            for i in 0..rasters.len() {
                for j in (i + 1)..rasters.len() {
                    assert_ne!(
                        rasters[i].1, rasters[j].1,
                        "parts {} and {} collided at size {}",
                        rasters[i].0, rasters[j].0, size
                    );
                }
            }
        }

        // End-to-end check: actions 15, 16, and 19 share theme part 21 and render identically,
        // while action 17 (part 22) renders distinctly.
        let mon = monitor::primary_rect();
        let pt = POINT {
            x: mon.left + 80,
            y: mon.top + 80,
        };
        let bg = [0x10, 0x18, 0x20, 0xFF];
        let capture_action = |action: u32| -> Vec<u8> {
            unsafe {
                let _dpi = ThreadDpiGuard::set(-4);
                assert_eq!(DwmpRenderFlick(action, pack_point(pt)), S_OK);
            }
            let mut buf = make_canvas(64, 64, bg);
            compose_desktop(pt.x - 32, pt.y - 32, 64, 64, &mut buf);
            assert!(count_changed_pixels(&buf, bg) > 400);
            buf
        };

        let c15 = capture_action(15);
        let c16 = capture_action(16);
        let c19 = capture_action(19);
        let c17 = capture_action(17);
        assert_eq!(c15, c16);
        assert_eq!(c15, c19);
        assert_ne!(c15, c17);
    }

    #[test]
    fn deterministic_expiry_at_750ms_and_single_replacement() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = FlickResetGuard::new();
        let mon = monitor::primary_rect();
        let pt_a = POINT {
            x: mon.left + 64,
            y: mon.top + 64,
        };
        let pt_b = POINT {
            x: mon.left + 192,
            y: mon.top + 64,
        };
        let bg = [0x20, 0x30, 0x40, 0xFF];
        let t0 = 100_000_000u64;

        unsafe {
            let _dpi = ThreadDpiGuard::set(-4);
            assert_eq!(render_flick_at(0, pack_point(pt_a), t0, true), S_OK);
        }

        // At t0 and at t0 + 749.9999 ms, glyph is identically opaque.
        let mut at_start = make_canvas(64, 64, bg);
        compose_desktop_at(pt_a.x - 32, pt_a.y - 32, 64, 64, &mut at_start, t0, true);
        assert!(count_changed_pixels(&at_start, bg) > 400);

        let mut before_expiry = make_canvas(64, 64, bg);
        compose_desktop_at(
            pt_a.x - 32,
            pt_a.y - 32,
            64,
            64,
            &mut before_expiry,
            t0 + FLICK_DURATION_100NS - 1,
            true,
        );
        assert_eq!(before_expiry, at_start);

        // Exactly at t0 + 750 ms, glyph disappears and is evicted.
        let mut at_expiry = make_canvas(64, 64, bg);
        compose_desktop_at(
            pt_a.x - 32,
            pt_a.y - 32,
            64,
            64,
            &mut at_expiry,
            t0 + FLICK_DURATION_100NS,
            true,
        );
        assert_eq!(count_changed_pixels(&at_expiry, bg), 0);
        assert!(FLICK_STATE.lock().unwrap().is_none());

        // Single replaceable glyph: second call removes first immediately and restarts 750 ms timer.
        unsafe {
            let _dpi = ThreadDpiGuard::set(-4);
            assert_eq!(render_flick_at(0, pack_point(pt_a), t0, true), S_OK);
            assert_eq!(
                render_flick_at(17, pack_point(pt_b), t0 + 2_000_000, true),
                S_OK
            );
        }

        let mut old_spot = make_canvas(64, 64, bg);
        compose_desktop_at(
            pt_a.x - 32,
            pt_a.y - 32,
            64,
            64,
            &mut old_spot,
            t0 + 3_000_000,
            true,
        );
        assert_eq!(count_changed_pixels(&old_spot, bg), 0);

        // Past first glyph's expiry (t0 + 800 ms), replacement (started at t0 + 200 ms) is still live.
        let mut new_spot = make_canvas(64, 64, bg);
        compose_desktop_at(
            pt_b.x - 32,
            pt_b.y - 32,
            64,
            64,
            &mut new_spot,
            t0 + 8_000_000,
            true,
        );
        assert!(count_changed_pixels(&new_spot, bg) > 400);

        // At t0 + 200 ms + 750 ms = t0 + 950 ms, replacement expires cleanly.
        let mut new_expired = make_canvas(64, 64, bg);
        compose_desktop_at(
            pt_b.x - 32,
            pt_b.y - 32,
            64,
            64,
            &mut new_expired,
            t0 + 2_000_000 + FLICK_DURATION_100NS,
            true,
        );
        assert_eq!(count_changed_pixels(&new_expired, bg), 0);
    }

    #[test]
    fn dpi_sizing_clamping_and_thread_dpi_conversion() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = FlickResetGuard::new();

        // Exact DPI size threshold (< 144 => 32x32, >= 144 => 48x48).
        assert_eq!(glyph_size_for_dpi(96), 32);
        assert_eq!(glyph_size_for_dpi(120), 32);
        assert_eq!(glyph_size_for_dpi(143), 32);
        assert_eq!(glyph_size_for_dpi(144), 48);
        assert_eq!(glyph_size_for_dpi(192), 48);

        // Centering + clamping on standard, negative-origin, off-monitor, and tiny rects.
        let mon = RECT::new(-1920, -1080, 0, 0);
        assert_eq!(
            place_flick_rect(POINT { x: -1918, y: -1079 }, 32, Some(mon)),
            (-1920, -1080)
        );
        assert_eq!(
            place_flick_rect(POINT { x: -2, y: -1 }, 32, Some(mon)),
            (-32, -32)
        );
        assert_eq!(
            place_flick_rect(POINT { x: -500, y: -400 }, 48, Some(mon)),
            (-524, -424)
        );
        assert_eq!(
            place_flick_rect(POINT { x: 5000, y: -5000 }, 32, None),
            (4984, -5016)
        );
        assert_eq!(
            place_flick_rect(POINT { x: 10, y: 10 }, 48, Some(RECT::new(0, 0, 20, 20))),
            (0, 0)
        );

        // Live monitor edge clamping via DwmpRenderFlick.
        let primary = monitor::primary_rect();
        let expected_size = glyph_size_for_dpi(monitor::primary_dpi());
        unsafe {
            let _dpi = ThreadDpiGuard::set(-4);
            assert_eq!(
                DwmpRenderFlick(1, pack_point(POINT { x: primary.left + 1, y: primary.top + 1 })),
                S_OK
            );
        }
        {
            let guard = FLICK_STATE.lock().unwrap();
            let active = guard.as_ref().expect("active flick");
            assert_eq!(active.size, expected_size);
            assert_eq!((active.left, active.top), (i64::from(primary.left), i64::from(primary.top)));
        }

        unsafe {
            let _dpi = ThreadDpiGuard::set(-4);
            assert_eq!(
                DwmpRenderFlick(
                    2,
                    pack_point(POINT {
                        x: primary.right - 1,
                        y: primary.bottom - 1,
                    })
                ),
                S_OK
            );
        }
        {
            let guard = FLICK_STATE.lock().unwrap();
            let active = guard.as_ref().expect("active flick");
            assert_eq!(
                (active.left, active.top),
                (
                    i64::from(primary.right) - i64::from(expected_size),
                    i64::from(primary.bottom) - i64::from(expected_size),
                )
            );
        }

        // Thread DPI (-1 unaware -> -3 PMv1) scales coordinates when primary monitor DPI != 96.
        let _mon_guard = MonitorDpiGuard;
        let _ = monitor::set_dpi_steps(Some(0), 2);
        let scaled_dpi = monitor::primary_dpi();
        if scaled_dpi != 96 {
            let logical = POINT { x: 48, y: 48 };
            let phys = POINT {
                x: ((48i64 * i64::from(scaled_dpi) + 48) / 96) as i32,
                y: ((48i64 * i64::from(scaled_dpi) + 48) / 96) as i32,
            };
            let hmon = unsafe { monitor::MonitorFromPoint(pack_point(phys), MONITOR_DEFAULTTONULL) };
            let (eff_dpi, bounds) = if hmon != 0 {
                (
                    monitor::dpi_for_monitor(hmon).unwrap_or(DEFAULT_DPI),
                    monitor::monitor_bounds(hmon),
                )
            } else {
                (DEFAULT_DPI, None)
            };
            let scaled_size = glyph_size_for_dpi(eff_dpi);
            let expected_pos = place_flick_rect(phys, scaled_size, bounds);
            unsafe {
                let _dpi = ThreadDpiGuard::set(-1);
                assert_eq!(DwmpRenderFlick(4, pack_point(logical)), S_OK);
            }
            let guard = FLICK_STATE.lock().unwrap();
            let active = guard.as_ref().expect("scaled flick");
            assert_eq!(active.size, scaled_size);
            assert_eq!((active.left, active.top), expected_pos);
        }
    }

    #[test]
    fn safe_clipping_and_invalid_capture_buffers() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = FlickResetGuard::new();
        let mon = monitor::primary_rect();
        let pt = POINT {
            x: mon.left + 100,
            y: mon.top + 100,
        };
        let bg = [0x05, 0x0A, 0x0F, 0xFF];
        let t0 = 200_000_000u64;

        unsafe {
            let _dpi = ThreadDpiGuard::set(-4);
            assert_eq!(render_flick_at(20, pack_point(pt), t0, true), S_OK);
        }
        let (left, top, size) = {
            let guard = FLICK_STATE.lock().unwrap();
            let active = guard.as_ref().expect("active flick");
            (active.left as i32, active.top as i32, active.size as i32)
        };

        // Partial clip overlapping only the bottom-right quadrant of the glyph.
        let half = size / 2;
        let mut partial = make_canvas(half as usize, half as usize, bg);
        compose_desktop_at(
            left + half,
            top + half,
            half as u32,
            half as u32,
            &mut partial,
            t0,
            true,
        );
        assert!(count_changed_pixels(&partial, bg) > 50);

        // Disjoint capture rect leaves buffer untouched.
        let mut disjoint = make_canvas(32, 32, bg);
        compose_desktop_at(left + size + 10, top, 32, 32, &mut disjoint, t0, true);
        assert_eq!(count_changed_pixels(&disjoint, bg), 0);

        // Zero-dimension, undersized, and overflow-sized buffers are safe no-ops.
        let mut tiny = [0xAAu8; 8];
        compose_desktop_at(left, top, 0, 16, &mut tiny, t0, true);
        compose_desktop_at(left, top, 16, 0, &mut tiny, t0, true);
        compose_desktop_at(left, top, 16, 16, &mut tiny, t0, true);
        compose_desktop_at(left, top, u32::MAX, u32::MAX, &mut tiny, t0, true);
        assert_eq!(tiny, [0xAAu8; 8]);

        // Extreme off-monitor coordinates do not overflow or panic.
        unsafe {
            let _dpi = ThreadDpiGuard::set(-4);
            assert_eq!(
                render_flick_at(
                    0,
                    pack_point(POINT {
                        x: i32::MIN,
                        y: i32::MAX,
                    }),
                    t0,
                    true,
                ),
                S_OK
            );
        }
        let mut edge = make_canvas(16, 16, bg);
        compose_desktop_at(i32::MIN, i32::MAX - 16, 16, 16, &mut edge, t0, true);
    }
}
