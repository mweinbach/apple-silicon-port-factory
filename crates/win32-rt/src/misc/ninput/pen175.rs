//! Retail Windows 10/11 x64 `ninput.dll` downlevel input handler and
//! configuration exports (`DefaultInputHandler` `#1`, `#2506`).
//!
//! # Static ABI & behavior evidence
//! Verified read-only via `llvm-objdump -d --x86-asm-syntax=intel` and PE/PDB
//! inspection against SHA-256 verified retail x64 `ninput.dll`
//! (`10.0.26100.712`, SHA-256 `565c210fd78a541089348c3bd4bed080bc2e5fca6e30f06a1b4daeeb466da9ca`)
//! and `ninput.pdb` (`pass42-ninput.map`):
//!
//! - **Ordinal `1`, named export `DefaultInputHandler`** (PE export name table
//!   exports unmangled `"DefaultInputHandler"` at ordinal `1`, RVA `0x2c010`;
//!   PDB internal symbol `?DefaultInputHandler@@YA_JPEAUHWND__@@I_K_J@Z`):
//!   `(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT`.
//!   Always returns `0`. Maintains per-thread `CDefaultInputHandler` state with
//!   reentrancy guards (`in_pointer`, `in_gesture`, `in_flick`):
//!   - `WM_SETTINGCHANGE (0x001A)` / `WM_DISPLAYCHANGE (0x007E)` (`0x2c0a7..0x2c117`):
//!     refreshes cached screen metrics and increments global generation counters.
//!   - `WM_POINTER*` (`0x0241..=0x0243`, `0x0245..=0x0247`, `0x024C`, `0x0251`,
//!     `0x0252`) (`0x2c1d4..0x2c42c`, `0x2ca90..0x2d718`): queries `GetPointerType`
//!     and `GetPointerPenInfo`/`GetPointerTouchInfo` for the calling thread's active
//!     frame:
//!     - `PT_PEN (3)` (`CInteractivePenContext::_dispatch`, `0x29ed0..0x2a295`):
//!       ignores non-primary contacts; promotes in-air hover via `PromotePointer`;
//!       selects `PenAsMouse (1)` when `s_penInteractionModel == 1` (or `SPI 0x2026`
//!       returns `1`) or `PEN_FLAG_BARREL (0x1)` is set, `WmTouch (2)` when
//!       `IsTouchWindow(hwnd)` is true, else `InteractivePen (3)` which converts
//!       pen drags into `WM_GESTURE` (`GID_BEGIN`/`GID_PAN`/`GID_END`) and
//!       stationary taps into promoted mouse clicks.
//!     - `PT_TOUCH (2)` (`CTouchContext::_dispatch`, `0x2ac30`): respects
//!       `IsTouchWindow` and `GetGestureConfig`; translates single-finger drags into
//!       `WM_GESTURE` (`GID_PAN`), two-finger pinch/spread into `WM_GESTURE`
//!       (`GID_ZOOM`), and stationary taps into promoted mouse clicks.
//!     - `PT_MOUSE (4)` / `PT_POINTER (1)` (`0x2ce13`): ignored cleanly.
//!   - `WM_GESTURE (0x0119)` (`CDefaultGestureHandler::_HandleGesture`,
//!     `0x3ef54..0x3f040`): reads 56-byte `GESTUREINFO` via `GetGestureInfo`,
//!     always closes the handle via `CloseGestureInfoHandle`, validates
//!     `wParam == gi.dwID` (`0x3efd1`), and executes fallback actions:
//!     - `GID_PAN (4)` (`CGenericPanner` `0x392a0..0x39ca8`, `CMouseWheelPanner`
//!       `0x396e8..0x398c2`): scales displacement by `s_dwVerticalSpeedPct` /
//!       `s_dwHorizontalSpeedPct` (`(delta * pct/100.0 + 0.5)`), scrolls live
//!       standard scrollbars via `WM_VSCROLL`/`WM_HSCROLL` (`SetScrollPos` +
//!       `SB_THUMBTRACK`/`SB_THUMBPOSITION`/`SB_ENDSCROLL` for `ScrollbarMethod`
//!       `0|1`, or `SendMessageTimeoutW` `SB_LINEDOWN`/`SB_LINEUP` stepping for
//!       `ScrollbarMethod == 2`) or injects guest `SendInput`
//!       `MOUSEEVENTF_WHEEL`/`MOUSEEVENTF_HWHEEL` (with `MI_WP_SIGNATURE | 0x80`
//!       = `0xFF515780`, horizontal negated at `0x3982f`, quantized by
//!       `s_dwWheelDelta`).
//!     - `GID_ZOOM (3)` (`CCtrlMouseWheelAction`, `0x40f00..0x41997`, `0x4362c`,
//!       `0x4cce0`): vetoes `SysListView32` inside `SHELLDLL_DefView`; injects
//!       guest `VK_CONTROL` down + `SendInput` `MOUSEEVENTF_WHEEL` `+/-120`
//!       when zoom distance crosses the `6%` and `12 px` thresholds, and releases
//!       `VK_CONTROL` on `GF_END` (`0x4`).
//!
//! - **Ordinal `2506` (`-noname`, ordinal-only `ConfigureDownlevelInput`)**
//!   (RVA `0x3e9f0..0x3ee82`): `(args: *const u8) -> ()`.
//!   Copies up to `MAX_PATH (260)` bytes (returning without mutating globals on
//!   null, unreadable guest memory, or length `>= 260`), tokenizes on ASCII space
//!   `' '`, matches 9 switches case-insensitively (`_stricmp`), parses base-10
//!   values (`strtoul`), and updates the shared downlevel globals with exact retail
//!   clamping/reset rules (`-VerticalScrollMode`, `-HorizontalScrollMode`,
//!   `-VerticalSpeedPct`, `-HorizontalSpeedPct`, `-ScrollbarMethod`, `-WheelDelta`,
//!   `-ZoomMethod`, `-ZoomModifiers`, `-PenInteractionModel`).
//!
//! # Mixed-float ABI audit
//! Neither `DefaultInputHandler` nor `ConfigureDownlevelInput` passes or returns
//! floating-point values by register. Plain `extern "win64"` functions are ABI-exact
//! on both `aarch64` and `x86_64`.

use crate::kernel32::memory::read_guest_io_bytes;
use crate::types::{FALSE, HWND, TRUE};
use crate::user32::{
    controls, cursor, guest, input, message, misc, window, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Win32 Message, Pointer, Gesture & Scrollbar Constants
// ---------------------------------------------------------------------------

const WM_SETTINGCHANGE: u32 = 0x001A;
const WM_DISPLAYCHANGE: u32 = 0x007E;
const WM_HSCROLL: u32 = 0x0114;
const WM_VSCROLL: u32 = 0x0115;
const WM_GESTURE: u32 = 0x0119;
const WM_GESTURENOTIFY: u32 = 0x011A;

const WM_NCPOINTERUPDATE: u32 = 0x0241;
const WM_NCPOINTERDOWN: u32 = 0x0242;
const WM_NCPOINTERUP: u32 = 0x0243;
const WM_POINTERUPDATE: u32 = 0x0245;
const WM_POINTERDOWN: u32 = 0x0246;
const WM_POINTERUP: u32 = 0x0247;
const WM_POINTERCAPTURECHANGED: u32 = 0x024C;
const WM_POINTERROUTEDTO: u32 = 0x0251;
const WM_POINTERROUTEDAWAY: u32 = 0x0252;

const PT_TOUCH: u32 = 2;
const PT_PEN: u32 = 3;

const POINTER_FLAG_INCONTACT: u32 = 0x0000_0004;
const POINTER_FLAG_PRIMARY: u32 = 0x0000_2000;
const POINTER_FLAG_CANCELED: u32 = 0x0000_8000;
const POINTER_FLAG_DOWN: u32 = 0x0001_0000;
const POINTER_FLAG_UP: u32 = 0x0004_0000;

const PEN_FLAG_BARREL: u32 = 0x0000_0001;

const GID_BEGIN: u32 = 1;
const GID_END: u32 = 2;
const GID_ZOOM: u32 = 3;
const GID_PAN: u32 = 4;

const GF_BEGIN: u32 = 0x0000_0001;
const GF_END: u32 = 0x0000_0004;

const GC_ALLGESTURES: u32 = 0x0000_0001;
const GC_ZOOM: u32 = 0x0000_0001;
const GC_PAN: u32 = 0x0000_0001;
const GC_PAN_SINGLE_VERT: u32 = 0x0000_0002;
const GC_PAN_SINGLE_HORZ: u32 = 0x0000_0004;

const SB_HORZ: i32 = 0;
const SB_VERT: i32 = 1;
const SB_LINEUP: usize = 0;
const SB_LINEDOWN: usize = 1;
const SB_THUMBPOSITION: usize = 4;
const SB_THUMBTRACK: usize = 5;
const SB_ENDSCROLL: usize = 8;

const OBJID_VSCROLL: i32 = -5;
const OBJID_HSCROLL: i32 = -6;
const STATE_SYSTEM_UNAVAILABLE: u32 = 0x0000_0001;
const STATE_SYSTEM_INVISIBLE: u32 = 0x0000_8000;
const STATE_SYSTEM_OFFSCREEN: u32 = 0x0001_0000;

const SIF_ALL: u32 = 0x0017;
const SMTO_ABORTIFHUNG: u32 = 0x0002;

const INPUT_MOUSE: u32 = 0;
const INPUT_KEYBOARD: u32 = 1;
const MOUSEEVENTF_WHEEL: u32 = 0x0800;
const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const VK_CONTROL: u16 = 0x0011;
const WHEEL_DELTA: i32 = 120;

const MI_WP_TOUCH_EXTRA: usize = 0xFF51_5780;
const SPI_GETPENINTERACTIONMODEL: u32 = 0x2026;

const MAX_CONFIG_ARG_BYTES: usize = 260; // 0x104 (MAX_PATH) in retail 0x3ea1e
const PAN_START_THRESHOLD_PX: i32 = 8;
const ZOOM_START_DELTA_PX: i32 = 10;
const ZOOM_RATIO_THRESHOLD: f64 = 0.06; // 0x3faeb851e0000000 in retail 0x4170e
const ZOOM_MIN_DELTA_PX: u32 = 12; // 0x0c in retail 0x41718

const GESTURE_INFO_SIZE: usize = 56;
const POINTER_TOUCH_INFO_SIZE: usize = 144;
const POINTER_PEN_INFO_SIZE: usize = 120;
const SCROLL_INFO_SIZE: usize = 28;
const SCROLL_BAR_INFO_SIZE: usize = 60;
const INPUT_SIZE: usize = 40;

const PEN_MODE_MOUSE: u32 = 1;
const PEN_MODE_WM_TOUCH: u32 = 2;
const PEN_MODE_INTERACTIVE: u32 = 3;

// ---------------------------------------------------------------------------
// Process-Wide Downlevel Configuration Globals (`#2506 ConfigureDownlevelInput`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DownlevelConfig {
    vertical_scroll_mode: u32,
    horizontal_scroll_mode: u32,
    vertical_speed_pct: u32,
    horizontal_speed_pct: u32,
    scrollbar_method: u32,
    wheel_delta: i32,
    zoom_method: u8,
    zoom_modifiers: u8,
    pen_interaction_model: u32,
}

