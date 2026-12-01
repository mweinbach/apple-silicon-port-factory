//! macOS window-system backend for `user32` (AppKit, on the main thread).
//!
//! # Threading model
//!
//! AppKit must run on the process main thread, but all Windows code runs on
//! loader-created threads (the game's WinMain thread, its message-pump
//! thread, ...). So:
//!
//! * The loader calls [`init_main_thread`] on the main thread before it
//!   starts the initial Windows thread, then hands the main thread to
//!   [`run_main_loop`], which pumps `NSEvent`s (and, through the run loop,
//!   the libdispatch main queue) until the Windows process exits.
//! * Windows threads never touch AppKit, CoreGraphics or CoreFoundation
//!   directly (Apple frameworks use pthread TSD slots that alias our TEB
//!   fields, see `teb.rs`). Every native operation is a closure marshalled
//!   onto the main queue with [`run_sync`] (`dispatch_sync_f`, used only
//!   where a result is needed: window creation) or [`run_async`]
//!   (`dispatch_async_f`; FIFO, so operations stay ordered).
//! * The main thread **never waits on a Windows thread**. Native events are
//!   translated there and *queued* to the owning Win32 thread
//!   (`user32::input::native_*` posts input messages,
//!   `user32::window::native_event` queues internal calls). Hence a
//!   `run_sync` from a Windows thread cannot deadlock, provided the caller
//!   holds no user32 lock across it (rule for callers).
//! * Code on the main thread has no TEB: it must not call `crate::teb::*`
//!   (directly or via `set_last_error`, `wait_for`, exported Win32
//!   functions, ...). `user32::set_error` is a no-op there.
//! * Display information (monitors, scale, title-bar height) is cached by
//!   the main thread ([`display`]) and only read by Windows threads.
//!
//! Without a main loop (unit tests, `--no-run`, `AW2_HEADLESS=1`) the
//! backend is inactive: native operations are no-ops, windows exist only
//! in the Rust window table, and [`display`] reports a 1920x1080 monitor.
//!
//! # Per-window objects
//!
//! Each top-level HWND gets an `NSWindow` whose content view (`AW2View`)
//! is backed by a `CAMetalLayer`. [`metal_layer_for_hwnd`] /
//! [`window_shared`] expose the layer and live client size to other
//! modules (the future dxgi swap chain) from any thread.

pub mod bookmarks;
pub mod display;
pub mod gamepad;
pub mod hidmgr;
pub mod keyboard;
pub mod uikit;

#[cfg(target_os = "macos")]
mod appkit;
#[cfg(target_os = "macos")]
mod events;

use crate::user32::cursor::Shape;
use crate::user32::{POINT, RECT};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use d3d12_metal::viewport::{backing_drawable_size, PresentViewport};
pub use display::titlebar_height_pt;
pub use uikit::{
    attach_host_surface, detach_host_surface, dispatch_host_rumble, has_rumble_callback,
    key_event, keyboard_state, mouse_button_event, resize_host_surface, scroll_wheel_event,
    set_active_swapchain_size, set_keyboard_state, set_rumble_callback, text_input, touch_event,
    virtual_gamepad_state, KeyboardState, RumbleCallback, MOUSE_LEFT, MOUSE_MIDDLE, MOUSE_RIGHT,
    TOUCH_BEGAN, TOUCH_CANCELLED, TOUCH_ENDED, TOUCH_MOVED,
};

// ---------------------------------------------------------------------------
// Main-thread marshalling
// ---------------------------------------------------------------------------

#[repr(C)]
struct DispatchQueue {
    _p: [u8; 0],
}

extern "C" {
    static _dispatch_main_q: DispatchQueue;
    fn dispatch_sync_f(q: *const DispatchQueue, ctx: *mut c_void, f: extern "C" fn(*mut c_void));
    fn dispatch_async_f(q: *const DispatchQueue, ctx: *mut c_void, f: extern "C" fn(*mut c_void));
    fn pthread_main_np() -> i32;
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static MOUSE_IN_CLIENT: AtomicBool = AtomicBool::new(true);
static MOUSE_ON_NONCLIENT: AtomicBool = AtomicBool::new(false);
static LIVE_RESIZING: AtomicBool = AtomicBool::new(false);
static NATIVE_KEY_HWND: AtomicUsize = AtomicUsize::new(0);
static DXGI_FULLSCREEN_ACTIVE: AtomicBool = AtomicBool::new(false);
static BORDERLESS_FULLSCREEN_ACTIVE: AtomicBool = AtomicBool::new(false);

/// True once [`init_main_thread`] (or [`attach_host_surface`] on iOS) ran:
/// the platform main thread is active and services the main queue.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

#[cfg(target_os = "ios")]
pub(super) fn mark_active(v: bool) {
    ACTIVE.store(v, Ordering::Release);
}

#[cfg(test)]
static TEST_SINGLE_SURFACE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Run `f` with [`single_surface_mode`] forced on (`Some(true)`), off (`Some(false)`),
/// or restored to platform default (`None`). Used by unit tests on macOS.
#[cfg(test)]
pub(crate) fn with_single_surface_mode<R>(forced: bool, f: impl FnOnce() -> R) -> R {
    let prev = TEST_SINGLE_SURFACE.swap(if forced { 2 } else { 1 }, Ordering::AcqRel);
    struct Restore(u8);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_SINGLE_SURFACE.store(self.0, Ordering::Release);
        }
    }
    let _r = Restore(prev);
    f()
}

/// True when the host owns a single locked display surface (always `true` on iOS,
/// or on macOS when `PORT_LOCK_DISPLAY_MODE` is enabled).
///
/// In single-surface mode, Windowed, Borderless, and Fullscreen all map identically
/// onto the single fullscreen `CAMetalLayer` with zero non-client titlebar insets,
/// identical window/client geometry, `S_OK` from `IDXGISwapChain::SetFullscreenState`,
/// and a single consistent display resolution in `IDXGIOutput::GetDisplayModeList`.
pub fn single_surface_mode() -> bool {
    #[cfg(test)]
    {
        match TEST_SINGLE_SURFACE.load(Ordering::Acquire) {
            1 => return false,
            2 => return true,
            _ => {}
        }
    }
    static LOCKED: OnceLock<bool> = OnceLock::new();
    *LOCKED.get_or_init(|| {
        if let Ok(v) = std::env::var("PORT_LOCK_DISPLAY_MODE") {
            let s = v.trim();
            return !s.is_empty()
                && !matches!(s.to_ascii_lowercase().as_str(), "0" | "false" | "off" | "none");
        }
        cfg!(target_os = "ios")
    })
}

/// True when borderless fullscreen takeover is active (always `true` on iOS,
/// or when `AW2_FULLSCREEN=1` / `PORT_LOCK_DISPLAY_MODE=fullscreen|borderless|1`).
/// By default on macOS (`false`), the game runs inside a standard framed `NSWindow`.
pub fn fullscreen_takeover() -> bool {
    if cfg!(target_os = "ios") {
        return true;
    }
    static FS: OnceLock<bool> = OnceLock::new();
    *FS.get_or_init(|| {
        if let Ok(v) = std::env::var("PORT_LOCK_DISPLAY_MODE") {
            let s = v.trim().to_ascii_lowercase();
            if matches!(s.as_str(), "1" | "true" | "borderless" | "fullscreen") {
                return true;
            }
            if s == "windowed" {
                return false;
            }
        }
        std::env::var("AW2_FULLSCREEN")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    })
}

/// True when the native AppKit backend is running in standard macOS framed window mode.
/// Always `false` on iOS (UIKit has no desktop window chrome / titlebar).
pub fn framed_mode() -> bool {
    if cfg!(target_os = "ios") || single_surface_mode() && fullscreen_takeover() {
        return false;
    }
    active() && !fullscreen_takeover()
}

