//! Display cache: monitors, per-monitor backing scale, title-bar height.
//!
//! Filled on the AppKit main thread (at init and on
//! `applicationDidChangeScreenParameters:`); Win32 threads only read it, so
//! they never call AppKit/CoreGraphics (see the threading rules in
//! [`super`]). Without a main loop (tests, `--no-run`, `PORT_HEADLESS=1` /
//! `AW2_HEADLESS=1`) a single 1920x1080 monitor at scale 1.0 (96 DPI) is
//! reported.

use crate::user32::{POINT, RECT};
use std::sync::RwLock;

/// A display mode reported by CoreGraphics or synthesized as a fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub refresh_num: u32,
    pub refresh_den: u32,
}

impl DisplayMode {
    pub fn refresh_hz_f64(&self) -> f64 {
        if self.refresh_den == 0 {
            self.refresh_num.max(1) as f64
        } else {
            self.refresh_num as f64 / self.refresh_den as f64
        }
    }

    pub fn refresh_hz_rounded(&self) -> u32 {
        self.refresh_hz_f64().round().max(1.0) as u32
    }
}

/// Convert a floating-point refresh rate (Hz) from CoreGraphics into an exact
/// DXGI rational `(numerator, denominator)`.
///
/// Recognizes integer rates (`60.0 -> 60/1`, `144.0 -> 144/1`, `175.0 -> 175/1`)
/// and NTSC `N * 1000 / 1001` rates (`59.94 -> 60000/1001`, `119.88 -> 120000/1001`,
/// `23.976 -> 24000/1001`), falling back to millihertz `(round(hz * 1000), 1000)`.
pub fn refresh_rate_to_rational(hz: f64) -> (u32, u32) {
    if !hz.is_finite() || hz <= 0.0 {
        return (60, 1);
    }
    let nearest_int = hz.round();
    if nearest_int >= 1.0 && (hz - nearest_int).abs() < 0.015 {
        return (nearest_int as u32, 1);
    }
    let ntsc_base = (hz * 1001.0 / 1000.0).round();
    if ntsc_base >= 24.0 && ((ntsc_base * 1000.0 / 1001.0) - hz).abs() < 0.015 {
        return ((ntsc_base as u32).saturating_mul(1000), 1001);
    }
    let milli = (hz * 1000.0).round().max(1000.0) as u32;
    (milli, 1000)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    /// CGDirectDisplayID (stable key for HMONITOR).
    pub id: u32,
    pub primary: bool,
    /// Monitor rect in Win32 pixels (primary top-left = 0,0; y down).
    pub rect: RECT,
    /// Work area (minus menu bar and Dock), Win32 pixels.
    pub work: RECT,
    /// Per-monitor backing scale factor (e.g. 2.0 on Retina, 1.0 on 1x external).
    pub scale_factor: f64,
    /// Monitor frame in Cocoa global points `(x, y_bottom, width, height)`.
    pub cocoa_frame: (f64, f64, f64, f64),
    /// Rounded active refresh rate in Hz (for Win32 `DEVMODE` / VBlank fallback).
    pub refresh_hz: u32,
    /// Exact active refresh rate numerator (DXGI / CCD rational).
    pub refresh_num: u32,
    /// Exact active refresh rate denominator (DXGI / CCD rational).
    pub refresh_den: u32,
    /// Native display modes queried from CoreGraphics (empty in headless/synthetic tests).
    pub native_modes: Vec<DisplayMode>,
    pub name: String,
}

impl Monitor {
    /// Effective DPI for this monitor (`(scale_factor * 96.0).round()`),
    /// honoring an explicit `PORT_DPI` / `AW2_DPI` override if configured.
    pub fn dpi(&self) -> u32 {
        if let Some(override_dpi) = env_dpi_override() {
            return override_dpi;
        }
        (self.scale_factor.max(0.5) * 96.0).round().max(48.0) as u32
    }

    /// Exact active refresh rate rational `(numerator, denominator)`.
    pub fn refresh_rational(&self) -> (u32, u32) {
        if self.refresh_num > 0 && self.refresh_den > 0 {
            (self.refresh_num, self.refresh_den)
        } else {
            (self.refresh_hz.max(1), 1)
        }
    }

    /// Full sorted, deduplicated display mode list for DXGI `GetDisplayModeList`
    /// and Win32 `EnumDisplaySettings`.
    pub fn effective_modes(&self, single_surface: bool) -> Vec<DisplayMode> {
        let nw = self.rect.width().max(1) as u32;
        let nh = self.rect.height().max(1) as u32;
        build_display_modes(
            nw,
            nh,
            self.scale_factor,
            self.refresh_rational(),
            &self.native_modes,
            single_surface,
        )
    }
}

fn push_unique_mode(out: &mut Vec<DisplayMode>, mode: DisplayMode) {
    if mode.width == 0 || mode.height == 0 || mode.refresh_num == 0 || mode.refresh_den == 0 {
        return;
    }
    let hz = mode.refresh_hz_f64();
    if out.iter().any(|m| {
        m.width == mode.width && m.height == mode.height && (m.refresh_hz_f64() - hz).abs() < 0.05
    }) {
        return;
    }
    out.push(mode);
}

