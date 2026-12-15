//! Guest-local Win64 `win32u.dll` edge-gesture (`Edgy`) registration syscall
//! (`win32u!NtUserRegisterEdgy`), `user32.dll` private `-noname` ordinal
//! wrappers (`#2514`, `#2515`), and real buffered touch retargeting state
//! machine (`win32u::edgy376`).
//!
//! # Implemented exports
//! - `win32u!NtUserRegisterEdgy(count: u32, items: *const u8, register: BOOL) -> BOOL`
//! - `user32!#2514` (`register_edgy(count, items) -> BOOL`, `-noname`):
//!   forwards to `NtUserRegisterEdgy(count, items, TRUE)`.
//! - `user32!#2515` (`unregister_edgy(count, items) -> BOOL`, `-noname`):
//!   forwards to `NtUserRegisterEdgy(count, items, FALSE)`.
//!
//! # Real guest synthetic-touch consumer
//! Integrated into `user32::input::touch::injection` strictly after
//! `DelayZonePalmRejection` (`palm294`) and `DoContactVisualization`
//! (`visual297` / `ink323`), and strictly before message generation /
//! `legacy::publish` / `delegate316` interception:
//! - Buffers single-contact synthetic touch (`POINTER_DEVICE_TYPE_TOUCH = 3`)
//!   frames starting inside a registered 529-HIMETRIC edge band (`Left = 0`,
//!   `Top = 1`, `Right = 2`, `Bottom = 3`) without publishing `WM_TOUCH` /
//!   `WM_GESTURE` handles or posting `WM_POINTER*` messages to the underlying
//!   window during disambiguation.
//! - Recognizes inward edge swipes crossing `> 450` HIMETRIC within `<= 450 ms`
//!   inside the retail directional cone `82 * inward >= 57 * abs(ortho)`:
//!   retargets all buffered frames and active pointer capture (`device.active`)
//!   to the live registered listener window (verified by exact `Weak<Window>`
//!   identity, non-destroying, same desktop) and delivers them in FIFO order
//!   (`WM_POINTER*`, `WM_TOUCH`, `WM_GESTURE`, or `delegate316` if delegated).
//! - Rejects taps (lift before threshold), orthogonal/outward swipes, `> 450 ms`
//!   timeouts, multi-contact frames, device switches, recent-up (`< 350 ms` and
//!   `< 4000` HIMETRIC) lifts in an edge zone, or invalidated/unregistered
//!   listeners by flushing all buffered frames in FIFO order back to their
//!   original live target window(s).
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail Windows 11 x64 `win32kfull.sys`
//! (`ImageBase=0x1c0000000`, `win32kfull_AD4A432B6CF0B6268BFD5143A39F4EFA1.pdb`),
//! `win32kbase.sys` (`win32kbase_6D76500C9E5AA59812CC93815DB95EA21.pdb`), and
//! `user32.dll`:
//! - `win32kfull.sys`:
//!   - `NtUserRegisterEdgy` (`0x15e2f0..0x15e4d4`, SEH scope `0x15e352..0x15e49a`
//!     filter `0x332375` -> `SetLastNtError` `0xfcc64` -> `ERROR_NOACCESS = 998`):
//!     3 args `(UINT32 count, const EDGY_ITEM *items, BOOL fRegister)` where each
//!     item is 32 (`0x20`) bytes: `+0x00 HANDLE hDevice`, `+0x08 HWND hwnd`,
//!     `+0x10 UINT32 location`, `+0x18` zeroed/ignored.
//!     - `count == 0` -> `ERROR_INVALID_PARAMETER (87)`.
//!     - `!IsShellProcess` (`0x15fa1c`) -> `ERROR_ACCESS_DENIED (5)`.
//!     - When `fRegister != 0`: validates `hDevice` (`HMValidateHandleWithDescriptor`
//!       type `0x13`, `87`), allows `hwnd == NULL` or validates live
//!       non-destroying same-process `hwnd` with `pwnd+0x104 == 0` (no active
//!       input delegation, `87`), calls `EdgyRegisterListener` (`0x2ac6a0`) ->
//!       `_AddOrUpdateListener` (`0x2abadc`) -> `_GrowListeners` (`0x2abed8`,
//!       capacity cap 64 -> `ERROR_NOT_ENOUGH_MEMORY = 8`).
//!     - When `fRegister == 0`: skips device/window validation, calls
//!       `EdgyUnregisterListener` (`0x25fa00`) -> `_FindListener` (`0x2abc88`) /
//!       `_RemoveListenerCore` (`0x2ac4c8`, clears active listener pointer if
//!       matching), always returning `TRUE` preserving `LastError`.
//!   - `Edgy::ProcessInput` (`0x24097c`), `Edgy::_OnInput` (`0x240a50`, 24-entry
//!     transition table at `0x348fb0`/`0x348fd0`), `Edgy::_GetArcData` (`0x240b1c`),
//!     `Edgy::_HitTestEdgyRegion` (`0x2abf70`, default config table `0x349150`:
//!     touch edge `529`, dist `450`, time `450 ms`, cone `(82, 57)`),
//!     `Edgy::_GetDisambiguationArcData` (`0x2abde8`), `Edgy::_OnStateTransition`
//!     (`0x2ac33c`), `Edgy::_StoreLastUpDataAndPost` (`0x2ac580`, `350 ms` /
//!     `4000` HIMETRIC recent-up block and `0x023D` post on `Top` lift),
//!     `Edgy::_AdjustFrameHwnd` (`0x2abb7c`).
//! - `win32kbase.sys`:
//!   - `CTouchProcessor::DoContactVisualizationAndGenerateMessages` (`0x20e0e8`):
//!     runs `DoContactVisualization` (`0x20e1f0`) before `ApiSetEditionEdgyProcessInput`
//!     (`0x20e233`), buffering frames when Edgy returns `0` and flushing
//!     `first_buffered..=current` via `GenerateMessagesCore` when Edgy returns `1`.
//!   - `CTouchProcessor::AdjustEdgyFrameInputDest` (`0x20a1e0`): updates pointer
//!     capture (`SetPointerInputCapture`) and every buffered frame's target
//!     (`SetPointerInfoNodeTarget`) to the Edgy listener window.
//! - `user32.dll` (`10.0.26100.712`):
//!   - `#2514` (`-noname`, `0x76c60`): `mov r8d, 1; jmp [__imp_NtUserRegisterEdgy]`.
//!   - `#2515` (`-noname`, `0x69900`): `xor r8d, r8d; jmp [__imp_NtUserRegisterEdgy]`.
//!
//! # Lock ordering
//! `EDGY_STATE` is a strict leaf lock: it is never held while calling into
//! `user32::window`, `user32::message`, `user32::misc`, `user32::input`,
//! `delegate316`, `ptp298`, guest memory probes, or any callback.

use super::{delegate316, ptp298};
use crate::kernel32::memory;
use crate::teb;
use crate::types::{err, BOOL, FALSE, TRUE};
use crate::user32::{e, guest, input, message, misc, set_error, window, POINT, RECT};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

const EDGY_ITEM_SIZE: usize = 32;
/// Retail `_GrowListeners` (`0x2abed8`) stops growing once `len > 32` (`cap = 64`).
const MAX_LISTENERS: usize = 64;
/// Bounded per-call registration batch limit to avoid pathological input loops.
const MAX_BATCH_ITEMS: usize = 4096;
/// Bounded maximum buffered frames held during `Disambiguating (1)`.
const MAX_BUFFERED_FRAMES: usize = 256;

const PT_TOUCH: u32 = 2;
const PT_PEN: u32 = 3;

const POINTER_FLAG_INCONTACT: u32 = 0x0000_0004;
const POINTER_FLAG_PRIMARY: u32 = 0x0000_2000;
const POINTER_FLAG_UP: u32 = 0x0004_0000;

const EDGY_LEFT: u32 = 0;
const EDGY_TOP: u32 = 1;
const EDGY_RIGHT: u32 = 2;
const EDGY_BOTTOM: u32 = 3;

/// Confirmed retail touch edge parameters (`win32kfull.sys` `0x349150`):
/// edge band `529` (`0x211`) HIMETRIC, disambiguation distance `450` (`0x1c2`)
/// HIMETRIC, timeout `450` (`0x1c2`) ms, cone `82 * inward >= 57 * abs(ortho)`.
const TOUCH_EDGE_HIMETRIC: i32 = 529;
const TOUCH_DISAMBIG_DIST_HIMETRIC: i64 = 450;
const TOUCH_DISAMBIG_DIST_SQ: i64 = TOUCH_DISAMBIG_DIST_HIMETRIC * TOUCH_DISAMBIG_DIST_HIMETRIC;
const TOUCH_DISAMBIG_TIME_MS: u32 = 450;
const CONE_INWARD_WEIGHT: i64 = 82;
const CONE_ORTHO_WEIGHT: i64 = 57;

/// Retail `_InitializeData` (`0x2ac1c8`) recent-up suppression thresholds.
const RECENT_UP_TIME_MS: u32 = 350;
const RECENT_UP_DIST_HIMETRIC: u32 = 4000;

/// Retail `_PostEdgyInertia` (`0x2ac46c`) internal message posted on `Top` lift.
const WM_EDGY_INERTIA: u32 = 0x023D;