#[cfg(test)]
static TEST_LOCK_CURSOR_OVERRIDE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Run `f` with the cursor-lock env override forced (`Some(true)` = always allow,
/// `Some(false)` = always disallow, `None` = automatic fullscreen/clipped behavior).
#[cfg(test)]
pub(crate) fn with_lock_cursor_override<R>(forced: Option<bool>, f: impl FnOnce() -> R) -> R {
    let tag = match forced {
        Some(false) => 1,
        Some(true) => 2,
        None => 3,
    };
    let prev = TEST_LOCK_CURSOR_OVERRIDE.swap(tag, Ordering::AcqRel);
    struct Restore(u8);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_LOCK_CURSOR_OVERRIDE.store(self.0, Ordering::Release);
        }
    }
    let _r = Restore(prev);
    f()
}

fn parse_bool_env(name: &str) -> Option<bool> {
    let raw = std::env::var(name).ok()?;
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "1" | "true" | "on" => Some(true),
        "0" | "false" | "off" => Some(false),
        _ => None,
    }
}

fn lock_cursor_override() -> Option<bool> {
    #[cfg(test)]
    {
        match TEST_LOCK_CURSOR_OVERRIDE.load(Ordering::Acquire) {
            1 => return Some(false),
            2 => return Some(true),
            3 => return None,
            _ => {}
        }
    }
    static LOCK: OnceLock<Option<bool>> = OnceLock::new();
    *LOCK.get_or_init(|| parse_bool_env("PORT_LOCK_CURSOR").or_else(|| parse_bool_env("AW2_LOCK_CURSOR")))
}

/// True while a key window is in runtime DXGI borderless fullscreen (`SetFullscreenState(TRUE)`).
pub fn dxgi_fullscreen_active() -> bool {
    DXGI_FULLSCREEN_ACTIVE.load(Ordering::Acquire)
}

/// Update runtime DXGI borderless fullscreen state; returns `true` if the state changed.
pub fn set_dxgi_fullscreen_active(active: bool) -> bool {
    DXGI_FULLSCREEN_ACTIVE.swap(active, Ordering::AcqRel) != active
}

/// True while a key window is a borderless window covering an entire display.
pub fn borderless_fullscreen_active() -> bool {
    BORDERLESS_FULLSCREEN_ACTIVE.load(Ordering::Acquire)
}

/// Update key borderless-fullscreen state; returns `true` if the state changed.
pub fn set_borderless_fullscreen_active(active: bool) -> bool {
    BORDERLESS_FULLSCREEN_ACTIVE.swap(active, Ordering::AcqRel) != active
}

/// True when cursor locking/capture has been explicitly disabled via `PORT_LOCK_CURSOR=0`
/// or `AW2_LOCK_CURSOR=0`.
pub fn cursor_capture_disallowed() -> bool {
    lock_cursor_override() == Some(false)
}

/// Whether physical cursor warping (`CGWarpMouseCursorPosition` on `ClipCursor`/`SetCursorPos`)
/// is permitted. Enabled automatically in borderless fullscreen takeover and runtime DXGI
/// borderless fullscreen, or explicitly controlled via `PORT_LOCK_CURSOR` / `AW2_LOCK_CURSOR`.
pub fn lock_cursor_allowed() -> bool {
    match lock_cursor_override() {
        Some(v) => v,
        None => fullscreen_takeover() || dxgi_fullscreen_active() || borderless_fullscreen_active(),
    }
}

/// True while the pointer is inside the active window's content area (not on the title bar or desktop).
pub fn mouse_in_client() -> bool {
    MOUSE_IN_CLIENT.load(Ordering::Acquire)
}

pub fn set_mouse_in_client(inside: bool) {
    MOUSE_IN_CLIENT.store(inside, Ordering::Release);
}

/// True while the pointer is over a native window's non-client frame (e.g. macOS title bar).
pub fn mouse_on_nonclient() -> bool {
    MOUSE_ON_NONCLIENT.load(Ordering::Acquire)
}

pub fn set_mouse_on_nonclient(on_nc: bool) {
    MOUSE_ON_NONCLIENT.store(on_nc, Ordering::Release);
}

/// True while the user is actively live-resizing an `NSWindow`.
pub fn live_resizing() -> bool {
    LIVE_RESIZING.load(Ordering::Acquire)
}

pub fn set_live_resizing(resizing: bool) {
    LIVE_RESIZING.store(resizing, Ordering::Release);
}

/// HWND of the currently key `NSWindow` (updated synchronously on the AppKit main thread
/// before `NativeEvent::Activated` is pumped on the Win32 thread).
pub fn native_key_hwnd() -> usize {
    NATIVE_KEY_HWND.load(Ordering::Acquire)
}

pub fn set_native_key_hwnd(hwnd: usize) {
    NATIVE_KEY_HWND.store(hwnd, Ordering::Release);
}

/// Optional `PORT_WINDOW_SIZE=WxH` (legacy alias `AW2_WINDOW_SIZE`) client size override in Win32 pixels.
pub fn configured_window_size() -> Option<(i32, i32)> {
    static SZ: OnceLock<Option<(i32, i32)>> = OnceLock::new();
    *SZ.get_or_init(|| {
        let s = std::env::var("PORT_WINDOW_SIZE")
            .or_else(|_| std::env::var("AW2_WINDOW_SIZE"))
            .ok()?;
        let (w, h) = s.trim().split_once(['x', 'X'])?;
        let w = w.trim().parse::<i32>().ok()?.max(320);
        let h = h.trim().parse::<i32>().ok()?.max(200);
        Some((w, h))
    })
}

pub fn is_main_thread() -> bool {
    unsafe { pthread_main_np() == 1 }
}

/// Run `f` on the main thread and wait for its result. `None` when the
/// backend is inactive (headless).
pub fn run_sync<R: Send, F: FnOnce() -> R + Send>(f: F) -> Option<R> {
    if is_main_thread() {
        return active().then(f);
    }
    if !active() {
        return None;
    }
    struct Ctx<F, R> {
        f: Option<F>,
        r: Option<R>,
    }
    extern "C" fn tramp<F: FnOnce() -> R, R>(p: *mut c_void) {
        let c = unsafe { &mut *(p as *mut Ctx<F, R>) };
        let f = c.f.take().unwrap();
        // A panic must not unwind into libdispatch.
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| autorelease(f))) {
            Ok(r) => c.r = Some(r),
            Err(_) => log::error!("macos: panic in main-thread operation"),
        }
    }
    let mut c = Ctx { f: Some(f), r: None };
    unsafe { dispatch_sync_f(&_dispatch_main_q, &mut c as *mut _ as *mut c_void, tramp::<F, R>) };
    c.r
}

/// Queue `f` on the main thread (FIFO with [`run_sync`]). Dropped when the
/// backend is inactive.
pub fn run_async<F: FnOnce() + Send + 'static>(f: F) {
    if !active() {
        return;
    }
    extern "C" fn tramp<F: FnOnce()>(p: *mut c_void) {
        let f = unsafe { Box::from_raw(p as *mut F) };
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| autorelease(*f))).is_err() {
            log::error!("macos: panic in main-thread operation");
        }
    }
    let b = Box::into_raw(Box::new(f));
    unsafe { dispatch_async_f(&_dispatch_main_q, b as *mut c_void, tramp::<F>) };
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn autorelease<R>(f: impl FnOnce() -> R) -> R {
    objc2::rc::autoreleasepool(|_| f())
}
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn autorelease<R>(f: impl FnOnce() -> R) -> R {
    f()
}