/// Build the full, sorted, deduplicated display mode list for a monitor.
///
/// - In `single_surface` mode (iOS or `PORT_LOCK_DISPLAY_MODE=1`), locks strictly
///   to `(native_w, native_h)` at `[60 Hz, active_refresh]` so all window modes
///   lock to the exact host surface resolution.
/// - On desktop macOS, preserves every usable CoreGraphics mode up to
///   `(native_w, native_h)` with its exact refresh rate, ensures the active
///   native mode is present, and supplements standard resolutions that fit within
///   `(native_w, native_h)` (including 21:9 ultrawide sizes when native aspect >= 2.0,
///   32:9 super-ultrawide sizes when native aspect >= 3.0, and 1x HiDPI logical
///   size when `scale_factor > 1.0`) using ONLY the display's real refresh rates.
pub fn build_display_modes(
    native_w: u32,
    native_h: u32,
    scale_factor: f64,
    active_refresh: (u32, u32),
    native_modes: &[DisplayMode],
    single_surface: bool,
) -> Vec<DisplayMode> {
    let nw = native_w.max(1);
    let nh = native_h.max(1);
    let active_num = active_refresh.0.max(1);
    let active_den = active_refresh.1.max(1);
    let active_mode = DisplayMode {
        width: nw,
        height: nh,
        refresh_num: active_num,
        refresh_den: active_den,
    };

    if single_surface {
        let mut out = Vec::with_capacity(2);
        push_unique_mode(&mut out, DisplayMode { width: nw, height: nh, refresh_num: 60, refresh_den: 1 });
        push_unique_mode(&mut out, active_mode);
        out.sort_by(|a, b| a.refresh_hz_f64().total_cmp(&b.refresh_hz_f64()));
        return out;
    }

    let mut out = Vec::with_capacity(native_modes.len().max(16));
    // 1. Preserve all real CoreGraphics modes that fit within the current desktop size.
    for &m in native_modes {
        let is_native = m.width == nw && m.height == nh;
        if is_native || (m.width >= 640 && m.height >= 480 && m.width <= nw && m.height <= nh) {
            push_unique_mode(&mut out, m);
        }
    }
    // 2. Ensure the active native mode is always present.
    push_unique_mode(&mut out, active_mode);

    // 3. When CoreGraphics supplied real hardware modes, return ONLY those
    //    real modes (plus the active mode above) — never fabricate unlisted
    //    resolutions or refresh rates. Only fall back to standard fitting
    //    resolutions (at the monitor's exact active refresh rate) when
    //    `native_modes` is empty (headless / synthetic test displays).
    if native_modes.is_empty() {
        let mut fallback_sizes: Vec<(u32, u32)> = vec![
            (1280, 720),
            (1600, 900),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
            (1280, 800),
            (1440, 900),
            (1680, 1050),
            (1920, 1200),
            (2560, 1600),
        ];
        let aspect = nw as f64 / nh as f64;
        if aspect >= 2.0 {
            fallback_sizes.extend_from_slice(&[
                (2560, 1080),
                (3440, 1440),
                (3840, 1600),
                (3840, 1620),
                (5120, 2160),
            ]);
        }
        if aspect >= 3.0 {
            fallback_sizes.extend_from_slice(&[(3840, 1080), (5120, 1440), (7680, 2160)]);
        }
        if scale_factor.is_finite() && scale_factor > 1.05 {
            let lw = (nw as f64 / scale_factor).round() as u32;
            let lh = (nh as f64 / scale_factor).round() as u32;
            if lw >= 640 && lh >= 480 && lw <= nw && lh <= nh {
                fallback_sizes.push((lw, lh));
            }
        }
        fallback_sizes.push((nw, nh));

        for (w, h) in fallback_sizes {
            if w <= nw && h <= nh {
                push_unique_mode(
                    &mut out,
                    DisplayMode { width: w, height: h, refresh_num: active_num, refresh_den: active_den },
                );
            }
        }
    }

    out.sort_by(|a, b| {
        (a.width, a.height)
            .cmp(&(b.width, b.height))
            .then_with(|| a.refresh_hz_f64().total_cmp(&b.refresh_hz_f64()))
    });
    out
}

fn env_dpi_override() -> Option<u32> {
    std::env::var("PORT_DPI")
        .or_else(|_| std::env::var("AW2_DPI"))
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&d| d >= 48)
}

