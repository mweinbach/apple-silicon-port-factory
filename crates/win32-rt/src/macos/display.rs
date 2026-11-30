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
    pub refresh_hz: u32,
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
                name: "Headless".into(),
            }],
            scale: 1.0,
            primary_h_pt: 1080.0,
            titlebar_pt: 28.0,
        }
    }
}

/// Build a [`Displays`] configuration from Cocoa screen descriptors, giving
/// each monitor its own `scale_factor` and exact native pixel dimensions while
/// keeping adjacent mixed-DPI monitors flush without gaps or overlaps.
pub fn build_displays(screens: &[ScreenDesc], titlebar_pt: f64, retina: bool) -> Displays {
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

        monitors.push(Monitor {
            id: s.id,
            primary: i == 0,
            rect,
            work,
            scale_factor: scale_i,
            cocoa_frame: s.frame_pt,
            refresh_hz: if s.refresh_hz == 0 { 120 } else { s.refresh_hz },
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

/// Re-read NSScreen. Main thread only.
#[cfg(target_os = "macos")]
pub(super) fn refresh(mtm: objc2_foundation::MainThreadMarker) {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSScreen, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    let screens = NSScreen::screens(mtm);
    let n = screens.count();
    if n == 0 {
        log::warn!("display: NSScreen reports no screens; using headless defaults");
        return;
    }

    let env_hz = std::env::var("PORT_REFRESH_HZ")
        .or_else(|_| std::env::var("AW2_REFRESH_HZ"))
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok());

    let mut descs = Vec::with_capacity(n);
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
        let hz = env_hz.unwrap_or_else(|| s.maximumFramesPerSecond().max(0) as u32);
        descs.push(ScreenDesc {
            id,
            frame_pt: (f.origin.x, f.origin.y, f.size.width, f.size.height),
            visible_pt: (v.origin.x, v.origin.y, v.size.width, v.size.height),
            backing_scale: s.backingScaleFactor().max(1.0),
            refresh_hz: hz,
            name: s.localizedName().to_string(),
        });
    }
    let probe = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0));
    let framed = NSWindow::frameRectForContentRect_styleMask(probe, NSWindowStyleMask::Titled, mtm);
    let titlebar_pt = (framed.size.height - probe.size.height).max(0.0);
    let mut d = build_displays(&descs, titlebar_pt, retina_enabled());
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" { fn CGDisplayScreenSize(display: u32) -> objc2_core_foundation::CGSize; }
    let mm = unsafe { CGDisplayScreenSize(descs[0].id) };
    if mm.width > 0.0 && mm.height > 0.0 {
        d.primary_mm = Some((mm.width.round() as i32, mm.height.round() as i32));
    }
    let changed = CACHE
        .read()
        .unwrap()
        .as_ref()
        .map(|o| o.monitors != d.monitors || o.scale != d.scale)
        .unwrap_or(true);
    if changed {
        log::info!("displays: primary scale {} titlebar {}pt", d.scale, d.titlebar_pt);
        for m in &d.monitors {
            log::info!(
                "  display {} {:?}{}: scale={} ({} DPI) rect ({},{})-({},{}) work ({},{})-({},{}) {} Hz",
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
                m.refresh_hz
            );
        }
    }
    *CACHE.write().unwrap() = Some(d);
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

// ---------------------------------------------------------------------------
// Shared client-rect / aspect-fit viewport math (macOS AppKit, iOS UIKit, DXGI)
// ---------------------------------------------------------------------------

/// Aspect-preserving viewport rectangle of a presented swapchain (`src_w x src_h`)
/// inside a host content surface (`surface_w x surface_h`), matching CoreAnimation
/// `CALayerContentsGravity::resizeAspect` and `d3d12-metal`'s `aspect_fit_viewport`.
///
/// All coordinates are in host content backing pixels with top-left origin `(0, 0)`
/// and `+y` pointing down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContentViewport {
    /// Host content surface width/height in backing pixels.
    pub surface_w: f64,
    pub surface_h: f64,
    /// Presented swapchain backbuffer width/height in pixels (equals surface when none attached).
    pub src_w: f64,
    pub src_h: f64,
    /// Top-left origin of the rendered game image inside the surface (backing pixels).
    pub origin_x: f64,
    pub origin_y: f64,
    /// Rendered game image width/height inside the surface (backing pixels).
    pub width: f64,
    pub height: f64,
    /// Uniform aspect-fit scale factor (`min(surface_w / src_w, surface_h / src_h)`).
    pub scale: f64,
}