/// Set up NSApplication (macOS) or UIKit display/controller state (iOS). Call on the
/// main thread before any Windows thread starts. Returns false (and stays headless)
/// when not on the main thread or when `PORT_HEADLESS=1` / `AW2_HEADLESS=1`.
pub fn init_main_thread() -> bool {
    if std::env::var("PORT_HEADLESS")
        .or_else(|_| std::env::var("AW2_HEADLESS"))
        .is_ok_and(|v| !v.trim().is_empty() && v.trim() != "0")
    {
        if is_main_thread() {
            keyboard::refresh();
        }
        log::info!("platform: PORT_HEADLESS/AW2_HEADLESS set; no native windows");
        return false;
    }
    if !is_main_thread() {
        log::warn!("platform: init_main_thread called off the main thread; headless");
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        appkit::init();
        ACTIVE.store(true, Ordering::Release);
        true
    }
    #[cfg(target_os = "ios")]
    {
        uikit::init();
        ACTIVE.store(true, Ordering::Release);
        true
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    false
}

/// Pump AppKit events on the main thread until `exited()` returns an exit
/// code (the Windows process ended), then return it. Without
/// [`init_main_thread`] this just polls `exited` every 50 ms.
pub fn run_main_loop(exited: &dyn Fn() -> Option<u32>) -> u32 {
    #[cfg(target_os = "macos")]
    if active() && is_main_thread() {
        return appkit::run(exited);
    }
    loop {
        if let Some(c) = exited() {
            return c;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

// ---------------------------------------------------------------------------
// Window operations (called by user32 on the window's owner thread)
// ---------------------------------------------------------------------------

/// What the backend needs to know about a top-level window.
#[derive(Clone, Debug)]
pub struct NativeDesc {
    /// Client rect in Win32 screen pixels.
    pub client: RECT,
    pub style: u32,
    pub exstyle: u32,
    pub title: String,
    pub topmost: bool,
    pub dblclks: bool,
}

/// State shared between the main thread and any other thread (dxgi, input).
pub struct WindowShared {
    /// `CAMetalLayer*` backing the content view (retained by the view,
    /// valid until the window is destroyed).
    pub layer: usize,
    /// Native surface / backing drawable size in pixels (`w | h << 32`), updated on every resize.
    pub client_px: AtomicU64,
    /// Win32 logical client origin in screen pixels (`left as u32 | (top as u32) << 32`).
    pub logical_origin_px: AtomicU64,
    /// Win32 logical client size in pixels (`w | h << 32`), updated synchronously by `user32`.
    /// Differs from `client_px` during `ALLOW_MODE_SWITCH` non-native fullscreen.
    pub logical_size_px: AtomicU64,
    /// Active DXGI swapchain back-buffer size in pixels (`w | h << 32`, `0` when none).
    pub swapchain_px: AtomicU64,
    /// Backing scale of the window's screen (bits of an f64).
    pub scale: AtomicU64,
    pub occluded: AtomicBool,
}

impl WindowShared {
    pub fn client_size(&self) -> (u32, u32) {
        let v = self.client_px.load(Ordering::Acquire);
        (v as u32, (v >> 32) as u32)
    }
    pub fn set_client_size(&self, w: i32, h: i32) {
        self.client_px.store((w.max(0) as u32 as u64) | ((h.max(0) as u32 as u64) << 32), Ordering::Release);
    }
    pub fn logical_origin(&self) -> POINT {
        let v = self.logical_origin_px.load(Ordering::Acquire);
        POINT { x: v as u32 as i32, y: (v >> 32) as u32 as i32 }
    }
    pub fn logical_client_size(&self) -> Option<(u32, u32)> {
        let v = self.logical_size_px.load(Ordering::Acquire);
        let (w, h) = (v as u32, (v >> 32) as u32);
        (w > 0 && h > 0).then_some((w, h))
    }
    pub fn set_logical_client(&self, client: RECT) {
        self.logical_origin_px.store(
            (client.left as u32 as u64) | ((client.top as u32 as u64) << 32),
            Ordering::Release,
        );
        self.logical_size_px.store(
            (client.width().max(0) as u32 as u64) | ((client.height().max(0) as u32 as u64) << 32),
            Ordering::Release,
        );
    }
    pub fn swapchain_size(&self) -> Option<(u32, u32)> {
        let v = self.swapchain_px.load(Ordering::Acquire);
        let (w, h) = (v as u32, (v >> 32) as u32);
        (w > 0 && h > 0).then_some((w, h))
    }
    pub fn set_swapchain_size(&self, w: u32, h: u32) {
        self.swapchain_px.store((w as u64) | ((h as u64) << 32), Ordering::Release);
    }
    pub fn clear_swapchain_size(&self) {
        self.swapchain_px.store(0, Ordering::Release);
    }
    /// Aspect-preserving present viewport mapping the active swapchain backbuffer
    /// (or logical client dimensions before a swapchain attaches) into this window's
    /// native backing surface without stretching.
    pub fn present_viewport(&self) -> PresentViewport {
        let (cw, ch) = self.client_size();
        let (sw, sh) = self
            .swapchain_size()
            .or_else(|| self.logical_client_size())
            .unwrap_or((cw, ch));
        PresentViewport::aspect_fit(sw, sh, cw, ch)
    }
}

fn shared_map() -> &'static Mutex<HashMap<usize, Arc<WindowShared>>> {
    static M: OnceLock<Mutex<HashMap<usize, Arc<WindowShared>>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Shared native state of a top-level window (any thread).
pub fn window_shared(hwnd: usize) -> Option<Arc<WindowShared>> {
    shared_map().lock().unwrap().get(&hwnd).cloned()
}

/// Record the active DXGI swapchain backbuffer size for `hwnd` (and update
/// the UIKit host surface fallback on iOS).
pub fn set_window_swapchain_size(hwnd: usize, w: u32, h: u32) {
    if w > 0 && h > 0 {
        if hwnd != 0 {
            if let Some(shared) = window_shared(hwnd) {
                shared.set_swapchain_size(w, h);
            }
        }
        set_active_swapchain_size(w, h);
    }
}

/// Synchronously mirror a top-level HWND's Win32 logical client rect into its
/// lock-free [`WindowShared`] so AppKit pointer mapping and cursor warping stay
/// in sync with `ALLOW_MODE_SWITCH` logical fullscreen modes without taking any
/// `user32` window lock on the main thread.
pub fn set_window_logical_client(hwnd: usize, client: RECT) {
    if hwnd != 0 {
        if let Some(shared) = window_shared(hwnd) {
            shared.set_logical_client(client);
        }
    }
}

/// Clear the recorded DXGI swapchain backbuffer size for `hwnd` on release.
pub fn clear_window_swapchain_size(hwnd: usize) {
    if hwnd != 0 {
        if let Some(shared) = window_shared(hwnd) {
            shared.clear_swapchain_size();
        }
    }
}

/// Pure forward mapping from a native content-surface backing pixel
/// `(content_x_px, content_y_px)` through [`PresentViewport`] into Win32 logical
/// `(in_viewport, client_pt, screen_pt)` coordinates.
///
/// Used when native backing geometry and logical Win32/swapchain geometry differ
/// (e.g., `ALLOW_MODE_SWITCH` 1920x1080 fullscreen on a 3440x1440 display, or a
/// pillarboxed/letterboxed swapchain inside a resized window).
pub fn map_content_px_to_logical(
    vp: PresentViewport,
    logical_origin: POINT,
    logical_size: (u32, u32),
    content_x_px: f64,
    content_y_px: f64,
) -> (bool, POINT, POINT) {
    let lw = logical_size.0.max(1);
    let lh = logical_size.1.max(1);
    let in_viewport = if vp.is_boxed() {
        vp.contains_dst_point(content_x_px, content_y_px)
    } else {
        content_x_px >= 0.0
            && content_x_px < vp.dst_width as f64
            && content_y_px >= 0.0
            && content_y_px < vp.dst_height as f64
    };
    let (sx, sy) = vp.dst_to_src_unclamped(content_x_px, content_y_px);
    let (lx, ly) = if lw == vp.src_width && lh == vp.src_height {
        (sx, sy)
    } else {
        (
            sx * (lw as f64) / (vp.src_width.max(1) as f64),
            sy * (lh as f64) / (vp.src_height.max(1) as f64),
        )
    };
    let cx = lx.floor().clamp(0.0, (lw - 1) as f64) as i32;
    let cy = ly.floor().clamp(0.0, (lh - 1) as f64) as i32;
    let client = POINT { x: cx, y: cy };
    // Preserve unclamped logical screen coordinates when the physical pointer
    // leaves the rendered viewport (e.g., enters a pillarbox/letterbox bar) so
    // `cursor::clip_violation` detects out-of-clip motion and warps back onto
    // the viewport boundary, while `cursor::set_cached_pos` still clamps the
    // reported `GetCursorPos` position to any active `ClipCursor` rect.
    let mut ux = lx.floor() as i32;
    let mut uy = ly.floor() as i32;
    if !in_viewport {
        if content_x_px < vp.origin_x {
            ux = ux.min(-1);
        } else if content_x_px >= vp.origin_x + vp.width {
            ux = ux.max(lw as i32);
        }
        if content_y_px < vp.origin_y {
            uy = uy.min(-1);
        } else if content_y_px >= vp.origin_y + vp.height {
            uy = uy.max(lh as i32);
        }
    } else {
        ux = cx;
        uy = cy;
    }
    let screen = POINT { x: logical_origin.x + ux, y: logical_origin.y + uy };
    (in_viewport, client, screen)
}

/// Pure inverse mapping from a Win32 logical screen coordinate `screen` into
/// native content-surface backing pixels `(dst_x_px, dst_y_px)` relative to the
/// window's content top-left.
///
/// Returns `None` when the viewport is 1:1 identity (standard `px_point_to_cg`
/// applies) or when `screen` lies outside this window's logical client bounds.
pub fn map_logical_screen_to_content_px(
    vp: PresentViewport,
    logical_origin: POINT,
    logical_size: (u32, u32),
    screen: POINT,
) -> Option<(f64, f64)> {
    let lw = logical_size.0.max(1);
    let lh = logical_size.1.max(1);
    if vp.is_identity() && lw == vp.dst_width && lh == vp.dst_height {
        return None;
    }
    let lx = screen.x - logical_origin.x;
    let ly = screen.y - logical_origin.y;
    if lx < 0 || ly < 0 || lx > lw as i32 || ly > lh as i32 {
        return None;
    }
    let (sx, sy) = if lw == vp.src_width && lh == vp.src_height {
        (lx as f64, ly as f64)
    } else {
        (
            (lx as f64) * (vp.src_width.max(1) as f64) / (lw as f64),
            (ly as f64) * (vp.src_height.max(1) as f64) / (lh as f64),
        )
    };
    Some(vp.src_to_dst(sx, sy))
}

/// Map a native content backing pixel on `hwnd` into Win32 logical
/// `(in_viewport, client, screen)` coordinates lock-free using [`WindowShared`].
pub fn map_window_content_px(hwnd: usize, content_x_px: f64, content_y_px: f64) -> Option<(bool, POINT, POINT)> {
    let shared = window_shared(hwnd)?;
    let (dw, dh) = shared.client_size();
    if dw == 0 || dh == 0 {
        return None;
    }
    let vp = shared.present_viewport();
    let logical_origin = shared.logical_origin();
    let logical_size = shared.logical_client_size().unwrap_or((dw, dh));
    Some(map_content_px_to_logical(vp, logical_origin, logical_size, content_x_px, content_y_px))
}

/// Inverse-map a Win32 logical screen coordinate on `hwnd` into native content
/// backing pixels `(dst_x_px, dst_y_px)` lock-free using [`WindowShared`].
pub fn map_window_logical_screen_to_content_px(hwnd: usize, screen: POINT) -> Option<(f64, f64)> {
    let shared = window_shared(hwnd)?;
    let (dw, dh) = shared.client_size();
    if dw == 0 || dh == 0 {
        return None;
    }
    let vp = shared.present_viewport();
    let logical_origin = shared.logical_origin();
    let logical_size = shared.logical_client_size().unwrap_or((dw, dh));
    map_logical_screen_to_content_px(vp, logical_origin, logical_size, screen)
}

/// Authoritative Win32 client pixel size for `hwnd`.
///
/// Prefers `user32::window::client_size(hwnd)` (updated synchronously by
/// `CreateWindowEx`, `SetWindowPos`, `ResizeTarget`, and `SetFullscreenState`,
/// and valid in headless mode) and falls back to `WindowShared::client_size`.
pub fn hwnd_client_size_px(hwnd: usize) -> Option<(u32, u32)> {
    if hwnd == 0 {
        return None;
    }
    if let Some((cw, ch)) = crate::user32::window::client_size(hwnd) {
        if cw > 0 && ch > 0 {
            return Some((cw as u32, ch as u32));
        }
    }
    window_shared(hwnd)
        .map(|s| s.client_size())
        .filter(|&(cw, ch)| cw > 0 && ch > 0)
}

/// Shared present viewport for `hwnd`: maps the active swapchain backbuffer
/// into the host window's backing surface without stretching.
///
/// Used by both rendering (`d3d12-metal`) and pointer/clip mapping so every
/// subsystem agrees on the exact active viewport rectangle.
pub fn present_viewport_for_hwnd(hwnd: usize) -> Option<PresentViewport> {
    if hwnd == 0 {
        return None;
    }
    if let Some(shared) = window_shared(hwnd) {
        let (cw, ch) = shared.client_size();
        if cw > 0 && ch > 0 {
            return Some(shared.present_viewport());
        }
    }
    let (cw, ch) = hwnd_client_size_px(hwnd)?;
    Some(PresentViewport::aspect_fit(cw, ch, cw, ch))
}

/// The `CAMetalLayer*` of a top-level window, for the swap chain.
pub fn metal_layer_for_hwnd(hwnd: usize) -> Option<*mut c_void> {
    window_shared(hwnd).map(|s| s.layer as *mut c_void).filter(|p| !p.is_null())
}

/// Create the NSWindow (macOS) or bind to the attached host surface (iOS).
/// Synchronous; returns `Some(actual_client_rect)` when a native window was
/// created, or `None` when headless.
pub fn window_create(hwnd: usize, desc: NativeDesc) -> Option<RECT> {
    #[cfg(target_os = "macos")]
    {
        run_sync(move || appkit::window_create(hwnd, desc)).flatten()
    }
    #[cfg(target_os = "ios")]
    {
        let client = desc.client;
        uikit::window_create(hwnd, desc).then_some(client)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = (hwnd, desc);
        None
    }
}

macro_rules! async_op {
    ($name:ident ( $($a:ident : $t:ty),* ) => $imp:ident) => {
        pub fn $name(hwnd: usize, $($a: $t),*) {
            #[cfg(target_os = "macos")]
            run_async(move || appkit::$imp(hwnd, $($a),*));
            #[cfg(target_os = "ios")]
            uikit::$imp(hwnd, $($a),*);
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let _ = (hwnd, $($a),*);
        }
    };
}

async_op!(window_destroy() => window_destroy);
async_op!(window_set_frame(client: RECT) => window_set_frame);
async_op!(window_set_style(desc: NativeDesc) => window_set_style);
async_op!(window_set_dxgi_fullscreen(fullscreen: bool, target_rect: Option<RECT>) => window_set_dxgi_fullscreen);
async_op!(window_show(show: bool, activate: bool) => window_show);
async_op!(window_minimize(minimize: bool) => window_minimize);
async_op!(window_set_title(title: String) => window_set_title);
async_op!(window_activate() => window_activate);

// ---------------------------------------------------------------------------
// Native child controls (BUTTON / EDIT / STATIC) — all FIFO dispatch_async
// ---------------------------------------------------------------------------

/// Built-in USER32 control class mapped to a native AppKit view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeControlKind {
    Button,
    Edit,
    Static,
}

/// Snapshot of a Win32 child control's initial properties for native creation.
#[derive(Clone, Debug)]
pub struct NativeControlDesc {
    pub kind: NativeControlKind,
    /// Control rect in the root top-level window's client pixel coordinates.
    pub rect: RECT,
    pub style: u32,
    pub exstyle: u32,
    pub text: String,
    pub enabled: bool,
    pub visible: bool,
}

macro_rules! async_ctrl_op {
    ($name:ident ( $($a:ident : $t:ty),* ) => $imp:ident) => {
        pub fn $name(hwnd: usize, $($a: $t),*) {
            #[cfg(target_os = "macos")]
            run_async(move || appkit::$imp(hwnd, $($a),*));
            #[cfg(not(target_os = "macos"))]
            let _ = (hwnd, $($a),*);
        }
    };
}

async_ctrl_op!(control_create(parent_hwnd: usize, desc: NativeControlDesc) => control_create);
async_ctrl_op!(control_destroy() => control_destroy);
async_ctrl_op!(control_set_frame(rect: RECT) => control_set_frame);
async_ctrl_op!(control_set_text(text: String) => control_set_text);
async_ctrl_op!(control_set_visible(visible: bool) => control_set_visible);
pub fn control_set_enabled(hwnd: usize, enabled: bool) {
    #[cfg(test)]
    record_control_op(RecordedControlOp::SetEnabled(hwnd, enabled));
    #[cfg(target_os = "macos")]
    run_async(move || appkit::control_set_enabled(hwnd, enabled));
    #[cfg(not(target_os = "macos"))]
    let _ = (hwnd, enabled);
}
async_ctrl_op!(control_set_readonly(readonly: bool) => control_set_readonly);
async_ctrl_op!(control_set_selection(start: usize, end: usize) => control_set_selection);
async_ctrl_op!(control_set_limit(limit: usize) => control_set_limit);
pub fn control_focus(hwnd: usize) {
    #[cfg(test)]
    record_control_op(RecordedControlOp::Focus(hwnd));
    #[cfg(target_os = "macos")]
    run_async(move || appkit::control_focus(hwnd));
    #[cfg(not(target_os = "macos"))]
    let _ = hwnd;
}

pub fn control_unfocus(hwnd: usize) {
    #[cfg(test)]
    record_control_op(RecordedControlOp::Unfocus(hwnd));
    #[cfg(target_os = "macos")]
    run_async(move || appkit::control_unfocus(hwnd));
    #[cfg(not(target_os = "macos"))]
    let _ = hwnd;
}

pub fn window_clear_control_focus(hwnd: usize) {
    #[cfg(test)]
    record_control_op(RecordedControlOp::ClearWindowFocus(hwnd));
    #[cfg(target_os = "macos")]
    run_async(move || appkit::window_clear_control_focus(hwnd));
    #[cfg(not(target_os = "macos"))]
    let _ = hwnd;
}

pub fn control_set_password_mode(hwnd: usize, masked: bool) {
    #[cfg(test)]
    record_control_op(RecordedControlOp::SetPasswordMode(hwnd, masked));
    #[cfg(target_os = "macos")]
    run_async(move || appkit::control_set_password_mode(hwnd, masked));
    #[cfg(not(target_os = "macos"))]
    let _ = (hwnd, masked);
}
async_ctrl_op!(control_set_check(state: u32) => control_set_check);
async_ctrl_op!(control_set_style(style: u32) => control_set_style);
async_ctrl_op!(control_set_icon(payload: Option<crate::user32::cursor::IconPayload>) => control_set_icon);

pub(crate) fn register_shared(hwnd: usize, s: Arc<WindowShared>) {
    shared_map().lock().unwrap().insert(hwnd, s);
}

pub(crate) fn unregister_shared(hwnd: usize) {
    shared_map().lock().unwrap().remove(&hwnd);
}

// ---------------------------------------------------------------------------
// Cursor
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct CursorState {
    /// Hide the pointer (only while our window is active).
    pub hidden: bool,
    pub shape: Shape,
    /// Detach the pointer from the mouse (mouselook); raw deltas only.
    pub relative: bool,
}

/// Apply visibility / shape / relative mode (async, main thread).
pub fn cursor_update(s: CursorState) {
    #[cfg(target_os = "macos")]
    run_async(move || appkit::cursor_update(s));
    #[cfg(not(target_os = "macos"))]
    let _ = s;
}

/// Move the pointer to a Win32 screen position (async, main thread).
pub fn cursor_warp(p: POINT) {
    #[cfg(target_os = "macos")]
    run_async(move || appkit::cursor_warp(p));
    #[cfg(not(target_os = "macos"))]
    let _ = p;
}

// ---------------------------------------------------------------------------
// Modal alert (MessageBox)
// ---------------------------------------------------------------------------

/// Result returned by [`task_dialog_alert`] when displayed interactively.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskDialogAlertResult {
    pub button_index: usize,
    pub radio_index: Option<usize>,
    pub verified: bool,
}

/// Outcome of presenting a modal TaskDialog alert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskDialogOutcome {
    /// Interactive dialog was dismissed by a button click or `TDM_CLICK_BUTTON`.
    Completed(TaskDialogAlertResult),
    /// User cancelled the dialog via Escape / close button under
    /// `TDF_ALLOW_DIALOG_CANCELLATION` (without clicking a configured button),
    /// yielding `IDCANCEL` while preserving the latest radio/verification state.
    Cancelled {
        radio_index: Option<usize>,
        verified: bool,
    },
    /// Active modal alert was torn down because `TDM_NAVIGATE_PAGE` replaced the
    /// dialog's page configuration while open; caller should immediately re-present
    /// the new page.
    Navigated,
    /// The dialog-owning Win32 thread received `WM_QUIT`; the native modal
    /// session has been cancelled/unwound and `PostQuitMessage` has been
    /// preserved for the outer message loop.
    Quit,
    /// No interactive desktop is available (headless / iOS).
    Unavailable,
}

/// Live events emitted by an open interactive TaskDialog alert while its modal
/// session is running, forwarded to the owning Win32 thread immediately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskDialogEvent {
    RadioSelected(usize),
    VerificationToggled(bool),
    HyperlinkClicked(String),
    ButtonClicked(TaskDialogAlertResult),
    Cancelled {
        radio_index: Option<usize>,
        verified: bool,
    },
    Navigated,
}