/// Raw per-screen inputs (Cocoa points + backing scale) used to build a
/// [`Displays`] snapshot. Kept pure so mixed-DPI layouts can be unit-tested
/// deterministically without AppKit.
#[derive(Clone, Debug)]
pub struct ScreenDesc {
    pub id: u32,
    /// Cocoa global frame `(x, y_bottom, width, height)` in points.
    pub frame_pt: (f64, f64, f64, f64),
    /// Cocoa visible frame `(x, y_bottom, width, height)` in points.
    pub visible_pt: (f64, f64, f64, f64),
    /// Physical backing scale factor (`NSScreen.backingScaleFactor`).
    pub backing_scale: f64,
    pub refresh_hz: u32,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Displays {
    /// Physical primary display dimensions from CoreGraphics, when available.
    pub primary_mm: Option<(i32, i32)>,
    pub monitors: Vec<Monitor>,
    /// Primary display backing scale (Win32 pixels per point on primary, or 1.0).
    pub scale: f64,
    /// Primary display height in points (Cocoa <-> top-left y flip).
    pub primary_h_pt: f64,
    /// Title-bar height of a standard titled NSWindow, points.
    pub titlebar_pt: f64,
}

impl Displays {
    fn headless() -> Displays {
        let r = RECT::new(0, 0, 1920, 1080);
        Displays {
            primary_mm: None,
            monitors: vec![Monitor {
                id: 1,
                primary: true,
                rect: r,
                work: r,
                scale_factor: 1.0,
                cocoa_frame: (0.0, 0.0, 1920.0, 1080.0),
                refresh_hz: 60,
                refresh_num: 60,
                refresh_den: 1,
                native_modes: Vec::new(),
                name: "Headless".into(),
            }],
            scale: 1.0,
            primary_h_pt: 1080.0,
            titlebar_pt: 28.0,
        }
    }
}

/// Optional per-screen CoreGraphics mode list and exact rational refresh rate
/// paired 1:1 with `ScreenDesc` in [`build_displays_with_modes`].
#[derive(Clone, Debug, Default)]
pub struct ScreenModes {
    pub refresh_rational: Option<(u32, u32)>,
    pub native_modes: Vec<DisplayMode>,
}

/// Build a [`Displays`] configuration from Cocoa screen descriptors, giving
/// each monitor its own `scale_factor` and exact native pixel dimensions while
/// keeping adjacent mixed-DPI monitors flush without gaps or overlaps.
pub fn build_displays(screens: &[ScreenDesc], titlebar_pt: f64, retina: bool) -> Displays {
    build_displays_with_modes(screens, &[], titlebar_pt, retina)
}

/// Like [`build_displays`], also attaching per-screen CoreGraphics native
/// modes and exact rational refresh rates when available.
pub fn build_displays_with_modes(
    screens: &[ScreenDesc],
    screen_modes: &[ScreenModes],
    titlebar_pt: f64,
    retina: bool,
) -> Displays {
    if screens.is_empty() {
        return Displays::headless();
    }
    let p0 = &screens[0];
    let (_px0, _py0, primary_w_pt, primary_h_pt) = p0.frame_pt;
    let primary_scale = if retina { p0.backing_scale.max(1.0) } else { 1.0 };
    let primary_w_px = (primary_w_pt * primary_scale).round() as i32;
    let primary_h_px = (primary_h_pt * primary_scale).round() as i32;

    let mut monitors = Vec::with_capacity(screens.len());
    for (i, s) in screens.iter().enumerate() {
        let scale_i = if retina { s.backing_scale.max(1.0) } else { 1.0 };
        let (fx, fy, fw, fh) = s.frame_pt;
        let (vx, vy, vw, vh) = s.visible_pt;
        let top_pt = primary_h_pt - (fy + fh);
        let vis_top_pt = primary_h_pt - (vy + vh);

        let w_px = (fw * scale_i).round() as i32;
        let h_px = (fh * scale_i).round() as i32;

        let (left, top) = if i == 0 {
            (0, 0)
        } else {
            let left = if fx >= primary_w_pt {
                primary_w_px + ((fx - primary_w_pt) * scale_i).round() as i32
            } else if fx + fw <= 0.0 {
                ((fx + fw) * scale_i).round() as i32 - w_px
            } else {
                (fx * primary_scale).round() as i32
            };
            let top = if top_pt >= primary_h_pt {
                primary_h_px + ((top_pt - primary_h_pt) * scale_i).round() as i32
            } else if top_pt + fh <= 0.0 {
                ((top_pt + fh) * scale_i).round() as i32 - h_px
            } else {
                (top_pt * primary_scale).round() as i32
            };
            (left, top)
        };

        let rect = RECT::new(left, top, left + w_px, top + h_px);
        let work_left = left + ((vx - fx) * scale_i).round() as i32;
        let work_top = top + ((vis_top_pt - top_pt) * scale_i).round() as i32;
        let work = RECT::new(
            work_left,
            work_top,
            work_left + (vw * scale_i).round() as i32,
            work_top + (vh * scale_i).round() as i32,
        );

        let extra = screen_modes.get(i);
        let fallback_hz = if s.refresh_hz == 0 { 60 } else { s.refresh_hz };
        let (refresh_num, refresh_den) = extra
            .and_then(|e| e.refresh_rational)
            .filter(|&(n, d)| n > 0 && d > 0)
            .unwrap_or((fallback_hz, 1));
        let refresh_hz = ((refresh_num as f64 / refresh_den as f64).round().max(1.0)) as u32;
        let native_modes = extra.map(|e| e.native_modes.clone()).unwrap_or_default();

        monitors.push(Monitor {
            id: s.id,
            primary: i == 0,
            rect,
            work,
            scale_factor: scale_i,
            cocoa_frame: s.frame_pt,
            refresh_hz,
            refresh_num,
            refresh_den,
            native_modes,
            name: s.name.clone(),
        });
    }

    Displays {
        primary_mm: None,
        monitors,
        scale: primary_scale,
        primary_h_pt,
        titlebar_pt: if titlebar_pt >= 0.0 { titlebar_pt } else { 28.0 },
    }
}

static CACHE: RwLock<Option<Displays>> = RwLock::new(None);

/// Snapshot of the display configuration.
pub fn get() -> Displays {
    if let Some(d) = CACHE.read().unwrap().as_ref() {
        return d.clone();
    }
    Displays::headless()
}

/// Primary monitor's backing scale factor.
pub fn scale() -> f64 {
    CACHE.read().unwrap().as_ref().map(|d| d.scale).unwrap_or(1.0)
}

pub fn monitors() -> Vec<Monitor> {
    get().monitors
}

pub fn titlebar_height_pt() -> f64 {
    CACHE.read().unwrap().as_ref().map(|d| d.titlebar_pt).unwrap_or(28.0)
}

pub fn primary_height_pt() -> f64 {
    CACHE.read().unwrap().as_ref().map(|d| d.primary_h_pt).unwrap_or(1080.0)
}

/// Retina policy switch: `PORT_RETINA=0` / `AW2_RETINA=0` makes one Win32 pixel one point.
pub(crate) fn retina_enabled() -> bool {
    let val = std::env::var("PORT_RETINA").or_else(|_| std::env::var("AW2_RETINA"));
    !matches!(val.as_deref(), Ok("0") | Ok("false") | Ok("off"))
}

/// Default maximum long-edge resolution in pixels for embedded iOS displays.
///
/// On 3x Retina iPhones (e.g. `2868x1320` = 3.79 Mpx), capping the logical Win32
/// display resolution to 1600 px on the long edge (`1600x736` = 1.18 Mpx, preserving
/// exact native aspect ratio) cuts G-buffer/RT/TAA/upscaler unified-memory usage by
/// >3x while keeping native full-bleed crispness on a phone screen. Override with
/// `PORT_IOS_MAX_WIDTH` / `PORT_MAX_DISPLAY_WIDTH` (set `0` for uncapped native) or
/// lock an exact size with `PORT_DISPLAY_RES=WxH`.
pub const DEFAULT_IOS_MAX_LONG_EDGE: u32 = 1600;

fn parse_res_env(name: &str) -> Option<(u32, u32)> {
    let raw = std::env::var(name).ok()?;
    let (w, h) = raw.trim().split_once(['x', 'X'])?;
    let w = w.trim().parse::<u32>().ok()?;
    let h = h.trim().parse::<u32>().ok()?;
    (w >= 320 && h >= 200).then_some((w, h))
}

/// Pure host-surface resolution normalizer (unit-tested on macOS and iOS).
pub fn normalize_host_surface_size_with_config(
    raw_w: u32,
    raw_h: u32,
    raw_scale: f64,
    forced_res: Option<(u32, u32)>,
    max_long_edge: u32,
) -> (u32, u32, f64) {
    let rw = raw_w.max(1);
    let rh = raw_h.max(1);
    let rs = if raw_scale.is_finite() && raw_scale > 0.0 { raw_scale } else { 1.0 };
    if let Some((fw, fh)) = forced_res {
        let s = (rs * (fw as f64 / rw as f64)).max(0.5);
        return (fw.max(320), fh.max(200), s);
    }
    let long_edge = rw.max(rh);
    if max_long_edge >= 320 && long_edge > max_long_edge {
        let ratio = max_long_edge as f64 / long_edge as f64;
        let round8 = |v: f64, min_v: u32| -> u32 {
            let r = ((v / 8.0).round() as u32).saturating_mul(8);
            r.max(min_v)
        };
        let w = if rw >= rh { max_long_edge & !7 } else { round8(rw as f64 * ratio, 200) };
        let h = if rh > rw { max_long_edge & !7 } else { round8(rh as f64 * ratio, 200) };
        let s = (rs * (w as f64 / rw as f64)).max(0.5);
        return (w.max(320), h.max(200), s);
    }
    (rw, rh, rs)
}

/// Normalize a raw physical host surface `(raw_w, raw_h, raw_scale)` into the logical
/// Win32 display resolution, honoring `PORT_DISPLAY_RES=WxH` and `PORT_IOS_MAX_WIDTH` /
/// `PORT_MAX_DISPLAY_WIDTH` (defaulting to [`DEFAULT_IOS_MAX_LONG_EDGE`] on iOS).
pub fn normalize_host_surface_size(raw_w: u32, raw_h: u32, raw_scale: f64) -> (u32, u32, f64) {
    let forced = parse_res_env("PORT_DISPLAY_RES");
    let default_cap = if cfg!(target_os = "ios") { DEFAULT_IOS_MAX_LONG_EDGE } else { 0 };
    let cap = std::env::var("PORT_IOS_MAX_WIDTH")
        .or_else(|_| std::env::var("PORT_MAX_DISPLAY_WIDTH"))
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(default_cap);
    normalize_host_surface_size_with_config(raw_w, raw_h, raw_scale, forced, cap)
}

/// Update the cached primary display from an embedded host surface (iOS `UIView`
/// / `CAMetalLayer`, or tests). Safe to call from any thread.
pub fn update_from_host_surface(width_px: u32, height_px: u32, scale: f64, refresh_hz: u32) {
    let w_px = width_px.max(1);
    let h_px = height_px.max(1);
    let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let w_pt = w_px as f64 / s;
    let h_pt = h_px as f64 / s;
    let desc = ScreenDesc {
        id: 1,
        frame_pt: (0.0, 0.0, w_pt, h_pt),
        visible_pt: (0.0, 0.0, w_pt, h_pt),
        backing_scale: s,
        refresh_hz: if refresh_hz == 0 { 60 } else { refresh_hz },
        name: if cfg!(target_os = "ios") { "iOS Main Screen".into() } else { "Host Surface".into() },
    };
    let d = build_displays(&[desc], 0.0, retina_enabled());
    *CACHE.write().unwrap() = Some(d);
}

/// Re-read `UIScreen.mainScreen` on iOS. Main thread only.
#[cfg(target_os = "ios")]
pub(super) fn refresh_ios() {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_core_foundation::CGRect;

    unsafe {
        let Some(cls) = AnyClass::get(c"UIScreen") else {
            return;
        };
        let screen: *mut AnyObject = msg_send![cls, mainScreen];
        if screen.is_null() {
            return;
        }
        let native_bounds: CGRect = msg_send![screen, nativeBounds];
        let native_scale: f64 = msg_send![screen, nativeScale];
        let fps: isize = msg_send![screen, maximumFramesPerSecond];
        let raw_w = native_bounds.size.width.round().max(1.0) as u32;
        let raw_h = native_bounds.size.height.round().max(1.0) as u32;
        // Landscape-normalize when UIScreen.nativeBounds reports portrait before view attach.
        let (land_w, land_h) = if raw_h > raw_w { (raw_h, raw_w) } else { (raw_w, raw_h) };
        let raw_scale = if native_scale.is_finite() && native_scale > 0.0 { native_scale } else { 1.0 };
        let (w_px, h_px, scale) = normalize_host_surface_size(land_w, land_h, raw_scale);
        let hz = if fps > 0 { fps as u32 } else { 60 };
        update_from_host_surface(w_px, h_px, scale, hz);
        log::info!("displays(ios): raw {land_w}x{land_h}@{raw_scale:.2} -> logical {w_px}x{h_px}@{scale:.2}, {hz} Hz");
    }
}

/// Query CoreGraphics for a display's active refresh rate and full list of
/// real native modes. Main thread only (called from [`refresh`]).
#[cfg(target_os = "macos")]
fn query_cg_screen_modes(
    display_id: u32,
    retina: bool,
    fallback_hz: u32,
    env_hz: Option<u32>,
) -> ScreenModes {
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGDisplayCopyDisplayMode(display: u32) -> *mut c_void;
        fn CGDisplayCopyAllDisplayModes(display: u32, options: *const c_void) -> *mut c_void;
        fn CGDisplayModeGetWidth(mode: *const c_void) -> usize;
        fn CGDisplayModeGetHeight(mode: *const c_void) -> usize;
        fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
        fn CGDisplayModeGetPixelHeight(mode: *const c_void) -> usize;
        fn CGDisplayModeGetRefreshRate(mode: *const c_void) -> f64;
        fn CGDisplayModeIsUsableForDesktopGUI(mode: *const c_void) -> bool;
        fn CGDisplayModeRelease(mode: *mut c_void);
        static kCGDisplayShowDuplicateLowResolutionModes: *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const u8,
            value_callbacks: *const u8,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
    }