/// Result of mapping a content-surface backing pixel through [`ContentViewport`]
/// into Win32 client coordinates (`[0, dst_w) x [0, dst_h)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportHit {
    /// Point landed inside the rendered game image.
    Inside(POINT),
    /// Point landed inside a letterbox/pillarbox black bar; `clamped` is the nearest
    /// edge coordinate in `[0, dst_w) x [0, dst_h)` (for drag/release continuity only).
    BlackBar { clamped: POINT },
}

/// Result of locating a Cocoa window/global point against a window's frame, title bar,
/// Retina backing scale, and [`ContentViewport`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowPointHit {
    /// Point is outside the window's content area (e.g., on the macOS title bar or outside the window).
    OutsideContent,
    /// Point is inside the content area, in a letterbox/pillarbox black bar.
    BlackBar { clamped_client: POINT, clamped_screen: POINT },
    /// Point is inside the rendered game viewport.
    InsideViewport { client: POINT, screen: POINT },
}

/// Pure snapshot of a top-level window's Cocoa and Win32 geometry used by both input
/// coordinate mapping and resize/swapchain viewport calculations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowViewportGeometry {
    /// `NSWindow.frame` `(x, y_bottom, width, height)` in Cocoa global points.
    pub window_frame_pt: (f64, f64, f64, f64),
    /// `window.contentRectForFrameRect(window.frame)` `(x, y_bottom, width, height)` in Cocoa global points.
    pub content_rect_pt: (f64, f64, f64, f64),
    /// Effective backing scale factor (`1.0` non-Retina / `PORT_RETINA=0`, `2.0` on 2x Retina).
    pub scale: f64,
    /// Win32 client origin in Win32 screen pixels.
    pub client_origin_px: POINT,
    /// Win32 client dimensions `(w, h)` reported by `GetClientRect`.
    pub client_size_px: (u32, u32),
    /// Active DXGI/Vulkan swapchain backbuffer dimensions `(w, h)`, if attached.
    pub swapchain_px: Option<(u32, u32)>,
}

impl ContentViewport {
    /// Compute the centered aspect-fit viewport of `swapchain` inside `surface_w x surface_h`.
    ///
    /// Sub-pixel rounding margins (`< 0.5 px`, e.g. integer-rounded `1422x800` displaying
    /// `1920x1080`) snap flush to the surface edges so 1px window borders are never treated
    /// as letterbox/pillarbox bars.
    pub fn fit(surface_w: u32, surface_h: u32, swapchain: Option<(u32, u32)>) -> Option<Self> {
        if surface_w == 0 || surface_h == 0 {
            return None;
        }
        let fw = surface_w as f64;
        let fh = surface_h as f64;
        let (sw, sh) = match swapchain {
            Some((w, h)) if w > 0 && h > 0 => (w as f64, h as f64),
            _ => (fw, fh),
        };
        let scale = (fw / sw).min(fh / sh);
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let mut rw = sw * scale;
        let mut rh = sh * scale;
        let mut ox = (fw - rw) * 0.5;
        let mut oy = (fh - rh) * 0.5;
        if ox < 0.5 {
            ox = 0.0;
            rw = fw;
        }
        if oy < 0.5 {
            oy = 0.0;
            rh = fh;
        }
        Some(Self {
            surface_w: fw,
            surface_h: fh,
            src_w: sw,
            src_h: sh,
            origin_x: ox,
            origin_y: oy,
            width: rw,
            height: rh,
            scale,
        })
    }

    /// True when the viewport has visible pillarbox or letterbox black bars.
    #[inline]
    pub fn has_bars(&self) -> bool {
        self.origin_x > 0.0 || self.origin_y > 0.0
    }

    /// Convert a host content surface pixel `(x_px, y_px)` into normalized `[0, 1]`
    /// viewport coordinates `(u, v)`. Values outside `[0, 1)` lie in black bars or outside.
    #[inline]
    pub fn surface_px_to_normalized(&self, x_px: f64, y_px: f64) -> (f64, f64) {
        ((x_px - self.origin_x) / self.width, (y_px - self.origin_y) / self.height)
    }