// Arc flag bits (`win32kfull!Edgy::_GetArcData` `0x240eb8..0x240f3c`).
const ARC_NO_CONTACTS: u32 = 0x0001;
const ARC_HAS_PRIMARY: u32 = 0x0002;
const ARC_MULTI_POINTER: u32 = 0x0004;
const ARC_VALID_TYPE_DEV: u32 = 0x0008;
const ARC_HIT_EDGY: u32 = 0x0010;
const ARC_INERTIA_BLOCK: u32 = 0x0020;
const ARC_RECENT_UP_BLOCK: u32 = 0x0040;
const ARC_NEEDS_DISAMBIG: u32 = 0x0080;
const ARC_DISAMB_IS_EDGY: u32 = 0x0100;
const ARC_DISAMB_DECIDED: u32 = 0x0200;
const ARC_DISAMB_IN_TIME: u32 = 0x0400;
const ARC_LISTENER_INVALID: u32 = 0x1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum State {
    Idle = 0,
    Disambiguating = 1,
    EdgyActive = 2,
    Passthrough = 3,
    Error = 4,
}

#[derive(Clone)]
struct Listener {
    device: usize,
    hwnd: usize,
    window: Option<Weak<window::Window>>,
    queue: Weak<message::Queue>,
    registration: Arc<()>,
    location: u32,
}

#[derive(Clone, Copy)]
struct LastUpData {
    device: usize,
    time: u32,
    pt: POINT,
}

#[derive(Clone)]
struct EdgyData {
    shell_hwnd: usize,
    shell_window: Option<Weak<window::Window>>,
    listeners: Vec<Listener>,
    state: State,
    active_device: usize,
    active_listener_key: Option<(usize, u32)>,
    active_location: u32,
    active_primary_id: u32,
    start_pt: POINT,
    start_time: u32,
    last_up: Option<LastUpData>,
}

impl Default for EdgyData {
    fn default() -> Self {
        Self {
            shell_hwnd: 0,
            shell_window: None,
            listeners: Vec::new(),
            state: State::Idle,
            active_device: 0,
            active_listener_key: None,
            active_location: 0,
            active_primary_id: 0,
            start_pt: POINT::default(),
            start_time: 0,
            last_up: None,
        }
    }
}

impl EdgyData {
    fn clear_active(&mut self) {
        self.active_device = 0;
        self.active_listener_key = None;
        self.active_location = 0;
        self.active_primary_id = 0;
        self.start_pt = POINT::default();
        self.start_time = 0;
    }

    fn reset_all(&mut self) {
        self.shell_hwnd = 0;
        self.shell_window = None;
        self.listeners.clear();
        self.state = State::Idle;
        self.clear_active();
        self.last_up = None;
    }

    fn sync_enabled_flag(&self) {
        let enabled = !self.listeners.is_empty() || self.state != State::Idle;
        EDGY_ENABLED.store(enabled, Ordering::Release);
    }

    fn find_listener_pos(&self, device: usize, location: u32) -> Option<usize> {
        self.listeners
            .iter()
            .position(|l| l.device == device && l.location == location)
    }

    fn remove_listener_at(&mut self, pos: usize) {
        let removed = self.listeners.remove(pos);
        if self.active_listener_key == Some((removed.device, removed.location)) {
            self.active_listener_key = None;
        }
    }
}

static EDGY_STATE: LazyLock<Mutex<EdgyData>> = LazyLock::new(|| Mutex::new(EdgyData::default()));
static EDGY_ENABLED: AtomicBool = AtomicBool::new(false);
static EDGY_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Contact snapshot passed by `user32::input::touch::injection` into Edgy.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EdgyContact {
    pub kind: u32,
    pub pointer_id: u32,
    pub flags: u32,
    pub source: usize,
    pub metric: POINT,
    pub raw_metric: POINT,
    pub time: u32,
}

/// Verified live target window for retargeting buffered frames and capture.
pub(crate) struct EdgyRetarget {
    pub hwnd: usize,
    pub window: Weak<window::Window>,
    pub queue: Weak<message::Queue>,
    pub primary_pointer_id: u32,
}

/// Deferred `WM_EDGY_INERTIA (0x023D)` post emitted on non-Edgy `Top` lift.
#[derive(Clone, Debug)]
pub(crate) struct EdgyInertiaPost {
    window: Weak<window::Window>,
    registration: Arc<()>,
    device: usize,
    pub hwnd: usize,
    pub location: u32,
    pub time_ms: u32,
}

/// Outcome returned by [`process_frame`] to `user32::input::touch::injection`.
pub(crate) enum EdgyDecision {
    /// Hold the frame in `Disambiguating (1)`; do not generate messages yet.
    Buffer,
    /// Deliver any flushed buffered frames (when `flush_buffered`) followed by
    /// the current frame, optionally retargeting `primary_pointer_id` to
    /// `retarget`.
    Deliver {
        flush_buffered: bool,
        retarget: Option<EdgyRetarget>,
        inertia_post: Option<EdgyInertiaPost>,
    },
}

/// Action returned by [`on_window_destroyed`] to `user32::input::touch::injection`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EdgyWindowTeardown {
    None,
    DiscardBuffered,
    FlushBuffered,
}

#[derive(Clone, Copy)]
struct EdgyItem {
    device: usize,
    hwnd: usize,
    location: u32,
}

#[inline]
fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

/// Fast lock-free check used by `user32::input::touch::injection` to keep the
/// non-Edgy path completely zero-overhead.
#[inline]
pub(crate) fn is_enabled() -> bool {
    EDGY_ENABLED.load(Ordering::Acquire)
}

/// Monotonic epoch bumped whenever Edgy resets its buffer state (display mode
/// change or test reset), allowing `injection.rs` to discard stale buffered
/// frames without cross-module lock coupling.
#[inline]
pub(crate) fn buffer_epoch() -> u64 {
    EDGY_EPOCH.load(Ordering::Acquire)
}

fn live_shell_window() -> Option<Arc<window::Window>> {
    if !misc::station::on_interactive_station() {
        return None;
    }
    let hwnd = unsafe { window::GetShellWindow() } as usize;
    if hwnd == 0 || hwnd == window::DESKTOP_HWND {
        return None;
    }
    let w = window::get(hwnd)?;
    if w.data().destroying {
        return None;
    }
    Some(w)
}

fn is_valid_pointer_device(device: usize) -> bool {
    if device == 0 {
        return false;
    }
    input::is_touch_or_pen_source(device)
        || ptp298::live_ptp_device(device).is_some_and(|d| d.live.upgrade().is_some())
}

unsafe fn read_edgy_item(base: *const u8, index: usize) -> Option<EdgyItem> {
    let off = index.checked_mul(EDGY_ITEM_SIZE)?;
    let addr = (base as usize).checked_add(off)?;
    if addr <= u16::MAX as usize || addr.checked_add(EDGY_ITEM_SIZE).is_none() {
        return None;
    }
    let mut raw = [0u8; EDGY_ITEM_SIZE];
    if !guest::valid(addr, EDGY_ITEM_SIZE, false)
        || !memory::guest_io_accessible(addr, EDGY_ITEM_SIZE, false)
        || memory::read_guest_io_bytes(addr as *const u8, &mut raw).is_err()
    {
        return None;
    }
    Some(EdgyItem {
        device: u64::from_le_bytes(raw[0..8].try_into().unwrap()) as usize,
        hwnd: u64::from_le_bytes(raw[8..16].try_into().unwrap()) as usize,
        location: u32::from_le_bytes(raw[16..20].try_into().unwrap()),
    })
}

fn resolve_live_listener(listener: &Listener, shell_tid: u32) -> Option<Arc<window::Window>> {
    if listener.hwnd == 0 || listener.hwnd == window::DESKTOP_HWND {
        return None;
    }
    let expected = listener.window.as_ref()?.upgrade()?;
    let live = window::get(listener.hwnd)?;
    if !Arc::ptr_eq(&live, &expected) || live.data().destroying {
        return None;
    }
    if !misc::same_desktop(shell_tid, live.tid) || delegate316::has_active_delegation_entry(&live) {
        return None;
    }
    message::queue_of(live.tid)
        .filter(|q| q.has_owner() && listener.queue.as_ptr() == Arc::as_ptr(q))?;
    Some(live)
}

#[inline]
fn pt_in_rect(r: RECT, pt: POINT) -> bool {
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

/// Retail `Edgy::_HitTestEdgyRegion` (`0x2abf70`) for synthetic touch
/// (`POINTER_DEVICE_TYPE_TOUCH = 3`, edge band `529` HIMETRIC).
fn hit_test_edgy_region<'a>(
    listeners: &'a [Listener],
    device: usize,
    pt: POINT,
    device_rect: RECT,
) -> Option<&'a Listener> {
    if device_rect.right <= device_rect.left || device_rect.bottom <= device_rect.top {
        return None;
    }
    for listener in listeners {
        if listener.device != device {
            continue;
        }
        let hit_rect = match listener.location {
            EDGY_LEFT => RECT::new(
                device_rect.left,
                device_rect.top,
                device_rect.left.saturating_add(TOUCH_EDGE_HIMETRIC),
                device_rect.bottom,
            ),
            EDGY_TOP => RECT::new(
                device_rect.left,
                device_rect.top,
                device_rect.right,
                device_rect.top.saturating_add(TOUCH_EDGE_HIMETRIC),
            ),
            EDGY_RIGHT => RECT::new(
                device_rect.right.saturating_sub(TOUCH_EDGE_HIMETRIC),
                device_rect.top,
                device_rect.right.saturating_add(1),
                device_rect.bottom,
            ),
            EDGY_BOTTOM => RECT::new(
                device_rect.left,
                device_rect.bottom.saturating_sub(TOUCH_EDGE_HIMETRIC),
                device_rect.right,
                device_rect.bottom.saturating_add(1),
            ),
            _ => RECT::default(),
        };
        if pt_in_rect(hit_rect, pt) {
            return Some(listener);
        }
    }
    None
}