impl Default for DownlevelConfig {
    fn default() -> Self {
        // Exact retail initial values from ninput.dll .data/.bss (0x6c23c..0x6cc94).
        Self {
            vertical_scroll_mode: 0,
            horizontal_scroll_mode: 0,
            vertical_speed_pct: 100,
            horizontal_speed_pct: 100,
            scrollbar_method: 0,
            wheel_delta: -1,
            zoom_method: 0,
            zoom_modifiers: 0,
            pen_interaction_model: 0,
        }
    }
}

impl DownlevelConfig {
    /// Retail `GetScrollConfigOverrideInitOnceCallback` (`0x422fa..0x4230f`):
    /// when `s_dwWheelDelta == -1` (unconfigured), resolves via `SetWheelDelta(1)` -> `1`.
    fn effective_wheel_delta(self) -> i32 {
        if self.wheel_delta <= 0 {
            1
        } else {
            self.wheel_delta
        }
    }
}

static CONFIG: OnceLock<Mutex<DownlevelConfig>> = OnceLock::new();
static SETTING_CHANGE_GEN: AtomicU32 = AtomicU32::new(0);
static DISPLAY_CHANGE_GEN: AtomicU32 = AtomicU32::new(0);
static NEXT_GESTURE_INSTANCE: AtomicU32 = AtomicU32::new(1);

fn config_lock() -> &'static Mutex<DownlevelConfig> {
    CONFIG.get_or_init(|| Mutex::new(DownlevelConfig::default()))
}

fn config_snapshot() -> DownlevelConfig {
    *config_lock().lock().unwrap_or_else(|e| e.into_inner())
}

/// Retail `CMouseWheelPanner::SetWheelDelta` (`0x42740`):
/// `<= 1` -> `1`, `2..=40` -> `40`, `> 40` -> `120`.
fn quantize_wheel_delta(val: i32) -> i32 {
    if val <= 1 {
        1
    } else if val <= 40 {
        40
    } else {
        WHEEL_DELTA
    }
}

/// Parse a base-10 unsigned 32-bit integer matching C `strtoul(tok, NULL, 10)`.
fn parse_strtoul_base10(tok: &[u8]) -> u32 {
    let mut i = 0usize;
    while i < tok.len() && matches!(tok[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let mut neg = false;
    if i < tok.len() {
        if tok[i] == b'-' {
            neg = true;
            i += 1;
        } else if tok[i] == b'+' {
            i += 1;
        }
    }
    let mut acc: u64 = 0;
    let mut overflow = false;
    while i < tok.len() && tok[i].is_ascii_digit() {
        let d = (tok[i] - b'0') as u64;
        if let Some(next) = acc.checked_mul(10).and_then(|v| v.checked_add(d)) {
            if next > u32::MAX as u64 {
                overflow = true;
                acc = u32::MAX as u64;
            } else {
                acc = next;
            }
        } else {
            overflow = true;
            acc = u32::MAX as u64;
        }
        i += 1;
    }
    if overflow {
        u32::MAX
    } else if neg {
        (acc as u32).wrapping_neg()
    } else {
        acc as u32
    }
}

/// Safely read a NUL-terminated ANSI string strictly `< MAX_CONFIG_ARG_BYTES`
/// from guest memory, validating every touched byte before reading.
unsafe fn read_config_args(args: *const u8) -> Option<Vec<u8>> {
    if args.is_null() {
        return None;
    }
    let base = args as usize;
    let mut out = Vec::with_capacity(64);
    for i in 0..MAX_CONFIG_ARG_BYTES {
        let addr = base.checked_add(i)?;
        if !guest::valid(addr, 1, false) {
            return None;
        }
        let mut b = [0u8; 1];
        if read_guest_io_bytes(addr as *const u8, &mut b).is_err() {
            return None;
        }
        if b[0] == 0 {
            return Some(out);
        }
        out.push(b[0]);
    }
    // Length >= 260 (truncation): retail `0x3ea4e..0x3ea5c` returns without parsing.
    None
}

/// `#2506` (`ConfigureDownlevelInput`, RVA `0x3e9f0`, ordinal-only `-noname`).
///
/// Parses space-delimited switches controlling `DefaultInputHandler`'s downlevel
/// scroll, wheel, zoom, and pen interaction model behavior.
pub unsafe extern "win64" fn ConfigureDownlevelInput(args: *const u8) {
    let Some(buf) = read_config_args(args) else {
        return;
    };
    let mut tokens = buf.split(|&b| b == b' ').filter(|s| !s.is_empty());
    let mut cfg = config_lock().lock().unwrap_or_else(|e| e.into_inner());
    while let Some(flag) = tokens.next() {
        if flag.eq_ignore_ascii_case(b"-VerticalScrollMode") {
            let Some(v) = tokens.next() else { break };
            let n = parse_strtoul_base10(v);
            cfg.vertical_scroll_mode = if n < 3 { n } else { 0 };
        } else if flag.eq_ignore_ascii_case(b"-HorizontalScrollMode") {
            let Some(v) = tokens.next() else { break };
            let n = parse_strtoul_base10(v);
            cfg.horizontal_scroll_mode = if n < 3 { n } else { 0 };
        } else if flag.eq_ignore_ascii_case(b"-VerticalSpeedPct") {
            let Some(v) = tokens.next() else { break };
            let n = parse_strtoul_base10(v);
            cfg.vertical_speed_pct = n.clamp(1, 10_000);
        } else if flag.eq_ignore_ascii_case(b"-HorizontalSpeedPct") {
            let Some(v) = tokens.next() else { break };
            let n = parse_strtoul_base10(v);
            cfg.horizontal_speed_pct = n.clamp(1, 10_000);
        } else if flag.eq_ignore_ascii_case(b"-ScrollbarMethod") {
            let Some(v) = tokens.next() else { break };
            let n = parse_strtoul_base10(v);
            cfg.scrollbar_method = if n < 3 { n } else { 0 };
        } else if flag.eq_ignore_ascii_case(b"-WheelDelta") {
            let Some(v) = tokens.next() else { break };
            let n = parse_strtoul_base10(v) as i32;
            cfg.wheel_delta = quantize_wheel_delta(n);
        } else if flag.eq_ignore_ascii_case(b"-ZoomMethod") {
            let Some(v) = tokens.next() else { break };
            cfg.zoom_method = parse_strtoul_base10(v) as u8;
        } else if flag.eq_ignore_ascii_case(b"-ZoomModifiers") {
            let Some(v) = tokens.next() else { break };
            cfg.zoom_modifiers = parse_strtoul_base10(v) as u8;
        } else if flag.eq_ignore_ascii_case(b"-PenInteractionModel") {
            let Some(v) = tokens.next() else { break };
            let n = parse_strtoul_base10(v);
            cfg.pen_interaction_model = if n <= 2 { n } else { 0 };
        }
    }
}

// ---------------------------------------------------------------------------
// Per-Thread Downlevel Input Handler State (`CDefaultInputHandler`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct PointerTrack {
    hwnd: usize,
    kind: u32,
    pen_mode: u32,
    start_pt: POINT,
    last_pt: POINT,
    panning: bool,
    gesture_instance: u32,
}

#[derive(Clone, Copy)]
struct TouchZoomTrack {
    hwnd: usize,
    id_a: u32,
    id_b: u32,
    start_dist: u32,
    last_dist: u32,
    zooming: bool,
    gesture_instance: u32,
}

#[derive(Clone, Copy)]
struct ScrollBarState {
    min: i32,
    max: i32,
    page: i32,
    start_pos: i32,
    cur_pos: i32,
    scrolled: bool,
}

#[derive(Clone, Copy)]
struct WheelPanner {
    remainder: f64,
    prev_pt: POINT,
    horizontal: bool,
}

impl WheelPanner {
    fn new(start_pt: POINT, horizontal: bool) -> Self {
        Self {
            remainder: 0.0,
            prev_pt: start_pt,
            horizontal,
        }
    }

    /// Retail `CMouseWheelPanner::Pan` (`0x396e8..0x398c2`).
    /// Returns `Some(mouse_data)` when enough displacement has accumulated to
    /// emit a guest `MOUSEEVENTF_WHEEL` / `MOUSEEVENTF_HWHEEL` event.
    fn step(&mut self, cur_pt: POINT, speed_pct: u32, wheel_delta: i32) -> Option<i32> {
        let delta_px = if self.horizontal {
            cur_pt.x.saturating_sub(self.prev_pt.x)
        } else {
            cur_pt.y.saturating_sub(self.prev_pt.y)
        };
        if delta_px == 0 {
            return None;
        }
        let wd = wheel_delta.max(1);
        let raw_units = (f64::from(speed_pct) / 100.0) * f64::from(delta_px) / 12.0;
        let total = raw_units + self.remainder;
        let mut steps = (total / f64::from(wd)).trunc() as i32;
        if self.horizontal {
            steps = steps.wrapping_neg();
        }
        self.prev_pt = cur_pt;
        if steps == 0 {
            self.remainder = total;
            return None;
        }
        let consumed = ((total / f64::from(wd)).trunc() as i32).wrapping_mul(wd);
        self.remainder = total - f64::from(consumed);
        Some(steps.wrapping_mul(wd))
    }
}

struct GenericPanner {
    client_rect: RECT,
    vert: Option<ScrollBarState>,
    horz: Option<ScrollBarState>,
    wheel_vert: WheelPanner,
    wheel_horz: WheelPanner,
}

struct ZoomAction {
    anchor_dist: u32,
    ctrl_injected: bool,
    vetoed: bool,
}

struct ActiveGesture {
    hwnd: usize,
    instance_id: u32,
    gesture_id: u32,
    start_pt: POINT,
    panner: Option<GenericPanner>,
    zoom: Option<ZoomAction>,
}

#[derive(Default)]
struct HandlerData {
    pointers: HashMap<u32, PointerTrack>,
    touch_zoom: Option<TouchZoomTrack>,
    active_gesture: Option<ActiveGesture>,
    cached_screen: RECT,
}

struct ThreadHandler {
    in_pointer: Cell<bool>,
    in_gesture: Cell<bool>,
    in_flick: Cell<bool>,
    data: RefCell<HandlerData>,
}

impl ThreadHandler {
    fn new() -> Self {
        Self {
            in_pointer: Cell::new(false),
            in_gesture: Cell::new(false),
            in_flick: Cell::new(false),
            data: RefCell::new(HandlerData::default()),
        }
    }
}

thread_local! {
    static HANDLER: ThreadHandler = ThreadHandler::new();
}

struct ReentryGuard<'a>(&'a Cell<bool>);
impl<'a> ReentryGuard<'a> {
    fn try_enter(flag: &'a Cell<bool>, blocked_a: &Cell<bool>, blocked_b: &Cell<bool>) -> Option<Self> {
        if flag.get() || blocked_a.get() || blocked_b.get() {
            return None;
        }
        flag.set(true);
        Some(Self(flag))
    }
}
impl Drop for ReentryGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

// ---------------------------------------------------------------------------
// Low-Level Guest Win32 Helpers (strictly guest-local, zero host changes)
// ---------------------------------------------------------------------------

fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