    let active_hz_cg = unsafe {
        let cur = CGDisplayCopyDisplayMode(display_id);
        if cur.is_null() {
            0.0
        } else {
            let r = CGDisplayModeGetRefreshRate(cur);
            CGDisplayModeRelease(cur);
            r
        }
    };
    let active_rational = if let Some(hz) = env_hz {
        (hz.max(1), 1)
    } else if active_hz_cg.is_finite() && active_hz_cg > 0.0 {
        refresh_rate_to_rational(active_hz_cg)
    } else if fallback_hz > 0 {
        (fallback_hz, 1)
    } else {
        (60, 1)
    };

    let mut usable_modes = Vec::new();
    let mut all_modes = Vec::new();
    unsafe {
        let key = kCGDisplayShowDuplicateLowResolutionModes;
        let val = kCFBooleanTrue;
        let opts = if !key.is_null() && !val.is_null() {
            CFDictionaryCreate(
                std::ptr::null(),
                &key,
                &val,
                1,
                std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
                std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
            )
        } else {
            std::ptr::null()
        };
        let arr = CGDisplayCopyAllDisplayModes(display_id, opts);
        if !opts.is_null() {
            CFRelease(opts);
        }
        if !arr.is_null() {
            let count = CFArrayGetCount(arr);
            for idx in 0..count {
                let m = CFArrayGetValueAtIndex(arr, idx);
                if m.is_null() {
                    continue;
                }
                let (w, h) = if retina {
                    (CGDisplayModeGetPixelWidth(m), CGDisplayModeGetPixelHeight(m))
                } else {
                    (CGDisplayModeGetWidth(m), CGDisplayModeGetHeight(m))
                };
                if w == 0 || h == 0 || w > u32::MAX as usize || h > u32::MAX as usize {
                    continue;
                }
                let rate = CGDisplayModeGetRefreshRate(m);
                let (rnum, rden) = if let Some(hz) = env_hz {
                    (hz.max(1), 1)
                } else if rate.is_finite() && rate > 0.0 {
                    refresh_rate_to_rational(rate)
                } else {
                    active_rational
                };
                let dm = DisplayMode {
                    width: w as u32,
                    height: h as u32,
                    refresh_num: rnum,
                    refresh_den: rden,
                };
                if CGDisplayModeIsUsableForDesktopGUI(m) {
                    usable_modes.push(dm);
                }
                all_modes.push(dm);
            }
            CFRelease(arr);
        }
    }