/// Retail `Edgy::_GetDisambiguationArcData` (`0x2abde8`):
/// - `elapsed > 450 ms` -> `0` (timeout -> `Passthrough`)
/// - `dx*dx + dy*dy <= 450*450` -> `0x400` (keep buffering)
/// - `82*inward >= 57*abs(ortho)` -> `0x700` (Edgy recognized -> `EdgyActive`)
/// - otherwise -> `0x600` (disambiguated out -> `Passthrough`)
fn get_disambiguation_arc_data(
    start_pt: POINT,
    start_time: u32,
    location: u32,
    cur_pt: POINT,
    cur_time: u32,
) -> u32 {
    if cur_time.wrapping_sub(start_time) > TOUCH_DISAMBIG_TIME_MS {
        return 0;
    }
    let dx = i64::from(cur_pt.x) - i64::from(start_pt.x);
    let dy = i64::from(cur_pt.y) - i64::from(start_pt.y);
    let dist_sq = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
    if dist_sq <= TOUCH_DISAMBIG_DIST_SQ {
        return ARC_DISAMB_IN_TIME;
    }
    let (inward, ortho) = match location {
        EDGY_LEFT => (dx, dy),
        EDGY_TOP => (dy, dx),
        EDGY_RIGHT => (-dx, dy),
        EDGY_BOTTOM => (-dy, dx),
        _ => (0, 0),
    };
    let c1 = CONE_INWARD_WEIGHT * inward + CONE_ORTHO_WEIGHT * ortho;
    let c2 = CONE_ORTHO_WEIGHT * ortho - CONE_INWARD_WEIGHT * inward;
    if c1 >= 0 && c2 <= 0 {
        ARC_DISAMB_IN_TIME | ARC_DISAMB_DECIDED | ARC_DISAMB_IS_EDGY
    } else {
        ARC_DISAMB_IN_TIME | ARC_DISAMB_DECIDED
    }
}

/// Retail `Edgy::_OnInput` (`0x240a50`) 24-entry state transition table
/// (`win32kfull.sys` `0x348fb0` / `0x348fd0`).
fn eval_transition(state: State, flags: u32) -> State {
    const TABLE: [(u32, u32, State); 24] = [
        // State::Idle (0..10)
        (ARC_NO_CONTACTS, ARC_NO_CONTACTS, State::Idle),
        (ARC_MULTI_POINTER, ARC_MULTI_POINTER, State::Passthrough),
        (
            ARC_LISTENER_INVALID,
            ARC_LISTENER_INVALID,
            State::Passthrough,
        ),
        (ARC_VALID_TYPE_DEV, 0, State::Passthrough),
        (
            ARC_HAS_PRIMARY | ARC_HIT_EDGY,
            ARC_HAS_PRIMARY,
            State::Passthrough,
        ),
        (ARC_NO_CONTACTS | ARC_HAS_PRIMARY, 0, State::Passthrough),
        (ARC_RECENT_UP_BLOCK, ARC_RECENT_UP_BLOCK, State::Passthrough),
        (ARC_INERTIA_BLOCK, ARC_INERTIA_BLOCK, State::Passthrough),
        (
            ARC_HAS_PRIMARY | ARC_NEEDS_DISAMBIG,
            ARC_HAS_PRIMARY,
            State::EdgyActive,
        ),
        (
            ARC_HAS_PRIMARY | ARC_NEEDS_DISAMBIG,
            ARC_HAS_PRIMARY | ARC_NEEDS_DISAMBIG,
            State::Disambiguating,
        ),
        // State::Disambiguating (10..18)
        (ARC_NO_CONTACTS, ARC_NO_CONTACTS, State::Idle),
        (ARC_VALID_TYPE_DEV, 0, State::Passthrough),
        (ARC_MULTI_POINTER, ARC_MULTI_POINTER, State::Passthrough),
        (
            ARC_LISTENER_INVALID,
            ARC_LISTENER_INVALID,
            State::Passthrough,
        ),
        (ARC_DISAMB_IN_TIME, 0, State::Passthrough),
        (
            ARC_DISAMB_IS_EDGY | ARC_DISAMB_DECIDED,
            ARC_DISAMB_DECIDED,
            State::Passthrough,
        ),
        (ARC_DISAMB_DECIDED, ARC_DISAMB_DECIDED, State::EdgyActive),
        (ARC_DISAMB_DECIDED, 0, State::Disambiguating),
        // State::EdgyActive (18..20)
        (ARC_NO_CONTACTS, 0, State::EdgyActive),
        (ARC_NO_CONTACTS, ARC_NO_CONTACTS, State::Idle),
        // State::Passthrough (20..22)
        (ARC_NO_CONTACTS, 0, State::Passthrough),
        (ARC_NO_CONTACTS, ARC_NO_CONTACTS, State::Idle),
        // State::Error (22..24)
        (ARC_NO_CONTACTS, ARC_NO_CONTACTS, State::Idle),
        (ARC_NO_CONTACTS, 0, State::Error),
    ];
    let range = match state {
        State::Idle => 0..10,
        State::Disambiguating => 10..18,
        State::EdgyActive => 18..20,
        State::Passthrough => 20..22,
        State::Error => 22..24,
    };
    for &(mask, val, next) in &TABLE[range] {
        if (flags & mask) == val {
            return next;
        }
    }
    State::Error
}