    /// Map a host content surface pixel `(x_px, y_px)` into target client coordinates
    /// `[0, dst_w) x [0, dst_h)`, distinguishing clicks inside the game image from
    /// clicks in pillarbox/letterbox black bars.
    pub fn map_surface_px_to_client(&self, x_px: f64, y_px: f64, dst_w: u32, dst_h: u32) -> ViewportHit {
        let dw = dst_w.max(1) as f64;
        let dh = dst_h.max(1) as f64;
        let (u, v) = self.surface_px_to_normalized(x_px, y_px);
        let inside = u >= 0.0 && u < 1.0 && v >= 0.0 && v < 1.0;
        let cx = (u * dw).floor().clamp(0.0, dw - 1.0) as i32;
        let cy = (v * dh).floor().clamp(0.0, dh - 1.0) as i32;
        let pt = POINT { x: cx, y: cy };
        if inside {
            ViewportHit::Inside(pt)
        } else {
            ViewportHit::BlackBar { clamped: pt }
        }
    }

    /// Unclamped mapping of a host content surface pixel `(x_px, y_px)` into target client
    /// coordinates (used while `SetCapture` is held and the pointer drags outside the viewport).
    pub fn map_surface_px_to_client_unclamped(&self, x_px: f64, y_px: f64, dst_w: u32, dst_h: u32) -> POINT {
        let dw = dst_w.max(1) as f64;
        let dh = dst_h.max(1) as f64;
        let (u, v) = self.surface_px_to_normalized(x_px, y_px);
        POINT {
            x: (u * dw).floor() as i32,
            y: (v * dh).floor() as i32,
        }
    }

    /// Clamped floating-point mapping into `(dst_w, dst_h)` (used by UIKit touch input).
    pub fn map_surface_px_clamped_f32(&self, x_px: f32, y_px: f32, dst_w: u32, dst_h: u32) -> (f32, f32) {
        let dw = dst_w.max(1) as f64;
        let dh = dst_h.max(1) as f64;
        let (u, v) = self.surface_px_to_normalized(x_px as f64, y_px as f64);
        let mx = (u * dw).clamp(0.0, (dw - 1.0).max(0.0)) as f32;
        let my = (v * dh).clamp(0.0, (dh - 1.0).max(0.0)) as f32;
        (mx, my)
    }

    /// Inverse mapping: convert a Win32 client pixel `pt` inside `(dst_w, dst_h)` into
    /// the corresponding host content surface pixel `(x_px, y_px)` inside the rendered viewport.
    pub fn map_client_to_surface_px(&self, pt: POINT, dst_w: u32, dst_h: u32) -> (f64, f64) {
        let dw = dst_w.max(1) as f64;
        let dh = dst_h.max(1) as f64;
        let u = ((pt.x as f64 + 0.5) / dw).clamp(0.0, 1.0);
        let v = ((pt.y as f64 + 0.5) / dh).clamp(0.0, 1.0);
        (self.origin_x + u * self.width, self.origin_y + v * self.height)
    }
}

impl WindowViewportGeometry {
    #[inline]
    fn effective_scale(&self) -> f64 {
        if self.scale.is_finite() && self.scale > 0.0 {
            self.scale
        } else {
            1.0
        }
    }

    /// Content surface dimensions in backing pixels (`content_rect_pt.size * scale`).
    #[inline]
    pub fn surface_size_px(&self) -> (u32, u32) {
        let s = self.effective_scale();
        (
            (self.content_rect_pt.2 * s).round().max(0.0) as u32,
            (self.content_rect_pt.3 * s).round().max(0.0) as u32,
        )
    }

    /// Effective Win32 client dimensions `(w, h)` reported to the game (`GetClientRect`).
    #[inline]
    pub fn effective_client_size_px(&self) -> (u32, u32) {
        if self.client_size_px.0 > 0 && self.client_size_px.1 > 0 {
            self.client_size_px
        } else {
            let (sw, sh) = self.surface_size_px();
            (sw.max(1), sh.max(1))
        }
    }

    /// Compute the [`ContentViewport`] for this window's content area and active swapchain.
    pub fn viewport(&self) -> Option<ContentViewport> {
        let (sw, sh) = self.surface_size_px();
        ContentViewport::fit(sw, sh, self.swapchain_px)
    }

    /// True when the window has a macOS title bar above its content rect.
    #[inline]
    fn has_titlebar_above(&self) -> bool {
        let (_fx, fy, _fw, fh) = self.window_frame_pt;
        let (_cx, cy, _cw, ch) = self.content_rect_pt;
        (fy + fh) - (cy + ch) > 0.5
    }