    let native_modes = if !usable_modes.is_empty() { usable_modes } else { all_modes };
    ScreenModes {
        refresh_rational: Some(active_rational),
        native_modes,
    }
}

/// True when the physical display topology, bounds, DPI scale, refresh rate, or
/// native mode list changed — ignoring `work` area changes caused solely by
/// menu bar / Dock auto-hide animations when entering or leaving fullscreen.
pub fn display_topology_changed(old: &[Monitor], new: &[Monitor]) -> bool {
    if old.len() != new.len() {
        return true;
    }
    old.iter().zip(new.iter()).any(|(a, b)| {
        a.id != b.id
            || a.primary != b.primary
            || a.rect != b.rect
            || a.scale_factor.to_bits() != b.scale_factor.to_bits()
            || a.refresh_num != b.refresh_num
            || a.refresh_den != b.refresh_den
            || a.native_modes != b.native_modes
    })
}

/// Re-read NSScreen and CoreGraphics modes. Returns `true` when the display
/// topology, resolution, DPI scale, or mode set changed (ignoring pure
/// work-area shifts from menu bar / Dock auto-hide). Main thread only.
#[cfg(target_os = "macos")]
pub(super) fn refresh(mtm: objc2_foundation::MainThreadMarker) -> bool {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSScreen, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    let screens = NSScreen::screens(mtm);
    let n = screens.count();
    if n == 0 {
        log::warn!("display: NSScreen reports no screens; using headless defaults");
        return false;
    }

    let env_hz = std::env::var("PORT_REFRESH_HZ")
        .or_else(|_| std::env::var("AW2_REFRESH_HZ"))
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&hz| hz > 0);
    let retina = retina_enabled();

    let mut descs = Vec::with_capacity(n);
    let mut screen_modes = Vec::with_capacity(n);
    for i in 0..n {
        let s = screens.objectAtIndex(i);
        let id: u32 = unsafe {
            let desc: Option<Retained<AnyObject>> = msg_send![&*s, deviceDescription];
            let key = NSString::from_str("NSScreenNumber");
            let num: Option<Retained<AnyObject>> = match desc {
                Some(d) => msg_send![&*d, objectForKey: &*key],
                None => None,
            };
            match num {
                Some(v) => msg_send![&*v, unsignedIntValue],
                None => i as u32 + 1,
            }
        };
        let f = s.frame();
        let v = s.visibleFrame();
        let nss_hz = s.maximumFramesPerSecond().max(0) as u32;
        let cg = query_cg_screen_modes(id, retina, nss_hz, env_hz);
        let hz = cg
            .refresh_rational
            .map(|(num, den)| ((num as f64 / den.max(1) as f64).round().max(1.0)) as u32)
            .unwrap_or_else(|| env_hz.unwrap_or(nss_hz));
        descs.push(ScreenDesc {
            id,
            frame_pt: (f.origin.x, f.origin.y, f.size.width, f.size.height),
            visible_pt: (v.origin.x, v.origin.y, v.size.width, v.size.height),
            backing_scale: s.backingScaleFactor().max(1.0),
            refresh_hz: hz,
            name: s.localizedName().to_string(),
        });
        screen_modes.push(cg);
    }
    let probe = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0));
    let framed = NSWindow::frameRectForContentRect_styleMask(probe, NSWindowStyleMask::Titled, mtm);
    let titlebar_pt = (framed.size.height - probe.size.height).max(0.0);
    let mut d = build_displays_with_modes(&descs, &screen_modes, titlebar_pt, retina);
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" { fn CGDisplayScreenSize(display: u32) -> objc2_core_foundation::CGSize; }
    let mm = unsafe { CGDisplayScreenSize(descs[0].id) };
    if mm.width > 0.0 && mm.height > 0.0 {
        d.primary_mm = Some((mm.width.round() as i32, mm.height.round() as i32));
    }
    let (topology_changed, work_changed) = CACHE
        .read()
        .unwrap()
        .as_ref()
        .map(|o| {
            let topo = display_topology_changed(&o.monitors, &d.monitors) || o.scale.to_bits() != d.scale.to_bits();
            let work = !topo && o.monitors != d.monitors;
            (topo, work)
        })
        .unwrap_or((true, false));
    if topology_changed {
        log::info!("displays: primary scale {} titlebar {}pt", d.scale, d.titlebar_pt);
        for m in &d.monitors {
            let eff = m.effective_modes(super::single_surface_mode());
            log::info!(
                "  display {} {:?}{}: scale={} ({} DPI) rect ({},{})-({},{}) work ({},{})-({},{}) {}/{} Hz ({} CG modes, {} DXGI modes)",
                m.id,
                m.name,
                if m.primary { " [primary]" } else { "" },
                m.scale_factor,
                m.dpi(),
                m.rect.left,
                m.rect.top,
                m.rect.right,
                m.rect.bottom,
                m.work.left,
                m.work.top,
                m.work.right,
                m.work.bottom,
                m.refresh_num,
                m.refresh_den,
                m.native_modes.len(),
                eff.len(),
            );
        }
    } else if work_changed {
        log::debug!("displays: work area updated (menu bar / Dock visibility changed)");
    }
    *CACHE.write().unwrap() = Some(d);
    topology_changed
}