fn rd_i32(buf: &[u8], off: usize) -> i32 {
    i32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

fn rd_i16(buf: &[u8], off: usize) -> i16 {
    i16::from_le_bytes(buf[off..off + 2].try_into().unwrap())
}

fn rd_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

fn rd_usize(buf: &[u8], off: usize) -> usize {
    rd_u64(buf, off) as usize
}

fn wr_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn wr_i16(buf: &mut [u8], off: usize, v: i16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn wr_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn next_gesture_instance() -> u32 {
    let v = NEXT_GESTURE_INSTANCE.fetch_add(1, Ordering::Relaxed);
    if v == 0 {
        NEXT_GESTURE_INSTANCE.fetch_add(1, Ordering::Relaxed)
    } else {
        v
    }
}

fn point_distance(a: POINT, b: POINT) -> u32 {
    let dx = f64::from(a.x.saturating_sub(b.x));
    let dy = f64::from(a.y.saturating_sub(b.y));
    (dx * dx + dy * dy).sqrt().round().clamp(0.0, f64::from(u32::MAX)) as u32
}

fn point_midpoint(a: POINT, b: POINT) -> POINT {
    POINT {
        x: a.x.saturating_add(b.x) / 2,
        y: a.y.saturating_add(b.y) / 2,
    }
}

unsafe fn post_gesture(hwnd: usize, id: u32, flags: u32, pt: POINT, instance: u32, args: u64) {
    let Some(w) = window::get(hwnd) else { return };
    let tid = w.tid;
    drop(w);
    let mut raw = [0u8; GESTURE_INFO_SIZE];
    wr_u32(&mut raw, 0x00, GESTURE_INFO_SIZE as u32);
    wr_u32(&mut raw, 0x04, flags);
    wr_u32(&mut raw, 0x08, id);
    wr_u64(&mut raw, 0x10, hwnd as u64);
    wr_i16(&mut raw, 0x18, pt.x as i16);
    wr_i16(&mut raw, 0x1A, pt.y as i16);
    wr_u32(&mut raw, 0x1C, instance);
    wr_u32(&mut raw, 0x20, instance);
    wr_u64(&mut raw, 0x28, args);
    let _ = input::inject_gesture_packet(hwnd, tid, &raw, &[]);
}

unsafe fn send_wheel_input(pt: POINT, horizontal: bool, delta: i32) {
    // Update only the guest virtual cursor (never warp the host pointer).
    cursor::set_cached_pos(pt);
    let mut inp = [0u8; INPUT_SIZE];
    wr_u32(&mut inp, 0, INPUT_MOUSE);
    wr_u32(&mut inp, 16, delta as u32);
    wr_u32(
        &mut inp,
        20,
        if horizontal {
            MOUSEEVENTF_HWHEEL
        } else {
            MOUSEEVENTF_WHEEL
        },
    );
    wr_u64(&mut inp, 32, MI_WP_TOUCH_EXTRA as u64);
    let _ = misc::SendInput(1, inp.as_ptr(), INPUT_SIZE as i32);
}

unsafe fn inject_ctrl_key(down: bool) {
    let scan = input::MapVirtualKeyW(u32::from(VK_CONTROL), 0) as u16;
    let mut inp = [0u8; INPUT_SIZE];
    wr_u32(&mut inp, 0, INPUT_KEYBOARD);
    inp[8..10].copy_from_slice(&VK_CONTROL.to_le_bytes());
    inp[10..12].copy_from_slice(&scan.to_le_bytes());
    wr_u32(&mut inp, 12, if down { 0 } else { KEYEVENTF_KEYUP });
    wr_u64(&mut inp, 24, MI_WP_TOUCH_EXTRA as u64);
    let _ = misc::SendInput(1, inp.as_ptr(), INPUT_SIZE as i32);

    // Retail `0x41959..0x4198b`: synchronize thread keyboard state bit 0x80 for VK_CONTROL.
    let mut kb = [0u8; 256];
    if input::GetKeyboardState(kb.as_mut_ptr()) != FALSE {
        if down {
            kb[VK_CONTROL as usize] |= 0x80;
        } else {
            kb[VK_CONTROL as usize] &= 0x7F;
        }
        let _ = input::SetKeyboardState(kb.as_ptr());
    }
}

unsafe fn probe_scrollbar(hwnd: HWND, obj_id: i32, bar: i32) -> Option<ScrollBarState> {
    let mut sbi = [0u8; SCROLL_BAR_INFO_SIZE];
    wr_u32(&mut sbi, 0, SCROLL_BAR_INFO_SIZE as u32);
    if controls::GetScrollBarInfo(hwnd, obj_id, sbi.as_mut_ptr()) == FALSE {
        return None;
    }
    let state0 = rd_u32(&sbi, 36);
    if state0 & (STATE_SYSTEM_INVISIBLE | STATE_SYSTEM_OFFSCREEN | STATE_SYSTEM_UNAVAILABLE) != 0 {
        return None;
    }
    let mut si = [0u8; SCROLL_INFO_SIZE];
    wr_u32(&mut si, 0, SCROLL_INFO_SIZE as u32);
    wr_u32(&mut si, 4, SIF_ALL);
    if controls::GetScrollInfo(hwnd, bar, si.as_mut_ptr()) == FALSE {
        return None;
    }
    let min = rd_i32(&si, 8);
    let max = rd_i32(&si, 12);
    let page = rd_u32(&si, 16) as i32;
    let pos = rd_i32(&si, 20);
    let max_pos = max.saturating_sub((page - 1).max(0));
    if max <= min || max_pos <= min {
        return None;
    }
    Some(ScrollBarState {
        min,
        max,
        page: page.max(1),
        start_pos: pos,
        cur_pos: pos,
        scrolled: false,
    })
}

/// Retail `CGenericPanner::_SendScroll` (`0x399b0..0x39c14`).
unsafe fn send_scroll(
    hwnd: HWND,
    bar: i32,
    scroll_msg: u32,
    sb: &mut ScrollBarState,
    new_pos: i32,
    method: u32,
) {
    if new_pos == sb.cur_pos {
        return;
    }
    if method == 2 {
        // Line stepping via `SendMessageTimeoutW(..., SB_LINEDOWN/SB_LINEUP, 0, SMTO_ABORTIFHUNG, 100)`.
        let orig = sb.cur_pos;
        let target_delta = (new_pos - orig).unsigned_abs() as i32;
        let code = if new_pos > orig { SB_LINEDOWN } else { SB_LINEUP };
        let mut cur = orig;
        for _ in 0..100 {
            let mut result = 0usize;
            if message::SendMessageTimeoutW(
                hwnd,
                scroll_msg,
                code,
                0,
                SMTO_ABORTIFHUNG,
                100,
                &mut result,
            ) == 0
            {
                break;
            }
            let after = controls::GetScrollPos(hwnd, bar);
            if after == cur {
                break;
            }
            cur = after;
            if (cur - orig).unsigned_abs() as i32 >= target_delta {
                break;
            }
        }
        sb.cur_pos = cur;
        sb.scrolled = true;
    } else {
        // Thumb tracking (`method == 0` auto or `method == 1` thumb-track):
        // `SetScrollPos` + `PostMessageW(SB_THUMBTRACK)` + `PostMessageW(SB_THUMBPOSITION)`.
        let _ = controls::SetScrollPos(hwnd, bar, new_pos, TRUE);
        let hi = (new_pos as u16 as usize) << 16;
        let _ = message::PostMessageW(hwnd, scroll_msg, hi | SB_THUMBTRACK, 0);
        let _ = message::PostMessageW(hwnd, scroll_msg, hi | SB_THUMBPOSITION, 0);
        sb.cur_pos = new_pos;
        sb.scrolled = true;
    }
}

/// Retail `CCtrlMouseWheelAction::VetoZoomAction` (`0x4cce0..0x4cd5b`):
/// vetoes zoom when target is `SysListView32` with an ancestor `SHELLDLL_DefView`.
unsafe fn veto_zoom_action(hwnd: HWND) -> bool {
    let mut name = [0u16; 64];
    let len = window::GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32);
    if len <= 0 {
        return false;
    }
    let target_name = String::from_utf16_lossy(&name[..len as usize]);
    if !target_name.eq_ignore_ascii_case("SysListView32") {
        return false;
    }
    let mut cur = window::GetParent(hwnd);
    let mut depth = 0usize;
    while !cur.is_null() && depth < 64 {
        let plen = window::GetClassNameW(cur, name.as_mut_ptr(), name.len() as i32);
        if plen > 0 {
            let pname = String::from_utf16_lossy(&name[..plen as usize]);
            if pname.eq_ignore_ascii_case("SHELLDLL_DefView") {
                return true;
            }
        }
        cur = window::GetParent(cur);
        depth += 1;
    }
    false
}

unsafe fn is_gesture_blocked(hwnd: HWND, gesture_id: u32) -> bool {
    let mut gc = [0u8; 12];
    wr_u32(&mut gc, 0, gesture_id);
    let mut count = 1u32;
    if input::GetGestureConfig(hwnd, 0, 0, &mut count, gc.as_mut_ptr(), 12) == FALSE {
        return false;
    }
    let block = rd_u32(&gc, 8);
    match gesture_id {
        GID_PAN => {
            block & (GC_PAN | GC_ALLGESTURES) != 0
                || (block & (GC_PAN_SINGLE_VERT | GC_PAN_SINGLE_HORZ)
                    == (GC_PAN_SINGLE_VERT | GC_PAN_SINGLE_HORZ))
        }
        GID_ZOOM => block & (GC_ZOOM | GC_ALLGESTURES) != 0,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Gesture Fallback Execution (`CDefaultGestureHandler`)
// ---------------------------------------------------------------------------

unsafe fn finish_active_gesture(mut active: ActiveGesture) {
    let hwnd = active.hwnd as HWND;
    if !window::exists(active.hwnd) {
        if let Some(zoom) = active.zoom {
            if zoom.ctrl_injected {
                inject_ctrl_key(false);
            }
        }
        return;
    }
    if let Some(panner) = active.panner.as_mut() {
        if let Some(v) = panner.vert {
            if v.scrolled {
                let hi = (v.cur_pos as u16 as usize) << 16;
                let _ = message::PostMessageW(hwnd, WM_VSCROLL, hi | SB_THUMBPOSITION, 0);
                let _ = message::PostMessageW(hwnd, WM_VSCROLL, SB_ENDSCROLL, 0);
            }
        }
        if let Some(h) = panner.horz {
            if h.scrolled {
                let hi = (h.cur_pos as u16 as usize) << 16;
                let _ = message::PostMessageW(hwnd, WM_HSCROLL, hi | SB_THUMBPOSITION, 0);
                let _ = message::PostMessageW(hwnd, WM_HSCROLL, SB_ENDSCROLL, 0);
            }
        }
    }
    if let Some(zoom) = active.zoom {
        if zoom.ctrl_injected {
            inject_ctrl_key(false);
        }
    }
}

unsafe fn apply_pan_step(
    hwnd: HWND,
    start_pt: POINT,
    cur_pt: POINT,
    panner: &mut GenericPanner,
    cfg: DownlevelConfig,
) {
    let dx = cur_pt.x.saturating_sub(start_pt.x);
    let dy = cur_pt.y.saturating_sub(start_pt.y);
    // Retail `0x39501..0x39543`: `(delta * (speed_pct / 100.0) + 0.5) as i32`.
    let scaled_dx = (f64::from(dx) * (f64::from(cfg.horizontal_speed_pct) / 100.0) + 0.5) as i32;
    let scaled_dy = (f64::from(dy) * (f64::from(cfg.vertical_speed_pct) / 100.0) + 0.5) as i32;
    let wheel_delta = cfg.effective_wheel_delta();

    // Vertical axis: scrollbar unless mode == 1 (mouse wheel) or no scrollbar exists.
    if cfg.vertical_scroll_mode != 1 && panner.vert.is_some() {
        if let Some(sb) = panner.vert.as_mut() {
            let client_h = (panner.client_rect.bottom - panner.client_rect.top).max(1);
            let delta_pos = sb.page.saturating_mul(scaled_dy) / client_h;
            let max_pos = sb.max.saturating_sub((sb.page - 1).max(0));
            let new_pos = sb.start_pos.saturating_sub(delta_pos).clamp(sb.min, max_pos);
            send_scroll(hwnd, SB_VERT, WM_VSCROLL, sb, new_pos, cfg.scrollbar_method);
        }
    } else if let Some(delta) = panner
        .wheel_vert
        .step(cur_pt, cfg.vertical_speed_pct, wheel_delta)
    {
        send_wheel_input(cur_pt, false, delta);
    }

    // Horizontal axis: scrollbar unless mode == 1 (mouse wheel) or no scrollbar exists.
    if cfg.horizontal_scroll_mode != 1 && panner.horz.is_some() {
        if let Some(sb) = panner.horz.as_mut() {
            let client_w = (panner.client_rect.right - panner.client_rect.left).max(1);
            let delta_pos = sb.page.saturating_mul(scaled_dx) / client_w;
            let max_pos = sb.max.saturating_sub((sb.page - 1).max(0));
            let new_pos = sb.start_pos.saturating_sub(delta_pos).clamp(sb.min, max_pos);
            send_scroll(hwnd, SB_HORZ, WM_HSCROLL, sb, new_pos, cfg.scrollbar_method);
        }
    } else if let Some(delta) = panner
        .wheel_horz
        .step(cur_pt, cfg.horizontal_speed_pct, wheel_delta)
    {
        send_wheel_input(cur_pt, true, delta);
    }
}

unsafe fn handle_wm_gesture(handler: &ThreadHandler, hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
    let mut raw = [0u8; GESTURE_INFO_SIZE];
    wr_u32(&mut raw, 0, GESTURE_INFO_SIZE as u32);
    if input::GetGestureInfo(lparam as usize, raw.as_mut_ptr()) == FALSE {
        return;
    }
    // Retail `0x3efbc`: always close the handle once `GetGestureInfo` succeeded.
    let _ = input::CloseGestureInfoHandle(lparam as usize);

    let flags = rd_u32(&raw, 0x04);
    let id = rd_u32(&raw, 0x08);
    let target_usize = {
        let t = rd_usize(&raw, 0x10);
        if t != 0 { t } else { hwnd as usize }
    };
    let pt = POINT {
        x: i32::from(rd_i16(&raw, 0x18)),
        y: i32::from(rd_i16(&raw, 0x1A)),
    };
    let instance_id = rd_u32(&raw, 0x1C);
    let ull_args = rd_u64(&raw, 0x28);

    // Retail `0x3efd1`: `wParam` must match `gi.dwID`.
    if wparam != id as usize {
        return;
    }
    if target_usize == 0 || !window::exists(target_usize) {
        return;
    }
    let target = target_usize as HWND;

    // Take active gesture out of TLS before invoking any user32 message APIs.
    let mut active = handler.data.borrow_mut().active_gesture.take();

    match id {
        GID_BEGIN => {
            if let Some(prev) = active.take() {
                if prev.hwnd != target_usize || prev.instance_id != instance_id {
                    finish_active_gesture(prev);
                } else {
                    active = Some(prev);
                }
            }
        }
        GID_END => {
            if let Some(prev) = active.take() {
                finish_active_gesture(prev);
            }
        }
        GID_PAN => {
            let cfg = config_snapshot();
            if flags & GF_BEGIN != 0 {
                if let Some(prev) = active.take() {
                    finish_active_gesture(prev);
                }
                let mut client_rect = RECT::default();
                let _ = window::GetClientRect(target, &mut client_rect);
                let vert = probe_scrollbar(target, OBJID_VSCROLL, SB_VERT);
                let horz = probe_scrollbar(target, OBJID_HSCROLL, SB_HORZ);
                let panner = GenericPanner {
                    client_rect,
                    vert,
                    horz,
                    wheel_vert: WheelPanner::new(pt, false),
                    wheel_horz: WheelPanner::new(pt, true),
                };
                active = Some(ActiveGesture {
                    hwnd: target_usize,
                    instance_id,
                    gesture_id: GID_PAN,
                    start_pt: pt,
                    panner: Some(panner),
                    zoom: None,
                });
            }
            if let Some(mut cur) = active.take() {
                if cur.hwnd == target_usize && cur.gesture_id == GID_PAN {
                    if let Some(panner) = cur.panner.as_mut() {
                        apply_pan_step(target, cur.start_pt, pt, panner, cfg);
                    }
                    if flags & GF_END != 0 {
                        finish_active_gesture(cur);
                    } else {
                        active = Some(cur);
                    }
                } else {
                    finish_active_gesture(cur);
                }
            }
        }
        GID_ZOOM => {
            let cur_dist = (ull_args as u32).max(1);
            if flags & GF_BEGIN != 0 {
                if let Some(prev) = active.take() {
                    finish_active_gesture(prev);
                }
                let vetoed = veto_zoom_action(target);
                let mut ctrl_injected = false;
                if !vetoed {
                    inject_ctrl_key(true);
                    ctrl_injected = true;
                }
                active = Some(ActiveGesture {
                    hwnd: target_usize,
                    instance_id,
                    gesture_id: GID_ZOOM,
                    start_pt: pt,
                    panner: None,
                    zoom: Some(ZoomAction {
                        anchor_dist: cur_dist,
                        ctrl_injected,
                        vetoed,
                    }),
                });
            }
            if let Some(mut cur) = active.take() {
                if cur.hwnd == target_usize && cur.gesture_id == GID_ZOOM {
                    if let Some(zoom) = cur.zoom.as_mut() {
                        if !zoom.vetoed && flags & GF_BEGIN == 0 {
                            let anchor = f64::from(zoom.anchor_dist);
                            let dist = f64::from(cur_dist);
                            let min_delta = f64::from(ZOOM_MIN_DELTA_PX);
                            // Retail `0x40f20..0x40fb1`: zoom out (-120) or zoom in (+120).
                            let wheel = if (1.0 - ZOOM_RATIO_THRESHOLD) * anchor > dist
                                && anchor > dist + min_delta
                            {
                                Some(-WHEEL_DELTA)
                            } else if (1.0 + ZOOM_RATIO_THRESHOLD) * anchor < dist
                                && dist - min_delta > anchor
                            {
                                Some(WHEEL_DELTA)
                            } else {
                                None
                            };
                            if let Some(delta) = wheel {
                                send_wheel_input(pt, false, delta);
                                zoom.anchor_dist = cur_dist;
                            }
                        }
                    }
                    if flags & GF_END != 0 {
                        finish_active_gesture(cur);
                    } else {
                        active = Some(cur);
                    }
                } else {
                    finish_active_gesture(cur);
                }
            }
        }
        _ => {}
    }

    handler.data.borrow_mut().active_gesture = active;
}

// ---------------------------------------------------------------------------
// Pointer Handling (`CDefaultPointerHandler` / `CInteractivePenContext` / `CTouchContext`)
// ---------------------------------------------------------------------------

unsafe fn select_pen_mode(hwnd: HWND, pen_flags: u32, cfg: DownlevelConfig) -> u32 {
    // Retail `CInteractivePenContext::_dispatch` (`0x2a0c5..0x2a217`).
    let mut model = cfg.pen_interaction_model;
    if model == 0 {
        let mut spi_val = 0u32;
        if misc::SystemParametersInfoW(
            SPI_GETPENINTERACTIONMODEL,
            0,
            (&mut spi_val as *mut u32).cast::<u8>(),
            0,
        ) != FALSE
        {
            model = spi_val;
        }
    }
    if model == 1 || (pen_flags & PEN_FLAG_BARREL != 0) {
        return PEN_MODE_MOUSE;
    }
    if input::IsTouchWindow(hwnd, null_mut()) != FALSE {
        PEN_MODE_WM_TOUCH
    } else {
        PEN_MODE_INTERACTIVE
    }
}

unsafe fn cancel_pointer_track(handler: &ThreadHandler, pointer_id: u32) {
    let removed = handler.data.borrow_mut().pointers.remove(&pointer_id);
    let zoom_end = {
        let mut data = handler.data.borrow_mut();
        if data
            .touch_zoom
            .is_some_and(|z| z.id_a == pointer_id || z.id_b == pointer_id)
        {
            data.touch_zoom.take()
        } else {
            None
        }
    };
    if let Some(z) = zoom_end {
        if z.zooming {
            post_gesture(
                z.hwnd,
                GID_ZOOM,
                GF_END,
                POINT::default(),
                z.gesture_instance,
                u64::from(z.last_dist),
            );
            post_gesture(z.hwnd, GID_END, GF_END, POINT::default(), z.gesture_instance, 0);
        }
    }
    if let Some(track) = removed {
        if track.panning {
            post_gesture(
                track.hwnd,
                GID_PAN,
                GF_END,
                track.last_pt,
                track.gesture_instance,
                0,
            );
            post_gesture(
                track.hwnd,
                GID_END,
                GF_END,
                track.last_pt,
                track.gesture_instance,
                0,
            );
        }
    }
}

unsafe fn handle_pen_pointer(handler: &ThreadHandler, hwnd: HWND, pointer_id: u32) {
    let mut raw = [0u8; POINTER_PEN_INFO_SIZE];
    if input::GetPointerPenInfo(pointer_id, raw.as_mut_ptr()) == FALSE {
        cancel_pointer_track(handler, pointer_id);
        return;
    }
    let flags = rd_u32(&raw, 12);
    let pt = POINT {
        x: rd_i32(&raw, 32),
        y: rd_i32(&raw, 36),
    };
    let pen_flags = rd_u32(&raw, 96);

    // Retail `0x29efe`: only primary pen contacts are handled.
    if flags & POINTER_FLAG_PRIMARY == 0 {
        return;
    }

    // Retail `0x29ff5..0x2a012`: in-air hover resets mode and promotes to mouse.
    let in_air = (flags & POINTER_FLAG_INCONTACT == 0) && (flags & POINTER_FLAG_UP == 0);
    if in_air {
        cancel_pointer_track(handler, pointer_id);
        let _ = input::promote_pointer(pointer_id, 0);
        return;
    }

    let existing = handler.data.borrow().pointers.get(&pointer_id).copied();
    let mut track = match existing {
        Some(t) if flags & POINTER_FLAG_DOWN == 0 => t,
        _ => {
            let mode = select_pen_mode(hwnd, pen_flags, config_snapshot());
            PointerTrack {
                hwnd: hwnd as usize,
                kind: PT_PEN,
                pen_mode: mode,
                start_pt: pt,
                last_pt: pt,
                panning: false,
                gesture_instance: next_gesture_instance(),
            }
        }
    };

    match track.pen_mode {
        PEN_MODE_MOUSE => {
            let _ = input::promote_pointer(pointer_id, 0);
            if flags & (POINTER_FLAG_UP | POINTER_FLAG_CANCELED) != 0 {
                handler.data.borrow_mut().pointers.remove(&pointer_id);
            } else {
                track.last_pt = pt;
                handler.data.borrow_mut().pointers.insert(pointer_id, track);
            }
        }
        PEN_MODE_WM_TOUCH => {
            // Touch-registered window (`IsTouchWindow`): do not synthesize `WM_GESTURE`.
            if flags & (POINTER_FLAG_UP | POINTER_FLAG_CANCELED) != 0 {
                handler.data.borrow_mut().pointers.remove(&pointer_id);
            } else {
                track.last_pt = pt;
                handler.data.borrow_mut().pointers.insert(pointer_id, track);
            }
        }
        _ => {
            // PEN_MODE_INTERACTIVE: drag -> `WM_GESTURE (GID_PAN)`, stationary tap -> mouse click.
            let is_end = flags & (POINTER_FLAG_UP | POINTER_FLAG_CANCELED) != 0;
            let canceled = flags & POINTER_FLAG_CANCELED != 0;
            if !is_end {
                let dx = pt.x.saturating_sub(track.start_pt.x).abs();
                let dy = pt.y.saturating_sub(track.start_pt.y).abs();
                if !track.panning && (dx >= PAN_START_THRESHOLD_PX || dy >= PAN_START_THRESHOLD_PX) {
                    if !is_gesture_blocked(hwnd, GID_PAN) {
                        track.panning = true;
                        post_gesture(
                            track.hwnd,
                            GID_BEGIN,
                            GF_BEGIN,
                            track.start_pt,
                            track.gesture_instance,
                            0,
                        );
                        post_gesture(
                            track.hwnd,
                            GID_PAN,
                            GF_BEGIN,
                            track.start_pt,
                            track.gesture_instance,
                            0,
                        );
                        post_gesture(track.hwnd, GID_PAN, 0, pt, track.gesture_instance, 0);
                    }
                } else if track.panning && pt != track.last_pt {
                    post_gesture(track.hwnd, GID_PAN, 0, pt, track.gesture_instance, 0);
                }
                track.last_pt = pt;
                handler.data.borrow_mut().pointers.insert(pointer_id, track);
            } else {
                handler.data.borrow_mut().pointers.remove(&pointer_id);
                if track.panning {
                    post_gesture(track.hwnd, GID_PAN, GF_END, pt, track.gesture_instance, 0);
                    post_gesture(track.hwnd, GID_END, GF_END, pt, track.gesture_instance, 0);
                } else if !canceled {
                    let _ = input::inject::post_promoted_pointer_mouse(
                        track.hwnd,
                        POINTER_FLAG_DOWN | POINTER_FLAG_INCONTACT,
                        PT_PEN,
                        pt,
                        pointer_id,
                    );
                    let _ = input::inject::post_promoted_pointer_mouse(
                        track.hwnd,
                        POINTER_FLAG_UP,
                        PT_PEN,
                        pt,
                        pointer_id,
                    );
                }
            }
        }
    }
}

unsafe fn handle_touch_pointer(handler: &ThreadHandler, hwnd: HWND, pointer_id: u32) {
    let mut raw = [0u8; POINTER_TOUCH_INFO_SIZE];
    if input::GetPointerTouchInfo(pointer_id, raw.as_mut_ptr()) == FALSE {
        cancel_pointer_track(handler, pointer_id);
        return;
    }
    if input::IsTouchWindow(hwnd, null_mut()) != FALSE {
        return;
    }

    let flags = rd_u32(&raw, 12);
    let pt = POINT {
        x: rd_i32(&raw, 32),
        y: rd_i32(&raw, 36),
    };
    let is_primary = flags & POINTER_FLAG_PRIMARY != 0;
    let is_end = flags & (POINTER_FLAG_UP | POINTER_FLAG_CANCELED) != 0;
    let canceled = flags & POINTER_FLAG_CANCELED != 0;

    if !is_end {
        let mut track = handler
            .data
            .borrow()
            .pointers
            .get(&pointer_id)
            .copied()
            .filter(|_| flags & POINTER_FLAG_DOWN == 0)
            .unwrap_or(PointerTrack {
                hwnd: hwnd as usize,
                kind: PT_TOUCH,
                pen_mode: 0,
                start_pt: pt,
                last_pt: pt,
                panning: false,
                gesture_instance: next_gesture_instance(),
            });
        track.last_pt = pt;
        handler.data.borrow_mut().pointers.insert(pointer_id, track);

        // Check for active two-finger zoom on the same window.
        let sibling = {
            let data = handler.data.borrow();
            data.pointers
                .iter()
                .find(|(&id, t)| id != pointer_id && t.kind == PT_TOUCH && t.hwnd == hwnd as usize)
                .map(|(&id, &t)| (id, t))
        };

        if let Some((other_id, other)) = sibling {
            // Cancel any single-finger pan before transitioning to two-finger zoom.
            let mut ended_pan: Option<PointerTrack> = None;
            {
                let mut data = handler.data.borrow_mut();
                for t in data.pointers.values_mut() {
                    if t.hwnd == hwnd as usize && t.kind == PT_TOUCH && t.panning {
                        t.panning = false;
                        ended_pan = Some(*t);
                    }
                }
            }
            if let Some(p) = ended_pan {
                post_gesture(p.hwnd, GID_PAN, GF_END, p.last_pt, p.gesture_instance, 0);
                post_gesture(p.hwnd, GID_END, GF_END, p.last_pt, p.gesture_instance, 0);
            }

            let dist = point_distance(pt, other.last_pt).max(1);
            let mid = point_midpoint(pt, other.last_pt);
            let mut z = handler
                .data
                .borrow()
                .touch_zoom
                .filter(|z| {
                    z.hwnd == hwnd as usize
                        && ((z.id_a == pointer_id && z.id_b == other_id)
                            || (z.id_a == other_id && z.id_b == pointer_id))
                })
                .unwrap_or(TouchZoomTrack {
                    hwnd: hwnd as usize,
                    id_a: pointer_id.min(other_id),
                    id_b: pointer_id.max(other_id),
                    start_dist: dist,
                    last_dist: dist,
                    zooming: false,
                    gesture_instance: next_gesture_instance(),
                });

            if !z.zooming && dist.abs_diff(z.start_dist) >= ZOOM_START_DELTA_PX as u32 {
                if !is_gesture_blocked(hwnd, GID_ZOOM) {
                    z.zooming = true;
                    post_gesture(z.hwnd, GID_BEGIN, GF_BEGIN, mid, z.gesture_instance, 0);
                    post_gesture(
                        z.hwnd,
                        GID_ZOOM,
                        GF_BEGIN,
                        mid,
                        z.gesture_instance,
                        u64::from(z.start_dist),
                    );
                    post_gesture(
                        z.hwnd,
                        GID_ZOOM,
                        0,
                        mid,
                        z.gesture_instance,
                        u64::from(dist),
                    );
                }
            } else if z.zooming && dist != z.last_dist {
                post_gesture(
                    z.hwnd,
                    GID_ZOOM,
                    0,
                    mid,
                    z.gesture_instance,
                    u64::from(dist),
                );
            }
            z.last_dist = dist;
            handler.data.borrow_mut().touch_zoom = Some(z);
            return;
        }

        // Single-finger touch pan on primary contact.
        if is_primary {
            let dx = pt.x.saturating_sub(track.start_pt.x).abs();
            let dy = pt.y.saturating_sub(track.start_pt.y).abs();
            if !track.panning && (dx >= PAN_START_THRESHOLD_PX || dy >= PAN_START_THRESHOLD_PX) {
                if !is_gesture_blocked(hwnd, GID_PAN) {
                    track.panning = true;
                    handler.data.borrow_mut().pointers.insert(pointer_id, track);
                    post_gesture(
                        track.hwnd,
                        GID_BEGIN,
                        GF_BEGIN,
                        track.start_pt,
                        track.gesture_instance,
                        0,
                    );
                    post_gesture(
                        track.hwnd,
                        GID_PAN,
                        GF_BEGIN,
                        track.start_pt,
                        track.gesture_instance,
                        0,
                    );
                    post_gesture(track.hwnd, GID_PAN, 0, pt, track.gesture_instance, 0);
                }
            } else if track.panning {
                post_gesture(track.hwnd, GID_PAN, 0, pt, track.gesture_instance, 0);
            }
        }
    } else {
        let zoom_end = {
            let mut data = handler.data.borrow_mut();
            if data
                .touch_zoom
                .is_some_and(|z| z.id_a == pointer_id || z.id_b == pointer_id)
            {
                data.touch_zoom.take()
            } else {
                None
            }
        };
        let removed = handler.data.borrow_mut().pointers.remove(&pointer_id);
        if let Some(z) = zoom_end {
            if z.zooming {
                post_gesture(
                    z.hwnd,
                    GID_ZOOM,
                    GF_END,
                    pt,
                    z.gesture_instance,
                    u64::from(z.last_dist),
                );
                post_gesture(z.hwnd, GID_END, GF_END, pt, z.gesture_instance, 0);
            }
            return;
        }
        if let Some(track) = removed {
            if track.panning {
                post_gesture(track.hwnd, GID_PAN, GF_END, pt, track.gesture_instance, 0);
                post_gesture(track.hwnd, GID_END, GF_END, pt, track.gesture_instance, 0);
            } else if is_primary && !canceled {
                let _ = input::inject::post_promoted_pointer_mouse(
                    track.hwnd,
                    POINTER_FLAG_DOWN | POINTER_FLAG_INCONTACT,
                    PT_TOUCH,
                    pt,
                    pointer_id,
                );
                let _ = input::inject::post_promoted_pointer_mouse(
                    track.hwnd,
                    POINTER_FLAG_UP,
                    PT_TOUCH,
                    pt,
                    pointer_id,
                );
            }
        }
    }
}

unsafe fn handle_wm_pointer(handler: &ThreadHandler, hwnd: HWND, msg: u32, wparam: WPARAM) {
    let hwnd_val = hwnd as usize;
    if hwnd_val == 0 || !window::exists(hwnd_val) {
        return;
    }
    let pointer_id = (wparam as u16) as u32;
    if pointer_id == 0 {
        return;
    }
    if matches!(msg, WM_POINTERCAPTURECHANGED | WM_POINTERROUTEDAWAY) {
        cancel_pointer_track(handler, pointer_id);
        return;
    }
    let mut ptype = 0u32;
    if input::GetPointerType(pointer_id, &mut ptype) == FALSE {
        cancel_pointer_track(handler, pointer_id);
        return;
    }
    match ptype {
        PT_PEN => handle_pen_pointer(handler, hwnd, pointer_id),
        PT_TOUCH => handle_touch_pointer(handler, hwnd, pointer_id),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Public Win64 Export: `DefaultInputHandler` (ordinal #1)
// ---------------------------------------------------------------------------

/// `DefaultInputHandler` (ordinal `1`, RVA `0x2c010`).
///
/// Default window-message handler for `WM_POINTER*`, `WM_GESTURE`,
/// `WM_SETTINGCHANGE`, and `WM_DISPLAYCHANGE`. Always returns `0`.
pub unsafe extern "win64" fn DefaultInputHandler(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    HANDLER.with(|handler| {
        match msg {
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
                handler.data.borrow_mut().cached_screen = misc::virtual_screen();
            }
            WM_GESTURE | WM_GESTURENOTIFY => {
                if let Some(_guard) = ReentryGuard::try_enter(
                    &handler.in_gesture,
                    &handler.in_flick,
                    &handler.in_flick,
                ) {
                    if msg == WM_GESTURE {
                        handle_wm_gesture(handler, hwnd, wparam, lparam);
                    }
                }
            }
            WM_NCPOINTERUPDATE
            | WM_NCPOINTERDOWN
            | WM_NCPOINTERUP
            | WM_POINTERUPDATE
            | WM_POINTERDOWN
            | WM_POINTERUP
            | WM_POINTERCAPTURECHANGED
            | WM_POINTERROUTEDTO
            | WM_POINTERROUTEDAWAY => {
                if let Some(_guard) = ReentryGuard::try_enter(
                    &handler.in_pointer,
                    &handler.in_gesture,
                    &handler.in_flick,
                ) {
                    handle_wm_pointer(handler, hwnd, msg, wparam);
                }
            }
            _ => {}
        }
    });

    // Retail `0x2c08f..0x2c117`: update global interaction-context generation counters.
    if msg == WM_SETTINGCHANGE {
        SETTING_CHANGE_GEN.fetch_add(1, Ordering::Relaxed);
    } else if msg == WM_DISPLAYCHANGE {
        DISPLAY_CHANGE_GEN.fetch_add(1, Ordering::Relaxed);
    }
    0
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::user32::{
        class, defproc, register_typed_host_wndproc, ws, MSG, TEST_SERIAL,
        WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ffi::c_void;
    use std::ptr::null;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;

    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_MOUSEWHEEL: u32 = 0x020A;
    const WM_MOUSEHWHEEL: u32 = 0x020E;
    const WM_POINTERENTER: u32 = 0x0249;
    const WM_POINTERLEAVE: u32 = 0x024A;

    const PF_INRANGE: u32 = 0x0000_0002;
    const PF_INCONTACT: u32 = 0x0000_0004;
    const PF_DOWN: u32 = 0x0001_0000;
    const PF_UPDATE: u32 = 0x0002_0000;
    const PF_UP: u32 = 0x0004_0000;

    fn reset_config() {
        *config_lock().lock().unwrap_or_else(|e| e.into_inner()) = DownlevelConfig::default();
    }

    struct ConfigGuard;
    impl Drop for ConfigGuard {
        fn drop(&mut self) {
            reset_config();
        }
    }

    struct TestWindow {
        hwnd: HWND,
        cls: Vec<u16>,
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                window::DestroyWindow(self.hwnd);
                class::UnregisterClassW(self.cls.as_ptr(), null_mut());
            }
        }
    }

    unsafe fn make_window(name: &str, style: u32, wndproc: usize, parent: HWND) -> TestWindow {
        let cls = crate::strings::to_wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let screen = misc::virtual_screen();
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            screen.left + 20,
            screen.top + 20,
            400,
            300,
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        TestWindow { hwnd, cls }
    }

    unsafe fn set_scroll(hwnd: HWND, bar: i32, min: i32, max: i32, page: u32, pos: i32) {
        let mut si = [0u8; SCROLL_INFO_SIZE];
        wr_u32(&mut si, 0, SCROLL_INFO_SIZE as u32);
        wr_u32(&mut si, 4, SIF_ALL);
        si[8..12].copy_from_slice(&min.to_le_bytes());
        si[12..16].copy_from_slice(&max.to_le_bytes());
        wr_u32(&mut si, 16, page);
        si[20..24].copy_from_slice(&pos.to_le_bytes());
        let _ = controls::SetScrollInfo(hwnd, bar, si.as_ptr(), TRUE);
    }

    fn build_pen_pti(x: i32, y: i32, flags: u32, pen_flags: u32) -> [u8; 152] {
        let mut buf = [0u8; 152];
        wr_u32(&mut buf, 0, PT_PEN);
        wr_u32(&mut buf, 8, PT_PEN);
        wr_u32(&mut buf, 20, flags);
        buf[40..44].copy_from_slice(&x.to_le_bytes());
        buf[44..48].copy_from_slice(&y.to_le_bytes());
        wr_u32(&mut buf, 104, pen_flags);
        wr_u32(&mut buf, 108, 1); // PEN_MASK_PRESSURE
        wr_u32(&mut buf, 112, 512);
        buf
    }

    fn build_touch_pti(id: u32, x: i32, y: i32, flags: u32) -> [u8; 152] {
        let mut buf = [0u8; 152];
        wr_u32(&mut buf, 0, PT_TOUCH);
        wr_u32(&mut buf, 8, PT_TOUCH);
        wr_u32(&mut buf, 12, id);
        wr_u32(&mut buf, 20, flags);
        buf[40..44].copy_from_slice(&x.to_le_bytes());
        buf[44..48].copy_from_slice(&y.to_le_bytes());
        wr_u32(&mut buf, 108, 7);
        buf[112..116].copy_from_slice(&(x - 2).to_le_bytes());
        buf[116..120].copy_from_slice(&(y - 2).to_le_bytes());
        buf[120..124].copy_from_slice(&(x + 2).to_le_bytes());
        buf[124..128].copy_from_slice(&(y + 2).to_le_bytes());
        wr_u32(&mut buf, 144, 90);
        wr_u32(&mut buf, 148, 512);
        buf
    }

    unsafe fn peek_msg(hwnd: HWND, msg_id: u32) -> Option<MSG> {
        let mut m = MSG::default();
        if message::PeekMessageW(&mut m, hwnd, msg_id, msg_id, message::PM_REMOVE) != FALSE {
            Some(m)
        } else {
            None
        }
    }

    unsafe fn drain_range(hwnd: HWND, min: u32, max: u32) -> Vec<MSG> {
        let mut out = Vec::new();
        let mut m = MSG::default();
        while message::PeekMessageW(&mut m, hwnd, min, max, message::PM_REMOVE) != FALSE {
            out.push(m);
        }
        out
    }

    fn run_on_fresh_thread(f: impl FnOnce() + Send + 'static) {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _cfg = ConfigGuard;
        reset_config();
        std::thread::spawn(f).join().unwrap();
    }

    #[test]
    fn exports_resolve_with_exact_retail_visibility() {
        let p_name = crate::lookup("ninput.dll", "DefaultInputHandler")
            .expect("DefaultInputHandler must be exported by name");
        let p_ord1 = crate::lookup_ordinal("ninput.dll", 1)
            .expect("ordinal #1 must resolve to DefaultInputHandler");
        assert_eq!(p_name, DefaultInputHandler as *const ());
        assert_eq!(p_ord1, DefaultInputHandler as *const ());
        assert!(!crate::is_wine_stub(p_ord1));

        let p_2506 = crate::lookup_ordinal("ninput.dll", 2506)
            .expect("ordinal #2506 must resolve to ConfigureDownlevelInput");
        assert_eq!(p_2506, ConfigureDownlevelInput as *const ());
        assert!(!crate::is_wine_stub(p_2506));
        assert_eq!(
            crate::lookup("ninput.dll", "ConfigureDownlevelInput"),
            None,
            "#2506 must remain ordinal-only (-noname)"
        );
        assert_eq!(crate::lookup("ninput.dll", "#2506"), None);
    }

    #[test]
    fn configure_downlevel_input_parses_clamps_resets_and_rejects_bad_memory() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _cfg = ConfigGuard;
        reset_config();

        unsafe {
            // Positive: all 9 switches, mixed case, multiple spaces.
            let s = b"  -verticalscrollmode 2  -HORIZONTALSCROLLMODE 1 -VerticalSpeedPct 250 \
                      -HorizontalSpeedPct 75 -ScrollbarMethod 2 -WheelDelta 40 \
                      -ZoomMethod 3 -ZoomModifiers 6 -PenInteractionModel 2\0";
            ConfigureDownlevelInput(s.as_ptr());
            let c = config_snapshot();
            assert_eq!(c.vertical_scroll_mode, 2);
            assert_eq!(c.horizontal_scroll_mode, 1);
            assert_eq!(c.vertical_speed_pct, 250);
            assert_eq!(c.horizontal_speed_pct, 75);
            assert_eq!(c.scrollbar_method, 2);
            assert_eq!(c.wheel_delta, 40);
            assert_eq!(c.zoom_method, 3);
            assert_eq!(c.zoom_modifiers, 6);
            assert_eq!(c.pen_interaction_model, 2);

            // Clamping & out-of-range resets matching retail ninput.dll.
            ConfigureDownlevelInput(
                b"-VerticalSpeedPct 0 -HorizontalSpeedPct 99999 -VerticalScrollMode 3 \
                  -HorizontalScrollMode 9 -ScrollbarMethod 4 -PenInteractionModel 9 \
                  -WheelDelta 1\0"
                    .as_ptr(),
            );
            let c = config_snapshot();
            assert_eq!(c.vertical_speed_pct, 1);
            assert_eq!(c.horizontal_speed_pct, 10_000);
            assert_eq!(c.vertical_scroll_mode, 0);
            assert_eq!(c.horizontal_scroll_mode, 0);
            assert_eq!(c.scrollbar_method, 0);
            assert_eq!(c.pen_interaction_model, 0);
            assert_eq!(c.wheel_delta, 1);

            ConfigureDownlevelInput(b"-WheelDelta 2\0".as_ptr());
            assert_eq!(config_snapshot().wheel_delta, 40);
            ConfigureDownlevelInput(b"-WheelDelta 41\0".as_ptr());
            assert_eq!(config_snapshot().wheel_delta, 120);

            // Negative inputs must NOT fault or mutate state.
            let before = config_snapshot();
            ConfigureDownlevelInput(null());
            ConfigureDownlevelInput(0x1000usize as *const u8);
            ConfigureDownlevelInput(b"-UnknownFlag 99 -VerticalScrollMode\0".as_ptr());
            assert_eq!(config_snapshot(), before);

            // Overlong >= 260-byte string rejected without partial mutation.
            let mut overlong = vec![b'a'; 260];
            overlong[..22].copy_from_slice(b"-PenInteractionModel 1");
            overlong[22] = b' ';
            overlong.push(0);
            ConfigureDownlevelInput(overlong.as_ptr());
            assert_eq!(config_snapshot(), before);

            // PAGE_NOACCESS and page-straddling unreadable tail rejected cleanly.
            let mem = VirtualAlloc(
                null_mut(),
                0x8000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!mem.is_null());
            let second_page = (mem as usize + 0x4000) as *mut c_void;
            let mut old = 0u32;
            assert_eq!(VirtualProtect(second_page, 0x4000, PAGE_NOACCESS, &mut old), TRUE);

            ConfigureDownlevelInput(second_page.cast::<u8>());
            assert_eq!(config_snapshot(), before);

            let straddle = (second_page as usize - 16) as *mut u8;
            std::ptr::copy_nonoverlapping(b"-WheelDelta 1   ".as_ptr(), straddle, 16);
            ConfigureDownlevelInput(straddle);
            assert_eq!(config_snapshot(), before);

            assert_eq!(VirtualFree(mem, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn pen_interaction_model_switches_mouse_promotion_vs_interactive_pan() {
        run_on_fresh_thread(|| unsafe {
            let win = make_window(
                "Pen175ModelWin",
                ws::POPUP | ws::VISIBLE | ws::VSCROLL,
                WNDPROC_HANDLE_DEF_WINDOW_W,
                null_mut(),
            );
            set_scroll(win.hwnd, SB_VERT, 0, 200, 50, 20);
            let _ = input::SetFocus(win.hwnd);

            let dev = input::CreateSyntheticPointerDevice(PT_PEN, 1, 3);
            assert_ne!(dev, 0);

            // 1. In-air hover promotes to WM_MOUSEMOVE regardless of model.
            let hover = build_pen_pti(100, 120, PF_INRANGE | PF_UPDATE, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, hover.as_ptr(), 1), TRUE);
            let _ = peek_msg(win.hwnd, WM_POINTERENTER);
            let m = peek_msg(win.hwnd, WM_POINTERUPDATE).expect("hover update");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            assert!(peek_msg(win.hwnd, WM_MOUSEMOVE).is_some());
            let leave = build_pen_pti(100, 120, PF_UPDATE, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, leave.as_ptr(), 1), TRUE);
            let _ = drain_range(win.hwnd, WM_POINTERUPDATE, WM_POINTERLEAVE);

            // 2. -PenInteractionModel 1 (Pen-as-Mouse): drag promotes to mouse, zero WM_GESTURE.
            ConfigureDownlevelInput(b"-PenInteractionModel 1\0".as_ptr());
            let down = build_pen_pti(120, 200, PF_INRANGE | PF_INCONTACT | PF_DOWN, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, down.as_ptr(), 1), TRUE);
            let _ = peek_msg(win.hwnd, WM_POINTERENTER);
            let m = peek_msg(win.hwnd, WM_POINTERDOWN).expect("pen down");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            assert!(peek_msg(win.hwnd, WM_LBUTTONDOWN).is_some());

            let mov = build_pen_pti(120, 100, PF_INRANGE | PF_INCONTACT | PF_UPDATE, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, mov.as_ptr(), 1), TRUE);
            let m = peek_msg(win.hwnd, WM_POINTERUPDATE).expect("pen move");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            assert!(peek_msg(win.hwnd, WM_MOUSEMOVE).is_some());

            let up = build_pen_pti(120, 100, PF_UP, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, up.as_ptr(), 1), TRUE);
            let m = peek_msg(win.hwnd, WM_POINTERUP).expect("pen up");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            assert!(peek_msg(win.hwnd, WM_LBUTTONUP).is_some());
            assert!(peek_msg(win.hwnd, WM_GESTURE).is_none());
            let _ = drain_range(win.hwnd, WM_POINTERUPDATE, WM_POINTERLEAVE);

            // 3. -PenInteractionModel 2 (Interactive Pen): drag synthesizes GID_PAN -> scrolls window.
            ConfigureDownlevelInput(b"-PenInteractionModel 2 -VerticalScrollMode 2 -ScrollbarMethod 1\0".as_ptr());
            let down2 = build_pen_pti(120, 220, PF_INRANGE | PF_INCONTACT | PF_DOWN, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, down2.as_ptr(), 1), TRUE);
            let _ = peek_msg(win.hwnd, WM_POINTERENTER);
            let m = peek_msg(win.hwnd, WM_POINTERDOWN).expect("pen2 down");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);

            let mov2 = build_pen_pti(120, 100, PF_INRANGE | PF_INCONTACT | PF_UPDATE, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, mov2.as_ptr(), 1), TRUE);
            let m = peek_msg(win.hwnd, WM_POINTERUPDATE).expect("pen2 move");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);

            let up2 = build_pen_pti(120, 100, PF_UP, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, up2.as_ptr(), 1), TRUE);
            let m = peek_msg(win.hwnd, WM_POINTERUP).expect("pen2 up");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            let _ = drain_range(win.hwnd, WM_POINTERUPDATE, WM_POINTERLEAVE);

            let gestures = drain_range(win.hwnd, WM_GESTURE, WM_GESTURE);
            assert!(gestures.len() >= 4, "expected GID_BEGIN + GID_PAN + GID_END");
            for g in gestures {
                assert_eq!(DefaultInputHandler(win.hwnd, g.message, g.wparam, g.lparam), 0);
            }
            let new_pos = controls::GetScrollPos(win.hwnd, SB_VERT);
            assert!(new_pos > 20, "interactive pen drag up should scroll down: {new_pos}");
            let vscrolls = drain_range(win.hwnd, WM_VSCROLL, WM_VSCROLL);
            assert!(vscrolls.iter().any(|m| (m.wparam & 0xFFFF) == SB_THUMBTRACK));
            assert!(vscrolls.iter().any(|m| (m.wparam & 0xFFFF) == SB_ENDSCROLL));

            // 4. -PenInteractionModel 2 with PEN_FLAG_BARREL overrides to mouse promotion.
            let barrel = build_pen_pti(120, 200, PF_INRANGE | PF_INCONTACT | PF_DOWN, PEN_FLAG_BARREL);
            assert_eq!(input::InjectSyntheticPointerInput(dev, barrel.as_ptr(), 1), TRUE);
            let _ = peek_msg(win.hwnd, WM_POINTERENTER);
            let m = peek_msg(win.hwnd, WM_POINTERDOWN).expect("barrel down");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            assert!(peek_msg(win.hwnd, WM_LBUTTONDOWN).is_some());
            let barrel_up = build_pen_pti(120, 200, PF_UP, PEN_FLAG_BARREL);
            assert_eq!(input::InjectSyntheticPointerInput(dev, barrel_up.as_ptr(), 1), TRUE);
            let m = peek_msg(win.hwnd, WM_POINTERUP).expect("barrel up");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            assert!(peek_msg(win.hwnd, WM_LBUTTONUP).is_some());
            assert!(peek_msg(win.hwnd, WM_GESTURE).is_none());
            let _ = drain_range(win.hwnd, WM_POINTERUPDATE, WM_POINTERLEAVE);

            // 5. -PenInteractionModel 2 on RegisterTouchWindow window: no WM_GESTURE synthesized.
            assert_eq!(input::RegisterTouchWindow(win.hwnd, 0), TRUE);
            let td = build_pen_pti(120, 220, PF_INRANGE | PF_INCONTACT | PF_DOWN, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, td.as_ptr(), 1), TRUE);
            let _ = peek_msg(win.hwnd, WM_POINTERENTER);
            let m = peek_msg(win.hwnd, WM_POINTERDOWN).expect("touchwin pen down");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            let tm = build_pen_pti(120, 120, PF_INRANGE | PF_INCONTACT | PF_UPDATE, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, tm.as_ptr(), 1), TRUE);
            let m = peek_msg(win.hwnd, WM_POINTERUPDATE).expect("touchwin pen move");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            let tu = build_pen_pti(120, 120, PF_UP, 0);
            assert_eq!(input::InjectSyntheticPointerInput(dev, tu.as_ptr(), 1), TRUE);
            let m = peek_msg(win.hwnd, WM_POINTERUP).expect("touchwin pen up");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            assert!(peek_msg(win.hwnd, WM_GESTURE).is_none());

            input::DestroySyntheticPointerDevice(dev);
        });
    }

    #[test]
    fn pan_scroll_modes_wheel_delta_speed_and_line_stepping() {
        unsafe extern "win64" fn line_step_proc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == WM_VSCROLL {
                let code = wp & 0xFFFF;
                let cur = controls::GetScrollPos(hwnd, SB_VERT);
                if code == SB_LINEDOWN {
                    let _ = controls::SetScrollPos(hwnd, SB_VERT, cur + 1, TRUE);
                    return 0;
                } else if code == SB_LINEUP {
                    let _ = controls::SetScrollPos(hwnd, SB_VERT, (cur - 1).max(0), TRUE);
                    return 0;
                }
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        run_on_fresh_thread(|| unsafe {
            let proc_handle = register_typed_host_wndproc(line_step_proc);
            let win = make_window(
                "Pen175ScrollWin",
                ws::POPUP | ws::VISIBLE | ws::VSCROLL | ws::HSCROLL,
                proc_handle,
                null_mut(),
            );
            set_scroll(win.hwnd, SB_VERT, 0, 200, 50, 20);
            set_scroll(win.hwnd, SB_HORZ, 0, 200, 50, 20);
            let _ = input::SetFocus(win.hwnd);

            // 1. Force wheel mode with -WheelDelta 40, -VerticalSpeedPct 200:
            //    +120 px -> 20 units (below 40, buffered); +120 px -> 40 -> emits +40.
            let screen = misc::virtual_screen();
            let px = screen.left + 100;
            let py0 = screen.top + 40;
            ConfigureDownlevelInput(
                b"-VerticalScrollMode 1 -HorizontalScrollMode 1 -WheelDelta 40 \
                  -VerticalSpeedPct 200 -HorizontalSpeedPct 100\0"
                    .as_ptr(),
            );
            let inst = next_gesture_instance();
            post_gesture(win.hwnd as usize, GID_PAN, GF_BEGIN, POINT { x: px, y: py0 }, inst, 0);
            post_gesture(win.hwnd as usize, GID_PAN, 0, POINT { x: px, y: py0 + 120 }, inst, 0);
            for g in drain_range(win.hwnd, WM_GESTURE, WM_GESTURE) {
                assert_eq!(DefaultInputHandler(win.hwnd, g.message, g.wparam, g.lparam), 0);
            }
            assert!(peek_msg(win.hwnd, WM_MOUSEWHEEL).is_none());

            post_gesture(win.hwnd as usize, GID_PAN, 0, POINT { x: px, y: py0 + 240 }, inst, 0);
            post_gesture(win.hwnd as usize, GID_PAN, GF_END, POINT { x: px, y: py0 + 240 }, inst, 0);
            for g in drain_range(win.hwnd, WM_GESTURE, WM_GESTURE) {
                assert_eq!(DefaultInputHandler(win.hwnd, g.message, g.wparam, g.lparam), 0);
            }
            let wm = peek_msg(win.hwnd, WM_MOUSEWHEEL).expect("wheel +40");
            assert_eq!(((wm.wparam >> 16) as u16) as i16, 40);

            // 2. Horizontal wheel negates delta (retail 0x3982f) with -WheelDelta 1.
            ConfigureDownlevelInput(b"-HorizontalScrollMode 1 -WheelDelta 1 -HorizontalSpeedPct 200\0".as_ptr());
            let inst2 = next_gesture_instance();
            post_gesture(win.hwnd as usize, GID_PAN, GF_BEGIN, POINT { x: px, y: py0 + 60 }, inst2, 0);
            post_gesture(win.hwnd as usize, GID_PAN, GF_END, POINT { x: px + 60, y: py0 + 60 }, inst2, 0);
            for g in drain_range(win.hwnd, WM_GESTURE, WM_GESTURE) {
                assert_eq!(DefaultInputHandler(win.hwnd, g.message, g.wparam, g.lparam), 0);
            }
            let hw = peek_msg(win.hwnd, WM_MOUSEHWHEEL).expect("hwheel");
            // dx=+60, speed=200% -> 120 / 12 = +10 -> negated = -10.
            assert_eq!(((hw.wparam >> 16) as u16) as i16, -10);

            // 2b. -WheelDelta 120 with -VerticalSpeedPct 600: dy=+240 -> 1440 / 12 = +120.
            ConfigureDownlevelInput(b"-VerticalScrollMode 1 -WheelDelta 120 -VerticalSpeedPct 600\0".as_ptr());
            let inst2b = next_gesture_instance();
            post_gesture(win.hwnd as usize, GID_PAN, GF_BEGIN, POINT { x: px, y: py0 }, inst2b, 0);
            post_gesture(win.hwnd as usize, GID_PAN, GF_END, POINT { x: px, y: py0 + 240 }, inst2b, 0);
            for g in drain_range(win.hwnd, WM_GESTURE, WM_GESTURE) {
                assert_eq!(DefaultInputHandler(win.hwnd, g.message, g.wparam, g.lparam), 0);
            }
            let wm120 = peek_msg(win.hwnd, WM_MOUSEWHEEL).expect("wheel +120");
            assert_eq!(((wm120.wparam >> 16) as u16) as i16, 120);

            // 3. -VerticalScrollMode 2 -ScrollbarMethod 2 (line stepping via SendMessageTimeoutW).
            ConfigureDownlevelInput(b"-VerticalScrollMode 2 -ScrollbarMethod 2 -VerticalSpeedPct 100\0".as_ptr());
            let pos_before = controls::GetScrollPos(win.hwnd, SB_VERT);
            let inst3 = next_gesture_instance();
            post_gesture(win.hwnd as usize, GID_PAN, GF_BEGIN, POINT { x: px, y: py0 + 160 }, inst3, 0);
            post_gesture(win.hwnd as usize, GID_PAN, GF_END, POINT { x: px, y: py0 + 100 }, inst3, 0);
            for g in drain_range(win.hwnd, WM_GESTURE, WM_GESTURE) {
                assert_eq!(DefaultInputHandler(win.hwnd, g.message, g.wparam, g.lparam), 0);
            }
            let pos_after = controls::GetScrollPos(win.hwnd, SB_VERT);
            assert!(pos_after > pos_before, "line stepping should advance pos: {pos_before} -> {pos_after}");
        });
    }

    #[test]
    fn touch_tap_zoom_veto_and_negative_contracts() {
        run_on_fresh_thread(|| unsafe {
            let win = make_window(
                "Pen175TouchWin",
                ws::POPUP | ws::VISIBLE,
                WNDPROC_HANDLE_DEF_WINDOW_W,
                null_mut(),
            );
            let _ = input::SetFocus(win.hwnd);

            let dev = input::CreateSyntheticPointerDevice(PT_TOUCH, 2, 3);
            assert_ne!(dev, 0);

            // 1. Stationary touch tap promotes to WM_LBUTTONDOWN + WM_LBUTTONUP.
            let t_down = build_touch_pti(1, 120, 120, PF_INRANGE | PF_INCONTACT | PF_DOWN);
            assert_eq!(input::InjectSyntheticPointerInput(dev, t_down.as_ptr(), 1), TRUE);
            let _ = peek_msg(win.hwnd, WM_POINTERENTER);
            let m = peek_msg(win.hwnd, WM_POINTERDOWN).expect("tap down");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            let t_up = build_touch_pti(1, 120, 120, PF_UP);
            assert_eq!(input::InjectSyntheticPointerInput(dev, t_up.as_ptr(), 1), TRUE);
            let m = peek_msg(win.hwnd, WM_POINTERUP).expect("tap up");
            assert_eq!(DefaultInputHandler(win.hwnd, m.message, m.wparam, m.lparam), 0);
            assert!(peek_msg(win.hwnd, WM_LBUTTONDOWN).is_some());
            assert!(peek_msg(win.hwnd, WM_LBUTTONUP).is_some());
            assert!(peek_msg(win.hwnd, WM_GESTURE).is_none());
            let _ = drain_range(win.hwnd, WM_POINTERUPDATE, WM_POINTERLEAVE);

            // 2. Two-finger spread synthesizes GID_ZOOM -> Ctrl + WM_MOUSEWHEEL(+120).
            let dispatch_pointers = |hwnd: HWND| {
                let mut m = MSG::default();
                while message::PeekMessageW(
                    &mut m,
                    hwnd,
                    WM_POINTERUPDATE,
                    WM_POINTERLEAVE,
                    message::PM_REMOVE,
                ) != FALSE
                {
                    if matches!(m.message, WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP) {
                        assert_eq!(DefaultInputHandler(hwnd, m.message, m.wparam, m.lparam), 0);
                    }
                }
            };
            let mut pair = [0u8; 304];
            pair[0..152].copy_from_slice(&build_touch_pti(1, 100, 140, PF_INRANGE | PF_INCONTACT | PF_DOWN));
            pair[152..304].copy_from_slice(&build_touch_pti(2, 160, 140, PF_INRANGE | PF_INCONTACT | PF_DOWN));
            assert_eq!(input::InjectSyntheticPointerInput(dev, pair.as_ptr(), 2), TRUE);
            dispatch_pointers(win.hwnd);
            pair[0..152].copy_from_slice(&build_touch_pti(1, 80, 140, PF_INRANGE | PF_INCONTACT | PF_UPDATE));
            pair[152..304].copy_from_slice(&build_touch_pti(2, 220, 140, PF_INRANGE | PF_INCONTACT | PF_UPDATE));
            assert_eq!(input::InjectSyntheticPointerInput(dev, pair.as_ptr(), 2), TRUE);
            dispatch_pointers(win.hwnd);
            pair[0..152].copy_from_slice(&build_touch_pti(1, 80, 140, PF_UP));
            pair[152..304].copy_from_slice(&build_touch_pti(2, 220, 140, PF_UP));
            assert_eq!(input::InjectSyntheticPointerInput(dev, pair.as_ptr(), 2), TRUE);
            dispatch_pointers(win.hwnd);

            let zmsgs = drain_range(win.hwnd, WM_GESTURE, WM_GESTURE);
            assert!(zmsgs.iter().any(|g| g.wparam == GID_ZOOM as usize));
            for g in zmsgs {
                assert_eq!(DefaultInputHandler(win.hwnd, g.message, g.wparam, g.lparam), 0);
            }
            let zwheel = peek_msg(win.hwnd, WM_MOUSEWHEEL).expect("zoom wheel +120");
            assert_eq!(((zwheel.wparam >> 16) as u16) as i16, WHEEL_DELTA as i16);
            assert_ne!(zwheel.wparam & 0x0008, 0, "MK_CONTROL must be set on zoom wheel");
            assert_eq!(input::GetKeyState(i32::from(VK_CONTROL)) & (0x8000u16 as i16), 0);
            let _ = drain_range(win.hwnd, WM_MOUSEWHEEL, WM_MOUSEWHEEL);

            // 2b. SetGestureConfig blocking GID_PAN suppresses touch pan WM_GESTURE.
            let mut gc = [0u8; 12];
            wr_u32(&mut gc, 0, GID_PAN);
            wr_u32(&mut gc, 4, 0);
            wr_u32(&mut gc, 8, GC_PAN);
            assert_eq!(input::SetGestureConfig(win.hwnd, 0, 1, gc.as_ptr(), 12), TRUE);
            let p_down = build_touch_pti(1, 120, 200, PF_INRANGE | PF_INCONTACT | PF_DOWN);
            assert_eq!(input::InjectSyntheticPointerInput(dev, p_down.as_ptr(), 1), TRUE);
            dispatch_pointers(win.hwnd);
            let p_move = build_touch_pti(1, 120, 100, PF_INRANGE | PF_INCONTACT | PF_UPDATE);
            assert_eq!(input::InjectSyntheticPointerInput(dev, p_move.as_ptr(), 1), TRUE);
            dispatch_pointers(win.hwnd);
            let p_up = build_touch_pti(1, 120, 100, PF_UP);
            assert_eq!(input::InjectSyntheticPointerInput(dev, p_up.as_ptr(), 1), TRUE);
            dispatch_pointers(win.hwnd);
            assert!(peek_msg(win.hwnd, WM_GESTURE).is_none());

            // 3. VetoZoomAction: SysListView32 inside SHELLDLL_DefView suppresses Ctrl+wheel.
            let defview = make_window(
                "SHELLDLL_DefView",
                ws::POPUP | ws::VISIBLE,
                WNDPROC_HANDLE_DEF_WINDOW_W,
                null_mut(),
            );
            let listview = make_window(
                "SysListView32",
                ws::CHILD | ws::VISIBLE,
                WNDPROC_HANDLE_DEF_WINDOW_W,
                defview.hwnd,
            );
            let _ = input::SetFocus(listview.hwnd);
            let zinst = next_gesture_instance();
            post_gesture(listview.hwnd as usize, GID_ZOOM, GF_BEGIN, POINT { x: 100, y: 100 }, zinst, 60);
            post_gesture(listview.hwnd as usize, GID_ZOOM, GF_END, POINT { x: 100, y: 100 }, zinst, 160);
            for g in drain_range(listview.hwnd, WM_GESTURE, WM_GESTURE) {
                assert_eq!(DefaultInputHandler(listview.hwnd, g.message, g.wparam, g.lparam), 0);
            }
            assert!(peek_msg(listview.hwnd, WM_MOUSEWHEEL).is_none());

            // 4. Negative contracts: mismatched wParam closes HGESTUREINFO without panning;
            //    invalid handles/pointers/unhandled messages return 0 safely; setting/display
            //    change increments generation counters.
            let _ = input::SetFocus(win.hwnd);
            let bad_inst = next_gesture_instance();
            post_gesture(win.hwnd as usize, GID_PAN, GF_BEGIN, POINT { x: 100, y: 100 }, bad_inst, 0);
            let gmsg = peek_msg(win.hwnd, WM_GESTURE).expect("mismatched gesture");
            assert_eq!(DefaultInputHandler(win.hwnd, WM_GESTURE, GID_ZOOM as usize, gmsg.lparam), 0);
            let mut probe = [0u8; GESTURE_INFO_SIZE];
            wr_u32(&mut probe, 0, GESTURE_INFO_SIZE as u32);
            assert_eq!(input::GetGestureInfo(gmsg.lparam as usize, probe.as_mut_ptr()), FALSE);

            assert_eq!(DefaultInputHandler(null_mut(), WM_POINTERDOWN, 42, 0), 0);
            assert_eq!(DefaultInputHandler(0xDEADusize as HWND, WM_GESTURE, GID_PAN as usize, 0xBEEF), 0);
            assert_eq!(DefaultInputHandler(win.hwnd, WM_POINTERDOWN, 9999, 0), 0);
            assert_eq!(DefaultInputHandler(win.hwnd, 0x0407, 0, 0), 0);

            let sg0 = SETTING_CHANGE_GEN.load(Ordering::Relaxed);
            let dg0 = DISPLAY_CHANGE_GEN.load(Ordering::Relaxed);
            assert_eq!(DefaultInputHandler(win.hwnd, WM_SETTINGCHANGE, 0, 0), 0);
            assert_eq!(DefaultInputHandler(win.hwnd, WM_DISPLAYCHANGE, 0, 0), 0);
            assert_eq!(SETTING_CHANGE_GEN.load(Ordering::Relaxed), sg0 + 1);
            assert_eq!(DISPLAY_CHANGE_GEN.load(Ordering::Relaxed), dg0 + 1);

            input::DestroySyntheticPointerDevice(dev);
        });
    }
}