    /// True when Cocoa global point `(sx, sy)` falls inside the window's content rect.
    pub fn contains_cocoa_content_point(&self, sx: f64, sy: f64) -> bool {
        let (cx, cy, cw, ch) = self.content_rect_pt;
        if cw <= 0.0 || ch <= 0.0 {
            return false;
        }
        let inside_x = sx >= cx && sx < cx + cw;
        let inside_y = if self.has_titlebar_above() {
            sy >= cy && sy < cy + ch
        } else {
            sy >= cy && sy <= cy + ch
        };
        inside_x && inside_y
    }

    /// True when Cocoa global point `(sx, sy)` is on the window's non-client frame
    /// (title bar / window chrome), outside its content rect.
    pub fn is_on_nonclient_frame(&self, sx: f64, sy: f64) -> bool {
        let (fx, fy, fw, fh) = self.window_frame_pt;
        let in_frame = sx >= fx && sx <= fx + fw && sy >= fy && sy <= fy + fh;
        in_frame && !self.contains_cocoa_content_point(sx, sy)
    }

    /// Map an `NSEvent.locationInWindow` point `(loc_x, loc_y)` (window-frame points,
    /// bottom-left origin) to Win32 client and screen coordinates.
    pub fn map_cocoa_window_point(&self, loc_x: f64, loc_y: f64) -> WindowPointHit {
        let sx = self.window_frame_pt.0 + loc_x;
        let sy = self.window_frame_pt.1 + loc_y;
        self.map_cocoa_global_point(sx, sy)
    }

    /// Map a Cocoa global point `(sx, sy)` (bottom-left origin, points) against this
    /// window's content rect, Retina backing scale, and [`ContentViewport`].
    pub fn map_cocoa_global_point(&self, sx: f64, sy: f64) -> WindowPointHit {
        if !self.contains_cocoa_content_point(sx, sy) {
            return WindowPointHit::OutsideContent;
        }
        let (cx, cy, _cw, ch) = self.content_rect_pt;
        let s = self.effective_scale();
        let (surface_w, surface_h) = self.surface_size_px();
        let Some(vp) = ContentViewport::fit(surface_w, surface_h, self.swapchain_px) else {
            return WindowPointHit::OutsideContent;
        };
        let raw_x = ((sx - cx) * s).clamp(0.0, (surface_w as f64 - 1e-6).max(0.0));
        let raw_y = ((cy + ch - sy) * s).clamp(0.0, (surface_h as f64 - 1e-6).max(0.0));
        let (dst_w, dst_h) = self.effective_client_size_px();
        let to_screen = |c: POINT| POINT {
            x: self.client_origin_px.x + c.x,
            y: self.client_origin_px.y + c.y,
        };
        match vp.map_surface_px_to_client(raw_x, raw_y, dst_w, dst_h) {
            ViewportHit::Inside(client) => WindowPointHit::InsideViewport {
                client,
                screen: to_screen(client),
            },
            ViewportHit::BlackBar { clamped } => WindowPointHit::BlackBar {
                clamped_client: clamped,
                clamped_screen: to_screen(clamped),
            },
        }
    }

    /// Map any Cocoa global point `(sx, sy)` into this window's client and screen
    /// coordinates without rejecting outside/black-bar points (for `SetCapture` drags).
    pub fn map_cocoa_global_point_unclamped(&self, sx: f64, sy: f64) -> Option<(POINT, POINT)> {
        let (cx, cy, _cw, ch) = self.content_rect_pt;
        let s = self.effective_scale();
        let vp = self.viewport()?;
        let (dst_w, dst_h) = self.effective_client_size_px();
        let raw_x = (sx - cx) * s;
        let raw_y = (cy + ch - sy) * s;
        let client = vp.map_surface_px_to_client_unclamped(raw_x, raw_y, dst_w, dst_h);
        let screen = POINT {
            x: self.client_origin_px.x + client.x,
            y: self.client_origin_px.y + client.y,
        };
        Some((client, screen))
    }