fn rect_overlap_area(a: &RECT, b: &RECT) -> i64 {
    a.intersect(b).map(|r| r.width() as i64 * r.height() as i64).unwrap_or(0)
}

fn dist2_px(r: &RECT, x: i32, y: i32) -> i64 {
    let dx = (x - x.clamp(r.left, (r.right - 1).max(r.left))) as i64;
    let dy = (y - y.clamp(r.top, (r.bottom - 1).max(r.top))) as i64;
    dx * dx + dy * dy
}

fn dist2_cocoa(f: (f64, f64, f64, f64), cx: f64, cy: f64) -> f64 {
    let (fx, fy, fw, fh) = f;
    let dx = cx - cx.clamp(fx, fx + fw);
    let dy = cy - cy.clamp(fy, fy + fh);
    dx * dx + dy * dy
}

fn monitor_for_px_rect_in(ms: &[Monitor], r: &RECT) -> Monitor {
    if let Some(m) = ms.iter().filter(|m| rect_overlap_area(&m.rect, r) > 0).max_by_key(|m| rect_overlap_area(&m.rect, r)) {
        return m.clone();
    }
    let cx = r.left + r.width() / 2;
    let cy = r.top + r.height() / 2;
    ms.iter().min_by_key(|m| dist2_px(&m.rect, cx, cy)).cloned().unwrap_or_else(|| ms[0].clone())
}

fn monitor_for_px_point_in(ms: &[Monitor], p: POINT) -> Monitor {
    if let Some(m) = ms.iter().find(|m| m.rect.contains(p.x, p.y)) {
        return m.clone();
    }
    ms.iter().min_by_key(|m| dist2_px(&m.rect, p.x, p.y)).cloned().unwrap_or_else(|| ms[0].clone())
}