/// Progress bar state for `TaskDialogIndirect` (`TDF_SHOW_PROGRESS_BAR` /
/// `TDF_SHOW_MARQUEE_PROGRESS_BAR` and `TDM_SET_PROGRESS_BAR_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskDialogProgressState {
    pub marquee: bool,
    pub marquee_running: bool,
    pub min: u16,
    pub max: u16,
    pub pos: i32,
    /// `PBST_NORMAL` (1), `PBST_ERROR` (2), or `PBST_PAUSED` (3).
    pub state: u32,
}

/// Live content/selection/enabled/hyperlink/progress/dismissal update pushed
/// from a Win32 TaskDialog callback back to the currently open native `NSAlert`.
#[derive(Clone, Debug)]
pub struct TaskDialogLiveUpdate {
    pub caption: String,
    pub text: String,
    pub links: Vec<(String, String)>,
    pub progress: Option<TaskDialogProgressState>,
    pub button_enabled: Vec<bool>,
    pub radio_enabled: Vec<bool>,
    pub selected_radio_idx: Option<usize>,
    pub verification_checked: Option<bool>,
    pub click_button_idx: Option<usize>,
    pub navigate_page: bool,
}

/// Service the owning Win32 thread's full window-message queue (cross-thread
/// `SendMessageW` sent items, posted messages for the dialog and any other
/// windows owned by the thread such as the parent/owner HWND, and `WM_TIMER`)
/// plus optional periodic `TDF_CALLBACK_TIMER` ticks while waiting for live
/// native modal events on `rx`.
/// `on_timer` receives elapsed milliseconds since `timer_origin` and returns
/// `true` to reset `timer_origin` (matching `TDN_TIMER` returning `S_FALSE`).
///
/// If `WM_QUIT` arrives on the owning thread while waiting, its exit code is
/// re-posted via `PostQuitMessage` for the outer message loop, `on_cancel` is
/// invoked to dismiss/unwind the native modal session, and
/// [`TaskDialogOutcome::Quit`] is returned.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn pump_task_dialog_wait_loop<F, T, C>(
    _dialog_hwnd: usize,
    rx: std::sync::mpsc::Receiver<TaskDialogEvent>,
    timer_origin: &mut std::time::Instant,
    timer_interval: Option<std::time::Duration>,
    on_event: &mut F,
    on_timer: &mut T,
    mut on_cancel: C,
) -> TaskDialogOutcome
where
    F: FnMut(TaskDialogEvent),
    T: FnMut(u32) -> bool,
    C: FnMut(),
{
    let mut next_tick = timer_interval.map(|iv| std::time::Instant::now() + iv);
    loop {
        let mut quit_code: Option<i32> = None;
        unsafe {
            let mut msg = crate::user32::MSG::default();
            // Pump the owning thread's full queue (hWnd == NULL) like a Windows
            // modal-dialog loop so cross-thread sent messages, owner-window posted
            // completion messages, and timers are delivered while the dialog is open.
            // Cap each burst so a perpetually invalid WM_PAINT cannot starve `rx`
            // or `TDF_CALLBACK_TIMER`.
            for _ in 0..64 {
                if crate::user32::message::PeekMessageW(
                    &mut msg,
                    std::ptr::null_mut(),
                    0,
                    0,
                    crate::user32::message::PM_REMOVE,
                ) == 0
                {
                    break;
                }
                if msg.message == crate::user32::wm::QUIT {
                    quit_code = Some(msg.wparam as i32);
                    break;
                }
                let _ = crate::user32::message::TranslateMessage(&msg);
                crate::user32::message::DispatchMessageW(&msg);
            }
        }
        if let Some(code) = quit_code {
            // Preserve WM_QUIT and its exit code for the outer message loop,
            // then cancel/unwind the native modal dialog session.
            unsafe {
                crate::user32::message::PostQuitMessage(code);
            }
            on_cancel();
            return TaskDialogOutcome::Quit;
        }
        let mut wait = std::time::Duration::from_millis(5);
        if let (Some(interval), Some(due)) = (timer_interval, next_tick) {
            let now = std::time::Instant::now();
            if now >= due {
                let elapsed_ms = now
                    .saturating_duration_since(*timer_origin)
                    .as_millis()
                    .min(u32::MAX as u128) as u32;
                if on_timer(elapsed_ms) {
                    *timer_origin = std::time::Instant::now();
                }
                next_tick = Some(std::time::Instant::now() + interval);
                // Re-drain any messages sent by the timer callback (e.g. TDM_CLICK_BUTTON
                // or PostQuitMessage) before sleeping on `rx`.
                continue;
            }
            let remaining = due.saturating_duration_since(now);
            if remaining < wait {
                wait = remaining;
            }
        }
        match rx.recv_timeout(wait) {
            Ok(TaskDialogEvent::ButtonClicked(res)) => return TaskDialogOutcome::Completed(res),
            Ok(TaskDialogEvent::Cancelled { radio_index, verified }) => {
                return TaskDialogOutcome::Cancelled { radio_index, verified };
            }
            Ok(TaskDialogEvent::Navigated) => return TaskDialogOutcome::Navigated,
            Ok(other) => on_event(other),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                if crate::user32::message::has_pending_quit() {
                    return TaskDialogOutcome::Quit;
                }
                return TaskDialogOutcome::Unavailable;
            }
        }
    }
}