    /// Inverse mapping: convert a Win32 screen point `p` lying inside this window's
    /// Win32 client rect into a CoreGraphics global point `(cg_x, cg_y)` inside the
    /// rendered viewport (so `SetCursorPos`/`ClipCursor` warps land inside the visible
    /// game image rather than in pillarbox/letterbox bars).
    pub fn map_win32_screen_to_cg(&self, p: POINT, primary_h_pt: f64) -> Option<(f64, f64)> {
        let (dst_w, dst_h) = self.effective_client_size_px();
        let local_x = p.x - self.client_origin_px.x;
        let local_y = p.y - self.client_origin_px.y;
        if local_x < 0 || local_x >= dst_w as i32 || local_y < 0 || local_y >= dst_h as i32 {
            return None;
        }
        let vp = self.viewport()?;
        let (surf_x, surf_y) = vp.map_client_to_surface_px(POINT { x: local_x, y: local_y }, dst_w, dst_h);
        let (cx, cy, _cw, ch) = self.content_rect_pt;
        let s = self.effective_scale();
        let cocoa_x = cx + surf_x / s;
        let cocoa_y = cy + ch - surf_y / s;
        Some((cocoa_x, primary_h_pt - cocoa_y))
    }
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
    fn content_viewport_fit_identity_uniform_pillarbox_and_letterbox() {
        // 1. Exact 1:1 match.
        let id = ContentViewport::fit(1920, 1080, Some((1920, 1080))).unwrap();
        assert!(!id.has_bars());
        assert_eq!((id.origin_x, id.origin_y, id.width, id.height), (0.0, 0.0, 1920.0, 1080.0));

        // 2. Integer-rounded same-aspect window (1422x800 vs 1920x1080 -> sub-pixel margin snaps flush).
        let same = ContentViewport::fit(1422, 800, Some((1920, 1080))).unwrap();
        assert!(!same.has_bars());
        assert_eq!((same.origin_x, same.origin_y, same.width, same.height), (0.0, 0.0, 1422.0, 800.0));

        // 3. Ultrawide ~2.6:1 pillarbox (2600x1000 surface displaying 16:9 1920x1080).
        let pb = ContentViewport::fit(2600, 1000, Some((1920, 1080))).unwrap();
        assert!(pb.has_bars());
        assert_eq!(pb.origin_y, 0.0);
        assert_eq!(pb.height, 1000.0);
        assert!((pb.width - (1000.0 * 16.0 / 9.0)).abs() < 1e-6);
        assert!((pb.origin_x - (2600.0 - pb.width) * 0.5).abs() < 1e-6);

        // 4. Square letterbox (1000x1000 surface displaying 16:9 1920x1080).
        let lb = ContentViewport::fit(1000, 1000, Some((1920, 1080))).unwrap();
        assert!(lb.has_bars());
        assert_eq!(lb.origin_x, 0.0);
        assert_eq!(lb.width, 1000.0);
        assert!((lb.height - 562.5).abs() < 1e-6);
        assert!((lb.origin_y - 218.75).abs() < 1e-6);
    }