fn monitor_for_cocoa_point_in(ms: &[Monitor], cx: f64, cy: f64) -> Monitor {
    if let Some(m) = ms.iter().find(|m| {
        let (fx, fy, fw, fh) = m.cocoa_frame;
        cx >= fx && cx < fx + fw && cy >= fy && cy <= fy + fh
    }) {
        return m.clone();
    }
    ms.iter()
        .min_by(|a, b| {
            dist2_cocoa(a.cocoa_frame, cx, cy)
                .partial_cmp(&dist2_cocoa(b.cocoa_frame, cx, cy))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .cloned()
        .unwrap_or_else(|| ms[0].clone())
}

/// Backing scale factor of the monitor that owns Win32 pixel rect `r`.
pub fn scale_for_rect(r: &RECT) -> f64 {
    let d = get();
    monitor_for_px_rect_in(&d.monitors, r).scale_factor
}

/// Backing scale factor of the monitor containing Cocoa global point `(cx, cy)`.
pub fn scale_for_cocoa_point(cx: f64, cy: f64) -> f64 {
    let d = get();
    monitor_for_cocoa_point_in(&d.monitors, cx, cy).scale_factor
}

/// Win32 pixel rect (top-left origin) -> Cocoa global rect (points), using
/// the target monitor's own scale factor.
pub fn px_to_cocoa(r: &RECT) -> (f64, f64, f64, f64) {
    let d = get();
    let m = monitor_for_px_rect_in(&d.monitors, r);
    let (mx, my, _mw, mh) = m.cocoa_frame;
    let s = m.scale_factor;
    let x = mx + (r.left - m.rect.left) as f64 / s;
    let w = r.width() as f64 / s;
    let hh = r.height() as f64 / s;
    let top_cocoa = (my + mh) - (r.top - m.rect.top) as f64 / s;
    let y = top_cocoa - hh;
    (x, y, w, hh)
}

/// Cocoa global rect (points) -> Win32 pixel rect, using the screen's own scale factor.
pub fn cocoa_to_px(x: f64, y: f64, w: f64, h: f64) -> RECT {
    let d = get();
    let m = monitor_for_cocoa_point_in(&d.monitors, x + w * 0.5, y + h * 0.5);
    let (mx, my, _mw, mh) = m.cocoa_frame;
    let s = m.scale_factor;
    let left = m.rect.left + ((x - mx) * s).round() as i32;
    let top = m.rect.top + (((my + mh) - (y + h)) * s).round() as i32;
    let right = left + (w * s).round() as i32;
    let bottom = top + (h * s).round() as i32;
    RECT::new(left, top, right, bottom)
}

/// Cocoa global point -> Win32 screen pixel, using the containing monitor's scale factor.
pub fn cocoa_point_to_px(x: f64, y: f64) -> POINT {
    let d = get();
    let m = monitor_for_cocoa_point_in(&d.monitors, x, y);
    let (mx, my, _mw, mh) = m.cocoa_frame;
    let s = m.scale_factor;
    POINT {
        x: m.rect.left + ((x - mx) * s).floor() as i32,
        y: m.rect.top + (((my + mh) - y) * s).floor() as i32,
    }
}

/// Win32 screen pixel -> CoreGraphics global point (top-left origin, points)
/// for `CGWarpMouseCursorPosition`, using the containing monitor's scale factor.
pub fn px_point_to_cg(p: POINT) -> (f64, f64) {
    let d = get();
    let m = monitor_for_px_point_in(&d.monitors, p);
    let (mx, my, _mw, mh) = m.cocoa_frame;
    let m_top_pt = d.primary_h_pt - (my + mh);
    let cx = mx + (p.x - m.rect.left) as f64 / m.scale_factor;
    let cy = m_top_pt + (p.y - m.rect.top) as f64 / m.scale_factor;
    (cx, cy)
}

#[cfg(test)]
pub(crate) fn with_test_displays<R>(d: Displays, f: impl FnOnce() -> R) -> R {
    let prev = CACHE.write().unwrap().replace(d);
    struct Restore(Option<Displays>);
    impl Drop for Restore {
        fn drop(&mut self) {
            *CACHE.write().unwrap() = self.0.take();
        }
    }
    let _r = Restore(prev);
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_defaults_and_flip() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = get();
        assert!(!d.monitors.is_empty());
        if CACHE.read().unwrap().is_none() {
            let r = RECT::new(100, 50, 900, 650);
            let (x, y, w, h) = px_to_cocoa(&r);
            assert_eq!((x, y, w, h), (100.0, 1080.0 - 650.0, 800.0, 600.0));
            assert_eq!(cocoa_to_px(x, y, w, h), r);
        }
    }

    #[test]
    fn mixed_dpi_layout_and_coord_roundtrip() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = build_displays(
            &[
                // Primary: 2x Retina (1512x982 pt -> 3024x1964 px, 192 DPI)
                ScreenDesc {
                    id: 100,
                    frame_pt: (0.0, 0.0, 1512.0, 982.0),
                    visible_pt: (0.0, 0.0, 1512.0, 950.0),
                    backing_scale: 2.0,
                    refresh_hz: 120,
                    name: "Built-in Retina".into(),
                },
                // Secondary: 1x external 1080p to the right (1920x1080 pt -> 1920x1080 px, 96 DPI)
                ScreenDesc {
                    id: 200,
                    frame_pt: (1512.0, -98.0, 1920.0, 1080.0),
                    visible_pt: (1512.0, -98.0, 1920.0, 1055.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "External 1080p".into(),
                },
            ],
            28.0,
            true,
        );
        assert_eq!(d.monitors.len(), 2);
        assert_eq!(d.monitors[0].rect, RECT::new(0, 0, 3024, 1964));
        assert_eq!(d.monitors[0].scale_factor, 2.0);
        assert_eq!(d.monitors[0].dpi(), 192);
        assert_eq!(d.monitors[1].rect, RECT::new(3024, 0, 4944, 1080));
        assert_eq!(d.monitors[1].scale_factor, 1.0);
        assert_eq!(d.monitors[1].dpi(), 96);

        with_test_displays(d, || {
            // Roundtrip a window rect on the 2x Retina monitor.
            let r_retina = RECT::new(200, 100, 1800, 1000);
            let (cx, cy, cw, ch) = px_to_cocoa(&r_retina);
            assert_eq!((cx, cw, ch), (100.0, 800.0, 450.0));
            assert_eq!(cocoa_to_px(cx, cy, cw, ch), r_retina);
            assert_eq!(scale_for_rect(&r_retina), 2.0);

            // Roundtrip a window rect on the 1x external monitor.
            let r_ext = RECT::new(3124, 50, 4124, 650);
            let (ex, ey, ew, eh) = px_to_cocoa(&r_ext);
            assert_eq!((ex, ew, eh), (1612.0, 1000.0, 600.0));
            assert_eq!(cocoa_to_px(ex, ey, ew, eh), r_ext);
            assert_eq!(scale_for_rect(&r_ext), 1.0);

            // Point mapping across both displays.
            let p_ext = POINT { x: 3224, y: 100 };
            let (gx, gy) = px_point_to_cg(p_ext);
            assert_eq!((gx, gy), (1712.0, 100.0));
            assert_eq!(cocoa_point_to_px(1712.0, 982.0 - 100.0), p_ext);
        });
    }

    #[test]
    fn host_surface_updates_display_cache() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let prev = CACHE.read().unwrap().clone();
        update_from_host_surface(2796, 1290, 3.0, 120);
        let d = get();
        assert_eq!(d.monitors.len(), 1);
        assert_eq!(d.monitors[0].rect, RECT::new(0, 0, 2796, 1290));
        assert_eq!(d.monitors[0].refresh_hz, 120);
        assert_eq!(d.titlebar_pt, 0.0);
        *CACHE.write().unwrap() = prev;
    }

    #[test]
    fn normalize_host_surface_caps_retina_and_preserves_aspect() {
        // iPhone 17 Pro Max 2868x1320 @ 3x capped at 1600 -> 1600x736
        let (w, h, s) = normalize_host_surface_size_with_config(2868, 1320, 3.0, None, 1600);
        assert_eq!((w, h), (1600, 736));
        assert!((s - 3.0 * (1600.0 / 2868.0)).abs() < 1e-6);

        // Forced PORT_DISPLAY_RES overrides cap
        let (fw, fh, _) = normalize_host_surface_size_with_config(2868, 1320, 3.0, Some((1280, 720)), 1600);
        assert_eq!((fw, fh), (1280, 720));

        // Uncapped (0) preserves exact physical size
        let (uw, uh, us) = normalize_host_surface_size_with_config(2868, 1320, 3.0, None, 0);
        assert_eq!((uw, uh, us), (2868, 1320, 3.0));
    }

    #[test]
    fn refresh_rate_to_rational_handles_integer_ntsc_and_fractional() {
        assert_eq!(refresh_rate_to_rational(60.0), (60, 1));
        assert_eq!(refresh_rate_to_rational(120.0), (120, 1));
        assert_eq!(refresh_rate_to_rational(143.998), (144, 1));
        assert_eq!(refresh_rate_to_rational(175.0), (175, 1));
        assert_eq!(refresh_rate_to_rational(240.0), (240, 1));
        assert_eq!(refresh_rate_to_rational(59.94), (60_000, 1001));
        assert_eq!(refresh_rate_to_rational(119.88), (120_000, 1001));
        assert_eq!(refresh_rate_to_rational(23.976), (24_000, 1001));
        assert_eq!(refresh_rate_to_rational(174.96), (174_960, 1000));
        assert_eq!(refresh_rate_to_rational(0.0), (60, 1));
        assert_eq!(refresh_rate_to_rational(f64::NAN), (60, 1));
    }

    #[test]
    fn build_display_modes_reports_ultrawide_and_real_refresh_rates_only() {
        // 1. 1920x1080 @ 60 Hz display must NOT fabricate 120/240 Hz or ultrawide modes.
        let m1080 = build_display_modes(1920, 1080, 1.0, (60, 1), &[], false);
        assert!(m1080.iter().any(|m| (m.width, m.height, m.refresh_num, m.refresh_den) == (1920, 1080, 60, 1)));
        assert!(m1080.iter().any(|m| (m.width, m.height) == (1280, 720)));
        assert!(m1080.iter().all(|m| m.refresh_hz_rounded() == 60));
        assert!(!m1080.iter().any(|m| m.width > 1920 || m.height > 1080));

        // 2. 3440x1440 @ 175 Hz ultrawide with real CG modes: must expose ONLY the real
        //    CG modes (filtered to <= native) and NEVER fabricate unlisted sizes or refresh rates.
        let cg_uw = vec![
            DisplayMode { width: 1920, height: 1080, refresh_num: 175, refresh_den: 1 },
            DisplayMode { width: 2560, height: 1080, refresh_num: 175, refresh_den: 1 },
            DisplayMode { width: 3440, height: 1440, refresh_num: 60_000, refresh_den: 1001 },
            DisplayMode { width: 3440, height: 1440, refresh_num: 60, refresh_den: 1 },
            DisplayMode { width: 3440, height: 1440, refresh_num: 120, refresh_den: 1 },
            DisplayMode { width: 3440, height: 1440, refresh_num: 175, refresh_den: 1 },
            DisplayMode { width: 6016, height: 2538, refresh_num: 175, refresh_den: 1 }, // scaled > native -> filtered
        ];
        let muw = build_display_modes(3440, 1440, 1.0, (175, 1), &cg_uw, false);
        assert_eq!(muw.len(), 6, "must not fabricate unlisted modes when real CG modes exist");
        assert!(muw.iter().any(|m| (m.width, m.height, m.refresh_num, m.refresh_den) == (3440, 1440, 175, 1)));
        assert!(muw.iter().any(|m| (m.width, m.height, m.refresh_num, m.refresh_den) == (3440, 1440, 60_000, 1001)));
        assert!(muw.iter().any(|m| (m.width, m.height, m.refresh_num, m.refresh_den) == (2560, 1080, 175, 1)));
        assert!(muw.iter().any(|m| (m.width, m.height, m.refresh_num, m.refresh_den) == (1920, 1080, 175, 1)));
        assert!(!muw.iter().any(|m| (m.width, m.height) == (1600, 900)), "must not fabricate unlisted 1600x900");
        assert!(!muw.iter().any(|m| m.refresh_hz_rounded() == 240), "must not fabricate 240 Hz");
        assert!(!muw.iter().any(|m| m.width > 3440 || m.height > 1440), "must not exceed native display size");

        // 3. 5120x2160 @ 120 Hz 2x Retina 5K2K includes 5120x2160, 3840x1600, 3440x1440, and 1x HiDPI 2560x1080.
        let m5k2k = build_display_modes(5120, 2160, 2.0, (120, 1), &[], false);
        for res in [(5120, 2160), (3840, 1620), (3840, 1600), (3440, 1440), (2560, 1080), (3840, 2160), (1920, 1080)] {
            assert!(m5k2k.iter().any(|m| (m.width, m.height) == res), "missing 5K2K mode {res:?}");
        }
        assert!(!m5k2k.iter().any(|m| (m.width, m.height) == (3840, 1080)), "21:9 panel must not inject 32:9 mode");

        // 4. 5120x1440 @ 240 Hz 32:9 super-ultrawide includes 32:9 and 21:9 modes.
        let m329 = build_display_modes(5120, 1440, 1.0, (240, 1), &[], false);
        for res in [(5120, 1440), (3840, 1080), (3440, 1440), (2560, 1080), (2560, 1440)] {
            assert!(m329.iter().any(|m| (m.width, m.height, m.refresh_num) == (res.0, res.1, 240)));
        }

        // 5. 3840x2160 @ 60 Hz 16:9 4K does NOT inject bogus 21:9 / 32:9 modes.
        let m4k = build_display_modes(3840, 2160, 2.0, (60, 1), &[], false);
        assert!(!m4k.iter().any(|m| (m.width, m.height) == (3840, 1600)));
        assert!(!m4k.iter().any(|m| (m.width, m.height) == (3840, 1080)));
        assert!(m4k.iter().any(|m| (m.width, m.height) == (3840, 2160)));
        assert!(m4k.iter().any(|m| (m.width, m.height) == (1920, 1080)));
    }

    #[test]
    fn display_topology_changed_ignores_work_area_only_shifts() {
        let base = build_displays(
            &[ScreenDesc {
                id: 1,
                frame_pt: (0.0, 0.0, 1920.0, 1080.0),
                visible_pt: (0.0, 75.0, 1920.0, 975.0),
                backing_scale: 1.0,
                refresh_hz: 60,
                name: "Main".into(),
            }],
            32.0,
            true,
        );
        let dock_hidden = build_displays(
            &[ScreenDesc {
                id: 1,
                frame_pt: (0.0, 0.0, 1920.0, 1080.0),
                visible_pt: (0.0, 0.0, 1920.0, 1080.0),
                backing_scale: 1.0,
                refresh_hz: 60,
                name: "Main".into(),
            }],
            32.0,
            true,
        );
        assert_ne!(base.monitors, dock_hidden.monitors);
        assert!(
            !display_topology_changed(&base.monitors, &dock_hidden.monitors),
            "menu bar / Dock auto-hide must not fire spurious WM_DISPLAYCHANGE",
        );

        let res_changed = build_displays(
            &[ScreenDesc {
                id: 1,
                frame_pt: (0.0, 0.0, 3440.0, 1440.0),
                visible_pt: (0.0, 0.0, 3440.0, 1410.0),
                backing_scale: 1.0,
                refresh_hz: 120,
                name: "Main".into(),
            }],
            32.0,
            true,
        );
        assert!(display_topology_changed(&base.monitors, &res_changed.monitors));
    }
}