/// Evaluates one incoming pointer frame against the retail Edgy state machine
/// (`Edgy::ProcessInput` `0x24097c`, `_OnInput` `0x240a50`, `_GetArcData`
/// `0x240b1c`, `_OnStateTransition` `0x2ac33c`).
///
/// Called by `user32::input::touch::injection::deliver_locked` under `DEVICES`
/// lock, strictly after `palm294` and `visual297`/`ink323`.
pub(crate) fn process_frame(
    contacts: &[EdgyContact],
    device_rect: RECT,
    buffered_len: usize,
) -> EdgyDecision {
    if !is_enabled() {
        return EdgyDecision::Deliver {
            flush_buffered: false,
            retarget: None,
            inertia_post: None,
        };
    }

    // 1. Validate exact live shell identity outside EDGY_STATE.
    let cur_shell = live_shell_window();
    let Some(shell_arc) = cur_shell else {
        let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
        let was_disamb = st.state == State::Disambiguating;
        st.reset_all();
        st.sync_enabled_flag();
        return EdgyDecision::Deliver {
            flush_buffered: was_disamb,
            retarget: None,
            inertia_post: None,
        };
    };

    // 2. Snapshot Edgy state under strict leaf lock, verifying exact shell match.
    let snap = {
        let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
        let same_shell = st.shell_hwnd == shell_arc.hwnd
            && st
                .shell_window
                .as_ref()
                .and_then(Weak::upgrade)
                .is_some_and(|orig| Arc::ptr_eq(&orig, &shell_arc));
        if !same_shell {
            let was_disamb = st.state == State::Disambiguating;
            st.reset_all();
            st.sync_enabled_flag();
            return EdgyDecision::Deliver {
                flush_buffered: was_disamb,
                retarget: None,
                inertia_post: None,
            };
        }
        if st.listeners.is_empty() && st.state == State::Idle {
            st.sync_enabled_flag();
            return EdgyDecision::Deliver {
                flush_buffered: false,
                retarget: None,
                inertia_post: None,
            };
        }
        st.clone()
    };

    // 3. Compute `_GetArcData` (`0x240b1c`) outside `EDGY_STATE`.
    let mut total_contacts = 0u32;
    let mut in_contact_count = 0u32;
    let mut valid_type_and_dev = true;
    let mut primary: Option<EdgyContact> = None;
    let mut arc_pt = POINT::default();
    let mut arc_time = 0u32;

    for &c in contacts {
        total_contacts += 1;
        if c.flags & POINTER_FLAG_INCONTACT != 0 {
            in_contact_count += 1;
            if c.flags & POINTER_FLAG_PRIMARY != 0 {
                primary = Some(c);
                arc_pt = c.raw_metric;
                arc_time = c.time;
            }
        }
        if !matches!(c.kind, PT_TOUCH | PT_PEN) {
            valid_type_and_dev = false;
        }
        if snap.active_device != 0 && c.source != snap.active_device {
            valid_type_and_dev = false;
        }
    }

    let mut hit_edgy = false;
    let mut listener_invalid = false;
    let mut needs_disambig = false;
    let mut disamb_bits = 0u32;
    let mut matched_key: Option<(usize, u32)> = None;
    let mut matched_location = 0u32;
    let mut resolved_target: Option<Arc<window::Window>> = None;

    if snap.state == State::Idle && valid_type_and_dev && primary.is_some() && in_contact_count == 1
    {
        let p = primary.unwrap();
        // Retail `0x240c29`: only `POINTER_DEVICE_TYPE_TOUCH (3)` and
        // `POINTER_DEVICE_TYPE_INTEGRATED_PEN (1)` qualify; synthetic pen is
        // `POINTER_DEVICE_TYPE_EXTERNAL_PEN (2)` and passes straight through.
        if p.kind != PT_TOUCH {
            valid_type_and_dev = false;
        } else if let Some(listener) =
            hit_test_edgy_region(&snap.listeners, p.source, p.raw_metric, device_rect)
        {
            hit_edgy = true;
            needs_disambig = true;
            matched_key = Some((listener.device, listener.location));
            matched_location = listener.location;
            if let Some(live) = resolve_live_listener(listener, shell_arc.tid) {
                resolved_target = Some(live);
            } else {
                listener_invalid = true;
            }
        }
    } else if valid_type_and_dev && snap.state == State::Disambiguating {
        let active_listener = snap.active_listener_key.and_then(|(dev, loc)| {
            snap.listeners
                .iter()
                .find(|l| l.device == dev && l.location == loc)
        });
        if let Some(listener) = active_listener {
            if let Some(live) = resolve_live_listener(listener, shell_arc.tid) {
                resolved_target = Some(live);
                disamb_bits = get_disambiguation_arc_data(
                    snap.start_pt,
                    snap.start_time,
                    snap.active_location,
                    arc_pt,
                    arc_time,
                );
            } else {
                listener_invalid = true;
            }
        } else {
            listener_invalid = true;
        }
        matched_key = snap.active_listener_key;
        matched_location = snap.active_location;
    }

    let mut recent_up_block = false;
    if snap.state == State::Idle {
        if let (Some(p), Some(last_up)) = (primary, snap.last_up) {
            if arc_time.wrapping_sub(last_up.time) < RECENT_UP_TIME_MS
                && p.source == last_up.device
                && arc_pt.x.abs_diff(last_up.pt.x) < RECENT_UP_DIST_HIMETRIC
                && arc_pt.y.abs_diff(last_up.pt.y) < RECENT_UP_DIST_HIMETRIC
            {
                recent_up_block = true;
            }
        }
    }

    let mut arc_flags = 0u32;
    if in_contact_count == 0 {
        arc_flags |= ARC_NO_CONTACTS;
    }
    if primary.is_some() {
        arc_flags |= ARC_HAS_PRIMARY;
    }
    if total_contacts > 1 {
        arc_flags |= ARC_MULTI_POINTER;
    }
    if valid_type_and_dev {
        arc_flags |= ARC_VALID_TYPE_DEV;
    }
    if hit_edgy {
        arc_flags |= ARC_HIT_EDGY;
    }
    if needs_disambig {
        arc_flags |= ARC_NEEDS_DISAMBIG;
    }
    if listener_invalid {
        arc_flags |= ARC_LISTENER_INVALID;
    }
    arc_flags |= disamb_bits;
    if recent_up_block {
        arc_flags |= ARC_RECENT_UP_BLOCK;
    }

    let prev_state = snap.state;
    let mut next_state = eval_transition(prev_state, arc_flags);
    if next_state == State::Disambiguating && buffered_len >= MAX_BUFFERED_FRAMES {
        next_state = State::Passthrough;
    }

    // 4. Commit state transition under leaf lock (`_OnStateTransition` `0x2ac33c`).
    let mut retarget: Option<EdgyRetarget> = None;
    let mut inertia_post: Option<EdgyInertiaPost> = None;

    {
        let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
        let still_same_shell = st.shell_hwnd == shell_arc.hwnd
            && st
                .shell_window
                .as_ref()
                .and_then(Weak::upgrade)
                .is_some_and(|orig| Arc::ptr_eq(&orig, &shell_arc));
        if !still_same_shell {
            let was_disamb = st.state == State::Disambiguating;
            st.reset_all();
            st.sync_enabled_flag();
            return EdgyDecision::Deliver {
                flush_buffered: was_disamb,
                retarget: None,
                inertia_post: None,
            };
        }

        // Re-verify the listener still exists in live state if entering EdgyActive.
        if (next_state == State::EdgyActive && prev_state != State::EdgyActive)
            || (next_state == State::Disambiguating && prev_state == State::Idle)
        {
            let live_match = matched_key
                .and_then(|(dev, loc)| {
                    st.listeners
                        .iter()
                        .find(|l| l.device == dev && l.location == loc)
                })
                .zip(resolved_target.as_ref())
                .is_some_and(|(l, w)| {
                    snap.find_listener_pos(l.device, l.location)
                        .is_some_and(|i| {
                            Arc::ptr_eq(&snap.listeners[i].registration, &l.registration)
                        })
                        && l.hwnd == w.hwnd
                        && l.window
                            .as_ref()
                            .and_then(Weak::upgrade)
                            .is_some_and(|orig| Arc::ptr_eq(&orig, w))
                });
            if !live_match
                || (prev_state == State::Disambiguating && st.active_listener_key != matched_key)
            {
                next_state = State::Passthrough;
            }
        }

        if next_state != prev_state {
            match next_state {
                State::Idle => {
                    // Retail `_StoreLastUpDataAndPost` (`0x2ac580`): runs when
                    // leaving non-EdgyActive state for Idle.
                    if prev_state != State::EdgyActive {
                        for &c in contacts {
                            if c.flags & POINTER_FLAG_UP == 0 || c.kind != PT_TOUCH {
                                continue;
                            }
                            if let Some(l) =
                                hit_test_edgy_region(&st.listeners, c.source, c.metric, device_rect)
                                    .cloned()
                            {
                                st.last_up = Some(LastUpData {
                                    device: c.source,
                                    time: c.time,
                                    pt: c.metric,
                                });
                                if let Some(window) = l.window.filter(|_| l.location == EDGY_TOP) {
                                    inertia_post = Some(EdgyInertiaPost {
                                        window,
                                        registration: l.registration,
                                        device: l.device,
                                        hwnd: l.hwnd,
                                        location: EDGY_TOP,
                                        time_ms: RECENT_UP_TIME_MS,
                                    });
                                }
                                break;
                            }
                        }
                    }
                    st.clear_active();
                }
                State::Disambiguating => {
                    if let Some(p) = primary {
                        st.active_device = p.source;
                        st.active_listener_key = matched_key;
                        st.active_location = matched_location;
                        st.active_primary_id = p.pointer_id;
                        st.start_pt = arc_pt;
                        st.start_time = arc_time;
                    }
                }
                State::EdgyActive => {
                    if let Some(live_win) = resolved_target {
                        let pid =
                            if prev_state == State::Disambiguating && st.active_primary_id != 0 {
                                st.active_primary_id
                            } else {
                                primary.map_or(0, |p| p.pointer_id)
                            };
                        if let Some(i) = matched_key
                            .filter(|_| pid != 0)
                            .and_then(|(device, location)| st.find_listener_pos(device, location))
                        {
                            retarget = Some(EdgyRetarget {
                                hwnd: live_win.hwnd,
                                window: Arc::downgrade(&live_win),
                                queue: st.listeners[i].queue.clone(),
                                primary_pointer_id: pid,
                            });
                        }
                    }
                }
                State::Passthrough | State::Error => {}
            }
            st.state = next_state;
        }
        st.sync_enabled_flag();
    }

    if next_state == State::Disambiguating {
        EdgyDecision::Buffer
    } else {
        EdgyDecision::Deliver {
            flush_buffered: prev_state == State::Disambiguating,
            retarget,
            inertia_post,
        }
    }
}

/// Posts `WM_EDGY_INERTIA (0x023D)` outside `DEVICES` and `EDGY_STATE` locks
/// matching retail `Edgy::_PostEdgyInertia` (`0x2ac46c`).
pub(crate) fn post_edgy_inertia(post: EdgyInertiaPost) {
    let Some(shell) = live_shell_window() else {
        return;
    };
    let listener = {
        let st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
        if !st
            .shell_window
            .as_ref()
            .is_some_and(|s| s.as_ptr() == Arc::as_ptr(&shell))
        {
            return;
        }
        st.find_listener_pos(post.device, post.location)
            .map(|i| st.listeners[i].clone())
            .filter(|l| Arc::ptr_eq(&l.registration, &post.registration))
    };
    let Some(w) = listener.and_then(|l| resolve_live_listener(&l, shell.tid)) else {
        return;
    };
    if w.hwnd != post.hwnd || post.window.as_ptr() != Arc::as_ptr(&w) {
        return;
    }
    let lparam = (((post.location & 0xFFFF) as usize) << 16) | ((post.time_ms & 0xFFFF) as usize);
    let saved = teb::last_error();
    let _ = message::post_message(post.hwnd, WM_EDGY_INERTIA, 0, lparam as isize);
    set_error(saved);
}

/// Resets active disambiguation/gesture state on display resolution/DPI change
/// while preserving registered listeners (next frame uses updated device rects).
pub(crate) fn on_display_changed() {
    EDGY_EPOCH.fetch_add(1, Ordering::AcqRel);
    let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
    st.state = State::Idle;
    st.clear_active();
    st.last_up = None;
    st.sync_enabled_flag();
}

/// Removes all listeners for `device` (`Edgy::OnDeviceRemoval` `0x25fe5c` /
/// `_RemoveListenersForDevice` `0x2ac530`). Returns `true` when buffered frames
/// owned by `device` should be discarded.
pub(crate) fn on_device_removed(device: usize) -> bool {
    if device == 0 {
        return false;
    }
    let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
    let mut idx = st.listeners.len();
    while idx > 0 {
        idx -= 1;
        if st.listeners[idx].device == device {
            st.remove_listener_at(idx);
        }
    }
    if st.last_up.is_some_and(|u| u.device == device) {
        st.last_up = None;
    }
    let discard_buf = if st.active_device == device {
        let was_disamb = st.state == State::Disambiguating;
        st.state = State::Idle;
        st.clear_active();
        was_disamb
    } else {
        false
    };
    st.sync_enabled_flag();
    discard_buf
}

/// Handles window destruction for shell windows, active pointer targets, and
/// listener windows (`user32::input::touch::injection::forget`).
pub(crate) fn on_window_destroyed(hwnd: usize, dropped_ids: &[u32]) -> EdgyWindowTeardown {
    if hwnd == 0 || !is_enabled() {
        return EdgyWindowTeardown::None;
    }
    let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
    // 1. Shell window teardown invalidates all shell-owned Edgy registrations.
    if st.shell_hwnd == hwnd {
        let was_disamb = st.state == State::Disambiguating;
        st.reset_all();
        st.sync_enabled_flag();
        return if was_disamb {
            EdgyWindowTeardown::FlushBuffered
        } else {
            EdgyWindowTeardown::None
        };
    }
    // 2. If the active contact was retired because its target window died,
    //    reset FSM state to Idle and discard any orphaned buffered frames.
    if st.active_primary_id != 0 && dropped_ids.contains(&st.active_primary_id) {
        let was_disamb = st.state == State::Disambiguating;
        st.state = State::Idle;
        st.clear_active();
        st.sync_enabled_flag();
        return if was_disamb {
            EdgyWindowTeardown::DiscardBuffered
        } else {
            EdgyWindowTeardown::None
        };
    }
    // Listener windows destroyed during Disambiguating/Idle naturally fail
    // `resolve_live_listener` via dead `Weak<Window>` -> `ARC_LISTENER_INVALID`
    // -> `Passthrough` on the next frame, matching retail `_GetArcData`.
    EdgyWindowTeardown::None
}