    #[test]
    fn window_viewport_geometry_retina_titlebar_pillarbox_and_warp_roundtrip() {
        // 2x Retina display (1512x982 pt -> 3024x1964 px), framed 2.6:1 window with 28pt title bar.
        let geom = WindowViewportGeometry {
            window_frame_pt: (100.0, 200.0, 1300.0, 528.0),
            content_rect_pt: (100.0, 200.0, 1300.0, 500.0), // 2600x1000 backing px
            scale: 2.0,
            client_origin_px: POINT { x: 200, y: 564 },
            client_size_px: (2600, 1000),
            swapchain_px: Some((1920, 1080)),
        };

        // 1. Click in the 28pt macOS title bar (loc_y = 510pt -> sy = 710pt) is non-client.
        assert_eq!(geom.map_cocoa_window_point(650.0, 510.0), WindowPointHit::OutsideContent);
        assert!(geom.is_on_nonclient_frame(750.0, 710.0));
        assert!(!geom.is_on_nonclient_frame(750.0, 450.0));

        // 2. Click in left black bar (loc_x = 100pt -> 200 px < origin_x ~411.11 px).
        assert_eq!(
            geom.map_cocoa_window_point(100.0, 250.0),
            WindowPointHit::BlackBar {
                clamped_client: POINT { x: 0, y: 500 },
                clamped_screen: POINT { x: 200, y: 1064 },
            }
        );

        // 3. Click in right black bar (loc_x = 1200pt -> 2400 px > 2188.89 px).
        assert_eq!(
            geom.map_cocoa_window_point(1200.0, 250.0),
            WindowPointHit::BlackBar {
                clamped_client: POINT { x: 2599, y: 500 },
                clamped_screen: POINT { x: 2799, y: 1064 },
            }
        );

        // 4. Center of rendered 16:9 viewport maps to center of Win32 client rect.
        assert_eq!(
            geom.map_cocoa_window_point(650.0, 250.0),
            WindowPointHit::InsideViewport {
                client: POINT { x: 1300, y: 500 },
                screen: POINT { x: 1500, y: 1064 },
            }
        );

        // 5. Right-side UI control at u = 0.95 (raw_x = 411.111 + 0.95 * 1777.778 = 2100 px -> loc_x = 1050pt)
        //    maps to client_x = 2470 (0.95 * 2600), so games dividing by GetClientRect hit u = 0.95 accurately.
        assert_eq!(
            geom.map_cocoa_window_point(1050.0, 250.0),
            WindowPointHit::InsideViewport {
                client: POINT { x: 2470, y: 500 },
                screen: POINT { x: 2670, y: 1064 },
            }
        );

        // 6. Bottom pixel row (sy == cr.origin.y, loc_y == 0) inside viewport is accepted, not dropped.
        assert_eq!(
            geom.map_cocoa_window_point(650.0, 0.0),
            WindowPointHit::InsideViewport {
                client: POINT { x: 1300, y: 999 },
                screen: POINT { x: 1500, y: 1563 },
            }
        );

        // 7. Unclamped mapping for SetCapture/drag moves across black bars and outside the window
        //    yields continuous negative (left pillarbox/outside) and >= client_w (right pillarbox) coords.
        let (bar_left_c, bar_left_s) = geom.map_cocoa_global_point_unclamped(200.0, 450.0).unwrap();
        let (outside_left_c, outside_left_s) = geom.map_cocoa_global_point_unclamped(50.0, 450.0).unwrap();
        let (bar_right_c, bar_right_s) = geom.map_cocoa_global_point_unclamped(1300.0, 450.0).unwrap();
        assert!(bar_left_c.x < 0, "left pillarbox drag must be negative, got {}", bar_left_c.x);
        assert!(
            outside_left_c.x < bar_left_c.x,
            "crossing from left pillarbox ({}) outside window ({}) must decrease monotonically",
            bar_left_c.x,
            outside_left_c.x
        );
        assert!(bar_right_c.x >= 2600, "right pillarbox drag must be >= client_w, got {}", bar_right_c.x);
        assert_eq!(bar_left_s.x, geom.client_origin_px.x + bar_left_c.x);
        assert_eq!(outside_left_s.x, geom.client_origin_px.x + outside_left_c.x);
        assert_eq!(bar_right_s.x, geom.client_origin_px.x + bar_right_c.x);

        // 7b. Cross-window SetCapture: a Cocoa point crossing from a second pillarboxed window B's
        //     black bar into B's viewport still maps smoothly through capture window A's geometry
        //     (unlike subtracting A's client origin from B's viewport-mapped screen point).
        let win_b = WindowViewportGeometry {
            window_frame_pt: (1450.0, 200.0, 500.0, 528.0),
            content_rect_pt: (1450.0, 200.0, 500.0, 500.0),
            scale: 2.0,
            client_origin_px: POINT { x: 2900, y: 564 },
            client_size_px: (1000, 1000),
            swapchain_px: Some((1920, 1080)), // letterboxed inside 1000x1000 -> top/bottom bars
        };
        assert!(matches!(win_b.map_cocoa_global_point(1700.0, 680.0), WindowPointHit::BlackBar { .. }));
        assert!(matches!(win_b.map_cocoa_global_point(1700.0, 500.0), WindowPointHit::InsideViewport { .. }));
        let (cap_on_b_bar, _) = geom.map_cocoa_global_point_unclamped(1700.0, 680.0).unwrap();
        let (cap_on_b_vp, _) = geom.map_cocoa_global_point_unclamped(1700.0, 500.0).unwrap();
        assert_eq!(cap_on_b_bar.x, cap_on_b_vp.x, "vertical motion across B's bar/viewport boundary must not jump X in A");
        assert!(cap_on_b_vp.y > cap_on_b_bar.y, "downward motion in B must increase Y continuously in A");

        // 8. Inverse warp (SetCursorPos / ClipCursor) maps Win32 screen point back inside the rendered viewport.
        let (cg_x, cg_y) = geom.map_win32_screen_to_cg(POINT { x: 2670, y: 1064 }, 982.0).unwrap();
        // loc_x ~ 1050pt => cocoa_x ~ 1150pt; loc_y ~ 250pt => cocoa_y ~ 450pt => cg_y = 982 - 450 = 532pt.
        assert!((cg_x - 1150.0).abs() < 0.6, "cg_x={cg_x}");
        assert!((cg_y - 532.0).abs() < 0.6, "cg_y={cg_y}");
        assert!(geom.map_win32_screen_to_cg(POINT { x: 50, y: 1064 }, 982.0).is_none());
    }
}