/// Show a modal task-dialog alert with push buttons plus optional radio buttons
/// and verification checkbox, forwarding radio/checkbox selection changes live
/// to `on_event` and optional `TDF_CALLBACK_TIMER` ticks to `on_timer` on the
/// calling Win32 thread while the modal session is open.
/// Also pumps cross-thread Win32 messages targeting `dialog_hwnd` while waiting.
/// Returns [`TaskDialogOutcome::Unavailable`] when headless / on iOS, or
/// [`TaskDialogOutcome::Quit`] when the owning thread receives `WM_QUIT`.
#[allow(clippy::too_many_arguments)]
pub fn task_dialog_alert<F, T>(
    session_id: u64,
    dialog_hwnd: usize,
    caption: String,
    text: String,
    links: Vec<(String, String)>,
    progress: Option<TaskDialogProgressState>,
    buttons: Vec<String>,
    button_enabled: Vec<bool>,
    default_button_idx: Option<usize>,
    cancel_button_idx: Option<usize>,
    allow_cancellation: bool,
    radios: Vec<String>,
    radio_enabled: Vec<bool>,
    default_radio_idx: Option<usize>,
    verification_text: Option<String>,
    verification_checked: bool,
    verification_enabled: bool,
    critical: bool,
    timer_origin: &mut std::time::Instant,
    timer_interval: Option<std::time::Duration>,
    mut on_event: F,
    mut on_timer: T,
) -> TaskDialogOutcome
where
    F: FnMut(TaskDialogEvent),
    T: FnMut(u32) -> bool,
{
    if crate::user32::message::has_pending_quit() {
        return TaskDialogOutcome::Quit;
    }
    #[cfg(test)]
    {
        if let Some(res) = invoke_test_task_dialog_presenter(
            &caption,
            &text,
            &links,
            progress,
            &buttons,
            &button_enabled,
            default_button_idx,
            cancel_button_idx,
            allow_cancellation,
            &radios,
            &radio_enabled,
            default_radio_idx,
            verification_text.as_deref(),
            verification_checked,
            verification_enabled,
            &mut on_event,
        ) {
            return res;
        }
    }
    #[cfg(target_os = "macos")]
    {
        if !active() {
            return TaskDialogOutcome::Unavailable;
        }
        if is_main_thread() {
            return appkit::task_dialog_alert_inline(
                session_id,
                &caption,
                &text,
                &links,
                progress,
                &buttons,
                &button_enabled,
                default_button_idx,
                cancel_button_idx,
                allow_cancellation,
                &radios,
                &radio_enabled,
                default_radio_idx,
                verification_text.as_deref(),
                verification_checked,
                verification_enabled,
                critical,
                timer_origin,
                timer_interval,
                &mut on_event,
                &mut on_timer,
            );
        }
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled_main = cancelled.clone();
        let (tx, rx) = std::sync::mpsc::channel::<TaskDialogEvent>();
        appkit::schedule_task_dialog_present(move || {
            appkit::task_dialog_alert_channel(
                session_id,
                &caption,
                &text,
                &links,
                progress,
                &buttons,
                &button_enabled,
                default_button_idx,
                cancel_button_idx,
                allow_cancellation,
                &radios,
                &radio_enabled,
                default_radio_idx,
                verification_text.as_deref(),
                verification_checked,
                verification_enabled,
                critical,
                tx,
                cancelled_main,
            );
        });
        let cancel_flag = cancelled;
        pump_task_dialog_wait_loop(
            dialog_hwnd,
            rx,
            timer_origin,
            timer_interval,
            &mut on_event,
            &mut on_timer,
            move || {
                cancel_flag.store(true, std::sync::atomic::Ordering::Release);
                appkit::schedule_task_dialog_update(move || {
                    appkit::task_dialog_alert_cancel(session_id);
                });
            },
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (
            session_id,
            dialog_hwnd,
            caption,
            text,
            links,
            progress,
            buttons,
            button_enabled,
            default_button_idx,
            cancel_button_idx,
            allow_cancellation,
            radios,
            radio_enabled,
            default_radio_idx,
            verification_text,
            verification_checked,
            verification_enabled,
            critical,
            timer_origin,
            timer_interval,
            &mut on_event,
            &mut on_timer,
        );
        TaskDialogOutcome::Unavailable
    }
}

/// Push a live content/selection/dismissal update to an open native TaskDialog
/// alert (`session_id`) from a Win32 callback (`SetWindowTextW`, `TDM_*`).
pub fn task_dialog_alert_update(session_id: u64, update: TaskDialogLiveUpdate) {
    #[cfg(test)]
    invoke_test_task_dialog_updater(session_id, &update);

    #[cfg(target_os = "macos")]
    if active() {
        if is_main_thread() {
            appkit::task_dialog_alert_update(session_id, &update);
        } else {
            appkit::schedule_task_dialog_update(move || {
                appkit::task_dialog_alert_update(session_id, &update);
            });
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (session_id, update);
}

/// Show a modal alert with the given buttons; returns the index of the
/// button pressed, or `None` when headless / on iOS.
pub fn alert(caption: String, text: String, buttons: Vec<String>, critical: bool) -> Option<usize> {
    #[cfg(target_os = "macos")]
    {
        run_sync(move || appkit::alert(&caption, &text, &buttons, critical))
    }
    #[cfg(target_os = "ios")]
    {
        uikit::alert(&caption, &text, &buttons, critical)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = (caption, text, buttons, critical);
        None
    }
}

// ---------------------------------------------------------------------------
// Clipboard (NSPasteboard on macOS, UIPasteboard on iOS)
// ---------------------------------------------------------------------------

/// True when Win32 clipboard operations should synchronize with the host
/// pasteboard (`NSPasteboard` / `UIPasteboard`). Disabled when headless, in
/// unit tests (so tests never clobber the desktop clipboard), or when
/// `PORT_SYNC_CLIPBOARD=0` / `AW2_SYNC_CLIPBOARD=0`.
pub fn clipboard_sync_enabled() -> bool {
    if cfg!(test) || !active() {
        return false;
    }
    let disabled = std::env::var("PORT_SYNC_CLIPBOARD")
        .or_else(|_| std::env::var("AW2_SYNC_CLIPBOARD"))
        .ok()
        .is_some_and(|v| matches!(v.trim(), "0" | "false" | "off"));
    !disabled
}

/// Read UTF-8 text from the host pasteboard, or `None` when headless / sync
/// disabled / no string on pasteboard.
pub fn clipboard_get_text() -> Option<String> {
    if !clipboard_sync_enabled() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        run_sync(appkit::clipboard_get_text).flatten()
    }
    #[cfg(target_os = "ios")]
    {
        run_sync(uikit::clipboard_get_text).flatten()
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    None
}

/// Write UTF-8 text to the host pasteboard, returning the new `changeCount` on
/// success.
pub fn clipboard_set_text(text: String) -> Option<isize> {
    if !clipboard_sync_enabled() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        run_sync(move || appkit::clipboard_set_text(&text)).flatten()
    }
    #[cfg(target_os = "ios")]
    {
        run_sync(move || uikit::clipboard_set_text(&text)).flatten()
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = text;
        None
    }
}

/// Clear the host pasteboard, returning the new `changeCount`.
pub fn clipboard_clear() -> Option<isize> {
    if !clipboard_sync_enabled() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        run_sync(appkit::clipboard_clear)
    }
    #[cfg(target_os = "ios")]
    {
        run_sync(uikit::clipboard_clear)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    None
}

/// Read the host pasteboard's `changeCount`.
pub fn clipboard_change_count() -> Option<isize> {
    if !clipboard_sync_enabled() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        run_sync(appkit::clipboard_change_count)
    }
    #[cfg(target_os = "ios")]
    {
        run_sync(uikit::clipboard_change_count)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    None
}

/// Show a native centered macOS progress window (no-op in headless mode).
pub fn progress_window_open(title: String, detail: String, total: usize) {
    #[cfg(target_os = "macos")]
    if active() {
        let _ = run_sync(move || appkit::progress_window_open(&title, &detail, total));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (title, detail, total);
}

/// Update the native macOS progress window (non-blocking from worker threads; no-op when headless).
pub fn progress_window_update(detail: String, done: usize, total: usize) {
    #[cfg(target_os = "macos")]
    if active() {
        run_async(move || appkit::progress_window_update(&detail, done, total));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (detail, done, total);
}

/// Close the native macOS progress window if open (no-op in headless mode).
pub fn progress_window_close() {
    #[cfg(target_os = "macos")]
    if active() {
        let _ = run_sync(appkit::progress_window_close);
    }
}

#[cfg(test)]
pub(crate) type TestTaskDialogPresenter = Box<
    dyn FnMut(
        &str,
        &str,
        &[(String, String)],
        Option<TaskDialogProgressState>,
        &[String],
        &[bool],
        Option<usize>,
        &[String],
        &[bool],
        Option<usize>,
        Option<&str>,
        bool,
        &mut dyn FnMut(TaskDialogEvent),
    ) -> TaskDialogOutcome,
>;

#[cfg(test)]
pub(crate) type TestTaskDialogUpdater = Box<dyn FnMut(u64, &TaskDialogLiveUpdate)>;

#[cfg(test)]
thread_local! {
    static TEST_TASK_DIALOG_PRESENTER: std::cell::RefCell<Option<TestTaskDialogPresenter>> =
        const { std::cell::RefCell::new(None) };
    static TEST_TASK_DIALOG_UPDATER: std::cell::RefCell<Option<TestTaskDialogUpdater>> =
        const { std::cell::RefCell::new(None) };
    static LAST_TEST_TASK_DIALOG_ALLOW_CANCELLATION: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    static LAST_TEST_TASK_DIALOG_VERIFICATION_ENABLED: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    static LAST_TEST_TASK_DIALOG_CANCEL_BUTTON_IDX: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_test_task_dialog_presenter(hook: Option<TestTaskDialogPresenter>) {
    TEST_TASK_DIALOG_PRESENTER.with(|cell| *cell.borrow_mut() = hook);
}

#[cfg(test)]
pub(crate) fn set_test_task_dialog_updater(hook: Option<TestTaskDialogUpdater>) {
    TEST_TASK_DIALOG_UPDATER.with(|cell| *cell.borrow_mut() = hook);
}

#[cfg(test)]
pub(crate) fn last_test_task_dialog_allow_cancellation() -> bool {
    LAST_TEST_TASK_DIALOG_ALLOW_CANCELLATION.with(|c| c.get())
}

#[cfg(test)]
pub(crate) fn last_test_task_dialog_verification_enabled() -> bool {
    LAST_TEST_TASK_DIALOG_VERIFICATION_ENABLED.with(|c| c.get())
}

#[cfg(test)]
pub(crate) fn last_test_task_dialog_cancel_button_idx() -> Option<usize> {
    LAST_TEST_TASK_DIALOG_CANCEL_BUTTON_IDX.with(|c| c.get())
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn invoke_test_task_dialog_presenter(
    caption: &str,
    text: &str,
    links: &[(String, String)],
    progress: Option<TaskDialogProgressState>,
    buttons: &[String],
    button_enabled: &[bool],
    default_button_idx: Option<usize>,
    cancel_button_idx: Option<usize>,
    allow_cancellation: bool,
    radios: &[String],
    radio_enabled: &[bool],
    default_radio_idx: Option<usize>,
    verification_text: Option<&str>,
    verification_checked: bool,
    verification_enabled: bool,
    on_event: &mut dyn FnMut(TaskDialogEvent),
) -> Option<TaskDialogOutcome> {
    LAST_TEST_TASK_DIALOG_ALLOW_CANCELLATION.with(|c| c.set(allow_cancellation));
    LAST_TEST_TASK_DIALOG_VERIFICATION_ENABLED.with(|c| c.set(verification_enabled));
    LAST_TEST_TASK_DIALOG_CANCEL_BUTTON_IDX.with(|c| c.set(cancel_button_idx));
    TEST_TASK_DIALOG_PRESENTER.with(|cell| {
        cell.borrow_mut().as_mut().map(|f| {
            f(
                caption,
                text,
                links,
                progress,
                buttons,
                button_enabled,
                default_button_idx,
                radios,
                radio_enabled,
                default_radio_idx,
                verification_text,
                verification_checked,
                on_event,
            )
        })
    })
}

#[cfg(test)]
fn invoke_test_task_dialog_updater(session_id: u64, update: &TaskDialogLiveUpdate) {
    TEST_TASK_DIALOG_UPDATER.with(|cell| {
        if let Some(f) = cell.borrow_mut().as_mut() {
            f(session_id, update);
        }
    });
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordedControlOp {
    Focus(usize),
    Unfocus(usize),
    ClearWindowFocus(usize),
    SetPasswordMode(usize, bool),
    SetEnabled(usize, bool),
}

#[cfg(test)]
fn control_op_log() -> &'static Mutex<Option<Vec<RecordedControlOp>>> {
    static LOG: OnceLock<Mutex<Option<Vec<RecordedControlOp>>>> = OnceLock::new();
    LOG.get_or_init(|| Mutex::new(None))
}

#[cfg(test)]
fn record_control_op(op: RecordedControlOp) {
    if let Ok(mut guard) = control_op_log().lock() {
        if let Some(ref mut v) = *guard {
            v.push(op);
        }
    }
}

#[cfg(test)]
pub(crate) fn capture_control_ops<R>(f: impl FnOnce() -> R) -> (R, Vec<RecordedControlOp>) {
    {
        let mut guard = control_op_log().lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Vec::new());
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            if let Ok(mut guard) = control_op_log().lock() {
                *guard = None;
            }
        }
    }
    let _reset = Reset;
    let res = f();
    let ops = control_op_log()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default();
    (res, ops)
}

#[cfg(test)]
mod viewport_mapping_tests {
    use super::*;

    #[test]
    fn non_native_fullscreen_pointer_and_cursor_warp_roundtrip_on_ultrawide() {
        // 1920x1080 logical ALLOW_MODE_SWITCH fullscreen on a 3440x1440 ultrawide display:
        // rendered viewport is 2560x1440 centered at x=440 (440px black pillarboxes).
        let vp = PresentViewport::aspect_fit(1920, 1080, 3440, 1440);
        let origin = POINT { x: 0, y: 0 };
        let logical = (1920, 1080);

        // Display center (1720, 720) -> logical center (960, 540).
        let (in_vp, client, screen) = map_content_px_to_logical(vp, origin, logical, 1720.0, 720.0);
        assert!(in_vp);
        assert_eq!(client, POINT { x: 960, y: 540 });
        assert_eq!(screen, POINT { x: 960, y: 540 });

        // Image edges map cleanly to [0..1919] x [0..1079].
        let (in_tl, tl_c, _) = map_content_px_to_logical(vp, origin, logical, 440.0, 0.0);
        assert!(in_tl);
        assert_eq!(tl_c, POINT { x: 0, y: 0 });
        let (in_br, br_c, _) = map_content_px_to_logical(vp, origin, logical, 2999.0, 1439.0);
        assert!(in_br);
        assert_eq!(br_c, POINT { x: 1919, y: 1079 });

        // Black pillarbox bars are flagged outside viewport with clamped `client` edge
        // and unclamped `screen` strictly outside `[0, 1920)` so `cursor::clip_violation`
        // warps clipped cursors back onto the viewport boundary.
        let (in_bar, bar_c, bar_s) = map_content_px_to_logical(vp, origin, logical, 100.0, 720.0);
        assert!(!in_bar);
        assert_eq!(bar_c, POINT { x: 0, y: 540 });
        assert!(bar_s.x < 0 && bar_s.y == 540, "expected unclamped negative screen.x, got {bar_s:?}");

        let (in_bar_near, _, bar_near_s) = map_content_px_to_logical(vp, origin, logical, 439.5, 720.0);
        assert!(!in_bar_near);
        assert!(bar_near_s.x < 0, "0.5px left of viewport must stay < 0 for clipping: {bar_near_s:?}");

        let (in_bar_right, bar_rc, bar_rs) = map_content_px_to_logical(vp, origin, logical, 3000.0, 720.0);
        assert!(!in_bar_right);
        assert_eq!(bar_rc, POINT { x: 1919, y: 540 });
        assert!(bar_rs.x >= 1920, "right pillarbox must stay >= 1920 for clipping: {bar_rs:?}");

        // Inverse warp mapping: logical (960, 540) -> native center (1720, 720).
        let (dx, dy) = map_logical_screen_to_content_px(vp, origin, logical, POINT { x: 960, y: 540 }).unwrap();
        assert!((dx - 1720.0).abs() < 1e-6);
        assert!((dy - 720.0).abs() < 1e-6);

        // Point outside logical bounds returns None so multi-monitor SetCursorPos falls back.
        assert_eq!(map_logical_screen_to_content_px(vp, origin, logical, POINT { x: 2500, y: 540 }), None);
    }

    #[test]
    fn same_aspect_scaled_fullscreen_and_windowed_identity_mapping() {
        // 1600x900 logical fullscreen on 1920x1080 display (scaled 1.2x, no black bars).
        let vp_scaled = PresentViewport::aspect_fit(1600, 900, 1920, 1080);
        assert!(!vp_scaled.is_boxed());
        let (in_vp, c, s) = map_content_px_to_logical(vp_scaled, POINT { x: 0, y: 0 }, (1600, 900), 960.0, 540.0);
        assert!(in_vp);
        assert_eq!(c, POINT { x: 800, y: 450 });
        assert_eq!(s, POINT { x: 800, y: 450 });
        let (dx, dy) = map_logical_screen_to_content_px(vp_scaled, POINT { x: 0, y: 0 }, (1600, 900), POINT { x: 800, y: 450 }).unwrap();
        assert!((dx - 960.0).abs() < 1e-6);
        assert!((dy - 540.0).abs() < 1e-6);

        // Windowed 1600x900 at (160, 84) with 1600x900 swapchain: 1:1 identity.
        let vp_id = PresentViewport::aspect_fit(1600, 900, 1600, 900);
        let (in_id, cid, sid) = map_content_px_to_logical(vp_id, POINT { x: 160, y: 84 }, (1600, 900), 800.0, 450.0);
        assert!(in_id);
        assert_eq!(cid, POINT { x: 800, y: 450 });
        assert_eq!(sid, POINT { x: 960, y: 534 });
        assert_eq!(map_logical_screen_to_content_px(vp_id, POINT { x: 160, y: 84 }, (1600, 900), POINT { x: 960, y: 534 }), None);

        // WindowShared fallback uses logical_client_size before a swapchain attaches.
        let shared = Arc::new(WindowShared {
            layer: 0,
            client_px: AtomicU64::new(3440u64 | (1440u64 << 32)),
            logical_origin_px: AtomicU64::new(0),
            logical_size_px: AtomicU64::new(1920u64 | (1080u64 << 32)),
            swapchain_px: AtomicU64::new(0),
            scale: AtomicU64::new(1.0f64.to_bits()),
            occluded: AtomicBool::new(false),
        });
        let hwnd = 0x7F00_0001_9988usize;
        register_shared(hwnd, shared);
        let (in_sh, c_sh, s_sh) = map_window_content_px(hwnd, 1720.0, 720.0).unwrap();
        assert!(in_sh);
        assert_eq!(c_sh, POINT { x: 960, y: 540 });
        assert_eq!(s_sh, POINT { x: 960, y: 540 });
        let (wx, wy) = map_window_logical_screen_to_content_px(hwnd, POINT { x: 960, y: 540 }).unwrap();
        assert!((wx - 1720.0).abs() < 1e-6);
        assert!((wy - 720.0).abs() < 1e-6);
        unregister_shared(hwnd);
    }
}