/// Queue teardown can run under the queue map lock in a TLS destructor.
/// Inspect private identities only, without querying USER32 or the current TEB.
pub(crate) fn on_thread_exit(tid: u32) {
    if tid == 0 || !is_enabled() {
        return;
    }
    let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
    if st
        .shell_window
        .as_ref()
        .and_then(Weak::upgrade)
        .is_none_or(|w| w.tid == tid)
    {
        EDGY_EPOCH.fetch_add(1, Ordering::AcqRel);
        st.reset_all();
    } else {
        for i in (0..st.listeners.len()).rev() {
            if st.listeners[i]
                .window
                .as_ref()
                .is_some_and(|w| w.upgrade().is_none_or(|live| live.tid == tid))
            {
                st.remove_listener_at(i);
            }
        }
    }
    st.sync_enabled_flag();
}

/// Registers or unregisters edge-gesture (`Edgy`) listener entries for the
/// live guest shell process (`win32kfull.sys` `0x15e2f0`).
pub unsafe extern "win64" fn NtUserRegisterEdgy(
    count: u32,
    items: *const u8,
    register: BOOL,
) -> BOOL {
    if count == 0 {
        return fail(e::INVALID_PARAMETER);
    }
    let Some(shell) = live_shell_window() else {
        return fail(err::ERROR_ACCESS_DENIED);
    };
    let shell_weak = Arc::downgrade(&shell);
    let is_register = register != FALSE;

    if count as usize > MAX_BATCH_ITEMS {
        if read_edgy_item(items, 0).is_none() {
            return fail(err::ERROR_NOACCESS);
        }
        return fail(if is_register {
            err::ERROR_NOT_ENOUGH_MEMORY
        } else {
            e::INVALID_PARAMETER
        });
    }

    let caller_tid = teb::thread_id();
    for idx in 0..count as usize {
        let Some(item) = read_edgy_item(items, idx) else {
            return fail(err::ERROR_NOACCESS);
        };

        // Re-verify exact live shell identity across iterations.
        let Some(cur_shell) = live_shell_window() else {
            return fail(err::ERROR_ACCESS_DENIED);
        };
        if !Arc::ptr_eq(&cur_shell, &shell) {
            return fail(err::ERROR_ACCESS_DENIED);
        }

        if is_register {
            if !is_valid_pointer_device(item.device) {
                return fail(e::INVALID_PARAMETER);
            }

            if item.hwnd == 0 {
                let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
                let res = add_or_update_listener_locked(
                    &mut st,
                    shell.hwnd,
                    &shell_weak,
                    item.device,
                    0,
                    None,
                    item.location,
                );
                if let Err(code) = res {
                    drop(st);
                    return fail(code);
                }
                continue;
            }

            if item.hwnd == window::DESKTOP_HWND {
                return fail(e::INVALID_PARAMETER);
            }
            let Some(w) = window::get(item.hwnd) else {
                return fail(e::INVALID_PARAMETER);
            };
            if w.data().destroying
                || !misc::same_desktop(caller_tid, w.tid)
                || delegate316::is_window_delegated(&w)
            {
                return fail(e::INVALID_PARAMETER);
            }

            let win_weak = Arc::downgrade(&w);
            let Some(queue) = message::queue_of(w.tid).filter(|q| q.has_owner()) else {
                return fail(e::INVALID_PARAMETER);
            };
            let res = window::with_live_window(item.hwnd, |live| {
                if !std::ptr::eq(live, Arc::as_ptr(&w))
                    || live.data().destroying
                    || delegate316::has_active_delegation_entry(live)
                {
                    return Err(e::INVALID_PARAMETER);
                }
                let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
                add_or_update_listener_locked(
                    &mut st,
                    shell.hwnd,
                    &shell_weak,
                    item.device,
                    item.hwnd,
                    Some((win_weak, Arc::downgrade(&queue))),
                    item.location,
                )
            });
            match res {
                Some(Ok(())) => {}
                Some(Err(code)) => return fail(code),
                None => return fail(e::INVALID_PARAMETER),
            }
        } else {
            // Retail `0x15e3a3`: unregister skips device/window validation and
            // is idempotent even when no matching listener exists.
            let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
            let same_shell = st.shell_hwnd == shell.hwnd
                && st
                    .shell_window
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .is_some_and(|orig| Arc::ptr_eq(&orig, &shell));
            if same_shell {
                if let Some(pos) = st.find_listener_pos(item.device, item.location) {
                    st.remove_listener_at(pos);
                    st.sync_enabled_flag();
                }
            }
        }
    }

    TRUE
}

fn add_or_update_listener_locked(
    st: &mut EdgyData,
    shell_hwnd: usize,
    shell_weak: &Weak<window::Window>,
    device: usize,
    hwnd: usize,
    target: Option<(Weak<window::Window>, Weak<message::Queue>)>,
    location: u32,
) -> Result<(), u32> {
    let (window_weak, queue) = match target {
        Some((w, q)) => (Some(w), q),
        None => (None, Weak::new()),
    };
    let same_shell = st.shell_hwnd == shell_hwnd
        && st
            .shell_window
            .as_ref()
            .is_some_and(|orig| orig.ptr_eq(shell_weak));
    if !same_shell {
        st.reset_all();
        st.shell_hwnd = shell_hwnd;
        st.shell_window = Some(shell_weak.clone());
    }
    if let Some(pos) = st.find_listener_pos(device, location) {
        if st.active_listener_key == Some((device, location)) {
            // A replacement may not take ownership of another listener's
            // buffered down. The next frame flushes it to its original target.
            st.active_listener_key = None;
        }
        st.listeners[pos].hwnd = hwnd;
        st.listeners[pos].window = window_weak;
        st.listeners[pos].queue = queue;
        st.listeners[pos].registration = Arc::new(());
        st.sync_enabled_flag();
        return Ok(());
    }
    if st.listeners.len() >= MAX_LISTENERS || st.listeners.try_reserve(1).is_err() {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    st.listeners.push(Listener {
        device,
        hwnd,
        window: window_weak,
        queue,
        registration: Arc::new(()),
        location,
    });
    st.sync_enabled_flag();
    Ok(())
}

/// `user32.dll` ordinal `#2514` (`RegisterEdgy`, `-noname`; retail
/// `10.0.26100.712` `0x76c60`: `mov r8d, 1; jmp [__imp_NtUserRegisterEdgy]`).
pub(crate) unsafe extern "win64" fn register_edgy(count: u32, items: *const u8) -> BOOL {
    NtUserRegisterEdgy(count, items, TRUE)
}

/// `user32.dll` ordinal `#2515` (`UnregisterEdgy`, `-noname`; retail
/// `10.0.26100.712` `0x69900`: `xor r8d, r8d; jmp [__imp_NtUserRegisterEdgy]`).
pub(crate) unsafe extern "win64" fn unregister_edgy(count: u32, items: *const u8) -> BOOL {
    NtUserRegisterEdgy(count, items, FALSE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset_for_test() {
        EDGY_EPOCH.fetch_add(1, Ordering::AcqRel);
        let mut st = EDGY_STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.reset_all();
        st.sync_enabled_flag();
    }
    use crate::misc::win32u::{palm294, suppress293, visual297};
    use crate::types::{HANDLE, HWND, LPCWSTR};
    use crate::user32::{
        class, cursor, tick_ms, ws, MSG, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;

    const PTI_SIZE: usize = 152;
    const POINTER_INFO_SIZE: usize = 96;
    const TOUCH_INPUT_SIZE: usize = 48;
    const FEEDBACK_DEFAULT: u32 = 1;
    const FEEDBACK_NONE: u32 = 3;
    const PF_INRANGE: u32 = 0x0000_0002;
    const PF_INCONTACT: u32 = 0x0000_0004;
    const PF_DOWN: u32 = 0x0001_0000;
    const PF_UPDATE: u32 = 0x0002_0000;
    const PF_UP: u32 = 0x0004_0000;
    const WM_TOUCH: u32 = 0x0240;
    const WM_POINTERUPDATE: u32 = 0x0245;
    const WM_POINTERDOWN: u32 = 0x0246;
    const WM_POINTERUP: u32 = 0x0247;
    const WM_POINTERENTER: u32 = 0x0249;
    const WM_POINTERLEAVE: u32 = 0x024A;
    const QS_POINTER: u32 = 0x1000;

    struct ResetGuard;
    impl ResetGuard {
        fn new() -> Self {
            reset_for_test();
            palm294::reset_for_test();
            suppress293::reset_cursor_suppression_for_test();
            Self
        }
    }
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            reset_for_test();
            palm294::reset_for_test();
            suppress293::reset_cursor_suppression_for_test();
        }
    }

    fn build_item(device: usize, hwnd: HWND, location: u32) -> [u8; EDGY_ITEM_SIZE] {
        let mut out = [0u8; EDGY_ITEM_SIZE];
        out[0..8].copy_from_slice(&(device as u64).to_le_bytes());
        out[8..16].copy_from_slice(&(hwnd as usize as u64).to_le_bytes());
        out[16..20].copy_from_slice(&location.to_le_bytes());
        out
    }

    fn build_touch_pti(id: u32, x: i32, y: i32, flags: u32, time: u32) -> [u8; PTI_SIZE] {
        let mut out = [0u8; PTI_SIZE];
        out[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        out[8..12].copy_from_slice(&PT_TOUCH.to_le_bytes());
        out[12..16].copy_from_slice(&id.to_le_bytes());
        out[20..24].copy_from_slice(&flags.to_le_bytes());
        out[40..44].copy_from_slice(&x.to_le_bytes());
        out[44..48].copy_from_slice(&y.to_le_bytes());
        out[72..76].copy_from_slice(&time.to_le_bytes());
        out[108..112].copy_from_slice(&7u32.to_le_bytes());
        out[112..116].copy_from_slice(&(x - 2).to_le_bytes());
        out[116..120].copy_from_slice(&(y - 2).to_le_bytes());
        out[120..124].copy_from_slice(&(x + 2).to_le_bytes());
        out[124..128].copy_from_slice(&(y + 2).to_le_bytes());
        out[144..148].copy_from_slice(&90u32.to_le_bytes());
        out[148..152].copy_from_slice(&512u32.to_le_bytes());
        out
    }

    fn build_pen_pti(id: u32, x: i32, y: i32, flags: u32, time: u32) -> [u8; PTI_SIZE] {
        let mut out = [0u8; PTI_SIZE];
        out[0..4].copy_from_slice(&PT_PEN.to_le_bytes());
        out[8..12].copy_from_slice(&PT_PEN.to_le_bytes());
        out[12..16].copy_from_slice(&id.to_le_bytes());
        out[20..24].copy_from_slice(&flags.to_le_bytes());
        out[40..44].copy_from_slice(&x.to_le_bytes());
        out[44..48].copy_from_slice(&y.to_le_bytes());
        out[72..76].copy_from_slice(&time.to_le_bytes());
        out[108..112].copy_from_slice(&1u32.to_le_bytes());
        out[112..116].copy_from_slice(&512u32.to_le_bytes());
        out
    }

    unsafe fn make_window(
        name: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        style: u32,
    ) -> (HWND, Vec<u16>) {
        let cls: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            x,
            y,
            w,
            h,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (hwnd, cls)
    }

    unsafe fn drain_msgs(hwnd: HWND, min: u32, max: u32) -> Vec<MSG> {
        let mut out = Vec::new();
        let mut m = MSG::default();
        while message::PeekMessageW(&mut m, hwnd, min, max, message::PM_REMOVE) != FALSE {
            out.push(m);
        }
        out
    }

    #[test]
    fn geometry_cone_distance_and_timeout_match_retail_constants() {
        let dr = RECT::new(0, 0, 20000, 12000);
        let listeners = vec![
            Listener {
                device: 0x100,
                hwnd: 0x200,
                queue: Weak::new(),
                registration: Arc::new(()),
                window: None,
                location: EDGY_LEFT,
            },
            Listener {
                device: 0x100,
                hwnd: 0x201,
                queue: Weak::new(),
                registration: Arc::new(()),
                window: None,
                location: EDGY_TOP,
            },
            Listener {
                device: 0x100,
                hwnd: 0x202,
                queue: Weak::new(),
                registration: Arc::new(()),
                window: None,
                location: EDGY_RIGHT,
            },
            Listener {
                device: 0x100,
                hwnd: 0x203,
                queue: Weak::new(),
                registration: Arc::new(()),
                window: None,
                location: EDGY_BOTTOM,
            },
        ];

        // Exact 529 HIMETRIC edge boundaries for all 4 edges.
        assert_eq!(
            hit_test_edgy_region(&listeners, 0x100, POINT { x: 528, y: 2000 }, dr)
                .map(|l| l.location),
            Some(EDGY_LEFT)
        );
        assert!(hit_test_edgy_region(&listeners, 0x100, POINT { x: 529, y: 2000 }, dr).is_none());
        assert_eq!(
            hit_test_edgy_region(&listeners, 0x100, POINT { x: 2000, y: 528 }, dr)
                .map(|l| l.location),
            Some(EDGY_TOP)
        );
        assert!(hit_test_edgy_region(&listeners, 0x100, POINT { x: 2000, y: 529 }, dr).is_none());
        assert_eq!(
            hit_test_edgy_region(
                &listeners,
                0x100,
                POINT {
                    x: 20000 - 529,
                    y: 2000
                },
                dr
            )
            .map(|l| l.location),
            Some(EDGY_RIGHT)
        );
        assert_eq!(
            hit_test_edgy_region(&listeners, 0x100, POINT { x: 20000, y: 2000 }, dr)
                .map(|l| l.location),
            Some(EDGY_RIGHT)
        );
        assert!(hit_test_edgy_region(
            &listeners,
            0x100,
            POINT {
                x: 20000 - 530,
                y: 2000
            },
            dr
        )
        .is_none());
        assert_eq!(
            hit_test_edgy_region(
                &listeners,
                0x100,
                POINT {
                    x: 2000,
                    y: 12000 - 529
                },
                dr
            )
            .map(|l| l.location),
            Some(EDGY_BOTTOM)
        );
        assert_eq!(
            hit_test_edgy_region(&listeners, 0x100, POINT { x: 2000, y: 12000 }, dr)
                .map(|l| l.location),
            Some(EDGY_BOTTOM)
        );

        // Distance 450 exact stays buffering; 451 disambiguates.
        assert_eq!(
            get_disambiguation_arc_data(
                POINT { x: 10, y: 1000 },
                100,
                EDGY_LEFT,
                POINT { x: 460, y: 1000 },
                200
            ),
            ARC_DISAMB_IN_TIME
        );
        assert_eq!(
            get_disambiguation_arc_data(
                POINT { x: 10, y: 1000 },
                100,
                EDGY_LEFT,
                POINT { x: 461, y: 1000 },
                200
            ),
            ARC_DISAMB_IN_TIME | ARC_DISAMB_DECIDED | ARC_DISAMB_IS_EDGY
        );

        // Timeout: 450 ms inclusive passes; 451 ms times out (0).
        assert_eq!(
            get_disambiguation_arc_data(
                POINT { x: 10, y: 1000 },
                100,
                EDGY_LEFT,
                POINT { x: 500, y: 1000 },
                550
            ),
            ARC_DISAMB_IN_TIME | ARC_DISAMB_DECIDED | ARC_DISAMB_IS_EDGY
        );
        assert_eq!(
            get_disambiguation_arc_data(
                POINT { x: 10, y: 1000 },
                100,
                EDGY_LEFT,
                POINT { x: 500, y: 1000 },
                551
            ),
            0
        );

        // Cone: 82 * inward >= 57 * abs(ortho).
        // inward = 570, ortho = 820 -> 82*570 == 57*820 (exact boundary accepted).
        assert_eq!(
            get_disambiguation_arc_data(
                POINT { x: 0, y: 0 },
                10,
                EDGY_LEFT,
                POINT { x: 570, y: 820 },
                50
            ),
            ARC_DISAMB_IN_TIME | ARC_DISAMB_DECIDED | ARC_DISAMB_IS_EDGY
        );
        assert_eq!(
            get_disambiguation_arc_data(
                POINT { x: 0, y: 0 },
                10,
                EDGY_LEFT,
                POINT { x: 570, y: -820 },
                50
            ),
            ARC_DISAMB_IN_TIME | ARC_DISAMB_DECIDED | ARC_DISAMB_IS_EDGY
        );
        // ortho = 821 -> 82*570 < 57*821 (rejected -> 0x600).
        assert_eq!(
            get_disambiguation_arc_data(
                POINT { x: 0, y: 0 },
                10,
                EDGY_LEFT,
                POINT { x: 570, y: 821 },
                50
            ),
            ARC_DISAMB_IN_TIME | ARC_DISAMB_DECIDED
        );
        // Outward swipe (inward < 0) rejected.
        assert_eq!(
            get_disambiguation_arc_data(
                POINT { x: 500, y: 500 },
                10,
                EDGY_LEFT,
                POINT { x: 0, y: 500 },
                50
            ),
            ARC_DISAMB_IN_TIME | ARC_DISAMB_DECIDED
        );
    }

    #[test]
    fn registration_validation_shell_gate_delegation_reject_and_unaligned_read() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetGuard::new();

        unsafe {
            let (shell, shell_cls) = make_window("edgy376_reg_shell", 10, 10, 60, 60, ws::POPUP);
            let (edge, edge_cls) = make_window("edgy376_reg_edge", 80, 10, 60, 60, ws::POPUP);
            let dev = input::CreateSyntheticPointerDevice(PT_TOUCH, 2, FEEDBACK_NONE);
            assert_ne!(dev, 0);

            // count == 0 fails with ERROR_INVALID_PARAMETER BEFORE shell check.
            let item = build_item(dev, edge, EDGY_LEFT);
            set_error(0);
            assert_eq!(NtUserRegisterEdgy(0, item.as_ptr(), TRUE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Without shell window -> ERROR_ACCESS_DENIED (5) for both #2514 and #2515.
            set_error(0);
            assert_eq!(register_edgy(1, item.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            set_error(0);
            assert_eq!(unregister_edgy(1, item.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(window::SetShellWindow(shell), TRUE);

            // NULL / invalid buffer -> ERROR_NOACCESS (998).
            set_error(0);
            assert_eq!(register_edgy(1, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // Invalid device -> ERROR_INVALID_PARAMETER (87).
            let bad_dev = build_item(0xDEAD_BEEF, edge, EDGY_LEFT);
            set_error(0);
            assert_eq!(register_edgy(1, bad_dev.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Invalid HWND -> ERROR_INVALID_PARAMETER (87), NOT 1400.
            let bad_hwnd = build_item(dev, 0x00FF_1234usize as HWND, EDGY_LEFT);
            set_error(0);
            assert_eq!(register_edgy(1, bad_hwnd.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Delegated window rejected (`pwnd+0x104 != 0` -> 87).
            let (tx_tid, rx_tid) = mpsc::channel();
            let (tx_stop, rx_stop) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let _q = message::current_queue();
                tx_tid.send(teb::thread_id()).unwrap();
                let _ = rx_stop.recv();
            });
            let recv_tid = rx_tid.recv().unwrap();
            assert_eq!(
                delegate316::NtUserDelegateInput(recv_tid, 0, 0, edge, QS_POINTER),
                TRUE
            );
            set_error(0);
            assert_eq!(register_edgy(1, item.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(delegate316::NtUserUndelegateInput(edge, 2), TRUE);

            // Unaligned buffer succeeds and preserves LastError.
            let mut unaligned = [0u8; EDGY_ITEM_SIZE + 3];
            unaligned[1..1 + EDGY_ITEM_SIZE].copy_from_slice(&item);
            set_error(0x1234_5678);
            assert_eq!(register_edgy(1, unaligned.as_ptr().add(1)), TRUE);
            assert_eq!(teb::last_error(), 0x1234_5678);

            // Unregister via #2515 succeeds even with bogus device/hwnd (idempotent).
            let absent = build_item(0x9999, null_mut(), EDGY_RIGHT);
            set_error(0xCAFE_0376);
            assert_eq!(unregister_edgy(1, absent.as_ptr()), TRUE);
            assert_eq!(teb::last_error(), 0xCAFE_0376);
            assert_eq!(unregister_edgy(1, unaligned.as_ptr().add(1)), TRUE);
            assert_eq!(teb::last_error(), 0xCAFE_0376);

            let _ = tx_stop.send(());
            let _ = worker.join();
            input::DestroySyntheticPointerDevice(dev);
            assert_eq!(window::DestroyWindow(edge), TRUE);
            assert_eq!(window::DestroyWindow(shell), TRUE);
            assert_eq!(class::UnregisterClassW(edge_cls.as_ptr(), null_mut()), TRUE);
            assert_eq!(
                class::UnregisterClassW(shell_cls.as_ptr(), null_mut()),
                TRUE
            );
        }
    }

    #[test]
    fn buffered_retargeting_capture_rejection_legacy_visual_and_palm_order() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetGuard::new();

        unsafe {
            let screen = misc::virtual_screen();
            let (shell, shell_cls) = make_window("edgy376_flow_shell", 0, 0, 40, 40, ws::POPUP);
            let dev = input::CreateSyntheticPointerDevice(PT_TOUCH, 2, FEEDBACK_DEFAULT);
            assert_ne!(dev, 0);

            let mut dev_rect = RECT::default();
            let mut disp_rect = RECT::default();
            assert_eq!(
                input::GetPointerDeviceRects(dev as HANDLE, &mut dev_rect, &mut disp_rect),
                TRUE
            );
            let disp_w = (disp_rect.right - disp_rect.left).max(1) as i64;
            let disp_h = (disp_rect.bottom - disp_rect.top).max(1) as i64;
            let dev_w = (dev_rect.right - dev_rect.left).max(1) as i64;
            let dev_h = (dev_rect.bottom - dev_rect.top).max(1) as i64;
            let px_x = |hm: i64| -> i32 { (((hm * disp_w) + dev_w - 1) / dev_w).max(1) as i32 };
            let px_y = |hm: i64| -> i32 { (((hm * disp_h) + dev_h - 1) / dev_h).max(1) as i32 };

            let x_edge = px_x(100);
            let x_buf = px_x(300);
            let x_trig = px_x(750);
            let y_mid = px_y(1600).max(80);
            let y_ortho = y_mid + px_y(850);
            let app_w = (x_trig + 120).max(320);
            let app_h = (y_ortho + 80).max(260);

            let (app, app_cls) = make_window(
                "edgy376_flow_app",
                screen.left,
                screen.top,
                app_w,
                app_h,
                ws::POPUP | ws::VISIBLE,
            );
            let (edge, edge_cls) = make_window(
                "edgy376_flow_edge",
                screen.left + app_w + 20,
                screen.top,
                160,
                160,
                ws::POPUP | ws::VISIBLE,
            );
            assert_eq!(window::SetShellWindow(shell), TRUE);

            let item = build_item(dev, edge, EDGY_LEFT);
            assert_eq!(register_edgy(1, item.as_ptr()), TRUE);

            let t0 = tick_ms().wrapping_sub(9000);
            // 1. Inward left-edge swipe: DOWN at x_edge (buffered), UPDATE at x_buf
            //    (still buffered), UPDATE at x_trig (>450 HIMETRIC inward within 450ms)
            //    retargets all 3 frames to `edge` + captures subsequent UP on `edge`.
            let f1 = build_touch_pti(1, x_edge, y_mid, PF_DOWN | PF_INRANGE | PF_INCONTACT, t0);
            let f2 = build_touch_pti(
                1,
                x_buf,
                y_mid,
                PF_UPDATE | PF_INRANGE | PF_INCONTACT,
                t0 + 50,
            );
            let f3 = build_touch_pti(
                1,
                x_trig,
                y_mid,
                PF_UPDATE | PF_INRANGE | PF_INCONTACT,
                t0 + 100,
            );
            let f4 = build_touch_pti(1, x_trig, y_mid, PF_UP, t0 + 150);

            assert_eq!(
                input::InjectSyntheticPointerInput(dev, f1.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert!(drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());

            assert_eq!(
                input::InjectSyntheticPointerInput(dev, f2.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert!(drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());

            // Visualization already ran before Edgy buffered; contact is live in visual297.
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, f3.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            let edge_msgs = drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE);
            assert_eq!(
                edge_msgs.iter().map(|m| m.message).collect::<Vec<_>>(),
                vec![
                    WM_POINTERENTER,
                    WM_POINTERDOWN,
                    WM_POINTERUPDATE,
                    WM_POINTERUPDATE
                ]
            );
            let pid = (edge_msgs[1].wparam & 0xFFFF) as u32;
            let mut pi = [0u8; POINTER_INFO_SIZE];
            assert_eq!(input::GetPointerInfo(pid, pi.as_mut_ptr()), TRUE);
            assert_eq!(
                u64::from_le_bytes(pi[24..32].try_into().unwrap()) as usize,
                edge as usize
            );
            assert_eq!(visual297::NtUserHidePointerContactVisualization(pid), TRUE);

            // Capture holds through UP even after moving further across `app`.
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, f4.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            let up_msgs = drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE);
            assert_eq!(
                up_msgs.iter().map(|m| m.message).collect::<Vec<_>>(),
                vec![WM_POINTERUP, WM_POINTERLEAVE]
            );

            // 2. Orthogonal swipe (violates 82*inward >= 57*abs(ortho)) flushes FIFO to `app`.
            let t1 = t0 + 1000;
            let o1 = build_touch_pti(1, x_edge, y_mid, PF_DOWN | PF_INRANGE | PF_INCONTACT, t1);
            let o2 = build_touch_pti(
                1,
                x_edge + 1,
                y_ortho,
                PF_UPDATE | PF_INRANGE | PF_INCONTACT,
                t1 + 50,
            );
            let o3 = build_touch_pti(1, x_edge + 1, y_ortho, PF_UP, t1 + 100);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, o1.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, o2.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            let app_ortho = drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE);
            assert_eq!(
                app_ortho.iter().map(|m| m.message).collect::<Vec<_>>(),
                vec![WM_POINTERENTER, WM_POINTERDOWN, WM_POINTERUPDATE]
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, o3.as_ptr(), 1),
                TRUE
            );
            let _ = drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE);

            // 3. Timeout (> 450 ms) flushes FIFO to `app`.
            let t_to = t1 + 1000;
            let to1 = build_touch_pti(1, x_edge, y_mid, PF_DOWN | PF_INRANGE | PF_INCONTACT, t_to);
            let to2 = build_touch_pti(
                1,
                x_trig,
                y_mid,
                PF_UPDATE | PF_INRANGE | PF_INCONTACT,
                t_to + 451,
            );
            let to3 = build_touch_pti(1, x_trig, y_mid, PF_UP, t_to + 480);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, to1.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, to2.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert_eq!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).len(), 3);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, to3.as_ptr(), 1),
                TRUE
            );
            let _ = drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE);

            // 4. Legacy WM_TOUCH target: `edge` registered with RegisterTouchWindow
            //    receives valid WM_TOUCH handles when retargeted, while `app` gets none.
            assert_eq!(input::RegisterTouchWindow(edge, 0), TRUE);
            let t2 = t_to + 1000; // >= 350ms past recent-up
            let l1 = build_touch_pti(1, x_edge, y_mid, PF_DOWN | PF_INRANGE | PF_INCONTACT, t2);
            let l2 = build_touch_pti(
                1,
                x_trig,
                y_mid,
                PF_UPDATE | PF_INRANGE | PF_INCONTACT,
                t2 + 40,
            );
            let l3 = build_touch_pti(1, x_trig, y_mid, PF_UP, t2 + 80);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, l1.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(edge, WM_TOUCH, WM_TOUCH).is_empty());
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, l2.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, l3.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(app, WM_TOUCH, WM_POINTERLEAVE).is_empty());
            let touch_msgs = drain_msgs(edge, WM_TOUCH, WM_TOUCH);
            assert_eq!(touch_msgs.len(), 3);
            for tm in touch_msgs {
                let mut ti = [0u8; TOUCH_INPUT_SIZE];
                assert_eq!(
                    input::GetTouchInputInfo(
                        tm.lparam as usize,
                        1,
                        ti.as_mut_ptr(),
                        TOUCH_INPUT_SIZE as i32
                    ),
                    TRUE
                );
                assert_eq!(input::CloseTouchInputHandle(tm.lparam as usize), TRUE);
            }
            assert_eq!(input::UnregisterTouchWindow(edge), TRUE);

            // 5. Delegation order: when `app` is delegated to a receiver thread,
            //    a recognized edge swipe retargets to `edge` (receiver sees nothing),
            //    while a rejected tap flushes to `app` and is intercepted by the receiver.
            let (tx_tid, rx_tid) = mpsc::channel();
            let (tx_drain, rx_drain) = mpsc::channel();
            let (tx_res, rx_res) = mpsc::channel();
            let (tx_exit, rx_exit) = mpsc::channel();
            let recv_thread = std::thread::spawn(move || {
                let _q = message::current_queue();
                tx_tid.send(teb::thread_id()).unwrap();
                let _ = rx_drain.recv();
                let mut count = 0usize;
                let mut m = MSG::default();
                while message::PeekMessageW(
                    &mut m,
                    null_mut(),
                    WM_POINTERUPDATE,
                    WM_POINTERLEAVE,
                    message::PM_REMOVE,
                ) != FALSE
                {
                    count += 1;
                }
                tx_res.send(count).unwrap();
                let _ = rx_exit.recv();
            });
            let recv_tid = rx_tid.recv().unwrap();
            assert_eq!(
                delegate316::NtUserDelegateInput(recv_tid, 0, 0, app, QS_POINTER),
                TRUE
            );
            let t_del = t2 + 1000;
            // Recognized edge swipe goes to `edge`, not `app` or receiver.
            let d1 = build_touch_pti(1, x_edge, y_mid, PF_DOWN | PF_INRANGE | PF_INCONTACT, t_del);
            let d2 = build_touch_pti(
                1,
                x_trig,
                y_mid,
                PF_UPDATE | PF_INRANGE | PF_INCONTACT,
                t_del + 40,
            );
            let d3 = build_touch_pti(1, x_trig, y_mid, PF_UP, t_del + 80);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, d1.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, d2.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, d3.as_ptr(), 1),
                TRUE
            );
            assert_eq!(drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE).len(), 5);
            // Rejected tap (DOWN + UP inside edge) flushes to `app` -> delegated receiver.
            let tap1 = build_touch_pti(
                1,
                x_edge,
                y_mid,
                PF_DOWN | PF_INRANGE | PF_INCONTACT,
                t_del + 200,
            );
            let tap2 = build_touch_pti(1, x_edge, y_mid, PF_UP, t_del + 240);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, tap1.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, tap2.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            tx_drain.send(()).unwrap();
            let delegated_seen = rx_res.recv().unwrap();
            assert_eq!(delegated_seen, 4); // ENTER + DOWN + UP + LEAVE
            assert_eq!(delegate316::NtUserUndelegateInput(app, 2), TRUE);
            let _ = tx_exit.send(());
            let _ = recv_thread.join();

            // 6. Palm rejection runs BEFORE Edgy: a pen-suppressed touch in the edge
            //    zone is dropped by palm294 and never reaches `edge` or `app`.
            let pen_dev = input::CreateSyntheticPointerDevice(PT_PEN, 1, FEEDBACK_NONE);
            assert_ne!(pen_dev, 0);
            let t3 = t_del + 1200;
            let p_down = build_pen_pti(1, x_trig, y_mid, PF_DOWN | PF_INRANGE | PF_INCONTACT, t3);
            let p_up = build_pen_pti(1, x_trig, y_mid, PF_UP, t3 + 20);
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p_up.as_ptr(), 1),
                TRUE
            );
            let _ = drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE);

            let zone_rect = RECT::new(
                screen.left,
                screen.top,
                screen.left + x_trig,
                screen.top + app_h,
            );
            let zone_id = palm294::NtUserCreatePalmRejectionDelayZone(
                null_mut(),
                &zone_rect,
                null_mut(),
                null(),
                FALSE,
            );
            assert_ne!(zone_id, 0);

            let pm1 = build_touch_pti(
                1,
                x_edge,
                y_mid,
                PF_DOWN | PF_INRANGE | PF_INCONTACT,
                t3 + 50,
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, pm1.as_ptr(), 1),
                TRUE
            );
            let p2_down = build_pen_pti(
                1,
                x_trig,
                y_mid,
                PF_DOWN | PF_INRANGE | PF_INCONTACT,
                t3 + 70,
            );
            let p2_up = build_pen_pti(1, x_trig, y_mid, PF_UP, t3 + 90);
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p2_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, p2_up.as_ptr(), 1),
                TRUE
            );
            // Only the second pen stroke should have reached the app. Drain it
            // before checking that the suppressed touch and next down stay out.
            let pen_messages = drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE);
            assert_eq!(
                pen_messages.iter().map(|m| m.message).collect::<Vec<_>>(),
                [
                    WM_POINTERENTER,
                    WM_POINTERDOWN,
                    WM_POINTERUP,
                    WM_POINTERLEAVE
                ]
            );
            let pm2 = build_touch_pti(
                1,
                x_trig,
                y_mid,
                PF_UPDATE | PF_INRANGE | PF_INCONTACT,
                t3 + 110,
            );
            let pm3 = build_touch_pti(1, x_trig, y_mid, PF_UP, t3 + 130);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, pm2.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, pm3.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert_eq!(palm294::NtUserDestroyPalmRejectionDelayZone(zone_id), TRUE);

            // 7. Multi-touch 2nd finger mid-Disambiguating flushes to `app`.
            let t_mt = t3 + 1000;
            let mt1 = build_touch_pti(1, x_edge, y_mid, PF_DOWN | PF_INRANGE | PF_INCONTACT, t_mt);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, mt1.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            let mut mt2 = [0u8; PTI_SIZE * 2];
            mt2[0..PTI_SIZE].copy_from_slice(&build_touch_pti(
                1,
                x_buf,
                y_mid,
                PF_UPDATE | PF_INRANGE | PF_INCONTACT,
                t_mt + 30,
            ));
            mt2[PTI_SIZE..PTI_SIZE * 2].copy_from_slice(&build_touch_pti(
                2,
                x_trig,
                y_mid,
                PF_DOWN | PF_INRANGE | PF_INCONTACT,
                t_mt + 30,
            ));
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, mt2.as_ptr(), 2),
                TRUE
            );
            assert!(drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).len() >= 4);
            let mut mt3 = [0u8; PTI_SIZE * 2];
            mt3[0..PTI_SIZE].copy_from_slice(&build_touch_pti(1, x_buf, y_mid, PF_UP, t_mt + 60));
            mt3[PTI_SIZE..PTI_SIZE * 2].copy_from_slice(&build_touch_pti(
                2,
                x_trig,
                y_mid,
                PF_UP,
                t_mt + 60,
            ));
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, mt3.as_ptr(), 2),
                TRUE
            );
            let _ = drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE);

            // 8. Mid-disambiguation listener unregister flushes buffered frames to `app`,
            //    and synthetic pen never triggers Edgy even when registered.
            let pen_item = build_item(pen_dev, edge, EDGY_LEFT);
            assert_eq!(register_edgy(1, pen_item.as_ptr()), TRUE);
            let t_pen = t_mt + 500;
            let pe1 = build_pen_pti(1, x_edge, y_mid, PF_DOWN | PF_INRANGE | PF_INCONTACT, t_pen);
            let pe2 = build_pen_pti(
                1,
                x_trig,
                y_mid,
                PF_UPDATE | PF_INRANGE | PF_INCONTACT,
                t_pen + 30,
            );
            let pe3 = build_pen_pti(1, x_trig, y_mid, PF_UP, t_pen + 60);
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, pe1.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, pe2.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, pe3.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert_eq!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).len(), 5);
            assert_eq!(unregister_edgy(1, pen_item.as_ptr()), TRUE);

            let t_unreg = t_pen + 400;
            let u1 = build_touch_pti(
                1,
                x_edge,
                y_mid,
                PF_DOWN | PF_INRANGE | PF_INCONTACT,
                t_unreg,
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, u1.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert_eq!(unregister_edgy(1, item.as_ptr()), TRUE);
            let u2 = build_touch_pti(
                1,
                x_trig,
                y_mid,
                PF_UPDATE | PF_INRANGE | PF_INCONTACT,
                t_unreg + 40,
            );
            let u3 = build_touch_pti(1, x_trig, y_mid, PF_UP, t_unreg + 80);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, u2.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(edge, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert_eq!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).len(), 3);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, u3.as_ptr(), 1),
                TRUE
            );
            let _ = drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE);

            // Re-register left edge for teardown check.
            assert_eq!(register_edgy(1, item.as_ptr()), TRUE);

            // 9. Shell teardown clears registrations and flushes any buffered frame to `app`.
            let t4 = t_unreg + 500;
            let s1 = build_touch_pti(1, x_edge, y_mid, PF_DOWN | PF_INRANGE | PF_INCONTACT, t4);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, s1.as_ptr(), 1),
                TRUE
            );
            assert!(drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE).is_empty());
            assert_eq!(window::DestroyWindow(shell), TRUE);
            let flushed = drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE);
            assert_eq!(
                flushed.iter().map(|m| m.message).collect::<Vec<_>>(),
                vec![WM_POINTERENTER, WM_POINTERDOWN]
            );
            let s2 = build_touch_pti(1, x_edge, y_mid, PF_UP, t4 + 40);
            assert_eq!(
                input::InjectSyntheticPointerInput(dev, s2.as_ptr(), 1),
                TRUE
            );
            let _ = drain_msgs(app, WM_POINTERUPDATE, WM_POINTERLEAVE);

            input::DestroySyntheticPointerDevice(pen_dev);
            input::DestroySyntheticPointerDevice(dev);
            assert_eq!(window::DestroyWindow(edge), TRUE);
            assert_eq!(window::DestroyWindow(app), TRUE);
            assert_eq!(class::UnregisterClassW(edge_cls.as_ptr(), null_mut()), TRUE);
            assert_eq!(class::UnregisterClassW(app_cls.as_ptr(), null_mut()), TRUE);
            assert_eq!(
                class::UnregisterClassW(shell_cls.as_ptr(), null_mut()),
                TRUE
            );
        }
    }
}
